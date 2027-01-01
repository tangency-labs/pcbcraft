//! Assembly drawings: one vector PDF page per board side with placed parts, top first, drawn from
//! one board snapshot with the schematic PDF writer. A page carries the closed Board Outline, each
//! part's mounting-side footprint fabrication outlines (a part without one shows its courtyard, or
//! else the bounding box of its pads and holes), each part's reference designator at its
//! footprint's assembly label position as searchable text, and the paths of one chosen User layer.
//! The bottom page is the view from below, mirrored left to right, and its title says so. Ink,
//! line weights and paper are fixed, so the editor theme, selection and view never change the
//! document.

use crate::{
    Command, CommandError, Param, ParamKind, Session,
    board::{
        assembly::variants::Variant,
        fabrication::file_part,
        origin::{BottomSide, OriginRecord, Resolved},
        placed_point,
        plot::{MARGIN, OUTLINE_WIDTH, PAPER, PageFrame, TITLE, TITLE_BAND, TITLE_LINE},
        setup::{LayerPurpose, Side},
        view::{BoardView, FootprintView},
    },
    library_graphics::Fill,
    schematic::{PartInstance, Point, TextAlign},
    schematic_pdf::{
        PdfError,
        pdf::{Bookmark, Document, Page},
    },
};
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Generate a board's assembly drawing as one PDF, without editing it.
pub const EXPORT_ASSEMBLY_DRAWING: &str = "pcb.export_assembly_drawing";

pub(crate) const COMMAND: Command = Command {
    id: EXPORT_ASSEMBLY_DRAWING,
    title: "Generate Assembly Drawing",
    summary: "Draw a board's assembly drawing as one vector PDF without editing the project. It has one page per side with placed parts, top first: the closed Board Outline, each part's mounting-side fabrication outlines (or its courtyard, then the bounds of its effective pads, holes and slots, with unset labels centred on the selected outline), each part's reference designator at its footprint's assembly label position as searchable text (at the origin, along the part's rotation, for a placement without a pinned definition), and the paths of an optional User layer as notes. Parts that are not fitted in Base, or in the given variant, are crossed out; a variant is named on every page. The bottom page is the view from below, mirrored left to right, and its title says so. Refused without a closed Board Outline or without placed parts, when placed parts have duplicate references, for a variant with entries that no longer fit the project, and while a placed part awaits removal by Update PCB. Returns the suggested file name, its base64 contents and the sides drawn; the caller writes the file. The report records the datum printed on the PDF.",
    params: &[
        crate::BOARD,
        Param {
            name: "notes_layer",
            required: false,
            summary: "User layer UUID from inspection whose drawings are printed on every page as assembly notes",
            kind: ParamKind::DrawingId,
        },
        Param {
            name: "origin",
            required: false,
            summary: "Coordinate origin the drawing prints and records: placement_origin (default; the board's placement origin, which is board zero when none is saved, as for the placement file) or board_origin (board zero)",
            kind: ParamKind::AssemblyDrawingOrigin,
        },
        crate::VARIANT,
    ],
};

const PART_WIDTH: f64 = 0.5;
const NOTE_WIDTH: f64 = 0.5;
/// Line width of the cross over a part that is not fitted.
const CROSS_WIDTH: f64 = 1.2;
/// Grey of that cross, so that the reference printed over it can still be read.
pub(in crate::board) const CROSS_INK: [u8; 3] = [150; 3];
/// Reference designators never print smaller than this, so a large board stays readable.
const MIN_TEXT: f64 = 4.;
/// Half the arm length of the printed origin datum cross, in points.
const DATUM: f64 = 6.;
const DATUM_WIDTH: f64 = 0.75;
/// Length, arrowhead depth and arrowhead half-width of an off-page datum direction arrow, in points.
const DATUM_ARROW: f64 = 8.;
const DATUM_HEAD: f64 = 3.5;
const DATUM_WING: f64 = 2.5;
/// Text height of the origin legend in the title band.
const LEGEND: f64 = 8.;
/// Text height of an off-page datum coordinate callout in the page margin.
const OFF_PAGE_TEXT: f64 = 7.;

/// One generated assembly drawing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssemblyDrawing {
    /// Suggested file name: `<project>-Assembly_Drawing.pdf`, with the variant's name at the end.
    pub name: String,
    /// The sides drawn, one page each, in page order.
    pub sides: Vec<Side>,
    /// The coordinate origin the drawing prints (datum cross or off-page marker, and legend) and records.
    pub origin: OriginRecord,
    /// The PDF document.
    pub bytes: Vec<u8>,
}

