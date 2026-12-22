//! Read-only net membership for a single integer-grid schematic sheet.
//!
//! Only explicit wire vertices and electrical pin ends participate. This is not a
//! general schematic importer; unsupported connectivity is an error, not a partial netlist.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::fmt;
use std::io::BufRead;
use std::ops::Bound::Excluded;

use crate::framing::{Dialect, FrameError, Limits, Record, Records};
use crate::values::decode_integer;

mod conversion;
pub use conversion::{ConversionSheet, Part, TerminalPin, read_conversion_sheet};

const MAX_RECORDS: usize = 100_000;
const MAX_VERTICES: usize = 200_000;
const MAX_WIRE_VERTICES: usize = 4_096;
const MAX_IDENTIFIER_BYTES: usize = 128;
const PASSIVE_PIN_TYPE: i64 = 4;
const HIDDEN_PIN_FLAG: u8 = 0x04;

type Point = (i64, i64);

/// A pin's identity within the sheet. Ordering is lexicographic by designator, then pin number.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct PinRef {
    /// Component reference designator (for example, `R3`).
    pub designator: String,
    /// Pin number, kept as text rather than interpreted as a number.
    pub number: String,
}

/// The net names and their complete, sorted pin membership. Names keep their case; no two differ only by case.
pub type NetMembership = BTreeMap<String, Vec<PinRef>>;

/// Why a netlist could not be read. No partial netlist is returned on error.
#[derive(Debug)]
pub enum NetReadError {
    /// An I/O or framing failure from the underlying reader.
    Frame(FrameError),
    /// Input outside the supported single-sheet connectivity subset.
    Sheet {
        /// The 1-based source line associated with the failure.
        line: u64,
        /// What was malformed, unsupported, or exceeded a reader limit.
        reason: &'static str,
    },
}

impl fmt::Display for NetReadError {
    /// Report the failure without quoting arbitrary input bytes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frame(error) => write!(f, "{error}"),
            Self::Sheet { line, reason } => write!(f, "schematic line {line}: {reason}"),
        }
    }
}

impl std::error::Error for NetReadError {
    /// Retain the underlying frame or I/O error for callers that need it.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Frame(error) => Some(error),
            Self::Sheet { .. } => None,
        }
    }
}

fn sheet_error(line: u64, reason: &'static str) -> NetReadError {
    NetReadError::Sheet { line, reason }
}

/// Read a schematic's point-to-point net membership without creating or saving a project.
///
/// Supports integer-grid, passive, visible numbered pins on single-unit unmirrored standard
/// components attached to wire ends, shared wire ends or junction-marked vertices, and power names
/// attached at a vertex. Refuses unsupported record kinds, fractional coordinates or pin lengths,
/// unverified component or pin attributes, ambiguous geometry, duplicate pin identities,
/// disconnected groups whose net names are equal or differ only by ASCII case, and nets with fewer
/// than two pins. The sheet is limited to 100,000 data records and 200,000 wire vertices, in
/// addition to the underlying framing limits. No physical-unit conversion is performed.
pub fn read_schematic_nets(input: impl BufRead) -> Result<NetMembership, NetReadError> {
    let mut records = Records::new(input, Dialect::new().with_kind_property("RECORD"), Limits::default());
    let header = records.next().ok_or_else(|| sheet_error(1, "missing header"))?.map_err(NetReadError::Frame)?;
    if header.kind().is_some() || required(&header, "HEADER")?.is_empty() {
        return Err(sheet_error(header.line(), "expected a header before data records"));
    }
    let mut sheet = Sheet::default();
    for (index, record) in records.enumerate() {
        let record = record.map_err(NetReadError::Frame)?;
        if index >= MAX_RECORDS {
            return Err(sheet_error(record.line(), "data record limit exceeded"));
        }
        sheet.add(index, &record)?;
    }
    sheet.finish()
}

#[derive(Default)]
struct Sheet {
    parts: BTreeSet<usize>,
    designators: BTreeMap<usize, (u64, String)>,
    pins: Vec<Pin>,
    wires: Vec<(u64, Vec<Point>)>,
    vertex_count: usize,
    junctions: BTreeMap<Point, u64>,
    power: Vec<(u64, Point, String)>,
}

struct Pin {
    line: u64,
    part: usize,
    number: String,
    end: Point,
}

