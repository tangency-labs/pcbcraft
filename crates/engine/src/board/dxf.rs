//! `pcb.export_dxf`: chosen board layers as DXF drawings for mechanical CAD.
//!
//! Copper, solder mask and silkscreen are written as the outlines of the material or openings
//! that are really there, joined where shapes overlap. The Board Outline, courtyards and drawing
//! layers are written as the lines people drew, without their width. Holes are circles at their
//! finished diameter, and slots closed outlines. Arcs are never flattened here.
//!
//! The export only reads the snapshot; it never pours copper or edits the board.

mod writer;

use super::{
    Footprint,
    arc::{Direction, geometry::ArcGeometry},
    clearance::{BoardGeometry, index::Tree},
    definition::{FootprintDefinition, GraphicPurpose},
    drawing::{Drawing, DrawingArc},
    drc::silkscreen::{artwork_with_arcs, mask_openings},
    fabrication::{DEFAULT_SILK_NM, OUTLINE_NM, Output, file_part, zip},
    fill::{CapturedZoneFill, ProblemKind, region},
    geometry::{ArcEdge, Contour},
    origin::{Anchor, Frame, Resolved, Source},
    setup::{Layer, LayerPurpose, Side},
    slot::ResolvedPlatedSlot,
    view::{BoardView, FootprintView, rectangle_points},
};
use crate::{CommandError, Session, library_graphics::Curve, schematic::Point};
use pcbcraft_geometry::planar::{Boundary, Edge, Regions};
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, f64::consts::PI};
use uuid::Uuid;
pub use writer::Unit;
use writer::{Shape, Vertex};

/// Write chosen layers and the holes of one board as DXF text.
pub const EXPORT_DXF: &str = "pcb.export_dxf";

/// Names of the hole layers. Board layers with the same name get a number.
const PLATED_HOLES: &str = "Holes plated";
const OTHER_HOLES: &str = "Holes non-plated";

/// What to write. Layers keep the board's order whatever their order here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// The board layers to write.
    pub layers: BTreeSet<Uuid>,
    /// Add plated and non-plated holes on layers of their own.
    pub holes: bool,
    pub unit: Unit,
    /// The zero point; the board's placement origin when absent.
    pub origin: Option<Anchor>,
    /// Write each board layer, and the holes, to a file of its own.
    pub separate_files: bool,
}

/// One written drawing layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LayerReport {
    /// The board layer, absent for a hole layer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<Uuid>,
    /// The layer's name in the drawing.
    pub name: String,
    pub file: String,
    pub objects: usize,
}

/// The finished files and what they hold.
#[derive(Clone, Debug)]
pub struct Export {
    /// The project's name as part of a file name.
    stem: String,
    pub origin: Resolved,
    pub files: Vec<Output>,
    pub layers: Vec<LayerReport>,
}

impl Export {
    /// The export as one named file: the drawing itself, or a ZIP of several.
    ///
    /// # Errors
    /// Reports a ZIP that cannot be packed.
    pub fn into_download(mut self) -> Result<(String, Vec<u8>), String> {
        if self.files.len() == 1
            && let Some(file) = self.files.pop()
        {
            return Ok((file.name, file.contents.into_bytes()));
        }
        Ok((format!("{}-DXF.zip", self.stem), zip(&self.files)?))
    }
}

/// Join the parts of a file name, both ASCII, shortening `stem` where a file system would refuse
/// the whole name.
fn file_name(stem: &str, tail: &str) -> String {
    const MAX_BYTES: usize = 255;
    let room = MAX_BYTES.saturating_sub(tail.len()).min(stem.len());
    format!("{}{tail}", stem.get(..room).unwrap_or(stem))
}

/// Whether a DXF can hold this layer. Paste and adhesive are process layers without a use in
/// mechanical CAD.
pub fn supports_layer(layer: &Layer) -> bool {
    !matches!(layer.purpose, LayerPurpose::Paste | LayerPurpose::Adhesive)
}

/// The drawing colour of a layer by what it shows, as an AutoCAD colour index.
fn color(purpose: LayerPurpose, side: Option<Side>) -> i16 {
    match (purpose, side) {
        (LayerPurpose::Outline, _) => 7,
        (LayerPurpose::Copper, Some(Side::Back)) => 5,
        (LayerPurpose::Copper, _) => 1,
        (LayerPurpose::Mask, _) => 3,
        (LayerPurpose::Silkscreen, _) => 2,
        (LayerPurpose::Courtyard, _) => 6,
        _ => 8,
    }
}

