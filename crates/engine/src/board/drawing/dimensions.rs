//! Numeric dimension edits for closed outline drawings: an edge length, the shape's width or
//! height, or one corner position.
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
        arc::geometry::ArcGeometry,
        drc::{ContourEdge, contour_edge_crossings, contour_edges_meet},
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
    /// Updated circular-arc edges when resizing a rounded rectangle; empty for straight outlines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arcs: Vec<DrawingArc>,
}

/// One of the four axis-aligned sides of a rounded rectangle outline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoundedRectSide {
    Left,
    Right,
    Top,
    Bottom,
}

/// Corner geometry for one of the four corners of a [`RoundedRect`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RoundedRectCorner {
    /// Unrounded corner at one vertex of the outline.
    Sharp { vertex: usize },
    /// Quarter-circle tangent fillet arc at one corner of the outline.
    Rounded { arc_index: usize, start_vertex: usize, end_vertex: usize, rx_nm: i64, ry_nm: i64 },
}

impl RoundedRectCorner {
    /// Horizontal setback consumed by this corner along the top or bottom side.
    fn rx_nm(self) -> i64 {
        match self {
            Self::Sharp { .. } => 0,
            Self::Rounded { rx_nm, .. } => rx_nm,
        }
    }

    /// Vertical setback consumed by this corner along the left or right side.
    fn ry_nm(self) -> i64 {
        match self {
            Self::Sharp { .. } => 0,
            Self::Rounded { ry_nm, .. } => ry_nm,
        }
    }
}

/// A closed axis-aligned rectangle with one to four convex tangent 90° corner arcs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundedRect {
    x_min: i64,
    x_max: i64,
    y_min: i64,
    y_max: i64,
    /// Straight edge indices in `[Left, Right, Top, Bottom]` order.
    sides: [usize; 4],
    /// Corner records in `[TopLeft, TopRight, BottomRight, BottomLeft]` order.
    corners: [RoundedRectCorner; 4],
}

/// Grid tolerance in nanometres when recognizing axis-aligned rounded-rectangle edges and arcs.
const ROUNDED_RECT_TOL_NM: i64 = 2;

/// Format a nanometre length in millimetres without trailing fractional zeroes for refusal text.
fn format_mm_nm(nm: i64) -> String {
    let sign = if nm < 0 { "-" } else { "" };
    let abs = nm.unsigned_abs();
    let whole = abs / 1_000_000;
    let frac = abs % 1_000_000;
    if frac == 0 {
        format!("{sign}{whole} mm")
    } else {
        let mut s = format!("{frac:06}");
        while s.ends_with('0') {
            s.pop();
        }
        format!("{sign}{whole}.{s} mm")
    }
}

/// Map `(is_right, is_bottom)` to a `[TopLeft, TopRight, BottomRight, BottomLeft]` corner slot.
fn corner_slot(is_right: bool, is_bottom: bool) -> usize {
    match (is_right, is_bottom) {
        (false, false) => 0,
        (true, false) => 1,
        (true, true) => 2,
        (false, true) => 3,
    }
}

