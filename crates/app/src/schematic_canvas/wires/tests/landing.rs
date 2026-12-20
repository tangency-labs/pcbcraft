//! Dragging a part so that its pins land on other pins: the marks before the drop, and the review
//! before two nets are joined.
use super::*;
use crate::Dialog;
use pcbcraft_engine::schematic::Terminal;

/// Resistors centred at the given grid points, with their pins 4 steps to either side, and a wire down
/// from every pin 2 and pin 1 listed in `stubs`.
fn parts(centers: &[(i64, i64)], stubs: &[(usize, usize)]) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    app.session.apply("project.new", &json!({"name":"Landing"})).unwrap();
    for &(x, y) in centers {
        let at = grid(x, y);
        app.session.apply(PLACE_RESISTOR, &json!({"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":app.session.revision()})).unwrap();
    }
    for &(part, number) in stubs {
        let pin = app.session.project().unwrap().symbols()[part].terminals()[number - 1];
        let from = app.session.project().unwrap().terminal_position(pin).unwrap();
        let to = Point { x_nm: from.x_nm, y_nm: from.y_nm - 4 * GRID_NM };
        let params = json!({"from":pin.inspect(),"to":to,"bends":[],"expected_revision":app.session.revision()});
        app.session.apply(DRAW_WIRE, &params).unwrap();
    }
    let mut h = Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(20).build_ui_state(|ui, app| app.frame(ui), app);
    h.run();
    h
}

fn pin(h: &Harness<'_, PcbApp>, part: usize, number: usize) -> Terminal {
    h.state().session.project().unwrap().symbols()[part].terminals()[number - 1]
}

/// Whether pin 2 of the first part and pin 1 of the second are on one net.
fn joined(h: &Harness<'_, PcbApp>) -> bool {
    let nets = h.state().session.project().unwrap().connectivity();
    nets.net_index_for(pin(h, 0, 2)).is_some_and(|net| nets.net_index_for(pin(h, 1, 1)) == Some(net))
}

/// Drag the second part's body so that its pin 1 lies on pin 2 of the first, without letting go.
fn drag_onto_first(h: &mut Harness<'_, PcbApp>, from: (i64, i64)) {
    let to = screen(h, grid(8, 0));
    drag(h, grid(from.0, from.1), to);
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::Move { .. })));
}

fn drop_at(h: &mut Harness<'_, PcbApp>, at: Point) {
    let at = screen(h, at);
    h.drop_at(at);
    h.run();
}

