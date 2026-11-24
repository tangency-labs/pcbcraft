//! Numeric-radius circular arc routing between two anchors.
//!
//! Given two bounded anchor points, a positive copper centerline radius, a sweep direction and
//! minor/major selection, [`solve`] locates the exact circle-circle intersection using integer
//! `i128`/`u128` arithmetic (no floating-point or platform-dependent trigonometry) and selects
//! the nearest integer-nanometre center satisfying [`ArcTrack::validate`]'s 1 nm endpoint rule.
//! When an exact integer center exists (for example a 5 mm quarter arc on orthogonal axes), the
//! stored squared radius equals `radius_nm^2` exactly.
use super::{ArcTrack, Direction, squared_distance, validate};
use crate::{
    CommandError, Session,
    board::track::{MAX_WIDTH_NM, MIN_WIDTH_NM},
    schematic::{MAX_CENTER_NM, Point},
};
use serde_json::{Value, json};
use std::{fmt, sync::Arc};
use uuid::Uuid;

/// Route a numeric-radius circular copper arc between two anchors as one undo step.
pub const ROUTE_RADIUS_ARC: &str = "pcb.route_radius_arc";
/// Largest accepted centerline radius in integer nanometres (matches twice the coordinate bound).
pub const MAX_RADIUS_NM: i64 = 2 * MAX_CENTER_NM;

/// Numeric-radius arc request between two bounded anchors on one copper layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: Uuid,
    pub layer: Uuid,
    pub width_nm: i64,
    pub start: Point,
    pub end: Point,
    pub radius_nm: i64,
    pub direction: Direction,
    /// When `false` (default), choose the minor arc (`<= 180°`); when `true`, the major arc (`>= 180°`).
    pub major: bool,
}

/// Solved exact circular arc record with radius-exactness metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub arc: ArcTrack,
    pub requested_radius_nm: i64,
    /// Exact squared distance from `arc.center` to `arc.start` in nm².
    pub stored_radius_squared_nm2: i128,
    /// True when both endpoints sit at exact distance `requested_radius_nm` from `arc.center`.
    pub exact_center: bool,
}

impl Plan {
    /// Integer floor of the stored centerline radius in nanometres (exact when `exact_center` is true).
    pub fn stored_radius_nm(&self) -> i64 {
        self.stored_radius_squared_nm2.unsigned_abs().isqrt() as i64
    }
}

/// Why a numeric-radius arc request cannot be represented as a valid [`ArcTrack`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RadiusError {
    InvalidBounds,
    CoincidentAnchors,
    RadiusTooSmall { chord_squared_nm2: i128, max_chord_squared_nm2: i128 },
    CenterOutOfBounds,
    InvalidArc(String),
}

impl fmt::Display for RadiusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBounds => write!(f, "arc identity, layer, anchors, width or radius is out of bounds"),
            Self::CoincidentAnchors => write!(f, "start and end anchors must be distinct; full circles are unsupported"),
            Self::RadiusTooSmall { .. } => write!(f, "requested radius is smaller than half the anchor chord"),
            Self::CenterOutOfBounds => write!(f, "computed arc center falls outside the board coordinate range"),
            Self::InvalidArc(reason) => write!(f, "{reason}"),
        }
    }
}

/// Exact integer floor bracket `base` such that the real center coordinate lies in `[base, base + 1]`.
///
/// The exact coordinate satisfies `2 * c = mid2 + p * sqrt(rem / d2)`. Because `|p| <= 2 * MAX_CENTER_NM`
/// and `rem <= 4 * MAX_RADIUS_NM^2`, `p^2 * rem <= 6.09e37 < u128::MAX`, so the integer square root of
/// `floor(p^2 * rem / d2)` equals `floor(|p| * sqrt(rem / d2))` exactly without floating point.
fn axis_base(mid2: i128, p: i128, rem: u128, d2: u128) -> Option<i128> {
    let p_abs = p.unsigned_abs();
    let num = p_abs.checked_mul(p_abs)?.checked_mul(rem)?;
    let k = (num / d2).isqrt() as i128;
    if p >= 0 { Some((mid2 + k).div_euclid(2)) } else { Some((mid2 - k - 1).div_euclid(2)) }
}

