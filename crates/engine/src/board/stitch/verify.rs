//! Shared incremental DRC verification, fill coordination, regression isolation and
//! cancellable planning host used by both zone stitching (`pcb.stitch_zones`) and
//! route via fencing (`pcb.fence_route`).
use crate::{
    CommandError, Project,
    board::{
        drc::{CheckJob, Kind, Report, Rules},
        fill::{Fill, Problem, compute_incremental, diagnostics_for_fill_incremental, worker},
        track::Via,
        view::BoardTarget,
        work::yield_unit,
    },
    schematic::Point,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
};
use uuid::Uuid;

/// The largest grid or fence pitch accepted, in nanometers.
pub const MAX_STITCH_PITCH_NM: i64 = 100_000_000;
/// The most sites one stitching or fencing request may place.
pub const MAX_STITCH_SITES: usize = 4096;
/// Upper bound on flagged-via removal passes before failing closed.
const MAX_FILTER_PASSES: usize = 64;
/// Upper bound on bisection passes when isolating a non-via-attributed DRC regression.
const MAX_REGRESSION_ISOLATION_PASSES: usize = 64;

pub(crate) type Prepared = Result<(Option<Project>, Value), CommandError>;

/// Abort cooperative planning immediately once the host cancels this job.
pub(super) fn check_cancel(canceled: &AtomicBool) -> Result<(), CommandError> {
    if canceled.load(Ordering::Acquire) { Err(CommandError::Unavailable("Stitch planning canceled".into())) } else { Ok(()) }
}

/// Read an optional integer parameter.
pub(super) fn optional(params: &Value, name: &str) -> Result<Option<i64>, CommandError> {
    params.get(name).map(|value| value.as_i64().ok_or_else(|| CommandError::InvalidParams(format!("{name} must be an integer")))).transpose()
}

/// Findings that mean design checking could not verify the whole board.
pub(super) fn incomplete_verification_error(report: &Report) -> Option<CommandError> {
    let kind = report.counts.iter().find_map(|(&kind, &count)| (count > 0 && kind.is_incomplete()).then_some(kind))?;
    let reason = match kind {
        Kind::ZoneFillUnavailable => "zone fill is unavailable",
        Kind::NetClassConflict => "the board has conflicting net-class rules",
        Kind::UnsupportedNetClasses => "the board has unsupported net-class rules",
        Kind::UnsupportedGeometry => "the board has unsupported geometry",
        Kind::UnconnectedUnavailable => "unrouted connections could not be checked",
        Kind::NoOutline => "the board has no closed outline",
        Kind::SilkscreenUnavailable => "silkscreen clearance could not be checked",
        Kind::MaskSliverUnavailable => "solder mask slivers could not be checked",
        Kind::ParallelRunUnavailable => "parallel run limits could not be checked",
        Kind::DecouplingUnavailable => "decoupling ties could not be checked",
        Kind::MatchingGroupUnchecked => "matching group constraints could not be checked",
        _ => "design checking was incomplete",
    };
    Some(CommandError::Unavailable(format!("cannot verify stitching vias: {reason}")))
}

/// Baseline DRC summary used to detect any new board-level finding introduced by placed vias,
/// even when the finding does not name a placed via UUID in `violation.items`.
pub(super) struct BaselineSummary {
    counts: BTreeMap<Kind, usize>,
    unconnected_by_net: BTreeMap<Option<usize>, usize>,
    other_findings: BTreeMap<(Kind, Vec<String>), usize>,
}

impl BaselineSummary {
    pub(super) fn from_report(report: &Report) -> Self {
        let mut unconnected_by_net = BTreeMap::new();
        let mut other_findings = BTreeMap::new();
        for violation in &report.violations {
            if violation.kind == Kind::Unconnected {
                let net = violation.nets.first().map(|entry| entry.net);
                *unconnected_by_net.entry(net).or_insert(0) += 1;
            } else {
                *other_findings.entry((violation.kind, violation.items.clone())).or_insert(0) += 1;
            }
        }
        Self { counts: report.counts.clone(), unconnected_by_net, other_findings }
    }

