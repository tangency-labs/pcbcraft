//! Print set pages: the shapes the Gerber writer plots for each chosen layer, drawn as vector
//! PDF at an explicit or fitted scale, top view or mirrored bottom view, under a title block.
//! Ink colours, line weights, paper and text are fixed, so the editor theme, selection and view
//! never change the document; nothing in it depends on the time, so the same project gives the
//! same bytes.

use super::{
    Aperture, RoundedCore, Selection, aperture_copper_faces, file_part,
    plot::{Ink, Plot, Surface},
    pours::{Segment, Shape},
};
use crate::{
    CommandError, Session,
    board::{
        arc::Direction,
        assembly::drawing::PrintLayer,
        drawing::Drawing,
        origin::Frame,
        output_recipe::{Content as Recipe, Units},
        print_set::{Mode, Orientation, PageSide, PrintSet, PrintedPage, PrintedSet, Scale},
        setup::{Layer, LayerPurpose, Side},
        view::BoardView,
    },
    library_graphics::Fill,
    schematic::{Point, TextAlign},
    schematic_pdf::{
        PdfError,
        pdf::{Bookmark, Document, Page},
    },
};
use std::{
    collections::BTreeMap,
    f64::consts::{PI, TAU},
};
use uuid::Uuid;

const MARGIN: f64 = 36.;
/// Height of the title block along the bottom edge of the paper.
const TITLE_BAND: f64 = 104.;
/// Space between the title block and the drawing area.
const GAP: f64 = 12.;
const TITLE_SIZE: f64 = 12.;
const FIELD_SIZE: f64 = 8.;
const PADDING: f64 = 8.;
const FRAME_WIDTH: f64 = 0.75;
/// Points per board nanometre at 1:1.
const POINTS_PER_NM: f64 = 72. / 25.4e6;
/// Largest distance between a flattened arc and the true arc, in output nanometres.
const ARC_TOLERANCE_NM: f64 = 2_000.;
const MAX_ARC_STEPS: usize = 720;

const BLACK: [u8; 3] = [0, 0, 0];

/// What one chosen layer draws.
#[derive(Clone, Copy, PartialEq)]
enum Drawn {
    Plot(Surface),
    Outline,
    Assembly(Side),
}

/// The resolved layers of one page, in the listed order, with what each draws.
type PageLayers<'a> = Vec<(&'a Layer, Drawn)>;

/// Map output nanometres (Y up) to page points: one scale, the board box centred in the
/// drawing area, X reversed on a mirrored page as seen from below.
struct View {
    min: [f64; 2],
    max: [f64; 2],
    scale: f64,
    offset: [f64; 2],
    mirrored: bool,
}

impl View {
    /// Convert Y-up output nanometres to PDF points. Mirroring reflects X across the
    /// vertical midline of the fitted bounds; Y still increases towards the top of the page.
    fn map(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        let x = if self.mirrored { self.max[0] - x } else { x - self.min[0] };
        [self.offset[0] + x * self.scale, self.offset[1] + (y - self.min[1]) * self.scale]
    }

    fn width(&self, nm: i64) -> f64 {
        nm as f64 * self.scale
    }
}

fn at(point: Point) -> [f64; 2] {
    [point.x_nm as f64, point.y_nm as f64]
}

fn offset([x, y]: [f64; 2], (dx, dy): (i64, i64)) -> [f64; 2] {
    [x + dx as f64, y + dy as f64]
}

/// The points after `start` along a circular arc to `end`, ending exactly at `end`. Clockwise is
/// in the output frame (Y up). Ends that meet make a full circle.
fn arc_points(start: [f64; 2], end: [f64; 2], center: [f64; 2], clockwise: bool) -> Vec<[f64; 2]> {
    let radius = (start[0] - center[0]).hypot(start[1] - center[1]);
    let from = (start[1] - center[1]).atan2(start[0] - center[0]);
    let to = (end[1] - center[1]).atan2(end[0] - center[0]);
    let full = (start[0] - end[0]).hypot(start[1] - end[1]) < 1.;
    let sweep = if full { TAU } else { (if clockwise { from - to } else { to - from }).rem_euclid(TAU) };
    let step = if radius > ARC_TOLERANCE_NM { 2. * (1. - ARC_TOLERANCE_NM / radius).acos() } else { PI / 2. };
    let steps = ((sweep / step).ceil() as usize).clamp(1, MAX_ARC_STEPS);
    let sign = if clockwise { -1. } else { 1. };
    (1..=steps)
        .map(|i| {
            if i == steps {
                return end;
            }
            let angle = from + sign * sweep * i as f64 / steps as f64;
            [center[0] + radius * angle.cos(), center[1] + radius * angle.sin()]
        })
        .collect()
}

