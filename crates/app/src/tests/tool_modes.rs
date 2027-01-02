//! Fast pointer input and persistent drawing modes exercise the real canvas and catalog.
use super::*;

/// Start with the shipped defaults rather than the one-shot fixtures used by unrelated tests.
fn editor() -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.browser.open = false;
    app.properties_open = false;
    app.views.active.filters_open = false;
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// Deliver one frame within the double-click interval, without idle frames hiding timing bugs.
fn pointer(h: &mut Harness<'_, PcbApp>, at: egui::Pos2, pressed: bool) {
    h.input_mut().time = Some(h.ctx.input(|i| i.time) + 0.015);
    h.event(egui::Event::PointerMoved(at));
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    h.run_steps(1);
}

/// Fast placements must not turn small press/release motion into a drag or lose a repeat.
#[test]
fn rapid_moving_clicks_place_every_resistor_once() {
    let mut h = editor();
    h.state_mut().parts.set_repeat(true);
    h.key_press(Key::A);
    h.run();
    click(&mut h, "Resistor");
    click(&mut h, "Place");
    let canvas = h.get_by_label("Schematic canvas").rect();
    for i in 0..6 {
        let at = canvas.center() + egui::vec2(-250. + i as f32 * 85., 0.);
        pointer(&mut h, at, true);
        pointer(&mut h, at + egui::vec2(15., 0.), false);
        assert_eq!(h.state().session.project().unwrap().symbols().len(), i + 1, "missed placement {i}");
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::PlaceSymbol { .. })));
        assert!(matches!(h.state().dialog, Dialog::None));
    }
    h.input_mut().time = None;
    h.run();
}

/// One-shot placement also owns its release: held motion cannot pick up the new symbol and
/// publish a second move after the initial placement press.
#[test]
fn single_placement_does_not_drag_on_its_own_release() {
    let mut h = editor();
    h.state_mut().parts.set_repeat(false);
    h.key_press(Key::A);
    h.run();
    click(&mut h, "Resistor");
    click(&mut h, "Place");
    let point = h.get_by_label("Schematic canvas").rect().center();
    let revision = h.state().session.revision();
    pointer(&mut h, point, true);
    let placed = h.state().session.snapshot().unwrap();
    h.event(egui::Event::PointerMoved(point + egui::vec2(40., 0.)));
    h.run_steps(1);
    pointer(&mut h, point + egui::vec2(40., 0.), false);
    h.input_mut().time = None;
    h.run();
    assert!(Arc::ptr_eq(&placed, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(h.state().views.active.schematic.tool.is_none());
}

/// Press and release can arrive in one render frame, including a double-click sequence.
/// Every press is one placement and does not open properties for the previous instance.
#[test]
fn same_frame_clicks_repeat_without_a_double_click_delay() {
    let mut h = editor();
    h.key_press(Key::A);
    h.run();
    click(&mut h, "Resistor");
    click(&mut h, "Place");
    let at = h.get_by_label("Schematic canvas").rect().center();
    for i in 0..3 {
        h.input_mut().time = Some(h.ctx.input(|input| input.time) + 0.015);
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        }
        h.run_steps(1);
        assert_eq!(h.state().session.project().unwrap().symbols().len(), i + 1);
        assert!(matches!(h.state().dialog, Dialog::None));
    }
    h.input_mut().time = None;
    h.run();
}

/// Right-click belongs to the canvas even when empty; closing or using the popup cannot place
/// a component behind it. Placement remains armed until its explicit cancellation action.
#[test]
fn idle_and_placement_context_menus_keep_input_and_repeat_choices() {
    use egui::accesskit::{Role, Toggled};

    let mut h = editor();
    assert!(h.state().parts.repeats());
    let point = h.get_by_label("Schematic canvas").rect().center();
    right_click(&mut h, point);
    assert!(h.get_by_label("Draw wires").rect().width() < 300., "menu width follows its content");
    for label in ["Draw wires", "Place symbol…", "Select all", "Unselect all", "Fit schematic", "Grid"] {
        assert!(h.query_all_by_label(label).next().is_some());
    }
    assert!(h.query_by_label("Finer grid").is_none());
    click(&mut h, "Grid");
    click(&mut h, "25 mil");
    assert_eq!(h.state().views.active.camera.snap_nm(), 25 * pcbcraft_chrome::grid::NM_PER_MIL);
    right_click(&mut h, point);
    click(&mut h, "Place symbol…");
    click(&mut h, "Resistor");
    click(&mut h, "Place");
    click_canvas_at(&mut h, point);
    assert_eq!(h.state().session.project().unwrap().symbols().len(), 1);
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::PlaceSymbol { .. })));
    let before = h.state().session.snapshot().unwrap();
    right_click(&mut h, point + egui::vec2(150., 80.));
    let repeat = h.get_by_role_and_label(Role::CheckBox, "Repeat placement");
    assert_eq!(repeat.accesskit_node().toggled(), Some(Toggled::True));
    click(&mut h, "Rotate");
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::PlaceSymbol { turns: 1, .. })));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    right_click(&mut h, point + egui::vec2(150., 80.));
    h.get_by_role_and_label(Role::CheckBox, "Repeat placement").click();
    h.run_steps(1);
    assert!(!h.state().parts.repeats());
    assert!(h.output().platform_output.events.iter().any(|event| {
        matches!(event, egui::output::OutputEvent::Clicked(info)
            if info.label.as_deref() == Some("Repeat placement") && info.selected == Some(false))
    }));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    right_click(&mut h, point + egui::vec2(150., 80.));
    let repeat = h.get_by_role_and_label(Role::CheckBox, "Repeat placement");
    assert_eq!(repeat.accesskit_node().toggled(), Some(Toggled::False));
    click_canvas_at(&mut h, point + egui::vec2(-150., 80.));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    click_canvas_at(&mut h, point + egui::vec2(150., 80.));
    assert_eq!(h.state().session.project().unwrap().symbols().len(), 2);
    assert!(h.state().views.active.schematic.tool.is_none());
    right_click(&mut h, point + egui::vec2(-200., 180.));
    click(&mut h, "Select all");
    assert_eq!(h.state().views.active.schematic.selection.len(), 2);
    right_click(&mut h, point + egui::vec2(-200., 180.));
    assert_eq!(h.state().views.active.schematic.selection.len(), 2);
    click(&mut h, "Unselect all");
    assert!(h.state().views.active.schematic.selection.is_empty());
}

