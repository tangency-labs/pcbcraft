//! MCP tool definitions and dispatch. Every tool wraps an engine or window command, or an inspection.

use pcbcraft_engine::{SessionScope, command_api::catalog_revision, error_codes::ErrorCode};
use serde_json::{Value, json};

#[cfg(not(target_arch = "wasm32"))]
use crate::timing::{PhaseDetails, elapsed_ns};
use crate::{
    Failure,
    backend::{Backend, is_window_command, needs_live_editor},
};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

/// What a tool may do, for the client's approval prompts (MCP tool annotations). Clients that
/// auto-approve on these hints must not be told less than the truth.
#[derive(Clone, Copy)]
enum Effect {
    /// Only looks.
    ReadOnly,
    /// Changes the project or operates a live UI, which can reach file/close controls.
    Edits,
}

fn tool(name: &str, title: &str, desc: &str, props: Value, required: &[&str], effect: Effect) -> Value {
    let read_only = matches!(effect, Effect::ReadOnly);
    json!({
        "name": name,
        "title": title,
        "description": desc,
        "inputSchema": {"type": "object", "properties": props, "required": required, "additionalProperties": false},
        "annotations": {"title": title, "readOnlyHint": read_only, "destructiveHint": !read_only, "idempotentHint": read_only, "openWorldHint": false},
    })
}

