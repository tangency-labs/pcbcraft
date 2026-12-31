//! IPC-2581 revision C export: one XML file with the board's layers, stackup, copper, mask,
//! paste, legend, holes, nets, placements and bill of materials.
//!
//! Shapes come from the Gerber export of the same snapshot ([`super::plot`]). A missing closed
//! Board Outline, unplottable arcs or missing pours stop both exports. Gerber plots curved edges
//! of closed outlines and cut-outs as native arcs, but IPC-2581 rejects those curves.
//!
//! Coordinates are millimetres with nanometre resolution from the placement origin, X right
//! and Y up, seen from the top. Solder mask layers draw their openings, as the Gerber files do.
//!
//! A component keeps its footprint's own axes: rotate the package counter-clockwise by `rotation`,
//! then, for a part on the bottom, negate X. Names may hold at most one colon in this format, so
//! colons and control characters are written as `_`; every renamed object and everything the file
//! leaves out is reported as a finding.
//!
//! The file holds no time of day: one snapshot always gives the same bytes. The required history
//! dates are the Unix epoch.

use super::{
    Aperture, ApertureFunction, DRILL_DECIMALS, Output, RoundedCore, Selection, file_part, mm,
    plot::{Ink, Item, Plot, Surface},
    pours::{Area, Shape, Stats, Vertex},
    written_drill_nm,
};
use crate::{
    CommandError, Session,
    board::{
        Footprint,
        assembly::{self, BomRow, Tables},
        definition::{FootprintDefinition, GraphicPurpose, Key, PadShape, RectPad},
        materials::{Construction, Material, MaterialRef},
        origin::{Frame, OriginRecord},
        setup::{BoardSetup, CopperRole, LayerPurpose, Side, Stratum, ThicknessBasis},
        slot::ResolvedPlatedSlot,
        via_protection::ViaProtection,
        view::BoardView,
    },
    schematic::Point,
};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};
use uuid::Uuid;

#[cfg(test)]
mod tests;

/// Generate the addressed board's IPC-2581 file; edits nothing.
pub const EXPORT_IPC2581: &str = "pcb.export_ipc2581";

/// The XML namespace the IPC-2581 revision C schema declares.
const NAMESPACE: &str = "http://webstds.ipc.org/2581";
/// Required dates of a file that states no time.
const NO_TIME: &str = "1970-01-01T00:00:00Z";
/// Half the side of the square that stands for a package without any outline or pads.
const EMPTY_PACKAGE_NM: i64 = 50_000;

/// One generated file, its recorded coordinate origin, the findings for content it renames or
/// leaves out, and its counts.
#[derive(Clone, Debug, PartialEq)]
pub struct Export {
    /// The XML file, named `<project>-<board>.xml`, with the variant's name before the extension.
    pub file: Output,
    /// Canonical coordinate origin recorded for this export.
    pub origin: OriginRecord,
    pub findings: Vec<Value>,
    /// Written layers, components, packages, nets, holes and BOM lines.
    pub counts: Value,
}

/// An XML document under construction. Text is escaped here and nowhere else.
#[derive(Default)]
struct Xml {
    text: String,
    open: Vec<&'static str>,
}

impl Xml {
    /// Start a line with `<tag` and its attributes.
    fn tag(&mut self, tag: &str, attributes: &[(&str, &str)]) {
        self.text.extend(std::iter::repeat_n(' ', self.open.len()));
        let _ = write!(self.text, "<{tag}");
        for (name, value) in attributes {
            let _ = write!(self.text, " {name}=\"{}\"", escape(value));
        }
    }

    /// Open an element that has children.
    fn open(&mut self, tag: &'static str, attributes: &[(&str, &str)]) {
        self.tag(tag, attributes);
        self.text.push_str(">\n");
        self.open.push(tag);
    }

    /// Close the innermost open element.
    fn close(&mut self) {
        if let Some(tag) = self.open.pop() {
            self.text.extend(std::iter::repeat_n(' ', self.open.len()));
            let _ = writeln!(self.text, "</{tag}>");
        }
    }

    /// Write an element without children.
    fn empty(&mut self, tag: &str, attributes: &[(&str, &str)]) {
        self.tag(tag, attributes);
        self.text.push_str("/>\n");
    }
}

/// Whether XML 1.0 cannot hold `c` in a name: control characters and two noncharacters.
fn unwritable(c: char) -> bool {
    c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}')
}

/// Escape an attribute value. Characters XML 1.0 cannot hold at all become `_`.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' | '\r' => {
                let _ = write!(out, "&#{};", u32::from(c));
            }
            c if unwritable(c) => out.push('_'),
            c => out.push(c),
        }
    }
    out
}

/// The spelling of `name` the format's qualified names allow: not empty, without a colon and
/// without characters [`escape`] would change, so that names made unique here stay so in the file.
fn qualified(name: &str, fallback: &str) -> String {
    if name.is_empty() {
        return fallback.to_owned();
    }
    name.chars().map(|c| if c == ':' || unwritable(c) { '_' } else { c }).collect()
}

/// Names in use within one kind of object, given out first come, first served.
#[derive(Default)]
struct Names {
    used: BTreeSet<String>,
    /// The suffix to try first when a spelling is wanted again.
    next: BTreeMap<String, usize>,
}

impl Names {
    /// The qualified spelling of `wanted`, with `_2`, `_3`, ... when it is taken.
    fn allocate(&mut self, wanted: &str, fallback: &str) -> String {
        let base = qualified(wanted, fallback);
        if self.used.insert(base.clone()) {
            return base;
        }
        let suffix = self.next.entry(base.clone()).or_insert(2);
        loop {
            let name = format!("{base}_{suffix}");
            *suffix += 1;
            if self.used.insert(name.clone()) {
                return name;
            }
        }
    }
}

/// A closed path: each vertex with the centre and direction of the arc that leaves it, if any.
type Loop = Vec<(Vertex, Option<(Vertex, bool)>)>;

/// The loop of one pour or pad outline.
fn loop_of(segments: &[super::pours::Segment]) -> Loop {
    segments
        .iter()
        .map(|segment| {
            let arc = match segment.shape {
                Shape::Line => None,
                Shape::Arc { center, clockwise, .. } => Some((center, clockwise)),
            };
            (segment.start, arc)
        })
        .collect()
}

/// The outline of a convex polygon grown by half of `diameter` with round corners. Two points give
/// a slot shape and one point a circle. Vertices may turn either way.
fn grown(vertices: &[Vertex], diameter: i64) -> Loop {
    let mut vertices = vertices.to_vec();
    vertices.dedup();
    if vertices.len() > 1 && vertices.first() == vertices.last() {
        vertices.pop();
    }
    if let [only] = vertices[..] {
        return disc(only, diameter);
    }
    let turn: i128 = (0..vertices.len())
        .map(|i| {
            let (a, b) = (vertices[i], vertices[(i + 1) % vertices.len()]);
            i128::from(a.0) * i128::from(b.1) - i128::from(b.0) * i128::from(a.1)
        })
        .sum();
    if turn < 0 {
        vertices.reverse();
    }
    if diameter <= 0 {
        return vertices.into_iter().map(|vertex| (vertex, None)).collect();
    }
    let mut outline = Loop::new();
    for i in 0..vertices.len() {
        let (a, b) = (vertices[i], vertices[(i + 1) % vertices.len()]);
        let (dx, dy) = ((b.0 - a.0) as f64, (b.1 - a.1) as f64);
        let scale = diameter as f64 / 2. / dx.hypot(dy);
        // The right-hand side of a counter-clockwise edge is outside.
        let (nx, ny) = ((dy * scale).round() as i64, (-dx * scale).round() as i64);
        outline.push(((a.0 + nx, a.1 + ny), None));
        outline.push(((b.0 + nx, b.1 + ny), Some((b, false))));
    }
    outline
}

/// Millimetres with nanometre resolution.
fn length(nm: i64) -> String {
    mm(nm, 6)
}

/// A finished hole size, rounded like the drill files.
fn tool(nm: i64) -> String {
    mm(written_drill_nm(nm), DRILL_DECIMALS)
}

