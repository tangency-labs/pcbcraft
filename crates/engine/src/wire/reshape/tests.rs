use serde_json::json;

mod attachment;

use super::*;
use crate::{
    CONNECT_PINS, DRAW_WIRE, MOVE_SYMBOL, PLACE_SYMBOL,
    persistence::{self, Encoding},
    schematic::{GRID_NM, Terminal},
};

/// A grid point as a model point.
fn grid(x: i64, y: i64) -> Point {
    Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }
}

/// A grid point as a command value.
fn at(x: i64, y: i64) -> Value {
    json!(grid(x, y))
}

/// A project with one free wire (0,0) → (10,0) → (10,10), and its wire ID.
fn free_wire() -> (Session, String) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Reshape"})).unwrap();
    session.apply(DRAW_WIRE, &json!({"from": at(0, 0), "to": at(10, 10), "bends": [at(10, 0)], "expected_revision": session.revision()})).unwrap();
    let id = session.project().unwrap().wires()[0].id();
    (session, id)
}

/// Every wire's drawn route, in wire order.
fn routes(session: &Session) -> Vec<Vec<Point>> {
    let project = session.project().unwrap();
    project.wires().iter().map(|wire| project.wire_path(wire)).collect()
}

/// Run a reshape command at the current revision.
fn run(session: &mut Session, command: &str, params: Value) -> Result<u64, CommandError> {
    let mut params = params;
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params)
}

/// The project's identities and connections, which no reshape may change.
fn identities(session: &Session) -> (Vec<[WireEndpoint; 2]>, Value, Vec<u64>) {
    let project = session.project().unwrap();
    let ends = project.wires().iter().map(|wire| wire.endpoints()).collect();
    let nets = session.inspect()["project"]["schematic"]["netlist"].clone();
    (ends, nets, project.junctions().map(|(id, _)| id).collect())
}

/// A segment slides across its direction; fixed ends gain an orthogonal leg, the wire keeps
/// its endpoints, and the edit undoes and redoes as one step.
#[test]
fn sliding_a_segment_keeps_the_ends_and_connections() {
    let (mut session, wire) = free_wire();
    let before = session.snapshot().unwrap();
    let kept = identities(&session);
    let revision = session.revision();
    run(&mut session, crate::MOVE_WIRE_SEGMENT, json!({"wire": wire, "at": at(10, 5), "to": at(14, 5)})).unwrap();
    assert_eq!(routes(&session), vec![vec![grid(0, 0), grid(14, 0), grid(14, 10), grid(10, 10)]]);
    assert_eq!(session.revision(), revision + 1);
    assert_eq!(identities(&session), kept);

    // The first leg slides down from its fixed start.
    run(&mut session, crate::MOVE_WIRE_SEGMENT, json!({"wire": wire, "at": at(5, 0), "to": at(5, -3)})).unwrap();
    assert_eq!(routes(&session), vec![vec![grid(0, 0), grid(0, -3), grid(14, -3), grid(14, 10), grid(10, 10)]]);
    session.apply("edit.undo", &Value::Null).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(routes(&session), vec![vec![grid(0, 0), grid(14, 0), grid(14, 10), grid(10, 10)]]);

    // Sliding a leg back over its neighbour collapses the corners it no longer needs.
    run(&mut session, crate::MOVE_WIRE_SEGMENT, json!({"wire": wire, "at": at(14, 5), "to": at(10, 5)})).unwrap();
    assert_eq!(routes(&session), vec![vec![grid(0, 0), grid(10, 0), grid(10, 10)]]);
}

