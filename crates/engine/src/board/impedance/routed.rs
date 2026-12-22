//! `pcb.solve_routed_net`: read-only per-segment impedance solve of one addressed routed net.
//!
//! Collects every non-zero-length straight and circular-arc track belonging to the net, groups
//! them deterministically by `(copper layer in stack order, width_nm)`, and delegates each group
//! to the existing reusable impedance calculation paths:
//! - outer copper layers -> [`super::command::estimate_outer_report`] (Hammerstad-Jensen microstrip,
//!   identical to `pcb.estimate_impedance`);
//! - inner copper layers with bracketing reference layers -> [`super::calculate_impedance`] with
//!   [`super::command_solver`] (Cohn symmetric/asymmetric stripline, identical to
//!   `pcb.calculate_impedance`);
//! - layers without a registered model, missing reference planes, hatched references or missing
//!   stackup inputs -> explicit `unsupported` or `missing_input` status with reasons and no Z0.
//!
//! Nearest-neighbour proximity on each layer is reported strictly as geometry only (edge-to-edge
//! distance within a bounded search radius, keeping identified other-net copper separate from
//! unknown-membership and conflicting-net copper); no coupled impedance is computed.
//! No result is ever marked `qualified` or `field-solved`.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    CalculationMode, CalculationStatus, DielectricSelector, ImpedanceRequest, ImpedanceSolver, REPORT_VERSION, Topology, UNVERIFIED_LABEL,
    UnimplementedModelSolver, calculate_impedance, check_selector_shape,
    command::{
        CoverRequest, OuterEstimateOptions, SectionOverrides, estimate_outer_report, outer_reference_is_hatched, parse_cover,
        segments_hit_hatched_zone,
    },
    command_solver, copper_stratum_index,
};
use crate::{
    CommandError, Session,
    board::{
        arc::ArcTrack,
        clearance::{BoardGeometry, Cached, ObjectKind},
        padstack::copper_order,
        power::{net_target_anchor, resolve_net_membership, voltage_drop::graph::track_length_nm},
        reference_intent::ReferenceProfile,
        setup::{BoardSetup, CopperRole, Side, Stratum},
        track::Track,
        view::{BoardTarget, BoardView},
        work::{Progress, Source},
    },
    nets::ClassTarget,
};

/// Read-only per-segment impedance solve of one addressed routed net.
pub const SOLVE_ROUTED_NET: &str = "pcb.solve_routed_net";

/// Default search radius for geometry-only nearest-neighbour copper edge distance (1 mm).
pub const DEFAULT_COUPLING_SEARCH_NM: i64 = 1_000_000;

/// Maximum accepted search radius for geometry-only nearest-neighbour distance (100 mm).
pub const MAX_COUPLING_SEARCH_NM: i64 = 100_000_000;

/// Default maximum number of segment groups returned per page.
pub const DEFAULT_GROUP_LIMIT: usize = 100;

/// Maximum accepted `limit` for groups per page.
pub const MAX_GROUP_LIMIT: usize = 200;

/// Maximum track or arc UUIDs emitted in one group row so a single group stays well below the
/// live transport frame limit. Exact counts are always reported in `track_count` / `arc_count`.
pub const MAX_GROUP_SEGMENT_IDS: usize = 1_024;

/// Maximum serialized bytes for one `pcb.solve_routed_net` reply payload, leaving headroom below
/// the 16 MiB live MCP frame limit (`pcbcraft_mcp::live::MAX_REPLY_BYTES`).
pub const MAX_REPLY_BYTES: usize = 12 << 20;

/// Each visit includes at most one exact contour gap. Shared across all groups in a page.
const MAX_COUPLING_VISITS: usize = 65_536;

/// Allowed top-level parameter names for `pcb.solve_routed_net`.
const ALLOWED_PARAMS: [&str; 9] = ["board", "target", "mode", "selector", "cover", "profile", "search_nm", "offset", "limit"];

/// Valid wire-level solve modes for `pcb.solve_routed_net`.
const MODES: [&str; 1] = ["single"];

/// Validate the optional `mode` parameter before dispatch.
pub(crate) fn validate_routed_mode(value: &Value) -> Result<(), &'static str> {
    value.as_str().filter(|mode| MODES.contains(mode)).map(|_| ()).ok_or("must be \"single\"")
}

/// Published schema for `pcb.solve_routed_net`'s `mode` parameter.
pub(crate) fn routed_mode_schema() -> Value {
    json!({"type":"string","enum":MODES})
}

/// Validate the optional `search_nm` coupling search radius before dispatch.
pub(crate) fn validate_coupling_search(value: &Value) -> Result<(), &'static str> {
    value
        .as_i64()
        .filter(|nm| (1..=MAX_COUPLING_SEARCH_NM).contains(nm))
        .map(|_| ())
        .ok_or("must be a whole number of nanometres from 1 to 100000000")
}

/// Published schema for `pcb.solve_routed_net`'s `search_nm` parameter.
pub(crate) fn coupling_search_schema() -> Value {
    json!({"type":"integer","minimum":1,"maximum":MAX_COUPLING_SEARCH_NM})
}

/// Validate the optional `limit` group page size before dispatch.
pub(crate) fn validate_group_limit(value: &Value) -> Result<(), &'static str> {
    value.as_u64().filter(|limit| (1..=MAX_GROUP_LIMIT as u64).contains(limit)).map(|_| ()).ok_or("must be an integer page size from 1 to 200")
}

/// Published schema for `pcb.solve_routed_net`'s `limit` parameter.
pub(crate) fn group_limit_schema() -> Value {
    json!({"type":"integer","minimum":1,"maximum":MAX_GROUP_LIMIT})
}

/// One routed segment group sharing a copper layer and trace width.
struct SegmentGroup<'a> {
    layer: Uuid,
    layer_name: String,
    width_nm: i64,
    length_nm: f64,
    tracks: Vec<&'a Track>,
    arcs: Vec<&'a ArcTrack>,
    item_indices: Vec<usize>,
}

