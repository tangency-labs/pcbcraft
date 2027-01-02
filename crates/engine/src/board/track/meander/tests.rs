use super::*;
use crate::board::geometry::segment_distance;

/// A 20 mm horizontal segment, 0.2 mm track and spacing, bumps of at most 1.5 mm.
fn spec(add_nm: i64) -> Spec {
    Spec {
        start: Point { x_nm: 0, y_nm: 0 },
        end: Point { x_nm: 20_000_000, y_nm: 0 },
        width_nm: 200_000,
        spacing_nm: 200_000,
        corners: Corners::Chamfer,
        chamfer_nm: None,
        amplitude_min_nm: None,
        amplitude_max_nm: 1_500_000,
        bump_pitch_nm: None,
        from_nm: None,
        to_nm: None,
        leads_nm: None,
        side: Side::Left,
        layout: Layout::Spread,
        add_nm,
        max_points: crate::board::track::MAX_PATH_POINTS,
    }
}

/// Every pair of segments more than two apart along the path keeps at least `pitch` between
/// centerlines, less `slack` for rounding to the nanometre grid.
fn assert_self_spacing(points: &[Point], pitch: i64, slack: f64) {
    for i in 0..points.len() - 1 {
        for j in i + 3..points.len() - 1 {
            let gap = segment_distance(points[i], points[i + 1], points[j], points[j + 1]);
            assert!(gap >= pitch as f64 - slack, "segments {i} and {j} are {gap} nm apart, below the {pitch} nm pitch: {points:?}");
        }
    }
}

/// On a horizontal segment the added length is within 1 nm of the request for one bump, an
/// uneven split across several, and the largest the segment holds; the path keeps its ends.
#[test]
fn reaches_the_requested_length_within_a_nanometre() {
    for add in [1_000_000, 2_345_679, 7_777_777, 15_000_001] {
        let meander = plan(&spec(add)).unwrap();
        assert!((meander.added_nm - add as f64).abs() <= 1., "{add}: added {}", meander.added_nm);
        assert_eq!((meander.points[0], *meander.points.last().unwrap()), (spec(add).start, spec(add).end));
        let length = polyline_length(&meander.points);
        assert!((length - 20_000_000. - add as f64).abs() <= 1.);
        assert!(meander.amplitude_nm.1 - meander.amplitude_nm.0 <= 1);
        assert!(meander.amplitude_nm.1 <= 1_500_000);
    }
}

/// A segment at an arbitrary angle still reaches the request within 1 µm after its vertices
/// are rounded to the board grid, on either side and alternating.
#[test]
fn reaches_the_length_within_a_micrometre_at_any_angle() {
    for side in [Side::Left, Side::Right, Side::Both] {
        let mut at_angle = spec(9_000_000);
        at_angle.end = Point { x_nm: 17_320_508, y_nm: -10_000_000 };
        at_angle.side = side;
        let meander = plan(&at_angle).unwrap();
        assert!((meander.added_nm - 9_000_000.).abs() < 1_000., "{side:?}: added {}", meander.added_nm);
        assert_self_spacing(&meander.points, 400_000, 2.);
    }
}

/// Every interior vertex turns by exactly 45 degrees on a horizontal or vertical segment.
#[test]
fn every_corner_turns_by_45_degrees() {
    for (end, side) in [(Point { x_nm: 20_000_000, y_nm: 0 }, Side::Left), (Point { x_nm: 0, y_nm: -20_000_000 }, Side::Both)] {
        let mut vertical = spec(6_000_000);
        vertical.end = end;
        vertical.side = side;
        let points = plan(&vertical).unwrap().points;
        for turn in points.windows(3) {
            let (ax, ay) = ((turn[1].x_nm - turn[0].x_nm) as i128, (turn[1].y_nm - turn[0].y_nm) as i128);
            let (bx, by) = ((turn[2].x_nm - turn[1].x_nm) as i128, (turn[2].y_nm - turn[1].y_nm) as i128);
            let (dot, cross) = (ax * bx + ay * by, ax * by - ay * bx);
            assert!(dot > 0 && dot == cross.abs(), "a corner of {turn:?} is not 45 degrees");
        }
    }
}

