//! Numeric dimension edits for closed outline drawings: an edge length, the shape's width or
//! height, or one corner position. A drawing with arcs takes only a width or height, see `stretch`.
//!
//! Each edit keeps the vertex count and order, so edge and corner indices stay stable. It
//! validates the whole candidate before changing anything, returns the exact geometry under
//! `dry_run: true`, and commits as one undo step with no file-format change. The dimensions
//! themselves are not stored: the accepted vertices are the saved result.

use super::{
    Drawing, DrawingArc, Drawings,
    corners::{collect_other_outlines, offset_along_edge, point_in_polygon, resolve_candidate_profile, segments_intersect, to_outline_path},
};
use crate::{
    CommandError, Project, Session,
    board::{
        geometry::{ArcEdge, segment_meets_arc},
        setup::LayerPurpose,
        view::BoardView,
    },
    schematic::{MAX_CENTER_NM, Point},
};
use pcbcraft_geometry::substrate::{BoardPoint, outline_contours};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Set one dimension of a closed outline drawing by moving its vertices.
pub const SET_OUTLINE_DIMENSION: &str = "pcb.set_outline_dimension";

/// The largest length a dimension may request: the span of the board coordinate range.
pub const MAX_DIMENSION_NM: i64 = 2 * MAX_CENTER_NM;

/// Which dimension of a closed outline drawing an edit sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DimensionKind {
    /// The length of one edge, from vertex `edge` to the next vertex.
    EdgeLength,
    /// The drawing's extent along X.
    Width,
    /// The drawing's extent along Y.
    Height,
    /// The position of one vertex.
    Corner,
}

impl DimensionKind {
    /// Stable wire name of this dimension.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EdgeLength => "edge_length",
            Self::Width => "width",
            Self::Height => "height",
            Self::Corner => "corner",
        }
    }

    /// Parse a wire dimension name.
    pub fn parse(value: &str) -> Option<Self> {
        [Self::EdgeLength, Self::Width, Self::Height, Self::Corner].into_iter().find(|kind| kind.as_str() == value)
    }
}

/// Which end of a length dimension stays fixed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    /// The edge's first vertex, or the side with the smaller coordinate for width and height.
    #[default]
    Start,
    /// The edge's second vertex, or the side with the larger coordinate for width and height.
    End,
}

impl Anchor {
    /// Stable wire name of this anchor.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::End => "end",
        }
    }

    /// Parse a wire anchor name.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "start" => Some(Self::Start),
            "end" => Some(Self::End),
            _ => None,
        }
    }
}

/// One requested dimension edit on a closed drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DimensionEdit {
    /// Move the edge's free vertex along the edge's own line so the edge is `length_nm` long.
    /// Only that vertex moves; the adjoining edge beyond it changes direction.
    EdgeLength { edge: usize, length_nm: i64, anchor: Anchor },
    /// Stretch along X: every vertex strictly past the midline on the free side moves by the
    /// same amount, so features near that side keep their shape. Vertices on the midline stay.
    Width { size_nm: i64, anchor: Anchor },
    /// Stretch along Y, as for [`DimensionEdit::Width`].
    Height { size_nm: i64, anchor: Anchor },
    /// Move one vertex to an exact position.
    Corner { vertex: usize, at: Point },
}

impl DimensionEdit {
    /// The dimension this edit sets.
    pub const fn kind(self) -> DimensionKind {
        match self {
            Self::EdgeLength { .. } => DimensionKind::EdgeLength,
            Self::Width { .. } => DimensionKind::Width,
            Self::Height { .. } => DimensionKind::Height,
            Self::Corner { .. } => DimensionKind::Corner,
        }
    }
}

/// The exact result of a dimension edit on one drawing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OutlineDimensionPlan {
    /// Addressed drawing UUID.
    pub drawing: Uuid,
    /// The dimension that was set.
    pub dimension: DimensionKind,
    /// The resulting length in nanometres for length dimensions: exact for width, height and
    /// axis-aligned edges, otherwise the rounded length of the edge whose free vertex was rounded
    /// to whole nanometres. `None` for a corner position.
    pub value_nm: Option<i64>,
    /// Ascending indices of the vertices that moved.
    pub moved: Vec<usize>,
    /// Vertices before the edit.
    pub before: Vec<Point>,
    /// Vertices after the edit; same count and order as `before`.
    pub after: Vec<Point>,
    /// The arc edges after the edit, each with its radius unchanged. Empty for straight outlines.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub arcs: Vec<DrawingArc>,
}

