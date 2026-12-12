use super::super::{Camera, JoinTarget, theme};
use super::*;
use pcbcraft_engine::{net_labels, schematic::WireEndpoint};
use std::sync::Arc;

/// Click a model point with `modifiers`, preserving hover, press and release frames.
fn click_with(h: &mut Harness<'_, PcbApp>, point: Point, modifiers: Modifiers) {
    let pos = screen(h, point);
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.hover_at(pos);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers });
        h.run();
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run();
}

/// Wire `a` runs along row 0 and is crossed by `b` at (0, 0) and by `c` close by at (4, 0).
/// All three are free wires drawn through the shared command; nothing is connected.
fn crossing_harness() -> Harness<'static, PcbApp> {
    let mut h = harness();
    let s = &mut h.state_mut().session;
    s.apply("project.new", &json!({"name":"demo-join"})).unwrap();
    for (from, to) in [(grid(-8, 0), grid(12, 0)), (grid(0, -6), grid(0, 6)), (grid(4, -6), grid(4, 6))] {
        s.apply(DRAW_WIRE, &json!({"from":from,"to":to,"bends":[],"expected_revision":s.revision()})).unwrap();
    }
    h.state_mut().browser.open = false;
    h.run();
    h
}

/// Select wires `a` and `b` with a click and a Shift-click away from the crossings, then open
/// the group menu at their crossing.
fn open_join_menu(h: &mut Harness<'_, PcbApp>) {
    click_with(h, grid(-6, 0), Modifiers::NONE);
    click_with(h, grid(0, -4), Modifiers::SHIFT);
    assert_eq!(h.state().views.active.schematic.selection.wires.len(), 2);
    right_click(h, grid(0, 0), egui::Vec2::ZERO);
}

/// The two wires' nets in Net Inspector order, and whether they are one net.
fn joined(h: &Harness<'_, PcbApp>, first: usize, second: usize) -> bool {
    let project = h.state().session.project().unwrap();
    let graph = project.connectivity();
    let net = |index: usize| graph.net_index_for_endpoint(project.wires()[index].endpoints()[0]);
    net(first) == net(second)
}

/// The group menu of two selected crossing wires joins them at that crossing through the shared
/// command: the nearby crossing stays separate, and Undo and Redo each take one step.
#[test]
fn join_at_crossing_joins_only_the_selected_wires() {
    let mut h = crossing_harness();
    let before = h.state().session.snapshot().unwrap();
    open_join_menu(&mut h);
    let row = h.get_by_label("Join at Crossing");
    assert!(!row.accesskit_node().is_disabled());
    row.hover();
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()), "opening and hovering the menu edits nothing");
    click(&mut h, "Join at Crossing");
    assert_eq!(h.state().message, None);
    let project = h.state().session.snapshot().unwrap();
    assert!(joined(&h, 0, 1));
    assert!(!joined(&h, 0, 2), "the nearby crossing stays disconnected");
    let junction = project.junctions().find(|(_, at)| *at == grid(0, 0)).map(|(id, _)| WireEndpoint::Junction(id)).unwrap();
    assert_eq!(project.wires().iter().filter(|wire| wire.endpoints().contains(&junction)).count(), 4);

    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::Z);
    h.run();
    assert!(!joined(&h, 0, 1), "one Undo separates them again");
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, egui::Key::Z);
    h.run();
    assert!(Arc::ptr_eq(&project, &h.state().session.snapshot().unwrap()), "one Redo restores the join");
}

