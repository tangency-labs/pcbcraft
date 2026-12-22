//! Reviewable routing proposals layered over the disposable clearance overlay.
//!
//! A [`RoutingProposal`] carries only added tracks and through vias bound to a captured
//! [`Authority`] (board target, revision, session identity and effective clearance rules, e.g.
//! IPC-2221B Table 6-1 conductor spacing). Previewing via [`Overlay`] and checking DRC against an
//! in-memory candidate snapshot never mutate the session; applying commits every added track and
//! via in a single [`Session`] undo step and refuses stale authority with no silent rebase.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use serde::Serialize;
use uuid::Uuid;

use super::{
    census::ApplyCensusGate,
    clearance::{Authority, BindingMismatch, BoardGeometry, ClearanceQuery, ObjectKind, Overlay, OverlayDecision, OverlayResults, QueryBinding},
    drc::{Kind, Page, Report as DrcReport, Violation as DrcViolation},
    footprint_rule_area,
    geometry::Contour,
    track::{self, Track, Via},
};
use crate::{ADD_TRACKS, CommandError, Project, Session, schematic::Point};

mod job;
mod report;
pub use job::{MAX_CLOSED_ROUTING_RECEIPTS, MAX_LIVE_ROUTING_RECEIPTS, RoutingAsk, RoutingJob, RoutingJobs, RoutingReceipt};
pub use report::{ReferenceLimits, RoutingJobOutcome, RoutingJobReport, RoutingRun, RoutingWorkload, UnresolvedConnection, UnresolvedReason};

/// One full design check of a detached snapshot, with its ratsnest counts when available.
type CheckedSnapshot = (DrcReport, Option<super::drc::ConnectivityCounts>);

#[cfg(test)]
mod tests;

/// One added track or via inside a [`RoutingProposal`] with optional overlay intent and net label.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ProposedTrack {
    track: Track,
    intended_from: Option<usize>,
    net_hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProposedVia {
    via: Via,
    assignment: Option<usize>,
    intended_from: Option<usize>,
    net_hint: Option<String>,
}

/// Overlay clearance violation or net conflict observed while probing one proposed item.
#[derive(Clone, Debug, PartialEq)]
pub struct ProposalOverlayFinding {
    pub item_id: Uuid,
    pub decision: OverlayDecision,
}

/// Result of projecting a [`RoutingProposal`] into a disposable [`Overlay`] and probing every item.
pub struct ProposalOverlayReport {
    pub authority: Authority,
    pub checked_items: usize,
    pub results: Vec<(Uuid, OverlayResults)>,
    pub findings: Vec<ProposalOverlayFinding>,
}

impl ProposalOverlayReport {
    /// True when every proposed track and via clears all non-same-net copper with no short.
    pub fn is_clean(&self) -> bool {
        self.findings.is_empty()
    }
}

/// In-memory DRC comparison between the captured baseline snapshot and the proposed candidate.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ProposalDrcReport {
    pub baseline: DrcReport,
    pub candidate: DrcReport,
    pub new_violations: Vec<DrcViolation>,
    connectivity_before_after: [Option<super::drc::ConnectivityCounts>; 2],
}

impl ProposalDrcReport {
    /// Compare the captured baseline check with the candidate check, keeping both listings.
    fn compare(baseline: CheckedSnapshot, candidate: CheckedSnapshot) -> Self {
        let ((baseline, before), (candidate, after)) = (baseline, candidate);
        let new_violations = diff_new_violations(&baseline.violations, &candidate.violations);
        Self { baseline, candidate, new_violations, connectivity_before_after: [before, after] }
    }

    /// True when the proposal introduces zero DRC findings beyond the captured baseline.
    ///
    /// A clean candidate needs no baseline listing. Otherwise require both full listings
    /// and compare per-kind counts so a new finding past the page cannot pass.
    pub fn introduces_no_new_findings(&self) -> bool {
        if self.candidate.total == 0 {
            return true;
        }
        self.new_violations.is_empty()
            && self.baseline.next.is_none()
            && self.candidate.next.is_none()
            && self.candidate.counts.iter().all(|(kind, &count)| count <= self.baseline.counts.get(kind).copied().unwrap_or(0))
    }
}

