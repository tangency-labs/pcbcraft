//! Read-only straight-leg reference checks at one selected through signal via.
use super::*;
use crate::board::{
    fill::coverage::finished::transition::{Failure, LocalMaterial},
    track::Via,
};
use std::collections::{BTreeMap, BTreeSet};

pub use crate::board::fill::coverage::finished::transition::{Contact, PieceWitness};

#[cfg(test)]
mod tests;

/// Compare the straight legs of a selected through via and optionally test a nominated return via.
pub const CHECK: &str = "pcb.check_reference_transition";

/// Local signal-leg identification is independent of coverage and nominated return contact.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Topology {
    Identified { signal_net: Uuid, net_basis: SignalNetBasis, scope: TopologyScope },
    Unsupported { reason: String },
    Unavailable { reason: String },
}

/// Which copper the check considered when identifying the two signal legs.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TopologyScope {
    /// Two straight end legs in the ordinary copper model; filled-zone branches and complete
    /// signal topology are not evaluated.
    OrdinaryRoutedCopperOnly,
}

/// Net identity is inferred from the accepted-board material group, not a terminal continuity test.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalNetBasis {
    AcceptedBoardModeledGroup,
}

/// One actual signal leg, with every applicable required side in physical-side order.
#[derive(Debug, Serialize)]
pub struct Leg {
    pub track: Uuid,
    pub signal_layer: Uuid,
    pub references: Vec<ResultRow>,
    /// A selected profile or manual request did not provide the requirements for this leg.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Exactly one leg/reference and one local zone piece, not a fill graph edge or component.
#[derive(Debug, Serialize)]
pub struct ContactSide {
    pub track: Uuid,
    pub side: Side,
    pub reference: ReferenceTarget,
    pub piece: PieceWitness,
    pub contact: Contact,
}

/// Nominated-via material evidence; none of these variants qualifies an electrical return path.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReturnContact {
    NotChecked,
    Unsupported { code: &'static str, reason: String },
    Unavailable { reason: String },
    DirectBoth { sides: [ContactSide; 2] },
    NotBridged { sides: [ContactSide; 2] },
    Unproven { sides: [ContactSide; 2] },
}

/// One captured board, revision and fill observation; full projected coverage and direct contact differ.
#[derive(Debug, Serialize)]
pub struct Report {
    pub board: BoardTarget,
    pub signal_via: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub return_via: Option<Uuid>,
    pub fill_generation: Option<u64>,
    pub legs: Vec<Leg>,
    pub topology: Topology,
    pub return_contact: ReturnContact,
}

impl Report {
    /// Serialize the same result and exact revision/opening authority for headless and live commands.
    pub fn reply(&self, source: &Source) -> Value {
        json!({"revision":source.revision(),"history_root_revision":source.opening,"reference_transition":self})
    }
}

/// The captured source is already validated on this addressed board; topology is evaluated later.
struct Requirements {
    profile: Option<Uuid>,
    explicit: BTreeMap<Uuid, Sides>,
}

impl Requirements {
    /// Resolve only stable IDs and manual target validity at capture, never contact or fill geometry.
    fn parse(view: BoardView<'_>, params: &Value) -> Result<Self, CommandError> {
        match (params.get("profile"), params.get("references")) {
            (Some(_), None) => {
                let id = uuid(params, "profile")?;
                view.reference_intent().profile(id).ok_or_else(|| CommandError::NotFound("Unknown board-local reference profile.".into()))?;
                Ok(Self { profile: Some(id), explicit: BTreeMap::new() })
            }
            (None, Some(references)) => {
                let explicit: BTreeMap<Uuid, Sides> =
                    serde_json::from_value(references.clone()).map_err(|error| CommandError::InvalidParams(format!("`references`: {error}")))?;
                if explicit.len() != 2 {
                    return Err(CommandError::InvalidParams("Provide references for exactly two distinct tracks.".into()));
                }
                for (&id, sides) in &explicit {
                    let tracks = view.tracks();
                    let track = tracks
                        .binary_search_by_key(&id, |track| track.id)
                        .ok()
                        .and_then(|index| tracks.get(index))
                        .ok_or_else(|| CommandError::NotFound("Unknown straight track on the addressed board.".into()))?;
                    sides.validate_manual(view, track.layer)?;
                }
                Ok(Self { profile: None, explicit })
            }
            _ => Err(CommandError::InvalidParams("Provide exactly one of `profile` or `references`.".into())),
        }
    }

