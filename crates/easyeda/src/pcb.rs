//! Typed decoding of EasyEDA Pro PCB, footprint and device documents.
//!
//! Coordinates and lengths stay in the format's mil units and the format's Y-up frame. The
//! engine converts them to native nanometres and the native Y-down frame. Unsupported primitive
//! kinds remain visible through the document's [`Document::rows`] or are represented here so the
//! importer can report or refuse them explicitly.

use crate::{Document, Error, Row};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// A point in EasyEDA PCB coordinates: X right, Y up, in mil.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// One segment of a flattened PCB path.
#[derive(Debug, Clone, PartialEq)]
pub enum PathSegment {
    /// Straight line to `to`.
    Line { to: Point },
    /// Circular arc to `to` with a signed sweep in degrees, positive counterclockwise.
    Arc { to: Point, sweep_degrees: f64 },
    /// Cubic Bézier to `to` with two control points.
    Cubic { c1: Point, c2: Point, to: Point },
}

/// One continuous polygon path from a `path` field.
#[derive(Debug, Clone, PartialEq)]
pub enum SinglePath {
    /// Standalone rectangle form `["R", x, y, width, height, rotation, corner_radius]`.
    Rect { x: f64, y: f64, width: f64, height: f64, rotation_degrees: f64, corner_radius: f64 },
    /// Standalone circle form `["CIRCLE", cx, cy, radius]`.
    Circle { center: Point, radius: f64 },
    /// Start point followed by line, arc or cubic segments.
    Vertices { start: Point, segments: Vec<PathSegment> },
}

/// One or more sub-paths from a complex polygon `path` field.
#[derive(Debug, Clone, PartialEq)]
pub struct ComplexPath(pub Vec<SinglePath>);

/// A pad definition shape.
#[derive(Debug, Clone, PartialEq)]
pub enum PadDef {
    Ellipse { width: f64, height: f64 },
    Rect { width: f64, height: f64, radius: f64 },
    Oval { width: f64, height: f64 },
    Polygon { path: SinglePath },
}

/// A pad hole definition.
#[derive(Debug, Clone, PartialEq)]
pub struct HoleDef {
    pub hole_type: String,
    pub width: f64,
    pub height: f64,
    pub corner_radius: f64,
}

/// A layer-range special pad override.
#[derive(Debug, Clone, PartialEq)]
pub struct SpecialPad {
    pub start_layer: i64,
    pub end_layer: i64,
    pub pad: PadDef,
}

/// A PCB pad record, in board or footprint coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct Pad {
    pub id: String,
    pub layer: u32,
    pub number: String,
    pub net_name: String,
    pub center: Point,
    pub angle: f64,
    pub hole: Option<HoleDef>,
    pub default_pad: PadDef,
    pub special_pad: Vec<SpecialPad>,
    pub offset: Point,
    pub relative_angle: f64,
    pub plated: bool,
    pub pad_type: String,
    pub top_solder_expansion: Option<f64>,
    pub bottom_solder_expansion: Option<f64>,
    pub top_paste_expansion: Option<f64>,
    pub bottom_paste_expansion: Option<f64>,
    pub connect_mode: Option<String>,
    pub spoke_space: Option<f64>,
    pub spoke_width: Option<f64>,
    pub spoke_angle: Option<f64>,
    pub unused_inner_layers: Vec<u32>,
    pub locked: bool,
}

/// A straight PCB line record.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub id: String,
    pub layer: u32,
    pub net_name: String,
    pub start: Point,
    pub end: Point,
    pub width: f64,
    pub locked: bool,
}

/// A standalone PCB arc record.
#[derive(Debug, Clone, PartialEq)]
pub struct Arc {
    pub id: String,
    pub layer: u32,
    pub net_name: String,
    pub start: Point,
    pub end: Point,
    pub angle: f64,
    pub width: f64,
    pub arc_type: String,
    pub locked: bool,
}

/// A polyline/polygon record.
#[derive(Debug, Clone, PartialEq)]
pub struct Poly {
    pub id: String,
    pub layer: u32,
    pub net_name: String,
    pub width: f64,
    pub path: SinglePath,
    pub poly_type: String,
    pub locked: bool,
}

/// A filled region record.
#[derive(Debug, Clone, PartialEq)]
pub struct Fill {
    pub id: String,
    pub layer: u32,
    pub net_name: String,
    pub width: f64,
    pub fill_style: String,
    pub path: ComplexPath,
    pub locked: bool,
}

/// A text record in the PCB or footprint domain.
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    pub id: String,
    pub layer: u32,
    pub x: f64,
    pub y: f64,
    pub text: String,
    pub font_family: String,
    pub font_size: f64,
    pub stroke_width: f64,
    pub origin: String,
    pub angle: f64,
    pub reverse: bool,
    pub expansion: f64,
    pub mirror: bool,
    pub locked: bool,
}

/// A prohibited or constrained region record.
#[derive(Debug, Clone, PartialEq)]
pub struct Region {
    pub id: String,
    pub layer: u32,
    pub width: f64,
    pub region_type: String,
    pub prohibit_type: Vec<String>,
    pub path: ComplexPath,
    pub name: Option<String>,
}

/// A dimension annotation record.
#[derive(Debug, Clone, PartialEq)]
pub struct Dimension {
    pub id: String,
    pub id_kind: String,
    pub layer: u32,
    pub unit: String,
    pub stroke_width: f64,
    pub precision: i64,
    pub coords: Vec<f64>,
}