impl Xml {
    /// A `Location` at an output point.
    fn location(&mut self, (x, y): Vertex) {
        self.empty("Location", &[("x", &length(x)), ("y", &length(y))]);
    }

    /// A round-ended line style.
    fn line_desc(&mut self, width_nm: i64) {
        self.empty("LineDesc", &[("lineEnd", "ROUND"), ("lineWidth", &length(width_nm))]);
    }

    /// The vertices of a closed loop, measured from `at`, without the element around them.
    fn steps(&mut self, outline: &Loop, at: Vertex) {
        let place = |vertex: Vertex| (length(vertex.0 - at.0), length(vertex.1 - at.1));
        let Some((first, _)) = outline.first() else { return };
        let (x, y) = place(*first);
        self.empty("PolyBegin", &[("x", &x), ("y", &y)]);
        for (i, (_, arc)) in outline.iter().enumerate() {
            let (x, y) = place(outline[(i + 1) % outline.len()].0);
            match arc {
                None => self.empty("PolyStepSegment", &[("x", &x), ("y", &y)]),
                Some((center, clockwise)) => {
                    let (cx, cy) = place(*center);
                    let clockwise = clockwise.to_string();
                    self.empty("PolyStepCurve", &[("x", &x), ("y", &y), ("centerX", &cx), ("centerY", &cy), ("clockwise", &clockwise)]);
                }
            }
        }
    }

    /// Filled material with cut-outs, measured from `at`.
    fn contour(&mut self, outer: &Loop, holes: &[Loop], at: Vertex) {
        self.open("Contour", &[]);
        self.open("Polygon", &[]);
        self.steps(outer, at);
        self.close();
        for hole in holes {
            self.open("Cutout", &[]);
            self.steps(hole, at);
            self.close();
        }
        self.close();
    }

    /// The board edge with its cut-outs.
    fn profile(&mut self, area: &Area) {
        self.open("Profile", &[]);
        self.open("Polygon", &[]);
        self.steps(&loop_of(&area.outer), (0, 0));
        self.close();
        for hole in &area.holes {
            self.open("Cutout", &[]);
            self.steps(&loop_of(hole), (0, 0));
            self.close();
        }
        self.close();
    }

    /// One aperture around the point it is flashed at.
    fn aperture(&mut self, aperture: &Aperture) {
        let sized = |xml: &mut Self, tag, width, height| xml.empty(tag, &[("width", &length(width)), ("height", &length(height))]);
        match aperture {
            Aperture::Circle(diameter) => self.empty("Circle", &[("diameter", &length(*diameter))]),
            Aperture::Rectangle(width, height) => sized(self, "RectCenter", *width, *height),
            // The format only accepts an oval that is at least as wide as it is high.
            Aperture::Obround(width, height) if height > width => {
                let reach = height - width;
                self.contour(&grown(&[(0, -reach / 2), (0, reach - reach / 2)], *width), &[], (0, 0));
            }
            Aperture::Obround(width, height) => sized(self, "Oval", *width, *height),
            Aperture::Diamond(diameter) => {
                let r = diameter / 2;
                self.contour(&grown(&[(r, 0), (0, r), (-r, 0), (0, -r)], 0), &[], (0, 0));
            }
            Aperture::Rounded { diameter, core, .. } => match core {
                RoundedCore::Dot((0, 0)) => self.empty("Circle", &[("diameter", &length(*diameter))]),
                RoundedCore::Dot(at) => self.contour(&disc(*at, *diameter), &[], (0, 0)),
                RoundedCore::Line(points) => self.contour(&grown(points, *diameter), &[], (0, 0)),
                RoundedCore::Quad(points) => self.contour(&grown(points, *diameter), &[], (0, 0)),
            },
            Aperture::Polygon { vertices, stroke_nm, .. } => self.contour(&grown(vertices, *stroke_nm), &[], (0, 0)),
        }
    }

    /// One drawn shape as a `Pad` of its own, at a point inside its bounds.
    fn pad(&mut self, ink: &Ink, pin: Option<(&str, &str)>) {
        let (at, shape) = match ink {
            Ink::Flash { at, aperture } => ((at.x_nm, at.y_nm), PadInk::Aperture(Cow::Borrowed(aperture))),
            Ink::Stroke { points, width_nm } => match points.as_slice() {
                [] => return,
                [at] => ((at.x_nm, at.y_nm), PadInk::Aperture(Cow::Owned(Aperture::Circle(*width_nm)))),
                points => {
                    let points: Vec<_> = points.iter().map(|point| (point.x_nm, point.y_nm)).collect();
                    (middle(points.iter().copied()), PadInk::Loops(grown(&points, *width_nm), Vec::new()))
                }
            },
            Ink::Area(area) => {
                let outer = loop_of(&area.outer);
                (middle(outer.iter().map(|(vertex, _)| *vertex)), PadInk::Loops(outer, area.holes.iter().map(|hole| loop_of(hole)).collect()))
            }
            Ink::Arc { .. } => return,
        };
        self.open("Pad", &[]);
        self.location(at);
        match shape {
            PadInk::Aperture(aperture) => self.aperture(&aperture),
            PadInk::Loops(outer, holes) => self.contour(&outer, &holes, at),
        }
        if let Some((reference, pin)) = pin {
            self.empty("PinRef", &[("componentRef", reference), ("pin", pin)]);
        }
        self.close();
    }

    /// One drawn shape in board position.
    fn feature(&mut self, ink: &Ink) {
        self.open("Features", &[]);
        match ink {
            Ink::Flash { at, aperture } => {
                self.location((at.x_nm, at.y_nm));
                self.aperture(aperture);
            }
            Ink::Stroke { points, width_nm } => match points.as_slice() {
                [at] => {
                    self.location((at.x_nm, at.y_nm));
                    self.empty("Circle", &[("diameter", &length(*width_nm))]);
                }
                [first, rest @ ..] => {
                    self.open("Polyline", &[]);
                    self.empty("PolyBegin", &[("x", &length(first.x_nm)), ("y", &length(first.y_nm))]);
                    for point in rest {
                        self.empty("PolyStepSegment", &[("x", &length(point.x_nm)), ("y", &length(point.y_nm))]);
                    }
                    self.line_desc(*width_nm);
                    self.close();
                }
                [] => {}
            },
            Ink::Arc { ends: [start, end], center, clockwise, width_nm } => {
                let [start, end, center] = [start, end, center].map(|point| (length(point.x_nm), length(point.y_nm)));
                self.open(
                    "Arc",
                    &[
                        ("startX", &start.0),
                        ("startY", &start.1),
                        ("endX", &end.0),
                        ("endY", &end.1),
                        ("centerX", &center.0),
                        ("centerY", &center.1),
                        ("clockwise", if *clockwise { "true" } else { "false" }),
                    ],
                );
                self.line_desc(*width_nm);
                self.close();
            }
            Ink::Area(area) => {
                let holes: Vec<_> = area.holes.iter().map(|hole| loop_of(hole)).collect();
                self.contour(&loop_of(&area.outer), &holes, (0, 0));
            }
        }
        self.close();
    }
}

/// The shape of a pad around its location.
enum PadInk<'a> {
    Aperture(Cow<'a, Aperture>),
    Loops(Loop, Vec<Loop>),
}

/// A circle as two half turns.
fn disc((x, y): Vertex, diameter: i64) -> Loop {
    let r = diameter / 2;
    vec![((x + r, y), Some(((x, y), false))), ((x - r, y), Some(((x, y), false)))]
}

/// The middle of the bounds of some points.
fn middle(points: impl Iterator<Item = Vertex> + Clone) -> Vertex {
    let span = |values: &mut dyn Iterator<Item = i64>| {
        let (low, high) = values.fold((i64::MAX, i64::MIN), |(low, high), value| (low.min(value), high.max(value)));
        if low > high { 0 } else { low + (high - low) / 2 }
    };
    (span(&mut points.clone().map(|point| point.0)), span(&mut points.map(|point| point.1)))
}

