//! One source-keyed, nonblocking derived slot shared by immutable history projections.
use super::*;
use crate::{CommandError, Project, Session};
use std::sync::{
    OnceLock, Weak,
    atomic::{AtomicBool, Ordering},
};

pub(super) type Slot = Arc<OnceLock<Result<Arc<Fill>, String>>>;

/// Derived copper-pour state frozen at one instant so a captured run cannot observe
/// subsequent live repours, completions or removals on the shared session cache.
#[derive(Clone, Debug)]
pub(crate) enum CapturedZoneFill {
    Disabled,
    Enabled(Option<Result<Arc<Fill>, String>>),
}

/// Identity of captured fill work, without retaining material or an obsolete slot.
#[derive(Clone, Debug)]
pub(crate) struct SlotStamp {
    pub(crate) generation: u64,
    slot: Weak<OnceLock<Result<Arc<Fill>, String>>>,
}

impl PartialEq for SlotStamp {
    /// Compare the captured allocation as well as its generation, which can wrap.
    fn eq(&self, other: &Self) -> bool {
        self.generation == other.generation && self.slot.ptr_eq(&other.slot)
    }
}

impl Eq for SlotStamp {}

/// Opaque identity of one exact completed copper fill result.
/// Two values match only when they describe the same board, fill authority, slot allocation,
/// generation, and immutable `Fill` instance. Never serialized; an island index is valid only
/// alongside its `FillIdentity`.
#[derive(Clone, Debug)]
pub struct FillIdentity {
    pub(in crate::board) board: BoardTarget,
    pub(in crate::board) authority: Weak<()>,
    pub(in crate::board) stamp: SlotStamp,
    pub(in crate::board) fill: Weak<Fill>,
}

impl FillIdentity {
    /// Board target that owns this fill result.
    pub fn board(&self) -> BoardTarget {
        self.board
    }

    /// Slot generation of this fill result, scoped to its board fill cache.
    pub fn generation(&self) -> u64 {
        self.stamp.generation
    }
}

impl PartialEq for FillIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.board == other.board && self.authority.ptr_eq(&other.authority) && self.stamp == other.stamp && self.fill.ptr_eq(&other.fill)
    }
}

impl Eq for FillIdentity {}

/// All per-check fill authority and work originate from one cache observation. A missing
/// worker means pours were suppressed or no authored zones need fill, never a failed lookup.
pub(in crate::board) struct CheckerFill {
    pub(in crate::board) authority: Arc<()>,
    pub(in crate::board) stamp: Option<SlotStamp>,
    pub(in crate::board) ready: Option<Arc<Fill>>,
    pub(in crate::board) worker: Option<FillJob>,
}

/// Read-only state of one addressed board's current fill, without calculating or claiming it.
/// Pending describes the observation only; a worker may still complete the same slot.
pub(crate) enum Observation {
    Suppressed,
    Pending,
    Failed { stamp: SlotStamp, message: String },
    Ready { stamp: SlotStamp, fill: Arc<Fill> },
}

/// Weak allocation identities prevent ABA while allowing old project history to be released.
#[derive(Debug, Default)]
pub(crate) struct Cache {
    suppressed: bool,
    authority: Arc<()>,
    target: Option<BoardTarget>,
    board: Weak<super::super::Board>,
    components: Weak<BTreeMap<u64, crate::PartInstance>>,
    sheets: Weak<Vec<crate::sheets::SchematicSheet>>,
    nets: Weak<crate::nets::Registry>,
    classes: Weak<crate::net_classes::Catalog>,
    slot: Slot,
    generation: u64,
    memo: Arc<Memo>,
}
impl Cache {
    /// A speculative board inherits the pour setting but never shares a slot or memo.
    pub(in crate::board) fn detached(&self) -> Self {
        Self { suppressed: self.suppressed, ..Self::default() }
    }

