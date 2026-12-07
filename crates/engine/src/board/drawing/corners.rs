//! Corner treatments (chamfer and fillet) for closed board outline drawings.
//!
//! Every corner edit validates atomically before mutating the project, returns exact preview
//! geometry under `dry_run: true`, and commits as one undo step. Chamfers produce ordinary
//! straight segments; fillets use the shared [`DrawingArc`] representation on the drawing.

use super::{Drawing, DrawingArc, Drawings, MAX_FILLED_POINTS, MAX_POINTS};
use crate::{
    CommandError, Project, Session,
    board::{
        arc::{Direction, validate_arc_geometry},
        geometry::{ArcEdge, arc_bounds, arcs_meet, segment_meets_arc},
        setup::LayerPurpose,
        view::BoardView,
    },
    schematic::{MAX_CENTER_NM, Point},
};
use pcbcraft_geometry::substrate::{BoardPoint, OutlinePath, outline_contours};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Edit corners of a closed outline drawing using a corner style and size.
pub const EDIT_OUTLINE_CORNERS: &str = "pcb.edit_outline_corners";

/// Corner treatment style accepted by [`EDIT_OUTLINE_CORNERS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CornerStyle {
    /// Replace each chosen corner with a straight diagonal cut at `size_nm` along both adjoining edges.
    Chamfer,
    /// Replace each chosen corner with a circular arc of radius `size_nm` tangent to both adjoining edges.
    Fillet,
}

impl CornerStyle {
    /// Stable wire name of this corner style.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chamfer => "chamfer",
            Self::Fillet => "fillet",
        }
    }

    /// Parse a wire corner style name.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "chamfer" => Some(Self::Chamfer),
            "fillet" => Some(Self::Fillet),
            _ => None,
        }
    }

    /// Singular noun used in validation and refusal messages.
    const fn size_noun(self) -> &'static str {
        match self {
            Self::Chamfer => "Chamfer distance",
            Self::Fillet => "Fillet radius",
        }
    }

    /// Lowercase plural noun used in overlap refusal messages.
    const fn plural_noun(self) -> &'static str {
        match self {
            Self::Chamfer => "chamfers",
            Self::Fillet => "fillets",
        }
    }

    /// Capitalized operation noun for refusal messages.
    const fn title_noun(self) -> &'static str {
        match self {
            Self::Chamfer => "Chamfer",
            Self::Fillet => "Fillet",
        }
    }

    /// Gerund for error messages.
    const fn gerund(self) -> &'static str {
        match self {
            Self::Chamfer => "Chamfering",
            Self::Fillet => "Filleting",
        }
    }
}

/// Classification of one vertex on a closed drawing with respect to corner editing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CornerKind {
    /// Two non-collinear straight edges meet at this vertex.
    StraightCorner,
    /// Adjacent straight edges continue in the same direction (180 degrees).
    Collinear,
    /// Adjacent straight edges double back on themselves (0 degrees) or degenerate to zero length.
    Reversal,
    /// At least one incident edge is already a circular arc.
    ArcEndpoint,
}

/// Exact computed plan for editing corners on one closed drawing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OutlineCornerPlan {
    /// Addressed drawing UUID.
    pub drawing: Uuid,
    /// Corner treatment style applied.
    pub style: CornerStyle,
    /// Chamfer distance or fillet radius in integer nanometres.
    pub size_nm: i64,
    /// Canonical ascending 0-based corner indices edited on `before`.
    pub corners: Vec<usize>,
    /// Vertices before the edit.
    pub before: Vec<Point>,
    /// Vertices after the edit.
    pub after: Vec<Point>,
    /// Circular-arc edges before the edit.
    pub before_arcs: Vec<DrawingArc>,
    /// Circular-arc edges after the edit.
    pub after_arcs: Vec<DrawingArc>,
}

/// One resolved corner replacement before assembling the updated vertex and arc lists.
#[derive(Clone, Copy, Debug)]
struct CornerCut {
    start: Point,
    end: Point,
    arc: Option<(Point, Direction)>,
}

