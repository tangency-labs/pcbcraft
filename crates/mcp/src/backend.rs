//! Dispatch MCP tools to a headless session or an open desktop editor.

use std::path::{Path, PathBuf};

use pcbcraft_engine::{
    CommandError, Project, Session, SessionScope,
    board::Pad,
    catalog,
    command_api::{self, CAPABILITIES, COMMAND_API_VERSION, DEPRECATIONS, Deprecation},
    error_codes::ErrorCode,
    persistence::Encoding,
    schematic::Terminal,
};
use serde_json::{Value, json};

use crate::Failure;

/// Command namespaces that act on an open editor window instead of the project document.
/// Only a live editor can run them. Presentation commands retain document history; `file.save`
/// saves and `ui.` can invoke any ordinary UI action, including authored edits or file controls.
/// The editor publishes their catalog during live discovery.
pub const WINDOW_NAMESPACES: &[&str] = &["view.", "window.", "arrangement.", "app.", "file.", "ui."];

/// Whether `id` names a window command, which only an open editor can run.
pub fn is_window_command(id: &str) -> bool {
    WINDOW_NAMESPACES.iter().any(|namespace| id.starts_with(namespace))
}

/// The refusal a session without a window gives for a window command or editor inspection.
pub(crate) fn needs_live_editor(what: &str) -> Failure {
    Failure::new(
        ErrorCode::NeedsLiveEditor,
        format!(
            "{what} acts on an open PCBCraft editor window, and this MCP session has none. \
In the desktop app choose Help → Connect AI assistants…, then connect with `pcbcraft-cli mcp --connect PORT`."
        ),
    )
}

/// Why an open editor refuses a headless-only command; the same answer whether the editor or
/// the client in front of it refuses.
pub(crate) fn headless_only_refusal(id: &str) -> Failure {
    if id == pcbcraft_engine::library::check::CHECK {
        return Failure::new(ErrorCode::Unavailable, "Run `library.check` in headless MCP, or use Check library in the desktop Parts Library");
    }
    if id == pcbcraft_engine::library::sources::PREPARE_MODEL_IMPORT {
        return Failure::new(
            ErrorCode::Unavailable,
            "Import a STEP model in an open editor with `app.library_import_model`, which reads the file on a worker; `library.prepare_model_import` runs only in headless MCP",
        );
    }
    Failure::new(ErrorCode::Unavailable, format!("`{id}` runs only in a headless MCP session or from the command line, not in an open editor"))
}

/// The `command` of an `engine.execute` request.
pub(crate) fn command_id(params: &Value) -> Result<&str, Failure> {
    params["command"].as_str().ok_or_else(|| Failure::new(ErrorCode::InvalidRequest, "missing `command`"))
}

/// Something that answers `engine.commands`, `engine.execute`, `project.inspect`,
/// `project.cross_probe`, `project.resolve_counterparts` and `editor.inspect`.
pub trait Backend {
    /// Run an engine or project operation and return its result or a coded tool error.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, Failure>;
    /// Whether discovery describes an editor, rather than a headless project session.
    fn has_live_editor(&self) -> bool {
        false
    }
    /// The fixed command scope, if this backend owns and can attest to it.
    fn scope(&self) -> Option<SessionScope> {
        None
    }
    /// Where the commands run, for the client's information.
    fn describe(&self) -> String;
    /// Discover commands and their serving backend's API metadata. The default retains the
    /// legacy metadata; a backend must explicitly opt in to version checks or warnings.
    fn command_catalog(&mut self) -> Result<(Value, Value), Failure> {
        self.call("engine.commands", json!({})).map(|commands| (commands, legacy_api_metadata()))
    }
    /// Execute a command, returning its ordinary result and any deprecation warnings separately.
    /// The default only accepts unpinned requests, since a legacy handler may ignore a pin.
    fn execute(&mut self, request: Value) -> Result<(Value, Vec<Value>), Failure> {
        if request.get("version").is_some() {
            return Err(Failure::new(ErrorCode::InvalidRequest, "This backend does not support command API version pins"));
        }
        self.call("engine.execute", request).map(|result| (result, Vec::new()))
    }
}

