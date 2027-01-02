//! PCBCraft without a window. `pcbcraft-cli mcp` serves MCP on stdin and stdout (including
//! headless 3D board snapshots via `pcb.render_snapshot` and STEP assemblies via
//! `pcb.export_step`); `pcbcraft-cli snapshot` writes a PNG of a named 3D view;
//! `pcbcraft-cli export-step` writes the board assembly as STEP; `pcbcraft-cli check` and
//! `export` run the checks and a saved output recipe.

use std::{
    ffi::{OsStr, OsString},
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

use pcbcraft_app::board_snapshot::{
    self, DEFAULT_SIZE as SNAPSHOT_SIZE, MAX_SIDE, Pours, StandardView, Thickness, check_size, parse_view, render_board, view_name,
};
use pcbcraft_app::layout_snapshot::{DEFAULT_SIZE as LAYOUT_SIZE, LayoutView, render_comparison, render_layout};
use pcbcraft_app::sheet_snapshot::{DEFAULT_SIZE as SHEET_SIZE, DEFAULT_SYMBOL_SIZE, render_sheet, render_symbol};
use pcbcraft_app::step_export::{self, Options as StepOptions};
use pcbcraft_engine::{
    Project, SessionScope,
    board::{diff::design::SavedDesign, view::BoardTarget},
    command_api::{self, COMMAND_API_VERSION},
    error_codes::ErrorCode,
    netlist::{
        Netlist,
        compare::{Detail, Input, MAX_INPUTS, MAX_TEXT_BYTES, MIN_INPUTS, TwinPin, compare_inputs, compare_twins},
    },
    persistence::{ENTRY_POINT, Encoding, OLDEST_READABLE_PROJECT_FORMAT, adopt_paper, migrate_bundled_libraries},
    schematic::Point,
};
use pcbcraft_mcp::{
    Backend, Failure, Headless, ImportKicad, LocalVersions, ProjectVersions, ReadCopy, Save, SaveAs, SavedProject, Server,
    live::{Remote, TOKEN_ENV, check_reply_size},
    timing::{TimingSink, format_summary, summarize_file},
};
use pcbcraft_storage::{in_place::Baseline, versions::History};
use serde_json::{Value, json};

const RENDER_SNAPSHOT_COMMAND: &str = "pcb.render_snapshot";
const RENDER_SHEET_COMMAND: &str = "schematic.render_sheet";
const RENDER_LAYOUT_COMMAND: &str = "pcb.render_layout";
const RENDER_SYMBOL_COMMAND: &str = "library.render_symbol";
const EXPORT_STEP_COMMAND: &str = "pcb.export_step";

mod checks;
mod inspection;
mod libraries;
mod merge;
mod new_output;
mod recovery;
mod rules;
#[cfg(test)]
mod step_tests;

use new_output::NewOutput;

const USAGE: &str = "Usage: pcbcraft-cli mcp [--read-only] [--project FILE_OR_FOLDER] [--library FOLDER]...
       pcbcraft-cli mcp --recovery
       pcbcraft-cli mcp --connect PORT [--token-file FILE] [--wait SECONDS]
       pcbcraft-cli mcp --connection-file FILE [--wait SECONDS]
                        Serve MCP on stdin and stdout. --read-only applies only to headless sessions.
                        --library loads a native library folder, with its 3D models, into a headless
                        session beside the bundled libraries. Repeat it for each folder.
                        An editable headless session can write a new project copy with file.save_as,
                        save back to its --project with file.save, list and restore the
                        project's Git versions with file.versions and file.restore_version,
                        list the versions earlier desktop saves replaced with file.local_versions
                        and write one as a separate project with file.restore_local_version,
                        compare a saved copy against the board or its accepted design with
                        file.compare_board or file.compare_design, and import a KiCad project,
                        root schematic or standalone board from disk with file.import_kicad.
                        --recovery enables local recovery commands in an empty session.
                        --connect reads the editor's credential from
                        --token-file, or else from PCBCRAFT_CONTROL_TOKEN.
                        --connection-file reads the port and credential from a desktop startup file
                        and reads it again when the editor restarts.
       pcbcraft-cli preroute-check --project FILE_OR_FOLDER [--board UUID] [--grid-nm NM]
                        Run read-only pre-route checks on a saved project; exits 0 when clean
                        and 1 when findings are reported.
       pcbcraft-cli recovery list [PROJECT_UUID]
       pcbcraft-cli recovery accept ENTRY_ID
                        Open an unsaved recovery copy and serve MCP on stdin and stdout.
       pcbcraft-cli recovery discard ENTRY_ID
                        Permanently remove just the specified recovery entry.
       pcbcraft-cli project.list_history PROJECT_UUID
                        List previous saves as JSON, most recent first.
       pcbcraft-cli project.restore_history PROJECT_UUID VERSION_ID DESTINATION
                        Restore the original format to an unused destination.
       pcbcraft-cli project.export_history PROJECT_UUID VERSION_ID DESTINATION
                        Export the version as a new project folder.
       pcbcraft-cli convert SOURCE DESTINATION
                        Convert a previous split project to a new destination. A .pc destination
                        creates a ZIP package; other names create a new project folder.
       pcbcraft-cli import-altium SCHEMATIC DESTINATION
                        Import one self-contained Altium ASCII .SchDoc into a new .pc package or folder.
       pcbcraft-cli import-kicad SOURCE DESTINATION
                        Import a KiCad project, root schematic or standalone board as a new project at
                        DESTINATION, a .pc package or a new folder, and list what was left out.
       pcbcraft-cli import-kicad --board BOARD SCHEMATIC DESTINATION
                        Also import footprints, routed copper, and the outline from the matching .kicad_pcb file.
       pcbcraft-cli import-kicad --models FOLDER [--models FOLDER]... [--board BOARD] SOURCE DESTINATION
                        Link 3D models from these folders first, then from KiCad's configured ones.
       pcbcraft-cli import-easyeda SOURCE DESTINATION
                        Import an EasyEDA Pro .epru row database or .epro2 archive board as a new project
                        at an unused DESTINATION and list what was left out or converted. If writing
                        fails, open DESTINATION to verify or recover what remains, or choose a new path.
       pcbcraft-cli export-easyeda PROJECT OUTPUT.epru
                        Write the board as an EasyEDA Pro .epru row database to a new file and list what
                        it leaves out. The project is read without a lock and never changed.
       pcbcraft-cli export-easyeda-schematic PROJECT DESTINATION
                        Write every schematic sheet as a new EasyEDA Pro .epro2 archive or .epru row
                        database and list what was left out. Existing files are never overwritten.
       pcbcraft-cli snapshot PROJECT VIEW OUTPUT.png [--size WIDTHxHEIGHT]
                        Write a PNG of the board in a named 3D view: top, bottom, front, back,
                        left, right, iso or isometric. The project is read without a lock and never changed.
                        Copper pours are filled as in the 3D view; removed pours stay removed.
                        Use a new output path outside the input project folder, if any.
                        The default size is 800x600.
       pcbcraft-cli export-step PROJECT OUTPUT.step [--variant NAME] [--no-components] [--copper] [--exclude-dnp] [--origin-nm X Y Z] [--library FOLDER]...
                        Write the board and each placed part's bound 3D model as one STEP assembly
                        whose parts are named by reference designator. --no-components writes the
                        board alone, --copper adds the outer copper layers, and --exclude-dnp
                        leaves out do-not-populate parts and placements waiting for removal.
                        --variant NAME uses that build's fitted parts and substituted models.
                        With --copper, unavailable pours or via teardrops stop the export.
                        The board needs a Board Outline and a finished thickness in Board Setup. Parts
                        with unavailable models or without redistribution permission are listed.
                        Models come from the project, the bundled libraries and each native library
                        folder named with --library; libraries added in the desktop app are not read.
                        A size or hash mismatch in a model the project carries stops export; one in a library
                        folder leaves its parts out and lists them. Choose a new path outside the project.
                        On Unix keep the output directory and its ancestors stable: concurrent moves
                        can leave output inside a split project on success or failure.
       pcbcraft-cli check PROJECT [--erc] [--drc] [--fail-on error|warning|none] [--json FILE]
                        Run the electrical and design rules checks and print a summary. --erc or
                        --drc runs only that check. --json writes the full reports to a new file,
                        or to stdout for -. The project is read without a lock and never changed.
                        Exits with 0 when nothing reaches --fail-on (default error), 3 when a
                        finding does, 1 when the check could not run and 2 for a usage error.
       pcbcraft-cli export PROJECT RECIPE OUTPUT.zip
                        Write the files of a saved output recipe, named by its name or ID, to a new
                        ZIP. Copper zones are poured in memory first. The project is never changed.
       pcbcraft-cli merge BASE OURS THEIRS OUTPUT [--ours|--theirs]
                        Merge two edited copies of a project from the version both started with, and
                        write the result to OUTPUT, a new folder or .pc package. The inputs are
                        folders or packages and are never changed, except that OUTPUT may name the
                        package OURS to replace it. When both copies changed the same thing, the
                        conflicts are listed, nothing is written and the exit status is 3; --ours or
                        --theirs takes that side's version instead.
       pcbcraft-cli rules export PROJECT OUTPUT [--template|--csv]
                        Write the board rules, net classes and design rules of a project to a new
                        file. Use --template for local slots instead of object names and IDs, or
                        --csv for versioned CSV including active class memberships.
                        The project is never changed.
       pcbcraft-cli rules preview PROJECT RULES [--csv] [--remove-missing] [--looser]
                        List what importing the rules would change. Add --csv for a versioned rules
                        CSV file. Exits with 3 when the import would be refused, after listing why.
                        The project is never changed.
       pcbcraft-cli rules import PROJECT RULES OUTPUT [--csv] [--remove-missing] [--looser]
                        Write a copy of the project with the rules to OUTPUT, a new folder or .pc
                        package, and list what changed. Add --csv for a versioned rules CSV file
                        (which can also update active class memberships). A refused import writes
                        nothing and exits with 3. --remove-missing also removes net classes, design
                        rules and class memberships the file does not have. --looser applies limits
                        looser than the project's, which are kept otherwise, and lets
                        --remove-missing remove limiting design rules and class memberships.
       pcbcraft-cli rules diff BEFORE.json AFTER.json [--json]
                        Compare two rule set files and list each changed rule once. Neither file is
                        changed. --json prints the structured diff as JSON.
       pcbcraft-cli timing-summary FILE
                        Summarize per-phase call timings recorded to FILE when PCBCRAFT_MCP_TIMING=FILE is set.
       pcbcraft-cli compare [--full] INPUT INPUT [INPUT...]
                        Compare 2 to 8 netlist files or saved projects with the first and print
                        the report as JSON. A folder, a .pc file or a project.json file is a
                        saved project. --full, anywhere in the list, lists each net and the
                        terminals on it. Exits 0 when every input is identical to the first, 1 when
                        any differs, even only in a note such as a renamed net, 2 when an input
                        is refused.
       pcbcraft-cli compare --pin-map MAP REFERENCE TWIN
                        Compare mapped pins in two netlist files by net name. MAP is a JSON
                        array of reference/twin terminal pairs. Exits 0 when every mapped
                        pair agrees, even if the files differ elsewhere, 1 when a mapped
                        pair differs, 2 for a refused input.
       pcbcraft-cli --help, -h
                        Print this usage information.
       pcbcraft-cli --version";

/// Include the oldest readable split format wherever usage is printed.
fn usage() -> String {
    format!(
        "{USAGE}\n\nThe oldest split project entry-point format this build opens is {OLDEST_READABLE_PROJECT_FORMAT}, in project folders and .pc packages."
    )
}

/// Dispatch the CLI and report file or server errors on stderr. `export-step` takes a project,
/// a new output path and optional flags; invalid arguments or a refused export exit unsuccessfully.
pub fn run(args: Vec<OsString>) -> ExitCode {
    let result = match args.as_slice() {
        [command, options @ ..] if command == "preroute-check" => {
            return run_preroute_check_cli(options);
        }
        [command, source, destination] if command == "convert" => {
            let destination = Path::new(destination);
            let encoding = pcbcraft_storage::conversion::encoding_for(destination);
            pcbcraft_storage::conversion::convert(Path::new(source), destination, encoding).map(|()| {
                println!("Converted project written to {}", destination.display());
            })
        }
        [command, source, destination] if command == "import-altium" => import_altium(Path::new(source), Path::new(destination)),
        [command, rest @ ..] if command == "import-kicad" && rest.first().is_some_and(|flag| flag == "--models") => import_kicad_with_models(rest),
        [command, source, destination] if command == "import-kicad" => import_kicad(Path::new(source), None, Path::new(destination), Vec::new()),
        [command, flag, board, source, destination] if command == "import-kicad" && flag == "--board" => {
            import_kicad(Path::new(source), Some(Path::new(board)), Path::new(destination), Vec::new())
        }
        [command, source, destination] if command == "import-easyeda" => import_easyeda(Path::new(source), Path::new(destination)),
        [command, project, destination] if command == "export-easyeda-schematic" => {
            export_easyeda_schematic(Path::new(project), Path::new(destination))
        }
        [command, project, view, output, options @ ..] if command == "snapshot" => match snapshot_options(view, options) {
            Some((view, size)) => write_snapshot(Path::new(project), view, size, Path::new(output)),
            None => Err(format!("unrecognized snapshot view or options\n{}", usage())),
        },
        [command, project, output, options @ ..] if command == "export-step" => match step_options(options) {
            Some((options, libraries)) => write_step(Path::new(project), Path::new(output), options, &libraries),
            None => Err(format!("unrecognized export-step options\n{}", usage())),
        },
        [command, project, options @ ..] if command == "check" => {
            let Some(options) = checks::Options::parse(options) else {
                return usage_error();
            };
            match checks::check(Path::new(project), &options) {
                Ok(checks::Verdict::Passed) => Ok(()),
                Ok(checks::Verdict::Findings) => return ExitCode::from(checks::FINDINGS_EXIT),
                Err(error) => Err(error),
            }
        }
        [command, project, output] if command == "export-easyeda" => checks::export_easyeda(Path::new(project), Path::new(output)),
        [command, project, recipe, output] if command == "export" => checks::export(Path::new(project), recipe, Path::new(output)),
        [command, base, ours, theirs, output, options @ ..] if command == "merge" => {
            let Some(prefer) = merge::preference(options) else {
                return usage_error();
            };
            match merge::merge([base, ours, theirs].map(Path::new), Path::new(output), prefer) {
                Ok(outcome) => return ExitCode::from(merge_exit(&outcome, &mut io::stderr())),
                Err(error) => Err(error),
            }
        }
        [command, rest @ ..] if command == "rules" => match rules::run(rest) {
            Some(Ok(true)) => Ok(()),
            Some(Ok(false)) => return ExitCode::from(checks::FINDINGS_EXIT),
            Some(Err(error)) => Err(error),
            None => return usage_error(),
        },
        [command, file] if command == "timing-summary" => timing_summary(Path::new(file)),
        [command, options @ ..] if command == "recovery" => {
            let Some(action) = recovery_options(options) else {
                return usage_error();
            };
            recovery_command(action)
        }
        [command, flag] if command == "mcp" && flag == "--recovery" => recovery::Workspace::new().and_then(|workspace| serve(Box::new(workspace))),
        [command, project] if command == "project.list_history" => history_store(project).and_then(|store| {
            let entries = serde_json::to_string(&store.list()?).map_err(|error| error.to_string())?;
            println!("{entries}");
            Ok(())
        }),
        [command, project, id, destination] if command == "project.restore_history" || command == "project.export_history" => {
            materialize_history(command, project, id, Path::new(destination))
        }
        [command, inputs @ ..] if command == "compare" => return compare(inputs),
        [command, flag, target, options @ ..] if command == "mcp" && (flag == "--connect" || flag == "--connection-file") => {
            let explicit_port = flag == "--connect";
            match connect_options(options, explicit_port) {
                Some((token_file, wait)) => {
                    let remote = if explicit_port { connect_editor(target, token_file) } else { Remote::from_connection_file(Path::new(target)) };
                    remote.and_then(|remote| serve(Box::new(if let Some(seconds) = wait { remote.with_wait(seconds) } else { remote })))
                }
                None => Err(format!("unrecognized {} options\n{}", flag.to_string_lossy(), usage())),
            }
        }
        [command, options @ ..] if command == "mcp" => {
            let Some((scope, path, folders)) = headless_options(options) else {
                return usage_error();
            };
            headless_session(scope, path, &folders).and_then(|session| serve(Box::new(session)))
        }
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        [flag] if flag == "--version" => {
            println!("pcbcraft-cli {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {
            return usage_error();
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // The error may be about stderr itself, so a failed write must not panic as `eprintln!` does.
            let _ = writeln!(io::stderr(), "pcbcraft-cli: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The exit status of a finished merge: 0 when the project was written, 3 when conflicts stopped
/// it. The renumbering notes and conflict list go to `report` on a best-effort basis; a failed
/// write can't change the status, because the outcome on disk is already settled.
fn merge_exit(outcome: &merge::Outcome, report: &mut impl Write) -> u8 {
    match outcome {
        merge::Outcome::Merged(notes) => {
            let _ = report_merge(report, "", notes);
            0
        }
        merge::Outcome::Conflicts(conflicts) => {
            let heading = "Both copies changed the same things, so nothing was written. Add --ours or --theirs to take that side's version.\n";
            let _ = report_merge(report, heading, conflicts);
            checks::FINDINGS_EXIT
        }
    }
}

/// Write what a merge reports, a heading and indented lines, in one write. On stderr Git shows
/// it beside its own messages.
fn report_merge(report: &mut impl Write, heading: &str, lines: &[String]) -> io::Result<()> {
    let mut text = heading.to_owned();
    for line in lines {
        text.push_str("  ");
        text.push_str(line);
        text.push('\n');
    }
    report.write_all(text.as_bytes())
}

/// Show the usage for arguments that were not understood and give exit status 2. A failed write
/// doesn't panic: the status tells the caller all the same.
fn usage_error() -> ExitCode {
    let _ = writeln!(io::stderr(), "{}", usage());
    ExitCode::from(2)
}

/// The `region` parameter, a sheet or board area by its `min` and `max` corners, if given.
fn picture_region(params: &serde_json::Map<String, Value>) -> Result<Option<[Point; 2]>, Failure> {
    let Some(value) = params.get("region").filter(|value| !value.is_null()) else { return Ok(None) };
    let invalid = |message: String| Failure::new(ErrorCode::InvalidParams, message);
    if !value.as_object().is_some_and(|region| region.len() == 2) {
        return Err(invalid("`region` must hold `min` and `max`".into()));
    }
    let corner = |key: &str| serde_json::from_value(value[key].clone()).map_err(|error| invalid(format!("`region.{key}`: {error}")));
    Ok(Some([corner("min")?, corner("max")?]))
}

/// Whether the `theme` parameter asks for the dark theme; light when omitted.
fn picture_dark(params: &serde_json::Map<String, Value>) -> Result<bool, Failure> {
    match params.get("theme").filter(|value| !value.is_null()).map(Value::as_str) {
        None | Some(Some("light")) => Ok(false),
        Some(Some("dark")) => Ok(true),
        Some(_) => Err(Failure::new(ErrorCode::InvalidParams, "`theme` must be light or dark")),
    }
}

/// The board named by the `board` parameter, or the project's only board.
fn picture_board(project: &Project, params: &serde_json::Map<String, Value>) -> Result<BoardTarget, Failure> {
    let id = match params.get("board").filter(|value| !value.is_null()) {
        None => None,
        Some(value) => Some(value.as_str().ok_or_else(|| Failure::new(ErrorCode::InvalidParams, "`board` must be a board UUID string"))?),
    };
    project.resolve_board(id).map_err(Failure::from)
}

/// Schema of the `region`, `theme`, `width` and `height` parameters that the 2D picture commands
/// share. `area` names what a region is cut from.
fn picture_properties(area: &str, default: [u32; 2]) -> serde_json::Map<String, Value> {
    let corner = |description: String| {
        json!({
            "type": "object", "additionalProperties": false, "required": ["x_nm", "y_nm"], "description": description,
            "properties": {"x_nm": {"type": "integer"}, "y_nm": {"type": "integer"}}
        })
    };
    let side = |axis: &str, default: u32| json!({"type": "integer", "minimum": 1, "maximum": MAX_SIDE, "default": default, "description": format!("Image {axis} in pixels")});
    [
        (
            "region",
            json!({
                "type": "object", "additionalProperties": false, "required": ["min", "max"],
                "description": format!("Area to fit into the image; defaults to the whole {area}. The image shows more on one axis when the proportions differ; the result's `region` is the area shown"),
                "properties": {"min": corner(format!("Smallest x and y in {area} coordinates")), "max": corner("Largest x and y; y grows downward".into())}
            }),
        ),
        ("theme", json!({"type": "string", "enum": ["light", "dark"], "default": "light", "description": "Editor theme to draw with"})),
        ("width", side("width", default[0])),
        ("height", side("height", default[1])),
    ]
    .into_iter()
    .map(|(key, schema)| (key.to_owned(), schema))
    .collect()
}

/// The parameter object of a picture command, after checking the request's API version and that
/// every key is one of `known`. Omitted parameters are an empty object.
fn picture_params(command: &str, request: &Value, known: &[&str]) -> Result<serde_json::Map<String, Value>, Failure> {
    if let Some(version) = request.get("version").filter(|version| !version.is_null()) {
        command_api::check_version(command, version, COMMAND_API_VERSION).map_err(Failure::from)?;
    }
    let invalid = |message: String| Failure::new(ErrorCode::InvalidParams, message);
    let params = match request.get("params") {
        None | Some(Value::Null) => return Ok(serde_json::Map::new()),
        Some(Value::Object(params)) => params,
        Some(_) => return Err(invalid(format!("`{command}` requires a parameter object"))),
    };
    match params.keys().find(|key| !known.contains(&key.as_str())) {
        Some(key) => Err(invalid(format!("unknown parameter `{key}` for `{command}`"))),
        None => Ok(params.clone()),
    }
}

/// The `width` and `height` parameters within the accepted range, or `default` where omitted.
fn picture_size(params: &serde_json::Map<String, Value>, default: [u32; 2]) -> Result<[u32; 2], Failure> {
    let invalid = |message: String| Failure::new(ErrorCode::InvalidParams, message);
    let side = |key: &str, default: u32| match params.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_u64()
            .and_then(|side| u32::try_from(side).ok())
            .ok_or_else(|| invalid(format!("`{key}` must be an integer between 1 and {MAX_SIDE}"))),
    };
    let size = [side("width", default[0])?, side("height", default[1])?];
    check_size(size).map_err(invalid)?;
    Ok(size)
}

/// Return the reply unless its image makes it larger than one MCP message may be.
fn picture_reply(reply: Value, size: [u32; 2]) -> Result<Value, Failure> {
    check_reply_size(&reply).map_err(|_| {
        Failure::new(ErrorCode::CapExceeded, format!("The {}×{} snapshot exceeds the MCP reply limit; ask for a smaller size", size[0], size[1]))
    })?;
    Ok(reply)
}

/// Only a session without a split project can export without a directory guard.
/// A failed binding is distinct from an archive or a new project.
type StepFolder = Result<Option<pcbcraft_storage::SessionFolder>, String>;

/// Headless MCP backend that augments `Headless` with read-only picture and
/// mechanical inspection commands and the STEP assembly export (`pcb.export_step`),
/// keeping live `ui.screenshot` semantics untouched.
struct CliHeadless {
    inner: Headless,
    /// Directory identity from the split reader, used to check STEP destinations.
    protected: StepFolder,
}

impl CliHeadless {
    fn new(inner: Headless) -> Self {
        Self { inner, protected: Ok(None) }
    }

    /// Move the reader's output guard into the backend before handing the save baseline to `headless`.
    fn from_opened(scope: SessionScope, path: Option<&Path>, mut project: Option<Opened>) -> Self {
        let folder = project.as_mut().map_or(Ok(None), |opened| std::mem::replace(&mut opened.folder, Ok(None)));
        Self::new(headless(scope, path, project)).with_protected_folder(folder)
    }

    /// Add the folders named with `--library` to the session's catalog.
    fn with_libraries(mut self, libraries: libraries::Libraries) -> Result<Self, String> {
        for (id, source) in libraries.sources {
            self.inner.install_library_source(&id, source).map_err(|error| error.to_string())?;
        }
        Ok(self)
    }

    /// Refuse `pcb.export_step` destinations inside `folder`, the opened project's own folder.
    fn with_protected_folder(mut self, folder: StepFolder) -> Self {
        self.protected = folder;
        self
    }

    fn export_step_descriptor() -> Value {
        json!({
            "id": EXPORT_STEP_COMMAND,
            "title": "Export STEP Assembly",
            "summary": "Write the board solid and each placed footprint's bound 3D model as one AP242 STEP assembly at a new absolute path, as File › Export STEP… does. Component occurrences are named by reference designator (disambiguated when shared or reserved; returned in `components[].reference`); the board is `board`. The board needs a Board Outline and a declared finished thickness. Models come from the project, the bundled libraries and the library folders the session was started with (`--library`). Missing or unreadable models are listed in `unbound`; models without redistribution permission and parts left out by the options are listed in `excluded`. A size or hash mismatch in a model the project carries stops export; one in a library folder leaves its parts in `unbound`. Identical inputs including available models give identical bytes. Edit scope only. Creates a new file and checks it is outside the split project. On Unix keep the output directory and its ancestors stable: concurrent moves can leave output inside the project on success or failure. For split projects the reply names the resolved destination.",
            "params": {
                "type": "object",
                "additionalProperties": false,
                "required": ["path"],
                "properties": {
                    "path": {"type": "string", "minLength": 1, "maxLength": 4096, "description": "Absolute path of the new .step file"},
                    "board": {"type": "string", "description": "Board UUID when the project has multiple boards; defaults to the sole board"},
                    "include_components": {"type": "boolean", "default": true, "description": "Place each footprint's bound 3D model"},
                    "include_copper": {"type": "boolean", "default": false, "description": "Add outer copper as solids on the board faces. Refuse unavailable pours or via teardrops; intentionally removed pours stay unfilled."},
                    "origin_nm": {"type":"array", "items":{"type":"integer"}, "minItems":3, "maxItems":3, "default":[0,0,0], "description":"Board/1 point [X,Y,Z] in nm mapped to STEP zero (+Y up, +Z above board)"},
                    "variant": {"type": "string", "minLength": 1, "maxLength": 80, "description": "Assembly variant name or UUID; include only fitted parts, using substituted models. Omit for Base."},
                    "exclude_dnp": {"type": "boolean", "default": false, "description": "Leave out do-not-populate parts and placements waiting for removal"}
                }
            }
        })
    }

    /// Write the open project's board assembly to a new file. Scope, then parameters, then the
    /// destination are checked before anything is read or written.
    fn execute_export_step(&self, request: &Value) -> Result<Value, Failure> {
        let invalid = |message: String| Failure::new(ErrorCode::InvalidParams, message);
        if self.scope() != Some(SessionScope::Edit) {
            return Err(pcbcraft_engine::CommandError::OutOfScope { command: EXPORT_STEP_COMMAND }.into());
        }
        let protected = self
            .protected
            .as_ref()
            .map_err(|error| Failure::new(ErrorCode::Unavailable, format!("Cannot verify the project folder for STEP export: {error}")))?;
        let params = picture_params(
            EXPORT_STEP_COMMAND,
            request,
            &["path", "board", "include_components", "include_copper", "exclude_dnp", "origin_nm", "variant"],
        )?;
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty() && path.chars().count() <= 4096 && Path::new(path).is_absolute())
            .map(PathBuf::from)
            .ok_or_else(|| invalid("`path` must be an absolute path of at most 4096 characters".into()))?;
        let flag = |key: &str, default: bool| match params.get(key) {
            None | Some(Value::Null) => Ok(default),
            Some(value) => value.as_bool().ok_or_else(|| invalid(format!("`{key}` must be true or false"))),
        };
        let defaults = StepOptions::default();
        let options = StepOptions {
            variant: match params.get("variant") {
                None | Some(Value::Null) => None,
                Some(Value::String(name)) if (1..=80).contains(&name.chars().count()) => Some(name.clone()),
                _ => return Err(invalid("`variant` must be a name or UUID of 1 to 80 characters".into())),
            },
            include_components: flag("include_components", defaults.include_components)?,
            include_copper: flag("include_copper", defaults.include_copper)?,
            exclude_dnp: flag("exclude_dnp", defaults.exclude_dnp)?,
            origin_nm: match params.get("origin_nm") {
                None => defaults.origin_nm,
                Some(value) => {
                    serde_json::from_value(value.clone()).map_err(|_| invalid("`origin_nm` must be three integer coordinates [X,Y,Z]".into()))?
                }
            },
        };
        if pcbcraft_storage::output_filename(&path).is_none() {
            return Err(invalid(format!("{} must name an ordinary file", path.display())));
        }
        if std::fs::symlink_metadata(&path).is_ok() {
            return Err(invalid(format!("{} already exists; existing files are never replaced. Choose an unused destination.", path.display())));
        }
        let folder = protected.as_ref().map(pcbcraft_storage::SessionFolder::for_export).transpose().map_err(|e| invalid(e.to_string()))?;
        let destination = NewOutput::bind(&path, folder.as_ref(), "STEP output").map_err(invalid)?;
        let written_path =
            destination.destination().into_os_string().into_string().map_err(|_| invalid("resolved output path is not UTF-8".into()))?;
        let project = self.inner.project().ok_or_else(|| Failure::new(ErrorCode::Unavailable, "no project is open"))?;
        let target = picture_board(&project, &params)?;
        let board = project.board_view(target).ok_or_else(|| Failure::new(ErrorCode::NotFound, "the addressed board is unavailable"))?;
        let catalog = self.inner.model_catalog();
        let export = step_export::export(&project, board, Some(&*catalog), options)
            .map_err(|error| Failure::new(ErrorCode::Unavailable, error.to_string()))?;
        destination.write(&export.step).map_err(|message| Failure::new(ErrorCode::Unavailable, message))?;
        let mut reply = export.summary();
        reply["path"] = json!(written_path);
        Ok(reply)
    }

    fn render_snapshot_descriptor() -> Value {
        json!({
            "id": RENDER_SNAPSHOT_COMMAND,
            "title": "Render 3D Board Snapshot",
            "summary": "Render a deterministic headless 3D PNG snapshot of a board from a named view using the shared software rasterizer. Copper pours are filled as in the desktop 3D view (`copper_pours` in the result says whether they are filled, removed or unavailable). Read-only; never changes the project.",
            "params": {
                "type": "object",
                "additionalProperties": false,
                "required": ["view"],
                "properties": {
                    "view": {
                        "type": "string",
                        "enum": ["top", "bottom", "front", "back", "left", "right", "iso", "isometric"],
                        "description": "Named camera orientation matching StandardView"
                    },
                    "board": {
                        "type": "string",
                        "description": "Board UUID when the project has multiple boards; defaults to the sole board"
                    },
                    "width": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_SIDE,
                        "default": SNAPSHOT_SIZE[0],
                        "description": "Snapshot width in pixels"
                    },
                    "height": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_SIDE,
                        "default": SNAPSHOT_SIZE[1],
                        "description": "Snapshot height in pixels"
                    }
                }
            }
        })
    }

    /// Render one 3D view of the open project's board. Parameters are checked before anything is
    /// drawn.
    fn execute_render_snapshot(&self, request: &Value) -> Result<Value, Failure> {
        let invalid = |message: String| Failure::new(ErrorCode::InvalidParams, message);
        let params = picture_params(RENDER_SNAPSHOT_COMMAND, request, &["view", "board", "width", "height"])?;
        let view_str = params.get("view").and_then(Value::as_str).ok_or_else(|| invalid("missing or invalid `view`".into()))?;
        let view = parse_view(view_str)
            .ok_or_else(|| invalid(format!("unknown view `{view_str}`; expected top, bottom, front, back, left, right, iso or isometric")))?;
        let size = picture_size(&params, SNAPSHOT_SIZE)?;

        let project = self.inner.project().ok_or_else(|| Failure::new(ErrorCode::Unavailable, "no project is open"))?;
        let target = picture_board(&project, &params)?;
        let board = project.board_view(target).ok_or_else(|| Failure::new(ErrorCode::NotFound, "the addressed board is unavailable"))?;
        let snapshot = render_board(board, view, size).map_err(|message| Failure::new(ErrorCode::Unavailable, message))?;
        let png_base64 = snapshot.image.to_png_base64().map_err(|message| Failure::new(ErrorCode::Unavailable, message))?;
        let mut reply = json!({
            "view": view_name(view),
            "board": target.board,
            "width": snapshot.image.width(),
            "height": snapshot.image.height(),
            "thickness_nm": snapshot.thickness.nm(),
            "nominal_thickness": snapshot.thickness == Thickness::NominalFallback,
            "copper_pours": snapshot.pours.name(),
            "mime_type": "image/png",
            "png_base64": png_base64,
        });
        if let Pours::Unavailable(message) = &snapshot.pours {
            reply["copper_pours_message"] = json!(message);
        }
        picture_reply(reply, size)
    }

    fn render_sheet_descriptor() -> Value {
        let mut properties = picture_properties("sheet", SHEET_SIZE);
        properties.insert("sheet".into(), json!({"type": "string", "description": "Sheet UUID; required when the project has multiple sheets"}));
        json!({
            "id": RENDER_SHEET_COMMAND,
            "title": "Render Schematic Sheet",
            "summary": "Render a schematic sheet to PNG as the editor draws it, without grid or selection: the whole sheet, or a region of it. Component text is left out when the scale is too small for the editor to draw it (`component_text` in the result); use a region or a larger image. Read-only; never changes the project.",
            "params": {"type": "object", "additionalProperties": false, "properties": properties}
        })
    }

    fn render_symbol_descriptor() -> Value {
        let mut properties = picture_properties("symbol", DEFAULT_SYMBOL_SIZE);
        properties.remove("region");
        properties.extend([
            ("library".to_owned(), json!({"type": "string", "description": "Exact library identity; use with definition and definition_revision"})),
            ("definition".to_owned(), json!({"type": "string", "description": "Exact native symbol identity"})),
            ("definition_revision".to_owned(), json!({"type": "integer", "minimum": 1, "description": "Exact symbol revision"})),
            (
                "symbol".to_owned(),
                json!({"type": "string", "description": "Placed symbol ID; draws the definition pinned in the project instead"}),
            ),
            (
                "unit".to_owned(),
                json!({"type": "string", "description": "Unit ID as in library.read_symbol; defaults to the placed symbol's unit, or the definition's first one"}),
            ),
        ]);
        json!({
            "id": RENDER_SYMBOL_COMMAND,
            "title": "Render Symbol Definition",
            "summary": "Render one unit of a symbol definition to PNG as the schematic editor draws a new placement: body, pins, pin names and numbers, reference, value and visible fields. Addressed like library.read_symbol, by library record or placed symbol. Read-only; never changes the project.",
            "params": {"type": "object", "additionalProperties": false, "properties": properties}
        })
    }

    fn render_layout_descriptor() -> Value {
        let mut properties = picture_properties("board", LAYOUT_SIZE);
        properties.insert(
            "compare_to".to_owned(),
            json!({"type": "string", "minLength": 1, "maxLength": 4096,
            "description": "Mark changes since this earlier project folder or .pc archive (absolute path, edit scope only)"}),
        );
        properties.extend([
            ("board".to_owned(), json!({"type": "string", "description": "Board UUID; required when the project has multiple boards"})),
            (
                "layers".to_owned(),
                json!({"type": "array", "items": {"type": "string"}, "description": "UUIDs of the layers to show; defaults to every layer except fabrication and courtyard, as in a new board view"}),
            ),
            (
                "side".to_owned(),
                json!({"type": "string", "enum": ["top", "bottom"], "default": "top", "description": "Side the board is seen from; from the bottom x runs from right to left. The copper layer nearest to the viewer is drawn in front"}),
            ),
        ]);
        json!({
            "id": RENDER_LAYOUT_COMMAND,
            "title": "Render PCB Layout",
            "summary": "Render the 2D PCB layout to PNG as the board editor draws it, without grid or selection: copper, zone fills, silkscreen, drawings, net names and airwires of the whole board or a region of it. Read-only; never changes the project.",
            "params": {"type": "object", "additionalProperties": false, "properties": properties}
        })
    }

    /// Render one board of the open project in 2D. Parameters are checked before anything is drawn.
    fn execute_render_layout(&self, request: &Value) -> Result<Value, Failure> {
        let invalid = |message: String| Failure::new(ErrorCode::InvalidParams, message);
        let params =
            picture_params(RENDER_LAYOUT_COMMAND, request, &["board", "region", "layers", "side", "theme", "width", "height", "compare_to"])?;
        let size = picture_size(&params, LAYOUT_SIZE)?;
        let layers = params
            .get("layers")
            .filter(|value| !value.is_null())
            .map(|value| serde_json::from_value(value.clone()).map_err(|error| invalid(format!("`layers` must be an array of layer UUIDs: {error}"))))
            .transpose()?;
        let bottom = match params.get("side").filter(|value| !value.is_null()).map(Value::as_str) {
            None | Some(Some("top")) => false,
            Some(Some("bottom")) => true,
            Some(_) => return Err(invalid("`side` must be top or bottom".into())),
        };
        let view = LayoutView { region: picture_region(&params)?, layers, bottom, dark: picture_dark(&params)? };
        let project = self.inner.project().ok_or_else(|| Failure::new(ErrorCode::Unavailable, "no project is open"))?;
        let target = picture_board(&project, &params)?;
        let board = project.board_view(target).ok_or_else(|| Failure::new(ErrorCode::NotFound, "the addressed board is unavailable"))?;
        let snapshot = if let Some(path) = params.get("compare_to").filter(|value| !value.is_null()) {
            if self.scope() != Some(SessionScope::Edit) {
                return Err(pcbcraft_engine::CommandError::OutOfScope { command: RENDER_LAYOUT_COMMAND }.into());
            }
            let path = path
                .as_str()
                .filter(|path| path.chars().count() <= 4096 && Path::new(path).is_absolute())
                .ok_or_else(|| invalid("`compare_to` must be an absolute path of at most 4096 characters".into()))?;
            let earlier = read_copy(Path::new(path))?;
            render_comparison(&earlier, &project, target, &view, size)
        } else {
            render_layout(board, &view, size)
        }
        .map_err(invalid)?;
        let png_base64 = snapshot.image.to_png_base64().map_err(|message| Failure::new(ErrorCode::Unavailable, message))?;
        let [min, max] = snapshot.region;
        let mut reply = json!({
            "board": target.board,
            "width": size[0],
            "height": size[1],
            "theme": if view.dark { "dark" } else { "light" },
            "side": if bottom { "bottom" } else { "top" },
            "region": {"min": min, "max": max},
            "layers": snapshot.layers.iter().map(|layer| json!({"id": layer.id, "name": layer.name})).collect::<Vec<_>>(),
            "active_layer": snapshot.active,
            "copper_pours": snapshot.pours.name(),
            "mime_type": "image/png",
            "png_base64": png_base64,
        });
        if let Pours::Unavailable(message) = &snapshot.pours {
            reply["copper_pours_message"] = json!(message);
        }
        picture_reply(reply, size)
    }

    /// Render one sheet of the open project. Parameters are checked before anything is drawn.
    fn execute_render_sheet(&self, request: &Value) -> Result<Value, Failure> {
        let invalid = |message: String| Failure::new(ErrorCode::InvalidParams, message);
        let params = picture_params(RENDER_SHEET_COMMAND, request, &["sheet", "region", "theme", "width", "height"])?;
        let size = picture_size(&params, SHEET_SIZE)?;
        let region = picture_region(&params)?;
        let dark = picture_dark(&params)?;
        let sheet = match params.get("sheet") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_str().ok_or_else(|| invalid("`sheet` must be a sheet UUID string".into()))?),
        };
        let project = self.inner.project().ok_or_else(|| Failure::new(ErrorCode::Unavailable, "no project is open"))?;
        let target = project.resolve_sheet(sheet).map_err(Failure::from)?;
        let project = project.for_sheet(target).ok_or_else(|| Failure::new(ErrorCode::NotFound, "the addressed sheet is unavailable"))?;
        let snapshot = render_sheet(&project, region, size, dark).map_err(invalid)?;
        let png_base64 = snapshot.image.to_png_base64().map_err(|message| Failure::new(ErrorCode::Unavailable, message))?;
        let [min, max] = snapshot.region;
        picture_reply(
            json!({
                "sheet": target.id(),
                "width": size[0],
                "height": size[1],
                "theme": if dark { "dark" } else { "light" },
                "region": {"min": min, "max": max},
                "component_text": snapshot.component_text,
                "mime_type": "image/png",
                "png_base64": png_base64,
            }),
            size,
        )
    }

    /// Render one unit of a symbol definition. Parameters are checked before anything is drawn.
    fn execute_render_symbol(&self, request: &Value) -> Result<Value, Failure> {
        let invalid = |message: String| Failure::new(ErrorCode::InvalidParams, message);
        let params = picture_params(
            RENDER_SYMBOL_COMMAND,
            request,
            &["library", "definition", "definition_revision", "symbol", "unit", "theme", "width", "height"],
        )?;
        let size = picture_size(&params, DEFAULT_SYMBOL_SIZE)?;
        let dark = picture_dark(&params)?;
        // Null means omitted, as for the other pictures.
        let given = |name: &str| params.get(name).filter(|value| !value.is_null());
        let unit = given("unit").map(|value| value.as_str().ok_or_else(|| invalid("`unit` must be a unit ID string".into()))).transpose()?;
        let address = ["library", "definition", "definition_revision", "symbol"];
        let address: serde_json::Map<_, _> = address.iter().filter_map(|name| Some(((*name).to_owned(), given(name)?.clone()))).collect();
        let (definition, placed_unit) = self.inner.addressed_symbol(&Value::Object(address))?;
        let unit = unit.or(placed_unit.as_deref()).unwrap_or_else(|| definition.unit_id());
        let snapshot = render_symbol(&definition, unit, size, dark).map_err(invalid)?;
        let png_base64 = snapshot.image.to_png_base64().map_err(|message| Failure::new(ErrorCode::Unavailable, message))?;
        let [min, max] = snapshot.region;
        picture_reply(
            json!({
                "library": definition.library,
                "definition": definition.id,
                "definition_revision": definition.revision(),
                "unit": unit,
                "units": definition.units().iter().map(|unit| unit.unit_id()).collect::<Vec<_>>(),
                "width": size[0],
                "height": size[1],
                "theme": if dark { "dark" } else { "light" },
                "region": {"min": min, "max": max},
                "symbol_text": snapshot.symbol_text,
                "mime_type": "image/png",
                "png_base64": png_base64,
            }),
            size,
        )
    }

    /// Run `command` if it is one of the picture commands, or return `None`.
    fn picture(&self, command: &Value, request: &Value) -> Option<Result<Value, Failure>> {
        match command.as_str()? {
            id @ (inspection::MEASURE | inspection::SECTION) => Some(self.inspect_board(id, request)),
            RENDER_SNAPSHOT_COMMAND => Some(self.execute_render_snapshot(request)),
            RENDER_SHEET_COMMAND => Some(self.execute_render_sheet(request)),
            RENDER_LAYOUT_COMMAND => Some(self.execute_render_layout(request)),
            RENDER_SYMBOL_COMMAND => Some(self.execute_render_symbol(request)),
            EXPORT_STEP_COMMAND => Some(self.execute_export_step(request)),
            _ => None,
        }
    }

    /// Add the picture commands to a command list. Anything but a list is returned as it is.
    fn append_descriptors(mut commands: Value) -> Value {
        if let Some(list) = commands.as_array_mut() {
            list.extend([
                Self::render_snapshot_descriptor(),
                Self::render_sheet_descriptor(),
                Self::render_layout_descriptor(),
                Self::render_symbol_descriptor(),
                Self::export_step_descriptor(),
            ]);
            list.extend(inspection::descriptors());
        }
        commands
    }
}

