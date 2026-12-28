use super::*;
use std::{
    future::Future,
    sync::atomic::Ordering,
    task::{Context, Poll, Waker},
};
use uuid::Uuid;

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

#[test]
fn pair_geometry_validation_yields_and_cancels_cooperatively() -> Result<(), CommandError> {
    let semicircle = |radius: f64, segments: usize| -> Result<Vec<Leg>, CommandError> {
        let mut pts = Vec::with_capacity(segments + 1);
        for i in 0..=segments {
            let angle = PI * (i as f64) / (segments as f64);
            pts.push(point((radius * angle.cos()).round() as i64, (radius * angle.sin()).round() as i64));
        }
        pts.windows(2)
            .map(|w| {
                let geometry =
                    ArcGeometry::from_stroke(point(0, 0), w[0], w[1], Direction::Clockwise, 150_000).map_err(CommandError::InvalidParams)?;
                Ok(Leg::Arc { geometry, reverse: false })
            })
            .collect()
    };
    // 24 arcs per member => 50-edge boundary => 1175 non-adjacent contact checks (> 36 batches).
    let inner = semicircle(8_000_000.0, 24)?;
    let outer = semicircle(10_000_000.0, 24)?;
    let never_canceled = AtomicBool::new(false);

    let (signs, contact_polls) = poll_to_completion(outer_sides(&inner, &outer, &never_canceled));
    let signs = signs?;
    let expected_contact_pairs = (50 * 47) / 2;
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