/// Moving a corner slides both legs that meet there, adding a leg at each fixed end.
#[test]
fn moving_a_corner_reshapes_its_two_legs() {
    let (mut session, wire) = free_wire();
    let kept = identities(&session);
    run(&mut session, crate::MOVE_WIRE_CORNER, json!({"wire": wire, "at": at(10, 0), "to": at(6, 4)})).unwrap();
    assert_eq!(routes(&session), vec![vec![grid(0, 0), grid(0, 4), grid(6, 4), grid(6, 10), grid(10, 10)]]);
    assert_eq!(identities(&session), kept);
    // An interior corner with interior neighbours moves them along their own legs.
    run(&mut session, crate::MOVE_WIRE_CORNER, json!({"wire": wire, "at": at(6, 4), "to": at(3, 7)})).unwrap();
    assert_eq!(routes(&session), vec![vec![grid(0, 0), grid(0, 7), grid(3, 7), grid(3, 10), grid(10, 10)]]);
}

/// A free end moves with its end leg; a junction drags every attached route; the far ends and
/// all identities stay put.
#[test]
fn moving_a_junction_reshapes_every_attached_wire() {
    let (mut session, _) = free_wire();
    let end = session.project().unwrap().wires()[0].endpoints()[1];
    let WireEndpoint::Junction(junction) = end else { panic!("free wires end on junctions") };
    // Branch from the free end: (10,10) → (20,10).
    run(&mut session, DRAW_WIRE, json!({"from": end.inspect(), "to": at(20, 10), "bends": []})).unwrap();
    let kept = identities(&session);
    run(&mut session, crate::MOVE_JUNCTION, json!({"junction": format!("junction-{junction}"), "to": at(12, 13)})).unwrap();
    assert_eq!(
        routes(&session),
        vec![vec![grid(0, 0), grid(12, 0), grid(12, 13)], vec![grid(12, 13), grid(20, 13), grid(20, 10)]],
        "the vertical end leg follows across, the one-leg branch gains a corner at its far end"
    );
    assert_eq!(identities(&session), kept);
    assert_eq!(session.project().unwrap().endpoint_position(end), Some(grid(12, 13)));
}

