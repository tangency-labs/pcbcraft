//! Transient sketches use millimetres about a fixed board anchor. Only the validated,
//! rounded result crosses the PCB command boundary.
use cad_values::Vec2;
use pcbcraft_engine::{
    board::{
        arc::Direction,
        drawing::{
            Drawing,
            dimensions::{MAX_DIMENSION_NM, segment_length_nm},
        },
        setup::LayerPurpose,
        view::BoardView,
    },
    schematic::Point,
};
use solidcraft_sketch::{ConstraintKind as C, Sketch, SolveStatus, solve};

fn relative(origin: Point, p: Point) -> Vec2 {
    Vec2::new((p.x_nm - origin.x_nm) as f64 / 1e6, (p.y_nm - origin.y_nm) as f64 / 1e6)
}

/// Convert a solved sketch point back to whole nanometers relative to the fixed anchor.
fn board(origin: Point, sk: &Sketch, i: usize) -> Result<Point, String> {
    let p = sk.point(i).ok_or("Missing sketch endpoint.")?;
    Ok(Point { x_nm: origin.x_nm + (p.x * 1e6).round() as i64, y_nm: origin.y_nm + (p.y * 1e6).round() as i64 })
}

/// A radial construction line keeps its bearing while its free end moves.
fn spoke(sk: &mut Sketch, at: Vec2, end: Option<usize>) -> Result<usize, String> {
    let l = sk.add_line(Vec2::ZERO, at, Some(0), end, None).map_err(|e| e.to_string())?;
    sk.add_constraint(C::LineAngle { l, value: at.y.atan2(at.x) }, None).map_err(|e| e.to_string())?;
    Ok(l)
}

/// Accept only a complete solve before projecting the sketch back onto the board.
fn drive(sk: &mut Sketch, kind: C) -> Result<(), String> {
    sk.add_constraint(kind, None).map_err(|e| e.to_string())?;
    if matches!(solve(sk).status, SolveStatus::Solved) { Ok(()) } else { Err("The sketch could not be solved at this size.".into()) }
}

/// Use the sketch constructor's radial projection for both preview and placement.
/// Positive rotation on a board with Y pointing down is clockwise.
pub(crate) fn arc(center: Point, start: Point, end: Point) -> Option<(Point, Direction)> {
    let mut sk = Sketch::new();
    let a = relative(center, start);
    let b = relative(center, end);
    let c = sk.add_arc(Vec2::ZERO, a, b, [Some(0), None, None], None).ok()?;
    let (_, i) = sk.curves[c].kind.ends()?;
    let projected = board(center, &sk, i).ok()?;
    let direction = if a.x * b.y >= a.y * b.x { Direction::Clockwise } else { Direction::Counterclockwise };
    (projected != start).then_some((projected, direction))
}

/// Rounding both sketch coordinates can move a diagonal endpoint more than half a
/// nanometre off its circle. Correct the larger component by one grid unit if needed.
fn fit_radius(center: Point, mut point: Point, nm: i64) -> Result<Point, String> {
    let measured = segment_length_nm(center, point);
    if measured != nm {
        let (dx, dy) = (point.x_nm - center.x_nm, point.y_nm - center.y_nm);
        let step = (nm - measured).signum();
        if dx.abs() >= dy.abs() {
            point.x_nm += step * dx.signum();
        } else {
            point.y_nm += step * dy.signum();
        }
        if segment_length_nm(center, point) != nm {
            return Err("The arc cannot represent this radius to the nearest nanometre.".into());
        }
    }
    Ok(point)
}

/// A standalone line keeps its first point. A standalone arc keeps its centre and sweep.
pub(crate) fn resize(view: BoardView<'_>, d: &Drawing, edge: usize, nm: i64) -> Result<Drawing, String> {
    if !(1..=MAX_DIMENSION_NM).contains(&nm) {
        return Err("Enter a positive size within the board coordinate range.".into());
    }
    let Some(&[start, end]) = d.points.get(edge..).and_then(|rest| rest.get(..2)) else { return Err("Select a single line or arc.".into()) };
    let mut sk = Sketch::new();
    let value = nm as f64 / 1e6;
    if let Some(edge) = d.arcs.first() {
        let center = edge.center;
        let a = relative(center, start);
        let b = relative(center, end);
        let c = sk.add_arc(Vec2::ZERO, a, b, [Some(0), None, None], None).map_err(|e| e.to_string())?;
        let (i, j) = sk.curves[c].kind.ends().ok_or("Missing arc endpoints.")?;
        spoke(&mut sk, a, Some(i))?;
        spoke(&mut sk, b, Some(j))?;
        drive(&mut sk, C::Radius { c, value })?;
        let ends = [board(center, &sk, i)?, board(center, &sk, j)?];
        if view.layers().iter().any(|layer| layer.id == d.layer && layer.purpose == LayerPurpose::Outline) {
            return d.with_segment_ends(0, ends);
        }
        let next = d.with_segment_ends(0, [fit_radius(center, ends[0], nm)?, fit_radius(center, ends[1], nm)?])?;
        // At very small separations quantisation must not flip a short arc to a near-full turn.
        if (next.arc_geometry(edge)?.sweep() - d.arc_geometry(edge)?.sweep()).abs() > std::f64::consts::PI {
            return Err("The arc cannot keep its sweep at this radius.".into());
        }
        Ok(next)
    } else {
        let l = spoke(&mut sk, relative(start, end), None)?;
        let (_, i) = sk.curves[l].kind.ends().ok_or("Missing line endpoint.")?;
        drive(&mut sk, C::Length { l, value })?;
        d.with_segment_ends(edge, [start, board(start, &sk, i)?])
    }
}

