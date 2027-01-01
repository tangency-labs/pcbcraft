//! Read-only vector export of an addressed sheet or a project hierarchy.

pub(crate) mod command;
mod navigation;
mod occurrences;
pub(crate) mod pdf;
#[cfg(test)]
pub(crate) mod tests;

use std::{borrow::Cow, collections::BTreeMap};

use crate::{
    Project, SheetTarget,
    board::assembly::variants::Variant,
    hierarchy::PinEdge,
    library_graphics::{Fill, Geometry, Graphic},
    net_labels::Style,
    schematic::{GRID_NM, PinOrientation, Point, Shape, SymbolPlacement, TextAlign, WireEndpoint, fields::Layout, place},
    sheets::{page::Page, template::Align},
};

pub use command::{EXPORT_PDF, SchematicPdf};

const PT_PER_NM: f64 = 72. / 25_400_000.;
const STROKE_NM: i64 = 180_000;
const LABEL_NM: i64 = GRID_NM;
/// Line width of the cross over a part that is not fitted.
const CROSS_NM: i64 = 3 * STROKE_NM;
/// The tag printed after the reference of a part that is not fitted, so the state survives
/// grayscale printing and reads without the cross.
pub(crate) const DNP_TAG: &str = "DNP";
/// Height of that tag beside the body when the reference is hidden.
const DNP_TAG_NM: i64 = LABEL_NM * 4 / 5;
/// Distance of the variant's note from the sheet border, clear of the frame's zone marks.
const NOTE_INSET_NM: i64 = 8_000_000;
/// Page references read smaller than the label they follow.
const REFERENCE_NM: i64 = LABEL_NM * 3 / 4;
/// Vertical clearance between a turned body's centre line and its automatic Reference or Value.
const FIELD_GAP_NM: i64 = GRID_NM / 10;
const WIRE_INK: [u8; 3] = [17, 87, 54];
const SYMBOL_INK: [u8; 3] = [26, 57, 123];
const LABEL_INK: [u8; 3] = [114, 37, 91];

/// Print colours chosen for paper, never taken from the editor theme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrintStyle {
    /// Black ink on white paper.
    #[default]
    Monochrome,
    /// Black frames and a fixed dark colour for wires, symbols and named interfaces.
    Color,
}

/// What one export prints: the build and its colours.
#[derive(Clone, Copy, Debug, Default)]
pub struct Print<'a> {
    pub style: PrintStyle,
    /// The assembly variant whose values are printed and whose missing parts are crossed out;
    /// `None` is Base.
    pub variant: Option<&'a Variant>,
}

impl From<PrintStyle> for Print<'_> {
    /// Base in this style.
    fn from(style: PrintStyle) -> Self {
        Self { style, variant: None }
    }
}

/// A complete schematic PDF could not be produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfError {
    UnknownSheet,
    InvalidHierarchy,
    MissingPaper,
    FontUnavailable,
    DocumentTooLarge,
    /// The variant is not one of the project's usable variants, or holds a substitute that no
    /// longer suits its part.
    UnusableVariant,
}

impl std::fmt::Display for PdfError {
    /// Report which input or encoding prerequisite prevented a complete document.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnknownSheet => "The sheet address does not belong to this project.",
            Self::InvalidHierarchy => "The schematic occurrences do not form a valid hierarchy.",
            Self::MissingPaper => "The sheet has no paper; open it with paper adoption before exporting.",
            Self::FontUnavailable => "The bundled regular stroke face could not be loaded.",
            Self::UnusableVariant => "The variant is not one this project can print: it belongs to another project or no longer suits its parts.",
            Self::DocumentTooLarge => "The document exceeds the PDF cross-reference offset range.",
        })
    }
}

impl std::error::Error for PdfError {}

/// Encode exactly `target` from an immutable project, independently of the active editor sheet.
/// The sheet's paper defines the PDF page and its clip. The stored frame, labels, wires and
/// symbols are drawn as vectors. Text uses the bundled regular stroke face and a Unicode map.
/// This function never writes files or changes project state and defaults to monochrome.
pub fn export(project: &Project, target: SheetTarget) -> Result<Vec<u8>, PdfError> {
    export_with_style(project, target, PrintStyle::Monochrome)
}

/// Encode one sheet at its saved paper size with an explicit style or variant and no on-page
/// links. A variant that is not one of `project`'s usable variants is refused.
pub fn export_with_style<'a>(project: &Project, target: SheetTarget, print: impl Into<Print<'a>>) -> Result<Vec<u8>, PdfError> {
    let print = owned_by(project, print.into())?;
    let sheet = project.for_sheet(target).ok_or(PdfError::UnknownSheet)?;
    draw_page(&sheet, None, None, print)?.finish()
}

/// Refuse a variant that is not one of `project`'s usable variants as it is now, so that the fit
/// choices and values of another project or of an older copy never reach its parts.
fn owned_by<'a>(project: &Project, print: Print<'a>) -> Result<Print<'a>, PdfError> {
    match print.variant {
        Some(variant) if project.usable_variant(variant.id).ok() != Some(variant) => Err(PdfError::UnusableVariant),
        _ => Ok(print),
    }
}

/// Export every project sheet occurrence, with a bookmark per page and nested child bookmarks.
/// Visit roots in project sheet order, then children by ascending parent sheet-symbol ID,
/// depth first. The same order numbers the pages in the title block. Separate occurrences of
/// a definition always get separate pages. Sheet symbols link to their children and global
/// labels and ports link to the next page on their net. The active editor sheet has no effect.
/// If any page cannot be drawn, return no document. This is the default monochrome project
/// export.
pub fn export_project(project: &Project) -> Result<Vec<u8>, PdfError> {
    export_project_with_style(project, PrintStyle::Monochrome)
}

/// Export the same project hierarchy, bookmarks and links using an explicit style or variant.
/// A variant that is not one of `project`'s usable variants is refused.
pub fn export_project_with_style<'a>(project: &Project, print: impl Into<Print<'a>>) -> Result<Vec<u8>, PdfError> {
    let print = owned_by(project, print.into())?;
    export_occurrences(project, &project.occurrence_instances().sheet_occurrences, print)
}

