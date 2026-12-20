//! Desktop entry points and the worker's project replacement boundary.

use super::{recent_projects::finish_file, *};
use std::path::{Path, PathBuf};

const DIVIDER: &str = include_str!("../../../kicad/tests/fixtures/divider.kicad_sch");
const HIERARCHY: &str = r#"(kicad_sch (version 20231120)
  (uuid "30000000-0000-4000-8000-000000000000")
  (sheet (uuid "30000000-0000-4000-8000-000000000001") (at 10 20) (size 25 25)
    (property "Sheetname" "Child") (property "Sheetfile" "child.kicad_sch")))"#;

/// Write only original fixtures into a temporary project tree with a real child path.
fn source(dir: &Path, hierarchy: bool) -> PathBuf {
    let root = dir.join("Divider.kicad_sch");
    std::fs::write(&root, if hierarchy { HIERARCHY } else { DIVIDER }).unwrap();
    if hierarchy {
        let child =
            DIVIDER.replace("/0d1e0000-0000-4000-8000-000000000001", "/30000000-0000-4000-8000-000000000000/30000000-0000-4000-8000-000000000001");
        std::fs::write(dir.join("child.kicad_sch"), child).unwrap();
    }
    root
}

/// A takeover must cancel the shortcut draft before even a same-frame settings flush. Exercise
/// both the open window and its suspended form, including a capture still in progress.
#[test]
fn import_and_library_dialogs_restore_applied_shortcuts() -> Result<(), String> {
    use crate::kicad_import_ui::Status;
    let dir = tempfile::tempdir().unwrap();
    let path = source(dir.path(), false);
    for suspended in [false, true] {
        for route in ["start", "options", "failure", "completion", "new", "add"] {
            let mut h = harness();
            let ctx = h.ctx.clone();
            let app = h.state_mut();
            if matches!(route, "new" | "add") {
                app.open_library_workspace(&ctx);
            }
            if route == "completion" {
                app.run_window_command(&ctx, "file.import_kicad", &json!({"path": path}))?;
            }
            assert_eq!(app.keymap.bind(keymap::SCHEMATIC_DRAW_WIRE, "F6", false), Ok(()));
            let applied = app.keymap.clone();
            app.open_preferences();
            assert_eq!(app.keymap.bind(keymap::SCHEMATIC_DRAW_WIRE, "J", false), Ok(()));
            if suspended {
                app.open_assistant_settings(assistant::SettingsRequest::Add(Box::default()));
                assert!(matches!(app.dialog, Dialog::Agent { return_to: Some(_), .. }));
            }
            app.keymap.start_capture(keymap::SCHEMATIC_DRAW_WIRE, 0);
            assert!(app.keymap.capturing());
            match route {
                "start" => {
                    app.run_window_command(&ctx, "file.import_kicad", &json!({"path": path}))?;
                    assert!(matches!(app.dialog, Dialog::KiCadImport(Status::Loading)));
                }
                "options" | "failure" => {
                    app.pick_kicad_source();
                    assert!(matches!(app.dialog, Dialog::KiCadImport(Status::Options { .. })));
                    if route == "failure" {
                        // A busy worker refuses the picker synchronously, without native UI.
                        app.automation.observing = true;
                        let _pending = app.files.stall("open", None, app.session.revision());
                        h.run();
                        click_handle(&mut h, "file:import:kicad:choose");
                        assert!(matches!(h.state().dialog, Dialog::KiCadImport(Status::Failed(_))));
                    }
                }
                "completion" => {
                    finish_file(&mut h);
                    assert!(matches!(h.state().dialog, Dialog::KiCadImport(Status::Imported(_))));
                }
                action => {
                    app.run_window_command(&ctx, "app.library_source", &json!({"view": app.views.active.id().0, "action": action}))?;
                    assert!(matches!((action, &app.dialog), ("new", Dialog::NewLibrary(_)) | ("add", Dialog::AddLibrary(None))));
                }
            }
            let app = h.state_mut();
            assert!(!app.keymap.capturing(), "{route}, suspended={suspended}");
            assert_eq!(app.keymap.custom, applied.custom);
            let mut storage = MemoryStorage::default();
            eframe::App::save(app, &mut storage);
            assert_eq!(storage.0.get(keymap::STORAGE_KEY), Some(&applied.to_text()));
            if route == "start" {
                finish_file(&mut h);
            }
        }
    }
    Ok(())
}