impl Project {
    /// DRC can populate or evict board-specific caches even when checking the baseline.
    fn routing_snapshot(&self) -> Self {
        let fill = self.board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner).detached();
        Self { board_fill: Arc::new(std::sync::Mutex::new(fill)), board_graphics: Arc::default(), via_contacts: Arc::default(), ..self.clone() }
    }
}

/// Added-copper routing proposal bound to one immutable snapshot [`Authority`].
///
/// Proposals never remove or modify existing copper. Dropping a proposal discards it with zero
/// effect on the board or undo history.
#[derive(Clone, Debug)]
pub struct RoutingProposal {
    authority: Authority,
    binding: QueryBinding,
    copper_layers: Vec<Uuid>,
    source_nets: Vec<Vec<usize>>,
    assignment_nets: Option<BTreeMap<Uuid, usize>>,
    unassigned_pads: BTreeMap<String, usize>,
    existing_tracks: usize,
    existing_vias: usize,
    tracks: Vec<ProposedTrack>,
    vias: Vec<ProposedVia>,
    used_ids: BTreeSet<Uuid>,
}

impl RoutingProposal {
    /// Start an empty routing proposal anchored to a captured [`ClearanceQuery`].
    pub fn new(query: &ClearanceQuery) -> Self {
        let mut used_ids = BTreeSet::new();
        let mut existing_tracks = 0;
        let mut existing_vias = 0;
        if let Some(view) = query.authority().view() {
            existing_tracks = view.tracks().len();
            existing_vias = view.vias().len();
            used_ids.extend(view.tracks().iter().map(|track| track.id));
            used_ids.extend(view.vias().iter().map(|via| via.id));
            used_ids.extend(view.arc_tracks().iter().map(|arc| arc.id));
        }
        Self {
            authority: query.authority().clone(),
            binding: query.binding(),
            copper_layers: query.copper_layers().to_vec(),
            assignment_nets: None,
            source_nets: query.objects().iter().map(|item| item.intended_nets.clone()).collect(),
            unassigned_pads: query
                .objects()
                .iter()
                .filter(|item| item.kind == ObjectKind::Pad && item.intended_nets.is_empty())
                .map(|item| (item.name.clone(), item.island))
                .collect(),
            existing_tracks,
            existing_vias,
            tracks: Vec::new(),
            vias: Vec::new(),
            used_ids,
        }
    }

    /// Snapshot authority (board target, revision, session and effective rules) captured at build.
    pub fn authority(&self) -> &Authority {
        &self.authority
    }

    /// Check snapshot currency. Apply additionally compares diagnostic overrides with live rules.
    pub fn is_current(&self, session: &Session) -> bool {
        self.authority.is_current(session)
    }

    /// Proposed added track segments in insertion order.
    pub fn tracks(&self) -> impl Iterator<Item = &Track> {
        self.tracks.iter().map(|entry| &entry.track)
    }

    /// Proposed added through vias in insertion order.
    pub fn vias(&self) -> impl Iterator<Item = &Via> {
        self.vias.iter().map(|entry| &entry.via)
    }

    /// Total number of added copper objects in this proposal.
    pub fn len(&self) -> usize {
        self.tracks.len() + self.vias.len()
    }