/// A copper pour outline record.
#[derive(Debug, Clone, PartialEq)]
pub struct Pour {
    pub id: String,
    pub layer: u32,
    pub net_name: String,
    pub width: f64,
    pub name: String,
    pub order: i64,
    pub path: ComplexPath,
    pub pour_type: String,
    pub keep_island: bool,
}

/// A cached pour result; only its parent and fill count are retained.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Poured {
    pub id: String,
    pub pour_id: String,
    pub fill_count: usize,
}

/// A component placement record.
#[derive(Debug, Clone, PartialEq)]
pub struct Component {
    pub id: String,
    pub layer: u32,
    pub x: f64,
    pub y: f64,
    pub angle: f64,
    pub locked: bool,
}

/// A component attribute record.
#[derive(Debug, Clone, PartialEq)]
pub struct Attr {
    pub id: String,
    pub parent_id: String,
    pub key: String,
    pub value: String,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub layer: u32,
    pub value_visible: bool,
    pub font_family: String,
    pub font_size: Option<f64>,
    pub stroke_width: Option<f64>,
    pub origin: String,
    pub angle: f64,
    pub mirror: bool,
}

/// A pad-instance net mapping decoded from its keyed id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PadNet {
    pub id: String,
    pub component_id: String,
    pub pad_number: String,
    pub pad_id: String,
    pub net_name: String,
}

/// A via record.
#[derive(Debug, Clone, PartialEq)]
pub struct Via {
    pub id: String,
    pub net_name: String,
    pub rule_name: String,
    pub center: Point,
    pub hole_diameter: f64,
    pub via_diameter: f64,
    pub via_type: String,
    pub top_solder_expansion: Option<f64>,
    pub bottom_solder_expansion: Option<f64>,
    pub locked: bool,
}

/// A layer configuration record.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub code: u32,
    pub layer_type: String,
    pub name: String,
    pub used: bool,
}

/// A physical layer-property record.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerPhys {
    pub code: u32,
    pub material: Option<String>,
    pub thickness: f64,
    pub permittivity: Option<f64>,
    pub loss_tangent: Option<f64>,
    pub keep_island: bool,
    pub z_index: i64,
}

/// Default pad expansion rules read from the board's solder-mask and paste rules, in mil.
#[derive(Debug, Clone, PartialEq)]
pub struct Rules {
    pub solder_mask_top: Option<f64>,
    pub solder_mask_bottom: Option<f64>,
    pub paste_top: Option<f64>,
    pub paste_bottom: Option<f64>,
}

impl Default for Rules {
    /// No rule row was present.
    fn default() -> Self {
        Self { solder_mask_top: None, solder_mask_bottom: None, paste_top: None, paste_bottom: None }
    }
}

/// Board or footprint drawing primitives.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Primitives {
    pub pads: Vec<Pad>,
    pub lines: Vec<Line>,
    pub arcs: Vec<Arc>,
    pub polys: Vec<Poly>,
    pub fills: Vec<Fill>,
    pub texts: Vec<Text>,
    pub regions: Vec<Region>,
}

/// A decoded PCB document.
#[derive(Debug, Clone, PartialEq)]
pub struct BoardDocument {
    pub title: String,
    pub layers: BTreeMap<u32, Layer>,
    pub layer_phys: BTreeMap<u32, LayerPhys>,
    pub rules: Rules,
    pub components: Vec<Component>,
    pub attrs: Vec<Attr>,
    pub pad_nets: Vec<PadNet>,
    pub vias: Vec<Via>,
    pub pours: Vec<Pour>,
    pub poured: Vec<Poured>,
    pub dimensions: Vec<Dimension>,
    pub outline: Vec<ComplexPath>,
    pub primitives: Primitives,
    /// Items whose record could not be decoded, each with its kind, id and reason.
    pub skipped: Vec<String>,
}

/// A decoded footprint document.
#[derive(Debug, Clone, PartialEq)]
pub struct FootprintDocument {
    pub uuid: String,
    pub title: String,
    pub primitives: Primitives,
    /// Items whose record could not be decoded, each with its kind, id and reason.
    pub skipped: Vec<String>,
}

/// A decoded device metadata document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceDocument {
    pub uuid: String,
    pub title: String,
    pub attributes: BTreeMap<String, String>,
}

/// The JSON object behind `value`, or an invalid-record error.
pub(crate) fn object(value: &Value) -> Result<&Map<String, Value>, Error> {
    value.as_object().ok_or_else(|| Error::InvalidRecord("expected a JSON object".into()))
}

/// A finite number from `value`; `what` names the field in the error.
pub(crate) fn number(value: &Value, what: &str) -> Result<f64, Error> {
    value.as_f64().filter(|value| value.is_finite()).ok_or_else(|| Error::InvalidRecord(format!("{what} must be a finite number")))
}

/// The required finite number stored under `key`.
pub(crate) fn field_number(map: &Map<String, Value>, key: &str) -> Result<f64, Error> {
    map.get(key).ok_or_else(|| Error::InvalidRecord(format!("missing field `{key}`"))).and_then(|value| number(value, key))
}

/// The finite number under `key`, `None` when absent or null; a non-numeric value is an error.
pub(crate) fn optional_number(map: &Map<String, Value>, key: &str) -> Result<Option<f64>, Error> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => number(value, key).map(Some),
    }
}

