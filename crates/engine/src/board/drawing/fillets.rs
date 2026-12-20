//! Mixed line/arc chains retain authored edges. All cuts use the original geometry,
//! so adjacent trims are checked together before an edit enters history.
use super::*;
use crate::board::{
    arc::{Direction, validate_arc_geometry},
    drc::{ContourEdge, contour_edge_crossings, contour_edges_meet},
    geometry::{ArcEdge, point_on_segment},
};

/// Keep arc-aware intersection and nesting tests identical to board DRC.
fn edges(d: &Drawing) -> Vec<ContourEdge> {
    let n = d.points.len();
    (0..if d.closed { n } else { n.saturating_sub(1) })
        .map(|i| {
            let (start, end) = (d.points[i], d.points[(i + 1) % n]);
            match d.arcs.binary_search_by_key(&i, |a| a.edge) {
                Ok(j) => {
                    let a = d.arcs[j];
                    ContourEdge::Arc(ArcEdge { start, end, center: a.center, direction: a.direction })
                }
                Err(_) => ContourEdge::Line(start, end),
            }
        })
        .collect()
}

/// Count ray crossings on the true sweep, including concave corners.
fn inside(p: Point, chain: &[ContourEdge]) -> Option<bool> {
    chain.iter().try_fold(false, |odd, &edge| Some(odd ^ (contour_edge_crossings(p, edge, true)? % 2 == 1)))
}

/// An unchanged arc or a straight subsegment can only retain existing contacts.
/// Test both ends exactly so a trim rounded off a diagonal is still checked.
fn retained(edge: ContourEdge, before: &[ContourEdge]) -> bool {
    before.iter().any(|&old| match (edge, old) {
        (ContourEdge::Line(s, e), ContourEdge::Line(a, b)) => point_on_segment(s, a, b) && point_on_segment(e, a, b),
        (ContourEdge::Arc(a), ContourEdge::Arc(b)) => a == b,
        _ => false,
    })
}

/// A new cut may end at an existing contact. Keep the straight chamfer's exact
/// crossing rules, but test curved edges on their actual sweeps.
fn new_contact(edge: ContourEdge, other: ContourEdge, before: &[ContourEdge]) -> bool {
    if !contour_edges_meet(edge, other) {
        return false;
    }
    let (ContourEdge::Line(s, e), ContourEdge::Line(c, d)) = (edge, other) else {
        return true;
    };
    let board = |p: Point| BoardPoint([p.x_nm, p.y_nm]);
    let lines = before.iter().filter_map(|&edge| match edge {
        ContourEdge::Line(a, b) => Some((board(a), board(b))),
        ContourEdge::Arc(_) => None,
    });
    new_line_contact(board(s), board(e), inside(s, before).is_none(), inside(e, before).is_none(), lines, board(c), board(d))
}

/// Reject new contacts, cuts through the same path, and a cut that skips an entire hole.
fn check(view: BoardView<'_>, items: &[Drawing], old: &Drawing, new: &Drawing, style: CornerStyle) -> Result<(), CommandError> {
    let layers: BTreeSet<_> = view.layers().into_iter().filter(|l| l.purpose == LayerPurpose::Outline).map(|l| l.id).collect();
    let outline = layers.contains(&old.layer);
    if !outline && style == CornerStyle::Round {
        return Err(CommandError::InvalidParams("Select a closed Board Outline drawing to round corners.".into()));
    }
    let before = edges(old);
    let after = edges(new);
    let mut total = after.len();
    for (i, &a) in after.iter().enumerate() {
        for (j, &b) in after.iter().enumerate().skip(i + 2) {
            if !(i == 0 && j + 1 == after.len()) && contour_edges_meet(a, b) {
                return Err(CommandError::InvalidParams("The edit would cross or touch another edge of this outline.".into()));
            }
        }
    }
    // Technical drawings must remain simple, but do not participate in the board profile.
    if !outline {
        return Ok(());
    }
    let changed: Vec<_> = after.iter().copied().filter(|&edge| !retained(edge, &before)).collect();
    if view.footprint_outline().next().is_some() {
        return Err(CommandError::InvalidParams("Curved outlines cannot yet be combined with footprint cutouts.".into()));
    }
    for d in items.iter().filter(|d| d.id != old.id && layers.contains(&d.layer) && !d.is_anchored()) {
        total += d.points.len();
        if total > MAX_PROFILE_POINTS {
            return Err(CommandError::CapExceeded("Board outline vertex limit exceeded.".into()));
        }
        let other = edges(d);
        // A point can switch sides when a cut repairs an existing intersection.
        // Only disjoint contours have a nesting relationship to preserve.
        let nesting_changed = || {
            (inside(d.points[0], &before) != inside(d.points[0], &after)
                || (d.closed && inside(old.points[0], &other) != inside(new.points[0], &other)))
                && !before.iter().any(|&a| other.iter().any(|&b| contour_edges_meet(a, b)))
        };
        if changed.iter().any(|&a| other.iter().any(|&b| new_contact(a, b, &before))) || nesting_changed() {
            return Err(CommandError::InvalidParams("The edit would cross, touch or pass another outline or cutout.".into()));
        }
    }
    Ok(())
}

