//! Ordered command batch (`engine.execute_batch`) running through [`SessionHost`].
//!
//! No second editing path exists here: every batch opens a [`SessionHost`] transaction, runs
//! each step in order through [`PluginHost::run_command`] (so the same allowlist, poison latch
//! and scratch session apply), and adopts once via [`PluginHost::commit_transaction`].

use std::{
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::Duration,
};

use craft_plugin::{HostError, PluginHost};
use serde_json::{Map, Value, json};
use web_time::Instant;

use super::{RunReport, SessionHost};
use crate::{
    CommandError, EXPECTED_REVISION, PLACE_SYMBOL, SET_PROPERTY, Session, annotation, command, error_codes::ErrorCode,
    schematic::sheet_inspect::INSPECT_SHEET,
};

/// Strict subset of [`super::COMMANDS`] allowed in `engine.execute_batch`.
///
/// `annotate.apply` is excluded because JSON batch steps have fixed arguments (no intra-batch
/// token forwarding) and review tokens remain isolated to the disposable scratch session.
pub const BATCH_COMMANDS: &[&str] = &[INSPECT_SHEET, "project.rename", PLACE_SYMBOL, annotation::PREVIEW, SET_PROPERTY];

/// Tool and journal command name (RFC `docs/RFC/plugin-host.md` §11 question 8).
pub const EXECUTE_BATCH: &str = "engine.execute_batch";
/// Maximum number of steps accepted in a single batch call.
pub const MAX_BATCH_STEPS: usize = 256;
/// Maximum JSON-encoded byte size of one step's `command` string.
pub const MAX_COMMAND_NAME_BYTES: usize = 128;
/// Maximum JSON-encoded byte size of one step's `result` (or `error`) payload.
pub const MAX_STEP_RESULT_BYTES: usize = 4096;
/// Maximum JSON-encoded byte size of the entire batch reply payload.
pub const MAX_BATCH_REPLY_BYTES: usize = 262_144;

/// Outer envelope reserve (revision/committed/error wrapper) charged against [`MAX_BATCH_REPLY_BYTES`].
const OUTER_OVERHEAD: usize = 2048;
/// Per-step fixed JSON envelope reserve for a truncated, not-run, or minimal error step entry
/// (excluding the JSON-encoded command string): `<= 45` B step wrapper + `<= 100` B minimal error + margin.
const MIN_STEP_OVERHEAD: usize = 176;
/// Leave room for four five-digit property counts, or a cap error with the limit and counts,
/// even if earlier steps consume the rest of the reply budget.
const PROPERTY_STEP_OVERHEAD: usize = 256;
/// Maximum JSON-encoded byte length (including quotes and escapes) kept for bounded error messages.
const MAX_ERROR_MESSAGE_BYTES: usize = 512;

/// Timing for one executed step of an ordered batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchStepTiming {
    pub index: usize,
    pub command: String,
    pub duration: Duration,
    pub ok: bool,
}

/// Disjoint phase timings and per-step durations captured during one batch run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchTimings {
    pub begin: Duration,
    pub steps_total: Duration,
    pub commit: Duration,
    pub steps: Vec<BatchStepTiming>,
}

/// Successful batch execution outcome.
#[derive(Clone, Debug, PartialEq)]
pub struct BatchOutcome {
    /// Live session revision after the batch (unchanged for a reads-only batch).
    pub revision: u64,
    /// Whether edits were adopted into the live session (`false` for a reads-only batch).
    pub committed: bool,
    /// Bounded per-step entries in request order.
    pub steps: Vec<Value>,
    /// Net object counts, present only for previews.
    pub changes: Option<Value>,
    /// Publication warnings (such as `model_not_embedded` notices) for newly pinned models.
    pub warnings: Vec<Value>,
}

impl BatchOutcome {
    /// Serialize the outcome into the MCP reply shape.
    pub fn to_json(&self) -> Value {
        let mut reply = json!({"revision": self.revision, "committed": self.committed, "steps": self.steps});
        if let Some(changes) = &self.changes {
            reply["dry_run"] = json!(true);
            reply["changes"] = changes.clone();
        }
        reply
    }
}