/// No part of the meander comes within the pitch of a part more than two segments away, for
/// one-sided and alternating bumps, the smallest allowed amplitude and an explicit corner cut.
#[test]
fn never_runs_closer_to_itself_than_the_spacing() {
    for side in [Side::Left, Side::Right, Side::Both] {
        for (chamfer, add) in [(None, 12_000_000), (Some(50_000), 3_000_000), (Some(200_000), 800_000)] {
            let mut tight = spec(add);
            tight.side = side;
            tight.chamfer_nm = chamfer;
            let meander = plan(&tight).unwrap();
            assert_self_spacing(&meander.points, 400_000, 0.);
            assert!(meander.points.windows(2).all(|pair| pair[0] != pair[1]));
        }
    }
    // The smallest amplitude the floor allows still keeps the spacing.
    let mut floor = spec(1);
    floor.amplitude_max_nm = 600_000;
    floor.add_nm = Corners::Chamfer.gain(600_000., 200_000.).floor() as i64;
    let meander = plan(&floor).unwrap();
    assert_eq!(meander.amplitude_nm, (600_000, 600_000));
    assert_self_spacing(&meander.points, 400_000, 0.);
}

/// Bumps rise on the requested side: left of travel is toward negative y for a segment going
/// toward positive x, since y grows down the screen.
#[test]
fn bumps_rise_on_the_requested_side() {
    let left = plan(&spec(2_000_000)).unwrap();
    assert!(left.points.iter().all(|p| p.y_nm <= 0) && left.points.iter().any(|p| p.y_nm < 0));
    let mut right = spec(2_000_000);
    right.side = Side::Right;
    assert!(plan(&right).unwrap().points.iter().all(|p| p.y_nm >= 0));
    let mut both = spec(6_000_000);
    both.side = Side::Both;
    let points = plan(&both).unwrap().points;
    assert!(points.iter().any(|p| p.y_nm < 0) && points.iter().any(|p| p.y_nm > 0));
}

/// The side is taken looking from the segment's start point to its end point as drawn on screen,
/// with y growing down: the documented example (0, 0) to (10 mm, 0) has left above the line
/// (negative y). The same holds for the other three axis directions, and reversing a segment
/// swaps the sides.
#[test]
fn side_is_relative_to_the_direction_from_start_to_end_on_screen() {
    let far = 20_000_000;
    // End point, then the screen direction (dx, dy) in which left bumps must rise.
    let cases = [
        (Point { x_nm: far, y_nm: 0 }, (0, -1)),  // rightward: left is up the screen
        (Point { x_nm: -far, y_nm: 0 }, (0, 1)),  // leftward: left is down the screen
        (Point { x_nm: 0, y_nm: far }, (1, 0)),   // downward: left is toward +x
        (Point { x_nm: 0, y_nm: -far }, (-1, 0)), // upward: left is toward -x
    ];
    for (end, (lx, ly)) in cases {
        for (side, sign) in [(Side::Left, 1), (Side::Right, -1)] {
            let mut spec = spec(2_000_000);
            (spec.end, spec.side) = (end, side);
            let points = plan(&spec).unwrap().points;
            let offsets: Vec<i64> = points.iter().map(|p| sign * (p.x_nm * lx + p.y_nm * ly)).collect();
            assert!(offsets.iter().all(|&o| o >= 0) && offsets.iter().any(|&o| o > 0), "{side:?} toward {end:?}: {points:?}");
        }
    }
}