    /// Return all locally applicable sides. Manual comparisons must address the complete actual pair.
    fn for_leg(&self, view: BoardView<'_>, track: &Track, pair: &[Track; 2]) -> Result<Sides, String> {
        if let Some(id) = self.profile {
            let mapping = view
                .reference_intent()
                .profile(id)
                .and_then(|profile| profile.signal(track.layer))
                .ok_or("The selected profile does not define references for this signal leg's layer.")?;
            return Ok(Sides { above: mapping.above, below: mapping.below });
        }
        if pair.iter().any(|leg| !self.explicit.contains_key(&leg.id)) {
            return Err("The manual reference track IDs do not match the two physically identified signal legs.".into());
        }
        let sides = &self.explicit[&track.id];
        Ok(Sides { above: sides.above, below: sides.below })
    }
}

/// Bounded disposable work: discover legs, check each leg, then check the optional nominee.
pub struct Job {
    source: Source,
    canceled: Arc<AtomicBool>,
    signal_via: Via,
    return_via: Option<Via>,
    requirements: Requirements,
    observation: FillObservation,
    cache: GeometryCache,
    prepared: Option<Prepared>,
    report: Option<Report>,
    stage: usize,
}

/// A coherent geometry/topology proof is the only input to the later worker stages.
struct Prepared {
    geometry: Arc<BoardGeometry>,
    tracks: [Track; 2],
    signal_net: Uuid,
}

impl Session {
    /// Capture the exact board/revision and one fill observation, without scheduling a pour or doing geometry.
    pub fn reference_transition_job(&self, params: &Value) -> Result<Job, CommandError> {
        self.authorize_command(CHECK)?;
        self.refuse_stale(CHECK, params)?;
        self.validate_project_command(CHECK, params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("No project is open.".into()))?;
        let target = snapshot.resolve_board(params["board"].as_str())?;
        let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("Unknown board.".into()))?;
        let signal_via = resolve_via(view, uuid(params, "signal_via")?)?;
        let return_via = params.get("return_via").map(|_| uuid(params, "return_via").and_then(|id| resolve_via(view, id))).transpose()?;
        if return_via.as_ref().is_some_and(|via| via.id == signal_via.id) {
            return Err(CommandError::InvalidParams("The return via and signal via must be distinct.".into()));
        }
        let requirements = Requirements::parse(view, params)?;
        let (fill_authority, observation) = view.observe_zone_fill();
        let fill_slot_stamp = match &observation {
            FillObservation::Ready { stamp, .. } => Some(stamp.clone()),
            _ => None,
        };
        let report = Report {
            board: target,
            signal_via: signal_via.id,
            return_via: return_via.as_ref().map(|via| via.id),
            profile: requirements.profile,
            fill_generation: fill_slot_stamp.as_ref().map(|stamp| stamp.generation),
            topology: Topology::Unavailable { reason: "Signal legs have not been evaluated.".into() },
            return_contact: ReturnContact::NotChecked,
            legs: Vec::with_capacity(2),
        };
        let effective = view.effective_rules();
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
            canceled: Arc::new(AtomicBool::new(false)),
            signal_via,
            return_via,
            requirements,
            observation,
            cache: self.clearance_cache.clone(),
            prepared: None,
            report: Some(report),
            stage: 0,
        })
    }

    /// Headless execution drains the same bounded job and checks publication authority once more.
    pub(crate) fn check_reference_transition(&self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.reference_transition_job(params)?;
        while !job.step() {}
        if !job.source().is_current(self) {
            return Err(CommandError::Unavailable("The reference transition source changed; check again.".into()));
        }
        let report = job.take_report().ok_or_else(|| CommandError::Unavailable("Reference transition check canceled.".into()))?;
        Ok(report.reply(job.source()))
    }
}

