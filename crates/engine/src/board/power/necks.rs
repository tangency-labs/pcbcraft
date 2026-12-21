//! Current-neck report: routed copper narrower than the width each net's authored current needs.
//!
//! Every active registry net whose own or class intent authors a maximum continuous current
//! and an allowed temperature rise gets a required width per copper layer from the inverted
//! IPC-2221A relationship ([`width_estimate`]), selected through the same single-owner rule as
//! the `min_track_width_nm` resolution. The board's routed straight and arc tracks are walked
//! once through [`BoardView::routed_segments`]; a segment of a scanned net narrower than its
//! layer's requirement is a `current_neck` finding, a pad on the same copper island whose land
//! is narrower than the requirement on a layer that island is routed on is a `pad_entry`
//! finding, and a filled pour island of the net with a throat narrower than the requirement on
//! its layer is a `pour_neck` finding.
//!
//! Unknowns stay unknown: a split net, conflicting class targets, incomplete intent, a missing
//! board counterpart, unavailable zone fill and a layer without usable copper thickness are
//! statuses, never passes. The result is an estimate that does not establish ampacity.

use super::{IPC2221_K_INNER, IPC2221_K_OUTER, MAX_LISTED, SegmentShape, StackFacts, resolve_net_membership_using, width_estimate};
use crate::{
    CommandError, Session,
    board::view::NetCounterpart,
    nets::{ClassTarget, State},
    schematic::Point,
};
use pcbcraft_geometry::planar::{Operation, Regions};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Report routed tracks, pads and filled pours narrower than each net's authored-current width.
pub const CURRENT_NECKS: &str = "pcb.analyze_current_necks";

/// Version of the current-neck report contract, raised when the report shape changes.
pub(crate) const NECK_REPORT_VERSION: u8 = 1;

/// Maximum binary-search iterations when narrowing down a pour throat's actual width.
/// 32 halvings cover any valid board width down to 1 nm.
const POUR_WIDTH_SEARCH_STEPS: usize = 32;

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
    zones_checked: usize,
    zones_unchecked: usize,
    zones_unknown: usize,
    pour_necks: usize,
}

impl NetRow {
    /// The single status of the row. Findings outrank unknowns because they are actionable,
    /// and the unknown/unchecked counts stay in the row, so a net is `ok` only when every
    /// routed segment, entered pad and authored zone was compared and none is narrower.
    fn status(&self) -> String {
        if let Some((status, _)) = self.blocked {
            status.to_owned()
        } else if self.necks + self.pad_entries + self.pour_necks > 0 {
            "necks".to_owned()
        } else if let Some(status) = &self.unknown_status {
            status.clone()
        } else if self.zones_unchecked > 0 {
            "zones_unchecked".to_owned()
        } else if self.pads_unchecked > 0 {
            "pads_unchecked".to_owned()
        } else if self.segments_checked == 0 && self.zones_checked == 0 {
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
            "zones_checked": self.zones_checked,
            "zones_unchecked": self.zones_unchecked,
            "zones_unknown": self.zones_unknown,
            "pour_necks": self.pour_necks,
        })
    }
}

/// A segment is a neck only when strictly narrower: an exact match passes, matching the
/// clearance and capacity conventions.
fn is_neck(width_nm: i64, required_nm: i64) -> bool {
    width_nm < required_nm
}

/// Erode a planar region inward by `radius`, preferring line/arc offsets and falling back to
/// general offsets for free-form curves.
fn erode(region: &Regions, radius: i64) -> Result<Regions, String> {
    if radius <= 0 {
        return Ok(region.clone());
    }
    region.offset_line_arc(-radius).or_else(|_| region.offset(-radius)).map_err(|error| error.to_string())
}