/// Places board shapes in the output frame, which has Y up.
#[derive(Clone, Copy)]
struct Placer(Frame);

impl Placer {
    fn at(self, point: Point) -> [f64; 2] {
        self.0.to_output_nm([point.x_nm as f64, point.y_nm as f64])
    }

    /// One closed loop of a material boundary. A loop that is a single circle becomes one.
    fn boundary_loop(self, edges: &[Edge]) -> Option<Shape> {
        if let Some(Edge::Arc { center_nm, radius_nm, .. }) = edges.first() {
            let same = |edge: &Edge| {
                matches!(edge, Edge::Arc { center_nm: center, radius_nm: radius, .. }
                    if (radius - radius_nm).abs() < 0.5 && (center[0] - center_nm[0]).hypot(center[1] - center_nm[1]) < 0.5)
            };
            let turn: f64 = edges.iter().map(|edge| if let Edge::Arc { sweep_rad, .. } = edge { *sweep_rad } else { 0. }).sum();
            if edges.iter().all(same) && (turn.abs() - 2. * PI).abs() < 1e-6 {
                return Some(Shape::Circle { center: self.0.to_output_nm(*center_nm), radius: *radius_nm });
            }
        }
        let mut vertices = Vec::with_capacity(edges.len());
        for edge in edges {
            match *edge {
                Edge::Line { start_nm } => vertices.push(Vertex { at: self.0.to_output_nm(start_nm), bulge: 0. }),
                Edge::Arc { start_nm, center_nm, sweep_rad, .. } => self.arc(&mut vertices, start_nm, center_nm, sweep_rad),
            }
        }
        (vertices.len() > 1).then_some(Shape::Path { vertices, closed: true })
    }

    /// Append an arc edge, in parts of at most a half turn. `sweep` is in board coordinates,
    /// whose Y points down, so it changes sign in the drawing.
    fn arc(self, vertices: &mut Vec<Vertex>, start: [f64; 2], center: [f64; 2], sweep: f64) {
        let parts = if sweep.abs() > PI + 1e-9 { 2. } else { 1. };
        let bulge = (-sweep / parts / 4.).tan();
        vertices.push(Vertex { at: self.0.to_output_nm(start), bulge });
        if parts > 1. {
            let (sin, cos) = (sweep / 2.).sin_cos();
            let [x, y] = [start[0] - center[0], start[1] - center[1]];
            let middle = [center[0] + x * cos - y * sin, center[1] + x * sin + y * cos];
            vertices.push(Vertex { at: self.0.to_output_nm(middle), bulge });
        }
    }

    /// Every loop of `material`, outer boundaries before their holes.
    fn material(self, material: &Regions, shapes: &mut Vec<Shape>) -> Result<(), String> {
        for Boundary { outer, holes } in material.boundaries().map_err(|error| error.to_string())? {
            shapes.extend(std::iter::once(&outer).chain(&holes).filter_map(|edges| self.boundary_loop(edges)));
        }
        Ok(())
    }

    /// The centre line of a drawn path with its arcs. A path of one point or less draws nothing.
    fn path(self, points: &[Point], closed: bool, arcs: &[DrawingArc]) -> Option<Shape> {
        let points = match points {
            [first, rest @ .., last] if closed && first == last && !rest.is_empty() => &points[..points.len() - 1],
            points => points,
        };
        if points.len() < 2 {
            return None;
        }
        let mut vertices = Vec::with_capacity(points.len());
        for (index, &start) in points.iter().enumerate() {
            let next = points.get(index + 1).or(points.first().filter(|_| closed));
            match arcs.iter().find(|arc| arc.edge == index).zip(next) {
                Some((arc, &end)) => {
                    let nm = |point: Point| [point.x_nm as f64, point.y_nm as f64];
                    self.arc(&mut vertices, nm(start), nm(arc.center), arc_sweep(arc, start, end));
                }
                None => vertices.push(Vertex { at: self.at(start), bulge: 0. }),
            }
        }
        // Two half circles about one centre are one circle.
        if let (true, [a, b], [first, ..]) = (closed, vertices.as_slice(), arcs)
            && arcs.len() == 2
            && a.bulge == b.bulge
            && arcs.iter().all(|arc| arc.center == first.center)
        {
            let center = self.at(first.center);
            return Some(Shape::Circle { center, radius: (a.at[0] - center[0]).hypot(a.at[1] - center[1]) });
        }
        Some(Shape::Path { vertices, closed })
    }

