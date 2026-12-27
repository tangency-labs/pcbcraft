//! Board-local reference geometry queries. Capturing a job never starts or waits for a pour.
use super::{
    fill::{Fill, FillObservation, ProblemKind, coverage},
    reference_intent::{ReferenceBinding, ReferenceBindingState},
    track::Track,
    view::{BoardTarget, BoardView},
    work::{Progress, Source},
};
use crate::{CommandError, Session};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

pub mod nets;
pub mod return_via;

#[cfg(test)]
mod tests;

pub use super::fill::coverage::{Coverage, EdgeMargin, Finding, FindingKind, MatchingComponent, Method, State};
pub use super::reference_intent::{ReferenceSide as Side, ReferenceTarget};
pub use return_via::{NearestVia, ReturnViaCheck, ReturnViaEvidence, ReturnViaFinding, ReturnViaReport, ReturnViaTransition, TransitionOutcome};

/// Check geometric evidence for a straight track against explicit layer and net references.
pub const CHECK: &str = "pcb.check_reference_copper";

/// One layer's coverage, unavailable evidence, or a historical observation of unfinished fill.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Evidence {
    Evaluated {
        geometry: Coverage,
    },
    Unavailable {
        reason: String,
    },
    /// Fill-dependent evidence could not be evaluated because no current pour had completed at capture.
    Pending {
        reason: String,
    },
}

/// Result for one explicit layer/net reference, preserving its selected physical side.
#[derive(Debug, Serialize)]
pub struct ResultRow {
    pub side: Side,
    pub reference: ReferenceTarget,
    #[serde(flatten)]
    pub evidence: Evidence,
}

/// Geometric results from one authored source and at most one fill generation, not return-path signoff.
#[derive(Debug, Serialize)]
pub struct Report {
    pub board: BoardTarget,
    pub track: Uuid,
    pub signal_layer: Uuid,
    /// Absent for a manual comparison, which never creates or uses a saved reference binding.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<Uuid>,
    pub fill_generation: Option<u64>,
    pub references: Vec<ResultRow>,
    /// Present only when the request supplied `maximum_return_via_distance_nm`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub return_via_distance: Option<ReturnViaReport>,
}

impl Report {
    /// Shared protocol envelope for headless and live jobs.
    pub fn reply(&self, source: &Source) -> Value {
        json!({"revision":source.revision(),"history_root_revision":source.opening,"reference_copper":self})
    }
}

/// At most two layer/net targets for this invocation. A missing side is never inferred.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sides {
    #[serde(default, deserialize_with = "crate::nets::intent::present_named")]
    above: Option<ReferenceTarget>,
    #[serde(default, deserialize_with = "crate::nets::intent::present_named")]
    below: Option<ReferenceTarget>,
}

impl Sides {
    /// Preserve physical-side order and visit only explicitly chosen targets.
    fn iter(&self) -> impl Iterator<Item = (Side, ReferenceTarget)> {
        [(Side::Above, self.above), (Side::Below, self.below)].into_iter().filter_map(|(side, target)| target.map(|target| (side, target)))
    }

    /// A manual comparison is explicit and never reads saved mappings or follows net lineage.
    fn validate_manual(&self, view: BoardView<'_>, signal_layer: Uuid) -> Result<(), CommandError> {
        if self.above.is_none() && self.below.is_none() {
            return Err(CommandError::InvalidParams("`references` needs at least one of `above` or `below`.".into()));
        }
        let setup = view.setup().ok_or_else(|| CommandError::Unavailable("A configured copper stack is required for a reference check.".into()))?;
        let position = |layer| {
            setup
                .copper_stack()
                .position(|copper| copper.layer == layer)
                .ok_or_else(|| CommandError::InvalidParams(format!("Layer {layer} is not in the board's current copper stack.")))
        };
        let signal = position(signal_layer)?;
        for (side, target) in self.iter() {
            if !side.includes(signal, position(target.layer)?) {
                return Err(CommandError::InvalidParams(format!(
                    "Reference layer {} must be {} the track's signal layer.",
                    target.layer,
                    side.as_str()
                )));
            }
            let state = view.zone_net_state(target.net);
            if state != "active" {
                return Err(CommandError::InvalidParams(format!(
                    "Reference net {} is {state}; select an active registered net on this board.",
                    target.net
                )));
            }
        }
        Ok(())
    }
}

/// Advertise the explicit, nonempty pair selector independently of the command's outer XOR.
pub(crate) fn references_schema() -> Value {
    let id = crate::non_nil_uuid_schema();
    let target = json!({"type":"object","additionalProperties":false,"required":["layer","net"],"properties":{"layer":id,"net":id}});
    json!({"type":"object","additionalProperties":false,"anyOf":[{"required":["above"]},{"required":["below"]}],"properties":{"above":target,"below":target}})
}