/// `from_nm` and `to_nm` keep every bump inside the range along the segment; the one-pitch
/// lead-in still applies at the segment's ends, and the length is still reached.
#[test]
fn bumps_stay_within_the_requested_range() {
    for layout in [Layout::Spread, Layout::Packed] {
        let mut ranged = spec(2_000_000);
        (ranged.from_nm, ranged.to_nm, ranged.layout) = (Some(2_000_000), Some(9_000_000), layout);
        let meander = plan(&ranged).unwrap();
        assert!((meander.added_nm - 2_000_000.).abs() <= 1., "{layout:?}");
        let off_line: Vec<i64> = meander.points.iter().filter(|p| p.y_nm != 0).map(|p| p.x_nm).collect();
        assert!(off_line.iter().all(|x| (2_000_000..=9_000_000).contains(x)), "{layout:?}: {off_line:?}");
        let bases: Vec<i64> = meander.points[1..meander.points.len() - 1].iter().map(|p| p.x_nm).collect();
        assert!(bases.iter().all(|x| (2_000_000..=9_000_000).contains(x)), "{layout:?}: the bump bases stay in range too");
    }
    // A range reaching the segment's ends keeps the lead-in of one pitch (400000 nm).
    let mut whole = spec(2_000_000);
    (whole.from_nm, whole.to_nm) = (Some(0), Some(20_000_000));
    let points = plan(&whole).unwrap().points;
    assert!(points[1..points.len() - 1].iter().all(|p| (400_000..=19_600_000).contains(&p.x_nm)));
    assert_eq!(points, plan(&spec(2_000_000)).unwrap().points, "the full range is the default");
}

/// A negative, empty, inverted or overlong range is refused, and one too short for a bump or
/// too short for the length names the range.
#[test]
fn refuses_a_bad_or_too_small_range() {
    for (from, to) in [(Some(-1), None), (Some(5_000_000), Some(5_000_000)), (Some(6_000_000), Some(5_000_000)), (None, Some(20_000_001))] {
        let mut bad = spec(1_000_000);
        (bad.from_nm, bad.to_nm) = (from, to);
        assert!(plan(&bad).unwrap_err().contains("0 <= from_nm < to_nm"), "{from:?} {to:?}");
    }
    let mut tight = spec(1_000_000);
    (tight.from_nm, tight.to_nm) = (Some(5_000_000), Some(6_000_000));
    let error = plan(&tight).unwrap_err();
    assert!(error.contains("leaves 1000000 nm for bumps"), "{error}");
    let mut full = spec(20_000_000);
    (full.from_nm, full.to_nm) = (Some(5_000_000), Some(10_000_000));
    let error = plan(&full).unwrap_err();
    assert!(error.contains("the range holds at most"), "{error}");
}

/// A segment too short for one bump, an addition beyond the segment's capacity, one smaller
/// than a minimum bump, and limits outside their ranges are refused with the limit named.
#[test]
fn refuses_what_the_segment_cannot_hold() {
    let mut short = spec(1_000_000);
    short.end.x_nm = 1_500_000;
    assert!(plan(&short).unwrap_err().contains("one bump needs at least"));
    let error = plan(&spec(200_000_000)).unwrap_err();
    assert!(error.contains("holds at most") && error.contains("amplitude_max_nm"), "{error}");
    assert!(plan(&spec(100)).unwrap_err().contains("less than one bump"));
    let mut points = spec(15_000_000);
    points.max_points = 10;
    assert!(plan(&points).unwrap_err().contains("point limit allows at most 1 bumps"));
    let mut chamfer = spec(1_000_000);
    chamfer.chamfer_nm = Some(250_000);
    assert!(plan(&chamfer).unwrap_err().contains("chamfer_nm"));
    let mut low = spec(1_000_000);
    low.amplitude_min_nm = Some(500_000);
    assert!(plan(&low).unwrap_err().contains("at least 600000 nm"));
    let mut inverted = spec(1_000_000);
    inverted.amplitude_max_nm = 599_999;
    assert!(plan(&inverted).unwrap_err().contains("below the minimum"));
    assert!(plan(&spec(0)).unwrap_err().contains("positive"));
    let mut between = spec(3_500_000);
    between.amplitude_min_nm = Some(1_000_000);
    between.amplitude_max_nm = 1_000_000;
    assert!(plan(&between).unwrap_err().contains("falls between"));
}

