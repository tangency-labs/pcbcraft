//! EasyEDA Pro schematic pages as native sheets.
//!
//! Each `SCH_PAGE` becomes one sheet. The `SYMBOL` parts its components use become native
//! `pcbcraft-symbol` documents in a disposable library source, and the sheets are built in a
//! scratch [`Session`] through the ordinary commands, as the KiCad schematic import does:
//! placing symbols, setting references, drawing wires and connecting touching pins. The caller
//! only ever receives the finished project, or a refusal that names what could not be imported
//! exactly.
//!
//! EasyEDA's schematic frame is the native one: units of 0.01 inch, Y down, angles
//! counter-clockwise on screen, and a pin's `x`/`y` is its connection point. Wires connect
//! where a wire end meets a pin or another wire's end or interior; a crossing without an end
//! stays apart. Each page is shifted as a whole so its top-left lies inside the paper.

use super::{Imported, Refusals, Report, clean_label};
use crate::kicad_import::symbols::{arc, clip, native_id, valid_number};
use crate::kicad_import::{MAX_WIRE_PIECES, wiring};
use crate::library::sources::{Kind, LOAD};
use crate::schematic::legacy_pin_offset;
use crate::sheets::page::{Page, SET_PAGE};
use crate::{CONNECT_PINS, CommandError, DRAW_WIRE, MIRROR_SYMBOL, PLACE_SYMBOL, Project, SET_SYMBOL_FIELDS, Session, SheetTarget};
use pcbcraft_easyeda::Project as EasyedaProject;
use pcbcraft_easyeda::pcb::{self as pcb_reader, DeviceDocument};
use pcbcraft_easyeda::sch::{self, PageComponent, PageDocument, SymbolDocument, SymbolGraphic, SymbolPart, SymbolPin};
use pcbcraft_kicad::Point;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Nanometres per EasyEDA schematic unit (0.01 inch).
const UNIT_NM: f64 = 254_000.0;
/// The scratch session's library source registration.
const SOURCE: &str = "easyeda-schematic-import";
/// The library identity prefix of the converted symbols.
const LIBRARY_PREFIX: &str = "easyeda-";
/// Where a page's top-left content corner is put on the shifted sheet.
const MARGIN_NM: i64 = 50_800_000;
/// Room kept around a page's retained content for stroke widths and text that extends past the
/// measured symbol geometry, so the paper is chosen with space to spare.
const PAD_NM: i64 = 25_400_000;
/// The longest symbol ID the loader takes.
const MAX_SYMBOL_ID: usize = 64;
/// The stroke used for drawings that name no width.
const STROKE_NM: i64 = 152_400;
/// The most placed components this slice imports, for the same reason as the KiCad import.
const MAX_COMPONENTS: usize = 1000;
/// The most drawing entries one native symbol unit holds.
const MAX_DRAWING: usize = 256;
/// The most points one native polyline holds.
const MAX_POINTS: usize = 64;

/// Axis-aligned native nanometre bounds as `(min, max)` corners.
type Bounds = ((i64, i64), (i64, i64));

/// One converted symbol part: its native document and where its pins are.
struct Converted {
    id: String,
    text: String,
    /// `(terminal, symbol-local position in nm)` in the native frame.
    pins: Vec<(String, (i64, i64))>,
    /// Each pin's symbol-local position in EasyEDA units, parallel to `pins`, used to detect a
    /// source wire contact that native placement cannot reproduce exactly.
    units: Vec<(f64, f64)>,
    /// Whether it is a power symbol, whose placed value names the net.
    power: bool,
    /// Native symbol-local bounds of its pins and retained drawings in nm.
    bounds: Option<Bounds>,
}

/// Convert EasyEDA nanometres from a schematic unit count.
fn nm(units: f64) -> i64 {
    (units * UNIT_NM).round() as i64
}

/// Convert EasyEDA units to nanometres, or `None` when the value isn't finite or doesn't fit
/// comfortably in an `i64`, so later sums can't overflow.
fn checked_nm(units: f64) -> Option<i64> {
    let value = (units * UNIT_NM).round();
    (value.is_finite() && value.abs() < 4.0e18).then_some(value as i64)
}

/// The refusal for a coordinate a native schematic can't hold.
fn out_of_range() -> CommandError {
    CommandError::InvalidParams("An EasyEDA schematic coordinate is too large to import.".into())
}

/// A native point from EasyEDA units.
fn native_point(x: f64, y: f64) -> (i64, i64) {
    (nm(x), nm(y))
}

/// The pin's body-facing orientation name, or `None` for a rotation that isn't exactly a
/// quarter turn (a fractional or non-finite angle is never rounded to one).
fn orientation(rotation: f64) -> Option<&'static str> {
    let turn = rotation.rem_euclid(360.0);
    if turn.fract() != 0.0 {
        return None;
    }
    match turn as i64 {
        0 => Some("right"),
        90 => Some("up"),
        180 => Some("left"),
        270 => Some("down"),
        _ => None,
    }
}

/// The native electrical type for an EasyEDA `Pin Type`, noting a type with no counterpart.
fn electrical_type(pin_type: &str, power: bool, report: &mut Report) -> &'static str {
    if power {
        return "power_in";
    }
    match pin_type.to_ascii_uppercase().as_str() {
        "IN" | "INPUT" => "input",
        "OUT" | "OUTPUT" => "output",
        "BI" | "IO" | "BIDIRECTIONAL" => "bidirectional",
        "PASSIVE" => "passive",
        "POWER" => "power_in",
        "UNDEFINED" | "" => "unspecified",
        _ => {
            report.note("pin types with no native counterpart imported as unspecified");
            "unspecified"
        }
    }
}

/// The reference prefix from a designator such as `U?` or `R12`: its capital letters, `U` when
/// there are none.
fn reference_prefix(designator: &str) -> String {
    let letters: String = designator.chars().filter(char::is_ascii_alphabetic).map(|c| c.to_ascii_uppercase()).take(4).collect();
    if letters.is_empty() { "U".to_owned() } else { letters }
}

/// Convert one symbol part into a native symbol document, or say why it can't be.
///
/// A part with more pins than the native loader's terminal limit is refused before any pin is
/// numbered, and numbers authored on pins are indexed once, so numbering unnumbered pins in
/// file order stays linear however large the part is.
fn convert_part(
    document: &SymbolDocument,
    part: &SymbolPart,
    designator: &str,
    power: bool,
    id: String,
    report: &mut Report,
) -> Result<Converted, String> {
    let reach = crate::library::MAX_DRAWING_NM;
    let within =
        |points: &[(i64, i64)]| points.iter().all(|(x, y)| x.unsigned_abs() <= reach.unsigned_abs() && y.unsigned_abs() <= reach.unsigned_abs());
    if part.pins.len() > crate::library::MAX_TERMINALS {
        return Err(format!("it has {} pins; a native symbol holds at most {}", part.pins.len(), crate::library::MAX_TERMINALS));
    }
    let single = part.pins.len() == 1;
    let mut terminals = Vec::new();
    let mut pins_json = Vec::new();
    let mut pins = Vec::new();
    let mut units = Vec::new();
    let mut numbers = BTreeSet::new();
    let mut exact = false;
    let mut shared = false;
    let mut positions = BTreeSet::new();
    let mut bounds: Option<Bounds> = None;
    let authored: BTreeSet<&str> = part.pins.iter().map(|pin| pin.number.as_str()).collect();
    let mut spare = (1..).map(|n: u32| n.to_string()).filter(|n| !authored.contains(n.as_str()));
    for pin in &part.pins {
        let number = if pin.number.is_empty() {
            if !single {
                report.note("pins without a number numbered in file order");
            }
            spare.next().unwrap_or_default()
        } else {
            pin.number.clone()
        };
        if !valid_number(&number) {
            return Err(format!("pin number `{}` isn't 1 to 8 letters, digits, +, - or _", number.chars().take(16).collect::<String>()));
        }
        if !numbers.insert(number.clone()) {
            return Err(format!("pin number {number} appears twice"));
        }
        let at = native_point(pin.x, pin.y);
        if !within(&[at]) {
            return Err(format!("pin {number} is more than {} mm from the symbol's origin", reach / 1_000_000));
        }
        include_point(&mut bounds, at);
        exact |= !legacy_pin_offset(at.0, at.1);
        shared |= !positions.insert(at);
        let mut saved = json!({"terminal": number, "at_nm": [at.0, at.1]});
        if let Some(appearance) = appearance(pin, at, report) {
            if let Some(tip) = lead_tip(&appearance, at) {
                include_point(&mut bounds, tip);
            }
            saved["appearance"] = appearance;
        }
        pins_json.push(saved);
        let mut terminal = json!({"id": number, "electrical_type": electrical_type(&pin.pin_type, power, report)});
        if let Some(name) = clip(&pin.name, 32) {
            terminal["name"] = json!(name);
        }
        terminals.push(terminal);
        pins.push((number, at));
        units.push((pin.x, pin.y));
    }
    let mut drawing = Vec::new();
    for graphic in &part.graphics {
        if drawing.len() >= MAX_DRAWING {
            report.note("symbol drawing beyond 256 strokes per unit left out");
            break;
        }
        if let Some(entry) = graphic_entry(graphic, &within, report) {
            if let Some((min, max)) = graphic_bounds(&entry) {
                include_point(&mut bounds, min);
                include_point(&mut bounds, max);
            }
            drawing.push(entry);
        }
    }
    let title = clip(&document.title, 64).unwrap_or_else(|| id.clone());
    let mut doc = json!({
        "format": match (shared, exact) {
            (true, _) => crate::library::SYMBOL_FORMAT_V7,
            (_, true) => crate::library::SYMBOL_FORMAT_V6,
            _ => crate::library::SYMBOL_FORMAT_V4,
        },
        "id": id,
        "revision": 1,
        "name": title,
        "reference_prefix": reference_prefix(designator),
        "default_value": title,
        "terminals": terminals,
        "units": [{"id": "a", "drawing": drawing, "pins": pins_json}],
    });
    if power {
        let Some((terminal, _)) = pins.first() else { return Err("a power symbol needs a pin".into()) };
        doc["behavior"] = json!({"type": "power", "terminal": terminal});
    }
    Ok(Converted { id, text: doc.to_string(), pins, units, power, bounds })
}

/// Grow optional axis-aligned `bounds` to include `point`.
fn include_point(bounds: &mut Option<Bounds>, point: (i64, i64)) {
    *bounds = Some(match *bounds {
        Some((min, max)) => ((min.0.min(point.0), min.1.min(point.1)), (max.0.max(point.0), max.1.max(point.1))),
        None => (point, point),
    });
}

/// The axis-aligned native nanometre bounds of one converted symbol drawing entry.
fn graphic_bounds(entry: &Value) -> Option<Bounds> {
    let geometry = entry.get("graphic")?.get("geometry")?;
    let point = |value: &Value| Some((value.get("x_nm")?.as_i64()?, value.get("y_nm")?.as_i64()?));
    let around = |center: (i64, i64), radius: i64| {
        ((center.0.saturating_sub(radius), center.1.saturating_sub(radius)), (center.0.saturating_add(radius), center.1.saturating_add(radius)))
    };
    let pair = |a: (i64, i64), b: (i64, i64)| ((a.0.min(b.0), a.1.min(b.1)), (a.0.max(b.0), a.1.max(b.1)));
    match geometry.get("type")?.as_str()? {
        "rectangle" => Some(pair(point(geometry.get("min")?)?, point(geometry.get("max")?)?)),
        "circle" | "arc" => Some(around(point(geometry.get("center")?)?, geometry.get("radius_nm")?.as_i64()?)),
        "line" => Some(pair(point(geometry.get("from")?)?, point(geometry.get("to")?)?)),
        "polyline" => {
            let mut bounds = None;
            for at in geometry.get("points")?.as_array()? {
                include_point(&mut bounds, point(at)?);
            }
            bounds
        }
        "text" => {
            let at = point(geometry.get("at")?)?;
            // Native symbol text starts at its anchor and is horizontal; allow one height per
            // character as a conservative width so the fitted paper holds it.
            let height = geometry.get("height_nm")?.as_i64()?;
            let width = (geometry.get("text")?.as_str()?.chars().count() as i64).saturating_mul(height);
            Some(((at.0, at.1), (at.0.saturating_add(width), at.1.saturating_add(height))))
        }
        _ => None,
    }
}

/// How a pin's lead is drawn, from the connection point toward the body.
fn appearance(pin: &SymbolPin, at: (i64, i64), report: &mut Report) -> Option<Value> {
    let length = nm(pin.length);
    if length == 0 {
        return None;
    }
    let Some(orientation) = orientation(pin.rotation) else {
        report.note("pin leads at other than a quarter turn drawn without their lead");
        return None;
    };
    if !(100_000..=100_000_000).contains(&length) || at.0.abs() > crate::library::MAX_DRAWING_NM || at.1.abs() > crate::library::MAX_DRAWING_NM {
        report.note("pin leads shorter than 0.1 mm or reaching beyond 100 mm drawn without their lead");
        return None;
    }
    Some(json!({
        "orientation": orientation,
        "length_nm": length,
        "style": "line",
        "show_name": !pin.name.is_empty(),
        "show_number": !pin.number.is_empty(),
        "name_height_nm": 1_000_000,
        "number_height_nm": 1_000_000,
        "name_offset_nm": 508_000,
    }))
}

/// The body-facing end of a retained native pin lead, or `None` when its appearance is missing
/// an orientation or length.
fn lead_tip(appearance: &Value, at: (i64, i64)) -> Option<(i64, i64)> {
    let length = appearance.get("length_nm")?.as_i64()?;
    match appearance.get("orientation")?.as_str()? {
        "right" => Some((at.0.saturating_add(length), at.1)),
        "left" => Some((at.0.saturating_sub(length), at.1)),
        "up" => Some((at.0, at.1.saturating_sub(length))),
        "down" => Some((at.0, at.1.saturating_add(length))),
        _ => None,
    }
}

/// Whether every point lies within a symbol's reach.
type Within<'a> = &'a dyn Fn(&[(i64, i64)]) -> bool;

