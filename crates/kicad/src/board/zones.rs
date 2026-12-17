//! Authored zone settings from the published board format. Cached fill is never decoded as intent.

use super::{Node, PadNet, Point, nm, optional_word, point, read_net, source_id, unique};

/// The grid of a hatched zone. `gap_nm` is the side of one opening, and the angle is
/// counterclockwise on screen, reduced to below a quarter turn because the grid repeats there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZoneHatch {
    pub line_width_nm: i64,
    pub gap_nm: i64,
    pub angle_mdeg: i32,
}

/// One board zone and any fill settings that need to be reported by the native importer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone {
    pub label: String,
    pub uuid: Option<String>,
    pub net: Option<PadNet>,
    pub layers: Vec<String>,
    pub points: Vec<Point>,
    pub holes: Vec<Vec<Point>>,
    pub priority: u16,
    pub clearance_nm: Option<i64>,
    pub thermal_gap_nm: Option<i64>,
    pub spoke_width_nm: Option<i64>,
    /// The fill's minimum thickness: KiCad removes copper narrower than this.
    pub min_width_nm: Option<i64>,
    pub connection: ZoneConnection,
    /// Present when the zone is filled with a grid of lines instead of solid copper.
    pub hatch: Option<ZoneHatch>,
    pub remove_unconnected_islands: bool,
    /// Island removal mode 2: unconnected islands smaller than this many nm² are removed.
    /// Zero for modes 0 and 1, which carry no area limit.
    pub min_unconnected_island_area_nm2: u64,
    pub omissions: Vec<&'static str>,
    pub cached_fill: CachedFill,
}

/// A source rule area with supported restrictions and preserved diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PourKeepout {
    pub label: String,
    pub name: Option<String>,
    pub layers: Vec<String>,
    pub points: Vec<Point>,
    pub holes: Vec<Vec<Point>>,
    pub pours: bool,
    pub tracks: bool,
    pub vias: bool,
    pub pads: bool,
    pub footprints: bool,
    /// Additional KiCad restrictions that PCBcraft does not enforce.
    pub unsupported_rules: Vec<String>,
}

/// Read-only evidence from saved fill. Only a complete polygon cache can be compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CachedFill {
    Missing,
    Unsupported,
    Polygons(Vec<FilledPolygon>),
}

/// Material contour on one copper layer. KiCad may join interior contours with retraced edges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilledPolygon {
    pub layer: String,
    pub points: Vec<Point>,
}

/// Keep source-reference verification bounded independently of authored zones.
#[derive(Default)]
pub(super) struct FillBudget {
    polygons: usize,
    points: usize,
}

/// Explicit pad connection settings supported by PCBCraft's native zone model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoneConnection {
    Thermal,
    Solid,
    None,
}

/// Prefer a written name, then net or source record number, for actionable diagnostics.
pub(super) fn label(node: &Node<'_>, index: usize) -> String {
    let name = node.child("name").and_then(|item| item.text(0)).filter(|name| !name.is_empty());
    let net = node.child("net_name").or_else(|| node.child("net")).and_then(|item| item.text(0)).filter(|name| !name.is_empty());
    match name.or(net) {
        Some(name) => format!("board zone {index} {name:?}"),
        None => format!("board zone {index}"),
    }
}

