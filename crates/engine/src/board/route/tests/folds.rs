//! Planned paths are simple: no leg doubles back, no corner turns by more than 90 degrees, and a
//! blocked route ends at its nearest point to the target (#1957).
use super::*;
use crate::board::geometry::segment_distance;

/// The example board as shipped.
fn dual_led() -> Session {
    let mut s = Session::default();
    s.open_snapshot(crate::persistence::decode_packed(include_bytes!("../../../../../../examples/dual-led.pc")).unwrap().project);
    s
}

/// A request at the board's preferred width between points in units of 0.1 mm. Side 0 is the front.
fn on_side(s: &Session, side: usize, posture: Posture, from: (i64, i64), to: (i64, i64)) -> Request {
    let at = |(x, y): (i64, i64)| p(x * 100_000, y * 100_000);
    let width_nm = view(s).effective_rules().values.preferred_track_width_nm;
    Request { layer: copper_layers(s)[side], posture, width_nm, ..request(s, at(from), at(to)) }
}

/// No corner turns by more than 90 degrees, and no two legs meet but neighbours at their corner.
fn assert_simple(points: &[Point]) {
    for corner in points.windows(3) {
        let (ax, ay) = (corner[1].x_nm - corner[0].x_nm, corner[1].y_nm - corner[0].y_nm);
        let (bx, by) = (corner[2].x_nm - corner[1].x_nm, corner[2].y_nm - corner[1].y_nm);
        assert!(i128::from(ax) * i128::from(bx) + i128::from(ay) * i128::from(by) >= 0, "turns back at {:?}: {points:?}", corner[1]);
    }
    let legs: Vec<_> = points.windows(2).collect();
    for (i, a) in legs.iter().enumerate() {
        for b in legs.iter().skip(i + 2) {
            assert!(segment_distance(a[0], a[1], b[0], b[1]) > 0., "{a:?} meets {b:?}: {points:?}");
        }
    }
}

/// The reported route retraced two legs on its way round a dead end. It now stops where the
/// copper ahead first blocks it.
#[test]
fn a_blocked_route_does_not_retrace_its_legs() {
    let mut s = dual_led();
    let request = on_side(&s, 1, Posture::Diagonal, (-90, 10), (-30, 10));
    let planned = plan(&s, &request);
    let Outcome::Blocked { last_legal } = planned.outcome else { panic!("{planned:?}") };
    assert_eq!(planned.points, [request.head, last_legal]);
    assert_eq!(planned.adjusted_target, Some(last_legal));
    assert_eq!(last_legal.y_nm, request.head.y_nm);
    assert!(last_legal.x_nm > request.head.x_nm && last_legal.x_nm < request.target.x_nm, "{planned:?}");
    // It names the copper just ahead of its end, not what stopped the walk on the far side of the
    // board: 10 µm further on, the route would break clearance to it.
    let blocker = planned.blocker.clone().unwrap();
    let clearance = view(&s).effective_rules().values.clearance_nm as f64;
    let ahead = Plan { points: vec![last_legal, p(last_legal.x_nm + 10_000, last_legal.y_nm)], ..planned.clone() };
    assert!(gap_to(&s, &planned, &blocker) >= clearance, "{planned:?}");
    assert!(gap_to(&s, &ahead, &blocker) < clearance, "{planned:?}");
    commit_and_agree(&mut s, &planned, request.layer, request.width_nm);
}

/// Every one of these routes doubled back, took a 45 degree hairpin or, in the last two, ended
/// farther from its target than it began. Blocked routes stay blocked and reached ones reached.
#[test]
fn planned_routes_are_simple_paths() {
    let s = dual_led();
    let (diagonal, orthogonal) = (Posture::Diagonal, Posture::Orthogonal);
    for (side, posture, from, to, reached) in [
        (0, diagonal, (-120, 41), (39, 19), false),
        (0, diagonal, (59, 55), (-103, 3), true),
        (0, orthogonal, (-74, -60), (-101, -6), false),
        (1, diagonal, (59, -68), (-75, -27), false),
        (1, diagonal, (-20, 36), (65, 75), false),
        (1, diagonal, (-5, -77), (7, 54), false),
        (0, diagonal, (9, -4), (56, -79), false),
        (1, orthogonal, (-22, 61), (-103, 44), false),
        (0, diagonal, (-19, 76), (-108, -72), false),
        (0, orthogonal, (-70, 1), (-39, -67), false),
    ] {
        let request = on_side(&s, side, posture, from, to);
        let planned = plan(&s, &request);
        assert_eq!(planned.outcome == Outcome::Reached, reached, "{from:?} {to:?}: {planned:?}");
        assert_posture(&planned, posture);
        assert_simple(&planned.points);
        let away = |a: Point, b: Point| segment_distance(request.target, request.target, a, b);
        if let Outcome::Blocked { last_legal } = planned.outcome {
            assert_eq!(planned.points.last(), Some(&last_legal));
            assert_eq!(planned.adjusted_target, Some(last_legal));
            // No point along any leg is nearer, but for rounding the end to whole nanometres.
            let end = away(last_legal, last_legal);
            assert!(planned.points.windows(2).all(|leg| end <= away(leg[0], leg[1]) + 1.), "{from:?} {to:?}: {planned:?}");
        }
        let mut committed = Session::default();
        committed.open_snapshot(s.snapshot().unwrap());
        commit_and_agree(&mut committed, &planned, request.layer, request.width_nm);
    }
}
