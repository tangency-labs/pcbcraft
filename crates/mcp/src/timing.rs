//! Lightweight opt-in per-phase call timing across the MCP server and live editor path.
//!
//! Timing is off by default and enabled only when [`TIMING_ENV`] names an output JSONL file
//! (or when a caller explicitly installs a [`TimingSink`]). When off, callers check a single
//! `Option` and write nothing.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    io::BufRead,
    sync::{Arc, Mutex},
};

#[cfg(not(target_arch = "wasm32"))]
use std::{
    fs::{File, OpenOptions},
    io::{self, Write as _},
    path::Path,
    sync::OnceLock,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

/// Environment variable that enables per-phase timing and selects the JSONL output file path.
/// Unset or empty keeps timing disabled.
pub const TIMING_ENV: &str = "PCBCRAFT_MCP_TIMING";

/// Wire key used on loopback requests and replies when a live MCP client requests inline editor
/// phase timing. Stripped by both ends so ordinary tool results and error shapes never see it.
pub const WIRE_TIMING_KEY: &str = "_timing";

/// Extra loopback reply bytes allowed only while inline timing is active, so a reply at
/// `MAX_REPLY_BYTES` still fits its stripped `_timing` object without relaxing reply-size checks.
pub const TIMING_ENVELOPE_OVERHEAD: usize = 4096;

/// Version of the JSON Lines [`CallRecord`] format, written into every record as
/// `record_version`. Raised when a field changes meaning or is removed, so a future exporter can
/// tell record layouts apart; adding a field keeps the version.
pub const RECORD_VERSION: u32 = 1;

/// Which execution path recorded a [`CallRecord`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// Headless MCP server (`pcbcraft-cli mcp` without `--connect` / `--connection-file`).
    Headless,
    /// Live MCP bridge (`pcbcraft-cli mcp --connect` / `--connection-file`) talking to an open editor.
    Live,
    /// Direct live-editor loopback request recorded by the desktop editor itself.
    LiveEditor,
}

/// Top-level per-phase durations in nanoseconds.
///
/// The four phases are disjoint and always satisfy [`Self::sum`] `<= total_ns`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhaseTotals {
    /// Stdio framing (read after first byte + write/flush) and live loopback connect,
    /// authenticate, send and receive.
    pub transport_ns: u64,
    /// Request parsing, argument checks, raw duplicate checks, live normalization/refusal/version
    /// checks, and editor socket-to-UI queue wait.
    pub dispatch_ns: u64,
    /// Engine or window command execution, including deferred background job queue wait and run time.
    pub command_execution_ns: u64,
    /// Post-edit inspection, reply-size checks, catalog revision hashing and response serialization.
    pub response_preparation_ns: u64,
}

impl PhaseTotals {
    /// Sum of the four top-level phases in nanoseconds.
    pub fn sum(self) -> u64 {
        self.transport_ns.saturating_add(self.dispatch_ns).saturating_add(self.command_execution_ns).saturating_add(self.response_preparation_ns)
    }

    /// Accumulate another [`PhaseTotals`] into `self`.
    pub fn add_assign(&mut self, other: Self) {
        self.transport_ns = self.transport_ns.saturating_add(other.transport_ns);
        self.dispatch_ns = self.dispatch_ns.saturating_add(other.dispatch_ns);
        self.command_execution_ns = self.command_execution_ns.saturating_add(other.command_execution_ns);
        self.response_preparation_ns = self.response_preparation_ns.saturating_add(other.response_preparation_ns);
    }
}