/// Classify vertex `index` on closed drawing `(points, arc_edges)`.
fn classify_corner(points: &[Point], arc_edges: &BTreeSet<usize>, index: usize) -> CornerKind {
    let n = points.len();
    let incoming_edge = (index + n - 1) % n;
    let outgoing_edge = index;
    if arc_edges.contains(&incoming_edge) || arc_edges.contains(&outgoing_edge) {
        return CornerKind::ArcEndpoint;
    }
    let prev = points[incoming_edge];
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
/// edges. Open drawings, text drawings, arc endpoints and degenerate polygons have no eligible
/// corners at those vertices.
pub fn eligible_corners(drawing: &Drawing) -> Vec<usize> {
    let min_points = if drawing.arcs.is_empty() { 3 } else { 2 };
    if !drawing.closed || drawing.text.is_some() || drawing.points.len() < min_points {
        return Vec::new();
    }
    let arc_edges: BTreeSet<usize> = drawing.arcs.iter().map(|arc| arc.edge).collect();
    (0..drawing.points.len())
        .filter(|&index| classify_corner(&drawing.points, &arc_edges, index) == CornerKind::StraightCorner)
        .collect()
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

/// Check that `(x, y)` lies within board coordinate limits and convert to [`Point`].
fn bounded_point(x: i128, y: i128) -> Option<Point> {
    let limit = i128::from(MAX_CENTER_NM);
    if x < -limit || x > limit || y < -limit || y > limit {
        return None;
    }
    Some(Point { x_nm: x as i64, y_nm: y as i64 })
}

/// Move `distance_nm` (floating-point exact value for fillets, or exact integer for chamfers)
/// from `from` toward `toward`. Axis-aligned edges with an integer distance stay exact in
/// integer nanometres; other edges round to the nearest nanometre within coordinate bounds.
fn offset_along_edge_f64(from: Point, toward: Point, distance_nm: f64) -> Option<Point> {
    if !distance_nm.is_finite() || distance_nm <= 0.0 {
        return None;
    }
    let dx = i128::from(toward.x_nm) - i128::from(from.x_nm);
    let dy = i128::from(toward.y_nm) - i128::from(from.y_nm);
    let rounded = distance_nm.round();
    if !rounded.is_finite() {
        return None;
    }
    let (nx, ny) = if dx == 0 && dy != 0 {
        let step = if dy > 0 { rounded as i128 } else { -(rounded as i128) };
        (i128::from(from.x_nm), i128::from(from.y_nm) + step)
    } else if dy == 0 && dx != 0 {
        let step = if dx > 0 { rounded as i128 } else { -(rounded as i128) };
        (i128::from(from.x_nm) + step, i128::from(from.y_nm))
    } else {
        let len = (dx as f64).hypot(dy as f64);
        if !len.is_finite() || len <= 0.0 {
            return None;
        }
        let scale = distance_nm / len;
        let ox = ((dx as f64) * scale).round();
        let oy = ((dy as f64) * scale).round();
        if !ox.is_finite() || !oy.is_finite() {
            return None;
        }
        (i128::from(from.x_nm) + ox as i128, i128::from(from.y_nm) + oy as i128)
    };
    bounded_point(nx, ny)
}

/// Move an integer `size_nm` from `from` toward `toward`.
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
        return offset_along_edge_f64(from, toward, size_nm as f64);
    };
    bounded_point(nx, ny)
}

/// Convert engine points to geometry substrate points for straight-only contour validation.
fn to_outline_path(points: &[Point]) -> OutlinePath {
    OutlinePath { points: points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect(), closed: true }
}

/// Resolve and validate the target corner indices for a closed drawing.
fn resolve_corners(drawing_id: Uuid, points: &[Point], arc_edges: &BTreeSet<usize>, requested: Option<&[usize]>) -> Result<Vec<usize>, CommandError> {
    let n = points.len();
    let kinds: Vec<CornerKind> = (0..n).map(|index| classify_corner(points, arc_edges, index)).collect();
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
                    CornerKind::ArcEndpoint => {
                        return Err(CommandError::InvalidParams(format!(
                            "Corner {index} is not between two straight edges (adjacent to a circular arc edge)."
                        )));
                    }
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
                return Err(CommandError::InvalidParams(format!("Corner {index} is not between two straight edges (adjacent edges double back).")));
            }
            let selected: Vec<usize> = kinds.iter().enumerate().filter_map(|(i, k)| (*k == CornerKind::StraightCorner).then_some(i)).collect();
            if selected.is_empty() {
                return Err(CommandError::InvalidParams(format!("Outline drawing {drawing_id} has no corners between two straight edges.")));
            }
            Ok(selected)
        }
    }
}