    /// Return the first DRC kind that regressed relative to the pre-edit board, if any.
    pub(super) fn first_regression(&self, candidate: &Report) -> Option<Kind> {
        let mut candidate_unconnected: BTreeMap<Option<usize>, usize> = BTreeMap::new();
        let mut candidate_other: BTreeMap<(Kind, Vec<String>), usize> = BTreeMap::new();
        for violation in &candidate.violations {
            if violation.kind == Kind::Unconnected {
                let net = violation.nets.first().map(|entry| entry.net);
                *candidate_unconnected.entry(net).or_insert(0) += 1;
            } else {
                *candidate_other.entry((violation.kind, violation.items.clone())).or_insert(0) += 1;
            }
        }
        for (net, count) in candidate_unconnected {
            if count > self.unconnected_by_net.get(&net).copied().unwrap_or(0) {
                return Some(Kind::Unconnected);
            }
        }
        for ((kind, items), count) in candidate_other {
            if count > self.other_findings.get(&(kind, items)).copied().unwrap_or(0) {
                return Some(kind);
            }
        }
        for (&kind, &count) in &candidate.counts {
            if kind != Kind::Unconnected && count > self.counts.get(&kind).copied().unwrap_or(0) {
                return Some(kind);
            }
        }
        None
    }
}

type BrowserFillResult = Result<(Option<Arc<Fill>>, Vec<Problem>), String>;

/// One pending fill+diagnostics exchange for an isolated browser worker.
pub(super) struct PendingBrowserFill {
    snapshot: Arc<Project>,
    target: BoardTarget,
    rules: Rules,
    source: Option<String>,
    response: Option<BrowserFillResult>,
}

pub(super) type BrowserChannel = Arc<Mutex<Option<PendingBrowserFill>>>;

/// Obtain `(fill, diagnostics)` for `snapshot`. Boards without zones need no planar fill at
/// all; zoned boards use either the isolated browser worker (on `wasm32` / worker tests) or
/// incremental, cancellable native fill computation.
pub(super) async fn compute_fill_and_diagnostics(
    snapshot: &Arc<Project>,
    target: BoardTarget,
    rules: Rules,
    canceled: &AtomicBool,
    browser: Option<&BrowserChannel>,
) -> Result<(Option<Arc<Fill>>, Vec<Problem>), CommandError> {
    check_cancel(canceled)?;
    if snapshot.board.zones.is_empty() {
        return Ok((None, Vec::new()));
    }
    if let Some(channel) = browser {
        {
            let mut slot = channel.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            *slot = Some(PendingBrowserFill { snapshot: snapshot.clone(), target, rules, source: None, response: None });
        }
        loop {
            check_cancel(canceled)?;
            let ready = {
                let mut slot = channel.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if slot.as_ref().is_some_and(|pending| pending.response.is_some()) { slot.take().and_then(|pending| pending.response) } else { None }
            };
            if let Some(result) = ready {
                return result.map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")));
            }
            yield_unit().await;
        }
    }
    let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("board is unavailable".into()))?;
    match compute_incremental(view, canceled, false).await {
        Ok(fill) => {
            let problems = diagnostics_for_fill_incremental(view, &fill, canceled)
                .await
                .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
            Ok((Some(fill), problems))
        }
        Err(msg) => {
            check_cancel(canceled)?;
            Err(CommandError::Unavailable(format!("cannot verify stitching vias: zone fill failed: {msg}")))
        }
    }
}

/// Run an incremental, cancellable `CheckJob` on an immutable snapshot with precomputed fill.
pub(super) async fn run_check_incremental(
    snapshot: Arc<Project>,
    target: BoardTarget,
    effective: crate::board::rules::Effective,
    fill: Option<Arc<Fill>>,
    problems: Vec<Problem>,
    canceled: &AtomicBool,
) -> Result<Report, CommandError> {
    let mut job = CheckJob::for_snapshot_with_fill(snapshot, target, effective, fill, problems);
    while !job.step(1) {
        check_cancel(canceled)?;
        yield_unit().await;
    }
    check_cancel(canceled)?;
    job.take_report().ok_or_else(|| CommandError::Unavailable("Design check returned no report".into()))
}