/// The string under `key`, `None` when absent or null; a non-string value is an error.
pub(crate) fn optional_string(map: &Map<String, Value>, key: &str) -> Result<Option<String>, Error> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        _ => Err(Error::InvalidRecord(format!("`{key}` must be a string or null"))),
    }
}

/// The required string stored under `key`.
pub(crate) fn string(map: &Map<String, Value>, key: &str) -> Result<String, Error> {
    map.get(key).and_then(Value::as_str).map(str::to_owned).ok_or_else(|| Error::InvalidRecord(format!("`{key}` must be a string")))
}

/// The boolean under `key`, also accepted as the `0`/`1` the format reference shows; absent or
/// null reads as false, any other value is an error.
pub(crate) fn optional_bool(map: &Map<String, Value>, key: &str) -> Result<bool, Error> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(value) if value.as_u64() == Some(0) => Ok(false),
        Some(value) if value.as_u64() == Some(1) => Ok(true),
        _ => Err(Error::InvalidRecord(format!("`{key}` must be a boolean, 0, 1 or null"))),
    }
}

/// An integral number from `value`; fractional values are an error.
pub(crate) fn integer(value: &Value, what: &str) -> Result<i64, Error> {
    if let Some(value) = value.as_i64() {
        return Ok(value);
    }
    if let Some(value) = value.as_u64() {
        return i64::try_from(value).map_err(|_| Error::InvalidRecord(format!("{what} is out of range")));
    }
    let value = number(value, what)?;
    if value.fract() != 0.0 || value.abs() > 9_007_199_254_740_992.0 {
        return Err(Error::InvalidRecord(format!("{what} must be an integer")));
    }
    Ok(value as i64)
}

/// The integer under `key`, `None` when absent or null; a fractional or non-numeric value is an error.
fn optional_integer(map: &Map<String, Value>, key: &str) -> Result<Option<i64>, Error> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => integer(value, key).map(Some),
    }
}

/// The required non-negative integer under `key` that fits in `u32`.
fn field_u32(map: &Map<String, Value>, key: &str) -> Result<u32, Error> {
    let value = integer(map.get(key).ok_or_else(|| Error::InvalidRecord(format!("missing field `{key}`")))?, key)?;
    u32::try_from(value).map_err(|_| Error::InvalidRecord(format!("`{key}` must be a non-negative 32-bit integer")))
}

/// The required integer under `key`.
fn field_i64(map: &Map<String, Value>, key: &str) -> Result<i64, Error> {
    integer(map.get(key).ok_or_else(|| Error::InvalidRecord(format!("missing field `{key}`")))?, key)
}

/// A point from EasyEDA coordinates.
fn point(x: f64, y: f64) -> Point {
    Point { x, y }
}

/// Decode a record id written as a JSON array string, such as `["LAYER_PHYS",1]`.
fn parse_keyed_id(id: &str) -> Result<Vec<Value>, Error> {
    let values: Vec<Value> =
        serde_json::from_str(id).map_err(|error| Error::InvalidRecord(format!("keyed id {id:?} is not a JSON array: {error}")))?;
    Ok(values)
}

/// The string at `index` of a keyed id, or an error naming the record kind.
fn keyed_string(parts: &[Value], index: usize, kind: &str) -> Result<String, Error> {
    parts
        .get(index)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| Error::InvalidRecord(format!("{kind} keyed id is missing string segment {index}")))
}

/// The numeric code of a keyed id whose first part must equal `kind`.
fn keyed_code(parts: &[Value], kind: &str) -> Result<u32, Error> {
    if parts.first().and_then(Value::as_str) != Some(kind) {
        return Err(Error::InvalidRecord(format!("{kind} keyed id does not start with {kind:?}")));
    }
    let value = parts.get(1).ok_or_else(|| Error::InvalidRecord(format!("{kind} keyed id is missing its layer code")))?;
    let code = integer(value, "layer code")?;
    u32::try_from(code).map_err(|_| Error::InvalidRecord(format!("{kind} layer code is out of range")))
}