/// Center of the bounding box of the largest-area island in `region`.
fn largest_island_center(region: &Regions) -> Option<Point> {
    let mut best: Option<(f64, [f64; 4])> = None;
    for island in region.islands() {
        let Some(bounds) = island.bounds_nm() else { continue };
        let area = island.area().map(|a| a.value_nm2).unwrap_or(0.0);
        if best.is_none_or(|(best_area, _)| area > best_area) {
            best = Some((area, bounds));
        }
    }
    best.map(|(_, [x0, y0, x1, y1])| Point { x_nm: ((x0 + x1) * 0.5).round() as i64, y_nm: ((y0 + y1) * 0.5).round() as i64 })
}

/// Locate the connecting throat that disappeared between `last_ok` (1 component) and
/// `first_split` (0 or 2+ components). Subtracting a slightly grown `first_split` from
/// `last_ok` isolates the disappearing bridge filament even when it is off-center.
fn throat_location(part: &Regions, last_ok: &Regions, first_split: &Regions, gap: i64) -> Point {
    if !first_split.is_empty() {
        let grow = gap.max(1) + 100;
        if let Ok(grown) = first_split.offset_line_arc(grow).or_else(|_| first_split.offset(grow))
            && let Ok(bridge) = last_ok.boolean(&grown, Operation::Difference)
            && let Some(point) = largest_island_center(&bridge)
        {
            return point;
        }
    }
    largest_island_center(last_ok).or_else(|| largest_island_center(part)).unwrap_or(Point { x_nm: 0, y_nm: 0 })
}