    /// Preview reads may inspect a different temporary board; they must not replace the live
    /// job's slot or discard a completed result for the actual session snapshot.
    fn matches(&self, project: &Project) -> bool {
        self.target == project.board_target()
            && self.board.as_ptr() == Arc::as_ptr(&project.board)
            && self.components.as_ptr() == Arc::as_ptr(&project.components)
            && self.sheets.as_ptr() == Arc::as_ptr(&project.sheets)
            && self.nets.as_ptr() == Arc::as_ptr(&project.net_registry)
            && self.classes.as_ptr() == Arc::as_ptr(&project.net_classes)
    }
    /// A reference-only setup edit replaces the board allocation without touching any pour
    /// input. Re-point this slot's board identity at the new allocation so a completed pour
    /// stays served instead of blanking until a refill; every other edit keeps the old
    /// pointer and misses as before.
    pub(crate) fn rekey_reference_only(&mut self, old: &Arc<super::super::Board>, new: &Arc<super::super::Board>) {
        if !self.suppressed && self.board.as_ptr() == Arc::as_ptr(old) {
            self.board = Arc::downgrade(new);
        }
    }

    /// Borrow the matching slot's completed result; never start work or wait for it.
    fn current_result(&self, project: &Project) -> Option<&Result<Arc<Fill>, String>> {
        if self.suppressed || !self.matches(project) { None } else { self.slot.get() }
    }

    /// Use the authored source, board and allocation together; a generation alone can wrap.
    fn owns_slot(&self, project: &Project, target: BoardTarget, stamp: &SlotStamp) -> bool {
        !self.suppressed
            && self.target == Some(target)
            && self.matches(project)
            && stamp.generation == self.generation
            && std::ptr::eq(stamp.slot.as_ptr(), Arc::as_ptr(&self.slot))
    }

    /// Capture the active slot identity while holding its owner's lock.
    fn stamp(&self) -> SlotStamp {
        SlotStamp { generation: self.generation, slot: Arc::downgrade(&self.slot) }
    }

