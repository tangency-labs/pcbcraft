//! Read-only inspection of fabrication archives written by PCBcraft.
pub mod connectivity;
mod drill;
mod gerber;
pub(super) mod test_netlist;

use super::{Artifact, MACHINING_HEADER, Manifest, NPTH_MACHINING_SUFFIX, PTH_MACHINING_SUFFIX, via_schedule};
use crate::{
    board::{finished_hole::FinishedHole, origin::OriginRecord},
    schematic::Point,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Cursor, Read},
};

/// Bound ZIP reads on desktop and in the browser.
pub const MAX_ZIP_BYTES: usize = 64 * 1024 * 1024;
const MAX_EXPANDED_BYTES: usize = 128 * 1024 * 1024;
/// The most blind and buried via drill files one package can hold: one for each pair of copper
/// layers other than the whole board.
const MAX_SPAN_FILES: usize = crate::board::setup::MAX_COPPER * (crate::board::setup::MAX_COPPER - 1) / 2 - 1;
/// Members of one package: the other outputs and the manifest, and every blind and buried via file.
const MAX_FILES: usize = 82 + MAX_SPAN_FILES;
const MAX_MARKS: usize = 1_000_000;
const MAX_COORDINATE: i64 = 9_999_999_999;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CoordinateFrame {
    Legacy,
    Identified(uuid::Uuid),
}

impl CoordinateFrame {
    /// Older exports use the literal Gerber frame marker; newer ones carry a shared GUID.
    fn parse(value: &str) -> Result<Self, String> {
        if value == "Original" {
            return Ok(Self::Legacy);
        }
        uuid::Uuid::parse_str(value).map(Self::Identified).map_err(|_| "Invalid fabrication coordinate frame identifier".into())
    }
}

/// Layer roles come from the plotted file headers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerRole {
    TopCopper,
    InnerCopper,
    BottomCopper,
    TopMask,
    BottomMask,
    TopPaste,
    BottomPaste,
    TopAdhesive,
    BottomAdhesive,
    TopSilkscreen,
    BottomSilkscreen,
    /// A Gerber X3 component layer, `Component,L1,Top`.
    TopAssembly,
    /// A Gerber X3 component layer, `Component,L<n>,Bot` for the last copper layer `n`.
    BottomAssembly,
    Profile,
    PlatedDrill,
    NonPlatedDrill,
}

impl LayerRole {
    /// Whether this layer plots drill hits, which are drawn over artwork.
    pub fn is_drill(self) -> bool {
        matches!(self, Self::PlatedDrill | Self::NonPlatedDrill)
    }

    /// A display label, including the intended interpretation of negative mask artwork.
    pub fn label(self) -> &'static str {
        match self {
            Self::TopCopper => "Top copper",
            Self::InnerCopper => "Inner copper",
            Self::BottomCopper => "Bottom copper",
            Self::TopMask => "Top mask openings",
            Self::BottomMask => "Bottom mask openings",
            Self::TopPaste => "Top paste",
            Self::BottomPaste => "Bottom paste",
            Self::TopAdhesive => "Top adhesive",
            Self::BottomAdhesive => "Bottom adhesive",
            Self::TopSilkscreen => "Top silkscreen",
            Self::BottomSilkscreen => "Bottom silkscreen",
            Self::TopAssembly => "Top assembly",
            Self::BottomAssembly => "Bottom assembly",
            Self::Profile => "Board outline",
            Self::PlatedDrill => "Plated drill",
            Self::NonPlatedDrill => "Non-plated drill",
        }
    }
}

/// Geometry in the exported, Y-up coordinate frame, in nanometres. Equal stroke ends
/// represent a circular flash or hole. Positive primitives in a layer form a union.
#[derive(Clone, Debug)]
pub enum Mark {
    Stroke { ends: [Point; 2], diameter_nm: i64 },
    Strip { ends: [Point; 2], width_nm: i64 },
    Rectangle { center: Point, size_nm: [i64; 2] },
    Polygon(Box<[Point]>),
}