/// Check that live automation can discover the same control driven on the canvas.
fn assert_handle(h: &mut Harness<'_, PcbApp>, handle: &str) {
    let ctx = h.ctx.clone();
    let targets = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0})).unwrap();
    assert!(targets["handles"].as_array().unwrap().iter().any(|target| target["name"] == handle), "missing {handle} in {targets}");
}

/// Resolve a live handle to its displayed position and send the ordinary pointer click.
pub(super) fn click_handle(h: &mut Harness<'_, PcbApp>, handle: &str) {
    let ctx = h.ctx.clone();
    let point = h.state_mut().automation_command(&ctx, "ui.at", &json!({"window":0,"handle":handle})).unwrap();
    let at = egui::pos2(point["x"].as_f64().unwrap() as f32, point["y"].as_f64().unwrap() as f32);
    h.hover_at(at);
    h.run_steps(1);
    let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([button(true), button(false)]);
    h.run_steps(2);
}

#[test]
fn desktop_entry_points_import_single_and_nested_sheets_and_save_as() {
    for from_home in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = source(dir.path(), from_home);
        let before = std::fs::read(&path).unwrap();
        let mut h = harness();
        h.state_mut().automation.observing = true;
        h.state_mut().files.kicad_import_source = Some(path.clone());
        if from_home {
            h.state_mut().show_home();
            h.run();
            assert_handle(&mut h, "home:import_kicad");
            click_handle(&mut h, "home:import_kicad");
        } else {
            click(&mut h, "File");
            assert_handle(&mut h, "file:import");
            click_handle(&mut h, "file:import");
        }
        click_handle(&mut h, "file:import:kicad:choose");
        finish_file(&mut h);
        assert!(matches!(h.state().dialog, Dialog::KiCadImport(crate::kicad_import_ui::Status::Imported(_))));
        let project = h.state().session.project().unwrap();
        assert_eq!(project.name, "Divider");
        assert_eq!(project.sheets().count(), if from_home { 2 } else { 1 });
        assert!(h.state().files.dirty(&h.state().session));
        assert!(!h.state().files.has_location(&h.state().session));
        assert_eq!(before, std::fs::read(&path).unwrap());

        click(&mut h, "Close");
        let ctx = h.ctx.clone();
        h.state_mut().files.use_stand_in();
        h.state_mut().save_project_file(Some(SaveFormat::Archive), &ctx);
        let output = dir.path().join("Imported.pc");
        h.state_mut().files.finish_stand_in(output.clone());
        finish_file(&mut h);
        let reopened = pcbcraft_storage::open(&output).unwrap();
        assert_eq!(reopened.sheets().count(), if from_home { 2 } else { 1 });
        assert!(!h.state().files.dirty(&h.state().session));
    }
}