/// Recognize a closed axis-aligned rectangle whose corners have one to four convex tangent 90°
/// arcs. Returns `None` for straight outlines, open paths, circles, D-shapes, concave cutouts, or
/// non-rectangular curved outlines.
pub fn rounded_rect(drawing: &Drawing) -> Option<RoundedRect> {
    let n = drawing.points.len();
    if !drawing.closed || drawing.arcs.is_empty() || drawing.is_anchored() || drawing.arcs.len() > 4 || n != 4 + drawing.arcs.len() {
        return None;
    }
    let (x_min, x_max) = extent(&drawing.points, 0)?;
    let (y_min, y_max) = extent(&drawing.points, 1)?;
    if x_max <= x_min || y_max <= y_min {
        return None;
    }
    let near = |a: i64, b: i64| (a - b).abs() <= ROUNDED_RECT_TOL_NM;
    let classify_bound = |coord: i64, min: i64, max: i64| -> Option<bool> {
        if coord == min {
            Some(false)
        } else if coord == max {
            Some(true)
        } else {
            let d_min = (coord - min).abs();
            let d_max = (coord - max).abs();
            if d_min <= ROUNDED_RECT_TOL_NM && d_min <= d_max {
                Some(false)
            } else if d_max <= ROUNDED_RECT_TOL_NM {
                Some(true)
            } else {
                None
            }
        }
    };
    let mut sides: [Option<usize>; 4] = [None; 4];
    let mut corners: [Option<RoundedRectCorner>; 4] = [None; 4];
    let mut arc_vertices = [false; 8];
    for i in 0..n {
        let next = (i + 1) % n;
        let (a, b) = (drawing.points[i], drawing.points[next]);
        if let Ok(arc_index) = drawing.arcs.binary_search_by_key(&i, |arc| arc.edge) {
            let arc = drawing.arcs[arc_index];
            let geom = drawing.arc_geometry(&arc).ok()?;
            if (geom.sweep() - std::f64::consts::FRAC_PI_2).abs() > 1e-2 {
                return None;
            }
            // Identify which endpoint sits on a horizontal boundary (x == cx) and which on a
            // vertical boundary (y == cy). Try exact matches before the 2 nm tolerance fallback so
            // small valid rounded rectangles remain unambiguous.
            let assign_error = |h: Point, v: Point, tol: i64| -> Option<i64> {
                let hy = (h.y_nm - y_min).abs().min((h.y_nm - y_max).abs());
                let hx = (h.x_nm - arc.center.x_nm).abs();
                let vx = (v.x_nm - x_min).abs().min((v.x_nm - x_max).abs());
                let vy = (v.y_nm - arc.center.y_nm).abs();
                (hy <= tol && hx <= tol && vx <= tol && vy <= tol).then_some(hy + hx + vx + vy)
            };
            let match_endpoints = |tol: i64| match (assign_error(a, b, tol), assign_error(b, a, tol)) {
                (Some(e_ab), Some(e_ba)) => Some(if e_ab <= e_ba { (a, b) } else { (b, a) }),
                (Some(_), None) => Some((a, b)),
                (None, Some(_)) => Some((b, a)),
                (None, None) => None,
            };
            let (h_pt, v_pt) = match_endpoints(0).or_else(|| match_endpoints(ROUNDED_RECT_TOL_NM))?;
            let is_right = classify_bound(v_pt.x_nm, x_min, x_max)?;
            let is_bottom = classify_bound(h_pt.y_nm, y_min, y_max)?;
            let x_side = if is_right { x_max } else { x_min };
            let y_side = if is_bottom { y_max } else { y_min };
            let rx_nm = (x_side - arc.center.x_nm).abs();
            let ry_nm = (y_side - arc.center.y_nm).abs();
            if rx_nm <= 0 || ry_nm <= 0 || (rx_nm - ry_nm).abs() > ROUNDED_RECT_TOL_NM {
                return None;
            }
            if (is_right && arc.center.x_nm >= x_max)
                || (!is_right && arc.center.x_nm <= x_min)
                || (is_bottom && arc.center.y_nm >= y_max)
                || (!is_bottom && arc.center.y_nm <= y_min)
            {
                return None;
            }
            // Reject concave fillets and 270° arcs: a convex corner arc's midpoint sits strictly
            // in the quadrant between its center and the virtual outer rectangle corner.
            let mid = geom.midpoint();
            if (mid.x_nm - arc.center.x_nm).signum() != (x_side - arc.center.x_nm).signum()
                || (mid.y_nm - arc.center.y_nm).signum() != (y_side - arc.center.y_nm).signum()
            {
                return None;
            }
            let slot = corner_slot(is_right, is_bottom);
            if corners[slot].is_some() {
                return None;
            }
            corners[slot] = Some(RoundedRectCorner::Rounded { arc_index, start_vertex: i, end_vertex: next, rx_nm, ry_nm });
            arc_vertices[i] = true;
            arc_vertices[next] = true;
        } else {
            let side_slot = if a.x_nm == x_min && b.x_nm == x_min && a.y_nm != b.y_nm {
                0
            } else if a.x_nm == x_max && b.x_nm == x_max && a.y_nm != b.y_nm {
                1
            } else if a.y_nm == y_min && b.y_nm == y_min && a.x_nm != b.x_nm {
                2
            } else if a.y_nm == y_max && b.y_nm == y_max && a.x_nm != b.x_nm {
                3
            } else if near(a.x_nm, x_min) && near(b.x_nm, x_min) && a.y_nm != b.y_nm {
                0
            } else if near(a.x_nm, x_max) && near(b.x_nm, x_max) && a.y_nm != b.y_nm {
                1
            } else if near(a.y_nm, y_min) && near(b.y_nm, y_min) && a.x_nm != b.x_nm {
                2
            } else if near(a.y_nm, y_max) && near(b.y_nm, y_max) && a.x_nm != b.x_nm {
                3
            } else {
                return None;
            };
            if sides[side_slot].is_some() {
                return None;
            }
            sides[side_slot] = Some(i);
        }
    }
    let sides = [sides[0]?, sides[1]?, sides[2]?, sides[3]?];
    for (v, &p) in drawing.points.iter().enumerate() {
        if arc_vertices[v] {
            continue;
        }
        let is_right = classify_bound(p.x_nm, x_min, x_max)?;
        let is_bottom = classify_bound(p.y_nm, y_min, y_max)?;
        let slot = corner_slot(is_right, is_bottom);
        if corners[slot].is_some() {
            return None;
        }
        corners[slot] = Some(RoundedRectCorner::Sharp { vertex: v });
    }
    Some(RoundedRect { x_min, x_max, y_min, y_max, sides, corners: [corners[0]?, corners[1]?, corners[2]?, corners[3]?] })
}