/// Draw pages from the occurrence projection rather than from a set of unique definitions.
fn export_occurrences(project: &Project, records: &[crate::instances::SheetOccurrence], print: Print) -> Result<Vec<u8>, PdfError> {
    let ordered = occurrences::ordered(project, records)?;
    let sheets = ordered.iter().map(|visit| project.for_sheet(visit.sheet.target).ok_or(PdfError::UnknownSheet)).collect::<Result<Vec<_>, _>>()?;
    let links = navigation::Navigation::new(project, &ordered, &sheets);
    let mut document = pdf::Document::new();
    let pages = ordered.len();
    let mut bookmarks = Vec::with_capacity(pages);
    for (index, (visit, sheet)) in ordered.into_iter().zip(&sheets).enumerate() {
        document.add_page(draw_page(sheet, Some((index + 1, pages)), Some((&links, index)), print)?);
        bookmarks.push(pdf::Bookmark { title: visit.sheet.name, parent: visit.parent.map(|(parent, _)| parent) });
    }
    document.finish(&bookmarks)
}

/// Render the saved paper, frame and geometry with print colours. Project export supplies its
/// occurrence's one-based page number and page count, and resolved link targets; addressed
/// export keeps the editor frame values and draws no links. A title-block text too wide for its
/// cell in the PDF font prints smaller, and past a minimum size is shortened with an ellipsis;
/// the shortened text searches and copies as the whole value.
///
/// With a variant, the frame, symbol fields and text notes resolve part references through that
/// build's part values. Label and sheet pin names and power marker fields are net names, so they
/// stay those of the authored project, as do wiring, page references and links.
fn draw_page(
    sheet: &Project,
    output_page: Option<(usize, usize)>,
    nav: Option<(&navigation::Navigation, usize)>,
    print: Print,
) -> Result<pdf::Page, PdfError> {
    let style = print.style;
    let paper = sheet.page().ok_or(PdfError::MissingPaper)?;
    // Text that refers to a part resolves to the printed build's values.
    let applied = print.variant.map(|variant| variant.applied(sheet)).transpose().map_err(|_| PdfError::UnusableVariant)?;
    let resolver = applied.as_ref().unwrap_or(sheet);
    let frame = match output_page {
        Some((page, pages)) => paper.frame(&|text| resolver.resolve_text_for_output_page(sheet.sheet_target(), text, page, pages)),
        None => resolver.frame().ok_or(PdfError::MissingPaper)?,
    };
    let mut page = Drawing::new(paper);
    for line in frame.lines {
        page.path(line, STROKE_NM, false, Fill::None);
    }
    for text in frame.texts {
        let align = match text.align {
            Align::Left => TextAlign::Start,
            Align::Center => TextAlign::Middle,
            Align::Right => TextAlign::End,
        };
        let fitted = text.fit(ellipsis(), |height, value, literal| page.printed_width(height, value, literal))?;
        if fitted.shortened {
            // Search and copy find the whole value: its visible characters when it has markup.
            let actual: String = if pcbcraft_text::has_markup(&text.text) {
                pcbcraft_text::runs(&text.text).iter().map(|run| run.text).collect()
            } else {
                text.text.clone()
            };
            let at = page.point(text.at);
            page.pdf.text_standing_for(at, pt(fitted.size_nm), 0., align, &fitted.text, &actual)?;
        } else {
            page.text(text.at, fitted.size_nm, 0, align, &fitted.text)?;
        }
    }
    // Drawings are annotations like text notes, so colour print uses the note/label ink. Only
    // sheets that have drawings switch ink, keeping other pages' ink stream unchanged.
    if style == PrintStyle::Color && !sheet.graphics().is_empty() {
        page.pdf.set_ink(LABEL_INK);
    }
    draw_graphics(sheet, &mut page);
    if style == PrintStyle::Color {
        page.pdf.set_ink(WIRE_INK);
    }
    draw_wires(sheet, &mut page);
    draw_buses(sheet, &mut page);
    if style == PrintStyle::Color {
        page.pdf.set_ink(SYMBOL_INK);
    }
    let mut crossed = false;
    for symbol in sheet.symbols() {
        crossed |= draw_symbol(sheet, resolver, &mut page, symbol, print.variant)?;
    }
    if style == PrintStyle::Color {
        page.pdf.set_ink(LABEL_INK);
    }
    draw_labels(sheet, &mut page, nav)?;
    draw_texts(resolver, &mut page)?;
    draw_build(&mut page, paper, print, crossed)?;
    Ok(page.pdf)
}

/// The mark that ends a shortened title-block text: `…` when the PDF font draws it, else `...`.
fn ellipsis() -> &'static str {
    if crate::board::silkscreen::has_stroke_glyph('…') { "…" } else { "..." }
}

/// Draw buses as heavy lines and bus entries as plain diagonal strokes.
fn draw_buses(sheet: &Project, page: &mut Drawing) {
    for bus in sheet.buses() {
        page.path(bus.points.iter().copied(), 3 * STROKE_NM, false, Fill::None);
    }
    for entry in sheet.bus_entries() {
        page.path([entry.at, entry.wire_end()], STROKE_NM, false, Fill::None);
    }
}

/// Draw the sheet's free text notes as searchable text, upright like the canvas, each line of
/// a multi-line note where the canvas draws it.
fn draw_texts(sheet: &Project, page: &mut Drawing) -> Result<(), PdfError> {
    for text in sheet.texts() {
        let text = text.resolved(sheet);
        let (degrees, align) = text.drawn();
        for (at, line) in text.lines() {
            page.text(at, text.height_nm, degrees, align, line)?;
        }
    }
    Ok(())
}

/// Draw the sheet's standalone lines and rectangles beneath the circuitry, with their own line
/// width, even one below the minimum print stroke of other ink, and dash pattern; each dash or
/// dot is a round-capped path.
fn draw_graphics(sheet: &Project, page: &mut Drawing) {
    for graphic in sheet.graphics() {
        for piece in graphic.strokes() {
            page.exact_path(piece, graphic.stroke_width_nm, false, Fill::None);
        }
    }
}

