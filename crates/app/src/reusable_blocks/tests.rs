use super::*;
use egui_kittest::Harness;
use pcbcraft_engine::{Session, hierarchy, net_labels, schematic::Point, sheet_text};
use serde_json::{Value, json};
use std::sync::Arc;

const GRID_NM: i64 = 1_270_000;

fn harness_with_project(name: &str) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({"name": name})).unwrap();
    app.views.bind_opened_project(&app.session);
    app.home = false;
    let mut harness = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_ui_state(
        |ui, app: &mut PcbApp| {
            app.frame(ui);
        },
        app,
    );
    let ctx = harness.ctx.clone();
    harness.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    harness.state_mut().automation.observing = true;
    harness.run();
    harness
}

fn connect(session: &mut Session, sheet: SheetTarget, from: Value, a: Point, to: Value, b: Point) {
    let bends = if a.x_nm != b.x_nm && a.y_nm != b.y_nm { vec![Point { x_nm: a.x_nm, y_nm: b.y_nm }] } else { Vec::new() };
    session
        .apply(
            pcbcraft_engine::DRAW_WIRE,
            &json!({
                "sheet": sheet.id(),
                "from": from,
                "to": to,
                "bends": bends,
                "auto_heal": false,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
}

/// Build the 5-part fixture (parts, wires, local + global labels, hierarchical port, free text).
fn populate_five_part_block(session: &mut Session) -> SheetTarget {
    let sheet = session.project().unwrap().sheet_target();
    let defs = ["resistor", "resistor", "capacitor", "resistor", "capacitor"];
    for (index, def) in defs.iter().enumerate() {
        let x = (index as i64) * 20 * GRID_NM;
        session
            .apply(
                pcbcraft_engine::PLACE_SYMBOL,
                &json!({"sheet": sheet.id(), "definition": def, "x_nm": x, "y_nm": 0, "expected_revision": session.revision()}),
            )
            .unwrap();
    }
    session
        .apply(
            net_labels::ADD,
            &json!({"sheet": sheet.id(), "name": "SIG_LOCAL", "style": "local", "x_nm": 0, "y_nm": -8 * GRID_NM, "expected_revision": session.revision()}),
        )
        .unwrap();
    session
        .apply(
            net_labels::ADD,
            &json!({"sheet": sheet.id(), "name": "VCC_3V3", "style": "global", "x_nm": 40 * GRID_NM, "y_nm": -8 * GRID_NM, "expected_revision": session.revision()}),
        )
        .unwrap();
    session
        .apply(
            hierarchy::ADD_LABEL,
            &json!({"sheet": sheet.id(), "name": "PORT_OUT", "direction": "output", "x_nm": 80 * GRID_NM, "y_nm": -8 * GRID_NM, "expected_revision": session.revision()}),
        )
        .unwrap();
    session
        .apply(
            sheet_text::ADD,
            &json!({"sheet": sheet.id(), "text": "5-part analog stage", "x_nm": 10 * GRID_NM, "y_nm": 12 * GRID_NM, "expected_revision": session.revision()}),
        )
        .unwrap();

    let project = session.snapshot().unwrap();
    let view = project.for_sheet(sheet).unwrap();
    let syms: Vec<_> = view.symbols().iter().map(|s| (s.id(), s.terminals())).collect();
    let local = view.net_labels().iter().find(|l| l.name == "SIG_LOCAL").unwrap();
    let global = view.net_labels().iter().find(|l| l.name == "VCC_3V3").unwrap();
    let port = &view.hierarchical_labels()[0];
    let term_pt = |t| view.terminal_position(t).unwrap();
    connect(session, sheet, json!({"symbol": syms[0].0, "terminal": "1"}), term_pt(syms[0].1[0]), json!({"net_label": local.object_id()}), local.at);
    connect(
        session,
        sheet,
        json!({"symbol": syms[0].0, "terminal": "2"}),
        term_pt(syms[0].1[1]),
        json!({"symbol": syms[1].0, "terminal": "1"}),
        term_pt(syms[1].1[0]),
    );
    connect(
        session,
        sheet,
        json!({"symbol": syms[2].0, "terminal": "1"}),
        term_pt(syms[2].1[0]),
        json!({"net_label": global.object_id()}),
        global.at,
    );
    connect(
        session,
        sheet,
        json!({"symbol": syms[4].0, "terminal": "2"}),
        term_pt(syms[4].1[1]),
        json!({"label": crate::hierarchy::Kind::Label.object_id(port.id)}),
        port.at,
    );
    sheet
}

fn ui_handles(harness: &mut Harness<'_, PcbApp>) -> Vec<(String, bool, egui::Pos2)> {
    let ctx = harness.ctx.clone();
    let window = harness.state().views.main.0;
    let result = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: harness.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":"ui.handles","params":{"window":window}}}),
    )
    .expect("ui.handles must succeed");
    result["handles"]
        .as_array()
        .expect("handles array")
        .iter()
        .map(|entry| {
            let name = entry["name"].as_str().unwrap().to_owned();
            let enabled = entry["enabled"].as_bool().unwrap_or(true);
            let center = egui::pos2(entry["x"].as_f64().unwrap() as f32, entry["y"].as_f64().unwrap() as f32);
            (name, enabled, center)
        })
        .collect()
}

fn click_handle(harness: &mut Harness<'_, PcbApp>, handle: &str) {
    let (_, enabled, center) =
        ui_handles(harness).into_iter().find(|(name, _, _)| name == handle).unwrap_or_else(|| panic!("missing ui handle `{handle}`"));
    assert!(enabled, "ui handle `{handle}` is disabled");
    harness.input_mut().events.push(egui::Event::PointerMoved(center));
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos: center,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos: center,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    harness.run();
}

/// Atomic `.pcblock` write/read enforces regular files, refuses symlinks/directories, enforces
/// the 8 MiB bound, and rejects non-UTF-8 content.
#[test]
fn block_file_io_enforces_atomic_regular_bounded_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(suggested_file_name("Analog Stage #1"));
    assert_eq!(path.file_name().unwrap(), "Analog-Stage-1.pcblock");

    write_block_file(&path, b"{\"format\":\"pcbcraft-block/1\"}").unwrap();
    assert_eq!(read_block_file(&path).unwrap(), "{\"format\":\"pcbcraft-block/1\"}");

    // Atomic overwrite preserves valid content.
    write_block_file(&path, b"{\"format\":\"pcbcraft-block/1\",\"name\":\"Updated\"}").unwrap();
    assert!(read_block_file(&path).unwrap().contains("Updated"));

    // Refuse directories.
    assert!(write_block_file(dir.path(), b"{}").is_err());
    assert!(read_block_file(dir.path()).is_err());

    // Refuse symlinks on Unix.
    #[cfg(unix)]
    {
        let link = dir.path().join("link.pcblock");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(write_block_file(&link, b"{}").is_err());
        assert!(read_block_file(&link).is_err());
    }

    // Refuse >8 MiB payloads on both write and read.
    let oversized = vec![b' '; MAX_BYTES + 1];
    assert!(write_block_file(&dir.path().join("huge.pcblock"), &oversized).is_err());
    let huge_path = dir.path().join("huge_on_disk.pcblock");
    std::fs::write(&huge_path, &oversized).unwrap();
    assert!(read_block_file(&huge_path).is_err());

    // Refuse invalid UTF-8.
    let bad_utf8 = dir.path().join("bad.pcblock");
    std::fs::write(&bad_utf8, [0xff, 0xfe, 0x00]).unwrap();
    assert!(read_block_file(&bad_utf8).is_err());
}

/// End-to-end 5-part block parity test: save via GUI dialog with named MCP handles, persist to
/// disk atomically, insert into a second project via GUI (with preview, X/Y edits, Cancel inert,
/// 1-step Undo), and verify exact parity with headless `schematic.insert_block` and live MCP.
#[test]
fn five_part_gui_save_and_insert_matches_headless_and_live_mcp() {
    // 1. Source project with 5 parts, wires, local/global labels, hierarchical port, free text.
    let mut source = harness_with_project("Five part source");
    let source_sheet = {
        let app = source.state_mut();
        let sheet = populate_five_part_block(&mut app.session);
        app.views.sync(&app.session);
        sheet
    };
    source.run();

    let source_rev = source.state().session.revision();
    let source_snap = source.state().session.snapshot().unwrap();
    let view_id = source.state().views.active.id().0;

    // Trigger Save as Block… from active view (no selection -> whole sheet).
    source.state_mut().begin_save_block_active();
    source.run();
    assert!(matches!(source.state().dialog, Dialog::SaveBlock(_)));

    let save_scope = format!("save_block:{view_id}:{}", source_sheet.id());
    let handles: BTreeSet<String> = ui_handles(&mut source).into_iter().map(|(name, _, _)| name).collect();
    assert!(handles.contains(&format!("{save_scope}:name")), "missing save name handle: {handles:?}");
    assert!(handles.contains(&format!("{save_scope}:ok")), "missing save ok handle");
    assert!(handles.contains(&format!("{save_scope}:cancel")), "missing save cancel handle");

    // Rename block in draft and click Save Block… via its named handle.
    if let Dialog::SaveBlock(draft) = &mut source.state_mut().dialog {
        draft.name = "Five Part Stage".into();
    }
    source.run();
    click_handle(&mut source, &format!("{save_scope}:ok"));

    // Source project revision, snapshot and history are completely untouched.
    assert_eq!(source.state().session.revision(), source_rev);
    assert!(Arc::ptr_eq(&source_snap, &source.state().session.snapshot().unwrap()));
    assert!(matches!(source.state().dialog, Dialog::None));
    assert!(source.state().reusable_block_files.busy());

    let (file_name, bytes) = source.state().reusable_block_files.captured_save.clone().expect("save bytes captured");
    assert_eq!(file_name, "Five-Part-Stage.pcblock");

    // Write & read through the real atomic file path.
    let dir = tempfile::tempdir().unwrap();
    let disk_path = dir.path().join(&file_name);
    write_block_file(&disk_path, &bytes).unwrap();
    let block_text = read_block_file(&disk_path).unwrap();

    source.state_mut().reusable_block_files.complete_save_for_test(Ok(Outcome::Saved(format!("Saved block {file_name}")))).unwrap();
    source.run();
    assert!(!source.state().reusable_block_files.busy());
    assert_eq!(source.state().file_notice.as_deref(), Some("Saved block Five-Part-Stage.pcblock"));

    // 2. Destination project: Insert Block… via GUI dialog, Cancel inert, then Insert & Undo.
    let mut dest = harness_with_project("GUI destination");
    let dest_sheet = dest.state().session.project().unwrap().sheet_target();
    let dest_view_id = dest.state().views.active.id().0;
    let dest_rev = dest.state().session.revision();
    let dest_snap = dest.state().session.snapshot().unwrap();
    let dest_before_project = dest.state().session.inspect()["project"].clone();

    let ctx = dest.ctx.clone();
    dest.state_mut().begin_insert_block_active(&ctx, Some(Point { x_nm: 10_000_000, y_nm: 5_000_000 }));
    assert!(dest.state().reusable_block_files.busy());
    dest.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: block_text.clone() })).unwrap();
    dest.run();

    // Verify Insert Block dialog opened with accurate preview and named handles.
    let insert_scope = format!("insert_block:{dest_view_id}:{}", dest_sheet.id());
    {
        let Dialog::InsertBlock(draft) = &dest.state().dialog else {
            panic!("expected InsertBlock dialog");
        };
        let preview = draft.preview.as_ref().expect("valid block preview");
        assert_eq!(preview.name, "Five Part Stage");
        assert_eq!(preview.counts.symbols, 5);
        assert_eq!(preview.counts.wires, 4);
        assert_eq!(preview.counts.net_labels, 2);
        assert_eq!(preview.counts.ports, 1);
        assert_eq!(preview.counts.texts, 1);
        assert_eq!(preview.counts.sheets, 1);
        assert_eq!(preview.references.len(), 5);
    }
    let handles: BTreeSet<String> = ui_handles(&mut dest).into_iter().map(|(name, _, _)| name).collect();
    for suffix in ["x", "y", "ok", "cancel"] {
        assert!(handles.contains(&format!("{insert_scope}:{suffix}")), "missing {insert_scope}:{suffix}");
    }

    // Cancel must be completely inert.
    click_handle(&mut dest, &format!("{insert_scope}:cancel"));
    assert!(matches!(dest.state().dialog, Dialog::None));
    assert_eq!(dest.state().session.revision(), dest_rev);
    assert!(Arc::ptr_eq(&dest_snap, &dest.state().session.snapshot().unwrap()));

    // Reopen and insert at (25.4 mm, 12.7 mm).
    let ctx = dest.ctx.clone();
    dest.state_mut().begin_insert_block_active(&ctx, Some(Point { x_nm: 25_400_000, y_nm: 12_700_000 }));
    dest.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: block_text.clone() })).unwrap();
    dest.run();
    click_handle(&mut dest, &format!("{insert_scope}:ok"));

    assert!(matches!(dest.state().dialog, Dialog::None));
    assert!(dest.state().session.revision() > dest_rev);
    let gui_project = dest.state().session.project().unwrap();
    assert_eq!(gui_project.components().count(), 5);
    assert_eq!(gui_project.sheets().count(), 2);
    assert!(dest.state().views.active.schematic.selected_hierarchy.is_some());

    // 3. Compare GUI result against headless `schematic.insert_block` on an identical project.
    let mut headless = Session::default();
    headless.apply("project.new", &json!({"name": "Headless destination"})).unwrap();
    let headless_sheet = headless.project().unwrap().sheet_target();
    headless
        .execute(
            INSERT,
            &json!({
                "sheet": headless_sheet.id(),
                "text": block_text,
                "x_nm": 25_400_000,
                "y_nm": 12_700_000,
                "expected_revision": headless.revision(),
            }),
        )
        .unwrap();
    let h_proj = headless.project().unwrap();
    assert_eq!(gui_project.components().count(), h_proj.components().count());
    assert_eq!(gui_project.sheets().count(), h_proj.sheets().count());
    let gui_refs: BTreeSet<String> = gui_project.components().map(|c| c.reference().to_owned()).collect();
    let head_refs: BTreeSet<String> = h_proj.components().map(|c| c.reference().to_owned()).collect();
    assert_eq!(gui_refs, head_refs);

    // 4. Undo reverts the entire GUI insertion in one step.
    dest.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(dest.state().session.inspect()["project"], dest_before_project);
}

