//! JSON-RPC 2.0 framing and the MCP lifecycle / tools / resources methods.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::{BufRead, Write},
};

#[cfg(not(target_arch = "wasm32"))]
use craft_control::read_frame_timed;
use craft_control::{Frame, read_frame, write_frame};

use crate::backend::Backend;
use pcbcraft_engine::{ADD_DRAWING, SET_DRAWING, board::drawing::DrawingArc, error_codes::ErrorCode};

#[cfg(not(target_arch = "wasm32"))]
use crate::timing::{CallRecord, CallStart, PhaseDetails, SessionKind, StepTiming, duration_ns, elapsed_ns};
use crate::{
    Failure,
    guide::{WORKFLOW_GUIDE_URI, workflow_guide},
    timing::TimingSink,
    tools::{batch_tool_definition, call_tool_with_cancel, check_arguments, failure, tool_definitions},
};
use serde::{
    Deserializer,
    de::{DeserializeSeed, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Value, json, value::RawValue};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

/// The newest protocol revision we speak; offered when the client asks for one we don't know.
pub const PROTOCOL_VERSION: &str = "2025-06-18";
pub const SUPPORTED_VERSIONS: &[&str] = &[PROTOCOL_VERSION, "2025-03-26", "2024-11-05"];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;
const RESOURCE_NOT_FOUND: i64 = -32002;

/// Most messages in one JSON-RPC batch.
const MAX_BATCH: usize = 1000;
/// Longest accepted request line.
const MAX_LINE: usize = 16 << 20;

/// What every MCP client is told at `initialize`.
const INSTRUCTIONS: &str = "PCBCraft is an electronics design app, and these tools drive it through the same commands its menus run. \
Before drawing or reviewing circuits, call skill_reference with {\"skill\":\"pcbcraft-schematic\"}. \
`list_commands` shows what exists. Set `detail` to false when browsing the whole catalog, use `describe_commands` in small batches to fetch full summaries and parameters for several commands in one call, or `describe_command` for a single command. \
For a schematic-to-PCB design, also read the `pcbcraft://guides/schematic-to-pcb` resource: it names the usual commands of each step and gives the `describe_commands` calls that fetch them. `execute` runs a command and `inspect_project` shows the result. Changes are undoable with `edit.undo`. \
Project files are never edited directly. Inspect the project to read its current revision before making an edit. \
With a live editor, view., window., arrangement., app. and file. commands change its views, windows, arrangements and settings without editing the project; \
`inspect_editor` gives the view and window IDs they take. With a live editor, unless the user requests otherwise, keep the area you are editing visible \
in the appropriate editor pane. Inspect views with `inspect_editor` before starting, frame planned work with `view.center` and `view.zoom`, and reframe \
after meaningful batches as needed. Use `view.fit` for a whole-document overview. Respect requests to keep the camera fixed or work without changing \
the view, and leave unrelated panes alone.";

#[cfg(not(target_arch = "wasm32"))]
mod cancellation;

type CancelFlag = std::sync::Arc<std::sync::atomic::AtomicBool>;

pub struct Server {
    batch_flags: Vec<(Value, CancelFlag)>,
    current_flag: Option<CancelFlag>,
    backend: Box<dyn Backend>,
    initialized: bool,
    timing: Option<TimingSink>,
}

fn response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}
fn error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}})
}

/// Select the native item whose duplicate members would be lost in a normalized request.
fn has_raw_remap_item(message: &Value) -> bool {
    let params = &message["params"];
    message.get("id").is_some()
        && message["method"] == "tools/call"
        && params["name"] == "execute"
        && params["arguments"]["command"] == pcbcraft_engine::library::sources::PREVIEW_PIN_REMAP
        && params["arguments"]["params"]["item"].is_object()
}

/// An electrical intent edit needs its original JSON: normalization keeps only the last of two
/// repeated members, so a second `working_voltage` could silently replace or clear the first.
fn has_raw_intent_edit(message: &Value) -> bool {
    let params = &message["params"];
    message.get("id").is_some()
        && message["method"] == "tools/call"
        && params["name"] == "execute"
        && params["arguments"]["command"] == pcbcraft_engine::nets::intent::SET
        && params["arguments"]["params"].is_object()
}

/// Whether a message carries members that must be checked before normalization.
fn needs_raw_check(message: &Value) -> bool {
    has_raw_remap_item(message) || has_raw_intent_edit(message) || has_raw_drawing_arcs(message)
}

/// Borrow the selected member's exact bytes, including any repeated keys inside it.
fn raw_member<'a>(text: &'a str, key: &str) -> Result<&'a str, String> {
    let object: BTreeMap<String, &RawValue> = serde_json::from_str(text).map_err(|error| error.to_string())?;
    object.get(key).map(|value| value.get()).ok_or_else(|| format!("Missing raw `{key}` member."))
}

#[derive(Clone, Copy)]
enum RemapMap {
    Item,
    Units,
    Drawing,
}

impl<'de> Visitor<'de> for RemapMap {
    type Value = Option<&'static str>;