impl Sheet {
    /// Collect connectivity-bearing records, keeping source positions for deferred resolution.
    fn add(&mut self, index: usize, record: &Record) -> Result<(), NetReadError> {
        let line = record.line();
        match record.kind() {
            Some(b"1") => {
                part(record, 2)?;
                self.parts.insert(index);
            }
            Some(b"2") => self.pins.push(pin(record, false)?),
            Some(b"17") => self.power.push((line, location(record)?, identifier(record, "TEXT")?)),
            Some(b"27") => {
                let vertices = wire(record, MAX_VERTICES - self.vertex_count, "wire vertex count is outside the reader limits")?;
                self.vertex_count += vertices.len();
                self.wires.push((line, vertices));
            }
            Some(b"29") => {
                self.junctions.insert(location(record)?, line);
            }
            Some(b"34") => {
                let part = owner(record)?;
                let designator = identifier(record, "TEXT")?;
                if self.designators.insert(part, (line, designator)).is_some() {
                    return Err(sheet_error(line, "component has more than one designator"));
                }
            }
            // Sheet metadata, graphical primitives, parameters, model metadata and probes.
            Some(b"5" | b"6" | b"12" | b"13" | b"31" | b"41" | b"44" | b"45" | b"46" | b"47" | b"48" | b"210") => {}
            _ => return Err(sheet_error(line, "unsupported or missing record kind")),
        }
        Ok(())
    }

    /// Validate ownership, resolve wire groups and assign unique, deterministic net names.
    fn finish(self) -> Result<NetMembership, NetReadError> {
        let mut labels = BTreeSet::new();
        for (part, (line, designator)) in &self.designators {
            if !self.parts.contains(part) || !labels.insert(designator) {
                return Err(sheet_error(*line, "designator is duplicated or does not belong to a component"));
            }
        }
        let (contacts, mut groups) = wire_groups(&self.wires, &self.junctions)?;
        let mut nets: BTreeMap<usize, (Vec<PinRef>, Option<String>)> = BTreeMap::new();
        for (wire, _) in self.wires.iter().enumerate() {
            nets.entry(groups.root(wire)).or_default();
        }
        let mut seen = BTreeSet::new();
        for pin in self.pins {
            let (_, designator) = self.designators.get(&pin.part).ok_or_else(|| sheet_error(pin.line, "pin has no named component"))?;
            let reference = PinRef { designator: designator.clone(), number: pin.number };
            if !seen.insert(reference.clone()) {
                return Err(sheet_error(pin.line, "duplicate pin identity"));
            }
            let group = terminal_group(&contacts, &mut groups, pin.end, pin.line, true)?;
            nets.entry(group).or_default().0.push(reference);
        }
        for (line, point, name) in self.power {
            let group = terminal_group(&contacts, &mut groups, point, line, false)?;
            let (_, current_name) = nets.entry(group).or_default();
            if current_name.as_ref().is_some_and(|current| *current != name) {
                return Err(sheet_error(line, "connected power markers disagree on the net name"));
            }
            *current_name = Some(name);
        }
        let mut membership = BTreeMap::new();
        let mut folded = BTreeSet::new();
        for (group, (mut pins, name)) in nets {
            let line = self.wires[group].0;
            pins.sort_unstable();
            let [first, _, ..] = pins.as_slice() else {
                return Err(sheet_error(line, "each wire group must contain at least two pins"));
            };
            if name.is_none() && pins.get(1).is_some_and(|other| first.designator == other.designator) {
                return Err(sheet_error(line, "automatic naming for multiple pins on the first component is unsupported"));
            }
            let name = name.unwrap_or_else(|| format!("Net{}_{}", first.designator, first.number));
            let folded_name = name.to_ascii_lowercase();
            if membership.insert(name, pins).is_some() {
                return Err(sheet_error(line, "disconnected wire groups have the same net name"));
            }
            // Whether names that differ only by letter case merge is not established, so neither answer is guessed.
            if !folded.insert(folded_name) {
                return Err(sheet_error(line, "disconnected wire groups have net names that differ only by case"));
            }
        }
        Ok(membership)
    }
}

