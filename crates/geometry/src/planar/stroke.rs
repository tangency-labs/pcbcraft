//! Analytic swept copper with circular sides and round endpoint caps.

use super::{Loop2, MAX_LENGTH_NM, Region2, Regions, Vec2, checked, guard, invalid, point_mm};
use crate::Result;
use pcbcraft_units::NM_PER_MM;
use solidcore_record::Seg2;
use std::f64::consts::{PI, TAU};

impl Regions {
    /// Construct a centered rectangular pad anchor without rounding odd dimensions.
    pub fn centered_rectangle([width_nm, height_nm]: [i64; 2]) -> Result<Self> {
        if ![width_nm, height_nm].into_iter().all(|axis| (1..=2 * MAX_LENGTH_NM).contains(&axis)) {
            return Err(invalid("a centered rectangle needs positive bounded dimensions"));
        }
        let [x, y] = [width_nm, height_nm].map(|axis| axis as f64 / (2 * NM_PER_MM) as f64);
        let points = [Vec2::new(-x, -y), Vec2::new(x, -y), Vec2::new(x, y), Vec2::new(-x, y)];
        checked(vec![Region2 { outer: Loop2::polygon(&points), holes: Vec::new() }])
    }

    /// Sweep a round disk along a complete circle. The concentric boundaries
    /// retain fractional nanometres. A half-width reaching the center fills the disk.
    pub fn circular_ring(center_nm: [i64; 2], radius_nm: f64, half_width_nm: f64) -> Result<Self> {
        if !radius_nm.is_finite() || radius_nm <= 0.0 || !half_width_nm.is_finite() || half_width_nm <= 0.0 {
            return Err(invalid("a circular ring needs a positive radius and half-width"));
        }
        let center = point_mm(center_nm)?;
        ring(center, radius_nm / NM_PER_MM as f64, half_width_nm / NM_PER_MM as f64)
    }

    /// Sweep a round disk along a partial circle. The signed angle follows the XY
    /// coordinate convention of the caller. Radii and half-widths retain fractional
    /// nanometres, and the result preserves circular boundaries for clearance operations.
    pub fn circular_stroke(center_nm: [i64; 2], radius_nm: f64, start: f64, sweep: f64, half_width_nm: f64) -> Result<Self> {
        circular_stroke(point_mm(center_nm)?, radius_nm, start, sweep, half_width_nm)
    }

    /// Sweep through three authored points while retaining the circle's fractional center.
    pub fn circular_stroke_through(start: [i64; 2], mid: [i64; 2], end: [i64; 2], half_width_nm: f64) -> Result<Self> {
        let origin = point_mm(start)?;
        point_mm(mid)?;
        point_mm(end)?;
        let [mx, my] = [i128::from(mid[0] - start[0]), i128::from(mid[1] - start[1])];
        let [ex, ey] = [i128::from(end[0] - start[0]), i128::from(end[1] - start[1])];
        let det = 2 * (mx * ey - my * ex);
        if det == 0 {
            return Err(invalid("a circular stroke needs three non-collinear points"));
        }
        let [m2, e2] = [mx * mx + my * my, ex * ex + ey * ey];
        let [x, y] = [(m2 * ey - e2 * my) as f64 / det as f64, (e2 * mx - m2 * ex) as f64 / det as f64];
        let center = origin + Vec2::new(x, y) / NM_PER_MM as f64;
        let start_angle = (-y).atan2(-x);
        let end_angle = (ey as f64 - y).atan2(ex as f64 - x);
        let sweep = if det > 0 { (end_angle - start_angle).rem_euclid(TAU) } else { -(start_angle - end_angle).rem_euclid(TAU) };
        circular_stroke(center, x.hypot(y), start_angle, sweep, half_width_nm)
    }
}

pub(super) fn ring(center: Vec2, radius: f64, half: f64) -> Result<Regions> {
    guard("planar circular ring", || {
        let mut holes = Vec::new();
        let inner = radius - half;
        if inner > 0.0 {
            let hole = solidcore_convert::loop2(&Loop2::circle(center, inner)).reversed();
            holes.push(solidcore_convert::record_loop2(&hole));
        }
        checked(vec![Region2 { outer: Loop2::circle(center, radius + half), holes }])
    })
}

