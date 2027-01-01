use super::*;
use crate::editor_view::DocumentTarget;
use pcbcraft_engine::{
    hierarchy as engine,
    persistence::{decode_documents, encode_documents},
    schematic::Point,
};

/// Exercise actual placement controls at normal and compact widths.
fn hierarchy_harness(width: f32) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Hierarchy"}));
    let mut h = Harness::builder()
        .with_step_dt(0.05)
        .with_size(egui::vec2(width, 900.))
        .with_max_steps(40)
        .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// Filtered hierarchy objects cannot capture body/corner drags or hover editing shortcuts.
#[test]
fn selection_filters_block_hierarchy_picks_and_hover_edits() {
    let mut h = hierarchy_harness(1400.);
    let revision = h.state().session.revision();
    h.state_mut().run(engine::CREATE_CHILD, &json!({"name":"Child","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let id = h.state().views.active.id();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().set_selection_filters(id, &json!({"sheets":false})).unwrap();
    let canvas = h.get_by_label("Schematic canvas").rect();
    let origin = h.state().views.active.camera.screen(Point { x_nm: 0, y_nm: 0 }, canvas);
    point_click(&mut h, origin);
    h.hover_at(origin);
    h.key_press(Key::E);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().views.active.schematic.selected_hierarchy.is_none());
    h.drag_at(origin);
    h.run();
    h.hover_at(origin + egui::vec2(30., 30.));
    h.run();
    h.drop_at(origin + egui::vec2(30., 30.));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    let revision = h.state().session.revision();
    h.state_mut().run(
        engine::ADD_LABEL,
        &json!({"name":"DATA","direction":"input","x_nm":-30*pcbcraft_engine::schematic::GRID_NM,"y_nm":0,"expected_revision":revision}),
    );
    h.run();
    h.state_mut().set_selection_filters(id, &json!({"labels":false})).unwrap();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let rect = h.get_by_label("Schematic canvas").rect();
    let label = h.state().views.active.camera.screen(Point { x_nm: -32 * pcbcraft_engine::schematic::GRID_NM, y_nm: 0 }, rect);
    h.hover_at(label);
    h.run();
    h.key_press(Key::M);
    h.run();
    h.key_press(Key::E);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Replace the focused form field and commit using its real button.
fn name(h: &mut Harness<'_, PcbApp>, value: &str) {
    h.get_by_label("Name").click();
    h.run();
    clear_name(h);
    h.get_by_label("Name").type_text(value);
    h.run();
    click(h, "OK");
}

/// Name a new hierarchical label in the form H opened, place it with a click on `canvas`, and
/// close the form that repeated placement then opens for the next label.
fn place_label(h: &mut Harness<'_, PcbApp>, canvas: &str, value: &str) {
    name(h, value);
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    click(h, canvas);
    h.key_press(Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
}

/// Send a complete pointer click at a model-derived position, with explicit timing frames.
fn point_click(h: &mut Harness<'_, PcbApp>, point: egui::Pos2) {
    h.hover_at(point);
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: point, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
}

/// Accepting the suggested name succeeds after deletion and skips consecutive names
/// regardless of case; creating the child still occupies exactly one undo step.
#[test]
fn default_child_sheet_name_skips_existing_names() {
    use pcbcraft_engine::sheets::{CREATE_SHEET, DELETE_SHEET};

    for (names, delete, expected) in
        [(vec!["Sheet 3", "Discard"], Some("Discard"), "Sheet 4"), (vec!["sHeEt 3"], None, "Sheet 4"), (vec!["Sheet 4", "SHEET 5"], None, "Sheet 6")]
    {
        let mut h = hierarchy_harness(1400.);
        for name in names {
            let revision = h.state().session.revision();
            h.state_mut().run(CREATE_SHEET, &json!({"name":name,"expected_revision":revision}));
        }
        if let Some(name) = delete {
            let sheet = h.state().session.project().unwrap().sheets().find(|sheet| sheet.name == name).unwrap().target;
            let revision = h.state().session.revision();
            h.state_mut().run(DELETE_SHEET, &json!({"sheet":sheet.id(),"expected_revision":revision}));
        }
        h.run();
        let before = h.state().session.snapshot().unwrap();
        h.key_press(Key::S);
        h.run();
        click(&mut h, "Schematic canvas");
        assert_eq!(h.get_by_label("Name").value().as_deref(), Some(expected));
        click(&mut h, "OK");
        assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
        let project = h.state().session.project().unwrap();
        assert_eq!(project.sheets().len(), before.sheets().len() + 1);
        let child = project.child_sheet(project.sheet_symbols()[0].id).unwrap();
        assert_eq!(project.sheets().find(|sheet| sheet.target == child).unwrap().name, expected);
        h.state_mut().run("edit.undo", &Value::Null);
        crate::tests::assert_same_content(&before, &h.state().session.snapshot().unwrap());
    }
}

/// H opens the label form with an empty, focused name: OK is unavailable and neither OK nor
/// Enter creates a label. Typing straight away names the label exactly (#2122).
#[test]
fn a_new_hierarchical_label_starts_without_a_name() {
    let mut h = hierarchy_harness(1400.);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.key_press(Key::H);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Hierarchy(_)));
    assert_eq!(h.get_by_label("Name").value().unwrap_or_default(), "");
    assert!(h.get_by_label("OK").accesskit_node().is_disabled());
    h.get_by_label("Name").type_text("SCL");
    h.run();
    assert!(!h.get_by_label("OK").accesskit_node().is_disabled());
    clear_name(&mut h);
    click(&mut h, "OK");
    h.key_press(Key::Enter);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Hierarchy(_)), "{:?}", h.state().dialog);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.get_by_label("Name").click();
    h.run();
    h.get_by_label("Name").type_text("SDA");
    h.run();
    click(&mut h, "OK");
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Schematic canvas");
    let names: Vec<String> = h.state().session.project().unwrap().hierarchical_labels().iter().map(|label| label.name.clone()).collect();
    assert_eq!(names, ["SDA"]);
}

