//! Assemble KiCad outline centerlines into native closed board drawings.

use super::{local, routing};
use crate::{
    CommandError, Project,
    board::{
        arc::Direction,
        drawing::{Drawing, Drawings},
        setup::LayerPurpose,
    },
    kicad_import::Report,
    schematic::Point,
};
use pcbcraft_geometry::substrate::{BoardPoint, OutlinePath};
use pcbcraft_kicad::board::Edge;
use std::{
    collections::{BTreeMap, BTreeSet},
    f64::consts::TAU,
    sync::Arc,
};

/// Place one closed drawing per validated exterior or cutout on the native outline layer.
/// When `allow_open` is true, also place each open path as an open drawing.
/// Drawings are published only after validation succeeds.
pub(super) fn import(project: &mut Project, edges: &[Edge], allow_open: bool, report: &mut Report) -> Result<(), CommandError> {
    if edges.is_empty() {
        return Ok(());
    }
    let layer = project
        .board
        .setup
        .as_ref()
        .and_then(|setup| setup.layers().iter().find(|layer| layer.purpose == LayerPurpose::Outline))
        .ok_or_else(|| invalid("native Board Outline layer is unavailable"))?
        .id;
    let LocalOutline { closed: contours, open } = contours(edges, allow_open, report)?;
    let mut drawings = Drawings::default();
    for contour in contours {
        drawings.items.push(Drawing {
            id: crate::fresh_id()?,
            layer,
            points: contour,
            closed: true,
            filled: false,
            stroke_nm: None,
            arcs: Vec::new(),
            text: None,
            code: None,
        });
    }
    for points in open {
        drawings.items.push(Drawing {
            id: crate::fresh_id()?,
            layer,
            points,
            closed: false,
            filled: false,
            stroke_nm: None,
            arcs: Vec::new(),
            text: None,
            code: None,
        });
    }
    drawings.validate(project).map_err(|reason| invalid(&reason))?;
    Arc::make_mut(&mut project.board).drawings = Some(drawings);
    Ok(())
}

/// Classify closed footprint contours in the complete stock profile. Preserve owned
/// exteriors as two joined outline paths and leave enclosed cutouts under the placement validator.
pub(super) fn classify_footprint_exteriors(project: &mut Project) -> Result<(), CommandError> {
    let Some(view) = project.boards().next() else { return Ok(()) };
    let owned: Vec<_> = view.footprint_outline().collect();
    if !owned.iter().any(|path| path.closed) {
        return Ok(());
    }
    // Board Outline is the only drawing layer populated at this stage of import.
    let paths: Vec<_> = view
        .drawings()
        .into_iter()
        .chain(owned)
        .map(|drawing| OutlinePath { points: drawing.points.into_iter().map(|p| BoardPoint([p.x_nm, p.y_nm])).collect(), closed: drawing.closed })
        .collect();
    // An unresolved source outline keeps its paths and is reported by the profile check.
    let Ok(exteriors) = pcbcraft_geometry::substrate::outline_exteriors(&paths) else { return Ok(()) };
    let exteriors: BTreeSet<_> = exteriors.into_iter().collect();
    let mut changes = Vec::new();
    for footprint in project.board.footprints() {
        let Some(definition) = project.board.definition_for(footprint) else { continue };
        let indices: Vec<_> = definition
            .outline_cutouts
            .iter()
            .enumerate()
            .filter_map(|(index, ring)| {
                let points: Vec<_> = ring
                    .iter()
                    .map(|&p| {
                        let placed = footprint.point(p);
                        BoardPoint([placed.x_nm, placed.y_nm])
                    })
                    .collect();
                exteriors.contains(&points).then_some(index)
            })
            .collect();
        if !indices.is_empty() {
            changes.push((definition.key(), indices));
        }
    }
    let board = Arc::make_mut(&mut project.board);
    for (key, indices) in changes {
        let definition = Arc::make_mut(board.definitions.get_mut(&key).ok_or_else(|| invalid("missing footprint outline owner"))?);
        for index in indices.into_iter().rev() {
            let ring = definition.outline_cutouts.remove(index);
            let middle = ring.len() / 2;
            definition.outline_segments.push(ring[..=middle].to_vec());
            definition.outline_segments.push(ring[middle..].iter().copied().chain(std::iter::once(ring[0])).collect());
        }
        definition.validate().map_err(|error| invalid(&error))?;
    }
    Ok(())
}