/// Capture at most one selection source; approval to inspect an old profile is not approval
/// to reuse its historical net UUID in a new manual comparison.
fn selection(params: &Value, view: BoardView<'_>, signal_layer: Uuid, allow_unmapped_source: bool) -> Result<(Option<Uuid>, Sides), CommandError> {
    match (params.get("profile"), params.get("references")) {
        (Some(_), None) => {
            let profile = uuid(params, "profile")?;
            let record =
                view.reference_intent().profile(profile).ok_or_else(|| CommandError::NotFound("Unknown board-local reference profile.".into()))?;
            match record.signal(signal_layer) {
                Some(mapping) => Ok((Some(profile), Sides { above: mapping.above, below: mapping.below })),
                None if allow_unmapped_source => Ok((Some(profile), Sides { above: None, below: None })),
                None => Err(CommandError::Unavailable("The selected profile does not define references for the track's layer.".into())),
            }
        }
        (None, Some(references)) => {
            let sides: Sides =
                serde_json::from_value(references.clone()).map_err(|error| CommandError::InvalidParams(format!("`references`: {error}")))?;
            sides.validate_manual(view, signal_layer)?;
            Ok((None, sides))
        }
        (None, None) if allow_unmapped_source && view.reference_intent().profiles().is_empty() => {
            // Let the transition planner report both missing mappings without fabricating coverage rows.
            Ok((None, Sides { above: None, below: None }))
        }
        _ => Err(CommandError::InvalidParams("Provide exactly one of `profile` or `references`.".into())),
    }
}

/// What the authored snapshot can establish before inspecting any derived slot.
enum LayerBasis {
    NoAuthoredZones,
    NeedsFill,
    Unresolved(String),
}

/// Resolve saved identity before interpreting physical coverage on this layer.
fn layer_basis(view: BoardView<'_>, profile: Option<Uuid>, signal_layer: Uuid, side: Side, reference: ReferenceTarget) -> LayerBasis {
    if let Some(reason) = saved_binding_blocker(view, profile, signal_layer, side) {
        LayerBasis::Unresolved(reason)
    } else {
        physical_layer_basis(view, reference)
    }
}

/// A saved UUID is not a current target while its specific binding requires review.
/// Manual targets have already been validated when captured.
fn saved_binding_blocker(view: BoardView<'_>, profile: Option<Uuid>, signal_layer: Uuid, side: Side) -> Option<String> {
    let state = view.reference_binding_state(ReferenceBinding::ProfileSide { profile: profile?, signal_layer, side });
    (state != Some(ReferenceBindingState::Ready)).then(|| {
        let state = state.map_or("missing", |state| state.as_str());
        format!("The saved reference binding is {state}; review its identity in Board Setup.")
    })
}

/// A retired or ambiguous authored zone is not an empty layer, even if the fill worker
/// omitted it. This does not determine the identity of the requested reference. A hatched
/// zone of the reference net is not a solid plane, and its effect is not modelled.
fn physical_layer_basis(view: BoardView<'_>, reference: ReferenceTarget) -> LayerBasis {
    let mut zones = view.zones().iter().filter(|zone| zone.layers.contains(&reference.layer));
    let hatched = zones.clone().any(|zone| zone.net == reference.net && zone.options.hatch.is_some());
    let Some(first) = zones.next() else { return LayerBasis::NoAuthoredZones };
    if std::iter::once(first).chain(zones).any(|zone| view.zone_net_state(zone.net) != "active") {
        LayerBasis::Unresolved("An authored zone on the reference layer has an unresolved net; review the zone before interpreting coverage.".into())
    } else if hatched {
        LayerBasis::Unresolved("The reference net has a hatched zone on this layer. The check only models solid planes.".into())
    } else if let Err(reason) = view.require_no_teardrops() {
        LayerBasis::Unresolved(reason)
    } else {
        LayerBasis::NeedsFill
    }
}

/// Closed, immutable input to one worker row. No reference re-reads the cache mid-job.
enum Basis {
    NoAuthoredZones,
    CurrentFill(Arc<Fill>),
    Observation(Evidence),
}