struct Drawing {
    pdf: pdf::Page,
    left: i64,
    bottom: i64,
}

impl Drawing {
    /// Use the saved paper's dimensions and bottom-left PDF origin, not drawing bounds or zoom.
    fn new(paper: Page) -> Self {
        let [top_left, bottom_right] = paper.corners();
        let size = paper.size();
        Self { pdf: pdf::Page::new([pt(size.x_nm), pt(size.y_nm)]), left: top_left.x_nm, bottom: bottom_right.y_nm }
    }

    /// Project absolute sheet coordinates (Y down) into PDF coordinates (Y up).
    fn point(&self, at: Point) -> [f64; 2] {
        [pt(at.x_nm - self.left), pt(self.bottom - at.y_nm)]
    }

    /// Attach an invisible jump to a physical region of the current sheet.
    fn link(&mut self, a: Point, b: Point, destination: usize) {
        self.pdf.link(self.point(a), self.point(b), destination);
    }

    /// Write one connected vector path in physical units, with a minimum print stroke.
    fn path(&mut self, points: impl IntoIterator<Item = Point>, width_nm: i64, closed: bool, fill: Fill) {
        self.exact_path(points, width_nm.max(100_000), closed, fill);
    }

    /// Write a vector path at exactly `width_nm`. Sheet drawings and formatted glyphs can
    /// have authored or proportional strokes thinner than the minimum print stroke.
    fn exact_path(&mut self, points: impl IntoIterator<Item = Point>, width_nm: i64, closed: bool, fill: Fill) {
        let (left, bottom) = (self.left, self.bottom);
        self.pdf.path(points.into_iter().map(|p| [pt(p.x_nm - left), pt(bottom - p.y_nm)]), pt(width_nm), closed, fill);
    }

    /// Measure the same visible formatted ink used for vector output and link outlines.
    fn text_width(&mut self, height: i64, text: &str) -> Result<i64, PdfError> {
        if pcbcraft_text::has_markup(text) {
            let note = crate::sheet_text::Text {
                id: 0,
                text: text.into(),
                at: Point { x_nm: 0, y_nm: 0 },
                rotation: 0,
                height_nm: height,
                align: TextAlign::Start,
            };
            let (left, right) = note
                .graphics()
                .iter()
                .flat_map(|graphic| graphic.paths())
                .flatten()
                .fold((i64::MAX, i64::MIN), |(lo, hi), p| (lo.min(p.x_nm), hi.max(p.x_nm)));
            return Ok(if left <= right { right - left } else { 0 });
        }
        self.literal_text_width(height, text)
    }

    /// Measure `text` as [`Self::literal_text`] prints it when `literal` is set, else as
    /// [`Self::text`] does: the widest of its printed lines, so line breaks and empty lines take
    /// no room. Formatted text is measured whole, as its strokes are.
    fn printed_width(&mut self, height: i64, text: &str, literal: bool) -> Result<i64, PdfError> {
        if !literal && pcbcraft_text::has_markup(text) {
            return self.text_width(height, text);
        }
        let mut widest = 0;
        for line in text.lines() {
            widest = widest.max(self.literal_text_width(height, line)?);
        }
        Ok(widest)
    }

    /// Measure `text` as printed characters, without reading markup in it.
    fn literal_text_width(&mut self, height: i64, text: &str) -> Result<i64, PdfError> {
        Ok((self.pdf.text_width(pt(height), text)? / PT_PER_NM).ceil() as i64)
    }

    /// Keep the selected edge clear of the contact even for descenders and overbars.
    /// Measure before the label rotation, including the stroke on formatted paths.
    fn label_shift(
        &mut self,
        layout: &Layout,
        row: crate::schematic::fields::VerticalAlign,
        text: &str,
        percent: u8,
    ) -> Result<(i64, i64), PdfError> {
        let height = layout.height_nm;
        use crate::schematic::fields::VerticalAlign;
        let (mut top, mut bottom) = pdf::Page::font_vertical_bounds(height)?;
        let x = if pcbcraft_text::has_markup(text) {
            let graphic = Graphic {
                geometry: Geometry::Text {
                    at: Point { x_nm: 0, y_nm: 0 },
                    text: text.into(),
                    height_nm: height,
                    rotation: 0,
                    align: TextAlign::Start,
                },
                stroke_nm: (height / 8).max(1),
                fill: Fill::None,
            };
            let radius = graphic.stroke_nm / 2;
            for point in graphic.paths().into_iter().flatten() {
                top = top.min(point.y_nm - radius);
                bottom = bottom.max(point.y_nm + radius);
            }
            // Formatted paths are already justified on their stroke centres.
            match layout.align {
                TextAlign::Start => radius,
                TextAlign::Middle => 0,
                TextAlign::End => -radius,
            }
        } else {
            self.pdf.ink_shift(height, layout.align, text)?
        };
        let gap = height * i64::from(percent) / 100;
        let x = x + match layout.align {
            TextAlign::Start => gap,
            TextAlign::Middle => 0,
            TextAlign::End => -gap,
        };
        let y = match row {
            VerticalAlign::Top => gap - top,
            VerticalAlign::Center => -(top + bottom) / 2,
            VerticalAlign::Bottom => -gap - bottom,
        };
        Ok((x, y))
    }

    /// Anchor text at mid height with a counter-clockwise page angle. Formatted text uses
    /// proportional strokes and a separate searchable layer.
    fn text(&mut self, at: Point, height: i64, degrees: u16, align: TextAlign, text: &str) -> Result<(), PdfError> {
        if pcbcraft_text::has_markup(text) {
            use crate::library_graphics::{Geometry, Graphic};
            let graphic = Graphic {
                geometry: Geometry::Text { at, text: text.into(), height_nm: height, rotation: (360 - degrees) % 360, align },
                stroke_nm: (height / 8).max(1),
                fill: Fill::None,
            };
            for path in graphic.paths() {
                self.exact_path(path, graphic.stroke_nm, false, Fill::None);
            }
            let logical: String = pcbcraft_text::runs(text).iter().map(|run| run.text).collect();
            return self.pdf.searchable_text(self.point(at), pt(height), f64::from(degrees).to_radians(), align, &logical);
        }
        self.literal_text(at, height, degrees, align, text)
    }