    /// Describe the JSON shape accepted by the duplicate-key check.
    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("a native item, drawing or unit map")
    }

    /// Compare decoded keys and inspect every original inactive drawing before any normalization.
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut keys = BTreeSet::new();
        let mut duplicate = false;
        let mut nested_error = None;
        while let Some((key, body)) = map.next_entry::<String, &RawValue>()? {
            let nested = match (self, key.as_str()) {
                (Self::Item, "objects") | (Self::Units, _) => Some(Self::Drawing),
                (Self::Item, "other_units") => Some(Self::Units),
                _ => None,
            };
            duplicate |= !keys.insert(key);
            if nested_error.is_none() {
                nested_error = nested.and_then(|level| duplicate_remap_keys(body.get(), level));
            }
        }
        Ok(if duplicate {
            Some(match self {
                Self::Item => "Duplicate member in the pin remap item.",
                Self::Units => "Duplicate unit name in the pin remap item.",
                Self::Drawing => "Duplicate primitive ID in the pin remap item.",
            })
        } else {
            nested_error
        })
    }
}

/// Inspect the raw native item and its drawing maps without decoding primitive values.
fn duplicate_remap_keys(text: &str, level: RemapMap) -> Option<&'static str> {
    serde_json::Deserializer::from_str(text).deserialize_map(level).ok().flatten()
}

/// Walk one JSON value and report whether any object inside it repeats a key.
struct RepeatedKeys;

impl<'de> Visitor<'de> for RepeatedKeys {
    type Value = bool;

    /// Any JSON value is accepted; only repeated object keys are reported.
    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("a JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_i64<E>(self, _: i64) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_u64<E>(self, _: u64) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_f64<E>(self, _: f64) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_str<E>(self, _: &str) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_unit<E>(self) -> Result<bool, E> {
        Ok(false)
    }

    /// Check every element, including objects nested inside arrays.
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
        let mut repeated = false;
        while let Some(inner) = seq.next_element_seed(RepeatedKeys)? {
            repeated |= inner;
        }
        Ok(repeated)
    }

    /// Compare this object's keys and check every member value.
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
        let mut keys = BTreeSet::new();
        let mut repeated = false;
        while let Some(key) = map.next_key::<String>()? {
            repeated |= !keys.insert(key);
            repeated |= map.next_value_seed(RepeatedKeys)?;
        }
        Ok(repeated)
    }
}

impl<'de> DeserializeSeed<'de> for RepeatedKeys {
    type Value = bool;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<bool, D::Error> {
        deserializer.deserialize_any(self)
    }
}

/// Refuse an electrical intent edit whose command parameters repeat a member at any depth.
fn raw_intent_duplicate(mut text: &str) -> Option<&'static str> {
    for key in ["params", "arguments", "params"] {
        text = raw_member(text, key).ok()?;
    }
    let repeated = serde_json::Deserializer::from_str(text).deserialize_any(RepeatedKeys).ok()?;
    repeated.then_some("Duplicate member in the electrical intent request.")
}

/// Detect duplicate item members and drawing/unit keys; keep normalized size accounting.
fn raw_remap_duplicate(mut text: &str) -> Option<&'static str> {
    for key in ["params", "arguments", "params", "item"] {
        text = raw_member(text, key).ok()?;
    }
    duplicate_remap_keys(text, RemapMap::Item)
}

/// The relation preview command, whose `intent` can wrap a drawing command.
const PREVIEW_RELATION: &str = "pcb.preview_relation";
/// Raw path to a direct drawing command's parameters.
const DRAWING_PARAMS: &[&str] = &["params", "arguments", "params"];
/// Raw path to the parameters of a drawing intent inside `pcb.preview_relation`.
const PREVIEW_DRAWING_PARAMS: &[&str] = &["params", "arguments", "params", "intent", "params"];

/// Select the raw path to drawing parameters that carry `arcs`: a direct `pcb.add_drawing` or
/// `pcb.set_drawing`, or the same command as a `pcb.preview_relation` intent, whose normalized
/// value would otherwise be prepared and published with repeated members silently dropped.
fn drawing_arc_params(message: &Value) -> Option<&'static [&'static str]> {
    let params = &message["params"];
    if message.get("id").is_none() || message["method"] != "tools/call" || params["name"] != "execute" {
        return None;
    }
    let arguments = &params["arguments"];
    let drawing = |command: &Value, params: &Value| matches!(command.as_str(), Some(ADD_DRAWING | SET_DRAWING)) && params.get("arcs").is_some();
    if drawing(&arguments["command"], &arguments["params"]) {
        return Some(DRAWING_PARAMS);
    }
    let intent = &arguments["params"]["intent"];
    (arguments["command"] == PREVIEW_RELATION && drawing(&intent["command"], &intent["params"])).then_some(PREVIEW_DRAWING_PARAMS)
}

/// Drawing commands use the native arc codec even across the MCP normalization boundary.
fn has_raw_drawing_arcs(message: &Value) -> bool {
    drawing_arc_params(message).is_some()
}