/// Assemble either board-space or footprint-local paths with the same endpoint and curve policy.
#[derive(Default)]
pub(super) struct LocalOutline {
    pub closed: Vec<Vec<Point>>,
    pub open: Vec<Vec<Point>>,
}

/// Assemble the closed contours and, when allowed, retain open paths for placed profile assembly.
pub(super) fn contours(edges: &[Edge], allow_open: bool, report: &mut Report) -> Result<LocalOutline, CommandError> {
    if edges.is_empty() {
        return Ok(LocalOutline::default());
    }
    let mut total_points = 0;
    let mut curved = 0;
    let mut paths = Vec::with_capacity(edges.len());
    for (index, edge) in edges.iter().enumerate() {
        let path = path(edge).map_err(|reason| invalid(&format!("record {}: {reason}", index + 1)))?;
        total_points += path.points.len();
        if total_points > 4096 {
            return Err(invalid("outline exceeds the 4,096-point limit"));
        }
        curved += usize::from(matches!(edge, Edge::Arc(..) | Edge::Circle(..)));
        paths.push(path);
    }
    let repaired = repair_joins(&mut paths);
    let open = if allow_open { take_open_paths(&mut paths)? } else { Vec::new() };
    let points = |vertices: Vec<BoardPoint>| vertices.into_iter().map(|BoardPoint([x_nm, y_nm])| Point { x_nm, y_nm }).collect();
    let closed = if paths.is_empty() {
        Vec::new()
    } else {
        pcbcraft_geometry::substrate::outline_contours(&paths).map_err(|error| invalid(&error.to_string()))?.into_iter().map(points).collect()
    };
    let open = open.into_iter().map(|path| points(path.points)).collect();
    if repaired > 0 {
        report.add("Board Outline joins repaired within 5 µm", repaired);
    }
    if curved > 0 {
        report.add("curved Board Outline segments converted to chords within 10 µm", curved);
    }
    Ok(LocalOutline { closed, open })
}

/// Split paths with free endpoints from components that already close locally.
fn take_open_paths(paths: &mut Vec<OutlinePath>) -> Result<Vec<OutlinePath>, CommandError> {
    let mut incident = BTreeMap::<_, Vec<usize>>::new();
    for (index, path) in paths.iter().enumerate() {
        if !path.closed && path.points.first() != path.points.last() {
            for point in [path.points[0], path.points[path.points.len() - 1]] {
                incident.entry(point).or_default().push(index);
            }
        }
    }
    if incident.values().any(|edges| edges.len() > 2) {
        return Err(invalid("Board Outline endpoints must form unbranched paths"));
    }
    let mut open = vec![false; paths.len()];
    let mut stack: Vec<_> = incident.values().filter(|edges| edges.len() == 1).map(|edges| edges[0]).collect();
    while let Some(index) = stack.pop() {
        if std::mem::replace(&mut open[index], true) {
            continue;
        }
        let path = &paths[index];
        for point in [path.points[0], path.points[path.points.len() - 1]] {
            stack.extend(incident[&point].iter().copied().filter(|&next| !open[next]));
        }
    }
    let (open, closed) = std::mem::take(paths).into_iter().zip(open).partition::<Vec<_>, _>(|(_, open)| *open);
    paths.extend(closed.into_iter().map(|(path, _)| path));
    Ok(open.into_iter().map(|(path, _)| path).collect())
}

/// Close only mutually unique near-misses between otherwise unmatched endpoints. Existing
/// exact joints remain fixed. The shared contour validator checks the repaired topology.
fn repair_joins(paths: &mut [OutlinePath]) -> usize {
    const JOIN_NM: i64 = 5_000;
    let mut uses = BTreeMap::<_, Vec<_>>::new();
    for (path, outline) in paths.iter().enumerate().filter(|(_, outline)| !outline.closed) {
        for point in [0, outline.points.len() - 1] {
            uses.entry(outline.points[point]).or_default().push((path, point));
        }
    }
    let unmatched: Vec<_> = uses
        .into_iter()
        .filter_map(|(point, uses)| {
            let [location] = uses.as_slice() else { return None };
            Some((point, *location))
        })
        .collect();
    let mut repaired = 0;
    let close = |a: BoardPoint, b: BoardPoint| {
        let [dx, dy] = [a.0[0] - b.0[0], a.0[1] - b.0[1]];
        dx.abs() <= JOIN_NM && dy.abs() <= JOIN_NM && dx * dx + dy * dy <= JOIN_NM * JOIN_NM
    };
    let unique_neighbor = |point: BoardPoint| {
        let mut matches = unmatched.iter().enumerate().filter(|(_, (other, _))| *other != point && close(point, *other));
        let (index, _) = matches.next()?;
        matches.next().is_none().then_some(index)
    };
    for (index, &(a, (path, point))) in unmatched.iter().enumerate() {
        if let Some(other) = unique_neighbor(a).filter(|&other| other > index) {
            let (b, (other_path, other_point)) = unmatched[other];
            if unique_neighbor(b) == Some(index) {
                let joined = BoardPoint([a.0[0].midpoint(b.0[0]), a.0[1].midpoint(b.0[1])]);
                paths[path].points[point] = joined;
                paths[other_path].points[other_point] = joined;
                repaired += 1;
            }
        }
    }
    repaired
}