/// Evaluate one trial set of vias on a private project clone without disturbing the live fill cache.
async fn evaluate_candidate(
    project: &Project,
    target: BoardTarget,
    effective: &crate::board::rules::Effective,
    vias_to_add: &[Via],
    canceled: &AtomicBool,
    browser: Option<&BrowserChannel>,
) -> Result<(Project, Report), CommandError> {
    yield_unit().await;
    check_cancel(canceled)?;
    let mut next = project.clone();
    // A trial fill must not replace the live board's source-keyed cache during preview.
    next.board_fill = Arc::default();
    let mut vias = project.board.vias.clone();
    vias.extend(vias_to_add.iter().cloned());
    vias.sort_by_key(|via| via.id);
    Arc::make_mut(&mut next.board).vias = vias;
    let next_arc = Arc::new(next);
    let (fill, problems) = compute_fill_and_diagnostics(&next_arc, target, effective.values, canceled, browser).await?;
    let report = run_check_incremental(next_arc.clone(), target, effective.clone(), fill, problems, canceled).await?;
    if let Some(error) = incomplete_verification_error(&report) {
        return Err(error);
    }
    let next = Arc::try_unwrap(next_arc).unwrap_or_else(|shared| (*shared).clone());
    Ok((next, report))
}

/// Collect every placed via UUID named in any violation of `report`.
fn flagged_vias(report: &Report, placed: &BTreeMap<Uuid, Via>) -> BTreeMap<Uuid, Kind> {
    let mut flagged = BTreeMap::new();
    for violation in &report.violations {
        for item in &violation.items {
            if let Some(id) = Uuid::parse_str(item).ok().filter(|id| placed.contains_key(id)) {
                flagged.entry(id).or_insert(violation.kind);
            }
        }
    }
    flagged
}

