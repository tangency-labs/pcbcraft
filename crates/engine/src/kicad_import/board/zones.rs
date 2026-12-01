//! Transfer supported authored zone settings using verified pad-net membership.

use super::{SourceNet, local, source_net, terminal_anchor};
use crate::{
    CommandError, Project,
    board::zones::{self, Connection, Options, Zone},
    kicad_import::Report,
    netlist::TerminalRef,
};
use pcbcraft_kicad::board::{Zone as SourceZone, ZoneConnection};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Transfer eligible zones as native outlines. Promote their net identities in a single graph
/// pass. An unsupported record leaves no partial layer expansion or persistent net.
pub(super) fn import(
    project: &mut Project,
    source: &[SourceZone],
    names: &BTreeMap<u32, String>,
    copper: &[String],
    source_nets: &BTreeMap<SourceNet<'_>, BTreeSet<TerminalRef>>,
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
    for record in source {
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
        let points = record.points.iter().map(|&point| local(point, false)).collect::<Vec<_>>();
        let defaults = Options::default();
        let options = Options {
            priority: record.priority,
            clearance_nm: record.clearance_nm,
            thermal_gap_nm: record.thermal_gap_nm.unwrap_or(defaults.thermal_gap_nm),
            spoke_width_nm: record.spoke_width_nm.unwrap_or(defaults.spoke_width_nm),
            connection: match record.connection {
                ZoneConnection::None => Connection::None,
                ZoneConnection::Solid => Connection::Solid,
                ZoneConnection::Thermal => Connection::Thermal,
            },
            remove_unconnected_islands: record.remove_unconnected_islands,
            ..defaults
        };
        if let Err(why) = zones::validate_outline(&points).and_then(|()| options.validate()) {
            omit(report, record, &why);
            continue;
        }
        let record_vertices = points.len() * mapped.len();
        if count + mapped.len() > zones::MAX_ZONES || vertices + record_vertices > zones::MAX_TOTAL_POINTS {
            omit(report, record, "native board zone capacity reached");
            continue;
        }
        let first_id = match record.uuid.as_deref() {
            Some(raw) if seen_source_ids.insert(raw) => match Uuid::parse_str(raw) {
                Ok(id) if !id.is_nil() => id,
                Err(_) if raw.len() == 8 && raw.bytes().all(|digit| digit.is_ascii_hexdigit()) => crate::fresh_id()?,
                _ => {
                    omit(report, record, "invalid zone identifier");
                    continue;
                }
            },
            Some(_) => {
                omit(report, record, "duplicate zone identifier");
                continue;
            }
            None => crate::fresh_id()?,
        };
        if !ids.insert(first_id) {
            omit(report, record, "duplicate zone identifier");
            continue;
        }
        count += mapped.len();
        vertices += record_vertices;
        pending.push((record, anchor, first_id, mapped, points, options));
    }
    if pending.is_empty() {
        return Ok(());
    }
    let promoted = project.promote_imported_net_anchors(pending.iter().map(|(_, anchor, ..)| anchor.clone()).collect::<BTreeSet<_>>())?;
    let mut imported = Vec::with_capacity(count);
    for (record, anchor, first, layers, points, options) in pending {
        let Some(&net) = promoted.get(&anchor) else {
            omit(report, record, "the schematic net cannot be persisted");
            continue;
        };
        for (index, layer) in layers.into_iter().enumerate() {
            let id = if index == 0 { first } else { crate::fresh_id()? };
            imported.push(Zone { id, layer, net, points: points.clone(), options: options.clone() });
        }
        for note in &record.omissions {
            report.note(&format!("{}: {note}", record.label));
        }
    }
    if !imported.is_empty() {
        report.note("imported zone outlines are editable intent; native refill equivalence to KiCad is unverified");
    }
    imported.sort_by_key(|zone| zone.id);
    Arc::make_mut(&mut project.board).zones = imported;
    zones::validate(project).map_err(CommandError::InvalidParams)
}

/// Note a skipped record with its original name or net.
fn omit(report: &mut Report, record: &SourceZone, reason: &str) {
    report.note(&format!("{}: {reason}; zone left out", record.label));
}
