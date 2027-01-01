//! Fabrication outputs: Gerber X2 layers and Excellon drill files, written from one board
//! snapshot with deterministic content.
//!
//! Each copper layer, the top and bottom solder mask, paste and silkscreen, and the
//! Board Outline get one Gerber file in millimeters with nanometer resolution (format 4.6).
//! Plated holes (vias and through-hole pads) go in one Excellon file. Circular non-plated
//! footprint holes and non-plated slots, when present, go in a separate non-plated Excellon file. Each drill file
//! names its content in XNC standard-comment file attributes (`Plated,1,N,PTH` or
//! `NonPlated,1,N,NPTH` over all N copper layers). A drill chart lists every tool of those
//! files with its hole count, from the same hole census. An outline view gives the closed
//! outline contours and the board's overall dimensions. Every coordinate
//! is written in the board's output frame: measured from its placement origin with Y up, seen
//! from the top.
//! Openings use the pad exporter without process expansion: mask includes pads on the outer
//! copper layer, while paste excludes through-hole pads. Rounded pad macros use circular
//! primitives; exceptional snapped contours and obround strokes retain their existing fallbacks.
//! Vias receive no automatic mask opening unless their stated protection opens that face (open
//! vias and the uncovered face of a one-sided tent), at the via pad diameter; authored mask
//! artwork can still open any via. A via protection schedule lists every via with a stated
//! protection beside the drill files; see [`via_schedule`].
//! Mounting-side pads follow the placement side; silkscreen follows the top or bottom legend.
//! X2 aperture functions describe the emitted features without changing their geometry.
//! Copper object attributes describe intended nets and component pins.
//! Circular tracks and curved drawings use native Gerber arcs. Routed net attributes are
//! omitted on boards with circular tracks. Each island of the board's current copper
//! zone fill is a dark region on its copper layer, with its zone's net; see [`pours`] for the
//! contour form and its error bound. Export refuses a board whose pours were removed, are
//! still being poured or failed, rather than writing stale or missing copper.
pub mod drawing;
mod drill_census;
mod drill_chart;
mod file_attributes;
pub mod ipc2581;
mod job;
pub use job::FabricationExportJob;
mod object_attributes;
pub(crate) mod opening_area;
mod opening_report;
mod outline_view;
mod plot;
mod pours;
mod run;
mod test_netlist;
mod via_schedule;
pub(super) use pours::{check_island as check_pour_island, min_width_advice};

pub use self::drill_census::{DrillCensus, DrillCensusEntry};
pub use self::drill_chart::{DrillChart, DrillChartRow};
use self::object_attributes::{NetNames, Object, RoutedNets, RoutedNetsBuilder};
pub use self::outline_view::OutlineView;
pub use self::run::{CapturedRun, DrcFreshness, GeneratedRun, RunRecord};
/// The current UTC time as `YYYY-MM-DDThh:mm:ssZ`, or `None` when the clock has no such time.
pub(crate) fn utc_now() -> Option<String> {
    run::format_utc(web_time::SystemTime::now())
}

use super::track::Via;
use super::{
    arc::{ArcTrack, Direction},
    assembly::variants::Variant,
    definition::{GraphicPurpose, PadShape},
    drawing::Drawing,
    fill::CapturedZoneFill,
    finished_hole::{FinishedHole, Tolerance, exact_mm},
    geometry::ArcEdge,
    origin::{Frame, OriginRecord, Resolved, Source as OriginSource},
    output_recipe::{self, Content, Recipe, Units},
    setup::{Layer, LayerPurpose, Side, Stratum},
    view::{BoardView, PadLand},
    work::yield_unit,
};
use crate::{CommandError, Session, schematic::Point};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    io::Write as _,
};
use uuid::Uuid;

mod part_layers;
pub mod review;

/// Generate the board's fabrication files; returns them without editing anything.
pub const EXPORT_FABRICATION: &str = "pcb.export_fabrication";
/// Report the resolved mask and paste openings for one placed pad and board side.
pub const INSPECT_PAD_OPENINGS: &str = "pcb.inspect_pad_openings";
/// Silkscreen strokes without an authored width use 0.12 mm.
pub(super) const DEFAULT_SILK_NM: i64 = 120_000;
/// The outline is drawn with a thin 0.1 mm line, the conventional profile width.
pub(super) const OUTLINE_NM: i64 = 100_000;
/// Segments per corner for rounded pads that cannot use a macro.
const CORNER_SEGMENTS: usize = 6;
/// Conservative minimum endpoint separation for Gerber arcs (Ucamco 2026.05 §4.7.2).
pub(super) const MIN_ARC_CHORD_NM: i64 = 2_000;
/// Allow 1 nm of radius error when comparing the emitted and authored diameters.
const ROUNDED_DIAMETER_TOLERANCE_NM: u64 = 2;
/// Two coordinates can move toward each other by 1 µm under Gerber §4.14.2.
const OUTLINE_CLEARANCE_NM: i64 = 1_000;
/// A single dimension can vary by ±0.5 µm under Gerber §4.14.2.
const SIZE_TOLERANCE_NM: i64 = OUTLINE_CLEARANCE_NM / 2;

/// One generated file: a portable name and its text.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Output {
    pub name: String,
    pub contents: String,
}

/// Every fabrication file of one board, the origin their coordinates are measured from,
/// and the drill census when drill files were generated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Fabrication {
    /// Spacing results for an optional repeated-board recipe.
    pub panel_findings: Vec<String>,
    /// The origin every coordinate in these files is measured from.
    pub origin: Resolved,
    /// The files in a fixed order with unique portable names.
    pub files: Vec<Output>,
    /// Every tool of the drill files among `files`, with its hole count; empty without drill files.
    pub drill_chart: DrillChart,
    /// The closed outline contours of the profile file and the board's overall dimensions;
    /// `None` for outputs that do not draw the board edge, such as assembly layers.
    pub outline: Option<OutlineView>,
    /// Hole census comparing the board's drills against the written drill files; `None` for
    /// drill-free outputs such as Gerber X3 assembly layers or configurations that omit drills.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drill_census: Option<DrillCensus>,
}

const OUTLINE_REQUIRED: &str = "Draw a closed Board Outline before generating fabrication outputs.";

/// Integrity of the exact bytes of one generated artifact, not a design-state identity.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Artifact {
    pub name: String,
    pub size_bytes: u64,
    pub sha256: String,
}

impl Artifact {
    /// Describe bytes without normalizing their encoding, whitespace or line endings.
    fn new(name: String, bytes: &[u8]) -> Self {
        Self { name, size_bytes: bytes.len() as u64, sha256: format!("{:x}", Sha256::digest(bytes)) }
    }
}

/// The assembly build an export is for, and what it leaves out besides the X3 assembly layers.
#[derive(Clone, Copy, Default)]
struct Build<'a> {
    /// The named variant; `None` is Base.
    variant: Option<&'a Variant>,
    /// Leave parts this build does not fit out of the paste layers.
    skip_unfitted_paste: bool,
}

impl<'a> Build<'a> {
    /// Read the optional `variant` and `skip_unfitted_paste` of an export request.
    fn requested(project: &'a crate::Project, params: &Value) -> Result<Self, CommandError> {
        Ok(Self { variant: project.selected_variant(params)?, skip_unfitted_paste: params["skip_unfitted_paste"].as_bool() == Some(true) })
    }

    /// Record this build in a package manifest. Base with full paste leaves it unchanged.
    fn record(self, manifest: &mut Manifest) {
        manifest.variant = self.variant.map(|build| build.id);
        manifest.skip_unfitted_paste = self.skip_unfitted_paste;
    }
}

/// Integrity records for the generated files, not the ZIP itself or the design state.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Manifest {
    pub generator_version: String,
    pub files: Vec<Artifact>,
    /// The member list was explicitly configured and may describe a partial package.
    #[serde(default, skip_serializing_if = "is_false")]
    pub selected_outputs: bool,
    /// A default export of a single-copper metal-base board, whose complete file set has no
    /// bottom copper and no drill files. Rigid and explicitly selected packages omit it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub metal_base: bool,
    /// Nonempty Gerber net names were replaced; the mapping stays private.
    #[serde(default, skip_serializing_if = "is_false")]
    pub neutral_net_names: bool,
    /// Named build selected for this export. Base retains the legacy manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<Uuid>,
    /// The paste layers leave out the parts that build does not fit.
    #[serde(default, skip_serializing_if = "is_false")]
    pub skip_unfitted_paste: bool,
    /// Canonical coordinate origin for the package except the optional test netlist.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "super::origin::read_record")]
    pub origin_record: Option<OriginRecord>,
    /// IPC-D-356A uses the same physical datum but counts in ten-thousandths of an inch.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "super::origin::read_record")]
    pub test_netlist_origin: Option<OriginRecord>,
}

/// Omit an unset marker, so a default rigid manifest keeps its legacy form.
fn is_false(value: &bool) -> bool {
    !value
}

impl Manifest {
    /// Record the package's shared metric coordinate origin, and when the package includes an
    /// IPC-D-356A test netlist record its separate ten-thousandth-inch count scale.
    fn set_fabrication_origin(&mut self, origin: OriginRecord) {
        self.origin_record = Some(origin);
        if self.files.iter().any(|file| file.name.ends_with(test_netlist::SUFFIX)) {
            self.test_netlist_origin = Some(OriginRecord { units: Some(super::origin::Units::TenThousandthInch), ..origin });
        }
    }

    /// Return the origin recorded for one manifest member: the separate test-netlist record for
    /// IPC-D-356A outputs (without falling back to the canonical metric record if absent), or the
    /// canonical record for every other member.
    pub(super) fn member_origin(&self, name: &str) -> Option<OriginRecord> {
        if name.ends_with(test_netlist::SUFFIX) { self.test_netlist_origin } else { self.origin_record }
    }

    /// Describe the exact uncompressed bytes that are passed to the ZIP writer.
    pub(super) fn from_outputs(outputs: &[Output], selected_outputs: bool) -> Self {
        Self {
            generator_version: env!("CARGO_PKG_VERSION").into(),
            selected_outputs,
            metal_base: false,
            neutral_net_names: false,
            variant: None,
            skip_unfitted_paste: false,
            origin_record: None,
            test_netlist_origin: None,
            files: outputs.iter().map(|output| Artifact::new(output.name.clone(), output.contents.as_bytes())).collect(),
        }
    }
}

/// Immutable ZIP bytes, including the manifest, built from captured outputs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Archive {
    bytes: Vec<u8>,
}

impl Archive {
    /// Pack the captured outputs and their manifest without editing the project or writing files.
    pub fn new(outputs: &[Output]) -> Result<Self, String> {
        Ok(Self { bytes: zip(outputs)? })
    }

    /// Pack the captured outputs with an explicit manifest without editing the project or writing files.
    pub fn with_manifest(outputs: &[Output], manifest: &Manifest) -> Result<Self, String> {
        Ok(Self { bytes: zip_with_manifest(outputs, manifest)? })
    }

    /// Keep exactly these archive bytes once the Manufacturing reader, `Package::read`, accepts
    /// them, so what a caller saves is what the review saw. Returns the reader's reason otherwise.
    pub(crate) fn reviewed(bytes: Vec<u8>) -> Result<Self, String> {
        review::Package::read(&bytes)?;
        Ok(Self { bytes })
    }

    /// The complete deterministic ZIP, independent of its destination filename.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// The files of one export and, for a package with assembly layers, the archive the Manufacturing
/// reader accepted, exactly as a caller saves it.
struct Captured {
    fabrication: Fabrication,
    manifest: Manifest,
    archive: Option<Archive>,
}

/// The values `format` accepts on `pcb.export_fabrication` and `pcb.export_assembly`.
pub(crate) const ARCHIVE_FORMATS: [&str; 1] = ["zip"];

/// The largest archive a `format: "zip"` reply returns, before base64. It is the size the
/// commands that read a manufacturing `package` accept, so a headless session can pass a
/// returned archive back to them (a live request is held to its smaller first frame), and its
/// base64 text fits the live editor's reply frame, so both hosts refuse at the same size.
pub const MAX_ARCHIVE_REPLY_BYTES: usize = review::connectivity::MAX_TRANSPORT_BYTES;

/// True when the caller asked for the export as one archive with `format: "zip"`. Command
/// validation has already refused every other `format` value.
pub(crate) fn wants_archive(params: &Value) -> bool {
    params.get("format").is_some()
}

/// Build the `format: "zip"` reply for `archive`: `file` holds the suggested `name`, the
/// `base64` encoding, the archive `contents`, and the `size_bytes` and lowercase `sha256` of
/// the decoded archive. An archive over `max_bytes` is refused as `cap_exceeded`, naming both
/// sizes, and nothing is returned.
pub(crate) fn archive_reply(name: String, archive: &Archive, max_bytes: usize) -> Result<Value, CommandError> {
    use base64::Engine as _;
    let bytes = archive.bytes();
    if bytes.len() > max_bytes {
        return Err(CommandError::CapExceeded(format!(
            "{name} is {} bytes; a ZIP reply holds at most {max_bytes} bytes. Omit `format` to get the files as text, or select fewer outputs.",
            bytes.len()
        )));
    }
    Ok(json!({"file": {
        "name": name,
        "encoding": "base64",
        "contents": base64::engine::general_purpose::STANDARD.encode(bytes),
        "size_bytes": bytes.len(),
        "sha256": format!("{:x}", Sha256::digest(bytes)),
    }}))
}

/// The suggested archive name, using the same portable project-name rules as its members.
pub fn archive_name(project: &str) -> String {
    format!("{}-fabrication.zip", file_part(project))
}

/// Shape and geometry of an aperture, independent of its use.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Aperture {
    Circle(i64),
    Rectangle(i64, i64),
    Obround(i64, i64),
    /// A four-vertex regular polygon with a vertex on +X, used as the X3 key-pin diamond.
    Diamond(i64),
    Rounded {
        diameter: i64,
        core: RoundedCore,
        fill: RoundedFill,
    },
    Polygon {
        vertices: Box<[MacroPoint]>,
        stroke_nm: i64,
        fill: RoundedFill,
    },
}

/// Aperture functions supported by the board writers (Ucamco Gerber 2026.05 §5.6.10).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ApertureFunction {
    SmdPad,
    /// A plated through-hole part land, emitted as `ComponentPad` (Ucamco Gerber 2026.05 §5.6.10).
    ThroughHolePad,
    ViaPad,
    Conductor,
    EtchedComponent,
    Material,
    Profile,
    /// A flash marking the placed part's reference point, independent of its pads.
    PartMain,
    PartBody,
    PartCourtyard,
    PartPin,
}

const DELETE_APERTURE_FUNCTION: &str = "%TD.AperFunction*%\n";

