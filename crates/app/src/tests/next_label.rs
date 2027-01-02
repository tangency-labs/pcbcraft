//! Enter right after placing a label starts the next one (#2284).
use super::*;
use pcbcraft_engine::{
    hierarchy as engine_hierarchy,
    net_labels::Style,
    schematic::{GRID_NM, Point},
};

/// An empty project with the repeated placement preference set to `repeat`.
fn editor(repeat: bool) -> Harness<'static, PcbApp> {
    let mut h = harness();
    new_project(&mut h);
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().browser.open = false;
    h.state_mut().properties_open = false;
    h.state_mut().parts.set_repeat(repeat);
    h.run();
    h
}

/// Hover a grid point through the active camera.
fn hover(h: &mut Harness<'_, PcbApp>, x: i64, y: i64) {
    let canvas = h.get_by_label("Schematic canvas").rect();
    let at = h.state().views.active.camera.screen(Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }, canvas);
    h.hover_at(at);
    h.run();
}

fn press(h: &mut Harness<'_, PcbApp>, key: Key) {
    h.key_press(key);
    h.run();
}

/// Type a name into the open form and confirm it with Enter.
fn name(h: &mut Harness<'_, PcbApp>, text: &str) {
    h.event(egui::Event::Text(text.into()));
    h.run();
    press(h, Key::Enter);
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
}

fn net_names(h: &Harness<'_, PcbApp>) -> Vec<(String, Style, u16)> {
    h.state().session.project().unwrap().net_labels().iter().map(|label| (label.name.clone(), label.style, label.rotation)).collect()
}

/// A column of labels needs only Enter, a name and Enter, with repeated placement on or off. The
/// next label keeps the scope and a rotation set by hand.
#[test]
fn enter_starts_the_next_net_label() {
    for repeat in [false, true] {
        let mut h = editor(repeat);
        hover(&mut h, 4, 4);
        h.state_mut().begin_net_label(Style::Global);
        h.run();
        name(&mut h, "FIRST");
        press(&mut h, Key::R);
        press(&mut h, Key::Enter);
        let placed = net_names(&h);
        assert_eq!(placed.len(), 1, "{:?}", h.state().message);
        hover(&mut h, 4, 8);
        press(&mut h, Key::Enter);
        assert!(matches!(h.state().dialog, Dialog::NetLabel(_)), "repeat {repeat}: {:?}", h.state().dialog);
        assert_eq!(net_names(&h), placed, "Enter places no second copy");
        name(&mut h, "SECOND");
        press(&mut h, Key::Enter);
        let (_, style, rotation) = placed[0].clone();
        assert_ne!(rotation, 0);
        assert_eq!(net_names(&h), [placed[0].clone(), ("SECOND".into(), style, rotation)]);
    }
}

/// Esc drops a repeated copy and leaves Enter ready; a second Esc ends the offer. A click still
/// places the copy.
#[test]
fn escape_drops_the_copy_before_it_ends_the_offer() {
    let mut h = editor(true);
    hover(&mut h, 4, 4);
    h.state_mut().begin_net_label(Style::Local);
    h.run();
    name(&mut h, "SIG");
    press(&mut h, Key::Enter);
    hover(&mut h, 4, 8);
    let canvas = h.get_by_label("Schematic canvas").rect();
    let at = h.state().views.active.camera.screen(Point { x_nm: 4 * GRID_NM, y_nm: 8 * GRID_NM }, canvas);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run();
    assert_eq!(net_names(&h).iter().map(|label| label.0.as_str()).collect::<Vec<_>>(), ["SIG", "SIG"]);
    press(&mut h, Key::Escape);
    assert!(h.state().views.active.schematic.tool.is_none());
    press(&mut h, Key::Enter);
    assert!(matches!(h.state().dialog, Dialog::NetLabel(_)));
    name(&mut h, "NEXT");
    hover(&mut h, 4, 12);
    press(&mut h, Key::Enter);
    press(&mut h, Key::Escape);
    press(&mut h, Key::Escape);
    press(&mut h, Key::Enter);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(net_names(&h).len(), 3);
}