impl BoardView<'_> {
    /// Validate an outline edit against this board using the same planner as the command,
    /// including outline-tied plane checks. No project data, revision or undo history changes
    /// while the editor previews a value.
    pub fn preview_outline_dimension(self, drawing: Uuid, edit: DimensionEdit) -> Result<OutlineDimensionPlan, CommandError> {
        let (plan, data) = plan_outline_dimension(self.project(), self, drawing, edit)?;
        if !plan.moved.is_empty() {
            validate_tied_zones(self.project(), data)?;
        }
        Ok(plan)
    }
}

/// Build a disposable candidate project with `data` replacing the board's authored drawings.
fn candidate_with_drawings(project: &Project, data: Drawings) -> Project {
    let mut next = project.clone();
    let board = std::sync::Arc::make_mut(&mut next.board);
    board.outline = None;
    board.drawings = Some(data);
    next
}

/// Validate outline-tied plane synchronization on a disposable candidate without mutating `project`.
fn validate_tied_zones(project: &Project, data: Drawings) -> Result<(), CommandError> {
    if !project.board.zones.iter().any(|zone| zone.outline_tie.is_some()) {
        return Ok(());
    }
    let mut next = candidate_with_drawings(project, data);
    crate::board::plane_zone::sync_tied_zones(project, &mut next)
}

/// The integer length of segment `(a, b)`, rounded to the nearest nanometre.
pub fn segment_length_nm(a: Point, b: Point) -> i64 {
    let dx = (i128::from(b.x_nm) - i128::from(a.x_nm)) as f64;
    let dy = (i128::from(b.y_nm) - i128::from(a.y_nm)) as f64;
    dx.hypot(dy).round() as i64
}

/// The drawing's extent along X (`axis` 0) or Y (`axis` 1) as `(min, max)`; `None` when empty.
pub fn extent(points: &[Point], axis: usize) -> Option<(i64, i64)> {
    let coordinate = |point: &Point| if axis == 0 { point.x_nm } else { point.y_nm };
    let first = coordinate(points.first()?);
    Some(points.iter().map(coordinate).fold((first, first), |(low, high), value| (low.min(value), high.max(value))))
}