impl ApertureFunction {
    /// Add the function to the attribute dictionary, for the next AD or region to capture.
    fn set(self, text: &mut String) {
        let value = match self {
            Self::SmdPad => "SMDPad,CuDef",
            Self::ThroughHolePad => "ComponentPad",
            Self::ViaPad => "ViaPad",
            Self::Conductor => "Conductor",
            Self::EtchedComponent => "EtchedComponent",
            Self::Material => "Material",
            Self::Profile => "Profile",
            Self::PartMain => "ComponentMain",
            Self::PartBody => "ComponentOutline,Body",
            Self::PartCourtyard => "ComponentOutline,Courtyard",
            Self::PartPin => "ComponentPin",
        };
        let _ = writeln!(text, "%TA.AperFunction,{value}*%");
    }
}

/// Corner centers in Gerber axes, relative to the flash position, in nanometers.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RoundedCore {
    Dot(MacroPoint),
    Line([MacroPoint; 2]),
    Quad([MacroPoint; 4]),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RoundedFill {
    StripsOnly,
    Outline,
}

type MacroPoint = (i64, i64);

impl RoundedCore {
    /// Reuse the projected land core. A strict convex quad can be filled by a Gerber outline;
    /// collinear cores use just their extremes. Leave other snapped cores to the region path.
    fn from_board(core: [Point; 4], center: Point) -> Option<Self> {
        let points = core.map(|point| (point.x_nm - center.x_nm, center.y_nm - point.y_nm));
        let cross = |a: MacroPoint, b: MacroPoint, c: MacroPoint| {
            i128::from(b.0 - a.0) * i128::from(c.1 - a.1) - i128::from(b.1 - a.1) * i128::from(c.0 - a.0)
        };
        let low = points.into_iter().min()?;
        let high = points.into_iter().max()?;
        if low == high {
            return Some(Self::Dot(low));
        }
        if points.iter().all(|&p| cross(low, high, p) == 0) {
            return Some(Self::Line([low, high]));
        }
        let turns = std::array::from_fn::<_, 4, _>(|i| cross(points[i], points[(i + 1) % 4], points[(i + 2) % 4]));
        (turns.iter().all(|&turn| turn > 0) || turns.iter().all(|&turn| turn < 0)).then_some(Self::Quad(points))
    }
}

/// Accumulates Gerber drawing operations and the apertures they use.
struct Gerber {
    copies: Vec<super::panel::Placement>,
    apertures: BTreeMap<(Aperture, Option<ApertureFunction>), usize>,
    body: String,
    current: Option<usize>,
    frame: Frame,
    has_arcs: bool,
    /// What was drawn, for a format that describes shapes itself; `None` in a Gerber-only export.
    record: Option<plot::Record>,
}

impl Gerber {
    /// Start a linear plot with no selected aperture in the supplied output frame.
    fn new(frame: Frame) -> Self {
        let copies = vec![Default::default()];
        Self { copies, apertures: BTreeMap::new(), body: String::new(), current: None, frame, has_arcs: false, record: None }
    }

    /// Start a plot for the layout's placements, optionally recording shapes for review.
    fn for_layout(frame: Frame, layout: &super::panel::Layout, record: bool) -> Self {
        Self { copies: layout.copies.clone(), record: record.then(plot::Record::default), ..Self::new(frame) }
    }

    /// Replace the active copy list with one identity placement for panel-level marks.
    fn rail_marks(&mut self, layout: &super::panel::Layout) {
        self.copies = vec![Default::default()];
        for &(at, diameter) in &layout.marks {
            self.stroke(&[at], diameter, Some(ApertureFunction::Material));
        }
    }

    /// Keep one drawn shape, when this plot records them.
    fn keep(&mut self, function: Option<ApertureFunction>, ink: impl FnOnce(Frame) -> plot::Ink) {
        if let Some(record) = &mut self.record {
            record.push(function, ink(self.frame));
        }
    }

    /// Select an aperture by shape, size and function. Untagged geometry does not share
    /// a D-code with tagged geometry, even when their shape and size agree.
    fn aperture(&mut self, aperture: Aperture, function: Option<ApertureFunction>) {
        let next = 10 + self.apertures.len();
        let code = *self.apertures.entry((aperture, function)).or_insert(next);
        if self.current != Some(code) {
            let _ = writeln!(self.body, "D{code}*");
            self.current = Some(code);
        }
    }

    /// Scope X2 object attributes across all primitives for one feature, including region
    /// contours, without changing the selected aperture (Ucamco Gerber 2026.05 §§5.4–5.5).
    /// Returns what `draw` returns, so a refused pad still stops the export.
    fn object<T>(&mut self, attributes: Object<'_>, draw: impl FnOnce(&mut Self) -> T) -> T {
        attributes.set(&mut self.body);
        if let Some(record) = &mut self.record {
            record.owner = plot::Owner::new(&attributes);
        }
        let drawn = draw(self);
        attributes.clear(&mut self.body);
        if let Some(record) = &mut self.record {
            record.owner = plot::Owner::default();
        }
        drawn
    }

    /// Stroke a polyline with an optionally tagged round aperture; a single point is flashed.
    fn stroke(&mut self, points: &[Point], width_nm: i64, function: Option<ApertureFunction>) {
        self.aperture(Aperture::Circle(width_nm.max(1)), function);
        let Some(first) = points.first() else { return };
        self.keep(function, |frame| plot::Ink::stroke(points, width_nm.max(1), frame));
        for copy in &self.copies {
            let op = if points.len() == 1 { "D03" } else { "D02" };
            let _ = writeln!(self.body, "{}{op}*", xy(self.frame, copy.point(*first)));
            for point in &points[1..] {
                let _ = writeln!(self.body, "{}D01*", xy(self.frame, copy.point(*point)));
            }
        }
    }

    /// Stroke a validated circular track with its exact endpoints and start-relative center.
    /// Split near-full sweeps into native circular plots; refuse instead of flattening if a
    /// plotted segment's endpoints remain too close for stable interpolation.
    fn arc(&mut self, track: &ArcTrack) -> Result<(), String> {
        self.aperture(Aperture::Circle(track.width_nm), Some(ApertureFunction::Conductor));
        for i in 0..self.copies.len() {
            let copy = self.copies[i];
            let edge = ArcEdge { start: copy.point(track.start), end: copy.point(track.end), center: copy.point(track.center), ..track_edge(track) };
            let _ = writeln!(self.body, "{}D02*", xy(self.frame, edge.start));
            self.arc_segments(edge, track.width_nm, ApertureFunction::Conductor, format_args!("circular track {}", track.id))?;
        }
        Ok(())
    }

    /// Continue from the current point, then restore linear interpolation for the next edge.
    fn arc_segments(&mut self, edge: ArcEdge, width_nm: i64, function: ApertureFunction, label: std::fmt::Arguments<'_>) -> Result<(), String> {
        if !plottable_edge(edge) {
            return Err(format!("Cannot export {label}: plot endpoints are less than 2 µm apart."));
        }
        self.has_arcs = true;
        self.keep(Some(function), |frame| plot::Ink::Arc {
            ends: [frame.to_output(edge.start), frame.to_output(edge.end)],
            center: frame.to_output(edge.center),
            clockwise: edge.direction == Direction::Clockwise,
            width_nm,
        });
        let mut start = self.frame.to_output(edge.start);
        let center = self.frame.to_output(edge.center);
        // Board clockwise from +X goes towards board +Y, i.e. toward Gerber -Y.
        let mode = match edge.direction {
            Direction::Clockwise => "G02",
            Direction::Counterclockwise => "G03",
        };
        let _ = writeln!(self.body, "{mode}*");
        for endpoint in near_full_arc_split(edge).into_iter().chain(std::iter::once(edge.end)) {
            let end = self.frame.to_output(endpoint);
            let (i, j) = (center.x_nm - start.x_nm, center.y_nm - start.y_nm);
            let _ = writeln!(self.body, "X{}Y{}I{i}J{j}D01*", end.x_nm, end.y_nm);
            start = end;
        }
        self.body.push_str("G01*\n");
        Ok(())
    }

    /// Preserve the original straight-only stroke path and walk mixed edges in contour order.
    fn stroke_drawing(&mut self, mut drawing: Drawing, function: ApertureFunction) -> Result<(), String> {
        let width = drawing.stroke_nm.unwrap_or(OUTLINE_NM);
        let Some(&first) = drawing.points.first() else { return Ok(()) };
        if drawing.arcs.is_empty() {
            if drawing.closed {
                drawing.points.push(first);
            }
            self.stroke(&drawing.points, width, Some(function));
            return Ok(());
        }
        self.aperture(Aperture::Circle(width.max(1)), Some(function));
        drawing.arcs.sort_unstable_by_key(|arc| arc.edge);
        for i in 0..self.copies.len() {
            self.stroke_curved_copy(&self.copies[i].drawing(&drawing), function, width)?;
        }
        Ok(())
    }

    /// Stroke a single placed drawing, preserving the arcs between its vertices.
    fn stroke_curved_copy(&mut self, drawing: &Drawing, function: ApertureFunction, width: i64) -> Result<(), String> {
        let _ = writeln!(self.body, "{}D02*", xy(self.frame, drawing.points[0]));
        let mut arcs = drawing.arcs.iter().peekable();
        let count = if drawing.closed { drawing.points.len() } else { drawing.points.len() - 1 };
        for edge in 0..count {
            let start = drawing.points[edge];
            let end = drawing.points[(edge + 1) % drawing.points.len()];
            if let Some(arc) = arcs.next_if(|arc| arc.edge == edge) {
                let curve = ArcEdge { center: arc.center, start, end, direction: arc.direction };
                self.arc_segments(curve, width.max(1), function, format_args!("curved drawing {}", drawing.id))?;
            } else {
                self.keep(Some(function), |frame| plot::Ink::stroke(&[start, end], width.max(1), frame));
                let _ = writeln!(self.body, "{}D01*", xy(self.frame, end));
            }
        }
        Ok(())
    }

    /// Emit a closed region path. A collapsed pad can produce a retraced, zero-area path.
    /// Regions capture aperture attributes from the dictionary, not the selected D-code
    /// (Ucamco Gerber 2026.05 §5.3.1). Leave the dictionary clear between regions.
    fn region(&mut self, polygon: &[Point], function: ApertureFunction) {
        let Some(first) = polygon.first() else { return };
        self.keep(Some(function), |frame| plot::Ink::polygon(polygon, frame));
        function.set(&mut self.body);
        for copy in &self.copies {
            self.body.push_str("G36*\n");
            let _ = writeln!(self.body, "{}D02*", xy(self.frame, copy.point(*first)));
            for point in polygon[1..].iter().chain(std::iter::once(first)) {
                let _ = writeln!(self.body, "{}D01*", xy(self.frame, copy.point(*point)));
            }
            self.body.push_str("G37*\n");
        }
        self.body.push_str(DELETE_APERTURE_FUNCTION);
    }

    /// Flash R/O only for individually cardinal library and placement rotations and a resolved
    /// rectangle. R also needs an integral midpoint; O needs integral capsule endpoints to match
    /// the engine's land contour. Other R lands remain regions, even if tiny corners collapse.
    /// Other O lands retain the approximate round-ended stroke (a circle for equal sides).
    /// A drawn copper obround is deliberately not identified as a fabrication pad (§§5.6.10, 6.4).
    /// Rounded rectangles flash their rounded land core when the macro can represent it and
    /// its emitted radius is within 1 nm of the authored radius; otherwise keep the resolved region.
    fn pad(&mut self, pad: impl std::borrow::Borrow<PadLand>, cardinal: bool, function: ApertureFunction) -> Result<(), String> {
        let pad = pad.borrow();
        if let Some(material) = pad.analytic_material() {
            return pours::write_material(self, material, function);
        }
        let corners = pad.corners;
        if pad.shape == PadShape::RoundedRectangle {
            let contour = pad.contour();
            // Snapping rotated corners can shorten a side and clamp a maximum radius. Compare
            // the emitted grid diameter, not the unrounded projection, to the authored diameter.
            let diameter = (2. * contour.radius).round() as i64;
            if pad.corner_radius_nm > 0
                && diameter > 0
                && diameter.abs_diff(2 * pad.corner_radius_nm) <= ROUNDED_DIAMETER_TOLERANCE_NM
                && let Some(core) = RoundedCore::from_board(contour.core, pad.center)
            {
                let fill = match core {
                    RoundedCore::Quad(points) => rounded_quad_fill(&points, diameter).ok_or_else(|| {
                        format!(
                            "Cannot export rounded pad at ({}, {}) mm in board coordinates: its core has no supported exact Gerber fill and its outline can self-intersect.",
                            mm(pad.center.x_nm, 6),
                            mm(pad.center.y_nm, 6),
                        )
                    })?,
                    RoundedCore::Dot(_) | RoundedCore::Line(_) => RoundedFill::StripsOnly,
                };
                self.flash(pad.center, Aperture::Rounded { diameter, core, fill }, function);
                return Ok(());
            }
        }
        if cardinal && let Some((width, height)) = axis_aligned_size(&corners) {
            let aperture = match pad.shape {
                PadShape::Rectangle
                    if corners[0].x_nm + corners[2].x_nm == 2 * pad.center.x_nm && corners[0].y_nm + corners[2].y_nm == 2 * pad.center.y_nm =>
                {
                    Some(Aperture::Rectangle(width, height))
                }
                PadShape::Oval if width % 2 == height % 2 => Some(Aperture::Obround(width, height)),
                _ => None,
            };
            if let Some(aperture) = aperture {
                self.flash(pad.center, aperture, function);
                return Ok(());
            }
        }
        let side = |a: Point, b: Point| (((b.x_nm - a.x_nm) as f64).hypot((b.y_nm - a.y_nm) as f64)).round() as i64;
        let (w, h) = (side(corners[0], corners[1]), side(corners[1], corners[2]));
        match &pad.shape {
            PadShape::Compound { .. } | PadShape::ChamferedRectangle { .. } | PadShape::Trapezoid { .. } => {
                return Err("Pad material could not be resolved for fabrication.".into());
            }
            PadShape::Polygon { points, stroke_nm } => {
                let relative: Vec<_> = points.iter().map(|p| Point { x_nm: p.x_nm - pad.center.x_nm, y_nm: pad.center.y_nm - p.y_nm }).collect();
                if !PadShape::valid_polygon(&relative, *stroke_nm) {
                    return Err(format!(
                        "Cannot export polygon pad at ({}, {}) mm: its projected outline is not strictly convex.",
                        mm(pad.center.x_nm, 6),
                        mm(pad.center.y_nm, 6)
                    ));
                }
                let vertices: Box<_> = relative.into_iter().map(|p| (p.x_nm, p.y_nm)).collect();
                let fill = if polygon_outline_is_robust(&vertices) {
                    RoundedFill::Outline
                } else if strips_cover_core(&vertices, *stroke_nm) {
                    RoundedFill::StripsOnly
                } else {
                    return Err(format!(
                        "Cannot export polygon pad at ({}, {}) mm: its outline is too narrow for Gerber and its stroke cannot cover the core.",
                        mm(pad.center.x_nm, 6),
                        mm(pad.center.y_nm, 6)
                    ));
                };
                self.flash(pad.center, Aperture::Polygon { vertices, stroke_nm: *stroke_nm, fill }, function);
            }
            PadShape::Rectangle => self.region(&corners, function),
            PadShape::RoundedRectangle => self.region(&rounded(&corners, pad.corner_radius_nm.min(w.min(h) / 2)), function),
            PadShape::Circle => self.stroke(&[pad.center], w.min(h), Some(function)),
            PadShape::Oval => {
                // An obround is a stroke along the long axis with the short side as its width.
                let (long, short, along) = if w >= h { (w, h, (corners[0], corners[1])) } else { (h, w, (corners[1], corners[2])) };
                let length = side(along.0, along.1).max(1) as f64;
                let half = (long - short) as f64 / 2.;
                let (ux, uy) = ((along.1.x_nm - along.0.x_nm) as f64 / length, (along.1.y_nm - along.0.y_nm) as f64 / length);
                let end = |sign: f64| Point {
                    x_nm: pad.center.x_nm + (sign * half * ux).round() as i64,
                    y_nm: pad.center.y_nm + (sign * half * uy).round() as i64,
                };
                if half > 0. {
                    // The circular draw aperture describes the swept tool, not the copper pad.
                    let stroke_function = (function == ApertureFunction::Material).then_some(function);
                    self.stroke(&[end(-1.), end(1.)], short, stroke_function);
                } else {
                    self.stroke(&[pad.center], short, Some(function));
                }
            }
        }
        Ok(())
    }