/// Whether a shape covers anything: a filled outline needs three different corners, or an arc.
fn drawn(ink: &Ink) -> bool {
    match ink {
        Ink::Stroke { points, .. } => !points.is_empty(),
        Ink::Area(area) => {
            area.outer.iter().any(|segment| segment.shape != Shape::Line)
                || area.outer.iter().map(|segment| segment.start).collect::<BTreeSet<_>>().len() > 2
        }
        Ink::Arc { .. } | Ink::Flash { .. } => true,
    }
}

/// Report `count` objects the file leaves out or states incompletely, when there are any.
fn note(findings: &mut Vec<Value>, kind: &str, count: usize, message: String) {
    if count > 0 {
        findings.push(json!({"kind":kind,"count":count,"message":message}));
    }
}

/// Report a name the format cannot hold as the board spells it, or that another object uses.
fn renamed(findings: &mut Vec<Value>, object: &str, original: &str, exported: &str) {
    if original != exported {
        findings.push(json!({"kind":"renamed","object":object,"name":original,"exported":exported,
            "message":format!("The {object} {original:?} is written as {exported:?}.")}));
    }
}

/// One placed part of the file.
struct Component<'a> {
    reference: String,
    placement: &'a Footprint,
    package: usize,
}

/// One footprint definition as the format's package, with the pads its placements carry.
struct Package<'a> {
    name: String,
    definition: &'a FootprintDefinition,
    /// The definition's pads in order, each replaced by the placement's board-local pad
    /// properties when it has them.
    pads: Vec<&'a RectPad>,
}

/// Names and lookups shared by the sections of one file.
struct Sheet<'a> {
    view: BoardView<'a>,
    frame: Frame,
    /// Written reference by the board's reference.
    references: BTreeMap<String, String>,
    components: Vec<Component<'a>>,
    packages: Vec<Package<'a>>,
    /// Written net name by the net's fabrication name.
    nets: BTreeMap<String, String>,
    /// Written name of every copper layer, top first.
    copper: Vec<(Uuid, String)>,
    /// The parts this build fits, by ordinal.
    fitted: BTreeSet<u64>,
}

impl BoardView<'_> {
    /// Write this board as IPC-2581 revision C, listing the parts as Base or `variant` builds them.
    ///
    /// # Errors
    ///
    /// Returns [`CommandError::Unavailable`] for a metal-base stackup, which this export cannot
    /// describe yet. Also refuses what the Gerber export refuses, a board in more than one piece,
    /// a board whose parts no longer match the schematic, whose bill of materials would be wrong,
    /// and duplicate references in the exported bill of materials or placements.
    fn ipc2581(self, variant: Option<&assembly::variants::Variant>) -> Result<Export, CommandError> {
        let project = self.project();
        if self.setup().is_some_and(|setup| setup.has_metal_base()) {
            return Err(CommandError::Unavailable("IPC-2581 export does not yet support a metal-base stackup.".into()));
        }
        assembly::unsynchronized(project)?;
        // The drill layers below cross the whole board, so they cannot hold a blind or buried hole.
        self.require_through_vias("IPC-2581 export").map_err(CommandError::Unavailable)?;
        let mut plots = Vec::new();
        let fabrication = self
            .plotted_fabrication(Selection::default(), super::Build { variant, ..Default::default() }, Some(&mut plots))
            .map_err(CommandError::Unavailable)?;
        let frame = fabrication.origin.frame();
        let profile = self.one_piece(frame).map_err(CommandError::Unavailable)?;
        let tables = Tables::new(project, variant)?;
        tables.check_assembly_references()?;
        let rows = tables.bom_rows();
        let mut findings = Vec::new();

        let mut layer_names = Names::default();
        let mut sheet = Sheet {
            view: self,
            frame,
            references: BTreeMap::new(),
            components: Vec::new(),
            packages: Vec::new(),
            nets: BTreeMap::new(),
            copper: Vec::new(),
            fitted: tables.fitted_parts(),
        };
        sheet.place(&mut findings)?;
        sheet.name_nets(&plots, &mut findings);
        let catalog = self.layers();
        let setup = self.setup().ok_or_else(|| CommandError::Unavailable("Initialize the board setup before exporting.".into()))?;
        for (id, name) in
            setup.copper_stack().filter_map(|copper| catalog.iter().find(|layer| layer.id == copper.layer)).map(|layer| (layer.id, &layer.name))
        {
            let written = layer_names.allocate(name, "Copper");
            renamed(&mut findings, "layer", name, &written);
            sheet.copper.push((id, written));
        }
        // Every plot with its written layer name, in plotting order.
        let surfaces: Vec<_> = plots
            .iter()
            .map(|plot| {
                let (purpose, side, fallback) = match plot.surface {
                    Surface::Copper(id) => {
                        return sheet.copper.iter().find(|(copper, _)| *copper == id).map_or_else(String::new, |(_, name)| name.clone());
                    }
                    Surface::Mask(side) => (LayerPurpose::Mask, side, "Solder Mask"),
                    Surface::Paste(side) => (LayerPurpose::Paste, side, "Solder Paste"),
                    Surface::Adhesive(side) => (LayerPurpose::Adhesive, side, "Adhesive"),
                    Surface::Silkscreen(side) => (LayerPurpose::Silkscreen, side, "Silkscreen"),
                };
                let face = if side == Side::Front { "Top" } else { "Bottom" };
                let authored = catalog.iter().find(|layer| layer.purpose == purpose && layer.side == Some(side)).map(|layer| layer.name.as_str());
                let written = layer_names.allocate(authored.unwrap_or_default(), &format!("{face} {fallback}"));
                if let Some(authored) = authored {
                    renamed(&mut findings, "layer", authored, &written);
                }
                written
            })
            .collect();
        let dielectrics: Vec<_> = (1..setup.stackup().strata.iter().filter(|stratum| matches!(stratum, Stratum::Dielectric { .. })).count() + 1)
            .map(|index| layer_names.allocate(&format!("Dielectric {index}"), "Dielectric"))
            .collect();
        let drill_layer = layer_names.allocate("Drill", "Drill");
        // `layerOrGroupRef` points at layers and groups alike, so the group needs a name no layer has.
        let group = layer_names.allocate("Laminate", "Laminate");

        let stem = match variant {
            Some(variant) => format!("{}-{}-{}", file_part(&project.name), file_part(self.name()), file_part(&variant.name)),
            None => format!("{}-{}", file_part(&project.name), file_part(self.name())),
        };
        let step = file_part(self.name());
        let packages = project.effective_package_assignments().into_iter().map(|(part, assignment)| (part, assignment.key())).collect();
        let lines = bom_lines(&rows, &packages);
        let numbers = PartNumbers::new(lines, &mut findings);
        let has_bom = !rows.is_empty() || !sheet.components.is_empty();
        let bom_name = format!("{stem}-BOM");

        let mut xml = Xml { text: "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n".into(), ..Xml::default() };
        xml.open("IPC-2581", &[("revision", "C"), ("xmlns", NAMESPACE)]);
        xml.open("Content", &[("roleRef", "Owner")]);
        xml.empty("FunctionMode", &[("mode", if has_bom { "ASSEMBLY" } else { "FABRICATION" })]);
        xml.empty("StepRef", &[("name", &step)]);
        for name in surfaces.iter().chain(&dielectrics).chain(std::iter::once(&drill_layer)) {
            xml.empty("LayerRef", &[("name", name)]);
        }
        if has_bom {
            xml.empty("BomRef", &[("name", &bom_name)]);
        }
        xml.close();
        xml.open("LogisticHeader", &[]);
        xml.empty("Role", &[("id", "Owner"), ("roleFunction", "SENDER")]);
        xml.empty("Enterprise", &[("id", "UNKNOWN"), ("code", "NONE")]);
        xml.empty("Person", &[("name", "UNKNOWN"), ("enterpriseRef", "UNKNOWN"), ("roleRef", "Owner")]);
        xml.close();
        xml.open("HistoryRecord", &[("number", "1"), ("origination", NO_TIME), ("software", "PCBcraft"), ("lastChange", NO_TIME)]);
        xml.open("FileRevision", &[("fileRevisionId", "1"), ("comment", ""), ("label", "")]);
        xml.open("SoftwarePackage", &[("name", "PCBcraft"), ("vendor", "PCBcraft"), ("revision", env!("CARGO_PKG_VERSION"))]);
        xml.empty("Certification", &[("certificationStatus", "SELFTEST")]);
        for _ in 0..3 {
            xml.close();
        }
        let bom_lines = if has_bom { sheet.bom(&mut xml, &bom_name, &step, &stem, &numbers, &mut findings) } else { 0 };
        xml.open("Ecad", &[("name", &qualified(&project.name, "Board"))]);
        xml.open("CadHeader", &[("units", "MILLIMETER")]);
        let specs = sheet.specs(&mut xml, &dielectrics);
        xml.close();
        xml.open("CadData", &[]);
        sheet.layers(&mut xml, &plots, &surfaces, &dielectrics, &drill_layer);
        sheet.stackup(&mut xml, &group, &dielectrics, &specs, &mut findings);
        xml.open("Step", &[("name", &step), ("type", "BOARD")]);
        xml.empty("Datum", &[("x", "0.000000"), ("y", "0.000000")]);
        xml.profile(&profile);
        for package in &sheet.packages {
            package.write(&mut xml);
        }
        sheet.components(&mut xml, &numbers);
        let logical = sheet.logical_nets(&mut xml, &plots);
        for (plot, name) in plots.iter().zip(&surfaces) {
            sheet.layer_feature(&mut xml, plot, name);
        }
        let holes = sheet.drills(&mut xml, &drill_layer);
        for _ in 0..4 {
            xml.close();
        }
        sheet.left_out(&plots, &mut findings);
        let counts = json!({"layers":surfaces.len() + dielectrics.len() + 1,"components":sheet.components.len(),"packages":sheet.packages.len(),
            "nets":logical,"holes":holes,"bom_lines":bom_lines});
        Ok(Export {
            file: Output { name: format!("{stem}.xml"), contents: xml.text },
            origin: fabrication.origin.record().map_err(CommandError::Unavailable)?,
            findings,
            counts,
        })
    }

    /// The board material as one outline with its cut-outs, in output coordinates.
    fn one_piece(self, frame: Frame) -> Result<Area, String> {
        let outline = self.outline_edges();
        let boundaries = match outline.long_boundaries()? {
            Some(boundaries) => boundaries,
            None => outline.closed_material()?.0.boundaries().map_err(|error| error.to_string())?,
        };
        let [boundary] = boundaries.as_slice() else {
            return Err(format!(
                "The Board Outline makes {} separate pieces. IPC-2581 describes one board; export one piece at a time.",
                boundaries.len()
            ));
        };
        Area::new(boundary, frame, &mut Stats::default()).map_err(Into::into)
    }
}