/// Compute the vertices after `edit` on closed polygon `points` without validating the outline.
/// Refuses an out-of-range index or length, a coordinate past the board range, a degenerate
/// extent, and a stretch that would fold the outline so the requested extent is not reached.
fn compute(points: &[Point], edit: DimensionEdit) -> Result<(Vec<Point>, Option<i64>), CommandError> {
    let n = points.len();
    let length_range = 1..=MAX_DIMENSION_NM;
    let mut after = points.to_vec();
    match edit {
        DimensionEdit::EdgeLength { edge, length_nm, anchor } => {
            if edge >= n {
                return Err(CommandError::InvalidParams(format!("Edge {edge} does not exist (the outline has {n} edges).")));
            }
            if !length_range.contains(&length_nm) {
                return Err(CommandError::InvalidParams(format!("Edge length must be between 1 and {MAX_DIMENSION_NM} nm.")));
            }
            let (fixed, free) = match anchor {
                Anchor::Start => (edge, (edge + 1) % n),
                Anchor::End => ((edge + 1) % n, edge),
            };
            let moved = offset_along_edge(points[fixed], points[free], length_nm)
                .ok_or_else(|| CommandError::InvalidParams(format!("Edge {edge} at that length would leave the board coordinate range.")))?;
            after[free] = moved;
            let length = segment_length_nm(after[fixed], after[free]);
            Ok((after, Some(length)))
        }
        DimensionEdit::Width { size_nm, anchor } | DimensionEdit::Height { size_nm, anchor } => {
            let axis = usize::from(edit.kind() == DimensionKind::Height);
            let name = if axis == 0 { "Width" } else { "Height" };
            if !length_range.contains(&size_nm) {
                return Err(CommandError::InvalidParams(format!("{name} must be between 1 and {MAX_DIMENSION_NM} nm.")));
            }
            let (low, high) = extent(points, axis).ok_or_else(|| CommandError::InvalidParams("The outline has no vertices.".into()))?;
            if low == high {
                return Err(CommandError::InvalidParams(format!("{name} cannot be set on an outline with no extent along that axis.")));
            }
            // Compare doubled coordinates so the midline stays exact in integers.
            let middle = i128::from(low) + i128::from(high);
            let delta = i128::from(size_nm) - (i128::from(high) - i128::from(low));
            let limit = i128::from(MAX_CENTER_NM);
            for point in &mut after {
                let value = if axis == 0 { &mut point.x_nm } else { &mut point.y_nm };
                let doubled = 2 * i128::from(*value);
                let shift = match anchor {
                    Anchor::Start if doubled > middle => delta,
                    Anchor::End if doubled < middle => -delta,
                    _ => continue,
                };
                let next = i128::from(*value) + shift;
                if !(-limit..=limit).contains(&next) {
                    return Err(CommandError::InvalidParams(format!("{name} {size_nm} nm would leave the board coordinate range.")));
                }
                *value = next as i64;
            }
            let (new_low, new_high) = extent(&after, axis).unwrap_or((low, high));
            if i128::from(new_high) - i128::from(new_low) != i128::from(size_nm) {
                return Err(CommandError::InvalidParams(format!(
                    "{name} {size_nm} nm would fold the outline over itself; the moved side would pass the fixed half."
                )));
            }
            Ok((after, Some(size_nm)))
        }
        DimensionEdit::Corner { vertex, at } => {
            if vertex >= n {
                return Err(CommandError::InvalidParams(format!("Corner {vertex} does not exist (the outline has {n} corners).")));
            }
            if !crate::wire::valid_point(&at) {
                return Err(CommandError::InvalidParams(format!("Corner {vertex} position is outside the board coordinate range.")));
            }
            after[vertex] = at;
            Ok((after, None))
        }
    }
}

/// Indices of the edges of closed polygon `after` that differ from `before` (either endpoint moved).
fn changed_edges(before: &[Point], after: &[Point]) -> Vec<usize> {
    let n = before.len();
    (0..n).filter(|&a| before[a] != after[a] || before[(a + 1) % n] != after[(a + 1) % n]).collect()
}

/// Refuse when the edited contour would make a new contact with another outline drawing, or change
/// which contours enclose which. A changed edge must stay clear of every other outline edge the
/// original contour did not already touch, including edges of open or invalid drawings, so an
/// existing overlap (such as an L-shaped board drawn as two rectangles) can still be resized while
/// a new contact is refused. Nesting is compared for every contour that was clear before.
fn validate_against_others(before: &[Point], after: &[Point], others: &super::corners::OtherOutlines) -> Result<(), CommandError> {
    let board = |point: Point| BoardPoint([point.x_nm, point.y_nm]);
    let n = after.len();
    let original: Vec<(BoardPoint, BoardPoint)> = (0..n).map(|i| (board(before[i]), board(before[(i + 1) % n]))).collect();
    let changed: Vec<(usize, BoardPoint, BoardPoint)> =
        changed_edges(before, after).into_iter().map(|edge| (edge, board(after[edge]), board(after[(edge + 1) % n]))).collect();
    for &(c, d) in &others.edges {
        if original.iter().any(|&(a, b)| segments_intersect(a, b, c, d)) {
            continue;
        }
        if let Some(&(edge, _, _)) = changed.iter().find(|&&(_, start, end)| segments_intersect(start, end, c, d)) {
            return Err(CommandError::InvalidParams(format!(
                "Edge {edge} would touch or cross another board outline or cut-out; the outline was not changed."
            )));
        }
    }
    let before_pts = to_outline_path(before).points;
    let after_pts = to_outline_path(after).points;
    for other in &others.contours {
        if super::corners::contours_intersect(&before_pts, other) {
            continue;
        }
        if point_in_polygon(&before_pts, other[0]) != point_in_polygon(&after_pts, other[0]) {
            return Err(CommandError::InvalidParams(
                "The edit would move a cut-out or another board outline across this outline; the outline was not changed.".into(),
            ));
        }
        if point_in_polygon(other, before_pts[0]) != point_in_polygon(other, after_pts[0]) {
            return Err(CommandError::InvalidParams(
                "The edit would change which board outline encloses this one; the outline was not changed.".into(),
            ));
        }
    }
    Ok(())
}