    /// Select the pad's tagged aperture and flash at an absolute board point.
    fn flash(&mut self, point: Point, aperture: Aperture, function: ApertureFunction) {
        self.keep(Some(function), |frame| plot::Ink::Flash { at: frame.to_output(point), aperture: aperture.clone() });
        for i in 0..self.copies.len() {
            let copy = self.copies[i];
            // Macro offsets are already in Y-up Gerber axes.
            let rotate = |(x, y): MacroPoint| {
                let (dx, dy) = copy.vector(x, -y);
                (dx, -dy)
            };
            let mut shape = aperture.clone();
            match &mut shape {
                Aperture::Rectangle(w, h) | Aperture::Obround(w, h) if matches!(copy.rotation, 90 | 270) => std::mem::swap(w, h),
                Aperture::Rounded { core, .. } => {
                    *core = match *core {
                        RoundedCore::Dot(p) => RoundedCore::Dot(rotate(p)),
                        RoundedCore::Line(p) => RoundedCore::Line(p.map(rotate)),
                        RoundedCore::Quad(p) => RoundedCore::Quad(p.map(rotate)),
                    }
                }
                Aperture::Polygon { vertices, .. } => {
                    for p in vertices {
                        *p = rotate(*p);
                    }
                }
                _ => {}
            }
            self.aperture(shape, Some(function));
            let _ = writeln!(self.body, "{}D03*", xy(self.frame, copy.point(point)));
        }
    }

    /// Finish a layer in the existing bare-board export, which writes all layers in one frame.
    /// An empty `snapshot_header` omits capture metadata.
    fn finish(self, function: &str, polarity: &str, same_coordinates: &str, snapshot_header: &str) -> String {
        self.finish_in_frame(function, polarity, Some(same_coordinates), snapshot_header)
    }

    /// Wrap one layer in a Gerber header and footer. Only a coordinated export supplies a frame
    /// identity (§5.6.5). Add the pre-encoded capture header; an empty header omits it. Tagged AD
    /// commands capture the current dictionary entry, then TD clears it so later untagged
    /// apertures stay untagged (§§5.3, 5.5).
    /// Enable multi-quadrant mode after aperture definitions only for files that contain circular
    /// strokes.
    fn finish_in_frame(self, function: &str, polarity: &str, same_coordinates: Option<&str>, snapshot_header: &str) -> String {
        let mut text = String::new();
        let _ = writeln!(text, "G04 PCBcraft fabrication output*");
        let _ = writeln!(text, "%TF.GenerationSoftware,PCBcraft,PCBcraft,{}*%", env!("CARGO_PKG_VERSION"));
        if let Some(identity) = same_coordinates {
            let _ = writeln!(text, "%TF.SameCoordinates,{identity}*%");
        }
        let _ = writeln!(text, "%TF.FileFunction,{function}*%");
        let _ = writeln!(text, "%TF.FilePolarity,{polarity}*%");
        text.push_str(snapshot_header);
        text.push_str("%FSLAX46Y46*%\n%MOMM*%\n%LPD*%\nG01*\n");
        for ((aperture, aperture_function), code) in &self.apertures {
            // Define a macro template first, so the function attribute directly precedes its AD.
            match aperture {
                Aperture::Rounded { diameter, core, fill } => write_rounded_macro(&mut text, *code, *diameter, *core, *fill),
                Aperture::Polygon { vertices, stroke_nm, fill } => write_polygon_macro(&mut text, *code, vertices, *stroke_nm, *fill),
                _ => {}
            }
            if let Some(function) = aperture_function {
                function.set(&mut text);
            }
            match *aperture {
                Aperture::Circle(diameter) => {
                    let _ = writeln!(text, "%ADD{code}C,{}*%", mm(diameter, 6));
                }
                Aperture::Diamond(diameter) => {
                    let _ = writeln!(text, "%ADD{code}P,{}X4X0.0*%", mm(diameter, 6));
                }
                Aperture::Rectangle(width, height) | Aperture::Obround(width, height) => {
                    let kind = if matches!(aperture, Aperture::Rectangle(..)) { 'R' } else { 'O' };
                    let _ = writeln!(text, "%ADD{code}{kind},{}X{}*%", mm(width, 6), mm(height, 6));
                }
                Aperture::Rounded { .. } => {
                    let _ = writeln!(text, "%ADD{code}RoundRect{code}*%");
                }
                Aperture::Polygon { .. } => {
                    let _ = writeln!(text, "%ADD{code}PolyPad{code}*%");
                }
            }
            if aperture_function.is_some() {
                text.push_str(DELETE_APERTURE_FUNCTION);
            }
        }
        if self.has_arcs {
            text.push_str("G75*\n");
        }
        text.push_str(&self.body);
        text.push_str("M02*\n");
        text
    }
}

/// Escape a Gerber field without changing its text (Ucamco Gerber 2026.05 §§3.4.3–4).
fn field(text: &mut String, value: &str) {
    for c in value.chars() {
        if matches!(c, ',' | '%' | '*' | '\\') || c.is_control() {
            let _ = write!(text, "\\u{:04X}", u32::from(c));
        } else {
            text.push(c);
        }
    }
}

/// Check that each vertex stays clear of every nonincident edge under Gerber §4.14.2.
fn polygon_outline_is_robust(vertices: &[MacroPoint]) -> bool {
    vertices.iter().enumerate().all(|(i, &vertex)| {
        vertices
            .iter()
            .copied()
            .zip(vertices.iter().copied().cycle().skip(1))
            .enumerate()
            .all(|(j, (a, b))| i == j || i == (j + 1) % vertices.len() || perturbed_edges_separate(vertex, vertex, a, b))
    })
}

/// Flash the proven fill and the optional round stroke as one macro.
fn write_polygon_macro(text: &mut String, code: usize, vertices: &[MacroPoint], stroke_nm: i64, fill: RoundedFill) {
    let _ = writeln!(text, "%AMPolyPad{code}*");
    let pair = |(x, y)| format!("{},{}", mm(x, 6), mm(y, 6));
    if fill == RoundedFill::Outline {
        let _ = write!(text, "4,1,{}", vertices.len());
        for &point in vertices.iter().chain(&vertices[..1]) {
            let _ = write!(text, ",{}", pair(point));
        }
        text.push_str(",0*\n");
    }
    if stroke_nm > 0 {
        let diameter = mm(stroke_nm, 6);
        for (&a, &b) in vertices.iter().zip(vertices.iter().cycle().skip(1)) {
            let _ = writeln!(text, "20,1,{diameter},{},{},0*", pair(a), pair(b));
            let _ = writeln!(text, "1,1,{diameter},{},0*", pair(a));
        }
    }
    text.push_str("%\n");
}

/// Split a directed sweep greater than 270° at the exact antipode of the start. This leaves a
/// semicircle and a sweep in (90°, 180°), avoiding the near-full instability described by Ucamco
/// Gerber 2026.05 §4.7.2. With bounded board points and origin, even the transformed antipode
/// stays within ±4 m, inside the four-integer-digit millimetre output range.
fn near_full_arc_split(track: ArcEdge) -> Option<Point> {
    let radial = |point: Point| (i128::from(point.x_nm - track.center.x_nm), i128::from(point.y_nm - track.center.y_nm));
    let ((sx, sy), (ex, ey)) = (radial(track.start), radial(track.end));
    let cross = sx * ey - sy * ex;
    // In board coordinates positive cross product turns toward +Y (clockwise).
    let major = match track.direction {
        Direction::Clockwise => cross < 0,
        Direction::Counterclockwise => cross > 0,
    };
    (major && sx * ex + sy * ey > 0)
        .then_some(Point { x_nm: 2 * track.center.x_nm - track.start.x_nm, y_nm: 2 * track.center.y_nm - track.start.y_nm })
}

/// Whether the Gerber writer can plot this arc: both ends of every plotted sweep are at least
/// [`MIN_ARC_CHORD_NM`] apart. Output coordinates only shift and flip board ones, so the board
/// distances decide. Edits and imports that create arcs use it to avoid one that would block export.
pub(crate) fn plottable_arc(track: &ArcTrack) -> bool {
    plottable_edge(track_edge(track))
}

fn track_edge(track: &ArcTrack) -> ArcEdge {
    ArcEdge { center: track.center, start: track.start, end: track.end, direction: track.direction }
}

fn plottable_edge(track: ArcEdge) -> bool {
    let mut start = track.start;
    near_full_arc_split(track).into_iter().chain(std::iter::once(track.end)).all(|end| {
        let (dx, dy) = (i128::from(end.x_nm - start.x_nm), i128::from(end.y_nm - start.y_nm));
        start = end;
        dx * dx + dy * dy >= i128::from(MIN_ARC_CHORD_NM).pow(2)
    })
}

