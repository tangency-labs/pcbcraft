use std::sync::Arc;

use serde_json::{Value, json};

use super::*;
use crate::{CONNECT_PINS, DRAW_WIRE, PLACE_SYMBOL, selection::Selection};

/// A model point on the schematic grid.
fn p(x: i64, y: i64) -> Point {
    Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }
}

/// Run a command at the current revision and return its reply.
fn run(s: &mut Session, id: &str, mut params: Value) -> Result<Value, CommandError> {
    params["expected_revision"] = json!(s.revision());
    s.execute(id, &params)
}

/// Place a symbol and return its terminals with their positions, in pin order.
fn place(s: &mut Session, definition: &str, at: Point, rotation: i64) -> Vec<(Terminal, Point)> {
    run(s, PLACE_SYMBOL, json!({"definition":definition,"x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":rotation})).unwrap();
    let symbol = s.project().unwrap().symbols().last().unwrap();
    symbol.terminals().into_iter().zip(symbol.pins()).collect()
}

/// The pin of `pins` nearest `toward`.
fn nearest(pins: &[(Terminal, Point)], toward: Point) -> (Terminal, Point) {
    *pins.iter().min_by_key(|(_, at)| (at.x_nm - toward.x_nm).abs() + (at.y_nm - toward.y_nm).abs()).unwrap()
}

/// The issue's sheet: two horizontal resistors side by side with an upright capacitor between
/// them on the line joining their facing pins. Returns the session and those two pins.
fn resistors_around_capacitor() -> (Session, [(Terminal, Point); 2]) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"route"})).unwrap();
    let left = place(&mut s, "resistor", p(0, 0), 0);
    let right = place(&mut s, "resistor", p(20, 0), 0);
    place(&mut s, "capacitor", p(10, 0), 90);
    let pins = [nearest(&left, p(10, 0)), nearest(&right, p(10, 0))];
    assert_eq!(pins[0].1.y_nm, pins[1].1.y_nm, "the facing pins share a row");
    (s, pins)
}

/// The saved sheet documents of the session's current project.
fn documents(s: &Session) -> crate::persistence::Documents {
    documents_of(&s.snapshot().unwrap())
}

/// The saved sheet documents of `project`, for comparing states that Undo rebuilds as a new
/// snapshot. `project.json` is left out because its ID high-water mark stays raised after Undo,
/// so IDs are never reused.
fn documents_of(project: &Arc<crate::Project>) -> crate::persistence::Documents {
    let mut documents = crate::persistence::encode_documents(project.clone()).unwrap();
    documents.retain(|path, _| path.starts_with("sheets/"));
    assert!(!documents.is_empty(), "the project has a sheet document");
    documents
}

/// The bodies and foreign pins the wire with `id` passes through or along.
fn obstructions(s: &Session, id: &str) -> Vec<crate::wire::cleanup::Obstruction> {
    let items = Selection::parse(&json!({"symbols":[],"wires":[id]})).unwrap();
    s.project().unwrap().wire_obstructions(&items).unwrap()
}

/// `schematic.connect_pins` runs straight through the capacitor between the resistors, while
/// `schematic.route_wire` goes around its body and pins, ends on both requested pins and joins
/// them in one undo step. The dry run reports the same route without editing anything.
#[test]
fn a_routed_wire_goes_around_a_symbol_body_that_connect_pins_crosses() {
    let (mut s, [(from, a), (to, b)]) = resistors_around_capacitor();
    let request = json!({"from":from.inspect(),"to":to.inspect()});

    let before = s.snapshot().unwrap();
    run(&mut s, CONNECT_PINS, request.clone()).unwrap();
    let crossing = s.project().unwrap().wires().last().unwrap().id();
    assert!(!obstructions(&s, &crossing).is_empty(), "the derived route crosses the capacitor");
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(documents(&s), documents_of(&before), "undo restores the sheet");
    // Undo advances the revision and keeps the ID watermark, so measure the dry run from here.
    let (before, revision) = (s.snapshot().unwrap(), s.revision());

    let mut dry = request.clone();
    dry["dry_run"] = json!(true);
    let preview = run(&mut s, ROUTE_WIRE, dry).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(preview["dry_run"], json!(true));
    assert!(preview.get("wire").is_none());

    let applied = run(&mut s, ROUTE_WIRE, request).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(applied["route"], preview["route"]);
    let route = &applied["route"];
    let path: Vec<Point> = serde_json::from_value(route["path"].clone()).unwrap();
    assert_eq!((path[0], path[path.len() - 1]), (a, b));
    assert!(route["bends"].as_u64().unwrap() >= 2, "{route}");
    assert_eq!(route["crossings"], json!([]));
    assert_eq!(route["already_connected"], json!(false));
    assert_eq!(route["joins_named_nets"], json!(false));

    let id = applied["wire"].as_str().unwrap().to_owned();
    let project = s.project().unwrap();
    let wire = project.wires().iter().find(|wire| wire.id() == id).unwrap();
    assert_eq!(project.wire_path(wire), path);
    assert!(obstructions(&s, &id).is_empty());
    let net = project.connectivity().net_for(from).unwrap().to_vec();
    assert!(net.contains(&to));
    assert_eq!(net.len(), 2, "only the two requested pins join");

    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(documents(&s), documents_of(&before), "undo restores the sheet");
}