pub(super) fn line_stroke(a: Vec2, b: Vec2, radius: f64) -> Result<Regions> {
    if a == b {
        return checked(vec![Region2 { outer: Loop2::circle(a, radius), holes: Vec::new() }]);
    }
    let angle = (b.y - a.y).atan2(b.x - a.x);
    let normal = Vec2::new(-angle.sin() * radius, angle.cos() * radius);
    face(vec![
        Seg2::Line { a: a - normal, b: b - normal },
        Seg2::Arc { center: b, radius, start: angle - std::f64::consts::FRAC_PI_2, sweep: PI },
        Seg2::Line { a: b + normal, b: a + normal },
        Seg2::Arc { center: a, radius, start: angle + std::f64::consts::FRAC_PI_2, sweep: PI },
    ])
}

pub(super) fn circular_stroke(center: Vec2, radius_nm: f64, start: f64, sweep: f64, half_width_nm: f64) -> Result<Regions> {
    if !start.is_finite()
        || !(0.0 < sweep.abs() && sweep.abs() < TAU)
        || !radius_nm.is_finite()
        || radius_nm <= 0.0
        || !half_width_nm.is_finite()
        || half_width_nm <= 0.0
    {
        return Err(invalid("a circular stroke needs positive radii and a nonzero sweep shorter than a full turn"));
    }
    let radius = radius_nm / NM_PER_MM as f64;
    let half = half_width_nm / NM_PER_MM as f64;
    let start = (start.rem_euclid(TAU) + sweep.min(0.0)).rem_euclid(TAU);
    let sweep = sweep.abs();
    guard("planar circular stroke", || {
        if sweep <= PI {
            return stroke_piece(center, radius, start, sweep, half);
        }
        // Break a long sweep where its endpoint caps cannot intersect each other
        // within either piece. Their exact union also handles overlapping end caps.
        let span = sweep / 2.0;
        let first = stroke_piece(center, radius, start, span, half)?;
        let second = stroke_piece(center, radius, start + span, span, half)?;
        Regions::union_all(&[first, second])
    })
}

/// Construct an arc stroke over a positive sweep of at most half a turn. A disk
/// at least as wide as the circle radius covers the entire radial sector.
fn stroke_piece(center: Vec2, radius: f64, start: f64, sweep: f64, half: f64) -> Result<Regions> {
    let end = start + sweep;
    let at = |angle: f64, distance: f64| center + Vec2::new(angle.cos(), angle.sin()) * distance;
    let outer = Seg2::Arc { center, radius: radius + half, start, sweep };
    let first = at(start, radius);
    let last = at(end, radius);
    if half >= radius {
        let sector = face(vec![outer, Seg2::Line { a: at(end, radius + half), b: center }, Seg2::Line { a: center, b: at(start, radius + half) }])?;
        let end_disks = checked(vec![
            Region2 { outer: Loop2::circle(first, half), holes: Vec::new() },
            Region2 { outer: Loop2::circle(last, half), holes: Vec::new() },
        ])?;
        return Regions::union_all(&[sector, end_disks]);
    }
    face(vec![
        outer,
        Seg2::Arc { center: last, radius: half, start: end, sweep: PI },
        Seg2::Arc { center, radius: radius - half, start: end, sweep: -sweep },
        Seg2::Arc { center: first, radius: half, start: start + PI, sweep: PI },
    ])
}

/// Check the complete analytic loop before publishing it as material.
fn face(segs: Vec<Seg2>) -> Result<Regions> {
    checked(vec![Region2 { outer: Loop2 { segs }, holes: Vec::new() }])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arc_through_authored_points_preserves_half_nanometre_center_and_sweep() {
        let points = [[0, 0], [600_001, 0], [600_001, 600_001]];
        let profile = Regions::circular_stroke_through(points[0], points[1], points[2], 75_000.5).unwrap();
        for point in points {
            assert_eq!(profile.contains(point).unwrap(), Some(true));
        }
        assert_eq!(profile.contains([0, 600_001]).unwrap(), Some(false));
        assert_eq!(profile.contains([300_000, 300_000]).unwrap(), Some(false));
        let edges = &profile.boundaries().unwrap()[0].outer;
        assert!(edges.iter().any(|edge| matches!(
            edge,
            super::super::Edge::Arc { center_nm: [x, y], .. } if (x - 300_000.5).abs() < 1e-6 && (y - 300_000.5).abs() < 1e-6
        )));
    }

    #[test]
    fn centered_rectangle_keeps_fractional_anchor_bounds() {
        let anchor = Regions::centered_rectangle([300_001, 500_001]).unwrap();
        let edges = &anchor.boundaries().unwrap()[0].outer;
        assert_eq!(edges.len(), 4);
        for edge in edges {
            let super::super::Edge::Line { start_nm: [x, y] } = *edge else { panic!("rectangle edge was not straight") };
            assert!((x.abs() - 150_000.5).abs() < 1e-6);
            assert!((y.abs() - 250_000.5).abs() < 1e-6);
        }
    }
}