/// Coded refusal from parsing, starting, executing or adopting a batch.
#[derive(Clone, Debug, PartialEq)]
pub struct BatchFailure {
    pub code: ErrorCode,
    pub message: String,
    pub details: Map<String, Value>,
}

impl BatchFailure {
    /// Serialize the failure into the MCP error payload shape (`{code, message, details}`).
    pub fn to_json(&self) -> Value {
        json!({
            "code": self.code.as_str(),
            "message": self.message,
            "details": self.details,
        })
    }
}

struct BatchStep {
    command: String,
    args: Value,
    encoded_command_bytes: usize,
}

struct BatchRequest {
    dry_run: bool,
    expected_revision: Option<u64>,
    steps: Vec<BatchStep>,
}

/// Restores a temporarily moved-out [`Session`] on drop, even if a step panics.
struct RestoreGuard<'a> {
    target: &'a mut Session,
    live: Arc<Mutex<Session>>,
}

impl Drop for RestoreGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self.live.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::swap(&mut *guard, self.target);
    }
}

/// Run an ordered batch against `session` without collecting timing records.
pub fn execute_batch(session: &mut Session, params: &Value) -> Result<BatchOutcome, BatchFailure> {
    execute_batch_cancellable(session, params, None, Arc::default())
}

/// Run an ordered batch against `session`, recording begin, per-step and adoption durations.
pub fn execute_batch_timed(session: &mut Session, params: &Value, timings: &mut BatchTimings) -> Result<BatchOutcome, BatchFailure> {
    execute_batch_cancellable(session, params, Some(timings), Arc::default())
}

/// Run with a request-scoped cancellation flag shared with the transport reader.
///
/// Resets `timings` (when provided) before parsing so preflight rejections report zeroed phases.
pub fn execute_batch_cancellable(
    session: &mut Session,
    params: &Value,
    mut timings: Option<&mut BatchTimings>,
    cancelled: Arc<AtomicBool>,
) -> Result<BatchOutcome, BatchFailure> {
    if let Some(t) = timings.as_mut() {
        **t = BatchTimings::default();
    }
    // Parse before touching or swapping the live session so malformed/over-cap inputs do no work.
    let request = parse(params)?;
    let placeholder = Session::empty_with_libraries(session.libraries.clone());
    let moved = std::mem::replace(session, placeholder);
    let live = Arc::new(Mutex::new(moved));
    let guard = RestoreGuard { target: session, live: Arc::clone(&live) };
    let outcome = run_parsed(live, &request, timings, cancelled, |_| {});
    drop(guard);
    outcome
}

#[cfg(test)]
fn execute_batch_inner(
    live: Arc<Mutex<Session>>,
    params: &Value,
    mut timings: Option<&mut BatchTimings>,
    after_step: impl FnMut(usize),
) -> Result<BatchOutcome, BatchFailure> {
    if let Some(t) = timings.as_mut() {
        **t = BatchTimings::default();
    }
    let request = parse(params)?;
    run_parsed(live, &request, timings, Arc::default(), after_step)
}

