//! MCP tool definitions and dispatch. Every tool wraps an engine or window command, or an inspection.

use std::sync::Arc;

use pcbcraft_engine::{
    SessionScope,
    command_search::{TOP_SEARCH_DETAIL_LIMIT, search_descriptors},
    error_codes::ErrorCode,
};
use serde_json::{Value, json};

#[cfg(not(target_arch = "wasm32"))]
use crate::timing::elapsed_ns;
use crate::{
    Failure,
    backend::{Backend, Catalog, headless_only_refusal, is_window_command, needs_live_editor},
    compact::{COMPACT_LIST_BUDGET, compact_list_admitted, continuation},
    timing::PhaseDetails,
};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

/// Most command IDs accepted in one `describe_commands` call.
pub const MAX_DESCRIBE_COMMANDS: usize = 64;

/// Tool name for ordered command batches (RFC `docs/RFC/plugin-host.md` §11 question 8).
pub const EXECUTE_BATCH: &str = "engine.execute_batch";

/// Most steps accepted in one `engine.execute_batch` call.
pub const MAX_BATCH_STEPS: usize = 256;

/// What a tool may do, for the client's approval prompts (MCP tool annotations). Clients that
/// auto-approve on these hints must not be told less than the truth.
#[derive(Clone, Copy)]
enum Effect {
    /// Only looks.
    ReadOnly,
    /// Changes the project or operates a live UI, which can reach file/close controls.
    Edits,
}

fn tool_with_schema(name: &str, title: &str, desc: &str, input_schema: Value, effect: Effect) -> Value {
    let read_only = matches!(effect, Effect::ReadOnly);
    json!({
        "name": name,
        "title": title,
        "description": desc,
        "inputSchema": input_schema,
        "annotations": {"title": title, "readOnlyHint": read_only, "destructiveHint": !read_only, "idempotentHint": read_only, "openWorldHint": false},
    })
}

fn tool(name: &str, title: &str, desc: &str, props: Value, required: &[&str], effect: Effect) -> Value {
    tool_with_schema(name, title, desc, json!({"type": "object", "properties": props, "required": required, "additionalProperties": false}), effect)
}