/// [`check`] for a width or height edit of a chain with arcs, on any layer.
pub(in crate::board::drawing) fn check_resized(view: BoardView<'_>, items: &[Drawing], old: &Drawing, new: &Drawing) -> Result<(), CommandError> {
    check(view, items, old, new, CornerStyle::Chamfer)
}

struct Trim {
    endpoints: [Point; 2],
    arc: Option<(Point, Direction)>,
}

/// Build both tangent points from the shared sketch construction, retaining board Y-down winding.
fn trim(p: Point, corner: Point, q: Point, size: i64, style: CornerStyle, index: usize) -> Result<Trim, CommandError> {
    let bad = || CommandError::InvalidParams(format!("The requested size does not fit corner {index}."));
    if style == CornerStyle::Chamfer {
        return Ok(Trim {
            endpoints: [offset_along_edge(corner, p, size).ok_or_else(bad)?, offset_along_edge(corner, q, size).ok_or_else(bad)?],
            arc: None,
        });
    }
    let delta = |v: Point| [v.x_nm - corner.x_nm, v.y_nm - corner.y_nm];
    let [a, c, b] = pcbcraft_geometry::planar::corner_round(delta(p), delta(q), size).ok_or_else(bad)?;
    let at = |[x, y]: [i64; 2]| Point { x_nm: corner.x_nm + x, y_nm: corner.y_nm + y };
    let point = |v: Point| BoardPoint([v.x_nm, v.y_nm]);
    let direction = if turn(point(p), point(corner), point(q)) > 0 { Direction::Clockwise } else { Direction::Counterclockwise };
    Ok(Trim { endpoints: [at(a), at(b)], arc: Some((at(c), direction)) })
}

/// Rounding a trim to the nm grid can rotate a short residual line substantially.
/// Check both final neighbours (including another cut), not the original rays.
fn validate_joins(points: &[Point], arc: DrawingArc, size: i64, corner: usize) -> Result<(), CommandError> {
    let n = points.len();
    let i = arc.edge;
    validate_arc_geometry(arc.center, points[i], points[(i + 1) % n])
        .map_err(|err| CommandError::InvalidParams(format!("Cannot fit a tangent arc at corner {corner}: {err}.")))?;
    for (join, other) in [(i, (i + n - 1) % n), ((i + 1) % n, (i + 2) % n)] {
        let p = points[join];
        let (dx, dy) = (points[other].x_nm - p.x_nm, points[other].y_nm - p.y_nm);
        let (rx, ry) = (p.x_nm - arc.center.x_nm, p.y_nm - arc.center.y_nm);
        let dot = i128::from(dx) * i128::from(rx) + i128::from(dy) * i128::from(ry);
        // Two independently rounded coordinates per vector: allow 2 nm of tangent projection.
        if dot.abs() as f64 > 2. * (dx as f64).hypot(dy as f64) || ((rx as f64).hypot(ry as f64) - size as f64).abs() > 1.5 {
            return Err(CommandError::InvalidParams(format!("Cannot fit a tangent arc at corner {corner} on the nanometer grid.")));
        }
    }
    Ok(())
}

