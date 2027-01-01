//! Bounded per-view scheduling: one running snapshot and one replaceable pending snapshot.
use pcbcraft_engine::board::drc::{CheckJob, CheckProgress, CheckSource, Report};

/// Native swap estimation must not take either of the existing snapshot worker permits.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkerPool {
    Shared,
    Swaps,
}

/// Engine work shared by checker and routing queues; hosts retain publication authority.
pub(crate) trait Work: Send + 'static {
    type Output: Send + 'static;
    type Source: Clone + Send + 'static;
    #[cfg(any(target_arch = "wasm32", test))]
    const BROWSER_BATCH: usize = 256;
    #[cfg(not(target_arch = "wasm32"))]
    fn worker_pool(&self) -> WorkerPool {
        WorkerPool::Shared
    }
    fn source(&self) -> &Self::Source;
    fn progress(&self) -> CheckProgress;
    fn step(&mut self, budget: usize) -> bool;
    /// Report after a batch by default. Indivisible batches may also report within the step.
    fn step_reporting(&mut self, budget: usize, report: &mut dyn FnMut(CheckProgress)) -> bool {
        let done = self.step(budget);
        report(self.progress());
        done
    }
    fn take_output(&mut self) -> Result<Option<Self::Output>, String>;
    /// Jobs with indivisible kernel work may sample the same host cancellation between calls.
    fn cancellation(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        None
    }
    /// Browser work that cannot safely run in the foreground supplies an isolated request.
    #[cfg(target_arch = "wasm32")]
    fn browser_request(&mut self) -> Option<Result<String, String>> {
        None
    }
    /// A job that [`Self::browser_prepares`] can need more isolated work between its steps. This is
    /// asked after each unfinished step, and the next step waits for the response.
    #[cfg(target_arch = "wasm32")]
    fn browser_continues(&mut self) -> Option<String> {
        None
    }
    /// Some isolated work prepares a job that must subsequently resume incremental phases.
    #[cfg(target_arch = "wasm32")]
    fn browser_prepares(&self) -> bool {
        false
    }
    /// Translate intermediate worker counts for jobs that expose that worker's progress.
    #[cfg(target_arch = "wasm32")]
    fn browser_progress(&self, _completed: usize) -> CheckProgress {
        self.progress()
    }
    /// Decode a completed isolated result into the same engine output as native work.
    #[cfg(target_arch = "wasm32")]
    fn browser_response(&mut self, _response: &str) -> Result<Option<Self::Output>, String> {
        Err("This job has no isolated browser result adapter".into())
    }
}
impl Work for pcbcraft_engine::board::fill::FillJob {
    type Output = std::sync::Arc<pcbcraft_engine::board::fill::Fill>;
    type Source = CheckSource;
    fn source(&self) -> &CheckSource {
        self.source()
    }
    fn progress(&self) -> CheckProgress {
        self.progress()
    }
    fn step(&mut self, budget: usize) -> bool {
        self.step(budget)
    }
    fn step_reporting(&mut self, budget: usize, report: &mut dyn FnMut(CheckProgress)) -> bool {
        self.step_reporting(budget, report)
    }
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        self.take_result()
    }
    fn cancellation(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        Some(self.cancellation())
    }
    #[cfg(target_arch = "wasm32")]
    fn browser_request(&mut self) -> Option<Result<String, String>> {
        if self.is_ready() { None } else { Some(self.worker_request()) }
    }
    #[cfg(target_arch = "wasm32")]
    fn browser_response(&mut self, response: &str) -> Result<Option<Self::Output>, String> {
        self.accept_worker_response(response)
    }
    #[cfg(target_arch = "wasm32")]
    fn browser_progress(&self, completed: usize) -> CheckProgress {
        let progress = self.progress();
        CheckProgress { completed: completed.min(progress.total), ..progress }
    }
}
#[cfg(not(target_arch = "wasm32"))]
impl Work for pcbcraft_engine::board::reference_check::Job {
    type Output = pcbcraft_engine::board::reference_check::Report;
    type Source = CheckSource;

    fn source(&self) -> &CheckSource {
        self.source()
    }
    fn progress(&self) -> CheckProgress {
        self.progress()
    }
    /// The engine advances one reference side per step.
    fn step(&mut self, _budget: usize) -> bool {
        self.step()
    }
    /// No output is produced by a canceled or obsolete capture.
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        Ok(self.take_report())
    }
    fn cancellation(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        Some(self.cancellation())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Work for pcbcraft_engine::board::model_states::Job {
    type Output = pcbcraft_engine::board::model_states::Report;
    type Source = CheckSource;

    fn source(&self) -> &CheckSource {
        self.source()
    }
    fn progress(&self) -> CheckProgress {
        self.progress()
    }
    /// The engine reads and checks one model per step.
    fn step(&mut self, _budget: usize) -> bool {
        self.step()
    }
    /// No output is produced by a canceled capture.
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        Ok(self.take_report())
    }
    fn cancellation(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        Some(self.cancellation())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Work for pcbcraft_engine::library::model_align::Job {
    type Output = Result<serde_json::Value, pcbcraft_engine::CommandError>;
    type Source = pcbcraft_engine::library::model_align::Source;

    fn source(&self) -> &Self::Source {
        self.source()
    }
    fn progress(&self) -> CheckProgress {
        self.progress()
    }
    /// Run STEP reading, hashing, parsing and draft calculation off the editor thread.
    fn step(&mut self, _budget: usize) -> bool {
        self.step()
    }
    /// Keep engine refusals in the completed output, distinct from worker failures.
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        Ok(self.take_result())
    }
    fn cancellation(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        Some(self.cancellation())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Work for pcbcraft_engine::board::impedance::RoutedImpedanceJob {
    type Output = pcbcraft_engine::board::impedance::RoutedImpedanceReport;
    type Source = CheckSource;

    fn source(&self) -> &CheckSource {
        self.source()
    }
    fn progress(&self) -> CheckProgress {
        self.progress()
    }
    /// Prepare geometry once, then solve one segment group per step.
    fn step(&mut self, _budget: usize) -> bool {
        self.step()
    }
    /// Propagate worker failures separately from cancellation.
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        self.take_report()
    }
    fn cancellation(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        Some(self.cancellation())
    }
}
impl Work for CheckJob {
    type Output = Report;
    type Source = CheckSource;
    #[cfg(target_arch = "wasm32")]
    fn browser_request(&mut self) -> Option<Result<String, String>> {
        self.browser_zone_request()
    }
    #[cfg(target_arch = "wasm32")]
    fn browser_prepares(&self) -> bool {
        true
    }
    #[cfg(target_arch = "wasm32")]
    fn browser_response(&mut self, response: &str) -> Result<Option<Report>, String> {
        self.accept_browser_zones(response)?;
        Ok(None)
    }
    fn source(&self) -> &CheckSource {
        self.source()
    }
    fn progress(&self) -> CheckProgress {
        self.progress()
    }
    fn step(&mut self, budget: usize) -> bool {
        self.step(budget)
    }
    fn take_output(&mut self) -> Result<Option<Report>, String> {
        Ok(self.take_report())
    }
}
impl Work for pcbcraft_engine::board::track::preparation::CopperEditJob {
    type Output = Result<pcbcraft_engine::board::track::preparation::PreparedCopperEdit, pcbcraft_engine::CommandError>;
    type Source = CheckSource;
    fn source(&self) -> &CheckSource {
        self.source()
    }
    fn progress(&self) -> CheckProgress {
        self.progress()
    }
    fn step(&mut self, budget: usize) -> bool {
        self.step(budget)
    }
    /// Keep engine refusals in the completed output, distinct from worker failures.
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        Ok(self.take_result().transpose())
    }
    /// A straightening fills zones in an isolated worker when its planning gets to them.
    #[cfg(target_arch = "wasm32")]
    fn browser_continues(&mut self) -> Option<String> {
        self.next_browser_fill_request()
    }
    /// A fan-out's zone fill runs in an isolated worker first; the planning then continues here.
    /// A board that can't be encoded for the worker is filled here, as before.
    #[cfg(target_arch = "wasm32")]
    fn browser_request(&mut self) -> Option<Result<String, String>> {
        self.browser_fill_request().filter(Result::is_ok)
    }
    #[cfg(target_arch = "wasm32")]
    fn browser_prepares(&self) -> bool {
        true
    }
    #[cfg(target_arch = "wasm32")]
    fn browser_response(&mut self, response: &str) -> Result<Option<Self::Output>, String> {
        self.accept_browser_fill(response)?;
        Ok(None)
    }
    /// Share the job's own flag, so a host cancel also stops a fan-out's zone fill mid-step.
    fn cancellation(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        Some(self.cancellation())
    }
}

impl Work for pcbcraft_engine::board::route::PlanningJob {
    type Output = pcbcraft_engine::board::route::Plan;
    type Source = CheckSource;
    fn source(&self) -> &CheckSource {
        self.source()
    }
    fn progress(&self) -> CheckProgress {
        self.progress()
    }
    fn step(&mut self, budget: usize) -> bool {
        self.step(budget)
    }
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        self.take_result().map_err(|e| e.to_string())
    }
}

