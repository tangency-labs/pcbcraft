//! Distances to the represented line and circular-arc boundaries of planar material.

use pcbcraft_units::NM_PER_MM;
use solidcore_record::{Seg2, Vec2};
use std::f64::consts::{PI, TAU};

use super::{Regions, invalid, point_mm};
use crate::Result;

/// Return distance and the corresponding longitudinal coordinate on a horizontal segment.
fn to_axis(point: Vec2, length: f64) -> (f64, f64) {
    let x = point.x.clamp(0., length);
    ((point.x - x).hypot(point.y), x)
}

/// Prefer smaller distances, breaking exact ties toward the start of the query.
fn nearer(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    if a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)).is_le() { a } else { b }
}

/// Return the closest point of a finite line to a point; a collapsed line is a point.
fn on_line(point: Vec2, a: Vec2, b: Vec2) -> Vec2 {
    let ab = b - a;
    let ap = point - a;
    let square = ab.x * ab.x + ab.y * ab.y;
    if square == 0. { a } else { a + ab * ((ab.x * ap.x + ab.y * ap.y) / square).clamp(0., 1.) }
}

/// Check a crossing and the four endpoint projections in axis-aligned coordinates.
fn line_distance(a: Vec2, b: Vec2, length: f64) -> (f64, f64) {
    if (a.y < 0. && b.y > 0.) || (b.y < 0. && a.y > 0.) {
        let x = a.x + (b.x - a.x) * (-a.y / (b.y - a.y));
        if (0. ..=length).contains(&x) {
            return (0., x);
        }
    }
    let p = on_line(Vec2::new(0., 0.), a, b);
    let q = on_line(Vec2::new(length, 0.), a, b);
    [to_axis(a, length), to_axis(b, length), (p.x.hypot(p.y), 0.), ((q.x - length).hypot(q.y), length)].into_iter().fold((f64::INFINITY, 0.), nearer)
}

/// Arc minima occur at its ends, a perpendicular extremum or crossing of the
/// query line, or an arc point in the radial direction of a query endpoint.
fn arc_distance(center: Vec2, radius: f64, start: f64, sweep: f64, length: f64) -> (f64, f64) {
    let at = |angle: f64| center + Vec2::new(angle.cos() * radius, angle.sin() * radius);
    let mut best = nearer(to_axis(at(start), length), to_axis(at(start + sweep), length));
    let mut consider = |angle: f64| {
        let delta = ((angle - start) * sweep.signum()).rem_euclid(TAU);
        if delta <= sweep.abs() + 1e-12 || delta >= TAU - 1e-12 {
            best = nearer(best, to_axis(at(angle), length));
        }
    };
    consider(PI / 2.);
    consider(-PI / 2.);
    consider((-center.y).atan2(-center.x));
    consider((-center.y).atan2(length - center.x));
    if center.y.abs() <= radius {
        let angle = (-center.y / radius).asin();
        consider(angle);
        consider(PI - angle);
    }
    best
}

impl Regions {
    /// Return the minimum boundary distance and its witness offset along a
    /// nonzero straight segment, both in nm. Outer and hole contours count;
    /// an empty region set has no boundary. Reject unsupported curves or work
    /// above `max_edges` rather than return a partial result.
    pub fn boundary_distance_to_segment_nm(&self, start: [i64; 2], end: [i64; 2], max_edges: usize) -> Result<Option<(f64, f64)>> {
        let origin = point_mm(start)?;
        let delta = point_mm(end)? - origin;
        let length = delta.x.hypot(delta.y);
        if length == 0. {
            return Err(invalid("a boundary distance query needs distinct endpoints"));
        }
        let angle = delta.y.atan2(delta.x);
        let (sin, cos) = angle.sin_cos();
        let local = |p: Vec2| {
            let p = p - origin;
            Vec2::new(cos * p.x + sin * p.y, cos * p.y - sin * p.x)
        };
        let mut best = (f64::INFINITY, 0.);
        let edges = self.regions.iter().flat_map(|face| face.loops()).flat_map(|lp| &lp.segs);
        for (index, edge) in edges.enumerate() {
            if index >= max_edges {
                return Err(invalid("boundary distance exceeds the supported edge scan limit"));
            }
            let next = match *edge {
                Seg2::Line { a, b } => line_distance(local(a), local(b), length),
                Seg2::Arc { center, radius, start, sweep } => arc_distance(local(center), radius, start - angle, sweep, length),
                _ => return Err(invalid("boundary distance needs line or circular-arc boundaries")),
            };
            best = nearer(best, next);
        }
        Ok(best.0.is_finite().then_some((best.0 * NM_PER_MM as f64, best.1 * NM_PER_MM as f64)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planar::Operation;

    /// The closest contour can be a circular void, even between track endpoints.
    #[test]
    fn segment_boundary_distance_includes_analytic_hole_and_rejects_partial_scan() {
        let solid = Regions::polygon(&[[-5_000, -5_000], [15_000, -5_000], [15_000, 5_000], [-5_000, 5_000]]).unwrap();
        let void = Regions::circle([4_000, 2_000], 1_000).unwrap();
        let copper = solid.boolean(&void, Operation::Difference).unwrap();
        let (distance, offset) = copper.boundary_distance_to_segment_nm([0, 0], [10_000, 0], 32).unwrap().unwrap();
        assert!((distance - 1_500.).abs() < 0.1);
        assert!((offset - 4_000.).abs() < 0.1);
        let (distance, _) = copper.boundary_distance_to_segment_nm([0, 2_000], [10_000, 2_000], 32).unwrap().unwrap();
        assert!(distance < 0.1);
        assert!(copper.boundary_distance_to_segment_nm([0, 0], [10_000, 0], 1).is_err());
    }
}