/// Every tool, as `tools/list` gives them.
pub fn tool_definitions() -> Vec<Value> {
    vec![
        tool(
            "list_commands",
            "List commands",
            "Every available command, with its summary and parameters. Set `detail` to false for a compact list. Without a filter it stays within 40,000 characters: the most used commands with IDs and opening summary sentences, then less common ones with IDs and titles, then lines such as `{\"namespace\": \"pcb\", \"more\": 12, \"summary\": \"12 more pcb commands: use search\"}` that count the rest, which `filter` finds and `describe_commands` describes. Pass `structuredContent.next_cursor` as `cursor` without a filter to continue through opening summaries, including title-only previews. Stop when absent; on `catalog_changed`, omit both `cursor` and `if_none_match` to restart from the first page. With a filter, every hit carries its ID and opening summary sentence. `describe_command` gives the full descriptor for one command, and `describe_commands` describes several in one call. `filter` runs ranked keyword and EDA-synonym search across command IDs, titles and summaries and returns hits in ranked order; unless `detail` is false, the top 5 hits carry full summaries and parameter schemas (compact summaries for further hits) so a discovered command can be invoked in one round trip. A command this session refuses with `out_of_scope` carries `\"allowed\": false`; set `allowed_only` to true to leave those out. A second part gives the command API version, the catalog revision, the session scope and the optional features this build offers. Set `if_none_match` to a catalog revision you already hold: while it is still current and no `filter` is set, the reply is only `{\"unchanged\": true, \"catalog_revision\": ...}` (with `scope` in a scoped session), so reuse the list you have; a filtered search always returns its hits.",
            json!({"filter": {"type": "string"}, "detail": {"type": "boolean", "default": true}, "allowed_only": {"type": "boolean", "default": false}, "if_none_match": {"type": "string"}, "cursor": {"type": "string"}}),
            &[],
            Effect::ReadOnly,
        ),
        tool(
            "describe_command",
            "Describe a command",
            "One command's summary and parameters. A command this session refuses with `out_of_scope` carries `\"allowed\": false`.",
            json!({"command": {"type": "string"}}),
            &["command"],
            Effect::ReadOnly,
        ),
        tool(
            "describe_commands",
            "Describe commands",
            "Full summaries and parameters for up to 64 commands in one call (use smaller batches when the client caps tool output size), returned in the requested order. A command this session refuses with `out_of_scope` carries `\"allowed\": false`. Unknown or unavailable IDs return per-entry errors without failing unrelated valid IDs. A second part gives the command API version, the catalog revision, the session scope and the optional features this build offers.",
            json!({"commands": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": MAX_DESCRIBE_COMMANDS}}),
            &["commands"],
            Effect::ReadOnly,
        ),
        tool(
            "execute",
            "Run a command",
            "Run a project or live-window command. ui. commands locate controls or send ordinary input, which can edit, save or close documents; input returns a ticket to poll with ui.inspect. Other window commands (view., window., arrangement., app., file.) answer with the editor; set inspect to false for only the revision. Project edits answer with the project or just the revision. Board-update, annotation and sheet-split previews return review data even with inspect set to false. Optionally pin `version` to the discovered command API version. Successful use of deprecated commands or parameters adds warnings.",
            json!({"command": {"type": "string"}, "params": {"type": "object"}, "inspect": {"type": "boolean", "default": true}, "version": {"type": "integer", "minimum": 1}}),
            &["command"],
            Effect::Edits,
        ),
        #[cfg(not(target_arch = "wasm32"))]
        tool_with_schema(
            crate::design_check::METHOD,
            "Run a cancellable PCB design check",
            "Start pcb.check_design with optional command params, then poll or cancel with the returned job ticket. Poll reports the current stage or the finished design_check. Nothing is saved or edited.",
            crate::design_check::input_schema(),
            Effect::ReadOnly,
        ),
        tool(
            "cross_probe",
            "Find the linked schematic pin or board pad",
            "Provide either terminal or pad using the address shown by inspect_project. From a paged terminal row pass its endpoint as terminal, without the sheet.",
            json!({"terminal": {"type":"object"}, "pad": {"type":"object"}}),
            &[],
            Effect::ReadOnly,
        ),
        tool(
            "resolve_counterparts",
            "Resolve all linked pins and pads",
            "Read complete accepted pin/pad correspondence or an explicit unavailable status at expected_revision. Source is a terminal with project/sheet/symbol/terminal, or a pad with project/board/footprint/pad; include kind: terminal or pad. Does not apply pending board updates.",
            json!({"source":pcbcraft_engine::board::correspondence::Source::schema(),"expected_revision":{"type":"integer","minimum":0}}),
            &["source", "expected_revision"],
            Effect::ReadOnly,
        ),
        tool(
            "inspect_project",
            "Inspect the project",
            "The open project and whether undo and redo can run. `board_view` places board footprints: `compatibility` (default) under `project.board`, `boards` under each `project.boards[]` entry without that copy, or `both`. `effective_fields: true` adds each schematic symbol's drawn fields with their sheet position, rotation and justification, including fields at the library default.",
            json!({
                "board_view": {"type": "string", "enum": pcbcraft_engine::board::projection::BoardProjection::NAMES, "default": "compatibility"},
                "effective_fields": {"type": "boolean", "default": false}
            }),
            &[],
            Effect::ReadOnly,
        ),
        tool(
            "inspect_project_page",
            "Read one project inspection page",
            "Select a collection with kind, or use summary for fixed-size hex chunks without page_size. Pass next_cursor unchanged to continue.",
            json!({
                "kind": {"type": "string", "enum": ["summary", "terminal", "track", "via"]},
                "page_size": {"type": "integer", "minimum": 1, "maximum": pcbcraft_engine::inspection_page::MAX_PAGE_SIZE},
                "cursor": {"type": "object"}
            }),
            &["kind"],
            Effect::ReadOnly,
        ),
        tool(
            "inspect_editor",
            "Inspect the editor",
            "The open editor's windows, views (with the IDs window commands take), panels, selection, camera and settings. Needs a live editor.",
            json!({}),
            &[],
            Effect::ReadOnly,
        ),
    ]
}

/// The headless-only ordered batch tool, listed only when the serving backend supports it.
pub(crate) fn batch_tool_definition() -> Value {
    tool(
        EXECUTE_BATCH,
        "Run a command batch",
        "Run 1 to 256 allowlisted commands in order inside one transaction (headless sessions only in this release). All steps succeed together as one Undo/Redo step, or the first failing step rolls back everything and marks later steps `not_run`. A reads-only batch adds no history (`committed: false`). `annotate.preview` is display-only (`display_only: true`, no approval token) and `annotate.apply` is excluded; run both via `execute` to apply annotation changes. Set dry_run to preview net changes by kind without committing. MCP cancellation rolls back and reports stopped_at. Returns `{revision, committed, steps: [{index, command, ok, result | error | not_run}]}` (plus `warnings` in a second text part and `structuredContent.warnings` when models cannot be embedded); each step result is bounded to 4 KiB and the total batch reply to 256 KiB (larger step results become `{truncated: true, bytes}`).",
        json!({
            "expected_revision": {"type": "integer", "minimum": 0},
            "dry_run": {"type": "boolean", "default": false},
            "steps": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_BATCH_STEPS,
                "items": {
                    "type": "object",
                    "properties": {
                        "command": {"type": "string"},
                        "args": {"type": "object"}
                    },
                    "required": ["command"],
                    "additionalProperties": false
                }
            }
        }),
        &["steps"],
        Effect::Edits,
    )
}

/// Check a call against its tool's schema: no unknown arguments, required ones there, right types.
pub(crate) fn check_arguments(name: &str, args: &Value) -> Result<(), String> {
    let tools = tool_definitions();
    let batch_tool = (name == EXECUTE_BATCH).then(batch_tool_definition);
    let tool = tools.iter().find(|t| t["name"] == name).or(batch_tool.as_ref()).ok_or_else(|| format!("unknown tool `{name}`"))?;
    let args = args.as_object().ok_or("arguments must be an object")?;
    let schema = &tool["inputSchema"];
    for (key, value) in args {
        let kind = schema["properties"][key]["type"].as_str().ok_or_else(|| {
            if name == EXECUTE_BATCH && key.len() > 128 {
                let mut end = 128;
                while end > 0 && !key.is_char_boundary(end) {
                    end -= 1;
                }
                format!("`{name}` has no argument `{}`", &key[..end])
            } else {
                format!("`{name}` has no argument `{key}`")
            }
        })?;
        let fits = match kind {
            "string" => value.is_string(),
            "object" => value.is_object(),
            "boolean" => value.is_boolean(),
            "integer" => value.is_i64() || value.is_u64(),
            "array" => value.is_array(),
            _ => false,
        };
        if !fits {
            return Err(format!("`{key}` must be of type {kind}"));
        }
        if name == "execute" && key == "version" && value.as_u64().is_none_or(|version| version == 0) {
            return Err("`version` must be a positive integer".into());
        }
        if name == EXECUTE_BATCH && key == "expected_revision" && value.as_u64().is_none() {
            return Err("`expected_revision` must be a non-negative integer".into());
        }
        if name == "describe_commands" && key == "commands" {
            parse_command_ids(value)?;
        }
    }
    for key in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if !args.contains_key(key) {
            return Err(format!("`{name}` needs `{key}`"));
        }
    }
    Ok(())
}

