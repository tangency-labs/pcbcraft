//! Turning or moving a part leads its wire around the part's own unconnected pin.

use crate::{
    CONNECT_PINS, CommandError, MIRROR_SYMBOL, MOVE_ITEMS, MOVE_SYMBOL, PLACE_SYMBOL, ROTATE_ITEMS, Session,
    schematic::{GRID_NM, Point},
    wire::path_contains_point,
};
use serde_json::{Value, json};

/// Run a command at the current revision.
fn run(session: &mut Session, command: &str, mut params: Value) -> Result<u64, CommandError> {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params)
}

/// R1 at the origin and R2 at x = 20, both level, with a wire from R1 pin 2 (x = 4) to R2 pin 1
/// (x = 16); and R1's ID.
fn joined() -> (Session, String) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Turned part"})).unwrap();
    for x in [0, 20] {
        run(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": x * GRID_NM, "y_nm": 0})).unwrap();
    }
    let ids: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    run(&mut session, CONNECT_PINS, json!({"from": {"symbol": ids[0], "terminal": "2"}, "to": {"symbol": ids[1], "terminal": "1"}})).unwrap();
    (session, ids[0].clone())
}

/// Every wire's drawn route.
fn routes(session: &Session) -> Vec<Vec<Point>> {
    let project = session.project().unwrap();
    project.wires().iter().map(|wire| project.wire_path(wire)).collect()
}

/// Assert that the drawing and the netlist agree: no wire lies on a pin that has no net, and the
/// two parts still share one net of two pins.
fn check(session: &Session) {
    let project = session.project().unwrap();
    let nets = project.connectivity();
    for symbol in project.symbols() {
        for (pin, at) in symbol.terminals().into_iter().zip(symbol.pins()) {
            let on_wire = routes(session).iter().any(|route| path_contains_point(route, at));
            assert_eq!(on_wire, nets.net_index_for(pin).is_some(), "{} pin {}: {:?}", symbol.id(), pin.number(), routes(session));
        }
    }
    assert_eq!(nets.nets.iter().map(Vec::len).collect::<Vec<_>>(), [2]);
}

/// Turning or mirroring R1 half round puts its free pin between its wire and R2. The wire goes
/// around the part, alone or in a selection, with and without healing, and a second half turn
/// brings the straight wire back. Undo restores the first route.
#[test]
fn a_half_turn_leads_the_wire_around_the_part() {
    for auto_heal in [true, false] {
        let (mut session, id) = joined();
        let straight = routes(&session);
        for rotation in [180, 0] {
            run(&mut session, MOVE_SYMBOL, json!({"symbol": id, "x_nm": 0, "y_nm": 0, "rotation": rotation, "auto_heal": auto_heal})).unwrap();
            check(&session);
        }
        assert_eq!(routes(&session), straight, "auto_heal {auto_heal}");
        session.apply("edit.undo", &Value::Null).unwrap();
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(routes(&session), straight);
    }
    let (mut session, id) = joined();
    let straight = routes(&session);
    for _ in 0..2 {
        run(&mut session, MIRROR_SYMBOL, json!({"symbol": id, "axis": "horizontal"})).unwrap();
        check(&session);
    }
    assert_eq!(routes(&session), straight);
    for _ in 0..4 {
        run(&mut session, ROTATE_ITEMS, json!({"items": {"symbols": [id]}})).unwrap();
        check(&session);
    }
}

/// A label on the wire stays on it: only the stretch beside the part steps aside.
#[test]
fn the_rest_of_the_route_keeps_its_label() {
    let (mut session, id) = joined();
    run(&mut session, crate::net_labels::ADD, json!({"name": "SIG", "style": "local", "x_nm": 10 * GRID_NM, "y_nm": 0})).unwrap();
    run(&mut session, MOVE_SYMBOL, json!({"symbol": id, "x_nm": 0, "y_nm": 0, "rotation": 180})).unwrap();
    check(&session);
    let label = Point { x_nm: 10 * GRID_NM, y_nm: 0 };
    assert!(routes(&session).iter().any(|route| path_contains_point(route, label)), "{:?}", routes(&session));
}

/// Dragging R1, alone or as a selection, past R2 pulls the wire back over R1's free pin; it goes
/// around there too, at every step of the drag.
#[test]
fn a_dragged_part_keeps_its_wire_off_its_free_pin() {
    for selection in [false, true] {
        for x in [26, 30, 40] {
            let (mut session, id) = joined();
            let edit = json!({"symbol": id, "x_nm": x * GRID_NM, "y_nm": 12 * GRID_NM});
            let group = json!({"items": {"symbols": [id]}, "dx_nm": x * GRID_NM, "dy_nm": 12 * GRID_NM});
            if selection { run(&mut session, MOVE_ITEMS, group) } else { run(&mut session, MOVE_SYMBOL, edit) }.unwrap();
            check(&session);
        }
    }
}

/// Two parts dragged past their wires' free ends together: each wire goes around its own part, and
/// the second one also keeps clear of the first one's detour, so the two nets stay apart.
#[test]
fn two_wires_led_aside_in_one_move_stay_on_their_own_nets() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Two parts"})).unwrap();
    for (x, y) in [(0, 0), (0, 4), (30, -2)] {
        run(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": x * GRID_NM, "y_nm": y * GRID_NM})).unwrap();
    }
    let ids: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    for (id, y) in [(&ids[0], 0), (&ids[1], 4)] {
        let to = json!({"x_nm": 16 * GRID_NM, "y_nm": y * GRID_NM});
        run(&mut session, crate::DRAW_WIRE, json!({"from": {"symbol": id, "terminal": "2"}, "to": to, "bends": []})).unwrap();
    }
    for auto_heal in [true, false] {
        let group = json!({"items": {"symbols": ids[..2]}, "dx_nm": 30 * GRID_NM, "dy_nm": 0, "auto_heal": auto_heal});
        run(&mut session, MOVE_ITEMS, group).unwrap();
        let project = session.project().unwrap();
        let nets = project.connectivity();
        let net = |symbol: usize| nets.net_index_for(project.symbols()[symbol].terminals()[1]);
        assert!(net(0).is_some() && net(1).is_some());
        assert_ne!(net(0), net(1), "auto_heal {auto_heal}: {:?}", routes(&session));
        session.apply("edit.undo", &Value::Null).unwrap();
    }
}
