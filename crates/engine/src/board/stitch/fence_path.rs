//! Exact offset curves for a directed chain of straight tracks and native circular arcs.
//!
//! Pitch is measured along the fence row itself, not along the signal centerline, so the
//! outside of a bend never stretches spacing and the inside never bunches stations past the
//! trimmed corner. Every corner — line-line, line-arc, arc-line and arc-arc — is solved
//! analytically (radius-preserving circular fillet on the outside, exact curve intersection
//! on the inside) with zero polygonal approximation.
use super::verify::check_cancel;
use crate::{
    CommandError,
    board::{
        arc::{ArcTrack, Direction, geometry::ArcGeometry},
        track::Track,
        work::yield_unit,
    },
    schematic::{MAX_CENTER_NM, Point},
};
use std::{
    f64::consts::{PI, TAU},
    sync::atomic::AtomicBool,
};
use uuid::Uuid;

/// Maximum number of legs in one addressed fence chain.
pub const MAX_FENCE_LEGS: usize = 1024;
/// Maximum pair-boundary contact checks executed per cooperative work unit.
const PAIR_CONTACT_PAIRS_PER_UNIT: usize = 32;
/// Maximum site-to-boundary winding turns evaluated per cooperative work unit.
const PAIR_WINDING_CHECKS_PER_UNIT: usize = 64;

const JOIN_EPSILON_NM: f64 = 1e-5;
const MATCH_EPSILON_NM: f64 = 1e-2;

#[derive(Clone, Copy, Debug)]
struct XY(f64, f64);

impl XY {
    /// Convert a validated authored point without rounding.
    fn from_point(at: Point) -> Self {
        Self(at.x_nm as f64, at.y_nm as f64)
    }

    fn plus(self, b: Self) -> Self {
        Self(self.0 + b.0, self.1 + b.1)
    }

    fn minus(self, b: Self) -> Self {
        Self(self.0 - b.0, self.1 - b.1)
    }

    fn times(self, scale: f64) -> Self {
        Self(self.0 * scale, self.1 * scale)
    }

    fn norm(self) -> f64 {
        self.0.hypot(self.1)
    }

    fn cross(self, b: Self) -> f64 {
        self.0 * b.1 - self.1 * b.0
    }

    fn dot(self, b: Self) -> f64 {
        self.0 * b.0 + self.1 * b.1
    }

    /// Right-side normal in the board's X-right, Y-down coordinate system.
    fn right(self) -> Self {
        Self(-self.1, self.0)
    }

    fn unit_angle(theta: f64) -> Self {
        Self(theta.cos(), theta.sin())
    }

    fn angle(self) -> f64 {
        self.1.atan2(self.0)
    }

    fn rounded_in_range(self) -> Result<Point, CommandError> {
        if !self.0.is_finite() || !self.1.is_finite() {
            return Err(invalid("fence geometry produced a non-finite coordinate"));
        }
        let x = self.0.round();
        let y = self.1.round();
        let limit = MAX_CENTER_NM as f64;
        if x < -limit || x > limit || y < -limit || y > limit {
            return Err(CommandError::InvalidParams("fence via position lies outside board coordinates".into()));
        }
        Ok(Point { x_nm: x as i64, y_nm: y as i64 })
    }
}

/// One authored leg in its traversal orientation. Arcs are represented by their validated
/// circular centerline, never a sequence of chords.
#[derive(Clone, Copy, Debug)]
pub(super) enum Leg {
    Line { start: Point, end: Point },
    Arc { geometry: ArcGeometry, reverse: bool },
}

#[derive(Clone, Copy, Debug)]
enum Curve {
    Line { a: XY, b: XY },
    Arc { center: XY, radius: f64, angle: f64, sweep: f64 },
}

impl Leg {
    /// Validate the native circular geometry once and retain its traversal direction.
    pub(super) fn arc(arc: &ArcTrack, reverse: bool) -> Result<Self, CommandError> {
        let geometry = ArcGeometry::from_track(arc).map_err(CommandError::InvalidParams)?;
        Ok(Self::Arc { geometry, reverse })
    }

    /// Flip the traversal orientation of this leg.
    pub(super) fn reversed(self) -> Self {
        match self {
            Self::Line { start, end } => Self::Line { start: end, end: start },
            Self::Arc { geometry, reverse } => Self::Arc { geometry, reverse: !reverse },
        }
    }

    /// Give the two authored connection points in path direction.
    pub(super) fn ends(self) -> (Point, Point) {
        match self {
            Self::Line { start, end } => (start, end),
            Self::Arc { geometry, reverse: false } => (geometry.start_point(), geometry.end_point()),
            Self::Arc { geometry, reverse: true } => (geometry.end_point(), geometry.start_point()),
        }
    }

    /// Evaluate the directed native centerline and its unit traversal tangent at a joint.
    fn tangent(self, end: bool) -> XY {
        match self {
            Self::Line { start, end } => {
                let delta = XY::from_point(end).minus(XY::from_point(start));
                delta.times(1.0 / delta.norm())
            }
            Self::Arc { geometry, reverse } => {
                let direction = arc_sign(geometry, reverse);
                XY::unit_angle(arc_angle(geometry, reverse) + if end { direction * geometry.sweep() } else { 0.0 }).right().times(direction)
            }
        }
    }