/// One placement as the drawing prints it, in board coordinates.
struct Part {
    side: Side,
    /// Body outlines and whether each is closed: the mounting-side fabrication outlines (including
    /// non-body text on the part's Fabrication layer), plus the courtyard or the bounding box when
    /// the footprint's mounting-side body comes from one.
    outlines: Vec<(Vec<Point>, bool)>,
    label: Option<Label>,
    /// Whether the drawn build has this part on the board.
    fitted: bool,
}

/// A reference designator at its assembly label, with a point one millimetre along its baseline.
struct Label {
    text: String,
    at: Point,
    toward: Point,
    height_nm: i64,
}

impl Label {
    /// Printed text height in points at `scale`, never below [`MIN_TEXT`].
    fn height(&self, scale: f64) -> f64 {
        (self.height_nm as f64 * scale).max(MIN_TEXT)
    }

    /// Board corners of a box around the printed text at `scale`: half its width each way along
    /// the baseline and its full height on both sides of it, so it holds the text on either page.
    fn corners(&self, scale: f64, measure: &mut Page) -> Result<[Point; 4], PdfError> {
        let height = self.height(scale);
        let [half, rise] = [measure.text_width(height, &self.text)? / 2. / scale, height / scale];
        // `toward` is one millimetre from `at` along the baseline.
        let [dx, dy] = [(self.toward.x_nm - self.at.x_nm) as f64 / 1e6, (self.toward.y_nm - self.at.y_nm) as f64 / 1e6];
        let corner = |a: f64, b: f64| Point {
            x_nm: (self.at.x_nm as f64 + a * dx - b * dy).round() as i64,
            y_nm: (self.at.y_nm as f64 + a * dy + b * dx).round() as i64,
        };
        Ok([corner(-half, -rise), corner(half, -rise), corner(half, rise), corner(-half, rise)])
    }
}

impl Part {
    /// Resolve the side, the body outlines and, for a part with a reference, the reference at the
    /// pinned definition's assembly label position and rotation.
    ///
    /// The mounting-side fabrication outlines (definition graphics and layer artwork on the part's
    /// own Fabrication layer, `fabrication` by side, including non-body text) always print. When
    /// the definition's mounting-side body comes from its courtyard instead, the courtyard graphics
    /// print too; when it comes from the placement's effective pads and the definition's holes and
    /// slots, their local bounding box prints as one closed rectangle that turns and mirrors with
    /// the part. An unset assembly label is centred on that same mounting-side body, while an
    /// authored label position stays where placed.
    ///
    /// A legacy placement without a pinned definition has no body outline and prints its
    /// reference at its origin along the part's rotation, at the default size, as a pinned label
    /// at rotation 0 would.
    ///
    /// `left_out` names the components the drawn build does not fit.
    fn new(view: BoardView<'_>, footprint: &FootprintView<'_>, fabrication: [Option<Uuid>; 2], left_out: &BTreeSet<String>) -> Self {
        let side = if footprint.bottom { Side::Back } else { Side::Front };
        let layer = fabrication[usize::from(footprint.bottom)];
        let extra = footprint.user_graphics.iter().filter(|path| layer == Some(path.layer)).map(|path| (path.points.clone(), path.closed));
        let (outlines, label) = shared_assembly_part(view, footprint, layer.is_some(), extra);
        let fitted = !left_out.contains(&footprint.component);
        Self { side, outlines, label, fitted }
    }

    /// The two lines that cross out a part the build does not fit: the diagonals of the box around
    /// its outlines, or around its reference position when it has none. A box without width or
    /// height, such as one around a single line or a point, grows by a millimetre each way on that
    /// axis, so the two lines never coincide.
    fn cross(&self) -> Option<[[Point; 2]; 2]> {
        if self.fitted {
            return None;
        }
        cross_lines(self.outlines.iter().flat_map(|(points, _)| points).copied(), self.label.as_ref().map(|label| label.at))
    }
}

/// The two diagonals crossing out an unfitted part around its shown points, or its label anchor.
fn cross_lines(points: impl Iterator<Item = Point>, fallback: Option<Point>) -> Option<[[Point; 2]; 2]> {
    let mut bounds = points.fold(None, |bounds: Option<(Point, Point)>, p| {
        let (min, max) = bounds.unwrap_or((p, p));
        let low = Point { x_nm: min.x_nm.min(p.x_nm), y_nm: min.y_nm.min(p.y_nm) };
        Some((low, Point { x_nm: max.x_nm.max(p.x_nm), y_nm: max.y_nm.max(p.y_nm) }))
    });
    if bounds.is_none() {
        bounds = fallback.map(|p| (p, p));
    }
    let (min, max) = bounds?;
    let grow = |low: i64, high: i64| if low == high { 1_000_000 } else { 0 };
    let [x_margin, y_margin] = [grow(min.x_nm, max.x_nm), grow(min.y_nm, max.y_nm)];
    let [left, top, right, bottom] = [min.x_nm - x_margin, min.y_nm - y_margin, max.x_nm + x_margin, max.y_nm + y_margin];
    let corner = |x_nm, y_nm| Point { x_nm, y_nm };
    Some([[corner(left, top), corner(right, bottom)], [corner(left, bottom), corner(right, top)]])
}

