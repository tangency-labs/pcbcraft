//! Closest material distance for regions bounded by lines and circular arcs.

mod offset;
use super::{Region2, Regions, Vec2, fractional_point_mm, guard, invalid, nm};
use crate::{ErrorCode, GeometryError, Result};
use pcbcraft_units::NM_PER_MM;
use solidcore_record::Seg2;
use std::f64::consts::TAU;

const MAX_PAIR_COMPARISONS: usize = 4_194_304;

impl Regions {
    /// The distance-query boundary edges of this derived value, converted once and shared by
    /// clones, so repeated queries against one region set pay conversion only once.
    fn boundary_edges(&self) -> Result<&[BoundaryEdge]> {
        match self.gap_edges.get_or_init(|| build_edges(self)) {
            Ok(edges) => Ok(edges),
            Err(error) => Err(error.clone()),
        }
    }

    /// How many boundary edges a distance query against this region set compares over,
    /// including the closing joins the query adds between unequal adjacent endpoints.
    pub fn boundary_edge_count(&self) -> Result<usize> {
        Ok(self.boundary_edges()?.len())
    }

    /// Return the shortest separation of two closed material sets in nanometres.
    /// Contact and overlap return zero, and either empty set returns `None`.
    /// Every outer and hole boundary participates. Supports lines and circular arcs,
    /// with zero rounded only within floating-point error at the coordinate scale.
    ///
    /// Exceeding the boundary pair-comparison budget returns
    /// [`ErrorCode::OperationFailed`] with [`GeometryError::is_size_limit`] set to `true`,
    /// distinguishing a bounded refusal from an ordinary geometry error.
    pub fn material_gap_nm(&self, other: &Self) -> Result<Option<f64>> {
        if self.is_empty() || other.is_empty() {
            return Ok(None);
        }
        guard("planar material gap", || {
            let a = self.boundary_edges()?;
            let b = other.boundary_edges()?;
            if a.len().saturating_mul(b.len()) > MAX_PAIR_COMPARISONS {
                return Err(GeometryError::size_limit(ErrorCode::OperationFailed, "planar material gap exceeds its boundary comparison budget"));
            }
            let tolerance = roundoff(a, b);
            let mut gap = f64::INFINITY;
            for &left in a {
                for &right in b {
                    gap = gap.min(edge_gap(left, right, tolerance));
                    if gap <= tolerance {
                        return Ok(Some(0.0));
                    }
                }
            }
            if any_outer_start_inside(self, other)? || any_outer_start_inside(other, self)? {
                return Ok(Some(0.0));
            }
            Ok(Some(gap * NM_PER_MM as f64))
        })
    }

    /// Return the closest pair of boundary points of two separated material sets, on `self`
    /// and then on `other`, in unrounded board nanometres. Their distance is the one
    /// [`Self::material_gap_nm`] reports. Material that touches or overlaps, or an empty set,
    /// has no such pair and returns `None`. Of several equally close pairs the first in
    /// boundary order is returned. Refused on the same terms as the gap query.
    pub fn nearest_boundary_points_nm(&self, other: &Self) -> Result<Option<[[f64; 2]; 2]>> {
        if !self.material_gap_nm(other)?.is_some_and(|gap| gap > 0.0) {
            return Ok(None);
        }
        guard("planar nearest boundary points", || {
            let mut best: Option<(f64, [Vec2; 2])> = None;
            for &left in self.boundary_edges()? {
                for &right in other.boundary_edges()? {
                    for pair in nearest_candidates(left, right) {
                        let gap = norm(pair[1] - pair[0]);
                        if best.is_none_or(|(known, _)| gap < known) {
                            best = Some((gap, pair));
                        }
                    }
                }
            }
            Ok(best.map(|(_, pair)| pair.map(nm)))
        })
    }