fn text(value: &Value) -> Value {
    json!({"content": [{"type": "text", "text": value.to_string()}]})
}

/// The command list as clients have always read it, followed by the command API version, the
/// revision of the whole unfiltered catalog, the optional features this build offers and
/// the session scope when the backend has one. The structured result carries the same metadata
/// with the listed commands under `commands`, so a client that reads only `structuredContent`
/// still sees the requested list (#860).
pub(crate) fn listing(commands: Value, catalog: &Catalog, scope: Option<SessionScope>) -> Value {
    let mut about = about(catalog, scope);
    let text = about.to_string();
    let first = commands.to_string();
    about["commands"] = commands;
    json!({
        "content": [{"type": "text", "text": first}, {"type": "text", "text": text}],
        "structuredContent": about,
    })
}

/// The metadata part of a [`listing`]: the serving backend's command API metadata, the revision
/// of the whole unfiltered catalog and the session scope when the backend has one.
pub(crate) fn about(catalog: &Catalog, scope: Option<SessionScope>) -> Value {
    let mut about = catalog.metadata().clone();
    about["catalog_revision"] = Value::String(catalog.revision().to_owned());
    if let Some(scope) = scope {
        about["scope"] = json!(scope.as_str());
    }
    about
}

/// A command's descriptor without its parameters and title, and with only the first sentence of
/// its summary; `describe_command` gives the rest. Full descriptors for the whole live catalog
/// exceed what agents whose clients cannot open long tool results can read (#636).
pub(crate) fn brief(command: &Value) -> Value {
    let mut command = command.clone();
    if let Some(fields) = command.as_object_mut() {
        fields.remove("params");
        fields.remove("title");
        if let Some(Value::String(summary)) = fields.get_mut("summary")
            && let Some(end) = summary.find(". ")
        {
            summary.truncate(end + 1);
        }
    }
    command
}