/// Resolve shared assembly outlines (plus any `extra_fabrication` paths before body fallbacks) and
/// the assembly label for one footprint given whether its mounting-side Fabrication layer artwork is included.
fn shared_assembly_part(
    view: BoardView<'_>,
    footprint: &FootprintView<'_>,
    has_fabrication_layer: bool,
    extra_fabrication: impl IntoIterator<Item = (Vec<Point>, bool)>,
) -> (Vec<(Vec<Point>, bool)>, Option<Label>) {
    use super::super::definition::{AssemblyLabel, BodySource, FootprintDefinition, GraphicPurpose, ResolvedAssemblyLabel};
    let placement = view.placement(&footprint.id);
    let definition = placement.and_then(|placed| view.project().board.definition_for(placed));
    let place = |local| placed_point(footprint.position, footprint.rotation, footprint.bottom, local);
    let drawn = |purpose: GraphicPurpose| {
        footprint
            .graphics
            .iter()
            .filter(move |graphic| graphic.purpose == purpose && !graphic.reference)
            .map(|graphic| (graphic.points.clone(), graphic.closed))
    };
    let mut outlines: Vec<_> = drawn(GraphicPurpose::Fabrication).chain(extra_fabrication).collect();
    let body = placement.zip(definition).and_then(|(placed, definition)| {
        let pads = definition.pads.iter().map(|pad| placed.pad_overrides.get(&pad.number).unwrap_or(pad));
        definition.body_with_fabrication_layer(has_fabrication_layer, pads)
    });
    match body {
        Some((BodySource::Courtyard, _)) => outlines.extend(drawn(GraphicPurpose::Courtyard)),
        Some((BodySource::Bounds, [min, max])) => {
            let corners = [(min.x_nm, min.y_nm), (max.x_nm, min.y_nm), (max.x_nm, max.y_nm), (min.x_nm, max.y_nm)];
            outlines.push((corners.map(|(x_nm, y_nm)| place(Point { x_nm, y_nm })).to_vec(), true));
        }
        Some((BodySource::Fabrication, _)) | None => {}
    }
    let legacy = ResolvedAssemblyLabel { position: Point { x_nm: 0, y_nm: 0 }, rotation: 0, size: AssemblyLabel::DEFAULT_SIZE };
    let label = (!footprint.reference.is_empty()).then(|| {
        let mut label = definition.map_or(legacy, |definition| definition.assembly_label());
        if definition.is_some_and(|definition| definition.assembly_label.and_then(|label| label.position).is_none()) {
            label.position = FootprintDefinition::body_centre_from(body);
        }
        let rotation = if view.silkscreen().text_readability.flips_footprint_text(footprint.rotation, footprint.bottom, label.rotation) {
            (label.rotation + 180) % 360
        } else {
            label.rotation
        };
        let (sin, cos) = f64::from(rotation).to_radians().sin_cos();
        let along =
            Point { x_nm: label.position.x_nm + (1_000_000. * cos).round() as i64, y_nm: label.position.y_nm - (1_000_000. * sin).round() as i64 };
        Label { text: footprint.reference.to_string(), at: place(label.position), toward: place(along), height_nm: label.size.height_nm }
    });
    (outlines, label)
}

/// Check the same nonempty labels as the drawing. A live duplicate is ambiguous even if
/// only one claimant is placed. A retired claimant survives only on the board, so also
/// count schematic placements by their resolved label, including accepted history.
/// Board-only text is not a schematic designator and cannot be repaired in Annotate.
fn check_labels(project: &crate::Project) -> Result<(), CommandError> {
    let live = super::duplicated_references(project);
    let mut labels = BTreeMap::new();
    for footprint in project.board.footprints() {
        if footprint.schematic_owner().is_none() {
            continue;
        }
        if let Some(reference) = footprint.reference_on(project).filter(|text| !text.is_empty()) {
            let (count, pending) = labels.entry(reference).or_insert((0usize, false));
            *count += 1;
            *pending |= footprint.pending_removal(project);
        }
    }
    let mut ambiguous = Vec::new();
    let mut update = false;
    let mut repair = false;
    for (reference, (count, pending)) in labels {
        let duplicate = live.contains(reference);
        if duplicate || count > 1 {
            ambiguous.push(reference);
            update |= count > 1 && pending;
            repair |= duplicate;
        }
    }
    if ambiguous.is_empty() {
        return Ok(());
    }
    let references = super::natural_list(ambiguous);
    let mut message = format!("Duplicate references in the selected output: {references}.");
    if update {
        message.push_str(" Apply Update PCB to remove pending footprints.");
    }
    if repair {
        message.push_str(" Repair duplicate references in Annotate (Reset duplicates only) before exporting.");
    }
    Err(CommandError::Unavailable(message))
}

