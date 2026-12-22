//! Bend pairing and bend skew on hand-built conductors whose lengths are known in closed form.
use super::*;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

const MM: f64 = 1_000_000.;

/// Centre-to-centre pitch of the test pairs: 0.2 mm width plus 0.2 mm gap.
const PITCH: f64 = 400_000.;

/// The layer every test piece is on.
fn layer() -> Uuid {
    Uuid::from_u128(7)
}

/// A straight piece.
fn line(start: Vec2, end: Vec2) -> Piece {
    Piece::Line { start, end, layer: layer() }
}

/// An arc piece about `center` from `start` to `end`, turning screen-clockwise when `clockwise`.
fn arc(center: Vec2, start: Vec2, end: Vec2, clockwise: bool) -> Piece {
    let angle = |point: Vec2| (point.1 - center.1).atan2(point.0 - center.0);
    let swept = angle(end) - angle(start);
    let sweep = if clockwise { swept.rem_euclid(TAU) } else { (-swept).rem_euclid(TAU) };
    Piece::Arc { start, end, center, radius: distance(center, start), sweep, clockwise, layer: layer() }
}

/// The polyline offset `left` nanometres to the left of `points` (looking along it on screen),
/// mitred at every vertex so each leg keeps that distance from its centerline leg.
fn offset(points: &[Vec2], left: f64) -> Vec<Vec2> {
    let normal = |a: Vec2, b: Vec2| {
        let (dx, dy) = unit(sub(b, a)).unwrap();
        (dy, -dx)
    };
    (0..points.len())
        .map(|index| {
            let before = (index > 0).then(|| normal(points[index - 1], points[index]));
            let after = (index + 1 < points.len()).then(|| normal(points[index], points[index + 1]));
            let n = match (before, after) {
                (Some(a), Some(b)) => {
                    let scale = 1. / (1. + dot(a, b));
                    ((a.0 + b.0) * scale, (a.1 + b.1) * scale)
                }
                (Some(a), None) | (None, Some(a)) => a,
                (None, None) => (0., 0.),
            };
            (points[index].0 + n.0 * left, points[index].1 + n.1 * left)
        })
        .collect()
}

/// The straight pieces of a polyline.
fn lines(points: &[Vec2]) -> Vec<Piece> {
    points.windows(2).map(|leg| line(leg[0], leg[1])).collect()
}

/// The summed length of a polyline.
fn polyline_length(points: &[Vec2]) -> f64 {
    points.windows(2).map(|leg| distance(leg[0], leg[1])).sum()
}

/// One 90° bend rounded into concentric arcs, inner radius 1 mm, turning clockwise (towards +y)
/// with the negative conductor inside: the positive conductor is longer by exactly a quarter turn
/// of the pitch, `(π/2) × pitch`, and the inner and outer lengths are the two arcs.
#[test]
fn a_rounded_right_angle_adds_a_quarter_turn_of_the_pitch() {
    let inner_radius = MM;
    let center = (10. * MM, PITCH + inner_radius);
    let outer_radius = inner_radius + PITCH;
    let positive = vec![
        line((0., 0.), (10. * MM, 0.)),
        arc(center, (10. * MM, 0.), (10. * MM + outer_radius, center.1), true),
        line((10. * MM + outer_radius, center.1), (10. * MM + outer_radius, 20. * MM)),
    ];
    let negative = vec![
        line((0., PITCH), (10. * MM, PITCH)),
        arc(center, (10. * MM, PITCH), (10. * MM + inner_radius, center.1), true),
        line((10. * MM + inner_radius, center.1), (10. * MM + inner_radius, 20. * MM)),
    ];
    let found = analyse(&positive, &negative).unwrap();
    assert_eq!(found.coupled.len(), 1, "{found:?}");
    assert_eq!(found.uncoupled, [0, 0]);
    let bend = found.coupled[0];
    assert_eq!(bend.kind, "arc");
    assert!(!bend.positive_inner, "the bend turns towards the negative conductor");
    assert!((bend.pitch - PITCH).abs() < 1e-6, "{bend:?}");
    assert!((bend.angle - FRAC_PI_2).abs() < 1e-9, "{bend:?}");
    assert!((bend.inner_length - FRAC_PI_2 * inner_radius).abs() < 1e-3, "{bend:?}");
    assert!((bend.outer_length - FRAC_PI_2 * outer_radius).abs() < 1e-3, "{bend:?}");
    assert!((bend.skew - FRAC_PI_2 * PITCH).abs() < 1e-3, "{bend:?}");
    assert!((found.bend_skew() - FRAC_PI_2 * PITCH).abs() < 1e-3);
    let row = bend_row(0, &bend);
    assert_eq!(row["skew_nm"], (FRAC_PI_2 * PITCH).round() as i64);
    assert_eq!(row["inner"], "negative");
    assert_eq!(row["at"], json!({"x_nm": 10_000_000, "y_nm": 1_400_000}));
}