/// Decode one `path` value (flattened array, rectangle or circle) into a single polygon.
pub fn parse_single_path(value: &Value) -> Result<SinglePath, Error> {
    let values = value.as_array().ok_or_else(|| Error::InvalidRecord("path must be an array".into()))?;
    let Some(first) = values.first() else {
        return Err(Error::InvalidRecord("path is empty".into()));
    };
    if let Value::String(kind) = first {
        return match kind.as_str() {
            "R" => {
                if values.len() != 7 {
                    return Err(Error::InvalidRecord("rectangle path needs 7 elements".into()));
                }
                Ok(SinglePath::Rect {
                    x: number(&values[1], "rectangle x")?,
                    y: number(&values[2], "rectangle y")?,
                    width: number(&values[3], "rectangle width")?,
                    height: number(&values[4], "rectangle height")?,
                    rotation_degrees: number(&values[5], "rectangle rotation")?,
                    corner_radius: number(&values[6], "rectangle corner radius")?,
                })
            }
            "CIRCLE" => {
                // The format reference adds a direction flag, which a closed circle does not need.
                if !matches!(values.len(), 4 | 5) {
                    return Err(Error::InvalidRecord("circle path needs 4 or 5 elements".into()));
                }
                Ok(SinglePath::Circle {
                    center: point(number(&values[1], "circle x")?, number(&values[2], "circle y")?),
                    radius: number(&values[3], "circle radius")?,
                })
            }
            other => Err(Error::InvalidRecord(format!("unsupported path command `{other}`"))),
        };
    }
    let start =
        point(number(first, "start x")?, number(values.get(1).ok_or_else(|| Error::InvalidRecord("path has no start Y".into()))?, "start y")?);
    let mut segments = Vec::new();
    let mut current = start;
    let mut index = 2usize;
    while index < values.len() {
        let command = values
            .get(index)
            .and_then(Value::as_str)
            .ok_or_else(|| Error::InvalidRecord(format!("path command at element {index} is not a string")))?;
        index += 1;
        match command {
            "L" => {
                let mut consumed = false;
                while index + 1 < values.len() && !values[index].is_string() && !values[index + 1].is_string() {
                    let to = point(number(&values[index], "line x")?, number(&values[index + 1], "line y")?);
                    segments.push(PathSegment::Line { to });
                    current = to;
                    index += 2;
                    consumed = true;
                    if let Some(next) = values.get(index).and_then(Value::as_str) {
                        // A following coordinate pair without another command stops at the next token.
                        let _ = next;
                    }
                }
                if !consumed {
                    return Err(Error::InvalidRecord("`L` command has no coordinate pair".into()));
                }
            }
            "ARC" | "CARC" => {
                if index + 2 >= values.len() {
                    return Err(Error::InvalidRecord(format!("`{command}` needs angle and end coordinates")));
                }
                let sweep_degrees = number(&values[index], "arc angle")?;
                let to = point(number(&values[index + 1], "arc end x")?, number(&values[index + 2], "arc end y")?);
                segments.push(PathSegment::Arc { to, sweep_degrees });
                current = to;
                index += 3;
            }
            "C" => {
                if index + 5 >= values.len() {
                    return Err(Error::InvalidRecord("`C` needs a control and end coordinate pair".into()));
                }
                let c1 = point(number(&values[index], "cubic c1 x")?, number(&values[index + 1], "cubic c1 y")?);
                let c2 = point(number(&values[index + 2], "cubic c2 x")?, number(&values[index + 3], "cubic c2 y")?);
                let to = point(number(&values[index + 4], "cubic end x")?, number(&values[index + 5], "cubic end y")?);
                segments.push(PathSegment::Cubic { c1, c2, to });
                current = to;
                index += 6;
            }
            other => return Err(Error::InvalidRecord(format!("unsupported path command `{other}`"))),
        }
        let _ = current;
    }
    Ok(SinglePath::Vertices { start, segments })
}

/// Decode a complex polygon path into its sub-paths.
///
/// EasyEDA writes either an array of sub-paths (`[[...], [...]]`) or one flat single path
/// (`[x, y, "L", ...]` or `["CIRCLE", cx, cy, r]`) when a fill or outline has only one contour.
pub fn parse_complex_path(value: &Value) -> Result<ComplexPath, Error> {
    let values = value.as_array().ok_or_else(|| Error::InvalidRecord("complex path must be an array".into()))?;
    if values.is_empty() {
        return Err(Error::InvalidRecord("complex path is empty".into()));
    }
    if !values[0].is_array() {
        return Ok(ComplexPath(vec![parse_single_path(value)?]));
    }
    let mut paths = Vec::with_capacity(values.len());
    for item in values {
        paths.push(parse_single_path(item)?);
    }
    Ok(ComplexPath(paths))
}

/// Decode a `defaultPad` or `specialPad.pad` object.
pub fn parse_pad_def(value: &Value) -> Result<PadDef, Error> {
    let map = object(value)?;
    let kind = string(map, "padType")?;
    match kind.as_str() {
        "ELLIPSE" => Ok(PadDef::Ellipse { width: field_number(map, "width")?, height: field_number(map, "height")? }),
        "RECT" => Ok(PadDef::Rect {
            width: field_number(map, "width")?,
            height: field_number(map, "height")?,
            radius: optional_number(map, "radius")?.unwrap_or(0.0),
        }),
        "OVAL" => Ok(PadDef::Oval { width: field_number(map, "width")?, height: field_number(map, "height")? }),
        "POLYGON" => Ok(PadDef::Polygon {
            path: parse_single_path(map.get("path").ok_or_else(|| Error::InvalidRecord("polygon pad is missing path".into()))?)?,
        }),
        other => Err(Error::InvalidRecord(format!("unsupported pad shape `{other}`"))),
    }
}

/// Decode an optional pad hole; `null` is no hole and any other non-object value is an error.
fn parse_hole(value: &Value) -> Result<Option<HoleDef>, Error> {
    match value {
        Value::Null => Ok(None),
        Value::Object(map) => Ok(Some(HoleDef {
            hole_type: string(map, "holeType")?,
            width: field_number(map, "width")?,
            height: field_number(map, "height")?,
            corner_radius: optional_number(map, "cornerRadius")?.unwrap_or(0.0),
        })),
        _ => Err(Error::InvalidRecord("pad hole must be an object or null".into())),
    }
}

