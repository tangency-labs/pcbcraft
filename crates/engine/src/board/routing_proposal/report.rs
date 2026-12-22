//! Snapshot-bound review records. Serialized reports are evidence, never apply tokens.

use serde::Serialize;

use super::{ClearanceQuery, CommandError, Kind, ProposalDrcReport, RoutingProposal, Session};
use crate::board::view::BoardTarget;

/// Caller-declared reference configuration. Proposals support through vias only.
#[derive(Clone, Debug, Serialize)]
pub struct RoutingWorkload {
    pub package: String,
    pub pad_count: usize,
    pub ball_pitch_nm: u64,
    pub stackup: String,
    pub fabrication_profile: String,
    pub unmet_milestones: Vec<String>,
}

/// Inclusive upper bounds from a named review, specific to this workload.
#[derive(Clone, Debug, Serialize)]
pub struct ReferenceLimits {
    pub review: String,
    pub max_through_vias: usize,
    pub max_added_length_nm: u64,
    pub max_runtime_ms: u64,
    pub max_peak_memory_bytes: u64,
}

/// Why the runner stopped searching for a specific connection.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnresolvedReason {
    Blocked,
    BudgetExhausted,
}

/// Runner-supplied net and endpoint identifiers in the captured board.
#[derive(Clone, Debug, Serialize)]
pub struct UnresolvedConnection {
    pub net: String,
    pub from: String,
    pub to: String,
    pub reason: UnresolvedReason,
}

/// Finishing the search does not imply that all connections were routed.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingJobOutcome {
    Finished,
    /// Partial proposal for diagnosis only, even if its geometry passes DRC.
    Incomplete(Vec<UnresolvedConnection>),
    Canceled,
    Failed(String),
}

/// Observations supplied by the job runner. Missing measurements are not zeroes.
#[derive(Clone, Debug, Serialize)]
pub struct RoutingRun {
    pub outcome: RoutingJobOutcome,
    pub runtime_ms: u64,
    pub peak_memory_bytes: Option<u64>,
    pub workload: Option<RoutingWorkload>,
    pub reference: Option<ReferenceLimits>,
}

/// Immutable review of exactly one proposal. Only the live handle can request publication.
#[derive(Debug, Serialize)]
pub struct RoutingJobReport {
    #[serde(skip)]
    proposal: RoutingProposal,
    target: BoardTarget,
    revision: u64,
    run: RoutingRun,
    via_technology: &'static str,
    added_through_vias: usize,
    added_length_nm: u64,
    /// Baseline and candidate ratsnest edges; absent when checks are incomplete.
    unrouted_before_after: Option<[usize; 2]>,
    drc: Option<ProposalDrcReport>,
    unsupported_checks: &'static [&'static str],
    within_reference: Option<bool>,
}

impl ProposalDrcReport {
    /// Count maps include unavailable checks even beyond the listed page.
    pub fn checks_complete(&self) -> bool {
        [&self.baseline, &self.candidate].into_iter().all(|result| {
            !result.counts.keys().any(|kind| {
                matches!(
                    kind,
                    Kind::NoOutline
                        | Kind::AmbiguousOutline
                        | Kind::UnsupportedGeometry
                        | Kind::UnsupportedNetClasses
                        | Kind::NetClassConflict
                        | Kind::ZoneFillUnavailable
                        | Kind::ZoneNetUnavailable
                        | Kind::ViaNetUnresolved
                        | Kind::UnconnectedUnavailable
                        | Kind::SilkscreenUnavailable
                        | Kind::MaskSliverUnavailable
                        | Kind::ParallelRunUnavailable
                )
            })
        })
    }
}

impl Session {
    pub(super) fn routing_proposal_source(&self, proposal: &RoutingProposal) -> Result<ClearanceQuery, CommandError> {
        if !proposal.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        let source = self.clearance_query_with_rules(proposal.authority.target(), &serde_json::json!({}))?;
        let live = source.authority().rules();
        let captured = proposal.authority.rules();
        // An explicit request for the same value has different provenance but identical limits.
        if captured.values != live.values
            || captured.hole_spacing != live.hole_spacing
            || captured.solder_mask != live.solder_mask
            || captured.parallel_runs != live.parallel_runs
        {
            return Err(CommandError::InvalidParams("Proposal rules differ from the current board rules.".into()));
        }
        Ok(source)
    }