/// The bus shortcut and the ribbon arm the same persistent tool. Its crosshair belongs to
/// the canvas, including before the first point and after finishing a chain.
#[test]
fn bus_shortcut_uses_the_wiring_cursor_and_respects_remapping() {
    let mut h = editor();
    let canvas = h.get_by_label("Schematic canvas").rect();
    let from = canvas.center() - egui::vec2(140., 100.);
    let to = from + egui::vec2(250., 0.);
    h.hover_at(from);
    h.key_press(Key::B);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Bus { .. })));
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
    click_canvas_at(&mut h, from);
    h.hover_at(to);
    h.run();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
    click_canvas_at(&mut h, to);
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().session.project().unwrap().buses().len(), 1);
    assert!(matches!(&h.state().views.active.schematic.tool, Some(Tool::Bus { points, .. }) if points.is_empty()));
    // click_canvas_at ends with PointerGone. Only hide the arrow again on re-entry.
    assert_ne!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
    h.hover_at(to);
    h.run();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
    h.key_press(Key::Escape);
    h.hover_at(canvas.center());
    h.run();
    assert_ne!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
    h.state_mut().keymap.bind(keymap::SCHEMATIC_DRAW_BUS, "F6", false).unwrap();
    h.key_press(Key::B);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    h.key_press(Key::F6);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Bus { .. })));
    assert_eq!(h.state().keymap.effective(keymap::BOARD_POUR_COPPER).as_deref(), Some("B"));
}

/// Finishing one wire clears its route draft but retains the drawing mode. The next route
/// starts independently, and each completion is exactly one shared undo step.
#[test]
fn wire_mode_stays_armed_for_independent_routes_until_cancelled() {
    let mut h = editor();
    let canvas = h.get_by_label("Schematic canvas").rect();
    h.key_press(Key::W);
    h.run();
    for i in 0..2 {
        let from = canvas.center() + egui::vec2(-200., -100. + i as f32 * 160.);
        let to = from + egui::vec2(250., 0.);
        click_canvas_at(&mut h, from);
        h.hover_at(to);
        h.run();
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state().session.project().unwrap().wires().len(), i + 1);
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })));
    }
    let before = h.state().session.snapshot().unwrap();
    right_click(&mut h, canvas.center());
    click(&mut h, "Switch bend direction");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    right_click(&mut h, canvas.center());
    click(&mut h, "Cancel");
    assert!(h.state().views.active.schematic.tool.is_none());
    click(&mut h, "Undo");
    assert_eq!(h.state().session.project().unwrap().wires().len(), 1);
    click(&mut h, "Redo");
    assert_eq!(h.state().session.project().unwrap().wires().len(), 2);
}

