//! Board-local reference geometry queries. Capturing a job never starts or waits for a pour.
use super::{
    clearance::{BoardGeometry, GeometryCache},
    fill::{
        Fill, FillObservation, ProblemKind,
        coverage::{self, Coverage, finished},
    },
    reference_intent::{ReferenceBinding, ReferenceBindingState, ReferenceTarget},
    setup,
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

#[cfg(test)]
mod tests;
mod zone_worker;

pub mod transition;

pub use super::reference_intent::ReferenceSide as Side;
pub use zone_worker::{
    MAX_CHUNK_BYTES, MAX_ISLAND_BYTES, MAX_ISLANDS, MAX_MANIFEST_BYTES, MAX_REPORT_BYTES, ZoneWorkerDispatch, ZoneWorkerError, ZoneWorkerHost,
    ZoneWorkerPreparation, ZoneWorkerReport, evaluate_zone_worker,
};

/// Check geometric evidence for a straight track against a saved profile or explicit references.
pub const CHECK: &str = "pcb.check_reference_copper";

/// Select the geometric evidence to inspect; neither method qualifies a return path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// Historical default: retained zone fill only, excluding ordinary pads, tracks and vias.
    #[default]
    ZoneFill,
    /// Modeled material from accepted ordinary copper and current retained fill, after stock and openings.
    FinishedMaterial,
}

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
    /// Present for explicitly requested finished-material reports, including pending/unavailable rows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<Method>,
    pub references: Vec<ResultRow>,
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
    #[serde(default, deserialize_with = "setup::present")]
    above: Option<ReferenceTarget>,
    #[serde(default, deserialize_with = "setup::present")]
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