#[test]
fn canceled_failed_and_stale_imports_preserve_the_open_project() {
    let dir = tempfile::tempdir().unwrap();
    let path = source(dir.path(), false);
    let mut h = harness();
    new_project(&mut h);
    h.state_mut().automation.observing = true;
    let before = h.state().session.snapshot().unwrap();
    let ctx = h.ctx.clone();

    h.state_mut().request_kicad_import(&ctx);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::SaveChanges(unsaved::Then::ImportKiCad)));
    click(&mut h, "Cancel");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    h.state_mut().request_kicad_import(&ctx);
    h.run();
    h.state_mut().files.kicad_import_source = Some(dir.path().join("Missing.kicad_sch"));
    click(&mut h, "Don't Save");
    click_handle(&mut h, "file:import:kicad:choose");

    finish_file(&mut h);
    assert!(matches!(&h.state().dialog, Dialog::KiCadImport(crate::kicad_import_ui::Status::Failed(error)) if error.contains("Missing.kicad_sch")));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    click(&mut h, "Close");

    h.state_mut().begin_kicad_import(project_files::KiCadInput::Paths { source: path.clone(), board: None }, &ctx).unwrap();
    h.state_mut().stop_waiting_for_file(None).unwrap();
    finish_file(&mut h);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    h.state_mut().begin_kicad_import(project_files::KiCadInput::Paths { source: path, board: None }, &ctx).unwrap();
    h.state_mut().session.apply("project.rename", &json!({"name":"Newer project"})).unwrap();
    let edited = h.state().session.snapshot().unwrap();
    finish_file(&mut h);
    assert!(
        matches!(&h.state().dialog, Dialog::KiCadImport(crate::kicad_import_ui::Status::Failed(error)) if error.contains("changed during import"))
    );
    assert!(Arc::ptr_eq(&edited, &h.state().session.snapshot().unwrap()));
}

#[test]
fn live_import_starts_the_same_job_and_refuses_an_unsaved_project() {
    let dir = tempfile::tempdir().unwrap();
    let path = source(dir.path(), false).canonicalize().unwrap();
    let mut h = harness();
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "file.import_kicad", &json!({"path":path})).unwrap();
    let state = h.state().files.inspect(&h.state().session);
    assert_eq!(state["operation"]["kind"], "import_kicad");
    let operation = state["operation"]["id"].clone();
    finish_file(&mut h);
    let state = h.state().files.inspect(&h.state().session);
    assert_eq!(state["last"]["id"], operation);
    assert_eq!(state["last"]["status"], "succeeded");
    click(&mut h, "Close");
    let before = h.state().session.snapshot().unwrap();
    let error = h.state_mut().run_window_command(&ctx, "file.import_kicad", &json!({"path":path})).unwrap_err();
    assert!(error.contains("Save"));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

#[test]
fn open_and_save_cannot_replace_a_pending_import() {
    let dir = tempfile::tempdir().unwrap();
    let schematic = source(dir.path(), false);
    let mut h = harness();
    new_project(&mut h);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.files.use_stand_in();
    app.begin_kicad_import(project_files::KiCadInput::Paths { source: schematic, board: None }, &ctx).unwrap();
    let operation = app.files.inspect(&app.session)["operation"].clone();

    let error = app.files.open(&app.session, &ctx).unwrap_err();
    assert_eq!(error, "A project file operation is already running");
    assert_eq!(app.files.inspect(&app.session)["operation"], operation);

    for encoding in [None, Some(SaveFormat::Archive)] {
        let error = app.files.save(&app.session, encoding, &ctx).unwrap_err();
        assert_eq!(error, "A project file operation is already running");
        assert_eq!(app.files.inspect(&app.session)["operation"], operation);
    }

    finish_file(&mut h);
    let app = h.state();
    let last = &app.files.inspect(&app.session)["last"];
    assert_eq!(last["id"], operation["id"]);
    assert_eq!(last["status"], "succeeded");
    assert_eq!(app.session.project().unwrap().name, "Divider");
}

/// The original routed fixture is also used by the engine's board import tests.
const ROUTED_BOARD: &str = include_str!("../../../kicad/tests/fixtures/zone-keepout.kicad_pcb");