/// Decode a `PAD` record into its shape, hole, layer and rotation fields.
fn parse_pad(row: &Row) -> Result<Pad, Error> {
    let map = object(&row.body)?;
    let special = match map.get("specialPad") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            let mut result = Vec::with_capacity(items.len());
            for item in items {
                let item = object(item)?;
                result.push(SpecialPad {
                    start_layer: field_i64(item, "startLayer")?,
                    end_layer: field_i64(item, "endLayer")?,
                    pad: parse_pad_def(item.get("pad").ok_or_else(|| Error::InvalidRecord("special pad is missing pad".into()))?)?,
                });
            }
            result
        }
        _ => return Err(Error::InvalidRecord("`specialPad` must be an array".into())),
    };
    let unused_inner_layers = match map.get("unusedInnerLayers") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            let mut result = Vec::with_capacity(items.len());
            for item in items {
                let code = integer(item, "unused inner layer")?;
                result.push(u32::try_from(code).map_err(|_| Error::InvalidRecord("unused inner layer code is out of range".into()))?);
            }
            result
        }
        _ => return Err(Error::InvalidRecord("`unusedInnerLayers` must be an array".into())),
    };
    let pad = Pad {
        id: row.id.clone(),
        layer: field_u32(map, "layerId")?,
        number: string(map, "num")?,
        net_name: optional_string(map, "netName")?.unwrap_or_default(),
        center: point(field_number(map, "centerX")?, field_number(map, "centerY")?),
        angle: optional_number(map, "padAngle")?.unwrap_or(0.0),
        hole: map.get("hole").map(parse_hole).transpose()?.flatten(),
        default_pad: parse_pad_def(map.get("defaultPad").ok_or_else(|| Error::InvalidRecord("pad is missing defaultPad".into()))?)?,
        special_pad: special,
        offset: point(optional_number(map, "padOffsetX")?.unwrap_or(0.0), optional_number(map, "padOffsetY")?.unwrap_or(0.0)),
        relative_angle: optional_number(map, "relativeAngle")?.unwrap_or(0.0),
        plated: optional_bool(map, "plated")?,
        pad_type: optional_string(map, "padType")?.unwrap_or_else(|| "NORMAL".into()),
        top_solder_expansion: optional_number(map, "topSolderExpansion")?,
        bottom_solder_expansion: optional_number(map, "bottomSolderExpansion")?,
        top_paste_expansion: optional_number(map, "topPasteExpansion")?,
        bottom_paste_expansion: optional_number(map, "bottomPasteExpansion")?,
        connect_mode: optional_string(map, "connectMode")?,
        spoke_space: optional_number(map, "spokeSpace")?,
        spoke_width: optional_number(map, "spokeWidth")?,
        spoke_angle: optional_number(map, "spokeAngle")?,
        unused_inner_layers,
        locked: optional_bool(map, "locked")?,
    };
    Ok(pad)
}

/// Decode a `LINE` record.
fn parse_line(row: &Row) -> Result<Line, Error> {
    let map = object(&row.body)?;
    Ok(Line {
        id: row.id.clone(),
        layer: field_u32(map, "layerId")?,
        net_name: optional_string(map, "netName")?.unwrap_or_default(),
        start: point(field_number(map, "startX")?, field_number(map, "startY")?),
        end: point(field_number(map, "endX")?, field_number(map, "endY")?),
        width: field_number(map, "width")?,
        locked: optional_bool(map, "locked")?,
    })
}

/// Decode an `ARC` record, including its `DOT` geometry.
fn parse_arc(row: &Row) -> Result<Arc, Error> {
    let map = object(&row.body)?;
    Ok(Arc {
        id: row.id.clone(),
        layer: field_u32(map, "layerId")?,
        net_name: optional_string(map, "netName")?.unwrap_or_default(),
        start: point(field_number(map, "startX")?, field_number(map, "startY")?),
        end: point(field_number(map, "endX")?, field_number(map, "endY")?),
        angle: field_number(map, "angle")?,
        width: field_number(map, "width")?,
        arc_type: optional_string(map, "arcType")?.unwrap_or_else(|| "DOT".into()),
        locked: optional_bool(map, "locked")?,
    })
}

/// Decode a `POLY` record and its paths.
fn parse_poly(row: &Row) -> Result<Poly, Error> {
    let map = object(&row.body)?;
    Ok(Poly {
        id: row.id.clone(),
        layer: field_u32(map, "layerId")?,
        net_name: optional_string(map, "netName")?.unwrap_or_default(),
        width: field_number(map, "width")?,
        path: parse_single_path(map.get("path").ok_or_else(|| Error::InvalidRecord("POLY is missing path".into()))?)?,
        poly_type: optional_string(map, "polyType")?.unwrap_or_else(|| "NORMAL".into()),
        locked: optional_bool(map, "locked")?,
    })
}

/// Decode a `FILL` record and its paths.
fn parse_fill(row: &Row) -> Result<Fill, Error> {
    let map = object(&row.body)?;
    Ok(Fill {
        id: row.id.clone(),
        layer: field_u32(map, "layerId")?,
        net_name: optional_string(map, "netName")?.unwrap_or_default(),
        width: optional_number(map, "width")?.unwrap_or(0.0),
        fill_style: optional_string(map, "fillStyle")?.unwrap_or_else(|| "SOLID".into()),
        path: parse_complex_path(map.get("path").ok_or_else(|| Error::InvalidRecord("FILL is missing path".into()))?)?,
        locked: optional_bool(map, "locked")?,
    })
}