impl Mark {
    /// An enclosing rectangle, outward rounded at sub-nanometre stroke edges.
    pub fn bounds(&self) -> [Point; 2] {
        match self {
            Self::Stroke { ends: [a, b], diameter_nm } | Self::Strip { ends: [a, b], width_nm: diameter_nm } => {
                let r = (diameter_nm + 1) / 2;
                [point(a.x_nm.min(b.x_nm) - r, a.y_nm.min(b.y_nm) - r), point(a.x_nm.max(b.x_nm) + r, a.y_nm.max(b.y_nm) + r)]
            }
            Self::Rectangle { center, size_nm: [w, h] } => {
                let (x, y) = ((w + 1) / 2, (h + 1) / 2);
                [point(center.x_nm - x, center.y_nm - y), point(center.x_nm + x, center.y_nm + y)]
            }
            Self::Polygon(points) => {
                points.iter().copied().fold([point(i64::MAX, i64::MAX), point(i64::MIN, i64::MIN)], |bounds, p| merge_bounds(bounds, [p, p]))
            }
        }
    }
}

/// Drill tool details from the file, including tools declared with zero hits.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Tool {
    pub number: u32,
    pub diameter_nm: i64,
    /// Tolerance and press-fit the file states for this tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_hole: Option<FinishedHole>,
    pub hits: usize,
}

/// Parsed layer with its exact filename, plot primitives and drill tool table.
#[derive(Clone, Debug)]
pub struct Layer {
    pub name: String,
    pub role: LayerRole,
    /// The X2 copper layer number (`L1` at the top) of a copper plot, so inner layers keep their
    /// stackup position; `None` for every other layer.
    pub copper: Option<u8>,
    /// The first and last copper layer numbers a blind or buried via drill file joins; `None` for
    /// every other layer, through-hole drill files included.
    pub drilled: Option<[u8; 2]>,
    /// The board copies the file's header places; zero for a single-board export.
    pub panel_copies: usize,
    pub marks: Vec<Mark>,
    pub tools: Vec<Tool>,
    /// The marks of each component pin the plot named with a Gerber X2 `.P` object attribute
    /// (Ucamco 2026.05 §5.6.14), in plot order. Any Gerber plot can carry them, outer copper
    /// and assembly drawings included. The connectivity check reads them only from copper plots;
    /// on other layers they are kept but do not affect its report.
    pub pads: Vec<PadMarks>,
}

/// The marks one plot drew while a `.P` attribute named a component pin. The attribute
/// identifies the pad; whether it touches other copper comes from the geometry alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PadMarks {
    /// The component reference, unescaped from the attribute's first field.
    pub reference: String,
    /// The pin number, unescaped; empty for a pad the board declares unconnected.
    pub pin: String,
    /// The indices of these marks in [`Layer::marks`].
    pub marks: std::ops::Range<usize>,
}

/// A package preflight finding. Coordinates, when present, are in the exported frame.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Finding {
    MissingTopCopper,
    MissingBottomCopper,
    MissingPlatedDrill,
    MissingOutline,
    EmptyOutline,
    OpenOutline {
        endpoints: usize,
        first: Point,
    },
    /// The test netlist lists holes of a plating the package has no drill file for.
    UnverifiedNetlistHoles {
        plated: bool,
        holes: usize,
    },
}

/// The verified member bytes interpreted as a set of co-registered fabrication layers.
/// The source board revision cannot be identified from this manifest.
#[derive(Clone, Debug)]
pub struct Package {
    pub generator_version: String,
    /// The package came from explicitly selected outputs, so the default file set is optional.
    pub selected_outputs: bool,
    /// Canonical coordinate origin recorded in `manifest.json`, when present.
    pub origin_record: Option<OriginRecord>,
    pub layers: Vec<Layer>,
    pub findings: Vec<Finding>,
    pub bounds: Option<[Point; 2]>,
}

