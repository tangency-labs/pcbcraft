//! Geometry conversion from EasyEDA mil/Y-up paths to native nanometre/Y-down shapes.

use crate::{
    MAX_CENTER_NM,
    board::{arc::Direction, drawing::DrawingArc},
    schematic::Point,
};
use pcbcraft_easyeda::pcb::{PathSegment, Point as SourcePoint, SinglePath};
use std::f64::consts::TAU;

/// Nanometres in one mil (0.0254 mm).
const NM_PER_MIL: f64 = 25_400.0;
/// Chord tolerance for curves flattened into native polylines, in nanometres (10 µm).
pub(super) const CHORD_TOLERANCE_NM: f64 = 10_000.0;

/// Convert one mil coordinate to whole nanometres, keeping the native coordinate bound.
pub(super) fn mil_nm(value: f64) -> Result<i64, String> {
    if !value.is_finite() {
        return Err("coordinate is not finite".into());
    }
    let nm = (value * NM_PER_MIL).round();
    if !nm.is_finite() || nm.abs() > MAX_CENTER_NM as f64 {
        return Err("coordinate lies outside native bounds".into());
    }
    Ok(nm as i64)
}

/// Convert a source point (mil, Y up) to a native point (nm, Y down).
pub(super) fn point(source: SourcePoint) -> Result<Point, String> {
    let x_nm = mil_nm(source.x)?;
    let y_nm = mil_nm(source.y)?;
    Ok(Point { x_nm, y_nm: -y_nm })
}

/// Convert a source length in mil to whole nanometres.
pub(super) fn length_nm(value: f64) -> Result<i64, String> {
    mil_nm(value)
}

/// Normalize an angle in degrees to whole degrees from 0 through 359.
pub(super) fn angle_degrees(value: f64) -> Result<u16, String> {
    if !value.is_finite() {
        return Err("angle is not finite".into());
    }
    let rounded = value.rem_euclid(360.0).round() as i64;
    Ok(rounded.rem_euclid(360) as u16)
}

/// Normalize an electrical angle (pad or placement) in degrees to whole degrees, refusing a
/// fractional angle instead of silently moving copper by up to half a degree.
pub(super) fn angle_whole_degrees(value: f64) -> Result<u16, String> {
    let whole = angle_degrees(value)?;
    let drift = (value.rem_euclid(360.0) - f64::from(whole)).abs();
    if drift > 1e-6 && (360.0 - drift) > 1e-6 {
        return Err(format!("angle {value} is not a whole number of degrees, which the native format needs here"));
    }
    Ok(whole)
}

/// Normalize an angle in degrees to whole millidegrees from 0 through 359,999.
pub(super) fn angle_mdeg(value: f64) -> Result<u32, String> {
    if !value.is_finite() {
        return Err("angle is not finite".into());
    }
    let rounded = (value.rem_euclid(360.0) * 1000.0).round() as i64;
    Ok(rounded.rem_euclid(360_000) as u32)
}

#[derive(Debug, Clone, Copy)]
struct SourceArc {
    center: (f64, f64),
    radius: f64,
    start_angle: f64,
    sweep_radians: f64,
}

/// Derive the circle center and signed sweep (Y-up) from start, end and sweep.
fn source_arc(start: SourcePoint, end: SourcePoint, sweep_degrees: f64) -> Result<SourceArc, String> {
    // A sweep of one turn or more cannot be rebuilt from endpoints, center and direction alone.
    if !sweep_degrees.is_finite() || sweep_degrees.abs() < 0.01 || sweep_degrees.abs() > 360.0 - 0.01 {
        return Err("degenerate arc sweep".into());
    }
    let (dx, dy) = (end.x - start.x, end.y - start.y);
    let chord = dx.hypot(dy);
    if !chord.is_finite() || chord < 1e-9 {
        return Err("arc endpoints coincide".into());
    }
    let theta = sweep_degrees.to_radians();
    let half = theta / 2.0;
    let sin = half.sin();
    if sin.abs() < 1e-12 {
        return Err("arc sweep cannot be a full circle".into());
    }
    let cot = half.cos() / sin;
    let (mx, my) = ((start.x + end.x) / 2.0, (start.y + end.y) / 2.0);
    let center = (mx + 0.5 * cot * -dy, my + 0.5 * cot * dx);
    let radius = (start.x - center.0).hypot(start.y - center.1);
    if !radius.is_finite() || radius <= 1e-9 {
        return Err("arc radius is degenerate".into());
    }
    let start_angle = (start.y - center.1).atan2(start.x - center.0);
    Ok(SourceArc { center, radius, start_angle, sweep_radians: theta })
}

