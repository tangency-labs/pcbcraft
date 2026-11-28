//! The deliberately bounded, single-sheet subset used for exact native conversion.

use super::*;
use std::ops::Bound::Included;

const MAX_PARTS: usize = 512;
const MAX_PINS: usize = 4096;
const MAX_MARKERS: usize = 4096;
const MAX_SEGMENTS: usize = 4000;

/// A source pin's supported placement and identity. Locations use 10 mil units, y up.
#[derive(Debug)]
pub struct TerminalPin {
    /// Pin number, never interpreted as an integer.
    pub number: String,
    /// Electrical endpoint on the sheet, after rotation.
    pub end: Point,
    /// Electrical type, in source order (input is zero).
    pub electrical: u8,
}

/// A placed, single-unit source symbol. Terminals already include the sheet pose.
#[derive(Debug)]
pub struct Part {
    /// Original reference designator.
    pub reference: String,
    /// Component origin in source units, y up.
    pub origin: Point,
    /// Electrical terminals in this placement.
    pub pins: Vec<TerminalPin>,
}

/// Source geometry and independently derived pin membership, before native construction.
#[derive(Debug)]
pub struct ConversionSheet {
    /// Source placements, ordered by component record.
    pub parts: Vec<Part>,
    /// Orthogonal segments split at electrical contacts, but not at plain crossings.
    pub segments: Vec<(Point, Point)>,
    /// Authored markers, with one stable spelling per case-insensitive name.
    pub labels: BTreeMap<Point, String>,
    /// All pin groups, including named and unnamed singleton pins.
    pub nets: NetMembership,
    /// What was intentionally left out or represented differently, and how often.
    pub omissions: BTreeMap<&'static str, usize>,
}

fn optional<'a>(record: &'a Record, name: &str) -> Result<Option<&'a [u8]>, NetReadError> {
    let mut found = record.properties().iter().filter(|p| p.name().eq_ignore_ascii_case(name.as_bytes()));
    let value = found.next().map(|p| p.value());
    if found.next().is_some() {
        return Err(sheet_error(record.line(), "repeated optional property"));
    }
    Ok(value)
}

fn optional_integer(record: &Record, name: &str) -> Result<i64, NetReadError> {
    optional(record, name)?.map_or(Ok(0), |value| decode_integer(value).map_err(|_| sheet_error(record.line(), "expected a whole number in range")))
}

fn count(notes: &mut BTreeMap<&'static str, usize>, what: &'static str) {
    *notes.entry(what).or_default() += 1;
}

