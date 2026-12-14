//! Distances to the represented line and circular-arc boundaries of planar material.

use pcbcraft_units::NM_PER_MM;
use solidcore_record::{Region2, Seg2, Vec2};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

use super::{Regions, guard, invalid, nm, point_mm};
use crate::Result;

/// Closest analytic boundary point to a straight centerline segment, in board nanometres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmentBoundaryWitness {
    pub distance_nm: f64,
    pub offset_nm: f64,
    pub segment_point_nm: [f64; 2],
    pub boundary_point_nm: [f64; 2],
    pub edges_scanned: usize,
}

/// Outcome of a bounded straight-segment-to-boundary distance query.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SegmentBoundaryDistance {
    /// The region set is empty and has no boundary.
    Empty,
    /// Exact closest boundary witness within the requested edge scan bound.
    Measured(SegmentBoundaryWitness),
    /// The region set exceeded `max_edges`; no partial distance is returned.
    ExceededEdgeLimit,
}

#[derive(Clone, Copy)]
struct Candidate {
    distance: f64,
    offset: f64,
    boundary: Vec2,
}

/// Return distance and witness on a horizontal segment `[0, length] x {0}`.
fn to_axis(point: Vec2, length: f64) -> Candidate {
    let offset = point.x.clamp(0., length);
    Candidate { distance: (point.x - offset).hypot(point.y), offset, boundary: point }
}

/// Prefer smaller distances, breaking exact ties deterministically toward the segment start.
fn nearer(a: Candidate, b: Candidate) -> Candidate {
    if a.distance
        .total_cmp(&b.distance)
        .then_with(|| a.offset.total_cmp(&b.offset))
        .then_with(|| a.boundary.x.total_cmp(&b.boundary.x))
        .then_with(|| a.boundary.y.total_cmp(&b.boundary.y))
        .is_le()
    {
        a
    } else {
        b
    }
}

/// Return the closest point of a finite line to a point; a collapsed line is a point.
fn on_line(point: Vec2, a: Vec2, b: Vec2) -> Vec2 {
    let ab = b - a;
    let ap = point - a;
    let square = ab.x * ab.x + ab.y * ab.y;
    if square == 0. { a } else { a + ab * ((ab.x * ap.x + ab.y * ap.y) / square).clamp(0., 1.) }
}

/// Check a crossing and the four endpoint projections in axis-aligned coordinates.
fn line_distance(a: Vec2, b: Vec2, length: f64) -> Candidate {
    if (a.y < 0. && b.y > 0.) || (b.y < 0. && a.y > 0.) {
        let x = a.x + (b.x - a.x) * (-a.y / (b.y - a.y));
        if (0. ..=length).contains(&x) {
            return Candidate { distance: 0., offset: x, boundary: Vec2::new(x, 0.) };
        }
    }
    let p = on_line(Vec2::new(0., 0.), a, b);
    let q = on_line(Vec2::new(length, 0.), a, b);
    [
        to_axis(a, length),
        to_axis(b, length),
        Candidate { distance: p.x.hypot(p.y), offset: 0., boundary: p },
        Candidate { distance: (q.x - length).hypot(q.y), offset: length, boundary: q },
    ]
    .into_iter()
    .fold(Candidate { distance: f64::INFINITY, offset: 0., boundary: Vec2::new(0., 0.) }, nearer)
}

/// Arc minima occur at its ends, a perpendicular extremum or crossing of the
/// query line, or an arc point in the radial direction of a query endpoint.
fn arc_distance(center: Vec2, radius: f64, start: f64, sweep: f64, length: f64) -> Candidate {
    if radius <= 0. {
        return to_axis(center, length);
    }
    let at = |angle: f64| center + Vec2::new(angle.cos() * radius, angle.sin() * radius);
    let mut best = nearer(to_axis(at(start), length), to_axis(at(start + sweep), length));
    let span = sweep.abs();
    let sign = sweep.signum();
    let mut consider = |angle: f64| {
        let delta = ((angle - start) * sign).rem_euclid(TAU);
        if span >= TAU - 32. * f64::EPSILON || delta <= span + 1e-12 || TAU - delta <= 1e-12 {
            best = nearer(best, to_axis(at(angle), length));
        }
    };
    consider(FRAC_PI_2);
    consider(-FRAC_PI_2);
    consider((-center.y).atan2(-center.x));
    consider((-center.y).atan2(length - center.x));
    if center.y.abs() <= radius {
        let angle = (-center.y / radius).clamp(-1., 1.).asin();
        consider(angle);
        consider(PI - angle);
    }
    best
}