    /// The circle or arc that the placed path `points` samples.
    fn curve(self, curve: Curve, points: &[Point]) -> Option<Shape> {
        let nm = |point: Point| [point.x_nm as f64, point.y_nm as f64];
        let center = nm(curve.center);
        if curve.sweep_degrees >= 360 {
            return Some(Shape::Circle { center: self.0.to_output_nm(center), radius: curve.radius_nm as f64 });
        }
        let sweep = curve_sweep(curve, points)?;
        let start = nm(*points.first()?);
        let mut vertices = Vec::new();
        self.arc(&mut vertices, start, center, sweep);
        let (sin, cos) = sweep.sin_cos();
        let [x, y] = [start[0] - center[0], start[1] - center[1]];
        let end = [center[0] + x * cos - y * sin, center[1] + x * sin + y * cos];
        vertices.push(Vertex { at: self.0.to_output_nm(end), bulge: 0. });
        Some(Shape::Path { vertices, closed: false })
    }
}

/// The signed sweep of `curve` in board coordinates. The placed path shows which way it runs,
/// also on a mirrored part. `None` when the path is too short to turn.
fn curve_sweep(curve: Curve, points: &[Point]) -> Option<f64> {
    let from = |point: &Point| [(point.x_nm - curve.center.x_nm) as f64, (point.y_nm - curve.center.y_nm) as f64];
    // Over the whole path, as neighboring points of a small arc can round to the same place.
    let turn: f64 = points
        .windows(2)
        .map(|pair| {
            let (a, b) = (from(&pair[0]), from(&pair[1]));
            a[0] * b[1] - a[1] * b[0]
        })
        .sum();
    (turn != 0.).then(|| f64::from(curve.sweep_degrees).to_radians().copysign(turn))
}

/// The ink of a printed circle or arc with its exact edge. `None` when the rounded ends of an
/// arc do not lie on one circle; its sampled path is printed then.
fn curve_ink(curve: Curve, points: &[Point], filled: bool, stroke_nm: i64) -> Option<Vec<Contour>> {
    let Curve { center, radius_nm, sweep_degrees } = curve;
    let half = stroke_nm as f64 / 2.;
    if sweep_degrees >= 360 && filled {
        return Some(vec![Contour::capsule(center, center, radius_nm as f64 + half)]);
    }
    let edge = |start: Point, end: Point, direction: Direction| {
        ArcGeometry::from_edge_with_radius(ArcEdge { center, start, end, direction }, half).ok().map(Contour::from_arc)
    };
    if sweep_degrees >= 360 {
        let [east, west] = [radius_nm, -radius_nm].map(|x| Point { x_nm: center.x_nm + x, ..center });
        return Some(vec![edge(east, west, Direction::Clockwise)?, edge(west, east, Direction::Clockwise)?]);
    }
    // Y points down: increasing angles run clockwise on screen.
    let direction = if curve_sweep(curve, points)? > 0. { Direction::Clockwise } else { Direction::Counterclockwise };
    Some(vec![edge(*points.first()?, *points.last()?, direction)?])
}

/// The signed sweep of a drawn arc in board coordinates, positive from +X towards +Y.
fn arc_sweep(arc: &DrawingArc, start: Point, end: Point) -> f64 {
    let angle = |point: Point| ((point.y_nm - arc.center.y_nm) as f64).atan2((point.x_nm - arc.center.x_nm) as f64);
    let turn = (angle(end) - angle(start)).rem_euclid(2. * PI);
    // Y points down: increasing angles run clockwise on screen.
    match arc.direction {
        Direction::Clockwise => turn,
        Direction::Counterclockwise => turn - 2. * PI,
    }
}