    /// Construct the exact parallel curve. A collapsed inner arc has no valid offset row.
    fn offset(self, distance: f64) -> Result<Curve, CommandError> {
        match self {
            Self::Line { start, end } => {
                if start == end {
                    return Err(invalid("the route contains a zero-length track"));
                }
                let delta = self.tangent(false).right().times(distance);
                Ok(Curve::Line { a: XY::from_point(start).plus(delta), b: XY::from_point(end).plus(delta) })
            }
            Self::Arc { geometry, reverse } => {
                let direction = arc_sign(geometry, reverse);
                let radius = geometry.radius() - direction * distance;
                if radius <= JOIN_EPSILON_NM {
                    return Err(invalid("fence offset would collapse an inner arc"));
                }
                let (x, y) = geometry.center();
                Ok(Curve::Arc { center: XY(x, y), radius, angle: arc_angle(geometry, reverse), sweep: direction * geometry.sweep() })
            }
        }
    }
}

/// Signed traversal in board coordinates: clockwise has increasing angle.
fn arc_sign(geometry: ArcGeometry, reverse: bool) -> f64 {
    if (geometry.direction() == Direction::Clockwise) != reverse { 1.0 } else { -1.0 }
}

/// Reverse traversal starts at the projected circular end, not the authored rounding offset.
fn arc_angle(geometry: ArcGeometry, reverse: bool) -> f64 {
    if reverse { geometry.start_angle() - arc_sign(geometry, true) * geometry.sweep() } else { geometry.start_angle() }
}

impl Curve {
    /// Exact curve length, in row nanometers.
    fn len(self) -> f64 {
        match self {
            Self::Line { a, b } => b.minus(a).norm(),
            Self::Arc { radius, sweep, .. } => radius * sweep.abs(),
        }
    }

    /// Interpolate by fraction of the curve's length.
    fn at(self, fraction: f64) -> XY {
        match self {
            Self::Line { a, b } => a.plus(b.minus(a).times(fraction)),
            Self::Arc { center, radius, angle, sweep } => center.plus(XY::unit_angle(angle + fraction * sweep).times(radius)),
        }
    }
}

fn invalid(message: &str) -> CommandError {
    CommandError::InvalidParams(message.into())
}

/// Resolve an ordered list of track and/or circular arc UUIDs into an oriented touching chain.
/// Individual segments drawn backwards relative to the chain are reversed automatically;
/// a single-segment chain keeps its authored `start -> end` direction.
pub(super) fn resolve_chain(tracks: &[Track], arcs: &[ArcTrack], ids: &[Uuid]) -> Result<Vec<Leg>, CommandError> {
    if ids.is_empty() || ids.len() > MAX_FENCE_LEGS {
        return Err(invalid(&format!("a fence chain must name 1 to {MAX_FENCE_LEGS} tracks or arcs")));
    }
    let mut raw = Vec::with_capacity(ids.len());
    for &id in ids {
        if let Ok(index) = tracks.binary_search_by_key(&id, |track| track.id) {
            let track = &tracks[index];
            if track.start == track.end {
                return Err(invalid("the route contains a zero-length track"));
            }
            raw.push(Leg::Line { start: track.start, end: track.end });
        } else if let Ok(index) = arcs.binary_search_by_key(&id, |arc| arc.id) {
            raw.push(Leg::arc(&arcs[index], false)?);
        } else {
            return Err(CommandError::NotFound(format!("unknown track or arc {id}")));
        }
    }
    if raw.len() == 1 {
        return Ok(raw);
    }
    let (s0, e0) = raw[0].ends();
    let (s1, e1) = raw[1].ends();
    let first = if e0 == s1 || e0 == e1 {
        raw[0]
    } else if s0 == s1 || s0 == e1 {
        raw[0].reversed()
    } else {
        return Err(invalid("fence path must be an ordered chain with touching endpoints"));
    };
    let mut ordered = Vec::with_capacity(raw.len());
    let mut cursor = first.ends().1;
    ordered.push(first);
    for leg in raw.into_iter().skip(1) {
        let (s, e) = leg.ends();
        if s == cursor {
            ordered.push(leg);
            cursor = e;
        } else if e == cursor {
            ordered.push(leg.reversed());
            cursor = s;
        } else {
            return Err(invalid("fence path must be an ordered chain with touching endpoints"));
        }
    }
    Ok(ordered)
}

/// Reverse the traversal direction of an entire chain of legs.
pub(super) fn reverse_chain(legs: &[Leg]) -> Vec<Leg> {
    legs.iter().rev().map(|leg| leg.reversed()).collect()
}

/// Closed centerline contact in board projection, independent of copper layer or traversal.
fn touches(a: Leg, b: Leg) -> bool {
    let distance = match (a, b) {
        (Leg::Line { start, end }, Leg::Line { start: c, end: d }) => crate::board::geometry::segment_distance(start, end, c, d),
        (Leg::Arc { geometry, .. }, Leg::Line { start, end }) | (Leg::Line { start, end }, Leg::Arc { geometry, .. }) => {
            geometry.distance_to_segment(start, end)
        }
        (Leg::Arc { geometry, .. }, Leg::Arc { geometry: other, .. }) => geometry.distance_to_arc(&other),
    };
    distance <= JOIN_EPSILON_NM
}

/// Shortest Euclidean distance from `p` to the closed floating-point segment `a..b`.
fn point_to_segment_distance(p: XY, a: XY, b: XY) -> f64 {
    let d = b.minus(a);
    let len2 = d.dot(d);
    let t = if len2 > 0.0 { (p.minus(a).dot(d) / len2).clamp(0.0, 1.0) } else { 0.0 };
    p.minus(a.plus(d.times(t))).norm()
}