/// H opens the label form before anything follows the pointer, as L does. Enter starts the
/// named preview without editing the document; R turns it; a click adds the label with that
/// name, direction and facing at the clicked grid point as one undo step. Repeated placement
/// then opens the form for the next label, keeping the direction (#2137).
#[test]
fn h_names_a_hierarchical_label_before_it_follows_the_pointer() {
    let mut h = hierarchy_harness(1400.);
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    h.key_press(Key::H);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Hierarchy(_)), "{:?}", h.state().dialog);
    assert!(h.state().views.active.schematic.tool.is_none());
    let combo = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Direction").rect().center();
    same_frame_click(&mut h, combo);
    let option = h.query_all_by_label("Output").last().unwrap().rect().center();
    same_frame_click(&mut h, option);
    assert!(matches!(h.state().dialog, Dialog::Hierarchy(_)), "{:?}", h.state().dialog);
    h.get_by_label("Name").click();
    h.run();
    h.get_by_label("Name").type_text("RESET");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    let preview = |h: &Harness<'_, PcbApp>| match &h.state().views.active.schematic.tool {
        Some(Tool::Hierarchy { new_label: Some(label), .. }) => Some(label.clone()),
        _ => None,
    };
    let label = preview(&h).expect("Enter starts the named preview");
    assert_eq!((label.name.as_str(), label.direction), ("RESET", engine::Direction::Output));
    assert_eq!(label.orientation, engine::default_orientation(engine::Direction::Output));
    assert_eq!(h.state().session.revision(), revision);

    let rect = h.get_by_label("Schematic canvas").rect();
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let pos = h.state().views.active.camera.screen(Point { x_nm: 6 * grid, y_nm: -4 * grid }, rect);
    h.hover_at(pos);
    h.run();
    h.key_press(Key::R);
    h.run();
    let turned = engine::turned_orientation(label.orientation);
    assert_eq!(preview(&h).map(|label| label.orientation), Some(turned));
    h.key_press_modifiers(Modifiers::SHIFT, Key::R);
    h.run();
    assert_eq!(preview(&h).map(|new| new.orientation), Some(label.orientation), "Shift+R turns the preview back");
    h.key_press(Key::R);
    h.run();
    assert_eq!(preview(&h).map(|label| label.orientation), Some(turned));
    assert_eq!(h.state().session.revision(), revision);

    let at = h.state().views.active.camera.snap(pos, rect);
    point_click(&mut h, pos);
    h.run();
    let labels = h.state().views.active.snapshot(&h.state().session).unwrap().hierarchical_labels().to_vec();
    assert_eq!(labels.len(), 1);
    assert_eq!((labels[0].name.as_str(), labels[0].direction, labels[0].at), ("RESET", engine::Direction::Output, at));
    assert_eq!(labels[0].orientation(), turned);
    match &h.state().dialog {
        Dialog::Hierarchy(_) => {}
        other => panic!("repeated placement reopens the form: {other:?}"),
    }
    assert_eq!(h.get_by_label("Name").value().unwrap_or_default(), "");
    h.key_press(Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    assert!(h.state().views.active.schematic.tool.is_none());
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    crate::tests::assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// Escape in the new label's form, or Escape while its preview follows the pointer, leaves the
/// document untouched; a later canvas click places nothing.
#[test]
fn escape_leaves_a_new_hierarchical_label_unplaced() {
    let mut h = hierarchy_harness(1400.);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.key_press(Key::H);
    h.run();
    h.get_by_label("Name").type_text("IRQ");
    h.run();
    h.key_press(Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    assert!(h.state().views.active.schematic.tool.is_none());

    h.key_press(Key::H);
    h.run();
    h.get_by_label("Name").type_text("IRQ");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Hierarchy { new_label: Some(_), .. })));
    let rect = h.get_by_label("Schematic canvas").rect();
    h.hover_at(rect.center());
    h.run();
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    click(&mut h, "Schematic canvas");
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// The suggested child-sheet name and an existing label's name open selected, so typing
/// replaces them rather than appending.
#[test]
fn typing_replaces_a_suggested_or_current_name() {
    let mut h = hierarchy_harness(1400.);
    h.key_press(Key::S);
    h.run();
    click(&mut h, "Schematic canvas");
    assert_eq!(h.get_by_label("Name").value().as_deref(), Some("Sheet 2"));
    h.get_by_label("Name").type_text("Power");
    h.run();
    assert_eq!(h.get_by_label("Name").value().as_deref(), Some("Power"));
    click(&mut h, "OK");
    let project = h.state().session.project().unwrap();
    let child = project.child_sheet(project.sheet_symbols()[0].id).unwrap();
    assert_eq!(project.sheets().find(|sheet| sheet.target == child).unwrap().name, "Power");

    let mut h = hierarchy_harness(1400.);
    let revision = h.state().session.revision();
    h.state_mut().run(engine::ADD_LABEL, &json!({"name":"DATA","direction":"input","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let id = h.state().session.project().unwrap().hierarchical_labels()[0].id;
    let source = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().hierarchy_action(source, crate::hierarchy::Kind::Label, id, crate::hierarchy::Action::Edit);
    h.run();
    assert_eq!(h.get_by_label("Name").value().as_deref(), Some("DATA"));
    h.get_by_label("Name").type_text("CLK");
    h.run();
    click(&mut h, "OK");
    assert_eq!(h.state().session.project().unwrap().hierarchical_labels()[0].name, "CLK");
}

/// S placement, Browser navigation, label placement, double-click entry and Alt+Backspace
/// use persistent document identities and survive save/reopen at both supported widths.
#[test]
fn hierarchical_sheet_and_label_workflow() {
    for width in [1400., 700.] {
        let mut h = hierarchy_harness(width);
        let parent = h.state().session.project().unwrap().sheet_target();
        h.key_press(Key::S);
        h.run();
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Hierarchy { kind: crate::hierarchy::Kind::Sheet, .. })));
        click(&mut h, "Schematic canvas");
        name(&mut h, "Power");
        assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
        let block = h.state().session.project().unwrap().sheet_symbols()[0].clone();
        let child = h.state().session.project().unwrap().child_sheet(block.id).unwrap();
        assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(parent)));
        click(&mut h, "Power");
        assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(child)));
        h.key_press(Key::H);
        h.run();
        place_label(&mut h, "Schematic canvas", "ENABLE");
        assert_eq!(h.state().views.active.snapshot(&h.state().session).unwrap().hierarchical_labels()[0].name, "ENABLE");
        h.key_press_modifiers(Modifiers::ALT, Key::Backspace);
        h.run();
        assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(parent)));
        let project = h.state().views.active.snapshot(&h.state().session).unwrap();
        assert_eq!(project.sheet_pins(&project.sheet_symbols()[0]).next().unwrap().label.name, "ENABLE");
        let rect = h.get_by_label("Schematic canvas").rect();
        let inside = h.state().views.active.camera.screen(
            Point { x_nm: block.at.x_nm + 4 * pcbcraft_engine::schematic::GRID_NM, y_nm: block.at.y_nm + 3 * pcbcraft_engine::schematic::GRID_NM },
            rect,
        );
        point_click(&mut h, inside);
        point_click(&mut h, inside);
        h.run();
        assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(child)));
        let docs = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let loaded = decode_documents(&docs).unwrap();
        assert_eq!(loaded.parent_sheet(child), Some(parent));
        assert_eq!(docs, encode_documents(loaded).unwrap());
    }
}