/// A symbol drawing primitive as a native entry, or `None` with a note when it can't be held.
fn graphic_entry(graphic: &SymbolGraphic, within: Within<'_>, report: &mut Report) -> Option<Value> {
    let entry =
        |geometry: Value, fill: &str| Some(json!({"type": "graphic", "graphic": {"geometry": geometry, "stroke_nm": STROKE_NM, "fill": fill}}));
    let point = |(x, y): (i64, i64)| json!({"x_nm": x, "y_nm": y});
    let fill = |filled: bool| if filled { "background" } else { "none" };
    match graphic {
        SymbolGraphic::Rect { x1, y1, x2, y2, filled } => {
            let (a, b) = (native_point(*x1, *y1), native_point(*x2, *y2));
            if !within(&[a, b]) || a.0 == b.0 || a.1 == b.1 {
                report.note("symbol drawings that are empty or beyond 100 mm left out");
                return None;
            }
            entry(json!({"type": "rectangle", "min": point((a.0.min(b.0), a.1.min(b.1))), "max": point((a.0.max(b.0), a.1.max(b.1)))}), fill(*filled))
        }
        SymbolGraphic::Circle { x, y, radius, filled } => {
            let (c, r) = (native_point(*x, *y), nm(*radius));
            let extrema = (|| Some([(c.0.checked_sub(r)?, c.1.checked_sub(r)?), (c.0.checked_add(r)?, c.1.checked_add(r)?)]))();
            if r <= 0 || !extrema.is_some_and(|extrema| within(&extrema)) {
                report.note("symbol drawings that are empty or beyond 100 mm left out");
                return None;
            }
            entry(json!({"type": "circle", "center": point(c), "radius_nm": r}), fill(*filled))
        }
        SymbolGraphic::Poly { points, closed, filled } => {
            let mut points: Vec<(i64, i64)> = points.iter().map(|(x, y)| native_point(*x, *y)).collect();
            points.dedup();
            let mut closed = *closed;
            if points.len() > 1 && points.first() == points.last() {
                points.pop();
                closed = true;
            }
            if points.len() < 2 || points.len() > MAX_POINTS || !within(&points) {
                report.note("symbol drawings that are empty, beyond 100 mm or with more than 64 points left out");
                return None;
            }
            closed &= points.len() >= 3;
            let fill = if closed && *filled && convex(&points) {
                "background"
            } else {
                if closed && *filled {
                    report.note("fills of symbol outlines that aren't convex left out");
                }
                "none"
            };
            entry(json!({"type": "polyline", "points": points.iter().copied().map(point).collect::<Vec<_>>(), "closed": closed}), fill)
        }
        SymbolGraphic::Arc { start, through, end } => {
            let (a, m, b) = (native_point(start.0, start.1), native_point(through.0, through.1), native_point(end.0, end.1));
            match arc(a, m, b, crate::library::MAX_DRAWING_NM) {
                Some((center, radius, start_degrees, sweep_degrees))
                    if within(&[
                        (center.0.saturating_sub(radius), center.1.saturating_sub(radius)),
                        (center.0.saturating_add(radius), center.1.saturating_add(radius)),
                    ]) =>
                {
                    entry(
                        json!({"type": "arc", "center": point(center), "radius_nm": radius, "start_degrees": start_degrees, "sweep_degrees": sweep_degrees}),
                        "none",
                    )
                }
                _ if within(&[a, b]) && a != b => {
                    report.note("symbol arcs too flat to draw as arcs drawn as lines");
                    entry(json!({"type": "line", "from": point(a), "to": point(b)}), "none")
                }
                _ => {
                    report.note("symbol drawings that are empty or beyond 100 mm left out");
                    None
                }
            }
        }
        SymbolGraphic::Text { x, y, value, .. } => {
            let at = native_point(*x, *y);
            let printable = !value.is_empty() && value.chars().count() <= 128 && !value.chars().any(char::is_control);
            if !printable || !within(&[at]) {
                report.note("symbol texts that are multi-line, longer than 128 characters or beyond 100 mm left out");
                return None;
            }
            entry(json!({"type": "text", "at": point(at), "text": value, "height_nm": 1_270_000, "rotation": 0, "align": "start"}), "none")
        }
    }
}

/// Whether a closed outline turns the same way at every corner, so the native renderer can fill it.
fn convex(points: &[(i64, i64)]) -> bool {
    let n = points.len();
    let mut sign = 0i128;
    for i in 0..n {
        let (a, b, c) = (points[i], points[(i + 1) % n], points[(i + 2) % n]);
        let cross = i128::from(b.0 - a.0) * i128::from(c.1 - b.1) - i128::from(b.1 - a.1) * i128::from(c.0 - b.0);
        if cross != 0 {
            if sign != 0 && cross.signum() != sign {
                return false;
            }
            sign = cross.signum();
        }
    }
    sign != 0
}

/// A wire polyline end or pin position, in native nanometres.
///
/// # Errors
/// Fails when the position or its shifted result can't be held in nanometres.
fn point_of(x: f64, y: f64, shift: (i64, i64)) -> Result<Point, CommandError> {
    let (x, y) = (checked_nm(x).ok_or_else(out_of_range)?, checked_nm(y).ok_or_else(out_of_range)?);
    Ok(Point { x_nm: x.checked_add(shift.0).ok_or_else(out_of_range)?, y_nm: y.checked_add(shift.1).ok_or_else(out_of_range)? })
}

/// A turned and mirrored pin offset in EasyEDA units, as EasyEDA places it: mirrored left to
/// right first, then turned counter-clockwise on screen by `rotation` degrees.
fn pose(at: (f64, f64), rotation: i64, mirror: bool) -> (f64, f64) {
    let (x, y) = if mirror { (-at.0, at.1) } else { at };
    match rotation {
        90 => (y, -x),
        180 => (-x, -y),
        270 => (-y, x),
        _ => (x, y),
    }
}

/// One page component placed on a sheet.
struct Placed {
    symbol: u64,
    power: bool,
    /// Placed terminal positions in the native sheet frame.
    pins: Vec<(String, Point)>,
}

/// The scratch session and the sheet being built.
struct Builder {
    session: Session,
    sheet: SheetTarget,
    library: String,
    high: u64,
    digests: BTreeMap<String, Value>,
    /// Counts the import's steps for whoever shows its progress.
    progress: super::Progress,
}

/// Wrap a command error with what the import was doing.
fn step(what: &str) -> impl Fn(CommandError) -> CommandError + '_ {
    move |error| CommandError::InvalidParams(format!("{what}: {error}"))
}

/// The item a command just added, given the highest ordinal before it ran.
fn newest<T>(items: &[T], ordinal: impl Fn(&T) -> u64, before: u64) -> Option<&T> {
    items.iter().filter(|item| ordinal(item) > before).max_by_key(|item| ordinal(item))
}

impl Builder {
    /// Run one project command at the current revision, scoped to the sheet being built.
    fn apply(&mut self, id: &str, mut params: Value, what: &str) -> Result<(), CommandError> {
        params["expected_revision"] = json!(self.session.revision());
        if crate::sheets::scoped_command(id) {
            params["sheet"] = json!(self.sheet.id());
        }
        self.high = self.session.project().map_or(0, Project::highest_id);
        self.session.apply(id, &params).map(|_| ()).map_err(step(what))
    }

    /// The project projected onto the sheet being built.
    fn project(&self) -> Result<Arc<Project>, CommandError> {
        let project = self.session.snapshot().ok_or_else(|| CommandError::InvalidParams("the imported project is missing".into()))?;
        project.for_sheet(self.sheet).map(Arc::new).ok_or_else(|| CommandError::InvalidParams("the imported sheet is missing".into()))
    }
}

/// Import the schematic pages of an EasyEDA project as a new native project.
pub(super) fn import(name: &str, source: &EasyedaProject, progress: &super::Progress) -> Result<Imported, CommandError> {
    let mut report = Report::default();
    let mut refusals = Refusals::default();
    let mut symbols = BTreeMap::<String, SymbolDocument>::new();
    // A UUID in two SYMBOL documents can't say which one a component uses: neither is kept, so
    // its components are left out and the unique-part lookup can't pick it.
    let mut ambiguous_symbols = BTreeSet::<String>::new();
    // Every symbol document's part ids, duplicates included: the part-id fallback must stay
    // ambiguous when another document shared the part, even after an ambiguous UUID is dropped.
    let mut source_parts = Vec::<(String, Vec<String>)>::new();
    let mut devices = BTreeMap::<String, DeviceDocument>::new();
    let mut pages = Vec::<PageDocument>::new();
    for document in &source.documents {
        match document.doc_type.as_str() {
            "SYMBOL" => match sch::symbol_document(document) {
                Ok(symbol) => {
                    let uuid = symbol.uuid.clone();
                    source_parts.push((uuid.clone(), symbol.parts.iter().map(|part| part.id.clone()).collect()));
                    if ambiguous_symbols.contains(&uuid) || symbols.insert(uuid.clone(), symbol).is_some() {
                        refusals.skip(format!("symbol {uuid} appears in two SYMBOL documents; which one a component uses is unknown"));
                        ambiguous_symbols.insert(uuid);
                    }
                }
                Err(error) => refusals.skip(format!("symbol {}: {error}", document.uuid)),
            },
            "DEVICE" => {
                if let Ok(device) = pcb_reader::device_document(document) {
                    devices.insert(device.uuid.clone(), device);
                }
            }
            "SCH_PAGE" => match sch::page_document(document) {
                Ok(page) => pages.push(page),
                Err(error) => refusals.skip(format!("schematic page {}: {error}", document.uuid)),
            },
            "PCB" | "FOOTPRINT" => {}
            "SCH" | "BLOB" | "PANEL" | "PANEL_LIB" | "CBB" => {}
            other => report.note(&format!("EasyEDA documents of type {other:?} left out")),
        }
    }
    symbols.retain(|uuid, _| !ambiguous_symbols.contains(uuid));
    refusals.check(super::SCHEMATIC_REFUSED, &mut report)?;
    if pages.is_empty() {
        return Err(CommandError::InvalidParams("The EasyEDA Pro project contains no schematic page.".into()));
    }
    if pages.iter().map(|page| page.components.len()).sum::<usize>() > MAX_COMPONENTS {
        return Err(CommandError::CapExceeded(format!("This EasyEDA schematic has more than {MAX_COMPONENTS} components.")));
    }
    if source.documents.iter().any(|document| document.doc_type == "PCB") {
        report.note("EasyEDA PCB document left out of the schematic import");
    }

    let mut by_part = BTreeMap::<String, Vec<String>>::new();
    for (uuid, parts) in &source_parts {
        for part in parts {
            by_part.entry(part.clone()).or_default().push(uuid.clone());
        }
    }
    // Convert each distinct symbol part that a placed component uses.
    let mut converted = BTreeMap::<VariantKey, Converted>::new();
    // Symbol documents whose own omissions are already reported.
    let mut reported = BTreeSet::<String>::new();
    // The same for symbol parts: variants of one part convert it more than once.
    let mut reported_parts = BTreeSet::<(String, String)>::new();
    for page in &pages {
        for component in &page.components {
            let Some(symbol_uuid) = symbol_uuid(component, &by_part) else {
                refusals.skip(format!(
                    "component {} on page {:?} names no symbol, and no single symbol has part {}",
                    component.id, page.title, component.part_id
                ));
                continue;
            };
            let key = variant_key(&symbol_uuid, component, part_of(&symbols, &symbol_uuid, component));
            if converted.contains_key(&key) {
                continue;
            }
            let Some(document) = symbols.get(&symbol_uuid) else {
                refusals.skip(format!("component {} on page {:?}: symbol {symbol_uuid} is missing", component.id, page.title));
                continue;
            };
            if reported.insert(symbol_uuid.clone()) {
                for (kind, count) in &document.unsupported {
                    report.add(&format!("EasyEDA symbol primitives of type {kind:?} left out"), *count);
                }
            }
            let Some(part) = document.parts.iter().find(|part| part.id == component.part_id) else {
                refusals.skip(format!(
                    "component {} on page {:?}: part {} is missing from symbol {:?}",
                    component.id, page.title, component.part_id, document.title
                ));
                continue;
            };
            if part.pins.is_empty() {
                continue;
            }
            let designator = designator_of(component, &devices);
            let power = names_net(component, Some(part)) && part.pins.len() == 1;
            let id = symbol_id(&document.title, &digest_hex(&[&symbol_uuid, &component.part_id, if power { "p" } else { "s" }])[..8]);
            if reported_parts.insert((symbol_uuid.clone(), component.part_id.clone())) {
                for (kind, count) in &part.unsupported {
                    report.add(&format!("EasyEDA symbol primitives of type {kind:?} left out"), *count);
                }
            }
            match convert_part(document, part, &designator, power, id, &mut report) {
                Ok(symbol) => {
                    converted.insert(key, symbol);
                }
                Err(why) => refusals.skip(format!("symbol `{}`: {why}", document.title)),
            }
        }
    }
    refusals.check(super::SCHEMATIC_REFUSED, &mut report)?;
    // Loader-rejected symbols are dropped here, before the layout and wire-name passes read
    // `converted`, so neither counts a power port that will never be placed.
    let mut builder = start(name, &mut converted, &mut report)?;

    for page in &pages {
        check_wire_pieces(page)?;
    }
    // A page where rounding to native units would join or separate a contact is left out whole,
    // before anything is placed, so no changed connection reaches the imported circuit.
    for page in &mut pages {
        let reasons = unsafe_contacts(page, &converted, &by_part, &symbols);
        if !reasons.is_empty() {
            for reason in reasons {
                refusals.skip(format!("page {:?}: {reason}; the page is left out", page.title));
            }
            page.components.clear();
            page.wires.clear();
            page.texts.clear();
        }
    }
    // A wire's name with no port to carry it becomes a net label on that wire, so the net keeps
    // its name.
    let port_sets: Vec<BTreeSet<(String, Point)>> = pages.iter().map(|page| page_ports(page, &converted, &by_part, &symbols)).collect();
    let shared = shared_names(&pages, &port_sets);
    // The file's mark doesn't say which pin it is for, so it is counted rather than guessed.
    let marked = |component: &&PageComponent| component.attrs.get("NO_CONNECT").is_some_and(|mark| mark.trim().eq_ignore_ascii_case("yes"));
    let marks = pages.iter().flat_map(|page| &page.components).filter(marked).count();
    report.add("EasyEDA no-connect marks left out; add them to the unconnected pins", marks);
    let layouts = pages.iter().map(|page| page_layout(page, &converted, &by_part, &symbols)).collect::<Result<Vec<_>, _>>()?;
    for (page, layout) in pages.iter().zip(&layouts) {
        if !layout.holds {
            refusals.add(format!("page {:?}: its content is larger than the largest paper (A0) a sheet can take", page.title));
        }
    }
    refusals.check(super::SCHEMATIC_REFUSED, &mut report)?;

    // One step per component placed and per wire piece, an upper bound on the routes drawn.
    progress.set_total(pages.iter().map(|page| page.components.len() + page.wires.iter().map(|wire| wire.pieces.len()).sum::<usize>()).sum());
    builder.progress = progress.clone();
    let mut references = BTreeSet::new();
    let mut targets = Vec::new();
    for (index, title) in sheet_titles(&pages, &mut report).iter().enumerate() {
        builder.open_sheet(index, title)?;
        targets.push(builder.sheet);
    }
    for (target, layout) in targets.iter().zip(&layouts) {
        if let Some(page) = layout.page {
            builder.sheet = *target;
            let params = json!({"sheet": target.id(), "paper": page.paper().as_str(), "orientation": page.orientation().as_str(), "at": page.at()});
            builder.apply(SET_PAGE, params, "setting the paper")?;
        }
    }
    let shifts: Vec<(i64, i64)> = layouts.iter().map(|layout| layout.shift).collect();
    let owners = reference_owners(&pages, &converted, &by_part, &symbols, &devices);
    // Annotated components go first on every sheet, each given its designator at once, so an
    // automatic reference given to a later one can never hold a designator another still wants.
    let mut placed: Vec<Vec<Placed>> = pages.iter().map(|_| Vec::new()).collect();
    for annotated_pass in [true, false] {
        for (index, page) in pages.iter().enumerate() {
            builder.sheet = targets[index];
            let context = Context {
                converted: &converted,
                by_part: &by_part,
                devices: &devices,
                symbols: &symbols,
                shift: shifts[index],
                page: index,
                owners: &owners,
            };
            let more = place_components(&mut builder, page, &context, annotated_pass, &mut references, &mut refusals, &mut report)?;
            placed[index].extend(more);
        }
    }
    for (index, page) in pages.iter().enumerate() {
        builder.sheet = targets[index];
        wire_page(&mut builder, page, &placed[index], shifts[index], (&port_sets[index], &shared), &mut refusals, &mut report)?;
    }
    refusals.check(super::SCHEMATIC_REFUSED, &mut report)?;
    let project = builder.session.snapshot().ok_or_else(|| CommandError::NotFound("imported project is missing".into()))?;
    Ok(Imported { project, report })
}