/// Shortest Euclidean distance between two closed floating-point segments `a0..a1` and `b0..b1`.
fn segment_segment_distance(a0: XY, a1: XY, b0: XY, b1: XY) -> f64 {
    let da = a1.minus(a0);
    let db = b1.minus(b0);
    let denom = da.cross(db);
    if denom.abs() > 0.0 {
        let diff = b0.minus(a0);
        let t = diff.cross(db) / denom;
        let u = diff.cross(da) / denom;
        if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
            return 0.0;
        }
    }
    point_to_segment_distance(a0, b0, b1)
        .min(point_to_segment_distance(a1, b0, b1))
        .min(point_to_segment_distance(b0, a0, a1))
        .min(point_to_segment_distance(b1, a0, a1))
}

/// Return whether two straight boundary legs sharing `joint` (`p -> joint -> q`) fold back or
/// touch anywhere beyond `joint`.
fn adjacent_line_line_touches(joint: Point, p: Point, q: Point) -> bool {
    let origin = XY::from_point(joint);
    if same_ray(XY::from_point(p).minus(origin), XY::from_point(q).minus(origin)) {
        return true;
    }
    crate::board::geometry::point_distance(p, joint, q) <= JOIN_EPSILON_NM || crate::board::geometry::point_distance(q, joint, p) <= JOIN_EPSILON_NM
}

/// Test a circle/chord root against the two authored rays without rounding it to a board
/// point or even an angle. In center-relative coordinates the chord is `2 n·p = h`;
/// `branch` is the sign along n.right() from its midpoint (zero for the foot).
fn sweep_contains_root(arc: ArcGeometry, n: (i128, i128), h: i128, branch: i128) -> bool {
    let (cx, cy) = arc.center();
    let radial = |p: Point| (i128::from(p.x_nm) - cx as i128, i128::from(p.y_nm) - cy as i128);
    let start = radial(arc.start_point());
    let end = radial(arc.end_point());
    let squared = |(x, y): (i128, i128)| (x * x + y * y) as u128;
    // On a ±1 m board |v| <= 16e18 and scale <= 8e18. The square fits u128,
    // but its product needs 192 bits. Multiply its 64-bit halves with carry and
    // return (upper 128, lower 64) for lexicographic comparison.
    let scaled_square = |v: i128, scale: u128| {
        let square = v.unsigned_abs().pow(2);
        let low = u128::from(square as u64) * scale;
        let high = (square >> 64) * scale + (low >> 64);
        (high, low as u64)
    };
    let side = |ray: (i128, i128)| {
        // 2 |n|² (ray × p) = h (ray × n) + branch sqrt(4 R² |n|² - h²) (ray · n).
        // For opposing signs compare magnitudes by squaring and cancelling |n|².
        let cross = ray.0 * n.1 - ray.1 * n.0;
        let dot = ray.0 * n.0 + ray.1 * n.1;
        let a = h.signum() * cross.signum();
        let b = branch * dot.signum();
        if a == 0 || a != -b {
            return a + b;
        }
        match scaled_square(h, squared(ray)).cmp(&scaled_square(2 * dot, squared(start))) {
            std::cmp::Ordering::Greater => a,
            std::cmp::Ordering::Less => b,
            std::cmp::Ordering::Equal => 0,
        }
    };
    let direction = if arc.direction() == Direction::Clockwise { 1 } else { -1 };
    let after_start = direction * side(start) >= 0;
    let before_end = direction * side(end) <= 0;
    if direction * (start.0 * end.1 - start.1 * end.0) < 0 { after_start || before_end } else { after_start && before_end }
}

/// Exact integer squared-distance residual `|point - center|² - |start - center|²`.
fn circle_residual(point: Point, arc: ArcGeometry) -> i128 {
    let (cx, cy) = arc.center();
    let (cx, cy) = (cx as i128, cy as i128);
    let sq = |p: Point| {
        let x = i128::from(p.x_nm) - cx;
        let y = i128::from(p.y_nm) - cy;
        x * x + y * y
    };
    sq(point) - sq(arc.start_point())
}

/// Stable roots in increasing order along the chord, for `a * t² + 2 * b * t + c = 0`, `a > 0`, `disc = b² - a * c >= 0`.
fn quad_roots(a: f64, b: f64, c: f64, disc: f64) -> (f64, f64) {
    let s = disc.sqrt();
    let q = if b >= 0.0 { -(b + s) } else { -(b - s) };
    if q == 0.0 {
        (0.0, 0.0)
    } else if b >= 0.0 {
        (q / a, c / q)
    } else {
        (c / q, q / a)
    }
}

/// Authored and circular positions of the end opposite the joint. At the joint itself
/// only the authored point is shared: its circular projection can be a separate hit.
fn opposite_arc_end(joint: Point, arc: ArcGeometry) -> (XY, XY) {
    if joint == arc.start_point() {
        let (x, y) = arc.circular_end();
        (XY::from_point(arc.end_point()), XY(x, y))
    } else {
        let start = XY::from_point(arc.start_point());
        (start, start)
    }
}

/// The winding boundary includes the radial link from a rounded authored end to its
/// circular projection. Keep its direction integral for the intersection solver, and
/// compute the parameter limit by rationalizing the difference of radii (at most 1 nm).
fn end_link(arc: ArcGeometry) -> Option<(Point, XY, f64)> {
    if !arc.has_off_circle_end() {
        return None;
    }
    let origin = arc.end_point();
    let (cx, cy) = arc.center();
    let radial = XY::from_point(origin).minus(XY(cx, cy));
    let residual = circle_residual(origin, arc);
    let distance = radial.norm();
    let length = residual.abs() as f64 / (distance + arc.radius());
    (length > JOIN_EPSILON_NM).then_some((origin, radial.times(-residual.signum() as f64), length / distance))
}