/// Decode a `TEXT` record.
fn parse_text(row: &Row) -> Result<Text, Error> {
    let map = object(&row.body)?;
    Ok(Text {
        id: row.id.clone(),
        layer: field_u32(map, "layerId")?,
        x: field_number(map, "x")?,
        y: field_number(map, "y")?,
        text: string(map, "text")?,
        font_family: optional_string(map, "fontFamily")?.unwrap_or_else(|| "default".into()),
        font_size: field_number(map, "fontSize")?,
        stroke_width: field_number(map, "strokeWidth")?,
        origin: optional_string(map, "origin")?.unwrap_or_else(|| "LEFT_BOTTOM".into()),
        angle: optional_number(map, "angle")?.unwrap_or(0.0),
        reverse: optional_bool(map, "reverse")?,
        expansion: optional_number(map, "expansion")?.unwrap_or(0.0),
        mirror: optional_bool(map, "mirror")?,
        locked: optional_bool(map, "locked")?,
    })
}

/// Decode a `REGION` record and its paths.
fn parse_region(row: &Row) -> Result<Region, Error> {
    let map = object(&row.body)?;
    let prohibit_type = match map.get("prohibitType") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(text) => Ok(text.clone()),
                Value::Number(number) => Ok(number.to_string()),
                _ => Err(Error::InvalidRecord("prohibitType items must be strings or numbers".into())),
            })
            .collect::<Result<Vec<_>, Error>>()?,
        _ => return Err(Error::InvalidRecord("prohibitType must be an array".into())),
    };
    Ok(Region {
        id: row.id.clone(),
        layer: field_u32(map, "layerId")?,
        width: field_number(map, "width")?,
        region_type: optional_string(map, "regionType")?.unwrap_or_else(|| "PROHIBIT".into()),
        prohibit_type,
        path: parse_complex_path(map.get("path").ok_or_else(|| Error::InvalidRecord("REGION is missing path".into()))?)?,
        name: optional_string(map, "name")?,
    })
}

/// Decode a `DIMENSION` record.
fn parse_dimension(row: &Row) -> Result<Dimension, Error> {
    let map = object(&row.body)?;
    let coords = map
        .get("coords")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::InvalidRecord("DIMENSION is missing coords".into()))?
        .iter()
        .enumerate()
        .map(|(index, value)| number(value, &format!("dimension coordinate {index}")))
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(Dimension {
        id: row.id.clone(),
        id_kind: optional_string(map, "type")?.unwrap_or_default(),
        layer: field_u32(map, "layerId")?,
        unit: optional_string(map, "unit")?.unwrap_or_default(),
        stroke_width: optional_number(map, "strokeWidth")?.unwrap_or(0.0),
        precision: optional_integer(map, "precision")?.unwrap_or(0),
        coords,
    })
}

/// Decode a `VIA` record.
fn parse_via(row: &Row) -> Result<Via, Error> {
    let map = object(&row.body)?;
    Ok(Via {
        id: row.id.clone(),
        net_name: optional_string(map, "netName")?.unwrap_or_default(),
        rule_name: optional_string(map, "ruleName")?.unwrap_or_default(),
        center: point(field_number(map, "centerX")?, field_number(map, "centerY")?),
        hole_diameter: field_number(map, "holeDiameter")?,
        via_diameter: field_number(map, "viaDiameter")?,
        via_type: optional_string(map, "viaType")?.unwrap_or_else(|| "NORMAL".into()),
        top_solder_expansion: optional_number(map, "topSolderExpansion")?,
        bottom_solder_expansion: optional_number(map, "bottomSolderExpansion")?,
        locked: optional_bool(map, "locked")?,
    })
}

/// Decode a copper `POUR` record.
fn parse_pour(row: &Row) -> Result<Pour, Error> {
    let map = object(&row.body)?;
    let pour_type = match map.get("pourType") {
        Some(Value::Object(object)) => optional_string(object, "pourType")?.unwrap_or_default(),
        _ => String::new(),
    };
    Ok(Pour {
        id: row.id.clone(),
        layer: field_u32(map, "layerId")?,
        net_name: optional_string(map, "netName")?.unwrap_or_default(),
        width: optional_number(map, "width")?.unwrap_or(0.0),
        name: optional_string(map, "name")?.unwrap_or_default(),
        order: optional_integer(map, "order")?.unwrap_or(0),
        path: parse_complex_path(map.get("path").ok_or_else(|| Error::InvalidRecord("POUR is missing path".into()))?)?,
        pour_type,
        keep_island: optional_bool(map, "keepIsland")?,
    })
}

/// Decode a cached `POURED` fill record.
fn parse_poured(row: &Row) -> Result<Poured, Error> {
    let parts = parse_keyed_id(&row.id)?;
    if parts.first().and_then(Value::as_str) != Some("POURED") {
        return Err(Error::InvalidRecord("POURED id must start with POURED".into()));
    }
    let pour_id = keyed_string(&parts, 1, "POURED")?;
    let fill_count = row.body.get("pourFill").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
    Ok(Poured { id: row.id.clone(), pour_id, fill_count })
}

/// Decode a `COMPONENT` placement.
fn parse_component(row: &Row) -> Result<Component, Error> {
    let map = object(&row.body)?;
    Ok(Component {
        id: row.id.clone(),
        layer: field_u32(map, "layerId")?,
        x: field_number(map, "x")?,
        y: field_number(map, "y")?,
        angle: optional_number(map, "angle")?.unwrap_or(0.0),
        locked: optional_bool(map, "locked")?,
    })
}