impl Package {
    /// Read and validate the fabrication ZIP, then parse every plot and drill member. A test
    /// netlist is checked against the drill files and adds no layer.
    /// Unsupported records, integrity mismatches and conflicting coordinate frames invalidate the package.
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_ZIP_BYTES {
            return Err("Fabrication ZIP exceeds 64 MiB.".into());
        }
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|error| format!("Invalid fabrication ZIP: {error}"))?;
        if zip.has_duplicate_names() {
            return Err("Fabrication ZIP contains duplicate member names.".into());
        }
        if zip.len() > MAX_FILES {
            return Err("Fabrication ZIP contains too many members.".into());
        }
        let mut budget = MAX_EXPANDED_BYTES;
        let mut names = BTreeSet::new();
        let mut manifest = None;
        let mut members = Vec::new();
        for index in 0..zip.len() {
            let mut entry = zip.by_index(index).map_err(|error| error.to_string())?;
            let name = entry.name().map_err(|error| error.to_string())?.into_owned();
            if name.is_empty() || name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':')) || !names.insert(name.to_ascii_lowercase()) {
                return Err(format!("Invalid or duplicate fabrication member name: {name:?}"));
            }
            if entry.size() > budget as u64 {
                return Err("Expanded fabrication files exceed 128 MiB.".into());
            }
            let mut content = Vec::new();
            (&mut entry).take(budget as u64 + 1).read_to_end(&mut content).map_err(|error| format!("{name}: {error}"))?;
            if content.len() > budget || content.len() as u64 != entry.size() {
                return Err(format!("{name}: incorrect expanded size"));
            }
            budget -= content.len();
            if name == "manifest.json" {
                manifest = Some(serde_json::from_slice::<Manifest>(&content).map_err(|error| format!("Invalid fabrication manifest: {error}"))?);
            } else {
                members.push((name, content));
            }
        }
        let manifest = manifest.ok_or("This ZIP has no PCBcraft fabrication manifest.")?;
        if let Some(origin_record) = manifest.origin_record {
            origin_record.validate()?;
        }
        if manifest.files.len() != members.len() || members.is_empty() {
            return Err("Fabrication manifest and ZIP member lists differ.".into());
        }
        let mut expected: BTreeMap<_, _> = manifest.files.iter().map(|file| (file.name.as_str(), file)).collect();
        let mut layers = Vec::with_capacity(members.len());
        let mut frame = None;
        let mut machining = BTreeMap::new();
        let mut via_protection = None;
        let mut netlist = None;
        let mut budget = MAX_MARKS;
        for (name, bytes) in members {
            let record = expected.remove(name.as_str()).ok_or_else(|| format!("{name}: missing manifest record"))?;
            if Artifact::new(name.clone(), &bytes) != *record {
                return Err(format!("{name}: size or SHA-256 differs from the fabrication manifest"));
            }
            let text = std::str::from_utf8(&bytes).map_err(|_| format!("{name}: expected UTF-8 fabrication data"))?;
            if let Some((stem, drill, role)) =
                [(NPTH_MACHINING_SUFFIX, "-NPTH.drl", LayerRole::NonPlatedDrill), (PTH_MACHINING_SUFFIX, "-PTH.drl", LayerRole::PlatedDrill)]
                    .into_iter()
                    .find_map(|(suffix, drill, role)| Some((name.strip_suffix(suffix)?, drill, role)))
            {
                let hits = read_machining(text, &mut budget).map_err(|error| format!("{name}: {error}"))?;
                if machining.insert(drill, (format!("{stem}{drill}"), role, hits)).is_some() {
                    return Err(format!("{name}: more than one schedule for this drill type."));
                }
                continue;
            }
            if let Some(stem) = name.strip_suffix(via_schedule::SUFFIX) {
                let hits = read_via_protection(text, &mut budget).map_err(|error| format!("{name}: {error}"))?;
                if via_protection.replace((format!("{stem}-PTH.drl"), hits)).is_some() {
                    return Err(format!("{name}: more than one via protection schedule."));
                }
                continue;
            }
            if name.ends_with(super::test_netlist::SUFFIX) {
                let (records, netlist_frame) = test_netlist::read(text, &mut budget).map_err(|error| format!("{name}: {error}"))?;
                if *frame.get_or_insert(netlist_frame) != netlist_frame {
                    return Err(format!("{name}: fabrication layer coordinate frames differ"));
                }
                if netlist.replace(records).is_some() {
                    return Err(format!("{name}: more than one test netlist."));
                }
                continue;
            }
            let (layer, layer_frame) = match name.rsplit_once('.').map(|(_, extension)| extension) {
                Some("gbr") => gerber::read(text, &mut budget),
                Some("drl") => drill::read(text, &mut budget),
                _ => Err("Unsupported fabrication member type".into()),
            }
            .map_err(|error| format!("{name}: {error}"))?;
            if *frame.get_or_insert(layer_frame) != layer_frame {
                return Err(format!("{name}: fabrication layer coordinate frames differ"));
            }
            layers.push(Layer { name, ..layer });
        }
        for (pilot_file, role, scheduled) in machining.into_values() {
            let pilot_layer = layers
                .iter()
                // A machining schedule follows through drilling: a blind or buried via file cannot
                // hold its pilots, even under the expected name.
                .find(|layer| layer.name == pilot_file && layer.role == role && layer.drilled.is_none())
                .ok_or_else(|| format!("Machining schedule has no matching drill file {pilot_file}."))?;
            let pilots: BTreeSet<_> = pilot_layer
                .marks
                .iter()
                .filter_map(|mark| match mark {
                    Mark::Stroke { ends: [a, b], diameter_nm } if a == b => Some((a.x_nm, a.y_nm, *diameter_nm)),
                    _ => None,
                })
                .collect();
            if scheduled.iter().any(|(pilot, _)| !pilots.contains(pilot)) {
                return Err(format!("Machining schedule references a pilot absent from {pilot_file}."));
            }
        }
        if let Some((drill_file, scheduled)) = via_protection {
            // Blind and buried vias are drilled in files named after the plated one, such as
            // `-PTH-L1-L2.drl`. A file counts only when its name gives the span its header names.
            let stem = drill_file.strip_suffix(".drl");
            let span_file = |[first, last]: [u8; 2]| stem.map(|stem| format!("{stem}-L{first}-L{last}.drl"));
            let hits: BTreeSet<_> = layers
                .iter()
                .filter(|layer| {
                    layer.role == LayerRole::PlatedDrill
                        && (layer.name == drill_file && layer.drilled.is_none()
                            || layer.drilled.and_then(span_file).is_some_and(|name| layer.name == name))
                })
                .flat_map(|layer| &layer.marks)
                .filter_map(|mark| match mark {
                    Mark::Stroke { ends: [a, b], diameter_nm } if a == b => Some((a.x_nm, a.y_nm, *diameter_nm)),
                    _ => None,
                })
                .collect();
            if scheduled.iter().any(|hit| !hits.contains(hit)) {
                return Err(format!("Via protection schedule references a via absent from {drill_file}."));
            }
        }
        let unverified = netlist.map_or_else(|| Ok(Vec::new()), |records| test_netlist::require_drill_hits(&records, &layers))?;
        let bounds = layers.iter().flat_map(|layer| layer.marks.iter().map(Mark::bounds)).reduce(merge_bounds);
        let mut findings = preflight(&layers, &manifest);
        findings.extend(unverified);
        Ok(Self {
            generator_version: manifest.generator_version,
            selected_outputs: manifest.selected_outputs,
            origin_record: manifest.origin_record,
            layers,
            findings,
            bounds,
        })
    }
}

