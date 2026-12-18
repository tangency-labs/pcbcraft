//! Typed decoding of EasyEDA Pro schematic documents: `SYMBOL`, `DEVICE` and `SCH_PAGE`.
//!
//! Schematic coordinates are in 0.01 inch units (0.254 mm) with Y pointing down, like the
//! native canvas; angles are counter-clockwise on screen. A pin's `x`/`y` is its connection
//! point and its `rotation` points from that point toward the symbol body.

use crate::pcb::{field_number, object, optional_bool, optional_number, optional_string};
use crate::raw::Document;
use crate::Error;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// A symbol pin.
#[derive(Debug, Clone, PartialEq)]
pub struct SymbolPin {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub length: f64,
    pub rotation: f64,
    pub name: String,
    pub number: String,
    /// The `Pin Type` attribute: `IN`, `OUT`, `BI`, `Undefined` and so on.
    pub pin_type: String,
}

/// A symbol drawing primitive.
#[derive(Debug, Clone, PartialEq)]
pub enum SymbolGraphic {
    Rect { x1: f64, y1: f64, x2: f64, y2: f64, filled: bool },
    Poly { points: Vec<(f64, f64)>, closed: bool, filled: bool },
    Circle { x: f64, y: f64, radius: f64, filled: bool },
    /// A circular arc through three points.
    Arc { start: (f64, f64), through: (f64, f64), end: (f64, f64) },
    Text { x: f64, y: f64, rotation: f64, value: String, size: Option<f64> },
}

/// One part (unit) of a symbol document.
#[derive(Debug, Clone, PartialEq)]
pub struct SymbolPart {
    pub id: String,
    pub pins: Vec<SymbolPin>,
    pub graphics: Vec<SymbolGraphic>,
    /// Primitive kinds on this part that the decoder does not represent, with counts.
    pub unsupported: BTreeMap<String, usize>,
}

/// A decoded `SYMBOL` document.
#[derive(Debug, Clone, PartialEq)]
pub struct SymbolDocument {
    pub uuid: String,
    pub title: String,
    pub parts: Vec<SymbolPart>,
}

/// A placed component on a schematic page.
#[derive(Debug, Clone, PartialEq)]
pub struct PageComponent {
    pub id: String,
    pub part_id: String,
    pub x: f64,
    pub y: f64,
    pub rotation: f64,
    pub mirror: bool,
    /// Its `ATTR` rows by key: `Designator`, `Symbol`, `Device`, `Global Net Name`, `NO_CONNECT`…
    pub attrs: BTreeMap<String, String>,
}

/// A wire: straight pieces sharing one `WIRE` group.
#[derive(Debug, Clone, PartialEq)]
pub struct PageWire {
    pub id: String,
    pub pieces: Vec<((f64, f64), (f64, f64))>,
    /// Its `NET` attribute, the net name EasyEDA resolved for it.
    pub net: Option<String>,
}

/// Free text on a page.
#[derive(Debug, Clone, PartialEq)]
pub struct PageText {
    pub x: f64,
    pub y: f64,
    pub rotation: f64,
    pub value: String,
    pub size: Option<f64>,
}

/// A decoded `SCH_PAGE` document.
#[derive(Debug, Clone, PartialEq)]
pub struct PageDocument {
    pub uuid: String,
    pub title: String,
    pub components: Vec<PageComponent>,
    pub wires: Vec<PageWire>,
    pub texts: Vec<PageText>,
    /// Record kinds not represented (graphics lines and rectangles, images…), with counts.
    pub unsupported: BTreeMap<String, usize>,
}

/// A `DEVICE` document's attributes: the designator prefix, name and footprint link.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceDocument {
    pub uuid: String,
    pub title: String,
    pub attributes: BTreeMap<String, String>,
}

/// The `title` of a document's `META` row, empty when there is none.
fn meta<'a>(document: &'a Document) -> Option<&'a Map<String, Value>> {
    document.rows.iter().find(|row| row.kind == "META").and_then(|row| row.body.as_object())
}