impl Backend for CliHeadless {
    /// Answer picture commands here and list them with the engine's; everything else goes to the
    /// headless engine.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, Failure> {
        match method {
            "engine.commands" => self.inner.call(method, params).map(Self::append_descriptors),
            "engine.execute" => self.picture(&params["command"], &params).unwrap_or_else(|| self.inner.call(method, params)),
            _ => self.inner.call(method, params),
        }
    }

    fn has_live_editor(&self) -> bool {
        self.inner.has_live_editor()
    }

    fn scope(&self) -> Option<SessionScope> {
        self.inner.scope()
    }

    /// The picture and inspection commands run in every scope; `pcb.export_step` writes a file,
    /// so it requires edit scope and a successful folder check for a split project.
    fn admits_command(&self, id: &str) -> bool {
        match id {
            EXPORT_STEP_COMMAND => self.scope() == Some(SessionScope::Edit) && self.protected.is_ok(),
            RENDER_SNAPSHOT_COMMAND
            | RENDER_SHEET_COMMAND
            | RENDER_LAYOUT_COMMAND
            | RENDER_SYMBOL_COMMAND
            | inspection::MEASURE
            | inspection::SECTION => true,
            _ => self.inner.admits_command(id),
        }
    }

    fn describe(&self) -> String {
        self.inner.describe()
    }

    fn command_catalog(&mut self) -> Result<(Value, Value), Failure> {
        let (commands, metadata) = self.inner.command_catalog()?;
        Ok((Self::append_descriptors(commands), metadata))
    }

    /// Answer a picture command without notifications, or run the request on the headless engine.
    fn execute(&mut self, request: Value) -> Result<(Value, Vec<Value>), Failure> {
        if let Some(reply) = self.picture(&request["command"], &request) {
            return reply.map(|reply| (reply, Vec::new()));
        }
        self.inner.execute(request)
    }

    fn set_timing_enabled(&mut self, enabled: bool) {
        self.inner.set_timing_enabled(enabled);
    }

    fn take_timing(&mut self) -> Option<pcbcraft_mcp::timing::PhaseDetails> {
        self.inner.take_timing()
    }

    fn supports_execute_batch(&self) -> bool {
        self.inner.supports_execute_batch()
    }

    fn execute_batch(&mut self, params: Value, cancelled: Arc<std::sync::atomic::AtomicBool>) -> Result<(Value, Vec<Value>), Failure> {
        self.inner.execute_batch(params, cancelled)
    }

    fn take_step_timings(&mut self) -> Vec<pcbcraft_mcp::timing::StepTiming> {
        self.inner.take_step_timings()
    }
}