/// Execute a validated [`BatchRequest`] inside one [`SessionHost`] transaction.
///
/// Checks `expected_revision` at begin, tests cancellation before each step and before commit,
/// enforces [`BATCH_COMMANDS`] (a strict subset of [`super::COMMANDS`]), sanitizes display-only
/// `annotate.preview` results by dropping scratch-local tokens, rolls back on the first refused
/// step or cancellation, and discards edits and review tokens when `dry_run` is true.
fn run_parsed(
    live: Arc<Mutex<Session>>,
    request: &BatchRequest,
    mut timings: Option<&mut BatchTimings>,
    cancelled: Arc<AtomicBool>,
    mut after_step: impl FnMut(usize),
) -> Result<BatchOutcome, BatchFailure> {
    let mut host =
        SessionHost::new(live, "", cancelled, |_| {}).without_step_inspection().with_origin(EXECUTE_BATCH, json!({"steps": request.steps.len()}));

    host.dry_run = request.dry_run;
    if let Err(error) = host.begin_transaction() {
        record_report(timings, host.report());
        return Err(from_begin_error(error));
    }

    let base_revision = host.base_revision().unwrap_or(0);
    if let Some(expected) = request.expected_revision
        && expected != base_revision
    {
        let _ = host.rollback_transaction();
        record_report(timings, host.report());
        let steps = request.steps.iter().enumerate().map(|(index, step)| not_run_entry(index, &step.command)).collect();
        return Err(stale_failure(base_revision, steps));
    }

    let min_step_bytes: Vec<usize> = request
        .steps
        .iter()
        .map(|step| {
            let overhead = if step.command == SET_PROPERTY { PROPERTY_STEP_OVERHEAD } else { MIN_STEP_OVERHEAD };
            step.encoded_command_bytes.saturating_add(overhead)
        })
        .collect();
    let mut used_bytes = OUTER_OVERHEAD;
    let mut remaining_min: usize = min_step_bytes.iter().copied().sum();
    let mut step_entries = Vec::with_capacity(request.steps.len());

    for (index, step) in request.steps.iter().enumerate() {
        if host.is_cancelled() {
            let _ = host.rollback_transaction();
            record_report(timings, host.report());
            step_entries.extend(request.steps.iter().enumerate().skip(index).map(|(i, later)| not_run_entry(i, &later.command)));
            return Err(cancelled_failure(index, step_entries));
        }
        remaining_min = remaining_min.saturating_sub(min_step_bytes[index]);
        let step_args = prepare_step_args(&step.command, &step.args, host.scratch_revision());
        let step_start = timings.as_ref().map(|_| Instant::now());
        let step_result = if BATCH_COMMANDS.contains(&step.command.as_str()) {
            host.run_command(&step.command, &step_args)
        } else {
            Err(HostError::PermissionDenied { permission: format!("command {} is not exposed to batches", step.command) })
        };
        if let (Some(t), Some(started)) = (&mut timings, step_start) {
            t.steps.push(BatchStepTiming { index, command: step.command.clone(), duration: started.elapsed(), ok: step_result.is_ok() });
        }

        let available = MAX_BATCH_REPLY_BYTES.saturating_sub(used_bytes.saturating_add(remaining_min));
        match step_result {
            Ok(mut value) => {
                sanitize_batch_step_result(&step.command, &mut value);
                let (entry, entry_bytes) = bounded_ok_entry(index, &step.command, value, available);
                used_bytes = used_bytes.saturating_add(entry_bytes);
                step_entries.push(entry);
                after_step(index);
            }
            Err(host_error) => {
                let (code, message, details) = match host.take_last_error() {
                    Some(cmd_error) => (cmd_error.code(), cmd_error.to_string(), cmd_error.details()),
                    None => map_host_error(&step.command, host_error),
                };
                let _ = host.rollback_transaction();
                let live_revision = (code == ErrorCode::StaleRevision).then(|| host.live_revision().unwrap_or(base_revision));
                record_report(timings, host.report());
                let error_budget = available.saturating_sub(step.encoded_command_bytes.saturating_add(48));
                let bounded_err = bound_step_error(code, &message, &details, error_budget);
                step_entries.push(json!({"index": index, "command": step.command, "ok": false, "error": bounded_err}));
                for (later_index, later) in request.steps.iter().enumerate().skip(index + 1) {
                    step_entries.push(not_run_entry(later_index, &later.command));
                }
                return Err(step_failed(index, &step.command, code, &message, live_revision, step_entries));
            }
        }
    }

    // Compare scratch against its captured base outside the live lock. Commit still
    // validates the live identities and revision before returning these counts.
    let changes = host.transaction.as_ref().filter(|_| request.dry_run).and_then(preview_changes);
    match host.commit_transaction() {
        Ok(()) => {
            record_report(timings, host.report());
            Ok(BatchOutcome {
                revision: host.outcome.revision,
                committed: host.outcome.committed,
                steps: step_entries,
                changes,
                warnings: std::mem::take(&mut host.outcome.warnings),
            })
        }
        Err(host_error) => {
            record_report(timings, host.report());
            Err(from_commit_error(host_error, step_entries))
        }
    }
}