/// The vertices of one pour or pad loop, with arcs flattened.
fn ring(segments: &[Segment]) -> Vec<[f64; 2]> {
    let mut points = Vec::new();
    for (i, segment) in segments.iter().enumerate() {
        let start = [segment.start.0 as f64, segment.start.1 as f64];
        points.push(start);
        if let Shape::Arc { center, clockwise, .. } = segment.shape {
            let next = segments[(i + 1) % segments.len()].start;
            let mut arc = arc_points(start, [next.0 as f64, next.1 as f64], [center.0 as f64, center.1 as f64], clockwise);
            arc.pop();
            points.extend(arc);
        }
    }
    points
}

/// Use the same flattened paths and round pen for measuring and painting. A filled
/// area can contain holes, so keep its rings together for the PDF even-odd fill.
enum Artwork {
    Stroke(Vec<[f64; 2]>, i64),
    Grown(Vec<[f64; 2]>, i64),
    Area(Vec<Vec<[f64; 2]>>),
}

impl Artwork {
    /// Extend the output bounds in nanometres by half the pen width around each stroke or
    /// grown polygon vertex on both axes. Unstroked rings need only their vertices.
    fn include(&self, low: &mut [f64; 2], high: &mut [f64; 2]) {
        let mut include = |points: &[[f64; 2]], radius: f64| {
            for point in points {
                for axis in 0..2 {
                    low[axis] = low[axis].min(point[axis] - radius);
                    high[axis] = high[axis].max(point[axis] + radius);
                }
            }
        };
        match self {
            Self::Stroke(points, width) | Self::Grown(points, width) => include(points, *width as f64 / 2.),
            Self::Area(rings) => rings.iter().for_each(|points| include(points, 0.)),
        }
    }

    /// Map vertices and scale pen widths to paper points. Stroke open paths (repeat a lone
    /// point for a round dot), close and fill grown polygons with their stroke, and fill area
    /// rings together without a stroke using the even-odd rule to preserve holes.
    fn draw(&self, page: &mut Page, view: &View) {
        let map = |point| view.map(point);
        match self {
            Self::Stroke(points, width) => match points.as_slice() {
                [] => {}
                [only] => page.path([*only, *only].into_iter().map(map), view.width(*width), false, Fill::None),
                points => page.path(points.iter().copied().map(map), view.width(*width), false, Fill::None),
            },
            Self::Grown(points, width) => page.path(points.iter().copied().map(map), view.width(*width), true, Fill::Solid),
            Self::Area(rings) => page.area(rings.iter().map(|points| points.iter().copied().map(map).collect())),
        }
    }
}

/// Convert one stroked board drawing into output-frame vector artwork, preserving circular arcs.
fn drawing_artwork(drawing: &Drawing, frame: Frame) -> Vec<Artwork> {
    let width = drawing.stroke_nm.unwrap_or(super::OUTLINE_NM).max(1);
    let Some(&first) = drawing.points.first() else { return Vec::new() };
    let to_out = |point: Point| at(frame.to_output(point));
    if drawing.arcs.is_empty() {
        let mut points: Vec<_> = drawing.points.iter().copied().map(to_out).collect();
        if drawing.closed {
            points.push(to_out(first));
        }
        return vec![Artwork::Stroke(points, width)];
    }
    let count = if drawing.closed { drawing.points.len() } else { drawing.points.len().saturating_sub(1) };
    let mut out = Vec::with_capacity(count);
    for edge in 0..count {
        let start = to_out(drawing.points[edge]);
        let end = to_out(drawing.points[(edge + 1) % drawing.points.len()]);
        if let Some(arc) = drawing.arcs.iter().find(|arc| arc.edge == edge) {
            let mut points = vec![start];
            points.extend(arc_points(start, end, to_out(arc.center), arc.direction == Direction::Clockwise));
            out.push(Artwork::Stroke(points, width));
        } else {
            out.push(Artwork::Stroke(vec![start, end], width));
        }
    }
    out
}

type Bounds = ([f64; 2], [f64; 2]);

/// Extend an optional output-frame bounding box with `[low, high]`.
fn include_box(bounds: &mut Option<Bounds>, low: [f64; 2], high: [f64; 2]) {
    *bounds = Some(match *bounds {
        Some((a, b)) => ([a[0].min(low[0]), a[1].min(low[1])], [b[0].max(high[0]), b[1].max(high[1])]),
        None => (low, high),
    });
}