/// Resolved result for one segment group.
struct GroupOutcome {
    topology: Option<Topology>,
    status: &'static str,
    reasons: Vec<String>,
    result: Value,
}

/// Geometry-only nearest copper edge distance summary for one group, keeping identified other-net
/// copper separate from unknown-membership and conflicting-net copper.
struct CouplingSummary {
    search_nm: i64,
    nearest_gap_nm: Option<i64>,
    nearest_unknown_gap_nm: Option<i64>,
    nearest_conflicting_gap_nm: Option<i64>,
    truncated: bool,
}

/// Build an explicit `missing_input` or `unsupported` report object when no solver was invoked.
fn fallback_group_result(board: BoardTarget, status: &'static str, reasons: &[String]) -> Value {
    let method = serde_json::to_value(UnimplementedModelSolver.method()).unwrap_or(Value::Null);
    json!({
        "version": REPORT_VERSION,
        "board": board,
        "status": status,
        "reasons": reasons,
        "unverified": true,
        "label": UNVERIFIED_LABEL,
        "method": method,
    })
}

/// Human-readable layer name from board setup, falling back to the layer UUID string.
fn setup_layer_name(setup: &BoardSetup, layer: Uuid) -> String {
    setup.layers().iter().find(|record| record.id == layer).map_or_else(|| layer.to_string(), |record| record.name.clone())
}

/// Resolve the two bracketing reference layers for an inner copper stratum, either from an
/// explicit board-local reference profile or from the stackup's adjacent copper strata.
fn resolve_inner_references(setup: &BoardSetup, signal_idx: usize, layer: Uuid, profile: Option<&ReferenceProfile>) -> Result<(Uuid, Uuid), String> {
    if let Some(profile) = profile {
        let Some(mapping) = profile.signal(layer) else {
            return Err("the selected reference profile does not define references for this inner signal layer; no registered model".to_owned());
        };
        let (Some(above), Some(below)) = (mapping.above, mapping.below) else {
            return Err(
                "the selected reference profile does not define both above and below reference layers for this inner signal layer; no registered model"
                    .to_owned(),
            );
        };
        return Ok((above.layer, below.layer));
    }
    let strata = &setup.stackup().strata;
    let front_stratum = signal_idx.checked_sub(2).and_then(|idx| strata.get(idx));
    let back_stratum = strata.get(signal_idx + 2);
    let (Some(Stratum::Copper { layer: front_ref, role: front_role, .. }), Some(Stratum::Copper { layer: back_ref, role: back_role, .. })) =
        (front_stratum, back_stratum)
    else {
        return Err("inner copper layer lacks adjacent copper layers above and below; no registered model".to_owned());
    };
    let mut signal_neighbors = Vec::new();
    if *front_role == Some(CopperRole::Signal) {
        signal_neighbors.push(format!("above layer '{}' has role signal", setup_layer_name(setup, *front_ref)));
    }
    if *back_role == Some(CopperRole::Signal) {
        signal_neighbors.push(format!("below layer '{}' has role signal", setup_layer_name(setup, *back_ref)));
    }
    if !signal_neighbors.is_empty() {
        return Err(format!("inner copper layer lacks bracketing reference planes ({}); no registered model", signal_neighbors.join("; ")));
    }
    Ok((*front_ref, *back_ref))
}

/// Validate an explicit reference profile for an outer copper layer against the adjacent copper
/// stratum that outer microstrip models.
fn validate_outer_profile(setup: &BoardSetup, side: Side, layer: Uuid, profile: &ReferenceProfile) -> Result<(), String> {
    let Some(mapping) = profile.signal(layer) else {
        return Err("the selected reference profile does not define a reference for this outer signal layer; no registered model".to_owned());
    };
    let strata = &setup.stackup().strata;
    let (expected_ref, chosen) = match side {
        Side::Front => (strata.get(2), mapping.below),
        Side::Back => (strata.len().checked_sub(3).and_then(|idx| strata.get(idx)), mapping.above),
    };
    let Some(chosen) = chosen else {
        return Err(
            "the selected reference profile does not define the adjacent reference layer for this outer signal layer; no registered model".to_owned()
        );
    };
    match expected_ref {
        Some(Stratum::Copper { layer: adj, .. }) if *adj == chosen.layer => Ok(()),
        _ => {
            Err("the selected reference profile's reference layer is not immediately adjacent to this outer signal layer; no registered model"
                .to_owned())
        }
    }
}

/// Validate the adjacent reference copper layer for an outer copper stratum, either from an
/// explicit board-local reference profile or from the stackup's inward copper stratum (refusing
/// an explicit `signal` copper role).
fn validate_outer_reference(setup: &BoardSetup, side: Side, layer: Uuid, profile: Option<&ReferenceProfile>) -> Result<(), String> {
    if let Some(profile) = profile {
        return validate_outer_profile(setup, side, layer, profile);
    }
    let strata = &setup.stackup().strata;
    let (direction, inward) = match side {
        Side::Front => ("below", strata.get(2)),
        Side::Back => ("above", strata.len().checked_sub(3).and_then(|idx| strata.get(idx))),
    };
    let Some(Stratum::Copper { layer: ref_layer, role, .. }) = inward else {
        return Err("outer copper layer lacks an adjacent reference copper layer; no registered model".to_owned());
    };
    if *role == Some(CopperRole::Signal) {
        return Err(format!(
            "outer copper layer lacks an adjacent reference plane ({direction} layer '{}' has role signal); no registered model",
            setup_layer_name(setup, *ref_layer)
        ));
    }
    Ok(())
}

/// Extract the wire-level status label from a serialized report value.
fn report_status(value: &Value) -> &'static str {
    match value.get("status").and_then(Value::as_str) {
        Some("estimated") => "estimated",
        Some("missing_input") => "missing_input",
        _ => "unsupported",
    }
}