/// Number of chord pieces that keep an arc within the flattening tolerance and native limits.
fn arc_pieces(radius_mil: f64, sweep_radians: f64) -> Result<usize, String> {
    let radius_nm = radius_mil * NM_PER_MIL;
    let max_step = if radius_nm <= CHORD_TOLERANCE_NM {
        std::f64::consts::FRAC_PI_2
    } else {
        (2.0 * (1.0 - CHORD_TOLERANCE_NM / radius_nm).acos()).min(std::f64::consts::FRAC_PI_2)
    };
    let pieces = (sweep_radians.abs() / max_step).ceil();
    if !pieces.is_finite() || pieces > 4096.0 {
        return Err("curved path exceeds the chord budget".into());
    }
    Ok((pieces as usize).max(1))
}

/// Number of chord pieces that keep a cubic within the flattening tolerance (at least 24).
///
/// The chord error of a cubic is at most 3M / (4 n²), where M bounds the second differences of
/// its control points. Fails when the budget of 4096 pieces would be exceeded.
fn cubic_steps(from: SourcePoint, c1: SourcePoint, c2: SourcePoint, to: SourcePoint) -> Result<usize, String> {
    let second = |a: SourcePoint, b: SourcePoint, c: SourcePoint| (a.x - 2.0 * b.x + c.x).hypot(a.y - 2.0 * b.y + c.y);
    let bound = second(from, c1, c2).max(second(c1, c2, to));
    let tolerance_mil = CHORD_TOLERANCE_NM / NM_PER_MIL;
    let needed = (3.0 * bound / (4.0 * tolerance_mil)).sqrt().ceil();
    if !needed.is_finite() || needed > 4096.0 {
        return Err("curved path exceeds the chord budget".into());
    }
    Ok((needed as usize).max(24))
}

/// Sample one point along a source arc; the exact authored endpoint is used at the end.
fn arc_sample(arc: SourceArc, fraction: f64, end: SourcePoint) -> SourcePoint {
    if fraction >= 1.0 {
        return end;
    }
    let angle = arc.start_angle + arc.sweep_radians * fraction;
    SourcePoint { x: arc.center.0 + arc.radius * angle.cos(), y: arc.center.1 + arc.radius * angle.sin() }
}

/// A path flattened to native points; `closed` implies that the last point does not repeat the
/// first.
#[derive(Debug, Clone)]
pub(super) struct FlattenedPath {
    pub points: Vec<Point>,
    pub closed: bool,
    /// Whether any arc or cubic was replaced by chords.
    pub curved: bool,
}

/// Native center of a single source circular arc from `start` to `end` with a signed sweep.
pub(super) fn circle_center(start: SourcePoint, end: SourcePoint, sweep_degrees: f64) -> Result<Point, String> {
    let arc = source_arc(start, end, sweep_degrees)?;
    point(SourcePoint { x: arc.center.0, y: arc.center.1 })
}

/// Most contours of one fill compared with each other when looking for holes.
const MAX_FILL_CONTOURS: usize = 256;