/// A 90° turn chamfered into two sharp 45° corners: each corner adds `2 × pitch × tan(22.5°)` to
/// the outer conductor, and the bends explain the whole length difference of the two mitred
/// conductors. Walking the negative conductor from its far end, with each piece reversed, pairs
/// the same bends.
#[test]
fn a_chamfered_bend_adds_the_chamfer_difference() {
    let centerline = [(0., 0.), (10. * MM, 0.), (12. * MM, 2. * MM), (12. * MM, 10. * MM)];
    // Positive on the left of the centerline (above it at the start), negative on the right.
    let (positive, negative) = (offset(&centerline, PITCH / 2.), offset(&centerline, -PITCH / 2.));
    let per_corner = 2. * PITCH * (PI / 8.).tan();
    let difference = polyline_length(&positive) - polyline_length(&negative);
    assert!((difference - 2. * per_corner).abs() < 1e-3, "{difference}");

    let reversed: Vec<Piece> = lines(&negative).iter().rev().map(Piece::reversed).collect();
    for negative in [lines(&negative), reversed] {
        let found = analyse(&lines(&positive), &negative).unwrap();
        assert_eq!(found.coupled.len(), 2, "{found:?}");
        for bend in &found.coupled {
            assert_eq!(bend.kind, "corner");
            assert!((bend.angle - PI / 4.).abs() < 1e-9, "{bend:?}");
            assert!((bend.pitch - PITCH).abs() < 1e-3, "{bend:?}");
            assert_eq!(bend.inner_length, 0.);
            assert!((bend.outer_length - per_corner).abs() < 1e-3, "{bend:?}");
            assert!((bend.skew - per_corner).abs() < 1e-3, "the positive conductor is outside: {bend:?}");
        }
        assert!((found.bend_skew() - difference).abs() < 1e-3);
    }
}

/// A bump of four sharp 90° corners turns right, left, left and right: the bends add `2 × pitch`
/// to alternate conductors, so they cancel in the total.
#[test]
fn mirrored_bends_cancel_in_the_total() {
    let centerline = [(0., 0.), (5. * MM, 0.), (5. * MM, 5. * MM), (10. * MM, 5. * MM), (10. * MM, 0.), (15. * MM, 0.)];
    let (positive, negative) = (offset(&centerline, PITCH / 2.), offset(&centerline, -PITCH / 2.));
    let found = analyse(&lines(&positive), &lines(&negative)).unwrap();
    let skews: Vec<f64> = found.coupled.iter().map(|bend| bend.skew).collect();
    assert_eq!(skews.len(), 4, "{found:?}");
    for (skew, sign) in skews.iter().zip([1., -1., -1., 1.]) {
        assert!((skew - sign * 2. * PITCH).abs() < 1e-3, "{skews:?}");
    }
    assert!(found.bend_skew().abs() < 1e-3, "{skews:?}");
    assert!((polyline_length(&positive) - polyline_length(&negative)).abs() < 1e-3);
}

