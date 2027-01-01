//! Dispatch MCP tools to a headless session or an open desktop editor.

#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use pcbcraft_engine::{
    CommandError, Project, Session, SessionScope,
    board::{Pad, diff},
    catalog,
    command_api::{self, CAPABILITIES, COMMAND_API_VERSION, DEPRECATIONS, Deprecation, catalog_revision},
    command_rank::usage_rank,
    error_codes::ErrorCode,
    persistence::Encoding,
    schematic::Terminal,
    version_restore::PreparedRestore,
};
use serde_json::{Value, json};

#[cfg(not(target_arch = "wasm32"))]
use crate::timing::{EditorTiming, duration_ns, elapsed_ns};
use crate::{
    Failure,
    timing::{PhaseDetails, StepTiming},
};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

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

/// A discovered command catalog: the descriptors in discovery order, the serving backend's API
/// metadata, the `catalog_revision` of the whole list and an index by command ID. It is built once
/// per discovery, so a backend that caches it (the live bridge does) answers `list_commands`,
/// `describe_command` and `describe_commands` without describing or hashing the catalog again.
#[derive(Debug)]
pub struct Catalog {
    commands: Vec<Value>,
    metadata: Value,
    revision: String,
    index: HashMap<String, usize>,
    /// Each descriptor's static usage rank, in discovery order.
    ranks: Vec<Option<u32>>,
    /// Descriptor positions, most used first.
    by_rank: Vec<usize>,
    /// How long computing `revision` took, in nanoseconds, until a timed call takes it.
    #[cfg(not(target_arch = "wasm32"))]
    hash_ns: AtomicU64,
}

impl Catalog {
    /// Index `commands`, a discovery array (anything else is an empty catalog, as discovery has
    /// always read it), compute its revision and attach each entry's static usage rank
    /// ([`usage_rank`]). A repeated ID resolves to its first entry. Ranks sit beside the
    /// descriptors, so neither the descriptors, their contracts nor the revision change.
    pub fn new(commands: Value, metadata: Value) -> Self {
        let commands = match commands {
            Value::Array(commands) => commands,
            _ => Vec::new(),
        };
        #[cfg(not(target_arch = "wasm32"))]
        let started = Instant::now();
        let revision = catalog_revision(&commands);
        #[cfg(not(target_arch = "wasm32"))]
        let hash_ns = AtomicU64::new(elapsed_ns(started));
        let mut index = HashMap::with_capacity(commands.len());
        for (position, command) in commands.iter().enumerate() {
            if let Some(id) = command["id"].as_str() {
                index.entry(id.to_owned()).or_insert(position);
            }
        }
        let ranks: Vec<Option<u32>> = commands.iter().map(|command| command["id"].as_str().and_then(usage_rank)).collect();
        let mut by_rank: Vec<usize> = (0..commands.len()).collect();
        by_rank.sort_by_key(|&position| (ranks[position].unwrap_or(u32::MAX), position));
        Self {
            commands,
            metadata,
            revision,
            index,
            ranks,
            by_rank,
            #[cfg(not(target_arch = "wasm32"))]
            hash_ns,
        }
    }

    /// The static usage rank of the descriptor at `position` in discovery order, from 1 (most
    /// used), or `None` when it is unranked or out of range.
    pub fn rank(&self, position: usize) -> Option<u32> {
        self.ranks.get(position).copied().flatten()
    }

    /// Every descriptor's position in discovery order, most used first: ranked commands by rank,
    /// then unranked ones in discovery order.
    pub fn by_rank(&self) -> &[usize] {
        &self.by_rank
    }

    /// The time hashing this catalog's revision took, the first time it is asked, and zero after:
    /// a timed call that built the catalog counts the hash once, and one that reuses a cached
    /// catalog hashed nothing.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn take_hash_ns(&self) -> u64 {
        self.hash_ns.swap(0, Ordering::Relaxed)
    }

    /// Every descriptor, in discovery order.
    pub fn commands(&self) -> &[Value] {
        &self.commands
    }

    /// The serving backend's command API metadata.
    pub fn metadata(&self) -> &Value {
        &self.metadata
    }

    /// The `catalog_revision` of the whole, unfiltered catalog.
    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// The first descriptor with this ID.
    pub fn get(&self, id: &str) -> Option<&Value> {
        self.index.get(id).map(|&position| &self.commands[position])
    }
}

/// Something that answers `engine.commands`, `engine.execute`, `project.inspect`,
/// `project.inspect_page`, `project.cross_probe`, `project.resolve_counterparts` and `editor.inspect`.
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
    /// Whether this backend admits command `id` under its current scope.
    fn admits_command(&self, id: &str) -> bool {
        self.scope().is_none_or(|scope| scope.admits(id))
    }
    /// Where the commands run, for the client's information.
    fn describe(&self) -> String;
    /// Discover commands and their serving backend's API metadata. The default retains the
    /// legacy metadata; a backend must explicitly opt in to version checks or warnings.
    fn command_catalog(&mut self) -> Result<(Value, Value), Failure> {
        self.call("engine.commands", json!({})).map(|commands| (commands, legacy_api_metadata()))
    }
    /// The discovered catalog that `list_commands`, `describe_command` and `describe_commands`
    /// read. The default discovers it afresh through [`Backend::command_catalog`] on every call; a
    /// backend may return a cached catalog, but only one whose revision, scope and connection
    /// it has confirmed are still current.
    fn catalog(&mut self) -> Result<Arc<Catalog>, Failure> {
        self.command_catalog().map(|(commands, metadata)| Arc::new(Catalog::new(commands, metadata)))
    }
    /// Execute a command, returning its ordinary result and any deprecation warnings separately.
    /// The default only accepts unpinned requests, since a legacy handler may ignore a pin.
    fn execute(&mut self, request: Value) -> Result<(Value, Vec<Value>), Failure> {
        if request.get("version").is_some() {
            return Err(Failure::new(ErrorCode::InvalidRequest, "This backend does not support command API version pins"));
        }
        self.call("engine.execute", request).map(|result| (result, Vec::new()))
    }
    /// Whether this backend offers the headless ordered-batch tool (`engine.execute_batch`).
    fn supports_execute_batch(&self) -> bool {
        false
    }
    /// Run an ordered list of allowlisted commands as one transaction (`engine.execute_batch`),
    /// returning the batch outcome alongside any publication warnings (such as `model_not_embedded`).
    fn execute_batch(&mut self, _params: Value, _cancelled: Arc<std::sync::atomic::AtomicBool>) -> Result<(Value, Vec<Value>), Failure> {
        Err(Failure::new(ErrorCode::Unavailable, "ordered batches (`engine.execute_batch`) run only in headless sessions in this release"))
    }
    /// Enable or disable per-phase backend timing. Off by default.
    fn set_timing_enabled(&mut self, _enabled: bool) {}
    /// Take and clear the phase timings recorded during the most recent backend call, if any.
    fn take_timing(&mut self) -> Option<PhaseDetails> {
        None
    }
    /// Take and clear per-step timings from the most recent `engine.execute_batch` call.
    fn take_step_timings(&mut self) -> Vec<StepTiming> {
        Vec::new()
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

/// The `file.` command that lists the commits of the opened project when the host supplies
/// [`ProjectVersions`].
pub const VERSIONS: &str = "file.versions";

/// The `file.` command that restores one of them when the host supplies [`ProjectVersions`].
pub const RESTORE_VERSION: &str = pcbcraft_engine::version_restore::RESTORE_VERSION;

/// The `file.` command that lists the versions earlier saves of the opened project replaced when
/// the host supplies [`LocalVersions`]. The live editor shows them through `file.versions`.
pub const LOCAL_VERSIONS: &str = "file.local_versions";

/// The `file.` command that writes one of them as a separate project when the host supplies
/// [`LocalVersions`], with the live editor's name and parameters.
pub const RESTORE_LOCAL_VERSION: &str = "file.restore_local_version";

/// The most commits `file.versions` lists, and how many it lists unless told otherwise.
const MAX_VERSIONS: u64 = 1000;
const DEFAULT_VERSIONS: u64 = 50;

/// The `file.` command that compares the session's board with another saved copy of the project
/// when the host supplies [`ReadCopy`].
pub const COMPARE_BOARD: &str = "file.compare_board";

/// The `file.` command that imports KiCad files as the session's project when the host supplies
/// [`ImportKicad`].
pub const IMPORT_KICAD: &str = pcbcraft_engine::kicad_import::IMPORT_FILES;

/// The `file.` command that compares the accepted board input with outstanding Update PCB
/// changes or a saved schematic and embedded footprints when the host configures
/// [`ReadCopy::with_saved_design`].
pub const COMPARE_DESIGN: &str = "file.compare_design";

/// The longest file command path accepted, in characters, as the live editor's path schema.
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

/// Read the required path parameter `key`: absolute and at most [`MAX_PATH_CHARS`] long, else `invalid_params`.
fn absolute_path(fields: &serde_json::Map<String, Value>, key: &str) -> Result<PathBuf, Failure> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty() && path.chars().count() <= MAX_PATH_CHARS && Path::new(path).is_absolute())
        .map(PathBuf::from)
        .ok_or_else(|| Failure::new(ErrorCode::InvalidParams, format!("`{key}` must be an absolute path of at most {MAX_PATH_CHARS} characters")))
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
    let mut path = absolute_path(fields, "path")?;
    let encoding = match fields.get("format").and_then(Value::as_str) {
        Some("folder") => Encoding::Json,
        Some("archive") => Encoding::Zip,
        _ => return Err(invalid("`format` must be \"folder\" or \"archive\"".to_owned())),
    };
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
        "summary": "Write the session's current project back to the project folder or .pc archive it opened, through the same storage path as the desktop editor's File › Save, and return when the write is done. Documents the session did not change keep their exact bytes, and an unchanged project writes nothing. A project changed on disk since this session opened or last saved it is refused with `unavailable` and left as it was; use file.save_as to keep the session's edits. A command that replaces the project (`project.new` or an import) retires this session's saved location even when a deterministic import regenerates the same project ID, so use file.save_as to write the replacement; undoing back to an edit of the opened project restores this command, which still checks that project's ID and unchanged disk baseline. A session started without a project file has no saved location and refuses it. Edit-scope sessions only; read-only sessions refuse it.",
        "params": {"type": "object", "properties": {}, "additionalProperties": false},
    })
}