/// Capture one and only one selection source; approval to inspect an old profile is not approval
/// to reuse its historical net UUID in a new manual comparison.
fn selection(params: &Value, view: BoardView<'_>, signal_layer: Uuid) -> Result<(Option<Uuid>, Sides), CommandError> {
    match (params.get("profile"), params.get("references")) {
        (Some(_), None) => {
            let profile = uuid(params, "profile")?;
            let mapping = view
                .reference_intent()
                .profile(profile)
                .ok_or_else(|| CommandError::NotFound("Unknown board-local reference profile.".into()))?
                .signal(signal_layer)
                .ok_or_else(|| CommandError::Unavailable("The selected profile does not define references for the track's layer.".into()))?;
            Ok((Some(profile), Sides { above: mapping.above, below: mapping.below }))
        }
        (None, Some(references)) => {
            let sides: Sides =
                serde_json::from_value(references.clone()).map_err(|error| CommandError::InvalidParams(format!("`references`: {error}")))?;
            sides.validate_manual(view, signal_layer)?;
            Ok((None, sides))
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

/// A saved UUID is not a current target while its specific binding requires review.
/// Manual targets have already been validated when captured.
fn saved_binding_blocker(view: BoardView<'_>, profile: Option<Uuid>, signal_layer: Uuid, side: Side) -> Option<String> {
    let state = view.reference_binding_state(ReferenceBinding::ProfileSide { profile: profile?, signal_layer, side });
    (state != Some(ReferenceBindingState::Ready)).then(|| {
        let state = state.map_or("missing", |state| state.as_str());
        format!("The saved reference binding is {state}; review its identity in Board Setup.")
    })
}

/// Resolve saved identity before interpreting physical coverage on this layer.
fn layer_basis(view: BoardView<'_>, profile: Option<Uuid>, signal_layer: Uuid, side: Side, reference: ReferenceTarget) -> LayerBasis {
    if let Some(reason) = saved_binding_blocker(view, profile, signal_layer, side) {
        LayerBasis::Unresolved(reason)
    } else {
        physical_layer_basis(view, reference.layer)
    }
}

/// A retired or ambiguous authored zone is not an empty layer, even if the fill worker
/// omitted it. This does not determine the identity of the requested reference.
fn physical_layer_basis(view: BoardView<'_>, layer: Uuid) -> LayerBasis {
    let mut zones = view.zones().iter().filter(|zone| zone.layer == layer);
    let Some(first) = zones.next() else { return LayerBasis::NoAuthoredZones };
    if std::iter::once(first).chain(zones).any(|zone| view.zone_net_state(zone.net) != "active") {
        LayerBasis::Unresolved("An authored zone on the reference layer has an unresolved net; review the zone before interpreting coverage.".into())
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
                    && zones.binary_search_by_key(&problem.zone, |zone| zone.id).ok().is_none_or(|index| zones[index].layer == layer)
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
        FillObservation::Failed(reason) => Basis::Observation(Evidence::Unavailable { reason: reason.clone() }),
    }
}

/// A captured, bounded query over a track and at most two references. Only its host publishes.
pub struct Job {
    source: Source,
    track: Track,
    profile: Option<Uuid>,
    method: Method,
    material: Option<MaterialPreparation>,
    pending: std::vec::IntoIter<(Side, ReferenceTarget, Basis)>,
    rows: Vec<ResultRow>,
    total: usize,
    canceled: Arc<AtomicBool>,
}

struct MaterialPreparation {
    cache: GeometryCache,
    geometry: Option<Result<Arc<BoardGeometry>, String>>,
}

impl Session {
    /// Validate exact board-local identities and capture only already available evidence.
    /// Explicit unfill/repour revokes the job, and Ready evidence additionally requires the
    /// same completed slot. Pending reports describe only their capture instant.
    pub fn reference_check_job(&self, params: &Value) -> Result<Job, CommandError> {
        self.authorize_command(CHECK)?;
        self.refuse_stale(CHECK, params)?;
        self.validate_project_command(CHECK, params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("No project is open.".into()))?;
        let target = snapshot.resolve_board(params["board"].as_str())?;
        let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("Unknown board.".into()))?;
        let track_id = uuid(params, "track")?;
        let tracks = view.tracks();
        let track = tracks
            .binary_search_by_key(&track_id, |track| track.id)
            .ok()
            .and_then(|index| tracks.get(index))
            .cloned()
            .ok_or_else(|| CommandError::NotFound("Choose an existing straight track on the addressed board.".into()))?;
        let (profile, sides) = selection(params, view, track.layer)?;
        let method: Method = params
            .get("method")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|error| CommandError::InvalidParams(format!("`method`: {error}")))?
            .unwrap_or_default();
        let material = (method == Method::FinishedMaterial).then(|| MaterialPreparation { cache: self.clearance_cache.clone(), geometry: None });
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
        let (fill_authority, fill_slot_stamp) = match fill {
            Some((authority, FillObservation::Ready { stamp, .. })) => (authority, Some(stamp)),
            Some((authority, _)) => (authority, None),
            None => (snapshot.fill_authority(), None),
        };
        let effective = view.effective_rules();
        let total = pending.len();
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
            method,
            material,
            pending: pending.into_iter(),
            rows: Vec::with_capacity(total),
            total,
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

    /// Stage progress counts at most two references, never a whole-board sweep.
    pub fn progress(&self) -> Progress {
        Progress { stage: "Checking reference copper", completed: self.rows.len(), total: self.total }
    }

    /// A worker samples this flag between geometric operations; canceled results are not published.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.canceled.clone()
    }

    /// Evaluate at most one reference, preserving failures as unavailable evidence.
    pub fn step(&mut self) -> bool {
        if self.canceled.load(Ordering::Acquire) || !self.source.fill_current() {
            return true;
        }
        let Some((side, reference, basis)) = self.pending.next() else { return true };
        let evidence = match basis {
            Basis::Observation(evidence) => evidence,
            Basis::NoAuthoredZones => self.analyze(reference, None),
            Basis::CurrentFill(fill) => self.analyze(reference, Some(&fill)),
        };
        self.rows.push(ResultRow { side, reference, evidence });
        self.pending.len() == 0
    }

    /// Reuse one physical preparation across reported sides; only evaluate it on the worker.
    fn analyze(&mut self, reference: ReferenceTarget, fill: Option<&Fill>) -> Evidence {
        let result = if let Some(material) = &mut self.material {
            let prepared = material.geometry.get_or_insert_with(|| finished::prepare(&self.source, fill, &material.cache, &self.canceled));
            match (self.source.snapshot.board_view(self.source.target), prepared) {
                (Some(view), Ok(geometry)) => finished::analyze(view, geometry, fill, &self.track, reference, &self.canceled),
                (_, Err(reason)) => Err(reason.clone()),
                (None, _) => Err("Captured board unavailable.".into()),
            }
        } else if let Some(fill) = fill {
            coverage::analyze_cancellable(fill, &self.track, reference.layer, reference.net, Some(&self.canceled))
        } else {
            coverage::analyze_no_authored_zones(&self.track, &self.canceled)
        };
        geometry_evidence(result)
    }

    /// Take only a complete, still-authoritative report, once; hosts also check session authority.
    pub fn take_report(&mut self) -> Option<Report> {
        (self.rows.len() == self.total && !self.rows.is_empty() && !self.canceled.load(Ordering::Acquire) && self.source.fill_current()).then(|| {
            Report {
                board: self.source.target(),
                track: self.track.id,
                signal_layer: self.track.layer,
                profile: self.profile,
                method: (self.method == Method::FinishedMaterial).then_some(self.method),
                fill_generation: self.source.fill_slot_stamp.as_ref().map(|stamp| stamp.generation),
                references: std::mem::take(&mut self.rows),
            }
        })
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