impl Work for pcbcraft_engine::board::fabrication::FabricationExportJob {
    type Output = Result<serde_json::Value, pcbcraft_engine::CommandError>;
    type Source = CheckSource;
    fn source(&self) -> &CheckSource {
        self.source()
    }
    fn progress(&self) -> CheckProgress {
        self.progress()
    }
    fn step(&mut self, budget: usize) -> bool {
        self.step(budget)
    }
    /// Keep engine refusals in the completed output, distinct from worker failures.
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        Ok(self.take_result())
    }
}

impl Work for pcbcraft_engine::board::routing_proposal::RoutingJob {
    type Output = Result<pcbcraft_engine::board::routing_proposal::RoutingJobReport, pcbcraft_engine::CommandError>;
    type Source = CheckSource;
    fn source(&self) -> &CheckSource {
        self.source()
    }
    fn progress(&self) -> CheckProgress {
        self.progress()
    }
    /// Yield between indivisible review phases for progress and cancellation on both hosts.
    fn step(&mut self, budget: usize) -> bool {
        self.step(budget.min(1))
    }
    /// Keep review refusals in the completed output, distinct from worker failures.
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        Ok(self.take_result().transpose())
    }
}

impl Work for pcbcraft_engine::nets::PairEditJob {
    type Output = Result<pcbcraft_engine::nets::PreparedPairEdit, pcbcraft_engine::CommandError>;
    type Source = pcbcraft_engine::nets::PairEditSource;
    #[cfg(any(target_arch = "wasm32", test))]
    const BROWSER_BATCH: usize = 8;
    fn source(&self) -> &Self::Source {
        self.source()
    }
    fn progress(&self) -> CheckProgress {
        if let Some(completed) = self.document_work_done() {
            CheckProgress { stage: "Encoding native pair documents", completed, total: completed + 1 }
        } else {
            CheckProgress { stage: "Checking pair registry capacity", completed: 0, total: 1 }
        }
    }
    fn step(&mut self, budget: usize) -> bool {
        self.step(budget)
    }
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        Ok(self.take_result().transpose())
    }
}

impl Work for pcbcraft_engine::nets::PairProposalJob {
    type Output = Result<pcbcraft_engine::nets::PairProposal, pcbcraft_engine::CommandError>;
    type Source = pcbcraft_engine::nets::PairEditSource;
    #[cfg(any(target_arch = "wasm32", test))]
    const BROWSER_BATCH: usize = 32;
    fn source(&self) -> &Self::Source {
        self.source()
    }
    fn progress(&self) -> CheckProgress {
        let completed = self.work_done();
        CheckProgress { stage: "Building pair review list", completed, total: completed + usize::from(!self.is_done()) }
    }
    fn step(&mut self, budget: usize) -> bool {
        self.step(budget)
    }
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        Ok(self.take_result().transpose())
    }
}

impl Work for pcbcraft_engine::board::matching_groups::MatchingGroupEditJob {
    type Output = Result<pcbcraft_engine::board::matching_groups::PreparedMatchingGroupEdit, pcbcraft_engine::CommandError>;
    type Source = CheckSource;
    fn source(&self) -> &CheckSource {
        self.source()
    }
    fn progress(&self) -> CheckProgress {
        self.progress()
    }
    fn step(&mut self, budget: usize) -> bool {
        self.step(budget)
    }
    /// Keep engine refusals in the completed output, distinct from worker failures.
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        Ok(self.take_result().transpose())
    }
}

/// One immutable checker request tagged with its owner's publication generation.
pub(crate) struct Request<J: Work = CheckJob> {
    pub id: u64,
    pub job: J,
}
/// Scheduling can fail before engine validation; only capacity indicates contention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScheduleFailure {
    Capacity,
    #[cfg(not(target_arch = "wasm32"))]
    Spawn,
}

/// A terminal completion carries its source; canceled work contains no report.
pub(crate) struct Completion<T = Report, S = CheckSource> {
    pub id: u64,
    pub source: S,
    pub report: Result<Option<T>, String>,
    pub schedule_failure: Option<ScheduleFailure>,
    /// Time spent waiting from queue submission until the worker began running, in nanoseconds.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub queue_wait_ns: u64,
    /// Time spent executing the job's steps and extracting its output, in nanoseconds.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub run_ns: u64,
}
impl<T, S> Completion<T, S> {
    /// Only scheduling failures may be retried by the owner without changing the command.
    pub fn retryable(&self) -> bool {
        self.schedule_failure.is_some()
    }
}

/// Convert a monotonic duration to nanoseconds, saturating at `u64::MAX`.
#[cfg(not(target_arch = "wasm32"))]
fn duration_ns(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

/// A queued request waiting behind an active worker, tagged with when it entered the queue.
struct Pending<J: Work> {
    request: Request<J>,
    #[cfg(not(target_arch = "wasm32"))]
    queued_at: std::time::Instant,
}

/// Bounded scheduling retains one active and one replaceable pending request per owner.
pub(crate) struct Queue<J: Work = CheckJob> {
    active: Option<Running<J>>,
    pending: Option<Pending<J>>,
    #[cfg(all(test, feature = "performance-harness", not(target_arch = "wasm32")))]
    use_native: bool,
    pub replaced: u64,
    pub canceled: u64,
    pub completed: u64,
}
impl<J: Work> Default for Queue<J> {
    fn default() -> Self {
        Self {
            active: None,
            pending: None,
            #[cfg(all(test, feature = "performance-harness", not(target_arch = "wasm32")))]
            use_native: false,
            replaced: 0,
            canceled: 0,
            completed: 0,
        }
    }
}
impl<J: Work> std::fmt::Debug for Queue<J> {
    /// Debug output exposes occupancy without retaining or formatting project contents.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnapshotQueue").field("running", &self.active.is_some()).field("pending", &self.pending.is_some()).finish()
    }
}
impl<J: Work> Queue<J> {
    /// Run queued work on the desktop background worker thread during native tests.
    #[cfg(all(test, feature = "performance-harness", not(target_arch = "wasm32")))]
    pub fn enable_native_worker(&mut self) {
        self.use_native = true;
    }
    fn start_request(&self, pending: Pending<J>) -> Running<J> {
        #[cfg(all(test, feature = "performance-harness", not(target_arch = "wasm32")))]
        {
            if self.use_native {
                Running::Native(Box::new(native::Running::start_at(pending.request, pending.queued_at)))
            } else {
                Running::Incremental(Box::new(incremental::Running::start_at(pending.request, pending.queued_at)))
            }
        }
        #[cfg(all(not(target_arch = "wasm32"), not(all(test, feature = "performance-harness"))))]
        {
            Running::start_at(pending.request, pending.queued_at)
        }
        #[cfg(target_arch = "wasm32")]
        {
            Running::start(pending.request)
        }
    }
    /// Coalesce replacements without starting another worker until cancellation is acknowledged.
    pub fn submit(&mut self, request: Request<J>) {
        let pending = Pending {
            request,
            #[cfg(not(target_arch = "wasm32"))]
            queued_at: std::time::Instant::now(),
        };
        if let Some(active) = &mut self.active {
            active.cancel();
            self.replaced += u64::from(self.pending.is_some());
            self.pending = Some(pending);
        } else {
            self.active = Some(self.start_request(pending));
        }
    }
    /// Signal cancellation and discard queued work without waiting or joining.
    pub fn cancel(&mut self) {
        self.pending = None;
        if let Some(active) = &mut self.active {
            active.cancel();
            self.canceled += 1;
        }
    }
    /// Return at most one completion, then start the latest queued request.
    pub fn poll(&mut self) -> Option<Completion<J::Output, J::Source>> {
        let result = self.active.as_mut().and_then(Running::poll);
        if result.is_some() {
            self.active = None;
            self.completed += 1;
            if let Some(pending) = self.pending.take() {
                self.active = Some(self.start_request(pending));
            }
        }
        result
    }
    /// Copy stage progress without blocking on a native worker.
    pub fn progress(&self) -> Option<CheckProgress> {
        self.active.as_ref().and_then(Running::progress)
    }
    /// Do not display a canceled predecessor's progress while its replacement waits.
    pub fn progress_for(&self, id: u64) -> Option<CheckProgress> {
        if let Some(pending) = &self.pending {
            return (pending.request.id == id).then(|| pending.request.job.progress());
        }
        self.active.as_ref().filter(|running| running.id() == Some(id)).and_then(Running::progress)
    }
    /// Authority for the latest request, whether executing or queued.
    pub fn source(&self) -> Option<&J::Source> {
        self.pending.as_ref().map(|p| p.request.job.source()).or_else(|| self.active.as_ref().and_then(Running::source))
    }
    /// The retained queue has capacity two, including the executing request.
    pub fn busy(&self) -> bool {
        self.active.is_some() || self.pending.is_some()
    }
}
impl<J: Work<Source = CheckSource>> Queue<J> {
    /// Reject edits/reopen independently of which view currently has focus.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn authority_current(&self, session: &pcbcraft_engine::Session) -> bool {
        self.source().is_some_and(|s| s.is_current(session))
    }
    /// Only current captured work may continue against the displayed board.
    pub fn current(&self, session: &pcbcraft_engine::Session, target: Option<pcbcraft_engine::board::view::BoardTarget>) -> bool {
        self.source().is_some_and(|s| Some(s.target()) == target && s.is_current(session))
    }
}
#[cfg(any(target_arch = "wasm32", all(test, not(feature = "performance-harness"))))]
use incremental::Running;
#[cfg(all(not(target_arch = "wasm32"), not(test)))]
use native::Running;