    /// True when the proposal carries no tracks and no vias.
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty() && self.vias.is_empty()
    }

    /// Optional net label recorded for an added object, supporting net-by-net overlay inspection.
    pub fn net_hint(&self, id: Uuid) -> Option<&str> {
        self.tracks
            .iter()
            .find(|entry| entry.track.id == id)
            .and_then(|entry| entry.net_hint.as_deref())
            .or_else(|| self.vias.iter().find(|entry| entry.via.id == id).and_then(|entry| entry.net_hint.as_deref()))
    }

    /// Filter added tracks and vias by net label for net-by-net review before apply.
    pub fn items_for_net<'a>(&'a self, net: &str) -> (Vec<&'a Track>, Vec<&'a Via>) {
        let tracks = self.tracks.iter().filter(|entry| entry.net_hint.as_deref() == Some(net)).map(|entry| &entry.track).collect();
        let vias = self.vias.iter().filter(|entry| entry.net_hint.as_deref() == Some(net)).map(|entry| &entry.via).collect();
        (tracks, vias)
    }

    /// Locate a source copper object index in `query` whose contour touches `at` on `layer`.
    pub fn source_index_at(query: &ClearanceQuery, layer: Uuid, at: Point) -> Option<usize> {
        let probe = Contour::capsule(at, at, 1.0);
        let mut ids = query.candidates_within(&probe, &[layer], 1.0).ok()?;
        ids.sort_unstable();
        ids.into_iter().find(|&index| !query.objects()[index].mechanical && query.objects()[index].contour.touches(&probe))
    }

    fn check_capacity(&self, additional: usize) -> Result<(), CommandError> {
        if self.len() + additional > ClearanceQuery::OVERLAY_LIMIT {
            let limit = ClearanceQuery::OVERLAY_LIMIT;
            return Err(CommandError::CapExceeded(format!("a routing proposal supports at most {limit} tracks and vias combined")));
        }
        Ok(())
    }

    /// Add one validated track segment to this proposal without editing the session.
    pub fn add_track(&mut self, track: Track, intended_from: Option<usize>, net_hint: Option<String>) -> Result<(), CommandError> {
        self.check_capacity(1)?;
        track.validate().map_err(CommandError::InvalidParams)?;
        if !self.copper_layers.contains(&track.layer) {
            return Err(CommandError::InvalidParams("proposed track layer is not a copper layer in the captured board setup".into()));
        }
        if self.existing_tracks + self.tracks.len() >= track::MAX_TRACKS {
            return Err(CommandError::InvalidParams(format!("a board can hold at most {} track segments", track::MAX_TRACKS)));
        }
        if intended_from.is_some_and(|index| index >= self.source_nets.len()) {
            return Err(CommandError::NotFound("unknown source copper object".into()));
        }
        if self.used_ids.contains(&track.id) {
            return Err(CommandError::InvalidParams("proposed track identity duplicates an existing or proposed object".into()));
        }
        self.used_ids.insert(track.id);
        self.tracks.push(ProposedTrack { track, intended_from, net_hint });
        Ok(())
    }

    /// Add one validated through via to this proposal without editing the session.
    pub fn add_via(&mut self, via: Via, intended_from: Option<usize>, net_hint: Option<String>) -> Result<(), CommandError> {
        self.check_capacity(1)?;
        via.validate().map_err(CommandError::InvalidParams)?;
        if self.copper_layers.len() < 2 {
            return Err(CommandError::InvalidParams("proposed via requires at least two copper layers".into()));
        }
        if self.existing_vias + self.vias.len() >= track::MAX_VIAS {
            return Err(CommandError::InvalidParams(format!("a board can hold at most {} vias", track::MAX_VIAS)));
        }
        if intended_from.is_some_and(|index| index >= self.source_nets.len()) {
            return Err(CommandError::NotFound("unknown source copper object".into()));
        }
        let assignment = if let Some(address) = via.net_assignment {
            let project = self.authority.snapshot();
            if project.via_net_state(address) != "active" {
                return Err(CommandError::InvalidParams("proposed via net assignment must target an active net".into()));
            }
            // The first assigned via also needs the mapping, before the board has via intent.
            let nets = self.assignment_nets.get_or_insert_with(|| project.accepted_net_memberships().ids);
            Some(
                *nets
                    .get(&address.net)
                    .ok_or_else(|| CommandError::InvalidParams("proposed via assignment has no captured board membership".into()))?,
            )
        } else {
            None
        };
        if self.used_ids.contains(&via.id) {
            return Err(CommandError::InvalidParams("proposed via identity duplicates an existing or proposed object".into()));
        }
        self.used_ids.insert(via.id);
        self.vias.push(ProposedVia { via, assignment, intended_from, net_hint });
        Ok(())
    }

    /// Materialize this proposal onto a disposable [`Overlay`] sharing `query`'s spatial index.
    pub fn populate_overlay<'a>(&self, query: &'a ClearanceQuery) -> Result<Overlay<'a>, CommandError> {
        if let Err(mismatch) = self.binding.check(query) {
            return Err(match mismatch {
                BindingMismatch::Rules => CommandError::InvalidParams("proposal was built under different board rules or clearance".into()),
                BindingMismatch::Target | BindingMismatch::Revision | BindingMismatch::Snapshot => {
                    CommandError::StaleRevision { current: query.authority().revision() }
                }
            });
        }
        self.check_pour_authority()?;
        let mut overlay = query.overlay();
        for entry in &self.tracks {
            let contour = Contour::segment(entry.track.start, entry.track.end, entry.track.width_nm)?;
            overlay.add(entry.track.id, contour, vec![entry.track.layer], entry.intended_from)?;
        }
        for entry in &self.vias {
            let contour = via_contour(&entry.via);
            overlay.add_with_assignment(entry.via.id, contour, self.copper_layers.clone(), entry.intended_from, entry.assignment)?;
        }
        if self.vias.iter().any(|entry| entry.assignment.is_some()) {
            overlay.include_assignments(self.vias())?;
        }
        Ok(overlay)
    }

    /// Project every proposed track and via into the shared [`Overlay`] and check clearance.
    /// Returns [`CommandError::CapExceeded`] rather than a partial report above 65,536 decisions.
    pub fn check_overlay(&self, query: &ClearanceQuery) -> Result<ProposalOverlayReport, CommandError> {
        let overlay = self.populate_overlay(query)?;
        let results = if self.is_empty() {
            Vec::new()
        } else {
            let (candidate, _) = self.additions(&self.baseline()?)?;
            let view = candidate.board_view(self.authority.target()).ok_or_else(|| CommandError::NotFound("board unavailable".into()))?;
            let geometry = BoardGeometry::try_with_arcs(view).map_err(CommandError::InvalidParams)?;
            self.require_zone_targets(&geometry)?;
            let ids = self.tracks().map(|track| track.id).chain(self.vias().map(|via| via.id));
            overlay.probe_completed(&geometry, ids)?
        };
        let mut findings = Vec::new();
        for &(item_id, ref probe) in &results {
            for decision in &probe.decisions {
                if decision.clearance_violation || decision.conflicting_nets {
                    findings.push(ProposalOverlayFinding { item_id, decision: decision.clone() });
                }
            }
        }
        Ok(ProposalOverlayReport { authority: self.authority.clone(), checked_items: results.len(), results, findings })
    }

    /// Build a detached candidate with schema, keepout and net-join checks, before full DRC.
    pub fn candidate_project(&self) -> Result<Project, CommandError> {
        self.build_candidate(&self.baseline()?)
    }

    fn baseline(&self) -> Result<Project, CommandError> {
        let detached = self.authority.snapshot().routing_snapshot();
        self.check_pour_authority()?;
        Ok(detached)
    }

    fn check_pour_authority(&self) -> Result<(), CommandError> {
        if !self.authority.fill_is_current() {
            return Err(CommandError::Unavailable("Pour policy changed since routing capture.".into()));
        }
        Ok(())
    }

    fn additions(&self, baseline: &Project) -> Result<(Project, BTreeSet<Uuid>), CommandError> {
        let mut candidate = baseline.routing_snapshot();
        let mut added_ids = BTreeSet::new();
        {
            let board = Arc::make_mut(&mut candidate.board);
            for entry in &self.tracks {
                added_ids.insert(entry.track.id);
                board.tracks.push(entry.track.clone());
            }
            let mut centers: BTreeSet<_> = board.vias.iter().map(|via| (via.at.x_nm, via.at.y_nm)).collect();
            for entry in &self.vias {
                if !centers.insert((entry.via.at.x_nm, entry.via.at.y_nm)) {
                    return Err(CommandError::InvalidParams("Proposed via center is already occupied.".into()));
                }
                added_ids.insert(entry.via.id);
                board.vias.push(entry.via.clone());
            }
            track::validate(baseline, &mut board.tracks, &mut board.vias).map_err(CommandError::InvalidParams)?;
        }
        Ok((candidate, added_ids))
    }

    fn build_candidate(&self, baseline: &Project) -> Result<Project, CommandError> {
        let (candidate, added_ids) = self.additions(baseline)?;
        if !added_ids.is_empty() {
            let view = candidate
                .board_view(self.authority.target())
                .ok_or_else(|| CommandError::NotFound("captured board is no longer available".into()))?;
            footprint_rule_area::refuse_added_copper(view, &added_ids)?;
            if let Some(join) = track::short_for_copper_edit(&candidate, &added_ids, &BTreeSet::new()).map_err(CommandError::Unavailable)? {
                return Err(join.refuse(|a, b| format!("Routing proposal would connect nets {a} and {b}."), &Default::default()));
            }
            let geometry = BoardGeometry::try_with_arcs(view).map_err(CommandError::InvalidParams)?;
            self.require_zone_targets(&geometry)?;
            self.validate_memberships(&geometry)?;
            if track::has_placed_net_ties(&candidate) {
                track::validate_tie_contacts(baseline, self.authority.target(), &geometry, &added_ids, &BTreeSet::new())?;
            }
        }
        Ok(candidate)
    }

    /// Never silently add a retained zone assignment to reviewed copper. Like standalone
    /// placement, resolve contacted copper first, across the complete proposed route. If
    /// placement would need zone inheritance or a choice, require a new explicit proposal.
    fn require_zone_targets(&self, geometry: &BoardGeometry) -> Result<(), CommandError> {
        let zones = &self.authority.snapshot().board.zones;
        if zones.is_empty() || self.vias.is_empty() {
            return Ok(());
        }
        let contacted: BTreeSet<_> = geometry
            .items
            .iter()
            .filter(|item| item.kind == ObjectKind::Via && item.intended_nets.len() == 1)
            .map(|item| item.name.as_str())
            .collect();
        for via in self.vias() {
            if via.net_assignment.is_none() && !contacted.contains(via.id.to_string().as_str()) && zones.iter().any(|zone| zone.contains(via.at)) {
                return Err(CommandError::InvalidParams(format!("Choose an explicit net for standalone via {} inside a zone.", via.id)));
            }
        }
        Ok(())
    }

    /// Additions cannot renumber the captured board intent. Compare complete island membership
    /// by footprint/pad key and copper UUID, not by an island ordinal or display label.
    fn validate_memberships(&self, geometry: &BoardGeometry) -> Result<(), CommandError> {
        let mut routes = BTreeMap::new();
        let mut origins = BTreeMap::new();
        for item in &geometry.items {
            if item.kind == ObjectKind::Pad
                && let Some(&origin) = self.unassigned_pads.get(&item.name)
            {
                if !item.intended_nets.is_empty() {
                    return Err(CommandError::InvalidParams(format!("Routing proposal assigns a net to unassigned pad {}.", item.name)));
                }
                if origins.insert(item.island, origin).is_some_and(|previous| previous != origin) {
                    return Err(CommandError::InvalidParams("Routing proposal joins separate unassigned pad islands.".into()));
                }
            }
            if matches!(item.kind, ObjectKind::Track | ObjectKind::Via) {
                routes.insert(item.name.as_str(), item.intended_nets.as_slice());
            }
        }
        let check = |id: Uuid, source: Option<usize>, assignment: Option<usize>| {
            let actual = routes.get(id.to_string().as_str()).ok_or_else(|| CommandError::Unavailable("Missing proposed copper.".into()))?;
            if source.is_some_and(|i| !self.source_nets[i].is_empty() && *actual != self.source_nets[i])
                || assignment.is_some_and(|net| *actual != [net])
            {
                return Err(CommandError::InvalidParams(format!("Proposed copper {id} does not match its intended net.")));
            }
            Ok(())
        };
        for entry in &self.tracks {
            check(entry.track.id, entry.intended_from, None)?;
        }
        for entry in &self.vias {
            check(entry.via.id, entry.intended_from, entry.assignment)?;
        }
        Ok(())
    }

    /// Run DRC on the captured baseline snapshot and on the in-memory candidate snapshot.
    pub fn check_drc(&self) -> Result<ProposalDrcReport, CommandError> {
        self.checked_candidate().map(|(_, report)| report)
    }

    /// The resumable [`RoutingJob`] runs these same steps one phase at a time.
    fn checked_candidate(&self) -> Result<(Project, ProposalDrcReport), CommandError> {
        let source = self.baseline()?;
        let project = self.build_candidate(&source)?;
        let baseline = self.check_snapshot(&source)?;
        let candidate = self.check_snapshot(&project)?;
        Ok((project, ProposalDrcReport::compare(baseline, candidate)))
    }

    /// Run one complete design check of `snapshot` under the captured rules, listing the first page.
    fn check_snapshot(&self, snapshot: &Project) -> Result<CheckedSnapshot, CommandError> {
        let view = snapshot.board_view(self.authority.target()).ok_or_else(|| CommandError::NotFound("board unavailable".into()))?;
        Ok(view.check_design_with_connectivity(self.authority.rules().clone(), Page::default()))
    }

    /// DRC exempts same-island pairs. Test against the original pads before a new contact
    /// can make an unassigned pad inherit the very net being routed, even at zero spacing.
    fn refuse_unassigned_contacts(&self, source: &ClearanceQuery) -> Result<(), CommandError> {
        let check = |contour: Contour, layers: &[Uuid]| {
            for index in source.candidates_within(&contour, layers, 0.)? {
                let item = &source.objects()[index];
                if item.kind == super::clearance::ObjectKind::Pad && item.intended_nets.is_empty() && contour.touches(&item.contour) {
                    return Err(CommandError::InvalidParams(format!("Routing proposal contacts unassigned pad {}.", item.name)));
                }
            }
            Ok(())
        };
        for track in self.tracks() {
            check(Contour::segment(track.start, track.end, track.width_nm)?, &[track.layer])?;
        }
        for via in self.vias() {
            check(via_contour(via), &self.copper_layers)?;
        }
        Ok(())
    }
}