impl RoundedRect {
    /// Return which side of the rectangle `edge` lies on, or `None` for a corner arc edge.
    pub fn side_of_edge(&self, edge: usize) -> Option<RoundedRectSide> {
        [
            (self.sides[0], RoundedRectSide::Left),
            (self.sides[1], RoundedRectSide::Right),
            (self.sides[2], RoundedRectSide::Top),
            (self.sides[3], RoundedRectSide::Bottom),
        ]
        .into_iter()
        .find_map(|(index, side)| (index == edge).then_some(side))
    }

    /// Return the fixed coordinate of the side opposite `side` (the anchor edge that stays put).
    pub fn fixed_coord(&self, side: RoundedRectSide) -> i64 {
        match side {
            RoundedRectSide::Right => self.x_min,
            RoundedRectSide::Left => self.x_max,
            RoundedRectSide::Bottom => self.y_min,
            RoundedRectSide::Top => self.y_max,
        }
    }

    /// Return the current coordinate of `side` along its resize axis.
    pub fn moving_coord(&self, side: RoundedRectSide) -> i64 {
        match side {
            RoundedRectSide::Right => self.x_max,
            RoundedRectSide::Left => self.x_min,
            RoundedRectSide::Bottom => self.y_max,
            RoundedRectSide::Top => self.y_min,
        }
    }

    /// Build the width or height [`DimensionEdit`] corresponding to dragging `side` to `target`
    /// while holding the opposite side at `fixed_nm`.
    pub fn resize_edit(side: RoundedRectSide, fixed_nm: i64, target: Point) -> DimensionEdit {
        match side {
            RoundedRectSide::Right => DimensionEdit::Width { size_nm: target.x_nm.saturating_sub(fixed_nm), anchor: Anchor::Start },
            RoundedRectSide::Left => DimensionEdit::Width { size_nm: fixed_nm.saturating_sub(target.x_nm), anchor: Anchor::End },
            RoundedRectSide::Bottom => DimensionEdit::Height { size_nm: target.y_nm.saturating_sub(fixed_nm), anchor: Anchor::Start },
            RoundedRectSide::Top => DimensionEdit::Height { size_nm: fixed_nm.saturating_sub(target.y_nm), anchor: Anchor::End },
        }
    }

