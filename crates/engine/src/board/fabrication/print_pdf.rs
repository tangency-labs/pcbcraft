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
use std::f64::consts::{PI, TAU};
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

    fn draw(self, page: &mut Page, view: &View) {
        let map = |point| view.map(point);
        match self {
            Self::Stroke(mut points, width) => {
                if let [only] = points[..] {
                    points.push(only);
                }
                if !points.is_empty() {
                    page.path(points.into_iter().map(map), view.width(width), false, Fill::None);
                }
            }
            Self::Grown(points, width) => page.path(points.into_iter().map(map), view.width(width), true, Fill::Solid),
            Self::Area(rings) => page.area(rings.into_iter().map(|points| points.into_iter().map(map).collect())),
        }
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
        let fabrication =
            self.plotted_fabrication(Selection::output_setup(Some(&recipe)), None, Some(&mut plots)).map_err(CommandError::Unavailable)?;
        let outline = fabrication.outline.ok_or_else(|| CommandError::Unavailable(super::OUTLINE_REQUIRED.into()))?;
        let copper_faces = self.setup().map_or([None, None], aperture_copper_faces);
        let pdf = |error: PdfError| CommandError::Unavailable(error.to_string());

        let min = at(outline.min);
        let max = at(outline.max);
        // Measure once per plot, not once per page or assembly fit iteration.
        let plot_bounds: Vec<_> = plots
            .iter()
            .map(|plot| {
                let (mut low, mut high) = (min, max);
                for item in &plot.items {
                    artwork(&item.ink).include(&mut low, &mut high);
                }
                (plot.surface, low, high)
            })
            .collect();
        let project = &self.project().name;
        let one_line = |text: &str| -> String { text.replace(['\r', '\n'], " ") };
        let total = content.pages.len();

        let parts = pages.iter().flatten().any(|(_, layer)| matches!(layer, Drawn::Assembly(_))).then(|| self.print_parts()).transpose()?;
        let output = |point| at(fabrication.origin.frame().to_output(point));
        let mut document = Document::new();
        let mut printed = Vec::with_capacity(total);
        for (index, (spec, resolved)) in content.pages.iter().zip(&pages).enumerate() {
            let number = index + 1;
            let paper = spec.paper.points(spec.orientation);
            let area_min = [MARGIN, MARGIN + TITLE_BAND + GAP];
            let area_max = [paper[0] - MARGIN, paper[1] - MARGIN];
            let area = [area_max[0] - area_min[0], area_max[1] - area_min[1]];
            let weight = f64::from(spec.presentation.line_weight_nm) * POINTS_PER_NM;
            let (mut min, mut max) = (min, max);
            for &(surface, low, high) in &plot_bounds {
                if resolved.iter().any(|(_, layer)| *layer == Drawn::Plot(surface)) {
                    for axis in 0..2 {
                        min[axis] = min[axis].min(low[axis]);
                        max[axis] = max[axis].max(high[axis]);
                    }
                }
            }
            let size = [(max[0] - min[0]).max(1.), (max[1] - min[1]).max(1.)];
            // Body pens and the minimum label height are fixed in paper points. Measure at
            // the candidate scale, in the same output frame as the board outline.
            let mut measure = Page::new(paper);
            let mut bounds = |scale: f64| {
                let (mut low, mut high) = (min, max);
                for (_, layer) in resolved {
                    if let (Some(parts), Drawn::Assembly(side)) = (&parts, layer) {
                        parts
                            .measure(*side, scale, &mut measure, |point, radius| {
                                let xy = output(point);
                                for axis in 0..2 {
                                    low[axis] = low[axis].min(xy[axis] - radius / scale);
                                    high[axis] = high[axis].max(xy[axis] + radius / scale);
                                }
                            })
                            .map_err(pdf)?;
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
            let draw_outline = |page: &mut Page| {
                page.set_ink(BLACK);
                for (contour_index, contour) in outline.contours.iter().enumerate() {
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
                    page.path(points.into_iter().map(|point| view.map(point)), weight, true, Fill::None);
                }
            };
            for (layer, drawn) in resolved {
                if *drawn == Drawn::Outline {
                    draw_outline(&mut page);
                }
                if let (Some(parts), Drawn::Assembly(side)) = (&parts, drawn) {
                    page.set_ink(BLACK);
                    let cross_ink = match spec.presentation.mode {
                        Mode::Monochrome => BLACK,
                        Mode::Colour => crate::board::assembly::drawing::CROSS_INK,
                    };
                    parts.draw(*side, &mut page, scale, cross_ink, |point| view.map(output(point))).map_err(pdf)?;
                }
                if let Drawn::Plot(surface) = drawn {
                    page.set_ink(if spec.presentation.mode == Mode::Colour { colour(layer, copper_faces) } else { BLACK });
                    for plot in plots.iter().filter(|plot| plot.surface == *surface) {
                        for item in &plot.items {
                            artwork(&item.ink).draw(&mut page, &view);
                        }
                    }
                }
            }
            if !resolved.iter().any(|(_, layer)| *layer == Drawn::Outline) {
                draw_outline(&mut page);
            }
            page.restore();

            // Title block.
            let [left, bottom] = [MARGIN, MARGIN];
            let [right, top] = [paper[0] - MARGIN, MARGIN + TITLE_BAND];
            page.path([[left, bottom], [right, bottom], [right, top], [left, top]], FRAME_WIDTH, true, Fill::None);
            let block = &spec.title_block;
            let title = block.title.resolve(self.project(), number)?;
            let side = match spec.side {
                PageSide::Top => "Top side, viewed from above (not mirrored)",
                PageSide::Bottom => "Bottom side, viewed from below (mirrored)",
            };
            let scale_text = match spec.scale {
                Scale::Fit => format!("Scale fit ({})", ratio_text(ratio)),
                Scale::Ratio { drawing, board } => format!("Scale {drawing}:{board}"),
            };
            let mut identity = format!("Project: {}    Print set: {}", one_line(project.as_str()), content.name);
            if let Some(revision) = &block.revision {
                identity.push_str(&format!("    Revision: {}", revision.resolve(self.project(), number)?));
            }
            let names: Vec<_> = resolved.iter().map(|(layer, _)| one_line(layer.name.as_str())).collect();
            let mut lines = vec![
                (TITLE_SIZE, title.clone()),
                (FIELD_SIZE, identity),
                (FIELD_SIZE, format!("Page {number} of {total}    {side}    {scale_text}")),
                (FIELD_SIZE, format!("Layers: {}", names.join(", "))),
            ];
            if let Some(notes) = &block.notes {
                lines.push((FIELD_SIZE, format!("Notes: {}", notes.resolve(self.project(), number)?)));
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
