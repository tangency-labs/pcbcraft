//! Convert the shared clearance contour's circular sweep into planar fill material.
use super::Regions;
use crate::board::arc::{
    Direction,
    geometry::{ArcGeometry, CONTACT_TOLERANCE_NM},
};

/// The integer end point may lie just off the circle defined by the center and start.
fn end_error_nm(arc: &ArcGeometry) -> f64 {
    let (cx, cy) = arc.center();
    let (x, y) = arc.end();
    ((x - cx).hypot(y - cy) - arc.radius()).abs()
}

/// Include both the sweep and the authored end cap for contact and tighter DRC checks.
pub(super) fn intersects(island: &Regions, arc: &ArcGeometry, margin: i64) -> Result<bool, String> {
    let sweep = stroke(arc, margin as f64)?;
    if !super::clip(island, &sweep, super::Operation::Intersection)?.is_empty() {
        return Ok(true);
    }
    if end_error_nm(arc) <= CONTACT_TOLERANCE_NM {
        return Ok(false);
    }
    let end = arc.end_point();
    let diameter = (2.0 * arc.half_width()) as i64 + 2 * margin;
    let cap = Regions::circle([end.x_nm, end.y_nm], diameter).map_err(|e| e.to_string())?;
    Ok(!super::clip(island, &cap, super::Operation::Intersection)?.is_empty())
}

/// Reserve enough clearance around a slightly off-circle endpoint during fill.
pub(super) fn exclusion(arc: &ArcGeometry, margin: i64) -> Result<Regions, String> {
    let error = end_error_nm(arc);
    let extension = if error > CONTACT_TOLERANCE_NM { error.ceil() } else { 0.0 };
    stroke(arc, margin as f64 + extension)
}

/// Translate native arc direction into a signed analytic stroke and retain fractional widths.
fn stroke(geometry: &ArcGeometry, expansion: f64) -> Result<Regions, String> {
    let (x, y) = geometry.center();
    let direction = match geometry.direction() {
        Direction::Clockwise => 1.0,
        Direction::Counterclockwise => -1.0,
    };
    Regions::circular_stroke(
        [x as i64, y as i64],
        geometry.radius(),
        geometry.start_angle(),
        direction * geometry.sweep(),
        geometry.half_width() + expansion,
    )
    .map_err(|err| err.to_string())
}
