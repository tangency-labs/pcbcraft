//! Open ends of a pair that is already routed part of the way, so that a new route of the same
//! pair can meet them.
use super::*;
use pcbcraft_engine::board::track::{BoardPair, SidewaysStep};
use std::collections::{HashMap, HashSet};

/// Two open track ends side by side, one of each member, that a route can run straight into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OpenPair {
    pub(super) layer: Uuid,
    /// The end of the positive member's track, then of the negative member's.
    pub(super) ends: [Point; 2],
    /// The direction in which the tracks go on from there, as steps of -1, 0 or 1 on each axis.
    onward: (i64, i64),
    /// The distance between the tracks, centre to centre, and the width of the narrower one.
    pitch_nm: i64,
    width_nm: i64,
}

/// How a route is to come to open ends.
#[derive(Clone, Copy)]
pub(super) struct Approach {
    /// How far off their line a last vertex still counts as meant to be on it.
    pub(super) near_nm: i64,
    /// The straight run that leaves room for a bend at either end of it.
    pub(super) lead_nm: i64,
    /// Corners of 90° instead of 45°.
    pub(super) orthogonal: bool,
    /// Turn at once, instead of running straight on first.
    pub(super) flipped: bool,
    /// From pads, the axis straight out between them.
    pub(super) exit: (i64, i64),
}

/// An end of a track or arc: the direction in which its copper goes on from there, and its width.
#[derive(Clone, Copy)]
struct End {
    layer: Uuid,
    at: Point,
    onward: (i64, i64),
    width_nm: i64,
}

/// `(x, y)` as steps of -1, 0 or 1, if it is horizontal, vertical or at 45° to within `slack`.
fn octilinear((x, y): (f64, f64), slack: f64) -> Option<(i64, i64)> {
    let length = x.hypot(y);
    let step = |value: f64| if value.abs() <= slack { 0 } else { value.signum() as i64 };
    if length <= slack {
        return None;
    }
    let straight = x.abs() <= slack || y.abs() <= slack;
    (straight || (x.abs() - y.abs()).abs() <= slack).then(|| (step(x), step(y)))
}

/// How far `to` lies ahead of `from` along `d`, and how far beside it. Both are in steps of `d`'s
/// axes, so on a diagonal they are √2 times the length.
fn along_and_beside(from: Point, to: Point, d: (i64, i64)) -> (i64, i64) {
    let (x, y) = (to.x_nm - from.x_nm, to.y_nm - from.y_nm);
    (x * d.0 + y * d.1, x * d.1 - y * d.0)
}

/// The places on any layer where both members of `pair` end in the open side by side. None on a board whose copper
/// nets cannot be resolved, such as one with teardrops.
pub(super) fn open_pairs(view: BoardView<'_>, pair: &BoardPair) -> Vec<OpenPair> {
    let Ok(copper) = view.copper_presentation(false) else { return Vec::new() };
    let [positive, negative] = [pair.positive, pair.negative].map(|membership| {
        let name = view.net_membership_name(membership);
        open_ends(view, |id| name.is_some() && copper.names.get(&id) == name.as_ref())
    });
    // An optional snap target must not allocate a Cartesian product on fragmented nets.
    if positive.len().saturating_mul(negative.len()) > 65_536 {
        return Vec::new();
    }
    let mut found = Vec::new();
    for a in &positive {
        for b in &negative {
            if a.layer != b.layer || a.onward != b.onward {
                continue;
            }
            let (ahead, beside) = along_and_beside(a.at, b.at, a.onward);
            let scale = if a.onward.0 != 0 && a.onward.1 != 0 { std::f64::consts::SQRT_2 } else { 1. };
            let width_nm = a.width_nm.min(b.width_nm);
            if ahead.abs() as f64 / scale <= width_nm as f64 {
                found.push(OpenPair {
                    layer: a.layer,
                    ends: [a.at, b.at],
                    onward: a.onward,
                    pitch_nm: (beside.abs() as f64 / scale).round() as i64,
                    width_nm,
                });
            }
        }
    }
    found
}