/// Compute chamfered cuts for `selected` corners on closed polygon `points`, refusing
/// atomically and naming the offending corner(s) whenever any chamfer fails to fit or overlaps.
fn compute_chamfer_cuts(points: &[Point], selected: &[usize], size_nm: i64) -> Result<BTreeMap<usize, CornerCut>, CommandError> {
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
    let mut cuts = BTreeMap::new();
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
        cuts.insert(index, CornerCut { start, end, arc: None });
    }

    verify_shared_edge_clearance(points, &cuts, CornerStyle::Chamfer)?;
    Ok(cuts)
}

/// Compute tangent circular-arc fillet cuts for `selected` corners on closed polygon `points`,
/// refusing atomically and naming the offending corner(s) whenever any fillet fails to fit,
/// overlaps another fillet on a shared edge, or violates the 1 nm integer arc contract.
fn compute_fillet_cuts(points: &[Point], selected: &[usize], radius_nm: i64) -> Result<BTreeMap<usize, CornerCut>, CommandError> {
    let n = points.len();
    let r = radius_nm as f64;

    struct CornerRay {
        is_right_angle: bool,
        tangent_nm: f64,
        center_dist_nm: f64,
        bisector: (f64, f64),
        direction: Direction,
    }

    // 1. Compute tangent offset t = R / tan(theta / 2) and turn direction per chosen corner.
    let mut rays: BTreeMap<usize, CornerRay> = BTreeMap::new();
    for &index in selected {
        let prev = points[(index + n - 1) % n];
        let curr = points[index];
        let next = points[(index + 1) % n];

        // Vectors pointing away from `curr` along the incoming and outgoing edges.
        let (dx1, dy1) = (i128::from(prev.x_nm) - i128::from(curr.x_nm), i128::from(prev.y_nm) - i128::from(curr.y_nm));
        let (dx2, dy2) = (i128::from(next.x_nm) - i128::from(curr.x_nm), i128::from(next.y_nm) - i128::from(curr.y_nm));
        let len1 = (dx1 as f64).hypot(dy1 as f64);
        let len2 = (dx2 as f64).hypot(dy2 as f64);
        if !len1.is_finite() || !len2.is_finite() || len1 <= 0.0 || len2 <= 0.0 {
            return Err(CommandError::InvalidParams(format!(
                "Corner {index} is not between two straight edges (degenerate adjoining edge)."
            )));
        }

        // Exact integer cross product determines turn direction in board coordinates (X right, Y down).
        // Incoming travel vector is curr - prev = (-dx1, -dy1); outgoing is next - curr = (dx2, dy2).
        // turn_cross = (-dx1)*dy2 - (-dy1)*dx2 = dy1*dx2 - dx1*dy2.
        // In X-right, Y-down: positive turn_cross is clockwise, negative is counterclockwise.
        let turn_cross = dy1 * dx2 - dx1 * dy2;
        if turn_cross == 0 {
            return Err(CommandError::InvalidParams(format!("Corner {index} is not between two straight edges.")));
        }
        let direction = if turn_cross > 0 { Direction::Clockwise } else { Direction::Counterclockwise };

        // Exact right-angle check: dx1*dx2 + dy1*dy2 == 0 => theta = 90 deg, tan(theta/2) = 1, t = R.
        let is_right_angle = dx1 * dx2 + dy1 * dy2 == 0;
        if is_right_angle {
            rays.insert(index, CornerRay { is_right_angle: true, tangent_nm: r, center_dist_nm: 0.0, bisector: (0.0, 0.0), direction });
        } else {
            let (u1x, u1y) = (dx1 as f64 / len1, dy1 as f64 / len1);
            let (u2x, u2y) = (dx2 as f64 / len2, dy2 as f64 / len2);
            // Bisector vector pointing from `curr` toward the fillet circle center.
            let bx = u1x + u2x;
            let by = u1y + u2y;
            let b_len = bx.hypot(by);
            // |u1 + u2| = 2 cos(theta/2), |u1 - u2| = 2 sin(theta/2), so:
            //   tan(theta/2) = |u1 - u2| / |u1 + u2|
            //   t = R / tan(theta/2) = R * |u1 + u2| / |u1 - u2|
            //   center_dist = R / sin(theta/2) = 2 * R / |u1 - u2|
            let sin_half_2 = (u1x - u2x).hypot(u1y - u2y);
            if !b_len.is_finite() || !sin_half_2.is_finite() || b_len <= 0.0 || sin_half_2 <= 0.0 {
                return Err(CommandError::InvalidParams(format!("Corner {index} is not between two straight edges.")));
            }
            let tangent_nm = r * b_len / sin_half_2;
            let center_dist_nm = 2.0 * r / sin_half_2;
            if !tangent_nm.is_finite() || !center_dist_nm.is_finite() || tangent_nm <= 0.0 {
                return Err(CommandError::InvalidParams(format!("Fillet radius does not fit at corner {index}.")));
            }
            rays.insert(
                index,
                CornerRay { is_right_angle: false, tangent_nm, center_dist_nm, bisector: (bx / b_len, by / b_len), direction },
            );
        }
    }

    // 2. Exact edge-length and overlap checks before any endpoint quantization.
    let r128 = i128::from(radius_nm);
    for a in 0..n {
        let b = (a + 1) % n;
        let ra = rays.get(&a);
        let rb = rays.get(&b);
        if ra.is_none() && rb.is_none() {
            continue;
        }
        let dx = i128::from(points[b].x_nm) - i128::from(points[a].x_nm);
        let dy = i128::from(points[b].y_nm) - i128::from(points[a].y_nm);
        let len_sq = dx * dx + dy * dy;
        let edge_len = (len_sq as f64).sqrt();
        match (ra, rb) {
            (Some(ra), Some(rb)) => {
                let both_right = ra.is_right_angle && rb.is_right_angle;
                if (both_right && 4 * r128 * r128 >= len_sq) || (!both_right && ra.tangent_nm + rb.tangent_nm >= edge_len) {
                    return Err(CommandError::InvalidParams(format!(
                        "Fillet radius does not fit on edge between corner {a} and corner {b}: two fillets on this edge would overlap."
                    )));
                }
            }
            (Some(ra), None) => {
                if (ra.is_right_angle && r128 * r128 >= len_sq) || (!ra.is_right_angle && ra.tangent_nm >= edge_len) {
                    return Err(CommandError::InvalidParams(format!(
                        "Fillet radius does not fit at corner {a}: radius does not fit the adjoining edge to corner {b}."
                    )));
                }
            }
            (None, Some(rb)) => {
                if (rb.is_right_angle && r128 * r128 >= len_sq) || (!rb.is_right_angle && rb.tangent_nm >= edge_len) {
                    return Err(CommandError::InvalidParams(format!(
                        "Fillet radius does not fit at corner {b}: radius does not fit the adjoining edge from corner {a}."
                    )));
                }
            }
            (None, None) => {}
        }
    }

    // 3. Compute integer tangent endpoints and circle center per chosen corner.
    let mut cuts: BTreeMap<usize, CornerCut> = BTreeMap::new();
    for &index in selected {
        let prev = points[(index + n - 1) % n];
        let curr = points[index];
        let next = points[(index + 1) % n];
        let ray = &rays[&index];

        let (start, end, center) = if ray.is_right_angle {
            let start = offset_along_edge(curr, prev, radius_nm)
                .ok_or_else(|| CommandError::InvalidParams(format!("Fillet radius at corner {index} exceeds coordinate bounds.")))?;
            let end = offset_along_edge(curr, next, radius_nm)
                .ok_or_else(|| CommandError::InvalidParams(format!("Fillet radius at corner {index} exceeds coordinate bounds.")))?;
            // For a 90-degree corner, center - curr = (start - curr) + (end - curr), exact in nm.
            let cx = i128::from(start.x_nm) + i128::from(end.x_nm) - i128::from(curr.x_nm);
            let cy = i128::from(start.y_nm) + i128::from(end.y_nm) - i128::from(curr.y_nm);
            let center = bounded_point(cx, cy)
                .ok_or_else(|| CommandError::InvalidParams(format!("Fillet center at corner {index} exceeds coordinate bounds.")))?;
            (start, end, center)
        } else {
            let start = offset_along_edge_f64(curr, prev, ray.tangent_nm)
                .ok_or_else(|| CommandError::InvalidParams(format!("Fillet radius at corner {index} exceeds coordinate bounds.")))?;
            let end = offset_along_edge_f64(curr, next, ray.tangent_nm)
                .ok_or_else(|| CommandError::InvalidParams(format!("Fillet radius at corner {index} exceeds coordinate bounds.")))?;
            let cx = (curr.x_nm as f64 + ray.bisector.0 * ray.center_dist_nm).round();
            let cy = (curr.y_nm as f64 + ray.bisector.1 * ray.center_dist_nm).round();
            if !cx.is_finite() || !cy.is_finite() {
                return Err(CommandError::InvalidParams(format!("Fillet center at corner {index} exceeds coordinate bounds.")));
            }
            let center = bounded_point(cx as i128, cy as i128)
                .ok_or_else(|| CommandError::InvalidParams(format!("Fillet center at corner {index} exceeds coordinate bounds.")))?;
            (start, end, center)
        };

        if start == curr || end == curr || start == prev || end == next || start == end {
            return Err(CommandError::InvalidParams(format!(
                "Fillet radius does not fit at corner {index}: resulting arc collapses on an adjoining edge."
            )));
        }

        // Validate against the shared 1 nm integer arc contract before accepting.
        let center = refine_fillet_center(center, start, end).ok_or_else(|| {
            CommandError::InvalidParams(format!(
                "Fillet radius at corner {index} cannot be represented within the 1 nm integer circular arc contract."
            ))
        })?;
        cuts.insert(index, CornerCut { start, end, arc: Some((center, ray.direction)) });
    }

    // 4. Verify that rounded endpoints on shared filleted edges keep strictly positive remaining edge length.
    verify_shared_edge_clearance(points, &cuts, CornerStyle::Fillet)?;
    Ok(cuts)
}