/// Decode exact endpoints and approximate only curves, preserving endpoint joins at source positions.
fn path(edge: &Edge) -> Result<OutlinePath, &'static str> {
    let xy = |point: pcbcraft_kicad::Point| BoardPoint([point.x_nm, point.y_nm]);
    let (points, closed) = match *edge {
        Edge::Line(start, end) => (vec![xy(start), xy(end)], false),
        Edge::Arc(start, mid, end) => {
            let (center, direction) = routing::circle(local(start, false), local(mid, false), local(end, false))?;
            if !crate::wire::valid_point(&center) {
                return Err("arc center lies outside native bounds");
            }
            let center = BoardPoint([center.x_nm, center.y_nm]);
            let start = xy(start);
            let end = xy(end);
            let angle = |BoardPoint([x, y]): BoardPoint| ((y as f64) - center.0[1] as f64).atan2((x as f64) - center.0[0] as f64);
            let sweep = match direction {
                Direction::Clockwise => (angle(end) - angle(start)).rem_euclid(TAU),
                Direction::Counterclockwise => -(angle(start) - angle(end)).rem_euclid(TAU),
            };
            let mut points = chords(center, start, angle(start), sweep, false)?;
            *points.last_mut().ok_or("arc has no endpoint")? = end;
            (points, false)
        }
        Edge::Rectangle(a, b) => {
            let [x, y] = xy(a).0;
            let [other_x, other_y] = xy(b).0;
            (vec![BoardPoint([x, y]), BoardPoint([other_x, y]), BoardPoint([other_x, other_y]), BoardPoint([x, other_y])], true)
        }
        Edge::Circle(center, start) => {
            let (center, start) = (xy(center), xy(start));
            let angle = ((start.0[1] - center.0[1]) as f64).atan2((start.0[0] - center.0[0]) as f64);
            (chords(center, start, angle, TAU, true)?, true)
        }
        Edge::Polygon(ref points) => (points.iter().copied().map(xy).collect(), true),
    };
    Ok(OutlinePath { points, closed })
}

/// Keep the chord sagitta below 10 µm, leaving room for nanometre rounding.
fn chords(center: BoardPoint, start: BoardPoint, angle: f64, sweep: f64, closed: bool) -> Result<Vec<BoardPoint>, &'static str> {
    let [cx, cy] = center.0.map(|coordinate| coordinate as f64);
    let [sx, sy] = start.0.map(|coordinate| coordinate as f64);
    let radius = (sx - cx).hypot(sy - cy);
    if radius == 0. || sweep == 0. {
        return Err("degenerate curve");
    }
    let max_step = (2. * (1. - (9_996. / radius).min(1.)).acos()).min(std::f64::consts::FRAC_PI_2);
    let pieces = (sweep.abs() / max_step).ceil() as usize;
    let count = pieces.saturating_add(usize::from(!closed));
    if count > 256 {
        return Err("curve exceeds native vertex limit at 10 µm tolerance");
    }
    let mut points = Vec::with_capacity(count);
    points.push(start);
    for index in 1..count {
        let angle = angle + sweep * index as f64 / pieces as f64;
        points.push(BoardPoint([(cx + radius * angle.cos()).round() as i64, (cy + radius * angle.sin()).round() as i64]));
    }
    Ok(points)
}

fn invalid(reason: &str) -> CommandError {
    CommandError::InvalidParams(format!("KiCad Edge.Cuts: {reason}"))
}
