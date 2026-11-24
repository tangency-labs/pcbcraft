//! Offset circular arc routing around a selected circular guide.
//!
//! Given a circular board guide (an existing circular [`Drawing`] such as a circular Board Outline
//! cut-out or an existing [`ArcTrack`]), an [`OffsetSide`] (`inside` or `outside`), a nonnegative
//! edge clearance `offset_nm`, and two radial anchor rays (`start`, `end`), [`solve`] computes the
//! concentric target centerline radius `r ± (offset_nm + width_nm / 2)` (also accounting for the
//! guide copper half-width when following an existing [`ArcTrack`]) and projects both anchors onto
//! that circle using pure integer `i128`/`u128` arithmetic (no floating-point or platform
//! trigonometry).
use super::{ArcTrack, Direction, radius::MAX_RADIUS_NM, squared_distance, validate};
use crate::{
    CommandError, Session,
    board::{
        drawing::Drawing,
        track::{MAX_WIDTH_NM, MIN_WIDTH_NM},
        view::BoardView,
    },
    schematic::Point,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fmt, sync::Arc};
use uuid::Uuid;

/// Route a circular copper arc concentric with a selected circular guide at a set edge offset.
pub const ROUTE_OFFSET_ARC: &str = "pcb.route_offset_arc";
/// Minimum closed-polygon vertex count required to recognize a circular drawing guide.
const MIN_CIRCLE_DRAWING_VERTICES: usize = 8;

/// Which side of the selected circular guide the routed arc follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OffsetSide {
    Inside,
    Outside,
}

impl<'de> Deserialize<'de> for OffsetSide {
    /// Accept only the published string variants, not externally tagged maps.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "inside" => Ok(Self::Inside),
            "outside" => Ok(Self::Outside),
            value => Err(serde::de::Error::unknown_variant(value, &["inside", "outside"])),
        }
    }
}

/// Kind of existing board object resolved as a circular routing guide.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideKind {
    Drawing,
    ArcTrack,
}

/// Resolved circular guide geometry in integer nanometres.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CircleGuide {
    pub id: Uuid,
    pub kind: GuideKind,
    pub center: Point,
    /// Guide centerline radius in integer nanometres.
    pub radius_nm: i64,
    /// Guide copper width in nanometres (0 for zero-width outline or circle drawings).
    pub guide_width_nm: i64,
}

/// Concentric offset arc request around a resolved circular guide on one copper layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: Uuid,
    pub layer: Uuid,
    pub width_nm: i64,
    pub guide: CircleGuide,
    pub side: OffsetSide,
    pub offset_nm: i64,
    pub start: Point,
    pub end: Point,
    pub direction: Direction,
}

/// Solved concentric circular arc record with offset-exactness metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub arc: ArcTrack,
    pub guide: CircleGuide,
    pub side: OffsetSide,
    pub requested_offset_nm: i64,
    pub target_radius_nm: i64,
    /// Exact squared distance from `arc.center` to `arc.start` in nm².
    pub stored_radius_squared_nm2: i128,
    /// True when both endpoints sit at exact distance `target_radius_nm` from `guide.center`.
    pub exact_radius: bool,
}

impl Plan {
    /// Integer floor of the stored centerline radius in nanometres (exact when `exact_radius` is true).
    pub fn stored_radius_nm(&self) -> i64 {
        self.stored_radius_squared_nm2.unsigned_abs().isqrt() as i64
    }
}

/// Why an offset arc request cannot be represented as a valid [`ArcTrack`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OffsetError {
    InvalidBounds,
    InfeasibleOffset,
    DegenerateAnchor,
    ZeroSweep,
    EndpointOutOfBounds,
    InvalidArc(String),
}