impl Job {
    /// Exact authority checked by the host before publishing or keeping any completed result.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Report bounded stage progress rather than estimating geometry latency.
    pub fn progress(&self) -> Progress {
        Progress { stage: "Checking reference transition", completed: self.stage, total: 4 }
    }

    /// Workers sample this flag between checked geometry operations.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.canceled.clone()
    }

    /// Do one stage, publishing no partial report on cancellation or fill replacement.
    pub fn step(&mut self) -> bool {
        if !self.current() || self.stage >= 4 {
            return true;
        }
        let Some(mut report) = self.report.take() else { return true };
        match self.stage {
            0 => match self.discover_legs() {
                Ok(prepared) => {
                    report.topology = Topology::Identified {
                        signal_net: prepared.signal_net,
                        net_basis: SignalNetBasis::AcceptedBoardModeledGroup,
                        scope: TopologyScope::OrdinaryRoutedCopperOnly,
                    };
                    self.prepared = Some(prepared);
                }
                Err(error) => {
                    report.topology = match error {
                        Failure::Unsupported(reason) => Topology::Unsupported { reason },
                        Failure::Unavailable(reason) => Topology::Unavailable { reason },
                    };
                    if self.return_via.is_some() {
                        report.return_contact = ReturnContact::Unavailable { reason: "The selected via's two signal legs were not proved.".into() };
                    }
                    self.stage = 3;
                }
            },
            1 | 2 => match self.prepared.as_ref().and_then(|prepared| self.coverage(prepared, self.stage - 1)) {
                Some(leg) => report.legs.push(leg),
                None => {
                    report.topology = Topology::Unavailable { reason: "Captured signal legs unavailable.".into() };
                    report.legs.clear();
                    if self.return_via.is_some() {
                        report.return_contact = ReturnContact::Unavailable { reason: "Captured signal geometry unavailable.".into() };
                    }
                    self.stage = 3;
                }
            },
            _ => {
                if let Some(prepared) = &self.prepared {
                    report.return_contact = self.return_contact(prepared, &report.legs);
                }
            }
        }
        self.report = Some(report);
        self.stage += 1;
        self.stage == 4 || !self.current()
    }

    /// Take one completed, uncanceled report; the host also checks the session and authored revision.
    pub fn take_report(&mut self) -> Option<Report> {
        if self.stage == 4 && self.current() { self.report.take() } else { None }
    }

    /// Take a completed report and its display names on a snapshot worker. Look up only the
    /// distinct IDs the report can display; never add names to the wire report or use them to
    /// determine ownership. Unresolved IDs are left for the caller to display as UUIDs.
    pub fn take_report_with_names(&mut self) -> Option<(Report, BTreeMap<Uuid, String>)> {
        let report = self.take_report()?;
        let view = self.view()?;
        let mut ids = BTreeSet::new();
        if let Topology::Identified { signal_net, .. } = report.topology {
            ids.insert(signal_net);
        }
        for row in report.legs.iter().flat_map(|leg| &leg.references) {
            ids.insert(row.reference.net);
            if let Evidence::Evaluated { geometry } = &row.evidence {
                ids.extend(geometry.findings.iter().filter_map(|finding| match finding.kind {
                    coverage::FindingKind::WrongNet { net, .. } | coverage::FindingKind::WrongNetCopper { net, .. } => Some(net),
                    _ => None,
                }));
            }
        }
        let mut names = BTreeMap::new();
        for id in ids {
            if !self.current() {
                return None;
            }
            if let Some(name) = view.reference_net_name(id) {
                names.insert(id, name.to_owned());
            }
        }
        self.current().then_some((report, names))
    }

    /// Cancellation and explicit repour/unfill can revoke publication during worker operations.
    fn current(&self) -> bool {
        !self.canceled.load(Ordering::Acquire) && self.source.fill_current()
    }

    /// Reuse the exact ready-fill geometry when present, otherwise resolve ordinary signal copper.
    fn discover_legs(&self) -> Result<Prepared, Failure> {
        let geometry = finished::prepare(&self.source, self.ready_fill(), &self.cache, &self.canceled).map_err(Failure::Unavailable)?;
        let view = self.view().ok_or_else(|| Failure::Unavailable("Captured board unavailable.".into()))?;
        let material = LocalMaterial::new(view, &geometry, &self.canceled)?;
        let legs = material.signal_legs(&self.signal_via)?;
        Ok(Prepared { tracks: legs.tracks.map(Clone::clone), signal_net: legs.net, geometry })
    }

    /// Report the existing full-cap finished coverage, preserving every required side and its fill basis.
    fn coverage(&self, prepared: &Prepared, index: usize) -> Option<Leg> {
        let tracks = &prepared.tracks;
        let track = tracks.get(index)?;
        let view = self.view()?;
        let mut result = Leg { track: track.id, signal_layer: track.layer, references: Vec::new(), reason: None };
        let sides = match self.requirements.for_leg(view, track, tracks) {
            Ok(sides) => sides,
            Err(reason) => {
                result.reason = Some(reason);
                return Some(result);
            }
        };
        let geometry = &prepared.geometry;
        for (side, reference) in sides.iter() {
            let evidence = match layer_basis(view, self.requirements.profile, track.layer, side, reference) {
                LayerBasis::Unresolved(reason) => Evidence::Unavailable { reason },
                LayerBasis::NoAuthoredZones => geometry_evidence(finished::analyze(view, geometry, None, track, reference, &self.canceled)),
                LayerBasis::NeedsFill => match capture_from_fill(view, reference.layer, &self.observation) {
                    Basis::Observation(evidence) => evidence,
                    Basis::CurrentFill(fill) => geometry_evidence(finished::analyze(view, geometry, Some(&fill), track, reference, &self.canceled)),
                    Basis::NoAuthoredZones => Evidence::Unavailable { reason: "Captured fill basis unavailable.".into() },
                },
            };
            result.references.push(ResultRow { side, reference, evidence });
        }
        Some(result)
    }

    /// Classify only current targets. Distinct nets require a separate supported model even
    /// without a nominee; full projected coverage is not a precondition for local contact.
    fn return_contact(&self, prepared: &Prepared, legs: &[Leg]) -> ReturnContact {
        let [first, second] = legs else { return ReturnContact::NotChecked };
        if first.references.is_empty() || second.references.is_empty() {
            return if self.return_via.is_some() { missing_contact_sides() } else { ReturnContact::NotChecked };
        }
        let Some(view) = self.view() else {
            return ReturnContact::Unavailable { reason: "Captured board unavailable.".into() };
        };
        for leg in legs {
            for row in &leg.references {
                if let Some(reason) = saved_binding_blocker(view, self.requirements.profile, leg.signal_layer, row.side) {
                    return if self.return_via.is_some() { ReturnContact::Unavailable { reason } } else { ReturnContact::NotChecked };
                }
            }
        }
        if reference_nets_differ(&first.references, &second.references) {
            return unsupported(
                "different_reference_nets",
                "The two legs require different sets of reference nets. This requires an explicitly supported return network, not a stitching via.",
            );
        }
        let Some(via) = &self.return_via else { return ReturnContact::NotChecked };
        let ([a], [b]) = (first.references.as_slice(), second.references.as_slice()) else {
            return missing_contact_sides();
        };
        if a.reference.layer == b.reference.layer || a.reference.net == prepared.signal_net {
            return unsupported(
                "reference_identity",
                "A direct return-via witness requires two distinct reference layers with a common net different from the signal net.",
            );
        }
        let Some(fill) = self.ready_fill() else {
            return ReturnContact::Unavailable {
                reason: match &self.observation {
                    FillObservation::Suppressed => "Copper pours are removed. Pour copper and check again.".into(),
                    FillObservation::Failed(reason) => reason.clone(),
                    _ => "No current pour had finished when this check began.".into(),
                },
            };
        };
        for row in [a, b] {
            if let LayerBasis::Unresolved(reason) = physical_layer_basis(view, row.reference.layer) {
                return ReturnContact::Unavailable { reason };
            }
            if let Basis::Observation(Evidence::Unavailable { reason } | Evidence::Pending { reason }) =
                capture_from_fill(view, row.reference.layer, &self.observation)
            {
                return ReturnContact::Unavailable { reason };
            }
        }
        match self.prove_contacts(prepared, view, via, fill, [a, b]) {
            Ok(sides) if sides.iter().all(|side| matches!(side.contact, Contact::PositiveArea { .. })) => ReturnContact::DirectBoth { sides },
            Ok(sides) if sides.iter().any(|side| matches!(side.contact, Contact::Separated { .. })) => ReturnContact::NotBridged { sides },
            Ok(sides) => ReturnContact::Unproven { sides },
            Err((code, Failure::Unsupported(reason))) => ReturnContact::Unsupported { code, reason },
            Err((_, Failure::Unavailable(reason))) => ReturnContact::Unavailable { reason },
        }
    }

    /// Check both exact source pieces independently of existing graph/component equality.
    fn prove_contacts(
        &self,
        prepared: &Prepared,
        view: BoardView<'_>,
        via: &Via,
        fill: &Fill,
        rows: [&ResultRow; 2],
    ) -> Result<[ContactSide; 2], (&'static str, Failure)> {
        let [a, b] = &prepared.tracks;
        let material = LocalMaterial::new(view, &prepared.geometry, &self.canceled).map_err(|reason| ("physical_model", reason))?;
        let annulus = material.return_annulus(via, rows[0].reference.net).map_err(|reason| ("return_via_ineligible", reason))?;
        let side = |track: &Track, row: &ResultRow| {
            let (piece, contact) = material.contact_on_leg(fill, track, row.reference, &annulus).map_err(|reason| ("reference_piece", reason))?;
            Ok(ContactSide { track: track.id, side: row.side, reference: row.reference, piece, contact })
        };
        Ok([side(a, rows[0])?, side(b, rows[1])?])
    }

    /// Access only the immutable board resolved during capture.
    fn view(&self) -> Option<BoardView<'_>> {
        self.source.snapshot.board_view(self.source.target)
    }

    /// Ready only means the retained slot from capture; never consult the live cache again.
    fn ready_fill(&self) -> Option<&Fill> {
        match &self.observation {
            FillObservation::Ready { fill, .. } => Some(fill),
            _ => None,
        }
    }
}

