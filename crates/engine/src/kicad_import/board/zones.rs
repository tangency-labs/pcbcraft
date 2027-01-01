//! Transfer supported authored zone settings using verified pad-net membership.

use super::{SourceNet, local, source_net, terminal_anchor};
use crate::{
    CommandError, Project,
    board::{
        track::{MAX_WIDTH_NM, MIN_WIDTH_NM},
        zones::{self, Connection, Options, Zone},
    },
    kicad_import::Report,
    netlist::TerminalRef,
    schematic::Point,
};
use pcbcraft_geometry::{
    planar::Regions,
    substrate::{BoardPoint, CACHED_FILL_SHORT_EDGE_NM, cached_polygon_region},
};
use pcbcraft_kicad::board::{CachedFill, Zone as SourceZone, ZoneConnection};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Edge pairs one board import may compare while repairing outlines. Zones that need a repair after
/// that are left out, as they would be without one.
const MAX_REPAIR_PAIRS: usize = 4_000_000;

/// Transfer eligible zones as native outlines, allocating the zone and vertex capacity to solid
/// zones before hatched ones. Promote their net identities in a single graph
/// pass. An unsupported record leaves no partial layer expansion or persistent net. `record_ids` names
/// zones without a KiCad UUID and every layer after a zone's first.
#[allow(clippy::too_many_arguments)]
pub(super) fn import(
    project: &mut Project,
    source: &[SourceZone],
    names: &BTreeMap<u32, String>,
    copper: &[String],
    source_nets: &BTreeMap<SourceNet<'_>, BTreeSet<TerminalRef>>,
    source_count: usize,
    record_ids: &mut super::record_ids::RecordIds,
    report: &mut Report,
) -> Result<(), CommandError> {
    if source.is_empty() {
        return Ok(());
    }
    let setup = project.board.setup.as_ref().ok_or_else(|| CommandError::InvalidParams("imported board has no setup".into()))?;
    let layers: BTreeMap<_, _> = copper.iter().zip(setup.copper_stack()).map(|(name, layer)| (name.as_str(), layer.layer)).collect();
    let mut ids = BTreeSet::new();
    let mut seen_source_ids = BTreeSet::new();
    let mut pending = Vec::new();
    let mut count = 0;
    let mut vertices = 0;
    let mut repair_pairs = MAX_REPAIR_PAIRS;
    // Solid zones claim the native capacity first, so hatched zones earlier in the file cannot
    // displace copper that imported before hatches were supported. The stored order is by ID.
    let solid_first = source.iter().filter(|record| record.hatch.is_none()).chain(source.iter().filter(|record| record.hatch.is_some()));
    for record in solid_first {
        let Some(net) = source_net(record.net.as_ref(), names).ok().flatten() else {
            omit(report, record, "missing or inconsistent copper net");
            continue;
        };
        let Some(anchor) = source_nets.get(&net).and_then(|terminals| terminals.first()).and_then(|terminal| terminal_anchor(project, terminal))
        else {
            omit(report, record, "no matching schematic net through a verified pad");
            continue;
        };
        let Some(mapped) = record.layers.iter().map(|name| layers.get(name.as_str()).copied()).collect::<Option<Vec<_>>>() else {
            omit(report, record, "unknown or non-copper layer");
            continue;
        };
        if mapped.iter().copied().collect::<BTreeSet<_>>().len() != mapped.len() {
            omit(report, record, "duplicate copper layer");
            continue;
        }
        let mut points = record.points.iter().map(|&point| local(point, false)).collect::<Vec<_>>();
        let mut holes: Vec<_> = record.holes.iter().map(|ring| ring.iter().map(|&point| local(point, false)).collect::<Vec<_>>()).collect::<Vec<_>>();
        note_negligible_holes(&record.label, &mut holes, report);
        let defaults = Options::default();
        let options = Options {
            priority: record.priority,
            // A written zero leaves the spacing to the design rules, as an unset native value does.
            clearance_nm: record.clearance_nm.filter(|&clearance| clearance != 0),
            thermal_gap_nm: record.thermal_gap_nm.unwrap_or(defaults.thermal_gap_nm),
            spoke_width_nm: record.spoke_width_nm.unwrap_or(defaults.spoke_width_nm),
            connection: match record.connection {
                ZoneConnection::None => Connection::None,
                ZoneConnection::Solid => Connection::Solid,
                ZoneConnection::Thermal => Connection::Thermal,
            },
            hatch: record.hatch.map(|hatch| zones::Hatch { line_width_nm: hatch.line_width_nm, gap_nm: hatch.gap_nm, angle_mdeg: hatch.angle_mdeg }),
            remove_unconnected_islands: record.remove_unconnected_islands,
            min_unconnected_island_area_nm2: record.min_unconnected_island_area_nm2,
            min_width_nm: min_width(record).unwrap_or(0),
            ..defaults
        };
        if holes.is_empty()
            && zones::validate_outline(&points).is_err()
            && let Some(trimmed) =
                trim_small_loops(&points, options.min_width_nm, &mut repair_pairs).filter(|points| zones::validate_outline(points).is_ok())
        {
            points = trimmed;
            report.note(&format!("{}: outline crossed itself within its minimum fill width; the small loop was trimmed", record.label));
        }
        let outline = if holes.is_empty() { zones::validate_outline(&points) } else { zones::material(&points, &holes).map(|_| ()) };
        if let Err(why) = outline.and_then(|()| options.validate()) {
            omit(report, record, &why);
            continue;
        }
        let record_vertices = (points.len() + holes.iter().map(Vec::len).sum::<usize>()) * mapped.len();
        if count + mapped.len() > zones::MAX_ZONES || vertices + record_vertices > zones::MAX_TOTAL_POINTS {
            omit(report, record, "native board zone capacity reached");
            continue;
        }
        let first_id = match record.uuid.as_deref() {
            Some(raw) if seen_source_ids.insert(raw) => match Uuid::parse_str(raw) {
                Ok(id) if !id.is_nil() => id,
                Err(_) if raw.len() == 8 && raw.bytes().all(|digit| digit.is_ascii_hexdigit()) => record_ids.timestamp("zone", raw)?,
                _ => {
                    omit(report, record, "invalid zone identifier");
                    continue;
                }
            },
            Some(_) => {
                omit(report, record, "duplicate zone identifier");
                continue;
            }
            None => record_ids.id("zone", &(&record.layers, &points, &holes, net, &options))?,
        };
        if !ids.insert(first_id) {
            omit(report, record, "duplicate zone identifier");
            continue;
        }
        count += mapped.len();
        vertices += record_vertices;
        pending.push((record, anchor, first_id, mapped, points, holes, options));
    }
    if pending.is_empty() {
        return Ok(());
    }
    let promoted = project.promote_imported_net_anchors(pending.iter().map(|(_, anchor, ..)| anchor.clone()).collect::<BTreeSet<_>>())?;
    let mut imported = Vec::with_capacity(count);
    let layer_names: BTreeMap<_, _> = layers.iter().map(|(&name, &id)| (id, name)).collect();
    let mut references = BTreeMap::new();
    let mut imported_records = 0;
    for (record, anchor, first, layers, points, holes, options) in pending {
        let Some(&net) = promoted.get(&anchor) else {
            omit(report, record, "the schematic net cannot be persisted");
            continue;
        };
        imported_records += 1;
        for (index, layer) in layers.into_iter().enumerate() {
            let id = if index == 0 { first } else { record_ids.id("zone-layer", &(first, layer_names[&layer]))? };
            references.insert(id, (record, layer_names[&layer]));
            imported.push(Zone {
                id,
                layers: vec![layer],
                net,
                points: points.clone(),
                holes: holes.clone(),
                options: options.clone(),
                outline_tie: None,
            });
        }
        for note in &record.omissions {
            report.note(&format!("{}: {note}", record.label));
        }
        if min_width(record).is_none() {
            report.note(&format!("{}: minimum fill thickness outside 0.01–10 mm left out", record.label));
        }
        if !matches!(record.cached_fill, CachedFill::Missing) {
            report.note(&format!("{}: cached KiCad fill left out of the saved native project", record.label));
        }
    }
    imported.sort_by_key(|zone| zone.id);
    Arc::make_mut(&mut project.board).zones = imported;
    zones::validate(project).map_err(CommandError::InvalidParams)?;
    if !references.is_empty() {
        compare_fill(project, &references, imported_records == source_count, report);
    }
    Ok(())
}

