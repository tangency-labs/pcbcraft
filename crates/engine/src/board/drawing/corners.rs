//! Corner treatments (chamfer, extensible to fillet) for closed board outline drawings.
//!
//! Every corner edit validates atomically before mutating the project, returns exact preview
//! geometry under `dry_run: true`, and commits ordinary straight outline segments as one undo step.

use super::{Drawing, Drawings, MAX_FILLED_POINTS, MAX_POINTS};
use crate::{
    CommandError, Project, Session,
    board::{setup::LayerPurpose, view::BoardView},
    schematic::{MAX_CENTER_NM, Point},
};
use pcbcraft_geometry::substrate::{BoardPoint, OutlinePath, outline_contours};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Edit corners of a closed outline drawing using a corner style and size.
pub const EDIT_OUTLINE_CORNERS: &str = "pcb.edit_outline_corners";

/// Corner treatment style accepted by [`EDIT_OUTLINE_CORNERS`]. Designed as an enum so future
/// corner styles (such as fillet) extend the same command without adding parallel commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CornerStyle {
    /// Replace each chosen corner with a straight diagonal cut at `size_nm` along both adjoining edges.
    Chamfer,
}

impl CornerStyle {
    /// Stable wire name of this corner style.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chamfer => "chamfer",
        }
    }

    /// Parse a wire corner style name.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "chamfer" => Some(Self::Chamfer),
            _ => None,
        }
    }
}

/// Classification of one vertex on a closed polygon with respect to corner editing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CornerKind {
    /// Two non-collinear straight edges meet at this vertex.
    StraightCorner,
    /// Adjacent straight edges continue in the same direction (180 degrees).
    Collinear,
    /// Adjacent straight edges double back on themselves (0 degrees) or degenerate to zero length.
    Reversal,
}

/// Exact computed plan for editing corners on one closed drawing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OutlineCornerPlan {
    /// Addressed drawing UUID.
    pub drawing: Uuid,
    /// Corner treatment style applied.
    pub style: CornerStyle,
    /// Distance in integer nanometres along each adjoining edge.
    pub size_nm: i64,
    /// Canonical ascending 0-based corner indices edited on `before`.
    pub corners: Vec<usize>,
    /// Vertices before the edit.
    pub before: Vec<Point>,
    /// Vertices after the edit.
    pub after: Vec<Point>,
}

/// Classify vertex `index` on closed polygon `points`.
fn classify_corner(points: &[Point], index: usize) -> CornerKind {
    let n = points.len();
    let prev = points[(index + n - 1) % n];
    let curr = points[index];
    let next = points[(index + 1) % n];
    let v1x = i128::from(curr.x_nm) - i128::from(prev.x_nm);
    let v1y = i128::from(curr.y_nm) - i128::from(prev.y_nm);
    let v2x = i128::from(next.x_nm) - i128::from(curr.x_nm);
    let v2y = i128::from(next.y_nm) - i128::from(curr.y_nm);
    let cross = v1x * v2y - v1y * v2x;
    if cross != 0 {
        return CornerKind::StraightCorner;
    }
    let dot = v1x * v2x + v1y * v2y;
    if dot > 0 { CornerKind::Collinear } else { CornerKind::Reversal }
}

/// Return all 0-based corner vertex indices of `drawing` that lie between two meeting straight
/// edges. Open drawings, text drawings and degenerate polygons have no eligible corners.
pub fn eligible_corners(drawing: &Drawing) -> Vec<usize> {
    if !drawing.closed || drawing.text.is_some() || drawing.points.len() < 3 {
        return Vec::new();
    }
    (0..drawing.points.len()).filter(|&index| classify_corner(&drawing.points, index) == CornerKind::StraightCorner).collect()
}

/// Format a non-empty sorted slice of corner indices for refusal messages.
fn format_corners(corners: &[usize]) -> String {
    match corners {
        [only] => format!("corner {only}"),
        [first, second] => format!("corners {first} and {second}"),
        many => {
            let list: Vec<String> = many.iter().map(ToString::to_string).collect();
            format!("corners {}", list.join(", "))
        }
    }
}

