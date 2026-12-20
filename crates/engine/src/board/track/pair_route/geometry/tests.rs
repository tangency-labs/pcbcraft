use super::*;

/// A point from millimetre-scaled whole nanometres.
fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// The signed perpendicular distance of `c` from the line through `a` and `b`.
fn from_line(a: Point, b: Point, c: Point) -> f64 {
    let d = direction(a, b);
    let n = left_normal(d);
    (c.x_nm - a.x_nm) as f64 * n.0 + (c.y_nm - a.y_nm) as f64 * n.1
}

/// Unwrap an offset track.
fn track(offset: Offset) -> Vec<Point> {
    match offset {
        Offset::Track(points) => points,
        other => panic!("expected a track, got {other:?}"),
    }
}

/// A straight centerline offsets to two parallels exactly one half pitch either side; left is
/// above (smaller y) a centerline drawn left to right.
#[test]
fn a_straight_centerline_offsets_to_two_parallels() {
    let line = [p(0, 0), p(10_000_000, 0)];
    assert_eq!(track(offset(&line, Side::Left, 200_000.)), vec![p(0, -200_000), p(10_000_000, -200_000)]);
    assert_eq!(track(offset(&line, Side::Right, 200_000.)), vec![p(0, 200_000), p(10_000_000, 200_000)]);
}

/// A 90° bend made of two 45° corners keeps both tracks one half pitch from every centerline
/// segment, inner and outer alike, so the tracks stay one pitch apart through the bend. Rounding
/// only ever moves a vertex away from the centerline, never nearer.
#[test]
fn two_forty_five_degree_corners_keep_the_pitch_on_both_tracks() {
    let line = [p(0, 0), p(10_000_000, 0), p(12_000_000, 2_000_000), p(12_000_000, 10_000_000)];
    check_centerline(&line).unwrap();
    let half = 225_000.;
    let left = track(offset(&line, Side::Left, half));
    let right = track(offset(&line, Side::Right, half));
    for (segment, pair) in line.windows(2).enumerate() {
        for (points, sign) in [(&left, 1.), (&right, -1.)] {
            for end in [points[segment], points[segment + 1]] {
                let distance = from_line(pair[0], pair[1], end) * sign;
                assert!((half - 0.01..half + 1.5).contains(&distance), "segment {segment}: {distance} nm from the centerline");
            }
            assert!(is_octilinear(points[segment], points[segment + 1]) || segment == 1, "segment {segment} stays octilinear");
        }
        let apart = from_line(right[segment], right[segment + 1], left[segment]);
        assert!((2. * half - 0.5..2. * half + 3.).contains(&apart), "segment {segment}: tracks {apart} nm apart");
    }
    // The outer track (left of a right-turning bend) is longer than the inner one.
    assert!(path_length(&left) > path_length(&right));
}

/// A short segment between two corners that turn the same way leaves no room for the inner
/// track; the refusal names the segment and the centerline length it would need.
#[test]
fn a_bend_too_tight_for_the_pitch_is_refused_with_the_length_needed() {
    let line = [p(0, 0), p(10_000_000, 0), p(10_100_000, 100_000), p(10_100_000, 5_000_000)];
    check_centerline(&line).unwrap();
    let half = 200_000.;
    let inner = offset(&line, Side::Right, half);
    let Offset::TooTight { segment, length_nm, needed_nm } = inner else { panic!("expected a refusal, got {inner:?}") };
    assert_eq!(segment, 1);
    assert_eq!(length_nm, 141_421);
    // Each 45° corner shortens the inner side by h·tan(22.5°).
    let expected = 2. * half * (std::f64::consts::PI / 8.).tan();
    assert!((needed_nm as f64 - expected).abs() <= 3., "{needed_nm} vs {expected}");
    // The outer side fits on its own.
    track(offset(&line, Side::Left, half));
}