/// Granular per-step durations in nanoseconds that sum into [`PhaseTotals`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhaseDetails {
    /// Stdio frame read time after the first byte arrived.
    pub stdio_read_ns: u64,
    /// Headless stdio reader-to-dispatch queue wait in cancellable transport.
    #[serde(default)]
    pub stdio_queue_wait_ns: u64,
    /// Stdio frame write and flush time.
    pub stdio_write_ns: u64,
    /// Live loopback TCP connect and socket setup time.
    pub connect_ns: u64,
    /// Live loopback authentication (and expanded setup upload transfer, if any).
    pub authenticate_ns: u64,
    /// Live loopback request encoding and socket write time.
    pub send_ns: u64,
    /// Live loopback reply network/read overhead (excluding editor work) and JSON decode time.
    pub receive_ns: u64,
    /// JSON-RPC request parsing and raw duplicate-key validation.
    pub parse_ns: u64,
    /// MCP tool argument validation and headless dispatch checks.
    pub check_args_ns: u64,
    /// Live editor wait from socket thread enqueue until the UI thread takes the request.
    pub ui_wait_ns: u64,
    /// Live editor request normalization, refusal and version checks.
    pub editor_dispatch_ns: u64,
    /// Synchronous engine or window command execution (excluding post-edit inspection).
    pub execute_ns: u64,
    /// Ordered-batch transaction capture duration.
    #[serde(default)]
    pub batch_begin_ns: u64,
    /// Sum of ordered-batch step execution durations.
    #[serde(default)]
    pub batch_steps_ns: u64,
    /// Ordered-batch transaction adoption duration.
    #[serde(default)]
    pub batch_commit_ns: u64,
    /// Deferred background job wait between submission and worker start.
    pub deferred_queue_wait_ns: u64,
    /// Deferred background job worker execution time.
    pub deferred_run_ns: u64,
    /// Post-edit project or editor inspection (`session.inspect()` / `editor.inspect()`).
    pub post_edit_inspect_ns: u64,
    /// Live reply-size budget checks before publication or sending.
    pub reply_size_check_ns: u64,
    /// Command catalog revision hashing (`catalog_revision`).
    pub catalog_hash_ns: u64,
    /// Tool result formatting and JSON-RPC / loopback reply serialization.
    pub serialize_ns: u64,
}

impl PhaseDetails {
    /// Roll granular sub-phases up into the four top-level [`PhaseTotals`].
    pub fn totals(self) -> PhaseTotals {
        PhaseTotals {
            transport_ns: self
                .stdio_read_ns
                .saturating_add(self.stdio_write_ns)
                .saturating_add(self.connect_ns)
                .saturating_add(self.authenticate_ns)
                .saturating_add(self.send_ns)
                .saturating_add(self.receive_ns),
            dispatch_ns: self
                .stdio_queue_wait_ns
                .saturating_add(self.parse_ns)
                .saturating_add(self.check_args_ns)
                .saturating_add(self.ui_wait_ns)
                .saturating_add(self.editor_dispatch_ns),
            command_execution_ns: self
                .execute_ns
                .saturating_add(self.batch_begin_ns)
                .saturating_add(self.batch_steps_ns)
                .saturating_add(self.batch_commit_ns)
                .saturating_add(self.deferred_queue_wait_ns)
                .saturating_add(self.deferred_run_ns),
            response_preparation_ns: self
                .post_edit_inspect_ns
                .saturating_add(self.reply_size_check_ns)
                .saturating_add(self.catalog_hash_ns)
                .saturating_add(self.serialize_ns),
        }
    }

    /// Accumulate another [`PhaseDetails`] into `self`.
    pub fn add_assign(&mut self, other: Self) {
        self.stdio_read_ns = self.stdio_read_ns.saturating_add(other.stdio_read_ns);
        self.stdio_queue_wait_ns = self.stdio_queue_wait_ns.saturating_add(other.stdio_queue_wait_ns);
        self.stdio_write_ns = self.stdio_write_ns.saturating_add(other.stdio_write_ns);
        self.connect_ns = self.connect_ns.saturating_add(other.connect_ns);
        self.authenticate_ns = self.authenticate_ns.saturating_add(other.authenticate_ns);
        self.send_ns = self.send_ns.saturating_add(other.send_ns);
        self.receive_ns = self.receive_ns.saturating_add(other.receive_ns);
        self.parse_ns = self.parse_ns.saturating_add(other.parse_ns);
        self.check_args_ns = self.check_args_ns.saturating_add(other.check_args_ns);
        self.ui_wait_ns = self.ui_wait_ns.saturating_add(other.ui_wait_ns);
        self.editor_dispatch_ns = self.editor_dispatch_ns.saturating_add(other.editor_dispatch_ns);
        self.execute_ns = self.execute_ns.saturating_add(other.execute_ns);
        self.batch_begin_ns = self.batch_begin_ns.saturating_add(other.batch_begin_ns);
        self.batch_steps_ns = self.batch_steps_ns.saturating_add(other.batch_steps_ns);
        self.batch_commit_ns = self.batch_commit_ns.saturating_add(other.batch_commit_ns);
        self.deferred_queue_wait_ns = self.deferred_queue_wait_ns.saturating_add(other.deferred_queue_wait_ns);
        self.deferred_run_ns = self.deferred_run_ns.saturating_add(other.deferred_run_ns);
        self.post_edit_inspect_ns = self.post_edit_inspect_ns.saturating_add(other.post_edit_inspect_ns);
        self.reply_size_check_ns = self.reply_size_check_ns.saturating_add(other.reply_size_check_ns);
        self.catalog_hash_ns = self.catalog_hash_ns.saturating_add(other.catalog_hash_ns);
        self.serialize_ns = self.serialize_ns.saturating_add(other.serialize_ns);
    }

