//! Dispatch MCP tools to a headless session or an open desktop editor.

use pcbcraft_engine::{
    Project, Session, SessionScope,
    board::Pad,
    catalog,
    command_api::{self, CAPABILITIES, COMMAND_API_VERSION, DEPRECATIONS, Deprecation},
    error_codes::ErrorCode,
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

/// A session of its own, with no window.
#[derive(Debug)]
pub struct Headless {
    session: Session,
    api_version: u32,
    deprecations: &'static [Deprecation],
}

impl Default for Headless {
    fn default() -> Self {
        Self { session: Session::default(), api_version: COMMAND_API_VERSION, deprecations: DEPRECATIONS }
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
            return Ok(Value::Array(describe_engine_commands(self.deprecations)));
        }
        serve_session(&mut self.session, method, &params, self.api_version)
    }

    fn command_catalog(&mut self) -> Result<(Value, Value), Failure> {
        self.call("engine.commands", json!({})).map(|commands| (commands, api_metadata(self.api_version)))
    }

    fn execute(&mut self, request: Value) -> Result<(Value, Vec<Value>), Failure> {
        let result = serve_session(&mut self.session, "engine.execute", &request, self.api_version)?;
        Ok((result, execute_warnings(&request, self.deprecations)))
    }

    /// Report the engine's fixed scope, not a client-provided preference.
    fn scope(&self) -> Option<SessionScope> {
        Some(self.session.scope())
    }

    /// Describe this headless process and the scope it actually enforces.
    fn describe(&self) -> String {
        format!(
            "a headless session in this process with scope `{}`, not an open window. Window commands (view., window., arrangement., app. and file.) need a live editor",
            self.session.scope().as_str()
        )
    }
}

/// Run an operation against the supplied session. Its owner controls execution policy.
/// Window commands and editor inspection fail with a reason instead of silently succeeding,
/// because a bare session has no window to act on. Clipboard/export queries, provisional
/// property and annotation previews, connection unroute and the KiCad import's report retain
/// their result data even when project inspection is suppressed.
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
/// Read queries, document previews and report-bearing edits such as plane-zone Apply keep their
/// command result even when inspection is disabled. Other commands with `inspect: false` answer
/// the engine's inspection-free result: the revision, plus `dragged_tracks` for footprint moves.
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
            if params["inspect"].as_bool() == Some(false)
                && !pcbcraft_engine::is_document_preview(id, &params["params"])
                && !read_command_keeps_result(id)
                && !matches!(
                    id,
                    pcbcraft_engine::nets::INSPECT_CLASSES
                        | pcbcraft_engine::nets::intent::INSPECT
                        | pcbcraft_engine::nets::SHEET_OVERVIEW
                        | pcbcraft_engine::nets::INSPECT_APPEARANCE
                        | pcbcraft_engine::board::class_rules::ROUTE_RULES
                        | pcbcraft_engine::board::power::TRACK_CAPACITY
                        | pcbcraft_engine::board::power::VOLTAGE_DROP
                        | pcbcraft_engine::board::route::PLAN_ROUTE
                        | pcbcraft_engine::UNROUTE_CONNECTION
                        | pcbcraft_engine::net_classes::INSPECT
                        | pcbcraft_engine::net_classes::RESOLVE
                        | pcbcraft_engine::part_groups::INSPECT
                        | pcbcraft_engine::part_groups::INSPECT_GROUPS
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
                        | pcbcraft_engine::MERGE_TRACKS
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
        "project.inspect" => Ok(session.inspect()),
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
