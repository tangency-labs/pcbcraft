//! The live editor's MCP adapter. Document commands run on the editor's own session, sharing
//! its undo history; window commands run through the editor's own handlers.

use std::io;
#[cfg(not(target_arch = "wasm32"))]
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(not(target_arch = "wasm32"))]
use craft_control::loopback::{AUTH_LIMIT, Connection, Token};
use pcbcraft_engine::{
    CommandError, Session,
    command_api::{self, COMMAND_API_VERSION, DEPRECATIONS, catalog_revision},
    error_codes::ErrorCode,
    library::sources::{APPLY_ADOPTION, AVAILABLE_REVISIONS, PREVIEW_ADOPTION},
};
use serde_json::{Value, json};

use crate::{
    Failure,
    backend::{api_metadata, call_session, command_id, describe_engine_commands, execute_warnings, headless_only_refusal, is_window_command},
};
#[cfg(not(target_arch = "wasm32"))]
use crate::{
    backend::{Backend, Catalog, call_session_timed, legacy_api_metadata},
    timing::{EditorTiming, PhaseDetails, TIMING_ENVELOPE_OVERHEAD, WIRE_TIMING_KEY, elapsed_ns},
};

/// Environment variable used by the desktop configuration and the MCP CLI.
pub const TOKEN_ENV: &str = "PCBCRAFT_CONTROL_TOKEN";
/// The longest reply wait [`Remote::with_wait`] allows.
#[cfg(not(target_arch = "wasm32"))]
pub const MAX_WAIT: Duration = Duration::from_secs(900);
/// Bound credential file reads before parsing.
#[cfg(not(target_arch = "wasm32"))]
const MAX_CREDENTIAL_FILE: u64 = 4096;

#[cfg(not(target_arch = "wasm32"))]
const TIMEOUT: Duration = Duration::from_secs(5);
const VERSIONED_EXECUTE: &str = "engine.execute_versioned";

#[cfg(not(target_arch = "wasm32"))]
pub mod setup_upload;

/// Existing live JSON success-frame bound, including the result wrapper and excluding LF.
/// Hosts may preflight the same transport contract before publishing transient review authority.
pub const MAX_REPLY_BYTES: usize = 16 << 20;

/// Check the complete success frame against the receiving client's existing byte limit.
/// Serialization stops at the limit without retaining a second encoded copy. This bounds
/// transport bytes, not the memory or work used to prepare the supplied inspection value.
pub fn check_reply_size(result: &Value) -> Result<(), String> {
    check_reply_size_within(result, MAX_REPLY_BYTES, 0)
}

/// Check the complete live reply frame for a prepared package completion against `MAX_REPLY_BYTES`,
/// returning `cap_exceeded` before publication or before sending an oversized dry run.
pub fn check_package_completion_reply_size(request: &Value, report: &Value, effectful: bool) -> Result<(), Failure> {
    check_package_completion_reply_size_limit(request, report, effectful, MAX_REPLY_BYTES)
}

/// Same as [`check_package_completion_reply_size`] with an explicit byte budget, counting both
/// the `{"result":...}` envelope and any deprecation `warnings` emitted by [`success_reply`].
pub fn check_package_completion_reply_size_limit(request: &Value, report: &Value, effectful: bool, max_bytes: usize) -> Result<(), Failure> {
    check_execute_reply_size(request, report, max_bytes).map_err(|_| {
        let message = if effectful {
            "Package completion reply exceeds the 16 MiB live reply limit; no edit was applied. Run with sheet scope or in a headless session."
        } else {
            "Package completion preview exceeds the 16 MiB live reply limit; no edit was applied. Run with sheet scope or in a headless session."
        };
        Failure::new(ErrorCode::CapExceeded, message)
    })
}

/// Measure the prepared library report, including transport deprecation warnings and any extra
/// editor warnings (such as `model_not_embedded` notices), before installing a review or changing
/// the project.
pub fn check_library_adoption_reply_size(request: &Value, report: &Value, extra_warnings: &[Value], max_bytes: usize) -> Result<(), Failure> {
    check_execute_reply_size_with_warnings(request, report, extra_warnings, max_bytes).map_err(|_| {
        Failure::new(
            ErrorCode::CapExceeded,
            "Library adoption report exceeds the 16 MiB live reply limit; use fewer instances or a headless session.",
        )
    })
}

/// Count the serialized result, envelope and warnings before sending a large read-only
/// report. Keep the transport limit out of desktop file saves and headless commands.
fn check_report_reply_size(id: &str, request: &Value, reply: &Value, max_bytes: usize) -> Result<(), Failure> {
    let guidance = match id {
        pcbcraft_engine::PLACE_FOOTPRINT_ARRAY if reply["dry_run"] == true => {
            "The footprint array preview exceeds the 16 MiB live reply limit; no edit was applied. Select fewer footprints or reduce the array size."
        }
        pcbcraft_engine::part_groups::FIND_GROUP_CANDIDATES => {
            "Part-group candidate preview exceeds the live reply limit; use a narrower field value pattern."
        }
        pcbcraft_engine::board::fill::INSPECT_FILL => {
            "The zone fill inspection exceeds the 16 MiB live reply limit. Lower `max_points`, or narrow the query with `zones` or `region`."
        }
        pcbcraft_engine::board::idf::EXPORT_IDF => {
            "The IDF export exceeds the 16 MiB live reply limit. Save the project and run pcb.export_idf in a headless session."
        }
        pcbcraft_engine::easyeda_export::EXPORT_SCHEMATIC => {
            "EasyEDA Pro schematic export reply exceeds the 16 MiB live reply limit. Save the project and run schematic.export_easyeda_pro in a headless session."
        }
        pcbcraft_engine::schematic_pdf::EXPORT_PDF => {
            "The schematic PDF exceeds the 16 MiB live reply limit. Export one sheet at a time with `sheet` or use the desktop export dialog."
        }
        pcbcraft_engine::board::impedance::SOLVE_ROUTED_NET => {
            "The routed-net impedance report exceeds the 16 MiB live reply limit. Lower `limit` and page with `offset`."
        }
        pcbcraft_engine::EXPORT_TEST_POINT_PLOT => {
            "The test-point plot PDF exceeds the 16 MiB live reply limit. Use Plot Test Points in the desktop editor or run pcb.export_test_point_plot in a headless session."
        }
        _ => return Ok(()),
    };
    check_execute_reply_size(request, reply, max_bytes).map_err(|_| Failure::new(ErrorCode::CapExceeded, guidance))
}

/// Count the complete command reply, including transport warnings.
fn check_execute_reply_size(request: &Value, report: &Value, max_bytes: usize) -> Result<(), String> {
    check_execute_reply_size_with_warnings(request, report, &[], max_bytes)
}

/// Count the complete command reply, including transport deprecation warnings and any extra
/// editor warnings attached before serialization.
fn check_execute_reply_size_with_warnings(request: &Value, report: &Value, extra_warnings: &[Value], max_bytes: usize) -> Result<(), String> {
    let mut warnings = if request["method"] == "engine.execute" { execute_warnings(&request["params"], DEPRECATIONS) } else { Vec::new() };
    warnings.extend_from_slice(extra_warnings);
    let warnings_overhead =
        if warnings.is_empty() { 0 } else { b",\"warnings\":".len() + serde_json::to_vec(&warnings).map_or(0, |encoded| encoded.len()) };
    check_reply_size_within(report, max_bytes, warnings_overhead)
}

fn check_reply_size_within(result: &Value, max_bytes: usize, extra_overhead: usize) -> Result<(), String> {
    struct Budget(usize);
    impl std::io::Write for Budget {
        /// Count each encoded chunk, refusing before it crosses the remaining byte budget.
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > self.0 {
                return Err(std::io::Error::other("live reply byte limit exceeded"));
            }
            self.0 -= bytes.len();
            Ok(bytes.len())
        }
        /// Counting has no buffered output to flush.
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    // Request::answer wraps the result; craft_control::read_frame excludes the framing newline.
    let overhead = b"{\"result\":}".len().saturating_add(extra_overhead);
    let Some(limit) = max_bytes.checked_sub(overhead) else {
        return Err("Live editor reply exceeds the reply byte limit".to_owned());
    };
    let mut budget = Budget(limit);
    serde_json::to_writer(&mut budget, result).map_err(|error| format!("Live editor reply exceeds the reply byte limit: {error}"))
}

/// MCP backend for an explicitly selected local desktop editor.
#[cfg(not(target_arch = "wasm32"))]
pub struct Remote {
    port: u16,
    token: Token,
    wait: Duration,
    timing_enabled: bool,
    last_timing: Option<PhaseDetails>,
    /// The editor's catalog as last discovered, revalidated by revision before every use.
    catalog: CatalogCache,
    /// The desktop connection file this bridge follows, read again before every request.
    connection_file: Option<PathBuf>,
    /// The connection file named a new editor session that has not been inspected yet.
    session_changed: bool,
}

/// A discovered live catalog and the session scope it was read under.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
struct CachedCatalog {
    catalog: Arc<Catalog>,
    scope: Option<pcbcraft_engine::SessionScope>,
}

/// The live bridge's catalog cache: at most one catalog, for one session scope, revalidated with
/// the editor by `catalog_revision` before every use.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Default)]
pub(crate) struct CatalogCache {
    entry: Option<CachedCatalog>,
}

#[cfg(not(target_arch = "wasm32"))]
impl CatalogCache {
    /// The catalog for `scope`. `discover` sends `engine.commands` with the given params and
    /// returns the editor's whole reply. A cached catalog read under the same scope is offered as
    /// `if_none_match` and reused only when the editor answers unchanged for exactly its revision;
    /// a catalog read under another scope is dropped unoffered. A whole catalog in the reply (a new
    /// revision, or an older editor that ignores `if_none_match`) replaces the cache, and an
    /// unchanged answer for any other revision triggers one whole discovery. The entry is taken out
    /// before the request, so a failed or lost request (the connection changed or dropped) leaves
    /// nothing cached.
    pub(crate) fn get(
        &mut self,
        scope: Option<pcbcraft_engine::SessionScope>,
        mut discover: impl FnMut(Value) -> Result<Value, Failure>,
    ) -> Result<Arc<Catalog>, Failure> {
        let known = self.entry.take().filter(|cached| cached.scope == scope).map(|cached| cached.catalog);
        let params = known.as_ref().map_or_else(|| json!({}), |known| json!({IF_NONE_MATCH: known.revision()}));
        let mut reply = discover(params)?;
        let result = reply["result"].take();
        let catalog = match known {
            Some(known) if result["unchanged"] == true && result["catalog_revision"] == known.revision() => known,
            _ if result.is_array() => Arc::new(Catalog::new(result, discovery_metadata(&mut reply))),
            // Unchanged for a revision this cache does not hold: discover the whole catalog.
            _ => {
                let mut reply = discover(json!({}))?;
                let metadata = discovery_metadata(&mut reply);
                Arc::new(Catalog::new(reply["result"].take(), metadata))
            }
        };
        self.entry = Some(CachedCatalog { catalog: Arc::clone(&catalog), scope });
        Ok(catalog)
    }
}

/// The `engine.commands` parameter naming the catalog revision a client already holds. An editor
/// that still describes that revision answers [`unchanged_catalog`] instead of the catalog; an
/// older editor ignores it and answers the whole catalog, as it always has.
pub const IF_NONE_MATCH: &str = "if_none_match";

/// The `engine.commands` result when the client's `if_none_match` is the current revision.
pub fn unchanged_catalog(revision: &str) -> Value {
    json!({"unchanged": true, "catalog_revision": revision})
}

/// The catalog an open editor publishes: every engine command except the headless-only ones,
/// then `window_commands`, each with its deprecations marked. `engine.commands` answers this list,
/// and an [`Editor::catalog_revision`] must be its [`catalog_revision`].
pub fn live_catalog(window_commands: Vec<Value>) -> Vec<Value> {
    let mut commands = describe_engine_commands(DEPRECATIONS);
    commands.retain(|command| !command["id"].as_str().is_some_and(pcbcraft_engine::headless_only));
    commands.extend(window_commands.into_iter().map(|mut command| {
        command_api::mark_deprecations(&mut command, DEPRECATIONS);
        command
    }));
    commands
}