/// BOM rows that order the same part, in row order. Component rows with the same cells but
/// different `packages` stay apart: two footprints can share a name, and each line states one pin
/// count. Attached `bom_only` rows ignore their owners' packages and group by cells alone.
fn bom_lines<'r>(rows: &'r [BomRow], packages: &BTreeMap<u64, Key>) -> Vec<Vec<&'r BomRow>> {
    let mut lines: Vec<Vec<&BomRow>> = Vec::new();
    let mut index = BTreeMap::new();
    for row in rows {
        let package = if row.bom_only { None } else { packages.get(&row.ordinal) };
        let line = *index.entry((&row.cells, package)).or_insert_with(|| {
            lines.push(Vec::new());
            lines.len() - 1
        });
        lines[line].push(row);
    }
    lines
}

/// The ID of every part in the file, shared by the bill of materials and the placements.
struct PartNumbers<'a> {
    /// The lines of the bill of materials, each with its ID.
    lines: Vec<(String, Vec<&'a BomRow>)>,
    /// The ID of the entry that lists the placed parts outside the bill of materials.
    excluded: String,
    /// The line of each schematic part in the bill of materials, by its ordinal.
    line_of: BTreeMap<u64, usize>,
}

impl<'a> PartNumbers<'a> {
    /// Name each line by its MPN, or by its value and footprint without one. A name the format
    /// cannot hold is changed, and a taken one gets a suffix; both are added to `findings`.
    /// Attached `bom_only` rows receive their own line IDs but are omitted from `line_of` so they
    /// never map their owner's placement ordinal to an attachment line.
    fn new(lines: Vec<Vec<&'a BomRow>>, findings: &mut Vec<Value>) -> Self {
        let mut names = Names::default();
        let mut line_of = BTreeMap::new();
        let mut numbers = Vec::with_capacity(lines.len());
        for (index, line) in lines.into_iter().enumerate() {
            let cell =
                |header: &str| line.first().and_then(|row| row.cells.iter().find(|(name, _)| name == header)).map_or("", |(_, value)| value.as_str());
            let wanted = if cell("MPN").is_empty() { format!("{} {}", cell("Value"), cell("Footprint")) } else { cell("MPN").to_owned() };
            line_of.extend(line.iter().filter(|row| !row.bom_only).map(|row| (row.ordinal, index)));
            let number = names.allocate(wanted.trim(), "Part");
            // A line without an MPN, value or footprint has no name of its own to change.
            if !wanted.trim().is_empty() {
                renamed(findings, "part", wanted.trim(), &number);
            }
            numbers.push((number, line));
        }
        Self { lines: numbers, excluded: names.allocate("Not in the bill of materials", "Part"), line_of }
    }

    /// The ID of the bill of materials entry that lists the part with this ordinal.
    fn of(&self, ordinal: u64) -> &str {
        self.line_of.get(&ordinal).and_then(|&line| self.lines.get(line)).map_or(&self.excluded, |(number, _)| number)
    }
}

impl<'a> Sheet<'a> {
    /// Collect every placed part with its package. Board-only footprints are no components; their
    /// copper, openings and holes are still drawn.
    fn place(&mut self, findings: &mut Vec<Value>) -> Result<(), CommandError> {
        let project = self.view.project();
        let (mut names, mut package_names) = (Names::default(), Names::default());
        let mut packages = BTreeMap::new();
        let (mut board_only, mut undefined) = (0, 0);
        for placement in project.board.footprints() {
            if placement.schematic_owner().is_none() {
                board_only += 1;
                continue;
            }
            let Some(definition) = project.board.definition_for(placement) else {
                undefined += 1;
                continue;
            };
            let reference = placement.reference_on(project).unwrap_or_default();
            if self.references.contains_key(reference) {
                return Err(CommandError::Unavailable(format!("Two placed parts use the reference {reference:?}. Give each part its own.")));
            }
            let written = names.allocate(reference, "Part");
            renamed(findings, "reference", reference, &written);
            self.references.insert(reference.to_owned(), written.clone());
            // A part whose pads were changed on the board gets a package of its own, so its pins
            // describe the copper it is placed on; the others share one per definition revision.
            let own = (!placement.pad_overrides.is_empty()).then_some(reference);
            let package = *packages.entry((&definition.library, &definition.id, definition.revision, own)).or_insert_with(|| {
                let wanted = own.map_or_else(|| definition.name.clone(), |reference| format!("{} ({reference})", definition.name));
                let name = package_names.allocate(&wanted, "Package");
                renamed(findings, "package", &wanted, &name);
                let pads = definition.pads.iter().map(|pad| placement.pad_overrides.get(&pad.number).unwrap_or(pad)).collect();
                self.packages.push(Package { name, definition, pads });
                self.packages.len() - 1
            });
            self.components.push(Component { reference: written, placement, package });
        }
        note(
            findings,
            "board_only_footprint",
            board_only,
            format!("{board_only} footprints without a schematic part are drawn but not listed as components."),
        );
        note(findings, "undefined_footprint", undefined, format!("{undefined} parts without a footprint definition are not listed as components."));
        Ok(())
    }

    /// Give every net that has copper a name of its own.
    fn name_nets(&mut self, plots: &[Plot], findings: &mut Vec<Value>) {
        let mut names = Names::default();
        let wanted: BTreeSet<_> =
            plots.iter().flat_map(|plot| &plot.items).filter_map(|item| item.owner.net.as_deref()).filter(|net| !net.is_empty()).collect();
        for net in wanted {
            let written = names.allocate(net, "Net");
            renamed(findings, "net", net, &written);
            self.nets.insert(net.to_owned(), written);
        }
    }