    /// Capture a slot while holding only the short cache lock; calculation runs after release.
    fn slot(&mut self, project: &Project, refresh: bool) -> Slot {
        if refresh {
            self.suppressed = false;
            self.authority = Arc::new(());
        }
        if refresh || !self.matches(project) {
            self.target = project.board_target();
            self.board = Arc::downgrade(&project.board);
            self.components = Arc::downgrade(&project.components);
            self.sheets = Arc::downgrade(&project.sheets);
            self.nets = Arc::downgrade(&project.net_registry);
            self.classes = Arc::downgrade(&project.net_classes);
            self.slot = Arc::default();
            self.generation = self.generation.wrapping_add(1);
        }
        self.slot.clone()
    }
}
impl Project {
    pub(super) fn zone_geometry_memo(&self) -> Arc<Memo> {
        self.board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner).memo.clone()
    }

    /// Derived pour/unfill changes invalidate read-only jobs independently of authored revision.
    pub(crate) fn fill_authority(&self) -> Arc<()> {
        self.board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner).authority.clone()
    }
    /// Check explicit pour authority and, for a fill-dependent source, its exact slot. A
    /// matching pending slot may complete without invalidating its captured jobs.
    pub(crate) fn fill_source_current(&self, target: BoardTarget, authority: &Arc<()>, ready: Option<&SlotStamp>) -> bool {
        let cache = self.board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::ptr_eq(authority, &cache.authority) && ready.is_none_or(|stamp| cache.owns_slot(self, target, stamp))
    }
}
impl BoardView<'_> {
    /// Whether this board permits derived pouring. Explicit removal suppresses all automatic
    /// and checker-driven fill until Pour copper; zone records and native bytes are untouched.
    pub fn zone_fill_enabled(self) -> bool {
        !self.project().board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner).suppressed
    }

    /// Inspect only already completed current-source fill; canvas calls never start calculation
    /// or wait on a worker. Failed/unavailable fill cannot provide conductive connectivity.
    pub fn filled_zones(self) -> Option<Result<Arc<Fill>, String>> {
        let cache = self.project().board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.current_result(self.project()).cloned()
    }

    /// Snapshot derived pour state under one lock acquisition for immutable consumers.
    pub(crate) fn capture_zone_fill(self) -> CapturedZoneFill {
        let cache = self.project().board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.suppressed {
            CapturedZoneFill::Disabled
        } else {
            CapturedZoneFill::Enabled(cache.matches(self.project()).then(|| cache.slot.get().cloned()).flatten())
        }
    }

    /// Observe explicit pour/unfill authority and current fill together, without starting work
    /// or waiting for a worker. Ready material is stamped only for this exact source slot.
    pub(crate) fn observe_zone_fill(self) -> (Arc<()>, Observation) {
        let cache = self.project().board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let observation = if cache.suppressed {
            Observation::Suppressed
        } else {
            match cache.current_result(self.project()) {
                None => Observation::Pending,
                Some(Err(message)) => Observation::Failed { stamp: cache.stamp(), message: message.clone() },
                Some(Ok(fill)) if fill.board == self.target => Observation::Ready { stamp: cache.stamp(), fill: fill.clone() },
                Some(Ok(_)) => Observation::Failed { stamp: cache.stamp(), message: "Completed fill belongs to a different board.".into() },
            }
        };
        (cache.authority.clone(), observation)
    }

    /// Capture a successful fill and its slot generation together. The generation changes on
    /// repour independently of authored revision, and is scoped to this project's fill cache.
    pub fn completed_zone_fill(self) -> Option<(u64, Arc<Fill>)> {
        let cache = self.project().board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let fill = cache.current_result(self.project())?.as_ref().ok()?;
        (fill.board == self.target).then(|| (cache.generation, fill.clone()))
    }

    /// Capture a successful fill together with its exact opaque identity (board, fill authority,
    /// slot stamp, and `Fill` instance). Returns `None` when pours are removed, pending, failed,
    /// or belong to another board.
    pub fn completed_zone_fill_identity(self) -> Option<(FillIdentity, Arc<Fill>)> {
        let cache = self.project().board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let fill = cache.current_result(self.project())?.as_ref().ok()?;
        if fill.board != self.target {
            return None;
        }
        let identity =
            FillIdentity { board: self.target, authority: Arc::downgrade(&cache.authority), stamp: cache.stamp(), fill: Arc::downgrade(fill) };
        Some((identity, fill.clone()))
    }

    /// Drain the same calculation synchronously for explicit headless checking/refill. UI
    /// owners schedule FillJob instead of calling this from layout or paint. A completed fill is
    /// reused, and the result stays readable through [`Self::filled_zones`].
    ///
    /// # Errors
    /// Returns why the fill failed, that pours were removed, or that the fill changed meanwhile.
    pub fn fill_for_check(self) -> Result<Arc<Fill>, String> {
        self.fill_reporting(&mut |_| {})
    }

    /// [`Self::fill_for_check`] using at most `workers` native threads on a cache miss
    /// (`0` requests available cores, capped at 16; WebAssembly always runs single-threaded).
    ///
    /// # Errors
    /// Returns why the fill failed, that pours were removed, or that the fill changed meanwhile.
    pub fn fill_for_check_with_workers(self, workers: usize) -> Result<Arc<Fill>, String> {
        self.fill_reporting_with_workers(workers, &mut |_| {})
    }

    /// Use the same fill slot in a headless consumer that reports zone completion.
    pub(super) fn fill_reporting(self, report: &mut dyn FnMut(usize)) -> Result<Arc<Fill>, String> {
        self.fill_reporting_with_workers(super::super::parallel::default_worker_count(), report)
    }

    /// Refuses suppressed pours and reuses a populated fill slot; the worker budget and progress
    /// callback apply only on a cache miss. A result whose source changed meanwhile is refused.
    fn fill_reporting_with_workers(self, workers: usize, report: &mut dyn FnMut(usize)) -> Result<Arc<Fill>, String> {
        let project = self.project();
        let (slot, authority, stamp) = {
            let mut cache = project.board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if cache.suppressed {
                return Err("Copper pours are removed. Use Pour copper to fill zones.".into());
            }
            let slot = cache.slot(project, false);
            (slot, cache.authority.clone(), cache.stamp())
        };
        let result = match slot.get() {
            Some(result) => result.clone(),
            None => {
                let calculated = compute_cancellable_with_workers(self, workers, None, report);
                slot.get_or_init(|| calculated).clone()
            }
        };
        if project.fill_source_current(self.target, &authority, Some(&stamp)) { result } else { Err("Copper fill changed during this check.".into()) }
    }
}

