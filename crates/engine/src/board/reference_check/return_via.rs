//! Geometric proximity of through stitching vias at explicit straight-route transitions,
//! reading the board's saved reference profiles and the single captured reference-copper fill.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use serde::Serialize;
use uuid::Uuid;

use super::{
    super::{
        fill::{Fill, FillObservation},
        track::{Track, Via},
        view::BoardView,
    },
    Basis, Evidence, LayerBasis, ReferenceTarget, Side, Sides, capture_from_fill, physical_layer_basis, saved_binding_blocker,
};
use crate::schematic::Point;

const MAX_SCANNED_ISLANDS: usize = 4_096;
const MAX_SCANNED_CONTACTS: usize = 262_144;

type PlanesByNet = BTreeMap<Uuid, BTreeSet<Uuid>>;
type PlaneContacts = BTreeMap<(Uuid, Uuid), BTreeSet<usize>>;

/// Nearest qualifying through stitching via found for one reference-plane transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct NearestVia {
    pub id: Uuid,
    pub at: Point,
    pub distance_nm: i64,
}

/// Actionable finding reported for one straight-route layer change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReturnViaFinding {
    /// No reference profile mapping exists for the signal layer; no plane is ever guessed.
    NoReferenceSet { signal_layer: Uuid, message: String },
    /// Nearest stitching via joining the reference planes exceeds the required maximum distance.
    BeyondLimit { expected_net: Uuid, reference_layers: Vec<Uuid>, nearest_via: NearestVia, measured_nm: i64, required_nm: i64 },
    /// No through via directly contacts filled expected-net copper on all involved reference planes.
    NoReturnVia { expected_net: Uuid, reference_layers: Vec<Uuid>, measured_nm: Option<i64>, required_nm: i64 },
}

/// Evaluation state for one shared reference net across a signal layer change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReturnViaEvidence {
    Pass { nearest_via: NearestVia, measured_nm: i64 },
    BeyondLimit { nearest_via: NearestVia, measured_nm: i64 },
    NoReturnVia,
    Pending { reason: String },
    Unavailable { reason: String },
}

/// Result for one shared reference net whose reference planes change across a transition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReturnViaCheck {
    pub expected_net: Uuid,
    pub from_reference_layers: Vec<Uuid>,
    pub to_reference_layers: Vec<Uuid>,
    pub reference_layers: Vec<Uuid>,
    pub required_nm: i64,
    #[serde(flatten)]
    pub evidence: ReturnViaEvidence,
}

/// Outcome of one straight-route layer change at a centered signal via.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TransitionOutcome {
    Evaluated { checks: Vec<ReturnViaCheck> },
    NoPlaneChange,
    NoReferenceSet,
    UnsupportedModel { reason: String },
    Unavailable { reason: String },
}

/// Return-via proximity result for one explicit straight-route layer change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReturnViaTransition {
    pub signal_via: Uuid,
    pub at: Point,
    pub from_signal_layer: Uuid,
    pub to_signal_layer: Uuid,
    #[serde(flatten)]
    pub outcome: TransitionOutcome,
    pub findings: Vec<ReturnViaFinding>,
}

/// Optional return-via distance section of a reference-copper report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReturnViaReport {
    Evaluated { required_nm: i64, transitions: Vec<ReturnViaTransition> },
    Unavailable { required_nm: i64, reason: String },
}

/// Result of resolving one signal layer's reference planes from the selected profile or manual choice.
enum LayerResolution {
    Resolved(PlanesByNet),
    NoReferenceSet,
    UnresolvedBinding(String),
}

struct PlannedCheck {
    expected_net: Uuid,
    from_layers: Vec<Uuid>,
    to_layers: Vec<Uuid>,
    union_layers: Vec<Uuid>,
    layer_bases: Vec<(Uuid, Basis)>,
}

enum PlannedOutcome {
    Evaluated(Vec<PlannedCheck>),
    Fixed { outcome: TransitionOutcome, findings: Vec<ReturnViaFinding> },
}

struct PlannedTransition {
    signal_via: Uuid,
    at: Point,
    from_signal_layer: Uuid,
    to_signal_layer: Uuid,
    outcome: PlannedOutcome,
}

/// Closed, immutable input captured once alongside the reference-copper job.
pub(super) struct Plan(PlanKind);

enum PlanKind {
    Ready { required_nm: i64, transitions: Vec<PlannedTransition>, fill: Option<Arc<Fill>> },
    Unavailable { required_nm: i64, reason: String },
}

