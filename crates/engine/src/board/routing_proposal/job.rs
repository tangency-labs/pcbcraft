//! Resumable routing reviews and the runtime receipts that let a later ask collect them.
//!
//! A [`RoutingJob`] performs the same review as [`Session::routing_job_report`] in bounded
//! phases over the captured snapshot, so a host can run it on the shared snapshot queue or hand
//! out a [`RoutingReceipt`] when the request's wait is shorter than the job. Receipts are
//! runtime state only: they are never saved, never enter undo history and carry no format
//! number. Requesting, asking and reading are read-only; only [`RoutingJobReport::apply`]
//! edits the board.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use serde::Serialize;
use uuid::Uuid;

use super::{CheckedSnapshot, CommandError, Project, ProposalDrcReport, RoutingJobOutcome, RoutingJobReport, RoutingProposal, RoutingRun, Session};
use crate::board::work::{Progress, Source};

/// Most unfinished routing jobs one [`RoutingJobs`] keeps behind receipts. A submit that would
/// need another receipt is refused with [`CommandError::CapExceeded`]; a live job is never
/// evicted to make room. Collect or cancel one first.
pub const MAX_LIVE_ROUTING_RECEIPTS: usize = 4;

/// Closed receipts remembered so that the owning session asking again answers "already collected"
/// or "stale" instead of "unknown". The oldest closed receipt is forgotten first and then reads
/// as unknown.
pub const MAX_CLOSED_ROUTING_RECEIPTS: usize = 64;

/// Phases of a finished run: build the candidate, check the baseline, check the candidate,
/// assemble the report. Incomplete, canceled and failed runs only assemble.
const CHECKED_PHASES: usize = 4;

/// Where a resumable review stands. Each variant owns exactly the snapshot work still needed.
enum Phase {
    Build,
    Baseline { baseline: Box<Project>, candidate: Box<Project> },
    Candidate { candidate: Box<Project>, baseline: Box<CheckedSnapshot> },
    Assemble { drc: Option<Box<ProposalDrcReport>> },
    Done,
}

impl Phase {
    /// Run one snapshot phase. `Assemble` and `Done` need the owned inputs and stay unchanged.
    fn advance(self, proposal: &RoutingProposal) -> Result<Self, CommandError> {
        Ok(match self {
            Self::Build => {
                let baseline = proposal.baseline()?;
                let candidate = proposal.build_candidate(&baseline)?;
                Self::Baseline { baseline: Box::new(baseline), candidate: Box::new(candidate) }
            }
            Self::Baseline { baseline, candidate } => Self::Candidate { baseline: Box::new(proposal.check_snapshot(&baseline)?), candidate },
            Self::Candidate { candidate, baseline } => {
                let checked = proposal.check_snapshot(&candidate)?;
                Self::Assemble { drc: Some(Box::new(ProposalDrcReport::compare(*baseline, checked))) }
            }
            terminal @ (Self::Assemble { .. } | Self::Done) => terminal,
        })
    }
}

/// A resumable review of one routing proposal over its captured snapshot.
///
/// One budget unit is one phase: building the detached candidate, one full design check of the
/// baseline, one of the candidate, or assembling the report. A phase is indivisible; this limits
/// phase count, not elapsed time or geometry operations. Dropping the job discards its work
/// without publishing anything.
pub struct RoutingJob {
    source: Source,
    checks: bool,
    phase: Phase,
    inputs: Option<(RoutingProposal, RoutingRun)>,
    result: Option<Result<RoutingJobReport, CommandError>>,
}

impl std::fmt::Debug for RoutingJob {
    /// Debug output exposes progress without formatting captured project contents.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoutingJob").field("progress", &self.progress()).field("result", &self.result.is_some()).finish()
    }
}