/// Detect whether a filled pour island has a connecting throat (or whole-island width) narrower
/// than `required_nm`.
///
/// Eroding a connected island by `r = (required_nm - 2) / 2` preserves connectivity
/// (`region_count() == 1`) when a disc of diameter `required_nm` can pass continuously through
/// it, and splits (`region_count() >= 2`) or empties (`region_count() == 0`) it when a throat
/// or the whole island is narrower. When a bottleneck is found, a bounded binary search finds
/// its width to 1 nm and locates the disappearing throat.
fn pour_neck(region: &Regions, required_nm: i64) -> Result<Option<(i64, Point)>, String> {
    let check_radius = (required_nm - 2) / 2;
    if check_radius <= 0 || region.is_empty() {
        return Ok(None);
    }
    let mut narrowest: Option<(i64, Point)> = None;
    for part in region.islands() {
        let at_required = erode(&part, check_radius)?;
        if at_required.region_count() == 1 {
            continue;
        }
        let mut lo = 0i64;
        let mut hi = check_radius;
        let mut last_ok = part.clone();
        let mut first_split = at_required;
        for _ in 0..POUR_WIDTH_SEARCH_STEPS {
            if hi - lo <= 1 {
                break;
            }
            let mid = lo + (hi - lo) / 2;
            match erode(&part, mid) {
                Ok(eroded) if eroded.region_count() == 1 => {
                    lo = mid;
                    last_ok = eroded;
                }
                Ok(eroded) => {
                    hi = mid;
                    first_split = eroded;
                }
                Err(_) => break,
            }
        }
        let actual_width_nm = (2 * hi).clamp(1, required_nm - 1);
        let location = throat_location(&part, &last_ok, &first_split, hi - lo);
        if narrowest.is_none_or(|(best_width, _)| actual_width_nm < best_width) {
            narrowest = Some((actual_width_nm, location));
        }
    }
    Ok(narrowest)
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
                zones_checked: 0,
                zones_unchecked: 0,
                zones_unknown: 0,
                pour_necks: 0,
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

        // One walk over the board's routed segments in stored order via the shared power.rs walker.
        let mut findings = Vec::new();
        let mut island_layers: BTreeMap<usize, BTreeSet<Uuid>> = BTreeMap::new();
        for segment in view.routed_segments(&presentation) {
            let Some(&index) = by_membership.get(&segment.membership) else { continue };
            let row = &mut rows[index];
            row.segments_checked += 1;
            island_layers.entry(segment.island).or_default().insert(segment.layer);
            let Some(&(Some(required), _)) = row.layers.get(&segment.layer) else {
                row.segments_unknown += 1;
                if row.unknown_status.is_none() {
                    let status = row.layers.get(&segment.layer).and_then(|(_, report)| report["status"].as_str()).unwrap_or("unknown_thickness");
                    row.unknown_status = Some(status.to_owned());
                }
                continue;
            };
            if !is_neck(segment.width_nm, required) {
                continue;
            }
            row.necks += 1;
            let (kind, location) = match segment.shape {
                SegmentShape::Track => ("track", json!({"start": segment.start, "end": segment.end})),
                SegmentShape::Arc { center } => ("arc", json!({"start": segment.start, "end": segment.end, "center": center})),
            };
            findings.push(json!({
                "kind": "current_neck",
                "message": format!(
                    "Routed {kind} is {} nm wide; the net's authored current needs at least {required} nm on this layer (IPC-2221A estimate).",
                    segment.width_nm
                ),
                "items": [segment.id.to_string()],
                "detail": {
                    "net": row.net,
                    "layer": segment.layer,
                    "layer_class": facts.class(segment.layer).as_str(),
                    "segment": kind,
                    "actual_width_nm": segment.width_nm,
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
                            "actual_width_nm": smallest,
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

        // Filled pours: check applicable current filled copper by net and layer, and mark
        // authored zones whose current fill is unavailable so they never pass cleanly.
        let by_net: BTreeMap<Uuid, usize> =
            rows.iter().enumerate().filter(|(_, row)| row.scanned()).map(|(index, row)| (row.net, index)).collect();
        match view.filled_zones() {
            Some(Ok(fill)) => {
                for zone in &fill.zones {
                    let Some(&index) = by_net.get(&zone.net) else { continue };
                    if zone.islands.is_empty() {
                        continue;
                    }
                    let row = &mut rows[index];
                    let Some(&(Some(required), _)) = row.layers.get(&zone.layer) else {
                        row.zones_unknown += zone.islands.len();
                        if row.unknown_status.is_none() {
                            let status =
                                row.layers.get(&zone.layer).and_then(|(_, report)| report["status"].as_str()).unwrap_or("unknown_thickness");
                            row.unknown_status = Some(status.to_owned());
                        }
                        continue;
                    };
                    for island in &zone.islands {
                        match pour_neck(&island.region, required) {
                            Ok(Some((actual_width_nm, location))) => {
                                row.zones_checked += 1;
                                row.pour_necks += 1;
                                findings.push(json!({
                                    "kind": "pour_neck",
                                    "message": format!(
                                        "Filled zone {} narrows to {actual_width_nm} nm; the net's authored current needs at least {required} nm on this layer (IPC-2221A estimate).",
                                        zone.id
                                    ),
                                    "items": [zone.id.to_string()],
                                    "detail": {
                                        "net": row.net,
                                        "zone": zone.id,
                                        "layer": zone.layer,
                                        "layer_class": facts.class(zone.layer).as_str(),
                                        "actual_width_nm": actual_width_nm,
                                        "required_width_nm": required,
                                        "location": location,
                                        "basis": "current_intent",
                                        "source": row.source,
                                    },
                                }));
                            }
                            Ok(None) => row.zones_checked += 1,
                            Err(_) => row.zones_unchecked += 1,
                        }
                    }
                }
            }
            None | Some(Err(_)) => {
                for zone in view.zones() {
                    if let Some(&index) = by_net.get(&zone.net) {
                        rows[index].zones_unchecked += zone.layers.len().max(1);
                    }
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
            "zones_checked": rows.iter().map(|row| row.zones_checked).sum::<usize>(),
            "zones_unchecked": rows.iter().map(|row| row.zones_unchecked).sum::<usize>(),
            "zones_unknown": rows.iter().map(|row| row.zones_unknown).sum::<usize>(),
            "pour_necks": rows.iter().map(|row| row.pour_necks).sum::<usize>(),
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
                    "checked": ["tracks", "arc_tracks", "pad_entry", "filled_zones"],
                    "not_checked": ["vias"],
                    "assumption": "every routed segment, entered pad and filled zone island of a net carries the net's full authored current; an estimate that does not establish ampacity"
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