/// Split only the selected straight joins and reindex untouched arcs in path order.
pub(super) fn plan(
    project: &Project,
    view: BoardView<'_>,
    mut data: Drawings,
    index: usize,
    style: CornerStyle,
    size_nm: i64,
    requested: Option<&[usize]>,
) -> Result<(OutlineCornerPlan, Drawings), CommandError> {
    let old = &data.items[index];
    let eligible = eligible_corners(old);
    let corners = resolve_corners(old.id, &old.points, Some(requested.unwrap_or(&eligible)))?;
    if let Some(i) = corners.iter().find(|i| eligible.binary_search(i).is_err()) {
        return Err(CommandError::InvalidParams(format!("Corner {i} is not between two straight edges.")));
    }
    let n = old.points.len();
    if n + corners.len() > MAX_POINTS {
        return Err(CommandError::CapExceeded("Too many points after editing corners.".into()));
    }
    let mut next = old.clone();
    next.points.clear();
    next.arcs.clear();
    let mut starts = Vec::with_capacity(n);
    let mut joins = Vec::new();
    for (i, &p) in old.points.iter().enumerate() {
        starts.push(next.points.len());
        if corners.binary_search(&i).is_ok() {
            let Trim { endpoints, arc } = trim(old.points[(i + n - 1) % n], p, old.points[(i + 1) % n], size_nm, style, i)?;
            if let Some((center, direction)) = arc {
                let arc = DrawingArc { edge: next.points.len(), center, direction };
                joins.push((i, arc));
                next.arcs.push(arc);
            }
            next.points.extend(endpoints);
        } else {
            if let Ok(j) = old.arcs.binary_search_by_key(&i, |a| a.edge) {
                next.arcs.push(DrawingArc { edge: next.points.len(), ..old.arcs[j] });
            }
            next.points.push(p);
        }
    }
    for i in 0..n {
        let j = (i + 1) % n;
        let b = starts[j];
        let a = (b + next.points.len() - 1) % next.points.len();
        let dot = |u: i64, v: i64| i128::from(u) * i128::from(v);
        if dot(old.points[j].x_nm - old.points[i].x_nm, next.points[b].x_nm - next.points[a].x_nm)
            + dot(old.points[j].y_nm - old.points[i].y_nm, next.points[b].y_nm - next.points[a].y_nm)
            <= 0
        {
            return Err(CommandError::InvalidParams(format!(
                "Trims at corner {i} and corner {j} meet or overlap on edge {i}. Reduce the corner size."
            )));
        }
    }
    // Report generated arc failures with the original corner before validating the whole drawing.
    for (corner, arc) in joins {
        validate_joins(&next.points, arc, size_nm, corner)?;
    }
    next.validate().map_err(CommandError::InvalidParams)?;
    check(view, &data.items, old, &next, style)?;
    let plan = OutlineCornerPlan {
        drawing: old.id,
        style,
        size_nm,
        corners,
        before: old.points.clone(),
        after: next.points.clone(),
        arcs: next.arcs.clone(),
    };
    data.items[index] = next;
    data.validate(project).map_err(CommandError::InvalidParams)?;
    Ok((plan, data))
}

impl BoardView<'_> {
    /// Validate a tangent solve against the current board before issuing SET_DRAWING.
    /// The two shortened lines must retain their direction and the arc its sweep.
    pub fn preview_corner_radius(self, id: Uuid, edge: usize, start: Point, center: Point, end: Point) -> Result<Drawing, String> {
        let items = self.drawings();
        let old = items.iter().find(|d| d.id == id).ok_or("Select an outline.")?;
        let n = old.points.len();
        let j = old.arcs.binary_search_by_key(&edge, |arc| arc.edge).map_err(|_| "Select a rounded corner.")?;
        if !old.closed || n < 4 || old.arcs.iter().any(|arc| arc.edge == (edge + n - 1) % n || arc.edge == (edge + 1) % n) {
            return Err("Select a round between straight lines.".into());
        }
        for (i, k, to) in [((edge + n - 1) % n, edge, start), ((edge + 2) % n, (edge + 1) % n, end)] {
            let a = old.points[i];
            let b = old.points[k];
            if i128::from(b.x_nm - a.x_nm) * i128::from(to.x_nm - a.x_nm) + i128::from(b.y_nm - a.y_nm) * i128::from(to.y_nm - a.y_nm) <= 0 {
                return Err("This radius would consume an adjoining edge.".into());
            }
        }
        let mut next = old.clone();
        next.points[edge] = start;
        next.points[(edge + 1) % n] = end;
        next.arcs[j].center = center;
        next.validate()?;
        if next.arc_geometry(&next.arcs[j])?.sweep() >= std::f64::consts::PI {
            return Err("The requested radius reverses the bend.".into());
        }
        check(self, &items, old, &next, CornerStyle::Round).map_err(|e| e.to_string())?;
        Ok(next)
    }
}
