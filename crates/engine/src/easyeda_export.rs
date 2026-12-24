//! Export a native schematic as an EasyEDA Pro `.epru` row database or `.epro2` archive.
//!
//! The format facts used here come from public documentation and black-box inspection of files
//! saved by EasyEDA Pro (see `docs/formats/easyeda-pro-schematic-export.md`); no EasyEDA or other
//! EDA source was read. The export is read-only and deterministic: the same project always
//! yields the same bytes, and nothing here changes project state.
//!
//! Every sheet becomes an `SCH_PAGE` document. Each distinct placed symbol (library symbol,
//! unit, quarter turns and mirror) becomes one `SYMBOL` document with its `DEVICE`, already
//! drawn in the pose it is placed in, so no EasyEDA rotation or mirror convention is relied on.
//! Net labels become shared net-port symbols carrying a `Global Net Name`.
//!
//! Hierarchy, buses and bus entries are refused rather than approximated. Drawings, junction
//! dots, no-connect markers, field layouts and the sheet frame are left out and counted in the
//! [`Report`].

#[cfg(test)]
mod tests;

use crate::{
    Command, CommandError, Project, Session, SheetTarget,
    board::fabrication::file_part,
    library_graphics::{Fill, Geometry},
    schematic::{ElectricalType, PinOrientation, Point, Shape, SymbolPlacement, Terminal, TextAlign, WireEndpoint, place},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    io::{Cursor, Write as _},
};

/// Nanometres in one EasyEDA schematic unit (0.01 inch).
const UNIT_NM: f64 = 254_000.0;
/// Editor version written into every document header.
const EDITOR_VERSION: &str = "3.2.209";
/// Most `.epru` bytes the exporter will build.
pub const MAX_EXPORT_BYTES: usize = 64 << 20;

/// Generate the schematic as an EasyEDA Pro row database, without editing it.
pub const EXPORT_SCHEMATIC: &str = "schematic.export_easyeda_pro";

pub(crate) const COMMAND: Command = Command {
    id: EXPORT_SCHEMATIC,
    title: "Export EasyEDA Pro schematic",
    summary: "Generate every schematic sheet as one EasyEDA Pro .epru row database. Drawings, junction dots, no-connect markers, field layouts and the sheet frame are left out and counted in findings; hierarchy, buses and contacts that cannot be expressed exactly refuse the export. Edits nothing; execute returns the file's name and text.",
    params: &[],
};

/// What was left out or changed, as counted notes in a stable order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    notes: BTreeMap<&'static str, usize>,
}

impl Report {
    /// Count one occurrence of an omission or conversion.
    fn note(&mut self, text: &'static str) {
        *self.notes.entry(text).or_default() += 1;
    }

    /// Each distinct note with how many times it occurred.
    pub fn notes(&self) -> impl Iterator<Item = (&'static str, usize)> + '_ {
        self.notes.iter().map(|(note, count)| (*note, *count))
    }
}

/// The exported documents and what they leave out.
#[derive(Clone, Debug, PartialEq)]
pub struct Exported {
    /// The `.epru` row database text.
    pub epru: String,
    pub report: Report,
}

/// Why a schematic cannot be exported; no partial output is produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportError {
    /// Content with no exact EasyEDA representation in this slice, each with its address.
    Refused(Vec<String>),
    /// The output would exceed [`MAX_EXPORT_BYTES`] or the archive could not be written.
    Archive(String),
}