/// Build the circular pad contour for a through via.
fn via_contour(via: &Via) -> Contour {
    Contour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.0)
}

/// Return violations present in `candidate` beyond the multiplicity already in `baseline`.
fn diff_new_violations(baseline: &[DrcViolation], candidate: &[DrcViolation]) -> Vec<DrcViolation> {
    let mut remaining: BTreeMap<String, usize> = BTreeMap::new();
    for violation in baseline {
        let key = violation_key(violation);
        *remaining.entry(key).or_insert(0) += 1;
    }
    let mut added = Vec::new();
    for violation in candidate {
        let key = violation_key(violation);
        if let Some(count) = remaining.get_mut(&key)
            && *count > 0
        {
            *count -= 1;
            continue;
        }
        added.push(violation.clone());
    }
    added
}

/// Result of applying a [`RoutingProposal`] through the pre/post board census gate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProposalApplyReport {
    pub revision: u64,
    pub census: ApplyCensusGate,
}

/// Clearance messages include mutable display names and rounded distances. Compare the
/// canonical object pair and the exact measured and required distances instead.
fn violation_key(violation: &DrcViolation) -> String {
    if let Some(measurement) = violation.clearance {
        return format!("Clearance|{:?}|{}|{}", violation.items, measurement.gap_nm_bits, measurement.required_nm);
    }
    format!("{:?}|{},{}|{:?}|{:?}|{}", violation.kind, violation.at.x_nm, violation.at.y_nm, violation.items, violation.nets, violation.message)
}