/// Read `--models FOLDER` options, in search order, before the usual import arguments. Folders
/// must exist, so a mistyped path isn't mistaken for models KiCad doesn't have.
fn import_kicad_with_models(arguments: &[std::ffi::OsString]) -> Result<(), String> {
    let mut directories = Vec::new();
    let mut rest = arguments;
    while let [flag, folder, after @ ..] = rest
        && flag == "--models"
    {
        let directory = std::fs::canonicalize(folder).map_err(|error| format!("{}: {error}", Path::new(folder).display()))?;
        if !directory.is_dir() {
            return Err(format!("{}: --models needs a folder", Path::new(folder).display()));
        }
        directories.push(directory);
        rest = after;
    }
    if directories.len() > pcbcraft_storage::kicad::MAX_DIRECTORIES {
        return Err(format!("import-kicad takes at most {} model folders", pcbcraft_storage::kicad::MAX_DIRECTORIES));
    }
    match rest {
        [source, destination] => import_kicad(Path::new(source), None, Path::new(destination), directories),
        [flag, board, source, destination] if flag == "--board" => {
            import_kicad(Path::new(source), Some(Path::new(board)), Path::new(destination), directories)
        }
        _ => Err("import-kicad --models FOLDER needs SOURCE and DESTINATION".into()),
    }
}

/// Validate the one-file conversion before asking native storage to create a new destination.
fn import_altium(source: &Path, destination: &Path) -> Result<(), String> {
    use pcbcraft_engine::altium_import::{MAX_TEXT_BYTES, import};
    use std::io::Read;

    if !source.is_file() {
        return Err("the source must be a regular ASCII schematic file".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(source)
        .and_then(|file| file.take(MAX_TEXT_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("{}: {error}", source.display()))?;
    if bytes.len() > MAX_TEXT_BYTES {
        return Err("An Altium schematic may be at most 8 MiB.".into());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| "the Altium schematic is not UTF-8 text")?;
    let name = source.file_stem().and_then(|stem| stem.to_str()).filter(|name| !name.is_empty()).unwrap_or("Imported");
    let imported = import(text, name).map_err(|error| error.to_string())?;
    pcbcraft_storage::conversion::create(imported.project, destination, pcbcraft_storage::conversion::encoding_for(destination))?;
    println!("Imported project written to {}", destination.display());
    for (note, count) in imported.report.notes() {
        println!("  left out or changed: {note} ({count}×)");
    }
    Ok(())
}

/// Import a KiCad schematic file through the shared engine command and write the result as a
/// new project; what the import left out is printed. Nothing is written when the file is
/// refused, too large or the destination is taken.
fn import_kicad(source: &Path, board: Option<&Path>, destination: &Path, directories: Vec<std::path::PathBuf>) -> Result<(), String> {
    let models = pcbcraft_storage::kicad::ModelOptions { embed: false, directories };
    let imported = pcbcraft_storage::kicad::import_with_models(source, board, None, Some(&models))?;
    pcbcraft_storage::conversion::create(imported.project, destination, pcbcraft_storage::conversion::encoding_for(destination))?;
    report_import("Imported project", destination, imported.report.notes())
}

/// Print a "written" confirmation and the notes through fallible writes. A closed pipe is an
/// error, not a panic, and its message says the file or project was already written.
fn report_import<'a>(what: &str, destination: &Path, notes: impl Iterator<Item = (&'a str, usize)>) -> Result<(), String> {
    use std::io::Write;
    let mut text = format!("{what} written to {}\n", destination.display());
    for (note, count) in notes {
        text.push_str(&format!("  left out or changed: {note} ({count}×)\n"));
    }
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes())
        .and_then(|()| out.flush())
        .map_err(|error| format!("{what} was already written to {}, but the report could not be printed: {error}", destination.display()))
}

/// Import an EasyEDA Pro `.epru` or `.epro2` board through the shared conformance path and write
/// the result as a new project; what was left out or converted is printed.
///
/// The destination must be unused. If publication fails part way, the destination may already
/// exist or contain a recoverable or partial project; the error directs the caller to inspect
/// it and choose a new path instead of retrying the same spot.
fn import_easyeda(source: &Path, destination: &Path) -> Result<(), String> {
    let imported = pcbcraft_storage::easyeda::import_project(source)?;
    pcbcraft_storage::conversion::create(imported.project, destination, pcbcraft_storage::conversion::encoding_for(destination)).map_err(
        |error| {
            format!(
                "Could not write the imported project to {}: {error} Open that destination to verify or recover a project left there, or choose a new unused destination.",
                destination.display()
            )
        },
    )?;
    report_import("Imported project", destination, imported.report.notes())
}

/// Export a saved project's schematic sheets to a new EasyEDA Pro file; the project is read
/// without a lock and never changed. What was left out is printed.
fn export_easyeda_schematic(project: &Path, destination: &Path) -> Result<(), String> {
    // The folder root lets the export refuse a destination inside the project's own folder.
    let resolved = resolve_folder_input(project)?;
    let (project, folder) =
        pcbcraft_storage::preview_with_folder_root(&resolved).map_err(|error| format!("could not open {}: {error}", project.display()))?;
    let report = pcbcraft_storage::easyeda::export_schematic_outside(&project, destination, folder.as_ref())?;
    report_import("EasyEDA Pro schematic", destination, report.notes())
}