/// Two nonzero integer directions from the joint overlap only on the same ray.
fn same_ray(a: XY, b: XY) -> bool {
    let (ax, ay) = (a.0 as i128, a.1 as i128);
    let (bx, by) = (b.0 as i128, b.1 as i128);
    ax * by == ay * bx && ax * bx + ay * by > 0
}

/// Return whether a straight leg (`joint..line_other`) and an adjacent circular arc sharing
/// `joint` have any intersection or contact beyond that shared endpoint.
fn adjacent_line_arc_touches(joint: Point, line_other: Point, arc: ArcGeometry) -> bool {
    let joint_xy = XY::from_point(joint);
    let other_xy = XY::from_point(line_other);
    let (arc_other, arc_other_circ) = opposite_arc_end(joint, arc);

    if point_to_segment_distance(arc_other, joint_xy, other_xy) <= JOIN_EPSILON_NM
        || point_to_segment_distance(arc_other_circ, joint_xy, other_xy) <= JOIN_EPSILON_NM
        || arc.distance_to_point((other_xy.0, other_xy.1)) <= JOIN_EPSILON_NM
    {
        return true;
    }

    let d = other_xy.minus(joint_xy);
    let hits_link = end_link(arc).is_some_and(|(origin, link_d, limit)| {
        if origin == joint {
            same_ray(link_d, d)
        } else {
            let link_start = XY::from_point(origin);
            segment_segment_distance(joint_xy, other_xy, link_start, link_start.plus(link_d.times(limit))) <= JOIN_EPSILON_NM
        }
    });
    joint == line_other || hits_link || segment_hits_sweep(joint, d, 1.0, joint, arc)
}

/// Test `origin + t * d`, `0 <= t <= limit`, against the closed sweep, exempting only
/// `joint`. Both a straight leg and a radial end link use integer directions.
fn segment_hits_sweep(origin: Point, d: XY, limit: f64, joint: Point, arc: ArcGeometry) -> bool {
    let origin_xy = XY::from_point(origin);
    let joint_xy = XY::from_point(joint);
    let (cx, cy) = arc.center();
    let center = XY(cx, cy);
    let p0 = origin_xy.minus(center);
    let (p0x, p0y) = (p0.0 as i128, p0.1 as i128);
    let (dx, dy) = (d.0 as i128, d.1 as i128);
    let intersects = |t: f64, branch: i128| {
        if t < 0.0 || t > limit {
            return false;
        }
        let offset = d.times(t);
        origin_xy.minus(joint_xy).plus(offset).norm() > JOIN_EPSILON_NM
            && (p0.plus(offset).norm() - arc.radius()).abs() <= JOIN_EPSILON_NM
            && sweep_contains_root(arc, (dy, -dx), 2 * (p0x * dy - p0y * dx), branch)
    };
    let a_i = dx * dx + dy * dy;
    let b_i = p0x * dx + p0y * dy;
    let c_i = circle_residual(origin, arc);
    let (a_f, b_f, c_f) = (a_i as f64, b_i as f64, c_i as f64);
    if c_i == 0 {
        // Factor out the known root; the other lies across the chord midpoint.
        return intersects(0.0, b_i.signum()) || intersects(-2.0 * b_f / a_f, -b_i.signum());
    }
    let disc = match (b_i.checked_mul(b_i), a_i.checked_mul(c_i)) {
        (Some(bb), Some(ac)) => bb.checked_sub(ac).map_or(b_f * b_f - a_f * c_f, |v| v as f64),
        _ => b_f * b_f - a_f * c_f,
    };
    if disc <= 0.0 {
        return intersects(-b_f / a_f, 0);
    }
    let (t1, t2) = quad_roots(a_f, b_f, c_f, disc);
    intersects(t1, -1) || intersects(t2, 1)
}