impl Session {
    /// Atomically apply every track and via in `proposal` as a single undo step.
    ///
    /// Refuses read-only sessions, stale authority (any edit, undo/redo, reopen or pour change
    /// after capture), locked-copper tampering, net shorts and any pre/post census mismatch,
    /// without silently rebasing or publishing partial edits.
    pub fn apply_routing_proposal(&mut self, proposal: &RoutingProposal) -> Result<u64, CommandError> {
        self.apply_routing_proposal_with_census(proposal).map(|report| report.revision)
    }

    /// Atomically apply `proposal` and return the verified pre/post [`ApplyCensusGate`] proof.
    pub fn apply_routing_proposal_with_census(&mut self, proposal: &RoutingProposal) -> Result<ProposalApplyReport, CommandError> {
        self.apply_routing_proposal_inner(proposal, || {}, |prepared| prepared)
    }

    #[cfg(test)]
    fn apply_routing_proposal_checked(&mut self, proposal: &RoutingProposal, before_publish: impl FnOnce()) -> Result<u64, CommandError> {
        self.apply_routing_proposal_inner(
            proposal,
            || {},
            |prepared| {
                before_publish();
                prepared
            },
        )
        .map(|report| report.revision)
    }

    #[cfg(test)]
    fn apply_routing_proposal_with_prepared_transform(
        &mut self,
        proposal: &RoutingProposal,
        transform: impl FnOnce(&mut Project),
    ) -> Result<ProposalApplyReport, CommandError> {
        self.apply_routing_proposal_inner(
            proposal,
            || {},
            |mut prepared| {
                transform(Arc::make_mut(&mut prepared.snapshot));
                prepared
            },
        )
    }