/// Bends that run beside nothing, such as the steps from the pads onto the pair, are counted as
/// uncoupled and do not stop the measurement, but a conductor that bends on its own between two
/// bends the pair takes together is unmatched, and the reason names where.
#[test]
fn bends_outside_the_coupled_run_are_counted_and_inside_it_unmatch_the_pair() {
    let centerline = [(0., 0.), (5. * MM, 0.), (5. * MM, 5. * MM), (10. * MM, 5. * MM)];
    let (positive, negative) = (offset(&centerline, PITCH / 2.), offset(&centerline, -PITCH / 2.));
    // A step onto the pair at the start of the positive conductor only.
    let mut stepped = vec![(-2. * MM, -MM), (-MM, -MM)];
    stepped.extend(positive.iter().copied());
    let found = analyse(&lines(&stepped), &lines(&negative)).unwrap();
    assert_eq!(found.coupled.len(), 2);
    assert_eq!(found.bends, [4, 2]);
    assert_eq!(found.uncoupled, [2, 0]);

    // The negative conductor detours on its own on the straight leg between the two coupled
    // corners, and comes back onto the leg before the second corner.
    let (first, second) = (negative[1], negative[2]);
    let (x, y) = (first.0, first.1);
    let mut detour = negative.clone();
    let rest = detour.split_off(2);
    detour.extend([(x, y + 0.8 * MM), (x - MM, y + 1.3 * MM), (x - MM, y + 1.8 * MM), (x, y + 2.3 * MM)]);
    detour.extend(rest);
    assert!(second.1 > y + 3. * MM, "the detour ends before the second corner");
    let error = analyse(&lines(&positive), &lines(&detour)).unwrap_err();
    assert!(error.contains("negative conductor bends on its own"), "{error}");

    // The same kind of detour across a via pair is a layer change, not a parting of the conductors.
    let (down, back) = ((x, y + 0.8 * MM), (x, y + 1.8 * MM));
    let mut broken = vec![line(negative[0], first), line(first, down), Piece::Break];
    broken.extend(lines(&[down, (x - MM, y + 1.3 * MM), back]));
    broken.extend([Piece::Break, line(back, second), line(second, negative[3])]);
    let found = analyse(&lines(&positive), &broken).unwrap();
    assert_eq!(found.coupled.len(), 2, "{found:?}");
    assert_eq!(found.uncoupled, [0, 1], "the corner off the via pair couples with nothing");
}

/// A straight run and an arc never pair, and arcs about different centres do not pair either.
#[test]
fn corners_and_arcs_of_different_shape_do_not_pair() {
    let center = (10. * MM, PITCH + MM);
    let rounded = vec![line((0., 0.), (10. * MM, 0.)), arc(center, (10. * MM, 0.), (10. * MM + MM + PITCH, center.1), true)];
    let sharp = lines(&[(0., PITCH), (10. * MM + MM, PITCH), (10. * MM + MM, 5. * MM)]);
    let found = analyse(&rounded, &sharp).unwrap();
    assert!(found.coupled.is_empty(), "{found:?}");
    let shifted = (center.0 + MM, center.1);
    let other = vec![line((0., PITCH), (11. * MM, PITCH)), arc(shifted, (11. * MM, PITCH), (11. * MM + MM, shifted.1), true)];
    assert!(analyse(&rounded, &other).unwrap().coupled.is_empty());
}

/// Two corners whose legs lie on the same lines but which never run beside each other do not
/// pair: in millimetres the positive conductor runs (0, 0) → (1, 0) → (1, 1) and the negative one
/// (-10, 10) → (-9, 10) → (-9, 11). Both turn +90° and the pitch across the legs is 10 mm before
/// and after, but the cross-sections through the inner corner miss the outer conductor's 1 mm
/// legs, so both bends stay uncoupled and add no bend skew.
#[test]
fn corners_on_aligned_lines_that_never_run_beside_each_other_do_not_pair() {
    let positive = lines(&[(0., 0.), (MM, 0.), (MM, MM)]);
    let negative = lines(&[(-10. * MM, 10. * MM), (-9. * MM, 10. * MM), (-9. * MM, 11. * MM)]);
    let found = analyse(&positive, &negative).unwrap();
    assert!(found.coupled.is_empty(), "{found:?}");
    assert_eq!(found.bends, [1, 1]);
    assert_eq!(found.uncoupled, [1, 1]);
    assert_eq!(found.bend_skew(), 0.);
}