    /// Scale all fields down proportionally if their sum ever exceeds `budget_ns`, and return
    /// the nanoseconds trimmed (0 when the sum already fits). Measured phases are disjoint, so a
    /// nonzero result means overlapping or double-counted phases; [`CallRecord::new`] reports it
    /// as [`CallRecord::clamped_ns`] rather than hiding it.
    pub fn clamp_to_budget(&mut self, budget_ns: u64) -> u64 {
        let sum = self.totals().sum();
        if sum <= budget_ns || sum == 0 {
            return 0;
        }
        let scale = |value: &mut u64| {
            let scaled = (u128::from(*value) * u128::from(budget_ns)) / u128::from(sum);
            *value = u64::try_from(scaled).unwrap_or(budget_ns);
        };
        scale(&mut self.stdio_read_ns);
        scale(&mut self.stdio_queue_wait_ns);
        scale(&mut self.stdio_write_ns);
        scale(&mut self.connect_ns);
        scale(&mut self.authenticate_ns);
        scale(&mut self.send_ns);
        scale(&mut self.receive_ns);
        scale(&mut self.parse_ns);
        scale(&mut self.check_args_ns);
        scale(&mut self.ui_wait_ns);
        scale(&mut self.editor_dispatch_ns);
        scale(&mut self.execute_ns);
        scale(&mut self.batch_begin_ns);
        scale(&mut self.batch_steps_ns);
        scale(&mut self.batch_commit_ns);
        scale(&mut self.deferred_queue_wait_ns);
        scale(&mut self.deferred_run_ns);
        scale(&mut self.post_edit_inspect_ns);
        scale(&mut self.reply_size_check_ns);
        scale(&mut self.catalog_hash_ns);
        scale(&mut self.serialize_ns);
        sum - budget_ns
    }
}

/// Editor-side phase breakdown carried inside the live loopback reply only when requested.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorTiming {
    /// Socket configuration, authentication and any expanded setup upload read time.
    pub authenticate_ns: u64,
    /// Normalization, refusal, version and parameter validation on the editor.
    pub editor_dispatch_ns: u64,
    /// Wait from socket thread enqueue until the UI thread takes the request.
    pub ui_wait_ns: u64,
    /// Synchronous engine or window command execution on the editor (excluding post-edit inspect).
    pub execute_ns: u64,
    /// Deferred background job wait between submission and worker start.
    pub deferred_queue_wait_ns: u64,
    /// Deferred background job worker run time.
    pub deferred_run_ns: u64,
    /// Post-edit project or editor inspection on the editor.
    pub post_edit_inspect_ns: u64,
    /// Reply-size budget checks on the editor.
    pub reply_size_check_ns: u64,
    /// Reply envelope construction and serialization on the editor.
    pub serialize_ns: u64,
}

impl EditorTiming {
    /// Sum of every editor-side sub-phase in nanoseconds.
    pub fn sum_ns(self) -> u64 {
        self.authenticate_ns
            .saturating_add(self.editor_dispatch_ns)
            .saturating_add(self.ui_wait_ns)
            .saturating_add(self.execute_ns)
            .saturating_add(self.deferred_queue_wait_ns)
            .saturating_add(self.deferred_run_ns)
            .saturating_add(self.post_edit_inspect_ns)
            .saturating_add(self.reply_size_check_ns)
            .saturating_add(self.serialize_ns)
    }