impl Session {
    /// Capture a resumable review of `proposal` without building the candidate or running a
    /// design check, and without edits or an undo entry.
    ///
    /// Refuses stale authority and rules that differ from the live board, as the synchronous
    /// review does; a finished run also refuses copper touching an unassigned pad. The DRC
    /// comparison runs later in [`RoutingJob::step`] on the captured snapshot.
    pub fn routing_job(&self, proposal: RoutingProposal, run: RoutingRun) -> Result<RoutingJob, CommandError> {
        let query = self.routing_proposal_source(&proposal)?;
        let checks = matches!(run.outcome, RoutingJobOutcome::Finished);
        if checks && !proposal.is_empty() {
            proposal.refuse_unassigned_contacts(&query)?;
        }
        let snapshot = proposal.authority.snapshot().clone();
        let source = Source {
            fill_authority: snapshot.fill_authority(),
            fill_slot_stamp: None,
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: proposal.authority.revision(),
            target: proposal.authority.target(),
            effective: proposal.authority.rules().clone(),
            snapshot,
        };
        // Another session sharing the source can change pour policy during capture.
        if !source.is_current(self) || !proposal.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        let phase = if checks { Phase::Build } else { Phase::Assemble { drc: None } };
        Ok(RoutingJob { source, checks, phase, inputs: Some((proposal, run)), result: None })
    }
}

impl RoutingJob {
    /// Captured authority. Hosts check it is still current before handing out the report.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Completed phases out of the phases this run needs. Work units, not a time estimate.
    pub fn progress(&self) -> Progress {
        let total = if self.checks { CHECKED_PHASES } else { 1 };
        let (stage, completed) = match &self.phase {
            Phase::Build => ("Building routing candidate", 0),
            Phase::Baseline { .. } => ("Checking routing baseline", 1),
            Phase::Candidate { .. } => ("Checking routing candidate", 2),
            Phase::Assemble { .. } => ("Assembling routing report", total - 1),
            Phase::Done => ("Routing review finished", total),
        };
        Progress { stage, completed, total }
    }

    /// Advance at most `budget` phases and return whether the job has finished. A zero budget
    /// makes no progress. A refusal ends the job; [`Self::take_result`] returns it.
    pub fn step(&mut self, budget: usize) -> bool {
        for _ in 0..budget {
            if matches!(self.phase, Phase::Done) {
                break;
            }
            self.advance();
        }
        matches!(self.phase, Phase::Done)
    }

    fn advance(&mut self) {
        let next = match std::mem::replace(&mut self.phase, Phase::Done) {
            Phase::Done => return,
            Phase::Assemble { drc } => match self.inputs.take() {
                Some((proposal, run)) => {
                    self.result = Some(Ok(RoutingJobReport::assemble(proposal, run, drc.map(|drc| *drc))));
                    return;
                }
                None => Err(CommandError::Unavailable("Routing job inputs were already consumed.".into())),
            },
            phase => match &self.inputs {
                Some((proposal, _)) => phase.advance(proposal),
                None => Err(CommandError::Unavailable("Routing job inputs were already consumed.".into())),
            },
        };
        match next {
            Ok(phase) => self.phase = phase,
            Err(error) => self.result = Some(Err(error)),
        }
    }

    /// Consume only a terminal result, once. No partial review is ever exposed.
    pub fn take_result(&mut self) -> Result<Option<RoutingJobReport>, CommandError> {
        self.result.take().transpose()
    }
}

/// Opaque handle for one routing job a host keeps running between asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct RoutingReceipt(Uuid);

impl RoutingReceipt {
    /// Draw from the system generator, never an import's seeded identity stream: receipts are
    /// not identities, and must not be predictable by another client of the same host.
    fn fresh() -> Result<Self, CommandError> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|error| CommandError::Unavailable(format!("could not create a routing receipt: {error}")))?;
        Ok(Self(uuid::Builder::from_random_bytes(bytes).into_uuid()))
    }
}