/// Inspect one self-contained ASCII sheet, preserving every supported pin connection.
/// Unknown records, overlapping collinear wires, unsupported pins and ambiguous names refuse
/// the sheet. Appearance-only omissions are counted separately from electrical refusals.
pub fn read_conversion_sheet(input: impl BufRead) -> Result<ConversionSheet, NetReadError> {
    let mut records = Records::new(input, Dialect::new().with_kind_property("RECORD"), Limits::default());
    let header = records.next().ok_or_else(|| sheet_error(1, "missing header"))?.map_err(NetReadError::Frame)?;
    if header.kind().is_some() || required(&header, "HEADER")?.is_empty() {
        return Err(sheet_error(header.line(), "expected a header before data records"));
    }
    let mut parts = BTreeMap::new();
    let mut pins = Vec::new();
    let mut designators = BTreeMap::new();
    let mut wires = Vec::new();
    let mut segment_count = 0;
    let mut junctions = BTreeMap::new();
    let mut markers = Vec::new();
    let mut omissions = BTreeMap::new();
    for (index, record) in records.enumerate() {
        let record = record.map_err(NetReadError::Frame)?;
        let line = record.line();
        if index >= MAX_RECORDS {
            return Err(sheet_error(line, "data record limit exceeded"));
        }
        match record.kind() {
            Some(b"1") => {
                if parts.len() == MAX_PARTS {
                    return Err(sheet_error(line, "part limit exceeded"));
                }
                if integer(&record, "PARTCOUNT")? != 2
                    || integer(&record, "CURRENTPARTID")? != 1
                    || integer(&record, "DISPLAYMODECOUNT")? != 1
                    || !(0..=3).contains(&optional_integer(&record, "ORIENTATION")?)
                    || optional(&record, "ISMIRRORED")?.is_some_and(|value| !value.eq_ignore_ascii_case(b"FALSE"))
                {
                    return Err(sheet_error(line, "only unmirrored single-unit, single-display parts are supported"));
                }
                parts.insert(index, (line, location(&record)?));
            }
            Some(b"2") => {
                if pins.len() == MAX_PINS {
                    return Err(sheet_error(line, "pin limit exceeded"));
                }
                // Only orientation, visibility of pin text and the observed visible-pin flags.
                // A hidden terminal can have connectivity not expressed in the wire geometry.
                if integer(&record, "PINCONGLOMERATE")? & !0x1b != 0 {
                    return Err(sheet_error(line, "unsupported or hidden pin flags"));
                }
                let electrical = u8::try_from(optional_integer(&record, "ELECTRICAL")?)
                    .ok()
                    .filter(|kind| *kind <= 7)
                    .ok_or_else(|| sheet_error(line, "unsupported pin electrical type"))?;
                pins.push((pin_with_direction(&record, true)?, electrical));
            }
            Some(b"17" | b"25") => {
                if markers.len() == MAX_MARKERS {
                    return Err(sheet_error(line, "net marker limit exceeded"));
                }
                markers.push((line, location(&record)?, identifier(&record, "TEXT")?));
                if record.kind() == Some(b"17") {
                    count(&mut omissions, "power port graphics replaced by equivalent net labels");
                }
            }
            Some(b"27") => {
                let vertices = wire(&record, MAX_SEGMENTS - segment_count + 1)?;
                segment_count += vertices.len() - 1;
                wires.push((line, vertices));
            }
            Some(b"29") => {
                junctions.insert(location(&record)?, line);
            }
            Some(b"34") => {
                let part = owner(&record)?;
                if designators.insert(part, (line, identifier(&record, "TEXT")?)).is_some() {
                    return Err(sheet_error(line, "component has more than one designator"));
                }
            }
            Some(b"5" | b"6" | b"12" | b"13") => count(&mut omissions, "symbol or sheet graphics left out"),
            Some(b"31") => count(&mut omissions, "source page appearance left out"),
            Some(b"41") => count(&mut omissions, "parameters or annotations left out"),
            Some(b"44" | b"45" | b"46" | b"47" | b"48") => count(&mut omissions, "external model links left out"),
            Some(b"210") => count(&mut omissions, "simulation probes left out"),
            _ => return Err(sheet_error(line, "unsupported record could change schematic connectivity")),
        }
    }
    let mut references = BTreeSet::new();
    for (index, (line, name)) in &designators {
        if !parts.contains_key(index) || !references.insert(name.clone()) {
            return Err(sheet_error(*line, "designator is duplicated or does not belong to a component"));
        }
    }
    let mut parsed = BTreeMap::new();
    for (index, (line, origin)) in parts {
        let (_, reference) = designators.remove(&index).ok_or_else(|| sheet_error(line, "component has no designator"))?;
        parsed.insert(index, (line, Part { reference, origin, pins: Vec::new() }));
    }
    if parsed.is_empty() {
        return Err(sheet_error(1, "sheet has no supported components"));
    }
    let mut seen_pins = BTreeSet::new();
    let mut pin_points = BTreeSet::new();
    for (pin, electrical) in pins {
        let (_, part) = parsed.get_mut(&pin.part).ok_or_else(|| sheet_error(pin.line, "pin has no named component"))?;
        if !seen_pins.insert((pin.part, pin.number.clone())) || !pin_points.insert(pin.end) {
            return Err(sheet_error(pin.line, "duplicate pin identity or coincident pin ends"));
        }
        part.pins.push(TerminalPin { number: pin.number, end: pin.end, electrical });
    }
    let parts = parsed
        .into_values()
        .map(|(line, part)| if part.pins.is_empty() { Err(sheet_error(line, "component has no supported pins")) } else { Ok(part) })
        .collect::<Result<Vec<_>, _>>()?;
    let (segments, nodes) = cut_segments(&wires, &junctions, &pin_points, &markers)?;
    let mut groups = Groups::new(nodes.len());
    for (a, b) in &segments {
        groups.join(nodes[a], nodes[b]);
    }
    let mut names = BTreeMap::<String, String>::new();
    for (_, _, name) in &markers {
        let spelling = names.entry(name.to_ascii_lowercase()).or_insert_with(|| name.clone());
        if *spelling != *name {
            count(&mut omissions, "case variants consolidated to a deterministic label spelling");
            if name.as_str() < spelling.as_str() {
                *spelling = name.clone();
            }
        }
    }
    let mut canonical = BTreeMap::<String, usize>::new();
    let mut electrical_names = BTreeMap::new();
    let mut labels = BTreeMap::new();
    for (line, at, name) in markers {
        let key = name.to_ascii_lowercase();
        let name = names[&key].clone();
        let node = nodes[&at];
        let root = groups.root(node);
        if electrical_names.insert(root, name.clone()).is_some_and(|prior| prior != name) {
            return Err(sheet_error(line, "connected labels disagree on the net name"));
        }
        if labels.insert(at, name.clone()).is_some_and(|prior| prior != name) {
            return Err(sheet_error(line, "overlapping markers disagree on the net name"));
        }
        // Delay name-only joins until all physical groups have been checked.
        canonical.entry(name).or_insert(node);
    }
    for (at, name) in &labels {
        groups.join(nodes[at], canonical[name]);
    }
    let mut named_roots = BTreeMap::new();
    for (name, node) in canonical {
        named_roots.insert(groups.root(node), name);
    }
    let mut members = BTreeMap::<usize, Vec<PinRef>>::new();
    for part in &parts {
        for pin in &part.pins {
            members.entry(groups.root(nodes[&pin.end])).or_default().push(PinRef { designator: part.reference.clone(), number: pin.number.clone() });
        }
    }
    // Do not silently drop a wire-only or marker-only group; there is no terminal witness for it.
    if segments.iter().any(|(a, _)| !members.contains_key(&groups.root(nodes[a]))) || named_roots.keys().any(|root| !members.contains_key(root)) {
        return Err(sheet_error(1, "wire or label group has no terminal"));
    }
    let mut nets = BTreeMap::new();
    let mut used_names = BTreeSet::new();
    for (root, mut pins) in members {
        pins.sort_unstable();
        let Some(first) = pins.first() else { continue };
        let name = if let Some(name) = named_roots.remove(&root) {
            name
        } else {
            if pins.get(1).is_some_and(|pin| pin.designator == first.designator) {
                return Err(sheet_error(1, "automatic naming for multiple pins on the first component is unsupported"));
            }
            format!("Net{}_{}", first.designator, first.number)
        };
        if !used_names.insert(name.to_ascii_lowercase()) {
            return Err(sheet_error(1, "authored and automatic net names collide"));
        }
        nets.insert(name, pins);
    }
    Ok(ConversionSheet { parts, segments, labels, nets, omissions })
}