/// Strip scratch-local review tokens from `annotate.preview` results and mark them display-only,
/// because the disposable scratch session cannot hand a usable token to an outer `annotate.apply`.
fn sanitize_batch_step_result(cmd: &str, value: &mut Value) {
    if cmd == annotation::PREVIEW
        && let Some(obj) = value.as_object_mut()
    {
        obj.remove("token");
        obj.insert("display_only".into(), Value::Bool(true));
    }
}

/// Placement can heal wiring on the addressed sheet. Compare authored objects
/// across all sheets by stable ID, not intermediate writes or derived caches.
fn preview_changes(tx: &super::Transaction) -> Option<Value> {
    /// Count created, changed and deleted authored objects by matching `before` and `after` by ID.
    fn counts<'a, K: Ord, T: PartialEq + 'a>(before: impl Iterator<Item = (K, &'a T)>, after: impl Iterator<Item = (K, &'a T)>) -> Value {
        let mut old: std::collections::BTreeMap<_, _> = before.collect();
        let (mut created, mut changed) = (0_usize, 0_usize);
        for (id, value) in after {
            match old.remove(&id) {
                None => created += 1,
                Some(previous) if previous != value => changed += 1,
                Some(_) => {}
            }
        }
        json!({"created": created, "changed": changed, "deleted": old.len()})
    }
    fn wires(project: &crate::Project) -> impl Iterator<Item = (u64, &crate::Wire)> {
        project.sheets.iter().flat_map(|sheet| sheet.wires.iter()).map(|wire| (wire.ordinal, wire))
    }
    fn junctions(project: &crate::Project) -> impl Iterator<Item = (u64, &crate::Point)> {
        project.sheets.iter().flat_map(|sheet| sheet.junctions.iter()).map(|(&id, point)| (id, point))
    }
    fn no_connect_ends(project: &crate::Project) -> impl Iterator<Item = (u64, &u64)> {
        project.sheets.iter().flat_map(|sheet| sheet.no_connect_ends.iter()).map(|id| (*id, id))
    }
    let before = &tx.base;
    // A missing candidate is rejected by adopt, never a successful preview.
    let after = tx.scratch.project()?;
    Some(json!({
        "project": {"created": 0, "changed": usize::from(before.name != after.name), "deleted": 0},
        "component": counts(before.components().map(|p| (p.ordinal, p)), after.components().map(|p| (p.ordinal, p))),
        "symbol": counts(before.all_symbols().map(|s| (s.ordinal, s)), after.all_symbols().map(|s| (s.ordinal, s))),
        "wire": counts(wires(before), wires(after)),
        "junction": counts(junctions(before), junctions(after)),
        "no_connect_end": counts(no_connect_ends(before), no_connect_ends(after)),
        "net": counts(before.net_registry.records.iter().map(|n| (n.id, n)), after.net_registry.records.iter().map(|n| (n.id, n))),
        "pair": counts(before.net_registry.pairs.iter().map(|p| (p.id, p)), after.net_registry.pairs.iter().map(|p| (p.id, p))),
        "track": counts(before.board.tracks.iter().map(|t| (t.id, t)), after.board.tracks.iter().map(|t| (t.id, t))),
        "via": counts(before.board.vias.iter().map(|v| (v.id, v)), after.board.vias.iter().map(|v| (v.id, v))),
    }))
}

