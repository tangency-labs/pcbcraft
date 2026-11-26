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

use uuid::Uuid;

use super::{
    clearance::{
        Authority, ClearanceQuery,
        overlay::{ObstacleId, Overlay, OverlayDecision, OverlayResults},
    },
    drc::{Report as DrcReport, Violation as DrcViolation},
    geometry::Contour,
    track::{self, Track, Via},
};
use crate::{ADD_TRACKS, CommandError, Project, Session, schematic::Point};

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
#[derive(Clone, Debug)]
pub struct ProposalDrcReport {
    pub baseline: DrcReport,
    pub candidate: DrcReport,
    pub new_violations: Vec<DrcViolation>,
}

impl ProposalDrcReport {
    /// True when the proposal introduces zero DRC findings beyond the captured baseline.
    pub fn introduces_no_new_findings(&self) -> bool {
        self.new_violations.is_empty()
    }
}

/// Added-copper routing proposal bound to one immutable snapshot [`Authority`].
///
/// Proposals never remove or modify existing copper. Dropping a proposal discards it with zero
/// effect on the board or undo history.
#[derive(Clone, Debug)]
pub struct RoutingProposal {
    authority: Authority,
    copper_layers: Vec<Uuid>,
    tracks: Vec<ProposedTrack>,
    vias: Vec<ProposedVia>,
    used_ids: BTreeSet<Uuid>,
}

impl RoutingProposal {
    /// Start an empty routing proposal anchored to a captured [`ClearanceQuery`].
    pub fn new(query: &ClearanceQuery) -> Self {
        let mut used_ids = BTreeSet::new();
        if let Some(view) = query.authority().view() {
            used_ids.extend(view.tracks().iter().map(|track| track.id));
            used_ids.extend(view.vias().iter().map(|via| via.id));
        }
        Self { authority: query.authority().clone(), copper_layers: query.copper_layers().to_vec(), tracks: Vec::new(), vias: Vec::new(), used_ids }
    }

    /// Snapshot authority (board target, revision, session and effective rules) captured at build.
    pub fn authority(&self) -> &Authority {
        &self.authority
    }