/// Read one unambiguous property from a record.
fn required<'a>(record: &'a Record, name: &str) -> Result<&'a [u8], NetReadError> {
    let mut values = record.properties().iter().filter(|p| p.name().eq_ignore_ascii_case(name.as_bytes()));
    match (values.next(), values.next()) {
        (Some(value), None) => Ok(value.value()),
        _ => Err(sheet_error(record.line(), "missing or repeated required property")),
    }
}

/// Read an optional property from a record, refusing duplicates.
fn optional<'a>(record: &'a Record, name: &str) -> Result<Option<&'a [u8]>, NetReadError> {
    let mut values = record.properties().iter().filter(|p| p.name().eq_ignore_ascii_case(name.as_bytes()));
    match (values.next(), values.next()) {
        (None, _) => Ok(None),
        (Some(value), None) => Ok(Some(value.value())),
        (Some(_), Some(_)) => Err(sheet_error(record.line(), "repeated property")),
    }
}

/// Read the shared number grammar without accepting fractional coordinates in this slice.
fn integer(record: &Record, name: &str) -> Result<i64, NetReadError> {
    decode_integer(required(record, name)?).map_err(|_| sheet_error(record.line(), "expected a whole number in range"))
}

/// Read an optional whole number from a record, refusing duplicates and non-integers.
fn optional_integer(record: &Record, name: &str) -> Result<Option<i64>, NetReadError> {
    optional(record, name)?.map(|v| decode_integer(v).map_err(|_| sheet_error(record.line(), "expected a whole number in range"))).transpose()
}

/// Refuse fractional coordinate properties on integer-grid records.
fn reject_fractional_location(record: &Record) -> Result<(), NetReadError> {
    if record.property("LOCATION.X_FRAC").is_some() || record.property("LOCATION.Y_FRAC").is_some() {
        return Err(sheet_error(record.line(), "fractional coordinates are unsupported"));
    }
    Ok(())
}

/// Keep only bounded ASCII identifiers; richer encodings are not interpreted by this reader.
fn identifier(record: &Record, name: &str) -> Result<String, NetReadError> {
    let bytes = required(record, name)?;
    if bytes.is_empty() || bytes.len() > MAX_IDENTIFIER_BYTES || !bytes.iter().all(u8::is_ascii_graphic) {
        return Err(sheet_error(record.line(), "expected a bounded ASCII identifier"));
    }
    Ok(bytes.iter().copied().map(char::from).collect())
}

/// Read a nonnegative data-record index (the file header does not count).
fn owner(record: &Record) -> Result<usize, NetReadError> {
    usize::try_from(integer(record, "OWNERINDEX")?).map_err(|_| sheet_error(record.line(), "invalid component index"))
}

/// Read an integer-grid point without applying a scale or a part-body transform.
fn location(record: &Record) -> Result<Point, NetReadError> {
    reject_fractional_location(record)?;
    Ok((integer(record, "LOCATION.X")?, integer(record, "LOCATION.Y")?))
}

/// Validate that a component stays within the verified single-unit, unmirrored, standard subset.
fn part(record: &Record, max_orientation: i64) -> Result<(), NetReadError> {
    let line = record.line();
    reject_fractional_location(record)?;
    if integer(record, "PARTCOUNT")? != 2
        || integer(record, "CURRENTPARTID")? != 1
        || integer(record, "DISPLAYMODECOUNT")? != 1
        || optional_integer(record, "DISPLAYMODE")?.unwrap_or(0) != 0
    {
        return Err(sheet_error(line, "only single-unit, single-display parts are supported"));
    }
    if optional(record, "ISMIRRORED")?.is_some_and(|value| !value.eq_ignore_ascii_case(b"F") && !value.eq_ignore_ascii_case(b"FALSE")) {
        return Err(sheet_error(line, "mirrored components are unsupported"));
    }
    if !(0..=max_orientation).contains(&optional_integer(record, "ORIENTATION")?.unwrap_or(0)) {
        return Err(sheet_error(line, "component orientation is outside the verified subset"));
    }
    if optional_integer(record, "COMPONENTKIND")?.unwrap_or(0) != 0 {
        return Err(sheet_error(line, "only standard component kinds are supported"));
    }
    Ok(())
}