/// Discovery metadata before version pinning or deprecation warnings were supported.
pub(crate) fn legacy_api_metadata() -> Value {
    json!({"command_api_version": 1, "capabilities": ["command_api", "error_codes"]})
}

pub(crate) fn api_metadata(version: u32) -> Value {
    json!({"command_api_version": version, "capabilities": CAPABILITIES})
}

pub(crate) fn execute_warnings(request: &Value, deprecations: &[Deprecation]) -> Vec<Value> {
    request["command"].as_str().map_or_else(Vec::new, |id| command_api::deprecation_warnings(id, &request["params"], deprecations))
}

pub(crate) fn describe_engine_commands(deprecations: &[Deprecation]) -> Vec<Value> {
    catalog()
        .iter()
        .map(|command| {
            let mut described = command.to_json();
            command_api::mark_deprecations(&mut described, deprecations);
            described
        })
        .collect()
}

/// The `file.` command that writes a new project copy when the host supplies [`SaveAs`].
pub const SAVE_AS: &str = "file.save_as";

/// The `file.` command that writes the session back to the project it opened when the host
/// supplies [`Save`].
pub const SAVE: &str = "file.save";

/// The longest `file.save_as` path accepted, in characters, as the live editor's path schema.
const MAX_PATH_CHARS: usize = 4096;

/// A host's way to write a validated snapshot as a new project at an unused absolute
/// destination, in the given encoding: [`Encoding::Zip`] for a `.pc` archive, else a folder.
/// The host owns the storage path and its refusals; it must never replace an existing file or
/// folder or touch the project the session was opened from. Errors are coded tool failures.
pub struct SaveAs(Box<SaveAsWriter>);

/// The writer behind [`SaveAs`]: snapshot, destination and encoding in, a coded failure out.
type SaveAsWriter = dyn FnMut(std::sync::Arc<Project>, PathBuf, Encoding) -> Result<(), Failure> + Send;

impl SaveAs {
    /// Wrap the host's writer. Nothing is written until an edit-scope session runs `file.save_as`.
    pub fn new(write: impl FnMut(std::sync::Arc<Project>, PathBuf, Encoding) -> Result<(), Failure> + Send + 'static) -> Self {
        Self(Box::new(write))
    }
}

impl std::fmt::Debug for SaveAs {
    /// The writer is opaque; say only that one is installed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SaveAs(..)")
    }
}

/// `file.save_as` as a headless session describes it, with the live editor's parameter names.
fn save_as_descriptor() -> Value {
    json!({
        "id": SAVE_AS,
        "title": "Save As",
        "summary": "Write the session's current project as a new project folder or .pc archive, through the same storage path as `pcbcraft-cli import-kicad`. An existing file or folder, or one inside the project folder this session opened, is refused; the opened project is never changed. The session's saved location does not change: file.save, where offered, still writes to the project the session opened. Edit-scope sessions only; read-only sessions refuse it.",
        "params": {
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_PATH_CHARS,
                    "description": "Absolute path of the new project folder or archive; an archive without .pc gets it",
                },
                "format": {"type": "string", "enum": ["folder", "archive"], "description": "A project folder or a portable .pc archive"},
            },
            "required": ["path", "format"],
            "additionalProperties": false,
        },
    })
}

/// Read `file.save_as` parameters: an absolute `path` of at most 4096 characters and a `format`
/// of `folder` or `archive`. An archive name without `.pc`, in any case, gains it. Missing,
/// unknown or ill-typed parameters are refused with `invalid_params` before anything is written.
fn save_as_target(params: &Value) -> Result<(PathBuf, Encoding), Failure> {
    let invalid = |message: String| Failure::new(ErrorCode::InvalidParams, message);
    let empty = serde_json::Map::new();
    let fields = match params {
        Value::Null => &empty,
        Value::Object(fields) => fields,
        _ => return Err(invalid(format!("`{SAVE_AS}` params must be an object"))),
    };
    if let Some(key) = fields.keys().find(|key| !matches!(key.as_str(), "path" | "format")) {
        return Err(invalid(format!("`{SAVE_AS}` has no parameter `{key}`")));
    }
    let path = fields
        .get("path")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty() && path.chars().count() <= MAX_PATH_CHARS && Path::new(path).is_absolute())
        .ok_or_else(|| invalid(format!("`path` must be an absolute path of at most {MAX_PATH_CHARS} characters")))?;
    let encoding = match fields.get("format").and_then(Value::as_str) {
        Some("folder") => Encoding::Json,
        Some("archive") => Encoding::Zip,
        _ => return Err(invalid("`format` must be \"folder\" or \"archive\"".to_owned())),
    };
    let mut path = PathBuf::from(path);
    if encoding == Encoding::Zip && !path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("pc")) {
        let mut name = path.file_name().ok_or_else(|| invalid("`path` has no file name".to_owned()))?.to_os_string();
        name.push(".pc");
        path.set_file_name(name);
    }
    Ok((path, encoding))
}