/// Candidate ranking key: `(max_radial_err, total_radial_err, endpoint_mismatch, x_nm, y_nm)`.
type ArcScore = (u128, u128, u128, i64, i64);

/// Solve the integer-nanometre [`ArcTrack`] connecting `start` and `end` at `radius_nm`.
///
/// Center coordinates are generally irrational; this rounds the center to the integer lattice point
/// in the exact unit square `[floor(cx), floor(cx) + 1] x [floor(cy), floor(cy) + 1]` that passes
/// [`ArcTrack::validate`] (1 nm endpoint tolerance) and minimizes `(max radial squared error,
/// total radial squared error, endpoint radial squared mismatch, x_nm, y_nm)`.
pub fn solve(request: Request) -> Result<Plan, RadiusError> {
    if request.id.is_nil()
        || request.layer.is_nil()
        || !(MIN_WIDTH_NM..=MAX_WIDTH_NM).contains(&request.width_nm)
        || !crate::wire::valid_point(&request.start)
        || !crate::wire::valid_point(&request.end)
        || !(1..=MAX_RADIUS_NM).contains(&request.radius_nm)
    {
        return Err(RadiusError::InvalidBounds);
    }
    if request.start == request.end {
        return Err(RadiusError::CoincidentAnchors);
    }
    let dx = i128::from(request.end.x_nm) - i128::from(request.start.x_nm);
    let dy = i128::from(request.end.y_nm) - i128::from(request.start.y_nm);
    let d2 = dx * dx + dy * dy;
    let r = i128::from(request.radius_nm);
    let r2 = r * r;
    let four_r2 = 4 * r2;
    if d2 > four_r2 {
        return Err(RadiusError::RadiusTooSmall { chord_squared_nm2: d2, max_chord_squared_nm2: four_r2 });
    }
    let rem = (four_r2 - d2) as u128;
    let d2_u = d2 as u128;
    // In board coordinates (X right, Y down), (-dy, dx) points to the right of start -> end.
    // A center on that side sweeps clockwise for minor arcs and counterclockwise for major arcs.
    let side_sign: i128 = match (request.direction, request.major) {
        (Direction::Clockwise, false) | (Direction::Counterclockwise, true) => 1,
        (Direction::Counterclockwise, false) | (Direction::Clockwise, true) => -1,
    };
    let mid2_x = i128::from(request.start.x_nm) + i128::from(request.end.x_nm);
    let mid2_y = i128::from(request.start.y_nm) + i128::from(request.end.y_nm);
    let base_x = axis_base(mid2_x, side_sign * (-dy), rem, d2_u).ok_or(RadiusError::CenterOutOfBounds)?;
    let base_y = axis_base(mid2_y, side_sign * dx, rem, d2_u).ok_or(RadiusError::CenterOutOfBounds)?;

    let mut any_in_bounds = false;
    let mut last_arc_error: Option<String> = None;
    let mut best: Option<(ArcScore, Plan)> = None;

    for ox in 0..=1_i128 {
        for oy in 0..=1_i128 {
            let Ok(x_nm) = i64::try_from(base_x + ox) else {
                continue;
            };
            let Ok(y_nm) = i64::try_from(base_y + oy) else {
                continue;
            };
            let center = Point { x_nm, y_nm };
            if !crate::wire::valid_point(&center) {
                continue;
            }
            any_in_bounds = true;
            let arc = ArcTrack {
                id: request.id,
                layer: request.layer,
                width_nm: request.width_nm,
                center,
                start: request.start,
                end: request.end,
                direction: request.direction,
            };
            if let Err(reason) = arc.validate() {
                last_arc_error = Some(reason);
                continue;
            }
            let rs2 = squared_distance(center, request.start);
            let re2 = squared_distance(center, request.end);
            let err_s = rs2.abs_diff(r2);
            let err_e = re2.abs_diff(r2);
            let score = (err_s.max(err_e), err_s.saturating_add(err_e), rs2.abs_diff(re2), center.x_nm, center.y_nm);
            let plan = Plan { arc, requested_radius_nm: request.radius_nm, stored_radius_squared_nm2: rs2, exact_center: rs2 == r2 && re2 == r2 };
            if best.as_ref().is_none_or(|(best_score, _)| score < *best_score) {
                best = Some((score, plan));
            }
        }
    }

    if let Some((_, plan)) = best {
        return Ok(plan);
    }
    if !any_in_bounds {
        return Err(RadiusError::CenterOutOfBounds);
    }
    Err(RadiusError::InvalidArc(last_arc_error.unwrap_or_else(|| "no valid integer arc center found".into())))
}