/// With no tool active, W over an unconnected pin starts the wire there exactly as a click on
/// the pin would: the next click places the first corner and Enter commits a wire from that pin.
/// Over empty canvas from idle, W only arms the tool. Once the Wire tool is armed, W over the
/// other open pin starts the next wire there, as a click would.
#[test]
fn w_over_a_pin_starts_the_wire_there_and_elsewhere_only_arms() {
    use pcbcraft_engine::schematic::{GRID_NM, Point, WireEndpoint};
    let mut h = editor();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let canvas = h.get_by_label("Schematic canvas").rect();
    let screen = |h: &Harness<'_, PcbApp>, point: Point| h.state().views.active.camera.screen(point, canvas);

    // Empty canvas: W arms the tool and the first click still chooses the start.
    h.hover_at(canvas.center() + egui::vec2(-400., -250.));
    h.run();
    h.key_press(Key::W);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })));
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());

    let before = h.state().session.snapshot().unwrap();
    let symbol = &before.symbols()[0];
    let (terminal, pin) = (symbol.terminals()[0], symbol.pins()[0]);
    // Leave the pin away from the body, then turn, so the route never crosses the symbol.
    let (dx, dy) = ((pin.x_nm - symbol.position.x_nm).signum(), (pin.y_nm - symbol.position.y_nm).signum());
    let corner = Point { x_nm: pin.x_nm + dx * 4 * GRID_NM, y_nm: pin.y_nm + dy * 4 * GRID_NM };
    let end = if dx != 0 { Point { y_nm: corner.y_nm - 4 * GRID_NM, ..corner } } else { Point { x_nm: corner.x_nm - 4 * GRID_NM, ..corner } };

    // Over the pin, W starts the wire at that pin without an extra click or a document edit.
    h.hover_at(screen(&h, pin));
    h.run();
    h.key_press(Key::W);
    h.run();
    assert!(
        matches!(&h.state().views.active.schematic.tool,
            Some(Tool::Wire { start: Some(pcbcraft_engine::wire::Anchor::Existing(WireEndpoint::Terminal(at))), .. }) if *at == terminal),
        "{:?}",
        h.state().views.active.schematic.tool
    );
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    // The next click places the first corner; Enter commits a wire that starts at the pin.
    let corner_at = screen(&h, corner);
    click_canvas_at(&mut h, corner_at);
    assert!(h.state().session.project().unwrap().wires().is_empty());
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: Some(_), .. })));
    h.hover_at(screen(&h, end));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    let project = h.state().session.snapshot().unwrap();
    let [wire] = project.wires() else { panic!("one wire is committed: {:?}", project.wires().len()) };
    assert!(wire.endpoints().contains(&WireEndpoint::Terminal(terminal)), "{:?}", wire.endpoints());
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })));

    // With the Wire tool armed, W over the other open pin starts the next wire there.
    let other = symbol.terminals()[1];
    h.hover_at(screen(&h, symbol_pin(&h, 1)));
    h.run();
    h.key_press(Key::W);
    h.run();
    assert!(
        matches!(&h.state().views.active.schematic.tool,
            Some(Tool::Wire { start: Some(pcbcraft_engine::wire::Anchor::Existing(WireEndpoint::Terminal(at))), .. }) if *at == other),
        "{:?}",
        h.state().views.active.schematic.tool
    );
    assert!(Arc::ptr_eq(&project, &h.state().session.snapshot().unwrap()));
}