/// Validate batch input before starting a transaction or running any step.
fn parse(params: &Value) -> Result<BatchRequest, BatchFailure> {
    let Some(obj) = params.as_object() else {
        return Err(invalid_params("batch arguments must be an object"));
    };
    if let Some(unknown) = obj.keys().find(|key| !matches!(key.as_str(), "expected_revision" | "steps" | "dry_run")) {
        let shown = truncate_json_str(unknown, MAX_COMMAND_NAME_BYTES);
        return Err(invalid_params(format!("`{EXECUTE_BATCH}` has no argument `{shown}`")));
    }
    let Some(steps_val) = obj.get("steps") else {
        return Err(invalid_params(format!("`{EXECUTE_BATCH}` needs `steps`")));
    };
    let Some(raw_steps) = steps_val.as_array() else {
        return Err(invalid_params("`steps` must be an array"));
    };
    if raw_steps.len() > MAX_BATCH_STEPS {
        return Err(cap_exceeded(raw_steps.len()));
    }
    if raw_steps.is_empty() {
        return Err(invalid_params("`steps` must contain at least one step"));
    }

    let expected_revision = match obj.get("expected_revision") {
        None => None,
        Some(value) => match value.as_u64() {
            Some(rev) => Some(rev),
            None => return Err(invalid_params("`expected_revision` must be a non-negative integer")),
        },
    };

    let mut steps = Vec::with_capacity(raw_steps.len());
    for (index, raw) in raw_steps.iter().enumerate() {
        let Some(step_obj) = raw.as_object() else {
            return Err(invalid_params(format!("step {index} must be an object")));
        };
        if let Some(unknown) = step_obj.keys().find(|key| !matches!(key.as_str(), "command" | "args")) {
            let shown = truncate_json_str(unknown, MAX_COMMAND_NAME_BYTES);
            return Err(invalid_params(format!("step {index} has unknown field `{shown}`")));
        }
        let Some(cmd) = step_obj.get("command").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            return Err(invalid_params(format!("step {index} needs a non-empty string `command`")));
        };
        let encoded_command_bytes = json_byte_len(&Value::String(cmd.to_owned()));
        if encoded_command_bytes > MAX_COMMAND_NAME_BYTES {
            return Err(invalid_params(format!("step {index} `command` exceeds {MAX_COMMAND_NAME_BYTES} bytes")));
        }
        let args = match step_obj.get("args") {
            None => json!({}),
            Some(val) if val.is_object() => val.clone(),
            Some(_) => return Err(invalid_params(format!("step {index} `args` must be an object"))),
        };
        steps.push(BatchStep { command: cmd.to_owned(), args, encoded_command_bytes });
    }

    let dry_run = match obj.get("dry_run") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(invalid_params("`dry_run` must be a boolean")),
    };
    Ok(BatchRequest { dry_run, expected_revision, steps })
}

/// Fill in the scratch session's current `expected_revision` for an allowlisted command that
/// declares one when the step omitted it, keeping any caller-supplied value untouched.
fn prepare_step_args(cmd: &str, args: &Value, scratch_revision: Option<u64>) -> Value {
    let mut prepared = args.clone();
    if BATCH_COMMANDS.contains(&cmd)
        && command(cmd).is_some_and(|entry| entry.params.iter().any(|param| param.name == EXPECTED_REVISION.name))
        && let Some(map) = prepared.as_object_mut()
        && !map.contains_key(EXPECTED_REVISION.name)
        && let Some(revision) = scratch_revision
    {
        map.insert(EXPECTED_REVISION.name.into(), json!(revision));
    }
    prepared
}

/// Copy begin and commit phase durations from the host's [`RunReport`] and derive `steps_total`
/// from the captured per-step durations (zero when no step ran).
fn record_report(timings: Option<&mut BatchTimings>, report: RunReport) {
    if let Some(t) = timings {
        t.begin = report.begin;
        t.steps_total = t.steps.iter().fold(Duration::ZERO, |acc, step| acc.saturating_add(step.duration));
        t.commit = report.commit;
    }
}

fn json_byte_len(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}