    /// Whole-nanometre inward offsets to probe for a split, in increasing order. At a
    /// closing throat an inscribed disk touches opposing boundary features. Their common
    /// normal joins two vertices, a vertex and its projection, or two edge interiors.
    /// These are candidates, not proof of a split: another path can keep the face joined.
    /// Refuse unsupported curves or excessive pair, disk or output counts rather than
    /// returning a partial set. The caller supplies the largest radius and probe budget.
    pub fn erosion_contact_radii_nm(&self, maximum: i64, budget: usize) -> Result<Vec<i64>> {
        let edges = self.boundary_edges()?;
        let limit = || GeometryError::size_limit(ErrorCode::OperationFailed, "erosion contacts exceed the comparison or probe budget");
        if edges.len().saturating_mul(edges.len()) > MAX_PAIR_COMPARISONS {
            return Err(limit());
        }
        guard("planar erosion contacts", || {
            let mut radii = std::collections::BTreeSet::new();
            let mut remaining = MAX_PAIR_COMPARISONS;
            let tolerance = roundoff(edges, edges);
            for (index, &left) in edges.iter().enumerate() {
                for &right in &edges[index + 1..] {
                    let [a, b] = left.endpoints();
                    let [c, d] = right.endpoints();
                    // Keep vertex pairs even when an arc's other endpoint is closer.
                    let pairs = nearest_candidates(left, right).into_iter().chain([[a, c], [a, d], [b, c], [b, d]]);
                    for [p, q] in pairs {
                        let radius = norm(q - p) * 0.5;
                        let probe = ((radius - tolerance) * NM_PER_MM as f64).ceil() as i64;
                        if probe <= 0 || probe > maximum || radii.contains(&probe) {
                            continue;
                        }
                        remaining = remaining.checked_sub(edges.len()).ok_or_else(limit)?;
                        let center = (p + q) * 0.5;
                        if edges.iter().any(|edge| edge.point_gap(center) + tolerance < radius) || !strictly_contains(self, center) {
                            continue;
                        }
                        radii.insert(probe);
                        if radii.len() > budget {
                            return Err(limit());
                        }
                    }
                }
            }
            Ok(radii.into_iter().collect())
        })
    }

    /// Return the distance to the nearest boundary in nanometres. The sign is
    /// negative inside material, positive outside, and zero at the boundary.
    /// Empty material has no boundary and returns `None`.
    pub fn signed_point_margin_nm(&self, point_nm: [f64; 2]) -> Result<Option<f64>> {
        let point = fractional_point_mm(point_nm)?;
        if self.is_empty() {
            return Ok(None);
        }
        guard("planar signed point margin", || {
            let edges = self.boundary_edges()?;
            let gap = edges.iter().map(|edge| edge.point_gap(point)).fold(f64::INFINITY, f64::min);
            if gap <= roundoff(edges, &[BoundaryEdge::Line(point, point)]) {
                return Ok(Some(0.0));
            }
            let sign = if strictly_contains(self, point) { -1.0 } else { 1.0 };
            Ok(Some(sign * gap * NM_PER_MM as f64))
        })
    }

    /// Return the closed segment's closest separation from material in nanometres.
    /// Contact and overlap return zero, and empty material returns `None`.
    pub fn segment_gap_nm(&self, a_nm: [f64; 2], b_nm: [f64; 2]) -> Result<Option<f64>> {
        let a = fractional_point_mm(a_nm)?;
        let b = fractional_point_mm(b_nm)?;
        if self.is_empty() {
            return Ok(None);
        }
        guard("planar material segment gap", || {
            let edges = self.boundary_edges()?;
            let line = BoundaryEdge::Line(a, b);
            let tolerance = roundoff(edges, &[line]);
            let gap = edges.iter().map(|&edge| edge_gap(line, edge, tolerance)).fold(f64::INFINITY, f64::min);
            // A closed segment with no boundary crossing is either entirely inside or outside.
            Ok(Some(if gap <= tolerance || strictly_contains(self, a) { 0.0 } else { gap * NM_PER_MM as f64 }))
        })
    }

    /// Distance to the last boundary contact along a ray, including tangencies and
    /// collinear edges. A miss or a zero direction has no contact.
    pub fn last_ray_contact_nm(&self, origin_nm: [f64; 2], direction: [i64; 2]) -> Result<Option<f64>> {
        let origin = fractional_point_mm(origin_nm)?;
        let delta = fractional_point_mm(direction.map(|v| v as f64))?;
        if direction == [0, 0] || self.is_empty() {
            return Ok(None);
        }
        guard("planar ray contact", || {
            let unit = delta / norm(delta);
            let mut cuts = Vec::new();
            let edges = self.boundary_edges()?;
            let tolerance = roundoff(edges, &[BoundaryEdge::Line(origin, origin)]);
            line_contacts(edges, origin, unit, tolerance, &mut cuts);
            Ok(cuts.into_iter().filter(|&t| t >= 0.0).max_by(f64::total_cmp).map(|t| t * NM_PER_MM as f64))
        })
    }