/// Return whether two consecutive circular arcs sharing `joint` (`a -> joint -> b`) overlap,
/// cross, or touch anywhere beyond that shared endpoint.
fn adjacent_arc_arc_touches(joint: Point, a: ArcGeometry, a_rev: bool, b: ArcGeometry, b_rev: bool) -> bool {
    let joint_xy = XY::from_point(joint);
    let (a_other, a_other_circ) = opposite_arc_end(joint, a);
    let (b_other, b_other_circ) = opposite_arc_end(joint, b);

    if a.distance_to_point((b_other.0, b_other.1)) <= JOIN_EPSILON_NM
        || a.distance_to_point((b_other_circ.0, b_other_circ.1)) <= JOIN_EPSILON_NM
        || b.distance_to_point((a_other.0, a_other.1)) <= JOIN_EPSILON_NM
        || b.distance_to_point((a_other_circ.0, a_other_circ.1)) <= JOIN_EPSILON_NM
    {
        return true;
    }

    // Off-circle end links (at the joint or opposite end) can overlap or cut the other sweep.
    let a_link = end_link(a);
    let b_link = end_link(b);
    let links_touch = a_link.zip(b_link).is_some_and(|((ao, ad, al), (bo, bd, bl))| {
        if ao == joint && bo == joint {
            same_ray(ad, bd)
        } else {
            let a0 = XY::from_point(ao);
            let b0 = XY::from_point(bo);
            segment_segment_distance(a0, a0.plus(ad.times(al)), b0, b0.plus(bd.times(bl))) <= JOIN_EPSILON_NM
        }
    });
    if links_touch
        || a_link.is_some_and(|(origin, d, limit)| segment_hits_sweep(origin, d, limit, joint, b))
        || b_link.is_some_and(|(origin, d, limit)| segment_hits_sweep(origin, d, limit, joint, a))
    {
        return true;
    }

    let (acx, acy) = a.center();
    let (bcx, bcy) = b.center();
    let ca = XY(acx, acy);
    let cb = XY(bcx, bcy);
    let ra = a.radius();
    let rb = b.radius();
    let r_diff = (ra - rb).abs();
    let delta = cb.minus(ca);
    let dist_c = delta.norm();

    if dist_c <= JOIN_EPSILON_NM {
        if r_diff > JOIN_EPSILON_NM {
            return false;
        }
        if arc_sign(a, a_rev) != arc_sign(b, b_rev) {
            return true;
        }
        return a.sweep() + b.sweep() >= TAU - JOIN_EPSILON_NM / ra.max(rb).max(1.0);
    }

    let r_sum = ra + rb;
    if dist_c < r_diff - JOIN_EPSILON_NM || dist_c > r_sum + JOIN_EPSILON_NM {
        return false;
    }

    let (acx_i, acy_i) = (acx as i128, acy as i128);
    let (bcx_i, bcy_i) = (bcx as i128, bcy as i128);
    let dx = bcx_i - acx_i;
    let dy = bcy_i - acy_i;
    let d2_i = dx * dx + dy * dy;
    let pax = i128::from(joint.x_nm) - acx_i;
    let pay = i128::from(joint.y_nm) - acy_i;
    let ea = circle_residual(joint, a);
    let eb = circle_residual(joint, b);
    let de = eb - ea;
    let pa_dot_d = pax * dx + pay * dy;
    let b_i = -pax * dy + pay * dx;
    let d2_f = d2_i as f64;
    let b_f = b_i as f64;
    // The common chord has the same normal and branch ordering for both circles.
    // Translate its equation, not its floating-point roots, between their centers.
    let h = 2 * pa_dot_d + de;
    let on_both = |offset: XY, branch: i128| {
        offset.norm() > JOIN_EPSILON_NM && sweep_contains_root(a, (dx, dy), h, branch) && sweep_contains_root(b, (dx, dy), h - 2 * d2_i, branch)
    };
    let perp = delta.right();
    if ea == 0 && eb == 0 {
        // Reflect the known joint across the line of centers.
        return on_both(perp.times(-2.0 * b_f / d2_f), -b_i.signum());
    }
    let alpha = de as f64 / (2.0 * d2_f);
    let c_num_i = d2_i
        .checked_mul(4)
        .and_then(|v| v.checked_mul(ea))
        .and_then(|t1| de.checked_mul(4).and_then(|v| v.checked_mul(pa_dot_d)).and_then(|t2| t1.checked_add(t2)))
        .and_then(|t12| de.checked_mul(de).and_then(|t3| t12.checked_add(t3)));
    let c_f = c_num_i.map_or(ea as f64 + alpha * (2.0 * pa_dot_d as f64 + de as f64 / 2.0), |c_num| c_num as f64 / (4.0 * d2_f));
    let disc = match (b_i.checked_mul(b_i).and_then(|bb| bb.checked_mul(4)), c_num_i) {
        (Some(bb4), Some(c_num)) => bb4.checked_sub(c_num).map_or(b_f * b_f - d2_f * c_f, |v| v as f64 / 4.0),
        _ => b_f * b_f - d2_f * c_f,
    };
    if disc >= 0.0 {
        let (beta1, beta2) = quad_roots(d2_f, b_f, c_f, disc);
        let base = delta.times(alpha);
        let branch = i128::from(disc > 0.0);
        if on_both(base.plus(perp.times(beta1)), -branch) || on_both(base.plus(perp.times(beta2)), branch) {
            return true;
        }
    }
    if disc < 0.0 || disc.sqrt() / dist_c <= JOIN_EPSILON_NM {
        // Near tangency the two closest points are on the center line. Only the
        // sign of h matters for the angular test of a chord midpoint (branch 0).
        for (sa, sb, gap) in [(1, -1, (dist_c - r_sum).abs()), (1, 1, (dist_c + rb - ra).abs()), (-1, -1, (dist_c + ra - rb).abs())] {
            if gap <= JOIN_EPSILON_NM
                && sweep_contains_root(a, (dx, dy), sa, 0)
                && sweep_contains_root(b, (dx, dy), sb, 0)
                && ca.minus(joint_xy).plus(delta.times(sa as f64 * ra / dist_c)).norm() > JOIN_EPSILON_NM
                && cb.minus(joint_xy).plus(delta.times(sb as f64 * rb / dist_c)).norm() > JOIN_EPSILON_NM
            {
                return true;
            }
        }
    }
    false
}

/// Closed centerline contact between two consecutive boundary legs (`prev -> next`), permitting
/// their shared endpoint `prev.ends().1 == next.ends().0` while rejecting any additional contact.
fn adjacent_touches(prev: Leg, next: Leg) -> bool {
    let (prev_other, joint) = prev.ends();
    let (next_start, next_other) = next.ends();
    if joint != next_start {
        return touches(prev, next);
    }
    match (prev, next) {
        (Leg::Line { .. }, Leg::Line { .. }) => adjacent_line_line_touches(joint, prev_other, next_other),
        (Leg::Line { .. }, Leg::Arc { geometry, .. }) => adjacent_line_arc_touches(joint, prev_other, geometry),
        (Leg::Arc { geometry, .. }, Leg::Line { .. }) => adjacent_line_arc_touches(joint, next_other, geometry),
        (Leg::Arc { geometry: a, reverse: a_rev }, Leg::Arc { geometry: b, reverse: b_rev }) => adjacent_arc_arc_touches(joint, a, a_rev, b, b_rev),
    }
}