/// Mark a descriptor the session refuses with `"allowed": false`, the answer `execute` gives
/// as `out_of_scope`, using the backend's admission check. Admitted commands stay unchanged,
/// as does every command when the backend attests no scope, as a live editor does not.
pub(crate) fn mark_refused(command: &mut Value, admits: &dyn Fn(&str) -> bool) {
    let refused = command["id"].as_str().is_some_and(|id| !admits(id));
    if refused {
        command["allowed"] = Value::Bool(false);
    }
}

/// A failed command is a tool result the agent can read, not a protocol error. The message
/// stays the first text part as clients have always read it; the second part and the
/// structured result carry the stable code and details.
pub(crate) fn failure(failure: &Failure) -> Value {
    failure_content(failure.message(), &json!({"error": failure.to_json()}))
}

fn failure_content(message: &str, error: &Value) -> Value {
    json!({
        "isError": true,
        "content": [{"type": "text", "text": message}, {"type": "text", "text": error.to_string()}],
        "structuredContent": error,
    })
}

/// Charge the actual MCP tool result, not just the engine body. Replacing a JSON subtree
/// saves its escaped size in text plus its compact size when structured content is present.
fn batch_reply(result: Result<(Value, Vec<Value>), Failure>) -> Value {
    const LIMIT: usize = 256 * 1024;
    let (mut body, mut warnings, message) = match result {
        Ok((body, warnings)) => (body, warnings, None),
        Err(error) => (json!({"error": error.to_json()}), Vec::new(), Some(error.message().to_owned())),
    };
    let render = |body: &Value, warnings: &[Value]| match &message {
        Some(message) => failure_content(message, body),
        None => text_with_warnings(body, warnings.to_vec()),
    };
    let reply = render(&body, &warnings);
    let mut excess = reply.to_string().len().saturating_sub(LIMIT);
    if excess == 0 {
        return reply;
    }

    let duplicated = message.is_some() || !warnings.is_empty();
    let cost = |raw: &str| Value::String(raw.to_owned()).to_string().len() + if duplicated { raw.len() } else { 0 };
    let steps = if message.is_some() { body.pointer_mut("/error/details/steps") } else { body.get_mut("steps") };
    if let Some(steps) = steps.and_then(Value::as_array_mut) {
        for step in steps.iter_mut().rev() {
            let Some(result) = step.get_mut("result") else { continue };
            if result["truncated"] == true && result["bytes"].is_u64() && result.as_object().is_some_and(|obj| obj.len() == 2) {
                continue;
            }
            let raw = result.to_string();
            let marker = json!({"truncated": true, "bytes": raw.len()});
            let saved = cost(&raw).saturating_sub(cost(&marker.to_string()));
            if saved > 0 {
                *result = marker;
                excess = excess.saturating_sub(saved);
                if excess == 0 {
                    break;
                }
            }
        }
    }
    // Only publication warnings can overflow the remaining bounded step/status envelope.
    if excess > 0 && !warnings.is_empty() {
        warnings = vec![json!({"truncated": true, "count": warnings.len()})];
    }
    render(&body, &warnings)
}