/// Write `session`'s snapshot back through the host's in-place writer. Scope is checked before
/// the parameters (none, or an empty object) and the parameters before the open project, so a
/// read-only session never reaches the writer. While a project replacement is in effect, even
/// one whose deterministic import keeps the opened project ID, `file.save` refuses `unavailable`
/// before the writer runs; `file.save_as` writes the replacement. Undo back to an edit of the
/// opened project clears that replacement state, and the host writer still checks the opened ID
/// and disk baseline. On success the session adopts the saved snapshot's storage metadata without
/// a new revision, and the written path, format and unchanged revision are reported; a failed
/// write leaves the session as it was.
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
    if session.project_was_replaced() {
        return Err(Failure::new(
            ErrorCode::Unavailable,
            "The open project was replaced after this session opened it; use file.save_as to write the replacement as a new project.",
        ));
    }
    let project = session.snapshot().ok_or_else(|| Failure::new(ErrorCode::Unavailable, "No project is open."))?;
    let saved = (write.0)(std::sync::Arc::clone(&project))?;
    session.adopt_saved_metadata(&project, &saved.snapshot);
    let format = if saved.encoding == Encoding::Zip { "archive" } else { "folder" };
    Ok(json!({"path": saved.path.display().to_string(), "format": format, "revision": session.revision()}))
}

/// A host's way to read earlier versions of the project the session opened from the repository
/// it is saved in. Neither side writes to the repository or the saved files. Errors are coded
/// tool failures.
pub struct ProjectVersions {
    list: Box<VersionList>,
    read: Box<VersionReader>,
}

/// The list behind [`ProjectVersions`]: the most commits to list in, `versions` and `truncated` out.
type VersionList = dyn Fn(usize) -> Result<Value, Failure> + Send;
/// The reader behind [`ProjectVersions`]: a full commit ID in, a validated snapshot out.
type VersionReader = dyn Fn(&str) -> Result<std::sync::Arc<Project>, Failure> + Send;

impl ProjectVersions {
    /// Wrap the host's readers. Nothing is read until an edit-scope session runs a command.
    pub fn new(
        list: impl Fn(usize) -> Result<Value, Failure> + Send + 'static,
        read: impl Fn(&str) -> Result<std::sync::Arc<Project>, Failure> + Send + 'static,
    ) -> Self {
        Self { list: Box::new(list), read: Box::new(read) }
    }
}

impl std::fmt::Debug for ProjectVersions {
    /// The readers are opaque; say only that they are installed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProjectVersions(..)")
    }
}

/// `file.versions` and `file.restore_version` as a headless session describes them.
fn version_descriptors() -> [Value; 2] {
    [
        json!({
            "id": VERSIONS,
            "title": "Version History",
            "summary": "List the commits of the checked-out Git branch that changed the project this session opened, newest first, each with its full commit ID, date, author, first message line and tags. `truncated` says that older ones were left out. Only reads the repository. Fails with `unavailable` when Git is not installed or the project is not in a repository. Edit-scope sessions only.",
            "params": {
                "type": "object",
                "properties": {
                    "limit": {"type": "integer", "minimum": 1, "maximum": MAX_VERSIONS, "description": "Most commits to list, 50 by default"},
                },
                "additionalProperties": false,
            },
        }),
        json!({
            "id": RESTORE_VERSION,
            "title": "Restore Version",
            "summary": "Replace the session's project with its content in one commit, as one edit that edit.undo takes back. Edits that are not saved are replaced too. Repository and saved files stay as they are until file.save. `changed` is false, and the revision stays, when the content is already the same. Edit-scope sessions only.",
            "params": {
                "type": "object",
                "properties": {
                    "commit": {"type": "string", "pattern": "^([0-9a-f]{40}|[0-9a-f]{64})$", "description": "Full commit ID from file.versions"},
                    "expected_revision": {"type": "integer", "minimum": 0, "description": "The session revision the restore is meant for"},
                },
                "required": ["commit", "expected_revision"],
                "additionalProperties": false,
            },
        }),
    ]
}

/// A host's way to list and copy out the versions of the open project that earlier saves
/// replaced, from the per-user store the desktop's Save records them in. The host checks that the
/// open project is the one the session opened. Neither side changes the store or the project.
/// Errors are coded tool failures.
pub struct LocalVersions {
    list: Box<LocalVersionList>,
    write: Box<LocalVersionWriter>,
}

/// The list behind [`LocalVersions`]: the open project in, its retained versions out, newest first.
type LocalVersionList = dyn Fn(&Project) -> Result<Value, Failure> + Send;
/// The writer behind [`LocalVersions`]: the open project, a version ID, an absolute destination
/// and whether to write a folder whatever the stored format is in; the encoding written out.
type LocalVersionWriter = dyn Fn(&Project, &str, &Path, bool) -> Result<Encoding, Failure> + Send;

impl LocalVersions {
    /// Wrap the host's list and writer. Nothing is read or written until an edit-scope session
    /// runs a command. The writer must refuse a destination that exists or is inside a project.
    pub fn new(
        list: impl Fn(&Project) -> Result<Value, Failure> + Send + 'static,
        write: impl Fn(&Project, &str, &Path, bool) -> Result<Encoding, Failure> + Send + 'static,
    ) -> Self {
        Self { list: Box::new(list), write: Box::new(write) }
    }
}

impl std::fmt::Debug for LocalVersions {
    /// The list and writer are opaque; say only that they are installed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LocalVersions(..)")
    }
}

/// `file.local_versions` and `file.restore_local_version` as a headless session describes them.
fn local_version_descriptors() -> [Value; 2] {
    [
        json!({
            "id": LOCAL_VERSIONS,
            "title": "Local History",
            "summary": "List the versions of the project this session opened that earlier desktop saves replaced, newest first, kept on this computer without Git. Each has its `id`, `saved_until` (Unix milliseconds when a later save replaced it) and stored `format`, `folder` or `archive`. The list is empty when none are kept. Fails with `unavailable` in a session started without a project file. Edit-scope sessions only.",
            "params": {"type": "object", "properties": {}, "additionalProperties": false},
        }),
        json!({
            "id": RESTORE_LOCAL_VERSION,
            "title": "Restore Local Version as Copy",
            "summary": "Write one version from file.local_versions as a separate project at an unused destination, in its stored format or, with `as_folder`, as a portable project folder. The session's project, revision, Undo history and saved files are not changed. Edit-scope sessions only.",
            "params": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "pattern": "^[0-9a-f]{64}$", "description": "The version ID from file.local_versions"},
                    "destination": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_PATH_CHARS,
                        "description": "Absolute path of the new project folder or .pc archive; it must not exist yet",
                    },
                    "as_folder": {"type": "boolean", "description": "Write a portable project folder even when the version is stored as an archive; defaults to false, which keeps the stored format"},
                },
                "required": ["id", "destination"],
                "additionalProperties": false,
            },
        }),
    ]
}

/// The project whose local versions a command asks for. A session without one has none.
fn local_project(session: &Session) -> Result<&Project, Failure> {
    session.project().ok_or_else(|| {
        Failure::new(ErrorCode::Unavailable, "No project is open. Start the session with a project file to use its local saved versions.")
    })
}

/// List the local versions of the session's project through the host. Scope and parameters are
/// checked before the host reads anything.
fn list_local_versions(session: &Session, versions: &LocalVersions, params: &Value) -> Result<Value, Failure> {
    if session.scope() != SessionScope::Edit {
        return Err(Failure::from(CommandError::OutOfScope { command: LOCAL_VERSIONS }));
    }
    known_fields(LOCAL_VERSIONS, params, &[])?;
    let listed = (versions.list)(local_project(session)?)?;
    Ok(json!({"versions": listed}))
}