/// Return the number of UTF-8 bytes `ch` occupies inside a JSON string literal, including escapes.
fn json_char_len(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
        c if (c as u32) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

/// Truncate `text` on a char boundary so its JSON-encoded string (including quotes and escapes)
/// fits in `max_json_bytes` bytes. Returns `""` when `max_json_bytes < 2`.
fn truncate_json_str(text: &str, max_json_bytes: usize) -> String {
    let Some(content_budget) = max_json_bytes.checked_sub(2) else {
        return String::new();
    };
    let mut used = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let ch_len = json_char_len(ch);
        if used.saturating_add(ch_len) > content_budget {
            break;
        }
        used += ch_len;
        end = idx + ch.len_utf8();
    }
    text[..end].to_owned()
}

/// Format a successful step entry within [`MAX_STEP_RESULT_BYTES`] and `available_bytes`,
/// substituting a truncation marker with the original byte size and any property counts.
fn bounded_ok_entry(index: usize, cmd: &str, value: Value, available_bytes: usize) -> (Value, usize) {
    let raw_bytes = json_byte_len(&value);
    if raw_bytes <= MAX_STEP_RESULT_BYTES {
        let candidate = json!({"index": index, "command": cmd, "ok": true, "result": value});
        let candidate_bytes = json_byte_len(&candidate).saturating_add(1);
        if candidate_bytes <= available_bytes {
            return (candidate, candidate_bytes);
        }
    }
    let mut marker = json!({"truncated": true, "bytes": raw_bytes});
    if cmd == SET_PROPERTY {
        marker["property_edit"] = value["property_edit"].clone();
    }
    let truncated = json!({"index": index, "command": cmd, "ok": true, "result": marker});
    let truncated_bytes = json_byte_len(&truncated).saturating_add(1);
    (truncated, truncated_bytes)
}

/// Format a step error within `max_bytes.min(MAX_STEP_RESULT_BYTES)`, replacing oversized
/// `details` with a truncation marker and trimming `message` to fit the remaining budget.
fn bound_step_error(code: ErrorCode, message: &str, details: &Value, max_bytes: usize) -> Value {
    let cap = max_bytes.min(MAX_STEP_RESULT_BYTES);
    let candidate = json!({"code": code.as_str(), "message": message, "details": details});
    if json_byte_len(&candidate) <= cap {
        return candidate;
    }
    let details_bytes = json_byte_len(details);
    let minimal = json!({"code": code.as_str(), "message": "", "details": {"truncated": true, "bytes": details_bytes}});
    let minimal_bytes = json_byte_len(&minimal);
    if minimal_bytes >= cap {
        return minimal;
    }
    let msg_json_budget = (cap - minimal_bytes).saturating_add(2).min(MAX_ERROR_MESSAGE_BYTES);
    let short_message = truncate_json_str(message, msg_json_budget);
    json!({
        "code": code.as_str(),
        "message": short_message,
        "details": {"truncated": true, "bytes": details_bytes},
    })
}

fn not_run_entry(index: usize, cmd: &str) -> Value {
    json!({"index": index, "command": cmd, "ok": false, "not_run": true})
}

fn invalid_params(message: impl Into<String>) -> BatchFailure {
    let mut details = Map::new();
    details.insert("committed".into(), Value::Bool(false));
    BatchFailure { code: ErrorCode::InvalidParams, message: message.into(), details }
}

fn cap_exceeded(steps: usize) -> BatchFailure {
    let mut details = Map::new();
    details.insert("limit".into(), json!(MAX_BATCH_STEPS));
    details.insert("steps".into(), json!(steps));
    details.insert("committed".into(), Value::Bool(false));
    BatchFailure { code: ErrorCode::CapExceeded, message: format!("a batch takes at most {MAX_BATCH_STEPS} steps; split it"), details }
}

fn stale_failure(current: u64, steps: Vec<Value>) -> BatchFailure {
    let mut details = Map::new();
    details.insert("committed".into(), Value::Bool(false));
    details.insert("current_revision".into(), json!(current));
    details.insert("steps".into(), Value::Array(steps));
    BatchFailure { code: ErrorCode::StaleRevision, message: CommandError::StaleRevision { current }.to_string(), details }
}

