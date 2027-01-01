use super::*;
use crate::{
    CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR,
    board::zones::{ADD_ZONE, SET_ZONE},
    persistence::{decode_documents, encode_documents},
};

const MM: i64 = 1_000_000;

fn run(s: &mut Session, command: &str, mut params: Value) -> Result<Value, CommandError> {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params)
}

/// Points given in whole millimetres.
fn mm(points: &[(i64, i64)]) -> Vec<Point> {
    points.iter().map(|(x, y)| Point { x_nm: x * MM, y_nm: y * MM }).collect()
}

/// A four-layer board with two nets.
fn board() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    for x in 0..4 {
        run(&mut s, PLACE_RESISTOR, json!({"x_nm":x * 25_400_000,"y_nm":0})).unwrap();
    }
    let symbols: Vec<_> = s.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    for (from, to) in [(0, 1), (2, 3)] {
        let pin = |index: usize| json!({"symbol":symbols[index],"terminal":"1"});
        run(&mut s, CONNECT_PINS, json!({"from":pin(from),"to":pin(to)})).unwrap();
    }
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":4,"resolve_existing_footprints":true})).unwrap();
    s
}

/// The board's copper layers from front to back.
fn stack(s: &Session) -> Vec<Uuid> {
    s.project().unwrap().board.setup.as_ref().unwrap().copper_stack().map(|copper| copper.layer).collect()
}

/// Add a zone on the first copper layer and one of the two nets.
fn add(s: &mut Session, net: usize, points: &[Point]) -> Uuid {
    let anchor = s.project().unwrap().inspect_net_registry().unwrap()["nets"][net]["anchor"].clone();
    let layer = stack(s)[0];
    let reply = run(s, ADD_ZONE, json!({"layer":layer,"points":points,"target":{"kind":"derived","anchor":anchor}})).unwrap();
    serde_json::from_value(reply["zone_id"].clone()).unwrap()
}

fn zone(s: &Session, id: Uuid) -> Zone {
    s.project().unwrap().reshaped_zone(id).unwrap().clone()
}

fn area(zone: &Zone) -> i128 {
    Shape { points: zone.points.clone(), holes: zone.holes.clone() }.twice_area()
}

/// The corners of a ring without regard to where it starts or which way it runs.
fn corners(ring: &[Point]) -> BTreeSet<(i64, i64)> {
    ring.iter().map(|point| (point.x_nm, point.y_nm)).collect()
}

fn listed(reply: &Value, name: &str) -> Vec<Uuid> {
    serde_json::from_value(reply["zones"][name].clone()).unwrap()
}

/// A refused edit leaves the project and revision alone; the reason holds `expected`.
fn refused(s: &mut Session, command: &str, params: Value, expected: &str) {
    let (before, revision) = (encode_documents(s.snapshot().unwrap()).unwrap(), s.revision());
    let error = run(s, command, params).unwrap_err().to_string();
    assert!(error.contains(expected), "{error}");
    assert_eq!((encode_documents(s.snapshot().unwrap()).unwrap(), s.revision()), (before, revision));
}