/// Shared assembly artwork: keep reference glyphs readable in either view.
fn draw_parts(parts: &[Part], side: Side, page: &mut Page, scale: f64, cross_ink: [u8; 3], map: impl Fn(Point) -> [f64; 2]) -> Result<(), PdfError> {
    for part in parts.iter().filter(|part| part.side == side) {
        for (points, closed) in &part.outlines {
            page.path(points.iter().copied().map(&map), PART_WIDTH, *closed, Fill::None);
        }
        if let Some(lines) = part.cross() {
            page.set_ink(cross_ink);
            for line in lines {
                page.path(line.map(&map), CROSS_WIDTH, false, Fill::None);
            }
            page.set_ink([0; 3]);
        }
        if let Some(label) = &part.label {
            let [at, toward] = [label.at, label.toward].map(&map);
            let angle = (toward[1] - at[1]).atan2(toward[0] - at[0]);
            let height = label.height(scale);
            page.text(at, height, angle, TextAlign::Middle, &label.text)?;
        }
    }
    Ok(())
}

/// One placement prepared for print-set Fabrication layers: shared assembly outlines and labels
/// stay separate from layer-keyed Fabrication `user_graphics`.
struct PrintPart {
    side: Side,
    shared_with_layer: (Vec<(Vec<Point>, bool)>, Option<Label>),
    shared_without_layer: (Vec<(Vec<Point>, bool)>, Option<Label>),
    layer_artwork: Vec<(Uuid, Vec<Point>, bool)>,
    fitted: bool,
}

struct SelectedPrintPart<'a> {
    outlines: &'a [(Vec<Point>, bool)],
    label: Option<&'a Label>,
    cross: Option<[[Point; 2]; 2]>,
}

impl PrintPart {
    /// Use the body and label computed with mounting-side Fabrication artwork only if the
    /// default layer is selected. For an unfitted part, span the shared outlines and selected
    /// layer paths with a cross, falling back to the label position when there are no points.
    fn selected(&self, selected_layers: &[Uuid], default_layer: Option<Uuid>) -> SelectedPrintPart<'_> {
        let has_default = default_layer.is_some_and(|id| selected_layers.contains(&id));
        let (outlines, label) = if has_default { &self.shared_with_layer } else { &self.shared_without_layer };
        let cross = (!self.fitted)
            .then(|| {
                let points = outlines
                    .iter()
                    .flat_map(|(pts, _)| pts)
                    .chain(self.layer_artwork.iter().filter(|(id, _, _)| selected_layers.contains(id)).flat_map(|(_, pts, _)| pts))
                    .copied();
                cross_lines(points, label.as_ref().map(|label| label.at))
            })
            .flatten();
        SelectedPrintPart { outlines, label: label.as_ref(), cross }
    }
}

/// Parameters for painting one Fabrication layer slot of a print-set page.
pub(in crate::board) struct PrintLayer<'a> {
    pub(in crate::board) side: Side,
    pub(in crate::board) layer: Uuid,
    pub(in crate::board) selected: &'a [Uuid],
    pub(in crate::board) include_shared: bool,
    pub(in crate::board) scale: f64,
    pub(in crate::board) cross_ink: [u8; 3],
}

/// One polyline in board coordinates and whether its contour closes.
type Polyline = (Vec<Point>, bool);

/// Measure and paint the same snapshot of the default build on print-set pages.
pub(in crate::board) struct PrintParts {
    default_fabrication: [Option<Uuid>; 2],
    parts: Vec<PrintPart>,
    /// Opposite-face footprint Fabrication artwork indexed by resolved physical layer UUID.
    opposite_artwork: BTreeMap<Uuid, Vec<Polyline>>,
}