/// Captured fill work shares the checker source authority and bounded host worker pool.
/// A result is retained only in its captured slot, outside saved documents and undo history.
pub struct FillJob {
    pub(super) worker_hash: Option<String>,
    pub(super) source: super::super::work::Source,
    pub(super) slot: Slot,
    output: Option<Result<Arc<Fill>, String>>,
    complete: bool,
    canceled: Arc<AtomicBool>,
    progress: super::super::work::Progress,
}
impl Session {
    /// Remove current derived pours and revoke in-flight fill/check/edit authority without
    /// changing zone outlines, project bytes, revision or undo. Only an explicit pour resumes.
    pub(crate) fn unfill_zones(&self, params: &serde_json::Value) -> Result<serde_json::Value, CommandError> {
        self.validate_project_command(super::UNFILL_ZONES, params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(serde_json::Value::as_str))?;
        {
            let mut cache = project.board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !cache.suppressed {
                cache.suppressed = true;
                cache.authority = Arc::new(());
                cache.slot = Arc::default();
            }
        }
        self.zone_fill_status(target)
    }
    /// Record a terminal host/transport failure only for a still-current source. Ready material
    /// is never overwritten, and obsolete host work cannot poison a replacement document.
    pub fn fail_zone_fill(&self, source: &super::super::work::Source, message: String) -> bool {
        if !source.is_current(self) {
            return false;
        }
        let Some(stamp) = &source.fill_slot_stamp else { return false };
        let cache = source.snapshot.board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::ptr_eq(&source.fill_authority, &cache.authority)
            && cache.owns_slot(&source.snapshot, source.target, stamp)
            && cache.slot.set(Err(message)).is_ok()
    }

    /// Validate the shared refill command, then capture its read-only runtime work for a host.
    pub fn prepare_zone_refill(&self, params: &serde_json::Value) -> Result<FillJob, CommandError> {
        self.validate_project_command(super::REFILL_ZONES, params)?;
        let target = self.open_project()?.resolve_board(params.get("board").and_then(serde_json::Value::as_str))?;
        self.prepare_zone_fill(target, true)
    }
    pub fn zone_fill_status(&self, target: BoardTarget) -> Result<serde_json::Value, CommandError> {
        self.zone_fill_report(target).map(|(report, _)| report)
    }

    /// Build the fill status report together with the ready fill it describes, read once from
    /// the cache so a caller that adds detail uses the same result the counts came from. The
    /// fill is `None` unless the state is `ready`. Refuses an unknown board.
    pub(super) fn zone_fill_report(&self, target: BoardTarget) -> Result<(serde_json::Value, Option<Arc<Fill>>), CommandError> {
        let project = self.open_project()?;
        let view = project.board_view(target).ok_or_else(|| CommandError::InvalidParams("Unknown board.".into()))?;
        let (_, observation) = view.observe_zone_fill();
        let (fill, ready) = match observation {
            Observation::Suppressed => (serde_json::json!({"state":"unfilled"}), None),
            Observation::Pending => (serde_json::json!({"state":"pending"}), None),
            Observation::Failed { message, .. } => (serde_json::json!({"state":"unavailable","message":message}), None),
            Observation::Ready { fill, .. } => {
                let metrics = super::inspect::summarize_fill(view, &fill).map_err(CommandError::Unavailable)?;
                let zones = fill
                    .zones
                    .iter()
                    .zip(&metrics)
                    .map(|(z, m)| {
                        let authored = view.zones().iter().find(|authored| authored.id == z.id);
                        zone_report(z, m, authored.map(|zone| project.effective_zone_options(zone).unwrap_or_else(|_| zone.options.clone())).as_ref())
                    })
                    .collect::<Vec<_>>();
                let report = serde_json::json!({"state":"ready","zones":zones,"problems":fill.problems});
                (report, Some(fill))
            }
        };
        Ok((serde_json::json!({"revision":self.revision(),"zone_fill":{"board":target,"result":fill}}), ready))
    }