/// Inspect only the drawing `arcs` member at `path`. The wrapper catches a repeated argument,
/// and the same typed codec used by native storage catches repeated arc and center members.
fn raw_drawing_arc_error(mut text: &str, path: &[&str]) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct DrawingArgs<'a> {
        #[serde(borrow)]
        arcs: Option<&'a RawValue>,
    }
    for key in path {
        text = raw_member(text, key).ok()?;
    }
    let args = match serde_json::from_str::<DrawingArgs<'_>>(text) {
        Ok(args) => args,
        Err(error) => return Some(format!("Invalid drawing arcs: {error}")),
    };
    let arcs = args.arcs?;
    // Decode one item at a time so the raw check does not build a second unbounded list.
    struct ArcList;
    impl<'de> Visitor<'de> for ArcList {
        type Value = ();
        fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            out.write_str("an array of drawing arcs")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
            while seq.next_element::<DrawingArc>()?.is_some() {}
            Ok(())
        }
    }
    serde_json::Deserializer::from_str(arcs.get()).deserialize_seq(ArcList).err().map(|error| format!("Invalid drawing arcs: {error}"))
}

impl Server {
    pub fn new(backend: Box<dyn Backend>) -> Self {
        Self { backend, initialized: false, timing: None, batch_flags: Vec::new(), current_flag: None }
    }

    /// Enable opt-in per-phase call timing on this server and its backend.
    pub fn with_timing(mut self, sink: TimingSink) -> Self {
        self.backend.set_timing_enabled(true);
        self.timing = Some(sink);
        self
    }

    /// Enable timing when `sink` is `Some`, leaving timing off when `None`.
    pub fn with_optional_timing(self, sink: Option<TimingSink>) -> Self {
        match sink {
            Some(sink) => self.with_timing(sink),
            None => self,
        }
    }