/// Centerline refusals name the point or segment at fault.
#[test]
fn malformed_centerlines_are_refused() {
    let off_grid = check_centerline(&[p(0, 0), p(10_000_000, 1_000_000)]).unwrap_err();
    assert!(off_grid.contains("segment 0") && off_grid.contains("45°"), "{off_grid}");
    let doubled = check_centerline(&[p(0, 0), p(0, 0), p(1, 0)]).unwrap_err();
    assert!(doubled.contains("coincide"), "{doubled}");
    let acute = check_centerline(&[p(0, 0), p(10, 0), p(0, 10)]).unwrap_err();
    assert!(acute.contains("more than 90°") && acute.contains("point 1"), "{acute}");
    let crossing = check_centerline(&[p(0, 0), p(10, 0), p(10, 10), p(5, 10), p(5, -5)]).unwrap_err();
    assert!(crossing.contains("segments 0 and 3"), "{crossing}");
    check_centerline(&[p(0, 0), p(10, 0), p(20, 0), p(30, 10)]).unwrap();
}

/// A fan from a pad off the track's axis takes the diagonal first so it joins the track
/// straight on; a pad already on a 45° line takes one segment; a pad ahead of the join point,
/// which would make the fan turn back, is refused.
#[test]
fn fans_join_their_track_with_the_smallest_turn() {
    let east = (1., 0.);
    assert_eq!(fan(p(0, 0), p(1_475_000, 800_000), east), Some(vec![p(0, 0), p(800_000, 800_000), p(1_475_000, 800_000)]));
    let south = (0., 1.);
    assert_eq!(fan(p(0, 0), p(1_475_000, 800_000), south), Some(vec![p(0, 0), p(675_000, 0), p(1_475_000, 800_000)]));
    assert_eq!(fan(p(0, 0), p(500, 500), east), Some(vec![p(0, 0), p(500, 500)]));
    assert_eq!(fan(p(7, 7), p(7, 7), east), Some(vec![p(7, 7)]));
    assert_eq!(fan(p(2_000_000, 0), p(0, 0), east), None);
    // The other order follows, for a fan that the first would take too close to other copper.
    assert_eq!(fans(p(0, 0), p(1_475_000, 800_000), east)[1], vec![p(0, 0), p(675_000, 0), p(1_475_000, 800_000)]);
    assert_eq!(fans(p(0, 0), p(500, 500), east).len(), 1);
}

/// A track leaves its pad straight, then steps over at 45°, then runs on; with little room the
/// straight part shrinks first. Every step stays on the 45° grid, on diagonals too.
#[test]
fn tracks_leave_their_pads_straight() {
    let east = (1., 0.);
    assert_eq!(escape(p(0, 0), 250., p(1_000, 100), east), Some(vec![p(0, 0), p(250, 0), p(350, 100), p(1_000, 100)]));
    assert_eq!(escape(p(0, 0), 250., p(300, -100), east), Some(vec![p(0, 0), p(200, 0), p(300, -100)]));
    assert_eq!(escape(p(0, 0), 250., p(99, 100), east), None);
    assert_eq!(escape(p(0, 0), 250., p(353, 100), east), Some(vec![p(0, 0), p(253, 0), p(353, 100)]), "no track of 3 nm");
    assert_eq!(escape(p(0, 0), 250., p(1_000, 0), east), Some(vec![p(0, 0), p(250, 0), p(1_000, 0)]));
    let north = (0., -1.);
    assert_eq!(escape(p(0, 0), 250., p(-100, -350), north), Some(vec![p(0, 0), p(0, -250), p(-100, -350)]));
    for (to, beside) in [(p(1, 1), p(1_000, 900)), (p(1, 1), p(900, 1_000)), (p(-1, 1), p(-1_000, 900)), (p(1, -1), p(900, -1_000))] {
        let d = direction(p(0, 0), to);
        let path = escape(p(0, 0), 250., beside, d).unwrap();
        assert_eq!(path.len(), 4, "{path:?}");
        assert!(path.windows(2).all(|pair| is_octilinear(pair[0], pair[1]) && dot(direction(pair[0], pair[1]), d) > 0.7), "{path:?}");
        assert!([(0, 1), (2, 3)].iter().all(|&(from, to)| dot(direction(path[from], path[to]), d) > 1. - 1e-9), "{path:?}");
    }
}

/// Two ends share a short run evenly, and one end's spare room goes to the other.
#[test]
fn two_ends_share_the_room_of_one_run() {
    assert_eq!(share(1_000., [300., 400.]), [300., 400.]);
    assert_eq!(share(1_000., [900., 800.]), [500., 500.]);
    assert_eq!(share(1_000., [900., 200.]), [800., 200.]);
    assert_eq!(share(1_000., [200., 900.]), [200., 800.]);
    assert_eq!(share(-5., [200., 900.]), [0., 0.]);
}