/// Validate a bounded, non-empty array of command ID strings for `describe_commands`.
fn parse_command_ids(value: &Value) -> Result<Vec<&str>, String> {
    let Some(items) = value.as_array() else {
        return Err("`commands` must be of type array".into());
    };
    if items.is_empty() {
        return Err("`commands` must contain at least one command ID".into());
    }
    if items.len() > MAX_DESCRIBE_COMMANDS {
        return Err(format!("`commands` accepts at most {MAX_DESCRIBE_COMMANDS} command IDs"));
    }
    items.iter().map(|item| item.as_str().ok_or_else(|| "every entry in `commands` must be a string".to_owned())).collect()
}

/// Why a command ID absent from the backend's catalog could not be described.
fn missing_command(backend: &dyn Backend, id: &str) -> Failure {
    if is_window_command(id) && !backend.has_live_editor() {
        needs_live_editor(&format!("`{id}`"))
    } else if pcbcraft_engine::headless_only(id) && backend.has_live_editor() {
        headless_only_refusal(id)
    } else {
        Failure::new(ErrorCode::UnknownCommand, format!("unknown command `{id}`"))
    }
}

/// Describe a command from the backend's own discovery, so a live editor's window commands are
/// described too. The first text part contains the catalog descriptor, with `"allowed": false`
/// when the session refuses the command. A scoped session sends scope as a second text part
/// and puts the same descriptor under `command` beside `scope` in the structured result (#860).
/// An unscoped session sends the descriptor as text. A missing window command in a headless
/// session reports that it needs the live editor, a headless-only command in a live editor
/// reports `unavailable`, and other missing IDs report `unknown_command`.
fn describe_command(backend: &mut dyn Backend, id: &str, recorder: &mut Recorder<'_>) -> Value {
    let catalog = read_catalog(backend, recorder);
    measure(recorder, serialize_slot, || described(&*backend, id, catalog).unwrap_or_else(|error| failure(&error)))
}

/// The `describe_command` result for `id` from the discovered `catalog`.
fn described(backend: &dyn Backend, id: &str, catalog: Result<Arc<Catalog>, Failure>) -> Result<Value, Failure> {
    let catalog = catalog?;
    match catalog.get(id) {
        Some(command) => Ok(match backend.scope() {
            Some(scope) => {
                let mut command = command.clone();
                mark_refused(&mut command, &|id| backend.admits_command(id));
                let about = json!({"scope":scope.as_str()});
                json!({
                    "content": [{"type":"text","text":command.to_string()}, {"type":"text","text":about.to_string()}],
                    "structuredContent": {"command": command, "scope": scope.as_str()},
                })
            }
            None => text(command),
        }),
        None => Err(missing_command(backend, id)),
    }
}

/// Describe several commands in one round trip against a single fetch of the backend's catalog.
/// Results stay in the requested order: found commands carry the same descriptor and optional
/// `"allowed": false` annotation as [`describe_command`], while missing or unavailable IDs carry
/// a per-entry `{"id", "error"}` matching [`describe_command`]'s refusal without failing valid
/// entries. The second text part and `structuredContent` carry the catalog API metadata and
/// optional session scope, as `list_commands` does.
fn describe_commands(backend: &mut dyn Backend, args: &Value, recorder: &mut Recorder<'_>) -> Value {
    let ids = match measure(recorder, check_args_slot, || parse_command_ids(&args["commands"])) {
        Ok(ids) => ids,
        Err(message) => return measure(recorder, serialize_slot, || failure(&Failure::new(ErrorCode::InvalidParams, message))),
    };
    let catalog = match read_catalog(backend, recorder) {
        Ok(catalog) => catalog,
        Err(error) => return measure(recorder, serialize_slot, || failure(&error)),
    };
    measure(recorder, serialize_slot, || {
        let scope = backend.scope();
        let described: Vec<Value> = ids
            .into_iter()
            .map(|id| match catalog.get(id) {
                Some(command) => {
                    let mut command = command.clone();
                    mark_refused(&mut command, &|id| backend.admits_command(id));
                    command
                }
                None => json!({"id": id, "error": missing_command(&*backend, id).to_json()}),
            })
            .collect();
        listing(Value::Array(described), &catalog, scope)
    })
}

