//! Canvas dimensions for the selected outline. Only the picked feature gets local labels.
mod editor;
mod sketch;
pub(crate) mod solver;
pub(super) use editor::Editor;

use egui::{Pos2, Rect, Vec2, vec2};
use pcbcraft_chrome::units::{self, Unit};
use pcbcraft_engine::{
    board::drawing::{
        Drawing,
        dimensions::{extent, segment_length_nm},
    },
    schematic::Point,
};

/// Least screen distance from the shape's bounding box to its width and height dimension lines.
const OFFSET_PX: f32 = 28.0;
/// Screen gap between an edge and the near side of its length label.
const EDGE_LABEL_GAP_PX: f32 = 6.0;
/// Screen gap between the outermost edge label on a side and that side's overall dimension label.
const DIMENSION_GAP_PX: f32 = 6.0;
/// An overall width or height dimension in screen space: the measured points, the offset of the
/// dimension line from them, and the chip its value is drawn in.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OverallDimension {
    pub(crate) a: Pos2,
    pub(crate) b: Pos2,
    pub(crate) offset: Vec2,
    pub(crate) text: String,
    pub(crate) chip: Rect,
}

/// One edge's length label in screen space, identified by its starting vertex.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EdgeLabel {
    pub(crate) edge: usize,
    pub(crate) a: Pos2,
    pub(crate) b: Pos2,
    pub(crate) text: String,
    pub(crate) chip: Rect,
}

/// Where the outline dimensions go on screen.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Layout {
    pub(crate) width: Option<OverallDimension>,
    pub(crate) height: Option<OverallDimension>,
    pub(crate) edges: Vec<EdgeLabel>,
}

/// Place the picked edge length outside its segment, even when it is short. The overall
/// dimensions sit beyond that label. Mirroring the camera reverses the polygon winding.
pub(crate) fn layout(points: &[Point], edge: Option<usize>, unit: Unit, to_screen: impl Fn(Point) -> Pos2, measure: impl Fn(&str) -> Vec2) -> Layout {
    layout_within(points, [extent(points, 0), extent(points, 1)], edge, unit, to_screen, measure)
}

/// [`layout`] for a closed drawing with arcs, which has overall dimensions only, and only those
/// that can be set.
fn layout_curved(drawing: &Drawing, unit: Unit, to_screen: impl Fn(Point) -> Pos2, measure: impl Fn(&str) -> Vec2) -> Layout {
    let mut placed = layout_within(&drawing.points, [drawing.extent(0), drawing.extent(1)], None, unit, to_screen, measure);
    placed.width = placed.width.filter(|_| drawing.can_stretch(0));
    placed.height = placed.height.filter(|_| drawing.can_stretch(1));
    placed
}

/// Place the labels around the given extents along X and Y.
fn layout_within(
    points: &[Point],
    extents: [Option<(i64, i64)>; 2],
    edge: Option<usize>,
    unit: Unit,
    to_screen: impl Fn(Point) -> Pos2,
    measure: impl Fn(&str) -> Vec2,
) -> Layout {
    let mut placed = Layout::default();
    if points.len() < 3 {
        return placed;
    }
    let [Some((x0, x1)), Some((y0, y1))] = extents else { return placed };
    let screen = |x_nm: i64, y_nm: i64| to_screen(Point { x_nm, y_nm });
    let center = Rect::from_points(&[screen(x0, y0), screen(x1, y1)]).center();
    if let Some(index) = edge.filter(|i| *i < points.len()) {
        let polygon: Vec<Pos2> = points.iter().map(|point| to_screen(*point)).collect();
        let winding = winding(&polygon);
        let a = polygon[index];
        let span = polygon[(index + 1) % polygon.len()] - a;
        if span.length() > 0. {
            let length = segment_length_nm(points[index], points[(index + 1) % points.len()]);
            let text = units::edit_label(length, unit);
            let size = measure(&text);
            let normal = vec2(span.y, -span.x).normalized() * winding;
            // Half the chip's extent along the normal, so its near side keeps the gap to the edge.
            let reach = EDGE_LABEL_GAP_PX + (normal.x.abs() * size.x + normal.y.abs() * size.y) / 2.;
            let middle = a + span / 2.;
            placed.edges.push(EdgeLabel { edge: index, a, b: a + span, text, chip: Rect::from_center_size(middle + normal * reach, size) });
        }
    }
    let chips: Vec<Rect> = placed.edges.iter().map(|edge| edge.chip).collect();
    // Distance the dimension line must keep from `line` (a screen x or y) along `side` (±1):
    // past every chip edge on that side, plus the gap and half the dimension chip.
    let clearance = |line: f32, side: f32, half: f32, far: fn(&Rect, f32) -> f32| {
        let stick_out = chips.iter().map(|chip| (far(chip, side) - line) * side).fold(0.0_f32, f32::max);
        if stick_out > 0. { OFFSET_PX.max(stick_out + DIMENSION_GAP_PX + half) } else { OFFSET_PX }
    };
    if x1 > x0 {
        let (a, b) = (screen(x0, y0), screen(x1, y0));
        let text = units::edit_label(x1 - x0, unit);
        let size = measure(&text);
        let side = if a.y < center.y { -1. } else { 1. };
        let distance = clearance(a.y, side, size.y / 2., |chip, side| if side < 0. { chip.min.y } else { chip.max.y });
        let offset = vec2(0., side * distance);
        placed.width = Some(OverallDimension { a, b, offset, chip: Rect::from_center_size(a + (b - a) / 2. + offset, size), text });
    }
    if y1 > y0 {
        let (a, b) = (screen(x0, y0), screen(x0, y1));
        let text = units::edit_label(y1 - y0, unit);
        let size = measure(&text);
        let side = if a.x < center.x { -1. } else { 1. };
        let distance = clearance(a.x, side, size.x / 2., |chip, side| if side < 0. { chip.min.x } else { chip.max.x });
        let offset = vec2(side * distance, 0.);
        placed.height = Some(OverallDimension { a, b, offset, chip: Rect::from_center_size(a + (b - a) / 2. + offset, size), text });
    }
    placed
}

/// `1.0` when the screen polygon `polygon` runs clockwise as seen on screen (y down) and `-1.0`
/// otherwise, so the side of an edge that faces out does not depend on the shape's size or on a
/// mirrored view.
fn winding(polygon: &[Pos2]) -> f32 {
    let origin = polygon[0];
    let doubled_area: f32 = polygon
        .iter()
        .zip(polygon.iter().cycle().skip(1))
        .map(|(a, b)| {
            let (a, b) = (*a - origin, *b - origin);
            a.x * b.y - b.x * a.y
        })
        .sum();
    if doubled_area < 0. { -1. } else { 1. }
}
