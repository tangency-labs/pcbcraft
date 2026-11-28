//! Schematic-only projects can show PCB presentation without acquiring a physical board.
use super::*;
use crate::editor_view::{DocumentTarget, EditorView};
use pcbcraft_engine::persistence::encode_documents;

/// The empty-state shortcut opens capture in the same pane without creating a board or
/// changing the project, including when the introduction wraps in a compact workspace.
#[test]
fn empty_board_schematic_shortcut_is_navigation_only() {
    for size in [egui::vec2(1000., 700.), egui::vec2(480., 650.), egui::vec2(800., 440.)] {
        let mut h = harness();
        h.set_size(size);
        new_project(&mut h);
        let snapshot = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        let sheet = h.state().views.active.target();
        let pane = h.state().views.active.id();
        click(&mut h, "Choose workspace");
        click(&mut h, "PCB Layout");
        h.get_by_label("Start your PCB layout");
        let create = h.get_by_label("Create board").rect();
        let schematic = h.get_by_label("Open schematic").rect();
        assert!(!create.intersects(schematic));
        assert!(create.left() >= 0. && schematic.right() <= size.x);
        click(&mut h, "Open schematic");
        assert_eq!(h.state().views.active.id(), pane);
        assert_eq!(h.state().views.active.target(), sheet);
        assert_eq!(h.state().session.revision(), revision);
        assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
        assert!(h.state().session.project().unwrap().board_target().is_none());
    }
}

/// The first-board dialog is disposable until Apply. Cancel changes neither the authored
/// project nor its revision; one Apply publishes ownership and setup in a single undo step.
#[test]
fn optional_board_is_created_explicitly_and_undo_restores_schematic_only_state() {
    let mut h = harness();
    new_project(&mut h);
    let before = h.state().session.snapshot().unwrap();
    let documents = encode_documents(before.clone()).unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click(&mut h, "Create board");
    assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
    assert_eq!(h.state().rule_dialog_source().unwrap().revision, revision);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert!(h.state().session.project().unwrap().board_target().is_none());
    assert!(!h.get_by_label("Apply board setup").accesskit_node().is_disabled());
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    h.get_by_label("Start your PCB layout");
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), documents);
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::BoardWorkspace(before.id())));
    click(&mut h, "Create board");
    click(&mut h, "Apply board setup");
    let board = h.state().session.project().unwrap().board_target().unwrap();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Board(board)));
    let setup = h.state().session.project().unwrap().board_setup().unwrap().clone();
    h.get_by_label("PCB canvas");
    let saved = pcbcraft_engine::persistence::encode_packed(h.state().session.snapshot().unwrap()).unwrap();
    let reopened = pcbcraft_engine::persistence::decode_packed(&saved).unwrap().project;
    assert_eq!(reopened.board_target(), Some(board));
    assert_eq!(reopened.board_setup(), Some(&setup));
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert!(h.state().session.project().unwrap().board_target().is_none());
    assert!(h.state().views.active.unavailable());
    h.state_mut().run("edit.redo", &Value::Null);
    h.run();
    assert_eq!(h.state().session.project().unwrap().board_target(), Some(board));
    assert_eq!(h.state().session.project().unwrap().board_setup(), Some(&setup));
}

/// Cancel and Escape retain redo history at both setup navigation sizes. A later external
/// revision expires the draft instead of allowing first-board creation from stale input.
#[test]
fn empty_board_setup_cancellation_and_stale_apply_preserve_state() {
    for (width, escape) in [(1200., false), (700., true)] {
        let mut h = harness();
        h.set_size(egui::vec2(width, 900.));
        resistor_at_origin(&mut h);
        h.state_mut().run("edit.undo", &Value::Null);
        h.run();
        assert!(h.state().session.available("edit.redo"));
        click(&mut h, "Choose workspace");
        click(&mut h, "PCB Layout");
        let before = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        click(&mut h, "Create board");
        if escape {
            h.key_press(Key::Escape);
            h.run();
        } else {
            click(&mut h, "Cancel");
        }
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        assert_eq!(h.state().session.revision(), revision);
        assert!(h.state().session.available("edit.redo"));
        click(&mut h, "Create board");
        h.state_mut().run("edit.redo", &Value::Null);
        h.run();
        let changed = h.state().session.snapshot().unwrap();
        assert!(h.get_by_label("Apply board setup").accesskit_node().is_disabled());
        click(&mut h, "Apply board setup");
        assert!(Arc::ptr_eq(&changed, &h.state().session.snapshot().unwrap()));
        assert!(h.state().session.project().unwrap().board_target().is_none());
        click(&mut h, "Cancel");
    }
}

/// Empty PCB arrangements retain a project-scoped presentation target, never a fake board UUID.
#[test]
fn empty_board_view_roundtrips_its_presentation_and_keeps_window_controls() {
    let mut session = pcbcraft_engine::Session::default();
    session.apply("project.new", &Value::Null).unwrap();
    let mut view = EditorView::new(ViewId(4));
    view.sync(&session);
    view.switch(Workspace::Board, &session);
    view.sync(&session);
    let saved = view.saved_state(&session).unwrap();
    let restored = EditorView::from_state(ViewId(5), &saved, &session);
    assert_eq!(restored.workspace, Workspace::Board);
    assert!(restored.board.target.is_none());
    assert!(restored.control_input(&session).is_some());
    assert_eq!(restored.saved_state(&session).unwrap(), saved);

    session.apply("pcb.create_board", &json!({"expected_revision":session.revision()})).unwrap();
    let restored = EditorView::from_state(ViewId(6), &saved, &session);
    assert_eq!(restored.board.target, session.project().unwrap().board_target());
    assert!(!restored.unavailable());
}