impl Plan {
    /// Capture straight-route transitions, saved profile bindings, and at most the job's one fill observation.
    pub(super) fn capture(
        view: BoardView<'_>,
        track: &Track,
        profile: Option<Uuid>,
        sides: &Sides,
        required_nm: i64,
        fill: &mut Option<(Arc<()>, FillObservation)>,
    ) -> Self {
        let transitions = match transitions(view.vias(), view.tracks(), track) {
            Ok(transitions) => transitions,
            Err(reason) => return Self(PlanKind::Unavailable { required_nm, reason: reason.into() }),
        };
        if transitions.is_empty() {
            return Self(PlanKind::Ready { required_nm, transitions: Vec::new(), fill: None });
        }
        let source = resolve_source_layer(view, profile, track.layer, sides);
        let mut shared_fill: Option<Arc<Fill>> = None;
        let mut planned = Vec::with_capacity(transitions.len());
        for (via, to_signal_layer) in transitions {
            let target = resolve_profile_layer(view, profile, to_signal_layer);
            let outcome = plan_transition(view, profile, track.layer, to_signal_layer, &source, target, fill, &mut shared_fill);
            planned.push(PlannedTransition { signal_via: via.id, at: via.at, from_signal_layer: track.layer, to_signal_layer, outcome });
        }
        Self(PlanKind::Ready { required_nm, transitions: planned, fill: shared_fill })
    }

    /// Evaluate the captured plan against the captured snapshot and fill; returns `None` if canceled.
    pub(super) fn evaluate(self, view: BoardView<'_>, canceled: &AtomicBool) -> Option<ReturnViaReport> {
        if canceled.load(Ordering::Acquire) {
            return None;
        }
        let (required_nm, transitions, fill) = match self.0 {
            PlanKind::Ready { required_nm, transitions, fill } => (required_nm, transitions, fill),
            PlanKind::Unavailable { required_nm, reason } => return Some(ReturnViaReport::Unavailable { required_nm, reason }),
        };
        let mut plane_contacts = PlaneContacts::new();
        for transition in &transitions {
            if let PlannedOutcome::Evaluated(checks) = &transition.outcome {
                for check in checks {
                    if check.layer_bases.iter().all(|(_, basis)| matches!(basis, Basis::CurrentFill(_))) {
                        for &(layer, _) in &check.layer_bases {
                            plane_contacts.entry((check.expected_net, layer)).or_default();
                        }
                    }
                }
            }
        }
        if !plane_contacts.is_empty() {
            let Some(fill) = fill.as_deref() else {
                return Some(ReturnViaReport::Unavailable { required_nm, reason: "Invalid fill topology.".into() });
            };
            match contacts(fill, view, &mut plane_contacts, canceled) {
                Ok(true) => {}
                Ok(false) => return None,
                Err(reason) => return Some(ReturnViaReport::Unavailable { required_nm, reason: reason.into() }),
            }
        }
        let mut rows = Vec::with_capacity(transitions.len());
        for transition in transitions {
            if canceled.load(Ordering::Acquire) {
                return None;
            }
            let (outcome, findings) = match transition.outcome {
                PlannedOutcome::Fixed { outcome, findings } => (outcome, findings),
                PlannedOutcome::Evaluated(checks) => {
                    let mut evaluated = Vec::with_capacity(checks.len());
                    let mut findings = Vec::new();
                    for check in checks {
                        if canceled.load(Ordering::Acquire) {
                            return None;
                        }
                        let (evidence, finding) = evaluate_check(view, transition.signal_via, transition.at, &check, &plane_contacts, required_nm);
                        if let Some(finding) = finding {
                            findings.push(finding);
                        }
                        evaluated.push(ReturnViaCheck {
                            expected_net: check.expected_net,
                            from_reference_layers: check.from_layers,
                            to_reference_layers: check.to_layers,
                            reference_layers: check.union_layers,
                            required_nm,
                            evidence,
                        });
                    }
                    (TransitionOutcome::Evaluated { checks: evaluated }, findings)
                }
            };
            rows.push(ReturnViaTransition {
                signal_via: transition.signal_via,
                at: transition.at,
                from_signal_layer: transition.from_signal_layer,
                to_signal_layer: transition.to_signal_layer,
                outcome,
                findings,
            });
        }
        Some(ReturnViaReport::Evaluated { required_nm, transitions: rows })
    }
}