/// The components with a pin at one point, each with its net name when it is a power port.
type Owners = BTreeMap<usize, Option<String>>;

/// Whether pins of `owners` meeting or parting can change a net: there are several, and they are
/// not all power ports of one net name.
fn contact_matters(owners: &Owners) -> bool {
    let mut nets = owners.values();
    let first = nets.next();
    owners.len() > 1 && (first.is_some_and(Option::is_none) || nets.any(|net| Some(net) != first))
}

/// The contacts on `page` that rounding to native units would change, as report reasons.
///
/// Pins of placeable components are positioned as `place_components` places them (rounded
/// origin plus rounded local offset) and as the source puts them (rounded absolute position,
/// as wire ends are). A difference in which wire ends a pin touches, or in which pins of
/// different components meet, is a reason; a page with none can be imported exactly. Power ports
/// of one net name may meet or part freely, since the name joins them wherever they are.
fn unsafe_contacts(
    page: &PageDocument,
    converted: &BTreeMap<VariantKey, Converted>,
    by_part: &BTreeMap<String, Vec<String>>,
    symbols: &BTreeMap<String, SymbolDocument>,
) -> Vec<String> {
    let mut ends: BTreeSet<Point> = BTreeSet::new();
    for wire in &page.wires {
        for (a, b) in &wire.pieces {
            if let (Ok(a), Ok(b)) = (point_of(a.0, a.1, (0, 0)), point_of(b.0, b.1, (0, 0)))
                && (a.x_nm == b.x_nm || a.y_nm == b.y_nm)
            {
                ends.extend([a, b]);
            }
        }
    }
    let at = |p: &Point| format!("({:.2}, {:.2}) mm", p.x_nm as f64 / 1e6, p.y_nm as f64 / 1e6);
    let mut reasons = Vec::new();
    let mut native_sources: BTreeMap<Point, (BTreeSet<Point>, Owners)> = BTreeMap::new();
    let mut source_natives: BTreeMap<Point, (BTreeSet<Point>, Owners)> = BTreeMap::new();
    for (index, component) in page.components.iter().enumerate() {
        let Some(uuid) = symbol_uuid(component, by_part) else { continue };
        let part = part_of(symbols, &uuid, component);
        let Some(symbol) = converted.get(&variant_key(&uuid, component, part)) else { continue };
        let rotation = component.rotation.rem_euclid(360.0);
        if rotation.fract() != 0.0 || ![0.0, 90.0, 180.0, 270.0].contains(&rotation) || (component.mirror && (rotation as i64) % 180 != 0) {
            continue;
        }
        let net = net_name(component, part).filter(|_| symbol.power);
        if symbol.power && !net.as_deref().is_some_and(|net| crate::schematic::check_value(net).is_ok()) {
            continue;
        }
        let turns = rotation as i64;
        let Ok(origin) = point_of(component.x, component.y, (0, 0)) else { continue };
        for ((_, local), unit) in symbol.pins.iter().zip(&symbol.units) {
            let (dx, dy) = pose(*unit, turns, component.mirror);
            let Ok(source) = point_of(component.x + dx, component.y + dy, (0, 0)) else { continue };
            let (local_x, local_y) = crate::schematic::place(local.0, local.1, (turns / 90) as u8, component.mirror);
            let (Some(x_nm), Some(y_nm)) = (origin.x_nm.checked_add(local_x), origin.y_nm.checked_add(local_y)) else { continue };
            let native = Point { x_nm, y_nm };
            if ends.contains(&source) != ends.contains(&native) || (ends.contains(&source) && source != native) {
                reasons.push(format!("rounding would change which wire ends a pin at {} touches", at(&source)));
            }
            let entry = native_sources.entry(native).or_default();
            entry.0.insert(source);
            entry.1.insert(index, net.clone());
            let entry = source_natives.entry(source).or_default();
            entry.0.insert(native);
            entry.1.insert(index, net.clone());
        }
    }
    for (point, (sources, components)) in &native_sources {
        if sources.len() > 1 && contact_matters(components) {
            reasons.push(format!("rounding would join pins of different parts at {}", at(point)));
        }
    }
    for (point, (natives, components)) in &source_natives {
        if natives.len() > 1 && contact_matters(components) {
            reasons.push(format!("rounding would separate pins of different parts that meet at {}", at(point)));
        }
    }
    // A badly rounded page can repeat one reason per pin; a few say enough.
    reasons.truncate(8);
    reasons
}

/// The power and net ports on a page as `(net name, pin position)`, positions before any shift.
///
/// A component whose rotation or position can't be held is left out; the placement step
/// refuses it with its own reason.
fn page_ports(
    page: &PageDocument,
    converted: &BTreeMap<VariantKey, Converted>,
    by_part: &BTreeMap<String, Vec<String>>,
    symbols: &BTreeMap<String, SymbolDocument>,
) -> BTreeSet<(String, Point)> {
    let mut ports = BTreeSet::new();
    for component in &page.components {
        let Some(uuid) = symbol_uuid(component, by_part) else { continue };
        let part = part_of(symbols, &uuid, component);
        let Some(symbol) = converted.get(&variant_key(&uuid, component, part)).filter(|symbol| symbol.power) else { continue };
        let Some(name) = net_name(component, part) else { continue };
        // Only a port placement will keep carries a name: the same checks as `place_components`.
        let rotation = component.rotation.rem_euclid(360.0);
        if rotation.fract() != 0.0
            || ![0.0, 90.0, 180.0, 270.0].contains(&rotation)
            || (component.mirror && (rotation as i64) % 180 != 0)
            || crate::schematic::check_value(&name).is_err()
        {
            continue;
        }
        for local in &symbol.units {
            let (dx, dy) = pose(*local, rotation as i64, component.mirror);
            if let Ok(at) = point_of(component.x + dx, component.y + dy, (0, 0)) {
                ports.insert((name.trim().to_owned(), at));
            }
        }
    }
    ports
}

/// The wire names that must join beyond one page's own wires. An EasyEDA net name is one net across
/// the whole project, so a name on wires of several pages, or also on a power or net port, needs a
/// global label; any other name stays local to its sheet.
fn shared_names(pages: &[PageDocument], ports: &[BTreeSet<(String, Point)>]) -> BTreeSet<String> {
    let mut shared: BTreeSet<String> = ports.iter().flatten().map(|(name, _)| name.clone()).collect();
    let mut first_page = BTreeMap::<&str, usize>::new();
    for (index, page) in pages.iter().enumerate() {
        for net in page.wires.iter().filter_map(|wire| wire.net.as_deref()).map(str::trim).filter(|net| !net.is_empty()) {
            if *first_page.entry(net).or_insert(index) != index {
                shared.insert(net.to_owned());
            }
        }
    }
    shared
}

/// The root of `x` in a disjoint-set forest, halving the path as it goes.
fn find_root(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

/// A wire name no port carries: the wire, the name and a point on each run that lacks a port.
///
/// The points are source positions before any shift. A wire with no connected run (a name
/// EasyEDA wrote as a zero-length stub) has its stub point, or none when it has no usable one.
type LostName = (String, String, Vec<Point>);

/// The named wire groups whose name no port connected to them would carry.
///
/// A name survives only through a power or net port on the same electrical net as the wire, so
/// a matching port elsewhere on the page doesn't count. Pieces connect where they share an end
/// or one's end lies on another; a wire group made of several unconnected runs needs a port on
/// every run, and a named wire with no pieces has no run to carry its name. Automatic names
/// (starting with `$`) are never refused. A page with an unusable coordinate reports nothing
/// here: that is refused with its own reason.
///
/// Only the wire that import draws counts: diagonal pieces and the pieces in `removed`
/// (source-space segments left out because a pin sits on their middle) are ignored, so a run
/// they used to join is labeled on each side.
fn lost_wire_names(page: &PageDocument, ports: &BTreeSet<(String, Point)>, removed: &BTreeSet<(Point, Point)>) -> Vec<LostName> {
    // The drawn form of a source piece, or none when import leaves it out.
    let drawn = |a: &(f64, f64), b: &(f64, f64)| -> Option<Result<(Point, Point), ()>> {
        let (Ok(a), Ok(b)) = (point_of(a.0, a.1, (0, 0)), point_of(b.0, b.1, (0, 0))) else { return Some(Err(())) };
        let piece = (a, b);
        // A removed segment is one source piece, ordered from its lesser end; a piece that only
        // lies inside it is still drawn.
        let ordered = if a < b { (a, b) } else { (b, a) };
        (!(a.x_nm != b.x_nm && a.y_nm != b.y_nm) && !removed.contains(&ordered)).then_some(Ok(piece))
    };
    let mut polylines: Vec<Vec<Point>> = Vec::new();
    for wire in &page.wires {
        for (a, b) in &wire.pieces {
            match drawn(a, b) {
                Some(Ok((a, b))) => polylines.push(vec![a, b]),
                Some(Err(())) => return Vec::new(),
                None => {}
            }
        }
    }
    let Ok(segments) = wiring::segments(&polylines) else { return Vec::new() };
    let pieces = wiring::split(&segments, &BTreeSet::new());
    let mut index: BTreeMap<Point, usize> = BTreeMap::new();
    for point in pieces.iter().flat_map(|(a, b)| [*a, *b]) {
        let next = index.len();
        index.entry(point).or_insert(next);
    }
    let mut parent: Vec<usize> = (0..index.len()).collect();
    for (a, b) in &pieces {
        let (ra, rb) = (find_root(&mut parent, index[a]), find_root(&mut parent, index[b]));
        parent[ra] = rb;
    }
    // A run overlapped by another is merged before splitting, so one of its own ends can lie
    // inside a piece rather than at an end of one.
    let node_of = |point: Point| {
        index.get(&point).copied().or_else(|| {
            let between = |v: i64, p: i64, q: i64| v >= p.min(q) && v <= p.max(q);
            pieces
                .iter()
                .find(|(a, b)| {
                    (a.x_nm == b.x_nm && a.x_nm == point.x_nm && between(point.y_nm, a.y_nm, b.y_nm))
                        || (a.y_nm == b.y_nm && a.y_nm == point.y_nm && between(point.x_nm, a.x_nm, b.x_nm))
                })
                .map(|(a, _)| index[a])
        })
    };
    let carried: BTreeSet<(&str, usize)> =
        ports.iter().filter_map(|(name, at)| Some((name.as_str(), find_root(&mut parent, *index.get(at)?)))).collect();
    let mut lost = Vec::new();
    for wire in &page.wires {
        let Some(net) = wire.net.as_deref().map(str::trim).filter(|net| !net.is_empty() && !net.starts_with('$')) else { continue };
        // One anchor per connected run of the wire, in first-seen order.
        let mut runs: BTreeMap<usize, Point> = BTreeMap::new();
        for (a, b) in &wire.pieces {
            if !matches!(drawn(a, b), Some(Ok(_))) {
                continue;
            }
            let found = [(a.0, a.1), (b.0, b.1)]
                .into_iter()
                .filter_map(|(x, y)| point_of(x, y, (0, 0)).ok())
                .find_map(|point| node_of(point).map(|node| (node, point)));
            let Some((node, point)) = found else { continue };
            runs.entry(find_root(&mut parent, node)).or_insert(point);
        }
        let mut uncovered: Vec<Point> = runs.iter().filter(|(root, _)| !carried.contains(&(net, **root))).map(|(_, point)| *point).collect();
        // Resolve a stub's point here, so placing its label needn't search the page again.
        if runs.is_empty() {
            uncovered.extend(wire.pieces.iter().filter(|(a, b)| a == b).find_map(|(a, _)| point_of(a.0, a.1, (0, 0)).ok()));
        }
        if runs.is_empty() || !uncovered.is_empty() {
            lost.push((wire.id.clone(), net.to_owned(), uncovered));
        }
    }
    lost
}

/// The sheet titles for the pages, in page order.
///
/// Each title is normalized by `clean_label` to its trimmed, control-free, 200-character form,
/// or `Page N` when nothing remains; that final name is reserved before collisions are checked.
/// Sheet names must differ ignoring case, so a later page that repeats an earlier normalized
/// title gets a ` (2)`-style suffix that no other page's title and no earlier suffix already
/// uses; every title that is unique already is kept as written. Each rename is reported.
fn sheet_titles(pages: &[PageDocument], report: &mut Report) -> Vec<String> {
    let wanted: Vec<String> = pages.iter().enumerate().map(|(index, page)| clean_label(&page.title, &format!("Page {}", index + 1))).collect();
    let reserved: BTreeSet<String> = wanted.iter().map(|title| title.to_lowercase()).collect();
    let mut taken = BTreeSet::new();
    let mut titles = Vec::with_capacity(wanted.len());
    for title in wanted {
        let mut chosen = title.clone();
        let mut copy = 2usize;
        while taken.contains(&chosen.to_lowercase()) || (chosen != title && reserved.contains(&chosen.to_lowercase())) {
            let suffix = format!(" ({copy})");
            let stem: String = title.chars().take(200 - suffix.chars().count()).collect();
            chosen = format!("{}{suffix}", stem.trim_end());
            copy += 1;
        }
        if chosen != title {
            report.note(&format!("page title {title:?} used again; the sheet is named {chosen:?}"));
        }
        taken.insert(chosen.to_lowercase());
        titles.push(chosen);
    }
    titles
}

/// The native symbol ID for a converted part: the cleaned symbol title, cut so the whole ID
/// stays within the loader's 64 characters, then a hyphen and the part's digest.
fn symbol_id(title: &str, digest: &str) -> String {
    let room = MAX_SYMBOL_ID - digest.len() - 1;
    let stem: String = native_id(title).chars().take(room).collect();
    format!("{}-{digest}", stem.trim_end_matches('-'))
}

/// The symbol document a component uses: the one its `Symbol` attribute names, else the one
/// symbol document that has a part with the component's part id.
fn symbol_uuid(component: &PageComponent, by_part: &BTreeMap<String, Vec<String>>) -> Option<String> {
    if let Some(uuid) = component.attrs.get("Symbol").filter(|uuid| !uuid.is_empty()) {
        return Some(uuid.clone());
    }
    match by_part.get(&component.part_id).map(Vec::as_slice) {
        Some([only]) => Some(only.clone()),
        _ => None,
    }
}

/// What a converted symbol part is kept under: the symbol ID, the part ID and whether it is used
/// as a power symbol, so no source ID can collide with the role.
type VariantKey = (String, String, bool);

/// The key a converted symbol part is kept under: a component naming a net uses the part as a
/// power symbol, so the same part used without a net name converts separately.
fn variant_key(symbol_uuid: &str, component: &PageComponent, part: Option<&SymbolPart>) -> VariantKey {
    (symbol_uuid.to_owned(), component.part_id.clone(), names_net(component, part))
}

/// The part of a symbol document a component uses.
fn part_of<'a>(symbols: &'a BTreeMap<String, SymbolDocument>, uuid: &str, component: &PageComponent) -> Option<&'a SymbolPart> {
    symbols.get(uuid)?.parts.iter().find(|part| part.id == component.part_id)
}