// Test-only count of arc partition and emission visits on this thread, so a test can pin that one
// export groups circular tracks once across all copper layers rather than rescanning per layer.
#[cfg(test)]
thread_local! {
    static ARC_EXPORT_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Return and reset the arc export visit count recorded on this thread.
#[cfg(test)]
fn take_arc_export_visits() -> usize {
    ARC_EXPORT_VISITS.with(|count| count.replace(0))
}

/// Partition UUID-ordered circular tracks by copper layer once per export, preserving per-layer
/// UUID order so copper emission never rescans all arcs for each selected layer.
fn group_arcs_by_layer(arcs: &[ArcTrack]) -> BTreeMap<Uuid, Vec<&ArcTrack>> {
    let mut by_layer: BTreeMap<Uuid, Vec<&ArcTrack>> = BTreeMap::new();
    for arc in arcs {
        #[cfg(test)]
        ARC_EXPORT_VISITS.with(|count| count.set(count.get() + 1));
        by_layer.entry(arc.layer).or_default().push(arc);
    }
    by_layer
}

/// Add a strip along each edge and a circle at each vertex, and fill the inner polygon unless
/// the strips already cover it safely.
/// Their union is the core expanded by half the emitted diameter, without chord approximations.
/// Ucamco Gerber 2026.05 §§4.5.1.3, 4.5.1.4 and 4.5.1.6 define these primitives. Their
/// rotation is about the macro origin, not each primitive's center: use zero because
/// the core already includes pad rotation, placement mirroring/rotation and the Y flip.
fn write_rounded_macro(text: &mut String, code: usize, diameter: i64, core: RoundedCore, fill: RoundedFill) {
    let _ = writeln!(text, "%AMRoundRect{code}*");
    let diameter_mm = mm(diameter, 6);
    let pair = |(x, y)| format!("{},{}", mm(x, 6), mm(y, 6));
    let edge = |text: &mut String, a, b| {
        let _ = writeln!(text, "20,1,{diameter_mm},{},{},0*", pair(a), pair(b));
    };
    let vertices = match &core {
        RoundedCore::Dot(point) => std::slice::from_ref(point),
        RoundedCore::Line(points) => {
            edge(text, points[0], points[1]);
            points.as_slice()
        }
        RoundedCore::Quad(points) => {
            for (a, b) in points.iter().copied().zip(points.iter().copied().cycle().skip(1)) {
                edge(text, a, b);
            }
            if fill == RoundedFill::Outline {
                text.push_str("4,1,4");
                for &point in points.iter().chain(&points[..1]) {
                    let _ = write!(text, ",{}", pair(point));
                }
                text.push_str(",0*\n");
            }
            points.as_slice()
        }
    };
    for &point in vertices {
        let _ = writeln!(text, "1,1,{diameter_mm},{},0*", pair(point));
    }
    text.push_str("%\n");
}

/// Choose a fill before emitting any pad artwork, keeping every primitive overlap and
/// outline separation safe under Gerber §4.14.2 coordinate and size perturbations.
/// Every accepted macro anchors each corner circle on the exact vertex shared with its
/// adjacent edge strips (and outline when present), so coincident coordinates move together.
/// Center-line rectangles cannot guarantee corner-circle connectivity in the remaining narrow
/// band (min core span <= 1 µm and diameter <= min core span + 1.5 µm <= 2.5 µm) under §4.14.2,
/// so those narrow cores are refused.
fn rounded_quad_fill(points: &[MacroPoint; 4], diameter: i64) -> Option<RoundedFill> {
    if strips_cover_core(points, diameter) {
        return Some(RoundedFill::StripsOnly);
    }
    let [a, b, c, d] = *points;
    (perturbed_edges_separate(a, b, c, d) && perturbed_edges_separate(b, c, d, a)).then_some(RoundedFill::Outline)
}

/// Endpoints can move within ±0.5 µm boxes (§4.14.2). The swept segment is the segment
/// plus that box; separating axes are X, Y, and the normals to the two original segments.
/// Require a gap larger than the combined projection of both boxes on one of these axes.
fn perturbed_edges_separate(a: MacroPoint, b: MacroPoint, c: MacroPoint, d: MacroPoint) -> bool {
    [(1, 0), (0, 1), (a.1 - b.1, b.0 - a.0), (c.1 - d.1, d.0 - c.0)].into_iter().any(|(nx, ny)| {
        let project = |(x, y)| i128::from(nx) * i128::from(x) + i128::from(ny) * i128::from(y);
        let (a, b, c, d) = (project(a), project(b), project(c), project(d));
        let gap = (a.min(b) - c.max(d)).max(c.min(d) - a.max(b));
        gap > i128::from(OUTLINE_CLEARANCE_NM) * (i128::from(nx.abs()) + i128::from(ny.abs()))
    })
}

/// Whether the diameter-wide strips along a strictly convex core's edges still cover all of it
/// under Gerber §4.14.2 coordinate (±0.5 µm per coordinate) and size (±0.5 µm diameter) tolerances.
/// They do when every vertex stays strictly within the reduced diameter of some edge's line even
/// after opposite edges move apart by the full perturbation box projection: each interior point is
/// then still within half a reduced diameter of its nearest edge, with no gap between opposite strips.
fn strips_cover_core(points: &[MacroPoint], diameter: i64) -> bool {
    let Some(effective_diameter) = diameter.checked_sub(SIZE_TOLERANCE_NM) else {
        return false;
    };
    effective_diameter > OUTLINE_CLEARANCE_NM
        && points.iter().copied().zip(points.iter().copied().cycle().skip(1)).any(|(a, b)| {
            let (dx, dy) = (i128::from(b.0 - a.0), i128::from(b.1 - a.1));
            let margin = i128::from(OUTLINE_CLEARANCE_NM) * (dx.abs() + dy.abs());
            let limit = i128::from(effective_diameter).pow(2) * (dx * dx + dy * dy);
            points.iter().all(|&p| {
                let cross = (dx * i128::from(p.1 - a.1) - dy * i128::from(p.0 - a.0)).abs();
                (cross + margin).pow(2) < limit
            })
        })
}

/// Resolve global X/Y sizes of a nondegenerate ordered axis-aligned rectangle. Opposite corners
/// share a midpoint and adjacent edges use different axes. Untransformed R/O apertures use these
/// axes with strictly positive sizes (Ucamco Gerber 2026.05 section 4.4).
fn axis_aligned_size(corners: &[Point; 4]) -> Option<(i64, i64)> {
    if !(0..4).all(|i| {
        let (a, b) = (corners[i], corners[(i + 1) % 4]);
        (a.x_nm == b.x_nm) != (a.y_nm == b.y_nm)
    }) {
        return None;
    }
    if (corners[0].x_nm == corners[1].x_nm) == (corners[1].x_nm == corners[2].x_nm)
        || corners[0].x_nm + corners[2].x_nm != corners[1].x_nm + corners[3].x_nm
        || corners[0].y_nm + corners[2].y_nm != corners[1].y_nm + corners[3].y_nm
    {
        return None;
    }
    let width = corners.iter().map(|p| p.x_nm).max()? - corners.iter().map(|p| p.x_nm).min()?;
    let height = corners.iter().map(|p| p.y_nm).max()? - corners.iter().map(|p| p.y_nm).min()?;
    (width > 0 && height > 0).then_some((width, height))
}

/// A Gerber coordinate pair in integer nanometers (format 4.6 mm) in the output frame.
fn xy(frame: Frame, point: Point) -> String {
    let point = frame.to_output(point);
    format!("X{}Y{}", point.x_nm, point.y_nm)
}

/// Millimeters with a fixed number of decimals, from nanometers.
///
/// Rounds in integers, with halves going up, so the rounding does not depend on where the
/// origin is: shifting every point by a whole number of output units shifts every written
/// value by exactly that amount. Zero is written without a sign.
pub(super) fn mm(nm: i64, decimals: usize) -> String {
    let decimals = decimals.min(6) as u32;
    let unit = 10_i64.pow(6 - decimals);
    let scale = 10_u64.pow(decimals);
    let units = (nm + unit / 2).div_euclid(unit);
    let sign = if units < 0 { "-" } else { "" };
    let magnitude = units.unsigned_abs();
    format!("{sign}{}.{:0width$}", magnitude / scale, magnitude % scale, width = decimals as usize)
}

/// Chord each corner for a positive resolved radius; otherwise return the four input corners.
fn rounded(corners: &[Point; 4], radius: i64) -> Vec<Point> {
    if radius <= 0 {
        return corners.to_vec();
    }
    let r = radius as f64;
    let mut points = Vec::with_capacity(4 * (CORNER_SEGMENTS + 1));
    for i in 0..4 {
        let (corner, previous, next) = (corners[i], corners[(i + 3) % 4], corners[(i + 1) % 4]);
        let unit = |to: Point| {
            let (dx, dy) = ((to.x_nm - corner.x_nm) as f64, (to.y_nm - corner.y_nm) as f64);
            let length = dx.hypot(dy).max(1.);
            (dx / length, dy / length)
        };
        let (u, v) = (unit(previous), unit(next));
        let center = (corner.x_nm as f64 + (u.0 + v.0) * r, corner.y_nm as f64 + (u.1 + v.1) * r);
        for step in 0..=CORNER_SEGMENTS {
            let t = std::f64::consts::FRAC_PI_2 * step as f64 / CORNER_SEGMENTS as f64;
            let (c, s) = (t.cos(), t.sin());
            points
                .push(Point { x_nm: (center.0 - r * (v.0 * c + u.0 * s)).round() as i64, y_nm: (center.1 - r * (v.1 * c + u.1 * s)).round() as i64 });
        }
    }
    points
}

/// Add explicit board artwork to its manufacturing surface. Documentation-only layers
/// stay in the native board; copper is already represented by validated conductive tracks.
/// Plot authored artwork only from the selected source layers for this side and purpose.
fn board_graphics(
    gerber: &mut Gerber,
    view: BoardView<'_>,
    purpose: LayerPurpose,
    side: Option<Side>,
    selection: Selection<'_>,
) -> Result<(), String> {
    let layers = view.layers();
    for drawing in view.drawings().into_iter().filter(|drawing| {
        layers.iter().any(|layer| layer.id == drawing.layer && layer.purpose == purpose && layer.side == side && selection.layer(layer.id))
    }) {
        if drawing.text.is_some() {
            if let Some(width) = drawing.stroke_nm {
                for path in view.drawing_text_paths(&drawing) {
                    gerber.stroke(&path, width, Some(ApertureFunction::Material));
                }
            }
            continue;
        }
        if drawing.code.is_some() {
            for rect in view.drawing_code_ink(&drawing) {
                gerber.region(&rect.corners(), ApertureFunction::Material);
            }
            continue;
        }
        if drawing.filled {
            gerber.region(&drawing.points, ApertureFunction::Material);
            if drawing.stroke_nm.is_none() {
                continue;
            }
        }
        gerber.stroke_drawing(drawing, ApertureFunction::Material)?;
    }
    Ok(())
}

/// Plot both the boundary stroke and filled interior of an explicit process graphic.
fn footprint_process_graphics(
    gerber: &mut Gerber,
    graphics: &[super::view::UserGraphicView],
    layers: &[Layer],
    purpose: LayerPurpose,
    side: Side,
    selection: Selection<'_>,
) {
    if graphics.is_empty() {
        return;
    }
    let included: BTreeSet<_> = layers
        .iter()
        .filter(|layer| layer.purpose == purpose && layer.side == Some(side) && selection.layer(layer.id))
        .map(|layer| layer.id)
        .collect();
    for graphic in graphics.iter().filter(|graphic| included.contains(&graphic.layer)) {
        if !graphic.triangles.is_empty() {
            gerber.region(&graphic.points, ApertureFunction::Material);
        }
        if graphic.stroke_nm > 0 {
            let mut points = graphic.points.clone();
            if graphic.closed && points.first() != points.last() {
                points.extend(graphic.points.first().copied());
            }
            gerber.stroke(&points, graphic.stroke_nm, Some(ApertureFunction::Material));
        }
    }
}

/// Keep file names portable: ASCII letters, digits and `-` are kept, and every other
/// character, including spaces, dots and non-ASCII letters, becomes `_`. A name with nothing
/// left but underscores, such as an empty one, falls back to `board`.
pub(crate) fn file_part(text: &str) -> String {
    let cleaned: String = text.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
    if cleaned.trim_matches('_').is_empty() { "board".into() } else { cleaned }
}

/// Allocate portable, case-insensitively unique names without changing file order or contents.
/// Fixed-purpose files take precedence over the first `copper_count` layer-named files;
/// collisions receive deterministic numeric suffixes after sanitization.
fn unique_file_names(files: &mut [Output], copper_count: usize) {
    let mut used = BTreeSet::new();
    for index in (copper_count..files.len()).chain(0..copper_count) {
        let original = &files[index].name;
        let (stem, extension) = original.rsplit_once('.').unwrap_or((original, ""));
        let mut name = original.clone();
        let mut suffix = 2;
        while !used.insert(name.to_ascii_lowercase()) {
            name = format!("{stem}-{suffix}.{extension}");
            suffix += 1;
        }
        files[index].name = name;
    }
}

/// Whether a physical board layer is supported by the bare-board Gerber writer.
pub fn supports_gerber_layer(layer: &Layer) -> bool {
    matches!(
        layer.purpose,
        LayerPurpose::Copper | LayerPurpose::Mask | LayerPurpose::Paste | LayerPurpose::Adhesive | LayerPurpose::Silkscreen | LayerPurpose::Outline
    )
}

/// Copper used to derive mask and paste apertures on the two outside faces.
pub(super) fn aperture_copper_faces(setup: &super::setup::BoardSetup) -> [Option<Uuid>; 2] {
    let mut copper = setup.copper_stack().map(|layer| layer.layer);
    let front = copper.next();
    [front, copper.last()]
}

/// Explicit selection parameters for Output Setup or a captured saved recipe.
#[derive(Clone, Copy)]
struct ConfiguredSelection<'a> {
    content: &'a Content,
    origin_source: OriginSource,
    snapshot_header: &'a str,
    zone_fill: Option<&'a CapturedZoneFill>,
}

/// A validated request against one board, or the legacy set of fabrication outputs.
#[derive(Clone, Copy, Default)]
struct Selection<'a>(Option<ConfiguredSelection<'a>>);

impl<'a> Selection<'a> {
    /// Ad-hoc Output Setup configuration using the live board pour state.
    fn output_setup(content: Option<&'a Content>) -> Self {
        Self(content.map(|content| ConfiguredSelection { content, origin_source: OriginSource::OutputSetup, snapshot_header: "", zone_fill: None }))
    }

    /// Saved recipe run with recipe-qualified origin provenance, Gerber snapshot header and
    /// frozen pour state.
    fn recipe(recipe: &'a Recipe, snapshot_header: &'a str, zone_fill: &'a CapturedZoneFill) -> Self {
        Self(Some(ConfiguredSelection {
            content: &recipe.content,
            origin_source: OriginSource::Recipe { recipe: recipe.id },
            snapshot_header,
            zone_fill: Some(zone_fill),
        }))
    }

    fn content(self) -> Option<&'a Content> {
        self.0.map(|configured| configured.content)
    }

    fn snapshot_header(self) -> &'a str {
        self.0.map_or("", |configured| configured.snapshot_header)
    }

    /// Default exports synthesize the standard surface files even if no such layer was authored.
    fn purpose(self, layers: &[Layer], purpose: LayerPurpose, side: Option<Side>) -> bool {
        self.0.is_none() || layers.iter().any(|layer| layer.purpose == purpose && layer.side == side && self.layer(layer.id))
    }

    /// A configured run includes only explicitly selected layer IDs.
    fn layer(self, id: Uuid) -> bool {
        self.content().is_none_or(|content| content.gerber_layers.contains(&id))
    }

    /// The drill choice includes plated and applicable non-plated files.
    fn drill(self) -> bool {
        self.content().is_none_or(|content| content.drill)
    }

    /// Only a configured run can add the bare-board test netlist.
    fn test_netlist(self) -> bool {
        self.content().is_some_and(|content| content.test_netlist)
    }

    /// Only a configured run can add Gerber X3 assembly layers, and only after the drill files.
    fn assembly_layers(self) -> bool {
        self.content().is_some_and(|content| content.assembly_layers)
    }
}

