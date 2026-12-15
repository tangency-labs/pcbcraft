//! Corner treatments (chamfer and fillet) for closed board outline drawings.
//!
//! Every corner edit validates atomically before mutating the project, returns exact preview
//! geometry under `dry_run: true`, and commits as one undo step. Chamfers produce ordinary
//! straight segments; fillets use the shared [`DrawingArc`] representation on the drawing.

use super::{Drawing, DrawingArc, Drawings, MAX_FILLED_POINTS, MAX_POINTS};
use crate::{
    CommandError, Project, Session,
    board::{
        arc::{Direction, squared_distance, validate_arc_geometry},
        geometry::{ArcEdge, arc_bounds, arcs_meet, ray_in_arc, segment_meets_arc},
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

/// The substrate's total vertex limit for the resolved board profile (authored outline drawings
/// plus footprint-owned outline paths).
const MAX_PROFILE_POINTS: usize = 4096;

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
    if !drawing.closed || drawing.is_anchored() || drawing.points.len() < min_points {
        return Vec::new();
    }
    let arc_edges: BTreeSet<usize> = drawing.arcs.iter().map(|arc| arc.edge).collect();
    (0..drawing.points.len()).filter(|&index| classify_corner(&drawing.points, &arc_edges, index) == CornerKind::StraightCorner).collect()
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

/// Move an integer `size_nm` from `from` toward `toward`. Axis-aligned edges stay exact in integer
/// nanometres; diagonal edges round to the nearest nanometre within coordinate bounds.
pub(super) fn offset_along_edge(from: Point, toward: Point, size_nm: i64) -> Option<Point> {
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

/// Convert closed engine points to geometry substrate points for straight-only contour validation.
pub(super) fn to_outline_path(points: &[Point]) -> OutlinePath {
    OutlinePath { points: points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect(), closed: true }
}

/// Convert an authored or footprint-owned outline drawing into a substrate path, preserving
/// whether it is closed or an open segment chain. Circular-arc edges become their chords.
fn to_drawing_outline_path(drawing: &Drawing) -> OutlinePath {
    OutlinePath { points: drawing.points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect(), closed: drawing.closed }
}

/// Exact 2D orientation of three board points using widened integer arithmetic.
fn turn(BoardPoint([ax, ay]): BoardPoint, BoardPoint([bx, by]): BoardPoint, BoardPoint([cx, cy]): BoardPoint) -> i128 {
    (i128::from(bx) - i128::from(ax)) * (i128::from(cy) - i128::from(ay)) - (i128::from(by) - i128::from(ay)) * (i128::from(cx) - i128::from(ax))
}

/// Whether `p` lies within the closed axis-aligned bounding box of segment `(a, b)`.
fn between(BoardPoint(a): BoardPoint, BoardPoint(b): BoardPoint, BoardPoint(p): BoardPoint) -> bool {
    (0..2).all(|axis| (a[axis].min(b[axis])..=a[axis].max(b[axis])).contains(&p[axis]))
}

/// Whether two closed segments touch or cross.
pub(super) fn segments_intersect(a: BoardPoint, b: BoardPoint, c: BoardPoint, d: BoardPoint) -> bool {
    if (0..2).any(|i| a.0[i].min(b.0[i]) > c.0[i].max(d.0[i]) || c.0[i].min(d.0[i]) > a.0[i].max(b.0[i])) {
        return false;
    }
    let (ab_c, ab_d, cd_a, cd_b) = (turn(a, b, c), turn(a, b, d), turn(c, d, a), turn(c, d, b));
    (ab_c == 0 && between(a, b, c))
        || (ab_d == 0 && between(a, b, d))
        || (cd_a == 0 && between(c, d, a))
        || (cd_b == 0 && between(c, d, b))
        || (ab_c.signum() * ab_d.signum() < 0 && cd_a.signum() * cd_b.signum() < 0)
}

/// Iterate all directed edges of closed contour `points`, including the closing edge.
fn contour_edges(points: &[BoardPoint]) -> impl Iterator<Item = (BoardPoint, BoardPoint)> + '_ {
    points.iter().copied().zip(points.iter().copied().cycle().skip(1))
}

/// Whether any edge of closed contour `a` touches or crosses any edge of closed contour `b`.
pub(super) fn contours_intersect(a: &[BoardPoint], b: &[BoardPoint]) -> bool {
    contour_edges(a).any(|(a0, a1)| contour_edges(b).any(|(b0, b1)| segments_intersect(a0, a1, b0, b1)))
}

/// One straight edge of the original contour, for telling old contacts from new ones.
type OldEdge = (BoardPoint, BoardPoint);

/// The straight edges of closed contour `(points, arcs)`. Arc edges are left out, so a point on an
/// arc's chord never counts as a point of the original contour.
fn straight_old_edges(points: &[Point], arcs: &[DrawingArc]) -> Vec<OldEdge> {
    let board = |point: Point| BoardPoint([point.x_nm, point.y_nm]);
    drawing_contour_edges(points, arcs)
        .into_iter()
        .filter_map(|edge| match edge {
            ContourEdge::Line(a, b) => Some((board(a), board(b))),
            ContourEdge::Arc(_) => None,
        })
        .collect()
}

/// Whether `p` lies on the closed segment `(a, b)`, exactly in integer nanometres.
fn on_segment(a: BoardPoint, b: BoardPoint, p: BoardPoint) -> bool {
    turn(a, b, p) == 0 && between(a, b, p)
}

/// Whether `p` lies exactly on any of the original contour's straight edges `old`.
fn on_old_edges(old: &[OldEdge], p: BoardPoint) -> bool {
    old.iter().any(|&(a, b)| on_segment(a, b, p))
}

/// Whether the proper crossing point of segments `(s, e)` and `(c, d)` lies exactly on the closed
/// segment `(a, b)`. The crossing point is `s + t (e - s)` with `t = turn(c, d, s) / D` and
/// `D = turn(c, d, s) - turn(c, d, e)` (non-zero for a proper crossing); every test is scaled by `D`
/// so it stays exact in integers. A product that would overflow counts as not on the segment.
fn crossing_on_segment(s: BoardPoint, e: BoardPoint, c: BoardPoint, d: BoardPoint, a: BoardPoint, b: BoardPoint) -> bool {
    let (ts, te) = (turn(c, d, s), turn(c, d, e));
    let den = ts - te;
    if den == 0 {
        return false;
    }
    // turn(a, b, X) * D == ts * turn(a, b, e) - te * turn(a, b, s), since turn(a, b, ·) is affine.
    match (ts.checked_mul(turn(a, b, e)), te.checked_mul(turn(a, b, s))) {
        (Some(left), Some(right)) if left == right => {}
        _ => return false,
    }
    let sign = den.signum();
    let den = den.abs();
    (0..2).all(|axis| {
        let (sx, ex) = (i128::from(s.0[axis]), i128::from(e.0[axis]));
        let num = sign * (sx * (ts - te) + ts * (ex - sx));
        let (low, high) = (i128::from(a.0[axis].min(b.0[axis])), i128::from(a.0[axis].max(b.0[axis])));
        low * den <= num && num <= high * den
    })
}

/// [`line_makes_new_contact`] against the straight closed contour `old` (every edge straight).
#[cfg(test)]
fn edge_makes_new_contact(s: BoardPoint, e: BoardPoint, s_on_old: bool, e_on_old: bool, old: &[BoardPoint], c: BoardPoint, d: BoardPoint) -> bool {
    let old: Vec<OldEdge> = contour_edges(old).collect();
    line_makes_new_contact(s, e, s_on_old, e_on_old, &old, c, d)
}

/// Whether straight new-boundary edge `(s, e)` (a chamfer cut, or an adjoining edge whose rounded
/// endpoint left its original edge) touches or crosses segment `(c, d)` at a point that is new
/// boundary. A contact is old only when its point lies exactly on a straight edge of the original
/// contour `old`: the original contour then touched `(c, d)` there already. For an endpoint of the
/// edge this is `s_on_old` / `e_on_old` (precomputed against `old`); a contact inside the edge (an
/// endpoint of `(c, d)`, or a proper crossing) is tested against `old` directly. Points off the
/// original contour, such as an endpoint rounded off its diagonal original edge, get no exemption,
/// and a collinear overlap longer than one point is always new.
fn line_makes_new_contact(s: BoardPoint, e: BoardPoint, s_on_old: bool, e_on_old: bool, old: &[OldEdge], c: BoardPoint, d: BoardPoint) -> bool {
    if !segments_intersect(s, e, c, d) {
        return false;
    }
    let (se_c, se_d) = (turn(s, e, c), turn(s, e, d));
    if se_c == 0 && se_d == 0 {
        // Collinear overlap: old only when it is a single point at an endpoint on the old contour.
        let (dx, dy) = (i128::from(e.0[0]) - i128::from(s.0[0]), i128::from(e.0[1]) - i128::from(s.0[1]));
        let along = |BoardPoint([x, y]): BoardPoint| (i128::from(x) - i128::from(s.0[0])) * dx + (i128::from(y) - i128::from(s.0[1])) * dy;
        let (tc, td) = (along(c), along(d));
        let (low, high) = (tc.min(td), tc.max(td));
        return !((high == 0 && s_on_old) || (low == dx * dx + dy * dy && e_on_old));
    }
    // Not collinear: the segments share exactly one point. An endpoint of `(c, d)` strictly inside
    // the edge, or a proper crossing, is new unless that point lies on the original contour.
    let inside_edge = |p: BoardPoint| p != s && p != e && turn(s, e, p) == 0 && between(s, e, p);
    if [c, d].into_iter().any(|p| inside_edge(p) && !on_old_edges(old, p)) {
        return true;
    }
    if se_c.signum() * se_d.signum() < 0
        && turn(c, d, s).signum() * turn(c, d, e).signum() < 0
        && !old.iter().any(|&(a, b)| crossing_on_segment(s, e, c, d, a, b))
    {
        return true;
    }
    // The one shared point is an endpoint: new unless that endpoint lies on the old contour.
    (!s_on_old && on_segment(c, d, s)) || (!e_on_old && on_segment(c, d, e))
}

/// One edge of the edited contour that is new boundary: the corners that made it, the edge itself,
/// its endpoints, and whether each endpoint lies exactly on a straight edge of the original
/// contour (on any of them, not only the edge it was measured along).
struct NewBoundaryEdge {
    corners: Vec<usize>,
    /// The edge as the refusal names it: "cut" (chamfer), "arc" (fillet) or "boundary" (an
    /// adjoining edge that rounding moved off its original edge).
    what: &'static str,
    edge: ContourEdge,
    start: BoardPoint,
    start_on_old: bool,
    end: BoardPoint,
    end_on_old: bool,
}

/// [`corner_boundary_edges`] of a contour without arcs.
#[cfg(test)]
fn new_boundary_edges(before: &[Point], after: &[Point], selected: &[usize]) -> Vec<NewBoundaryEdge> {
    corner_boundary_edges((before, &[]), (after, &[]), selected).1
}

/// The straight edges of the original contour, and every edge of `after` that is new boundary:
/// each new corner edge (a chamfer cut or a fillet arc), and each shortened edge whose rounded
/// corner endpoint left its original edge (on a diagonal edge, rounding to whole nanometres can
/// move the endpoint off the edge, so the shortened edge no longer lies on the old one). A
/// shortened edge whose two endpoints both lie exactly on its original edge is part of that edge
/// and is not listed. Arc edges of `before` adjoin no selected corner, so they are kept whole.
fn corner_boundary_edges(
    (before, before_arcs): (&[Point], &[DrawingArc]),
    (after, after_arcs): (&[Point], &[DrawingArc]),
    selected: &[usize],
) -> (Vec<OldEdge>, Vec<NewBoundaryEdge>) {
    let n = before.len();
    let board = |point: Point| BoardPoint([point.x_nm, point.y_nm]);
    let old = straight_old_edges(before, before_arcs);
    let after_edges = drawing_contour_edges(after, after_arcs);
    // Corner `corner` of ascending rank `rank` became the edge from after[corner + rank] to
    // after[corner + rank + 1]: a straight cut, or the fillet arc on that edge.
    let corners: BTreeMap<usize, (BoardPoint, BoardPoint, ContourEdge)> = selected
        .iter()
        .enumerate()
        .map(|(rank, &corner)| (corner, (board(after[corner + rank]), board(after[corner + rank + 1]), after_edges[corner + rank])))
        .collect();
    let mut edges = Vec::new();
    // The corner edge starts on the old edge into `corner` and ends on the old edge out of it,
    // unless rounding moved an endpoint off that edge (it may then still lie on another original edge).
    for (&corner, &(start, end, edge)) in &corners {
        let what = if matches!(edge, ContourEdge::Arc(_)) { "arc" } else { "cut" };
        edges.push(NewBoundaryEdge {
            corners: vec![corner],
            what,
            edge,
            start,
            start_on_old: on_old_edges(&old, start),
            end,
            end_on_old: on_old_edges(&old, end),
        });
    }
    // The edge of `after` that replaces straight original edge (a, b) runs from the end of a's
    // corner edge (or a) to the start of b's (or b).
    let before_arc_edges: BTreeSet<usize> = before_arcs.iter().map(|arc| arc.edge).collect();
    for a in (0..n).filter(|a| !before_arc_edges.contains(a)) {
        let b = (a + 1) % n;
        let (pa, pb) = (board(before[a]), board(before[b]));
        let start = corners.get(&a).map_or(pa, |&(_, end, _)| end);
        let end = corners.get(&b).map_or(pb, |&(start, _, _)| start);
        let (start_on_edge, end_on_edge) = (on_segment(pa, pb, start), on_segment(pa, pb, end));
        if start_on_edge && end_on_edge {
            continue;
        }
        let mut corners: Vec<usize> = [(a, start_on_edge), (b, end_on_edge)].into_iter().filter(|&(_, on_edge)| !on_edge).map(|(c, _)| c).collect();
        corners.sort_unstable();
        let point = |BoardPoint([x_nm, y_nm]): BoardPoint| Point { x_nm, y_nm };
        edges.push(NewBoundaryEdge {
            corners,
            what: "boundary",
            edge: ContourEdge::Line(point(start), point(end)),
            start,
            start_on_old: on_old_edges(&old, start),
            end,
            end_on_old: on_old_edges(&old, end),
        });
    }
    (old, edges)
}

/// Whether new-boundary edge `edge` touches or crosses `other` as new boundary. A straight edge
/// against a straight edge keeps only contacts on the original contour ([`line_makes_new_contact`]);
/// a fillet arc, or any contact with another drawing's arc, refuses every contact (such a contact
/// at a tangent point or on an original edge is refused conservatively).
fn boundary_edge_makes_new_contact(edge: &NewBoundaryEdge, old: &[OldEdge], other: ContourEdge) -> bool {
    let board = |point: Point| BoardPoint([point.x_nm, point.y_nm]);
    match (edge.edge, other) {
        (ContourEdge::Line(..), ContourEdge::Line(c, d)) => {
            line_makes_new_contact(edge.start, edge.end, edge.start_on_old, edge.end_on_old, old, board(c), board(d))
        }
        _ => contour_edges_meet(edge.edge, other),
    }
}

/// Half-open horizontal ray parity test for strict interior containment of `p` in simple closed
/// contour `points` (matches `pcbcraft_geometry::substrate`'s nesting classification).
pub(super) fn point_in_polygon(points: &[BoardPoint], p: BoardPoint) -> bool {
    contour_edges(points).fold(false, |inside, (a, b)| {
        let (ay, by, py) = (a.0[1], b.0[1], p.0[1]);
        inside ^ ((ay > py) != (by > py) && ((turn(a, b, p) > 0) == (by > ay)))
    })
}

/// Whether `p`, which is on no edge of the simple closed contour `(points, arcs)`, lies inside it.
/// The region bounded by a contour with circular-arc edges is its chord polygon with each arc's
/// circular segment (the disk between the chord and the arc) toggled in or out.
fn point_in_region(points: &[Point], arcs: &[DrawingArc], p: Point) -> bool {
    let board = |point: Point| BoardPoint([point.x_nm, point.y_nm]);
    let chord: Vec<BoardPoint> = points.iter().copied().map(board).collect();
    let mut inside = point_in_polygon(&chord, board(p));
    for arc in arcs {
        let start = points[arc.edge];
        let end = points[(arc.edge + 1) % points.len()];
        let edge = ArcEdge { center: arc.center, start, end, direction: arc.direction };
        // The sweep's midpoint lies on the chord's perpendicular through the center, on the
        // side the arc bulges toward; exactly one of the two perpendicular rays is in the sweep.
        let (dx, dy) = (i128::from(end.x_nm) - i128::from(start.x_nm), i128::from(end.y_nm) - i128::from(start.y_nm));
        let (mut bx, mut by) = (-dy, dx);
        if !ray_in_arc(edge, bx as f64, by as f64) {
            (bx, by) = (dy, -dx);
        }
        let (px, py) = (i128::from(p.x_nm) - i128::from(start.x_nm), i128::from(p.y_nm) - i128::from(start.y_nm));
        let on_bulge_side = px * bx + py * by > 0;
        let in_disk = squared_distance(arc.center, p) < squared_distance(arc.center, start);
        if on_bulge_side && in_disk {
            inside = !inside;
        }
    }
    inside
}

/// The edges of one outline drawing: every edge of a closed drawing, or the open chain's edges.
fn drawing_edges(drawing: &Drawing) -> Vec<ContourEdge> {
    let mut edges = drawing_contour_edges(&drawing.points, &drawing.arcs);
    if !drawing.closed {
        edges.pop();
    }
    edges
}

/// Validate a resolved board profile: straight-only profiles through the substrate exactly as
/// before; curved profiles with exact arc-aware contact checks of their closed contours, and
/// their open chains through the substrate.
fn validate_profile(profile: &[Drawing]) -> Result<(), String> {
    if profile.iter().all(|drawing| drawing.arcs.is_empty()) {
        let paths: Vec<OutlinePath> = profile.iter().map(to_drawing_outline_path).collect();
        return outline_contours(&paths).map(|_| ()).map_err(|error| error.to_string());
    }
    let closed: Vec<&Drawing> = profile.iter().filter(|drawing| drawing.closed).collect();
    validate_outline_set(&closed)?;
    let open: Vec<OutlinePath> = profile.iter().filter(|drawing| !drawing.closed).map(to_drawing_outline_path).collect();
    if !open.is_empty() {
        outline_contours(&open).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Resolve and validate the complete board profile (authored outline drawings + footprint-owned
/// cutouts and segments), mirroring [`BoardView::profile_drawings`].
pub(super) fn resolve_candidate_profile(view: BoardView<'_>, authored: &[Drawing], owned: &[Drawing]) -> Result<(), String> {
    let mut profile = authored.to_vec();
    view.resolve_profile(&mut profile, owned)?;
    validate_profile(&profile)
}

/// Join endpoint-connected components of open outline paths into valid closed contours, ignoring
/// incomplete or branched open chains so they stay on their current path.
fn open_outline_loops(open_paths: &[OutlinePath]) -> Vec<Vec<BoardPoint>> {
    if open_paths.is_empty() {
        return Vec::new();
    }
    let mut by_endpoint: BTreeMap<BoardPoint, Vec<usize>> = BTreeMap::new();
    let mut result = Vec::new();
    for (index, path) in open_paths.iter().enumerate() {
        let (Some(&first), Some(&last)) = (path.points.first(), path.points.last()) else {
            continue;
        };
        if first == last {
            if let Ok(loops) = outline_contours(std::slice::from_ref(path)) {
                result.extend(loops);
            }
            continue;
        }
        by_endpoint.entry(first).or_default().push(index);
        by_endpoint.entry(last).or_default().push(index);
    }
    let mut visited = vec![false; open_paths.len()];
    for start in 0..open_paths.len() {
        if visited[start] {
            continue;
        }
        let (Some(&first), Some(&last)) = (open_paths[start].points.first(), open_paths[start].points.last()) else {
            continue;
        };
        if first == last {
            visited[start] = true;
            continue;
        }
        let mut stack = vec![start];
        visited[start] = true;
        let mut component = Vec::new();
        while let Some(idx) = stack.pop() {
            component.push(open_paths[idx].clone());
            let pts = &open_paths[idx].points;
            for endpoint in [pts[0], pts[pts.len() - 1]] {
                if let Some(neighbors) = by_endpoint.get(&endpoint) {
                    for &next in neighbors {
                        if !visited[next] {
                            visited[next] = true;
                            stack.push(next);
                        }
                    }
                }
            }
        }
        if let Ok(loops) = outline_contours(&component) {
            result.extend(loops);
        }
    }
    result
}

/// One valid closed contour around an edited contour, with its circular-arc edges (none for
/// loops joined from open chains, which are classified by their chords).
struct OtherContour {
    points: Vec<Point>,
    arcs: Vec<DrawingArc>,
}

/// The straight-only other outline drawings around an edited contour (used by dimension edits).
pub(super) struct OtherOutlines {
    /// Valid closed contours: closed authored drawings, footprint-owned cutouts, and closed loops
    /// formed by open outline segments (authored or footprint-owned).
    pub(super) contours: Vec<Vec<BoardPoint>>,
    /// Raw edges of every other outline drawing, including drawings that do not form a valid
    /// contour (self-crossing, incomplete open chains), so new boundary can never touch or cross them.
    pub(super) edges: Vec<(BoardPoint, BoardPoint)>,
}

/// The other outline drawings around an edited contour, keeping circular-arc edges for exact
/// corner contact and nesting checks.
struct CornerOtherOutlines {
    /// Valid closed contours: closed authored drawings, footprint-owned cutouts, and closed loops
    /// formed by open outline segments (authored or footprint-owned).
    contours: Vec<OtherContour>,
    /// Raw edges (straight and circular) of every other outline drawing, including drawings that
    /// do not form a valid contour (self-crossing, incomplete open chains), so new boundary can
    /// never touch or cross them.
    edges: Vec<ContourEdge>,
}

/// Collect the straight-only outline drawings on outline layers other than `edited_index`, plus
/// footprint-owned outline paths.
pub(super) fn collect_other_outlines(items: &[Drawing], edited_index: usize, outline_layers: &BTreeSet<Uuid>, owned: &[Drawing]) -> OtherOutlines {
    let board = |point: Point| BoardPoint([point.x_nm, point.y_nm]);
    let collected = collect_corner_other_outlines(items, edited_index, outline_layers, owned);
    let contours = collected.contours.into_iter().map(|contour| contour.points.into_iter().map(board).collect()).collect();
    let edges = collected
        .edges
        .into_iter()
        .map(|edge| match edge {
            ContourEdge::Line(a, b) => (board(a), board(b)),
            ContourEdge::Arc(arc) => (board(arc.start), board(arc.end)),
        })
        .collect();
    OtherOutlines { contours, edges }
}

/// Collect the outline drawings (including circular-arc edges) on outline layers other than
/// `edited_index`, plus footprint-owned outline paths.
fn collect_corner_other_outlines(items: &[Drawing], edited_index: usize, outline_layers: &BTreeSet<Uuid>, owned: &[Drawing]) -> CornerOtherOutlines {
    let mut contours = Vec::new();
    let mut edges = Vec::new();
    let mut open_paths = Vec::new();
    let others = items
        .iter()
        .enumerate()
        .filter(|(index, item)| *index != edited_index && !item.is_anchored() && outline_layers.contains(&item.layer))
        .map(|(_, item)| item)
        .chain(owned);
    for item in others {
        edges.extend(drawing_edges(item));
        if item.closed {
            if validate_single_contour(&item.points, &item.arcs).is_ok() {
                contours.push(OtherContour { points: item.points.clone(), arcs: item.arcs.clone() });
            }
        } else {
            open_paths.push(to_drawing_outline_path(item));
        }
    }
    contours.extend(
        open_outline_loops(&open_paths).into_iter().map(|points| OtherContour {
            points: points.into_iter().map(|BoardPoint([x_nm, y_nm])| Point { x_nm, y_nm }).collect(),
            arcs: Vec::new(),
        }),
    );
    CornerOtherOutlines { contours, edges }
}

/// Whether any edge of `a` touches or crosses any edge of `b`.
fn edge_sets_meet(a: &[ContourEdge], b: &[ContourEdge]) -> bool {
    a.iter().any(|&u| b.iter().any(|&v| contour_edges_meet(u, v)))
}

/// Verify that replacing `before` with `after` introduces no new collision with any other contour
/// and preserves contour nesting (preventing a corner edit from turning an enclosed cut-out into
/// board material or swallowing another contour), even when unrelated contours elsewhere are invalid.
fn validate_edited_contour_against_others(
    style: CornerStyle,
    (before, before_arcs): (&[Point], &[DrawingArc]),
    (after, after_arcs): (&[Point], &[DrawingArc]),
    others: &CornerOtherOutlines,
    selected: &[usize],
) -> Result<(), CommandError> {
    let noun = style.title_noun();
    // Every new corner edge, and every shortened edge that rounding moved off its original edge,
    // is new boundary: it must not touch or cross any other outline drawing, whether or not that
    // drawing already touched the edited contour elsewhere, and whether or not that drawing forms
    // a valid contour.
    let (old, new_edges) = corner_boundary_edges((before, before_arcs), (after, after_arcs), selected);
    for edge in &new_edges {
        if others.edges.iter().any(|&other| boundary_edge_makes_new_contact(edge, &old, other)) {
            return Err(CommandError::InvalidParams(format!(
                "{noun} at {} would conflict with another board outline or cut-out: the new {} touches or crosses it.",
                format_corners(&edge.corners),
                edge.what
            )));
        }
    }

    let before_edges = drawing_contour_edges(before, before_arcs);
    let after_edges = drawing_contour_edges(after, after_arcs);
    for other in &others.contours {
        let other_edges = drawing_contour_edges(&other.points, &other.arcs);
        if edge_sets_meet(&before_edges, &other_edges) {
            continue;
        }
        if edge_sets_meet(&after_edges, &other_edges) {
            return Err(CommandError::InvalidParams(format!(
                "{noun} at {} would conflict with another board outline or cut-out: contours cross or touch each other",
                format_corners(selected)
            )));
        }
        // Nesting is compared for every pair that was clear before the edit, including when the
        // edited contour itself self-crossed before (the parity rule still classifies it).
        let before_contains_other = point_in_region(before, before_arcs, other.points[0]);
        let after_contains_other = point_in_region(after, after_arcs, other.points[0]);
        if before_contains_other && !after_contains_other {
            return Err(CommandError::InvalidParams(format!(
                "{noun} at {} would leave an enclosed cut-out outside the board outline.",
                format_corners(selected)
            )));
        }
        if !before_contains_other && after_contains_other {
            return Err(CommandError::InvalidParams(format!("{noun} at {} would enclose another board outline contour.", format_corners(selected))));
        }
        let other_contains_before = point_in_region(&other.points, &other.arcs, before[0]);
        let other_contains_after = point_in_region(&other.points, &other.arcs, after[0]);
        if other_contains_before != other_contains_after {
            return Err(CommandError::InvalidParams(format!(
                "{noun} at {} would change board outline nesting with another contour.",
                format_corners(selected)
            )));
        }
    }
    Ok(())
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
            return Err(CommandError::InvalidParams(format!("Corner {index} is not between two straight edges (degenerate adjoining edge).")));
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
            rays.insert(index, CornerRay { is_right_angle: false, tangent_nm, center_dist_nm, bisector: (bx / b_len, by / b_len), direction });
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
            if bounds_meet(contours[i].1, contours[j].1) && contours[i].0.iter().any(|&u| contours[j].0.iter().any(|&v| contour_edges_meet(u, v))) {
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
    if drawing.is_anchored() {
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

    // If this drawing is on a Board Outline layer, validate against the board's outline drawings
    // (closed and open) and footprint-owned outline contours. Full-profile validation runs when
    // the profile was valid beforehand; pairwise collision and nesting checks also run
    // independently of any unrelated pre-existing conflicts elsewhere on the board.
    let outline_layers: BTreeSet<Uuid> =
        view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id).collect();
    let is_outline_layer = outline_layers.contains(&drawing.layer);
    if is_outline_layer {
        let before_authored: Vec<Drawing> =
            data.items.iter().filter(|item| !item.is_anchored() && outline_layers.contains(&item.layer)).cloned().collect();
        let owned: Vec<Drawing> = view.footprint_outline().collect();
        let before_profile_valid = resolve_candidate_profile(view, &before_authored, &owned).is_ok();

        data.items[item_index].points = after.clone();
        data.items[item_index].arcs = after_arcs.clone();
        let after_authored: Vec<Drawing> =
            data.items.iter().filter(|item| !item.is_anchored() && outline_layers.contains(&item.layer)).cloned().collect();

        match resolve_candidate_profile(view, &after_authored, &owned) {
            // The substrate counted the resolved profile against its vertex limit.
            Ok(()) => {}
            Err(error) if before_profile_valid => {
                return Err(CommandError::InvalidParams(format!(
                    "{} at {} would conflict with another board outline or cut-out: {error}",
                    style.title_noun(),
                    format_corners(&selected)
                )));
            }
            // The profile was already invalid: still never let the edit push the combined
            // authored and footprint-owned outline past the substrate's vertex limit.
            Err(_) => {
                let total: usize = after_authored.iter().chain(&owned).map(|item| item.points.len()).sum();
                if total > MAX_PROFILE_POINTS {
                    return Err(CommandError::CapExceeded(format!(
                        "{} {} would give the board outline {total} vertices, including footprint-owned outlines, exceeding the {MAX_PROFILE_POINTS}-vertex limit.",
                        style.gerund(),
                        format_corners(&selected)
                    )));
                }
            }
        }

        let others = collect_corner_other_outlines(&data.items, item_index, &outline_layers, &owned);
        validate_edited_contour_against_others(style, (&before, &before_arcs), (&after, &after_arcs), &others, &selected)?;
    } else {
        data.items[item_index].points = after.clone();
        data.items[item_index].arcs = after_arcs.clone();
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
