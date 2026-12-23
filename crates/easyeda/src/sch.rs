//! Typed decoding of EasyEDA Pro schematic documents: `SYMBOL` and `SCH_PAGE`. `DEVICE`
//! documents are decoded by [`crate::pcb::device_document`].
//!
//! Schematic coordinates are in 0.01 inch units (0.254 mm) with Y pointing down, like the
//! native canvas; angles are counter-clockwise on screen. A pin's `x`/`y` is its connection
//! point and its `rotation` points from that point toward the symbol body.

use crate::Error;
use crate::pcb::{field_number, object, optional_bool, optional_number, optional_string};
use crate::raw::Document;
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
    Rect {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        filled: bool,
    },
    Poly {
        points: Vec<(f64, f64)>,
        closed: bool,
        filled: bool,
    },
    Circle {
        x: f64,
        y: f64,
        radius: f64,
        filled: bool,
    },
    /// A circular arc through three points.
    Arc {
        start: (f64, f64),
        through: (f64, f64),
        end: (f64, f64),
    },
    Text {
        x: f64,
        y: f64,
        rotation: f64,
        value: String,
        size: Option<f64>,
    },
}

/// One part (unit) of a symbol document.
#[derive(Debug, Clone, PartialEq)]
pub struct SymbolPart {
    pub id: String,
    pub pins: Vec<SymbolPin>,
    pub graphics: Vec<SymbolGraphic>,
    /// The part's own `ATTR` rows by key: `Designator`, `Symbol`, `Global Net Name`…
    pub attrs: BTreeMap<String, String>,
    /// Primitive kinds on this part that the decoder does not represent, with counts.
    pub unsupported: BTreeMap<String, usize>,
}

/// A decoded `SYMBOL` document.
#[derive(Debug, Clone, PartialEq)]
pub struct SymbolDocument {
    pub uuid: String,
    pub title: String,
    pub parts: Vec<SymbolPart>,
    /// Unrepresented primitive kinds that name no part, with counts.
    pub unsupported: BTreeMap<String, usize>,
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

/// One straight wire piece: its start and end points.
pub type Piece = ((f64, f64), (f64, f64));

/// A wire: straight pieces sharing one `WIRE` group.
#[derive(Debug, Clone, PartialEq)]
pub struct PageWire {
    pub id: String,
    pub pieces: Vec<Piece>,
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

/// The `title` of a document's `META` row, empty when there is none.
fn meta(document: &Document) -> Option<&Map<String, Value>> {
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
///
/// A `Pin Number` attribute that is present but not a string is an [`Error::InvalidRecord`]; an
/// absent one leaves the pin number empty for the caller to generate.
pub fn symbol_document(document: &Document) -> Result<SymbolDocument, Error> {
    let title = meta(document).and_then(|map| map.get("title")).and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut parts: Vec<SymbolPart> = Vec::new();
    // Part ids map to their first-seen position, so lookups stay constant-time.
    let mut part_ids: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut part_index = |parts: &mut Vec<SymbolPart>, id: &str| -> usize {
        if let Some(&index) = part_ids.get(id) {
            return index;
        }
        part_ids.insert(id.to_owned(), parts.len());
        parts.push(SymbolPart { id: id.to_owned(), pins: Vec::new(), graphics: Vec::new(), attrs: BTreeMap::new(), unsupported: BTreeMap::new() });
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
                // A present non-string pin number would otherwise read as empty and be replaced
                // by a generated one, so it is refused.
                if key == "Pin Number" && map.get("value").is_some_and(|value| !value.is_string()) {
                    return Err(Error::InvalidRecord(format!("ATTR {} Pin Number must be a string", row.id)));
                }
                let value = map.get("value").and_then(Value::as_str).unwrap_or_default();
                pin_attrs.entry(parent).or_default().insert(key, value);
            }
        }
    }
    let mut unsupported: BTreeMap<String, usize> = BTreeMap::new();
    for row in &document.rows {
        if row.kind == "ATTR" {
            let map = object(&row.body)?;
            if map.get("parentId").and_then(Value::as_str).unwrap_or_default().is_empty() {
                let index = part_index(&mut parts, map.get("partId").and_then(Value::as_str).unwrap_or_default());
                let key = map.get("key").and_then(Value::as_str).unwrap_or_default();
                if !key.is_empty() {
                    parts[index].attrs.insert(key.to_owned(), map.get("value").and_then(Value::as_str).unwrap_or_default().to_owned());
                }
            }
            continue;
        }
        if row.kind.ends_with("_PLACEHOLDER") || matches!(row.kind.as_str(), "META" | "CANVAS" | "PART" | "GROUP" | "OBJ") {
            continue;
        }
        // Only a supported kind needs an object body; any other is just counted.
        if !matches!(row.kind.as_str(), "PIN" | "RECT" | "CIRCLE" | "ARC" | "POLY" | "TEXT") {
            // A record that names no part is counted on the document, so it is not lost with a
            // part nothing places.
            let count = match row.body.get("partId").and_then(Value::as_str).filter(|id| !id.is_empty()) {
                Some(part_id) => {
                    let index = part_index(&mut parts, part_id);
                    &mut parts[index].unsupported
                }
                None => &mut unsupported,
            };
            *count.entry(row.kind.clone()).or_default() += 1;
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
                part.graphics.push(SymbolGraphic::Poly { points, closed: optional_bool(map, "closed")?, filled: filled(map) });
            }
            "TEXT" => part.graphics.push(SymbolGraphic::Text {
                x: field_number(map, "x")?,
                y: field_number(map, "y")?,
                rotation: optional_number(map, "rotation")?.unwrap_or(0.0),
                value: optional_string(map, "value")?.unwrap_or_default(),
                size: optional_number(map, "fontSize")?,
            }),
            _ => {}
        }
    }
    Ok(SymbolDocument { uuid: document.uuid.clone(), title, parts, unsupported })
}