/// Read the supplemental schedule without interpreting it as a through cut.
type MachiningHits = BTreeSet<((i64, i64, i64), bool)>;

/// Validate secondary machining rows and collect the pilot positions and diameters for the drill-file comparison.
fn read_machining(text: &str, budget: &mut usize) -> Result<MachiningHits, String> {
    let mut lines = text.lines();
    if lines.next() != Some(MACHINING_HEADER) {
        return Err("Invalid secondary machining schedule header.".into());
    }
    let mut hits = BTreeSet::new();
    for row in lines {
        *budget = budget.checked_sub(1).ok_or("Fabrication plot mark limit exceeded.")?;
        let mut columns = row.split(',');
        let [Some(x), Some(y), Some(face), Some(operation), Some(pilot), Some(opening), Some(depth), Some(angle), None] =
            std::array::from_fn(|_| columns.next())
        else {
            return Err("Invalid secondary machining row.".into());
        };
        let bottom = match face {
            "top" => false,
            "bottom" => true,
            _ => return Err("Invalid secondary machining face.".into()),
        };
        let diameter = decimal(pilot)?;
        let opening = decimal(opening)?;
        let valid_operation = match operation {
            "counterbore" => angle.is_empty() && decimal(depth)? > 0,
            "countersink" => depth.is_empty() && (1..180_000_000).contains(&decimal(angle)?),
            _ => false,
        };
        if diameter <= 0 || opening <= diameter || !valid_operation || !hits.insert(((decimal(x)?, decimal(y)?, diameter), bottom)) {
            return Err("Invalid or duplicate secondary machining operation.".into());
        }
    }
    if hits.is_empty() {
        return Err("secondary machining schedule is empty.".into());
    }
    Ok(hits)
}