/// Extract human-readable reasons from a serialized report value.
fn report_reasons(value: &Value) -> Vec<String> {
    value
        .get("reasons")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(|item| item.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

/// Solve one segment group through the existing reusable impedance calculation paths.
fn solve_group(
    view: BoardView<'_>,
    board: BoardTarget,
    group: &SegmentGroup<'_>,
    selector: &DielectricSelector,
    cover: Option<Option<CoverRequest>>,
    profile: Option<&ReferenceProfile>,
) -> Result<GroupOutcome, CommandError> {
    let Some(setup) = view.setup() else {
        let reasons = vec!["board has no initialized stackup setup".to_owned()];
        return Ok(GroupOutcome {
            topology: None,
            status: "missing_input",
            result: fallback_group_result(board, "missing_input", &reasons),
            reasons,
        });
    };

    let strata = &setup.stackup().strata;
    let Some(signal_idx) = copper_stratum_index(setup, group.layer) else {
        let reasons = vec!["layer is not a copper stratum in the board stackup; no registered model".to_owned()];
        return Ok(GroupOutcome { topology: None, status: "unsupported", result: fallback_group_result(board, "unsupported", &reasons), reasons });
    };

    // Outer copper layers -> Hammerstad-Jensen microstrip via the shared estimate_outer_report helper.
    if signal_idx == 0 || signal_idx + 1 == strata.len() {
        let side = if signal_idx == 0 { Side::Front } else { Side::Back };
        if let Err(reason) = validate_outer_reference(setup, side, group.layer, profile) {
            let reasons = vec![reason];
            return Ok(GroupOutcome {
                topology: None,
                status: "unsupported",
                result: fallback_group_result(board, "unsupported", &reasons),
                reasons,
            });
        }
        let rep_track = (group.tracks.len() == 1 && group.arcs.is_empty()).then(|| group.tracks[0]);
        let hatched = outer_reference_is_hatched(view, setup, side, &group.tracks, &group.arcs);
        let result = estimate_outer_report(
            view,
            setup,
            OuterEstimateOptions {
                board,
                layer: group.layer,
                width_nm: group.width_nm,
                track: rep_track,
                width_source: "track",
                hatched_override: Some(hatched),
                overrides: SectionOverrides::default(),
                requested_cover: cover,
                target: None,
                error_bound: None,
            },
        )?;
        let status = report_status(&result);
        let reasons = report_reasons(&result);
        return Ok(GroupOutcome { topology: Some(Topology::SurfaceMicrostrip), status, reasons, result });
    }

    // Inner copper layers -> Cohn symmetric or asymmetric stripline via calculate_impedance.
    let (front_ref, back_ref) = match resolve_inner_references(setup, signal_idx, group.layer, profile) {
        Ok(refs) => refs,
        Err(reason) => {
            let reasons = vec![reason];
            return Ok(GroupOutcome {
                topology: None,
                status: "unsupported",
                result: fallback_group_result(board, "unsupported", &reasons),
                reasons,
            });
        }
    };

    if segments_hit_hatched_zone(view, front_ref, &group.tracks, &group.arcs) || segments_hit_hatched_zone(view, back_ref, &group.tracks, &group.arcs)
    {
        let reasons = vec!["an adjacent reference layer has a hatched zone; stripline requires unbroken reference planes".to_owned()];
        return Ok(GroupOutcome { topology: None, status: "unsupported", result: fallback_group_result(board, "unsupported", &reasons), reasons });
    }

    let front_adjacent =
        signal_idx.checked_sub(2).and_then(|idx| strata.get(idx)).is_some_and(|s| matches!(s, Stratum::Copper { layer, .. } if *layer == front_ref));
    let back_adjacent = strata.get(signal_idx + 2).is_some_and(|s| matches!(s, Stratum::Copper { layer, .. } if *layer == back_ref));
    let topology = if front_adjacent && back_adjacent {
        let front_h = strata.get(signal_idx - 1).and_then(Stratum::thickness_nm);
        let back_h = strata.get(signal_idx + 1).and_then(Stratum::thickness_nm);
        if front_h.is_some() && front_h == back_h { Topology::SymmetricStripline } else { Topology::AsymmetricStripline }
    } else {
        Topology::AsymmetricStripline
    };

    let request = ImpedanceRequest {
        signal_layer: group.layer,
        reference_layers: vec![front_ref, back_ref],
        topology,
        mode: CalculationMode::Forward,
        width_nm: Some(group.width_nm),
        gap_nm: None,
        target_z0_milliohm: None,
        target_zdiff_milliohm: None,
        selector: selector.clone(),
        model: None,
        cover_height_nm: None,
        cover_dk_millionths: None,
        uncoated: false,
    };
    let mut evaluated = calculate_impedance(Some(setup), &request, command_solver(topology))?;
    evaluated.board = Some(board);
    // Built-in routed-net solves are always closed-form estimates, never field-solved or qualified.
    debug_assert!(!matches!(evaluated.status, CalculationStatus::Qualified | CalculationStatus::External));
    let status = match evaluated.status {
        CalculationStatus::Estimated => "estimated",
        CalculationStatus::MissingInput => "missing_input",
        CalculationStatus::Unsupported | CalculationStatus::Qualified | CalculationStatus::External => "unsupported",
    };
    let reasons = evaluated.reasons.clone();
    let result =
        serde_json::to_value(&evaluated).map_err(|error| CommandError::Unavailable(format!("failed to encode impedance result: {error}")))?;
    Ok(GroupOutcome { topology: Some(topology), status, reasons, result })
}

/// Find the smallest edge-to-edge copper separation (in nm) from any segment in `group` to
/// non-same-net copper on the same layer within `search_nm`, keeping identified foreign-net
/// copper (`intended_nets = [other_net]`) distinct from unknown-membership (`intended_nets = []`)
/// and conflicting-net (`intended_nets.len() > 1`) copper while consuming from the shared
/// per-request object visit budget. Geometry only; no coupled impedance is computed.
fn nearest_other_net_gap(
    geometry: &BoardGeometry,
    membership: usize,
    layer: Uuid,
    item_indices: &[usize],
    search_nm: i64,
    remaining_budget: &mut usize,
) -> CouplingSummary {
    let mut best_other: Option<f64> = None;
    let mut best_unknown: Option<f64> = None;
    let mut best_conflicting: Option<f64> = None;
    let mut truncated = false;
    let search_f64 = search_nm as f64;
    'group_items: for &item_idx in item_indices {
        // Scan a bounded slice of the already resolved geometry. An indexed query would
        // collect and sort all hits before we could charge even the first exclusion.
        let count = geometry.items.len().min(*remaining_budget);
        if count == 0 {
            truncated = true;
            break;
        }
        let item = &geometry.items[item_idx];
        let bounds = item.contour.bounds();
        for (other_idx, other) in geometry.items[..count].iter().enumerate() {
            *remaining_budget -= 1;
            if other_idx == item_idx {
                continue;
            }
            if other.mechanical || !other.layers.contains(&layer) || other.island == item.island {
                continue;
            }
            let target = match other.intended_nets.as_slice() {
                [net] if *net == membership => continue,
                [_] => &mut best_other,
                [] => &mut best_unknown,
                _ => &mut best_conflicting,
            };
            if *target == Some(0.0) {
                continue;
            }
            let limit = target.map_or(search_f64, |best| best.min(search_f64));
            let ob = other.contour.bounds();
            if bounds[0] > ob[2] + limit || ob[0] > bounds[2] + limit || bounds[1] > ob[3] + limit || ob[1] > bounds[3] + limit {
                continue;
            }
            let gap = item.contour.gap(&other.contour).max(0.0);
            if gap <= search_f64 && target.is_none_or(|best| gap < best) {
                *target = Some(gap);
                if best_other == Some(0.0) && best_unknown == Some(0.0) && best_conflicting == Some(0.0) {
                    break 'group_items;
                }
            }
        }
        if count < geometry.items.len() {
            truncated = true;
            break;
        }
    }
    let round_nm = |gap: Option<f64>| gap.map(|value| value.round() as i64);
    CouplingSummary {
        search_nm,
        nearest_gap_nm: round_nm(best_other),
        nearest_unknown_gap_nm: round_nm(best_unknown),
        nearest_conflicting_gap_nm: round_nm(best_conflicting),
        truncated,
    }
}

/// Count compact JSON bytes without allocating a second copy.
fn json_bytes(value: &impl Serialize) -> usize {
    struct Counter(usize);
    impl Write for Counter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    if serde_json::to_writer(&mut counter, value).is_err() { usize::MAX } else { counter.0 }
}

/// Completed routed-net impedance report ready for direct, headless, or live delivery.
pub struct RoutedImpedanceReport {
    payload: Value,
    /// Geometry the worker built and verified for the session cache. Absent when it was reused
    /// from the cache or the board fails a clearance-query precondition.
    cacheable: Option<Cached>,
}

impl RoutedImpedanceReport {
    /// Shared protocol envelope for direct, headless and live jobs.
    pub fn reply(&self, source: &Source) -> Value {
        json!({
            "revision": source.revision(),
            "routed_impedance": self.payload,
        })
    }

    /// Consume the report into its protocol envelope and any verified geometry, so the session
    /// can populate its snapshot cache for subsequent pages or reads.
    fn into_parts(self, source: &Source) -> (Value, Option<Cached>) {
        (
            json!({
                "revision": source.revision(),
                "routed_impedance": self.payload,
            }),
            self.cacheable,
        )
    }
}

/// Owned group metadata collected during preparation so each group can be solved incrementally on
/// a background worker thread without holding borrowed references into the snapshot across steps.
struct PreparedGroup {
    layer: Uuid,
    layer_name: String,
    width_nm: i64,
    length_nm: f64,
    track_indices: Vec<usize>,
    arc_indices: Vec<usize>,
    item_indices: Vec<usize>,
}

/// Incremental state of a cancellable [`RoutedImpedanceJob`].
enum JobState {
    Prepare {
        cached_geometry: Option<Arc<BoardGeometry>>,
    },
    Solving {
        membership: usize,
        geometry: Arc<BoardGeometry>,
        cacheable: Option<Cached>,
        groups: Vec<PreparedGroup>,
        next_index: usize,
        total_groups: usize,
        total_length_nm: f64,
        zone_layers: BTreeSet<Uuid>,
        remaining_coupling_budget: usize,
        group_rows: Vec<Value>,
        not_solved: Vec<String>,
        solved_groups: usize,
        missing_input_groups: usize,
        unsupported_groups: usize,
        any_segments_truncated: bool,
        used_bytes: usize,
    },
    Done(Option<RoutedImpedanceReport>),
    Failed(String),
}

/// Cancellable background job for `pcb.solve_routed_net`. Capturing the job validates parameters
/// and the target's identity on the caller's thread; board-net resolution, geometry preparation,
/// grouping, hatched reference checks, impedance solves, and proximity scans run incrementally in
/// [`Self::step`].
pub struct RoutedImpedanceJob {
    source: Source,
    target: ClassTarget,
    /// Board net name, known once preparation has resolved the target.
    net_name: Option<String>,
    target_json: Value,
    selector: DielectricSelector,
    cover: Option<Option<CoverRequest>>,
    profile_id: Option<Uuid>,
    search_nm: i64,
    offset: usize,
    limit: usize,
    reply_budget: usize,
    canceled: Arc<AtomicBool>,
    state: JobState,
}

impl RoutedImpedanceJob {
    /// Immutable publication authority checked by every job host.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Progress across preparation and the requested page of groups.
    pub fn progress(&self) -> Progress {
        match &self.state {
            JobState::Prepare { .. } => Progress { stage: "Preparing board geometry", completed: 0, total: 1 },
            JobState::Solving { groups, next_index, .. } => {
                Progress { stage: "Solving routed net impedance", completed: *next_index, total: groups.len().max(1) }
            }
            JobState::Done(_) | JobState::Failed(_) => Progress { stage: "Solving routed net impedance", completed: 1, total: 1 },
        }
    }

    /// Shared cancellation flag observed between preparation and each group step.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.canceled)
    }

    /// Advance one phase (net resolution, geometry preparation and grouping, or one segment group)
    /// and report whether the job has finished.
    pub fn step(&mut self) -> bool {
        if self.canceled.load(Ordering::Acquire) {
            return true;
        }
        let state = std::mem::replace(&mut self.state, JobState::Done(None));
        match state {
            JobState::Prepare { cached_geometry } => {
                let Some(view) = self.source.snapshot.board_view(self.source.target) else {
                    self.state = JobState::Failed("Board unavailable.".to_owned());
                    return true;
                };
                // Matching the net to the board reads every schematic terminal, so it runs here.
                let membership = match resolve_net_membership(&self.source.snapshot, view, &self.target) {
                    Ok((membership, _persistent)) => membership,
                    Err(CommandError::Unavailable(message)) => {
                        self.state = JobState::Failed(message);
                        return true;
                    }
                    Err(error) => {
                        self.state = JobState::Failed(error.to_string());
                        return true;
                    }
                };
                self.net_name = view.net_membership_name(membership);
                if self.canceled.load(Ordering::Acquire) {
                    return true;
                }
                let (geometry, cacheable) = match cached_geometry {
                    Some(geometry) => (geometry, None),
                    None => {
                        let geometry = match BoardGeometry::try_with_arcs(view) {
                            Ok(geometry) => Arc::new(geometry),
                            Err(error) => {
                                self.state = JobState::Failed(error);
                                return true;
                            }
                        };
                        if self.canceled.load(Ordering::Acquire) {
                            return true;
                        }
                        // These checks can scan the whole board, so the session only stores the result.
                        let cacheable = Cached::verify(&self.source.snapshot, self.source.target, &geometry);
                        (geometry, cacheable)
                    }
                };
                if self.canceled.load(Ordering::Acquire) {
                    return true;
                }

                let track_index_by_id: BTreeMap<Uuid, usize> = view.tracks().iter().enumerate().map(|(idx, track)| (track.id, idx)).collect();
                let arc_index_by_id: BTreeMap<Uuid, usize> = view.arc_tracks().iter().enumerate().map(|(idx, arc)| (arc.id, idx)).collect();
                let view_tracks = view.tracks();
                let view_arcs = view.arc_tracks();

                let order = view.setup().map(copper_order).unwrap_or_default();
                let layer_rank = |layer: Uuid| order.iter().position(|id| *id == layer).unwrap_or(usize::MAX);
                let layer_name_for = |layer: Uuid| {
                    view.setup()
                        .and_then(|setup| setup.layers().iter().find(|record| record.id == layer).map(|record| record.name.clone()))
                        .unwrap_or_default()
                };

                let mut grouped: BTreeMap<(usize, Uuid, i64), PreparedGroup> = BTreeMap::new();
                let mut total_length_nm = 0.0_f64;

                for (index, item) in geometry.items.iter().enumerate() {
                    if item.mechanical || item.kind != ObjectKind::Track || !item.intended_nets.contains(&membership) {
                        continue;
                    }
                    let Ok(id) = item.name.parse::<Uuid>() else {
                        continue;
                    };
                    if let Some(&track_idx) = track_index_by_id.get(&id) {
                        let track = &view_tracks[track_idx];
                        if track.start == track.end {
                            continue;
                        }
                        let length_nm = track_length_nm(track);
                        if length_nm <= 0.0 {
                            continue;
                        }
                        total_length_nm += length_nm;
                        let key = (layer_rank(track.layer), track.layer, track.width_nm);
                        let group = grouped.entry(key).or_insert_with(|| PreparedGroup {
                            layer: track.layer,
                            layer_name: layer_name_for(track.layer),
                            width_nm: track.width_nm,
                            length_nm: 0.0,
                            track_indices: Vec::new(),
                            arc_indices: Vec::new(),
                            item_indices: Vec::new(),
                        });
                        group.length_nm += length_nm;
                        group.track_indices.push(track_idx);
                        group.item_indices.push(index);
                    } else if let Some(&arc_idx) = arc_index_by_id.get(&id) {
                        let arc = &view_arcs[arc_idx];
                        let length_nm = item.contour.arc_geometry().map_or(0.0, |geom| geom.radius() * geom.sweep());
                        if length_nm <= 0.0 {
                            continue;
                        }
                        total_length_nm += length_nm;
                        let key = (layer_rank(arc.layer), arc.layer, arc.width_nm);
                        let group = grouped.entry(key).or_insert_with(|| PreparedGroup {
                            layer: arc.layer,
                            layer_name: layer_name_for(arc.layer),
                            width_nm: arc.width_nm,
                            length_nm: 0.0,
                            track_indices: Vec::new(),
                            arc_indices: Vec::new(),
                            item_indices: Vec::new(),
                        });
                        group.length_nm += length_nm;
                        group.arc_indices.push(arc_idx);
                        group.item_indices.push(index);
                    }
                }

                let total_groups = grouped.len();
                let page_groups: Vec<PreparedGroup> = grouped.into_values().skip(self.offset).take(self.limit).collect();
                let zone_layers: BTreeSet<Uuid> = view.zones().iter().flat_map(|zone| zone.layers.iter().copied()).collect();
                let base_bytes = self.envelope_base_bytes(total_groups, total_length_nm);

                if page_groups.is_empty() {
                    let report = self.finalize_report(
                        view,
                        cacheable,
                        total_groups,
                        total_length_nm,
                        Vec::new(),
                        Vec::new(),
                        0,
                        0,
                        0,
                        false,
                    );
                    self.state = JobState::Done(Some(report));
                    return true;
                }

                self.state = JobState::Solving {
                    membership,
                    geometry,
                    cacheable,
                    groups: page_groups,
                    next_index: 0,
                    total_groups,
                    total_length_nm,
                    zone_layers,
                    remaining_coupling_budget: MAX_COUPLING_VISITS,
                    group_rows: Vec::new(),
                    not_solved: Vec::new(),
                    solved_groups: 0,
                    missing_input_groups: 0,
                    unsupported_groups: 0,
                    any_segments_truncated: false,
                    used_bytes: base_bytes,
                };
                false
            }
            JobState::Solving {
                membership,
                geometry,
                cacheable,
                groups,
                mut next_index,
                total_groups,
                total_length_nm,
                zone_layers,
                mut remaining_coupling_budget,
                mut group_rows,
                mut not_solved,
                mut solved_groups,
                mut missing_input_groups,
                mut unsupported_groups,
                mut any_segments_truncated,
                mut used_bytes,
            } => {
                let Some(view) = self.source.snapshot.board_view(self.source.target) else {
                    self.state = JobState::Failed("Board unavailable.".to_owned());
                    return true;
                };
                let profile = self.profile_id.and_then(|id| view.reference_intent().profile(id));
                let view_tracks = view.tracks();
                let view_arcs = view.arc_tracks();

                let prepared = &groups[next_index];
                let tracks: Vec<&Track> = prepared.track_indices.iter().map(|&idx| &view_tracks[idx]).collect();
                let arcs: Vec<&ArcTrack> = prepared.arc_indices.iter().map(|&idx| &view_arcs[idx]).collect();
                let group = SegmentGroup {
                    layer: prepared.layer,
                    layer_name: prepared.layer_name.clone(),
                    width_nm: prepared.width_nm,
                    length_nm: prepared.length_nm,
                    tracks,
                    arcs,
                    item_indices: prepared.item_indices.clone(),
                };

                let outcome = match solve_group(view, self.source.target, &group, &self.selector, self.cover, profile) {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        self.state = JobState::Failed(error.to_string());
                        return true;
                    }
                };
                let coupling =
                    nearest_other_net_gap(&geometry, membership, group.layer, &group.item_indices, self.search_nm, &mut remaining_coupling_budget);

                let track_count = group.tracks.len();
                let arc_count = group.arcs.len();
                let track_ids: Vec<Uuid> = group.tracks.iter().take(MAX_GROUP_SEGMENT_IDS).map(|track| track.id).collect();
                let arc_ids: Vec<Uuid> = group.arcs.iter().take(MAX_GROUP_SEGMENT_IDS).map(|arc| arc.id).collect();
                let segments_truncated = track_count > MAX_GROUP_SEGMENT_IDS || arc_count > MAX_GROUP_SEGMENT_IDS;

                let not_solved_entry = match outcome.status {
                    "estimated" => None,
                    "missing_input" => {
                        let reason_text = if outcome.reasons.is_empty() { "missing input".to_owned() } else { outcome.reasons.join("; ") };
                        let label = if group.layer_name.is_empty() { group.layer.to_string() } else { group.layer_name.clone() };
                        Some((false, format!("{label} (width {} nm): missing_input — {reason_text}", group.width_nm)))
                    }
                    _ => {
                        let reason_text = if outcome.reasons.is_empty() { "unsupported".to_owned() } else { outcome.reasons.join("; ") };
                        let label = if group.layer_name.is_empty() { group.layer.to_string() } else { group.layer_name.clone() };
                        Some((true, format!("{label} (width {} nm): unsupported — {reason_text}", group.width_nm)))
                    }
                };

                let row = json!({
                    "layer": group.layer,
                    "layer_name": group.layer_name,
                    "width_nm": group.width_nm,
                    "length_nm": group.length_nm.round() as i64,
                    "tracks": track_ids,
                    "arcs": arc_ids,
                    "track_count": track_count,
                    "arc_count": arc_count,
                    "segments_truncated": segments_truncated,
                    "topology": outcome.topology,
                    "status": outcome.status,
                    "result": outcome.result,
                    "coupling": {
                        "basis": "geometry_only",
                        "coupled_impedance_calculated": false,
                        "search_nm": coupling.search_nm,
                        "nearest_gap_nm": coupling.nearest_gap_nm,
                        "nearest_unknown_gap_nm": coupling.nearest_unknown_gap_nm,
                        "nearest_conflicting_gap_nm": coupling.nearest_conflicting_gap_nm,
                        "truncated": coupling.truncated,
                        "zones_omitted": zone_layers.contains(&group.layer),
                        "note": "Same-layer geometry only; no coupled impedance is calculated. Distances exclude filled-zone copper. When zones_omitted is true, coverage is incomplete even if truncated is false; a null gap does not rule out nearby zone copper."
                    }
                });

                // Account for the row plus comma, and twice any `not_solved` string because
                // top-level `reasons` clones `not_solved` when groups are unsolved.
                let entry_bytes = json_bytes(&row)
                    .saturating_add(1)
                    .saturating_add(not_solved_entry.as_ref().map_or(0, |(_, text)| json_bytes(text).saturating_add(1).saturating_mul(2)));

                // Always emit at least one group per page so paging makes progress. A group's ID
                // lists are capped; the live transport still refuses any reply over its own limit.
                if !group_rows.is_empty() && used_bytes.saturating_add(entry_bytes) > self.reply_budget {
                    let report = self.finalize_report(
                        view,
                        cacheable,
                        total_groups,
                        total_length_nm,
                        group_rows,
                        not_solved,
                        solved_groups,
                        missing_input_groups,
                        unsupported_groups,
                        any_segments_truncated,
                    );
                    self.state = JobState::Done(Some(report));
                    return true;
                }

                used_bytes = used_bytes.saturating_add(entry_bytes);
                any_segments_truncated |= segments_truncated;
                match not_solved_entry {
                    None => solved_groups += 1,
                    Some((false, text)) => {
                        missing_input_groups += 1;
                        not_solved.push(text);
                    }
                    Some((true, text)) => {
                        unsupported_groups += 1;
                        not_solved.push(text);
                    }
                }
                group_rows.push(row);
                next_index += 1;

                if next_index >= groups.len() {
                    let report = self.finalize_report(
                        view,
                        cacheable,
                        total_groups,
                        total_length_nm,
                        group_rows,
                        not_solved,
                        solved_groups,
                        missing_input_groups,
                        unsupported_groups,
                        any_segments_truncated,
                    );
                    self.state = JobState::Done(Some(report));
                    true
                } else {
                    self.state = JobState::Solving {
                        membership,
                        geometry,
                        cacheable,
                        groups,
                        next_index,
                        total_groups,
                        total_length_nm,
                        zone_layers,
                        remaining_coupling_budget,
                        group_rows,
                        not_solved,
                        solved_groups,
                        missing_input_groups,
                        unsupported_groups,
                        any_segments_truncated,
                        used_bytes,
                    };
                    false
                }
            }
            done @ (JobState::Done(_) | JobState::Failed(_)) => {
                self.state = done;
                true
            }
        }
    }

    /// Take the completed report once; returns `Ok(None)` when canceled or unfinished, or
    /// `Err(message)` when geometry preparation or solving failed.
    pub fn take_report(&mut self) -> Result<Option<RoutedImpedanceReport>, String> {
        if self.canceled.load(Ordering::Acquire) {
            return Ok(None);
        }
        match &mut self.state {
            JobState::Done(report) => Ok(report.take()),
            JobState::Failed(message) => Err(message.clone()),
            JobState::Prepare { .. } | JobState::Solving { .. } => Ok(None),
        }
    }

    /// Conservative serialized byte size of the outer envelope before adding page rows.
    fn envelope_base_bytes(&self, total_groups: usize, total_length_nm: f64) -> usize {
        let skeleton = json!({
            "revision": self.source.revision(),
            "routed_impedance": {
                "version": REPORT_VERSION,
                "board": self.source.target,
                "net": {"target": self.target_json, "name": self.net_name},
                "mode": "single",
                "status": "missing_input",
                "unverified": true,
                "label": UNVERIFIED_LABEL,
                "reasons": [],
                "total_length_nm": total_length_nm.round() as i64,
                "group_count": total_groups,
                "offset": self.offset,
                "limit": self.limit,
                "returned_groups": total_groups,
                "next_offset": total_groups,
                "truncated": true,
                "solved_groups": total_groups,
                "unsolved_groups": total_groups,
                "groups": [],
                "not_solved": [],
                "not_checked": [
                    "differential impedance",
                    "via and pad discontinuities",
                    "reference plane coverage and return-path continuity",
                    "same-layer proximity to filled-zone copper",
                    "frequency-dependent dispersion and conductor/dielectric loss",
                    "coupled crosstalk impedance (coupling is geometry only)"
                ]
            }
        });
        json_bytes(&skeleton).saturating_add(b"{\"result\":}".len())
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_report(
        &self,
        view: BoardView<'_>,
        cacheable: Option<Cached>,
        total_groups: usize,
        total_length_nm: f64,
        group_rows: Vec<Value>,
        not_solved: Vec<String>,
        solved_groups: usize,
        missing_input_groups: usize,
        unsupported_groups: usize,
        any_segments_truncated: bool,
    ) -> RoutedImpedanceReport {
        let returned_groups = group_rows.len();
        let next_offset = (self.offset.saturating_add(returned_groups) < total_groups).then(|| self.offset.saturating_add(returned_groups));
        let truncated = next_offset.is_some() || any_segments_truncated;
        let (status, reasons) = if view.setup().is_none() {
            ("missing_input", vec!["board has no initialized stackup setup".to_owned()])
        } else if group_rows.is_empty() {
            ("empty", Vec::new())
        } else if solved_groups == group_rows.len() {
            ("estimated", Vec::new())
        } else if solved_groups > 0 {
            ("partial", not_solved.clone())
        } else if unsupported_groups > 0 {
            ("unsupported", not_solved.clone())
        } else {
            ("missing_input", not_solved.clone())
        };
        let unsolved_groups = missing_input_groups + unsupported_groups;
        let payload = json!({
            "version": REPORT_VERSION,
            "board": self.source.target,
            "net": {"target": self.target_json, "name": self.net_name},
            "mode": "single",
            "status": status,
            "unverified": true,
            "label": UNVERIFIED_LABEL,
            "reasons": reasons,
            "total_length_nm": total_length_nm.round() as i64,
            "group_count": total_groups,
            "offset": self.offset,
            "limit": self.limit,
            "returned_groups": returned_groups,
            "next_offset": next_offset,
            "truncated": truncated,
            "solved_groups": solved_groups,
            "unsolved_groups": unsolved_groups,
            "groups": group_rows,
            "not_solved": not_solved,
            "not_checked": [
                "differential impedance",
                "via and pad discontinuities",
                "reference plane coverage and return-path continuity",
                "same-layer proximity to filled-zone copper",
                "frequency-dependent dispersion and conductor/dielectric loss",
                "coupled crosstalk impedance (coupling is geometry only)"
            ]
        });
        RoutedImpedanceReport { payload, cacheable }
    }
}