/// A pin-to-pin route reshapes without changing its terminals or net, and its end legs still
/// follow a symbol moved afterwards. An automatic legacy route is saved explicitly once edited.
#[test]
fn pin_routes_keep_their_terminals() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Pins"})).unwrap();
    for x in [0, 20] {
        run(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": x * GRID_NM, "y_nm": x / 2 * GRID_NM})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    run(&mut session, CONNECT_PINS, json!({"from": {"symbol": symbols[0], "terminal": "2"}, "to": {"symbol": symbols[1], "terminal": "1"}})).unwrap();
    let project = session.project().unwrap();
    let wire = project.wires()[0].clone();
    assert!(wire.bends().is_none(), "Connect Pins keeps an automatic route");
    let route = project.wire_path(&wire);
    assert_eq!(route.len(), 4, "a diagonal pin link has a middle vertical leg");
    let middle = Point { x_nm: route[1].x_nm, y_nm: (route[1].y_nm + route[2].y_nm) / 2 };
    let kept = identities(&session);

    // Moves to the grabbed point keep the automatic route: no authored bends, revision or undo step.
    let (snapshot, revision) = (session.snapshot().unwrap(), session.revision());
    run(&mut session, crate::MOVE_WIRE_SEGMENT, json!({"wire": wire.id(), "at": middle, "to": middle})).unwrap();
    run(&mut session, crate::MOVE_WIRE_CORNER, json!({"wire": wire.id(), "at": route[1], "to": route[1]})).unwrap();
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert!(session.project().unwrap().wires()[0].bends().is_none());
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(session.project().unwrap().wires().is_empty(), "the only undo step is still Connect Pins");
    session.apply("edit.redo", &Value::Null).unwrap();

    let to = Point { x_nm: middle.x_nm + 2 * GRID_NM, y_nm: middle.y_nm };
    run(&mut session, crate::MOVE_WIRE_SEGMENT, json!({"wire": wire.id(), "at": middle, "to": to})).unwrap();
    assert_eq!(identities(&session), kept);
    let project = session.project().unwrap();
    let moved = project.wire_path(&project.wires()[0]);
    assert_eq!((moved[1].x_nm, moved[2].x_nm), (to.x_nm, to.x_nm));
    assert!(project.wires()[0].bends().is_some(), "the edited route is authored");
    let terminals: Vec<Terminal> = project.wires()[0].terminals();
    assert_eq!(terminals.len(), 2);

    // Save and reopen keep the authored route.
    let snapshot = session.snapshot().unwrap();
    for encoding in [Encoding::Json, Encoding::Zip] {
        let bytes = persistence::diagnostic_test_file(snapshot.clone(), encoding).unwrap();
        let (loaded, _) = persistence::decode_diagnostic_file(&bytes).unwrap();
        assert_eq!(loaded.wire_path(&loaded.wires()[0]), moved);
    }

    // Moving a connected symbol afterwards still keeps the pins attached.
    let position = project.symbols()[1].position;
    run(&mut session, MOVE_SYMBOL, json!({"symbol": symbols[1], "x_nm": position.x_nm + 4 * GRID_NM, "y_nm": position.y_nm})).unwrap();
    assert_eq!(identities(&session), kept);
}

/// Points off the route, the wrong kind of point, moves along a segment, missing identities,
/// out-of-bounds targets and stale revisions are refused, changing nothing. A move to the
/// grabbed point changes nothing and adds no undo step.
#[test]
fn invalid_reshapes_change_nothing() {
    let (mut session, wire) = free_wire();
    let before = session.inspect();
    let segment = crate::MOVE_WIRE_SEGMENT;
    let corner = crate::MOVE_WIRE_CORNER;
    let cases = [
        (segment, json!({"wire": wire, "at": at(5, 5), "to": at(5, 7)}), "not on the wire"),
        (segment, json!({"wire": wire, "at": at(10, 0), "to": at(10, 3)}), "corner"),
        (segment, json!({"wire": wire, "at": at(10, 5), "to": at(12, 6)}), "across its direction"),
        (corner, json!({"wire": wire, "at": at(5, 0), "to": at(5, 3)}), "not a corner"),
        (corner, json!({"wire": wire, "at": at(0, 0), "to": at(1, 1)}), "an end of the wire"),
        (corner, json!({"wire": "wire-999", "at": at(10, 0), "to": at(1, 1)}), "does not exist"),
        (crate::MOVE_JUNCTION, json!({"junction": "junction-999", "to": at(1, 1)}), "does not exist"),
    ];
    for (command, params, reason) in cases {
        let error = run(&mut session, command, params).unwrap_err().to_string();
        assert!(error.contains(reason), "{command}: {error}");
        assert_eq!(session.inspect(), before);
    }
    let limit = json!({"x_nm": crate::schematic::MAX_CENTER_NM + 1, "y_nm": 0});
    assert!(run(&mut session, corner, json!({"wire": wire, "at": at(10, 0), "to": limit})).is_err());
    let edge = json!({"x_nm": crate::schematic::MAX_CENTER_NM, "y_nm": 0});
    run(&mut session, corner, json!({"wire": wire, "at": at(10, 0), "to": edge})).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let stale = json!({"wire": wire, "at": at(10, 5), "to": at(14, 5), "expected_revision": session.revision() - 1});
    assert!(session.apply(segment, &stale).is_err());
    let revision = session.revision();
    let undo = session.available("edit.undo");
    run(&mut session, segment, json!({"wire": wire, "at": at(10, 5), "to": at(10, 5)})).unwrap();
    assert_eq!((session.revision(), session.available("edit.undo")), (revision, undo));
}

/// A reshape that would need more than the bend limit is refused as a whole.
#[test]
fn reshapes_stay_within_the_bend_limit() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Stairs"})).unwrap();
    // A staircase with exactly MAX_BENDS bends: right, down, right, down, …
    let bends: Vec<_> = (0..MAX_BENDS as i64).map(|k| at((k + 2) / 2, (k + 1) / 2)).collect();
    let last = MAX_BENDS as i64;
    let to = at((last + 2) / 2, (last + 1) / 2);
    run(&mut session, DRAW_WIRE, json!({"from": at(0, 0), "to": to, "bends": bends})).unwrap();
    let wire = session.project().unwrap().wires()[0].id();
    let route = routes(&session)[0].clone();
    assert_eq!(route.len(), MAX_BENDS + 2);
    // Sliding the first leg away from its fixed start adds a leg, one too many.
    let first = Point { x_nm: GRID_NM / 2, y_nm: 0 };
    let before = session.inspect();
    let error =
        run(&mut session, crate::MOVE_WIRE_SEGMENT, json!({"wire": wire, "at": first, "to": {"x_nm": GRID_NM / 2, "y_nm": -GRID_NM}})).unwrap_err();
    assert_eq!(error.code(), crate::error_codes::ErrorCode::CapExceeded);
    assert!(error.to_string().contains(&format!("more than {MAX_BENDS} bends")), "{error}");
    assert_eq!(session.inspect(), before);
    assert_eq!(routes(&session)[0], route);
}