/// Write one local version as a separate project through the host. Scope is checked before the
/// parameters and those before the open project, so a read-only session never reaches the writer.
/// The session stays as it was, whether or not the write succeeds.
fn restore_local_version(session: &Session, versions: &LocalVersions, params: &Value) -> Result<Value, Failure> {
    if session.scope() != SessionScope::Edit {
        return Err(Failure::from(CommandError::OutOfScope { command: RESTORE_LOCAL_VERSION }));
    }
    let invalid = |message: &str| Failure::new(ErrorCode::InvalidParams, message);
    let fields = known_fields(RESTORE_LOCAL_VERSION, params, &["id", "destination", "as_folder"])?;
    let id = fields
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| id.len() == 64 && id.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
        .ok_or_else(|| invalid("`id` must be a version ID from `file.local_versions`"))?;
    let destination = absolute_path(&fields, "destination")?;
    let as_folder = match fields.get("as_folder") {
        None => false,
        Some(value) => value.as_bool().ok_or_else(|| invalid("`as_folder` must be true or false"))?,
    };
    let encoding = (versions.write)(local_project(session)?, id, &destination, as_folder)?;
    let format = if encoding == Encoding::Zip { "archive" } else { "folder" };
    Ok(json!({"id": id, "path": destination.display().to_string(), "format": format, "revision": session.revision()}))
}

/// The fields of `params`, which may only be the ones in `known`.
fn known_fields(command: &str, params: &Value, known: &[&str]) -> Result<serde_json::Map<String, Value>, Failure> {
    let invalid = |message: String| Failure::new(ErrorCode::InvalidParams, message);
    let fields = match params {
        Value::Null => serde_json::Map::new(),
        Value::Object(fields) => fields.clone(),
        _ => return Err(invalid(format!("`{command}` params must be an object"))),
    };
    match fields.keys().find(|key| !known.contains(&key.as_str())) {
        Some(key) => Err(invalid(format!("`{command}` has no parameter `{key}`"))),
        None => Ok(fields),
    }
}

/// List the commits of the session's project through the host. Scope and parameters are checked
/// before the host reads anything.
fn list_versions(session: &Session, versions: &ProjectVersions, params: &Value) -> Result<Value, Failure> {
    if session.scope() != SessionScope::Edit {
        return Err(Failure::from(CommandError::OutOfScope { command: VERSIONS }));
    }
    let fields = known_fields(VERSIONS, params, &["limit"])?;
    let limit = match fields.get("limit") {
        None => DEFAULT_VERSIONS,
        Some(limit) => limit
            .as_u64()
            .filter(|limit| (1..=MAX_VERSIONS).contains(limit))
            .ok_or_else(|| Failure::new(ErrorCode::InvalidParams, format!("`limit` must be a whole number from 1 to {MAX_VERSIONS}")))?,
    };
    let mut listed = (versions.list)(limit as usize)?;
    listed["revision"] = json!(session.revision());
    Ok(listed)
}

/// Restore one commit of the session's project. Scope, parameters, the open project and its
/// revision are checked before the host reads anything, and a failure changes nothing.
fn restore_version(session: &mut Session, versions: &ProjectVersions, params: &Value) -> Result<Value, Failure> {
    if session.scope() != SessionScope::Edit {
        return Err(Failure::from(CommandError::OutOfScope { command: RESTORE_VERSION }));
    }
    let invalid = |message: &str| Failure::new(ErrorCode::InvalidParams, message);
    let fields = known_fields(RESTORE_VERSION, params, &["commit", "expected_revision"])?;
    let commit = fields
        .get("commit")
        .and_then(Value::as_str)
        .filter(|commit| matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
        .ok_or_else(|| invalid("`commit` must be a full commit ID from `file.versions`"))?;
    let expected = fields.get("expected_revision").and_then(Value::as_u64).ok_or_else(|| invalid("`expected_revision` must be a revision"))?;
    let current = session.snapshot().ok_or_else(|| Failure::new(ErrorCode::Unavailable, "No project is open."))?;
    if expected != session.revision() {
        return Err(Failure::from(CommandError::StaleRevision { current: session.revision() }));
    }
    let version = (versions.read)(commit)?;
    let prepared = PreparedRestore::new(current, &version).map_err(Failure::from)?;
    let changed = prepared.is_effectful();
    let revision = session.restore_version(prepared, commit).map_err(Failure::from)?;
    Ok(json!({"commit": commit, "changed": changed, "revision": revision}))
}

/// A host's way to read another saved project without locking, recovering or writing it.
/// Errors are coded tool failures.
pub struct ReadCopy {
    board: Box<CopyReader>,
    design: Option<Box<CopyReader>>,
    original: Option<diff::design::SavedDesign>,
}

/// The reader behind [`ReadCopy`]: an absolute path in, a validated snapshot or a coded failure out.
type CopyReader = dyn Fn(&Path) -> Result<std::sync::Arc<Project>, Failure> + Send;

impl ReadCopy {
    /// Wrap the host's prepared-copy reader for `file.compare_board`. Nothing is read until an
    /// edit-scope session runs a comparison. Call [`Self::with_saved_design`] to also offer
    /// `file.compare_design` with an unprepared saved-copy reader.
    pub fn new(read: impl Fn(&Path) -> Result<std::sync::Arc<Project>, Failure> + Send + 'static) -> Self {
        Self { board: Box::new(read), design: None, original: None }
    }

    /// Enable `file.compare_design` with an unprepared saved-copy reader that preserves saved
    /// library addresses before editor migration, together with the open board's pre-upgrade
    /// accepted pins when opening migrated them.
    pub fn with_saved_design(
        mut self,
        original: Option<diff::design::SavedDesign>,
        read: impl Fn(&Path) -> Result<std::sync::Arc<Project>, Failure> + Send + 'static,
    ) -> Self {
        self.original = original;
        self.design = Some(Box::new(read));
        self
    }

    /// Whether the host installed an unprepared saved-copy reader for `file.compare_design`.
    fn supports_saved_design(&self) -> bool {
        self.design.is_some()
    }
}

impl std::fmt::Debug for ReadCopy {
    /// The reader is opaque; say only that one is installed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReadCopy(..)")
    }
}

/// `file.compare_board` as a headless session describes it.
fn compare_board_descriptor() -> Value {
    json!({
        "id": COMPARE_BOARD,
        "title": "Compare Board",
        "summary": "Compare the session's board, as it is now, with the same board in another saved copy of the project. `path` is the earlier copy, a project folder or .pc archive, which is only read. Reports added, removed and changed tracks, arcs, vias, teardrops, drawings, zone outlines and placements with their old and new values, matched by ID, and names other board data that differs in `also_changed`. `counts` is complete even when `truncated` says that rows were left out. Pass `electrical: true` to also report routed length and connectivity changes per matched net in `electrical` (off by default). Changes nothing. Edit-scope sessions only; read-only sessions refuse it, because it opens another project from disk.",
        "params": {
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_PATH_CHARS,
                    "description": "Absolute path of the earlier project folder or archive",
                },
                "board": {"type": "string", "format": "uuid", "description": "The board to compare; may be left out while a project has one board"},
                "limit": {"type": "integer", "minimum": 0, "maximum": diff::MAX_REPORTED_CHANGES, "description": "Most changes to list, all 256 by default; 0 gives counts only"},
                "electrical": {
                    "type": "boolean",
                    "default": false,
                    "description": "Also report routed length and connectivity changes per matched net in `electrical` (off by default)",
                },
            },
            "required": ["path"],
            "additionalProperties": false,
        },
    })
}

/// Map an electrical board-comparison failure to a coded MCP tool error.
fn electrical_diff_failure(error: diff::electrical::ElectricalDiffError) -> Failure {
    use diff::electrical::ElectricalDiffError;
    let (code, message) = match error {
        ElectricalDiffError::MissingBeforeBoard => {
            (ErrorCode::InvalidParams, "The project at `path` does not have this board. Choose an earlier copy of the open project.")
        }
        ElectricalDiffError::MissingAfterBoard => (ErrorCode::Unavailable, "the requested board is absent from the after revision"),
        ElectricalDiffError::UnsupportedArcs => (ErrorCode::Unavailable, "Electrical comparison does not support boards with arc tracks."),
        ElectricalDiffError::UnsupportedTeardrops => (ErrorCode::Unavailable, "Electrical comparison does not support boards with via teardrops."),
        ElectricalDiffError::UnsupportedPostMachining => {
            (ErrorCode::Unavailable, "Electrical comparison does not support boards with unsupported post-machining.")
        }
        ElectricalDiffError::UnresolvedPadGeometry => (ErrorCode::Unavailable, "Electrical comparison could not resolve pad geometry on the board."),
    };
    Failure::new(code, message)
}

/// Both comparisons use the same path and board constraints; design has fixed category limits
/// and does not include the board electrical comparison.
fn compare_design_descriptor() -> Value {
    let mut descriptor = compare_board_descriptor();
    descriptor["id"] = json!(COMPARE_DESIGN);
    descriptor["title"] = json!("Compare Accepted Design");
    descriptor["summary"] = json!(
        "Compare against a saved schematic (path required), or use source=outstanding without a path for Update PCB changes. Edit scope only; changes nothing."
    );
    descriptor["params"]["required"] = json!([]);
    if let Some(properties) = descriptor["params"]["properties"].as_object_mut() {
        properties.remove("limit");
        properties.remove("electrical");
        properties.insert("source".into(), json!({"type":"string","enum":["saved","outstanding"],"default":"saved"}));
        properties["path"]["description"] = json!("Absolute path of the selected project folder or archive");
    }
    descriptor
}