/// W acts as a primary click at the pointer for the whole wire gesture, so a route can be drawn
/// from the keyboard alone: W over pin A starts it, W over empty canvas places corners without
/// an edit, and W over pin B ends it as one wire and one undo step. The tool stays armed, W over
/// another pin starts the next wire, and Escape still cancels in two stages. With the tool armed
/// and no start, W over empty canvas starts a free wire there, as a click would.
#[test]
fn w_draws_a_whole_route_like_clicks_and_starts_the_next_one() {
    use pcbcraft_engine::schematic::{GRID_NM, Point, WireEndpoint};
    use pcbcraft_engine::wire::Anchor;
    let mut h = editor();
    let place = |h: &mut Harness<'_, PcbApp>, at: Point| {
        let revision = h.state().session.revision();
        h.state_mut()
            .run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision}));
        h.run();
    };
    place(&mut h, Point { x_nm: 0, y_nm: 0 });
    // The second resistor sits beside the first, across their pin axis.
    let horizontal = symbol_pin(&h, 0).x_nm != 0;
    let side = if horizontal { Point { x_nm: 0, y_nm: 20 * GRID_NM } } else { Point { x_nm: 20 * GRID_NM, y_nm: 0 } };
    place(&mut h, side);
    let canvas = h.get_by_label("Schematic canvas").rect();
    let screen = |h: &Harness<'_, PcbApp>, point: Point| h.state().views.active.camera.screen(point, canvas);
    let press_w_at = |h: &mut Harness<'_, PcbApp>, point: Point| {
        let pos = screen(h, point);
        h.hover_at(pos);
        h.run();
        h.key_press(Key::W);
        h.run();
    };
    let before = h.state().session.snapshot().unwrap();
    let [first, second] = before.symbols() else { panic!("two resistors: {}", before.symbols().len()) };
    assert_eq!(second.position, side);
    let (a, b) = (first.pins()[0], second.pins()[0]);
    let (from, to) = (first.terminals()[0], second.terminals()[0]);
    // Leave pin A away from its body, cross over beside pin B, then come back in to pin B.
    let (dx, dy) = ((a.x_nm - first.position.x_nm).signum(), (a.y_nm - first.position.y_nm).signum());
    let out = Point { x_nm: a.x_nm + dx * 4 * GRID_NM, y_nm: a.y_nm + dy * 4 * GRID_NM };
    let across = Point { x_nm: out.x_nm + side.x_nm, y_nm: out.y_nm + side.y_nm };

    press_w_at(&mut h, a);
    assert!(
        matches!(&h.state().views.active.schematic.tool, Some(Tool::Wire { start: Some(Anchor::Existing(WireEndpoint::Terminal(at))), .. }) if *at == from),
        "W over pin A starts there: {:?}",
        h.state().views.active.schematic.tool
    );
    for corner in [out, across] {
        press_w_at(&mut h, corner);
        assert_eq!(h.state().message, None);
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()), "a corner is not an edit");
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: Some(_), .. })));
    }
    press_w_at(&mut h, b);
    assert_eq!(h.state().message, None);
    let project = h.state().session.snapshot().unwrap();
    let [wire] = project.wires() else { panic!("one wire is committed: {:?}", project.wires().len()) };
    assert!(
        wire.endpoints().contains(&WireEndpoint::Terminal(from)) && wire.endpoints().contains(&WireEndpoint::Terminal(to)),
        "{:?}",
        wire.endpoints()
    );
    let mut path = project.wire_path(wire);
    if path.first() != Some(&a) {
        path.reverse();
    }
    assert_eq!(path, vec![a, out, across, b]);
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })), "the tool stays armed");

    // The next W over a pin starts an independent wire; Escape drops it, then leaves the tool.
    let (next, next_pin) = (first.terminals()[1], first.pins()[1]);
    press_w_at(&mut h, next_pin);
    assert!(
        matches!(&h.state().views.active.schematic.tool, Some(Tool::Wire { start: Some(Anchor::Existing(WireEndpoint::Terminal(at))), .. }) if *at == next),
        "{:?}",
        h.state().views.active.schematic.tool
    );
    h.key_press(Key::Escape);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })));

    // Armed with no start, W over empty canvas starts a free wire there, as a click would.
    let empty = h.state().views.active.camera.snap(canvas.center() + egui::vec2(-400., -250.), canvas);
    press_w_at(&mut h, empty);
    assert!(
        matches!(&h.state().views.active.schematic.tool, Some(Tool::Wire { start: Some(Anchor::Free(at)), .. }) if *at == empty),
        "{:?}",
        h.state().views.active.schematic.tool
    );
    h.key_press(Key::Escape);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })));
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    assert!(Arc::ptr_eq(&project, &h.state().session.snapshot().unwrap()));

    click(&mut h, "Undo");
    assert!(h.state().session.project().unwrap().wires().is_empty());
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// Only the topmost label under the pointer decides whether W selects or wires, as for a click:
/// over the anchor of a newer label placed on an older label's ink, W starts a wire there.
#[test]
fn w_over_a_newer_label_anchor_on_older_label_ink_starts_a_wire() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    let mut h = editor();
    let revision = h.state().session.revision();
    let older = json!({"name":"A_LONG_LOCAL_NET_NAME","style":"local","x_nm":0,"y_nm":0,"expected_revision":revision});
    h.state_mut().run(pcbcraft_engine::net_labels::ADD, &older);
    h.run();
    let canvas = h.get_by_label("Schematic canvas").rect();
    let at = {
        let project = h.state().session.snapshot().unwrap();
        let camera = &h.state().views.active.camera;
        let painter = egui::Painter::new(h.ctx.clone(), egui::LayerId::background(), canvas);
        let label = &project.net_labels()[0];
        let ink = crate::net_labels::bounds(&project, &painter, camera, canvas, label);
        let anchor = camera.screen(label.at, canvas);
        (-40..=40)
            .flat_map(|x| (-2..=2).map(move |y| Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }))
            .find(|point| {
                let screen = camera.screen(*point, canvas);
                ink.contains(screen) && screen.distance(anchor) > 12.
            })
            .expect("a grid point on the older label's ink away from its anchor")
    };
    let revision = h.state().session.revision();
    let newer = json!({"name":"B","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision});
    h.state_mut().run(pcbcraft_engine::net_labels::ADD, &newer);
    h.run();
    let project = h.state().session.snapshot().unwrap();
    assert_eq!(project.net_labels().len(), 2);

    let screen = h.state().views.active.camera.screen(at, canvas);
    h.hover_at(screen);
    h.run();
    h.key_press(Key::W);
    h.run();
    assert!(
        matches!(&h.state().views.active.schematic.tool,
            Some(Tool::Wire { start: Some(anchor), .. }) if anchor.position(&project) == Some(at)),
        "{:?}",
        h.state().views.active.schematic.tool
    );
}

/// Press W in the same frame as `after`, which follows it, and let the canvas settle.
fn press_w_then(h: &mut Harness<'_, PcbApp>, after: egui::Pos2) {
    let press = egui::Event::Key { key: Key::W, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([press, egui::Event::PointerMoved(after)]);
    h.run_steps(4);
    h.key_up(Key::W);
    h.run();
}

/// W acts where the pointer was when it was pressed, also when the pointer moves on in the same
/// frame: it starts a wire at the pin, places the corner and ends the wire there. Pressed outside
/// the canvas it starts nothing where the pointer comes in.
#[test]
fn w_acts_where_the_pointer_was_at_the_press() {
    use pcbcraft_engine::{
        schematic::{GRID_NM, Point, WireEndpoint},
        wire::Anchor,
    };
    let mut h = editor();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let canvas = h.get_by_label("Schematic canvas").rect();
    let before = h.state().session.snapshot().unwrap();
    let symbol = &before.symbols()[0];
    let (terminal, pin) = (symbol.terminals()[0], symbol.pins()[0]);
    let (dx, dy) = ((pin.x_nm - symbol.position.x_nm).signum(), (pin.y_nm - symbol.position.y_nm).signum());
    let out = |point: Point, steps: i64| Point { x_nm: point.x_nm + dx * steps * GRID_NM, y_nm: point.y_nm + dy * steps * GRID_NM };
    let aside = |point: Point, steps: i64| Point { x_nm: point.x_nm + dy * steps * GRID_NM, y_nm: point.y_nm + dx * steps * GRID_NM };
    let screen = |h: &Harness<'_, PcbApp>, point: Point| h.state().views.active.camera.screen(point, canvas);
    let start = |h: &Harness<'_, PcbApp>| match &h.state().views.active.schematic.tool {
        Some(Tool::Wire { start, .. }) => *start,
        other => panic!("the wire tool is armed: {other:?}"),
    };

    let on_pin = screen(&h, pin);
    h.hover_at(egui::pos2(on_pin.x, 2.));
    h.run();
    press_w_then(&mut h, on_pin);
    assert_eq!(start(&h), None, "pressed outside the canvas");
    h.key_press(Key::Escape);
    h.run();

    h.hover_at(on_pin);
    h.run();
    let away = screen(&h, out(pin, 12));
    press_w_then(&mut h, away);
    assert_eq!(start(&h), Some(Anchor::Existing(WireEndpoint::Terminal(terminal))), "pressed on the pin");

    let corner = out(pin, 4);
    h.hover_at(screen(&h, corner));
    h.run();
    press_w_then(&mut h, away);
    let fixed = h.state().views.active.schematic.wire_draft.fixed_prefix().map(<[Point]>::to_vec);
    assert_eq!(fixed.as_ref().and_then(|path| path.last()), Some(&corner), "W placed the corner where it was pressed: {fixed:?}");
    h.hover_at(screen(&h, aside(corner, 6)));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    let project = h.state().session.snapshot().unwrap();
    let [wire] = project.wires() else { panic!("one wire: {}", project.wires().len()) };
    let path = project.wire_path(wire);
    assert!(path.contains(&corner), "the corner is where W was pressed, {corner:?}: {path:?}");
}

/// A Draw wire press the pane has not consumed is dropped when the pane loses input, so it cannot
/// start or advance a wire after focus returns.
#[test]
fn a_pending_w_press_is_dropped_when_the_pane_loses_input() {
    let mut h = editor();
    for click in [crate::schematic_canvas::KeyClick::Idle, crate::schematic_canvas::KeyClick::Wire] {
        h.state_mut().views.active.schematic.wire_draft.click_requested = Some((click, pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 0 }));
        h.state_mut().views.suspend();
        assert_eq!(h.state().views.active.schematic.wire_draft.click_requested, None);
    }
}