    /// Headless refill drains the same captured job as GUI/worker hosts. It replaces only a
    /// derived slot and returns the current state without adding undo or dirtying native files.
    pub(crate) fn refill_zones(&self, params: &serde_json::Value) -> Result<serde_json::Value, CommandError> {
        let mut job = self.prepare_zone_refill(params)?;
        let target = job.source().target();
        job.step(1);
        job.take_result().map_err(CommandError::Unavailable)?.ok_or_else(|| CommandError::Unavailable("Zone refill was canceled.".into()))?;
        self.zone_fill_status(target)
    }

    /// Read suppression or capture enabled checker work atomically with its authority. Empty
    /// boards never claim a slot; a completed matching result is stamped only when reused.
    pub(in crate::board) fn capture_checker_fill(&self, view: BoardView<'_>, snapshot: &Arc<Project>) -> CheckerFill {
        let mut cache = snapshot.board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.suppressed || view.zones().is_empty() {
            let ready = cache.current_result(snapshot).and_then(|result| result.as_ref().ok()).filter(|fill| fill.board == view.target).cloned();
            let stamp = ready.as_ref().map(|_| cache.stamp());
            return CheckerFill { authority: cache.authority.clone(), stamp, ready, worker: None };
        }
        let slot = cache.slot(snapshot, false);
        let stamp = cache.stamp();
        let authority = cache.authority.clone();
        drop(cache);
        let worker = self.captured_fill_job(view, snapshot.clone(), slot, authority.clone(), stamp.clone());
        CheckerFill { authority, stamp: Some(stamp), ready: None, worker: Some(worker) }
    }