/// Join overlapping shapes and write the outlines of the result. Shapes whose boxes do not meet
/// are joined apart from each other, so the work follows how tangled the copper is, not the size
/// of the board.
fn merged(placer: Placer, parts: Vec<Regions>) -> Result<Vec<Shape>, String> {
    let parts: Vec<_> = parts.into_iter().filter_map(|part| part.bounds_nm().map(|bounds| (part, bounds))).collect();
    let tree = Tree::new(parts.iter().map(|(_, bounds)| *bounds).collect());
    let mut seen = vec![false; parts.len()];
    let mut shapes = Vec::new();
    for first in 0..parts.len() {
        if std::mem::replace(&mut seen[first], true) {
            continue;
        }
        let mut group = vec![first];
        let mut next = 0;
        while let Some(&index) = group.get(next) {
            next += 1;
            for other in tree.candidates(parts[index].1, 0.) {
                if !std::mem::replace(&mut seen[other], true) {
                    group.push(other);
                }
            }
        }
        if let [only] = group.as_slice() {
            placer.material(&parts[*only].0, &mut shapes)?;
        } else {
            group.sort_unstable();
            let inputs: Vec<_> = group.into_iter().map(|index| parts[index].0.clone()).collect();
            placer.material(&Regions::union_all(&inputs).map_err(|error| error.to_string())?, &mut shapes)?;
        }
    }
    Ok(shapes)
}

/// The exact material of one contour, circular sweeps included.
fn material(contour: &Contour) -> Result<Regions, String> {
    match contour.arc_geometry() {
        Some(arc) => arc.stroke_regions(0.).map_err(|error| error.to_string()),
        None => region(contour, 0),
    }
}

/// A finished hole: a circle, or the outline of a slot.
fn slot(placer: Placer, slot: ResolvedPlatedSlot) -> Result<Vec<Shape>, String> {
    let [a, b] = slot.cap_centres();
    merged(placer, vec![material(&Contour::capsule(a, b, slot.width_nm() as f64 / 2.))?])
}

/// The courtyard or fabrication lines of one footprint, with its circles and arcs.
fn footprint_lines(placer: Placer, placement: &Footprint, definition: &FootprintDefinition, purpose: GraphicPurpose, shapes: &mut Vec<Shape>) {
    for rect in definition.graphics.iter().filter(|rect| rect.purpose == purpose) {
        shapes.extend(placer.path(&rectangle_points(placement, rect.center, rect.width_nm, rect.height_nm, rect.rotation), true, &[]));
    }
    for artwork in definition.artwork.iter().filter(|artwork| artwork.purpose == purpose) {
        let closed = artwork.graphic.closed();
        let curve = artwork.graphic.curve().map(|curve| Curve { center: placement.point(curve.center), ..curve });
        shapes.extend(artwork.graphic.paths().iter().filter_map(|points| {
            let placed: Vec<_> = points.iter().map(|&point| placement.point(point)).collect();
            curve.and_then(|curve| placer.curve(curve, &placed)).or_else(|| placer.path(&placed, closed, &[]))
        }));
    }
}

/// The inputs several layers share, prepared once per export.
struct Sources<'a> {
    view: BoardView<'a>,
    placer: Placer,
    footprints: Vec<FootprintView<'a>>,
    drawings: Vec<Drawing>,
}