impl std::fmt::Display for ExportError {
    /// List every refusal reason, or the archive problem.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(reasons) => write!(f, "cannot export to EasyEDA Pro: {}", reasons.join("; ")),
            Self::Archive(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for ExportError {}

/// [`export_schematic`] with the file name the command and the desktop app suggest,
/// `<project>-Schematic.epru`.
pub fn export_schematic_file(project: &Project) -> Result<(String, Exported), ExportError> {
    let title = file_part(&project.name);
    let exported = export_schematic(project, &title)?;
    Ok((format!("{title}-Schematic.epru"), exported))
}

impl Session {
    /// Answer [`EXPORT_SCHEMATIC`] with the `<project>-Schematic.epru` file and findings. Fails
    /// when no project is open or [`export_schematic`] refuses it; edits nothing.
    pub(crate) fn easyeda_schematic_report(&self) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let (name, exported) = export_schematic_file(project).map_err(|error| CommandError::Unavailable(error.to_string()))?;
        let findings: Vec<Value> = exported.report.notes().map(|(note, count)| json!({"note": note, "count": count})).collect();
        let file = json!({"name": name, "contents": exported.epru});
        Ok(json!({"revision": self.revision(), "easyeda_pro_schematic": {"files": [file], "findings": findings}}))
    }
}

/// Round a nanometre length to EasyEDA units with two decimals.
fn units(nm: i64) -> f64 {
    (nm as f64 / UNIT_NM * 100.0).round() / 100.0
}

/// The nanometre length as a whole count of 0.01 EasyEDA units, rounded as [`units`] rounds it.
fn unit_steps(nm: i64) -> i64 {
    (nm as f64 / UNIT_NM * 100.0).round() as i64
}

/// Refuse a sheet whose pin contacts would move when converted to EasyEDA units.
///
/// A symbol is exported as a placement plus a symbol document whose pins sit at rounded offsets,
/// while a wire end or net port at that pin is rounded as one absolute point. When
/// `round(position) + round(offset)` differs from `round(position + offset)`, the exported wire
/// end lands 0.01 unit away from its pin and the contact is lost, so a pin that a wire end,
/// net label or power terminal touches is refused with its address. Pins nothing touches are
/// not checked.
fn contact_refusals(sheet: &Project, name: &str) -> Vec<String> {
    let Some([top_left, bottom_right]) = sheet.page().map(|page| page.corners()) else { return Vec::new() };
    let origin = [top_left.x_nm, bottom_right.y_nm];
    let mut touched: std::collections::BTreeSet<(i64, i64)> = std::collections::BTreeSet::new();
    for wire in sheet.wires() {
        touched.extend(sheet.wire_path(wire).iter().map(|at| (at.x_nm, at.y_nm)));
    }
    touched.extend(sheet.net_labels().iter().map(|label| (label.at.x_nm, label.at.y_nm)));
    let mut out = Vec::new();
    for symbol in sheet.symbols() {
        let power = symbol.definition.power_terminal().and_then(|terminal| symbol.unit_definition().pin_index(terminal));
        for (index, (pin, at)) in symbol.unit_definition().pins().iter().zip(symbol.pins()).enumerate() {
            if power != Some(index) && !touched.contains(&(at.x_nm, at.y_nm)) {
                continue;
            }
            let offset = posed(symbol, pin.offset);
            let sum = |position: i64, offset: i64, origin: i64| unit_steps(position - origin) + unit_steps(offset);
            if sum(symbol.position.x_nm, offset.x_nm, origin[0]) != unit_steps(at.x_nm - origin[0])
                || sum(symbol.position.y_nm, offset.y_nm, origin[1]) != unit_steps(at.y_nm - origin[1])
            {
                out.push(format!(
                    "sheet `{name}`: pin {} of a `{}` symbol is at coordinates that cannot keep its wire contact when converted to 0.01 EasyEDA units",
                    pin.number, symbol.definition.name
                ));
            }
        }
    }
    out
}

/// Refuse a sheet where rounding would put a net label or power port on a wire point it is not
/// on natively.
///
/// Both are written as net ports at their own rounded position, and the file carries geometry
/// alone, so a port that rounds onto a nearby wire endpoint or bend would read back as connected.
/// A port that sits exactly on a point of every wire that rounds to its position is unaffected.
fn port_refusals(sheet: &Project, name: &str) -> Vec<String> {
    let Some([top_left, bottom_right]) = sheet.page().map(|page| page.corners()) else { return Vec::new() };
    let origin = [top_left.x_nm, bottom_right.y_nm];
    let key = |at: Point| (unit_steps(at.x_nm - origin[0]), unit_steps(at.y_nm - origin[1]));
    // Every wire vertex by its exported position, with the index of its wire.
    let mut wires: BTreeMap<(i64, i64), Vec<(usize, Point)>> = BTreeMap::new();
    for (index, wire) in sheet.wires().iter().enumerate() {
        for at in sheet.wire_path(wire) {
            wires.entry(key(at)).or_default().push((index, at));
        }
    }
    let labels = sheet.net_labels().iter().map(|label| label.at);
    let power = sheet.symbols().iter().filter_map(|symbol| {
        let index = symbol.unit_definition().pin_index(symbol.definition.power_terminal()?)?;
        symbol.pins().get(index).copied()
    });
    labels
        .chain(power)
        .filter(|&port| wires.get(&key(port)).is_some_and(|points| points.iter().any(|&(wire, _)| !points.contains(&(wire, port)))))
        .map(|port| {
            let (x, y) = key(port);
            format!("sheet `{name}`: a net label or power port at ({x}, {y}) in 0.01 EasyEDA units would touch a wire it is not on after rounding")
        })
        .collect()
}

/// The exported positions of a sheet's wires, symbol pins and net ports, in 0.01 EasyEDA units,
/// rounded exactly as the writer rounds each.
struct Placed<'a> {
    /// Straight wire segments.
    segments: Vec<[(i64, i64); 2]>,
    /// Every pin with its placement, pin number and position.
    pins: Vec<(&'a SymbolPlacement, &'a str, (i64, i64))>,
    /// Net labels and power ports with the net name each carries.
    ports: Vec<(String, (i64, i64))>,
}

/// Where the writer puts the wires, pins and net ports of `sheet`; `None` without paper.
fn placed(sheet: &Project) -> Option<Placed<'_>> {
    let [top_left, bottom_right] = sheet.page().map(|page| page.corners())?;
    let origin = [top_left.x_nm, bottom_right.y_nm];
    let key = |at: Point| (unit_steps(at.x_nm - origin[0]), unit_steps(at.y_nm - origin[1]));
    let mut segments = Vec::new();
    for wire in sheet.wires() {
        segments.extend(sheet.wire_path(wire).windows(2).map(|pair| [key(pair[0]), key(pair[1])]));
    }
    let mut pins = Vec::new();
    let mut ports: Vec<(String, (i64, i64))> =
        sheet.net_labels().iter().map(|label| (sheet.resolved_net_name(&label.name).into_owned(), key(label.at))).collect();
    for symbol in sheet.symbols() {
        for pin in symbol.unit_definition().pins() {
            let offset = posed(symbol, pin.offset);
            let at = (
                unit_steps(symbol.position.x_nm - origin[0]) + unit_steps(offset.x_nm),
                unit_steps(symbol.position.y_nm - origin[1]) + unit_steps(offset.y_nm),
            );
            pins.push((symbol, pin.number.as_str(), at));
        }
        let Some(terminal) = symbol.definition.power_terminal() else { continue };
        let (Some(part), Some(index)) = (sheet.component(symbol), symbol.unit_definition().pin_index(terminal)) else { continue };
        if let Some(&at) = symbol.pins().get(index) {
            ports.push((sheet.resolved_net_name(&part.display_value()).into_owned(), key(at)));
        }
    }
    Some(Placed { segments, pins, ports })
}

/// Whether `at` lies on the straight segment from `a` to `b`, ends excluded.
fn inside([a, b]: [(i64, i64); 2], at: (i64, i64)) -> bool {
    let between = |v: i64, p: i64, q: i64| v > p.min(q) && v < p.max(q);
    (a.0 == b.0 && at.0 == a.0 && between(at.1, a.1, b.1)) || (a.1 == b.1 && at.1 == a.1 && between(at.0, a.0, b.0))
}

/// Refuse a sheet with a pin, net label or power port in the middle of a wire segment.
///
/// The importer joins a wire only at a segment end and leaves out a wire that runs through a pin
/// or port, so such a contact would not survive the round trip. A position that is also the end of
/// some segment is exempt, as the importer splits the other wires there.
fn interior_refusals(sheet: &Project, name: &str) -> Vec<String> {
    let Some(Placed { segments, pins, ports }) = placed(sheet) else { return Vec::new() };
    // A segment that rounds to one point is dropped by the import, so it ends nothing.
    let ends: BTreeSet<(i64, i64)> = segments.iter().filter(|[a, b]| a != b).flatten().copied().collect();
    let contacts: BTreeSet<(i64, i64)> = pins.iter().map(|pin| pin.2).chain(ports.iter().map(|port| port.1)).collect();
    contacts
        .into_iter()
        .filter(|at| !ends.contains(at) && segments.iter().any(|&segment| inside(segment, *at)))
        .map(|(x, y)| {
            format!(
                "sheet `{name}`: a pin, net label or power port at ({x}, {y}) in 0.01 EasyEDA units sits inside a wire segment, which the export cannot keep connected; end the wire there"
            )
        })
        .collect()
}

