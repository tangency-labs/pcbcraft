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

/// Check that live automation can discover the same control driven on the canvas.
fn assert_handle(h: &mut Harness<'_, PcbApp>, handle: &str) {
    let ctx = h.ctx.clone();
    let targets = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0})).unwrap();
    assert!(targets["handles"].as_array().unwrap().iter().any(|target| target["name"] == handle), "missing {handle} in {targets}");
}

/// Resolve a live handle to its displayed position and send the ordinary pointer click.
fn click_handle(h: &mut Harness<'_, PcbApp>, handle: &str) {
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
            click(&mut h, "Import");
            h.run_steps(3);
            assert_handle(&mut h, "file:import:kicad");
            click_handle(&mut h, "file:import:kicad");
        }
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
    queue_click(&mut h, "Don't Save");
    h.run_steps(2);
    finish_file(&mut h);
    assert!(matches!(&h.state().dialog, Dialog::KiCadImport(crate::kicad_import_ui::Status::Failed(error)) if error.contains("Missing.kicad_sch")));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    click(&mut h, "Close");

    h.state_mut().begin_kicad_import(Some(path.clone()), &ctx).unwrap();
    h.state_mut().stop_waiting_for_file(None).unwrap();
    finish_file(&mut h);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    h.state_mut().begin_kicad_import(Some(path), &ctx).unwrap();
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