impl std::fmt::Display for RoutingReceipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::str::FromStr for RoutingReceipt {
    type Err = CommandError;
    fn from_str(text: &str) -> Result<Self, CommandError> {
        Uuid::parse_str(text).map(Self).map_err(|_| CommandError::InvalidParams("A routing receipt must be a UUID.".into()))
    }
}

/// Answer to a submit or an ask.
#[derive(Debug)]
pub enum RoutingAsk {
    /// The job needs more work than this request's wait; ask again with the receipt.
    Pending { receipt: RoutingReceipt, progress: Progress },
    /// The finished review. It is handed out once, because it owns the only apply handle.
    Done(Box<RoutingJobReport>),
}

impl RoutingAsk {
    /// `pending` or `done`, as a client sees the job.
    pub fn state(&self) -> &'static str {
        match self {
            Self::Pending { .. } => "pending",
            Self::Done(_) => "done",
        }
    }
}

/// Why a receipt no longer has a live job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Closed {
    Collected,
    Stale,
}

/// Retained status for one closed receipt, scoped to the session that captured it.
struct ClosedReceipt {
    receipt: RoutingReceipt,
    session: Arc<()>,
    why: Closed,
}

impl ClosedReceipt {
    /// Whether `session` owns this closed receipt.
    fn belongs_to(&self, session: &Session) -> bool {
        Arc::ptr_eq(&self.session, &session.clearance_identity)
    }
}

/// Host-owned routing jobs behind receipts: runtime state outside [`Session`], so it is never
/// cloned into snapshots, saved or recorded in undo history.
///
/// Every submit and ask advances a job by at most its budget in phases (see [`RoutingJob`]).
/// Only the capturing session can advance a job or retire it as stale after a board, revision,
/// opening or pour policy change. Hosts can cancel abandoned jobs by receipt when a session closes.
///
/// A report can be collected at most once. Repeat asks from the owning session return “already
/// collected” or [`CommandError::StaleRevision`] for the last 64 collected or stale receipts
/// ([`MAX_CLOSED_ROUTING_RECEIPTS`]); another session receives [`CommandError::NotFound`]. The
/// oldest record is evicted first; subsequent asks for that receipt return
/// [`CommandError::NotFound`].
#[derive(Default)]
pub struct RoutingJobs {
    live: BTreeMap<RoutingReceipt, RoutingJob>,
    closed: VecDeque<ClosedReceipt>,
}

impl std::fmt::Debug for RoutingJobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoutingJobs").field("live", &self.live.len()).field("closed", &self.closed.len()).finish()
    }
}

impl RoutingJobs {
    /// Run `job` for up to `budget` phases. A job that finishes returns `done` with no receipt;
    /// otherwise it is kept behind a new receipt and `pending` is returned.
    ///
    /// This session's stale jobs are retired first. If [`MAX_LIVE_ROUTING_RECEIPTS`] jobs are still live across sessions, the
    /// submit is refused before any work and nothing is evicted.
    pub fn submit(&mut self, session: &Session, mut job: RoutingJob, budget: usize) -> Result<RoutingAsk, CommandError> {
        if !job.source.is_current(session) {
            return Err(CommandError::StaleRevision { current: session.revision() });
        }
        self.retire_stale(session);
        if self.live.len() >= MAX_LIVE_ROUTING_RECEIPTS {
            return Err(CommandError::CapExceeded(format!(
                "routing receipt capacity of {MAX_LIVE_ROUTING_RECEIPTS} live jobs is reached; collect or cancel one first"
            )));
        }
        let done = job.step(budget);
        if !job.source.is_current(session) {
            return Err(CommandError::StaleRevision { current: session.revision() });
        }
        if done {
            return finished(&mut job);
        }
        let receipt = self.fresh_receipt()?;
        let progress = job.progress();
        self.live.insert(receipt, job);
        Ok(RoutingAsk::Pending { receipt, progress })
    }

