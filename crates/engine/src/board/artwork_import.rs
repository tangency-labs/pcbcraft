//! One-time import of vector artwork onto a board layer, and of board outlines (#923).
//!
//! `pcb.import_artwork` reads SVG or DXF text ([`svg`], [`dxf`]) into contours, places them with
//! an explicit unit, scale, anchor, origin and mirror, and adds them to the board as ordinary
//! layer drawings in one undo step. Curves become straight pieces within a chord tolerance,
//! because board drawings don't store arcs yet. The import is exact or refused:
//!
//! - Anything the file draws that the import can't represent refuses the import with its
//!   location, unless the caller asks to skip it; the reply then lists what was left out.
//! - On a Board Outline layer every contour must be closed, must not cross or touch itself or
//!   another contour, and must not cross or touch the outline drawings that stay, on any
//!   outline layer. Existing arcs are checked as arcs.
//! - Solid fill (silkscreen only) follows each SVG element's fill rule, or even-odd for DXF, and
//!   keeps holes by splitting each filled region into simple polygons. Filled drawings carry no
//!   stroke, so the artwork keeps its exact size and `stroke_nm` isn't needed.
//! - Point and drawing counts stay within the board drawing limits; the refusal says by how much
//!   an import exceeds them.
//!
//! `dry_run` returns the same report and preview geometry without changing the project.

use super::{
    drawing::{self, Drawing, Drawings, dimensions::meets_edge},
    geometry::{ArcEdge, arc_bounds},
    setup::LayerPurpose,
    view::BoardView,
};
use crate::{CommandError, Project, Session, schematic::Point};
use pcbcraft_geometry::substrate::{self, BoardPoint, OutlinePath};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

mod curves;
mod dxf;
mod svg;
#[cfg(test)]
mod tests;

use curves::P;

/// Import SVG or DXF artwork onto a non-copper layer, or a board outline, in one undo step.
pub const IMPORT_ARTWORK: &str = "pcb.import_artwork";
/// The largest file text accepted, in bytes.
pub const MAX_TEXT_BYTES: usize = 4 << 20;
/// The default chord tolerance for curves, in nanometres on the board.
pub const DEFAULT_TOLERANCE_NM: i64 = 10_000;
/// The finest chord tolerance accepted, in nanometres.
pub const MIN_TOLERANCE_NM: i64 = 1_000;
/// The coarsest chord tolerance accepted, in nanometres.
pub const MAX_TOLERANCE_NM: i64 = 1_000_000;
/// The smallest scale factor accepted.
pub const MIN_SCALE: f64 = 0.001;
/// The largest scale factor accepted.
pub const MAX_SCALE: f64 = 1000.;
/// The most source layers one import may select.
const MAX_SOURCE_LAYERS: usize = 256;
/// The most points read from a file before placement, whatever the board limits; it bounds the
/// work spent on a file that would be refused anyway.
const MAX_READ_POINTS: usize = 4 * drawing::MAX_TOTAL_FILLED_POINTS;
/// The most pairs of edges one shape's contour check compares. Detailed artwork that fits on a
/// board needs a few million; thousands of contours nested in each other need far more.
const MAX_CONTACT_PAIRS: usize = 16_000_000;
/// Endpoints of open DXF pieces closer than this, in millimetres before scaling, join.
const JOIN_MM: f64 = 1e-4;
/// The most reasons a refusal names; the rest are counted.
const NAMED: usize = 20;

/// The source layer standing for what an SVG draws outside every listed group, when it has any.
/// It is empty, and an empty ID or label doesn't name a group, so no group in a file can be
/// mistaken for it.
pub const UNGROUPED: &str = "";

/// What to show people for a source layer: its name, or "(ungrouped)" for [`UNGROUPED`].
pub fn source_layer_label(name: &str) -> &str {
    if name == UNGROUPED { "(ungrouped)" } else { name }
}

/// The file format of the imported text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Svg,
    Dxf,
}

impl Format {
    pub const ALL: [Self; 2] = [Self::Svg, Self::Dxf];

    /// The parameter value.
    pub fn key(self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Dxf => "dxf",
        }
    }

    /// The choice a parameter value names. Keys are case-sensitive; an unknown one gives `None`.
    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|format| format.key() == key)
    }

    /// The format guessed from a file name's extension, ignoring case.
    pub fn from_file_name(name: &str) -> Option<Self> {
        let extension = name.rsplit_once('.')?.1.to_ascii_lowercase();
        Self::parse(&extension)
    }

    /// The name shown in messages: `SVG` or `DXF`.
    fn label(self) -> &'static str {
        match self {
            Self::Svg => "SVG",
            Self::Dxf => "DXF",
        }
    }
}

/// What one unit of the file measures, when the caller overrides the file's own declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Mm,
    Cm,
    M,
    In,
    Mil,
    Ft,
    Um,
    Pt,
    Px,
}

impl Unit {
    pub const ALL: [Self; 9] = [Self::Mm, Self::Cm, Self::M, Self::In, Self::Mil, Self::Ft, Self::Um, Self::Pt, Self::Px];

    /// The parameter value.
    pub fn key(self) -> &'static str {
        match self {
            Self::Mm => "mm",
            Self::Cm => "cm",
            Self::M => "m",
            Self::In => "in",
            Self::Mil => "mil",
            Self::Ft => "ft",
            Self::Um => "um",
            Self::Pt => "pt",
            Self::Px => "px",
        }
    }

    /// Millimetres per unit; a pixel is a CSS pixel, 1/96 inch, and a point 1/72 inch.
    pub fn mm(self) -> f64 {
        match self {
            Self::Mm => 1.,
            Self::Cm => 10.,
            Self::M => 1000.,
            Self::In => 25.4,
            Self::Mil => 0.0254,
            Self::Ft => 304.8,
            Self::Um => 0.001,
            Self::Pt => 25.4 / 72.,
            Self::Px => 25.4 / 96.,
        }
    }

    /// The choice a parameter value names. Keys are case-sensitive; an unknown one gives `None`.
    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|unit| unit.key() == key)
    }
}

/// The point of the placed artwork that lands on the origin: the file's own (0, 0), or a corner
/// or the centre of the placed artwork's bounding box. Top is toward negative board Y.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    FileOrigin,
    Center,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Anchor {
    pub const ALL: [Self; 6] = [Self::FileOrigin, Self::Center, Self::TopLeft, Self::TopRight, Self::BottomLeft, Self::BottomRight];

    /// The parameter value.
    pub fn key(self) -> &'static str {
        match self {
            Self::FileOrigin => "file_origin",
            Self::Center => "center",
            Self::TopLeft => "top_left",
            Self::TopRight => "top_right",
            Self::BottomLeft => "bottom_left",
            Self::BottomRight => "bottom_right",
        }
    }

    /// The choice a parameter value names. Keys are case-sensitive; an unknown one gives `None`.
    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|anchor| anchor.key() == key)
    }
}

