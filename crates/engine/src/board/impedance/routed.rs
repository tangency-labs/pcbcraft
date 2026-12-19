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

use std::collections::BTreeMap;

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
    CommandError, Project, Session,
    board::{
        arc::ArcTrack,
        clearance::{BoardGeometry, ObjectKind},
        padstack::copper_order,
        power::{resolve_net_membership, voltage_drop::graph::track_length_nm},
        reference_intent::ReferenceProfile,
        setup::{BoardSetup, CopperRole, Side, Stratum},
        track::Track,
        view::{BoardTarget, BoardView},
    },
    nets::ClassTarget,
};

/// Read-only per-segment impedance solve of one addressed routed net.
pub const SOLVE_ROUTED_NET: &str = "pcb.solve_routed_net";

/// Default search radius for geometry-only nearest-neighbour copper edge distance (1 mm).
pub const DEFAULT_COUPLING_SEARCH_NM: i64 = 1_000_000;

/// Maximum accepted search radius for geometry-only nearest-neighbour distance (100 mm).
pub const MAX_COUPLING_SEARCH_NM: i64 = 100_000_000;

/// Hard upper bound on exact contour-gap evaluations per request across all groups.
const MAX_COUPLING_EVALUATIONS: usize = 65_536;

/// Allowed top-level parameter names for `pcb.solve_routed_net`.
const ALLOWED_PARAMS: [&str; 7] = ["board", "target", "mode", "selector", "cover", "profile", "search_nm"];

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