/// The acceptance case: splitting keeps net and settings on both pieces, and merging them gives
/// the outline back. Each is one undo step.
#[test]
fn a_split_zone_merges_back_into_its_outline() {
    let mut s = board();
    let id = add(&mut s, 0, &mm(&[(0, 0), (20, 0), (20, 10), (0, 10)]));
    let options = json!({"priority":7,"thermal_gap_nm":250_000,"spoke_width_nm":300_000,"connection":"solid","min_island_area_nm2":0});
    run(&mut s, SET_ZONE, json!({"zone":id,"options":options})).unwrap();
    let original = zone(&s, id);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();

    let reply = run(&mut s, SPLIT_ZONE, json!({"zone":id,"line":mm(&[(5, -3), (5, 14)])})).unwrap();
    let [other] = listed(&reply, "created")[..] else { panic!("{reply}") };
    assert_eq!(listed(&reply, "changed"), [id]);
    let (large, small) = (zone(&s, id), zone(&s, other));
    assert_eq!(corners(&large.points), corners(&mm(&[(5, 0), (20, 0), (20, 10), (5, 10)])));
    assert_eq!(corners(&small.points), corners(&mm(&[(0, 0), (5, 0), (5, 10), (0, 10)])));
    for piece in [&large, &small] {
        assert_eq!((piece.net, &piece.layers, &piece.options), (original.net, &original.layers, &original.options));
    }
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

    let reply = run(&mut s, MERGE_ZONES, json!({"zones":[id, other]})).unwrap();
    assert_eq!((listed(&reply, "changed"), listed(&reply, "removed")), (vec![id], vec![other]));
    assert_eq!(corners(&zone(&s, id).points), corners(&original.points));
    for _ in 0..2 {
        s.apply("edit.undo", &json!({})).unwrap();
    }
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// A cut across slanted edges lands between whole nanometres. Both pieces get the same corners
/// and merging drops them again.
#[test]
fn slanted_cuts_round_the_same_on_both_sides() {
    let mut s = board();
    let triangle = [(0, 0), (30_000_001, 7_000_003), (4_000_007, 19_000_011)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    let id = add(&mut s, 0, &triangle);
    let line = [(-1_000_000, 8_123_457), (40_000_000, 9_876_541)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    let reply = run(&mut s, SPLIT_ZONE, json!({"zone":id,"line":line})).unwrap();
    let other = listed(&reply, "created")[0];
    let shared: Vec<_> = corners(&zone(&s, id).points).intersection(&corners(&zone(&s, other).points)).copied().collect();
    assert_eq!(shared.len(), 2, "{shared:?}");
    run(&mut s, MERGE_ZONES, json!({"zones":[other, id]})).unwrap();
    assert_eq!(corners(&zone(&s, other).points), corners(&triangle), "the first listed zone stays");
}

/// Lines may start and end on corners and edges, bend, and pass one arm of a zone without
/// cutting the other.
#[test]
fn lines_divide_only_where_they_are_drawn() {
    let square = mm(&[(0, 0), (10, 0), (10, 10), (0, 10)]);
    let channel = mm(&[(0, 0), (30, 0), (30, 20), (20, 20), (20, 10), (10, 10), (10, 20), (0, 20)]);
    // No multiple of 45° leaves this notch from its inner corner.
    let notched = mm(&[(0, 0), (100, 0), (100, 40), (10, 5), (100, 60), (100, 100), (0, 100)]);
    let cases = [
        (&notched, mm(&[(0, 5), (10, 5)]), vec![14_050, 4_150]),
        (&square, mm(&[(0, 0), (10, 10)]), vec![100, 100]),
        (&square, mm(&[(0, 4), (10, 4)]), vec![120, 80]),
        (&square, mm(&[(5, 0), (5, 5), (10, 5)]), vec![150, 50]),
        (&channel, mm(&[(-2, 15), (12, 15)]), vec![900, 100]),
        (&channel, mm(&[(-2, 15), (32, 15)]), vec![800, 100, 100]),
    ];
    for (outline, line, expected) in cases {
        let mut s = board();
        let id = add(&mut s, 0, outline);
        let reply = run(&mut s, SPLIT_ZONE, json!({"zone":id,"line":line})).unwrap();
        let pieces = std::iter::once(id).chain(listed(&reply, "created")).map(|id| area(&zone(&s, id)) / i128::from(MM * MM));
        assert_eq!(pieces.collect::<Vec<_>>(), expected, "{line:?}");
    }
}

/// Lines that stop inside, miss the zone or cross themselves change nothing.
#[test]
fn lines_that_do_not_divide_are_refused() {
    let mut s = board();
    let id = add(&mut s, 0, &mm(&[(0, 0), (10, 0), (10, 10), (0, 10)]));
    for (line, reason) in [
        (mm(&[(-5, 5), (5, 5)]), "across the zone"),
        (mm(&[(-5, 20), (15, 20)]), "does not divide"),
        (mm(&[(0, 0), (10, 0)]), "does not divide"),
        (mm(&[(-2, 2), (12, 2), (12, 8), (5, 8), (5, -2)]), "cannot cross"),
        (mm(&[(3, 3), (3, 3)]), "2–64 points"),
    ] {
        refused(&mut s, SPLIT_ZONE, json!({"zone":id,"line":line}), reason);
    }
    refused(&mut s, SPLIT_ZONE, json!({"zone":id}), "either line or by_layer");
    refused(&mut s, SPLIT_ZONE, json!({"zone":id,"by_layer":true}), "one copper layer already");
    refused(&mut s, SPLIT_ZONE, json!({"zone":Uuid::from_u128(5),"by_layer":true}), "Unknown zone");
}

/// Only zones of one net on the same layers merge, and only when they touch. Different settings
/// are named, and `keep` settles them.
#[test]
fn merging_needs_one_net_and_names_different_settings() {
    let mut s = board();
    let left = add(&mut s, 0, &mm(&[(0, 0), (10, 0), (10, 10), (0, 10)]));
    let right = add(&mut s, 0, &mm(&[(10, 2), (20, 2), (20, 8), (10, 8)]));
    let apart = add(&mut s, 0, &mm(&[(30, 0), (40, 0), (40, 10), (30, 10)]));
    let foreign = add(&mut s, 1, &mm(&[(0, 10), (10, 10), (10, 20), (0, 20)]));
    let back = add(&mut s, 0, &mm(&[(0, 10), (10, 10), (10, 20), (0, 20)]));
    let last = stack(&s)[3];
    run(&mut s, SET_ZONE, json!({"zone":back,"layer":last})).unwrap();
    refused(&mut s, MERGE_ZONES, json!({"zones":[left]}), "at least two");
    refused(&mut s, MERGE_ZONES, json!({"zones":[left, apart]}), "do not all touch");
    refused(&mut s, MERGE_ZONES, json!({"zones":[left, foreign]}), "different nets");
    refused(&mut s, MERGE_ZONES, json!({"zones":[left, back]}), "different copper layers");

    let min_width = zone(&s, left).options.min_width_nm;
    let options = json!({"priority":3,"thermal_gap_nm":300_000,"spoke_width_nm":400_000,"connection":"thermal","min_island_area_nm2":0,"min_width_nm":min_width});
    run(&mut s, SET_ZONE, json!({"zone":right,"options":options})).unwrap();
    refused(&mut s, MERGE_ZONES, json!({"zones":[left, right]}), "(priority, spoke_width_nm)");
    refused(&mut s, MERGE_ZONES, json!({"zones":[left, right],"keep":apart}), "one of the merged zones");
    run(&mut s, MERGE_ZONES, json!({"zones":[left, right],"keep":right})).unwrap();
    let merged = zone(&s, right);
    assert_eq!((merged.options.priority, merged.options.spoke_width_nm), (3, 400_000));
    assert_eq!(area(&merged), i128::from(MM * MM) * 2 * 160);
}

/// A shape inside leaves a cutout, one across the zone leaves separate zones, and one that
/// covers or misses the zone is refused.
#[test]
fn subtracting_leaves_cutouts_or_pieces() {
    let mut s = board();
    let outline = mm(&[(0, 0), (20, 0), (20, 10), (0, 10)]);
    let id = add(&mut s, 0, &outline);
    for (shape, reason) in [
        (mm(&[(-1, -1), (21, -1), (21, 11), (-1, 11)]), "covers the whole zone"),
        (mm(&[(30, 0), (40, 0), (40, 10)]), "does not overlap"),
        (mm(&[(20, 0), (30, 0), (30, 10), (20, 10)]), "does not overlap"),
        (mm(&[(1, 1), (9, 9), (9, 1), (1, 9)]), "simple bounded polygon"),
    ] {
        refused(&mut s, SUBTRACT_FROM_ZONE, json!({"zone":id,"points":shape}), reason);
    }
    run(&mut s, SUBTRACT_FROM_ZONE, json!({"zone":id,"points":mm(&[(2, 2), (4, 2), (4, 4), (2, 4)])})).unwrap();
    let cut = zone(&s, id);
    assert_eq!(cut.points, outline, "the outline keeps its stored order");
    assert_eq!(cut.holes.iter().map(|hole| corners(hole)).collect::<Vec<_>>(), [corners(&mm(&[(2, 2), (4, 2), (4, 4), (2, 4)]))]);

    let reply = run(&mut s, SUBTRACT_FROM_ZONE, json!({"zone":id,"points":mm(&[(8, -1), (9, -1), (9, 11), (8, 11)])})).unwrap();
    let other = listed(&reply, "created")[0];
    let square = i128::from(MM * MM) * 2;
    assert_eq!((area(&zone(&s, id)), area(&zone(&s, other))), (110 * square, 76 * square));
    assert_eq!((zone(&s, id).holes.len(), zone(&s, other).holes.len()), (0, 1));
}

/// A shape smaller than the 1 µm² zone minimum can still notch a zone's edge: the shape is never
/// stored, and the zone it leaves is checked as usual.
#[test]
fn a_shape_below_the_zone_minimum_notches_the_edge() {
    let mut s = board();
    let outline = mm(&[(0, 0), (10, 0), (10, 10), (0, 10)]);
    let id = add(&mut s, 0, &outline);
    let at = |x_nm, y_nm| Point { x_nm, y_nm };
    let notch = [at(-250, 5_000), at(250, 5_000), at(250, 6_000), at(-250, 6_000)];
    run(&mut s, SUBTRACT_FROM_ZONE, json!({"zone":id,"points":notch})).unwrap();
    let cut = zone(&s, id);
    assert!(cut.holes.is_empty() && cut.points.len() > 4, "{:?}", cut.points);
}

/// Copies are separate zones on the named layers; a zone on several layers splits into one per
/// layer with its identity on the first in the stack.
#[test]
fn zones_copy_to_and_split_by_layer() {
    let mut s = board();
    let outline = mm(&[(0, 0), (20, 0), (20, 10), (0, 10)]);
    let id = add(&mut s, 0, &outline);
    let stack = stack(&s);
    refused(&mut s, COPY_ZONE, json!({"zone":id,"layers":[stack[0], stack[1]]}), "already");
    let reply = run(&mut s, COPY_ZONE, json!({"zone":id,"layers":[stack[2], stack[3]]})).unwrap();
    let copies = listed(&reply, "created");
    assert_eq!(copies.iter().map(|id| zone(&s, *id).layers).collect::<Vec<_>>(), [[stack[2]], [stack[3]]]);
    assert!(copies.iter().all(|copy| zone(&s, *copy).points == outline && zone(&s, *copy).net == zone(&s, id).net));
    assert_eq!(zone(&s, id).layers, [stack[0]]);

    run(&mut s, SET_ZONE, json!({"zone":id,"layers":[stack[0], stack[1], stack[3]]})).unwrap();
    let reply = run(&mut s, SPLIT_ZONE, json!({"zone":id,"by_layer":true})).unwrap();
    let layers = std::iter::once(id).chain(listed(&reply, "created")).map(|id| zone(&s, id).layers);
    assert_eq!(layers.collect::<Vec<_>>(), [[stack[0]], [stack[1]], [stack[3]]]);
}

/// A zone as large as the coordinate range is divided, though the box that closes the line lies
/// outside the range.
#[test]
fn the_largest_zone_can_be_split() {
    let mut s = board();
    let far = crate::schematic::MAX_CENTER_NM;
    let at = |x_nm, y_nm| Point { x_nm, y_nm };
    let id = add(&mut s, 0, &[at(-far, -far), at(far, -far), at(far, far), at(-far, far)]);
    let reply = run(&mut s, SPLIT_ZONE, json!({"zone":id,"line":[at(0, -far), at(0, far)]})).unwrap();
    let other = listed(&reply, "created")[0];
    assert_eq!([area(&zone(&s, id)), area(&zone(&s, other))], [4 * i128::from(far).pow(2); 2]);
}

/// A cutout the edit does not touch keeps a corner that bends its outline by one nanometre.
#[test]
fn untouched_rings_keep_nearly_straight_corners() {
    let mut s = board();
    let id = add(&mut s, 0, &mm(&[(0, 0), (40, 0), (40, 40), (0, 40)]));
    let mut cutout = mm(&[(10, 10), (15, 10), (20, 10), (20, 20), (10, 20)]);
    cutout[1].y_nm -= 1;
    run(&mut s, SUBTRACT_FROM_ZONE, json!({"zone":id,"points":cutout})).unwrap();
    let mut kept = zone(&s, id);
    kept.holes = vec![cutout];
    let shape = Shape { points: kept.points, holes: kept.holes };
    let pieces = remainder(&shape, &mm(&[(30, 30), (45, 30), (45, 45), (30, 45)])).unwrap();
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0].holes, shape.holes);
}

/// The published split line takes 2–64 points, so a longer line is refused before it runs and
/// the schema says so.
#[test]
fn a_split_line_is_limited_to_the_published_point_count() {
    let mut s = board();
    let id = add(&mut s, 0, &mm(&[(0, 0), (20, 0), (20, 10), (0, 10)]));
    let line: Vec<_> = (0..=MAX_LINE_POINTS as i64).map(|step| Point { x_nm: 5 * MM + step * 1_000, y_nm: -3 * MM + step * 300_000 }).collect();
    let error = run(&mut s, SPLIT_ZONE, json!({"zone":id,"line":line})).unwrap_err();
    assert!(error.to_string().contains("2–64"), "{error}");
    let schema = crate::command(SPLIT_ZONE).unwrap().to_json();
    let line = &schema["params"]["properties"]["line"];
    assert_eq!((line["minItems"].clone(), line["maxItems"].clone()), (json!(2), json!(MAX_LINE_POINTS)));
}