/// Refuse a sheet where a wire ends or bends in the middle of a wire on another net.
///
/// Such a wire is not joined natively, but the importer splits the wire it touches there, which
/// would connect the two. Wires already on one net are unaffected.
fn tee_refusals(sheet: &Project, name: &str) -> Vec<String> {
    let Some([top_left, bottom_right]) = sheet.page().map(|page| page.corners()) else { return Vec::new() };
    let origin = [top_left.x_nm, bottom_right.y_nm];
    let connectivity = sheet.connectivity();
    let mut segments = Vec::new();
    let mut vertices = Vec::new();
    for wire in sheet.wires() {
        let net = connectivity.net_index_of(wire.endpoints[0]);
        let path: Vec<(i64, i64)> =
            sheet.wire_path(wire).iter().map(|at| (unit_steps(at.x_nm - origin[0]), unit_steps(at.y_nm - origin[1]))).collect();
        segments.extend(path.windows(2).map(|pair| ([pair[0], pair[1]], net)));
        vertices.extend(path.into_iter().map(|at| (at, net)));
    }
    let tees: BTreeSet<(i64, i64)> = vertices
        .into_iter()
        .filter(|&(at, net)| segments.iter().any(|&(segment, other)| (net.is_none() || net != other) && inside(segment, at)))
        .map(|(at, _)| at)
        .collect();
    tees.into_iter()
        .map(|(x, y)| {
            format!(
                "sheet `{name}`: a wire ends or bends at ({x}, {y}) in 0.01 EasyEDA units in the middle of a wire it is not connected to, and the import would join them"
            )
        })
        .collect()
}

/// A point of the exported drawing, or a net name that joins every port carrying it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    At(usize, (i64, i64)),
    Name(String),
}

/// Disjoint sets of [`Node`]s.
#[derive(Default)]
struct Joined {
    index: BTreeMap<Node, usize>,
    parent: Vec<usize>,
}

impl Joined {
    /// The representative of the set holding `node`, adding it as its own set when new.
    fn root(&mut self, node: Node) -> usize {
        let next = self.parent.len();
        let mut at = *self.index.entry(node).or_insert(next);
        if at == next {
            self.parent.push(next);
        }
        while self.parent[at] != at {
            self.parent[at] = self.parent[self.parent[at]];
            at = self.parent[at];
        }
        at
    }

    /// Merge the sets holding `a` and `b`.
    fn join(&mut self, a: Node, b: Node) {
        let (a, b) = (self.root(a), self.root(b));
        self.parent[a] = b;
    }
}

/// The sheet and position of every appearance of each part terminal, by component and pin number.
type Appearances<'a> = BTreeMap<(u64, &'a str), Vec<(usize, (i64, i64))>>;

/// Refuse a multi-unit part whose shared terminal the export would split.
///
/// Each placed unit is written as its own component, so the same pin number on two units is one
/// net natively but joined in the file only by wires and net ports. When any of those appearances
/// touches something and they are not all connected that way, the export is refused.
fn shared_terminal_refusals(sheets: &[(Project, String)]) -> Vec<String> {
    let mut joined = Joined::default();
    // Every appearance of each part terminal, and how many things sit at each position.
    let mut appearances: Appearances<'_> = BTreeMap::new();
    let mut touching: BTreeMap<(usize, (i64, i64)), usize> = BTreeMap::new();
    for (index, (sheet, _)) in sheets.iter().enumerate() {
        let Some(Placed { segments, pins, ports }) = placed(sheet) else { continue };
        for &[a, b] in &segments {
            joined.join(Node::At(index, a), Node::At(index, b));
            for at in [a, b] {
                *touching.entry((index, at)).or_default() += 1;
                // The import splits a segment where another ends inside it. A tee between nets
                // is refused separately.
                for &other in segments.iter().filter(|&&other| a != b && inside(other, at)) {
                    joined.join(Node::At(index, at), Node::At(index, other[0]));
                }
            }
        }
        for (port, at) in ports {
            joined.join(Node::At(index, at), Node::Name(port));
            *touching.entry((index, at)).or_default() += 1;
        }
        for (symbol, number, at) in pins {
            appearances.entry((symbol.component, number)).or_default().push((index, at));
            *touching.entry((index, at)).or_default() += 1;
        }
    }
    let mut out = Vec::new();
    for ((_, number), places) in appearances {
        // More than the pin itself at its position means something is connected to it.
        if places.len() < 2 || !places.iter().any(|place| touching.get(place).is_some_and(|&count| count > 1)) {
            continue;
        }
        let roots: BTreeSet<usize> = places.iter().map(|&(sheet, at)| joined.root(Node::At(sheet, at))).collect();
        if roots.len() > 1 {
            out.push(format!(
                "sheet `{}`: pin {number} is shared between units of one part, and the export would split its net; connect every unit's pin {number} by wires or net labels",
                sheets[places[0].0].1
            ));
        }
    }
    out
}

/// Refuse a sheet with separate wire endpoints at one exported position.
///
/// Native wires join only by sharing an endpoint, but the exported `WIRE`/`LINE` records carry
/// geometry alone, so a free endpoint that merely coincides with another endpoint (or rounds to
/// its position) would read back as connected. Each such position is refused with its address;
/// explicitly shared endpoints and wires that only cross stay exportable. Positions are rounded
/// after subtracting the page origin, exactly as the writer does.
fn endpoint_refusals(sheet: &Project, name: &str) -> Vec<String> {
    let Some([top_left, bottom_right]) = sheet.page().map(|page| page.corners()) else { return Vec::new() };
    let origin = [top_left.x_nm, bottom_right.y_nm];
    let mut at: BTreeMap<(i64, i64), Vec<WireEndpoint>> = BTreeMap::new();
    for wire in sheet.wires() {
        for endpoint in wire.endpoints {
            let Some(point) = sheet.endpoint_position(endpoint) else { continue };
            let ends = at.entry((unit_steps(point.x_nm - origin[0]), unit_steps(point.y_nm - origin[1]))).or_default();
            if !ends.contains(&endpoint) {
                ends.push(endpoint);
            }
        }
    }
    at.into_iter()
        .filter(|(_, ends)| ends.len() > 1 && ends.iter().any(|end| matches!(end, WireEndpoint::Junction(_))))
        .map(|((x, y), ends)| {
            format!(
                "sheet `{name}`: {} wire endpoints coincide at ({x}, {y}) in 0.01 EasyEDA units without being joined, which the export cannot tell apart from a connection",
                ends.len()
            )
        })
        .collect()
}

