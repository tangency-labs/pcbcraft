//! Analytic centered lands with chamfered, rounded, or tapered sides.

use super::{Loop2, MAX_LENGTH_NM, Region2, Regions, Vec2, checked, guard, invalid};
use crate::Result;
use pcbcraft_units::NM_PER_MM;
use solidcore_record::Seg2;
use std::f64::consts::{FRAC_PI_2, PI};

const PPM: u32 = 1_000_000;

impl Regions {
    /// Construct a centered rectangle with selected 45-degree chamfers and
    /// circular rounding on the remaining corners. The corner order is top-left,
    /// top-right, bottom-right, bottom-left, with top at negative local Y.
    /// Both ratios use the shorter side; the rounding radius cannot exceed half
    /// that side. Chamfers that cross a neighboring corner are refused.
    pub fn chamfered_rectangle(size_nm: [i64; 2], rounding_ppm: u32, chamfer_ppm: u32, chamfered: [bool; 4]) -> Result<Self> {
        let [width, height] = dimensions(size_nm)?;
        if rounding_ppm > PPM || chamfer_ppm > PPM {
            return Err(invalid("land corner ratios must be between zero and one million ppm"));
        }
        // Keep the length comparison exact even when neighboring cuts consume
        // the entire edge. These intermediate integers are millionths of a nanometre.
        let width_ppm = i128::from(width) * i128::from(PPM);
        let height_ppm = i128::from(height) * i128::from(PPM);
        let short = i128::from(width.min(height));
        let round = short * i128::from(rounding_ppm.min(PPM / 2));
        let chamfer = short * i128::from(chamfer_ppm);
        let cuts = chamfered.map(|cut| if cut { chamfer } else { round });
        let lengths = [width_ppm, height_ppm, width_ppm, height_ppm];
        let remaining: [i128; 4] = std::array::from_fn(|i| lengths[i] - cuts[i] - cuts[(i + 1) % 4]);
        if remaining.iter().any(|&length| length < 0) {
            return Err(invalid("neighboring land corners cross a rectangle edge"));
        }

        let mm = |n: i128| n as f64 / (f64::from(PPM) * NM_PER_MM as f64);
        let (x, y) = (mm(width_ppm / 2), mm(height_ppm / 2));
        let corners = [Vec2::new(-x, -y), Vec2::new(x, -y), Vec2::new(x, y), Vec2::new(-x, y)];
        let edge = [Vec2::new(1., 0.), Vec2::new(0., 1.), Vec2::new(-1., 0.), Vec2::new(0., -1.)];
        let cuts = cuts.map(mm);
        let incoming: [Vec2; 4] = std::array::from_fn(|i| corners[i] - edge[(i + 3) % 4] * cuts[i]);
        let outgoing: [Vec2; 4] = std::array::from_fn(|i| corners[i] + edge[i] * cuts[i]);
        let mut segs = Vec::with_capacity(8);
        for i in 0..4 {
            let radius = cuts[i];
            if radius > 0.0 {
                if chamfered[i] {
                    segs.push(Seg2::Line { a: incoming[i], b: outgoing[i] });
                } else {
                    let center = incoming[i] + edge[i] * radius;
                    segs.push(Seg2::Arc { center, radius, start: PI + i as f64 * FRAC_PI_2, sweep: FRAC_PI_2 });
                }
            }
            if remaining[i] > 0 {
                segs.push(Seg2::Line { a: outgoing[i], b: incoming[(i + 1) % 4] });
            }
        }
        guard("planar chamfered land", || checked(vec![Region2 { outer: Loop2 { segs }, holes: Vec::new() }]))
    }

    /// Construct a centered trapezoid in local X-right, Y-down coordinates.
    /// Positive X delta increases the left edge height and positive Y delta
    /// increases the bottom edge width by that amount relative to the authored
    /// dimensions. Both deltas are supported when the result remains convex.
    /// Odd sizes and deltas retain half-nanometre vertices.
    pub fn trapezoid(size_nm: [i64; 2], delta_nm: [i64; 2]) -> Result<Self> {
        let [width, height] = dimensions(size_nm)?;
        let [dx, dy] = delta_nm;
        if i128::from(width) * i128::from(dx.unsigned_abs()) + i128::from(height) * i128::from(dy.unsigned_abs())
            > i128::from(width) * i128::from(height)
        {
            return Err(invalid("trapezoid sides cross or create a concave land"));
        }
        // Coordinates are doubled until conversion. The convexity check
        // guarantees the dimensions and deltas fit in the intermediate sums.
        let mut points = vec![[-width + dy, -height - dx], [width - dy, -height + dx], [width + dy, height - dx], [-width - dy, height + dx]];
        points.dedup();
        if points.first() == points.last() {
            points.pop();
        }
        // At the taper limit the stock can be triangular. Remove any remaining
        // straight-through vertex before validating the closed figure.
        let vertices = points
            .iter()
            .enumerate()
            .filter_map(|(i, &b)| {
                let (a, c) = (points[(i + points.len() - 1) % points.len()], points[(i + 1) % points.len()]);
                let cross = i128::from(b[0] - a[0]) * i128::from(c[1] - b[1]) - i128::from(b[1] - a[1]) * i128::from(c[0] - b[0]);
                let scale = 2.0 * NM_PER_MM as f64;
                (cross != 0).then(|| Vec2::new(b[0] as f64 / scale, b[1] as f64 / scale))
            })
            .collect::<Vec<_>>();
        guard("planar trapezoid land", || checked(vec![Region2 { outer: Loop2::polygon(&vertices), holes: Vec::new() }]))
    }
}

fn dimensions(size_nm: [i64; 2]) -> Result<[i64; 2]> {
    if !size_nm.iter().all(|axis| (1..=2 * MAX_LENGTH_NM).contains(axis)) {
        return Err(invalid("a land needs positive bounded dimensions"));
    }
    Ok(size_nm)
}

#[cfg(test)]
mod tests;