/// A long free wire between the resistors cannot be avoided within the search window, so the
/// route crosses it at right angles. The crossing is reported with the crossed wire and stays
/// unconnected: no junction is added and the crossed wire joins no pin.
#[test]
fn an_unavoidable_crossing_is_reported_and_stays_unconnected() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"route"})).unwrap();
    let left = place(&mut s, "resistor", p(0, 0), 0);
    let right = place(&mut s, "resistor", p(20, 0), 0);
    let [(from, a), (to, b)] = [nearest(&left, p(10, 0)), nearest(&right, p(10, 0))];
    run(&mut s, DRAW_WIRE, json!({"from":p(10, -60),"to":p(10, 60),"bends":[],"auto_heal":false})).unwrap();
    let fence = s.project().unwrap().wires().last().unwrap().id();
    let junctions: Vec<_> = s.project().unwrap().junctions().collect();

    let reply = run(&mut s, ROUTE_WIRE, json!({"from":from.inspect(),"to":to.inspect()})).unwrap();
    let route = &reply["route"];
    assert_eq!(route["path"], json!([a, b]));
    assert_eq!(route["bends"], json!(0));
    assert_eq!(route["length_nm"], json!(b.x_nm - a.x_nm));
    let crossings = route["crossings"].as_array().unwrap();
    assert_eq!(crossings.len(), 1, "{route}");
    assert_eq!(crossings[0]["wire"], json!(fence));
    assert_eq!(crossings[0]["at"], json!(Point { x_nm: 10 * GRID_NM, y_nm: a.y_nm }));

    let project = s.project().unwrap();
    assert_eq!(project.junctions().collect::<Vec<_>>(), junctions);
    assert_eq!(project.connectivity().net_for(from).unwrap().len(), 2);
    let fenced = project.wires().iter().find(|wire| wire.id() == fence).unwrap();
    assert!(fenced.terminals().is_empty());
}

/// A pin whose every neighboring grid point is another wire's end has no clear route. The
/// request is refused before any edit, with or without `dry_run`.
#[test]
fn a_pin_hemmed_in_by_wire_ends_is_refused_without_editing() {
    let (mut s, [(from, _), (to, b)]) = resistors_around_capacitor();
    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        let near = Point { x_nm: b.x_nm + dx * GRID_NM, y_nm: b.y_nm + dy * GRID_NM };
        let far = Point { x_nm: b.x_nm + 2 * dx * GRID_NM, y_nm: b.y_nm + 2 * dy * GRID_NM };
        run(&mut s, DRAW_WIRE, json!({"from":near,"to":far,"bends":[],"auto_heal":false})).unwrap();
    }
    let before = s.snapshot().unwrap();
    for dry_run in [true, false] {
        let refused = run(&mut s, ROUTE_WIRE, json!({"from":from.inspect(),"to":to.inspect(),"dry_run":dry_run})).unwrap_err();
        assert!(matches!(refused, CommandError::Unavailable(_)), "{refused:?}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
}

/// Two wire ends at one point, joined by a wire that draws nothing, are still contacts: the
/// route goes around them instead of joining their net unreported.
#[test]
fn a_route_avoids_a_wire_whose_ends_coincide() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"route"})).unwrap();
    let left = place(&mut s, "resistor", p(0, 0), 0);
    let right = place(&mut s, "resistor", p(20, 0), 0);
    let [(from, a), (to, b)] = [nearest(&left, p(10, 0)), nearest(&right, p(10, 0))];
    let spot = Point { x_nm: 10 * GRID_NM, y_nm: a.y_nm };
    let end = Point { x_nm: spot.x_nm, y_nm: spot.y_nm + 2 * GRID_NM };
    run(&mut s, DRAW_WIRE, json!({"from":spot,"to":end,"bends":[],"auto_heal":false})).unwrap();
    let mut project = (*s.snapshot().unwrap()).clone();
    let sheet = project.sheet_mut();
    for at in Arc::make_mut(&mut sheet.junctions).values_mut() {
        *at = spot;
    }
    Arc::make_mut(&mut sheet.wires)[0].bends = None;
    assert_eq!(project.wire_path(&project.wires()[0]), [spot]);

    let path = project.route_pins([from, to]).unwrap();
    assert_eq!((path[0], path[path.len() - 1]), (a, b));
    assert!(!path_contains_point(&path, spot), "{path:?}");
}