/// The pin that will connect is marked during the drag and connected by the drop, as one Undo step.
#[test]
fn a_dragged_part_connects_to_the_pin_it_is_dropped_on() {
    let mut h = parts(&[(0, 0), (8, 8)], &[]);
    let before = h.state().session.snapshot().unwrap();
    drag_onto_first(&mut h, (8, 8));
    let marks = h.state().views.active.schematic.preview_cache.candidate().unwrap();
    assert_eq!(marks.connects, [grid(4, 0)]);
    assert!(marks.joins.is_empty());
    assert!(!joined(&h), "nothing is connected before the drop");
    drop_at(&mut h, grid(8, 0));
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(joined(&h));
    h.state_mut().run("edit.undo", &serde_json::Value::Null);
    crate::tests::assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// A part that leaves its own net label behind and lands on a labelled pin connects there through the
/// label, without a new wire. The pin is still marked.
#[test]
fn a_pin_that_lands_on_a_labelled_pin_is_marked() {
    let mut h = parts(&[(0, 0), (16, 0)], &[]);
    for (name, at) in [("VIN", grid(4, 0)), ("OUT", grid(12, 0))] {
        let revision = h.state().session.revision();
        let params = json!({"name":name,"x_nm":at.x_nm,"y_nm":at.y_nm,"style":"local","expected_revision":revision});
        h.state_mut().session.apply("schematic.place_net_label", &params).unwrap();
    }
    h.run();
    let from = screen(&h, grid(16, 0));
    h.drag_at(from);
    h.drop_at(from);
    h.run();
    h.key_press(egui::Key::M);
    h.run();
    let to = screen(&h, grid(8, 0));
    h.hover_at(to);
    h.run();
    let marks = h.state().views.active.schematic.preview_cache.candidate().unwrap();
    assert_eq!(marks.connects, [grid(4, 0)]);
    assert!(marks.joins.is_empty());
}

/// Where the drop would join two nets, the mark names them and the drop asks. Cancel changes nothing;
/// Join Nets makes the move.
#[test]
fn joining_two_nets_is_reviewed_first() {
    for accept in [false, true] {
        let mut h = parts(&[(0, 0), (8, 8)], &[(0, 2), (1, 1)]);
        let before = h.state().session.snapshot().unwrap();
        drag_onto_first(&mut h, (8, 8));
        let joins = h.state().views.active.schematic.preview_cache.candidate().unwrap().joins.clone();
        assert_eq!(joins.len(), 1);
        assert_eq!(joins[0].0, grid(4, 0));
        drop_at(&mut h, grid(8, 0));
        assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        assert!(matches!(h.state().dialog, Dialog::NetJoin(_)));
        h.get_by_label("This edit joins two nets:");
        h.get_by_label(&joins[0].1);
        click(&mut h, if accept { "Join Nets" } else { "Cancel" });
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_eq!(h.state().message, None);
        assert_eq!(joined(&h), accept);
        if !accept {
            assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        }
    }
}

/// A new part whose pin lands where wires of two nets cross asks like a move does. Repeat placement goes
/// on after either answer, with a tool that can place the next part.
#[test]
fn repeat_placement_goes_on_after_the_review() {
    for accept in [false, true] {
        let mut h = parts(&[(0, 0), (8, 10)], &[]);
        for (part, to) in [(0, grid(14, 0)), (1, grid(12, -8))] {
            let from = pin(&h, part, 2).inspect();
            let revision = h.state().session.revision();
            let params = json!({"from":from,"to":to,"bends":[],"expected_revision":revision});
            h.state_mut().session.apply(DRAW_WIRE, &params).unwrap();
        }
        assert!(!h.state().session.project().unwrap().connectivity().nets.is_empty());
        h.state_mut().parts.set_repeat(true);
        h.key_press(egui::Key::A);
        h.run();
        click(&mut h, "Resistor");
        click(&mut h, "Place");
        let at = screen(&h, grid(16, 0));
        crate::tests::click_canvas_at(&mut h, at);
        assert!(matches!(h.state().dialog, Dialog::NetJoin(_)), "{:?}", h.state().message);
        click(&mut h, if accept { "Join Nets" } else { "Cancel" });
        assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::PlaceSymbol { .. })));
        let at = screen(&h, grid(0, -16));
        crate::tests::click_canvas_at(&mut h, at);
        assert_eq!(h.state().message, None);
        assert_eq!(h.state().session.project().unwrap().symbols().len(), if accept { 4 } else { 3 });
    }
}

/// No ring promises a connection that the drop refuses: at a pin with a no-connect marker, or on pins
/// that lie on each other unconnected.
#[test]
fn refused_landings_have_no_ring() {
    let mut h = parts(&[(0, 0)], &[]);
    let found = |h: &Harness<'_, PcbApp>| {
        let project = h.state().session.snapshot().unwrap();
        super::super::super::landing::landings(&project, &project.symbols()[0], grid(8, 0))
    };
    assert_eq!(found(&h), [grid(4, 0)]);
    let part = h.state().session.project().unwrap().symbols()[0].component_id();
    let revision = h.state().session.revision();
    let params = json!({"target":{"part":part,"terminal":"2"},"marked":true,"expected_revision":revision});
    h.state_mut().session.apply(pcbcraft_engine::no_connect::SET, &params).unwrap();
    assert!(found(&h).is_empty());
    h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
    let revision = h.state().session.revision();
    let params = json!({"definition":"resistor","x_nm":grid(8, 0).x_nm,"y_nm":0,"connect_pins":false,"expected_revision":revision});
    h.state_mut().session.apply(pcbcraft_engine::PLACE_SYMBOL, &params).unwrap();
    assert!(!found(&h).contains(&grid(4, 0)));
}