/// Compare `session`'s board with the copy at `path`. Scope, parameters and the open project are
/// checked before the host reads anything, so a read-only session never reaches another project.
/// Neither the session nor the copy changes.
fn compare_copy(command: &'static str, session: &Session, read: &ReadCopy, params: &Value) -> Result<Value, Failure> {
    if session.scope() != SessionScope::Edit {
        return Err(Failure::from(CommandError::OutOfScope { command }));
    }
    let invalid = |message: String| Failure::new(ErrorCode::InvalidParams, message);
    let fields = params.as_object().ok_or_else(|| invalid(format!("`{command}` params must be an object")))?;
    let known = |key: &str| matches!((command, key), (_, "path" | "board") | (COMPARE_BOARD, "limit" | "electrical") | (COMPARE_DESIGN, "source"));
    if let Some(key) = fields.keys().find(|key| !known(key)) {
        return Err(invalid(format!("`{command}` has no parameter `{key}`")));
    }
    let outstanding = match fields.get("source") {
        None => false,
        Some(source) if source == "saved" => false,
        Some(source) if source == "outstanding" && !fields.contains_key("path") => true,
        _ => return Err(invalid("Use source=saved with a path or source=outstanding without a path.".into())),
    };
    let board = match fields.get("board") {
        None => None,
        Some(board) => Some(board.as_str().ok_or_else(|| invalid("`board` must be a board ID".to_owned()))?),
    };
    let limit = match fields.get("limit") {
        None => diff::MAX_REPORTED_CHANGES,
        Some(limit) => limit
            .as_u64()
            .and_then(|limit| usize::try_from(limit).ok())
            .filter(|limit| *limit <= diff::MAX_REPORTED_CHANGES)
            .ok_or_else(|| invalid(format!("`limit` must be a whole number from 0 to {}", diff::MAX_REPORTED_CHANGES)))?,
    };
    let electrical = match fields.get("electrical") {
        None => false,
        Some(electrical) => electrical.as_bool().ok_or_else(|| invalid("`electrical` must be a boolean".to_owned()))?,
    };
    let after = session.snapshot().ok_or_else(|| Failure::new(ErrorCode::Unavailable, "No project is open."))?;
    let target = after.resolve_board(board).map_err(Failure::from)?;
    if outstanding {
        let report = diff::design::outstanding(&after, target).map_err(|message| Failure::new(ErrorCode::Unavailable, message))?;
        return Ok(json!({"source":"outstanding", "revision":session.revision(), "comparison":report}));
    }
    let path = absolute_path(fields, "path")?;
    if command == COMPARE_DESIGN {
        let Some(read_design) = read.design.as_ref() else {
            return Err(Failure::new(
                ErrorCode::Unavailable,
                "Saved-design comparison requires a host reader that preserves saved library addresses.",
            ));
        };
        let before = read_design(&path)?;
        let report = diff::design::compare_saved(&after, &before, target, read.original.as_ref())
            .map_err(|message| Failure::new(ErrorCode::Unavailable, message))?;
        return Ok(json!({"source":"saved", "path": path.display().to_string(), "revision": session.revision(), "comparison": report}));
    }
    let before = (read.board)(&path)?;
    let report = diff::compare(&before, &after, target, limit).map_err(|error| match error {
        diff::BoardDiffError::MissingBeforeBoard => {
            invalid("The project at `path` does not have this board. Choose an earlier copy of the open project.".to_owned())
        }
        error => Failure::new(ErrorCode::Unavailable, error.to_string()),
    })?;
    let report = serde_json::to_value(report).map_err(|error| Failure::new(ErrorCode::Unavailable, error.to_string()))?;
    let mut reply = json!({"path": path.display().to_string(), "revision": session.revision(), "comparison": report});
    if electrical {
        let electrical = diff::electrical::compare(&before, &after, target).map_err(electrical_diff_failure)?;
        let electrical = serde_json::to_value(electrical).map_err(|error| Failure::new(ErrorCode::Unavailable, error.to_string()))?;
        reply["electrical"] = electrical;
    }
    Ok(reply)
}

/// A host's way to read and convert KiCad files with the importer the desktop and the command
/// line use: the selected `.kicad_pro`, root `.kicad_sch` or standalone `.kicad_pcb`, and an
/// optional board to pair with it. The host reads the input and everything it depends on with
/// its own file permissions and writes nothing. Errors are coded tool failures.
pub struct ImportKicad(Box<KicadReader>);

/// The reader behind [`ImportKicad`]: the absolute input and board paths in, the finished import
/// or a coded failure out.
type KicadReader = dyn Fn(&Path, Option<&Path>) -> Result<pcbcraft_engine::kicad_import::Imported, Failure> + Send;

impl ImportKicad {
    /// Wrap the host's reader. Nothing is read until an edit-scope session runs `file.import_kicad`.
    pub fn new(read: impl Fn(&Path, Option<&Path>) -> Result<pcbcraft_engine::kicad_import::Imported, Failure> + Send + 'static) -> Self {
        Self(Box::new(read))
    }
}

impl std::fmt::Debug for ImportKicad {
    /// The reader is opaque; say only that one is installed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ImportKicad(..)")
    }
}

/// `file.import_kicad` as a headless session describes it, with the live editor's parameter names.
fn import_kicad_descriptor() -> Value {
    json!({
        "id": IMPORT_KICAD,
        "title": "Import KiCad Project",
        "summary": "Import a KiCad project with its companions, a schematic hierarchy, or a standalone board as the session's project, through the importer the desktop and `pcbcraft-cli import-kicad` use. The reply has the new `revision` and the conversion `report`: what was left out or changed, each entry with `what` and `count`. The import is one edit that edit.undo takes back. Before a file is read only the form of `path` and `board` is checked: absolute and at most 4096 characters. The suffix of `path` then selects how it is read, in any letter case: `.kicad_pro` as project settings, `.kicad_pcb` as a standalone board, any other name as a root schematic; `board` is read as a board whatever its name. Each reader then checks the content only as far as it needs it: a schematic or a board that does not parse as one is refused, while project settings need only be a JSON object, so a `.kicad_pro` with unrelated JSON is accepted and its same-name schematic is imported. Files are only read, with this process's file permissions: an input, companion, child sheet or board that cannot be read, or a design the importer refuses, returns an error and leaves the open project, its revision and its history unchanged. The session's saved location does not change, so write the imported project with file.save_as. Edit-scope sessions only; read-only sessions refuse it.",
        "params": {
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_PATH_CHARS,
                    "description": "Absolute path of the input. Its suffix selects how it is read, in any letter case: .kicad_pro as project settings, .kicad_pcb as a standalone board, any other name as a root schematic such as a .kicad_sch",
                },
                "board": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_PATH_CHARS,
                    "description": "Absolute path of the board to pair with a project file or a root schematic. It is read as a KiCad board whatever its name; a standalone board takes none",
                },
            },
            "required": ["path"],
            "additionalProperties": false,
        },
    })
}

/// Replace `session`'s project with the KiCad design at `path`. Scope and parameters are checked
/// before the host reads anything, so a read-only session never reaches a file. The host's
/// failure, for a file it could not read or a design the importer refused, is returned as it
/// is and the session keeps its project, revision and history. Success adopts the finished
/// project as one undo step and reports the new revision with what the import left out.
fn import_kicad(session: &mut Session, read: &ImportKicad, params: &Value) -> Result<Value, Failure> {
    if session.scope() != SessionScope::Edit {
        return Err(Failure::from(CommandError::OutOfScope { command: IMPORT_KICAD }));
    }
    let fields = known_fields(IMPORT_KICAD, params, &["path", "board"])?;
    let path = absolute_path(&fields, "path")?;
    let board = if fields.contains_key("board") { Some(absolute_path(&fields, "board")?) } else { None };
    let imported = (read.0)(&path, board.as_deref())?;
    let revision = session.adopt_kicad_import(&imported).map_err(Failure::from)?;
    Ok(json!({"revision": revision, "report": imported.report.to_json()}))
}