/// Move `size_nm` from `from` toward `toward`. Axis-aligned edges stay exact in integer
/// nanometres; diagonal edges round to the nearest nanometre within coordinate bounds.
fn offset_along_edge(from: Point, toward: Point, size_nm: i64) -> Option<Point> {
    if size_nm <= 0 {
        return None;
    }
    let dx = i128::from(toward.x_nm) - i128::from(from.x_nm);
    let dy = i128::from(toward.y_nm) - i128::from(from.y_nm);
    let (nx, ny) = if dx == 0 && dy != 0 {
        let step = if dy > 0 { i128::from(size_nm) } else { -i128::from(size_nm) };
        (i128::from(from.x_nm), i128::from(from.y_nm) + step)
    } else if dy == 0 && dx != 0 {
        let step = if dx > 0 { i128::from(size_nm) } else { -i128::from(size_nm) };
        (i128::from(from.x_nm) + step, i128::from(from.y_nm))
    } else {
        let len = (dx as f64).hypot(dy as f64);
        if !len.is_finite() || len <= 0.0 {
            return None;
        }
        let scale = (size_nm as f64) / len;
        let ox = ((dx as f64) * scale).round();
        let oy = ((dy as f64) * scale).round();
        if !ox.is_finite() || !oy.is_finite() {
            return None;
        }
        (i128::from(from.x_nm) + ox as i128, i128::from(from.y_nm) + oy as i128)
    };
    let limit = i128::from(MAX_CENTER_NM);
    if nx < -limit || nx > limit || ny < -limit || ny > limit {
        return None;
    }
    Some(Point { x_nm: nx as i64, y_nm: ny as i64 })
}

/// Convert engine points to geometry substrate points for contour validation.
fn to_outline_path(points: &[Point]) -> OutlinePath {
    OutlinePath { points: points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect(), closed: true }
}

/// Resolve and validate the target corner indices for a closed drawing.
fn resolve_corners(drawing_id: Uuid, points: &[Point], requested: Option<&[usize]>) -> Result<Vec<usize>, CommandError> {
    let n = points.len();
    let kinds: Vec<CornerKind> = (0..n).map(|index| classify_corner(points, index)).collect();
    match requested {
        Some(list) => {
            if list.is_empty() {
                return Err(CommandError::InvalidParams("Select at least one corner to edit.".into()));
            }
            let mut selected = BTreeSet::new();
            for &index in list {
                if index >= n {
                    return Err(CommandError::InvalidParams(format!(
                        "Corner {index} does not exist on drawing {drawing_id} (outline has {n} vertices)."
                    )));
                }
                if !selected.insert(index) {
                    return Err(CommandError::InvalidParams(format!("Corner {index} is listed more than once.")));
                }
                match kinds[index] {
                    CornerKind::StraightCorner => {}
                    CornerKind::Collinear => {
                        return Err(CommandError::InvalidParams(format!(
                            "Corner {index} is not between two straight edges (adjacent edges are collinear)."
                        )));
                    }
                    CornerKind::Reversal => {
                        return Err(CommandError::InvalidParams(format!(
                            "Corner {index} is not between two straight edges (adjacent edges double back)."
                        )));
                    }
                }
            }
            Ok(selected.into_iter().collect())
        }
        None => {
            if let Some(index) = kinds.iter().position(|kind| *kind == CornerKind::Reversal) {
                return Err(CommandError::InvalidParams(format!(
                    "Corner {index} is not between two straight edges (adjacent edges double back)."
                )));
            }
            let selected: Vec<usize> = kinds.iter().enumerate().filter_map(|(i, k)| (*k == CornerKind::StraightCorner).then_some(i)).collect();
            if selected.is_empty() {
                return Err(CommandError::InvalidParams(format!("Outline drawing {drawing_id} has no corners between two straight edges.")));
            }
            Ok(selected)
        }
    }
}