/// If independent rounding of `start`, `end`, and `center` on a diagonal corner leaves `center`
/// slightly over 1 nm off one endpoint's circle, pick the nearest integer neighbor within ±1 nm
/// that minimizes `|dist(c, start) - dist(c, end)|` and satisfies `validate_arc_geometry`.
fn refine_fillet_center(center: Point, start: Point, end: Point) -> Option<Point> {
    if validate_arc_geometry(center, start, end).is_ok() {
        return Some(center);
    }
    let mut best: Option<(i128, Point)> = None;
    for dx in -1_i64..=1 {
        for dy in -1_i64..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let Some(candidate) = bounded_point(i128::from(center.x_nm) + i128::from(dx), i128::from(center.y_nm) + i128::from(dy)) else {
                continue;
            };
            if validate_arc_geometry(candidate, start, end).is_ok() {
                let ds = (i128::from(start.x_nm) - i128::from(candidate.x_nm)).pow(2) + (i128::from(start.y_nm) - i128::from(candidate.y_nm)).pow(2);
                let de = (i128::from(end.x_nm) - i128::from(candidate.x_nm)).pow(2) + (i128::from(end.y_nm) - i128::from(candidate.y_nm)).pow(2);
                let diff = (ds - de).abs();
                if best.is_none_or(|(best_diff, _)| diff < best_diff) {
                    best = Some((diff, candidate));
                }
            }
        }
    }
    best.map(|(_, point)| point)
}