    /// Merge editor timings and client roundtrip wait into `details` without double-counting
    /// editor execution as client receive wait.
    ///
    /// The editor's authentication window starts when it accepts the connection, so it overlaps
    /// the client's own connect and send; only that known overlap is trimmed. The editor's later
    /// phases are kept as measured: should they exceed the client's wait, the excess shows up as
    /// [`CallRecord::clamped_ns`] instead of being scaled away here.
    pub fn merge_into_live(self, details: &mut PhaseDetails, wait_read_ns: u64, parse_ns: u64) {
        let mut editor = self;
        let post_auth = editor.sum_ns().saturating_sub(editor.authenticate_ns);
        let max_auth = wait_read_ns.saturating_sub(post_auth);
        if editor.authenticate_ns > max_auth {
            editor.authenticate_ns = max_auth;
        }
        let editor_sum = editor.sum_ns();
        let net_receive_ns = wait_read_ns.saturating_sub(editor_sum).saturating_add(parse_ns);
        details.authenticate_ns = details.authenticate_ns.saturating_add(editor.authenticate_ns);
        details.receive_ns = details.receive_ns.saturating_add(net_receive_ns);
        details.editor_dispatch_ns = details.editor_dispatch_ns.saturating_add(editor.editor_dispatch_ns);
        details.ui_wait_ns = details.ui_wait_ns.saturating_add(editor.ui_wait_ns);
        details.execute_ns = details.execute_ns.saturating_add(editor.execute_ns);
        details.deferred_queue_wait_ns = details.deferred_queue_wait_ns.saturating_add(editor.deferred_queue_wait_ns);
        details.deferred_run_ns = details.deferred_run_ns.saturating_add(editor.deferred_run_ns);
        details.post_edit_inspect_ns = details.post_edit_inspect_ns.saturating_add(editor.post_edit_inspect_ns);
        details.reply_size_check_ns = details.reply_size_check_ns.saturating_add(editor.reply_size_check_ns);
        details.serialize_ns = details.serialize_ns.saturating_add(editor.serialize_ns);
    }
}

/// Per-step timing recorded for one executed step of `engine.execute_batch`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepTiming {
    /// Zero-based index in the batch request.
    pub index: usize,
    /// Command ID executed at this step.
    pub command: String,
    /// Step execution duration in nanoseconds.
    pub ns: u64,
    /// Whether this step succeeded.
    pub ok: bool,
}

/// One structured timing record written per MCP call or direct live-editor request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallRecord {
    /// Record format version ([`RECORD_VERSION`]); 0 when read from a line written before the
    /// field existed.
    #[serde(default)]
    pub record_version: u32,
    /// Opaque id shared by every record one process writes (see [`run_id`]).
    #[serde(default)]
    pub run_id: String,
    /// Wall-clock time the call started, UTC RFC 3339 with microseconds
    /// (`2026-12-07T15:11:48.123456Z`), read from the system clock. It follows that clock, so a
    /// clock step can move it; `total_ns` and the phases use the monotonic clock.
    #[serde(default)]
    pub started_at: String,
    /// JSON-RPC method (`tools/call`, `initialize`, `resources/read`, ...) or live control method.
    pub method: String,
    /// MCP tool name when `method == "tools/call"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Engine/window command ID or resource URI when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Session mode that recorded this call.
    pub session: SessionKind,
    /// Whether the call completed without a protocol or tool error.
    pub ok: bool,
    /// End-to-end call duration in nanoseconds.
    pub total_ns: u64,
    /// Four top-level phase totals in nanoseconds (`phases.sum() <= total_ns`).
    pub phases: PhaseTotals,
    /// Granular sub-phase durations contributing to `phases`.
    pub details: PhaseDetails,
    /// Serialized request size in bytes (excluding framing newline).
    pub request_bytes: usize,
    /// Serialized reply size in bytes (excluding framing newline; 0 when no reply is sent).
    pub reply_bytes: usize,
    /// Nanoseconds by which the raw measured sub-phases exceeded `total_ns` and were scaled
    /// down to fit. Phases are measured as disjoint intervals, so this is 0 unless two phases
    /// overlap or one is counted twice; the tests require 0.
    #[serde(default)]
    pub clamped_ns: u64,
    /// Per-step durations for an `engine.execute_batch` call, in step order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<StepTiming>,
}