/// An edit prepared on an earlier revision never mutates the newly focused/reopened document.
#[test]
fn stale_hierarchy_form_is_inert_and_creation_undoes_as_one_step() {
    let mut h = hierarchy_harness(1400.);
    let before = h.state().session.snapshot().unwrap();
    h.key_press(Key::S);
    h.run();
    click(&mut h, "Schematic canvas");
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Other","expected_revision":revision}));
    let changed = h.state().session.snapshot().unwrap();
    h.run();
    click(&mut h, "OK");
    assert!(Arc::ptr_eq(&changed, &h.state().session.snapshot().unwrap()));
    assert!(h.state().message.as_deref().unwrap().contains("changed"));
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    let revision = h.state().session.revision();
    h.state_mut().run(engine::CREATE_CHILD, &json!({"name":"Child","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    assert_eq!(h.state().session.project().unwrap().sheets().len(), 2);
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    crate::tests::assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// A child label added from another pane updates the parent's pins without changing either
/// pane's document or camera. Delayed canvas actions cannot acquire the other pane's authority.
#[test]
fn hierarchy_edits_stay_bound_to_their_split_pane() {
    let mut h = hierarchy_harness(1400.);
    let revision = h.state().session.revision();
    h.state_mut().run(engine::CREATE_CHILD, &json!({"name":"Child","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let parent = h.state().session.project().unwrap().sheet_target();
    let child = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let ctx = h.ctx.clone();
    h.state_mut().split_editors(&ctx, true);
    h.run();
    let first = h.state().views.active.id();
    let before = h.state().views.active.camera.saved_state();
    click(&mut h, "Schematic canvas 2");
    click(&mut h, "Child");
    let second = h.state().views.active.id();
    assert_ne!(first, second);
    h.key_press(Key::H);
    h.run();
    place_label(&mut h, &format!("Schematic canvas {}", second.0 + 1), "DATA");
    let p = h.state().session.project().unwrap();
    assert_eq!(p.sheet_pins(&p.sheet_symbols()[0]).next().unwrap().label.name, "DATA");
    assert_eq!(h.state().views.view(first).unwrap().target(), Some(DocumentTarget::Sheet(parent)));
    assert_eq!(h.state().views.view(first).unwrap().camera.saved_state(), before);
    assert_eq!(h.state().views.view(second).unwrap().target(), Some(DocumentTarget::Sheet(child)));
}

/// Hovered hierarchy edits take precedence over a component selected earlier, so M/E/Delete
/// cannot silently edit or remove that unrelated symbol.
#[test]
fn hierarchy_shortcuts_do_not_edit_an_old_component_selection() {
    let mut h = hierarchy_harness(1400.);
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":20_000_000,"y_nm":0,"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(engine::ADD_LABEL, &json!({"name":"DATA","direction":"input","x_nm":0,"y_nm":0,"expected_revision":revision}));
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    h.state_mut().select(Selection::one_symbol(symbol.clone()));
    h.run();
    let rect = h.get_by_label("Schematic canvas").rect();
    let pointer = h.state().views.active.camera.screen(Point { x_nm: -2 * pcbcraft_engine::schematic::GRID_NM, y_nm: 0 }, rect);
    h.hover_at(pointer);
    h.run();
    let before_move = h.state().session.inspect();
    h.key_press(Key::M);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Hierarchy { kind: crate::hierarchy::Kind::Label, .. })));
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(h.state().session.inspect(), before_move);
    h.hover_at(pointer);
    h.run();
    h.key_press(Key::E);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Hierarchy(_)));
    name(&mut h, "RENAMED");
    h.hover_at(pointer);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    assert!(h.state().session.project().unwrap().hierarchical_labels().is_empty());
    assert_eq!(h.state().session.project().unwrap().symbols()[0].id(), symbol);
}

#[test]
fn a_clicked_hierarchical_label_remains_selected_off_hover() {
    let mut h = hierarchy_harness(1400.);
    let revision = h.state().session.revision();
    h.state_mut().run(engine::ADD_LABEL, &json!({"name":"Fan Power","direction":"output","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let id = h.state().session.project().unwrap().hierarchical_labels()[0].id;
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let text = screen(&h, Point { x_nm: 3 * grid, y_nm: 0 });
    point_click(&mut h, text);
    assert_eq!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::Label, id)));
    let away = screen(&h, Point { x_nm: 0, y_nm: 4 * grid });
    h.hover_at(away);
    h.run();
    h.key_press(Key::E);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Hierarchy(_)));
    name(&mut h, "Fan Supply");
    assert_eq!(h.state().session.project().unwrap().hierarchical_labels()[0].name, "Fan Supply");
    h.hover_at(away);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    assert!(h.state().session.project().unwrap().hierarchical_labels().is_empty());
    assert!(h.state().views.active.schematic.selected_hierarchy.is_none());
}

#[test]
fn hierarchical_label_anchor_starts_wiring_and_ribbon_moves_the_selected_label() {
    let mut h = hierarchy_harness(1400.);
    let revision = h.state().session.revision();
    h.state_mut().run(engine::ADD_LABEL, &json!({"name":"Fan Power","direction":"output","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let label = h.state().session.project().unwrap().hierarchical_labels()[0].id;
    let anchor = screen(&h, Point { x_nm: 0, y_nm: 0 });
    point_click(&mut h, anchor);
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: Some(_), .. })));
    assert!(h.state().views.active.schematic.selected_hierarchy.is_none());
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    let text = screen(&h, Point { x_nm: 3 * pcbcraft_engine::schematic::GRID_NM, y_nm: 0 });
    point_click(&mut h, text);
    assert_eq!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::Label, label)));
    click(&mut h, "Move selected object (M)");
    assert!(
        matches!(h.state().views.active.schematic.tool, Some(Tool::Hierarchy { kind: crate::hierarchy::Kind::Label, id: Some(id), .. }) if id == label)
    );
}

/// Build original geometry through commands and clear floating panels for coordinate gestures.
pub(crate) fn movable_sheet(width: f32) -> Harness<'static, PcbApp> {
    let mut h = hierarchy_harness(width);
    let revision = h.state().session.revision();
    h.state_mut().run(engine::CREATE_CHILD, &json!({"name":"Power","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.state_mut().browser.open = false;
    h.state_mut().views.active.filters_open = false;
    h.run();
    h
}

/// Project model points using this pane's current camera and actual canvas rectangle.
pub(crate) fn screen(h: &Harness<'_, PcbApp>, point: Point) -> egui::Pos2 {
    h.state().views.active.camera.screen(point, h.get_by_label("Schematic canvas").rect())
}

/// Direct mouse movement retains its grab offset. Corners resize from the opposite corner,
/// and each complete gesture is one undoable edit, at normal and compact sizes.
#[test]
fn sheet_body_and_title_drag_and_four_corner_resize() {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    for width in [1400., 700.] {
        let mut h = movable_sheet(width);
        let before = h.state().session.snapshot().unwrap();
        let top = screen(&h, Point { x_nm: 0, y_nm: 0 }).y;
        let title = h
            .output()
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == "Power" => Some(text),
                _ => None,
            })
            .unwrap();
        assert!(title.pos.y + title.galley.size().y < top, "sheet name must clear the outline");
        let from = screen(&h, Point { x_nm: 4 * grid, y_nm: 3 * grid });
        let to = from + egui::vec2(50., 30.);
        h.drag_at(from);
        h.run();
        h.hover_at(to);
        h.run();
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::SheetGesture { .. })));
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        h.drop_at(to);
        h.run();
        let moved = h.state().session.snapshot().unwrap();
        assert_eq!(moved.sheet_symbols()[0].at, Point { x_nm: 5 * grid, y_nm: 3 * grid });
        h.state_mut().run("edit.undo", &Value::Null);
        h.run();
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        // The name is outside the outline and remains a pickup target.
        let title = screen(&h, Point { x_nm: 2 * grid, y_nm: 0 }) - egui::vec2(0., 10.);
        h.drag_at(title);
        h.run();
        h.hover_at(title + egui::vec2(-20., 20.));
        h.run();
        h.drop_at(title + egui::vec2(-20., 20.));
        h.run();
        assert_eq!(h.state().session.project().unwrap().sheet_symbols()[0].at, Point { x_nm: -2 * grid, y_nm: 2 * grid });
        h.state_mut().run("edit.undo", &Value::Null);
        h.run();
        for (x, y, dx, dy) in [(0, 0, -3, -2), (16, 0, 3, -2), (0, 10, -3, 2), (16, 10, 3, 2)] {
            let corner = screen(&h, Point { x_nm: x * grid, y_nm: y * grid });
            let target = corner + egui::vec2(dx as f32 * 10., dy as f32 * 10.);
            h.drag_at(corner);
            h.run();
            h.hover_at(target);
            h.run();
            assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
            h.drop_at(target);
            h.run();
            let p = h.state().session.project().unwrap();
            let block = &p.sheet_symbols()[0];
            let size = p.sheet_symbol_size(block);
            assert_eq!(size, Point { x_nm: 19 * grid, y_nm: 12 * grid });
            assert_eq!(block.at, Point { x_nm: if x == 0 { -3 * grid } else { 0 }, y_nm: if y == 0 { -2 * grid } else { 0 } });
            h.state_mut().run("edit.undo", &Value::Null);
            h.run();
            assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        }
    }
}