/// Determine the outward side of each parallel pair member. Both paths must be oriented
/// the same way, with their neighboring endpoints on consistent sides. The selected
/// member geometry itself is still checked against board rules at all proposed sites.
pub(super) async fn outer_sides(a: &[Leg], b: &[Leg], canceled: &AtomicBool) -> Result<(f64, f64), CommandError> {
    check_cancel(canceled)?;
    let side = |at: bool| -> Result<f64, CommandError> {
        let (a, b) = if at { (a.last(), b.last()) } else { (a.first(), b.first()) };
        let (Some(a), Some(b)) = (a, b) else {
            return Err(invalid("both pair paths are required"));
        };
        let na = a.tangent(at);
        let nb = b.tangent(at);
        let end = |leg: Leg| {
            let (start, end) = leg.ends();
            XY::from_point(if at { end } else { start })
        };
        let delta = end(*b).minus(end(*a));
        let (x, y) = (na.cross(delta), nb.cross(delta));
        if na.dot(nb) <= 0.0 || x.abs() <= JOIN_EPSILON_NM || y.abs() <= JOIN_EPSILON_NM || x.signum() != y.signum() {
            return Err(invalid("orient both pair paths in the same direction and select matching endpoints"));
        }
        Ok(x.signum())
    };
    let sign = side(false)?;
    if sign != side(true)? {
        return Err(invalid("pair paths cross or switch sides"));
    }
    // The two chains and the links between corresponding ends must bound a strip.
    // Reject crossings and tangencies anywhere, including adjacent curves beyond their joint.
    let boundary = pair_boundary(a, b);
    let mut checked = 0usize;
    for (i, &leg) in boundary.iter().enumerate() {
        for (j, &other) in boundary.iter().enumerate().skip(i + 1) {
            if checked == PAIR_CONTACT_PAIRS_PER_UNIT {
                checked = 0;
                yield_unit().await;
                check_cancel(canceled)?;
            }
            checked += 1;
            let contact = if j == i + 1 {
                adjacent_touches(leg, other)
            } else if i == 0 && j == boundary.len() - 1 {
                adjacent_touches(other, leg)
            } else {
                touches(leg, other)
            };
            if contact {
                return Err(invalid("pair paths cross or have ambiguous correspondence"));
            }
        }
    }
    Ok((-sign, sign))
}

fn pair_boundary(a: &[Leg], b: &[Leg]) -> Vec<Leg> {
    let mut boundary = a.to_vec();
    boundary.push(Leg::Line { start: a[a.len() - 1].ends().1, end: b[b.len() - 1].ends().1 });
    boundary.extend(b.iter().rev().map(|leg| leg.reversed()));
    boundary.push(Leg::Line { start: b[0].ends().0, end: a[0].ends().0 });
    boundary
}

/// Signed angle subtended at the origin. Refuse a site on a straight boundary,
/// including the tiny link from a circular endpoint to its authored rounding.
fn line_turn(a: XY, b: XY) -> Result<f64, CommandError> {
    let delta = b.minus(a);
    let nearest = if delta.dot(delta) == 0.0 { a } else { a.plus(delta.times((-a.dot(delta) / delta.dot(delta)).clamp(0.0, 1.0))) };
    if nearest.norm() <= JOIN_EPSILON_NM {
        return Err(invalid("fence offset touches the pair boundary"));
    }
    Ok(a.cross(b).atan2(a.dot(b)))
}

fn boundary_turn(leg: Leg, site: XY) -> Result<f64, CommandError> {
    match leg {
        Leg::Line { start, end } => line_turn(XY::from_point(start).minus(site), XY::from_point(end).minus(site)),
        Leg::Arc { geometry, reverse } => {
            if geometry.distance_to_point((site.0, site.1)) <= JOIN_EPSILON_NM {
                return Err(invalid("fence offset touches the pair boundary"));
            }
            let a = XY::from_point(geometry.start_point()).minus(site);
            let (x, y) = geometry.circular_end();
            let b = XY(x, y).minus(site);
            let (cx, cy) = geometry.center();
            let mut turn = a.cross(b).atan2(a.dot(b));
            // Outside the circle its entire image spans at most pi. Inside, the
            // sight line rotates monotonically in the authored sweep direction.
            let sign = arc_sign(geometry, false);
            if XY(cx, cy).minus(site).norm() < geometry.radius() && turn * sign < 0.0 {
                turn += sign * TAU;
            }
            turn += line_turn(b, XY::from_point(geometry.end_point()).minus(site))?;
            Ok(if reverse { -turn } else { turn })
        }
    }
}

/// A locally outward offset can land inside a different bend of the same pair.
/// Check winding at the actual rounded sites before any copper trials.
pub(super) async fn validate_pair_sites(a: &[Leg], b: &[Leg], sites: &[Point], canceled: &AtomicBool) -> Result<(), CommandError> {
    check_cancel(canceled)?;
    let boundary = pair_boundary(a, b);
    let mut checked = 0usize;
    for &site in sites {
        let mut turn = 0.0;
        for &leg in &boundary {
            if checked == PAIR_WINDING_CHECKS_PER_UNIT {
                checked = 0;
                yield_unit().await;
                check_cancel(canceled)?;
            }
            checked += 1;
            turn += boundary_turn(leg, XY::from_point(site))?;
        }
        if turn.abs() > PI {
            return Err(invalid("fence offset enters the pair corridor"));
        }
    }
    Ok(())
}