/// Compute chamfered vertices for `selected` corners on closed polygon `points`, refusing
/// atomically and naming the offending corner(s) whenever any chamfer fails to fit or overlaps.
fn compute_chamfer_points(points: &[Point], selected: &[usize], size_nm: i64) -> Result<Vec<Point>, CommandError> {
    let n = points.len();
    let selected_set: BTreeSet<usize> = selected.iter().copied().collect();
    let d = i128::from(size_nm);
    let d_sq = d * d;
    let four_d_sq = 4 * d_sq;

    // 1. Exact integer edge-length and overlap checks before any rounding.
    for a in 0..n {
        let b = (a + 1) % n;
        let a_sel = selected_set.contains(&a);
        let b_sel = selected_set.contains(&b);
        if !a_sel && !b_sel {
            continue;
        }
        let dx = i128::from(points[b].x_nm) - i128::from(points[a].x_nm);
        let dy = i128::from(points[b].y_nm) - i128::from(points[a].y_nm);
        let len_sq = dx * dx + dy * dy;
        if a_sel && b_sel {
            if four_d_sq >= len_sq {
                return Err(CommandError::InvalidParams(format!(
                    "Chamfer distance does not fit on edge between corner {a} and corner {b}: two chamfers on this edge would overlap."
                )));
            }
        } else if a_sel {
            if d_sq >= len_sq {
                return Err(CommandError::InvalidParams(format!(
                    "Chamfer distance does not fit at corner {a}: distance is not shorter than the adjoining edge to corner {b}."
                )));
            }
        } else if d_sq >= len_sq {
            return Err(CommandError::InvalidParams(format!(
                "Chamfer distance does not fit at corner {b}: distance is not shorter than the adjoining edge from corner {a}."
            )));
        }
    }

    // 2. Compute exact/rounded chamfer start and end vertices per chosen corner.
    let mut cuts: BTreeMap<usize, (Point, Point)> = BTreeMap::new();
    for &index in selected {
        let prev = points[(index + n - 1) % n];
        let curr = points[index];
        let next = points[(index + 1) % n];
        let start = offset_along_edge(curr, prev, size_nm)
            .ok_or_else(|| CommandError::InvalidParams(format!("Chamfer distance at corner {index} exceeds coordinate bounds.")))?;
        let end = offset_along_edge(curr, next, size_nm)
            .ok_or_else(|| CommandError::InvalidParams(format!("Chamfer distance at corner {index} exceeds coordinate bounds.")))?;
        if start == curr || end == curr || start == prev || end == next || start == end {
            return Err(CommandError::InvalidParams(format!(
                "Chamfer distance does not fit at corner {index}: resulting cut collapses on an adjoining edge."
            )));
        }
        cuts.insert(index, (start, end));
    }

    // 3. Verify that rounded endpoints on shared chamfered edges keep strictly positive remaining edge length.
    for a in 0..n {
        let b = (a + 1) % n;
        if let (Some(&(_, out_a)), Some(&(in_b, _))) = (cuts.get(&a), cuts.get(&b)) {
            let ex = i128::from(points[b].x_nm) - i128::from(points[a].x_nm);
            let ey = i128::from(points[b].y_nm) - i128::from(points[a].y_nm);
            let rx = i128::from(in_b.x_nm) - i128::from(out_a.x_nm);
            let ry = i128::from(in_b.y_nm) - i128::from(out_a.y_nm);
            if rx * ex + ry * ey <= 0 {
                return Err(CommandError::InvalidParams(format!(
                    "Chamfer distance does not fit on edge between corner {a} and corner {b}: two chamfers on this edge would overlap."
                )));
            }
        }
    }

    // 4. Assemble the replacement straight-segment vertex loop.
    let mut after = Vec::with_capacity(n + selected.len());
    for (index, &point) in points.iter().enumerate() {
        if let Some(&(start, end)) = cuts.get(&index) {
            after.push(start);
            after.push(end);
        } else {
            after.push(point);
        }
    }
    Ok(after)
}