/// Cancellation, leaving the canvas and stale source revisions cannot publish a resize.
#[test]
fn cancelled_and_stale_sheet_gestures_leave_the_document_unchanged() {
    let mut h = movable_sheet(1400.);
    let before = h.state().session.snapshot().unwrap();
    let corner = screen(&h, Point { x_nm: 16 * pcbcraft_engine::schematic::GRID_NM, y_nm: 10 * pcbcraft_engine::schematic::GRID_NM });
    h.drag_at(corner);
    h.run();
    h.hover_at(corner + egui::vec2(30., 40.));
    h.run();
    h.key_press(Key::Escape);
    h.run();
    h.drop_at(corner + egui::vec2(30., 40.));
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.drag_at(corner);
    h.run();
    h.hover_at(egui::pos2(2., 2.));
    h.run();
    h.drop_at(egui::pos2(2., 2.));
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.drag_at(corner);
    h.run();
    h.hover_at(corner + egui::vec2(30., 40.));
    h.run();
    let revision = h.state().session.revision();
    h.state_mut().run("project.rename", &json!({"name":"Changed"}));
    h.run();
    let changed = h.state().session.snapshot().unwrap();
    assert_ne!(h.state().session.revision(), revision);
    h.drop_at(corner + egui::vec2(30., 40.));
    h.run();
    assert!(Arc::ptr_eq(&changed, &h.state().session.snapshot().unwrap()));
}

/// Resizing shows the connected route at the new pin before commit, then retains its exact
/// electrical identity and restores the original document with one Undo.
#[test]
fn resizing_sheet_previews_and_commits_attached_wire_geometry() {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = movable_sheet(1400.);
    let child = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let revision = h.state().session.revision();
    h.state_mut()
        .run(engine::ADD_LABEL, &json!({"sheet":child.id(),"name":"OUT","direction":"output","x_nm":0,"y_nm":0,"expected_revision":revision}));
    let p = h.state().session.project().unwrap();
    let pin = p.sheet_pins(&p.sheet_symbols()[0]).next().unwrap();
    let end = pcbcraft_engine::schematic::WireEndpoint::SheetPin(pin.label.id);
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::DRAW_WIRE,
        &json!({"from":end.inspect(),"to":{"x_nm":28*grid,"y_nm":4*grid},"bends":[],"auto_heal":false,"expected_revision":revision}),
    );
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let from = screen(&h, Point { x_nm: 16 * grid, y_nm: 10 * grid });
    let to = screen(&h, Point { x_nm: 20 * grid, y_nm: 12 * grid });
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    let preview_pin = screen(&h, Point { x_nm: 20 * grid, y_nm: 4 * grid });
    assert!(
        h.output()
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape,egui::Shape::Path(path) if path.points.len()==2 && path.points[0].distance(preview_pin)<0.1)),
        "wire preview must follow the resized pin"
    );
    h.drop_at(to);
    h.run();
    assert_eq!(h.state().session.project().unwrap().endpoint_position(end), Some(Point { x_nm: 20 * grid, y_nm: 4 * grid }));
    assert_eq!(h.state().session.project().unwrap().wires()[0].endpoints()[0], end);
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Press and release the primary button within one frame, as a quick native click arrives (the
/// harness queue would split them over two frames), so egui hit-tests the layers as for a user.
/// The Direction list of a reopened hierarchical label form opens above the form: picking a
/// direction keeps the form open and the label is created with that direction.
#[test]
fn a_reopened_label_form_takes_its_direction_pick() {
    let mut h = hierarchy_harness(1400.);
    let direction = |h: &Harness<'_, PcbApp>| h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Direction").rect().center();
    h.key_press(Key::H);
    h.run();
    let at = direction(&h);
    same_frame_click(&mut h, at);
    h.key_press(Key::Escape);
    h.run();
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    h.key_press(Key::H);
    h.run();
    let at = direction(&h);
    same_frame_click(&mut h, at);
    let option = h.query_all_by_label("Bidirectional").last().unwrap().rect().center();
    same_frame_click(&mut h, option);
    assert!(matches!(h.state().dialog, Dialog::Hierarchy(_)), "the pick closed the form: {:?}", h.state().dialog);
    place_label(&mut h, "Schematic canvas", "ENABLE");
    let project = h.state().views.active.snapshot(&h.state().session).unwrap();
    let label = &project.hierarchical_labels()[0];
    assert_eq!((label.name.as_str(), format!("{:?}", label.direction).as_str()), ("ENABLE", "Bidirectional"));
}

/// A sheet with output pin `OUT` (right edge, 4 grid down) wired to a free point at (28, 4) grid.
/// Returns the pin's label ID.
pub(crate) fn wired_sheet_pin(h: &mut Harness<'_, PcbApp>) -> u64 {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let child = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let revision = h.state().session.revision();
    h.state_mut()
        .run(engine::ADD_LABEL, &json!({"sheet":child.id(),"name":"OUT","direction":"output","x_nm":0,"y_nm":0,"expected_revision":revision}));
    let p = h.state().session.project().unwrap();
    let pin = p.sheet_pins(&p.sheet_symbols()[0]).next().unwrap().label.id;
    let end = pcbcraft_engine::schematic::WireEndpoint::SheetPin(pin);
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::DRAW_WIRE,
        &json!({"from":end.inspect(),"to":{"x_nm":28*grid,"y_nm":4*grid},"bends":[],"auto_heal":false,"expected_revision":revision}),
    );
    h.run();
    pin
}

/// Dragging a sheet pin slides it onto another edge with a live wire preview; the release
/// commits one undo step. The live MCP test compares it with `schematic.move_sheet_pin`.
#[test]
fn dragging_a_sheet_pin_moves_it_and_its_wire() {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = movable_sheet(1400.);
    let pin = wired_sheet_pin(&mut h);
    let end = pcbcraft_engine::schematic::WireEndpoint::SheetPin(pin);
    let before = h.state().session.snapshot().unwrap();
    let from = screen(&h, Point { x_nm: 16 * grid, y_nm: 4 * grid });
    // Below the box: the pin follows to the nearest point of the bottom edge.
    let to = screen(&h, Point { x_nm: 10 * grid, y_nm: 13 * grid });
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::SheetGesture { .. })));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    let preview_pin = screen(&h, Point { x_nm: 10 * grid, y_nm: 10 * grid });
    assert!(
        h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Path(path) if path.points[0].distance(preview_pin) < 0.1)),
        "wire preview must start at the moved pin"
    );
    h.drop_at(to);
    h.run();
    let moved = h.state().session.snapshot().unwrap();
    assert_eq!(moved.endpoint_position(end), Some(Point { x_nm: 10 * grid, y_nm: 10 * grid }));
    assert_eq!(moved.wires()[0].endpoints()[0], end);
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// The pin that grew an automatic box can be dragged onto the bottom edge: the release places
/// it on the box the preview keeps, not on the smaller box its old slot no longer grows.
#[test]
fn the_pin_that_grew_the_box_drops_on_its_bottom_edge() {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = movable_sheet(1400.);
    let child = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    for (index, name) in ["A", "B", "C", "D", "E"].into_iter().enumerate() {
        let revision = h.state().session.revision();
        let y = index as i64 * grid;
        h.state_mut()
            .run(engine::ADD_LABEL, &json!({"sheet":child.id(),"name":name,"direction":"input","x_nm":0,"y_nm":y,"expected_revision":revision}));
    }
    h.run();
    let p = h.state().session.project().unwrap();
    let block = p.sheet_symbols()[0].clone();
    let size = p.sheet_symbol_size(&block);
    let (pin, from) = p.sheet_pins(&block).max_by_key(|pin| pin.at.y_nm).map(|pin| (pin.label.id, pin.at)).unwrap();
    assert!(block.size.is_none() && from.y_nm + 2 * grid >= size.y_nm, "the lowest pin grows the box: {from:?} in {size:?}");
    let target = Point { x_nm: 4 * grid, y_nm: size.y_nm };
    let to = screen(&h, target);
    h.drag_at(screen(&h, from));
    h.run();
    h.hover_at(to);
    h.run();
    h.drop_at(to);
    h.run();
    let end = pcbcraft_engine::schematic::WireEndpoint::SheetPin(pin);
    assert_eq!(h.state().session.project().unwrap().endpoint_position(end), Some(target));
}