/// How contours become drawings: stroked centre lines, or filled areas (silkscreen only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    Outline,
    Solid,
}

impl Fill {
    pub const ALL: [Self; 2] = [Self::Outline, Self::Solid];

    /// The parameter value.
    pub fn key(self) -> &'static str {
        match self {
            Self::Outline => "outline",
            Self::Solid => "solid",
        }
    }

    /// The choice a parameter value names. Keys are case-sensitive; an unknown one gives `None`.
    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|fill| fill.key() == key)
    }
}

/// How nested contours of one shape decide what is filled, as SVG's `fill-rule` does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FillRule {
    NonZero,
    EvenOdd,
}

/// One traced path in millimetres, Y down, before placement.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Contour {
    points: Vec<P>,
    closed: bool,
    /// Where it came from in the file, for refusals.
    source: String,
}

/// Contours painted together: one SVG element, or all of a DXF drawing's entities.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Shape {
    contours: Vec<Contour>,
    fill_rule: FillRule,
}

/// Something the file draws that the import can't represent, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Finding {
    what: String,
    location: String,
}

/// A file read into shapes, with what it couldn't represent and how its units were chosen.
#[derive(Clone, Debug, Default)]
pub(crate) struct Parsed {
    shapes: Vec<Shape>,
    unsupported: Vec<Finding>,
    /// Left out or changed without blocking the import, with how often.
    notes: BTreeMap<String, usize>,
    mm_per_unit: f64,
    units: String,
    units_source: String,
    /// Source layer names the file contains: DXF layers, SVG layer groups.
    layers: BTreeSet<String>,
    /// Whether open pieces meeting end to end form one contour, as CAD exports draw outlines.
    chain: bool,
}

impl Parsed {
    /// Count one more of `what` in the notes.
    fn note(&mut self, what: &str) {
        *self.notes.entry(what.to_owned()).or_default() += 1;
    }
}

/// What the readers need to know before tracing.
pub(crate) struct ReadOptions<'a> {
    /// The caller's unit, overriding the file's declaration.
    units: Option<Unit>,
    /// The chord tolerance in millimetres in the artwork's own frame, before scaling.
    tolerance_mm: f64,
    /// When nonempty, only these source layers are read.
    layers: &'a BTreeSet<String>,
    max_points: usize,
    /// Only list the file's layers; trace and report nothing else.
    names_only: bool,
}

/// The source layers `text` contains, whether or not the file can be imported: DXF layers, or an
/// SVG's Inkscape layers and top-level groups, with [`UNGROUPED`] when it also draws outside
/// them. Names are sorted.
///
/// # Errors
/// Returns why the text isn't a readable file of `format`.
pub fn source_layers(format: Format, text: &str) -> Result<Vec<String>, String> {
    let layers = BTreeSet::new();
    let options = ReadOptions { units: None, tolerance_mm: 1., layers: &layers, max_points: MAX_READ_POINTS, names_only: true };
    let parsed = match format {
        Format::Svg => svg::read(text, &options),
        Format::Dxf => dxf::read(text, &options),
    }?;
    Ok(parsed.layers.into_iter().collect())
}

/// Command parameters accepted by [`IMPORT_ARTWORK`], for discovery and validation.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Parameter {
    Format,
    Text,
    Units,
    Scale,
    Origin,
    Anchor,
    Fill,
    Tolerance,
    SourceLayers,
}

impl Parameter {
    /// The parameter's JSON schema.
    pub(crate) fn schema(self) -> Value {
        let coordinate = json!({"type":"integer","minimum":-crate::schematic::MAX_CENTER_NM,"maximum":crate::schematic::MAX_CENTER_NM});
        match self {
            Self::Format => json!({"type":"string","enum":Format::ALL.map(Format::key)}),
            Self::Text => json!({"type":"string","maxLength":MAX_TEXT_BYTES}),
            Self::Units => json!({"type":"string","enum":Unit::ALL.map(Unit::key)}),
            Self::Scale => json!({"type":"number","minimum":MIN_SCALE,"maximum":1000}),
            Self::Origin => {
                json!({"type":"object","properties":{"x_nm":coordinate,"y_nm":coordinate},"required":["x_nm","y_nm"],"additionalProperties":false})
            }
            Self::Anchor => json!({"type":"string","enum":Anchor::ALL.map(Anchor::key)}),
            Self::Fill => json!({"type":"string","enum":Fill::ALL.map(Fill::key)}),
            Self::Tolerance => json!({"type":"integer","minimum":MIN_TOLERANCE_NM,"maximum":MAX_TOLERANCE_NM}),
            Self::SourceLayers => {
                json!({"type":"array","maxItems":MAX_SOURCE_LAYERS,"uniqueItems":true,"items":{"type":"string","maxLength":256}})
            }
        }
    }

    /// Check a raw value against the schema's bounds before the command reads it.
    pub(crate) fn validate(self, value: &Value) -> Result<(), &'static str> {
        let text = value.as_str();
        let ok = match self {
            Self::Format => text.and_then(Format::parse).is_some(),
            Self::Text => text.is_some_and(|text| text.len() <= MAX_TEXT_BYTES),
            Self::Units => text.and_then(Unit::parse).is_some(),
            Self::Scale => value.as_f64().is_some_and(|scale| (MIN_SCALE..=MAX_SCALE).contains(&scale)),
            Self::Origin => serde_json::from_value::<Point>(value.clone()).is_ok_and(|point| crate::wire::valid_point(&point)),
            Self::Anchor => text.and_then(Anchor::parse).is_some(),
            Self::Fill => text.and_then(Fill::parse).is_some(),
            Self::Tolerance => value.as_i64().is_some_and(|nm| (MIN_TOLERANCE_NM..=MAX_TOLERANCE_NM).contains(&nm)),
            Self::SourceLayers => value.as_array().is_some_and(|names| {
                names.len() <= MAX_SOURCE_LAYERS
                    && names.iter().all(|name| name.as_str().is_some_and(|name| name.chars().count() <= 256))
                    && names.iter().filter_map(Value::as_str).collect::<BTreeSet<_>>().len() == names.len()
            }),
        };
        if ok {
            return Ok(());
        }
        Err(match self {
            Self::Format => "must be svg or dxf",
            Self::Text => "must be the file's UTF-8 text, at most 4 MiB",
            Self::Units => "must be mm, cm, m, in, mil, ft, um, pt or px",
            Self::Scale => "must be a number from 0.001 to 1000",
            Self::Origin => "must be a point with integer x_nm and y_nm within the board coordinate range",
            Self::Anchor => "must be file_origin, center, top_left, top_right, bottom_left or bottom_right",
            Self::Fill => "must be outline or solid",
            Self::Tolerance => "must be an integer from 1000 to 1000000 nanometres",
            Self::SourceLayers => "must list at most 256 distinct layer names",
        })
    }
}

