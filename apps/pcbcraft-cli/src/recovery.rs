//! The opt-in headless adapter for the same recovery operations used at desktop startup.

use std::{path::PathBuf, time::Instant};

use pcbcraft_engine::{SessionScope, command_api, error_codes::ErrorCode};
use pcbcraft_mcp::{
    Backend, Failure, Headless,
    timing::{PhaseDetails, elapsed_ns},
};
use pcbcraft_storage::recovery::{
    self, Stop,
    offer::{self, Claim},
};
use serde_json::{Value, json};

/// A disposable headless editor. Recovery can only start in an empty session and the original
/// entry remains locked until the session ends. Closing this session never deletes the entry.
pub(super) struct Workspace {
    dir: PathBuf,
    headless: Headless,
    _source: Option<Claim>,
    /// Whether calls are timed; the wrapped session is switched with it.
    timing_enabled: bool,
    /// The phases of the most recent recovery command, which runs outside the wrapped session.
    last_timing: Option<PhaseDetails>,
}

/// Recovery metadata that does not require inspecting the recovered design.
pub(super) struct Opened {
    pub(super) partial: bool,
    commands_replayed: usize,
}

impl Workspace {
    /// Resolve the same per-user store used at desktop startup.
    pub(super) fn new() -> Result<Self, String> {
        let dir = recovery::default_dir().ok_or("No recovery folder is configured; set PCBCRAFT_RECOVERY_DIR.")?;
        let headless = Headless::default().with_save_as(crate::recovery_save_as(dir.clone()));
        Ok(Self { dir, headless, _source: None, timing_enabled: false, last_timing: None })
    }

    /// List metadata without opening a saved project or decoding a recovery snapshot.
    pub(super) fn list(&self, project_id: Option<&str>) -> Result<Value, String> {
        let entries = offer::list(&self.dir, project_id)?;
        Ok(json!({"entries": entries}))
    }

    /// Open the recovered snapshot in the existing session without overwriting or consuming the
    /// source. Refuse to replace any project, so an agent cannot lose outstanding in-memory edits
    /// this way, while keeping the session's monotonic revision counter and Save As writer.
    pub(super) fn accept(&mut self, id: &str) -> Result<Opened, String> {
        if self._source.is_some() || self.headless.has_project() {
            return Err("Recovery requires an empty session. Start a separate recovery session.".into());
        }
        let (claim, recovered) = offer::recover(&self.dir, id)?;
        let partial = !matches!(recovered.stop, None | Some(Stop::OtherSnapshot));
        self.headless.open_snapshot(recovered.project);
        self._source = Some(claim);
        Ok(Opened { partial, commands_replayed: recovered.commands.len() })
    }

    /// Discard exactly the selected abandoned entry; a live owner always causes refusal.
    pub(super) fn discard(&self, id: &str) -> Result<(), String> {
        offer::discard(&self.dir, id)
    }
}

impl Backend for Workspace {
    /// Route direct command calls through the same catalog and execution as the MCP tools.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, Failure> {
        self.last_timing = None;
        match method {
            "engine.commands" => self.command_catalog().map(|(commands, _)| commands),
            "engine.execute" => self.execute(params).map(|(result, _)| result),
            _ => self.headless.call(method, params),
        }
    }

    /// Extend only the opt-in catalog, preserving the serving headless API metadata.
    fn command_catalog(&mut self) -> Result<(Value, Value), Failure> {
        let (mut commands, metadata) = self.headless.command_catalog()?;
        let items = commands.as_array_mut().ok_or("Headless command discovery returned no catalog.")?;
        items.extend([
            descriptor(offer::LIST, "List recovery entries", "List unlocked recovery entries, optionally for one project UUID.", "project_id", false),
            descriptor(
                offer::RECOVER,
                "Recover project",
                "Open one entry as an unsaved session without replacing the saved project or deleting the entry.",
                "id",
                true,
            ),
            descriptor(
                offer::DISCARD,
                "Discard recovery",
                "Permanently remove the selected abandoned entry without touching the saved project.",
                "id",
                true,
            ),
        ]);
        Ok((commands, metadata))
    }

    /// Use the current command API for recovery IDs. Delegate every other command and its
    /// warnings to Headless; the wrapper must not reinterpret an ordinary request.
    fn execute(&mut self, request: Value) -> Result<(Value, Vec<Value>), Failure> {
        self.last_timing = None;
        let Some(id @ (offer::LIST | offer::RECOVER | offer::DISCARD)) = request.get("command").and_then(Value::as_str) else {
            return self.headless.execute(request);
        };
        if !self.timing_enabled {
            return self.execute_recovery(id, &request, &mut None).map(|result| (result, Vec::new()));
        }
        // A recovery command runs outside the wrapped session; only the inspection of a
        // recovered project goes through it. Count that inspection as post-edit inspection and
        // the rest (reading, replaying and opening the entry, or listing and discarding) as
        // command execution, rather than reporting the wrapped session's inspection alone.
        let started = Instant::now();
        let mut inspect_ns = Some(0);
        let result = self.execute_recovery(id, &request, &mut inspect_ns);
        let total_ns = elapsed_ns(started);
        // The wrapped session's own record of that inspection is replaced by the one below.
        self.headless.take_timing();
        let inspect_ns = inspect_ns.unwrap_or(0);
        self.last_timing =
            Some(PhaseDetails { execute_ns: total_ns.saturating_sub(inspect_ns), post_edit_inspect_ns: inspect_ns, ..PhaseDetails::default() });
        result.map(|result| (result, Vec::new()))
    }

    /// Report the wrapped session's fixed edit scope, as an ordinary headless session does.
    fn scope(&self) -> Option<SessionScope> {
        self.headless.scope()
    }

    /// Distinguish explicit local recovery access from normal headless or live MCP.
    fn describe(&self) -> String {
        "a headless recovery session with access to the local recovery folder, not a live editor; file.save_as writes a new project copy".into()
    }

    /// Time the wrapped headless session's phases, as an ordinary headless session does.
    fn set_timing_enabled(&mut self, enabled: bool) {
        self.timing_enabled = enabled;
        self.last_timing = None;
        self.headless.set_timing_enabled(enabled);
    }

    /// The phase timings of the most recent call: a recovery command's own, or the wrapped
    /// headless session's for every command it serves.
    fn take_timing(&mut self) -> Option<PhaseDetails> {
        self.last_timing.take().or_else(|| self.headless.take_timing())
    }

    fn supports_execute_batch(&self) -> bool {
        self.headless.supports_execute_batch()
    }

    fn execute_batch(&mut self, params: Value, cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Result<(Value, Vec<Value>), Failure> {
        self.last_timing = None;
        self.headless.execute_batch(params, cancelled)
    }

    fn take_step_timings(&mut self) -> Vec<pcbcraft_mcp::timing::StepTiming> {
        self.headless.take_step_timings()
    }
}