/// Beside the sheet edge the shorter way around a capacitor would bend where no bend can be
/// stored; the longer way on the other side is used.
#[test]
fn a_route_by_the_sheet_edge_bends_only_where_bends_are_valid() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"route"})).unwrap();
    let row = crate::schematic::MAX_CENTER_NM / GRID_NM;
    let left = place(&mut s, "resistor", p(0, row), 0);
    let right = place(&mut s, "resistor", p(20, row), 0);
    let capacitor = place(&mut s, "capacitor", p(10, row - 1), 90);
    let [(from, a), (to, b)] = [nearest(&left, p(10, row)), nearest(&right, p(10, row))];
    assert!(capacitor.iter().any(|(_, at)| at.y_nm > a.y_nm) && capacitor.iter().any(|(_, at)| at.y_nm < a.y_nm));

    let reply = run(&mut s, ROUTE_WIRE, json!({"from":from.inspect(),"to":to.inspect()})).unwrap();
    let path: Vec<Point> = serde_json::from_value(reply["route"]["path"].clone()).unwrap();
    assert_eq!((path[0], path[path.len() - 1]), (a, b));
    assert!(path.len() > 2 && path.iter().all(|at| at.y_nm <= a.y_nm), "{path:?}");
}

/// Pins may lie further out than a bend may: two of them are joined by a straight wire.
/// These resistors draw their leads as pins, so the body outline stops short of the pin ends.
#[test]
fn pins_beyond_the_bounds_of_bends_can_be_routed() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"route"})).unwrap();
    let row = crate::schematic::MAX_CENTER_NM / GRID_NM;
    let left = place(&mut s, "resistor-iec", p(0, row), 90);
    let right = place(&mut s, "resistor-iec", p(20, row), 90);
    let [(from, a), (to, b)] = [nearest(&left, p(0, row + 20)), nearest(&right, p(20, row + 20))];
    assert!(a.y_nm == b.y_nm && !valid_point(&a));
    let reply = run(&mut s, ROUTE_WIRE, json!({"from":from.inspect(),"to":to.inspect()})).unwrap();
    assert_eq!(reply["route"]["path"], json!([a, b]));
}

/// The request checks are those of `schematic.connect_pins`: one terminal twice, an unknown
/// terminal and a pair already joined by a wire are refused as invalid parameters.
#[test]
fn invalid_pin_pairs_are_refused_like_connect_pins() {
    let (mut s, [(from, _), (to, _)]) = resistors_around_capacitor();
    for (first, second) in [(from.inspect(), from.inspect()), (from.inspect(), json!({"symbol":"symbol-999","terminal":"1"}))] {
        let refused = run(&mut s, ROUTE_WIRE, json!({"from":first,"to":second})).unwrap_err();
        assert!(matches!(refused, CommandError::InvalidParams(_)), "{refused:?}");
    }
    run(&mut s, ROUTE_WIRE, json!({"from":to.inspect(),"to":from.inspect()})).unwrap();
    let again = run(&mut s, ROUTE_WIRE, json!({"from":from.inspect(),"to":to.inspect()})).unwrap_err();
    assert!(matches!(again, CommandError::InvalidParams(_)), "{again:?}");
}

/// Collinear runs collapse to their corners and both ends are kept.
#[test]
fn corners_keep_only_turns() {
    let steps = [p(0, 0), p(1, 0), p(2, 0), p(2, 1), p(2, 2), p(3, 2)];
    assert_eq!(corners(steps.into_iter()), [p(0, 0), p(2, 0), p(2, 2), p(3, 2)]);
    assert_eq!(corners([p(0, 0), p(0, 5)].into_iter()), [p(0, 0), p(0, 5)]);
}

/// Only right-angle crossings inside both legs count: shared ends, a corner on a leg and a
/// collinear overlap are contacts.
#[test]
fn crossing_points_ignore_contacts() {
    assert_eq!(crossing_points(&[p(0, 0), p(4, 0)], &[p(2, -2), p(2, 2)]), [p(2, 0)]);
    assert!(crossing_points(&[p(0, 0), p(4, 0)], &[p(4, -2), p(4, 2)]).is_empty());
    assert!(crossing_points(&[p(0, 0), p(4, 0)], &[p(2, 0), p(2, 2)]).is_empty());
    assert!(crossing_points(&[p(0, 0), p(4, 0)], &[p(1, 0), p(6, 0)]).is_empty());
}

/// Edge spans cover every edge that meets the open range, plus at most one on each side.
#[test]
fn edge_spans_cover_the_range() {
    let lines = [0, 10, 20, 30, 40];
    assert_eq!(edge_span(&lines, 15, 25), 1..3);
    assert_eq!(edge_span(&lines, 10, 20), 0..3);
    assert_eq!(edge_span(&lines, -50, -40), 0..0);
    assert_eq!(edge_span(&lines, 35, 90), 3..4);
    assert_eq!(line_span(&lines, 10, 30), 1..4);
}