#[cfg(all(test, feature = "performance-harness", not(target_arch = "wasm32")))]
enum Running<J: Work> {
    Incremental(Box<incremental::Running<J>>),
    Native(Box<native::Running<J>>),
}
#[cfg(all(test, feature = "performance-harness", not(target_arch = "wasm32")))]
impl<J: Work> Running<J> {
    /// Returns the selected backend's captured source, or `None` after the incremental request is consumed.
    fn source(&self) -> Option<&J::Source> {
        match self {
            Self::Incremental(running) => running.source(),
            Self::Native(running) => running.source(),
        }
    }
    fn id(&self) -> Option<u64> {
        match self {
            Self::Incremental(running) => running.id(),
            Self::Native(running) => running.id(),
        }
    }
    fn cancel(&mut self) {
        match self {
            Self::Incremental(running) => running.cancel(),
            Self::Native(running) => running.cancel(),
        }
    }
    fn progress(&self) -> Option<CheckProgress> {
        match self {
            Self::Incremental(running) => running.progress(),
            Self::Native(running) => running.progress(),
        }
    }
    /// Polls the selected backend, returning `None` while pending or the terminal completion when ready.
    fn poll(&mut self) -> Option<Completion<J::Output, J::Source>> {
        match self {
            Self::Incremental(running) => running.poll(),
            Self::Native(running) => running.poll(),
        }
    }
}
#[cfg(all(test, feature = "performance-harness", not(target_arch = "wasm32")))]
pub(crate) fn native_test_lock() -> std::sync::MutexGuard<'static, ()> {
    native::TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(any(target_arch = "wasm32", test))]