/// Sliding one net's wire leg or corner onto another net's wire would heal the two together;
/// both moves are refused with the joined pair listed, and change nothing (#1959).
#[test]
fn sliding_onto_another_nets_wire_is_refused() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Two nets"})).unwrap();
    for (x, y) in [(0, 0), (20, 0), (0, 20), (20, 20)] {
        run(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": x * GRID_NM, "y_nm": y * GRID_NM})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    for pair in [[0, 1], [2, 3]] {
        let (from, to) = (&symbols[pair[0]], &symbols[pair[1]]);
        run(&mut session, CONNECT_PINS, json!({"from": {"symbol": from, "terminal": "2"}, "to": {"symbol": to, "terminal": "1"}})).unwrap();
    }
    let project = session.project().unwrap();
    let [first, second] = [0, 1].map(|index| project.wire_path(&project.wires()[index]));
    let lower = project.wires()[1].id();
    let middle = |path: &[Point]| Point { x_nm: (path[0].x_nm + path[path.len() - 1].x_nm) / 2, y_nm: path[0].y_nm };
    let (from, onto) = (middle(&second), middle(&first));
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let error = run(&mut session, crate::MOVE_WIRE_SEGMENT, json!({"wire": lower, "at": from, "to": onto})).unwrap_err();
    assert!(matches!(&error, CommandError::JoinsNets { .. }), "{error}");
    assert_eq!(error.details()["merges"].as_array().map(Vec::len), Some(1), "{}", error.details());
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);

    // A slide that stays clear of the other net still moves the leg.
    let clear = Point { x_nm: from.x_nm, y_nm: (from.y_nm + onto.y_nm) / 2 };
    run(&mut session, crate::MOVE_WIRE_SEGMENT, json!({"wire": lower, "at": from, "to": clear})).unwrap();
    assert_eq!(session.project().unwrap().connectivity().nets.len(), 2);
}