    /// The written reference and pin of an item, when its pin belongs to a listed component.
    fn pin<'i>(&'i self, item: &'i Item) -> Option<(&'i str, &'i str)> {
        let (reference, pin) = item.owner.component.as_ref()?;
        let pin = pin.as_deref().filter(|pin| !pin.is_empty())?;
        Some((self.references.get(reference)?, pin))
    }

    /// Write the bill of materials: one line per group (summing each fitted row's stored
    /// `quantity`), then the placed parts it excludes, which the format still needs listed.
    /// Attached `bom_only` lines use category `MECHANICAL`, omit `pinCount`, allocate
    /// `<reference>-BOM` references without claiming their owner's placement, and are excluded
    /// from `unplaced_part` counts. Returns the number of lines.
    fn bom(&self, xml: &mut Xml, name: &str, step: &str, assembly: &str, numbers: &PartNumbers<'_>, findings: &mut Vec<Value>) -> usize {
        let placed: BTreeMap<_, _> = self.components.iter().map(|component| (component.placement.component, component)).collect();
        // Parts of the BOM without a placement still need a reference of their own.
        let mut names = Names { used: self.references.values().cloned().collect(), ..Names::default() };
        xml.open("Bom", &[("name", name)]);
        xml.open("BomHeader", &[("assembly", assembly), ("revision", "")]);
        xml.empty("StepRef", &[("name", step)]);
        xml.close();
        let mut listed = BTreeSet::new();
        let mut unplaced = 0;
        for (number, line) in &numbers.lines {
            let Some(first) = line.first() else { continue };
            let cell = |header: &str| first.cells.iter().find(|(name, _)| name == header).map_or("", |(_, value)| value.as_str());
            let quantity = line.iter().filter(|row| row.fitted).map(|row| row.quantity as u64).sum::<u64>().to_string();
            let category = if first.bom_only { "MECHANICAL" } else { "ELECTRICAL" };
            let mut attributes = vec![("OEMDesignNumberRef", number.clone()), ("quantity", quantity)];
            if !first.bom_only
                && let Some(component) = placed.get(&first.ordinal)
            {
                attributes.push(("pinCount", self.packages[component.package].pads.len().to_string()));
            }
            attributes.push(("category", category.into()));
            if !cell("Description").is_empty() {
                attributes.push(("description", cell("Description").to_owned()));
            }
            xml.open("BomItem", &attributes.iter().map(|(name, value)| (*name, value.as_str())).collect::<Vec<_>>());
            for row in line {
                let populate = row.fitted.to_string();
                if row.bom_only {
                    // Identify the attachment without claiming its owner's package or placement.
                    let written = names.allocate(&format!("{}-BOM", row.reference), "Part");
                    xml.empty("RefDes", &[("name", &written), ("populate", &populate)]);
                } else if let Some(component) = placed.get(&row.ordinal) {
                    listed.insert(row.ordinal);
                    self.ref_des(xml, component, &populate);
                } else {
                    unplaced += 1;
                    let written = names.allocate(&row.reference, "Part");
                    renamed(findings, "reference", &row.reference, &written);
                    xml.empty("RefDes", &[("name", &written), ("populate", &populate)]);
                }
            }
            xml.open("Characteristics", &[("category", category)]);
            for (header, value) in first.cells.iter().filter(|(header, value)| !value.is_empty() && header != "Description") {
                textual(xml, header, value);
            }
            xml.close();
            xml.close();
        }
        let excluded: Vec<_> = self.components.iter().filter(|component| !listed.contains(&component.placement.component)).collect();
        if !excluded.is_empty() {
            xml.open("BomItem", &[("OEMDesignNumberRef", &numbers.excluded), ("quantity", "0"), ("category", "MECHANICAL")]);
            for component in &excluded {
                // Left out of the order, which says nothing about fitting it.
                self.ref_des(xml, component, &self.fitted.contains(&component.placement.component).to_string());
            }
            xml.empty("Characteristics", &[("category", "MECHANICAL")]);
            xml.close();
        }
        xml.close();
        note(findings, "unplaced_part", unplaced, format!("{unplaced} parts of the bill of materials are not placed on the board."));
        let count = excluded.len();
        note(
            findings,
            "excluded_from_bom",
            count,
            format!("{count} placed parts are excluded from the bill of materials and are listed with quantity 0."),
        );
        numbers.lines.len() + usize::from(count > 0)
    }

    /// The BOM entry of one placed part.
    fn ref_des(&self, xml: &mut Xml, component: &Component<'_>, populate: &str) {
        let layer = self.outer(component.placement.bottom);
        let package = &self.packages[component.package].name;
        xml.empty("RefDes", &[("name", &component.reference), ("packageRef", package), ("populate", populate), ("layerRef", layer)]);
    }

    /// The name of the top or bottom copper layer.
    fn outer(&self, bottom: bool) -> &str {
        let layer = if bottom { self.copper.last() } else { self.copper.first() };
        layer.map_or("", |(_, name)| name)
    }

    /// Write what is known about each stackup material. Returns the spec name of each stratum.
    fn specs(&self, xml: &mut Xml, dielectrics: &[String]) -> Vec<Option<String>> {
        let Some(setup) = self.view.setup() else { return Vec::new() };
        let mut dielectrics = dielectrics.iter();
        let mut copper = self.copper.iter();
        let mut specs = Vec::new();
        for stratum in &setup.stackup().strata {
            let (layer, weight) = match stratum {
                Stratum::Copper { base_copper, .. } => (copper.next().map(|(_, name)| name), base_copper.and_then(|foil| foil.weight_milli_oz)),
                Stratum::Dielectric { .. } => (dielectrics.next(), None),
                Stratum::MetalBase { .. } | Stratum::ThermalDielectric { .. } => (None, None),
            };
            let (kind, facts) = stated_facts(setup, stratum);
            let Some(layer) = layer.filter(|_| !facts.is_empty() || weight.is_some()) else {
                specs.push(None);
                continue;
            };
            xml.open("Spec", &[("name", layer)]);
            if !facts.is_empty() {
                xml.open("General", &[("type", kind)]);
                for fact in &facts {
                    xml.empty("Property", &[("text", fact)]);
                }
                xml.close();
            }
            if let Some(weight) = weight {
                xml.open("Conductor", &[("type", "WEIGHT")]);
                xml.empty("Property", &[("value", &format!("{}.{:03}", weight / 1_000, weight % 1_000)), ("unit", "OZ/SQ-FT")]);
                xml.close();
            }
            xml.close();
            specs.push(Some(layer.clone()));
        }
        specs
    }

    /// Write the layer list, top to bottom, with the hole layer last.
    fn layers(&self, xml: &mut Xml, plots: &[Plot], surfaces: &[String], dielectrics: &[String], drill: &str) {
        let face = |front: bool| {
            let mut named: Vec<_> = plots
                .iter()
                .zip(surfaces)
                .filter_map(|(plot, name)| {
                    let (rank, side, function) = match plot.surface {
                        Surface::Copper(_) => return None,
                        Surface::Adhesive(side) => (0, side, "GLUE"),
                        Surface::Paste(side) => (1, side, "SOLDERPASTE"),
                        Surface::Silkscreen(side) => (2, side, "SILKSCREEN"),
                        Surface::Mask(side) => (3, side, "SOLDERMASK"),
                    };
                    let shown = if front { "TOP" } else { "BOTTOM" };
                    ((side == Side::Front) == front).then_some((if front { rank } else { -rank }, (name, function, shown)))
                })
                .collect();
            named.sort();
            named.into_iter().map(|(_, layer)| layer)
        };
        let strata = self.view.setup().map_or(&[][..], |setup| &setup.stackup().strata);
        let (mut copper, mut dielectrics) = (self.copper.iter().enumerate(), dielectrics.iter());
        let mut stack: Vec<_> = face(true).collect();
        for stratum in strata {
            match stratum {
                Stratum::Copper { role, .. } => {
                    let Some((index, (_, name))) = copper.next() else { continue };
                    let side = match index {
                        0 => "TOP",
                        _ if index + 1 == self.copper.len() => "BOTTOM",
                        _ => "INTERNAL",
                    };
                    let function = match role {
                        Some(CopperRole::Signal) => "SIGNAL",
                        Some(CopperRole::Plane) => "PLANE",
                        Some(CopperRole::Mixed) => "MIXED",
                        None => "CONDUCTOR",
                    };
                    stack.push((name, function, side));
                }
                Stratum::Dielectric { construction, .. } => {
                    let Some(name) = dielectrics.next() else { continue };
                    let function = match construction {
                        Some(Construction::Core { .. }) => "DIELCORE",
                        Some(Construction::Prepreg { .. }) => "DIELPREG",
                        None => "DIELBASE",
                    };
                    stack.push((name, function, "INTERNAL"));
                }
                Stratum::MetalBase { .. } | Stratum::ThermalDielectric { .. } => continue,
            }
        }
        stack.extend(face(false));
        for (name, function, side) in stack {
            xml.empty("Layer", &[("name", name), ("layerFunction", function), ("side", side), ("polarity", "POSITIVE")]);
        }
        xml.open("Layer", &[("name", drill), ("layerFunction", "DRILL"), ("side", "ALL"), ("polarity", "POSITIVE")]);
        xml.empty("Span", &[("fromLayer", self.outer(false)), ("toLayer", self.outer(true))]);
        xml.close();
    }

    /// Write the copper and dielectric build. The format has no way to leave a thickness out, so
    /// an unknown one is written as zero and reported, and so is the build that contains it. `group` must differ from every layer name.
    fn stackup(&self, xml: &mut Xml, group: &str, dielectrics: &[String], specs: &[Option<String>], findings: &mut Vec<Value>) {
        let Some(setup) = self.view.setup() else { return };
        let stackup = setup.stackup();
        let sum: i64 = stackup.strata.iter().filter_map(Stratum::thickness_nm).sum();
        let unknown = stackup.strata.iter().filter(|stratum| stratum.thickness_nm().is_none()).count();
        let build = if unknown == 0 { sum } else { 0 };
        let overall = stackup.finished_thickness_nm.unwrap_or(build);
        let tolerance = length(stackup.finished_thickness_tolerance_nm.unwrap_or(0));
        // A declared finished thickness covers the coatings; a sum of the strata stops at the metal.
        let measured = if stackup.finished_thickness_nm.is_some() { "MASK" } else { "METAL" };
        xml.open(
            "Stackup",
            &[
                ("name", "Stackup"),
                ("overallThickness", &length(overall)),
                ("tolPlus", &tolerance),
                ("tolMinus", &tolerance),
                ("whereMeasured", measured),
                ("stackupStatus", "PROPOSED"),
            ],
        );
        xml.open("StackupGroup", &[("name", group), ("thickness", &length(build)), ("tolPlus", &length(0)), ("tolMinus", &length(0))]);
        let (mut copper, mut dielectrics) = (self.copper.iter(), dielectrics.iter());
        for (index, stratum) in stackup.strata.iter().enumerate() {
            let layer = match stratum {
                Stratum::Copper { .. } => copper.next().map(|(_, name)| name),
                Stratum::Dielectric { .. } => dielectrics.next(),
                Stratum::MetalBase { .. } | Stratum::ThermalDielectric { .. } => None,
            };
            let Some(layer) = layer else { continue };
            let tolerance = length(tolerance_nm(stratum).unwrap_or(0));
            let thickness = length(stratum.thickness_nm().unwrap_or(0));
            let sequence = (index + 1).to_string();
            let attributes = [
                ("layerOrGroupRef", layer.as_str()),
                ("thickness", &thickness),
                ("tolPlus", &tolerance),
                ("tolMinus", &tolerance),
                ("sequence", &sequence),
            ];
            match specs.get(index).and_then(Option::as_ref) {
                Some(spec) => {
                    xml.open("StackupLayer", &attributes);
                    xml.empty("SpecRef", &[("id", spec)]);
                    xml.close();
                }
                None => xml.empty("StackupLayer", &attributes),
            }
        }
        xml.close();
        xml.close();
        note(
            findings,
            "unknown_thickness",
            unknown,
            format!("{unknown} stackup layers have no thickness and are written with 0. Set them in Board Setup."),
        );
        if overall == 0 {
            note(findings, "unknown_board_thickness", 1, "The board has no finished thickness and is written with 0. Set it in Board Setup.".into());
        }
        // Without a thickness there is no tolerance to state either. The board's overall thickness,
        // declared or summed from the strata, is written with the board tolerance alone.
        let loose = stackup.strata.iter().filter(|stratum| stratum.thickness_nm().is_some() && tolerance_nm(stratum).is_none()).count()
            + usize::from(overall != 0 && stackup.finished_thickness_tolerance_nm.is_none());
        note(findings, "unknown_tolerance", loose, format!("{loose} thicknesses have no tolerance in Board Setup and are written with 0."));
        if let Some(minimum) = stackup.declared_minimum_thickness_nm {
            note(
                findings,
                "minimum_thickness",
                1,
                format!("The declared minimum board thickness, {} mm, is not written. Send it with the order.", length(minimum)),
            );
        }
        let characterized = characterized_materials(setup);
        note(
            findings,
            "material_properties",
            characterized.len(),
            format!(
                "The recorded properties of {}, such as Dk, Df and Tg, are not written. Send them with the order.",
                characterized.iter().map(|material| material.name.as_str()).collect::<Vec<_>>().join(", ")
            ),
        );
        let masks: Vec<_> = [("top", &stackup.front_solder_mask), ("bottom", &stackup.back_solder_mask)]
            .into_iter()
            .filter_map(|(side, mask)| mask.as_ref().map(|_| side))
            .collect();
        note(
            findings,
            "solder_mask_build",
            masks.len(),
            format!("The thickness and material of the {} solder mask are not written. Send them with the order.", masks.join(" and ")),
        );
    }

    /// Write the placed parts. Each has the ID of the bill of materials entry that lists it.
    fn components(&self, xml: &mut Xml, numbers: &PartNumbers<'_>) {
        for component in &self.components {
            let (placement, package) = (component.placement, &self.packages[component.package]);
            let mount = if package.pads.is_empty() {
                "OTHER"
            } else if package.pads.iter().any(|pad| pad.drill_nm.is_some() || pad.plated_slot.is_some()) {
                "THMT"
            } else {
                "SMT"
            };
            xml.open(
                "Component",
                &[
                    ("refDes", &component.reference),
                    ("packageRef", &package.name),
                    ("part", numbers.of(placement.component)),
                    ("layerRef", self.outer(placement.bottom)),
                    ("mountType", mount),
                ],
            );
            // The board mirrors a bottom part and then turns it; this format turns it first.
            let turn = placement.rotation % 360;
            let rotation = if placement.bottom { (360 - turn) % 360 } else { turn };
            if rotation != 0 || placement.bottom {
                xml.empty("Xform", &[("rotation", &rotation.to_string()), ("mirror", if placement.bottom { "true" } else { "false" })]);
            }
            let at = self.frame.to_output(placement.point(Point { x_nm: 0, y_nm: 0 }));
            xml.location((at.x_nm, at.y_nm));
            xml.close();
        }
    }

    /// Write the component pins each net connects. Returns the number of nets written.
    fn logical_nets(&self, xml: &mut Xml, plots: &[Plot]) -> usize {
        let mut nets: BTreeMap<&str, BTreeSet<(&str, &str)>> = BTreeMap::new();
        for item in plots.iter().filter(|plot| matches!(plot.surface, Surface::Copper(_))).flat_map(|plot| &plot.items) {
            if let (Some(net), Some(pin)) = (item.owner.net.as_ref().and_then(|net| self.nets.get(net)), self.pin(item)) {
                nets.entry(net).or_default().insert(pin);
            }
        }
        for (net, pins) in &nets {
            xml.open("LogicalNet", &[("name", net)]);
            for (reference, pin) in pins {
                xml.empty("PinRef", &[("componentRef", reference), ("pin", pin)]);
            }
            xml.close();
        }
        nets.len()
    }

    /// Write what one layer draws. Neighbouring shapes with the same net and use share a set.
    fn layer_feature(&self, xml: &mut Xml, plot: &Plot, layer: &str) {
        let mut set: Option<Vec<(&str, &str)>> = None;
        for item in plot.items.iter().filter(|item| drawn(&item.ink)) {
            if set.is_none() {
                xml.open("LayerFeature", &[("layerRef", layer)]);
            }
            let mut attributes = Vec::new();
            if let Some(net) = item.owner.net.as_ref().and_then(|net| self.nets.get(net)) {
                attributes.push(("net", net.as_str()));
            }
            if item.function == Some(ApertureFunction::ViaPad) {
                attributes.push(("padUsage", "VIA"));
            }
            if item.function == Some(ApertureFunction::EtchedComponent)
                && let Some(reference) = item.owner.component.as_ref().and_then(|(reference, _)| self.references.get(reference))
            {
                attributes.push(("componentRef", reference));
            }
            if set.as_ref() != Some(&attributes) {
                if set.is_some() {
                    xml.close();
                }
                xml.open("Set", &attributes);
                set = Some(attributes);
            }
            // A pad drawn with a swept tool carries no aperture function, but it has a pin.
            let pad = matches!(item.function, Some(ApertureFunction::SmdPad | ApertureFunction::ThroughHolePad | ApertureFunction::ViaPad));
            if pad || self.pin(item).is_some() {
                xml.pad(&item.ink, self.pin(item));
            } else {
                xml.feature(&item.ink);
            }
        }
        if set.is_some() {
            xml.close();
            xml.close();
        }
    }

    /// Write every hole and slot with its finished size. Returns how many there are.
    fn drills(&self, xml: &mut Xml, layer: &str) -> usize {
        let view = self.view;
        let mut holes: Vec<(Point, i64, &str)> = Vec::new();
        let mut slots: Vec<(ResolvedPlatedSlot, &str)> = Vec::new();
        for via in view.vias() {
            let capped = view.via_protection(via) == Some(ViaProtection::FilledCapped);
            holes.push((via.at, via.drill_nm, if capped { "VIA_CAPPED" } else { "VIA" }));
        }
        for footprint in view.footprints() {
            for pad in &footprint.pads {
                holes.extend(pad.drill_nm.map(|drill| (pad.center, drill, "PLATED")));
                slots.extend(pad.plated_slot.map(|slot| (slot, "PLATED")));
            }
            holes.extend(footprint.non_plated_holes.iter().map(|hole| (hole.center, hole.diameter_nm, "NONPLATED")));
            slots.extend(footprint.mechanical_slots.iter().map(|slot| (*slot, "NONPLATED")));
        }
        if holes.is_empty() && slots.is_empty() {
            return 0;
        }
        xml.open("LayerFeature", &[("layerRef", layer)]);
        xml.open("Set", &[]);
        for (index, (at, drill, plating)) in holes.iter().enumerate() {
            let at = self.frame.to_output(*at);
            xml.empty(
                "Hole",
                &[
                    ("name", &format!("H{}", index + 1)),
                    ("diameter", &tool(*drill)),
                    ("platingStatus", plating),
                    ("plusTol", "0.000"),
                    ("minusTol", "0.000"),
                    ("x", &length(at.x_nm)),
                    ("y", &length(at.y_nm)),
                ],
            );
        }
        for (index, (slot, plating)) in slots.iter().enumerate() {
            let ends = slot.cap_centres().map(|end| self.frame.to_output(end)).map(|end| (end.x_nm, end.y_nm));
            let at = middle(ends.iter().copied());
            let name = format!("S{}", index + 1);
            xml.open("SlotCavity", &[("name", &name), ("platingStatus", plating), ("plusTol", "0.000"), ("minusTol", "0.000")]);
            xml.location(at);
            if ends[0] == ends[1] {
                xml.empty("Circle", &[("diameter", &tool(slot.width_nm()))]);
            } else {
                xml.contour(&grown(&ends, written_drill_nm(slot.width_nm())), &[], at);
            }
            xml.close();
        }
        xml.close();
        xml.close();
        holes.len() + slots.len()
    }

    /// Report what the board states and the file does not.
    fn left_out(&self, plots: &[Plot], findings: &mut Vec<Value>) {
        let routed = |item: &&Item| {
            let conductor = matches!(item.function, Some(ApertureFunction::Conductor | ApertureFunction::ViaPad));
            conductor && item.owner.net.is_none()
        };
        let unnamed = plots.iter().filter(|plot| matches!(plot.surface, Surface::Copper(_))).flat_map(|plot| &plot.items).filter(routed).count();
        note(
            findings,
            "copper_without_net",
            unnamed,
            format!(
                "{unnamed} copper features are written without a net, counting a via once on each layer: the net is ambiguous, or the board has circular tracks."
            ),
        );
        let protected =
            self.view.vias().iter().filter(|via| !matches!(self.view.via_protection(via), None | Some(ViaProtection::FilledCapped))).count();
        note(
            findings,
            "via_protection",
            protected,
            format!("The protection of {protected} vias is drawn in the solder mask but not stated. Send the via protection schedule too."),
        );
        let marked = self.view.vias().iter().filter(|via| !via.test_points.is_empty()).count()
            + self.view.project().board.footprints().iter().map(|footprint| footprint.test_points.len()).sum::<usize>();
        note(
            findings,
            "test_points",
            marked,
            format!("{marked} pads and vias are marked as test points, which the file does not say. Send them separately."),
        );
        let machined = self.view.machined_recesses_for(None).count();
        note(
            findings,
            "post_machining",
            machined,
            format!("{machined} counterbores and countersinks are not written. Send the machining schedules too."),
        );
    }
}