/// `along` stays on the 45° grid and never moves less than asked: an axis step is exact, a
/// diagonal step moves the same whole number of nanometres on both axes, rounded up.
#[test]
fn along_stays_on_the_grid_and_moves_at_least_the_length() {
    assert_eq!(along(p(0, 0), (1., 0.), 200_000), p(200_000, 0));
    assert_eq!(along(p(0, 0), (0., -1.), 200_000), p(0, -200_000));
    let diagonal = along(p(0, 0), direction(p(0, 0), p(-1, 1)), 200_000);
    assert_eq!(diagonal, p(-141_422, 141_422));
    assert!(distance(p(0, 0), diagonal) >= 200_000.);
    assert_eq!(along(p(5, 5), (1., 0.), 0), p(5, 5));
}

/// A via steps out from its track end at 45°, forward and away from the centerline on its own
/// side, so the two vias of a pair are the track pitch plus twice the spread apart.
#[test]
fn vias_step_out_at_forty_five_degrees_on_their_own_side() {
    let d = (1., 0.);
    assert_eq!(via_at(p(0, -200_000), d, Side::Left, 200_000), p(200_000, -400_000));
    assert_eq!(via_at(p(0, 200_000), d, Side::Right, 200_000), p(200_000, 400_000));
    assert_eq!(via_at(p(0, 200_000), d, Side::Right, 0), p(0, 200_000));
    // On a diagonal run the 45° step is along an axis, still `spread` out from the centerline.
    let d = direction(p(0, 0), p(1, 1));
    let left = via_at(p(0, 0), d, Side::Left, 100_000);
    assert_eq!(left, p(141_422, 0));
    assert!(runs_straight(p(0, 0), p(1, 0), p(5, 0)) && !runs_straight(p(0, 0), p(1, 0), p(2, 1)));
}

/// Lanes around two corners stay at least their own pitch from each neighbour on every segment,
/// with unequal pitches, and never drift more than rounding from it.
#[test]
fn lanes_keep_every_pitch_around_corners() {
    let line = [p(0, 0), p(10_000_000, 0), p(14_000_000, 4_000_000), p(14_000_000, 12_000_000)];
    let pitches = [400_001., 350_000., 525_500., 400_000.];
    let lanes = lanes(&line, &pitches).unwrap();
    assert_eq!(lanes.len(), pitches.len() + 1);
    for (pair, pitch) in lanes.windows(2).zip(pitches) {
        for segment in 0..line.len() - 1 {
            for vertex in [segment, segment + 1] {
                let apart =
                    -from_line(line[segment], line[segment + 1], pair[1][vertex]) + from_line(line[segment], line[segment + 1], pair[0][vertex]);
                assert!((pitch - 1e-3..pitch + 6.).contains(&apart), "segment {segment}: {apart} nm apart, not {pitch}");
            }
        }
    }
    let (left, right) = (from_line(line[0], line[1], lanes[0][0]), from_line(line[0], line[1], lanes[4][0]));
    assert!((left + right).abs() < 20., "the bundle is centred on the line: {left} and {right}");
}