mod incremental {
    use super::*;
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen::prelude::wasm_bindgen(inline_js = "export function checker_now() { return performance.now(); }")]
    extern "C" {
        fn checker_now() -> f64;
    }
    pub(super) struct Running<J: Work> {
        request: Option<Request<J>>,
        canceled: bool,
        #[cfg(not(target_arch = "wasm32"))]
        queued_at: std::time::Instant,
        #[cfg(not(target_arch = "wasm32"))]
        queue_wait_ns: Option<u64>,
        #[cfg(not(target_arch = "wasm32"))]
        run_ns: u64,
        #[cfg(target_arch = "wasm32")]
        worker: Option<u32>,
        #[cfg(target_arch = "wasm32")]
        failure: Option<String>,
    }
    impl<J: Work> Running<J> {
        /// Retain incremental jobs directly; kernel jobs capture one same-build isolated request.
        #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
        pub fn start(request: Request<J>) -> Self {
            #[cfg(not(target_arch = "wasm32"))]
            {
                Self::start_at(request, std::time::Instant::now())
            }
            #[cfg(target_arch = "wasm32")]
            {
                let mut request = request;
                let (worker, failure) = match request.job.browser_request() {
                    Some(Ok(payload)) => match super::browser_worker::start(&payload) {
                        Ok(id) => (Some(id), None),
                        Err(error) => (None, Some(error)),
                    },
                    Some(Err(error)) => (None, Some(error)),
                    None => (None, None),
                };
                Self { request: Some(request), canceled: false, worker, failure }
            }
        }

        /// Retain incremental jobs with the instant the queue first accepted the request.
        #[cfg(not(target_arch = "wasm32"))]
        pub fn start_at(request: Request<J>, queued_at: std::time::Instant) -> Self {
            Self { request: Some(request), canceled: false, queued_at, queue_wait_ns: None, run_ns: 0 }
        }
        /// Captured source, absent after an incremental request has been consumed.
        pub fn source(&self) -> Option<&J::Source> {
            self.request.as_ref().map(|r| r.job.source())
        }
        /// Identify the request whose progress can still be copied.
        pub fn id(&self) -> Option<u64> {
            self.request.as_ref().map(|request| request.id)
        }
        /// Signal cooperative cancellation without waiting for the current batch.
        pub fn cancel(&mut self) {
            self.canceled = true;
            #[cfg(target_arch = "wasm32")]
            if let Some(worker) = self.worker.take() {
                super::browser_worker::cancel(worker);
            }
            if let Some(cancel) = self.request.as_ref().and_then(|r| r.job.cancellation()) {
                cancel.store(true, std::sync::atomic::Ordering::Release);
            }
        }
        /// Copy the latest progress when available; never block the caller.
        pub fn progress(&self) -> Option<CheckProgress> {
            let request = self.request.as_ref()?;
            #[cfg(target_arch = "wasm32")]
            if let Some(id) = self.worker {
                return Some(request.job.browser_progress(super::browser_worker::progress(id)));
            }
            Some(request.job.progress())
        }
        /// Advance one engine batch, publishing only a complete report or cancellation.
        fn poll_batch(&mut self) -> Option<Completion<J::Output, J::Source>> {
            #[cfg(target_arch = "wasm32")]
            if !self.canceled && (self.worker.is_some() || self.failure.is_some()) {
                let response = if let Some(error) = self.failure.take() {
                    Err(error)
                } else {
                    let id = self.worker?;
                    let response = super::browser_worker::poll(id)?;
                    self.worker = None;
                    response
                };
                let mut request = self.request.take()?;
                let schedule_failure = response.as_ref().err().is_some_and(|e| e.contains("worker capacity")).then_some(ScheduleFailure::Capacity);
                let result = response.and_then(|response| request.job.browser_response(&response));
                if request.job.browser_prepares() && result.is_ok() {
                    self.request = Some(request);
                } else {
                    return Some(Completion {
                        id: request.id,
                        source: request.job.source().clone(),
                        report: result,
                        schedule_failure,
                        queue_wait_ns: 0,
                        run_ns: 0,
                    });
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            let batch_start = std::time::Instant::now();
            #[cfg(not(target_arch = "wasm32"))]
            let queued_at = self.queued_at;
            #[cfg(not(target_arch = "wasm32"))]
            let _ = self.queue_wait_ns.get_or_insert_with(|| duration_ns(batch_start.saturating_duration_since(queued_at)));

            let request = self.request.as_mut()?;
            if !self.canceled && !request.job.step_reporting(J::BROWSER_BATCH, &mut |_| {}) {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.run_ns = self.run_ns.saturating_add(duration_ns(batch_start.elapsed()));
                }
                #[cfg(target_arch = "wasm32")]
                if let Some(payload) = request.job.browser_continues() {
                    match super::browser_worker::start(&payload) {
                        Ok(id) => self.worker = Some(id),
                        Err(error) => self.failure = Some(error),
                    }
                }
                return None;
            }
            let mut request = self.request.take()?;
            let report = if self.canceled { Ok(None) } else { request.job.take_output() };
            #[cfg(not(target_arch = "wasm32"))]
            let (queue_wait_ns, run_ns) = {
                self.run_ns = self.run_ns.saturating_add(duration_ns(batch_start.elapsed()));
                (self.queue_wait_ns.unwrap_or(0), self.run_ns)
            };
            #[cfg(target_arch = "wasm32")]
            let (queue_wait_ns, run_ns) = (0, 0);
            Some(Completion { id: request.id, source: request.job.source().clone(), report, schedule_failure: None, queue_wait_ns, run_ns })
        }

        /// Yield after two browser milliseconds; tests use one deterministic batch per poll.
        pub fn poll(&mut self) -> Option<Completion<J::Output, J::Source>> {
            #[cfg(target_arch = "wasm32")]
            {
                let began = checker_now();
                loop {
                    if let Some(completion) = self.poll_batch() {
                        return Some(completion);
                    }
                    if checker_now() - began >= 2.0 {
                        return None;
                    }
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            self.poll_batch()
        }
    }
    #[cfg(target_arch = "wasm32")]
    impl<J: Work> Drop for Running<J> {
        /// Closing a view retires only its worker, with no join or foreground kernel work.
        fn drop(&mut self) {
            if let Some(worker) = self.worker.take() {
                super::browser_worker::cancel(worker);
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod browser_worker;
#[cfg(all(not(target_arch = "wasm32"), not(test)))]
pub(crate) use native::WorkerSlot;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    };
    #[cfg(test)]
    pub(super) static TEST_LOCK: Mutex<()> = Mutex::new(());
    /// Bound shared workers across every view and live MCP endpoint in this process.
    pub(super) static ACTIVE_WORKERS: AtomicUsize = AtomicUsize::new(0);
    static ACTIVE_SWAPS: AtomicUsize = AtomicUsize::new(0);
    pub(crate) struct WorkerSlot(&'static AtomicUsize);
    impl WorkerSlot {
        /// Refuse excess shared worker demand immediately rather than allocating another thread.
        #[cfg(not(test))]
        pub(crate) fn acquire() -> Option<Self> {
            Self::acquire_pool(WorkerPool::Shared)
        }

        /// Keep both existing permits available to checks and edits, even while a canceled
        /// swap is finishing an indivisible step. Neither pool borrows from the other.
        fn acquire_pool(pool: WorkerPool) -> Option<Self> {
            let (counter, limit) = match pool {
                WorkerPool::Shared => (&ACTIVE_WORKERS, 2),
                WorkerPool::Swaps => (&ACTIVE_SWAPS, 1),
            };
            let mut active = counter.load(Ordering::Acquire);
            while active < limit {
                match counter.compare_exchange_weak(active, active + 1, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) => return Some(Self(counter)),
                    Err(current) => active = current,
                }
            }
            None
        }
    }
    impl Drop for WorkerSlot {
        /// Release capacity on success, cancellation, spawn failure or worker unwind.
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::AcqRel);
        }
    }
    type WorkerOutcome<O> = (Result<Option<O>, String>, u64, u64);

    pub(super) struct Running<J: Work> {
        id: u64,
        source: J::Source,
        cancel: Arc<AtomicBool>,
        progress: Arc<Mutex<CheckProgress>>,
        result: Receiver<WorkerOutcome<J::Output>>,
        schedule_failure: Option<ScheduleFailure>,
    }
    impl<J: Work> Running<J> {
        /// Own a snapshot on one worker; its one-result channel never blocks publication.
        #[cfg_attr(not(test), allow(dead_code))]
        pub fn start(request: Request<J>) -> Self {
            Self::start_at(request, std::time::Instant::now())
        }

        /// Own a snapshot on one worker, preserving the instant it entered the queue.
        pub fn start_at(mut request: Request<J>, queued_at: std::time::Instant) -> Self {
            let cancel = request.job.cancellation().unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
            let progress = Arc::new(Mutex::new(request.job.progress()));
            let (tx, result) = mpsc::sync_channel(1);
            let (stop, update) = (cancel.clone(), progress.clone());
            let source = request.job.source().clone();
            let id = request.id;
            let Some(slot) = WorkerSlot::acquire_pool(request.job.worker_pool()) else {
                let wait_ns = duration_ns(queued_at.elapsed());
                let _ = tx.try_send((Err("Snapshot worker capacity reached; retry after a running job completes".into()), wait_ns, 0));
                return Self { id, source, cancel, progress, result, schedule_failure: Some(ScheduleFailure::Capacity) };
            };
            let failed = tx.clone();
            let spawned = std::thread::Builder::new().name("pcbcraft-snapshot".into()).spawn(move || {
                let started_at = std::time::Instant::now();
                let queue_wait_ns = duration_ns(started_at.saturating_duration_since(queued_at));
                let report = {
                    let _slot = slot;
                    loop {
                        if stop.load(Ordering::Relaxed) {
                            break Ok(None);
                        }
                        let done = request.job.step_reporting(256, &mut |progress| {
                            if let Ok(mut p) = update.lock() {
                                *p = progress;
                            }
                        });
                        if done {
                            break request.job.take_output();
                        }
                    }
                };
                let run_ns = duration_ns(started_at.elapsed());
                let _ = tx.try_send((report, queue_wait_ns, run_ns));
            });
            let schedule_failure = spawned.is_err().then_some(ScheduleFailure::Spawn);
            if let Err(error) = spawned {
                let wait_ns = duration_ns(queued_at.elapsed());
                let _ = failed.try_send((Err(format!("Could not start snapshot job: {error}")), wait_ns, 0));
            }
            Self { id, source, cancel, progress, result, schedule_failure }
        }
        /// Captured source, absent after an incremental request has been consumed.
        pub fn source(&self) -> Option<&J::Source> {
            Some(&self.source)
        }
        /// Identify the request whose progress this worker owns.
        pub fn id(&self) -> Option<u64> {
            Some(self.id)
        }
        /// Signal cooperative cancellation without waiting for the current batch.
        pub fn cancel(&mut self) {
            self.cancel.store(true, Ordering::Release);
        }
        /// Copy the latest progress when available; never block the caller.
        pub fn progress(&self) -> Option<CheckProgress> {
            self.progress.try_lock().ok().map(|p| *p)
        }
        /// A stopped/panicked worker is a terminal failure, never an empty passing report.
        pub fn poll(&mut self) -> Option<Completion<J::Output, J::Source>> {
            let (report, queue_wait_ns, run_ns) = match self.result.try_recv() {
                Ok(outcome) => outcome,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => (Err("Snapshot worker stopped before completing".into()), 0, 0),
            };
            Some(Completion { id: self.id, source: self.source.clone(), report, schedule_failure: self.schedule_failure, queue_wait_ns, run_ns })
        }
    }

    impl<J: Work> Drop for Running<J> {
        /// Revoking a view never joins its worker during teardown.
        fn drop(&mut self) {
            self.cancel();
        }
    }
    #[cfg(test)]
    mod failure_tests {
        use super::*;
        use pcbcraft_engine::board::track::preparation::CopperEditJob;

        /// Cancel after the worker has entered its first batch, then wait for completion.
        /// The gate holds the real job in its current phase until the cancellation is sent.
        fn cancel_copper_worker(job: CopperEditJob) -> Completion<<CopperEditJob as Work>::Output> {
            struct Gated {
                job: CopperEditJob,
                first_batch: Option<(mpsc::SyncSender<()>, Receiver<()>)>,
            }
            impl Work for Gated {
                type Output = <CopperEditJob as Work>::Output;
                type Source = CheckSource;
                fn source(&self) -> &CheckSource {
                    Work::source(&self.job)
                }
                fn cancellation(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
                    Work::cancellation(&self.job)
                }
                fn progress(&self) -> CheckProgress {
                    Work::progress(&self.job)
                }
                /// The first batch parks until released and does no work, returning to the
                /// worker's cancellation check. Later batches run the real edit preparation.
                fn step(&mut self, budget: usize) -> bool {
                    if let Some((entered, release)) = self.first_batch.take() {
                        entered.send(()).unwrap();
                        release.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                        return false;
                    }
                    Work::step(&mut self.job, budget)
                }
                fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
                    Work::take_output(&mut self.job)
                }
            }
            let (entered_tx, entered) = mpsc::sync_channel(1);
            let (release, release_rx) = mpsc::sync_channel(1);
            let mut cancelled = Running::start(Request { id: 1, job: Gated { job, first_batch: Some((entered_tx, release_rx)) } });
            entered.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            assert!(cancelled.poll().is_none());
            cancelled.cancel();
            release.send(()).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if let Some(done) = cancelled.poll() {
                    break done;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
        }

        /// A disconnected completion channel cannot be mistaken for a clean report.
        #[test]
        fn disconnected_worker_reports_failure() {
            let mut session = pcbcraft_engine::Session::default();
            session.apply("project.new", &serde_json::json!({"create_board":true})).unwrap();
            let job = session.design_check_job(&serde_json::json!({})).unwrap();
            let (tx, result) = mpsc::sync_channel(1);
            drop(tx);
            let mut running = Running::<CheckJob> {
                id: 1,
                source: job.source().clone(),
                cancel: Arc::new(AtomicBool::new(false)),
                progress: Arc::new(Mutex::new(job.progress())),
                result,
                schedule_failure: None,
            };
            assert!(running.poll().unwrap().report.unwrap_err().contains("stopped"));
        }
        /// A real native copper worker returns a typed edit without changing the session;
        /// cancellation and an abandoned receiver release the shared worker permit.
        #[test]
        fn native_copper_worker_prepares_without_publication() {
            let _lock = TEST_LOCK.lock().unwrap();
            let mut session = pcbcraft_engine::Session::default();
            session.apply("project.new", &serde_json::json!({"create_board":true})).unwrap();
            session
                .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &serde_json::json!({"copper_layers":2,"expected_revision":session.revision()}))
                .unwrap();
            let project = session.project().unwrap();
            let view = project.board_view(project.board_target().unwrap()).unwrap();
            let layer = view.layers().into_iter().find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper).unwrap().id;
            let params = serde_json::json!({"layer":layer,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":1_000_000,"y_nm":0}],"expected_revision":session.revision()});
            let revision = session.revision();
            let job = session.prepare_copper_edit(pcbcraft_engine::ADD_TRACKS, &params).unwrap();
            let mut running = Running::start(Request { id: 1, job });
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let completion = loop {
                if let Some(done) = running.poll() {
                    break done;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            };
            assert_eq!(session.revision(), revision);
            session.commit_copper_edit(completion.report.unwrap().unwrap().unwrap()).unwrap();
            assert_eq!(session.revision(), revision + 1);
            assert_eq!(ACTIVE_WORKERS.load(Ordering::Acquire), 0);
        }
        /// The native result channel preserves an engine refusal without publishing an edit.
        #[test]
        fn native_copper_worker_preserves_engine_failure() {
            let _lock = TEST_LOCK.lock().unwrap();
            let mut session = pcbcraft_engine::Session::default();
            session.apply("project.new", &serde_json::json!({"create_board":true})).unwrap();
            session
                .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &serde_json::json!({"copper_layers":2,"expected_revision":session.revision()}))
                .unwrap();
            let before = session.inspect();
            let params = serde_json::json!({"tracks":[{"track":uuid::Uuid::from_u128(1),"start":{"x_nm":0,"y_nm":0},"end":{"x_nm":1_000_000,"y_nm":0}}],"expected_revision":session.revision()});
            let job = session.prepare_copper_edit(pcbcraft_engine::RESHAPE_TRACKS, &params).unwrap();
            let mut running = Running::start(Request { id: 1, job });
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let completion = loop {
                if let Some(done) = running.poll() {
                    break done;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            };
            assert!(!completion.retryable());
            assert!(matches!(completion.report, Ok(Some(Err(pcbcraft_engine::CommandError::NotFound(message)))) if message == "unknown track"));
            assert_eq!(session.inspect(), before);
            assert_eq!(ACTIVE_WORKERS.load(Ordering::Acquire), 0);
        }
        /// A real native worker prepares `pcb.merge_tracks` off the editor thread, honors
        /// cancellation cleanly, and returns the full diff report for single-step publication.
        #[test]
        fn native_merge_worker_prepares_without_publication_and_cancels_cleanly() {
            let _lock = TEST_LOCK.lock().unwrap();
            let mut session = pcbcraft_engine::Session::default();
            session.apply("project.new", &serde_json::json!({"create_board":true})).unwrap();
            session
                .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &serde_json::json!({"copper_layers":2,"expected_revision":session.revision()}))
                .unwrap();
            let target = session.project().unwrap().board_target().unwrap();
            let layer = session
                .project()
                .unwrap()
                .board_view(target)
                .unwrap()
                .layers()
                .into_iter()
                .find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
                .unwrap()
                .id;
            let points: Vec<_> = (0..=200).map(|i| serde_json::json!({"x_nm":i * 1_000_000,"y_nm":0})).collect();
            session
                .apply(
                    pcbcraft_engine::ADD_TRACKS,
                    &serde_json::json!({"board":target.board,"layer":layer,"width_nm":250_000,"points":points,"expected_revision":session.revision()}),
                )
                .unwrap();
            let tracks: Vec<_> = session.project().unwrap().board_view(target).unwrap().tracks().iter().map(|t| t.id).collect();
            assert_eq!(tracks.len(), 200);
            let before = session.snapshot().unwrap();
            let revision = session.revision();
            let params = serde_json::json!({"board":target.board,"tracks":tracks,"dry_run":false,"expected_revision":revision});

            let job = session.prepare_copper_edit(pcbcraft_engine::MERGE_TRACKS, &params).unwrap();
            let completion = cancel_copper_worker(job);
            assert!(!completion.retryable());
            assert!(matches!(completion.report, Ok(None)));
            assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            assert_eq!(session.revision(), revision);
            assert_eq!(ACTIVE_WORKERS.load(Ordering::Acquire), 0);

            // A fresh native worker prepares the merge off-thread and commits in one undo step.
            let job = session.prepare_copper_edit(pcbcraft_engine::MERGE_TRACKS, &params).unwrap();
            let mut running = Running::start(Request { id: 2, job });
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let completion = loop {
                if let Some(done) = running.poll() {
                    break done;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            };
            assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            assert_eq!(session.revision(), revision);
            let prepared = completion.report.unwrap().unwrap().unwrap();
            let (new_rev, report) = session.commit_copper_edit_with_report(prepared).unwrap();
            assert_eq!(new_rev, revision + 1);
            let report = report.unwrap();
            assert_eq!(report["revision"], serde_json::json!(revision + 1));
            assert_eq!(report["merge_tracks"]["removed"].as_array().unwrap().len(), 199);
            assert_eq!(session.project().unwrap().board_view(target).unwrap().tracks().len(), 1);
            assert_eq!(ACTIVE_WORKERS.load(Ordering::Acquire), 0);
        }
        /// Two 0402 parts with pad 1 on 3V3 and pad 2 on GND, GND and 3V3 planes on the inner
        /// layers of a four-layer 20 mm board, and unconnected copper across every via spot below
        /// the first part's pad 2. Returns that part's footprint ID.
        fn blocked_fanout_board(s: &mut pcbcraft_engine::Session) -> String {
            use pcbcraft_engine::board::setup::LayerPurpose;
            use serde_json::{Value, json};
            fn run(s: &mut pcbcraft_engine::Session, command: &str, mut params: Value) {
                params["expected_revision"] = json!(s.revision());
                s.apply(command, &params).unwrap();
            }
            s.apply("project.new", &json!({"create_board":true})).unwrap();
            let package = s.project().unwrap().footprint_catalog().into_iter().find(|p| p.id == "resistor-0402").unwrap();
            for index in 0..2 {
                run(s, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":index * 20_000_000,"y_nm":0}));
            }
            let components: Vec<String> = s.project().unwrap().components().map(|c| c.id()).collect();
            for (index, component) in components.iter().enumerate() {
                run(
                    s,
                    pcbcraft_engine::ASSIGN_FOOTPRINT,
                    json!({"component":component,"library":package.library,"definition":package.id,
                        "definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
                );
                run(s, pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":index as i64 * 4_000_000,"y_nm":0}));
            }
            for symbol in 0..2 {
                for (terminal, name) in [(0, "3V3"), (1, "GND")] {
                    let project = s.project().unwrap();
                    let at = project.terminal_position(project.symbols()[symbol].terminals()[terminal]).unwrap();
                    run(s, pcbcraft_engine::net_labels::ADD, json!({"name":name,"style":"global","x_nm":at.x_nm,"y_nm":at.y_nm}));
                }
            }
            run(s, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":4,"resolve_existing_footprints":true}));
            run(s, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
            let target = s.project().unwrap().board_target().unwrap();
            let layers = s.project().unwrap().board_view(target).unwrap().layers();
            let named = |name: &str| layers.iter().find(|layer| layer.name == name).unwrap().id;
            let (top, inner1, inner2) = (named("Top"), named("Inner 1"), named("Inner 2"));
            let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
            let corners =
                |half: i64| json!([{"x_nm":-half,"y_nm":-half},{"x_nm":half,"y_nm":-half},{"x_nm":half,"y_nm":half},{"x_nm":-half,"y_nm":half}]);
            run(s, pcbcraft_engine::ADD_DRAWING, json!({"layer":outline,"points":corners(10_000_000),"closed":true}));
            for (layer, name) in [(inner1, "GND"), (inner2, "3V3")] {
                let registry = s.project().unwrap().inspect_net_registry().unwrap();
                let row = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap().clone();
                run(s, "pcb.add_zone", json!({"layer":layer,"target":{"kind":"derived","anchor":row["anchor"]},"points":corners(9_000_000)}));
            }
            let view = s.project().unwrap().board_view(target).unwrap();
            let footprint = view.footprints().find(|f| f.position.x_nm == 0).unwrap();
            let pad = footprint.pads.iter().find(|p| p.number == "2").unwrap().center;
            let id = footprint.id.to_string();
            let mut points = Vec::new();
            for row in 0..64i64 {
                let y_nm = pad.y_nm + 600_000 + row * 100_000;
                let (left, right) = (json!({"x_nm":pad.x_nm - 500_000,"y_nm":y_nm}), json!({"x_nm":pad.x_nm + 500_000,"y_nm":y_nm}));
                points.extend(if row % 2 == 0 { [left, right] } else { [right, left] });
            }
            run(s, pcbcraft_engine::ADD_TRACKS, json!({"layer":top,"width_nm":150_000,"points":points}));
            id
        }

        /// A native fan-out worker cancelled during candidate search acknowledges promptly
        /// and releases its permit, and a second copper request then runs to completion. The
        /// pad is blocked over the full 5 mm reach, the worst case for one pad.
        #[test]
        fn native_fanout_worker_cancels_during_planning_and_frees_the_worker() {
            use std::time::{Duration, Instant};
            struct Gated {
                job: CopperEditJob,
                planning: Option<(mpsc::SyncSender<usize>, Receiver<()>)>,
            }
            impl Work for Gated {
                type Output = <CopperEditJob as Work>::Output;
                type Source = <CopperEditJob as Work>::Source;
                fn source(&self) -> &Self::Source {
                    Work::source(&self.job)
                }
                fn progress(&self) -> CheckProgress {
                    Work::progress(&self.job)
                }
                /// Until the gate has fired, advance one unit at a time and park once at least
                /// one candidate spot has been planned and the job is still unfinished; later
                /// batches run normally.
                fn step(&mut self, budget: usize) -> bool {
                    let Some((entered, release)) = self.planning.take() else { return Work::step(&mut self.job, budget) };
                    loop {
                        if Work::step(&mut self.job, 1) {
                            panic!("fan-out finished before the gate could park it during candidate search");
                        }
                        let progress = self.job.progress();
                        if progress.stage == "Planning fan-out" && progress.completed > 0 {
                            entered.send(progress.completed).unwrap();
                            release.recv_timeout(Duration::from_secs(5)).unwrap();
                            return false;
                        }
                    }
                }
                fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
                    Work::take_output(&mut self.job)
                }
                /// Forward the job's own flag, as the production worker uses it.
                fn cancellation(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
                    Work::cancellation(&self.job)
                }
            }
            let _lock = TEST_LOCK.lock().unwrap();
            let mut session = pcbcraft_engine::Session::default();
            let footprint = blocked_fanout_board(&mut session);
            let target = session.project().unwrap().board_target().unwrap();
            let before = session.snapshot().unwrap();
            let revision = session.revision();
            let params = serde_json::json!({"board":target.board,"pads":[{"footprint":footprint,"pad":"2"}],"direction":"down",
                "max_reach_nm":5_000_000,"expected_revision":revision});
            let job = session.prepare_copper_edit(pcbcraft_engine::FANOUT_PADS, &params).unwrap();
            let (entered_tx, entered) = mpsc::sync_channel(1);
            let (release, release_rx) = mpsc::sync_channel(1);
            let mut running = Running::start(Request { id: 1, job: Gated { job, planning: Some((entered_tx, release_rx)) } });
            let planned = entered.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!((1..101).contains(&planned), "{planned}");
            assert!(running.poll().is_none());
            let cancelled = Instant::now();
            running.cancel();
            release.send(()).unwrap();
            let completion = loop {
                if let Some(done) = running.poll() {
                    break done;
                }
                assert!(cancelled.elapsed() < Duration::from_secs(1));
                std::thread::yield_now();
            };
            let acknowledged = cancelled.elapsed();
            assert!(matches!(completion.report, Ok(None)));
            drop(running);
            assert_eq!(ACTIVE_WORKERS.load(Ordering::Acquire), 0);
            assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            assert_eq!(session.revision(), revision);

            // A second copper request on the same session starts and finishes on a fresh worker.
            let layer = session.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|l| l.name == "Bottom").unwrap().id;
            let track = serde_json::json!({"layer":layer,"width_nm":250_000,"points":[{"x_nm":-8_000_000,"y_nm":8_000_000},{"x_nm":-7_000_000,"y_nm":8_000_000}],"expected_revision":revision});
            let started = Instant::now();
            let job = session.prepare_copper_edit(pcbcraft_engine::ADD_TRACKS, &track).unwrap();
            let mut running = Running::start(Request { id: 2, job });
            let completion = loop {
                if let Some(done) = running.poll() {
                    break done;
                }
                assert!(started.elapsed() < Duration::from_secs(5));
                std::thread::yield_now();
            };
            let second = started.elapsed();
            session.commit_copper_edit(completion.report.unwrap().unwrap().unwrap()).unwrap();
            assert!(session.revision() > revision);
            eprintln!("FANOUT_CANCEL after {planned} candidates: acknowledged {acknowledged:?}; second request completed {second:?}");
        }
        /// A swap owns only its dedicated permit, leaving two shared permits. Neither pool
        /// can exceed its own limit or prevent the other from reacquiring released capacity.
        #[test]
        fn native_worker_capacity_is_bounded() {
            let _lock = TEST_LOCK.lock().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while ACTIVE_WORKERS.load(Ordering::Acquire) > 0 {
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
            let swap = WorkerSlot::acquire_pool(WorkerPool::Swaps).unwrap();
            assert!(WorkerSlot::acquire_pool(WorkerPool::Swaps).is_none());
            let first = WorkerSlot::acquire_pool(WorkerPool::Shared).unwrap();
            let second = WorkerSlot::acquire_pool(WorkerPool::Shared).unwrap();
            assert!(WorkerSlot::acquire_pool(WorkerPool::Shared).is_none());
            drop(swap);
            assert!(WorkerSlot::acquire_pool(WorkerPool::Swaps).is_some());
            let mut session = pcbcraft_engine::Session::default();
            session.apply("project.new", &serde_json::json!({"create_board":true})).unwrap();
            let mut running = Running::start(Request { id: 1, job: session.design_check_job(&serde_json::json!({})).unwrap() });
            let completion = running.poll().unwrap();
            assert!(completion.retryable());
            assert_eq!(completion.schedule_failure, Some(ScheduleFailure::Capacity));
            let failure = crate::live_control::snapshot_worker_failure(completion.schedule_failure, completion.report.unwrap_err());
            assert_eq!(failure.code(), "busy");
            assert_eq!(failure.message(), "Snapshot worker capacity reached; retry after a running job completes");
            let spawn = crate::live_control::snapshot_worker_failure(Some(ScheduleFailure::Spawn), "Could not start snapshot job: test".into());
            assert_eq!(spawn.code(), "unavailable");
            assert_eq!(spawn.message(), "Could not start snapshot job: test");
            drop(first);
            drop(second);
            assert_eq!(ACTIVE_WORKERS.load(Ordering::Acquire), 0);
        }

        /// Canceling a fixed-pitch edit while its attached-track pass is still in progress
        /// releases the native snapshot worker slot and publishes no edit.
        #[test]
        fn native_pitch_cancel_during_carried_tracks_frees_worker_slot() {
            let _lock = TEST_LOCK.lock().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while ACTIVE_WORKERS.load(Ordering::Acquire) > 0 {
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
            let mut session = pcbcraft_engine::Session::default();
            session.apply("project.new", &serde_json::json!({"create_board":true})).unwrap();
            session
                .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &serde_json::json!({"copper_layers":2,"expected_revision":session.revision()}))
                .unwrap();
            for x in [0, 10_000_000, 20_000_000, 30_000_000] {
                let revision = session.revision();
                session.apply(pcbcraft_engine::PLACE_RESISTOR, &serde_json::json!({"x_nm":x,"y_nm":0,"expected_revision":revision})).unwrap();
                let symbol = session.project().unwrap().symbols().last().unwrap().id();
                let revision = session.revision();
                session
                    .apply(
                        pcbcraft_engine::PLACE_FOOTPRINT,
                        &serde_json::json!({"symbol":symbol,"definition":"header-1x02-254","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":0,"expected_revision":revision}),
                    )
                    .unwrap();
            }
            let target = session.project().unwrap().board_target().unwrap();
            let layer = session
                .project()
                .unwrap()
                .board_view(target)
                .unwrap()
                .layers()
                .into_iter()
                .find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
                .unwrap()
                .id;
            for row in 0..6 {
                let y = 20_000_000 + row * 1_000_000;
                let points: Vec<serde_json::Value> = (0..256).map(|i| serde_json::json!({"x_nm":i * 1_000_000,"y_nm":y})).collect();
                session
                    .apply(
                        pcbcraft_engine::ADD_TRACKS,
                        &serde_json::json!({"board":target.board,"layer":layer,"width_nm":250_000,"points":points,"expected_revision":session.revision()}),
                    )
                    .unwrap();
            }
            let before = session.snapshot().unwrap();
            let revision = session.revision();
            let footprints: Vec<String> = before.board_view(target).unwrap().footprint_ids().collect();
            let params = serde_json::json!({
                "board": target.board,
                "footprints": footprints,
                "mode": "distribute_x",
                "pitch_nm": 5_080_000,
                "expected_revision": revision,
            });
            let mut job = session.prepare_copper_edit(pcbcraft_engine::ALIGN_FOOTPRINTS, &params).unwrap();
            // Advance one bounded step into the attached-track pass (still indexing moved
            // footprints), so the job is inside the resumable pass when handed to the native
            // worker and canceled.
            assert!(!job.step(1));
            assert_eq!(job.progress().stage, "Carrying attached tracks");
            assert!(job.progress().completed > 0);
            assert!(job.progress().completed < job.progress().total);

            let completion = cancel_copper_worker(job);
            assert!(matches!(completion.report, Ok(None)));
            assert_eq!(ACTIVE_WORKERS.load(Ordering::Acquire), 0);
            let reacquired = WorkerSlot::acquire_pool(WorkerPool::Shared);
            assert!(reacquired.is_some());
            drop(reacquired);
            assert_eq!(session.revision(), revision);
            assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &before));
        }

        /// A real native worker prepares `pcb.stitch_zones` off the editor thread, honors
        /// shared cancellation cleanly, and leaves the open session untouched.
        #[test]
        fn native_stitch_worker_prepares_without_publication_and_cancels_cleanly() {
            let _lock = TEST_LOCK.lock().unwrap();
            let mut session = pcbcraft_engine::Session::default();
            session.apply("project.new", &serde_json::json!({"create_board":true})).unwrap();
            session
                .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &serde_json::json!({"copper_layers":2,"expected_revision":session.revision()}))
                .unwrap();
            for index in 0..2 {
                session
                    .apply(
                        "schematic.place_symbol",
                        &serde_json::json!({"definition":"resistor","x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()}),
                    )
                    .unwrap();
                let symbol = session.project().unwrap().symbols().last().unwrap().id();
                session
                    .apply(
                        pcbcraft_engine::PLACE_FOOTPRINT,
                        &serde_json::json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()}),
                    )
                    .unwrap();
            }
            let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|s| s.id()).collect();
            session
                .apply(
                    "schematic.connect_pins",
                    &serde_json::json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":session.revision()}),
                )
                .unwrap();
            session.apply(pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, &serde_json::json!({"expected_revision":session.revision()})).unwrap();
            let target = session.project().unwrap().board_target().unwrap();
            let layers = session.project().unwrap().board_view(target).unwrap().layers();
            let outline = layers.iter().find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline).unwrap().id;
            let copper: Vec<_> = session.project().unwrap().board_view(target).unwrap().setup().unwrap().copper_stack().map(|l| l.layer).collect();
            let rect = |x0: i64, y0: i64, x1: i64, y1: i64| {
                serde_json::json!([
                    {"x_nm":x0 * 1_000_000,"y_nm":y0 * 1_000_000},
                    {"x_nm":x1 * 1_000_000,"y_nm":y0 * 1_000_000},
                    {"x_nm":x1 * 1_000_000,"y_nm":y1 * 1_000_000},
                    {"x_nm":x0 * 1_000_000,"y_nm":y1 * 1_000_000}
                ])
            };
            session
                .apply(
                    pcbcraft_engine::ADD_DRAWING,
                    &serde_json::json!({"layer":outline,"points":rect(-5, -5, 25, 35),"closed":true,"expected_revision":session.revision()}),
                )
                .unwrap();
            let fp = session.project().unwrap().board_view(target).unwrap().footprints().next().unwrap().id.clone();
            let net_target = session.project().unwrap().board_view(target).unwrap().net_class_target_for_copper(&format!("{fp}:1")).unwrap().unwrap();
            session
                .apply(
                    pcbcraft_engine::board::zones::ADD_ZONE,
                    &serde_json::json!({"layer":copper[0],"target":net_target,"points":rect(-4, -4, 14, 34),"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    pcbcraft_engine::board::zones::ADD_ZONE,
                    &serde_json::json!({"layer":copper[1],"target":net_target,"points":rect(8, -4, 24, 34),"expected_revision":session.revision()}),
                )
                .unwrap();
            let zones: Vec<_> = session.project().unwrap().board_view(target).unwrap().zones().iter().map(|z| z.id).collect();
            let before = session.snapshot().unwrap();
            let revision = session.revision();
            let params = serde_json::json!({
                "board": target.board,
                "zones": zones,
                "pitch_nm": 2_000_000,
                "group": "00000000-0000-0000-0000-0000005717c4",
                "expected_revision": revision,
            });
            let job = session.prepare_copper_edit(pcbcraft_engine::STITCH_ZONES, &params).unwrap();
            let completion = cancel_copper_worker(job);
            assert!(!completion.retryable());
            assert!(matches!(completion.report, Ok(None)));
            assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            assert_eq!(session.revision(), revision);
            assert_eq!(ACTIVE_WORKERS.load(Ordering::Acquire), 0);

            // A fresh native worker prepares stitching off-thread and commits in one undo step.
            let job = session.prepare_copper_edit(pcbcraft_engine::STITCH_ZONES, &params).unwrap();
            let mut running = Running::start(Request { id: 2, job });
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let completion = loop {
                if let Some(done) = running.poll() {
                    break done;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            };
            let prepared = completion.report.unwrap().unwrap().unwrap();
            assert!(prepared.is_effectful());
            assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            let (next_revision, report) = session.commit_copper_edit_with_report(prepared).unwrap();
            assert_eq!(next_revision, revision + 1);
            assert!(report.unwrap()["stitching"]["placed"].as_u64().unwrap() > 0);
            assert_eq!(ACTIVE_WORKERS.load(Ordering::Acquire), 0);
        }

        /// A real native worker prepares `pcb.fence_route` off the editor thread, honors
        /// shared cancellation cleanly, and commits the fence vias in one undo step.
        #[test]
        fn native_fence_worker_prepares_without_publication_and_cancels_cleanly() {
            let _lock = TEST_LOCK.lock().unwrap();
            let mut session = pcbcraft_engine::Session::default();
            session.apply("project.new", &serde_json::json!({"create_board":true})).unwrap();
            session
                .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &serde_json::json!({"copper_layers":2,"expected_revision":session.revision()}))
                .unwrap();
            for i in 0..4i64 {
                let x = (-6 + i * 4) * 1_000_000;
                session
                    .apply(
                        "schematic.place_symbol",
                        &serde_json::json!({"definition":"resistor","x_nm":x,"y_nm":20_000_000,"expected_revision":session.revision()}),
                    )
                    .unwrap();
                let symbol = session.project().unwrap().symbols().last().unwrap().id();
                session
                    .apply(
                        pcbcraft_engine::PLACE_FOOTPRINT,
                        &serde_json::json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":20_000_000,"expected_revision":session.revision()}),
                    )
                    .unwrap();
            }
            let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|s| s.id()).collect();
            for pair in symbols.as_chunks::<2>().0 {
                session
                    .apply(
                        "schematic.connect_pins",
                        &serde_json::json!({"from":{"symbol":pair[0],"terminal":"1"},"to":{"symbol":pair[1],"terminal":"1"},"expected_revision":session.revision()}),
                    )
                    .unwrap();
            }
            session.apply(pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, &serde_json::json!({"expected_revision":session.revision()})).unwrap();
            let target = session.project().unwrap().board_target().unwrap();
            let layers = session.project().unwrap().board_view(target).unwrap().layers();
            let outline = layers.iter().find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline).unwrap().id;
            let copper: Vec<_> = session.project().unwrap().board_view(target).unwrap().setup().unwrap().copper_stack().map(|l| l.layer).collect();
            session
                .apply(
                    pcbcraft_engine::ADD_DRAWING,
                    &serde_json::json!({"layer":outline,"closed":true,"points":[
                        {"x_nm":-10_000_000,"y_nm":-10_000_000},{"x_nm":30_000_000,"y_nm":-10_000_000},
                        {"x_nm":30_000_000,"y_nm":30_000_000},{"x_nm":-10_000_000,"y_nm":30_000_000}
                    ],"expected_revision":session.revision()}),
                )
                .unwrap();
            let fps: Vec<_> = session.project().unwrap().board_view(target).unwrap().footprints().map(|f| f.id.clone()).collect();
            let gnd_target =
                session.project().unwrap().board_view(target).unwrap().net_class_target_for_copper(&format!("{}:1", fps[0])).unwrap().unwrap();
            let sig_target =
                session.project().unwrap().board_view(target).unwrap().net_class_target_for_copper(&format!("{}:1", fps[2])).unwrap().unwrap();
            session
                .apply(
                    pcbcraft_engine::ADD_VIA,
                    &serde_json::json!({"at":{"x_nm":-5_000_000,"y_nm":0},"target":sig_target,"via_diameter_nm":400_000,"via_drill_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    pcbcraft_engine::ADD_TRACKS,
                    &serde_json::json!({"layer":copper[0],"width_nm":150_000,"points":[{"x_nm":-5_000_000,"y_nm":0},{"x_nm":0,"y_nm":0}],"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    pcbcraft_engine::ADD_TRACKS,
                    &serde_json::json!({"layer":copper[0],"width_nm":150_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":3_000_000,"y_nm":0}],"expected_revision":session.revision()}),
                )
                .unwrap();
            // Give both fence rows a path to the shielding pads through the top pour.
            session
                .apply(
                    pcbcraft_engine::board::zones::ADD_ZONE,
                    &serde_json::json!({"layer":copper[0],"target":gnd_target,"points":[
                        {"x_nm":-8_000_000,"y_nm":-6_000_000},{"x_nm":12_000_000,"y_nm":-6_000_000},
                        {"x_nm":12_000_000,"y_nm":23_000_000},{"x_nm":-8_000_000,"y_nm":23_000_000}
                    ],"expected_revision":session.revision()}),
                )
                .unwrap();
            let leg = session
                .project()
                .unwrap()
                .board_view(target)
                .unwrap()
                .tracks()
                .iter()
                .find(|t| t.start.x_nm == 0 && t.end.x_nm == 3_000_000)
                .unwrap()
                .id;
            let before = session.snapshot().unwrap();
            let revision = session.revision();
            let params = serde_json::json!({
                "board": target.board,
                "target": gnd_target,
                "tracks": [leg],
                "offset_nm": 500_000,
                "pitch_nm": 1_000_000,
                "via_diameter_nm": 400_000,
                "via_drill_nm": 200_000,
                "group": "00000000-0000-0000-0000-0000000fe0ce",
                "expected_revision": revision,
            });
            let job = session.prepare_copper_edit(pcbcraft_engine::FENCE_ROUTE, &params).unwrap();
            let completion = cancel_copper_worker(job);
            assert!(!completion.retryable());
            assert!(matches!(completion.report, Ok(None)));
            assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            assert_eq!(session.revision(), revision);
            assert_eq!(ACTIVE_WORKERS.load(Ordering::Acquire), 0);

            let job = session.prepare_copper_edit(pcbcraft_engine::FENCE_ROUTE, &params).unwrap();
            let mut running = Running::start(Request { id: 3, job });
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let completion = loop {
                if let Some(done) = running.poll() {
                    break done;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            };
            let prepared = completion.report.unwrap().unwrap().unwrap();
            assert!(prepared.is_effectful());
            assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            let (next_revision, report) = session.commit_copper_edit_with_report(prepared).unwrap();
            assert_eq!(next_revision, revision + 1);
            assert_eq!(report.unwrap()["fence"]["placed"], 8);
            assert_eq!(ACTIVE_WORKERS.load(Ordering::Acquire), 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::Session;
    use serde_json::json;
    /// A command-created empty board suffices to exercise scheduling without file surgery.
    fn request(session: &Session, id: u64) -> Request {
        Request { id, job: session.design_check_job(&json!({})).unwrap() }
    }
    /// Create a physical project through the same command used by GUI and MCP.
    fn session() -> Session {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s
    }

    /// A saturated queue retains only its latest replacement and never publishes partial work.
    #[test]
    fn replacement_is_bounded_and_canceled_completion_stays_distinct() {
        let s = session();
        let mut q = Queue::default();
        q.submit(request(&s, 1));
        assert!(q.progress_for(1).is_some());
        for id in 2..100 {
            q.submit(request(&s, id));
            assert!(q.active.is_some());
            assert!(q.pending.is_some());
            assert!(q.progress_for(id - 1).is_none());
            assert!(q.progress_for(id).is_some());
        }
        assert_eq!(q.replaced, 97);
        let old = q.poll().unwrap();
        assert_eq!(old.id, 1);
        assert!(old.report.unwrap().is_none());
        let mut done = None;
        for _ in 0..100 {
            if let Some(result) = q.poll() {
                done = Some(result);
                break;
            }
        }
        let done = done.unwrap();
        assert_eq!(done.id, 99);
        assert!(done.report.unwrap().is_some());
        assert!(!q.busy());
        q.submit(request(&s, 100));
        q.cancel();
        assert!(q.poll().unwrap().report.unwrap().is_none());
        assert!(!q.busy());
    }

    /// A routing review runs on the same bounded queue as checks, publishes nothing and
    /// completes with the report the synchronous engine review returns.
    #[test]
    fn routing_review_completes_on_the_snapshot_queue_without_publication() {
        use pcbcraft_engine::board::routing_proposal::{RoutingJob, RoutingJobOutcome, RoutingProposal, RoutingRun};
        let mut s = session();
        s.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        let target = s.project().unwrap().board_target().unwrap();
        let proposal = RoutingProposal::new(&s.clearance_query_with_rules(target, &json!({})).unwrap());
        let run = RoutingRun { outcome: RoutingJobOutcome::Finished, runtime_ms: 1, peak_memory_bytes: None, workload: None, reference: None };
        let expected = serde_json::to_value(s.routing_job_report(proposal.clone(), run.clone()).unwrap()).unwrap();
        let before = s.snapshot().unwrap();
        let revision = s.revision();

        let mut q: Queue<RoutingJob> = Queue::default();
        q.submit(Request { id: 1, job: s.routing_job(proposal, run).unwrap() });
        assert!(q.current(&s, Some(target)));
        assert_eq!(q.progress_for(1).unwrap().total, 4);
        let mut completion = None;
        for _ in 0..8 {
            if let Some(done) = q.poll() {
                completion = Some(done);
                break;
            }
        }
        let completion = completion.expect("the routing review must finish within eight polls");
        assert_eq!(completion.id, 1);
        assert!(completion.source.is_current(&s));
        let report = completion.report.unwrap().unwrap().unwrap();
        assert_eq!(serde_json::to_value(report).unwrap(), expected);
        assert!(!q.busy());
        assert_eq!(s.revision(), revision);
        assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }

    /// The real native worker reports the same snapshot, supports cancellation and never needs
    /// a UI join. Dropping its receiver makes result publication harmless.
    #[test]
    fn native_worker_completion_cancellation_and_receiver_drop() {
        let _lock = native::TEST_LOCK.lock().unwrap();
        use std::time::{Duration, Instant};
        let s = session();
        let mut running = native::Running::start(request(&s, 1));
        assert_eq!(running.id(), Some(1));
        assert!(running.source().unwrap().is_current(&s));
        let _ = running.progress();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(done) = running.poll() {
                assert!(done.report.unwrap().is_some());
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut running = native::Running::start(request(&s, 2));
        running.cancel();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(done) = running.poll() {
                assert!(done.report.is_ok());
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(native::Running::start(request(&s, 3)));
        let deadline = Instant::now() + Duration::from_secs(5);
        while native::ACTIVE_WORKERS.load(std::sync::atomic::Ordering::Acquire) > 0 {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }
}