/// Zoomed out, neighbouring pins' hit areas overlap: a click on a pin's stub selects that pin,
/// not the one beside it.
#[test]
fn zoomed_out_a_click_selects_the_nearest_sheet_pin() {
    let mut h = movable_sheet(1400.);
    let child = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let grid = pcbcraft_engine::schematic::GRID_NM;
    for (index, name) in ["O1", "O2"].into_iter().enumerate() {
        let revision = h.state().session.revision();
        let y = index as i64 * grid;
        h.state_mut()
            .run(engine::ADD_LABEL, &json!({"sheet":child.id(),"name":name,"direction":"output","x_nm":0,"y_nm":y,"expected_revision":revision}));
    }
    h.state_mut().views.active.camera.set_zoom(6.0 / pcbcraft_chrome::theme::SCHEMATIC_GRID_SPACING);
    h.run();
    let p = h.state().session.project().unwrap();
    let mut pins: Vec<_> = p.sheet_pins(&p.sheet_symbols()[0]).map(|pin| (pin.at, pin.label.id)).collect();
    pins.sort_by_key(|(at, _)| at.y_nm);
    let (second_at, second) = pins[1];
    let gap = screen(&h, second_at).y - screen(&h, pins[0].0).y;
    assert!(gap < pcbcraft_chrome::theme::SCHEMATIC_PIN_HIT_RADIUS, "hit areas overlap: {gap}");
    let stub = screen(&h, second_at) - egui::vec2(3.5, 0.);
    point_click(&mut h, stub);
    h.run();
    assert_eq!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::SheetPin, second)));
}

/// Esc during a pin drag leaves the document untouched; hovering a pin and pressing M picks it
/// up, and a click places it.
#[test]
fn a_sheet_pin_drag_cancels_with_escape_and_m_picks_it_up() {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = movable_sheet(1400.);
    let pin = wired_sheet_pin(&mut h);
    let end = pcbcraft_engine::schematic::WireEndpoint::SheetPin(pin);
    let before = h.state().session.snapshot().unwrap();
    let from = screen(&h, Point { x_nm: 16 * grid, y_nm: 4 * grid });
    let to = screen(&h, Point { x_nm: 16 * grid, y_nm: 7 * grid });
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    h.drop_at(to);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    // Just outside the outline, still on the pin.
    h.hover_at(from + egui::vec2(3., 0.));
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::SheetGesture { .. })));
    let top = screen(&h, Point { x_nm: 6 * grid, y_nm: -2 * grid });
    point_click(&mut h, top);
    h.run();
    assert_eq!(h.state().session.project().unwrap().endpoint_position(end), Some(Point { x_nm: 6 * grid, y_nm: 0 }));
}

/// A point on the visible name of the `OUT` pin from [`wired_sheet_pin`], inside the box.
fn sheet_pin_name(h: &Harness<'_, PcbApp>) -> egui::Pos2 {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    screen(h, Point { x_nm: 16 * grid - 3 * grid / 2, y_nm: 4 * grid })
}

/// A click on a sheet pin's name selects that pin, as a click on a part selects the part: no
/// wire starts, the document is unchanged, and the editor inspection reports the pin.
#[test]
fn clicking_a_sheet_pin_name_selects_the_pin() {
    let mut h = movable_sheet(1400.);
    let pin = wired_sheet_pin(&mut h);
    let before = h.state().session.snapshot().unwrap();
    let name = sheet_pin_name(&h);
    point_click(&mut h, name);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none(), "{:?}", h.state().views.active.schematic.tool.as_ref().map(std::mem::discriminant));
    assert_eq!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::SheetPin, pin)));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    let view = &crate::window_commands::inspect_editor(h.state())["views"][0];
    assert_eq!(view["selected_hierarchy"], json!({"kind":"sheet_pin","id":format!("label-{pin}")}));
}

/// A drag that starts on a sheet pin's name moves the pin along the outline; the sheet stays.
#[test]
fn dragging_a_sheet_pin_by_its_name_moves_the_pin_not_the_sheet() {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = movable_sheet(1400.);
    let pin = wired_sheet_pin(&mut h);
    let end = pcbcraft_engine::schematic::WireEndpoint::SheetPin(pin);
    let at = h.state().session.project().unwrap().sheet_symbols()[0].at;
    let to = screen(&h, Point { x_nm: 6 * grid, y_nm: -2 * grid });
    let name = sheet_pin_name(&h);
    h.drag_at(name);
    h.run();
    h.hover_at(to);
    h.run();
    h.drop_at(to);
    h.run();
    let project = h.state().session.project().unwrap();
    assert_eq!(project.sheet_symbols()[0].at, at);
    assert_eq!(project.endpoint_position(end), Some(Point { x_nm: 6 * grid, y_nm: 0 }));
    assert_eq!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::SheetPin, pin)));
}

/// Wiring from an unwired sheet pin works as from a symbol pin end: a click on the pin's end, or
/// just outside the box beside it, starts a wire there.
#[test]
fn a_click_on_a_sheet_pin_end_still_starts_a_wire() {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = movable_sheet(1400.);
    wired_sheet_pin(&mut h);
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert!(h.state().session.project().unwrap().wires().is_empty());
    let end = screen(&h, Point { x_nm: 16 * grid, y_nm: 4 * grid });
    for at in [end, end + egui::vec2(6., 0.)] {
        point_click(&mut h, at);
        h.run();
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: Some(_), .. })), "click at {at:?}");
        assert!(h.state().views.active.schematic.selected_hierarchy.is_none());
        h.key_press(Key::Escape);
        h.run();
        h.key_press(Key::Escape);
        h.run();
    }
}