/// The parsed command parameters.
#[derive(Clone, Debug)]
struct Options {
    format: Format,
    layer: Uuid,
    units: Option<Unit>,
    scale: f64,
    origin: Point,
    anchor: Anchor,
    mirror: bool,
    fill: Fill,
    stroke_nm: Option<i64>,
    tolerance_nm: i64,
    layers: BTreeSet<String>,
    replace_outline: bool,
    skip_unsupported: bool,
    dry_run: bool,
}

fn invalid(message: impl Into<String>) -> CommandError {
    CommandError::InvalidParams(message.into())
}

impl Options {
    /// Read the parameters, applying defaults: file units, scale 1, origin (0, 0) at the file's
    /// origin, outline fill and a 0.01 mm tolerance.
    fn parse(params: &Value) -> Result<Self, CommandError> {
        let flag = |name: &str| match params.get(name) {
            None => Ok(false),
            Some(value) => value.as_bool().ok_or_else(|| invalid(format!("`{name}` must be a boolean"))),
        };
        let keyed =
            |name: &str| params.get(name).map(|value| value.as_str().ok_or_else(|| invalid(format!("`{name}` must be a string")))).transpose();
        let format = keyed("format")?.and_then(Format::parse).ok_or_else(|| invalid("`format` must be svg or dxf"))?;
        let layer = serde_json::from_value(params["layer"].clone()).map_err(|error| invalid(format!("`layer` {error}")))?;
        let units = keyed("units")?.map(|key| Unit::parse(key).ok_or_else(|| invalid(format!("unknown unit `{key}`")))).transpose()?;
        let scale = match params.get("scale") {
            None => 1.,
            Some(value) => {
                value.as_f64().filter(|scale| (MIN_SCALE..=MAX_SCALE).contains(scale)).ok_or_else(|| invalid("`scale` must be from 0.001 to 1000"))?
            }
        };
        let origin = match params.get("origin") {
            None => Point { x_nm: 0, y_nm: 0 },
            Some(value) => serde_json::from_value::<Point>(value.clone())
                .ok()
                .filter(crate::wire::valid_point)
                .ok_or_else(|| invalid("`origin` must be a point within the board coordinate range"))?,
        };
        let anchor = keyed("anchor")?.map_or(Some(Anchor::FileOrigin), Anchor::parse).ok_or_else(|| invalid("unknown `anchor`"))?;
        let fill = keyed("fill")?.map_or(Some(Fill::Outline), Fill::parse).ok_or_else(|| invalid("`fill` must be outline or solid"))?;
        let stroke_nm = params
            .get("stroke_nm")
            .map(|value| {
                value
                    .as_i64()
                    .filter(|width| (super::track::MIN_WIDTH_NM..=super::track::MAX_WIDTH_NM).contains(width))
                    .ok_or_else(|| invalid("`stroke_nm` must be a supported line width in nanometres"))
            })
            .transpose()?;
        let tolerance_nm = match params.get("tolerance_nm") {
            None => DEFAULT_TOLERANCE_NM,
            Some(value) => value
                .as_i64()
                .filter(|nm| (MIN_TOLERANCE_NM..=MAX_TOLERANCE_NM).contains(nm))
                .ok_or_else(|| invalid("`tolerance_nm` must be from 1000 to 1000000"))?,
        };
        let layers = match params.get("source_layers") {
            None => BTreeSet::new(),
            Some(value) => serde_json::from_value(value.clone()).map_err(|error| invalid(format!("`source_layers` {error}")))?,
        };
        Ok(Self {
            format,
            layer,
            units,
            scale,
            origin,
            anchor,
            mirror: flag("mirror")?,
            fill,
            stroke_nm,
            tolerance_nm,
            layers,
            replace_outline: flag("replace_outline")?,
            skip_unsupported: flag("skip_unsupported")?,
            dry_run: flag("dry_run")?,
        })
    }
}

/// A refusal naming up to [`NAMED`] reasons and counting the rest, with an optional hint.
fn refusal(head: &str, reasons: &[String], hint: Option<&str>) -> CommandError {
    let mut message = head.to_owned();
    for reason in reasons.iter().take(NAMED) {
        message.push_str("\n- ");
        message.push_str(reason);
    }
    if reasons.len() > NAMED {
        message.push_str(&format!("\n- and {} more", reasons.len() - NAMED));
    }
    if let Some(hint) = hint {
        message.push('\n');
        message.push_str(hint);
    }
    invalid(message)
}

/// A board point as text in millimetres.
fn mm(point: Point) -> String {
    format!("({:.3}, {:.3}) mm", point.x_nm as f64 / 1e6, point.y_nm as f64 / 1e6)
}

/// Join open contours whose ends meet within [`JOIN_MM`], in file order, reversing pieces as
/// needed. A chain that returns to its start becomes a closed contour. Closed contours pass
/// through unchanged.
fn chain(contours: Vec<Contour>) -> Vec<Contour> {
    let near = |a: P, b: P| (a[0] - b[0]).hypot(a[1] - b[1]) <= JOIN_MM;
    let cell = |p: P| ((p[0] / JOIN_MM).floor() as i64, (p[1] / JOIN_MM).floor() as i64);
    let (mut out, open): (Vec<Contour>, Vec<Contour>) = contours.into_iter().partition(|contour| contour.closed || contour.points.len() < 2);
    let mut index: BTreeMap<(i64, i64), Vec<usize>> = BTreeMap::new();
    for (piece, contour) in open.iter().enumerate() {
        for end in [contour.points[0], contour.points[contour.points.len() - 1]] {
            index.entry(cell(end)).or_default().push(piece);
        }
    }
    let mut used = vec![false; open.len()];
    for first in 0..open.len() {
        if used[first] {
            continue;
        }
        used[first] = true;
        let mut points = open[first].points.clone();
        let mut pieces = 1;
        loop {
            let end = points[points.len() - 1];
            if points.len() > 2 && near(end, points[0]) {
                break;
            }
            let (x, y) = cell(end);
            let next = (-1..=1)
                .flat_map(|dx| (-1..=1).map(move |dy| (x.saturating_add(dx), y.saturating_add(dy))))
                .filter_map(|key| index.get(&key))
                .flatten()
                .copied()
                .find(|&piece| !used[piece] && (near(open[piece].points[0], end) || near(open[piece].points[open[piece].points.len() - 1], end)));
            let Some(piece) = next else { break };
            used[piece] = true;
            pieces += 1;
            let mut extension = open[piece].points.clone();
            if !near(extension[0], end) {
                extension.reverse();
            }
            points.extend(extension.into_iter().skip(1));
        }
        let closed = points.len() > 3 && near(points[0], points[points.len() - 1]);
        if closed {
            points.pop();
        }
        let source =
            if pieces > 1 { format!("{} and {} more pieces joined end to end", open[first].source, pieces - 1) } else { open[first].source.clone() };
        out.push(Contour { points, closed, source });
    }
    out
}