    /// Whether the open segment meets the strict interior of this material.
    /// A zero-length segment has no interior.
    pub fn segment_penetrates(&self, a_nm: [f64; 2], b_nm: [f64; 2]) -> Result<bool> {
        let a = fractional_point_mm(a_nm)?;
        let b = fractional_point_mm(b_nm)?;
        if a == b || self.is_empty() {
            return Ok(false);
        }
        guard("planar material segment penetration", || {
            let edges = self.boundary_edges()?;
            let delta = b - a;
            let length = norm(delta);
            let unit = delta / length;
            let mut cuts = vec![0.0, length];
            line_contacts(edges, a, unit, 0.0, &mut cuts);
            cuts.retain(|t| (0.0..=length).contains(t));
            cuts.sort_unstable_by(f64::total_cmp);
            Ok(cuts.windows(2).any(|pair| {
                let midpoint = pair[0].midpoint(pair[1]);
                pair[0] < midpoint && midpoint < pair[1] && strictly_contains(self, a + unit * midpoint)
            }))
        })
    }

    /// Return the closed circular arc's closest separation from material in nanometres.
    /// Contact and overlap return zero, and empty material returns `None`.
    pub fn arc_gap_nm(&self, center_nm: [f64; 2], radius_nm: f64, start: f64, sweep: f64) -> Result<Option<f64>> {
        let center = fractional_point_mm(center_nm)?;
        if !radius_nm.is_finite() || radius_nm <= 0.0 || !start.is_finite() || !sweep.is_finite() || sweep == 0.0 {
            return Err(invalid("arc gap needs a finite positive radius and nonzero sweep"));
        }
        if self.is_empty() {
            return Ok(None);
        }
        guard("planar material arc gap", || {
            let edges = self.boundary_edges()?;
            let arc = Arc { center, radius: radius_nm / NM_PER_MM as f64, start, sweep };
            let query = BoundaryEdge::Arc(arc);
            let tolerance = roundoff(edges, &[query]);
            let gap = edges.iter().map(|&edge| edge_gap(query, edge, tolerance)).fold(f64::INFINITY, f64::min);
            Ok(Some(if gap <= tolerance || strictly_contains(self, arc.at(arc.start)) { 0.0 } else { gap * NM_PER_MM as f64 }))
        })
    }

