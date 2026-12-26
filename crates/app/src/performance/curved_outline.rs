//! Long curved Board Outline diagnostics (#260): finding its bounds, selecting one edge and making
//! one small local edit. CPU cost only; geometry is checked outside the timers and no limit is set.

use super::*;
use crate::{
    board_drawing::{State, arc_edge_at, edge_choices},
    canvas_camera::Camera,
};
use pcbcraft_engine::{
    ADD_DRAWING, SET_DRAWING,
    board::{
        arc::Direction,
        drawing::{Drawing, DrawingArc},
        setup::LayerPurpose,
        view::BoardView,
    },
};

/// The fixture recipe whose artifacts this diagnostic accepts.
pub(super) const RECIPE: &str = "curved-outline-v1";
const MM: i64 = 1_000_000;
const STROKE_NM: i64 = 150_000;
/// The largest arc count one drawing holds, so the outer loop is as long as the engine allows.
const OUTER_ARCS: usize = 256;
/// The smooth joint moved by the local edit, away from the corners and the sides.
const EDITED_JOINT: usize = 48;
const EDIT_NM: i64 = 200_000;
/// Close enough that the pick tolerance is under the 0.207 mm between a cut-out arc's center and
/// its nearest neighbouring arc: five pixels are 0.078 mm here, plus half the 0.15 mm stroke.
const PICK_ZOOM: f32 = 8.0;

/// One closed path whose every edge is an arc.
#[derive(Clone, Debug, PartialEq)]
struct Loop {
    points: Vec<Point>,
    arcs: Vec<DrawingArc>,
}

/// How many neighbouring arcs join smoothly, fold back on themselves, or turn a right angle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
struct Joints {
    smooth: usize,
    cusp: usize,
    right_angle: usize,
    other: usize,
}

/// A clockwise rectangle of semicircles. Arcs along the top and bottom alternate outwards and
/// inwards and join smoothly; arcs along the sides all bulge outwards and meet in cusps.
fn ring(origin: Point, across: usize, down: usize, radius_nm: i64) -> Loop {
    let mut shape = Loop { points: Vec::new(), arcs: Vec::new() };
    let mut at = origin;
    for (count, (dx, dy), alternate) in [(across, (1, 0), true), (down, (0, 1), false), (across, (-1, 0), true), (down, (0, -1), false)] {
        for index in 0..count {
            let along = |distance: i64| Point { x_nm: at.x_nm + dx * distance, y_nm: at.y_nm + dy * distance };
            let direction = if alternate && index % 2 == 1 { Direction::Counterclockwise } else { Direction::Clockwise };
            shape.arcs.push(DrawingArc { edge: shape.points.len(), center: along(radius_nm), direction });
            shape.points.push(at);
            at = along(2 * radius_nm);
        }
    }
    shape
}

/// A circle as the Circle tool stores it: two semicircles around one center.
fn circle(center: Point, radius_nm: i64) -> Loop {
    let end = |sign: i64| Point { x_nm: center.x_nm + sign * radius_nm, y_nm: center.y_nm };
    Loop { points: vec![end(1), end(-1)], arcs: [0, 1].map(|edge| DrawingArc { edge, center, direction: Direction::Clockwise }).to_vec() }
}

/// The outer arcs extend 1 mm beyond the 192 x 64 mm endpoint rectangle on each side,
/// giving a 194 x 66 mm outline. Four scalloped and four round cut-outs follow, all clear
/// of the fixture's parts, tracks and replayed route.
fn loops() -> Vec<Loop> {
    let at = |x_mm: i64, y_mm: i64| Point { x_nm: x_mm * MM, y_nm: y_mm * MM };
    let mut loops = vec![ring(at(-30, -16), 96, 32, MM)];
    loops.extend([at(40, -4), at(60, -4), at(40, 20), at(60, 20)].map(|origin| ring(origin, 8, 8, MM / 2)));
    loops.extend([at(80, 0), at(80, 25), at(130, 0), at(130, 25)].map(|center| circle(center, 2 * MM)));
    loops
}

/// Add the recipe's loops to the Board Outline through the shared drawing command.
pub(super) fn populate(session: &mut Session, board: BoardTarget) -> Result<()> {
    let layer = session
        .project()
        .and_then(|project| project.board_view(board))
        .and_then(|view| view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline))
        .ok_or("fixture requires a Board Outline layer")?
        .id;
    for shape in loops() {
        let params = json!({"board":board.board,"layer":layer,"points":shape.points,"arcs":shape.arcs,"closed":true,"stroke_nm":STROKE_NM});
        fixture::apply(session, ADD_DRAWING, params)?;
    }
    Ok(())
}

/// Canonical text of the drawn loops, sorted and without the random drawing identities.
fn geometry<'a>(loops: impl Iterator<Item = (&'a [Point], &'a [DrawingArc])>) -> Result<Vec<String>> {
    let mut lines =
        loops.map(|(points, arcs)| serde_json::to_string(&json!([points, arcs])).map_err(|e| e.to_string())).collect::<Result<Vec<_>>>()?;
    lines.sort();
    Ok(lines)
}