/// W starts the wire at the pin it was pressed on also when Pan mode moves the sheet with the
/// pointer in the same frame.
#[test]
fn w_starts_at_the_pin_while_the_sheet_pans() {
    use pcbcraft_engine::{schematic::WireEndpoint, wire::Anchor};
    let mut h = editor();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let canvas = h.get_by_label("Schematic canvas").rect();
    let pin = symbol_pin(&h, 0);
    let terminal = h.state().session.project().unwrap().symbols()[0].terminals()[0];
    let on_pin = h.state().views.active.camera.screen(pin, canvas);
    h.state_mut().views.active.nav_toggle.active = Some(crate::nav_mode::NavMode::Pan);
    h.hover_at(on_pin);
    h.run();
    assert_eq!(h.state().views.active.camera.screen(pin, canvas), on_pin);
    press_w_then(&mut h, on_pin + egui::vec2(80., 40.));
    let moved = h.state().views.active.camera.screen(pin, canvas) - on_pin;
    assert!((moved - egui::vec2(80., 40.)).length() < 1., "the sheet follows the pointer: {moved:?}");
    assert!(
        matches!(&h.state().views.active.schematic.tool, Some(Tool::Wire { start: Some(Anchor::Existing(WireEndpoint::Terminal(at))), .. }) if *at == terminal),
        "{:?}",
        h.state().views.active.schematic.tool
    );
}