    /// Advance the receipt's job by up to `budget` phases. Returns `pending` with progress, or
    /// `done` once. A refusal from the review is also returned once and closes the receipt.
    ///
    /// If `session` does not own the receipt (whether live or in the retained closed history),
    /// returns [`CommandError::NotFound`] without advancing, removing or disclosing the job.
    pub fn ask(&mut self, session: &Session, receipt: RoutingReceipt, budget: usize) -> Result<RoutingAsk, CommandError> {
        let Some(job) = self.live.get_mut(&receipt) else {
            let closed = self.closed.iter().find_map(|entry| (entry.receipt == receipt && entry.belongs_to(session)).then_some(entry.why));
            return Err(match closed {
                Some(Closed::Collected) => CommandError::Unavailable(format!("routing receipt {receipt} was already collected")),
                Some(Closed::Stale) => CommandError::StaleRevision { current: session.revision() },
                None => CommandError::NotFound(format!("unknown routing receipt {receipt}")),
            });
        };
        if !job.source.belongs_to(session) {
            return Err(CommandError::NotFound(format!("unknown routing receipt {receipt}")));
        }
        // Pour authority may also change while a phase is running.
        let done = job.source.is_current(session) && job.step(budget);
        if !job.source.is_current(session) {
            if let Some(removed) = self.live.remove(&receipt) {
                self.close(receipt, removed.source.session, Closed::Stale);
            }
            return Err(CommandError::StaleRevision { current: session.revision() });
        }
        if !done {
            return Ok(RoutingAsk::Pending { receipt, progress: job.progress() });
        }
        let answer = finished(job);
        if let Some(removed) = self.live.remove(&receipt) {
            self.close(receipt, removed.source.session, Closed::Collected);
        }
        answer
    }

    /// Progress of a live job without advancing it.
    pub fn progress(&self, receipt: RoutingReceipt) -> Option<Progress> {
        self.live.get(&receipt).map(RoutingJob::progress)
    }

    /// Drop a live job unpublished. Returns false for an unknown or closed receipt.
    pub fn cancel(&mut self, receipt: RoutingReceipt) -> bool {
        self.live.remove(&receipt).is_some()
    }

    /// Number of unfinished jobs held behind receipts.
    pub fn live_receipts(&self) -> usize {
        self.live.len()
    }

    /// Remove this session's stale live jobs and record each receipt as stale for that session.
    fn retire_stale(&mut self, session: &Session) {
        let stale: Vec<_> = self
            .live
            .iter()
            .filter(|(_, job)| job.source.belongs_to(session) && !job.source.is_current(session))
            .map(|(&receipt, _)| receipt)
            .collect();
        for receipt in stale {
            if let Some(job) = self.live.remove(&receipt) {
                self.close(receipt, job.source.session, Closed::Stale);
            }
        }
    }

    /// Record a closed receipt with its owning session, evicting the oldest entry at capacity.
    fn close(&mut self, receipt: RoutingReceipt, session: Arc<()>, why: Closed) {
        if self.closed.len() >= MAX_CLOSED_ROUTING_RECEIPTS {
            self.closed.pop_front();
        }
        self.closed.push_back(ClosedReceipt { receipt, session, why });
    }

    /// Draw a random receipt distinct from every live and retained closed entry across sessions.
    fn fresh_receipt(&self) -> Result<RoutingReceipt, CommandError> {
        for _ in 0..4 {
            let receipt = RoutingReceipt::fresh()?;
            if !self.live.contains_key(&receipt) && !self.closed.iter().any(|entry| entry.receipt == receipt) {
                return Ok(receipt);
            }
        }
        Err(CommandError::Unavailable("could not create a unique routing receipt".into()))
    }
}

/// Hand out a finished job's report or refusal.
fn finished(job: &mut RoutingJob) -> Result<RoutingAsk, CommandError> {
    match job.take_result()? {
        Some(report) => Ok(RoutingAsk::Done(Box::new(report))),
        None => Err(CommandError::Unavailable("Routing job finished without a report.".into())),
    }
}