/// When a call started, on both clocks: the monotonic instant its durations are measured from,
/// and the system-clock time read at the same moment, kept until the record is written so
/// `started_at` never depends on when the record was built.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug)]
pub struct CallStart {
    /// Monotonic start, for `total_ns` and the phases.
    pub instant: Instant,
    /// System-clock start, written as `started_at`.
    pub wall: SystemTime,
}

#[cfg(not(target_arch = "wasm32"))]
impl CallStart {
    /// Sample both clocks now.
    pub fn now() -> Self {
        Self { instant: Instant::now(), wall: SystemTime::now() }
    }
}

impl CallRecord {
    /// Build a [`CallRecord`] for a call that began at `started`, ensuring `details` and
    /// `phases` never exceed `total_ns`. Stamps the record with [`RECORD_VERSION`], this
    /// process's [`run_id`] and the call's wall-clock start time sampled in `started`.
    #[cfg(not(target_arch = "wasm32"))]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        method: String,
        tool: Option<String>,
        command: Option<String>,
        session: SessionKind,
        ok: bool,
        started: CallStart,
        total_ns: u64,
        mut details: PhaseDetails,
        request_bytes: usize,
        reply_bytes: usize,
    ) -> Self {
        let started_at = format_rfc3339_utc(started.wall);
        let clamped_ns = details.clamp_to_budget(total_ns);
        let phases = details.totals();
        Self {
            record_version: RECORD_VERSION,
            run_id: run_id().to_owned(),
            started_at,
            method,
            tool,
            command,
            session,
            ok,
            total_ns,
            phases,
            details,
            request_bytes,
            reply_bytes,
            clamped_ns,
            steps: Vec::new(),
        }
    }

    /// Attach per-step timings recorded during an `engine.execute_batch` call.
    pub fn with_steps(mut self, steps: Vec<StepTiming>) -> Self {
        self.steps = steps;
        self
    }

    /// Grouping label used in per-run summaries: command ID for `execute` calls, tool name for
    /// other MCP tools, or JSON-RPC / live control method otherwise.
    pub fn summary_key(&self) -> &str {
        if let Some(command) = self.command.as_deref()
            && (self.tool.as_deref() == Some("execute") || self.method == "engine.execute")
        {
            return command;
        }
        if let Some(tool) = self.tool.as_deref() {
            return tool;
        }
        &self.method
    }
}

/// Thread-safe destination for structured timing records.
#[derive(Clone)]
pub struct TimingSink {
    target: SinkTarget,
}

#[derive(Clone)]
enum SinkTarget {
    #[cfg(not(target_arch = "wasm32"))]
    File(Arc<Mutex<File>>),
    Memory(Arc<Mutex<Vec<CallRecord>>>),
}

impl std::fmt::Debug for TimingSink {
    /// Identify the sink kind without dumping recorded call history.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.target {
            #[cfg(not(target_arch = "wasm32"))]
            SinkTarget::File(_) => f.write_str("TimingSink::File(..)"),
            SinkTarget::Memory(_) => f.write_str("TimingSink::Memory(..)"),
        }
    }
}