#[test]
fn desktop_project_import_discovers_board_and_applies_rules() {
    let dir = tempfile::tempdir().unwrap();
    let schematic = source(dir.path(), false);
    let manifest = schematic.with_extension("kicad_pro");
    let settings =
        json!({"board":{"design_settings":{"rules":{"min_track_width":0.12}}},"net_settings":{"classes":[{"name":"Default","clearance":0.22}]}});
    std::fs::write(&manifest, settings.to_string()).unwrap();
    let board_path = dir.path().join("Divider.kicad_pcb");
    std::fs::write(&board_path, ROUTED_BOARD).unwrap();
    let mut h = harness();
    h.state_mut().automation.observing = true;
    h.state_mut().files.kicad_import_source = Some(manifest.clone());
    h.state_mut().show_home();
    h.run();
    click_handle(&mut h, "home:import_kicad");
    click_handle(&mut h, "file:import:kicad:choose");
    finish_file(&mut h);
    assert!(matches!(h.state().dialog, Dialog::KiCadImport(crate::kicad_import_ui::Status::Imported(_))), "{:?}", h.state().dialog);
    let snapshot = h.state().session.snapshot().unwrap();
    let board = snapshot.boards().next().unwrap();
    assert!(!board.tracks().is_empty());
    assert!(board.outline_bounds().is_some());
    assert!(!board.zones().is_empty());
    assert_eq!(board.effective_rules().values.min_track_width_nm, 120_000);
    assert_eq!(board.effective_rules().values.clearance_nm, 220_000);
    assert_eq!(std::fs::read_to_string(&manifest).unwrap(), settings.to_string());
    assert_eq!(std::fs::read_to_string(&board_path).unwrap(), ROUTED_BOARD);

    let ctx = h.ctx.clone();
    click(&mut h, "Close");
    h.state_mut().files.use_stand_in();
    h.state_mut().save_project_file(Some(SaveFormat::Archive), &ctx);
    let archive = dir.path().join("Routed.pc");
    h.state_mut().files.finish_stand_in(archive.clone());
    finish_file(&mut h);
    let reopened = pcbcraft_storage::open(&archive).unwrap();
    let reopened_board = reopened.boards().next().unwrap();
    assert_eq!(reopened_board.tracks(), board.tracks());
    assert_eq!(reopened_board.effective_rules().values, board.effective_rules().values);
    assert_eq!(reopened_board.outline_bounds(), board.outline_bounds());
}

/// Both desktop entry points adopt standalone PCB files directly into Layout.
#[test]
fn desktop_imports_standalone_boards_into_layout() {
    for (from_home, save_format, output_name) in [(false, SaveFormat::Folder, "Standalone"), (true, SaveFormat::Archive, "Standalone.pc")] {
        let dir = tempfile::tempdir().unwrap();
        let board_path = dir.path().join("Standalone.kicad_pcb");
        std::fs::write(&board_path, ROUTED_BOARD).unwrap();
        let mut h = harness();
        h.state_mut().automation.observing = true;
        h.state_mut().files.kicad_import_source = Some(board_path.clone());
        if from_home {
            h.state_mut().show_home();
            h.run();
            click_handle(&mut h, "home:import_kicad");
        } else {
            click(&mut h, "File");
            click_handle(&mut h, "file:import");
        }
        click_handle(&mut h, "file:import:kicad:choose");
        finish_file(&mut h);
        assert!(matches!(h.state().dialog, Dialog::KiCadImport(crate::kicad_import_ui::Status::Imported(_))), "{:?}", h.state().dialog);
        let snapshot = h.state().session.snapshot().unwrap();
        let board = snapshot.boards().next().unwrap();
        assert_eq!(h.state().views.active.workspace, Workspace::Board);
        assert!(h.state().files.dirty(&h.state().session));
        assert_eq!(std::fs::read_to_string(&board_path).unwrap(), ROUTED_BOARD);
        assert!(board.footprints().all(|footprint| footprint.component.is_empty()));
        assert!(!board.copper_nets().unwrap().is_empty());
        let (footprint, pad, name) = board
            .footprints()
            .find_map(|footprint| footprint.pads.into_iter().find_map(|pad| Some((footprint.id.clone(), pad.number, pad.net?))))
            .unwrap();

        let ctx = h.ctx.clone();
        click(&mut h, "Close");
        h.state_mut().files.use_stand_in();
        h.state_mut().save_project_file(Some(save_format), &ctx);
        let output = dir.path().join(output_name);
        h.state_mut().files.finish_stand_in(output.clone());
        finish_file(&mut h);
        std::fs::remove_file(board_path).unwrap();
        let reopened = pcbcraft_storage::open(&output).unwrap();
        let reopened_board = reopened.boards().next().unwrap();
        assert_eq!(reopened_board.copper_with_nets().unwrap(), board.copper_with_nets().unwrap());
        let placement = reopened_board.footprint(&footprint).unwrap();
        assert_eq!(placement.pads.iter().find(|land| land.number == pad).unwrap().net.as_deref(), Some(name.as_str()));
    }
}