/// Read discovery metadata beside an `engine.commands` result. An old endpoint keeps the
/// previous metadata, so the bridge never promises version checks or warnings it cannot provide.
#[cfg(not(target_arch = "wasm32"))]
fn discovery_metadata(reply: &mut Value) -> Value {
    let metadata = reply["command_api"].take();
    if metadata["command_api_version"].as_u64().is_some_and(|version| version > 0) && metadata["capabilities"].is_array() {
        metadata
    } else {
        legacy_api_metadata()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Remote {
    /// Validate the copied credential. Connections are opened only when tools make requests.
    pub fn new(port: u16, token: &str) -> Result<Self, String> {
        if port == 0 {
            return Err("the editor port must be nonzero".to_owned());
        }
        Ok(Self {
            port,
            token: Token::parse(token).map_err(|error| error.to_string())?,
            wait: TIMEOUT,
            timing_enabled: false,
            last_timing: None,
            catalog: CatalogCache::default(),
            connection_file: None,
            session_changed: false,
        })
    }

    /// Read the credential from a token file the editor wrote (the in-app chat's bridge), so it
    /// never passes through the agent that starts this server.
    pub fn from_token_file(port: u16, path: &Path) -> Result<Self, String> {
        Self::new(port, read_credential_file(path, "token")?.trim())
    }

    /// Read a desktop launch's port and credential together, and keep following the file: before
    /// every request it is read again, so the bridge outlives the editor and reaches its next
    /// launch. Invalid descriptor errors deliberately omit input content, which may include the
    /// credential.
    pub fn from_connection_file(path: &Path) -> Result<Self, String> {
        let (port, token) = read_connection_file(path)?;
        let mut remote = Self::new(port, token.secret())?;
        remote.connection_file = Some(path.to_owned());
        Ok(remote)
    }

    /// Follow the connection file before a request. A missing or unreadable file means no editor
    /// answers: the request is refused as `unavailable` and nothing is sent. A file that names
    /// another port or credential is a new editor session: the bridge switches to it, drops the
    /// cached catalog and refuses everything but reads that replace no pending review with
    /// `stale_revision` until `project.inspect` or `editor.inspect` succeeds, because the client's view of the old session
    /// no longer holds. That refusal carries `session_changed` in its details and no
    /// `current_revision`: a revision of the old session means nothing in the new one. Returns
    /// whether this call switched sessions. A bridge started with an explicit port never changes
    /// its target.
    fn follow_connection_file(&mut self, method: &str, params: &Value) -> Result<bool, Failure> {
        let Some(path) = &self.connection_file else {
            return Ok(false);
        };
        let (port, token) = match path.try_exists() {
            Ok(false) => {
                return Err(Failure::new(
                    ErrorCode::Unavailable,
                    "The PCBCraft editor is unavailable: no editor session is open. This bridge reconnects when PCBCraft starts again with the same connection file.",
                ));
            }
            _ => read_connection_file(path)
                .map_err(|error| Failure::new(ErrorCode::Unavailable, format!("The PCBCraft editor is unavailable: {error}")))?,
        };
        let switched = port != self.port || token.secret() != self.token.secret();
        if switched {
            self.port = port;
            self.token = token;
            self.catalog = CatalogCache::default();
            self.session_changed = true;
        }
        if self.session_changed && !reads_only(method, params) {
            return Err(Failure::new(
                ErrorCode::StaleRevision,
                "The PCBCraft editor session changed: the editor was restarted or reopened. Call `inspect_project` or `inspect_editor` before editing; an edit that was interrupted is not repeated.",
            )
            .with_details(serde_json::Map::from_iter([("session_changed".to_owned(), Value::Bool(true))])));
        }
        Ok(switched)
    }

    /// Wait up to `seconds` (at least the default five, at most [`MAX_WAIT`]) for each reply, for
    /// an editor endpoint that holds requests until the person approves them.
    pub fn with_wait(mut self, seconds: u64) -> Self {
        self.wait = Duration::from_secs(seconds).clamp(TIMEOUT, MAX_WAIT);
        self
    }

    /// Follow the connection file, then send one request. A successful project or editor
    /// inspection is what lets edits reach a new editor session. A catalog revision held from the
    /// earlier session is not offered to a new one, so its first discovery answers the whole
    /// catalog with that session's own metadata.
    fn request(&mut self, method: &str, mut params: Value) -> Result<Value, Failure> {
        match self.follow_connection_file(method, &params) {
            Ok(switched) => {
                if switched
                    && method == "engine.commands"
                    && let Some(params) = params.as_object_mut()
                {
                    params.remove(IF_NONE_MATCH);
                }
            }
            Err(failure) => {
                if self.timing_enabled {
                    self.last_timing = Some(PhaseDetails::default());
                }
                return Err(failure);
            }
        }
        let reply = if self.timing_enabled { self.request_timed(method, params) } else { self.send(method, params) };
        if reply.is_ok() && matches!(method, "project.inspect" | "editor.inspect") {
            self.session_changed = false;
        }
        reply
    }

    /// Open one authenticated connection per call. Never retry a call after a lost reply.
    /// A connect or send failure reports `connection_failed`; a lost or unreadable reply
    /// reports `no_reply`. Either can follow a delivered request, so inspect before retrying.
    fn send(&mut self, method: &str, params: Value) -> Result<Value, Failure> {
        // An older editor ignores new fields on engine.execute. It refuses this distinct
        // method instead, so a pinned edit never runs without a version check.
        let method = if method == "engine.execute" && !params["version"].is_null() { VERSIONED_EXECUTE } else { method };
        let request = json!({"method": method, "params": params});
        let (first, upload) = match setup_upload::payload(&request, self.token.secret().len())? {
            Some((header, bytes)) => (header, Some(bytes)),
            None => (request, None),
        };
        let mut peer = Connection::connect(self.port, &self.token, first, self.wait).map_err(|error| {
            Failure::new(ErrorCode::ConnectionFailed, format!("Could not send request to the PCBCraft editor on port {}: {error}", self.port))
        })?;
        if let Some(bytes) = upload {
            setup_upload::send_body(&mut peer, &bytes)?;
        }
        const LOST_REPLY: &str = "No reply from the PCBCraft editor. Check the connection and inspect the project before retrying an edit.";
        let reply = peer
            .receive(MAX_REPLY_BYTES)
            .map_err(|error| Failure::new(ErrorCode::NoReply, format!("{LOST_REPLY} ({error})")))?
            .ok_or_else(|| Failure::new(ErrorCode::NoReply, LOST_REPLY))?;
        match (reply.get("result"), reply.get("error").and_then(Value::as_str)) {
            (Some(_), None) => Ok(reply),
            (None, Some(error)) => Err(Failure::from_reply(&reply, error)),
            _ => Err(Failure::new(ErrorCode::NoReply, "Invalid reply from the PCBCraft editor")),
        }
    }

    /// Like [`Self::request`], asking the live editor for inline phase timings and recording
    /// loopback transport and editor durations into [`Self::last_timing`].
    fn request_timed(&mut self, method: &str, params: Value) -> Result<Value, Failure> {
        self.last_timing = None;
        let mut details = PhaseDetails::default();
        let method = if method == "engine.execute" && !params["version"].is_null() { VERSIONED_EXECUTE } else { method };
        let request = json!({"method": method, "params": params});
        // Choose between the single frame and the Board Setup upload exactly as the untimed
        // path does: the timing flag never moves the upload threshold or its refusals.
        let (mut first, upload) = match setup_upload::payload(&request, self.token.secret().len()) {
            Ok(Some((header, bytes))) => (header, Some(bytes)),
            Ok(None) => (request, None),
            Err(error) => {
                self.last_timing = Some(details);
                return Err(error);
            }
        };
        let upload = match upload {
            // The upload header stays the exact two-member header older editors require; the
            // opt-in flag rides in the body when it still fits the body limit.
            Some(bytes) => Some(setup_upload::with_timing_flag(&mut first, bytes)),
            None => {
                // Attach the timing opt-in flag only when it fits the authenticated first-frame budget.
                let estimated_len = serde_json::to_vec(&first).map_or(AUTH_LIMIT, |encoded| encoded.len());
                let auth_budget = estimated_len
                    .saturating_add(b",\"token\":\"\"".len())
                    .saturating_add(self.token.secret().len())
                    .saturating_add(TIMING_FLAG_BYTES);
                if auth_budget <= AUTH_LIMIT
                    && let Some(fields) = first.as_object_mut()
                {
                    fields.insert(WIRE_TIMING_KEY.to_owned(), Value::Bool(true));
                }
                None
            }
        };
        let mut peer = match Connection::connect_timed(self.port, &self.token, first, self.wait) {
            Ok((peer, connect)) => {
                details.connect_ns = details.connect_ns.saturating_add(connect.connect_ns);
                details.send_ns = details.send_ns.saturating_add(connect.serialize_ns).saturating_add(connect.send_ns);
                peer
            }
            Err(error) => {
                self.last_timing = Some(details);
                return Err(Failure::new(
                    ErrorCode::ConnectionFailed,
                    format!("Could not send request to the PCBCraft editor on port {}: {error}", self.port),
                ));
            }
        };
        if let Some(bytes) = upload {
            match setup_upload::send_body_timed(&mut peer, &bytes) {
                Ok((ack_wait_ns, send_ns)) => {
                    details.authenticate_ns = details.authenticate_ns.saturating_add(ack_wait_ns);
                    details.send_ns = details.send_ns.saturating_add(send_ns);
                }
                Err(error) => {
                    self.last_timing = Some(details);
                    return Err(error);
                }
            }
        }
        const LOST_REPLY: &str = "No reply from the PCBCraft editor. Check the connection and inspect the project before retrying an edit.";
        let (reply, recv_timing) = match peer.receive_timed(MAX_REPLY_BYTES.saturating_add(TIMING_ENVELOPE_OVERHEAD)) {
            Ok((Some(reply), timing)) => (reply, timing),
            Ok((None, timing)) => {
                details.receive_ns = details.receive_ns.saturating_add(timing.read_ns).saturating_add(timing.parse_ns);
                self.last_timing = Some(details);
                return Err(Failure::new(ErrorCode::NoReply, LOST_REPLY));
            }
            Err(error) => {
                self.last_timing = Some(details);
                return Err(Failure::new(ErrorCode::NoReply, format!("{LOST_REPLY} ({error})")));
            }
        };
        let mut reply = reply;
        let check_start = Instant::now();
        let wire_timing = reply.as_object_mut().and_then(|fields| fields.remove(WIRE_TIMING_KEY));
        // The untimed client refuses any frame over MAX_REPLY_BYTES. Apply the same limit to
        // the frame the editor would have sent without the timing member it added.
        let has_other_members = reply.as_object().is_some_and(|fields| !fields.is_empty());
        let timing_member = wire_timing.as_ref().map_or(0, |value| timing_member_bytes(value, has_other_members));
        let oversized = recv_timing.bytes.saturating_sub(timing_member) > MAX_REPLY_BYTES;
        details.reply_size_check_ns = details.reply_size_check_ns.saturating_add(elapsed_ns(check_start));
        if oversized {
            details.receive_ns = details.receive_ns.saturating_add(recv_timing.read_ns).saturating_add(recv_timing.parse_ns);
            self.last_timing = Some(details);
            return Err(Failure::new(ErrorCode::NoReply, format!("{LOST_REPLY} (control frame is too large)")));
        }
        let editor_timing = wire_timing.and_then(|value| serde_json::from_value::<EditorTiming>(value).ok());
        match editor_timing {
            Some(editor_timing) => editor_timing.merge_into_live(&mut details, recv_timing.read_ns, recv_timing.parse_ns),
            None => {
                details.receive_ns = details.receive_ns.saturating_add(recv_timing.read_ns).saturating_add(recv_timing.parse_ns);
            }
        }
        self.last_timing = Some(details);
        match (reply.get("result"), reply.get("error").and_then(Value::as_str)) {
            (Some(_), None) => Ok(reply),
            (None, Some(error)) => Err(Failure::from_reply(&reply, error)),
            _ => Err(Failure::new(ErrorCode::NoReply, "Invalid reply from the PCBCraft editor")),
        }
    }
}

/// Bytes the `,"_timing":true` opt-in member adds to a serialized request object.
#[cfg(not(target_arch = "wasm32"))]
const TIMING_FLAG_BYTES: usize = b",\"_timing\":true".len();

/// Bytes the editor's `"_timing":{...}` member added to a compact reply frame: its key, its
/// value as re-encoded here and the separating comma when the reply has other members.
/// Re-encoding a value decoded from compact serde_json output gives the same length, and never a
/// longer one, so the stripped size is never underestimated.
#[cfg(not(target_arch = "wasm32"))]
fn timing_member_bytes(value: &Value, has_other_members: bool) -> usize {
    let value_bytes = serde_json::to_vec(value).map_or(0, |encoded| encoded.len());
    b"\"_timing\":".len().saturating_add(value_bytes).saturating_add(usize::from(has_other_members))
}

/// Encode a successful inspected edit, an array apply with its own potentially large report, or an
/// inspected STEP window command carrying a compact `step_reference` payload (`app.preview_step`
/// or `app.inspect_step`). The socket worker uses the resulting bytes directly, so a normal reply
/// is serialized once. Takes the response when returning Some, leaving other replies untouched.
/// Command-specific pre-publication refusals and standalone reads stay on their own paths.
#[cfg(not(target_arch = "wasm32"))]
pub fn inspected_edit_frame(method: &str, command: Option<&str>, response: &mut Value) -> Option<io::Result<Vec<u8>>> {
    let id = command?;
    let result = response.get("result")?;
    if method != "engine.execute" || !result["revision"].is_u64() {
        return None;
    }
    if matches!(id, "app.preview_step" | "app.inspect_step") && result["step_reference"].is_object() {
        return Some(encode_window_ack_frame(response.take(), MAX_REPLY_BYTES));
    }
    if (id != pcbcraft_engine::PLACE_FOOTPRINT_ARRAY && (result.get("project").is_none() || result.get("footprint_catalog").is_none()))
        || result["dry_run"] == true
        || pcbcraft_engine::is_read_command(id)
        || is_window_command(id)
    {
        return None;
    }
    Some(encode_edit_frame(response.take(), MAX_REPLY_BYTES))
}

/// Keep a STEP window command's compact `step_reference` payload inside the live wire budget if
/// full editor inspection exceeds `limit`, so `app.preview_step` and `app.inspect_step` are never
/// answered with `no_reply`.
#[cfg(not(target_arch = "wasm32"))]
fn encode_window_ack_frame(mut response: Value, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(&response)?;
    if bytes.len() <= limit {
        return Ok(bytes);
    }
    let extra = response.get(WIRE_TIMING_KEY).map_or(0, |timing| timing_member_bytes(timing, true)).min(TIMING_ENVELOPE_OVERHEAD);
    let budget = limit.saturating_add(extra);
    if bytes.len() <= budget {
        return Ok(bytes);
    }
    let had_inspection = response["result"].as_object().is_some_and(|fields| fields.keys().any(|key| key != "revision" && key != "step_reference"));
    let revision = response["result"]["revision"].take();
    let step_reference = response["result"]["step_reference"].take();
    let mut compact = json!({"revision": revision, "step_reference": step_reference});
    if had_inspection {
        compact["inspection_omitted"] = true.into();
    }
    response["result"] = compact;
    bytes.clear();
    serde_json::to_writer(&mut bytes, &response)?;
    if bytes.len() > budget
        && let Some(envelope) = response.as_object_mut()
        && envelope.remove("warnings").is_some()
    {
        response["result"]["warnings_omitted"] = true.into();
        bytes.clear();
        serde_json::to_writer(&mut bytes, &response)?;
    }
    Ok(bytes)
}

/// Budget the final envelope, including escaped strings and all warnings. As in
/// Remote::request_timed, only the opt-in timing member has a separate allowance.
#[cfg(not(target_arch = "wasm32"))]
fn encode_edit_frame(mut response: Value, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(&response)?;
    if bytes.len() <= limit {
        return Ok(bytes);
    }
    let extra = response.get(WIRE_TIMING_KEY).map_or(0, |timing| timing_member_bytes(timing, true)).min(TIMING_ENVELOPE_OVERHEAD);
    let budget = limit.saturating_add(extra);
    if bytes.len() <= budget {
        return Ok(bytes);
    }
    // Remove only Session::inspect's fields. Preserve every command's own reports
    // and identifiers without replaying the edit or rebuilding the inspection.
    if let Some(fields) = response["result"].as_object_mut() {
        for key in ["project", "footprint_catalog", "scope", "can_undo", "can_redo", "board_update_preview"] {
            fields.remove(key);
        }
        fields.insert("inspection_omitted".into(), true.into());
    }
    bytes.clear();
    serde_json::to_writer(&mut bytes, &response)?;
    if bytes.len() > budget
        && let Some(envelope) = response.as_object_mut()
        && envelope.remove("warnings").is_some()
    {
        // Prefer the command report to unrelated editor notices if both cannot fit.
        response["result"]["warnings_omitted"] = true.into();
        bytes.clear();
        serde_json::to_writer(&mut bytes, &response)?;
    }
    if bytes.len() > budget {
        // Even the report alone is too large. Never imply the committed edit failed.
        let revision = response["result"]["revision"].take();
        response["result"] = json!({"revision":revision,"inspection_omitted":true,"report_omitted":true});

        bytes.clear();
        serde_json::to_writer(&mut bytes, &response)?;
    }
    Ok(bytes)
}

/// Read a credential file as UTF-8 text for the native credential loaders. At most
/// [`MAX_CREDENTIAL_FILE`] bytes are read before parsing: a larger file is refused as too large,
/// and an unreadable or non-UTF-8 file is refused with the I/O error and its path.
#[cfg(not(target_arch = "wasm32"))]
fn read_credential_file(path: &Path, kind: &str) -> Result<String, String> {
    use std::io::Read;

    let unreadable = |error: io::Error| format!("could not read the {kind} file {}: {error}", path.display());
    let mut text = String::new();
    std::fs::File::open(path).and_then(|file| file.take(MAX_CREDENTIAL_FILE + 1).read_to_string(&mut text)).map_err(unreadable)?;
    if text.len() as u64 > MAX_CREDENTIAL_FILE {
        return Err(format!("{} is too large to be a {kind} file", path.display()));
    }
    Ok(text)
}

/// Read a desktop connection file: the editor's port and credential. A zero port, an invalid
/// credential or any other content is refused without quoting the file, which holds the secret.
#[cfg(not(target_arch = "wasm32"))]
fn read_connection_file(path: &Path) -> Result<(u16, Token), String> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Descriptor<'a> {
        port: u16,
        token: &'a str,
    }

    let text = read_credential_file(path, "connection")?;
    let bad_file = || format!("invalid editor connection file {}", path.display());
    let descriptor: Descriptor<'_> = serde_json::from_str(&text).map_err(|_| bad_file())?;
    if descriptor.port == 0 {
        return Err(bad_file());
    }
    Ok((descriptor.port, Token::parse(descriptor.token).map_err(|_| bad_file())?))
}