/// A selected sheet pin moves with M, G or the ribbon's Move from anywhere; Delete and Cut leave
/// it, and its child sheet's label, in place.
#[test]
fn a_selected_sheet_pin_moves_with_m_or_g_and_ignores_delete_and_cut() {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = movable_sheet(1400.);
    let pin = wired_sheet_pin(&mut h);
    let end = pcbcraft_engine::schematic::WireEndpoint::SheetPin(pin);
    let name = sheet_pin_name(&h);
    point_click(&mut h, name);
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let away = screen(&h, Point { x_nm: 30 * grid, y_nm: 20 * grid });
    h.hover_at(away);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()), "Delete");
    h.key_press_modifiers(Modifiers::COMMAND, Key::X);
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()), "Cut");
    assert_eq!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::SheetPin, pin)));
    assert!(h.get_by_label("Copy selected items").accesskit_node().is_disabled(), "a pin alone has nothing to copy");
    h.key_press(Key::G);
    h.run();
    assert!(matches!(&h.state().views.active.schematic.tool, Some(Tool::SheetGesture { drag, .. }) if drag.pin == Some(pin)), "G away from the pin");
    h.key_press(Key::Escape);
    h.run();
    click(&mut h, "Move selected object (M)");
    assert!(matches!(&h.state().views.active.schematic.tool, Some(Tool::SheetGesture { drag, .. }) if drag.pin == Some(pin)));
    let to = screen(&h, Point { x_nm: 16 * grid, y_nm: 8 * grid });
    point_click(&mut h, to);
    h.run();
    assert_eq!(h.state().session.project().unwrap().endpoint_position(end), Some(Point { x_nm: 16 * grid, y_nm: 8 * grid }));
}

/// The wire cursor shows only where a click starts a wire: on an unwired sheet pin's end, not
/// on its stub inside the box, where a click selects the pin.
#[test]
fn the_wire_cursor_shows_only_at_a_sheet_pin_end() {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = movable_sheet(1400.);
    wired_sheet_pin(&mut h);
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    let end = screen(&h, Point { x_nm: 16 * grid, y_nm: 4 * grid });
    let step = screen(&h, Point { x_nm: 17 * grid, y_nm: 4 * grid }).x - end.x;
    let stub = end - egui::vec2(0.4 * step, 0.);
    assert!(
        0.4 * step > pcbcraft_chrome::theme::SCHEMATIC_PIN_RADIUS && 0.4 * step < pcbcraft_chrome::theme::SCHEMATIC_PIN_HIT_RADIUS,
        "step {step}"
    );
    let mut cursor = |at| {
        h.hover_at(at);
        h.run();
        h.output().platform_output.cursor_icon
    };
    assert_eq!(cursor(end), egui::CursorIcon::None, "wire cursor at the pin end");
    assert_ne!(cursor(stub), egui::CursorIcon::None, "no wire cursor on the stub");
}

/// A sheet pin's context menu offers Move, which picks the pin up for a click, and no
/// clipboard rows: copying a pin would copy its child sheet's label.
#[test]
fn a_sheet_pin_context_menu_moves_the_pin() {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = movable_sheet(1400.);
    let pin = wired_sheet_pin(&mut h);
    let end = pcbcraft_engine::schematic::WireEndpoint::SheetPin(pin);
    let name = sheet_pin_name(&h);
    crate::tests::tool_modes::right_click(&mut h, name);
    assert!(h.query_by_label("Copy").is_none_or(|copy| !copy.rect().intersects(egui::Rect::from_center_size(name, egui::vec2(400., 400.)))));
    h.get_by_label("Move").click();
    h.run();
    assert!(matches!(&h.state().views.active.schematic.tool, Some(Tool::SheetGesture { drag, .. }) if drag.pin == Some(pin)));
    let to = screen(&h, Point { x_nm: 16 * grid, y_nm: 8 * grid });
    point_click(&mut h, to);
    h.run();
    assert_eq!(h.state().session.project().unwrap().endpoint_position(end), Some(Point { x_nm: 16 * grid, y_nm: 8 * grid }));
}

/// A drag that starts on a hierarchical label moves it, as a net label: no M key, and the
/// release places it where the pointer is, keeping the grab offset.
#[test]
fn dragging_a_hierarchical_label_moves_it_without_m() {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = hierarchy_harness(1400.);
    let revision = h.state().session.revision();
    h.state_mut().run(engine::ADD_LABEL, &json!({"name":"Fan Power","direction":"output","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let label = h.state().session.project().unwrap().hierarchical_labels()[0].id;
    let text = screen(&h, Point { x_nm: 3 * grid, y_nm: 0 });
    let to = screen(&h, Point { x_nm: 7 * grid, y_nm: 4 * grid });
    h.drag_at(text);
    h.run();
    h.hover_at(to);
    h.run();
    h.drop_at(to);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    let moved = &h.state().session.project().unwrap().hierarchical_labels()[0];
    assert_eq!((moved.id, moved.at), (label, Point { x_nm: 4 * grid, y_nm: 4 * grid }));
    assert_eq!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::Label, label)));
    // A drag from the label's anchor belongs to its wire end: the label stays.
    let (anchor, away) = (screen(&h, Point { x_nm: 4 * grid, y_nm: 4 * grid }), screen(&h, Point { x_nm: 9 * grid, y_nm: 8 * grid }));
    h.drag_at(anchor);
    h.run();
    h.hover_at(away);
    h.run();
    h.drop_at(away);
    h.run();
    assert_eq!(h.state().session.project().unwrap().hierarchical_labels()[0].at, Point { x_nm: 4 * grid, y_nm: 4 * grid });
}

/// Focus loss or disabled input during a hierarchical label drag cancels it, so the release
/// after focus or input returns cannot drop the label.
#[test]
fn a_hierarchical_label_drag_cancels_on_focus_loss_or_disabled_input() {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    for mode in ["focus", "dialog", "popup"] {
        let mut h = hierarchy_harness(1400.);
        let revision = h.state().session.revision();
        h.state_mut().run(engine::ADD_LABEL, &json!({"name":"Fan Power","direction":"output","x_nm":0,"y_nm":0,"expected_revision":revision}));
        h.run();
        let before = h.state().session.snapshot().unwrap();
        let text = screen(&h, Point { x_nm: 3 * grid, y_nm: 0 });
        let to = screen(&h, Point { x_nm: 7 * grid, y_nm: 4 * grid });
        h.drag_at(text);
        h.run();
        h.hover_at(to);
        h.run();
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Hierarchy { held: true, .. })), "{mode}");
        let popup = egui::Id::unique("label drag host popup");
        match mode {
            "focus" => h.event(egui::Event::WindowFocused(false)),
            "dialog" => h.state_mut().dialog = Dialog::About,
            _ => egui::Popup::open_id(&h.ctx, popup),
        }
        h.run();
        match mode {
            "focus" => h.event(egui::Event::WindowFocused(true)),
            "dialog" => h.state_mut().dialog = Dialog::None,
            _ => egui::Popup::close_id(&h.ctx, popup),
        }
        h.run();
        h.drop_at(to);
        h.run();
        assert!(h.state().views.active.schematic.tool.is_none(), "{mode}");
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()), "{mode}");
        assert_eq!(h.state().session.project().unwrap().hierarchical_labels()[0].at, Point { x_nm: 0, y_nm: 0 }, "{mode}");
    }
}

/// The hierarchical label `id` of the open sheet: its facing, name, direction and anchor.
fn label_pose(h: &Harness<'_, PcbApp>, id: u64) -> (pcbcraft_engine::schematic::PinOrientation, String, engine::Direction, Point) {
    let project = h.state().session.project().unwrap();
    let label = project.hierarchical_labels().iter().find(|label| label.id == id).unwrap();
    (label.orientation(), label.name.clone(), label.direction, label.at)
}