/// The loader's reason for refusing `file` in this import's source, from `library.list_sources`,
/// which lists each source's problems as `file: reason` lines.
fn loader_problem(list: &Value, file: &str) -> Option<String> {
    let prefix = format!("{file}: ");
    list.as_array()?
        .iter()
        .filter(|entry| entry["source"] == SOURCE)
        .flat_map(|entry| entry["problems"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .find_map(|problem| problem.strip_prefix(&prefix).map(str::to_owned))
}

/// SHA-256 of the parts, in lowercase hexadecimal.
fn digest_hex(parts: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    format!("{:x}", hasher.finalize())
}

/// A component's designator: its own `Designator` attribute, else its device's.
fn designator_of(component: &PageComponent, devices: &BTreeMap<String, DeviceDocument>) -> String {
    component
        .attrs
        .get("Designator")
        .filter(|designator| !designator.is_empty())
        .or_else(|| component.attrs.get("Device").and_then(|device| devices.get(device)).and_then(|device| device.attributes.get("Designator")))
        .cloned()
        .unwrap_or_default()
}

/// A scratch session holding a new project and the converted symbols as one library source.
fn start(name: &str, converted: &mut BTreeMap<VariantKey, Converted>, report: &mut Report) -> Result<Builder, CommandError> {
    let mut session = Session::default();
    // The same name policy as the board import, so one name is kept or refused alike by both.
    let title = super::clip_name(name);
    session.apply("project.new", &json!({"name": title})).map_err(step("creating the project"))?;
    let mut documents: BTreeMap<String, String> =
        converted.values().map(|symbol| (format!("symbols/{}.json", symbol.id), symbol.text.clone())).collect();
    let mut digest_input: Vec<&str> = Vec::new();
    for (path, text) in &documents {
        digest_input.push(path);
        digest_input.push(text);
    }
    let library = format!("{LIBRARY_PREFIX}{}", &digest_hex(&digest_input)[..16]);
    documents.insert(
        "library.json".to_owned(),
        json!({"format": "pcbcraft-library/1", "id": library, "name": "Imported from EasyEDA", "license": "NOASSERTION"}).to_string(),
    );
    session.execute(LOAD, &json!({"source": SOURCE, "documents": documents})).map_err(step("loading the converted symbols"))?;
    let digests: BTreeMap<String, Value> = session
        .libraries()
        .search("", Some(Kind::Symbol))
        .into_iter()
        .filter(|(source, _)| *source == SOURCE)
        .filter_map(|(_, entry)| {
            let inspected = entry.inspect();
            Some((inspected["key"]["id"].as_str()?.to_owned(), inspected["digest"].clone()))
        })
        .collect();
    // A symbol the loader refuses is left out with the components that use it; the others stay.
    let diagnostics = session.execute(crate::library::sources::LIST, &json!({})).unwrap_or(Value::Null);
    let rejected: Vec<VariantKey> = converted.iter().filter(|(_, symbol)| !digests.contains_key(&symbol.id)).map(|(key, _)| key.clone()).collect();
    for key in rejected {
        if let Some(symbol) = converted.remove(&key) {
            let why =
                loader_problem(&diagnostics, &format!("symbols/{}.json", symbol.id)).unwrap_or_else(|| "it was refused by the symbol loader".into());
            report.note(&format!("left out: symbol {} and its components: {why}", symbol.id));
        }
    }
    let sheet = session.snapshot().ok_or_else(|| CommandError::InvalidParams("the imported project is missing".into()))?.sheet_target();
    Ok(Builder { session, sheet, library, high: 0, digests, progress: super::Progress::default() })
}

impl Builder {
    /// Make the sheet for page `index` current: the project's first sheet renamed, or a new one.
    fn open_sheet(&mut self, index: usize, title: &str) -> Result<(), CommandError> {
        if index == 0 {
            self.apply(crate::sheets::RENAME_SHEET, json!({"sheet": self.sheet.id(), "name": title}), "naming the first sheet")?;
            return Ok(());
        }
        self.apply(crate::sheets::CREATE_SHEET, json!({"name": title}), "creating a sheet")?;
        let snapshot = self.session.snapshot().ok_or_else(|| CommandError::InvalidParams("the imported project is missing".into()))?;
        let last = snapshot.sheets().last().map(|info| info.target).ok_or_else(|| CommandError::NotFound("the new sheet".into()))?;
        self.sheet = last;
        Ok(())
    }
}

/// What placing components needs besides the builder and the page.
struct Context<'a> {
    converted: &'a BTreeMap<VariantKey, Converted>,
    by_part: &'a BTreeMap<String, Vec<String>>,
    devices: &'a BTreeMap<String, DeviceDocument>,
    symbols: &'a BTreeMap<String, SymbolDocument>,
    shift: (i64, i64),
    /// The index of the page being placed.
    page: usize,
    /// The `(page, component)` positions that own their authored reference.
    owners: &'a BTreeSet<(usize, usize)>,
}

/// Where a page's content and paper go.
struct Layout {
    /// How far the content moves, so its top-left lands `MARGIN_NM` from the origin.
    shift: (i64, i64),
    /// The paper fitted around the shifted content, or `None` for a page with no content, which
    /// keeps the new sheet's paper.
    page: Option<Page>,
    /// Whether the paper holds the content and its padding.
    holds: bool,
}

/// How far a page moves, and the paper that holds it.
///
/// Positions are absolute sheet coordinates, and a new sheet's paper is centered on the origin,
/// so the retained content is moved to a fixed place and the paper is then fitted around it with
/// [`Page::around`], the smallest size that holds the content with room to spare. Retained
/// content is the wires and the placed components' pins and retained symbol drawings; page text
/// and pinless frames are left out by the placement pass and do not size the paper. `holds` is
/// false when even the largest paper doesn't.
///
/// # Errors
/// Fails when a coordinate or the shift can't be held in nanometres.
fn page_layout(
    page: &PageDocument,
    converted: &BTreeMap<VariantKey, Converted>,
    by_part: &BTreeMap<String, Vec<String>>,
    symbols: &BTreeMap<String, SymbolDocument>,
) -> Result<Layout, CommandError> {
    let mut bounds: Option<Bounds> = None;
    for component in &page.components {
        let Some(symbol_uuid) = symbol_uuid(component, by_part) else { continue };
        let Some(symbol) = converted.get(&variant_key(&symbol_uuid, component, part_of(symbols, &symbol_uuid, component))) else {
            continue;
        };
        // A component placement won't keep (odd turn, mirrored quarter turn) doesn't size the paper.
        let rotation = component.rotation.rem_euclid(360.0);
        if rotation.fract() != 0.0 || ![0.0, 90.0, 180.0, 270.0].contains(&rotation) || (component.mirror && (rotation as i64) % 180 != 0) {
            continue;
        }
        // Nor does a power port whose net name placement refuses.
        if symbol.power
            && !net_name(component, part_of(symbols, &symbol_uuid, component)).is_some_and(|net| crate::schematic::check_value(&net).is_ok())
        {
            continue;
        }
        let (x, y) = (checked_nm(component.x).ok_or_else(out_of_range)?, checked_nm(component.y).ok_or_else(out_of_range)?);
        include_point(&mut bounds, (x, y));
        let turns = (rotation as i64 / 90) as u8;
        if let Some(((min_x, min_y), (max_x, max_y))) = symbol.bounds {
            for local in [(min_x, min_y), (min_x, max_y), (max_x, min_y), (max_x, max_y)] {
                let (dx, dy) = crate::schematic::place(local.0, local.1, turns, component.mirror);
                include_point(&mut bounds, (x.checked_add(dx).ok_or_else(out_of_range)?, y.checked_add(dy).ok_or_else(out_of_range)?));
            }
        }
    }
    for wire in &page.wires {
        for (a, b) in &wire.pieces {
            let a = (checked_nm(a.0).ok_or_else(out_of_range)?, checked_nm(a.1).ok_or_else(out_of_range)?);
            let b = (checked_nm(b.0).ok_or_else(out_of_range)?, checked_nm(b.1).ok_or_else(out_of_range)?);
            // A diagonal piece is left out by `wire_page`, so it doesn't size the paper.
            if a.0 != b.0 && a.1 != b.1 {
                continue;
            }
            include_point(&mut bounds, a);
            include_point(&mut bounds, b);
        }
    }
    let Some((min, max)) = bounds else { return Ok(Layout { shift: (0, 0), page: None, holds: true }) };
    let shift = (MARGIN_NM.checked_sub(min.0).ok_or_else(out_of_range)?, MARGIN_NM.checked_sub(min.1).ok_or_else(out_of_range)?);
    let corner = |x: i64, y: i64, grow: i64| -> Result<crate::schematic::Point, CommandError> {
        let at = |v: i64, by: i64| v.checked_add(by).and_then(|v| v.checked_add(grow)).ok_or_else(out_of_range);
        Ok(crate::schematic::Point { x_nm: at(x, shift.0)?, y_nm: at(y, shift.1)? })
    };
    let covered = [corner(min.0, min.1, -PAD_NM)?, corner(max.0, max.1, PAD_NM)?];
    let fitted = Page::around(Some(covered));
    let [low, high] = fitted.corners();
    let holds = low.x_nm <= covered[0].x_nm && low.y_nm <= covered[0].y_nm && covered[1].x_nm <= high.x_nm && covered[1].y_nm <= high.y_nm;
    Ok(Layout { shift, page: Some(fitted), holds })
}

/// The net a power or net-port component names: its own `Global Net Name`, else its symbol's,
/// and only when both are empty its `Name`. Whether the component acts as a port at all is
/// [`names_net`]'s decision, so a `Name` alone never makes an ordinary part a port.
fn net_name(component: &PageComponent, part: Option<&SymbolPart>) -> Option<String> {
    let own = component.attrs.get("Global Net Name");
    let symbol = part.and_then(|part| part.attrs.get("Global Net Name"));
    [own, symbol, component.attrs.get("Name")].into_iter().flatten().find(|name| !name.trim().is_empty()).cloned()
}

/// Whether a component names a net, itself or through its symbol, and so acts as a power or
/// net-port symbol.
fn names_net(component: &PageComponent, part: Option<&SymbolPart>) -> bool {
    component.attrs.contains_key("Global Net Name") || part.is_some_and(|part| part.attrs.contains_key("Global Net Name"))
}

/// The valid authored reference a component asks for, if it carries one of its own.
fn authored_reference(component: &PageComponent, devices: &BTreeMap<String, DeviceDocument>) -> Option<String> {
    let designator = designator_of(component, devices);
    let designator = designator.trim();
    let usable = !designator.is_empty() && !designator.ends_with('?') && !component.attrs.contains_key("Global Net Name");
    (usable && crate::schematic::check_reference(designator).is_ok()).then(|| designator.to_owned())
}

/// The component that owns each valid authored reference, first in file order across all pages.
/// Only owners are placed in the annotated pass; duplicates are numbered automatically after
/// every owner holds its reference, so an automatic number can't take one an owner still wants.
fn reference_owners(
    pages: &[PageDocument],
    converted: &BTreeMap<VariantKey, Converted>,
    by_part: &BTreeMap<String, Vec<String>>,
    symbols: &BTreeMap<String, SymbolDocument>,
    devices: &BTreeMap<String, DeviceDocument>,
) -> BTreeSet<(usize, usize)> {
    let mut taken = BTreeSet::new();
    let mut owners = BTreeSet::new();
    for (page_index, page) in pages.iter().enumerate() {
        for (index, component) in page.components.iter().enumerate() {
            let Some(uuid) = symbol_uuid(component, by_part) else { continue };
            let Some(symbol) = converted.get(&variant_key(&uuid, component, part_of(symbols, &uuid, component))) else { continue };
            if symbol.power {
                continue;
            }
            if let Some(reference) = authored_reference(component, devices)
                && taken.insert(reference)
            {
                owners.insert((page_index, index));
            }
        }
    }
    owners
}

/// Place the page's annotated components (first pass) or all the others (second pass).
fn place_components(
    builder: &mut Builder,
    page: &PageDocument,
    context: &Context<'_>,
    annotated_pass: bool,
    references: &mut BTreeSet<String>,
    refusals: &mut Refusals,
    report: &mut Report,
) -> Result<Vec<Placed>, CommandError> {
    let Context { converted, by_part, devices, symbols, shift, page: page_index, owners } = *context;
    if !annotated_pass {
        for (kind, count) in &page.unsupported {
            report.add(&format!("EasyEDA page records of type {kind:?} left out"), *count);
        }
    }
    let mut placed: Vec<Placed> = Vec::new();
    let mut frames = 0usize;
    for (component_index, component) in page.components.iter().enumerate() {
        let Some(symbol_uuid) = symbol_uuid(component, by_part) else { continue };
        let Some(symbol) = converted.get(&variant_key(&symbol_uuid, component, part_of(symbols, &symbol_uuid, component))) else {
            if !annotated_pass {
                frames += 1;
            }
            continue;
        };
        if owners.contains(&(page_index, component_index)) != annotated_pass {
            continue;
        }
        let rotation = component.rotation.rem_euclid(360.0);
        if rotation.fract() != 0.0 || ![0.0, 90.0, 180.0, 270.0].contains(&rotation) {
            refusals.skip(format!("component {} is turned {} degrees; only quarter turns are imported", component.id, component.rotation));
            continue;
        }
        let turns = rotation as i64;
        if component.mirror && turns % 180 != 0 {
            refusals.skip(format!("component {} is mirrored and turned a quarter; the order of the two isn't known", component.id));
            continue;
        }
        let at = point_of(component.x, component.y, shift)?;
        let place_rotation = if component.mirror { (360 - turns) % 360 } else { turns };
        let digest = builder.digests.get(&symbol.id).cloned().unwrap_or(Value::Null);
        let mut params = json!({"library": builder.library, "definition": symbol.id, "definition_revision": 1, "definition_digest": digest,
            "unit": "a", "rotation": place_rotation, "x_nm": at.x_nm, "y_nm": at.y_nm, "auto_heal": false});
        if symbol.power {
            // The net name is the placed value, so it must pass the native value contract
            // unchanged; a clipped or replaced name could join two different nets.
            match net_name(component, part_of(symbols, &symbol_uuid, component)) {
                Some(net) if crate::schematic::check_value(&net).is_ok() => params["value"] = json!(net),
                _ => {
                    refusals.skip(format!(
                        "component {} on page {:?}: its net name is missing, or isn't 1 to {} characters on one line without surrounding spaces",
                        component.id,
                        page.title,
                        crate::schematic::MAX_VALUE
                    ));
                    continue;
                }
            }
        } else if let Some(value) = component.attrs.get("Name").map(String::as_str).filter(|name| !name.trim().is_empty()) {
            // An ordinary part's `Name` is its printed value (the schematic export writes it
            // there). Validate the authored text itself, not a trimmed copy, so surrounding line
            // breaks cannot turn invalid input into a valid value. Keep it when the native value
            // contract takes it unchanged; otherwise the part keeps the symbol's default value
            // and the loss is reported.
            if crate::schematic::check_value(value).is_ok() {
                params["value"] = json!(value);
            } else {
                report.note("component values that are not 1 to 64 characters on one line were replaced by the symbol's default value");
            }
        }
        builder.apply(PLACE_SYMBOL, params, &format!("placing component {}", component.id))?;
        builder.progress.advance()?;
        let project = builder.project()?;
        let native = newest(project.symbols(), |s| s.ordinal, builder.high)
            .ok_or_else(|| step("placing a symbol")(CommandError::NotFound("symbol".into())))?;
        let ordinal = native.ordinal;
        if component.mirror {
            builder.apply(MIRROR_SYMBOL, json!({"symbol": crate::schematic::symbol_id(ordinal), "axis": "horizontal"}), "mirroring a symbol")?;
        }
        set_reference(builder, component, ordinal, symbol, devices, references, report)?;
        // Native placement keeps the rounded origin and adds each transformed rounded local pin
        // offset; `unsafe_contacts` has already left out pages where that changes a contact.
        let mut pins = Vec::with_capacity(symbol.pins.len());
        for (terminal, local) in &symbol.pins {
            let (local_x, local_y) = crate::schematic::place(local.0, local.1, (turns / 90) as u8, component.mirror);
            let native =
                Point { x_nm: at.x_nm.checked_add(local_x).ok_or_else(out_of_range)?, y_nm: at.y_nm.checked_add(local_y).ok_or_else(out_of_range)? };
            pins.push((terminal.clone(), native));
        }
        placed.push(Placed { symbol: ordinal, power: symbol.power, pins });
    }
    if !annotated_pass {
        report.add("EasyEDA sheet frames and title blocks (symbols without pins) left out", frames);
        report.add("EasyEDA page text left out", page.texts.len());
    }
    Ok(placed)
}

/// Set a new part's reference from its designator; an unannotated, invalid or repeated
/// designator keeps the automatic one.
fn set_reference(
    builder: &mut Builder,
    component: &PageComponent,
    ordinal: u64,
    symbol: &Converted,
    devices: &BTreeMap<String, DeviceDocument>,
    references: &mut BTreeSet<String>,
    report: &mut Report,
) -> Result<(), CommandError> {
    if symbol.power {
        return Ok(());
    }
    let designator = designator_of(component, devices);
    let wanted = designator.trim().to_owned();
    let annotated = !wanted.is_empty() && !wanted.ends_with('?');
    if !annotated {
        report.note("unannotated references numbered automatically");
        return Ok(());
    }
    if crate::schematic::check_reference(&wanted).is_err() {
        report.note("references longer than 32 characters or containing spaces numbered automatically");
        return Ok(());
    }
    if !references.insert(wanted.clone()) {
        report.note("references used by two different parts numbered automatically");
        return Ok(());
    }
    let id = crate::schematic::symbol_id(ordinal);
    builder.apply(SET_SYMBOL_FIELDS, json!({"symbol": id, "reference": wanted}), &format!("setting the reference of {wanted}"))?;
    Ok(())
}

/// Refuse a page with more wire pieces than an import plans, before any layout work.
///
/// # Errors
/// Fails with a cap error naming the page when it has more than `MAX_WIRE_PIECES` pieces.
fn check_wire_pieces(page: &PageDocument) -> Result<(), CommandError> {
    let pieces: usize = page.wires.iter().map(|wire| wire.pieces.len()).sum();
    if pieces > MAX_WIRE_PIECES {
        return Err(CommandError::CapExceeded(format!(
            "Page {:?} of this EasyEDA schematic has {pieces} wire pieces; an import takes at most {MAX_WIRE_PIECES} for now.",
            page.title
        )));
    }
    Ok(())
}

/// Draw the page's wires and connect pins that touch.
fn wire_page(
    builder: &mut Builder,
    page: &PageDocument,
    placed: &[Placed],
    shift: (i64, i64),
    (ports, shared): (&BTreeSet<(String, Point)>, &BTreeSet<String>),
    refusals: &mut Refusals,
    report: &mut Report,
) -> Result<(), CommandError> {
    check_wire_pieces(page)?;
    let mut polylines: Vec<Vec<Point>> = Vec::new();
    // A diagonal piece can't be drawn; it is left out alone and the page's other wires stay.
    let mut diagonals: Vec<(Point, Point)> = Vec::new();
    for wire in &page.wires {
        for (a, b) in &wire.pieces {
            let (a, b) = (point_of(a.0, a.1, shift)?, point_of(b.0, b.1, shift)?);
            if a.x_nm != b.x_nm && a.y_nm != b.y_nm {
                diagonals.push((a, b));
            } else {
                polylines.push(vec![a, b]);
            }
        }
    }
    for (a, b) in diagonals.iter().take(8) {
        refusals.skip(format!(
            "page {:?}: a diagonal wire from ({:.2}, {:.2}) to ({:.2}, {:.2}) mm can't be drawn and is left out; the page's other wires are kept, so nets it joined may be split",
            page.title,
            a.x_nm as f64 / 1e6,
            a.y_nm as f64 / 1e6,
            b.x_nm as f64 / 1e6,
            b.y_nm as f64 / 1e6
        ));
    }
    if diagonals.len() > 8 {
        report.add(&format!("page {:?}: further diagonal wires left out", page.title), diagonals.len() - 8);
    }
    let mut segments = match wiring::segments(&polylines) {
        Ok(segments) => segments,
        Err(_) => {
            refusals.skip(format!("page {:?}: its wires can't be drawn and are left out", page.title));
            return Ok(());
        }
    };
    let mut pins_at: BTreeMap<Point, Vec<(u64, String, bool)>> = BTreeMap::new();
    for p in placed {
        for (terminal, at) in &p.pins {
            pins_at.entry(*at).or_default().push((p.symbol, terminal.clone(), p.power));
        }
    }
    // A pin joins a wire only at a wire end; a pin under a wire's interior stays apart.
    let mut ends: BTreeSet<Point> = segments.iter().flat_map(|(a, b)| [*a, *b]).collect();
    // A native wire attaches every pin on its route, and a native power terminal joins every
    // route through its point; a pin under a wire's interior stays apart in the source, so the
    // wire through it is left out rather than joined to it. The check uses the native terminal
    // positions.
    let mut joined: BTreeSet<usize> = BTreeSet::new();
    // Segments indexed by their line, so each pin looks only at the segments on its own row and
    // column rather than at every segment of the page.
    let mut on_row: BTreeMap<i64, Vec<(i64, i64, usize)>> = BTreeMap::new();
    let mut on_column: BTreeMap<i64, Vec<(i64, i64, usize)>> = BTreeMap::new();
    for (index, (a, b)) in segments.iter().enumerate() {
        if a.y_nm == b.y_nm {
            on_row.entry(a.y_nm).or_default().push((a.x_nm.min(b.x_nm), a.x_nm.max(b.x_nm), index));
        } else if a.x_nm == b.x_nm {
            on_column.entry(a.x_nm).or_default().push((a.y_nm.min(b.y_nm), a.y_nm.max(b.y_nm), index));
        }
    }
    for (at, here) in &pins_at {
        // A pin already on a wire end is joined there; only the others need the line scan.
        if ends.contains(at) {
            continue;
        }
        let through = |lines: &BTreeMap<i64, Vec<(i64, i64, usize)>>, line: i64, along: i64| -> Vec<usize> {
            lines.get(&line).into_iter().flatten().filter(|(low, high, _)| along > *low && along < *high).map(|(_, _, index)| *index).collect()
        };
        let mut crossed = through(&on_row, at.y_nm, at.x_nm);
        crossed.extend(through(&on_column, at.x_nm, at.y_nm));
        if !crossed.is_empty() {
            let what = if here.iter().any(|(_, _, power)| *power) { "a power or net port" } else { "a pin" };
            refusals.skip(format!(
                "page {:?}: {what} at ({:.2}, {:.2}) mm sits on the middle of a wire, which would join it to that wire; the wire through it is left out",
                page.title,
                at.x_nm as f64 / 1e6,
                at.y_nm as f64 / 1e6
            ));
            joined.extend(crossed);
        }
    }
    let mut removed: BTreeSet<(Point, Point)> = BTreeSet::new();
    if !joined.is_empty() {
        let mut index = 0;
        let unshift = |p: Point| Point { x_nm: p.x_nm - shift.0, y_nm: p.y_nm - shift.1 };
        segments.retain(|segment| {
            index += 1;
            let gone = joined.contains(&(index - 1));
            if gone {
                removed.insert((unshift(segment.0), unshift(segment.1)));
            }
            !gone
        });
        ends = segments.iter().flat_map(|(a, b)| [*a, *b]).collect();
    }
    // Names are worked out on the wire that is actually drawn, so a run the removal cut apart
    // gets a label on each side.
    let names = lost_wire_names(page, ports, &removed);
    let cuts: BTreeSet<Point> = pins_at.keys().filter(|point| ends.contains(point)).copied().collect();
    let pieces = wiring::split(&segments, &cuts);
    let routes = wiring::plan(&pieces, &cuts);
    let mut junctions: BTreeMap<Point, u64> = BTreeMap::new();
    for route in routes {
        let anchors: Vec<Value> = [route.from, route.to]
            .iter()
            .map(|end| match (pins_at.get(end).and_then(|pins| pins.first()), junctions.get(end)) {
                (Some((symbol, terminal, _)), _) => json!({"symbol": crate::schematic::symbol_id(*symbol), "terminal": terminal}),
                (None, Some(junction)) => json!({"junction": format!("junction-{junction}")}),
                (None, None) => json!({"x_nm": end.x_nm, "y_nm": end.y_nm}),
            })
            .collect();
        let bends: Vec<Value> = route.bends.iter().map(|b| json!({"x_nm": b.x_nm, "y_nm": b.y_nm})).collect();
        builder.apply(DRAW_WIRE, json!({"from": anchors[0], "to": anchors[1], "bends": bends, "auto_heal": false}), "drawing a wire")?;
        builder.progress.advance()?;
        let project = builder.project()?;
        let wire = newest(project.wires(), crate::schematic::Wire::ordinal, builder.high)
            .ok_or_else(|| step("drawing a wire")(CommandError::NotFound("wire".into())))?;
        for (end, endpoint) in [route.from, route.to].iter().zip(wire.endpoints) {
            if let crate::schematic::WireEndpoint::Junction(id) = endpoint {
                junctions.entry(*end).or_insert(id);
            }
        }
    }
    // Pins of different parts that meet at one point connect without a wire.
    for here in pins_at.values() {
        let mut ordinary = here.iter().filter(|(_, _, power)| !power);
        if let Some((first, first_pin, _)) = ordinary.next() {
            for (symbol, pin, _) in ordinary.filter(|(symbol, ..)| symbol != first) {
                let endpoint = |symbol: u64, terminal: &String| json!({"symbol": crate::schematic::symbol_id(symbol), "terminal": terminal});
                // Placing a symbol already joins pins that touch an earlier one; only a pair the
                // editor left apart is connected here, and a pair it joined is the wanted result.
                let result = builder.apply(
                    CONNECT_PINS,
                    json!({"from": endpoint(*first, first_pin), "to": endpoint(*symbol, pin)}),
                    "connecting touching pins",
                );
                match result {
                    Err(error) if !error.to_string().contains("already joined by a wire") => return Err(error),
                    _ => {}
                }
            }
        }
    }
    place_wire_name_labels(builder, page, shift, (&names, shared), refusals, report);
    Ok(())
}

/// Place a net label for each wire run whose name no port carries: global when the name is in
/// `shared`, else local.
///
/// Each of `names` is `(wire id, net name, anchors)`: `anchors` holds one source-space point per
/// run of the wire that no port reaches, or the stub point of a name EasyEDA wrote as a
/// zero-length stub on a pin, which `shift` moves onto the sheet. Stops early when the import is
/// canceled. A name that can't be placed (no usable point, the 256-label sheet limit, or a name
/// the label command refuses) is left out and reported with its wire, so the net is unnamed
/// but still connected.
fn place_wire_name_labels(
    builder: &mut Builder,
    page: &PageDocument,
    shift: (i64, i64),
    (names, shared): (&[LostName], &BTreeSet<String>),
    refusals: &mut Refusals,
    report: &mut Report,
) {
    let mut placed = 0usize;
    let mut global = 0usize;
    for (wire_id, net, anchors) in names {
        let joins = shared.contains(net.as_str());
        let clipped: String = net.chars().take(64).collect();
        // One label for each run of the wire that no port names. A name EasyEDA wrote as a
        // zero-length wire on a pin has no run: its point is where the label goes, and the label
        // touches whatever is there.
        let shifted = |point: &Point| Some(Point { x_nm: point.x_nm.checked_add(shift.0)?, y_nm: point.y_nm.checked_add(shift.1)? });
        let mut targets: Vec<Option<Point>> = anchors.iter().map(shifted).collect();
        if targets.is_empty() {
            targets.push(None);
        }
        if builder.progress.check().is_err() {
            return;
        }
        for at in targets {
            let outcome = match at {
                Some(at) if placed < crate::net_labels::MAX_LABELS => builder
                    .apply(
                        crate::net_labels::ADD,
                        json!({"name": net.trim(), "style": if joins { "global" } else { "local" }, "x_nm": at.x_nm, "y_nm": at.y_nm, "rotation": 0}),
                        "placing a net label",
                    )
                    .map_err(|error| error.to_string()),
                Some(_) => Err(format!("a sheet takes at most {} net labels", crate::net_labels::MAX_LABELS)),
                None => Err("the wire has no end to put the label on".to_owned()),
            };
            match outcome {
                Ok(()) => {
                    placed += 1;
                    global += usize::from(joins);
                }
                Err(why) => refusals.skip(format!("page {:?}: wire {wire_id} is named {clipped:?}; the name is left out: {why}", page.title)),
            }
        }
    }
    report.add("EasyEDA wire names placed as local net labels", placed - global);
    report.add("EasyEDA wire names used elsewhere in the project placed as global net labels", global);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::super::import_standalone;
    use std::collections::BTreeSet;

    /// The refusal text, or the import report's lines when the item was left out and the rest imported.
    fn outcome(result: Result<crate::easyeda_import::Imported, crate::CommandError>) -> String {
        match result {
            Err(error) => error.to_string(),
            Ok(imported) => imported.report.notes().map(|(what, count)| format!("{what} ({count}x)")).collect::<Vec<_>>().join("\n"),
        }
    }

    /// A two-pin resistor symbol and a one-pin ground symbol that names its own net.
    const SYMBOLS: &str = concat!(
        r#"{"type":"DOCHEAD","ticket":1}||{"docType":"SYMBOL","uuid":"sym-res"}|"#,
        "\n",
        r#"{"type":"META","ticket":2,"id":"META"}||{"title":"Res"}|"#,
        "\n",
        r#"{"type":"PART","ticket":3,"id":"R.1"}||{"title":"R.1"}|"#,
        "\n",
        r#"{"type":"PIN","ticket":4,"id":"p1"}||{"partId":"R.1","x":-20,"y":0,"length":10,"rotation":0}|"#,
        "\n",
        r#"{"type":"ATTR","ticket":5,"id":"a1"}||{"partId":"R.1","parentId":"p1","key":"Pin Number","value":"1"}|"#,
        "\n",
        r#"{"type":"PIN","ticket":6,"id":"p2"}||{"partId":"R.1","x":20,"y":0,"length":10,"rotation":180}|"#,
        "\n",
        r#"{"type":"ATTR","ticket":7,"id":"a2"}||{"partId":"R.1","parentId":"p2","key":"Pin Number","value":"2"}|"#,
        "\n",
        r#"{"type":"RECT","ticket":8,"id":"r"}||{"partId":"R.1","dotX1":-10,"dotY1":5,"dotX2":10,"dotY2":-5}|"#,
        "\n",
        r#"{"type":"DOCHEAD","ticket":10}||{"docType":"SYMBOL","uuid":"sym-gnd"}|"#,
        "\n",
        r#"{"type":"META","ticket":11,"id":"META"}||{"title":"Ground"}|"#,
        "\n",
        r#"{"type":"PART","ticket":12,"id":"GND.1"}||{"title":"GND.1"}|"#,
        "\n",
        r#"{"type":"ATTR","ticket":13,"id":"g0"}||{"partId":"GND.1","parentId":"","key":"Global Net Name","value":"GND"}|"#,
        "\n",
        r#"{"type":"PIN","ticket":14,"id":"gp"}||{"partId":"GND.1","x":0,"y":0,"length":10,"rotation":270}|"#,
        "\n",
        r#"{"type":"DOCHEAD","ticket":20}||{"docType":"SYMBOL","uuid":"sym-frame"}|"#,
        "\n",
        r#"{"type":"META","ticket":21,"id":"META"}||{"title":"Frame"}|"#,
        "\n",
        r#"{"type":"PART","ticket":22,"id":"A4.1"}||{"title":"A4.1"}|"#,
        "\n",
        r#"{"type":"RECT","ticket":23,"id":"fr"}||{"partId":"A4.1","dotX1":0,"dotY1":0,"dotX2":800,"dotY2":-500}|"#,
        "\n",
    );

    /// One page: R1 and R2 joined by a wire, a ground wired to R1's first pin, a title frame.
    fn page(extra: &str) -> String {
        let mut text = String::from(SYMBOLS);
        text.push_str(concat!(
            r#"{"type":"DOCHEAD","ticket":30}||{"docType":"SCH_PAGE","uuid":"page-1"}|"#,
            "\n",
            r#"{"type":"META","ticket":31,"id":"META"}||{"title":"Main"}|"#,
            "\n",
            r#"{"type":"COMPONENT","ticket":32,"id":"c1"}||{"partId":"R.1","x":100,"y":100,"rotation":0,"isMirror":false}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":33,"id":"c1s"}||{"parentId":"c1","key":"Symbol","value":"sym-res"}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":34,"id":"c1d"}||{"parentId":"c1","key":"Designator","value":"R1"}|"#,
            "\n",
            r#"{"type":"COMPONENT","ticket":35,"id":"c2"}||{"partId":"R.1","x":160,"y":100,"rotation":0,"isMirror":false}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":36,"id":"c2d"}||{"parentId":"c2","key":"Designator","value":"R2"}|"#,
            "\n",
            r#"{"type":"COMPONENT","ticket":37,"id":"g1"}||{"partId":"GND.1","x":80,"y":60,"rotation":0,"isMirror":false}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":38,"id":"g1s"}||{"parentId":"g1","key":"Symbol","value":"sym-gnd"}|"#,
            "\n",
            r#"{"type":"COMPONENT","ticket":39,"id":"f1"}||{"partId":"A4.1","x":0,"y":0,"rotation":0,"isMirror":false}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":40,"id":"f1s"}||{"parentId":"f1","key":"Symbol","value":"sym-frame"}|"#,
            "\n",
            r#"{"type":"WIRE","ticket":41,"id":"w1"}||{}|"#,
            "\n",
            r#"{"type":"LINE","ticket":42,"id":"l1"}||{"lineGroup":"w1","startX":120,"startY":100,"endX":140,"endY":100}|"#,
            "\n",
            r#"{"type":"WIRE","ticket":43,"id":"w2"}||{}|"#,
            "\n",
            r#"{"type":"LINE","ticket":44,"id":"l2"}||{"lineGroup":"w2","startX":80,"startY":60,"endX":80,"endY":100}|"#,
            "\n",
        ));
        text.push_str(extra);
        text
    }

    /// The nets with two or more of the named resistor pins, as sets of `reference.terminal`.
    fn nets(imported: &super::super::Imported) -> BTreeSet<BTreeSet<String>> {
        let export = imported.project.netlist().unwrap();
        export
            .netlist
            .nets
            .iter()
            .map(|net| {
                net.terminals
                    .iter()
                    .filter_map(|t| {
                        let component = export.netlist.components.iter().find(|c| c.id == t.part)?;
                        Some(format!("{}.{}", component.reference, t.terminal))
                    })
                    .collect::<BTreeSet<_>>()
            })
            .filter(|set| set.len() > 1)
            .collect()
    }

    #[test]
    fn a_page_imports_as_a_sheet_with_symbols_wires_and_nets() {
        let imported = import_standalone("Demo", &page("")).unwrap();
        let project = &imported.project;
        assert_eq!(project.sheets().len(), 1);
        assert_eq!(project.sheets().next().unwrap().name, "Main");
        assert_eq!(project.symbols().len(), 3, "two resistors and the ground; the frame has no pins");
        let nets = nets(&imported);
        // R1.2 and R2.1 are wired together, and the ground symbol's wire reaches R1's first pin.
        assert!(nets.iter().any(|set| set.contains("R1.2") && set.contains("R2.1")), "{nets:?}");
        let notes: Vec<_> = imported.report.notes().map(|(note, _)| note.to_owned()).collect();
        assert!(notes.iter().any(|note| note.contains("sheet frames and title blocks")), "{notes:?}");
        let named: Vec<String> = project.netlist().unwrap().netlist.nets.iter().flat_map(|net| net.names.clone()).collect();
        assert_eq!(named, vec!["GND".to_owned()]);
    }

    /// Two components convert one symbol part as different variants, and its omissions are
    /// reported once.
    #[test]
    fn a_symbol_parts_omissions_are_reported_once() {
        let text = page(concat!(r#"{"type":"ATTR","ticket":60,"id":"c2g"}||{"parentId":"c2","key":"Global Net Name","value":"X"}|"#, "\n")).replace(
            r#"{"type":"RECT","ticket":8,"id":"r"}"#,
            concat!(r#"{"type":"IMAGE","ticket":9,"id":"i"}||{"partId":"R.1"}|"#, "\n", r#"{"type":"RECT","ticket":8,"id":"r"}"#),
        );
        let imported = import_standalone("Demo", &text).unwrap();
        let counts: Vec<usize> = imported.report.notes().filter(|(what, _)| what.contains("\"IMAGE\"")).map(|(_, count)| count).collect();
        assert_eq!(counts, [1]);
    }

    #[test]
    fn an_ordinary_components_name_becomes_its_placed_value() {
        let text = page(r#"{"type":"ATTR","ticket":60,"id":"c1n"}||{"parentId":"c1","key":"Name","value":"10k"}|"#.to_owned().as_str());
        let imported = import_standalone("Demo", &format!("{text}\n")).unwrap();
        let values: Vec<String> = imported.project.netlist().unwrap().netlist.components.iter().map(|c| c.value.clone()).collect();
        assert!(values.contains(&"10k".to_owned()), "{values:?}");
        // Surrounding line breaks make the authored text invalid; it is not trimmed into a value.
        let text = page(r#"{"type":"ATTR","ticket":60,"id":"c1n"}||{"parentId":"c1","key":"Name","value":"\n10k\n"}|"#);
        let imported = import_standalone("Demo", &format!("{text}\n")).unwrap();
        let values: Vec<String> = imported.project.netlist().unwrap().netlist.components.iter().map(|c| c.value.clone()).collect();
        assert!(!values.iter().any(|value| value.contains("10k")), "{values:?}");
        assert!(imported.report.notes().any(|(note, _)| note.contains("replaced by the symbol's default value")));
    }

    #[test]
    fn designators_are_kept_and_the_rest_numbered_automatically() {
        let imported = project_references(&page(""));
        assert!(imported.contains(&"R1".to_owned()) && imported.contains(&"R2".to_owned()), "{imported:?}");
    }

    fn project_references(text: &str) -> Vec<String> {
        let imported = import_standalone("Demo", text).unwrap();
        imported.project.netlist().unwrap().netlist.components.iter().map(|c| c.reference.clone()).collect()
    }

    #[test]
    fn the_same_source_imports_the_same_project() {
        let first = import_standalone("Demo", &page("")).unwrap();
        let second = import_standalone("Demo", &page("")).unwrap();
        assert_eq!(first.project.id(), second.project.id());
    }

    #[test]
    fn a_diagonal_wire_is_refused_and_named() {
        let text = page(concat!(
            r#"{"type":"WIRE","ticket":50,"id":"w9"}||{}|"#,
            "\n",
            r#"{"type":"LINE","ticket":51,"id":"l9"}||{"lineGroup":"w9","startX":0,"startY":0,"endX":10,"endY":10}|"#,
            "\n",
        ));
        let error = outcome(import_standalone("Demo", &text));
        assert!(error.contains("left out: ") && error.contains("diagonal wire"), "{error}");
    }

    #[test]
    fn a_mirrored_quarter_turn_is_refused() {
        let text = page("").replace(
            r#""partId":"R.1","x":160,"y":100,"rotation":0,"isMirror":false"#,
            r#""partId":"R.1","x":160,"y":100,"rotation":90,"isMirror":true"#,
        );
        let error = outcome(import_standalone("Demo", &text));
        assert!(error.contains("mirrored and turned a quarter"), "{error}");
    }

    #[test]
    fn a_component_with_no_symbol_is_refused() {
        let text = page("").replace(r#""parentId":"c1","key":"Symbol","value":"sym-res""#, r#""parentId":"c1","key":"Symbol","value":"missing""#);
        let error = outcome(import_standalone("Demo", &text));
        assert!(error.contains("symbol missing is missing"), "{error}");
    }

    #[test]
    fn a_turned_symbol_moves_its_pins_with_it() {
        // Turning R2 a quarter counter-clockwise puts its pins above and below its origin, so the
        // wire from R1 no longer reaches it and the two stay apart.
        let text = page("").replace(
            r#""partId":"R.1","x":160,"y":100,"rotation":0,"isMirror":false"#,
            r#""partId":"R.1","x":160,"y":100,"rotation":90,"isMirror":false"#,
        );
        let imported = import_standalone("Demo", &text).unwrap();
        let nets = nets(&imported);
        assert!(!nets.iter().any(|set| set.contains("R1.2") && set.contains("R2.1")), "{nets:?}");
    }

    #[test]
    fn only_exact_quarter_turns_name_a_pin_orientation() {
        assert_eq!(super::orientation(90.0), Some("up"));
        assert_eq!(super::orientation(-90.0), Some("down"));
        assert_eq!(super::orientation(90.5), None);
        assert_eq!(super::orientation(f64::NAN), None);
    }

    #[test]
    fn huge_circles_and_coordinates_are_omitted_or_refused_without_overflow() {
        let mut report = super::Report::default();
        let within = |points: &[(i64, i64)]| points.iter().all(|(x, y)| x.abs() < 1_000_000 && y.abs() < 1_000_000);
        let circle = super::SymbolGraphic::Circle { x: 1.0, y: 1.0, radius: 1e20, filled: false };
        assert!(super::graphic_entry(&circle, &within, &mut report).is_none());
        assert!(super::point_of(1e20, 0.0, (0, 0)).is_err());
        assert!(super::point_of(4.0e12, 0.0, (i64::MAX, 0)).is_err());
    }

    #[test]
    fn a_page_with_huge_coordinates_is_refused() {
        let text = page(concat!(
            r#"{"type":"WIRE","ticket":50,"id":"w9"}||{}|"#,
            "\n",
            r#"{"type":"LINE","ticket":51,"id":"l9"}||{"lineGroup":"w9","startX":-1e20,"startY":0,"endX":0,"endY":0}|"#,
            "\n",
        ));
        assert!(import_standalone("Demo", &text).is_err());
    }

    #[test]
    fn a_power_part_and_an_ordinary_part_with_a_marked_id_keep_separate_keys() {
        let component = |net: bool| {
            let mut component = pcbcraft_easyeda::sch::PageComponent {
                id: "c".into(),
                part_id: "A#net".into(),
                x: 0.0,
                y: 0.0,
                rotation: 0.0,
                mirror: false,
                attrs: Default::default(),
            };
            if net {
                component.attrs.insert("Global Net Name".into(), "X".into());
            }
            component
        };
        assert_ne!(super::variant_key("s", &component(false), None), super::variant_key("s", &component(true), None));
    }

    #[test]
    fn a_duplicate_designator_is_numbered_without_taking_a_later_owners_reference() {
        let text = page(concat!(
            r#"{"type":"COMPONENT","ticket":50,"id":"c3"}||{"partId":"R.1","x":220,"y":100,"rotation":0,"isMirror":false}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":51,"id":"c3s"}||{"parentId":"c3","key":"Symbol","value":"sym-res"}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":52,"id":"c3d"}||{"parentId":"c3","key":"Designator","value":"R2"}|"#,
            "\n",
        ))
        .replace(r#""parentId":"c2","key":"Designator","value":"R2""#, r#""parentId":"c2","key":"Designator","value":"R1""#);
        let references: BTreeSet<String> = project_references(&text).into_iter().collect();
        assert_eq!(references.len(), 4, "{references:?}");
        assert!(references.contains("R1") && references.contains("R2"), "{references:?}");
    }

    #[test]
    fn a_power_net_name_the_native_value_would_change_is_refused() {
        let long = "N".repeat(70);
        let text = page("").replace(r#""key":"Global Net Name","value":"GND""#, &format!(r#""key":"Global Net Name","value":"{long}""#));
        let error = outcome(import_standalone("Demo", &text));
        assert!(error.contains("net name"), "{error}");
    }

    #[test]
    fn too_many_wire_pieces_are_refused_before_planning() {
        let mut extra = String::from(concat!(
            r#"{"type":"WIRE","ticket":50,"id":"w9"}||{}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":51,"id":"w9n"}||{"parentId":"w9","key":"NET","value":"SIG"}|"#,
            "\n",
        ));
        for i in 0..4100 {
            extra.push_str(&format!(
                r#"{{"type":"LINE","ticket":{},"id":"l{i}"}}||{{"lineGroup":"w9","startX":{i},"startY":500,"endX":{},"endY":500}}|"#,
                100 + i,
                i + 1
            ));
            extra.push('\n');
        }
        let error = outcome(import_standalone("Demo", &page(&extra)));
        assert!(error.contains("wire pieces"), "{error}");
    }

    #[test]
    fn a_named_wire_with_no_pieces_refuses_its_name() {
        let extra = concat!(
            r#"{"type":"WIRE","ticket":50,"id":"w9"}||{}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":51,"id":"w9n"}||{"parentId":"w9","key":"NET","value":"SIG"}|"#,
            "\n",
        );
        let error = outcome(import_standalone("Demo", &page(extra)));
        assert!(error.contains("wire w9") && error.contains("SIG"), "{error}");
    }

    /// The terminals of every net that joins at least two, as `part.terminal`.
    fn joined(imported: &crate::easyeda_import::Imported) -> Vec<Vec<String>> {
        imported
            .project
            .netlist()
            .unwrap()
            .netlist
            .nets
            .iter()
            .filter(|net| net.terminals.len() > 1)
            .map(|net| net.terminals.iter().map(|t| format!("{}.{}", t.part, t.terminal)).collect())
            .collect()
    }

    /// Import `text` and check that its page was left out for `reason`: it reaches the circuit
    /// with no placed pins, so no connection differs from the source.
    fn assert_page_left_out(text: &str, reason: &str) {
        let imported = import_standalone("Demo", text).unwrap();
        assert!(imported.project.symbols().is_empty(), "no pin of the unsafe page is placed");
        assert_eq!(joined(&imported), Vec::<Vec<String>>::new());
        let report = outcome(Ok(imported));
        assert!(report.contains("left out: page \"Main\"") && report.contains(reason), "{report}");
    }

    #[test]
    fn a_wire_end_contact_that_rounds_apart_from_its_pin_is_refused() {
        let rounded_pin = page("")
            .replace(
                r#"{"type":"PIN","ticket":6,"id":"p2"}||{"partId":"R.1","x":20,"y":0,"length":10,"rotation":180}|"#,
                r#"{"type":"PIN","ticket":6,"id":"p2"}||{"partId":"R.1","x":20,"y":0.000002,"length":10,"rotation":180}|"#,
            )
            .replace(
                r#"{"type":"COMPONENT","ticket":32,"id":"c1"}||{"partId":"R.1","x":100,"y":100,"rotation":0,"isMirror":false}|"#,
                r#"{"type":"COMPONENT","ticket":32,"id":"c1"}||{"partId":"R.1","x":100,"y":300.000002,"rotation":0,"isMirror":false}|"#,
            );
        // A wire end at the source contact point is a contact in source that rounds away natively.
        let removed = rounded_pin.replace(
            r#"{"type":"LINE","ticket":42,"id":"l1"}||{"lineGroup":"w1","startX":120,"startY":100,"endX":140,"endY":100}|"#,
            r#"{"type":"LINE","ticket":42,"id":"l1"}||{"lineGroup":"w1","startX":120,"startY":300.000004,"endX":140,"endY":300.000004}|"#,
        );
        assert_page_left_out(&removed, "which wire ends a pin");
        // A wire end at the native terminal rounds from source as no contact, creating one natively.
        let created = rounded_pin.replace(
            r#"{"type":"LINE","ticket":42,"id":"l1"}||{"lineGroup":"w1","startX":120,"startY":100,"endX":140,"endY":100}|"#,
            r#"{"type":"LINE","ticket":42,"id":"l1"}||{"lineGroup":"w1","startX":120,"startY":300.000006,"endX":140,"endY":300.000006}|"#,
        );
        assert_page_left_out(&created, "which wire ends a pin");
        // Wire ends at both the source and native points touch different wires and must not pass.
        let mut both = removed.clone();
        both.push_str(concat!(
            r#"{"type":"WIRE","ticket":45,"id":"w3"}||{}|"#,
            "\n",
            r#"{"type":"LINE","ticket":46,"id":"l3"}||{"lineGroup":"w3","startX":160,"startY":300.000006,"endX":120,"endY":300.000006}|"#,
            "\n",
        ));
        assert_page_left_out(&both, "which wire ends a pin");
    }

    #[test]
    fn pin_joins_created_or_removed_by_rounding_are_refused() {
        let rounded = page("")
            .replace(
                r#"{"type":"PIN","ticket":6,"id":"p2"}||{"partId":"R.1","x":20,"y":0,"length":10,"rotation":180}|"#,
                r#"{"type":"PIN","ticket":6,"id":"p2"}||{"partId":"R.1","x":20,"y":0.000002,"length":10,"rotation":180}|"#,
            )
            .replace(
                r#"{"type":"COMPONENT","ticket":32,"id":"c1"}||{"partId":"R.1","x":100,"y":100,"rotation":0,"isMirror":false}|"#,
                r#"{"type":"COMPONENT","ticket":32,"id":"c1"}||{"partId":"R.1","x":100,"y":300.000002,"rotation":0,"isMirror":false}|"#,
            )
            .replace(
                r#"{"type":"COMPONENT","ticket":35,"id":"c2"}||{"partId":"R.1","x":160,"y":100,"rotation":0,"isMirror":false}|"#,
                r#"{"type":"COMPONENT","ticket":35,"id":"c2"}||{"partId":"R.1","x":140,"y":300.000006,"rotation":0,"isMirror":false}|"#,
            );
        // R1.2 and R2.1 share a native point but have different source points: a false join.
        assert_page_left_out(&rounded, "rounding would join pins");
        // R1.2 and R2.1 share a source point but round to different native points: a lost one.
        let separated = rounded.replace(
            r#"{"type":"PIN","ticket":4,"id":"p1"}||{"partId":"R.1","x":-20,"y":0,"length":10,"rotation":0}|"#,
            r#"{"type":"PIN","ticket":4,"id":"p1"}||{"partId":"R.1","x":-20,"y":-0.000002,"length":10,"rotation":0}|"#,
        );
        assert_page_left_out(&separated, "rounding would separate pins");
        // The same parts with exact coordinates do connect, so the checks above are meaningful.
        let exact = page("").replace(
            r#"{"type":"COMPONENT","ticket":35,"id":"c2"}||{"partId":"R.1","x":160,"y":100,"rotation":0,"isMirror":false}|"#,
            r#"{"type":"COMPONENT","ticket":35,"id":"c2"}||{"partId":"R.1","x":140,"y":100,"rotation":0,"isMirror":false}|"#,
        );
        let imported = import_standalone("Demo", &exact).unwrap();
        assert!(joined(&imported).iter().any(|net| net.len() >= 2), "{:?}", joined(&imported));
    }

    /// Two ports of one net may round together, since their name joins them anyway; ports of
    /// different nets may not.
    #[test]
    fn rounding_may_join_power_ports_of_one_net_only() {
        let ports = |other: &str| {
            let extra = format!(
                concat!(
                    r#"{{"type":"COMPONENT","ticket":70,"id":"g2"}}||{{"partId":"GND.1","x":300,"y":300,"rotation":0,"isMirror":false}}|"#,
                    "\n",
                    r#"{{"type":"ATTR","ticket":71,"id":"g2s"}}||{{"parentId":"g2","key":"Symbol","value":"sym-gnd"}}|"#,
                    "\n",
                    r#"{{"type":"COMPONENT","ticket":72,"id":"g3"}}||{{"partId":"GND.1","x":300,"y":300.000001,"rotation":0,"isMirror":false}}|"#,
                    "\n",
                    r#"{{"type":"ATTR","ticket":73,"id":"g3s"}}||{{"parentId":"g3","key":"Symbol","value":"sym-gnd"}}|"#,
                    "\n",
                    r#"{{"type":"ATTR","ticket":74,"id":"g3n"}}||{{"parentId":"g3","key":"Global Net Name","value":"{}"}}|"#,
                    "\n",
                ),
                other
            );
            // The pin's offset rounds away on its own but not when added to the second port's.
            page(&extra).replace(r#""partId":"GND.1","x":0,"y":0,"length""#, r#""partId":"GND.1","x":0,"y":0.000001,"length""#)
        };
        let imported = import_standalone("Demo", &ports("GND")).unwrap();
        assert_eq!(imported.project.symbols().len(), 5, "both extra ports are placed");
        assert!(nets(&imported).contains(&["R1.2", "R2.1"].map(str::to_owned).into()));
        assert_page_left_out(&ports("VCC"), "rounding would join pins");
    }

    #[test]
    fn a_duplicate_symbol_uuid_is_refused() {
        let text = page("").replacen(
            r#"{"type":"DOCHEAD","ticket":20}||{"docType":"SYMBOL","uuid":"sym-frame"}|"#,
            r#"{"type":"DOCHEAD","ticket":20}||{"docType":"SYMBOL","uuid":"sym-gnd"}|"#,
            1,
        );
        let error = outcome(import_standalone("Demo", &text));
        assert!(error.contains("sym-gnd") && error.contains("two SYMBOL documents"), "{error}");
    }

    #[test]
    fn a_symbol_over_the_terminal_limit_is_refused_before_numbering() {
        let mut symbol = String::from(concat!(
            r#"{"type":"DOCHEAD","ticket":60}||{"docType":"SYMBOL","uuid":"sym-big"}|"#,
            "\n",
            r#"{"type":"PART","ticket":61,"id":"BIG.1"}||{"title":"BIG.1"}|"#,
            "\n",
        ));
        for i in 0..1100 {
            symbol.push_str(&format!(
                r#"{{"type":"PIN","ticket":{},"id":"bp{i}"}}||{{"partId":"BIG.1","x":{i},"y":0,"length":10,"rotation":0}}|"#,
                100 + i
            ));
            symbol.push('\n');
        }
        let extra = concat!(
            r#"{"type":"COMPONENT","ticket":9000,"id":"cb"}||{"partId":"BIG.1","x":300,"y":300,"rotation":0,"isMirror":false}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":9001,"id":"cbs"}||{"parentId":"cb","key":"Symbol","value":"sym-big"}|"#,
            "\n",
        );
        let error = outcome(import_standalone("Demo", &(symbol + &page(extra))));
        assert!(error.contains("1100 pins"), "{error}");
    }

    #[test]
    fn a_wire_name_only_a_port_on_its_own_net_carries_is_kept() {
        // `w2` runs from the ground port to R1's first pin; `w1` joins R1.2 to R2.1 and touches no port.
        let named = |wire: &str, line: u32, net: &str| {
            page("").replace(
                &format!(r#"{{"type":"LINE","ticket":{line}"#),
                &format!(
                    r#"{{"type":"ATTR","ticket":99,"id":"{wire}n"}}||{{"parentId":"{wire}","key":"NET","value":"{net}"}}|{}{{"type":"LINE","ticket":{line}"#,
                    "\n"
                ),
            )
        };
        // A name no port carries becomes a local net label on its wire instead of being lost.
        let report = outcome(import_standalone("Demo", &named("w1", 42, "SIG")));
        assert!(report.contains("wire names placed as local net labels (1x)") && !report.contains("left out: page"), "{report}");
        let report = outcome(import_standalone("Demo", &named("w1", 42, "GND")));
        assert!(report.contains("placed as global net labels (1x)"), "a GND port on another run joins by name only: {report}");
        import_standalone("Demo", &named("w2", 44, "GND")).unwrap();
        import_standalone("Demo", &named("w1", 42, "$1N5")).unwrap();
    }

    #[test]
    fn a_global_net_name_wins_over_a_name_on_the_component() {
        let text = page("").replace(
            r#"{"type":"ATTR","ticket":38,"id":"g1s"}"#,
            concat!(
                r#"{"type":"ATTR","ticket":37,"id":"g1n"}||{"parentId":"g1","key":"Name","value":"OTHER"}|"#,
                "\n",
                r#"{"type":"ATTR","ticket":38,"id":"g1s"}"#
            ),
        );
        let imported = import_standalone("Demo", &text).unwrap();
        let named: Vec<String> = imported.project.netlist().unwrap().netlist.nets.iter().flat_map(|net| net.names.clone()).collect();
        assert_eq!(named, vec!["GND".to_owned()]);
    }

    #[test]
    fn a_long_symbol_title_keeps_an_id_the_loader_takes() {
        let id = super::symbol_id(&format!("{} {}", "a".repeat(54), "b".repeat(30)), "0123abcd");
        assert!(id.len() <= 64 && !id.contains("--"), "{id}");
        assert_eq!(id, format!("{}-0123abcd", "a".repeat(54)));
        let long = format!("{} {}", "a".repeat(54), "b".repeat(30));
        let text = page("").replace(r#"{"title":"Res"}"#, &format!(r#"{{"title":"{long}"}}"#));
        import_standalone("Demo", &text).unwrap();
    }

    #[test]
    fn page_titles_that_differ_only_in_case_get_distinct_sheet_names() {
        let second = page("").replace("page-1", "page-2").replace(r#"{"title":"Main"}"#, r#"{"title":"main"}"#);
        let both = page("")
            + &second.split_once(r#"{"type":"DOCHEAD","ticket":30}"#).map(|(_, rest)| format!(r#"{{"type":"DOCHEAD","ticket":30}}{rest}"#)).unwrap();
        let imported = import_standalone("Demo", &both).unwrap();
        let names: Vec<String> = imported.project.sheets().map(|sheet| sheet.name.to_owned()).collect();
        assert_eq!(names, vec!["Main".to_owned(), "main (2)".to_owned()]);
        let notes: Vec<_> = imported.report.notes().map(|(note, _)| note.to_owned()).collect();
        assert!(notes.iter().any(|note| note.contains("main (2)")), "{notes:?}");
    }

    #[test]
    fn page_titles_normalize_before_reserving_names() {
        let second = page("").replace("page-1", "page-2").replace(r#"{"title":"Main"}"#, r#"{"title":"Main \u0001"}"#);
        let both = page("")
            + &second.split_once(r#"{"type":"DOCHEAD","ticket":30}"#).map(|(_, rest)| format!(r#"{{"type":"DOCHEAD","ticket":30}}{rest}"#)).unwrap();
        let imported = import_standalone("Demo", &both).unwrap();
        let names: Vec<String> = imported.project.sheets().map(|sheet| sheet.name.to_owned()).collect();
        assert_eq!(names, vec!["Main".to_owned(), "Main (2)".to_owned()]);
        let notes: Vec<_> = imported.report.notes().map(|(note, _)| note.to_owned()).collect();
        assert!(notes.iter().any(|note| note.contains("Main (2)")), "{notes:?}");
    }

    #[test]
    fn omitted_page_text_and_pinless_frames_do_not_size_the_paper() {
        let text = page(concat!(r#"{"type":"TEXT","ticket":50,"id":"t1"}||{"x":100000,"y":100000,"value":"far away"}|"#, "\n",)).replace(
            r#""partId":"A4.1","x":0,"y":0,"rotation":0,"isMirror":false"#,
            r#""partId":"A4.1","x":100000,"y":100000,"rotation":0,"isMirror":false"#,
        );
        let imported = import_standalone("Demo", &text).unwrap();
        let sheet = imported.project.sheets().next().unwrap();
        let page = imported.project.for_sheet(sheet.target).unwrap().page().unwrap();
        assert_eq!(page.paper().as_str(), "a4");
        let notes: Vec<_> = imported.report.notes().map(|(note, _)| note.to_owned()).collect();
        assert!(notes.iter().any(|note| note.contains("page text left out")), "{notes:?}");
        assert!(notes.iter().any(|note| note.contains("sheet frames")), "{notes:?}");
    }

    #[test]
    fn symbol_bodies_size_the_paper() {
        let text = page("").replace(
            r#"{"partId":"R.1","dotX1":-10,"dotY1":5,"dotX2":10,"dotY2":-5}"#,
            r#"{"partId":"R.1","dotX1":-393,"dotY1":5,"dotX2":393,"dotY2":-5}"#,
        );
        let imported = import_standalone("Demo", &text).unwrap();
        let sheet = imported.project.sheets().next().unwrap();
        let page = imported.project.for_sheet(sheet.target).unwrap().page().unwrap();
        assert_eq!(page.paper().as_str(), "a3");
    }

    #[test]
    fn retained_pin_leads_size_the_paper() {
        let text = page("")
            .replace(r#"{"partId":"R.1","x":-20,"y":0,"length":10,"rotation":0}"#, r#"{"partId":"R.1","x":-20,"y":0,"length":373,"rotation":180}"#)
            .replace(
                r#"{"type":"COMPONENT","ticket":35,"id":"c2"}||{"partId":"R.1","x":160,"y":100,"rotation":0,"isMirror":false}|"#,
                r#"{"type":"COMPONENT","ticket":35,"id":"c2"}||{"partId":"R.1","x":600,"y":100,"rotation":0,"isMirror":false}|"#,
            );
        let imported = import_standalone("Demo", &text).unwrap();
        let sheet = imported.project.sheets().next().unwrap();
        let page = imported.project.for_sheet(sheet.target).unwrap().page().unwrap();
        assert_eq!(page.paper().as_str(), "a3");
    }

    #[test]
    fn a_tall_page_gets_paper_that_holds_it() {
        // A wire far below the default A4 landscape paper, whose bottom edge is at +105 mm.
        let text = page(concat!(
            r#"{"type":"WIRE","ticket":50,"id":"w9"}||{}|"#,
            "\n",
            r#"{"type":"LINE","ticket":51,"id":"l9"}||{"lineGroup":"w9","startX":300,"startY":0,"endX":300,"endY":900}|"#,
            "\n",
        ));
        let imported = import_standalone("Demo", &text).unwrap();
        let target = imported.project.sheets().next().unwrap().target;
        let sheet = imported.project.for_sheet(target).unwrap();
        let [low, high] = sheet.page().unwrap().corners();
        // The wire is 228.6 mm tall and sits 50.8 mm from the top of the content shift.
        assert!(low.y_nm <= 50_800_000 && high.y_nm >= 50_800_000 + 228_600_000, "{low:?} {high:?}");
        assert!(low.x_nm <= 50_800_000 && high.x_nm >= 50_800_000 + 76_200_000, "{low:?} {high:?}");
    }

    #[test]
    fn a_project_name_is_kept_as_the_board_import_keeps_it() {
        let name = "n".repeat(65);
        let imported = import_standalone(&name, &page("")).unwrap();
        assert_eq!(imported.project.name, name);
    }

    #[test]
    fn a_pin_on_the_middle_of_a_wire_is_refused() {
        // R3's pins fall at 280 and 320 on a wire running 250 to 350, so both lie inside it.
        let text = page(concat!(
            r#"{"type":"COMPONENT","ticket":70,"id":"c3"}||{"partId":"R.1","x":300,"y":300,"rotation":0,"isMirror":false}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":71,"id":"c3s"}||{"parentId":"c3","key":"Symbol","value":"sym-res"}|"#,
            "\n",
            r#"{"type":"WIRE","ticket":72,"id":"w7"}||{}|"#,
            "\n",
            r#"{"type":"LINE","ticket":73,"id":"l7"}||{"lineGroup":"w7","startX":250,"startY":300,"endX":350,"endY":300}|"#,
            "\n",
        ));
        let error = outcome(import_standalone("Demo", &text));
        assert!(error.contains("a pin at") && error.contains("middle of a wire"), "{error}");
    }

    #[test]
    fn a_diagonal_wire_does_not_size_the_paper() {
        // A diagonal piece is left out, so one running far off the page can't overflow A0.
        let text = page(concat!(
            r#"{"type":"WIRE","ticket":50,"id":"w9"}||{}|"#,
            "\n",
            r#"{"type":"LINE","ticket":51,"id":"l9"}||{"lineGroup":"w9","startX":0,"startY":0,"endX":100000,"endY":100000}|"#,
            "\n",
        ));
        let report = outcome(import_standalone("Demo", &text));
        assert!(report.contains("diagonal wire") && !report.contains("larger than the largest paper"), "{report}");
    }

    #[test]
    fn a_named_wire_left_out_for_a_pin_on_its_middle_does_not_crash_or_join() {
        let text = page(concat!(
            r#"{"type":"COMPONENT","ticket":70,"id":"g2"}||{"partId":"GND.1","x":300,"y":300,"rotation":0,"isMirror":false}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":71,"id":"g2s"}||{"parentId":"g2","key":"Symbol","value":"sym-gnd"}|"#,
            "\n",
            r#"{"type":"WIRE","ticket":72,"id":"w7"}||{}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":73,"id":"w7n"}||{"parentId":"w7","key":"NET","value":"SIG"}|"#,
            "\n",
            r#"{"type":"LINE","ticket":74,"id":"l7"}||{"lineGroup":"w7","startX":280,"startY":300,"endX":320,"endY":300}|"#,
            "\n",
        ));
        let report = outcome(import_standalone("Demo", &text));
        assert!(report.contains("middle of a wire") && !report.contains("local net labels (1x)") && report.contains("SIG"), "{report}");
    }

    #[test]
    fn a_named_wire_cut_by_a_pin_on_one_piece_is_labeled_on_both_runs() {
        // Three collinear SIG pieces; an ordinary pin sits on the middle of the second, so only
        // that piece is left out and each remaining run is labeled.
        let text = page(concat!(
            r#"{"type":"COMPONENT","ticket":70,"id":"c3"}||{"partId":"R.1","x":310,"y":300,"rotation":0,"isMirror":false}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":71,"id":"c3s"}||{"parentId":"c3","key":"Symbol","value":"sym-res"}|"#,
            "\n",
            r#"{"type":"WIRE","ticket":72,"id":"w7"}||{}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":73,"id":"w7n"}||{"parentId":"w7","key":"NET","value":"SIG"}|"#,
            "\n",
            r#"{"type":"LINE","ticket":74,"id":"l7"}||{"lineGroup":"w7","startX":300,"startY":300,"endX":320,"endY":300}|"#,
            "\n",
            r#"{"type":"LINE","ticket":75,"id":"l8"}||{"lineGroup":"w7","startX":320,"startY":300,"endX":340,"endY":300}|"#,
            "\n",
            r#"{"type":"LINE","ticket":76,"id":"l9"}||{"lineGroup":"w7","startX":340,"startY":300,"endX":360,"endY":300}|"#,
            "\n",
        ));
        let report = outcome(import_standalone("Demo", &text));
        assert!(report.contains("local net labels (2x)"), "{report}");
    }

    #[test]
    fn a_power_port_on_the_middle_of_a_wire_is_refused() {
        let text = page(concat!(
            r#"{"type":"COMPONENT","ticket":70,"id":"g2"}||{"partId":"GND.1","x":300,"y":300,"rotation":0,"isMirror":false}|"#,
            "\n",
            r#"{"type":"ATTR","ticket":71,"id":"g2s"}||{"parentId":"g2","key":"Symbol","value":"sym-gnd"}|"#,
            "\n",
            r#"{"type":"WIRE","ticket":72,"id":"w7"}||{}|"#,
            "\n",
            r#"{"type":"LINE","ticket":73,"id":"l7"}||{"lineGroup":"w7","startX":280,"startY":300,"endX":320,"endY":300}|"#,
            "\n",
        ));
        let error = outcome(import_standalone("Demo", &text));
        assert!(error.contains("middle of a wire"), "{error}");
    }

    #[test]
    fn a_schematic_with_a_board_imports_the_board_only() {
        let text = page(concat!(r#"{"type":"DOCHEAD","ticket":60}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n",));
        let imported = import_standalone("Both", &text).unwrap();
        assert_eq!(imported.project.sheets().len(), 1);
        let notes: Vec<_> = imported.report.notes().map(|(note, _)| note.to_owned()).collect();
        assert!(notes.iter().any(|note| note.contains("schematic pages left out")), "{notes:?}");
    }

    #[test]
    fn a_no_connect_mark_is_reported() {
        let marked = |value: &str| {
            let row = format!(r#"{{"type":"ATTR","ticket":70,"id":"nc"}}||{{"parentId":"c1","key":"NO_CONNECT","value":"{value}"}}|"#);
            outcome(import_standalone("Demo", &page(&format!("{row}\n")))).contains("no-connect marks left out")
        };
        assert!(marked("yes") && !marked("no"));
    }

    /// EasyEDA joins wires of one name across pages, so the import must too, and the result
    /// exports again.
    #[test]
    fn a_wire_name_on_two_pages_is_one_net() {
        let second = |name: &str| {
            page(&format!(
                concat!(
                    r#"{{"type":"ATTR","ticket":50,"id":"n1"}}||{{"parentId":"w1","key":"NET","value":"SDA"}}|"#,
                    "\n",
                    r#"{{"type":"DOCHEAD","ticket":60}}||{{"docType":"SCH_PAGE","uuid":"page-2"}}|"#,
                    "\n",
                    r#"{{"type":"META","ticket":61,"id":"META"}}||{{"title":"Second"}}|"#,
                    "\n",
                    r#"{{"type":"COMPONENT","ticket":62,"id":"d1"}}||{{"partId":"R.1","x":100,"y":100,"rotation":0,"isMirror":false}}|"#,
                    "\n",
                    r#"{{"type":"ATTR","ticket":63,"id":"d1d"}}||{{"parentId":"d1","key":"Designator","value":"R3"}}|"#,
                    "\n",
                    r#"{{"type":"COMPONENT","ticket":64,"id":"d2"}}||{{"partId":"R.1","x":160,"y":100,"rotation":0,"isMirror":false}}|"#,
                    "\n",
                    r#"{{"type":"ATTR","ticket":65,"id":"d2d"}}||{{"parentId":"d2","key":"Designator","value":"R4"}}|"#,
                    "\n",
                    r#"{{"type":"WIRE","ticket":66,"id":"w9"}}||{{}}|"#,
                    "\n",
                    r#"{{"type":"LINE","ticket":67,"id":"l9"}}||{{"lineGroup":"w9","startX":120,"startY":100,"endX":140,"endY":100}}|"#,
                    "\n",
                    r#"{{"type":"ATTR","ticket":68,"id":"n9"}}||{{"parentId":"w9","key":"NET","value":"{}"}}|"#,
                    "\n",
                ),
                name
            ))
        };
        let set = |pins: &[&str]| pins.iter().map(|pin| (*pin).to_owned()).collect::<BTreeSet<_>>();
        let joined = import_standalone("Demo", &second("SDA")).unwrap();
        assert!(nets(&joined).contains(&set(&["R1.2", "R2.1", "R3.2", "R4.1"])), "{:?}", nets(&joined));
        crate::easyeda_export::export_schematic(&joined.project, "Demo").unwrap();
        let apart = import_standalone("Demo", &second("SCL")).unwrap();
        assert!(nets(&apart).contains(&set(&["R1.2", "R2.1"])) && nets(&apart).contains(&set(&["R3.2", "R4.1"])));
    }
}