    fn apply_routing_proposal_inner(
        &mut self,
        proposal: &RoutingProposal,
        after_census: impl FnOnce(),
        transform_prepared: impl FnOnce(super::relations::Prepared) -> super::relations::Prepared,
    ) -> Result<ProposalApplyReport, CommandError> {
        self.authorize_command(ADD_TRACKS)?;
        proposal.check_capacity(0)?;
        let source = self.routing_proposal_source(proposal)?;
        let target = proposal.authority.target();
        let current = self.revision();
        let before_view = self
            .project()
            .and_then(|project| project.board_view(target))
            .ok_or_else(|| CommandError::NotFound("captured board is no longer available".into()))?;
        // The census verifies authored copper, not the shared pour policy. Make the final
        // freshness decision after traversal, while a published edit can still roll back.
        let accept_census = |census| {
            after_census();
            if !proposal.authority.fill_is_current() {
                return Err(CommandError::StaleRevision { current });
            }
            Ok(census)
        };
        let before_census = before_view.capture_for_apply_gate(current)?;
        if proposal.is_empty() {
            let census = before_census.verify_add_only_apply(before_view, current, &[], &[])?;
            return Ok(ProposalApplyReport { revision: current, census: accept_census(census)? });
        }
        source.complete_view()?.profile_drawings().map_err(CommandError::InvalidParams)?;
        proposal.refuse_unassigned_contacts(&source)?;
        // Full DRC resolves classes on the final islands, including via dimensions, mechanical
        // openings and class clearances. Never publish a partial or unsupported comparison.
        let (mut candidate, report) = proposal.checked_candidate()?;
        if !report.introduces_no_new_findings() {
            return Err(CommandError::InvalidParams("Routing proposal introduces design violations or exceeds the DRC page limit.".into()));
        }
        if !report.checks_complete() {
            return Err(CommandError::Unavailable("Routing proposal requires a complete design check.".into()));
        }
        // Keep Remove pours shared across undo/redo. The live cache keys completed fills by
        // board source, so the new board cannot reuse a result from before the additions.
        candidate.board_fill = Arc::clone(&source.authority().snapshot().board_fill);
        // After arc-aware connectivity and DRC checks, use ordinary lock and relation validation.
        let prepared = self.prepare_with(candidate, &super::relations::RelationInput::default())?;
        prepared.disclosure.require_no_decisions()?;
        let prepared = transform_prepared(prepared);
        let proposed_tracks: Vec<&Track> = proposal.tracks().collect();
        let proposed_vias: Vec<&Via> = proposal.vias().collect();
        // Another session sharing the source can change pour policy during DRC or preparation,
        // and the census gate proves on the actual published snapshot that only the declared
        // tracks and vias were added while every existing record and resolved net stayed intact.
        let mut gate = None;
        self.publish_checked(prepared, |published| {
            if !proposal.authority.fill_is_current() {
                return Err(CommandError::StaleRevision { current });
            }
            let after_view = published
                .project()
                .and_then(|project| project.board_view(target))
                .ok_or_else(|| CommandError::NotFound("captured board is no longer available".into()))?;
            let census = before_census.verify_add_only_apply(after_view, published.revision(), &proposed_tracks, &proposed_vias)?;
            gate = Some(accept_census(census)?);
            Ok(())
        })?;
        let census = gate.ok_or_else(|| CommandError::Unavailable("Census gate did not complete.".into()))?;
        if self.observer.is_some() {
            let params = serde_json::json!({
                "target": target,
                "expected_revision": proposal.authority.revision(),
                "tracks": proposed_tracks,
                "vias": proposed_vias,
            });
            self.report_committed("pcb.apply_routing_proposal", &params);
        }
        Ok(ProposalApplyReport { revision: self.revision(), census })
    }
}
