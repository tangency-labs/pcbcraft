//! Canvas marks for the objects that differ between two versions of a board.
use crate::canvas_camera::Camera;
use egui::{Color32, Painter, Rect, Shape, Stroke};
use pcbcraft_engine::{
    board::{
        arc::{ArcTrack, Direction, geometry::ArcGeometry},
        diff::{ObjectId, ObjectKind},
        drawing::Drawing,
        view::BoardView,
    },
    schematic::Point,
};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Chords per full turn of a marked arc.
const CHORDS_PER_TURN: f64 = 72.;

/// The place of one object on one version of the board, in board coordinates.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Mark {
    /// Hidden with these layers when all of them are hidden. Empty for an object on both sides.
    layers: Vec<Uuid>,
    shape: MarkShape,
}

#[derive(Clone, Debug, PartialEq)]
enum MarkShape {
    /// A line of copper or ink with its width.
    Line {
        points: Vec<Point>,
        width_nm: i64,
    },
    /// A closed outline, drawn without filling it.
    Ring(Vec<Point>),
    Disc {
        at: Point,
        diameter_nm: i64,
    },
}

/// What happened to a marked object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    Added,
    Removed,
    /// The object's place in the earlier version.
    Before,
    /// The object's place in the current version.
    After,
}

/// Collect the marks of the addressed objects on one version of the board. Objects that this
/// version does not have get none. A teardrop is marked at its via.
pub(super) fn collect(view: BoardView<'_>, wanted: &BTreeSet<(ObjectKind, ObjectId)>) -> BTreeMap<(ObjectKind, ObjectId), Vec<Mark>> {
    let uuids = |kind: ObjectKind| -> BTreeSet<Uuid> {
        wanted
            .iter()
            .filter(|(wanted, _)| *wanted == kind)
            .filter_map(|(_, id)| match id {
                ObjectId::Uuid(id) => Some(*id),
                ObjectId::Placement(_) => None,
            })
            .collect()
    };
    let mut marks: BTreeMap<(ObjectKind, ObjectId), Vec<Mark>> = BTreeMap::new();
    let mut add = |kind, id: Uuid, mark: Mark| marks.entry((kind, ObjectId::Uuid(id))).or_default().push(mark);

    let tracks = uuids(ObjectKind::Track);
    for track in view.tracks().iter().filter(|track| tracks.contains(&track.id)) {
        let shape = MarkShape::Line { points: vec![track.start, track.end], width_nm: track.width_nm };
        add(ObjectKind::Track, track.id, Mark { layers: vec![track.layer], shape });
    }
    let arcs = uuids(ObjectKind::Arc);
    for arc in view.arc_tracks().iter().filter(|arc| arcs.contains(&arc.id)) {
        add(ObjectKind::Arc, arc.id, Mark { layers: vec![arc.layer], shape: MarkShape::Line { points: chords(arc), width_nm: arc.width_nm } });
    }
    let vias = uuids(ObjectKind::Via);
    for via in view.vias().iter().filter(|via| vias.contains(&via.id)) {
        add(ObjectKind::Via, via.id, Mark { layers: Vec::new(), shape: MarkShape::Disc { at: via.at, diameter_nm: via.diameter_nm } });
    }
    let teardrops = uuids(ObjectKind::Teardrop);
    for record in view.teardrops().iter().filter(|record| teardrops.contains(&record.id)) {
        if let Some(via) = view.vias().iter().find(|via| via.id == record.via) {
            let shape = MarkShape::Disc { at: via.at, diameter_nm: via.diameter_nm };
            add(ObjectKind::Teardrop, record.id, Mark { layers: Vec::new(), shape });
        }
    }
    let zones = uuids(ObjectKind::Zone);
    for zone in view.zones().iter().filter(|zone| zones.contains(&zone.id)) {
        for ring in std::iter::once(&zone.points).chain(&zone.holes) {
            add(ObjectKind::Zone, zone.id, Mark { layers: zone.layers.clone(), shape: MarkShape::Ring(ring.clone()) });
        }
    }
    for drawing in view.drawings_for_ids(&uuids(ObjectKind::Drawing)) {
        let drawing = view.resolved_drawing(&drawing);
        for shape in drawing_shapes(&drawing) {
            add(ObjectKind::Drawing, drawing.id, Mark { layers: vec![drawing.layer], shape });
        }
    }

    let placements: BTreeMap<String, ObjectId> =
        wanted.iter().filter(|(kind, _)| *kind == ObjectKind::Placement).map(|(_, id)| (id.to_string(), *id)).collect();
    let ids = placements.keys().cloned().collect();
    for footprint in view.footprints_for_ids(&ids) {
        let Some(&id) = placements.get(&footprint.id) else { continue };
        let rings = footprint.pads.iter().filter_map(|pad| pad.copper).map(|corners| corners.to_vec());
        let mut shapes: Vec<MarkShape> = rings.map(MarkShape::Ring).collect();
        let [low, high] = crate::canvas_camera::footprint_box(footprint);
        shapes.push(MarkShape::Ring(corners(low, high)));
        marks.insert((ObjectKind::Placement, id), shapes.into_iter().map(|shape| Mark { layers: Vec::new(), shape }).collect());
    }
    marks
}