    /// Write `text` as printed characters, as [`Self::text`] without reading markup, for generated
    /// text such as names that must print as typed.
    fn literal_text(&mut self, at: Point, height: i64, degrees: u16, align: TextAlign, text: &str) -> Result<(), PdfError> {
        self.pdf.text(self.point(at), pt(height), f64::from(degrees).to_radians(), align, text)
    }

    /// Text as [`Self::text`], printed in paper white when `knockout` is set (lettering on a
    /// Solid fill) and back in the prior ink afterwards. Without `knockout` the output is unchanged.
    fn knockout_text(&mut self, knockout: bool, at: Point, height: i64, degrees: u16, align: TextAlign, text: &str) -> Result<(), PdfError> {
        if knockout {
            self.pdf.lettering_white(true);
        }
        let result = self.text(at, height, degrees, align, text);
        if knockout {
            self.pdf.lettering_white(false);
        }
        result
    }

    /// Render a vector circle with the same bounded polyline projection as authored graphics.
    fn circle(&mut self, center: Point, radius_nm: i64, fill: Fill) {
        let graphic = Graphic { geometry: Geometry::Circle { center, radius_nm }, stroke_nm: STROKE_NM, fill };
        for line in graphic.paths() {
            self.path(line, graphic.stroke_nm, true, fill);
        }
    }

    /// Render the saved no-connect intent, not transient dangling/selection handles.
    fn no_connect(&mut self, at: Point) {
        let d = GRID_NM / 4;
        for dy in [-d, d] {
            self.path([add(at, -d, dy), add(at, d, -dy)], STROKE_NM, false, Fill::None);
        }
    }
}

/// Draw sheet-local paths from their existing endpoint identities and authored bends. Index
/// anchors once: repeated wire endpoint lookup must not rescan every symbol or sheet interface.
fn draw_wires(sheet: &Project, page: &mut Drawing) {
    let ends: BTreeMap<_, _> = sheet
        .hierarchy_endpoints()
        .chain(sheet.junctions().map(|(id, at)| (WireEndpoint::Junction(id), at)))
        .chain(sheet.symbols().iter().flat_map(|s| s.terminals().into_iter().map(WireEndpoint::Terminal).zip(s.pins())))
        .collect();
    let mut degrees = BTreeMap::<u64, usize>::new();
    for wire in sheet.wires() {
        let endpoints = wire.endpoints();
        if let [Some(&a), Some(&b)] = endpoints.map(|end| ends.get(&end)) {
            page.path(crate::wire::wire_path(wire, a, b), STROKE_NM, false, Fill::None);
            for end in endpoints {
                if let WireEndpoint::Junction(id) = end {
                    *degrees.entry(id).or_default() += 1;
                }
            }
        }
    }
    for (pin, _) in sheet.pin_junctions() {
        if let Some(&at) = ends.get(&pin) {
            page.circle(at, GRID_NM / 5, Fill::Solid);
        }
    }
    for (id, at) in sheet.junctions() {
        if sheet.no_connect_ends.contains(&id) {
            page.no_connect(at);
        } else if degrees.get(&id).is_some_and(|degree| *degree >= 3) {
            page.circle(at, GRID_NM / 5, Fill::Solid);
        }
    }
}

/// Draw one placed unit. When Solid fills are present, paint lettering above the geometry
/// and apply the ordered contrast clips. Other drawings keep their authored PDF paint order.
fn draw_shapes(page: &mut Drawing, symbol: &SymbolPlacement, shapes: Vec<Shape>, bounds: &mut [i64; 2]) -> Result<(), PdfError> {
    let fills = crate::library_graphics::LetteringFills::new(shapes.iter().filter_map(|shape| match shape {
        Shape::Graphic(graphic) => Some(graphic),
        _ => None,
    }));
    let anchor = |shape: &Shape| match shape {
        Shape::Text(at, ..) | Shape::Graphic(Graphic { geometry: Geometry::Text { at, .. }, .. }) => Some(*at),
        _ => None,
    };
    for shape in &shapes {
        if !fills.has_solid() || anchor(shape).is_none() {
            draw_shape(page, symbol, shape, false, bounds)?;
        }
    }
    if fills.has_solid() {
        for (shape, at) in shapes.iter().filter_map(|shape| anchor(shape).map(|at| (shape, at))) {
            let (knockout, clips) = fills.contrast(at);
            draw_shape(page, symbol, shape, knockout, bounds)?;
            for (min, max, knockout) in clips {
                page.pdf.clip_rect(page.point(posed(symbol, min)), page.point(posed(symbol, max)));
                let result = draw_shape(page, symbol, shape, knockout, bounds);
                page.pdf.restore();
                result?;
            }
        }
    }
    Ok(())
}

/// Draw the selected unit of a placed symbol in its authored pose, then its instance fields.
///
/// With a `variant` the fields show its values, and references in them resolve through
/// `resolver`, the sheet with that build's part values. A power marker's fields name its net, so
/// it prints its authored fields, ignoring any variant override of the marker itself, and they
/// resolve through the authored `sheet`, as net labels do. A part the build does not fit (in
/// Base, one marked Do not populate) prints in a lighter ink, is crossed out in full ink and
/// carries a `DNP` tag after its reference; the result says whether this one was.
fn draw_symbol(
    sheet: &Project,
    resolver: &Project,
    page: &mut Drawing,
    symbol: &SymbolPlacement,
    variant: Option<&Variant>,
) -> Result<bool, PdfError> {
    let mut bounds = [symbol.position.y_nm; 2];
    let crossed =
        sheet.component(symbol).is_some_and(|base| !variant.map_or(!base.metadata.attributes.do_not_populate, |variant| variant.fitted(base)));
    if crossed {
        page.pdf.dim(true);
    }
    let drawn = draw_shapes(page, symbol, sheet.symbol_graphics(symbol), &mut bounds);
    let drawn = drawn.and_then(|()| draw_fields(sheet, resolver, page, symbol, variant, bounds));
    if crossed {
        page.pdf.dim(false);
    }
    let Some(tag) = drawn? else { return Ok(false) };
    if crossed {
        let [low, high] = body_bounds(symbol, &symbol.unit_definition().drawing);
        page.path([low, high], CROSS_NM, false, Fill::None);
        page.path([Point { x_nm: low.x_nm, y_nm: high.y_nm }, Point { x_nm: high.x_nm, y_nm: low.y_nm }], CROSS_NM, false, Fill::None);
        draw_dnp_tag(page, symbol, tag)?;
    }
    Ok(crossed)
}