/// Verify `candidates` against `baseline` using incremental DRC (and zone fill on zoned
/// boards), skipping any via named in a finding and isolating any non-via-attributed
/// regression via bounded bisection. Returned `vias` and `skipped` preserve the caller's
/// deterministic candidate order.
#[allow(clippy::too_many_arguments)]
pub(super) async fn verify_vias(
    baseline: &Arc<Project>,
    target: BoardTarget,
    effective: &crate::board::rules::Effective,
    baseline_fill: Option<Arc<Fill>>,
    baseline_problems: Vec<Problem>,
    candidates: Vec<Via>,
    canceled: &AtomicBool,
    browser: Option<&BrowserChannel>,
) -> Result<(Project, Vec<Via>, Vec<(Point, Kind)>), CommandError> {
    // Verify the baseline board first so incomplete/truncated boards fail closed even when no
    // free candidate sites exist, and capture baseline findings to guard against non-via
    // regressions.
    let baseline_report = run_check_incremental(baseline.clone(), target, effective.clone(), baseline_fill, baseline_problems, canceled).await?;
    if let Some(error) = incomplete_verification_error(&baseline_report) {
        return Err(error);
    }
    if baseline_report.violations.len() < baseline_report.total {
        return Err(CommandError::Unavailable("the board has too many design findings to verify stitching vias".into()));
    }
    if candidates.is_empty() {
        return Ok(((**baseline).clone(), Vec::new(), Vec::new()));
    }
    let order: BTreeMap<Uuid, usize> = candidates.iter().enumerate().map(|(index, via)| (via.id, index)).collect();
    let mut placed: BTreeMap<Uuid, Via> = candidates.into_iter().map(|via| (via.id, via)).collect();
    let mut skipped: Vec<(usize, Point, Kind)> = Vec::new();
    let baseline_summary = BaselineSummary::from_report(&baseline_report);

    let mut filter_passes = 0usize;
    let next = loop {
        if placed.is_empty() {
            break (**baseline).clone();
        }
        filter_passes += 1;
        if filter_passes > MAX_FILTER_PASSES {
            return Err(CommandError::Unavailable("too many passes needed to verify stitching vias".into()));
        }
        let trial_vias: Vec<_> = placed.values().cloned().collect();
        let (candidate_project, report) = evaluate_candidate(baseline, target, effective, &trial_vias, canceled, browser).await?;
        let flagged = flagged_vias(&report, &placed);
        if !flagged.is_empty() {
            for (id, kind) in flagged {
                if let Some(via) = placed.remove(&id) {
                    skipped.push((order[&via.id], via.at, kind));
                }
            }
            continue;
        }
        if report.violations.len() < report.total {
            return Err(CommandError::Unavailable("the board has too many design findings to verify stitching vias".into()));
        }
        let Some(regression) = baseline_summary.first_regression(&report) else {
            break candidate_project;
        };
        // A non-via-attributed finding regressed (e.g. ZoneDisconnected or Unconnected).
        // Isolate offending vias by greedy bisection while keeping `accepted` regression-free.
        if placed.len() == 1 {
            if let Some((_, via)) = placed.pop_first() {
                skipped.push((order[&via.id], via.at, regression));
            }
            break (**baseline).clone();
        }
        let mut ordered: Vec<_> = placed.into_values().collect();
        ordered.sort_by_key(|via| order[&via.id]);
        let mid = ordered.len() / 2;
        let right = ordered.split_off(mid);
        let mut pending_chunks = vec![right, ordered];
        let mut accepted: BTreeMap<Uuid, Via> = BTreeMap::new();
        let mut accepted_project = (**baseline).clone();
        let mut isolation_passes = 0usize;
        while let Some(mut chunk) = pending_chunks.pop() {
            if chunk.is_empty() {
                continue;
            }
            isolation_passes += 1;
            if isolation_passes > MAX_REGRESSION_ISOLATION_PASSES {
                return Err(CommandError::Unavailable("too many passes needed to isolate stitching regressions".into()));
            }
            let mut combined = Vec::with_capacity(accepted.len() + chunk.len());
            combined.extend(accepted.values().cloned());
            combined.extend(chunk.iter().cloned());
            let (trial_project, trial_report) = evaluate_candidate(baseline, target, effective, &combined, canceled, browser).await?;
            let chunk_map: BTreeMap<Uuid, Via> = chunk.iter().cloned().map(|v| (v.id, v)).collect();
            let chunk_flagged = flagged_vias(&trial_report, &chunk_map);
            if !chunk_flagged.is_empty() {
                chunk.retain(|via| {
                    if let Some(&kind) = chunk_flagged.get(&via.id) {
                        skipped.push((order[&via.id], via.at, kind));
                        false
                    } else {
                        true
                    }
                });
                if !chunk.is_empty() {
                    pending_chunks.push(chunk);
                }
                continue;
            }
            if trial_report.violations.len() < trial_report.total {
                return Err(CommandError::Unavailable("the board has too many design findings to verify stitching vias".into()));
            }
            if let Some(kind) = baseline_summary.first_regression(&trial_report) {
                if chunk.len() == 1 {
                    skipped.push((order[&chunk[0].id], chunk[0].at, kind));
                } else {
                    let split = chunk.len() / 2;
                    let right_half = chunk.split_off(split);
                    pending_chunks.push(right_half);
                    pending_chunks.push(chunk);
                }
            } else {
                for via in chunk {
                    accepted.insert(via.id, via);
                }
                accepted_project = trial_project;
            }
        }
        placed = accepted;
        break accepted_project;
    };

    let mut surviving: Vec<_> = placed.into_values().collect();
    surviving.sort_by_key(|via| order[&via.id]);
    skipped.sort_by_key(|(index, _, _)| *index);
    let skipped = skipped.into_iter().map(|(_, at, kind)| (at, kind)).collect();
    Ok((next, surviving, skipped))
}