impl PrintParts {
    /// Pair board positions in nanometres with stroke radii in paper points. Allow half
    /// the 0.5 pt width for outlines and selected layer paths (including opposite-face artwork),
    /// half the 1.2 pt width for crosses, and no extra radius around the scaled label corners.
    pub(in crate::board) fn measure(
        &self,
        side: Side,
        selected_layers: &[Uuid],
        scale: f64,
        page: &mut Page,
        mut include: impl FnMut(Point, f64),
    ) -> Result<(), PdfError> {
        let default_layer = self.default_fabrication[usize::from(side == Side::Back)];
        for part in self.parts.iter().filter(|part| part.side == side) {
            let selected = part.selected(selected_layers, default_layer);
            for (points, _) in selected.outlines {
                for &point in points {
                    include(point, PART_WIDTH / 2.);
                }
            }
            for (_, points, _) in part.layer_artwork.iter().filter(|(id, _, _)| selected_layers.contains(id)) {
                for &point in points {
                    include(point, PART_WIDTH / 2.);
                }
            }
            if let Some(lines) = selected.cross {
                for point in lines.into_iter().flatten() {
                    include(point, CROSS_WIDTH / 2.);
                }
            }
            if let Some(label) = selected.label {
                for point in label.corners(scale, page)? {
                    include(point, 0.);
                }
            }
        }
        for id in selected_layers {
            if let Some(paths) = self.opposite_artwork.get(id) {
                for (points, _) in paths {
                    for &point in points {
                        include(point, PART_WIDTH / 2.);
                    }
                }
            }
        }
        Ok(())
    }

    /// Draw paths keyed to this layer from either face. Only `include_shared`, set for the
    /// first Fabrication layer on this side of the page, adds shared outlines, crosses and labels.
    pub(in crate::board) fn draw(&self, target: PrintLayer<'_>, page: &mut Page, map: impl Fn(Point) -> [f64; 2]) -> Result<(), PdfError> {
        let default_layer = self.default_fabrication[usize::from(target.side == Side::Back)];
        for part in self.parts.iter().filter(|part| part.side == target.side) {
            let selected = part.selected(target.selected, default_layer);
            if target.include_shared {
                for (points, closed) in selected.outlines {
                    page.path(points.iter().copied().map(&map), PART_WIDTH, *closed, Fill::None);
                }
            }
            for (_, points, closed) in part.layer_artwork.iter().filter(|(id, _, _)| *id == target.layer) {
                page.path(points.iter().copied().map(&map), PART_WIDTH, *closed, Fill::None);
            }
            if target.include_shared {
                if let Some(lines) = selected.cross {
                    page.set_ink(target.cross_ink);
                    for line in lines {
                        page.path(line.map(&map), CROSS_WIDTH, false, Fill::None);
                    }
                    page.set_ink([0; 3]);
                }
                if let Some(label) = selected.label {
                    let [at, toward] = [label.at, label.toward].map(&map);
                    let angle = (toward[1] - at[1]).atan2(toward[0] - at[0]);
                    let height = label.height(target.scale);
                    page.text(at, height, angle, TextAlign::Middle, &label.text)?;
                }
            }
        }
        if let Some(paths) = self.opposite_artwork.get(&target.layer) {
            for (points, closed) in paths {
                page.path(points.iter().copied().map(&map), PART_WIDTH, *closed, Fill::None);
            }
        }
        Ok(())
    }
}