/// The `list_commands` reply to a client whose `if_none_match` names the current catalog
/// revision: only `{"unchanged": true, "catalog_revision": ...}`, plus the session `scope` when
/// the backend has one, so the client can confirm its list was taken under the same scope, whose
/// `"allowed": false` marks it carries. No command entry is sent again.
fn unchanged(catalog: &Catalog, scope: Option<SessionScope>) -> Value {
    let mut about = json!({"unchanged": true, "catalog_revision": catalog.revision()});
    if let Some(scope) = scope {
        about["scope"] = json!(scope.as_str());
    }
    json!({"content": [{"type": "text", "text": about.to_string()}], "structuredContent": about})
}

/// A `ui.screenshot` result as MCP image content followed by what the picture shows, which is
/// also the structured result, so the agent sees the picture rather than its base64 text.
/// Warnings join the metadata. A result without a picture is returned as text.
fn screenshot(mut result: Value, warnings: Vec<Value>) -> Value {
    let picture = result.as_object_mut().and_then(|fields| fields.remove("png_base64"));
    let mime = result.as_object_mut().and_then(|fields| fields.remove("mime_type"));
    let (Some(Value::String(data)), Some(Value::String(mime))) = (picture, mime) else {
        return text(&result);
    };
    if !warnings.is_empty() {
        result["warnings"] = Value::Array(warnings);
    }
    json!({"content": [{"type": "image", "data": data, "mimeType": mime}, {"type": "text", "text": result.to_string()}], "structuredContent": result})
}

/// Format a successful tool result as MCP text content. When `warnings` is non-empty,
/// append `{"warnings": [...]}` as a second text part and return
/// `{"result": ..., "warnings": [...]}` as `structuredContent` (#860).
fn text_with_warnings(result: &Value, warnings: Vec<Value>) -> Value {
    if warnings.is_empty() {
        return text(result);
    }
    let metadata = json!({"warnings": warnings});
    let structured = json!({"result": result, "warnings": metadata["warnings"]});
    json!({
        "content": [{"type": "text", "text": result.to_string()}, {"type": "text", "text": metadata.to_string()}],
        "structuredContent": structured,
    })
}

/// Run `execute` on the backend. A screenshot or headless board or sheet picture becomes image content.
/// Otherwise the first text part is the command's result. A warned success appends
/// `{"warnings": [...]}` as a second text part and returns `{"result": ..., "warnings": [...]}`
/// as the structured result, so a client that reads only `structuredContent` still sees the
/// result (#860); a success without warnings is text only. A failure is a coded tool error.
fn execute(backend: &mut dyn Backend, args: &Value, recorder: &mut Recorder<'_>) -> Value {
    let (request, picture) = measure(recorder, check_args_slot, || {
        let mut request = json!({"command": args["command"], "params": args["params"], "inspect": args["inspect"]});
        if let Some(version) = args.get("version") {
            request["version"] = version.clone();
        }
        (request, matches!(args["command"].as_str(), Some("ui.screenshot" | "pcb.render_snapshot" | "pcb.render_layout" | "schematic.render_sheet")))
    });
    let executed = on_backend(backend, recorder, |backend| backend.execute(request));
    measure(recorder, serialize_slot, || match executed {
        Ok((result, warnings)) if picture => screenshot(result, warnings),
        Ok((result, warnings)) => text_with_warnings(&result, warnings),
        Err(error) => failure(&error),
    })
}

/// Skip an unchanged catalog fetch only for unfiltered requests. Filtered searches always
/// return ranked results because the catalog revision does not cover search ranking. An
/// unfiltered compact request (`detail: false`) lists the catalog in usage-ranked tiers within
/// [`COMPACT_LIST_BUDGET`] ([`crate::compact::compact_list_commands`]).
fn list_commands(backend: &mut dyn Backend, args: &Value, recorder: &mut Recorder<'_>) -> Value {
    let catalog = match read_catalog(backend, recorder) {
        Ok(catalog) => catalog,
        Err(message) => return measure(recorder, serialize_slot, || failure(&message)),
    };
    measure(recorder, serialize_slot, || {
        let scope = backend.scope();
        let filtered = args["filter"].as_str().is_some_and(|filter| !filter.trim().is_empty());
        if args.get("cursor").is_some() {
            return continuation(&catalog, scope, &|id| backend.admits_command(id), args);
        }
        if !filtered && args["if_none_match"].as_str() == Some(catalog.revision()) {
            return unchanged(&catalog, scope);
        }
        if !filtered && args["detail"] == false {
            let allowed_only = args["allowed_only"].as_bool().unwrap_or(false);
            return compact_list_admitted(&catalog, scope, &|id| backend.admits_command(id), allowed_only, COMPACT_LIST_BUDGET);
        }
        let listed = listed_commands(catalog.commands(), args, &*backend);
        listing(Value::Array(listed), &catalog, scope)
    })
}