/// Build the outer [`BatchFailure`] for a rolled-back step refusal, attaching `failed_step`,
/// `committed: false`, optional live `current_revision` for stale failures, and all step entries.
fn step_failed(index: usize, cmd: &str, code: ErrorCode, message: &str, live_revision: Option<u64>, steps: Vec<Value>) -> BatchFailure {
    let mut details = Map::new();
    details.insert("committed".into(), Value::Bool(false));
    details.insert("failed_step".into(), json!(index));
    if let Some(current) = live_revision {
        details.insert("current_revision".into(), json!(current));
    }
    details.insert("steps".into(), Value::Array(steps));
    let summary = truncate_json_str(message, MAX_ERROR_MESSAGE_BYTES);
    BatchFailure { code, message: format!("batch step {index} (`{cmd}`) failed: {summary}"), details }
}

/// Map a transaction-begin [`HostError`] to an `unavailable` [`BatchFailure`] with a bounded message.
fn from_begin_error(error: HostError) -> BatchFailure {
    let mut details = Map::new();
    details.insert("committed".into(), Value::Bool(false));
    let message = match error {
        HostError::CommandFailed { reason, .. } => reason,
        other => other.to_string(),
    };
    BatchFailure { code: ErrorCode::Unavailable, message: truncate_json_str(&message, MAX_ERROR_MESSAGE_BYTES), details }
}

fn cancelled_failure(stopped_at: usize, steps: Vec<Value>) -> BatchFailure {
    let mut details = Map::new();
    details.insert("committed".into(), json!(false));
    details.insert("stopped_at".into(), json!(stopped_at));
    details.insert("steps".into(), Value::Array(steps));
    BatchFailure { code: ErrorCode::Cancelled, message: "batch cancelled".into(), details }
}

/// Map a commit/adoption [`HostError`] (`StaleRevision`, `Cancelled`, or other) to a [`BatchFailure`],
/// preserving the completed step list and reporting `committed: false`.
fn from_commit_error(error: HostError, steps: Vec<Value>) -> BatchFailure {
    match error {
        HostError::StaleRevision { actual, .. } => {
            let current = actual.revision.parse::<u64>().unwrap_or(0);
            stale_failure(current, steps)
        }
        HostError::Cancelled => cancelled_failure(steps.len(), steps),
        other => {
            let mut details = Map::new();
            details.insert("committed".into(), Value::Bool(false));
            details.insert("steps".into(), Value::Array(steps));
            BatchFailure { code: ErrorCode::Unavailable, message: truncate_json_str(&other.to_string(), MAX_ERROR_MESSAGE_BYTES), details }
        }
    }
}

/// Map a non-command [`HostError`] from step execution to `(ErrorCode, message, details)`,
/// distinguishing unknown commands from known commands excluded from [`BATCH_COMMANDS`].
fn map_host_error(cmd: &str, error: HostError) -> (ErrorCode, String, Value) {
    match error {
        HostError::PermissionDenied { .. } => {
            if command(cmd).is_none() {
                (ErrorCode::UnknownCommand, format!("unknown command `{cmd}`"), json!({}))
            } else {
                (ErrorCode::Unavailable, format!("command `{cmd}` is not allowed in a batch"), json!({"reason": "not_allowed_in_batch"}))
            }
        }
        HostError::Cancelled => (ErrorCode::Cancelled, "batch cancelled".into(), json!({})),
        HostError::StaleRevision { actual, .. } => {
            let current = actual.revision.parse::<u64>().unwrap_or(0);
            (ErrorCode::StaleRevision, CommandError::StaleRevision { current }.to_string(), json!({"current_revision": current}))
        }
        other => (ErrorCode::Unavailable, other.to_string(), json!({})),
    }
}

#[cfg(test)]
mod tests;