    /// Return the wire parameters `(dimension, anchor, value_nm)` for a drag of `side` to `target`.
    pub fn command_params(side: RoundedRectSide, fixed_nm: i64, target: Point) -> (&'static str, &'static str, i64) {
        match Self::resize_edit(side, fixed_nm, target) {
            DimensionEdit::Width { size_nm, anchor } => ("width", anchor.as_str(), size_nm),
            DimensionEdit::Height { size_nm, anchor } => ("height", anchor.as_str(), size_nm),
            DimensionEdit::EdgeLength { .. } | DimensionEdit::Corner { .. } => ("width", "start", 0),
        }
    }

    /// Translate the moving side's sharp vertices and rounded corner arcs rigidly to achieve
    /// `edit`, keeping every arc radius and tangent join intact. Refuses sizes too small for the
    /// corner radii or outside the board coordinate range.
    fn compute(&self, drawing: &Drawing, edit: DimensionEdit) -> Result<(Vec<Point>, Vec<DrawingArc>, i64), CommandError> {
        let (is_y, name, size_nm, anchor) = match edit {
            DimensionEdit::Width { size_nm, anchor } => (false, "Width", size_nm, anchor),
            DimensionEdit::Height { size_nm, anchor } => (true, "Height", size_nm, anchor),
            DimensionEdit::EdgeLength { .. } | DimensionEdit::Corner { .. } => {
                return Err(CommandError::InvalidParams(format!(
                    "Outline drawing {} has arc edges; edge length and corner edits support only straight edges.",
                    drawing.id
                )));
            }
        };
        let min_span = if !is_y {
            (self.corners[0].rx_nm() + self.corners[1].rx_nm()).max(self.corners[3].rx_nm() + self.corners[2].rx_nm())
        } else {
            (self.corners[0].ry_nm() + self.corners[3].ry_nm()).max(self.corners[1].ry_nm() + self.corners[2].ry_nm())
        };
        if size_nm <= min_span {
            return Err(CommandError::InvalidParams(format!(
                "{name} {} cannot fit the existing corner radii (needs more than {}); the outline was not changed.",
                format_mm_nm(size_nm),
                format_mm_nm(min_span)
            )));
        }
        if size_nm > MAX_DIMENSION_NM {
            return Err(CommandError::InvalidParams(format!("{name} must be between 1 and {MAX_DIMENSION_NM} nm.")));
        }
        let current = if !is_y { i128::from(self.x_max) - i128::from(self.x_min) } else { i128::from(self.y_max) - i128::from(self.y_min) };
        let delta = i128::from(size_nm) - current;
        let (moving_slots, shift) = match (is_y, anchor) {
            (false, Anchor::Start) => ([1usize, 2usize], delta),
            (false, Anchor::End) => ([0usize, 3usize], -delta),
            (true, Anchor::Start) => ([3usize, 2usize], delta),
            (true, Anchor::End) => ([0usize, 1usize], -delta),
        };
        let limit = i128::from(MAX_CENTER_NM);
        let shift_coord = |coord: i64| -> Result<i64, CommandError> {
            let next = i128::from(coord) + shift;
            if !(-limit..=limit).contains(&next) {
                return Err(CommandError::InvalidParams(format!("{name} {size_nm} nm would leave the board coordinate range.")));
            }
            Ok(next as i64)
        };
        let mut after_points = drawing.points.clone();
        let mut after_arcs = drawing.arcs.clone();
        let shift_point = |point: &mut Point| -> Result<(), CommandError> {
            if !is_y {
                point.x_nm = shift_coord(point.x_nm)?;
            } else {
                point.y_nm = shift_coord(point.y_nm)?;
            }
            Ok(())
        };
        for slot in moving_slots {
            match self.corners[slot] {
                RoundedRectCorner::Sharp { vertex } => shift_point(&mut after_points[vertex])?,
                RoundedRectCorner::Rounded { arc_index, start_vertex, end_vertex, .. } => {
                    shift_point(&mut after_points[start_vertex])?;
                    shift_point(&mut after_points[end_vertex])?;
                    shift_point(&mut after_arcs[arc_index].center)?;
                }
            }
        }
        Ok((after_points, after_arcs, size_nm))
    }
}