/// A required point pair from `map` as `(x, y)`.
fn pair(map: &Map<String, Value>, x: &str, y: &str) -> Result<(f64, f64), Error> {
    Ok((field_number(map, x)?, field_number(map, y)?))
}

/// Whether a fill style names a visible fill. A missing `fillStyle` and `fillColor` is none.
fn filled(map: &Map<String, Value>) -> bool {
    map.get("fillColor").is_some_and(|value| !value.is_null()) || map.get("fillStyle").and_then(Value::as_str).is_some_and(|style| style != "NONE")
}

/// Decode a `SYMBOL` document into its parts, pins and drawing primitives.
pub fn symbol_document(document: &Document) -> Result<SymbolDocument, Error> {
    let title = meta(document).and_then(|map| map.get("title")).and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut parts: Vec<SymbolPart> = Vec::new();
    let part_index = |parts: &mut Vec<SymbolPart>, id: &str| -> usize {
        if let Some(index) = parts.iter().position(|part| part.id == id) {
            return index;
        }
        parts.push(SymbolPart { id: id.to_owned(), pins: Vec::new(), graphics: Vec::new(), unsupported: BTreeMap::new() });
        parts.len() - 1
    };
    // Pin names, numbers and types are `ATTR` rows whose parent is the pin.
    let mut pin_attrs: BTreeMap<&str, BTreeMap<&str, &str>> = BTreeMap::new();
    for row in &document.rows {
        if row.kind == "ATTR" {
            let map = object(&row.body)?;
            let parent = map.get("parentId").and_then(Value::as_str).unwrap_or_default();
            if !parent.is_empty() {
                let key = map.get("key").and_then(Value::as_str).unwrap_or_default();
                let value = map.get("value").and_then(Value::as_str).unwrap_or_default();
                pin_attrs.entry(parent).or_default().insert(key, value);
            }
        }
    }
    for row in &document.rows {
        if matches!(row.kind.as_str(), "META" | "CANVAS" | "ATTR" | "ELE_PLACEHOLDER" | "PART" | "GROUP" | "OBJ") {
            continue;
        }
        let map = object(&row.body)?;
        let part_id = map.get("partId").and_then(Value::as_str).unwrap_or_default();
        let index = part_index(&mut parts, part_id);
        let part = &mut parts[index];
        match row.kind.as_str() {
            "PIN" => {
                let attrs = pin_attrs.get(row.id.as_str());
                let attr = |key: &str| attrs.and_then(|attrs| attrs.get(key)).copied().unwrap_or_default().to_owned();
                part.pins.push(SymbolPin {
                    id: row.id.clone(),
                    x: field_number(map, "x")?,
                    y: field_number(map, "y")?,
                    length: optional_number(map, "length")?.unwrap_or(0.0),
                    rotation: optional_number(map, "rotation")?.unwrap_or(0.0),
                    name: attr("Pin Name"),
                    number: attr("Pin Number"),
                    pin_type: attr("Pin Type"),
                });
            }
            "RECT" => part.graphics.push(SymbolGraphic::Rect {
                x1: field_number(map, "dotX1")?,
                y1: field_number(map, "dotY1")?,
                x2: field_number(map, "dotX2")?,
                y2: field_number(map, "dotY2")?,
                filled: filled(map),
            }),
            "CIRCLE" => part.graphics.push(SymbolGraphic::Circle {
                x: field_number(map, "centerX")?,
                y: field_number(map, "centerY")?,
                radius: field_number(map, "radius")?,
                filled: filled(map),
            }),
            "ARC" => part.graphics.push(SymbolGraphic::Arc {
                start: pair(map, "startX", "startY")?,
                through: pair(map, "referX", "referY")?,
                end: pair(map, "endX", "endY")?,
            }),
            "POLY" => {
                let points = map
                    .get("points")
                    .and_then(Value::as_array)
                    .ok_or_else(|| Error::InvalidRecord(format!("POLY {} has no points", row.id)))?
                    .iter()
                    .map(|point| {
                        let point = object(point)?;
                        pair(point, "x", "y")
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                part.graphics.push(SymbolGraphic::Poly { points, closed: optional_bool(map, "closed"), filled: filled(map) });
            }
            "TEXT" => part.graphics.push(SymbolGraphic::Text {
                x: field_number(map, "x")?,
                y: field_number(map, "y")?,
                rotation: optional_number(map, "rotation")?.unwrap_or(0.0),
                value: optional_string(map, "value")?.unwrap_or_default(),
                size: optional_number(map, "fontSize")?,
            }),
            other => *part.unsupported.entry(other.to_owned()).or_default() += 1,
        }
    }
    Ok(SymbolDocument { uuid: document.uuid.clone(), title, parts })
}

/// Decode a `DEVICE` document's attributes.
pub fn device_document(document: &Document) -> DeviceDocument {
    let map = meta(document);
    let title = map.and_then(|map| map.get("title")).and_then(Value::as_str).unwrap_or_default().to_owned();
    let attributes = map
        .and_then(|map| map.get("attributes"))
        .and_then(Value::as_object)
        .map(|attributes| attributes.iter().filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned()))).collect())
        .unwrap_or_default();
    DeviceDocument { uuid: document.uuid.clone(), title, attributes }
}