    pub fn backend(&mut self) -> &mut dyn Backend {
        self.backend.as_mut()
    }
    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Serve newline-delimited JSON-RPC until `input` closes. Only protocol messages go to
    /// `output`; diagnostics belong on stderr. Consume oversized lines in bounded space so an
    /// agent cannot exhaust memory by sending an arbitrarily long request without a newline.
    pub fn serve(&mut self, input: impl BufRead, output: impl Write) -> std::io::Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        if self.timing.is_some() {
            return self.serve_timed(input, output);
        }
        self.serve_untimed(input, output)
    }

    /// The serving loop with timing off: no clock reads and no timing checks per call. It is
    /// also the baseline the off-cost test compares [`Self::serve`] against.
    pub(crate) fn serve_untimed(&mut self, mut input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        while let Some(frame) = read_frame(&mut input, MAX_LINE)? {
            self.dispatch_frame(frame, &mut output)?;
        }
        Ok(())
    }

    /// Decode and dispatch one framed request without timing, writing any JSON-RPC reply to `output`.
    fn dispatch_frame(&mut self, frame: Frame, mut output: impl Write) -> std::io::Result<()> {
        let reply = match frame {
            Frame::Oversized => Some(error(Value::Null, INVALID_REQUEST, "request too large").to_string()),
            Frame::Message(line) => match String::from_utf8(line) {
                Ok(line) => self.handle_line_untimed(&line),
                Err(_) => Some(error(Value::Null, PARSE_ERROR, "parse error: input is not UTF-8").to_string()),
            },
        };
        if let Some(reply) = reply {
            write_frame(&mut output, reply.as_bytes())?;
        }
        Ok(())
    }

    /// One line in, at most one line out (notifications get no reply).
    pub fn handle_line(&mut self, line: &str) -> Option<String> {
        #[cfg(not(target_arch = "wasm32"))]
        if self.timing.is_some() {
            return self.handle_line_timed(line, CallStart::now(), 0, 0, None).ok().flatten();
        }
        self.handle_line_untimed(line)
    }

    /// [`Self::handle_line`] with timing off.
    fn handle_line_untimed(&mut self, line: &str) -> Option<String> {
        // Check the raw input before trimming: a huge whitespace prefix is still a huge line.
        if line.len() > MAX_LINE {
            return Some(error(Value::Null, INVALID_REQUEST, "request too large").to_string());
        }
        let line = line.trim();
        if line.is_empty() {
            return None;
        }
        let reply = match serde_json::from_str::<Value>(line) {
            Ok(Value::Array(batch)) if batch.is_empty() => Some(error(Value::Null, INVALID_REQUEST, "empty batch")),
            Ok(Value::Array(batch)) if batch.len() > MAX_BATCH => Some(error(Value::Null, INVALID_REQUEST, "batch too large")),
            Ok(Value::Array(batch)) => {
                let replies: Vec<Value> = if batch.iter().any(needs_raw_check) {
                    match serde_json::from_str::<Vec<&RawValue>>(line) {
                        Ok(raw) => batch.into_iter().zip(raw).filter_map(|(msg, raw)| self.handle_raw(msg, raw.get())).collect(),
                        Err(e) => return Some(error(Value::Null, PARSE_ERROR, format!("parse error: {e}")).to_string()),
                    }
                } else {
                    batch.into_iter().filter_map(|msg| self.handle(msg)).collect()
                };
                (!replies.is_empty()).then_some(Value::Array(replies))
            }
            Ok(msg) => self.handle_raw(msg, line),
            Err(e) => Some(error(Value::Null, PARSE_ERROR, format!("parse error: {e}"))),
        };
        reply.map(|r| r.to_string())
    }

    /// Check each command's raw wire contract without changing normal request validation.
    fn handle_raw(&mut self, msg: Value, raw: &str) -> Option<Value> {
        let raw_error = if has_raw_remap_item(&msg) {
            raw_remap_duplicate(raw).map(str::to_owned)
        } else if has_raw_intent_edit(&msg) {
            raw_intent_duplicate(raw).map(str::to_owned)
        } else if let Some(path) = drawing_arc_params(&msg) {
            raw_drawing_arc_error(raw, path)
        } else {
            None
        };
        self.handle_message(msg, raw_error.as_deref())
    }

    /// Handle an already-decoded message, which has no raw wire keys to inspect.
    pub fn handle(&mut self, msg: Value) -> Option<Value> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(sink) = self.timing.clone() {
            let started = CallStart::now();
            let (method, tool, command) = call_labels(&msg);
            let mut details = PhaseDetails::default();
            let outcome = self.handle_message_timed(msg, None, &mut details);
            let steps = self.backend.take_step_timings();
            if let Some((reply, ok)) = outcome {
                let total_ns = elapsed_ns(started.instant);
                let session = self.session_kind();
                sink.record(&CallRecord::new(method, tool, command, session, ok, started, total_ns, details, 0, 0).with_steps(steps));
                return Some(reply);
            }
            return None;
        }
        self.handle_message(msg, None)
    }

    /// Share JSON-RPC handling for programmatic messages and requests parsed from the wire.
    fn handle_message(&mut self, msg: Value, raw_error: Option<&str>) -> Option<Value> {
        let Value::Object(o) = &msg else { return Some(error(Value::Null, INVALID_REQUEST, "message must be an object")) };
        let id = o.get("id").cloned();
        let Some(method) = o.get("method").and_then(Value::as_str) else {
            // A response to a request of ours (we send none) or junk.
            if o.contains_key("result") || o.contains_key("error") {
                return None;
            }
            return Some(error(id.unwrap_or(Value::Null), INVALID_REQUEST, "missing `method`"));
        };
        let params = o.get("params").cloned().unwrap_or(Value::Null);
        let Some(id) = id else {
            if method == "notifications/initialized" {
                self.initialized = true;
            }
            return None;
        };
        self.select_flag(&id);
        Some(match self.request(method, &params, raw_error) {
            Ok(r) => response(id, r),
            Err((code, m)) => error(id, code, m),
        })
    }

    /// Bind the request-scoped cancellation flag registered for `id`, if this frame tracked one.
    fn select_flag(&mut self, id: &Value) {
        self.current_flag = self.batch_flags.iter().find(|(request, _)| request == id).map(|(_, flag)| flag.clone());
    }

    /// Answer one JSON-RPC method. A command failure, including malformed raw command input,
    /// carries `isError` and a stable PCBCraft code. An unknown method or resource, invalid
    /// tool envelope, or resource read failure is a JSON-RPC error.
    fn request(&mut self, method: &str, params: &Value, raw_error: Option<&str>) -> Result<Value, (i64, String)> {
        match method {
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSION);
                let version = if SUPPORTED_VERSIONS.contains(&asked) { asked } else { PROTOCOL_VERSION };
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}, "resources": {"listChanged": false}},
                    "serverInfo": {"name": "pcbcraft", "title": "PCBCraft", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": format!("{INSTRUCTIONS} Backend: {}.", self.backend.describe()),
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": self.listed_tools()})),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).ok_or((INVALID_PARAMS, "missing tool `name`".to_string()))?;
                let args = match params.get("arguments") {
                    None | Some(Value::Null) => json!({}),
                    Some(a) => a.clone(),
                };
                check_arguments(name, &args).map_err(|e| (INVALID_PARAMS, e))?;
                if let Some(message) = raw_error {
                    return Ok(failure(&Failure::new(ErrorCode::InvalidParams, message)));
                }
                Ok(call_tool_with_cancel(self.backend.as_mut(), name, &args, None, self.current_flag.take()))
            }
            "resources/list" => Ok(resource_list()),
            "resources/templates/list" => Ok(json!({"resourceTemplates": []})),
            "prompts/list" => Ok(json!({"prompts": []})),
            "resources/read" => {
                let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
                if let Some(contents) = document_contents(uri) {
                    return Ok(contents);
                }
                let v = match uri {
                    "pcbcraft://project" => self.backend.call("project.inspect", json!({})),
                    "pcbcraft://commands" => self.backend.call("engine.commands", json!({})),
                    _ => return Err((RESOURCE_NOT_FOUND, format!("unknown resource `{uri}`"))),
                }
                .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
                Ok(json!({"contents": [{"uri": uri, "mimeType": "application/json", "text": v.to_string()}]}))
            }
            _ => Err((METHOD_NOT_FOUND, format!("method `{method}` not found"))),
        }
    }

    /// Classify this server's timing records as live or headless based on its backend.
    #[cfg(not(target_arch = "wasm32"))]
    fn session_kind(&self) -> SessionKind {
        if self.backend.has_live_editor() { SessionKind::Live } else { SessionKind::Headless }
    }

    /// Serve stdio frames while recording one structured timing entry per request.
    #[cfg(not(target_arch = "wasm32"))]
    fn serve_timed(&mut self, mut input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        while let Some(timed) = read_frame_timed(&mut input, MAX_LINE)? {
            let started = CallStart { instant: timed.started_at, wall: timed.started_wall };
            let stdio_read_ns = duration_ns(Instant::now().saturating_duration_since(started.instant));
            self.dispatch_timed_frame(timed.frame, started, stdio_read_ns, 0, timed.payload_bytes, &mut output)?;
        }
        Ok(())
    }

    /// Dispatch one timed stdio frame using the read duration captured when the frame finished
    /// reading and any separate reader-to-dispatch queue wait, keeping `started` for end-to-end timing.
    #[cfg(not(target_arch = "wasm32"))]
    fn dispatch_timed_frame(
        &mut self,
        frame: Frame,
        started: CallStart,
        stdio_read_ns: u64,
        stdio_queue_wait_ns: u64,
        payload_bytes: usize,
        mut output: impl Write,
    ) -> std::io::Result<()> {
        match frame {
            Frame::Oversized => {
                let serialize_start = Instant::now();
                let reply = error(Value::Null, INVALID_REQUEST, "request too large").to_string();
                let serialize_ns = elapsed_ns(serialize_start);
                let write_start = Instant::now();
                write_frame(&mut output, reply.as_bytes())?;
                let stdio_write_ns = elapsed_ns(write_start);
                let total_ns = elapsed_ns(started.instant);
                if let Some(sink) = &self.timing {
                    let details = PhaseDetails { stdio_read_ns, stdio_queue_wait_ns, stdio_write_ns, serialize_ns, ..PhaseDetails::default() };
                    sink.record(&CallRecord::new(
                        "<oversized>".to_owned(),
                        None,
                        None,
                        self.session_kind(),
                        false,
                        started,
                        total_ns,
                        details,
                        payload_bytes,
                        reply.len(),
                    ));
                }
            }
            Frame::Message(line) => match String::from_utf8(line) {
                Ok(line) => {
                    let _ = self.handle_line_timed(&line, started, stdio_read_ns, stdio_queue_wait_ns, Some(&mut output))?;
                }
                Err(_) => {
                    let serialize_start = Instant::now();
                    let reply = error(Value::Null, PARSE_ERROR, "parse error: input is not UTF-8").to_string();
                    let serialize_ns = elapsed_ns(serialize_start);
                    let write_start = Instant::now();
                    write_frame(&mut output, reply.as_bytes())?;
                    let stdio_write_ns = elapsed_ns(write_start);
                    let total_ns = elapsed_ns(started.instant);
                    if let Some(sink) = &self.timing {
                        let details = PhaseDetails { stdio_read_ns, stdio_queue_wait_ns, stdio_write_ns, serialize_ns, ..PhaseDetails::default() };
                        sink.record(&CallRecord::new(
                            "<invalid_utf8>".to_owned(),
                            None,
                            None,
                            self.session_kind(),
                            false,
                            started,
                            total_ns,
                            details,
                            payload_bytes,
                            reply.len(),
                        ));
                    }
                }
            },
        }
        Ok(())
    }

    /// Process one wire line with timing enabled, optionally writing the serialized reply to
    /// `output` so stdio write/flush time is included in `transport_ns` and `total_ns`.
    #[cfg(not(target_arch = "wasm32"))]
    fn handle_line_timed(
        &mut self,
        line: &str,
        started_at: CallStart,
        stdio_read_ns: u64,
        stdio_queue_wait_ns: u64,
        output: Option<&mut dyn Write>,
    ) -> std::io::Result<Option<String>> {
        let request_bytes = line.len();
        let sink = self.timing.clone();
        let session = self.session_kind();
        let finish_single = |reply: Value,
                             method: String,
                             tool: Option<String>,
                             command: Option<String>,
                             ok: bool,
                             mut details: PhaseDetails,
                             steps: Vec<StepTiming>,
                             output: Option<&mut dyn Write>|
         -> std::io::Result<Option<String>> {
            let serialize_start = Instant::now();
            let encoded = reply.to_string();
            details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(serialize_start));
            if let Some(out) = output {
                let write_start = Instant::now();
                write_frame(&mut WriteRef(out), encoded.as_bytes())?;
                details.stdio_write_ns = details.stdio_write_ns.saturating_add(elapsed_ns(write_start));
            }
            let total_ns = elapsed_ns(started_at.instant);
            if let Some(sink) = &sink {
                sink.record(
                    &CallRecord::new(method, tool, command, session, ok, started_at, total_ns, details, request_bytes, encoded.len())
                        .with_steps(steps),
                );
            }
            Ok(Some(encoded))
        };

        if line.len() > MAX_LINE {
            let details = PhaseDetails { stdio_read_ns, stdio_queue_wait_ns, ..PhaseDetails::default() };
            return finish_single(
                error(Value::Null, INVALID_REQUEST, "request too large"),
                "<oversized>".to_owned(),
                None,
                None,
                false,
                details,
                Vec::new(),
                output,
            );
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }

        let parse_start = Instant::now();
        let parsed = serde_json::from_str::<Value>(trimmed);
        let parse_ns = elapsed_ns(parse_start);
        match parsed {
            Ok(Value::Array(batch)) if batch.is_empty() => {
                let details = PhaseDetails { stdio_read_ns, stdio_queue_wait_ns, parse_ns, ..PhaseDetails::default() };
                finish_single(
                    error(Value::Null, INVALID_REQUEST, "empty batch"),
                    "<batch>".to_owned(),
                    None,
                    None,
                    false,
                    details,
                    Vec::new(),
                    output,
                )
            }
            Ok(Value::Array(batch)) if batch.len() > MAX_BATCH => {
                let details = PhaseDetails { stdio_read_ns, stdio_queue_wait_ns, parse_ns, ..PhaseDetails::default() };
                finish_single(
                    error(Value::Null, INVALID_REQUEST, "batch too large"),
                    "<batch>".to_owned(),
                    None,
                    None,
                    false,
                    details,
                    Vec::new(),
                    output,
                )
            }
            Ok(Value::Array(batch)) => {
                // The frame's parse time: the decode above, plus the raw reparse when it runs.
                let mut frame_parse_ns = parse_ns;
                let raw_entries: Option<Vec<&RawValue>> = if batch.iter().any(needs_raw_check) {
                    let raw_parse_start = Instant::now();
                    match serde_json::from_str::<Vec<&RawValue>>(trimmed) {
                        Ok(raw) => {
                            frame_parse_ns = frame_parse_ns.saturating_add(elapsed_ns(raw_parse_start));
                            Some(raw)
                        }
                        Err(e) => {
                            let details = PhaseDetails {
                                stdio_read_ns,
                                stdio_queue_wait_ns,
                                parse_ns: parse_ns.saturating_add(elapsed_ns(raw_parse_start)),
                                ..PhaseDetails::default()
                            };
                            return finish_single(
                                error(Value::Null, PARSE_ERROR, format!("parse error: {e}")),
                                "<parse_error>".to_owned(),
                                None,
                                None,
                                false,
                                details,
                                Vec::new(),
                                output,
                            );
                        }
                    }
                } else {
                    None
                };

                struct BatchEntry {
                    method: String,
                    tool: Option<String>,
                    command: Option<String>,
                    ok: bool,
                    started: CallStart,
                    total_ns: u64,
                    details: PhaseDetails,
                    steps: Vec<StepTiming>,
                }

                let mut replies = Vec::new();
                let mut entries: Vec<BatchEntry> = Vec::new();
                for (index, msg) in batch.into_iter().enumerate() {
                    let item_start = CallStart::now();
                    let (method, tool, command) = call_labels(&msg);
                    let mut details = PhaseDetails::default();
                    let raw_text = raw_entries.as_ref().and_then(|raw| raw.get(index)).map(|raw| raw.get());
                    let raw_error = if let Some(raw) = raw_text {
                        let raw_start = Instant::now();
                        let err = raw_duplicate_error(&msg, raw);
                        details.parse_ns = details.parse_ns.saturating_add(elapsed_ns(raw_start));
                        err
                    } else {
                        None
                    };
                    let outcome = self.handle_message_timed(msg, raw_error, &mut details);
                    let steps = self.backend.take_step_timings();
                    if let Some((reply, ok)) = outcome {
                        replies.push(reply);
                        entries.push(BatchEntry {
                            method,
                            tool,
                            command,
                            ok,
                            started: item_start,
                            total_ns: elapsed_ns(item_start.instant),
                            details,
                            steps,
                        });
                    }
                }

                if replies.is_empty() {
                    return Ok(None);
                }
                let serialize_start = Instant::now();
                let encoded = Value::Array(replies).to_string();
                let serialize_ns = elapsed_ns(serialize_start);
                let stdio_write_ns = if let Some(out) = output {
                    let write_start = Instant::now();
                    write_frame(&mut WriteRef(out), encoded.as_bytes())?;
                    elapsed_ns(write_start)
                } else {
                    0
                };
                if let Some(sink) = &sink {
                    let count = entries.len();
                    for (idx, mut entry) in entries.into_iter().enumerate() {
                        if idx == 0 {
                            // The first entry also carries the frame's read and parse, so it
                            // starts with the frame.
                            entry.started = started_at;
                            entry.details.stdio_read_ns = entry.details.stdio_read_ns.saturating_add(stdio_read_ns);
                            entry.details.stdio_queue_wait_ns = entry.details.stdio_queue_wait_ns.saturating_add(stdio_queue_wait_ns);
                            entry.details.parse_ns = entry.details.parse_ns.saturating_add(frame_parse_ns);
                            entry.details.serialize_ns = entry.details.serialize_ns.saturating_add(serialize_ns);
                            entry.details.stdio_write_ns = entry.details.stdio_write_ns.saturating_add(stdio_write_ns);
                            entry.total_ns = entry
                                .total_ns
                                .saturating_add(stdio_read_ns)
                                .saturating_add(stdio_queue_wait_ns)
                                .saturating_add(frame_parse_ns)
                                .saturating_add(serialize_ns)
                                .saturating_add(stdio_write_ns);
                        }
                        // The first entry carries the whole frame (brackets, separators and
                        // whitespace included) once, whether or not the raw-entry check ran.
                        let req_b = if idx == 0 { request_bytes } else { 0 };
                        let rep_b = if count == 1 || idx == 0 { encoded.len() } else { 0 };
                        sink.record(
                            &CallRecord::new(
                                entry.method,
                                entry.tool,
                                entry.command,
                                session,
                                entry.ok,
                                entry.started,
                                entry.total_ns,
                                entry.details,
                                req_b,
                                rep_b,
                            )
                            .with_steps(entry.steps),
                        );
                    }
                }
                Ok(Some(encoded))
            }
            Ok(msg) => {
                let (method, tool, command) = call_labels(&msg);
                let mut details = PhaseDetails { stdio_read_ns, stdio_queue_wait_ns, parse_ns, ..PhaseDetails::default() };
                let raw_start = Instant::now();
                let raw_error = raw_duplicate_error(&msg, trimmed);
                details.parse_ns = details.parse_ns.saturating_add(elapsed_ns(raw_start));
                let outcome = self.handle_message_timed(msg, raw_error, &mut details);
                let steps = self.backend.take_step_timings();
                match outcome {
                    Some((reply, ok)) => finish_single(reply, method, tool, command, ok, details, steps, output),
                    None => Ok(None),
                }
            }
            Err(e) => {
                let details = PhaseDetails { stdio_read_ns, stdio_queue_wait_ns, parse_ns, ..PhaseDetails::default() };
                finish_single(
                    error(Value::Null, PARSE_ERROR, format!("parse error: {e}")),
                    "<parse_error>".to_owned(),
                    None,
                    None,
                    false,
                    details,
                    Vec::new(),
                    output,
                )
            }
        }
    }

    /// Share timed JSON-RPC handling and return `(reply_value, ok)`.
    #[cfg(not(target_arch = "wasm32"))]
    fn handle_message_timed(&mut self, msg: Value, remap_error: Option<&'static str>, details: &mut PhaseDetails) -> Option<(Value, bool)> {
        let dispatch_start = Instant::now();
        let Value::Object(o) = &msg else {
            details.check_args_ns = details.check_args_ns.saturating_add(elapsed_ns(dispatch_start));
            return Some((error(Value::Null, INVALID_REQUEST, "message must be an object"), false));
        };
        let id = o.get("id").cloned();
        let Some(method) = o.get("method").and_then(Value::as_str) else {
            if o.contains_key("result") || o.contains_key("error") {
                return None;
            }
            details.check_args_ns = details.check_args_ns.saturating_add(elapsed_ns(dispatch_start));
            return Some((error(id.unwrap_or(Value::Null), INVALID_REQUEST, "missing `method`"), false));
        };
        let params = o.get("params").cloned().unwrap_or(Value::Null);
        let Some(id) = id else {
            if method == "notifications/initialized" {
                self.initialized = true;
            }
            return None;
        };
        details.check_args_ns = details.check_args_ns.saturating_add(elapsed_ns(dispatch_start));
        self.select_flag(&id);
        Some(match self.request_timed(method, &params, remap_error, details) {
            Ok((r, ok)) => {
                let wrap_start = Instant::now();
                let value = response(id, r);
                details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(wrap_start));
                (value, ok)
            }
            Err((code, m)) => {
                let wrap_start = Instant::now();
                let value = error(id, code, m);
                details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(wrap_start));
                (value, false)
            }
        })
    }

    /// Answer one JSON-RPC method while attributing dispatch, backend execution and response
    /// preparation into `details`. Returns `(result_value, ok)` where `ok` is `false` for tool errors.
    #[cfg(not(target_arch = "wasm32"))]
    fn request_timed(
        &mut self,
        method: &str,
        params: &Value,
        remap_error: Option<&'static str>,
        details: &mut PhaseDetails,
    ) -> Result<(Value, bool), (i64, String)> {
        match method {
            "initialize" => {
                let started = Instant::now();
                let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSION);
                let version = if SUPPORTED_VERSIONS.contains(&asked) { asked } else { PROTOCOL_VERSION };
                let value = json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}, "resources": {"listChanged": false}},
                    "serverInfo": {"name": "pcbcraft", "title": "PCBCraft", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": format!("{INSTRUCTIONS} Backend: {}.", self.backend.describe()),
                });
                details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(started));
                Ok((value, true))
            }
            "ping" => {
                let started = Instant::now();
                let value = json!({});
                details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(started));
                Ok((value, true))
            }
            "tools/list" => {
                let started = Instant::now();
                let value = json!({"tools": self.listed_tools()});
                details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(started));
                Ok((value, true))
            }
            "tools/call" => {
                let dispatch_start = Instant::now();
                let Some(name) = params.get("name").and_then(Value::as_str) else {
                    details.check_args_ns = details.check_args_ns.saturating_add(elapsed_ns(dispatch_start));
                    return Err((INVALID_PARAMS, "missing tool `name`".to_string()));
                };
                let args = match params.get("arguments") {
                    None | Some(Value::Null) => json!({}),
                    Some(a) => a.clone(),
                };
                if let Err(e) = check_arguments(name, &args) {
                    details.check_args_ns = details.check_args_ns.saturating_add(elapsed_ns(dispatch_start));
                    return Err((INVALID_PARAMS, e));
                }
                details.check_args_ns = details.check_args_ns.saturating_add(elapsed_ns(dispatch_start));
                if let Some(message) = remap_error {
                    let format_start = Instant::now();
                    let value = failure(&Failure::new(ErrorCode::InvalidParams, message));
                    details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(format_start));
                    return Ok((value, false));
                }
                let result = call_tool_with_cancel(self.backend.as_mut(), name, &args, Some(&mut *details), self.current_flag.take());
                let ok = result.get("isError").and_then(Value::as_bool) != Some(true);
                Ok((result, ok))
            }
            "resources/list" => {
                let started = Instant::now();
                let value = resource_list();
                details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(started));
                Ok((value, true))
            }
            "resources/templates/list" => {
                let started = Instant::now();
                let value = json!({"resourceTemplates": []});
                details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(started));
                Ok((value, true))
            }
            "prompts/list" => {
                let started = Instant::now();
                let value = json!({"prompts": []});
                details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(started));
                Ok((value, true))
            }
            "resources/read" => {
                let dispatch_start = Instant::now();
                let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
                if let Some(value) = document_contents(uri) {
                    details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(dispatch_start));
                    return Ok((value, true));
                }
                let backend_method = match uri {
                    "pcbcraft://project" => "project.inspect",
                    "pcbcraft://commands" => "engine.commands",
                    _ => {
                        details.check_args_ns = details.check_args_ns.saturating_add(elapsed_ns(dispatch_start));
                        return Err((RESOURCE_NOT_FOUND, format!("unknown resource `{uri}`")));
                    }
                };
                details.check_args_ns = details.check_args_ns.saturating_add(elapsed_ns(dispatch_start));
                let backend_start = Instant::now();
                let res = self.backend.call(backend_method, json!({}));
                let fallback_ns = elapsed_ns(backend_start);
                if let Some(backend_details) = self.backend.take_timing() {
                    details.add_assign(backend_details);
                } else {
                    details.execute_ns = details.execute_ns.saturating_add(fallback_ns);
                }
                let v = res.map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
                let format_start = Instant::now();
                let value = json!({"contents": [{"uri": uri, "mimeType": "application/json", "text": v.to_string()}]});
                details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(format_start));
                Ok((value, true))
            }
            _ => Err((METHOD_NOT_FOUND, format!("method `{method}` not found"))),
        }
    }

    /// Tools advertised by `tools/list`: the shared base tools plus `engine.execute_batch`
    /// when the serving backend supports ordered batches.
    fn listed_tools(&self) -> Vec<Value> {
        let mut tools = tool_definitions();
        if self.backend.supports_execute_batch() {
            tools.push(batch_tool_definition());
        }
        tools
    }
}