/// Classify one fill-dependent reference against the single captured slot observation.
fn capture_from_fill(view: BoardView<'_>, layer: Uuid, observation: &FillObservation) -> Basis {
    match observation {
        FillObservation::Ready { fill, .. } => {
            let zones = view.zones();
            if fill.problems.iter().any(|problem| {
                matches!(problem.kind, ProblemKind::NetUnavailable | ProblemKind::Unavailable)
                    && zones.binary_search_by_key(&problem.zone, |zone| zone.id).ok().is_none_or(|index| zones[index].layers.contains(&layer))
            }) {
                Basis::Observation(Evidence::Unavailable {
                    reason: "Current fill has an unresolved zone on the reference layer; review the zone before interpreting coverage.".into(),
                })
            } else {
                Basis::CurrentFill(fill.clone())
            }
        }
        FillObservation::Pending => Basis::Observation(Evidence::Pending {
            reason: "No current pour had finished when this check began. Pour copper or check again after the current pour finishes.".into(),
        }),
        FillObservation::Suppressed => {
            Basis::Observation(Evidence::Unavailable { reason: "Copper pours are removed. Pour copper and check again.".into() })
        }
        FillObservation::Failed { message, .. } => Basis::Observation(Evidence::Unavailable { reason: message.clone() }),
    }
}

/// A captured, bounded query over a track and at most two references. Only its host publishes.
pub struct Job {
    source: Source,
    track: Track,
    profile: Option<Uuid>,
    minimum_edge_margin_nm: Option<i64>,
    pending: std::vec::IntoIter<(Side, ReferenceTarget, Basis)>,
    rows: Vec<ResultRow>,
    expected_rows: usize,
    return_via_plan: Option<return_via::Plan>,
    return_via_report: Option<ReturnViaReport>,
    total: usize,
    taken: bool,
    fill_generation: Option<u64>,
    canceled: Arc<AtomicBool>,
}