/// Read bounded outline and fill intent. Leave rule areas and unsupported fill modes unconverted.
pub(super) fn read(node: &Node<'_>, label: String, budget: &mut FillBudget) -> Result<Zone, &'static str> {
    if node.child("keepout").is_some() {
        return Err("keepout rules are unsupported");
    }
    let layers = read_layers(node)?;
    let (points, holes) = read_outline(node)?;

    let net_name = optional_word(node, "net_name")?.filter(|name| !name.is_empty());
    let net = match (read_net(node)?, net_name) {
        (Some(PadNet::Code(code)), Some(name)) if code != 0 => Some(PadNet::CodeAndName { code, name: name.to_owned() }),
        (Some(PadNet::Name(name) | PadNet::CodeAndName { name, .. }), Some(other)) if name != other => return Err("conflicting zone net names"),
        (None | Some(PadNet::Code(0)), Some(_)) => return Err("zone net name has no valid net record"),
        (net, _) => net,
    };
    let priority = optional_word(node, "priority")?.map_or(Ok(0), |n| n.parse().map_err(|_| "invalid priority"))?;
    let pads = unique(node, "connect_pads")?;
    let mut modes = pads.into_iter().flat_map(Node::args).filter_map(Node::word);
    let connection = match (modes.next(), modes.next()) {
        (None, None) => ZoneConnection::Thermal,
        (Some("yes" | "full"), None) => ZoneConnection::Solid,
        (Some("no"), None) => ZoneConnection::None,
        _ => return Err("unsupported pad connection mode"),
    };
    let fill = unique(node, "fill")?;
    let hatch = match fill.map(|f| optional_word(f, "mode")).transpose()?.flatten() {
        None | Some("solid") => None,
        Some("hatch") => Some(hatch(fill)?),
        Some(_) => return Err("unknown fill mode is unsupported"),
    };
    let island_mode = fill.map(|f| optional_word(f, "island_removal_mode")).transpose()?.flatten();
    // Mode 2 removes only isolated islands below `island_area_min`; connected islands stay.
    let (remove_unconnected_islands, min_unconnected_island_area_nm2) = match island_mode {
        None | Some("0") => (true, 0),
        Some("1") => (false, 0),
        Some("2") => {
            let area = fill.map(island_area_nm2).transpose()?.flatten();
            (false, area.ok_or("isolated-island area threshold has no island_area_min value")?)
        }
        _ => return Err("unknown island removal mode"),
    };
    let mut omissions = Vec::new();
    if fill.is_some_and(|f| f.child("smoothing").is_some() || f.child("radius").is_some()) {
        omissions.push("outline smoothing left out");
    }
    if hatch.is_some() {
        omissions.push("hatch border, opening smoothing and minimum opening area left out");
        // The native grid starts at the board's zero point, so a moved grid origin is dropped.
        let moved = |n: &Node<'_>| n.child("hatch_position").is_some();
        if moved(node) || node.all("property").any(moved) {
            omissions.push("hatch grid position left out");
        }
    }
    // An unusable minimum thickness leaves out that setting only, not the whole zone.
    let min_width_nm = dimension(Some(node), "min_thickness").unwrap_or_else(|_| {
        omissions.push("unreadable minimum fill thickness left out");
        None
    });
    let cached_fill = cached_fill(node, fill, budget);
    Ok(Zone {
        label,
        uuid: source_id(node)?,
        net,
        layers,
        points,
        holes,
        priority,
        clearance_nm: dimension(pads, "clearance")?,
        thermal_gap_nm: dimension(fill, "thermal_gap")?,
        spoke_width_nm: dimension(fill, "thermal_bridge_width")?,
        min_width_nm,
        connection,
        hatch,
        remove_unconnected_islands,
        min_unconnected_island_area_nm2,
        omissions,
        cached_fill,
    })
}

/// Read the line width, gap and angle of a hatched fill. Both lengths must be present; the
/// angle may be left out and is kept to a thousandth of a degree.
fn hatch(fill: Option<&Node<'_>>) -> Result<ZoneHatch, &'static str> {
    let angle = match fill.map(|node| unique(node, "hatch_orientation")).transpose()?.flatten() {
        None => 0.,
        Some(node) => match (node.args().len(), node.number(0)) {
            (1, Some(angle)) if angle.is_finite() => angle,
            _ => return Err("hatch_orientation"),
        },
    };
    Ok(ZoneHatch {
        line_width_nm: dimension(fill, "hatch_thickness")?.ok_or("hatched fill has no line width")?,
        gap_nm: dimension(fill, "hatch_gap")?.ok_or("hatched fill has no gap")?,
        angle_mdeg: (angle.rem_euclid(90.) * 1_000.).round() as i32 % 90_000,
    })
}

/// Decode rule areas with a copper-pour prohibition and record any additional restrictions.
pub(super) fn read_keepout(node: &Node<'_>, label: String) -> Result<PourKeepout, &'static str> {
    read_keepout_rules(node, label, false)
}

/// Read footprint-local copper restrictions for later transformation with the placement.
pub(super) fn read_footprint_keepout(node: &Node<'_>, label: String) -> Result<PourKeepout, &'static str> {
    read_keepout_rules(node, label, true)
}

/// Decode layer membership and restrict the result to supported all-net keepout rules.
fn read_keepout_rules(node: &Node<'_>, label: String, footprint: bool) -> Result<PourKeepout, &'static str> {
    let rules = unique(node, "keepout")?.ok_or("missing keepout rules")?;
    let pours = optional_word(rules, "copperpour")? == Some("not_allowed");
    let tracks = footprint && optional_word(rules, "tracks")? == Some("not_allowed");
    let vias = footprint && optional_word(rules, "vias")? == Some("not_allowed");
    let pads = footprint && optional_word(rules, "pads")? == Some("not_allowed");
    let footprints = footprint && optional_word(rules, "footprints")? == Some("not_allowed");
    if !pours && !tracks && !vias && !pads && !footprints {
        return Err(if footprint { "no supported keepout restrictions" } else { "keepout rules are unsupported without a copper-pour prohibition" });
    }
    let mut unsupported_rules = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for rule in rules.args() {
        let name = rule.head().ok_or("malformed keepout rule")?;
        if !seen.insert(name) || rule.args().len() != 1 {
            return Err("duplicate or malformed keepout rule");
        }
        let value = rule.text(0).ok_or("missing keepout rule value")?;
        if !matches!(value, "allowed" | "not_allowed") {
            return Err("unknown keepout rule value");
        }
        if value == "not_allowed" && name != "copperpour" && !(footprint && matches!(name, "tracks" | "vias" | "pads" | "footprints")) {
            unsupported_rules.push(name.to_owned());
        }
    }
    let layers = read_layers(node)?;
    let (points, holes) = read_outline(node)?;
    let name = unique(node, "name")?.and_then(super::single_word).filter(|name| !name.is_empty()).map(str::to_owned);
    Ok(PourKeepout { label, name, layers, points, holes, pours, tracks, vias, pads, footprints, unsupported_rules })
}

/// Read the layer set shared by authored zones and pour keepouts.
fn read_layers(node: &Node<'_>) -> Result<Vec<String>, &'static str> {
    let layer = unique(node, "layer")?;
    let layers = unique(node, "layers")?;
    match (layer, layers) {
        (Some(row), None) if row.args().len() == 1 => row.args(),
        (None, Some(row)) if (1..=64).contains(&row.args().len()) => row.args(),
        _ => return Err("expected one layer or a list of copper layers"),
    }
    .iter()
    .map(|layer| layer.word().filter(|name| !name.is_empty()).map(str::to_owned).ok_or("invalid layer name"))
    .collect::<Result<Vec<_>, _>>()
}

/// Read an exterior and its enclosed hole candidates under one contour budget.
fn read_outline(node: &Node<'_>) -> Result<(Vec<Point>, Vec<Vec<Point>>), &'static str> {
    let mut polygons = node.args().iter().filter(|child| child.head() == Some("polygon"));
    let points = vertices(polygons.next().ok_or("missing outline")?, 256)?;
    let mut remaining = 256 - points.len();
    let mut holes = Vec::new();
    for polygon in polygons {
        if remaining < 3 {
            return Err("zone exterior and holes exceed 256 vertices");
        }
        let ring = vertices(polygon, remaining)?;
        remaining -= ring.len();
        holes.push(ring);
    }
    Ok((points, holes))
}

/// Read line-only contours, stripping a redundant closing vertex when present.
fn vertices(node: &Node<'_>, maximum: usize) -> Result<Vec<Point>, &'static str> {
    let pts = unique(node, "pts")?.ok_or("missing outline vertices")?;
    if !(3..=maximum + 1).contains(&pts.args().len()) {
        return Err("outline outside vertex limits");
    }
    let mut points = pts
        .args()
        .iter()
        .map(|p| (p.head() == Some("xy") && p.args().len() == 2).then(|| point(p)).flatten().ok_or("invalid outline vertex"))
        .collect::<Result<Vec<_>, _>>()?;
    if points.first() == points.last() {
        points.pop();
    }
    if !(3..=maximum).contains(&points.len()) {
        return Err("outline outside vertex limits");
    }
    Ok(points)
}

/// A fill must be marked filled and contain only bounded polygon records to be usable as evidence.
fn cached_fill(node: &Node<'_>, fill: Option<&Node<'_>>, budget: &mut FillBudget) -> CachedFill {
    if node.child("fill_segments").is_some() || node.child("filled_segments").is_some() {
        return CachedFill::Unsupported;
    }
    let mut polygons = Vec::new();
    for row in node.all("filled_polygon") {
        if !fill.is_some_and(|fill| fill.flag("yes")) || budget.polygons >= 128 {
            return CachedFill::Unsupported;
        }
        let Ok(Some(layer)) = optional_word(row, "layer") else { return CachedFill::Unsupported };
        let Ok(points) = vertices(row, 2048) else { return CachedFill::Unsupported };
        if budget.points + points.len() > 8192 {
            return CachedFill::Unsupported;
        }
        budget.polygons += 1;
        budget.points += points.len();
        polygons.push(FilledPolygon { layer: layer.to_owned(), points });
    }
    if polygons.is_empty() { CachedFill::Missing } else { CachedFill::Polygons(polygons) }
}

/// Largest `island_area_min` accepted from a file, in nm². It is exactly representable and
/// below `u64::MAX`, so the conversion below cannot saturate. The native importer applies its
/// own smaller limit and reports a larger value as left out.
const MAX_ISLAND_AREA_NM2: f64 = 1e19;

/// Read a fill's `island_area_min`, given in mm², as nm² rounded to the nearest whole nm².
/// Absence is `None`. A repeated, multi-argument, negative or oversized value is an error.
fn island_area_nm2(fill: &Node<'_>) -> Result<Option<u64>, &'static str> {
    const INVALID: &str = "invalid island_area_min";
    unique(fill, "island_area_min")?
        .map(|value| {
            if value.args().len() != 1 {
                return Err(INVALID);
            }
            let nm2 = value.number(0).filter(|mm2| *mm2 >= 0.).map(|mm2| (mm2 * 1e12).round()).filter(|nm2| *nm2 <= MAX_ISLAND_AREA_NM2);
            nm2.map(|nm2| nm2 as u64).ok_or(INVALID)
        })
        .transpose()
}

/// Read one non-negative length, retaining omission separately from an explicit zero.
fn dimension(node: Option<&Node<'_>>, key: &'static str) -> Result<Option<i64>, &'static str> {
    let Some(node) = node else { return Ok(None) };
    unique(node, key)?
        .map(|value| {
            if value.args().len() != 1 {
                return Err(key);
            }
            value.number(0).filter(|n| *n >= 0.).and_then(nm).ok_or(key)
        })
        .transpose()
}
