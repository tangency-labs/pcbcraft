//! Creation of board-local via arrays on the shared copper edit path.
use super::{MAX_VIAS, Via, param};
use crate::board::via_span::ViaSpan;
use crate::{CommandError, schematic::Point, wire::valid_point};
use serde_json::Value;
use std::collections::BTreeSet;
use uuid::Uuid;

/// Round a final board coordinate with an exact offset of half the signed radius.
/// Double the origin so ties retain the sign of the final coordinate, not the offset.
fn round_half_radius(origin: i64, signed_radius: i64) -> i64 {
    let twice = 2 * origin + signed_radius;
    twice / 2 + twice % 2
}

/// Compute one point on the circle from +X, proceeding toward +Y. Evaluate cardinal and
/// half-radius components exactly, and round other computed coordinates once to whole nanometers.
fn circular_point(origin: Point, radius: i64, index: usize, count: usize) -> Point {
    let quadrant = 4 * index;
    if quadrant.is_multiple_of(count) {
        let (dx, dy) = match quadrant / count {
            0 => (radius, 0),
            1 => (0, radius),
            2 => (-radius, 0),
            _ => (0, -radius),
        };
        return Point { x_nm: origin.x_nm + dx, y_nm: origin.y_nm + dy };
    }
    // cos or sin is exactly ±1/2 only at these non-cardinal multiples of 30°.
    let twelfths = 12 * index;
    let phase = twelfths.is_multiple_of(count).then_some(twelfths / count);
    let angle = std::f64::consts::TAU * (index as f64 / count as f64);
    let x_nm = match phase {
        Some(2 | 10) => round_half_radius(origin.x_nm, radius),
        Some(4 | 8) => round_half_radius(origin.x_nm, -radius),
        _ => (origin.x_nm as f64 + radius as f64 * angle.cos()).round() as i64,
    };
    let y_nm = match phase {
        Some(1 | 5) => round_half_radius(origin.y_nm, radius),
        Some(7 | 11) => round_half_radius(origin.y_nm, -radius),
        _ => (origin.y_nm as f64 + radius as f64 * angle.sin()).round() as i64,
    };
    Point { x_nm, y_nm }
}

/// Add vias between the layers of `span` at each position. Validate all placements before allocating IDs. The caller owns the private candidate;
/// its shared copper validation checks setup, contacts and class limits before adoption.
pub(super) fn add(params: &Value, span: Option<ViaSpan>, vias: &mut Vec<Via>, added: &mut BTreeSet<Uuid>) -> Result<(), CommandError> {
    let count: usize = param(params, "count")?;
    if count > MAX_VIAS.saturating_sub(vias.len()) {
        return Err(CommandError::InvalidParams(format!("a board can hold at most {MAX_VIAS} vias")));
    }
    let origin: Point = param(params, "origin")?;
    let diameter_nm: i64 = param(params, "via_diameter_nm")?;
    let drill_nm: i64 = param(params, "via_drill_nm")?;
    if drill_nm >= diameter_nm {
        return Err(CommandError::InvalidParams("the via drill must be smaller than the pad diameter".into()));
    }
    let points: Vec<Point> = match (params.get("step"), params.get("radius_nm")) {
        (Some(_), None) => {
            let step: Point = param(params, "step")?;
            if step.x_nm == 0 && step.y_nm == 0 {
                return Err(CommandError::InvalidParams("the via array step cannot be zero".into()));
            }
            // Catalog bounds on the step and count keep the intermediate products in i64.
            (0..count as i64).map(|i| Point { x_nm: origin.x_nm + i * step.x_nm, y_nm: origin.y_nm + i * step.y_nm }).collect()
        }
        (None, Some(_)) => {
            let radius = param(params, "radius_nm")?;
            (0..count).map(|i| circular_point(origin, radius, i, count)).collect()
        }
        _ => return Err(CommandError::InvalidParams("choose exactly one of step or radius_nm for a via array".into())),
    };
    let existing: BTreeSet<_> = vias.iter().map(|v| (v.at.x_nm, v.at.y_nm)).collect();
    let mut planned = BTreeSet::new();
    for at in &points {
        if !valid_point(at) {
            return Err(CommandError::InvalidParams("a via array position is out of range".into()));
        }
        let key = (at.x_nm, at.y_nm);
        if existing.contains(&key) {
            return Err(CommandError::InvalidParams("a via already sits at an array position".into()));
        }
        if !planned.insert(key) {
            return Err(CommandError::InvalidParams("via array positions coincide at whole-nanometer precision".into()));
        }
    }
    for at in points {
        let id = crate::fresh_id()?;
        added.insert(id);
        vias.push(Via {
            id,
            net_assignment: None,
            locked: false,
            protection: None,
            span: span.clone(),
            stitch_group: None,
            at,
            diameter_nm,
            drill_nm,
            test_points: Default::default(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