/// Solve in millimetres about the fixed sketch origin. The board retains the actual
/// centre and validates the projected semicircles before accepting an edit.
pub(super) fn solve_diameter(old_nm: f64, diameter_nm: i64) -> Result<i64, String> {
    if !(2..=pcbcraft_engine::board::drawing::dimensions::MAX_DIMENSION_NM).contains(&diameter_nm) {
        return Err("Enter a positive diameter within the board coordinate range.".into());
    }
    let mut sk = Sketch::new();
    let circle = sk.add_circle(Vec2::ZERO, old_nm / 1e6, Some(0), None).map_err(|e| e.to_string())?;
    drive(&mut sk, C::Diameter { c: circle, value: diameter_nm as f64 / 1e6 })?;
    let radius = (sk.radius(circle).ok_or("Missing circle radius.")? * 1e6).round() as i64;
    if radius * 2 != diameter_nm {
        return Err("The diameter needs a whole number of nanometres for its radius.".into());
    }
    Ok(radius)
}

/// Pointer and numeric edits share the same sketch and board nesting checks.
pub(crate) fn circle(view: pcbcraft_engine::board::view::BoardView<'_>, drawing: &Drawing, diameter: i64) -> Result<Drawing, String> {
    let (_, radius) = pcbcraft_engine::board::circular_guide::drawing_geometry(drawing).ok_or("Select a circle.")?;
    view.preview_circle_radius(drawing.id, solve_diameter(radius, diameter)?)
}

/// Recognize an existing minor tangent arc rather than reshaping an arbitrary authored curve.
pub(super) fn tangent_corner(d: &Drawing, edge: usize) -> bool {
    let n = d.points.len();
    if !d.closed || n < 4 || edge >= n || d.arcs.iter().any(|a| a.edge == (edge + n - 1) % n || a.edge == (edge + 1) % n) {
        return false;
    }
    let Some(arc) = d.arcs.iter().find(|a| a.edge == edge) else {
        return false;
    };
    if !d.arc_geometry(arc).is_ok_and(|a| a.sweep() < std::f64::consts::PI) {
        return false;
    }
    for (i, j, sign) in [((edge + n - 1) % n, edge, 1.), ((edge + 2) % n, (edge + 1) % n, -1.)] {
        let line = relative(d.points[i], d.points[j]);
        let radial = relative(arc.center, d.points[j]);
        let len = line.x.hypot(line.y);
        let r = radial.x.hypot(radial.y);
        if (line.x * radial.x + line.y * radial.y).abs() > 2e-6 * (len + r)
            || ((radial.x * line.y - radial.y * line.x) * sign > 0.) != (arc.direction == Direction::Clockwise)
        {
            return false;
        }
    }
    true
}

/// Fix both remote endpoints and line bearings. The sketch shares the tangent
/// endpoints with the arc so driving its radius trims both lines in one edit.
pub(super) fn fillet(view: pcbcraft_engine::board::view::BoardView<'_>, d: &Drawing, edge: usize, nm: i64) -> Result<Drawing, String> {
    if !(1..=MAX_DIMENSION_NM).contains(&nm) || !tangent_corner(d, edge) {
        return Err("Enter a positive radius for a tangent corner.".into());
    }
    let n = d.points.len();
    let origin = d.arcs.iter().find(|a| a.edge == edge).ok_or("Missing round.")?.center;
    let [p, a, b, q] = [edge + n - 1, edge, edge + 1, edge + 2].map(|i| relative(origin, d.points[i % n]));
    let mut sk = Sketch::new();
    let first = sk.add_line(p, a, None, None, None).map_err(|e| e.to_string())?;
    let last = sk.add_line(b, q, None, None, None).map_err(|e| e.to_string())?;
    let (left, i) = sk.curves[first].kind.ends().ok_or("Missing incoming line.")?;
    let (j, right) = sk.curves[last].kind.ends().ok_or("Missing outgoing line.")?;
    let arc = sk.add_arc(Vec2::ZERO, a, b, [None, Some(i), Some(j)], None).map_err(|e| e.to_string())?;
    let solidcraft_sketch::CurveKind::Arc { c, .. } = sk.curves[arc].kind else {
        return Err("Missing corner arc.".into());
    };
    for constraint in [
        C::Fix { p: left },
        C::Fix { p: right },
        C::LineAngle { l: first, value: (a.y - p.y).atan2(a.x - p.x) },
        C::LineAngle { l: last, value: (q.y - b.y).atan2(q.x - b.x) },
        C::Tangent { a: first, b: arc },
        C::Tangent { a: last, b: arc },
    ] {
        sk.add_constraint(constraint, None).map_err(|e| e.to_string())?;
    }
    drive(&mut sk, C::Radius { c: arc, value: nm as f64 / 1e6 })?;
    let next = view.preview_corner_radius(d.id, edge, board(origin, &sk, i)?, board(origin, &sk, c)?, board(origin, &sk, j)?)?;
    if !tangent_corner(&next, edge) {
        return Err("The new radius would lose tangency.".into());
    }
    Ok(next)
}