impl Session {
    /// Validate exact board-local identities and capture only already available evidence.
    /// Explicit unfill/repour revokes the job, and Ready evidence additionally requires the
    /// same completed slot. Pending reports describe only their capture instant.
    ///
    /// The optional `minimum_edge_margin_nm` parameter requests coverage only when omitted;
    /// when supplied, it must be an integer from `0` through
    /// [`crate::schematic::MAX_CENTER_NM`] inclusive (otherwise [`CommandError::InvalidParams`]
    /// is returned). Passing `0` requests an edge-margin result and is distinct from omitting
    /// the parameter.
    ///
    /// The optional `maximum_return_via_distance_nm` parameter follows the same range validation
    /// and measures straight-route layer-change stitching via distance against the board's saved
    /// reference profiles and the same captured fill.
    pub fn reference_check_job(&self, params: &Value) -> Result<Job, CommandError> {
        self.authorize_command(CHECK)?;
        self.refuse_stale(CHECK, params)?;
        self.validate_project_command(CHECK, params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("No project is open.".into()))?;
        // Resolve by UUID value, not spelling: an equivalent uppercase form names the same board.
        let board = params["board"]
            .as_str()
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
            .ok_or_else(|| CommandError::InvalidParams("`board` must identify a board by UUID".into()))?;
        let target = snapshot.resolve_board(Some(&board.to_string()))?;
        let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("Unknown board.".into()))?;
        let track_id = uuid(params, "track")?;
        let tracks = view.tracks();
        let track = tracks
            .binary_search_by_key(&track_id, |track| track.id)
            .ok()
            .and_then(|index| tracks.get(index))
            .cloned()
            .ok_or_else(|| CommandError::NotFound("Choose an existing straight track on the addressed board.".into()))?;
        let minimum_edge_margin_nm = optional_rule_length(params, "minimum_edge_margin_nm")?;
        let maximum_return_via_distance_nm = optional_rule_length(params, "maximum_return_via_distance_nm")?;
        let (profile, sides) = selection(params, view, track.layer, maximum_return_via_distance_nm.is_some())?;
        let mut fill = None;
        let pending: Vec<_> = sides
            .iter()
            .map(|(side, reference)| {
                let basis = match layer_basis(view, profile, track.layer, side, reference) {
                    LayerBasis::NoAuthoredZones => Basis::NoAuthoredZones,
                    LayerBasis::Unresolved(reason) => Basis::Observation(Evidence::Unavailable { reason }),
                    LayerBasis::NeedsFill => {
                        let (_, observation) = fill.get_or_insert_with(|| view.observe_zone_fill());
                        capture_from_fill(view, reference.layer, observation)
                    }
                };
                (side, reference, basis)
            })
            .collect();
        let return_via_plan =
            maximum_return_via_distance_nm.map(|required_nm| return_via::Plan::capture(view, &track, profile, &sides, required_nm, &mut fill));
        let (fill_authority, fill_slot_stamp, fill_generation) = match fill {
            Some((authority, FillObservation::Ready { stamp, .. })) => {
                let generation = stamp.generation;
                (authority, Some(stamp), Some(generation))
            }
            Some((authority, FillObservation::Failed { stamp, .. })) => (authority, Some(stamp), None),
            Some((authority, _)) => (authority, None, None),
            None => (snapshot.fill_authority(), None, None),
        };
        let effective = view.effective_rules();
        let expected_rows = pending.len();
        let total = expected_rows + usize::from(return_via_plan.is_some());
        Ok(Job {
            source: Source {
                snapshot,
                fill_authority,
                fill_slot_stamp,
                session: self.clearance_identity.clone(),
                opening: self.history_root_revision(),
                revision: self.revision(),
                target,
                effective,
            },
            track,
            profile,
            minimum_edge_margin_nm,
            pending: pending.into_iter(),
            rows: Vec::with_capacity(expected_rows),
            expected_rows,
            return_via_plan,
            return_via_report: None,
            total,
            taken: false,
            fill_generation,
            canceled: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Drain the same captured query in headless execution; no call triggers a fill.
    pub(crate) fn check_reference_copper(&self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.reference_check_job(params)?;
        while !job.step() {}
        if !job.source().is_current(self) {
            return Err(CommandError::Unavailable("The reference evidence changed; check again.".into()));
        }
        let report = job.take_report().ok_or_else(|| CommandError::Unavailable("Reference check canceled.".into()))?;
        Ok(report.reply(job.source()))
    }
}

impl Job {
    /// Immutable publication authority checked by every job host.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Stage progress counts at most two references plus an optional return-via step, never a whole-board sweep.
    pub fn progress(&self) -> Progress {
        let completed = self.rows.len() + usize::from(self.return_via_report.is_some());
        Progress { stage: "Checking reference copper", completed, total: self.total }
    }

    /// A worker samples this flag between geometric operations; canceled results are not published.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.canceled.clone()
    }

    /// Evaluate at most one reference or the return-via check, preserving failures as unavailable evidence.
    pub fn step(&mut self) -> bool {
        if self.canceled.load(Ordering::Acquire) || !self.source.fill_current() {
            return true;
        }
        if let Some((side, reference, basis)) = self.pending.next() {
            let evidence = match basis {
                Basis::Observation(evidence) => evidence,
                Basis::NoAuthoredZones => self.analyze(reference, None),
                Basis::CurrentFill(fill) => self.analyze(reference, Some(&fill)),
            };
            self.rows.push(ResultRow { side, reference, evidence });
            return self.pending.len() == 0 && self.return_via_plan.is_none();
        }
        if let Some(plan) = self.return_via_plan.take()
            && let Some(view) = self.source.snapshot.board_view(self.source.target())
        {
            self.return_via_report = plan.evaluate(view, &self.canceled);
        }
        true
    }

    /// Evaluate the projection against captured retained fill, or an authored layer known to have no zones.
    fn analyze(&self, reference: ReferenceTarget, fill: Option<&Fill>) -> Evidence {
        let result = match fill {
            Some(fill) => {
                coverage::analyze_cancellable(fill, &self.track, reference.layer, reference.net, self.minimum_edge_margin_nm, Some(&self.canceled))
            }
            None => coverage::analyze_no_authored_zones(&self.track, self.minimum_edge_margin_nm, &self.canceled),
        };
        geometry_evidence(result)
    }

    /// Take only a complete, still-authoritative report, once; hosts also check session authority.
    pub fn take_report(&mut self) -> Option<Report> {
        (!self.taken
            && self.rows.len() == self.expected_rows
            && self.return_via_plan.is_none()
            && !self.canceled.load(Ordering::Acquire)
            && self.source.fill_current())
        .then(|| {
            self.taken = true;
            Report {
                board: self.source.target(),
                track: self.track.id,
                signal_layer: self.track.layer,
                profile: self.profile,
                fill_generation: self.fill_generation,
                references: std::mem::take(&mut self.rows),
                return_via_distance: self.return_via_report.take(),
            }
        })
    }
}

/// Validate an optional request-local length parameter within the board coordinate range.
fn optional_rule_length(params: &Value, name: &str) -> Result<Option<i64>, CommandError> {
    match params.get(name) {
        None => Ok(None),
        Some(value) => value
            .as_i64()
            .filter(|n| (0..=crate::schematic::MAX_CENTER_NM).contains(n))
            .map(Some)
            .ok_or_else(|| CommandError::InvalidParams(format!("`{name}` must be a length from 0 to the board coordinate range."))),
    }
}

/// Geometry refusals can never masquerade as an empty difference or passing result.
fn geometry_evidence(result: Result<Coverage, String>) -> Evidence {
    match result {
        Ok(geometry) => Evidence::Evaluated { geometry },
        Err(reason) => Evidence::Unavailable { reason },
    }
}

/// Parse stable native UUIDs after the command catalog checked the JSON shape.
fn uuid(params: &Value, name: &str) -> Result<Uuid, CommandError> {
    params[name]
        .as_str()
        .and_then(|text| Uuid::parse_str(text).ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(|| CommandError::InvalidParams(format!("`{name}` needs a non-nil UUID.")))
}