/// Read back the Board Outline and require exactly the recipe geometry. The outer loop is first.
fn authored(view: BoardView<'_>) -> Result<(Vec<Drawing>, String)> {
    let layers = view.layers();
    let mut drawings: Vec<_> =
        view.drawings().into_iter().filter(|d| layers.iter().any(|l| l.id == d.layer && l.purpose == LayerPurpose::Outline)).collect();
    let expected = loops();
    let actual = geometry(drawings.iter().map(|d| (d.points.as_slice(), d.arcs.as_slice())))?;
    if actual != geometry(expected.iter().map(|l| (l.points.as_slice(), l.arcs.as_slice())))?
        || drawings.iter().any(|d| !d.closed || d.stroke_nm != Some(STROKE_NM))
    {
        return Err(format!("the Board Outline differs from the {RECIPE} geometry"));
    }
    // Equal-sized cut-outs arrive in UUID order. Probe the same one on every generation.
    drawings.sort_by_key(|d| (std::cmp::Reverse(d.points.len()), d.points[0].x_nm, d.points[0].y_nm));
    Ok((drawings, digest(actual.join("\n").as_bytes())))
}

/// Classify every joint of a loop from the exact travel directions of its two arcs.
fn joints(points: &[Point], arcs: &[DrawingArc]) -> Joints {
    let travel = |arc: &DrawingArc, at: Point| {
        let (x, y) = (i128::from(at.x_nm - arc.center.x_nm), i128::from(at.y_nm - arc.center.y_nm));
        if arc.direction == Direction::Clockwise { (-y, x) } else { (y, -x) }
    };
    let mut found = Joints::default();
    for (index, arc) in arcs.iter().enumerate() {
        let previous = &arcs[(index + arcs.len() - 1) % arcs.len()];
        let (a, b) = (travel(previous, points[index]), travel(arc, points[index]));
        let (cross, dot) = (a.0 * b.1 - a.1 * b.0, a.0 * b.0 + a.1 * b.1);
        *match (cross, dot) {
            (0, 1..) => &mut found.smooth,
            (0, _) => &mut found.cusp,
            (_, 0) => &mut found.right_angle,
            _ => &mut found.other,
        } += 1;
    }
    found
}

/// Slide one smooth joint along the edge and refit its two semicircles, keeping them tangent.
fn local_edit(outer: &Drawing) -> Drawing {
    let mut next = outer.clone();
    next.points[EDITED_JOINT].x_nm += EDIT_NM;
    for edge in [EDITED_JOINT - 1, EDITED_JOINT] {
        next.arcs[edge].center.x_nm += EDIT_NM / 2;
    }
    next
}

/// The drawing under the pointer and its arc edge, found as a canvas click finds them.
fn select(view: BoardView<'_>, drawings: &[Drawing], pointer: egui::Pos2, camera: &Camera, rect: egui::Rect) -> Option<(Uuid, Option<usize>)> {
    let id = edge_choices(&State::default(), view, &BTreeSet::new(), pointer, camera, rect).next()?;
    let edge = drawings.iter().find(|d| d.id == id).and_then(|d| arc_edge_at(d, pointer, camera, rect));
    Some((id, edge))
}