enum RecoveryAction<'a> {
    List(Option<&'a std::ffi::OsStr>),
    Accept(&'a std::ffi::OsStr),
    Discard(&'a std::ffi::OsStr),
}

/// Match recovery CLI options before opening the store so usage errors exit with code 2.
fn recovery_options(options: &[OsString]) -> Option<RecoveryAction<'_>> {
    match options {
        [action] if action == "list" => Some(RecoveryAction::List(None)),
        [action, project] if action == "list" => Some(RecoveryAction::List(Some(project))),
        [action, id] if action == "accept" => Some(RecoveryAction::Accept(id)),
        [action, id] if action == "discard" => Some(RecoveryAction::Discard(id)),
        _ => None,
    }
}

/// Use the same decisions as the desktop and opt-in MCP. Accept delegates subsequent
/// inspection and editing to a new stdio session, with no automatic write or discard.
fn recovery_command(action: RecoveryAction<'_>) -> Result<(), String> {
    let mut workspace = recovery::Workspace::new()?;
    match action {
        RecoveryAction::List(None) => workspace.list(None).map(|entries| println!("{entries}")),
        RecoveryAction::List(Some(project)) => {
            workspace.list(Some(project.to_str().ok_or("Expected a project UUID.")?)).map(|entries| println!("{entries}"))
        }
        RecoveryAction::Accept(id) => {
            let opened = workspace.accept(id.to_str().ok_or("Expected a recovery entry ID.")?)?;
            if opened.partial {
                eprintln!("Recovered the last readable state; some later changes could not be recovered.");
            }
            eprintln!("Recovery opened without saving; serving MCP on stdin and stdout.");
            serve(Box::new(workspace))
        }
        RecoveryAction::Discard(id) => workspace.discard(id.to_str().ok_or("Expected a recovery entry ID.")?),
    }
}

/// Use the same per-project store and retention as desktop Save.
fn history_store(project: &std::ffi::OsStr) -> Result<pcbcraft_storage::history::Store, String> {
    pcbcraft_storage::history::Store::configured(project.to_str().ok_or("Expected a project UUID.")?)
}

/// Restore or export an explicit version without opening or altering a live session.
fn materialize_history(command: &std::ffi::OsStr, project: &std::ffi::OsStr, id: &std::ffi::OsStr, destination: &Path) -> Result<(), String> {
    let store = history_store(project)?;
    let id = id.to_str().ok_or("Expected a history version ID.")?;
    if command == "project.restore_history" {
        store.restore(id, destination)?;
    } else {
        store.export(id, destination)?;
    }
    println!("History version written to {}", destination.display());
    Ok(())
}
/// Read headless options in any order, refusing all live-only options. `--read-only` and
/// `--project` may each be given once; `--library` repeats, and its folders keep their order.
fn headless_options(mut options: &[OsString]) -> Option<(SessionScope, Option<&Path>, Vec<&Path>)> {
    let (mut scope, mut path, mut libraries) = (SessionScope::Edit, None, Vec::new());
    while let Some((flag, rest)) = options.split_first() {
        match (flag, rest) {
            (flag, _) if flag == "--read-only" && scope == SessionScope::Edit => {
                scope = SessionScope::ReadOnly;
                options = rest;
            }
            (flag, [project, tail @ ..]) if flag == "--project" && path.is_none() => {
                path = Some(Path::new(project));
                options = tail;
            }
            (flag, [folder, tail @ ..]) if flag == "--library" => {
                libraries.push(Path::new(folder));
                options = tail;
            }
            _ => return None,
        }
    }
    Some((scope, path, libraries))
}

/// Start a headless session with the project at `path`, if any, and the library `folders`. The
/// libraries are read first, so a refused one leaves the project unopened: opening for edit can
/// take the writer lock and finish an interrupted save.
fn headless_session(scope: SessionScope, path: Option<&Path>, folders: &[&Path]) -> Result<CliHeadless, String> {
    let libraries = libraries::open(folders)?;
    let project = path.map(|path| load_project(path, scope)).transpose()?;
    CliHeadless::from_opened(scope, path, project).with_libraries(libraries)
}

/// A project opened for a headless session: the snapshot it serves and, in edit scope, that
/// same snapshot with the storage baseline that `file.save` writes back against.
struct Opened {
    folder: StepFolder,
    project: Arc<Project>,
    saved: Option<SaveState>,
    original: Option<SavedDesign>,
}

/// Validate a bounded native project before serving it. Read-only startup must not recover an
/// interrupted folder save or create a writer lock; ask the owner to open such a folder first.
/// Edit scope opens through the desktop's reader and keeps the baseline for `file.save`. The
/// writer lock is taken only while reading, and again only while a save checks the baseline
/// and publishes; it is never held for the session, so the desktop can open and save the same
/// project meanwhile, after which this session's `file.save` is refused. Duplicate references
/// warrant a warning, but a failed stderr write must not prevent MCP startup.
fn load_project(path: &Path, scope: SessionScope) -> Result<Opened, String> {
    let opened = match scope {
        SessionScope::ReadOnly => pcbcraft_storage::preview(path).map(|project| Opened { project, saved: None, original: None, folder: Ok(None) }),
        SessionScope::Edit => open_for_edit(path),
    }
    .map_err(|error| format!("could not open {}: {error}", path.display()))?;
    let duplicates = opened.project.duplicate_references();
    if !duplicates.is_empty() {
        let listed =
            duplicates.iter().map(|group| format!("{} ({})", group.reference, group.part_instances.join(", "))).collect::<Vec<_>>().join("; ");
        let _ = writeln!(
            io::stderr(),
            "pcbcraft-cli: warning: {} has duplicate references: {listed}. Run `annotate.preview` with `options.reset_duplicates: true` and `annotate.apply` to repair them.",
            path.display()
        );
    }
    Ok(opened)
}

/// Open `path` (made absolute against the working folder) through the desktop's reader and
/// serve the snapshot with the desktop's in-memory opening upgrades applied, such as paper for
/// a sheet without any. The upgraded snapshot is what `file.save` compares against, so an
/// upgrade alone writes nothing: a document keeps its bytes until the session edits it, and
/// then it is written with the upgrade. When bundled library migration ran on open, `disk`
/// keeps the pre-migration library addresses with paper adoption applied, so the first edited
/// or format-upgraded save writes rekeyed library assets and references together without
/// persisting auto-selected paper on untouched sheets. The baseline's disk check still uses
/// the bytes read.
fn open_for_edit(path: &Path) -> Result<Opened, String> {
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
    finish_edit_open(&path, pcbcraft_storage::in_place::open_for_export(&path))
}

/// If export-specific checks fail, take both the snapshot and its save baseline from the
/// ordinary reader. Do not try to acquire export authority from the pathname afterwards.
fn finish_edit_open(path: &Path, bound: Result<(Arc<Project>, Baseline, Option<pcbcraft_storage::SessionFolder>), String>) -> Result<Opened, String> {
    let (read, baseline, folder) = match bound {
        Ok((read, baseline, folder)) => (read, baseline, Ok(folder)),
        Err(error) => {
            let (read, baseline) = pcbcraft_storage::in_place::open(path)?;
            (read, baseline, Err(error))
        }
    };
    let migrated = migrate_bundled_libraries(read.clone())?;
    let project = adopt_paper(migrated.clone());
    let original = SavedDesign::before_upgrade(&read, &project);
    let disk = if Arc::ptr_eq(&migrated, &read) { project.clone() } else { adopt_paper(read) };
    let saved = SaveState { opened: project.clone(), disk, baseline };
    Ok(Opened { project, saved: Some(saved), original, folder })
}

/// One `compare` input as read: a netlist file, or the position of a saved project.
enum Loaded {
    Netlist(Box<Netlist>),
    Project(usize),
}

/// A project input with a folder resolved to its canonical path. A folder may be named without a
/// file name, such as `.` or `..`, which the preview reader cannot place; a file is returned as
/// given. Errors name the path as the caller wrote it.
pub(crate) fn resolve_folder_input(path: &Path) -> Result<PathBuf, String> {
    if path.is_dir() {
        std::fs::canonicalize(path).map_err(|error| format!("could not open {}: {error}", path.display()))
    } else {
        Ok(path.to_path_buf())
    }
}

/// Read one comparison input. A folder, a `.pc` package or a file named `project.json` is a
/// saved project, opened read-only into `projects`; any other file is a netlist export, read
/// up to one byte past the size limit and refused before parsing if it exceeds that limit.
fn load_input(path: &Path, projects: &mut Vec<(Arc<Project>, String)>) -> Result<Loaded, String> {
    // Unix already checks each component during lookup. Canonicalizing a relative
    // path there can require access above the process's working directory.
    #[cfg(windows)]
    check_parent_traversals(path).map_err(|error| format!("could not open {}: {error}", path.display()))?;
    let saved = path.is_dir()
        || path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("pc"))
        || path.file_name().is_some_and(|name| name == "project.json");
    if saved {
        let refused = |error: String| format!("could not open {}: {error}", path.display());
        // A folder may be named without a file name, such as `.` or `..`, which `preview`
        // cannot place. Resolve folders first; errors still name the path as given.
        let resolved = if path.is_dir() { std::fs::canonicalize(path).map_err(|error| refused(error.to_string()))? } else { path.to_path_buf() };
        let project = pcbcraft_storage::preview(&resolved).map_err(refused)?;
        projects.push((project, path.display().to_string()));
        return Ok(Loaded::Project(projects.len() - 1));
    }
    read_netlist(path).map(|netlist| Loaded::Netlist(Box::new(netlist)))
}

fn read_limited(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|source| source.take(MAX_TEXT_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(format!("{} is larger than the 8 MiB netlist limit", path.display()));
    }
    String::from_utf8(bytes).map_err(|error| format!("could not read {}: {error}", path.display()))
}

fn read_netlist(path: &Path) -> Result<Netlist, String> {
    Netlist::parse(&read_limited(path)?).map_err(|error| format!("{}: {error}", path.display()))
}

/// Validate all three file paths before Windows can normalize a missing directory away.
fn twin_report(map: &Path, reference: &Path, twin: &Path) -> Result<Value, String> {
    #[cfg(windows)]
    for path in [map, reference, twin] {
        check_parent_traversals(path).map_err(|error| format!("could not open {}: {error}", path.display()))?;
    }
    let pins: Vec<TwinPin> = serde_json::from_str(&read_limited(map)?).map_err(|error| format!("{}: {error}", map.display()))?;
    compare_twins(&read_netlist(reference)?, &read_netlist(twin)?, &pins).map_err(|error| error.to_string())
}

/// Compare the netlist files or saved projects in `args` with the first and print the report on
/// stdout. `--full` may appear anywhere in `args`. Returns 0 when every input is identical to
/// the first, 1 on any difference (even just a note), and 2 when an input is refused (reason on stderr).
fn compare(args: &[OsString]) -> ExitCode {
    if let [flag, map, reference, twin] = args
        && flag == "--pin-map"
    {
        return print_comparison(twin_report(Path::new(map), Path::new(reference), Path::new(twin)), "matches");
    }
    if args.iter().any(|arg| arg == "--pin-map") {
        return usage_error();
    }
    let detail = if args.iter().any(|arg| arg == "--full") { Detail::Full } else { Detail::Summary };
    let paths: Vec<&OsString> = args.iter().filter(|arg| *arg != "--full").collect();
    if !(MIN_INPUTS..=MAX_INPUTS).contains(&paths.len()) {
        let _ = writeln!(io::stderr(), "pcbcraft-cli: a comparison reads {MIN_INPUTS} to {MAX_INPUTS} inputs, not {}", paths.len());
        return ExitCode::from(2);
    }
    let mut projects = Vec::new();
    let report = paths.iter().map(|path| load_input(Path::new(path), &mut projects)).collect::<Result<Vec<_>, _>>().and_then(|loaded| {
        let inputs = loaded
            .into_iter()
            .map(|input| match input {
                Loaded::Netlist(netlist) => Ok(Input::Document(netlist)),
                Loaded::Project(index) => {
                    let (project, name) = projects.get(index).ok_or("a saved project was not kept")?;
                    Ok(Input::Project { project, name })
                }
            })
            .collect::<Result<Vec<_>, String>>()?;
        compare_inputs(inputs, detail).map_err(|error| error.to_string())
    });
    print_comparison(report, "identical")
}

fn print_comparison(report: Result<Value, String>, success: &str) -> ExitCode {
    match report {
        Ok(report) => {
            let _ = writeln!(io::stdout(), "{report}");
            if report[success] == true { ExitCode::SUCCESS } else { ExitCode::from(1) }
        }
        Err(error) => {
            let _ = writeln!(io::stderr(), "pcbcraft-cli: {error}");
            ExitCode::from(2)
        }
    }
}

/// A headless session whose `file.save_as` writes new project copies through [`save_copy`] and
/// whose `file.save` writes back to the opened project through [`save_in_place`]. `file.versions`
/// and `file.restore_version` read the repository of the opened project, `file.local_versions` and
/// `file.restore_local_version` read its local history, `file.compare_board` reads prepared copies,
/// and `file.compare_design` reads saved addresses. `file.import_kicad` reads KiCad files through
/// [`read_kicad`]. Read-only sessions refuse these commands as out of scope.
fn headless(scope: SessionScope, source: Option<&Path>, opened: Option<Opened>) -> Headless {
    let source_folder = source.and_then(project_folder);
    let (project, mut saved, original) = match opened {
        Some(Opened { project, saved, original, .. }) => (Some(project), saved, original),
        None => (None, None, None),
    };
    let source = source.and_then(|source| std::path::absolute(source).ok());
    let local = local_versions(project.as_deref());
    Headless::with_scope(scope, project)
        .with_save(Save::new(move |project| save_in_place(&mut saved, project)))
        .with_save_as(SaveAs::new(move |project, destination, encoding| {
            save_copy(project, &destination, encoding, source_folder.as_deref().map(Protected::SourceFolder))
        }))
        .with_versions(project_versions(source))
        .with_local_versions(local)
        .with_read_copy(ReadCopy::new(read_copy).with_saved_design(original, |path| {
            pcbcraft_storage::preview_saved(path)
                .map_err(|error| Failure::new(ErrorCode::Unavailable, format!("could not open {}: {error}", path.display())))
        }))
        .with_import_kicad(ImportKicad::new(read_kicad))
}

/// Read and convert KiCad files for `file.import_kicad` with the importer `import-kicad` and
/// the desktop use, and the same model linking as `import-kicad` without `--models`. Nothing is
/// written or locked. A design the importer refuses keeps the importer's own code, such as
/// `invalid_params` or `cap_exceeded`; any other failure, such as an input, companion or board
/// that is missing or may not be read, is `unavailable`. The message is the importer's, which
/// names the file.
fn read_kicad(source: &Path, board: Option<&Path>) -> Result<pcbcraft_engine::kicad_import::Imported, Failure> {
    use pcbcraft_storage::kicad::{ImportStage, ModelOptions, import_with_progress};
    let mut refused = None;
    import_with_progress(source, board, None, Some(&ModelOptions::default()), &mut |stage| {
        if let ImportStage::Refused { code, .. } = stage {
            refused = Some(code);
        }
    })
    .map_err(|message| Failure::new(refused.unwrap_or(ErrorCode::Unavailable), message))
}

/// Read the Git versions of the project opened from `source` for `file.versions` and
/// `file.restore_version`. Every failure is `unavailable`, as is a session without a project file.
fn project_versions(source: Option<PathBuf>) -> ProjectVersions {
    let unavailable = |message: String| Failure::new(ErrorCode::Unavailable, message);
    let reader = source.clone();
    let open = move |source: &Option<PathBuf>| match source {
        Some(path) => History::open(path).map_err(unavailable),
        None => Err(unavailable("This session was started without a project file, so it has no versions.".into())),
    };
    ProjectVersions::new(
        move |limit| {
            let listed = open(&source)?.versions(limit).map_err(unavailable)?;
            serde_json::to_value(listed).map_err(|error| unavailable(error.to_string()))
        },
        move |commit| open(&reader)?.read(commit).map_err(unavailable),
    )
}

/// List and copy out the local history of `opened`, the project read from the session's project
/// file, for `file.local_versions` and `file.restore_local_version`. The store and its retention are
/// the ones the desktop and `project.list_history` use. A session without a project file, one whose
/// open project is no longer the opened one, a version that is not kept, a busy or unreadable
/// store and a failed write are `unavailable`; a refused destination is `invalid_params`.
fn local_versions(opened: Option<&Project>) -> LocalVersions {
    let unavailable = |message: String| Failure::new(ErrorCode::Unavailable, message);
    let opened = opened.map(Project::id);
    let store = move |project: &Project| match opened {
        None => Err(unavailable("This session was started without a project file, so it has no local saved versions.".into())),
        Some(id) if id != project.id() => Err(unavailable(
            "The open project is not the one this session opened. Start a session with its project file to use its local saved versions.".into(),
        )),
        Some(id) => pcbcraft_storage::history::Store::configured(&id.to_string()).map_err(unavailable),
    };
    LocalVersions::new(
        move |project| {
            let listed = store(project)?.list().map_err(unavailable)?;
            serde_json::to_value(listed).map_err(|error| unavailable(error.to_string()))
        },
        move |project, id, destination, as_folder| {
            let store = store(project)?;
            let listed = store.list().map_err(unavailable)?;
            let entry = listed.iter().find(|entry| entry.id == id).ok_or_else(|| {
                unavailable(format!("No local version has the ID {id}: it is unknown or has expired. file.local_versions lists the versions kept."))
            })?;
            let shown = destination.display();
            refuse_taken(destination)?;
            if let Some(Err(error)) = destination.parent().map(std::fs::canonicalize) {
                return Err(unavailable(format!("could not open the folder for {shown}: {error}")));
            }
            store.check_destination(destination).map_err(|error| Failure::new(ErrorCode::InvalidParams, format!("{shown}: {error}")))?;
            let written = if as_folder { store.export(id, destination) } else { store.restore(id, destination) };
            written.map_err(|error| unavailable(format!("could not write the version to {shown}: {error}")))?;
            Ok(if as_folder || entry.format == "folder" { Encoding::Json } else { Encoding::Zip })
        },
    )
}

/// Read another saved copy of a project for `file.compare_board`, without taking its writer lock,
/// recovering an interrupted save or writing anything.
fn read_copy(path: &Path) -> Result<Arc<Project>, Failure> {
    pcbcraft_storage::preview(path).map_err(|error| Failure::new(ErrorCode::Unavailable, format!("could not open {}: {error}", path.display())))
}

/// A `file.save_as` writer for recovery edit sessions (`mcp --recovery` and `recovery accept`).
/// Writes only a new copy outside the recovery store without altering or cleaning up any entry.
pub(crate) fn recovery_save_as(recovery_dir: PathBuf) -> SaveAs {
    SaveAs::new(move |project, destination, encoding| save_copy(project, &destination, encoding, Some(Protected::RecoveryFolder(&recovery_dir))))
}

/// A folder that `file.save_as` must not write into or collide with.
enum Protected<'a> {
    /// The canonical folder an ordinary `--project` session opened from (always exists).
    SourceFolder(&'a Path),
    /// The local recovery store folder, which may be relative or not exist yet.
    RecoveryFolder(&'a Path),
}

/// Write a headless session's snapshot back to the project it opened, for `file.save`, through
/// the desktop's in-place save in pcbcraft-storage: documents the session did not change keep
/// their bytes, and an unchanged project writes nothing. `saved` holds the snapshot as last
/// read or written with its baseline and advances only after a successful save, so the next
/// save checks the disk against what this session wrote. A session without one (no
/// `--project`) has no saved location. Every refusal is `unavailable` and leaves the files and
/// `saved` as they were: a different project than the one opened (after `project.new`, say), a
/// project changed on disk since it was opened or last saved, a writer lock held by another
/// saver (not waited for), or an I/O failure. A command that replaces the project retires this
/// location in the MCP `file.save` dispatch before this writer runs, even when a deterministic
/// import keeps the same project ID; undoing back to an edit of the opened project restores the
/// dispatch, and this writer still checks the opened project ID and disk baseline. The exception
/// is a folder save that fails after publishing its recovery journal: `saved` then keeps its
/// snapshot with the storage retry baseline, so the next `file.save` accepts this session's own
/// recovered write (#1046).
fn save_in_place(saved: &mut Option<SaveState>, project: Arc<Project>) -> Result<SavedProject, Failure> {
    let Some(SaveState { opened, disk, baseline }) = saved.as_mut() else {
        return Err(Failure::new(ErrorCode::Unavailable, "This session has no saved location; use file.save_as to write a new project."));
    };
    if !opened.same_document(&project) {
        return Err(Failure::new(
            ErrorCode::Unavailable,
            "The open project is not the one this session opened; use file.save_as to write it as a new project.",
        ));
    }
    // Preserve no-op saves, but compare edited or format-upgraded documents with their actual disk inputs.
    // Otherwise an unchanged upgraded board can retain old references to rekeyed assets.
    let unchanged = Arc::ptr_eq(opened, &project);
    let upgraded = baseline.needs_upgrade();
    let previous = if unchanged && !upgraded { &*opened } else { &*disk };
    let (written, next) = match baseline.save(project, Some(previous), &mut |_| Ok(())) {
        Ok(written) => written,
        Err(error) => {
            let path = baseline.path().display().to_string();
            let (message, retry) = error.into_parts();
            if let Some(retry) = retry {
                *baseline = retry;
            }
            return Err(Failure::new(ErrorCode::Unavailable, format!("could not save {path}: {message}")));
        }
    };
    let result = SavedProject { snapshot: Arc::clone(&written), path: next.path().to_owned(), encoding: next.encoding() };
    if !unchanged || upgraded {
        *disk = written.clone();
    }
    *opened = written;
    *baseline = next;
    Ok(result)
}

/// The saved bytes may predate in-memory library upgrades until the first edit; `disk` retains
/// pre-migration library addresses while matching opening-time paper adoption for sheet retention.
struct SaveState {
    opened: Arc<Project>,
    disk: Arc<Project>,
    baseline: Baseline,
}

/// The canonical folder an opened native project lives in: the folder itself, or the parent of
/// its entry point (`project.json`, or a legacy JSON `project.pc`). A `.pc` archive, even one
/// named `project.pc`, or a source that cannot be resolved, has none.
fn project_folder(source: &Path) -> Option<PathBuf> {
    let folder = if source.is_dir() {
        source
    } else if source.file_name().is_some_and(|name| name == OsStr::new(ENTRY_POINT) || (name == OsStr::new("project.pc") && !is_archive(source))) {
        source.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."))
    } else {
        return None;
    };
    std::fs::canonicalize(folder).ok()
}

/// Whether `path` starts with a ZIP signature, as storage judges a `.pc` container. A missing,
/// unreadable or shorter file is not an archive, so a legacy folder entry keeps its folder.
fn is_archive(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0; 4];
    std::fs::File::open(path).and_then(|mut file| file.read_exact(&mut head)).is_ok() && Encoding::detect(&head) == Encoding::Zip
}