impl fmt::Display for OffsetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBounds => write!(f, "offset arc identity, layer, guide, anchors, width or offset is out of bounds"),
            Self::InfeasibleOffset => write!(f, "requested offset produces a non-positive or out-of-range arc radius"),
            Self::DegenerateAnchor => write!(f, "start and end anchor rays must not coincide with the guide center"),
            Self::ZeroSweep => write!(f, "start and end anchor rays must have a nonzero angular sweep around the guide center"),
            Self::EndpointOutOfBounds => write!(f, "projected arc endpoint falls outside the board coordinate range"),
            Self::InvalidArc(reason) => write!(f, "{reason}"),
        }
    }
}

/// Nearest integer to `sqrt(n)` using exact integer arithmetic (`(s + 0.5)^2 = s^2 + s + 0.25`).
fn nearest_isqrt(n: u128) -> u128 {
    let s = n.isqrt();
    if n.saturating_sub(s * s) > s { s + 1 } else { s }
}

/// True when `r_max2` and `r_min2` represent radii within the shared 1 nm circle contract.
fn within_one_nm(r_min2: i128, r_max2: i128) -> bool {
    let delta = r_max2 - r_min2;
    delta <= 1 || (delta - 1) * (delta - 1) <= 4 * r_min2
}

/// Extract an exact integer center and radius from a closed circular [`Drawing`].
///
/// Requires at least 8 vertices so rectangular outlines are never mistaken for circles, and
/// verifies every vertex lies within the shared 1 nm circle contract around the recovered center.
pub fn circle_from_drawing(drawing: &Drawing) -> Result<CircleGuide, String> {
    if !drawing.closed || drawing.points.len() < MIN_CIRCLE_DRAWING_VERTICES {
        return Err("selected drawing must be a closed circle with at least 8 vertices".into());
    }
    let n = drawing.points.len();
    let (Some(&a), Some(&b), Some(&c)) = (drawing.points.first(), drawing.points.get(n / 3), drawing.points.get((2 * n) / 3)) else {
        return Err("selected drawing has insufficient vertices for a circle guide".into());
    };
    let (bx, by) = (i128::from(b.x_nm) - i128::from(a.x_nm), i128::from(b.y_nm) - i128::from(a.y_nm));
    let (cx, cy) = (i128::from(c.x_nm) - i128::from(a.x_nm), i128::from(c.y_nm) - i128::from(a.y_nm));
    let d = 2 * (bx * cy - by * cx);
    if d == 0 {
        return Err("selected drawing is not circular".into());
    }
    let b2 = bx * bx + by * by;
    let c2 = cx * cx + cy * cy;
    let ux_num = cy * b2 - by * c2;
    let uy_num = bx * c2 - cx * b2;
    let (base_x, base_y) = if d > 0 {
        (i128::from(a.x_nm) + ux_num.div_euclid(d), i128::from(a.y_nm) + uy_num.div_euclid(d))
    } else {
        (i128::from(a.x_nm) + (-ux_num).div_euclid(-d), i128::from(a.y_nm) + (-uy_num).div_euclid(-d))
    };

    let mut best: Option<((u128, i64, i64), Point, i64)> = None;
    for ox in -1..=2_i128 {
        for oy in -1..=2_i128 {
            let (Ok(x_nm), Ok(y_nm)) = (i64::try_from(base_x + ox), i64::try_from(base_y + oy)) else {
                continue;
            };
            let center = Point { x_nm, y_nm };
            if !crate::wire::valid_point(&center) {
                continue;
            }
            let mut r_min2 = i128::MAX;
            let mut r_max2 = 0_i128;
            for &point in &drawing.points {
                let d2 = squared_distance(center, point);
                r_min2 = r_min2.min(d2);
                r_max2 = r_max2.max(d2);
            }
            if r_min2 <= 0 {
                continue;
            }
            let mid2 = (r_min2.unsigned_abs() + r_max2.unsigned_abs()) / 2;
            let Ok(radius_nm) = i64::try_from(nearest_isqrt(mid2)) else {
                continue;
            };
            if !(1..=MAX_RADIUS_NM).contains(&radius_nm) {
                continue;
            }
            let r2 = i128::from(radius_nm) * i128::from(radius_nm);
            if !within_one_nm(r_min2.min(r2), r_min2.max(r2)) || !within_one_nm(r_max2.min(r2), r_max2.max(r2)) {
                continue;
            }
            let max_err = r_min2.abs_diff(r2).max(r_max2.abs_diff(r2));
            let key = (max_err, x_nm, y_nm);
            if best.as_ref().is_none_or(|(best_key, _, _)| key < *best_key) {
                best = Some((key, center, radius_nm));
            }
        }
    }

    let Some((_, center, radius_nm)) = best else {
        return Err("selected drawing vertices do not lie within 1 nm of a bounded circle".into());
    };
    Ok(CircleGuide { id: drawing.id, kind: GuideKind::Drawing, center, radius_nm, guide_width_nm: 0 })
}