/// Work from the already-rotated sheet position and direction, not the symbol's body position.
fn pin(record: &Record, conversion: bool) -> Result<Pin, NetReadError> {
    let line = record.line();
    let (x, y) = location(record)?;
    if record.property("PINLENGTH_FRAC").is_some() {
        return Err(sheet_error(line, "fractional pin length is unsupported"));
    }
    let length = integer(record, "PINLENGTH")?;
    let flags = u8::try_from(integer(record, "PINCONGLOMERATE")?).map_err(|_| sheet_error(line, "pin flags are out of range"))?;
    if flags & HIDDEN_PIN_FLAG != 0 {
        return Err(sheet_error(line, "hidden pins are unsupported"));
    }
    if record.property("CONNECTTO").is_some() {
        return Err(sheet_error(line, "hidden-pin net connections are unsupported"));
    }
    if integer(record, "OWNERPARTID")? != 1 || optional_integer(record, "OWNERPARTDISPLAYMODE")?.unwrap_or(0) != 0 || length <= 0 {
        return Err(sheet_error(line, "expected a pin of the active unit with positive length"));
    }
    if !conversion && optional_integer(record, "ELECTRICAL")?.unwrap_or(0) != PASSIVE_PIN_TYPE {
        return Err(sheet_error(line, "only passive pins are supported"));
    }
    let end = match flags & 3 {
        0 => x.checked_add(length).map(|end| (end, y)),
        1 => y.checked_add(length).map(|end| (x, end)),
        2 => x.checked_sub(length).map(|end| (end, y)),
        3 if conversion => y.checked_sub(length).map(|end| (x, end)),
        _ => return Err(sheet_error(line, "pin direction is outside the verified subset")),
    };
    Ok(Pin {
        line,
        part: owner(record)?,
        number: identifier(record, "DESIGNATOR")?,
        end: end.ok_or_else(|| sheet_error(line, "pin electrical end is out of range"))?,
    })
}

/// Read bounded, distinctly numbered orthogonal wire vertices in a single property pass.
fn wire(record: &Record, remaining: usize, budget_error: &'static str) -> Result<Vec<Point>, NetReadError> {
    let line = record.line();
    let raw = integer(record, "LOCATIONCOUNT")?;
    if raw < 2 {
        return Err(sheet_error(line, "wire vertex count is outside the reader limits"));
    }
    let count = usize::try_from(raw).ok().filter(|&count| count <= remaining).ok_or_else(|| sheet_error(line, budget_error))?;
    if count > MAX_WIRE_VERTICES {
        return Err(sheet_error(line, "wire vertex count is outside the reader limits"));
    }
    let mut coords = vec![(None, None); count];
    for property in record.properties() {
        let Some((&axis, suffix)) = property.name().split_first() else { continue };
        let axis = axis.to_ascii_uppercase();
        if !matches!(axis, b'X' | b'Y') || !suffix.first().is_some_and(u8::is_ascii_digit) {
            continue;
        }
        let index = std::str::from_utf8(suffix).ok().and_then(|s| s.parse::<usize>().ok()).and_then(|one_based| one_based.checked_sub(1));
        let Some((x, y)) = index.and_then(|index| coords.get_mut(index)) else {
            return Err(sheet_error(line, "wire coordinate index is out of range"));
        };
        let slot = if axis == b'X' { x } else { y };
        if slot.is_some() {
            return Err(sheet_error(line, "wire coordinate is repeated"));
        }
        *slot = Some(decode_integer(property.value()).map_err(|_| sheet_error(line, "expected a whole wire coordinate in range"))?);
    }
    let points: Vec<_> = coords
        .into_iter()
        .map(|(x, y)| x.zip(y).ok_or_else(|| sheet_error(line, "wire vertex is missing a coordinate")))
        .collect::<Result<_, _>>()?;
    if points.windows(2).any(|pair| (pair[0].0 == pair[1].0) == (pair[0].1 == pair[1].1)) {
        return Err(sheet_error(line, "wire segments must be nonzero and orthogonal"));
    }
    Ok(points)
}

#[derive(Clone, Copy)]
struct PointContact {
    first_wire: usize,
    last_wire: usize,
    shared: bool,
    any_endpoint: bool,
    all_endpoints: bool,
}

impl PointContact {
    fn first(wire: usize, endpoint: bool) -> Self {
        Self { first_wire: wire, last_wire: wire, shared: false, any_endpoint: endpoint, all_endpoints: endpoint }
    }
}