/// Verify that quantized endpoints on every shared edited edge leave a strictly positive
/// remaining straight segment in the edge's original direction.
fn verify_shared_edge_clearance(points: &[Point], cuts: &BTreeMap<usize, CornerCut>, style: CornerStyle) -> Result<(), CommandError> {
    let n = points.len();
    for a in 0..n {
        let b = (a + 1) % n;
        if let (Some(cut_a), Some(cut_b)) = (cuts.get(&a), cuts.get(&b)) {
            let ex = i128::from(points[b].x_nm) - i128::from(points[a].x_nm);
            let ey = i128::from(points[b].y_nm) - i128::from(points[a].y_nm);
            let rx = i128::from(cut_b.start.x_nm) - i128::from(cut_a.end.x_nm);
            let ry = i128::from(cut_b.start.y_nm) - i128::from(cut_a.end.y_nm);
            if rx * ex + ry * ey <= 0 {
                return Err(CommandError::InvalidParams(format!(
                    "{} does not fit on edge between corner {a} and corner {b}: two {} on this edge would overlap.",
                    style.size_noun(),
                    style.plural_noun(),
                )));
            }
        }
    }
    Ok(())
}

/// Assemble updated vertices and circular-arc records (preserving any pre-existing arcs on
/// untouched edges with remapped indices, plus new fillet arcs).
fn assemble_outline(points: &[Point], existing_arcs: &[DrawingArc], cuts: &BTreeMap<usize, CornerCut>) -> (Vec<Point>, Vec<DrawingArc>) {
    let n = points.len();
    let mut after = Vec::with_capacity(n + cuts.len());
    let mut after_arcs = Vec::with_capacity(existing_arcs.len() + cuts.len());
    let mut edge_start_pos = vec![0usize; n];

    for (index, &point) in points.iter().enumerate() {
        if let Some(cut) = cuts.get(&index) {
            let start_pos = after.len();
            after.push(cut.start);
            let end_pos = after.len();
            after.push(cut.end);
            edge_start_pos[index] = end_pos;
            if let Some((center, direction)) = cut.arc {
                after_arcs.push(DrawingArc { edge: start_pos, center, direction });
            }
        } else {
            let pos = after.len();
            after.push(point);
            edge_start_pos[index] = pos;
        }
    }

    for &arc in existing_arcs {
        after_arcs.push(DrawingArc { edge: edge_start_pos[arc.edge], center: arc.center, direction: arc.direction });
    }
    after_arcs.sort_by_key(|arc| arc.edge);
    (after, after_arcs)
}