/// Whether the straight segment `a`-`b` touches or crosses edge `index` of `drawing`, following the
/// edge's arc when it has one.
pub(in crate::board) fn meets_edge(a: Point, b: Point, drawing: &Drawing, index: usize) -> bool {
    let (start, end) = (drawing.points[index], drawing.points[(index + 1) % drawing.points.len()]);
    match drawing.arcs.iter().find(|arc| arc.edge == index) {
        Some(arc) => segment_meets_arc(a, b, ArcEdge { center: arc.center, start, end, direction: arc.direction }),
        None => {
            let board = |point: Point| BoardPoint([point.x_nm, point.y_nm]);
            segments_intersect(board(a), board(b), board(start), board(end))
        }
    }
}

/// [`validate_against_others`] for one outline drawing with arc edges, open or closed, measured
/// against the arcs themselves. Whether `curved` encloses the edited contour needs no check of its
/// own: every dimension edit keeps at least one vertex in place, so leaving or entering `curved`
/// always makes a contact.
fn validate_against_curved(before: &[Point], after: &[Point], curved: &Drawing) -> Result<(), CommandError> {
    let n = after.len();
    let changed = changed_edges(before, after);
    let mut touched = false;
    for index in 0..if curved.closed { curved.points.len() } else { curved.points.len().saturating_sub(1) } {
        if (0..n).any(|i| meets_edge(before[i], before[(i + 1) % n], curved, index)) {
            touched = true;
            continue;
        }
        if let Some(edge) = changed.iter().find(|&&i| meets_edge(after[i], after[(i + 1) % n], curved, index)) {
            return Err(CommandError::InvalidParams(format!(
                "Edge {edge} would touch or cross another board outline or cut-out; the outline was not changed."
            )));
        }
    }
    let at = BoardPoint([curved.points[0].x_nm, curved.points[0].y_nm]);
    if !touched && point_in_polygon(&to_outline_path(before).points, at) != point_in_polygon(&to_outline_path(after).points, at) {
        return Err(CommandError::InvalidParams(
            "The edit would move a cut-out or another board outline across this outline; the outline was not changed.".into(),
        ));
    }
    Ok(())
}