/// Convert a drawing's straight and circular edges into DRC contour edges for exact arc checks.
fn contour_edges(drawing: &Drawing) -> Vec<ContourEdge> {
    let n = drawing.points.len();
    let count = if drawing.closed { n } else { n.saturating_sub(1) };
    (0..count)
        .map(|i| {
            let (start, end) = (drawing.points[i], drawing.points[(i + 1) % n]);
            match drawing.arcs.binary_search_by_key(&i, |arc| arc.edge) {
                Ok(j) => {
                    let arc = drawing.arcs[j];
                    ContourEdge::Arc(ArcEdge { start, end, center: arc.center, direction: arc.direction })
                }
                Err(_) => ContourEdge::Line(start, end),
            }
        })
        .collect()
}

/// Ray-parity test on exact line and arc contour edges; `None` if `point` lies on an edge.
fn contour_inside(point: Point, chain: &[ContourEdge]) -> Option<bool> {
    chain.iter().try_fold(false, |odd, &edge| Some(odd ^ (contour_edge_crossings(point, edge, true)? % 2 == 1)))
}

/// Compare two contour edges for exact geometric equality.
fn same_contour_edge(a: ContourEdge, b: ContourEdge) -> bool {
    match (a, b) {
        (ContourEdge::Line(a0, a1), ContourEdge::Line(b0, b1)) => a0 == b0 && a1 == b1,
        (ContourEdge::Arc(a), ContourEdge::Arc(b)) => a == b,
        _ => false,
    }
}

/// Tolerance in nanometres for comparing computed contact locations against prior contour edges.
const CONTACT_MATCH_TOL_NM: f64 = 1e-3;

/// Euclidean distance from `point` to segment `a`-`b` in board nanometres.
fn point_to_segment_distance(point: (f64, f64), a: Point, b: Point) -> f64 {
    let (ax, ay) = (a.x_nm as f64, a.y_nm as f64);
    let (dx, dy) = (b.x_nm as f64 - ax, b.y_nm as f64 - ay);
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq > 0.0 { (((point.0 - ax) * dx + (point.1 - ay) * dy) / len_sq).clamp(0.0, 1.0) } else { 0.0 };
    (point.0 - (ax + t * dx)).hypot(point.1 - (ay + t * dy))
}

/// Whether `point` lies on `edge` within [`CONTACT_MATCH_TOL_NM`].
fn point_on_contour_edge(point: (f64, f64), edge: ContourEdge) -> bool {
    match edge {
        ContourEdge::Line(a, b) => point_to_segment_distance(point, a, b) <= CONTACT_MATCH_TOL_NM,
        ContourEdge::Arc(arc) => ArcGeometry::from_edge(arc).is_ok_and(|g| g.distance_to_point(point) <= CONTACT_MATCH_TOL_NM),
    }
}

/// Collect representative contact points where segment `p`-`q` meets arc `arc`.
fn line_arc_contacts(p: Point, q: Point, arc: ArcEdge) -> Vec<(f64, f64)> {
    let Ok(geom) = ArcGeometry::from_edge(arc) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let (cx, cy) = geom.center();
    let r = geom.radius();
    let (dx, dy) = (q.x_nm as f64 - p.x_nm as f64, q.y_nm as f64 - p.y_nm as f64);
    let a = dx * dx + dy * dy;
    if a > 0.0 {
        let (fx, fy) = (p.x_nm as f64 - cx, p.y_nm as f64 - cy);
        let half = fx * dx + fy * dy;
        let c = fx * fx + fy * fy - r * r;
        let disc = half * half - a * c;
        if disc >= -2.0 * a * r * CONTACT_MATCH_TOL_NM {
            let root = disc.max(0.0).sqrt();
            for sign in [-1.0, 1.0] {
                let t = (-half + sign * root) / a;
                if (-1e-9..=1.0 + 1e-9).contains(&t) {
                    let t = t.clamp(0.0, 1.0);
                    let at = (p.x_nm as f64 + t * dx, p.y_nm as f64 + t * dy);
                    if geom.distance_to_point(at) <= 1.0 {
                        out.push(at);
                    }
                }
            }
        }
    }
    for pt in [(p.x_nm as f64, p.y_nm as f64), (q.x_nm as f64, q.y_nm as f64)] {
        if geom.distance_to_point(pt) <= 1.0 {
            out.push(pt);
        }
    }
    for pt in [(arc.start.x_nm as f64, arc.start.y_nm as f64), (arc.end.x_nm as f64, arc.end.y_nm as f64)] {
        if point_to_segment_distance(pt, p, q) <= 1.0 {
            out.push(pt);
        }
    }
    out
}