/// Every tool, as `tools/list` gives them.
pub fn tool_definitions() -> Vec<Value> {
    vec![
        tool(
            "list_commands",
            "List commands",
            "Every available command, with its summary and parameters. Set `detail` to false for a compact list of IDs and opening summary sentences. `describe_command` gives the full descriptor for one command. `filter` keeps those whose id or summary contains it. A command this session refuses with `out_of_scope` carries `\"allowed\": false`; set `allowed_only` to true to leave those out. A second part gives the command API version, the catalog revision, the session scope and the optional features this build offers.",
            json!({"filter": {"type": "string"}, "detail": {"type": "boolean", "default": true}, "allowed_only": {"type": "boolean", "default": false}}),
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
            "execute",
            "Run a command",
            "Run a project or live-window command. ui. commands locate controls or send ordinary input, which can edit, save or close documents; input returns a ticket to poll with ui.inspect. Other window commands (view., window., arrangement., app., file.) answer with the editor; set inspect to false for only the revision. Project edits answer with the project or just the revision. Board-update, annotation and sheet-split previews return review data even with inspect set to false. Optionally pin `version` to the discovered command API version. Successful use of deprecated commands or parameters adds warnings.",
            json!({"command": {"type": "string"}, "params": {"type": "object"}, "inspect": {"type": "boolean", "default": true}, "version": {"type": "integer", "minimum": 1}}),
            &["command"],
            Effect::Edits,
        ),
        tool(
            "cross_probe",
            "Find the linked schematic pin or board pad",
            "Provide either terminal or pad using the address shown by inspect_project.",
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
        tool("inspect_project", "Inspect the project", "The open project and whether undo and redo can run.", json!({}), &[], Effect::ReadOnly),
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

/// Check a call against its tool's schema: no unknown arguments, required ones there, right types.
pub(crate) fn check_arguments(name: &str, args: &Value) -> Result<(), String> {
    let tools = tool_definitions();
    let tool = tools.iter().find(|t| t["name"] == name).ok_or_else(|| format!("unknown tool `{name}`"))?;
    let args = args.as_object().ok_or("arguments must be an object")?;
    let schema = &tool["inputSchema"];
    for (key, value) in args {
        let kind = schema["properties"][key]["type"].as_str().ok_or_else(|| format!("`{name}` has no argument `{key}`"))?;
        let fits = match kind {
            "string" => value.is_string(),
            "object" => value.is_object(),
            "boolean" => value.is_boolean(),
            "integer" => value.is_i64() || value.is_u64(),
            _ => false,
        };
        if !fits {
            return Err(format!("`{key}` must be of type {kind}"));
        }
        if name == "execute" && key == "version" && value.as_u64().is_none_or(|version| version == 0) {
            return Err("`version` must be a positive integer".into());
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
/// revision of the whole unfiltered catalog `all`, the optional features this build offers and
/// the session scope when the backend has one. The structured result carries the same metadata
/// with the listed commands under `commands`, so a client that reads only `structuredContent`
/// still sees the requested list (#860).
fn listing(commands: Value, all: &[Value], mut about: Value, scope: Option<SessionScope>) -> Value {
    about["catalog_revision"] = Value::String(catalog_revision(all));
    if let Some(scope) = scope {
        about["scope"] = json!(scope.as_str());
    }
    let text = about.to_string();
    let first = commands.to_string();
    about["commands"] = commands;
    json!({
        "content": [{"type": "text", "text": first}, {"type": "text", "text": text}],
        "structuredContent": about,
    })
}

/// A command's descriptor without its parameters and title, and with only the first sentence of
/// its summary; `describe_command` gives the rest. Full descriptors for the whole live catalog
/// exceed what agents whose clients cannot open long tool results can read (#636).
fn brief(command: &Value) -> Value {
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
/// as `out_of_scope`, using the engine's own admission check. Admitted commands stay unchanged,
/// as does every command when the backend attests no scope, as a live editor does not.
fn mark_refused(command: &mut Value, scope: Option<SessionScope>) {
    let refused = scope.zip(command["id"].as_str()).is_some_and(|(scope, id)| !scope.admits(id));
    if refused {
        command["allowed"] = Value::Bool(false);
    }
}

/// A failed command is a tool result the agent can read, not a protocol error. The message
/// stays the first text part as clients have always read it; the second part and the
/// structured result carry the stable code and details.
pub(crate) fn failure(failure: &Failure) -> Value {
    let error = json!({"error": failure.to_json()});
    json!({
        "isError": true,
        "content": [{"type": "text", "text": failure.message()}, {"type": "text", "text": error.to_string()}],
        "structuredContent": error,
    })
}

/// Describe a command from the backend's own discovery, so a live editor's window commands are
/// described too. The first text part contains the catalog descriptor, with `"allowed": false`
/// when the session refuses the command. A scoped session sends scope as a second text part
/// and puts the same descriptor under `command` beside `scope` in the structured result (#860).
/// An unscoped session sends the descriptor as text. A missing window command in a headless
/// session reports that it needs the live editor. Other missing IDs report `unknown_command`.
fn describe_command(backend: &mut dyn Backend, id: &str) -> Result<Value, Failure> {
    let commands = backend.call("engine.commands", json!({}))?;
    match commands.as_array().into_iter().flatten().find(|command| command["id"] == id) {
        Some(command) => Ok(match backend.scope() {
            Some(scope) => {
                let mut command = command.clone();
                mark_refused(&mut command, Some(scope));
                let about = json!({"scope":scope.as_str()});
                json!({
                    "content": [{"type":"text","text":command.to_string()}, {"type":"text","text":about.to_string()}],
                    "structuredContent": {"command": command, "scope": scope.as_str()},
                })
            }
            None => text(command),
        }),
        None if is_window_command(id) && !backend.has_live_editor() => Err(needs_live_editor(&format!("`{id}`"))),
        None => Err(Failure::new(ErrorCode::UnknownCommand, format!("unknown command `{id}`"))),
    }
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

/// Run `execute` on the backend. A screenshot becomes image content. Otherwise the first text
/// part is the command's result. A warned success appends `{"warnings": [...]}` as a second
/// text part and returns `{"result": ..., "warnings": [...]}` as the structured result, so a
/// client that reads only `structuredContent` still sees the result (#860); a success without
/// warnings is text only. A failure is a coded tool error.
fn execute(backend: &mut dyn Backend, args: &Value) -> Value {
    let mut request = json!({"command": args["command"], "params": args["params"], "inspect": args["inspect"]});
    if let Some(version) = args.get("version") {
        request["version"] = version.clone();
    }
    let picture = args["command"] == "ui.screenshot";
    match backend.execute(request) {
        Ok((result, warnings)) if picture => screenshot(result, warnings),
        Ok((result, warnings)) if warnings.is_empty() => text(&result),
        Ok((result, warnings)) => {
            let metadata = json!({"warnings": warnings});
            let structured = json!({"result": result, "warnings": metadata["warnings"]});
            json!({"content": [{"type": "text", "text": result.to_string()}, {"type": "text", "text": metadata.to_string()}], "structuredContent": structured})
        }
        Err(error) => failure(&error),
    }
}

/// Run a tool whose arguments have been checked. `list_commands` and `describe_command` mark
/// commands the session's scope refuses, and `allowed_only` drops them from the list.
pub fn call_tool(backend: &mut dyn Backend, name: &str, args: &Value) -> Value {
    let result = match name {
        "list_commands" => {
            return match backend.command_catalog() {
                Ok((all, metadata)) => {
                    let all = all.as_array().cloned().unwrap_or_default();
                    let filter = args["filter"].as_str().unwrap_or_default().to_lowercase();
                    let keeps = |c: &&Value| {
                        let field = |key: &str| c[key].as_str().unwrap_or_default().to_lowercase();
                        field("id").contains(&filter) || field("summary").contains(&filter)
                    };
                    let detail = args["detail"].as_bool().unwrap_or(true);
                    let allowed_only = args["allowed_only"].as_bool().unwrap_or(false);
                    let scope = backend.scope();
                    let listed = all
                        .iter()
                        .filter(keeps)
                        .map(|command| {
                            let mut command = if detail { command.clone() } else { brief(command) };
                            mark_refused(&mut command, scope);
                            command
                        })
                        .filter(|command| !allowed_only || command["allowed"] != false)
                        .collect();
                    listing(Value::Array(listed), &all, metadata, scope)
                }
                Err(message) => failure(&message),
            };
        }
        "describe_command" => {
            return describe_command(backend, args["command"].as_str().unwrap_or_default()).unwrap_or_else(|error| failure(&error));
        }
        "execute" => return execute(backend, args),
        "cross_probe" => backend.call("project.cross_probe", args.clone()),
        "resolve_counterparts" => backend.call("project.resolve_counterparts", args.clone()),
        "inspect_project" => backend.call("project.inspect", json!({})),
        "inspect_editor" => backend.call("editor.inspect", json!({})),
        _ => Err(Failure::new(ErrorCode::InvalidRequest, format!("unknown tool `{name}`"))),
    };
    match result {
        Ok(value) => text(&value),
        Err(error) => failure(&error),
    }
}

/// Fold a backend's own phase details into `details`, falling back to `fallback_ns` as
/// `execute_ns` for custom backends that do not report granular timings.
#[cfg(not(target_arch = "wasm32"))]
fn merge_backend_timing(backend: &mut dyn Backend, details: &mut PhaseDetails, fallback_ns: u64) {
    if let Some(backend_details) = backend.take_timing() {
        details.add_assign(backend_details);
    } else {
        details.execute_ns = details.execute_ns.saturating_add(fallback_ns);
    }
}

/// Like [`call_tool`], recording backend execution, catalog revision hashing and tool-result
/// formatting into `details`.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn call_tool_timed(backend: &mut dyn Backend, name: &str, args: &Value, details: &mut PhaseDetails) -> Value {
    match name {
        "list_commands" => {
            let backend_start = Instant::now();
            let catalog = backend.command_catalog();
            merge_backend_timing(backend, details, elapsed_ns(backend_start));
            match catalog {
                Ok((all, mut metadata)) => {
                    let prep_start = Instant::now();
                    let all = all.as_array().cloned().unwrap_or_default();
                    let filter = args["filter"].as_str().unwrap_or_default().to_lowercase();
                    let keeps = |c: &&Value| {
                        let field = |key: &str| c[key].as_str().unwrap_or_default().to_lowercase();
                        field("id").contains(&filter) || field("summary").contains(&filter)
                    };
                    let detail = args["detail"].as_bool().unwrap_or(true);
                    let allowed_only = args["allowed_only"].as_bool().unwrap_or(false);
                    let scope = backend.scope();
                    let listed: Vec<Value> = all
                        .iter()
                        .filter(keeps)
                        .map(|command| {
                            let mut command = if detail { command.clone() } else { brief(command) };
                            mark_refused(&mut command, scope);
                            command
                        })
                        .filter(|command| !allowed_only || command["allowed"] != false)
                        .collect();
                    let commands = Value::Array(listed);
                    details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(prep_start));

                    let hash_start = Instant::now();
                    let revision = catalog_revision(&all);
                    details.catalog_hash_ns = details.catalog_hash_ns.saturating_add(elapsed_ns(hash_start));

                    let format_start = Instant::now();
                    metadata["catalog_revision"] = Value::String(revision);
                    if let Some(scope) = scope {
                        metadata["scope"] = json!(scope.as_str());
                    }
                    let text_meta = metadata.to_string();
                    let first = commands.to_string();
                    metadata["commands"] = commands;
                    let value = json!({
                        "content": [{"type": "text", "text": first}, {"type": "text", "text": text_meta}],
                        "structuredContent": metadata,
                    });
                    details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(format_start));
                    value
                }
                Err(message) => {
                    let format_start = Instant::now();
                    let value = failure(&message);
                    details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(format_start));
                    value
                }
            }
        }
        "describe_command" => {
            let id = args["command"].as_str().unwrap_or_default();
            let backend_start = Instant::now();
            let commands = backend.call("engine.commands", json!({}));
            merge_backend_timing(backend, details, elapsed_ns(backend_start));
            let format_start = Instant::now();
            let value = match commands {
                Ok(commands) => match commands.as_array().into_iter().flatten().find(|command| command["id"] == id) {
                    Some(command) => match backend.scope() {
                        Some(scope) => {
                            let mut command = command.clone();
                            mark_refused(&mut command, Some(scope));
                            let about = json!({"scope": scope.as_str()});
                            json!({
                                "content": [{"type": "text", "text": command.to_string()}, {"type": "text", "text": about.to_string()}],
                                "structuredContent": {"command": command, "scope": scope.as_str()},
                            })
                        }
                        None => text(command),
                    },
                    None if is_window_command(id) && !backend.has_live_editor() => failure(&needs_live_editor(&format!("`{id}`"))),
                    None => failure(&Failure::new(ErrorCode::UnknownCommand, format!("unknown command `{id}`"))),
                },
                Err(error) => failure(&error),
            };
            details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(format_start));
            value
        }
        "execute" => {
            let dispatch_start = Instant::now();
            let mut request = json!({"command": args["command"], "params": args["params"], "inspect": args["inspect"]});
            if let Some(version) = args.get("version") {
                request["version"] = version.clone();
            }
            let picture = args["command"] == "ui.screenshot";
            details.check_args_ns = details.check_args_ns.saturating_add(elapsed_ns(dispatch_start));

            let backend_start = Instant::now();
            let executed = backend.execute(request);
            merge_backend_timing(backend, details, elapsed_ns(backend_start));

            let format_start = Instant::now();
            let value = match executed {
                Ok((result, warnings)) if picture => screenshot(result, warnings),
                Ok((result, warnings)) if warnings.is_empty() => text(&result),
                Ok((result, warnings)) => {
                    let metadata = json!({"warnings": warnings});
                    let structured = json!({"result": result, "warnings": metadata["warnings"]});
                    json!({"content": [{"type": "text", "text": result.to_string()}, {"type": "text", "text": metadata.to_string()}], "structuredContent": structured})
                }
                Err(error) => failure(&error),
            };
            details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(format_start));
            value
        }
        "cross_probe" | "resolve_counterparts" | "inspect_project" | "inspect_editor" => {
            let (method, params) = match name {
                "cross_probe" => ("project.cross_probe", args.clone()),
                "resolve_counterparts" => ("project.resolve_counterparts", args.clone()),
                "inspect_project" => ("project.inspect", json!({})),
                _ => ("editor.inspect", json!({})),
            };
            let backend_start = Instant::now();
            let result = backend.call(method, params);
            merge_backend_timing(backend, details, elapsed_ns(backend_start));

            let format_start = Instant::now();
            let value = match result {
                Ok(value) => text(&value),
                Err(error) => failure(&error),
            };
            details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(format_start));
            value
        }
        _ => {
            let format_start = Instant::now();
            let value = failure(&Failure::new(ErrorCode::InvalidRequest, format!("unknown tool `{name}`")));
            details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(format_start));
            value
        }
    }
}