    /// Whether the open circular arc meets the strict interior of this material.
    pub fn arc_penetrates(&self, center_nm: [f64; 2], radius_nm: f64, start: f64, sweep: f64) -> Result<bool> {
        let center = fractional_point_mm(center_nm)?;
        if !radius_nm.is_finite() || radius_nm <= 0.0 || !start.is_finite() || !sweep.is_finite() {
            return Err(invalid("arc penetration needs a finite positive radius and angle"));
        }
        if sweep == 0.0 || self.is_empty() {
            return Ok(false);
        }
        guard("planar material arc penetration", || {
            let edges = self.boundary_edges()?;
            let arc = Arc { center, radius: radius_nm / NM_PER_MM as f64, start, sweep };
            let span = sweep.abs();
            let sign = sweep.signum();
            let mut cuts = vec![0.0, span];
            let mut push_radial = |radial: Vec2| {
                let angle = radial.y.atan2(radial.x);
                let delta = ((angle - start) * sign).rem_euclid(TAU);
                if delta > 0.0 && delta < span {
                    cuts.push(delta);
                }
            };
            for &edge in edges {
                match edge {
                    BoundaryEdge::Line(a, b) => {
                        let along = b - a;
                        let length = norm(along);
                        if length == 0.0 {
                            continue;
                        }
                        let unit = along / length;
                        let offset = arc.center - a;
                        for t in line_arc_contacts(unit, dot(offset, unit), cross(unit, offset), arc, 0.0).into_iter().flatten() {
                            if (0.0..=length).contains(&t) {
                                push_radial(a + unit * t - arc.center);
                            }
                        }
                    }
                    BoundaryEdge::Arc(other) => {
                        let offset = other.center - arc.center;
                        let center_gap = norm(offset);
                        if center_gap == 0.0 {
                            for endpoint in [other.at(other.start), other.at(other.start + other.sweep)] {
                                let radial = endpoint - arc.center;
                                if arc.accepts(radial) {
                                    push_radial(radial);
                                }
                            }
                            continue;
                        }
                        let sum = arc.radius + other.radius;
                        let difference = (arc.radius - other.radius).abs();
                        if (difference..=sum).contains(&center_gap) {
                            let unit = offset / center_gap;
                            let along = (center_gap + (arc.radius - other.radius) * sum / center_gap) * 0.5;
                            let height = ((arc.radius - along.abs()).max(0.0) * (arc.radius + along.abs())).sqrt();
                            for side in [-1.0, 1.0] {
                                let from_a = unit * along + perpendicular(unit) * (height * side);
                                if arc.accepts(from_a) && other.accepts(from_a - offset) {
                                    push_radial(from_a);
                                }
                            }
                        }
                    }
                }
            }
            cuts.sort_unstable_by(f64::total_cmp);
            Ok(cuts.windows(2).any(|pair| {
                if pair[1] - pair[0] <= 1e-12 {
                    return false;
                }
                let angle = start + sign * pair[0].midpoint(pair[1]);
                strictly_contains(self, arc.at(angle))
            }))
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Arc {
    center: Vec2,
    radius: f64,
    start: f64,
    sweep: f64,
}

impl Arc {
    fn accepts(self, radial: Vec2) -> bool {
        let angle = radial.y.atan2(radial.x);
        let delta = ((angle - self.start) * self.sweep.signum()).rem_euclid(TAU);
        let rounding = 32.0 * f64::EPSILON;
        delta <= self.sweep.abs() + rounding || TAU - delta <= rounding
    }

    fn at(self, angle: f64) -> Vec2 {
        self.center + Vec2::new(angle.cos(), angle.sin()) * self.radius
    }
}

#[derive(Clone, Copy)]
pub(super) enum BoundaryEdge {
    Line(Vec2, Vec2),
    Arc(Arc),
}

impl BoundaryEdge {
    fn endpoints(self) -> [Vec2; 2] {
        match self {
            Self::Line(a, b) => [a, b],
            Self::Arc(arc) => [arc.at(arc.start), arc.at(arc.start + arc.sweep)],
        }
    }

    fn point_gap(self, point: Vec2) -> f64 {
        let [a, b] = self.endpoints();
        match self {
            Self::Line(_, _) => {
                let along = b - a;
                let length = norm(along);
                let offset = point - a;
                if length == 0.0 {
                    return norm(offset);
                }
                let unit = along / length;
                let t = dot(offset, unit);
                if (0.0..=length).contains(&t) { cross(unit, offset).abs() } else { norm(offset).min(norm(point - b)) }
            }
            Self::Arc(arc) => {
                let radial = point - arc.center;
                if arc.accepts(radial) { (norm(radial) - arc.radius).abs() } else { norm(point - a).min(norm(point - b)) }
            }
        }
    }

    /// The point of this closed edge nearest to `point`. A point at an arc's centre is equally
    /// far from all of it and takes the arc's start.
    fn nearest(self, point: Vec2) -> Vec2 {
        let [a, b] = self.endpoints();
        match self {
            Self::Line(_, _) => {
                let along = b - a;
                let length_sq = dot(along, along);
                if length_sq == 0.0 { a } else { a + along * (dot(point - a, along) / length_sq).clamp(0.0, 1.0) }
            }
            Self::Arc(arc) => {
                let radial = point - arc.center;
                let distance = norm(radial);
                if distance > 0.0 && arc.accepts(radial) {
                    arc.center + radial * (arc.radius / distance)
                } else if norm(point - a) <= norm(point - b) {
                    a
                } else {
                    b
                }
            }
        }
    }

    /// The point whose projection gives this edge's interior candidate: an arc's centre, or a
    /// line's start, which only repeats an endpoint candidate.
    fn pivot(self) -> Vec2 {
        match self {
            Self::Line(a, _) => a,
            Self::Arc(arc) => arc.center,
        }
    }
}

/// Pairs of points on two edges that include their closest pair when the edges do not meet.
/// That pair has an endpoint of one edge, or lies on the normal from a line to an arc's
/// centre, or lies on the line through two arc centres. Every pair returned is on both edges,
/// so the shortest one is never shorter than the true distance.
fn nearest_candidates(left: BoundaryEdge, right: BoundaryEdge) -> [[Vec2; 2]; 6] {
    let from_left = |point: Vec2| [point, right.nearest(point)];
    let from_right = |point: Vec2| [left.nearest(point), point];
    let ([a, b], [c, d]) = (left.endpoints(), right.endpoints());
    [from_left(a), from_left(b), from_right(c), from_right(d), from_left(left.nearest(right.pivot())), from_right(right.nearest(left.pivot()))]
}

/// Convert one derived region set's loops to distance-query boundary edges. Callers go
/// through [`Regions::boundary_edges`], which builds this once per value and shares it
/// across clones; every gap, margin and penetration query then reuses the same edges.
fn build_edges(regions: &Regions) -> Result<Vec<BoundaryEdge>> {
    let mut edges = Vec::new();
    for lp in regions.regions.iter().flat_map(Region2::loops) {
        let begin = edges.len();
        for &segment in &lp.segs {
            edges.push(match segment {
                Seg2::Line { a, b } => BoundaryEdge::Line(a, b),
                Seg2::Arc { center, radius, start, sweep } => BoundaryEdge::Arc(Arc { center, radius, start, sweep }),
                _ => return Err(invalid("planar material gap only supports line and circular-arc boundaries")),
            });
        }
        // The kernel closes a profile with straight joins between unequal adjacent endpoints.
        let end = edges.len();
        for index in begin..end {
            let next = if index + 1 == end { begin } else { index + 1 };
            let a = edges[index].endpoints()[1];
            let b = edges[next].endpoints()[0];
            if a != b {
                edges.push(BoundaryEdge::Line(a, b));
            }
        }
    }
    Ok(edges)
}

fn any_outer_start_inside(source: &Regions, destination: &Regions) -> Result<bool> {
    for region in &source.regions {
        let segment = region.outer.segs.first().ok_or_else(|| invalid("planar gap requires a nonempty region boundary"))?;
        if strictly_contains(destination, solidcore_convert::record_vec2(solidcore_convert::seg2(segment).start())) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn strictly_contains(regions: &Regions, point: Vec2) -> bool {
    let point = solidcore_convert::vec2(point);
    regions.regions.iter().any(|region| {
        solidcore_convert::loop2(&region.outer).holds(point) == Some(true)
            && region.holes.iter().all(|hole| solidcore_convert::loop2(hole).holds(point) == Some(false))
    })
}

fn norm(a: Vec2) -> f64 {
    a.x.hypot(a.y)
}

fn dot(a: Vec2, b: Vec2) -> f64 {
    a.x * b.x + a.y * b.y
}

fn cross(a: Vec2, b: Vec2) -> f64 {
    a.x * b.y - a.y * b.x
}

fn perpendicular(a: Vec2) -> Vec2 {
    Vec2::new(-a.y, a.x)
}

fn roundoff(a: &[BoundaryEdge], b: &[BoundaryEdge]) -> f64 {
    let scale = a.iter().chain(b).fold(1.0_f64, |scale, edge| match *edge {
        BoundaryEdge::Line(a, b) => scale.max(a.x.abs()).max(a.y.abs()).max(b.x.abs()).max(b.y.abs()),
        BoundaryEdge::Arc(arc) => scale.max(arc.center.x.abs()).max(arc.center.y.abs()).max(arc.radius),
    });
    32.0 * f64::EPSILON * scale
}

fn edge_gap(left: BoundaryEdge, right: BoundaryEdge, tolerance: f64) -> f64 {
    let [a, b] = left.endpoints();
    let [c, d] = right.endpoints();
    let endpoint_gap = right.point_gap(a).min(right.point_gap(b)).min(left.point_gap(c)).min(left.point_gap(d));
    match (left, right) {
        (BoundaryEdge::Line(..), BoundaryEdge::Line(..)) => {
            if line_intersection_distance(a, b - a, c, d).is_some_and(|t| (0.0..=1.0).contains(&t)) {
                0.0
            } else {
                endpoint_gap
            }
        }
        (BoundaryEdge::Line(a, b), BoundaryEdge::Arc(arc)) | (BoundaryEdge::Arc(arc), BoundaryEdge::Line(a, b)) => {
            line_arc_gap(a, b, arc, tolerance).min(endpoint_gap)
        }
        (BoundaryEdge::Arc(a), BoundaryEdge::Arc(b)) => arc_arc_gap(a, b, tolerance).min(endpoint_gap),
    }
}

/// Append signed distances along a supporting line to each boundary intersection.
/// Only ray queries allow rounding near tangencies; penetration needs distinct cuts.
fn line_contacts(edges: &[BoundaryEdge], a: Vec2, unit: Vec2, tangent_tolerance: f64, cuts: &mut Vec<f64>) {
    for &edge in edges {
        match edge {
            BoundaryEdge::Line(c, d) => {
                if let Some(t) = line_intersection_distance(a, unit, c, d) {
                    cuts.push(t);
                } else if tangent_tolerance == 0.0 && cross(unit, c - a) == 0.0 && cross(unit, d - a) == 0.0 {
                    cuts.extend([dot(unit, c - a), dot(unit, d - a)]);
                }
                // Translation can put a shared vertex just outside both incident
                // segments' intersection parameters. Test each endpoint in distance units.
                if tangent_tolerance > 0.0 {
                    for offset in [c - a, d - a] {
                        if cross(unit, offset).abs() <= tangent_tolerance {
                            cuts.push(dot(unit, offset));
                        }
                    }
                }
            }
            BoundaryEdge::Arc(arc) => {
                let offset = arc.center - a;
                let mut side = cross(unit, offset);
                // Snap both signs of cancellation error before the chord's square root
                // can turn a translated tangent into a miss or two separate contacts.
                if (side.abs() - arc.radius).abs() <= tangent_tolerance {
                    side = arc.radius.copysign(side);
                }
                cuts.extend(line_arc_contacts(unit, dot(offset, unit), side, arc, 0.0).into_iter().flatten());
            }
        }
    }
}

/// Intersection parameter along the first supporting line, clipped to the second segment.
fn line_intersection_distance(a: Vec2, direction: Vec2, c: Vec2, d: Vec2) -> Option<f64> {
    let v = d - c;
    let determinant = cross(direction, v);
    let offset = c - a;
    (determinant != 0.0 && (0.0..=1.0).contains(&(cross(offset, direction) / determinant))).then(|| cross(offset, v) / determinant)
}

fn line_arc_contacts(unit: Vec2, foot: f64, side: f64, arc: Arc, tolerance: f64) -> [Option<f64>; 2] {
    let h = side.abs();
    if h > arc.radius + tolerance {
        return [None; 2];
    }
    let half_chord = ((arc.radius - h).max(0.0) * (arc.radius + h)).sqrt();
    [-half_chord, half_chord].map(|t| arc.accepts(unit * t - perpendicular(unit) * side).then_some(foot + t))
}

/// Endpoints are considered by the caller. The remaining candidates are circle
/// intersections and normals to the supporting line whose feet lie on the segment.
fn line_arc_gap(a: Vec2, b: Vec2, arc: Arc, tolerance: f64) -> f64 {
    let along = b - a;
    let length = norm(along);
    if length == 0.0 {
        return f64::INFINITY;
    }
    let unit = along / length;
    let center_offset = arc.center - a;
    let foot = dot(center_offset, unit);
    let side = cross(unit, center_offset);
    let h = side.abs();
    let normal = perpendicular(unit);
    let mut gap = f64::INFINITY;
    if line_arc_contacts(unit, foot, side, arc, tolerance).into_iter().flatten().any(|t| (0.0..=length).contains(&t)) {
        gap = (h - arc.radius).max(0.0);
    }
    if (0.0..=length).contains(&foot) {
        for sign in [-1.0, 1.0] {
            if arc.accepts(normal * sign) {
                gap = gap.min((side + arc.radius * sign).abs());
            }
        }
    }
    gap
}

/// Nonconcentric interior extrema are circle intersections or lie on the
/// center axis. Endpoint projections also cover overlapping concentric sweeps.
fn arc_arc_gap(a: Arc, b: Arc, tolerance: f64) -> f64 {
    let offset = b.center - a.center;
    let center_gap = norm(offset);
    if center_gap == 0.0 {
        return f64::INFINITY;
    }
    let unit = offset / center_gap;
    let mut gap = f64::INFINITY;
    let sum = a.radius + b.radius;
    let difference = (a.radius - b.radius).abs();
    if (difference - tolerance..=sum + tolerance).contains(&center_gap) {
        let along = (center_gap + (a.radius - b.radius) * sum / center_gap) * 0.5;
        let height = ((a.radius - along.abs()).max(0.0) * (a.radius + along.abs())).sqrt();
        for sign in [-1.0, 1.0] {
            let from_a = unit * along + perpendicular(unit) * (height * sign);
            if a.accepts(from_a) && b.accepts(from_a - offset) {
                gap = (difference - center_gap).max(center_gap - sum).max(0.0);
            }
        }
    }
    for sign_a in [-1.0, 1.0] {
        for sign_b in [-1.0, 1.0] {
            if a.accepts(unit * sign_a) && b.accepts(unit * sign_b) {
                gap = gap.min((center_gap + sign_b * b.radius - sign_a * a.radius).abs());
            }
        }
    }
    gap
}

#[cfg(test)]
mod tests;