/// One closed-contour edge for exact self-intersection and cross-contour checks.
#[derive(Clone, Copy)]
enum ContourEdge {
    Line(Point, Point),
    Arc(ArcEdge),
}

impl ContourEdge {
    fn bounds(self) -> [i64; 4] {
        match self {
            Self::Line(a, b) => [a.x_nm.min(b.x_nm), a.y_nm.min(b.y_nm), a.x_nm.max(b.x_nm), a.y_nm.max(b.y_nm)],
            Self::Arc(arc) => arc_bounds(arc),
        }
    }
}

fn bounds_meet(a: [i64; 4], b: [i64; 4]) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

fn orient(a: Point, b: Point, c: Point) -> i128 {
    (i128::from(b.x_nm) - i128::from(a.x_nm)) * (i128::from(c.y_nm) - i128::from(a.y_nm))
        - (i128::from(b.y_nm) - i128::from(a.y_nm)) * (i128::from(c.x_nm) - i128::from(a.x_nm))
}

fn within_box(a: Point, b: Point, p: Point) -> bool {
    (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&p.x_nm) && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&p.y_nm)
}

/// Closed segments share at least one point, including touching endpoints and collinear overlap.
fn segments_meet(a: Point, b: Point, c: Point, d: Point) -> bool {
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    (o1.signum() * o2.signum() < 0 && o3.signum() * o4.signum() < 0)
        || (o1 == 0 && within_box(a, b, c))
        || (o2 == 0 && within_box(a, b, d))
        || (o3 == 0 && within_box(c, d, a))
        || (o4 == 0 && within_box(c, d, b))
}

fn contour_edges_meet(u: ContourEdge, v: ContourEdge) -> bool {
    bounds_meet(u.bounds(), v.bounds())
        && match (u, v) {
            (ContourEdge::Line(p, q), ContourEdge::Line(r, s)) => segments_meet(p, q, r, s),
            (ContourEdge::Line(p, q), ContourEdge::Arc(arc)) | (ContourEdge::Arc(arc), ContourEdge::Line(p, q)) => segment_meets_arc(p, q, arc),
            (ContourEdge::Arc(x), ContourEdge::Arc(y)) => arcs_meet(x, y),
        }
}