/// Exported pin positions, each with the net (if any) and address of every pin there.
type PinsByPosition = BTreeMap<(i64, i64), Vec<(Option<usize>, String)>>;

/// Refuse a sheet whose symbol pins would coincide at one exported position without being on one
/// native net.
///
/// The writer places each pin at `round(position - origin) + round(offset)` in 0.01 EasyEDA units
/// and the file carries geometry alone, so two ordinary pins at one exported position read back
/// as joined even when nothing connects them here. Pins that are already on one native net stay
/// exportable. Each offending position is refused with its address.
fn coincident_pin_refusals(sheet: &Project, name: &str) -> Vec<String> {
    let Some([top_left, bottom_right]) = sheet.page().map(|page| page.corners()) else { return Vec::new() };
    let origin = [top_left.x_nm, bottom_right.y_nm];
    let connectivity = sheet.connectivity();
    // Each entry holds the pin's native net (or its own identity when unconnected).
    let mut at: PinsByPosition = BTreeMap::new();
    for symbol in sheet.symbols() {
        for pin in symbol.unit_definition().pins() {
            let offset = posed(symbol, pin.offset);
            let key = (
                unit_steps(symbol.position.x_nm - origin[0]) + unit_steps(offset.x_nm),
                unit_steps(symbol.position.y_nm - origin[1]) + unit_steps(offset.y_nm),
            );
            let net = Terminal::from_number(symbol.ordinal, symbol.unit_definition(), &pin.number)
                .and_then(|terminal| connectivity.net_index_for(terminal));
            at.entry(key).or_default().push((net, format!("pin {} of a `{}` symbol", pin.number, symbol.definition.name)));
        }
    }
    at.into_iter()
        .filter(|(_, pins)| pins.len() > 1 && pins.iter().any(|(net, _)| net.is_none() || *net != pins[0].0))
        .map(|((x, y), pins)| {
            let names: Vec<&str> = pins.iter().map(|(_, text)| text.as_str()).collect();
            format!(
                "sheet `{name}`: {} coincide at ({x}, {y}) in 0.01 EasyEDA units without being on one net, which the export cannot tell apart from a connection",
                names.join(", ")
            )
        })
        .collect()
}

/// Derive a stable 16-hex-character document or row identifier from a seed.
fn uid(seed: &str) -> String {
    let digest = Sha256::digest(seed.as_bytes());
    digest[..8].iter().fold(String::with_capacity(16), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// Appends append-only records with one increasing ticket across the whole file.
struct Rows {
    text: String,
    ticket: u64,
    /// Set once the text reached [`MAX_EXPORT_BYTES`]; later records are dropped, not built.
    full: bool,
}

impl Rows {
    /// Start a document; `uuid` is its identifier.
    fn head(&mut self, doc_type: &str, uuid: &str) {
        if self.full {
            return;
        }
        self.ticket += 1;
        let body = json!({"docType":doc_type,"client":uid("client"),"uuid":uuid,"updateTime":0,"version":"1","editVersion":EDITOR_VERSION});
        let _ = writeln!(self.text, "{}||{body}|", json!({"type":"DOCHEAD","ticket":self.ticket}));
    }

    /// Append one record of the current document.
    fn row(&mut self, kind: &str, id: &str, body: Value) {
        if self.full {
            return;
        }
        self.ticket += 1;
        let _ = writeln!(self.text, "{}||{body}|", json!({"type":kind,"ticket":self.ticket,"id":id}));
        self.full = self.text.len() > MAX_EXPORT_BYTES;
    }
}

/// Identity of a drawn library symbol: the pose is baked into its drawing.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SymbolKey {
    library: String,
    id: String,
    /// The pinned library revision: two placements of one id can carry different drawings.
    revision: u32,
    unit: String,
    turns: u8,
    mirrored: bool,
}

/// A library symbol document waiting to be written, with its placed instance's drawing source.
struct SymbolDoc<'a> {
    uuid: String,
    device: String,
    placement: &'a SymbolPlacement,
}

/// Convert every sheet of `project` to EasyEDA Pro rows.
///
/// Refuses the whole export, listing each reason, when a sheet has no paper or contains buses,
/// bus entries, bus-style net labels or hierarchy, when a touched pin's contact would move by
/// rounding to EasyEDA units, when rounding would put a net label or power port onto a wire, when
/// a pin or port sits inside a wire segment, when a wire ends in the middle of a wire on another
/// net, when a shared terminal of a multi-unit part would be
/// split, when
/// a wire has coincident but unjoined endpoints, or when a local
/// label shares its name with a label or power symbol on another sheet. The active sheet has no effect.
pub fn export_schematic(project: &Project, title: &str) -> Result<Exported, ExportError> {
    let targets: Vec<(SheetTarget, String)> = project.sheets().map(|sheet| (sheet.target, sheet.name.to_owned())).collect();
    let sheets: Vec<(Project, String)> = targets.into_iter().filter_map(|(target, name)| Some((project.for_sheet(target)?, name))).collect();
    let mut refusals = Vec::new();
    for (sheet, name) in &sheets {
        if sheet.page().is_none() {
            refusals.push(format!("sheet `{name}` has no paper"));
        }
        refusals.extend(contact_refusals(sheet, name));
        refusals.extend(endpoint_refusals(sheet, name));
        refusals.extend(port_refusals(sheet, name));
        refusals.extend(interior_refusals(sheet, name));
        refusals.extend(tee_refusals(sheet, name));
        refusals.extend(coincident_pin_refusals(sheet, name));
        if !sheet.buses().is_empty() || !sheet.bus_entries().is_empty() {
            refusals.push(format!("sheet `{name}` has buses"));
        }
        if sheet.net_labels().iter().any(|label| !label.style.contact()) {
            refusals.push(format!("sheet `{name}` has bus labels"));
        }
        if !sheet.sheet_symbols().is_empty() || !sheet.hierarchical_labels().is_empty() {
            refusals.push(format!("sheet `{name}` has hierarchical sheets or ports"));
        }
    }
    refusals.extend(label_scope_refusals(&sheets));
    refusals.extend(shared_terminal_refusals(&sheets));
    if !refusals.is_empty() {
        return Err(ExportError::Refused(refusals));
    }
    let mut report = Report::default();
    let mut symbols: BTreeMap<SymbolKey, SymbolDoc<'_>> = BTreeMap::new();
    for (sheet, _) in &sheets {
        for symbol in sheet.symbols() {
            let key = symbol_key(symbol);
            symbols.entry(key.clone()).or_insert_with(|| SymbolDoc {
                uuid: uid(&format!("symbol:{key:?}")),
                device: uid(&format!("device:{key:?}")),
                placement: symbol,
            });
        }
    }
    let schematic = uid(&format!("sch:{title}"));
    let net_port = uid("net-port-symbol");
    let net_device = uid("net-port-device");
    let mut rows = Rows { text: String::new(), ticket: 0, full: false };
    rows.head("SCH", &schematic);
    rows.row("META", "META", json!({"title":title,"source":"","board":"","zIndex":null}));
    for (index, (sheet, name)) in sheets.iter().enumerate() {
        write_page(&mut rows, &mut report, sheet, name, index, &schematic, &symbols, (&net_port, &net_device));
    }
    for doc in symbols.values() {
        write_symbol(&mut rows, &mut report, doc);
    }
    write_net_port(&mut rows, &net_port, &net_device);
    if rows.full {
        return Err(ExportError::Archive(format!("EasyEDA export exceeds {} MiB", MAX_EXPORT_BYTES >> 20)));
    }
    Ok(Exported { epru: rows.text, report })
}