/// Whether one contour of a fill lies inside another, which makes it a hole: EasyEDA writes the
/// outer frame first and its holes after it. A native fill is a single contour, so drawing such a
/// fill contour by contour would fill the holes. Contours that lie apart are separate pieces. A
/// fill with too many contours to compare counts as having holes.
pub(super) fn has_holes(paths: &[SinglePath]) -> bool {
    if paths.len() < 2 {
        return false;
    }
    if paths.len() > MAX_FILL_CONTOURS {
        return true;
    }
    let contours: Vec<Vec<Point>> = paths.iter().filter_map(|path| flatten(path, true).ok()).map(|flat| flat.points).collect();
    let inside = |at: Point, contour: &[Point]| {
        let mut odd = false;
        for (index, a) in contour.iter().enumerate() {
            let b = contour[(index + 1) % contour.len()];
            if (a.y_nm > at.y_nm) != (b.y_nm > at.y_nm) {
                let x = a.x_nm as f64 + (at.y_nm - a.y_nm) as f64 / (b.y_nm - a.y_nm) as f64 * (b.x_nm - a.x_nm) as f64;
                odd ^= (at.x_nm as f64) < x;
            }
        }
        odd
    };
    contours
        .iter()
        .enumerate()
        .any(|(i, inner)| inner.first().is_some_and(|&at| contours.iter().enumerate().any(|(j, outer)| i != j && inside(at, outer))))
}

