use super::*;
use crate::{
    CONNECT_PINS, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM, Session, board::placement_report::PLACEMENT_REPORT, error_codes::ErrorCode,
    persistence::encode_documents,
};

/// Resistors placed at `positions` through the shared production commands, unrotated, with each
/// `links` entry joining terminal `.1` of resistor `.0` to terminal `.3` of resistor `.2`, and
/// the connectivity accepted. Returns the session and the footprint IDs in placement order.
fn resistors(positions: &[(i64, i64)], links: &[(usize, &str, usize, &str)]) -> (Session, Vec<String>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..positions.len() {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index as i64 * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = super::super::definition::basic_components("resistor-0402").unwrap();
    for ((_, component), &(x_nm, y_nm)) in symbols.iter().zip(positions) {
        session
            .apply(
                super::super::assignment::ASSIGN_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                super::super::assignment::PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"x_nm":x_nm,"y_nm":y_nm,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    for &(from, from_terminal, to, to_terminal) in links {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":symbols[from].0,"terminal":from_terminal},"to":{"symbol":symbols[to].0,"terminal":to_terminal},
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let ids = session.project().unwrap().board.footprints().iter().map(|footprint| format!("footprint-{}", footprint.id)).collect();
    (session, ids)
}

/// R1 at the origin with pin 1 joined to R2 and pin 2 to R3, both 20 mm to the right and 3 mm
/// above and below it.
fn pulled_right() -> (Session, Vec<String>) {
    resistors(&[(0, 0), (20_000_000, 3_000_000), (20_000_000, -3_000_000)], &[(0, "1", 1, "1"), (0, "2", 2, "2")])
}

/// Run the query, checking that it neither edits nor changes the saved bytes.
fn forces(session: &mut Session, params: Value) -> Value {
    let before = session.revision();
    let bytes = encode_documents(session.snapshot().unwrap()).unwrap();
    let reply = session.execute(PLACEMENT_FORCES, &params).unwrap();
    assert_eq!(session.revision(), before, "the query must not edit");
    assert_eq!(reply["revision"], before);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes, "the query must not change the saved board");
    reply["placement_forces"].clone()
}

fn row<'a>(report: &'a Value, footprint: &str) -> &'a Value {
    report["footprints"]["rows"].as_array().unwrap().iter().find(|row| row["footprint"] == footprint).unwrap()
}

fn total_airwire_length(session: &mut Session) -> i64 {
    session.execute(PLACEMENT_REPORT, &json!({})).unwrap()["placement_report"]["length_nm"].as_i64().unwrap()
}

/// Sum of weighted distances from `point` to `anchors`, the function the vector minimises.
fn cost(anchors: &BTreeMap<(i128, i128), u32>, point: (f64, f64)) -> f64 {
    anchors.iter().map(|(&(x, y), &weight)| f64::from(weight) * (x as f64 - point.0).hypot(y as f64 - point.1)).sum()
}

fn weighted(entries: &[((i128, i128), u32)]) -> BTreeMap<(i128, i128), u32> {
    entries.iter().copied().collect()
}

/// A part with both pads joined to parts 20 mm to its right gets an arrow pointing right whose
/// tip is the length-minimising position; moving the part there shortens the total airwire
/// length, and the query leaves the board untouched.
#[test]
fn a_part_pulled_right_points_right_at_the_shortest_position() {
    let (mut session, ids) = pulled_right();
    let report = forces(&mut session, json!({}));
    assert_eq!(report["version"], REPORT_VERSION);
    let r1 = row(&report, &ids[0]);
    assert_eq!(r1["position"], json!({"x_nm":0,"y_nm":0}));
    // Both offsets are (20 mm, ±3 mm): every point between them is optimal, and the one nearest
    // the current position is straight to the right.
    assert_eq!(r1["vector"], json!({"dx_nm":20_000_000,"dy_nm":0}));
    assert_eq!(r1["target"], json!({"x_nm":20_000_000,"y_nm":0}));
    assert_eq!(r1["length_nm"], 20_000_000);
    assert_eq!(r1["airwires"], 2);
    let diagonal = (20_000_000_f64).hypot(3_000_000.).round() as i64;
    assert_eq!(r1["airwire_length_nm"], 2 * diagonal);
    assert_eq!(r1["airwire_length_at_target_nm"], 6_000_000);
    assert!(r1["reference"].is_string());

    let before = total_airwire_length(&mut session);
    assert_eq!(before, 2 * diagonal);
    session
        .apply(SET_FOOTPRINT_TRANSFORM, &json!({"footprint":ids[0],"x_nm":20_000_000,"y_nm":0,"rotation":0,"expected_revision":session.revision()}))
        .unwrap();
    let after = total_airwire_length(&mut session);
    assert_eq!(after, 6_000_000);
    assert!(after < before);
    // At the target the part has nowhere better to go.
    let settled = forces(&mut session, json!({"footprints":[ids[0]]}));
    let r1 = row(&settled, &ids[0]);
    assert_eq!((r1["length_nm"].as_i64(), r1["vector"].clone()), (Some(0), json!({"dx_nm":0,"dy_nm":0})));
    assert_eq!(r1["target"], r1["position"]);
}

/// A part already between its two partners, on the line through their pads, stays put: its
/// vector is zero and its length does not change.
#[test]
fn a_part_on_the_optimal_segment_gets_a_zero_vector() {
    let (mut session, ids) = resistors(&[(0, 0), (-10_000_000, 0), (10_000_000, 0)], &[(0, "1", 1, "1"), (0, "2", 2, "2")]);
    let report = forces(&mut session, json!({}));
    let r1 = row(&report, &ids[0]);
    assert_eq!(r1["vector"], json!({"dx_nm":0,"dy_nm":0}));
    assert_eq!(r1["length_nm"], 0);
    assert_eq!(r1["target"], r1["position"]);
    assert_eq!(r1["airwire_length_at_target_nm"], r1["airwire_length_nm"]);
    // Each outer part is pulled the 10 mm onto its single partner pad.
    for id in &ids[1..] {
        let outer = row(&report, id);
        assert_eq!(outer["length_nm"], 10_000_000);
        assert_eq!(outer["airwire_length_at_target_nm"], 0);
    }
}

/// Rows rank by vector length, longest first, then by footprint ID; a filter keeps only the named
/// placements, a limit cuts the list and counts the rest, and the same placement gives the same
/// list.
#[test]
fn rows_rank_by_length_and_filters_and_limits_apply() {
    let (mut session, ids) = pulled_right();
    let report = forces(&mut session, json!({}));
    let rows = report["footprints"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(report["footprints"]["omitted"], 0);
    assert_eq!(report["limit"], super::super::placement_report::DEFAULT_LIMIT);
    assert_eq!(report["footprint_filter"], Value::Null);
    // R2 and R3 are each pulled onto R1's pad, 20 mm across and 3 mm down or up: longer than R1's
    // 20 mm, and tied with each other, so they rank by ID.
    let order: Vec<_> = rows.iter().map(|row| row["footprint"].clone()).collect();
    assert_eq!(order, [json!(ids[1]), json!(ids[2]), json!(ids[0])]);
    for pair in rows.windows(2) {
        assert!(pair[0]["length_nm"].as_i64() >= pair[1]["length_nm"].as_i64());
    }
    assert_eq!(forces(&mut session, json!({})), report);

    let first = forces(&mut session, json!({"limit":1}));
    assert_eq!(first["limit"], 1);
    assert_eq!(first["footprints"]["rows"].as_array().unwrap().len(), 1);
    assert_eq!(first["footprints"]["omitted"], 2);
    assert_eq!(first["footprints"]["rows"][0], rows[0]);

    let scoped = forces(&mut session, json!({"footprints":[ids[0]]}));
    assert_eq!(scoped["footprint_filter"], json!([ids[0]]));
    assert_eq!(scoped["footprints"]["rows"].as_array().unwrap().len(), 1);
    assert_eq!(scoped["footprints"]["rows"][0], *row(&report, &ids[0]));
}

/// Unknown footprints, invalid limits and boards without accepted connectivity are refused
/// without editing.
#[test]
fn refusals() {
    let (mut session, _) = pulled_right();
    let revision = session.revision();
    let error = session.execute(PLACEMENT_FORCES, &json!({"footprints":["footprint-999"]})).unwrap_err();
    assert_eq!(error.code(), ErrorCode::NotFound);
    let error = session.execute(PLACEMENT_FORCES, &json!({"limit":0})).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    assert_eq!(session.revision(), revision);
    let mut fresh = Session::default();
    fresh.apply("project.new", &json!({"create_board":true})).unwrap();
    let error = fresh.execute(PLACEMENT_FORCES, &json!({})).unwrap_err();
    assert_eq!((error.code(), error.to_string().contains("accepted connectivity")), (ErrorCode::Unavailable, true));
}

/// No anchors give no move, one anchor is the minimum itself, and an anchor whose weight
/// outweighs every other pull wins outright.
#[test]
fn trivial_and_dominated_anchor_sets() {
    assert_eq!(optimal_offset(&BTreeMap::new()), (0., 0.));
    assert_eq!(optimal_offset(&weighted(&[((7, -3), 2)])), (7., -3.));
    let dominated = weighted(&[((0, 0), 5), ((10_000_000, 0), 1), ((0, 10_000_000), 1), ((-3_000_000, -7_000_000), 1)]);
    assert_eq!(optimal_offset(&dominated), (0., 0.));
}

/// Collinear anchors: with an even split every point between the middle two is optimal and the
/// one nearest the origin is chosen; an odd count picks the middle anchor.
#[test]
fn collinear_anchor_sets() {
    assert_eq!(optimal_offset(&weighted(&[((-5_000_000, 0), 1), ((5_000_000, 0), 1)])), (0., 0.));
    assert_eq!(optimal_offset(&weighted(&[((5_000_000, 0), 1), ((10_000_000, 0), 1)])), (5_000_000., 0.));
    assert_eq!(optimal_offset(&weighted(&[((0, 0), 1), ((5_000_000, 0), 1), ((10_000_000, 0), 1)])), (5_000_000., 0.));
    assert_eq!(optimal_offset(&weighted(&[((20_000_000, 3_000_000), 1), ((20_000_000, -3_000_000), 1)])), (20_000_000., 0.));
    // A diagonal segment: the nearest point is the foot of the perpendicular from the origin.
    let (x, y) = optimal_offset(&weighted(&[((0, 10_000_000), 1), ((10_000_000, 0), 1)]));
    assert!((x - 5_000_000.).abs() < 1. && (y - 5_000_000.).abs() < 1., "{x}, {y}");
}

/// Equal horizontal pulls require (x - 10) / 0.1 = (110 - x) / 0.2 in mm.
/// The slope near the centroid is tiny even though it is over 16 mm from this solution.
#[test]
fn shallow_minimum_is_located_in_position_not_just_cost() {
    let offsets = [(10_000_000_i128, 100_000_i128), (10_000_000, -100_000), (110_000_000, 200_000), (110_000_000, -200_000)];
    for (a, b) in [(1_i128, 0_i128), (0, 1), (3, 4)] {
        let anchors = offsets.map(|(x, y)| ((a * x - b * y, b * x + a * y), 1));
        let (x, y) = optimal_offset(&weighted(&anchors));
        let expected = 130_000_000. / 3.;
        assert!((x - a as f64 * expected).hypot(y - b as f64 * expected) < 100_000., "{x}, {y}");
    }
}

/// Four unit-weight anchors at (10_000_000, ±1) and (510_000_000, ±2) nm have unique minimum
/// at x = 176⅔ mm, y = 0. At the first midpoint (260_000_000, 0), naive f64 distance rounds
/// dx² + dy² back to dx², collapsing the horizontal pull to zero 83⅓ mm away from the optimum.
#[test]
fn cancellation_prone_nearly_collinear_minimum_is_located_in_position() {
    let offsets = [(10_000_000_i128, 1_i128), (10_000_000, -1), (510_000_000, 2), (510_000_000, -2)];
    let expected = 530_000_000. / 3.;
    for (a, b) in [(1_i128, 0_i128), (0, 1), (3, 4), (3, 7)] {
        let anchors = offsets.map(|(x, y)| ((a * x - b * y, b * x + a * y), 1));
        let (x, y) = optimal_offset(&weighted(&anchors));
        assert!((x - a as f64 * expected).hypot(y - b as f64 * expected) < 100_000., "rot ({a}, {b}): got ({x}, {y})");
    }
    // Razor-edge non-optimal anchor at the origin: pull exceeds its weight by ~3e-16,
    // so the true minimum lies at (33⅓ mm, 0) rather than at the origin.
    let razor = weighted(&[
        ((-100_000_000, 2), 1),
        ((-100_000_000, -2), 1),
        ((0, 0), 1),
        ((100_000_000, 1), 1),
        ((100_000_000, -1), 1),
        ((100_000_000, 0), 1),
    ]);
    let (x, y) = optimal_offset(&razor);
    assert!((x - 100_000_000. / 3.).hypot(y) < 100_000., "razor anchor: got ({x}, {y})");
}

/// Three anchors at the corners of an equilateral triangle meet at its centre.
#[test]
fn equilateral_triangle_meets_at_its_centre() {
    let anchors = weighted(&[((0, 0), 1), ((2_000_000, 0), 1), ((1_000_000, 1_732_051), 1)]);
    let (x, y) = optimal_offset(&anchors);
    assert!((x - 1_000_000.).abs() < 10. && (y - 1_732_051. / 3.).abs() < 10., "{x}, {y}");
}

/// On pseudo-random weighted anchor sets the result is never beaten by any point of a fine grid
/// over the anchors' bounding box, nor by a short step in any direction.
#[test]
fn optimal_offset_matches_a_brute_force_search() {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |range: i64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % (2 * range as u64 + 1)) as i64 - range
    };
    for case in 0..200 {
        let count = 2 + next(3).unsigned_abs() as usize + next(2).unsigned_abs() as usize;
        let mut anchors = BTreeMap::new();
        for _ in 0..count {
            let point = (i128::from(next(20_000_000)), i128::from(next(20_000_000)));
            *anchors.entry(point).or_insert(0) += 1 + next(1).unsigned_abs() as u32;
        }
        let best = optimal_offset(&anchors);
        let best_cost = cost(&anchors, best);
        let (min_x, max_x) = anchors.keys().fold((f64::MAX, f64::MIN), |(lo, hi), &(x, _)| (lo.min(x as f64), hi.max(x as f64)));
        let (min_y, max_y) = anchors.keys().fold((f64::MAX, f64::MIN), |(lo, hi), &(_, y)| (lo.min(y as f64), hi.max(y as f64)));
        for i in 0..=60_u32 {
            for j in 0..=60_u32 {
                let point = (min_x + (max_x - min_x) * f64::from(i) / 60., min_y + (max_y - min_y) * f64::from(j) / 60.);
                assert!(best_cost <= cost(&anchors, point) + 10., "case {case}: {best:?} costs {best_cost}, {point:?} less");
            }
        }
        for (dx, dy) in [(1., 0.), (-1., 0.), (0., 1.), (0., -1.), (0.7, 0.7), (-0.7, 0.7), (0.7, -0.7), (-0.7, -0.7)] {
            for step in [100., 10_000.] {
                let point = (best.0 + dx * step, best.1 + dy * step);
                assert!(best_cost <= cost(&anchors, point) + 10., "case {case}: a {step} nm step from {best:?} improves it");
            }
        }
    }
}

/// Offsets are taken from the part's pad to the other end, exactly, and the measured total
/// follows the moved pad.
#[test]
fn offsets_and_moved_lengths_are_exact() {
    let pairs = [(Point { x_nm: 0, y_nm: 0 }, Point { x_nm: MIN_VECTOR_NM - 1, y_nm: 0 })];
    let (dx, dy) = optimal_offset(&anchors(&pairs));
    assert_eq!((dx, dy), ((MIN_VECTOR_NM - 1) as f64, 0.));
    let pairs = [(Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 3_000_000, y_nm: 4_000_000 })];
    assert_eq!(total_length(&pairs, Vector::default()), 5_000_000);
    assert_eq!(total_length(&pairs, Vector { dx_nm: 3_000_000, dy_nm: 4_000_000 }), 0);
}