/// Two resistors joined by a straight wire along y = 0, from R1 pin 2 at x = 4 to R2 pin 1 at
/// x = 16, and a third resistor at (0, 20).
fn one_wired_net() -> (Session, Vec<String>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "One net"})).unwrap();
    for (x, y) in [(0, 0), (20, 0), (0, 20)] {
        run(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": x * GRID_NM, "y_nm": y * GRID_NM})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    run(&mut session, CONNECT_PINS, json!({"from": {"symbol": symbols[0], "terminal": "2"}, "to": {"symbol": symbols[1], "terminal": "1"}})).unwrap();
    (session, symbols)
}

/// The pins of symbol `id` that no wire or name connects.
fn bare(session: &Session, id: &str) -> Vec<String> {
    let project = session.project().unwrap();
    let nets = project.connectivity();
    let symbol = project.symbols().iter().find(|symbol| symbol.id() == id).unwrap();
    symbol.terminals().into_iter().filter(|pin| nets.net_index_for(*pin).is_none()).map(|pin| pin.number().to_string()).collect()
}

/// Sliding a leg, or moving the whole wire as a selection, onto an unconnected pin connects it, as
/// drawing the wire there does: the drawing and the netlist agree (#967). One Undo restores both.
#[test]
fn a_wire_moved_onto_an_unconnected_pin_connects_it() {
    for selection in [false, true] {
        let (mut session, symbols) = one_wired_net();
        run(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "rotation": 90, "x_nm": 10 * GRID_NM, "y_nm": -12 * GRID_NM})).unwrap();
        let project = session.project().unwrap();
        let (wire, above) = (project.wires()[0].id(), project.symbols().last().unwrap());
        let (id, pin) = (above.id(), above.pins().into_iter().max_by_key(|at| at.y_nm).unwrap());
        assert_eq!(bare(&session, &id).len(), 2);
        let before = session.snapshot().unwrap();
        if selection {
            run(&mut session, crate::MOVE_ITEMS, json!({"items": {"wires": [wire]}, "dx_nm": 0, "dy_nm": pin.y_nm})).unwrap();
        } else {
            run(&mut session, crate::MOVE_WIRE_SEGMENT, json!({"wire": wire, "at": at(10, 0), "to": pin})).unwrap();
        }
        assert_eq!(bare(&session, &id).len(), 1, "selection {selection}");
        let project = session.project().unwrap();
        assert_eq!(project.connectivity().nets.len(), 1);
        assert_eq!(project.connectivity().nets[0].len(), 3);
        assert_eq!(bare(&session, &symbols[0]), ["1"]);
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(session.project().unwrap().wires(), before.wires());
        assert_eq!(bare(&session, &id).len(), 2);
    }
}

/// Two selected wires of different nets that come to cross on one unconnected pin: the pin joins
/// one of them, and the nets stay apart.
#[test]
fn two_wires_moved_onto_one_unconnected_pin_keep_their_nets_apart() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Shared pin"})).unwrap();
    for (x, y, rotation) in [(0, 0, 0), (10, -12, 90), (10, 24, 90)] {
        let place = json!({"definition": "resistor", "rotation": rotation, "x_nm": x * GRID_NM, "y_nm": y * GRID_NM});
        run(&mut session, PLACE_SYMBOL, place).unwrap();
    }
    run(&mut session, DRAW_WIRE, json!({"from": at(4, 0), "to": at(20, 0), "bends": []})).unwrap();
    run(&mut session, DRAW_WIRE, json!({"from": at(10, -8), "to": at(10, 6), "bends": []})).unwrap();
    let project = session.project().unwrap();
    let ids: Vec<_> = project.symbols().iter().map(|symbol| symbol.id()).collect();
    let wires: Vec<_> = project.wires().iter().map(|wire| wire.id()).collect();
    assert_eq!(wires.len(), 2);
    assert_eq!(bare(&session, &ids[2]).len(), 2);
    run(&mut session, crate::MOVE_ITEMS, json!({"items": {"symbols": ids[..2], "wires": wires}, "dx_nm": 0, "dy_nm": 20 * GRID_NM})).unwrap();
    assert_eq!(bare(&session, &ids[2]).len(), 1);
    let project = session.project().unwrap();
    let nets = project.connectivity();
    let net = |symbol: usize| project.symbols()[symbol].terminals().into_iter().find_map(|pin| nets.net_index_for(pin));
    assert!(net(0).is_some() && net(1).is_some());
    assert_ne!(net(0), net(1));
}

/// A selected wire that a pin moved with it cuts in two still connects the unconnected pins that
/// its second piece comes to lie on.
#[test]
fn a_moved_wire_cut_by_a_moved_pin_connects_the_pins_on_both_pieces() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Cut wire"})).unwrap();
    for (x, y, rotation) in [(-4, 0, 0), (0, -2, 90), (10, 14, 90)] {
        let place = json!({"definition": "resistor", "rotation": rotation, "x_nm": x * GRID_NM, "y_nm": y * GRID_NM});
        run(&mut session, PLACE_SYMBOL, place).unwrap();
    }
    run(&mut session, DRAW_WIRE, json!({"from": at(0, 0), "to": at(20, 0), "bends": []})).unwrap();
    let project = session.project().unwrap();
    let ids: Vec<_> = project.symbols().iter().map(|symbol| symbol.id()).collect();
    let wire = project.wires()[0].id();
    run(&mut session, crate::MOVE_ITEMS, json!({"items": {"symbols": [ids[1]], "wires": [wire]}, "dx_nm": 0, "dy_nm": 10 * GRID_NM})).unwrap();
    assert_eq!(bare(&session, &ids[1]).len(), 1);
    assert_eq!(bare(&session, &ids[2]).len(), 1);
    assert_eq!(session.project().unwrap().connectivity().nets.len(), 1);
}