/// One placed contour in board nanometres.
#[derive(Clone, Debug)]
struct Ring {
    points: Vec<Point>,
    closed: bool,
    source: String,
    /// Index of its shape in [`Parsed::shapes`].
    shape: usize,
}

/// Place every contour: mirror, scale, then move the anchor to the origin, rounding to whole
/// nanometres and dropping repeated points. Contours that collapse are counted in `notes`.
///
/// # Errors
/// Refuses empty artwork and artwork reaching outside the board coordinate range.
fn place(shapes: &[Shape], options: &Options, notes: &mut BTreeMap<String, usize>) -> Result<Vec<Ring>, CommandError> {
    let sign = if options.mirror { -1. } else { 1. };
    let scaled = |p: P| [p[0] * sign * options.scale, p[1] * options.scale];
    let mut bounds: Option<(P, P)> = None;
    for point in shapes.iter().flat_map(|shape| &shape.contours).flat_map(|contour| &contour.points) {
        let q = scaled(*point);
        bounds = Some(bounds.map_or((q, q), |(min, max)| ([min[0].min(q[0]), min[1].min(q[1])], [max[0].max(q[0]), max[1].max(q[1])])));
    }
    let Some((min, max)) = bounds else {
        return Err(invalid("The file contains no geometry this import can read."));
    };
    let anchor = match options.anchor {
        Anchor::FileOrigin => [0., 0.],
        Anchor::Center => [(min[0] + max[0]) / 2., (min[1] + max[1]) / 2.],
        Anchor::TopLeft => min,
        Anchor::TopRight => [max[0], min[1]],
        Anchor::BottomLeft => [min[0], max[1]],
        Anchor::BottomRight => max,
    };
    let limit = crate::schematic::MAX_CENTER_NM as f64;
    let mut rings = Vec::new();
    for (shape_index, shape) in shapes.iter().enumerate() {
        for contour in &shape.contours {
            let mut points: Vec<Point> = Vec::with_capacity(contour.points.len());
            for &point in &contour.points {
                let q = scaled(point);
                let (x, y) = (options.origin.x_nm as f64 + (q[0] - anchor[0]) * 1e6, options.origin.y_nm as f64 + (q[1] - anchor[1]) * 1e6);
                if !(x.is_finite() && y.is_finite() && x.abs() <= limit && y.abs() <= limit) {
                    return Err(invalid(format!(
                        "The artwork reaches outside the board coordinate range (±{:.1} mm) at {}. Check the units, scale and origin.",
                        limit / 1e6,
                        contour.source
                    )));
                }
                let placed = Point { x_nm: x.round() as i64, y_nm: y.round() as i64 };
                if points.last() != Some(&placed) {
                    points.push(placed);
                }
            }
            let mut closed = contour.closed;
            while closed && points.len() > 1 && points.first() == points.last() {
                points.pop();
            }
            if points.len() < 2 || (closed && points.len() < 3) {
                if closed && points.len() == 2 {
                    closed = false;
                } else {
                    *notes.entry("contours smaller than 1 nm left out".into()).or_default() += 1;
                    continue;
                }
            }
            rings.push(Ring { points, closed, source: contour.source.clone(), shape: shape_index });
        }
    }
    Ok(rings)
}

/// Split a path into drawings of at most `limit` points that meet end to end. A closed path that
/// fits stays closed; a longer one becomes open pieces around the loop.
fn chunks(points: &[Point], closed: bool, limit: usize) -> Vec<(Vec<Point>, bool)> {
    if points.len() <= limit {
        return vec![(points.to_vec(), closed)];
    }
    let mut path = points.to_vec();
    if closed {
        path.push(points[0]);
    }
    let mut out = Vec::new();
    let mut start = 0;
    while start + 1 < path.len() {
        let end = (start + limit - 1).min(path.len() - 1);
        out.push((path[start..=end].to_vec(), false));
        start = end;
    }
    out
}

/// Twice the signed area of a closed ring; positive is clockwise on the Y-down board.
fn twice_area(ring: &[Point]) -> i128 {
    (0..ring.len())
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            i128::from(a.x_nm) * i128::from(b.y_nm) - i128::from(b.x_nm) * i128::from(a.y_nm)
        })
        .sum()
}