impl BoardView<'_> {
    /// Build every fabrication file for this board, in a fixed order. See [`Self::fabrication`].
    pub fn fabrication_outputs(self) -> Result<Vec<Output>, String> {
        self.fabrication().map(|fabrication| fabrication.files)
    }

    /// Build every fabrication file for this board, in a fixed order, measured from the board's
    /// placement origin, and name that origin. Requires a board setup with copper layers, a
    /// closed Board Outline, a resolvable origin and exportable arcs; returns why when any is
    /// missing. A failure returns no partial outputs.
    /// Gerber plots only closed profile loops. Any footprint outline path rules out curves in
    /// open or closed Board Outline drawings. With open footprint segments, all open outline
    /// paths must join into closed loops or profile resolution fails.
    /// Refuses teardrops for copper export, and circular tracks whose layer is no longer a copper
    /// layer of the setup. Copper zones are written from
    /// the current fill DRC uses; a removed, pending or failed fill, or a zone left without fill
    /// because its net is unavailable, is refused before any output file is generated.
    /// Outputs include an independent non-plated drill file only when the board has circular
    /// non-plated holes or non-plated slots.
    /// Returns an error if a plated or non-plated drill diameter rounds to zero at the output resolution.
    /// Emits selected curved drawings as native arcs, refusing plots with endpoints less than 2 µm apart.
    /// Sanitized layer names are disambiguated against all outputs, preserving fixed file names.
    /// X2 attributes describe pad, track and via functions and intended copper membership.
    /// Ambiguous routed copper and routed copper on boards with circular tracks omit .N rather
    /// than acquiring an arbitrary or incomplete net name.
    /// Straight slots are routed in the drill file for their plating.
    /// Metal-base boards emit only front artwork and refuse drilled features until metal-base
    /// drilling has a manufacturing profile; exporting them as conventional plated holes is unsafe.
    pub fn fabrication(self) -> Result<Fabrication, String> {
        self.fabrication_selection(Selection::default(), Build::default())
    }

    /// Produce exactly the selected output kinds, with a consistent coordinate frame.
    /// Resolve layer IDs at generation time so stale selections cannot silently omit files.
    /// A configuration or recipe that selects assembly layers appends one Gerber X3 component
    /// layer per populated side, in this frame and under the configuration's file stem. One that
    /// selects the test netlist adds it after the drill files and schedules. When such
    /// a file cannot be generated the whole set is refused and no file is returned. Reading the
    /// package back, once it is a ZIP, runs through [`review_assembly_archive`] before files are
    /// returned.
    fn fabrication_selection(self, selection: Selection<'_>, build: Build<'_>) -> Result<Fabrication, String> {
        self.plotted_fabrication(selection, build, None)
    }

    /// Resolve the same frame for a separate placement file without generating the Gerbers.
    pub(super) fn assembly_origin(self, content: Option<&Content>) -> Result<Resolved, String> {
        let Some(content) = content else { return self.placement_origin() };
        if content.panel.is_some() {
            return Err("Assembly placement is for one board. Clear the panel before exporting assembly files.".into());
        }
        let selection = Selection::output_setup(Some(content));
        let layers = self.layers();
        Self::validate_selection(selection, &layers)?;
        self.selected_profile(selection, &layers).map(|(origin, _)| origin)
    }

    /// Resolve the coordinate frame a saved output recipe uses without generating its files.
    pub(super) fn recipe_origin(self, recipe: &Recipe) -> Result<Resolved, String> {
        let selection = Selection(Some(ConfiguredSelection {
            content: &recipe.content,
            origin_source: OriginSource::Recipe { recipe: recipe.id },
            snapshot_header: "",
            zone_fill: None,
        }));
        let layers = self.layers();
        Self::validate_selection(selection, &layers)?;
        self.selected_profile(selection, &layers).map(|(origin, _)| origin)
    }

    /// Resolve a saved recipe's frame for its placement file: its origin, or the board's when it
    /// has none, measured against the profile layers the recipe selects, as its Gerbers are. A
    /// recipe that selects no outline layer uses the board-wide profile.
    pub(super) fn recipe_assembly_origin(self, recipe: &Recipe) -> Result<Resolved, String> {
        if recipe.content.panel.is_some() {
            return Err("Assembly placement is for one board. Clear the panel before exporting assembly files.".into());
        }
        let layers = self.layers();
        let selection = Selection(Some(ConfiguredSelection {
            content: &recipe.content,
            origin_source: OriginSource::Recipe { recipe: recipe.id },
            snapshot_header: "",
            zone_fill: None,
        }));
        if !selection.purpose(&layers, LayerPurpose::Outline, None) {
            let configured = recipe.content.origin.map(|anchor| (anchor, OriginSource::Recipe { recipe: recipe.id }));
            return self.resolve_output_origin(configured, None);
        }
        self.selected_profile(selection, &layers).map(|(origin, _)| origin)
    }

    fn validate_selection(selection: Selection<'_>, layers: &[Layer]) -> Result<(), String> {
        if let Some(content) = selection.content() {
            if content.units != Units::Mm {
                return Err("Gerber and drill generation currently supports millimeters. Choose Millimeters to generate this recipe.".into());
            }
            if content.assembly_profile.is_some() {
                return Err(
                    "Assembly profiles apply to assembly outputs. Clear the profile to generate Gerber and drill files from this recipe.".into()
                );
            }
            for id in &content.gerber_layers {
                let layer = layers.iter().find(|layer| layer.id == *id).ok_or_else(|| format!("The recipe's Gerber layer {id} is unavailable."))?;
                if !supports_gerber_layer(layer) {
                    return Err(format!("Gerber generation does not support the {} layer.", layer.name));
                }
            }
        }
        Ok(())
    }

    /// Only the closed contours plotted in the profile file can move its lower-left anchor.
    fn selected_profile(self, selection: Selection<'_>, layers: &[Layer]) -> Result<(Resolved, Option<Vec<Drawing>>), String> {
        let selected = selection.purpose(layers, LayerPurpose::Outline, None);
        let mut profile = self.profile_drawings()?;
        profile.retain(|drawing| drawing.closed && selection.layer(drawing.layer));
        if selected && profile.is_empty() {
            return Err(OUTLINE_REQUIRED.into());
        }
        let profile = selected.then_some(profile);
        let configured_origin = selection.0.and_then(|configured| configured.content.origin.map(|anchor| (anchor, configured.origin_source)));
        let origin = self.resolve_output_origin(configured_origin, profile.as_deref())?;
        Ok((origin, profile))
    }

    /// [`Self::fabrication_selection`], also adding what each Gerber layer draws to `plots`, so
    /// another format can describe the same shapes.
    fn plotted_fabrication(self, selection: Selection<'_>, build: Build<'_>, plots: Option<&mut Vec<plot::Plot>>) -> Result<Fabrication, String> {
        job::finish(self.write_fabrication(selection, build, false, plots, |_, _| {}))
    }

    /// Perturb the written drill text before it is checked and returned.
    #[cfg(test)]
    fn fabrication_with_drill_hook(self, drill_hook: impl FnOnce(&mut String, &mut Option<String>)) -> Result<Fabrication, String> {
        job::finish(self.write_fabrication(Selection::default(), Build::default(), false, None, drill_hook))
    }

    /// Write the chosen fabrication files, recording the plots when `plots` is given. Refuses a board
    /// with machining the files cannot describe before writing any. Blind and buried vias get a
    /// plated drill file for each pair of copper layers they run between, and copper only on the
    /// layers they reach. Refuse a selection that produces no files after board-specific omissions
    /// and optional test netlist and assembly output.
    async fn write_fabrication(
        self,
        selection: Selection<'_>,
        build: Build<'_>,
        neutral_nets: bool,
        mut plots: Option<&mut Vec<plot::Plot>>,
        drill_hook: impl FnOnce(&mut String, &mut Option<String>),
    ) -> Result<Fabrication, String> {
        let recording = plots.is_some();
        self.require_post_machining_support()?;
        let layers = self.layers();
        Self::validate_selection(selection, &layers)?;
        let has_copper = layers.iter().any(|layer| layer.purpose == LayerPurpose::Copper && selection.layer(layer.id));
        if selection.0.is_none() || has_copper {
            self.require_no_teardrops()?;
        }
        let etched_copper = if has_copper { self.etched_footprint_copper()? } else { Vec::new() };
        let board = &self.project().board;
        let has_plated_slots =
            board.footprints().iter().filter_map(|footprint| board.definition_for(footprint)).any(|definition| definition.has_plated_slots());
        let metal_base = self.setup().is_some_and(super::setup::BoardSetup::has_metal_base);
        if metal_base
            && (has_plated_slots
                || !self.vias().is_empty()
                || self.footprints().flat_map(|footprint| footprint.pads).any(|pad| pad.drill_nm.is_some() || pad.plated_slot.is_some()))
        {
            return Err(
                "Metal-base drill tooling and clearance are not supported; remove drilled features before generating fabrication outputs.".into()
            );
        }
        let setup = self.setup().ok_or("Initialize the board setup before generating fabrication outputs.")?;
        let copper: Vec<_> = setup.layers().iter().filter(|layer| layer.purpose == LayerPurpose::Copper).collect();
        let order = copper_order(setup);
        // Copper export visits only the setup's copper layers. Edits and open keep arcs on them;
        // should a snapshot still hold an arc elsewhere, refuse rather than silently drop it.
        if has_copper {
            let emitted: BTreeSet<Uuid> = order.iter().copied().filter(|id| copper.iter().any(|layer| layer.id == *id)).collect();
            if let Some(arc) = self.arc_tracks().iter().find(|arc| !emitted.contains(&arc.layer)) {
                return Err(format!(
                    "Cannot export circular track {}: its layer {} is not a copper layer of the board setup; no files were generated.",
                    arc.id, arc.layer
                ));
            }
        }
        let (origin, mut closed_outline) = self.selected_profile(selection, &layers)?;
        let panel = selection.content().and_then(|content| content.panel.as_ref());
        let layout = if let Some(panel) = panel {
            let layout = panel.layout(self)?;
            if layout.invalid {
                return Err(layout.findings.join("\n"));
            }
            layout
        } else {
            super::panel::Layout { copies: vec![Default::default()], ..Default::default() }
        };
        let frame = origin.frame();
        if panel.is_some()
            && let Some(profile) = &mut closed_outline
        {
            let originals = std::mem::take(profile);
            for drawing in &originals {
                for copy in &layout.copies {
                    profile.push(copy.drawing(drawing));
                }
            }
            for rail in &layout.rails {
                profile.push(Drawing { points: rail.clone(), arcs: Vec::new(), stroke_nm: Some(OUTLINE_NM), ..originals[0].clone() });
            }
        }
        let outline_view = closed_outline.as_deref().map(|profile| OutlineView::new(frame, profile).ok_or(OUTLINE_REQUIRED)).transpose()?;
        let (mut plated, mut spans, mut non_plated) = if selection.drill() {
            let (through, spans) = self.plated_drill_files(&order)?;
            (through, spans, self.non_plated_drill_hits()?)
        } else if metal_base {
            (BTreeMap::new(), BTreeMap::new(), self.non_plated_drill_hits()?)
        } else {
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new())
        };
        if metal_base && (!non_plated.is_empty() || !layout.holes.is_empty()) {
            return Err(
                "Metal-base drill tooling and clearance are not supported; remove drilled features before generating fabrication outputs.".into()
            );
        }
        if panel.is_some() && selection.drill() {
            for hits in plated.values_mut().chain(spans.values_mut().flat_map(BTreeMap::values_mut)).chain(non_plated.values_mut()) {
                let original = std::mem::take(hits);
                for copy in &layout.copies {
                    hits.extend(original.iter().map(|pair| pair.map(|p| copy.point(p))));
                }
            }
            for &(at, diameter) in &layout.holes {
                non_plated.entry(DrillTool { diameter_nm: diameter, finished: None }).or_default().push([at; 2]);
            }
        }
        let frame_id = same_coordinates_id(origin);
        let base = selection.content().map_or_else(|| file_part(&self.project().name), |content| content.file_stem.clone());
        let snapshot_header = selection.snapshot_header();
        let routed_nets = if has_copper {
            let mut builder = RoutedNetsBuilder::new(self);
            while !builder.step(256) {
                yield_unit().await;
            }
            builder.finish(self)
        } else {
            RoutedNets::default()
        };
        let nets = &routed_nets;
        let zone_fill = selection.0.and_then(|configured| configured.zone_fill).cloned().unwrap_or_else(|| self.capture_zone_fill());
        let pours = if has_copper {
            pours::Pours::new(self, zone_fill.clone(), frame, recording, |net, layer| {
                let layer = copper.iter().find(|candidate| candidate.id == layer).map_or("an unknown layer", |layer| layer.name.as_str());
                match nets.zone(net).net.filter(|name| !name.is_empty()) {
                    Some(net) => format!("copper zone of net {net} on {layer}"),
                    None => format!("copper zone on {layer}"),
                }
            })?
        } else {
            pours::Pours::default()
        };
        let needs_pads = selection.0.is_none()
            || layers
                .iter()
                .any(|layer| selection.layer(layer.id) && matches!(layer.purpose, LayerPurpose::Copper | LayerPurpose::Mask | LayerPurpose::Paste));
        // Footprints whose part this build leaves off, when their paste is to be left out. A
        // placement without a schematic part has no fitted choice and keeps its paste.
        let without_paste: BTreeSet<String> = if build.skip_unfitted_paste {
            let project = self.project();
            let unfitted = |placed: &&super::Footprint| {
                placed.schematic_owner().and_then(|owner| project.components.get(&owner)).is_some_and(|part| !Variant::fits(build.variant, part))
            };
            board.footprints().iter().filter(unfitted).map(|placed| format!("footprint-{}", placed.id)).collect()
        } else {
            BTreeSet::new()
        };
        let pads: Vec<_> = if needs_pads {
            self.footprints()
                .flat_map(|footprint| {
                    let placement = self.placement(&footprint.id);
                    let unconnected: BTreeSet<_> = placement.into_iter().flat_map(|placed| &placed.unconnected_pads).map(String::as_str).collect();
                    let reference = placement.and_then(super::Footprint::schematic_owner).map(|_| footprint.reference);
                    let placed_cardinal = footprint.rotation.is_multiple_of(90);
                    let pasted = !without_paste.contains(&footprint.id);
                    footprint.pads.into_iter().filter_map(move |pad| {
                        pad.copper?;
                        let has_pin = !unconnected.contains(pad.number.as_str());
                        let net = nets.pad_name(&footprint.id, &pad.number);
                        Some((pad, placed_cardinal, reference.clone(), has_pin, net, pasted))
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        if let Some(message) = pads.iter().find_map(|(pad, ..)| pad.aperture_error()) {
            return Err(format!("Cannot resolve pad process opening: {message}"));
        }
        let process_graphics: Vec<_> = if board.definitions.values().any(|definition| {
            definition.layer_artwork.iter().any(|item| {
                matches!(
                    item.layer(),
                    super::user_artwork::LayerRef::Technical {
                        purpose: super::user_artwork::TechnicalPurpose::Mask
                            | super::user_artwork::TechnicalPurpose::Paste
                            | super::user_artwork::TechnicalPurpose::Adhesive,
                        ..
                    }
                )
            })
        }) {
            self.footprints().flat_map(|footprint| footprint.user_graphics).collect()
        } else {
            Vec::new()
        };
        let fitted_graphics: Vec<_> = if without_paste.is_empty() || process_graphics.is_empty() {
            Vec::new()
        } else {
            self.footprints().filter(|footprint| !without_paste.contains(&footprint.id)).flat_map(|footprint| footprint.user_graphics).collect()
        };
        let paste_graphics = if without_paste.is_empty() { &process_graphics } else { &fitted_graphics };
        let arcs_by_layer = if has_copper { group_arcs_by_layer(self.arc_tracks()) } else { BTreeMap::new() };
        let mut files = Vec::new();
        let net_names = if neutral_nets {
            // Number the names of every copper object on the board, independent of the order
            // in which layers and objects are written.
            let pad_names = pads.iter().map(|(.., net, _)| *net);
            let tracks = self.tracks().iter().map(|track| track.id);
            let routed = tracks.chain(self.vias().iter().map(|via| via.id)).filter_map(|id| nets.object(id).net);
            let zones = self.zones().iter().filter_map(|zone| nets.zone(zone.net).net);
            let mut distinct = BTreeSet::new();
            for name in pad_names.chain(routed).chain(zones) {
                if !name.is_empty() && !distinct.contains(name) {
                    distinct.insert(name.to_owned());
                }
                yield_unit().await;
            }
            NetNames::from_sorted_set(distinct)
        } else {
            NetNames::Design
        };

        for (index, layer_id) in order.iter().enumerate() {
            if !selection.layer(*layer_id) {
                continue;
            }
            let Some(layer) = copper.iter().find(|layer| layer.id == *layer_id) else { continue };
            let mut gerber = Gerber::for_layout(frame, &layout, recording);
            let outer = index == 0 || index + 1 == order.len();
            for (pad, placed_cardinal, reference, has_pin, net, _) in &pads {
                yield_unit().await;
                let Some(land) = pad.copper_land_on(layer.id) else { continue };
                // Plated through-hole lands keep their function on inner copper, but .P describes
                // part pins on outer copper, not inner plated lands (§5.6.14). The pad-derived
                // mask opening does not shrink the mounting-side copper land (CuDef).
                let function = if pad.through_hole { ApertureFunction::ThroughHolePad } else { ApertureFunction::SmdPad };
                let number = if *has_pin { pad.number.as_str() } else { "" };
                let pin = outer.then_some(number);
                gerber.object(
                    Object { net: net_names.rename(Some(net)), component: reference.as_ref().map(|reference| (reference.as_ref(), pin)) },
                    |gerber| {
                        if let Some(record) = &mut gerber.record {
                            record.set_pin(number);
                        }
                        gerber.pad(&land, *placed_cardinal && land.cardinal, function)
                    },
                )?;
            }
            for (reference, path) in etched_copper.iter().filter(|(_, path)| path.layer == *layer_id) {
                gerber.object(Object { net: None, component: Some((reference, None)) }, |gerber| {
                    gerber.region(&path.points, ApertureFunction::EtchedComponent);
                });
            }
            let mut tracks: Vec<_> = self.tracks().iter().filter(|track| track.layer == layer.id).collect();
            tracks.sort_by_key(|track| (track.width_nm, track.id));
            for track in tracks {
                yield_unit().await;
                gerber.object(net_names.object(routed_nets.object(track.id)), |gerber| {
                    gerber.stroke(&[track.start, track.end], track.width_nm, Some(ApertureFunction::Conductor));
                });
            }
            for &arc in arcs_by_layer.get(&layer.id).into_iter().flatten() {
                #[cfg(test)]
                ARC_EXPORT_VISITS.with(|count| count.set(count.get() + 1));
                gerber.object(routed_nets.object(arc.id), |gerber| gerber.arc(arc))?;
            }
            for via in self.vias().iter().filter(|via| via.reaches(layer.id)) {
                yield_unit().await;
                gerber.object(net_names.object(routed_nets.object(via.id)), |gerber| {
                    gerber.stroke(&[via.at], via.diameter_nm, Some(ApertureFunction::ViaPad))
                });
            }
            pours.write(&mut gerber, layer.id, nets, &net_names);
            if index == 0 {
                gerber.rail_marks(&layout);
            }
            let position = match (index, layer.side) {
                (_, Some(Side::Front)) => "Top",
                (_, Some(Side::Back)) => "Bot",
                _ => "Inr",
            };
            plot::keep(&mut plots, plot::Surface::Copper(layer.id), &mut gerber);
            files.push(Output {
                name: format!("{base}-{}.gbr", file_part(&layer.name)),
                contents: gerber.finish(&format!("Copper,L{},{position}", index + 1), "Positive", &frame_id, snapshot_header),
            });
        }

        let copper_count = files.len();
        let [front, back] = aperture_copper_faces(setup);
        for (side, label, layer) in [("Top", "Mask_Top", front), ("Bot", "Mask_Bottom", back)] {
            let surface = if side == "Top" { Side::Front } else { Side::Back };
            if (metal_base && surface == Side::Back) || !selection.purpose(&layers, LayerPurpose::Mask, Some(surface)) {
                continue;
            }
            let mut gerber = Gerber::for_layout(frame, &layout, recording);
            for (pad, placed_cardinal, ..) in &pads {
                let openings = opening_report::resolved_openings(pad, surface, layer, false)
                    .map_err(|message| format!("Cannot generate fabrication outputs: {message}."))?;
                for land in openings.lands() {
                    gerber.pad(land, *placed_cardinal && land.cardinal, ApertureFunction::Material)?;
                }
            }
            for via in self.vias() {
                let bottom = surface == Side::Back;
                if self.via_on_face(via, bottom) && self.via_protection(via).is_some_and(|protection| protection.opens_mask(bottom)) {
                    gerber.stroke(&[via.at], via.diameter_nm, Some(ApertureFunction::Material));
                }
            }
            for footprint in board.footprints() {
                let Some(definition) = board.definition_for(footprint) else { continue };
                let mounting = (surface == Side::Back) == footprint.bottom;
                for slot in &definition.mechanical_slots {
                    let open = if mounting { slot.mounting_mask } else { slot.opposite_mask };
                    if open && let Some(placed) = slot.resolve(footprint.point(slot.center), footprint.rotation, footprint.bottom) {
                        let ends = placed.cap_centres();
                        let points = if ends[0] == ends[1] { &ends[..1] } else { &ends[..] };
                        gerber.stroke(points, placed.width_nm(), Some(ApertureFunction::Material));
                    }
                }
            }
            board_graphics(&mut gerber, self, LayerPurpose::Mask, Some(surface), selection)?;
            footprint_process_graphics(&mut gerber, &process_graphics, &layers, LayerPurpose::Mask, surface, selection);
            if surface == Side::Front {
                gerber.rail_marks(&layout);
            }
            plot::keep(&mut plots, plot::Surface::Mask(surface), &mut gerber);
            files.push(Output {
                name: format!("{base}-{label}.gbr"),
                contents: gerber.finish(&format!("Soldermask,{side}"), "Negative", &frame_id, snapshot_header),
            });
        }
        for (side, label, layer) in [("Top", "Paste_Top", front), ("Bot", "Paste_Bottom", back)] {
            let surface = if side == "Top" { Side::Front } else { Side::Back };
            if (metal_base && surface == Side::Back) || !selection.purpose(&layers, LayerPurpose::Paste, Some(surface)) {
                continue;
            }
            let mut gerber = Gerber::for_layout(frame, &layout, recording);
            for (pad, placed_cardinal, ..) in pads.iter().filter(|(.., pasted)| *pasted) {
                let openings = opening_report::resolved_openings(pad, surface, layer, true)
                    .map_err(|message| format!("Cannot generate fabrication outputs: {message}."))?;
                for land in openings.lands() {
                    gerber.pad(land, *placed_cardinal && land.cardinal, ApertureFunction::Material)?;
                }
            }
            board_graphics(&mut gerber, self, LayerPurpose::Paste, Some(surface), selection)?;
            footprint_process_graphics(&mut gerber, paste_graphics, &layers, LayerPurpose::Paste, surface, selection);
            plot::keep(&mut plots, plot::Surface::Paste(surface), &mut gerber);
            files.push(Output {
                name: format!("{base}-{label}.gbr"),
                contents: gerber.finish(&format!("Paste,{side}"), "Positive", &frame_id, snapshot_header),
            });
        }

        // Ucamco Gerber 2026.05 §5.6.3 assigns glue spots to their own positive layer.
        for (side, position, label) in [(Side::Front, "Top", "Adhesive_Top"), (Side::Back, "Bot", "Adhesive_Bottom")] {
            if (metal_base && side == Side::Back) || !selection.purpose(&layers, LayerPurpose::Adhesive, Some(side)) {
                continue;
            }
            let mut glue = Gerber::for_layout(frame, &layout, recording);
            board_graphics(&mut glue, self, LayerPurpose::Adhesive, Some(side), selection)?;
            footprint_process_graphics(&mut glue, &process_graphics, &layers, LayerPurpose::Adhesive, side, selection);
            plot::keep(&mut plots, plot::Surface::Adhesive(side), &mut glue);
            if selection.0.is_some() || !glue.body.is_empty() {
                files.push(Output {
                    name: format!("{base}-{label}.gbr"),
                    contents: glue.finish(&format!("Glue,{position}"), "Positive", &frame_id, snapshot_header),
                });
            }
        }

        for (side, position, label) in [(Side::Front, "Top", "Silkscreen_Top"), (Side::Back, "Bot", "Silkscreen_Bottom")] {
            if (metal_base && side == Side::Back) || !selection.purpose(&layers, LayerPurpose::Silkscreen, Some(side)) {
                continue;
            }
            let mut silk = Gerber::for_layout(frame, &layout, recording);
            for footprint in self.footprints() {
                for graphic in footprint.graphics.iter().filter(|graphic| graphic.purpose == GraphicPurpose::Silkscreen && graphic.side == side) {
                    // Filled artwork is a region, like a filled board drawing, with its outline
                    // stroked only when it has a width.
                    if !graphic.triangles.is_empty() {
                        let outline = match graphic.points.as_slice() {
                            [first, .., last] if first == last => &graphic.points[..graphic.points.len() - 1],
                            points => points,
                        };
                        silk.region(outline, ApertureFunction::Material);
                        if graphic.stroke_nm.is_some_and(|width| width <= 0) {
                            continue;
                        }
                    }
                    let mut points = graphic.points.clone();
                    if graphic.closed && points.len() > 2 {
                        points.push(points[0]);
                    }
                    silk.stroke(&points, graphic.stroke_nm.unwrap_or(DEFAULT_SILK_NM), Some(ApertureFunction::Material));
                }
            }
            board_graphics(&mut silk, self, LayerPurpose::Silkscreen, Some(side), selection)?;
            plot::keep(&mut plots, plot::Surface::Silkscreen(side), &mut silk);
            files.push(Output {
                name: format!("{base}-{label}.gbr"),
                contents: silk.finish(&format!("Legend,{position}"), "Positive", &frame_id, snapshot_header),
            });
        }

        // Gerber 2026.05 §§5.6.3 and 6.5 reserve the Profile file for the physical outline.
        if let Some(closed_outline) = closed_outline {
            let mut profile = Gerber::new(frame);
            for drawing in closed_outline {
                profile.stroke_drawing(drawing, ApertureFunction::Profile)?;
            }
            files
                .push(Output { name: format!("{base}-Outline.gbr"), contents: profile.finish("Profile,NP", "Positive", &frame_id, snapshot_header) });
        }
        let all = [1, order.len()];
        let drill_chart = DrillChart::new(&plated, &spans, &non_plated);
        let drill_census = if selection.drill() && !metal_base {
            let mut pth = drill_file(frame, &frame_id, DrillPlating::Plated, all, all[1], plated);
            let mut npth = (!non_plated.is_empty()).then(|| drill_file(frame, &frame_id, DrillPlating::NonPlated, all, all[1], non_plated));
            drill_hook(&mut pth, &mut npth);
            let spans: Vec<([usize; 2], String)> = spans
                .into_iter()
                .map(|(layers, holes)| (layers, drill_file(frame, &frame_id, DrillPlating::Plated, layers, all[1], holes)))
                .collect();
            let census = DrillCensus::verify(&drill_chart, &pth, &spans, npth.as_deref());
            files.push(Output { name: format!("{base}-PTH.drl"), contents: pth });
            for ([first, last], contents) in spans {
                files.push(Output { name: format!("{base}-PTH-L{first}-L{last}.drl"), contents });
            }
            if let Some(contents) = npth {
                files.push(Output { name: format!("{base}-NPTH.drl"), contents });
            }
            for (plated, suffix) in [(false, NPTH_MACHINING_SUFFIX), (true, PTH_MACHINING_SUFFIX)] {
                if let Some(contents) = machining_schedule(frame, self.machined_recesses_for(Some(plated)), &layout.copies) {
                    files.push(Output { name: format!("{base}{suffix}"), contents });
                }
            }
            if let Some(contents) = via_schedule::schedule(self, frame, &layout.copies)? {
                files.push(Output { name: format!("{base}{}", via_schedule::SUFFIX), contents });
            }
            Some(census)
        } else {
            None
        };
        if selection.test_netlist() {
            files.push(Output { name: format!("{base}{}", test_netlist::SUFFIX), contents: self.test_netlist(frame, &frame_id, zone_fill.clone())? });
        }
        if selection.assembly_layers() {
            // Same snapshot, origin and frame identity as the files above, so one package reads
            // back registered; a refusal here discards the whole set.
            files.extend(self.part_layers_in(origin, base, Some(&frame_id), true, snapshot_header, build.variant)?.files);
        }
        if files.is_empty() {
            return Err("The selected fabrication outputs produce no files for this board. Select front copper or the board outline.".into());
        }
        if panel.is_some() {
            mark_panel_copies(&mut files, frame, &layout.copies);
        }
        unique_file_names(&mut files, copper_count);
        Ok(Fabrication { origin, files, drill_chart, outline: outline_view, drill_census, panel_findings: layout.findings })
    }

    /// The plated and non-plated holes exactly as the drill files list them. Refused, as the drill
    /// export refuses them, when a drill or slot width rounds to zero at the 0.001 mm output
    /// resolution or a slot's endpoints coincide on the board grid.
    pub(super) fn drill_census(self) -> Result<[DrillHits; 2], String> {
        Ok([self.plated_drill_hits()?, self.non_plated_drill_hits()?])
    }

    /// Group via hits, plated pad drills and finished plated slots by tool, keyed by written diameter.
    fn plated_drill_hits(self) -> Result<DrillHits, String> {
        self.plated_drill_hits_with(|_| true)
    }

    /// The plated holes by drill file: through vias, pad drills and plated slots for the board-wide
    /// file, and each blind or buried via under the 1-based positions in `order` (the copper layers
    /// from the top) of the first and last layer its hole joins.
    ///
    /// # Errors
    /// Refuses a pad drill or slot the board-wide file cannot write, and a via whose end layer is
    /// not in `order`.
    fn plated_drill_files(self, order: &[Uuid]) -> Result<(DrillHits, BTreeMap<[usize; 2], DrillHits>), String> {
        let through = self.plated_drill_hits_with(|via| via.span.is_none())?;
        let mut spans = BTreeMap::<[usize; 2], DrillHits>::new();
        for via in self.vias() {
            let Some(span) = &via.span else { continue };
            let position = |layer: Uuid| {
                order.iter().position(|other| *other == layer).map(|index| index + 1).ok_or_else(|| {
                    format!("Via {} ends on a layer that is not copper of the board stackup; open Board Setup and choose its layers again.", via.id)
                })
            };
            let (a, b) = (position(span.start())?, position(span.end())?);
            let tool = DrillTool { diameter_nm: written_drill_nm(via.drill_nm), finished: None };
            spans.entry([a.min(b), a.max(b)]).or_default().entry(tool).or_default().push([via.at; 2]);
        }
        Ok((through, spans))
    }

    /// Like [`Self::plated_drill_hits`], with only the vias `include` accepts.
    fn plated_drill_hits_with(self, include: impl Fn(&Via) -> bool) -> Result<DrillHits, String> {
        let mut holes = DrillHits::new();
        for via in self.vias().iter().filter(|via| include(via)) {
            holes.entry(DrillTool { diameter_nm: written_drill_nm(via.drill_nm), finished: None }).or_default().push([via.at; 2]);
        }
        for pad in self.footprints().flat_map(|footprint| footprint.pads) {
            if let Some(drill) = pad.drill_nm {
                if drill < DRILL_UNIT_NM / 2 {
                    return Err(format!("Plated drill diameter {drill} nm rounds to zero at the 0.001 mm output resolution."));
                }
                let diameter_nm = written_drill_nm(drill);
                let finished = written_finished(pad.finished_hole, drill, diameter_nm, "Plated drill")?;
                holes.entry(DrillTool { diameter_nm, finished }).or_default().push([pad.center; 2]);
            }
            if let Some(slot) = pad.plated_slot {
                add_routed_opening(&mut holes, slot, pad.finished_hole, "Plated")?;
            }
        }
        Ok(holes)
    }

    /// Resolve mechanical openings from the pinned footprint with no copper or pad projection.
    /// A diameter below half the output unit would write an unusable zero tool size.
    fn non_plated_drill_hits(self) -> Result<DrillHits, String> {
        let board = &self.project().board;
        let mut holes = DrillHits::new();
        for footprint in board.footprints() {
            let Some(definition) = board.definition_for(footprint) else { continue };
            for hole in footprint.non_plated_holes(definition) {
                if hole.diameter_nm < DRILL_UNIT_NM / 2 {
                    return Err(format!(
                        "Non-plated drill diameter {} nm in footprint-{} rounds to zero at the 0.001 mm output resolution.",
                        hole.diameter_nm, footprint.id
                    ));
                }
                let diameter_nm = written_drill_nm(hole.diameter_nm);
                let finished = written_finished(hole.finished_hole, hole.diameter_nm, diameter_nm, "Non-plated drill")?;
                holes.entry(DrillTool { diameter_nm, finished }).or_default().push([hole.center; 2]);
            }
            for (_, slot) in footprint.mechanical_slots(definition) {
                add_routed_opening(&mut holes, slot, None, "Non-plated")?;
            }
        }
        Ok(holes)
    }
}

/// Starts the header comment that places one copy of a panel.
const PANEL_COPY: &str = "Panel copy ";

/// The number of panel copies a Gerber or drill file places, read from the comments that
/// [`mark_panel_copies`] puts at the start of its header. A single-board file has none.
/// Blank lines and indentation, which an edited file may have gained, do not end the search.
fn panel_copies(text: &str) -> usize {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .skip_while(|line| *line == "M48")
        .map_while(|line| line.strip_prefix("G04 ").or_else(|| line.strip_prefix("; ")))
        .filter(|comment| comment.starts_with(PANEL_COPY))
        .count()
}

/// Put the same row-major placement key in every layer, including empty ones.
/// The image of board (0, 0) and the rotation identify the whole transform even
/// when drills are sorted by tool rather than grouped by copy.
fn mark_panel_copies(files: &mut [Output], frame: Frame, copies: &[super::panel::Placement]) {
    let mut gerber = String::new();
    let mut drill = String::new();
    for (i, copy) in copies.iter().enumerate() {
        let origin = frame.to_output(copy.point(Point { x_nm: 0, y_nm: 0 }));
        let label = format!("{PANEL_COPY}{} origin X{} Y{} nm clockwise {} deg", i + 1, origin.x_nm, origin.y_nm, copy.rotation);
        let _ = writeln!(gerber, "G04 {label}*");
        let _ = writeln!(drill, "; {label}");
    }
    for file in files {
        if file.name.ends_with(".gbr") {
            file.contents.insert_str(0, &gerber);
        } else if file.name.ends_with(".drl") {
            file.contents.insert_str("M48\n".len(), &drill);
        }
    }
}

/// What one drill tool makes: its written diameter (see [`written_drill_nm`], so diameters that
/// round to the same 0.001 mm size share a tool) and the requirement its holes meet. Holes of one
/// diameter that must meet different requirements get a tool each. Tools sort by diameter, the
/// ordinary holes of a diameter first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct DrillTool {
    pub(super) diameter_nm: i64,
    pub(super) finished: Option<FinishedHole>,
}

/// Tool mapped to the cap centres of each finished opening. Equal centres are a drill.
pub(super) type DrillHits = BTreeMap<DrillTool, Vec<[Point; 2]>>;

/// Preserve a finished slot, refusing widths or cap centres lost before output.
fn add_routed_opening(
    holes: &mut DrillHits,
    slot: super::slot::ResolvedPlatedSlot,
    finished: Option<FinishedHole>,
    plating: &str,
) -> Result<(), String> {
    let width = slot.width_nm();
    if width < DRILL_UNIT_NM / 2 {
        return Err(format!("{plating} slot width {width} nm rounds to zero at the 0.001 mm output resolution."));
    }
    let [start, end] = slot.cap_centres();
    if start == end && slot.length_nm() != width {
        return Err(format!("{plating} slot endpoints coincide on the board coordinate grid."));
    }
    let diameter_nm = written_drill_nm(width);
    let finished = written_finished(finished, width, diameter_nm, &format!("{plating} slot"))?;
    holes.entry(DrillTool { diameter_nm, finished }).or_default().push([start, end]);
    Ok(())
}

/// The requirements of a hole authored at `authored_nm` as written for its tool of `written_nm`.
/// A tolerance is measured from the written size, so the finished sizes it allows are exactly the
/// authored ones; a hole already on the 0.001 mm grid keeps its tolerance unchanged.
///
/// # Errors
/// Refuses a tolerance narrower than the rounding, as the written size would lie outside it.
fn written_finished(finished: Option<FinishedHole>, authored_nm: i64, written_nm: i64, what: &str) -> Result<Option<FinishedHole>, String> {
    let Some(FinishedHole { tolerance: Some(Tolerance { plus_nm, minus_nm }), press_fit }) = finished else { return Ok(finished) };
    let shift = written_nm - authored_nm;
    let tolerance = Tolerance { plus_nm: plus_nm - shift, minus_nm: minus_nm + shift };
    if tolerance.plus_nm < 0 || tolerance.minus_nm < 0 {
        return Err(format!(
            "{what} size {authored_nm} nm with a tolerance of +{plus_nm}/-{minus_nm} nm cannot be written: the 0.001 mm tool size {written_nm} nm lies outside it."
        ));
    }
    Ok(Some(FinishedHole { tolerance: Some(tolerance), press_fit }))
}

/// Decimal places of drill tool diameters (0.001 mm). Hole and slot sizes are rounded to this.
pub(super) const DRILL_DECIMALS: usize = 3;
const DRILL_UNIT_NM: i64 = 10_i64.pow(6 - DRILL_DECIMALS as u32);
/// Decimal places of drill and machining coordinates: whole nanometres, the same resolution as
/// the Gerber layers (format 4.6), so a hole centre is written exactly in any output frame and
/// stays aligned with the Gerber features cut around it (XNC 2021.11 §2.6).
const DRILL_COORDINATE_DECIMALS: usize = 6;

/// Match the through-drill tool diameter written to both Excellon and the machining schedule.
pub(super) fn written_drill_nm(nm: i64) -> i64 {
    (nm + DRILL_UNIT_NM / 2).div_euclid(DRILL_UNIT_NM) * DRILL_UNIT_NM
}

/// Which drill file a hole is written to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DrillPlating {
    Plated,
    NonPlated,
}

/// Deterministic Gerber X2 `.SameCoordinates` GUID (§5.6.5) for one resolved export frame.
/// Derived from the resolved origin coordinates, axis convention and output unit so every
/// Gerber, PTH and NPTH file in an export shares one identifier, repeated exports in the same
/// frame stay identical, and moving the origin produces a distinct identifier.
fn same_coordinates_id(origin: Resolved) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"pcbcraft-same-coordinates/1\n");
    hasher.update(origin.axes.as_bytes());
    hasher.update(b"\nmm\n");
    hasher.update(origin.at.x_nm.to_le_bytes());
    hasher.update(origin.at.y_nm.to_le_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // Set RFC 9562 version 8 (custom deterministic) and RFC 4122 variant bits.
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).hyphenated().to_string()
}