/// The default spread layout uses the most bumps whose amplitude still reaches the minimum, so
/// the meander stays as low as the length allows, and spaces them along the whole segment;
/// the packed layout uses the fewest bumps at up to the maximum amplitude in the middle.
#[test]
fn spread_bumps_stay_low_and_cover_the_segment() {
    let spread = plan(&spec(2_000_000)).unwrap();
    assert_eq!(spread.bumps, 2, "three bumps would fall below the 600000 nm minimum");
    assert!(spread.amplitude_nm.0 >= 600_000 && spread.amplitude_nm.1 < 800_000, "{:?}", spread.amplitude_nm);
    assert!((spread.added_nm - 2_000_000.).abs() <= 1.);
    let off_line: Vec<i64> = spread.points.iter().filter(|p| p.y_nm != 0).map(|p| p.x_nm).collect();
    let (first, last) = (*off_line.first().unwrap(), *off_line.last().unwrap());
    assert!(first < 6_000_000 && last > 14_000_000, "spread from {first} to {last}");
    assert!(first >= 400_000 && last <= 19_600_000, "one pitch of lead-in at each end");
    assert!((first - (20_000_000 - last)).abs() <= 400_000, "spread symmetrically");

    let mut packed = spec(2_000_000);
    packed.layout = Layout::Packed;
    let packed = plan(&packed).unwrap();
    assert_eq!(packed.bumps, 1);
    assert!(packed.amplitude_nm.0 > spread.amplitude_nm.1, "packing needs higher bumps");
    assert!((packed.added_nm - 2_000_000.).abs() <= 1.);
    // The spread layout keeps the self-spacing at every bump count the segment holds.
    for add in [1_000_000, 5_000_000, 9_000_000, 20_000_000, 30_000_000] {
        for side in [Side::Left, Side::Both] {
            let mut many = spec(add);
            many.side = side;
            let meander = plan(&many).unwrap();
            assert_self_spacing(&meander.points, 400_000, 0.);
            assert!((meander.added_nm - add as f64).abs() <= 1., "{add}");
        }
    }
}

/// The capacity at `amplitude_max_nm` is what the segment holds with every bump at that height:
/// planning it succeeds in both layouts with full-height bumps, and a micrometre more is refused.
#[test]
fn capacity_is_the_most_the_segment_holds_at_full_height() {
    for height in [600_000, 1_000_000, 1_500_000] {
        let mut full = spec(0);
        full.amplitude_max_nm = height;
        let most = capacity(&full).unwrap();
        for layout in [Layout::Spread, Layout::Packed] {
            let mut at = full;
            at.add_nm = most;
            at.layout = layout;
            let meander = plan(&at).unwrap();
            assert_eq!(meander.amplitude_nm, (height, height), "{height} {layout:?}");
            assert!((meander.added_nm - most as f64).abs() <= 1., "{height} {layout:?}");
            at.add_nm = most + 1_000;
            assert!(plan(&at).unwrap_err().contains("holds at most"), "{height} {layout:?}: a micrometre more fits");
        }
    }
    let mut short = spec(0);
    short.end.x_nm = 1_500_000;
    assert!(capacity(&short).unwrap_err().contains("one bump needs at least"));
}