/// Collect representative contact points where two contour edges meet. For collinear or concentric
/// overlaps, returns the overlap endpoints plus their midpoint so new overlap extensions are
/// detected even when the ends already touched.
fn contour_edge_contacts(u: ContourEdge, v: ContourEdge) -> Vec<(f64, f64)> {
    match (u, v) {
        (ContourEdge::Line(p, q), ContourEdge::Line(r, s)) => {
            let dx1 = i128::from(q.x_nm) - i128::from(p.x_nm);
            let dy1 = i128::from(q.y_nm) - i128::from(p.y_nm);
            let dx2 = i128::from(s.x_nm) - i128::from(r.x_nm);
            let dy2 = i128::from(s.y_nm) - i128::from(r.y_nm);
            let cross = dx1 * dy2 - dy1 * dx2;
            if cross != 0 {
                let num = (i128::from(r.x_nm) - i128::from(p.x_nm)) * dy2 - (i128::from(r.y_nm) - i128::from(p.y_nm)) * dx2;
                let t = num as f64 / cross as f64;
                return vec![(p.x_nm as f64 + t * dx1 as f64, p.y_nm as f64 + t * dy1 as f64)];
            }
            let mut pts = Vec::new();
            for pt in [(p.x_nm as f64, p.y_nm as f64), (q.x_nm as f64, q.y_nm as f64)] {
                if point_to_segment_distance(pt, r, s) <= CONTACT_MATCH_TOL_NM {
                    pts.push(pt);
                }
            }
            for pt in [(r.x_nm as f64, r.y_nm as f64), (s.x_nm as f64, s.y_nm as f64)] {
                if point_to_segment_distance(pt, p, q) <= CONTACT_MATCH_TOL_NM {
                    pts.push(pt);
                }
            }
            if let (Some(&first), Some(&last)) = (pts.first(), pts.last()) {
                for &other in &pts[1..] {
                    if (other.0 - first.0).hypot(other.1 - first.1) > CONTACT_MATCH_TOL_NM {
                        pts.push(((first.0 + other.0) * 0.5, (first.1 + other.1) * 0.5));
                        break;
                    }
                }
                if (last.0 - first.0).hypot(last.1 - first.1) > CONTACT_MATCH_TOL_NM {
                    pts.push(((first.0 + last.0) * 0.5, (first.1 + last.1) * 0.5));
                }
            }
            pts
        }
        (ContourEdge::Line(p, q), ContourEdge::Arc(arc)) | (ContourEdge::Arc(arc), ContourEdge::Line(p, q)) => line_arc_contacts(p, q, arc),
        (ContourEdge::Arc(a), ContourEdge::Arc(b)) => {
            let (Ok(ga), Ok(gb)) = (ArcGeometry::from_edge(a), ArcGeometry::from_edge(b)) else {
                return Vec::new();
            };
            let mut out = Vec::new();
            let ((ax, ay), (bx, by)) = (ga.center(), gb.center());
            let (dx, dy) = (bx - ax, by - ay);
            let d = dx.hypot(dy);
            let (ra, rb) = (ga.radius(), gb.radius());
            if d > 2.0 {
                let along = (d * d + ra * ra - rb * rb) / (2.0 * d);
                let h_sq = ra * ra - along * along;
                if h_sq >= -2.0 * ra * 2.0 {
                    let h = h_sq.max(0.0).sqrt();
                    let (ux, uy) = (dx / d, dy / d);
                    let (px, py) = (ax + along * ux, ay + along * uy);
                    for sign in [-1.0, 1.0] {
                        let at = (px - sign * h * uy, py + sign * h * ux);
                        if ga.distance_to_point(at) <= 1.0 && gb.distance_to_point(at) <= 1.0 {
                            out.push(at);
                        }
                    }
                }
            } else if (ra - rb).abs() <= 2.0 {
                let ma = ga.midpoint();
                let mb = gb.midpoint();
                for pt in [(ma.x_nm as f64, ma.y_nm as f64), (mb.x_nm as f64, mb.y_nm as f64)] {
                    if ga.distance_to_point(pt) <= 1.0 && gb.distance_to_point(pt) <= 1.0 {
                        out.push(pt);
                    }
                }
            }
            for pt in [(a.start.x_nm as f64, a.start.y_nm as f64), (a.end.x_nm as f64, a.end.y_nm as f64)] {
                if gb.distance_to_point(pt) <= 1.0 {
                    out.push(pt);
                }
            }
            for pt in [(b.start.x_nm as f64, b.start.y_nm as f64), (b.end.x_nm as f64, b.end.y_nm as f64)] {
                if ga.distance_to_point(pt) <= 1.0 {
                    out.push(pt);
                }
            }
            out
        }
    }
}