/// Write `session`'s snapshot through the host's writer. Scope is checked before the parameters,
/// and the parameters before the open project, so a read-only session never reaches the writer.
/// Success reports the written path and format and the revision that was written; the session,
/// its history and its revision stay unchanged, and a failed write leaves them as they were.
fn write_copy(session: &Session, write: &mut SaveAs, params: &Value) -> Result<Value, Failure> {
    if session.scope() != SessionScope::Edit {
        return Err(Failure::from(CommandError::OutOfScope { command: SAVE_AS }));
    }
    let (path, encoding) = save_as_target(params)?;
    let project = session.snapshot().ok_or_else(|| Failure::new(ErrorCode::Unavailable, "No project is open."))?;
    (write.0)(project, path.clone(), encoding)?;
    let format = if encoding == Encoding::Zip { "archive" } else { "folder" };
    Ok(json!({"path": path.display().to_string(), "format": format, "revision": session.revision()}))
}

/// What a host's in-place save wrote, for [`Save`].
#[derive(Clone, Debug)]
pub struct SavedProject {
    /// The snapshot as written. Storage may have added layout metadata, which the session
    /// adopts without a new revision so the next save compares against what is on disk.
    pub snapshot: std::sync::Arc<Project>,
    /// The project folder or `.pc` archive written.
    pub path: PathBuf,
    /// [`Encoding::Zip`] for an archive, else a folder.
    pub encoding: Encoding,
}

/// A host's way to write a validated snapshot back to the project the session opened. The
/// host owns the saved location, its baseline and its refusals: it must leave the files as
/// they were when they changed on disk since they were opened or last saved, write nothing
/// for an unchanged project, and refuse when the session has no saved location. Errors are
/// coded tool failures.
pub struct Save(Box<SaveWriter>);

/// The writer behind [`Save`]: the snapshot in, what was written or a coded failure out.
type SaveWriter = dyn FnMut(std::sync::Arc<Project>) -> Result<SavedProject, Failure> + Send;

impl Save {
    /// Wrap the host's writer. Nothing is written until an edit-scope session runs `file.save`.
    pub fn new(write: impl FnMut(std::sync::Arc<Project>) -> Result<SavedProject, Failure> + Send + 'static) -> Self {
        Self(Box::new(write))
    }
}

impl std::fmt::Debug for Save {
    /// The writer is opaque; say only that one is installed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Save(..)")
    }
}

/// `file.save` as a headless session describes it: like the live editor's, without parameters.
fn save_descriptor() -> Value {
    json!({
        "id": SAVE,
        "title": "Save",
        "summary": "Write the session's current project back to the project folder or .pc archive it opened, through the same storage path as the desktop editor's File › Save, and return when the write is done. Documents the session did not change keep their exact bytes, and an unchanged project writes nothing. A project changed on disk since this session opened or last saved it is refused with `unavailable` and left as it was; use file.save_as to keep the session's edits. A session started without a project file has no saved location and refuses it. Edit-scope sessions only; read-only sessions refuse it.",
        "params": {"type": "object", "properties": {}, "additionalProperties": false},
    })
}