impl Workspace {
    /// Run one recovery command. With `inspect_ns`, add the time of the recovered project's
    /// inspection to it.
    fn execute_recovery(&mut self, id: &str, request: &Value, inspect_ns: &mut Option<u64>) -> Result<Value, Failure> {
        command_api::check_version(id, request.get("version").unwrap_or(&Value::Null), command_api::COMMAND_API_VERSION)?;
        let inputs = request.get("params").unwrap_or(&Value::Null);
        let invalid = |message| Failure::new(ErrorCode::InvalidParams, message);
        let result = if id == offer::LIST {
            self.list(argument(inputs, "project_id", false).map_err(invalid)?)?
        } else {
            let entry = argument(inputs, "id", true).map_err(invalid)?.ok_or_else(|| invalid("Missing recovery id.".into()))?;
            if id == offer::RECOVER {
                let opened = self.accept(entry)?;
                let mut result = serde_json::Map::new();
                result.insert("unsaved".into(), json!(true));
                result.insert("partial".into(), json!(opened.partial));
                result.insert("recovery_commands_replayed".into(), json!(opened.commands_replayed));
                if request.get("inspect").and_then(Value::as_bool) == Some(false) {
                    result.insert("revision".into(), json!(self.headless.revision()));
                } else {
                    let started = inspect_ns.is_some().then(Instant::now);
                    let session = self.headless.call("project.inspect", json!({}));
                    if let (Some(total), Some(started)) = (inspect_ns.as_mut(), started) {
                        *total = total.saturating_add(elapsed_ns(started));
                    }
                    result.insert("session".into(), session?);
                }
                Value::Object(result)
            } else {
                self.discard(entry)?;
                json!({"discarded": true})
            }
        };
        Ok(result)
    }
}

/// Describe one host command in the same shape that `list_commands` and `describe_command` use.
fn descriptor(id: &str, title: &str, summary: &str, key: &str, required: bool) -> Value {
    let required = if required { vec![key] } else { Vec::new() };
    json!({"id": id, "title": title, "summary": summary,
        "params": {"type": "object", "properties": {(key): {"type": "string"}}, "required": required, "additionalProperties": false}})
}

/// Refuse malformed or unknown inputs before any filesystem decision; omitted optional input
/// is allowed so `project.recovery_list` can find all entries.
fn argument<'a>(inputs: &'a Value, key: &str, required: bool) -> Result<Option<&'a str>, String> {
    if inputs.is_null() && !required {
        return Ok(None);
    }
    let object = inputs.as_object().ok_or("Recovery command parameters must be an object.")?;
    if object.keys().any(|name| name != key) {
        return Err(format!("Recovery command only accepts `{key}`."));
    }
    match object.get(key) {
        None if !required => Ok(None),
        Some(value) => value.as_str().map(Some).ok_or_else(|| format!("`{key}` must be a string.")),
        None => Err(format!("Recovery command needs `{key}`.")),
    }
}