const NPTH_MACHINING_SUFFIX: &str = "-NPTH-Machining.csv";
const PTH_MACHINING_SUFFIX: &str = "-PTH-Post-Plating.csv";
const MACHINING_HEADER: &str =
    "pilot_x_mm,pilot_y_mm,board_face,operation,pilot_diameter_mm,opening_diameter_mm,depth_from_face_mm,included_angle_deg";

/// Supplement through-drill output with stock-removal operations for the fabricator.
fn machining_schedule(
    frame: Frame,
    recesses: impl Iterator<Item = super::post_machining::ResolvedRecess>,
    copies: &[super::panel::Placement],
) -> Option<String> {
    use super::post_machining::Operation;
    let mut recesses: Vec<_> = recesses.collect();
    if recesses.is_empty() {
        return None;
    }
    recesses.sort_by_key(|r| (r.center.x_nm, r.center.y_nm, r.from_bottom, r.pilot_nm));
    let mut csv = format!("{MACHINING_HEADER}\n");
    for r in recesses {
        for copy in copies {
            let at = frame.to_output(copy.point(r.center));
            let face = if r.from_bottom { "bottom" } else { "top" };
            let (operation, diameter, depth, angle) = match r.operation {
                Operation::Counterbore { diameter_nm, depth_nm, .. } => ("counterbore", diameter_nm, mm(depth_nm, 6), String::new()),
                Operation::Countersink { diameter_nm, angle_mdeg, .. } => {
                    ("countersink", diameter_nm, String::new(), mm(i64::from(angle_mdeg) * 1000, 3))
                }
            };
            let _ = writeln!(
                csv,
                "{},{},{face},{operation},{},{},{depth},{angle}",
                mm(at.x_nm, DRILL_COORDINATE_DECIMALS),
                mm(at.y_nm, DRILL_COORDINATE_DECIMALS),
                mm(r.pilot_nm, DRILL_DECIMALS),
                mm(diameter, 6)
            );
        }
    }
    Some(csv)
}