/// Where the `DNP` tag of a printed symbol goes: after its printed reference (anchor, height,
/// page angle, alignment and printed width), or `None` when the reference is hidden.
type ReferenceInk = Option<(Point, i64, u16, TextAlign, i64)>;

/// Print the instance fields and no-connect marks of a placed symbol whose body is drawn, with
/// `bounds` the vertical extent of that body. `Ok(None)` when the symbol has no part, else where
/// its reference printed.
fn draw_fields(
    sheet: &Project,
    resolver: &Project,
    page: &mut Drawing,
    symbol: &SymbolPlacement,
    variant: Option<&Variant>,
    bounds: [i64; 2],
) -> Result<Option<ReferenceInk>, PdfError> {
    let Some(base) = sheet.component(symbol) else { return Ok(None) };
    let power = symbol.definition.power_terminal().is_some();
    let part = match variant {
        Some(_) if power => Cow::Borrowed(base),
        Some(variant) => variant.effective(base).map_err(|_| PdfError::UnusableVariant)?,
        None => Cow::Borrowed(base),
    };
    let reference = symbol.display_reference(part.reference());
    let value = part.display_value();
    let fields = [("reference", "Reference", reference.as_str()), ("value", "Value", value.as_ref())];
    let names = if power { sheet } else { resolver };
    let mut printed_reference = None;
    for (i, (id, name, value)) in
        fields.into_iter().chain(part.metadata.fields.iter().map(|(id, f)| (id.as_str(), f.name.as_str(), f.value.as_str()))).enumerate()
    {
        let default = Layout { visible: i < 2, ..Layout::default() };
        let layout = symbol.field_layout.get(id).unwrap_or(&default);
        let Some(shown) = crate::schematic::fields::shown_text(Some(names), symbol, layout, name, value) else { continue };
        let (anchor, align) = match layout.offset {
            Some(offset) => (posed(symbol, offset), layout.align),
            // As on the canvas, a quarter-turned body keeps Reference and Value beside it,
            // left-aligned, so they do not sit on the vertical pin axis where wires continue.
            None if i < 2 && symbol.turns() % 2 == 1 => {
                let [low, high] = body_bounds(symbol, &symbol.unit_definition().drawing);
                let middle = (low.y_nm + high.y_nm) / 2;
                let rise = FIELD_GAP_NM + layout.height_nm / 2;
                let y_nm = if i == 0 { middle - rise } else { middle + rise };
                (Point { x_nm: high.x_nm + 2 * GRID_NM / 5, y_nm }, TextAlign::Start)
            }
            None => (
                Point {
                    x_nm: symbol.position.x_nm,
                    y_nm: if i == 0 { bounds[0] - layout.height_nm } else { bounds[1] + i as i64 * layout.height_nm * 2 },
                },
                layout.align,
            ),
        };
        if i == 0 {
            printed_reference = Some((anchor, layout.height_nm, layout.rotation, align, page.printed_width(layout.height_nm, &shown, false)?));
        }
        page.text(anchor, layout.height_nm, layout.rotation, align, &shown)?;
    }
    for (terminal, at) in symbol.terminals().into_iter().zip(symbol.pins()) {
        if part.no_connects.contains_key(terminal.number()) {
            page.no_connect(at);
        }
    }
    Ok(Some(printed_reference))
}

/// Print `DNP` slightly smaller than the reference, a gap past its end along its reading
/// direction and at its angle. With the reference hidden, the tag sits upright beside the
/// body's top right corner instead, so the state still prints in grayscale.
fn draw_dnp_tag(page: &mut Drawing, symbol: &SymbolPlacement, reference: ReferenceInk) -> Result<(), PdfError> {
    let (at, degrees) = match reference {
        Some((anchor, height, degrees, align, width)) => {
            let gap = height / 2;
            let along = (match align {
                TextAlign::Start => width + gap,
                TextAlign::Middle => width / 2 + gap,
                TextAlign::End => gap,
            }) as f64;
            // Page angles turn counterclockwise; sheet Y points down.
            let (sin, cos) = f64::from(degrees).to_radians().sin_cos();
            (Point { x_nm: anchor.x_nm + (along * cos).round() as i64, y_nm: anchor.y_nm - (along * sin).round() as i64 }, degrees)
        }
        None => {
            let [low, high] = body_bounds(symbol, &symbol.unit_definition().drawing);
            (Point { x_nm: high.x_nm + DNP_TAG_NM / 2, y_nm: low.y_nm - DNP_TAG_NM / 2 }, 0)
        }
    };
    let height = reference.map_or(DNP_TAG_NM, |(_, height, ..)| height * 4 / 5);
    page.literal_text(at, height, degrees, TextAlign::Start, DNP_TAG)
}