/// The shortest distance between two segments, measured from their ends in plain floating point.
fn apart(a: [Point; 2], b: [Point; 2]) -> f64 {
    let to_segment = |from: Point, [start, end]: [Point; 2]| {
        let (dx, dy) = ((end.x_nm - start.x_nm) as f64, (end.y_nm - start.y_nm) as f64);
        let (px, py) = ((from.x_nm - start.x_nm) as f64, (from.y_nm - start.y_nm) as f64);
        let along = ((px * dx + py * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
        (px - along * dx).hypot(py - along * dy)
    };
    [to_segment(a[0], b), to_segment(a[1], b), to_segment(b[0], a), to_segment(b[1], a)].into_iter().fold(f64::INFINITY, f64::min)
}

/// Rounding tilts a short segment beside a bend. The tracks still keep the whole pitch between
/// their rounded segments, over many tracks and for turns either way, without drifting apart.
#[test]
fn rounded_lanes_keep_the_pitch_beside_a_short_segment() {
    let lines = [
        vec![p(0, 0), p(60_000, 0), p(102_426, 42_426)],
        vec![p(0, 0), p(60_000, 0), p(102_426, -42_426)],
        vec![p(0, 0), p(3_000_000, 0), p(3_000_000, 3_000_000), p(9_000_000, 9_000_000)],
    ];
    for (line, (tracks, pitches)) in lines.iter().zip([(2, [200_000.5, 200_001.]), (2, [200_000.5, 200_001.]), (9, [200_000.5, 333_333.5])]) {
        for pitch in pitches {
            let lanes = match lanes(line, &vec![pitch; tracks - 1]) {
                Ok(lanes) => lanes,
                Err(tight) => panic!("{line:?} at {pitch}: {tight:?}"),
            };
            for pair in lanes.windows(2) {
                for segment in 0..line.len() - 1 {
                    let nm = apart([pair[0][segment], pair[0][segment + 1]], [pair[1][segment], pair[1][segment + 1]]);
                    assert!((pitch - 1e-3..pitch + 12.).contains(&nm), "segment {segment}: {nm} nm apart, not {pitch}");
                }
            }
        }
    }
}

/// A bend that one pair fits can be too tight for a wider bundle; the refusal names the segment
/// and a length that then works.
#[test]
fn lanes_refuse_a_bend_too_tight_for_the_outermost_track() {
    let corner = |step: i64| [p(0, 0), p(10_000_000, 0), p(10_000_000 + step, step), p(10_000_000 + step, 10_000_000)];
    let pitches = [400_000.; 7];
    let tight = lanes(&corner(500_000), &pitches).unwrap_err();
    assert_eq!(tight.segment, 1);
    assert!(matches!(offset(&corner(500_000), Side::Left, 200_000.), Offset::Track(_)));
    let step = (tight.needed_nm as f64 / std::f64::consts::SQRT_2).ceil() as i64;
    assert!(lanes(&corner(step), &pitches).is_ok());
    assert!(lanes(&corner(step - 2), &pitches).is_err());
}

/// The late fan leaves the pad straight and puts its 45° leg at the track; a single leg has
/// only one form.
#[test]
fn a_late_fan_swaps_the_two_legs() {
    let onward = (1., 0.);
    assert_eq!(fan_with(p(0, 0), p(5_000, 1_000), onward, false).unwrap(), [p(0, 0), p(1_000, 1_000), p(5_000, 1_000)]);
    assert_eq!(fan_with(p(0, 0), p(5_000, 1_000), onward, true).unwrap(), [p(0, 0), p(4_000, 0), p(5_000, 1_000)]);
    assert_eq!(fan_with(p(0, 0), p(5_000, 0), onward, true).unwrap(), [p(0, 0), p(5_000, 0)]);
    assert!(fan_with(p(0, 0), p(-5_000, 0), onward, true).is_none());
}

/// A step sideways keeps its direction. A small one is two opposite arcs that meet, a larger one
/// has a straight 45° part, and both fit exactly into the distance ahead that is named for them.
#[test]
fn a_sideways_step_is_as_short_as_its_arcs_allow() {
    let right = (1., 0.);
    for (sideways, radius) in [(10_000., 700_000.), (100_000., 700_000.), (400_000., 700_000.), (500_000., 700_000.), (2_000_000., 700_000.)] {
        let ahead = step_ahead(sideways, radius);
        let to = p(ahead, sideways as i64);
        let [a, b] = sideways_step(p(0, 0), to, right, radius, true).unwrap();
        assert_eq!((a.y_nm, b.y_nm), (0, to.y_nm));
        let lean = ((b.y_nm - a.y_nm) as f64).atan2((b.x_nm - a.x_nm) as f64);
        let bend = radius * (lean / 2.).tan();
        assert!((a.x_nm as f64 - bend).abs() < 3. && ((to.x_nm - b.x_nm) as f64 - bend).abs() < 3., "{sideways}: {a:?} {b:?}");
        let straight = distance(a, b) - 2. * bend;
        if sideways < 2. * radius * (1. - std::f64::consts::FRAC_1_SQRT_2) {
            assert!(straight.abs() < 3. && lean < std::f64::consts::FRAC_PI_4, "{sideways}: {straight}");
        } else {
            assert!(straight > 0. && (lean - std::f64::consts::FRAC_PI_4).abs() < 1e-5, "{sideways}: {straight}");
        }
        assert_eq!(sideways_step(p(0, 0), p(ahead - 10, to.y_nm), right, radius, true), Err((ahead, ahead - 10)));
        // With room to spare the step is taken early or late.
        let far = p(ahead + 1_000_000, to.y_nm);
        let [late, _] = sideways_step(p(0, 0), far, right, radius, false).unwrap();
        assert!((late.x_nm - a.x_nm - 1_000_000).abs() < 3);
        assert_eq!(sideways_step(p(0, 0), far, right, radius, true).unwrap()[0], a);
    }
    assert_eq!(sideways_step(p(0, 0), p(300, 100), right, 0., true), Ok([p(0, 0), p(100, 100)]), "without a radius it is a 45° leg");
    // That leg stays at exactly 45°: nothing less far ahead than it is long will do.
    assert_eq!(sideways_step(p(0, 0), p(100, 100), right, 0., false), Ok([p(0, 0), p(100, 100)]));
    assert_eq!(sideways_step(p(0, 0), p(99, 100), right, 0., true), Err((100, 99)));
    let diagonal = direction(p(0, 0), p(1, 1));
    assert_eq!(sideways_step(p(0, 0), p(300, 301), diagonal, 0., true), Ok([p(0, 0), p(0, 1)]), "a shift of a nanometre is a leg too");
    assert_eq!(sideways_step(p(0, 0), p(300, 100), diagonal, 0., false), Ok([p(100, 100), p(300, 100)]));
    let [a, b] = sideways_step(p(0, 0), p(3_000_000, 2_800_000), diagonal, 700_000., true).unwrap();
    assert!(a.x_nm == a.y_nm && 3_000_000 - b.x_nm == 2_800_000 - b.y_nm, "{a:?} {b:?}");
}

/// A right-angle corner becomes its arc: every sample lies one radius from the centre inside the
/// turn, the sharp corner itself is gone, and the ends stay where they were.
#[test]
fn a_rounded_path_follows_the_arc_instead_of_the_corner() {
    const MM: i64 = 1_000_000;
    let corner = p(10 * MM, 0);
    let path = rounded_path(&[p(0, 0), corner, p(10 * MM, 10 * MM)], 2 * MM);
    assert_eq!((path[0], path[path.len() - 1]), (p(0, 0), p(10 * MM, 10 * MM)));
    assert!(!path.contains(&corner), "{path:?}");
    let arc = &path[1..path.len() - 1];
    assert!(arc.len() > 8, "{path:?}");
    let center = p(8 * MM, 2 * MM);
    assert!(arc.iter().all(|point| (distance(*point, center) - (2 * MM) as f64).abs() <= 1.), "{path:?}");
    assert_eq!((arc[0], arc[arc.len() - 1]), (p(8 * MM, 0), p(10 * MM, 2 * MM)));
    // A straight run and a corner without room for the arc stay as they are.
    let straight = [p(0, 0), p(5 * MM, 0), p(10 * MM, 0)];
    assert_eq!(rounded_path(&straight, 2 * MM), straight);
    let tight = [p(0, 0), p(MM, 0), p(MM, MM)];
    assert_eq!(rounded_path(&tight, 2 * MM), tight);
}

/// Moving a line sideways rounds its points, which can make a diagonal 90° turn a little sharper. That
/// turn stays allowed, and a sharper one is still refused, also between short segments.
#[test]
fn a_right_angle_stays_allowed_after_rounding() {
    let um = |x: i64, y: i64| Point { x_nm: x * 1_000, y_nm: y * 1_000 };
    let line = [um(10_000, 21_800), um(15_000, 21_800), um(25_000, 11_800), um(35_000, 21_800)];
    let mut rounded_sharper = false;
    for left in [-200_000., 200_000.] {
        let moved = beside(&line, left);
        let turn = dot(direction(moved[1], moved[2]), direction(moved[2], moved[3]));
        rounded_sharper |= turn < -1e-9;
        assert_eq!(check_turns(&moved, &[0, 1, 2, 3], &[], &[]), Ok(()), "{left}");
    }
    assert!(rounded_sharper, "the line has a turn that rounding makes sharper");
    for size in [10, 1_000_000] {
        let sharp = [(0, 0), (size, 0), (0, size)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
        assert!(check_turns(&sharp, &[0, 1, 2], &[], &[]).is_err(), "{size}");
    }
}