impl TimingSink {
    /// Open the JSONL timing file named by [`TIMING_ENV`], returning `Ok(None)` when unset or empty.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn from_env() -> Result<Option<Self>, String> {
        let Some(path) = std::env::var_os(TIMING_ENV) else {
            return Ok(None);
        };
        if path.is_empty() {
            return Ok(None);
        }
        Self::to_file(Path::new(&path)).map(Some)
    }

    /// Open or create a JSONL timing file at `path` in append mode.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn to_file(path: &Path) -> Result<Self, String> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|error| format!("could not open timing log {}: {error}", path.display()))?;
        Ok(Self { target: SinkTarget::File(Arc::new(Mutex::new(file))) })
    }

    /// Collect records in memory for tests and programmatic inspection.
    pub fn memory() -> (Self, Arc<Mutex<Vec<CallRecord>>>) {
        let records = Arc::new(Mutex::new(Vec::new()));
        (Self { target: SinkTarget::Memory(Arc::clone(&records)) }, records)
    }

    /// Write one structured JSONL record. I/O failures never alter tool results or abort a session.
    pub fn record(&self, record: &CallRecord) {
        match &self.target {
            #[cfg(not(target_arch = "wasm32"))]
            SinkTarget::File(file) => {
                if let Ok(mut line) = serde_json::to_vec(record) {
                    line.push(b'\n');
                    let mut guard = file.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    let _ = guard.write_all(&line);
                }
            }
            SinkTarget::Memory(records) => {
                let mut guard = records.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.push(record.clone());
            }
        }
    }
}

/// Convert a monotonic duration to nanoseconds, saturating at `u64::MAX`.
#[cfg(not(target_arch = "wasm32"))]
pub fn duration_ns(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

/// Return elapsed nanoseconds since `start`, saturating at `u64::MAX`.
#[cfg(not(target_arch = "wasm32"))]
pub fn elapsed_ns(start: Instant) -> u64 {
    duration_ns(start.elapsed())
}

/// Opaque id of this process's timing run, the same in every [`CallRecord`] the process writes
/// and different in another process: the system clock in nanoseconds at first use and the
/// process id, both in hex (`181e9c2b5d3a4f00-1f2a`).
#[cfg(not(target_arch = "wasm32"))]
pub fn run_id() -> &'static str {
    static RUN_ID: OnceLock<String> = OnceLock::new();
    RUN_ID.get_or_init(|| {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_nanos());
        format!("{nanos:x}-{:x}", std::process::id())
    })
}

/// Format `time` as UTC RFC 3339 with microseconds, e.g. `2000-02-29T00:00:00.000000Z`.
/// Times before the Unix epoch are written as the epoch.
#[cfg(not(target_arch = "wasm32"))]
pub fn format_rfc3339_utc(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = since.as_secs();
    let (year, month, day) = civil_from_days(secs / 86_400);
    let of_day = secs % 86_400;
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:06}Z", of_day / 3600, of_day % 3600 / 60, of_day % 60, since.subsec_micros())
}

/// Proleptic Gregorian (year, month, day) of `days` days after 1970-01-01 (Howard Hinnant's
/// `civil_from_days`, for non-negative day counts).
#[cfg(not(target_arch = "wasm32"))]
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    (year_of_era + era * 400 + u64::from(month <= 2), month, day)
}

/// Aggregated statistics for one method or command bucket.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BucketSummary {
    /// Number of calls recorded in this bucket.
    pub calls: u64,
    /// Number of calls that returned a protocol or tool error.
    pub errors: u64,
    /// Total end-to-end wall time across calls in this bucket, in nanoseconds.
    pub total_ns: u64,
    /// Aggregated top-level phase totals in nanoseconds.
    pub phases: PhaseTotals,
    /// Aggregated granular sub-phase totals in nanoseconds.
    pub details: PhaseDetails,
    /// Total request wire bytes across calls in this bucket.
    pub request_bytes: u64,
    /// Total reply wire bytes across calls in this bucket.
    pub reply_bytes: u64,
}

impl BucketSummary {
    /// Fold one [`CallRecord`] into this bucket.
    fn add(&mut self, record: &CallRecord) {
        self.calls = self.calls.saturating_add(1);
        if !record.ok {
            self.errors = self.errors.saturating_add(1);
        }
        self.total_ns = self.total_ns.saturating_add(record.total_ns);
        self.phases.add_assign(record.phases);
        self.details.add_assign(record.details);
        self.request_bytes = self.request_bytes.saturating_add(record.request_bytes as u64);
        self.reply_bytes = self.reply_bytes.saturating_add(record.reply_bytes as u64);
    }
}