/// A cap gets the most some bump count adds up to it. On a 4 mm segment holding three bumps of
/// 0.45 to 0.6 mm, 0.9 mm falls between one and two bumps and gets one full-height bump; as the
/// cap grows the result never falls, never passes the cap, and plans in both layouts (#2100).
#[test]
fn at_most_takes_the_most_a_bump_count_reaches_under_the_cap() {
    let mut base = spec(0);
    (base.end.x_nm, base.spacing_nm, base.amplitude_max_nm) = (4_000_000, 100_000, 600_000);
    let (least, one) = (Corners::Chamfer.gain(450_000., 150_000.), Corners::Chamfer.gain(600_000., 150_000.).floor() as i64);
    assert_eq!(at_most(&base, 900_000).unwrap(), one);
    // A cap exactly at two bumps' lowest length gets two bumps, in both layouts.
    let two = (2. * least).ceil() as i64;
    assert_eq!(at_most(&base, two).unwrap(), two);
    for layout in [Layout::Spread, Layout::Packed] {
        let mut at = base;
        (at.add_nm, at.layout) = (two, layout);
        assert_eq!(plan(&at).unwrap().bumps, 2, "{layout:?}");
    }
    // Just above one bump's floored top, which the planner can still take by rounding, the
    // result stays at that top rather than rising for one cap and falling for the next.
    for layout in [Layout::Spread, Layout::Packed] {
        for cap in [one, one + 1, one + 2] {
            assert_eq!(at_most(&Spec { layout, ..base }, cap).unwrap(), one, "{layout:?} cap {cap}");
        }
    }
    // Below one bump of the minimum amplitude the cap comes back for `plan` to refuse.
    assert_eq!(at_most(&base, 500_000).unwrap(), 500_000);
    let most = capacity(&base).unwrap();
    for layout in [Layout::Spread, Layout::Packed] {
        let mut previous = 0;
        let mut cap = least.ceil() as i64 + 1;
        while cap <= most + 500_000 {
            let add = at_most(&Spec { layout, ..base }, cap).unwrap();
            assert!(add <= cap && add >= previous, "{layout:?} cap {cap}: {add} after {previous}");
            let mut at = base;
            (at.add_nm, at.layout) = (add, layout);
            let meander = plan(&at).unwrap_or_else(|error| panic!("{layout:?} cap {cap}, add {add}: {error}"));
            assert!((meander.added_nm - add as f64).abs() <= 1., "{layout:?} cap {cap}");
            previous = add;
            cap += 7_919;
        }
        assert_eq!(previous, most, "{layout:?}: a cap past the capacity gets all of it");
    }
}

/// A cap at the lowest length of two bumps, which the planner accepts by rounding each bump's
/// height to the nanometre, gets two bumps rather than one, in both layouts.
#[test]
fn at_most_keeps_a_count_the_planner_accepts_by_rounding() {
    let mut base = spec(0);
    (base.end.x_nm, base.width_nm, base.spacing_nm) = (30_000_000, 250_000, 750_000);
    (base.amplitude_min_nm, base.amplitude_max_nm) = (Some(1_500_000), 1_500_000);
    let two = 2. * Corners::Chamfer.gain(1_500_000., 500_000.);
    let cap = two.floor() as i64;
    assert!(two.ceil() as i64 > cap, "the case needs a fractional two-bump length: {two}");
    for layout in [Layout::Spread, Layout::Packed] {
        let at = Spec { layout, ..base };
        assert!(plan(&Spec { add_nm: cap, ..at }).is_ok(), "{layout:?}: the planner accepts {cap}");
        assert_eq!(at_most(&at, cap).unwrap(), cap, "{layout:?}");
        assert_eq!(plan(&Spec { add_nm: cap, ..at }).unwrap().bumps, 2, "{layout:?}");
    }
}

/// When the point limit, not the segment's length, caps the bumps, the refusal names the limit.
#[test]
fn the_point_limit_is_named_when_it_caps_the_bumps() {
    let mut few = spec(15_000_000);
    few.max_points = 2 + 8 * 2;
    let error = plan(&few).unwrap_err();
    assert!(error.contains("the path point limit allows at most 2 bumps"), "{error}");
    // Where the segment and the point limit both allow the same count, the limit is named too:
    // a longer segment would not hold more.
    let mut tied = spec(15_000_000);
    tied.end.x_nm = 4_000_000;
    tied.max_points = 2 + 8 * 2;
    let error = plan(&tied).unwrap_err();
    assert!(error.contains("the path point limit allows at most 2 bumps"), "{error}");
    let error = plan(&spec(60_000_000)).unwrap_err();
    assert!(error.contains("the segment holds at most"), "{error}");
}

/// `spec` with round bumps.
fn round(add_nm: i64) -> Spec {
    Spec { corners: Corners::Round, ..spec(add_nm) }
}

/// The path as short straight chords, for distances.
fn chords(meander: &Meander) -> Vec<Vec<Point>> {
    let piece = |(segment, pair): (usize, &[Point])| match meander.arcs.iter().find(|arc| arc.segment == segment) {
        Some(arc) => ArcGeometry::from_stroke(arc.center, pair[0], pair[1], arc.direction, 100_000).unwrap().display_points(10.),
        None => pair.to_vec(),
    };
    meander.points.windows(2).enumerate().map(piece).collect()
}