/// A walked step keeps only the stretch of a track or arc it walks, in walking order: half of a
/// track walked against its authored direction, and half of a clockwise arc walked back towards
/// its start, which turns the other way.
#[test]
fn a_walked_span_keeps_only_the_walked_part_of_a_track_or_arc() {
    assert_eq!(line_piece((10. * MM, 0.), (0., 0.), layer(), [0.5, 0.]), line((5. * MM, 0.), (10. * MM, 0.)));

    let point = |x_nm: i64, y_nm: i64| crate::schematic::Point { x_nm, y_nm };
    let ten = 10_000_000;
    let geometry = ArcGeometry::from_stroke(point(0, 0), point(ten, 0), point(0, ten), Direction::Clockwise, 200_000).unwrap();
    let Piece::Arc { start, end, center, radius, sweep, clockwise, .. } = arc_piece(&geometry, layer(), [FRAC_PI_2, PI / 4.]) else {
        panic!("an arc step is an arc piece");
    };
    assert!(distance(start, (0., 10. * MM)) < 1e-6, "{start:?}");
    let diagonal = 10. * MM / 2_f64.sqrt();
    assert!(distance(end, (diagonal, diagonal)) < 1e-6, "{end:?}");
    assert_eq!(center, (0., 0.));
    assert!((radius - 10. * MM).abs() < 1e-6);
    assert!((sweep - PI / 4.).abs() < 1e-12);
    assert!(!clockwise, "walked back towards its start, the arc turns counterclockwise");
}

/// A conductor that joins a track partway along, as a path entering at a T-junction does, bends
/// where it joins and is measured only over the part it walks. The positive conductor steps down
/// from its pad onto the middle of a track authored from (0, 0) to (10, 0) mm and turns down at
/// its end beside the negative conductor's corner: that corner pairs with the outer conductor
/// adding `2 × pitch`, and the step at the junction couples with nothing.
#[test]
fn a_conductor_entering_a_track_partway_along_bends_where_it_joins() {
    let track = line_piece((0., 0.), (10. * MM, 0.), layer(), [0.5, 1.]);
    assert_eq!(track, line((5. * MM, 0.), (10. * MM, 0.)));
    let positive = vec![line((5. * MM, -5. * MM), (5. * MM, 0.)), track, line((10. * MM, 0.), (10. * MM, 10. * MM))];
    let negative = lines(&[(0., PITCH), (10. * MM - PITCH, PITCH), (10. * MM - PITCH, 10. * MM)]);
    let found = analyse(&positive, &negative).unwrap();
    assert_eq!(found.coupled.len(), 1, "{found:?}");
    assert_eq!(found.uncoupled, [1, 0]);
    let bend = found.coupled[0];
    assert!(!bend.positive_inner, "{bend:?}");
    assert!((bend.skew - 2. * PITCH).abs() < 1e-3, "{bend:?}");
    assert_eq!(bend.at, (10. * MM - PITCH / 2., PITCH / 2.));
}