/// Moving a selected wire with `connect_pins: false` leaves the pin it crosses apart, and so does
/// a later slide of another leg, which brings the wire onto no new pin.
#[test]
fn a_moved_wire_can_be_kept_off_the_pins_it_crosses() {
    let (mut session, _) = one_wired_net();
    run(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "rotation": 90, "x_nm": 10 * GRID_NM, "y_nm": -12 * GRID_NM})).unwrap();
    let project = session.project().unwrap();
    let (wire, above) = (project.wires()[0].id(), project.symbols().last().unwrap());
    let (id, pin) = (above.id(), above.pins().into_iter().max_by_key(|at| at.y_nm).unwrap());
    run(&mut session, crate::MOVE_ITEMS, json!({"items": {"wires": [wire]}, "dx_nm": 0, "dy_nm": pin.y_nm, "connect_pins": false})).unwrap();
    assert_eq!(bare(&session, &id).len(), 2);
    run(&mut session, crate::MOVE_WIRE_SEGMENT, json!({"wire": wire, "at": at(4, -4), "to": at(6, -4)})).unwrap();
    assert_eq!(bare(&session, &id).len(), 2);
}

/// Sliding a leg onto a pin of another net is refused and changes nothing (#967).
#[test]
fn a_slide_onto_another_nets_pin_is_refused() {
    let (mut session, symbols) = one_wired_net();
    let second = json!({"from": {"symbol": symbols[2], "terminal": "2"}, "to": at(4, 26), "bends": []});
    run(&mut session, DRAW_WIRE, second).unwrap();
    let project = session.project().unwrap();
    let pin = project.symbols()[2].pins().into_iter().max_by_key(|at| at.x_nm).unwrap();
    let wire = project.wires()[0].id();
    let snapshot = session.snapshot().unwrap();
    // The second wire runs on downwards from the pin, so the slid leg meets only the pin.
    let error = run(&mut session, crate::MOVE_WIRE_SEGMENT, json!({"wire": wire, "at": at(10, 0), "to": {"x_nm": 10 * GRID_NM, "y_nm": pin.y_nm}}))
        .unwrap_err();
    assert!(matches!(&error, CommandError::JoinsNets { .. }), "{error}");
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
}

/// Asking to connect a free end that has nothing to connect to does not license the slide: the
/// leg that lands on another net's wire is still refused (#1959).
#[test]
fn a_connect_request_does_not_license_an_unrelated_join() {
    let (mut session, symbols) = one_wired_net();
    run(&mut session, DRAW_WIRE, json!({"from": {"symbol": symbols[2], "terminal": "2"}, "to": at(16, 20), "bends": []})).unwrap();
    let project = session.project().unwrap();
    let wire = project.wires().last().unwrap();
    let free = wire.endpoints().into_iter().find_map(|end| match end {
        WireEndpoint::Junction(id) => Some(format!("junction-{id}")),
        _ => None,
    });
    let (id, free) = (wire.id(), free.unwrap());
    let snapshot = session.snapshot().unwrap();
    let params = json!({"wire": id, "at": at(10, 20), "to": at(10, 0), "connect_ends": [free]});
    let error = run(&mut session, crate::MOVE_WIRE_SEGMENT, params).unwrap_err();
    assert!(matches!(&error, CommandError::JoinsNets { .. }), "{error}");
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
}