/// Name the printed variant, and explain the crosses on a page that has any, in the lower left
/// corner of the sheet. A page of Base with every part fitted gets no note.
///
/// The note keeps left of the frame's title block when that reaches its height, or else of the
/// border. It wraps at spaces, its last line lowest, and prints smaller when a line still does not
/// fit, as a long variant name without spaces might. The note prints as typed: markup characters in
/// a variant name are not read as formatting.
fn draw_build(page: &mut Drawing, paper: Page, print: Print, crossed: bool) -> Result<(), PdfError> {
    let variant = print.variant.map(|variant| format!("Variant: {}.", variant.name));
    let cross = crossed.then(|| "Crossed-out parts are not fitted.".to_owned());
    let note = variant.into_iter().chain(cross).collect::<Vec<_>>().join(" ");
    if note.is_empty() {
        return Ok(());
    }
    if print.style == PrintStyle::Color {
        page.pdf.set_ink([0, 0, 0]);
    }
    let [top_left, bottom_right] = paper.border_corners();
    let (left, bottom) = (top_left.x_nm + NOTE_INSET_NM, bottom_right.y_nm - NOTE_INSET_NM);
    let block = paper.template().and_then(|template| template.items_bounds(paper)).filter(|[low, _]| low.y_nm < bottom + LABEL_NM);
    let right = block.map_or(bottom_right.x_nm - NOTE_INSET_NM, |[low, _]| low.x_nm - GRID_NM);
    let width = (right - left).max(LABEL_NM);
    let mut lines: Vec<String> = Vec::new();
    for word in note.split(' ') {
        if let Some(last) = lines.last_mut() {
            let joined = format!("{last} {word}");
            if page.literal_text_width(LABEL_NM, &joined)? <= width {
                *last = joined;
                continue;
            }
        }
        lines.push(word.to_owned());
    }
    let mut widest = 0;
    for line in &lines {
        widest = widest.max(page.literal_text_width(LABEL_NM, line)?);
    }
    let height = if widest > width { (LABEL_NM as i128 * width as i128 / widest as i128) as i64 } else { LABEL_NM };
    let spacing = height * 3 / 2;
    for (row, line) in lines.iter().rev().enumerate() {
        page.literal_text(Point { x_nm: left, y_nm: bottom - row as i64 * spacing }, height, 0, TextAlign::Start, line)?;
    }
    Ok(())
}

/// The extent of the posed body drawing without generated pin ink, or `None` for an empty
/// drawing. A body of collinear strokes has an extent without area.
pub(crate) fn body_extent(symbol: &SymbolPlacement, drawing: &[Shape]) -> Option<[Point; 2]> {
    let mut points = Vec::new();
    for shape in drawing {
        match shape {
            Shape::Line(a, b) | Shape::Rect(a, b) => points.extend([*a, *b]),
            Shape::Polyline(line) => points.extend_from_slice(line),
            Shape::Circle(center, radius) => points.extend([add(*center, -radius, -radius), add(*center, *radius, *radius)]),
            Shape::Text(at, _, _) => points.push(*at),
            Shape::Graphic(graphic) => points.extend(graphic.paths().into_iter().flatten()),
        }
    }
    let mut points = points.into_iter().map(|p| posed(symbol, p));
    let first = points.next()?;
    Some(points.fold([first; 2], |[low, high], p| {
        [Point { x_nm: low.x_nm.min(p.x_nm), y_nm: low.y_nm.min(p.y_nm) }, Point { x_nm: high.x_nm.max(p.x_nm), y_nm: high.y_nm.max(p.y_nm) }]
    }))
}

/// Bound the posed body drawing without generated pin ink, as the canvas does for automatic
/// field placement. An empty or zero-area drawing uses a two-grid square around the symbol center.
pub(crate) fn body_bounds(symbol: &SymbolPlacement, drawing: &[Shape]) -> [Point; 2] {
    match body_extent(symbol, drawing) {
        Some([low, high]) if low.x_nm < high.x_nm && low.y_nm < high.y_nm => [low, high],
        _ => [add(symbol.position, -GRID_NM, -GRID_NM), add(symbol.position, GRID_NM, GRID_NM)],
    }
}

/// Reuse physical graphics polylines, but keep all lettering as PDF text rather than outlining it.
/// Use white for lettering whose contrast pass is over Solid ink.
fn draw_shape(page: &mut Drawing, symbol: &SymbolPlacement, shape: &Shape, knockout: bool, bounds: &mut [i64; 2]) -> Result<(), PdfError> {
    let mut path = |local: &[Point], width_nm, closed, fill| {
        let path = local.iter().map(|&p| posed(symbol, p)).inspect(|p| {
            bounds[0] = bounds[0].min(p.y_nm);
            bounds[1] = bounds[1].max(p.y_nm);
        });
        page.path(path, width_nm, closed, fill);
    };
    match shape {
        Shape::Line(a, b) => path(&[*a, *b], STROKE_NM, false, Fill::None),
        Shape::Polyline(points) => path(points, STROKE_NM, false, Fill::None),
        Shape::Rect(a, b) => path(&rectangle(*a, *b), STROKE_NM, true, Fill::None),
        Shape::Circle(center, radius) => {
            let at = posed(symbol, *center);
            bounds[0] = bounds[0].min(at.y_nm - radius);
            bounds[1] = bounds[1].max(at.y_nm + radius);
            page.circle(at, *radius, Fill::None);
        }
        Shape::Text(at, text, align) => {
            let align = align.in_pose(symbol.turns(), symbol.is_mirrored());
            page.knockout_text(knockout, posed(symbol, *at), LABEL_NM, 0, align, text)?;
        }
        Shape::Graphic(graphic) => {
            if let Geometry::Text { at, text, height_nm, rotation, align } = &graphic.geometry {
                let local = if symbol.is_mirrored() { 180 - i32::from(*rotation) } else { i32::from(*rotation) };
                let (degrees, align) = upright(local - 90 * i32::from(symbol.turns()), *align);
                page.knockout_text(knockout, posed(symbol, *at), *height_nm, (360 - degrees) % 360, align, text)?;
            } else {
                for line in graphic.paths() {
                    path(&line, graphic.stroke_nm, graphic.closed(), graphic.fill);
                }
            }
        }
    }
    Ok(())
}