impl Session {
    /// Store any geometry the worker verified for a completed [`RoutedImpedanceReport`] in this
    /// session's snapshot cache, so subsequent pages or reads on the same snapshot reuse it.
    /// The worker has already checked the board, so this does no board work on the UI thread.
    pub fn cache_routed_impedance_geometry(&self, report: &RoutedImpedanceReport) {
        if let Some(verified) = &report.cacheable {
            self.cache_board_geometry(verified.clone());
        }
    }

    /// Capture a cancellable background job for `pcb.solve_routed_net`. Validates parameters and
    /// checks the target's identity immediately; [`RoutedImpedanceJob::step`] resolves the
    /// board net and prepares geometry.
    pub fn routed_impedance_job(&self, params: &Value) -> Result<RoutedImpedanceJob, CommandError> {
        self.routed_impedance_job_within(params, MAX_REPLY_BYTES)
    }

    /// Like [`Self::routed_impedance_job`] with an explicit compact JSON byte budget for tests.
    pub(crate) fn routed_impedance_job_within(&self, params: &Value, reply_budget: usize) -> Result<RoutedImpedanceJob, CommandError> {
        self.authorize_command(SOLVE_ROUTED_NET)?;
        self.refuse_stale(SOLVE_ROUTED_NET, params)?;
        self.validate_project_command(SOLVE_ROUTED_NET, params)?;

        let invalid = |message: &str| CommandError::InvalidParams(message.to_owned());
        let object = params.as_object().ok_or_else(|| invalid("expected an object of routed-net solve parameters"))?;
        if let Some(unknown) = object.keys().find(|key| !ALLOWED_PARAMS.contains(&key.as_str())) {
            return Err(invalid(&format!("unknown parameter `{unknown}`")));
        }
        if let Some(mode) = params.get("mode") {
            validate_routed_mode(mode).map_err(|message| invalid(&format!("mode {message}")))?;
        }
        let search_nm = match params.get("search_nm") {
            Some(value) => {
                validate_coupling_search(value).map_err(|message| invalid(&format!("search_nm {message}")))?;
                value.as_i64().unwrap_or(DEFAULT_COUPLING_SEARCH_NM)
            }
            None => DEFAULT_COUPLING_SEARCH_NM,
        };
        let offset = match params.get("offset") {
            Some(value) => {
                let raw = value.as_u64().filter(|n| *n <= u64::from(u32::MAX)).ok_or_else(|| invalid("offset must be a non-negative integer"))?;
                raw as usize
            }
            None => 0,
        };
        let limit = match params.get("limit") {
            Some(value) => {
                validate_group_limit(value).map_err(|message| invalid(&format!("limit {message}")))?;
                value.as_u64().unwrap_or(DEFAULT_GROUP_LIMIT as u64) as usize
            }
            None => DEFAULT_GROUP_LIMIT,
        };
        let selector = match params.get("selector") {
            Some(value) => {
                check_selector_shape(value).map_err(|message| invalid(&format!("selector {message}")))?;
                serde_json::from_value::<DielectricSelector>(value.clone()).map_err(|error| invalid(&format!("invalid selector: {error}")))?
            }
            None => DielectricSelector::default(),
        };
        let cover = params.get("cover").map(parse_cover).transpose().map_err(|message| invalid(&format!("cover {message}")))?;

        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("No project is open.".into()))?;
        let board = snapshot.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = snapshot.board_view(board).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let profile_id = match params.get("profile") {
            Some(value) => {
                let id = value
                    .as_str()
                    .and_then(|raw| Uuid::parse_str(raw).ok())
                    .filter(|id| !id.is_nil())
                    .ok_or_else(|| invalid("profile must be a non-nil UUID"))?;
                if view.reference_intent().profile(id).is_none() {
                    return Err(CommandError::NotFound("Unknown board-local reference profile.".into()));
                }
                Some(id)
            }
            None => None,
        };