/// Scope selection in Save as Block… publishes named scope buttons and captures only the chosen
/// subset; invalid block text and bad coordinates keep Insert Block open with clear errors.
#[test]
fn selection_scope_and_validation_errors_keep_dialogs_safe() {
    let mut h = harness_with_project("Scope and errors");
    let sheet = {
        let app = h.state_mut();
        let sheet = populate_five_part_block(&mut app.session);
        app.views.sync(&app.session);
        sheet
    };
    let first_sym = h.state().session.project().unwrap().for_sheet(sheet).unwrap().symbols()[0].id();
    h.state_mut().select(Selection::one_symbol(first_sym));
    h.run();

    let view_id = h.state().views.active.id().0;
    h.state_mut().begin_save_block_active();
    h.run();
    let save_scope = format!("save_block:{view_id}:{}", sheet.id());
    let handles: BTreeSet<String> = ui_handles(&mut h).into_iter().map(|(name, _, _)| name).collect();
    assert!(handles.contains(&format!("{save_scope}:scope")), "missing scope dropdown handle: {handles:?}");

    // Open scope dropdown and switch to Whole sheet via named handle, then back to Selection.
    click_handle(&mut h, &format!("{save_scope}:scope"));
    let open_handles: BTreeSet<String> = ui_handles(&mut h).into_iter().map(|(name, _, _)| name).collect();
    assert!(open_handles.contains(&format!("{save_scope}:scope:selection")));
    assert!(open_handles.contains(&format!("{save_scope}:scope:sheet")));
    click_handle(&mut h, &format!("{save_scope}:scope:sheet"));
    assert!(matches!(&h.state().dialog, Dialog::SaveBlock(d) if d.scope == CaptureScope::Sheet));
    click_handle(&mut h, &format!("{save_scope}:scope"));
    click_handle(&mut h, &format!("{save_scope}:scope:selection"));
    assert!(matches!(&h.state().dialog, Dialog::SaveBlock(d) if d.scope == CaptureScope::Selection));

    // Save selection only -> captured block has 1 symbol, not 5.
    click_handle(&mut h, &format!("{save_scope}:ok"));
    let (_, bytes) = h.state().reusable_block_files.captured_save.clone().unwrap();
    let sel_text = String::from_utf8(bytes).unwrap();
    h.state_mut().reusable_block_files.complete_save_for_test(Ok(Outcome::Cancelled)).unwrap();
    h.run();

    let rev = h.state().session.revision();
    let preview = h
        .state_mut()
        .session
        .execute(INSERT, &json!({"sheet": sheet.id(), "text": sel_text, "x_nm": 0, "y_nm": 0, "dry_run": true, "expected_revision": rev}))
        .unwrap();
    assert_eq!(preview["block_preview"]["counts"]["symbols"], 1);

    // Invalid `.pcblock` text opens Insert Block with disabled ok button and clear error.
    let ctx = h.ctx.clone();
    h.state_mut().begin_insert_block_active(&ctx, None);
    h.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: "not valid json".into() })).unwrap();
    h.run();
    let insert_scope = format!("insert_block:{view_id}:{}", sheet.id());
    let (_, ok_enabled, _) = ui_handles(&mut h).into_iter().find(|(name, _, _)| name == &format!("{insert_scope}:ok")).unwrap();
    assert!(!ok_enabled, "invalid block preview must disable Insert Block button");
    click_handle(&mut h, &format!("{insert_scope}:cancel"));
    assert!(matches!(h.state().dialog, Dialog::None));

    // Valid `.pcblock` with unparseable X coordinate disables Insert Block button.
    let ctx = h.ctx.clone();
    h.state_mut().begin_insert_block_active(&ctx, None);
    h.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: sel_text })).unwrap();
    h.run();
    if let Dialog::InsertBlock(draft) = &mut h.state_mut().dialog {
        draft.x = "not-a-length".into();
    }
    h.run();
    let (_, ok_enabled, _) = ui_handles(&mut h).into_iter().find(|(name, _, _)| name == &format!("{insert_scope}:ok")).unwrap();
    assert!(!ok_enabled, "invalid coordinate must disable Insert Block button");
    click_handle(&mut h, &format!("{insert_scope}:cancel"));
}