type Contacts = BTreeMap<Point, PointContact>;

/// Index visible contacts, joining coincident wire ends or vertices marked by a junction.
/// A shared vertex that is not an end of every touching wire requires a junction.
/// An ordered index detects vertices that touch the interior of an unsplit segment without
/// comparing all pairs of wires. Interior crossings with no recorded vertex are not joins.
fn wire_groups(wires: &[(u64, Vec<Point>)], junctions: &BTreeMap<Point, u64>) -> Result<(Contacts, Groups), NetReadError> {
    let mut contacts = Contacts::new();
    let mut transposed = BTreeSet::new();
    let mut groups = Groups::new(wires.len());
    for (wire, (line, points)) in wires.iter().enumerate() {
        for (pos, &(x, y)) in points.iter().enumerate() {
            let endpoint = pos == 0 || pos + 1 == points.len();
            match contacts.entry((x, y)) {
                Entry::Vacant(slot) => {
                    slot.insert(PointContact::first(wire, endpoint));
                }
                Entry::Occupied(mut slot) => {
                    let contact = slot.get_mut();
                    if contact.last_wire == wire {
                        return Err(sheet_error(*line, "wire repeats a vertex"));
                    }
                    contact.last_wire = wire;
                    contact.shared = true;
                    contact.any_endpoint |= endpoint;
                    contact.all_endpoints &= endpoint;
                    groups.join(contact.first_wire, wire);
                }
            }
            transposed.insert((y, x));
        }
    }
    for (line, points) in wires {
        for pair in points.windows(2) {
            let [(ax, ay), (bx, by)] = pair else { continue };
            let interior_vertex = if ax == bx {
                contacts.range((Excluded((*ax, *ay.min(by))), Excluded((*ax, *ay.max(by))))).next().is_some()
            } else {
                transposed.range((Excluded((*ay, *ax.min(bx))), Excluded((*ay, *ax.max(bx))))).next().is_some()
            };
            if interior_vertex {
                return Err(sheet_error(*line, "wire vertex touches the interior of an unsplit segment"));
            }
        }
    }
    for (point, line) in junctions {
        if !contacts.contains_key(point) {
            return Err(sheet_error(*line, "junction is not on a wire vertex"));
        }
    }
    for (point, contact) in &contacts {
        if contact.shared && !contact.all_endpoints && !junctions.contains_key(point) {
            return Err(sheet_error(wires[contact.first_wire].0, "shared non-endpoint vertex requires a junction"));
        }
    }
    Ok((contacts, groups))
}

/// Resolve a terminal at a wire vertex to its wire group; pins additionally need a wire end.
/// Every valid shared vertex was already joined by `wire_groups`, so `first_wire` identifies its group.
fn terminal_group(contacts: &Contacts, groups: &mut Groups, point: Point, line: u64, pin: bool) -> Result<usize, NetReadError> {
    let Some(contact) = contacts.get(&point) else {
        return Err(sheet_error(line, "terminal is not on a wire vertex"));
    };
    if pin && !contact.any_endpoint {
        return Err(sheet_error(line, "terminal lacks a supported, unambiguous wire attachment"));
    }
    Ok(groups.root(contact.first_wire))
}

/// Union by size with path halving. All indices refer to entries in the wire array.
struct Groups(Vec<(usize, usize)>);

impl Groups {
    fn new(count: usize) -> Self {
        Self((0..count).map(|index| (index, 1)).collect())
    }

    /// Resolve a wire's representative and shorten the traversed paths.
    fn root(&mut self, mut wire: usize) -> usize {
        while self.0[wire].0 != wire {
            let parent = self.0[wire].0;
            let grandparent = self.0[parent].0;
            self.0[wire].0 = grandparent;
            wire = grandparent;
        }
        wire
    }

    /// Merge two different groups without changing their connectivity when already joined.
    fn join(&mut self, a: usize, b: usize) {
        let (mut a, mut b) = (self.root(a), self.root(b));
        if a != b {
            if self.0[a].1 < self.0[b].1 {
                std::mem::swap(&mut a, &mut b);
            }
            self.0[b].0 = a;
            let child_size = self.0[b].1;
            self.0[a].1 += child_size;
        }
    }
}

#[cfg(test)]
mod tests;