/// Build the edge list of one closed drawing `(points, arcs)`.
fn drawing_contour_edges(points: &[Point], arcs: &[DrawingArc]) -> Vec<ContourEdge> {
    let n = points.len();
    let arc_map: BTreeMap<usize, DrawingArc> = arcs.iter().copied().map(|arc| (arc.edge, arc)).collect();
    (0..n)
        .map(|i| {
            let start = points[i];
            let end = points[(i + 1) % n];
            match arc_map.get(&i) {
                Some(arc) => ContourEdge::Arc(ArcEdge { center: arc.center, start, end, direction: arc.direction }),
                None => ContourEdge::Line(start, end),
            }
        })
        .collect()
}

/// Validate that a single closed contour (straight or curved) is simple: distinct vertices,
/// valid arc geometry, and no non-adjacent edges crossing or touching.
fn validate_single_contour(points: &[Point], arcs: &[DrawingArc]) -> Result<(), String> {
    if arcs.is_empty() {
        return outline_contours(&[to_outline_path(points)]).map(|_| ()).map_err(|error| error.to_string());
    }
    let unique: BTreeSet<(i64, i64)> = points.iter().map(|p| (p.x_nm, p.y_nm)).collect();
    if unique.len() != points.len() {
        return Err("outline contour has repeated vertices".into());
    }
    for arc in arcs {
        let start = points[arc.edge];
        let end = points[(arc.edge + 1) % points.len()];
        validate_arc_geometry(arc.center, start, end)?;
    }
    let edges = drawing_contour_edges(points, arcs);
    let m = edges.len();
    for i in 0..m {
        for j in (i + 1)..m {
            let adjacent = j == i + 1 || (i == 0 && j == m - 1);
            if !adjacent && contour_edges_meet(edges[i], edges[j]) {
                return Err("outline contour self-intersects".into());
            }
        }
    }
    Ok(())
}