/// Draw saved net names and hierarchy interfaces on this sheet only, including turned name
/// offsets and directional child-side markers at their wire contacts. In project exports,
/// attach only resolved destinations; hidden global label text does not remove the drawn
/// linkable symbol. Page references follow the labels and pins when the project shows them,
/// with the export's own page numbers in a project export.
///
/// Names print as the authored project resolves them, even in a variant: they name the net the
/// wiring makes, and a name taken from a variant's part value could differ from a matching literal
/// label on another sheet that the same net joins.
fn draw_labels(sheet: &Project, page: &mut Drawing, nav: Option<(&navigation::Navigation, usize)>) -> Result<(), PdfError> {
    let browser = sheet.page_reference_settings().filter(|_| nav.is_none()).map(|_| sheet.page_references());
    let references = nav.and_then(|(nav, _)| nav.references.as_ref()).or(browser.as_deref());
    let references = references.zip(sheet.page_reference_settings().map(|settings| settings.limit));
    let refer = |page: &mut Drawing, end: WireEndpoint, at: Point, (degrees, align): (u16, TextAlign)| match references {
        Some((references, limit)) => {
            references.at(end, limit).map_or(Ok(()), |shown| draw_references(page, &shown, at, degrees, align, nav.map(|(nav, _)| nav)))
        }
        None => Ok(()),
    };
    for label in sheet.net_labels() {
        let global = label.style.global();
        let default = Layout {
            align: if global {
                TextAlign::Middle
            } else if label.rotation == 180 {
                TextAlign::End
            } else {
                TextAlign::Start
            },
            ..Layout::default()
        };
        let layout = label.text.as_ref().unwrap_or(&default);
        let pose = |x, y| {
            let (dx, dy) = place(x, y, (label.rotation / 90) as u8, false);
            add(label.at, dx, dy)
        };
        if label.style == Style::Bus {
            // The canvas glyph in tenths of a grid step: a heavy stub along the label's direction
            // and a short width slash across it. The name sits above it like a local label's.
            let unit = GRID_NM / 10;
            page.path([pose(0, 0), pose(20 * unit, 0)], 3 * STROKE_NM, false, Fill::None);
            page.path([pose(7 * unit, 4 * unit), pose(13 * unit, -4 * unit)], STROKE_NM, false, Fill::None);
        }
        let shown = if layout.show_name {
            format!("Net name: {}", sheet.resolved_net_name(&label.name))
        } else {
            sheet.resolved_net_name(&label.name).into_owned()
        };
        let at = if global {
            let h = layout.height_nm.max(LABEL_NM);
            let width = page.text_width(h, &shown)? + 2 * h;
            let tag = global_tag(label.shape, width, h);
            page.path(tag.outline.iter().map(|&(x, y)| pose(x, y)), STROKE_NM, true, Fill::None);
            if let Some([a, b]) = tag.bar {
                page.path([pose(a.0, a.1), pose(b.0, b.1)], STROKE_NM, false, Fill::None);
            }
            if let Some(destination) = nav.and_then(|(nav, _)| nav.net(WireEndpoint::NetLabel(label.id))) {
                page.link(pose(0, -h), pose(width, h), destination);
            }
            refer(page, WireEndpoint::NetLabel(label.id), pose(width + h / 2, 0), upright(i32::from(label.rotation), TextAlign::Start))?;
            pose(tag.middle, 0)
        } else {
            pose(LABEL_NM / 3, -layout.height_nm)
        };
        if layout.visible {
            if let Some(row) = label.name_anchor() {
                let degrees = label.name_rotation_at(label.rotation);
                let (dx, dy) = page.label_shift(layout, row, &shown, sheet.net_label_clearance_percent())?;
                let (dx, dy) = place(dx, dy, (degrees / 90) as u8, false);
                page.text(add(label.at, dx, dy), layout.height_nm, degrees, layout.align, &shown)?;
                continue;
            }
            let (degrees, align) = if label.text.is_some() {
                (layout.rotation, layout.align)
            } else {
                let rotation = if global { i32::from(label.rotation) } else { 0 };
                upright(rotation, layout.align)
            };
            page.text(at, layout.height_nm, degrees, align, &shown)?;
        }
    }
    for label in sheet.hierarchical_labels() {
        // A port can be turned independently of its electrical direction.
        let rotation = (360 - label.orientation().degrees()) % 360;
        let pose = |x: i64, y: i64| {
            let (dx, dy) = match label.orientation() {
                PinOrientation::Right => (x, y),
                PinOrientation::Left => (-x, y),
                PinOrientation::Up => (y, -x),
                PinOrientation::Down => (y, x),
            };
            add(label.at, dx, dy)
        };
        let (degrees, align) = upright(i32::from(rotation), TextAlign::Start);
        let wing = GRID_NM / 4;
        page.path([pose(2 * wing, -wing), label.at, pose(2 * wing, wing)], STROKE_NM, false, Fill::None);
        let name = sheet.resolved_net_name(&label.name);
        page.text(pose(3 * wing, 0), LABEL_NM, degrees, align, &name)?;
        let end = 3 * wing + page.text_width(LABEL_NM, &name)?;
        if let Some(destination) = nav.and_then(|(nav, _)| nav.net(WireEndpoint::Label(label.id))) {
            page.link(pose(0, -LABEL_NM), pose(end, LABEL_NM), destination);
        }
        refer(page, WireEndpoint::Label(label.id), pose(end + LABEL_NM / 2, 0), (degrees, align))?;
    }
    for block in sheet.sheet_symbols() {
        let size = sheet.sheet_symbol_size(block);
        let extent = add(block.at, size.x_nm, size.y_nm);
        page.path(rectangle(block.at, extent), STROKE_NM, true, Fill::None);
        if let Some(destination) = nav.and_then(|(nav, index)| nav.child(index, block.id)) {
            page.link(block.at, extent, destination);
        }
        page.text(add(block.at, 0, -LABEL_NM), LABEL_NM, 0, TextAlign::Start, sheet.child_name(block))?;
        for pin in sheet.sheet_pins(block) {
            // Inward from the pin's own edge, as the canvas draws it; top and bottom names hang
            // below or above the stub, reading toward the farther side of the box.
            let far_left = pin.at.x_nm - block.at.x_nm > block.at.x_nm + size.x_nm - pin.at.x_nm;
            let along = if far_left { TextAlign::End } else { TextAlign::Start };
            let (dx, dy, align, gap) = match pin.edge {
                PinEdge::Left => (GRID_NM, 0, TextAlign::Start, 0),
                PinEdge::Right => (-GRID_NM, 0, TextAlign::End, 0),
                PinEdge::Top => (0, GRID_NM, along, LABEL_NM),
                PinEdge::Bottom => (0, -GRID_NM, along, -LABEL_NM),
            };
            page.path([pin.at, add(pin.at, dx, dy)], STROKE_NM, false, Fill::None);
            page.text(add(pin.at, dx, dy + gap), LABEL_NM, 0, align, &sheet.resolved_sheet_pin_name(block, &pin.label.name))?;
            let (offset, degrees, align) = crate::page_references::beside_pin(pin.edge);
            refer(page, WireEndpoint::SheetPin(pin.label.id), add(pin.at, offset.x_nm, offset.y_nm), (degrees, align))?;
        }
    }
    Ok(())
}