/// Flatten one source path into native points, using chords for arcs within 10 µm and cubic
/// curves. A path whose endpoints coincide is returned closed without a repeated last point.
pub(super) fn flatten(path: &SinglePath, force_closed: bool) -> Result<FlattenedPath, String> {
    match path {
        SinglePath::Circle { center, radius } => {
            if !radius.is_finite() || *radius <= 0.0 {
                return Err("circle radius must be positive".into());
            }
            point(*center)?;
            length_nm(*radius)?;
            // Enough chords to meet the tolerance; never fewer than the historical 96.
            let pieces = arc_pieces(*radius, TAU)?.max(96);
            let mut points = Vec::with_capacity(pieces);
            for index in 0..pieces {
                let angle = TAU * index as f64 / pieces as f64;
                let p = SourcePoint { x: center.x + radius * angle.cos(), y: center.y + radius * angle.sin() };
                points.push(point(p)?);
            }
            Ok(FlattenedPath { points, closed: true, curved: true })
        }
        SinglePath::Rect { x, y, width, height, rotation_degrees, corner_radius } => {
            if rotation_degrees.abs() > 1e-9 {
                return Err("rotated rectangle paths are unsupported".into());
            }
            if !width.is_finite() || !height.is_finite() || *width <= 0.0 || *height <= 0.0 {
                return Err("rectangle needs positive width and height".into());
            }
            if !corner_radius.is_finite() || *corner_radius < 0.0 {
                return Err("rectangle corner radius must be non-negative".into());
            }
            if *corner_radius == 0.0 {
                let corners = [
                    SourcePoint { x: *x, y: *y },
                    SourcePoint { x: x + width, y: *y },
                    SourcePoint { x: x + width, y: y - height },
                    SourcePoint { x: *x, y: y - height },
                ];
                let mut points = Vec::with_capacity(4);
                for corner in corners {
                    points.push(point(corner)?);
                }
                return Ok(FlattenedPath { points, closed: true, curved: false });
            }
            let radius = corner_radius.min(width.min(*height) / 2.0);
            let (left, right, top, bottom) = (*x, x + width, *y, y - height);
            let corners = [
                (
                    SourcePoint { x: left + radius, y: top },
                    SourcePoint { x: right - radius, y: top },
                    SourcePoint { x: right, y: top - radius },
                    90.0,
                ),
                (
                    SourcePoint { x: right, y: top - radius },
                    SourcePoint { x: right, y: bottom + radius },
                    SourcePoint { x: right - radius, y: bottom },
                    0.0,
                ),
                (
                    SourcePoint { x: right - radius, y: bottom },
                    SourcePoint { x: left + radius, y: bottom },
                    SourcePoint { x: left, y: bottom + radius },
                    -90.0,
                ),
                (
                    SourcePoint { x: left, y: bottom + radius },
                    SourcePoint { x: left, y: top - radius },
                    SourcePoint { x: left + radius, y: top },
                    -180.0,
                ),
            ];
            let mut points = Vec::new();
            for (line_start, line_end, arc_end, rotation) in corners {
                let _ = line_start;
                let native_line_end = point(line_end)?;
                if points.last() != Some(&native_line_end) {
                    points.push(native_line_end);
                }
                let arc = source_arc(line_end, arc_end, -90.0)?;
                let _ = rotation;
                let pieces = arc_pieces(arc.radius, arc.sweep_radians)?;
                for step in 1..=pieces {
                    let sample = arc_sample(arc, step as f64 / pieces as f64, arc_end);
                    let native = point(sample)?;
                    if points.last() != Some(&native) {
                        points.push(native);
                    }
                }
            }
            if points.len() > 1 && points.first() == points.last() {
                points.pop();
            }
            Ok(FlattenedPath { points, closed: true, curved: true })
        }
        SinglePath::Vertices { start, segments } => {
            let mut current = *start;
            let mut points = vec![point(current)?];
            let mut curved = false;
            for segment in segments {
                match segment {
                    PathSegment::Line { to } => {
                        let native = point(*to)?;
                        if points.last() != Some(&native) {
                            points.push(native);
                        }
                        current = *to;
                    }
                    PathSegment::Arc { to, sweep_degrees } => {
                        let arc = source_arc(current, *to, *sweep_degrees)?;
                        let pieces = arc_pieces(arc.radius, arc.sweep_radians)?;
                        curved = true;
                        for step in 1..=pieces {
                            let sample = arc_sample(arc, step as f64 / pieces as f64, *to);
                            let native = point(sample)?;
                            if points.last() != Some(&native) {
                                points.push(native);
                            }
                        }
                        current = *to;
                    }
                    PathSegment::Cubic { c1, c2, to } => {
                        curved = true;
                        let steps = cubic_steps(current, *c1, *c2, *to)?;
                        for step in 1..=steps {
                            let t = step as f64 / steps as f64;
                            let u = 1.0 - t;
                            let x = u * u * u * current.x + 3.0 * u * u * t * c1.x + 3.0 * u * t * t * c2.x + t * t * t * to.x;
                            let y = u * u * u * current.y + 3.0 * u * u * t * c1.y + 3.0 * u * t * t * c2.y + t * t * t * to.y;
                            let native = point(SourcePoint { x, y })?;
                            if points.last() != Some(&native) {
                                points.push(native);
                            }
                        }
                        current = *to;
                    }
                }
            }
            let end_native = point(current)?;
            let end_matches = points.first() == Some(&end_native) && points.len() > 2;
            let closed = force_closed || end_matches;
            if end_matches {
                points.pop();
            }
            if points.len() < 2 {
                return Err("path has fewer than two distinct points".into());
            }
            Ok(FlattenedPath { points, closed, curved })
        }
    }
}

/// An exact board path: points and circular-arc edge replacements. Cubic curves are flattened
/// into straight segments.
#[derive(Debug, Clone)]
pub(super) struct ExactPath {
    pub points: Vec<Point>,
    pub arcs: Vec<DrawingArc>,
    pub closed: bool,
    pub curved_approximated: bool,
}