/// Include one artwork's stroke/fill extents into an optional bounding box.
fn include_artwork(bounds: &mut Option<Bounds>, art: &Artwork) {
    let (mut low, mut high) = bounds.unwrap_or(([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]));
    art.include(&mut low, &mut high);
    if low[0].is_finite() && high[0].is_finite() {
        *bounds = Some((low, high));
    }
}

/// Precomputed bounds for one plotted surface, keeping shared process artwork distinct from
/// layer-keyed drawings so selecting one layer UUID never measures another layer's ink.
struct PlotBounds {
    surface: Surface,
    shared: Option<Bounds>,
    by_layer: BTreeMap<Uuid, Bounds>,
}

/// A complete contour or one layer's open run of a joined contour.
struct OutlineContour {
    layer: Uuid,
    points: Vec<[f64; 2]>,
    closed: bool,
    low: [f64; 2],
    high: [f64; 2],
}

/// Joining can reverse paths, but preserves their exact integer edges.
fn edge_key(a: Point, b: Point) -> [[i64; 2]; 2] {
    let mut key = [[a.x_nm, a.y_nm], [b.x_nm, b.y_nm]];
    key.sort_unstable();
    key
}

/// A footprint join rebuilds even unrelated closed drawings on a synthetic layer. Recover
/// attribution from the original paths, not that layer. The join rejects arcs and touching
/// contours, so each joined straight edge has one owner. If open paths could not be joined
/// beside a cutout, only closed paths survived; give them precedence over unused open edges.
fn outline_owners(view: BoardView<'_>, frame: Frame) -> BTreeMap<[[i64; 2]; 2], Uuid> {
    let mut owners = BTreeMap::new();
    if view.footprint_outline().next().is_none() {
        return owners;
    }
    for drawing in view.authored_outline().into_iter().chain(view.footprint_outline()) {
        let points = &drawing.points;
        let count = if drawing.closed { points.len() } else { points.len().saturating_sub(1) };
        for (&a, &b) in points.iter().zip(points.iter().cycle().skip(1)).take(count) {
            let key = edge_key(frame.to_output(a), frame.to_output(b));
            if drawing.closed {
                owners.insert(key, drawing.layer);
            } else {
                owners.entry(key).or_insert(drawing.layer);
            }
        }
    }
    owners
}

/// Split at ownership changes only. Closing a partial run would add a spurious chord;
/// measuring it against the whole loop would shrink pages selecting just that run.
fn split_outline(contour: &[Point], layers: &[Uuid], out: &mut Vec<OutlineContour>) {
    let mut start = 0;
    for run in layers.chunk_by(|a, b| a == b) {
        let end = start + run.len();
        let points: Vec<_> = (start..=end).map(|i| at(contour[i % contour.len()])).collect();
        let (mut low, mut high) = (points[0], points[0]);
        for point in &points {
            for axis in 0..2 {
                low[axis] = low[axis].min(point[axis]);
                high[axis] = high[axis].max(point[axis]);
            }
        }
        out.push(OutlineContour { layer: run[0], points, closed: false, low, high });
        start = end;
    }
}

/// One aperture flashed at `center`.
fn flash(center: [f64; 2], aperture: &Aperture) -> Artwork {
    match aperture {
        Aperture::Circle(diameter) => Artwork::Stroke(vec![center], *diameter),
        Aperture::Rectangle(width, height) => {
            let [w, h] = [*width as f64 / 2., *height as f64 / 2.];
            let [x, y] = center;
            Artwork::Area(vec![vec![[x - w, y - h], [x + w, y - h], [x + w, y + h], [x - w, y + h]]])
        }
        Aperture::Obround(width, height) => {
            let reach = (width - height).abs() as f64 / 2.;
            let [x, y] = center;
            let ends = if width >= height { [[x - reach, y], [x + reach, y]] } else { [[x, y - reach], [x, y + reach]] };
            Artwork::Stroke(ends.to_vec(), *width.min(height))
        }
        Aperture::Diamond(diameter) => {
            let r = *diameter as f64 / 2.;
            let [x, y] = center;
            Artwork::Area(vec![vec![[x + r, y], [x, y + r], [x - r, y], [x, y - r]]])
        }
        Aperture::Rounded { diameter, core, .. } => match core {
            RoundedCore::Dot(point) => Artwork::Stroke(vec![offset(center, *point)], *diameter),
            RoundedCore::Line(points) => Artwork::Stroke(points.map(|point| offset(center, point)).to_vec(), *diameter),
            RoundedCore::Quad(points) => Artwork::Grown(points.map(|point| offset(center, point)).to_vec(), *diameter),
        },
        Aperture::Polygon { vertices, stroke_nm, .. } => {
            let points: Vec<_> = vertices.iter().map(|&point| offset(center, point)).collect();
            // PDF line width zero paints a device hairline, not an absent stroke.
            if *stroke_nm == 0 { Artwork::Area(vec![points]) } else { Artwork::Grown(points, *stroke_nm) }
        }
    }
}