/// Whether a request only reads, so it may reach a new editor session before an inspection:
/// catalog discovery, project and editor inspection, the pin and pad lookups, the ticketed design
/// check and engine read commands, except the previews that replace a pending review.
#[cfg(not(target_arch = "wasm32"))]
fn reads_only(method: &str, params: &Value) -> bool {
    match method {
        "engine.commands"
        | "project.inspect"
        | "project.inspect_page"
        | "project.cross_probe"
        | "project.resolve_counterparts"
        | "editor.inspect"
        | crate::design_check::METHOD => true,
        "engine.execute" => {
            params["command"].as_str().is_some_and(|command| pcbcraft_engine::is_read_command(command) && !replaces_pending_review(command))
        }
        _ => false,
    }
}

/// Whether a read command replaces a review proposal the editor session holds for Apply: the
/// Board Setup preview, the IPC-2581 stackup preview, the board update preview, the annotation
/// preview and the library adoption preview. Sent for an earlier session, one of these would
/// displace the proposal a reviewer is about to apply in the new one, so it waits for an
/// inspection like an edit. The Cancel commands stay reads: they need the token of the proposal
/// they cancel, which an earlier session never held.
#[cfg(not(target_arch = "wasm32"))]
fn replaces_pending_review(command: &str) -> bool {
    matches!(
        command,
        pcbcraft_engine::PREVIEW_BOARD_SETUP
            | pcbcraft_engine::PREVIEW_STACKUP_IPC2581
            | pcbcraft_engine::PREVIEW_UPDATE
            | pcbcraft_engine::annotation::PREVIEW
            | PREVIEW_ADOPTION
    )
}

#[cfg(not(target_arch = "wasm32"))]
impl Backend for Remote {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, Failure> {
        self.request(method, params).map(|mut reply| reply["result"].take())
    }

    fn command_catalog(&mut self) -> Result<(Value, Value), Failure> {
        let mut reply = self.request("engine.commands", json!({}))?;
        let metadata = discovery_metadata(&mut reply);
        Ok((reply["result"].take(), metadata))
    }

    /// The editor's catalog, cached by `catalog_revision`. Every use asks the editor whether the
    /// cached revision is still current (`engine.commands` with `if_none_match`); while it is,
    /// the editor sends only [`unchanged_catalog`] and the cached descriptors, index and revision
    /// are reused. A new revision, an older editor that ignores `if_none_match`, a change of
    /// session scope, or any failed or lost request (the connection changed or dropped) replaces
    /// or drops the cache, so a stale descriptor is never served. A timed call records the phases
    /// of every request it sent, also when a revalidation is followed by a whole discovery.
    fn catalog(&mut self) -> Result<Arc<Catalog>, Failure> {
        let scope = self.scope();
        let mut cache = std::mem::take(&mut self.catalog);
        let mut timing: Option<PhaseDetails> = None;
        let catalog = cache.get(scope, |params| {
            let reply = self.request("engine.commands", params);
            if let Some(details) = self.last_timing.take() {
                timing.get_or_insert_default().add_assign(details);
            }
            reply
        });
        self.catalog = cache;
        self.last_timing = timing;
        catalog
    }

    /// A headless-only command is refused here, before a request that may be too large for the
    /// live transport is sent, with the editor's own answer.
    fn execute(&mut self, request: Value) -> Result<(Value, Vec<Value>), Failure> {
        if let Some(id) = request["command"].as_str().filter(|id| pcbcraft_engine::headless_only(id)) {
            if self.timing_enabled {
                self.last_timing = Some(PhaseDetails::default());
            }
            return Err(headless_only_refusal(id));
        }
        let mut reply = self.request("engine.execute", request)?;
        let warnings = reply["warnings"].as_array().into_iter().flatten().filter(|value| value.is_object()).cloned().collect();
        Ok((reply["result"].take(), warnings))
    }

    /// Enable or disable per-phase timing on this live remote backend.
    fn set_timing_enabled(&mut self, enabled: bool) {
        self.timing_enabled = enabled;
        if !enabled {
            self.last_timing = None;
        }
    }

    /// Take and clear the loopback and editor phase timings captured by the last live call.
    fn take_timing(&mut self) -> Option<PhaseDetails> {
        self.last_timing.take()
    }

    /// Name the selected local editor and what its commands reach during MCP initialization.
    fn has_live_editor(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        format!(
            "the open PCBCraft editor on port {}. Project commands share the window's undo history; \
view., window., arrangement., app. and file. commands change its views, windows, arrangements and settings. `inspect_editor` shows them",
            self.port
        )
    }
}

/// What an open editor provides to the live connection. The editor runs on its own thread
/// and owns every policy: which commands may run now, and how window commands act.
pub trait Editor {
    /// Interactive removal retires the addressed board's workers as well as clearing engine
    /// material. Hosts without such work use the ordinary session implementation.
    fn zone_unfill(&mut self, _params: &Value) -> Option<Result<Value, CommandError>> {
        None
    }
    /// An interactive host schedules pouring through its view-owned worker.
    fn zone_refill(&mut self, _params: &Value) -> Option<Result<Value, CommandError>> {
        None
    }
    /// Run opt-in UI automation through the live host, with native input lifecycle ownership.
    /// Implementations without input automation retain an explicit refusal.
    fn ui_command(&mut self, _id: &str, _params: &Value) -> Result<Value, Failure> {
        Err(Failure::new(ErrorCode::Unavailable, "This editor does not support UI input automation"))
    }
    /// Apply any host-owned preference returned by a successful session Undo or Redo.
    fn restore_local_history(&mut self) {}
    /// The [`catalog_revision`] of the [`live_catalog`] of this editor's [`Editor::window_commands`],
    /// when the host knows it without describing every command again (its catalog is fixed for
    /// the process, say). A conditional `engine.commands` then answers an unchanged revision
    /// without rebuilding the catalog. The default `None` describes the catalog to compare.
    fn catalog_revision(&self) -> Option<String> {
        None
    }
    /// The editor's project session, which document commands edit directly.
    fn session(&mut self) -> &mut Session;
    /// Why `command` can't run now (a dialog or file operation, say), or `None` when it can.
    /// A refusal fails with `unavailable`.
    /// Consulted before document and presentation commands. UI input uses the host's separate
    /// automation lifecycle so it can operate ordinary modal controls and focused fields.
    fn refusal(&self, command: &str) -> Option<String>;
    /// The refusal as a failure, so an editor can add machine-readable `details` (what holds the
    /// editor, say). Live dispatch consults this; the default wraps [`Editor::refusal`] as
    /// `unavailable` with no details. An override must refuse exactly when `refusal` does.
    fn refusal_failure(&self, command: &str) -> Option<Failure> {
        self.refusal(command).map(|reason| Failure::new(ErrorCode::Unavailable, reason))
    }
    /// The window commands this editor offers, described like engine commands.
    fn window_commands(&self) -> Vec<Value>;
    /// The editor's windows, views, panels and settings, without project data.
    fn inspect(&self) -> Value;
    /// Run one window command through the handlers the editor's own controls use. A failure
    /// leaves the windows as they were. Editable local preferences may enter runtime history.
    fn run_window_command(&mut self, id: &str, params: &Value) -> Result<(), Failure>;
    /// Run one window command and optionally return compact command-specific acknowledgment fields
    /// (a JSON object merged into both inspected and `inspect: false` replies). Defaults to
    /// [`Editor::run_window_command`] with no extra fields.
    fn run_window_command_result(&mut self, id: &str, params: &Value) -> Result<Option<Value>, Failure> {
        self.run_window_command(id, params).map(|()| None)
    }
}

/// Merge compact command-specific acknowledgment fields onto a window-command reply without
/// disturbing existing inspection or revision fields.
fn merge_window_ack(mut reply: Value, extra: Option<Value>) -> Value {
    if let (Some(target), Some(Value::Object(fields))) = (reply.as_object_mut(), extra) {
        for (key, value) in fields {
            target.insert(key, value);
        }
    }
    reply
}

/// Normalize the fail-closed wire method before the app applies its ordinary execute policies.
///
/// # Errors
/// A guarded wire request without a stated version is invalid.
pub fn normalize_request(request: &mut Value) -> Result<(), Failure> {
    if request["method"] == VERSIONED_EXECUTE {
        if request["params"]["version"].is_null() {
            return Err(Failure::new(ErrorCode::InvalidRequest, "versioned execution requires `version`"));
        }
        request["method"] = "engine.execute".into();
    }
    Ok(())
}

/// Check the version before deferred engine work reaches its parameter or revision checks.
///
/// # Errors
/// Returns a version failure for a known engine command with a malformed or different version.
pub fn check_deferred_version(id: &str, params: &Value) -> Result<(), Failure> {
    if !params["version"].is_null() && pcbcraft_engine::command(id).is_some() {
        command_api::check_version(id, &params["version"], COMMAND_API_VERSION)?;
    }
    Ok(())
}

/// Form the successful live reply; keep existing execution results intact and add warnings only
/// when used. The legacy catalog array is also unchanged; its API metadata travels beside it.
pub fn success_reply(request: &Value, result: Value) -> Value {
    let mut reply = serde_json::Map::with_capacity(2);
    reply.insert("result".into(), result);
    if request["method"] == "engine.execute" {
        let warnings = execute_warnings(&request["params"], DEPRECATIONS);
        if !warnings.is_empty() {
            reply.insert("warnings".into(), Value::Array(warnings));
        }
    } else if request["method"] == "engine.commands" {
        reply.insert("command_api".into(), api_metadata(COMMAND_API_VERSION));
    }
    Value::Object(reply)
}

/// Unknown commands keep the window or UI handler's own refusal.
fn check_window_version(editor: &dyn Editor, id: &str, stated: &Value) -> Result<(), Failure> {
    if !stated.is_null() && editor.window_commands().iter().any(|command| command["id"] == id) {
        command_api::check_version(id, stated, COMMAND_API_VERSION)?;
    }
    Ok(())
}

/// Serve one live request against the open editor, including callers that bypass the MCP CLI.
/// Document/presentation commands obey the editor's refusal; UI automation uses its own input
/// lifecycle and returns query data or a queue ticket. Other window commands answer with editor
/// inspection (or only the unchanged revision when `inspect` is false); document commands answer
/// as in a headless session. A symbol-field or assignment preview that exceeds the live reply
/// limit returns a tool error without applying the edit. Headless-only engine commands are left out
/// of the catalog and refused as unavailable before any other check or work.
pub fn call_editor(editor: &mut dyn Editor, request: &Value) -> Result<Value, Failure> {
    call_editor_with_reply_limit(editor, request, MAX_REPLY_BYTES)
}

/// Prepare the replacement before asking the host for permission to publish it.
fn apply_group_rebind(session: &mut Session, params: &Value, authorize: impl FnOnce() -> Result<(), Failure>) -> Result<u64, Failure> {
    let prepared = session.prepare_group_rebind(&params["params"])?.finish()?;
    authorize()?;
    Ok(session.commit_group_rebind(prepared)?)
}

/// Prepare a bulk class or group assignment, refuse a preview larger than the live reply budget,
/// and ask the host for permission only before an effectful publication. A dry run returns its
/// preview; an edit or no-op returns `None`.
fn apply_assignment_bulk(
    session: &mut Session,
    id: &str,
    params: &Value,
    authorize: impl FnOnce() -> Result<(), Failure>,
    check_preview: impl FnOnce(&Value) -> Result<(), Failure>,
) -> Result<Option<Value>, Failure> {
    if id == pcbcraft_engine::nets::SET_CLASSES_BULK {
        let prepared = session.prepare_net_class_bulk(&params["params"])?.finish()?;
        if let Some(preview) = prepared.preview() {
            check_preview(preview)?;
        }
        if prepared.is_effectful() {
            authorize()?;
        }
        Ok(session.commit_net_class_bulk(prepared)?)
    } else {
        let prepared = session.prepare_part_group_bulk(&params["params"])?.finish()?;
        if let Some(preview) = prepared.preview() {
            check_preview(preview)?;
        }
        if prepared.is_effectful() {
            authorize()?;
        }
        Ok(session.commit_part_group_bulk(prepared)?)
    }
}

/// True for a single class or group assignment `dry_run`, whose preview is bounded by the live
/// reply budget.
fn is_assignment_preview(id: &str, params: &Value) -> bool {
    matches!(id, pcbcraft_engine::nets::SET_CLASSES | pcbcraft_engine::part_groups::SET_GROUPS) && params["params"]["dry_run"].as_bool() == Some(true)
}

/// Dispatch through the same live policy, letting the host authorize effectful package completion,
/// group rebinds, bulk component edits, Board Setup Apply (when editing or clearing a staged preview),
/// Board Setup or IPC-2581 preview publication, and library adoption (including adoption previews) after
/// preparation and reply-size checks. Dry runs, other previews, and no-ops that neither edit the
/// project nor change a staged review do not invoke the supplied authorization.
pub fn call_editor_with_package_commit(
    editor: &mut dyn Editor,
    request: &Value,
    authorize: impl FnOnce() -> Result<(), Failure>,
) -> Result<Value, Failure> {
    call_editor_with_commit_limit(editor, request, MAX_REPLY_BYTES, authorize)
}

/// Dispatch with the receiving transport's framed JSON limit.
pub(crate) fn call_editor_with_reply_limit(editor: &mut dyn Editor, request: &Value, reply_limit: usize) -> Result<Value, Failure> {
    call_editor_with_commit_limit(editor, request, reply_limit, || Ok(()))
}

/// Check an assignment `dry_run` preview against the live reply budget, reporting the exact
/// limit in structured details without mutating the project.
pub fn check_assignment_preview_reply_size_limit(preview: &Value, reply_limit: usize) -> Result<(), Failure> {
    check_reply_size_within(preview, reply_limit, 0).map_err(|_| {
        Failure::new(
            ErrorCode::CapExceeded,
            format!("Assignment preview exceeds the live reply limit of {reply_limit} bytes. Preview fewer targets in each request."),
        )
        .with_details(serde_json::Map::from_iter([("max_reply_bytes".into(), json!(reply_limit))]))
    })
}

/// Bound read-only assignment previews with an explicit byte budget; other commands keep their
/// normal behaviour.
#[cfg(test)]
pub(crate) fn call_editor_with_preview_budget(editor: &mut dyn Editor, request: &Value, max_reply_bytes: usize) -> Result<Value, Failure> {
    call_editor_with_commit_limit(editor, request, max_reply_bytes, || Ok(()))
}

/// Like [`call_editor_with_package_commit`], recording editor-side dispatch checks, command
/// execution, post-edit inspection and reply-size checks into `timing`.
#[cfg(not(target_arch = "wasm32"))]
pub fn call_editor_with_package_commit_timed(
    editor: &mut dyn Editor,
    request: &Value,
    timing: &mut EditorTiming,
    authorize: impl FnOnce() -> Result<(), Failure>,
) -> Result<Value, Failure> {
    call_editor_with_commit_limit_timed(editor, request, MAX_REPLY_BYTES, timing, authorize)
}

fn dispatch_adoption(
    editor: &mut dyn Editor,
    id: &str,
    params: &Value,
    check_size: impl FnOnce(&pcbcraft_engine::library::sources::PreparedAdoption) -> Result<(), Failure>,
    authorize: impl FnOnce() -> Result<(), Failure>,
) -> Result<Value, Failure> {
    check_deferred_version(id, params)?;
    let prepared = editor.session().prepare_library_adoption(id, params["params"].clone())?.run(&std::sync::atomic::AtomicBool::new(false))?;
    check_size(&prepared)?;
    if id == AVAILABLE_REVISIONS {
        return editor.session().commit_library_adoption(prepared, || Ok(()));
    }
    editor.session().commit_library_adoption(prepared, authorize)
}