/// The native companion picker is reached only for a missing root and can be canceled.
#[test]
fn desktop_locates_a_missing_project_schematic() {
    let dir = tempfile::tempdir().unwrap();
    let schematic = source(dir.path(), false);
    let manifest = dir.path().join("Renamed.kicad_pro");
    std::fs::write(&manifest, "{}").unwrap();
    let mut h = harness();
    let ctx = h.ctx.clone();
    h.state_mut().files.kicad_import_source = Some(manifest.clone());
    h.state_mut().begin_kicad_import(project_files::KiCadInput::Picker(None, Some(vec!["chosen".into(), "second".into()])), &ctx).unwrap();
    finish_file(&mut h);
    assert_eq!(h.state().files.inspect(&h.state().session)["last"]["status"], "cancelled");

    assert!(h.state().preferences.kicad_step_directory.is_empty());
    h.state_mut().files.kicad_import_source = Some(manifest);
    h.state_mut().files.kicad_import_schematic = Some(schematic);
    h.state_mut().begin_kicad_import(project_files::KiCadInput::Picker(None, Some(vec!["chosen".into(), "second".into()])), &ctx).unwrap();
    finish_file(&mut h);
    assert_eq!(h.state().preferences.kicad_step_directory, "chosen");
    assert_eq!(h.state().preferences.kicad_model_directories(), ["chosen", "second"]);
    assert_eq!(h.state().files.model_directories, ["chosen", "second"]);
    assert_eq!(h.state().session.project().unwrap().name, "Divider");
    assert!(matches!(h.state().dialog, Dialog::KiCadImport(crate::kicad_import_ui::Status::Imported(_))));
}