/// Decode an `ATTR` record attached to a parent object.
fn parse_attr(row: &Row) -> Result<Attr, Error> {
    let map = object(&row.body)?;
    let key = optional_string(map, "key")?.unwrap_or_default();
    Ok(Attr {
        id: row.id.clone(),
        parent_id: optional_string(map, "parentId")?.unwrap_or_default(),
        key,
        value: optional_string(map, "value")?.unwrap_or_default(),
        x: optional_number(map, "x")?,
        y: optional_number(map, "y")?,
        layer: map.get("layerId").map(|_| field_u32(map, "layerId")).transpose()?.unwrap_or(0),
        value_visible: optional_bool(map, "valueVisible")?,
        font_family: optional_string(map, "fontFamily")?.unwrap_or_else(|| "default".into()),
        font_size: optional_number(map, "fontSize")?,
        stroke_width: optional_number(map, "strokeWidth")?,
        origin: optional_string(map, "origin")?.unwrap_or_else(|| "LEFT_BOTTOM".into()),
        angle: optional_number(map, "angle")?.unwrap_or(0.0),
        mirror: optional_bool(map, "mirror")?,
    })
}

/// Decode a `PAD_NET` row linking a component pad to its net.
fn parse_pad_net(row: &Row) -> Result<PadNet, Error> {
    let parts = parse_keyed_id(&row.id)?;
    if parts.first().and_then(Value::as_str) != Some("PAD_NET") {
        return Err(Error::InvalidRecord("PAD_NET id must start with PAD_NET".into()));
    }
    Ok(PadNet {
        id: row.id.clone(),
        component_id: keyed_string(&parts, 1, "PAD_NET")?,
        pad_number: keyed_string(&parts, 2, "PAD_NET")?,
        pad_id: keyed_string(&parts, 3, "PAD_NET")?,
        net_name: optional_string(object(&row.body)?, "padNet")?.unwrap_or_default(),
    })
}

/// Decode a `LAYER` record; `None` when it names neither a layer name nor a layer type.
fn parse_layer(row: &Row) -> Result<Option<Layer>, Error> {
    let map = object(&row.body)?;
    if map.get("layerName").is_none() && map.get("layerType").is_none() {
        return Ok(None);
    }
    let code = if let Some(value) = map.get("layerId") {
        u32::try_from(integer(value, "layerId")?).map_err(|_| Error::InvalidRecord("layerId is out of range".into()))?
    } else if row.id.starts_with('[') {
        keyed_code(&parse_keyed_id(&row.id)?, "LAYER")?
    } else {
        return Err(Error::InvalidRecord("LAYER record has no layerId".into()));
    };
    Ok(Some(Layer {
        code,
        layer_type: optional_string(map, "layerType")?.unwrap_or_default(),
        name: optional_string(map, "layerName")?.unwrap_or_default(),
        used: optional_bool(map, "use")?,
    }))
}

/// Decode a `LAYER_PHYS` stackup row.
fn parse_layer_phys(row: &Row) -> Result<LayerPhys, Error> {
    let code = keyed_code(&parse_keyed_id(&row.id)?, "LAYER_PHYS")?;
    let map = object(&row.body)?;
    Ok(LayerPhys {
        code,
        material: optional_string(map, "material")?,
        thickness: optional_number(map, "thickness")?.unwrap_or(0.0),
        permittivity: optional_number(map, "permittivity")?,
        loss_tangent: optional_number(map, "lossTangent")?,
        keep_island: optional_bool(map, "isKeepIsland")?,
        z_index: optional_integer(map, "zIndex")?.unwrap_or(0),
    })
}

/// Fold the pad solder-mask or paste expansion of one design-rule row into `rules`; other rules are ignored.
fn parse_rules(row: &Row, rules: &mut Rules) -> Result<(), Error> {
    let map = object(&row.body)?;
    let Some(context) = map.get("ruleContext").and_then(Value::as_object) else { return Ok(()) };
    let top = optional_number(context, "padTopExpan")?;
    let bottom = optional_number(context, "padBotExpan")?;
    if top.is_none() && bottom.is_none() {
        return Ok(());
    }
    let id = row.id.to_ascii_lowercase();
    if id.contains("solder") {
        rules.solder_mask_top = top;
        rules.solder_mask_bottom = bottom;
    } else if id.contains("paste") {
        rules.paste_top = top;
        rules.paste_bottom = bottom;
    }
    Ok(())
}

