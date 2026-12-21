//! Current-neck report: routed copper narrower than the width each net's authored current needs.
//!
//! Every active registry net whose own or class intent authors a maximum continuous current
//! and an allowed temperature rise gets a required width per copper layer from the inverted
//! IPC-2221A relationship ([`width_estimate`]), selected through the same single-owner rule as
//! the `min_track_width_nm` resolution. The board's routed straight and arc tracks are walked
//! once; a segment of a scanned net narrower than its layer's requirement is a `current_neck`
//! finding, and a pad on the same copper island whose land is narrower than the requirement on
//! a layer that island is routed on is a `pad_entry` finding.
//!
//! Unknowns stay unknown: a split net, conflicting class targets, incomplete intent, a missing
//! board counterpart and a layer without usable copper thickness are statuses, never passes.
//! The result is an estimate that does not establish ampacity.

use super::{IPC2221_K_INNER, IPC2221_K_OUTER, MAX_LISTED, StackFacts, resolve_net_membership_using, width_estimate};
use crate::{
    CommandError, Session,
    board::view::NetCounterpart,
    nets::{ClassTarget, State},
    schematic::Point,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Report routed tracks and pads narrower than each net's authored-current width.
pub const CURRENT_NECKS: &str = "pcb.analyze_current_necks";

/// Version of the current-neck report contract, raised when the report shape changes.
pub(crate) const NECK_REPORT_VERSION: u8 = 1;

/// Why a net with current intent was not compared against its copper.
const SHARED_COPPER: &str = "Another net with current intent resolves to the same board copper; review the board update before sizing it.";

/// One net with authored current intent and what its copper showed.
struct NetRow {
    net: Uuid,
    name: Option<String>,
    /// The owner of the intent: `{"net": id}` or `{"net_classes": [ids]}`.
    source: Value,
    current: Option<String>,
    rise: Option<String>,
    /// Set when the net's copper was not compared, with the reason a reviewer reads.
    blocked: Option<(&'static str, Option<String>)>,
    membership: Option<usize>,
    /// Required width per copper layer, with the estimate's report.
    layers: BTreeMap<Uuid, (Option<i64>, Value)>,
    segments_checked: usize,
    /// Segments on a layer without a usable requirement, with the first such layer's status.
    segments_unknown: usize,
    unknown_status: Option<String>,
    necks: usize,
    pads_checked: usize,
    pads_unchecked: usize,
    pad_entries: usize,
}

impl NetRow {
    /// The single status of the row. Findings outrank unknowns because they are actionable,
    /// and the unknown counts stay in the row, so a net is `ok` only when every routed segment
    /// and entered pad was compared and none is narrower.
    fn status(&self) -> String {
        if let Some((status, _)) = self.blocked {
            status.to_owned()
        } else if self.necks + self.pad_entries > 0 {
            "necks".to_owned()
        } else if let Some(status) = &self.unknown_status {
            status.clone()
        } else if self.pads_unchecked > 0 {
            "pads_unchecked".to_owned()
        } else if self.segments_checked == 0 {
            "unrouted".to_owned()
        } else {
            "ok".to_owned()
        }
    }

    /// Whether the net's copper is compared against its requirement.
    fn scanned(&self) -> bool {
        self.blocked.is_none() && self.membership.is_some()
    }

    fn to_json(&self, facts: &StackFacts, stack: &[Uuid]) -> Value {
        let layers: Vec<Value> = stack
            .iter()
            .filter_map(|layer| self.layers.get(layer).map(|estimate| (layer, estimate)))
            .map(|(layer, (width, report))| {
                json!({
                    "layer": layer,
                    "layer_class": facts.class(*layer).as_str(),
                    "required_width_nm": width,
                    "status": report["status"],
                    "thickness_nm": report["thickness_nm"],
                    "thickness_basis": report["thickness_basis"],
                    "thickness_source": report["thickness_source"],
                })
            })
            .collect();
        json!({
            "net": self.net,
            "name": self.name,
            "source": self.source,
            "status": self.status(),
            "reason": self.blocked.as_ref().and_then(|(_, reason)| reason.clone()),
            "current": self.current.as_ref().map(|value| json!({"value": value, "unit": "A", "provenance": "authored"})),
            "temperature_rise": self.rise.as_ref().map(|value| json!({"value": value, "unit": "K", "provenance": "authored"})),
            "layers": layers,
            "segments_checked": self.segments_checked,
            "segments_unknown": self.segments_unknown,
            "necks": self.necks,
            "pads_checked": self.pads_checked,
            "pads_unchecked": self.pads_unchecked,
            "pad_entries": self.pad_entries,
        })
    }
}

/// A routed segment's geometry kind and location.
#[derive(Clone, Copy)]
enum Shape {
    Track,
    Arc { center: Point },
}

/// A segment is a neck only when strictly narrower: an exact match passes, matching the
/// clearance and capacity conventions.
fn is_neck(width_nm: i64, required_nm: i64) -> bool {
    width_nm < required_nm
}

impl Session {
    /// Compare every routed segment and entered pad of each net with authored current intent
    /// against the IPC-2221A width that intent requires, without changing revision, history or
    /// saved bytes. The result remains available when MCP suppresses ordinary project inspection.
    pub(crate) fn current_necks_query(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let presentation = view.copper_presentation(false).map_err(CommandError::Unavailable)?;
        let setup = view.setup();
        let facts = StackFacts::collect(setup);
        let stack: Vec<Uuid> = setup.map(|setup| setup.copper_stack().map(|layer| layer.layer).collect()).unwrap_or_default();
        let counterparts = view.net_counterparts();

        // Collect requirements: one probe per net selects the owner, then the per-layer
        // estimate is shared by every net with the same inputs.
        let mut estimates: BTreeMap<(String, String, Uuid), (Option<i64>, Value)> = BTreeMap::new();
        let mut records: Vec<_> = project.net_registry.records.iter().filter(|record| matches!(record.state, State::Active {})).collect();
        records.sort_by_key(|record| record.id);
        let mut rows = Vec::new();
        let mut nets_without_intent = 0usize;
        for record in records {
            let classes: BTreeSet<Uuid> = record.class_bindings.iter().map(|binding| binding.class).collect();
            let Some((_, probe)) = project.width_target(record, &classes, setup, None) else {
                nets_without_intent += 1;
                continue;
            };
            let text = |key: &str| probe[key].as_str().map(str::to_owned);
            let mut row = NetRow {
                net: record.id,
                name: None,
                source: probe["source"].clone(),
                current: text("current_a"),
                rise: text("rise_k"),
                blocked: None,
                membership: None,
                layers: BTreeMap::new(),
                segments_checked: 0,
                segments_unknown: 0,
                unknown_status: None,
                necks: 0,
                pads_checked: 0,
                pads_unchecked: 0,
                pad_entries: 0,
            };
            match probe["status"].as_str() {
                // Complete inputs: a requirement exists once a layer is chosen.
                Some("layer_required") => {}
                Some("needs_review") => row.blocked = Some(("needs_review", None)),
                Some("conflicting_classes") => row.blocked = Some(("conflicting_classes", None)),
                Some("incomplete_intent") => row.blocked = Some(("incomplete_intent", None)),
                // Any other probe outcome is not a usable requirement, never a pass.
                _ => row.blocked = Some(("needs_review", None)),
            }
            let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: record.id };
            let mut pending = false;
            let resolved = resolve_net_membership_using(project, &target, |index| {
                let found = counterparts.schematic_to_board(index);
                pending = found == NetCounterpart::PendingUpdate;
                found
            });
            match resolved {
                Ok((membership, _)) => {
                    row.membership = Some(membership);
                    row.name = view.net_membership_name(membership);
                }
                Err(error) if row.blocked.is_none() => {
                    row.blocked = Some((if pending { "pending_update" } else { "no_board_counterpart" }, Some(error.to_string())));
                }
                Err(_) => {}
            }
            if row.blocked.is_none()
                && let (Some(current), Some(rise)) = (row.current.clone(), row.rise.clone())
            {
                for &layer in &stack {
                    let estimate =
                        estimates.entry((current.clone(), rise.clone(), layer)).or_insert_with(|| width_estimate(setup, layer, &current, &rise));
                    row.layers.insert(layer, estimate.clone());
                }
            }
            rows.push(row);
        }

        // Two nets with intent on one copper membership cannot be sized apart: neither is
        // compared, and both say why.
        let mut owners: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (index, row) in rows.iter().enumerate() {
            if let (true, Some(membership)) = (row.scanned(), row.membership) {
                owners.entry(membership).or_default().push(index);
            }
        }
        let mut by_membership: BTreeMap<usize, usize> = BTreeMap::new();
        for (membership, indices) in owners {
            if let [only] = indices.as_slice() {
                by_membership.insert(membership, *only);
            } else {
                for index in indices {
                    rows[index].blocked = Some(("needs_review", Some(SHARED_COPPER.to_owned())));
                    rows[index].layers.clear();
                }
            }
        }

        // One walk over the board's routed segments in stored order.
        let mut findings = Vec::new();
        let mut island_layers: BTreeMap<usize, BTreeSet<Uuid>> = BTreeMap::new();
        let straight = view.tracks().iter().map(|track| (track.id, track.layer, track.width_nm, track.start, track.end, Shape::Track));
        let curved = view.arc_tracks().iter().map(|arc| (arc.id, arc.layer, arc.width_nm, arc.start, arc.end, Shape::Arc { center: arc.center }));
        for (id, layer, width_nm, start, end, shape) in straight.chain(curved) {
            let Some(island) = presentation.copper.island_for(&id) else { continue };
            let Some(Some(membership)) = presentation.net_memberships.get(island) else { continue };
            let Some(&index) = by_membership.get(membership) else { continue };
            let row = &mut rows[index];
            row.segments_checked += 1;
            island_layers.entry(island).or_default().insert(layer);
            let Some(&(Some(required), _)) = row.layers.get(&layer) else {
                row.segments_unknown += 1;
                if row.unknown_status.is_none() {
                    let status = row.layers.get(&layer).and_then(|(_, report)| report["status"].as_str()).unwrap_or("unknown_thickness");
                    row.unknown_status = Some(status.to_owned());
                }
                continue;
            };
            if !is_neck(width_nm, required) {
                continue;
            }
            row.necks += 1;
            let (kind, location) = match shape {
                Shape::Track => ("track", json!({"start": start, "end": end})),
                Shape::Arc { center } => ("arc", json!({"start": start, "end": end, "center": center})),
            };
            findings.push(json!({
                "kind": "current_neck",
                "message": format!(
                    "Routed {kind} is {width_nm} nm wide; the net's authored current needs at least {required} nm on this layer (IPC-2221A estimate)."
                ),
                "items": [id.to_string()],
                "detail": {
                    "net": row.net,
                    "layer": layer,
                    "layer_class": facts.class(layer).as_str(),
                    "segment": kind,
                    "actual_width_nm": width_nm,
                    "required_width_nm": required,
                    "location": location,
                    "basis": "current_intent",
                    "source": row.source,
                },
            }));
        }

        // Pad entry: pads on an island the net is routed on, compared on the routed layers.
        for footprint in view.footprints() {
            for pad in &footprint.pads {
                let Some(&island) = presentation.copper.pads.get(&(footprint.id.clone(), pad.number.clone())) else { continue };
                let Some(layers) = island_layers.get(&island) else { continue };
                let Some(Some(membership)) = presentation.net_memberships.get(island) else { continue };
                let Some(&index) = by_membership.get(membership) else { continue };
                let row = &mut rows[index];
                // A center-only marker has no manufactured copper to compare: counted, never passed.
                if pad.copper.is_none() {
                    row.pads_unchecked += 1;
                    continue;
                }
                row.pads_checked += 1;
                for &layer in layers {
                    let (Some(land), Some(&(Some(required), _))) = (pad.copper_land_on(layer), row.layers.get(&layer)) else { continue };
                    let smallest = land.size_nm.0.min(land.size_nm.1);
                    if !is_neck(smallest, required) {
                        continue;
                    }
                    row.pad_entries += 1;
                    let item = format!("{}:{}", footprint.id, pad.number);
                    findings.push(json!({
                        "kind": "pad_entry",
                        "message": format!(
                            "Pad {item} is {smallest} nm across at its narrowest; the net's authored current needs at least {required} nm on this layer (IPC-2221A estimate)."
                        ),
                        "items": [item],
                        "detail": {
                            "net": row.net,
                            "layer": layer,
                            "layer_class": facts.class(layer).as_str(),
                            "footprint": footprint.id,
                            "component": footprint.component,
                            "pad": pad.number,
                            "pad_min_dimension_nm": smallest,
                            "required_width_nm": required,
                            "location": land.center,
                            "basis": "current_intent",
                            "source": row.source,
                        },
                    }));
                }
            }
        }

        let totals = json!({
            "nets_with_intent": rows.len(),
            "nets_scanned": rows.iter().filter(|row| row.scanned()).count(),
            "segments_checked": rows.iter().map(|row| row.segments_checked).sum::<usize>(),
            "segments_unknown": rows.iter().map(|row| row.segments_unknown).sum::<usize>(),
            "necks": rows.iter().map(|row| row.necks).sum::<usize>(),
            "pads_checked": rows.iter().map(|row| row.pads_checked).sum::<usize>(),
            "pads_unchecked": rows.iter().map(|row| row.pads_unchecked).sum::<usize>(),
            "pad_entries": rows.iter().map(|row| row.pad_entries).sum::<usize>(),
            "nets_without_intent": nets_without_intent,
        });
        // Findings are the actionable rows, so they are listed first from half the shared
        // budget and net rows fill the remainder, matching the track-capacity report.
        let total_findings = findings.len();
        let total_nets = rows.len();
        let listed_findings = total_findings.min(MAX_LISTED / 2);
        let listed_nets = total_nets.min(MAX_LISTED - listed_findings);
        let nets: Vec<Value> = rows.iter().take(listed_nets).map(|row| row.to_json(&facts, &stack)).collect();
        Ok(json!({
            "revision": self.revision(),
            "current_necks": {
                "version": NECK_REPORT_VERSION,
                "board": board,
                "method": {
                    "name": "ipc2221a_fig6_4_v1",
                    "formula": "I = k * temperature_rise^0.44 * area_mil^0.725, solved for the smallest whole-nanometre width at each layer's copper thickness",
                    "constants": {"outer_k": IPC2221_K_OUTER, "inner_k": IPC2221_K_INNER},
                    "requirement": "authored maximum continuous current and allowed temperature rise of each net; net intent over class intent, conflicting classes are reported and never tie-broken",
                    "thickness": "finished copper thickness, else the stated base foil, named per layer; never a weight conversion",
                    "sources": [
                        "IPC-2221B figure 6-4 current-capacity chart",
                        "https://www.smps.us/pcb-calculator.html",
                        "https://projectslearner.com/pcb-design/trace-width-current-ipc2221"
                    ],
                    "checked": ["tracks", "arc_tracks", "pad_entry"],
                    "not_checked": ["vias", "zones"],
                    "assumption": "every routed segment and entered pad of a net carries the net's full authored current; an estimate that does not establish ampacity"
                },
                "nets": nets,
                "net_total": total_nets,
                "nets_omitted": total_nets - listed_nets,
                "findings": findings.into_iter().take(listed_findings).collect::<Vec<_>>(),
                "finding_total": total_findings,
                "findings_omitted": total_findings - listed_findings,
                "totals": totals,
            }
        }))
    }
}

#[cfg(test)]
mod tests;