/// Resolve an existing circular routing guide (copper [`ArcTrack`] or circular [`Drawing`]) by UUID.
pub(crate) fn resolve_guide(view: BoardView<'_>, guide_id: Uuid) -> Result<CircleGuide, CommandError> {
    if let Some(arc) = view.arc_tracks().iter().find(|arc| arc.id == guide_id) {
        let r2 = arc.radius_squared_nm2().map_err(CommandError::InvalidParams)?;
        let radius_nm =
            i64::try_from(nearest_isqrt(r2.unsigned_abs())).map_err(|_| CommandError::InvalidParams("guide arc radius is out of bounds".into()))?;
        if !(1..=MAX_RADIUS_NM).contains(&radius_nm) {
            return Err(CommandError::InvalidParams("guide arc radius is out of bounds".into()));
        }
        return Ok(CircleGuide { id: arc.id, kind: GuideKind::ArcTrack, center: arc.center, radius_nm, guide_width_nm: arc.width_nm });
    }
    if let Some(drawing) = view.drawings().into_iter().find(|drawing| drawing.id == guide_id) {
        return circle_from_drawing(&drawing).map_err(CommandError::InvalidParams);
    }
    Err(CommandError::NotFound("unknown circular guide; select an existing circular drawing or arc track on the board".into()))
}

/// Exact integer floor bracket `base` for one projected coordinate `c + v * target_r / sqrt(len2)`.
///
/// For any bounded coordinates and radius, `v^2 * target_r^2 <= 1.53e37 < u128::MAX`, so the
/// integer square root is exact without floating point.
fn project_axis_base(c: i128, v: i128, r2: u128, len2: u128) -> Option<i128> {
    let v_abs = v.unsigned_abs();
    let num = v_abs.checked_mul(v_abs)?.checked_mul(r2)?;
    let k = (num / len2).isqrt() as i128;
    if v >= 0 { Some(c + k) } else { Some(c - k - 1) }
}

/// Up to 4 integer lattice candidates bracketing the radial projection of `anchor` onto `(center, target_r)`.
fn radial_candidates(center: Point, anchor: Point, target_r: u128) -> Vec<(Point, u128)> {
    let vx = i128::from(anchor.x_nm) - i128::from(center.x_nm);
    let vy = i128::from(anchor.y_nm) - i128::from(center.y_nm);
    let len2 = (vx * vx + vy * vy) as u128;
    let r2 = target_r * target_r;
    let (Some(base_x), Some(base_y)) =
        (project_axis_base(i128::from(center.x_nm), vx, r2, len2), project_axis_base(i128::from(center.y_nm), vy, r2, len2))
    else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(4);
    for ox in 0..=1_i128 {
        for oy in 0..=1_i128 {
            let (Ok(x_nm), Ok(y_nm)) = (i64::try_from(base_x + ox), i64::try_from(base_y + oy)) else {
                continue;
            };
            let point = Point { x_nm, y_nm };
            if !crate::wire::valid_point(&point) {
                continue;
            }
            let px = i128::from(x_nm) - i128::from(center.x_nm);
            let py = i128::from(y_nm) - i128::from(center.y_nm);
            if vx * px + vy * py <= 0 {
                continue;
            }
            let cross_err = (vx * py - vy * px).unsigned_abs();
            out.push((point, cross_err));
        }
    }
    out
}