/// Align `negative` to `positive` when the negative member was authored in reverse order,
/// returning the aligned negative chain and `(positive_sign, negative_sign)`.
pub(super) async fn align_pair_legs(positive: &[Leg], negative: &[Leg], canceled: &AtomicBool) -> Result<(Vec<Leg>, (f64, f64)), CommandError> {
    check_cancel(canceled)?;
    match outer_sides(positive, negative, canceled).await {
        Ok(signs) => Ok((negative.to_vec(), signs)),
        Err(forward_error) => {
            check_cancel(canceled)?;
            yield_unit().await;
            check_cancel(canceled)?;
            let reversed = reverse_chain(negative);
            match outer_sides(positive, &reversed, canceled).await {
                Ok(signs) => Ok((reversed, signs)),
                Err(_) => {
                    check_cancel(canceled)?;
                    Err(forward_error)
                }
            }
        }
    }
}

/// Parameter fraction `s in (0, 1)` of point `point` along an arc `(center, angle, sweep)`,
/// if it lies strictly inside the arc with at least `JOIN_EPSILON_NM` remaining on both sides.
fn arc_interior_fraction(center: XY, radius: f64, angle: f64, sweep: f64, point: XY) -> Option<f64> {
    let span = sweep.abs();
    if span <= 0.0 || radius <= 0.0 {
        return None;
    }
    let phi = point.minus(center).angle();
    let delta = if sweep >= 0.0 { (phi - angle).rem_euclid(TAU) } else { (angle - phi).rem_euclid(TAU) };
    let s = delta / span;
    let margin = JOIN_EPSILON_NM / (radius * span);
    if s > margin && s < 1.0 - margin { Some(s) } else { None }
}

/// Analytical interior intersections between line segment `a..b` and circle `(center, radius)`.
/// Returns `(t, point)` pairs strictly inside the segment with remaining length > `JOIN_EPSILON_NM`.
fn line_circle_intersections(a: XY, b: XY, center: XY, radius: f64) -> Vec<(f64, XY)> {
    let d = b.minus(a);
    let len = d.norm();
    let aa = d.dot(d);
    if len <= JOIN_EPSILON_NM || aa <= 0.0 {
        return Vec::new();
    }
    let f = a.minus(center);
    let bb = 2.0 * f.dot(d);
    let cc = f.dot(f) - radius * radius;
    let disc = bb * bb - 4.0 * aa * cc;
    if disc < 0.0 {
        return Vec::new();
    }
    let root = disc.sqrt();
    let margin = JOIN_EPSILON_NM / len;
    let mut hits = Vec::with_capacity(2);
    for sign in [-1.0, 1.0] {
        let t = (-bb + sign * root) / (2.0 * aa);
        if t > margin && t < 1.0 - margin {
            hits.push((t, a.plus(d.times(t))));
        }
    }
    hits
}

/// Analytical intersections between two circles `(c1, r1)` and `(c2, r2)`.
fn circle_circle_intersections(c1: XY, r1: f64, c2: XY, r2: f64) -> Vec<XY> {
    let delta = c2.minus(c1);
    let d = delta.norm();
    if d <= JOIN_EPSILON_NM || d > r1 + r2 + MATCH_EPSILON_NM || d < (r1 - r2).abs() - MATCH_EPSILON_NM {
        return Vec::new();
    }
    let x = (r1 * r1 - r2 * r2 + d * d) / (2.0 * d);
    let h_sq = (r1 * r1 - x * x).max(0.0);
    let h = h_sq.sqrt();
    let mid = c1.plus(delta.times(x / d));
    let perp = delta.right().times(h / d);
    if h <= JOIN_EPSILON_NM { vec![mid] } else { vec![mid.plus(perp), mid.minus(perp)] }
}