/// One plotted shape.
fn artwork(ink: &Ink) -> Artwork {
    match ink {
        Ink::Stroke { points, width_nm } => Artwork::Stroke(points.iter().copied().map(at).collect(), *width_nm),
        Ink::Arc { ends: [start, end], center, clockwise, width_nm } => {
            let mut points = vec![at(*start)];
            points.extend(arc_points(at(*start), at(*end), at(*center), *clockwise));
            Artwork::Stroke(points, *width_nm)
        }
        Ink::Flash { at: point, aperture } => flash(at(*point), aperture),
        Ink::Area(area) => Artwork::Area(std::iter::once(&area.outer).chain(&area.holes).map(|segments| ring(segments)).collect()),
    }
}

/// The fixed ink of a layer: copper by its place in the stack, other layers by purpose.
fn colour(layer: &Layer, copper_faces: [Option<Uuid>; 2]) -> [u8; 3] {
    let back = layer.side == Some(Side::Back);
    match layer.purpose {
        LayerPurpose::Copper if copper_faces[0] == Some(layer.id) => [200, 30, 30],
        LayerPurpose::Copper if copper_faces[1] == Some(layer.id) => [30, 70, 200],
        LayerPurpose::Copper => [0, 140, 70],
        LayerPurpose::Silkscreen if back => [90, 90, 90],
        LayerPurpose::Mask => [150, 60, 170],
        LayerPurpose::Paste => [120, 120, 120],
        LayerPurpose::Adhesive => [220, 130, 0],
        _ => BLACK,
    }
}

/// What a page layer draws, or `None` when the Gerber writer has no plot for it.
fn drawn(layer: &Layer) -> Option<Drawn> {
    let surface = |make: fn(Side) -> Surface| layer.side.map(|side| Drawn::Plot(make(side)));
    match layer.purpose {
        LayerPurpose::Copper => Some(Drawn::Plot(Surface::Copper(layer.id))),
        LayerPurpose::Mask => surface(Surface::Mask),
        LayerPurpose::Paste => surface(Surface::Paste),
        LayerPurpose::Adhesive => surface(Surface::Adhesive),
        LayerPurpose::Silkscreen => surface(Surface::Silkscreen),
        LayerPurpose::Fabrication => layer.side.map(Drawn::Assembly),
        LayerPurpose::Outline => Some(Drawn::Outline),
        _ => None,
    }
}