/// Write one Excellon file from resolved through hits using absolute metric coordinates.
/// Coordinates are exact nanometres (six decimals) and tool diameters are 0.001 mm, so the
/// written hole centres do not depend on where the output origin is.
/// Tools are sorted by diameter, then by tolerance and press-fit, and hits in board coordinates,
/// independent of the output origin.
/// The header carries X2 file attributes as XNC standard comments (`; #@! `, XNC 2021.11 §4.1):
/// the generating software, the shared coordinate frame of this export's Gerber layers (Gerber
/// §5.6.5) and the file function spanning the 1-based copper `layers`, first and last (§5.6.3).
/// A plated file that does not run from the first to the last copper layer of the board is
/// `Blind` when it starts or ends on an outer layer and `Buried` otherwise, out of `copper`
/// copper layers in all.
/// A tool for holes with a tolerance or press-fit also carries the Gerber `.DrillTolerance`
/// (§5.6.11) and `.AperFunction` attributes as XNC tool attributes, cleared after the tool.
fn drill_file(frame: Frame, same_coordinates: &str, plating: DrillPlating, [first, last]: [usize; 2], copper: usize, mut holes: DrillHits) -> String {
    let depth = depth([first, last], copper);
    let (description, kind, function) = match plating {
        DrillPlating::Plated if depth == "Blind" => ("plated blind via", "PLATED", format!("Plated,{first},{last},Blind")),
        DrillPlating::Plated if depth == "Buried" => ("plated buried via", "PLATED", format!("Plated,{first},{last},Buried")),
        DrillPlating::Plated => ("plated", "PLATED", format!("Plated,{first},{last},PTH")),
        DrillPlating::NonPlated => ("non-plated", "NON_PLATED", format!("NonPlated,{first},{last},NPTH")),
    };
    let mut text = format!("M48\n; PCBcraft {description} drill file\n; TYPE={kind}\n");
    let _ = writeln!(text, "; #@! TF.GenerationSoftware,PCBcraft,PCBcraft,{}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(text, "; #@! TF.SameCoordinates,{same_coordinates}");
    let _ = writeln!(text, "; #@! TF.FileFunction,{function}");
    text.push_str("FMAT,2\nMETRIC\n");
    for (index, tool) in holes.keys().enumerate() {
        let finished = tool.finished.unwrap_or_default();
        if finished.press_fit {
            text.push_str("; #@! TA.AperFunction,ComponentDrill,PressFit\n");
        }
        if let Some(Tolerance { plus_nm, minus_nm }) = finished.tolerance {
            let _ = writeln!(text, "; #@! TA.DrillTolerance,{},{}", exact_mm(plus_nm), exact_mm(minus_nm));
        }
        let _ = writeln!(text, "T{}C{}", index + 1, mm(tool.diameter_nm, DRILL_DECIMALS));
        if tool.finished.is_some() {
            text.push_str("; #@! TD\n");
        }
    }
    text.push_str("%\nG90\nG05\n");
    for (index, points) in holes.values_mut().enumerate() {
        points.sort_by_key(|[a, b]| (a.x_nm, a.y_nm, b.x_nm, b.y_nm));
        let _ = writeln!(text, "T{}", index + 1);
        for [a, b] in points {
            let xy = |point| {
                let point = frame.to_output(point);
                format!("X{}Y{}", mm(point.x_nm, DRILL_COORDINATE_DECIMALS), mm(point.y_nm, DRILL_COORDINATE_DECIMALS))
            };
            let start = xy(*a);
            if a == b {
                let _ = writeln!(text, "{start}");
            } else {
                let end = xy(*b);
                // Ucamco XNC 2021.11 §§3.6–3.12. Use the finished width, after plating for PTH.
                let _ = writeln!(text, "G00{start}\nM15\nG01{end}\nM16\nG05");
            }
        }
    }
    text.push_str("M30\n");
    text
}

/// The copper layers of `setup` in physical stack order, top first.
fn copper_order(setup: &super::setup::BoardSetup) -> Vec<Uuid> {
    setup.stackup().strata.iter().filter_map(|stratum| if let Stratum::Copper { layer, .. } = stratum { Some(*layer) } else { None }).collect()
}

/// How a plated hole between the 1-based copper layers `first` and `last` of `copper` crosses the
/// board: `PTH` through all of them, `Blind` from an outer layer and `Buried` between inner ones.
fn depth([first, last]: [usize; 2], copper: usize) -> &'static str {
    match (first == 1, last == copper) {
        (true, true) => "PTH",
        (false, false) => "Buried",
        _ => "Blind",
    }
}

/// Pack the outputs and their `manifest.json` with fixed timestamps and Unix file metadata.
/// The same outputs give the same bytes. A reserved member name or encoding failure is an error.
pub fn zip(outputs: &[Output]) -> Result<Vec<u8>, String> {
    zip_selection(outputs, false)
}

// Test-only count of the archives compressed on this thread, so a test can pin that one export
// builds its package once.
#[cfg(test)]
thread_local! {
    static ARCHIVE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Archives compressed on this thread so far.
#[cfg(test)]
pub(crate) fn archive_builds() -> usize {
    ARCHIVE_BUILDS.with(std::cell::Cell::get)
}

/// Pack outputs with the same member integrity records and an optional selection marker.
fn zip_selection(outputs: &[Output], selected_outputs: bool) -> Result<Vec<u8>, String> {
    zip_with_manifest(outputs, &Manifest::from_outputs(outputs, selected_outputs))
}

fn zip_with_manifest(outputs: &[Output], manifest: &Manifest) -> Result<Vec<u8>, String> {
    #[cfg(test)]
    ARCHIVE_BUILDS.with(|count| count.set(count.get() + 1));
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};
    const MANIFEST_NAME: &str = "manifest.json";
    if outputs.iter().any(|output| output.name.eq_ignore_ascii_case(MANIFEST_NAME)) {
        return Err(format!("{MANIFEST_NAME} is reserved for fabrication integrity records"));
    }
    let manifest = serde_json::to_string_pretty(manifest).map_err(|error| error.to_string())?;
    let mut writer = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .system(zip::System::Unix)
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::default())
        .unix_permissions(0o644);
    for output in outputs {
        writer.start_file(&output.name, options).map_err(|e| e.to_string())?;
        writer.write_all(output.contents.as_bytes()).map_err(|e| e.to_string())?;
    }
    writer.start_file(MANIFEST_NAME, options).map_err(|e| e.to_string())?;
    writeln!(writer, "{manifest}").map_err(|e| e.to_string())?;
    writer.finish().map(|cursor| cursor.into_inner()).map_err(|e| e.to_string())
}

