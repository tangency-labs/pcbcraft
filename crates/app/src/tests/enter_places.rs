//! Enter places the item that follows the pointer, as a click there does (#2146).
use super::*;
use pcbcraft_engine::{
    CONNECT_PINS, hierarchy as engine_hierarchy, net_labels,
    schematic::{GRID_NM, Point},
};

/// A resistor and an LED joined by one wire, built through the real placement controls.
fn wired_editor() -> Harness<'static, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().browser.open = false;
    h.state_mut().properties_open = false;
    h.run();
    wiring_project(&mut h);
    let revision = h.state().session.revision();
    h.state_mut().run(
        CONNECT_PINS,
        &json!({"from":{"symbol":"symbol-2","terminal":"2"},"to":{"symbol":"symbol-3","terminal":"1"},"expected_revision":revision}),
    );
    h.run();
    assert_eq!(h.state().message, None);
    h
}

/// An empty project, ready for labels added through shared commands.
fn empty_editor() -> Harness<'static, PcbApp> {
    let mut h = harness();
    new_project(&mut h);
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().browser.open = false;
    h.state_mut().properties_open = false;
    h.run();
    h
}

/// Resolve model coordinates through the active canvas instead of assuming pixel positions.
fn screen(h: &Harness<'_, PcbApp>, at: Point) -> egui::Pos2 {
    h.state().views.active.camera.screen(at, h.get_by_label("Schematic canvas").rect())
}

fn grid(x: i64, y: i64) -> Point {
    Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }
}

fn shifted(at: Point, dx: i64, dy: i64) -> Point {
    Point { x_nm: at.x_nm + dx, y_nm: at.y_nm + dy }
}

fn first_symbol(h: &Harness<'_, PcbApp>) -> Point {
    h.state().session.project().unwrap().symbols()[0].position
}

/// A selected group picked up with G is placed by Enter at the pointer, in one edit. The key
/// repeats of an Enter held from before the pickup place nothing.
#[test]
fn enter_places_a_grabbed_group_in_one_edit() {
    let mut h = wired_editor();
    let origin = first_symbol(&h);
    let positions = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().symbols().iter().map(|s| s.position).collect::<Vec<_>>();
    let before = positions(&h);
    h.state_mut().select_all_schematic();
    h.hover_at(screen(&h, origin));
    // Enter goes down before the pickup, as when it confirms a dialog, and stays held.
    let enter = |pressed| egui::Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    h.event(enter(true));
    h.run();
    h.key_press(Key::G);
    h.run();
    h.hover_at(screen(&h, shifted(origin, 0, 6 * GRID_NM)));
    h.run();
    let revision = h.state().session.revision();
    // egui marks this second press without a release as a repeat.
    h.event(enter(true));
    h.run();
    assert_eq!(h.state().session.revision(), revision, "a held Enter's repeats place nothing");
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::MoveItems { pickup: true, .. })));
    h.event(enter(false));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(positions(&h), before.iter().map(|&at| shifted(at, 0, 6 * GRID_NM)).collect::<Vec<_>>());
}

/// Enter places a symbol, a hierarchical label and a net label picked up with M at the pointer.
#[test]
fn enter_places_single_items_picked_up_with_m() {
    let mut h = wired_editor();
    let origin = first_symbol(&h);
    h.hover_at(screen(&h, origin));
    h.run();
    h.key_press(Key::M);
    h.run();
    h.hover_at(screen(&h, shifted(origin, 0, 8 * GRID_NM)));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(first_symbol(&h), shifted(origin, 0, 8 * GRID_NM));

    let mut h = empty_editor();
    let revision = h.state().session.revision();
    h.state_mut().run(engine_hierarchy::ADD_LABEL, &json!({"name":"DATA","direction":"output","x_nm":0,"y_nm":0,"expected_revision":revision}));
    let revision = h.state().session.revision();
    let at = grid(0, 10);
    h.state_mut().run(net_labels::ADD, &json!({"name":"SIG","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision}));
    h.run();
    assert_eq!(h.state().message, None);
    for (from, target) in [(screen(&h, grid(3, 0)), grid(10, 6)), (screen(&h, at) + egui::vec2(10., 0.), grid(12, 14))] {
        h.hover_at(from);
        h.run();
        h.key_press(Key::M);
        h.run();
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Hierarchy { .. } | Tool::NetLabel { .. })));
        h.hover_at(screen(&h, target));
        h.run();
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state().message, None);
        assert!(h.state().views.active.schematic.tool.is_none());
    }
    let project = h.state().session.snapshot().unwrap();
    assert_eq!((project.hierarchical_labels()[0].at, project.net_labels()[0].at), (grid(10, 6), grid(12, 14)));
}

/// Enter with the pointer off the canvas places nothing and keeps the item picked up.
#[test]
fn enter_off_the_canvas_keeps_the_item_picked_up() {
    let mut h = wired_editor();
    let origin = first_symbol(&h);
    let revision = h.state().session.revision();
    h.hover_at(screen(&h, origin));
    h.run();
    h.key_press(Key::M);
    h.run();
    h.hover_at(egui::pos2(2., 2.));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Move { .. })));
    h.key_press(Key::Escape);
    h.run();
    h.state_mut().select_all_schematic();
    h.hover_at(screen(&h, origin));
    h.run();
    h.key_press(Key::G);
    h.run();
    h.hover_at(egui::pos2(2., 2.));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::MoveItems { .. })));
}

/// A group move the engine refuses ends the pickup with its reason, by Enter and by a click,
/// and leaves the project as it was.
#[test]
fn a_refused_group_move_shows_its_reason() {
    for enter in [true, false] {
        let mut h = empty_editor();
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::DRAW_WIRE,
            &json!({"from":{"x_nm":0,"y_nm":0},"to":{"x_nm":20 * GRID_NM,"y_nm":0},"bends":[],"expected_revision":revision}),
        );
        // The first label sits along the wire, which is not selected; the second is loose.
        for (name, at) in [("SIG", grid(10, 0)), ("LOOSE", grid(10, 10))] {
            let revision = h.state().session.revision();
            h.state_mut().run(net_labels::ADD, &json!({"name":name,"style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision}));
        }
        h.run();
        assert_eq!(h.state().message, None);
        let before = h.state().session.snapshot().unwrap();
        let net_labels = before.net_labels().iter().map(|label| label.object_id()).collect();
        h.state_mut().select(Selection { net_labels, ..Default::default() });
        h.hover_at(screen(&h, grid(10, 10)));
        h.run();
        h.key_press(Key::G);
        h.run();
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::MoveItems { pickup: true, .. })));
        let target = screen(&h, grid(10, 16));
        h.hover_at(target);
        h.run();
        if enter {
            h.key_press(Key::Enter);
        } else {
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos: target, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
                h.step();
            }
        }
        h.run();
        let message = h.state().message.clone().map(|message| format!("{message:?}")).unwrap_or_default();
        assert!(message.contains("Select the wire too"), "enter {enter}: {message}");
        assert!(h.state().views.active.schematic.tool.is_none());
        assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    }
}