/// Every bump ends in a half circle one pitch across, neighbours join in another, and quarter
/// circles lead in and out, tangent to the legs.
#[test]
fn round_bumps_end_in_half_circles_of_the_pitch() {
    let plan = plan(&Spec { layout: Layout::Packed, ..round(6_000_000) }).unwrap();
    assert!(plan.bumps >= 2, "{plan:?}");
    assert_eq!((plan.pitch_nm, plan.chamfer_nm), (400_000, 200_000));
    assert_eq!(plan.arcs.len(), 2 * plan.bumps + 1, "one arc per top, one between bumps and one at each end");
    let sweeps: Vec<f64> = plan
        .arcs
        .iter()
        .map(|arc| {
            let (start, end) = (plan.points[arc.segment], plan.points[arc.segment + 1]);
            let geometry = ArcGeometry::from_stroke(arc.center, start, end, arc.direction, 100_000).unwrap();
            assert!((geometry.radius() - 200_000.).abs() < 1.5);
            geometry.sweep().to_degrees()
        })
        .collect();
    let ends = [sweeps[0], sweeps[sweeps.len() - 1]];
    assert!(ends.iter().all(|sweep| (sweep - 90.).abs() < 0.01), "{sweeps:?}");
    assert!(sweeps[1..sweeps.len() - 1].iter().all(|sweep| (sweep - 180.).abs() < 0.01), "{sweeps:?}");
    let highest = chords(&plan).iter().flatten().map(|p| p.y_nm).min().unwrap();
    assert!((highest + plan.amplitude_nm.1).abs() <= 2, "left is up, as high as the amplitude says: {highest}");
}

/// Round bumps reach the length at any angle, on either side, in both layouts, and legs keep
/// the pitch.
#[test]
fn round_bumps_reach_the_length_and_keep_the_spacing() {
    for (x_nm, y_nm) in [(20_000_000, 0), (0, -20_000_000), (14_142_135, 14_142_137), (-17_320_509, 9_999_998)] {
        for side in [Side::Left, Side::Right, Side::Both] {
            for (layout, add) in [(Layout::Spread, 2_345_678), (Layout::Packed, 9_876_543)] {
                for spacing_nm in [200_000, 150_001, 450_000] {
                    let plan = plan(&Spec { end: Point { x_nm, y_nm }, side, layout, spacing_nm, ..round(add) }).unwrap();
                    assert!((plan.added_nm - add as f64).abs() < 100., "{} for {add}", plan.added_nm);
                    let pieces = chords(&plan);
                    // Pieces less than half a circle apart along the path are parts of one curve.
                    let turn = std::f64::consts::PI * plan.chamfer_nm as f64 - 25.;
                    for i in 0..pieces.len() {
                        for j in (i + 3..pieces.len()).filter(|&j| pieces[i + 1..j].iter().map(|piece| polyline_length(piece)).sum::<f64>() >= turn) {
                            let near = |a: &[Point], b: &[Point]| segment_distance(a[0], a[1], b[0], b[1]);
                            let gap = pieces[i].windows(2).flat_map(|a| pieces[j].windows(2).map(move |b| near(a, b))).fold(f64::INFINITY, f64::min);
                            assert!(gap >= (200_000 + spacing_nm) as f64 - 25., "pieces {i} and {j} are {gap} nm apart: {plan:?}");
                        }
                    }
                }
            }
        }
    }
}