/// The closest ancestor of `path` that exists, resolved through symlinks, so a destination under
/// folders that don't exist yet is judged by where it would be created. `None` when no ancestor
/// exists or can be resolved.
fn nearest_existing_ancestor(path: &Path) -> Option<PathBuf> {
    path.ancestors().skip(1).find(|ancestor| std::fs::symlink_metadata(ancestor).is_ok()).and_then(|ancestor| std::fs::canonicalize(ancestor).ok())
}

/// Windows can collapse `..` before the filesystem checks the preceding directory.
/// Verify each traversal against the original path before classifying or resolving it.
fn check_parent_traversals(path: &Path) -> io::Result<()> {
    for ancestor in path.ancestors() {
        if ancestor.components().next_back() == Some(std::path::Component::ParentDir) {
            let parent = ancestor.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
            if !std::fs::canonicalize(parent)?.is_dir() {
                return Err(io::ErrorKind::NotADirectory.into());
            }
        }
    }
    Ok(())
}

/// Resolve `path` by canonicalizing its closest existing prefix (itself or an ancestor) and
/// appending any remaining normal components. A `..` after a component that does not exist (or
/// cannot be canonicalized, such as a broken symlink or unreadable parent) returns `None`
/// instead of folding lexically across unverified filesystem links.
fn resolve_path(path: &Path) -> Option<PathBuf> {
    check_parent_traversals(path).ok()?;
    let absolute = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().ok()?.join(path) };
    let (existing, mut resolved) =
        absolute.ancestors().find_map(|ancestor| std::fs::canonicalize(ancestor).ok().map(|canonical| (ancestor, canonical)))?;
    let suffix = absolute.strip_prefix(existing).ok()?;
    let mut verified_missing = false;
    for component in suffix.components() {
        match component {
            std::path::Component::Normal(part) => {
                resolved.push(part);
                if !verified_missing {
                    match std::fs::symlink_metadata(&resolved) {
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => verified_missing = true,
                        _ => return None,
                    }
                }
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir | std::path::Component::RootDir | std::path::Component::Prefix(_) => return None,
        }
    }
    Some(resolved)
}

/// Refuse a destination that exists in any form with `invalid_params`, before anything is
/// written. One that cannot be checked is `unavailable`.
fn refuse_taken(destination: &Path) -> Result<(), Failure> {
    let shown = destination.display();
    match std::fs::symlink_metadata(destination) {
        Ok(_) => Err(Failure::new(
            ErrorCode::InvalidParams,
            format!("{shown} already exists; existing files and folders are never replaced. Choose an unused destination."),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Failure::new(ErrorCode::Unavailable, format!("could not check {shown}: {error}"))),
    }
}

/// Write a headless session's snapshot as a new project for `file.save_as`, through the storage
/// creation path `import-kicad` uses. An existing destination, one inside the opened project
/// folder (even under folders that don't exist yet), or one that overlaps a recovery session's
/// store folder is refused with `invalid_params` and nothing is written. Resolution failure for
/// a recovery folder or destination also refuses before writing. Any other failure, such as a
/// missing parent folder or a destination created meanwhile, is `unavailable`; storage never
/// replaces an existing file or folder.
fn save_copy(project: Arc<Project>, destination: &Path, encoding: Encoding, protected: Option<Protected<'_>>) -> Result<(), Failure> {
    let shown = destination.display();
    let invalid = |message: String| Failure::new(ErrorCode::InvalidParams, message);
    refuse_taken(destination)?;
    match protected {
        Some(Protected::SourceFolder(folder)) => {
            if nearest_existing_ancestor(destination).is_some_and(|ancestor| ancestor.starts_with(folder)) {
                return Err(invalid(format!("{shown} is inside the opened project folder; choose a destination outside it.")));
            }
        }
        Some(Protected::RecoveryFolder(recovery_dir)) => {
            let Some(dir) = resolve_path(recovery_dir) else {
                return Err(Failure::new(
                    ErrorCode::Unavailable,
                    format!("could not resolve the recovery folder to check {shown}; choose a valid recovery folder."),
                ));
            };
            let Some(dest) = resolve_path(destination) else {
                return Err(invalid(format!("{shown} could not be resolved against the recovery folder; choose a valid destination outside it.")));
            };
            if dest == dir {
                return Err(invalid(format!("{shown} is the recovery folder; choose a destination outside it.")));
            }
            if dest.starts_with(&dir) {
                return Err(invalid(format!("{shown} is inside the recovery folder; choose a destination outside it.")));
            }
            if dir.starts_with(&dest) {
                return Err(invalid(format!("{shown} contains the recovery folder; choose a destination outside it.")));
            }
        }
        None => {}
    }
    pcbcraft_storage::conversion::create(project, destination, encoding)
        .map_err(|error| Failure::new(ErrorCode::Unavailable, format!("could not save {shown}: {error}")))
}

/// Both live modes accept a reply timeout. Only the explicit port mode takes a
/// separate token file.
fn connect_options(options: &[OsString], explicit_port: bool) -> Option<(Option<&Path>, Option<u64>)> {
    let (mut token_file, mut wait) = (None, None);
    for pair in options.chunks(2) {
        match pair {
            [flag, path] if flag == "--token-file" && explicit_port && token_file.is_none() => token_file = Some(Path::new(path)),
            [flag, seconds] if flag == "--wait" && wait.is_none() => wait = Some(seconds.to_str()?.trim().parse().ok()?),
            _ => return None,
        }
    }
    Some((token_file, wait))
}

/// Read the explicitly selected port and the credential: from the token file the editor wrote
/// (its in-app chat), or else from the environment the person's MCP client sets.
fn connect_editor(port: &std::ffi::OsStr, token_file: Option<&Path>) -> Result<Remote, String> {
    let port = port.to_str().and_then(|port| port.parse().ok()).ok_or("--connect requires a local port number")?;
    match token_file {
        Some(path) => Remote::from_token_file(port, path),
        None => {
            let token = std::env::var(TOKEN_ENV).map_err(|_| format!("Set {TOKEN_ENV} from the editor's Local MCP configuration"))?;
            Remote::new(port, &token)
        }
    }
}

/// The named view and an optional `--size WIDTHxHEIGHT`; `None` for anything else.
fn snapshot_options(view: &std::ffi::OsStr, options: &[OsString]) -> Option<(StandardView, [u32; 2])> {
    let view = parse_view(view.to_str()?)?;
    match options {
        [] => Some((view, SNAPSHOT_SIZE)),
        [flag, size] if flag == "--size" => {
            let (width, height) = size.to_str()?.split_once('x')?;
            Some((view, [width.parse().ok()?, height.parse().ok()?]))
        }
        _ => None,
    }
}

/// Render the project's board from a no-lock preview and create a new output file outside the
/// input's split project folder, as [`NewOutput`] does.
fn write_snapshot(project: &Path, view: StandardView, size: [u32; 2], output: &Path) -> Result<(), String> {
    check_size(size)?;
    let (opened, folder_root) =
        pcbcraft_storage::preview_with_folder_root(project).map_err(|error| format!("could not open {}: {error}", project.display()))?;
    let destination = NewOutput::bind(output, folder_root.as_ref(), "snapshot output")?;
    let target = opened.board_target().ok_or("the project has no addressed board")?;
    let board = opened.board_view(target).ok_or("the project has no addressed board")?;
    let snapshot = render_board(board, view, size)?;
    let png = snapshot.image.to_png()?;
    destination.write(&png)?;
    let nominal = if snapshot.thickness == Thickness::NominalFallback { " (thickness nominal)" } else { "" };
    println!("{} view written to {}{nominal}", board_snapshot::view_slug(view), output.display());
    match &snapshot.pours {
        Pours::None | Pours::Filled | Pours::Hidden => {}
        Pours::Removed => println!("Copper pours are removed on this board; use Pour copper to show them."),
        Pours::Unavailable(message) => println!("Copper pours are not shown: {message}"),
    }
    Ok(())
}

/// The `export-step` flags, each at most once, and the folders of the repeatable `--library`;
/// `None` for anything else.
fn step_options(options: &[OsString]) -> Option<(StepOptions, Vec<&Path>)> {
    let mut chosen = StepOptions::default();
    let mut libraries = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut args = options.iter();
    while let Some(flag) = args.next() {
        let flag = flag.to_str()?;
        if flag == "--library" {
            libraries.push(Path::new(args.next()?));
            continue;
        }
        if !seen.insert(flag) {
            return None;
        }
        match flag {
            "--no-components" => chosen.include_components = false,
            "--copper" => chosen.include_copper = true,
            "--exclude-dnp" => chosen.exclude_dnp = true,
            "--variant" => chosen.variant = Some(args.next()?.to_str()?.to_owned()),
            "--origin-nm" => {
                for coordinate in &mut chosen.origin_nm {
                    *coordinate = args.next()?.to_str()?.parse().ok()?;
                }
            }
            _ => return None,
        }
    }
    Some((chosen, libraries))
}

/// Export the project's board assembly from a no-lock preview to a new STEP file outside the
/// input's split project folder, as [`NewOutput`] does, and say what it holds. Models come from
/// the project, the bundled libraries and the library `folders`, as in a headless session.
fn write_step(project: &Path, output: &Path, options: StepOptions, folders: &[&Path]) -> Result<(), String> {
    let catalog = libraries::open(folders)?.catalog;
    let refused = |error: String| format!("could not open {}: {error}", project.display());
    let resolved = if project.is_dir() { std::fs::canonicalize(project).map_err(|error| refused(error.to_string()))? } else { project.to_owned() };
    let (opened, folder_root) = pcbcraft_storage::preview_with_folder_root(&resolved).map_err(refused)?;
    let destination = NewOutput::bind(output, folder_root.as_ref(), "STEP output")?;
    let target = opened.board_target().ok_or("the project has no addressed board")?;
    let board = opened.board_view(target).ok_or("the project has no addressed board")?;
    let export = step_export::export(&opened, board, Some(&*catalog), options).map_err(|error| error.to_string())?;
    destination.write(&export.step)?;
    println!("STEP assembly written to {}: the board and {} component(s)", output.display(), export.components.len());
    if !export.copper_layers.is_empty() {
        println!("Copper layers: {}", export.copper_layers.join(", "));
    }
    for line in export.omissions() {
        println!("{line}");
    }
    Ok(())
}

/// Read a JSONL per-phase timing file and print its per-method and per-phase summary.
fn timing_summary(path: &Path) -> Result<(), String> {
    let summary = summarize_file(path)?;
    print!("{}", format_summary(&summary));
    Ok(())
}

/// Serve the selected backend on stdio, enabling per-phase call timing when `PCBCRAFT_MCP_TIMING`
/// names an output file.
fn serve(backend: Box<dyn Backend>) -> Result<(), String> {
    let timing = TimingSink::from_env()?;
    let mut server = Server::new(backend).with_optional_timing(timing);
    server.serve_stdio(std::io::stdout().lock()).map_err(|error| error.to_string())
}

/// Parsed options for `pcbcraft-cli preroute-check`.
struct PrerouteOptions<'a> {
    project: &'a Path,
    board: Option<&'a str>,
    grid_nm: Option<i64>,
}

/// Parse `preroute-check` CLI flags (`--project` required, optional `--board` and `--grid-nm`).
fn preroute_options(mut options: &[OsString]) -> Option<PrerouteOptions<'_>> {
    let (mut project, mut board, mut grid_nm) = (None, None, None);
    while let Some((flag, rest)) = options.split_first() {
        match (flag, rest) {
            (flag, [value, tail @ ..]) if flag == "--project" && project.is_none() => {
                project = Some(Path::new(value));
                options = tail;
            }
            (flag, [value, tail @ ..]) if flag == "--board" && board.is_none() => {
                board = Some(value.to_str()?);
                options = tail;
            }
            (flag, [value, tail @ ..]) if flag == "--grid-nm" && grid_nm.is_none() => {
                let parsed: i64 = value.to_str()?.trim().parse().ok()?;
                if !(1..=pcbcraft_engine::schematic::MAX_CENTER_NM).contains(&parsed) {
                    return None;
                }
                grid_nm = Some(parsed);
                options = tail;
            }
            _ => return None,
        }
    }
    Some(PrerouteOptions { project: project?, board, grid_nm })
}

/// Execute `pcbcraft-cli preroute-check` read-only and return exit code 0 (clean), 1 (findings)
/// or 2 (usage/load error).
fn execute_preroute_check(options: &[OsString]) -> (ExitCode, Result<String, String>) {
    let Some(parsed) = preroute_options(options) else {
        return (ExitCode::from(2), Err(usage()));
    };
    let opened = match load_project(parsed.project, SessionScope::ReadOnly) {
        Ok(opened) => opened,
        Err(error) => return (ExitCode::from(2), Err(error)),
    };
    let mut session = pcbcraft_engine::Session::with_scope(SessionScope::ReadOnly);
    session.open_snapshot(opened.project);
    let report = match session.preroute_check(parsed.board, None, parsed.grid_nm) {
        Ok(report) => report,
        Err(error) => return (ExitCode::from(2), Err(error.to_string())),
    };
    let code = if report.is_clean() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    match report.to_json_pretty() {
        Ok(text) => (code, Ok(text)),
        Err(error) => (ExitCode::from(2), Err(error.to_string())),
    }
}

/// Print the `preroute-check` JSON report or error and return its process exit code.
fn run_preroute_check_cli(options: &[OsString]) -> ExitCode {
    let (code, output) = execute_preroute_check(options);
    write_preroute_output(code, output, io::stdout().lock(), io::stderr().lock())
}