/// A stub meeting an arc partway along splits it into two walked steps without changing the
/// route; merged, the arc is one bend again. The merge follows the walking direction, keeps a
/// partly walked arc clipped to its walked ends, and never joins two different objects or a
/// via barrel.
#[test]
fn an_arc_split_by_a_stub_is_one_bend() {
    let point = |x_nm: i64, y_nm: i64| crate::schematic::Point { x_nm, y_nm };
    let ten = 10_000_000;
    let geometry = ArcGeometry::from_stroke(point(0, 0), point(ten, 0), point(0, ten), Direction::Clockwise, 200_000).unwrap();
    let (arc_id, other, via) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
    let step = |object: Uuid, span: [f64; 2]| WalkedEdge { object, span };
    let pieces = |steps: &[WalkedEdge]| steps.iter().map(|step| arc_piece(&geometry, layer(), step.span)).collect::<Vec<_>>();

    let split = [step(arc_id, [0., PI / 8.]), step(arc_id, [PI / 8., FRAC_PI_2])];
    assert_eq!(bends(&pieces(&split)).len(), 2, "unmerged, each step is a bend");
    let merged = coalesce(&split);
    assert_eq!(merged, vec![step(arc_id, [0., FRAC_PI_2])]);
    let found = bends(&pieces(&merged));
    assert_eq!(found.len(), 1, "{found:?}");
    let BendKind::Arc { length, .. } = found[0].kind else { panic!("an arc bend: {found:?}") };
    assert!((length - FRAC_PI_2 * 10. * MM).abs() < 1e-3, "{length}");

    let backwards = [step(arc_id, [FRAC_PI_2, PI / 8.]), step(arc_id, [PI / 8., 0.])];
    assert_eq!(coalesce(&backwards), vec![step(arc_id, [FRAC_PI_2, 0.])]);
    let partial = [step(arc_id, [PI / 8., PI / 4.]), step(arc_id, [PI / 4., 3. * PI / 8.])];
    assert_eq!(coalesce(&partial), vec![step(arc_id, [PI / 8., 3. * PI / 8.])]);

    let kept = [step(arc_id, [0., PI / 8.]), step(other, [PI / 8., FRAC_PI_2]), step(via, [0., 0.]), step(via, [0., 0.])];
    assert_eq!(coalesce(&kept), kept.to_vec());
    let reversing = [step(arc_id, [0., PI / 8.]), step(arc_id, [PI / 8., 0.])];
    assert_eq!(coalesce(&reversing), reversing.to_vec());
}

/// An arc leg reaches along its tangent at the corner only `radius × sin(sweep)`, not its swept
/// length. The positive conductor ends a counterclockwise quarter arc of radius `r` heading +x at
/// (0, 0) and turns sharply down; the negative conductor's corner is at (-pitch, pitch), so the
/// cross-section through it lies `pitch` back along +x. With `r` = 0.3 mm the arc reaches only
/// 0.3 mm back (its swept length is 0.47 mm), so the cross-section misses it and the corners stay
/// uncoupled; with `r` = 0.5 mm it lands on the arc and the corners pair.
#[test]
fn an_arc_leg_reaches_only_its_tangent_extent() {
    let conductors = |radius: f64| {
        let center = (0., -radius);
        let positive =
            vec![line((-radius, -5. * MM), (-radius, -radius)), arc(center, (-radius, -radius), (0., 0.), false), line((0., 0.), (0., 10. * MM))];
        let negative = lines(&[(-10. * MM, PITCH), (-PITCH, PITCH), (-PITCH, 10. * MM)]);
        (positive, negative)
    };

    let (positive, negative) = conductors(0.3 * MM);
    const { assert!(0.3 * MM < PITCH && PITCH < FRAC_PI_2 * 0.3 * MM, "the cross-section lies between the tangent extent and the swept length") };
    let found = analyse(&positive, &negative).unwrap();
    assert!(found.coupled.is_empty(), "{found:?}");
    assert_eq!(found.bends, [2, 1]);
    assert_eq!(found.uncoupled, [2, 1]);

    let (positive, negative) = conductors(0.5 * MM);
    let found = analyse(&positive, &negative).unwrap();
    assert_eq!(found.coupled.len(), 1, "{found:?}");
    let bend = found.coupled[0];
    assert_eq!(bend.kind, "corner");
    assert!(!bend.positive_inner, "{bend:?}");
    assert!((bend.skew - 2. * PITCH).abs() < 1e-3, "{bend:?}");
}