/// Convert one source path into native points and exact circular-arc edges.
pub(super) fn exact(path: &SinglePath, force_closed: bool) -> Result<ExactPath, String> {
    match path {
        SinglePath::Circle { center, radius } => {
            if !radius.is_finite() || *radius <= 0.0 {
                return Err("circle radius must be positive".into());
            }
            let center_native = point(*center)?;
            let radius_nm = length_nm(*radius)?;
            let points = [
                Point { x_nm: center_native.x_nm.saturating_add(radius_nm), y_nm: center_native.y_nm },
                Point { x_nm: center_native.x_nm, y_nm: center_native.y_nm.saturating_add(radius_nm) },
                Point { x_nm: center_native.x_nm.saturating_sub(radius_nm), y_nm: center_native.y_nm },
                Point { x_nm: center_native.x_nm, y_nm: center_native.y_nm.saturating_sub(radius_nm) },
            ];
            for point in points {
                if !(-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&point.x_nm) || !(-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&point.y_nm) {
                    return Err("circle lies outside native coordinate bounds".into());
                }
            }
            let arcs = (0..4).map(|edge| DrawingArc { edge, center: center_native, direction: Direction::Clockwise }).collect();
            Ok(ExactPath { points: points.to_vec(), arcs, closed: true, curved_approximated: false })
        }
        SinglePath::Rect { x, y, width, height, rotation_degrees, corner_radius } => {
            if rotation_degrees.abs() > 1e-9 {
                return Err("rotated rectangle paths are unsupported".into());
            }
            if !width.is_finite() || !height.is_finite() || *width <= 0.0 || *height <= 0.0 {
                return Err("rectangle needs positive width and height".into());
            }
            if !corner_radius.is_finite() || *corner_radius < 0.0 {
                return Err("rectangle corner radius must be non-negative".into());
            }
            if *corner_radius == 0.0 {
                let corners = [
                    SourcePoint { x: *x, y: *y },
                    SourcePoint { x: x + width, y: *y },
                    SourcePoint { x: x + width, y: y - height },
                    SourcePoint { x: *x, y: y - height },
                ];
                let points = corners.into_iter().map(point).collect::<Result<Vec<_>, _>>()?;
                return Ok(ExactPath { points, arcs: Vec::new(), closed: true, curved_approximated: false });
            }
            let radius = corner_radius.min(width.min(*height) / 2.0);
            let (left, right, top, bottom) = (*x, x + width, *y, y - height);
            let mut points = Vec::new();
            let mut arcs = Vec::new();
            let push_line = |to: SourcePoint, points: &mut Vec<Point>| -> Result<(), String> {
                let native = point(to)?;
                if points.last() != Some(&native) {
                    points.push(native);
                }
                Ok(())
            };
            let corner_arc =
                |from: SourcePoint, to: SourcePoint, sweep: f64, points: &mut Vec<Point>, arcs: &mut Vec<DrawingArc>| -> Result<(), String> {
                    let arc = source_arc(from, to, sweep)?;
                    let center = point(SourcePoint { x: arc.center.0, y: arc.center.1 })?;
                    let native_to = point(to)?;
                    if points.last() == Some(&native_to) {
                        return Ok(());
                    }
                    let edge = points.len().saturating_sub(1);
                    points.push(native_to);
                    arcs.push(DrawingArc { edge, center, direction: if sweep > 0.0 { Direction::Counterclockwise } else { Direction::Clockwise } });
                    Ok(())
                };
            push_line(SourcePoint { x: left + radius, y: top }, &mut points)?;
            push_line(SourcePoint { x: right - radius, y: top }, &mut points)?;
            corner_arc(SourcePoint { x: right - radius, y: top }, SourcePoint { x: right, y: top - radius }, -90.0, &mut points, &mut arcs)?;
            push_line(SourcePoint { x: right, y: bottom + radius }, &mut points)?;
            corner_arc(SourcePoint { x: right, y: bottom + radius }, SourcePoint { x: right - radius, y: bottom }, -90.0, &mut points, &mut arcs)?;
            push_line(SourcePoint { x: left + radius, y: bottom }, &mut points)?;
            corner_arc(SourcePoint { x: left + radius, y: bottom }, SourcePoint { x: left, y: bottom + radius }, -90.0, &mut points, &mut arcs)?;
            push_line(SourcePoint { x: left, y: top - radius }, &mut points)?;
            corner_arc(SourcePoint { x: left, y: top - radius }, SourcePoint { x: left + radius, y: top }, -90.0, &mut points, &mut arcs)?;
            if points.len() > 1 && points.first() == points.last() {
                points.pop();
            }
            Ok(ExactPath { points, arcs, closed: true, curved_approximated: false })
        }
        SinglePath::Vertices { start, segments } => {
            let mut current = *start;
            let mut points = vec![point(current)?];
            let mut arcs = Vec::new();
            let mut curved_approximated = false;
            for segment in segments {
                match segment {
                    PathSegment::Line { to } => {
                        let native = point(*to)?;
                        if points.last() != Some(&native) {
                            points.push(native);
                        }
                        current = *to;
                    }
                    PathSegment::Arc { to, sweep_degrees } => {
                        let arc = source_arc(current, *to, *sweep_degrees)?;
                        let center = point(SourcePoint { x: arc.center.0, y: arc.center.1 })?;
                        let native_to = point(*to)?;
                        if points.last() == Some(&native_to) {
                            return Err("arc endpoints coincide".into());
                        }
                        let edge = points.len().saturating_sub(1);
                        points.push(native_to);
                        arcs.push(DrawingArc {
                            edge,
                            center,
                            direction: if *sweep_degrees > 0.0 { Direction::Counterclockwise } else { Direction::Clockwise },
                        });
                        current = *to;
                    }
                    PathSegment::Cubic { c1, c2, to } => {
                        curved_approximated = true;
                        let steps = cubic_steps(current, *c1, *c2, *to)?;
                        for step in 1..=steps {
                            let t = step as f64 / steps as f64;
                            let u = 1.0 - t;
                            let x = u * u * u * current.x + 3.0 * u * u * t * c1.x + 3.0 * u * t * t * c2.x + t * t * t * to.x;
                            let y = u * u * u * current.y + 3.0 * u * u * t * c1.y + 3.0 * u * t * t * c2.y + t * t * t * to.y;
                            let native = point(SourcePoint { x, y })?;
                            if points.last() != Some(&native) {
                                points.push(native);
                            }
                        }
                        current = *to;
                    }
                }
            }
            let end_native = point(current)?;
            let end_matches = points.first() == Some(&end_native) && points.len() > 2;
            let closed = force_closed || end_matches;
            if end_matches {
                points.pop();
            }
            if points.len() < 2 {
                return Err("path has fewer than two distinct points".into());
            }
            Ok(ExactPath { points, arcs, closed, curved_approximated })
        }
    }
}

