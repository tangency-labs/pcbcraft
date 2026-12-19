//! Free text notes: the Text tool, canvas picking and editing, Properties and the Text filter
//! all submit the shared engine commands.
use super::*;
use pcbcraft_engine::{
    persistence::encode_documents,
    schematic::{GRID_NM, Point},
    selection::Selection,
    sheet_text,
};

/// A blank schematic with room for the canvas and the Properties card.
fn editor() -> Harness<'static, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    new_project(&mut h);
    h.state_mut().parts.open = false;
    h.state_mut().browser.open = false;
    h.run();
    h
}

/// The screen position of a model point in grid units on the current canvas.
fn at(h: &Harness<'_, PcbApp>, x: i64, y: i64) -> egui::Pos2 {
    h.state().views.active.camera.screen(Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }, h.get_by_label("Schematic canvas").rect())
}

/// Place a note through the shared command, as an agent would.
fn place(h: &mut Harness<'_, PcbApp>, text: &str, x: i64, y: i64) -> sheet_text::Text {
    let revision = h.state().session.revision();
    h.state_mut().run(sheet_text::ADD, &json!({"text":text,"x_nm":x*GRID_NM,"y_nm":y*GRID_NM,"expected_revision":revision}));
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.state().session.project().unwrap().texts().last().unwrap().clone()
}

/// The role of a form field: the note's Text field is multi-line, the others are single-line.
/// The role also keeps the Text field apart from the ribbon tool and the filter row of the same name.
fn role(label: &str) -> egui::Role {
    if label == "Text" { egui::Role::MultilineTextInput } else { egui::Role::TextInput }
}

/// Replace a form field's whole value through keyboard input, leaving the field focused.
fn type_into(h: &mut Harness<'_, PcbApp>, label: &str, value: &str) {
    h.get_by_role_and_label(role(label), label).click();
    h.run();
    clear_name(h);
    h.get_by_role_and_label(role(label), label).type_text(value);
    h.run();
}

/// The saved sheet documents alone; the project file's identity high-water mark only grows.
fn sheets(h: &Harness<'_, PcbApp>) -> Vec<(String, Vec<u8>)> {
    document(h).0.into_iter().filter(|(path, _)| path.starts_with("sheets/")).collect()
}

/// Saved bytes and history, independent of view state.
fn document(h: &Harness<'_, PcbApp>) -> (Vec<(String, Vec<u8>)>, u64) {
    let app = h.state();
    (encode_documents(app.session.snapshot().unwrap()).unwrap().into_iter().collect(), app.session.revision())
}

/// The ribbon Text tool and T open the same form; Place previews under the pointer without an
/// edit, and one click commits a note at the snapped point as a single undo step.
#[test]
fn text_tool_places_a_note_by_click_as_one_undo_step() {
    let mut h = editor();
    assert!(!h.get_by_label("Place text (T)").accesskit_node().is_disabled());
    click(&mut h, "Place text (T)");
    assert!(matches!(h.state().dialog, Dialog::Text(_)));
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    let before = document(&h);
    let saved = sheets(&h);
    h.key_press(Key::T);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Text(_)));
    type_into(&mut h, "Text", "Fit before power-up");
    click(&mut h, "Place");
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Text { .. })));
    let pointer = at(&h, 10, 6);
    h.hover_at(pointer);
    h.run();
    h.key_press(Key::R);
    h.run();
    assert_eq!(document(&h), before, "the preview must not edit the document");
    click_canvas_at(&mut h, pointer);
    let project = h.state().session.project().unwrap();
    assert_eq!(project.texts().len(), 1);
    let text = &project.texts()[0];
    assert_eq!((text.text.as_str(), text.at, text.rotation), ("Fit before power-up", Point { x_nm: 10 * GRID_NM, y_nm: 6 * GRID_NM }, 90));
    assert_eq!(text.height_nm, sheet_text::DEFAULT_HEIGHT_NM);
    assert!(h.state().views.active.schematic.tool.is_none());
    click(&mut h, "Undo");
    assert!(h.state().session.project().unwrap().texts().is_empty());
    assert_eq!(sheets(&h), saved, "undo restores the sheet's bytes");
    click(&mut h, "Redo");
    assert_eq!(h.state().session.project().unwrap().texts().len(), 1);
}