/// The host reader is unreachable outside edit scope, even with a valid path.
#[cfg(test)]
#[test]
fn compare_design_reads_selected_copy_without_changing_the_session() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    let edit = |setup: &mut Session, id: &str, mut params: Value| {
        params["expected_revision"] = json!(setup.revision());
        setup.apply(id, &params).unwrap();
    };
    edit(&mut setup, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let symbol = setup.project().unwrap().symbols()[0].id();
    edit(
        &mut setup,
        pcbcraft_engine::PLACE_FOOTPRINT,
        json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}),
    );
    edit(&mut setup, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
    let board = setup.snapshot().unwrap();
    edit(&mut setup, pcbcraft_engine::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1","value":"22k"}));
    let selected = setup.snapshot().unwrap();
    let path = std::env::current_dir().unwrap().join("selected.pc");
    let request = json!({"command":COMPARE_DESIGN,"params":{"path":path}});
    // A host with only the prepared board-copy reader must not advertise or silently fall back for saved design comparison.
    let mut board_only = Headless::with_project(board.clone()).with_read_copy(ReadCopy::new(|_| panic!("unexpected prepared board read")));
    assert!(board_only.described_commands().iter().any(|entry| entry["id"] == COMPARE_BOARD));
    assert!(!board_only.described_commands().iter().any(|entry| entry["id"] == COMPARE_DESIGN));
    assert!(!board_only.describe().contains(COMPARE_DESIGN));
    assert!(board_only.execute(request.clone()).is_err());

    let mut restricted = Headless::with_scope(SessionScope::ReadOnly, Some(board.clone()))
        .with_read_copy(ReadCopy::new(|_| panic!("unexpected read")).with_saved_design(None, |_| panic!("unexpected read")));
    assert_eq!(restricted.execute(request.clone()).unwrap_err(), Failure::from(CommandError::OutOfScope { command: COMPARE_DESIGN }));
    let mut host = Headless::with_project(board).with_read_copy(
        ReadCopy::new(|_| panic!("saved design comparison must not fall back to board reader")).with_saved_design(None, move |input| {
            assert_eq!(input, path);
            Ok(selected.clone())
        }),
    );
    assert!(host.described_commands().iter().any(|entry| entry["id"] == COMPARE_DESIGN));
    assert!(host.describe().contains(COMPARE_DESIGN));
    let revision = host.session.revision();
    assert!(host.execute(json!({"command":COMPARE_DESIGN,"params":{"path":"relative"}})).is_err());
    let (result, _) = host.execute(request).unwrap();
    assert_eq!(result["comparison"]["components"]["rows"][0]["after"]["value"], "22k");
    let outstanding = json!({"command":COMPARE_DESIGN,"params":{"source":"outstanding"}});
    assert!(restricted.execute(outstanding.clone()).is_err());
    let (pending, _) = host.execute(outstanding).unwrap();
    assert_eq!(pending["comparison"]["changes"]["components"], json!([]));
    assert!(host.execute(json!({"command":COMPARE_DESIGN,"params":{"source":"outstanding","path":"/ignored"}})).is_err());
    assert_eq!(host.session.revision(), revision);
}

/// A session of its own, with no window.
#[derive(Debug)]
pub struct Headless {
    session: Session,
    api_version: u32,
    deprecations: &'static [Deprecation],
    #[cfg(not(target_arch = "wasm32"))]
    check: crate::design_check::HeadlessJob,
    save_as: Option<SaveAs>,
    save: Option<Save>,
    versions: Option<ProjectVersions>,
    local_versions: Option<LocalVersions>,
    read_copy: Option<ReadCopy>,
    import_kicad: Option<ImportKicad>,
    timing_enabled: bool,
    last_timing: Option<PhaseDetails>,
    last_step_timings: Vec<StepTiming>,
}

impl Default for Headless {
    fn default() -> Self {
        Self {
            session: Session::default(),
            api_version: COMMAND_API_VERSION,
            deprecations: DEPRECATIONS,
            #[cfg(not(target_arch = "wasm32"))]
            check: Default::default(),
            save_as: None,
            save: None,
            versions: None,
            local_versions: None,
            read_copy: None,
            import_kicad: None,
            timing_enabled: false,
            last_timing: None,
            last_step_timings: Vec::new(),
        }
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

    /// Borrow an immutable snapshot of the open project, if one is loaded.
    pub fn project(&self) -> Option<std::sync::Arc<Project>> {
        self.session.snapshot()
    }

    /// The session's installed library sources, for reading library-bound 3D models.
    pub fn model_catalog(&self) -> std::sync::Arc<pcbcraft_engine::library::sources::Catalog> {
        self.session.model_catalog()
    }

    /// Install a library the host has read, such as a folder with its 3D model files, as source
    /// `id`. This is host setup, so it works in every scope and changes no project. It is refused
    /// for the same reasons as `library.load_source`.
    pub fn install_library_source(
        &mut self,
        id: &str,
        source: std::sync::Arc<pcbcraft_engine::library::sources::NativeSource>,
    ) -> Result<(), CommandError> {
        self.session.install_library_source(id, source)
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

    /// Offer `file.versions` and `file.restore_version` through the host's repository reader.
    /// Discovery then lists them; an edit-scope session runs them and a read-only one refuses
    /// them with `out_of_scope`. Without this, they are refused like every other window command.
    pub fn with_versions(mut self, versions: ProjectVersions) -> Self {
        self.versions = Some(versions);
        self
    }

    /// Offer `file.local_versions` and `file.restore_local_version` through the host's store of
    /// replaced saves. Discovery then lists them; an edit-scope session runs them and a read-only
    /// one refuses them with `out_of_scope`. Without this, they are refused like every other
    /// window command.
    pub fn with_local_versions(mut self, versions: LocalVersions) -> Self {
        self.local_versions = Some(versions);
        self
    }

    /// Offer `file.compare_board`, and `file.compare_design` when configured via
    /// [`ReadCopy::with_saved_design`], through the host's project reader in edit scope only.
    pub fn with_read_copy(mut self, read: ReadCopy) -> Self {
        self.read_copy = Some(read);
        self
    }

    /// Offer `file.import_kicad` through the host's KiCad reader. Discovery then lists it; an
    /// edit-scope session runs it and a read-only one refuses it with `out_of_scope`. Without
    /// this, `file.import_kicad` is refused like every other window command.
    pub fn with_import_kicad(mut self, import: ImportKicad) -> Self {
        self.import_kicad = Some(import);
        self
    }

    /// Run one of the `file.` commands the host offered, else `None` so ordinary dispatch
    /// refuses it like any other window command. A stated command API `version` is checked
    /// first, as for every other command, so a call pinned to another version reads and writes
    /// nothing.
    fn try_file_command(&mut self, request: &Value) -> Option<Result<Value, Failure>> {
        let params = &request["params"];
        let api_version = self.api_version;
        let pinned = |command| command_api::check_version(command, &request["version"], api_version).map_err(Failure::from);
        match request["command"].as_str()? {
            SAVE_AS => {
                let write = self.save_as.as_mut()?;
                Some(pinned(SAVE_AS).and_then(|()| write_copy(&self.session, write, params)))
            }
            SAVE => {
                let write = self.save.as_mut()?;
                Some(pinned(SAVE).and_then(|()| save_in_place(&mut self.session, write, params)))
            }
            VERSIONS => {
                let versions = self.versions.as_ref()?;
                Some(pinned(VERSIONS).and_then(|()| list_versions(&self.session, versions, params)))
            }
            RESTORE_VERSION => {
                let versions = self.versions.as_ref()?;
                Some(pinned(RESTORE_VERSION).and_then(|()| restore_version(&mut self.session, versions, params)))
            }
            LOCAL_VERSIONS => {
                let versions = self.local_versions.as_ref()?;
                Some(pinned(LOCAL_VERSIONS).and_then(|()| list_local_versions(&self.session, versions, params)))
            }
            RESTORE_LOCAL_VERSION => {
                let versions = self.local_versions.as_ref()?;
                Some(pinned(RESTORE_LOCAL_VERSION).and_then(|()| restore_local_version(&self.session, versions, params)))
            }
            COMPARE_BOARD => {
                let read = self.read_copy.as_ref()?;
                Some(pinned(COMPARE_BOARD).and_then(|()| compare_copy(COMPARE_BOARD, &self.session, read, params)))
            }
            COMPARE_DESIGN => {
                let read = self.read_copy.as_ref().filter(|read| read.supports_saved_design())?;
                Some(pinned(COMPARE_DESIGN).and_then(|()| compare_copy(COMPARE_DESIGN, &self.session, read, params)))
            }
            IMPORT_KICAD => {
                let read = self.import_kicad.as_ref()?;
                Some(pinned(IMPORT_KICAD).and_then(|()| import_kicad(&mut self.session, read, params)))
            }
            _ => None,
        }
    }

    /// Describe the engine's commands and the file commands this host offers.
    fn described_commands(&self) -> Vec<Value> {
        let mut commands = describe_engine_commands(self.deprecations);
        commands.extend(self.save.is_some().then(save_descriptor));
        commands.extend(self.save_as.is_some().then(save_as_descriptor));
        commands.extend(self.versions.is_some().then(version_descriptors).into_iter().flatten());
        commands.extend(self.local_versions.is_some().then(local_version_descriptors).into_iter().flatten());
        commands.extend(self.read_copy.is_some().then(compare_board_descriptor));
        commands.extend(self.read_copy.as_ref().is_some_and(ReadCopy::supports_saved_design).then(compare_design_descriptor));
        commands.extend(self.import_kicad.is_some().then(import_kicad_descriptor));
        commands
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

    /// Open a validated snapshot in this existing session, preserving its monotonic revision
    /// counter, scope, libraries and installed file writers.
    pub fn open_snapshot(&mut self, project: std::sync::Arc<Project>) {
        self.session.open_snapshot(project);
    }

    /// Check occupancy without inspecting or traversing the open project.
    pub fn has_project(&self) -> bool {
        self.session.project().is_some()
    }

    /// Return the current session revision without inspecting the project.
    pub fn revision(&self) -> u64 {
        self.session.revision()
    }
}

impl Backend for Headless {
    /// Apply the requested command and return either inspection or the resulting revision.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, Failure> {
        self.last_step_timings.clear();
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.check.discard_expired();
            if method == crate::design_check::METHOD {
                self.last_timing = None;
                return self.check.call(&self.session, &params);
            }
        }
        if !self.timing_enabled {
            return self.call_untimed(method, params);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.last_timing = None;
            let mut details = PhaseDetails::default();
            let result = self.call_timed(method, &params, &mut details);
            self.last_timing = Some(details);
            result
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.call_untimed(method, params)
        }
    }

    fn supports_execute_batch(&self) -> bool {
        cfg!(not(target_arch = "wasm32"))
    }

    fn execute_batch(&mut self, params: Value, cancelled: Arc<std::sync::atomic::AtomicBool>) -> Result<(Value, Vec<Value>), Failure> {
        self.last_timing = None;
        self.last_step_timings.clear();
        #[cfg(not(target_arch = "wasm32"))]
        {
            use pcbcraft_engine::plugin_host::{self, BatchFailure, BatchOutcome, BatchTimings};
            let map_result = |res: Result<BatchOutcome, BatchFailure>| match res {
                Ok(outcome) => {
                    let body = outcome.to_json();
                    Ok((body, outcome.warnings))
                }
                Err(err) => Err(Failure::new(err.code, err.message).with_details(err.details)),
            };
            if self.timing_enabled {
                let total_start = Instant::now();
                let mut batch_timings = BatchTimings::default();
                let result = plugin_host::execute_batch_cancellable(&mut self.session, &params, Some(&mut batch_timings), cancelled);
                let total_ns = elapsed_ns(total_start);
                let batch_begin_ns = duration_ns(batch_timings.begin);
                let batch_steps_ns = duration_ns(batch_timings.steps_total);
                let batch_commit_ns = duration_ns(batch_timings.commit);
                let phases_sum = batch_begin_ns.saturating_add(batch_steps_ns).saturating_add(batch_commit_ns);
                self.last_timing = Some(PhaseDetails {
                    execute_ns: total_ns.saturating_sub(phases_sum),
                    batch_begin_ns,
                    batch_steps_ns,
                    batch_commit_ns,
                    ..PhaseDetails::default()
                });
                self.last_step_timings = batch_timings
                    .steps
                    .into_iter()
                    .map(|step| StepTiming { index: step.index, command: step.command, ns: duration_ns(step.duration), ok: step.ok })
                    .collect();
                return map_result(result);
            }
            map_result(plugin_host::execute_batch_cancellable(&mut self.session, &params, None, cancelled))
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (params, cancelled);
            Err(Failure::new(ErrorCode::Unavailable, "ordered batches (`engine.execute_batch`) run only in native headless sessions in this release"))
        }
    }

    fn command_catalog(&mut self) -> Result<(Value, Value), Failure> {
        self.call("engine.commands", json!({})).map(|commands| (commands, api_metadata(self.api_version)))
    }

    /// Execute as [`Headless::execute_unwarned`] does; an edit adds its warnings about models it
    /// newly pins in Embed without their bytes.
    fn execute(&mut self, request: Value) -> Result<(Value, Vec<Value>), Failure> {
        #[cfg(not(target_arch = "wasm32"))]
        self.check.discard_expired();
        let revision = self.session.revision();
        let (result, mut warnings) = self.execute_unwarned(request)?;
        if self.session.revision() != revision {
            warnings.extend_from_slice(self.session.model_notices());
        }
        Ok((result, warnings))
    }

    /// Enable or disable per-phase timing on this headless backend.
    fn set_timing_enabled(&mut self, enabled: bool) {
        self.timing_enabled = enabled;
        if !enabled {
            self.last_timing = None;
            self.last_step_timings.clear();
        }
    }

    /// Take and clear the phase timings captured during the previous headless call.
    fn take_timing(&mut self) -> Option<PhaseDetails> {
        self.last_timing.take()
    }

    /// Take and clear per-step timings captured during the previous `engine.execute_batch` call.
    fn take_step_timings(&mut self) -> Vec<StepTiming> {
        std::mem::take(&mut self.last_step_timings)
    }

    /// Report the engine's fixed scope, not a client-provided preference.
    fn scope(&self) -> Option<SessionScope> {
        Some(self.session.scope())
    }

    /// Describe this headless process, the scope it actually enforces and which file commands
    /// its host offers: `file.save`, `file.save_as`,
    /// `file.versions`, `file.restore_version`, `file.local_versions`,
    /// `file.restore_local_version`, `file.compare_board`, `file.compare_design` and `file.import_kicad`.
    fn describe(&self) -> String {
        let save = if self.save.is_some() { "; file.save writes back to the project this session opened, in edit scope" } else { "" };
        let save_as = if self.save_as.is_some() { "; file.save_as writes a new project copy in edit scope" } else { "" };
        let versions =
            if self.versions.is_some() { "; file.versions and file.restore_version read the project's Git history in edit scope" } else { "" };
        let local_versions = if self.local_versions.is_some() {
            "; file.local_versions lists the versions earlier desktop saves replaced and file.restore_local_version writes one as a separate project, in edit scope"
        } else {
            ""
        };
        let compare = match self.read_copy.as_ref() {
            Some(read) if read.supports_saved_design() => "; file.compare_board and file.compare_design read another saved copy in edit scope",
            Some(_) => "; file.compare_board reads another saved copy in edit scope",
            None => "",
        };
        let import =
            if self.import_kicad.is_some() { "; file.import_kicad imports a KiCad project, schematic or board from disk in edit scope" } else { "" };
        let duplicates = self
            .session
            .project()
            .map(Project::duplicate_references)
            .filter(|groups| !groups.is_empty())
            .map(|groups| {
                let listed = groups
                    .iter()
                    .map(|group| format!("{} ({})", group.reference, group.part_instances.join(", ")))
                    .collect::<Vec<_>>()
                    .join("; ");
                format!(
                    ". Warning: opened project has duplicate references: {listed}. Run `annotate.preview` with `options.reset_duplicates: true` and `annotate.apply` to repair them"
                )
            })
            .unwrap_or_default();
        format!(
            "a headless session in this process with scope `{}`, not an open window. Window commands (view., window., arrangement., app. and file.) need a live editor{save}{save_as}{versions}{local_versions}{compare}{import}{duplicates}",
            self.session.scope().as_str()
        )
    }
}

impl Headless {
    /// Execute a backend call with zero timing overhead when timing is off. It is also the
    /// baseline the off-cost test compares [`Backend::call`] against.
    pub(crate) fn call_untimed(&mut self, method: &str, params: Value) -> Result<Value, Failure> {
        if method == "engine.commands" {
            return Ok(Value::Array(self.described_commands()));
        }
        if method == "engine.execute"
            && let Some(result) = self.try_file_command(&params)
        {
            return result;
        }
        serve_session(&mut self.session, method, &params, self.api_version)
    }

    /// Execute a backend call while populating per-phase durations in `details`.
    #[cfg(not(target_arch = "wasm32"))]
    fn call_timed(&mut self, method: &str, params: &Value, details: &mut PhaseDetails) -> Result<Value, Failure> {
        if method == "engine.commands" {
            let started = Instant::now();
            let commands = self.described_commands();
            details.execute_ns = details.execute_ns.saturating_add(elapsed_ns(started));
            return Ok(Value::Array(commands));
        }
        if method == "engine.execute" {
            let started = Instant::now();
            if let Some(result) = self.try_file_command(params) {
                details.execute_ns = details.execute_ns.saturating_add(elapsed_ns(started));
                return result;
            }
        }
        let mut timing = EditorTiming::default();
        let result = serve_session_timed(&mut self.session, method, params, self.api_version, &mut timing);
        details.check_args_ns = details.check_args_ns.saturating_add(timing.editor_dispatch_ns);
        details.execute_ns = details.execute_ns.saturating_add(timing.execute_ns);
        details.post_edit_inspect_ns = details.post_edit_inspect_ns.saturating_add(timing.post_edit_inspect_ns);
        result
    }
}

/// Run an operation against the supplied session. Its owner controls execution policy.
/// Window commands and editor inspection fail with a reason instead of silently succeeding,
/// because a bare session has no window to act on. Clipboard/export queries, provisional
/// property, annotation and pair previews, relation commands, unroute commands and the KiCad
/// import's report retain their result data even when project inspection is suppressed.
pub(crate) fn call_session(session: &mut Session, method: &str, params: &Value) -> Result<Value, Failure> {
    serve_session(session, method, params, COMMAND_API_VERSION)
}

/// Like [`call_session`], recording dispatch checks, execution and post-edit inspection into `timing`.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn call_session_timed(session: &mut Session, method: &str, params: &Value, timing: &mut EditorTiming) -> Result<Value, Failure> {
    serve_session_timed(session, method, params, COMMAND_API_VERSION, timing)
}

/// Whether `inspect: false` still returns this command's own data because the engine admits
/// it to read-only sessions, so a new query is covered once it is reviewed for that scope.
/// The two preview cancellations are read commands that answer with the project inspection,
/// so they keep the revision-only reply.
fn read_command_keeps_result(id: &str) -> bool {
    pcbcraft_engine::is_read_command(id) && !matches!(id, pcbcraft_engine::CANCEL_UPDATE | pcbcraft_engine::CANCEL_BOARD_SETUP_PREVIEW)
}

/// Whether an `engine.execute` call with `inspect: false` suppresses the trailing inspection
/// and runs [`Session::execute_without_inspection`], which replies with the revision only.
/// Previews, read commands and the commands listed below answer with their own report, such as
/// [`pcbcraft_engine::STRAIGHTEN_TRACKS`]'s per-net change, so `inspect: false` keeps that report.
fn should_execute_without_inspection(id: &str, params: &Value) -> bool {
    // Removal and assignment previews carry command data even when inspection is disabled.
    let command_preview = matches!(
        id,
        pcbcraft_engine::net_classes::REMOVE
            | pcbcraft_engine::part_groups::REMOVE
            | pcbcraft_engine::nets::SET_CLASSES
            | pcbcraft_engine::nets::SET_CLASSES_BULK
            | pcbcraft_engine::part_groups::SET_GROUPS
            | pcbcraft_engine::part_groups::SET_GROUPS_BULK
    ) && params["params"]["dry_run"].as_bool() == Some(true);
    let pair_preview = matches!(id, pcbcraft_engine::nets::CREATE_PAIR | pcbcraft_engine::nets::UPDATE_PAIR | pcbcraft_engine::nets::REMOVE_PAIR)
        && params["params"]["dry_run"].as_bool() == Some(true);
    params["inspect"].as_bool() == Some(false)
        && !command_preview
        && !pair_preview
        && !pcbcraft_engine::is_document_preview(id, &params["params"])
        && !(id == pcbcraft_engine::clipboard::blocks::INSERT && params["params"]["dry_run"].as_bool() == Some(true))
        && !pcbcraft_engine::schematic::align::is_preview(id, &params["params"])
        && !(id == pcbcraft_engine::ADD_TRACKS
            && (params["params"]["remove_loops"].as_bool() == Some(true) || params["params"]["dry_run"].as_bool() == Some(true)))
        && !read_command_keeps_result(id)
        && !pcbcraft_engine::is_relation_command(id)
        && !matches!(
            id,
            pcbcraft_engine::nets::INSPECT_CLASSES
                | pcbcraft_engine::design_rules::INSPECT
                | pcbcraft_engine::design_rules::KINDS
                | pcbcraft_engine::nets::FIND_CLASS_CANDIDATES
                | pcbcraft_engine::nets::intent::INSPECT
                | pcbcraft_engine::nets::SHEET_OVERVIEW
                | pcbcraft_engine::page_references::LIST
                | pcbcraft_engine::nets::INSPECT_APPEARANCE
                | pcbcraft_engine::board::class_rules::ROUTE_RULES
                | pcbcraft_engine::board::preroute::PREROUTE_CHECK
                | pcbcraft_engine::board::replication::MATCH_BLOCK_TARGETS
                | pcbcraft_engine::board::power::TRACK_CAPACITY
                | pcbcraft_engine::board::power::CURRENT_NECKS
                | pcbcraft_engine::board::region::INSPECT_REGION
                | pcbcraft_engine::board::matching_objects::FIND_MATCHING
                | pcbcraft_engine::board::power::VOLTAGE_DROP
                | pcbcraft_engine::board::placement_forces::PLACEMENT_FORCES
                | pcbcraft_engine::board::placement_report::PLACEMENT_REPORT
                | pcbcraft_engine::board::statistics::STATISTICS
                | pcbcraft_engine::board::swap_proposal::PROPOSE_SWAPS
                | pcbcraft_engine::board::mass::BOARD_MASS
                | pcbcraft_engine::board::model_states::INSPECT_MODEL_STATES
                | pcbcraft_engine::board::route_length::MEASURE_ROUTES
                | pcbcraft_engine::board::route_length::MEASURE_SIGNAL_PATH
                | pcbcraft_engine::board::impedance::ESTIMATE_IMPEDANCE
                | pcbcraft_engine::board::impedance::SOLVE_ROUTED_NET
                | pcbcraft_engine::board::route::PLAN_ROUTE
                | pcbcraft_engine::board::route_quality::ROUTE_QUALITY
                | pcbcraft_engine::UNROUTE_CONNECTION
                | pcbcraft_engine::UNROUTE_PART
                | pcbcraft_engine::ESCAPE_PADS
                | pcbcraft_engine::FANOUT_PADS
                | pcbcraft_engine::STITCH_ZONES
                | pcbcraft_engine::FENCE_ROUTE
                | pcbcraft_engine::net_classes::INSPECT
                | pcbcraft_engine::net_classes::RESOLVE
                | pcbcraft_engine::part_groups::INSPECT
                | pcbcraft_engine::part_groups::INSPECT_GROUPS
                | pcbcraft_engine::board::matching_groups::CREATE
                | pcbcraft_engine::board::matching_groups::UPDATE
                | pcbcraft_engine::board::matching_groups::REMOVE
                | pcbcraft_engine::PREVIEW_UPDATE
                | pcbcraft_engine::annotation::PREVIEW
                | pcbcraft_engine::PREVIEW_REFERENCE_RENAME
                | pcbcraft_engine::PREVIEW_REFERENCE_RENUMBER
                | pcbcraft_engine::sheet_split::PREVIEW
                | pcbcraft_engine::sheet_split::PREVIEW_MERGE
                | pcbcraft_engine::wire::cleanup::PREVIEW
                | pcbcraft_engine::INSPECT_JUNCTION
                | pcbcraft_engine::PREVIEW_ASSEMBLY_PROFILE
                | pcbcraft_engine::PREVIEW_BOARD_SETUP
                | pcbcraft_engine::INSPECT_LAYER_GROUPS
                | pcbcraft_engine::board::impedance::CALCULATE_IMPEDANCE
                | pcbcraft_engine::COMPLETE_PACKAGES
                | pcbcraft_engine::schematic::swap_units::SWAP_UNITS
                | pcbcraft_engine::part_instances::SET_FIELDS
                | pcbcraft_engine::JOIN_WIRES
                | pcbcraft_engine::schematic::place_fields::PLACE_FIELDS
                | pcbcraft_engine::schematic::replace_text::REPLACE_TEXT
                | pcbcraft_engine::schematic::label_pins::LABEL_PINS
                | pcbcraft_engine::wire::route::ROUTE_WIRE
                | pcbcraft_engine::no_connect::CHECK
                | pcbcraft_engine::pin_functions::SET
                | pcbcraft_engine::decoupling::EDIT
                | pcbcraft_engine::decoupling::INSPECT
                | pcbcraft_engine::erc::voltage_rating::SET
                | pcbcraft_engine::erc::voltage_rating::INSPECT
                | pcbcraft_engine::CHECK_DESIGN
                | pcbcraft_engine::CHECK_ASSEMBLY
                | pcbcraft_engine::CHECK_HEIGHTS
                | pcbcraft_engine::board::drc::capability::CHECK_CAPABILITY
                | pcbcraft_engine::REFILL_ZONES
                | pcbcraft_engine::UNFILL_ZONES
                | pcbcraft_engine::board::fill::INSPECT_FILL
                | pcbcraft_engine::EXPORT_FABRICATION
                | pcbcraft_engine::board::dxf::EXPORT_DXF
                | pcbcraft_engine::INSPECT_PAD_OPENINGS
                | pcbcraft_engine::board::arc::SET_ARCS
                | pcbcraft_engine::board::arc::TRANSFORM_ARCS
                | pcbcraft_engine::board::round_corners::ROUND_CORNERS
                | pcbcraft_engine::MERGE_TRACKS
                | pcbcraft_engine::SET_OUTLINE_FROM_DRAWINGS
                | pcbcraft_engine::EDIT_OUTLINE_CORNERS
                | pcbcraft_engine::CHOOSE_TEST_POINTS
                | pcbcraft_engine::board::artwork_import::IMPORT_ARTWORK
                | pcbcraft_engine::SET_OUTLINE_DIMENSION
                | pcbcraft_engine::REPLACE_TRACK_PATH
                | pcbcraft_engine::SET_PROPERTY
                | pcbcraft_engine::STRAIGHTEN_TRACKS
                | pcbcraft_engine::WIDEN_NECKS
                | pcbcraft_engine::TUNE_TRACK_LENGTH
                | pcbcraft_engine::TUNE_PAIR_LENGTH
                | pcbcraft_engine::PROPOSE_PARALLEL_RUN_FIX
                | pcbcraft_engine::ROUTE_PAIR
                | pcbcraft_engine::ROUTE_BUNDLE
                | pcbcraft_engine::board::radius_route::ROUTE_RADIUS
                | pcbcraft_engine::board::circular_guide::ROUTE_GUIDE
                | pcbcraft_engine::board::circular_guide::INSPECT_GUIDES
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
                | pcbcraft_engine::library::sources::SAVE_PROJECT_ITEM
                | pcbcraft_engine::library::sources::WHERE_USED
                | pcbcraft_engine::library::sources::PREVIEW_FOOTPRINT_REVISION
                | pcbcraft_engine::library::sources::lifecycle::ADOPT
                | pcbcraft_engine::review_comments::ADD
                | pcbcraft_engine::review_comments::REPLY
                | pcbcraft_engine::review_comments::SET_RESOLVED
                | pcbcraft_engine::review_comments::DELETE
                | pcbcraft_engine::library::sources::PREVIEW_LOCAL_FOOTPRINT
                | pcbcraft_engine::library::sources::APPLY_LOCAL_FOOTPRINT
                | pcbcraft_engine::library::sources::PREVIEW_LOCAL_SYMBOL
                | pcbcraft_engine::library::sources::APPLY_LOCAL_SYMBOL
                | pcbcraft_engine::library::sources::RESOLVE_PART
                | pcbcraft_engine::library::sources::PART_PIN_MAP
                | pcbcraft_engine::library::sources::REVIEW_PACKAGE_MAP
                | pcbcraft_engine::library::sources::PARSE_QUANTITY
                | pcbcraft_engine::library::sources::PREPARE_PART_PUBLICATION
                | pcbcraft_engine::library::sources::PREPARE_PUBLICATION
                | pcbcraft_engine::library::sources::PREPARE_CATEGORY_PUBLICATION
                | pcbcraft_engine::library::sources::PREVIEW_PIN_REMAP
                | pcbcraft_engine::library::sources::PREVIEW_PIN_TABLE
                | pcbcraft_engine::library::sources::GENERATE_SYMBOL_FROM_PIN_TABLE
                | pcbcraft_engine::library::sources::CHECK_LAND_PATTERN_DEVIATION
                | pcbcraft_engine::library::sources::GENERATE_LAND_PATTERN_FOOTPRINT
                | pcbcraft_engine::library::sources::PREVIEW_BSDL
                | pcbcraft_engine::library::sources::LAND_PATTERN_PRESETS
                | pcbcraft_engine::altium_import::IMPORT
                | pcbcraft_engine::kicad_import::IMPORT
                | pcbcraft_engine::easyeda_import::IMPORT
                | pcbcraft_engine::library::check::CHECK
        )
}

/// Explicit saved projects need the native filesystem rather than the open session.
#[cfg(not(target_arch = "wasm32"))]
fn saved_where_used(id: &str, params: &Value) -> Option<Result<Value, Failure>> {
    let saved = id == pcbcraft_engine::library::sources::WHERE_USED && params.get("project_paths").is_some();
    saved.then(|| crate::search_saved_where_used(params, || false))
}

/// Dispatch with the serving backend's version before invoking engine handlers.
/// Symbol-field, net-label, pair, symbol-arrangement and variant override/substitution previews
/// return the engine result even when inspection is disabled (the engine's
/// `execute_without_inspection` answers a variant dry run with its preview).
/// Other commands with `inspect: false` answer the engine's inspection-free result: the revision,
/// plus `dragged_tracks` and `courtyard_overlaps` for footprint moves. `project.inspect` reads an
/// optional `board_view` projection and refuses an unknown one as invalid parameters.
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
            if should_execute_without_inspection(id, params) {
                let mut result = session.execute_without_inspection(id, &params["params"]).map_err(Failure::from)?;
                if id == pcbcraft_engine::board::identity::CREATE_BOARD
                    && let Some(next) = session.create_board_next()
                {
                    result["next"] = next;
                }
                Ok(result)
            } else {
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(result) = saved_where_used(id, &params["params"]) {
                    return result;
                }
                session.execute(id, &params["params"]).map_err(Failure::from)
            }
        }
        "project.inspect" => {
            let (projection, effective_fields) = inspect_options(params)?;
            Ok(session.inspect_with(projection, effective_fields))
        }
        "project.inspect_page" => session.inspect_page(params).map_err(Failure::from),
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