impl Sources<'_> {
    fn layer(&self, layer: &Layer) -> Result<Vec<Shape>, String> {
        match (layer.purpose, layer.side) {
            (LayerPurpose::Copper, _) => self.copper(layer.id),
            (LayerPurpose::Mask, Some(side)) => {
                let openings = mask_openings(self.view, side, layer.id)?;
                merged(self.placer, openings.iter().map(material).collect::<Result<_, _>>()?)
            }
            (LayerPurpose::Silkscreen, Some(side)) => self.silkscreen(layer.id, side),
            (LayerPurpose::Outline, _) => {
                // The profile joins the paths of all outline layers, so with several of them each
                // one shows its own paths as drawn. An invalid profile is refused either way.
                let mut profile = self.view.profile_drawings()?;
                if self.view.layers().iter().filter(|layer| layer.purpose == LayerPurpose::Outline).count() > 1 {
                    profile = self.view.authored_outline().into_iter().chain(self.view.footprint_outline()).collect();
                }
                let shown = profile.iter().filter(|drawing| drawing.layer == layer.id);
                Ok(shown.filter_map(|drawing| self.placer.path(&drawing.points, drawing.closed, &drawing.arcs)).collect())
            }
            _ => self.lines(layer),
        }
    }

    /// Pads, tracks, vias, etched footprint copper and the current zone fill of one layer.
    fn copper(&self, layer: Uuid) -> Result<Vec<Shape>, String> {
        self.view.require_no_teardrops()?;
        let (geometry, _, _) = BoardGeometry::try_with_physical_islands(self.view)?;
        let mut parts = geometry
            .items
            .iter()
            .filter(|item| !item.mechanical && item.layers.contains(&layer))
            .map(|item| material(&item.contour))
            .collect::<Result<Vec<_>, _>>()?;
        for (_, path) in self.view.etched_footprint_copper()?.iter().filter(|(_, path)| path.layer == layer) {
            parts.push(region(&Contour::polygon(path.points.clone().into(), 0), 0)?);
        }
        if self.view.zones().iter().any(|zone| zone.layers.contains(&layer)) {
            let fill = match self.view.capture_zone_fill() {
                CapturedZoneFill::Disabled => return Err("Copper pours are removed. Use Pour copper before exporting a copper layer.".into()),
                CapturedZoneFill::Enabled(Some(Ok(fill))) if fill.board == self.view.target => fill,
                CapturedZoneFill::Enabled(Some(Err(message))) => return Err(format!("Copper zones could not be poured: {message}")),
                CapturedZoneFill::Enabled(_) => {
                    return Err(
                        "Copper zones are not poured for the current board yet. Use Pour copper and let it finish before exporting a copper layer."
                            .into(),
                    );
                }
            };
            let unfilled = fill.problems.iter().find(|problem| {
                matches!(problem.kind, ProblemKind::NetUnavailable | ProblemKind::Unavailable)
                    && self.view.zones().iter().any(|zone| zone.id == problem.zone && zone.layers.contains(&layer))
            });
            if let Some(problem) = unfilled {
                return Err(format!("A copper zone has no fill: {}", problem.message));
            }
            parts.extend(fill.zones.iter().filter(|zone| zone.layer == layer).flat_map(|zone| &zone.islands).map(|island| island.region.clone()));
        }
        merged(self.placer, parts)
    }

    /// The printed ink of one side: footprint legends and board drawings with their stroke width.
    fn silkscreen(&self, layer: Uuid, side: Side) -> Result<Vec<Shape>, String> {
        let mut ink = Vec::new();
        for graphic in self.footprints.iter().flat_map(|footprint| &footprint.graphics) {
            if graphic.purpose != GraphicPurpose::Silkscreen || graphic.side != side {
                continue;
            }
            let filled = !graphic.triangles.is_empty();
            let points = match graphic.points.as_slice() {
                [first, .., last] if filled && first == last => &graphic.points[..graphic.points.len() - 1],
                points => points,
            };
            let stroke = graphic.stroke_nm.unwrap_or(DEFAULT_SILK_NM);
            match graphic.curve.and_then(|curve| curve_ink(curve, points, filled, stroke)) {
                Some(curve) => ink.extend(curve),
                None => artwork_with_arcs(&mut ink, points, graphic.closed, filled, Some(stroke), &[]),
            }
        }
        for drawing in self.drawings.iter().filter(|drawing| drawing.layer == layer) {
            if drawing.text.is_some() {
                for path in self.view.drawing_text_paths(drawing) {
                    artwork_with_arcs(&mut ink, &path, false, false, drawing.stroke_nm, &[]);
                }
            } else if drawing.code.is_some() {
                ink.extend(self.code(drawing));
            } else {
                let stroke = if drawing.filled { drawing.stroke_nm } else { drawing.stroke_nm.or(Some(OUTLINE_NM)) };
                artwork_with_arcs(&mut ink, &drawing.points, drawing.closed, drawing.filled, stroke, &drawing.arcs);
            }
        }
        merged(self.placer, ink.iter().map(material).collect::<Result<_, _>>()?)
    }

    /// The printed squares of a QR code or barcode.
    fn code(&self, drawing: &Drawing) -> impl Iterator<Item = Contour> {
        self.view.drawing_code_ink(drawing).into_iter().map(|rect| Contour::polygon(rect.corners().into(), 0))
    }

    /// The lines drawn on a courtyard, fabrication, mechanical or user layer. A code has no
    /// lines, so the outline of its printed squares is written.
    fn lines(&self, layer: &Layer) -> Result<Vec<Shape>, String> {
        let mut shapes = Vec::new();
        let purpose = match layer.purpose {
            LayerPurpose::Courtyard => Some(GraphicPurpose::Courtyard),
            LayerPurpose::Fabrication => Some(GraphicPurpose::Fabrication),
            _ => None,
        };
        let board = &self.view.project().board;
        for placement in board.footprints() {
            let side = if placement.bottom { Side::Back } else { Side::Front };
            if let Some((purpose, definition)) = purpose.filter(|_| layer.side == Some(side)).zip(board.definition_for(placement)) {
                footprint_lines(self.placer, placement, definition, purpose, &mut shapes);
            }
        }
        for graphic in self.footprints.iter().flat_map(|footprint| &footprint.user_graphics).filter(|graphic| graphic.layer == layer.id) {
            let curve = graphic.curve.and_then(|curve| self.placer.curve(curve, &graphic.points));
            shapes.extend(curve.or_else(|| self.placer.path(&graphic.points, graphic.closed, &[])));
        }
        for drawing in self.drawings.iter().filter(|drawing| drawing.layer == layer.id) {
            if drawing.text.is_some() {
                shapes.extend(self.view.drawing_text_paths(drawing).iter().filter_map(|path| self.placer.path(path, false, &[])));
            } else if drawing.code.is_some() {
                shapes.extend(merged(self.placer, self.code(drawing).map(|square| material(&square)).collect::<Result<_, _>>()?)?);
            } else {
                shapes.extend(self.placer.path(&drawing.points, drawing.closed, &drawing.arcs));
            }
        }
        Ok(shapes)
    }

    /// Plated holes, then the others, at their finished size.
    fn holes(&self) -> Result<[Vec<Shape>; 2], String> {
        let circle = |center: Point, diameter: i64| Shape::Circle { center: self.placer.at(center), radius: diameter as f64 / 2. };
        let mut plated: Vec<_> = self.view.vias().iter().map(|via| circle(via.at, via.drill_nm)).collect();
        let mut other = Vec::new();
        for footprint in &self.footprints {
            for pad in &footprint.pads {
                plated.extend(pad.drill_nm.map(|drill| circle(pad.center, drill)));
                if let Some(opening) = pad.plated_slot {
                    plated.extend(slot(self.placer, opening)?);
                }
            }
            other.extend(footprint.non_plated_holes.iter().map(|hole| circle(hole.center, hole.diameter_nm)));
            for opening in &footprint.mechanical_slots {
                other.extend(slot(self.placer, *opening)?);
            }
        }
        Ok([plated, other])
    }
}