/// Transform one native local point through a footprint placement (rotation then bottom mirror),
/// matching the native footprint projection.
pub(super) fn place_local(origin: Point, rotation: u16, bottom: bool, local: Point) -> Point {
    let x = if bottom { -local.x_nm } else { local.x_nm };
    let (rx, ry) = crate::board::rotate(x, local.y_nm, rotation);
    Point { x_nm: origin.x_nm.saturating_add(rx), y_nm: origin.y_nm.saturating_add(ry) }
}

/// Inverse of [`place_local`] for placing an absolute board point into footprint-local space.
pub(super) fn local_from_board(origin: Point, rotation: u16, bottom: bool, board: Point) -> Point {
    let (rx, ry) = crate::board::rotate(board.x_nm.saturating_sub(origin.x_nm), board.y_nm.saturating_sub(origin.y_nm), (360 - rotation) % 360);
    Point { x_nm: if bottom { -rx } else { rx }, y_nm: ry }
}

/// Transform an exact local path through a footprint placement, flipping arc direction on a
/// mirrored bottom placement.
pub(super) fn place_exact(origin: Point, rotation: u16, bottom: bool, path: &ExactPath) -> ExactPath {
    let points = path.points.iter().map(|&p| place_local(origin, rotation, bottom, p)).collect();
    let arcs = path
        .arcs
        .iter()
        .map(|arc| DrawingArc {
            edge: arc.edge,
            center: place_local(origin, rotation, bottom, arc.center),
            direction: if bottom { arc.direction.flipped() } else { arc.direction },
        })
        .collect();
    ExactPath { points, arcs, closed: path.closed, curved_approximated: path.curved_approximated }
}