/// Per-run timing summary aggregated from a JSONL timing file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    /// Total calls across all methods and commands.
    pub total_calls: u64,
    /// Total calls that returned a protocol or tool error.
    pub error_calls: u64,
    /// Sum of end-to-end call durations in nanoseconds.
    pub total_ns: u64,
    /// Total duration per top-level phase in nanoseconds.
    pub phases: PhaseTotals,
    /// Total duration per granular sub-phase in nanoseconds.
    pub details: PhaseDetails,
    /// Total wire request bytes across all calls.
    pub request_bytes: u64,
    /// Total wire reply bytes across all calls.
    pub reply_bytes: u64,
    /// Calls whose measured sub-phases exceeded their total and were scaled down (see
    /// [`CallRecord::clamped_ns`]).
    #[serde(default)]
    pub clamped_calls: u64,
    /// Nanoseconds trimmed from those calls.
    #[serde(default)]
    pub clamped_ns: u64,
    /// Totals grouped by method or command label.
    pub by_method: BTreeMap<String, BucketSummary>,
}

impl Summary {
    /// Fold one [`CallRecord`] into the run summary.
    pub fn add(&mut self, record: &CallRecord) {
        self.total_calls = self.total_calls.saturating_add(1);
        if !record.ok {
            self.error_calls = self.error_calls.saturating_add(1);
        }
        self.total_ns = self.total_ns.saturating_add(record.total_ns);
        self.phases.add_assign(record.phases);
        self.details.add_assign(record.details);
        self.request_bytes = self.request_bytes.saturating_add(record.request_bytes as u64);
        self.reply_bytes = self.reply_bytes.saturating_add(record.reply_bytes as u64);
        if record.clamped_ns > 0 {
            self.clamped_calls = self.clamped_calls.saturating_add(1);
            self.clamped_ns = self.clamped_ns.saturating_add(record.clamped_ns);
        }
        self.by_method.entry(record.summary_key().to_owned()).or_default().add(record);
    }
}

/// Parse newline-delimited [`CallRecord`] JSON lines from `reader` into a [`Summary`].
/// Blank lines are ignored; malformed JSON lines return an error naming the 1-based line number.
pub fn summarize_jsonl(reader: impl BufRead) -> Result<Summary, String> {
    let mut summary = Summary::default();
    for (index, line) in reader.lines().enumerate() {
        let line_no = index + 1;
        let line = line.map_err(|error| format!("line {line_no}: {error}"))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let record: CallRecord = serde_json::from_str(trimmed).map_err(|error| format!("line {line_no}: invalid timing record: {error}"))?;
        summary.add(&record);
    }
    Ok(summary)
}

/// Read and summarize a JSONL timing file from disk.
#[cfg(not(target_arch = "wasm32"))]
pub fn summarize_file(path: &Path) -> Result<Summary, String> {
    let file = File::open(path).map_err(|error| format!("could not open timing log {}: {error}", path.display()))?;
    summarize_jsonl(io::BufReader::new(file))
}

/// Format nanoseconds as milliseconds with three decimal places.
fn format_ms(ns: u64) -> String {
    let whole = ns / 1_000_000;
    let frac = (ns % 1_000_000) / 1_000;
    format!("{whole}.{frac:03}")
}

/// Format a percentage share of `total_ns` with one decimal place.
fn format_pct(part_ns: u64, total_ns: u64) -> String {
    if total_ns == 0 {
        return "0.0%".to_owned();
    }
    let tenths = (u128::from(part_ns) * 1000) / u128::from(total_ns);
    format!("{}.{}%", tenths / 10, tenths % 10)
}