/// A drawing's path with its arcs, or the box around a text or a code.
fn drawing_shapes(drawing: &Drawing) -> Vec<MarkShape> {
    if drawing.is_anchored() {
        let code = drawing.code_bounds().into_iter().flat_map(|area| area.corners());
        let points: Vec<Point> = drawing.text_paths().into_iter().flatten().chain(code).collect();
        let axis = |of: fn(&Point) -> i64| points.iter().map(of).min().zip(points.iter().map(of).max());
        let Some(((left, right), (top, bottom))) = axis(|p| p.x_nm).zip(axis(|p| p.y_nm)) else { return Vec::new() };
        return vec![MarkShape::Ring(corners(Point { x_nm: left, y_nm: top }, Point { x_nm: right, y_nm: bottom }))];
    }
    let count = drawing.points.len();
    let edges = if drawing.closed { count } else { count.saturating_sub(1) };
    let mut points: Vec<Point> = drawing.points.first().copied().into_iter().collect();
    for edge in 0..edges {
        let (start, end) = (drawing.points[edge], drawing.points[(edge + 1) % count]);
        match drawing.arcs.iter().find(|arc| arc.edge == edge) {
            Some(arc) => {
                let arc = ArcTrack {
                    id: drawing.id,
                    layer: drawing.layer,
                    width_nm: drawing.stroke_nm.unwrap_or(1).max(1),
                    center: arc.center,
                    start,
                    end,
                    direction: arc.direction,
                };
                points.extend(chords(&arc).into_iter().skip(1));
            }
            None => points.push(end),
        }
    }
    vec![MarkShape::Line { points, width_nm: drawing.stroke_nm.unwrap_or(0) }]
}

/// The clockwise corners of a box.
fn corners(low: Point, high: Point) -> Vec<Point> {
    vec![low, Point { x_nm: high.x_nm, y_nm: low.y_nm }, high, Point { x_nm: low.x_nm, y_nm: high.y_nm }]
}

/// The arc as short chords from its start to its end; the straight line between them when its
/// stored geometry does not resolve.
fn chords(arc: &ArcTrack) -> Vec<Point> {
    let Ok(geometry) = ArcGeometry::from_track(arc) else { return vec![arc.start, arc.end] };
    let turn = match geometry.direction() {
        Direction::Clockwise => geometry.sweep(),
        Direction::Counterclockwise => -geometry.sweep(),
    };
    let pieces = ((turn.abs() / std::f64::consts::TAU * CHORDS_PER_TURN).ceil() as usize).max(1);
    let between = (1..pieces).map(|piece| {
        let angle = geometry.start_angle() + turn * piece as f64 / pieces as f64;
        let along = |center: i64, part: f64| (center as f64 + geometry.radius() * part).round() as i64;
        Point { x_nm: along(arc.center.x_nm, angle.cos()), y_nm: along(arc.center.y_nm, angle.sin()) }
    });
    std::iter::once(arc.start).chain(between).chain([arc.end]).collect()
}

/// Draw one mark over the board. Objects that are gone and earlier places are dashed, so the
/// colour is not the only difference. `chosen` marks are drawn at full strength.
pub(crate) fn paint(painter: &Painter, camera: &Camera, canvas: Rect, hidden: &BTreeSet<String>, mark: &Mark, tone: Tone, chosen: bool) {
    if !mark.layers.is_empty() && mark.layers.iter().all(|layer| hidden.contains(&layer.to_string())) {
        return;
    }
    let color = tone.color();
    let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
    let stroke = Stroke::new(if chosen { 3. } else { 1.5 }, color);
    let screen = |points: &[Point]| -> Vec<egui::Pos2> { points.iter().map(|&point| camera.screen(point, canvas)).collect() };
    let line = |points: Vec<egui::Pos2>| {
        if !canvas.intersects(Rect::from_points(&points).expand(stroke.width)) {
            return;
        }
        if tone.dashed() {
            painter.extend(Shape::dashed_line(&points, stroke, 6., 4.));
        } else {
            painter.add(Shape::line(points, stroke));
        }
    };
    match &mark.shape {
        MarkShape::Line { points, width_nm } => {
            let points = screen(points);
            let width = *width_nm as f32 * scale;
            if width > stroke.width && canvas.intersects(Rect::from_points(&points).expand(width)) {
                painter.add(Shape::line(points.clone(), Stroke::new(width, color.gamma_multiply(if chosen { 0.6 } else { 0.35 }))));
            }
            line(points);
        }
        MarkShape::Ring(points) => {
            let mut points = screen(points);
            points.extend(points.first().copied());
            line(points);
        }
        MarkShape::Disc { at, diameter_nm } => {
            let center = camera.screen(*at, canvas);
            let radius = (*diameter_nm as f32 * scale / 2.).max(3.);
            if canvas.intersects(Rect::from_center_size(center, egui::Vec2::splat(2. * radius + stroke.width))) {
                painter.circle_filled(center, radius, color.gamma_multiply(if chosen { 0.6 } else { 0.35 }));
                painter.circle_stroke(center, radius, stroke);
            }
        }
    }
}

impl Tone {
    /// The theme's error colour for what is gone, its accent for a changed object and the
    /// drawing colour of schematic wires, which is green in every theme, for what is new.
    fn color(self) -> Color32 {
        let tokens = pcbcraft_chrome::Tokens::get();
        match self {
            Self::Added => tokens.schematic_wire,
            Self::Removed => tokens.error,
            Self::Before | Self::After => tokens.accent,
        }
    }

    /// Whether the mark shows a place that the current board no longer has.
    fn dashed(self) -> bool {
        matches!(self, Self::Removed | Self::Before)
    }
}

/// The path of a drawing that is not a text or a code.
#[cfg(test)]
pub(super) fn outline_for_test(drawing: &Drawing) -> Vec<Point> {
    match drawing_shapes(drawing).remove(0) {
        MarkShape::Line { points, .. } | MarkShape::Ring(points) => points,
        MarkShape::Disc { at, .. } => vec![at],
    }
}