/// Validate that a set of closed Board Outline drawings are mutually valid (each simple, and
/// no two distinct contours cross, touch, or share an edge).
fn validate_outline_set(drawings: &[&Drawing]) -> Result<(), String> {
    if drawings.iter().all(|drawing| drawing.arcs.is_empty()) {
        let paths: Vec<OutlinePath> = drawings.iter().map(|item| to_outline_path(&item.points)).collect();
        return outline_contours(&paths).map(|_| ()).map_err(|error| error.to_string());
    }
    let mut contours: Vec<(Vec<ContourEdge>, [i64; 4])> = Vec::with_capacity(drawings.len());
    for drawing in drawings {
        validate_single_contour(&drawing.points, &drawing.arcs)?;
        let edges = drawing_contour_edges(&drawing.points, &drawing.arcs);
        let bounds = edges.iter().fold([i64::MAX, i64::MAX, i64::MIN, i64::MIN], |acc, edge| {
            let eb = edge.bounds();
            [acc[0].min(eb[0]), acc[1].min(eb[1]), acc[2].max(eb[2]), acc[3].max(eb[3])]
        });
        contours.push((edges, bounds));
    }
    for i in 0..contours.len() {
        for j in (i + 1)..contours.len() {
            if bounds_meet(contours[i].1, contours[j].1)
                && contours[i].0.iter().any(|&u| contours[j].0.iter().any(|&v| contour_edges_meet(u, v)))
            {
                return Err("contours cross or touch each other".into());
            }
        }
    }
    Ok(())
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
        return Err(CommandError::InvalidParams(format!("{} must be between 1 and {MAX_CENTER_NM} nm.", style.size_noun())));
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
    let min_points = if drawing.arcs.is_empty() { 3 } else { 2 };
    if !drawing.closed || drawing.points.len() < min_points {
        let verb = match style {
            CornerStyle::Chamfer => "chamfering",
            CornerStyle::Fillet => "filleting",
        };
        return Err(CommandError::InvalidParams(format!(
            "Outline drawing {drawing_id} is not a closed chain; close the outline before {verb} corners."
        )));
    }
    if style == CornerStyle::Fillet && drawing.filled {
        return Err(CommandError::InvalidParams("Filled drawings cannot carry circular-arc fillet edges.".into()));
    }
    let before = drawing.points.clone();
    let before_arcs = drawing.arcs.clone();
    let arc_edges: BTreeSet<usize> = before_arcs.iter().map(|arc| arc.edge).collect();
    let selected = resolve_corners(drawing_id, &before, &arc_edges, corners)?;
    let cuts = match style {
        CornerStyle::Chamfer => compute_chamfer_cuts(&before, &selected, size_nm)?,
        CornerStyle::Fillet => compute_fillet_cuts(&before, &selected, size_nm)?,
    };
    let (after, after_arcs) = assemble_outline(&before, &before_arcs, &cuts);

    let max_points = if drawing.filled { MAX_FILLED_POINTS } else { MAX_POINTS };
    if after.len() > max_points {
        return Err(CommandError::CapExceeded(format!(
            "{} {} would produce {} vertices, exceeding the {max_points}-vertex limit.",
            style.gerund(),
            format_corners(&selected),
            after.len()
        )));
    }

    // Reject self-intersecting or degenerate resulting contours.
    validate_single_contour(&after, &after_arcs).map_err(|error| {
        CommandError::InvalidParams(format!("{} at {} would create an invalid outline: {error}", style.title_noun(), format_corners(&selected)))
    })?;

    // If this drawing is on a Board Outline layer and the board's closed outline contours were
    // mutually valid before this edit, verify the updated contour set remains mutually valid.
    let outline_layers: BTreeSet<Uuid> =
        view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id).collect();
    let is_outline_layer = outline_layers.contains(&drawing.layer);
    let before_outline_valid = is_outline_layer && {
        let items: Vec<&Drawing> =
            data.items.iter().filter(|item| item.closed && item.text.is_none() && outline_layers.contains(&item.layer)).collect();
        validate_outline_set(&items).is_ok()
    };

    data.items[item_index].points = after.clone();
    data.items[item_index].arcs = after_arcs.clone();
    if before_outline_valid {
        let items: Vec<&Drawing> =
            data.items.iter().filter(|item| item.closed && item.text.is_none() && outline_layers.contains(&item.layer)).collect();
        validate_outline_set(&items).map_err(|error| {
            CommandError::InvalidParams(format!(
                "{} at {} would conflict with another board outline or cut-out: {error}",
                style.title_noun(),
                format_corners(&selected)
            ))
        })?;
    }
    data.validate(project).map_err(CommandError::InvalidParams)?;

    let plan = OutlineCornerPlan { drawing: drawing_id, style, size_nm, corners: selected, before, after, before_arcs, after_arcs };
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
    /// drawing. Commits atomically as one undo step; chamfers use straight segments and fillets
    /// use the shared circular-arc drawing edges.
    pub(crate) fn edit_outline_corners(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let drawing_id: Uuid =
            serde_json::from_value(params["drawing"].clone()).map_err(|error| CommandError::InvalidParams(format!("`drawing` {error}")))?;
        let style_str =
            params["style"].as_str().ok_or_else(|| CommandError::InvalidParams("`style` must be a supported corner style string.".into()))?;
        let style = CornerStyle::parse(style_str)
            .ok_or_else(|| CommandError::InvalidParams(format!("Unsupported corner style `{style_str}`; supported: chamfer, fillet.")))?;
        let size_nm =
            params["size_nm"].as_i64().ok_or_else(|| CommandError::InvalidParams("`size_nm` must be a positive integer in nanometers.".into()))?;
        let corners = parse_corners_param(params)?;
        let dry_run = match params.get("dry_run") {
            None => false,
            Some(value) => value.as_bool().ok_or_else(|| CommandError::InvalidParams("`dry_run` must be a boolean.".into()))?,
        };
        let (plan, data) = plan_outline_corners(project, view, drawing_id, style, size_nm, corners.as_deref())?;
        let changed = plan.before != plan.after || plan.before_arcs != plan.after_arcs;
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
                "after": plan.after,
                "before_arcs": plan.before_arcs,
                "after_arcs": plan.after_arcs
            }
        }))
    }
}

#[cfg(test)]
#[path = "corners_tests.rs"]
mod tests;
