//! Pure differential-pair geometry: two tracks offset from one centerline at a constant pitch,
//! and the short fan-in that joins each track to its pad.
//!
//! The centerline runs at multiples of 45° and turns by at most 90° at a vertex. Each offset
//! track keeps the same perpendicular distance from every centerline segment: at a bend its
//! vertex is the mitre point where the two offset lines meet, so the inner and outer tracks stay
//! exactly one pitch apart through 45° and 90° corners. Offset vertices are rounded to whole
//! nanometres away from the centerline, so rounding never brings the tracks closer than asked.

use crate::{board::geometry::Contour, schematic::Point};

/// A unit direction or normal in board nanometres.
pub(crate) type Vector = (f64, f64);

/// Which side of the centerline a track runs on, looking along the centerline from its first
/// point on screen (y down). A centerline drawn left to right has its left side above it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Left,
    Right,
}

impl Side {
    /// `+1` for the left side and `-1` for the right side, the factor on the left normal.
    fn sign(self) -> f64 {
        match self {
            Self::Left => 1.,
            Self::Right => -1.,
        }
    }

    /// The opposite side.
    pub(crate) fn other(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }

    /// The report name, `left` or `right`.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// The unit direction from `a` to `b`; `(0, 0)` when they coincide.
pub(crate) fn direction(a: Point, b: Point) -> Vector {
    let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let length = dx.hypot(dy);
    if length == 0. { (0., 0.) } else { (dx / length, dy / length) }
}

/// The normal on the left of a direction, looking along it on screen with y down.
pub(crate) fn left_normal((dx, dy): Vector) -> Vector {
    (dy, -dx)
}

/// The dot product of two vectors.
pub(crate) fn dot(a: Vector, b: Vector) -> f64 {
    a.0 * b.0 + a.1 * b.1
}

/// The straight distance between two points in nanometres.
pub(crate) fn distance(a: Point, b: Point) -> f64 {
    ((b.x_nm - a.x_nm) as f64).hypot((b.y_nm - a.y_nm) as f64)
}

/// The summed segment length of a polyline in nanometres; zero for fewer than two points.
pub(crate) fn path_length(points: &[Point]) -> f64 {
    points.windows(2).map(|pair| distance(pair[0], pair[1])).sum()
}

/// Whether the step from `a` to `b` runs horizontally, vertically or at exactly 45°.
pub(crate) fn is_octilinear(a: Point, b: Point) -> bool {
    let (dx, dy) = (b.x_nm - a.x_nm, b.y_nm - a.y_nm);
    dx == 0 || dy == 0 || dx.abs() == dy.abs()
}

/// Round an offset component to whole nanometres away from zero, so the rounded point is never
/// nearer the centerline than the exact one. Values within a micro-nanometre of a whole number
/// keep that number.
fn away(value: f64) -> i64 {
    let magnitude = (value.abs() - 1e-6).ceil().max(0.) as i64;
    if value < 0. { -magnitude } else { magnitude }
}

/// The orientation of `c` relative to the line `a`→`b`: positive, negative or zero.
fn orient(a: Point, b: Point, c: Point) -> i128 {
    let (abx, aby) = (i128::from(b.x_nm - a.x_nm), i128::from(b.y_nm - a.y_nm));
    let (acx, acy) = (i128::from(c.x_nm - a.x_nm), i128::from(c.y_nm - a.y_nm));
    abx * acy - aby * acx
}

/// Whether `c`, already collinear with `a`→`b`, lies within that segment's bounding box.
fn within(a: Point, b: Point, c: Point) -> bool {
    c.x_nm >= a.x_nm.min(b.x_nm) && c.x_nm <= a.x_nm.max(b.x_nm) && c.y_nm >= a.y_nm.min(b.y_nm) && c.y_nm <= a.y_nm.max(b.y_nm)
}

/// Whether two closed segments share at least one point, touching ends and collinear overlap
/// included. Exact on integer coordinates.
fn segments_meet(a: Point, b: Point, c: Point, d: Point) -> bool {
    let (o1, o2, o3, o4) = (orient(a, b, c), orient(a, b, d), orient(c, d, a), orient(c, d, b));
    if o1.signum() * o2.signum() < 0 && o3.signum() * o4.signum() < 0 {
        return true;
    }
    (o1 == 0 && within(a, b, c)) || (o2 == 0 && within(a, b, d)) || (o3 == 0 && within(c, d, a)) || (o4 == 0 && within(c, d, b))
}

/// Check the points of a centerline one segment at a time. Refuses, naming the offending one by its
/// zero-based index: fewer than two points, two coincident consecutive points and a segment that is
/// not at a multiple of 45°. The segments in `steps` may have any angle: they step sideways (see
/// [`sideways_step`]).
pub(crate) fn check_segments(points: &[Point], steps: impl Fn(usize) -> bool) -> Result<(), String> {
    if points.len() < 2 {
        return Err("the centerline needs at least two points".into());
    }
    for (index, pair) in points.windows(2).enumerate() {
        if pair[0] == pair[1] {
            return Err(format!("centerline points {index} and {} coincide", index + 1));
        }
        if !is_octilinear(pair[0], pair[1]) && !steps(index) {
            return Err(format!(
                "centerline segment {index} from ({}, {}) to ({}, {}) is not at a multiple of 45°; use horizontal, vertical or 45° segments",
                pair[0].x_nm, pair[0].y_nm, pair[1].x_nm, pair[1].y_nm
            ));
        }
    }
    Ok(())
}

/// Check the course of a centerline before offsetting it. Refuses a turn sharper than 90° at an
/// interior point, and a centerline that crosses or touches itself between non-adjacent segments.
/// At the points in `vias`, increasing indices where a via pair takes the route to another layer,
/// the centerline may also turn straight back, and segments on different layers, as the via points
/// divide them, may cross. The offending points are named by their `numbers`. A straight-through
/// interior point is accepted, and so is a 90° turn that rounding to whole nanometres made slightly
/// sharper, as in a line from [`beside`].
pub(crate) fn check_turns(points: &[Point], numbers: &[usize], vias: &[usize], layers: &[uuid::Uuid]) -> Result<(), String> {
    for (index, triple) in points.windows(3).enumerate() {
        let turn = dot(direction(triple[0], triple[1]), direction(triple[1], triple[2]));
        // Points half a nanometre off in x and y turn a segment by at most √2 nm over its length.
        let rounding = std::f64::consts::SQRT_2 * (1. / distance(triple[0], triple[1]) + 1. / distance(triple[1], triple[2]));
        if turn < -1e-9 - rounding.min(0.1) && !(vias.contains(&(index + 1)) && turns_back(triple[0], triple[1], triple[2])) {
            return Err(format!("the centerline turns by more than 90° at point {}; use 45° or 90° turns", numbers[index + 1]));
        }
    }
    // The layer of segment `index`, which starts at point `index`, counted in via pairs passed.
    let layer = |index: usize| layers.get(vias.partition_point(|via| *via <= index));
    let segments = points.len().saturating_sub(1);
    for first in 0..segments {
        for second in first + 2..segments {
            if layer(first) == layer(second) && segments_meet(points[first], points[first + 1], points[second], points[second + 1]) {
                return Err(format!("the centerline crosses or touches itself at segments {} and {}", numbers[first], numbers[second]));
            }
        }
    }
    Ok(())
}

/// Both [`check_segments`] and [`check_turns`] for a centerline without sideways steps, naming
/// points and segments by their own indices. Only the tests check a whole centerline at once.
#[cfg(test)]
pub(crate) fn check_centerline(points: &[Point]) -> Result<(), String> {
    check_segments(points, |_| false)?;
    check_turns(points, &(0..points.len()).collect::<Vec<_>>(), &[], &[])
}

/// One offset track, or why the pitch does not fit a bend.
#[derive(Debug, PartialEq)]
pub(crate) enum Offset {
    /// The track's vertices, one per centerline point.
    Track(Vec<Point>),
    /// Centerline segment `segment` is shorter than `needed_nm` on this side: the mitres at its
    /// two ends would make the inner track vanish or run backwards.
    TooTight { segment: usize, length_nm: i64, needed_nm: i64 },
}

/// Offset a checked centerline (see [`check_turns`]) by `half_pitch_nm` to `side`.
/// End vertices move along their segment's normal; an interior vertex moves to the mitre point
/// `h (n1 + n2) / (1 + n1·n2)`, which lies `h` from both adjacent segments' lines. Every offset
/// segment must keep at least 2 nm along its centerline segment's direction, so that rounding
/// cannot collapse it; otherwise [`Offset::TooTight`] names the segment and the centerline
/// length it would need.
pub(crate) fn offset(points: &[Point], side: Side, half_pitch_nm: f64) -> Offset {
    let left = half_pitch_nm * side.sign();
    let mitres = mitres(points);
    if let Err(Tight { segment, length_nm, needed_nm }) = check_bends(points, &mitres, left, 2.) {
        return Offset::TooTight { segment, length_nm, needed_nm };
    }
    Offset::Track(
        points
            .iter()
            .zip(&mitres)
            .map(|(point, mitre)| Point { x_nm: point.x_nm + away(mitre.0 * left), y_nm: point.y_nm + away(mitre.1 * left) })
            .collect(),
    )
}

/// Whether the centerline runs straight on through `b`, from `a` to `c`.
pub(crate) fn runs_straight(a: Point, b: Point, c: Point) -> bool {
    dot(direction(a, b), direction(b, c)) > 1. - 1e-9
}

/// Whether the line from `a` through `b` to `c` turns straight back at `b`.
pub(crate) fn turns_back(a: Point, b: Point, c: Point) -> bool {
    dot(direction(a, b), direction(b, c)) < -1. + 1e-9
}

/// The indices of the points of a checked centerline (see [`check_turns`]) where it turns, with
/// its first and last point. A point the line runs straight through is no bend and is left out, so
/// the whole straight run around it has room for the bends at its ends.
pub(crate) fn turning_points(points: &[Point]) -> Vec<usize> {
    let last = points.len().saturating_sub(1);
    (0..points.len()).filter(|&at| at == 0 || at == last || !runs_straight(points[at - 1], points[at], points[at + 1])).collect()
}

/// How far ahead a step of `sideways_nm` needs when its two bends have `radius_nm` on the
/// centerline, with the turn of each bend and the part of the straight runs each takes up. Two
/// opposite arcs meet directly where the step is small enough, turning by less than 45°; a larger
/// step turns by 45° with a straight part between. Without a radius the step is a 45° leg.
fn step_shape(sideways_nm: f64, radius_nm: f64) -> (f64, f64, f64) {
    let eighth = std::f64::consts::FRAC_PI_4;
    let turn = if sideways_nm < 2. * radius_nm * (1. - eighth.cos()) { (1. - sideways_nm / (2. * radius_nm)).acos() } else { eighth };
    let bend = radius_nm * (turn / 2.).tan();
    (2. * bend + sideways_nm / turn.tan(), turn, bend)
}

/// The shortest distance ahead, in whole nanometres, for a step of `sideways_nm` with bends of
/// `radius_nm` on the centerline.
pub(crate) fn step_ahead(sideways_nm: f64, radius_nm: f64) -> i64 {
    if sideways_nm < 1. { 0 } else { step_shape(sideways_nm, radius_nm).0.ceil() as i64 }
}

/// The two bends of a step sideways from `from` to `to`, which keeps the octilinear unit direction
/// `d`: the first on the line through `from`, the second on the line through `to`. The step is
/// taken as soon as its bend of `radius_nm` allows with `early`, otherwise as late. Refused, with
/// the distance ahead that it needs and the one it has, when `to` is not far enough ahead.
pub(crate) fn sideways_step(from: Point, to: Point, d: Vector, radius_nm: f64, early: bool) -> Result<[Point; 2], (i64, i64)> {
    if radius_nm == 0. {
        return sharp_step(from, to, d, early);
    }
    let (ahead, beside) = ahead_and_beside(from, to, d);
    let needed = step_ahead(beside, radius_nm);
    // The points are whole nanometres, so a step of exactly the needed length may measure less.
    if ahead + 2. < needed as f64 {
        return Err((needed, ahead.round() as i64));
    }
    let (_, turn, bend) = step_shape(beside, radius_nm);
    let leg = beside / turn.tan();
    let (first, second) = if early { (bend, ahead - bend - leg) } else { (ahead - bend - leg, bend) };
    let back = (-d.0, -d.1);
    Ok([along(from, d, first.round() as i64), along(to, back, second.round() as i64)])
}

/// [`sideways_step`] without a radius, in whole nanometres, so its leg is at exactly 45° to `d`.
fn sharp_step(from: Point, to: Point, d: Vector, early: bool) -> Result<[Point; 2], (i64, i64)> {
    let axis = |component: f64| if component.abs() < 1e-9 { 0 } else { component.signum() as i64 };
    let (x, y) = (axis(d.0), axis(d.1));
    let (dx, dy) = (to.x_nm - from.x_nm, to.y_nm - from.y_nm);
    // Grid steps along `d` outside the leg. A diagonal run leaves the rest of the longer axis to it.
    let straight = if x != 0 && y != 0 { (dx * x).min(dy * y) } else { dx * x + dy * y - (dx * y - dy * x).abs() };
    if straight < 0 {
        let (ahead, beside) = ahead_and_beside(from, to, d);
        return Err((beside.ceil() as i64, ahead.floor() as i64));
    }
    let moved = Point { x_nm: x * straight, y_nm: y * straight };
    Ok(if early {
        [from, Point { x_nm: to.x_nm - moved.x_nm, y_nm: to.y_nm - moved.y_nm }]
    } else {
        [Point { x_nm: from.x_nm + moved.x_nm, y_nm: from.y_nm + moved.y_nm }, to]
    })
}

/// `point` moved along the octilinear unit direction `d` by at least `length_nm`, staying on
/// the 45° grid: an axis step moves `length_nm`, a diagonal step moves the same whole number of
/// nanometres on both axes, rounded up. `point` itself for a length of zero or less.
pub(crate) fn along(point: Point, d: Vector, length_nm: i64) -> Point {
    if length_nm <= 0 {
        return point;
    }
    let diagonal = d.0.abs() > 1e-9 && d.1.abs() > 1e-9;
    let step = if diagonal { (length_nm as f64 / std::f64::consts::SQRT_2 - 1e-6).ceil() as i64 } else { length_nm };
    let axis = |component: f64| {
        if component > 1e-9 {
            step
        } else if component < -1e-9 {
            -step
        } else {
            0
        }
    };
    Point { x_nm: point.x_nm + axis(d.0), y_nm: point.y_nm + axis(d.1) }
}

/// Where one member's via sits in a via pair: from `track_end`, the member's coupled track end
/// before the pair, one 45° step forward along `d` (the incoming centerline direction) and
/// outward to `side`, moving `spread_nm` both forward and away from the centerline. Components
/// round away from zero, so the two vias are never nearer each other than asked. `track_end`
/// itself when `spread_nm` is zero or less.
pub(crate) fn via_at(track_end: Point, d: Vector, side: Side, spread_nm: i64) -> Point {
    if spread_nm <= 0 {
        return track_end;
    }
    let n = left_normal(d);
    let sign = side.sign();
    let (x, y) = ((d.0 + sign * n.0) * spread_nm as f64, (d.1 + sign * n.1) * spread_nm as f64);
    Point { x_nm: track_end.x_nm + away(x), y_nm: track_end.y_nm + away(y) }
}

/// How each vertex moves for every nanometre a track is offset to the left: along the normal at
/// the two ends, and to the mitre point `(n1 + n2) / (1 + n1·n2)` in between, which stays the
/// same distance from both adjacent segments' lines.
pub(crate) fn mitres(points: &[Point]) -> Vec<Vector> {
    let normals: Vec<Vector> = points.windows(2).map(|pair| left_normal(direction(pair[0], pair[1]))).collect();
    (0..points.len())
        .map(|index| match (index.checked_sub(1).map(|i| normals[i]), normals.get(index)) {
            (Some(n1), Some(n2)) => {
                let scale = 1. / (1. + dot(n1, *n2));
                ((n1.0 + n2.0) * scale, (n1.1 + n2.1) * scale)
            }
            (Some(n), None) => n,
            (None, Some(n)) => *n,
            (None, None) => (0., 0.),
        })
        .collect()
}

/// The line `left` nanometres to the left of `points`, with the same turns. Positions round to whole
/// nanometres.
pub(crate) fn beside(points: &[Point], left: f64) -> Vec<Point> {
    let moved = |at: i64, mitre: f64| at + (mitre * left).round() as i64;
    points.iter().zip(mitres(points)).map(|(at, mitre)| Point { x_nm: moved(at.x_nm, mitre.0), y_nm: moved(at.y_nm, mitre.1) }).collect()
}

/// Centerline segment `segment` is too short for a track offset around its bends, and the
/// length it would need.
#[derive(Debug, PartialEq)]
pub(crate) struct Tight {
    pub(crate) segment: usize,
    pub(crate) length_nm: i64,
    pub(crate) needed_nm: i64,
}

/// Check that every segment of a track `left` nanometres to the left of `points` keeps at least
/// `least` nanometres along its centerline segment's direction, more than rounding can take away.
pub(crate) fn check_bends(points: &[Point], mitres: &[Vector], left: f64, least: f64) -> Result<(), Tight> {
    for (segment, pair) in points.windows(2).enumerate() {
        let length = distance(pair[0], pair[1]);
        let step = (mitres[segment + 1].0 - mitres[segment].0, mitres[segment + 1].1 - mitres[segment].1);
        let along = length + left * dot(step, direction(pair[0], pair[1]));
        if along < least {
            return Err(Tight { segment, length_nm: length.round() as i64, needed_nm: (length - along + least).ceil() as i64 });
        }
    }
    Ok(())
}

/// Offset a checked centerline into side-by-side tracks, leftmost first, centred on it.
/// `pitches_nm` gives the centre-to-centre distance between each track and the next, so there is
/// one more track than pitches. Each track is placed from the one before it and rounded away
/// from it. Rounding also tilts short segments a little, which can bring two neighbours a
/// fraction of a nanometre too close, so the track is moved out by whole nanometres until its
/// rounded segments keep the pitch. Refuses the first segment too short for the bundle.
pub(crate) fn lanes(points: &[Point], pitches_nm: &[f64]) -> Result<Vec<Vec<Point>>, Tight> {
    let mitres = mitres(points);
    let half = pitches_nm.iter().sum::<f64>() / 2.;
    // The outermost tracks have the tightest bends. Each step can round a segment 2 nm shorter.
    let least = 2. * (pitches_nm.len() + 1) as f64;
    check_bends(points, &mitres, half, least)?;
    check_bends(points, &mitres, -half, least)?;
    let shifted = |from: &[Point], left: f64| -> Vec<Point> {
        let step = |point: &Point, mitre: &Vector| Point { x_nm: point.x_nm + away(mitre.0 * left), y_nm: point.y_nm + away(mitre.1 * left) };
        from.iter().zip(&mitres).map(|(point, mitre)| step(point, mitre)).collect()
    };
    let mut tracks = vec![shifted(points, half)];
    for pitch in pitches_nm {
        let Some(previous) = tracks.last() else { break };
        let mut asked = *pitch;
        let mut next = shifted(previous, -asked);
        for _ in 0..MAX_WIDENING_NM {
            if separation(previous, &next) >= pitch - 1e-6 {
                break;
            }
            asked += 1.;
            next = shifted(previous, -asked);
        }
        // The extra nanometres come on top of what `least` allows for.
        let backwards = |(line, track): (&[Point], &[Point])| dot(direction(line[0], line[1]), direction(track[0], track[1])) <= 0.;
        if let Some(segment) = points.windows(2).zip(next.windows(2)).position(backwards) {
            let length_nm = distance(points[segment], points[segment + 1]).round() as i64;
            return Err(Tight { segment, length_nm, needed_nm: length_nm + least as i64 });
        }
        tracks.push(next);
    }
    Ok(tracks)
}

/// Most whole nanometres one track of a bundle is moved out to make up for rounding.
const MAX_WIDENING_NM: usize = 64;

/// The shortest distance between the matching segments of two tracks with the same number of
/// points.
fn separation(left: &[Point], right: &[Point]) -> f64 {
    let contour = |pair: &[Point]| Contour::capsule(pair[0], pair[1], 0.);
    left.windows(2).zip(right.windows(2)).map(|(left, right)| contour(left).gap(&contour(right))).fold(f64::INFINITY, f64::min)
}

/// How far past `pad` along the unit direction `d` the point `join` lies, and how far beside that
/// line.
pub(crate) fn ahead_and_beside(pad: Point, join: Point, d: Vector) -> (f64, f64) {
    let step = ((join.x_nm - pad.x_nm) as f64, (join.y_nm - pad.y_nm) as f64);
    (dot(step, d), dot(step, left_normal(d)).abs())
}

/// The length of centerline a bend from `a`→`b` into `b`→`c` takes up before `b`, when the outer
/// of two tracks `half_pitch_nm` either side turns about the same centre as an inner one of
/// `radius_nm`. Zero where the centerline runs straight on.
pub(crate) fn bend_room(a: Point, b: Point, c: Point, half_pitch_nm: f64, radius_nm: f64) -> f64 {
    let (from, to) = (direction(a, b), direction(b, c));
    (from.0 * to.1 - from.1 * to.0).abs() / (1. + dot(from, to)) * (half_pitch_nm + radius_nm)
}

/// How far to move the two ends of a coupled run inwards: what each asks for while both fit into
/// `room_nm`, else an even share, with what one end leaves over going to the other.
pub(crate) fn share(room_nm: f64, wanted: [f64; 2]) -> [f64; 2] {
    let room = room_nm.max(0.);
    let first = wanted[0].min((room - wanted[1]).max(room / 2.));
    [first, wanted[1].min(room - first)]
}

/// A rest that rounding leaves between a 45° step and the coupled run, and no track of its own.
const SMALLEST_REST_NM: i64 = 10;

/// The way out of a pad: from `pad` straight along `onward`, the octilinear unit direction of the
/// coupled track, for `reach_nm`, then at 45° onto the track's line, then along it to `join`. The
/// straight part is shorter where `join` is too near for all of it, and takes up a rest of up to
/// [`SMALLEST_REST_NM`] before `join`. `None` when `join` is too near
/// even for the 45° step alone.
pub(crate) fn escape(pad: Point, reach_nm: f64, join: Point, onward: Vector) -> Option<Vec<Point>> {
    let sign = |component: f64| if component.abs() < 1e-9 { 0 } else { component.signum() as i64 };
    let (ux, uy) = (sign(onward.0), sign(onward.1));
    let (dx, dy) = (join.x_nm - pad.x_nm, join.y_nm - pad.y_nm);
    // The 45° step that brings the pad's line onto the track's, in whole nanometres.
    let (sx, sy) = if ux != 0 && uy != 0 {
        // Along a diagonal `ux·x - uy·y` stays the same; one axis step changes it.
        let beside = ux * dx - uy * dy;
        if beside > 0 { (ux * beside, 0) } else { (0, -uy * beside) }
    } else if ux != 0 {
        (ux * dy.abs(), dy)
    } else {
        (dx, uy * dx.abs())
    };
    let remaining = if ux != 0 { (dx - sx) * ux } else { (dy - sy) * uy };
    if remaining < 0 {
        return None;
    }
    let unit = ((ux * ux + uy * uy) as f64).sqrt();
    let straight = (reach_nm / unit).ceil().max(0.) as i64;
    let straight = if remaining - straight <= SMALLEST_REST_NM { remaining } else { straight };
    let edge = Point { x_nm: pad.x_nm + ux * straight, y_nm: pad.y_nm + uy * straight };
    let mut points = vec![pad, edge, Point { x_nm: edge.x_nm + sx, y_nm: edge.y_nm + sy }, join];
    points.dedup();
    Some(points)
}

/// The smallest step sideways at a pad that is rounded. A smaller one is hidden by the track.
const SMALLEST_ROUNDED_STEP_NM: f64 = 1_000.;
/// The turn from a track onto its via and back.
const EIGHTH_TURN: f64 = std::f64::consts::FRAC_PI_4;

/// The way out of a pad like [`escape`], for a track whose corners become arcs: straight for
/// `reach_nm`, then sideways in two opposite bends onto the track's line. Returns its corners and
/// the radius of the two arcs, which is `radius_nm`, or the largest that fits before `join` where
/// there is less room. `None` where not even `least_nm` fits, or the step is too small to see.
pub(crate) fn rounded_escape(pad: Point, reach_nm: f64, join: Point, onward: Vector, radius_nm: i64, least_nm: i64) -> Option<(Vec<Point>, i64)> {
    let (_, beside) = ahead_and_beside(pad, join, onward);
    let edge = along(pad, onward, reach_nm.ceil() as i64);
    let room = ahead_and_beside(edge, join, onward).0;
    if beside < SMALLEST_ROUNDED_STEP_NM {
        return None;
    }
    let fits = |radius: i64| step_ahead(beside, radius as f64) as f64 <= room;
    let radius = largest(least_nm, radius_nm, fits)?;
    let rest = room - step_ahead(beside, radius as f64) as f64;
    // A rest too short for a track of its own goes to the straight part at the pad.
    let [first, second] = sideways_step(edge, join, onward, radius as f64, rest > SMALLEST_REST_NM as f64).ok()?;
    let mut points = vec![pad, first, second, join];
    points.dedup();
    Some((points, radius))
}

/// Samples along each arc of [`rounded_path`]; a 90° arc of 2 mm then strays under 3 µm inside its chords.
const ARC_SAMPLES: usize = 16;

/// The centerline of `points` as copper with arcs of `radius_nm`: each inner corner becomes its
/// arc, sampled as a polyline, so clearance checks see the rounded copper instead of the sharp
/// corner. A corner that runs straight on, or whose arc needs more than either leg beside it,
/// stays sharp. The first and last points are kept.
pub(crate) fn rounded_path(points: &[Point], radius_nm: i64) -> Vec<Point> {
    let radius = radius_nm as f64;
    let mut path = Vec::with_capacity(points.len() * (ARC_SAMPLES + 1));
    let Some(&first) = points.first() else { return path };
    path.push(first);
    for corner in points.windows(3) {
        let (a, b, c) = (corner[0], corner[1], corner[2]);
        let (arriving, leaving) = (direction(a, b), direction(b, c));
        let turn = dot(arriving, leaving).clamp(-1., 1.).acos();
        let tangent = radius * (turn / 2.).tan();
        if turn < 1e-9 || !tangent.is_finite() || tangent > distance(a, b) || tangent > distance(b, c) {
            path.push(b);
            continue;
        }
        // The centre lies on the inside of the turn, one radius from where the arc leaves the leg.
        let sign = (arriving.0 * leaving.1 - arriving.1 * leaving.0).signum();
        let inside = (-arriving.1 * sign, arriving.0 * sign);
        let from = (b.x_nm as f64 - arriving.0 * tangent, b.y_nm as f64 - arriving.1 * tangent);
        let center = (from.0 + inside.0 * radius, from.1 + inside.1 * radius);
        let (x, y) = (from.0 - center.0, from.1 - center.1);
        for step in 0..=ARC_SAMPLES {
            let angle = sign * turn * step as f64 / ARC_SAMPLES as f64;
            let (sin, cos) = angle.sin_cos();
            path.push(Point { x_nm: (center.0 + x * cos - y * sin).round() as i64, y_nm: (center.1 + x * sin + y * cos).round() as i64 });
        }
    }
    if let Some(&last) = points.last().filter(|_| points.len() > 1) {
        path.push(last);
    }
    path.dedup();
    path
}

/// The radius for the 45° bend between a track and the leg to its via: `radius_nm`, or the largest
/// that fits where the leg of `leg_nm` or the `run_nm` of track free for it is shorter. `None`
/// where that is below `least_nm`.
pub(crate) fn via_bend_radius(leg_nm: f64, run_nm: f64, radius_nm: i64, least_nm: i64) -> Option<i64> {
    let room = leg_nm.min(run_nm) - SMALLEST_REST_NM as f64;
    largest(least_nm, radius_nm, |radius| radius as f64 * (EIGHTH_TURN / 2.).tan() <= room)
}

/// The largest of `least..=most` that `fits`, when every smaller one fits too. `None` when even
/// `least` does not, or the range is empty.
fn largest(least: i64, most: i64, fits: impl Fn(i64) -> bool) -> Option<i64> {
    if least > most || !fits(least) {
        return None;
    }
    let (mut fitting, mut over) = (least, most + 1);
    while over - fitting > 1 {
        let middle = fitting + (over - fitting) / 2;
        if fits(middle) {
            fitting = middle;
        } else {
            over = middle;
        }
    }
    Some(fitting)
}

/// The points from `pad` to `join` in at most two segments at multiples of 45°, ending in the
/// direction closest to `onward`, the unit direction of the track the fan joins. A diagonal and
/// a straight leg can be taken in either order; the order whose last leg turns least into
/// `onward` wins, the diagonal first on a tie. `[join]` when the pad centre is the join point.
/// `None` when even the better order would turn back by more than 90° into the track.
pub(crate) fn fan(pad: Point, join: Point, onward: Vector) -> Option<Vec<Point>> {
    fans(pad, join, onward).into_iter().next()
}

/// Whether `way`, a fan from [`fans`], takes its 45° leg next to the pad: its first leg is at 45° to the coupled run.
pub(crate) fn converges_at_pad(way: &[Point], onward: Vector) -> bool {
    let diagonal = onward.0.abs() > 0.5 && onward.1.abs() > 0.5;
    way.len() == 3 && ((way[1].x_nm != way[0].x_nm && way[1].y_nm != way[0].y_nm) != diagonal)
}

/// Every way [`fan`] can take, best first: the one it takes, then the other order of its legs if
/// that does not turn back either. Empty when both would.
pub(crate) fn fans(pad: Point, join: Point, onward: Vector) -> Vec<Vec<Point>> {
    if pad == join {
        return vec![vec![join]];
    }
    let candidates = if is_octilinear(pad, join) {
        vec![vec![pad, join]]
    } else {
        let (dx, dy) = (join.x_nm - pad.x_nm, join.y_nm - pad.y_nm);
        let diagonal = dx.abs().min(dy.abs());
        let (sx, sy) = (dx.signum() * diagonal, dy.signum() * diagonal);
        vec![
            vec![pad, Point { x_nm: pad.x_nm + sx, y_nm: pad.y_nm + sy }, join],
            vec![pad, Point { x_nm: join.x_nm - sx, y_nm: join.y_nm - sy }, join],
        ]
    };
    let score = |points: &Vec<Point>| dot(direction(points[points.len() - 2], join), onward);
    let mut candidates: Vec<_> = candidates.into_iter().filter(|points| score(points) >= -1e-9).collect();
    if candidates.len() == 2 && score(&candidates[1]) > score(&candidates[0]) + 1e-12 {
        candidates.swap(0, 1);
    }
    candidates
}

/// [`fan`], or with `late` set the same two legs in the other order: straight out of the pad
/// first, with the 45° leg at the track. Falls back to [`fan`] when there is only one way to
/// join the two points or the late 45° leg would turn back.
pub(crate) fn fan_with(pad: Point, join: Point, onward: Vector, late: bool) -> Option<Vec<Point>> {
    let early = fan(pad, join, onward)?;
    if !late || early.len() != 3 {
        return Some(early);
    }
    // The opposite corner of the parallelogram the two legs span.
    let corner = Point { x_nm: pad.x_nm + join.x_nm - early[1].x_nm, y_nm: pad.y_nm + join.y_nm - early[1].y_nm };
    Some(if dot(direction(corner, join), onward) > 0. { vec![pad, corner, join] } else { early })
}

#[cfg(test)]
mod tests;

#[test]
fn returning_to_the_same_copper_layer_rechecks_earlier_runs() {
    let points = [0, 100, 30, 80].map(|x_nm| Point { x_nm, y_nm: 0 });
    let [front, back, inner] = [1, 2, 3].map(uuid::Uuid::from_u128);
    let check = |end| check_turns(&points, &[0, 1, 2, 3], &[1, 2], &[front, back, end]);
    assert!(check(front).is_err());
    assert!(check(inner).is_ok());
}