    /// True only while the session still matches the exact snapshot and rules captured at build.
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
        query.objects().iter().position(|object| object.layers.contains(&layer) && object.contour.touches(&probe))
    }

    /// Add one validated track segment to this proposal without editing the session.
    pub fn add_track(&mut self, track: Track, intended_from: Option<usize>, net_hint: Option<String>) -> Result<(), CommandError> {
        track.validate().map_err(CommandError::InvalidParams)?;
        if !self.copper_layers.contains(&track.layer) {
            return Err(CommandError::InvalidParams("proposed track layer is not a copper layer in the captured board setup".into()));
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
        via.validate().map_err(CommandError::InvalidParams)?;
        if self.copper_layers.len() < 2 {
            return Err(CommandError::InvalidParams("proposed via requires at least two copper layers".into()));
        }
        if self.used_ids.contains(&via.id) {
            return Err(CommandError::InvalidParams("proposed via identity duplicates an existing or proposed object".into()));
        }
        self.used_ids.insert(via.id);
        self.vias.push(ProposedVia { via, intended_from, net_hint });
        Ok(())
    }

    /// Materialize this proposal onto a disposable [`Overlay`] sharing `query`'s spatial index.
    pub fn populate_overlay<'a>(&self, query: &'a ClearanceQuery) -> Result<Overlay<'a>, CommandError> {
        if !Arc::ptr_eq(self.authority.snapshot(), query.authority().snapshot()) || self.authority.target() != query.authority().target() {
            return Err(CommandError::StaleRevision { current: query.authority().revision() });
        }
        let mut overlay = query.overlay();
        for entry in &self.tracks {
            let contour = Contour::segment(entry.track.start, entry.track.end, entry.track.width_nm)?;
            overlay.add(entry.track.id, contour, vec![entry.track.layer], entry.intended_from)?;
        }
        for entry in &self.vias {
            let contour = via_contour(&entry.via);
            overlay.add(entry.via.id, contour, self.copper_layers.clone(), entry.intended_from)?;
        }
        Ok(overlay)
    }

    /// Project every proposed track and via into the shared [`Overlay`] and check clearance.
    pub fn check_overlay(&self, query: &ClearanceQuery) -> Result<ProposalOverlayReport, CommandError> {
        let overlay = self.populate_overlay(query)?;
        let mut results = Vec::with_capacity(self.len());
        let mut findings = Vec::new();
        for entry in &self.tracks {
            let contour = Contour::segment(entry.track.start, entry.track.end, entry.track.width_nm)?;
            let probe = overlay.probe(&contour, &[entry.track.layer], Some(ObstacleId::Added(entry.track.id)))?;
            for decision in &probe.decisions {
                if decision.clearance_violation || decision.conflicting_nets {
                    findings.push(ProposalOverlayFinding { item_id: entry.track.id, decision: decision.clone() });
                }
            }
            results.push((entry.track.id, probe));
        }
        for entry in &self.vias {
            let contour = via_contour(&entry.via);
            let probe = overlay.probe(&contour, &self.copper_layers, Some(ObstacleId::Added(entry.via.id)))?;
            for decision in &probe.decisions {
                if decision.clearance_violation || decision.conflicting_nets {
                    findings.push(ProposalOverlayFinding { item_id: entry.via.id, decision: decision.clone() });
                }
            }
            results.push((entry.via.id, probe));
        }
        Ok(ProposalOverlayReport { authority: self.authority.clone(), checked_items: results.len(), results, findings })
    }

    /// Build an in-memory candidate [`Project`] with all proposed tracks and vias validated.
    pub fn candidate_project(&self) -> Result<Project, CommandError> {
        let mut candidate = (**self.authority.snapshot()).clone();
        let mut added_ids = BTreeSet::new();
        {
            let board = Arc::make_mut(&mut candidate.board);
            for entry in &self.tracks {
                added_ids.insert(entry.track.id);
                board.tracks.push(entry.track.clone());
            }
            for entry in &self.vias {
                added_ids.insert(entry.via.id);
                board.vias.push(entry.via.clone());
            }
            track::validate(&candidate, &mut board.tracks, &mut board.vias).map_err(CommandError::InvalidParams)?;
        }
        if let Some((a, b)) = track::short_for_copper_edit(&candidate, &added_ids, &BTreeSet::new()).map_err(CommandError::Unavailable)? {
            return Err(CommandError::CopperCollision { blockers: BTreeSet::from([format!("would join nets {a} and {b}")]) });
        }
        Ok(candidate)
    }

    /// Run DRC on the captured baseline snapshot and on the in-memory candidate snapshot.
    pub fn check_drc(&self) -> Result<ProposalDrcReport, CommandError> {
        let rules = self.authority.rules().values;
        let baseline_view = self.authority.view().ok_or_else(|| CommandError::NotFound("captured board is no longer available".into()))?;
        let baseline = baseline_view.check_design(rules);
        let candidate_project = self.candidate_project()?;
        let candidate_view =
            candidate_project.board_view(self.authority.target()).ok_or_else(|| CommandError::NotFound("candidate board view unavailable".into()))?;
        let candidate = candidate_view.check_design(rules);
        let new_violations = diff_new_violations(&baseline.violations, &candidate.violations);
        Ok(ProposalDrcReport { baseline, candidate, new_violations })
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

/// Canonical string key comparing DRC findings by kind, location, items, nets and message.
fn violation_key(violation: &DrcViolation) -> String {
    format!("{:?}|{},{}|{:?}|{:?}|{}", violation.kind, violation.at.x_nm, violation.at.y_nm, violation.items, violation.nets, violation.message)
}

impl Session {
    /// Atomically apply every track and via in `proposal` as a single undo step.
    ///
    /// Refuses read-only sessions, stale authority (any edit, undo/redo, reopen or pour change
    /// after capture), locked-copper tampering and net shorts, without silently rebasing.
    pub fn apply_routing_proposal(&mut self, proposal: &RoutingProposal) -> Result<u64, CommandError> {
        self.authorize_command(ADD_TRACKS)?;
        if !proposal.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        if proposal.is_empty() {
            return Ok(self.revision());
        }
        let candidate = proposal.candidate_project()?;
        self.change(candidate)?;
        Ok(self.revision())
    }
}