/// Answer one live request by its method: the command catalog, project and editor inspection, or
/// one command. `engine.execute` refuses headless-only commands and those the editor has
/// disabled, then runs the rest through the editor session, the window or the UI queue.
/// `authorize` runs just before an edit that needs the host's consent is committed.
///
/// `reply_limit` is the largest reply in bytes for commands that check it before they commit;
/// beyond it they fail and leave the project as it was. The netlist, Specctra and IPC-2581
/// exports and the netlist comparison fail with their own message when their file is too large for
/// a live reply. An unknown method is an invalid request.
pub(crate) fn call_editor_with_commit_limit(
    editor: &mut dyn Editor,
    request: &Value,
    reply_limit: usize,
    authorize: impl FnOnce() -> Result<(), Failure>,
) -> Result<Value, Failure> {
    let method = request["method"].as_str().ok_or_else(|| Failure::new(ErrorCode::InvalidRequest, "missing control method"))?;
    let params = &request["params"];
    match method {
        "engine.commands" => {
            let known = params[IF_NONE_MATCH].as_str();
            if let Some(known) = known
                && editor.catalog_revision().is_some_and(|current| current == known)
            {
                return Ok(unchanged_catalog(known));
            }
            let commands = live_catalog(editor.window_commands());
            if let Some(known) = known
                && catalog_revision(&commands) == known
            {
                return Ok(unchanged_catalog(known));
            }
            Ok(Value::Array(commands))
        }
        "project.inspect" | "project.inspect_page" | "project.cross_probe" | "project.resolve_counterparts" => {
            call_session(editor.session(), method, params)
        }
        "editor.inspect" => Ok(editor.inspect()),
        "engine.execute" => {
            let id = command_id(params)?;
            if id.starts_with("ui.") {
                check_window_version(editor, id, &params["version"])?;
                return editor.ui_command(id, &params["params"]);
            }
            if pcbcraft_engine::headless_only(id) {
                return Err(headless_only_refusal(id));
            }
            if let Some(failure) = editor.refusal_failure(id) {
                return Err(failure);
            }
            if id == pcbcraft_engine::PREVIEW_STACKUP_IPC2581 {
                check_deferred_version(id, params)?;
                return editor.session().preview_stackup_ipc2581_with_reply_check(&params["params"], |result| {
                    check_execute_reply_size(request, result, reply_limit)?;
                    authorize()
                });
            }
            if matches!(id, pcbcraft_engine::UNFILL_ZONES | pcbcraft_engine::REFILL_ZONES) {
                check_deferred_version(id, params)?;
            }
            if id == pcbcraft_engine::UNFILL_ZONES
                && let Some(result) = editor.zone_unfill(&params["params"])
            {
                return result.map_err(Failure::from);
            }
            if id == pcbcraft_engine::REFILL_ZONES
                && let Some(result) = editor.zone_refill(&params["params"])
            {
                return result.map_err(Failure::from);
            }
            if id == pcbcraft_engine::COMPLETE_PACKAGES {
                check_deferred_version(id, params)?;
                let prepared = editor.session().prepare_package_completion(&params["params"])?.finish()?;
                check_package_completion_reply_size_limit(request, prepared.report(), prepared.is_effectful(), reply_limit)?;
                if prepared.is_effectful() {
                    authorize()?;
                }
                return editor.session().commit_package_completion(prepared).map_err(Failure::from);
            }
            if pcbcraft_engine::part_groups::is_rebind(id, &params["params"]) {
                check_deferred_version(id, params)?;
                let session = editor.session();
                let revision = apply_group_rebind(session, params, authorize)?;
                return Ok(if params["inspect"].as_bool() == Some(false) { json!({"revision": revision}) } else { session.inspect() });
            }
            if matches!(id, pcbcraft_engine::nets::SET_CLASSES_BULK | pcbcraft_engine::part_groups::SET_GROUPS_BULK) {
                check_deferred_version(id, params)?;
                let session = editor.session();
                let inspect = params["inspect"].as_bool() != Some(false);
                let preview =
                    apply_assignment_bulk(session, id, params, authorize, |preview| check_assignment_preview_reply_size_limit(preview, reply_limit))?;
                return Ok(preview.unwrap_or_else(|| if inspect { session.inspect() } else { json!({"revision": session.revision()}) }));
            }
            if id == pcbcraft_engine::part_instances::SET_FIELDS {
                check_deferred_version(id, params)?;
                return editor.session().set_part_fields_with_commit(&params["params"], |reply, effectful| {
                    check_execute_reply_size(request, reply, reply_limit).map_err(|_| {
                        Failure::new(
                            ErrorCode::CapExceeded,
                            "Bulk component field report exceeds the 16 MiB live reply limit; no edit was applied. Use fewer rows or a headless session.",
                        )
                    })?;
                    if effectful {
                        authorize()?;
                    }
                    Ok(())
                });
            }
            if matches!(id, AVAILABLE_REVISIONS | PREVIEW_ADOPTION | APPLY_ADOPTION) {
                let check_size = |prepared: &pcbcraft_engine::library::sources::PreparedAdoption| {
                    let notices = prepared.model_notices();
                    check_library_adoption_reply_size(request, prepared.report(), &notices, reply_limit)
                };
                return dispatch_adoption(editor, id, params, check_size, authorize);
            }
            if id == pcbcraft_engine::PREVIEW_BOARD_SETUP {
                check_deferred_version(id, params)?;
                return editor.session().preview_board_setup_with_commit(&params["params"], authorize);
            }
            if id == pcbcraft_engine::SET_BOARD_SETUP {
                check_deferred_version(id, params)?;
                let session = editor.session();
                let revision = session.apply_board_setup_with_commit(&params["params"], authorize)?;
                return Ok(if params["inspect"] == false { json!({"revision": revision}) } else { session.inspect() });
            }
            if params["inspect"].as_bool() != Some(false) && pcbcraft_engine::reports_dragged_tracks(id, &params["params"]) {
                check_deferred_version(id, params)?;
                return editor.session().execute_footprint_move_with_reply_check(id, &params["params"], |reply| {
                    check_execute_reply_size(request, reply, reply_limit).map_err(|_| {
                        Failure::new(
                            ErrorCode::CapExceeded,
                            "The footprint move's reply, the project inspection with `dragged_tracks` and `courtyard_overlaps`, exceeds the 16 MiB live reply limit; no edit was applied. Retry with `inspect: false`.",
                        )
                    })
                });
            }
            if !is_window_command(id) {
                let result = call_session(editor.session(), method, params)?;
                if matches!(id, "edit.undo" | "edit.redo") {
                    editor.restore_local_history();
                }
                if is_assignment_preview(id, params) {
                    check_assignment_preview_reply_size_limit(&result, reply_limit)?;
                }
                // This dry run cannot publish an edit. Refuse an oversized reply before the
                // host writes its frame, rather than truncating the proposed documents.
                if pcbcraft_engine::is_document_preview(id, &params["params"]) && check_reply_size(&result).is_err() {
                    let what = match id {
                        pcbcraft_engine::SET_SYMBOL_FIELDS => "symbol-field",
                        pcbcraft_engine::sheet_graphics::ADD | pcbcraft_engine::sheet_graphics::SET | pcbcraft_engine::sheet_graphics::DELETE => {
                            "sheet-drawing"
                        }
                        _ if id.starts_with("schematic.") && id.contains("bus") => "bus",
                        _ => "net-label",
                    };
                    return Err(Failure::new(
                        ErrorCode::CapExceeded,
                        format!("The {what} preview exceeds the 16 MiB live reply limit; no edit was applied."),
                    ));
                }
                check_report_reply_size(id, request, &result, reply_limit)?;
                return match id {
                    pcbcraft_engine::netlist::EXPORT_BOARD_NETLIST => board_netlist_reply(result),
                    pcbcraft_engine::board::specctra::EXPORT_SPECCTRA_DSN => specctra_dsn_reply(result),
                    pcbcraft_engine::board::easyeda_export::EXPORT_EASYEDA_PRO => easyeda_pro_reply(result),
                    pcbcraft_engine::board::fabrication::ipc2581::EXPORT_IPC2581 => ipc2581_reply(result),
                    pcbcraft_engine::netlist::COMPARE_NETLIST => comparison_netlist_reply(result),
                    pcbcraft_engine::board::dxf::EXPORT_DXF => dxf_reply(result),
                    _ => Ok(result),
                };
            }
            check_window_version(editor, id, &params["version"])?;
            let ack = editor.run_window_command_result(id, &params["params"])?;
            let reply = if params["inspect"].as_bool() == Some(false) { json!({"revision": editor.session().revision()}) } else { editor.inspect() };
            Ok(merge_window_ack(reply, ack))
        }
        _ => Err(Failure::new(ErrorCode::InvalidRequest, format!("Unknown live control method `{method}`"))),
    }
}

