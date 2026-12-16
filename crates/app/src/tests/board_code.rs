//! Placing a QR code from the Draw tab’s Silkscreen group and editing it in Properties.

use super::*;
use egui::Event;
use pcbcraft_engine::{
    INITIALIZE_BOARD_SETUP,
    board::{drawing::Drawing, setup::LayerPurpose},
    schematic::Point,
};

/// Open PCB Layout on a two-layer board, with the canvas centred on the origin.
fn board<'a>() -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    h.state_mut().run("project.new", &json!({"create_board": true}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();
    click_tab(&mut h, "Draw");
    h
}

/// The only code on the board.
fn placed(h: &Harness<'_, PcbApp>) -> Option<Drawing> {
    let drawings = h.state().session.project().unwrap().boards().next().unwrap().drawings();
    assert!(drawings.iter().filter(|drawing| drawing.code.is_some()).count() <= 1);
    drawings.into_iter().find(|drawing| drawing.code.is_some())
}

/// Replace the text of a labelled field.
fn retype(h: &mut Harness<'_, PcbApp>, role: egui::accesskit::Role, label: &str, text: &str) {
    h.get_by_role_and_label(role, label).click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_role_and_label(role, label).type_text(text);
    h.run();
}

/// Open the form, fill in the text and hand the code to the canvas.
fn prepare(h: &mut Harness<'_, PcbApp>, text: &str) {
    click_ribbon(h, "Place a QR code on silkscreen", "Silkscreen", "QR code");
    assert!(matches!(h.state().dialog, Dialog::Code(_)));
    retype(h, egui::accesskit::Role::MultilineTextInput, "Text", text);
    click(h, "Place");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().views.active.board.drawing.tool == Some(crate::board_drawing::Tool::Code));
}

/// The canvas position of a board point.
fn at(h: &Harness<'_, PcbApp>, x_nm: i64, y_nm: i64) -> egui::Pos2 {
    h.state().views.active.camera.screen(Point { x_nm, y_nm }, h.get_by_label("PCB canvas").rect())
}

/// Nothing is written until the click; R turns the waiting code, and one undo removes it.
#[test]
fn a_prepared_code_is_turned_and_placed_by_one_click() {
    let mut h = board();
    let before = h.state().session.snapshot().unwrap();
    prepare(&mut h, "A1");
    let cursor = at(&h, 0, 0);
    h.hover_at(cursor);
    h.run();
    h.key_press(Key::R);
    h.run();
    assert!(placed(&h).is_none());
    click_canvas_at(&mut h, cursor);
    let drawing = placed(&h).expect("the click places the code");
    let code = drawing.code.unwrap();
    assert_eq!((code.content.as_str(), code.rotation_deg, code.inverted, code.mirrored), ("A1", 90, true, false));
    let layers = h.state().session.project().unwrap().boards().next().unwrap().layers();
    assert_eq!(layers.iter().find(|layer| layer.id == drawing.layer).unwrap().purpose, LayerPurpose::Silkscreen);
    assert!(h.state().views.active.board.drawing.tool.is_none());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// A crossing box selects a code it lies wholly inside, as it does any filled area it touches. A
/// containment box there selects nothing until it holds the whole square.
#[test]
fn a_crossing_box_inside_a_code_selects_it() {
    let mut h = board();
    prepare(&mut h, "A1");
    let cursor = at(&h, 0, 0);
    click_canvas_at(&mut h, cursor);
    let drawing = placed(&h).unwrap();
    let area = drawing.code_bounds().unwrap();
    let (small, large) = ((area.max.x_nm - area.min.x_nm) / 4, area.max.x_nm - area.min.x_nm);
    for (from, to, selected) in [(small, -small, true), (-small, small, false), (-large, large, true)] {
        h.state_mut().select_board_items(Default::default());
        let (from, to) = (at(&h, from, from), at(&h, to, to));
        for event in [
            Event::PointerMoved(from),
            Event::PointerButton { pos: from, button: egui::PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE },
            Event::PointerMoved(to),
            Event::PointerButton { pos: to, button: egui::PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE },
        ] {
            h.event(event);
            h.run();
        }
        let project = h.state().session.project().unwrap();
        let drawings = crate::board_clipboard::selection(&h.state().views.active.board, project).drawings;
        assert_eq!(drawings.contains(&drawing.id), selected, "box from {from:?} to {to:?}");
    }
}

/// Escape drops a waiting code without an edit, and an empty text cannot be placed.
#[test]
fn escape_cancels_and_empty_text_is_not_placed() {
    let mut h = board();
    let revision = h.state().session.revision();
    click_ribbon(&mut h, "Place a QR code on silkscreen", "Silkscreen", "QR code");
    click(&mut h, "Place");
    assert!(matches!(h.state().dialog, Dialog::Code(_)), "Place is disabled without text");
    click(&mut h, "Cancel");
    prepare(&mut h, "A1");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.board.drawing.tool.is_none());
    assert!(h.state().views.active.board.drawing.source().is_none(), "nothing is left waiting or previewed");
    let cursor = at(&h, 0, 0);
    click_canvas_at(&mut h, cursor);
    assert!(placed(&h).is_none());
    assert_eq!(h.state().session.revision(), revision);
}

/// Properties edits a selected code in place, and its other settings survive the edit.
#[test]
fn properties_edits_a_placed_code() {
    let mut h = board();
    prepare(&mut h, "A1");
    let cursor = at(&h, 0, 0);
    click_canvas_at(&mut h, cursor);
    let first = placed(&h).unwrap();
    click_canvas_at(&mut h, cursor);
    assert_eq!(h.state().views.active.board.drawing.selected, Some(first.id.to_string()));
    retype(&mut h, egui::accesskit::Role::MultilineTextInput, "Text", "B2");
    assert_eq!(placed(&h).unwrap(), first, "typing alone changes nothing");
    click(&mut h, "Apply");
    let second = placed(&h).unwrap();
    let mut expected = first.clone();
    expected.code.as_mut().unwrap().content = "B2".into();
    assert_eq!(second, expected);
}

/// Properties reports the same QR text the board prints when a parameter changes.
#[test]
fn properties_shows_the_code_that_fits_at_its_position() {
    let mut h = board();
    let view = h.state().session.project().unwrap().boards().next().unwrap();
    let silk = view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen).unwrap().id;
    let centre = Point { x_nm: 900_000_000, y_nm: 0 };
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_DRAWING,
        &json!({"layer":silk,"points":[{"x_nm":centre.x_nm,"y_nm":centre.y_nm}],"closed":false,
            "code":{"symbology":"qr","content":"${BATCH}","module_nm":5_000_000},"expected_revision":revision}),
    );
    h.state_mut().views.active.camera.center_on(centre);
    h.run();
    let drawing = placed(&h).unwrap();
    let cursor = at(&h, centre.x_nm, centre.y_nm);
    for (value, reads_parameter) in [("2026-12".to_owned(), true), ("x".repeat(512), false)] {
        let revision = h.state().session.revision();
        h.state_mut().run("parameter.set", &json!({"scope":"project","name":"BATCH","value":value,"expected_revision":revision}));
        h.run();
        click_canvas_at(&mut h, cursor);
        assert_eq!(h.state().views.active.board.drawing.selected, Some(drawing.id.to_string()));
        assert!(h.query_by_label_contains("with its clear margin").is_some());
        assert_eq!(h.query_by_label_contains("Reads:").is_some(), reads_parameter);
    }
}