/// What Board Setup states about a stratum besides the values the format has fields for, as texts
/// with the specification type they belong to.
fn stated_facts(setup: &BoardSetup, stratum: &Stratum) -> (&'static str, Vec<String>) {
    let short = |nm: i64| format!("{} mm", trimmed(&length(nm)));
    let (construction, label) = match stratum {
        Stratum::Copper { base_copper, thickness_basis, .. } => {
            let foil = base_copper.and_then(|foil| foil.thickness_nm).map(|nm| format!("Base foil thickness {}", short(nm)));
            let least = (*thickness_basis == Some(ThicknessBasis::Minimum)).then(|| "The finished thickness is a minimum".to_owned());
            let weight = base_copper.and_then(|foil| foil.weight_milli_oz);
            let weight = weight.map(|weight| format!("Base foil weight {} oz/ft²", trimmed(&format!("{}.{:03}", weight / 1000, weight % 1000))));
            return ("INSTRUCTION", foil.into_iter().chain(weight).chain(least).collect());
        }
        Stratum::Dielectric { material, construction, .. } => (construction, material.clone()),
        Stratum::MetalBase { .. } | Stratum::ThermalDielectric { .. } => return ("INSTRUCTION", Vec::new()),
    };
    let named = |wanted: &Option<MaterialRef>| {
        let known = setup.materials().iter().find(|known| Some(known.reference()) == *wanted)?;
        Some(
            [Some(&known.name), known.family.as_ref(), known.manufacturer.as_ref(), known.product.as_ref()]
                .into_iter()
                .flatten()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        )
    };
    let glass = |style: &Option<String>| style.as_ref().map(|style| format!("glass {style}"));
    let join = |facts: Vec<Option<String>>| facts.into_iter().flatten().collect::<Vec<_>>().join(", ");
    let built = match construction {
        None => Vec::new(),
        Some(Construction::Core { material, glass_construction }) => vec![join(vec![named(material), glass(glass_construction)])],
        Some(Construction::Prepreg { plies }) => plies
            .iter()
            .enumerate()
            .map(|(index, ply)| {
                let resin = ply.resin_content_ppm.map(|ppm| format!("resin {}%", trimmed(&format!("{}.{:04}", ppm / 10_000, ppm % 10_000))));
                let facts = join(vec![named(&ply.material), glass(&ply.glass_style), resin, ply.nominal_thickness_nm.map(short)]);
                format!("Ply {}: {}", index + 1, if facts.is_empty() { "not specified" } else { &facts })
            })
            .collect(),
    };
    ("MATERIAL", label.into_iter().chain(built).filter(|fact| !fact.is_empty()).collect())
}