/// R turns a hovered or selected hierarchical label a quarter turn counterclockwise about its
/// anchor, X and Y mirror it, and each change is one undo step that keeps its name, direction
/// and anchor. A mirror along the facing changes nothing; the ribbon's Rotate and Mirror act on
/// the selected label (#2124).
#[test]
fn r_x_and_y_turn_a_hovered_or_selected_hierarchical_label() {
    use pcbcraft_engine::schematic::PinOrientation::{Down, Left, Right, Up};
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = hierarchy_harness(1400.);
    let revision = h.state().session.revision();
    h.state_mut().run(engine::ADD_LABEL, &json!({"name":"DATA","direction":"input","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let id = h.state().session.project().unwrap().hierarchical_labels()[0].id;
    let origin = Point { x_nm: 0, y_nm: 0 };
    assert_eq!(label_pose(&h, id), (Left, "DATA".into(), engine::Direction::Input, origin));

    // Hovered: R turns left to down; Undo restores the unstored default in one step.
    let text = screen(&h, Point { x_nm: -2 * grid, y_nm: 0 });
    h.hover_at(text);
    h.run();
    h.key_press(Key::R);
    h.run();
    assert_eq!(label_pose(&h, id), (Down, "DATA".into(), engine::Direction::Input, origin));
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_eq!(label_pose(&h, id).0, Left);
    assert_eq!(h.state().session.project().unwrap().hierarchical_labels()[0].orientation, None);
    h.hover_at(text);
    h.run();
    h.key_press(Key::X);
    h.run();
    assert_eq!(label_pose(&h, id), (Right, "DATA".into(), engine::Direction::Input, origin));

    // Selected, with the pointer away from it.
    let at = screen(&h, Point { x_nm: 3 * grid, y_nm: 0 });
    point_click(&mut h, at);
    assert_eq!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::Label, id)));
    h.hover_at(screen(&h, Point { x_nm: 0, y_nm: 8 * grid }));
    h.run();
    let revision = h.state().session.revision();
    h.key_press(Key::Y);
    h.run();
    assert_eq!(h.state().session.revision(), revision, "Y leaves a label facing right");
    for (key, facing) in [(Key::R, Up), (Key::Y, Down), (Key::X, Down), (Key::R, Right)] {
        h.key_press(key);
        h.run();
        assert_eq!(label_pose(&h, id), (facing, "DATA".into(), engine::Direction::Input, origin), "{key:?}");
    }
    assert_eq!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::Label, id)));

    click(&mut h, "Rotate selected object");
    assert_eq!(label_pose(&h, id).0, Up);
    click(&mut h, "Mirror selected symbol top to bottom (Y)");
    assert_eq!(label_pose(&h, id).0, Down);
    click(&mut h, "Mirror selected symbol left to right (X)");
    assert_eq!(label_pose(&h, id), (Down, "DATA".into(), engine::Direction::Input, origin));
}

/// Shift+R turns a hovered hierarchical label clockwise in one undo step, and the context menu's
/// Rotate Clockwise does the same.
#[test]
fn shift_r_turns_a_hierarchical_label_clockwise() {
    use pcbcraft_engine::schematic::PinOrientation::{Left, Right, Up};
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = hierarchy_harness(1400.);
    let revision = h.state().session.revision();
    h.state_mut().run(engine::ADD_LABEL, &json!({"name":"DATA","direction":"input","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let id = h.state().session.project().unwrap().hierarchical_labels()[0].id;
    assert_eq!(label_pose(&h, id).0, Left);
    let text = screen(&h, Point { x_nm: -2 * grid, y_nm: 0 });
    h.hover_at(text);
    h.run();
    let revision = h.state().session.revision();
    h.key_press_modifiers(Modifiers::SHIFT, Key::R);
    h.run();
    assert_eq!((label_pose(&h, id).0, h.state().session.revision()), (Up, revision + 1));
    // Facing up, the label's name runs above its anchor.
    let text = screen(&h, Point { x_nm: 0, y_nm: -2 * grid });
    crate::tests::tool_modes::right_click(&mut h, text);
    click(&mut h, "Rotate Clockwise");
    assert_eq!(label_pose(&h, id).0, Right);
}

/// The sheet pin's label ID, position and edge on the open parent sheet.
fn pin_pose(h: &Harness<'_, PcbApp>, pin: u64) -> (Point, pcbcraft_engine::hierarchy::PinEdge) {
    let project = h.state().session.project().unwrap();
    let block = &project.sheet_symbols()[0];
    project.sheet_pins(block).find(|candidate| candidate.label.id == pin).map(|candidate| (candidate.at, candidate.edge)).unwrap()
}

/// X moves a hovered or selected sheet pin on a left or right edge to the opposite edge at the
/// same height, and Y does the same between top and bottom. The other mirror and R leave the
/// pin where it is with a short message, and each move is one undo step (#2124).
#[test]
fn x_and_y_move_a_sheet_pin_to_the_opposite_edge_and_r_explains() {
    use pcbcraft_engine::hierarchy::PinEdge;
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = movable_sheet(1400.);
    let pin = wired_sheet_pin(&mut h);
    // Without the wire, so the pin crosses the box freely.
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    let right = Point { x_nm: 16 * grid, y_nm: 4 * grid };
    let left = Point { x_nm: 0, y_nm: 4 * grid };
    assert_eq!(pin_pose(&h, pin), (right, PinEdge::Right));

    // Hovered: X takes the pin to the left edge.
    h.hover_at(sheet_pin_name(&h));
    h.run();
    h.key_press(Key::X);
    h.run();
    assert_eq!(pin_pose(&h, pin), (left, PinEdge::Left));

    // Selected, with the pointer away: Y and R change nothing and say why; X takes it back.
    let at = screen(&h, Point { x_nm: 3 * grid / 2, y_nm: 4 * grid });
    point_click(&mut h, at);
    assert_eq!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::SheetPin, pin)));
    h.hover_at(screen(&h, Point { x_nm: 30 * grid, y_nm: 20 * grid }));
    h.run();
    let before = h.state().session.snapshot().unwrap();
    h.key_press(Key::Y);
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()), "Y on a left-edge pin");
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("Mirror X")), "{:?}", h.state().message);
    h.state_mut().message = None;
    h.key_press(Key::R);
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()), "R on a sheet pin");
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("another edge")), "{:?}", h.state().message);
    h.state_mut().message = None;
    click(&mut h, "Mirror selected symbol left to right (X)");
    assert_eq!(pin_pose(&h, pin), (right, PinEdge::Right));
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_eq!(pin_pose(&h, pin), (left, PinEdge::Left));

    // On the top edge, Y moves it to the bottom at the same position along the edge.
    let revision = h.state().session.revision();
    let block = h.state().session.project().unwrap().sheet_symbols()[0].id;
    h.state_mut().run(
        engine::MOVE_SHEET_PIN,
        &json!({"id":format!("sheet-symbol-{block}"),"pin":format!("label-{pin}"),"x_nm":6*grid,"y_nm":0,"expected_revision":revision}),
    );
    h.run();
    assert_eq!(pin_pose(&h, pin), (Point { x_nm: 6 * grid, y_nm: 0 }, PinEdge::Top));
    h.hover_at(screen(&h, Point { x_nm: 30 * grid, y_nm: 20 * grid }));
    h.run();
    h.key_press(Key::Y);
    h.run();
    assert_eq!(pin_pose(&h, pin), (Point { x_nm: 6 * grid, y_nm: 10 * grid }, PinEdge::Bottom));
}

/// Click at `at` while `modifiers` are held, then release them.
fn click_with(h: &mut Harness<'_, PcbApp>, at: egui::Pos2, modifiers: Modifiers) {
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers });
        h.run();
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run();
}