/// Decode a `SCH_PAGE` document: placed components, wires and free text.
pub fn page_document(document: &Document) -> Result<PageDocument, Error> {
    let title = meta(document).and_then(|map| map.get("title")).and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut attrs: BTreeMap<&str, BTreeMap<String, String>> = BTreeMap::new();
    for row in document.rows.iter().filter(|row| row.kind == "ATTR") {
        let map = object(&row.body)?;
        let parent = map.get("parentId").and_then(Value::as_str).unwrap_or_default();
        let key = map.get("key").and_then(Value::as_str).unwrap_or_default();
        if !parent.is_empty() && !key.is_empty() {
            let value = map.get("value").and_then(Value::as_str).unwrap_or_default();
            attrs.entry(parent).or_default().insert(key.to_owned(), value.to_owned());
        }
    }
    let mut page = PageDocument {
        uuid: document.uuid.clone(),
        title,
        components: Vec::new(),
        wires: Vec::new(),
        texts: Vec::new(),
        unsupported: BTreeMap::new(),
    };
    let mut pieces: BTreeMap<&str, Vec<((f64, f64), (f64, f64))>> = BTreeMap::new();
    for row in document.rows.iter().filter(|row| row.kind == "LINE") {
        let map = object(&row.body)?;
        if let Some(group) = map.get("lineGroup").and_then(Value::as_str).filter(|group| !group.is_empty()) {
            pieces.entry(group).or_default().push((pair(map, "startX", "startY")?, pair(map, "endX", "endY")?));
        } else {
            *page.unsupported.entry("LINE".into()).or_default() += 1;
        }
    }
    for row in &document.rows {
        let kind = row.kind.as_str();
        if matches!(kind, "META" | "CANVAS" | "ATTR" | "ELE_PLACEHOLDER" | "LINE") {
            continue;
        }
        let map = object(&row.body)?;
        match kind {
            "COMPONENT" => page.components.push(PageComponent {
                id: row.id.clone(),
                part_id: map.get("partId").and_then(Value::as_str).unwrap_or_default().to_owned(),
                x: field_number(map, "x")?,
                y: field_number(map, "y")?,
                rotation: optional_number(map, "rotation")?.unwrap_or(0.0),
                mirror: optional_bool(map, "isMirror"),
                attrs: attrs.get(row.id.as_str()).cloned().unwrap_or_default(),
            }),
            "WIRE" => page.wires.push(PageWire {
                id: row.id.clone(),
                pieces: pieces.remove(row.id.as_str()).unwrap_or_default(),
                net: attrs.get(row.id.as_str()).and_then(|attrs| attrs.get("NET")).cloned(),
            }),
            "TEXT" => page.texts.push(PageText {
                x: field_number(map, "x")?,
                y: field_number(map, "y")?,
                rotation: optional_number(map, "rotation")?.unwrap_or(0.0),
                value: optional_string(map, "value")?.unwrap_or_default(),
                size: optional_number(map, "fontSize")?,
            }),
            other => *page.unsupported.entry(other.to_owned()).or_default() += 1,
        }
    }
    Ok(page)
}