/// The title of the first `META` row, empty when none is set.
fn parse_meta_title(document: &Document) -> String {
    document.rows.iter().find(|row| row.kind == "META").and_then(|row| row.body.get("title")).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// Store a decoded item, or note why its record can't be decoded so the others are still read.
fn keep<T>(row: &Row, decoded: Result<T, Error>, items: &mut Vec<T>, skipped: &mut Vec<String>) {
    match decoded {
        Ok(item) => items.push(item),
        Err(error) => skipped.push(format!("{} record {}: {error}", row.kind, row.id)),
    }
}

/// Decode the PCB document rows used by the importer.
///
/// One item whose record can't be decoded is named in [`BoardDocument::skipped`] and the rest are
/// read. A layer, stackup, rule or board-outline record affects the whole board, so a bad one is
/// an error. Unsupported primitive kinds remain available through the source [`Document`].
pub fn board_document(document: &Document) -> Result<BoardDocument, Error> {
    let mut board = BoardDocument {
        title: parse_meta_title(document),
        layers: BTreeMap::new(),
        layer_phys: BTreeMap::new(),
        rules: Rules::default(),
        components: Vec::new(),
        attrs: Vec::new(),
        pad_nets: Vec::new(),
        vias: Vec::new(),
        pours: Vec::new(),
        poured: Vec::new(),
        dimensions: Vec::new(),
        outline: Vec::new(),
        primitives: Primitives::default(),
        skipped: Vec::new(),
    };
    let skipped = &mut board.skipped;
    for row in &document.rows {
        match row.kind.as_str() {
            "PAD" => keep(row, parse_pad(row), &mut board.primitives.pads, skipped),
            "LINE" => keep(row, parse_line(row), &mut board.primitives.lines, skipped),
            "ARC" => keep(row, parse_arc(row), &mut board.primitives.arcs, skipped),
            "POLY" => keep(row, parse_poly(row), &mut board.primitives.polys, skipped),
            "FILL" => keep(row, parse_fill(row), &mut board.primitives.fills, skipped),
            "STRING" => keep(row, parse_text(row), &mut board.primitives.texts, skipped),
            "REGION" => keep(row, parse_region(row), &mut board.primitives.regions, skipped),
            "DIMENSION" => keep(row, parse_dimension(row), &mut board.dimensions, skipped),
            "VIA" => keep(row, parse_via(row), &mut board.vias, skipped),
            "POUR" => keep(row, parse_pour(row), &mut board.pours, skipped),
            "POURED" => keep(row, parse_poured(row), &mut board.poured, skipped),
            "COMPONENT" => keep(row, parse_component(row), &mut board.components, skipped),
            "ATTR" => keep(row, parse_attr(row), &mut board.attrs, skipped),
            "PAD_NET" => keep(row, parse_pad_net(row), &mut board.pad_nets, skipped),
            "LAYER" => {
                if let Some(layer) = parse_layer(row)? {
                    board.layers.insert(layer.code, layer);
                }
            }
            "LAYER_PHYS" => {
                let layer = parse_layer_phys(row)?;
                board.layer_phys.insert(layer.code, layer);
            }
            "RULE" => parse_rules(row, &mut board.rules)?,
            "BOARD" => {
                if let Some(path) = row.body.get("path") {
                    board.outline.push(parse_complex_path(path)?);
                }
            }
            _ => {}
        }
    }
    Ok(board)
}

/// Decode a footprint document's drawing primitives.
///
/// A pad, region or non-copper drawing whose record can't be decoded is named in
/// [`FootprintDocument::skipped`]. A bad record that is on copper, or whose layer can't be read, is
/// an error, because the footprint would silently lose copper.
pub fn footprint_document(document: &Document) -> Result<FootprintDocument, Error> {
    let mut primitives = Primitives::default();
    let mut skipped = Vec::new();
    // Drawings on these layers are conductive.
    let copper = |row: &Row| row.body.get("layerId").and_then(Value::as_u64).is_none_or(|layer| matches!(layer, 1 | 2 | 12 | 15..=46));
    for row in &document.rows {
        let before = skipped.len();
        match row.kind.as_str() {
            "PAD" => keep(row, parse_pad(row), &mut primitives.pads, &mut skipped),
            "LINE" => keep(row, parse_line(row), &mut primitives.lines, &mut skipped),
            "ARC" => keep(row, parse_arc(row), &mut primitives.arcs, &mut skipped),
            "POLY" => keep(row, parse_poly(row), &mut primitives.polys, &mut skipped),
            "FILL" => keep(row, parse_fill(row), &mut primitives.fills, &mut skipped),
            "STRING" => keep(row, parse_text(row), &mut primitives.texts, &mut skipped),
            "REGION" => keep(row, parse_region(row), &mut primitives.regions, &mut skipped),
            _ => {}
        }
        if skipped.len() > before && !matches!(row.kind.as_str(), "PAD" | "REGION") && copper(row) {
            return Err(Error::InvalidRecord(skipped.swap_remove(before)));
        }
    }
    Ok(FootprintDocument { uuid: document.uuid.clone(), title: parse_meta_title(document), primitives, skipped })
}

/// Decode a device document's metadata and attributes.
pub fn device_document(document: &Document) -> Result<DeviceDocument, Error> {
    let meta = document.rows.iter().find(|row| row.kind == "META").ok_or_else(|| Error::InvalidRecord("DEVICE document has no META row".into()))?;
    let map = object(&meta.body)?;
    let title = optional_string(map, "title")?.unwrap_or_default();
    let mut attributes = BTreeMap::new();
    if let Some(Value::Object(values)) = map.get("attributes") {
        for (key, value) in values {
            if let Some(text) = value.as_str() {
                attributes.insert(key.clone(), text.to_owned());
            }
        }
    }
    Ok(DeviceDocument { uuid: document.uuid.clone(), title, attributes })
}

/// Decode the `padNet` field from a `PAD_NET` body when it is present.
pub fn pad_net_name(row: &Row) -> Result<String, Error> {
    let map = object(&row.body)?;
    Ok(optional_string(map, "padNet")?.unwrap_or_default())
}