/// Drop holes too small to matter from an imported area, with a note naming it, so the area
/// itself is kept.
pub(super) fn note_negligible_holes(label: &str, holes: &mut Vec<Vec<Point>>, report: &mut Report) {
    match zones::drop_negligible_holes(holes) {
        0 => {}
        1 => report.note(&format!("{label}: a hole smaller than 1 µm² was filled in")),
        count => report.note(&format!("{label}: {count} holes smaller than 1 µm² were filled in")),
    }
}

/// Replace the board's pour keepouts with the supported areas from a nonempty source.
/// Return the number of fully represented source records for the cached-fill comparison.
/// An area stored with omitted restrictions contributes zero. A missing board setup or
/// a failure validating the resulting collection returns an error.
pub(super) fn import_pour_keepouts(
    project: &mut Project,
    source: &[pcbcraft_kicad::board::PourKeepout],
    copper: &[String],
    report: &mut Report,
) -> Result<usize, CommandError> {
    use crate::board::zones::{MAX_POUR_KEEPOUTS, PourKeepout};

    if source.is_empty() {
        return Ok(0);
    }
    let setup = project.board.setup.as_ref().ok_or_else(|| CommandError::InvalidParams("imported board has no setup".into()))?;
    let layers: BTreeMap<_, _> = copper.iter().zip(setup.copper_stack()).map(|(name, layer)| (name.as_str(), layer.layer)).collect();
    let mut imported = Vec::new();
    let mut total = 0;
    let mut complete = 0;
    for area in source {
        let reject = |report: &mut Report, reason: &str| report.note(&format!("{}: {reason}; copper pour keepout left out", area.label));
        let mut mapped = Vec::new();
        for layer in &area.layers {
            if layer == "*.Cu" {
                mapped.extend(layers.values().copied());
            } else if let Some(&id) = layers.get(layer.as_str()) {
                mapped.push(id);
            } else {
                mapped.clear();
                break;
            }
        }
        mapped.sort_unstable();
        if mapped.is_empty() || mapped.windows(2).any(|pair| pair[0] == pair[1]) {
            reject(report, "keepout has unknown, non-copper or duplicate layers");
            continue;
        }
        let points = area.points.iter().map(|&point| local(point, false)).collect::<Vec<_>>();
        let mut holes = area.holes.iter().map(|ring| ring.iter().map(|&point| local(point, false)).collect::<Vec<_>>()).collect::<Vec<_>>();
        note_negligible_holes(&area.label, &mut holes, report);
        let count = points.len() + holes.iter().map(Vec::len).sum::<usize>();
        if imported.len() >= MAX_POUR_KEEPOUTS || total + count > zones::MAX_TOTAL_POINTS || area.label.len() > 512 {
            reject(report, "native keepout capacity reached");
            continue;
        }
        if let Err(reason) = zones::projected_material(&points, &holes) {
            reject(report, &reason);
            continue;
        }
        if area.unsupported_rules.is_empty() {
            complete += 1;
        } else {
            report.note(&format!("{}: additional keepout restrictions left out ({})", area.label, area.unsupported_rules.join(", ")));
        }
        total += count;
        imported.push(PourKeepout { name: area.label.clone(), layers: mapped, points, holes });
    }
    Arc::make_mut(&mut project.board).pour_keepouts = imported;
    zones::validate_pour_keepouts(project).map_err(CommandError::InvalidParams)?;
    Ok(complete)
}