/// The ends of the tracks and arcs on a net, picked by `on_net`, that touch no pad, via or other
/// copper of that net.
fn open_ends(view: BoardView<'_>, on_net: impl Fn(Uuid) -> bool) -> Vec<End> {
    let tracks: Vec<_> = view.tracks().iter().filter(|track| on_net(track.id)).collect();
    let arcs: Vec<_> =
        view.arc_tracks().iter().filter(|arc| on_net(arc.id)).filter_map(|arc| Some((arc, ArcGeometry::from_track(arc).ok()?))).collect();
    let vias: Vec<_> = view.vias().iter().filter(|via| on_net(via.id)).collect();
    let mut ends: Vec<(Uuid, End)> = Vec::new();
    for track in &tracks {
        for (at, other) in [(track.start, track.end), (track.end, track.start)] {
            let course = ((other.x_nm - at.x_nm) as f64, (other.y_nm - at.y_nm) as f64);
            // Offset tracks are rounded to whole nanometres.
            if let Some(onward) = octilinear(course, 3.) {
                ends.push((track.id, End { layer: track.layer, at, onward, width_nm: track.width_nm }));
            }
        }
    }
    for (arc, _) in &arcs {
        let clockwise = arc.direction == pcbcraft_engine::board::arc::Direction::Clockwise;
        for (at, ahead) in [(arc.start, 1.), (arc.end, -1.)] {
            let (x, y) = ((at.x_nm - arc.center.x_nm) as f64, (at.y_nm - arc.center.y_nm) as f64);
            let sign = if clockwise { ahead } else { -ahead };
            if let Some(onward) = octilinear((-y * sign, x * sign), 10.) {
                ends.push((arc.id, End { layer: arc.layer, at, onward, width_nm: arc.width_nm }));
            }
        }
    }
    // Nearly every end lies exactly on the next item's or on a via, which a lookup tells. Only the few that
    // are left are measured against the rest of the net.
    let mut met: HashMap<(Uuid, i64, i64), usize> = HashMap::new();
    for (_, end) in &ends {
        *met.entry((end.layer, end.at.x_nm, end.at.y_nm)).or_default() += 1;
    }
    let on_via: HashSet<_> = vias.iter().map(|via| (via.at.x_nm, via.at.y_nm)).collect();
    ends.retain(|(_, End { layer, at, .. })| met[&(*layer, at.x_nm, at.y_nm)] == 1 && !on_via.contains(&(at.x_nm, at.y_nm)));
    // Bound the fallback geometry checks after removing exact neighbours.
    const MAX_PROBES: usize = 2_000_000;
    if ends.len().saturating_mul(tracks.len() + arcs.len() + vias.len()) > MAX_PROBES {
        return Vec::new();
    }
    let free = |id: Uuid, end: &End| {
        let reach = |width_nm: i64| width_nm as f64 / 2.;
        let touched = tracks.iter().any(|track| {
            track.id != id && track.layer == end.layer && {
                let (along, _) = pcbcraft_engine::board::movement::track_projection(end.at, track);
                let on = |a: i64, b: i64| a as f64 + (b - a) as f64 * along.clamp(0., 1.);
                let (x, y) = (on(track.start.x_nm, track.end.x_nm), on(track.start.y_nm, track.end.y_nm));
                (x - end.at.x_nm as f64).hypot(y - end.at.y_nm as f64) <= reach(track.width_nm)
            }
        }) || arcs.iter().any(|(arc, geometry)| {
            arc.id != id && arc.layer == end.layer && geometry.distance_to_point((end.at.x_nm as f64, end.at.y_nm as f64)) <= reach(arc.width_nm)
        }) || vias.iter().any(|via| super::course::distance2(via.at, end.at) as f64 <= reach(via.diameter_nm).powi(2));
        !touched
    };
    ends.retain(|(id, end)| free(*id, end));
    if ends.is_empty() {
        return Vec::new();
    }
    let lands: Vec<_> = view.footprints().flat_map(|footprint| footprint.pads).collect();
    if ends.len().saturating_mul(lands.len()) > MAX_PROBES {
        return Vec::new();
    }
    ends.retain(|(_, end)| !lands.iter().any(|pad| pad.copper_land_on(end.layer).is_some_and(|land| land.contains_point(end.at))));
    ends.into_iter().map(|(_, end)| end).collect()
}

impl OpenPair {
    /// The positive member must remain on the same side of the run at both ends.
    pub(super) fn matches_order(&self, pads: [Point; 2], fixed: &[Point]) -> bool {
        let [a, b] = pads;
        let [first, next, ..] = fixed else { return true };
        let heading = ((next.x_nm - first.x_nm).signum(), (next.y_nm - first.y_nm).signum());
        let start = along_and_beside(b, a, heading).1;
        let end = along_and_beside(self.ends[1], self.ends[0], self.onward).1;
        (start >= 0) == (end >= 0)
    }

    /// Whether tracks `pitch_nm` apart, centre to centre, run straight into these: each has to land
    /// on the old one.
    pub(super) fn fits(&self, pitch_nm: i64) -> bool {
        (self.pitch_nm - pitch_nm).abs() <= self.width_nm / 2
    }