/// A hierarchical label's direction and facing carry over. With repeated placement on, the form
/// opens by itself, and Enter opens it again after it was dismissed.
#[test]
fn enter_starts_the_next_hierarchical_label() {
    for repeat in [false, true] {
        let mut h = editor(repeat);
        hover(&mut h, 4, 4);
        press(&mut h, Key::H);
        if let Dialog::Hierarchy(edit) = &mut h.state_mut().dialog {
            edit.face(engine_hierarchy::Direction::Output, pcbcraft_engine::schematic::PinOrientation::Up);
        }
        name(&mut h, "FIRST");
        press(&mut h, Key::Enter);
        if repeat {
            assert!(matches!(h.state().dialog, Dialog::Hierarchy(_)));
            press(&mut h, Key::Escape);
        }
        assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
        hover(&mut h, 4, 8);
        press(&mut h, Key::Enter);
        assert!(matches!(h.state().dialog, Dialog::Hierarchy(_)), "repeat {repeat}: {:?}", h.state().dialog);
        name(&mut h, "SECOND");
        press(&mut h, Key::Enter);
        let project = h.state().session.snapshot().unwrap();
        let labels = project.hierarchical_labels();
        assert_eq!(labels.iter().map(|label| label.name.as_str()).collect::<Vec<_>>(), ["FIRST", "SECOND"]);
        assert_eq!((labels[0].direction, labels[0].orientation()), (labels[1].direction, labels[1].orientation()));
        assert_eq!(labels[1].direction, engine_hierarchy::Direction::Output);
    }
}

/// A held Enter places one label and opens nothing. An edit or a selection ends the offer.
#[test]
fn held_enter_and_later_work_start_no_label() {
    let mut h = editor(false);
    hover(&mut h, 4, 4);
    h.state_mut().begin_net_label(Style::Local);
    h.run();
    name(&mut h, "SIG");
    let enter = |pressed| egui::Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    h.event(enter(true));
    h.run();
    // egui marks a second press without a release as a repeat.
    h.event(enter(true));
    h.run();
    h.event(enter(false));
    h.run();
    assert_eq!(net_names(&h).len(), 1);
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    assert!(h.state().views.active.schematic.next_label.is_some());
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    press(&mut h, Key::Enter);
    assert!(matches!(h.state().dialog, Dialog::None), "an undone label has no next one");

    h.state_mut().begin_net_label(Style::Local);
    h.run();
    name(&mut h, "SIG");
    press(&mut h, Key::Enter);
    h.state_mut().select_all_schematic();
    h.run();
    press(&mut h, Key::Enter);
    assert!(matches!(h.state().dialog, Dialog::None));
}

/// A form of another tool ends the offer even when it is dismissed: Enter then opens nothing (#2284).
#[test]
fn another_tools_form_ends_the_offer() {
    for key in [Key::T, Key::H] {
        let mut h = editor(false);
        hover(&mut h, 4, 4);
        h.state_mut().begin_net_label(Style::Local);
        h.run();
        name(&mut h, "SIG");
        press(&mut h, Key::Enter);
        assert!(h.state().views.active.schematic.next_label.is_some());
        press(&mut h, key);
        assert!(!matches!(h.state().dialog, Dialog::None), "{key:?} opens its form");
        press(&mut h, Key::Escape);
        assert!(matches!(h.state().dialog, Dialog::None), "{key:?}: {:?}", h.state().dialog);
        hover(&mut h, 4, 8);
        press(&mut h, Key::Enter);
        assert!(matches!(h.state().dialog, Dialog::None), "{key:?}: {:?}", h.state().dialog);
        assert_eq!(net_names(&h).len(), 1);
    }
}