/// Hierarchy context menu and Project Browser sheet context menu route cleanly to the addressed
/// hierarchy object or sheet without mutating project state until Save/Insert completes.
#[test]
fn hierarchy_and_browser_entry_points_open_addressed_dialogs() {
    let mut h = harness_with_project("Entry points");
    let root = h.state().session.project().unwrap().sheet_target();
    let rev = h.state().session.revision();
    let second_sheet = {
        let app = h.state_mut();
        app.session
            .apply(hierarchy::CREATE_CHILD, &json!({"sheet": root.id(), "name": "Power Stage", "x_nm": 0, "y_nm": 0, "expected_revision": rev}))
            .unwrap();
        let second = app.session.project().unwrap().sheets().find(|s| s.name == "Power Stage").unwrap().target;
        app.views.sync(&app.session);
        second
    };
    h.run();

    let sheet_sym_id = h.state().session.project().unwrap().for_sheet(root).unwrap().sheet_symbols()[0].id;
    let view_id = h.state().views.active.id();

    // 1. Hierarchy context menu -> Save as Block… targets the sheet symbol and suggests child name.
    h.state_mut().begin_save_block_hierarchy(crate::hierarchy::Kind::Sheet, sheet_sym_id);
    h.run();
    match &h.state().dialog {
        Dialog::SaveBlock(draft) => {
            assert_eq!(draft.name, "Power Stage");
            assert!(draft.objects.contains(&format!("sheet-symbol-{sheet_sym_id}")));
            assert_eq!(draft.scope, CaptureScope::Selection);
        }
        other => panic!("expected SaveBlock dialog, got {other:?}"),
    }
    h.state_mut().dialog = Dialog::None;

    // 2. Project Browser sheet context menu -> Save as Block… addresses the chosen sheet directly.
    h.state_mut().begin_save_block_for_sheet(view_id, second_sheet);
    h.run();
    match &h.state().dialog {
        Dialog::SaveBlock(draft) => {
            assert_eq!(draft.sheet, second_sheet);
            assert_eq!(draft.sheet_name, "Power Stage");
            assert_eq!(draft.scope, CaptureScope::Sheet);
            assert!(!draft.can_capture_selection);
        }
        other => panic!("expected SaveBlock dialog, got {other:?}"),
    }
    h.state_mut().dialog = Dialog::None;

    // 3. Project Browser sheet context menu -> Insert Block… addresses the chosen sheet directly.
    let ctx = h.ctx.clone();
    h.state_mut().begin_insert_block_for_sheet(&ctx, view_id, second_sheet, None);
    assert!(h.state().reusable_block_files.busy());
    h.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Cancelled)).unwrap();
    h.run();
    assert!(!h.state().reusable_block_files.busy());
    assert!(matches!(h.state().dialog, Dialog::None));
}