/// Classification of another copper object's net membership relative to the solved net.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NeighbourKind {
    OtherNet,
    UnknownNet,
    ConflictingNet,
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
/// per-request evaluation budget. Geometry only; no coupled impedance is computed.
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
        let item = &geometry.items[item_idx];
        let bounds = item.contour.bounds();
        let reach = [best_other, best_unknown, best_conflicting]
            .into_iter()
            .map(|best| best.map_or(search_f64, |gap| gap.min(search_f64)))
            .fold(0.0_f64, f64::max);
        for other_idx in geometry.candidates_in(bounds, reach, &[layer]) {
            if other_idx == item_idx {
                continue;
            }
            let other = &geometry.items[other_idx];
            if other.mechanical || !other.layers.contains(&layer) || other.island == item.island {
                continue;
            }
            let kind = match other.intended_nets.as_slice() {
                [net] if *net == membership => continue,
                [_] => NeighbourKind::OtherNet,
                [] => NeighbourKind::UnknownNet,
                _ => NeighbourKind::ConflictingNet,
            };
            let target = match kind {
                NeighbourKind::OtherNet => &mut best_other,
                NeighbourKind::UnknownNet => &mut best_unknown,
                NeighbourKind::ConflictingNet => &mut best_conflicting,
            };
            if *target == Some(0.0) {
                continue;
            }
            let limit = target.map_or(search_f64, |best| best.min(search_f64));
            let ob = other.contour.bounds();
            if bounds[0] > ob[2] + limit || ob[0] > bounds[2] + limit || bounds[1] > ob[3] + limit || ob[1] > bounds[3] + limit {
                continue;
            }
            if *remaining_budget == 0 {
                truncated = true;
                break 'group_items;
            }
            *remaining_budget -= 1;
            let gap = item.contour.gap(&other.contour).max(0.0);
            if gap <= search_f64 && target.is_none_or(|best| gap < best) {
                *target = Some(gap);
                if best_other == Some(0.0) && best_unknown == Some(0.0) && best_conflicting == Some(0.0) {
                    break 'group_items;
                }
            }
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

impl Session {
    /// Execute read-only `pcb.solve_routed_net` without mutating the project, revision or history.
    /// The result remains available when MCP suppresses ordinary project inspection.
    pub(crate) fn solve_routed_net_query(&self, params: &Value) -> Result<Value, CommandError> {
        Ok(json!({
            "revision": self.revision(),
            "routed_impedance": solve_routed_net(self.open_project()?, params)?,
        }))
    }
}

/// The `routed_impedance` report of [`Session::solve_routed_net_query`] for one project snapshot.
///
/// # Errors
/// `InvalidParams`, `NotFound` or `Unavailable` for invalid parameters, unknown net or profile,
/// or unavailable board/copper geometry. Never edits the board.
pub(crate) fn solve_routed_net(project: &Project, params: &Value) -> Result<Value, CommandError> {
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
    let selector = match params.get("selector") {
        Some(value) => {
            check_selector_shape(value).map_err(|message| invalid(&format!("selector {message}")))?;
            serde_json::from_value::<DielectricSelector>(value.clone()).map_err(|error| invalid(&format!("invalid selector: {error}")))?
        }
        None => DielectricSelector::default(),
    };
    let cover = params.get("cover").map(parse_cover).transpose().map_err(|message| invalid(&format!("cover {message}")))?;

    let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
    let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let profile = match params.get("profile") {
        Some(value) => {
            let id = value
                .as_str()
                .and_then(|raw| Uuid::parse_str(raw).ok())
                .filter(|id| !id.is_nil())
                .ok_or_else(|| invalid("profile must be a non-nil UUID"))?;
            Some(view.reference_intent().profile(id).ok_or_else(|| CommandError::NotFound("Unknown board-local reference profile.".into()))?)
        }
        None => None,
    };

    let target = ClassTarget::parse(params.get("target").ok_or_else(|| invalid("A scoped net target is required."))?)?;
    let (membership, _persistent) = resolve_net_membership(project, view, &target)?;
    let net_name = view.net_membership_name(membership);

    let geometry = BoardGeometry::try_with_arcs(view).map_err(CommandError::Unavailable)?;
    let tracks_by_id: BTreeMap<Uuid, &Track> = view.tracks().iter().map(|track| (track.id, track)).collect();
    let arcs_by_id: BTreeMap<Uuid, &ArcTrack> = view.arc_tracks().iter().map(|arc| (arc.id, arc)).collect();

    let order = view.setup().map(copper_order).unwrap_or_default();
    let layer_rank = |layer: Uuid| order.iter().position(|id| *id == layer).unwrap_or(usize::MAX);
    let layer_name_for = |layer: Uuid| {
        view.setup().and_then(|setup| setup.layers().iter().find(|record| record.id == layer).map(|record| record.name.clone())).unwrap_or_default()
    };

    let mut grouped: BTreeMap<(usize, Uuid, i64), SegmentGroup<'_>> = BTreeMap::new();
    let mut total_length_nm = 0.0_f64;

    for (index, item) in geometry.items.iter().enumerate() {
        if item.mechanical || item.kind != ObjectKind::Track || !item.intended_nets.contains(&membership) {
            continue;
        }
        let Ok(id) = item.name.parse::<Uuid>() else {
            continue;
        };
        if let Some(&track) = tracks_by_id.get(&id) {
            if track.start == track.end {
                continue;
            }
            let length_nm = track_length_nm(track);
            if length_nm <= 0.0 {
                continue;
            }
            total_length_nm += length_nm;
            let key = (layer_rank(track.layer), track.layer, track.width_nm);
            let group = grouped.entry(key).or_insert_with(|| SegmentGroup {
                layer: track.layer,
                layer_name: layer_name_for(track.layer),
                width_nm: track.width_nm,
                length_nm: 0.0,
                tracks: Vec::new(),
                arcs: Vec::new(),
                item_indices: Vec::new(),
            });
            group.length_nm += length_nm;
            group.tracks.push(track);
            group.item_indices.push(index);
        } else if let Some(&arc) = arcs_by_id.get(&id) {
            let length_nm = item.contour.arc_geometry().map_or(0.0, |geom| geom.radius() * geom.sweep());
            if length_nm <= 0.0 {
                continue;
            }
            total_length_nm += length_nm;
            let key = (layer_rank(arc.layer), arc.layer, arc.width_nm);
            let group = grouped.entry(key).or_insert_with(|| SegmentGroup {
                layer: arc.layer,
                layer_name: layer_name_for(arc.layer),
                width_nm: arc.width_nm,
                length_nm: 0.0,
                tracks: Vec::new(),
                arcs: Vec::new(),
                item_indices: Vec::new(),
            });
            group.length_nm += length_nm;
            group.arcs.push(arc);
            group.item_indices.push(index);
        }
    }

    let mut remaining_coupling_budget = MAX_COUPLING_EVALUATIONS;
    let mut group_rows = Vec::with_capacity(grouped.len());
    let mut not_solved = Vec::new();
    let mut solved_groups = 0_usize;
    let mut missing_input_groups = 0_usize;
    let mut unsupported_groups = 0_usize;

    for group in grouped.values() {
        let outcome = solve_group(view, board, group, &selector, cover, profile)?;
        match outcome.status {
            "estimated" => solved_groups += 1,
            "missing_input" => {
                missing_input_groups += 1;
                let reason_text = if outcome.reasons.is_empty() { "missing input".to_owned() } else { outcome.reasons.join("; ") };
                let label = if group.layer_name.is_empty() { group.layer.to_string() } else { group.layer_name.clone() };
                not_solved.push(format!("{label} (width {} nm): missing_input — {reason_text}", group.width_nm));
            }
            _ => {
                unsupported_groups += 1;
                let reason_text = if outcome.reasons.is_empty() { "unsupported".to_owned() } else { outcome.reasons.join("; ") };
                let label = if group.layer_name.is_empty() { group.layer.to_string() } else { group.layer_name.clone() };
                not_solved.push(format!("{label} (width {} nm): unsupported — {reason_text}", group.width_nm));
            }
        }
        let coupling = nearest_other_net_gap(&geometry, membership, group.layer, &group.item_indices, search_nm, &mut remaining_coupling_budget);
        let track_ids: Vec<Uuid> = group.tracks.iter().map(|track| track.id).collect();
        let arc_ids: Vec<Uuid> = group.arcs.iter().map(|arc| arc.id).collect();
        group_rows.push(json!({
            "layer": group.layer,
            "layer_name": group.layer_name,
            "width_nm": group.width_nm,
            "length_nm": group.length_nm.round() as i64,
            "tracks": track_ids,
            "arcs": arc_ids,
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
                "note": "Nearest copper edge distances on this layer within search_nm, separating identified other-net copper (nearest_gap_nm) from unknown-membership (nearest_unknown_gap_nm) and conflicting-net (nearest_conflicting_gap_nm) copper; geometry only, no coupled impedance is calculated."
            }
        }));
    }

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

    Ok(json!({
        "version": REPORT_VERSION,
        "board": board,
        "net": {"target": params["target"], "name": net_name},
        "mode": "single",
        "status": status,
        "unverified": true,
        "label": UNVERIFIED_LABEL,
        "reasons": reasons,
        "total_length_nm": total_length_nm.round() as i64,
        "group_count": group_rows.len(),
        "solved_groups": solved_groups,
        "unsolved_groups": unsolved_groups,
        "groups": group_rows,
        "not_solved": not_solved,
        "not_checked": [
            "differential impedance",
            "via and pad discontinuities",
            "reference plane coverage and return-path continuity",
            "frequency-dependent dispersion and conductor/dielectric loss",
            "coupled crosstalk impedance (coupling is geometry only)"
        ]
    }))
}