/// Validate via protection rows and collect each via's position and drill for the plated drill
/// comparison. Rows need a known protection with its matching IPC-4761 type, a positive drill
/// no larger than the written via diameter (both are rounded to 0.001 mm), and a position listed once.
fn read_via_protection(text: &str, budget: &mut usize) -> Result<BTreeSet<(i64, i64, i64)>, String> {
    let mut lines = text.lines();
    if lines.next() != Some(via_schedule::HEADER) {
        return Err("Invalid via protection schedule header.".into());
    }
    let mut hits = BTreeSet::new();
    let mut positions = BTreeSet::new();
    for row in lines {
        *budget = budget.checked_sub(1).ok_or("Fabrication plot mark limit exceeded.")?;
        let mut columns = row.split(',');
        let [Some(x), Some(y), Some(drill), Some(diameter), Some(protection), Some(ipc), None] = std::array::from_fn(|_| columns.next()) else {
            return Err("Invalid via protection row.".into());
        };
        let protection = crate::board::via_protection::ViaProtection::parse(protection).ok_or("Unknown via protection.")?;
        let (x, y, drill) = (decimal(x)?, decimal(y)?, decimal(drill)?);
        if protection.ipc_4761() != ipc || drill <= 0 || decimal(diameter)? < drill || !positions.insert((x, y)) {
            return Err("Invalid or duplicate via protection row.".into());
        }
        hits.insert((x, y, drill));
    }
    if hits.is_empty() {
        return Err("via protection schedule is empty.".into());
    }
    Ok(hits)
}

