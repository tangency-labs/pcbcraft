//! Corner treatments (chamfer and round) for closed board outline drawings.
//!
//! Every corner edit validates atomically before mutating the project, returns exact preview
//! geometry under `dry_run: true`, and commits native lines and arcs as one undo step.

#[path = "fillets.rs"]
mod fillets;
use super::{Drawing, DrawingArc, Drawings, MAX_FILLED_POINTS, MAX_POINTS};
use crate::{
    CommandError, Project, Session,
    board::{setup::LayerPurpose, view::BoardView},
    schematic::{MAX_CENTER_NM, Point},
};
pub(super) use fillets::check_resized;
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
    /// Trim the adjoining lines to an arc of radius `size_nm`.
    #[serde(alias = "fillet")]
    Round,
}

impl CornerStyle {
    /// Stable wire name of this corner style.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chamfer => "chamfer",
            Self::Round => "round",
        }
    }

    /// Parse a wire corner style name.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "chamfer" => Some(Self::Chamfer),
            "round" | "fillet" => Some(Self::Round),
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
    /// Chamfer setback or fillet radius in nanometres.
    pub size_nm: i64,
    /// Canonical ascending 0-based corner indices edited on `before`.
    pub corners: Vec<usize>,
    /// Vertices before the edit.
    pub before: Vec<Point>,
    /// Vertices after the edit.
    pub after: Vec<Point>,
    /// Arc indices address the new vertices, including any pre-existing arcs.
    pub arcs: Vec<DrawingArc>,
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
    if !drawing.closed || drawing.is_anchored() || drawing.points.len() < 3 {
        return Vec::new();
    }
    let n = drawing.points.len();
    let curved: BTreeSet<_> = drawing.arcs.iter().flat_map(|a| [a.edge, (a.edge + 1) % n]).collect();
    (0..n).filter(|index| !curved.contains(index) && classify_corner(&drawing.points, *index) == CornerKind::StraightCorner).collect()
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

/// Convert closed engine points to geometry substrate points for contour validation.
pub(super) fn to_outline_path(points: &[Point]) -> OutlinePath {
    OutlinePath { points: points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect(), closed: true }
}

/// Convert an authored or footprint-owned outline drawing into a substrate path, preserving
/// whether it is closed or an open segment chain.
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
fn contour_edges(points: &[BoardPoint]) -> impl Iterator<Item = (BoardPoint, BoardPoint)> + Clone + '_ {
    points.iter().copied().zip(points.iter().copied().cycle().skip(1))
}

/// Whether any edge of closed contour `a` touches or crosses any edge of closed contour `b`.
pub(super) fn contours_intersect(a: &[BoardPoint], b: &[BoardPoint]) -> bool {
    contour_edges(a).any(|(a0, a1)| contour_edges(b).any(|(b0, b1)| segments_intersect(a0, a1, b0, b1)))
}

/// Whether `p` lies on the closed segment `(a, b)`, exactly in integer nanometres.
fn on_segment(a: BoardPoint, b: BoardPoint, p: BoardPoint) -> bool {
    turn(a, b, p) == 0 && between(a, b, p)
}