/// The Text field takes several lines: Enter starts a new line instead of placing, the note is
/// placed as one object, a click on its second line selects it, and its selection box covers
/// both lines (#897).
#[test]
fn text_tool_places_a_multi_line_note_as_one_object() {
    let mut h = editor();
    h.key_press(Key::T);
    h.run();
    type_into(&mut h, "Text", "First line");
    h.key_press(Key::Enter);
    h.run();
    h.get_by_role_and_label(egui::Role::MultilineTextInput, "Text").type_text("Second line");
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Text(_)), "Enter adds a line instead of submitting");
    click(&mut h, "Place");
    let pointer = at(&h, 0, 0);
    h.hover_at(pointer);
    h.run();
    click_canvas_at(&mut h, pointer);
    let project = h.state().session.project().unwrap();
    assert_eq!(project.texts().len(), 1);
    let text = project.texts()[0].clone();
    assert_eq!(text.text, "First line\nSecond line");
    let [min, max] = crate::sheet_text::extent(&text);
    let pitch = sheet_text::line_pitch_nm(text.height_nm);
    assert!(min.y_nm < 0 && max.y_nm > pitch, "the extent covers both lines: {min:?} {max:?}");
    let empty = at(&h, -5, -5);
    click_canvas_at(&mut h, empty);
    assert!(h.state().views.active.schematic.selection.is_empty());
    let rect = h.get_by_label("Schematic canvas").rect();
    let second = h.state().views.active.camera.screen(Point { x_nm: 3 * GRID_NM, y_nm: pitch }, rect);
    click_canvas_at(&mut h, second);
    assert_eq!(h.state().views.active.schematic.selection.single_text(), Some(text.id));
}

/// An empty note is refused in the form before placement starts.
#[test]
fn text_tool_refuses_an_empty_note() {
    let mut h = editor();
    h.key_press(Key::T);
    h.run();
    type_into(&mut h, "Text", "   ");
    click(&mut h, "Place");
    assert!(matches!(h.state().dialog, Dialog::Text(_)));
    h.get_by_label("Enter 1–2048 characters of text.");
    assert!(h.state().views.active.schematic.tool.is_none());
}

/// A click on a note's lettering selects it; Properties edits its text and height in one step
/// and keeps a refused edit beside the fields without changing the document. R, X, M and Delete
/// on the hovered note rotate, mirror, pick up and remove it.
#[test]
fn properties_edit_a_selected_note_and_hover_keys_act_on_it() {
    let mut h = editor();
    h.state_mut().properties_open = true;
    let text = place(&mut h, "Check polarity", 0, 0);
    let ink = at(&h, 3, 0);
    click_canvas_at(&mut h, ink);
    assert_eq!(h.state().views.active.schematic.selection.single_text(), Some(text.id));
    type_into(&mut h, "Text", "Check LED polarity");
    type_into(&mut h, "Height", "2.54 mm");
    click(&mut h, "Apply changes");
    let edited = h.state().session.project().unwrap().texts()[0].clone();
    assert_eq!((edited.text.as_str(), edited.height_nm, edited.at), ("Check LED polarity", 2_540_000, text.at));
    let before = document(&h);
    type_into(&mut h, "Text", "");
    click(&mut h, "Apply changes");
    h.get_by_label("Enter 1–2048 characters of text.");
    assert_eq!(document(&h), before);
    click(&mut h, "Reset changes");

    h.hover_at(ink);
    h.run();
    h.key_press(Key::R);
    h.run();
    assert_eq!(h.state().session.project().unwrap().texts()[0].rotation, 90);
    click(&mut h, "Undo");
    h.hover_at(ink);
    h.run();
    h.key_press(Key::X);
    h.run();
    let mirrored = h.state().session.project().unwrap().texts()[0].clone();
    // A lone note mirrors about its anchor: the lettering moves to the anchor's other side.
    assert_eq!((mirrored.align, mirrored.at), (pcbcraft_engine::schematic::TextAlign::End, text.at));
    click(&mut h, "Undo");
    h.hover_at(ink);
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(
        matches!(&h.state().views.active.schematic.tool, Some(Tool::MoveItems { items, pickup: true, .. }) if items.single_text() == Some(text.id))
    );
    let moved = at(&h, 10, 4);
    click_canvas_at(&mut h, moved);
    // Like a net label, a picked-up note's anchor follows the pointer.
    assert_eq!(h.state().session.project().unwrap().texts()[0].at, Point { x_nm: 10 * GRID_NM, y_nm: 4 * GRID_NM });
    let moved = at(&h, 13, 4);
    h.hover_at(moved);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    assert!(h.state().session.project().unwrap().texts().is_empty());
}