/// The materials of the stackup's cores and plies with recorded properties. Each value is valid
/// for its own frequency, axis or temperature, so none is written as a plain value.
fn characterized_materials(setup: &BoardSetup) -> Vec<&Material> {
    let used: Vec<_> = setup
        .stackup()
        .strata
        .iter()
        .filter_map(|stratum| if let Stratum::Dielectric { construction, .. } = stratum { construction.as_ref() } else { None })
        .flat_map(|construction| match construction {
            Construction::Core { material, .. } => vec![material],
            Construction::Prepreg { plies } => plies.iter().map(|ply| &ply.material).collect(),
        })
        .filter_map(Option::as_ref)
        .collect();
    let recorded = |material: &&Material| {
        !(material.tg.is_empty()
            && material.dielectric.is_empty()
            && material.thermal_conductivity.is_empty()
            && material.cte.is_empty()
            && material.dielectric_strength.is_empty()
            && material.cti.is_empty())
    };
    setup.materials().iter().filter(|material| used.contains(&&material.reference())).filter(recorded).collect()
}

/// The stated tolerance on a stratum's thickness.
fn tolerance_nm(stratum: &Stratum) -> Option<i64> {
    match stratum {
        Stratum::Copper { thickness_tolerance_nm, .. }
        | Stratum::Dielectric { thickness_tolerance_nm, .. }
        | Stratum::MetalBase { thickness_tolerance_nm, .. }
        | Stratum::ThermalDielectric { thickness_tolerance_nm, .. } => *thickness_tolerance_nm,
    }
}