/// A hierarchical label selected alone by Ctrl+click, so it is the item selection rather than
/// the plain-click pick, takes R, X and Y with the pointer away as a plain-clicked one does, and
/// the ribbon's Rotate and Mirror act on it. With a second label in the selection, R and X turn
/// and mirror both labels as one group, each in one undo step.
#[test]
fn r_x_and_y_turn_a_hierarchical_label_selected_alone_by_ctrl_click() {
    use pcbcraft_engine::schematic::PinOrientation::{Down, Left, Right, Up};
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = hierarchy_harness(1400.);
    for (name, y) in [("DATA", 0), ("CLK", 6 * grid)] {
        let revision = h.state().session.revision();
        h.state_mut().run(engine::ADD_LABEL, &json!({"name":name,"direction":"input","x_nm":0,"y_nm":y,"expected_revision":revision}));
        h.run();
    }
    let ids: Vec<u64> = h.state().session.project().unwrap().hierarchical_labels().iter().map(|label| label.id).collect();
    let (data, clk) = (ids[0], ids[1]);
    let data_text = screen(&h, Point { x_nm: -2 * grid, y_nm: 0 });
    click_with(&mut h, data_text, Modifiers::CTRL);
    assert_eq!(h.state().views.active.schematic.selection.single_hierarchical_label(), Some(data));
    assert_eq!(h.state().views.active.schematic.selected_hierarchy, None);
    let away = screen(&h, Point { x_nm: 0, y_nm: 16 * grid });
    h.hover_at(away);
    h.run();
    for (key, facing) in [(Key::R, Down), (Key::Y, Up), (Key::R, Left), (Key::X, Right)] {
        h.key_press(key);
        h.run();
        assert_eq!(label_pose(&h, data), (facing, "DATA".into(), engine::Direction::Input, Point { x_nm: 0, y_nm: 0 }), "{key:?}");
    }
    assert_eq!(h.state().views.active.schematic.selection.single_hierarchical_label(), Some(data));
    click(&mut h, "Rotate selected object");
    assert_eq!(label_pose(&h, data).0, Up);
    click(&mut h, "Mirror selected symbol top to bottom (Y)");
    assert_eq!(label_pose(&h, data).0, Down);

    // Facing down, the label's name runs below its anchor; Ctrl+click the other label to join it.
    let at = screen(&h, Point { x_nm: -2 * grid, y_nm: 6 * grid });
    click_with(&mut h, at, Modifiers::CTRL);
    assert_eq!(h.state().views.active.schematic.selection.hierarchical_labels.len(), 2, "{:?}", h.state().views.active.schematic.selection);
    h.hover_at(away);
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    // R turns both facings a quarter turn counterclockwise as one group.
    h.key_press(Key::R);
    h.run();
    assert_eq!((label_pose(&h, data).0, label_pose(&h, clk).0), (Right, Down), "{:?}", h.state().message);
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "R on the group undoes in one step");
    // X keeps the facing along the mirror line and swaps left for right.
    h.hover_at(away);
    h.run();
    h.key_press(Key::X);
    h.run();
    assert_eq!((label_pose(&h, data).0, label_pose(&h, clk).0), (Down, Right), "{:?}", h.state().message);
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "X on the group undoes in one step");
}

/// G picks up one hierarchical label, clicked or only hovered, with its wire attached; a click
/// places it as one undo step (#2145).
#[test]
fn g_picks_up_a_single_hierarchical_label_with_its_wire() {
    use pcbcraft_engine::schematic::WireEndpoint;
    let grid = pcbcraft_engine::schematic::GRID_NM;
    for clicked in [true, false] {
        let mut h = hierarchy_harness(1400.);
        h.state_mut().browser.open = false;
        h.state_mut().views.active.filters_open = false;
        let revision = h.state().session.revision();
        let label = json!({"name":"DATA","direction":"output","x_nm":0,"y_nm":0,"expected_revision":revision});
        h.state_mut().run(engine::ADD_LABEL, &label);
        let revision = h.state().session.revision();
        let id = h.state().session.project().unwrap().hierarchical_labels()[0].id;
        let wire = json!({"from":WireEndpoint::Label(id).inspect(),"to":{"x_nm":-8*grid,"y_nm":0},"bends":[],"expected_revision":revision});
        h.state_mut().run(pcbcraft_engine::DRAW_WIRE, &wire);
        h.run();
        assert_eq!(h.state().message, None);
        let before = h.state().session.snapshot().unwrap();
        assert!(before.wires()[0].endpoints().contains(&WireEndpoint::Label(id)));
        let text = screen(&h, Point { x_nm: 3 * grid, y_nm: 0 });
        if clicked {
            point_click(&mut h, text);
            assert_eq!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::Label, id)));
        }
        h.hover_at(text);
        h.run();
        h.key_press(Key::G);
        h.run();
        assert!(
            matches!(h.state().views.active.schematic.tool, Some(Tool::MoveItems { pickup: true, disconnect: false, .. })),
            "clicked {clicked}: {:?}",
            h.state().views.active.schematic.tool
        );
        let to = screen(&h, Point { x_nm: 3 * grid, y_nm: 4 * grid });
        point_click(&mut h, to);
        assert_eq!(h.state().message, None);
        assert!(h.state().views.active.schematic.tool.is_none());
        let after = h.state().session.snapshot().unwrap();
        assert_eq!(after.hierarchical_labels()[0].at, Point { x_nm: 0, y_nm: 4 * grid });
        assert!(after.wires().iter().any(|wire| wire.endpoints().contains(&WireEndpoint::Label(id))), "the wire stays attached");
        h.state_mut().run("edit.undo", &Value::Null);
        h.run();
        assert_eq!(h.state().session.project().unwrap().hierarchical_labels()[0].at, Point { x_nm: 0, y_nm: 0 });
    }
}

/// G picks up one sheet symbol and one selected net label the same way (#2145).
#[test]
fn g_picks_up_a_single_sheet_or_net_label() {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = movable_sheet(1400.);
    let at = h.state().session.project().unwrap().sheet_symbols()[0].at;
    let body = screen(&h, Point { x_nm: at.x_nm + 4 * grid, y_nm: at.y_nm + 4 * grid });
    h.hover_at(body);
    h.run();
    h.key_press(Key::G);
    h.run();
    let to = screen(&h, Point { x_nm: at.x_nm + 4 * grid, y_nm: at.y_nm + 8 * grid });
    point_click(&mut h, to);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.project().unwrap().sheet_symbols()[0].at, Point { y_nm: at.y_nm + 4 * grid, ..at });

    let from = Point { x_nm: -12 * grid, y_nm: 0 };
    let revision = h.state().session.revision();
    let label = json!({"name":"SIG","style":"local","x_nm":from.x_nm,"y_nm":from.y_nm,"expected_revision":revision});
    h.state_mut().run(pcbcraft_engine::net_labels::ADD, &label);
    let id = h.state().session.project().unwrap().net_labels()[0].id;
    h.state_mut().select(pcbcraft_engine::selection::Selection::one_net_label(id));
    h.run();
    h.hover_at(screen(&h, from));
    h.run();
    h.key_press(Key::G);
    h.run();
    let to = screen(&h, Point { y_nm: from.y_nm - 4 * grid, ..from });
    point_click(&mut h, to);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.project().unwrap().net_labels()[0].at, Point { y_nm: from.y_nm - 4 * grid, ..from });
}