/// Connect offset legs with a radius-preserving outside fillet or an analytically trimmed
/// inside corner (supporting line-line, line-arc, arc-line and arc-arc joints).
fn join(previous: Leg, next: Leg, a: &mut Curve, b: &mut Curve, offset: f64) -> Result<Option<Curve>, CommandError> {
    let u = previous.tangent(true);
    let v = next.tangent(false);
    let (turn, alignment) = (u.cross(v), u.dot(v));
    if turn.abs() < 1e-9 {
        return if alignment > 0.0 { Ok(None) } else { Err(invalid("a fence cannot follow a reversing route")) };
    }
    if turn * offset < 0.0 {
        let center = XY::from_point(previous.ends().1);
        let angle = a.at(1.0).minus(center).angle();
        let raw = b.at(0.0).minus(center).angle() - angle;
        let sweep = if turn > 0.0 { raw.rem_euclid(TAU) } else { -(-raw).rem_euclid(TAU) };
        if sweep.abs() > PI + 1e-6 {
            return Err(invalid("fence corner is ambiguous"));
        }
        return Ok(Some(Curve::Arc { center, radius: offset.abs(), angle, sweep }));
    }
    match (*a, *b) {
        (Curve::Line { a: start, b: end }, Curve::Line { a: next_start, b: next_end }) => {
            let moved = next_start.minus(end);
            let point = end.plus(u.times(moved.cross(v) / turn));
            if point.minus(start).dot(u) <= JOIN_EPSILON_NM || next_end.minus(point).dot(v) <= JOIN_EPSILON_NM {
                return Err(invalid("inner fence corner is too tight for the offset"));
            }
            *a = Curve::Line { a: start, b: point };
            *b = Curve::Line { a: point, b: next_end };
            Ok(None)
        }
        (Curve::Line { a: start, b: end }, Curve::Arc { center, radius, angle, sweep }) => {
            let line_len = end.minus(start).norm();
            let arc_len = radius * sweep.abs();
            let best = line_circle_intersections(start, end, center, radius)
                .into_iter()
                .filter_map(|(t, point)| {
                    let s = arc_interior_fraction(center, radius, angle, sweep, point)?;
                    let trimmed = (1.0 - t) * line_len + s * arc_len;
                    Some((trimmed, point, s))
                })
                .min_by(|x, y| x.0.total_cmp(&y.0));
            let Some((_, point, s)) = best else {
                return Err(invalid("inner fence corner is too tight for the offset"));
            };
            let new_a = Curve::Line { a: start, b: point };
            let new_b = Curve::Arc { center, radius, angle: angle + s * sweep, sweep: sweep * (1.0 - s) };
            if new_a.len() <= JOIN_EPSILON_NM || new_b.len() <= JOIN_EPSILON_NM || new_a.at(1.0).minus(new_b.at(0.0)).norm() > MATCH_EPSILON_NM {
                return Err(invalid("inner fence corner is too tight for the offset"));
            }
            *a = new_a;
            *b = new_b;
            Ok(None)
        }
        (Curve::Arc { center, radius, angle, sweep }, Curve::Line { a: next_start, b: next_end }) => {
            let arc_len = radius * sweep.abs();
            let line_len = next_end.minus(next_start).norm();
            let best = line_circle_intersections(next_start, next_end, center, radius)
                .into_iter()
                .filter_map(|(t, point)| {
                    let s = arc_interior_fraction(center, radius, angle, sweep, point)?;
                    let trimmed = (1.0 - s) * arc_len + t * line_len;
                    Some((trimmed, point, s))
                })
                .min_by(|x, y| x.0.total_cmp(&y.0));
            let Some((_, point, s)) = best else {
                return Err(invalid("inner fence corner is too tight for the offset"));
            };
            let new_a = Curve::Arc { center, radius, angle, sweep: sweep * s };
            let new_b = Curve::Line { a: point, b: next_end };
            if new_a.len() <= JOIN_EPSILON_NM || new_b.len() <= JOIN_EPSILON_NM || new_a.at(1.0).minus(new_b.at(0.0)).norm() > MATCH_EPSILON_NM {
                return Err(invalid("inner fence corner is too tight for the offset"));
            }
            *a = new_a;
            *b = new_b;
            Ok(None)
        }
        (Curve::Arc { center: c1, radius: r1, angle: a1, sweep: sw1 }, Curve::Arc { center: c2, radius: r2, angle: a2, sweep: sw2 }) => {
            let len1 = r1 * sw1.abs();
            let len2 = r2 * sw2.abs();
            let best = circle_circle_intersections(c1, r1, c2, r2)
                .into_iter()
                .filter_map(|point| {
                    let s1 = arc_interior_fraction(c1, r1, a1, sw1, point)?;
                    let s2 = arc_interior_fraction(c2, r2, a2, sw2, point)?;
                    let trimmed = (1.0 - s1) * len1 + s2 * len2;
                    Some((trimmed, s1, s2))
                })
                .min_by(|x, y| x.0.total_cmp(&y.0));
            let Some((_, s1, s2)) = best else {
                return Err(invalid("inner fence corner is too tight for the offset"));
            };
            let new_a = Curve::Arc { center: c1, radius: r1, angle: a1, sweep: sw1 * s1 };
            let new_b = Curve::Arc { center: c2, radius: r2, angle: a2 + s2 * sw2, sweep: sw2 * (1.0 - s2) };
            if new_a.len() <= JOIN_EPSILON_NM || new_b.len() <= JOIN_EPSILON_NM || new_a.at(1.0).minus(new_b.at(0.0)).norm() > MATCH_EPSILON_NM {
                return Err(invalid("inner fence corner is too tight for the offset"));
            }
            *a = new_a;
            *b = new_b;
            Ok(None)
        }
    }
}

/// Sample one row beginning at its offset start. Carry the pitch across joints and arcs.
/// The cap is checked before allocation, even on a vanishingly small pitch.
pub(super) fn row(legs: &[Leg], offset: f64, pitch: i64, cap: usize) -> Result<Vec<Point>, CommandError> {
    if legs.is_empty() {
        return Err(invalid("fence path cannot be empty"));
    }
    if pitch <= 0 {
        return Err(invalid("pitch_nm must be positive"));
    }
    if !offset.is_finite() || offset == 0.0 {
        return Err(invalid("offset_nm must be nonzero"));
    }
    let mut curves = legs.iter().map(|leg| leg.offset(offset)).collect::<Result<Vec<_>, _>>()?;
    let mut joined = Vec::with_capacity(curves.len().saturating_mul(2));
    for (i, pair) in legs.windows(2).enumerate() {
        if pair[0].ends().1 != pair[1].ends().0 {
            return Err(invalid("fence path must be an ordered chain with touching endpoints"));
        }
        let (past, future) = curves.split_at_mut(i + 1);
        let extra = join(pair[0], pair[1], &mut past[i], &mut future[0], offset)?;
        joined.push(past[i]);
        joined.extend(extra);
    }
    joined.extend(curves.last().copied());
    let mut sites = Vec::new();
    let mut station = 0.0;
    let mut start = 0.0;
    for curve in joined {
        let len = curve.len();
        if len <= JOIN_EPSILON_NM {
            continue;
        }
        let end = start + len;
        while station <= end + JOIN_EPSILON_NM {
            if sites.len() >= cap {
                return Err(CommandError::CapExceeded("too many via fence sites; increase the pitch or shorten the path".into()));
            }
            let at = curve.at(((station - start) / len).clamp(0.0, 1.0)).rounded_in_range()?;
            sites.push(at);
            station += pitch as f64;
        }
        start = end;
    }
    Ok(sites)
}

#[cfg(test)]
mod tests;