/// Compare only when every source zone/layer is represented and has usable cached copper.
/// A refusal or mismatch leaves the authored records available and reports the source address.
fn compare_fill(project: &Project, references: &BTreeMap<Uuid, (&SourceZone, &str)>, complete: bool, report: &mut Report) {
    let unverified = "imported zone outlines are editable intent; native refill equivalence to KiCad is unverified";
    if references.values().all(|(zone, _)| matches!(zone.cached_fill, CachedFill::Missing)) {
        report.note(unverified);
        return;
    }
    if !complete {
        report.note("native refill comparison unavailable because at least one source zone or keepout was omitted");
        return;
    }
    let Some(view) = project.boards().next() else { return };
    let mut material = BTreeMap::new();
    let mut normalized = false;
    for (&id, &(zone, layer)) in references {
        match cached_region(zone, layer) {
            Ok((region, collapsed)) => {
                if collapsed {
                    report.note(&format!(
                        "{} on {layer}: compared cached fill after collapsing edges up to {CACHED_FILL_SHORT_EDGE_NM} nm long",
                        zone.label
                    ));
                    normalized = true;
                }
                material.insert(id, region);
            }
            Err(reason) => report.note(&format!("{} on {layer}: native refill comparison unavailable ({reason})", zone.label)),
        }
    }
    if material.len() != references.len() {
        report.note("native refill comparison requires usable cached copper on every imported zone layer");
        return;
    }
    match crate::board::fill::reference::compare(view, material) {
        Ok(result) if result.changed_zones.is_empty() && result.copper_matches => {
            let note = if normalized {
                "native refill matches island contact sets and routed copper connectivity after source cache normalization"
            } else {
                "native refill matches cached KiCad island contact sets and routed copper connectivity"
            };
            report.note(note);
        }
        Ok(result) => {
            for (&id, &(zone, layer)) in references {
                if result.changed_zones.contains(&id) {
                    report.note(&format!("{} on {layer}: native refill differs from cached KiCad island or copper contacts", zone.label));
                }
            }
            if !result.copper_matches {
                for (zone, layer) in references.values() {
                    report.note(&format!("{} on {layer}: board copper connectivity differs after native refill", zone.label));
                }
            }
        }
        Err(reason) => {
            for (zone, layer) in references.values() {
                report.note(&format!("{} on {layer}: native refill comparison unavailable ({reason})", zone.label));
            }
        }
    }
}

