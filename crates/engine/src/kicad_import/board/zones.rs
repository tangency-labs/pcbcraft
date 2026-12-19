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
        let holes: Vec<_> = record.holes.iter().map(|ring| ring.iter().map(|&point| local(point, false)).collect::<Vec<_>>()).collect::<Vec<_>>();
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
            && let Some(trimmed) = trim_small_loops(&points, options.min_width_nm).filter(|points| zones::validate_outline(points).is_ok())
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
            imported.push(Zone { id, layers: vec![layer], net, points: points.clone(), holes: holes.clone(), options: options.clone() });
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
        let holes = area.holes.iter().map(|ring| ring.iter().map(|&point| local(point, false)).collect::<Vec<_>>()).collect::<Vec<_>>();
        let count = points.len() + holes.iter().map(Vec::len).sum::<usize>();
        if imported.len() >= MAX_POUR_KEEPOUTS || total + count > zones::MAX_TOTAL_POINTS || area.label.len() > 512 {
            reject(report, "native keepout capacity reached");
            continue;
        }
        if let Err(reason) = zones::material(&points, &holes) {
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

/// Remove the spikes and self-crossing loops of a zone outline that fit in a `limit` square, such
/// as two nearby corners placed in the wrong order. Copper that narrow can't hold the zone's
/// minimum fill width. Returns `None` when a larger loop or an overlapping edge remains.
fn trim_small_loops(points: &[Point], limit: i64) -> Option<Vec<Point>> {
    let fits = |points: &[Point]| {
        let span = |axis: fn(&Point) -> i64| points.iter().map(axis).max().zip(points.iter().map(axis).min()).is_some_and(|(a, b)| a - b <= limit);
        span(|p| p.x_nm) && span(|p| p.y_nm)
    };
    let mut ring = points.to_vec();
    // Every pass removes at least one corner.
    for _ in 0..points.len() {
        let count = ring.len();
        if count < 3 {
            return None;
        }
        let spike = (0..count).find(|&i| {
            let (a, b, c) = (ring[(i + count - 1) % count], ring[i], ring[(i + 1) % count]);
            let dot = i128::from(b.x_nm - a.x_nm) * i128::from(c.x_nm - b.x_nm) + i128::from(b.y_nm - a.y_nm) * i128::from(c.y_nm - b.y_nm);
            turn(a, b, c) == 0 && dot <= 0
        });
        if let Some(index) = spike {
            let tip = ring.remove(index);
            let nearest = [ring[(index + count - 2) % (count - 1)], ring[index % (count - 1)]];
            if !nearest.iter().any(|&neighbor| fits(&[tip, neighbor])) {
                return None;
            }
            continue;
        }
        let crossing = (0..count).find_map(|i| {
            let last = if i == 0 { count - 1 } else { count };
            (i + 2..last).find_map(|j| Some((i, j, crossing(ring[i], ring[i + 1], ring[j], ring[(j + 1) % count])?)))
        });
        let Some((i, j, at)) = crossing else { return Some(ring) };
        let inner: Vec<_> = std::iter::once(at).chain(ring[i + 1..=j].iter().copied()).collect();
        let outer: Vec<_> = std::iter::once(at).chain(ring[j + 1..].iter().copied()).chain(ring[..=i].iter().copied()).collect();
        ring = match (fits(&inner), fits(&outer)) {
            (true, false) => outer,
            (false, true) => inner,
            _ => return None,
        };
        ring.dedup();
        if ring.len() > 1 && ring.first() == ring.last() {
            ring.pop();
        }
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

    /// Corners placed out of order leave a spike or a small bow tie, and only that is removed.
    #[test]
    fn small_outline_loops_are_trimmed_and_larger_ones_refused() {
        // The last edge runs back along the first corner's diagonal.
        let spike = ring(&[(407, 421), (407, 542), (368, 581), (368, 680), (507, 680), (507, 420), (408, 420), (406, 422)]);
        let trimmed = trim_small_loops(&spike, 250_000).unwrap();
        assert_eq!(trimmed, spike[..7]);
        assert!(zones::validate_outline(&spike).is_err() && zones::validate_outline(&trimmed).is_ok());

        // Two corners near the origin are swapped, so the closing edges cross.
        let bow = ring(&[(0, 1), (300, 0), (300, 200), (0, 200), (0, 0), (1, 1)]);
        assert!(zones::validate_outline(&bow).is_err());
        let trimmed = trim_small_loops(&bow, 250_000).unwrap();
        assert!(zones::validate_outline(&trimmed).is_ok());
        for corner in &bow[1..4] {
            assert!(trimmed.contains(corner));
        }
        assert!(trim_small_loops(&bow, 0).is_none());

        let figure_eight = ring(&[(0, 0), (300, 200), (300, 0), (0, 200)]);
        assert!(trim_small_loops(&figure_eight, 250_000).is_none());
    }
}