/// A net with no pins on the sheet, here a dangling wire carrying the label SIG, is still a
/// net: sliding a pin-connected leg onto it is refused (#1959).
#[test]
fn sliding_onto_a_labelled_wire_without_pins_is_refused() {
    let (mut session, _) = one_wired_net();
    run(&mut session, DRAW_WIRE, json!({"from": at(6, 10), "to": at(14, 10), "bends": []})).unwrap();
    run(&mut session, crate::net_labels::ADD, json!({"name": "SIG", "style": "local", "x_nm": 8 * GRID_NM, "y_nm": 10 * GRID_NM})).unwrap();
    let lower = session.project().unwrap().wires()[0].id();
    let snapshot = session.snapshot().unwrap();
    let error = run(&mut session, crate::MOVE_WIRE_SEGMENT, json!({"wire": lower, "at": at(10, 0), "to": at(10, 10)})).unwrap_err();
    assert!(matches!(&error, CommandError::JoinsNets { .. }), "{error}");
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
}

/// Free ends asked to connect may land on other nets' pins: dragging a loose wire so that its
/// requested ends reach R1's pin 2, wired to R2, and R3's wired pin 2 joins those nets as asked,
/// instead of being refused because the same drag without the requests would touch both pins
/// anyway (#1959).
#[test]
fn requested_ends_may_land_on_other_nets_pins() {
    let (mut session, symbols) = one_wired_net();
    // R3's pin 2 gets a wire of its own, so it is a net before the drag.
    run(&mut session, DRAW_WIRE, json!({"from": {"symbol": symbols[2], "terminal": "2"}, "to": at(12, 20), "bends": []})).unwrap();
    run(&mut session, DRAW_WIRE, json!({"from": at(40, 0), "to": at(40, 20), "bends": []})).unwrap();
    let project = session.project().unwrap();
    let wire = project.wires().last().unwrap();
    let ends: Vec<_> = wire
        .endpoints()
        .into_iter()
        .filter_map(|end| match end {
            WireEndpoint::Junction(id) => Some(format!("junction-{id}")),
            _ => None,
        })
        .collect();
    assert_eq!(ends.len(), 2);
    let params = json!({"wire": wire.id(), "at": at(40, 10), "to": at(4, 10), "connect_ends": ends});
    run(&mut session, crate::MOVE_WIRE_SEGMENT, params).unwrap();
    let project = session.project().unwrap();
    let graph = project.connectivity();
    let [r1, r3] = [0, 2].map(|index| graph.net_index_for(project.symbols()[index].terminals()[1]));
    assert!(r1.is_some() && r1 == r3, "R1 pin 2 and R3 pin 2 share a net");
}