/// Candidate ranking key: `(max_radial_err, total_radial_err, endpoint_mismatch, angle_err, sx, sy, ex, ey)`.
type OffsetScore = (u128, u128, u128, u128, i64, i64, i64, i64);

/// Solve the concentric integer-nanometre [`ArcTrack`] around `request.guide` at `request.offset_nm`.
///
/// Computes `target_radius = guide.radius ± (offset + width / 2 + guide_width / 2)` (rounding away
/// from the guide edge by at most 0.5 nm for odd widths so requested clearance is never weakened),
/// projects `start` and `end` radially onto that circle, and selects the valid lattice pair within
/// [`ArcTrack::validate`]'s 1 nm endpoint rule that minimizes radial and angular error.
pub fn solve(request: Request) -> Result<Plan, OffsetError> {
    if request.id.is_nil()
        || request.layer.is_nil()
        || !(MIN_WIDTH_NM..=MAX_WIDTH_NM).contains(&request.width_nm)
        || !crate::wire::valid_point(&request.guide.center)
        || !crate::wire::valid_point(&request.start)
        || !crate::wire::valid_point(&request.end)
        || !(1..=MAX_RADIUS_NM).contains(&request.guide.radius_nm)
        || !(0..=MAX_RADIUS_NM).contains(&request.offset_nm)
        || !(0..=MAX_WIDTH_NM).contains(&request.guide.guide_width_nm)
    {
        return Err(OffsetError::InvalidBounds);
    }
    if request.start == request.guide.center || request.end == request.guide.center {
        return Err(OffsetError::DegenerateAnchor);
    }
    let sx = i128::from(request.start.x_nm) - i128::from(request.guide.center.x_nm);
    let sy = i128::from(request.start.y_nm) - i128::from(request.guide.center.y_nm);
    let ex = i128::from(request.end.x_nm) - i128::from(request.guide.center.x_nm);
    let ey = i128::from(request.end.y_nm) - i128::from(request.guide.center.y_nm);
    if sx * ey == sy * ex && sx * ex + sy * ey > 0 {
        return Err(OffsetError::ZeroSweep);
    }

    let shift_2x = 2 * i128::from(request.offset_nm) + i128::from(request.width_nm) + i128::from(request.guide.guide_width_nm);
    let r_guide_2x = 2 * i128::from(request.guide.radius_nm);
    let target_r = match request.side {
        OffsetSide::Outside => (r_guide_2x + shift_2x + 1) / 2,
        OffsetSide::Inside => {
            if r_guide_2x <= shift_2x {
                return Err(OffsetError::InfeasibleOffset);
            }
            (r_guide_2x - shift_2x) / 2
        }
    };
    if !(1..=i128::from(MAX_RADIUS_NM)).contains(&target_r) {
        return Err(OffsetError::InfeasibleOffset);
    }
    let target_radius_nm = target_r as i64;
    let target_r_u = target_r as u128;
    let r2 = target_r * target_r;

    let start_candidates = radial_candidates(request.guide.center, request.start, target_r_u);
    let end_candidates = radial_candidates(request.guide.center, request.end, target_r_u);
    if start_candidates.is_empty() || end_candidates.is_empty() {
        return Err(OffsetError::EndpointOutOfBounds);
    }

    let mut last_arc_error: Option<String> = None;
    let mut best: Option<(OffsetScore, Plan)> = None;
    for &(start_pt, s_ang) in &start_candidates {
        for &(end_pt, e_ang) in &end_candidates {
            let arc = ArcTrack {
                id: request.id,
                layer: request.layer,
                width_nm: request.width_nm,
                center: request.guide.center,
                start: start_pt,
                end: end_pt,
                direction: request.direction,
            };
            if let Err(reason) = arc.validate() {
                last_arc_error = Some(reason);
                continue;
            }
            let rs2 = squared_distance(request.guide.center, start_pt);
            let re2 = squared_distance(request.guide.center, end_pt);
            let err_s = rs2.abs_diff(r2);
            let err_e = re2.abs_diff(r2);
            let score = (
                err_s.max(err_e),
                err_s.saturating_add(err_e),
                rs2.abs_diff(re2),
                s_ang.saturating_add(e_ang),
                start_pt.x_nm,
                start_pt.y_nm,
                end_pt.x_nm,
                end_pt.y_nm,
            );
            let plan = Plan {
                arc,
                guide: request.guide,
                side: request.side,
                requested_offset_nm: request.offset_nm,
                target_radius_nm,
                stored_radius_squared_nm2: rs2,
                exact_radius: rs2 == r2 && re2 == r2,
            };
            if best.as_ref().is_none_or(|(best_score, _)| score < *best_score) {
                best = Some((score, plan));
            }
        }
    }

    if let Some((_, plan)) = best {
        return Ok(plan);
    }
    Err(OffsetError::InvalidArc(last_arc_error.unwrap_or_else(|| "no valid integer offset arc endpoints found".into())))
}