    /// The point midway between the two ends, level with the one that is farther back, so both new
    /// tracks reach their end.
    pub(super) fn middle(&self) -> Point {
        let [a, b] = self.ends;
        let (dx, dy) = self.onward;
        let mut middle = Point { x_nm: (a.x_nm + b.x_nm).div_euclid(2), y_nm: (a.y_nm + b.y_nm).div_euclid(2) };
        let ahead = [a, b].map(|end| along_and_beside(middle, end, self.onward).0).into_iter().max().unwrap_or(0);
        let step = if dx != 0 && dy != 0 { ahead / 2 } else { ahead };
        middle.x_nm += dx * step;
        middle.y_nm += dy * step;
        middle
    }

    /// Whether the pointer is on the two ends or between them.
    pub(super) fn under(&self, pointer: Pos2, camera: &Camera, rect: Rect) -> bool {
        let [a, b] = self.ends.map(|end| camera.screen(end, rect));
        let along = if a == b { 0. } else { ((pointer - a).dot(b - a) / (b - a).length_sq()).clamp(0., 1.) };
        pointer.distance(a + (b - a) * along) <= SNAP_PX * 1.5
    }

    /// The fixed centerline vertices and steps extended to [`Self::middle`], arriving in the
    /// direction in which the tracks go on.
    ///
    /// A sideways step absorbs a small offset without moving a fixed vertex:
    /// the grid of the new route seldom meets the one of the old. From elsewhere the route runs
    /// straight out of the pads or on from the vertex, turns by 45° and turns again in line with the
    /// tracks. Without room for that, or flipped, it bends once, or a second time `lead_nm` before the
    /// ends. The command explains a course it cannot follow.
    pub(super) fn course(
        &self,
        points: &[Point],
        steps: &[SidewaysStep],
        Approach { near_nm, lead_nm, orthogonal, flipped, exit }: Approach,
    ) -> (Vec<Point>, Vec<SidewaysStep>) {
        let (to, d) = (self.middle(), self.onward);
        let (mut line, mut steps) = (points.to_vec(), steps.to_vec());
        let Some(&last) = line.last() else { return (vec![to], steps) };
        let at = line.len() - 1;
        let (ahead, beside) = along_and_beside(last, to, d);
        let parallel = at.checked_sub(1).is_some_and(|i| along_and_beside(line[i], last, d).1 == 0);
        if ahead > 0 && beside.abs() <= near_nm && (at == 0 || parallel || beside == 0) {
            // Only the unfixed start between the pads can move to meet the centreline.
            if at == 0 {
                line[0] = Point { x_nm: to.x_nm - d.0 * ahead_on(d, ahead), y_nm: to.y_nm - d.1 * ahead_on(d, ahead) };
            } else if beside != 0 {
                steps.push(SidewaysStep { at, early: false });
            }
            line.push(to);
            return (line, steps);
        }
        let out = match at.checked_sub(1) {
            Some(before) => (last.x_nm - line[before].x_nm, last.y_nm - line[before].y_nm),
            None => {
                let sign = if (to.x_nm - last.x_nm) * exit.0 + (to.y_nm - last.y_nm) * exit.1 < 0 { -1 } else { 1 };
                (exit.0 * sign, exit.1 * sign)
            }
        };
        // Where the line of the open tracks lies behind the way the route leaves `last`, as past a
        // join's stub, reaching it at an angle would turn back: the route turns their way at once
        // and steps sideways onto their line halfway, at once so that it runs straight into the ends,
        // leaving the step as much room ahead as it is wide.
        let dot = |a: (i64, i64), b: (i64, i64)| i128::from(a.0) * i128::from(b.0) + i128::from(a.1) * i128::from(b.1);
        let first = (ahead - beside.abs()) / 2;
        if first > 0 && at > 0 && dot((to.x_nm - last.x_nm, to.y_nm - last.y_nm), out) < 0 && dot(out, d) >= 0 {
            let first = ahead_on(d, first);
            line.push(Point { x_nm: last.x_nm + d.0 * first, y_nm: last.y_nm + d.1 * first });
            steps.push(SidewaysStep { at: at + 1, early: true });
            line.push(to);
            return (line, steps);
        }
        if !orthogonal
            && !flipped
            && let Some(between) = straight_out(last, (out.0.signum(), out.1.signum()), to, d, lead_nm)
        {
            line.extend(between);
            line.push(to);
            return (line, steps);
        }
        let arriving = |from: Point, to: Point| {
            let mut ways = bends(from, to, orthogonal);
            if flipped {
                ways.reverse();
            }
            ways
        };
        let onto = |from: Point, to: Point| octilinear(((to.x_nm - from.x_nm) as f64, (to.y_nm - from.y_nm) as f64), 0.);
        if let Some(bend) = arriving(last, to).into_iter().find(|bend| onto(*bend, to) == Some(d)) {
            line.extend([bend, to]);
            return (line, steps);
        }
        let lead = ahead_on(d, if d.0 != 0 && d.1 != 0 { (lead_nm as f64 * std::f64::consts::SQRT_2).ceil() as i64 } else { lead_nm });
        let before = Point { x_nm: to.x_nm - d.0 * lead, y_nm: to.y_nm - d.1 * lead };
        // The way whose last leg turns least into the open tracks.
        let turn = |bend: &Point| onto(*bend, before).map_or(i64::MIN, |leg| leg.0 * d.0 + leg.1 * d.1);
        let ways = arriving(last, before);
        let best = ways.iter().copied().reduce(|best, next| if turn(&next) > turn(&best) { next } else { best });
        line.extend(best.filter(|bend| *bend != last && *bend != before));
        line.extend([before, to].into_iter().filter(|point| *point != last));
        (line, steps)
    }
}