/// Whether `p` lies exactly on any edge of closed contour `contour`, including the closing edge.
fn on_contour(contour: &[BoardPoint], p: BoardPoint) -> bool {
    contour_edges(contour).any(|(a, b)| on_segment(a, b, p))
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

/// Whether new-boundary edge `(s, e)` (a chamfer cut, or an adjoining edge whose rounded endpoint
/// left its original edge) touches or crosses segment `(c, d)` at a point that is new boundary. A
/// contact is old only when its point lies exactly on the original contour `old` (any of its edges):
/// the original contour then touched `(c, d)` there already. For an endpoint of the edge this is
/// `s_on_old` / `e_on_old` (precomputed against `old`); a contact inside the edge (an endpoint of
/// `(c, d)`, or a proper crossing) is tested against `old` directly. Points off the original
/// contour, such as an endpoint rounded off its diagonal original edge, get no exemption, and a
/// collinear overlap longer than one point is always new.
fn edge_makes_new_contact(s: BoardPoint, e: BoardPoint, s_on_old: bool, e_on_old: bool, old: &[BoardPoint], c: BoardPoint, d: BoardPoint) -> bool {
    new_line_contact(s, e, s_on_old, e_on_old, contour_edges(old), c, d)
}

/// Compare a straight cut against the original straight segments. Mixed paths pass only
/// actual segments here so an arc's chord can never excuse a new crossing.
fn new_line_contact(
    s: BoardPoint,
    e: BoardPoint,
    s_on_old: bool,
    e_on_old: bool,
    mut old: impl Iterator<Item = (BoardPoint, BoardPoint)> + Clone,
    c: BoardPoint,
    d: BoardPoint,
) -> bool {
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
    if [c, d].into_iter().any(|p| inside_edge(p) && !old.clone().any(|(a, b)| on_segment(a, b, p))) {
        return true;
    }
    if se_c.signum() * se_d.signum() < 0
        && turn(c, d, s).signum() * turn(c, d, e).signum() < 0
        && !old.any(|(a, b)| crossing_on_segment(s, e, c, d, a, b))
    {
        return true;
    }
    // The one shared point is an endpoint: new unless that endpoint lies on the old contour.
    (!s_on_old && on_segment(c, d, s)) || (!e_on_old && on_segment(c, d, e))
}

/// One edge of the edited contour that is new boundary: the corners that made it, its endpoints,
/// and whether each endpoint lies exactly on the original contour (on any of its edges, not only
/// the edge it was measured along).
struct NewBoundaryEdge {
    corners: Vec<usize>,
    start: BoardPoint,
    start_on_old: bool,
    end: BoardPoint,
    end_on_old: bool,
}

/// Every edge of `after` that is new boundary: each chamfer cut, and each shortened edge whose
/// rounded cut endpoint left its original edge (on a diagonal edge, rounding to whole nanometres
/// can move the endpoint off the edge, so the shortened edge no longer lies on the old one). A
/// shortened edge whose two endpoints both lie exactly on its original edge is part of that edge
/// and is not listed.
fn new_boundary_edges(before: &[Point], after: &[Point], selected: &[usize]) -> Vec<NewBoundaryEdge> {
    let n = before.len();
    let board = |point: Point| BoardPoint([point.x_nm, point.y_nm]);
    let old: Vec<BoardPoint> = before.iter().copied().map(board).collect();
    let cuts: BTreeMap<usize, (BoardPoint, BoardPoint)> =
        cut_segments(after, selected).into_iter().map(|(corner, start, end)| (corner, (start, end))).collect();
    let mut edges = Vec::new();
    // The cut starts on the old edge into `corner` and ends on the old edge out of it, unless
    // rounding moved an endpoint off that edge (it may then still lie on another original edge).
    for (&corner, &(start, end)) in &cuts {
        edges.push(NewBoundaryEdge { corners: vec![corner], start, start_on_old: on_contour(&old, start), end, end_on_old: on_contour(&old, end) });
    }
    // The edge of `after` that replaces original edge (a, b) runs from the end of a's cut (or a)
    // to the start of b's cut (or b).
    for a in 0..n {
        let b = (a + 1) % n;
        let (pa, pb) = (board(before[a]), board(before[b]));
        let start = cuts.get(&a).map_or(pa, |&(_, end)| end);
        let end = cuts.get(&b).map_or(pb, |&(start, _)| start);
        let (start_on_edge, end_on_edge) = (on_segment(pa, pb, start), on_segment(pa, pb, end));
        if start_on_edge && end_on_edge {
            continue;
        }
        let mut corners: Vec<usize> = [(a, start_on_edge), (b, end_on_edge)].into_iter().filter(|&(_, on_edge)| !on_edge).map(|(c, _)| c).collect();
        corners.sort_unstable();
        edges.push(NewBoundaryEdge { corners, start, start_on_old: on_contour(&old, start), end, end_on_old: on_contour(&old, end) });
    }
    edges
}

/// The chamfer cut segments of `after`, one per corner of ascending `selected`, each paired with
/// the corner it replaces.
fn cut_segments(after: &[Point], selected: &[usize]) -> Vec<(usize, BoardPoint, BoardPoint)> {
    let board = |point: Point| BoardPoint([point.x_nm, point.y_nm]);
    selected.iter().enumerate().map(|(rank, &corner)| (corner, board(after[corner + rank]), board(after[corner + rank + 1]))).collect()
}

/// Half-open horizontal ray parity test for strict interior containment of `p` in simple closed
/// contour `points` (matches `pcbcraft_geometry::substrate`'s nesting classification).
pub(super) fn point_in_polygon(points: &[BoardPoint], p: BoardPoint) -> bool {
    contour_edges(points).fold(false, |inside, (a, b)| {
        let (ay, by, py) = (a.0[1], b.0[1], p.0[1]);
        inside ^ ((ay > py) != (by > py) && ((turn(a, b, p) > 0) == (by > ay)))
    })
}

/// Resolve and validate the complete board profile (authored outline drawings + footprint-owned
/// cutouts and segments), mirroring [`BoardView::profile_drawings`].
pub(super) fn resolve_candidate_profile(view: BoardView<'_>, authored: &[Drawing], owned: &[Drawing]) -> Result<Vec<Vec<BoardPoint>>, String> {
    let mut profile = authored.to_vec();
    view.resolve_profile(&mut profile, owned)?;
    let paths: Vec<OutlinePath> = profile.iter().map(to_drawing_outline_path).collect();
    outline_contours(&paths).map_err(|error| error.to_string())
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

/// The other outline drawings around an edited contour: the valid closed contours used for
/// nesting checks, and the raw edges of every drawing used for contact checks.
pub(super) struct OtherOutlines {
    /// Valid closed contours: closed authored drawings, footprint-owned cutouts, and closed loops
    /// formed by open outline segments (authored or footprint-owned).
    pub(super) contours: Vec<Vec<BoardPoint>>,
    /// Raw edges of every other outline drawing, including drawings that do not form a valid
    /// contour (self-crossing, incomplete open chains), so new boundary can never touch or cross them.
    pub(super) edges: Vec<(BoardPoint, BoardPoint)>,
}

/// Collect the outline drawings on outline layers other than `edited_index`, plus
/// footprint-owned outline paths.
pub(super) fn collect_other_outlines(items: &[Drawing], edited_index: usize, outline_layers: &BTreeSet<Uuid>, owned: &[Drawing]) -> OtherOutlines {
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
        let path = to_drawing_outline_path(item);
        edges.extend(path.points.windows(2).map(|pair| (pair[0], pair[1])));
        if item.closed {
            if let (Some(&first), Some(&last)) = (path.points.first(), path.points.last()) {
                edges.push((last, first));
            }
            if let Ok(loops) = outline_contours(std::slice::from_ref(&path)) {
                contours.extend(loops);
            }
        } else {
            open_paths.push(path);
        }
    }
    contours.extend(open_outline_loops(&open_paths));
    OtherOutlines { contours, edges }
}

/// Verify that replacing `before` with `after` introduces no new collision with any other contour
/// and preserves contour nesting (preventing a chamfer from turning an enclosed cut-out into board
/// material or swallowing another contour), even when unrelated contours elsewhere are invalid.
fn validate_edited_contour_against_others(before: &[Point], after: &[Point], others: &OtherOutlines, selected: &[usize]) -> Result<(), CommandError> {
    // Every chamfer cut, and every shortened edge that rounding moved off its original edge, is
    // new boundary: it must not touch or cross any other outline drawing, whether or not that
    // drawing already touched the edited contour elsewhere, and whether or not that drawing forms
    // a valid contour.
    let old = to_outline_path(before).points;
    for edge in new_boundary_edges(before, after, selected) {
        if others.edges.iter().any(|&(c, d)| edge_makes_new_contact(edge.start, edge.end, edge.start_on_old, edge.end_on_old, &old, c, d)) {
            return Err(CommandError::InvalidParams(format!(
                "Chamfer at {} would conflict with another board outline or cut-out: the new boundary touches or crosses it.",
                format_corners(&edge.corners)
            )));
        }
    }

    let before_path = to_outline_path(before);
    let after_path = to_outline_path(after);
    let before_pts = &before_path.points;
    let after_pts = &after_path.points;
    let before_self_valid = outline_contours(std::slice::from_ref(&before_path)).is_ok();

    for other_loop in &others.contours {
        let other_path = OutlinePath { points: other_loop.clone(), closed: true };
        let before_clear = if before_self_valid {
            outline_contours(&[before_path.clone(), other_path.clone()]).is_ok()
        } else {
            !contours_intersect(before_pts, other_loop)
        };
        if !before_clear {
            continue;
        }
        outline_contours(&[after_path.clone(), other_path]).map_err(|error| {
            CommandError::InvalidParams(format!(
                "Chamfer at {} would conflict with another board outline or cut-out: {error}",
                format_corners(selected)
            ))
        })?;
        // Nesting is compared for every pair that was clear before the edit, including when the
        // edited contour itself self-crossed before (the parity rule still classifies it).
        let before_contains_other = point_in_polygon(before_pts, other_loop[0]);
        let after_contains_other = point_in_polygon(after_pts, other_loop[0]);
        if before_contains_other && !after_contains_other {
            return Err(CommandError::InvalidParams(format!(
                "Chamfer at {} would leave an enclosed cut-out outside the board outline.",
                format_corners(selected)
            )));
        }
        if !before_contains_other && after_contains_other {
            return Err(CommandError::InvalidParams(format!("Chamfer at {} would enclose another board outline contour.", format_corners(selected))));
        }
        let other_contains_before = point_in_polygon(other_loop, before_pts[0]);
        let other_contains_after = point_in_polygon(other_loop, after_pts[0]);
        if other_contains_before != other_contains_after {
            return Err(CommandError::InvalidParams(format!(
                "Chamfer at {} would change board outline nesting with another contour.",
                format_corners(selected)
            )));
        }
    }
    Ok(())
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
        return Err(CommandError::InvalidParams(format!("Corner size must be between 1 and {MAX_CENTER_NM} nm.")));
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
    if !drawing.closed || drawing.points.len() < 3 {
        return Err(CommandError::InvalidParams(format!(
            "Outline drawing {drawing_id} is not a closed chain; close the outline before editing corners."
        )));
    }
    let before = drawing.points.clone();
    if style == CornerStyle::Round || !drawing.arcs.is_empty() {
        return fillets::plan(project, view, data, item_index, style, size_nm, corners);
    }
    let selected = resolve_corners(drawing_id, &before, corners)?;
    let after = compute_chamfer_points(&before, &selected, size_nm)?;
    let max_points = if drawing.filled { MAX_FILLED_POINTS } else { MAX_POINTS };
    if after.len() > max_points {
        return Err(CommandError::CapExceeded(format!(
            "Chamfering {} would produce {} vertices, exceeding the {max_points}-vertex limit.",
            format_corners(&selected),
            after.len()
        )));
    }

    // Reject self-intersecting or degenerate resulting contours.
    outline_contours(&[to_outline_path(&after)])
        .map_err(|error| CommandError::InvalidParams(format!("Chamfer at {} would create an invalid outline: {error}", format_corners(&selected))))?;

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
        let after_authored: Vec<Drawing> =
            data.items.iter().filter(|item| !item.is_anchored() && outline_layers.contains(&item.layer)).cloned().collect();

        match resolve_candidate_profile(view, &after_authored, &owned) {
            // The substrate counted the resolved profile against its vertex limit.
            Ok(_) => {}
            Err(error) if before_profile_valid => {
                return Err(CommandError::InvalidParams(format!(
                    "Chamfer at {} would conflict with another board outline or cut-out: {error}",
                    format_corners(&selected)
                )));
            }
            // The profile was already invalid: still never let the edit push the combined
            // authored and footprint-owned outline past the substrate's vertex limit.
            Err(_) => {
                let total: usize = after_authored.iter().chain(&owned).map(|item| item.points.len()).sum();
                if total > MAX_PROFILE_POINTS {
                    return Err(CommandError::CapExceeded(format!(
                        "Chamfering {} would give the board outline {total} vertices, including footprint-owned outlines, exceeding the {MAX_PROFILE_POINTS}-vertex limit.",
                        format_corners(&selected)
                    )));
                }
            }
        }

        let others = collect_other_outlines(&data.items, item_index, &outline_layers, &owned);
        validate_edited_contour_against_others(&before, &after, &others, &selected)?;
    } else {
        data.items[item_index].points = after.clone();
    }
    data.validate(project).map_err(CommandError::InvalidParams)?;

    let plan = OutlineCornerPlan { drawing: drawing_id, style, size_nm, corners: selected, before, after, arcs: Vec::new() };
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
        let drawing_id: Uuid =
            serde_json::from_value(params["drawing"].clone()).map_err(|error| CommandError::InvalidParams(format!("`drawing` {error}")))?;
        let style_str =
            params["style"].as_str().ok_or_else(|| CommandError::InvalidParams("`style` must be a supported corner style string.".into()))?;
        let style = CornerStyle::parse(style_str)
            .ok_or_else(|| CommandError::InvalidParams(format!("Unsupported corner style `{style_str}`; supported: chamfer, round, fillet.")))?;
        let size_nm =
            params["size_nm"].as_i64().ok_or_else(|| CommandError::InvalidParams("`size_nm` must be a positive integer in nanometers.".into()))?;
        let corners = parse_corners_param(params)?;
        let dry_run = match params.get("dry_run") {
            None => false,
            Some(value) => value.as_bool().ok_or_else(|| CommandError::InvalidParams("`dry_run` must be a boolean.".into()))?,
        };
        let (plan, data) = plan_outline_corners(project, view, drawing_id, style, size_nm, corners.as_deref())?;
        let changed = plan.before != plan.after;
        if changed {
            let mut next = project.clone();
            let board = std::sync::Arc::make_mut(&mut next.board);
            board.outline = None;
            board.drawings = Some(data);
            if dry_run {
                crate::board::plane_zone::sync_tied_zones(project, &mut next)?;
            } else {
                self.change(next)?;
            }
        }
        Ok(json!({
            "revision": self.revision,
            "outline_corners": {
                "drawing": plan.drawing,
                "style": style_str,
                "size_nm": plan.size_nm,
                "corners": plan.corners,
                "dry_run": dry_run,
                "changed": changed,
                "before": plan.before,
                "after": plan.after,
                "arcs": plan.arcs
            }
        }))
    }
}

#[cfg(test)]
#[path = "corners_tests.rs"]
mod tests;