/// Read `project.inspect`'s optional `board_view` projection and `effective_fields` flag
/// (default false); an unknown view or a non-boolean flag is refused as invalid parameters.
fn inspect_options(params: &Value) -> Result<(pcbcraft_engine::board::projection::BoardProjection, bool), Failure> {
    let projection = pcbcraft_engine::board::projection::BoardProjection::parse(&params["board_view"])
        .map_err(|message| Failure::new(ErrorCode::InvalidParams, message))?;
    match params.get("effective_fields") {
        None => Ok((projection, false)),
        Some(Value::Bool(value)) => Ok((projection, *value)),
        _ => Err(Failure::new(ErrorCode::InvalidParams, "effective_fields must be a boolean")),
    }
}

/// Like [`serve_session`], separating dispatch checks, engine execution and post-edit inspection.
#[cfg(not(target_arch = "wasm32"))]
fn serve_session_timed(session: &mut Session, method: &str, params: &Value, api_version: u32, timing: &mut EditorTiming) -> Result<Value, Failure> {
    match method {
        "engine.commands" => {
            let started = Instant::now();
            let result = Ok(Value::Array(describe_engine_commands(DEPRECATIONS)));
            timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(started));
            result
        }
        "engine.execute" => {
            let dispatch_start = Instant::now();
            let id = match command_id(params) {
                Ok(id) => id,
                Err(error) => {
                    timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                    return Err(error);
                }
            };
            if is_window_command(id) {
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                return Err(needs_live_editor(&format!("`{id}`")));
            }
            if !params["version"].is_null()
                && pcbcraft_engine::command(id).is_some()
                && let Err(error) = command_api::check_version(id, &params["version"], api_version)
            {
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                return Err(error.into());
            }
            let without_inspection = should_execute_without_inspection(id, params);
            timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));

            if without_inspection {
                let exec_start = Instant::now();
                let mut result = match session.execute_without_inspection(id, &params["params"]) {
                    Ok(result) => result,
                    Err(error) => {
                        timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
                        return Err(Failure::from(error));
                    }
                };
                if id == pcbcraft_engine::board::identity::CREATE_BOARD
                    && let Some(next) = session.create_board_next()
                {
                    result["next"] = next;
                }
                timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
                Ok(result)
            } else {
                let exec_start = Instant::now();
                if let Some(result) = saved_where_used(id, &params["params"]) {
                    timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
                    return result;
                }
                let mut inspect_ns: u64 = 0;
                let result = session
                    .execute_with_inspector(id, &params["params"], |session| {
                        let inspect_start = Instant::now();
                        let value = session.inspect();
                        inspect_ns = inspect_ns.saturating_add(elapsed_ns(inspect_start));
                        value
                    })
                    .map_err(Failure::from);
                let wall_ns = elapsed_ns(exec_start);
                timing.execute_ns = timing.execute_ns.saturating_add(wall_ns.saturating_sub(inspect_ns));
                timing.post_edit_inspect_ns = timing.post_edit_inspect_ns.saturating_add(inspect_ns);
                result
            }
        }
        "project.inspect" => {
            let dispatch_start = Instant::now();
            let options = inspect_options(params);
            timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
            let (projection, effective_fields) = options?;

            let started = Instant::now();
            let result = Ok(session.inspect_with(projection, effective_fields));
            timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(started));
            result
        }
        "project.inspect_page" => {
            let started = Instant::now();
            let result = session.inspect_page(params).map_err(Failure::from);
            timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(started));
            result
        }
        "project.cross_probe" => {
            let started = Instant::now();
            let result = cross_probe(session, params);
            timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(started));
            result
        }
        "project.resolve_counterparts" => {
            let dispatch_start = Instant::now();
            let source = match pcbcraft_engine::board::correspondence::Source::parse(&params["source"]) {
                Ok(source) => source,
                Err(message) => {
                    timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                    return Err(Failure::new(ErrorCode::InvalidParams, message));
                }
            };
            let Some(revision) = params["expected_revision"].as_u64() else {
                timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));
                return Err(Failure::new(ErrorCode::InvalidParams, "expected_revision must be an unsigned integer"));
            };
            timing.editor_dispatch_ns = timing.editor_dispatch_ns.saturating_add(elapsed_ns(dispatch_start));

            let exec_start = Instant::now();
            let mut result = session.resolve_counterparts(source, revision).inspect();
            result["revision"] = json!(session.revision());
            result["opening"] = json!(session.history_root_revision());
            timing.execute_ns = timing.execute_ns.saturating_add(elapsed_ns(exec_start));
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

impl Headless {
    /// Execute a command with only its deprecation warnings.
    fn execute_unwarned(&mut self, request: Value) -> Result<(Value, Vec<Value>), Failure> {
        if !self.timing_enabled {
            let result = match self.try_file_command(&request) {
                Some(result) => result?,
                None => serve_session(&mut self.session, "engine.execute", &request, self.api_version)?,
            };
            return Ok((result, execute_warnings(&request, self.deprecations)));
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.last_timing = None;
            let mut details = PhaseDetails::default();
            let result = self.call_timed("engine.execute", &request, &mut details);
            let output = match result {
                Ok(value) => {
                    let warnings_start = Instant::now();
                    let warnings = execute_warnings(&request, self.deprecations);
                    details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(warnings_start));
                    Ok((value, warnings))
                }
                Err(error) => Err(error),
            };
            self.last_timing = Some(details);
            output
        }
        #[cfg(target_arch = "wasm32")]
        {
            let result = match self.try_file_command(&request) {
                Some(result) => result?,
                None => serve_session(&mut self.session, "engine.execute", &request, self.api_version)?,
            };
            Ok((result, execute_warnings(&request, self.deprecations)))
        }
    }
}