type Segment = (Point, Point);
type Nodes = BTreeMap<Point, usize>;

/// Split at observed contacts. An ordered scan bounds work by the output size rather than
/// testing every pair of wires. Plain interior crossings never enter the contact index.
fn cut_segments(
    wires: &[(u64, Vec<Point>)],
    junctions: &BTreeMap<Point, u64>,
    pins: &BTreeSet<Point>,
    markers: &[(u64, Point, String)],
) -> Result<(Vec<Segment>, Nodes), NetReadError> {
    let mut points = pins.clone();
    points.extend(junctions.keys().copied());
    let marker_points: BTreeSet<_> = markers.iter().map(|(_, point, _)| *point).collect();
    points.extend(marker_points.iter().copied());
    let mut contacts = BTreeMap::<Point, (bool, usize)>::new();
    let mut intervals = Vec::new();
    for (line, wire) in wires {
        let mut seen = BTreeSet::new();
        for (i, &point) in wire.iter().enumerate() {
            if !seen.insert(point) {
                return Err(sheet_error(*line, "wire repeats a vertex"));
            }
            let contact = contacts.entry(point).or_default();
            contact.0 |= i == 0 || i + 1 == wire.len();
            contact.1 += 1;
            points.insert(point);
        }
        for edge in wire.windows(2) {
            let [a, b] = edge else { continue };
            let vertical = a.0 == b.0;
            let (axis, start, end) = if vertical { (a.0, a.1.min(b.1), a.1.max(b.1)) } else { (a.1, a.0.min(b.0), a.0.max(b.0)) };
            intervals.push((vertical, axis, start, end, *line));
        }
    }
    intervals.sort_unstable();
    let transposed: BTreeSet<_> = points.iter().map(|&(x, y)| (y, x)).collect();
    let mut previous = None;
    let mut wired = BTreeSet::new();
    let mut interior_terminals = BTreeSet::new();
    let mut segments = Vec::new();
    for (vertical, axis, start, end, line) in intervals {
        if previous.is_some_and(|(dir, fixed, last)| (vertical, axis) == (dir, fixed) && start < last) {
            return Err(sheet_error(line, "collinear wires overlap"));
        }
        previous = Some((vertical, axis, end));
        let index = if vertical { &points } else { &transposed };
        let mut prior = None;
        for &(a, b) in index.range((Included((axis, start)), Included((axis, end)))) {
            let point = if vertical { (a, b) } else { (b, a) };
            let at_endpoint = contacts.get(&point).is_some_and(|(end, _)| *end);
            let known_join = junctions.contains_key(&point) || at_endpoint;
            if !known_join {
                let interior = start < b && b < end;
                let terminal = marker_points.contains(&point) || pins.contains(&point);
                if contacts.get(&point).is_some_and(|(_, n)| *n > 1)
                    || (interior && (contacts.contains_key(&point) || !terminal || !interior_terminals.insert(point)))
                {
                    return Err(sheet_error(line, "ambiguous contact at an unmarked wire bend or interior"));
                }
            }
            wired.insert(point);
            if let Some(a) = prior {
                if segments.len() == MAX_SEGMENTS {
                    return Err(sheet_error(line, "split wire segment limit exceeded"));
                }
                segments.push((a, point));
            }
            prior = Some(point);
        }
    }
    for (point, line) in junctions {
        if !wired.contains(point) {
            return Err(sheet_error(*line, "junction is not on a wire"));
        }
    }
    for (line, point, _) in markers {
        if !wired.contains(point) {
            return Err(sheet_error(*line, "net marker is not on a wire"));
        }
    }
    Ok((segments, points.into_iter().enumerate().map(|(i, point)| (point, i)).collect()))
}