    /// Capture one physical board and immutable inputs without encoding project files. Refresh
    /// replaces only the derived slot; it never changes the revision, dirtiness or history.
    pub fn prepare_zone_fill(&self, target: BoardTarget, refresh: bool) -> Result<FillJob, CommandError> {
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("No project is open.".into()))?;
        let view = snapshot.board_view(target).ok_or_else(|| CommandError::InvalidParams("Unknown board.".into()))?;
        let (slot, fill_authority, stamp) = {
            let mut cache = snapshot.board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !refresh && cache.suppressed {
                return Err(CommandError::Unavailable("Copper pours are removed. Use Pour copper to fill zones.".into()));
            }
            let slot = cache.slot(&snapshot, refresh);
            (slot, cache.authority.clone(), cache.stamp())
        };
        Ok(self.captured_fill_job(view, snapshot.clone(), slot, fill_authority, stamp))
    }

    /// Assemble a job without reading the cache again after the captured decision.
    fn captured_fill_job(&self, view: BoardView<'_>, snapshot: Arc<Project>, slot: Slot, fill_authority: Arc<()>, stamp: SlotStamp) -> FillJob {
        let effective = view.effective_rules();
        let progress = super::super::work::Progress { stage: "Filling copper zones", completed: 0, total: view.zones().len() };
        FillJob {
            worker_hash: None,
            source: super::super::work::Source {
                fill_authority,
                fill_slot_stamp: Some(stamp),
                snapshot,
                session: self.clearance_identity.clone(),
                opening: self.history_root_revision(),
                revision: self.revision(),
                target: view.target,
                effective,
            },
            slot,
            output: None,
            complete: false,
            canceled: Arc::new(AtomicBool::new(false)),
            progress,
        }
    }
}
impl FillJob {
    /// Fill the board another job captured, unless a calculated fill is already shown. The result
    /// stays in a private slot, since planning an edit must not publish a fill, a failed worker or
    /// removed pours for the whole board. A failure recorded on the board does not stop this job.
    pub(in crate::board) fn for_source(source: &super::super::work::Source) -> Option<Self> {
        let view = source.snapshot.board_view(source.target)?;
        if matches!(view.filled_zones(), Some(Ok(_))) {
            return None;
        }
        Some(Self {
            worker_hash: None,
            source: super::super::work::Source { fill_slot_stamp: None, ..source.clone() },
            slot: Slot::default(),
            output: None,
            complete: false,
            canceled: Arc::new(AtomicBool::new(false)),
            progress: super::super::work::Progress { stage: "Filling copper zones", completed: 0, total: view.zones().len() },
        })
    }
    /// A completed source slot needs no browser worker or repeated serialization.
    pub fn is_ready(&self) -> bool {
        self.slot.get().is_some()
    }
    /// Authority used by every host before exposing progress/completion in a particular view.
    pub fn source(&self) -> &super::super::work::Source {
        &self.source
    }
    /// Shared cancellation is sampled between zones and kernel operations, rather than only
    /// after the entire result. Publication authority is revoked by the host immediately.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.canceled.clone()
    }
    /// Current stage, without implying a wall-clock bound on a kernel operation.
    pub fn progress(&self) -> super::super::work::Progress {
        self.progress
    }
    /// Execute on the host's worker. No result is set on cancellation, and stale work can only
    /// finish into its own old slot. Browser hosts must isolate this work from foreground UI.
    pub fn step(&mut self, budget: usize) -> bool {
        self.step_reporting(budget, &mut |_| {})
    }

    /// Deliver completed-zone counts during kernel work while retaining one terminal output.
    pub fn step_reporting(&mut self, budget: usize, report: &mut dyn FnMut(super::super::work::Progress)) -> bool {
        if self.complete || budget == 0 {
            return self.complete;
        }
        if self.canceled.load(Ordering::Acquire) || !self.source.fill_current() {
            self.complete = true;
            return true;
        }
        if let Some(result) = self.slot.get() {
            self.progress.completed = self.progress.total;
            report(self.progress);
            self.output = Some(result.clone());
            self.complete = true;
            return true;
        }
        let result = self.source.snapshot.board_view(self.source.target).ok_or_else(|| "Fill board is unavailable.".to_owned()).and_then(|view| {
            super::compute_cancellable(view, Some(&self.canceled), &mut |completed| {
                self.progress.completed = completed;
                report(self.progress);
            })
        });
        if !self.canceled.load(Ordering::Acquire) && self.source.fill_current() {
            // Another worker may have completed this slot during calculation. Keep the
            // diagnostics and connectivity consumers on the same canonical material.
            self.output = Some(self.slot.get_or_init(|| result).clone());
        }
        self.complete = true;
        true
    }
    /// Take a complete result once; a canceled job has no partial output.
    pub fn take_result(&mut self) -> Result<Option<Arc<Fill>>, String> {
        self.output.take().transpose()
    }
}

/// One zone's row of a ready fill report: retained island count, exact copper coverage percent,
/// stitching via count, priority and removals, plus a `warnings` list of `{reason, message}` for
/// valid but probably unintended settings. `options` are the authored zone's settings with
/// net-class thermal intent applied, as the fill used them. The `warnings` list is omitted when
/// empty, so zones without advice report the base fields plus `priority`, `coverage_percent` and
/// `stitching_vias`.
fn zone_report(fill: &ZoneFill, metrics: &super::inspect::ZoneMetrics, options: Option<&super::super::zones::Options>) -> serde_json::Value {
    let mut row = serde_json::json!({
        "id":fill.id,
        "net":fill.net,
        "layer":fill.layer,
        "priority":metrics.priority,
        "islands":metrics.islands,
        "dropped":metrics.dropped,
        "coverage_percent":metrics.coverage_percent,
        "stitching_vias":metrics.stitching_vias,
        "removed":fill.removed,
    });
    let warnings: Vec<_> = options
        .map(|options| options.warnings())
        .unwrap_or_default()
        .into_iter()
        .map(|warning| serde_json::json!({"reason":warning,"message":warning.message()}))
        .collect();
    if !warnings.is_empty() {
        row["warnings"] = serde_json::json!(warnings);
    }
    row
}
