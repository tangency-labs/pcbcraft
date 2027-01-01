//! Desktop opt-in for live MCP. The socket worker hands requests to the editor thread.

use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, ScopedJoinHandle, Thread},
    time::{Duration, Instant},
};

use craft_control::loopback::{AcceptedPeer, Listener, Token};
use pcbcraft_engine::{
    CommandError, Session,
    board::{
        drc, impedance,
        matching_groups::{self, MatchingGroupEditJob, PreparedMatchingGroupEdit},
        model_states, reference_check, swap_proposal,
        track::preparation::{CopperEditJob, PreparedCopperEdit, can_prepare_copper_edit},
        work::{Progress, Source},
    },
    error_codes::ErrorCode,
    is_footprint_revision,
    library::sources::{FootprintRevisionJob, PreparedFootprintRevision},
    nets::{self, NetClassBulkJob, PreparedNetClassBulk},
    package_completion::{PackageCompletionJob, PreparedPackageCompletion, ProjectEditSource},
    part_groups::{self, GroupRebindJob, PartGroupBulkJob, PreparedGroupRebind, PreparedPartGroupBulk},
};
use pcbcraft_mcp::{
    Failure, TimingSink,
    live::{
        Editor, TOKEN_ENV, call_editor_with_package_commit, call_editor_with_package_commit_timed, check_deferred_version, normalize_request,
        setup_upload::Upload, success_reply,
    },
    timing::{CallRecord, CallStart, EditorTiming, PhaseDetails, SessionKind, WIRE_TIMING_KEY, duration_ns, elapsed_ns},
};
use serde_json::{Value, json};

#[cfg(test)]
use crate::Dialog;
use crate::{
    PcbApp,
    board_drc::jobs::{self, Work, WorkerPool},
    ui_automation::Owner,
};

mod connection_file;
#[cfg(test)]
mod logic_only_tests;
#[cfg(test)]
mod model_states_tests;
#[cfg(test)]
mod reference_tests;
#[cfg(test)]
mod routed_impedance_tests;
#[cfg(test)]
mod setup_upload_tests;
pub(super) use crate::live_editor::LiveEditor;
#[cfg(test)]
pub(crate) use crate::live_editor::{WINDOW_CATALOG_BUILDS, live_catalog_revision};
#[cfg(windows)]
pub(crate) use connection_file::restrict_to_user;

mod design_check;

const IO_TIMEOUT: Duration = Duration::from_secs(2);
const EDITOR_TIMEOUT: Duration = Duration::from_secs(2);
/// How long the copied-configuration endpoint waits for a snapshot check, swap proposal, prepared
/// copper edit, footprint revision, package completion, model import or library refresh sent with `wait: true`. These run on a background worker while the window
/// keeps responding, so they are not held to [`EDITOR_TIMEOUT`] (#794).
const DEFERRED_JOB_TIMEOUT: Duration = Duration::from_secs(600);
/// The `--wait` written into the copied configuration. It outlasts [`DEFERRED_JOB_TIMEOUT`] so the
/// endpoint's typed expiry reply reaches the client before the client gives up.
const CLIENT_WAIT_S: u64 = 630;
const _: () = assert!(DEFERRED_JOB_TIMEOUT.as_secs() < CLIENT_WAIT_S && CLIENT_WAIT_S <= pcbcraft_mcp::live::MAX_WAIT.as_secs());
const ACCEPT_POLL: Duration = Duration::from_millis(20);
const MAX_PEERS: usize = 4;

/// One editor window's local endpoint. Dropping it revokes the port and credential.
pub(super) struct LiveControl {
    port: u16,
    token: Arc<Token>,
    requests: Receiver<Request>,
    stop: Arc<AtomicBool>,
    /// The current request generation ([`Self::next_generation`]); each request is stamped with
    /// it when it authenticates.
    generation: Arc<AtomicU64>,
    worker: Thread,
    /// Keeps the startup descriptor alive until the listener is revoked.
    _connection_file: Option<tempfile::TempPath>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RequestDecision {
    #[default]
    Pending,
    Cancelled,
    Committing,
}

/// A successful channel send does not guarantee the socket still wants the answer.
#[derive(Clone, Copy)]
enum ReplyEvent {
    EditorCancelled = 1,
    SocketAbandoned = 2,
}

/// Serialize server cancellation and publication authorization. Never hold this lock while
/// preparing an edit, publishing it, waiting for a response or talking to the peer.
#[derive(Default)]
struct RequestAuthority {
    trace: crate::diagnostics::RequestTrace,
    reply_events: AtomicU8,
    decision: Mutex<RequestDecision>,
    setup_upload: Mutex<Option<SetupUpload>>,
}

/// Until the editor accepts a request, the socket may retire its queued body without waiting
/// for a paint pass. Once admitted, the editor and any worker handling the body share the slot.
enum SetupUpload {
    Queued(Value, SetupUploadPermit),
    Admitted(Arc<SetupUploadPermit>),
}

// Both native endpoints share the same editor. Count one expanded request from before the
// acknowledgment to the last receiver (including a pending Assistant approval or queue slot).
static SETUP_UPLOAD_BUSY: AtomicBool = AtomicBool::new(false);

struct SetupUploadPermit;

impl SetupUploadPermit {
    /// Do not queue behind another large request or let it prevent ordinary tool calls.
    fn acquire() -> Result<Self, Failure> {
        SETUP_UPLOAD_BUSY
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self)
            .map_err(|_| Failure::new(ErrorCode::Busy, "A large Board Setup or block request is already in progress"))
    }
}

impl Drop for SetupUploadPermit {
    /// Release capacity on every exit, after the transport and editor let go of the request.
    fn drop(&mut self) {
        SETUP_UPLOAD_BUSY.store(false, Ordering::Release);
    }
}

impl RequestAuthority {
    /// The second distinct event records the cancellation, even if the reply is
    /// buffered. A socket that handles a reply logs its own result instead.
    fn note_reply(&self, event: ReplyEvent) {
        let bit = event as u8;
        // Only the bits are shared. No other data is published by this handoff.
        let previous = self.reply_events.fetch_or(bit, Ordering::Relaxed);
        if previous != 0 && previous & bit == 0 {
            self.trace.cancelled();
        }
    }

    /// Whether this request holds the shared expanded-request budget.
    fn has_setup_upload(&self) -> bool {
        self.setup_upload.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some()
    }

    /// Transfer the queued body once; an expired socket can no longer reclaim it afterward.
    fn admit_setup_upload(&self) -> Option<Value> {
        let mut upload = self.setup_upload.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match upload.take()? {
            SetupUpload::Queued(body, permit) => {
                *upload = Some(SetupUpload::Admitted(Arc::new(permit)));
                Some(body)
            }
            admitted @ SetupUpload::Admitted(_) => {
                *upload = Some(admitted);
                None
            }
        }
    }

    /// Drop a body the editor never accepted. No paint pass is needed to free its memory or permit.
    fn retire_queued_setup(&self) {
        let retired = {
            let mut upload = self.setup_upload.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(*upload, Some(SetupUpload::Queued(..))) { upload.take() } else { None }
        };
        drop(retired);
    }

    /// Pin an expanded insertion's slot with the payload even if cancellation retires the
    /// request mid-decode. A prepared result still carries parameters, so send the share
    /// with it rather than releasing it between preparation and delivery.
    fn block_worker(&self, job: pcbcraft_engine::clipboard::blocks::BlockJob) -> impl FnOnce(&AtomicBool) -> BlockResult + use<> {
        let permit = match &*self.setup_upload.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
            Some(SetupUpload::Admitted(permit)) => Some(Arc::clone(permit)),
            _ => None,
        };
        move |cancel| BlockResult { outcome: job.run_cancellable(cancel), _upload: permit }
    }

    /// Release the request's share after its body is dropped, before the final reply is visible.
    fn finish_setup_upload(&self) {
        self.setup_upload.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    }

    /// A disconnect or listener stop can cancel only before the editor has acquired the grant.
    fn cancel(&self) {
        let mut decision = self.decision.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *decision == RequestDecision::Pending {
            *decision = RequestDecision::Cancelled;
        }
    }

    fn cancelled(&self) -> bool {
        *self.decision.lock().unwrap_or_else(std::sync::PoisonError::into_inner) == RequestDecision::Cancelled
    }

    /// Sample the deadline under the same lock used by the socket wait, including when its
    /// next poll has not yet run. Only the first decision can authorize publication.
    fn grant_commit(&self, deadline: Instant) -> bool {
        let mut decision = self.decision.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *decision != RequestDecision::Pending {
            return false;
        }
        if Instant::now() >= deadline {
            *decision = RequestDecision::Cancelled;
            return false;
        }
        *decision = RequestDecision::Committing;
        true
    }

    /// Pending requests retain the original deadline. Once granted, wait for the editor's
    /// response or actual transport loss instead of abandoning at that deadline.
    fn next_wait(&self, deadline: Instant) -> Option<Duration> {
        let mut decision = self.decision.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match *decision {
            RequestDecision::Cancelled => None,
            RequestDecision::Committing => Some(ACCEPT_POLL),
            RequestDecision::Pending => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    *decision = RequestDecision::Cancelled;
                    None
                } else {
                    Some(remaining.min(ACCEPT_POLL))
                }
            }
        }
    }
}

/// Per-request timing state shared between the socket worker and the editor thread only while
/// opt-in live timing is active. Locks are never held across command execution or socket I/O.
struct LiveRequestTiming {
    editor: EditorTiming,
    enqueued_at: Instant,
    screenshot_held_at: Option<Instant>,
}

impl LiveRequestTiming {
    /// Start tracking a timed live request after authentication and dispatch checks on the socket thread.
    fn new(authenticate_ns: u64, editor_dispatch_ns: u64) -> Self {
        Self {
            editor: EditorTiming { authenticate_ns, editor_dispatch_ns, ..EditorTiming::default() },
            enqueued_at: Instant::now(),
            screenshot_held_at: None,
        }
    }

    /// Snapshot the accumulated editor-side phase timings.
    fn snapshot(&self) -> EditorTiming {
        self.editor
    }
}

/// Keep the response channel and deadline with the request until the editor answers it.
pub(super) struct Request {
    body: Value,
    deadline: Instant,
    reply: SyncSender<Value>,
    /// The endpoint's generation when the request authenticated.
    generation: u64,
    authority: Arc<RequestAuthority>,
    timing: Option<Arc<Mutex<LiveRequestTiming>>>,
    /// Warnings the editor adds to a successful answer.
    warnings: Vec<Value>,
}

impl Request {
    /// Add `warnings` to the successful answer.
    pub(super) fn warn(&mut self, warnings: &[Value]) {
        self.warnings.extend_from_slice(warnings);
    }

    /// Update the request's live timing state when opt-in timing is active.
    fn with_timing(&self, update: impl FnOnce(&mut LiveRequestTiming)) {
        if let Some(timing) = &self.timing {
            let mut guard = timing.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            update(&mut guard);
        }
    }

    /// Record how long the request waited in the channel before the UI thread took it.
    fn mark_ui_taken(&self) {
        self.authority.trace.taken();
        self.with_timing(|timing| {
            timing.editor.ui_wait_ns = timing.editor.ui_wait_ns.saturating_add(elapsed_ns(timing.enqueued_at));
        });
    }

    /// The authenticated request, as `{"method": ..., "params": ...}`.
    pub(super) fn body(&self) -> &Value {
        &self.body
    }

    /// Move `params.params` out of the request in O(1) so large command payloads are not
    /// deep-cloned on the editor thread before queuing background work.
    pub(super) fn take_command_params(&mut self) -> Value {
        self.body
            .get_mut("params")
            .and_then(Value::as_object_mut)
            .and_then(|params| params.get_mut("params"))
            .map(std::mem::take)
            .unwrap_or(Value::Null)
    }

    /// The endpoint's generation when this request arrived, for [`LiveControl::current`].
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether the peer has given up waiting, so an answer would be dropped.
    pub(super) fn expired(&self) -> bool {
        self.expired_at(Instant::now())
    }

    /// Whether the peer has given up waiting by `now`: its deadline passed or it disconnected.
    pub(super) fn expired_at(&self, now: Instant) -> bool {
        now >= self.deadline || self.authority.cancelled()
    }

    /// Dispatch on the editor thread. Effectful package completion and bulk component edits
    /// acquire the socket's commit grant after validation and preparation.
    pub(super) fn dispatch(&self, app: &mut PcbApp, ctx: &egui::Context) -> Result<Value, Failure> {
        let result = self.dispatch_inner(app, ctx);
        self.authority.trace.completed(app, result.is_ok());
        result
    }

    /// Dispatch with the existing deadline and optional phase timing.
    fn dispatch_inner(&self, app: &mut PcbApp, ctx: &egui::Context) -> Result<Value, Failure> {
        let authorize = || {
            if self.authority.grant_commit(self.deadline) {
                Ok(())
            } else {
                Err(Failure::new(ErrorCode::Cancelled, "Edit request expired or disconnected before publication"))
            }
        };
        if app.edits_schematic_groups(&self.body) && self.body["params"]["params"]["dry_run"].as_bool() != Some(true) {
            // The socket treats every group edit as a job that publishes only through its grant.
            authorize()?;
        }
        if self.timing.is_some() {
            let mut editor_timing = EditorTiming::default();
            let result = call_editor_with_package_commit_timed(&mut LiveEditor { app, ctx }, self.body(), &mut editor_timing, authorize);
            self.with_timing(|timing| {
                timing.editor.editor_dispatch_ns = timing.editor.editor_dispatch_ns.saturating_add(editor_timing.editor_dispatch_ns);
                timing.editor.execute_ns = timing.editor.execute_ns.saturating_add(editor_timing.execute_ns);
                timing.editor.post_edit_inspect_ns = timing.editor.post_edit_inspect_ns.saturating_add(editor_timing.post_edit_inspect_ns);
                timing.editor.reply_size_check_ns = timing.editor.reply_size_check_ns.saturating_add(editor_timing.reply_size_check_ns);
                timing.editor.serialize_ns = timing.editor.serialize_ns.saturating_add(editor_timing.serialize_ns);
            });
            return result;
        }
        call_editor_with_package_commit(&mut LiveEditor { app, ctx }, self.body(), authorize)
    }

    /// Send the editor's answer. A failure keeps its message in `error` and adds its stable
    /// `code` and `details`. If the peer has gone away, record a known cancellation
    /// here because the socket can no longer report it through `send_live_reply`.
    pub(super) fn answer(mut self, result: Result<Value, Failure>) {
        let warnings = std::mem::take(&mut self.warnings);
        let response = if self.timing.is_some() {
            let started = Instant::now();
            let response = match result {
                Ok(result) => with_warnings(success_reply(&self.body, result), warnings),
                Err(failure) => failed_reply(&failure),
            };
            self.with_timing(|timing| {
                timing.editor.serialize_ns = timing.editor.serialize_ns.saturating_add(elapsed_ns(started));
            });
            response
        } else {
            match result {
                Ok(result) => with_warnings(success_reply(&self.body, result), warnings),
                Err(failure) => failed_reply(&failure),
            }
        };
        let Request { body, reply, authority, .. } = self;
        drop(body);
        authority.finish_setup_upload();
        let cancelled = response["code"] == ErrorCode::Cancelled.as_str();
        let _ = reply.try_send(response);
        if cancelled {
            authority.note_reply(ReplyEvent::EditorCancelled);
        }
    }
}

#[cfg(test)]
impl Request {
    /// A request as an authenticated peer sends it, with the receiver its answer goes to.
    pub(super) fn local(body: Value, deadline: Instant, generation: u64) -> (Self, Receiver<Value>) {
        let (reply, response) = mpsc::sync_channel(1);
        (
            Request { body, deadline, reply, generation, authority: Arc::new(RequestAuthority::default()), timing: None, warnings: Vec::new() },
            response,
        )
    }
}

/// The refusal for a request that needs a painted window, or `None` when it can run on a
/// logic-only pass. Only `ui.*` commands need one: they read the painted layout and native focus.
pub(super) fn needs_painted_window(body: &Value) -> Option<Failure> {
    let command = body["params"]["command"].as_str().filter(|command| body["method"] == "engine.execute" && command.starts_with("ui."))?;
    let mut details = serde_json::Map::new();
    details.insert("blocker".into(), json!("window_not_visible"));
    Some(
        Failure::new(
            ErrorCode::Unavailable,
            format!("No editor window is visible (minimized, hidden or covered), so `{command}` cannot run; show the window and retry"),
        )
        .with_details(details),
    )
}

fn failed_reply(failure: &Failure) -> Value {
    json!({"error": failure.message(), "code": failure.code(), "details": failure.details()})
}

/// Wrap a completed worker fabrication report by move so file contents are not copied on the editor.
fn wrap_fabrication_result(revision: u64, fabrication: Value) -> Value {
    let mut result = serde_json::Map::with_capacity(2);
    result.insert("revision".into(), Value::from(revision));
    result.insert("fabrication".into(), fabrication);
    Value::Object(result)
}

/// How long the socket worker holds each kind of request for the editor.
#[derive(Clone, Copy, Debug)]
struct Waits {
    /// Requests the editor answers within one frame.
    command: Duration,
    /// Requests the editor hands to a background worker; see [`is_deferred_job`].
    deferred: Duration,
}

impl Waits {
    /// The wait for one authenticated request: the deferred wait when the editor will run it on
    /// a background worker, otherwise the command wait.
    fn for_request(self, body: &Value) -> Duration {
        if is_deferred_job(body) { self.deferred } else { self.command }
    }
}

/// Read-only snapshot commands with common capture and publication checks.
#[derive(Clone, Copy, Debug)]
enum CheckKind {
    Design,
    Reference,
    Models,
    Swaps,
    RoutedImpedance,
}

fn is_neutral_fabrication(body: &Value) -> bool {
    body["method"] == "engine.execute"
        && body["params"]["command"] == pcbcraft_engine::EXPORT_FABRICATION
        && body["params"]["params"].get("neutral_net_names").and_then(Value::as_bool) == Some(true)
}

impl CheckKind {
    /// Recognize normalized execute calls independently of their parameters, including invalid ones.
    fn from_request(body: &Value) -> Option<Self> {
        if body["method"] != "engine.execute" {
            return None;
        }
        match body["params"]["command"].as_str()? {
            pcbcraft_engine::CHECK_DESIGN => Some(Self::Design),
            reference_check::CHECK => Some(Self::Reference),
            model_states::INSPECT_MODEL_STATES => Some(Self::Models),
            swap_proposal::PROPOSE_SWAPS => Some(Self::Swaps),
            impedance::SOLVE_ROUTED_NET => Some(Self::RoutedImpedance),
            _ => None,
        }
    }

    /// Route swap reads independently of blocking and ticketed board checks.
    fn pool(self) -> WorkerPool {
        match self {
            Self::Design | Self::Reference | Self::Models | Self::RoutedImpedance => WorkerPool::Shared,
            Self::Swaps => WorkerPool::Swaps,
        }
    }

    /// The catalog ID for the ordinary editor and version checks.
    fn command(self) -> &'static str {
        match self {
            Self::Design => pcbcraft_engine::CHECK_DESIGN,
            Self::Reference => reference_check::CHECK,
            Self::Models => model_states::INSPECT_MODEL_STATES,
            Self::Swaps => swap_proposal::PROPOSE_SWAPS,
            Self::RoutedImpedance => impedance::SOLVE_ROUTED_NET,
        }
    }

    /// Identify the operation in a cancellation or stale reply.
    fn subject(self) -> &'static str {
        match self {
            Self::Design => "Design check",
            Self::Reference => "Reference copper check",
            Self::Models => "Model state check",
            Self::Swaps => "Swap proposal",
            Self::RoutedImpedance => "Routed net impedance solve",
        }
    }

    /// Capture engine-owned authority and inputs; never execute the check in this frame.
    fn capture(self, session: &mut Session, params: &Value) -> Result<RemoteCheckJob, CommandError> {
        match self {
            Self::Design => {
                session.apply(self.command(), params)?;
                session.design_check_job(params).map(|job| RemoteCheckJob::Design(Box::new(job)))
            }
            Self::Reference => session.reference_check_job(params).map(|job| RemoteCheckJob::Reference(Box::new(job))),
            Self::Models => session.model_states_job(params).map(|job| RemoteCheckJob::Models(Box::new(job))),
            Self::Swaps => session.swap_proposal_job(params).map(|job| RemoteCheckJob::Swaps(Box::new(job))),
            Self::RoutedImpedance => session.routed_impedance_job(params).map(|job| RemoteCheckJob::RoutedImpedance(Box::new(job))),
        }
    }
}

/// Copper edits, footprint revisions and matching-group edits (dry runs included) share the
/// bounded edit worker, so none of them runs the native board size check on the editor thread.
fn is_copper_job(body: &Value) -> bool {
    let call = &body["params"];
    body["method"] == "engine.execute"
        && call["command"].as_str().is_some_and(|command| {
            is_footprint_revision(command) || matching_groups::is_edit(command) || can_prepare_copper_edit(command, &call["params"])
        })
}

fn is_package_completion(body: &Value) -> bool {
    let params = &body["params"];
    body["method"] == "engine.execute"
        && params["command"].as_str().is_some_and(|id| {
            matches!(id, pcbcraft_engine::COMPLETE_PACKAGES | nets::SET_CLASSES_BULK | part_groups::SET_GROUPS_BULK)
                || part_groups::is_rebind(id, &params["params"])
        })
}

/// Differential-pair edits, previews and name-based reviews prepare on a background worker.
fn is_pair_job(body: &Value) -> bool {
    body["method"] == "engine.execute"
        && body["params"]["command"].as_str().is_some_and(|command| nets::is_pair_edit(command) || command == nets::PROPOSE_PAIRS)
}

/// Refuse a pair edit's complete reply, the project inspection unless `inspect` is false, when it
/// exceeds the live reply limit. The engine runs this check before publication, so a refusal
/// leaves no edit, no Undo step and no observer notification.
fn check_pair_reply_size(reply: &Value) -> Result<(), Failure> {
    pcbcraft_mcp::live::check_reply_size(reply).map_err(|_| {
        Failure::new(
            ErrorCode::CapExceeded,
            "The pair edit's reply, the project inspection, exceeds the 16 MiB live reply limit; no edit was applied. Retry with `inspect: false`.",
        )
    })
}

/// Reusable-block capture and insertion (including dry-run previews) prepare on a background worker.
fn is_block_job(body: &Value) -> bool {
    let method = body["method"].as_str();
    (method == Some("engine.execute") || (method == Some("engine.execute_versioned") && !body["params"]["version"].is_null()))
        && matches!(
            body["params"]["command"].as_str(),
            Some(pcbcraft_engine::clipboard::blocks::CAPTURE | pcbcraft_engine::clipboard::blocks::INSERT)
        )
}

fn is_netlist_comparison(body: &Value) -> bool {
    body["method"] == "engine.execute" && body["params"]["command"] == pcbcraft_engine::netlist::COMPARE_NETLIST
}

/// Whether the editor runs this request on a background worker instead of answering it in the
/// frame that receives it, and the socket worker gives it the long deferred wait. A project job
/// publishes only through its commit grant or is read-only, so an expired one has changed
/// nothing. A waited library job ([`LibraryWait`]) has no grant: it carries on after expiry and
/// may still publish, so its expiry reply is `no_reply`.
fn is_deferred_job(body: &Value) -> bool {
    CheckKind::from_request(body).is_some()
        || is_neutral_fabrication(body)
        || is_copper_job(body)
        || is_package_completion(body)
        || is_pair_job(body)
        || is_block_job(body)
        || is_netlist_comparison(body)
        || is_adoption(body)
        || LibraryWait::requested(body).is_some()
}

/// A library job whose live reply waits for its background worker when sent with `wait: true`,
/// instead of returning as soon as the worker starts. The worker carries on when the request
/// expires or its connection closes and may still publish, so every reply that comes before the
/// job's own outcome is `no_reply` (outcome unknown) with the job's message, never `cancelled`
/// ("nothing changed"): the editor's, and the socket worker's at its deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LibraryWait {
    /// `app.library_import_model`: waits for the model import worker.
    ModelImport,
    /// `app.library_source` with `action: "refresh"`: waits for the source's background read.
    SourceRefresh,
}

impl LibraryWait {
    /// The waited library job `body` asks for, or `None` when it is another request or does not
    /// set `wait: true`. A refresh is the only `app.library_source` action that can wait.
    fn requested(body: &Value) -> Option<Self> {
        let call = &body["params"];
        if body["method"] != "engine.execute" || call["params"]["wait"] != true {
            return None;
        }
        match call["command"].as_str()? {
            "app.library_import_model" => Some(Self::ModelImport),
            "app.library_source" if call["params"]["action"] == "refresh" => Some(Self::SourceRefresh),
            _ => None,
        }
    }

    /// Why a reply came before the job's outcome, and where to follow the job up. The request
    /// expired or its connection closed, or it reached its reply time; the job carries on.
    fn unknown_outcome(self) -> &'static str {
        match self {
            Self::ModelImport => {
                "The model import request ended before the import did; the import continues and may still save the model. Wait until library_editors.publication.busy is false, then read library_editors.notice"
            }
            Self::SourceRefresh => {
                "The library refresh request ended before the reload did; the refresh continues and may still reload the source. Poll inspect_editor until library_sources.reading is no longer this source, then read its status in library_sources.sources (Available, or why it did not reload)"
            }
        }
    }
}

impl std::fmt::Debug for LiveControl {
    /// Identify the endpoint in diagnostics without logging its credential.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("LiveControl").field("port", &self.port).finish_non_exhaustive()
    }
}

impl LiveControl {
    /// Bind a fresh loopback endpoint and start the socket worker after explicit opt-in.
    /// Ordinary requests wait [`EDITOR_TIMEOUT`] for the editor; deferred background jobs wait
    /// [`DEFERRED_JOB_TIMEOUT`].
    pub(super) fn start(ctx: &egui::Context) -> io::Result<Self> {
        Self::start_with_waits(ctx, Waits { command: EDITOR_TIMEOUT, deferred: DEFERRED_JOB_TIMEOUT })
    }

    /// Start a desktop endpoint and publish its credential only after the file is private.
    /// On publication failure the endpoint drops before the app can dispatch any request.
    pub(super) fn start_with_file(ctx: &egui::Context, path: &std::path::Path) -> io::Result<Self> {
        let mut endpoint = Self::start(ctx)?;
        endpoint._connection_file = Some(connection_file::publish(path, endpoint.port(), endpoint.secret())?);
        Ok(endpoint)
    }

    /// Like [`Self::start`], but every request, deferred or not, may wait up to `wait` for the
    /// editor: long enough for the in-app chat to hold one until the person allows or denies it.
    /// The peer gives up at the same time, so a late answer is dropped.
    pub(super) fn start_with_wait(ctx: &egui::Context, wait: Duration) -> io::Result<Self> {
        Self::start_with_waits(ctx, Waits { command: wait, deferred: wait })
    }

    /// Bind the endpoint with separate waits for ordinary requests and deferred background jobs.
    fn start_with_waits(ctx: &egui::Context, wait: Waits) -> io::Result<Self> {
        let timing_sink = TimingSink::from_env().ok().flatten();
        Self::start_with_waits_and_timing(ctx, wait, timing_sink)
    }

    /// Start a live endpoint with an explicit opt-in timing sink for tests.
    #[cfg(test)]
    pub(super) fn start_with_timing(ctx: &egui::Context, timing_sink: Option<TimingSink>) -> io::Result<Self> {
        Self::start_with_waits_and_timing(ctx, Waits { command: EDITOR_TIMEOUT, deferred: DEFERRED_JOB_TIMEOUT }, timing_sink)
    }

    /// Bind the endpoint with explicit waits and optional direct-request timing sink.
    fn start_with_waits_and_timing(ctx: &egui::Context, wait: Waits, timing_sink: Option<TimingSink>) -> io::Result<Self> {
        crate::diagnostics::revoke_pending_clear()?;
        let listener = Listener::bind(0)?;
        listener.set_nonblocking(true)?;
        let port = listener.port()?;
        let token = Arc::new(Token::generate()?);
        let stop = Arc::new(AtomicBool::new(false));
        let (send, requests) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        let generation = Arc::new(AtomicU64::new(0));
        let worker_token = Arc::clone(&token);
        let worker_stop = Arc::clone(&stop);
        let worker_generation = Arc::clone(&generation);
        let worker = thread::Builder::new().name("pcbcraft-live-mcp".to_owned()).spawn(move || {
            listen(listener, &worker_token, &worker_stop, &worker_generation, &send, &ctx, wait, timing_sink.as_ref());
            drop(send);
            ctx.request_repaint();
        })?;
        Ok(Self { port, token, requests, stop, generation, worker: worker.thread().clone(), _connection_file: None })
    }

    /// Start a new request generation, revoking every request that arrived before: the chat
    /// calls it when a reply starts, stops or the chat resets, so a request belonging to an
    /// earlier turn never runs in a later one, however it was delayed on its way.
    pub(super) fn next_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// The current request generation.
    pub(super) fn current(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Retain revocation identity for queued input even if a replacement listener reuses its port.
    pub(super) fn automation_owner(&self, chat: bool, generation: u64) -> crate::ui_automation::Owner {
        crate::ui_automation::Owner { port: self.port, generation, chat, stopped: self.stop.clone() }
    }

    /// The endpoint's port, for a bridge the app configures itself.
    pub(super) fn port(&self) -> u16 {
        self.port
    }

    /// The endpoint's credential, for a bridge the app configures itself. Never log it.
    pub(super) fn secret(&self) -> &str {
        self.token.secret()
    }

    /// Build a configuration for clients that accept an `mcpServers` object.
    pub(super) fn client_configuration(&self) -> String {
        let config = json!({
            "mcpServers": {
                "pcbcraft-live": {
                    "command": "pcbcraft-cli",
                    "args": ["mcp", "--connect", self.port.to_string(), "--wait", CLIENT_WAIT_S.to_string()],
                    "env": { (TOKEN_ENV): self.token.secret() }
                }
            }
        });
        format!("{config:#}")
    }

    /// Take at most one request for the editor thread to run. Expired requests are answered
    /// here and never reach the editor. Return an error if the listener has stopped so the
    /// window can clear its enabled state.
    pub(super) fn poll(&self) -> Result<Option<Request>, String> {
        if self.stop.load(Ordering::Acquire) {
            return Err("The local MCP connection stopped".to_owned());
        }
        let mut request = match self.requests.try_recv() {
            Ok(request) => request,
            Err(mpsc::TryRecvError::Empty) => return Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => return Err("The local MCP connection stopped".to_owned()),
        };
        request.mark_ui_taken();
        if !request.expired() && (!request.body.is_null() || request.generation() == self.current()) {
            if request.body.is_null()
                && let Some(body) = request.authority.admit_setup_upload()
            {
                request.body = body;
            }
            if !request.body.is_null() && !request.expired() {
                return Ok(Some(request));
            }
        }
        request.answer(Err(Failure::new(ErrorCode::Cancelled, "The live request expired or disconnected before the editor received it")));
        Ok(None)
    }
}

/// Blocking checks and the opt-in ticketed tool share one queue. A swap read owns
/// a separate queue and reply slot, including while cancellation is draining.
#[derive(Debug, Default)]
pub(super) struct RemoteCheck {
    queue: jobs::Queue<RemoteCheckJob>,
    request: Option<PendingCheck>,
    swap_queue: jobs::Queue<RemoteCheckJob>,
    swap_request: Option<PendingCheck>,
    ticketed: Option<design_check::TicketedCheck>,
    stale: std::collections::VecDeque<design_check::StaleTicket>,
}

impl RemoteCheck {
    /// Keep each worker's completion paired with its original requester.
    fn slot(&mut self, pool: WorkerPool) -> (&mut jobs::Queue<RemoteCheckJob>, &mut Option<PendingCheck>) {
        match pool {
            WorkerPool::Shared => (&mut self.queue, &mut self.request),
            WorkerPool::Swaps => (&mut self.swap_queue, &mut self.swap_request),
        }
    }

    #[cfg(test)]
    pub(super) fn idle(&self) -> bool {
        self.ticketed.is_none() && self.request.is_none() && !self.queue.busy() && self.swap_request.is_none() && !self.swap_queue.busy()
    }
}

#[derive(Debug)]
struct PendingCheck {
    request: Request,
    kind: CheckKind,
    chat: bool,
    port: u16,
}

impl PendingCheck {
    /// Retain the same deadline and endpoint/turn checks until the completed report is answered.
    fn valid(&self, live: Option<&LiveControl>, assistant: &crate::assistant::Assistant) -> bool {
        !self.request.expired()
            && if self.chat {
                assistant.turn_open() && assistant.generation() == Some(self.request.generation())
            } else {
                live.is_some_and(|live| !live.stop.load(Ordering::Acquire) && live.port() == self.port && live.current() == self.request.generation())
            }
    }
}

/// Adapt the engine's snapshot jobs to the native worker scheduler.
enum RemoteCheckJob {
    Design(Box<drc::CheckJob>),
    Reference(Box<reference_check::Job>),
    Models(Box<model_states::Job>),
    Swaps(Box<swap_proposal::Job>),
    RoutedImpedance(Box<impedance::RoutedImpedanceJob>),
}

enum RemoteCheckReport {
    Design(Box<drc::Report>),
    Reference(reference_check::Report),
    Models(model_states::Report),
    Swaps(Result<Value, CommandError>),
    RoutedImpedance(impedance::RoutedImpedanceReport),
}

impl RemoteCheckReport {
    /// Preserve each check's established reply, with the source from which it was computed.
    fn reply(self, source: &Source) -> Result<Value, Failure> {
        Ok(match self {
            Self::Design(report) => json!({"revision":source.revision(),"design_check":report.as_ref()}),
            Self::Reference(report) => report.reply(source),
            Self::Models(report) => report.reply(source),
            Self::Swaps(report) => report?,
            Self::RoutedImpedance(report) => report.reply(source),
        })
    }
}

impl Work for RemoteCheckJob {
    type Output = RemoteCheckReport;
    type Source = Source;

    /// Match the live admission slot with the corresponding process-wide worker permit.
    fn worker_pool(&self) -> WorkerPool {
        match self {
            Self::Design(_) | Self::Reference(_) | Self::Models(_) | Self::RoutedImpedance(_) => WorkerPool::Shared,
            Self::Swaps(_) => WorkerPool::Swaps,
        }
    }

    /// Each job exposes its snapshot authority to the queue.
    fn source(&self) -> &Source {
        match self {
            Self::Design(job) => Work::source(job.as_ref()),
            Self::Reference(job) => Work::source(job.as_ref()),
            Self::Models(job) => Work::source(job.as_ref()),
            Self::Swaps(job) => job.source(),
            Self::RoutedImpedance(job) => Work::source(job.as_ref()),
        }
    }

    /// Expose the active engine job's progress unchanged.
    fn progress(&self) -> Progress {
        match self {
            Self::Design(job) => Work::progress(job.as_ref()),
            Self::Reference(job) => Work::progress(job.as_ref()),
            Self::Models(job) => Work::progress(job.as_ref()),
            Self::Swaps(job) => job.progress(),
            Self::RoutedImpedance(job) => Work::progress(job.as_ref()),
        }
    }

    /// Advance incremental checks or run the native swap read with its own work limits.
    fn step(&mut self, budget: usize) -> bool {
        match self {
            Self::Design(job) => Work::step(job.as_mut(), budget),
            Self::Reference(job) => Work::step(job.as_mut(), budget),
            Self::Models(job) => Work::step(job.as_mut(), budget),
            Self::Swaps(job) => {
                job.run();
                true
            }
            Self::RoutedImpedance(job) => Work::step(job.as_mut(), budget),
        }
    }

    /// Preserve cancellation and worker failure separately from a completed report.
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        match self {
            Self::Design(job) => Work::take_output(job.as_mut()).map(|report| report.map(|report| RemoteCheckReport::Design(Box::new(report)))),
            Self::Reference(job) => Work::take_output(job.as_mut()).map(|report| report.map(RemoteCheckReport::Reference)),
            Self::Models(job) => Work::take_output(job.as_mut()).map(|report| report.map(RemoteCheckReport::Models)),
            Self::Swaps(job) => Ok(job.take_result().map(RemoteCheckReport::Swaps)),
            Self::RoutedImpedance(job) => Work::take_output(job.as_mut()).map(|report| report.map(RemoteCheckReport::RoutedImpedance)),
        }
    }

    /// Forward the engine token so long geometry and estimation passes observe cancellation.
    fn cancellation(&self) -> Option<Arc<AtomicBool>> {
        match self {
            Self::Design(job) => Work::cancellation(job.as_ref()),
            Self::Reference(job) => Work::cancellation(job.as_ref()),
            Self::Models(job) => Work::cancellation(job.as_ref()),
            Self::Swaps(job) => Some(job.cancellation()),
            Self::RoutedImpedance(job) => Work::cancellation(job.as_ref()),
        }
    }
}

/// One deferred read-only opt-in neutral fabrication export. Another deferred export is
/// refused while this slot is occupied, rather than queuing unbounded work.
#[derive(Debug, Default)]
pub(super) struct RemoteFabrication {
    queue: crate::board_drc::jobs::Queue<pcbcraft_engine::board::fabrication::FabricationExportJob>,
    request: Option<(Request, bool, u16)>,
}

pub(super) fn is_adoption(body: &Value) -> bool {
    use pcbcraft_engine::library::sources::{APPLY_ADOPTION, AVAILABLE_REVISIONS, PREVIEW_ADOPTION};
    body["method"] == "engine.execute" && matches!(body["params"]["command"].as_str(), Some(AVAILABLE_REVISIONS | APPLY_ADOPTION | PREVIEW_ADOPTION))
}

struct PendingAdoption {
    preparation: crate::adoption_work::Preparation,
    request: Request,
    chat: bool,
    endpoint: Option<Arc<AtomicBool>>,
}

#[derive(Default)]
pub(super) struct RemoteAdoption {
    pending: Option<PendingAdoption>,
    #[cfg(test)]
    reply_limit: Option<usize>,
}

impl RemoteAdoption {
    fn busy(&self) -> bool {
        self.pending.is_some()
    }

    fn reply_limit(&self) -> usize {
        #[cfg(test)]
        if let Some(limit) = self.reply_limit {
            return limit;
        }
        pcbcraft_mcp::live::MAX_REPLY_BYTES
    }
}

/// Pending desktop and MCP adoption use the same editor modal/file guard.
pub(crate) fn adoption_refusal(app: &mut PcbApp, ctx: &egui::Context, command: &str) -> Option<String> {
    (LiveEditor { app, ctx }).refusal(command)
}

impl std::fmt::Debug for RemoteAdoption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteAdoption").field("busy", &self.pending.is_some()).finish_non_exhaustive()
    }
}

/// Live requests whose `ui.screenshot` was accepted, waiting for the picture: the request,
/// whether it came from the Assistant's chat, the endpoint's port and the automation token.
#[derive(Debug, Default)]
pub(super) struct RemoteScreenshots(Vec<(Request, bool, u16, u64)>);

/// A held screenshot still waiting this close to its connection's deadline is answered with
/// why, since the endpoint closes an expired request's socket without a reply.
const SCREENSHOT_ANSWER_MARGIN: Duration = Duration::from_millis(150);

/// The automation token of an accepted `ui.screenshot`, whose request waits for the picture
/// rather than taking this pending reply.
fn screenshot_token(body: &Value, result: &Result<Value, Failure>) -> Option<u64> {
    if body["method"] != "engine.execute" || body["params"]["command"] != "ui.screenshot" {
        return None;
    }
    let result = result.as_ref().ok().filter(|result| result["state"] == "pending")?;
    result["screenshot"].as_u64()
}

/// Live library jobs sent with `wait: true` whose dispatch started a background worker, held until
/// the worker finishes (see [`LibraryWait`]).
#[derive(Debug, Default)]
pub(super) struct RemoteLibraryWaits(Vec<HeldLibraryWait>);

/// One held library job: the request, whether it came from the Assistant's chat, the endpoint's
/// port and the worker it waits for.
#[derive(Debug)]
pub(super) struct HeldLibraryWait {
    request: Request,
    chat: bool,
    port: u16,
    job: WaitedJob,
}

/// The background worker a held library request waits for, with what its answer needs.
#[derive(Debug)]
enum WaitedJob {
    /// A model import, by its ticket from `publisher.model_job`.
    ModelImport { ticket: u64 },
    /// A source read, by its ticket from `library_sources.running_read`, with the source ID and
    /// the successful dispatch reply that the answer extends.
    SourceRefresh { ticket: u64, source: String, reply: Value },
}

impl WaitedJob {
    /// The `no_reply` failure for a request answered before this job's outcome: it expired, its
    /// connection or chat turn ended, or it reached its reply time. The job carries on.
    fn unknown_outcome(&self) -> Failure {
        let wait = match self {
            Self::ModelImport { .. } => LibraryWait::ModelImport,
            Self::SourceRefresh { .. } => LibraryWait::SourceRefresh,
        };
        Failure::new(ErrorCode::NoReply, wait.unknown_outcome())
    }
}

/// A held library job still running this close to its connection's deadline is answered with
/// why, since the endpoint would otherwise close the request or answer that nothing changed.
const LIBRARY_WAIT_ANSWER_MARGIN: Duration = Duration::from_millis(500);

/// One deferred mutation shares the checker worker limit and retains an authenticated lease.
#[derive(Debug, Default)]
pub(super) struct RemoteCopper {
    queue: crate::board_drc::jobs::Queue<RemoteEditJob>,
    request: Option<(Request, bool, u16)>,
}

/// One pair preparation or read-only review retains the original endpoint identity and request lease.
#[derive(Debug, Default)]
pub(super) struct RemotePair {
    queue: jobs::Queue<RemotePairJob>,
    request: Option<(Request, Owner)>,
}

enum RemotePairJob {
    Edit(Box<nets::PairEditJob>),
    Proposal(Box<nets::PairProposalJob>),
}

enum PreparedRemotePair {
    Edit(Box<nets::PreparedPairEdit>),
    Proposal(Box<nets::PairProposal>),
}

impl jobs::Work for RemotePairJob {
    type Output = Result<PreparedRemotePair, CommandError>;
    type Source = nets::PairEditSource;
    #[cfg(any(target_arch = "wasm32", test))]
    const BROWSER_BATCH: usize = 8;

    fn source(&self) -> &Self::Source {
        match self {
            Self::Edit(job) => job.source(),
            Self::Proposal(job) => job.source(),
        }
    }

    fn progress(&self) -> Progress {
        match self {
            Self::Edit(job) => job.progress(),
            Self::Proposal(job) => job.progress(),
        }
    }

    fn step(&mut self, budget: usize) -> bool {
        match self {
            Self::Edit(job) => job.step(budget),
            Self::Proposal(job) => job.step(budget),
        }
    }

    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        Ok(match self {
            Self::Edit(job) => job.take_result().map(|edit| edit.map(|edit| PreparedRemotePair::Edit(Box::new(edit)))),
            Self::Proposal(job) => job.take_result().map(|proposal| proposal.map(|proposal| PreparedRemotePair::Proposal(Box::new(proposal)))),
        }
        .transpose())
    }
}

enum RemoteEditJob {
    Copper(Box<CopperEditJob>),
    Footprint(Box<FootprintRevisionJob>),
    MatchingGroup(Box<MatchingGroupEditJob>),
}

enum PreparedRemoteEdit {
    Copper(Box<PreparedCopperEdit>),
    Footprint(Box<PreparedFootprintRevision>),
    MatchingGroup(Box<PreparedMatchingGroupEdit>),
}

impl Work for RemoteEditJob {
    type Output = Result<PreparedRemoteEdit, CommandError>;
    type Source = Source;

    fn source(&self) -> &Source {
        match self {
            Self::Copper(job) => job.source(),
            Self::Footprint(job) => job.source(),
            Self::MatchingGroup(job) => job.source(),
        }
    }

    fn progress(&self) -> Progress {
        match self {
            Self::Copper(job) => job.progress(),
            Self::Footprint(job) => job.progress(),
            Self::MatchingGroup(job) => job.progress(),
        }
    }

    fn step(&mut self, budget: usize) -> bool {
        match self {
            Self::Copper(job) => job.step(budget),
            Self::Footprint(job) => job.step(budget),
            Self::MatchingGroup(job) => job.step(budget),
        }
    }

    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        Ok(match self {
            Self::Copper(job) => job.take_result().map(|edit| edit.map(|edit| PreparedRemoteEdit::Copper(Box::new(edit)))),
            Self::Footprint(job) => job.take_result().map(|edit| edit.map(|edit| PreparedRemoteEdit::Footprint(Box::new(edit)))),
            Self::MatchingGroup(job) => job.take_result().map(|edit| edit.map(|edit| PreparedRemoteEdit::MatchingGroup(Box::new(edit)))),
        }
        .transpose())
    }

    /// Copper edits share their own cancellation so a live cancel also stops indivisible work
    /// inside a step, such as a fan-out's zone fill; other edits cancel between steps.
    fn cancellation(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        match self {
            Self::Copper(job) => Some(job.cancellation()),
            Self::Footprint(_) | Self::MatchingGroup(_) => None,
        }
    }
}

impl PreparedRemoteEdit {
    /// Prepared footprint revisions always require a commit grant; copper preparation can return a
    /// report without publishing, and matching-group dry runs and equal updates publish nothing.
    fn is_effectful(&self) -> bool {
        match self {
            Self::Copper(edit) => edit.is_effectful(),
            Self::Footprint(_) => true,
            Self::MatchingGroup(edit) => edit.is_effectful(),
        }
    }

    /// Reply fields naming what a creating copper command adds once published (see
    /// [`PreparedCopperEdit::created_report`]); `None` for other edits.
    fn created_report(&self) -> Option<serde_json::Map<String, Value>> {
        match self {
            Self::Copper(edit) => edit.created_report(),
            Self::Footprint(_) | Self::MatchingGroup(_) => None,
        }
    }

    /// Publish the opaque engine edit and reuse the worker's via projection when requested.
    fn commit(self, session: &mut Session, inspect_via_array: bool) -> Result<(u64, Option<Value>), CommandError> {
        match self {
            Self::Copper(edit) if inspect_via_array => {
                let report = session.commit_copper_edit_with_via_inspection(*edit)?;
                Ok((session.revision(), Some(report)))
            }
            Self::Copper(edit) => {
                let board = edit.source().target().board;
                let loop_removal = edit.loop_removal().map(|report| report.report(board, edit.dry_run()));
                let (revision, report) = session.commit_copper_edit_with_report(*edit)?;
                let report = loop_removal.map(|loop_removal| json!({"revision":revision,"loop_removal":loop_removal})).or(report);
                Ok((revision, report))
            }
            Self::Footprint(edit) => session.commit_footprint_revision(*edit).map(|revision| (revision, None)),
            Self::MatchingGroup(edit) => session.commit_matching_group_edit(*edit),
        }
    }
}

/// Preserve the existing copper diagnostics and distinguish footprint and matching-group preparation.
fn edit_subject(command: &str) -> &'static str {
    if is_footprint_revision(command) {
        "Footprint revision"
    } else if matching_groups::is_edit(command) {
        "Matching group edit"
    } else {
        "Copper preparation"
    }
}

/// The edit named in request-level refusals: expiry, a busy worker and lost publication.
fn edit_request_subject(command: &str) -> &'static str {
    if matching_groups::is_edit(command) {
        "Matching group edit"
    } else if is_footprint_revision(command) {
        "Footprint revision"
    } else {
        "Copper edit"
    }
}

struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    /// Cancel any still-running background preparation on teardown without blocking the editor.
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

enum ProjectJob {
    Packages(PackageCompletionJob),
    Rebind(GroupRebindJob),
    NetClassBulk(NetClassBulkJob),
    PartGroupBulk(PartGroupBulkJob),
}

enum PreparedProjectEdit {
    Packages(Box<PreparedPackageCompletion>),
    Rebind(Box<PreparedGroupRebind>),
    NetClassBulk(Box<PreparedNetClassBulk>),
    PartGroupBulk(Box<PreparedPartGroupBulk>),
}

impl ProjectJob {
    fn source(&self) -> &ProjectEditSource {
        match self {
            Self::Packages(job) => job.source(),
            Self::Rebind(job) => job.source(),
            Self::NetClassBulk(job) => job.source(),
            Self::PartGroupBulk(job) => job.source(),
        }
    }

    fn run(self, cancel: &AtomicBool) -> Result<Option<PreparedProjectEdit>, CommandError> {
        Ok(match self {
            Self::Packages(job) => job.run_cancellable(cancel)?.map(|edit| PreparedProjectEdit::Packages(Box::new(edit))),
            Self::Rebind(job) => job.run_cancellable(cancel)?.map(|edit| PreparedProjectEdit::Rebind(Box::new(edit))),
            Self::NetClassBulk(job) => job.run_cancellable(cancel)?.map(|edit| PreparedProjectEdit::NetClassBulk(Box::new(edit))),
            Self::PartGroupBulk(job) => job.run_cancellable(cancel)?.map(|edit| PreparedProjectEdit::PartGroupBulk(Box::new(edit))),
        })
    }
}

/// Background preparation result: `None` when the worker observed cancellation.
type PackageCompletionOutcome = (Result<Option<PreparedProjectEdit>, CommandError>, u64, u64);

struct PendingPackageCompletion {
    source: ProjectEditSource,
    _cancel: CancelOnDrop,
    result: Receiver<PackageCompletionOutcome>,
    request: Request,
    chat: bool,
    port: u16,
}

/// One deferred package-completion preparation running off the editor thread so large schematics
/// do not stall the UI frame while planning or reconciling nets.
#[derive(Default)]
pub(super) struct RemotePackageCompletion {
    pending: Option<PendingPackageCompletion>,
    #[cfg(test)]
    reply_limit: Option<usize>,
}

impl std::fmt::Debug for RemotePackageCompletion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemotePackageCompletion").field("busy", &self.pending.is_some()).finish()
    }
}

impl RemotePackageCompletion {
    fn busy(&self) -> bool {
        self.pending.is_some()
    }

    fn reply_limit(&self) -> usize {
        #[cfg(test)]
        if let Some(limit) = self.reply_limit {
            return limit;
        }
        pcbcraft_mcp::live::MAX_REPLY_BYTES
    }
}

/// Background reusable-block result: `None` when the worker observed cancellation.
struct BlockResult {
    outcome: Result<Option<pcbcraft_engine::clipboard::blocks::PreparedBlock>, pcbcraft_engine::CommandError>,
    _upload: Option<Arc<SetupUploadPermit>>,
}

struct PendingBlock {
    source: pcbcraft_engine::clipboard::blocks::BlockSource,
    command: &'static str,
    _cancel: CancelOnDrop,
    result: Receiver<BlockResult>,
    request: Request,
    chat: bool,
    port: u16,
}

/// One deferred reusable-block capture or insert running off the editor thread so `.pcblock`
/// serialization, decoding, net isolation and validation do not stall UI frames.
#[derive(Default)]
pub(super) struct RemoteBlock {
    pending: Option<PendingBlock>,
    // Cancellation drops the request before the worker reaches its next checkpoint.
    worker: Option<thread::JoinHandle<()>>,
    #[cfg(test)]
    reply_limit: Option<usize>,
}

impl std::fmt::Debug for RemoteBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteBlock").field("busy", &self.busy()).finish()
    }
}

impl RemoteBlock {
    /// Whether the background reusable-block worker thread is still executing.
    fn worker_running(&self) -> bool {
        self.worker.as_ref().is_some_and(|worker| !worker.is_finished())
    }

    /// Whether a live MCP or Assistant reusable-block worker is currently preparing a result.
    fn busy(&self) -> bool {
        self.pending.is_some() || self.worker_running()
    }

    /// Maximum JSON reply size allowed for this worker (overridable in tests).
    fn reply_limit(&self) -> usize {
        #[cfg(test)]
        if let Some(limit) = self.reply_limit {
            return limit;
        }
        pcbcraft_mcp::live::MAX_REPLY_BYTES
    }
}

type NetlistComparisonOutcome = Result<Option<Value>, Failure>;

struct PendingNetlistComparison {
    source: pcbcraft_engine::netlist::NetlistComparisonSource,
    _cancel: CancelOnDrop,
    result: Receiver<NetlistComparisonOutcome>,
    request: Request,
    chat: bool,
    port: u16,
}

/// One deferred read-only netlist comparison running off the editor thread so multi-input and
/// full-tree comparisons do not stall the UI frame.
#[derive(Default)]
pub(super) struct RemoteNetlistComparison {
    pending: Option<PendingNetlistComparison>,
    // Cancellation drops the request before the worker reaches its next checkpoint.
    worker: Option<thread::JoinHandle<()>>,
    #[cfg(test)]
    reply_limit: Option<usize>,
}

impl std::fmt::Debug for RemoteNetlistComparison {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteNetlistComparison").field("busy", &self.busy()).finish()
    }
}

impl RemoteNetlistComparison {
    fn worker_running(&self) -> bool {
        self.worker.as_ref().is_some_and(|worker| !worker.is_finished())
    }

    fn busy(&self) -> bool {
        self.pending.is_some() || self.worker_running()
    }

    fn reply_limit(&self) -> usize {
        #[cfg(test)]
        if let Some(limit) = self.reply_limit {
            return limit;
        }
        pcbcraft_mcp::live::MAX_REPLY_BYTES
    }
}
impl std::fmt::Debug for Request {
    /// Diagnostic output omits request contents and response channels.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveRequest").field("generation", &self.generation).finish_non_exhaustive()
    }
}

/// Only exhausted worker capacity is a busy refusal; spawn and runtime failures remain unavailable.
pub(crate) fn snapshot_worker_failure(kind: Option<crate::board_drc::jobs::ScheduleFailure>, message: String) -> Failure {
    let code = match kind {
        Some(crate::board_drc::jobs::ScheduleFailure::Capacity) => ErrorCode::Busy,
        _ => ErrorCode::Unavailable,
    };
    Failure::new(code, message)
}

/// Why deferred work was dropped: the project changed under a still-valid request, or the
/// request was canceled, expired or lost its endpoint.
fn obsolete(valid: bool, message: &str, revision: u64) -> Failure {
    if valid {
        Failure::new(ErrorCode::StaleRevision, message).with_details(serde_json::Map::from_iter([("current_revision".into(), revision.into())]))
    } else {
        Failure::new(ErrorCode::Cancelled, message)
    }
}

/// Add the editor's `warnings` to a successful reply, after any it already has.
fn with_warnings(mut reply: Value, warnings: Vec<Value>) -> Value {
    if !warnings.is_empty() {
        match reply["warnings"].as_array_mut() {
            Some(list) => list.extend(warnings),
            None => reply["warnings"] = Value::Array(warnings),
        }
    }
    reply
}

impl PcbApp {
    /// Answer a dispatched request, or hold it: an accepted `ui.screenshot` until its picture is
    /// ready, and a started library job sent with `wait: true` until its worker finishes (see
    /// [`Self::poll_remote_library_waits`]). A library job that didn't start is answered at once.
    /// `chat`: the request came from the Assistant's chat.
    pub(super) fn answer_or_hold(&mut self, request: Request, result: Result<Value, Failure>, chat: bool) {
        // A started library job asked to wait is answered when its worker finishes; see
        // `poll_remote_library_waits`.
        let result = match result {
            Ok(reply) => match LibraryWait::requested(request.body()) {
                Some(wait) => match self.started_library_job(wait, reply) {
                    Ok(job) => {
                        let port = self.live_control.as_ref().map_or(0, LiveControl::port);
                        self.remote_library_waits.0.push(HeldLibraryWait { request, chat, port, job });
                        return;
                    }
                    Err(reply) => Ok(reply),
                },
                None => Ok(reply),
            },
            result => result,
        };
        match screenshot_token(request.body(), &result) {
            Some(token) => {
                request.with_timing(|timing| {
                    timing.screenshot_held_at = Some(Instant::now());
                });
                let port = self.live_control.as_ref().map_or(0, LiveControl::port);
                self.remote_screenshots.0.push((request, chat, port, token));
            }
            None => request.answer(result),
        }
    }

    /// Answer held screenshots whose picture is ready or failed. A request that expired, or
    /// whose endpoint or chat turn ended, is answered as cancelled and its picture discarded;
    /// one about to reach its connection's deadline is answered with why. Runs every frame, so
    /// a frame or encoding that arrives after its request was dropped is released at once
    /// rather than kept until the next screenshot.
    pub(super) fn poll_remote_screenshots(&mut self, ctx: &egui::Context) {
        self.poll_remote_screenshots_at(ctx, Instant::now());
    }

    /// [`Self::poll_remote_screenshots`] as of `now`, so expiry and the answer margin read one
    /// clock. Finished pictures are collected first, so one that is ready is delivered even
    /// inside the margin. A request that is still unfinished near its deadline is told the
    /// stage it reached: no frame yet (the window may be hidden) or still encoding (a smaller
    /// `max_side` encodes sooner).
    pub(super) fn poll_remote_screenshots_at(&mut self, ctx: &egui::Context, now: Instant) {
        let mut finished = self.automation_screenshots(ctx);
        let held = std::mem::take(&mut self.remote_screenshots.0);
        for (request, chat, port, token) in held {
            let valid = !request.expired_at(now)
                && if chat {
                    self.assistant.turn_open() && self.assistant.generation() == Some(request.generation())
                } else {
                    self.live_control.as_ref().is_some_and(|live| live.port() == port && live.current() == request.generation())
                };
            if !valid {
                self.automation_forget_screenshot(token);
                request.answer(Err(Failure::new(ErrorCode::Cancelled, "Screenshot request expired or its connection closed")));
            } else if let Some(index) = finished.iter().position(|(answered, _)| *answered == token) {
                let (_, result) = finished.swap_remove(index);
                request.with_timing(|timing| {
                    if let Some(held_at) = timing.screenshot_held_at.take() {
                        timing.editor.deferred_run_ns =
                            timing.editor.deferred_run_ns.saturating_add(duration_ns(now.saturating_duration_since(held_at)));
                    }
                });
                request.answer(result.map_err(Failure::from));
            } else if request.deadline.saturating_duration_since(now) <= SCREENSHOT_ANSWER_MARGIN {
                let why = if self.automation_screenshot_awaits_frame(token) {
                    "The window presented no frame within this connection's reply time; it may be hidden or covered"
                } else {
                    "The screenshot was not encoded within this connection's reply time; retry, or ask for a smaller max_side"
                };
                self.automation_forget_screenshot(token);
                request.answer(Err(Failure::new(ErrorCode::Unavailable, why)));
            } else {
                self.remote_screenshots.0.push((request, chat, port, token));
            }
        }
    }

    /// Answer held library jobs sent with `wait: true` once their worker has finished, with the
    /// reply [`Self::finished_library_job`] builds. A request that expired, or whose endpoint or
    /// chat turn ended, or that is still running near its connection's deadline, is answered
    /// `no_reply` with the job's message while the job carries on. Runs on painted and unpainted
    /// passes.
    ///
    /// A running publication is polled whether or not anything waits for it: a hidden window has
    /// no painted pass to finish it, and until it finishes `publication.busy` stays true, its
    /// notice isn't written and library commands are refused as busy. Source reads are finished
    /// by the unpainted pass's own `poll_library_sources`, and here as well while a refresh waits.
    pub(super) fn poll_remote_library_waits(&mut self, ctx: &egui::Context) {
        if self.library_editors.publisher.busy() {
            self.poll_library_publication(ctx);
        }
        if self.remote_library_waits.0.is_empty() {
            return;
        }
        self.poll_library_sources(ctx);
        let now = Instant::now();
        let held = std::mem::take(&mut self.remote_library_waits.0);
        for HeldLibraryWait { request, chat, port, job } in held {
            let valid = !request.expired_at(now)
                && if chat {
                    self.assistant.turn_open() && self.assistant.generation() == Some(request.generation())
                } else {
                    self.live_control.as_ref().is_some_and(|live| live.port() == port && live.current() == request.generation())
                };
            if !valid {
                request.answer(Err(job.unknown_outcome()));
                continue;
            }
            match self.finished_library_job(job) {
                Ok(outcome) => request.answer(outcome),
                Err(job) if request.deadline.saturating_duration_since(now) <= LIBRARY_WAIT_ANSWER_MARGIN => {
                    request.answer(Err(job.unknown_outcome()));
                }
                Err(job) => {
                    self.remote_library_waits.0.push(HeldLibraryWait { request, chat, port, job });
                    ctx.request_repaint_after(Duration::from_millis(50));
                }
            }
        }
    }

    /// The worker a waited library job's dispatch just started, or the dispatch reply back when
    /// none is running (nothing was started), so the request is answered at once.
    fn started_library_job(&self, wait: LibraryWait, reply: Value) -> Result<WaitedJob, Value> {
        match wait {
            LibraryWait::ModelImport => match self.library_editors.publisher.model_job {
                Some(ticket) => Ok(WaitedJob::ModelImport { ticket }),
                None => Err(reply),
            },
            LibraryWait::SourceRefresh => match self.library_sources.running_read() {
                Some((ticket, source)) => Ok(WaitedJob::SourceRefresh { ticket, source: source.to_owned(), reply }),
                None => Err(reply),
            },
        }
    }

    /// The answer to a held library job whose worker has finished, or the job back while it
    /// runs. A model import answers `{"model_import": {state: "saved", model: {source, library,
    /// id, revision, name, sha256, size_bytes}, notice}}` or its refusal or failure, and
    /// `no_reply` if it ended without an outcome. A refresh answers its dispatch reply plus
    /// `library_source` (see [`Self::refreshed_source`]) or the source's load error.
    fn finished_library_job(&mut self, job: WaitedJob) -> Result<Result<Value, Failure>, WaitedJob> {
        match job {
            WaitedJob::ModelImport { ticket } => {
                let publisher = &mut self.library_editors.publisher;
                if let Some((_, outcome)) = publisher.model_outcome.take_if(|(done, _)| *done == ticket) {
                    Ok(outcome.map(|import| json!({"model_import": import})).map_err(Failure::from))
                } else if publisher.model_job != Some(ticket) {
                    Ok(Err(Failure::new(ErrorCode::NoReply, "The model import finished without reporting a result; see library_editors.notice")))
                } else {
                    Err(WaitedJob::ModelImport { ticket })
                }
            }
            WaitedJob::SourceRefresh { ticket, source, mut reply } => {
                if self.library_sources.finished_reads() < ticket {
                    return Err(WaitedJob::SourceRefresh { ticket, source, reply });
                }
                // The outcome of this refresh's own read: another read of the source may have
                // started since and set its status to `Loading…`.
                let outcome = self.library_sources.read_outcome(ticket).cloned().unwrap_or_else(|| {
                    let status = self.library_sources.statuses.get(&source).cloned();
                    let catalog =
                        self.session.libraries().inspect().as_array().into_iter().flatten().find(|row| row["source"] == source.as_str()).cloned();
                    crate::native_sources::ReadOutcome { status, catalog }
                });
                Ok(Self::refreshed_source(&source, &outcome).map(|row| {
                    reply["library_source"] = row;
                    reply
                }))
            }
        }
    }

    /// The reply for the finished read of `source`, built only from what that read left
    /// (`outcome`): its name, counts and problems when it made the source available, otherwise
    /// its status (the load error, or why the result was discarded) as a failure.
    fn refreshed_source(source: &str, outcome: &crate::native_sources::ReadOutcome) -> Result<Value, Failure> {
        let status = outcome.status.as_deref();
        if status != Some("Available") {
            let why = status.map_or_else(
                || format!("Library source `{source}` was removed while it reloaded"),
                |status| format!("Library source `{source}` did not reload: {status}"),
            );
            return Err(Failure::new(ErrorCode::Unavailable, why));
        }
        let row = outcome
            .catalog
            .as_ref()
            .ok_or_else(|| Failure::new(ErrorCode::Unavailable, format!("Library source `{source}` is not in the catalog after reloading")))?;
        let count = |field: &str| row[field].as_u64().unwrap_or(0);
        Ok(json!({
            "source": source,
            "name": row["name"],
            "state": "available",
            "symbols": count("symbols"),
            "footprints": count("footprints"),
            "models": count("models"),
            "parts": count("parts"),
            "problems": row["problems"].as_array().map_or(0, Vec::len),
        }))
    }

    /// Recognize read-only checks and swap proposals that require snapshot workers.
    pub(super) fn defer_design_check(&mut self, _ctx: &egui::Context, body: &Value) -> bool {
        CheckKind::from_request(body).is_some()
    }

    /// Validate policy and version before capturing immutable check inputs and retaining the request.
    pub(super) fn start_remote_check(&mut self, ctx: &egui::Context, request: Request, chat: bool) {
        let timed = request.timing.is_some();
        let dispatch_start = timed.then(Instant::now);
        let Some(kind) = CheckKind::from_request(request.body()) else {
            if let Some(started) = dispatch_start {
                request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
            }
            request.answer(Err(Failure::new(ErrorCode::InvalidRequest, "Expected a deferred board check")));
            return;
        };
        let subject = kind.subject();
        if request.expired() {
            if let Some(started) = dispatch_start {
                request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
            }
            request.answer(Err(Failure::new(ErrorCode::Cancelled, format!("{subject} request expired"))));
            return;
        }
        let pool = kind.pool();
        if pool == WorkerPool::Shared {
            self.retire_check_ticket();
            if self.remote_check.ticketed.is_some() {
                request.answer(Err(pcbcraft_mcp::design_check::busy()));
                return;
            }
        }
        if self.remote_check.slot(pool).0.busy() {
            if let Some(started) = dispatch_start {
                request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
            }
            let message = match pool {
                WorkerPool::Shared => "A board check is already running; retry after it completes",
                WorkerPool::Swaps => "A swap proposal is already running; retry after it completes",
            };
            request.answer(Err(Failure::new(ErrorCode::Busy, message)));
            return;
        }
        let command = kind.command();
        if let Some(failure) = (LiveEditor { app: self, ctx }).refusal_failure(command) {
            if let Some(started) = dispatch_start {
                request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
            }
            request.answer(Err(failure));
            return;
        }
        let call = &request.body()["params"];
        if let Err(failure) = check_deferred_version(command, call) {
            if let Some(started) = dispatch_start {
                request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
            }
            request.answer(Err(failure));
            return;
        }
        if let Some(started) = dispatch_start {
            request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
        }
        let exec_start = timed.then(Instant::now);
        let job = kind.capture(&mut self.session, &call["params"]);
        if let Some(started) = exec_start {
            request.with_timing(|t| t.editor.execute_ns = t.editor.execute_ns.saturating_add(elapsed_ns(started)));
        }
        match job {
            Ok(job) => {
                let port = self.live_control.as_ref().map_or(0, LiveControl::port);
                debug_assert_eq!(pool, job.worker_pool());
                let (queue, pending) = self.remote_check.slot(pool);
                queue.submit(jobs::Request { id: 0, job });
                *pending = Some(PendingCheck { request, kind, chat, port });
                ctx.request_repaint();
            }
            Err(error) => request.answer(Err(error.into())),
        }
    }

    /// Retire expired/revoked/stale checks without blocking other MCP edits or window input.
    /// In particular, explicit fill invalidation can make a check stale even at the same revision.
    pub(super) fn poll_remote_check(&mut self, ctx: &egui::Context) {
        if !self.poll_check_ticket(ctx) {
            self.poll_read_slot(ctx, WorkerPool::Shared);
        }
        self.poll_read_slot(ctx, WorkerPool::Swaps);
    }

    /// Drain this slot even if its peer disconnected, independently of the other slot.
    fn poll_read_slot(&mut self, ctx: &egui::Context, pool: WorkerPool) {
        let (queue, request) = self.remote_check.slot(pool);
        if let Some(pending) = request.as_ref() {
            let valid = pending.valid(self.live_control.as_ref(), &self.assistant);
            // The captured source validates its board; MCP does not depend on the focused view.
            if !valid || !queue.authority_current(&self.session) {
                queue.cancel();
                if let Some(pending) = request.take() {
                    let subject = pending.kind.subject();
                    pending.request.answer(Err(obsolete(valid, &format!("{subject} canceled or request expired"), self.session.revision())));
                }
            }
        }
        if let Some(completion) = queue.poll()
            && let Some(pending) = request.take()
        {
            pending.request.with_timing(|t| {
                t.editor.deferred_queue_wait_ns = t.editor.deferred_queue_wait_ns.saturating_add(completion.queue_wait_ns);
                t.editor.deferred_run_ns = t.editor.deferred_run_ns.saturating_add(completion.run_ns);
            });
            let prep_start = pending.request.timing.is_some().then(Instant::now);
            let valid = pending.valid(self.live_control.as_ref(), &self.assistant);
            let subject = pending.kind.subject();
            let result = if !valid || !completion.source.is_current(&self.session) {
                Err(obsolete(valid, &format!("{subject} canceled or its source changed"), self.session.revision()))
            } else {
                completion.report.map_err(|message| snapshot_worker_failure(completion.schedule_failure, message)).and_then(|report| {
                    let report = report.ok_or_else(|| Failure::new(ErrorCode::Cancelled, format!("{subject} canceled")))?;
                    let is_routed_impedance = matches!(report, RemoteCheckReport::RoutedImpedance(_));
                    if let RemoteCheckReport::RoutedImpedance(ref routed) = report {
                        self.session.cache_routed_impedance_geometry(routed);
                    }
                    let reply = report.reply(&completion.source)?;
                    if is_routed_impedance && pcbcraft_mcp::live::check_reply_size(&reply).is_err() {
                        return Err(Failure::new(
                            ErrorCode::CapExceeded,
                            "The routed-net impedance report exceeds the 16 MiB live reply limit. Lower `limit` and page with `offset`.",
                        ));
                    }
                    Ok(reply)
                })
            };
            if let Some(started) = prep_start {
                pending.request.with_timing(|t| t.editor.serialize_ns = t.editor.serialize_ns.saturating_add(elapsed_ns(started)));
            }
            pending.request.answer(result);
        }
        if queue.busy() {
            ctx.request_repaint_after(Duration::from_millis(8));
        }
    }

    /// Offload opt-in neutral fabrication export so full-board net numbering and copper
    /// generation never block the editor thread; unchanged flag-off exports keep their path.
    pub(super) fn defer_fabrication(&self, body: &Value) -> bool {
        is_neutral_fabrication(body)
    }

    /// Validate parameters and editor policy, then capture an immutable board job off the editor.
    pub(super) fn start_remote_fabrication(&mut self, ctx: &egui::Context, request: Request, chat: bool) {
        use pcbcraft_mcp::live::Editor as _;
        if request.expired() {
            request.answer(Err(Failure::new(ErrorCode::Cancelled, "Fabrication export request expired")));
            return;
        }
        if self.remote_fabrication.queue.busy() {
            request.answer(Err(Failure::new(ErrorCode::Busy, "A fabrication export is already running; retry after it completes")));
            return;
        }
        if let Some(failure) = (LiveEditor { app: self, ctx }).refusal_failure(pcbcraft_engine::EXPORT_FABRICATION) {
            request.answer(Err(failure));
            return;
        }
        if let Err(failure) = check_deferred_version(pcbcraft_engine::EXPORT_FABRICATION, &request.body()["params"]) {
            request.answer(Err(failure));
            return;
        }
        let params = &request.body()["params"]["params"];
        match self.session.prepare_fabrication_export(params) {
            Ok(job) => {
                let port = self.live_control.as_ref().map_or(0, LiveControl::port);
                self.remote_fabrication.queue.submit(crate::board_drc::jobs::Request { id: 0, job });
                self.remote_fabrication.request = Some((request, chat, port));
                ctx.request_repaint();
            }
            Err(error) => request.answer(Err(error.into())),
        }
    }

    /// Retire expired, revoked or stale fabrication exports without blocking edits or window input.
    pub(super) fn poll_remote_fabrication(&mut self, ctx: &egui::Context) {
        let valid = self.remote_fabrication.request.as_ref().is_some_and(|(request, chat, port)| {
            !request.expired()
                && if *chat {
                    self.assistant.turn_open() && self.assistant.generation() == Some(request.generation())
                } else {
                    self.live_control.as_ref().is_some_and(|live| live.port() == *port && live.current() == request.generation())
                }
        });
        if !valid || !self.remote_fabrication.queue.authority_current(&self.session) {
            self.remote_fabrication.queue.cancel();
            if let Some((request, _, _)) = self.remote_fabrication.request.take() {
                request.answer(Err(obsolete(valid, "Fabrication export canceled or request expired", self.session.revision())));
            }
        }
        if let Some(completion) = self.remote_fabrication.queue.poll()
            && let Some((request, _, _)) = self.remote_fabrication.request.take()
        {
            let result = if !completion.source.is_current(&self.session) {
                Err(Failure::new(ErrorCode::StaleRevision, "Project changed during fabrication export; retry against the current revision")
                    .with_details(serde_json::Map::from_iter([("current_revision".into(), self.session.revision().into())])))
            } else {
                completion.report.map_err(|message| snapshot_worker_failure(completion.schedule_failure, message)).and_then(|report| match report {
                    Some(Ok(fabrication)) => Ok(wrap_fabrication_result(completion.source.revision(), fabrication)),
                    Some(Err(error)) => Err(error.into()),
                    None => Err(Failure::new(ErrorCode::Cancelled, "Fabrication export canceled")),
                })
            };
            request.answer(result);
        }
        if self.remote_fabrication.queue.busy() {
            ctx.request_repaint_after(Duration::from_millis(8));
        }
    }

    /// Use the bounded worker for prepared copper edits, footprint revisions and matching-group
    /// edits (dry runs included). Without a board a matching-group edit has no board document to
    /// measure, so it runs at once. Parameter and policy checks remain shared.
    pub(super) fn defer_copper(&self, body: &Value) -> bool {
        is_copper_job(body) && !self.edits_schematic_groups(body)
    }

    /// Whether the request edits a matching group of a project without a board. Such an edit has
    /// no board to capture for the worker, so it runs in the frame that receives it, after
    /// [`Request::dispatch`] has obtained its commit grant.
    fn edits_schematic_groups(&self, body: &Value) -> bool {
        body["method"] == "engine.execute"
            && body["params"]["command"].as_str().is_some_and(matching_groups::is_edit)
            && self.session.project().is_some_and(|project| project.board_target().is_none())
    }

    /// Bulk arrays with the default response need via inspection from the worker's contacts.
    fn inspect_via_array(command: &str, request: &Request) -> bool {
        command == pcbcraft_engine::ADD_VIA_ARRAY
            && request.body().get("params").and_then(|params| params.get("inspect")).and_then(Value::as_bool) != Some(false)
    }

    /// Capture a read-only preparation job after policy checks, without executing a mutation.
    pub(super) fn start_remote_copper(&mut self, ctx: &egui::Context, mut request: Request, chat: bool) {
        let timed = request.timing.is_some();
        let dispatch_start = timed.then(Instant::now);
        let command = request.body()["params"]["command"].as_str().unwrap_or_default().to_owned();
        if request.expired() {
            if let Some(started) = dispatch_start {
                request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
            }
            let subject = edit_request_subject(&command);
            request.answer(Err(Failure::new(ErrorCode::Cancelled, format!("{subject} request expired or disconnected"))));
            return;
        }
        if self.remote_copper.queue.busy() {
            if let Some(started) = dispatch_start {
                request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
            }
            let subject = if is_footprint_revision(&command) || matching_groups::is_edit(&command) { "An edit" } else { "A copper edit" };
            request.answer(Err(Failure::new(ErrorCode::Busy, format!("{subject} is already preparing; retry after it completes"))));
            return;
        }
        if let Some(failure) = (LiveEditor { app: self, ctx }).refusal_failure(&command) {
            if let Some(started) = dispatch_start {
                request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
            }
            request.answer(Err(failure));
            return;
        }
        if let Err(failure) = check_deferred_version(&command, &request.body()["params"]) {
            if let Some(started) = dispatch_start {
                request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
            }
            request.answer(Err(failure));
            return;
        }
        if let Some(started) = dispatch_start {
            request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
        }
        let exec_start = timed.then(Instant::now);
        let job = if is_footprint_revision(&command) {
            self.session.prepare_footprint_revisions(&command, &request.body()["params"]["params"]).map(|job| RemoteEditJob::Footprint(Box::new(job)))
        } else if matching_groups::is_edit(&command) {
            self.session
                .prepare_matching_group_edit(&command, &request.body()["params"]["params"])
                .map(|job| RemoteEditJob::MatchingGroup(Box::new(job)))
        } else {
            let prepared = if command == pcbcraft_engine::MERGE_TRACKS {
                let params = request.take_command_params();
                self.session.prepare_copper_edit_owned(&command, params)
            } else {
                self.session.prepare_copper_edit(&command, &request.body()["params"]["params"])
            };
            prepared.map(|job| {
                let job = if Self::inspect_via_array(&command, &request) { job.with_via_inspection() } else { job };
                RemoteEditJob::Copper(Box::new(job))
            })
        };
        if let Some(started) = exec_start {
            request.with_timing(|t| t.editor.execute_ns = t.editor.execute_ns.saturating_add(elapsed_ns(started)));
        }
        match job {
            Ok(job) => {
                let port = self.live_control.as_ref().map_or(0, LiveControl::port);
                self.remote_copper.queue.submit(crate::board_drc::jobs::Request { id: 0, job });
                self.remote_copper.request = Some((request, chat, port));
                ctx.request_repaint();
            }
            Err(error) => request.answer(Err(error.into())),
        }
    }

    /// Recheck endpoint, turn, modal and snapshot authority immediately before the shared atomic
    /// transaction. Failed, canceled or obsolete work returns an error without partial state;
    /// engine refusals retain their code across the worker boundary.
    pub(super) fn poll_remote_copper(&mut self, ctx: &egui::Context) {
        let valid = self.remote_copper.request.as_ref().is_some_and(|(request, chat, port)| {
            !request.expired()
                && if *chat {
                    self.assistant.turn_open() && self.assistant.generation() == Some(request.generation())
                } else {
                    self.live_control.as_ref().is_some_and(|live| live.port() == *port && live.current() == request.generation())
                }
        });
        if !valid || !self.remote_copper.queue.authority_current(&self.session) {
            self.remote_copper.queue.cancel();
            if let Some((request, _, _)) = self.remote_copper.request.take() {
                let subject = edit_subject(request.body()["params"]["command"].as_str().unwrap_or_default());
                request.answer(Err(obsolete(valid, &format!("{subject} canceled, disconnected or stale"), self.session.revision())));
            }
        }
        if let Some(completion) = self.remote_copper.queue.poll()
            && let Some((mut request, chat, _)) = self.remote_copper.request.take()
        {
            let timed = request.timing.is_some();
            request.with_timing(|t| {
                t.editor.deferred_queue_wait_ns = t.editor.deferred_queue_wait_ns.saturating_add(completion.queue_wait_ns);
                t.editor.deferred_run_ns = t.editor.deferred_run_ns.saturating_add(completion.run_ns);
            });
            let revision = self.session.revision();
            let command = request.body()["params"]["command"].as_str().unwrap_or_default();
            let refusal = (LiveEditor { app: self, ctx }).refusal_failure(command);
            let subject = edit_subject(command);
            let obsolete_message = || format!("{subject} canceled or project changed");
            let result = if request.expired() {
                Err(Failure::new(ErrorCode::Cancelled, obsolete_message()))
            } else if !completion.source.is_current(&self.session) {
                Err(Failure::new(ErrorCode::StaleRevision, obsolete_message())
                    .with_details(serde_json::Map::from_iter([("current_revision".into(), revision.into())])))
            } else if let Some(failure) = refusal {
                Err(failure)
            } else {
                completion.report.map_err(|message| snapshot_worker_failure(completion.schedule_failure, message)).and_then(|edit| {
                    let edit = edit.ok_or_else(|| Failure::new(ErrorCode::Cancelled, format!("{subject} canceled")))??;
                    if edit.is_effectful() && !request.authority.grant_commit(request.deadline) {
                        let subject = edit_request_subject(command);
                        return Err(Failure::new(ErrorCode::Cancelled, format!("{subject} request expired or disconnected before publication")));
                    }
                    let created = edit.created_report();
                    let commit_start = timed.then(Instant::now);
                    let (revision, report) = edit.commit(&mut self.session, Self::inspect_via_array(command, &request))?;
                    if let Some(started) = commit_start {
                        request.with_timing(|t| t.editor.execute_ns = t.editor.execute_ns.saturating_add(elapsed_ns(started)));
                    }
                    let mut reply = if let Some(report) = report {
                        report
                    } else if request.body()["params"]["inspect"].as_bool() == Some(false) {
                        json!({"revision":revision})
                    } else {
                        let inspect_start = timed.then(Instant::now);
                        let inspected = self.session.inspect();
                        if let Some(started) = inspect_start {
                            request
                                .with_timing(|t| t.editor.post_edit_inspect_ns = t.editor.post_edit_inspect_ns.saturating_add(elapsed_ns(started)));
                        }
                        inspected
                    };
                    if let (Some(created), Some(fields)) = (created, reply.as_object_mut()) {
                        fields.extend(created);
                    }
                    Ok(reply)
                })
            };
            if self.session.revision() != revision {
                self.views.sync(&self.session);
                let title = pcbcraft_engine::command(command).map_or("Edit", |c| c.title);
                self.message = None;
                self.file_notice = Some(format!("{title} {}", if chat { "by the Assistant" } else { "through MCP" }));
                if chat {
                    self.assistant.note(format!("Edited: {title}. Undo reverts it."));
                }
                self.repaint_editors(ctx);
                request.warn(self.session.model_notices());
            }
            request.answer(result);
        }
        if self.remote_copper.queue.busy() {
            ctx.request_repaint_after(Duration::from_millis(8));
        }
    }

    /// Pair edits, previews and name-based reviews must not walk graphs or drain Save inline.
    pub(super) fn defer_pair(&self, body: &Value) -> bool {
        is_pair_job(body)
    }

    /// Capture the same stop flag used for ordinary queued UI input, not just the port number.
    fn pair_owner(&self, chat: bool, generation: u64) -> Option<Owner> {
        if chat {
            if !self.assistant.turn_open() || self.assistant.generation() != Some(generation) {
                return None;
            }
            self.assistant.automation_owner(generation)
        } else {
            let live = self.live_control.as_ref()?;
            (live.current() == generation).then(|| live.automation_owner(false, generation))
        }
    }

    /// Reject endpoint replacement, turn rollover and peer expiration even after a job completed.
    fn pair_lease_current(&self, request: &Request, owner: &Owner) -> bool {
        self.pair_owner(owner.chat, request.generation()).is_some_and(|current| Arc::ptr_eq(&current.stopped, &owner.stopped))
            && !owner.stopped.load(Ordering::Acquire)
            && !request.expired()
    }

    /// Run policy and version checks before retaining a snapshot; never execute the edit here.
    pub(super) fn start_remote_pair(&mut self, ctx: &egui::Context, request: Request, chat: bool) {
        let timed = request.timing.is_some();
        let dispatch_start = timed.then(Instant::now);
        let Some(owner) = self.pair_owner(chat, request.generation()).filter(|owner| self.pair_lease_current(&request, owner)) else {
            if let Some(started) = dispatch_start {
                request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
            }
            request.answer(Err(Failure::new(ErrorCode::Cancelled, "Pair request expired or lost its endpoint")));
            return;
        };
        let command = request.body()["params"]["command"].as_str().unwrap_or_default();
        let precheck = if let Some(failure) = (LiveEditor { app: self, ctx }).refusal_failure(command) {
            Err(failure)
        } else if let Err(failure) = check_deferred_version(command, &request.body()["params"]) {
            Err(failure)
        } else if self.remote_pair.queue.busy() {
            Err(Failure::new(ErrorCode::Busy, "A pair request is already preparing; retry after it completes"))
        } else {
            Ok(())
        };
        if let Some(started) = dispatch_start {
            request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
        }
        let result = precheck.and_then(|()| {
            let exec_start = timed.then(Instant::now);
            let prepared = if command == nets::PROPOSE_PAIRS {
                self.session
                    .prepare_pair_proposal(&request.body()["params"]["params"])
                    .map(|job| RemotePairJob::Proposal(Box::new(job)))
                    .map_err(Failure::from)
            } else {
                self.session
                    .prepare_pair_edit(command, &request.body()["params"]["params"])
                    .map(|job| RemotePairJob::Edit(Box::new(job)))
                    .map_err(Failure::from)
            };
            if let Some(started) = exec_start {
                request.with_timing(|t| t.editor.execute_ns = t.editor.execute_ns.saturating_add(elapsed_ns(started)));
            }
            prepared
        });
        match result {
            Ok(job) => {
                self.remote_pair.queue.submit(jobs::Request { id: 0, job });
                self.remote_pair.request = Some((request, owner));
                ctx.request_repaint();
            }
            Err(failure) => request.answer(Err(failure)),
        }
    }

    /// Retire obsolete work before polling and arbitrate any publication against the live peer.
    pub(super) fn poll_remote_pair(&mut self, ctx: &egui::Context) {
        self.poll_remote_pair_with_boundary(ctx, |_| {});
    }

    /// The boundary hook lets tests deterministically schedule transport cancellation after the
    /// final lease read. The grant itself still decides which side wins.
    fn poll_remote_pair_with_boundary(&mut self, ctx: &egui::Context, before_commit: impl FnOnce(&RequestAuthority)) {
        const OBSOLETE: &str = "Pair preparation canceled, disconnected or project changed";
        let valid = self.remote_pair.request.as_ref().is_some_and(|(request, owner)| self.pair_lease_current(request, owner));
        if !valid || !self.remote_pair.queue.source().is_some_and(|source| source.is_current(&self.session)) {
            self.remote_pair.queue.cancel();
            if let Some((request, _)) = self.remote_pair.request.take() {
                request.answer(Err(obsolete(valid, OBSOLETE, self.session.revision())));
            }
        }
        if let Some(completion) = self.remote_pair.queue.poll()
            && let Some((request, owner)) = self.remote_pair.request.take()
        {
            let timed = request.timing.is_some();
            request.with_timing(|t| {
                t.editor.deferred_queue_wait_ns = t.editor.deferred_queue_wait_ns.saturating_add(completion.queue_wait_ns);
                t.editor.deferred_run_ns = t.editor.deferred_run_ns.saturating_add(completion.run_ns);
            });
            let revision = self.session.revision();
            let command = request.body()["params"]["command"].as_str().unwrap_or_default();
            let result = if let Some(failure) = (LiveEditor { app: self, ctx }).refusal_failure(command) {
                Err(failure)
            } else if !completion.source.is_current(&self.session) {
                Err(obsolete(self.pair_lease_current(&request, &owner), OBSOLETE, revision))
            } else {
                completion.report.map_err(|message| snapshot_worker_failure(completion.schedule_failure, message)).and_then(|prepared| {
                    let prepared = prepared.ok_or_else(|| Failure::new(ErrorCode::Cancelled, OBSOLETE))??;
                    let inspect = request.body()["params"]["inspect"].as_bool() != Some(false);
                    if !self.pair_lease_current(&request, &owner) {
                        return Err(Failure::new(ErrorCode::Cancelled, OBSOLETE));
                    }
                    match prepared {
                        PreparedRemotePair::Edit(edit) => {
                            if edit.is_effectful() {
                                before_commit(&request.authority);
                                if !request.authority.grant_commit(request.deadline) {
                                    return Err(Failure::new(ErrorCode::Cancelled, OBSOLETE));
                                }
                            }
                            // Refuse a reply the transport cannot carry before the edit is published.
                            if timed {
                                let commit_start = Instant::now();
                                let mut inspect_ns: u64 = 0;
                                let mut size_ns: u64 = 0;
                                let reply = self.session.complete_pair_edit_with_reply_check_and_inspector(
                                    *edit,
                                    inspect,
                                    |value| {
                                        let size_start = Instant::now();
                                        let checked = check_pair_reply_size(value);
                                        size_ns = size_ns.saturating_add(elapsed_ns(size_start));
                                        checked
                                    },
                                    |session| {
                                        let inspect_start = Instant::now();
                                        let inspected = session.inspect();
                                        inspect_ns = inspect_ns.saturating_add(elapsed_ns(inspect_start));
                                        inspected
                                    },
                                );
                                let wall_ns = elapsed_ns(commit_start);
                                request.with_timing(|t| {
                                    t.editor.execute_ns =
                                        t.editor.execute_ns.saturating_add(wall_ns.saturating_sub(inspect_ns.saturating_add(size_ns)));
                                    t.editor.post_edit_inspect_ns = t.editor.post_edit_inspect_ns.saturating_add(inspect_ns);
                                    t.editor.reply_size_check_ns = t.editor.reply_size_check_ns.saturating_add(size_ns);
                                });
                                reply
                            } else {
                                self.session.complete_pair_edit_with_reply_check(*edit, inspect, check_pair_reply_size)
                            }
                        }
                        PreparedRemotePair::Proposal(proposal) => Ok(json!({"revision":revision, "pair_proposal":*proposal})),
                    }
                })
            };
            if revision != self.session.revision() {
                self.views.sync(&self.session);
                let title = pcbcraft_engine::command(command).map_or("Edit", |c| c.title);
                self.message = None;
                self.file_notice = Some(format!("{title} {}", if owner.chat { "by the Assistant" } else { "through MCP" }));
                if owner.chat {
                    self.assistant.note(format!("Edited: {title}. Undo reverts it."));
                }
                self.repaint_editors(ctx);
            }
            request.answer(result);
        }
        if self.remote_pair.queue.busy() {
            ctx.request_repaint_after(Duration::from_millis(8));
        }
    }

    /// Project-wide mutation jobs share one worker slot, independent of board availability.
    pub(super) fn defer_package_completion(&self, body: &Value) -> bool {
        is_package_completion(body)
    }

    /// Validate policy, version, scope and revision on the editor thread, then move planning and
    /// net reconciliation onto a background worker without mutating session state.
    pub(super) fn start_remote_package_completion(&mut self, ctx: &egui::Context, request: Request, chat: bool) {
        let timed = request.timing.is_some();
        let dispatch_start = timed.then(Instant::now);
        if request.expired() {
            if let Some(started) = dispatch_start {
                request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
            }
            request.answer(Err(Failure::new(ErrorCode::Cancelled, "Project edit request expired or disconnected")));
            return;
        }
        if self.remote_package_completion.busy() {
            if let Some(started) = dispatch_start {
                request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
            }
            request.answer(Err(Failure::new(ErrorCode::Busy, "A project edit is already preparing; retry after it completes")));
            return;
        }
        let command = request.body()["params"]["command"].as_str().unwrap_or_default();
        if let Some(failure) = (LiveEditor { app: self, ctx }).refusal_failure(command) {
            if let Some(started) = dispatch_start {
                request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
            }
            request.answer(Err(failure));
            return;
        }
        if let Err(failure) = check_deferred_version(command, &request.body()["params"]) {
            if let Some(started) = dispatch_start {
                request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
            }
            request.answer(Err(failure));
            return;
        }
        if let Some(started) = dispatch_start {
            request.with_timing(|t| t.editor.editor_dispatch_ns = t.editor.editor_dispatch_ns.saturating_add(elapsed_ns(started)));
        }
        let exec_start = timed.then(Instant::now);
        let params = &request.body()["params"]["params"];
        let job = match command {
            part_groups::REMOVE => self.session.prepare_group_rebind(params).map(ProjectJob::Rebind),
            nets::SET_CLASSES_BULK => self.session.prepare_net_class_bulk(params).map(ProjectJob::NetClassBulk),
            part_groups::SET_GROUPS_BULK => self.session.prepare_part_group_bulk(params).map(ProjectJob::PartGroupBulk),
            _ => self.session.prepare_package_completion(params).map(ProjectJob::Packages),
        };
        if let Some(started) = exec_start {
            request.with_timing(|t| t.editor.execute_ns = t.editor.execute_ns.saturating_add(elapsed_ns(started)));
        }
        match job {
            Ok(job) => {
                let source = job.source().clone();
                let cancel = Arc::new(AtomicBool::new(false));
                let worker_cancel = Arc::clone(&cancel);
                let worker_ctx = ctx.clone();
                let (tx, result) = mpsc::sync_channel(1);
                let queued_at = timed.then(Instant::now);
                match thread::Builder::new().name("pcbcraft-project-edit".to_owned()).spawn(move || {
                    let (queue_wait_ns, run_start) = match queued_at {
                        Some(queued) => {
                            let started = Instant::now();
                            (duration_ns(started.saturating_duration_since(queued)), Some(started))
                        }
                        None => (0, None),
                    };
                    let outcome = job.run(&worker_cancel);
                    let run_ns = run_start.map_or(0, elapsed_ns);
                    let _ = tx.try_send((outcome, queue_wait_ns, run_ns));
                    worker_ctx.request_repaint();
                }) {
                    Ok(_) => {
                        let port = self.live_control.as_ref().map_or(0, LiveControl::port);
                        self.remote_package_completion.pending =
                            Some(PendingPackageCompletion { source, _cancel: CancelOnDrop(cancel), result, request, chat, port });
                        ctx.request_repaint();
                    }
                    Err(error) => {
                        request.answer(Err(Failure::new(ErrorCode::Unavailable, format!("Could not start project edit worker: {error}"))));
                    }
                }
            }
            Err(error) => request.answer(Err(error.into())),
        }
    }

    /// Recheck endpoint, turn, modal, snapshot currency, reply size and commit grant immediately
    /// before atomic publication. Refused, oversized, stale or canceled runs never alter history.
    pub(super) fn poll_remote_package_completion(&mut self, ctx: &egui::Context) {
        let Some((valid, current)) = self.remote_package_completion.pending.as_ref().map(|pending| {
            let valid = !pending.request.expired()
                && if pending.chat {
                    self.assistant.turn_open() && self.assistant.generation() == Some(pending.request.generation())
                } else {
                    self.live_control.as_ref().is_some_and(|live| live.port() == pending.port && live.current() == pending.request.generation())
                };
            (valid, pending.source.is_current(&self.session))
        }) else {
            return;
        };
        if !valid || !current {
            if let Some(pending) = self.remote_package_completion.pending.take() {
                let PendingPackageCompletion { request, .. } = pending;
                request.answer(Err(obsolete(valid, "Project edit canceled, disconnected or stale", self.session.revision())));
            }
            return;
        }
        let outcome = match self.remote_package_completion.pending.as_ref().map(|pending| pending.result.try_recv()) {
            Some(Ok(outcome)) => Ok(outcome),
            Some(Err(mpsc::TryRecvError::Empty)) => {
                ctx.request_repaint_after(Duration::from_millis(8));
                return;
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => Err(Failure::new(ErrorCode::Unavailable, "Project edit worker stopped before completing")),
            None => return,
        };
        let Some(PendingPackageCompletion { source, request, chat, .. }) = self.remote_package_completion.pending.take() else {
            return;
        };
        let timed = request.timing.is_some();
        let outcome = match outcome {
            Ok((worker_result, queue_wait_ns, run_ns)) => {
                request.with_timing(|t| {
                    t.editor.deferred_queue_wait_ns = t.editor.deferred_queue_wait_ns.saturating_add(queue_wait_ns);
                    t.editor.deferred_run_ns = t.editor.deferred_run_ns.saturating_add(run_ns);
                });
                Ok(worker_result)
            }
            Err(error) => Err(error),
        };
        let revision = self.session.revision();
        let command = request.body()["params"]["command"].as_str().unwrap_or_default();
        let refusal = (LiveEditor { app: self, ctx }).refusal_failure(command);
        let reply_limit = self.remote_package_completion.reply_limit();
        let result = if request.expired() {
            Err(Failure::new(ErrorCode::Cancelled, "Project edit canceled, disconnected or stale"))
        } else if !source.is_current(&self.session) {
            Err(Failure::new(ErrorCode::StaleRevision, "Project edit canceled, disconnected or stale")
                .with_details(serde_json::Map::from_iter([("current_revision".into(), revision.into())])))
        } else if let Some(failure) = refusal {
            Err(failure)
        } else {
            outcome.and_then(|worker_result| {
                let prepared = worker_result.map_err(Failure::from)?.ok_or_else(|| Failure::new(ErrorCode::Cancelled, "Project edit canceled"))?;
                let check_preview = |preview: &Value| {
                    let size_start = timed.then(Instant::now);
                    let checked = pcbcraft_mcp::live::check_assignment_preview_reply_size_limit(preview, reply_limit);
                    if let Some(started) = size_start {
                        let size_ns = elapsed_ns(started);
                        request.with_timing(|t| t.editor.reply_size_check_ns = t.editor.reply_size_check_ns.saturating_add(size_ns));
                    }
                    checked
                };
                let effectful = match &prepared {
                    PreparedProjectEdit::Packages(edit) => {
                        let size_start = timed.then(Instant::now);
                        let checked = pcbcraft_mcp::live::check_package_completion_reply_size_limit(
                            request.body(),
                            edit.report(),
                            edit.is_effectful(),
                            reply_limit,
                        );
                        if let Some(started) = size_start {
                            request.with_timing(|t| t.editor.reply_size_check_ns = t.editor.reply_size_check_ns.saturating_add(elapsed_ns(started)));
                        }
                        checked?;
                        edit.is_effectful()
                    }
                    PreparedProjectEdit::Rebind(_) => true,
                    PreparedProjectEdit::NetClassBulk(edit) => {
                        if let Some(preview) = edit.preview() {
                            check_preview(preview)?;
                        }
                        edit.is_effectful()
                    }
                    PreparedProjectEdit::PartGroupBulk(edit) => {
                        if let Some(preview) = edit.preview() {
                            check_preview(preview)?;
                        }
                        edit.is_effectful()
                    }
                };
                if effectful && !request.authority.grant_commit(request.deadline) {
                    return Err(Failure::new(ErrorCode::Cancelled, "Project edit request expired or disconnected before publication"));
                }
                // Package completion and bulk assignment previews answer with their own report
                // (`Some`); a rebind, bulk edit or bulk no-op answers with its revision or with
                // post-edit inspection (`None`).
                let commit_start = timed.then(Instant::now);
                let committed = match prepared {
                    PreparedProjectEdit::Packages(edit) => self.session.commit_package_completion(*edit).map(Some).map_err(Failure::from),
                    PreparedProjectEdit::Rebind(edit) => self.session.commit_group_rebind(*edit).map(|_| None).map_err(Failure::from),
                    PreparedProjectEdit::NetClassBulk(edit) => self.session.commit_net_class_bulk(*edit).map_err(Failure::from),
                    PreparedProjectEdit::PartGroupBulk(edit) => self.session.commit_part_group_bulk(*edit).map_err(Failure::from),
                };
                if let Some(started) = commit_start {
                    request.with_timing(|t| t.editor.execute_ns = t.editor.execute_ns.saturating_add(elapsed_ns(started)));
                }
                if let Some(reply) = committed? {
                    return Ok(reply);
                }
                if request.body()["params"]["inspect"].as_bool() == Some(false) {
                    return Ok(json!({"revision":self.session.revision()}));
                }
                // Default inspection is post-edit inspection, timed apart from the commit.
                let inspect_start = timed.then(Instant::now);
                let inspected = self.session.inspect();
                if let Some(started) = inspect_start {
                    request.with_timing(|t| t.editor.post_edit_inspect_ns = t.editor.post_edit_inspect_ns.saturating_add(elapsed_ns(started)));
                }
                Ok(inspected)
            })
        };
        if self.session.revision() != revision {
            self.views.sync(&self.session);
            let title = pcbcraft_engine::command(command).map_or("Edit", |c| c.title);
            self.message = None;
            self.file_notice = Some(format!("{title} {}", if chat { "by the Assistant" } else { "through MCP" }));
            if chat {
                self.assistant.note(format!("Edited: {title}. Undo reverts it."));
            }
            self.repaint_editors(ctx);
        }
        request.answer(result);
    }

    /// Recognize reusable-block capture and insertion so serialization, decoding, net isolation
    /// and validation run off the editor thread.
    pub(super) fn defer_block(&self, body: &Value) -> bool {
        is_block_job(body)
    }

    /// Validate policy, version, sheet scope and revision on the editor thread, then move block
    /// capture or insertion preparation onto a background worker without mutating session state.
    pub(super) fn start_remote_block(&mut self, ctx: &egui::Context, mut request: Request, chat: bool) {
        let command = match request.body()["params"]["command"].as_str() {
            Some(pcbcraft_engine::clipboard::blocks::CAPTURE) => pcbcraft_engine::clipboard::blocks::CAPTURE,
            _ => pcbcraft_engine::clipboard::blocks::INSERT,
        };
        if request.expired() {
            request.answer(Err(Failure::new(ErrorCode::Cancelled, "Reusable block request expired or disconnected")));
            return;
        }
        if self.remote_block.busy() {
            request.answer(Err(Failure::new(ErrorCode::Busy, "A reusable block operation is already preparing; retry after it completes")));
            return;
        }
        if let Some(failure) = (LiveEditor { app: self, ctx }).refusal_failure(command) {
            request.answer(Err(failure));
            return;
        }
        if let Err(failure) = check_deferred_version(command, &request.body()["params"]) {
            request.answer(Err(failure));
            return;
        }
        let prepared = if command == pcbcraft_engine::clipboard::blocks::CAPTURE {
            self.session.prepare_capture_block(&request.body()["params"]["params"])
        } else {
            let params = request.take_command_params();
            self.session.prepare_insert_block(&params)
        };
        match prepared {
            Ok(job) => {
                let source = job.source().clone();
                let cancel = Arc::new(AtomicBool::new(false));
                let worker_cancel = Arc::clone(&cancel);
                let worker_ctx = ctx.clone();
                let (tx, result) = mpsc::sync_channel(1);
                let worker = request.authority.block_worker(job);
                match thread::Builder::new().name("pcbcraft-block".to_owned()).spawn(move || {
                    let outcome = worker(&worker_cancel);
                    let _ = tx.try_send(outcome);
                    worker_ctx.request_repaint();
                }) {
                    Ok(worker) => {
                        self.remote_block.worker = Some(worker);
                        let port = self.live_control.as_ref().map_or(0, LiveControl::port);
                        self.remote_block.pending =
                            Some(PendingBlock { source, command, _cancel: CancelOnDrop(cancel), result, request, chat, port });
                        ctx.request_repaint();
                    }
                    Err(error) => {
                        request.answer(Err(Failure::new(ErrorCode::Unavailable, format!("Could not start reusable block worker: {error}"))));
                    }
                }
            }
            Err(error) => request.answer(Err(error.into())),
        }
    }

    /// Recheck endpoint, turn, modal, snapshot currency, reply size and commit grant immediately
    /// before atomic publication. Refused, oversized, stale or canceled runs never alter history.
    pub(super) fn poll_remote_block(&mut self, ctx: &egui::Context) {
        let Some((valid, current)) = self.remote_block.pending.as_ref().map(|pending| {
            let valid = !pending.request.expired()
                && if pending.chat {
                    self.assistant.turn_open() && self.assistant.generation() == Some(pending.request.generation())
                } else {
                    self.live_control.as_ref().is_some_and(|live| live.port() == pending.port && live.current() == pending.request.generation())
                };
            (valid, pending.source.is_current(&self.session))
        }) else {
            return;
        };
        if !valid || !current {
            if let Some(pending) = self.remote_block.pending.take() {
                let PendingBlock { request, result, _cancel, .. } = pending;
                drop((_cancel, result));
                request.answer(Err(obsolete(valid, "Reusable block operation canceled, disconnected or stale", self.session.revision())));
            }
            return;
        }
        // The worker sends before it repaints and exits. Deliver normal replies with the slot free.
        if self.remote_block.worker_running() {
            ctx.request_repaint_after(Duration::from_millis(8));
            return;
        }
        let received = match self.remote_block.pending.as_ref().map(|pending| pending.result.try_recv()) {
            Some(Ok(result)) => Ok(result),
            Some(Err(mpsc::TryRecvError::Empty)) => {
                ctx.request_repaint_after(Duration::from_millis(8));
                return;
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                Err(Failure::new(ErrorCode::Unavailable, "Reusable block worker stopped before completing"))
            }
            None => return,
        };
        let Some(PendingBlock { source, command, mut request, chat, .. }) = self.remote_block.pending.take() else {
            return;
        };
        self.remote_block.worker = None;
        let revision = self.session.revision();
        let refusal = (LiveEditor { app: self, ctx }).refusal_failure(command);
        let reply_limit = self.remote_block.reply_limit();
        let inspect = request.body()["params"]["inspect"].as_bool() != Some(false);
        // Drop any received PreparedBlock (and its worker upload permit share) before
        // `request.answer` releases the request's final upload slot.
        let result = {
            let received = received;
            if request.expired() {
                Err(Failure::new(ErrorCode::Cancelled, "Reusable block operation canceled, disconnected or stale"))
            } else if !source.is_current(&self.session) {
                Err(Failure::new(ErrorCode::StaleRevision, "Reusable block operation canceled, disconnected or stale")
                    .with_details(serde_json::Map::from_iter([("current_revision".into(), revision.into())])))
            } else if let Some(failure) = refusal {
                Err(failure)
            } else {
                received.and_then(|BlockResult { outcome, _upload }| {
                    let prepared =
                        outcome.map_err(Failure::from)?.ok_or_else(|| Failure::new(ErrorCode::Cancelled, "Reusable block operation canceled"))?;
                    let candidate_reply = prepared.reply(&self.session, inspect);
                    request.warn(&prepared.model_notices());
                    pcbcraft_mcp::live::check_block_reply_with_warnings(
                        request.body(),
                        &candidate_reply,
                        command,
                        prepared.is_effectful(),
                        &request.warnings,
                        reply_limit,
                    )?;
                    if prepared.is_effectful() && !request.authority.grant_commit(request.deadline) {
                        return Err(Failure::new(ErrorCode::Cancelled, "Reusable block request expired or disconnected before publication"));
                    }
                    self.session.commit_block(prepared, inspect).map_err(Failure::from)
                })
            }
        };
        if self.session.revision() != revision {
            self.views.sync(&self.session);
            let title = pcbcraft_engine::command(command).map_or("Edit", |c| c.title);
            self.message = None;
            self.file_notice = Some(format!("{title} {}", if chat { "by the Assistant" } else { "through MCP" }));
            if chat {
                self.assistant.note(format!("Edited: {title}. Undo reverts it."));
            }
            self.repaint_editors(ctx);
        }
        request.answer(result);
    }

    /// Capture the request without cloning its selection or walking project records.
    pub(super) fn start_remote_adoption(&mut self, ctx: &egui::Context, mut request: Request, chat: bool) {
        let result = (|| {
            if request.expired() {
                return Err(Failure::new(ErrorCode::Cancelled, "Library adoption request expired or disconnected"));
            }
            if self.remote_adoption.busy() {
                return Err(Failure::new(ErrorCode::Busy, "A library adoption request is already preparing"));
            }
            let command = request.body()["params"]["command"].as_str().unwrap_or_default().to_owned();
            if let Some(failure) = (LiveEditor { app: self, ctx }).refusal_failure(&command) {
                return Err(failure);
            }
            check_deferred_version(&command, &request.body()["params"])?;
            let params = request.take_command_params();
            let job = self.session.prepare_library_adoption(&command, params)?;
            let existing_warnings = request.warnings.clone();
            let reply_limit = self.remote_adoption.reply_limit();
            // The retained request no longer has command arguments; size the same wire wrapper
            // without cloning any unrecognized envelope fields.
            let envelope = json!({"method":"engine.execute","params":{"command":command}});
            crate::adoption_work::Preparation::start(ctx, job, move |prepared| {
                let mut warnings = existing_warnings;
                warnings.extend(prepared.model_notices());
                pcbcraft_mcp::live::check_library_adoption_reply_size(&envelope, prepared.report(), &warnings, reply_limit)
            })
        })();
        match result {
            Ok(preparation) => {
                let endpoint = self.live_control.as_ref().map(|control| control.stop.clone());
                self.remote_adoption.pending = Some(PendingAdoption { preparation, request, chat, endpoint });
                ctx.request_repaint();
            }
            Err(error) => request.answer(Err(error)),
        }
    }

    /// Only the editor publishes; scope, endpoint and latest review must still match.
    pub(super) fn poll_remote_adoption(&mut self, ctx: &egui::Context) {
        let Some(mut pending) = self.remote_adoption.pending.take() else { return };
        let current = if pending.chat {
            self.assistant.turn_open() && self.assistant.generation() == Some(pending.request.generation())
        } else {
            self.live_control.as_ref().is_some_and(|live| {
                pending.endpoint.as_ref().is_some_and(|endpoint| Arc::ptr_eq(endpoint, &live.stop))
                    && !live.stop.load(Ordering::Acquire)
                    && live.current() == pending.request.generation()
            })
        };
        let command = pending.request.body()["params"]["command"].as_str().unwrap_or_default().to_owned();
        let result = if !current || pending.request.expired() {
            Err(Failure::new(ErrorCode::Cancelled, "Library adoption request expired or disconnected"))
        } else if let Some(failure) = (LiveEditor { app: self, ctx }).refusal_failure(&command) {
            Err(failure)
        } else {
            let Some(result) = pending.preparation.poll() else {
                self.remote_adoption.pending = Some(pending);
                return;
            };
            let before = self.session.revision();
            let deadline = pending.request.deadline;
            let result = result.and_then(|prepared| {
                self.session.commit_library_adoption(prepared, || {
                    if pending.request.authority.grant_commit(deadline) {
                        Ok(())
                    } else {
                        Err(Failure::new(ErrorCode::Cancelled, "Library adoption request expired or disconnected before publication"))
                    }
                })
            });
            if self.session.revision() != before {
                pending.request.warn(self.session.model_notices());
                self.views.sync(&self.session);
                self.message = None;
                self.file_notice =
                    Some(if pending.chat { "Applied library adoption by the Assistant" } else { "Applied library adoption through MCP" }.into());
                if pending.chat {
                    self.assistant.note("Edited: Apply library adoption. Undo reverts it.".into());
                }
                self.repaint_editors(ctx);
            }
            result
        };
        pending.request.answer(result);
    }

    /// Recognize read-only netlist comparisons so parsing, export and full-tree assembly run off
    /// the editor thread.
    pub(super) fn defer_netlist_comparison(&self, body: &Value) -> bool {
        is_netlist_comparison(body)
    }

    /// Validate policy, version, scope and parameter shape on the editor thread, move parameter
    /// payloads out in O(1), and run parsing, export, comparison and reply-size capping on a
    /// background worker without mutating session state.
    pub(super) fn start_remote_netlist_comparison(&mut self, ctx: &egui::Context, mut request: Request, chat: bool) {
        if request.expired() {
            request.answer(Err(Failure::new(ErrorCode::Cancelled, "Netlist comparison request expired or disconnected")));
            return;
        }
        if self.remote_netlist_comparison.busy() {
            request.answer(Err(Failure::new(ErrorCode::Busy, "A netlist comparison is already running; retry after it completes")));
            return;
        }
        if let Some(failure) = (LiveEditor { app: self, ctx }).refusal_failure(pcbcraft_engine::netlist::COMPARE_NETLIST) {
            request.answer(Err(failure));
            return;
        }
        if let Err(failure) = check_deferred_version(pcbcraft_engine::netlist::COMPARE_NETLIST, &request.body()["params"]) {
            request.answer(Err(failure));
            return;
        }
        let params = request.take_command_params();
        match self.session.prepare_netlist_comparison_owned(params) {
            Ok(job) => {
                let source = job.source().clone();
                let reply_limit = self.remote_netlist_comparison.reply_limit();
                let cancel = Arc::new(AtomicBool::new(false));
                let worker_cancel = Arc::clone(&cancel);
                let worker_ctx = ctx.clone();
                let (tx, result) = mpsc::sync_channel(1);
                match thread::Builder::new().name("pcbcraft-netlist-cmp".to_owned()).spawn(move || {
                    let outcome = match job.run_cancellable(&worker_cancel) {
                        Ok(Some(value)) => {
                            if worker_cancel.load(Ordering::Relaxed) {
                                Ok(None)
                            } else {
                                pcbcraft_mcp::live::comparison_netlist_reply_with_limit(value, reply_limit).map(Some)
                            }
                        }
                        Ok(None) => Ok(None),
                        Err(error) => Err(Failure::from(error)),
                    };
                    let _ = tx.try_send(outcome);
                    worker_ctx.request_repaint();
                }) {
                    Ok(worker) => {
                        self.remote_netlist_comparison.worker = Some(worker);
                        let port = self.live_control.as_ref().map_or(0, LiveControl::port);
                        self.remote_netlist_comparison.pending =
                            Some(PendingNetlistComparison { source, _cancel: CancelOnDrop(cancel), result, request, chat, port });
                        ctx.request_repaint();
                    }
                    Err(error) => {
                        request.answer(Err(Failure::new(ErrorCode::Unavailable, format!("Could not start netlist comparison worker: {error}"))));
                    }
                }
            }
            Err(error) => request.answer(Err(error.into())),
        }
    }

    /// Recheck endpoint, turn, modal and snapshot currency before delivering a deferred netlist
    /// comparison reply. Canceled, stale or refused runs leave the project and history untouched.
    pub(super) fn poll_remote_netlist_comparison(&mut self, ctx: &egui::Context) {
        let Some((valid, current)) = self.remote_netlist_comparison.pending.as_ref().map(|pending| {
            let valid = !pending.request.expired()
                && if pending.chat {
                    self.assistant.turn_open() && self.assistant.generation() == Some(pending.request.generation())
                } else {
                    self.live_control.as_ref().is_some_and(|live| live.port() == pending.port && live.current() == pending.request.generation())
                };
            (valid, pending.source.is_current(&self.session))
        }) else {
            return;
        };
        if !valid || !current {
            if let Some(pending) = self.remote_netlist_comparison.pending.take() {
                let PendingNetlistComparison { request, .. } = pending;
                request.answer(Err(obsolete(valid, "Netlist comparison canceled, disconnected or stale", self.session.revision())));
            }
            return;
        }
        // The worker sends before it repaints and exits. Deliver normal replies with the slot free.
        if self.remote_netlist_comparison.worker_running() {
            ctx.request_repaint_after(Duration::from_millis(8));
            return;
        }
        let outcome = match self.remote_netlist_comparison.pending.as_ref().map(|pending| pending.result.try_recv()) {
            Some(Ok(outcome)) => Ok(outcome),
            Some(Err(mpsc::TryRecvError::Empty)) => {
                ctx.request_repaint_after(Duration::from_millis(8));
                return;
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                Err(Failure::new(ErrorCode::Unavailable, "Netlist comparison worker stopped before completing"))
            }
            None => return,
        };
        let Some(PendingNetlistComparison { source, request, .. }) = self.remote_netlist_comparison.pending.take() else {
            return;
        };
        let revision = self.session.revision();
        let refusal = (LiveEditor { app: self, ctx }).refusal_failure(pcbcraft_engine::netlist::COMPARE_NETLIST);
        let result = if request.expired() {
            Err(Failure::new(ErrorCode::Cancelled, "Netlist comparison canceled, disconnected or stale"))
        } else if !source.is_current(&self.session) {
            Err(Failure::new(ErrorCode::StaleRevision, "Netlist comparison canceled, disconnected or stale")
                .with_details(serde_json::Map::from_iter([("current_revision".into(), revision.into())])))
        } else if let Some(failure) = refusal {
            Err(failure)
        } else {
            outcome.and_then(|worker_result| worker_result?.ok_or_else(|| Failure::new(ErrorCode::Cancelled, "Netlist comparison canceled")))
        };
        request.answer(result);
    }

    /// Serve the in-app chat's endpoint on the editor thread while a message is being answered:
    /// run the tool calls the person answered, then gate the next request. Reading and allowed commands run through the same
    /// dispatcher as live MCP, with its refusals; the rest wait in the chat for Allow or Deny.
    /// A project edit is noted in the conversation and the status bar.
    pub(super) fn serve_chat(&mut self, ctx: &egui::Context) {
        // Calls belong to the message being answered. After Stop or a new chat (a project switch
        // starts one), anything still queued, answered or arriving is refused unrun, so nothing
        // the person stopped happens later, on this project or the next.
        let open = self.assistant.turn_open();
        let current = self.assistant.generation();
        let belongs = |request: &Request| open && Some(request.generation()) == current;
        let stopped = |what: &str| format!("No reply is in progress (it was stopped, or a new chat started), so {what} did not run.");
        for (approval, answer) in self.assistant.take_answers() {
            let crate::assistant::Source::Tool { request, command, .. } = approval.source else { continue };
            if answer == crate::assistant::Answer::Deny {
                request.answer(Err(Failure::new(ErrorCode::Denied, format!("The person denied `{command}`. Ask them before trying again."))));
            } else if !belongs(&request) {
                request.answer(Err(Failure::new(ErrorCode::Cancelled, stopped(&format!("`{command}`")))));
            } else {
                self.run_chat_request(ctx, request);
            }
        }
        // Requests from an earlier turn are refused as they come; the first current one is gated.
        let request = loop {
            let Some(request) = self.assistant.take_request() else { return };
            if belongs(&request) {
                break request;
            }
            let what = request.body()["params"]["command"].as_str().map_or_else(|| "the request".to_owned(), |command| format!("`{command}`"));
            request.answer(Err(Failure::new(ErrorCode::Cancelled, stopped(&what))));
        };
        let method = request.body()["method"].as_str().unwrap_or_default();
        let params = &request.body()["params"];
        let (method, command) = if method == pcbcraft_mcp::design_check::METHOD && params["action"] == "start" {
            ("engine.execute", Some(pcbcraft_engine::CHECK_DESIGN))
        } else {
            (method, params["command"].as_str())
        };
        let command = command.map(str::to_owned);
        let params = &params["params"];
        let scope = command.as_deref().map(|command| crate::assistant::approval_scope(command, params).to_owned());
        let mode = self.assistant.mode();
        let verdict = crate::assistant::gate(mode, method, command.as_deref(), params, |scope| self.assistant.always_allowed(scope));
        match (verdict, command, scope) {
            (crate::assistant::Verdict::Ask, Some(command), Some(scope)) if !request.expired() => {
                let detail = if command == pcbcraft_engine::clipboard::blocks::INSERT {
                    let sheet = params["sheet"]
                        .as_str()
                        .and_then(|s| uuid::Uuid::parse_str(s).ok())
                        .map_or_else(|| "the default sheet".into(), |id| id.to_string());
                    let action = if params["dry_run"] == true { "Preview without editing" } else { "Insert as one edit" };
                    let revision = params["expected_revision"].as_u64().map_or_else(|| "invalid revision".into(), |n| n.to_string());
                    format!("{action}: reusable block on {sheet}, revision {revision}.")
                } else if request.authority.has_setup_upload() {
                    let params = &request.body()["params"]["params"];
                    let board = params["board"]
                        .as_str()
                        .and_then(|id| uuid::Uuid::parse_str(id).ok())
                        .map_or_else(|| "the active board".into(), |id| id.to_string());
                    let revision = params["expected_revision"].as_u64().map_or_else(|| "invalid revision".into(), |n| n.to_string());
                    let action = if command == pcbcraft_engine::SET_BOARD_SETUP { "Apply as one edit" } else { "Preview without editing" };
                    format!("{action}: complete Board Setup for {board}, revision {revision}.")
                } else {
                    let params = request.body()["params"]["params"].to_string();
                    if params == "null" { String::new() } else { params.chars().take(300).collect() }
                };
                self.assistant.hold(request, command, scope, detail);
                self.repaint_editors(ctx);
            }
            _ => self.run_chat_request(ctx, request),
        }
    }

    /// Run one chat request through the live dispatcher and answer it. An expired request is
    /// dropped unrun: its caller has already given up. An edit that leaves a named net
    /// unlabelled shows its `net_names_lost` status warning, as an editor edit does.
    fn run_chat_request(&mut self, ctx: &egui::Context, request: Request) {
        if request.expired() {
            return;
        }
        let Some(mut request) = self.handle_check_job(ctx, request, true) else { return };
        if self.defer_design_check(ctx, request.body()) {
            self.start_remote_check(ctx, request, true);
            return;
        }
        if self.defer_fabrication(request.body()) {
            self.start_remote_fabrication(ctx, request, true);
            return;
        }
        if self.defer_copper(request.body()) {
            self.start_remote_copper(ctx, request, true);
            return;
        }
        if self.defer_pair(request.body()) {
            self.start_remote_pair(ctx, request, true);
            return;
        }
        if self.defer_package_completion(request.body()) {
            self.start_remote_package_completion(ctx, request, true);
            return;
        }
        if self.defer_block(request.body()) {
            self.start_remote_block(ctx, request, true);
            return;
        }
        if is_adoption(request.body()) {
            self.start_remote_adoption(ctx, request, true);
            return;
        }
        if self.defer_netlist_comparison(request.body()) {
            self.start_remote_netlist_comparison(ctx, request, true);
            return;
        }
        let revision = self.session.revision();
        let result = request.dispatch(self, ctx);
        if let Some(owner) = self.assistant.automation_owner(request.generation()) {
            self.automation.authorize(owner);
        }
        if self.session.revision() != revision {
            self.views.sync(&self.session);
            let title = request.body()["params"]["command"].as_str().and_then(pcbcraft_engine::command).map_or("Edit", |command| command.title);
            self.message = None;
            self.file_notice = Some(format!("{title} by the Assistant"));
            self.assistant.note(format!("Edited: {title}. Undo reverts it."));
            self.note_reply_net_names_lost(result.as_ref().unwrap_or(&Value::Null));
            request.warn(self.session.model_notices());
        }
        self.answer_or_hold(request, result, true);
        self.repaint_editors(ctx);
    }
}

impl Drop for LiveControl {
    /// Wake the worker so a disabled endpoint stops accepting new connections.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.worker.unpark();
    }
}

/// Accept peers independently of authentication and replies. At capacity, leave new peers
/// in the OS backlog until a worker finishes. Close the listener before waiting for workers.
#[allow(clippy::too_many_arguments)]
fn listen(
    listener: Listener,
    token: &Token,
    stop: &AtomicBool,
    generation: &AtomicU64,
    send: &SyncSender<Request>,
    ctx: &egui::Context,
    wait: Waits,
    timing_sink: Option<&TimingSink>,
) {
    thread::scope(|scope| {
        let mut workers: Vec<ScopedJoinHandle<'_, ()>> = Vec::with_capacity(MAX_PEERS);
        while !stop.load(Ordering::Acquire) {
            workers.retain(|worker| !worker.is_finished());
            if workers.len() == MAX_PEERS {
                thread::park_timeout(ACCEPT_POLL);
                continue;
            }
            let peer = match listener.accept_peer() {
                Ok(peer) => peer,
                Err(error) => match error.kind() {
                    io::ErrorKind::WouldBlock => {
                        thread::park_timeout(ACCEPT_POLL);
                        continue;
                    }
                    io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionReset => continue,
                    _ => break,
                },
            };
            match thread::Builder::new().spawn_scoped(scope, move || serve_peer(peer, token, stop, generation, send, ctx, wait, timing_sink)) {
                Ok(worker) => workers.push(worker),
                Err(_) => thread::park_timeout(ACCEPT_POLL),
            }
        }
        stop.store(true, Ordering::Release);
        drop(listener);
        ctx.request_repaint();
    });
}

/// The typed reply for a deferred job that ran out of time: `cancelled`, naming the command and
/// the wait, with the wait in `details.wait_s`.
fn expired_reply(command: Option<&str>, wait: Duration) -> Value {
    let command = command.unwrap_or("The request");
    let seconds = wait.as_secs();
    let failure = Failure::new(
        ErrorCode::Cancelled,
        format!(
            "`{command}` did not finish within the editor's {seconds} s wait and was canceled; nothing changed. Retry when the editor is less busy."
        ),
    )
    .with_details(serde_json::Map::from_iter([("wait_s".into(), seconds.into())]));
    failed_reply(&failure)
}

/// The reply to send for a deferred job. The editor answers a job it found expired with its
/// own generic `cancelled` failure; once the deadline has passed, that becomes the same
/// [`expired_reply`] the socket worker sends, naming the command and carrying `details.wait_s`.
/// Results, other failures and cancellations before the deadline are sent unchanged.
fn deferred_reply(answer: Value, deadline: Instant, command: Option<&str>, wait: Duration) -> Value {
    if answer["code"] == ErrorCode::Cancelled.as_str() && Instant::now() >= deadline { expired_reply(command, wait) } else { answer }
}

/// Reserve expanded request capacity after authentication and before accepting its body.
/// Returns the permit, the body's declared byte count and whether the body asked for inline
/// timing: a timed MCP client puts that flag in the body, because the header must keep exactly
/// the two members older editors accept.
fn receive_setup_upload(
    peer: &mut craft_control::loopback::Connection,
    body: &mut Value,
) -> Result<(Option<SetupUploadPermit>, usize, bool), Failure> {
    let Some(upload) = Upload::from_header(body)? else { return Ok((None, 0, false)) };
    let permit = SetupUploadPermit::acquire()?;
    let bytes = upload.bytes();
    *body = upload.receive(peer)?;
    let requested_timing = body.as_object_mut().and_then(|fields| fields.remove(WIRE_TIMING_KEY)) == Some(Value::Bool(true));
    Ok((Some(permit), bytes, requested_timing))
}

/// Send a live reply back to the peer, attaching inline editor phase timings when requested or
/// writing one direct [`CallRecord`] to `timing_sink` when editor-side timing is active.
#[allow(clippy::too_many_arguments)]
fn send_live_reply(
    trace: crate::diagnostics::RequestTrace,
    peer: &mut craft_control::loopback::Connection,
    mut response: Value,
    client_requested_timing: bool,
    timing_sink: Option<&TimingSink>,
    editor_timing: EditorTiming,
    peer_started: CallStart,
    method: &str,
    command: Option<&str>,
    request_bytes: usize,
) {
    trace.result(&response);
    if client_requested_timing
        && let Some(fields) = response.as_object_mut()
        && let Ok(encoded) = serde_json::to_value(editor_timing)
    {
        fields.insert(WIRE_TIMING_KEY.to_owned(), encoded);
    }
    let record = !client_requested_timing && timing_sink.is_some();
    let ok = response.get("result").is_some();
    let started = record.then(Instant::now);
    let send = if let Some(encoded) = pcbcraft_mcp::live::inspected_edit_frame(method, command, &mut response) {
        encoded.and_then(|frame| {
            let serialize_ns = started.map_or(0, elapsed_ns);
            let writing = record.then(Instant::now);
            peer.send_frame(&frame)?;
            Ok(craft_control::loopback::SendTiming { serialize_ns, write_ns: writing.map_or(0, elapsed_ns), bytes: frame.len() })
        })
    } else if record {
        peer.send_timed(&response)
    } else {
        trace.sent(peer.send(&response).is_ok());
        return;
    };
    trace.sent(send.is_ok());
    let Some(sink) = timing_sink.filter(|_| record) else {
        return;
    };
    let (serialize_extra_ns, send_ns, reply_bytes) = match send {
        Ok(timing) => (timing.serialize_ns, timing.write_ns, timing.bytes),
        Err(_) => (0, 0, 0),
    };
    let total_ns = elapsed_ns(peer_started.instant);
    let details = editor_details(editor_timing, send_ns, serialize_extra_ns);
    sink.record(&CallRecord::new(
        method.to_owned(),
        None,
        command.map(str::to_owned),
        SessionKind::LiveEditor,
        ok,
        peer_started,
        total_ns,
        details,
        request_bytes,
        reply_bytes,
    ));
}

/// The editor's own phases for a direct [`CallRecord`], with the reply's socket write and any
/// extra serialization measured by the socket worker.
fn editor_details(editor_timing: EditorTiming, send_ns: u64, serialize_extra_ns: u64) -> PhaseDetails {
    PhaseDetails {
        authenticate_ns: editor_timing.authenticate_ns,
        send_ns,
        editor_dispatch_ns: editor_timing.editor_dispatch_ns,
        ui_wait_ns: editor_timing.ui_wait_ns,
        execute_ns: editor_timing.execute_ns,
        deferred_queue_wait_ns: editor_timing.deferred_queue_wait_ns,
        deferred_run_ns: editor_timing.deferred_run_ns,
        post_edit_inspect_ns: editor_timing.post_edit_inspect_ns,
        reply_size_check_ns: editor_timing.reply_size_check_ns,
        serialize_ns: editor_timing.serialize_ns.saturating_add(serialize_extra_ns),
        ..PhaseDetails::default()
    }
}

/// Record an authenticated direct request that ends without a reply (it outlived its wait, the
/// peer closed, the editor dropped it, the endpoint stopped or was replaced) as one failed
/// [`CallRecord`] with `reply_bytes` 0. A request that asked for inline timing is recorded by
/// its MCP client instead, which reports the lost reply itself.
fn record_unanswered(
    client_requested_timing: bool,
    timing_sink: Option<&TimingSink>,
    editor_timing: EditorTiming,
    peer_started: CallStart,
    method: &str,
    command: Option<&str>,
    request_bytes: usize,
) {
    if client_requested_timing {
        return;
    }
    let Some(sink) = timing_sink else { return };
    sink.record(&CallRecord::new(
        method.to_owned(),
        None,
        command.map(str::to_owned),
        SessionKind::LiveEditor,
        false,
        peer_started,
        elapsed_ns(peer_started.instant),
        editor_details(editor_timing, 0, 0),
        request_bytes,
        0,
    ));
}

/// Configure and authenticate one peer before submitting its request to the editor.
/// Failed authentication, I/O or unexpected trailing input closes only this peer. A full editor
/// queue gets a busy reply; the single-request exchange never leaves trailing bytes unread.
/// A deferred job that outlives its wait gets a typed `cancelled` reply; any other request that
/// outlives it is closed without a reply, because it may already have run.
#[allow(clippy::too_many_arguments)]
fn serve_peer(
    peer: AcceptedPeer,
    token: &Token,
    stop: &AtomicBool,
    generation: &AtomicU64,
    send: &SyncSender<Request>,
    ctx: &egui::Context,
    wait: Waits,
    timing_sink: Option<&TimingSink>,
) {
    let peer_started = CallStart::now();
    let Ok(mut peer) = peer.configure(IO_TIMEOUT) else {
        return;
    };
    let Ok((mut body, auth_timing)) = peer.authenticate_timed(token) else {
        return;
    };
    let mut client_requested_timing = body.as_object_mut().and_then(|fields| fields.remove(WIRE_TIMING_KEY)) == Some(Value::Bool(true));
    let mut timed = client_requested_timing || timing_sink.is_some();
    let mut authenticate_ns = if timed { elapsed_ns(peer_started.instant) } else { 0 };
    let mut request_bytes = auth_timing.bytes;
    // Authentication anchors this exchange even while a separate body is in flight.
    let authenticated_generation = generation.load(Ordering::Acquire);
    if stop.load(Ordering::Acquire) {
        record_unanswered(
            client_requested_timing,
            timing_sink,
            EditorTiming { authenticate_ns, ..EditorTiming::default() },
            peer_started,
            body["method"].as_str().unwrap_or("<unknown>"),
            body["params"]["command"].as_str(),
            request_bytes,
        );
        return;
    }
    let setup = match receive_setup_upload(&mut peer, &mut body) {
        Ok((setup, extra_bytes, body_requested_timing)) => {
            if setup.is_some() {
                client_requested_timing |= body_requested_timing;
                timed = client_requested_timing || timing_sink.is_some();
                request_bytes = request_bytes.saturating_add(extra_bytes);
                // Authentication and the body transfer, which only an upload has.
                authenticate_ns = if timed { elapsed_ns(peer_started.instant) } else { 0 };
            }
            setup
        }
        Err(failure) => {
            let method = body["method"].as_str().unwrap_or("<setup_upload>").to_owned();
            let command = body["params"]["command"].as_str().map(str::to_owned);
            send_live_reply(
                crate::diagnostics::RequestTrace::new(&body),
                &mut peer,
                failed_reply(&failure),
                client_requested_timing,
                timing_sink,
                EditorTiming { authenticate_ns, ..EditorTiming::default() },
                peer_started,
                &method,
                command.as_deref(),
                request_bytes,
            );
            return;
        }
    };
    if setup.is_some()
        && (stop.load(Ordering::Acquire)
            || authenticated_generation != generation.load(Ordering::Acquire)
            || peer.peer_closed_or_pending_input().unwrap_or(true))
    {
        record_unanswered(
            client_requested_timing,
            timing_sink,
            EditorTiming { authenticate_ns, ..EditorTiming::default() },
            peer_started,
            body["method"].as_str().unwrap_or("<unknown>"),
            body["params"]["command"].as_str(),
            request_bytes,
        );
        return;
    }
    let dispatch_start = timed.then(Instant::now);
    if let Err(failure) = normalize_request(&mut body) {
        let editor_dispatch_ns = dispatch_start.map_or(0, elapsed_ns);
        let method = body["method"].as_str().unwrap_or("<invalid>").to_owned();
        let command = body["params"]["command"].as_str().map(str::to_owned);
        let trace = crate::diagnostics::RequestTrace::new(&body);
        drop(body);
        drop(setup);
        send_live_reply(
            trace,
            &mut peer,
            failed_reply(&failure),
            client_requested_timing,
            timing_sink,
            EditorTiming { authenticate_ns, editor_dispatch_ns, ..EditorTiming::default() },
            peer_started,
            &method,
            command.as_deref(),
            request_bytes,
        );
        return;
    }
    let trace = crate::diagnostics::RequestTrace::new(&body);
    let (reply, response) = mpsc::sync_channel(1);
    let budget = wait.for_request(&body);
    let deferred = is_deferred_job(&body);
    let library_wait = LibraryWait::requested(&body);
    let method = body["method"].as_str().unwrap_or("<unknown>").to_owned();
    let command = body["params"]["command"].as_str().map(str::to_owned);
    let deadline = Instant::now() + budget;
    let staged = setup.is_some();
    let upload = setup.map(|permit| SetupUpload::Queued(std::mem::take(&mut body), permit));
    let authority = Arc::new(RequestAuthority { trace, setup_upload: Mutex::new(upload), ..RequestAuthority::default() });
    let editor_dispatch_ns = dispatch_start.map_or(0, elapsed_ns);
    let request_timing = timed.then(|| Arc::new(Mutex::new(LiveRequestTiming::new(authenticate_ns, editor_dispatch_ns))));
    if let Err(rejected) = send.try_send(Request {
        body,
        deadline,
        reply,
        generation: authenticated_generation,
        authority: authority.clone(),
        timing: request_timing.clone(),
        warnings: Vec::new(),
    }) {
        drop(rejected);
        authority.finish_setup_upload();
        send_live_reply(
            trace,
            &mut peer,
            json!({"error": "The PCBCraft editor is busy", "code": ErrorCode::Busy.as_str(), "details": {}}),
            client_requested_timing,
            timing_sink,
            EditorTiming { authenticate_ns, editor_dispatch_ns, ..EditorTiming::default() },
            peer_started,
            &method,
            command.as_deref(),
            request_bytes,
        );
        return;
    }
    ctx.request_repaint();
    let mut answered = false;
    while !stop.load(Ordering::Acquire) {
        if (staged && authenticated_generation != generation.load(Ordering::Acquire)) || peer.peer_closed_or_pending_input().unwrap_or(true) {
            trace.disconnected();
            break;
        }
        let Some(wait) = authority.next_wait(deadline) else {
            trace.timeout();
            // A deferred job publishes only through its commit grant, which now refuses, so it is
            // safe to say nothing changed; a waited library job has no grant and carries on, so its
            // outcome is unknown. Prefer an answer the editor sent just in time. Other requests may
            // already be running on the editor thread: close without a reply so the client reports
            // `no_reply` and inspects before retrying.
            if deferred {
                let answer = response.try_recv().unwrap_or_else(|_| {
                    // A synthetic timeout answers the client without consuming the editor reply.
                    authority.note_reply(ReplyEvent::SocketAbandoned);
                    match library_wait {
                        Some(wait) => failed_reply(&Failure::new(ErrorCode::NoReply, wait.unknown_outcome())),
                        None => expired_reply(command.as_deref(), budget),
                    }
                });
                let editor_timing = request_timing
                    .as_ref()
                    .map_or_else(EditorTiming::default, |t| t.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot());
                send_live_reply(
                    trace,
                    &mut peer,
                    deferred_reply(answer, deadline, command.as_deref(), budget),
                    client_requested_timing,
                    timing_sink,
                    editor_timing,
                    peer_started,
                    &method,
                    command.as_deref(),
                    request_bytes,
                );
                answered = true;
            }
            break;
        };
        match response.recv_timeout(wait) {
            Ok(response) => {
                let response = if deferred { deferred_reply(response, deadline, command.as_deref(), budget) } else { response };
                let editor_timing = request_timing
                    .as_ref()
                    .map_or_else(EditorTiming::default, |t| t.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot());
                send_live_reply(
                    trace,
                    &mut peer,
                    response,
                    client_requested_timing,
                    timing_sink,
                    editor_timing,
                    peer_started,
                    &method,
                    command.as_deref(),
                    request_bytes,
                );
                answered = true;
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                trace.disconnected();
                break;
            }
        }
    }
    if !answered {
        authority.note_reply(ReplyEvent::SocketAbandoned);
    }
    if !answered && let Some(timing) = &request_timing {
        // Closed without a reply: still one record, so abandoned and expired requests count.
        let editor_timing = timing.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot();
        record_unanswered(client_requested_timing, timing_sink, editor_timing, peer_started, &method, command.as_deref(), request_bytes);
    }
    authority.cancel();
    authority.retire_queued_setup();
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, TcpStream};

    use craft_control::loopback::Connection;

    use super::*;

    /// The current reply channel keeps coded references separate from human-readable text.
    #[test]
    fn reply_channel_distinguishes_typed_refusals_from_plain_json_errors() {
        use pcbcraft_engine::class_references::ClassReference;
        let refusal = pcbcraft_engine::CommandError::ClassReferenced {
            message: "Explicitly rebind before removal.".into(),
            references: vec![ClassReference::PartMembership { part_instance: "component-2".into() }],
        };
        let message = refusal.to_string();
        let details = json!({"references":[{"kind":"part_membership","part_instance":"component-2"}]});
        let typed = failed_reply(&Failure::from(refusal));
        assert_eq!(typed, json!({"error":message,"code":"invalid_params","details":details}));
        let text = typed.to_string();
        assert_eq!(failed_reply(&Failure::from(text.clone())), json!({"error":text,"code":"unavailable","details":{}}));
    }

    /// A server timeout cannot abandon a granted edit, and either ordering has one winner.
    #[test]
    fn package_commit_and_socket_timeout_are_one_decision() {
        let expired = Instant::now();
        let live = expired + Duration::from_secs(86_400);
        let socket_won = RequestAuthority::default();
        assert_eq!(socket_won.next_wait(expired), None);
        assert!(!socket_won.grant_commit(live));

        let editor_saw_deadline = RequestAuthority::default();
        assert!(!editor_saw_deadline.grant_commit(expired));
        assert_eq!(editor_saw_deadline.next_wait(live), None);

        let editor_won = RequestAuthority::default();
        assert!(editor_won.grant_commit(live));
        assert_eq!(editor_won.next_wait(expired), Some(ACCEPT_POLL));
        assert!(!editor_won.grant_commit(live));
    }

    /// A dequeued request reaches validation and preparation, but a lost grant cannot edit or
    /// add an undo step. A live grant on the same request publishes exactly one undoable edit.
    #[test]
    fn package_completion_dispatch_requires_the_live_commit_grant() {
        use pcbcraft_engine::{COMPLETE_PACKAGES, PLACE_SYMBOL, library::sources};

        let mut h = crate::tests::harness();
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.session.apply("project.new", &json!({})).unwrap();
        app.session
            .execute(
                sources::LOAD,
                &json!({"source":"completion-test","documents":{
                    "library.json":include_str!("../../../examples/native-parts/library.json"),
                    "symbols/dual.json":include_str!("../../../examples/native-parts/symbols/dual-amplifier.json"),
                }}),
            )
            .unwrap();
        let definition = app.session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
        let digest = sources::symbol_digest(&definition).unwrap();
        for (unit, x) in [("a", 0), ("b", 25_400_000)] {
            app.session
                .apply(
                    PLACE_SYMBOL,
                    &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,
                            "definition_digest":digest,"unit":unit,"x_nm":x,"y_nm":0,"expected_revision":app.session.revision()}),
                )
                .unwrap();
        }
        let before = app.session.snapshot().unwrap();
        let inspect = app.session.inspect();
        let revision = app.session.revision();
        let now = Instant::now();
        for (deadline, cancelled) in [(now, false), (now + Duration::from_secs(86_400), true), (now + Duration::from_secs(86_400), false)] {
            let (reply, response) = mpsc::sync_channel(1);
            let authority = Arc::new(RequestAuthority::default());
            if cancelled {
                authority.cancel();
            }
            let request = Request {
                body: json!({"method":"engine.execute","params":{"command":COMPLETE_PACKAGES,"inspect":false,
                    "params":{"scope":"project","expected_revision":revision}}}),
                deadline,
                reply,
                generation: 0,
                authority,
                timing: None,
                warnings: Vec::new(),
            };
            let result = request.dispatch(app, &ctx);
            request.answer(result);
            let answer = response.try_recv().unwrap();
            if deadline == now || cancelled {
                assert_eq!(answer["code"], "cancelled", "{answer}");
                assert_eq!(app.session.inspect(), inspect);
                assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
            } else {
                assert_eq!(answer["result"]["changes"].as_array().unwrap().len(), 1);
                assert_eq!(answer["result"]["revision"], revision + 1);
                app.session.apply("edit.undo", &Value::Null).unwrap();
                assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
            }
        }
    }

    /// A silent peer must not hold up a valid request until the authentication timeout.
    #[test]
    fn accepts_authenticated_requests_while_another_peer_is_silent() -> io::Result<()> {
        let endpoint = LiveControl::start(&egui::Context::default())?;
        let _silent = TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port))?;
        let request = json!({"method": "project.inspect", "params": {}});
        let timeout = IO_TIMEOUT / 2;
        let _client = Connection::connect(endpoint.port, &endpoint.token, request.clone(), timeout)?;
        assert_eq!(endpoint.requests.recv_timeout(timeout).unwrap().body, request);
        Ok(())
    }

    /// Every deadline answer to a deferred job carries the command and `details.wait_s`, also
    /// when the editor noticed the expiry first; other answers pass through unchanged (#794).
    #[test]
    fn deferred_deadline_answers_carry_the_wait() {
        let wait = Duration::from_secs(600);
        let generic = failed_reply(&Failure::new(ErrorCode::Cancelled, "The live request expired or disconnected before the editor received it"));
        let past = Instant::now() - Duration::from_millis(1);
        let replaced = deferred_reply(generic.clone(), past, Some(pcbcraft_engine::CHECK_DESIGN), wait);
        assert_eq!(replaced["code"], "cancelled");
        assert_eq!(replaced["details"]["wait_s"], 600);
        assert!(replaced["error"].as_str().unwrap().contains(pcbcraft_engine::CHECK_DESIGN));
        let future = Instant::now() + wait;
        assert_eq!(deferred_reply(generic, future, Some(pcbcraft_engine::CHECK_DESIGN), wait)["details"], json!({}));
        let result = json!({"result": {"total": 0}});
        assert_eq!(deferred_reply(result.clone(), past, Some(pcbcraft_engine::CHECK_DESIGN), wait), result);
        let busy = failed_reply(&Failure::new(ErrorCode::Busy, "A design check is already running"));
        assert_eq!(deferred_reply(busy.clone(), past, Some(pcbcraft_engine::CHECK_DESIGN), wait), busy);
    }

    /// A design check is held for the deferred wait, not the short command wait (#794).
    #[test]
    fn deferred_jobs_outlast_the_command_wait() -> io::Result<()> {
        let waits = Waits { command: Duration::from_millis(100), deferred: Duration::from_secs(30) };
        let endpoint = LiveControl::start_with_waits(&egui::Context::default(), waits)?;
        let body = json!({"method": "engine.execute", "params": {"command": pcbcraft_engine::CHECK_DESIGN, "params": {}}});
        let mut client = Connection::connect(endpoint.port, &endpoint.token, body, Duration::from_secs(10))?;
        let request = endpoint.requests.recv_timeout(Duration::from_secs(2)).unwrap();
        thread::sleep(waits.command * 3);
        assert!(!request.expired());
        request.answer(Ok(json!({"total": 0})));
        assert_eq!(client.receive(4096)?.unwrap()["result"]["total"], 0);
        Ok(())
    }

    /// Pair edits and their dry-run previews prepare on a background worker, so the socket holds
    /// them for the deferred wait, not the short command wait.
    #[test]
    fn pair_edits_are_deferred_jobs() {
        let waits = Waits { command: Duration::from_millis(100), deferred: Duration::from_secs(30) };
        for command in [nets::CREATE_PAIR, nets::UPDATE_PAIR, nets::REMOVE_PAIR] {
            for dry_run in [true, false] {
                let body = json!({"method":"engine.execute","params":{"command":command,"params":{"dry_run":dry_run}}});
                assert!(is_deferred_job(&body), "{command} dry_run={dry_run}");
                assert_eq!(waits.for_request(&body), waits.deferred, "{command} dry_run={dry_run}");
            }
        }
        let proposal = json!({"method":"engine.execute","params":{"command":nets::PROPOSE_PAIRS,"params":{}}});
        assert!(is_deferred_job(&proposal));
        assert_eq!(waits.for_request(&proposal), waits.deferred);
        let other = json!({"method":"engine.execute","params":{"command":"project.rename","params":{"name":"x"}}});
        assert!(!is_deferred_job(&other));
        assert_eq!(waits.for_request(&other), waits.command);
    }

    /// Reusable-block capture and insertion (both dry-run previews and commits, including
    /// versioned requests with a non-null version) prepare on a background worker, so the socket
    /// grants them `waits.deferred` and returns a typed `cancelled` reply if they expire.
    #[test]
    fn reusable_block_commands_are_deferred_jobs() -> io::Result<()> {
        use pcbcraft_engine::clipboard::blocks::{CAPTURE, INSERT};
        let waits = Waits { command: Duration::from_millis(100), deferred: Duration::from_secs(30) };
        for command in [CAPTURE, INSERT] {
            for dry_run in [true, false] {
                let body = json!({"method":"engine.execute","params":{"command":command,"params":{"dry_run":dry_run}}});
                assert!(is_deferred_job(&body), "{command} dry_run={dry_run}");
                assert_eq!(waits.for_request(&body), waits.deferred, "{command} dry_run={dry_run}");
                let versioned = json!({"method":"engine.execute_versioned","params":{"command":command,"version":1,"params":{"dry_run":dry_run}}});
                assert!(is_deferred_job(&versioned), "versioned {command} dry_run={dry_run}");
                assert_eq!(waits.for_request(&versioned), waits.deferred, "versioned {command} dry_run={dry_run}");
            }
            let missing_version = json!({"method":"engine.execute_versioned","params":{"command":command,"params":{}}});
            assert!(!is_deferred_job(&missing_version), "missing version must stay non-deferred");
            assert_eq!(waits.for_request(&missing_version), waits.command);
        }

        // Over the live loopback socket, an expired block job receives a typed `cancelled` reply
        // instead of closing with `no_reply`, and its commit grant is permanently revoked.
        let socket_waits = Waits { command: Duration::from_millis(200), deferred: Duration::from_secs(1) };
        let endpoint = LiveControl::start_with_waits(&egui::Context::default(), socket_waits)?;
        let insert = json!({"method":"engine.execute","params":{"command":INSERT,"params":{"text":"{}","x_nm":0,"y_nm":0,"expected_revision":0}}});
        let mut client = Connection::connect(endpoint.port, &endpoint.token, insert, Duration::from_secs(10))?;
        let request = endpoint.requests.recv_timeout(Duration::from_secs(2)).unwrap();
        let reply = client.receive(4096)?.expect("an expired reusable block job must get a typed reply");
        assert_eq!(reply["code"], "cancelled");
        assert_eq!(reply["details"]["wait_s"], 1);
        assert!(reply["error"].as_str().unwrap().contains(INSERT));
        assert!(request.expired());
        assert!(!request.authority.grant_commit(request.deadline + Duration::from_secs(60)), "an expired block job must not publish");
        Ok(())
    }

    /// Only a model import or a library refresh that asks to wait is held for the deferred wait;
    /// other source actions, and either job without `wait`, keep the short command wait.
    #[test]
    fn waited_library_jobs_are_deferred_jobs() {
        let waits = Waits { command: Duration::from_millis(100), deferred: Duration::from_secs(30) };
        let import = |wait: Value| json!({"method":"engine.execute","params":{"command":"app.library_import_model","params":{"wait":wait}}});
        let source = |action: &str, wait: Value| json!({"method":"engine.execute","params":{"command":"app.library_source","params":{"action":action,"wait":wait}}});
        assert_eq!(waits.for_request(&import(json!(true))), waits.deferred);
        assert_eq!(waits.for_request(&source("refresh", json!(true))), waits.deferred);
        for not_waiting in [
            import(json!(false)),
            import(Value::Null),
            source("refresh", json!(false)),
            source("refresh", Value::Null),
            source("remove", json!(true)),
        ] {
            assert_eq!(waits.for_request(&not_waiting), waits.command);
        }
    }

    /// A batch of footprint revisions runs on the edit worker with the deferred wait, as one does.
    #[test]
    fn footprint_revision_batches_are_deferred_jobs() {
        for command in [pcbcraft_engine::APPLY_FOOTPRINT_REVISION, pcbcraft_engine::APPLY_FOOTPRINT_REVISIONS] {
            let body = json!({"method":"engine.execute","params":{"command":command,"params":{}}});
            assert!(is_copper_job(&body) && is_deferred_job(&body), "{command}");
        }
    }

    /// An expired deferred job gets a typed `cancelled` reply; an expired ordinary request, which
    /// may already have run, is closed without one so the client reports `no_reply` (#794).
    #[test]
    fn expired_deferred_jobs_get_a_typed_reply() -> io::Result<()> {
        let waits = Waits { command: Duration::from_millis(200), deferred: Duration::from_secs(1) };
        let endpoint = LiveControl::start_with_waits(&egui::Context::default(), waits)?;
        let check = json!({"method": "engine.execute", "params": {"command": pcbcraft_engine::CHECK_DESIGN, "params": {}}});
        let mut client = Connection::connect(endpoint.port, &endpoint.token, check, Duration::from_secs(10))?;
        let request = endpoint.requests.recv_timeout(Duration::from_secs(2)).unwrap();
        let reply = client.receive(4096)?.expect("an expired design check must get a reply");
        assert_eq!(reply["code"], "cancelled");
        assert_eq!(reply["details"]["wait_s"], 1);
        assert!(reply["error"].as_str().unwrap().contains(pcbcraft_engine::CHECK_DESIGN));
        assert!(request.expired());
        assert!(!request.authority.grant_commit(request.deadline + Duration::from_secs(60)), "an expired job must not publish");

        let inspect = json!({"method": "project.inspect", "params": {}});
        let mut client = Connection::connect(endpoint.port, &endpoint.token, inspect, Duration::from_secs(10))?;
        let _request = endpoint.requests.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(client.receive(4096).map_or(true, |reply| reply.is_none()), "an ordinary request closes without a reply");
        Ok(())
    }

    /// A waited library job that is still unanswered at the socket's deadline gets `no_reply`
    /// with the job's own message: it has no commit grant to refuse and may still publish, so
    /// "canceled; nothing changed" would be wrong (review of #1819).
    #[test]
    fn expired_waited_library_jobs_get_an_unknown_outcome() -> io::Result<()> {
        let waits = Waits { command: Duration::from_millis(200), deferred: Duration::from_secs(1) };
        let endpoint = LiveControl::start_with_waits(&egui::Context::default(), waits)?;
        for (params, job) in [
            (
                json!({"command":"app.library_import_model","params":{"source":"s","path":"x.step","metadata":{},"wait":true}}),
                "may still save the model",
            ),
            (json!({"command":"app.library_source","params":{"action":"refresh","source":"s","wait":true}}), "may still reload the source"),
        ] {
            let body = json!({"method":"engine.execute","params":params});
            let mut client = Connection::connect(endpoint.port, &endpoint.token, body, Duration::from_secs(10))?;
            let _request = endpoint.requests.recv_timeout(Duration::from_secs(2)).unwrap();
            let reply = client.receive(4096)?.expect("an expired waited library job must get a reply");
            assert_eq!(reply["code"], "no_reply", "{reply}");
            let error = reply["error"].as_str().unwrap();
            assert!(error.contains(job) && !error.contains("nothing changed"), "{reply}");
            // `library.search` can answer with the old catalog while a reload runs.
            assert!(!error.contains("library.search"), "{reply}");
        }
        Ok(())
    }

    /// A valid wire pin enters the ordinary policy path; a missing one never reaches the queue.
    #[test]
    fn guarded_execution_is_normalized_before_editor_dispatch() -> io::Result<()> {
        let endpoint = LiveControl::start(&egui::Context::default())?;
        let timeout = IO_TIMEOUT / 2;
        let body = json!({"method":"engine.execute_versioned", "params":{"command":"project.new", "version":1}});
        let _client = Connection::connect(endpoint.port, &endpoint.token, body.clone(), timeout)?;
        let request = endpoint.requests.recv_timeout(timeout).unwrap();
        assert_eq!(request.body()["method"], "engine.execute");
        assert_eq!(request.body()["params"], body["params"]);
        let missing = json!({"method":"engine.execute_versioned", "params":{"command":"project.new"}});
        let mut client = Connection::connect(endpoint.port, &endpoint.token, missing, timeout)?;
        let response = client.receive(4096)?.unwrap();
        assert_eq!(response["code"], "invalid_request");
        assert_eq!(endpoint.requests.try_recv().unwrap_err(), mpsc::TryRecvError::Empty);
        Ok(())
    }

    /// Observe the worker's disconnect flag before letting the editor poll the queued request.
    /// A bounded channel handoff preserves production poll/expiry behavior without a fixed delay.
    #[test]
    fn a_client_disconnected_before_acceptance_cannot_leave_queued_ui_input() {
        let mut h = crate::tests::harness();
        crate::tests::resistor_at_origin(&mut h);
        let ctx = h.ctx.clone();
        h.state_mut().live_control = Some(LiveControl::start_with_wait(&ctx, Duration::from_secs(10)).unwrap());
        h.state_mut().automation.observing = true;
        h.run();
        let live = h.state_mut().live_control.as_mut().unwrap();
        let client = Connection::connect(
            live.port(),
            &live.token,
            json!({"method":"engine.execute","params":{"command":"ui.key","params":{"window":0,"key":"W"}}}),
            Duration::from_secs(2),
        )
        .unwrap();
        let request = live.requests.recv_timeout(Duration::from_secs(2)).expect("socket worker did not queue the request");
        let authority = request.authority.clone();
        let (send, receive) = mpsc::sync_channel(1);
        send.try_send(request).unwrap();
        live.requests = receive;
        drop(client);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !authority.cancelled() {
            assert!(Instant::now() < deadline, "socket worker did not publish peer disconnect");
            thread::sleep(Duration::from_millis(1));
        }
        h.run_steps(4);
        assert!(!h.state().automation.busy());
        assert!(h.state().views.active.schematic.tool.is_none());
    }
}

#[cfg(test)]
impl PcbApp {
    /// Deliver a synthetic, still-connected peer through the production native dispatcher.
    /// The returned closure disconnects that peer the way the socket worker does.
    pub(super) fn begin_test_live_request(&mut self, ctx: &egui::Context, body: Value) -> (Receiver<Value>, impl Fn() + use<>) {
        let live = self.live_control.get_or_insert_with(|| LiveControl::start(ctx).unwrap());
        let (reply, replies) = mpsc::sync_channel(1);
        let authority = Arc::new(RequestAuthority::default());
        let request = Request {
            body,
            deadline: Instant::now() + Duration::from_secs(10),
            reply,
            generation: live.current(),
            authority: authority.clone(),
            timing: None,
            warnings: Vec::new(),
        };
        self.run_live_request(ctx, request);
        (replies, move || authority.cancel())
    }
}

#[cfg(test)]
mod checker_tests {
    use super::*;
    /// Even a single filtered footprint uses the dedicated swap slot. A dropped peer or an edit
    /// revokes delivery; a fresh read and a worker-side lookup error both match headless results.
    #[test]
    fn swap_proposal_defers_preparation_and_rejects_busy_disconnected_and_stale_reads() {
        use pcbcraft_engine as engine;
        let ctx = egui::Context::default();
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({"create_board":true})).unwrap();
        let edit = |session: &mut Session, command, mut params: Value| {
            params["expected_revision"] = json!(session.revision());
            session.apply(command, &params).unwrap();
        };
        edit(&mut app.session, engine::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
        let symbol = app.session.project().unwrap().symbols()[0].id();
        edit(
            &mut app.session,
            engine::PLACE_FOOTPRINT,
            json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}),
        );
        edit(&mut app.session, engine::INITIALIZE_UPDATE_BASELINE, json!({}));
        let id = swap_proposal::PROPOSE_SWAPS;
        let params = json!({"limit":1,"footprints":[app.session.inspect()["project"]["board"]["footprints"][0]["id"]]});
        let expected = app.session.execute(id, &params).unwrap();
        let body = json!({"method":"engine.execute","params":{"command":id,"inspect":false,"params":params}});
        assert!(is_deferred_job(&body));
        let before = app.session.snapshot().unwrap();
        let (reply, disconnect) = app.begin_test_live_request(&ctx, body.clone());
        assert!(reply.try_recv().is_err() && app.remote_check.swap_queue.busy());
        let (retry, _) = app.begin_test_live_request(&ctx, body.clone());
        assert_eq!(retry.try_recv().unwrap()["code"], "busy");
        disconnect();
        app.poll_remote_check(&ctx);
        assert_eq!(reply.try_recv().unwrap()["code"], "cancelled");
        let (reply, _) = app.begin_test_live_request(&ctx, body.clone());
        app.poll_remote_check(&ctx);
        assert_eq!(reply.try_recv().unwrap()["result"], expected);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        let mut unknown = body.clone();
        unknown["params"]["params"]["footprints"] = json!(["footprint-99999"]);
        let (reply, _) = app.begin_test_live_request(&ctx, unknown);
        assert!(reply.try_recv().is_err() && app.remote_check.swap_queue.busy());
        app.poll_remote_check(&ctx);
        assert_eq!(reply.try_recv().unwrap()["code"], "not_found");
        let (reply, _) = app.begin_test_live_request(&ctx, body);
        edit(&mut app.session, engine::PLACE_RESISTOR, json!({"x_nm":10_000_000,"y_nm":0}));
        app.poll_remote_check(&ctx);
        assert_eq!(reply.try_recv().unwrap()["code"], "stale_revision");
        assert!(app.remote_check.idle());
    }

    /// A disconnected but undrained swap cannot prevent issuing a design ticket. While the
    /// ticket is retained, both the canceled read and its successor must still be serviced.
    #[test]
    fn swap_proposal_does_not_block_ticketed_checks() {
        let ctx = egui::Context::default();
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({"create_board":true})).unwrap();
        let swap = json!({"method":"engine.execute","params":{"command":swap_proposal::PROPOSE_SWAPS,"params":{}}});
        let (preview, disconnect) = app.begin_test_live_request(&ctx, swap.clone());
        disconnect();
        assert!(app.remote_check.swap_queue.busy());
        let ticket = |app: &mut PcbApp, params: Value| {
            let body = json!({"method":pcbcraft_mcp::design_check::METHOD,"params":params});
            app.begin_test_live_request(&ctx, body).0.try_recv().unwrap()
        };
        let started = ticket(&mut app, json!({"action":"start"}));
        assert_eq!(started["result"]["state"], "running");
        app.poll_remote_check(&ctx);
        assert_eq!(preview.try_recv().unwrap()["code"], "cancelled");
        let (next, _) = app.begin_test_live_request(&ctx, swap);
        assert!(app.remote_check.swap_queue.busy());
        for _ in 0..100 {
            app.poll_remote_check(&ctx);
        }
        // No accepted connectivity: the swap's own worker refusal, not the ticket's report.
        assert_eq!(next.try_recv().unwrap()["code"], "unavailable");
        let done = ticket(&mut app, json!({"action":"poll","job":started["result"]["job"]}));
        assert_eq!(done["result"]["state"], "completed");
        assert_eq!(done["result"]["design_check"]["total"], 0);
        assert!(app.remote_check.idle());
    }

    /// Deferred MCP reports preserve the existing response shape and never block a later edit.
    /// Revoked endpoints, deadlines and changed snapshots produce errors rather than stale passes.
    #[test]
    fn deferred_check_allows_edits_and_rejects_stale_expired_and_revoked_requests() {
        let ctx = egui::Context::default();
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({"create_board":true})).unwrap();
        app.live_control = Some(LiveControl::start(&ctx).unwrap());
        let request = |app: &PcbApp, expired: bool| {
            let (reply, receive) = mpsc::sync_channel(1);
            let deadline = if expired { Instant::now() - Duration::from_secs(1) } else { Instant::now() + Duration::from_secs(10) };
            (
                Request {
                    body: json!({"method":"engine.execute","params":{"command":pcbcraft_engine::CHECK_DESIGN,"params":{}}}),
                    deadline,
                    reply,
                    generation: app.live_control.as_ref().unwrap().current(),
                    authority: Arc::new(RequestAuthority::default()),
                    timing: None,
                    warnings: Vec::new(),
                },
                receive,
            )
        };
        let (r, reply) = request(&app, false);
        app.start_remote_check(&ctx, r, false);
        for _ in 0..100 {
            app.poll_remote_check(&ctx);
        }
        assert_eq!(reply.try_recv().unwrap()["result"]["design_check"]["total"], 0);
        let (r, reply) = request(&app, false);
        app.start_remote_check(&ctx, r, false);
        let rev = app.session.revision();
        app.session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":rev})).unwrap();
        for _ in 0..100 {
            app.poll_remote_check(&ctx);
        }
        let changed = reply.try_recv().unwrap();
        assert_eq!(changed["error"], "Design check canceled or request expired");
        assert_eq!(changed["code"], "stale_revision", "{changed}");
        assert_eq!(changed["details"], json!({"current_revision": rev + 1}));
        assert_eq!(app.session.revision(), rev + 1);
        let (r, reply) = request(&app, true);
        app.start_remote_check(&ctx, r, false);
        for _ in 0..100 {
            app.poll_remote_check(&ctx);
        }
        let expired = reply.try_recv().unwrap();
        assert_eq!(expired["error"], "Design check request expired");
        assert_eq!(expired["code"], "cancelled", "{expired}");
        let (r, reply) = request(&app, false);
        app.start_remote_check(&ctx, r, false);
        app.live_control = None;
        for _ in 0..100 {
            app.poll_remote_check(&ctx);
        }
        let revoked = reply.try_recv().unwrap();
        assert_eq!(revoked["code"], "cancelled");
        assert_eq!(revoked["error"], "Design check canceled or request expired");
        assert_eq!(app.session.revision(), rev + 1);
        assert!(!app.remote_check.queue.busy());
    }
}

#[cfg(test)]
mod fabrication_tests {
    use super::*;
    use pcbcraft_engine::board::setup::{LayerPurpose, Side};

    /// Build a large-input routed board (>1,000 tracks plus two named nets) so incremental
    /// neutral fabrication requires multiple 256-unit batches and cannot finish in one tick.
    fn large_neutral_fixture() -> (PcbApp, egui::Context, uuid::Uuid) {
        let ctx = egui::Context::default();
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({"create_board":true})).unwrap();
        app.session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":app.session.revision()})).unwrap();
        app.live_control = Some(LiveControl::start(&ctx).unwrap());
        let project = app.session.project().unwrap();
        let target = project.board_target().unwrap();
        let view = project.board_view(target).unwrap();
        let front = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
        let outline_layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
        let board = target.board;
        app.session
            .apply(
                pcbcraft_engine::ADD_DRAWING,
                &json!({"board":board,"layer":outline_layer,"closed":true,
                    "points":[{"x_nm":-5_000_000,"y_nm":-5_000_000},{"x_nm":30_000_000,"y_nm":-5_000_000},
                              {"x_nm":30_000_000,"y_nm":10_000_000},{"x_nm":-5_000_000,"y_nm":10_000_000}],
                    "expected_revision":app.session.revision()}),
            )
            .unwrap();
        for (row, name) in [(0_i64, "SIG_B"), (1_i64, "SIG_A")] {
            let y = row * 1_000_000;
            app.session
                .apply(
                    pcbcraft_engine::net_labels::ADD,
                    &json!({"name":name,"style":"global","x_nm":-50_000_000,"y_nm":y,"expected_revision":app.session.revision()}),
                )
                .unwrap();
            let net_target = app.session.project().unwrap().inspect_net_registry().unwrap()["nets"]
                .as_array()
                .unwrap()
                .iter()
                .find(|net| net["name"] == name)
                .map(|net| json!({"kind":"derived","anchor":net["anchor"]}))
                .unwrap();
            app.session
                .apply(pcbcraft_engine::ADD_VIA, &json!({"at":{"x_nm":0,"y_nm":y},"target":net_target,"expected_revision":app.session.revision()}))
                .unwrap();
        }
        for row in 0..4_i64 {
            let y = row * 1_000_000;
            let points: Vec<_> = (0..=255_i64).map(|i| json!({"x_nm":i * 100_000,"y_nm":y})).collect();
            let rev = app.session.revision();
            app.session
                .apply(pcbcraft_engine::ADD_TRACKS, &json!({"board":board,"layer":front,"width_nm":150_000,"points":points,"expected_revision":rev}))
                .unwrap();
        }
        assert_eq!(app.session.project().unwrap().boards().next().unwrap().tracks().len(), 4 * 255);
        (app, ctx, board)
    }

    fn neutral_request(app: &PcbApp, board: uuid::Uuid, expired: bool) -> (Request, Receiver<Value>, Arc<RequestAuthority>) {
        let (reply, receive) = mpsc::sync_channel(1);
        let authority = Arc::new(RequestAuthority::default());
        let deadline = if expired { Instant::now() - Duration::from_secs(1) } else { Instant::now() + Duration::from_secs(30) };
        let body = json!({
            "method": "engine.execute",
            "params": {"command": pcbcraft_engine::EXPORT_FABRICATION, "params": {"board": board, "neutral_net_names": true}, "inspect": false}
        });
        (
            Request {
                body,
                deadline,
                reply,
                generation: app.live_control.as_ref().unwrap().current(),
                authority: Arc::clone(&authority),
                timing: None,
                warnings: Vec::new(),
            },
            receive,
            authority,
        )
    }

    /// Opt-in live neutral fabrication captures the immutable board without completing on the
    /// editor thread, yields across bounded batches, matches synchronous execute, rejects
    /// overlapping requests with busy, and cancels mid-flight on disconnect, expiry, revoke or edit.
    #[test]
    fn deferred_neutral_fabrication_runs_incrementally_and_honors_cancellation() {
        let (mut app, ctx, board) = large_neutral_fixture();

        // Only opt-in `neutral_net_names: true` takes the deferred path; flag-off keeps its path.
        assert!(app.defer_fabrication(&json!({"method":"engine.execute","params":{"command":pcbcraft_engine::EXPORT_FABRICATION,"params":{"board":board,"neutral_net_names":true}}})));
        assert!(!app.defer_fabrication(
            &json!({"method":"engine.execute","params":{"command":pcbcraft_engine::EXPORT_FABRICATION,"params":{"board":board}}})
        ));
        assert!(!app.defer_fabrication(&json!({"method":"engine.execute","params":{"command":pcbcraft_engine::EXPORT_FABRICATION,"params":{"board":board,"neutral_net_names":false}}})));
        assert!(!app.defer_fabrication(&json!({"method":"engine.execute","params":{"command":pcbcraft_engine::EXPORT_FABRICATION,"params":{"board":board,"neutral_net_names":"true"}}})));

        // Start returns immediately without generating synchronously; one poll advances one bounded batch.
        let expected = app.session.execute(pcbcraft_engine::EXPORT_FABRICATION, &json!({"board":board,"neutral_net_names":true})).unwrap();
        let (first, reply, _) = neutral_request(&app, board, false);
        app.start_remote_fabrication(&ctx, first, false);
        assert!(app.remote_fabrication.queue.busy());
        assert!(reply.try_recv().is_err(), "export must not finish synchronously on start");
        app.poll_remote_fabrication(&ctx);
        assert!(app.remote_fabrication.queue.busy(), "large-input export must yield across bounded batches");
        assert!(reply.try_recv().is_err(), "one bounded poll must not finish a >1000-track export");

        // A second concurrent deferred export is refused with busy without disturbing the active one.
        let (second, busy_reply, _) = neutral_request(&app, board, false);
        app.start_remote_fabrication(&ctx, second, false);
        assert_eq!(busy_reply.try_recv().unwrap()["code"], "busy");

        // A hidden window must finish the same export without another painted frame.
        let mut polls = 1usize;
        let wire = loop {
            app.native_project_tick(&ctx, Duration::ZERO);
            polls += 1;
            if let Ok(wire) = reply.try_recv() {
                break wire;
            }
            assert!(polls < 500, "deferred neutral export did not complete");
        };
        assert!(polls > 3, "expected multiple bounded polls, got {polls}");
        assert!(!app.remote_fabrication.queue.busy());
        assert_eq!(wire["result"], expected);
        let top_text = wire["result"]["fabrication"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["name"].as_str().unwrap().ends_with("-F_Cu.gbr") || file["name"].as_str().unwrap().ends_with("-Top.gbr"))
            .unwrap()["contents"]
            .as_str()
            .unwrap();
        assert!(top_text.contains("%TO.N,N1*%") && top_text.contains("%TO.N,N2*%"));
        assert!(!top_text.contains("%TO.N,SIG_A*%") && !top_text.contains("%TO.N,SIG_B*%"));

        // Mid-flight peer disconnect (authority cancel) cancels immediately.
        let (r, reply, authority) = neutral_request(&app, board, false);
        app.start_remote_fabrication(&ctx, r, false);
        app.poll_remote_fabrication(&ctx);
        assert!(app.remote_fabrication.queue.busy());
        authority.cancel();
        app.poll_remote_fabrication(&ctx);
        let canceled = reply.try_recv().unwrap();
        assert_eq!(canceled["code"], "cancelled", "{canceled}");
        assert!(!app.remote_fabrication.queue.busy());

        // Mid-flight concurrent edit rejects with stale_revision carrying current_revision.
        let (r, reply, _) = neutral_request(&app, board, false);
        app.start_remote_fabrication(&ctx, r, false);
        app.poll_remote_fabrication(&ctx);
        let rev = app.session.revision();
        app.session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":rev})).unwrap();
        app.poll_remote_fabrication(&ctx);
        let stale = reply.try_recv().unwrap();
        assert_eq!(stale["code"], "stale_revision", "{stale}");
        assert_eq!(stale["details"], json!({"current_revision": rev + 1}));
        assert!(!app.remote_fabrication.queue.busy());

        // Expired deadline before start returns cancelled immediately.
        let (r, reply, _) = neutral_request(&app, board, true);
        app.start_remote_fabrication(&ctx, r, false);
        let expired = reply.try_recv().unwrap();
        assert_eq!(expired["code"], "cancelled", "{expired}");
        assert!(!app.remote_fabrication.queue.busy());

        // Recipe + neutral_net_names: true is refused immediately with invalid_params.
        let (reply_tx, recipe_reply) = mpsc::sync_channel(1);
        let bad = Request {
            body: json!({
                "method": "engine.execute",
                "params": {"command": pcbcraft_engine::EXPORT_FABRICATION, "params": {"board": board, "recipe": uuid::Uuid::from_u128(99), "neutral_net_names": true}}
            }),
            deadline: Instant::now() + Duration::from_secs(30),
            reply: reply_tx,
            generation: app.live_control.as_ref().unwrap().current(),
            authority: Arc::new(RequestAuthority::default()),
            timing: None,
            warnings: Vec::new(),
        };
        app.start_remote_fabrication(&ctx, bad, false);
        let refused = recipe_reply.try_recv().unwrap();
        assert_eq!(refused["code"], "invalid_params", "{refused}");
        assert!(!app.remote_fabrication.queue.busy());

        // Revoked live_control mid-flight cancels cleanly.
        let (r, reply, _) = neutral_request(&app, board, false);
        app.start_remote_fabrication(&ctx, r, false);
        app.poll_remote_fabrication(&ctx);
        app.live_control = None;
        app.poll_remote_fabrication(&ctx);
        let revoked = reply.try_recv().unwrap();
        assert_eq!(revoked["code"], "cancelled", "{revoked}");
        assert!(!app.remote_fabrication.queue.busy());
    }

    /// Wrapping a completed worker fabrication report and forming the live reply must move the
    /// owned `Value` rather than re-serializing every file string on the editor thread.
    #[test]
    fn wrap_fabrication_result_moves_file_contents_without_copying() {
        let contents = "G04 fabrication payload*\n".repeat(128);
        let before = contents.as_ptr();
        let mut file = serde_json::Map::with_capacity(2);
        file.insert("name".into(), Value::from("board-Top.gbr"));
        file.insert("contents".into(), Value::String(contents));
        let mut fabrication = serde_json::Map::with_capacity(1);
        fabrication.insert("files".into(), Value::Array(vec![Value::Object(file)]));
        let fabrication = Value::Object(fabrication);
        assert!(std::ptr::eq(fabrication["files"][0]["contents"].as_str().unwrap().as_ptr(), before));

        let wrapped = wrap_fabrication_result(42, fabrication);
        assert_eq!(wrapped["revision"], json!(42));
        assert!(std::ptr::eq(wrapped["fabrication"]["files"][0]["contents"].as_str().unwrap().as_ptr(), before));

        let request = json!({
            "method": "engine.execute",
            "params": {"command": pcbcraft_engine::EXPORT_FABRICATION, "params": {"neutral_net_names": true}}
        });
        let wire = success_reply(&request, wrapped);
        assert_eq!(wire["result"]["revision"], json!(42));
        assert!(std::ptr::eq(wire["result"]["fabrication"]["files"][0]["contents"].as_str().unwrap().as_ptr(), before));
    }
}

#[cfg(test)]
mod copper_tests {
    use super::*;
    use pcbcraft_engine::board::setup::{LayerPurpose, Side};
    use std::net::{Ipv4Addr, TcpStream};

    /// Exercise the real wire limit after a committed copper edit. Pad only the inspection
    /// to avoid constructing a huge board just to hit the socket boundary.
    #[test]
    fn oversized_edit_keeps_created_ids_on_the_live_socket() {
        use craft_control::loopback::Connection;
        for timed in [false, true] {
            let (mut app, ctx, mut body) = fixture();
            body["params"].as_object_mut().unwrap().remove("inspect");
            if timed {
                body[WIRE_TIMING_KEY] = true.into();
            }
            let live = app.live_control.as_ref().unwrap();
            let timeout = Duration::from_secs(10);
            let mut peer = Connection::connect(live.port, &live.token, body, timeout).unwrap();
            let request = live.requests.recv_timeout(timeout).unwrap();
            let before = app.session.revision();
            let mut result = request.dispatch(&mut app, &ctx).unwrap();
            assert_eq!(app.session.revision(), before + 1);
            assert!(result["project"].is_object());
            let ids = result["track_ids"].clone();
            assert_eq!(ids.as_array().unwrap().len(), 1);
            result["project"]["padding"] = Value::String("x".repeat(pcbcraft_mcp::live::MAX_REPLY_BYTES));
            request.answer(Ok(result));
            let reply = peer.receive(pcbcraft_mcp::live::MAX_REPLY_BYTES).unwrap().unwrap();
            assert_eq!(reply["result"]["revision"], before + 1);
            assert_eq!(reply["result"]["track_ids"], ids);
            assert_eq!(reply["result"]["inspection_omitted"], true);
            assert!(reply["result"].get("project").is_none());
            assert_eq!(reply.get(WIRE_TIMING_KEY).is_some(), timed);
            app.session.apply("edit.undo", &Value::Null).unwrap();
            assert!(app.session.project().unwrap().boards().next().unwrap().tracks().is_empty());
        }
    }

    /// Existing commands provide a board and front copper for top-side pads. The layer
    /// catalog is sorted by ID, so its first copper layer can be the back.
    fn fixture() -> (PcbApp, egui::Context, Value) {
        let ctx = egui::Context::default();
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({"create_board":true})).unwrap();
        app.session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":app.session.revision()})).unwrap();
        app.live_control = Some(LiveControl::start(&ctx).unwrap());
        let p = app.session.project().unwrap();
        let view = p.board_view(p.board_target().unwrap()).unwrap();
        let layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
        let body = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::ADD_TRACKS,"inspect":false,"params":{
            "board":view.target.board,"layer":layer,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":1_000_000,"y_nm":0}],"expected_revision":app.session.revision()}}});
        (app, ctx, body)
    }
    /// Keep the request's response and cancellation authority available for failure-path tests.
    fn request(app: &PcbApp, body: Value) -> (Request, Receiver<Value>, Arc<RequestAuthority>) {
        let (reply, receive) = mpsc::sync_channel(1);
        let authority = Arc::new(RequestAuthority::default());
        (
            Request {
                body,
                deadline: Instant::now() + Duration::from_secs(10),
                reply,
                generation: app.live_control.as_ref().unwrap().current(),
                authority: authority.clone(),
                timing: None,
                warnings: Vec::new(),
            },
            receive,
            authority,
        )
    }
    /// The actual deferred live caller must not publish a denied Apply or replace its review.
    #[test]
    fn deferred_library_adoption_denied_commit_preserves_the_current_review() {
        use pcbcraft_engine::library::sources::{APPLY_ADOPTION, PREVIEW_ADOPTION};
        let (mut app, ctx, _) = fixture();
        crate::library_workspace::place_reviewable_symbol(&mut app, true);
        let before = app.session.snapshot().unwrap();
        let revision = app.session.revision();
        let id = before.components().next().unwrap().id();
        let params = json!({"instances":[id],"expected_revision":revision});
        let review = app.session.execute(PREVIEW_ADOPTION, &params).unwrap();
        let send = |app: &mut PcbApp, command, params, deny_grant| {
            let body = json!({"method":"engine.execute","params":{"command":command,"params":params}});
            assert!(is_adoption(&body));
            let (request, reply, authority) = request(app, body);
            if deny_grant {
                assert!(authority.grant_commit(request.deadline)); // No second grant; not yet expired.
            }
            app.start_remote_adoption(&ctx, request, false);
            assert!(app.remote_adoption.busy());
            assert_eq!(app.session.revision(), revision);
            assert!(matches!(reply.try_recv(), Err(mpsc::TryRecvError::Empty)));
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                // Hidden windows must retire both denied and successful requests without painting.
                app.native_project_tick(&ctx, Duration::ZERO);
                if let Ok(reply) = reply.try_recv() {
                    assert!(!app.remote_adoption.busy());
                    break reply;
                }
                assert!(Instant::now() < deadline, "timed out waiting for deferred library adoption");
                thread::sleep(Duration::from_millis(1));
            }
        };
        assert_eq!(send(&mut app, PREVIEW_ADOPTION, params.clone(), true)["code"], "cancelled");
        assert_eq!(app.session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        let mut apply = params;
        apply["preview"] = review["preview"].clone();
        assert_eq!(send(&mut app, APPLY_ADOPTION, apply.clone(), true)["code"], "cancelled");
        assert_eq!(app.session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert_eq!(send(&mut app, APPLY_ADOPTION, apply, false)["result"]["applied"], true);
        assert_eq!(app.session.revision(), revision + 1);
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
    }

    /// The live Apply reply limit counts `model_not_embedded` warnings before publication:
    /// a limit fitting the report alone refuses with `cap_exceeded`, keeps the revision and
    /// review token intact, and an exact-fit limit succeeds with the same token.
    #[test]
    fn deferred_library_adoption_reply_limit_counts_model_warnings() {
        use pcbcraft_engine::{
            library::{
                parts::{BOUND_PART_FORMAT, ModelRecord, Reference},
                sources::{APPLY_ADOPTION, LOAD, PREVIEW_ADOPTION, part_digest},
            },
            part_instances::PLACE_PART,
        };
        let (mut app, ctx, _) = fixture();
        let original: Value = serde_json::from_str(include_str!("../../../examples/native-parts/parts/resistor.json")).unwrap();
        let mut newer = original.clone();
        newer["format"] = json!(BOUND_PART_FORMAT);
        newer["revision"] = json!(2);
        newer["packages"]["0603"]["model"] = json!({"kind":"library","definition":{"library":"parts-demo","id":"resistor-body","revision":1},
            "alignment":{"rotation_mdeg":{"x":0,"y":0,"z":90000}}});
        let record: ModelRecord = serde_json::from_value(json!({"format":"pcbcraft-model/1","library":"parts-demo","id":"resistor-body",
            "revision":1,"name":"resistor-body","license":"CC0-1.0","source":{"kind":"original","reference":"pcbcraft","locator":"tests"},
            "redistribution":"not_allowed","geometry":{"kind":"step","sha256":"ab".repeat(32),"size_bytes":10}}))
        .unwrap();
        let documents = json!({
            "library.json":include_str!("../../../examples/native-parts/library.json"),
            "symbols/resistor.json":include_str!("../../../examples/native-parts/symbols/resistor.json"),
            "footprints/resistor-0603.json":include_str!("../../../examples/native-parts/footprints/resistor-0603.json"),
            "categories/resistor.json":include_str!("../../../examples/native-parts/categories/resistor.json"),
            "parts/resistor.json":original.to_string(),
            "parts/resistor-r2.json":newer.to_string(),
            "models/resistor-body.json":record.encode().unwrap(),
        });
        app.session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
        let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
        let digest = part_digest(app.session.libraries().resolve_part(&reference).unwrap());
        app.session
            .apply(
                PLACE_PART,
                &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,"definition_digest":digest,
                "package":"0603","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
            )
            .unwrap();
        app.session.apply("project.set_model_storage", &json!({"default":"embed","expected_revision":app.session.revision()})).unwrap();
        let part = app.session.project().unwrap().components().next().unwrap().id();
        let before = app.session.snapshot().unwrap();
        let revision = app.session.revision();
        let review = app.session.execute(PREVIEW_ADOPTION, &json!({"instances":[part],"expected_revision":revision})).unwrap();
        let apply_params = json!({"instances":[part],"expected_revision":revision,"preview":review["preview"]});
        let probe = app.session.prepare_library_adoption(APPLY_ADOPTION, apply_params.clone()).unwrap().run(&AtomicBool::new(false)).unwrap();
        let report_only_size = serde_json::to_vec(&json!({"result": probe.report()})).unwrap().len();
        let notices = probe.model_notices();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0]["code"], "model_not_embedded");
        let full_size = serde_json::to_vec(&json!({"result": probe.report(), "warnings": notices})).unwrap().len();
        assert!(full_size > report_only_size);

        let send = |app: &mut PcbApp| {
            let body = json!({"method":"engine.execute","params":{"command":APPLY_ADOPTION,"params":apply_params}});
            let (req, reply, _) = request(app, body);
            app.start_remote_adoption(&ctx, req, false);
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                app.poll_remote_adoption(&ctx);
                if let Ok(answer) = reply.try_recv() {
                    break answer;
                }
                assert!(Instant::now() < deadline, "timed out waiting for deferred library adoption");
                thread::sleep(Duration::from_millis(1));
            }
        };

        // Report alone fits, but the complete reply with model_not_embedded does not.
        app.remote_adoption.reply_limit = Some(report_only_size);
        let refused = send(&mut app);
        assert_eq!(refused["code"], "cap_exceeded", "{refused}");
        assert_eq!(app.session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));

        // One byte short of the complete reply still refuses without consuming the token.
        app.remote_adoption.reply_limit = Some(full_size - 1);
        let refused = send(&mut app);
        assert_eq!(refused["code"], "cap_exceeded", "{refused}");
        assert_eq!(app.session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));

        // Exact-fit limit succeeds with the same review token and carries the model warning.
        app.remote_adoption.reply_limit = Some(full_size);
        let applied = send(&mut app);
        assert_eq!(applied["result"]["applied"], true, "{applied}");
        assert_eq!(app.session.revision(), revision + 1);
        assert_eq!(serde_json::to_vec(&applied).unwrap().len(), full_size);
        let warnings = applied["warnings"].as_array().unwrap_or_else(|| panic!("no warnings: {applied}"));
        assert_eq!(warnings.len(), 1, "{applied}");
        assert_eq!(warnings[0]["code"], "model_not_embedded");
        assert_eq!(warnings[0]["reason"], "redistribution: not_allowed");
    }

    /// The native request path captures large Apply jobs without a synchronous commit. In the
    /// test scheduler one poll runs at most one 256-record batch, and disconnects cannot publish.
    #[test]
    fn large_board_live_footprint_revision_defers_and_bounds_editor_work() {
        use pcbcraft_engine::{
            APPLY_FOOTPRINT_REVISION, ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, PLACE_SYMBOL,
            authoring::{
                Item, Kind, Primitive,
                publishing::{new_library, prepare},
            },
            library::sources::{LOAD, PREVIEW_FOOTPRINT_REVISION, symbol_digest},
            persistence::{decode_documents, encode_documents},
        };
        let (mut app, ctx, copper) = fixture();
        let manifest = new_library("live-pad-test", "Live pad test", "MIT OR Apache-2.0").unwrap();
        let symbol = prepare(Arc::new(Item::new(Kind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
        let first = prepare(Arc::new(Item::new(Kind::Footprint).unwrap()), &manifest, 0, None, false).unwrap();
        let mut next = first.item().as_ref().clone();
        let Primitive::Pad { pad } = next.objects.get_mut(&2).unwrap() else { panic!("expected authored pad 2") };
        pad.center.x_nm += 200_000;
        let second = prepare(Arc::new(next), &manifest, 1, Some(1), false).unwrap();
        let mut documents = symbol.documents().clone();
        documents.extend(first.documents().clone());
        documents.extend(second.documents().clone());
        documents.insert("library.json".into(), manifest);
        app.session.execute(LOAD, &json!({"source":"live-pad-test","documents":documents})).unwrap();
        let draft = symbol.item();
        let symbol = app.session.libraries().symbol(&draft.library, &draft.id, draft.revision).unwrap();
        let footprint = first.item().footprint().unwrap();
        app.session
            .apply(
                PLACE_SYMBOL,
                &json!({"library":symbol.library,"definition":symbol.id,"definition_revision":1,
            "definition_digest":symbol_digest(&symbol).unwrap(),"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
            )
            .unwrap();
        let part = app.session.project().unwrap().components().next().unwrap().id();
        app.session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({"component":part,"library":footprint.library,"definition":footprint.id,
            "definition_revision":1,"mapping":{"1":"1","2":"2"},"expected_revision":app.session.revision()}),
            )
            .unwrap();
        app.session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":part,"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()})).unwrap();
        let mut track = copper["params"]["params"].clone();
        track["expected_revision"] = json!(app.session.revision());
        track["points"] = json!([{"x_nm":0,"y_nm":10_000_000},{"x_nm":1_000_000,"y_nm":10_000_000}]);
        app.session.apply(pcbcraft_engine::ADD_TRACKS, &track).unwrap();
        // Seed one saved fixture without simulating thousands of route and undo gestures.
        const TRACKS: usize = 4096;
        let snapshot = app.session.snapshot().unwrap();
        let board_path = snapshot.board_document_path().unwrap();
        let mut files = encode_documents(snapshot).unwrap();
        let mut board: Value = serde_json::from_slice(&files[&board_path]).unwrap();
        let seed: pcbcraft_engine::board::track::Track = serde_json::from_value(board["tracks"][0].clone()).unwrap();
        board["tracks"] = json!(
            (1..=TRACKS)
                .map(|i| {
                    let offset = 180_000 * i as i64;
                    let mut track = seed.clone();
                    track.id = uuid::Uuid::from_u128(i as u128);
                    track.start.y_nm += offset;
                    track.end.y_nm += offset;
                    track
                })
                .collect::<Vec<_>>()
        );
        files.insert(board_path, serde_json::to_vec(&board).unwrap());
        app.session.open_snapshot(decode_documents(&files).unwrap());
        let before = app.session.snapshot().unwrap();
        let target = before.board_target().unwrap();
        let revision = app.session.revision();
        let report = app.session.execute(PREVIEW_FOOTPRINT_REVISION, &json!({"board":target.board,"part_instance":part})).unwrap();
        let body = json!({"method":"engine.execute","params":{"command":APPLY_FOOTPRINT_REVISION,"inspect":false,"params":{
            "board":target.board,"part_instance":part,"expected_revision":revision,"acceptance":report["acceptance"],"mapping":{"1":"1","2":"2"}}}});
        assert!(app.defer_copper(&body));
        let (r, canceled, authority) = request(&app, body.clone());
        app.start_remote_copper(&ctx, r, false);
        assert_eq!(canceled.try_recv(), Err(mpsc::TryRecvError::Empty));
        authority.cancel();
        app.poll_remote_copper(&ctx);
        assert_eq!(canceled.try_recv().unwrap()["code"], "cancelled");
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));

        let (r, reply, _) = request(&app, body);
        app.start_remote_copper(&ctx, r, false);
        let (batches, result) = (1..=32)
            .find_map(|batches| {
                app.poll_remote_copper(&ctx);
                reply.try_recv().ok().map(|result| (batches, result))
            })
            .expect("4096 tracks must complete within 32 worker batches of at most 256 records");
        assert!(batches > TRACKS / 256);
        assert_eq!(result["result"], json!({"revision":revision+1}));
        assert_eq!(app.session.project().unwrap().board_view(target).unwrap().tracks().len(), TRACKS);
    }

    /// The copper fixture with a demo library whose resistor revision 2 pins a model record
    /// that forbids redistribution, so Embed cannot copy its bytes.
    fn restricted_model_app() -> (PcbApp, egui::Context) {
        use pcbcraft_engine::library::{
            parts::{BOUND_PART_FORMAT, ModelRecord},
            sources::LOAD,
        };
        let (mut app, ctx, _) = fixture();
        let original: Value = serde_json::from_str(include_str!("../../../examples/native-parts/parts/resistor.json")).unwrap();
        let mut footprint: Value = serde_json::from_str(include_str!("../../../examples/native-parts/footprints/resistor-0603.json")).unwrap();
        footprint["revision"] = json!(2);
        let mut newer = original.clone();
        newer["format"] = json!(BOUND_PART_FORMAT);
        newer["revision"] = json!(2);
        newer["packages"]["0603"]["footprint"]["revision"] = json!(2);
        newer["packages"]["0603"]["model"] = json!({"kind":"library","definition":{"library":"parts-demo","id":"resistor-body","revision":1},
            "alignment":{"rotation_mdeg":{"x":0,"y":0,"z":90000}}});
        let record: ModelRecord = serde_json::from_value(json!({"format":"pcbcraft-model/1","library":"parts-demo","id":"resistor-body",
            "revision":1,"name":"resistor-body","license":"CC0-1.0","source":{"kind":"original","reference":"pcbcraft","locator":"tests"},
            "redistribution":"not_allowed","geometry":{"kind":"step","sha256":"ab".repeat(32),"size_bytes":10}}))
        .unwrap();
        let documents = json!({
            "library.json":include_str!("../../../examples/native-parts/library.json"),
            "symbols/resistor.json":include_str!("../../../examples/native-parts/symbols/resistor.json"),
            "footprints/resistor-0603.json":include_str!("../../../examples/native-parts/footprints/resistor-0603.json"),
            "footprints/resistor-0603-r2.json":footprint.to_string(),
            "categories/resistor.json":include_str!("../../../examples/native-parts/categories/resistor.json"),
            "parts/resistor.json":original.to_string(),
            "parts/resistor-r2.json":newer.to_string(),
            "models/resistor-body.json":record.encode().unwrap(),
        });
        app.session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
        (app, ctx)
    }

    /// A block model refusal counts toward the wire limit even for a compact reply.
    #[test]
    fn deferred_block_budgets_and_delivers_model_warning() {
        use pcbcraft_engine::{
            clipboard::blocks::{CAPTURE, INSERT},
            library::{parts::Reference, sources::part_digest},
            part_instances::PLACE_PART,
        };
        let (mut app, ctx) = restricted_model_app();
        let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 2 };
        let digest = part_digest(app.session.libraries().resolve_part(&reference).unwrap());
        app.session
            .apply(
                PLACE_PART,
                &json!({"library":"parts-demo","definition":"resistor","definition_revision":2,
            "definition_digest":digest,"package":"0603","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
            )
            .unwrap();
        let capture = app.session.execute(CAPTURE, &json!({"name":"Model","expected_revision":app.session.revision()})).unwrap();
        app.session.apply("edit.undo", &Value::Null).unwrap();
        app.session.apply("project.set_model_storage", &json!({"default":"embed","expected_revision":app.session.revision()})).unwrap();
        let revision = app.session.revision();
        let body = json!({"method":"engine.execute","params":{"command":INSERT,"inspect":false,"params":{
            "text":capture["block"],"x_nm":0,"y_nm":0,"expected_revision":revision}}});
        for limit in [Some(64), None] {
            app.remote_block.reply_limit = limit;
            let (r, reply, _) = request(&app, body.clone());
            app.start_remote_block(&ctx, r, false);
            let deadline = Instant::now() + Duration::from_secs(10);
            let answer = loop {
                app.poll_remote_block(&ctx);
                if let Ok(answer) = reply.try_recv() {
                    break answer;
                }
                assert!(Instant::now() < deadline);
                thread::yield_now();
            };
            if limit.is_some() {
                assert_eq!(answer["code"], "cap_exceeded", "{answer}");
                assert_eq!(app.session.revision(), revision);
            } else {
                assert!(app.session.revision() > revision, "{answer}");
                assert_eq!(answer["warnings"][0]["code"], "model_not_embedded");
                assert_eq!(answer["warnings"][0]["reason"], "redistribution: not_allowed");
            }
        }
    }

    /// A deferred footprint revision that pins a model it cannot embed answers with the same
    /// `model_not_embedded` warning as a synchronous edit, with inspection off.
    #[test]
    fn deferred_footprint_revision_reply_carries_model_warnings() {
        use pcbcraft_engine::{
            APPLY_FOOTPRINT_REVISION, PLACE_ASSIGNED_FOOTPRINT,
            library::{
                parts::Reference,
                sources::{PREVIEW_FOOTPRINT_REVISION, part_digest},
            },
            part_instances::PLACE_PART,
        };
        let (mut app, ctx) = restricted_model_app();
        let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
        let digest = part_digest(app.session.libraries().resolve_part(&reference).unwrap());
        app.session
            .apply(
                PLACE_PART,
                &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,"definition_digest":digest,
                "package":"0603","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
            )
            .unwrap();
        let part = app.session.project().unwrap().components().next().unwrap().id();
        app.session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":part,"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()})).unwrap();
        app.session.apply("project.set_model_storage", &json!({"default":"embed","expected_revision":app.session.revision()})).unwrap();
        let board = app.session.project().unwrap().board_target().unwrap().board;
        let report = app.session.execute(PREVIEW_FOOTPRINT_REVISION, &json!({"board":board,"part_instance":part})).unwrap();
        let body = json!({"method":"engine.execute","params":{"command":APPLY_FOOTPRINT_REVISION,"inspect":false,"params":{
            "board":board,"part_instance":part,"expected_revision":app.session.revision(),"acceptance":report["acceptance"],
            "mapping":{"1":"1","2":"2"}}}});
        assert!(app.defer_copper(&body));
        let (r, reply, _) = request(&app, body);
        app.start_remote_copper(&ctx, r, false);
        let answer = (0..64)
            .find_map(|_| {
                app.poll_remote_copper(&ctx);
                reply.try_recv().ok()
            })
            .expect("the footprint revision finishes within 64 worker batches");
        assert_eq!(answer["result"]["revision"], json!(app.session.revision()), "{answer}");
        let warnings = answer["warnings"].as_array().unwrap_or_else(|| panic!("no warnings: {answer}"));
        assert_eq!(warnings.len(), 1, "{answer}");
        assert_eq!(warnings[0]["code"], "model_not_embedded");
        assert_eq!(warnings[0]["reason"], "redistribution: not_allowed");
    }

    /// A live `pcb.apply_footprint_revisions` batch takes the same deferred edit path as the single
    /// command: it is held for the worker, publishes one revision and keeps the model warnings.
    #[test]
    fn deferred_footprint_revision_batch_runs_from_a_live_window() {
        use pcbcraft_engine::{
            APPLY_FOOTPRINT_REVISIONS, PLACE_ASSIGNED_FOOTPRINT,
            library::{
                parts::Reference,
                sources::{PREVIEW_FOOTPRINT_REVISION, part_digest},
            },
            part_instances::PLACE_PART,
        };
        let (mut app, ctx) = restricted_model_app();
        let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
        let digest = part_digest(app.session.libraries().resolve_part(&reference).unwrap());
        app.session
            .apply(
                PLACE_PART,
                &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,"definition_digest":digest,
                "package":"0603","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
            )
            .unwrap();
        let part = app.session.project().unwrap().components().next().unwrap().id();
        app.session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":part,"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()})).unwrap();
        app.session.apply("project.set_model_storage", &json!({"default":"embed","expected_revision":app.session.revision()})).unwrap();
        let board = app.session.project().unwrap().board_target().unwrap().board;
        let report = app.session.execute(PREVIEW_FOOTPRINT_REVISION, &json!({"board":board,"part_instance":part})).unwrap();
        let revision = app.session.revision();
        let body = json!({"method":"engine.execute","params":{"command":APPLY_FOOTPRINT_REVISIONS,"inspect":false,"params":{
            "board":board,"expected_revision":revision,
            "updates":[{"part_instance":part,"acceptance":report["acceptance"],"mapping":{"1":"1","2":"2"}}]}}});
        assert!(app.defer_copper(&body));
        let (r, reply, _) = request(&app, body);
        app.start_remote_copper(&ctx, r, false);
        let answer = (0..64)
            .find_map(|_| {
                app.poll_remote_copper(&ctx);
                reply.try_recv().ok()
            })
            .expect("the footprint revision batch finishes within 64 worker batches");
        assert_eq!(answer["result"]["revision"], json!(revision + 1), "{answer}");
        assert_eq!(app.session.revision(), revision + 1);
        let warnings = answer["warnings"].as_array().unwrap_or_else(|| panic!("no warnings: {answer}"));
        assert_eq!(warnings[0]["code"], "model_not_embedded", "{answer}");
    }

    /// An Assistant edit run on the editor thread that pins a model it cannot embed answers with
    /// the same `model_not_embedded` warning as live MCP, with inspection off.
    #[test]
    fn assistant_edit_reply_carries_model_warnings() {
        use pcbcraft_engine::{
            library::{parts::Reference, sources::part_digest},
            part_instances::PLACE_PART,
        };
        let (mut app, ctx) = restricted_model_app();
        app.session.apply("project.set_model_storage", &json!({"default":"embed","expected_revision":app.session.revision()})).unwrap();
        let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 2 };
        let digest = part_digest(app.session.libraries().resolve_part(&reference).unwrap());
        let body = json!({"method":"engine.execute","params":{"command":PLACE_PART,"inspect":false,"params":{
            "library":"parts-demo","definition":"resistor","definition_revision":2,"definition_digest":digest,
            "package":"0603","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}}});
        let (r, reply, _) = request(&app, body);
        app.run_chat_request(&ctx, r);
        let answer = reply.try_recv().unwrap();
        assert_eq!(answer["result"]["revision"], json!(app.session.revision()), "{answer}");
        let warnings = answer["warnings"].as_array().unwrap_or_else(|| panic!("no warnings: {answer}"));
        assert_eq!(warnings.len(), 1, "{answer}");
        assert_eq!(warnings[0]["code"], "model_not_embedded");
        assert_eq!(warnings[0]["reason"], "redistribution: not_allowed");
    }

    /// Without a board a group edit runs in the receiving frame, so it must take the commit grant
    /// itself: an abandoned request publishes nothing, and a granted one is waited for.
    #[test]
    fn schematic_group_edits_publish_only_with_the_commit_grant() {
        use pcbcraft_engine::board::matching_groups::CREATE;
        let (mut app, ctx, _) = fixture();
        app.session.apply("project.new", &json!({"create_board":false})).unwrap();
        for (index, name) in ["RXD0", "RX_CLK"].into_iter().enumerate() {
            let revision = app.session.revision();
            let label = json!({"name":name,"style":"local","x_nm":index as i64 * 2_540_000,"y_nm":0,"expected_revision":revision});
            app.session.apply(pcbcraft_engine::net_labels::ADD, &label).unwrap();
        }
        let members: Vec<Value> = app.session.inspect()["project"]["net_registry"]["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|record| json!({"kind":"net","net":record["id"]}))
            .collect();
        let before = app.session.snapshot().unwrap();
        let body = |dry_run: bool| {
            json!({"method":"engine.execute","params":{"command":CREATE,"inspect":false,"params":{
                "expected_revision":app.session.revision(),"name":"RGMII RX","members":members,
                "tolerance":{"kind":"absolute","length_nm":1_000_000},"dry_run":dry_run}}})
        };
        let (preview, create) = (body(true), body(false));

        // A request its socket has given up on publishes nothing; a dry run needs no grant.
        let (r, _, authority) = request(&app, create.clone());
        authority.cancel();
        assert_eq!(r.dispatch(&mut app, &ctx).unwrap_err().code(), ErrorCode::Cancelled.as_str());
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        let (r, _, authority) = request(&app, preview);
        assert_eq!(r.dispatch(&mut app, &ctx).unwrap()["dry_run"], json!(true));
        assert!(authority.grant_commit(Instant::now() + Duration::from_secs(10)), "a preview leaves the grant unspent");

        // Once the edit holds its grant, the socket waits for the answer past the deadline.
        let (r, _, authority) = request(&app, create);
        assert_eq!(r.dispatch(&mut app, &ctx).unwrap()["board"], Value::Null);
        assert_eq!(app.session.project().unwrap().matching_groups().len(), 1);
        assert!(authority.next_wait(Instant::now()).is_some());
    }

    /// Matching-group edits, dry runs included, run their board size check on the edit worker
    /// rather than in the editor frame. A dry run publishes nothing, an edit whose project changes
    /// while it is pending is refused as stale without publishing, and a current edit publishes
    /// once with the engine's own reply.
    #[test]
    fn matching_group_edits_prepare_on_the_edit_worker() {
        use pcbcraft_engine::board::matching_groups::{CREATE, INSPECT, UPDATE};
        let (mut app, ctx, _) = fixture();
        for (index, name) in ["RXD0", "RX_CLK"].into_iter().enumerate() {
            let revision = app.session.revision();
            let label = json!({"name":name,"style":"local","x_nm":index as i64 * 2_540_000,"y_nm":0,"expected_revision":revision});
            app.session.apply(pcbcraft_engine::net_labels::ADD, &label).unwrap();
        }
        let members: Vec<Value> = app.session.inspect()["project"]["net_registry"]["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|record| json!({"kind":"net","net":record["id"]}))
            .collect();
        assert_eq!(members.len(), 2);
        let body = |dry_run: bool, revision: u64| {
            json!({"method":"engine.execute","params":{"command":CREATE,"inspect":false,"params":{
                "expected_revision":revision,"name":"RGMII RX","members":members,
                "tolerance":{"kind":"absolute","length_nm":1_000_000},"dry_run":dry_run}}})
        };
        let finish = |app: &mut PcbApp, reply: &Receiver<Value>| {
            (0..64)
                .find_map(|_| {
                    app.poll_remote_copper(&ctx);
                    reply.try_recv().ok()
                })
                .expect("a matching group edit finishes within 64 worker batches")
        };

        let revision = app.session.revision();
        let before = app.session.snapshot().unwrap();
        assert!(app.defer_copper(&body(true, revision)));
        assert!(app.defer_copper(&body(false, revision)));
        let board = std::mem::take(&mut app.session);
        app.session.apply("project.new", &json!({"create_board":false})).unwrap();
        assert!(!app.defer_copper(&body(false, revision)), "a schematic-only edit has no board document to measure");
        app.session = board;
        let (r, reply, _) = request(&app, body(true, revision));
        app.start_remote_copper(&ctx, r, false);
        assert_eq!(reply.try_recv(), Err(mpsc::TryRecvError::Empty), "the size check does not run in the receiving frame");
        let preview = finish(&mut app, &reply);
        assert_eq!(preview["result"]["dry_run"], json!(true), "{preview}");
        assert_eq!(preview["result"]["revision"], json!(revision));
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));

        let (r, reply, _) = request(&app, body(false, revision));
        app.start_remote_copper(&ctx, r, false);
        let label = json!({"name":"LATE","style":"local","x_nm":20_000_000,"y_nm":0,"expected_revision":revision});
        app.session.apply(pcbcraft_engine::net_labels::ADD, &label).unwrap();
        let changed = app.session.snapshot().unwrap();
        let stale = finish(&mut app, &reply);
        assert_eq!(stale["code"], "stale_revision", "{stale}");
        assert_eq!(stale["details"], json!({"current_revision": revision + 1}));
        assert!(Arc::ptr_eq(&changed, &app.session.snapshot().unwrap()));

        let revision = app.session.revision();
        let (r, reply, _) = request(&app, body(false, revision));
        app.start_remote_copper(&ctx, r, false);
        let created = finish(&mut app, &reply);
        assert_eq!(created["result"]["revision"], json!(revision + 1), "{created}");
        assert_eq!(created["result"]["dry_run"], json!(false));
        let listed = app.session.execute(INSPECT, &json!({})).unwrap();
        assert_eq!(listed["matching_groups"][0]["id"], created["result"]["matching_group"]["id"]);

        // An update equal to the stored group is not effectful: it answers without the commit
        // grant, which this request has already spent, and publishes nothing.
        let revision = app.session.revision();
        let unchanged = app.session.snapshot().unwrap();
        let mut equal = body(false, revision);
        equal["params"]["command"] = json!(UPDATE);
        equal["params"]["params"]["group"] = created["result"]["matching_group"]["id"].clone();
        let (r, reply, authority) = request(&app, equal);
        assert!(authority.grant_commit(Instant::now() + Duration::from_secs(10)));
        app.start_remote_copper(&ctx, r, false);
        let kept = finish(&mut app, &reply);
        assert_eq!(kept["result"]["revision"], json!(revision), "{kept}");
        assert_eq!(kept["result"]["matching_group"], created["result"]["matching_group"]);
        assert!(Arc::ptr_eq(&unchanged, &app.session.snapshot().unwrap()));

        // A refusal produced on the worker keeps its code and reason and publishes nothing.
        let mut duplicate = body(false, revision);
        duplicate["params"]["params"]["members"] = json!([members[0], members[0]]);
        let (r, reply, _) = request(&app, duplicate);
        app.start_remote_copper(&ctx, r, false);
        let refused = finish(&mut app, &reply);
        assert_eq!(refused["code"], "invalid_params", "{refused}");
        assert_eq!(refused["details"]["reason"], "duplicate_member");
        assert!(Arc::ptr_eq(&unchanged, &app.session.snapshot().unwrap()));
    }

    /// Both deferred command paths refuse a mismatched pin without queuing work or editing.
    #[test]
    fn version_pins_reach_deferred_checks_and_copper_preparation() {
        use pcbcraft_engine::command_api::COMMAND_API_VERSION;
        let (mut app, ctx, mut copper) = fixture();
        let version = COMMAND_API_VERSION + 1;
        let revision = app.session.revision();
        copper["params"]["version"] = json!(version);
        let check = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::CHECK_DESIGN,"version":version}});
        let (r, check_reply, _) = request(&app, check);
        app.start_remote_check(&ctx, r, false);
        let (r, copper_reply, _) = request(&app, copper);
        app.start_remote_copper(&ctx, r, false);
        for reply in [check_reply, copper_reply] {
            let refusal = reply.try_recv().unwrap();
            assert_eq!(refusal["code"], "version_mismatch");
            assert_eq!(refusal["details"]["current_version"], COMMAND_API_VERSION);
            assert!(refusal.get("warnings").is_none());
        }
        assert!(!app.remote_check.queue.busy());
        assert!(!app.remote_copper.queue.busy());
        assert_eq!(app.session.revision(), revision);
    }

    /// Deferred GUI/MCP commands have identical engine authority and response shape. Full slots,
    /// concurrent edits, expired/disconnected clients and modal ownership cannot publish copper.
    #[test]
    fn remote_preparation_rechecks_lease_policy_and_revision_before_atomic_publication() {
        for mode in 0..7 {
            let (mut app, ctx, body) = fixture();
            let revision = app.session.revision();
            let (r, reply, authority) = request(&app, body.clone());
            app.start_remote_copper(&ctx, r, false);
            assert_eq!(app.session.revision(), revision);
            match mode {
                1 => {
                    app.session.apply("project.rename", &json!({"name":"Concurrent MCP edit"})).unwrap();
                }
                2 => authority.cancel(),
                3 => app.remote_copper.request.as_mut().unwrap().0.deadline = Instant::now(),
                4 => app.live_control = None,
                5 => app.dialog = Dialog::About,
                6 => {
                    let (r, second, _) = request(&app, body);
                    app.start_remote_copper(&ctx, r, false);
                    let busy = second.try_recv().unwrap();
                    assert!(busy["error"].as_str().unwrap().contains("already"));
                    assert_eq!(busy["code"], "busy");
                }
                _ => {}
            }
            for _ in 0..100 {
                app.poll_remote_copper(&ctx);
            }
            let result = reply.try_recv().unwrap();
            if mode == 0 || mode == 6 {
                let track = app.session.project().unwrap().boards().next().unwrap().tracks()[0].id;
                assert_eq!(result["result"], json!({"revision":revision+1,"track_ids":[track],"via_ids":[],"replacement_track_ids":[]}));
                assert_eq!(app.session.project().unwrap().boards().next().unwrap().tracks().len(), 1);
                app.session.apply("edit.undo", &Value::Null).unwrap();
            } else {
                let reason = if mode == 5 {
                    format!(
                        "The About PCBCraft dialog is open in window {}; close it (`dialog:about:close`) or finish it before running `{}`",
                        app.views.main.0,
                        pcbcraft_engine::ADD_TRACKS
                    )
                } else {
                    "Copper preparation canceled, disconnected or stale".to_owned()
                };
                assert_eq!(result["error"], reason, "{mode}: {result}");
                let code = match mode {
                    1 => "stale_revision",
                    5 => "unavailable",
                    _ => "cancelled",
                };
                assert_eq!(result["code"], code, "{mode}: {result}");
                if mode == 5 {
                    // The deferred path keeps what holds the editor, as direct dispatch does.
                    assert_eq!(result["details"]["blocker"], "dialog", "{result}");
                    assert_eq!(result["details"]["dialog"]["kind"], "about", "{result}");
                }
            }
            assert!(app.session.project().unwrap().boards().next().unwrap().tracks().is_empty());
            assert!(!app.remote_copper.queue.busy());
        }
    }
    /// Run one deferred copper request to completion and return its reply.
    fn run(app: &mut PcbApp, ctx: &egui::Context, body: Value) -> Value {
        let (r, reply, _) = request(app, body);
        app.start_remote_copper(ctx, r, false);
        for _ in 0..100 {
            app.poll_remote_copper(ctx);
        }
        reply.try_recv().unwrap()
    }

    /// Live `pcb.add_tracks` and `pcb.add_via` name the tracks and vias they created, in path
    /// order, beside the revision and the inspection. Deleting by those IDs removes exactly
    /// them, and Undo removes a created route.
    #[test]
    fn live_copper_creation_returns_ids_that_delete_and_undo_accept() {
        let (mut app, ctx, mut body) = fixture();
        let p = app.session.project().unwrap();
        let view = p.board_view(p.board_target().unwrap()).unwrap();
        let back = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Back)).unwrap().id;
        let board = body["params"]["params"]["board"].clone();
        body["params"]["params"]["points"] = json!([{"x_nm":0,"y_nm":0},{"x_nm":1_000_000,"y_nm":0},{"x_nm":1_000_000,"y_nm":1_000_000}]);
        body["params"]["params"]["layer_changes"] = json!([{"at":1,"layer":back}]);
        let route = run(&mut app, &ctx, body.clone())["result"].clone();
        let board_now = |app: &PcbApp| {
            let p = app.session.project().unwrap();
            let b = p.boards().next().unwrap();
            (b.tracks().to_vec(), b.vias().to_vec())
        };
        let (tracks, vias) = board_now(&app);
        let ids: Vec<_> = route["track_ids"].as_array().unwrap().iter().map(|id| id.as_str().unwrap().parse::<uuid::Uuid>().unwrap()).collect();
        assert_eq!(ids.len(), 2, "{route}");
        for (id, start) in ids.iter().zip([(0, 0), (1_000_000, 0)]) {
            let track = tracks.iter().find(|t| t.id == *id).unwrap();
            assert_eq!((track.start.x_nm, track.start.y_nm), start);
        }
        assert_eq!(route["via_ids"], json!([vias[0].id]), "{route}");
        assert_eq!(route["revision"], json!(app.session.revision()));

        let revision = app.session.revision();
        let via = run(
            &mut app,
            &ctx,
            json!({"method":"engine.execute","params":{"command":pcbcraft_engine::ADD_VIA,"params":{
                "board":board,"at":{"x_nm":5_000_000,"y_nm":5_000_000},"expected_revision":revision}}}),
        )["result"]
            .clone();
        let (_, vias) = board_now(&app);
        let placed = vias.iter().find(|v| v.at.x_nm == 5_000_000).unwrap().id;
        assert_eq!(via["via_id"], json!(placed));
        assert!(via["project"].is_object(), "the inspection stays in the default reply");

        let revision = app.session.revision();
        let deleted = run(
            &mut app,
            &ctx,
            json!({"method":"engine.execute","params":{"command":pcbcraft_engine::DELETE_TRACKS,"inspect":false,"params":{
                "board":board,"tracks":[route["track_ids"][0]],"vias":[via["via_id"]],"expected_revision":revision}}}),
        );
        assert_eq!(deleted["result"], json!({"revision":app.session.revision()}), "{deleted}");
        let (tracks, vias) = board_now(&app);
        assert_eq!(tracks.iter().map(|t| t.id).collect::<Vec<_>>(), [ids[1]]);
        assert_eq!(vias.len(), 1);

        for _ in 0..3 {
            app.session.apply("edit.undo", &Value::Null).unwrap();
        }
        let (tracks, vias) = board_now(&app);
        assert!(tracks.is_empty() && vias.is_empty());
    }

    /// A valid unroute is deferred and cannot publish after its lease expires. A fresh
    /// request returns the same report as headless preview and publishes exactly once.
    #[test]
    fn deferred_unroute_honors_expiry_and_returns_report() {
        use pcbcraft_engine as engine;
        let (mut app, ctx, body) = fixture();
        let board = body["params"]["params"]["board"].clone();
        let layer = body["params"]["params"]["layer"].clone();
        let apply = |session: &mut Session, command, mut params: Value| {
            params["expected_revision"] = json!(session.revision());
            session.apply(command, &params).unwrap();
        };
        for x_nm in [0, 10_000_000] {
            apply(&mut app.session, engine::PLACE_RESISTOR, json!({"x_nm":x_nm,"y_nm":0}));
            let symbol = app.session.project().unwrap().symbols().last().unwrap().id();
            apply(
                &mut app.session,
                engine::PLACE_FOOTPRINT,
                json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x_nm,"y_nm":0}),
            );
        }
        let symbols = app.session.project().unwrap().symbols();
        let connection = json!({"from":{"symbol":symbols[0].id(),"terminal":"1"},"to":{"symbol":symbols[1].id(),"terminal":"1"}});
        apply(&mut app.session, engine::CONNECT_PINS, connection);
        apply(&mut app.session, engine::INITIALIZE_UPDATE_BASELINE, json!({}));
        let line = app.session.project().unwrap().boards().next().unwrap().ratsnest().unwrap().lines.remove(0);
        let (a, b) = (line.from.position, line.to.position);
        apply(
            &mut app.session,
            engine::ADD_TRACKS,
            json!({"board":board,"layer":layer,"width_nm":250_000,
            "points":[a,{"x_nm":a.x_nm,"y_nm":2_000_000},{"x_nm":b.x_nm,"y_nm":2_000_000},b]}),
        );
        let revision = app.session.revision();
        let snapshot = app.session.snapshot().unwrap();
        let mut params = json!({"board":board,"expected_revision":revision,"dry_run":true,
            "from":{"footprint":line.from.footprint,"pad":"1"},"to":{"footprint":line.to.footprint,"pad":"1"}});
        let mut expected = app.session.execute(engine::UNROUTE_CONNECTION, &params).unwrap();
        params["dry_run"] = json!(false);
        let body = json!({"method":"engine.execute","params":{"command":engine::UNROUTE_CONNECTION,"inspect":false,"params":params}});
        assert!(app.defer_copper(&body));
        let (first, cancelled, _) = request(&app, body.clone());
        app.start_remote_copper(&ctx, first, false);
        assert!(app.remote_copper.queue.busy());
        app.remote_copper.request.as_mut().unwrap().0.deadline = Instant::now();
        for _ in 0..100 {
            app.poll_remote_copper(&ctx);
        }
        assert_eq!(cancelled.try_recv().unwrap()["code"], "cancelled");
        assert!(Arc::ptr_eq(&snapshot, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), revision);

        let (next, reply, _) = request(&app, body);
        app.start_remote_copper(&ctx, next, false);
        for _ in 0..100 {
            app.poll_remote_copper(&ctx);
        }
        expected["revision"] = json!(revision + 1);
        expected["dry_run"] = json!(false);
        assert_eq!(reply.try_recv().unwrap()["result"], expected);
        assert_eq!(app.session.revision(), revision + 1);
        assert!(!app.remote_copper.queue.busy());
    }

    /// A live via array publishes all sites in one undoable revision, but a stale snapshot or
    /// canceled client cannot publish any part of the array.
    #[test]
    fn live_via_array_commits_once_and_drops_stale_or_canceled_work() {
        use pcbcraft_engine::persistence::encode_documents;

        for refusal in [None, Some("stale_revision"), Some("cancelled")] {
            let (mut app, ctx, _) = fixture();
            let initial = encode_documents(app.session.snapshot().unwrap()).unwrap();
            let revision = app.session.revision();
            let board = app.session.project().unwrap().board_target().unwrap().board;
            let body = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::ADD_VIA_ARRAY,"inspect":false,"params":{
                "board":board,"origin":{"x_nm":0,"y_nm":0},"step":{"x_nm":1_000_000,"y_nm":0},"count":3,
                "via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}}});
            assert!(app.defer_copper(&body));
            let (r, reply, authority) = request(&app, body);
            app.start_remote_copper(&ctx, r, false);
            assert!(app.remote_copper.queue.busy());
            assert_eq!(app.session.revision(), revision);
            if refusal == Some("stale_revision") {
                app.session.apply("project.rename", &json!({"name":"Concurrent via array edit"})).unwrap();
            } else if refusal == Some("cancelled") {
                authority.cancel();
            }
            let before = app.session.snapshot().unwrap();
            let before_inspect = app.session.inspect();
            for _ in 0..100 {
                app.poll_remote_copper(&ctx);
            }
            let result = reply.try_recv().unwrap();
            if let Some(code) = refusal {
                assert_eq!(result["code"], code, "{result}");
                assert!(Arc::ptr_eq(&app.session.snapshot().unwrap(), &before));
                assert_eq!(app.session.inspect(), before_inspect);
            } else {
                assert_eq!(result["result"], json!({"revision":revision+1}));
                assert_eq!(app.session.revision(), revision + 1);
                let board = app.session.project().unwrap().boards().next().unwrap();
                assert_eq!(board.vias().len(), 3);
                assert!(board.vias().iter().all(|via| via.at.y_nm == 0));
                let mut x: Vec<_> = board.vias().iter().map(|via| via.at.x_nm).collect();
                x.sort_unstable();
                assert_eq!(x, [0, 1_000_000, 2_000_000]);
                app.session.apply("edit.undo", &Value::Null).unwrap();
                assert_eq!(encode_documents(app.session.snapshot().unwrap()).unwrap(), initial);
            }
            assert!(app.session.project().unwrap().boards().next().unwrap().vias().is_empty());
            assert!(!app.remote_copper.queue.busy());
            assert!(app.remote_copper.request.is_none());
        }
    }

    /// A large live array returns default inspection without a second contact preparation.
    #[test]
    fn live_large_via_array_returns_default_inspection_in_one_preparation() {
        use pcbcraft_engine::board::track::take_synchronous_contact_builds;

        let (mut app, ctx, _) = fixture();
        let revision = app.session.revision();
        let board = app.session.project().unwrap().board_target().unwrap().board;
        let body = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::ADD_VIA_ARRAY,"params":{
            "board":board,"origin":{"x_nm":-600_000_000,"y_nm":0},"step":{"x_nm":500_000,"y_nm":0},"count":2048,
            "via_diameter_nm":400_000,"via_drill_nm":200_000,"expected_revision":revision}}});
        assert!(app.defer_copper(&body));
        let (r, reply, _) = request(&app, body);
        app.start_remote_copper(&ctx, r, false);
        // Under the deterministic test runner, each poll advances at most 256 pairs.
        // This 2,048-via array needs fewer than 8,300 polls for one contact pass.
        take_synchronous_contact_builds();
        for _ in 0..8_300 {
            if !app.remote_copper.queue.busy() {
                break;
            }
            assert_eq!(app.session.revision(), revision);
            app.poll_remote_copper(&ctx);
        }
        let result = reply.try_recv().unwrap();
        let response = &result["result"];
        assert_eq!(response["revision"], revision + 1);
        assert_eq!(response["project"]["boards"][0]["vias"].as_array().unwrap().len(), 2048);
        assert_eq!(take_synchronous_contact_builds(), 0, "live completion must not drain a full contact traversal on the editor thread");
        assert_eq!(*response, app.session.inspect());
        assert_eq!(take_synchronous_contact_builds(), 1, "ordinary inspection proves the synchronous traversal oracle is active");
        assert!(!app.remote_copper.queue.busy());
    }

    /// Deferred admission shares headless validation, after live lease/queue/host checks.
    #[test]
    fn malformed_deferred_copper_matches_headless_before_queuing() {
        use pcbcraft_mcp::{Backend, Headless};
        let (mut app, ctx, _) = fixture();
        let snapshot = app.session.snapshot().unwrap();
        app.session = Session::default();
        app.session.open_snapshot(snapshot.clone());
        let mut headless = Headless::with_project(snapshot);
        let before = app.session.inspect();
        let revision = app.session.revision();
        for (expected, code, reason) in
            [(revision, "invalid_params", "has no parameter `no_such_parameter`"), (revision + 1, "stale_revision", "project changed")]
        {
            let body = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::RESHAPE_TRACKS,"params":{
                "board":uuid::Uuid::from_u128(1),"tracks":[],"expected_revision":expected,"no_such_parameter":true}}});
            assert!(app.defer_copper(&body));
            let (request, reply, _) = request(&app, body.clone());
            app.start_remote_copper(&ctx, request, false);
            let live = reply.try_recv().unwrap();
            let failure = headless.call("engine.execute", body["params"].clone()).unwrap_err();
            assert_eq!(failure.code(), code);
            assert!(failure.message().contains(reason), "{failure}");
            assert_eq!(live["code"], failure.code());
            assert_eq!(live["error"], failure.message());
            assert_eq!(live["details"], *failure.details());
            assert!(!app.remote_copper.queue.busy());
            assert!(app.remote_copper.request.is_none());
            assert_eq!(app.session.inspect(), before);
            assert_eq!(headless.call("project.inspect", Value::Null).unwrap(), before);
        }
    }

    /// A two-footprint pitch edit on a routed board yields across bounded contact steps.
    /// No revision or copper changes before completion; a concurrent edit invalidates the job.
    #[test]
    fn live_pitch_yields_on_a_large_routed_board_and_rejects_stale_completion() {
        use pcbcraft_engine::{ADD_TRACKS, ALIGN_FOOTPRINTS, PLACE_FOOTPRINT, PLACE_RESISTOR};
        let (mut app, ctx, base) = fixture();
        let mut route = base["params"]["params"].clone();
        // One command creates 255 segments away from the two placements.
        route["points"] = json!((0..256).map(|i| json!({"x_nm":i * 1_000_000,"y_nm":30_000_000})).collect::<Vec<_>>());
        app.session.apply(ADD_TRACKS, &route).unwrap();
        for x in [0, 10_000_000] {
            let revision = app.session.revision();
            app.session.apply(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":revision})).unwrap();
            let symbol = app.session.project().unwrap().symbols().last().unwrap().id();
            let revision = app.session.revision();
            app.session.apply(PLACE_FOOTPRINT, &json!({"symbol":symbol,"definition":"header-1x02-254","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":0,"expected_revision":revision})).unwrap();
        }
        let before = app.session.snapshot().unwrap();
        let view = before.boards().next().unwrap();
        assert_eq!(view.tracks().len(), 255);
        let mut body = json!({"method":"engine.execute","params":{"command":ALIGN_FOOTPRINTS,"inspect":false,"params":{
            "board":view.target.board,"footprints":view.footprint_ids().collect::<Vec<_>>(),"mode":"distribute_x","pitch_nm":5_080_000}}});
        let mut legacy = body.clone();
        legacy["params"]["params"].as_object_mut().unwrap().remove("pitch_nm");
        assert!(!app.defer_copper(&legacy));
        assert!(app.defer_copper(&body));
        for stale in [false, true] {
            let pending_snapshot = app.session.snapshot().unwrap();
            let revision = app.session.revision();
            body["params"]["params"]["expected_revision"] = json!(revision);
            let (r, reply, _) = request(&app, body.clone());
            app.start_remote_copper(&ctx, r, false);
            assert!(app.remote_copper.queue.busy());
            // At least one indexed contact batch must yield, not just the two setup phases.
            for _ in 0..4 {
                app.poll_remote_copper(&ctx);
                assert!(matches!(reply.try_recv(), Err(mpsc::TryRecvError::Empty)));
                assert_eq!(app.session.revision(), revision);
                assert!(Arc::ptr_eq(&app.session.snapshot().unwrap(), &pending_snapshot));
            }
            let concurrent_snapshot = if stale {
                app.session.apply("project.rename", &json!({"name":"Stale pitch fixture"})).unwrap();
                app.session.snapshot()
            } else {
                None
            };
            let completed = (0..300)
                .find_map(|_| {
                    app.poll_remote_copper(&ctx);
                    reply.try_recv().ok()
                })
                .expect("copper preparation finishes within the bounded tick count");
            let view = app.session.project().unwrap().boards().next().unwrap();
            let expected_x = if stale { 10_000_000 } else { 5_080_000 };
            assert_eq!(view.footprints().last().unwrap().position.x_nm, expected_x);
            assert_eq!(view.tracks(), before.boards().next().unwrap().tracks());
            assert_eq!(app.session.revision(), revision + 1);
            if let Some(concurrent_snapshot) = concurrent_snapshot {
                assert_eq!(completed["code"], "stale_revision", "{completed}");
                assert!(Arc::ptr_eq(&app.session.snapshot().unwrap(), &concurrent_snapshot));
            } else {
                assert_eq!(completed["result"], json!({"revision":revision+1}));
                app.session.apply("edit.undo", &Value::Null).unwrap();
                // Undo may adopt an equivalent Arc after retaining its allocation watermark.
                assert_eq!(app.session.project().unwrap().boards().next().unwrap().footprints().last().unwrap().position.x_nm, 10_000_000);
            }
        }
    }

    /// A missing track fails during queued preparation, with the same code and reason as the
    /// headless command on the same snapshot, revision and input. Neither route changes history.
    #[test]
    fn deferred_copper_engine_failure_matches_headless_without_changing_history() {
        use pcbcraft_mcp::{Backend, Headless};
        let (mut app, ctx, _) = fixture();
        let snapshot = app.session.snapshot().unwrap();
        app.session = pcbcraft_engine::Session::default();
        app.session.open_snapshot(snapshot.clone());
        let mut headless = Headless::with_project(snapshot);
        for name in ["First copper edit", "Copper error fixture"] {
            let params = json!({"name":name});
            app.session.apply("project.rename", &params).unwrap();
            headless.call("engine.execute", json!({"command":"project.rename","params":params})).unwrap();
        }
        app.session.apply("edit.undo", &Value::Null).unwrap();
        headless.call("engine.execute", json!({"command":"edit.undo","params":null})).unwrap();
        let before = app.session.inspect();
        assert_eq!(headless.call("project.inspect", Value::Null).unwrap(), before);
        assert_eq!(before["can_undo"], true);
        assert_eq!(before["can_redo"], true);
        let snapshot = app.session.snapshot().unwrap();
        let board = app.session.project().unwrap().board_target().unwrap().board;
        let body = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::RESHAPE_TRACKS,"inspect":false,"params":{
            "board":board,"tracks":[{"track":uuid::Uuid::from_u128(1),"start":{"x_nm":0,"y_nm":0},"end":{"x_nm":1_000_000,"y_nm":0}}],
            "expected_revision":app.session.revision()}}});
        assert!(app.defer_copper(&body));
        let (r, reply, _) = request(&app, body.clone());
        app.start_remote_copper(&ctx, r, false);
        assert!(app.remote_copper.queue.busy());
        assert!(app.remote_copper.request.is_some());
        assert!(matches!(reply.try_recv(), Err(mpsc::TryRecvError::Empty)));
        for _ in 0..100 {
            app.poll_remote_copper(&ctx);
        }
        let result = reply.try_recv().unwrap();
        let failure = headless.call("engine.execute", body["params"].clone()).unwrap_err();
        assert_eq!(failure.code(), "not_found");
        assert_eq!(failure.message(), "unknown track");
        assert_eq!(failure.details(), &json!({}));
        assert_eq!(result["code"], failure.code(), "{result}");
        assert_eq!(result["error"], failure.message());
        assert_eq!(result["details"], *failure.details());
        assert_eq!(app.session.inspect(), before);
        assert_eq!(headless.call("project.inspect", Value::Null).unwrap(), before);
        assert!(Arc::ptr_eq(&app.session.snapshot().unwrap(), &snapshot));
        assert!(!app.remote_copper.queue.busy());
        assert!(app.remote_copper.request.is_none());
    }
    /// The actual socket worker revokes a deferred request when it observes a client disconnect,
    /// rather than keeping that mutation alive until the original request timeout. Trailing
    /// input, including an incomplete frame, cannot conceal the shutdown.
    #[test]
    fn socket_disconnect_revokes_copper_preparation() {
        use std::io::Write;
        for trailing in [b"".as_slice(), b"x", b"{}\n"] {
            let (mut app, ctx, mut body) = fixture();
            let endpoint = app.live_control.as_ref().unwrap();
            body["token"] = json!(endpoint.token.secret());
            let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port)).unwrap();
            let mut frame = serde_json::to_vec(&body).unwrap();
            frame.push(b'\n');
            client.write_all(&frame).unwrap();
            let r = endpoint.requests.recv_timeout(Duration::from_secs(2)).unwrap();
            let authority = r.authority.clone();
            let revision = app.session.revision();
            app.start_remote_copper(&ctx, r, false);
            client.write_all(trailing).unwrap();
            drop(client);
            let deadline = Instant::now() + Duration::from_secs(2);
            while !authority.cancelled() {
                assert!(Instant::now() < deadline);
                thread::yield_now();
            }
            for _ in 0..100 {
                app.poll_remote_copper(&ctx);
            }
            assert_eq!(app.session.revision(), revision);
            assert!(app.session.project().unwrap().boards().next().unwrap().tracks().is_empty());
            assert!(!app.remote_copper.queue.busy());
        }
    }

    /// Deferred copper edits must acquire the request's commit grant before publishing: a lost
    /// grant leaves board state and Undo history untouched, and a live publication claims the
    /// grant so a subsequent socket timeout or cancel cannot abandon it.
    #[test]
    fn deferred_edit_requires_and_acquires_commit_grant_before_publish() {
        let (mut app, ctx, mut body) = fixture();
        let before_rename = app.session.snapshot().unwrap();
        app.session.apply("project.rename", &json!({"name":"Prior edit"})).unwrap();
        let before = app.session.snapshot().unwrap();
        let revision = app.session.revision();
        body["params"]["params"]["expected_revision"] = json!(revision);

        // Claim the commit grant before poll_remote_copper publishes. The request is neither
        // expired nor cancelled, so only grant_commit prevents publication.
        let (r, reply, authority) = request(&app, body.clone());
        app.start_remote_copper(&ctx, r, false);
        assert!(authority.grant_commit(Instant::now() + Duration::from_secs(10)));
        let refused = (0..100)
            .find_map(|_| {
                app.poll_remote_copper(&ctx);
                reply.try_recv().ok()
            })
            .expect("deferred edit with spent grant must answer");
        assert_eq!(refused["code"], "cancelled", "{refused}");
        assert_eq!(app.session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert!(app.session.project().unwrap().boards().next().unwrap().tracks().is_empty());
        assert!(!app.remote_copper.queue.busy());
        // Undo reverts the prior rename rather than a refused deferred edit.
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before_rename, &app.session.snapshot().unwrap()));
        app.session.apply("edit.redo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));

        // A live request acquires the commit grant when it publishes, locking out socket timeouts.
        body["params"]["params"]["expected_revision"] = json!(app.session.revision());
        let (r, reply, authority) = request(&app, body);
        let live_revision = app.session.revision();
        app.start_remote_copper(&ctx, r, false);
        let committed = (0..100)
            .find_map(|_| {
                app.poll_remote_copper(&ctx);
                reply.try_recv().ok()
            })
            .expect("live deferred edit must answer");
        let track = app.session.project().unwrap().boards().next().unwrap().tracks()[0].id;
        assert_eq!(
            committed["result"],
            json!({"revision": live_revision + 1,"track_ids":[track],"via_ids":[],"replacement_track_ids":[]}),
            "{committed}"
        );
        assert_eq!(app.session.revision(), live_revision + 1);
        assert_eq!(app.session.project().unwrap().boards().next().unwrap().tracks().len(), 1);
        assert_eq!(authority.next_wait(Instant::now()), Some(ACCEPT_POLL));
        authority.cancel();
        assert!(!authority.cancelled());
        assert!(!authority.grant_commit(Instant::now() + Duration::from_secs(10)));
    }

    /// Live `pcb.route_pair`, `pcb.route_bundle` and `pcb.tune_pair_length` previews and applies
    /// are copper jobs, so the tracks are planned and validated on the copper worker and the
    /// editor thread only publishes them.
    #[test]
    fn route_pair_and_bundle_previews_and_applies_run_on_the_copper_worker() {
        for command in
            [pcbcraft_engine::ROUTE_PAIR, pcbcraft_engine::ROUTE_BUNDLE, pcbcraft_engine::TUNE_PAIR_LENGTH, pcbcraft_engine::PROPOSE_PARALLEL_RUN_FIX]
        {
            for dry_run in [true, false] {
                let body = json!({"method":"engine.execute","params":{"command":command,"params":{"dry_run":dry_run}}});
                assert!(is_copper_job(&body), "{command}, dry_run {dry_run}");
            }
        }
    }

    /// Numeric-radius authoring uses deferred live copper publication and retains its report
    /// with inspection disabled. A preview cannot publish authored copper.
    #[test]
    fn deferred_radius_route_previews_and_publishes() {
        let (mut app, ctx, body) = fixture();
        let board = body["params"]["params"]["board"].clone();
        let layer = body["params"]["params"]["layer"].clone();
        let revision = app.session.revision();
        for dry_run in [true, false] {
            let body = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::board::radius_route::ROUTE_RADIUS,"inspect":false,
                "params":{"board":board,"layer":layer,"expected_revision":revision,"start":{"x_nm":10_000_000,"y_nm":10_000_000},
                    "tangent":{"x_nm":11_000_000,"y_nm":10_000_000},"toward":{"x_nm":15_000_000,"y_nm":15_000_000},
                    "radius_nm":5_000_000,"width_nm":250_000,"dry_run":dry_run}}});
            assert!(app.defer_copper(&body));
            let (req, reply, _) = request(&app, body);
            app.start_remote_copper(&ctx, req, false);
            let done = (0..100)
                .find_map(|_| {
                    app.poll_remote_copper(&ctx);
                    reply.try_recv().ok()
                })
                .expect("radius route reply");
            assert_eq!(done["result"]["radius_route"]["arc"]["end"], json!({"x_nm":15_000_000,"y_nm":15_000_000}), "{done}");
            assert_eq!(app.session.revision(), revision + u64::from(!dry_run));
            assert_eq!(app.session.project().unwrap().boards().next().unwrap().arc_tracks().len(), usize::from(!dry_run));
        }
    }

    /// Live `pcb.tune_track_length` plans and replaces on the copper worker rather than in the
    /// frame that receives it: the preview answers as the direct command does and changes
    /// nothing, a request that expires or whose client disconnects before publication leaves
    /// board, revision and history unchanged, and a live apply publishes the previewed plan in
    /// one undo step.
    #[test]
    fn deferred_tune_track_length_previews_applies_and_publishes_only_while_live() {
        use pcbcraft_engine as engine;
        let (mut app, ctx, body) = fixture();
        let board = body["params"]["params"]["board"].clone();
        let layer = body["params"]["params"]["layer"].clone();
        let rev = app.session.revision();
        app.session
            .apply(
                engine::ADD_TRACKS,
                &json!({"board":board,"layer":layer,"width_nm":200_000,
                    "points":[{"x_nm":10_000_000,"y_nm":20_000_000},{"x_nm":40_000_000,"y_nm":20_000_000}],"expected_revision":rev}),
            )
            .unwrap();
        let track = app.session.project().unwrap().boards().next().unwrap().tracks()[0].id;
        let snapshot = app.session.snapshot().unwrap();
        let revision = app.session.revision();
        let params = |dry_run: bool| {
            json!({"board":board,"track":track,"add_length_nm":3_000_000,"amplitude_max_nm":3_000_000,"spacing_nm":750_000,
                "side":"right","dry_run":dry_run,"expected_revision":revision})
        };
        let make_body = |dry_run: bool| json!({"method":"engine.execute","params":{"command":engine::TUNE_TRACK_LENGTH,"inspect":false,"params":params(dry_run)}});
        let drain = |app: &mut PcbApp, reply: &Receiver<Value>| {
            (0..100)
                .find_map(|_| {
                    app.poll_remote_copper(&ctx);
                    reply.try_recv().ok()
                })
                .expect("the deferred tuning answers")
        };

        // The preview runs on the worker and answers as the direct command does.
        let expected_preview = app.session.execute(engine::TUNE_TRACK_LENGTH, &params(true)).unwrap();
        let preview_body = make_body(true);
        assert!(app.defer_copper(&preview_body), "tuning is a deferred copper job");
        let (req, reply, _) = request(&app, preview_body);
        app.start_remote_copper(&ctx, req, false);
        assert!(app.remote_copper.queue.busy());
        assert!(matches!(reply.try_recv(), Err(mpsc::TryRecvError::Empty)), "nothing is answered in the receiving frame");
        let preview = drain(&mut app, &reply);
        assert_eq!(preview["result"], expected_preview, "{preview}");
        assert!(Arc::ptr_eq(&snapshot, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), revision);

        // A request that expires before publication changes nothing.
        let (req, expired, _) = request(&app, make_body(false));
        app.start_remote_copper(&ctx, req, false);
        app.remote_copper.request.as_mut().unwrap().0.deadline = Instant::now();
        assert_eq!(drain(&mut app, &expired)["code"], "cancelled");
        assert!(Arc::ptr_eq(&snapshot, &app.session.snapshot().unwrap()));

        // A client that disconnects before publication revokes the request, which changes nothing.
        let (req, disconnected, authority) = request(&app, make_body(false));
        app.start_remote_copper(&ctx, req, false);
        authority.cancel();
        assert_eq!(drain(&mut app, &disconnected)["code"], "cancelled");
        assert!(Arc::ptr_eq(&snapshot, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), revision);
        assert!(!app.remote_copper.queue.busy());

        // A live apply publishes the previewed plan as one undo step.
        let (req, reply, _) = request(&app, make_body(false));
        app.start_remote_copper(&ctx, req, false);
        let mut applied = drain(&mut app, &reply)["result"].clone();
        assert_eq!(applied["revision"], json!(revision + 1), "{applied}");
        assert_eq!(app.session.revision(), revision + 1);
        assert!(app.session.project().unwrap().boards().next().unwrap().tracks().len() > 1);
        let mut previewed = expected_preview["tune_track_length"].clone();
        for report in [&mut applied["tune_track_length"], &mut previewed] {
            let report = report.as_object_mut().unwrap();
            report.remove("replace_track_path");
            report.remove("dry_run");
        }
        assert_eq!(applied["tune_track_length"], previewed);
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&snapshot, &app.session.snapshot().unwrap()));
        assert!(!app.remote_copper.queue.busy());
    }

    /// Live `pcb.tune_pair_length` plans and replaces both tracks of a routed differential pair
    /// on the copper worker rather than in the frame that receives it: the preview answers as
    /// the direct command does and changes nothing, a client that disconnects before publication
    /// leaves board, revision and history unchanged, and a live apply publishes the previewed
    /// plan in one undo step. The pair is authored through the ordinary commands: four 0603
    /// resistors, two connections promoted to nets, a saved pair and `pcb.route_pair` along
    /// y = 6 mm from x = 7 mm to 23 mm.
    #[test]
    fn deferred_tune_pair_length_previews_and_applies_like_the_direct_command() {
        use pcbcraft_engine as engine;
        const MM: i64 = 1_000_000;
        let ctx = egui::Context::default();
        let mut app = PcbApp::default();
        let s = &mut app.session;
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        let documents = engine::library::sources::Documents::from([
            ("library.json".into(), include_str!("../../../examples/native-parts/library.json").into()),
            ("footprints/resistor-0603.json".into(), include_str!("../../../examples/native-parts/footprints/resistor-0603.json").into()),
        ]);
        s.execute("library.load_source", &json!({"source":"resistor-0603","documents":documents})).unwrap();
        // Positive start and end, then negative start and end.
        let places = [(5 * MM, 5 * MM), (5 * MM, 7 * MM), (25 * MM, 5 * MM), (25 * MM, 7 * MM)];
        let mut symbols = Vec::new();
        for (index, (x_nm, y_nm)) in places.into_iter().enumerate() {
            s.apply(engine::PLACE_RESISTOR, &json!({"x_nm":index as i64 * 10 * MM,"y_nm":0,"expected_revision":s.revision()})).unwrap();
            symbols.push(s.project().unwrap().symbols().last().unwrap().id());
            let component = s.project().unwrap().components().last().unwrap().id();
            s.apply(
                engine::ASSIGN_FOOTPRINT,
                &json!({"component":component,"library":"parts-demo","definition":"resistor-0603","definition_revision":1,
                    "mapping":{"1":"1","2":"2"},"expected_revision":s.revision()}),
            )
            .unwrap();
            s.apply(engine::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":x_nm,"y_nm":y_nm,"expected_revision":s.revision()}))
                .unwrap();
        }
        let terminal = |index: usize, number: &str| json!({"symbol":symbols[index],"terminal":number});
        for (from, to) in [(0, 2), (1, 3)] {
            s.apply(engine::CONNECT_PINS, &json!({"from":terminal(from, "2"),"to":terminal(to, "1"),"expected_revision":s.revision()})).unwrap();
        }
        s.apply(engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":s.revision()}))
            .unwrap();
        s.apply(engine::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
        for index in [0, 1] {
            s.apply(nets::PROMOTE, &json!({"anchor":terminal(index, "2"),"expected_revision":s.revision()})).unwrap();
        }
        let registry = s.project().unwrap().inspect_net_registry().unwrap();
        let ids: Vec<_> = registry["nets"].as_array().unwrap().iter().map(|net| net["id"].clone()).collect();
        let [positive, negative] = ids.as_slice() else { panic!("two promoted nets") };
        let pair = nets::new_pair_id().unwrap();
        s.apply(nets::CREATE_PAIR, &json!({"pair":pair,"name":"USB_D","positive":positive,"negative":negative,"expected_revision":s.revision()}))
            .unwrap();
        let (layer, footprints) = {
            let p = s.project().unwrap();
            let view = p.board_view(p.board_target().unwrap()).unwrap();
            let layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
            let at = |(x, y): (i64, i64)| view.footprints().find(|f| (f.position.x_nm, f.position.y_nm) == (x, y)).unwrap().id;
            (layer, places.map(at))
        };
        let pad = |index: usize, number: &str| json!({"footprint":footprints[index],"pad":number});
        s.apply(
            engine::ROUTE_PAIR,
            &json!({"pair":pair,"layer":layer,"centerline":[{"x_nm":7 * MM,"y_nm":6 * MM},{"x_nm":23 * MM,"y_nm":6 * MM}],
                "width_nm":200_000,"gap_nm":200_000,"start_positive":pad(0, "2"),"start_negative":pad(1, "2"),
                "end_positive":pad(2, "1"),"end_negative":pad(3, "1"),"expected_revision":s.revision()}),
        )
        .unwrap();
        let between = |s: &engine::Session, y: i64| {
            let tracks = s.project().unwrap().boards().next().unwrap().tracks().to_vec();
            // The longest horizontal run near `y`: pad escapes may differ, the straight stretch does not.
            tracks
                .iter()
                .filter(|t| t.start.y_nm == t.end.y_nm && (t.start.y_nm - y).abs() <= 50_000)
                .max_by_key(|t| (t.end.x_nm - t.start.x_nm).abs())
                .unwrap()
                .id
        };
        let (positive_track, negative_track) = (between(s, 5_800_000), between(s, 6_200_000));
        app.live_control = Some(LiveControl::start(&ctx).unwrap());
        let snapshot = app.session.snapshot().unwrap();
        let revision = app.session.revision();
        let params = |dry_run: bool| {
            json!({"pair":pair,"positive_track":positive_track,"negative_track":negative_track,"add_length_nm":5 * MM,
                "amplitude_max_nm":3 * MM,"side":"right","dry_run":dry_run,"expected_revision":revision})
        };
        let make_body =
            |dry_run: bool| json!({"method":"engine.execute","params":{"command":engine::TUNE_PAIR_LENGTH,"inspect":false,"params":params(dry_run)}});
        let drain = |app: &mut PcbApp, reply: &Receiver<Value>| {
            (0..100)
                .find_map(|_| {
                    app.poll_remote_copper(&ctx);
                    reply.try_recv().ok()
                })
                .expect("the deferred pair tuning answers")
        };

        // The preview runs on the worker and answers as the direct command does.
        let expected_preview = app.session.execute(engine::TUNE_PAIR_LENGTH, &params(true)).unwrap();
        let preview_body = make_body(true);
        assert!(app.defer_copper(&preview_body), "pair tuning is a deferred copper job");
        let (req, reply, _) = request(&app, preview_body);
        app.start_remote_copper(&ctx, req, false);
        assert!(matches!(reply.try_recv(), Err(mpsc::TryRecvError::Empty)), "nothing is answered in the receiving frame");
        let preview = drain(&mut app, &reply);
        assert_eq!(preview["result"], expected_preview, "{preview}");
        assert!(Arc::ptr_eq(&snapshot, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), revision);

        // A client that disconnects before publication revokes the request, which changes nothing.
        let (req, disconnected, authority) = request(&app, make_body(false));
        app.start_remote_copper(&ctx, req, false);
        authority.cancel();
        assert_eq!(drain(&mut app, &disconnected)["code"], "cancelled");
        assert!(Arc::ptr_eq(&snapshot, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), revision);

        // A live apply publishes the previewed plan, both tracks replaced, as one undo step.
        let (req, reply, _) = request(&app, make_body(false));
        app.start_remote_copper(&ctx, req, false);
        let mut applied = drain(&mut app, &reply)["result"].clone();
        assert_eq!(applied["revision"], json!(revision + 1), "{applied}");
        let runs = &applied["tune_pair_length"]["replace_track_path"]["runs"];
        assert_eq!((runs[0]["removed"].clone(), runs[1]["removed"].clone()), (json!([positive_track]), json!([negative_track])), "{applied}");
        let mut previewed = expected_preview["tune_pair_length"].clone();
        for report in [&mut applied["tune_pair_length"], &mut previewed] {
            let report = report.as_object_mut().unwrap();
            report.remove("replace_track_path");
            report.remove("dry_run");
        }
        assert_eq!(applied["tune_pair_length"], previewed);
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&snapshot, &app.session.snapshot().unwrap()));
        assert!(!app.remote_copper.queue.busy());
    }

    /// Deferred live `pcb.merge_tracks` matches headless preview and apply on a small fixture,
    /// preserves the full diff response and single undo step, and leaves the board unchanged on
    /// cancellation or a stale revision.
    #[test]
    fn deferred_merge_tracks_matches_headless_and_rejects_stale_and_cancelled() {
        use pcbcraft_engine as engine;
        let (mut app, ctx, body) = fixture();
        let board = body["params"]["params"]["board"].clone();
        let layer = body["params"]["params"]["layer"].clone();
        let rev = app.session.revision();
        app.session
            .apply(
                engine::ADD_TRACKS,
                &json!({"board":board,"layer":layer,"width_nm":250_000,
                    "points":[{"x_nm":0,"y_nm":0},{"x_nm":2_000_000,"y_nm":0},{"x_nm":5_000_000,"y_nm":0}],
                    "expected_revision":rev}),
            )
            .unwrap();
        let tracks: Vec<_> = app.session.project().unwrap().boards().next().unwrap().tracks().iter().map(|t| t.id).collect();
        let revision = app.session.revision();
        let snapshot = app.session.snapshot().unwrap();

        let preview_params = json!({"board":board,"tracks":tracks,"dry_run":true,"expected_revision":revision});
        let expected_preview = app.session.execute(engine::MERGE_TRACKS, &preview_params).unwrap();
        let preview_body = json!({"method":"engine.execute","params":{"command":engine::MERGE_TRACKS,"inspect":false,"params":preview_params}});
        assert!(app.defer_copper(&preview_body));
        let (req, reply, _) = request(&app, preview_body);
        app.start_remote_copper(&ctx, req, false);
        assert!(app.remote_copper.queue.busy());
        for _ in 0..100 {
            app.poll_remote_copper(&ctx);
        }
        assert_eq!(reply.try_recv().unwrap()["result"], expected_preview);
        assert!(Arc::ptr_eq(&snapshot, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), revision);

        // Cancellation leaves the board and revision unchanged.
        let apply_params = json!({"board":board,"tracks":tracks,"dry_run":false,"expected_revision":revision});
        let apply_body = json!({"method":"engine.execute","params":{"command":engine::MERGE_TRACKS,"inspect":false,"params":apply_params}});
        let (req, cancelled, _) = request(&app, apply_body.clone());
        app.start_remote_copper(&ctx, req, false);
        app.remote_copper.request.as_mut().unwrap().0.deadline = Instant::now();
        for _ in 0..100 {
            app.poll_remote_copper(&ctx);
        }
        assert_eq!(cancelled.try_recv().unwrap()["code"], "cancelled");
        assert!(Arc::ptr_eq(&snapshot, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), revision);

        // A concurrent edit makes the in-flight merge stale and leaves the board unmerged.
        let (req, stale, _) = request(&app, apply_body);
        app.start_remote_copper(&ctx, req, false);
        app.session.apply("project.rename", &json!({"name":"Concurrent edit"})).unwrap();
        let renamed_rev = app.session.revision();
        for _ in 0..100 {
            app.poll_remote_copper(&ctx);
        }
        let stale_reply = stale.try_recv().unwrap();
        assert_eq!(stale_reply["code"], "stale_revision", "{stale_reply}");
        assert_eq!(app.session.revision(), renamed_rev);
        assert_eq!(app.session.project().unwrap().boards().next().unwrap().tracks().len(), 2);
        app.session.apply("edit.undo", &Value::Null).unwrap();

        // Fresh deferred apply matches the preview diff and reverts in one undo step.
        let cur_rev = app.session.revision();
        let cur_snapshot = app.session.snapshot().unwrap();
        let fresh_params = json!({"board":board,"tracks":tracks,"dry_run":false,"expected_revision":cur_rev});
        let fresh_body = json!({"method":"engine.execute","params":{"command":engine::MERGE_TRACKS,"inspect":false,"params":fresh_params}});
        let (req, reply, _) = request(&app, fresh_body);
        app.start_remote_copper(&ctx, req, false);
        for _ in 0..100 {
            app.poll_remote_copper(&ctx);
        }
        let applied = reply.try_recv().unwrap()["result"].clone();
        assert_eq!(applied["revision"], json!(cur_rev + 1));
        assert_eq!(applied["merge_tracks"]["dry_run"], json!(false));
        for key in ["before", "after", "removed", "reshaped", "locked", "changed"] {
            assert_eq!(applied["merge_tracks"][key], expected_preview["merge_tracks"][key], "{key}");
        }
        assert_eq!(app.session.revision(), cur_rev + 1);
        assert_eq!(app.session.project().unwrap().boards().next().unwrap().tracks().len(), 1);
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&cur_snapshot, &app.session.snapshot().unwrap()));
        assert!(!app.remote_copper.queue.busy());
    }

    /// A live `pcb.set_property` runs on the copper worker with the headless preview and result,
    /// is one undo step, and leaves the board unchanged on cancellation or a stale revision.
    #[test]
    fn deferred_set_property_matches_headless_and_rejects_stale_and_cancelled() {
        use pcbcraft_engine as engine;
        let (mut app, ctx, body) = fixture();
        let board = body["params"]["params"]["board"].clone();
        let layer = body["params"]["params"]["layer"].clone();
        let rev = app.session.revision();
        app.session
            .apply(
                engine::ADD_TRACKS,
                &json!({"board":board,"layer":layer,"width_nm":250_000,
                    "points":[{"x_nm":0,"y_nm":0},{"x_nm":2_000_000,"y_nm":0},{"x_nm":5_000_000,"y_nm":0}],
                    "expected_revision":rev}),
            )
            .unwrap();
        let widths = |app: &PcbApp| -> Vec<i64> {
            app.session.project().unwrap().boards().next().unwrap().tracks().iter().map(|track| track.width_nm).collect()
        };
        let ids: Vec<_> = app.session.project().unwrap().boards().next().unwrap().tracks().iter().map(|t| t.id).collect();
        let revision = app.session.revision();
        let snapshot = app.session.snapshot().unwrap();
        let call = |dry_run: bool, revision: u64| {
            json!({"method":"engine.execute","params":{"command":engine::SET_PROPERTY,"inspect":false,"params":{
                "board":board,"ids":ids,"property":"width_nm","value":400_000,"dry_run":dry_run,"expected_revision":revision}}})
        };

        let preview = call(true, revision);
        let expected = app.session.execute(engine::SET_PROPERTY, &preview["params"]["params"]).unwrap();
        assert!(app.defer_copper(&preview));
        let (req, reply, _) = request(&app, preview);
        app.start_remote_copper(&ctx, req, false);
        assert!(app.remote_copper.queue.busy());
        for _ in 0..100 {
            app.poll_remote_copper(&ctx);
        }
        assert_eq!(reply.try_recv().unwrap()["result"], expected);
        assert!(Arc::ptr_eq(&snapshot, &app.session.snapshot().unwrap()));

        let (req, cancelled, _) = request(&app, call(false, revision));
        app.start_remote_copper(&ctx, req, false);
        app.remote_copper.request.as_mut().unwrap().0.deadline = Instant::now();
        for _ in 0..100 {
            app.poll_remote_copper(&ctx);
        }
        assert_eq!(cancelled.try_recv().unwrap()["code"], "cancelled");
        assert!(Arc::ptr_eq(&snapshot, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), revision);

        let (req, stale, _) = request(&app, call(false, revision));
        app.start_remote_copper(&ctx, req, false);
        app.session.apply("project.rename", &json!({"name":"Concurrent edit"})).unwrap();
        let renamed = app.session.revision();
        for _ in 0..100 {
            app.poll_remote_copper(&ctx);
        }
        assert_eq!(stale.try_recv().unwrap()["code"], "stale_revision");
        assert_eq!((app.session.revision(), widths(&app)), (renamed, vec![250_000, 250_000]));

        let before = app.session.snapshot().unwrap();
        let (req, reply, _) = request(&app, call(false, renamed));
        app.start_remote_copper(&ctx, req, false);
        for _ in 0..100 {
            app.poll_remote_copper(&ctx);
        }
        let applied = reply.try_recv().unwrap()["result"].clone();
        assert_eq!(applied["revision"], json!(renamed + 1));
        assert_eq!(applied["set_property"]["changes"], expected["set_property"]["changes"]);
        assert_eq!((app.session.revision(), widths(&app)), (renamed + 1, vec![400_000, 400_000]));
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert!(!app.remote_copper.queue.busy());
    }

    /// On a large multi-batch board, live `pcb.merge_tracks` yields across batches, leaves the
    /// board unchanged when cancelled or stale mid-flight, and publishes the full merge in one
    /// undo step when current.
    #[test]
    fn deferred_merge_tracks_on_large_board_cancels_rejects_stale_and_applies() {
        use pcbcraft_engine as engine;
        let (mut app, ctx, body) = fixture();
        let board = body["params"]["params"]["board"].clone();
        let layer = body["params"]["params"]["layer"].clone();
        for row in 0..8_i64 {
            let y = row * 1_000_000;
            let points: Vec<_> = (0..=255_i64).map(|i| json!({"x_nm":i * 100_000,"y_nm":y})).collect();
            let rev = app.session.revision();
            app.session
                .apply(engine::ADD_TRACKS, &json!({"board":board,"layer":layer,"width_nm":150_000,"points":points,"expected_revision":rev}))
                .unwrap();
        }
        let tracks: Vec<_> = app.session.project().unwrap().boards().next().unwrap().tracks().iter().map(|t| t.id).collect();
        assert_eq!(tracks.len(), 8 * 255);
        let before = app.session.snapshot().unwrap();
        let revision = app.session.revision();
        let make_body = |rev: u64, dry_run: bool| {
            json!({"method":"engine.execute","params":{"command":engine::MERGE_TRACKS,"inspect":false,"params":{
                "board":board,"tracks":tracks,"dry_run":dry_run,"expected_revision":rev}}})
        };

        // Cancel after the first batch while preparation is still in flight.
        let (req, cancelled, authority) = request(&app, make_body(revision, false));
        app.start_remote_copper(&ctx, req, false);
        app.poll_remote_copper(&ctx);
        assert!(app.remote_copper.queue.busy(), "large merge should still be in flight after one batch");
        authority.cancel();
        app.poll_remote_copper(&ctx);
        assert_eq!(cancelled.try_recv().unwrap()["code"], "cancelled");
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), revision);

        // Concurrent edit mid-flight rejects the stale merge without changing tracks.
        let (req, stale, _) = request(&app, make_body(revision, false));
        app.start_remote_copper(&ctx, req, false);
        app.poll_remote_copper(&ctx);
        assert!(app.remote_copper.queue.busy());
        app.session.apply("project.rename", &json!({"name":"Mid-flight edit"})).unwrap();
        app.poll_remote_copper(&ctx);
        assert_eq!(stale.try_recv().unwrap()["code"], "stale_revision");
        assert_eq!(app.session.project().unwrap().boards().next().unwrap().tracks().len(), 8 * 255);
        app.session.apply("edit.undo", &Value::Null).unwrap();

        // Current deferred apply completes across multiple polls and collapses to 8 segments in one undo step.
        let cur_rev = app.session.revision();
        let cur_snapshot = app.session.snapshot().unwrap();
        let (req, reply, _) = request(&app, make_body(cur_rev, false));
        app.start_remote_copper(&ctx, req, false);
        let mut polls = 0usize;
        let response = loop {
            app.poll_remote_copper(&ctx);
            polls += 1;
            if let Ok(value) = reply.try_recv() {
                break value;
            }
            assert!(polls < 10_000, "deferred large merge did not finish");
        };
        assert!(polls > 1, "expected multi-batch polling on large board");
        assert_eq!(response["result"]["revision"], json!(cur_rev + 1));
        assert_eq!(response["result"]["merge_tracks"]["removed"].as_array().unwrap().len(), 8 * 254);
        assert_eq!(app.session.revision(), cur_rev + 1);
        assert_eq!(app.session.project().unwrap().boards().next().unwrap().tracks().len(), 8);
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&cur_snapshot, &app.session.snapshot().unwrap()));
        assert!(!app.remote_copper.queue.busy());
    }

    /// On the full-capacity `envelope-v1` fixture (65,536 tracks, 32,768 selected), live
    /// `pcb.merge_tracks` prepares across bounded batches, leaves the board unchanged on
    /// mid-flight cancellation or stale revision, and completes deferred preview and apply in
    /// one undo step.
    #[cfg(feature = "performance-harness")]
    pub(super) fn verify_envelope_v1_deferred_merge() {
        use pcbcraft_engine as engine;
        let artifact_json = crate::performance::generate("envelope-v1", "test").unwrap();
        let artifact: Value = serde_json::from_str(&artifact_json).unwrap();
        let archive: Vec<u8> = serde_json::from_value(artifact["project"].clone()).unwrap();
        let project = engine::persistence::decode_packed(&archive).unwrap().project;
        let ctx = egui::Context::default();
        let mut app = PcbApp::default();
        app.session.open_snapshot(project);
        app.live_control = Some(LiveControl::start(&ctx).unwrap());
        let target = app.session.project().unwrap().board_target().unwrap();
        let selected: Vec<_> = {
            let tracks = app.session.project().unwrap().board_view(target).unwrap().tracks();
            assert_eq!(tracks.len(), 65_536);
            tracks.iter().take(32_768).map(|t| t.id).collect()
        };
        let before = app.session.snapshot().unwrap();
        let revision = app.session.revision();
        let make_body = |rev: u64, dry_run: bool| {
            json!({"method":"engine.execute","params":{"command":engine::MERGE_TRACKS,"inspect":false,"params":{
                "board":target.board,"tracks":selected,"dry_run":dry_run,"expected_revision":rev}}})
        };
        assert!(app.defer_copper(&make_body(revision, true)));

        // Cancel mid-flight on envelope-v1.
        let (req, cancelled, authority) = request(&app, make_body(revision, false));
        app.start_remote_copper(&ctx, req, false);
        app.poll_remote_copper(&ctx);
        assert!(app.remote_copper.queue.busy());
        authority.cancel();
        app.poll_remote_copper(&ctx);
        assert_eq!(cancelled.try_recv().unwrap()["code"], "cancelled");
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), revision);

        // Stale revision mid-flight on envelope-v1.
        let (req, stale, _) = request(&app, make_body(revision, false));
        app.start_remote_copper(&ctx, req, false);
        app.poll_remote_copper(&ctx);
        assert!(app.remote_copper.queue.busy());
        app.session.apply("project.rename", &json!({"name":"Stale envelope"})).unwrap();
        app.poll_remote_copper(&ctx);
        assert_eq!(stale.try_recv().unwrap()["code"], "stale_revision");
        assert_eq!(app.session.project().unwrap().board_view(target).unwrap().tracks().len(), 65_536);
        app.session.apply("edit.undo", &Value::Null).unwrap();

        // Deferred preview completes cleanly on envelope-v1 without mutating revision.
        let cur_rev = app.session.revision();
        let cur_snapshot = app.session.snapshot().unwrap();
        let (mut req, reply, _) = request(&app, make_body(cur_rev, true));
        req.deadline = Instant::now() + Duration::from_secs(60);
        let preview_started = Instant::now();
        app.start_remote_copper(&ctx, req, false);
        let mut preview_polls = 0usize;
        let preview_response = loop {
            app.poll_remote_copper(&ctx);
            preview_polls += 1;
            if let Ok(value) = reply.try_recv() {
                break value;
            }
            assert!(preview_polls < 200_000, "deferred envelope-v1 merge preview did not finish");
        };
        let preview_elapsed = preview_started.elapsed();
        assert!(preview_polls > 1);
        assert_eq!(preview_response["result"]["revision"], json!(cur_rev));
        assert_eq!(preview_response["result"]["merge_tracks"]["dry_run"], json!(true));
        assert_eq!(preview_response["result"]["merge_tracks"]["changed"], json!(true));
        assert!(Arc::ptr_eq(&cur_snapshot, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), cur_rev);
        assert!(!app.remote_copper.queue.busy());

        // Deferred apply completes on envelope-v1 with the full diff response and one undo step.
        let (mut req, reply, _) = request(&app, make_body(cur_rev, false));
        req.deadline = Instant::now() + Duration::from_secs(60);
        let apply_started = Instant::now();
        app.start_remote_copper(&ctx, req, false);
        let mut apply_polls = 0usize;
        let apply_response = loop {
            app.poll_remote_copper(&ctx);
            apply_polls += 1;
            if let Ok(value) = reply.try_recv() {
                break value;
            }
            assert!(apply_polls < 200_000, "deferred envelope-v1 merge apply did not finish");
        };
        let apply_elapsed = apply_started.elapsed();
        assert!(apply_polls > 1);
        let result = &apply_response["result"];
        assert_eq!(result["revision"], json!(cur_rev + 1), "{apply_response}");
        assert_eq!(result["merge_tracks"]["dry_run"], json!(false));
        for key in ["before", "after", "removed", "reshaped", "locked", "changed"] {
            assert_eq!(result["merge_tracks"][key], preview_response["result"]["merge_tracks"][key], "{key}");
        }
        let removed = result["merge_tracks"]["removed"].as_array().unwrap().len();
        assert!(removed > 0);
        assert_eq!(app.session.revision(), cur_rev + 1);
        assert_eq!(app.session.project().unwrap().board_view(target).unwrap().tracks().len(), 65_536 - removed);
        eprintln!(
            "envelope-v1 deferred merge: preview={:?} ({preview_polls} polls), apply={:?} ({apply_polls} polls), removed={removed}",
            preview_elapsed, apply_elapsed
        );

        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&cur_snapshot, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.project().unwrap().board_view(target).unwrap().tracks().len(), 65_536);
        assert!(!app.remote_copper.queue.busy());
    }

    /// Exercise real live pair dispatch on both sides of the commit boundary. A transport
    /// cancellation after the lease read leaves the current snapshot and history untouched.
    #[test]
    fn remote_pair_publication_arbitrates_cancellation_at_commit_boundary() {
        let (mut app, ctx, _) = fixture();
        let pins: Vec<_> = (0..4)
            .map(|i| {
                app.session
                    .apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":i * 25_400_000,"y_nm":0,"expected_revision":app.session.revision()}))
                    .unwrap();
                json!({"symbol":app.session.project().unwrap().symbols().last().unwrap().id(),"terminal":"1"})
            })
            .collect();
        for [a, b] in pins.as_chunks::<2>().0 {
            app.session.apply(pcbcraft_engine::CONNECT_PINS, &json!({"from":a,"to":b,"expected_revision":app.session.revision()})).unwrap();
            app.session.apply(nets::PROMOTE, &json!({"anchor":a,"expected_revision":app.session.revision()})).unwrap();
        }
        let registry = app.session.project().unwrap().inspect_net_registry().unwrap();
        let ids: Vec<_> = registry["nets"].as_array().unwrap().iter().map(|net| net["id"].clone()).collect();
        let [positive, negative] = ids.as_slice() else { panic!("two independently promoted nets") };
        let id = nets::new_pair_id().unwrap();
        let name = "Link";
        let make_body = |command, revision, dry_run| {
            json!({"method":"engine.execute","params":{"command":command,"inspect":false,"params":{
                "pair":id,"positive":positive,"negative":negative,"name":name,"dry_run":dry_run,"expected_revision":revision}}})
        };
        app.session.apply("project.rename", &json!({"name":"Redo witness"})).unwrap();
        let redo = app.session.snapshot().unwrap();
        app.session.apply("edit.undo", &Value::Null).unwrap();
        let before = app.session.snapshot().unwrap();
        let revision = app.session.revision();
        let (preview, reply, authority) = request(&app, make_body(nets::CREATE_PAIR, revision, true));
        app.start_remote_pair(&ctx, preview, false);
        let result = (0..512)
            .find_map(|_| {
                app.poll_remote_pair_with_boundary(&ctx, |_| panic!("preview does not arbitrate a commit"));
                reply.try_recv().ok()
            })
            .unwrap();
        assert_eq!(result["result"]["pair_change"]["changed"], true);
        assert_eq!(*authority.decision.lock().unwrap(), RequestDecision::Pending);

        let (cancelled, reply, authority) = request(&app, make_body(nets::CREATE_PAIR, revision, false));
        app.start_remote_pair(&ctx, cancelled, false);
        let result = (0..512)
            .find_map(|_| {
                app.poll_remote_pair_with_boundary(&ctx, |authority| authority.cancel());
                reply.try_recv().ok()
            })
            .unwrap();
        assert_eq!(result["code"], "cancelled");
        assert_eq!(*authority.decision.lock().unwrap(), RequestDecision::Cancelled);
        assert_eq!(app.session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        app.session.apply("edit.redo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&redo, &app.session.snapshot().unwrap()));
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));

        let revision = app.session.revision();
        let (live, reply, authority) = request(&app, make_body(nets::CREATE_PAIR, revision, false));
        app.start_remote_pair(&ctx, live, false);
        let result = (0..512)
            .find_map(|_| {
                app.poll_remote_pair(&ctx);
                reply.try_recv().ok()
            })
            .unwrap();
        assert_eq!(result["result"]["revision"], revision + 1);
        authority.cancel();
        assert_eq!(*authority.decision.lock().unwrap(), RequestDecision::Committing);
        let after = app.session.snapshot().unwrap();
        assert_eq!(after.differential_pairs()[0].id, id);

        let (noop, reply, authority) = request(&app, make_body(nets::UPDATE_PAIR, revision + 1, false));
        app.start_remote_pair(&ctx, noop, false);
        let result = (0..512)
            .find_map(|_| {
                app.poll_remote_pair_with_boundary(&ctx, |_| panic!("no-op does not arbitrate a commit"));
                reply.try_recv().ok()
            })
            .unwrap();
        assert_eq!(result["result"]["revision"], revision + 1);
        assert_eq!(*authority.decision.lock().unwrap(), RequestDecision::Pending);
        assert!(Arc::ptr_eq(&after, &app.session.snapshot().unwrap()));
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        app.session.apply("edit.redo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&after, &app.session.snapshot().unwrap()));
    }

    /// `nets.propose_pairs` runs through the deferred pair queue without arbitrating a commit,
    /// returns the exact read-only proposal, and refuses cancellation or concurrent revision edits.
    #[test]
    fn remote_pair_proposal_defers_read_only_and_rejects_stale_or_cancelled() {
        let (mut app, ctx, _) = fixture();
        for (i, name) in [(0, "CLK_P"), (1, "CLK_N"), (2, "SOLO_P")] {
            let rev = app.session.revision();
            app.session
                .apply(pcbcraft_engine::net_labels::ADD, &json!({"name":name,"style":"local","x_nm":i * 2_540_000,"y_nm":0,"expected_revision":rev}))
                .unwrap();
            let id = app.session.project().unwrap().net_labels().last().unwrap().object_id();
            let rev = app.session.revision();
            app.session.apply(nets::PROMOTE, &json!({"anchor":{"net_label":id},"expected_revision":rev})).unwrap();
        }
        let before = app.session.snapshot().unwrap();
        let revision = app.session.revision();
        let make_body =
            |rev: u64| json!({"method":"engine.execute","params":{"command":nets::PROPOSE_PAIRS,"inspect":false,"params":{"expected_revision":rev}}});
        assert!(app.defer_pair(&make_body(revision)));

        let (req, reply, authority) = request(&app, make_body(revision));
        app.start_remote_pair(&ctx, req, false);
        assert!(app.remote_pair.queue.busy());
        let result = (0..512)
            .find_map(|_| {
                app.poll_remote_pair_with_boundary(&ctx, |_| panic!("read-only proposal never arbitrates a commit"));
                reply.try_recv().ok()
            })
            .unwrap();
        assert_eq!(result["result"]["revision"], revision);
        assert_eq!(result["result"]["pair_proposal"]["pairs"][0]["name"], "CLK");
        assert_eq!(result["result"]["pair_proposal"]["skipped"][0]["reason"], "missing_partner");
        assert_eq!(*authority.decision.lock().unwrap(), RequestDecision::Pending);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));

        // Revoking the request while queued cancels cleanly with no state change.
        let (req, reply, authority) = request(&app, make_body(revision));
        app.start_remote_pair(&ctx, req, false);
        authority.cancel();
        let cancelled = (0..64)
            .find_map(|_| {
                app.poll_remote_pair(&ctx);
                reply.try_recv().ok()
            })
            .unwrap();
        assert_eq!(cancelled["code"], "cancelled");
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));

        // A concurrent edit while queued invalidates the deferred proposal as stale_revision.
        let (req, reply, _) = request(&app, make_body(revision));
        app.start_remote_pair(&ctx, req, false);
        app.session.apply("project.rename", &json!({"name":"Changed mid-review"})).unwrap();
        let stale = (0..64)
            .find_map(|_| {
                app.poll_remote_pair(&ctx);
                reply.try_recv().ok()
            })
            .unwrap();
        assert_eq!(stale["code"], "stale_revision");
        assert_eq!(stale["details"], json!({"current_revision": revision + 1}));
    }

    /// A dialog that holds the editor refuses a pair edit with the same structured blocker as
    /// direct dispatch, both when the request is admitted and when its prepared job completes,
    /// and nothing is published.
    #[test]
    fn remote_pair_refusal_names_the_blocking_dialog() {
        let (mut app, ctx, _) = fixture();
        let pins: Vec<_> = (0..4)
            .map(|i| {
                app.session
                    .apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":i * 25_400_000,"y_nm":0,"expected_revision":app.session.revision()}))
                    .unwrap();
                json!({"symbol":app.session.project().unwrap().symbols().last().unwrap().id(),"terminal":"1"})
            })
            .collect();
        for [a, b] in pins.as_chunks::<2>().0 {
            app.session.apply(pcbcraft_engine::CONNECT_PINS, &json!({"from":a,"to":b,"expected_revision":app.session.revision()})).unwrap();
            app.session.apply(nets::PROMOTE, &json!({"anchor":a,"expected_revision":app.session.revision()})).unwrap();
        }
        let registry = app.session.project().unwrap().inspect_net_registry().unwrap();
        let ids: Vec<_> = registry["nets"].as_array().unwrap().iter().map(|net| net["id"].clone()).collect();
        let [positive, negative] = ids.as_slice() else { panic!("two independently promoted nets") };
        let before = app.session.snapshot().unwrap();
        let revision = app.session.revision();
        let body = json!({"method":"engine.execute","params":{"command":nets::CREATE_PAIR,"inspect":false,"params":{
            "pair":nets::new_pair_id().unwrap(),"positive":positive,"negative":negative,"name":"Link","expected_revision":revision}}});
        let assert_blocked = |result: &Value| {
            assert_eq!(result["code"], "unavailable", "{result}");
            assert_eq!(result["details"]["blocker"], "dialog", "{result}");
            assert_eq!(result["details"]["dialog"]["kind"], "about", "{result}");
        };

        // Admission: the dialog is already open.
        app.dialog = Dialog::About;
        let (admitted, reply, _) = request(&app, body.clone());
        app.start_remote_pair(&ctx, admitted, false);
        assert_blocked(&reply.try_recv().unwrap());
        assert!(!app.remote_pair.queue.busy());

        // Completion: the dialog opens while the job prepares.
        app.dialog = Dialog::None;
        let (prepared, reply, authority) = request(&app, body);
        app.start_remote_pair(&ctx, prepared, false);
        app.dialog = Dialog::About;
        let result = (0..512)
            .find_map(|_| {
                app.poll_remote_pair_with_boundary(&ctx, |_| panic!("a refused edit does not arbitrate a commit"));
                reply.try_recv().ok()
            })
            .unwrap();
        assert_blocked(&result);
        assert_eq!(*authority.decision.lock().unwrap(), RequestDecision::Pending);
        assert_eq!(app.session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert!(app.session.project().unwrap().differential_pairs().is_empty());
    }

    /// An effectful deferred `pcb.merge_tracks` apply must acquire `RequestAuthority::grant_commit`
    /// after validation and immediately before publication; if cancellation wins at that boundary,
    /// the board and undo history remain unchanged. A live apply transitions the authority to
    /// `Committing` and publishes one undoable step, while a dry-run preview leaves it `Pending`.
    #[test]
    fn remote_merge_tracks_requires_commit_grant_before_publication() {
        let (mut app, ctx, base) = fixture();
        let mut route = base["params"]["params"].clone();
        route["points"] = json!([
            {"x_nm": 0, "y_nm": 0},
            {"x_nm": 1_000_000, "y_nm": 0},
            {"x_nm": 2_000_000, "y_nm": 0},
            {"x_nm": 3_000_000, "y_nm": 0},
        ]);
        app.session.apply(pcbcraft_engine::ADD_TRACKS, &route).unwrap();
        let target = app.session.project().unwrap().board_target().unwrap();
        let tracks: Vec<_> = app.session.project().unwrap().board_view(target).unwrap().tracks().iter().map(|t| t.id).collect();
        assert_eq!(tracks.len(), 3);
        let before = app.session.snapshot().unwrap();
        let before_bytes = pcbcraft_engine::persistence::encode_documents(before.clone()).unwrap();
        let revision = app.session.revision();
        let make_body = |expected_revision: u64, dry_run: bool| {
            json!({"method":"engine.execute","params":{"command":pcbcraft_engine::MERGE_TRACKS,"inspect":false,"params":{
                "board":target.board,"tracks":tracks,"dry_run":dry_run,"expected_revision":expected_revision}}})
        };

        // Dry-run preview does not consume the commit grant.
        let (req, reply, preview_authority) = request(&app, make_body(revision, true));
        app.start_remote_copper(&ctx, req, false);
        let preview = (0..500)
            .find_map(|_| {
                app.poll_remote_copper(&ctx);
                reply.try_recv().ok()
            })
            .expect("preview completes");
        assert_eq!(preview["result"]["merge_tracks"]["changed"], json!(true));
        assert_eq!(*preview_authority.decision.lock().unwrap(), RequestDecision::Pending);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), revision);

        // If the commit grant is lost right before publication (while `request.expired()` is
        // still false so `poll_remote_copper` reaches `grant_commit` after worker validation),
        // publication is refused and board + undo history stay untouched.
        let (req, reply, lost_authority) = request(&app, make_body(revision, false));
        app.start_remote_copper(&ctx, req, false);
        *lost_authority.decision.lock().unwrap() = RequestDecision::Committing;
        let refused = (0..500)
            .find_map(|_| {
                app.poll_remote_copper(&ctx);
                reply.try_recv().ok()
            })
            .expect("lost-grant apply returns cancellation");
        assert_eq!(refused["code"], json!("cancelled"), "{refused}");
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), revision);
        assert_eq!(app.session.project().unwrap().board_view(target).unwrap().tracks().len(), 3);
        assert_eq!(pcbcraft_engine::persistence::encode_documents(app.session.snapshot().unwrap()).unwrap(), before_bytes);

        // Undo still undoes the earlier `ADD_TRACKS` (no phantom merge history entry was pushed).
        // `Session::revision` is monotonic, so undo + redo advances it by 2 while restoring `before_bytes`.
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(app.session.project().unwrap().board_view(target).unwrap().tracks().len(), 0);
        app.session.apply("edit.redo", &Value::Null).unwrap();
        assert_eq!(app.session.project().unwrap().board_view(target).unwrap().tracks().len(), 3);
        assert_eq!(app.session.revision(), revision + 2);
        assert_eq!(pcbcraft_engine::persistence::encode_documents(app.session.snapshot().unwrap()).unwrap(), before_bytes);

        // With a live grant, apply acquires `Committing`, publishes one undoable step, and undo restores `before`.
        let cur_revision = app.session.revision();
        let (req, reply, live_authority) = request(&app, make_body(cur_revision, false));
        app.start_remote_copper(&ctx, req, false);
        let applied = (0..500)
            .find_map(|_| {
                app.poll_remote_copper(&ctx);
                reply.try_recv().ok()
            })
            .expect("live-grant apply completes");
        assert_eq!(applied["result"]["revision"], json!(cur_revision + 1), "{applied}");
        assert_eq!(*live_authority.decision.lock().unwrap(), RequestDecision::Committing);
        assert_eq!(app.session.revision(), cur_revision + 1);
        assert_eq!(app.session.project().unwrap().board_view(target).unwrap().tracks().len(), 1);
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(pcbcraft_engine::persistence::encode_documents(app.session.snapshot().unwrap()).unwrap(), before_bytes);
    }

    /// Deferred `pcb.add_tracks` with `remove_loops` returns its `loop_removal` diff on both
    /// preview and apply, leaves the commit grant untouched on `dry_run`, refuses publication
    /// when the grant is lost, and publishes one undoable step when granted.
    #[test]
    fn remote_loop_removal_dry_run_and_commit_grant() {
        let (mut app, ctx, base) = fixture();
        let layer = base["params"]["params"]["layer"].clone();
        let mut old_route = base["params"]["params"].clone();
        old_route["points"] = json!([
            {"x_nm": 0, "y_nm": 0},
            {"x_nm": 0, "y_nm": 6_000_000},
            {"x_nm": 10_000_000, "y_nm": 6_000_000},
            {"x_nm": 10_000_000, "y_nm": 0},
        ]);
        app.session.apply(pcbcraft_engine::ADD_TRACKS, &old_route).unwrap();
        let target = app.session.project().unwrap().board_target().unwrap();
        let old_tracks: Vec<_> = app.session.project().unwrap().board_view(target).unwrap().tracks().iter().map(|t| t.id).collect();
        assert_eq!(old_tracks.len(), 3);
        let before = app.session.snapshot().unwrap();
        let before_bytes = pcbcraft_engine::persistence::encode_documents(before.clone()).unwrap();
        let revision = app.session.revision();
        let make_body = |expected_revision: u64, dry_run: bool| {
            json!({"method":"engine.execute","params":{"command":pcbcraft_engine::ADD_TRACKS,"inspect":false,"params":{
                "board":target.board,"layer":layer,"width_nm":250_000,
                "points":[{"x_nm":0,"y_nm":0},{"x_nm":0,"y_nm":-6_000_000},{"x_nm":10_000_000,"y_nm":-6_000_000},{"x_nm":10_000_000,"y_nm":0}],
                "remove_loops":true,"dry_run":dry_run,"expected_revision":expected_revision}}})
        };

        // Dry-run preview returns `loop_removal` without consuming the commit grant or mutating state.
        let (req, reply, preview_authority) = request(&app, make_body(revision, true));
        app.start_remote_copper(&ctx, req, false);
        let preview = (0..500)
            .find_map(|_| {
                app.poll_remote_copper(&ctx);
                reply.try_recv().ok()
            })
            .expect("loop-removal preview completes");
        assert_eq!(preview["result"]["revision"], json!(revision), "{preview}");
        assert_eq!(preview["result"]["loop_removal"]["dry_run"], json!(true));
        assert_eq!(preview["result"]["loop_removal"]["changed"], json!(true));
        assert_eq!(preview["result"]["loop_removal"]["removed_tracks"], json!(old_tracks));
        assert!(
            preview["result"].get("track_ids").is_none()
                && preview["result"].get("via_ids").is_none()
                && preview["result"].get("replacement_track_ids").is_none(),
            "{preview}"
        );
        assert_eq!(*preview_authority.decision.lock().unwrap(), RequestDecision::Pending);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), revision);

        // Lost commit grant before publication cancels without mutating tracks or undo history.
        let (req, reply, lost_authority) = request(&app, make_body(revision, false));
        app.start_remote_copper(&ctx, req, false);
        *lost_authority.decision.lock().unwrap() = RequestDecision::Committing;
        let refused = (0..500)
            .find_map(|_| {
                app.poll_remote_copper(&ctx);
                reply.try_recv().ok()
            })
            .expect("lost-grant loop removal returns cancellation");
        assert_eq!(refused["code"], json!("cancelled"), "{refused}");
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), revision);
        assert_eq!(pcbcraft_engine::persistence::encode_documents(app.session.snapshot().unwrap()).unwrap(), before_bytes);

        // With a live grant, apply publishes one undoable step with the same `removed_tracks`.
        let (req, reply, live_authority) = request(&app, make_body(revision, false));
        app.start_remote_copper(&ctx, req, false);
        let applied = (0..500)
            .find_map(|_| {
                app.poll_remote_copper(&ctx);
                reply.try_recv().ok()
            })
            .expect("live-grant loop removal completes");
        assert_eq!(applied["result"]["revision"], json!(revision + 1), "{applied}");
        assert_eq!(applied["result"]["loop_removal"]["dry_run"], json!(false));
        assert_eq!(applied["result"]["loop_removal"]["changed"], json!(true));
        assert_eq!(applied["result"]["loop_removal"]["removed_tracks"], json!(old_tracks));
        let mut created_tracks: Vec<_> = applied["result"]["track_ids"].as_array().unwrap().iter().map(|id| id.as_str().unwrap()).collect();
        assert_eq!(created_tracks.len(), 3);
        created_tracks.sort_unstable();
        assert_eq!(json!(created_tracks), applied["result"]["loop_removal"]["added_tracks"]);
        assert_eq!(applied["result"]["via_ids"], json!([]));
        assert_eq!(applied["result"]["replacement_track_ids"], json!([]));
        assert_eq!(*live_authority.decision.lock().unwrap(), RequestDecision::Committing);
        assert_eq!(app.session.revision(), revision + 1);
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(pcbcraft_engine::persistence::encode_documents(app.session.snapshot().unwrap()).unwrap(), before_bytes);
    }

    /// Measure editor-thread admission and completion separately for deferred `pcb.merge_tracks`
    /// on `envelope-v1` (65,536 tracks, 32,768 selected) using the native desktop worker queue.
    #[cfg(all(feature = "performance-harness", not(target_arch = "wasm32")))]
    pub(super) fn measure_envelope_v1_native_merge() {
        use pcbcraft_engine as engine;
        let _worker_lock = crate::board_drc::jobs::native_test_lock();
        let artifact_json = crate::performance::generate("envelope-v1", "test").unwrap();
        let artifact: Value = serde_json::from_str(&artifact_json).unwrap();
        let archive: Vec<u8> = serde_json::from_value(artifact["project"].clone()).unwrap();
        let project = engine::persistence::decode_packed(&archive).unwrap().project;
        let ctx = egui::Context::default();
        let mut app = PcbApp::default();
        app.remote_copper.queue.enable_native_worker();
        app.session.open_snapshot(project);
        app.live_control = Some(LiveControl::start(&ctx).unwrap());
        let target = app.session.project().unwrap().board_target().unwrap();
        let selected: Vec<_> = {
            let tracks = app.session.project().unwrap().board_view(target).unwrap().tracks();
            assert_eq!(tracks.len(), 65_536);
            tracks.iter().take(32_768).map(|t| t.id).collect()
        };
        let cur_rev = app.session.revision();
        let cur_snapshot = app.session.snapshot().unwrap();
        let make_body = |rev: u64, dry_run: bool| {
            json!({"method":"engine.execute","params":{"command":engine::MERGE_TRACKS,"inspect":false,"params":{
                "board":target.board,"tracks":selected,"dry_run":dry_run,"expected_revision":rev}}})
        };

        // Preview on the native desktop worker: measure admission and completion separately.
        let (mut req, reply, preview_authority) = request(&app, make_body(cur_rev, true));
        req.deadline = Instant::now() + Duration::from_secs(60);
        let preview_wall_start = Instant::now();
        let t_admit = Instant::now();
        app.start_remote_copper(&ctx, req, false);
        let preview_admission_ms = t_admit.elapsed().as_secs_f64() * 1_000.0;
        let (preview_response, preview_completion_ms) = loop {
            let t_poll = Instant::now();
            app.poll_remote_copper(&ctx);
            let dt = t_poll.elapsed().as_secs_f64() * 1_000.0;
            if let Ok(value) = reply.try_recv() {
                break (value, dt);
            }
            assert!(preview_wall_start.elapsed() < Duration::from_secs(60), "native envelope-v1 merge preview timed out");
            std::thread::sleep(Duration::from_millis(1));
        };
        let preview_wall_ms = preview_wall_start.elapsed().as_secs_f64() * 1_000.0;
        assert_eq!(preview_response["result"]["revision"], json!(cur_rev));
        assert_eq!(preview_response["result"]["merge_tracks"]["dry_run"], json!(true));
        assert_eq!(preview_response["result"]["merge_tracks"]["changed"], json!(true));
        assert_eq!(*preview_authority.decision.lock().unwrap(), RequestDecision::Pending);
        assert!(Arc::ptr_eq(&cur_snapshot, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.revision(), cur_rev);

        // Apply on the native desktop worker: measure admission and completion separately.
        let (mut req, reply, apply_authority) = request(&app, make_body(cur_rev, false));
        req.deadline = Instant::now() + Duration::from_secs(60);
        let apply_wall_start = Instant::now();
        let t_admit = Instant::now();
        app.start_remote_copper(&ctx, req, false);
        let apply_admission_ms = t_admit.elapsed().as_secs_f64() * 1_000.0;
        let (apply_response, apply_completion_ms) = loop {
            let t_poll = Instant::now();
            app.poll_remote_copper(&ctx);
            let dt = t_poll.elapsed().as_secs_f64() * 1_000.0;
            if let Ok(value) = reply.try_recv() {
                break (value, dt);
            }
            assert!(apply_wall_start.elapsed() < Duration::from_secs(60), "native envelope-v1 merge apply timed out");
            std::thread::sleep(Duration::from_millis(1));
        };
        let apply_wall_ms = apply_wall_start.elapsed().as_secs_f64() * 1_000.0;
        let result = &apply_response["result"];
        assert_eq!(result["revision"], json!(cur_rev + 1), "{apply_response}");
        assert_eq!(result["merge_tracks"]["dry_run"], json!(false));
        assert_eq!(*apply_authority.decision.lock().unwrap(), RequestDecision::Committing);
        for key in ["before", "after", "removed", "reshaped", "locked", "changed"] {
            assert_eq!(result["merge_tracks"][key], preview_response["result"]["merge_tracks"][key], "{key}");
        }
        let removed = result["merge_tracks"]["removed"].as_array().unwrap().len();
        assert!(removed > 0);
        assert_eq!(app.session.revision(), cur_rev + 1);
        assert_eq!(app.session.project().unwrap().board_view(target).unwrap().tracks().len(), 65_536 - removed);

        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&cur_snapshot, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.project().unwrap().board_view(target).unwrap().tracks().len(), 65_536);

        eprintln!(
            "NATIVE-TIMING preview_admission_ms={preview_admission_ms:.2} preview_completion_ms={preview_completion_ms:.2} preview_wall_ms={preview_wall_ms:.1} apply_admission_ms={apply_admission_ms:.2} apply_completion_ms={apply_completion_ms:.2} apply_wall_ms={apply_wall_ms:.1} removed={removed}"
        );
    }
}

#[cfg(all(test, feature = "performance-harness"))]
pub(crate) fn verify_envelope_v1_deferred_merge() {
    copper_tests::verify_envelope_v1_deferred_merge();
}

#[cfg(all(test, feature = "performance-harness", not(target_arch = "wasm32")))]
pub(crate) fn measure_envelope_v1_native_merge() {
    copper_tests::measure_envelope_v1_native_merge();
}

#[cfg(all(test, any(unix, windows)))]
mod item_delete_tests {
    use super::*;
    /// Only the reviewed part-deletion command passes its own modal guard; other commands and
    /// unrelated dialogs retain ordinary live-control refusal.
    #[test]
    fn deletion_confirmation_is_reachable_without_bypassing_other_dialogs() {
        let (_temp, mut app, key) = crate::native_sources::items::tests::fixture();
        let ctx = egui::Context::default();
        app.begin_library_item_delete(&ctx, "deletable-item", &key).unwrap();
        crate::native_sources::items::tests::finish(&mut app, &ctx);
        let editor = LiveEditor { app: &mut app, ctx: &ctx };
        assert!(editor.refusal("app.library_delete_part").is_none());
        assert!(editor.refusal("app.part_edit").is_some());
        assert!(editor.refusal("app.library_delete_symbol").is_some(), "a part review holds the symbol command");
        editor.app.dialog = Dialog::About;
        assert!(editor.refusal("app.library_delete_part").is_some());
    }
    /// A symbol review lets only `app.library_delete_symbol` through its modal guard (#707).
    #[test]
    fn symbol_review_passes_only_the_symbol_command() {
        let (_temp, mut app, key) = crate::native_sources::items::tests::symbol_fixture();
        let ctx = egui::Context::default();
        app.begin_library_item_delete(&ctx, "deletable-symbol", &key).unwrap();
        crate::native_sources::items::tests::finish(&mut app, &ctx);
        let editor = LiveEditor { app: &mut app, ctx: &ctx };
        assert!(editor.refusal("app.library_delete_symbol").is_none());
        assert!(editor.refusal("app.library_delete_part").is_some());
    }
    /// A footprint review lets only `app.library_delete_footprint` through its modal guard (#707).
    #[test]
    fn footprint_review_passes_only_the_footprint_command() {
        let (_temp, mut app, key) = crate::native_sources::items::tests::footprint_fixture();
        let ctx = egui::Context::default();
        app.begin_library_item_delete(&ctx, "deletable-footprint", &key).unwrap();
        crate::native_sources::items::tests::finish(&mut app, &ctx);
        let editor = LiveEditor { app: &mut app, ctx: &ctx };
        assert!(editor.refusal("app.library_delete_footprint").is_none());
        assert!(editor.refusal("app.library_delete_symbol").is_some());
        assert!(editor.refusal("app.library_delete_part").is_some());
    }
}

#[cfg(test)]
mod package_completion_tests {
    use super::*;
    use pcbcraft_engine::{COMPLETE_PACKAGES, PLACE_SYMBOL, library::sources};

    fn fixture() -> (PcbApp, egui::Context) {
        let ctx = egui::Context::default();
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({})).unwrap();
        app.session
            .execute(
                sources::LOAD,
                &json!({"source":"completion-test","documents":{
                    "library.json":include_str!("../../../examples/native-parts/library.json"),
                    "symbols/dual.json":include_str!("../../../examples/native-parts/symbols/dual-amplifier.json"),
                }}),
            )
            .unwrap();
        let definition = app.session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
        let digest = sources::symbol_digest(&definition).unwrap();
        for (unit, x) in [("a", 0), ("b", 25_400_000)] {
            app.session
                .apply(
                    PLACE_SYMBOL,
                    &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,
                        "definition_digest":digest,"unit":unit,"x_nm":x,"y_nm":0,"expected_revision":app.session.revision()}),
                )
                .unwrap();
        }
        app.live_control = Some(LiveControl::start(&ctx).unwrap());
        (app, ctx)
    }

    fn request(app: &PcbApp, body: Value) -> (Request, Receiver<Value>, Arc<RequestAuthority>) {
        let (reply, receive) = mpsc::sync_channel(1);
        let authority = Arc::new(RequestAuthority::default());
        (
            Request {
                body,
                deadline: Instant::now() + Duration::from_secs(10),
                reply,
                generation: app.live_control.as_ref().unwrap().current(),
                authority: authority.clone(),
                timing: None,
                warnings: Vec::new(),
            },
            receive,
            authority,
        )
    }

    fn poll_until_reply(app: &mut PcbApp, ctx: &egui::Context, reply: &Receiver<Value>) -> Value {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.poll_remote_package_completion(ctx);
            if let Ok(value) = reply.try_recv() {
                return value;
            }
            assert!(Instant::now() < deadline, "timed out waiting for deferred package completion");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Live package completion prepares off the editor thread for both Preview and Apply,
    /// while rechecking revision, endpoint lease, cancellation, deadline and modal policy
    /// immediately before atomic publication.
    #[test]
    fn deferred_package_completion_runs_off_editor_thread_and_rechecks_before_commit() {
        let (mut app, ctx) = fixture();
        let revision = app.session.revision();
        let before = app.session.snapshot().unwrap();
        let preview_body = json!({"method":"engine.execute","params":{"command":COMPLETE_PACKAGES,"inspect":false,"params":{
            "scope":"project","dry_run":true,"expected_revision":revision}}});
        assert!(app.defer_package_completion(&preview_body));
        let (req, reply, _) = request(&app, preview_body);
        app.start_remote_package_completion(&ctx, req, false);
        assert!(app.remote_package_completion.busy());
        let preview = poll_until_reply(&mut app, &ctx, &reply);
        assert_eq!(preview["result"]["revision"], revision);
        assert_eq!(preview["result"]["changes"].as_array().unwrap().len(), 1);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert!(!app.remote_package_completion.busy());

        for mode in 0..7 {
            let (mut app, ctx) = fixture();
            let revision = app.session.revision();
            let before = app.session.snapshot().unwrap();
            let body = json!({"method":"engine.execute","params":{"command":COMPLETE_PACKAGES,"inspect":false,"params":{
                "scope":"project","dry_run":false,"expected_revision":revision}}});
            let (req, reply, authority) = request(&app, body.clone());
            app.start_remote_package_completion(&ctx, req, false);
            assert!(app.remote_package_completion.busy());
            assert_eq!(app.session.revision(), revision);
            match mode {
                1 => {
                    app.session.apply("project.rename", &json!({"name":"Concurrent MCP edit"})).unwrap();
                }
                2 => authority.cancel(),
                3 => app.remote_package_completion.pending.as_mut().unwrap().request.deadline = Instant::now(),
                4 => app.live_control = None,
                5 => app.dialog = Dialog::About,
                6 => {
                    let (second_req, second_reply, _) = request(&app, body);
                    app.start_remote_package_completion(&ctx, second_req, false);
                    let busy = second_reply.try_recv().unwrap();
                    assert_eq!(busy["code"], "busy");
                }
                _ => {}
            }
            let result = poll_until_reply(&mut app, &ctx, &reply);
            if mode == 0 || mode == 6 {
                assert_eq!(result["result"]["revision"], revision + 1, "{mode}: {result}");
                assert_eq!(result["result"]["changes"].as_array().unwrap().len(), 1);
                assert_eq!(app.session.revision(), revision + 1);
                app.session.apply("edit.undo", &Value::Null).unwrap();
                assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
            } else {
                let code = match mode {
                    1 => "stale_revision",
                    5 => "unavailable",
                    _ => "cancelled",
                };
                assert_eq!(result["code"], code, "{mode}: {result}");
                if mode != 1 {
                    assert_eq!(app.session.revision(), revision);
                    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
                }
            }
            assert!(!app.remote_package_completion.busy());
        }
    }

    /// Exercise the deferred rebind with a real Redo entry. Consuming the grant without
    /// expiring the request forces the final publication check to refuse a fully prepared edit.
    #[test]
    fn live_group_rebind_requires_the_final_grant_and_preserves_history() {
        let (mut app, ctx) = fixture();
        let part = app.session.project().unwrap().part_instance_addresses().next().unwrap();
        for name in ["Old", "Next"] {
            app.session.apply(part_groups::CREATE, &json!({"name":name, "expected_revision":app.session.revision()})).unwrap();
        }
        let ids = |name| app.session.project().unwrap().part_groups().groups.iter().find(|g| g.name == name).unwrap().id;
        let (old, next) = (ids("Old"), ids("Next"));
        let undo = app.session.snapshot().unwrap();
        app.session
            .apply(part_groups::SET_GROUPS, &json!({"part_instance":part,"groups":[old,next],"expected_revision":app.session.revision()}))
            .unwrap();
        let before = app.session.snapshot().unwrap();
        app.session.apply("project.rename", &json!({"name":"Later"})).unwrap();
        let redo = app.session.snapshot().unwrap();
        app.session.apply("edit.undo", &Value::Null).unwrap();
        let revision = app.session.revision();
        let body = json!({"method":"engine.execute","params":{"command":part_groups::REMOVE,"inspect":false,"params":{
            "group":old,"rebind":next,"expected_revision":revision}}});
        assert!(app.defer_package_completion(&body));
        for cancel in [true, false] {
            let (req, reply, authority) = request(&app, body.clone());
            app.start_remote_package_completion(&ctx, req, false);
            assert!(app.remote_package_completion.busy());
            if cancel {
                authority.cancel();
            } else {
                assert!(authority.grant_commit(Instant::now() + Duration::from_secs(5)));
            }
            let refused = poll_until_reply(&mut app, &ctx, &reply);
            assert_eq!(refused["code"], "cancelled", "{refused}");
            assert_eq!(app.session.revision(), revision);
            assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        }
        app.session.apply("edit.redo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&redo, &app.session.snapshot().unwrap()));
        app.session.apply("edit.undo", &Value::Null).unwrap();
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&undo, &app.session.snapshot().unwrap()));
        app.session.apply("edit.redo", &Value::Null).unwrap();
        let mut body = body;
        body["params"]["params"]["expected_revision"] = json!(app.session.revision());
        let (req, reply, _) = request(&app, body);
        app.start_remote_package_completion(&ctx, req, false);
        let success = poll_until_reply(&mut app, &ctx, &reply);
        assert_eq!(success["result"], json!({"revision":app.session.revision()}));
        let key = part_groups::part_instance_key(&part).unwrap();
        assert_eq!(app.session.project().unwrap().part_group_memberships().groups_of(key), &[next]);
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
    }

    /// An oversized live package completion returns `cap_exceeded` before publication on Apply
    /// and on dry runs, leaving revision, snapshot and Undo history unchanged.
    #[test]
    fn deferred_package_completion_refuses_oversized_apply_and_dry_run_before_commit() {
        let (mut app, ctx) = fixture();
        let before_rename = app.session.snapshot().unwrap();
        app.session.apply("project.rename", &json!({"name":"Prior edit"})).unwrap();
        let before = app.session.snapshot().unwrap();
        let revision = app.session.revision();
        app.remote_package_completion.reply_limit = Some(128);

        for dry_run in [true, false] {
            let body = json!({"method":"engine.execute","params":{"command":COMPLETE_PACKAGES,"inspect":false,"params":{
                "scope":"project","dry_run":dry_run,"expected_revision":revision}}});
            let (req, reply, _) = request(&app, body);
            app.start_remote_package_completion(&ctx, req, false);
            let answer = poll_until_reply(&mut app, &ctx, &reply);
            assert_eq!(answer["code"], "cap_exceeded", "dry_run={dry_run}: {answer}");
            assert!(answer["error"].as_str().unwrap().contains("16 MiB"), "{answer}");
            assert_eq!(app.session.revision(), revision);
            assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
            assert!(!app.remote_package_completion.busy());
        }

        // Undo reverts the prior rename rather than a refused package completion.
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before_rename, &app.session.snapshot().unwrap()));
        app.session.apply("edit.redo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        let redo_revision = app.session.revision();

        app.remote_package_completion.reply_limit = None;
        let apply_body = json!({"method":"engine.execute","params":{"command":COMPLETE_PACKAGES,"inspect":false,"params":{
            "scope":"project","dry_run":false,"expected_revision":redo_revision}}});
        let (req, reply, _) = request(&app, apply_body);
        app.start_remote_package_completion(&ctx, req, false);
        let answer = poll_until_reply(&mut app, &ctx, &reply);
        assert_eq!(answer["result"]["changes"].as_array().unwrap().len(), 1);
        assert_eq!(answer["result"]["revision"], redo_revision + 1);
        assert_eq!(app.session.revision(), redo_revision + 1);
    }

    /// Poll `poll_remote_block` in a tight bounded loop until the deferred block reply arrives.
    fn poll_block_until_reply(app: &mut PcbApp, ctx: &egui::Context, reply: &Receiver<Value>) -> Value {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.poll_remote_block(ctx);
            if let Ok(value) = reply.try_recv() {
                return value;
            }
            assert!(Instant::now() < deadline, "timed out waiting for deferred reusable block operation");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Wait until the deferred reusable-block worker thread has exited and freed its slot.
    fn wait_for_block_idle(app: &PcbApp) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.remote_block.busy() {
            assert!(Instant::now() < deadline, "reusable block slot stayed busy");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Retiring a cancelled or stale ordinary-frame block request must keep the live block slot
    /// busy until the running worker thread exits.
    #[test]
    fn cancelled_block_keeps_slot_until_worker_exits() {
        use pcbcraft_engine::clipboard::blocks::CAPTURE;

        let (mut app, ctx) = fixture();
        let sheet = app.session.project().unwrap().sheet_target().id();
        let rev = app.session.revision();
        let body = json!({"method":"engine.execute","params":{"command":CAPTURE,"inspect":false,"params":{
            "name":"Busy guard","sheet":sheet,"expected_revision":rev}}});
        let (req, reply, authority) = request(&app, body.clone());
        app.start_remote_block(&ctx, req, false);
        // Hold the worker lifetime open deterministically, even if the tiny capture finished.
        let worker = app.remote_block.worker.take().unwrap();
        let (release, wait) = mpsc::channel();
        app.remote_block.worker = Some(thread::spawn(move || {
            worker.join().unwrap();
            let _ = wait.recv();
        }));
        authority.cancel();
        app.poll_remote_block(&ctx);
        assert_eq!(reply.try_recv().unwrap()["code"], "cancelled");
        assert!(app.remote_block.pending.is_none());
        let (retry, refused, _) = request(&app, body);
        app.start_remote_block(&ctx, retry, false);
        assert_eq!(refused.try_recv().unwrap()["code"], "busy");
        release.send(()).unwrap();
        wait_for_block_idle(&app);
    }

    /// Live `schematic.capture_block` and `schematic.insert_block` prepare off the editor thread,
    /// recheck revision/lease/cancel/deadline/modal policy before publication, and refuse replies
    /// exceeding the wire byte limit without mutating revision or Undo history.
    #[test]
    fn deferred_block_runs_off_editor_thread_and_rechecks_before_commit() {
        use pcbcraft_engine::clipboard::blocks::{CAPTURE, INSERT};

        let (mut source_app, ctx) = fixture();
        let source_sheet = source_app.session.project().unwrap().sheet_target().id();
        let source_rev = source_app.session.revision();
        let source_before = source_app.session.snapshot().unwrap();
        let capture_body = json!({"method":"engine.execute","params":{"command":CAPTURE,"inspect":false,"params":{
            "name":"Live block","sheet":source_sheet,"expected_revision":source_rev}}});
        assert!(source_app.defer_block(&capture_body));
        let (req, reply, _) = request(&source_app, capture_body);
        source_app.start_remote_block(&ctx, req, false);
        assert!(source_app.remote_block.busy());
        let captured = poll_block_until_reply(&mut source_app, &ctx, &reply);
        assert_eq!(captured["result"]["revision"], source_rev);
        assert!(Arc::ptr_eq(&source_before, &source_app.session.snapshot().unwrap()));
        assert!(!source_app.remote_block.busy());
        let block_text = captured["result"]["block"].as_str().unwrap().to_owned();

        // Dry-run preview on a fresh destination project leaves state untouched.
        let (mut dest_app, ctx) = fixture();
        let dest_sheet = dest_app.session.project().unwrap().sheet_target().id();
        let dest_rev = dest_app.session.revision();
        let dest_before = dest_app.session.snapshot().unwrap();
        let preview_body = json!({"method":"engine.execute","params":{"command":INSERT,"inspect":false,"params":{
            "sheet":dest_sheet,"text":block_text,"x_nm":0,"y_nm":0,"dry_run":true,"expected_revision":dest_rev}}});
        assert!(dest_app.defer_block(&preview_body));
        let (req, reply, _) = request(&dest_app, preview_body);
        dest_app.start_remote_block(&ctx, req, false);
        let preview = poll_block_until_reply(&mut dest_app, &ctx, &reply);
        assert_eq!(preview["result"]["revision"], dest_rev);
        assert_eq!(preview["result"]["block_preview"]["name"], "Live block");
        assert!(Arc::ptr_eq(&dest_before, &dest_app.session.snapshot().unwrap()));

        // Commit modes: 0=ok, 1=stale revision, 2=cancelled, 3=expired, 4=disconnected, 5=modal, 6=busy.
        for mode in 0..7 {
            let (mut app, ctx) = fixture();
            let sheet = app.session.project().unwrap().sheet_target().id();
            let revision = app.session.revision();
            let before = app.session.snapshot().unwrap();
            let before_project = app.session.inspect()["project"].clone();
            let body = json!({"method":"engine.execute","params":{"command":INSERT,"inspect":false,"params":{
                "sheet":sheet,"text":block_text,"x_nm":25_400_000,"y_nm":0,"expected_revision":revision}}});
            let (req, reply, authority) = request(&app, body.clone());
            app.start_remote_block(&ctx, req, false);
            assert!(app.remote_block.busy());
            assert_eq!(app.session.revision(), revision);
            match mode {
                1 => {
                    app.session.apply("project.rename", &json!({"name":"Concurrent edit"})).unwrap();
                }
                2 => authority.cancel(),
                3 => app.remote_block.pending.as_mut().unwrap().request.deadline = Instant::now(),
                4 => app.live_control = None,
                5 => app.dialog = Dialog::About,
                6 => {
                    let (second_req, second_reply, _) = request(&app, body);
                    app.start_remote_block(&ctx, second_req, false);
                    let busy = second_reply.try_recv().unwrap();
                    assert_eq!(busy["code"], "busy");
                }
                _ => {}
            }
            let result = poll_block_until_reply(&mut app, &ctx, &reply);
            if mode == 0 || mode == 6 {
                assert!(app.session.revision() > revision, "{mode}: {result}");
                assert_eq!(result["result"]["revision"], app.session.revision(), "{mode}: {result}");
                app.session.apply("edit.undo", &Value::Null).unwrap();
                assert_eq!(app.session.inspect()["project"], before_project);
            } else {
                let code = match mode {
                    1 => "stale_revision",
                    5 => "unavailable",
                    _ => "cancelled",
                };
                assert_eq!(result["code"], code, "{mode}: {result}");
                if mode != 1 {
                    assert_eq!(app.session.revision(), revision);
                    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
                }
            }
            wait_for_block_idle(&app);
        }

        // Oversized reply refusal before publication leaves revision and Undo history untouched.
        let (mut app, ctx) = fixture();
        let sheet = app.session.project().unwrap().sheet_target().id();
        let revision = app.session.revision();
        let before = app.session.snapshot().unwrap();
        app.remote_block.reply_limit = Some(64);
        for (command, params) in [
            (CAPTURE, json!({"name":"Too big","sheet":sheet,"expected_revision":revision})),
            (INSERT, json!({"sheet":sheet,"text":block_text,"x_nm":0,"y_nm":0,"dry_run":true,"expected_revision":revision})),
            (INSERT, json!({"sheet":sheet,"text":block_text,"x_nm":0,"y_nm":0,"expected_revision":revision})),
        ] {
            let body = json!({"method":"engine.execute","params":{"command":command,"inspect":true,"params":params}});
            let (req, reply, _) = request(&app, body);
            app.start_remote_block(&ctx, req, false);
            let answer = poll_block_until_reply(&mut app, &ctx, &reply);
            assert_eq!(answer["code"], "cap_exceeded", "{command}: {answer}");
            assert!(answer["error"].as_str().unwrap().contains("16 MiB"), "{answer}");
            assert_eq!(app.session.revision(), revision);
            assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
            assert!(!app.remote_block.busy());
        }
    }

    /// Live bulk net-class and part-group requests prepare off the editor thread, enforce the
    /// preview reply byte limit, require the final commit grant for effectful edits and preserve
    /// both Undo and Redo history on refusal or cancellation.
    #[test]
    fn live_bulk_assignments_run_off_thread_check_preview_budget_and_require_final_grant() {
        let (mut app, ctx) = fixture();
        app.session
            .apply(
                pcbcraft_engine::net_labels::ADD,
                &json!({"name":"VBUS","style":"local","x_nm":0,"y_nm":25_400_000,"expected_revision":app.session.revision()}),
            )
            .unwrap();
        app.session
            .apply(pcbcraft_engine::net_classes::CREATE, &json!({"name":"Power","rules":{},"expected_revision":app.session.revision()}))
            .unwrap();
        app.session.apply(part_groups::CREATE, &json!({"name":"HighVoltage","expected_revision":app.session.revision()})).unwrap();
        let p = app.session.project().unwrap();
        let class = p.net_classes().definitions[0].id;
        let group = p.part_groups().groups[0].id;
        let part = p.part_instance_addresses().next().unwrap();
        let net_id = app.session.inspect()["project"]["net_registry"]["records"][0]["id"].clone();
        let target = json!({"kind":"persistent","project":p.id(),"scope":p.net_scope(),"net":net_id});
        let undo = app.session.snapshot().unwrap();
        app.session.apply("project.rename", &json!({"name":"Before"})).unwrap();
        let before = app.session.snapshot().unwrap();
        app.session.apply("project.rename", &json!({"name":"Later"})).unwrap();
        let mut redo = app.session.snapshot().unwrap();
        app.session.apply("edit.undo", &Value::Null).unwrap();

        for (command, base_params) in [
            (nets::SET_CLASSES_BULK, json!({"targets":[{"target":target,"classes":[class]}]})),
            (part_groups::SET_GROUPS_BULK, json!({"part_instances":[{"part_instance":part,"groups":[group]}]})),
        ] {
            let revision = app.session.revision();
            let mut preview_params = base_params.clone();
            preview_params["expected_revision"] = json!(revision);
            preview_params["dry_run"] = json!(true);
            let preview_body = json!({"method":"engine.execute","params":{"command":command,"inspect":false,"params":preview_params}});
            assert!(app.defer_package_completion(&preview_body));
            let (mut req, reply, _) = request(&app, preview_body.clone());
            let timing = Arc::new(Mutex::new(LiveRequestTiming::new(0, 0)));
            req.timing = Some(timing.clone());
            app.start_remote_package_completion(&ctx, req, false);
            assert!(app.remote_package_completion.busy());
            let preview = poll_until_reply(&mut app, &ctx, &reply);
            assert!(timing.lock().unwrap().editor.reply_size_check_ns > 0);
            assert_eq!(preview["result"]["revision"], revision, "{command}: {preview}");
            assert_eq!(preview["result"]["assignments"].as_array().unwrap().len(), 1);
            assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));

            app.remote_package_completion.reply_limit = Some(32);
            let (req, reply, _) = request(&app, preview_body);
            app.start_remote_package_completion(&ctx, req, false);
            let capped = poll_until_reply(&mut app, &ctx, &reply);
            assert_eq!(capped["code"], "cap_exceeded", "{command}: {capped}");
            assert_eq!(capped["details"]["max_reply_bytes"], json!(32));
            assert_eq!(app.session.revision(), revision);
            assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
            app.remote_package_completion.reply_limit = None;

            let mut apply_params = base_params.clone();
            apply_params["expected_revision"] = json!(revision);
            let apply_body = json!({"method":"engine.execute","params":{"command":command,"inspect":false,"params":apply_params}});
            assert!(app.defer_package_completion(&apply_body));
            for cancel in [true, false] {
                let (req, reply, authority) = request(&app, apply_body.clone());
                app.start_remote_package_completion(&ctx, req, false);
                assert!(app.remote_package_completion.busy());
                if cancel {
                    authority.cancel();
                } else {
                    assert!(authority.grant_commit(Instant::now() + Duration::from_secs(5)));
                }
                let refused = poll_until_reply(&mut app, &ctx, &reply);
                assert_eq!(refused["code"], "cancelled", "{command}: {refused}");
                assert_eq!(app.session.revision(), revision);
                assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
            }
            app.session.apply("edit.redo", &Value::Null).unwrap();
            assert!(Arc::ptr_eq(&redo, &app.session.snapshot().unwrap()));
            app.session.apply("edit.undo", &Value::Null).unwrap();
            app.session.apply("edit.undo", &Value::Null).unwrap();
            assert!(Arc::ptr_eq(&undo, &app.session.snapshot().unwrap()));
            app.session.apply("edit.redo", &Value::Null).unwrap();

            let mut fresh_body = apply_body;
            fresh_body["params"]["params"]["expected_revision"] = json!(app.session.revision());
            let expected_revision = app.session.revision() + 1;
            let (mut req, reply, _) = request(&app, fresh_body);
            let timing = Arc::new(Mutex::new(LiveRequestTiming::new(0, 0)));
            req.timing = Some(timing.clone());
            app.start_remote_package_completion(&ctx, req, false);
            let success = poll_until_reply(&mut app, &ctx, &reply);
            assert_eq!(timing.lock().unwrap().editor.reply_size_check_ns, 0);
            assert_eq!(success["result"], json!({"revision":expected_revision}), "{command}: {success}");
            assert_eq!(app.session.revision(), expected_revision);
            if command == part_groups::SET_GROUPS_BULK {
                let key = part_groups::part_instance_key(&part).unwrap();
                assert_eq!(app.session.project().unwrap().part_group_memberships().groups_of(key), &[group]);
            } else {
                let record = &app.session.inspect()["project"]["net_registry"]["records"][0];
                assert_eq!(record["class_bindings"][0]["class"], json!(class));
            }
            app.session.apply("edit.undo", &Value::Null).unwrap();
            assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
            app.session.apply("project.rename", &json!({"name":"Later"})).unwrap();
            redo = app.session.snapshot().unwrap();
            app.session.apply("edit.undo", &Value::Null).unwrap();
        }
    }
}

#[cfg(test)]
mod netlist_comparison_tests {
    use super::*;
    use pcbcraft_engine::{
        PLACE_RESISTOR,
        netlist::{COMPARE_NETLIST, EXPORT_NETLIST, compare::MAX_INPUTS},
    };

    fn fixture() -> (PcbApp, egui::Context) {
        let ctx = egui::Context::default();
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({"name":"Live Compare"})).unwrap();
        for x in [0, 25_400_000] {
            let rev = app.session.revision();
            app.session.apply(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":rev})).unwrap();
        }
        app.live_control = Some(LiveControl::start(&ctx).unwrap());
        (app, ctx)
    }

    fn request(app: &PcbApp, body: Value) -> (Request, Receiver<Value>, Arc<RequestAuthority>) {
        let (reply, receive) = mpsc::sync_channel(1);
        let authority = Arc::new(RequestAuthority::default());
        (
            Request {
                body,
                deadline: Instant::now() + Duration::from_secs(10),
                reply,
                generation: app.live_control.as_ref().unwrap().current(),
                authority: authority.clone(),
                timing: None,
                warnings: Vec::new(),
            },
            receive,
            authority,
        )
    }

    fn poll_until_reply(app: &mut PcbApp, ctx: &egui::Context, reply: &Receiver<Value>) -> Value {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.poll_remote_netlist_comparison(ctx);
            if let Ok(value) = reply.try_recv() {
                return value;
            }
            assert!(Instant::now() < deadline, "timed out waiting for deferred netlist comparison");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn cancelled_comparison_keeps_slot_until_worker_exits() {
        let (mut app, ctx) = fixture();
        let body = json!({"method":"engine.execute","params":{"command":COMPARE_NETLIST,"inspect":false,"params":{"inputs":["open","open"]}}});
        let (req, reply, authority) = request(&app, body.clone());
        app.start_remote_netlist_comparison(&ctx, req, false);
        // Hold the worker lifetime open deterministically, even if the tiny comparison finished.
        let worker = app.remote_netlist_comparison.worker.take().unwrap();
        let (release, wait) = mpsc::channel();
        app.remote_netlist_comparison.worker = Some(thread::spawn(move || {
            worker.join().unwrap();
            let _ = wait.recv();
        }));
        authority.cancel();
        app.poll_remote_netlist_comparison(&ctx);
        assert_eq!(reply.try_recv().unwrap()["code"], "cancelled");
        assert!(app.remote_netlist_comparison.pending.is_none());
        let (retry, refused, _) = request(&app, body);
        app.start_remote_netlist_comparison(&ctx, retry, false);
        assert_eq!(refused.try_recv().unwrap()["code"], "busy");
        release.send(()).unwrap();
        wait_for_idle(&app);
    }

    fn wait_for_idle(app: &PcbApp) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.remote_netlist_comparison.busy() {
            assert!(Instant::now() < deadline, "netlist comparison slot stayed busy");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Live `project.compare_netlist` runs off the editor thread for both `inputs`+`full` and
    /// `netlist`, preserves revision/snapshot/Undo history, honours stale/cancel/modal/busy/size
    /// guards, and supports file-only `inputs` with no open project.
    #[test]
    fn deferred_netlist_comparison_runs_off_editor_thread_and_honours_cancel_stale_modal_and_limits() {
        let (mut app, ctx) = fixture();
        let before_rename = pcbcraft_engine::persistence::encode_documents(app.session.snapshot().unwrap()).unwrap();
        app.session.apply("project.rename", &json!({"name":"Undo Guard"})).unwrap();
        let before = app.session.snapshot().unwrap();
        let before_bytes = pcbcraft_engine::persistence::encode_documents(before.clone()).unwrap();
        let revision = app.session.revision();
        let exported = app.session.execute(EXPORT_NETLIST, &json!({})).unwrap()["netlist"]["files"][0]["contents"].clone();

        let eight_open_body = json!({"method":"engine.execute","params":{"command":COMPARE_NETLIST,"inspect":false,"params":{
            "inputs":vec!["open"; MAX_INPUTS],"report":"full"}}});
        assert!(app.defer_netlist_comparison(&eight_open_body));
        assert!(is_deferred_job(&eight_open_body));
        let single_body = json!({"method":"engine.execute","params":{"command":COMPARE_NETLIST,"inspect":false,"params":{
            "netlist":exported,"report":"full"}}});
        assert!(app.defer_netlist_comparison(&single_body));
        assert!(is_deferred_job(&single_body));

        let (req, reply, _) = request(&app, eight_open_body.clone());
        app.start_remote_netlist_comparison(&ctx, req, false);
        assert!(app.remote_netlist_comparison.busy());
        let out = poll_until_reply(&mut app, &ctx, &reply);
        assert_eq!(out["result"]["revision"], revision, "{out}");
        assert_eq!(out["result"]["comparison"]["matches"], true);
        assert_eq!(out["result"]["comparison"]["identical"], true);
        assert_eq!(out["result"]["comparison"]["comparisons"].as_array().unwrap().len(), MAX_INPUTS - 1);
        assert!(out["result"]["comparison"]["nets"].is_array());
        assert!(!app.remote_netlist_comparison.busy());
        assert_eq!(app.session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert_eq!(pcbcraft_engine::persistence::encode_documents(app.session.snapshot().unwrap()).unwrap(), before_bytes);

        // Invalid input combinations are refused synchronously without leaving work pending.
        for bad in [json!({}), json!({"netlist":exported,"inputs":["open","open"]})] {
            let body = json!({"method":"engine.execute","params":{"command":COMPARE_NETLIST,"inspect":false,"params":bad}});
            let (req, reply, _) = request(&app, body);
            app.start_remote_netlist_comparison(&ctx, req, false);
            assert!(!app.remote_netlist_comparison.busy());
            let err = reply.try_recv().unwrap();
            assert_eq!(err["code"], "invalid_params", "{err}");
        }

        // Oversized reply limit refuses with `unavailable` and preserves state and Undo history.
        app.remote_netlist_comparison.reply_limit = Some(64);
        let (req, reply, _) = request(&app, eight_open_body.clone());
        app.start_remote_netlist_comparison(&ctx, req, false);
        let too_big = poll_until_reply(&mut app, &ctx, &reply);
        assert_eq!(too_big["code"], "unavailable", "{too_big}");
        assert!(too_big["error"].as_str().unwrap().contains("16 MiB"), "{too_big}");
        assert!(!app.remote_netlist_comparison.busy());
        app.remote_netlist_comparison.reply_limit = None;

        // Undo reverts the prior rename and Redo restores it.
        app.session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(pcbcraft_engine::persistence::encode_documents(app.session.snapshot().unwrap()).unwrap(), before_rename);
        app.session.apply("edit.redo", &Value::Null).unwrap();
        assert_eq!(pcbcraft_engine::persistence::encode_documents(app.session.snapshot().unwrap()).unwrap(), before_bytes);

        // Exercise concurrent edit (stale), cancel, deadline, dropped endpoint, modal dialog and busy.
        for mode in 0..7 {
            let (mut app, ctx) = fixture();
            let revision = app.session.revision();
            let before = app.session.snapshot().unwrap();
            let (req, reply, authority) = request(&app, eight_open_body.clone());
            app.start_remote_netlist_comparison(&ctx, req, false);
            assert!(app.remote_netlist_comparison.busy());
            match mode {
                1 => {
                    app.session.apply("project.rename", &json!({"name":"Concurrent Edit"})).unwrap();
                }
                2 => authority.cancel(),
                3 => app.remote_netlist_comparison.pending.as_mut().unwrap().request.deadline = Instant::now(),
                4 => app.live_control = None,
                5 => app.dialog = Dialog::About,
                6 => {
                    let (second_req, second_reply, _) = request(&app, eight_open_body.clone());
                    app.start_remote_netlist_comparison(&ctx, second_req, false);
                    let busy = second_reply.try_recv().unwrap();
                    assert_eq!(busy["code"], "busy");
                }
                _ => {}
            }
            let result = poll_until_reply(&mut app, &ctx, &reply);
            if mode == 0 || mode == 6 {
                assert_eq!(result["result"]["revision"], revision, "{mode}: {result}");
                assert_eq!(result["result"]["comparison"]["matches"], true);
            } else {
                let code = match mode {
                    1 => "stale_revision",
                    5 => "unavailable",
                    _ => "cancelled",
                };
                assert_eq!(result["code"], code, "{mode}: {result}");
                if mode == 5 {
                    assert_eq!(result["details"]["blocker"], "dialog", "{result}");
                    assert_eq!(result["details"]["dialog"]["kind"], "about", "{result}");
                }
            }
            if mode != 1 {
                assert_eq!(app.session.revision(), revision);
                assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
            }
            wait_for_idle(&app);
        }

        // File-only `inputs` (both batch and `pin_map`) run off the editor thread even when no project is open.
        let ctx = egui::Context::default();
        let mut empty_app = PcbApp { live_control: Some(LiveControl::start(&ctx).unwrap()), ..Default::default() };
        let file_only = json!({"method":"engine.execute","params":{"command":COMPARE_NETLIST,"inspect":false,"params":{
            "inputs":[{"netlist":exported},{"netlist":exported}],"report":"full"}}});
        let (req, reply, _) = request(&empty_app, file_only);
        empty_app.start_remote_netlist_comparison(&ctx, req, false);
        assert!(empty_app.remote_netlist_comparison.busy());
        let answer = poll_until_reply(&mut empty_app, &ctx, &reply);
        assert_eq!(answer["result"]["revision"], 0, "{answer}");
        assert_eq!(answer["result"]["comparison"]["matches"], true);
        assert_eq!(answer["result"]["comparison"]["identical"], true);
        assert!(!empty_app.remote_netlist_comparison.busy());

        let doc: Value = serde_json::from_str(exported.as_str().unwrap()).unwrap();
        let part = doc["components"][0]["id"].as_str().unwrap();
        let term = doc["components"][0]["terminals"][0]["terminal"].as_str().unwrap();
        let twin_only = json!({"method":"engine.execute","params":{"command":COMPARE_NETLIST,"inspect":false,"params":{
            "inputs":[{"netlist":exported},{"netlist":exported}],
            "pin_map":[{"reference":{"part":part,"terminal":term},"twin":{"part":part,"terminal":term}}]}}});
        let (req, reply, _) = request(&empty_app, twin_only);
        empty_app.start_remote_netlist_comparison(&ctx, req, false);
        assert!(empty_app.remote_netlist_comparison.busy());
        let answer = poll_until_reply(&mut empty_app, &ctx, &reply);
        assert_eq!(answer["result"]["revision"], 0, "{answer}");
        assert_eq!(answer["result"]["comparison"]["matches"], true);
        assert_eq!(answer["result"]["comparison"]["differences"], json!([]));
        assert!(!empty_app.remote_netlist_comparison.busy());
    }
}

#[cfg(test)]
pub(crate) mod timing_tests {
    use super::*;
    use std::io::Cursor;

    use craft_control::loopback::Connection;
    use pcbcraft_mcp::{
        Server,
        live::Remote,
        timing::{SessionKind, TimingSink, WIRE_TIMING_KEY, run_id},
    };

    /// Exercise TRACE in the isolated diagnostic test process. Compare an actual JSON-RPC
    /// transcript and hold a separate request past its deadline without polling the editor.
    pub(crate) fn start_diagnostic_test(root: std::path::PathBuf) -> crate::diagnostics::Guard {
        let mut seed = pcbcraft_engine::Session::default();
        seed.apply("project.new", &json!({"name":"sensitive project"})).unwrap();
        let project = seed.snapshot().unwrap();
        let transcript = [json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"inspect_project","arguments":{}}})];
        let baseline = run_live_mcp(Arc::clone(&project), &transcript, None, None);
        let guard = crate::diagnostics::start(Some(root), None, None);
        assert_eq!(baseline, run_live_mcp(project, &transcript, None, None));
        let endpoint = LiveControl::start_with_wait(&egui::Context::default(), Duration::from_millis(100)).unwrap();
        let mut client =
            Connection::connect(endpoint.port, &endpoint.token, json!({"method":"project.inspect","params":{}}), Duration::from_secs(5)).unwrap();
        assert!(client.receive(4096).map_or(true, |reply| reply.is_none()));
        assert!(endpoint.poll().unwrap().is_none());
        let check = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::CHECK_DESIGN,"params":{}}});
        let mut client = Connection::connect(endpoint.port, &endpoint.token, check, Duration::from_secs(5)).unwrap();
        assert_eq!(client.receive(4096).unwrap().unwrap()["code"], "cancelled");
        assert!(endpoint.poll().unwrap().is_none());
        // Keep the receiver alive in both orders so try_send succeeds. The third
        // request follows the normal delivery path and must not log a late cancellation.
        for order in ["editor_first", "socket_first", "delivered"] {
            let (request, receiver) = Request::local(json!({}), Instant::now(), 0);
            let authority = Arc::clone(&request.authority);
            if order == "socket_first" {
                authority.note_reply(ReplyEvent::SocketAbandoned);
            }
            request.answer(Err(Failure::new(ErrorCode::Cancelled, "expired")));
            if order == "editor_first" {
                authority.note_reply(ReplyEvent::SocketAbandoned);
            }
            let reply = receiver.try_recv().unwrap();
            assert_eq!(reply["code"], "cancelled");
            if order == "delivered" {
                authority.trace.result(&reply);
            }
        }
        guard
    }

    /// Every record carries `record_version` 1, this process's run id and a UTC RFC 3339 start
    /// time (`YYYY-MM-DDThh:mm:ss.ffffffZ`). Start times follow the system clock, which may step
    /// back, so their order is not checked here.
    fn assert_record_identity(records: &[CallRecord]) {
        assert!(!records.is_empty());
        for record in records {
            let line = serde_json::to_value(record).unwrap();
            assert_eq!(line["record_version"], json!(1), "{line}");
            assert_eq!(line["run_id"], json!(run_id()), "{line}");
            let shape = "dddd-dd-ddTdd:dd:dd.ddddddZ";
            let started_at = line["started_at"].as_str().unwrap();
            assert!(
                started_at.len() == shape.len()
                    && started_at.bytes().zip(shape.bytes()).all(|(byte, want)| if want == b'd' { byte.is_ascii_digit() } else { byte == want }),
                "{line}"
            );
        }
    }

    /// Pump all live-control and deferred-job polls on `app` until `done` becomes true.
    fn pump_live(app: &mut PcbApp, ctx: &egui::Context, done: &AtomicBool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !done.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "live MCP client thread did not finish in time");
            app.poll_remote_check(ctx);
            app.poll_remote_fabrication(ctx);
            app.poll_remote_copper(ctx);
            app.poll_remote_pair(ctx);
            app.poll_remote_package_completion(ctx);
            app.poll_remote_screenshots(ctx);
            app.poll_live_control(ctx);
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Run a newline-delimited MCP transcript over a real loopback [`Remote`] connection into
    /// `app` loaded with `project`, pumping the editor thread until the MCP server exits, and
    /// return raw stdout bytes.
    fn run_live_mcp(
        project: Arc<pcbcraft_engine::Project>,
        transcript: &[Value],
        mcp_timing: Option<TimingSink>,
        editor_timing: Option<TimingSink>,
    ) -> Vec<u8> {
        let ctx = egui::Context::default();
        let mut app = PcbApp::default();
        app.session.open_snapshot(project);
        app.views.sync(&app.session);
        let live = LiveControl::start_with_timing(&ctx, editor_timing).unwrap();
        let port = live.port();
        let token = live.token.secret().to_owned();
        app.live_control = Some(live);

        let mut input = String::new();
        for line in transcript {
            input.push_str(&line.to_string());
            input.push('\n');
        }
        let done = Arc::new(AtomicBool::new(false));
        let done_worker = Arc::clone(&done);
        let client = thread::spawn(move || {
            let remote = Remote::new(port, &token).unwrap();
            let mut output = Vec::new();
            Server::new(Box::new(remote)).with_optional_timing(mcp_timing).serve(Cursor::new(input), &mut output).unwrap();
            done_worker.store(true, Ordering::Release);
            output
        });
        pump_live(&mut app, &ctx, &done);
        client.join().unwrap()
    }

    /// End-to-end live MCP calls (inspection, synchronous edit with inspection, window command,
    /// and deferred background design check) record every phase non-negatively, stay within total,
    /// preserve byte-identical MCP responses without leaking `_timing`, and do not double-record
    /// when the editor also holds a timing sink.
    #[test]
    fn live_mcp_records_all_phases_including_deferred_jobs_without_changing_replies() {
        let mut seed = pcbcraft_engine::Session::default();
        seed.apply("project.new", &json!({"name":"Live Timing","create_board":true})).unwrap();
        let project = seed.snapshot().unwrap();
        let transcript = vec![
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"inspect_project","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"execute","arguments":{"command":"project.rename","params":{"name":"Timed Live"},"inspect":true}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"execute","arguments":{"command":"window.set_panel","params":{"window":0,"panel":"browser","open":false}}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"execute","arguments":{"command":pcbcraft_engine::CHECK_DESIGN,"params":{}}}}),
        ];

        let untimed_output = run_live_mcp(Arc::clone(&project), &transcript, None, None);
        let (mcp_sink, mcp_captured) = TimingSink::memory();
        let (editor_sink, editor_captured) = TimingSink::memory();
        let timed_output = run_live_mcp(project, &transcript, Some(mcp_sink), Some(editor_sink));

        assert_eq!(timed_output, untimed_output, "live timing must leave every MCP reply byte-identical");
        assert!(!std::str::from_utf8(&timed_output).unwrap().contains(WIRE_TIMING_KEY), "wire timing envelope must never leak into MCP stdout");
        assert!(editor_captured.lock().unwrap().is_empty(), "editor sink must not duplicate records when the MCP client requested inline timing");

        let records = mcp_captured.lock().unwrap().clone();
        assert_eq!(records.len(), transcript.len());
        for record in &records {
            assert_eq!(record.session, SessionKind::Live);
            assert!(record.ok, "{record:?}");
            assert!(record.request_bytes > 0, "{record:?}");
            assert!(record.reply_bytes > 0, "{record:?}");
            assert!(record.phases.sum() <= record.total_ns, "phases {} > total {} in {record:?}", record.phases.sum(), record.total_ns);
            assert_eq!(record.clamped_ns, 0, "measured phases overlapped or were counted twice: {record:?}");
            let serialized = serde_json::to_value(record).unwrap();
            let phases = serialized["phases"].as_object().unwrap();
            for key in ["transport_ns", "dispatch_ns", "command_execution_ns", "response_preparation_ns"] {
                assert!(phases.get(key).and_then(Value::as_u64).is_some(), "missing {key} in {serialized}");
            }
            // Live transport phases are populated on every loopback call.
            assert!(record.phases.transport_ns > 0, "expected live transport_ns > 0: {record:?}");
        }

        assert_record_identity(&records);

        let rename = &records[1];
        assert_eq!(rename.command.as_deref(), Some("project.rename"));
        assert!(rename.details.post_edit_inspect_ns > 0, "live edit with inspect:true must time post-edit inspect: {rename:?}");

        let window_cmd = &records[2];
        assert_eq!(window_cmd.command.as_deref(), Some("window.set_panel"));

        let drc = &records[3];
        assert_eq!(drc.command.as_deref(), Some(pcbcraft_engine::CHECK_DESIGN));
        assert!(
            drc.details.deferred_run_ns > 0 || drc.details.deferred_queue_wait_ns > 0,
            "deferred design check must populate deferred job timing fields: {drc:?}"
        );
    }

    /// A live part-group rebind answers the same with timing on and off. Its default inspection
    /// is timed as post-edit inspection, apart from the commit's `execute_ns`, and a compact
    /// `inspect: false` rebind records no inspection.
    #[test]
    fn live_mcp_group_rebind_times_inspection_apart_from_execution() {
        use pcbcraft_engine::part_groups::{CREATE, REMOVE};
        let mut seed = pcbcraft_engine::Session::default();
        seed.apply("project.new", &json!({"name":"Live Rebind Timing","create_board":true})).unwrap();
        for name in ["First", "Second", "Third"] {
            seed.apply(CREATE, &json!({"name":name,"expected_revision":seed.revision()})).unwrap();
        }
        let group = |name: &str| seed.project().unwrap().part_groups().groups.iter().find(|g| g.name == name).unwrap().id;
        let (first, second, third) = (group("First"), group("Second"), group("Third"));
        let project = seed.snapshot().unwrap();
        let mut opened = pcbcraft_engine::Session::default();
        opened.open_snapshot(Arc::clone(&project));
        let revision = opened.revision();

        let call = |id: u64, source, destination, expected_revision: u64, inspect: bool| {
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"execute","arguments":{"command":REMOVE,"inspect":inspect,
                "params":{"group":source,"rebind":destination,"expected_revision":expected_revision}}}})
        };
        let transcript = vec![call(1, first, second, revision, true), call(2, second, third, revision + 1, false)];

        let untimed_output = run_live_mcp(Arc::clone(&project), &transcript, None, None);
        let (mcp_sink, mcp_captured) = TimingSink::memory();
        let timed_output = run_live_mcp(project, &transcript, Some(mcp_sink), None);
        assert_eq!(timed_output, untimed_output, "live rebind timing must leave every MCP reply byte-identical");

        let replies: Vec<Value> = std::str::from_utf8(&untimed_output).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(replies.len(), transcript.len());
        for reply in &replies {
            assert_ne!(reply["result"]["isError"], true, "{reply}");
        }

        let records = mcp_captured.lock().unwrap().clone();
        assert_eq!(records.len(), transcript.len());
        for record in &records {
            assert_eq!(record.command.as_deref(), Some(REMOVE));
            assert!(record.ok, "{record:?}");
            assert!(record.phases.sum() <= record.total_ns, "{record:?}");
            assert_eq!(record.clamped_ns, 0, "{record:?}");
        }
        assert!(records[0].details.post_edit_inspect_ns > 0, "a rebind's default inspection is post-edit inspection: {:?}", records[0]);
        assert_eq!(records[1].details.post_edit_inspect_ns, 0, "a compact rebind inspects nothing: {:?}", records[1]);
        assert_record_identity(&records);
    }

    /// Cached catalog requests and deferred edits answer the same with timing on and off. The
    /// bridge's repeated discovery revalidates its cached catalog with `if_none_match` and reuses
    /// it (a timed reuse hashes nothing), a current `if_none_match` on `list_commands` answers
    /// only `unchanged`, and copper edits run on the background worker with their queue wait and
    /// run time recorded, both the compact `inspect: false` reply and the inspected one.
    #[test]
    fn live_mcp_cached_catalog_and_deferred_edits_answer_the_same_timed_and_untimed() {
        use pcbcraft_engine::board::setup::{LayerPurpose, Side};
        let mut seed = pcbcraft_engine::Session::default();
        seed.apply("project.new", &json!({"name":"Live Cache Timing","create_board":true})).unwrap();
        seed.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":seed.revision()})).unwrap();
        let (board, layer) = {
            let project = seed.project().unwrap();
            let view = project.board_view(project.board_target().unwrap()).unwrap();
            let layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
            (view.target.board, layer)
        };
        let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":1_000_000,"y_nm":0}]);
        let added = json!({"board":board,"layer":layer,"width_nm":250_000,"points":points,"expected_revision":seed.revision()});
        seed.apply(pcbcraft_engine::ADD_TRACKS, &added).unwrap();
        let track = seed.project().unwrap().boards().next().unwrap().tracks()[0].id;
        let project = seed.snapshot().unwrap();
        let mut opened = pcbcraft_engine::Session::default();
        opened.open_snapshot(Arc::clone(&project));
        let revision = opened.revision();
        let catalog_revision = live_catalog_revision();

        let call = |id: u64, name: &str, arguments: Value| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}});
        let width = |width_nm: u64, expected_revision: u64, inspect: bool| {
            json!({"command":pcbcraft_engine::SET_TRACK_WIDTH,"inspect":inspect,
                "params":{"board":board,"tracks":[track],"width_nm":width_nm,"expected_revision":expected_revision}})
        };
        let transcript = vec![
            call(1, "list_commands", json!({"filter":pcbcraft_engine::SET_TRACK_WIDTH})),
            call(2, "list_commands", json!({"detail":false,"filter":pcbcraft_engine::SET_TRACK_WIDTH})),
            call(3, "describe_command", json!({"command":pcbcraft_engine::SET_TRACK_WIDTH})),
            call(4, "list_commands", json!({"if_none_match":catalog_revision})),
            call(5, "execute", width(300_000, revision, false)),
            call(6, "execute", width(350_000, revision + 1, true)),
            call(7, "describe_commands", json!({"commands":[pcbcraft_engine::SET_TRACK_WIDTH]})),
        ];

        let untimed_output = run_live_mcp(Arc::clone(&project), &transcript, None, None);
        let (mcp_sink, mcp_captured) = TimingSink::memory();
        let timed_output = run_live_mcp(project, &transcript, Some(mcp_sink), None);
        assert_eq!(timed_output, untimed_output, "cached catalog requests and deferred edits must answer byte-identically");

        let replies: Vec<Value> = std::str::from_utf8(&untimed_output).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(replies.len(), transcript.len());
        for reply in &replies {
            assert_ne!(reply["result"]["isError"], true, "{reply}");
        }
        assert_eq!(replies[0]["result"]["structuredContent"]["catalog_revision"], catalog_revision);
        assert_eq!(replies[3]["result"]["structuredContent"]["unchanged"], true, "{}", replies[3]);
        let executed = |reply: &Value| serde_json::from_str::<Value>(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        let compact = executed(&replies[4]);
        assert_eq!(compact["revision"], json!(revision + 1), "{compact}");
        assert!(compact.get("project").is_none(), "inspect: false answers without the inspection: {compact}");
        let inspected = executed(&replies[5]);
        assert!(inspected["project"].is_object(), "{inspected}");

        let records = mcp_captured.lock().unwrap().clone();
        assert_eq!(records.len(), transcript.len());
        for record in &records {
            assert_eq!(record.session, SessionKind::Live);
            assert!(record.ok, "{record:?}");
            assert!(record.phases.sum() <= record.total_ns, "{record:?}");
            assert_eq!(record.clamped_ns, 0, "{record:?}");
        }
        assert!(records[0].details.catalog_hash_ns > 0, "the first discovery hashes the catalog: {:?}", records[0]);
        for cached in [&records[1], &records[2], &records[3], &records[6]] {
            assert_eq!(cached.details.catalog_hash_ns, 0, "a revalidated cached catalog is reused, not hashed again: {cached:?}");
        }
        for edit in [&records[4], &records[5]] {
            assert_eq!(edit.command.as_deref(), Some(pcbcraft_engine::SET_TRACK_WIDTH));
            assert!(edit.details.deferred_run_ns > 0, "a deferred edit records its run time: {edit:?}");
        }
        assert_record_identity(&records);
    }

    /// A live editor's `inspect_project` reads `board_view` the same way with timing on and off,
    /// on the bridge and on the editor: each projection answers byte-identically, and an unknown
    /// view is refused as invalid parameters in every mode.
    #[test]
    fn live_mcp_inspect_project_board_view_answers_the_same_timed_and_untimed() {
        use pcbcraft_engine::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR};
        let mut seed = pcbcraft_engine::Session::default();
        seed.apply("project.new", &json!({"name":"Live Board View Timing","create_board":true})).unwrap();
        seed.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":seed.revision()})).unwrap();
        let component = seed.inspect()["project"]["components"][0]["id"].clone();
        let definition = seed.project().unwrap().footprint_catalog().into_iter().find(|definition| definition.id == "resistor-0402").unwrap();
        seed.apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":seed.revision()}),
        )
        .unwrap();
        seed.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":seed.revision()})).unwrap();
        let project = seed.snapshot().unwrap();

        let call = |id: u64, arguments: Value| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"inspect_project","arguments":arguments}});
        let transcript = vec![
            call(1, json!({})),
            call(2, json!({"board_view":"compatibility"})),
            call(3, json!({"board_view":"boards"})),
            call(4, json!({"board_view":"both"})),
            call(5, json!({"board_view":"board"})),
        ];

        let untimed_output = run_live_mcp(Arc::clone(&project), &transcript, None, None);
        let (mcp_sink, mcp_captured) = TimingSink::memory();
        let timed_output = run_live_mcp(Arc::clone(&project), &transcript, Some(mcp_sink), None);
        assert_eq!(timed_output, untimed_output, "inspect_project must answer byte-identically for every board_view");
        let (editor_sink, editor_captured) = TimingSink::memory();
        let editor_timed_output = run_live_mcp(project, &transcript, None, Some(editor_sink));
        assert_eq!(editor_timed_output, untimed_output, "editor timing must not change inspect_project's replies");

        let replies: Vec<Value> = std::str::from_utf8(&untimed_output).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(replies.len(), transcript.len());
        let content = |index: usize| serde_json::from_str::<Value>(replies[index]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        let footprints = content(0)["project"]["board"]["footprints"].clone();
        assert_eq!(footprints.as_array().unwrap().len(), 1, "{}", replies[0]);
        assert!(content(0)["project"]["boards"][0].get("footprints").is_none(), "{}", replies[0]);
        assert!(content(2)["project"]["board"].get("footprints").is_none(), "{}", replies[2]);
        assert_eq!(content(2)["project"]["boards"][0]["footprints"], footprints);
        assert_eq!(content(3)["project"]["board"]["footprints"], footprints);
        assert_eq!(content(3)["project"]["boards"][0]["footprints"], footprints);
        assert_eq!(replies[4]["result"]["isError"], true, "{}", replies[4]);
        assert_eq!(replies[4]["result"]["structuredContent"]["error"]["code"], "invalid_params");

        let records = mcp_captured.lock().unwrap().clone();
        assert_eq!(records.len(), transcript.len());
        for (index, record) in records.iter().enumerate() {
            assert_eq!(record.session, SessionKind::Live);
            assert_eq!(record.ok, index != 4, "{record:?}");
            assert!(record.phases.sum() <= record.total_ns, "{record:?}");
        }
        for record in editor_captured.lock().unwrap().iter() {
            assert!(record.phases.sum() <= record.total_ns, "{record:?}");
        }
    }

    /// Direct loopback requests to `LiveControl` (without `_timing: true`) write one
    /// `SessionKind::LiveEditor` record when editor timing is enabled, and write nothing / omit
    /// `_timing` when timing is off.
    #[test]
    fn direct_live_editor_requests_record_only_when_editor_timing_is_enabled() {
        let request = json!({"method":"project.inspect","params":{}});

        // Off by default: no `_timing` key in loopback reply.
        {
            let ctx = egui::Context::default();
            let mut app = PcbApp::default();
            let live = LiveControl::start(&ctx).unwrap();
            let port = live.port();
            let token = Token::parse(live.token.secret()).unwrap();
            app.live_control = Some(live);
            let done = Arc::new(AtomicBool::new(false));
            let done_worker = Arc::clone(&done);
            let req = request.clone();
            let client = thread::spawn(move || {
                let mut conn = Connection::connect(port, &token, req, Duration::from_secs(5)).unwrap();
                let reply = conn.receive(1 << 20).unwrap().unwrap();
                done_worker.store(true, Ordering::Release);
                reply
            });
            pump_live(&mut app, &ctx, &done);
            let reply = client.join().unwrap();
            assert!(reply.get("result").is_some(), "{reply}");
            assert!(reply.get(WIRE_TIMING_KEY).is_none(), "untimed live reply must not carry {WIRE_TIMING_KEY}");
        }

        // Enabled on editor: records one `LiveEditor` call and still omits `_timing` on the wire.
        {
            let ctx = egui::Context::default();
            let mut app = PcbApp::default();
            let (sink, captured) = TimingSink::memory();
            let live = LiveControl::start_with_timing(&ctx, Some(sink)).unwrap();
            let port = live.port();
            let token = Token::parse(live.token.secret()).unwrap();
            app.live_control = Some(live);
            let done = Arc::new(AtomicBool::new(false));
            let done_worker = Arc::clone(&done);
            let client = thread::spawn(move || {
                let mut conn = Connection::connect(port, &token, request, Duration::from_secs(5)).unwrap();
                let reply = conn.receive(1 << 20).unwrap().unwrap();
                done_worker.store(true, Ordering::Release);
                reply
            });
            pump_live(&mut app, &ctx, &done);
            let reply = client.join().unwrap();
            assert!(reply.get("result").is_some(), "{reply}");
            assert!(reply.get(WIRE_TIMING_KEY).is_none(), "direct reply must not carry {WIRE_TIMING_KEY}");

            let records = captured.lock().unwrap().clone();
            assert_eq!(records.len(), 1);
            let record = &records[0];
            assert_eq!(record.session, SessionKind::LiveEditor);
            assert_eq!(record.method, "project.inspect");
            assert!(record.ok);
            assert!(record.request_bytes > 0);
            assert!(record.reply_bytes > 0);
            assert!(record.phases.sum() <= record.total_ns);
            assert_eq!(record.clamped_ns, 0, "{record:?}");
            assert_record_identity(&records);
        }
    }

    /// Wait until `captured` holds `count` records, then return them.
    fn wait_for_records(captured: &Arc<Mutex<Vec<CallRecord>>>, count: usize) -> Vec<CallRecord> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let records = captured.lock().unwrap().clone();
            if records.len() >= count {
                return records;
            }
            assert!(Instant::now() < deadline, "expected {count} timing records, got {records:?}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// A direct request that ends without a reply still writes one failed `LiveEditor` record
    /// with no reply bytes: when it outlives its wait, and when the editor drops it unanswered.
    #[test]
    fn direct_live_editor_requests_closed_without_a_reply_are_recorded() {
        let waits = Waits { command: Duration::from_millis(200), deferred: Duration::from_secs(1) };
        let (sink, captured) = TimingSink::memory();
        let endpoint = LiveControl::start_with_waits_and_timing(&egui::Context::default(), waits, Some(sink)).unwrap();
        let inspect = json!({"method": "project.inspect", "params": {}});

        // Outlives its wait: the editor holds it, the socket closes without a reply.
        let mut client = Connection::connect(endpoint.port, &endpoint.token, inspect.clone(), Duration::from_secs(10)).unwrap();
        let held = endpoint.requests.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(client.receive(4096).map_or(true, |reply| reply.is_none()), "an expired ordinary request closes without a reply");
        let records = wait_for_records(&captured, 1);
        drop(held);

        // Dropped by the editor without an answer.
        let mut client = Connection::connect(endpoint.port, &endpoint.token, inspect, Duration::from_secs(10)).unwrap();
        drop(endpoint.requests.recv_timeout(Duration::from_secs(2)).unwrap());
        assert!(client.receive(4096).map_or(true, |reply| reply.is_none()), "a dropped request closes without a reply");
        let records = [records, wait_for_records(&captured, 2)[1..].to_vec()].concat();

        assert_eq!(records.len(), 2, "{records:?}");
        for record in &records {
            assert_eq!(record.session, SessionKind::LiveEditor);
            assert_eq!(record.method, "project.inspect");
            assert!(!record.ok, "{record:?}");
            assert!(record.request_bytes > 0, "{record:?}");
            assert_eq!(record.reply_bytes, 0, "{record:?}");
            assert!(record.phases.sum() <= record.total_ns, "{record:?}");
            assert_eq!(record.clamped_ns, 0, "{record:?}");
        }
        assert!(records[0].total_ns >= duration_ns(waits.command), "the expired request was held for its wait: {:?}", records[0]);
        assert_record_identity(&records);
    }

    /// An `engine.commands` request whose `if_none_match` the editor does not hold builds the
    /// catalog and hashes it on the UI thread; that hashing is response preparation and reaches
    /// the request's editor timing, while a plain discovery hashes nothing. The reply still
    /// carries the whole catalog, and the record's phases stay within its total.
    #[test]
    fn direct_live_editor_stale_catalog_revalidation_times_its_hashing_as_response_preparation() {
        let ctx = egui::Context::default();
        let mut app = PcbApp::default();
        let (sink, captured) = TimingSink::memory();
        let endpoint = LiveControl::start_with_timing(&ctx, Some(sink)).unwrap();
        let editor_serialize = |request: &Request| request.timing.as_ref().unwrap().lock().unwrap().snapshot().serialize_ns;

        let mut replies = Vec::new();
        for (params, hashes) in [(json!({}), false), (json!({"if_none_match": "stale-revision"}), true)] {
            let request = json!({"method": "engine.commands", "params": params});
            let mut client = Connection::connect(endpoint.port, &endpoint.token, request, Duration::from_secs(10)).unwrap();
            let held = endpoint.requests.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(editor_serialize(&held), 0);
            let result = held.dispatch(&mut app, &ctx);
            let dispatched = editor_serialize(&held);
            if hashes {
                assert!(dispatched > 0, "a stale if_none_match hashes the built catalog on the editor");
            } else {
                assert_eq!(dispatched, 0, "a plain discovery hashes nothing");
            }
            held.answer(result);
            replies.push(client.receive(1 << 24).unwrap().unwrap());
            let records = wait_for_records(&captured, replies.len());
            let record = records.last().unwrap();
            assert_eq!(record.session, SessionKind::LiveEditor);
            assert_eq!(record.method, "engine.commands");
            assert!(record.ok, "{record:?}");
            assert!(record.details.serialize_ns >= dispatched, "the editor's hashing reaches its record: {record:?}");
            assert!(record.phases.sum() <= record.total_ns, "{record:?}");
            assert_eq!(record.clamped_ns, 0, "{record:?}");
        }
        assert!(replies[1]["result"].is_array(), "a stale revision answers the whole catalog: {}", replies[1]);
        assert_eq!(replies[0]["result"], replies[1]["result"]);
        assert_record_identity(&wait_for_records(&captured, 2));
    }
}
