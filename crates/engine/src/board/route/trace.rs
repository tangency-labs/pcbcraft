//! Trace mode: the route follows a recorded pointer trace in 45° legs with mitred corners.
//!
//! [`trace_guide`] turns pointer samples into a guide polyline in whole nanometres. Douglas–Peucker
//! reduction drops samples within a quarter of the track width of their chord, each chord becomes
//! a 45° elbow (halved until its corner lies within half a track width of the chord), and corners
//! of 90° or more are mitred by at most an eighth of the track width. The guide therefore stays
//! within 0.95 track widths of the trace both ways, every leg is horizontal, vertical or exactly
//! diagonal, and no corner turns by more than 45°. The arithmetic is exact integer work except
//! for ranking candidate samples, which uses only correctly rounded IEEE operations, so the same
//! samples give the same guide on every platform.
//!
//! [`trace`] then follows the guide over a captured board with the walkaround solver's exact
//! probes: legal legs are kept as traced, and where the trace crosses other copper or the board
//! edge clearance, the route walks round at the effective clearance and rejoins the trace at its
//! next clear vertex. The complete path is confirmed again with its full membership, exactly like
//! a walkaround plan, so a reached trace plan commits through `pcb.add_tracks` unchanged.
use super::{
    Mode, Plan, Posture, Request,
    posture::{along, elbow, lattice},
    search,
};
use crate::{
    CommandError, Session,
    board::{clearance::ClearanceQuery, track::MAX_PATH_POINTS},
    schematic::Point,
};

/// Mitre passes over the guide. A 135° corner needs two; the third finishes rounding residue.
const MITRE_PASSES: usize = 3;
/// Raw elbow vertices tolerated before a trace is reported as needing too many vertices. Collinear
/// legs merge afterwards, so this bound is generous; it only stops a runaway subdivision early.
const OCTILINEAR_CAP: usize = MAX_PATH_POINTS * 8;

/// Convert pointer samples into a 45° guide for a track of `width_nm`. Consecutive duplicate,
/// collinear and folded-back samples are merged first. The first and last samples are kept
/// exactly. `None` means a sample lies outside the bounded board coordinates, or the guide
/// would need more than 256 vertices: decimate the trace, or split the gesture into shorter
/// strokes.
pub fn trace_guide(samples: &[Point], width_nm: i64) -> Option<Vec<Point>> {
    if samples.iter().any(|point| !crate::wire::valid_point(point)) {
        return None;
    }
    let points = straighten(samples);
    if points.len() < 2 {
        return Some(points);
    }
    let width_nm = width_nm.max(0);
    let chords = reduce(&points, width_nm / 4);
    let legs = straighten(&octilinear(&chords, width_nm / 2)?);
    let guide = mitre(legs, width_nm / 8);
    (guide.len() <= MAX_PATH_POINTS).then_some(guide)
}

/// Plan a trace-mode route over a captured board: from `request.head` along `samples` to
/// `request.target`. The request must use walkaround mode, the 45° posture and no `previous`
/// route; `flipped` does not apply, because the trace chooses every elbow. A trace needing more
/// than 256 vertices gives an incomplete plan with nothing to add. Otherwise the outcome and its
/// points follow the walkaround contract: reached, blocked at the last legal point, incomplete
/// when the probe budget runs out, or canceled.
pub fn trace(query: &ClearanceQuery, request: &Request, samples: &[Point], budget: usize, cancel: &dyn Fn() -> bool) -> Result<Plan, CommandError> {
    validate(query, request, samples, budget)?;
    match guide(request, samples) {
        Some(guide) => search::complete_trace(query, request, &guide, budget, cancel),
        None => Ok(search::settled(vec![request.head], super::Outcome::Incomplete, 0)),
    }
}

/// The guide from the request's head through the samples to its target.
fn guide(request: &Request, samples: &[Point]) -> Option<Vec<Point>> {
    let mut all = Vec::with_capacity(samples.len() + 2);
    all.push(request.head);
    all.extend_from_slice(samples);
    all.push(request.target);
    trace_guide(&all, request.width_nm)
}