/// Print page references from `at`, reading to the right or, at 90 degrees, upward. In a project
/// export each place links to its page.
fn draw_references(
    page: &mut Drawing,
    shown: &crate::page_references::Shown<'_>,
    at: Point,
    degrees: u16,
    align: TextAlign,
    nav: Option<&navigation::Navigation>,
) -> Result<(), PdfError> {
    let text = shown.text();
    page.text(at, REFERENCE_NM, degrees, align, &text)?;
    let Some(nav) = nav else { return Ok(()) };
    let width = page.text_width(REFERENCE_NM, &text)?;
    let start = match align {
        TextAlign::Start => 0,
        TextAlign::Middle => -width / 2,
        TextAlign::End => -width,
    };
    let along = |distance: i64, aside: i64| if degrees == 90 { add(at, aside, -distance) } else { add(at, distance, aside) };
    let mut read = String::new();
    for (piece, place) in shown.pieces() {
        let left = page.text_width(REFERENCE_NM, &read)?;
        read.push_str(&piece);
        if let Some(destination) = place.and_then(|index| nav.sheet(shown.places[index].sheet)) {
            let right = page.text_width(REFERENCE_NM, &read)?;
            page.link(along(start + left, -REFERENCE_NM / 2), along(start + right, REFERENCE_NM / 2), destination);
        }
    }
    Ok(())
}

/// A global label's outline in label space: the anchor at the origin, the tag extending along
/// +x to `width` and `h` either side of the axis. `middle` is where the name is centered.
struct GlobalTag {
    outline: Vec<(i64, i64)>,
    bar: Option<[(i64, i64); 2]>,
    middle: i64,
}

/// Outline for a global label's shape, all within the same `width` so link areas and spacing
/// do not depend on the shape. A point at the anchor reads as a signal coming in, a point at
/// the far end as one going out, both ends as bidirectional and a square tag as passive. An
/// input tag also has a notched far end, like an arrow's tail, so it differs from the plain
/// tag. A tri-state tag is the bidirectional outline with a bar behind a shallower anchor point. No shape
/// keeps the plain tag, which points at the anchor.
fn global_tag(shape: Option<crate::net_labels::Shape>, width: i64, h: i64) -> GlobalTag {
    use crate::net_labels::Shape;
    // Shapes shaped at both ends use half-length noses, so the name keeps the same margin.
    let m = h / 2;
    let both = vec![(0, 0), (m, -h), (width - m, -h), (width, 0), (width - m, h), (m, h)];
    let (outline, bar, middle) = match shape {
        None => (vec![(0, 0), (h, -h), (width, -h), (width, h), (h, h)], None, (h + width) / 2),
        Some(Shape::Input) => (vec![(0, 0), (m, -h), (width, -h), (width - m, 0), (width, h), (m, h)], None, width / 2),
        Some(Shape::Output) => (vec![(0, -h), (width - h, -h), (width, 0), (width - h, h), (0, h)], None, (width - h) / 2),
        Some(Shape::Bidirectional) => (both, None, width / 2),
        Some(Shape::TriState) => {
            // A shallow anchor chevron keeps the bar clear of the name.
            let c = h / 4;
            (vec![(0, 0), (c, -h), (width - m, -h), (width, 0), (width - m, h), (c, h)], Some([(c, -h), (c, h)]), width / 2)
        }
        Some(Shape::Passive) => (vec![(0, -h), (width, -h), (width, h), (0, h)], None, width / 2),
    };
    GlobalTag { outline, bar, middle }
}

/// Keep text upright while preserving which side of its authored anchor it occupies. Text turned
/// more than 90° and up to 270° is turned half around with its alignment reversed, so 90° stays
/// and 270° becomes 90°.
fn upright(degrees: i32, align: TextAlign) -> (u16, TextAlign) {
    let angle = degrees.rem_euclid(360) as u16;
    if (91..=270).contains(&angle) { ((angle + 180) % 360, align.reversed()) } else { (angle, align) }
}

/// Place a library point with the same reflection and quarter-turn as its terminals.
fn posed(symbol: &SymbolPlacement, at: Point) -> Point {
    let (x, y) = place(at.x_nm, at.y_nm, symbol.turns(), symbol.is_mirrored());
    add(symbol.position, x, y)
}

/// Four corners in perimeter order, from two opposite corners.
fn rectangle(a: Point, b: Point) -> [Point; 4] {
    [a, Point { x_nm: b.x_nm, y_nm: a.y_nm }, b, Point { x_nm: a.x_nm, y_nm: b.y_nm }]
}

/// Apply bounded saved geometry offsets in schematic space.
fn add(at: Point, x: i64, y: i64) -> Point {
    Point { x_nm: at.x_nm + x, y_nm: at.y_nm + y }
}

/// Convert nanometres to PDF points (72 points in the exact 25.4 mm inch).
fn pt(nm: i64) -> f64 {
    nm as f64 * PT_PER_NM
}