/// Timed counterpart to [`call_editor_with_commit_limit`] used only when live timing is active.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn call_editor_with_commit_limit_timed(
    editor: &mut dyn Editor,
    request: &Value,
    reply_limit: usize,
    timing: &mut EditorTiming,
    authorize: impl FnOnce() -> Result<(), Failure>,
) -> Result<Value, Failure> {
    let dispatch_start = Instant::now();
    let Some(method) = request["method"].as_str() else {
        timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
        return Err(Failure::new(ErrorCode::InvalidRequest, "missing control method"));
    };
    let params = &request["params"];
    match method {
        "engine.commands" => {
            timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
            // The same conditional discovery as untimed: an unchanged revision answers only that.
            let exec_start = Instant::now();
            let known = params[IF_NONE_MATCH].as_str();
            if let Some(known) = known
                && editor.catalog_revision().is_some_and(|current| current == known)
            {
                timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
                return Ok(unchanged_catalog(known));
            }
            let commands = live_catalog(editor.window_commands());
            timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
            if let Some(known) = known {
                let hash_start = Instant::now();
                let current = catalog_revision(&commands) == known;
                timing.serialize_ns = timing.serialize_ns.saturating_add(elapsed_ns(hash_start));
                if current {
                    return Ok(unchanged_catalog(known));
                }
            }
            Ok(Value::Array(commands))
        }
        "project.inspect" | "project.inspect_page" | "project.cross_probe" | "project.resolve_counterparts" => {
            timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
            call_session_timed(editor.session(), method, params, timing)
        }
        "editor.inspect" => {
            timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
            let exec_start = Instant::now();
            let value = editor.inspect();
            timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
            Ok(value)
        }
        "engine.execute" => {
            let id = match command_id(params) {
                Ok(id) => id,
                Err(error) => {
                    timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                    return Err(error);
                }
            };
            if id.starts_with("ui.") {
                if let Err(error) = check_window_version(editor, id, &params["version"]) {
                    timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                    return Err(error);
                }
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                let exec_start = Instant::now();
                let result = editor.ui_command(id, &params["params"]);
                timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
                return result;
            }
            if pcbcraft_engine::headless_only(id) {
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                return Err(headless_only_refusal(id));
            }
            if let Some(failure) = editor.refusal_failure(id) {
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                return Err(failure);
            }
            if matches!(id, pcbcraft_engine::UNFILL_ZONES | pcbcraft_engine::REFILL_ZONES)
                && let Err(error) = check_deferred_version(id, params)
            {
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                return Err(error);
            }
            if id == pcbcraft_engine::UNFILL_ZONES {
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                let exec_start = Instant::now();
                if let Some(result) = editor.zone_unfill(&params["params"]) {
                    timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
                    return result.map_err(Failure::from);
                }
                timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
            } else if id == pcbcraft_engine::REFILL_ZONES {
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                let exec_start = Instant::now();
                if let Some(result) = editor.zone_refill(&params["params"]) {
                    timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
                    return result.map_err(Failure::from);
                }
                timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
            } else if matches!(id, AVAILABLE_REVISIONS | PREVIEW_ADOPTION | APPLY_ADOPTION) {
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                let exec_start = Instant::now();
                let mut size_ns = 0;
                let check_size = |prepared: &pcbcraft_engine::library::sources::PreparedAdoption| {
                    let start = Instant::now();
                    let notices = prepared.model_notices();
                    let checked = check_library_adoption_reply_size(request, prepared.report(), &notices, reply_limit);
                    size_ns = elapsed_ns(start);
                    checked
                };
                let result = dispatch_adoption(editor, id, params, check_size, authorize);
                timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start).saturating_sub(size_ns));
                timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(size_ns);
                return result;
            } else if id == pcbcraft_engine::COMPLETE_PACKAGES {
                if let Err(error) = check_deferred_version(id, params) {
                    timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                    return Err(error);
                }
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                let exec_start = Instant::now();
                let prepared = editor.session().prepare_package_completion(&params["params"])?.finish()?;
                timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));

                let size_start = Instant::now();
                check_package_completion_reply_size_limit(request, prepared.report(), prepared.is_effectful(), reply_limit)?;
                timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(elapsed_ns(size_start));

                let commit_start = Instant::now();
                if prepared.is_effectful() {
                    authorize()?;
                }
                let result = editor.session().commit_package_completion(prepared).map_err(Failure::from);
                timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(commit_start));
                return result;
            } else if pcbcraft_engine::part_groups::is_rebind(id, &params["params"]) {
                let version = check_deferred_version(id, params);
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                version?;
                let session = editor.session();
                let exec_start = Instant::now();
                let result = apply_group_rebind(session, params, authorize);
                timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
                let revision = result?;
                if params["inspect"] == false {
                    return Ok(json!({"revision": revision}));
                }
                let inspect_start = Instant::now();
                let value = session.inspect();
                timing.post_edit_inspect_ns = timing.post_edit_inspect_ns.saturating_add(elapsed_ns(inspect_start));
                return Ok(value);
            } else if matches!(id, pcbcraft_engine::nets::SET_CLASSES_BULK | pcbcraft_engine::part_groups::SET_GROUPS_BULK) {
                let version = check_deferred_version(id, params);
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                version?;
                let session = editor.session();
                let exec_start = Instant::now();
                let mut size_ns = 0;
                let result = apply_assignment_bulk(session, id, params, authorize, |preview| {
                    let size_start = Instant::now();
                    let checked = check_assignment_preview_reply_size_limit(preview, reply_limit);
                    size_ns = elapsed_ns(size_start);
                    checked
                });
                let wall_ns = elapsed_ns(exec_start);
                timing.execute_ns = timing.execute_ns.saturating_add(wall_ns.saturating_sub(size_ns));
                timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(size_ns);
                if let Some(preview) = result? {
                    return Ok(preview);
                }
                if params["inspect"] == false {
                    return Ok(json!({"revision": session.revision()}));
                }
                let inspect_start = Instant::now();
                let value = session.inspect();
                timing.post_edit_inspect_ns = timing.post_edit_inspect_ns.saturating_add(elapsed_ns(inspect_start));
                return Ok(value);
            } else if id == pcbcraft_engine::part_instances::SET_FIELDS {
                if let Err(error) = check_deferred_version(id, params) {
                    timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                    return Err(error);
                }
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                let exec_start = Instant::now();
                let mut size_ns: u64 = 0;
                let result = editor.session().set_part_fields_with_commit(&params["params"], |reply, effectful| {
                    let size_start = Instant::now();
                    let checked = check_execute_reply_size(request, reply, reply_limit).map_err(|_| {
                        Failure::new(
                            ErrorCode::CapExceeded,
                            "Bulk component field report exceeds the 16 MiB live reply limit; no edit was applied. Use fewer rows or a headless session.",
                        )
                    });
                    size_ns = size_ns.saturating_add(elapsed_ns(size_start));
                    checked?;
                    if effectful {
                        authorize()?;
                    }
                    Ok(())
                });
                let wall_ns = elapsed_ns(exec_start);
                timing.execute_ns = timing.execute_ns.saturating_add(wall_ns.saturating_sub(size_ns));
                timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(size_ns);
                return result;
            } else if id == pcbcraft_engine::PREVIEW_STACKUP_IPC2581 {
                let version = check_deferred_version(id, params);
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                version?;
                let exec_start = Instant::now();
                let mut size_ns = 0;
                let result = editor.session().preview_stackup_ipc2581_with_reply_check(&params["params"], |reply| {
                    let size_start = Instant::now();
                    let checked = check_execute_reply_size(request, reply, reply_limit);
                    size_ns = elapsed_ns(size_start);
                    checked?;
                    authorize()
                });
                timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start).saturating_sub(size_ns));
                timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(size_ns);
                return result;
            } else if id == pcbcraft_engine::PREVIEW_BOARD_SETUP {
                if let Err(error) = check_deferred_version(id, params) {
                    timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                    return Err(error);
                }
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                let exec_start = Instant::now();
                let result = editor.session().preview_board_setup_with_commit(&params["params"], authorize);
                timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
                return result;
            } else if id == pcbcraft_engine::SET_BOARD_SETUP {
                if let Err(error) = check_deferred_version(id, params) {
                    timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                    return Err(error);
                }
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                let session = editor.session();
                let exec_start = Instant::now();
                let revision = session.apply_board_setup_with_commit(&params["params"], authorize)?;
                timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
                if params["inspect"] == false {
                    return Ok(json!({"revision": revision}));
                }
                let inspect_start = Instant::now();
                let value = session.inspect();
                timing.post_edit_inspect_ns = timing.post_edit_inspect_ns.saturating_add(elapsed_ns(inspect_start));
                return Ok(value);
            } else if params["inspect"].as_bool() != Some(false) && pcbcraft_engine::reports_dragged_tracks(id, &params["params"]) {
                if let Err(error) = check_deferred_version(id, params) {
                    timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                    return Err(error);
                }
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                let exec_start = Instant::now();
                let mut inspect_ns: u64 = 0;
                let mut size_ns: u64 = 0;
                let result = editor.session().execute_footprint_move_with_reply_check_and_inspector(
                    id,
                    &params["params"],
                    |reply| {
                        let size_start = Instant::now();
                        let checked = check_execute_reply_size(request, reply, reply_limit).map_err(|_| {
                            Failure::new(
                                ErrorCode::CapExceeded,
                                "The footprint move's reply, the project inspection with `dragged_tracks` and `courtyard_overlaps`, exceeds the 16 MiB live reply limit; no edit was applied. Retry with `inspect: false`.",
                            )
                        });
                        size_ns = size_ns.saturating_add(elapsed_ns(size_start));
                        checked
                    },
                    |session| {
                        let inspect_start = Instant::now();
                        let value = session.inspect();
                        inspect_ns = inspect_ns.saturating_add(elapsed_ns(inspect_start));
                        value
                    },
                );
                let wall_ns = elapsed_ns(exec_start);
                timing.execute_ns = timing.execute_ns.saturating_add(wall_ns.saturating_sub(inspect_ns.saturating_add(size_ns)));
                timing.post_edit_inspect_ns = timing.post_edit_inspect_ns.saturating_add(inspect_ns);
                timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(size_ns);
                return result;
            } else {
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
            }

            if !is_window_command(id) {
                let result = call_session_timed(editor.session(), method, params, timing)?;
                if matches!(id, "edit.undo" | "edit.redo") {
                    let restore_start = Instant::now();
                    editor.restore_local_history();
                    timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(restore_start));
                }
                if is_assignment_preview(id, params) {
                    let size_start = Instant::now();
                    let checked = check_assignment_preview_reply_size_limit(&result, reply_limit);
                    timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(elapsed_ns(size_start));
                    checked?;
                }
                if pcbcraft_engine::is_document_preview(id, &params["params"]) {
                    let size_start = Instant::now();
                    let ok = check_reply_size(&result).is_ok();
                    timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(elapsed_ns(size_start));
                    if !ok {
                        let what = if id == pcbcraft_engine::SET_SYMBOL_FIELDS { "symbol-field" } else { "net-label" };
                        return Err(Failure::new(
                            ErrorCode::CapExceeded,
                            format!("The {what} preview exceeds the 16 MiB live reply limit; no edit was applied."),
                        ));
                    }
                }
                if matches!(
                    id,
                    pcbcraft_engine::board::fill::INSPECT_FILL
                        | pcbcraft_engine::board::impedance::SOLVE_ROUTED_NET
                        | pcbcraft_engine::schematic_pdf::EXPORT_PDF
                        | pcbcraft_engine::board::idf::EXPORT_IDF
                        | pcbcraft_engine::easyeda_export::EXPORT_SCHEMATIC
                        | pcbcraft_engine::EXPORT_TEST_POINT_PLOT
                        | pcbcraft_engine::part_groups::FIND_GROUP_CANDIDATES
                        | pcbcraft_engine::PLACE_FOOTPRINT_ARRAY
                ) {
                    let size_start = Instant::now();
                    let checked = check_report_reply_size(id, request, &result, reply_limit);
                    timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(elapsed_ns(size_start));
                    checked?;
                }
                return match id {
                    pcbcraft_engine::netlist::EXPORT_BOARD_NETLIST => {
                        let size_start = Instant::now();
                        let checked = board_netlist_reply(result);
                        timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(elapsed_ns(size_start));
                        checked
                    }
                    pcbcraft_engine::board::dxf::EXPORT_DXF => {
                        let size_start = Instant::now();
                        let checked = dxf_reply(result);
                        timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(elapsed_ns(size_start));
                        checked
                    }
                    pcbcraft_engine::board::specctra::EXPORT_SPECCTRA_DSN => {
                        let size_start = Instant::now();
                        let checked = specctra_dsn_reply(result);
                        timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(elapsed_ns(size_start));
                        checked
                    }
                    pcbcraft_engine::board::easyeda_export::EXPORT_EASYEDA_PRO => {
                        let size_start = Instant::now();
                        let checked = easyeda_pro_reply(result);
                        timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(elapsed_ns(size_start));
                        checked
                    }
                    pcbcraft_engine::board::fabrication::ipc2581::EXPORT_IPC2581 => {
                        let size_start = Instant::now();
                        let checked = ipc2581_reply(result);
                        timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(elapsed_ns(size_start));
                        checked
                    }
                    pcbcraft_engine::netlist::COMPARE_NETLIST => {
                        let size_start = Instant::now();
                        let checked = comparison_netlist_reply(result);
                        timing.reply_size_check_ns = timing.reply_size_check_ns.saturating_add(elapsed_ns(size_start));
                        checked
                    }
                    _ => Ok(result),
                };
            }
            let win_dispatch_start = Instant::now();
            if let Err(error) = check_window_version(editor, id, &params["version"]) {
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(win_dispatch_start));
                return Err(error);
            }
            timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(win_dispatch_start));

            let exec_start = Instant::now();
            let ack = editor.run_window_command_result(id, &params["params"])?;
            timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));

            if params["inspect"].as_bool() == Some(false) {
                Ok(merge_window_ack(json!({"revision": editor.session().revision()}), ack))
            } else {
                let inspect_start = Instant::now();
                let value = merge_window_ack(editor.inspect(), ack);
                timing.post_edit_inspect_ns = timing.post_edit_inspect_ns.saturating_add(elapsed_ns(inspect_start));
                Ok(value)
            }
        }
        _ => {
            timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
            Err(Failure::new(ErrorCode::InvalidRequest, format!("Unknown live control method `{method}`")))
        }
    }
}

/// Cap the live board export and retain its headless export and dry-run guidance.
fn board_netlist_reply(result: Value) -> Result<Value, Failure> {
    bounded_netlist_reply_with_limit(
        result,
        MAX_REPLY_BYTES,
        "Board netlist reply exceeds the live editor's 16 MiB limit. Save the project and run pcb.export_netlist in a headless session for the full export, or use dry_run for findings only.",
    )
}

/// Cap the live DXF reply using the same budget as a board export.
fn dxf_reply(result: Value) -> Result<Value, Failure> {
    bounded_netlist_reply_with_limit(
        result,
        MAX_REPLY_BYTES,
        "DXF export reply exceeds the live editor's 16 MiB limit. Choose fewer layers, or save the project and run pcb.export_dxf in a headless session.",
    )
}

/// Cap the live Specctra design reply with the board netlist's budget and point to the
/// headless export for a design too large for the live editor.
fn specctra_dsn_reply(result: Value) -> Result<Value, Failure> {
    bounded_netlist_reply_with_limit(
        result,
        MAX_REPLY_BYTES,
        "Specctra design reply exceeds the live editor's 16 MiB limit. Save the project and run pcb.export_specctra_dsn in a headless session.",
    )
}

/// Cap the live EasyEDA Pro reply with the board netlist's budget and point to the headless
/// export for a board too large for the live editor.
fn easyeda_pro_reply(result: Value) -> Result<Value, Failure> {
    bounded_netlist_reply_with_limit(
        result,
        MAX_REPLY_BYTES,
        "EasyEDA Pro export reply exceeds the live editor's 16 MiB limit. Save the project and run pcb.export_easyeda_pro in a headless session.",
    )
}

/// Cap the live IPC-2581 reply with the same budget and point to the headless export.
fn ipc2581_reply(result: Value) -> Result<Value, Failure> {
    bounded_netlist_reply_with_limit(
        result,
        MAX_REPLY_BYTES,
        "IPC-2581 reply exceeds the live editor's 16 MiB limit. Save the project and run pcb.export_ipc2581 in a headless session.",
    )
}

/// Cap the live comparison reply using the same budget as a board export.
fn comparison_netlist_reply(result: Value) -> Result<Value, Failure> {
    comparison_netlist_reply_with_limit(result, MAX_REPLY_BYTES)
}

/// Cap a live comparison reply against `limit`, failing with `unavailable` when the escaped
/// `result` frame would exceed it.
pub fn comparison_netlist_reply_with_limit(result: Value, limit: usize) -> Result<Value, Failure> {
    bounded_netlist_reply_with_limit(result, limit, "Netlist comparison reply exceeds the live editor's 16 MiB limit.")
}

/// Measure the escaped payload including its `result` envelope, without allocating another
/// buffer. The framing newline is not counted by `Connection::receive`. An oversized reply
/// fails with `unavailable` and the caller's message.
fn bounded_netlist_reply_with_limit(result: Value, limit: usize, too_large: &str) -> Result<Value, Failure> {
    struct ReplyBudget(usize);

    impl io::Write for ReplyBudget {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 = self.0.checked_sub(bytes.len()).ok_or_else(|| io::Error::other("reply exceeds the live limit"))?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    serde_json::to_writer(ReplyBudget(limit.saturating_sub(b"{\"result\":}".len())), &result)
        .map_err(|_| Failure::new(ErrorCode::Unavailable, too_large))?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    /// Count escaping and warnings in the exact wire frame. Inline timing has a separate
    /// allowance, so turning it on must never change which inspection fits.
    #[test]
    fn edit_frame_boundary_preserves_reports_and_warnings() {
        let original = json!({"result":{"revision":7,"project":{"text":"é\n\"".repeat(256)},
            "footprint_catalog":[1],"scope":"edit","can_undo":true,"can_redo":false,"board_update_preview":{},
            "track_ids":["track"],"via_ids":["via"],"net_names_lost":["gnd"]},"warnings":["warning"]});
        let bytes = serde_json::to_vec(&original).unwrap().len();
        for timed in [false, true] {
            let mut reply = original.clone();
            if timed {
                reply[WIRE_TIMING_KEY] = json!({"execute_ns":123});
            }
            assert_eq!(encode_edit_frame(reply.clone(), bytes).unwrap(), serde_json::to_vec(&reply).unwrap());
            let encoded = encode_edit_frame(reply.clone(), bytes - 1).unwrap();
            let compact: Value = serde_json::from_slice(&encoded).unwrap();
            assert_eq!(
                compact["result"],
                json!({"revision":7,"track_ids":["track"],"via_ids":["via"],"net_names_lost":["gnd"],"inspection_omitted":true})
            );
            assert_eq!(compact["warnings"], reply["warnings"]);
            assert_eq!(compact.get(WIRE_TIMING_KEY), reply.get(WIRE_TIMING_KEY));
        }
    }

    /// A report too large even without the inspection must still acknowledge publication.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn oversized_edit_report_still_acknowledges_revision() {
        let mut reply = json!({"result":{"revision":42,"project":{},"footprint_catalog":[],"track_ids":["id"]},"warnings":["x".repeat(512)]});
        let bytes = encode_edit_frame(reply.clone(), 256).unwrap();
        let compact: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(compact["result"]["track_ids"], json!(["id"]));
        assert_eq!(compact["result"]["warnings_omitted"], true);
        reply["result"]["report"] = "y".repeat(512).into();
        let bytes = encode_edit_frame(reply, 256).unwrap();
        assert!(bytes.len() <= 256);
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["result"],
            json!({"revision":42,"inspection_omitted":true,"report_omitted":true})
        );
    }

    /// Both inspection modes acknowledge a committed array, but never turn a preview into an acknowledgment.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn array_reply_budget_distinguishes_apply_from_preview() {
        let id = pcbcraft_engine::PLACE_FOOTPRINT_ARRAY;
        let request = json!({"method":"engine.execute","params":{"command":id,"params":{}}});
        for inspected in [false, true] {
            let mut result = json!({"revision":7,"placement":{"copies":"x".repeat(512)},"courtyard_overlaps":[]});
            if inspected {
                result["project"] = json!({});
                result["footprint_catalog"] = json!([]);
            }
            check_report_reply_size(id, &request, &result, 256).unwrap();
            let mut response = json!({"result":result});
            let original = response.clone();
            let bytes = inspected_edit_frame("engine.execute", Some(id), &mut response).unwrap().unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), original);
            let bytes = encode_edit_frame(original, 256).unwrap();
            assert!(bytes.len() <= 256);
            let ack = serde_json::from_slice::<Value>(&bytes).unwrap();
            assert_eq!(ack["result"]["revision"], 7);
            assert_eq!(ack["result"]["report_omitted"], true);
        }
        let preview = json!({"revision":6,"dry_run":true,"placement":"x".repeat(512)});
        let mut response = json!({"result":preview});
        assert!(inspected_edit_frame("engine.execute", Some(id), &mut response).is_none());
        let size = serde_json::to_vec(&response).unwrap().len();
        check_report_reply_size(id, &request, &preview, size).unwrap();
        let error = check_report_reply_size(id, &request, &preview, size - 1).unwrap_err();
        assert_eq!(error.code(), "cap_exceeded");
    }

    /// Standalone reads, dry runs and unrelated compact replies do not go through the edit fallback.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn only_inspected_edits_use_compact_fallback() {
        let mut reply = json!({"result":{"revision":7,"project":{},"footprint_catalog":[]}});
        let edit = Some(pcbcraft_engine::ADD_TRACKS);
        assert!(inspected_edit_frame("project.inspect", edit, &mut reply).is_none());
        assert!(inspected_edit_frame("engine.execute", Some(pcbcraft_engine::CHECK_DESIGN), &mut reply).is_none());
        reply["result"]["dry_run"] = true.into();
        assert!(inspected_edit_frame("engine.execute", edit, &mut reply).is_none());
        let mut compact = json!({"result":{"revision":7}});
        assert!(inspected_edit_frame("engine.execute", edit, &mut compact).is_none());
    }

    /// Live exports fit at the escaped reply limit and refuse one byte beyond it.
    #[test]
    fn live_board_netlist_reply_counts_escaping_and_envelope() {
        let report = |contents: String| json!({"revision":7,"netlist":{"files":[{"name":"netlist.json","contents":contents}],"findings":[]}});
        let overhead = serde_json::to_vec(&json!({"result":report(String::new())})).unwrap().len();
        let length = MAX_REPLY_BYTES - overhead;
        // CR, newline, quote and backslash each take two bytes on the wire.
        let text = ["\r\n\"\\".repeat(length / 8), "x".repeat(length % 8)].concat();
        assert!(text.len() < MAX_REPLY_BYTES);
        let fits = board_netlist_reply(report(text.clone())).unwrap();
        assert_eq!(serde_json::to_vec(&json!({"result":fits})).unwrap().len(), MAX_REPLY_BYTES);
        let refused = board_netlist_reply(report(text + "x")).unwrap_err();
        assert_eq!(refused.code(), ErrorCode::Unavailable.as_str());
        assert!(refused.message().contains("16 MiB") && refused.message().contains("headless"), "{refused}");
        let dry = json!({"revision":7,"netlist":{"files":[{"name":"netlist.json"}],"findings":[]}});
        assert_eq!(board_netlist_reply(dry.clone()).unwrap(), dry);
    }

    /// DXF text expands on the wire; keep the export guidance when the escaped frame is too large.
    #[test]
    fn live_dxf_reply_counts_escaping_and_envelope() {
        let report = |text: String| json!({"revision":7,"dxf":{"files":[{"name":"board.dxf","contents":text}]}});
        let overhead = serde_json::to_vec(&json!({"result":report(String::new())})).unwrap().len();
        let length = MAX_REPLY_BYTES - overhead;
        let text = "\n".repeat(length / 2) + &"x".repeat(length % 2);
        let fits = report(text.clone());
        assert_eq!(dxf_reply(fits.clone()).unwrap(), fits);
        let error = dxf_reply(report(text + "x")).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Unavailable.as_str());
        assert!(error.message().contains("fewer layers") && error.message().contains("pcb.export_dxf"));
    }

    /// Compare replies use the same escaped frame budget but have their own diagnostic.
    #[test]
    fn live_netlist_comparison_reply_has_its_own_size_error() {
        let small = json!({"revision":7,"comparison":{"matches":true}});
        assert_eq!(comparison_netlist_reply(small.clone()).unwrap(), small);
        let large = json!({"comparison":{"notes":[{"message":"\"".repeat(MAX_REPLY_BYTES / 2)}]}});
        let error = comparison_netlist_reply(large).unwrap_err();
        assert_eq!(
            error.to_json(),
            json!({"code":"unavailable","message":"Netlist comparison reply exceeds the live editor's 16 MiB limit.","details":{}})
        );
    }
}