/// Reject a malformed trace request before any guide or search work.
fn validate(query: &ClearanceQuery, request: &Request, samples: &[Point], budget: usize) -> Result<(), CommandError> {
    super::validate(query, request, budget)?;
    if request.mode != Mode::Walkaround {
        return Err(CommandError::InvalidParams("A pointer trace is followed in walkaround mode only.".into()));
    }
    if request.posture != Posture::Diagonal {
        return Err(CommandError::InvalidParams("A pointer trace is followed in the 45° posture only.".into()));
    }
    if !request.previous.is_empty() {
        return Err(CommandError::InvalidParams("A pointer trace replaces a previous route; give one or the other.".into()));
    }
    if samples.len() > MAX_PATH_POINTS || samples.iter().any(|point| !crate::wire::valid_point(point)) {
        return Err(CommandError::InvalidParams("A pointer trace must contain at most 256 bounded board points.".into()));
    }
    Ok(())
}

impl Session {
    /// Plan a trace-mode route over `query` only while it still describes this session's
    /// current board, as [`Session::plan_route`] does; otherwise the outcome is stale.
    pub fn plan_trace(
        &self,
        query: &ClearanceQuery,
        request: &Request,
        samples: &[Point],
        budget: usize,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Plan, CommandError> {
        if !query.authority().is_current(self) {
            return Ok(search::settled(Vec::new(), super::Outcome::Stale, 0));
        }
        trace(query, request, samples, budget, cancel)
    }
}

/// The signed area of the turn `a`, `b`, `c`, exactly.
fn cross(a: Point, b: Point, c: Point) -> i128 {
    i128::from(b.x_nm - a.x_nm) * i128::from(c.y_nm - b.y_nm) - i128::from(b.y_nm - a.y_nm) * i128::from(c.x_nm - b.x_nm)
}

/// Drop repeated points and every vertex between collinear legs, including a fold straight
/// back along the previous leg. The first and last points never move.
fn straighten(points: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for &point in points {
        while out.len() >= 2 && cross(out[out.len() - 2], out[out.len() - 1], point) == 0 {
            out.pop();
        }
        if out.last() != Some(&point) {
            out.push(point);
        }
    }
    out
}

/// The squared distance from `p` to the segment `a`–`b` as an exact fraction.
fn distance_squared(p: Point, a: Point, b: Point) -> (i128, i128) {
    let (dx, dy) = (i128::from(b.x_nm - a.x_nm), i128::from(b.y_nm - a.y_nm));
    let (px, py) = (i128::from(p.x_nm - a.x_nm), i128::from(p.y_nm - a.y_nm));
    let length = dx * dx + dy * dy;
    let projection = px * dx + py * dy;
    if length == 0 || projection <= 0 {
        return (px * px + py * py, 1);
    }
    if projection >= length {
        let (qx, qy) = (i128::from(p.x_nm - b.x_nm), i128::from(p.y_nm - b.y_nm));
        return (qx * qx + qy * qy, 1);
    }
    let area = px * dy - py * dx;
    (area * area, length)
}

/// Douglas–Peucker reduction: keep the farthest sample of each span while it lies more than
/// `tolerance_nm` from the span's chord. Equally far samples keep the lower index.
fn reduce(points: &[Point], tolerance_nm: i64) -> Vec<Point> {
    let last = points.len() - 1;
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[last] = true;
    let limit = i128::from(tolerance_nm) * i128::from(tolerance_nm);
    let mut spans = vec![(0, last)];
    while let Some((first, end)) = spans.pop() {
        let mut farthest: Option<(f64, usize)> = None;
        for (index, &point) in points.iter().enumerate().take(end).skip(first + 1) {
            let (numerator, denominator) = distance_squared(point, points[first], points[end]);
            if numerator <= limit.saturating_mul(denominator) {
                continue;
            }
            let value = numerator as f64 / denominator as f64;
            if farthest.is_none_or(|(best, _)| value > best) {
                farthest = Some((value, index));
            }
        }
        if let Some((_, index)) = farthest {
            keep[index] = true;
            spans.push((first, index));
            spans.push((index, end));
        }
    }
    points.iter().zip(keep).filter_map(|(point, kept)| kept.then_some(*point)).collect()
}

/// Whether the corner of the 45° elbow from `a` to `b` lies farther than `sqrt(limit)` from the
/// chord. Both elbow senses are mirror images, so one corner decides.
fn elbow_strays(a: Point, b: Point, limit: i128) -> bool {
    let legs = elbow(a, b, Posture::Diagonal, false);
    if legs.len() < 3 {
        return false;
    }
    let (dx, dy) = (i128::from(b.x_nm - a.x_nm), i128::from(b.y_nm - a.y_nm));
    let area = i128::from(legs[1].x_nm - a.x_nm) * dy - i128::from(legs[1].y_nm - a.y_nm) * dx;
    area * area > limit.saturating_mul(dx * dx + dy * dy)
}

/// Replace each chord with 45° elbows whose corners lie within `tolerance_nm` of it, halving a
/// chord until they do. Each elbow takes the sense whose first leg continues the previous leg
/// when one does, so consecutive chords merge into fewer corners. `None` past [`OCTILINEAR_CAP`].
fn octilinear(chords: &[Point], tolerance_nm: i64) -> Option<Vec<Point>> {
    let limit = i128::from(tolerance_nm) * i128::from(tolerance_nm);
    let mut out = vec![chords[0]];
    for chord in chords.windows(2) {
        let mut pending = vec![(chord[0], chord[1])];
        while let Some((a, b)) = pending.pop() {
            if out.len() > OCTILINEAR_CAP {
                return None;
            }
            let (steps, _) = lattice(a, b);
            if steps > 1 && elbow_strays(a, b, limit) {
                let middle = along(a, b, 1, 2);
                pending.push((middle, b));
                pending.push((a, middle));
                continue;
            }
            let heading = (out.len() >= 2).then(|| lattice(out[out.len() - 2], out[out.len() - 1]).1);
            let continues = |legs: &[Point]| legs.len() >= 2 && heading == Some(lattice(legs[0], legs[1]).1);
            let plain = elbow(a, b, Posture::Diagonal, false);
            let other = elbow(a, b, Posture::Diagonal, true);
            let legs = if !continues(&plain) && continues(&other) { other } else { plain };
            out.extend(legs.into_iter().skip(1));
        }
    }
    Some(out)
}

/// Whether a corner between unit lattice headings turns by 90° or more without folding back.
fn sharp(inward: Point, outward: Point) -> bool {
    let dot = inward.x_nm * outward.x_nm + inward.y_nm * outward.y_nm;
    let turn = inward.x_nm * outward.y_nm - inward.y_nm * outward.x_nm;
    dot <= 0 && turn != 0
}

/// Mitre every corner of 90° or more with a 45° (or axis) leg cut at most `largest_nm` lattice
/// steps back along each side, and never more than a third of either adjacent leg. The cut leg
/// keeps the posture: the sum of two unit headings at least 90° apart is a posture heading.
fn mitre(mut points: Vec<Point>, largest_nm: i64) -> Vec<Point> {
    for _ in 0..MITRE_PASSES {
        if points.len() < 3 {
            break;
        }
        let mut out = Vec::with_capacity(points.len() * 2);
        out.push(points[0]);
        let mut changed = false;
        for window in points.windows(3) {
            let (before, corner, after) = (out[out.len() - 1], window[1], window[2]);
            let ((inward_steps, inward), (outward_steps, outward)) = (lattice(before, corner), lattice(corner, after));
            let cut = largest_nm.min(inward_steps / 3).min(outward_steps / 3);
            if cut > 0 && sharp(inward, outward) {
                out.push(Point { x_nm: corner.x_nm - cut * inward.x_nm, y_nm: corner.y_nm - cut * inward.y_nm });
                out.push(Point { x_nm: corner.x_nm + cut * outward.x_nm, y_nm: corner.y_nm + cut * outward.y_nm });
                changed = true;
            } else {
                out.push(corner);
            }
        }
        out.push(points[points.len() - 1]);
        points = straighten(&out);
        if !changed {
            break;
        }
    }
    points
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const WIDTH: i64 = 250_000;

    fn p(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    /// The turn between two consecutive legs in 45° steps, from 0 (straight on) to 4 (back).
    fn turn(a: Point, b: Point, c: Point) -> i64 {
        let (inward, outward) = (lattice(a, b).1, lattice(b, c).1);
        let dot = inward.x_nm * outward.x_nm + inward.y_nm * outward.y_nm;
        let side = inward.x_nm * outward.y_nm - inward.y_nm * outward.x_nm;
        match (dot.signum(), side) {
            (1, 0) => 0,
            (1, _) => 1,
            (0, _) => 2,
            (_, 0) => 4,
            _ => 3,
        }
    }

    /// Distance from a point to a polyline, in nanometres.
    fn to_polyline(point: (f64, f64), line: &[Point]) -> f64 {
        line.windows(2)
            .map(|leg| {
                let (ax, ay, bx, by) = (leg[0].x_nm as f64, leg[0].y_nm as f64, leg[1].x_nm as f64, leg[1].y_nm as f64);
                let (dx, dy) = (bx - ax, by - ay);
                let length = dx * dx + dy * dy;
                let t = if length == 0. { 0. } else { (((point.0 - ax) * dx + (point.1 - ay) * dy) / length).clamp(0., 1.) };
                (point.0 - ax - t * dx).hypot(point.1 - ay - t * dy)
            })
            .fold(f64::INFINITY, f64::min)
    }

    /// Points every `step` nanometres along a polyline, both ends included.
    fn dense(line: &[Point], step: f64) -> Vec<(f64, f64)> {
        let mut out = Vec::new();
        for leg in line.windows(2) {
            let (ax, ay, bx, by) = (leg[0].x_nm as f64, leg[0].y_nm as f64, leg[1].x_nm as f64, leg[1].y_nm as f64);
            let n = ((bx - ax).hypot(by - ay) / step).ceil().max(1.) as usize;
            out.extend((0..n).map(|k| (ax + (bx - ax) * k as f64 / n as f64, ay + (by - ay) * k as f64 / n as f64)));
        }
        if let Some(last) = line.last() {
            out.push((last.x_nm as f64, last.y_nm as f64));
        }
        out
    }

    /// The symmetric (Hausdorff) distance between two polylines, sampled every 10 µm.
    pub(in crate::board::route) fn separation(a: &[Point], b: &[Point]) -> f64 {
        let one = dense(a, 10_000.).into_iter().map(|point| to_polyline(point, b)).fold(0., f64::max);
        let other = dense(b, 10_000.).into_iter().map(|point| to_polyline(point, a)).fold(0., f64::max);
        one.max(other)
    }

    /// An S drawn by a pointer: a half circle of radius `radius` over the start line, then one
    /// under it, `samples` pointer positions per half, rounded to whole nanometres.
    pub(in crate::board::route) fn s_trace(start: Point, radius: i64, samples: usize) -> Vec<Point> {
        let r = radius as f64;
        let mut out = Vec::new();
        for k in 0..=samples {
            let a = std::f64::consts::PI * (1. - k as f64 / samples as f64);
            out.push(p(start.x_nm + (r + r * a.cos()).round() as i64, start.y_nm - (r * a.sin()).round() as i64));
        }
        for k in 1..=samples {
            let a = std::f64::consts::PI * (1. + k as f64 / samples as f64);
            out.push(p(start.x_nm + (3. * r + r * a.cos()).round() as i64, start.y_nm - (r * a.sin()).round() as i64));
        }
        out
    }

    /// Every guide leg is horizontal, vertical or exactly diagonal, corners turn by 45° at most,
    /// the ends are the trace's own, and the guide stays within one track width of the trace.
    fn assert_follows(trace: &[Point], guide: &[Point], width_nm: i64) {
        assert_eq!((guide.first(), guide.last()), (trace.first(), trace.last()));
        assert!(guide.windows(2).all(|leg| Posture::Diagonal.allows(leg[0], leg[1])), "{guide:?}");
        assert!(guide.windows(3).all(|corner| turn(corner[0], corner[1], corner[2]) == 1), "{guide:?}");
        let separation = separation(trace, guide);
        assert!(separation <= width_nm as f64, "{separation} nm from the trace");
    }

    /// Recorded S traces of several sizes and sampling rates become 45° guides with mitred
    /// corners within one track width of the trace, well inside the path vertex limit.
    #[test]
    fn s_traces_become_mitred_45_degree_guides_within_one_width() {
        for (radius, samples) in [(4_000_000, 40), (3_000_000, 30), (4_000_000, 120), (2_000_000, 20)] {
            let trace = s_trace(p(2_000_000, 10_000_000), radius, samples);
            let guide = trace_guide(&trace, WIDTH).unwrap();
            assert_follows(&trace, &guide, WIDTH);
            assert!(guide.len() < MAX_PATH_POINTS / 2, "{} vertices", guide.len());
        }
    }

    /// The same samples always give the same guide, and so does a replay of the same gesture.
    #[test]
    fn guides_are_pure_functions_of_the_samples() {
        let trace = s_trace(p(-3_000_000, 7_000_000), 3_500_000, 64);
        let first = trace_guide(&trace, WIDTH).unwrap();
        for _ in 0..100 {
            assert_eq!(trace_guide(&trace, WIDTH).unwrap(), first);
        }
        let replay = trace.to_vec();
        assert_eq!(trace_guide(&replay, WIDTH), Some(first));
    }

    /// A trace already in posture keeps its corners except where they are mitred; a right angle
    /// becomes two 45° turns, a 135° turn becomes three, and both ends stay exact.
    #[test]
    fn sharp_corners_are_mitred_and_posture_traces_are_kept() {
        let square = [p(0, 0), p(5_000_000, 0), p(5_000_000, 5_000_000)];
        let guide = trace_guide(&square, WIDTH).unwrap();
        assert_eq!(guide, vec![p(0, 0), p(5_000_000 - WIDTH / 8, 0), p(5_000_000, WIDTH / 8), p(5_000_000, 5_000_000)]);
        assert_follows(&square, &guide, WIDTH);
        let acute = [p(0, 0), p(5_000_000, 0), p(1_000_000, 4_000_000)];
        let guide = trace_guide(&acute, WIDTH).unwrap();
        assert_follows(&acute, &guide, WIDTH);
        assert_eq!(guide.len(), 5, "{guide:?}");
        let diagonal = [p(0, 0), p(3_000_000, 3_000_000), p(9_000_000, 3_000_000)];
        assert_eq!(trace_guide(&diagonal, WIDTH).unwrap(), diagonal);
    }

    /// Repeated, collinear and folded-back samples merge; one distinct point is a one-point
    /// guide and an empty trace an empty one.
    #[test]
    fn degenerate_samples_merge() {
        let line = [p(0, 0), p(0, 0), p(1_000_000, 0), p(2_000_000, 0), p(1_500_000, 0), p(4_000_000, 0)];
        assert_eq!(trace_guide(&line, WIDTH).unwrap(), vec![p(0, 0), p(4_000_000, 0)]);
        assert_eq!(trace_guide(&[p(7, 7), p(7, 7)], WIDTH).unwrap(), vec![p(7, 7)]);
        assert_eq!(trace_guide(&[], WIDTH).unwrap(), Vec::<Point>::new());
    }

    /// Small pointer jitter around a straight stroke is absorbed rather than copied as zigzags.
    #[test]
    fn jitter_within_a_quarter_width_is_absorbed() {
        let trace: Vec<Point> = (0..=100).map(|k| p(k * 100_000, if k % 2 == 0 { 0 } else { WIDTH / 5 })).collect();
        let last = *trace.last().unwrap();
        let guide = trace_guide(&trace, WIDTH).unwrap();
        assert_eq!(guide.first(), Some(&p(0, 0)));
        assert_eq!(guide.last(), Some(&last));
        assert!(guide.len() <= 4, "{guide:?}");
        assert_follows(&trace, &guide, WIDTH);
    }

    /// A long stroke far off every posture heading needs a staircase; one that would need more
    /// than 256 vertices is refused instead of silently truncated.
    #[test]
    fn a_trace_needing_too_many_vertices_is_refused() {
        let shallow = [p(0, 0), p(40_000_000, 16_568_542)];
        let guide = trace_guide(&shallow, WIDTH).unwrap();
        assert_follows(&shallow, &guide, WIDTH);
        let thin = [p(-900_000_000, -400_000_000), p(900_000_000, 345_000_000)];
        assert_eq!(trace_guide(&thin, 10_000), None);
    }

    /// Extreme bounded coordinates stay exact: no product in the integer tests overflows.
    #[test]
    fn extreme_coordinates_do_not_overflow() {
        let m = crate::schematic::MAX_CENTER_NM;
        let corners = [p(-m, -m), p(m, -m + 1), p(m, m)];
        let guide = trace_guide(&corners, crate::board::track::MAX_WIDTH_NM);
        assert!(guide.is_none_or(|guide| guide.first() == Some(&corners[0]) && guide.last() == Some(&corners[2])));
        assert_eq!(distance_squared(p(m, m), p(-m, -m), p(-m, -m)).1, 1);
    }
}