/// Resolve the track's own signal layer from the selected profile or validated manual sides.
fn resolve_source_layer(view: BoardView<'_>, profile: Option<Uuid>, signal_layer: Uuid, sides: &Sides) -> LayerResolution {
    if profile.is_some() {
        resolve_profile_layer(view, profile, signal_layer)
    } else {
        let mut result = PlanesByNet::new();
        for (_, target) in sides.iter() {
            result.entry(target.net).or_default().insert(target.layer);
        }
        if result.is_empty() { LayerResolution::NoReferenceSet } else { LayerResolution::Resolved(result) }
    }
}

/// Resolve one signal layer strictly from the selected saved reference profile (#1157).
/// Never falls back to plane defaults, adjacent layers, or another profile.
fn resolve_profile_layer(view: BoardView<'_>, profile: Option<Uuid>, signal_layer: Uuid) -> LayerResolution {
    let Some(profile_id) = profile else {
        return LayerResolution::NoReferenceSet;
    };
    let Some(mapping) = view.reference_intent().profile(profile_id).and_then(|profile| profile.signal(signal_layer)) else {
        return LayerResolution::NoReferenceSet;
    };
    let mut result = PlanesByNet::new();
    for (side, target) in [(Side::Above, mapping.above), (Side::Below, mapping.below)] {
        let Some(target) = target else { continue };
        if let Some(reason) = saved_binding_blocker(view, Some(profile_id), signal_layer, side) {
            return LayerResolution::UnresolvedBinding(reason);
        }
        let state = view.zone_net_state(target.net);
        if state != "active" {
            return LayerResolution::UnresolvedBinding(format!("The saved reference binding is {state}; review its identity in Board Setup."));
        }
        result.entry(target.net).or_default().insert(target.layer);
    }
    if result.is_empty() { LayerResolution::NoReferenceSet } else { LayerResolution::Resolved(result) }
}

/// Plan one transition using the same layer-basis and fill-capture rules as reference copper checks.
/// Each plane layer is judged for the expected return net, so a hatched zone of that net leaves the
/// layer unavailable rather than counted as a solid plane.
#[allow(clippy::too_many_arguments)]
fn plan_transition(
    view: BoardView<'_>,
    profile: Option<Uuid>,
    from_signal_layer: Uuid,
    to_signal_layer: Uuid,
    source: &LayerResolution,
    target: LayerResolution,
    fill: &mut Option<(Arc<()>, FillObservation)>,
    shared_fill: &mut Option<Arc<Fill>>,
) -> PlannedOutcome {
    match (source, target) {
        (LayerResolution::NoReferenceSet, LayerResolution::NoReferenceSet) => PlannedOutcome::Fixed {
            outcome: TransitionOutcome::NoReferenceSet,
            findings: vec![
                ReturnViaFinding::NoReferenceSet { signal_layer: from_signal_layer, message: no_reference_message(profile, from_signal_layer) },
                ReturnViaFinding::NoReferenceSet { signal_layer: to_signal_layer, message: no_reference_message(profile, to_signal_layer) },
            ],
        },
        (LayerResolution::NoReferenceSet, _) => PlannedOutcome::Fixed {
            outcome: TransitionOutcome::NoReferenceSet,
            findings: vec![ReturnViaFinding::NoReferenceSet {
                signal_layer: from_signal_layer,
                message: no_reference_message(profile, from_signal_layer),
            }],
        },
        (_, LayerResolution::NoReferenceSet) => PlannedOutcome::Fixed {
            outcome: TransitionOutcome::NoReferenceSet,
            findings: vec![ReturnViaFinding::NoReferenceSet {
                signal_layer: to_signal_layer,
                message: no_reference_message(profile, to_signal_layer),
            }],
        },
        (LayerResolution::UnresolvedBinding(reason), _) => {
            PlannedOutcome::Fixed { outcome: TransitionOutcome::Unavailable { reason: reason.clone() }, findings: Vec::new() }
        }
        (_, LayerResolution::UnresolvedBinding(reason)) => {
            PlannedOutcome::Fixed { outcome: TransitionOutcome::Unavailable { reason }, findings: Vec::new() }
        }
        (LayerResolution::Resolved(source), LayerResolution::Resolved(target)) => {
            if !source.keys().eq(target.keys()) {
                return PlannedOutcome::Fixed {
                    outcome: TransitionOutcome::UnsupportedModel {
                        reason: "Reference net sets differ; stitching-capacitor paths are not modeled.".into(),
                    },
                    findings: Vec::new(),
                };
            }
            let mut checks = Vec::new();
            for (net, from_set) in source {
                let to_set = &target[net];
                if from_set == to_set {
                    continue;
                }
                let union_set: BTreeSet<Uuid> = from_set.union(to_set).copied().collect();
                let mut layer_bases = Vec::with_capacity(union_set.len());
                for &layer in &union_set {
                    let basis = match physical_layer_basis(view, ReferenceTarget { layer, net: *net }) {
                        LayerBasis::NoAuthoredZones => Basis::NoAuthoredZones,
                        LayerBasis::Unresolved(reason) => Basis::Observation(Evidence::Unavailable { reason }),
                        LayerBasis::NeedsFill => {
                            let (_, observation) = fill.get_or_insert_with(|| view.observe_zone_fill());
                            let captured = capture_from_fill(view, layer, observation);
                            if let Basis::CurrentFill(arc) = &captured {
                                shared_fill.get_or_insert_with(|| arc.clone());
                            }
                            captured
                        }
                    };
                    layer_bases.push((layer, basis));
                }
                checks.push(PlannedCheck {
                    expected_net: *net,
                    from_layers: from_set.iter().copied().collect(),
                    to_layers: to_set.iter().copied().collect(),
                    union_layers: union_set.into_iter().collect(),
                    layer_bases,
                });
            }
            if checks.is_empty() {
                PlannedOutcome::Fixed { outcome: TransitionOutcome::NoPlaneChange, findings: Vec::new() }
            } else {
                PlannedOutcome::Evaluated(checks)
            }
        }
    }
}