    /// Review without editing history. Incomplete, failed and canceled jobs retain diagnostics only;
    /// their partial copper is neither checked as a finished route nor eligible for apply.
    ///
    /// Runs the whole [`super::RoutingJob`] at once, so receipts and this call give equal reports.
    pub fn routing_job_report(&self, proposal: RoutingProposal, run: RoutingRun) -> Result<RoutingJobReport, CommandError> {
        let mut job = self.routing_job(proposal, run)?;
        job.step(usize::MAX);
        let report = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Routing review did not finish.".into()))?;
        if !report.proposal.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        Ok(report)
    }

    /// Assemble around a supplied comparison, for tests that construct edge-case DRC listings.
    #[cfg(test)]
    pub(super) fn assemble_routing_job_report(
        &self,
        proposal: RoutingProposal,
        run: RoutingRun,
        drc: Option<ProposalDrcReport>,
    ) -> Result<RoutingJobReport, CommandError> {
        if !proposal.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        Ok(RoutingJobReport::assemble(proposal, run, drc))
    }
}

impl RoutingJobReport {
    /// Measure a reviewed proposal without a session. Callers check authority before handing
    /// the report out; [`Self::apply`] checks it again before any edit.
    pub(super) fn assemble(proposal: RoutingProposal, run: RoutingRun, drc: Option<ProposalDrcReport>) -> Self {
        let unrouted_before_after = drc.as_ref().filter(|report| report.checks_complete()).and_then(|report| {
            let [before, after] = report.connectivity_before_after;
            let (before, after) = (before?, after?);
            (before.missing == 0 && after.missing == 0).then_some([before.airwires, after.airwires])
        });
        let added_through_vias = proposal.vias.len();
        let added_length_nm = proposal.tracks().map(|track| track.length_nm() as u64).sum();
        let within_reference = (|| {
            let limits = run.reference.as_ref()?;
            let workload = run.workload.as_ref()?;
            if workload.pad_count == 0
                || workload.ball_pitch_nm == 0
                || [&workload.package, &workload.stackup, &workload.fabrication_profile, &limits.review].iter().any(|s| s.trim().is_empty())
            {
                return None;
            }
            let [_, remaining] = unrouted_before_after?;
            let memory = run.peak_memory_bytes?;
            Some(
                remaining == 0
                    && drc.as_ref()?.candidate.total == 0
                    && workload.unmet_milestones.is_empty()
                    && added_through_vias <= limits.max_through_vias
                    && added_length_nm <= limits.max_added_length_nm
                    && run.runtime_ms <= limits.max_runtime_ms
                    && memory <= limits.max_peak_memory_bytes,
            )
        })();
        Self {
            target: proposal.authority.target(),
            revision: proposal.authority.revision(),
            proposal,
            run,
            via_technology: "through",
            added_through_vias,
            added_length_nm,
            unrouted_before_after,
            drc,
            unsupported_checks: &["controlled impedance", "timing and skew", "HDI via fabrication", "fabricator process qualification"],
            within_reference,
        }
    }
}

impl RoutingJobReport {
    /// Inspect the captured comparison, not a new check against a potentially different board.
    pub fn drc(&self) -> Option<&ProposalDrcReport> {
        self.drc.as_ref()
    }

    /// Recheck authority and all ordinary publication gates; never accept substitute copper.
    pub fn apply(&self, session: &mut Session) -> Result<u64, CommandError> {
        if !matches!(self.run.outcome, RoutingJobOutcome::Finished) {
            return Err(CommandError::Unavailable("Cannot apply an incomplete, canceled or failed routing job.".into()));
        }
        session.apply_routing_proposal(&self.proposal)
    }
}