        let target_json = params.get("target").ok_or_else(|| invalid("A scoped net target is required."))?.clone();
        let target = ClassTarget::parse(&target_json)?;
        net_target_anchor(&snapshot, &target)?;
        let cached_geometry = self.cached_board_geometry(&snapshot, board);
        let effective = view.effective_rules();

        Ok(RoutedImpedanceJob {
            source: Source {
                fill_authority: snapshot.fill_authority(),
                fill_slot_stamp: None,
                snapshot,
                session: self.clearance_identity.clone(),
                opening: self.history_root_revision(),
                revision: self.revision(),
                target: board,
                effective,
            },
            target,
            net_name: None,
            target_json,
            selector,
            cover,
            profile_id,
            search_nm,
            offset,
            limit,
            reply_budget,
            canceled: Arc::new(AtomicBool::new(false)),
            state: JobState::Prepare { cached_geometry },
        })
    }

    /// Execute read-only `pcb.solve_routed_net` without mutating the project, revision or history.
    /// The result remains available when MCP suppresses ordinary project inspection.
    pub(crate) fn solve_routed_net_query(&self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.routed_impedance_job(params)?;
        while !job.step() {}
        let report = job
            .take_report()
            .map_err(CommandError::Unavailable)?
            .ok_or_else(|| CommandError::Unavailable("Routed net impedance solve canceled.".into()))?;
        let (reply, cacheable) = report.into_parts(job.source());
        if let Some(verified) = cacheable {
            self.cache_board_geometry(verified);
        }
        Ok(reply)
    }

    /// Execute [`Self::solve_routed_net_query`] with a custom byte budget (for reply-bound tests).
    #[cfg(test)]
    pub(crate) fn solve_routed_net_query_within(&self, params: &Value, reply_budget: usize) -> Result<Value, CommandError> {
        let mut job = self.routed_impedance_job_within(params, reply_budget)?;
        while !job.step() {}
        let report = job
            .take_report()
            .map_err(CommandError::Unavailable)?
            .ok_or_else(|| CommandError::Unavailable("Routed net impedance solve canceled.".into()))?;
        let (reply, cacheable) = report.into_parts(job.source());
        if let Some(verified) = cacheable {
            self.cache_board_geometry(verified);
        }
        Ok(reply)
    }
}