/// Parse one typed command parameter, reporting serde's message as invalid input.
fn field<T: serde::de::DeserializeOwned>(params: &Value, name: &str) -> Result<T, CommandError> {
    serde_json::from_value(params[name].clone()).map_err(|error| CommandError::InvalidParams(format!("{name}: {error}")))
}

impl Session {
    /// Route one circular copper arc concentric with a selected circular guide at a requested edge
    /// clearance and store it in `board.arcs`.
    ///
    /// Width defaults to the board's effective preferred track width and cannot weaken the board's
    /// minimum track width. `dry_run: true` runs the same geometry and document-budget checks and
    /// returns the full before/after diff without changing revision or undo history. Apply is one
    /// undo step. Conductive consumers continue to refuse arc-bearing boards per `board::arc`.
    pub(crate) fn route_offset_arc(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.validate_project_command(ROUTE_OFFSET_ARC, params)?;
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        if !project.board.teardrops.is_empty() {
            return Err(CommandError::Unavailable(super::super::teardrop::UNSUPPORTED.into()));
        }
        let id: Uuid = field(params, "id")?;
        let layer: Uuid = field(params, "layer")?;
        let guide_id: Uuid = field(params, "guide")?;
        let side: OffsetSide = field(params, "side")?;
        let offset_nm: i64 = field(params, "offset_nm")?;
        let start: Point = field(params, "start")?;
        let end: Point = field(params, "end")?;
        let direction: Direction = field(params, "direction")?;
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
        let guide = resolve_guide(view, guide_id)?;
        let plan = solve(Request { id, layer, width_nm, guide, side, offset_nm, start, end, direction })
            .map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        if let Some(mut blocker) = super::width_blocker(width_nm, plan.target_radius_nm) {
            blocker["guide"] = json!(plan.guide.id);
            blocker["requested_offset_nm"] = json!(plan.requested_offset_nm);
            return Ok(super::blocked(self.revision(), "offset_arc", target.board, blocker, dry_run));
        }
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
            "offset_arc": {
                "board": target.board,
                "status": "routed",
                "guide": plan.guide.id,
                "guide_kind": plan.guide.kind,
                "guide_radius_nm": plan.guide.radius_nm,
                "side": plan.side,
                "requested_offset_nm": plan.requested_offset_nm,
                "target_radius_nm": plan.target_radius_nm,
                "stored_radius_nm": plan.stored_radius_nm(),
                "stored_radius_squared_nm2": plan.stored_radius_squared_nm2.to_string(),
                "exact_radius": plan.exact_radius,
                "arc": plan.arc,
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