/// Return the verdict `code` after writing and flushing the report to stdout.
/// A check, write or flush error returns 2 and is reported to stderr on a
/// best-effort basis. An output failure can leave a partial report on stdout.
fn write_preroute_output(code: ExitCode, output: Result<String, String>, mut stdout: impl Write, mut stderr: impl Write) -> ExitCode {
    let error = match output {
        Ok(text) => match writeln!(stdout, "{text}").and_then(|()| stdout.flush()) {
            Ok(()) => return code,
            Err(error) => format!("failed to write pre-route report: {error}"),
        },
        Err(error) => error,
    };
    let _ = writeln!(stderr, "pcbcraft-cli: {error}");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    /// A headless scope and project may be given in either order but not repeated or mixed
    /// with live options; only `--library` repeats. The default headless scope remains editable.
    #[test]
    fn headless_options_keep_read_only_separate_from_live_connections() {
        assert_eq!(headless_options(&[]), Some((SessionScope::Edit, None, vec![])));
        for flags in [["--read-only", "--project", "example.pc"], ["--project", "example.pc", "--read-only"]] {
            assert_eq!(headless_options(&options(&flags)), Some((SessionScope::ReadOnly, Some(Path::new("example.pc")), vec![])));
        }
        assert_eq!(headless_options(&options(&["--project", "--review.pc"])), Some((SessionScope::Edit, Some(Path::new("--review.pc")), vec![])));
        assert_eq!(
            headless_options(&options(&["--library", "a", "--project", "example.pc", "--library", "b"])),
            Some((SessionScope::Edit, Some(Path::new("example.pc")), vec![Path::new("a"), Path::new("b")]))
        );
        assert_eq!(headless_options(&options(&["--library"])), None);
        assert_eq!(connect_options(&options(&["--library", "a"]), true), None);
        for bad in [&["--read-only", "--read-only"][..], &["--project"], &["--project", "x", "--project", "y"], &["--read-only", "--connect", "10"]] {
            assert_eq!(headless_options(&options(bad)), None, "{bad:?}");
        }
        assert_eq!(connect_options(&options(&["--read-only"]), true), None);
        assert_eq!(headless_options(&options(&["--connection-file", "editor.json"])), None);
    }

    /// A stderr that refuses writes.
    struct ClosedStderr;

    impl Write for ClosedStderr {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::BrokenPipe))
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::BrokenPipe))
        }
    }

    /// A merge already published, or stopped by conflicts, keeps its status when its report
    /// can't be written: 0 for a written project and 3 for conflicts.
    #[test]
    fn merge_status_survives_a_failed_report() {
        let notes = vec!["R2 renumbered to R3".to_owned()];
        assert_eq!(merge_exit(&merge::Outcome::Merged(notes.clone()), &mut ClosedStderr), 0);
        assert_eq!(merge_exit(&merge::Outcome::Conflicts(notes.clone()), &mut ClosedStderr), checks::FINDINGS_EXIT);
        let mut written = Vec::new();
        assert_eq!(merge_exit(&merge::Outcome::Conflicts(notes), &mut written), checks::FINDINGS_EXIT);
        let text = String::from_utf8_lossy(&written);
        assert!(text.starts_with("Both copies changed the same things"), "{text}");
        assert!(text.ends_with("  R2 renumbered to R3\n"), "{text}");
    }

    /// A snapshot takes a named view and an optional size, and refuses anything else.
    #[test]
    fn snapshot_takes_a_named_view_and_an_optional_size() {
        assert_eq!(snapshot_options("iso".as_ref(), &[]), Some((StandardView::Iso, SNAPSHOT_SIZE)));
        assert_eq!(snapshot_options("isometric".as_ref(), &[]), Some((StandardView::Iso, SNAPSHOT_SIZE)));
        assert_eq!(snapshot_options("top".as_ref(), &options(&["--size", "320x200"])), Some((StandardView::Top, [320, 200])));
        let bad: [(&str, &[&str]); 6] =
            [("Top", &[]), ("section", &[]), ("top", &["--size"]), ("top", &["--size", "320"]), ("top", &["--size", "ax2"]), ("top", &["-s", "2x2"])];
        for (view, flags) in bad {
            assert_eq!(snapshot_options(view.as_ref(), &options(flags)), None, "{view} {flags:?}");
        }
    }

    /// Directory and stream syntax must not become ordinary output filenames on Windows.
    #[cfg(windows)]
    #[test]
    fn snapshot_filename_requires_a_single_windows_file_component() {
        use pcbcraft_storage::output_filename;
        assert_eq!(output_filename(Path::new(r"nested\board.png")), Some("board.png".as_ref()));
        for name in ["C:board.png", "board.png:metadata", r"nested\board.png\", ".."] {
            assert!(output_filename(Path::new(name)).is_none(), "{name}");
        }
    }

    /// Copy the checked-in split two-resistor project into `root/source` and return its entry point.
    fn source_project(root: &Path) -> PathBuf {
        fn copy_dir(from: &Path, to: &Path) {
            std::fs::create_dir(to).unwrap();
            for entry in std::fs::read_dir(from).unwrap() {
                let entry = entry.unwrap();
                let target = to.join(entry.file_name());
                if entry.file_type().unwrap().is_dir() {
                    copy_dir(&entry.path(), &target);
                } else {
                    std::fs::copy(entry.path(), &target).unwrap();
                }
            }
        }
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/app/tests/fixtures/split/two-resistors");
        copy_dir(&fixture, &root.join("source"));
        root.join("source").join(ENTRY_POINT)
    }

    /// Every file under `root` with its bytes, to show that a folder was left as it was.
    fn files(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut found = std::collections::BTreeMap::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(folder) = pending.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    found.insert(path.clone(), std::fs::read(&path).unwrap());
                }
            }
        }
        found
    }

    /// Run `file.save_as` through the MCP `execute` tool.
    fn save_as(session: &mut Headless, path: &Path, format: &str) -> serde_json::Value {
        let params = serde_json::json!({"path": path.to_str().unwrap(), "format": format});
        pcbcraft_mcp::call_tool(session, "execute", &serde_json::json!({"command": "file.save_as", "params": params}), None)
    }

    /// The published code of a failed tool result.
    fn error_code(result: &serde_json::Value) -> &str {
        assert_eq!(result["isError"], true, "{result}");
        result["structuredContent"]["error"]["code"].as_str().unwrap()
    }

    /// An edit-scope headless session writes its edited snapshot as a new folder and a new `.pc`
    /// archive that reopen with the edit, while the opened project stays byte-identical.
    /// Discovery describes both file commands.
    #[test]
    fn headless_save_as_writes_new_folder_and_archive_copies() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        let opened = load_project(&entry, SessionScope::Edit).unwrap();
        let original = opened.project.name.clone();
        let before = files(&root.join("source"));
        let mut session = headless(SessionScope::Edit, Some(entry.as_path()), Some(opened));

        let listed = pcbcraft_mcp::call_tool(&mut session, "list_commands", &serde_json::json!({"filter": "file.save"}), None);
        let listed: serde_json::Value = serde_json::from_str(listed["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(listed.as_array().unwrap().iter().any(|command| command["id"] == pcbcraft_mcp::SAVE_AS), "{listed}");
        assert!(listed.as_array().unwrap().iter().any(|command| command["id"] == pcbcraft_mcp::SAVE), "{listed}");
        let described = pcbcraft_mcp::call_tool(&mut session, "describe_command", &serde_json::json!({"command": "file.save_as"}), None);
        assert_eq!(described["structuredContent"]["scope"], "edit", "{described}");
        assert_eq!(described["structuredContent"]["command"]["id"], pcbcraft_mcp::SAVE_AS, "{described}");

        rename(&mut session, "Renamed headless");

        let folder = root.join("copy");
        let written = save_as(&mut session, &folder, "folder");
        let written: serde_json::Value = serde_json::from_str(written["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(written["path"], folder.display().to_string());
        assert_eq!(written["format"], "folder");
        assert!(written["revision"].is_u64(), "{written}");
        let archive = root.join("copy-archive.pc");
        let written = save_as(&mut session, &root.join("copy-archive"), "archive");
        let written: serde_json::Value = serde_json::from_str(written["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(written["path"], archive.display().to_string(), "an archive name gains .pc");
        assert_eq!(written["format"], "archive");

        for path in [&folder, &archive] {
            assert_eq!(pcbcraft_storage::open(path).unwrap().name, "Renamed headless", "{}", path.display());
        }
        assert_eq!(files(&root.join("source")), before, "the opened project is never written");
        assert_eq!(pcbcraft_storage::preview(&entry).unwrap().name, original);
    }

    /// Existing destinations, destinations inside the opened folder and relative paths are refused
    /// with `invalid_params`, and nothing is written or replaced.
    #[test]
    fn headless_save_as_refuses_existing_and_source_destinations() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        let project = load_project(&entry, SessionScope::Edit).unwrap();
        let mut session = headless(SessionScope::Edit, Some(entry.as_path()), Some(project));
        let taken = root.join("taken");
        std::fs::create_dir(&taken).unwrap();
        std::fs::write(taken.join("keep.txt"), "keep").unwrap();
        std::fs::write(root.join("taken-archive.pc"), "x").unwrap();
        let before = files(&root);

        assert_eq!(error_code(&save_as(&mut session, &taken, "folder")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, &root.join("taken-archive"), "archive")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, &root.join("source").join("nested"), "folder")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, &root.join("source").join("missing").join("nested"), "folder")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, Path::new("relative-copy"), "folder")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, &root.join("copy"), "zip")), "invalid_params");
        assert_eq!(files(&root), before, "refused saves write nothing");
        assert!(!root.join("source").join("nested").exists());
    }

    /// An archive named `project.pc` is not a folder entry point, so Save As may write next to
    /// it; a legacy JSON `project.pc` and `project.json` still protect their folder.
    #[test]
    fn project_folder_tells_an_archive_named_project_pc_from_a_folder_entry() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        assert_eq!(project_folder(&entry), Some(root.join("source")));
        let work = root.join("work");
        std::fs::create_dir(&work).unwrap();
        let archive = work.join("project.pc");
        pcbcraft_storage::conversion::create(load_project(&entry, SessionScope::Edit).unwrap().project, &archive, Encoding::Zip).unwrap();
        assert_eq!(project_folder(&archive), None);
        let mut session = headless(SessionScope::Edit, Some(archive.as_path()), Some(load_project(&archive, SessionScope::Edit).unwrap()));
        let written = save_as(&mut session, &work.join("copy"), "archive");
        assert_ne!(written["isError"], true, "{written}");
        assert!(work.join("copy.pc").is_file());
        let legacy = root.join("legacy");
        std::fs::create_dir(&legacy).unwrap();
        std::fs::write(legacy.join("project.pc"), "{}").unwrap();
        assert_eq!(project_folder(&legacy.join("project.pc")), Some(legacy));
    }

    /// Commits of the opened project are listed and restored as an undoable edit, and neither
    /// the repository nor the saved files change. Wrong parameters, a commit that does not exist
    /// and a session that may only read are refused with their codes.
    #[test]
    fn versions_are_listed_and_restored() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        let open = |scope| headless(scope, Some(entry.as_path()), Some(load_project(&entry, scope).unwrap()));
        let run = |session: &mut Headless, command: &str, params: serde_json::Value| {
            pcbcraft_mcp::call_tool(session, "execute", &serde_json::json!({"command": command, "params": params}), None)
        };
        let read =
            |result: &serde_json::Value| -> serde_json::Value { serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap() };
        let git = |arguments: &[&str]| {
            let mut command = std::process::Command::new("git");
            // A repository named by the environment, as in a Git hook, is never touched.
            for name in pcbcraft_storage::versions::REDIRECTING_ENVIRONMENT {
                command.env_remove(name);
            }
            let status = command
                .current_dir(&root)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "commit.gpgSign=false", "-c", "core.hooksPath="])
                .args(["-c", "core.autocrlf=false"])
                // Keep post-commit maintenance locks out of the byte-for-byte repository snapshots.
                .args(["-c", "maintenance.auto=false"])
                .args(arguments)
                .status()
                .unwrap();
            assert!(status.success(), "{arguments:?}");
        };
        let mut session = open(SessionScope::Edit);
        assert_eq!(error_code(&run(&mut session, "file.versions", serde_json::json!({}))), "unavailable");
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "First"]);
        let before = files(&root);

        let listed = read(&run(&mut session, "file.versions", serde_json::json!({"limit": 5})));
        assert_eq!((&listed["versions"][0]["message"], &listed["truncated"]), (&serde_json::json!("First"), &serde_json::json!(false)));
        let commit = &listed["versions"][0]["commit"];
        let revision = session.revision();
        let same = read(&run(&mut session, "file.restore_version", serde_json::json!({"commit": commit, "expected_revision": revision})));
        assert_eq!((&same["changed"], &same["revision"]), (&serde_json::json!(false), &serde_json::json!(revision)));

        let renamed = run(&mut session, "project.rename", serde_json::json!({"name": "Later"}));
        assert_ne!(renamed["isError"], true, "{renamed}");
        let stale = serde_json::json!({"commit": commit, "expected_revision": revision});
        assert_eq!(error_code(&run(&mut session, "file.restore_version", stale)), "stale_revision");
        let revision = session.revision();
        let restored = read(&run(&mut session, "file.restore_version", serde_json::json!({"commit": commit, "expected_revision": revision})));
        assert_eq!(restored["changed"], true);
        assert_ne!(session.project().unwrap().name, "Later");
        assert_ne!(run(&mut session, "edit.undo", serde_json::json!({}))["isError"], true);
        assert_eq!(session.project().unwrap().name, "Later");
        assert_eq!(files(&root), before);

        let revision = session.revision();
        for params in [
            serde_json::json!({"commit": "HEAD", "expected_revision": revision}),
            serde_json::json!({"commit": commit}),
            serde_json::json!({"commit": commit, "expected_revision": revision, "x": 1}),
        ] {
            assert_eq!(error_code(&run(&mut session, "file.restore_version", params.clone())), "invalid_params", "{params}");
        }
        assert_eq!(error_code(&run(&mut session, "file.versions", serde_json::json!({"limit": 0}))), "invalid_params");
        let missing = serde_json::json!({"commit": "0".repeat(40), "expected_revision": revision});
        assert_eq!(error_code(&run(&mut session, "file.restore_version", missing)), "unavailable");
        assert_eq!(error_code(&run(&mut open(SessionScope::ReadOnly), "file.versions", serde_json::json!({}))), "out_of_scope");
    }

    /// Run `file.compare_board` through the MCP `execute` tool.
    fn compare_board(session: &mut Headless, params: serde_json::Value) -> serde_json::Value {
        pcbcraft_mcp::call_tool(session, "execute", &serde_json::json!({"command": "file.compare_board", "params": params}), None)
    }

    /// Opening upgrades the session's starter pins, but the selected file still has only the old keys.
    #[test]
    fn compare_design_reads_saved_addresses_before_editor_migration() {
        use pcbcraft_engine::{ASSIGN_FOOTPRINT, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PLACE_SYMBOL, Session, library::sources};
        let mut base = Session::default();
        base.apply("project.new", &json!({"create_board":true})).unwrap();
        let symbol = base.libraries().symbol("starter", "led", 2).unwrap();
        let digest = sources::symbol_digest(&symbol).unwrap();
        base.apply(
            PLACE_SYMBOL,
            &json!({"library":"starter","definition":"led","definition_revision":2,"definition_digest":digest,
                "x_nm":0,"y_nm":0,"expected_revision":base.revision()}),
        )
        .unwrap();
        let id = base.project().unwrap().components().next().unwrap().id();
        let unassigned = base.snapshot().unwrap();
        base.apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":id,"library":"starter","definition":"led-0402","definition_revision":4,
                "mapping":{"1":"2","2":"1"},"expected_revision":base.revision()}),
        )
        .unwrap();
        base.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":id,"x_nm":0,"y_nm":0,"expected_revision":base.revision()})).unwrap();
        let without_baseline = base.snapshot().unwrap();
        base.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":base.revision()})).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = std::fs::canonicalize(dir.path()).unwrap().join("legacy.pc");
        let bytes = pcbcraft_engine::persistence::encode_packed(base.snapshot().unwrap()).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let mut session = headless(SessionScope::Edit, Some(&path), Some(load_project(&path, SessionScope::Edit).unwrap()));
        let compare = |session: &mut Headless, path: &Path| {
            let request = json!({"command":"file.compare_design","params":{"path":path}});
            let result = pcbcraft_mcp::call_tool(session, "execute", &request, None);
            assert_ne!(result["isError"], true, "{result}");
            let report: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
            report["comparison"].clone()
        };
        let migrated = path.with_file_name("migrated.pc");
        let written = save_as(&mut session, &migrated, "archive");
        assert_ne!(written["isError"], true, "{written}");
        let opened = load_project(&migrated, SessionScope::Edit).unwrap();
        assert!(opened.original.is_none());
        let mut current = headless(SessionScope::Edit, Some(&migrated), Some(opened));
        for same in [compare(&mut session, &path), compare(&mut session, &migrated), compare(&mut current, &path)] {
            for category in ["components", "uncertain", "library"] {
                assert_eq!(same[category]["total"], 0, "{same}");
            }
        }
        let other = path.with_file_name("other.pc");
        let symbol = base.project().unwrap().symbols()[0].id();
        let value = base.project().unwrap().components().next().unwrap().value().to_owned();
        base.apply(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"reference":"D99","value":value,"expected_revision":base.revision()}))
            .unwrap();
        std::fs::write(&other, pcbcraft_engine::persistence::encode_packed(base.snapshot().unwrap()).unwrap()).unwrap();
        let renamed = compare(&mut session, &other);
        assert_eq!(renamed["uncertain"]["total"], 0);
        assert_eq!(renamed["components"]["rows"][0]["fields"], json!(["reference"]));
        std::fs::write(&other, pcbcraft_engine::persistence::encode_packed(unassigned).unwrap()).unwrap();
        let missing = compare(&mut session, &other);
        let pin = &missing["library"]["rows"][0];
        assert_eq!(pin["library"], "starter");
        assert_eq!(pin["exact_pin"], "missing");
        assert_eq!(std::fs::read(&path).unwrap(), bytes);

        let request = json!({"command":pcbcraft_engine::SET_SYMBOL_FIELDS,"params":{
            "symbol":symbol,"reference":"D99","value":value,"expected_revision":session.revision()}});
        let edit = pcbcraft_mcp::call_tool(&mut session, "execute", &request, None);
        assert_ne!(edit["isError"], true, "{edit}");
        let written = save(&mut session);
        assert_ne!(written["isError"], true, "{written}");
        let renamed = compare(&mut session, &path);
        assert_eq!(renamed["uncertain"]["total"], 0, "{renamed}");
        assert_eq!(renamed["library"]["total"], 0, "{renamed}");
        assert_eq!(renamed["components"]["total"], 1, "{renamed}");
        assert_eq!(renamed["components"]["rows"][0]["fields"], json!(["reference"]));

        let no_baseline = path.with_file_name("no-baseline.pc");
        std::fs::write(&no_baseline, pcbcraft_engine::persistence::encode_packed(without_baseline).unwrap()).unwrap();
        let opened = load_project(&no_baseline, SessionScope::Edit).unwrap();
        assert!(opened.original.is_none());
        let mut session = headless(SessionScope::Edit, Some(&no_baseline), Some(opened));
        let request = json!({"command":pcbcraft_engine::SET_SYMBOL_FIELDS,"params":{
            "symbol":symbol,"reference":"D99","value":value,"expected_revision":session.revision()}});
        assert_ne!(pcbcraft_mcp::call_tool(&mut session, "execute", &request, None)["isError"], true);
        assert_ne!(save(&mut session)["isError"], true);
        pcbcraft_storage::preview_saved(&no_baseline).unwrap();
    }

    /// The board is compared with an earlier copy on disk, including edits that are not saved yet.
    /// Neither copy is written, and a copy of itself has no changes.
    #[test]
    fn compare_board_reports_unsaved_edits_against_a_saved_copy() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        let mut session = headless(SessionScope::Edit, Some(entry.as_path()), Some(load_project(&entry, SessionScope::Edit).unwrap()));
        let earlier = root.join("earlier");
        assert_ne!(save_as(&mut session, &earlier, "folder")["isError"], true);
        let before = files(&root);

        let read =
            |result: &serde_json::Value| -> serde_json::Value { serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap() };
        let same = read(&compare_board(&mut session, serde_json::json!({"path": earlier})));
        assert_eq!(same["comparison"]["counts"], serde_json::json!({"added": 0, "removed": 0, "changed": 0}), "{same}");
        assert_eq!((&same["comparison"]["changes"], &same["comparison"]["also_changed"]), (&serde_json::json!([]), &serde_json::json!([])));

        let place = serde_json::json!({"command": "pcb.place_footprint", "params": {"symbol": "symbol-2", "definition": "resistor-0402",
            "mapping": {"1": "1", "2": "2"}, "x_nm": 50_000_000, "y_nm": 40_000_000, "expected_revision": same["revision"]}});
        let placed = pcbcraft_mcp::call_tool(&mut session, "execute", &place, None);
        assert_ne!(placed["isError"], true, "{placed}");
        let report = read(&compare_board(&mut session, serde_json::json!({"path": earlier, "limit": 8})));
        assert_eq!(report["comparison"]["counts"], serde_json::json!({"added": 1, "removed": 0, "changed": 0}), "{report}");
        let row = &report["comparison"]["changes"][0];
        assert_eq!((&row["kind"], &row["change"]), (&serde_json::json!("placement"), &serde_json::json!("added")));
        assert_eq!((&row["after"]["x_nm"], &row["after"]["reference"]), (&serde_json::json!(50_000_000), &serde_json::json!("R1")), "{row}");
        assert_eq!(files(&root), before);
    }

    /// The headless image matches the marked reference picture, not the plain layout, even
    /// when the new part is smaller than a pixel. Neither project on disk changes.
    #[test]
    fn comparison_picture() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        let mut session = headless(SessionScope::Edit, Some(&entry), Some(load_project(&entry, SessionScope::Edit).unwrap()));
        let earlier = root.join("earlier");
        assert_ne!(save_as(&mut session, &earlier, "folder")["isError"], true);
        let before = files(&root);
        let place = json!({"command": "pcb.place_footprint", "params": {"symbol": "symbol-2", "definition": "resistor-0402",
            "mapping": {"1": "1", "2": "2"}, "x_nm": 0, "y_nm": 0, "expected_revision": session.revision()}});
        let placed = pcbcraft_mcp::call_tool(&mut session, "execute", &place, None);
        assert_ne!(placed["isError"], true, "{placed}");
        let project = session.project().unwrap();
        let target = project.board_target().unwrap();
        let min = Point { x_nm: -500_000_000, y_nm: -500_000_000 };
        let max = Point { x_nm: 500_000_000, y_nm: 500_000_000 };
        let view = LayoutView { region: Some([min, max]), ..Default::default() };
        let original = read_copy(&earlier).unwrap();
        let added = render_comparison(&original, &project, target, &view, [160, 160]).unwrap();
        let plain = render_layout(project.board_view(target).unwrap(), &view, [160, 160]).unwrap();
        // Sample the mark and its surroundings against a fixed reference mask.
        let samples = [74, 80, 86];
        let mask = samples.map(|y| samples.map(|x| if added.image.pixel(x, y) == plain.image.pixel(x, y) { b'.' } else { b'+' }));
        assert_eq!(mask, [*b"...", *b".+.", *b"..."]);
        // Reverse the comparison: the old location has a visible rim and an empty centre.
        let removed = render_comparison(&project, &original, target, &view, [160, 160]).unwrap();
        let empty = render_layout(original.board_view(target).unwrap(), &view, [160, 160]).unwrap();
        assert_eq!(removed.image.pixel(80, 80), empty.image.pixel(80, 80));
        assert_ne!(removed.image.pixel(82, 80), empty.image.pixel(82, 80));
        let mut cli = CliHeadless::new(session);
        let request = json!({"command": RENDER_LAYOUT_COMMAND, "params": {"compare_to": earlier, "width": 160, "height": 160,
            "region": {"min": min, "max": max}}});
        let reply = pcbcraft_mcp::call_tool(&mut cli, "execute", &request, None);
        assert_eq!(
            reply["content"].as_array().and_then(|items| items.first()).and_then(|item| item.get("data")),
            Some(&json!(added.image.to_png_base64().unwrap()))
        );
        // The reply above encodes these exact pixels. Check against a hand-authored light
        // canvas and green dot, allowing antialiasing only around the dot's solid core.
        let reference = board_snapshot::Image::from_png(include_bytes!("../tests/snapshots/added-0402.png")).unwrap();
        for y in 0..160 {
            for x in 0..160 {
                let core = (79..=80).contains(&x) && (79..=80).contains(&y);
                if !core && (78..=81).contains(&x) && (78..=81).contains(&y) {
                    continue;
                }
                let actual = added.image.pixel(x, y).unwrap();
                let expected = reference.pixel(x, y).unwrap();
                assert!(actual.into_iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 12), "at {x},{y}: {actual:?} vs {expected:?}");
            }
        }
        let mut reader =
            CliHeadless::new(headless(SessionScope::ReadOnly, Some(&entry), Some(load_project(&entry, SessionScope::ReadOnly).unwrap())));
        assert_eq!(error_code(&pcbcraft_mcp::call_tool(&mut reader, "execute", &request, None)), "out_of_scope");
        // A null optional path requests the ordinary layout in either scope.
        let ordinary = json!({"command": RENDER_LAYOUT_COMMAND, "params": {"compare_to": null, "width": 160, "height": 160,
            "region": {"min": min, "max": max}}});
        for (client, expected) in [(&mut reader, &empty), (&mut cli, &plain)] {
            let reply = pcbcraft_mcp::call_tool(client, "execute", &ordinary, None);
            assert_eq!(
                reply["content"].as_array().and_then(|items| items.first()).and_then(|item| item.get("data")),
                Some(&json!(expected.image.to_png_base64().unwrap()))
            );
        }
        assert_eq!(files(&root), before);
    }

    /// Bad parameters, a missing project and an unrelated project are refused with their codes.
    /// A read-only session refuses the command before it opens anything.
    #[test]
    fn compare_board_refusals_are_coded() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        let mut session = headless(SessionScope::Edit, Some(entry.as_path()), Some(load_project(&entry, SessionScope::Edit).unwrap()));
        for params in [
            serde_json::json!({}),
            serde_json::json!({"path": "relative"}),
            serde_json::json!({"path": entry, "limit": 257}),
            serde_json::json!({"path": entry, "board": 1}),
            serde_json::json!({"path": entry, "x": 1}),
        ] {
            assert_eq!(error_code(&compare_board(&mut session, params.clone())), "invalid_params", "{params}");
        }
        assert_eq!(error_code(&compare_board(&mut session, serde_json::json!({"path": root.join("missing")}))), "unavailable");

        let mut other = pcbcraft_engine::Session::default();
        other.apply("project.new", &serde_json::json!({"create_board": true})).unwrap();
        let unrelated = root.join("unrelated.pc");
        pcbcraft_storage::conversion::create(other.snapshot().unwrap(), &unrelated, Encoding::Zip).unwrap();
        let refused = compare_board(&mut session, serde_json::json!({"path": unrelated}));
        assert_eq!(error_code(&refused), "invalid_params");
        assert!(refused.to_string().contains("does not have this board"), "{refused}");

        let opened = load_project(&entry, SessionScope::ReadOnly).unwrap();
        let mut session = headless(SessionScope::ReadOnly, Some(entry.as_path()), Some(opened));
        assert_eq!(error_code(&compare_board(&mut session, serde_json::json!({"path": root.join("missing")}))), "out_of_scope");
    }

    /// A read-only session lists `file.save_as` and `file.save` but refuses both as out of scope
    /// before writing.
    #[test]
    fn read_only_headless_saves_are_out_of_scope() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        let project = load_project(&entry, SessionScope::ReadOnly).unwrap();
        let mut session = headless(SessionScope::ReadOnly, Some(entry.as_path()), Some(project));
        let before = files(&root);

        let refused = save_as(&mut session, &root.join("copy"), "folder");
        assert_eq!(error_code(&refused), "out_of_scope");
        assert_eq!(refused["structuredContent"]["error"]["details"], serde_json::json!({"command": "file.save_as", "scope": "read_only"}));
        let refused = save(&mut session);
        assert_eq!(error_code(&refused), "out_of_scope");
        assert_eq!(refused["structuredContent"]["error"]["details"], serde_json::json!({"command": "file.save", "scope": "read_only"}));
        assert!(!root.join("copy").exists());
        assert_eq!(files(&root), before);
    }

    /// Recovery `file.save_as` refuses destinations at, inside, or enclosing the recovery store
    /// folder (even when the folder does not exist yet), while allowing siblings outside it.
    #[test]
    fn recovery_save_as_refuses_recovery_folder_overlap_and_allows_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        let project = load_project(&entry, SessionScope::Edit).unwrap().project;

        let store = root.join("nested").join("recovery");
        let mut session = Headless::with_project(project).with_save_as(recovery_save_as(store.clone()));

        assert_eq!(error_code(&save_as(&mut session, &store, "folder")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, &store.join("copy"), "folder")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, &store.join("sub").join("copy"), "archive")), "invalid_params");
        assert_eq!(error_code(&save_as(&mut session, &root.join("nested"), "folder")), "invalid_params");
        assert!(!root.join("nested").exists(), "refused saves write nothing");

        let sibling = root.join("recovery-copy");
        let written = save_as(&mut session, &sibling, "folder");
        assert_ne!(written["isError"], true, "{written}");
        assert!(sibling.join(ENTRY_POINT).is_file());
    }

    /// Recovery `file.save_as` refuses unresolvable paths (such as `..` after a missing component)
    /// before creating any directory or file, while still allowing a valid destination outside an
    /// existing recovery folder.
    #[test]
    fn recovery_save_as_fails_closed_on_unresolvable_paths_and_allows_other_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        let project = load_project(&entry, SessionScope::Edit).unwrap().project;

        let store = root.join("store");
        let other = root.join("other");
        std::fs::create_dir(&store).unwrap();
        std::fs::create_dir(&other).unwrap();

        // PathBuf::join can erase the traversal on a canonical Windows verbatim path.
        let raw_traversal = |tail: &[&str]| {
            let separator = std::path::MAIN_SEPARATOR_STR;
            let mut raw = dir.path().as_os_str().to_os_string();
            raw.push(separator);
            raw.push(["missing", ".."].iter().chain(tail).copied().collect::<Vec<_>>().join(separator));
            let path = PathBuf::from(raw);
            assert!(path.components().any(|component| component == std::path::Component::ParentDir));
            path
        };
        let traversal_store = raw_traversal(&["store"]);
        let mut session = Headless::with_project(Arc::clone(&project)).with_save_as(recovery_save_as(traversal_store));
        let refused = save_as(&mut session, &store.join("copy"), "folder");
        assert_eq!(refused["isError"], true, "{refused}");
        assert!(!store.join("copy").exists(), "refused save must write nothing inside store");
        assert!(!root.join("missing").exists(), "refused save must not create missing parent");

        let mut session = Headless::with_project(Arc::clone(&project)).with_save_as(recovery_save_as(store.clone()));
        let traversal_dest = raw_traversal(&["other", "copy"]);
        let refused_dest = save_as(&mut session, &traversal_dest, "folder");
        assert_eq!(refused_dest["isError"], true, "{refused_dest}");
        assert!(!other.join("copy").exists(), "refused save must write nothing");

        let allowed = other.join("copy");
        let written = save_as(&mut session, &allowed, "folder");
        assert_ne!(written["isError"], true, "{written}");
        assert!(allowed.join(ENTRY_POINT).is_file());
    }

    /// A `..` after a missing component reaching a symlink to the recovery store cannot bypass
    /// the recovery folder check, and dangling symlinks also fail closed before writing.
    #[cfg(unix)]
    #[test]
    fn recovery_save_as_refuses_missing_parent_traversal_to_symlink_alias() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entry = source_project(&root);
        let project = load_project(&entry, SessionScope::Edit).unwrap().project;

        let store = root.join("store");
        let other = root.join("other");
        std::fs::create_dir(&store).unwrap();
        std::fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&store, root.join("alias")).unwrap();
        std::os::unix::fs::symlink(root.join("no-such-target"), root.join("dangling")).unwrap();

        let alias_via_missing = root.join("missing").join("..").join("alias");
        let mut session = Headless::with_project(Arc::clone(&project)).with_save_as(recovery_save_as(alias_via_missing));
        let refused = save_as(&mut session, &store.join("copy"), "folder");
        assert_eq!(refused["isError"], true, "{refused}");
        assert!(!store.join("copy").exists(), "must not write inside the real recovery folder");
        assert!(!root.join("missing").exists(), "must not create missing directories");

        let mut dangling_session = Headless::with_project(Arc::clone(&project)).with_save_as(recovery_save_as(root.join("dangling")));
        let refused = save_as(&mut dangling_session, &other.join("copy"), "folder");
        assert_eq!(refused["isError"], true, "{refused}");
        assert!(!other.join("copy").exists(), "dangling recovery folder must fail closed");

        let mut valid_session = Headless::with_project(project).with_save_as(recovery_save_as(store));
        let written = save_as(&mut valid_session, &other.join("copy"), "folder");
        assert_ne!(written["isError"], true, "{written}");
        assert!(other.join("copy").join(ENTRY_POINT).is_file());
    }

    /// Run `project.rename` through the MCP `execute` tool and require success.
    fn rename(session: &mut Headless, name: &str) {
        let params = serde_json::json!({"command": "project.rename", "params": {"name": name}, "inspect": false});
        let renamed = pcbcraft_mcp::call_tool(session, "execute", &params, None);
        assert_ne!(renamed["isError"], true, "{renamed}");
    }

    /// Run `file.save` through the MCP `execute` tool.
    fn save(session: &mut Headless) -> serde_json::Value {
        pcbcraft_mcp::call_tool(session, "execute", &serde_json::json!({"command": "file.save", "params": {}}), None)
    }

    /// A current-format copy of the two-resistor project at `root/project` (a folder) or
    /// `root/project.pc` (an archive), written as `import-kicad` writes new projects. The shared
    /// fixture is read without its writer lock, so tests running at once do not refuse each other.
    fn current_project(root: &Path, encoding: Encoding) -> PathBuf {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/app/tests/fixtures/split/two-resistors");
        let project = pcbcraft_storage::preview(&fixture).unwrap();
        let path = root.join(if encoding == Encoding::Zip { "project.pc" } else { "project" });
        pcbcraft_storage::conversion::create(project, &path, encoding).unwrap();
        path
    }

    /// The bytes of a project folder's files, or of an archive.
    fn project_bytes(path: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        if path.is_dir() { files(path) } else { std::collections::BTreeMap::from([(path.to_owned(), std::fs::read(path).unwrap())]) }
    }

    /// A current-format project whose sheet has no paper gets paper when opened; saving it
    /// without edits leaves every file byte-identical, since that opening upgrade alone is not
    /// an edit. (The checked-in fixture itself is an older format, which any save upgrades.)
    #[test]
    fn headless_save_of_an_unedited_opened_project_changes_no_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        // Write the fixture's sheet, read without the opening upgrades, in the current format.
        let (unprepared, _) = pcbcraft_storage::in_place::open(&source_project(&root)).unwrap();
        let path = root.join("project");
        pcbcraft_storage::conversion::create(Arc::clone(&unprepared), &path, Encoding::Json).unwrap();
        let (read, _) = pcbcraft_storage::in_place::open(&path).unwrap();
        let prepared = pcbcraft_engine::persistence::prepare_opened(Arc::clone(&read)).unwrap();
        assert!(!Arc::ptr_eq(&prepared, &read), "the project should need an opening upgrade");
        let before = files(&path);
        let mut session = headless(SessionScope::Edit, Some(path.as_path()), Some(load_project(&path, SessionScope::Edit).unwrap()));
        let written = save(&mut session);
        assert_ne!(written["isError"], true, "{written}");
        assert_eq!(files(&path), before);
    }

    /// Editing one sheet of a current-format project that needs bundled library migration writes
    /// the migrated library assets and references consistently, while untouched sheets keep their
    /// original paper settings and exact bytes across saves.
    #[test]
    fn headless_save_after_library_migration_preserves_untouched_sheet_paper() {
        use pcbcraft_engine::{
            ASSIGN_FOOTPRINT, MOVE_SYMBOL, PLACE_ASSIGNED_FOOTPRINT, PLACE_SYMBOL, Session, library::sources, sheets::CREATE_SHEET,
        };
        let mut base = Session::default();
        base.apply("project.new", &json!({"create_board": true})).unwrap();
        let symbol = base.libraries().symbol("starter", "led", 2).unwrap();
        let digest = sources::symbol_digest(&symbol).unwrap();
        base.apply(
            PLACE_SYMBOL,
            &json!({"library":"starter","definition":"led","definition_revision":2,"definition_digest":digest,
                "x_nm":0,"y_nm":0,"expected_revision":base.revision()}),
        )
        .unwrap();
        let component_id = base.project().unwrap().components().next().unwrap().id();
        base.apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component_id,"library":"starter","definition":"led-0402","definition_revision":4,
                "mapping":{"1":"2","2":"1"},"expected_revision":base.revision()}),
        )
        .unwrap();
        base.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component_id,"x_nm":0,"y_nm":0,"expected_revision":base.revision()})).unwrap();
        base.apply(CREATE_SHEET, &json!({"name":"Untouched","expected_revision":base.revision()})).unwrap();
        let sheets: Vec<_> = base.project().unwrap().sheets().map(|info| info.target).collect();
        assert_eq!(sheets.len(), 2);
        base.apply(
            PLACE_SYMBOL,
            &json!({"sheet":sheets[1].id(),"library":"starter","definition":"led","definition_revision":2,"definition_digest":digest,
                "x_nm":0,"y_nm":0,"expected_revision":base.revision()}),
        )
        .unwrap();
        let sheet1_symbol = base.project().unwrap().for_sheet(sheets[0]).unwrap().symbols()[0].id();

        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let path = root.join("project");
        pcbcraft_storage::conversion::create(base.snapshot().unwrap(), &path, Encoding::Json).unwrap();
        let sheet1_path = path.join("sheets").join(format!("{}.json", sheets[0].id()));
        let sheet2_path = path.join("sheets").join(format!("{}.json", sheets[1].id()));
        for sheet_path in [&sheet1_path, &sheet2_path] {
            let text = std::fs::read_to_string(sheet_path).unwrap();
            let stripped: String = text.lines().filter(|line| !line.trim_start().starts_with("\"page\":")).map(|line| format!("{line}\n")).collect();
            assert_ne!(stripped, text, "expected sheet to start with a page field");
            std::fs::write(sheet_path, stripped).unwrap();
        }

        let (read, baseline) = pcbcraft_storage::in_place::open(&path).unwrap();
        assert!(!baseline.needs_upgrade(), "fixture must already use current formats");
        let migrated = migrate_bundled_libraries(Arc::clone(&read)).unwrap();
        assert!(!Arc::ptr_eq(&migrated, &read), "fixture must need bundled library migration");
        let prepared = adopt_paper(Arc::clone(&migrated));
        assert!(!Arc::ptr_eq(&prepared, &migrated), "fixture must need opening-time paper adoption");
        assert!(read.for_sheet(sheets[0]).unwrap().page().is_none());
        assert!(read.for_sheet(sheets[1]).unwrap().page().is_none());

        let sheet2_before = std::fs::read(&sheet2_path).unwrap();
        let mut session = headless(SessionScope::Edit, Some(path.as_path()), Some(load_project(&path, SessionScope::Edit).unwrap()));

        for x_nm in [2_540_000_i64, 5_080_000_i64] {
            let move_cmd = json!({"command":MOVE_SYMBOL,"params":{
                "sheet":sheets[0].id(),"symbol":sheet1_symbol,"x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()}});
            let moved = pcbcraft_mcp::call_tool(&mut session, "execute", &move_cmd, None);
            assert_ne!(moved["isError"], true, "{moved}");
            let written = save(&mut session);
            assert_ne!(written["isError"], true, "{written}");

            assert_eq!(std::fs::read(&sheet2_path).unwrap(), sheet2_before, "untouched sheet bytes and paper must remain unchanged");
            let saved_raw = pcbcraft_storage::preview_saved(&path).unwrap();
            let after_migration = migrate_bundled_libraries(Arc::clone(&saved_raw)).unwrap();
            assert!(Arc::ptr_eq(&after_migration, &saved_raw), "saved project should persist bundled library migration");
            assert!(saved_raw.for_sheet(sheets[0]).unwrap().page().is_some(), "edited sheet should persist its adopted paper");
            assert!(saved_raw.for_sheet(sheets[1]).unwrap().page().is_none(), "untouched sheet must keep its original paperless setting");
        }
    }

    /// An editable session opened with `--project` writes its edits back with `file.save`; the
    /// reply names the normalized storage path, and a second edit saves against the advanced baseline.
    #[test]
    fn headless_save_writes_edits_back_to_the_opened_project() {
        for encoding in [Encoding::Json, Encoding::Zip] {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap();
            let path = current_project(&root, encoding);
            let (expected_path, _) = pcbcraft_storage::canonical_path(&path).unwrap();
            let mut session = headless(SessionScope::Edit, Some(path.as_path()), Some(load_project(&path, SessionScope::Edit).unwrap()));

            for name in ["Saved in place", "Saved twice"] {
                rename(&mut session, name);
                let written = save(&mut session);
                let written: serde_json::Value = serde_json::from_str(written["content"][0]["text"].as_str().unwrap()).unwrap();
                assert_eq!(written["path"], expected_path.display().to_string());
                assert_eq!(written["format"], if encoding == Encoding::Zip { "archive" } else { "folder" });
                assert!(written["revision"].is_u64(), "{written}");
                assert_eq!(pcbcraft_storage::open(&path).unwrap().name, name, "{encoding:?}");
            }
        }
    }

    /// Saving an unedited session changes no byte of the opened folder or archive.
    #[test]
    fn headless_save_without_edits_writes_nothing() {
        for encoding in [Encoding::Json, Encoding::Zip] {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap();
            let path = current_project(&root, encoding);
            let mut session = headless(SessionScope::Edit, Some(path.as_path()), Some(load_project(&path, SessionScope::Edit).unwrap()));
            let before = project_bytes(&path);

            let written = save(&mut session);
            assert_ne!(written["isError"], true, "{written}");
            assert_eq!(project_bytes(&path), before, "{encoding:?}");
        }
    }

    /// A project saved elsewhere (here through the desktop's own save core) after the session
    /// opened it refuses `file.save` with `unavailable`, keeping the other writer's files.
    #[test]
    fn headless_save_refuses_a_project_changed_since_open() {
        for encoding in [Encoding::Json, Encoding::Zip] {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap();
            let path = current_project(&root, encoding);
            let mut session = headless(SessionScope::Edit, Some(path.as_path()), Some(load_project(&path, SessionScope::Edit).unwrap()));
            let (desktop, baseline) = pcbcraft_storage::in_place::open(&path).unwrap();
            baseline.save(Arc::new(desktop.renamed("Desktop edit").unwrap()), Some(&desktop), &mut |_| Ok(())).unwrap();
            let external = project_bytes(&path);

            rename(&mut session, "Headless edit");
            let refused = save(&mut session);
            assert_eq!(error_code(&refused), "unavailable", "{encoding:?}");
            assert!(refused["structuredContent"]["error"]["message"].as_str().unwrap().contains("changed on disk"), "{refused}");
            assert_eq!(project_bytes(&path), external, "{encoding:?}");
            assert_eq!(pcbcraft_storage::open(&path).unwrap().name, "Desktop edit");
        }
    }

    /// After `project.new` replaces the opened project, `file.save` is refused with
    /// `unavailable` and the opened files keep their bytes; `file.save_as` remains the way out.
    #[test]
    fn headless_save_refuses_a_different_project_than_the_one_opened() {
        for encoding in [Encoding::Json, Encoding::Zip] {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap();
            let path = current_project(&root, encoding);
            let mut session = headless(SessionScope::Edit, Some(path.as_path()), Some(load_project(&path, SessionScope::Edit).unwrap()));
            let before = project_bytes(&path);
            let params = serde_json::json!({"command": "project.new", "params": {"name": "Other"}, "inspect": false});
            let created = pcbcraft_mcp::call_tool(&mut session, "execute", &params, None);
            assert_ne!(created["isError"], true, "{created}");

            let refused = save(&mut session);
            assert_eq!(error_code(&refused), "unavailable", "{encoding:?}");
            assert!(refused["structuredContent"]["error"]["message"].as_str().unwrap().contains("file.save_as"), "{refused}");
            assert_eq!(project_bytes(&path), before, "{encoding:?}");
        }
    }

    /// Without `--project` the session has no saved location: `file.save` is refused before
    /// and after a project is created, and `file.save_as` remains the way to write one.
    #[test]
    fn headless_save_without_a_project_file_is_refused() {
        let mut session = headless(SessionScope::Edit, None, None);
        assert_eq!(error_code(&save(&mut session)), "unavailable");
        let created = pcbcraft_mcp::call_tool(
            &mut session,
            "execute",
            &serde_json::json!({"command": "project.new", "params": {"name": "Scratch"}, "inspect": false}),
            None,
        );
        assert_ne!(created["isError"], true, "{created}");
        let refused = save(&mut session);
        assert_eq!(error_code(&refused), "unavailable");
        assert!(refused["structuredContent"]["error"]["message"].as_str().unwrap().contains("file.save_as"), "{refused}");
    }

    /// Connect takes a token file and a wait once each.
    #[test]
    fn connect_takes_a_token_file_and_a_wait_once_each() {
        assert_eq!(connect_options(&[], true), Some((None, None)));
        let given = options(&["--token-file", "/run/a.token", "--wait", "600"]);
        assert_eq!(connect_options(&given, true), Some((Some(Path::new("/run/a.token")), Some(600))));
        let reversed = options(&["--wait", "30", "--token-file", "b"]);
        assert_eq!(connect_options(&reversed, true), Some((Some(Path::new("b")), Some(30))));
        for bad in [&["--token-file"][..], &["--wait", "soon"], &["--wait", "1", "--wait", "2"], &["--token", "abc"], &["--token-file", "a", "extra"]]
        {
            assert_eq!(connect_options(&options(bad), true), None, "{bad:?}");
        }
    }

    #[test]
    fn connection_file_mode_accepts_only_the_reply_timeout() {
        assert_eq!(connect_options(&options(&["--wait", "30"]), false), Some((None, Some(30))));
        for flags in [["--token-file", "another.token"], ["--connection-file", "another.json"], ["--connect", "12345"]] {
            assert_eq!(connect_options(&options(&flags), false), None);
        }
    }

    #[test]
    fn preroute_output_preserves_verdict_or_returns_io_error() {
        for code in [ExitCode::SUCCESS, ExitCode::FAILURE] {
            let mut bytes = Vec::new();
            assert_eq!(write_preroute_output(code, Ok("{}".into()), &mut bytes, io::sink()), code);
            assert_eq!(bytes, b"{}\n");
            assert_eq!(write_preroute_output(code, Ok("{}".into()), &mut [][..], &mut [][..]), ExitCode::from(2));
        }
        assert_eq!(write_preroute_output(ExitCode::from(2), Err("error".into()), io::sink(), &mut [][..]), ExitCode::from(2));
    }

    #[test]
    fn preroute_grid_matches_command_limits() {
        let max = pcbcraft_engine::schematic::MAX_CENTER_NM;
        for grid in [-1, 0, 1, max, max + 1] {
            let args = options(&["--project", "project", "--grid-nm", &grid.to_string()]);
            assert_eq!(preroute_options(&args).is_some(), (1..=max).contains(&grid));
        }
    }

    /// Clean boards exit 0 with zero findings through `pcbcraft-cli preroute-check`, while a
    /// board missing an outline exits 1 with its error count reported.
    #[test]
    fn precheck_clean_board_zero_findings() {
        let dir = tempfile::tempdir().unwrap();
        let missing_outline_path = dir.path().join("no-outline.pc");
        let clean_path = dir.path().join("clean.pc");

        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &r#"{"name":"CLI Precheck","create_board":true}"#.parse().unwrap()).unwrap();
        let rev = session.revision();
        session
            .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &format!(r#"{{"copper_layers":2,"expected_revision":{rev}}}"#).parse().unwrap())
            .unwrap();

        // Save board without outline -> CLI must exit 1 with 1 error finding.
        let bytes_no_outline = pcbcraft_engine::persistence::encode_packed(session.snapshot().unwrap()).unwrap();
        std::fs::write(&missing_outline_path, bytes_no_outline).unwrap();
        let (fail_code, fail_out) = execute_preroute_check(&options(&["--project", missing_outline_path.to_str().unwrap()]));
        assert_eq!(fail_code, ExitCode::FAILURE);
        let fail_text = fail_out.unwrap();
        assert!(fail_text.contains("\"error\": 1"), "{fail_text}");
        assert!(fail_text.contains("\"warning\": 0"), "{fail_text}");
        assert!(fail_text.contains("\"info\": 0"), "{fail_text}");
        assert!(fail_text.contains("\"total\": 1"), "{fail_text}");
        assert!(fail_text.contains("\"rule_id\": \"board.no_outline\""), "{fail_text}");

        // Add closed board outline via shared command -> CLI must exit 0 with 0 findings.
        let project = session.project().unwrap();
        let target = project.board_target().unwrap();
        let outline = project
            .board_view(target)
            .unwrap()
            .layers()
            .into_iter()
            .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
            .unwrap()
            .id;
        let rev = session.revision();
        let draw_params = format!(
            concat!(
                r#"{{"board":"{board}","layer":"{outline}","closed":true,"expected_revision":{rev},"#,
                r#""points":[{{"x_nm":-10000000,"y_nm":-10000000}},{{"x_nm":10000000,"y_nm":-10000000}},"#,
                r#"{{"x_nm":10000000,"y_nm":10000000}},{{"x_nm":-10000000,"y_nm":10000000}}]}}"#,
            ),
            board = target.board,
            outline = outline,
            rev = rev,
        );
        session.apply(pcbcraft_engine::ADD_DRAWING, &draw_params.parse().unwrap()).unwrap();
        let bytes_clean = pcbcraft_engine::persistence::encode_packed(session.snapshot().unwrap()).unwrap();
        std::fs::write(&clean_path, bytes_clean).unwrap();
        let (ok_code, ok_out) = execute_preroute_check(&options(&["--project", clean_path.to_str().unwrap()]));
        assert_eq!(ok_code, ExitCode::SUCCESS);
        let ok_text = ok_out.unwrap();
        assert!(ok_text.contains("\"error\": 0"), "{ok_text}");
        assert!(ok_text.contains("\"warning\": 0"), "{ok_text}");
        assert!(ok_text.contains("\"info\": 0"), "{ok_text}");
        assert!(ok_text.contains("\"total\": 0"), "{ok_text}");
    }

    /// Headless CLI opens a project containing duplicate displayed references (in both read-only
    /// and edit scopes), reports the duplicates through `inspect_project`, and allows saving even
    /// while duplicates remain.
    #[test]
    fn headless_opens_and_saves_project_with_duplicate_references() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let path = root.join("merged");
        let mut base = pcbcraft_engine::Session::default();
        base.apply("project.new", &json!({})).unwrap();
        let sheet = base.project().unwrap().sheet_target().id();
        for (x_nm, reference) in [(0, "R5"), (4_000_000, "R6")] {
            let rev = base.revision();
            base.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"sheet":sheet,"x_nm":x_nm,"y_nm":0,"expected_revision":rev})).unwrap();
            let symbol = base.project().unwrap().symbols().last().unwrap().id();
            let rev = base.revision();
            base.apply(
                pcbcraft_engine::SET_SYMBOL_FIELDS,
                &json!({"sheet":sheet,"symbol":symbol,"reference":reference,"value":"1k","expected_revision":rev}),
            )
            .unwrap();
        }
        let mut docs = pcbcraft_engine::persistence::encode_documents(base.snapshot().unwrap()).unwrap();
        let mut entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
        entry["components"][1]["reference"] = json!("R5");
        docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
        for (relative, bytes) in docs {
            let file = path.join(relative);
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(file, bytes).unwrap();
        }

        let ro = load_project(&path, SessionScope::ReadOnly).unwrap();
        assert_eq!(ro.project.duplicate_references().len(), 1);
        let opened = load_project(&path, SessionScope::Edit).unwrap();
        assert_eq!(opened.project.duplicate_references().len(), 1);
        let mut session = headless(SessionScope::Edit, Some(path.as_path()), Some(opened));
        let inspected = pcbcraft_mcp::call_tool(&mut session, "inspect_project", &json!({}), None);
        let inspected: Value = serde_json::from_str(inspected["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(inspected["project"]["duplicate_references"][0]["reference"], "R5");
        let saved = save(&mut session);
        assert_ne!(saved["isError"], true, "{saved}");
    }

    /// A minimal EasyEDA board fixture used by the CLI import and replacement tests.
    fn easyeda_fixture() -> &'static str {
        concat!(
            r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#,
            "\n",
            r#"{"type":"LAYER_PHYS","ticket":2,"id":"[\"LAYER_PHYS\",1]"}||{"material":null,"thickness":1.4,"zIndex":1000}|"#,
            "\n",
            r#"{"type":"LAYER_PHYS","ticket":3,"id":"[\"LAYER_PHYS\",361]"}||{"material":"FR4","thickness":59,"permittivity":4.5,"lossTangent":0.02,"zIndex":1001}|"#,
            "\n",
            r#"{"type":"LAYER_PHYS","ticket":4,"id":"[\"LAYER_PHYS\",2]"}||{"material":null,"thickness":1.4,"zIndex":9000}|"#,
            "\n",
            r#"{"type":"LINE","ticket":5,"id":"line-main"}||{"layerId":1,"netName":"SIG","startX":10,"startY":10,"endX":30,"endY":10,"width":10}|"#,
            "\n",
            r#"{"type":"BOARD","ticket":6,"id":"BOARD"}||{"path":["R",0,50,100,50,0,0]}|"#,
            "\n",
        )
    }

    /// A minimal EasyEDA board imports through the CLI entry point and writes a native project.
    #[test]
    fn import_easyeda_writes_a_native_project() {
        let fixture = easyeda_fixture();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("EasyEDA.epru");
        std::fs::write(&source, fixture).unwrap();
        let destination = dir.path().join("Imported.pc");
        import_easyeda(&source, &destination).unwrap();
        let project = pcbcraft_storage::open(&destination).unwrap();
        assert_eq!(project.name, "EasyEDA");
        let board = project.boards().next().unwrap();
        assert_eq!(board.tracks().len(), 1);
        assert!(board.outline_bounds().is_some());
        // The imported board exports again to a new EasyEDA file, and an existing file is not overwritten.
        let exported = dir.path().join("Exported.epru");
        checks::export_easyeda(&destination, &exported).unwrap();
        let text = std::fs::read_to_string(&exported).unwrap();
        assert!(text.contains(r#""docType":"PCB""#) && text.contains("\"LINE\""), "{text}");
        assert!(checks::export_easyeda(&destination, &exported).is_err());
        let error = import_easyeda(&source, &destination).unwrap_err();
        assert!(error.contains("never replaced") && error.contains("new unused destination"), "{error}");
    }

    /// Re-importing the same EasyEDA text regenerates the opened project's ID, but it is a
    /// replacement: file.save must retire the opened location without overwriting its files.
    #[test]
    fn headless_save_refuses_a_reimported_easyeda_project_with_the_same_id() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let fixture = easyeda_fixture();
        let source = root.join("EasyEDA.epru");
        std::fs::write(&source, fixture).unwrap();
        for name in ["project", "project.pc"] {
            let destination = root.join(name);
            import_easyeda(&source, &destination).unwrap();
            let opened = load_project(&destination, SessionScope::Edit).unwrap();
            let original_id = opened.project.id();
            let before = project_bytes(&destination);
            let mut session = headless(SessionScope::Edit, Some(destination.as_path()), Some(opened));
            rename(&mut session, "Edited");
            let reimport = serde_json::json!({
                "command": pcbcraft_engine::easyeda_import::IMPORT,
                "params": {"name": "EasyEDA", "text": fixture},
                "inspect": false,
            });
            let replaced = pcbcraft_mcp::call_tool(&mut session, "execute", &reimport, None);
            assert_ne!(replaced["isError"], true, "{replaced}");
            assert_eq!(session.project().unwrap().id(), original_id, "{name}");

            let refused = save(&mut session);
            assert_eq!(error_code(&refused), "unavailable", "{name}: {refused}");
            let message = refused["structuredContent"]["error"]["message"].as_str().unwrap();
            assert!(message.contains("replaced") && message.contains("file.save_as"), "{name}: {refused}");
            assert_eq!(project_bytes(&destination), before, "{name}");

            // Undoing the replacement restores the edited original project and its save grant.
            let undo =
                pcbcraft_mcp::call_tool(&mut session, "execute", &serde_json::json!({"command": "edit.undo", "params": {}, "inspect": false}), None);
            assert_ne!(undo["isError"], true, "{name}: {undo}");
            let restored = save(&mut session);
            assert_ne!(restored["isError"], true, "{name}: {restored}");
            assert_eq!(pcbcraft_storage::open(&destination).unwrap().name, "Edited", "{name}");
            let edited = project_bytes(&destination);

            // Redoing the replacement retires the grant again without touching the saved copy.
            let redo =
                pcbcraft_mcp::call_tool(&mut session, "execute", &serde_json::json!({"command": "edit.redo", "params": {}, "inspect": false}), None);
            assert_ne!(redo["isError"], true, "{name}: {redo}");
            let refused = save(&mut session);
            assert_eq!(error_code(&refused), "unavailable", "{name}: {refused}");
            assert_eq!(project_bytes(&destination), edited, "{name}");

            let copy = root.join(format!("{name}-copy"));
            let format = if name.ends_with(".pc") { "archive" } else { "folder" };
            let written = save_as(&mut session, &copy, format);
            assert_ne!(written["isError"], true, "{name}: {written}");
            let written: serde_json::Value = serde_json::from_str(written["content"][0]["text"].as_str().unwrap()).unwrap();
            let copy_path = std::path::Path::new(written["path"].as_str().unwrap());
            assert_eq!(pcbcraft_storage::open(copy_path).unwrap().name, "EasyEDA", "{name}");
        }
    }
}