/// Where a call's phase durations go: `None` leaves the call untimed.
type Recorder<'a> = Option<&'a mut PhaseDetails>;

fn serialize_slot(details: &mut PhaseDetails) -> &mut u64 {
    &mut details.serialize_ns
}

fn check_args_slot(details: &mut PhaseDetails) -> &mut u64 {
    &mut details.check_args_ns
}

/// Run `step`, adding its duration to the field `slot` picks when the call is timed. An untimed
/// call reads no clock.
#[cfg(not(target_arch = "wasm32"))]
fn measure<T>(recorder: &mut Recorder<'_>, slot: fn(&mut PhaseDetails) -> &mut u64, step: impl FnOnce() -> T) -> T {
    let Some(details) = recorder.as_deref_mut() else {
        return step();
    };
    let started = Instant::now();
    let value = step();
    let field = slot(details);
    *field = field.saturating_add(elapsed_ns(started));
    value
}

/// The web build has no clock to time with: every call is untimed.
#[cfg(target_arch = "wasm32")]
fn measure<T>(_recorder: &mut Recorder<'_>, _slot: fn(&mut PhaseDetails) -> &mut u64, step: impl FnOnce() -> T) -> T {
    step()
}

/// Run `step` on the backend. When the call is timed, fold the backend's own phase details in,
/// or count the whole step as `execute_ns` for a backend that reports none.
#[cfg(not(target_arch = "wasm32"))]
fn on_backend<T>(backend: &mut dyn Backend, recorder: &mut Recorder<'_>, step: impl FnOnce(&mut dyn Backend) -> T) -> T {
    let Some(details) = recorder.as_deref_mut() else {
        return step(backend);
    };
    let started = Instant::now();
    let value = step(backend);
    let fallback_ns = elapsed_ns(started);
    if let Some(backend_details) = backend.take_timing() {
        details.add_assign(backend_details);
    } else {
        details.execute_ns = details.execute_ns.saturating_add(fallback_ns);
    }
    value
}

/// The web build has no clock to time with: every call is untimed.
#[cfg(target_arch = "wasm32")]
fn on_backend<T>(backend: &mut dyn Backend, _recorder: &mut Recorder<'_>, step: impl FnOnce(&mut dyn Backend) -> T) -> T {
    step(backend)
}

/// The backend's [`Catalog`], as [`on_backend`] runs it. When the call is timed, hashing the
/// revision of a catalog built during this call counts as catalog hashing (response
/// preparation), not as backend execution; a cached catalog that was reused hashed nothing.
#[cfg(not(target_arch = "wasm32"))]
fn read_catalog(backend: &mut dyn Backend, recorder: &mut Recorder<'_>) -> Result<Arc<Catalog>, Failure> {
    let Some(details) = recorder.as_deref_mut() else {
        return backend.catalog();
    };
    let started = Instant::now();
    let catalog = backend.catalog();
    let step_ns = elapsed_ns(started);
    let hash_ns = catalog.as_ref().map_or(0, |catalog| catalog.take_hash_ns());
    details.catalog_hash_ns = details.catalog_hash_ns.saturating_add(hash_ns);
    if let Some(backend_details) = backend.take_timing() {
        details.add_assign(backend_details);
    } else {
        details.execute_ns = details.execute_ns.saturating_add(step_ns.saturating_sub(hash_ns));
    }
    catalog
}

/// The web build has no clock to time with: every call is untimed.
#[cfg(target_arch = "wasm32")]
fn read_catalog(backend: &mut dyn Backend, _recorder: &mut Recorder<'_>) -> Result<Arc<Catalog>, Failure> {
    backend.catalog()
}