/// A ratio as `n:1` or `1:n` with at most three decimals.
fn ratio_text(ratio: f64) -> String {
    let trim = |value: f64| {
        let text = format!("{value:.3}");
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    if ratio >= 1. { format!("{}:1", trim(ratio)) } else { format!("1:{}", trim(1. / ratio)) }
}

/// Lay out resolved sheet text independently of board geometry. Wrap long values rather
/// than making them illegible, and reject overflow rather than clipping a field.
fn sheet_fields(page: &mut Page, width: f64, lines: &[(f64, String)], number: usize) -> Result<(), CommandError> {
    const MIN: f64 = 6.;
    let pdf = |error: PdfError| CommandError::Unavailable(error.to_string());
    let mut y = MARGIN + TITLE_BAND - PADDING;
    for (size, text) in lines {
        let natural = page.text_width(*size, text).map_err(pdf)?;
        let size = (size * width / natural).clamp(MIN, *size);
        let mut start = 0;
        let mut used = 0.;
        for (index, ch) in text.char_indices() {
            let advance = page.text_width(size, ch.encode_utf8(&mut [0; 4])).map_err(pdf)?;
            if used + advance > width + 1e-6 {
                page.text([MARGIN + PADDING, y - size / 2.], size, 0., TextAlign::Start, &text[start..index]).map_err(pdf)?;
                y -= size * 1.25;
                start = index;
                used = 0.;
            }
            used += advance;
        }
        if y - size < MARGIN + 2. {
            return Err(CommandError::Unavailable(format!(
                "Print set page {number}: title block does not fit. Shorten the fields or choose wider paper."
            )));
        }
        page.text([MARGIN + PADDING, y - size / 2.], size, 0., TextAlign::Start, &text[start..]).map_err(pdf)?;
        y -= size * 1.25;
    }
    Ok(())
}

/// The layers of each page of `set`, resolved against the board's `layers`, and the one ad-hoc
/// selection that plots every chosen layer and the outline in one frame. A layer the board does
/// not have, or one with no Gerber plot, is refused with its page number and ID.
fn resolve<'a>(board: Uuid, layers: &'a [Layer], set: &PrintSet) -> Result<(Vec<PageLayers<'a>>, Recipe), CommandError> {
    set.content.validate().map_err(CommandError::InvalidParams)?;
    let content = &set.content;
    let mut pages = Vec::with_capacity(content.pages.len());
    for (index, page) in content.pages.iter().enumerate() {
        let number = index + 1;
        if page.board != board {
            return Err(CommandError::Unavailable(format!("Print set page {number} names missing board {}.", page.board)));
        }
        let resolved = page
            .layers
            .iter()
            .map(|id| {
                let layer = layers.iter().find(|layer| layer.id == *id).ok_or_else(|| {
                    CommandError::Unavailable(format!("Print set page {number} names layer {id}, which this board does not have."))
                })?;
                let drawn = drawn(layer).ok_or_else(|| {
                    CommandError::Unavailable(format!(
                        "Print set page {number} names the {} layer ({id}), which has no Gerber plot. Print sets draw copper, solder mask, paste, adhesive, silkscreen, fabrication and Board Outline layers.",
                        layer.name
                    ))
                })?;
                Ok((layer, drawn))
            })
            .collect::<Result<Vec<_>, CommandError>>()?;
        pages.push(resolved);
    }
    let mut gerber_layers: Vec<Uuid> =
        pages.iter().flatten().filter(|(_, draw)| !matches!(draw, Drawn::Assembly(_))).map(|(layer, _)| layer.id).collect();
    gerber_layers.extend(layers.iter().filter(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id));
    gerber_layers.sort_unstable();
    gerber_layers.dedup();
    let recipe = Recipe {
        name: content.name.clone(),
        board,
        placement_columns: None,
        units: Units::Mm,
        file_stem: "print".into(),
        gerber_layers,
        drill: false,
        assembly_layers: false,
        test_netlist: false,
        origin: None,
        assembly_profile: None,
        panel: None,
    };
    Ok((pages, recipe))
}

impl Session {
    /// Before a print set is drawn in a read-only session, pour a copper zone fill that has not
    /// been calculated in memory, as `pcb.export_fabrication` does, when a page draws copper. Edit
    /// sessions keep the pending-fill refusal and leave pouring to Pour copper. A missing layer
    /// is refused first, with its ID.
    pub(crate) fn pour_missing_print_fill(&self, view: BoardView<'_>, set: &PrintSet) -> Result<(), CommandError> {
        let layers = view.layers();
        let (_, recipe) = resolve(view.target.board, &layers, set)?;
        self.pour_missing_fill_or(view, Selection::output_setup(Some(&recipe)), "No print set was drawn.")
    }
}