impl BoardView<'_> {
    /// Refuse ambiguous schematic references on placements, then any footprint still awaiting
    /// removal by Update PCB because its part was removed or excluded from the board.
    fn check_assembly_labels(self) -> Result<(), CommandError> {
        check_labels(self.project())?;
        let removed: Vec<_> =
            self.footprints().filter(|footprint| footprint.pending_removal).map(|footprint| footprint.reference.into_owned()).collect();
        if !removed.is_empty() {
            return Err(CommandError::Unavailable(format!(
                "The board does not match the schematic: {} removed from the schematic or kept off the board. Apply Update PCB, then generate the assembly drawing again.",
                removed.join(", ")
            )));
        }
        Ok(())
    }

    /// Prepare the base build for measuring and drawing. Ambiguous schematic labels and pending
    /// removals prevent printing; do-not-populate parts are marked as unfitted, not removed.
    pub(in crate::board) fn print_parts(self) -> Result<PrintParts, CommandError> {
        self.check_assembly_labels()?;
        let layers = self.layers();
        let default_fabrication = [Side::Front, Side::Back]
            .map(|side| layers.iter().find(|layer| layer.purpose == LayerPurpose::Fabrication && layer.side == Some(side)).map(|layer| layer.id));
        let fab_layers: [BTreeSet<Uuid>; 2] = [Side::Front, Side::Back].map(|side| {
            layers.iter().filter(|layer| layer.purpose == LayerPurpose::Fabrication && layer.side == Some(side)).map(|layer| layer.id).collect()
        });
        let left_out: BTreeSet<_> =
            self.project().components().filter(|part| part.metadata.attributes.do_not_populate).map(PartInstance::id).collect();
        let mut opposite_artwork: BTreeMap<Uuid, Vec<Polyline>> = BTreeMap::new();
        let parts = self
            .footprints()
            .map(|footprint| {
                let side = if footprint.bottom { Side::Back } else { Side::Front };
                let mounting = &fab_layers[usize::from(footprint.bottom)];
                let opposite = &fab_layers[usize::from(!footprint.bottom)];
                let mut layer_artwork = Vec::new();
                for path in &footprint.user_graphics {
                    if mounting.contains(&path.layer) {
                        layer_artwork.push((path.layer, path.points.clone(), path.closed));
                    } else if opposite.contains(&path.layer) {
                        opposite_artwork.entry(path.layer).or_default().push((path.points.clone(), path.closed));
                    }
                }
                PrintPart {
                    side,
                    shared_with_layer: shared_assembly_part(self, &footprint, true, []),
                    shared_without_layer: shared_assembly_part(self, &footprint, false, []),
                    layer_artwork,
                    fitted: !left_out.contains(&footprint.component),
                }
            })
            .collect();
        Ok(PrintParts { default_fabrication, parts, opposite_artwork })
    }

    /// Every placement as the assembly drawing prints it, in placement order.
    fn assembly_parts(self, variant: Option<&Variant>) -> Vec<Part> {
        let layers = self.layers();
        let fabrication = [Side::Front, Side::Back]
            .map(|side| layers.iter().find(|layer| layer.purpose == LayerPurpose::Fabrication && layer.side == Some(side)).map(|layer| layer.id));
        let fitted = |part: &PartInstance| variant.map_or(!part.metadata.attributes.do_not_populate, |variant| variant.fitted(part));
        let left_out: BTreeSet<_> = self.project().components().filter(|part| !fitted(part)).map(PartInstance::id).collect();
        self.footprints().map(|footprint| Part::new(self, &footprint, fabrication, &left_out)).collect()
    }

    /// Draw this board's assembly drawing as one PDF, as [`EXPORT_ASSEMBLY_DRAWING`] describes.
    /// `notes_layer` must be a User layer of this board; its drawings print on every page.
    /// `variant` is the build to draw, `None` for Base; parts it does not fit are crossed out.
    /// Refuses a variant that is not one of this project's usable variants, a board without a
    /// closed Board Outline or without placed parts, ambiguous schematic labels, and a placement whose part was removed from
    /// the schematic or kept off the board until Update PCB removes it, since the drawing could
    /// call it neither fitted nor left out. Returns nothing else on refusal.
    pub fn assembly_drawing(self, notes_layer: Option<Uuid>, variant: Option<&Variant>) -> Result<AssemblyDrawing, CommandError> {
        let origin = self.placement_origin().and_then(Resolved::record).map_err(CommandError::Unavailable)?;
        self.assembly_drawing_with_origin(notes_layer, variant, origin)
    }

    /// Draw this board's assembly drawing as one PDF made from `origin`: the page fits the board,
    /// notes, parts and labels first, then prints a datum cross at `origin.at` when it falls inside
    /// the drawing area or an off-page direction arrow and coordinate callout on the drawing boundary
    /// when it lies outside, plus a legend naming its kind and board coordinates. Only the kind and
    /// point are inputs; the renderer supplies the PDF's metric, Y-up and bottom-view conventions.
    pub fn assembly_drawing_with_origin(
        self,
        notes_layer: Option<Uuid>,
        variant: Option<&Variant>,
        origin: OriginRecord,
    ) -> Result<AssemblyDrawing, CommandError> {
        origin.validate().map_err(CommandError::InvalidParams)?;
        let origin = OriginRecord::new(origin.kind, origin.at).with_bottom(BottomSide::ViewedFromBottom);
        if let Some(variant) = variant
            && self.project().usable_variant(variant.id)? != variant
        {
            return Err(CommandError::InvalidParams(format!("Variant {} is not this project's variant as it is now.", variant.id)));
        }
        let notes: Vec<_> = match notes_layer {
            Some(id) if self.layers().iter().any(|layer| layer.id == id && layer.purpose == LayerPurpose::User) => {
                self.drawings().into_iter().filter(|drawing| drawing.layer == id).map(|drawing| (drawing.points, drawing.closed)).collect()
            }
            Some(id) => return Err(CommandError::InvalidParams(format!("Layer {id} is not a User layer of this board."))),
            None => Vec::new(),
        };
        let outline: Vec<_> = self.profile_drawings().map_err(CommandError::Unavailable)?.into_iter().filter(|drawing| drawing.closed).collect();
        if outline.is_empty() {
            return Err(CommandError::Unavailable("Draw a closed Board Outline before generating an assembly drawing.".into()));
        }
        let parts = self.assembly_parts(variant);
        if parts.is_empty() {
            return Err(CommandError::Unavailable("Place a part on the board before generating an assembly drawing.".into()));
        }
        self.check_assembly_labels()?;
        let pdf = |error: PdfError| CommandError::Unavailable(error.to_string());
        let mut fixed: Vec<Point> = outline
            .iter()
            .map(|drawing| &drawing.points)
            .chain(notes.iter().map(|(points, _)| points))
            .chain(parts.iter().flat_map(|part| part.outlines.iter().map(|(points, _)| points)))
            .flatten()
            .copied()
            .collect();
        // A cross can reach past its part's outlines, so the page fits it too.
        fixed.extend(parts.iter().filter_map(Part::cross).flat_map(|lines| lines.into_iter().flatten()));
        let mut frame = PageFrame::new(&fixed);
        // Text keeps a minimum size in points, so its board extent depends on the scale; each
        // refit changes the scale less, and the margin absorbs what remains after three.
        let mut measure = Page::new(PAPER);
        for _ in 0..3 {
            let boxes = parts
                .iter()
                .filter_map(|part| part.label.as_ref())
                .map(|label| label.corners(frame.scale, &mut measure))
                .collect::<Result<Vec<_>, _>>()
                .map_err(pdf)?;
            frame = PageFrame::new(fixed.iter().chain(boxes.iter().flatten()));
        }
        let name = &self.project().name;
        let heading_name = name.replace(['\r', '\n'], " ");
        let legend = format!("Origin: {}", origin.describe());
        let build = variant.map(|variant| format!("Variant: {}.", variant.name));
        let mut document = Document::new();
        let mut sides = Vec::new();
        let mut titles = Vec::new();
        for (side, title) in [(Side::Front, "Top side"), (Side::Back, "Bottom side, viewed from below (mirrored)")] {
            if !parts.iter().any(|part| part.side == side) {
                continue;
            }
            let mirrored = side == Side::Back;
            let mut page = Page::new(PAPER);
            let title_y = PAPER[1] - MARGIN;
            let page_title = format!("Assembly drawing, {title}");
            page.text([MARGIN, title_y], TITLE, 0., TextAlign::Start, &page_title).map_err(pdf)?;
            let crossed = parts.iter().any(|part| part.side == side && !part.fitted).then(|| "Crossed-out parts are not fitted.".to_owned());
            let heading = std::iter::once(heading_name.clone()).chain(build.clone()).chain(crossed).collect::<Vec<_>>().join("   ");
            let name_width = page.text_width(TITLE, &heading).map_err(pdf)?;
            let available_width = PAPER[0] - 2. * MARGIN;
            let name_size = if name_width > available_width { TITLE * available_width / name_width } else { TITLE };
            page.text([MARGIN, title_y - TITLE_LINE], name_size, 0., TextAlign::Start, &heading).map_err(pdf)?;
            // The origin legend ends at the right margin of the title line, shrunk to keep a gap
            // after the title.
            let room = (available_width - page.text_width(TITLE, &page_title).map_err(pdf)? - 2. * TITLE).max(1.);
            let legend_width = page.text_width(LEGEND, &legend).map_err(pdf)?;
            let legend_size = if legend_width > room { LEGEND * room / legend_width } else { LEGEND };
            page.text([PAPER[0] - MARGIN, title_y], legend_size, 0., TextAlign::End, &legend).map_err(pdf)?;
            for drawing in &outline {
                page.path(drawing.points.iter().map(|&point| frame.map(point, mirrored)), OUTLINE_WIDTH, true, Fill::None);
            }
            for (points, closed) in &notes {
                page.path(points.iter().map(|&point| frame.map(point, mirrored)), NOTE_WIDTH, *closed, Fill::None);
            }
            draw_parts(&parts, side, &mut page, frame.scale, CROSS_INK, |point| frame.map(point, mirrored)).map_err(pdf)?;
            draw_datum(&mut page, &frame, origin, mirrored).map_err(pdf)?;
            document.add_page(page);
            sides.push(side);
            titles.push(title);
        }
        let bookmarks: Vec<_> = titles.iter().map(|title| Bookmark { title, parent: None }).collect();
        let bytes = document.finish(&bookmarks).map_err(pdf)?;
        let build = variant.map_or_else(String::new, |variant| format!("-{}", file_part(&variant.name)));
        Ok(AssemblyDrawing { name: format!("{}-Assembly_Drawing{build}.pdf", file_part(name)), sides, origin, bytes })
    }
}