/// The Text row is a working filter: off, clicks and boxes skip notes, say Text excluded them, and
/// an existing note selection is cleared; on, a box selects the enclosed note. No filter change edits the document.
#[test]
fn text_selection_filter_governs_click_and_box_selection() {
    let mut h = editor();
    h.state_mut().views.active.filters_open = true;
    h.run();
    let text = place(&mut h, "Filter me", 0, 0);
    let before = document(&h);
    assert!(!h.get_by_label("Select text").accesskit_node().is_disabled());
    let id = h.state().views.active.id();
    h.state_mut().select(Selection::one_text(text.id));
    h.state_mut().set_selection_filters(id, &json!({"text":false})).unwrap();
    assert!(h.state().views.active.schematic.selection.is_empty());
    let ink = at(&h, 3, 0);
    click_canvas_at(&mut h, ink);
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert_eq!(h.state().views.active.schematic.filter_hint.as_deref(), Some("Selection filters exclude text"));
    let (from, to) = (at(&h, -5, -5), at(&h, 30, 5));
    let boxed = |h: &mut Harness<'_, PcbApp>| {
        h.drag_at(from);
        h.run();
        h.hover_at(to);
        h.run();
        h.drop_at(to);
        h.run();
        h.state().views.active.schematic.selection.texts.len()
    };
    assert_eq!(boxed(&mut h), 0);
    assert_eq!(h.state().views.active.schematic.filter_hint.as_deref(), Some("Selection filters exclude text"));
    click(&mut h, "Select text");
    assert!(h.state().views.active.filters.text);
    assert_eq!(boxed(&mut h), 1);
    assert_eq!(document(&h), before);
}

/// Variable edits update the note's pick bounds without storing the rendered string.
#[test]
fn expression_notes_pick_the_resolved_ink_and_follow_parameter_edits() {
    let mut h = editor();
    let text = place(&mut h, "${NOTE}", 0, 0);
    let parameter = |h: &mut Harness<'_, PcbApp>, value| {
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::parameters::SET, &json!({"scope":"project","name":"NOTE","value":value,"expected_revision":revision}));
        h.run();
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    };
    parameter(&mut h, "Board revision ~{RESET} V_{out}");
    let project = h.state().session.project().unwrap();
    assert_eq!(project.texts()[0].text, "${NOTE}");
    let [min, max] = crate::sheet_text::extent(&text.resolved(project));
    let [_, raw_max] = crate::sheet_text::extent(&text);
    assert!(max.x_nm > raw_max.x_nm);
    let canvas = h.get_by_label("Schematic canvas").rect();
    let point = h.state().views.active.camera.screen(Point { x_nm: (raw_max.x_nm + max.x_nm) / 2, y_nm: (min.y_nm + max.y_nm) / 2 }, canvas);
    click_canvas_at(&mut h, point);
    assert_eq!(h.state().views.active.schematic.selection.single_text(), Some(text.id));
    parameter(&mut h, "A");
    let empty = at(&h, -5, -5);
    click_canvas_at(&mut h, empty);
    click_canvas_at(&mut h, point);
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert_eq!(h.state().session.project().unwrap().texts()[0].text, "${NOTE}");
}