/// Return exact start and end points for line and circular-arc boundary segments, and reject
/// unsupported curves with [`crate::ErrorCode::InvalidParams`]. Boundary scanning uses these
/// endpoints to synthesize implicit closing joins between unequal adjacent vertices and
/// propagates that error.
fn segment_endpoints(segment: &Seg2) -> Result<[Vec2; 2]> {
    match *segment {
        Seg2::Line { a, b } => Ok([a, b]),
        Seg2::Arc { center, radius, start, sweep } => Ok([
            center + Vec2::new(start.cos() * radius, start.sin() * radius),
            center + Vec2::new((start + sweep).cos() * radius, (start + sweep).sin() * radius),
        ]),
        _ => Err(invalid("boundary distance needs line or circular-arc boundaries")),
    }
}

impl Regions {
    /// Return the minimum boundary distance and its witness along a nonzero straight
    /// segment, in board nanometres. Every outer and hole contour counts, including
    /// implicit closing joins between unequal adjacent endpoints; an empty region set
    /// returns `Empty`. Reject unsupported curves or report `ExceededEdgeLimit` above
    /// `max_edges` rather than return a partial result.
    pub fn boundary_distance_to_segment_nm(&self, start: [i64; 2], end: [i64; 2], max_edges: usize) -> Result<SegmentBoundaryDistance> {
        let origin = point_mm(start)?;
        let delta = point_mm(end)? - origin;
        let length = delta.x.hypot(delta.y);
        if length == 0. {
            return Err(invalid("a boundary distance query needs distinct endpoints"));
        }
        guard("planar boundary distance", || {
            let angle = delta.y.atan2(delta.x);
            let (sin, cos) = angle.sin_cos();
            let local = |p: Vec2| {
                let p = p - origin;
                Vec2::new(cos * p.x + sin * p.y, cos * p.y - sin * p.x)
            };
            let world = |p: Vec2| origin + Vec2::new(cos * p.x - sin * p.y, sin * p.x + cos * p.y);
            let mut best = Candidate { distance: f64::INFINITY, offset: 0., boundary: Vec2::new(0., 0.) };
            let mut scanned = 0usize;
            let mut check_edge = |edge: &Seg2| -> Result<bool> {
                if scanned >= max_edges {
                    return Ok(false);
                }
                scanned += 1;
                let next = match *edge {
                    Seg2::Line { a, b } => line_distance(local(a), local(b), length),
                    Seg2::Arc { center, radius, start, sweep } => arc_distance(local(center), radius, start - angle, sweep, length),
                    _ => return Err(invalid("boundary distance needs line or circular-arc boundaries")),
                };
                best = nearer(best, next);
                Ok(true)
            };
            for lp in self.regions.iter().flat_map(Region2::loops) {
                let count = lp.segs.len();
                for index in 0..count {
                    let seg = &lp.segs[index];
                    let endpoints = segment_endpoints(seg)?;
                    if !check_edge(seg)? {
                        return Ok(SegmentBoundaryDistance::ExceededEdgeLimit);
                    }
                    let next = if index + 1 == count { 0 } else { index + 1 };
                    let next_start = segment_endpoints(&lp.segs[next])?[0];
                    if endpoints[1] != next_start && !check_edge(&Seg2::Line { a: endpoints[1], b: next_start })? {
                        return Ok(SegmentBoundaryDistance::ExceededEdgeLimit);
                    }
                }
            }
            Ok(if best.distance.is_finite() {
                SegmentBoundaryDistance::Measured(SegmentBoundaryWitness {
                    distance_nm: best.distance * NM_PER_MM as f64,
                    offset_nm: best.offset * NM_PER_MM as f64,
                    segment_point_nm: nm(world(Vec2::new(best.offset, 0.))),
                    boundary_point_nm: nm(world(best.boundary)),
                    edges_scanned: scanned,
                })
            } else {
                SegmentBoundaryDistance::Empty
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorCode;
    use crate::planar::Operation;

    /// The closest contour can be a circular void, even between track endpoints.
    #[test]
    fn segment_boundary_distance_includes_analytic_hole_and_rejects_partial_scan() {
        let solid = Regions::polygon(&[[-5_000, -5_000], [15_000, -5_000], [15_000, 5_000], [-5_000, 5_000]]).unwrap();
        let void = Regions::circle([4_000, 2_000], 1_000).unwrap();
        let copper = solid.boolean(&void, Operation::Difference).unwrap();
        let SegmentBoundaryDistance::Measured(witness) = copper.boundary_distance_to_segment_nm([0, 0], [10_000, 0], 32).unwrap() else {
            panic!("expected measured boundary witness");
        };
        assert!((witness.distance_nm - 1_500.).abs() < 0.1);
        assert!((witness.offset_nm - 4_000.).abs() < 0.1);
        assert!((witness.segment_point_nm[0] - 4_000.).abs() < 0.1);
        assert!(witness.segment_point_nm[1].abs() < 0.1);
        assert!((witness.boundary_point_nm[0] - 4_000.).abs() < 0.1);
        assert!((witness.boundary_point_nm[1] - 1_500.).abs() < 0.1);

        let SegmentBoundaryDistance::Measured(crossing) = copper.boundary_distance_to_segment_nm([0, 2_000], [10_000, 2_000], 32).unwrap() else {
            panic!("expected measured crossing witness");
        };
        assert!(crossing.distance_nm < 0.1);
        assert_eq!(copper.boundary_distance_to_segment_nm([0, 0], [10_000, 0], 1).unwrap(), SegmentBoundaryDistance::ExceededEdgeLimit);
    }

    /// Oblique circular voids near endpoints and diagonal segments keep exact radial witnesses.
    #[test]
    fn diagonal_and_endpoint_radial_arc_distances_are_exact() {
        let solid =
            Regions::polygon(&[[-5_000_000, -5_000_000], [15_000_000, -5_000_000], [15_000_000, 15_000_000], [-5_000_000, 15_000_000]]).unwrap();
        // Void center at (-600_000, -800_000) is 1_000_000 nm from (0, 0); diameter 1_200_000 => radius 600_000 => distance 400_000 nm.
        let void = Regions::circle([-600_000, -800_000], 1_200_000).unwrap();
        let copper = solid.boolean(&void, Operation::Difference).unwrap();
        let SegmentBoundaryDistance::Measured(witness) = copper.boundary_distance_to_segment_nm([0, 0], [3_000_000, 4_000_000], 64).unwrap() else {
            panic!("expected measured diagonal witness");
        };
        assert!((witness.distance_nm - 400_000.).abs() < 0.1, "{witness:?}");
        assert!(witness.offset_nm.abs() < 0.1, "{witness:?}");
        assert!((witness.boundary_point_nm[0] + 240_000.).abs() < 0.1, "{witness:?}");
        assert!((witness.boundary_point_nm[1] + 320_000.).abs() < 0.1, "{witness:?}");
    }

    /// Implicit closing joins count toward both distance and edge budget; empty and degenerate queries behave explicitly.
    #[test]
    fn closing_join_empty_region_and_degenerate_segment_behave_explicitly() {
        let mut rect = Regions::polygon(&[[0, 0], [4_000_000, 0], [4_000_000, 4_000_000], [0, 4_000_000]]).unwrap();
        rect.regions[0].outer.segs.pop().unwrap();
        // Missing left edge x=0 is bridged by the implicit closing join.
        let SegmentBoundaryDistance::Measured(witness) = rect.boundary_distance_to_segment_nm([200_000, 1_000_000], [200_000, 3_000_000], 4).unwrap()
        else {
            panic!("expected closing join witness");
        };
        assert!((witness.distance_nm - 200_000.).abs() < 0.1, "{witness:?}");
        assert!(witness.boundary_point_nm[0].abs() < 0.1, "{witness:?}");
        assert_eq!(witness.edges_scanned, 4);
        assert_eq!(
            rect.boundary_distance_to_segment_nm([200_000, 1_000_000], [200_000, 3_000_000], 3).unwrap(),
            SegmentBoundaryDistance::ExceededEdgeLimit
        );
        assert_eq!(Regions::default().boundary_distance_to_segment_nm([0, 0], [1_000, 0], 8).unwrap(), SegmentBoundaryDistance::Empty);
        assert_eq!(rect.boundary_distance_to_segment_nm([1_000, 1_000], [1_000, 1_000], 8).unwrap_err().code(), ErrorCode::InvalidParams);
    }
}