#[cfg(test)]
mod reply_size_tests {
    use super::*;
    use std::sync::Arc;

    struct TestEditor(Session);
    impl Editor for TestEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        fn window_commands(&self) -> Vec<Value> {
            Vec::new()
        }
        fn inspect(&self) -> Value {
            json!({})
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), Failure> {
            Ok(())
        }
    }

    /// Live discovery must not offer the synchronous checker, and execution must refuse
    /// before validating even a malformed document map or touching history.
    #[test]
    fn library_check_is_not_dispatched_synchronously_in_live_editor() {
        let mut editor = TestEditor(Session::default());
        editor.0.apply("project.new", &json!({})).unwrap();
        let snapshot = editor.0.snapshot().unwrap();
        let before = editor.0.inspect();
        let command = pcbcraft_engine::library::check::CHECK;
        let list = call_editor(&mut editor, &json!({"method":"engine.commands"})).unwrap();
        assert!(!list.as_array().unwrap().iter().any(|entry| entry["id"] == command));
        let request = json!({"method":"engine.execute","params":{"command":command,"params":{"documents":{"bad.json":"{}"}}}});
        let error = call_editor(&mut editor, &request).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Unavailable.as_str());
        assert!(error.message().contains("headless MCP"));
        assert!(Arc::ptr_eq(&snapshot, &editor.0.snapshot().unwrap()));
        assert_eq!(editor.0.inspect(), before);
    }

    /// An open editor neither offers nor runs the inline model import, which reads STEP
    /// synchronously; the refusal names the live command that imports on a worker.
    #[test]
    fn model_import_preparation_points_the_live_editor_to_its_worker_command() {
        let mut editor = TestEditor(Session::default());
        let command = pcbcraft_engine::library::sources::PREPARE_MODEL_IMPORT;
        let list = call_editor(&mut editor, &json!({"method":"engine.commands"})).unwrap();
        assert!(!list.as_array().unwrap().iter().any(|entry| entry["id"] == command));
        let request = json!({"method":"engine.execute","params":{"command":command,"params":{}}});
        let error = call_editor(&mut editor, &request).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Unavailable.as_str());
        assert!(error.message().contains("app.library_import_model"), "{}", error.message());
    }

    /// The live editor offers the symbol definition read and answers it with the definition,
    /// even with inspection suppressed, without touching the project or its history.
    #[test]
    fn live_editor_reads_a_symbol_definition_without_editing() {
        let mut editor = TestEditor(Session::default());
        editor.0.apply("project.new", &json!({})).unwrap();
        let snapshot = editor.0.snapshot().unwrap();
        let revision = editor.0.revision();
        let command = pcbcraft_engine::library::sources::READ_SYMBOL;
        let list = call_editor(&mut editor, &json!({"method":"engine.commands"})).unwrap();
        assert!(list.as_array().unwrap().iter().any(|entry| entry["id"] == command));
        let params = json!({"library":"basic-components","definition":"inductor","definition_revision":2});
        let request = json!({"method":"engine.execute","params":{"command":command,"inspect":false,"params":params}});
        let reply = call_editor(&mut editor, &request).unwrap();
        assert_eq!(reply["source"], "library");
        assert_eq!(reply["definition"]["units"][0]["pins"][0]["orientation"], "down");
        assert!(Arc::ptr_eq(&snapshot, &editor.0.snapshot().unwrap()));
        assert_eq!(editor.0.revision(), revision);
    }

    /// The live catalog and execute path expose the same authored setup edit as the desktop.
    #[test]
    fn live_editor_discovers_and_sets_simulation_setup() {
        let mut editor = TestEditor(Session::default());
        editor.0.apply("project.new", &json!({})).unwrap();
        let command = pcbcraft_engine::simulation_setup::SET_SETUP;
        let catalog = call_editor(&mut editor, &json!({"method":"engine.commands"})).unwrap();
        assert!(catalog.as_array().unwrap().iter().any(|entry| entry["id"] == command));
        let sheet = editor.0.project().unwrap().sheet_target().id();
        let request = json!({"method":"engine.execute","params":{"command":command,"inspect":false,
            "params":{"sheet":sheet,"configuration":{"playback_speed":2.0},"expected_revision":editor.0.revision()}}});
        call_editor(&mut editor, &request).unwrap();
        assert_eq!(editor.0.project().unwrap().simulation_setup().unwrap().playback_speed, 2.0);
    }

    /// Match the actual frame reader's success-wrapper budget, accepting the last JSON byte
    /// and refusing the next. UTF-8 characters and JSON escapes count as their encoded bytes.
    #[test]
    fn reply_budget_matches_the_complete_transport_frame() {
        let overhead = serde_json::to_vec(&json!({"result":""})).unwrap().len();
        for (extra, accepted) in [(0, true), (1, false)] {
            let result = json!("x".repeat(MAX_REPLY_BYTES - overhead + extra));
            let mut frame = serde_json::to_vec(&json!({"result":result})).unwrap();
            assert_eq!(frame.len() <= MAX_REPLY_BYTES, accepted);
            if accepted {
                check_reply_size(&result).unwrap();
            } else {
                assert!(check_reply_size(&result).unwrap_err().contains("reply byte limit"));
            }
            frame.push(b'\n');
            let parsed = craft_control::read_frame(&mut std::io::Cursor::new(frame), MAX_REPLY_BYTES).unwrap();
            if accepted {
                assert!(matches!(parsed, Some(craft_control::Frame::Message(_))));
            } else {
                assert!(matches!(parsed, Some(craft_control::Frame::Oversized)));
            }
        }
        let result = json!("\"界\n".repeat(MAX_REPLY_BYTES / 4));
        assert!(serde_json::to_vec(&json!({"result":result})).unwrap().len() > MAX_REPLY_BYTES);
        assert!(check_reply_size(&result).unwrap_err().contains("reply byte limit"));
    }

    /// Size and host authority must both allow a bulk Apply before it creates an undo step.
    #[test]
    fn bulk_fields_reply_limit_refuses_before_commit() {
        use pcbcraft_engine::{PLACE_RESISTOR, part_instances::SET_FIELDS};

        let mut editor = TestEditor(Session::default());
        editor.0.apply("project.new", &json!({})).unwrap();
        editor.0.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":editor.0.revision()})).unwrap();
        let component = editor.0.project().unwrap().symbols()[0].component_id();
        let before = editor.0.snapshot().unwrap();
        let revision = editor.0.revision();
        let request = |dry_run| {
            json!({"method":"engine.execute","params":{"command":SET_FIELDS,"params":{
            "edits":[{"component":component,"value":"1 kΩ"}],"dry_run":dry_run,"expected_revision":revision}}})
        };
        let preview_request = request(true);
        let preview = call_editor(&mut editor, &preview_request).unwrap();
        assert_eq!(preview["revision"], revision);
        assert_eq!(preview["changes"].as_array().unwrap().len(), 1);

        let apply_request = request(false);
        let expected = json!({"revision":revision+1,"changes":preview["changes"]});
        let apply_size = serde_json::to_vec(&success_reply(&apply_request, expected.clone())).unwrap().len();
        let preview_size = serde_json::to_vec(&success_reply(&preview_request, preview.clone())).unwrap().len();
        for (request, size) in [(&preview_request, preview_size), (&apply_request, apply_size)] {
            let error =
                call_editor_with_commit_limit(&mut editor, request, size - 1, || panic!("oversized reply requested commit authority")).unwrap_err();
            assert_eq!(error.code(), ErrorCode::CapExceeded.as_str());
        }
        let at_limit =
            call_editor_with_commit_limit(&mut editor, &preview_request, preview_size, || panic!("preview requested commit authority")).unwrap();
        assert_eq!(at_limit, preview);

        let denied = call_editor_with_commit_limit(&mut editor, &apply_request, apply_size, || {
            Err(Failure::new(ErrorCode::Unavailable, "test host refused publication"))
        })
        .unwrap_err();
        assert_eq!(denied.code(), ErrorCode::Unavailable.as_str());
        assert!(Arc::ptr_eq(&before, &editor.0.snapshot().unwrap()));
        assert_eq!(editor.0.revision(), revision);

        let mut authorized = false;
        let applied = call_editor_with_commit_limit(&mut editor, &apply_request, apply_size, || {
            authorized = true;
            Ok(())
        })
        .unwrap();
        assert!(authorized);
        assert_eq!(applied, expected);
        assert_eq!(editor.0.revision(), revision + 1);
        editor.0.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &editor.0.snapshot().unwrap()));
    }

    /// Two capacitors with joined top pins and a VCC label on the free end of a wire to them,
    /// built through the session's own commands. Returns the session and the label ID.
    fn labelled_supply() -> (Session, String) {
        use pcbcraft_engine::{CONNECT_PINS, DRAW_WIRE, PLACE_SYMBOL, net_labels};
        let g = pcbcraft_engine::schematic::GRID_NM;
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Net changes"})).unwrap();
        let run = |session: &mut Session, id: &str, mut params: Value| {
            params["expected_revision"] = json!(session.revision());
            session.apply(id, &params).unwrap();
        };
        let mut caps = Vec::new();
        for x in [0, 8 * g] {
            run(&mut session, PLACE_SYMBOL, json!({"definition":"capacitor","x_nm":x,"y_nm":0,"rotation":0}));
            caps.push(session.project().unwrap().symbols().last().unwrap().id());
        }
        let top = |session: &Session, id: &str| {
            let symbol = session.project().unwrap().symbol(id).unwrap();
            symbol
                .terminals()
                .into_iter()
                .zip(symbol.pins())
                .min_by_key(|(_, at)| (at.y_nm, at.x_nm))
                .map(|(t, at)| (t.number().to_owned(), at))
                .unwrap()
        };
        let ((first, at), (second, _)) = (top(&session, &caps[0]), top(&session, &caps[1]));
        run(&mut session, CONNECT_PINS, json!({"from":{"symbol":caps[0],"terminal":first},"to":{"symbol":caps[1],"terminal":second}}));
        let end = json!({"x_nm": at.x_nm - 8 * g, "y_nm": at.y_nm});
        run(&mut session, DRAW_WIRE, json!({"from":end,"to":{"symbol":caps[0],"terminal":first},"bends":[]}));
        run(&mut session, net_labels::ADD, json!({"name":"VCC","style":"local","x_nm":at.x_nm - 8 * g,"y_nm":at.y_nm}));
        let label = session.project().unwrap().net_labels().last().unwrap().object_id();
        (session, label)
    }

    /// A schematic move that takes the label off its wire (`disconnect`, since a connected grab
    /// would be refused) answers the same `net_changes` report, with and without inspection and
    /// as a dry run, through the headless dispatcher and the live editor. Fresh persistent IDs
    /// differ between the two projects, so ID rows are compared by change and net name. Neither
    /// dry run changes its project.
    #[test]
    fn schematic_move_reports_the_same_net_changes_headless_and_live() {
        let ids = |reply: &Value| -> Vec<(Value, Value)> {
            reply["net_changes"]["net_ids"]["changes"].as_array().unwrap().iter().map(|row| (row["change"].clone(), row["name"].clone())).collect()
        };
        let (mut headless, label) = labelled_supply();
        let (live, live_label) = labelled_supply();
        assert_eq!(label, live_label);
        let mut editor = TestEditor(live);
        for (dry_run, inspect) in [(true, true), (true, false), (false, false)] {
            let request = |revision: u64| {
                json!({"method":"engine.execute","params":{"command":pcbcraft_engine::MOVE_ITEMS,"inspect":inspect,"params":{
                    "items":{"net_labels":[label]},"dx_nm":-4 * pcbcraft_engine::schematic::GRID_NM,"dy_nm":0,
                    "disconnect":true,"dry_run":dry_run,"expected_revision":revision}}})
            };
            let (headless_before, live_before) = (headless.snapshot().unwrap(), editor.0.snapshot().unwrap());
            let request_headless = request(headless.revision());
            let answer = call_session(&mut headless, "engine.execute", &request_headless["params"]).unwrap();
            let live_revision = editor.0.revision();
            let live_answer = call_editor(&mut editor, &request(live_revision)).unwrap();
            assert_eq!(answer["net_changes"]["connectivity"], live_answer["net_changes"]["connectivity"], "{answer} {live_answer}");
            assert!(answer["net_changes"]["connectivity"]["count"].as_u64().unwrap() > 0, "{answer}");
            assert_eq!(ids(&answer), ids(&live_answer));
            assert_eq!(answer["revision"], live_answer["revision"]);
            assert_eq!(answer.get("dry_run"), live_answer.get("dry_run"));
            assert_eq!(answer.get("project").is_some(), live_answer.get("project").is_some());
            assert_eq!(Arc::ptr_eq(&headless_before, &headless.snapshot().unwrap()), dry_run);
            assert_eq!(Arc::ptr_eq(&live_before, &editor.0.snapshot().unwrap()), dry_run);
        }
    }

    /// One edit that splits a net into more branches than a report row carries, and the one that
    /// joins them again, answer the same bounded `net_changes` headless and live: the first
    /// names, the total and the truncation flag, within the report's byte budget.
    #[test]
    fn dense_schematic_move_bounds_net_changes_alike_headless_and_live() {
        use pcbcraft_engine::schematic::net_changes::{MAX_REPORT_BYTES, MAX_REPORTED_DETAIL};
        use pcbcraft_engine::{MOVE_ITEMS, PLACE_SYMBOL, net_labels};

        let g = pcbcraft_engine::schematic::GRID_NM;
        let pins = MAX_REPORTED_DETAIL + 4;
        let mut headless = Session::default();
        headless.apply("project.new", &json!({"name":"Dense net changes"})).unwrap();
        for index in 0..pins as i64 {
            let place = json!({"definition":"capacitor","x_nm":index % 8 * 16 * g,"y_nm":index / 8 * 16 * g,"rotation":0,"expected_revision":headless.revision()});
            headless.apply(PLACE_SYMBOL, &place).unwrap();
            let at = headless.project().unwrap().symbols().last().unwrap().pins().into_iter().min_by_key(|at| (at.y_nm, at.x_nm)).unwrap();
            let label = json!({"name":"VCC","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":headless.revision()});
            headless.apply(net_labels::ADD, &label).unwrap();
        }
        let labels: Vec<_> = headless.project().unwrap().net_labels().iter().map(|label| label.object_id()).collect();
        let mut live = Session::default();
        live.open_snapshot(headless.snapshot().unwrap());
        let mut editor = TestEditor(live);
        for (dx, change, nested, total) in [(-4, "split", "into", "into_count"), (4, "joined", "from", "from_count")] {
            for dry_run in [true, false] {
                let request = |revision: u64| {
                    json!({"method":"engine.execute","params":{"command":MOVE_ITEMS,"inspect":false,"params":{
                        "items":{"net_labels":labels},"dx_nm":dx * g,"dy_nm":0,
                        "disconnect":true,"dry_run":dry_run,"expected_revision":revision}}})
                };
                let headless_request = request(headless.revision());
                let answer = call_session(&mut headless, "engine.execute", &headless_request["params"]).unwrap();
                let live_revision = editor.0.revision();
                let live_answer = call_editor(&mut editor, &request(live_revision)).unwrap();
                let report = &answer["net_changes"]["connectivity"];
                assert_eq!(report, &live_answer["net_changes"]["connectivity"]);
                assert_eq!(answer["net_changes"]["net_ids"]["count"], live_answer["net_changes"]["net_ids"]["count"]);
                assert_eq!(report["truncated"], true, "{report}");
                let row = report["changes"].as_array().unwrap().iter().find(|row| row["change"] == change).unwrap();
                assert_eq!(row[nested].as_array().unwrap().len(), MAX_REPORTED_DETAIL, "{report}");
                assert!(row[total].as_u64().unwrap() >= pins as u64, "{report}");
                for reply in [&answer, &live_answer] {
                    assert!(reply["net_changes"].to_string().len() <= MAX_REPORT_BYTES);
                }
            }
        }
    }

    /// A footprint move whose complete reply, inspection plus `dragged_tracks` and
    /// `courtyard_overlaps`, would not fit the live frame is refused before publication: project,
    /// revision and Undo/Redo stay as they were. The same move fits at exactly its size,
    /// `inspect: false` still answers, and a dry run answers its reports alone without an edit.
    #[test]
    fn footprint_move_reply_limit_refuses_before_commit() {
        use pcbcraft_engine::{PLACE_FOOTPRINT, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM};

        let mut editor = TestEditor(Session::default());
        editor.0.execute("project.new", &json!({"create_board":true})).unwrap();
        let placed = editor.0.execute(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":editor.0.revision()})).unwrap();
        let symbol = placed["project"]["schematic"]["symbols"][0]["id"].clone();
        let placed = editor
            .0
            .execute(
                PLACE_FOOTPRINT,
                &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":0,"y_nm":0,"expected_revision":editor.0.revision()}),
            )
            .unwrap();
        let footprint = placed["project"]["board"]["footprints"][0]["id"].clone();
        let request = |x_nm: i64, revision: u64, inspect: bool| {
            json!({"method":"engine.execute","params":{"command":SET_FOOTPRINT_TRANSFORM,"inspect":inspect,"params":{
                "footprint":footprint,"x_nm":x_nm,"y_nm":0,"rotation":0,"expected_revision":revision}}})
        };
        let first = request(1_000_000, editor.0.revision(), true);
        let moved = call_editor(&mut editor, &first).unwrap();
        assert!(moved["project"].is_object() && moved["dragged_tracks"].is_object() && moved["courtyard_overlaps"].is_object(), "{moved}");
        let size = serde_json::to_vec(&success_reply(&first, moved)).unwrap().len();
        // Undo leaves a Redo step, so a refusal must also keep Redo available.
        editor.0.apply("edit.undo", &Value::Null).unwrap();
        let before = editor.0.snapshot().unwrap();
        let inspection = editor.0.inspect();
        assert_eq!(inspection["can_redo"], true);

        let retry = request(1_000_000, editor.0.revision(), true);
        let error = call_editor_with_commit_limit(&mut editor, &retry, size - 1, || Ok(())).unwrap_err();
        assert_eq!(error.code(), ErrorCode::CapExceeded.as_str());
        assert!(error.message().contains("`inspect: false`"), "{error}");
        assert!(Arc::ptr_eq(&before, &editor.0.snapshot().unwrap()));
        assert_eq!(editor.0.inspect(), inspection);

        let applied = call_editor_with_commit_limit(&mut editor, &retry, size, || Ok(())).unwrap();
        assert_eq!(serde_json::to_vec(&success_reply(&retry, applied.clone())).unwrap().len(), size);
        assert_eq!(applied["revision"], inspection["revision"].as_u64().unwrap() + 1);
        assert_eq!(applied["can_redo"], false);

        let bare = request(2_000_000, editor.0.revision(), false);
        let answered = call_editor_with_commit_limit(&mut editor, &bare, size - 1, || Ok(())).unwrap();
        assert_eq!(answered["revision"], applied["revision"].as_u64().unwrap() + 1);
        assert!(
            answered["dragged_tracks"].is_object() && answered["courtyard_overlaps"].is_object() && answered.get("project").is_none(),
            "{answered}"
        );

        let mut dry = request(3_000_000, editor.0.revision(), true);
        dry["params"]["params"]["dry_run"] = json!(true);
        let before = editor.0.snapshot().unwrap();
        let planned = call_editor_with_commit_limit(&mut editor, &dry, size - 1, || Ok(())).unwrap();
        assert_eq!(planned["revision"], answered["revision"]);
        assert_eq!(planned["dry_run"], true);
        assert!(planned["courtyard_overlaps"].is_object() && planned.get("project").is_none(), "{planned}");
        assert!(Arc::ptr_eq(&before, &editor.0.snapshot().unwrap()));
    }

    /// Both socket paths must reject an oversized PDF before writing the frame.
    #[test]
    fn schematic_pdf_reply_limit_includes_the_envelope() {
        let mut editor = TestEditor(Session::default());
        editor.0.apply("project.new", &json!({"name":"Power stage"})).unwrap();
        let request = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::schematic_pdf::EXPORT_PDF,"params":{}}});
        let before = editor.0.snapshot().unwrap();
        let reply = editor.0.execute(pcbcraft_engine::schematic_pdf::EXPORT_PDF, &json!({})).unwrap();
        let size = serde_json::to_vec(&success_reply(&request, reply.clone())).unwrap().len();
        for timed in [false, true] {
            let mut run = |limit| {
                let authorize = || panic!("PDF export requested commit authority");
                if timed {
                    call_editor_with_commit_limit_timed(&mut editor, &request, limit, &mut EditorTiming::default(), authorize)
                } else {
                    call_editor_with_commit_limit(&mut editor, &request, limit, authorize)
                }
            };
            let error = run(size - 1).unwrap_err();
            assert_eq!(error.code(), ErrorCode::CapExceeded.as_str());
            assert!(error.message().contains("`sheet`"));
            assert_eq!(run(size).unwrap(), reply);
        }
        assert!(Arc::ptr_eq(&before, &editor.0.snapshot().unwrap()));
    }

    /// Both socket paths refuse an IDF file pair one byte over the live frame with `cap_exceeded`
    /// and the headless route, answer it at its exact size, and leave the project untouched.
    #[test]
    fn idf_export_reply_limit_includes_the_envelope() {
        use pcbcraft_engine::{ADD_DRAWING, INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, board::idf::EXPORT_IDF, board::setup::LayerPurpose};

        let mut editor = TestEditor(Session::default());
        let apply = |session: &mut Session, command: &str, mut params: Value| {
            if command != "project.new" {
                params["expected_revision"] = json!(session.revision());
            }
            session.apply(command, &params).unwrap();
        };
        apply(&mut editor.0, "project.new", json!({"create_board":true}));
        apply(&mut editor.0, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
        let mut setup = editor.0.inspect()["project"]["board"]["setup"].clone();
        setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
        apply(&mut editor.0, SET_BOARD_SETUP, json!({"setup":setup}));
        let layers = editor.0.snapshot().unwrap().boards().next().unwrap().setup().unwrap().layers().to_vec();
        let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":20_000_000,"y_nm":0},{"x_nm":20_000_000,"y_nm":10_000_000},{"x_nm":0,"y_nm":10_000_000}]);
        apply(&mut editor.0, ADD_DRAWING, json!({"layer":outline,"points":points,"closed":true}));

        let request = json!({"method":"engine.execute","params":{"command":EXPORT_IDF,"params":{},"inspect":false}});
        let before = editor.0.snapshot().unwrap();
        let reply = editor.0.execute(EXPORT_IDF, &json!({})).unwrap();
        let size = serde_json::to_vec(&success_reply(&request, reply.clone())).unwrap().len();
        for timed in [false, true] {
            let mut run = |limit| {
                let authorize = || panic!("IDF export requested commit authority");
                if timed {
                    call_editor_with_commit_limit_timed(&mut editor, &request, limit, &mut EditorTiming::default(), authorize)
                } else {
                    call_editor_with_commit_limit(&mut editor, &request, limit, authorize)
                }
            };
            let error = run(size - 1).unwrap_err();
            assert_eq!(error.code(), ErrorCode::CapExceeded.as_str(), "timed={timed}");
            assert!(error.message().contains("pcb.export_idf") && error.message().contains("headless"), "{error}");
            assert_eq!(run(size).unwrap(), reply);
        }
        assert!(Arc::ptr_eq(&before, &editor.0.snapshot().unwrap()));
    }

    /// Both live socket paths must check the complete JSON envelope for test-point PDF plots,
    /// refusing one byte over the limit with local export guidance and answering at the exact
    /// boundary without editing the project.
    #[test]
    fn test_point_plot_reply_limit_includes_the_envelope() {
        use pcbcraft_engine::{
            ASSIGN_FOOTPRINT, EXPORT_TEST_POINT_PLOT, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, SET_TEST_POINT,
            board::update::INITIALIZE_BASELINE,
        };

        let mut editor = TestEditor(Session::default());
        let apply = |session: &mut Session, command: &str, mut params: Value| {
            if command != "project.new" {
                params["expected_revision"] = json!(session.revision());
            }
            session.apply(command, &params).unwrap();
        };
        apply(&mut editor.0, "project.new", json!({"create_board":true}));
        apply(&mut editor.0, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
        let (component, at) = {
            let project = editor.0.project().unwrap();
            let symbol = &project.symbols()[0];
            (symbol.component_id(), project.terminal_position(symbol.terminals()[0]).unwrap())
        };
        apply(&mut editor.0, pcbcraft_engine::net_labels::ADD, json!({"name":"TP1","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm}));
        let package =
            editor.0.inspect()["footprint_catalog"].as_array().unwrap().iter().find(|package| package["id"] == "resistor-0402").unwrap().clone();
        apply(
            &mut editor.0,
            ASSIGN_FOOTPRINT,
            json!({
                "component":component,
                "library":package["library"],
                "definition":package["id"],
                "definition_revision":package["revision"],
                "mapping":{"1":"2","2":"1"}
            }),
        );
        apply(&mut editor.0, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":2_000_000}));
        apply(&mut editor.0, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
        apply(&mut editor.0, INITIALIZE_BASELINE, json!({}));
        let board = editor.0.project().unwrap().board_target().unwrap().board;
        let footprint = editor.0.inspect()["project"]["board"]["footprints"][0]["id"].clone();
        apply(
            &mut editor.0,
            SET_TEST_POINT,
            json!({"board":board,"target":{"kind":"pad","footprint":footprint,"pad":"2"},"purpose":"fabrication","sides":"top"}),
        );

        let params = json!({"board":board,"purpose":"fabrication"});
        let request = json!({"method":"engine.execute","params":{"command":EXPORT_TEST_POINT_PLOT,"params":params}});
        let before = editor.0.snapshot().unwrap();
        let reply = editor.0.execute(EXPORT_TEST_POINT_PLOT, &params).unwrap();
        let size = serde_json::to_vec(&success_reply(&request, reply.clone())).unwrap().len();
        for timed in [false, true] {
            let mut run = |limit| {
                let authorize = || panic!("test-point plot export requested commit authority");
                if timed {
                    call_editor_with_commit_limit_timed(&mut editor, &request, limit, &mut EditorTiming::default(), authorize)
                } else {
                    call_editor_with_commit_limit(&mut editor, &request, limit, authorize)
                }
            };
            let error = run(size - 1).unwrap_err();
            assert_eq!(error.code(), ErrorCode::CapExceeded.as_str());
            assert!(error.message().contains("16 MiB"), "{error}");
            assert!(error.message().contains("Plot Test Points") && error.message().contains("headless"), "{error}");
            assert_eq!(run(size).unwrap(), reply);
        }
        assert!(Arc::ptr_eq(&before, &editor.0.snapshot().unwrap()));
    }

    /// A zone fill inspection is checked as the complete live frame, its status diagnostics and
    /// geometry included: one byte under the reply's size it is refused with `cap_exceeded` and
    /// guidance, at its exact size it answers, and the refusal leaves the project untouched.
    #[test]
    fn zone_fill_inspection_reply_limit_covers_the_complete_reply() {
        use pcbcraft_engine::{
            ADD_DRAWING, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, REFILL_ZONES,
            board::{fill::INSPECT_FILL, setup::LayerPurpose, zones},
        };

        let mut editor = TestEditor(Session::default());
        let apply = |session: &mut Session, command: &str, mut params: Value| {
            if command != "project.new" {
                params["expected_revision"] = json!(session.revision());
            }
            session.apply(command, &params).unwrap();
        };
        apply(&mut editor.0, "project.new", json!({"create_board":true}));
        for x in [0, 25_400_000] {
            apply(&mut editor.0, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
        }
        apply(&mut editor.0, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
        apply(&mut editor.0, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
        let snapshot = editor.0.snapshot().unwrap();
        let nets = snapshot.inspect_net_registry().unwrap();
        let layers = snapshot.boards().next().unwrap().setup().unwrap().layers().to_vec();
        let copper = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
        let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let points = json!([{"x_nm":-10_000_000,"y_nm":-10_000_000},{"x_nm":40_000_000,"y_nm":-10_000_000},{"x_nm":40_000_000,"y_nm":10_000_000},{"x_nm":-10_000_000,"y_nm":10_000_000}]);
        apply(&mut editor.0, ADD_DRAWING, json!({"layer":outline,"points":points,"closed":true}));
        apply(&mut editor.0, zones::ADD_ZONE, json!({"layer":copper,"target":{"kind":"derived","anchor":nets["nets"][0]["anchor"]},"points":points}));
        let poured = editor.0.execute(REFILL_ZONES, &json!({})).unwrap();
        assert_eq!(poured["zone_fill"]["result"]["state"], "ready", "{poured}");

        for params in [json!({}), json!({"geometry":true})] {
            let request = json!({"method":"engine.execute","params":{"command":INSPECT_FILL,"params":params}});
            let reply = call_editor(&mut editor, &request).unwrap();
            assert!(reply["zone_fill"]["result"]["zones"].is_array(), "{reply}");
            assert_eq!(reply["zone_fill"]["result"].get("geometry").is_some(), params["geometry"] == true, "{reply}");
            let size = serde_json::to_vec(&success_reply(&request, reply.clone())).unwrap().len();
            let before = editor.0.snapshot().unwrap();
            let revision = editor.0.revision();

            let error = call_editor_with_commit_limit(&mut editor, &request, size - 1, || panic!("a query requested commit authority")).unwrap_err();
            assert_eq!(error.code(), ErrorCode::CapExceeded.as_str(), "{params}");
            assert!(error.message().contains("`max_points`") && error.message().contains("`region`"), "{error}");
            assert!(Arc::ptr_eq(&before, &editor.0.snapshot().unwrap()));
            assert_eq!(editor.0.revision(), revision);

            let answered = call_editor_with_commit_limit(&mut editor, &request, size, || panic!("a query requested commit authority")).unwrap();
            assert_eq!(answered, reply, "{params}");
        }
    }

    /// Package completion enforces the exact live frame cap before publication and on dry runs,
    /// leaving revision, snapshot and Undo history untouched when an Apply is refused.
    #[test]
    fn package_completion_reply_limit_matches_frame_cap_and_refuses_before_commit() {
        use pcbcraft_engine::{COMPLETE_PACKAGES, PLACE_SYMBOL, library::sources};

        let request = json!({"method":"engine.execute","params":{"command":COMPLETE_PACKAGES,"params":{"scope":"project"}}});
        let overhead = serde_json::to_vec(&json!({"result":{"revision":1,"changes":[""],"skipped":[]}})).unwrap().len();
        for (extra, accepted) in [(0, true), (1, false)] {
            let report = json!({"revision":1,"changes":["x".repeat(MAX_REPLY_BYTES - overhead + extra)],"skipped":[]});
            let mut frame = serde_json::to_vec(&success_reply(&request, report.clone())).unwrap();
            assert_eq!(frame.len() <= MAX_REPLY_BYTES, accepted);
            for effectful in [true, false] {
                let checked = check_package_completion_reply_size(&request, &report, effectful);
                if accepted {
                    checked.unwrap();
                } else {
                    let error = checked.unwrap_err();
                    assert_eq!(error.code(), ErrorCode::CapExceeded.as_str());
                    assert!(error.message().contains("16 MiB"), "{error}");
                }
            }
            frame.push(b'\n');
            let parsed = craft_control::read_frame(&mut std::io::Cursor::new(frame), MAX_REPLY_BYTES).unwrap();
            assert_eq!(matches!(parsed, Some(craft_control::Frame::Message(_))), accepted);
        }

        let mut editor = TestEditor(Session::default());
        editor.0.apply("project.new", &json!({})).unwrap();
        editor
            .0
            .execute(
                sources::LOAD,
                &json!({"source":"completion-test","documents":{
                    "library.json":include_str!("../../../examples/native-parts/library.json"),
                    "symbols/dual.json":include_str!("../../../examples/native-parts/symbols/dual-amplifier.json"),
                }}),
            )
            .unwrap();
        let definition = editor.0.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
        let digest = sources::symbol_digest(&definition).unwrap();
        for (unit, x) in [("a", 0), ("b", 25_400_000)] {
            editor
                .0
                .apply(
                    PLACE_SYMBOL,
                    &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,
                        "definition_digest":digest,"unit":unit,"x_nm":x,"y_nm":0,"expected_revision":editor.0.revision()}),
                )
                .unwrap();
        }
        let before_rename = editor.0.snapshot().unwrap();
        editor.0.apply("project.rename", &json!({"name":"Prior edit"})).unwrap();
        let before = editor.0.snapshot().unwrap();
        let revision = editor.0.revision();
        let mut authorized = false;

        let dry_run = json!({"method":"engine.execute","params":{"command":COMPLETE_PACKAGES,"params":{
            "scope":"project","dry_run":true,"expected_revision":revision}}});
        let dry_err = call_editor_with_commit_limit(&mut editor, &dry_run, 64, || {
            authorized = true;
            Ok(())
        })
        .unwrap_err();
        assert_eq!(dry_err.code(), ErrorCode::CapExceeded.as_str());
        assert!(dry_err.message().contains("preview") && dry_err.message().contains("16 MiB"), "{dry_err}");
        assert!(!authorized);
        assert_eq!(editor.0.revision(), revision);

        let apply = json!({"method":"engine.execute","params":{"command":COMPLETE_PACKAGES,"params":{
            "scope":"project","dry_run":false,"expected_revision":revision}}});
        let apply_err = call_editor_with_commit_limit(&mut editor, &apply, 64, || {
            authorized = true;
            Ok(())
        })
        .unwrap_err();
        assert_eq!(apply_err.code(), ErrorCode::CapExceeded.as_str());
        assert!(apply_err.message().contains("no edit was applied"), "{apply_err}");
        assert!(!authorized);
        assert_eq!(editor.0.revision(), revision);
        assert!(Arc::ptr_eq(&before, &editor.0.snapshot().unwrap()));

        // Undo reverts the prior rename rather than a phantom package completion step.
        editor.0.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before_rename, &editor.0.snapshot().unwrap()));
        editor.0.apply("edit.redo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &editor.0.snapshot().unwrap()));
        let redo_revision = editor.0.revision();

        let ok = call_editor_with_commit_limit(
            &mut editor,
            &json!({"method":"engine.execute","params":{"command":COMPLETE_PACKAGES,"params":{
                "scope":"project","dry_run":false,"expected_revision":redo_revision}}}),
            MAX_REPLY_BYTES,
            || {
                authorized = true;
                Ok(())
            },
        )
        .unwrap();
        assert!(authorized);
        assert_eq!(ok["changes"].as_array().unwrap().len(), 1);
        assert_eq!(ok["revision"], redo_revision + 1);
        assert_eq!(editor.0.revision(), redo_revision + 1);
    }

    /// Live `library.available_revisions` enforces the reply byte limit without requesting commit
    /// authority, leaving project state, Undo history and any pending adoption review intact.
    #[test]
    fn library_available_revisions_reply_limit_refuses_without_authorization() {
        use pcbcraft_engine::{PLACE_SYMBOL, library::sources};

        let mut editor = TestEditor(Session::default());
        editor.0.apply("project.new", &json!({})).unwrap();
        let manifest = include_str!("../../../examples/native-parts/library.json");
        let symbol_r1 = include_str!("../../../examples/native-parts/symbols/dual-amplifier.json");
        editor
            .0
            .execute(sources::LOAD, &json!({"source":"adoption-limit-test","documents":{"library.json":manifest,"symbols/dual-r1.json":symbol_r1}}))
            .unwrap();
        let definition = editor.0.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
        let digest = sources::symbol_digest(&definition).unwrap();
        editor
            .0
            .apply(
                PLACE_SYMBOL,
                &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,
                    "definition_digest":digest,"unit":"a","x_nm":0,"y_nm":0,"expected_revision":editor.0.revision()}),
            )
            .unwrap();
        let mut symbol_r2: Value = serde_json::from_str(symbol_r1).unwrap();
        symbol_r2["revision"] = json!(2);
        symbol_r2["name"] = json!("Illustrative dual amplifier updated");
        editor
            .0
            .execute(
                sources::LOAD,
                &json!({"source":"adoption-limit-test","documents":{
                    "library.json":manifest,
                    "symbols/dual-r1.json":symbol_r1,
                    "symbols/dual-r2.json":symbol_r2.to_string(),
                }}),
            )
            .unwrap();
        let instance = editor.0.project().unwrap().components().next().unwrap().id();
        let before_rename = editor.0.snapshot().unwrap();
        editor.0.apply("project.rename", &json!({"name":"Prior edit"})).unwrap();
        let before = editor.0.snapshot().unwrap();
        let revision = editor.0.revision();

        let preview = call_editor(
            &mut editor,
            &json!({"method":"engine.execute","params":{"command":PREVIEW_ADOPTION,"params":{
                "instances":[instance],"expected_revision":revision}}}),
        )
        .unwrap();
        assert_eq!(preview["changes"][0]["to"]["revision"], 2);

        let request = json!({"method":"engine.execute","params":{"command":AVAILABLE_REVISIONS,"params":{}}});
        let report = call_editor(&mut editor, &request).unwrap();
        assert_eq!(report["outdated_instances"], json!([instance]));
        let exact_size = serde_json::to_vec(&success_reply(&request, report.clone())).unwrap().len();

        let mut authorized = false;
        let err = call_editor_with_commit_limit(&mut editor, &request, exact_size - 1, || {
            authorized = true;
            Ok(())
        })
        .unwrap_err();
        assert_eq!(err.code(), ErrorCode::CapExceeded.as_str());
        assert!(err.message().contains("16 MiB"), "{err}");
        assert!(!authorized);
        assert_eq!(editor.0.revision(), revision);
        assert!(Arc::ptr_eq(&before, &editor.0.snapshot().unwrap()));

        let ok = call_editor_with_commit_limit(&mut editor, &request, exact_size, || {
            authorized = true;
            Ok(())
        })
        .unwrap();
        assert!(!authorized);
        assert_eq!(ok, report);
        assert_eq!(editor.0.revision(), revision);
        assert!(Arc::ptr_eq(&before, &editor.0.snapshot().unwrap()));

        // Pending adoption preview survives both refused and accepted discovery queries.
        let applied = call_editor_with_commit_limit(
            &mut editor,
            &json!({"method":"engine.execute","params":{"command":APPLY_ADOPTION,"params":{
                "instances":[instance],"expected_revision":revision,"preview":preview["preview"]}}}),
            MAX_REPLY_BYTES,
            || {
                authorized = true;
                Ok(())
            },
        )
        .unwrap();
        assert!(authorized);
        assert_eq!(applied["applied"], true);
        assert_eq!(editor.0.revision(), revision + 1);

        // Undo reverts the adoption and then the prior rename, with no phantom discovery step.
        editor.0.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &editor.0.snapshot().unwrap()));
        editor.0.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before_rename, &editor.0.snapshot().unwrap()));
    }

    /// `app.preview_step` returns its top-level `step_reference` start acknowledgment with both
    /// `inspect: false` and `inspect: true`, and compacts an oversized editor inspection inside
    /// `MAX_REPLY_BYTES` instead of failing with `no_reply`.
    #[test]
    fn preview_step_window_ack_survives_inspect_false_and_oversized_inspection() {
        struct PreviewAckEditor {
            session: Session,
            next_id: u64,
        }
        impl Editor for PreviewAckEditor {
            fn session(&mut self) -> &mut Session {
                &mut self.session
            }
            fn refusal(&self, _command: &str) -> Option<String> {
                None
            }
            fn window_commands(&self) -> Vec<Value> {
                Vec::new()
            }
            fn inspect(&self) -> Value {
                json!({
                    "revision": self.session.revision(),
                    "views": [{"id": 3, "workspace": "render"}],
                    "windows": [{"id": 1}],
                })
            }
            fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), Failure> {
                Ok(())
            }
            /// Return a synthetic `step_reference` start ack for `app.preview_step` (advancing
            /// `next_id`), a settled status payload for `app.inspect_step`, and `None` for other
            /// window commands.
            fn run_window_command_result(&mut self, id: &str, params: &Value) -> Result<Option<Value>, Failure> {
                if id == "app.preview_step" {
                    let request_id = self.next_id;
                    self.next_id += 1;
                    return Ok(Some(json!({
                        "step_reference": {"view": params["view"], "request_id": request_id, "pending": true}
                    })));
                }
                if id == "app.inspect_step" {
                    return Ok(Some(json!({
                        "step_reference": {
                            "view": params["view"],
                            "source": null,
                            "occurrences": null,
                            "bounds": null,
                            "request_id": self.next_id.saturating_sub(1),
                            "pending": false,
                            "progress": null,
                            "error": null,
                        }
                    })));
                }
                Ok(None)
            }
        }

        let mut editor = PreviewAckEditor { session: Session::default(), next_id: 41 };
        editor.session.apply("project.new", &json!({})).unwrap();
        let rev = editor.session.revision();

        // Untimed inspect: false returns revision + step_reference.
        let req_compact = json!({
            "method": "engine.execute",
            "params": {"command": "app.preview_step", "inspect": false, "params": {"view": 3, "path": "/tmp/a.step"}},
        });
        let compact = call_editor(&mut editor, &req_compact).unwrap();
        assert_eq!(compact, json!({"revision": rev, "step_reference": {"view": 3, "request_id": 41, "pending": true}}));

        // Timed inspect: true merges step_reference alongside editor inspection.
        let req_full = json!({"method":"engine.execute","params":{"command":"app.preview_step","params":{"view":3,"path":"/tmp/a.step"}}});
        let mut timing = EditorTiming::default();
        let full = call_editor_with_commit_limit_timed(&mut editor, &req_full, MAX_REPLY_BYTES, &mut timing, || Ok(())).unwrap();
        assert_eq!(full["revision"], rev);
        assert_eq!(full["step_reference"], json!({"view": 3, "request_id": 42, "pending": true}));
        assert!(full["views"].is_array());

        // Compact polling with app.inspect_step returns revision + step_reference without views.
        let inspect_compact = call_editor(
            &mut editor,
            &json!({"method": "engine.execute", "params": {"command": "app.inspect_step", "inspect": false, "params": {"view": 3}}}),
        )
        .unwrap();
        assert_eq!(inspect_compact["revision"], rev);
        assert_eq!(inspect_compact["step_reference"]["view"], 3);
        assert_eq!(inspect_compact["step_reference"]["request_id"], 42);
        assert_eq!(inspect_compact["step_reference"]["pending"], false);
        assert!(inspect_compact.get("views").is_none());

        // Frame encoding keeps normal replies intact and compacts oversized inspections for both
        // app.preview_step and app.inspect_step.
        #[cfg(not(target_arch = "wasm32"))]
        for command in ["app.preview_step", "app.inspect_step"] {
            let mut small = json!({"result": full.clone()});
            let small_bytes = inspected_edit_frame("engine.execute", Some(command), &mut small).unwrap().unwrap();
            let decoded: Value = serde_json::from_slice(&small_bytes).unwrap();
            assert_eq!(decoded["result"]["step_reference"], json!({"view": 3, "request_id": 42, "pending": true}));
            assert!(decoded["result"].get("inspection_omitted").is_none());

            let mut oversized = json!({
                "result": {
                    "revision": rev,
                    "step_reference": {"view": 3, "request_id": 42, "pending": true},
                    "views": [{"padding": "x".repeat(MAX_REPLY_BYTES)}],
                },
                "warnings": [{"message": "notice"}],
            });
            let bytes = inspected_edit_frame("engine.execute", Some(command), &mut oversized).unwrap().unwrap();
            assert!(bytes.len() <= MAX_REPLY_BYTES);
            let decoded: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                decoded["result"],
                json!({
                    "revision": rev,
                    "step_reference": {"view": 3, "request_id": 42, "pending": true},
                    "inspection_omitted": true,
                })
            );
            assert_eq!(decoded["warnings"], json!([{"message": "notice"}]));

            // If warnings alone also exceed the limit, drop warnings and flag warnings_omitted.
            let mut oversized_warnings = json!({
                "result": {
                    "revision": rev,
                    "step_reference": {"view": 3, "request_id": 42, "pending": true},
                    "views": [],
                },
                "warnings": [{"message": "w".repeat(MAX_REPLY_BYTES)}],
            });
            let bytes = inspected_edit_frame("engine.execute", Some(command), &mut oversized_warnings).unwrap().unwrap();
            assert!(bytes.len() <= MAX_REPLY_BYTES);
            let decoded: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                decoded["result"],
                json!({
                    "revision": rev,
                    "step_reference": {"view": 3, "request_id": 42, "pending": true},
                    "inspection_omitted": true,
                    "warnings_omitted": true,
                })
            );
            assert!(decoded.get("warnings").is_none());
        }
    }
}