/// Draw the origin datum: a cross at its mapped point when it falls inside the drawing area, or
/// an outward direction arrow on the drawing boundary with the origin's exact coordinates when
/// it lies off-page so a remote datum never shrinks the board.
fn draw_datum(page: &mut Page, frame: &PageFrame, origin: OriginRecord, mirrored: bool) -> Result<(), PdfError> {
    let [left, right] = [MARGIN, PAPER[0] - MARGIN];
    let [bottom, top] = [MARGIN, PAPER[1] - MARGIN - TITLE_BAND];
    let datum = frame.map(origin.at, mirrored);
    let eps = 1e-6;
    if (left - eps..=right + eps).contains(&datum[0]) && (bottom - eps..=top + eps).contains(&datum[1]) {
        // The datum cross as one stroke through its centre: left to right, back to the
        // centre, then up and down.
        let [x, y] = datum;
        let cross = [[x - DATUM, y], [x + DATUM, y], [x, y], [x, y + DATUM], [x, y - DATUM]];
        page.path(cross, DATUM_WIDTH, false, Fill::None);
        return Ok(());
    }
    let center = [(left + right) / 2., (bottom + top) / 2.];
    let [dx, dy] = [datum[0] - center[0], datum[1] - center[1]];
    let [half_w, half_h] = [(right - left) / 2., (top - bottom) / 2.];
    let tx = if dx.abs() > 1e-9 { half_w / dx.abs() } else { f64::INFINITY };
    let ty = if dy.abs() > 1e-9 { half_h / dy.abs() } else { f64::INFINITY };
    let t = tx.min(ty);
    let edge = [center[0] + dx * t, center[1] + dy * t];
    let len = dx.hypot(dy);
    let [ux, uy] = [dx / len, dy / len];
    let [px, py] = [-uy, ux];
    let tip = [edge[0] + ux * DATUM_ARROW, edge[1] + uy * DATUM_ARROW];
    let base = [tip[0] - ux * DATUM_HEAD, tip[1] - uy * DATUM_HEAD];
    let arrow = [edge, tip, [base[0] + px * DATUM_WING, base[1] + py * DATUM_WING], tip, [base[0] - px * DATUM_WING, base[1] - py * DATUM_WING]];
    page.path(arrow, DATUM_WIDTH, false, Fill::None);

    let callout = format!("Origin off-page: {}", origin.describe());
    let mut size = OFF_PAGE_TEXT;
    let width = page.text_width(size, &callout)?;
    if ty <= tx {
        let span = right - left;
        if dy < 0. {
            if width > span {
                size *= span / width;
            }
            let half = (page.text_width(size, &callout)? / 2.).min(span / 2.);
            let x = edge[0].clamp(left + half, right - half);
            page.text([x, 14.], size, 0., TextAlign::Middle, &callout)?;
        } else {
            let (at_x, align, room) = if edge[0] <= center[0] {
                let start = edge[0].max(tip[0]) + 6.;
                (start, TextAlign::Start, (right - start).max(1.))
            } else {
                let end = edge[0].min(tip[0]) - 6.;
                (end, TextAlign::End, (end - left).max(1.))
            };
            if width > room {
                size *= room / width;
            }
            page.text([at_x, top + 4.5], size, 0., align, &callout)?;
        }
    } else {
        let span = top - bottom;
        if width > span {
            size *= span / width;
        }
        let half = (page.text_width(size, &callout)? / 2.).min(span / 2.);
        let y = edge[1].clamp(bottom + half, top - half);
        let x = if dx < 0. { 14. } else { PAPER[0] - 14. };
        page.text([x, y], size, std::f64::consts::FRAC_PI_2, TextAlign::Middle, &callout)?;
    }
    Ok(())
}

impl Session {
    /// Answer [`EXPORT_ASSEMBLY_DRAWING`] for the addressed board with the PDF as base64, the
    /// sides drawn and the coordinate origin the PDF prints. Edits nothing.
    pub(crate) fn assembly_drawing_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let notes = params
            .get("notes_layer")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let origin = match params.get("origin").and_then(Value::as_str) {
            Some("board_origin") => OriginRecord::board_origin(),
            None | Some("placement_origin") => view.placement_origin().and_then(Resolved::record).map_err(CommandError::Unavailable)?,
            Some(_) => return Err(CommandError::InvalidParams("`origin` must be board_origin or placement_origin.".into())),
        };
        let drawing = view.assembly_drawing_with_origin(notes, project.selected_variant(params)?, origin)?;
        let contents = base64::engine::general_purpose::STANDARD.encode(&drawing.bytes);
        Ok(json!({
            "revision": self.revision,
            "file": {"name": drawing.name, "encoding": "base64", "contents": contents},
            "sides": drawing.sides,
            "origin": drawing.origin,
        }))
    }
}

#[cfg(test)]
mod tests;