/// The lowest round bump with a full half circle is one pitch high and takes two pitches of track.
#[test]
fn a_half_circle_bump_is_one_pitch_high() {
    let tight = Spec { width_nm: 150_000, spacing_nm: 450_000, amplitude_max_nm: 600_000, ..round(1) };
    let end = |x_nm| Point { x_nm, y_nm: 0 };
    let most = capacity(&Spec { end: end(2_400_000), ..tight }).unwrap();
    let lowest = plan(&Spec { end: end(2_400_000), add_nm: most, ..tight }).unwrap();
    assert_eq!((lowest.bumps, lowest.amplitude_nm.1), (1, 600_000));
    // A nanometre less track holds a slightly lower one, or none when that height is required.
    let less = capacity(&Spec { end: end(2_399_000), ..tight }).unwrap();
    assert!(less < most && less > most * 9 / 10, "{less} against {most}");
    let tight = Spec { amplitude_min_nm: Some(600_000), ..tight };
    assert!(capacity(&Spec { end: end(2_399_000), ..tight }).unwrap_err().contains("one bump needs at least 2400000 nm"));
    // The spacing that the refusal suggests fits.
    let short = Spec { end: end(1_900_000), amplitude_max_nm: 1_000_000, ..tight };
    let refused = capacity(&short).unwrap_err();
    assert!(refused.contains("; spacing_nm 325000 nm or less fits one"), "{refused}");
    assert!(capacity(&Spec { spacing_nm: 325_000, ..short }).is_ok());
    // Without anything at the ends to keep clear of, two pitches of track are enough.
    assert!(capacity(&Spec { end: end(1_200_000), leads_nm: Some((0, 0)), ..tight }).is_ok());
    assert!(capacity(&Spec { end: end(1_199_000), leads_nm: Some((0, 0)), ..tight }).unwrap_err().contains("at least 1200000 nm"));
}

/// Round bumps lower than their half circle become waves of the same radius, down to 10 um. They add
/// what is asked, are as high as reported, take less track and stay smooth.
#[test]
fn low_round_bumps_are_waves_of_the_same_radius() {
    for (x_nm, y_nm) in [(20_000_000, 0), (14_142_135, 14_142_137), (-17_320_509, 9_999_998)] {
        for spacing_nm in [1_000, 200_000, 450_000] {
            for height in [10_000, 50_000, 150_000, 200_999] {
                let base = Spec { end: Point { x_nm, y_nm }, width_nm: 150_000, spacing_nm, amplitude_max_nm: height, ..round(1) };
                let most = capacity(&base).unwrap();
                for layout in [Layout::Spread, Layout::Packed] {
                    let plan = plan(&Spec { add_nm: most, layout, ..base }).unwrap();
                    let case = format!("{x_nm} {spacing_nm} {height} {layout:?}");
                    // More bumps a little lower can add more than the most that fit at the full height.
                    assert!(plan.amplitude_nm.1 <= height && plan.amplitude_nm.1 > height * 4 / 5, "{case}: {:?}", plan.amplitude_nm);
                    assert!((plan.added_nm - most as f64).abs() <= 2. * plan.bumps as f64, "{case}: {} for {most}", plan.added_nm);
                    let (first, second) = (plan.arcs[0], plan.arcs[1]);
                    let radius = |arc: &PathArc| {
                        let at = plan.points[arc.segment];
                        ((at.x_nm - arc.center.x_nm) as f64).hypot((at.y_nm - arc.center.y_nm) as f64)
                    };
                    let expected = plan.chamfer_nm as f64;
                    assert!((radius(&first) - expected).abs() < 4. && (radius(&second) - expected).abs() < 4., "{case}");
                }
            }
        }
    }
    let tight = Spec { width_nm: 150_000, spacing_nm: 450_000, amplitude_max_nm: 100_000, ..round(1) };
    let one = Spec { end: Point { x_nm: 900_000, y_nm: 0 }, leads_nm: Some((0, 0)), ..tight };
    assert!(capacity(&one).is_ok(), "a low bump takes less than two pitches, 1200000 nm");
    // Without a requested minimum a small addition gets one low bump; with one it is refused.
    let little = Spec { amplitude_max_nm: 1_000_000, add_nm: 50_000, ..tight };
    let low = plan(&little).unwrap();
    assert!(low.bumps == 1 && low.amplitude_nm.1 < 600_000, "{low:?}");
    assert!(plan(&Spec { amplitude_min_nm: Some(600_000), ..little }).unwrap_err().contains("less than one bump of amplitude 600000 nm"));
    assert!(plan(&Spec { amplitude_min_nm: Some(9_999), ..little }).unwrap_err().contains("at least 10000 nm"));
}