/// Write `session`'s snapshot back through the host's in-place writer. Scope is checked before
/// the parameters (none, or an empty object) and the parameters before the open project, so a
/// read-only session never reaches the writer. On success the session adopts the saved
/// snapshot's storage metadata without a new revision, and the written path, format and
/// unchanged revision are reported; a failed write leaves the session as it was.
fn save_in_place(session: &mut Session, write: &mut Save, params: &Value) -> Result<Value, Failure> {
    if session.scope() != SessionScope::Edit {
        return Err(Failure::from(CommandError::OutOfScope { command: SAVE }));
    }
    let unexpected = match params {
        Value::Null => None,
        Value::Object(fields) => fields.keys().next(),
        _ => return Err(Failure::new(ErrorCode::InvalidParams, format!("`{SAVE}` params must be an object"))),
    };
    if let Some(key) = unexpected {
        return Err(Failure::new(ErrorCode::InvalidParams, format!("`{SAVE}` has no parameter `{key}`")));
    }
    let project = session.snapshot().ok_or_else(|| Failure::new(ErrorCode::Unavailable, "No project is open."))?;
    let saved = (write.0)(std::sync::Arc::clone(&project))?;
    session.adopt_saved_metadata(&project, &saved.snapshot);
    let format = if saved.encoding == Encoding::Zip { "archive" } else { "folder" };
    Ok(json!({"path": saved.path.display().to_string(), "format": format, "revision": session.revision()}))
}

/// A session of its own, with no window.
#[derive(Debug)]
pub struct Headless {
    session: Session,
    api_version: u32,
    deprecations: &'static [Deprecation],
    save_as: Option<SaveAs>,
    save: Option<Save>,
}

impl Default for Headless {
    fn default() -> Self {
        Self { session: Session::default(), api_version: COMMAND_API_VERSION, deprecations: DEPRECATIONS, save_as: None, save: None }
    }
}

impl Headless {
    /// Start a separate MCP session from a validated snapshot.
    pub fn with_project(project: std::sync::Arc<Project>) -> Self {
        Self::with_scope(SessionScope::Edit, Some(project))
    }

    /// Start a headless MCP session with fixed access and an optional validated project.
    pub fn with_scope(scope: SessionScope, project: Option<std::sync::Arc<Project>>) -> Self {
        let mut session = Session::with_scope(scope);
        if let Some(project) = project {
            session.open_snapshot(project);
        }
        Self { session, ..Self::default() }
    }

    /// Offer `file.save_as` through the host's storage writer. Discovery then lists it; an
    /// edit-scope session runs it and a read-only one refuses it with `out_of_scope`. Without
    /// this, `file.save_as` is refused like every other window command.
    pub fn with_save_as(mut self, save_as: SaveAs) -> Self {
        self.save_as = Some(save_as);
        self
    }

    /// Offer `file.save` through the host's in-place writer. Discovery then lists it; an
    /// edit-scope session runs it and a read-only one refuses it with `out_of_scope`. Without
    /// this, `file.save` is refused like every other window command.
    pub fn with_save(mut self, save: Save) -> Self {
        self.save = Some(save);
        self
    }

    /// Run `file.save_as` or `file.save` when the host offered it, else `None` so ordinary
    /// dispatch refuses it like any other window command. A stated command API `version` is
    /// checked first, as for every other command, so a call pinned to another version writes
    /// nothing.
    fn try_file_command(&mut self, request: &Value) -> Option<Result<Value, Failure>> {
        let command = if request["command"] == SAVE_AS {
            SAVE_AS
        } else if request["command"] == SAVE {
            SAVE
        } else {
            return None;
        };
        let pinned = |api_version| command_api::check_version(command, &request["version"], api_version).map_err(Failure::from);
        if command == SAVE_AS {
            let write = self.save_as.as_mut()?;
            return Some(pinned(self.api_version).and_then(|()| write_copy(&self.session, write, &request["params"])));
        }
        let write = self.save.as_mut()?;
        Some(pinned(self.api_version).and_then(|()| save_in_place(&mut self.session, write, &request["params"])))
    }

    /// Install a trusted in-memory fixture source without granting MCP catalog mutation.
    #[cfg(test)]
    pub(crate) fn install_fixture_source(&mut self, id: &str, documents: &pcbcraft_engine::library::sources::Documents) {
        use pcbcraft_engine::library::sources::NativeSource;
        self.session.install_library_source(id, std::sync::Arc::new(NativeSource::load(documents).unwrap())).unwrap();
    }