/// The commands `list_commands` lists. Unfiltered detailed calls preserve catalog order (an
/// unfiltered compact call goes to [`crate::compact::compact_list_commands`] instead); non-empty `filter` queries use the shared ranked keyword/synonym search core
/// and keep its ranked order in both modes. With `detail` true or omitted they expand at most
/// [`TOP_SEARCH_DETAIL_LIMIT`] top hits (after `allowed_only` filtering) with full summaries and
/// parameter schemas so callers can invoke a discovered command in one round trip; with `detail`
/// false every hit stays compact, as tier 1 of the unfiltered compact list does.
fn listed_commands(all: &[Value], args: &Value, backend: &dyn Backend) -> Vec<Value> {
    let query = args["filter"].as_str().map(str::trim).filter(|q| !q.is_empty());
    let detail = args["detail"].as_bool().unwrap_or(true);
    let allowed_only = args["allowed_only"].as_bool().unwrap_or(false);
    let admitted = |command: &Value| !allowed_only || command["id"].as_str().is_none_or(|id| backend.admits_command(id));

    if let Some(query) = query {
        search_descriptors(all, query)
            .into_iter()
            .filter_map(|hit| all.get(hit.index))
            .filter(|command| admitted(command))
            .enumerate()
            .map(|(rank, command)| {
                let mut command = if detail && rank < TOP_SEARCH_DETAIL_LIMIT { command.clone() } else { brief(command) };
                mark_refused(&mut command, &|id| backend.admits_command(id));
                command
            })
            .collect()
    } else {
        all.iter()
            .filter(|command| admitted(command))
            .map(|command| {
                let mut command = command.clone();
                mark_refused(&mut command, &|id| backend.admits_command(id));
                command
            })
            .collect()
    }
}

/// Run a tool whose arguments have been checked. `list_commands`, `describe_command` and
/// `describe_commands` read the backend's [`Catalog`] and mark commands the session's scope
/// refuses, and `allowed_only` drops them from the list. With a `recorder`, the same dispatch
/// also adds backend execution, argument checks, catalog revision hashing and tool-result
/// formatting to it; `None` runs the call untimed.
pub fn call_tool(backend: &mut dyn Backend, name: &str, args: &Value, recorder: Option<&mut PhaseDetails>) -> Value {
    call_tool_with_cancel(backend, name, args, recorder, None)
}

/// Dispatch a tool whose arguments have already passed [`check_arguments`], forwarding an
/// optional request-scoped cancellation flag to `engine.execute_batch` (defaulting to an
/// uncancelled flag when `None`). Unknown tool names return an `invalid_request` tool failure.
pub(crate) fn call_tool_with_cancel(
    backend: &mut dyn Backend,
    name: &str,
    args: &Value,
    mut recorder: Option<&mut PhaseDetails>,
    cancelled: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> Value {
    let recorder = &mut recorder;
    match name {
        "list_commands" => list_commands(backend, args, recorder),
        "describe_command" => describe_command(backend, args["command"].as_str().unwrap_or_default(), recorder),
        "describe_commands" => describe_commands(backend, args, recorder),
        "execute" => execute(backend, args, recorder),
        EXECUTE_BATCH => {
            let result = on_backend(backend, recorder, |backend| backend.execute_batch(args.clone(), cancelled.unwrap_or_default()));
            measure(recorder, serialize_slot, || batch_reply(result))
        }
        "cross_probe" | "resolve_counterparts" | "inspect_project" | "inspect_project_page" | "design_check_job" | "inspect_editor" => {
            let (method, params) = match name {
                "cross_probe" => ("project.cross_probe", args.clone()),
                "resolve_counterparts" => ("project.resolve_counterparts", args.clone()),
                "inspect_project" => ("project.inspect", args.clone()),
                "inspect_project_page" => ("project.inspect_page", args.clone()),
                "design_check_job" => ("design_check_job", args.clone()),
                _ => ("editor.inspect", json!({})),
            };
            let result = on_backend(backend, recorder, |backend| backend.call(method, params));
            measure(recorder, serialize_slot, || match result {
                Ok(value) => text(&value),
                Err(error) => failure(&error),
            })
        }
        _ => measure(recorder, serialize_slot, || failure(&Failure::new(ErrorCode::InvalidRequest, format!("unknown tool `{name}`")))),
    }
}