/// Format a [`Summary`] as Markdown tables suitable for posting on issue #1083.
pub fn format_summary(summary: &Summary) -> String {
    let mut out = String::new();
    let _ = writeln!(
        &mut out,
        "Calls: {} (errors: {}) | Total: {} ms | Request: {} B | Reply: {} B",
        summary.total_calls,
        summary.error_calls,
        format_ms(summary.total_ns),
        summary.request_bytes,
        summary.reply_bytes,
    );
    if summary.clamped_calls > 0 {
        let _ =
            writeln!(&mut out, "Clamped: {} calls whose phases overlapped; {} ms scaled away", summary.clamped_calls, format_ms(summary.clamped_ns),);
    }
    let _ = writeln!(&mut out);
    let _ = writeln!(&mut out, "### By phase");
    let _ = writeln!(&mut out);
    let _ = writeln!(&mut out, "| Phase | Total (ms) | Share |");
    let _ = writeln!(&mut out, "| --- | ---: | ---: |");
    let unattributed = summary.total_ns.saturating_sub(summary.phases.sum());
    for (name, ns) in [
        ("transport", summary.phases.transport_ns),
        ("dispatch", summary.phases.dispatch_ns),
        ("command_execution", summary.phases.command_execution_ns),
        ("response_preparation", summary.phases.response_preparation_ns),
        ("unattributed", unattributed),
    ] {
        let _ = writeln!(&mut out, "| `{name}` | {} | {} |", format_ms(ns), format_pct(ns, summary.total_ns));
    }

    let detail_rows: [(&str, u64); 21] = [
        ("transport.stdio_read", summary.details.stdio_read_ns),
        ("transport.stdio_write", summary.details.stdio_write_ns),
        ("transport.connect", summary.details.connect_ns),
        ("transport.authenticate", summary.details.authenticate_ns),
        ("transport.send", summary.details.send_ns),
        ("transport.receive", summary.details.receive_ns),
        ("dispatch.stdio_queue_wait", summary.details.stdio_queue_wait_ns),
        ("dispatch.parse", summary.details.parse_ns),
        ("dispatch.check_args", summary.details.check_args_ns),
        ("dispatch.ui_wait", summary.details.ui_wait_ns),
        ("dispatch.editor_dispatch", summary.details.editor_dispatch_ns),
        ("command_execution.execute", summary.details.execute_ns),
        ("command_execution.batch_begin", summary.details.batch_begin_ns),
        ("command_execution.batch_steps", summary.details.batch_steps_ns),
        ("command_execution.batch_commit", summary.details.batch_commit_ns),
        ("command_execution.deferred_queue_wait", summary.details.deferred_queue_wait_ns),
        ("command_execution.deferred_run", summary.details.deferred_run_ns),
        ("response_preparation.post_edit_inspect", summary.details.post_edit_inspect_ns),
        ("response_preparation.reply_size_check", summary.details.reply_size_check_ns),
        ("response_preparation.catalog_hash", summary.details.catalog_hash_ns),
        ("response_preparation.serialize", summary.details.serialize_ns),
    ];
    if detail_rows.iter().any(|(_, ns)| *ns > 0) {
        let _ = writeln!(&mut out);
        let _ = writeln!(&mut out, "### Sub-phases");
        let _ = writeln!(&mut out);
        let _ = writeln!(&mut out, "| Sub-phase | Total (ms) | Share |");
        let _ = writeln!(&mut out, "| --- | ---: | ---: |");
        for (name, ns) in detail_rows {
            if ns > 0 {
                let _ = writeln!(&mut out, "| `{name}` | {} | {} |", format_ms(ns), format_pct(ns, summary.total_ns));
            }
        }
    }

    let _ = writeln!(&mut out);
    let _ = writeln!(&mut out, "### By method / command");
    let _ = writeln!(&mut out);
    let _ = writeln!(
        &mut out,
        "| Method / Command | Calls | Total (ms) | Transport (ms) | Dispatch (ms) | Exec (ms) | Resp Prep (ms) | Req (B) | Reply (B) |"
    );
    let _ = writeln!(&mut out, "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
    let mut rows: Vec<(&String, &BucketSummary)> = summary.by_method.iter().collect();
    rows.sort_by(|(a_key, a), (b_key, b)| b.total_ns.cmp(&a.total_ns).then_with(|| a_key.cmp(b_key)));
    for (key, bucket) in rows {
        let _ = writeln!(
            &mut out,
            "| `{key}` | {} | {} | {} | {} | {} | {} | {} | {} |",
            bucket.calls,
            format_ms(bucket.total_ns),
            format_ms(bucket.phases.transport_ns),
            format_ms(bucket.phases.dispatch_ns),
            format_ms(bucket.phases.command_execution_ns),
            format_ms(bucket.phases.response_preparation_ns),
            bucket.request_bytes,
            bucket.reply_bytes,
        );
    }
    out
}