    #[cfg(test)]
    pub(crate) fn with_command_api(api_version: u32, deprecations: &'static [Deprecation]) -> Self {
        Self { api_version, deprecations, ..Self::default() }
    }
}

impl Backend for Headless {
    /// Apply the requested command and return either inspection or the resulting revision.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, Failure> {
        if method == "engine.commands" {
            let mut commands = describe_engine_commands(self.deprecations);
            if self.save.is_some() {
                commands.push(save_descriptor());
            }
            if self.save_as.is_some() {
                commands.push(save_as_descriptor());
            }
            return Ok(Value::Array(commands));
        }
        if method == "engine.execute"
            && let Some(result) = self.try_file_command(&params)
        {
            return result;
        }
        serve_session(&mut self.session, method, &params, self.api_version)
    }

    fn command_catalog(&mut self) -> Result<(Value, Value), Failure> {
        self.call("engine.commands", json!({})).map(|commands| (commands, api_metadata(self.api_version)))
    }

    fn execute(&mut self, request: Value) -> Result<(Value, Vec<Value>), Failure> {
        let result = match self.try_file_command(&request) {
            Some(result) => result?,
            None => serve_session(&mut self.session, "engine.execute", &request, self.api_version)?,
        };
        Ok((result, execute_warnings(&request, self.deprecations)))
    }

    /// Report the engine's fixed scope, not a client-provided preference.
    fn scope(&self) -> Option<SessionScope> {
        Some(self.session.scope())
    }

    /// Describe this headless process, the scope it actually enforces and which file commands
    /// its host offers: `file.save` and `file.save_as`.
    fn describe(&self) -> String {
        let save = if self.save.is_some() { "; file.save writes back to the project this session opened, in edit scope" } else { "" };
        let save_as = if self.save_as.is_some() { "; file.save_as writes a new project copy in edit scope" } else { "" };
        format!(
            "a headless session in this process with scope `{}`, not an open window. Window commands (view., window., arrangement., app. and file.) need a live editor{save}{save_as}",
            self.session.scope().as_str()
        )
    }
}

/// Run an operation against the supplied session. Its owner controls execution policy.
/// Window commands and editor inspection fail with a reason instead of silently succeeding,
/// because a bare session has no window to act on. Clipboard/export queries, provisional
/// property, annotation and pair previews, relation commands, connection unroute and the KiCad
/// import's report retain their result data even when project inspection is suppressed.
#[cfg(any(test, not(target_arch = "wasm32")))]
pub(crate) fn call_session(session: &mut Session, method: &str, params: &Value) -> Result<Value, Failure> {
    serve_session(session, method, params, COMMAND_API_VERSION)
}

/// Whether `inspect: false` still returns this command's own data because the engine admits
/// it to read-only sessions, so a new query is covered once it is reviewed for that scope.
/// The two preview cancellations are read commands that answer with the project inspection,
/// so they keep the revision-only reply.
fn read_command_keeps_result(id: &str) -> bool {
    pcbcraft_engine::is_read_command(id) && !matches!(id, pcbcraft_engine::CANCEL_UPDATE | pcbcraft_engine::CANCEL_BOARD_SETUP_PREVIEW)
}