impl BoardView<'_> {
    /// Every layer a DXF can hold, in the board's layer order.
    pub fn dxf_layers(self) -> Vec<Layer> {
        self.layers().into_iter().filter(supports_layer).collect()
    }

    /// Write the chosen layers as DXF text. A chosen layer with nothing on it is still in the
    /// drawing; a hole layer is left out when the board has no such holes.
    ///
    /// # Errors
    /// Refuses a choice without layers and holes, only holes on a board that has none, an unknown or unsupported layer, a missing
    /// origin, copper with teardrops or without a current fill, and shapes the geometry kernel
    /// cannot join. Nothing is returned then.
    pub fn dxf(self, options: &Options) -> Result<Export, String> {
        let layers = self.dxf_layers();
        if let Some(id) = options.layers.iter().find(|id| !layers.iter().any(|layer| layer.id == **id)) {
            return Err(match self.layers().iter().find(|layer| layer.id == *id) {
                Some(layer) => format!("DXF export does not include the {} layer.", layer.name),
                None => format!("Layer {id} is not on this board."),
            });
        }
        if options.layers.is_empty() && !options.holes {
            return Err("Choose at least one layer or the holes to export.".into());
        }
        let origin = match options.origin {
            Some(anchor) => self.resolve_output_origin(anchor, Source::OutputSetup)?,
            None => self.placement_origin()?,
        };
        let sources =
            Sources { view: self, placer: Placer(origin.frame()), footprints: self.footprints().collect(), drawings: self.drawings().to_vec() };
        let mut taken = vec!["0".to_owned()];
        // Each group becomes one file when the layers are written apart.
        let mut groups: Vec<Vec<(Option<Uuid>, writer::Layer)>> = Vec::new();
        for layer in layers.iter().filter(|layer| options.layers.contains(&layer.id)) {
            let shapes = sources.layer(layer).map_err(|reason| format!("Cannot export the {} layer. {reason}", layer.name))?;
            let name = writer::layer_name(&layer.name, &mut taken);
            groups.push(vec![(Some(layer.id), writer::Layer { name, color: color(layer.purpose, layer.side), shapes })]);
        }
        if options.holes {
            let holes = [PLATED_HOLES, OTHER_HOLES].into_iter().zip(sources.holes()?).filter(|(_, shapes)| !shapes.is_empty());
            let written: Vec<_> =
                holes.map(|(name, shapes)| (None, writer::Layer { name: writer::layer_name(name, &mut taken), color: 4, shapes })).collect();
            if written.is_empty() && options.layers.is_empty() {
                return Err("This board has no holes. Choose at least one layer to export.".into());
            }
            if !written.is_empty() {
                groups.push(written);
            }
        }
        let base = file_part(&self.project().name);
        let mut names = BTreeSet::new();
        let mut export = Export { stem: base.clone(), origin, files: Vec::new(), layers: Vec::new() };
        if !options.separate_files {
            groups = vec![groups.into_iter().flatten().collect()];
        }
        for group in groups {
            let tail = match group.first() {
                Some((Some(_), layer)) if options.separate_files => format!("-{}", file_part(&layer.name)),
                _ if options.separate_files => "-Holes".to_owned(),
                _ => String::new(),
            };
            let mut file = file_name(&base, &format!("{tail}.dxf"));
            let mut number = 2;
            while !names.insert(file.to_lowercase()) {
                file = file_name(&base, &format!("{tail}_{number}.dxf"));
                number += 1;
            }
            export.layers.extend(group.iter().map(|(layer, written)| LayerReport {
                layer: *layer,
                name: written.name.clone(),
                file: file.clone(),
                objects: written.shapes.len(),
            }));
            let written: Vec<_> = group.into_iter().map(|(_, layer)| layer).collect();
            export.files.push(Output { name: file, contents: writer::write(&written, options.unit) });
        }
        Ok(export)
    }
}