/// Require a real material cache on this declared layer; never assume missing means empty.
fn cached_region(zone: &SourceZone, layer: &str) -> Result<(Regions, bool), String> {
    let polygons = match &zone.cached_fill {
        CachedFill::Missing => return Err("missing cached fill".into()),
        CachedFill::Unsupported => return Err("unsupported or over-budget cached fill".into()),
        CachedFill::Polygons(polygons) => polygons,
    };
    if polygons.iter().any(|polygon| !zone.layers.contains(&polygon.layer)) {
        return Err("cached fill references an undeclared zone layer".into());
    }
    let (mut pieces, normalized): (Vec<_>, Vec<_>) = polygons
        .iter()
        .filter(|polygon| polygon.layer == layer)
        .map(|polygon| {
            let points = polygon.points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect();
            cached_polygon_region(points).map_err(|err| err.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .unzip();
    let material = match pieces.len() {
        0 | 1 => pieces.pop().ok_or("layer has no cached material")?,
        _ => Regions::union_all(&pieces).map_err(|err| err.to_string())?,
    };
    Ok((material, normalized.into_iter().any(|collapsed| collapsed)))
}

/// An axis-aligned bounding box in nanometres.
#[derive(Clone, Copy)]
struct Extent {
    min: Point,
    max: Point,
}

impl Extent {
    fn at(point: Point) -> Self {
        Self { min: point, max: point }
    }

    fn join(self, other: Self) -> Self {
        Self {
            min: Point { x_nm: self.min.x_nm.min(other.min.x_nm), y_nm: self.min.y_nm.min(other.min.y_nm) },
            max: Point { x_nm: self.max.x_nm.max(other.max.x_nm), y_nm: self.max.y_nm.max(other.max.y_nm) },
        }
    }

    /// The longer side of the box.
    fn span(self) -> i64 {
        (self.max.x_nm - self.min.x_nm).max(self.max.y_nm - self.min.y_nm)
    }
}

/// Remove the spikes and self-crossing loops of a zone outline that fit in a `limit` square, such
/// as two nearby corners placed in the wrong order. Copper that narrow can't hold the zone's
/// minimum fill width. Each remaining corner keeps the extent of what was removed at it, so an
/// excursion drawn in short steps is measured as a whole. Returns `None` when a larger loop or an
/// overlapping edge remains, when `limit` is zero, or when `pairs`, the edge comparisons left for
/// this board, runs out.
fn trim_small_loops(points: &[Point], limit: i64, pairs: &mut usize) -> Option<Vec<Point>> {
    if limit <= 0 {
        return None;
    }
    let bounds = |corners: &mut dyn Iterator<Item = Extent>| corners.reduce(Extent::join);
    let mut ring: Vec<_> = points.iter().map(|&point| (point, Extent::at(point))).collect();
    // Every pass removes at least one corner.
    for _ in 0..points.len() {
        let count = ring.len();
        if count < 3 {
            return None;
        }
        *pairs = pairs.checked_sub(count * count / 2)?;
        let spike = (0..count).find(|&i| {
            let (a, b, c) = (ring[(i + count - 1) % count].0, ring[i].0, ring[(i + 1) % count].0);
            let dot = i128::from(b.x_nm - a.x_nm) * i128::from(c.x_nm - b.x_nm) + i128::from(b.y_nm - a.y_nm) * i128::from(c.y_nm - b.y_nm);
            turn(a, b, c) == 0 && dot <= 0
        });
        if let Some(index) = spike {
            let (tip, removed) = ring.remove(index);
            let nearest = [(index + count - 2) % (count - 1), index % (count - 1)]
                .into_iter()
                .min_by_key(|&neighbor| Extent::at(tip).join(Extent::at(ring[neighbor].0)).span())?;
            ring[nearest].1 = ring[nearest].1.join(removed);
            if ring[nearest].1.span() > limit {
                return None;
            }
            continue;
        }
        let crossing = (0..count).find_map(|i| {
            let last = if i == 0 { count - 1 } else { count };
            (i + 2..last).find_map(|j| Some((i, j, crossing(ring[i].0, ring[i + 1].0, ring[j].0, ring[(j + 1) % count].0)?)))
        });
        let Some((i, j, at)) = crossing else { return Some(ring.into_iter().map(|(point, _)| point).collect()) };
        let inner = ring[i + 1..=j].to_vec();
        let outer: Vec<_> = ring[j + 1..].iter().chain(&ring[..=i]).copied().collect();
        let small = |side: &[(Point, Extent)]| {
            bounds(&mut side.iter().map(|&(point, _)| Extent::at(point)).chain([Extent::at(at)])).is_some_and(|all| all.span() <= limit)
        };
        let (kept, removed) = match (small(&inner), small(&outer)) {
            (true, false) => (outer, inner),
            (false, true) => (inner, outer),
            _ => return None,
        };
        let removed = bounds(&mut removed.iter().map(|&(_, extent)| extent).chain([Extent::at(at)]))?;
        if removed.span() > limit {
            return None;
        }
        // A corner on the crossing itself becomes a zero-length spike, which the next pass folds in.
        ring = std::iter::once((at, removed)).chain(kept).collect();
    }
    None
}

/// Twice the signed area of a triangle; zero when its corners are in line.
fn turn(a: Point, b: Point, c: Point) -> i128 {
    i128::from(b.x_nm - a.x_nm) * i128::from(c.y_nm - a.y_nm) - i128::from(b.y_nm - a.y_nm) * i128::from(c.x_nm - a.x_nm)
}

/// The nearest whole-nanometre point where two edges cross or touch. `None` when they are apart
/// or parallel.
fn crossing(a: Point, b: Point, c: Point, d: Point) -> Option<Point> {
    let (from, to) = (turn(a, b, c), turn(a, b, d));
    let apart = |one: i128, other: i128| one.signum() * other.signum() > 0;
    if from == to || apart(from, to) || apart(turn(c, d, a), turn(c, d, b)) {
        return None;
    }
    let along = from as f64 / (from - to) as f64;
    let between = |from: i64, to: i64| from + ((to - from) as f64 * along).round() as i64;
    Some(Point { x_nm: between(c.x_nm, d.x_nm), y_nm: between(c.y_nm, d.y_nm) })
}

/// The zone's minimum fill width: 0 when the source sets none, or `None` when the native zone
/// cannot hold the source value.
fn min_width(record: &SourceZone) -> Option<i64> {
    let width = record.min_width_nm.unwrap_or(0);
    (width == 0 || (MIN_WIDTH_NM..=MAX_WIDTH_NM).contains(&width)).then_some(width)
}

/// Note a skipped record with its original name or net.
fn omit(report: &mut Report, record: &SourceZone, reason: &str) {
    report.note(&format!("{}: {reason}; zone left out", record.label));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(points: &[(i64, i64)]) -> Vec<Point> {
        points.iter().map(|&(x, y)| Point { x_nm: x * 10_000, y_nm: y * 10_000 }).collect()
    }

    fn trim(points: &[Point], limit: i64) -> Option<Vec<Point>> {
        trim_small_loops(points, limit, &mut MAX_REPAIR_PAIRS.clone())
    }

    /// Corners placed out of order leave a spike or a small bow tie, and only that is removed.
    #[test]
    fn small_outline_loops_are_trimmed_and_larger_ones_refused() {
        // The last edge runs back along the first corner's diagonal.
        let spike = ring(&[(407, 421), (407, 542), (368, 581), (368, 680), (507, 680), (507, 420), (408, 420), (406, 422)]);
        let trimmed = trim(&spike, 250_000).unwrap();
        assert_eq!(trimmed, spike[..7]);
        assert!(zones::validate_outline(&spike).is_err() && zones::validate_outline(&trimmed).is_ok());

        // Two corners near the origin are swapped, so the closing edges cross.
        let bow = ring(&[(0, 1), (300, 0), (300, 200), (0, 200), (0, 0), (1, 1)]);
        assert!(zones::validate_outline(&bow).is_err());
        let trimmed = trim(&bow, 250_000).unwrap();
        assert!(zones::validate_outline(&trimmed).is_ok());
        for corner in &bow[1..4] {
            assert!(trimmed.contains(corner));
        }
        assert!(trim(&bow, 0).is_none());

        let figure_eight = ring(&[(0, 0), (300, 200), (300, 0), (0, 200)]);
        assert!(trim(&figure_eight, 250_000).is_none());
    }

    /// A spike drawn out and back in short steps counts by its full length, not by each step.
    #[test]
    fn a_segmented_retrace_is_measured_as_a_whole() {
        // One unit is 0.01 mm. The spike leaves the top left corner upwards in `steps` of 0.1 mm.
        let outline = |steps: i64| {
            let spike = (1..=steps).chain((0..steps).rev()).map(|step| (0, -10 * step));
            ring(&std::iter::once((0, 0)).chain(spike).chain([(300, 0), (300, 200), (0, 200)]).collect::<Vec<_>>())
        };
        let rectangle = ring(&[(0, 0), (300, 0), (300, 200), (0, 200)]);
        assert_eq!(trim(&outline(1), 100_000).unwrap().len(), 4);
        assert_eq!(trim(&outline(10), 100_000), None, "a 1 mm retrace is wider than 0.1 mm");
        assert_eq!(trim(&outline(10), 999_999), None);
        let trimmed = trim(&outline(10), 1_000_000).unwrap();
        assert!(trimmed.len() == 4 && rectangle.iter().all(|corner| trimmed.contains(corner)));
        // The same holds wherever the outline starts.
        for start in 0..outline(10).len() {
            let mut rotated = outline(10);
            rotated.rotate_left(start);
            assert_eq!(trim(&rotated, 100_000), None, "start {start}");
            assert_eq!(trim(&rotated, 1_000_000).map(|ring| ring.len()), Some(4), "start {start}");
        }
    }

    /// A chain of small bow ties is refused once its whole length exceeds the limit.
    #[test]
    fn a_chain_of_small_loops_is_measured_as_a_whole() {
        let chain = |loops: i64| {
            let side = |step: i64, flip: i64| (if (step + flip) % 2 == 0 { 0 } else { 10 }, -10 * step);
            let out = (0..=loops).map(|step| side(step, 0));
            let back = (0..=loops).rev().map(|step| side(step, 1));
            ring(&out.chain(back).chain([(300, 0), (300, 200), (0, 200)]).collect::<Vec<_>>())
        };
        assert!(trim(&chain(8), 200_000).is_none());
    }

    /// Without a minimum width nothing is repaired, and a spent budget stops further repairs.
    #[test]
    fn repairs_need_a_width_and_a_budget() {
        let doubled = ring(&[(0, 0), (0, 0), (300, 0), (300, 200), (0, 200)]);
        assert!(trim(&doubled, 0).is_none());
        assert_eq!(trim(&doubled, 1).unwrap().len(), 4);
        let mut pairs = 20;
        assert!(trim_small_loops(&doubled, 1, &mut pairs).is_some());
        assert!(trim_small_loops(&doubled, 1, &mut pairs).is_none());
    }
}