/// Dispatch with the serving backend's version before invoking engine handlers.
/// Symbol-field, net-label, and pair previews return the engine result even when inspection is disabled.
/// Read queries, document previews and report-bearing edits such as plane-zone Apply keep their
/// command result too. Other commands with `inspect: false` answer the engine's inspection-free
/// result: the revision, plus `dragged_tracks` and `courtyard_overlaps` for footprint moves.
/// `project.inspect` reads an optional `board_view` projection and refuses an unknown one as
/// invalid parameters.
fn serve_session(session: &mut Session, method: &str, params: &Value, api_version: u32) -> Result<Value, Failure> {
    match method {
        "engine.commands" => Ok(Value::Array(describe_engine_commands(DEPRECATIONS))),
        "engine.execute" => {
            let id = command_id(params)?;
            if is_window_command(id) {
                return Err(needs_live_editor(&format!("`{id}`")));
            }
            if !params["version"].is_null() && pcbcraft_engine::command(id).is_some() {
                command_api::check_version(id, &params["version"], api_version)?;
            }
            let pair_preview =
                matches!(id, pcbcraft_engine::nets::CREATE_PAIR | pcbcraft_engine::nets::UPDATE_PAIR | pcbcraft_engine::nets::REMOVE_PAIR)
                    && params["params"]["dry_run"].as_bool() == Some(true);
            if params["inspect"].as_bool() == Some(false)
                && !pair_preview
                && !pcbcraft_engine::is_document_preview(id, &params["params"])
                && !read_command_keeps_result(id)
                && !pcbcraft_engine::is_relation_command(id)
                && !matches!(
                    id,
                    pcbcraft_engine::nets::INSPECT_CLASSES
                        | pcbcraft_engine::nets::FIND_CLASS_CANDIDATES
                        | pcbcraft_engine::nets::intent::INSPECT
                        | pcbcraft_engine::nets::SHEET_OVERVIEW
                        | pcbcraft_engine::nets::INSPECT_APPEARANCE
                        | pcbcraft_engine::board::class_rules::ROUTE_RULES
                        | pcbcraft_engine::board::power::TRACK_CAPACITY
                        | pcbcraft_engine::board::region::INSPECT_REGION
                        | pcbcraft_engine::board::power::VOLTAGE_DROP
                        | pcbcraft_engine::board::placement_report::PLACEMENT_REPORT
                        | pcbcraft_engine::board::route_length::MEASURE_ROUTES
                        | pcbcraft_engine::board::route::PLAN_ROUTE
                        | pcbcraft_engine::board::route_quality::ROUTE_QUALITY
                        | pcbcraft_engine::UNROUTE_CONNECTION
                        | pcbcraft_engine::net_classes::INSPECT
                        | pcbcraft_engine::net_classes::RESOLVE
                        | pcbcraft_engine::part_groups::INSPECT
                        | pcbcraft_engine::part_groups::INSPECT_GROUPS
                        | pcbcraft_engine::board::matching_groups::CREATE
                        | pcbcraft_engine::board::matching_groups::UPDATE
                        | pcbcraft_engine::board::matching_groups::REMOVE
                        | pcbcraft_engine::PREVIEW_UPDATE
                        | pcbcraft_engine::annotation::PREVIEW
                        | pcbcraft_engine::sheet_split::PREVIEW
                        | pcbcraft_engine::wire::cleanup::PREVIEW
                        | pcbcraft_engine::PREVIEW_ASSEMBLY_PROFILE
                        | pcbcraft_engine::PREVIEW_BOARD_SETUP
                        | pcbcraft_engine::INSPECT_LAYER_GROUPS
                        | pcbcraft_engine::COMPLETE_PACKAGES
                        | pcbcraft_engine::part_instances::SET_FIELDS
                        | pcbcraft_engine::JOIN_WIRES
                        | pcbcraft_engine::no_connect::CHECK
                        | pcbcraft_engine::pin_functions::SET
                        | pcbcraft_engine::CHECK_DESIGN
                        | pcbcraft_engine::CHECK_ASSEMBLY
                        | pcbcraft_engine::REFILL_ZONES
                        | pcbcraft_engine::UNFILL_ZONES
                        | pcbcraft_engine::board::fill::INSPECT_FILL
                        | pcbcraft_engine::board::plane_zone::APPLY_PLANE_ZONE
                        | pcbcraft_engine::EXPORT_FABRICATION
                        | pcbcraft_engine::board::arc::SET_ARCS
                        | pcbcraft_engine::board::arc::TRANSFORM_ARCS
                        | pcbcraft_engine::MERGE_TRACKS
                        | pcbcraft_engine::REPLACE_TRACK_PATH
                        | pcbcraft_engine::board::teardrop::EDIT_TEARDROPS
                        | pcbcraft_engine::netlist::EXPORT_NETLIST
                        | pcbcraft_engine::netlist::EXPORT_BOARD_NETLIST
                        | pcbcraft_engine::netlist::COMPARE_NETLIST
                        | pcbcraft_engine::clipboard::COPY
                        | pcbcraft_engine::clipboard::CUT
                        | pcbcraft_engine::board::clipboard::COPY
                        | pcbcraft_engine::board::clipboard::CUT
                        | pcbcraft_engine::clipboard_text::LABELS
                        | pcbcraft_engine::clipboard_text::OUTLINE
                        | pcbcraft_engine::library::sources::AVAILABLE_REVISIONS
                        | pcbcraft_engine::library::sources::PREVIEW_ADOPTION
                        | pcbcraft_engine::library::sources::APPLY_ADOPTION
                        | pcbcraft_engine::library::sources::WHERE_USED
                        | pcbcraft_engine::library::sources::PREVIEW_FOOTPRINT_REVISION
                        | pcbcraft_engine::library::sources::lifecycle::ADOPT
                        | pcbcraft_engine::library::sources::RESOLVE_PART
                        | pcbcraft_engine::library::sources::PARSE_QUANTITY
                        | pcbcraft_engine::library::sources::PREPARE_PART_PUBLICATION
                        | pcbcraft_engine::library::sources::PREPARE_PUBLICATION
                        | pcbcraft_engine::library::sources::PREVIEW_PIN_REMAP
                        | pcbcraft_engine::library::sources::PREVIEW_PIN_TABLE
                        | pcbcraft_engine::kicad_import::IMPORT
                        | pcbcraft_engine::library::check::CHECK
                )
            {
                let mut result = session.execute_without_inspection(id, &params["params"]).map_err(Failure::from)?;
                if id == pcbcraft_engine::board::identity::CREATE_BOARD
                    && let Some(next) = session.create_board_next()
                {
                    result["next"] = next;
                }
                Ok(result)
            } else {
                session.execute(id, &params["params"]).map_err(Failure::from)
            }
        }
        "project.inspect" => {
            let projection = pcbcraft_engine::board::projection::BoardProjection::parse(&params["board_view"])
                .map_err(|message| Failure::new(ErrorCode::InvalidParams, message))?;
            Ok(session.inspect_projected(projection))
        }
        "project.cross_probe" => cross_probe(session, params),
        "project.resolve_counterparts" => {
            let source = pcbcraft_engine::board::correspondence::Source::parse(&params["source"])
                .map_err(|message| Failure::new(ErrorCode::InvalidParams, message))?;
            let revision = params["expected_revision"]
                .as_u64()
                .ok_or_else(|| Failure::new(ErrorCode::InvalidParams, "expected_revision must be an unsigned integer"))?;
            let mut result = session.resolve_counterparts(source, revision).inspect();
            result["revision"] = json!(session.revision());
            result["opening"] = json!(session.history_root_revision());
            Ok(result)
        }
        "editor.inspect" => Err(needs_live_editor("Editor inspection")),
        _ => Err(Failure::new(ErrorCode::InvalidRequest, format!("unknown method `{method}`"))),
    }
}