/// Requested ends do not license a join the drag itself makes: when the loose wire also comes to
/// overlap R4's wire on its way to R1's and R3's pins, the requested contacts would join R4 to
/// them as well, so the drag is refused and the project is unchanged (#1959).
#[test]
fn requested_ends_do_not_carry_an_overlap_join() {
    let (mut session, symbols) = one_wired_net();
    run(&mut session, DRAW_WIRE, json!({"from": {"symbol": symbols[2], "terminal": "2"}, "to": at(12, 20), "bends": []})).unwrap();
    run(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": 0, "y_nm": 10 * GRID_NM})).unwrap();
    let r4 = session.project().unwrap().symbols().last().unwrap().id();
    run(&mut session, DRAW_WIRE, json!({"from": {"symbol": r4, "terminal": "2"}, "to": at(4, 15), "bends": []})).unwrap();
    run(&mut session, DRAW_WIRE, json!({"from": at(40, 0), "to": at(40, 20), "bends": []})).unwrap();
    let project = session.project().unwrap();
    let wire = project.wires().last().unwrap();
    let ends: Vec<_> = wire
        .endpoints()
        .into_iter()
        .filter_map(|end| match end {
            WireEndpoint::Junction(id) => Some(format!("junction-{id}")),
            _ => None,
        })
        .collect();
    assert_eq!(ends.len(), 2);
    let snapshot = session.snapshot().unwrap();
    let params = json!({"wire": wire.id(), "at": at(40, 10), "to": at(4, 10), "connect_ends": ends});
    let error = run(&mut session, crate::MOVE_WIRE_SEGMENT, params).unwrap_err();
    assert!(matches!(&error, CommandError::JoinsNets { .. }), "{error}");
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
}

/// Sliding R1–R2's leg onto a second label of R3's net SIG joins the two nets through that
/// label, although every wire keeps its ends. The check must see the moved route on the label,
/// not a graph kept from before the move, so the slide is refused (#1959).
#[test]
fn sliding_a_leg_onto_a_label_is_refused_with_a_warm_graph() {
    let (mut session, symbols) = one_wired_net();
    run(&mut session, DRAW_WIRE, json!({"from": {"symbol": symbols[2], "terminal": "2"}, "to": at(12, 20), "bends": []})).unwrap();
    for (x, y) in [(8, 20), (10, 10)] {
        run(&mut session, crate::net_labels::ADD, json!({"name": "SIG", "style": "local", "x_nm": x * GRID_NM, "y_nm": y * GRID_NM})).unwrap();
    }
    // Build the graph before the slide, as a live session already has.
    assert!(!session.project().unwrap().connectivity().nets.is_empty());
    let leg = session.project().unwrap().wires()[0].id();
    let snapshot = session.snapshot().unwrap();
    let error = run(&mut session, crate::MOVE_WIRE_SEGMENT, json!({"wire": leg, "at": at(10, 0), "to": at(10, 10)})).unwrap_err();
    assert!(matches!(&error, CommandError::JoinsNets { .. }), "{error}");
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
}

/// A requested end may land on a power pin: dragging a loose wire so that its requested ends
/// reach R1's pin 2 and a GND marker's pin joins R1–R2 to GND as asked, although the marker
/// names the route there even without the request (#1959).
#[test]
fn requested_ends_may_land_on_a_power_pin() {
    let (mut session, _) = one_wired_net();
    let gnd = session.libraries().latest_symbol("power", "gnd").unwrap();
    let place = |session: &mut Session, at: Point| {
        let digest = crate::library::sources::symbol_digest(&gnd).unwrap();
        let params = json!({"library":"power","definition":"gnd","definition_revision":gnd.revision(),"definition_digest":digest,"x_nm":at.x_nm,"y_nm":at.y_nm});
        run(session, PLACE_SYMBOL, params).unwrap();
        session.project().unwrap().symbols().last().unwrap().pins()[0]
    };
    // Where the marker's pin sits relative to where it is placed.
    let probe = grid(60, 60);
    let pin = place(&mut session, probe);
    session.apply("edit.undo", &Value::Null).unwrap();
    let (dx, dy) = (pin.x_nm - probe.x_nm, pin.y_nm - probe.y_nm);
    let target = grid(4, 30);
    let pin = place(&mut session, Point { x_nm: target.x_nm - dx, y_nm: target.y_nm - dy });
    assert_eq!(pin, target);
    run(&mut session, DRAW_WIRE, json!({"from": at(40, 0), "to": at(40, 30), "bends": []})).unwrap();
    let project = session.project().unwrap();
    let wire = project.wires().last().unwrap();
    let ends: Vec<_> = wire
        .endpoints()
        .into_iter()
        .filter_map(|end| match end {
            WireEndpoint::Junction(id) => Some(format!("junction-{id}")),
            _ => None,
        })
        .collect();
    let params = json!({"wire": wire.id(), "at": at(40, 10), "to": at(4, 10), "connect_ends": ends});
    run(&mut session, crate::MOVE_WIRE_SEGMENT, params).unwrap();
    let project = session.project().unwrap();
    let graph = project.connectivity();
    let r1 = graph.net_index_for(project.symbols()[0].terminals()[1]);
    let marker = graph.net_index_for(project.symbols().last().unwrap().terminals()[0]);
    assert!(r1.is_some() && r1 == marker, "R1 pin 2 joins GND");
}