/// List the live resources and the Markdown built into this server.
fn resource_list() -> Value {
    let mut resources = vec![
        json!({"uri": "pcbcraft://project", "name": "Open project", "description": "The project's state", "mimeType": "application/json"}),
        json!({"uri": "pcbcraft://commands", "name": "Command catalog", "description": "Every command with its parameters", "mimeType": "application/json"}),
        json!({"uri": WORKFLOW_GUIDE_URI, "name": "Schematic to PCB guide", "description": "The usual commands for each step of a small design, and the describe_commands calls that fetch them", "mimeType": "text/markdown"}),
    ];
    resources.extend(crate::skills::listing());
    json!({"resources":resources})
}

/// Serve local Markdown without consulting a headless session or live editor.
fn document_contents(uri: &str) -> Option<Value> {
    let text = if uri == WORKFLOW_GUIDE_URI { workflow_guide() } else { crate::skills::resource(uri)?.to_owned() };
    Some(json!({"contents": [{"uri": uri, "mimeType": "text/markdown", "text": text}]}))
}

/// Inspect raw wire JSON for duplicate remap or electrical intent keys.
#[cfg(not(target_arch = "wasm32"))]
fn raw_duplicate_error(msg: &Value, raw: &str) -> Option<&'static str> {
    if has_raw_remap_item(msg) {
        raw_remap_duplicate(raw)
    } else if has_raw_intent_edit(msg) {
        raw_intent_duplicate(raw)
    } else {
        None
    }
}

/// Extract `(method, tool, command)` labels from a decoded JSON-RPC request for timing logs.
#[cfg(not(target_arch = "wasm32"))]
fn call_labels(msg: &Value) -> (String, Option<String>, Option<String>) {
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("<invalid>").to_owned();
    if method == "tools/call" {
        let params = &msg["params"];
        let tool = params.get("name").and_then(Value::as_str).map(str::to_owned);
        let command = params.get("arguments").and_then(|args| args.get("command")).and_then(Value::as_str).map(str::to_owned);
        return (method, tool, command);
    }
    if method == "resources/read" {
        let uri = msg["params"].get("uri").and_then(Value::as_str).map(str::to_owned);
        return (method, None, uri);
    }
    (method, None, None)
}

/// Adapter so `write_frame` can write through a `&mut dyn Write`.
#[cfg(not(target_arch = "wasm32"))]
struct WriteRef<'a>(&'a mut dyn Write);

#[cfg(not(target_arch = "wasm32"))]
impl Write for WriteRef<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}