/// Whether `candidate` introduces a contact with `other_edge` at a location not already on `before`.
fn introduces_new_contact(candidate: ContourEdge, other_edge: ContourEdge, before: &[ContourEdge], other_touched_before: bool) -> bool {
    if !contour_edges_meet(candidate, other_edge) {
        return false;
    }
    if !other_touched_before {
        return true;
    }
    let contacts = contour_edge_contacts(candidate, other_edge);
    contacts.is_empty() || contacts.iter().any(|&pt| !before.iter().any(|&edge| point_on_contour_edge(pt, edge)))
}

/// Validate a resized curved outline against self-intersections and all other outlines or cutouts
/// on Board Outline layers, using exact arc-aware edge intersection and nesting checks.
fn validate_rounded_outline(
    view: BoardView<'_>,
    items: &[Drawing],
    before: &Drawing,
    after: &Drawing,
    outline_layers: &BTreeSet<Uuid>,
) -> Result<(), CommandError> {
    let before_edges = contour_edges(before);
    let after_edges = contour_edges(after);
    let m = after_edges.len();
    for (i, &a) in after_edges.iter().enumerate() {
        for (j, &b) in after_edges.iter().enumerate().skip(i + 2) {
            if !(i == 0 && j + 1 == m) && contour_edges_meet(a, b) {
                return Err(CommandError::InvalidParams("The outline would cross itself or become degenerate; the outline was not changed.".into()));
            }
        }
    }
    if !outline_layers.contains(&before.layer) {
        return Ok(());
    }
    let changed: Vec<(usize, ContourEdge)> =
        after_edges.iter().copied().enumerate().filter(|&(i, edge)| before_edges.get(i).is_none_or(|&prev| !same_contour_edge(prev, edge))).collect();
    let owned: Vec<Drawing> = view.footprint_outline().collect();
    let others = items.iter().filter(|item| item.id != before.id && !item.is_anchored() && outline_layers.contains(&item.layer));
    for other in others.chain(&owned) {
        if other.points.is_empty() {
            continue;
        }
        let other_edges = contour_edges(other);
        let mut had_contact = false;
        for &other_edge in &other_edges {
            let other_touched_before = before_edges.iter().any(|&edge| contour_edges_meet(edge, other_edge));
            had_contact |= other_touched_before;
            if let Some(&(edge, _)) =
                changed.iter().find(|&&(_, candidate)| introduces_new_contact(candidate, other_edge, &before_edges, other_touched_before))
            {
                return Err(CommandError::InvalidParams(format!(
                    "Edge {edge} would touch or cross another board outline or cut-out; the outline was not changed."
                )));
            }
        }
        if !had_contact {
            if contour_inside(other.points[0], &before_edges) != contour_inside(other.points[0], &after_edges) {
                return Err(CommandError::InvalidParams(
                    "The edit would move a cut-out or another board outline across this outline; the outline was not changed.".into(),
                ));
            }
            if other.closed && contour_inside(before.points[0], &other_edges) != contour_inside(after.points[0], &other_edges) {
                return Err(CommandError::InvalidParams(
                    "The edit would change which board outline encloses this one; the outline was not changed.".into(),
                ));
            }
        }
    }
    Ok(())
}