/// The model position of pin `index` on the first placed symbol.
fn symbol_pin(h: &Harness<'_, PcbApp>, index: usize) -> pcbcraft_engine::schematic::Point {
    h.state().session.project().unwrap().symbols()[0].pins()[index]
}

/// A context menu opened in the second split starts and cancels only that pane's tool.
#[test]
fn tool_context_actions_belong_to_their_split_pane() {
    let mut h = editor();
    h.set_size(egui::vec2(1700., 900.));
    h.run();
    click(&mut h, "View");
    click(&mut h, "Split editor views");
    let at = h.get_by_label("Schematic canvas 2").rect().center();
    let before = h.state().session.snapshot().unwrap();
    right_click(&mut h, at);
    click(&mut h, "Grid");
    click(&mut h, "10 mil");
    assert_eq!(h.state().views.active.camera.snap_nm(), 10 * pcbcraft_chrome::grid::NM_PER_MIL);
    assert_eq!(h.state().views.view(ViewId(0)).unwrap().camera.snap_nm(), 50 * pcbcraft_chrome::grid::NM_PER_MIL);
    right_click(&mut h, at);
    click(&mut h, "Draw wires");
    assert_eq!(h.state().views.active.id().0, 1);
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })));
    assert!(h.state().views.view(ViewId(0)).unwrap().schematic.tool.is_none());
    right_click(&mut h, at);
    click(&mut h, "Cancel");
    assert!(h.state().views.active.schematic.tool.is_none());
    assert!(h.state().views.view(ViewId(0)).unwrap().schematic.tool.is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Open the pointer menu with complete secondary events without starting a selection rectangle.
pub(super) fn right_click(h: &mut Harness<'_, PcbApp>, at: egui::Pos2) {
    h.hover_at(at);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
}
