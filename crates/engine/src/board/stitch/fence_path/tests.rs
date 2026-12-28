use super::*;
use std::{
    future::Future,
    sync::atomic::Ordering,
    task::{Context, Poll, Waker},
};
use uuid::Uuid;

/// Poll `future` with a no-op waker until ready, returning its output and pending-poll count.
fn poll_to_completion<F: Future>(future: F) -> (F::Output, usize) {
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    let mut pending = 0usize;
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(output) => return (output, pending),
            Poll::Pending => pending += 1,
        }
    }
}

fn run<F: Future>(future: F) -> F::Output {
    poll_to_completion(future).0
}

fn point(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn line(start: (i64, i64), end: (i64, i64)) -> Leg {
    Leg::Line { start: point(start.0, start.1), end: point(end.0, end.1) }
}

#[test]
fn half_mm_offset_one_mm_pitch_follows_an_l_within_one_nm() -> Result<(), CommandError> {
    let legs = [line((0, 0), (3_000_000, 0)), line((3_000_000, 0), (3_000_000, 3_000_000))];
    assert_eq!(
        row(&legs, 500_000.0, 1_000_000, 32)?,
        [
            point(0, 500_000),
            point(1_000_000, 500_000),
            point(2_000_000, 500_000),
            point(2_500_000, 1_000_000),
            point(2_500_000, 2_000_000),
            point(2_500_000, 3_000_000)
        ]
    );
    let outside = row(&legs, -500_000.0, 1_000_000, 32)?;
    assert_eq!(outside.len(), 7);
    for (got, expected) in outside.into_iter().zip([
        point(0, -500_000),
        point(1_000_000, -500_000),
        point(2_000_000, -500_000),
        point(3_000_000, -500_000),
        point(3_500_000, 214_602),
        point(3_500_000, 1_214_602),
        point(3_500_000, 2_214_602),
    ]) {
        assert!(got.x_nm.abs_diff(expected.x_nm) <= 1 && got.y_nm.abs_diff(expected.y_nm) <= 1, "{got:?} != {expected:?}");
    }
    Ok(())
}

#[test]
fn rows_follow_exact_arcs_in_both_orders_and_reject_collapsed_radii() -> Result<(), CommandError> {
    let arc = ArcTrack {
        id: Uuid::from_u128(1),
        layer: Uuid::from_u128(2),
        width_nm: 200_000,
        center: point(0, 0),
        start: point(2_000_000, 0),
        end: point(0, 2_000_000),
        direction: Direction::Clockwise,
    };
    let forward = [Leg::arc(&arc, false)?];
    let reverse = [Leg::arc(&arc, true)?];
    let stations = row(&forward, 500_000.0, 1_000_000, 32)?;
    assert_eq!(stations.first(), Some(&point(1_500_000, 0)));
    assert_eq!(row(&reverse, -500_000.0, 1_000_000, 32)?.first(), Some(&point(0, 1_500_000)));
    assert_eq!(stations.len(), 3);
    assert!(stations.iter().all(|p| ((p.x_nm as f64).hypot(p.y_nm as f64) - 1_500_000.0).abs() <= 1.0));
    assert!(row(&forward, 2_000_000.0, 1_000_000, 32).is_err());
    Ok(())
}

#[test]
fn sharp_inner_arc_joins_solve_analytically_and_reject_impossible_corners() -> Result<(), CommandError> {
    // Line along +X into a clockwise quarter arc whose start tangent points +Y (90-degree inner turn).
    let arc = ArcTrack {
        id: Uuid::from_u128(10),
        layer: Uuid::from_u128(2),
        width_nm: 200_000,
        center: point(0, 0),
        start: point(4_000_000, 0),
        end: point(0, 4_000_000),
        direction: Direction::Clockwise,
    };
    // Incoming line from (0, 0) -> (4, 0), followed by arc (4, 0) -> (0, 4) centered at (0, 0).
    // At (4, 0), line tangent is (+1, 0), arc start tangent is (0, +1): +90-degree turn (right side is inside).
    let line_arc = [line((0, 0), (4_000_000, 0)), Leg::arc(&arc, false)?];
    let inner = row(&line_arc, 500_000.0, 1_000_000, 64)?;
    // Offset line is y = 500_000; offset arc has radius 3_500_000 centered at (0, 0).
    // Exact intersection: x = sqrt(3.5^2 - 0.5^2) = sqrt(12) mm = 3_464_101.615 nm.
    assert!(inner.len() >= 7);
    assert_eq!(inner[0], point(0, 500_000));
    assert_eq!(inner[3], point(3_000_000, 500_000));
    // Every station on the trimmed arc lies on circle radius 3_500_000 within 1 nm.
    for p in &inner[4..] {
        let r = (p.x_nm as f64).hypot(p.y_nm as f64);
        assert!((r - 3_500_000.0).abs() <= 1.0, "arc station {p:?} off radius 3_500_000 (got {r})");
    }
    // Outside row (left side, -500_000) wraps with a circular fillet of radius 500_000 around (4, 0).
    let outer = row(&line_arc, -500_000.0, 1_000_000, 64)?;
    assert_eq!(outer[0], point(0, -500_000));
    assert_eq!(outer[4], point(4_000_000, -500_000));

    // Reversed chain exercises the symmetric Arc -> Line sharp inner corner.
    let arc_line = reverse_chain(&line_arc);
    let rev_inner = row(&arc_line, -500_000.0, 1_000_000, 64)?;
    assert_eq!(rev_inner[0], point(0, 3_500_000));
    assert!(rev_inner.last().unwrap().y_nm == 500_000);

    // Two arcs meeting at a sharp inner corner (circle-circle intersection).
    let arc_b = ArcTrack {
        id: Uuid::from_u128(11),
        layer: Uuid::from_u128(2),
        width_nm: 200_000,
        center: point(4_000_000, -4_000_000),
        start: point(0, -4_000_000),
        end: point(4_000_000, 0),
        direction: Direction::Counterclockwise,
    };
    // arc_b ends at (4, 0) moving +X; arc starts at (4, 0) moving +Y -> 90-degree inner turn on +offset.
    let arc_arc = [Leg::arc(&arc_b, false)?, Leg::arc(&arc, false)?];
    let aa_inner = row(&arc_arc, 500_000.0, 1_000_000, 64)?;
    assert!(aa_inner.len() >= 8);

    // Offset larger than what keeps both trimmed legs positive is cleanly refused.
    assert!(row(&line_arc, 3_900_000.0, 1_000_000, 64).is_err());
    Ok(())
}

#[test]
fn pair_rows_face_out_and_disconnected_or_capped_paths_refuse() -> Result<(), CommandError> {
    let canceled = AtomicBool::new(false);
    let a = [line((0, 0), (3_000_000, 0))];
    let b = [line((0, 300_000), (3_000_000, 300_000))];
    let reversed = [line((3_000_000, 300_000), (0, 300_000))];
    assert_eq!(run(outer_sides(&a, &b, &canceled))?, (-1.0, 1.0));
    assert!(run(outer_sides(&a, &reversed, &canceled)).is_err());
    let (aligned, signs) = run(align_pair_legs(&a, &reversed, &canceled))?;
    assert_eq!(signs, (-1.0, 1.0));
    assert_eq!(aligned[0].ends(), (point(0, 300_000), point(3_000_000, 300_000)));
    run(validate_pair_sites(&a, &aligned, &row(&aligned, signs.1 * 500_000.0, 1_000_000, 32)?, &canceled))?;
    assert!(row(&[a[0], b[0]], 500_000.0, 1_000_000, 32).is_err());
    assert!(matches!(row(&a, 500_000.0, 1, 3), Err(CommandError::CapExceeded(_))));
    Ok(())
}

#[test]
fn resolve_chain_auto_orients_mixed_track_directions_and_rejects_gaps() -> Result<(), CommandError> {
    let layer = Uuid::from_u128(1);
    let t1 = Track { id: Uuid::from_u128(10), layer, start: point(3_000_000, 0), end: point(0, 0), width_nm: 200_000, locked: false };
    let t2 = Track { id: Uuid::from_u128(11), layer, start: point(3_000_000, 3_000_000), end: point(3_000_000, 0), width_nm: 200_000, locked: false };
    let t3 = Track { id: Uuid::from_u128(12), layer, start: point(9_000_000, 0), end: point(10_000_000, 0), width_nm: 200_000, locked: false };
    let tracks = vec![t1, t2, t3];
    let chain = resolve_chain(&tracks, &[], &[Uuid::from_u128(10), Uuid::from_u128(11)])?;
    assert_eq!(chain[0].ends(), (point(0, 0), point(3_000_000, 0)));
    assert_eq!(chain[1].ends(), (point(3_000_000, 0), point(3_000_000, 3_000_000)));
    assert!(resolve_chain(&tracks, &[], &[Uuid::from_u128(10), Uuid::from_u128(12)]).is_err());
    assert!(matches!(resolve_chain(&tracks, &[], &[Uuid::from_u128(99)]), Err(CommandError::NotFound(_))));
    Ok(())
}

#[test]
fn outward_row_cannot_reenter_a_folded_pair() -> Result<(), CommandError> {
    let canceled = AtomicBool::new(false);
    let chain = |points: [(i64, i64); 6]| {
        let points = points.map(|(x, y)| (x * 1_000_000, y * 1_000_000));
        points.windows(2).map(|w| line(w[0], w[1])).collect::<Vec<_>>()
    };
    let positive = chain([(0, 0), (0, 18), (-20, 18), (-20, 42), (10, 42), (10, 0)]);
    let negative = chain([(2, 0), (2, 20), (-18, 20), (-18, 40), (8, 40), (8, 0)]);
    let (aligned, (_, sign)) = run(align_pair_legs(&positive, &negative, &canceled))?;
    let sites = row(&aligned, sign * 7_000_000.0, 1_000_000, 256)?;
    let inside = point(9_000_000, 5_000_000);
    assert!(sites.contains(&inside));
    assert!(run(validate_pair_sites(&positive, &aligned, &[inside], &canceled)).is_err());
    assert!(run(validate_pair_sites(&positive, &aligned, &sites, &canceled)).is_err());
    run(validate_pair_sites(&positive, &aligned, &[point(7_000_000, 5_000_000)], &canceled))
}

#[test]
fn curved_corridor_includes_both_arcs_and_closing_links() -> Result<(), CommandError> {
    let canceled = AtomicBool::new(false);
    let arc = |radius: i64| {
        let geometry = ArcGeometry::from_stroke(point(0, 0), point(-radius, 0), point(radius, 0), Direction::Clockwise, 150_000)
            .map_err(CommandError::InvalidParams)?;
        Ok::<_, CommandError>([Leg::Arc { geometry, reverse: false }])
    };
    let a = arc(4_000_000)?;
    let b = arc(2_000_000)?;
    for site in [point(0, -3_000_000), point(0, -4_000_000), point(0, -2_000_000), point(3_000_000, 0), point(-3_000_000, 0)] {
        assert!(run(validate_pair_sites(&a, &b, &[site], &canceled)).is_err());
    }
    run(validate_pair_sites(&a, &b, &[point(0, -1_000_000), point(0, -5_000_000), point(0, 3_000_000)], &canceled))
}

#[test]
fn pair_rejects_double_crossover_despite_matching_endpoints() {
    let canceled = AtomicBool::new(false);
    let positive = [line((0, 0), (12_000_000, 0))];
    let points = [(0, 2), (2, 2), (4, -2), (8, -2), (10, 2), (12, 2)].map(|(x, y)| (x * 1_000_000, y * 1_000_000));
    let negative: Vec<_> = points.windows(2).map(|w| line(w[0], w[1])).collect();
    assert!(run(align_pair_legs(&positive, &negative, &canceled)).is_err());
    assert!(run(align_pair_legs(&positive, &reverse_chain(&negative), &canceled)).is_err());
}

#[test]
fn pair_rejects_interior_arc_crossover() -> Result<(), CommandError> {
    let canceled = AtomicBool::new(false);
    // The upper semicircle dips across the straight member twice between parallel feeds.
    let arc = ArcTrack {
        id: Uuid::from_u128(1),
        layer: Uuid::from_u128(2),
        width_nm: 150_000,
        center: point(6_000_000, 2_000_000),
        start: point(2_000_000, 2_000_000),
        end: point(10_000_000, 2_000_000),
        direction: Direction::Clockwise,
    };
    let positive = [line((0, 0), (12_000_000, 0))];
    let negative = [line((0, 2_000_000), (2_000_000, 2_000_000)), Leg::arc(&arc, false)?, line((10_000_000, 2_000_000), (12_000_000, 2_000_000))];
    assert!(run(align_pair_legs(&positive, &negative, &canceled)).is_err());
    Ok(())
}

/// Pair contact checks (both adjacent and non-adjacent) and site-winding checks yield in bounded
/// batches and honor cancellation across contact loops, reversed-chain retry, and winding loops.
#[test]
fn pair_geometry_validation_yields_and_cancels_cooperatively() -> Result<(), CommandError> {
    let semicircle = |radius: f64, segments: usize| -> Result<Vec<Leg>, CommandError> {
        let mut pts = Vec::with_capacity(segments + 1);
        for i in 0..=segments {
            let angle = PI * (i as f64) / (segments as f64);
            pts.push(point((radius * angle.cos()).round() as i64, (radius * angle.sin()).round() as i64));
        }
        // Keep the last arc exactly on radius (3116² + 237² = 3125²). Otherwise a
        // rounded penultimate point can make its end retrace the radial closing link.
        let unit = radius as i64 / 3125;
        pts[segments - 1] = point(-3116 * unit, 237 * unit);
        pts.windows(2)
            .map(|w| {
                let geometry =
                    ArcGeometry::from_stroke(point(0, 0), w[0], w[1], Direction::Clockwise, 150_000).map_err(CommandError::InvalidParams)?;
                Ok(Leg::Arc { geometry, reverse: false })
            })
            .collect()
    };
    // 24 arcs per member => 50-edge boundary => 1225 pair contact checks (> 38 batches).
    let inner = semicircle(8_000_000.0, 24)?;
    let outer = semicircle(10_000_000.0, 24)?;
    let never_canceled = AtomicBool::new(false);

    let (signs, contact_polls) = poll_to_completion(outer_sides(&inner, &outer, &never_canceled));
    let signs = signs?;
    let expected_contact_pairs = (50 * 49) / 2;
    assert_eq!(contact_polls, (expected_contact_pairs - 1) / PAIR_CONTACT_PAIRS_PER_UNIT);
    assert!(contact_polls >= 30);

    // Mid-flight cancellation during contact validation aborts on the very next poll.
    let cancel_contact = AtomicBool::new(false);
    let mut contact_work = std::pin::pin!(outer_sides(&inner, &outer, &cancel_contact));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(matches!(contact_work.as_mut().poll(&mut cx), Poll::Pending));
    cancel_contact.store(true, Ordering::Release);
    assert!(matches!(
        contact_work.as_mut().poll(&mut cx),
        Poll::Ready(Err(CommandError::Unavailable(msg))) if msg.contains("canceled")
    ));

    // Mid-flight cancellation during reversed-chain fallback in `align_pair_legs` must surface
    // cancellation rather than masking it with the forward orientation error.
    let reversed_outer = reverse_chain(&outer);
    let cancel_align = AtomicBool::new(false);
    let mut align_work = std::pin::pin!(align_pair_legs(&inner, &reversed_outer, &cancel_align));
    assert!(matches!(align_work.as_mut().poll(&mut cx), Poll::Pending));
    assert!(matches!(align_work.as_mut().poll(&mut cx), Poll::Pending));
    cancel_align.store(true, Ordering::Release);
    assert!(matches!(
        align_work.as_mut().poll(&mut cx),
        Poll::Ready(Err(CommandError::Unavailable(msg))) if msg.contains("canceled")
    ));

    // Winding validation over sampled outward sites also yields in bounded batches and cancels cleanly.
    let sites = row(&outer, signs.1 * 500_000.0, 1_500_000, 64)?;
    assert!(sites.len() >= 15);
    let (winding_result, winding_polls) = poll_to_completion(validate_pair_sites(&inner, &outer, &sites, &never_canceled));
    winding_result?;
    let expected_winding_checks = sites.len() * 50;
    assert_eq!(winding_polls, (expected_winding_checks - 1) / PAIR_WINDING_CHECKS_PER_UNIT);
    assert!(winding_polls >= 10);

    // Even a single site must yield within a long boundary. The last of 66 edges is
    // the closing link through this point, so resuming must still reject the touch.
    let long_inner = semicircle(8_000_000.0, 32)?;
    let long_outer = semicircle(10_000_000.0, 32)?;
    let on_link = [point(9_000_000, 0)];
    let (touch, pending) = poll_to_completion(validate_pair_sites(&long_inner, &long_outer, &on_link, &never_canceled));
    assert_eq!(pending, 1);
    assert!(matches!(touch, Err(CommandError::InvalidParams(msg)) if msg.contains("touches the pair boundary")));

    let cancel_winding = AtomicBool::new(false);
    let mut winding_work = std::pin::pin!(validate_pair_sites(&long_inner, &long_outer, &on_link, &cancel_winding));
    assert!(matches!(winding_work.as_mut().poll(&mut cx), Poll::Pending));
    cancel_winding.store(true, Ordering::Release);
    assert!(matches!(
        winding_work.as_mut().poll(&mut cx),
        Poll::Ready(Err(CommandError::Unavailable(msg))) if msg.contains("canceled")
    ));
    Ok(())
}

fn make_arc(center: (i64, i64), start: (i64, i64), end: (i64, i64), direction: Direction) -> Result<Leg, CommandError> {
    let geometry = ArcGeometry::from_stroke(point(center.0, center.1), point(start.0, start.1), point(end.0, end.1), direction, 150_000)
        .map_err(CommandError::InvalidParams)?;
    Ok(Leg::Arc { geometry, reverse: false })
}

#[test]
fn pair_accepts_exact_shared_joints_near_tangency() -> Result<(), CommandError> {
    let canceled = AtomicBool::new(false);
    let r = 300_000_000;
    let h = 12_000;
    let joint = (r, h);
    // Both supporting lines/circles meet at (r, ±h). Reconstructing +h from hypot(r, h)
    // shifts it into the strip by more than JOIN_EPSILON_NM, but only the joint is shared.
    let arc = make_arc((0, 0), joint, (h, r), Direction::Clockwise)?;
    let link = line((r, h + 40_000_000), joint);
    assert!(!adjacent_touches(link, arc));
    assert!(!adjacent_touches(arc.reversed(), link.reversed()));
    let straight = line((r, h + 40_000_000), (260_000_000, h + 340_000_000));
    assert_eq!(run(outer_sides(&[arc], &[straight], &canceled))?, (1.0, -1.0));
    assert_eq!(run(outer_sides(&[arc.reversed()], &[straight.reversed()], &canceled))?, (-1.0, 1.0));

    let first = make_arc((0, 0), (h, r), joint, Direction::Counterclockwise)?;
    let second = make_arc((2 * r, 0), joint, (2 * r - h, r), Direction::Counterclockwise)?;
    assert!(!adjacent_touches(first, second));
    assert!(!adjacent_touches(second.reversed(), first.reversed()));
    let a = [first, second];
    let b = [line((h, 340_000_000), (2 * r - h, 340_000_000))];
    assert_eq!(run(outer_sides(&a, &b, &canceled))?, (-1.0, 1.0));
    assert_eq!(run(outer_sides(&reverse_chain(&a), &reverse_chain(&b), &canceled))?, (1.0, -1.0));
    Ok(())
}

#[test]
fn pair_rejects_contacts_near_a_projected_arc_end() -> Result<(), CommandError> {
    let canceled = AtomicBool::new(false);
    let r = 5_000_000;
    let joint = (r - 1, 0);
    let first = make_arc((0, 0), (0, r), joint, Direction::Counterclockwise)?;
    // The circular end (r, 0) is 1 nm from the authored joint. The sloped line and
    // the arc cross within 1e-5 nm of that projection; the horizontal line retraces it.
    for next in
        [line(joint, (joint.0 + r, 1)), line(joint, (joint.0 + r, 0)), make_arc((joint.0, r), joint, (7_999_999, 1_000_000), Direction::Clockwise)?]
    {
        assert!(adjacent_touches(first, next));
        assert!(adjacent_touches(next.reversed(), first.reversed()));
        let a = [first, next];
        let b = [line((0, 2 * r), (next.ends().1.x_nm, 2 * r))];
        assert!(run(outer_sides(&a, &b, &canceled)).is_err());
        assert!(run(outer_sides(&reverse_chain(&a), &reverse_chain(&b), &canceled)).is_err());
    }
    // Two rounded ends can retrace the same link, or the second sweep can cut the
    // first link at x = joint.x + sqrt(7) - 2 without hitting the first sweep.
    let overlap = make_arc((0, 0), (0, -r), joint, Direction::Clockwise)?.reversed();
    let cut = make_arc((joint.0 - 2, -1), (joint.0, -3), joint, Direction::Clockwise)?.reversed();
    for next in [overlap, cut] {
        assert!(adjacent_touches(first, next));
        assert!(adjacent_touches(next.reversed(), first.reversed()));
    }
    // Mirroring the continuations puts the nearby roots outside the first sweep.
    let departing_line = line(joint, (joint.0 + r, -1));
    let departing_arc = make_arc((joint.0, -r), joint, (7_999_999, -1_000_000), Direction::Counterclockwise)?;
    for next in [departing_line, departing_arc] {
        assert!(!adjacent_touches(first, next));
        assert!(!adjacent_touches(next.reversed(), first.reversed()));
    }

    // Preceding line or arc joining at the arc's exact start (0, r) can still cross the
    // interior of the opposite off-circle end link (r - 1, 0)..(r, 0).
    let start_joint = (0, r);
    let far_line = line((2 * r - 1, -r), start_joint);
    let far_arc = make_arc((-r, 1 - r), start_joint, (r - 1, 1 - 2 * r), Direction::Counterclockwise)?.reversed();
    for (prev, py) in [(far_line, -r), (far_arc, 1 - 2 * r)] {
        assert!(adjacent_touches(prev, first));
        assert!(adjacent_touches(first.reversed(), prev.reversed()));
        let a = [prev, first];
        let b = [
            line((15_000_000, py), (15_000_000, 10_000_000)),
            line((15_000_000, 10_000_000), (-5_000_000, 10_000_000)),
            line((-5_000_000, 10_000_000), (-5_000_000, -2_000_000)),
        ];
        assert!(run(outer_sides(&a, &b, &canceled)).is_err());
        assert!(run(outer_sides(&reverse_chain(&a), &reverse_chain(&b), &canceled)).is_err());
    }
    Ok(())
}

#[test]
fn pair_distinguishes_crossings_from_departures_at_translated_oblique_joints() -> Result<(), CommandError> {
    let canceled = AtomicBool::new(false);
    for shift in [0, 600_000_000, -600_000_000] {
        let at = |x: i64, y: i64| (shift + x, shift + y);
        let joint = at(3_000_000, 4_000_000);
        let first = make_arc(at(0, 0), at(0, 5_000_001), joint, Direction::Counterclockwise)?;
        // The circular end is 1 nm beyond the joint. These lines straddle its ray
        // (3 dy - 4 dx = ±1); the arcs leave along it but bend to opposite sides.
        let crossing_line = line(joint, at(17_999_999, 23_999_999));
        let departing_line = line(joint, at(18_000_001, 24_000_001));
        let crossing_arc = make_arc(at(-77_000_000, 64_000_000), joint, at(16_600_000, 28_800_000), Direction::Clockwise)?;
        let departing_arc = make_arc(at(83_000_000, -56_000_000), joint, at(23_000_000, 24_000_000), Direction::Counterclockwise)?;
        for (next, crosses) in [(crossing_line, true), (departing_line, false), (crossing_arc, true), (departing_arc, false)] {
            assert_eq!(adjacent_touches(first, next), crosses);
            assert_eq!(adjacent_touches(next.reversed(), first.reversed()), crosses);
            let a = [first, next];
            let b = [line(at(0, 40_000_000), (next.ends().1.x_nm, shift + 40_000_000))];
            assert_eq!(run(outer_sides(&a, &b, &canceled)).is_err(), crosses);
            assert_eq!(run(outer_sides(&reverse_chain(&a), &reverse_chain(&b), &canceled)).is_err(), crosses);
        }
    }
    Ok(())
}

#[test]
fn adjacent_sweep_uses_the_exact_side_of_nearly_parallel_rays() -> Result<(), CommandError> {
    // Even a local f64 cross product loses this unit determinant between large vectors.
    let r = 300_000_000;
    let joint = (r, r + 1);
    for direction in [Direction::Counterclockwise, Direction::Clockwise] {
        let arc = make_arc((0, 0), (-r - 1, r + 1), joint, direction)?;
        for sign in [-1, 1] {
            let next = line(joint, (2 * r - sign, 2 * r + 2 - sign));
            let crosses = (sign > 0) == (direction == Direction::Counterclockwise);
            assert_eq!(adjacent_touches(arc, next), crosses);
            assert_eq!(adjacent_touches(next.reversed(), arc.reversed()), crosses);
        }
    }
    Ok(())
}

/// Adjacent pair-boundary curves may share only their joint; additional intersections between
/// line-arc, arc-arc, closing-link, or folded-back curves are rejected while valid corners pass.
#[test]
fn pair_rejects_adjacent_curve_intersections_beyond_shared_endpoint() -> Result<(), CommandError> {
    let canceled = AtomicBool::new(false);

    // Adjacent line-arc recrossing on member A: line (-10, 4) -> (3, 4) meets CW arc centered at
    // (0, 0) from (3, 4) to (0, -5) at their joint (3, 4) and again at (-3, 4).
    let line_arc_a =
        [line((-10_000_000, 4_000_000), (3_000_000, 4_000_000)), make_arc((0, 0), (3_000_000, 4_000_000), (0, -5_000_000), Direction::Clockwise)?];
    let straight_b = [line((-10_000_000, 10_000_000), (10_000_000, 10_000_000))];
    assert!(run(outer_sides(&line_arc_a, &straight_b, &canceled)).is_err());
    assert!(run(align_pair_legs(&line_arc_a, &straight_b, &canceled)).is_err());
    assert!(run(align_pair_legs(&straight_b, &line_arc_a, &canceled)).is_err());

    // Adjacent arc-arc recrossing on member A: both CCW arcs share (-3, 4) and cross again at (3, 4).
    let arc_arc_a = [
        make_arc((0, 8_000_000), (5_000_000, 8_000_000), (-3_000_000, 4_000_000), Direction::Counterclockwise)?,
        make_arc((0, 0), (-3_000_000, 4_000_000), (5_000_000, 0), Direction::Counterclockwise)?,
    ];
    let vertical_b = [line((10_000_000, 8_000_000), (10_000_000, 0))];
    assert!(adjacent_touches(arc_arc_a[0], arc_arc_a[1]));
    assert!(adjacent_touches(arc_arc_a[1].reversed(), arc_arc_a[0].reversed()));
    assert!(run(outer_sides(&arc_arc_a, &vertical_b, &canceled)).is_err());
    assert!(run(outer_sides(&reverse_chain(&arc_arc_a), &reverse_chain(&vertical_b), &canceled)).is_err());
    assert!(run(align_pair_legs(&arc_arc_a, &vertical_b, &canceled)).is_err());

    // Rounded off-circle joint (1 nm inside the circle): an outward line still crosses the arc
    // sweep even though the perpendicular foot is behind the joint (t_closest < 0).
    let off_circle_arc = make_arc((0, 0), (0, 5_000_000), (4_999_999, 0), Direction::Counterclockwise)?;
    let off_circle_line = line((4_999_999, 0), (5_000_999, 5_000_000));
    assert!(adjacent_touches(off_circle_arc, off_circle_line));
    assert!(adjacent_touches(off_circle_line.reversed(), off_circle_arc.reversed()));
    let off_circle_line_a = [off_circle_arc, off_circle_line];
    let off_circle_line_b = [line((0, 10_000_000), (5_000_999, 10_000_000))];
    assert!(run(outer_sides(&off_circle_line_a, &off_circle_line_b, &canceled)).is_err());
    assert!(run(align_pair_legs(&off_circle_line_a, &off_circle_line_b, &canceled)).is_err());
    let rev_line_a = reverse_chain(&off_circle_line_a);
    let rev_line_b = reverse_chain(&off_circle_line_b);
    assert!(run(outer_sides(&rev_line_a, &rev_line_b, &canceled)).is_err());
    assert!(run(align_pair_legs(&rev_line_a, &rev_line_b, &canceled)).is_err());

    // Rounded off-circle joint between two CCW arcs: the sole on-sweep circle intersection is
    // nearer the joint than the off-sweep root, yet still thousands of nm away from the joint.
    let off_circle_arc_2 = make_arc((9_999_999, -1_000), (4_999_999, 0), (10_000_999, 4_999_000), Direction::Counterclockwise)?;
    assert!(adjacent_touches(off_circle_arc, off_circle_arc_2));
    assert!(adjacent_touches(off_circle_arc_2.reversed(), off_circle_arc.reversed()));
    let off_circle_arc_a = [off_circle_arc, off_circle_arc_2];
    let off_circle_arc_b = [line((0, 10_000_000), (10_000_999, 10_000_000))];
    assert!(run(outer_sides(&off_circle_arc_a, &off_circle_arc_b, &canceled)).is_err());
    assert!(run(align_pair_legs(&off_circle_arc_a, &off_circle_arc_b, &canceled)).is_err());

    // Unequal-radius adjacent CW arcs (~300 mm and ~0.2 mm) sharing (300_000_000, 5_000) and
    // recrossing 10_000 nm away at (300_000_000, -5_000) in both traversal orders.
    let large_arc = make_arc((0, 0), (-5_000, -300_000_000), (300_000_000, 5_000), Direction::Clockwise)?;
    let small_arc = make_arc((300_200_000, 0), (300_000_000, 5_000), (300_205_000, -200_000), Direction::Clockwise)?;
    assert!(adjacent_touches(large_arc, small_arc));
    assert!(adjacent_touches(small_arc.reversed(), large_arc.reversed()));
    let unequal_a = [large_arc, small_arc];
    let unequal_b = [line((-5_000, 10_000_000), (300_205_000, 10_000_000))];
    assert!(run(outer_sides(&unequal_a, &unequal_b, &canceled)).is_err());
    assert!(run(align_pair_legs(&unequal_a, &unequal_b, &canceled)).is_err());
    let rev_unequal_a = reverse_chain(&unequal_a);
    let rev_unequal_b = reverse_chain(&unequal_b);
    assert!(run(outer_sides(&rev_unequal_a, &rev_unequal_b, &canceled)).is_err());
    assert!(run(align_pair_legs(&rev_unequal_a, &rev_unequal_b, &canceled)).is_err());

    // Sub-ulp off-circle joint (|J|² = R² - 9, so hypot(J) rounds to R in f64): both a tangent
    // line and a reversed equal-radius arc still intersect 3 nm beyond J on the sweep(s).
    let sub_ulp_r = 450_000_005;
    let sub_ulp_j = (450_000_004, 30_000);
    let sub_ulp_d = (-30_000, 450_000_004);
    let sub_ulp_arc = make_arc((0, 0), (0, sub_ulp_r), sub_ulp_j, Direction::Counterclockwise)?;
    let sub_ulp_line = line(sub_ulp_j, (sub_ulp_j.0 + sub_ulp_d.0, sub_ulp_j.1 + sub_ulp_d.1));
    assert!(adjacent_touches(sub_ulp_arc, sub_ulp_line));
    assert!(adjacent_touches(sub_ulp_line.reversed(), sub_ulp_arc.reversed()));
    let sub_ulp_line_a = [sub_ulp_arc, sub_ulp_line];
    let sub_ulp_line_b = [line((0, 490_000_005), (410_000_005, 530_000_005))];
    assert!(run(outer_sides(&sub_ulp_line_a, &sub_ulp_line_b, &canceled)).is_err());
    assert!(run(outer_sides(&reverse_chain(&sub_ulp_line_a), &reverse_chain(&sub_ulp_line_b), &canceled)).is_err());

    let sub_ulp_c2 = (2 * sub_ulp_j.0, 2 * sub_ulp_j.1);
    let sub_ulp_arc2 = make_arc(sub_ulp_c2, (sub_ulp_c2.0, sub_ulp_c2.1 + sub_ulp_r), sub_ulp_j, Direction::Clockwise)?.reversed();
    assert!(adjacent_touches(sub_ulp_arc, sub_ulp_arc2));
    assert!(adjacent_touches(sub_ulp_arc2.reversed(), sub_ulp_arc.reversed()));
    let sub_ulp_arc_a = [sub_ulp_arc, sub_ulp_arc2];
    let sub_ulp_arc_b = [line((0, 490_000_005), (sub_ulp_c2.0, 490_000_005))];
    assert!(run(outer_sides(&sub_ulp_arc_a, &sub_ulp_arc_b, &canceled)).is_err());
    assert!(run(outer_sides(&reverse_chain(&sub_ulp_arc_a), &reverse_chain(&sub_ulp_arc_b), &canceled)).is_err());

    // Closing link recrossing an adjacent arc at the end joint (`j == i + 1`).
    let end_link_a = [
        line((10_000_000, 4_000_000), (3_000_000, 4_000_000)),
        make_arc((0, 0), (3_000_000, 4_000_000), (4_000_000, 3_000_000), Direction::Clockwise)?,
    ];
    let end_link_b = [line((10_000_000, -10_000_000), (3_000_000, -10_000_000))];
    assert!(run(outer_sides(&end_link_a, &end_link_b, &canceled)).is_err());

    // Closing link recrossing an adjacent arc at the wrap-around start joint (`i == 0, j == last`).
    let start_link_a = [
        make_arc((0, 0), (4_000_000, 3_000_000), (3_000_000, 4_000_000), Direction::Counterclockwise)?,
        line((3_000_000, 4_000_000), (10_000_000, 4_000_000)),
    ];
    let start_link_b = [line((3_000_000, -10_000_000), (10_000_000, -10_000_000))];
    assert!(run(outer_sides(&start_link_a, &start_link_b, &canceled)).is_err());

    // Direct adjacent contact predicates: fold-backs and concentric overlaps reject; smooth and sharp corners pass.
    assert!(adjacent_touches(line((0, 0), (5_000_000, 0)), line((5_000_000, 0), (2_000_000, 0))));
    assert!(!adjacent_touches(line((0, 0), (5_000_000, 0)), line((5_000_000, 0), (10_000_000, 0))));
    assert!(!adjacent_touches(line((0, 0), (5_000_000, 0)), line((5_000_000, 0), (5_000_000, 5_000_000))));

    let q1_cw = make_arc((0, 0), (5_000_000, 0), (0, 5_000_000), Direction::Clockwise)?;
    let q1_ccw = make_arc((0, 0), (0, 5_000_000), (5_000_000, 0), Direction::Counterclockwise)?;
    assert!(adjacent_touches(q1_cw, q1_ccw));
    let q2_cw = make_arc((0, 0), (0, 5_000_000), (-5_000_000, 0), Direction::Clockwise)?;
    assert!(!adjacent_touches(q1_cw, q2_cw));
    let wrap_cw = make_arc((0, 0), (0, 5_000_000), (3_000_000, 4_000_000), Direction::Clockwise)?;
    assert!(adjacent_touches(q1_cw, wrap_cw));

    // Smooth tangent line-arc continuation and S-curve arc-arc continuation remain valid.
    let smooth_a = [
        line((0, 0), (4_000_000, 0)),
        make_arc((4_000_000, 4_000_000), (4_000_000, 0), (8_000_000, 4_000_000), Direction::Clockwise)?,
        make_arc((12_000_000, 4_000_000), (8_000_000, 4_000_000), (12_000_000, 8_000_000), Direction::Counterclockwise)?,
        line((12_000_000, 8_000_000), (16_000_000, 8_000_000)),
    ];
    let smooth_b = [
        line((0, 1_000_000), (4_000_000, 1_000_000)),
        make_arc((4_000_000, 4_000_000), (4_000_000, 1_000_000), (7_000_000, 4_000_000), Direction::Clockwise)?,
        make_arc((12_000_000, 4_000_000), (7_000_000, 4_000_000), (12_000_000, 9_000_000), Direction::Counterclockwise)?,
        line((12_000_000, 9_000_000), (16_000_000, 9_000_000)),
    ];
    assert_eq!(run(outer_sides(&smooth_a, &smooth_b, &canceled))?, (-1.0, 1.0));
    Ok(())
}

#[test]
fn pair_distinguishes_separated_concentric_arcs_from_coincident_overlaps() -> Result<(), CommandError> {
    let canceled = AtomicBool::new(false);
    let joint = (5_000_000, 0);
    // Concentric sweeps with distinct radii (1 nm apart) share only the authored joint via
    // a1's radial end link even when their sweeps sum to a full turn or reverse direction.
    let a1 = make_arc((0, 0), (0, 5_000_001), joint, Direction::Counterclockwise)?;
    let a2 = make_arc((0, 0), joint, (0, 5_000_000), Direction::Counterclockwise)?;
    let b = [make_arc((0, 0), (6_000_000, 8_000_000), (-6_000_000, 8_000_000), Direction::Counterclockwise)?];
    assert!(!adjacent_touches(a1, a2));
    assert!(!adjacent_touches(a2.reversed(), a1.reversed()));
    let a = [a1, a2];
    assert_eq!(run(outer_sides(&a, &b, &canceled))?, (-1.0, 1.0));
    assert_eq!(run(outer_sides(&reverse_chain(&a), &reverse_chain(&b), &canceled))?, (1.0, -1.0));
    assert_eq!(run(align_pair_legs(&a, &b, &canceled))?.1, (-1.0, 1.0));
    assert_eq!(run(align_pair_legs(&a, &reverse_chain(&b), &canceled))?.1, (-1.0, 1.0));

    let a2_cw = make_arc((0, 0), joint, (0, 5_000_000), Direction::Clockwise)?;
    assert!(!adjacent_touches(a1, a2_cw));
    assert!(!adjacent_touches(a2_cw.reversed(), a1.reversed()));

    // Coincident radii still refuse full-turn wraparound and reversals.
    let same_a1 = make_arc((0, 0), (0, 5_000_000), joint, Direction::Counterclockwise)?;
    assert!(adjacent_touches(same_a1, a2));
    assert!(adjacent_touches(a2.reversed(), same_a1.reversed()));
    let same_a = [same_a1, a2];
    assert!(run(outer_sides(&same_a, &b, &canceled)).is_err());
    assert!(run(outer_sides(&reverse_chain(&same_a), &reverse_chain(&b), &canceled)).is_err());
    assert!(adjacent_touches(same_a1, a2_cw));
    assert!(adjacent_touches(a2_cw.reversed(), same_a1.reversed()));

    // Unequal concentric radii whose radial links overlap along the same ray still refuse.
    let overlap_link_b = make_arc((0, 0), (3_000_000, 4_000_001), joint, Direction::Clockwise)?.reversed();
    assert!(adjacent_touches(a1, overlap_link_b));
    assert!(adjacent_touches(overlap_link_b.reversed(), a1.reversed()));
    Ok(())
}
