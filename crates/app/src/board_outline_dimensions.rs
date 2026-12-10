//! On-canvas dimensions for the selected closed outline drawing: its width and height outside the
//! shape and each edge's length beside the edge, in the board display unit. Presentation only;
//! the values are edited in Properties through `pcb.set_outline_dimension`.

use crate::canvas_camera::Camera;
use egui::{Painter, Pos2, Rect, Vec2, vec2};
use pcbcraft_chrome::units::{self, Unit};
use pcbcraft_engine::{
    board::drawing::{
        Drawing,
        dimensions::{extent, segment_length_nm},
    },
    schematic::Point,
};

/// Outlines with more corners than this get only width and height, on the canvas and in
/// Properties; per-edge labels and per-corner fields would be unreadable.
pub(super) const MAX_DIMENSION_ROWS: usize = 64;
/// Screen distance from the shape's bounding box to its width and height dimension lines.
const OFFSET_PX: f32 = 28.0;
/// Screen distance from an edge to its length label.
const EDGE_LABEL_PX: f32 = 14.0;
/// Edges shorter than this on screen get no length label, so labels do not pile up.
const MIN_LABELED_EDGE_PX: f32 = 48.0;

/// Paint the dimensions of `drawing` as currently shown (including an in-progress drag). Open,
/// text and degenerate drawings get none; edge labels are limited to outlines with at most
/// [`MAX_DIMENSION_ROWS`] corners, matching the Properties fields, and are
/// numbered like those fields.
pub(super) fn paint(p: &Painter, rect: Rect, camera: &Camera, drawing: &Drawing, unit: Unit) {
    let points = &drawing.points;
    if !drawing.closed || drawing.text.is_some() || points.len() < 3 {
        return;
    }
    let (Some((x0, x1)), Some((y0, y1))) = (extent(points, 0), extent(points, 1)) else { return };
    let screen = |x_nm: i64, y_nm: i64| camera.screen(Point { x_nm, y_nm }, rect);
    let center = Rect::from_points(&[screen(x0, y0), screen(x1, y1)]).center();
    let outward = |from: Pos2, along_x: bool| -> Vec2 {
        if along_x { vec2(0., (from.y - center.y).signum() * OFFSET_PX) } else { vec2((from.x - center.x).signum() * OFFSET_PX, 0.) }
    };
    if x1 > x0 {
        let (a, b) = (screen(x0, y0), screen(x1, y0));
        pcbcraft_chrome::board::dimension(p, a, b, outward(a, true), &units::label(x1 - x0, unit));
    }
    if y1 > y0 {
        let (a, b) = (screen(x0, y0), screen(x0, y1));
        pcbcraft_chrome::board::dimension(p, a, b, outward(a, false), &units::label(y1 - y0, unit));
    }
    if points.len() > MAX_DIMENSION_ROWS {
        return;
    }
    let polygon: Vec<Pos2> = points.iter().map(|point| camera.screen(*point, rect)).collect();
    for (index, (&a, &b)) in polygon.iter().zip(polygon.iter().cycle().skip(1)).enumerate() {
        let span = b - a;
        if span.length() < MIN_LABELED_EDGE_PX {
            continue;
        }
        let normal = vec2(-span.y, span.x).normalized() * EDGE_LABEL_PX;
        let middle = a + span / 2.;
        let at = if inside(&polygon, middle + normal) { middle - normal } else { middle + normal };
        let length = segment_length_nm(points[index], points[(index + 1) % points.len()]);
        pcbcraft_chrome::board::dimension_label(p, at, &format!("{index}: {}", units::label(length, unit)));
    }
}

/// Even-odd containment of `at` in the screen polygon `polygon`, used to put edge labels outside.
fn inside(polygon: &[Pos2], at: Pos2) -> bool {
    polygon.iter().zip(polygon.iter().cycle().skip(1)).fold(false, |inside, (a, b)| {
        let crosses = (a.y > at.y) != (b.y > at.y) && at.x < a.x + (at.y - a.y) * (b.x - a.x) / (b.y - a.y);
        inside ^ crosses
    })
}