impl BoardView<'_> {
    /// Validate an outline edit against this board using the same planner as the command.
    /// No project data, revision or undo history changes while the editor previews a value.
    pub fn preview_outline_dimension(self, drawing: Uuid, edit: DimensionEdit) -> Result<OutlineDimensionPlan, CommandError> {
        plan_outline_dimension(self.project(), self, drawing, edit).map(|(plan, _)| plan)
    }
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
        let Some(rect) = rounded_rect(drawing) else {
            return Err(CommandError::InvalidParams(format!(
                "Outline drawing {drawing_id} has arc edges; outline dimensions support only straight edges and rounded rectangles."
            )));
        };
        let before_drawing = drawing.clone();
        let (after, after_arcs, value_nm) = rect.compute(&before_drawing, edit)?;
        let moved: Vec<usize> = (0..before_drawing.points.len()).filter(|&i| before_drawing.points[i] != after[i]).collect();
        let plan = OutlineDimensionPlan {
            drawing: drawing_id,
            dimension: edit.kind(),
            value_nm: Some(value_nm),
            moved,
            before: before_drawing.points.clone(),
            after: after.clone(),
            arcs: after_arcs.clone(),
        };
        if plan.moved.is_empty() {
            return Ok((plan, data));
        }
        let mut candidate = before_drawing.clone();
        candidate.points = after;
        candidate.arcs = after_arcs;
        candidate.validate().map_err(CommandError::InvalidParams)?;
        let outline_layers: BTreeSet<Uuid> =
            view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id).collect();
        validate_rounded_outline(view, &data.items, &before_drawing, &candidate, &outline_layers)?;
        data.items[index] = candidate;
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
        if !dry_run && changed {
            let mut next = project.clone();
            let board = std::sync::Arc::make_mut(&mut next.board);
            board.outline = None;
            board.drawings = Some(data);
            self.change(next)?;
        }
        let mut report = json!({
            "drawing": plan.drawing,
            "dimension": plan.dimension.as_str(),
            "value_nm": plan.value_nm,
            "moved": plan.moved,
            "dry_run": dry_run,
            "changed": changed,
            "before": plan.before,
            "after": plan.after
        });
        if !plan.arcs.is_empty() {
            report["arcs"] = json!(plan.arcs);
        }
        Ok(json!({
            "revision": self.revision,
            "outline_dimension": report
        }))
    }
}

impl BoardView<'_> {
    /// Project a solved radius onto the existing pair of semicircles, keeping the centre,
    /// seam direction and winding. The caller commits these points with the original arcs
    /// through the revision-checked drawing command.
    pub fn preview_circle_radius(self, id: Uuid, radius_nm: i64) -> Result<Drawing, String> {
        use crate::board::{circular_guide::drawing_geometry, geometry::arcs_meet};
        let mut data = Drawings::capture(self);
        let layers: BTreeSet<_> = self.layers().into_iter().filter(|l| l.purpose == LayerPurpose::Outline).map(|l| l.id).collect();
        let item = data.items.iter_mut().find(|d| d.id == id && layers.contains(&d.layer)).ok_or("Select a board outline circle.")?;
        let (center, old) = drawing_geometry(item).ok_or("Expected a circle made of two semicircles.")?;
        if !(1..=MAX_CENTER_NM).contains(&radius_nm) {
            return Err("The radius is outside the board coordinate range.".into());
        }
        for p in &mut item.points {
            *p = offset_along_edge(center, *p, radius_nm).ok_or("The circle extends beyond the board coordinate range.")?;
        }
        let (_, new) = drawing_geometry(item).ok_or("The circle cannot be represented at this size.")?;
        if center.x_nm.abs().max(center.y_nm.abs()) as f64 + new > MAX_CENTER_NM as f64 {
            return Err("The circle extends beyond the board coordinate range.".into());
        }
        let candidate = item.clone();
        data.validate(self.project())?;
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