/// Resolve a pin or pad against the open project's indexes. Missing mappings return null.
fn cross_probe(session: &Session, params: &Value) -> Result<Value, Failure> {
    let invalid = |message: &str| Failure::new(ErrorCode::InvalidParams, message);
    let project = session.project().ok_or_else(|| Failure::new(ErrorCode::Unavailable, "no project is open"))?;
    match (params.get("terminal"), params.get("pad")) {
        (Some(terminal), None) => {
            let terminal = Terminal::parse(terminal).ok_or_else(|| invalid("invalid schematic terminal"))?;
            Ok(json!({"pad": project.pad_for_terminal(terminal).map(Pad::inspect)}))
        }
        (None, Some(pad)) => {
            let object = pad
                .as_object()
                .filter(|object| object.keys().all(|key| ["board", "footprint", "pad"].contains(&key.as_str())))
                .ok_or_else(|| invalid("invalid board pad"))?;
            let board = match object.get("board") {
                None => project.resolve_board(None),
                Some(id) => project.resolve_board(Some(id.as_str().ok_or_else(|| invalid("invalid board ID"))?)),
            }
            .map_err(Failure::from)?;
            let pad = Pad::parse(
                object.get("footprint").and_then(Value::as_str).ok_or_else(|| invalid("invalid footprint"))?,
                object.get("pad").and_then(Value::as_str).ok_or_else(|| invalid("invalid pad"))?,
            )
            .ok_or_else(|| invalid("invalid board pad"))?
            .on_board(board.board);
            Ok(json!({"terminal": project.terminal_for_pad(pad).map(Terminal::inspect)}))
        }
        _ => Err(invalid("provide either a terminal or a pad")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::{
        ADD_DRAWING, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, SET_BOARD_SETUP,
        board::{
            plane_zone::{APPLY_PLANE_ZONE, PREVIEW_PLANE_ZONE},
            setup::LayerPurpose,
        },
    };

    /// Both compact replies retain the review/result data, and a valid review does not grant
    /// a read-only backend permission to generate a zone.
    #[test]
    fn compact_plane_zone_replies_keep_the_plan_and_change() {
        let mut editor = Session::default();
        editor.apply("project.new", &json!({"create_board":true})).unwrap();
        let edit = |session: &mut Session, command, mut params: Value| {
            params["expected_revision"] = json!(session.revision());
            session.apply(command, &params).unwrap();
        };
        edit(&mut editor, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
        for x in [0, 25_400_000] {
            edit(&mut editor, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
        }
        let pins: Vec<_> = editor.project().unwrap().symbols().iter().map(|symbol| json!({"symbol":symbol.id(),"terminal":"1"})).collect();
        edit(&mut editor, CONNECT_PINS, json!({"from":pins[0],"to":pins[1]}));
        edit(&mut editor, pcbcraft_engine::nets::PROMOTE, json!({"anchor":pins[0]}));
        let project = editor.project().unwrap();
        let board = project.board_target().unwrap().board;
        let setup = project.board_setup().unwrap().clone();
        let layer = setup.copper_stack().next().unwrap().layer;
        let outline = setup.layers().iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let registry = project.inspect_net_registry().unwrap();
        let net = registry["nets"].as_array().unwrap().iter().find_map(|row| row["id"].as_str()).unwrap();
        let points = [(0, 0), (21_000_000, 0), (21_000_000, 12_000_000), (0, 12_000_000)].map(|(x, y)| json!({"x_nm":x,"y_nm":y}));
        edit(&mut editor, ADD_DRAWING, json!({"board":board,"layer":outline,"points":points,"closed":true}));
        edit(&mut editor, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"reference_intent":{"plane_defaults":[{"layer":layer,"net":net}]}}));

        let snapshot = editor.snapshot().unwrap();
        let call = |backend: &mut Headless, command, params: Value| {
            backend.call("engine.execute", json!({"command":command,"params":params,"inspect":false}))
        };
        let mut writer = Headless::with_project(snapshot.clone());
        let mut reader = Headless::with_scope(SessionScope::ReadOnly, Some(snapshot));
        let mut args = json!({"board":board,"layer":layer,"expected_revision":writer.session.revision()});
        let plan = call(&mut writer, PREVIEW_PLANE_ZONE, args.clone()).unwrap();
        assert_eq!(plan["plan"]["net"], net);
        assert_eq!(plan["plan"]["points"], json!(points));
        let readonly_plan = call(&mut reader, PREVIEW_PLANE_ZONE, args.clone()).unwrap();
        assert_eq!(readonly_plan["plan"], plan["plan"]);
        assert_ne!(readonly_plan["acceptance"], plan["acceptance"]);
        args["acceptance"] = readonly_plan["acceptance"].clone();
        assert_eq!(call(&mut reader, APPLY_PLANE_ZONE, args.clone()).unwrap_err().code(), ErrorCode::OutOfScope.as_str());
        assert_eq!(call(&mut writer, APPLY_PLANE_ZONE, args.clone()).unwrap_err().code(), ErrorCode::InvalidParams.as_str());
        args["acceptance"] = plan["acceptance"].clone();
        let change = call(&mut writer, APPLY_PLANE_ZONE, args).unwrap();
        assert_eq!(change["created"], true);
        assert_eq!(change["fill_state"], "pending");
        assert_eq!(change["zone"], writer.session.inspect()["project"]["boards"][0]["zones"][0]["id"]);
        assert!(change["zone"].is_string());
    }
}