#[test]
fn canceling_the_picker_or_refusing_board_keeps_the_open_project() {
    let dir = tempfile::tempdir().unwrap();
    let schematic = source(dir.path(), false).canonicalize().unwrap();
    let invalid_board = dir.path().join("Invalid.kicad_pcb");
    std::fs::write(&invalid_board, "not a KiCad board").unwrap();
    let mut h = harness();
    new_project(&mut h);
    let before = h.state().session.snapshot().unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().begin_kicad_import(project_files::KiCadInput::Picker(None, None), &ctx).unwrap();
    finish_file(&mut h);
    assert_eq!(h.state().files.inspect(&h.state().session)["last"]["status"], "cancelled");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    h.state_mut().begin_kicad_import(project_files::KiCadInput::Paths { source: schematic, board: Some(invalid_board) }, &ctx).unwrap();
    finish_file(&mut h);
    assert!(matches!(&h.state().dialog, Dialog::KiCadImport(crate::kicad_import_ui::Status::Failed(error)) if error.contains("Invalid.kicad_pcb")));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

#[test]
fn automatic_model_folder_keeps_the_import_dialog_compact() {
    let mut h = harness();
    h.state_mut().automation.observing = true;
    h.state_mut().preferences.kicad_step_directory.clear();
    h.state_mut().pick_kicad_source();
    h.run();
    let rect = shell::dialog_rect(&h.ctx, "kicad_import").unwrap();
    click_handle(&mut h, "file:import:kicad:embed");
    h.run();
    assert_eq!(shell::dialog_rect(&h.ctx, "kicad_import"), Some(rect));
    assert_handle(&mut h, "file:import:kicad:browse");
    click_handle(&mut h, "file:import:kicad:cancel");
    assert!(h.state().preferences.kicad_step_directory.is_empty());
}

/// Stock models and a personal library can be searched together, and every row stays
/// addressable for a live client.
#[test]
fn import_dialog_adds_and_removes_model_folders() {
    let mut h = harness();
    h.state_mut().automation.observing = true;
    h.state_mut().preferences.set_kicad_model_directories(vec!["/stock".into()]);
    h.state_mut().pick_kicad_source();
    h.run();
    let listed = |h: &Harness<'_, PcbApp>| match &h.state().dialog {
        Dialog::KiCadImport(crate::kicad_import_ui::Status::Options { directories, .. }) => directories.clone(),
        _ => panic!("expected the import options"),
    };
    click_handle(&mut h, "file:import:kicad:folder:add");
    h.run();
    assert_eq!(listed(&h), ["/stock", ""]);
    for name in ["folder", "browse", "remove"] {
        assert_handle(&mut h, &format!("file:import:kicad:{name}"));
        assert_handle(&mut h, &format!("file:import:kicad:{name}:2"));
    }
    // A blank row is waiting to be filled, so another one isn't offered.
    let ctx = h.ctx.clone();
    let target = json!({"window":0,"handle":"file:import:kicad:folder:add"});
    assert!(h.state_mut().automation_command(&ctx, "ui.at", &target).unwrap_err().to_string().contains("disabled"));
    click_handle(&mut h, "file:import:kicad:remove");
    h.run();
    assert_eq!(listed(&h), [""]);
    // The remaining row keeps the target it had.
    assert_handle(&mut h, "file:import:kicad:folder:2");
    assert_handle(&mut h, "file:import:kicad:browse:2");
    click_handle(&mut h, "file:import:kicad:cancel");
    assert_eq!(h.state().preferences.kicad_model_directories(), ["/stock"]);
}