/// The library identity and pose that decide one exported symbol document.
fn symbol_key(symbol: &SymbolPlacement) -> SymbolKey {
    SymbolKey {
        library: symbol.definition.library.clone(),
        id: symbol.definition.id.clone(),
        revision: symbol.definition.revision,
        unit: symbol.unit_definition().unit_id().to_owned(),
        turns: symbol.turns(),
        mirrored: symbol.is_mirrored(),
    }
}

/// A point of a symbol drawing in the placed pose, relative to the symbol anchor.
fn posed(symbol: &SymbolPlacement, at: Point) -> Point {
    let (x_nm, y_nm) = place(at.x_nm, at.y_nm, symbol.turns(), symbol.is_mirrored());
    Point { x_nm, y_nm }
}

/// Page-relative coordinates: the origin is the sheet's bottom-left corner and Y grows downward,
/// so every point of the page has a non-positive Y.
fn on_page(origin: [i64; 2], at: Point) -> (f64, f64) {
    (units(at.x_nm - origin[0]), units(at.y_nm - origin[1]))
}

/// The EasyEDA alignment name for a native text anchor.
fn align(anchor: TextAlign) -> &'static str {
    match anchor {
        TextAlign::Start => "LEFT_BOTTOM",
        TextAlign::Middle => "CENTER_BOTTOM",
        TextAlign::End => "RIGHT_BOTTOM",
    }
}

/// An `ATTR` record body for a page-level element.
fn page_attr(parent: &str, key: &str, value: &str, at: Option<(f64, f64)>, z: u32, visible: bool) -> Value {
    let (x, y) = at.map_or((None, None), |(x, y)| (Some(x), Some(y)));
    let align = if at.is_some() { json!("LEFT_BOTTOM") } else { Value::Null };
    let shown = if visible { json!(true) } else { Value::Null };
    json!({"x":x,"y":y,"rotation":0,"color":null,"fontFamily":null,"fontSize":null,"fontWeight":null,"italic":null,"underline":null,
        "align":align,"value":value,"keyVisible":null,"valueVisible":shown,
        "key":key,"fillColor":null,"parentId":parent,"zIndex":z,"locked":false})
}

/// Advance and return a page-wide stacking order.
fn bump(z: &mut u32) -> u32 {
    *z += 1;
    *z
}