/// Decode a `SCH_PAGE` document: placed components, wires and free text.
///
/// A live wire whose `NET` attribute is present but not a string is an
/// [`Error::InvalidRecord`]; an absent `NET` leaves the wire unnamed.
pub fn page_document(document: &Document) -> Result<PageDocument, Error> {
    let title = meta(document).and_then(|map| map.get("title")).and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut attrs: BTreeMap<&str, BTreeMap<String, String>> = BTreeMap::new();
    // Parents whose `NET` attribute is present but not a string; refused only if the parent is a
    // live wire, since other records never read `NET`.
    let mut bad_net: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for row in document.rows.iter().filter(|row| row.kind == "ATTR") {
        let map = object(&row.body)?;
        let parent = map.get("parentId").and_then(Value::as_str).unwrap_or_default();
        let key = map.get("key").and_then(Value::as_str).unwrap_or_default();
        if !parent.is_empty() && !key.is_empty() {
            if key == "NET" && map.get("value").is_some_and(|value| !value.is_string()) {
                bad_net.insert(parent);
            }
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
    let mut pieces: BTreeMap<&str, Vec<Piece>> = BTreeMap::new();
    for row in document.rows.iter().filter(|row| row.kind == "LINE") {
        let map = object(&row.body)?;
        // An absent, null or empty group is free artwork; a group of the wrong type would
        // silently drop a wire segment, so it is refused.
        match map.get("lineGroup") {
            None | Some(Value::Null) => *page.unsupported.entry("LINE".into()).or_default() += 1,
            Some(Value::String(group)) if group.is_empty() => *page.unsupported.entry("LINE".into()).or_default() += 1,
            Some(Value::String(group)) => {
                pieces.entry(group.as_str()).or_default().push((pair(map, "startX", "startY")?, pair(map, "endX", "endY")?));
            }
            Some(_) => return Err(Error::InvalidRecord(format!("LINE {} lineGroup must be a string", row.id))),
        }
    }
    for row in &document.rows {
        let kind = row.kind.as_str();
        if kind.ends_with("_PLACEHOLDER") || matches!(kind, "META" | "CANVAS" | "ATTR" | "LINE") {
            continue;
        }
        // Only a supported kind needs an object body; any other is just counted.
        if !matches!(kind, "COMPONENT" | "WIRE" | "TEXT") {
            *page.unsupported.entry(kind.to_owned()).or_default() += 1;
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
                mirror: optional_bool(map, "isMirror")?,
                attrs: attrs.get(row.id.as_str()).cloned().unwrap_or_default(),
            }),
            "WIRE" if bad_net.contains(row.id.as_str()) => {
                return Err(Error::InvalidRecord(format!("WIRE {} NET attribute must be a string", row.id)));
            }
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
            _ => {}
        }
    }
    // A `LINE` whose `WIRE` row is gone has no owner: EasyEDA Pro keeps such leftovers in saved
    // files after a wire is deleted. They are not wires of this page, so they are counted and
    // reported as left out instead of refusing the page.
    let orphans: usize = pieces.values().map(Vec::len).sum();
    if orphans > 0 {
        page.unsupported.insert("LINE (wire segment without a live WIRE row)".into(), orphans);
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use crate::read_epru;

    const SYMBOL: &str = concat!(
        r#"{"type":"DOCHEAD","ticket":1}||{"docType":"SYMBOL","uuid":"sym-res"}|"#,
        "\n",
        r#"{"type":"META","ticket":2,"id":"META"}||{"title":"Res"}|"#,
        "\n",
        r#"{"type":"PART","ticket":3,"id":"R.1"}||{"BBOX":[-10,-5,10,5],"title":"R.1"}|"#,
        "\n",
        r#"{"type":"ATTR","ticket":4,"id":"a0"}||{"partId":"R.1","parentId":"","key":"Global Net Name","value":"GND"}|"#,
        "\n",
        r#"{"type":"PIN","ticket":5,"id":"p1"}||{"partId":"R.1","x":-20,"y":0,"length":10,"rotation":0}|"#,
        "\n",
        r#"{"type":"ATTR","ticket":6,"id":"a1"}||{"partId":"R.1","parentId":"p1","key":"Pin Number","value":"1"}|"#,
        "\n",
        r#"{"type":"ATTR","ticket":7,"id":"a2"}||{"partId":"R.1","parentId":"p1","key":"Pin Name","value":"A"}|"#,
        "\n",
        r#"{"type":"RECT","ticket":8,"id":"r"}||{"partId":"R.1","dotX1":-10,"dotY1":5,"dotX2":10,"dotY2":-5,"fillColor":null}|"#,
        "\n",
        r#"{"type":"POLY","ticket":9,"id":"q"}||{"partId":"R.1","points":[{"x":0,"y":0},{"x":5,"y":5}],"closed":false}|"#,
        "\n",
        r#"{"type":"ELE_PLACEHOLDER","ticket":10,"id":"z"}||[]|"#,
        "\n",
        r#"{"type":"IMAGE","ticket":11,"id":"i"}||{"partId":"R.1"}|"#,
        "\n",
        r#"{"type":"OBJ_LIST","ticket":12,"id":"o"}||[]|"#,
        "\n",
    );

    #[test]
    fn symbol_documents_decode_pins_graphics_and_part_attributes() {
        let project = read_epru(SYMBOL).unwrap();
        let symbol = symbol_document(&project.documents[0]).unwrap();
        assert_eq!(symbol.title, "Res");
        let part = &symbol.parts[0];
        assert_eq!(part.id, "R.1");
        assert_eq!(part.attrs.get("Global Net Name").map(String::as_str), Some("GND"));
        assert_eq!((part.pins[0].number.as_str(), part.pins[0].name.as_str(), part.pins[0].length), ("1", "A", 10.0));
        assert!(matches!(part.graphics[0], SymbolGraphic::Rect { filled: false, .. }));
        assert!(matches!(part.graphics[1], SymbolGraphic::Poly { closed: false, .. }));
        assert_eq!(part.unsupported.get("IMAGE"), Some(&1));
        // An unsupported record whose body is not an object is counted, not refused.
        assert_eq!(symbol.unsupported.get("OBJ_LIST"), Some(&1));
        assert_eq!(symbol.parts.len(), 1);
    }

    /// Wire segments whose `WIRE` row is gone (left behind by EasyEDA Pro after a deletion) are
    /// counted as left out and do not refuse the page or join another wire.
    #[test]
    fn wire_segments_without_a_wire_row_are_reported_not_refused() {
        let page = concat!(
            r#"{"type":"DOCHEAD","ticket":1}||{"docType":"SCH_PAGE","uuid":"page"}|"#,
            "\n",
            r#"{"type":"WIRE","ticket":2,"id":"w1"}||{}|"#,
            "\n",
            r#"{"type":"LINE","ticket":3,"id":"l1"}||{"lineGroup":"w1","startX":0,"startY":0,"endX":10,"endY":0}|"#,
            "\n",
            r#"{"type":"LINE","ticket":4,"id":"l2"}||{"lineGroup":"gone","startX":0,"startY":5,"endX":10,"endY":5}|"#,
            "\n",
            r#"{"type":"LINE","ticket":5,"id":"l3"}||{"lineGroup":"gone","startX":10,"startY":5,"endX":10,"endY":9}|"#,
            "\n",
        );
        let project = read_epru(page).unwrap();
        let page = page_document(&project.documents[0]).unwrap();
        assert_eq!(page.wires.len(), 1);
        assert_eq!(page.wires[0].pieces.len(), 1);
        assert_eq!(page.unsupported.get("LINE (wire segment without a live WIRE row)"), Some(&2));
    }

    /// Many distinct part ids keep first-seen order, and a mistyped wire group is refused.
    #[test]
    fn part_ids_keep_first_seen_order_and_mistyped_wire_groups_are_refused() {
        let mut text = String::from(concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"SYMBOL","uuid":"s"}|"#, "\n"));
        for (n, part) in ["B.1", "A.1", "B.1"].iter().enumerate() {
            text.push_str(&format!("{{\"type\":\"POLY\",\"ticket\":{},\"id\":\"p{n}\"}}||{{\"partId\":\"{part}\",\"points\":[]}}|\n", n + 2));
        }
        let project = read_epru(&text).unwrap();
        let symbol = symbol_document(&project.documents[0]).unwrap();
        assert_eq!(symbol.parts.iter().map(|part| part.id.as_str()).collect::<Vec<_>>(), ["B.1", "A.1"]);

        let page = concat!(
            r#"{"type":"DOCHEAD","ticket":1}||{"docType":"SCH_PAGE","uuid":"page"}|"#,
            "\n",
            r#"{"type":"WIRE","ticket":2,"id":"w1"}||{}|"#,
            "\n",
            r#"{"type":"LINE","ticket":3,"id":"l1"}||{"lineGroup":true,"startX":0,"startY":0,"endX":10,"endY":0}|"#,
            "\n",
        );
        let project = read_epru(page).unwrap();
        assert!(matches!(page_document(&project.documents[0]), Err(Error::InvalidRecord(_))));
    }

    #[test]
    fn non_string_pin_numbers_and_wire_nets_are_refused() {
        let symbol = |value: &str| {
            let number = format!(r#"{{"type":"ATTR","ticket":3,"id":"a1"}}||{{"partId":"R.1","parentId":"p1","key":"Pin Number","value":{value}}}|"#);
            format!(
                "{}\n{}\n{number}\n",
                r#"{"type":"DOCHEAD","ticket":1}||{"docType":"SYMBOL","uuid":"sym"}|"#,
                r#"{"type":"PIN","ticket":2,"id":"p1"}||{"partId":"R.1","x":0,"y":0}|"#,
            )
        };
        let number = read_epru(&symbol("42")).unwrap();
        assert!(matches!(symbol_document(&number.documents[0]), Err(Error::InvalidRecord(_))));
        let text = read_epru(&symbol(r#""42""#)).unwrap();
        assert_eq!(symbol_document(&text.documents[0]).unwrap().parts[0].pins[0].number, "42");

        let page = |attr: &str| {
            format!(
                "{}\n{}\n{}\n",
                r#"{"type":"DOCHEAD","ticket":1}||{"docType":"SCH_PAGE","uuid":"page"}|"#, r#"{"type":"WIRE","ticket":2,"id":"w1"}||{}|"#, attr,
            )
        };
        let bad = read_epru(&page(r#"{"type":"ATTR","ticket":3,"id":"n"}||{"parentId":"w1","key":"NET","value":42}|"#)).unwrap();
        assert!(matches!(page_document(&bad.documents[0]), Err(Error::InvalidRecord(_))));
        let absent = read_epru(&page("")).unwrap();
        assert_eq!(page_document(&absent.documents[0]).unwrap().wires[0].net, None);
    }

    #[test]
    fn page_documents_decode_components_wires_and_text() {
        let text = concat!(
            r#"{"type":"DOCHEAD","ticket":1}||{"docType":"SCH_PAGE","uuid":"page"}|"#,
            "\n",
            r#"{"type":"META","ticket":2,"id":"META"}||{"title":"Main"}|"#,
            "\n",
            r#"{"type":"COMPONENT","ticket":3,"id":"c1"}||{"partId":"R.1","x":100,"y":100,"rotation":90,"isMirror":true}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":4,"id":"c1a"}||{"parentId":"c1","key":"Designator","value":"R1"}|"#,
            "\n",
            r#"{"type":"WIRE","ticket":5,"id":"w1"}||{}|"#,
            "\n",
            r#"{"type":"LINE","ticket":6,"id":"l1"}||{"lineGroup":"w1","startX":0,"startY":0,"endX":10,"endY":0}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":7,"id":"w1a"}||{"parentId":"w1","key":"NET","value":"SIG"}|"#,
            "\n",
            r#"{"type":"TEXT","ticket":8,"id":"t1"}||{"x":1,"y":2,"value":"note"}|"#,
            "\n",
            r#"{"type":"META_PLACEHOLDER","ticket":9,"id":"m"}||[]|"#,
            "\n",
            r#"{"type":"RECT","ticket":10,"id":"r1"}||[]|"#,
            "\n",
            r#"{"type":"LINE","ticket":11,"id":"l2"}||{"startX":0,"startY":0,"endX":1,"endY":1}|"#,
            "\n",
        );
        let project = read_epru(text).unwrap();
        let page = page_document(&project.documents[0]).unwrap();
        assert_eq!(page.title, "Main");
        let component = &page.components[0];
        assert_eq!((component.part_id.as_str(), component.rotation, component.mirror), ("R.1", 90.0, true));
        assert_eq!(component.attrs.get("Designator").map(String::as_str), Some("R1"));
        assert_eq!(page.wires[0].pieces, vec![((0.0, 0.0), (10.0, 0.0))]);
        assert_eq!(page.wires[0].net.as_deref(), Some("SIG"));
        assert_eq!(page.texts[0].value, "note");
        assert_eq!(page.unsupported.get("RECT"), Some(&1));
        assert_eq!(page.unsupported.get("LINE"), Some(&1));
    }
}