/// A missing via is an exact-board addressing error, never a search across other boards.
fn resolve_via(view: BoardView<'_>, id: Uuid) -> Result<Via, CommandError> {
    let vias = view.vias();
    vias.binary_search_by_key(&id, |via| via.id)
        .ok()
        .and_then(|index| vias.get(index))
        .cloned()
        .ok_or_else(|| CommandError::NotFound("Choose an existing through via on the addressed board.".into()))
}

/// At most two sides per leg: compare net membership, not side order or multiplicity.
/// Equal sets are not proof that any two physical references share a return path.
fn reference_nets_differ(first: &[ResultRow], second: &[ResultRow]) -> bool {
    let has_net_missing_from = |from: &[ResultRow], to: &[ResultRow]| from.iter().any(|a| !to.iter().any(|b| a.reference.net == b.reference.net));
    has_net_missing_from(first, second) || has_net_missing_from(second, first)
}

/// A nominated via needs exactly one reference side on each of its two signal legs.
fn missing_contact_sides() -> ReturnContact {
    unsupported("reference_sides", "A direct return-via witness requires one reference side on each signal leg.")
}

/// Stable explanation codes distinguish unsupported models from missing geometry or known separation.
fn unsupported(code: &'static str, reason: &str) -> ReturnContact {
    ReturnContact::Unsupported { code, reason: reason.into() }
}