/// Whether `p` lies inside `ring` by the crossing rule. Callers pass a vertex of a ring that
/// neither crosses nor touches `ring`.
fn contains(ring: &[Point], p: Point) -> bool {
    let mut inside = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[j]);
        if (a.y_nm > p.y_nm) != (b.y_nm > p.y_nm) {
            let lhs = i128::from(p.x_nm - a.x_nm) * i128::from(b.y_nm - a.y_nm);
            let rhs = i128::from(b.x_nm - a.x_nm) * i128::from(p.y_nm - a.y_nm);
            if (b.y_nm > a.y_nm && lhs < rhs) || (b.y_nm < a.y_nm && lhs > rhs) {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// The corners of the box around a nonempty path's vertices.
fn bounds(points: &[Point]) -> (Point, Point) {
    points.iter().fold((points[0], points[0]), |(min, max), p| {
        (Point { x_nm: min.x_nm.min(p.x_nm), y_nm: min.y_nm.min(p.y_nm) }, Point { x_nm: max.x_nm.max(p.x_nm), y_nm: max.y_nm.max(p.y_nm) })
    })
}

/// Twice the signed area of triangle `a`, `b`, `c`.
fn orient(a: Point, b: Point, c: Point) -> i128 {
    i128::from(b.x_nm - a.x_nm) * i128::from(c.y_nm - a.y_nm) - i128::from(b.y_nm - a.y_nm) * i128::from(c.x_nm - a.x_nm)
}

/// Whether collinear `p` lies within the bounding box of `a`–`b`.
fn within(a: Point, b: Point, p: Point) -> bool {
    (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&p.x_nm) && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&p.y_nm)
}

/// Where segments `a`–`b` and `c`–`d` cross or touch, if they do.
fn touch(a: Point, b: Point, c: Point, d: Point) -> Option<Point> {
    let (d1, d2, d3, d4) = (orient(c, d, a), orient(c, d, b), orient(a, b, c), orient(a, b, d));
    if d1.signum() * d2.signum() < 0 && d3.signum() * d4.signum() < 0 {
        let t = d1 as f64 / (d1 - d2) as f64;
        return Some(Point {
            x_nm: (a.x_nm as f64 + (b.x_nm - a.x_nm) as f64 * t).round() as i64,
            y_nm: (a.y_nm as f64 + (b.y_nm - a.y_nm) as f64 * t).round() as i64,
        });
    }
    [(d1, c, d, a), (d2, c, d, b), (d3, a, b, c), (d4, a, b, d)].into_iter().find(|&(o, s, e, p)| o == 0 && within(s, e, p)).map(|(.., p)| p)
}

/// Whether consecutive edges `a`–`s` and `s`–`c` run back over each other at `s`.
fn doubles_back(a: Point, s: Point, c: Point) -> bool {
    orient(a, s, c) == 0 && i128::from(a.x_nm - s.x_nm) * i128::from(c.x_nm - s.x_nm) + i128::from(a.y_nm - s.y_nm) * i128::from(c.y_nm - s.y_nm) > 0
}

/// The first place where closed rings cross or touch, themselves or each other, other than at
/// the shared vertex of consecutive edges: the two ring indices and the point. Edges are swept
/// along the axis on which fewer of them overlap, so a row or a column of shapes costs little.
///
/// # Errors
/// Refuses contours that overlap on both axes so much that comparing them would stall the
/// caller, before comparing any ([`MAX_CONTACT_PAIRS`]).
fn first_contact(rings: &[&[Point]]) -> Result<Option<(usize, usize, Point)>, CommandError> {
    struct Edge {
        ring: usize,
        index: usize,
        a: Point,
        b: Point,
    }
    let edges: Vec<Edge> = rings
        .iter()
        .enumerate()
        .flat_map(|(ring, points)| (0..points.len()).map(move |index| Edge { ring, index, a: points[index], b: points[(index + 1) % points.len()] }))
        .collect();
    let along_x = |edge: &Edge| (edge.a.x_nm.min(edge.b.x_nm), edge.a.x_nm.max(edge.b.x_nm));
    let along_y = |edge: &Edge| (edge.a.y_nm.min(edge.b.y_nm), edge.a.y_nm.max(edge.b.y_nm));
    // Edge order along an axis, and how many pairs overlap on it.
    let sweep = |span: &dyn Fn(&Edge) -> (i64, i64)| {
        let mut order: Vec<usize> = (0..edges.len()).collect();
        order.sort_by_key(|&i| span(&edges[i]).0);
        let pairs: usize =
            order.iter().enumerate().map(|(at, &i)| order.partition_point(|&j| span(&edges[j]).0 <= span(&edges[i]).1).saturating_sub(at + 1)).sum();
        (order, pairs)
    };
    let ((x_order, x_pairs), (y_order, y_pairs)) = (sweep(&along_x), sweep(&along_y));
    if x_pairs.min(y_pairs) > MAX_CONTACT_PAIRS {
        return Err(invalid("This artwork has too many contours inside or beside each other to check. Simplify it, or import it in parts."));
    }
    type Span<'a> = &'a dyn Fn(&Edge) -> (i64, i64);
    let (order, main, cross): (_, Span<'_>, Span<'_>) =
        if x_pairs <= y_pairs { (x_order, &along_x, &along_y) } else { (y_order, &along_y, &along_x) };
    for (at, &i) in order.iter().enumerate() {
        let e = &edges[i];
        let (end, (low, high)) = (main(e).1, cross(e));
        for f in order[at + 1..].iter().map(|&j| &edges[j]).take_while(|f| main(f).0 <= end) {
            let (f_low, f_high) = cross(f);
            if high < f_low || f_high < low {
                continue;
            }
            if e.ring == f.ring {
                let n = rings[e.ring].len();
                if (e.index + 1) % n == f.index {
                    if doubles_back(e.a, e.b, f.b) {
                        return Ok(Some((e.ring, f.ring, e.b)));
                    }
                    continue;
                }
                if (f.index + 1) % n == e.index {
                    if doubles_back(f.a, f.b, e.b) {
                        return Ok(Some((e.ring, f.ring, f.b)));
                    }
                    continue;
                }
            }
            if let Some(at) = touch(e.a, e.b, f.a, f.b) {
                return Ok(Some((e.ring, f.ring, at)));
            }
        }
    }
    Ok(None)
}

/// Describe a contact found by [`first_contact`] among `rings`.
fn contact_reason(rings: &[&Ring], (a, b, at): (usize, usize, Point)) -> String {
    if a == b {
        format!("a contour crosses or touches itself at {} ({})", mm(at), rings[a].source)
    } else {
        format!("contours cross or touch at {} ({}; {})", mm(at), rings[a].source, rings[b].source)
    }
}

/// Group non-crossing closed rings of one shape into filled regions: each outer boundary with
/// the holes directly inside it. A ring is an outer boundary when the fill rule fills its inside
/// but not its outside, a hole for the reverse; rings with the same fill on both sides draw no
/// edge. Returns the regions and how many rings drew no edge.
fn regions(rings: &[&[Point]], rule: FillRule) -> (Vec<(usize, Vec<usize>)>, usize) {
    let n = rings.len();
    let areas: Vec<i128> = rings.iter().map(|ring| twice_area(ring)).collect();
    let bounds: Vec<(Point, Point)> = rings.iter().map(|ring| bounds(ring)).collect();
    let around = |j: usize, p: Point| within(bounds[j].0, bounds[j].1, p) && contains(rings[j], p);
    let parent: Vec<Option<usize>> = (0..n).map(|i| (0..n).filter(|&j| j != i && around(j, rings[i][0])).min_by_key(|&j| areas[j].abs())).collect();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(areas[i].abs()));
    let (mut winding, mut depth, mut inside) = (vec![0i64; n], vec![0usize; n], vec![false; n]);
    for &i in &order {
        let (w, d) = parent[i].map_or((0, 0), |p| (winding[p], depth[p]));
        winding[i] = w + areas[i].signum() as i64;
        depth[i] = d + 1;
        inside[i] = match rule {
            FillRule::NonZero => winding[i] != 0,
            FillRule::EvenOdd => depth[i] % 2 == 1,
        };
    }
    let outside = |i: usize| parent[i].is_some_and(|p| inside[p]);
    let is_outer = |i: usize| inside[i] && !outside(i);
    let mut holes: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut silent = 0;
    for &i in &order {
        if is_outer(i) {
            holes.entry(i).or_default();
        } else if !inside[i] && outside(i) {
            let mut owner = parent[i];
            while let Some(candidate) = owner.filter(|&k| !is_outer(k)) {
                owner = parent[candidate];
            }
            match owner {
                Some(owner) => holes.entry(owner).or_default().push(i),
                None => silent += 1,
            }
        } else {
            silent += 1;
        }
    }
    (holes.into_iter().collect(), silent)
}