/// A decimal number without trailing zeros.
fn trimmed(number: &str) -> &str {
    number.trim_end_matches('0').trim_end_matches('.')
}

/// One named text of a BOM line.
fn textual(xml: &mut Xml, name: &str, value: &str) {
    xml.empty("Textual", &[("definitionSource", "PCBcraft"), ("textualCharacteristicName", name), ("textualCharacteristicValue", value)]);
}

impl Package<'_> {
    /// Write the footprint as a package in its own axes, Y up: its body outline and its pins. Pin
    /// one is the pad the footprint's orientation names, else a pad numbered 1 or A1.
    fn write(&self, xml: &mut Xml) {
        let pads = &self.pads;
        let mut names = Names::default();
        let numbers: Vec<_> = pads.iter().map(|pad| names.allocate(&pad.number, "Pad")).collect();
        let authored = self.definition.orientation.as_ref().and_then(|orientation| orientation.pin_1.as_deref());
        let key =
            authored.into_iter().chain(["1", "A1"]).find_map(|key| pads.iter().position(|pad| pad.number == key)).and_then(|at| numbers.get(at));
        let mut attributes = vec![("name", self.name.as_str()), ("type", "OTHER")];
        attributes.extend(key.map(|key| ("pinOne", key.as_str())));
        attributes.push(("pinOneOrientation", "OTHER"));
        xml.open("Package", &attributes);
        xml.open("Outline", &[]);
        xml.open("Polygon", &[]);
        xml.steps(&self.outline(), (0, 0));
        xml.close();
        xml.line_desc(0);
        xml.close();
        for (pad, number) in pads.iter().zip(&numbers) {
            let through = pad.drill_nm.is_some() || pad.plated_slot.is_some();
            xml.open("Pin", &[("number", number), ("type", if through { "THRU" } else { "SURFACE" }), ("electricalType", "ELECTRICAL")]);
            // A high oval is written as a wide one turned by 90 degrees, as the format asks.
            let turned = pad.shape == PadShape::Oval && pad.height_nm > pad.width_nm;
            let rotation = (pad.rotation + if turned { 90 } else { 0 }) % 360;
            if rotation != 0 {
                xml.empty("Xform", &[("rotation", &rotation.to_string())]);
            }
            xml.location((pad.center.x_nm, -pad.center.y_nm));
            let [width_nm, height_nm] = if turned { [pad.height_nm, pad.width_nm] } else { [pad.width_nm, pad.height_nm] };
            let size = [("width", length(width_nm)), ("height", length(height_nm))];
            let size = [(size[0].0, size[0].1.as_str()), (size[1].0, size[1].1.as_str())];
            match pad.shape {
                PadShape::Circle => xml.empty("Circle", &[("diameter", size[0].1)]),
                PadShape::Oval => xml.empty("Oval", &size),
                _ => xml.empty("RectCenter", &size),
            }
            xml.close();
        }
        xml.close();
    }

    /// The largest closed body outline the footprint draws, else its courtyard, else the box
    /// around its pads.
    fn outline(&self) -> Loop {
        let drawn = |purpose: GraphicPurpose| {
            let boxes = self.definition.graphics.iter().filter(move |rect| rect.purpose == purpose).map(|rect| {
                let (w, h) = (rect.width_nm as f64 / 2., rect.height_nm as f64 / 2.);
                let (sin, cos) = f64::from(rect.rotation).to_radians().sin_cos();
                [(-w, -h), (w, -h), (w, h), (-w, h)]
                    .map(|(x, y)| (rect.center.x_nm + (x * cos - y * sin).round() as i64, -rect.center.y_nm + (x * sin + y * cos).round() as i64))
                    .to_vec()
            });
            let artwork = self.definition.artwork.iter().filter(move |artwork| artwork.purpose == purpose && artwork.graphic.closed());
            let paths = artwork.flat_map(|artwork| artwork.graphic.paths()).map(|path| path.iter().map(|point| (point.x_nm, -point.y_nm)).collect());
            let span = |points: &Vec<Vertex>| {
                let range = |values: &mut dyn Iterator<Item = i64>| {
                    let (low, high) = values.fold((i64::MAX, i64::MIN), |(low, high), value| (low.min(value), high.max(value)));
                    i128::from(high.saturating_sub(low).max(0))
                };
                range(&mut points.iter().map(|point| point.0)) * range(&mut points.iter().map(|point| point.1))
            };
            boxes.chain(paths).filter(|points: &Vec<Vertex>| span(points) > 0).max_by_key(span)
        };
        let mut points = drawn(GraphicPurpose::Fabrication).or_else(|| drawn(GraphicPurpose::Courtyard)).unwrap_or_else(|| {
            let mut bounds = [-EMPTY_PACKAGE_NM, -EMPTY_PACKAGE_NM, EMPTY_PACKAGE_NM, EMPTY_PACKAGE_NM];
            for (index, pad) in self.pads.iter().enumerate() {
                let reach = (pad.width_nm as f64).hypot(pad.height_nm as f64);
                let (sin, cos) = f64::from(pad.rotation).to_radians().sin_cos();
                let (w, h) = (pad.width_nm as f64 / 2., pad.height_nm as f64 / 2.);
                let [x, y] = [(w * cos).abs() + (h * sin).abs(), (w * sin).abs() + (h * cos).abs()].map(|half| half.min(reach).round() as i64);
                let (cx, cy) = (pad.center.x_nm, -pad.center.y_nm);
                let own = [cx - x, cy - y, cx + x, cy + y];
                bounds = if index == 0 { own } else { [bounds[0].min(own[0]), bounds[1].min(own[1]), bounds[2].max(own[2]), bounds[3].max(own[3])] };
            }
            let [x0, y0, x1, y1] = bounds;
            vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
        });
        if points.len() > 1 && points.first() == points.last() {
            points.pop();
        }
        points.into_iter().map(|point| (point, None)).collect()
    }
}

impl Session {
    /// Answer [`EXPORT_IPC2581`] for the addressed board, as Base or the named `variant` builds it:
    /// the file, its origin-independent counts and the findings. A read-only session pours a
    /// missing zone fill first, as the Gerber export does. Edits nothing.
    ///
    /// # Errors
    ///
    /// Fails when no project is open, the board or variant is unknown, or the board cannot be
    /// written.
    pub(crate) fn ipc2581_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let variant = project.selected_variant(params)?;
        self.pour_missing_fill(view, Selection::default())?;
        let Export { file, origin, findings, counts } = view.ipc2581(variant)?;
        Ok(json!({"revision":self.revision(),"ipc2581":{"board":target.board,"origin":origin,"files":[file],"counts":counts,"findings":findings}}))
    }
}