/// Check the presence of essential layers and closure of exported outline centerlines.
/// The plated drill layer must be the through file: a blind or buried via file does not stand
/// in for it, since a default package always holds one.
/// A package of explicitly selected outputs requires no layer. A default metal-base package has
/// neither bottom copper nor drill files, so only its top copper and outline are required.
/// Coincident strokes contribute only one edge, independent of plot direction.
fn preflight(layers: &[Layer], manifest: &Manifest) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (role, finding, required) in [
        (LayerRole::TopCopper, Finding::MissingTopCopper, true),
        (LayerRole::BottomCopper, Finding::MissingBottomCopper, !manifest.metal_base),
        (LayerRole::PlatedDrill, Finding::MissingPlatedDrill, !manifest.metal_base),
    ] {
        if required && !manifest.selected_outputs && !layers.iter().any(|layer| layer.role == role && layer.drilled.is_none()) {
            findings.push(finding);
        }
    }
    let profiles: Vec<_> = layers.iter().filter(|layer| layer.role == LayerRole::Profile).collect();
    let mut degrees = BTreeMap::<_, usize>::new();
    let mut edges = BTreeSet::new();
    for mark in profiles.iter().flat_map(|layer| &layer.marks) {
        let Mark::Stroke { ends, .. } = mark else { continue };
        let mut edge = ends.map(|p| (p.x_nm, p.y_nm));
        edge.sort_unstable();
        if edge[0] != edge[1] && edges.insert(edge) {
            for endpoint in edge {
                *degrees.entry(endpoint).or_default() += 1;
            }
        }
    }
    if profiles.is_empty() {
        if !manifest.selected_outputs {
            findings.push(Finding::MissingOutline);
        }
    } else if degrees.is_empty() {
        findings.push(Finding::EmptyOutline);
    } else {
        let mut open = degrees.into_iter().filter(|(_, degree)| degree % 2 == 1);
        if let Some(((x, y), _)) = open.next() {
            findings.push(Finding::OpenOutline { endpoints: 1 + open.count(), first: point(x, y) });
        }
    }
    findings
}

fn point(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn merge_bounds([a, b]: [Point; 2], [c, d]: [Point; 2]) -> [Point; 2] {
    [point(a.x_nm.min(c.x_nm), a.y_nm.min(c.y_nm)), point(b.x_nm.max(d.x_nm), b.y_nm.max(d.y_nm))]
}

/// Require bounded integral nanometres in a fixed-format Gerber coordinate.
fn coordinate(value: &str) -> Result<i64, String> {
    value.parse::<i64>().ok().filter(|value| value.unsigned_abs() <= MAX_COORDINATE as u64).ok_or_else(|| "Invalid or out-of-range coordinate".into())
}

/// Convert plain decimal millimetres to integral nanometres without binary rounding.
fn decimal(value: &str) -> Result<i64, String> {
    let negative = value.starts_with('-');
    let value = value.strip_prefix('-').unwrap_or(value);
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty() || fraction.len() > 6 || !whole.bytes().chain(fraction.bytes()).all(|byte| byte.is_ascii_digit()) {
        return Err("Expected decimal millimetres".into());
    }
    let whole = coordinate(whole)?;
    let fraction = if fraction.is_empty() { 0 } else { coordinate(fraction)? * 10_i64.pow(6 - fraction.len() as u32) };
    coordinate(&((whole * 1_000_000 + fraction) * if negative { -1 } else { 1 }).to_string())
}

/// Read an absolute pair in the writer's X…Y… form.
fn xy(value: &str, parse: fn(&str) -> Result<i64, String>) -> Result<Point, String> {
    let (x, y) = value.strip_prefix('X').and_then(|value| value.split_once('Y')).ok_or("Expected X and Y coordinates")?;
    Ok(point(parse(x)?, parse(y)?))
}

/// Charge every materialized mark against a shared package budget.
fn add(marks: &mut Vec<Mark>, mark: Mark, budget: &mut usize) -> Result<(), String> {
    charge(budget, 1)?;
    marks.push(mark);
    Ok(())
}

/// Take `units` of work from the shared package budget, refusing the package once it runs out.
fn charge(budget: &mut usize, units: usize) -> Result<(), String> {
    *budget = budget.checked_sub(units).ok_or("Fabrication geometry exceeds the review limit")?;
    Ok(())
}

#[cfg(test)]
mod tests;