/// Write one sheet as an `SCH_PAGE` document.
#[allow(clippy::too_many_arguments)]
fn write_page(
    rows: &mut Rows,
    report: &mut Report,
    sheet: &Project,
    name: &str,
    index: usize,
    schematic: &str,
    symbols: &BTreeMap<SymbolKey, SymbolDoc<'_>>,
    (net_port, net_device): (&str, &str),
) {
    let page = sheet.page().map(|page| page.corners());
    let origin = page.map_or([0, 0], |[top_left, bottom_right]| [top_left.x_nm, bottom_right.y_nm]);
    let doc = uid(&format!("page:{index}:{name}"));
    rows.head("SCH_PAGE", &doc);
    rows.row("META", "META", json!({"title":name,"schematic":schematic,"source":"","zIndex":index + 1}));
    rows.row("CANVAS", "CANVAS", json!({"originX":0,"originY":0}));
    let mut z = 0u32;
    for (n, symbol) in sheet.symbols().iter().enumerate() {
        let Some(entry) = symbols.get(&symbol_key(symbol)) else { continue };
        let id = uid(&format!("{doc}:component:{n}"));
        let (x, y) = on_page(origin, symbol.position);
        let part = format!("{}.{}", symbol.definition.name, symbol.unit_index + 1);
        rows.row("COMPONENT", &id, json!({"partId":part,"x":x,"y":y,"rotation":0,"isMirror":false,"attrs":{},"zIndex":bump(&mut z),"locked":false}));
        let part_instance = sheet.component(symbol);
        let reference =
            part_instance.map_or_else(|| format!("{}?", symbol.definition.reference_prefix), |part| symbol.display_reference(part.reference()));
        let value = part_instance.map(|part| part.display_value().into_owned()).unwrap_or_default();
        let flags = part_instance.map(|part| part.metadata.attributes.clone()).unwrap_or_default();
        let yes_unless = |excluded: bool| if excluded { "no" } else { "yes" };
        if flags.do_not_populate {
            report.note("do-not-populate marks");
        }
        let attrs = [
            ("Symbol", entry.uuid.as_str(), None, false),
            ("Device", entry.device.as_str(), None, false),
            ("Designator", reference.as_str(), Some((x, y - 10.0)), true),
            ("Name", value.as_str(), None, false),
            ("Add into BOM", yes_unless(flags.exclude_from_bom), None, false),
            ("Convert to PCB", yes_unless(flags.exclude_from_board), None, false),
        ];
        for (k, (key, text, at, visible)) in attrs.into_iter().enumerate() {
            let attr = uid(&format!("{id}:attr:{k}"));
            rows.row("ATTR", &attr, page_attr(&id, key, text, at, bump(&mut z), visible));
        }
        if part_instance.is_some_and(|part| !part.no_connects.is_empty()) {
            report.note("no-connect markers on symbol pins");
        }
        if !symbol.field_layout.is_empty() {
            report.note("custom symbol field layouts (designator placed by default)");
        }
    }
    if !sheet.no_connect_ends.is_empty() {
        report.note("no-connect markers on wire ends");
    }
    for (n, wire) in sheet.wires().iter().enumerate() {
        let path = sheet.wire_path(wire);
        if path.len() < 2 {
            continue;
        }
        let group = uid(&format!("{doc}:wire:{n}"));
        rows.row("WIRE", &group, json!({"zIndex":bump(&mut z)}));
        for (s, pair) in path.windows(2).enumerate() {
            let ((x1, y1), (x2, y2)) = (on_page(origin, pair[0]), on_page(origin, pair[1]));
            let line = uid(&format!("{doc}:wire:{n}:{s}"));
            rows.row(
                "LINE",
                &line,
                json!({"fillColor":null,"fillStyle":null,"strokeColor":null,"strokeStyle":null,"strokeWidth":null,"startX":x1,"startY":y1,"endX":x2,"endY":y2,"lineGroup":group}),
            );
        }
        let attr = uid(&format!("{doc}:wire:{n}:net"));
        let start = path.first().map(|&at| on_page(origin, at));
        rows.row("ATTR", &attr, page_attr(&group, "NET", "", start, bump(&mut z), false));
    }
    for (n, label) in sheet.net_labels().iter().enumerate() {
        let name = sheet.resolved_net_name(&label.name).into_owned();
        write_net_port_component(
            rows,
            &format!("{doc}:label:{n}"),
            on_page(origin, label.at),
            label.rotation,
            &name,
            (net_port, net_device),
            bump(&mut z),
        );
        if !label.style.global() {
            report.note("local net labels (exported as project-wide net ports; names are unique to their sheet)");
        }
    }
    for (n, symbol) in sheet.symbols().iter().enumerate() {
        // A power symbol joins its net by name everywhere: say so with a net port at its terminal.
        let Some(terminal) = symbol.definition.power_terminal() else { continue };
        let (Some(part), Some(index)) = (sheet.component(symbol), symbol.unit_definition().pin_index(terminal)) else { continue };
        let name = sheet.resolved_net_name(&part.display_value()).into_owned();
        let at = on_page(origin, symbol.pins()[index]);
        write_net_port_component(rows, &format!("{doc}:power:{n}"), at, 0, &name, (net_port, net_device), bump(&mut z));
        report.note("power symbols (a net port with the power net's name is added at the terminal)");
    }
    for (n, text) in sheet.texts().iter().enumerate() {
        let text = text.resolved(sheet);
        let (x, y) = on_page(origin, text.at);
        let id = uid(&format!("{doc}:text:{n}"));
        rows.row(
            "TEXT",
            &id,
            json!({"groupId":"","locked":false,"zIndex":bump(&mut z),"x":x,"y":y,"rotation":text.rotation,"value":text.text,"color":null,"fillColor":null,
                "fontFamily":null,"fontSize":units(text.height_nm),"strikeout":null,"underline":false,"italic":false,"fontWeight":false,"align":align(text.align),"version":"2.0"}),
        );
    }
    if !sheet.graphics().is_empty() {
        report.note("sheet drawings (lines and rectangles)");
    }
    if sheet.junctions().next().is_some() {
        report.note("junction dots (wires meet at shared endpoints)");
    }
    report.note("sheet frame and title block");
}

/// Write one placed net-port component that joins every net port of the same name.
#[allow(clippy::too_many_arguments)]
fn write_net_port_component(rows: &mut Rows, seed: &str, at: (f64, f64), rotation: u16, name: &str, (net_port, net_device): (&str, &str), z: u32) {
    let id = uid(seed);
    let (x, y) = at;
    rows.row(
        "COMPONENT",
        &id,
        json!({"partId":"NetPort.1","x":x,"y":y,"rotation":rotation % 360,"isMirror":false,"attrs":{},"zIndex":z,"locked":false}),
    );
    for (k, (key, value, at)) in
        [("Symbol", net_port.to_owned(), None), ("Device", net_device.to_owned(), None), ("Global Net Name", name.to_owned(), Some((x, y)))]
            .into_iter()
            .enumerate()
    {
        let attr = uid(&format!("{id}:attr:{k}"));
        rows.row("ATTR", &attr, page_attr(&id, key, &value, at, z + 1 + k as u32, at.is_some()));
    }
}

/// Refuse a local label whose name is also used on another sheet, by a label or by a power
/// symbol (which joins its net by name everywhere): EasyEDA net ports join by name across the
/// whole project, so exporting it would silently merge nets that are separate here. Names shared
/// only by global labels and power symbols stay valid.
fn label_scope_refusals(sheets: &[(Project, String)]) -> Vec<String> {
    let mut by_name: BTreeMap<String, Vec<(usize, bool)>> = BTreeMap::new();
    for (index, (sheet, _)) in sheets.iter().enumerate() {
        for label in sheet.net_labels() {
            by_name.entry(sheet.resolved_net_name(&label.name).into_owned()).or_default().push((index, !label.style.global()));
        }
        for symbol in sheet.symbols() {
            let Some(terminal) = symbol.definition.power_terminal() else { continue };
            let (Some(part), Some(_)) = (sheet.component(symbol), symbol.unit_definition().pin_index(terminal)) else { continue };
            by_name.entry(sheet.resolved_net_name(&part.display_value()).into_owned()).or_default().push((index, false));
        }
    }
    let mut out = Vec::new();
    for (name, uses) in by_name {
        for &(index, local) in &uses {
            if local && uses.iter().any(|&(other, _)| other != index) {
                let reason = format!("local label `{name}` on sheet `{}` has the same name as a label on another sheet", sheets[index].1);
                if !out.contains(&reason) {
                    out.push(reason);
                }
            }
        }
    }
    out
}

/// EasyEDA `Pin Type` text for a native electrical type.
fn pin_type(kind: ElectricalType) -> &'static str {
    match kind {
        ElectricalType::Input => "IN",
        ElectricalType::Output => "OUT",
        ElectricalType::Bidirectional | ElectricalType::TriState | ElectricalType::OpenCollector | ElectricalType::OpenEmitter => "BI",
        _ => "Undefined",
    }
}