/// Remember a folder independently from permission to copy models.
#[test]
fn desktop_embeds_step_only_for_the_selected_import() {
    let source = tempfile::tempdir().unwrap();
    let board = source.path().join("Board.kicad_pcb");
    std::fs::write(source.path().join("body.step"), include_bytes!("../../../geometry/tests/fixtures/step/box.step")).unwrap();
    std::fs::write(
        &board,
        r#"(kicad_pcb (version 20260206)
        (footprint "Demo:Body" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
          (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
          (model "${KICAD10_3DMODEL_DIR}/body.step")))"#,
    )
    .unwrap();
    // Use the same stock override without opting in to copying.
    let mut linked = harness();
    linked.state_mut().automation.observing = true;
    linked.state_mut().preferences.kicad_step_directory = source.path().display().to_string();
    linked.state_mut().files.kicad_import_source = Some(board.clone());
    linked.state_mut().pick_kicad_source();
    linked.run();
    assert_handle(&mut linked, "file:import:kicad:browse");
    click_handle(&mut linked, "file:import:kicad:choose");
    finish_file(&mut linked);
    let inventory = linked.state().project_library_inventory().unwrap();
    let entry = inventory.entries().find(|entry| entry.item.model().is_some()).unwrap();
    assert!(linked.state().session.project().unwrap().linked_step_bytes(&entry.item.model().unwrap()).is_some());
    let project = linked.state().session.snapshot().unwrap();
    assert!(!project.placed_models()[0].is_embedded());
    let output = source.path().join("Linked.pc");
    std::fs::write(&output, pcbcraft_engine::persistence::encode_packed(project).unwrap()).unwrap();
    let mut reopened = harness();
    let ctx = reopened.ctx.clone();
    let revision = reopened.state().session.revision();
    reopened.state_mut().files.model_directories = vec![source.path().display().to_string()];
    reopened.state_mut().files.open_startup_path(output, revision, &ctx).unwrap();
    finish_file(&mut reopened);
    assert_eq!(reopened.state().session.project().unwrap().placed_models().len(), 1);
    let mut h = harness();
    h.state_mut().automation.observing = true;
    h.state_mut().preferences.kicad_step_directory = source.path().display().to_string();
    h.state_mut().files.kicad_import_source = Some(board);
    h.state_mut().pick_kicad_source();
    h.run();
    let rect = shell::dialog_rect(&h.ctx, "kicad_import").unwrap();
    let ctx = h.ctx.clone();
    let position = |h: &mut Harness<'_, PcbApp>| {
        ["file:import:kicad:embed", "file:import:kicad:choose", "file:import:kicad:cancel"].map(|handle| {
            let point = h.state_mut().automation_command(&ctx, "ui.at", &json!({"window":0,"handle":handle})).unwrap();
            (point["x"].as_f64().unwrap(), point["y"].as_f64().unwrap())
        })
    };
    let before = position(&mut h);
    assert!(rect.height() < 360., "Import options should fit their contents: {rect:?}");
    assert!((f64::from(rect.bottom()) - before[1].1).abs() < 50., "Choose file belongs at the bottom");
    for _ in 0..3 {
        click_handle(&mut h, "file:import:kicad:embed");
        h.run();
        assert_eq!(shell::dialog_rect(&h.ctx, "kicad_import"), Some(rect));
        assert_eq!(position(&mut h), before);
    }
    assert_handle(&mut h, "file:import:kicad:browse");
    click_handle(&mut h, "file:import:kicad:choose");
    finish_file(&mut h);
    assert_eq!(h.state().session.project().unwrap().placed_models().len(), 1);
    let inventory = h.state().project_library_inventory().unwrap();
    let entry = inventory.entries().find(|entry| entry.item.model().is_some()).unwrap();
    assert_eq!(entry.item.name, "body.step");
    assert!(entry.used_by.contains("H1"));
    assert_eq!(inventory.project_collection(&entry.item.key.library), "KiCad import");
    let model = entry.item.model().unwrap();
    assert!(h.state().session.project().unwrap().embedded_model_bytes(&model).is_some());
    h.state_mut().pick_kicad_source();
    assert!(matches!(h.state().dialog, Dialog::KiCadImport(crate::kicad_import_ui::Status::Options { embed: false, .. })));
}

#[test]
fn copy_and_expand_include_the_entire_import_report() {
    use crate::kicad_import_ui::Status;
    let mut h = harness();
    let mut report = pcbcraft_engine::kicad_import::Report::default();
    for index in 0..60 {
        report.note(&format!("Item {index:02}"));
    }
    report.note("Item 59");
    h.state_mut().dialog = Dialog::KiCadImport(Status::Imported(report));
    h.run();
    let compact = shell::dialog_rect(&h.ctx, "kicad_import").unwrap();
    h.get_by_label("Copy report").click();
    let mut copied = None;
    for _ in 0..3 {
        h.step();
        for command in &h.output().platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                copied = Some(text.clone());
            }
        }
    }
    let copied = copied.unwrap();
    assert_eq!(copied.lines().count(), 62);
    assert!(copied.ends_with("Item 59 (2×)"));
    h.get_by_label("Expand").click();
    h.run();
    let large = shell::dialog_rect(&h.ctx, "kicad_import").unwrap();
    assert!(large.width() > compact.width() && large.height() > compact.height(), "{large:?} {compact:?}");
    h.get_by_label("Restore").click();
    h.run();
    assert_eq!(shell::dialog_rect(&h.ctx, "kicad_import").unwrap().size(), compact.size());
    h.get_by_label("Close").click();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
}