/// Validate and compute an outline corner edit plan against `view` without mutating any project.
pub(crate) fn plan_outline_corners(
    project: &Project,
    view: BoardView<'_>,
    drawing_id: Uuid,
    style: CornerStyle,
    size_nm: i64,
    corners: Option<&[usize]>,
) -> Result<(OutlineCornerPlan, Drawings), CommandError> {
    if !(1..=MAX_CENTER_NM).contains(&size_nm) {
        return Err(CommandError::InvalidParams(format!("Chamfer distance must be between 1 and {MAX_CENTER_NM} nm.")));
    }
    let mut data = Drawings::capture(view);
    let item_index = data
        .items
        .iter()
        .position(|item| item.id == drawing_id)
        .ok_or_else(|| CommandError::NotFound(format!("Unknown board drawing {drawing_id}.")))?;
    let drawing = &data.items[item_index];
    if drawing.text.is_some() {
        return Err(CommandError::InvalidParams(format!("Text drawing {drawing_id} is not a closed outline chain.")));
    }
    if !drawing.closed || drawing.points.len() < 3 {
        return Err(CommandError::InvalidParams(format!(
            "Outline drawing {drawing_id} is not a closed chain; close the outline before chamfering corners."
        )));
    }
    let before = drawing.points.clone();
    let selected = resolve_corners(drawing_id, &before, corners)?;
    let after = match style {
        CornerStyle::Chamfer => compute_chamfer_points(&before, &selected, size_nm)?,
    };
    let max_points = if drawing.filled { MAX_FILLED_POINTS } else { MAX_POINTS };
    if after.len() > max_points {
        return Err(CommandError::CapExceeded(format!(
            "Chamfering {} would produce {} vertices, exceeding the {max_points}-vertex limit.",
            format_corners(&selected),
            after.len()
        )));
    }

    // Reject self-intersecting or degenerate resulting contours.
    outline_contours(&[to_outline_path(&after)]).map_err(|error| {
        CommandError::InvalidParams(format!("Chamfer at {} would create an invalid outline: {error}", format_corners(&selected)))
    })?;

    // If this drawing is on a Board Outline layer and the board's closed outline contours were
    // mutually valid before this edit, verify the updated contour set remains mutually valid.
    let outline_layers: BTreeSet<Uuid> =
        view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id).collect();
    let is_outline_layer = outline_layers.contains(&drawing.layer);
    let before_outline_valid = is_outline_layer && {
        let paths: Vec<OutlinePath> = data
            .items
            .iter()
            .filter(|item| item.closed && item.text.is_none() && outline_layers.contains(&item.layer))
            .map(|item| to_outline_path(&item.points))
            .collect();
        outline_contours(&paths).is_ok()
    };

    data.items[item_index].points = after.clone();
    if before_outline_valid {
        let paths: Vec<OutlinePath> = data
            .items
            .iter()
            .filter(|item| item.closed && item.text.is_none() && outline_layers.contains(&item.layer))
            .map(|item| to_outline_path(&item.points))
            .collect();
        outline_contours(&paths).map_err(|error| {
            CommandError::InvalidParams(format!(
                "Chamfer at {} would conflict with another board outline or cut-out: {error}",
                format_corners(&selected)
            ))
        })?;
    }
    data.validate(project).map_err(CommandError::InvalidParams)?;

    let plan = OutlineCornerPlan { drawing: drawing_id, style, size_nm, corners: selected, before, after };
    Ok((plan, data))
}

/// Parse the optional `corners` parameter into `Option<Vec<usize>>`.
fn parse_corners_param(params: &Value) -> Result<Option<Vec<usize>>, CommandError> {
    let Some(raw) = params.get("corners") else {
        return Ok(None);
    };
    let Some(items) = raw.as_array() else {
        return Err(CommandError::InvalidParams("`corners` must be an array of 0-based corner indices.".into()));
    };
    let mut parsed = Vec::with_capacity(items.len());
    for item in items {
        let index = item
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .ok_or_else(|| CommandError::InvalidParams("`corners` entries must be non-negative integers.".into()))?;
        parsed.push(index);
    }
    Ok(Some(parsed))
}

impl Session {
    /// Preview (`dry_run: true`) or apply (`dry_run: false`) a corner edit on one closed outline
    /// drawing. Commits atomically as one undo step with no file-format change.
    pub(crate) fn edit_outline_corners(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let drawing_id: Uuid = serde_json::from_value(params["drawing"].clone())
            .map_err(|error| CommandError::InvalidParams(format!("`drawing` {error}")))?;
        let style_str =
            params["style"].as_str().ok_or_else(|| CommandError::InvalidParams("`style` must be a supported corner style string.".into()))?;
        let style = CornerStyle::parse(style_str)
            .ok_or_else(|| CommandError::InvalidParams(format!("Unsupported corner style `{style_str}`; supported: chamfer.")))?;
        let size_nm =
            params["size_nm"].as_i64().ok_or_else(|| CommandError::InvalidParams("`size_nm` must be a positive integer in nanometers.".into()))?;
        let corners = parse_corners_param(params)?;
        let dry_run = match params.get("dry_run") {
            None => false,
            Some(value) => value.as_bool().ok_or_else(|| CommandError::InvalidParams("`dry_run` must be a boolean.".into()))?,
        };
        let (plan, data) = plan_outline_corners(project, view, drawing_id, style, size_nm, corners.as_deref())?;
        let changed = plan.before != plan.after;
        if !dry_run && changed {
            let mut next = project.clone();
            let board = std::sync::Arc::make_mut(&mut next.board);
            board.outline = None;
            board.drawings = Some(data);
            self.change(next)?;
        }
        Ok(json!({
            "revision": self.revision,
            "outline_corners": {
                "drawing": plan.drawing,
                "style": plan.style.as_str(),
                "size_nm": plan.size_nm,
                "corners": plan.corners,
                "dry_run": dry_run,
                "changed": changed,
                "before": plan.before,
                "after": plan.after
            }
        }))
    }
}

#[cfg(test)]
#[path = "corners_tests.rs"]
mod tests;