impl BoardView<'_> {
    /// Draw `set` as one PDF, as [`crate::board::print_set::EXPORT_PRINT_SET`] describes. Every
    /// layer a page names is resolved now; a missing one is refused with its ID.
    pub fn print_set(self, set: &PrintSet) -> Result<PrintedSet, CommandError> {
        let content = &set.content;
        let layers = self.layers();
        let (pages, recipe) = resolve(self.target.board, &layers, set)?;
        let mut plots: Vec<Plot> = Vec::new();
        let fabrication = self
            .plotted_fabrication(Selection::output_setup(Some(&recipe)), super::Build::default(), Some(&mut plots))
            .map_err(CommandError::Unavailable)?;
        let outline = fabrication.outline.ok_or_else(|| CommandError::Unavailable(super::OUTLINE_REQUIRED.into()))?;
        let copper_faces = self.setup().map_or([None, None], aperture_copper_faces);
        let pdf = |error: PdfError| CommandError::Unavailable(error.to_string());

        let frame = fabrication.origin.frame();
        // Flatten each outline contour once with its source Outline layer UUID and exact bounds.
        let owners = outline_owners(self, frame);
        let mut outline_contours = Vec::with_capacity(outline.contours.len());
        for (contour_index, contour) in outline.contours.iter().enumerate() {
            let mut layer = outline.contour_layers[contour_index];
            if !owners.is_empty() {
                let edges = contour.iter().zip(contour.iter().cycle().skip(1));
                let layers = edges
                    .map(|(&a, &b)| owners.get(&edge_key(a, b)).copied())
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| CommandError::Unavailable("Cannot identify the source of a joined Board Outline edge.".into()))?;
                layer = layers[0];
                if layers.iter().any(|&id| id != layer) {
                    split_outline(contour, &layers, &mut outline_contours);
                    continue;
                }
            }
            let arcs = outline.arcs.get(&contour_index);
            let mut points = Vec::new();
            for (edge, &start) in contour.iter().enumerate() {
                points.push(at(start));
                if let Some(arc) = arcs.and_then(|arcs| arcs.iter().find(|arc| arc.edge == edge)) {
                    let end = contour[(edge + 1) % contour.len()];
                    let mut curve = arc_points(at(start), at(end), at(arc.center), arc.direction == Direction::Clockwise);
                    curve.pop();
                    points.extend(curve);
                }
            }
            let [c_min, c_max] = outline.contour_bounds[contour_index];
            outline_contours.push(OutlineContour { layer, points, closed: true, low: at(c_min), high: at(c_max) });
        }
        // Measure once per plot, keeping shared process artwork distinct from layer-keyed items.
        let plot_bounds: Vec<PlotBounds> = plots
            .iter()
            .map(|plot| {
                let mut shared = None;
                let mut by_layer: BTreeMap<Uuid, Option<Bounds>> = BTreeMap::new();
                for item in &plot.items {
                    let art = artwork(&item.ink);
                    match item.layer {
                        Some(layer_id) => include_artwork(by_layer.entry(layer_id).or_default(), &art),
                        None => include_artwork(&mut shared, &art),
                    }
                }
                let by_layer = by_layer.into_iter().filter_map(|(id, bounds)| bounds.map(|b| (id, b))).collect();
                PlotBounds { surface: plot.surface, shared, by_layer }
            })
            .collect();
        // Collect board drawings authored on any selected Fabrication layer UUID.
        let mut fab_drawings: BTreeMap<Uuid, Vec<Artwork>> = BTreeMap::new();
        let mut fab_bounds: BTreeMap<Uuid, Bounds> = BTreeMap::new();
        let selected_fab_ids: std::collections::BTreeSet<Uuid> =
            pages.iter().flatten().filter(|(_, draw)| matches!(draw, Drawn::Assembly(_))).map(|(layer, _)| layer.id).collect();
        if !selected_fab_ids.is_empty() {
            for drawing in self.drawings().into_iter().filter(|drawing| selected_fab_ids.contains(&drawing.layer)) {
                let items = drawing_artwork(&drawing, frame);
                let mut entry_bounds = fab_bounds.get(&drawing.layer).copied();
                for art in &items {
                    include_artwork(&mut entry_bounds, art);
                }
                if let Some(bounds) = entry_bounds {
                    fab_bounds.insert(drawing.layer, bounds);
                }
                fab_drawings.entry(drawing.layer).or_default().extend(items);
            }
        }
        let project = &self.project().name;
        let one_line = |text: &str| -> String { text.replace(['\r', '\n'], " ") };
        let total = content.pages.len();

        let parts = (!selected_fab_ids.is_empty()).then(|| self.print_parts()).transpose()?;
        let output = |point| at(frame.to_output(point));
        let mut document = Document::new();
        let mut printed = Vec::with_capacity(total);
        for (index, (spec, resolved)) in content.pages.iter().zip(&pages).enumerate() {
            let number = index + 1;
            let paper = spec.paper.points(spec.orientation);
            let area_min = [MARGIN, MARGIN + TITLE_BAND + GAP];
            let area_max = [paper[0] - MARGIN, paper[1] - MARGIN];
            let area = [area_max[0] - area_min[0], area_max[1] - area_min[1]];
            let weight = f64::from(spec.presentation.line_weight_nm) * POINTS_PER_NM;
            let explicit_outline = resolved.iter().any(|(_, layer)| *layer == Drawn::Outline);
            let (mut min, mut max) = if explicit_outline {
                let mut explicit = None;
                for (layer, _) in resolved.iter().filter(|(_, drawn)| *drawn == Drawn::Outline) {
                    for contour in outline_contours.iter().filter(|contour| contour.layer == layer.id) {
                        include_box(&mut explicit, contour.low, contour.high);
                    }
                }
                let Some(bounds) = explicit else {
                    return Err(CommandError::Unavailable(format!("Print set page {number} selects an Outline layer with no closed Board Outline.")));
                };
                bounds
            } else {
                (at(outline.min), at(outline.max))
            };
            let mut extend = |low: [f64; 2], high: [f64; 2]| {
                min = [min[0].min(low[0]), min[1].min(low[1])];
                max = [max[0].max(high[0]), max[1].max(high[1])];
            };
            for (layer, drawn) in resolved {
                match drawn {
                    Drawn::Plot(surface) => {
                        if let Some(bounds) = plot_bounds.iter().find(|entry| entry.surface == *surface) {
                            if let Some((low, high)) = bounds.shared {
                                extend(low, high);
                            }
                            if let Some(&(low, high)) = bounds.by_layer.get(&layer.id) {
                                extend(low, high);
                            }
                        }
                    }
                    Drawn::Assembly(_) => {
                        if let Some(&(low, high)) = fab_bounds.get(&layer.id) {
                            extend(low, high);
                        }
                    }
                    Drawn::Outline => {}
                }
            }
            let size = [(max[0] - min[0]).max(1.), (max[1] - min[1]).max(1.)];
            let selected_fab = |side: Side| -> Vec<Uuid> {
                resolved.iter().filter(|(_, drawn)| *drawn == Drawn::Assembly(side)).map(|(layer, _)| layer.id).collect()
            };
            let front_fab = selected_fab(Side::Front);
            let back_fab = selected_fab(Side::Back);
            // Body pens and the minimum label height are fixed in paper points. Measure at
            // the candidate scale, in the same output frame as the board outline.
            let mut measure = Page::new(paper);
            let mut bounds = |scale: f64| {
                let (mut low, mut high) = (min, max);
                if let Some(parts) = &parts {
                    for (side, fab_layers) in [(Side::Front, &front_fab), (Side::Back, &back_fab)] {
                        if !fab_layers.is_empty() {
                            parts
                                .measure(side, fab_layers, scale, &mut measure, |point, radius| {
                                    let xy = output(point);
                                    for axis in 0..2 {
                                        low[axis] = low[axis].min(xy[axis] - radius / scale);
                                        high[axis] = high[axis].max(xy[axis] + radius / scale);
                                    }
                                })
                                .map_err(pdf)?;
                        }
                    }
                }
                let span = [(high[0] - low[0]).max(1.), (high[1] - low[1]).max(1.)];
                Ok::<_, CommandError>((low, high, span))
            };
            let fits = |span: [f64; 2], scale: f64| span[0] * scale <= area[0] + 1e-6 && span[1] * scale <= area[1] + 1e-6;
            let scale = match spec.scale {
                Scale::Fit => {
                    let mut upper = (area[0] / size[0]).min(area[1] / size[1]);
                    let mut best = upper;
                    if !fits(bounds(upper)?.2, upper) {
                        // Retain only measured fits: a long minimum-size label may not fit
                        // at any scale, and an approximate refit could still clip its end.
                        best = 0.;
                        for _ in 0..32 {
                            let candidate = (best + upper) / 2.;
                            if fits(bounds(candidate)?.2, candidate) {
                                best = candidate;
                            } else {
                                upper = candidate;
                            }
                        }
                        if best == 0. {
                            return Err(CommandError::Unavailable(format!(
                                "Print set page {number} cannot fit the assembly artwork. Choose larger paper."
                            )));
                        }
                    }
                    best
                }
                Scale::Ratio { drawing, board } => {
                    let scale = f64::from(drawing) / f64::from(board) * POINTS_PER_NM;
                    let size = bounds(scale)?.2;
                    if !fits(size, scale) {
                        let mm = |points: f64| format!("{:.1}", points * 25.4 / 72.);
                        let turned = match spec.orientation {
                            Orientation::Landscape => "landscape",
                            Orientation::Portrait => "portrait",
                        };
                        return Err(CommandError::Unavailable(format!(
                            "Print set page {number} at {drawing}:{board} needs {} x {} mm, but the drawing area of {} {turned} paper is {} x {} mm. Choose a smaller scale, fit or larger paper.",
                            mm(size[0] * scale),
                            mm(size[1] * scale),
                            spec.paper.label(),
                            mm(area[0]),
                            mm(area[1])
                        )));
                    }
                    scale
                }
            };
            let (min, max, size) = bounds(scale)?;
            let mirrored = spec.mirrored;
            let view = View {
                min,
                max,
                scale,
                offset: [area_min[0] + (area[0] - size[0] * scale) / 2., area_min[1] + (area[1] - size[1] * scale) / 2.],
                mirrored,
            };
            let ratio = scale / POINTS_PER_NM;
            let mut page = Page::new(paper);
            page.clip_rect(area_min.map(|n| n - weight / 2.), area_max.map(|n| n + weight / 2.));
            let draw_contours = |page: &mut Page, filter: Option<Uuid>| {
                page.set_ink(BLACK);
                for contour in outline_contours.iter().filter(|contour| filter.is_none_or(|id| contour.layer == id)) {
                    page.path(contour.points.iter().map(|&point| view.map(point)), weight, contour.closed, Fill::None);
                }
            };
            let mut shared_plot_painted: Vec<Surface> = Vec::new();
            let mut shared_assembly_painted = [false; 2];
            for (layer, drawn) in resolved {
                match drawn {
                    Drawn::Outline => draw_contours(&mut page, Some(layer.id)),
                    Drawn::Assembly(side) => {
                        page.set_ink(BLACK);
                        if let Some(parts) = &parts {
                            let slot = usize::from(*side == Side::Back);
                            let include_shared = !shared_assembly_painted[slot];
                            shared_assembly_painted[slot] = true;
                            let selected = if *side == Side::Back { &back_fab } else { &front_fab };
                            let cross_ink = match spec.presentation.mode {
                                Mode::Monochrome => BLACK,
                                Mode::Colour => crate::board::assembly::drawing::CROSS_INK,
                            };
                            parts
                                .draw(PrintLayer { side: *side, layer: layer.id, selected, include_shared, scale, cross_ink }, &mut page, |point| {
                                    view.map(output(point))
                                })
                                .map_err(pdf)?;
                        }
                        if let Some(drawings) = fab_drawings.get(&layer.id) {
                            page.set_ink(BLACK);
                            for art in drawings {
                                art.draw(&mut page, &view);
                            }
                        }
                    }
                    Drawn::Plot(surface) => {
                        let include_shared = !shared_plot_painted.contains(surface);
                        if include_shared {
                            shared_plot_painted.push(*surface);
                        }
                        page.set_ink(if spec.presentation.mode == Mode::Colour { colour(layer, copper_faces) } else { BLACK });
                        for plot in plots.iter().filter(|plot| plot.surface == *surface) {
                            for item in plot.items.iter().filter(|item| item.layer == Some(layer.id) || (include_shared && item.layer.is_none())) {
                                artwork(&item.ink).draw(&mut page, &view);
                            }
                        }
                    }
                }
            }
            if !explicit_outline {
                draw_contours(&mut page, None);
            }
            page.restore();

            // Title block.
            let [left, bottom] = [MARGIN, MARGIN];
            let [right, top] = [paper[0] - MARGIN, MARGIN + TITLE_BAND];
            page.path([[left, bottom], [right, bottom], [right, top], [left, top]], FRAME_WIDTH, true, Fill::None);
            let block = spec.title_block.resolve(self.project(), number)?;
            let title = block.title;
            let side = match spec.side {
                PageSide::Top => "Top side, viewed from above (not mirrored)",
                PageSide::Bottom => "Bottom side, viewed from below (mirrored)",
            };
            let scale_text = match spec.scale {
                Scale::Fit => format!("Scale fit ({})", ratio_text(ratio)),
                Scale::Ratio { drawing, board } => format!("Scale {drawing}:{board}"),
            };
            let mut identity = format!("Project: {}    Print set: {}", one_line(project.as_str()), content.name);
            if let Some(revision) = block.revision {
                identity.push_str(&format!("    Revision: {revision}"));
            }
            let names: Vec<_> = resolved.iter().map(|(layer, _)| one_line(layer.name.as_str())).collect();
            let mut lines = vec![
                (TITLE_SIZE, title.clone()),
                (FIELD_SIZE, identity),
                (FIELD_SIZE, format!("Page {number} of {total}    {side}    {scale_text}")),
                (FIELD_SIZE, format!("Layers: {}", names.join(", "))),
            ];
            if let Some(notes) = block.notes {
                lines.push((FIELD_SIZE, format!("Notes: {notes}")));
            }
            lines.push((FIELD_SIZE, format!("Board: {} x {} mm", super::mm(outline.width_nm, 6), super::mm(outline.height_nm, 6))));
            sheet_fields(&mut page, right - left - 2. * PADDING, &lines, number)?;
            document.add_page(page);
            printed.push(PrintedPage {
                id: spec.id,
                title,
                side: spec.side,
                mirrored,
                scale: spec.scale,
                paper_per_board: (ratio * 1e6).round() / 1e6,
            });
        }
        let bookmarks: Vec<_> = printed.iter().map(|page| Bookmark { title: &page.title, parent: None }).collect();
        let bytes = document.finish(&bookmarks).map_err(pdf)?;
        Ok(PrintedSet { name: format!("{}-{}.pdf", file_part(project), file_part(&content.name)), pages: printed, bytes })
    }
}
