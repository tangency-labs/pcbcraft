use super::*;
use crate::schematic::GRID_NM;

/// Start an empty one-sheet session.
fn empty() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Joins"})).unwrap();
    session
}

/// A point on the schematic grid, as a command value.
fn point(x: i64, y: i64) -> Value {
    json!({"x_nm":x * GRID_NM,"y_nm":y * GRID_NM})
}

/// Draw one route without inspection and return the reply's `wire_changes`.
fn draw(session: &mut Session, from: Value, to: Value) -> Value {
    let reply =
        session.execute_without_inspection(DRAW_WIRE, &json!({"from":from,"to":to,"bends":[],"expected_revision":session.revision()})).unwrap();
    assert_eq!(reply["revision"], json!(session.revision()));
    reply["wire_changes"].clone()
}

/// Whether a reported route passes through `at`, as a client would check it.
fn route_contains(route: &Value, at: &Value) -> bool {
    let points: Vec<Point> = serde_json::from_value(route.clone()).unwrap();
    let at: Point = serde_json::from_value(at.clone()).unwrap();
    points.windows(2).any(|leg| on_leg(at, leg[0], leg[1]))
}

/// A client joins pins to one bus wire one after another, keeping track of the bus pieces from
/// the replies alone: each join names the split wire, its replacement IDs and their routes.
#[test]
fn chained_t_joins_use_only_the_returned_ids() {
    let mut session = empty();
    let first = draw(&mut session, point(0, 0), point(40, 0));
    assert_eq!(first["split"], json!([]));
    let created = first["created"].as_array().unwrap();
    assert_eq!(created.len(), 1);
    let mut bus: Vec<Value> = created.clone();
    for x in [10, 20, 30, 5, 35] {
        let at = point(x, 0);
        let piece = bus.iter().find(|piece| route_contains(&piece["route"], &at)).expect("a returned bus piece covers the join point").clone();
        let changes = draw(&mut session, json!({"wire":piece["wire"],"at":at}), point(x, 6));
        let split = changes["split"].as_array().unwrap();
        assert_eq!(split.len(), 1, "{changes}");
        assert_eq!(split[0]["wire"], piece["wire"]);
        let into = split[0]["into"].as_array().unwrap();
        assert_eq!(into.len(), 2);
        assert!(into.iter().any(|replacement| replacement["wire"] == piece["wire"]), "the first piece keeps its ID");
        assert_eq!(changes["created"].as_array().unwrap().len(), 1, "the drawn branch is created");
        assert_eq!(changes["removed"], json!([]));
        bus.retain(|old| old["wire"] != piece["wire"]);
        bus.extend(into.iter().cloned());
    }
    let project = session.snapshot().unwrap();
    // Six bus pieces and five branches, all reported without one inspection.
    assert_eq!(bus.len(), 6);
    assert_eq!(project.wires().len(), 11);
    for piece in &bus {
        let wire = project.wires().iter().find(|wire| wire.id() == piece["wire"]).unwrap();
        assert_eq!(json!(project.wire_path(wire)), piece["route"]);
    }
}

/// With inspection the reply is the project inspection plus `wire_changes`; a refused draw
/// changes nothing and leaves the revision alone.
#[test]
fn inspected_reply_adds_wire_changes_and_refusals_change_nothing() {
    let mut session = empty();
    let reply = session.execute(DRAW_WIRE, &json!({"from":point(0, 0),"to":point(8, 0),"bends":[],"expected_revision":session.revision()})).unwrap();
    assert_eq!(reply["revision"], json!(session.revision()));
    assert_eq!(reply["wire_changes"]["created"].as_array().unwrap().len(), 1);
    let revision = session.revision();
    let refused = session.execute_without_inspection(
        DRAW_WIRE,
        &json!({"from":{"wire":"wire-999","at":point(4, 0)},"to":point(4, 4),"bends":[],"expected_revision":revision}),
    );
    assert!(refused.is_err());
    assert_eq!(session.revision(), revision);
}

/// A grid point as a model point.
fn grid(x: i64, y: i64) -> Point {
    Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }
}

/// A route that leaves a line and comes back does not cover the gap, even when every corner
/// and leg midpoint of a straight piece lies on it.
#[test]
fn a_piece_must_lie_wholly_on_the_old_route() {
    let route = [grid(0, 0), grid(2, 0), grid(2, 1), grid(4, 1), grid(4, 0), grid(10, 0)];
    assert!(!lies_on(&[grid(1, 0), grid(9, 0)], &route));
    assert!(lies_on(&[grid(4, 0), grid(9, 0)], &route));
    assert!(lies_on(&[grid(1, 0), grid(2, 0), grid(2, 1), grid(3, 1)], &route));
    assert!(!lies_on(&[grid(1, 0)], &route));
    assert!(!lies_on(&[grid(1, 0), grid(9, 0)], &[]));
}

/// Every wire that is new or differs from before appears in the reply with its current route.
fn assert_reply_covers_every_change(before: &Project, after: &Project, changes: &Value) {
    let reported: Vec<&Value> = changes["created"]
        .as_array()
        .unwrap()
        .iter()
        .chain(changes["changed"].as_array().unwrap())
        .chain(changes["split"].as_array().unwrap().iter().flat_map(|split| split["into"].as_array().unwrap()))
        .collect();
    for wire in after.wires().iter() {
        let route = json!(after.wire_path(wire));
        let unchanged = before
            .wires()
            .iter()
            .find(|old| old.ordinal() == wire.ordinal())
            .is_some_and(|old| old.endpoints() == wire.endpoints() && json!(before.wire_path(old)) == route);
        if !unchanged {
            assert!(reported.iter().any(|piece| piece["wire"] == wire.id() && piece["route"] == route), "{} missing from {changes}", wire.id());
        }
    }
}

/// A branch drawn on a wire that healing then extends reports the kept wire with its current
/// route, not only the new piece.
#[test]
fn a_kept_wire_extended_by_healing_is_reported_with_its_route() {
    let mut session = empty();
    draw(&mut session, point(0, 0), point(20, 0));
    let start = session.snapshot().unwrap().wires()[0].endpoints()[0].inspect();
    session
        .execute_without_inspection(
            DRAW_WIRE,
            &json!({"from":point(-10, 0),"to":start,"bends":[],"auto_heal":false,"expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    let bus = before.wires().iter().find(|wire| before.wire_path(wire).contains(&grid(20, 0))).unwrap().id();
    let changes = draw(&mut session, json!({"wire":bus,"at":point(10, 0)}), point(10, 6));
    let after = session.snapshot().unwrap();
    let kept = after.wires().iter().find(|wire| wire.id() == bus).unwrap();
    assert!(after.wire_path(kept).contains(&grid(-10, 0)), "healing extended the kept wire past its old route");
    assert_reply_covers_every_change(&before, &after, &changes);
}