/// Read and parse `manifest.json` from a manufacturing ZIP (fabrication or assembly).
pub(crate) fn read_manifest_from_zip(bytes: &[u8]) -> Result<Manifest, String> {
    use std::io::{Cursor, Read as _};
    const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
    if bytes.len() > review::MAX_ZIP_BYTES {
        return Err("Manufacturing ZIP exceeds 64 MiB.".into());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|error| format!("Invalid manufacturing ZIP: {error}"))?;
    if archive.has_duplicate_names() {
        return Err("Manufacturing ZIP contains duplicate member names.".into());
    }
    let mut entry = archive.by_name("manifest.json").map_err(|_| "This ZIP has no PCBcraft manifest.json.".to_owned())?;
    if entry.size() > MAX_MANIFEST_BYTES {
        return Err("manifest.json exceeds the maximum supported size.".into());
    }
    let mut content = Vec::new();
    (&mut entry).take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut content).map_err(|error| format!("manifest.json: {error}"))?;
    if content.len() as u64 > MAX_MANIFEST_BYTES || content.len() as u64 != entry.size() {
        return Err("manifest.json: incorrect expanded size.".into());
    }
    serde_json::from_slice(&content).map_err(|error| format!("Invalid manufacturing manifest: {error}"))
}

/// Pack and verify a package that includes assembly layers through Manufacturing's reader,
/// returning the accepted archive bytes so an archive caller compresses and checks once.
fn review_assembly_archive(files: &[Output], manifest: &Manifest) -> Result<Archive, String> {
    let bytes = zip_with_manifest(files, manifest)?;
    Archive::reviewed(bytes).map_err(|error| format!("Manufacturing cannot open this package, so no files were generated: {error}"))
}

impl Session {
    /// Generate the addressed board's fabrication files without editing anything. This is the
    /// command path: in a read-only session a zone fill not yet calculated is poured in memory
    /// first, as [`Self::check_design`] does, without changing the revision, history or
    /// documents. An edit session refuses a pending fill, as Output Setup does.
    pub fn export_fabrication(&self, params: &Value) -> Result<Vec<Output>, CommandError> {
        if let Some(recipe) = requested_recipe(params)? {
            return self.generate_fabrication_recipe(params, recipe, true).map(|run| run.into_parts().0);
        }
        self.fabrication(params, true).map(|captured| captured.fabrication.files)
    }

    /// Validate a typed export command as in `execute`, capturing its ZIP directly for
    /// an interactive save instead of generating a second copy from the JSON report.
    pub fn export_board_archive(&self, id: &str, params: &Value) -> Result<Archive, CommandError> {
        self.authorize_command(id)?;
        let capture = match id {
            EXPORT_FABRICATION => Self::export_fabrication_archive,
            crate::EXPORT_ASSEMBLY => Self::export_assembly_archive,
            _ => return Err(CommandError::Unknown(id.to_owned())),
        };
        self.validate_project_command(id, params)?;
        capture(self, params)
    }

    /// Capture the addressed board's outputs and their manifest in one ZIP without editing.
    /// A package with assembly layers is returned as the exact bytes its read-back accepted, so
    /// that archive is built and reviewed once. Interactive hosts call this from the UI, so it
    /// never pours: a pending zone fill is refused and left to the host's Pour copper job.
    pub fn export_fabrication_archive(&self, params: &Value) -> Result<Archive, CommandError> {
        self.fabrication_archive(params, false)
    }

    /// Build the archive [`Self::export_fabrication_archive`] returns. With `pour_missing`, a
    /// read-only session first pours a zone fill not yet calculated in memory, as the command
    /// path does; otherwise a pending fill is refused.
    fn fabrication_archive(&self, params: &Value, pour_missing: bool) -> Result<Archive, CommandError> {
        if let Some(recipe) = requested_recipe(params)? {
            return self.generate_fabrication_recipe(params, recipe, pour_missing)?.into_archive().map_err(CommandError::Unavailable);
        }
        let captured = self.fabrication(params, pour_missing)?;
        captured.into_archive()
    }

    /// Capture and run one saved output recipe as a ZIP archive with an optional non-persisted
    /// one-off net-name replacement for interactive Output Setup exports. Preserves the captured
    /// recipe's snapshot headers and provenance without altering public recipe command validation.
    pub fn export_fabrication_recipe_archive(&self, params: &Value, neutral_net_names: bool) -> Result<Archive, CommandError> {
        let recipe =
            requested_recipe(params)?.ok_or_else(|| CommandError::InvalidParams("recipe must identify an output recipe by non-nil UUID".into()))?;
        self.generate_fabrication_recipe_with_neutral(params, recipe, false, neutral_net_names)?.into_archive().map_err(CommandError::Unavailable)
    }

    /// Capture and run one saved output recipe for the addressed board without editing or pouring
    /// missing copper zones. Interactive hosts call this from the UI, so a pending zone fill is
    /// refused and left to the host's Pour copper job.
    pub fn export_fabrication_recipe(&self, params: &Value) -> Result<GeneratedRun, CommandError> {
        let recipe =
            requested_recipe(params)?.ok_or_else(|| CommandError::InvalidParams("recipe must identify an output recipe by non-nil UUID".into()))?;
        self.generate_fabrication_recipe(params, recipe, false)
    }

    /// Capture and run one saved output recipe for the addressed board. With `pour_missing` in a
    /// read-only session, a zone fill not yet calculated is poured in memory before the capture,
    /// as [`Self::fabrication`] does for a supplied configuration.
    fn generate_fabrication_recipe(&self, params: &Value, recipe: Uuid, pour_missing: bool) -> Result<GeneratedRun, CommandError> {
        self.generate_fabrication_recipe_with_neutral(params, recipe, pour_missing, false)
    }

    fn generate_fabrication_recipe_with_neutral(
        &self,
        params: &Value,
        recipe: Uuid,
        pour_missing: bool,
        neutral_net_names: bool,
    ) -> Result<GeneratedRun, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        if pour_missing {
            let saved = project.output_recipes().iter().find(|saved| saved.id == recipe && saved.content.board == target.board);
            if let (Some(saved), Some(view)) = (saved, project.board_view(target)) {
                self.pour_missing_fill(view, Selection::output_setup(Some(&saved.content)))?;
            }
        }
        let capture = self.capture_fabrication_run(recipe, self.revision(), None)?;
        if capture.target() != target {
            return Err(CommandError::InvalidParams("The output recipe belongs to a different board.".into()));
        }
        capture.generate_for_build(Build::requested(project, params)?, neutral_net_names).map_err(CommandError::Unavailable)
    }

    /// An inline output configuration can select the board, but cannot override an explicit board ID.
    pub(super) fn output_board(&self, params: &Value) -> Result<(BoardView<'_>, Option<Content>), CommandError> {
        let project = self.open_project()?;
        let content = params.get("configuration").map(output_recipe::parse).transpose().map_err(CommandError::InvalidParams)?.flatten();
        let board = params.get("board").and_then(Value::as_str);
        let configured_board = content.as_ref().map(|content| content.board.to_string());
        let target = project.resolve_board(board.or(configured_board.as_deref()))?;
        if content.as_ref().is_some_and(|content| content.board != target.board) {
            return Err(CommandError::InvalidParams("The output configuration belongs to a different board.".into()));
        }
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        Ok((view, content))
    }

    /// Generate the addressed board's files and the origin they use, without editing. A package
    /// with assembly layers is built once, as the ZIP a caller would save, and read back through
    /// `Package::read` before anything is returned: Manufacturing parses a whole package under
    /// one shared budget, and one it could not open is refused here with the reader's reason. That
    /// archive is kept, so the caller saves the bytes the review accepted. With `pour_missing`
    /// in a read-only session, a board whose zone fill has not been calculated is poured in
    /// memory first; otherwise a pending fill is refused.
    fn fabrication(&self, params: &Value, pour_missing: bool) -> Result<Captured, CommandError> {
        let project = self.open_project()?;
        let (view, content) = self.output_board(params)?;
        let build = Build::requested(project, params)?;
        let selection = Selection::output_setup(content.as_ref());
        if pour_missing {
            self.pour_missing_fill(view, selection)?;
        }
        job::finish(Captured::inline(view, selection, build, params["neutral_net_names"] == true))
    }

    /// The name the desktop export suggests for this run's archive: the stem of the saved
    /// recipe or inline configuration, else the project name.
    pub fn fabrication_archive_name(&self, params: &Value) -> Result<String, CommandError> {
        let project = self.open_project()?;
        if let Some(recipe) = requested_recipe(params)? {
            let saved = project.output_recipes().iter().find(|saved| saved.id == recipe);
            return Ok(archive_name(saved.map_or(project.name.as_str(), |saved| saved.content.file_stem.as_str())));
        }
        let (_, content) = self.output_board(params)?;
        Ok(archive_name(content.as_ref().map_or(project.name.as_str(), |content| content.file_stem.as_str())))
    }

    /// Return file text, resolved origin, the drill chart, the drill census, the outline view and the same member
    /// records as the ZIP manifest. Saved recipe runs also return their captured run record.
    /// With `format: "zip"`, return instead the archive [`Self::export_fabrication_archive`]
    /// builds, as [`archive_reply`] describes it; an archive over [`MAX_ARCHIVE_REPLY_BYTES`]
    /// is refused as `cap_exceeded`. A saved recipe's archive reply also holds `run`, the record
    /// of the one capture that built that archive.
    pub(crate) fn fabrication_report(&self, params: &Value) -> Result<Value, CommandError> {
        if wants_archive(params) {
            if let Some(recipe) = requested_recipe(params)? {
                let generated = self.generate_fabrication_recipe(params, recipe, true)?;
                let run = json!(generated.record());
                let archive = generated.into_archive().map_err(CommandError::Unavailable)?;
                let mut reply = archive_reply(self.fabrication_archive_name(params)?, &archive, MAX_ARCHIVE_REPLY_BYTES)?;
                reply["run"] = run;
                return Ok(reply);
            }
            let archive = self.fabrication_archive(params, true)?;
            return archive_reply(self.fabrication_archive_name(params)?, &archive, MAX_ARCHIVE_REPLY_BYTES);
        }
        if let Some(recipe) = requested_recipe(params)? {
            let generated = self.generate_fabrication_recipe(params, recipe, true)?;
            let record = generated.record();
            let mut report = json!({
                "files": generated.files(),
                "origin": record.origin,
                "drill_chart": generated.drill_chart(),
                "drill_census": record.drill_census,
                "outline": generated.outline(),
                "manifest": record.manifest,
                "run": record,
            });
            if !generated.panel_findings.is_empty() {
                report["panel_findings"] = json!(generated.panel_findings);
            }
            return Ok(report);
        }
        Ok(self.fabrication(params, true)?.report())
    }

    /// In a read-only session, pour the board's zones in memory when `selection` writes copper or
    /// the test netlist and no fill has been calculated for the current source, through the same
    /// derived fill slot `pcb.check_design` uses (#1111). Edit sessions keep the pending-fill
    /// refusal. It changes no revision, history or project documents. It does nothing for a
    /// board without zones, for removed pours or for a fill that already completed, so exporting
    /// a poured board adds no work. A failed fill is left for `Pours::new` to refuse with its Pour
    /// copper retry hint, except in a read-only session, which cannot run Pour copper: there the
    /// failure is refused here with its reason only.
    fn pour_missing_fill(&self, view: BoardView<'_>, selection: Selection<'_>) -> Result<(), CommandError> {
        // Only a read-only session pours here. An edit session (headless or the live editor) can
        // run Pour copper, which the editor does off its thread; pouring synchronously here would
        // block a live editor until the fill finished.
        if self.scope() != crate::SessionScope::ReadOnly || view.zones().is_empty() || !view.zone_fill_enabled() {
            return Ok(());
        }
        let current = view.filled_zones();
        let needed = selection.test_netlist() || view.layers().iter().any(|layer| layer.purpose == LayerPurpose::Copper && selection.layer(layer.id));
        if matches!(current, Some(Ok(_))) || !needed {
            return Ok(());
        }
        let failure = match current {
            Some(Err(message)) => message,
            _ => match view.fill_for_check() {
                Ok(_) => return Ok(()),
                Err(message) => message,
            },
        };
        Err(CommandError::Unavailable(format!("Copper zones could not be poured: {failure} No fabrication files were generated.")))
    }
}

impl Captured {
    /// Share the writer, manifest and assembly review between direct and deferred exports.
    async fn inline(view: BoardView<'_>, selection: Selection<'_>, build: Build<'_>, neutral: bool) -> Result<Self, CommandError> {
        let fabrication = view.write_fabrication(selection, build, neutral, None, |_, _| {}).await.map_err(CommandError::Unavailable)?;
        let mut manifest = Manifest::from_outputs(&fabrication.files, selection.content().is_some());
        manifest.metal_base = !manifest.selected_outputs && view.setup().is_some_and(super::setup::BoardSetup::has_metal_base);
        build.record(&mut manifest);
        manifest.neutral_net_names = neutral;
        manifest.set_fabrication_origin(fabrication.origin.record().map_err(CommandError::Unavailable)?);
        let archive = match selection.content().filter(|content| content.assembly_layers) {
            Some(_) => Some(review_assembly_archive(&fabrication.files, &manifest).map_err(CommandError::Unavailable)?),
            None => None,
        };
        Ok(Self { fabrication, manifest, archive })
    }

    fn into_archive(self) -> Result<Archive, CommandError> {
        match self.archive {
            Some(archive) => Ok(archive),
            None => zip_with_manifest(&self.fabrication.files, &self.manifest).map(|bytes| Archive { bytes }).map_err(CommandError::Unavailable),
        }
    }

    fn report(self) -> Value {
        let Self { fabrication, manifest, .. } = self;
        let mut report = json!({
            "files": fabrication.files,
            "origin": fabrication.origin,
            "drill_chart": fabrication.drill_chart,
            "drill_census": fabrication.drill_census,
            "outline": fabrication.outline,
            "manifest": manifest,
        });
        if !fabrication.panel_findings.is_empty() {
            report["panel_findings"] = json!(fabrication.panel_findings);
        }
        report
    }
}

/// Extract an explicit recipe ID, refusing combinations with an inline configuration.
fn requested_recipe(params: &Value) -> Result<Option<Uuid>, CommandError> {
    crate::check_params(crate::command(EXPORT_FABRICATION).ok_or_else(|| CommandError::Unknown(EXPORT_FABRICATION.into()))?, params)?;
    let Some(value) = params.get("recipe") else {
        return Ok(None);
    };
    if has_selection(params) {
        return Err(CommandError::InvalidParams("Specify either recipe or configuration, not both.".into()));
    }
    serde_json::from_value::<Uuid>(value.clone())
        .ok()
        .filter(|id| !id.is_nil())
        .map(Some)
        .ok_or_else(|| CommandError::InvalidParams("recipe must identify an output recipe by non-nil UUID".into()))
}

/// A non-null configuration marks outputs as explicitly selected in the manifest.
fn has_selection(params: &Value) -> bool {
    params.get("configuration").is_some_and(|configuration| !configuration.is_null())
}

#[cfg(test)]
mod tests;