/// Parse one typed command parameter, reporting serde's message as invalid input.
fn field<T: serde::de::DeserializeOwned>(params: &Value, name: &str) -> Result<T, CommandError> {
    serde_json::from_value(params[name].clone()).map_err(|error| CommandError::InvalidParams(format!("{name}: {error}")))
}

impl Session {
    /// Route one numeric-radius circular copper arc between two anchors and store it in `board.arcs`.
    ///
    /// Width defaults to the board's effective preferred track width and cannot weaken the board's
    /// minimum track width. `dry_run: true` runs the same geometry and document-budget checks and
    /// returns the full before/after diff without changing revision or undo history. Apply is one
    /// undo step. Conductive consumers continue to refuse arc-bearing boards per `board::arc`.
    pub(crate) fn route_radius_arc(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.validate_project_command(ROUTE_RADIUS_ARC, params)?;
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        if !project.board.teardrops.is_empty() {
            return Err(CommandError::Unavailable(super::super::teardrop::UNSUPPORTED.into()));
        }
        let id: Uuid = field(params, "id")?;
        let layer: Uuid = field(params, "layer")?;
        let start: Point = field(params, "start")?;
        let end: Point = field(params, "end")?;
        let radius_nm: i64 = field(params, "radius_nm")?;
        let direction: Direction = field(params, "direction")?;
        let major = params.get("major").and_then(Value::as_bool).unwrap_or(false);
        let dry_run = params.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
        let rules = view.effective_rules().values;
        let width_nm = match params.get("width_nm") {
            Some(_) => {
                let explicit: i64 = field(params, "width_nm")?;
                if explicit < rules.min_track_width_nm {
                    return Err(CommandError::InvalidParams("track width cannot weaken the board minimum".into()));
                }
                explicit
            }
            None => rules.preferred_track_width_nm.max(rules.min_track_width_nm),
        };
        if (1..=MAX_RADIUS_NM).contains(&radius_nm)
            && (MIN_WIDTH_NM..=MAX_WIDTH_NM).contains(&width_nm)
            && view.layers().iter().any(|record| record.id == layer && record.purpose == super::LayerPurpose::Copper)
            && let Some(blocker) = super::width_blocker(width_nm, radius_nm)
        {
            return Ok(super::blocked(self.revision(), "radius_arc", target.board, blocker, dry_run));
        }
        let plan = solve(Request { id, layer, width_nm, start, end, radius_nm, direction, major })
            .map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let before = project.board.arcs.clone();
        let mut arcs = before.clone();
        arcs.push(plan.arc.clone());
        arcs.sort_by_key(|arc| arc.id);
        validate(project, &arcs).map_err(CommandError::InvalidParams)?;
        let mut next = project.clone();
        Arc::make_mut(&mut next.board).arcs = arcs.clone();
        if dry_run {
            self.prepare_change(next)?;
        } else {
            self.change(next)?;
        }
        Ok(json!({
            "revision": self.revision(),
            "radius_arc": {
                "board": target.board,
                "status": "routed",
                "arc": plan.arc,
                "requested_radius_nm": plan.requested_radius_nm,
                "stored_radius_nm": plan.stored_radius_nm(),
                "stored_radius_squared_nm2": plan.stored_radius_squared_nm2.to_string(),
                "exact_center": plan.exact_center,
                "before": before,
                "after": arcs,
                "changed": true,
                "dry_run": dry_run,
                "geometry_supported": false,
            }
        }))
    }
}

#[cfg(test)]
mod tests;