/// Measure a saved `curved-outline-v1` artifact. Every arc and joint is picked once before timing,
/// and each timed result is compared with the expected bounds, edge or edited geometry.
pub fn run(artifact_json: &str, environment: Environment, iterations: usize) -> Result<serde_json::Value> {
    environment.validate()?;
    if !(1..=10_000).contains(&iterations) {
        return Err("curved outline iterations must be between 1 and 10000".into());
    }
    let artifact = load_artifact(artifact_json)?;
    if artifact.recipe != RECIPE {
        return Err(format!("the curved outline diagnostic needs a {RECIPE} artifact"));
    }
    let project = decode_packed(&artifact.project)?.project;
    let view = project.board_view(artifact.board).ok_or("fixture board target does not exist")?;
    let (drawings, geometry_sha256) = authored(view)?;
    let outer = &drawings[0];
    let outer_joints = joints(&outer.points, &outer.arcs);
    if outer.arcs.len() != OUTER_ARCS || outer_joints != (Joints { smooth: 190, cusp: 62, right_angle: 4, other: 0 }) {
        return Err(format!("unexpected outer loop: {} arcs, {outer_joints:?}", outer.arcs.len()));
    }
    // The outer rectangle grown by one arc radius: the extremes lie between arc ends.
    let bounds = Some((Point { x_nm: -31 * MM, y_nm: -17 * MM }, Point { x_nm: 163 * MM, y_nm: 49 * MM }));

    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let mut camera = Camera::board();
    camera.set_zoom(PICK_ZOOM);
    let mut aim = |at: Point| {
        camera.center_on(at);
        (camera.screen(at, rect), camera.clone())
    };
    let mut probes = Vec::new();
    for drawing in &drawings {
        let count = drawing.arcs.len();
        for (index, arc) in drawing.arcs.iter().enumerate() {
            let middle = drawing.arc_geometry(arc)?.midpoint();
            let (pointer, camera) = aim(middle);
            if select(view, &drawings, pointer, &camera, rect) != Some((drawing.id, Some(index))) {
                return Err(format!("picking the middle of arc {index} found another edge"));
            }
            // A semicircle's center is the middle of its chord, which is not on the outline.
            let (pointer, camera) = aim(arc.center);
            if select(view, &drawings, pointer, &camera, rect).is_some() {
                return Err(format!("the chord of arc {index} was picked"));
            }
            let (pointer, camera) = aim(drawing.points[index]);
            let joint = select(view, &drawings, pointer, &camera, rect);
            if ![index, (index + count - 1) % count].iter().any(|edge| joint == Some((drawing.id, Some(*edge)))) {
                return Err(format!("joint {index} did not pick one of its two arcs"));
            }
            // Time the first, middle and last arc of the outer loop and one cut-out arc.
            if (count == OUTER_ARCS && [0, count / 2, count - 1].contains(&index)) || (drawing.id == drawings[1].id && index == 0) {
                probes.push((aim(middle), (drawing.id, Some(index))));
            }
        }
    }
    let edited = local_edit(outer);
    if joints(&edited.points, &edited.arcs) != outer_joints {
        return Err("the local edit changed a joint".into());
    }

    let mut samples = BTreeMap::new();
    for _ in 0..iterations {
        if timed(&mut samples, "outline.bounds", || black_box(view.outline_bounds())) != bounds {
            return Err("outline bounds differ from the recipe".into());
        }
        for ((pointer, camera), expected) in &probes {
            let found = timed(&mut samples, "outline.select_edge", || black_box(select(view, &drawings, *pointer, camera, rect)));
            if found != Some(*expected) {
                return Err("a timed pick found another edge".into());
            }
        }
        let mut session = Session::default();
        session.open_snapshot(project.clone());
        let params = json!({"board":artifact.board.board,"drawing":outer.id,"points":edited.points,"arcs":edited.arcs,"closed":true,
            "expected_revision":session.revision()});
        timed(&mut samples, "outline.local_edit", || session.apply(SET_DRAWING, &params)).map_err(|e| e.to_string())?;
        let changed = session.project().and_then(|p| p.board_view(artifact.board)).ok_or("missing edited board")?;
        // Another arc still reaches each side, so this edit leaves the bounds alone.
        let kept = |d: &Drawing| if d.id == outer.id { *d == edited } else { drawings.contains(d) };
        if changed.drawings().len() != drawings.len() || !changed.drawings().iter().all(kept) || changed.outline_bounds() != bounds {
            return Err("the local edit changed more than one joint and its two arcs".into());
        }
        session.apply("edit.undo", &json!({})).map_err(|e| e.to_string())?;
        let restored = session.project().and_then(|p| p.board_view(artifact.board)).ok_or("missing restored board")?;
        if restored.drawings() != view.drawings() {
            return Err("Undo did not restore the outline".into());
        }
    }
    Ok(json!({
        "schema": "pcbcraft-curved-outline-performance/1",
        "environment": environment,
        "target": if cfg!(target_arch = "wasm32") { "browser-outline-cpu" } else { "native-outline-cpu" },
        "debug_assertions": cfg!(debug_assertions),
        "artifact_sha256": digest(artifact_json.as_bytes()),
        "project_sha256": artifact.project_sha256,
        "geometry_sha256": geometry_sha256,
        "recipe": artifact.recipe,
        "iterations": iterations,
        "geometry": {
            "outer_arcs": outer.arcs.len(),
            "cutouts": drawings.len() - 1,
            "cutout_arcs": drawings[1..].iter().map(|d| d.arcs.len()).sum::<usize>(),
            "outer_joints": outer_joints,
            "bounds_nm": bounds,
        },
        "metrics": samples.into_iter().map(|(id, values)| Metric::new(&id, values)).collect::<Vec<_>>(),
        "correctness": "exact recipe geometry and bounds; every arc middle, chord middle and joint picked before timing; one joint and two arcs changed by the edit; exact Undo",
        "unmeasured": ["canvas painting and tessellation", "input-to-visible latency", "design checks and zone fill against the outline", "routing guide chains"],
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The recipe is integer-exact: chained loops, equal radii at both arc ends and known sizes.
    #[test]
    fn recipe_loops_are_closed_chains_of_semicircles() {
        let loops = loops();
        assert_eq!(loops.iter().map(|l| l.arcs.len()).collect::<Vec<_>>(), [256, 32, 32, 32, 32, 2, 2, 2, 2]);
        for shape in &loops {
            for (index, arc) in shape.arcs.iter().enumerate() {
                let (start, end) = (shape.points[index], shape.points[(index + 1) % shape.points.len()]);
                assert_eq!(arc.edge, index);
                assert_eq!((start.x_nm + end.x_nm, start.y_nm + end.y_nm), (2 * arc.center.x_nm, 2 * arc.center.y_nm));
            }
        }
        assert_eq!(joints(&loops[1].points, &loops[1].arcs), Joints { smooth: 14, cusp: 14, right_angle: 4, other: 0 });
        assert_eq!(joints(&loops[5].points, &loops[5].arcs), Joints { smooth: 2, ..Joints::default() });
    }
}
