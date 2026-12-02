//! Analytic swept copper with circular sides and round endpoint caps.

use super::{Loop2, Region2, Regions, Vec2, checked, guard, invalid, point_mm};
use crate::Result;
use pcbcraft_units::NM_PER_MM;
use solidcore_record::Seg2;
use std::f64::consts::{PI, TAU};

impl Regions {
    /// Sweep a round disk along a partial circle. The signed angle follows the XY
    /// coordinate convention of the caller. Radii and half-widths retain fractional
    /// nanometres, and the result preserves circular boundaries for clearance operations.
    pub fn circular_stroke(center_nm: [i64; 2], radius_nm: f64, start: f64, sweep: f64, half_width_nm: f64) -> Result<Self> {
        if !start.is_finite()
            || !(0.0 < sweep.abs() && sweep.abs() < TAU)
            || !radius_nm.is_finite()
            || radius_nm <= 0.0
            || !half_width_nm.is_finite()
            || half_width_nm <= 0.0
        {
            return Err(invalid("a circular stroke needs positive radii and a nonzero sweep shorter than a full turn"));
        }
        let center = point_mm(center_nm)?;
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