/// Split one filled region into simple polygons: the outer ring alone, or the outer ring linked
/// to its holes and divided by the geometry kernel. `None` when the kernel can't divide it.
fn fill_pieces(outer: &[Point], holes: &[&[Point]]) -> Option<(Vec<Vec<Point>>, bool)> {
    if holes.is_empty() {
        return Some((vec![outer.to_vec()], false));
    }
    let board = |p: &Point| BoardPoint([p.x_nm, p.y_nm]);
    let mut linked = vec![board(&outer[0])];
    for hole in holes {
        linked.extend(hole.iter().map(board));
        linked.push(board(&hole[0]));
        linked.push(board(&outer[0]));
    }
    linked.extend(outer[1..].iter().map(board));
    let (pieces, repaired) = substrate::split_linked_polygon(&linked)?;
    Some((pieces.into_iter().map(|piece| piece.into_iter().map(|BoardPoint([x_nm, y_nm])| Point { x_nm, y_nm }).collect()).collect(), repaired))
}

/// A new drawing on `layer`.
fn new_drawing(layer: Uuid, points: Vec<Point>, closed: bool, filled: bool, stroke_nm: Option<i64>) -> Result<Drawing, CommandError> {
    Ok(Drawing { id: crate::fresh_id()?, layer, points, closed, filled, stroke_nm, arcs: Vec::new(), text: None, code: None })
}

fn outline_path(item: &Drawing) -> OutlinePath {
    OutlinePath { points: item.points.iter().map(|p| BoardPoint([p.x_nm, p.y_nm])).collect(), closed: item.closed }
}

/// The first place where an edge of `items` crosses or touches an edge of `existing`, whose arcs
/// are followed as arcs: the index of the existing drawing and the start of the imported edge.
fn existing_contact(items: &[Drawing], existing: &[&Drawing]) -> Option<(usize, Point)> {
    let edges = |drawing: &Drawing| if drawing.closed { drawing.points.len() } else { drawing.points.len().saturating_sub(1) };
    let end = |drawing: &Drawing, edge: usize| drawing.points[(edge + 1) % drawing.points.len()];
    // Each existing edge with the box around it.
    let mut boxed = Vec::new();
    for (index, drawing) in existing.iter().enumerate() {
        for edge in 0..edges(drawing) {
            let (a, b) = (drawing.points[edge], end(drawing, edge));
            let around = match drawing.arcs.iter().find(|arc| arc.edge == edge) {
                Some(arc) => arc_bounds(ArcEdge { center: arc.center, start: a, end: b, direction: arc.direction }),
                None => [a.x_nm.min(b.x_nm), a.y_nm.min(b.y_nm), a.x_nm.max(b.x_nm), a.y_nm.max(b.y_nm)],
            };
            boxed.push((index, edge, around));
        }
    }
    for item in items {
        for edge in 0..edges(item) {
            let (a, b) = (item.points[edge], end(item, edge));
            let hit = boxed.iter().find(|(index, other, [left, top, right, bottom])| {
                a.x_nm.max(b.x_nm) >= *left
                    && a.x_nm.min(b.x_nm) <= *right
                    && a.y_nm.max(b.y_nm) >= *top
                    && a.y_nm.min(b.y_nm) <= *bottom
                    && meets_edge(a, b, existing[*index], *other)
            });
            if let Some(&(index, ..)) = hit {
                return Some((index, a));
            }
        }
    }
    None
}

/// The start of the first footprint cutout that begins outside the board material of `outline`,
/// counting how many of its contours surround it. `None` when the outline has open paths or arcs,
/// or when the cutouts are misplaced in another way. One pass over the points per cutout.
fn misplaced_cutout(outline: &[Drawing], footprints: &[Drawing]) -> Option<Point> {
    if outline.iter().any(|drawing| !drawing.closed || !drawing.arcs.is_empty()) {
        return None;
    }
    let mut starts = footprints.iter().filter(|drawing| drawing.closed).map(|cutout| cutout.points[0]);
    starts.find(|&start| outline.iter().filter(|contour| contains(&contour.points, start)).count() % 2 == 0)
}

/// `text` ending in a full stop.
fn sentence(text: &str) -> String {
    format!("{}.", text.trim_end_matches('.'))
}

/// Refuse an import that doesn't fit on the board; `needs` says what it would take.
fn too_large(needs: &str) -> CommandError {
    invalid(format!(
        "This import needs {needs}. With the board's other drawings that exceeds the board limits of {} drawings, {} stroked points and {} filled points. Raise the curve tolerance, simplify the artwork, or import part of it.",
        drawing::MAX_ITEMS,
        drawing::MAX_TOTAL_POINTS,
        drawing::MAX_TOTAL_FILLED_POINTS
    ))
}

/// The drawings an import adds, and what it reports.
struct Plan {
    data: Drawings,
    created: Vec<Uuid>,
    report: Value,
}