/// Validate and compute a dimension edit against `view` without mutating any project. Returns the
/// plan and the complete drawing set to adopt. Refuses unknown, text or open drawings, and any
/// result that collapses an edge, crosses itself or, on a Board Outline layer, conflicts with
/// another outline contour or cut-out.
pub(crate) fn plan_outline_dimension(
    project: &Project,
    view: BoardView<'_>,
    drawing_id: Uuid,
    edit: DimensionEdit,
) -> Result<(OutlineDimensionPlan, Drawings), CommandError> {
    let mut data = Drawings::capture(view);
    let index = data
        .items
        .iter()
        .position(|item| item.id == drawing_id)
        .ok_or_else(|| CommandError::NotFound(format!("Unknown board drawing {drawing_id}.")))?;
    let drawing = &data.items[index];
    if drawing.is_anchored() {
        return Err(CommandError::InvalidParams(format!("Text drawing {drawing_id} has no outline dimensions.")));
    }
    if !drawing.arcs.is_empty() {
        let (axis, size_nm, anchor) = match edit {
            DimensionEdit::Width { size_nm, anchor } => (0, size_nm, anchor),
            DimensionEdit::Height { size_nm, anchor } => (1, size_nm, anchor),
            DimensionEdit::EdgeLength { .. } | DimensionEdit::Corner { .. } => {
                return Err(CommandError::InvalidParams(format!(
                    "Outline drawing {drawing_id} has arc edges; only its width and height can be set."
                )));
            }
        };
        let next = view.preview_outline_size(drawing_id, axis, size_nm, anchor)?;
        let moved = (0..next.points.len()).filter(|&i| drawing.points[i] != next.points[i]).collect();
        let plan = OutlineDimensionPlan {
            drawing: drawing_id,
            dimension: edit.kind(),
            value_nm: Some(size_nm),
            moved,
            before: drawing.points.clone(),
            after: next.points.clone(),
            arcs: next.arcs.clone(),
        };
        data.items[index] = next;
        data.validate(project).map_err(CommandError::InvalidParams)?;
        return Ok((plan, data));
    }
    if !drawing.closed || drawing.points.len() < 3 {
        return Err(CommandError::InvalidParams(format!(
            "Outline drawing {drawing_id} is not a closed chain; close the outline before setting its dimensions."
        )));
    }
    let before = drawing.points.clone();
    let (after, value_nm) = compute(&before, edit)?;
    let moved: Vec<usize> = (0..before.len()).filter(|&i| before[i] != after[i]).collect();
    let plan = OutlineDimensionPlan { drawing: drawing_id, dimension: edit.kind(), value_nm, moved, before, after, arcs: Vec::new() };
    if plan.moved.is_empty() {
        return Ok((plan, data));
    }
    let n = plan.after.len();
    if let Some(edge) = (0..n).find(|&i| plan.after[i] == plan.after[(i + 1) % n]) {
        return Err(CommandError::InvalidParams(format!("Edge {edge} would collapse to zero length; the outline was not changed.")));
    }
    outline_contours(&[to_outline_path(&plan.after)])
        .map_err(|error| CommandError::InvalidParams(format!("The outline would cross itself or become degenerate: {error}")))?;

    let outline_layers: BTreeSet<Uuid> =
        view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id).collect();
    if outline_layers.contains(&drawing.layer) {
        // The profile and contour checks join vertices with straight lines, so drawings with arc
        // edges are left out of them and compared by their arcs below.
        let authored = |items: &[Drawing]| -> Vec<Drawing> {
            items.iter().filter(|item| item.text.is_none() && item.arcs.is_empty() && outline_layers.contains(&item.layer)).cloned().collect()
        };
        let (curved_owned, owned): (Vec<Drawing>, Vec<Drawing>) = view.footprint_outline().partition(|item| !item.arcs.is_empty());
        let before_profile_valid = resolve_candidate_profile(view, &authored(&data.items), &owned).is_ok();
        data.items[index].points.clone_from(&plan.after);
        if before_profile_valid && let Err(error) = resolve_candidate_profile(view, &authored(&data.items), &owned) {
            return Err(CommandError::InvalidParams(format!(
                "The edit would conflict with another board outline or cut-out: {error}; the outline was not changed."
            )));
        }
        let straight: Vec<Drawing> = authored(&data.items).into_iter().filter(|item| item.id != drawing_id).collect();
        let others = collect_other_outlines(&[], 0, &outline_layers, &[straight, owned].concat());
        validate_against_others(&plan.before, &plan.after, &others)?;
        let curved = data.items.iter().filter(|item| !item.arcs.is_empty() && outline_layers.contains(&item.layer));
        for other in curved.chain(&curved_owned) {
            validate_against_curved(&plan.before, &plan.after, other)?;
        }
    } else {
        data.items[index].points.clone_from(&plan.after);
    }
    data.validate(project).map_err(CommandError::InvalidParams)?;
    Ok((plan, data))
}

/// Read an optional non-negative index parameter.
fn index_param(params: &Value, name: &str) -> Result<Option<usize>, CommandError> {
    params
        .get(name)
        .map(|value| {
            value
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
                .ok_or_else(|| CommandError::InvalidParams(format!("`{name}` must be a non-negative integer.")))
        })
        .transpose()
}

/// Read an optional integer nanometre parameter.
fn nm_param(params: &Value, name: &str) -> Result<Option<i64>, CommandError> {
    params.get(name).map(|value| value.as_i64().ok_or_else(|| CommandError::InvalidParams(format!("`{name}` must be an integer.")))).transpose()
}

/// Refuse a missing parameter that the named dimension needs.
fn required<T>(value: Option<T>, name: &str, key: &str) -> Result<T, CommandError> {
    value.ok_or_else(|| CommandError::InvalidParams(format!("The {name} dimension needs `{key}`.")))
}

