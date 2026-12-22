use super::*;
use crate::board::{definition::PadShape, drc::Kind, geometry::Contour};

const MM: i64 = 1_000_000;
const WIDTH: i64 = 200_000;

fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// A right semicircle with extrema absent from the endpoint chord.
fn semicircle(id: u128, layer: Uuid, x: i64, y: i64, radius: i64) -> ArcTrack {
    ArcTrack {
        id: Uuid::from_u128(id),
        layer,
        width_nm: WIDTH,
        center: p(x, y),
        start: p(x, y - radius),
        end: p(x, y + radius),
        direction: Direction::Clockwise,
    }
}

/// Test the real command and both checker entry points against the same closed-form spacing.
#[test]
fn arc_clearance_and_checker_agree_at_tangency_and_equality() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let target = view(&s).target;
    let arc = semicircle(1, layers[0], 100 * MM, 100 * MM, 5 * MM);
    let line_x = 105 * MM + WIDTH + 200_000;
    s.apply(
        crate::ADD_TRACKS,
        &json!({"board":target.board,"layer":layers[0],"width_nm":WIDTH,"points":[p(line_x,99*MM),p(line_x,101*MM)],"expected_revision":s.revision()}),
    ).unwrap();
    let line = view(&s).tracks().iter().find(|line| line.start.x_nm == line_x).unwrap().id.to_string();
    let other_layer = semicircle(2, layers[1], 100 * MM, 100 * MM, 5 * MM);
    s.apply(SET_ARCS, &params(&s, &[arc.clone(), other_layer.clone()])).unwrap();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    // The strict decision breaks at 1 nm short; the design check allows the rounding slack
    // (`ROUNDING_SLACK_NM`, 3 nm) and reports 4 nm short.
    for (required, violated, reported) in [(199_999, false, false), (200_000, false, false), (200_001, true, false), (200_004, true, true)] {
        let q = s.clearance_query(target, required).unwrap();
        let index = |id: &str| q.objects().iter().position(|item| item.name == id).unwrap();
        let (arc_id, line_id, other_id) = (index(&arc.id.to_string()), index(&line), index(&other_layer.id.to_string()));
        let matches = |d: &crate::board::clearance::Decision, a: usize, b: usize| d.first == Some(a.min(b)) && d.second == a.max(b);
        let reference = q.exhaustive_pairs();
        let exact = reference.decisions.iter().find(|d| matches(d, arc_id, line_id)).unwrap();
        assert_eq!(exact.gap_nm, 200_000.);
        assert_eq!(exact.clearance_violation, violated);
        assert!(!reference.decisions.iter().any(|d| matches(d, arc_id, other_id)));
        assert!(!reference.decisions.iter().any(|d| matches(d, line_id, other_id)));
        assert_eq!(q.pairs().decisions.iter().any(|d| matches(d, arc_id, line_id) && d.clearance_violation), violated);

        let request = json!({"board":target.board,"clearance_nm":required});
        let full = s.check_design(&request).unwrap();
        assert_eq!(s.execute(crate::CHECK_DESIGN, &request).unwrap()["design_check"], full);
        let arc_name = arc.id.to_string();
        assert_eq!(
            full["violations"].as_array().unwrap().iter().any(|finding| {
                finding["kind"] == "clearance"
                    && finding["items"].as_array().unwrap().iter().any(|item| item == &arc_name)
                    && finding["items"].as_array().unwrap().iter().any(|item| item == &line)
            }),
            reported
        );
        let mut job = s.design_check_job(&request).unwrap();
        let mut complete = false;
        for _ in 0..10_000 {
            if job.step(3) {
                complete = true;
                break;
            }
        }
        assert!(complete);
        assert_eq!(json!(job.take_report().unwrap()), full);
    }
    let q = s.clearance_query(target, 0).unwrap();
    let tangent = Contour::segment(p(105 * MM + WIDTH, 99 * MM), p(105 * MM + WIDTH, 101 * MM), WIDTH).unwrap();
    let on_layer = q.probe(&tangent, &[layers[0]], None).unwrap();
    let hit = on_layer.decisions.iter().find(|hit| q.objects()[hit.second].name == arc.id.to_string()).unwrap();
    assert!(hit.touches);
    assert_eq!(hit.gap_nm, 0.);
    assert!(!hit.clearance_violation);
    assert!(!q.probe(&tangent, &[layers[1]], None).unwrap().decisions.iter().any(|hit| q.objects()[hit.second].name == arc.id.to_string()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    assert_eq!(s.revision(), revision);
}

/// Distances use the active sweep for convex pads, through-via lands, and other swept arcs.
#[test]
fn circular_probe_separates_pad_via_and_arc_without_a_chord() {
    let (_, arc) = fixture();
    let arc = Contour::circular(&semicircle(1, arc.layer, 0, 0, 5 * MM)).unwrap();
    let x = 5 * MM + WIDTH / 2 + 300_000;
    let pad = Contour::pad(
        p(x + 100_000, 0),
        [p(x, -100_000), p(x + WIDTH, -100_000), p(x + WIDTH, 100_000), p(x, 100_000)],
        PadShape::Rectangle,
        0,
        (WIDTH, WIDTH),
    );
    let via = Contour::capsule(p(x + 150_000, 0), p(x + 150_000, 0), 150_000.);
    for contour in [&pad, &via] {
        assert_eq!(arc.gap(contour), 300_000.);
        assert_eq!(contour.gap(&arc), 300_000.);
    }
    let layer = Uuid::from_u128(1);
    for direction in [Direction::Clockwise, Direction::Counterclockwise] {
        let mut outer = semicircle(2, layer, 0, 0, 5 * MM + WIDTH + 300_000);
        outer.direction = direction;
        if direction == Direction::Counterclockwise {
            std::mem::swap(&mut outer.start, &mut outer.end);
        }
        assert_eq!(arc.gap(&Contour::circular(&outer).unwrap()), 300_000.);
    }
}

/// An arc can cross a straight board boundary while both authored endpoints are inside.
#[test]
fn board_edge_uses_the_sweep_and_arc_width() {
    let mut s = routed_fixture();
    crate::board::drc::tests::outline_square(&mut s, 90, 92, 15);
    let arc = semicircle(1, copper_layers(&s)[0], 100 * MM, 100 * MM, 5 * MM);
    s.apply(SET_ARCS, &params(&s, std::slice::from_ref(&arc))).unwrap();
    let report = view(&s).check_design(crate::board::drc::Rules { edge_clearance_nm: 0, min_track_width_nm: WIDTH + 1, ..Default::default() });
    let name = arc.id.to_string();
    for kind in [Kind::EdgeClearance, Kind::TrackWidth] {
        assert!(report.violations.iter().any(|finding| finding.kind == kind && finding.items.contains(&name)), "missing {kind:?}: {report:?}");
    }
}

/// Dense long sweeps force both spatial indexes while retaining an exhaustive local oracle.
#[test]
fn indexed_arcs_keep_every_close_neighbor() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let target = view(&s).target;
    let mut arcs: Vec<_> =
        (0..272).map(|i| semicircle(i as u128 + 1, layers[(i as usize / 4) % 2], 100 * MM, 100 * MM, 25 * MM + i * 380_000)).collect();
    s.apply(SET_ARCS, &params(&s, &arcs)).unwrap();
    let q = s.clearance_query(target, 200_000).unwrap();
    let findings = |result: crate::board::clearance::Results| {
        result.decisions.into_iter().filter(|d| d.touches || d.clearance_violation).map(|d| (d.first, d.second)).collect::<Vec<_>>()
    };
    let exhaustive = findings(q.exhaustive_pairs());
    assert_eq!(findings(q.pairs()), exhaustive);
    assert!(exhaustive.len() >= 204);
    let probe = Contour::circular(&arcs[55]).unwrap();
    let candidates = q.candidates(&probe, &[arcs[55].layer]).unwrap();
    for (i, obstacle) in q.objects().iter().enumerate() {
        if obstacle.layers.contains(&arcs[55].layer) && probe.gap(&obstacle.contour) <= 200_000. {
            assert!(candidates.contains(&i), "missing {}", obstacle.name);
        }
    }

    let old = q.objects().iter().position(|obj| obj.name == arcs[55].id.to_string()).unwrap();
    let expected = q.probe(&probe, &[arcs[55].layer], Some(old)).unwrap();
    let overlay = q.overlay();
    let overlay_results = overlay.probe(&probe, &[arcs[55].layer], Some(crate::board::clearance::ObstacleId::Source(old))).unwrap();
    assert_eq!(
        overlay_results.decisions.iter().map(|d| (d.obstacle, d.gap_nm, d.clearance_violation)).collect::<Vec<_>>(),
        expected
            .decisions
            .iter()
            .map(|d| (crate::board::clearance::ObstacleId::Source(d.second), d.gap_nm, d.clearance_violation))
            .collect::<Vec<_>>(),
    );

    arcs[55].direction = Direction::Counterclockwise;
    s.apply(SET_ARCS, &params(&s, &arcs)).unwrap();
    let after = s.clearance_query(target, 200_000).unwrap();
    let region = crate::board::drc::dirty::DirtyRegion::between_geometry_edits(&q, &after).unwrap();
    assert_eq!(region.changed_indices(), &[old]);
    assert!(region.dirty_names().contains(&arcs[54].id.to_string()));
    assert!(!region.dirty_names().contains(&arcs[56].id.to_string()));
}