/// EasyEDA pin rotation: the direction from the wire end toward the body, counterclockwise on
/// screen, so a pin whose body lies below its end turns 270 degrees.
fn pin_rotation(orientation: PinOrientation, turns: u8, mirrored: bool) -> u16 {
    let (dx, dy) = match orientation {
        PinOrientation::Right => (1, 0),
        PinOrientation::Down => (0, 1),
        PinOrientation::Left => (-1, 0),
        PinOrientation::Up => (0, -1),
    };
    let (x, y) = place(dx, dy, turns, mirrored);
    match (x.signum(), y.signum()) {
        (1, _) => 0,
        (_, -1) => 90,
        (-1, _) => 180,
        _ => 270,
    }
}

/// Write one library symbol and its device, drawn in the pose it was placed in.
///
/// Pin names, numbers, inversion bubbles and clock marks of an integrated pin appearance are not
/// drawn, and pin electrical types EasyEDA cannot tell apart are written as `BI` or `Undefined`:
/// each loss is counted in `report`.
fn write_symbol(rows: &mut Rows, report: &mut Report, doc: &SymbolDoc<'_>) {
    let symbol = doc.placement;
    let title = &symbol.definition.name;
    let part = format!("{title}.{}", symbol.unit_index + 1);
    let unit = symbol.unit_definition();
    rows.head("SYMBOL", &doc.uuid);
    rows.row("CANVAS", "CANVAS", json!({"originX":0,"originY":0}));
    let mut points: Vec<Point> = Vec::new();
    let mut n = 0u32;
    let e = |n: &mut u32| {
        *n += 1;
        format!("e{n}")
    };
    let mut shapes: Vec<(&'static str, Value)> = Vec::new();
    let line = |part: &str, z: u32, pts: &[Point], closed: bool| {
        json!({"partId":part,"groupId":"","locked":false,"zIndex":z,
            "points":pts.iter().map(|p| json!({"x":units(p.x_nm),"y":units(p.y_nm)})).collect::<Vec<_>>(),
            "closed":closed,"strokeColor":null,"strokeStyle":null,"fillColor":null,"strokeWidth":null,"fillStyle":null})
    };
    for shape in &unit.drawing {
        match shape {
            Shape::Line(a, b) => {
                let pts = [posed(symbol, *a), posed(symbol, *b)];
                points.extend(pts);
                shapes.push(("POLY", line(&part, n + 1, &pts, false)));
            }
            Shape::Polyline(path) => {
                let pts: Vec<Point> = path.iter().map(|p| posed(symbol, *p)).collect();
                points.extend(pts.iter().copied());
                shapes.push(("POLY", line(&part, n + 1, &pts, false)));
            }
            Shape::Rect(a, b) => {
                let (a, b) = (posed(symbol, *a), posed(symbol, *b));
                points.extend([a, b]);
                shapes.push((
                    "RECT",
                    json!({"partId":part,"groupId":"","locked":false,"zIndex":n + 1,"dotX1":units(a.x_nm),"dotY1":units(a.y_nm),"dotX2":units(b.x_nm),"dotY2":units(b.y_nm),
                        "radiusX":0,"radiusY":0,"rotation":0,"strokeColor":null,"strokeStyle":null,"fillColor":null,"strokeWidth":null,"fillStyle":null}),
                ));
            }
            Shape::Circle(center, radius) => {
                let c = posed(symbol, *center);
                points.extend([Point { x_nm: c.x_nm - radius, y_nm: c.y_nm - radius }, Point { x_nm: c.x_nm + radius, y_nm: c.y_nm + radius }]);
                shapes.push((
                    "CIRCLE",
                    json!({"partId":part,"groupId":"","locked":false,"zIndex":n + 1,"centerX":units(c.x_nm),"centerY":units(c.y_nm),"radius":units(*radius),
                        "strokeColor":null,"strokeStyle":null,"fillColor":null,"strokeWidth":null,"fillStyle":null}),
                ));
            }
            Shape::Text(at, text, anchor) => {
                let at = posed(symbol, *at);
                points.push(at);
                shapes.push((
                    "TEXT",
                    json!({"partId":part,"groupId":"","locked":false,"zIndex":n + 1,"x":units(at.x_nm),"y":units(at.y_nm),"rotation":0,"value":text,"color":null,
                        "fillColor":null,"fontFamily":null,"fontSize":null,"strikeout":null,"underline":null,"italic":null,"fontWeight":null,"align":align(*anchor),"version":"2.0"}),
                ));
            }
            Shape::Graphic(graphic) => {
                if let Geometry::Text { at, text, height_nm, rotation, align: anchor } =
                    &graphic.in_pose(symbol.turns(), symbol.is_mirrored()).geometry
                {
                    // The native pose already turned the anchor, angle and alignment together. Native
                    // angles run clockwise on screen, EasyEDA's counterclockwise.
                    let at = *at;
                    let rotation = (360 - u32::from(*rotation) % 360) % 360;
                    points.push(at);
                    shapes.push((
                        "TEXT",
                        json!({"partId":part,"groupId":"","locked":false,"zIndex":n + 1,"x":units(at.x_nm),"y":units(at.y_nm),"rotation":rotation,"value":text,"color":null,
                            "fillColor":null,"fontFamily":null,"fontSize":units(*height_nm),"strikeout":null,"underline":null,"italic":null,"fontWeight":null,
                            "align":align(*anchor),"version":"2.0"}),
                    ));
                    continue;
                }
                // Rectangles, circles and closed polylines are projected as open point lists.
                let closed = graphic.closed();
                for path in graphic.paths() {
                    let pts: Vec<Point> = path.iter().map(|p| posed(symbol, *p)).collect();
                    points.extend(pts.iter().copied());
                    let mut body = line(&part, n + 1, &pts, closed);
                    body["strokeWidth"] = json!(units(graphic.stroke_nm));
                    if graphic.fill == Fill::Solid {
                        body["fillStyle"] = json!("SOLID");
                    }
                    shapes.push(("POLY", body));
                }
            }
        }
        n += 1;
    }
    let bounds = points.iter().fold(None, |acc: Option<[i64; 4]>, p| {
        Some(acc.map_or([p.x_nm, p.y_nm, p.x_nm, p.y_nm], |b| [b[0].min(p.x_nm), b[1].min(p.y_nm), b[2].max(p.x_nm), b[3].max(p.y_nm)]))
    });
    let bbox = bounds.map_or([0.0; 4], |b| [units(b[0]), units(b[1]), units(b[2]), units(b[3])]);
    rows.row("PART", &part, json!({"BBOX":bbox,"title":part}));
    let prefix = format!("{}?", symbol.definition.reference_prefix);
    let name_attr = |z: u32, key: &str, value: &str| {
        json!({"partId":part,"groupId":"","locked":false,"zIndex":z,"parentId":"","key":key,"value":value,"keyVisible":false,"valueVisible":false,"x":null,"y":null,
            "rotation":0,"color":null,"fillColor":null,"fontFamily":null,"fontSize":null,"strikeout":false,"underline":false,"italic":false,"fontWeight":false,
            "align":"LEFT_BOTTOM","version":"2.0"})
    };
    rows.row("ATTR", &e(&mut n), name_attr(1, "Symbol", title));
    rows.row("ATTR", &e(&mut n), name_attr(2, "Designator", &prefix));
    for (kind, body) in shapes {
        rows.row(kind, &e(&mut n), body);
    }
    for pin in unit.pins() {
        if let Some(look) = &pin.appearance {
            if look.show_name || look.show_number {
                report.note("visible pin names and numbers of integrated pin appearances (pin text is written hidden)");
            }
            if look.style != crate::schematic::PinStyle::Line {
                report.note("pin inversion bubbles and clock marks");
            }
        }
        if !matches!(
            pin.electrical_type,
            ElectricalType::Input | ElectricalType::Output | ElectricalType::Bidirectional | ElectricalType::Unspecified
        ) {
            report.note("pin electrical types without an EasyEDA equivalent (tri-state, open collector and emitter are written as BI; passive, power and no-connect as Undefined)");
        }
        let at = posed(symbol, pin.offset);
        let (rotation, length) = pin
            .appearance
            .as_ref()
            .map_or((0, 0.0), |look| (pin_rotation(look.orientation, symbol.turns(), symbol.is_mirrored()), units(look.length_nm)));
        let pin_id = e(&mut n);
        rows.row(
            "PIN",
            &pin_id,
            json!({"partId":part,"groupId":"","locked":false,"zIndex":n,"display":true,"x":units(at.x_nm),"y":units(at.y_nm),"length":length,"rotation":rotation,
                "color":null,"pinShape":"NONE"}),
        );
        let name = pin.name.clone().unwrap_or_default();
        for (key, value) in [("Pin Name", name.as_str()), ("Pin Number", pin.number.as_str()), ("Pin Type", pin_type(pin.electrical_type))] {
            let mut body = name_attr(n, key, value);
            body["parentId"] = json!(pin_id);
            body["x"] = json!(units(at.x_nm));
            body["y"] = json!(units(at.y_nm));
            rows.row("ATTR", &e(&mut n), body);
        }
    }
    rows.row("META", "META", json!({"title":title,"description":"","tags":[],"docType":2,"source":""}));
    rows.head("DEVICE", &doc.device);
    rows.row(
        "META",
        "META",
        json!({"title":title,"tags":[],"source":"","images":[],"attributes":{"Symbol":doc.uuid,"Name":title,"Description":"","Designator":prefix}}),
    );
}

/// Write the shared net-port symbol (one zero-length pin) and its device.
fn write_net_port(rows: &mut Rows, symbol: &str, device: &str) {
    let part = "NetPort.1";
    rows.head("SYMBOL", symbol);
    rows.row("CANVAS", "CANVAS", json!({"originX":0,"originY":0}));
    rows.row("PART", part, json!({"BBOX":[0.0,-5.0,20.0,5.0],"title":part}));
    let attr = |z: u32, key: &str, value: &str, parent: &str| {
        json!({"partId":part,"groupId":"","locked":false,"zIndex":z,"parentId":parent,"key":key,"value":value,"keyVisible":false,"valueVisible":false,"x":0,"y":0,
            "rotation":0,"color":null,"fillColor":null,"fontFamily":null,"fontSize":null,"strikeout":false,"underline":false,"italic":false,"fontWeight":false,
            "align":"LEFT_BOTTOM","version":"2.0"})
    };
    rows.row("ATTR", "e1", attr(1, "Symbol", "NetPort", ""));
    rows.row(
        "POLY",
        "e2",
        json!({"partId":part,"groupId":"","locked":false,"zIndex":2,
        "points":[{"x":0,"y":0},{"x":5,"y":5},{"x":20,"y":5},{"x":20,"y":-5},{"x":5,"y":-5},{"x":0,"y":0}],
        "closed":false,"strokeColor":null,"strokeStyle":null,"fillColor":null,"strokeWidth":null,"fillStyle":null}),
    );
    rows.row("PIN", "e3", json!({"partId":part,"groupId":"","locked":false,"zIndex":3,"display":true,"x":0,"y":0,"length":0,"rotation":0,"color":null,"pinShape":"NONE"}));
    rows.row("ATTR", "e4", attr(4, "Pin Name", "", "e3"));
    rows.row("ATTR", "e5", attr(5, "Pin Number", "", "e3"));
    rows.row("ATTR", "e6", attr(6, "Pin Type", "IN", "e3"));
    rows.row("META", "META", json!({"title":"NetPort","description":"","tags":[],"docType":19,"source":""}));
    rows.head("DEVICE", device);
    rows.row(
        "META",
        "META",
        json!({"title":"NetPort","tags":[],"source":"","images":[],"attributes":{"Symbol":symbol,"Name":"NetPort","Description":""}}),
    );
}

/// Pack the row database into an `.epro2` archive with `project2.json`.
pub fn archive(title: &str, epru: &str) -> Result<Vec<u8>, ExportError> {
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};
    let fail = |error: &dyn std::fmt::Display| ExportError::Archive(format!("cannot write EasyEDA archive: {error}"));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let meta = json!({"title":title,"cbb_project":false,"editorVersion":EDITOR_VERSION,"introduction":"","description":"","custom_tags":""});
    writer.start_file("project2.json", options).map_err(|e| fail(&e))?;
    writer.write_all(meta.to_string().as_bytes()).map_err(|e| fail(&e))?;
    writer.start_file(format!("{title}.epru"), options).map_err(|e| fail(&e))?;
    writer.write_all(epru.as_bytes()).map_err(|e| fail(&e))?;
    Ok(writer.finish().map_err(|e| fail(&e))?.into_inner())
}