fn no_reference_message(profile: Option<Uuid>, signal_layer: Uuid) -> String {
    if profile.is_some() {
        format!("No reference set for signal layer {signal_layer} in the selected reference profile.")
    } else {
        format!("No reference set for signal layer {signal_layer}; select a saved reference profile that maps both signal layers.")
    }
}

/// Enumerate centered straight-route layer changes at either end of the selected track.
/// An endpoint with several coincident vias that reach the track is ambiguous, not a passing
/// transition. A blind or buried via only leads to the layers it reaches.
pub(super) fn transitions<'a>(vias: &'a [Via], tracks: &[Track], track: &Track) -> Result<Vec<(&'a Via, Uuid)>, &'static str> {
    let mut result = Vec::new();
    let endpoints = if track.start == track.end { vec![track.start] } else { vec![track.start, track.end] };
    for endpoint in endpoints {
        let mut at = vias.iter().filter(|via| via.at == endpoint && via.reaches(track.layer));
        let Some(via) = at.next() else { continue };
        if at.next().is_some() {
            return Err("More than one via occupies a signal endpoint.");
        }
        let other_layers: BTreeSet<_> = tracks
            .iter()
            .filter(|other| other.layer != track.layer && via.reaches(other.layer) && (other.start == endpoint || other.end == endpoint))
            .map(|other| other.layer)
            .collect();
        result.extend(other_layers.into_iter().map(|layer| (via, layer)));
    }
    Ok(result)
}

/// Read the direct same-net contact indices retained by the current fill, not its merged islands.
/// A merged island can join indirectly through other vias, which says nothing about this stitch.
/// Returns `Ok(false)` when canceled.
fn contacts(fill: &Fill, view: BoardView<'_>, planes: &mut PlaneContacts, canceled: &AtomicBool) -> Result<bool, &'static str> {
    // The fill preserves the BoardGeometry copper-node index space in its member partition:
    // lands, then straight tracks, then through vias, then arc tracks.
    let via_count = view.vias().len();
    let arc_count = view.arc_tracks().len();
    let total_copper = fill.members.iter().map(Vec::len).sum::<usize>();
    let first_via = total_copper
        .checked_sub(via_count + arc_count)
        .filter(|&first| {
            first >= view.tracks().len()
                && fill.copper.tracks.len() == view.tracks().len()
                && fill.copper.vias.len() == via_count
                && fill.copper.arcs.len() == arc_count
        })
        .ok_or("Invalid fill topology.")?;
    let mut islands = 0usize;
    let mut remaining_contacts = MAX_SCANNED_CONTACTS;
    for zone in &fill.zones {
        if canceled.load(Ordering::Acquire) {
            return Ok(false);
        }
        let Some(indices) = planes.get_mut(&(zone.net, zone.layer)) else { continue };
        islands += zone.islands.len();
        if islands > MAX_SCANNED_ISLANDS {
            return Err("Return-via distance exceeds the supported island scan limit.");
        }
        for island in &zone.islands {
            if canceled.load(Ordering::Acquire) {
                return Ok(false);
            }
            remaining_contacts =
                remaining_contacts.checked_sub(island.contacts.len()).ok_or("Return-via distance exceeds the supported contact scan limit.")?;
            indices.extend(island.contacts.iter().filter_map(|node| node.checked_sub(first_via).filter(|index| *index < via_count)));
        }
    }
    Ok(true)
}

/// Evaluate one shared-net plane transition check, preserving Pending/Unavailable blockers.
fn evaluate_check(
    view: BoardView<'_>,
    signal_via: Uuid,
    signal_at: Point,
    check: &PlannedCheck,
    contacts: &PlaneContacts,
    required_nm: i64,
) -> (ReturnViaEvidence, Option<ReturnViaFinding>) {
    for (_, basis) in &check.layer_bases {
        if let Basis::Observation(Evidence::Unavailable { reason }) = basis {
            return (ReturnViaEvidence::Unavailable { reason: reason.clone() }, None);
        }
    }
    for (_, basis) in &check.layer_bases {
        if let Basis::Observation(Evidence::Pending { reason }) = basis {
            return (ReturnViaEvidence::Pending { reason: reason.clone() }, None);
        }
    }
    if check.layer_bases.iter().any(|(_, basis)| matches!(basis, Basis::NoAuthoredZones)) {
        return (
            ReturnViaEvidence::NoReturnVia,
            Some(ReturnViaFinding::NoReturnVia {
                expected_net: check.expected_net,
                reference_layers: check.union_layers.clone(),
                measured_nm: None,
                required_nm,
            }),
        );
    }
    measure(view, signal_via, signal_at, check.expected_net, &check.union_layers, contacts, required_nm)
}

/// Compare integer-nanometre center distances exactly before rounding a reported measurement.
fn distance_squared(a: Point, b: Point) -> u128 {
    u128::from(a.x_nm.abs_diff(b.x_nm)).pow(2) + u128::from(a.y_nm.abs_diff(b.y_nm)).pow(2)
}

/// Round exact Euclidean distance to nanometres using integer arithmetic; a strict violation
/// never rounds down to equal `required_nm`.
fn rounded_distance_nm(squared: u128, required_nm: i64) -> i64 {
    let floor = squared.isqrt();
    let rounded = floor + u128::from(squared - floor * floor > floor);
    let rounded = i64::try_from(rounded).unwrap_or(i64::MAX);
    let limit_sq = (required_nm as u128).pow(2);
    if squared > limit_sq { rounded.max(required_nm.saturating_add(1)) } else { rounded }
}

/// Report the nearest through via directly touching the expected fill on every involved plane.
/// Candidate order breaks equal-distance ties by UUID; at the limit the check passes.
fn measure(
    view: BoardView<'_>,
    signal_via: Uuid,
    signal_at: Point,
    net: Uuid,
    layers: &[Uuid],
    contacts: &PlaneContacts,
    required_nm: i64,
) -> (ReturnViaEvidence, Option<ReturnViaFinding>) {
    let nearest = layers
        .iter()
        .map(|layer| &contacts[&(net, *layer)])
        .min_by_key(|indices| indices.len())
        .into_iter()
        .flatten()
        .copied()
        .filter(|i| layers.iter().all(|layer| contacts[&(net, *layer)].contains(i)))
        .filter_map(|i| view.vias().get(i))
        .filter(|via| via.id != signal_via && via.net_assignment.is_none_or(|address| address.net == net && view.via_net_state(address) == "active"))
        .map(|via| (distance_squared(signal_at, via.at), via.id, via.at))
        .min_by_key(|candidate| (candidate.0, candidate.1));
    match nearest {
        None => (
            ReturnViaEvidence::NoReturnVia,
            Some(ReturnViaFinding::NoReturnVia { expected_net: net, reference_layers: layers.to_vec(), measured_nm: None, required_nm }),
        ),
        Some((squared, id, at)) => {
            let measured_nm = rounded_distance_nm(squared, required_nm);
            let nearest_via = NearestVia { id, at, distance_nm: measured_nm };
            if squared > (required_nm as u128).pow(2) {
                (
                    ReturnViaEvidence::BeyondLimit { nearest_via, measured_nm },
                    Some(ReturnViaFinding::BeyondLimit {
                        expected_net: net,
                        reference_layers: layers.to_vec(),
                        nearest_via,
                        measured_nm,
                        required_nm,
                    }),
                )
            } else {
                (ReturnViaEvidence::Pass { nearest_via, measured_nm }, None)
            }
        }
    }
}