/// A join between differently named nets is offered disabled, and an open menu whose revision
/// went stale refuses the edit with a message instead of changing the project.
#[test]
fn refused_and_stale_joins_change_nothing() {
    let mut h = crossing_harness();
    let s = &mut h.state_mut().session;
    for (name, at) in [("demo-a", grid(12, 0)), ("demo-b", grid(0, 6))] {
        s.apply(net_labels::ADD, &json!({"name":name,"style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()})).unwrap();
    }
    h.run();
    let before = h.state().session.snapshot().unwrap();
    open_join_menu(&mut h);
    assert!(h.get_by_label("Join at Crossing").accesskit_node().is_disabled());
    click(&mut h, "Join at Crossing");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.key_press(egui::Key::Escape);
    h.run();

    let mut h = crossing_harness();
    open_join_menu(&mut h);
    let s = &mut h.state_mut().session;
    s.apply(DRAW_WIRE, &json!({"from":grid(-8, 10),"to":grid(8, 10),"bends":[],"expected_revision":s.revision()})).unwrap();
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, "Join at Crossing");
    assert!(h.state().message.is_some(), "a stale menu reports the refusal");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Wire `a` runs along row 0 and U-shaped wire `u` crosses it twice, at (0, 0) and (16, 0).
/// Both are selected with clicks far from the crossings.
fn twice_crossed() -> Harness<'static, PcbApp> {
    let mut h = harness();
    let s = &mut h.state_mut().session;
    s.apply("project.new", &json!({"name":"demo-join"})).unwrap();
    s.apply(DRAW_WIRE, &json!({"from":grid(-8, 0),"to":grid(24, 0),"bends":[],"expected_revision":s.revision()})).unwrap();
    s.apply(DRAW_WIRE, &json!({"from":grid(0, -6),"to":grid(16, -6),"bends":[grid(0, 4), grid(16, 4)],"expected_revision":s.revision()})).unwrap();
    h.state_mut().browser.open = false;
    h.run();
    click_with(&mut h, grid(-6, 0), Modifiers::NONE);
    click_with(&mut h, grid(8, 4), Modifiers::SHIFT);
    assert_eq!(h.state().views.active.schematic.selection.wires.len(), 2);
    h
}

/// The join the group menu would capture for a right-click at `pointer` under `camera`.
fn target(h: &Harness<'_, PcbApp>, camera: &Camera, pointer: Pos2) -> JoinTarget {
    let rect = h.get_by_label("Schematic canvas").rect();
    let state = h.state();
    let project = state.session.project().unwrap();
    JoinTarget::at(project, camera, rect, pointer, &state.views.active.schematic.selection, state.session.revision()).unwrap()
}

/// The join is offered only for a right-click within the node hit radius of exactly one
/// crossing: on a crossing it joins there, and far from both or midway between them it is
/// refused with the reason instead of picking the nearest.
#[test]
fn join_needs_a_right_click_on_one_crossing() {
    let h = twice_crossed();
    let camera = h.state().views.active.camera.clone();
    let near = egui::vec2(theme::SCHEMATIC_PIN_HIT_RADIUS * 0.6, 0.0);
    for crossing in [grid(0, 0), grid(16, 0)] {
        let join = target(&h, &camera, screen(&h, crossing) + near);
        assert_eq!(join.at, Some(crossing));
        assert!(join.outcome.is_ok(), "{:?}", join.outcome);
    }
    for away in [grid(-6, 0), grid(8, 0)] {
        let pointer = screen(&h, away);
        assert!(pointer.distance(screen(&h, grid(0, 0))) > theme::SCHEMATIC_PIN_HIT_RADIUS);
        let join = target(&h, &camera, pointer);
        assert_eq!(join.at, None);
        assert_eq!(join.outcome, Err("right-click the crossing to join there".to_owned()));
    }

    let mut h = h;
    right_click(&mut h, grid(8, 0), egui::Vec2::ZERO);
    assert!(h.get_by_label("Join at Crossing").accesskit_node().is_disabled());
}

/// Zoomed out until both crossings fall inside the hit radius, the join names neither of them.
#[test]
fn crossings_closer_than_the_hit_radius_are_not_guessed() {
    let h = twice_crossed();
    let mut camera = h.state().views.active.camera.clone();
    let rect = h.get_by_label("Schematic canvas").rect();
    let apart = camera.screen(grid(0, 0), rect).distance(camera.screen(grid(16, 0), rect));
    camera.set_zoom(camera.zoom() * theme::SCHEMATIC_PIN_HIT_RADIUS * 0.7 / apart);
    let first = camera.screen(grid(0, 0), rect);
    assert!(first.distance(camera.screen(grid(16, 0), rect)) < theme::SCHEMATIC_PIN_HIT_RADIUS);
    let join = target(&h, &camera, first);
    assert_eq!(join.at, None);
    assert_eq!(join.outcome, Err("more than one crossing is under the pointer; zoom in to choose one".to_owned()));
}

/// The row's tooltip counts the pins a net reaches on another sheet through a global label.
#[test]
fn join_tooltip_counts_pins_on_other_sheets() {
    let mut h = harness();
    let s = &mut h.state_mut().session;
    s.apply("project.new", &json!({"name":"demo-join"})).unwrap();
    for (from, to) in [(grid(-8, 0), grid(12, 0)), (grid(0, -6), grid(0, 6))] {
        s.apply(DRAW_WIRE, &json!({"from":from,"to":to,"bends":[],"expected_revision":s.revision()})).unwrap();
    }
    let label = |s: &mut pcbcraft_engine::Session, sheet: String, at: Point| {
        s.apply(
            net_labels::ADD,
            &json!({"sheet":sheet,"name":"demo-x","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()}),
        )
        .unwrap();
    };
    s.apply(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"demo-other","expected_revision":s.revision()})).unwrap();
    let [first, other] = [0, 1].map(|index| s.project().unwrap().sheets().nth(index).unwrap().target);
    label(s, first.id().to_string(), grid(-8, 0));
    s.apply(PLACE_RESISTOR, &json!({"sheet":other.id(),"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let symbol = s.project().unwrap().for_sheet(other).unwrap().symbols()[0].clone();
    let (pin, at) = symbol.terminals().into_iter().zip(symbol.pins()).next().unwrap();
    // Lead away from the resistor's other pin: a wire drawn through it would connect it too.
    let far = symbol.pins()[1];
    let away = |from: i64, to: i64| (from - to).signum() * 10 * GRID_NM;
    let end = Point { x_nm: at.x_nm + away(at.x_nm, far.x_nm), y_nm: at.y_nm + away(at.y_nm, far.y_nm) };
    s.apply(DRAW_WIRE, &json!({"sheet":other.id(),"from":pin.inspect(),"to":end,"bends":[],"expected_revision":s.revision()})).unwrap();
    label(s, other.id().to_string(), end);
    h.run();

    let state = h.state();
    let project = state.session.project().unwrap().for_sheet(first).unwrap();
    let selection = pcbcraft_engine::selection::Selection { wires: project.wires().iter().map(|wire| wire.id()).collect(), ..Default::default() };
    let rect = h.get_by_label("Schematic canvas").rect();
    let camera = &state.views.active.camera;
    let join = JoinTarget::at(&project, camera, rect, camera.screen(grid(0, 0), rect), &selection, state.session.revision()).unwrap();
    let text = join.outcome.unwrap();
    assert!(text.contains("demo-x (1 pin)") && text.contains("Unconnected (0 pins)"), "{text}");
}