/// `steps` along `d`, as counted by [`along_and_beside`], on each axis of `d`.
fn ahead_on(d: (i64, i64), steps: i64) -> i64 {
    if d.0 != 0 && d.1 != 0 { steps / 2 } else { steps }
}

/// The two bends of a 45° leg between a run from `from` along `out` and one along `d` to `to`, with at
/// least `lead` before and after it. None unless both directions are horizontal or vertical and that
/// leg takes the route from the one line to the other.
fn straight_out(from: Point, out: (i64, i64), to: Point, d: (i64, i64), lead: i64) -> Option<[Point; 2]> {
    if [out, d].iter().any(|axis| (axis.0 == 0) == (axis.1 == 0)) {
        return None;
    }
    let (ahead, beside) = along_and_beside(from, to, out);
    let (first, last) = if out == d {
        // A step sideways, as near to the ends as it fits.
        (ahead - beside.abs() - lead, lead)
    } else {
        let level = along_and_beside(from, to, d).0;
        let diagonal = ahead.min(level) - lead;
        if diagonal <= 0 {
            return None;
        }
        (ahead - diagonal, level - diagonal)
    };
    (first >= lead).then(|| {
        [Point { x_nm: from.x_nm + out.0 * first, y_nm: from.y_nm + out.1 * first }, Point { x_nm: to.x_nm - d.0 * last, y_nm: to.y_nm - d.1 * last }]
    })
}