/// An unfinished stitching or fencing request owns only an immutable source; cancellation
/// stops kernel work and drops the private calculation without changing the open board.
pub(crate) struct Planner {
    work: Pin<Box<dyn Future<Output = Prepared> + Send>>,
    completed: usize,
    canceled: Arc<AtomicBool>,
    browser: Option<BrowserChannel>,
}

impl Planner {
    /// Construct a zone-stitching planner with explicit browser-worker isolation.
    pub(crate) fn with_browser_isolation(
        project: Arc<Project>,
        target: BoardTarget,
        params: Arc<Value>,
        canceled: Arc<AtomicBool>,
        use_browser_worker: bool,
    ) -> Self {
        let browser = use_browser_worker.then(|| Arc::new(Mutex::new(None)));
        let work_canceled = canceled.clone();
        let work_browser = browser.clone();
        Self {
            work: Box::pin(async move { super::region::prepare(project, target, &params, work_canceled, work_browser).await }),
            completed: 0,
            canceled,
            browser,
        }
    }

    /// Construct a via-fencing planner with explicit browser-worker isolation.
    pub(crate) fn fence_route_with_browser_isolation(
        project: Arc<Project>,
        target: BoardTarget,
        params: Arc<Value>,
        canceled: Arc<AtomicBool>,
        use_browser_worker: bool,
    ) -> Self {
        let browser = use_browser_worker.then(|| Arc::new(Mutex::new(None)));
        let work_canceled = canceled.clone();
        let work_browser = browser.clone();
        Self {
            work: Box::pin(async move { super::fence::prepare(project, target, &params, work_canceled, work_browser).await }),
            completed: 0,
            canceled,
            browser,
        }
    }

    /// True while the planner is paused awaiting an isolated browser worker's fill response.
    fn waiting_for_browser(&self) -> bool {
        self.browser
            .as_ref()
            .is_some_and(|channel| channel.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().is_some_and(|p| p.response.is_none()))
    }

    /// Consume at most `budget` bounded work units, retaining planner state between polls.
    pub(crate) fn step(&mut self, budget: usize) -> Option<Prepared> {
        if self.canceled.load(Ordering::Acquire) {
            return Some(Err(CommandError::Unavailable("Stitch planning canceled".into())));
        }
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            if self.canceled.load(Ordering::Acquire) {
                return Some(Err(CommandError::Unavailable("Stitch planning canceled".into())));
            }
            if self.waiting_for_browser() {
                return None;
            }
            match self.work.as_mut().poll(&mut cx) {
                Poll::Ready(value) => return Some(value),
                Poll::Pending => {
                    self.completed = self.completed.saturating_add(1);
                    if self.waiting_for_browser() {
                        return None;
                    }
                }
            }
        }
        None
    }

    /// Logical progress counter for host progress reporting.
    pub(crate) fn completed(&self) -> usize {
        self.completed
    }

    /// Encode the currently parked fill+diagnostics request for an isolated browser worker.
    pub(crate) fn next_browser_fill_request(&mut self) -> Option<String> {
        let channel = self.browser.as_ref()?;
        let mut slot = channel.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let pending = slot.as_mut()?;
        if pending.source.is_some() || pending.response.is_some() {
            return None;
        }
        match worker::encode_snapshot_request(&pending.snapshot, pending.target, Some(pending.rules)) {
            Ok((source, payload)) => {
                pending.source = Some(source);
                Some(payload)
            }
            Err(error) => {
                pending.response = Some(Err(error));
                None
            }
        }
    }

    /// Validate and store the isolated browser worker's fill+diagnostics response.
    pub(crate) fn accept_browser_fill(&mut self, response: &str) -> Result<(), String> {
        let channel = self.browser.as_ref().ok_or("No isolated stitch fill work was requested.")?;
        let mut slot = channel.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let pending = slot.as_mut().ok_or("No isolated stitch fill work was requested.")?;
        let expected = pending.source.as_deref().ok_or("Stitch fill request was not issued.")?;
        let decoded = worker::decode_snapshot_response(&pending.snapshot, pending.target, expected, response, Some(&self.canceled))?;
        pending.response = Some(Ok(decoded));
        Ok(())
    }
}