/// Parse the dimension parameters into one edit. Each dimension names the parameters it needs;
/// a missing one, or one that belongs to another dimension, is refused rather than ignored.
fn parse_edit(params: &Value) -> Result<DimensionEdit, CommandError> {
    let name = params["dimension"].as_str().ok_or_else(|| CommandError::InvalidParams("`dimension` must be a string.".into()))?;
    let kind = DimensionKind::parse(name)
        .ok_or_else(|| CommandError::InvalidParams(format!("Unsupported dimension `{name}`; supported: edge_length, width, height, corner.")))?;
    let allowed: &[&str] = match kind {
        DimensionKind::EdgeLength => &["edge", "value_nm", "anchor"],
        DimensionKind::Width | DimensionKind::Height => &["value_nm", "anchor"],
        DimensionKind::Corner => &["vertex", "x_nm", "y_nm"],
    };
    if let Some(extra) =
        ["edge", "vertex", "value_nm", "anchor", "x_nm", "y_nm"].into_iter().find(|key| params.get(*key).is_some() && !allowed.contains(key))
    {
        return Err(CommandError::InvalidParams(format!("`{extra}` does not apply to the {name} dimension.")));
    }
    let anchor = match params.get("anchor") {
        None => Anchor::default(),
        Some(value) => {
            value.as_str().and_then(Anchor::parse).ok_or_else(|| CommandError::InvalidParams("`anchor` must be `start` or `end`.".into()))?
        }
    };
    Ok(match kind {
        DimensionKind::EdgeLength => DimensionEdit::EdgeLength {
            edge: required(index_param(params, "edge")?, name, "edge")?,
            length_nm: required(nm_param(params, "value_nm")?, name, "value_nm")?,
            anchor,
        },
        DimensionKind::Width => DimensionEdit::Width { size_nm: required(nm_param(params, "value_nm")?, name, "value_nm")?, anchor },
        DimensionKind::Height => DimensionEdit::Height { size_nm: required(nm_param(params, "value_nm")?, name, "value_nm")?, anchor },
        DimensionKind::Corner => DimensionEdit::Corner {
            vertex: required(index_param(params, "vertex")?, name, "vertex")?,
            at: Point { x_nm: required(nm_param(params, "x_nm")?, name, "x_nm")?, y_nm: required(nm_param(params, "y_nm")?, name, "y_nm")? },
        },
    })
}

impl Session {
    /// Preview (`dry_run: true`) or apply one dimension edit on a closed outline drawing. An
    /// applied change commits as one undo step; an unchanged result or a refusal leaves revision,
    /// history and saved bytes untouched.
    pub(crate) fn set_outline_dimension(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let drawing_id: Uuid =
            serde_json::from_value(params["drawing"].clone()).map_err(|error| CommandError::InvalidParams(format!("`drawing` {error}")))?;
        let edit = parse_edit(params)?;
        let dry_run = match params.get("dry_run") {
            None => false,
            Some(value) => value.as_bool().ok_or_else(|| CommandError::InvalidParams("`dry_run` must be a boolean.".into()))?,
        };
        let (plan, data) = plan_outline_dimension(project, view, drawing_id, edit)?;
        let changed = !plan.moved.is_empty();
        if changed {
            if dry_run {
                validate_tied_zones(project, data)?;
            } else {
                self.change(candidate_with_drawings(project, data))?;
            }
        }
        let mut result = json!({
            "revision": self.revision,
            "outline_dimension": {
                "drawing": plan.drawing,
                "dimension": plan.dimension.as_str(),
                "value_nm": plan.value_nm,
                "moved": plan.moved,
                "dry_run": dry_run,
                "changed": changed,
                "before": plan.before,
                "after": plan.after
            }
        });
        if !plan.arcs.is_empty() {
            result["outline_dimension"]["arcs"] = json!(plan.arcs);
        }
        Ok(result)
    }
}