impl Session {
    /// Read the command's parameters. Every supported layer and the holes are written unless the
    /// call chooses.
    fn dxf_options(view: BoardView<'_>, params: &Value) -> Result<Options, CommandError> {
        let invalid = |error: serde_json::Error| CommandError::InvalidParams(error.to_string());
        let layers = match params.get("layers") {
            Some(chosen) => serde_json::from_value(chosen.clone()).map_err(invalid)?,
            None => view.dxf_layers().into_iter().map(|layer| layer.id).collect(),
        };
        Ok(Options {
            layers,
            holes: params.get("holes").and_then(Value::as_bool).unwrap_or(true),
            unit: params.get("units").map(|unit| serde_json::from_value(unit.clone())).transpose().map_err(invalid)?.unwrap_or_default(),
            origin: params.get("origin").map(super::origin::parse).transpose().map_err(CommandError::InvalidParams)?.flatten(),
            separate_files: params.get("separate_files").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    /// Answer [`EXPORT_DXF`] for the addressed board.
    pub(crate) fn dxf_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let options = Self::dxf_options(view, params)?;
        // A read-only session cannot run Pour copper, so a fill not yet calculated is poured in
        // memory here. An edit session keeps the refusal, which never blocks the editor.
        let poured = view.zones().iter().any(|zone| zone.layers.iter().any(|layer| options.layers.contains(layer)));
        if poured && self.scope() == crate::SessionScope::ReadOnly && view.zone_fill_enabled() && view.filled_zones().is_none() {
            view.fill_for_check().map_err(|reason| CommandError::Unavailable(format!("Copper zones could not be poured: {reason}")))?;
        }
        let Export { origin, files, layers, .. } = view.dxf(&options).map_err(CommandError::Unavailable)?;
        Ok(json!({"revision":self.revision(),"dxf":{"board":target.board,"units":options.unit,"origin":origin,"layers":layers,"files":files}}))
    }
}

#[cfg(test)]
mod tests;