/// A package can be assigned, saved and reopened entirely in capture, then adopted by an
/// explicitly created board and placed through Update PCB with its custom mapping intact.
#[test]
fn footprint_chooser_does_not_create_a_board_for_schematic_only_parts() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 1000.));
    resistor_at_origin(&mut h);
    let component = h.state().session.project().unwrap().components().next().unwrap().id();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().begin_footprint_assignment(Some(component.clone()));
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Footprint(_)));
    click(&mut h, "basic-components / Resistor 0402 (1005 metric) · r4");
    assert!(h.query_by_label("Place on board").is_none());
    click(&mut h, "Close");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.state_mut().begin_footprint_assignment(Some(component.clone()));
    h.run();
    click(&mut h, "basic-components / Resistor 0402 (1005 metric) · r4");
    click(&mut h, "Terminal 1");
    click(&mut h, "Pad 2");
    click(&mut h, "Terminal 2");
    click(&mut h, "Pad 1");
    click(&mut h, "Assign");
    assert!(h.state().session.project().unwrap().board_target().is_none());
    assert_eq!(h.state().session.inspect()["project"]["footprint_assignments"][0]["mapping"], json!({"1":"2","2":"1"}));
    click(&mut h, "Close");
    let saved = pcbcraft_engine::persistence::encode_packed(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().session.open_snapshot(pcbcraft_engine::persistence::decode_packed(&saved).unwrap().project);
    h.run();
    assert!(h.state().session.project().unwrap().board_document_path().is_none());
    h.state_mut().begin_footprint_assignment(Some(component));
    h.run();
    let revision = h.state().session.revision();
    click(&mut h, "Assign");
    assert_eq!(h.state().session.revision(), revision, "Reopening preserves the saved choice without another edit");
    click(&mut h, "Close");
    let view = h.state().views.active.id();
    h.state_mut().begin_board_update(view).unwrap();
    h.run();
    click(&mut h, "Create board");
    assert!(h.state().session.project().unwrap().board_target().is_some());
    assert!(!h.get_by_label("Update PCB").accesskit_node().is_disabled());
    click(&mut h, "Update PCB");
    assert!(h.state().views.active.board.placement.is_some());
    assert!(matches!(h.state().dialog, Dialog::None));
    let point = h.get_by_label("PCB canvas").rect().center();
    click_canvas_at(&mut h, point);
    assert_eq!(h.state().session.inspect()["project"]["board"]["footprints"][0]["mapping"], json!({"1":"2","2":"1"}));
}

/// Live assignment uses the same boardless command path and GUI undo; modal ownership and
/// the absence of a physical placement target remain enforced.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_boardless_assignment_shares_history_and_cannot_place() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    let before = h.state().session.snapshot().unwrap();
    let inspected = h.state().session.inspect();
    let part = &inspected["project"]["components"][0];
    let component = &part["uuid"];
    let request = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::ASSIGN_FOOTPRINT,"params":{
        "component":component,"library":"basic-components","definition":"resistor-0402","definition_revision":4,
        "mapping":{"1":"1","2":"2"},"expected_revision":h.state().session.revision()}}});
    let ctx = h.ctx.clone();
    h.state_mut().begin_footprint_assignment(Some(part["id"].as_str().unwrap().to_owned()));
    h.run();
    assert!(pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx }, &request).is_err());
    click(&mut h, "Close");
    pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx }, &request).unwrap();
    h.run();
    assert!(h.state().session.project().unwrap().board_target().is_none());
    assert_eq!(h.state().session.project().unwrap().footprint_assignments().len(), 1);
    let assigned = h.state().session.snapshot().unwrap();
    let place = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT,"params":{
        "component":component,"x_nm":0,"y_nm":0,"expected_revision":h.state().session.revision()}}});
    assert!(pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx }, &place).is_err());
    assert!(Arc::ptr_eq(&assigned, &h.state().session.snapshot().unwrap()));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    crate::tests::assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// A press cannot follow project replacement or reopen, even when the release arrives at the same location.
#[test]
fn pending_create_board_click_cannot_follow_project_replacement_or_reopen() {
    for reopen in [false, true] {
        let mut h = harness();
        new_project(&mut h);
        click(&mut h, "Choose workspace");
        click(&mut h, "PCB Layout");
        let point = h.get_by_label("Create board").rect().center();
        h.event(egui::Event::PointerMoved(point));
        h.event(egui::Event::PointerButton { pos: point, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.run();
        let snapshot = h.state().session.snapshot().unwrap();
        if reopen {
            h.state_mut().session.open_snapshot(snapshot);
        } else {
            h.state_mut().run("project.new", &Value::Null);
        }
        h.run();
        let before_release = h.state().session.snapshot().unwrap();
        h.event(egui::Event::PointerButton { pos: point, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(h.state().session.project().unwrap().board_target().is_none());
        assert!(Arc::ptr_eq(&h.state().session.snapshot().unwrap(), &before_release));
    }
}

/// Repeated clicks cannot bypass setup or create another board or an extra undo entry.
#[test]
fn repeated_create_board_clicks_only_create_one_board() {
    let mut h = harness();
    new_project(&mut h);
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let point = h.get_by_label("Create board").rect().center();
    click(&mut h, "Create board");
    let created = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    assert!(h.state().session.project().unwrap().board_target().is_none());
    click_canvas_at(&mut h, point);
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&h.state().session.snapshot().unwrap(), &created));
    click(&mut h, "Apply board setup");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.project().unwrap().boards().count(), 1);
}