/// Build the drawings for `options` and the board's complete candidate drawing record.
///
/// # Errors
/// Refuses, with every reason found, an unknown or copper layer, unreadable text, unsupported
/// elements (unless skipped), open or touching contours where closed simple ones are needed, a
/// region the kernel can't split, and results beyond the board drawing limits.
fn plan(project: &Project, view: BoardView<'_>, text: &str, options: &Options) -> Result<Plan, CommandError> {
    let record = view
        .layers()
        .into_iter()
        .find(|layer| layer.id == options.layer)
        .ok_or_else(|| CommandError::NotFound("unknown layer; choose a non-copper layer from inspection".into()))?;
    if record.purpose == LayerPurpose::Copper {
        return Err(invalid("Choose a non-copper layer. This import doesn't create copper artwork yet."));
    }
    let outline = record.purpose == LayerPurpose::Outline;
    if options.fill == Fill::Solid && record.purpose != LayerPurpose::Silkscreen {
        return Err(invalid("Solid fill is available on silkscreen layers only; import outlines on this layer instead."));
    }
    // Solid fill draws exact filled areas: a stroke would grow the artwork by half its width
    // and narrow its holes, so filled drawings carry none and need no width.
    let solid = options.fill == Fill::Solid;
    if !outline && !solid && options.stroke_nm.is_none() {
        return Err(invalid("`stroke_nm` is required on layers other than Board Outline, unless `fill` is solid."));
    }
    if outline && !project.board.teardrops.is_empty() {
        return Err(CommandError::Unavailable(
            "This board has teardrops, which are shaped within the board outline. Remove them before importing an outline.".into(),
        ));
    }
    if options.replace_outline && !outline {
        return Err(invalid("`replace_outline` applies to Board Outline layers only."));
    }
    let read_options = ReadOptions {
        units: options.units,
        tolerance_mm: options.tolerance_nm as f64 / 1e6 / options.scale,
        layers: &options.layers,
        max_points: MAX_READ_POINTS,
        names_only: false,
    };
    let mut parsed = match options.format {
        Format::Svg => svg::read(text, &read_options),
        Format::Dxf => dxf::read(text, &read_options),
    }
    .map_err(|error| invalid(format!("This {} file can't be read: {error}.", options.format.label())))?;
    let skipped: Vec<String> = parsed.unsupported.iter().map(|finding| format!("{}: {}", finding.what, finding.location)).collect();
    // Leaving out a layer is often the way past a refusal, so name the layers there are.
    let layer_hint = (parsed.layers.len() > 1).then(|| {
        let more = if parsed.layers.len() > NAMED { format!(" and {} more", parsed.layers.len() - NAMED) } else { String::new() };
        let names: Vec<&str> = parsed.layers.iter().take(NAMED).map(|name| if name == UNGROUPED { "\"\" (ungrouped)" } else { name }).collect();
        format!("Source layers in this file: {}{more}.", names.join(", "))
    });
    if !skipped.is_empty() && !options.skip_unsupported {
        let mut hint =
            "Convert them in the source program, or pass skip_unsupported to import the rest; the reply lists what was left out.".to_owned();
        if let Some(layers) = &layer_hint {
            hint.push('\n');
            hint.push_str(layers);
        }
        return Err(refusal("This artwork contains elements the import can't represent:", &skipped, Some(&hint)));
    }
    if parsed.chain {
        for shape in &mut parsed.shapes {
            shape.contours = chain(std::mem::take(&mut shape.contours));
        }
    }
    let mut notes = std::mem::take(&mut parsed.notes);
    let rings = place(&parsed.shapes, options, &mut notes)?;
    let mut note = |what: &str, count: usize| {
        if count > 0 {
            *notes.entry(what.to_owned()).or_default() += count;
        }
    };
    let mut data = Drawings::capture(view);
    let before = data.items.len();
    if options.replace_outline {
        data.items.retain(|item| item.layer != options.layer);
    }
    let replaced = before - data.items.len();
    // What the board still has room for. Artwork that can't fit is refused before the checks
    // whose cost grows with the number of pairs of edges or contours.
    let used = |filled: bool| data.items.iter().filter(|item| item.filled == filled).map(|item| item.points.len()).sum::<usize>();
    let room = drawing::MAX_ITEMS.saturating_sub(data.items.len());
    let (stroke_room, fill_room) =
        (drawing::MAX_TOTAL_POINTS.saturating_sub(used(false)), drawing::MAX_TOTAL_FILLED_POINTS.saturating_sub(used(true)));
    let mut reasons = Vec::new();
    let mut items = Vec::new();
    if outline {
        for ring in rings.iter().filter(|ring| !ring.closed) {
            reasons.push(format!("an open contour runs from {} to {} ({})", mm(ring.points[0]), mm(ring.points[ring.points.len() - 1]), ring.source));
        }
        let closed: Vec<&Ring> = rings.iter().filter(|ring| ring.closed).collect();
        let points: usize = closed.iter().map(|ring| ring.points.len()).sum();
        if points > stroke_room {
            return Err(too_large(&format!("at least {points} stroked points")));
        }
        let slices: Vec<&[Point]> = closed.iter().map(|ring| ring.points.as_slice()).collect();
        if let Some(contact) = first_contact(&slices)? {
            reasons.push(contact_reason(&closed, contact));
        }
        if reasons.is_empty() {
            for ring in &closed {
                // Fabrication uses closed outline drawings only, so a contour isn't split.
                if ring.points.len() > drawing::MAX_POINTS {
                    reasons.push(format!(
                        "a contour needs {} points, more than the {} one outline drawing holds; raise the tolerance ({})",
                        ring.points.len(),
                        drawing::MAX_POINTS,
                        ring.source
                    ));
                    continue;
                }
                items.push(new_drawing(options.layer, ring.points.clone(), true, false, options.stroke_nm)?);
            }
        }
        if reasons.is_empty() && !items.is_empty() {
            let paths: Vec<OutlinePath> = items.iter().map(outline_path).collect();
            if let Err(error) = substrate::outline_contours(&paths) {
                reasons.push(format!("the contours don't form a valid board outline: {error}"));
            }
        }
    } else if solid {
        note("line width not used: solid fill draws filled areas without an outline stroke", usize::from(options.stroke_nm.is_some()));
        let points: usize = rings.iter().filter(|ring| ring.points.len() >= 3).map(|ring| ring.points.len()).sum();
        // This bounds the comparison of contours; some of them may add no area and be left out,
        // so what the board has room for is checked on the polygons to store.
        if points > drawing::MAX_TOTAL_FILLED_POINTS {
            return Err(too_large(&format!("{points} points in filled shapes")));
        }
        let mut filled_points = 0;
        // Rings are in shape order.
        for group in rings.chunk_by(|a, b| a.shape == b.shape) {
            let shape = &parsed.shapes[group[0].shape];
            let mut members: Vec<Ring> = Vec::new();
            for ring in group {
                if ring.closed {
                    members.push(ring.clone());
                } else if parsed.chain {
                    reasons.push(format!(
                        "an open contour from {} to {} can't be filled ({})",
                        mm(ring.points[0]),
                        mm(ring.points[ring.points.len() - 1]),
                        ring.source
                    ));
                } else if ring.points.len() >= 3 {
                    // SVG fills an open subpath as if it were closed.
                    members.push(Ring { closed: true, ..ring.clone() });
                } else {
                    note("lines without area left out of the solid fill", 1);
                }
            }
            let member_refs: Vec<&Ring> = members.iter().collect();
            let slices: Vec<&[Point]> = members.iter().map(|ring| ring.points.as_slice()).collect();
            if slices.is_empty() {
                continue;
            }
            if let Some(contact) = first_contact(&slices)? {
                reasons.push(contact_reason(&member_refs, contact));
                continue;
            }
            let (filled, silent) = regions(&slices, shape.fill_rule);
            note("contours inside an equally filled area left out", silent);
            for (outer, holes) in filled {
                let hole_slices: Vec<&[Point]> = holes.iter().map(|&hole| slices[hole]).collect();
                let Some((pieces, repaired)) = fill_pieces(slices[outer], &hole_slices) else {
                    reasons.push(format!("a filled area with holes couldn't be divided into simple polygons ({})", members[outer].source));
                    continue;
                };
                note("filled areas repaired by collapsing edges up to 2 nm long", usize::from(repaired));
                note("filled areas with holes stored as several adjoining polygons", usize::from(!holes.is_empty()));
                for piece in pieces {
                    if piece.len() > drawing::MAX_FILLED_POINTS {
                        reasons.push(format!(
                            "a filled area needs {} points, more than the {} one filled drawing holds; raise the tolerance ({})",
                            piece.len(),
                            drawing::MAX_FILLED_POINTS,
                            members[outer].source
                        ));
                        continue;
                    }
                    filled_points += piece.len();
                    items.push(new_drawing(options.layer, piece, true, true, None)?);
                }
                if filled_points > fill_room {
                    return Err(too_large(&format!("at least {filled_points} filled points")));
                }
                if items.len() > room {
                    return Err(too_large(&format!("more than {room} drawings")));
                }
            }
        }
    } else {
        for ring in &rings {
            let pieces = chunks(&ring.points, ring.closed, drawing::MAX_POINTS);
            note("paths stored as several joined drawings because they have more than 256 points", usize::from(pieces.len() > 1));
            for (points, closed) in pieces {
                items.push(new_drawing(options.layer, points, closed, false, options.stroke_nm)?);
            }
        }
    }
    if !reasons.is_empty() {
        return Err(refusal("This artwork can't be imported:", &reasons, layer_hint.as_deref()));
    }
    if items.is_empty() {
        return Err(invalid("The file contains no geometry this import can place on this layer."));
    }
    if outline {
        let layers = view.layers();
        let on_outline = |item: &&Drawing| layers.iter().any(|layer| layer.id == item.layer && layer.purpose == LayerPurpose::Outline);
        let footprints: Vec<Drawing> = view.footprint_outline().collect();
        let authored = data.items.iter().filter(|item| item.text.is_none()).filter(on_outline);
        let authored_count = authored.clone().count();
        let existing: Vec<&Drawing> = authored.chain(&footprints).collect();
        if let Some((index, at)) = existing_contact(&items, &existing) {
            let (name, remedy) = if index >= authored_count {
                ("a footprint", "Move the import or the footprint.")
            } else if existing[index].layer == options.layer {
                (record.name.as_str(), "Replace the existing outline, or move the import.")
            } else {
                let name = layers.iter().find(|layer| layer.id == existing[index].layer).map_or("another layer", |layer| layer.name.as_str());
                (name, "Move the import, or change the outline on that layer.")
            };
            return Err(invalid(format!(
                "The imported outline crosses or touches the board's existing outline on {name}, along the imported edge starting at {}. {remedy}",
                mm(at)
            )));
        }
        // The whole outline as fabrication will resolve it: closed, unbranched, and with every
        // footprint cutout inside board material.
        let mut profile: Vec<Drawing> = existing[..authored_count].iter().map(|&item| item.clone()).chain(items.iter().cloned()).collect();
        if let Err(error) = view.resolve_profile(&mut profile, &footprints) {
            let place = misplaced_cutout(&profile, &footprints).map(|at| format!(" The cutout starts at {}.", mm(at))).unwrap_or_default();
            return Err(invalid(format!(
                "With this import the board would have no valid outline. {}{place} Move or change the import.",
                sentence(&error)
            )));
        }
        if let Some(open) = profile.iter().find(|item| !item.closed) {
            return Err(invalid(format!(
                "The board's existing outline has an open path starting at {}, so the board would have no valid outline. Close it, or replace it with the import.",
                mm(open.points[0])
            )));
        }
    }
    if !view.setup().is_some_and(|setup| setup.layers().iter().any(|existing| existing.id == record.id))
        && !data.layers.iter().any(|existing| existing.id == record.id)
    {
        data.layers.push(record.clone());
    }
    let created: Vec<Uuid> = items.iter().map(|item| item.id).collect();
    let preview: Vec<Value> = items.iter().map(|item| json!({"points": item.points, "closed": item.closed, "filled": item.filled})).collect();
    let (stroked, filled) =
        items.iter().fold(
            (0, 0),
            |(stroked, filled), item| if item.filled { (stroked, filled + item.points.len()) } else { (stroked + item.points.len(), filled) },
        );
    let all_points: Vec<Point> = items.iter().flat_map(|item| item.points.iter().copied()).collect();
    let (min, max) = bounds(&all_points);
    let count = items.len();
    data.items.extend(items);
    if drawing::validate_limits(&data.items).is_err() {
        return Err(too_large(&format!("{count} drawings with {stroked} stroked and {filled} filled points")));
    }
    data.validate(project).map_err(|error| invalid(format!("The imported drawings aren't valid board drawings: {error}")))?;
    let report = json!({
        "format": options.format.key(),
        "layer": options.layer,
        "board_outline": outline,
        "fill": options.fill.key(),
        "units": parsed.units,
        "mm_per_unit": parsed.mm_per_unit,
        "units_source": parsed.units_source,
        "scale": options.scale,
        "mirror": options.mirror,
        "anchor": options.anchor.key(),
        "origin": options.origin,
        "tolerance_nm": options.tolerance_nm,
        "bounds": {"min": min, "max": max},
        "drawings": preview,
        "stroked_points": stroked,
        "filled_points": filled,
        "replaced": replaced,
        "skipped": parsed.unsupported.iter().map(|finding| json!({"what": finding.what, "where": finding.location})).collect::<Vec<_>>(),
        "notes": notes.iter().map(|(what, count)| json!({"what": what, "count": count})).collect::<Vec<_>>(),
        "source_layers": parsed.layers,
    });
    Ok(Plan { data, created, report })
}

impl Session {
    /// Preview (`dry_run: true`) or apply an artwork import on the addressed board as one undo
    /// step; see the module documentation for what is refused. The reply's `artwork_import`
    /// describes the placement, the drawings' geometry, what was skipped and what was noted;
    /// an applied import also lists `drawing_ids` in creation order. A refusal changes nothing.
    pub(crate) fn import_artwork(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let options = Options::parse(params)?;
        let text = params["text"]
            .as_str()
            .filter(|text| text.len() <= MAX_TEXT_BYTES)
            .ok_or_else(|| invalid("`text` must be the file's text, at most 4 MiB"))?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let Plan { data, created, mut report } = plan(project, view, text, &options)?;
        if !options.dry_run {
            let mut next = project.clone();
            let board = std::sync::Arc::make_mut(&mut next.board);
            board.outline = None;
            board.drawings = Some(data);
            // `plan` checked the outline against existing arcs; copper arcs are untouched.
            self.change_with_checked_arcs(next)?;
            report["drawing_ids"] = json!(created);
        }
        report["dry_run"] = json!(options.dry_run);
        Ok(json!({"revision": self.revision, "artwork_import": report}))
    }
}