/// With a largest height below the half circle, a length between what whole counts of bumps of that
/// height add is met by lower waves, in both layouts.
#[test]
fn low_waves_reach_every_length_between_bump_counts() {
    let tight = Spec { width_nm: 150_000, spacing_nm: 450_000, amplitude_max_nm: 300_000, ..round(1) };
    let most = capacity(&tight).unwrap();
    for layout in [Layout::Spread, Layout::Packed] {
        for tenth in 1..=10 {
            let wanted = most * tenth / 10;
            let plan = plan(&Spec { add_nm: wanted, layout, ..tight }).unwrap();
            assert!(plan.amplitude_nm.1 <= 300_000, "{layout:?} {wanted}: {plan:?}");
            assert!((plan.added_nm - wanted as f64).abs() <= 2. * plan.bumps as f64, "{layout:?}: {} for {wanted}", plan.added_nm);
        }
    }
}

/// How many round bumps fit is judged at the height they get, not at the largest allowed: a low wave
/// takes less track, and raising only the largest height never takes a length away.
#[test]
fn lower_waves_fit_where_the_largest_height_does_not() {
    let tight = Spec { width_nm: 150_000, spacing_nm: 450_000, ..round(1) };
    let end = |x_nm| Point { x_nm, y_nm: 0 };
    let two = Spec { end: end(3_580_000), amplitude_max_nm: 600_000, add_nm: 850_000, ..tight };
    assert_eq!(at_most(&two, 850_000).unwrap(), 850_000);
    assert!(capacity(&two).unwrap() >= 850_000);
    for layout in [Layout::Spread, Layout::Packed] {
        let plan = plan(&Spec { layout, ..two }).unwrap();
        assert_eq!(plan.bumps, 2, "{layout:?}");
        assert!((plan.added_nm - 850_000.).abs() < 5., "{layout:?}: {plan:?}");
    }
    for (x_nm, add_nm) in [(1_900_000, 30_000), (2_100_000, 50_000)] {
        let mut most = 0;
        for amplitude_max_nm in [100_000, 130_000, 160_000, 300_000, 600_000, 1_000_000, 20_000_000] {
            let case = format!("{x_nm} nm, at most {amplitude_max_nm} nm high");
            let spec = Spec { end: end(x_nm), amplitude_max_nm, add_nm, ..tight };
            let held = capacity(&spec).unwrap();
            assert!(held >= most, "{case}: {held} after {most}");
            most = held;
            assert_eq!(at_most(&spec, add_nm).unwrap(), add_nm.min(held), "{case}");
            if held < add_nm {
                continue;
            }
            for layout in [Layout::Spread, Layout::Packed] {
                let low = plan(&Spec { layout, ..spec }).unwrap();
                assert!((low.added_nm - add_nm as f64).abs() < 5., "{case}, {layout:?}: {low:?}");
            }
            let fitted = fitting(&spec, None, |_| None, plan).unwrap();
            assert!((fitted.added_nm - add_nm as f64).abs() < 5., "{case}: {fitted:?}");
        }
        assert!(most >= add_nm);
    }
}

/// A bump pitch sets the distance between bumps in both layouts, and one the spacing does not
/// allow is refused with the least that works.
#[test]
fn a_bump_pitch_spaces_the_bumps() {
    for (corners, least) in [(Corners::Round, 800_000), (Corners::Chamfer, 1_600_000)] {
        for layout in [Layout::Spread, Layout::Packed] {
            let wanted = Spec { corners, layout, bump_pitch_nm: Some(2_500_000), ..spec(7_000_000) };
            let plan = plan(&wanted).unwrap();
            assert!(plan.bumps >= 2, "{plan:?}");
            assert_eq!(plan.bump_pitch_nm, Some(2_500_000));
            assert!((plan.added_nm - 7_000_000.).abs() < 100.);
            let tight = Spec { bump_pitch_nm: Some(least - 1), ..wanted };
            assert!(super::plan(&tight).unwrap_err().contains(&format!("at least {least} nm")));
            assert!(super::plan(&Spec { bump_pitch_nm: Some(least), ..wanted }).is_ok());
        }
    }
}