impl BoardView<'_> {
    /// Project a solved radius onto the existing pair of semicircles, keeping the centre
    /// and winding. The caller commits these points with the original arcs
    /// through the revision-checked drawing command. A Board Outline circle may not cross or
    /// jump past another outline or cutout; circles on other layers have no such neighbours.
    pub fn preview_circle_radius(self, id: Uuid, radius_nm: i64) -> Result<Drawing, String> {
        use crate::board::{circular_guide::drawing_geometry, geometry::arcs_meet};
        let mut data = Drawings::capture(self);
        let layers: BTreeSet<_> = self.layers().into_iter().filter(|l| l.purpose == LayerPurpose::Outline).map(|l| l.id).collect();
        let item = data.items.iter_mut().find(|d| d.id == id).ok_or("Select a circle.")?;
        let (center, old) = drawing_geometry(item).ok_or("Expected a circle made of two semicircles.")?;
        if !(1..=MAX_CENTER_NM).contains(&radius_nm) {
            return Err("The radius is outside the board coordinate range.".into());
        }
        for p in &mut item.points {
            *p = offset_along_edge(center, *p, radius_nm).ok_or("The circle extends beyond the board coordinate range.")?;
        }
        // A technical circle has no profile joints. If rounding a diagonal seam changed
        // its radius, put the seam on a diameter we can represent exactly instead.
        let outline = layers.contains(&item.layer);
        if !outline && crate::board::arc::squared_distance(center, item.points[0]) != i128::from(radius_nm).pow(2) {
            item.points[0] = Point { x_nm: center.x_nm + radius_nm, ..center };
            item.points[1] = Point { x_nm: center.x_nm - radius_nm, ..center };
        }
        let (_, new) = drawing_geometry(item).ok_or("The circle cannot be represented at this size.")?;
        if center.x_nm.abs().max(center.y_nm.abs()) as f64 + new > MAX_CENTER_NM as f64 {
            return Err("The circle extends beyond the board coordinate range.".into());
        }
        let candidate = item.clone();
        data.validate(self.project())?;
        if !outline {
            return Ok(candidate);
        }
        // Check both exact semicircles and reject a change of nesting even if an edit
        // jumps entirely past a neighbouring cutout without touching its final position.
        let others = data.items.iter().filter(|d| d.id != id && layers.contains(&d.layer) && !d.is_anchored());
        let owned: Vec<_> = self.footprint_outline().collect();
        for other in others.chain(&owned) {
            let n = other.points.len();
            for (i, &start) in other.points.iter().enumerate() {
                if !other.closed && i + 1 == n {
                    break;
                }
                let end = other.points[(i + 1) % n];
                let distance = ((start.x_nm - center.x_nm) as f64).hypot((start.y_nm - center.y_nm) as f64);
                let contact = candidate.arcs.iter().any(|a| {
                    let half = ArcEdge { center, start: candidate.points[a.edge], end: candidate.points[1 - a.edge], direction: a.direction };
                    match other.arcs.iter().find(|arc| arc.edge == i) {
                        Some(arc) => arcs_meet(half, ArcEdge { center: arc.center, start, end, direction: arc.direction }),
                        None => segment_meets_arc(start, end, half),
                    }
                });
                if contact || (distance < old) != (distance < new) {
                    return Err("This diameter would cross or touch another outline or cutout.".into());
                }
            }
        }
        Ok(candidate)
    }
}

impl Drawing {
    /// Return a validated centerline for one authored circular edge, including a
    /// closing edge. Use the actual sweep for picking and disposable display meshes.
    pub fn arc_geometry(&self, arc: &super::DrawingArc) -> Result<crate::board::arc::geometry::ArcGeometry, String> {
        let start = *self.points.get(arc.edge).ok_or("Missing arc start.")?;
        let end = *self.points.get(arc.edge + 1).or_else(|| self.points.first().filter(|_| self.closed)).ok_or("Missing arc end.")?;
        crate::board::arc::geometry::ArcGeometry::from_edge(ArcEdge { center: arc.center, start, end, direction: arc.direction })
    }

    /// The analytic stroke of a standalone arc, excluding closed circles and compound paths.
    pub fn single_arc(&self) -> Option<crate::board::arc::geometry::ArcGeometry> {
        if self.closed || self.points.len() != 2 || self.arcs.len() != 1 {
            return None;
        }
        self.arc_geometry(&self.arcs[0]).ok()
    }

    /// Validate the solver's rounded endpoints under the same model rules as SET_DRAWING.
    pub fn with_segment_ends(&self, edge: usize, ends: [Point; 2]) -> Result<Self, String> {
        if self.closed || self.is_anchored() || (!self.arcs.is_empty() && self.single_arc().is_none()) {
            return Err("Select an individual line or arc.".into());
        }
        let mut next = self.clone();
        next.points.get_mut(edge..).and_then(|rest| rest.get_mut(..2)).ok_or("Missing segment.")?.copy_from_slice(&ends);
        next.validate()?;
        Ok(next)
    }
}

#[cfg(test)]
#[path = "dimensions_tests.rs"]
mod tests;