/// The two points where a route from `from` to `to` can bend once: with 45° corners straight first
/// or diagonally first, else horizontally or vertically first.
fn bends(from: Point, to: Point, orthogonal: bool) -> Vec<Point> {
    let (x, y) = (to.x_nm - from.x_nm, to.y_nm - from.y_nm);
    if orthogonal {
        return vec![Point { x_nm: to.x_nm, y_nm: from.y_nm }, Point { x_nm: from.x_nm, y_nm: to.y_nm }];
    }
    let diagonal = x.abs().min(y.abs());
    let (dx, dy) = (x.signum() * diagonal, y.signum() * diagonal);
    vec![Point { x_nm: to.x_nm - dx, y_nm: to.y_nm - dy }, Point { x_nm: from.x_nm + dx, y_nm: from.y_nm + dy }]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    /// Open ends 300 µm apart that go on downwards from around (10 mm, 5 mm).
    fn down() -> OpenPair {
        OpenPair {
            layer: Uuid::nil(),
            ends: [p(9_850_000, 5_000_000), p(10_150_000, 5_000_000)],
            onward: (0, 1),
            pitch_nm: 300_000,
            width_nm: 200_000,
        }
    }

    /// Flipped, from pads that lie one above the other.
    const APPROACH: Approach = Approach { near_nm: 150_000, lead_nm: 1_000_000, orthogonal: false, flipped: true, exit: (1, 0) };

    fn course(points: &[Point], orthogonal: bool) -> Vec<Point> {
        let (line, steps) = down().course(points, &[], Approach { orthogonal, ..APPROACH });
        assert!(steps.is_empty());
        line
    }

    /// Whatever the posture, the route arrives from above and bends only as often as it must.
    #[test]
    fn a_route_arrives_in_line_with_the_open_tracks() {
        let end = p(10_000_000, 5_000_000);
        assert_eq!(course(&[p(2_000_000, 1_000_000)], true), [p(2_000_000, 1_000_000), p(10_000_000, 1_000_000), end]);
        assert_eq!(course(&[p(8_000_000, 1_000_000)], false), [p(8_000_000, 1_000_000), p(10_000_000, 3_000_000), end]);
        // With 45° corners a wide and low approach cannot end vertically with one bend.
        let line = course(&[p(2_000_000, 1_000_000)], false);
        assert_eq!(line[line.len() - 2..], [p(10_000_000, 4_000_000), end]);
        assert!(line.windows(2).all(|leg| octilinear(((leg[1].x_nm - leg[0].x_nm) as f64, (leg[1].y_nm - leg[0].y_nm) as f64), 0.).is_some()));
    }

    /// Past a join's stub that overshoots the open tracks' line, the route turns their way at once
    /// and steps sideways onto it halfway instead of turning back at an angle.
    #[test]
    fn a_route_past_the_line_steps_back_onto_it() {
        let fixed = [p(9_000_000, 2_000_000), p(10_400_000, 2_000_000)];
        let (line, steps) = down().course(&fixed, &[], APPROACH);
        assert_eq!(line, [fixed[0], fixed[1], p(10_400_000, 3_300_000), p(10_000_000, 5_000_000)]);
        assert_eq!(steps, [SidewaysStep { at: 2, early: true }]);
    }

    /// Not flipped, a route leaves pads straight and goes on from a vertex as it came, with a 45° leg
    /// between that and the line of the open tracks.
    #[test]
    fn a_route_runs_straight_out_before_it_turns() {
        let end = p(10_000_000, 5_000_000);
        let course = |points: &[Point], exit| down().course(points, &[], Approach { flipped: false, exit, ..APPROACH }).0;
        for (x, first) in [(4_000_000, 7_000_000), (16_000_000, 13_000_000)] {
            let pads = p(x, 1_000_000);
            assert_eq!(course(&[pads], (1, 0)), [pads, p(first, 1_000_000), p(10_000_000, 4_000_000), end]);
        }
        let above = p(9_000_000, 0);
        assert_eq!(course(&[above], (0, 1)), [above, p(9_000_000, 3_000_000), p(10_000_000, 4_000_000), end]);
        let fixed = [p(4_000_000, -1_000_000), p(4_000_000, 0), p(5_000_000, 0)];
        assert_eq!(course(&fixed, (0, 1))[3..], [p(6_000_000, 0), p(10_000_000, 4_000_000), end]);
        // Without room it turns at once.
        let near = p(9_500_000, 1_000_000);
        assert_eq!(course(&[near], (1, 0)), [near, p(10_000_000, 1_500_000), end]);
    }

    #[test]
    fn a_nearby_fixed_vertex_stays_put() {
        let end = p(10_000_000, 5_000_000);
        for last in [p(9_995_000, 1_000_000), p(9_995_000, 2_995_000)] {
            let fixed = [p(2_000_000, 1_000_000), last];
            let line = course(&fixed, true);
            assert!(line.starts_with(&fixed));
            assert_eq!(line.last(), Some(&end));
        }
        let fixed = [p(0, 0), p(0, 1)];
        assert!(down().matches_order(down().ends, &fixed));
        assert!(!down().matches_order([down().ends[1], down().ends[0]], &fixed));
        assert_eq!(course(&[p(10_005_000, 1_000_000)], false), [p(10_000_000, 1_000_000), end]);
        let straight = [p(9_995_000, 1_000_000), p(9_995_000, 2_000_000)];
        let (line, steps) = down().course(&straight, &[], Approach { flipped: false, ..APPROACH });
        assert_eq!((line, steps), (vec![straight[0], straight[1], end], vec![SidewaysStep { at: 1, early: false }]));
    }

    /// The distance between new tracks may differ by half the width of the old ones.
    #[test]
    fn only_tracks_about_as_far_apart_fit() {
        assert!(down().fits(300_000) && down().fits(400_000) && down().fits(200_000));
        assert!(!down().fits(401_000) && !down().fits(199_000));
    }

    /// Ends that are not level meet at the one farther back.
    #[test]
    fn uneven_ends_meet_at_the_farther_one() {
        let uneven = OpenPair { ends: [p(9_850_000, 5_000_000), p(10_150_000, 5_100_000)], ..down() };
        assert_eq!(uneven.middle(), p(10_000_000, 5_100_000));
        let diagonal = OpenPair { ends: [p(0, 200_000), p(200_000, 0)], onward: (1, 1), ..down() };
        assert_eq!(diagonal.middle(), p(100_000, 100_000));
    }
}
