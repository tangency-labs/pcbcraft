//! Headless MCP `file.import_kicad` over real stdio: every input the desktop and
//! `pcbcraft-cli import-kicad` accept, from the fixtures their tests use, with the result
//! compared with the CLI conversion of the same files.
#![allow(clippy::unwrap_used)]

use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde_json::{Value, json};

const DIVIDER: &str = include_str!("../../../crates/kicad/tests/fixtures/divider.kicad_sch");
/// The original routed fixture the desktop and engine board import tests use.
const ROUTED_BOARD: &str = include_str!("../../../crates/kicad/tests/fixtures/zone-keepout.kicad_pcb");
/// The root of the two-sheet hierarchy the desktop import tests use.
const HIERARCHY: &str = r#"(kicad_sch (version 20231120)
  (uuid "30000000-0000-4000-8000-000000000000")
  (sheet (uuid "30000000-0000-4000-8000-000000000001") (at 10 20) (size 25 25)
    (property "Sheetname" "Child") (property "Sheetfile" "child.kicad_sch")))"#;
const SETTINGS: &str =
    r#"{"board":{"design_settings":{"rules":{"min_track_width":0.12}}},"net_settings":{"classes":[{"name":"Default","clearance":0.22}]}}"#;
const IMPORT: &str = "file.import_kicad";

/// Write `Divider.kicad_sch` into `dir`: the single sheet, or the root with `child.kicad_sch`.
fn schematic(dir: &Path, hierarchy: bool) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let root = dir.join("Divider.kicad_sch");
    std::fs::write(&root, if hierarchy { HIERARCHY } else { DIVIDER }).unwrap();
    if hierarchy {
        let child =
            DIVIDER.replace("/0d1e0000-0000-4000-8000-000000000001", "/30000000-0000-4000-8000-000000000000/30000000-0000-4000-8000-000000000001");
        std::fs::write(dir.join("child.kicad_sch"), child).unwrap();
    }
    root
}

/// Write the KiCad project file with its same-name schematic and routed board into `dir`.
fn project(dir: &Path) -> PathBuf {
    let manifest = schematic(dir, false).with_extension("kicad_pro");
    std::fs::write(&manifest, SETTINGS).unwrap();
    std::fs::write(dir.join("Divider.kicad_pcb"), ROUTED_BOARD).unwrap();
    manifest
}

/// One tool call's outcome: the decoded result, or the coded refusal.
#[derive(Debug)]
struct Reply(Result<Value, Value>);

impl Reply {
    fn ok(&self) -> &Value {
        self.0.as_ref().unwrap()
    }

    fn error(&self) -> &Value {
        self.0.as_ref().unwrap_err()
    }

    fn code(&self) -> &str {
        self.error()["code"].as_str().unwrap()
    }

    fn message(&self) -> &str {
        self.error()["message"].as_str().unwrap()
    }
}

fn execute(command: &str, params: Value) -> (&'static str, Value) {
    ("execute", json!({"command": command, "params": params}))
}

fn import(path: &Path) -> (&'static str, Value) {
    execute(IMPORT, json!({"path": path}))
}

fn inspect() -> (&'static str, Value) {
    ("inspect_project", json!({}))
}

/// Run one `pcbcraft-cli mcp` process on stdin and stdout and return each tool call's reply.
fn session(options: &[&std::ffi::OsStr], calls: &[(&str, Value)]) -> Vec<Reply> {
    session_with(Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")), options, calls)
}

/// [`session`] for a prepared `pcbcraft-cli` command, such as one with its own environment.
fn session_with(mut cli: Command, options: &[&std::ffi::OsStr], calls: &[(&str, Value)]) -> Vec<Reply> {
    let mut child = cli.arg("mcp").args(options).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    {
        let mut input = child.stdin.take().unwrap();
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2024-11-05"}})).unwrap();
        writeln!(input, "{}", json!({"jsonrpc":"2.0","method":"notifications/initialized"})).unwrap();
        for (id, (name, arguments)) in calls.iter().enumerate() {
            let request = json!({"jsonrpc":"2.0","id":id + 1,"method":"tools/call","params":{"name":name,"arguments":arguments}});
            writeln!(input, "{request}").unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let replies: Vec<Value> = std::str::from_utf8(&output.stdout).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(replies.len(), calls.len() + 1, "{replies:?}");
    replies[1..]
        .iter()
        .map(|reply| {
            let result = &reply["result"];
            if result["isError"] == true {
                return Reply(Err(result["structuredContent"]["error"].clone()));
            }
            Reply(Ok(serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()))
        })
        .collect()
}

/// Convert with `pcbcraft-cli import-kicad` and return the report lines it printed as the
/// `[{what, count}]` list the MCP command returns.
fn cli_import(board: Option<&Path>, source: &Path, destination: &Path) -> Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"));
    command.arg("import-kicad");
    if let Some(board) = board {
        command.arg("--board").arg(board);
    }
    let output = command.arg(source).arg(destination).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let notes = String::from_utf8(output.stdout).unwrap();
    notes
        .lines()
        .filter_map(|line| line.trim().strip_prefix("left out or changed: "))
        .map(|line| {
            let (what, count) = line.rsplit_once(" (").unwrap();
            json!({"what": what, "count": count.trim_end_matches("×)").parse::<u64>().unwrap()})
        })
        .collect()
}

/// Every file under a saved project folder, by relative path.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    /// Visit `folder` and every folder below it, and add each file's bytes to `found` under
    /// its path relative to `root`.
    fn walk(root: &Path, folder: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, found);
            } else {
                found.insert(path.strip_prefix(root).unwrap().to_owned(), std::fs::read(&path).unwrap());
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(root, root, &mut found);
    found
}

/// Import through headless MCP, save the session, and compare everything with the CLI
/// conversion of the same input: the report of what was left out, the saved documents byte for
/// byte, and the connectivity and board geometry both sessions inspect. Returns the MCP
/// session's inspection.
fn assert_matches_cli(root: &Path, source: &Path, board: Option<&Path>) -> Value {
    let from_cli = root.join("from-cli");
    let from_mcp = root.join("from-mcp");
    let expected_report = cli_import(board, source, &from_cli);
    let mut params = json!({"path": source});
    if let Some(board) = board {
        params["board"] = json!(board);
    }
    let replies = session(&[], &[execute(IMPORT, params), inspect(), execute("file.save_as", json!({"path": from_mcp, "format": "folder"}))]);
    let imported = replies[0].ok();
    let inspected = replies[1].ok();
    assert_eq!(imported["report"], expected_report);
    assert_eq!(imported["revision"], inspected["revision"]);
    replies[2].ok();
    assert_eq!(files(&from_mcp), files(&from_cli));

    let reopened = session(&["--read-only".as_ref(), "--project".as_ref(), from_cli.as_os_str()], &[inspect()]);
    let converted = reopened[0].ok();
    for part in ["netlist", "boards", "components", "schematic", "sheets", "design_rules"] {
        assert_eq!(inspected["project"][part], converted["project"][part], "{part}");
    }
    inspected.clone()
}

#[test]
fn a_project_file_imports_its_schematic_board_and_settings() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = project(&dir.path().join("kicad"));
    let inspected = assert_matches_cli(dir.path(), &manifest, None);
    let board = &inspected["project"]["boards"][0];
    assert!(!board["tracks"].as_array().unwrap().is_empty());
    assert!(!board["zones"].as_array().unwrap().is_empty());
    assert!(inspected["project"]["netlist"]["nets"].as_array().unwrap().iter().any(|net| net["name"] == "+3V3"));
    assert_eq!(std::fs::read_to_string(&manifest).unwrap(), SETTINGS);
    assert_eq!(std::fs::read_to_string(manifest.with_extension("kicad_pcb")).unwrap(), ROUTED_BOARD);
    assert_eq!(std::fs::read_to_string(manifest.with_extension("kicad_sch")).unwrap(), DIVIDER);
}

/// A project file without a same-name board still imports, and the report says so.
#[test]
fn a_project_file_without_a_board_reports_the_missing_companion() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = project(&dir.path().join("kicad"));
    std::fs::remove_file(manifest.with_extension("kicad_pcb")).unwrap();
    let replies = session(&[], &[import(&manifest), inspect()]);
    let report = replies[0].ok()["report"].as_array().unwrap();
    assert!(report.iter().any(|note| note["what"] == "matching KiCad board file not found" && note["count"] == 1), "{report:?}");
    assert_eq!(replies[1].ok()["project"]["name"], "Divider");
}

#[test]
fn a_root_schematic_imports_its_child_sheets() {
    let dir = tempfile::tempdir().unwrap();
    let root = schematic(&dir.path().join("kicad"), true);
    let inspected = assert_matches_cli(dir.path(), &root, None);
    assert_eq!(inspected["project"]["sheets"].as_array().unwrap().len(), 2);
    assert_eq!(inspected["project"]["boards"].as_array().unwrap().len(), 0);
}

#[test]
fn a_standalone_board_imports_and_design_checks_run_in_the_same_session() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("kicad").join("Standalone.kicad_pcb");
    std::fs::create_dir_all(board.parent().unwrap()).unwrap();
    std::fs::write(&board, ROUTED_BOARD).unwrap();
    let inspected = assert_matches_cli(dir.path(), &board, None);
    assert!(!inspected["project"]["boards"][0]["tracks"].as_array().unwrap().is_empty());
    assert_eq!(inspected["project"]["components"].as_array().unwrap().len(), 0);

    let replies = session(&[], &[import(&board), execute("pcb.check_design", json!({})), execute("edit.undo", json!({})), inspect()]);
    let revision = replies[0].ok()["revision"].as_u64().unwrap();
    assert!(replies[1].ok()["design_check"].is_object(), "{:?}", replies[1]);
    replies[2].ok();
    assert!(replies[3].ok()["project"].is_null(), "undo returns to the empty session");
    assert!(replies[3].ok()["revision"].as_u64().unwrap() > revision);
}

/// `board` pairs a schematic, or a project file, with a board of another name in another folder.
#[test]
fn an_explicit_board_pairs_with_a_schematic_or_a_project_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = schematic(&dir.path().join("kicad"), false);
    let board = dir.path().join("layout").join("Routed.kicad_pcb");
    std::fs::create_dir_all(board.parent().unwrap()).unwrap();
    std::fs::write(&board, ROUTED_BOARD).unwrap();
    let inspected = assert_matches_cli(dir.path(), &root, Some(&board));
    assert!(!inspected["project"]["boards"][0]["tracks"].as_array().unwrap().is_empty());
    assert!(!inspected["project"]["components"].as_array().unwrap().is_empty());

    let manifest = root.with_extension("kicad_pro");
    std::fs::write(&manifest, SETTINGS).unwrap();
    let replies = session(&[], &[execute(IMPORT, json!({"path": manifest, "board": board})), inspect()]);
    let report = replies[0].ok()["report"].as_array().unwrap();
    assert!(!report.iter().any(|note| note["what"] == "matching KiCad board file not found"), "{report:?}");
    assert_eq!(replies[1].ok()["project"]["boards"][0]["tracks"], inspected["project"]["boards"][0]["tracks"]);
}

/// A native project to open with `--project`: one renamed, empty project in a `.pc` archive.
fn saved_project(path: &Path) -> Vec<u8> {
    let mut editor = pcbcraft_engine::Session::default();
    editor.apply("project.new", &json!({"name": "Kept"})).unwrap();
    let bytes = pcbcraft_engine::persistence::encode_packed(editor.snapshot().unwrap()).unwrap();
    std::fs::write(path, &bytes).unwrap();
    bytes
}

/// Remove every permission from `path`. `false` when the file can still be read, as for a
/// superuser, so the caller skips a case the system cannot show.
#[cfg(unix)]
fn make_unreadable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::File::open(path).is_err()
}

/// Every refused import leaves the open project, its revision, its Undo history and its saved
/// file as they were, and the session keeps working.
#[test]
fn refused_imports_keep_the_open_project() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("Kept.pc");
    let saved = saved_project(&archive);
    let good = project(&dir.path().join("good"));
    let good_board = good.with_extension("kicad_pcb");

    let missing_schematic = project(&dir.path().join("no-schematic"));
    std::fs::remove_file(missing_schematic.with_extension("kicad_sch")).unwrap();
    let missing_child = schematic(&dir.path().join("no-child"), true);
    std::fs::remove_file(missing_child.with_file_name("child.kicad_sch")).unwrap();
    let outside = schematic(&dir.path().join("outside"), true);
    std::fs::write(&outside, HIERARCHY.replace("child.kicad_sch", "../no-child/Divider.kicad_sch")).unwrap();
    let bad_board = dir.path().join("Invalid.kicad_pcb");
    std::fs::write(&bad_board, "(kicad_pcb (version 20260206) (setup (stackup (layer \"dielectric 1\" (thickness 0.1) (thickness 0.2)))))").unwrap();
    let bad_settings = project(&dir.path().join("bad-settings"));
    std::fs::write(&bad_settings, "[]").unwrap();

    let refusals: Vec<(&str, Value, &str, &str)> = vec![
        ("relative path", json!({"path": "Divider.kicad_pro"}), "invalid_params", "`path` must be an absolute path"),
        ("relative board", json!({"path": good, "board": "Divider.kicad_pcb"}), "invalid_params", "`board` must be an absolute path"),
        ("unknown parameter", json!({"path": good, "models": []}), "invalid_params", "has no parameter `models`"),
        ("missing path", json!({}), "invalid_params", "`path` must be an absolute path"),
        ("missing source", json!({"path": dir.path().join("absent.kicad_sch")}), "unavailable", "absent.kicad_sch"),
        ("missing companion schematic", json!({"path": missing_schematic}), "unavailable", "Divider.kicad_sch"),
        ("missing explicit board", json!({"path": good, "board": dir.path().join("absent.kicad_pcb")}), "unavailable", "absent.kicad_pcb"),
        ("missing child sheet", json!({"path": missing_child}), "invalid_params", "child.kicad_sch"),
        ("child sheet outside the root folder", json!({"path": outside}), "invalid_params", "invalid child path"),
        ("refused board", json!({"path": bad_board}), "invalid_params", "Invalid.kicad_pcb"),
        ("refused settings", json!({"path": bad_settings}), "invalid_params", "KiCad project settings must be a JSON object"),
        ("board with a companion", json!({"path": good_board, "board": good_board}), "unavailable", "does not take a companion path"),
    ];
    let mut calls = vec![execute("project.rename", json!({"name": "Unsaved edit"})), inspect()];
    calls.extend(refusals.iter().map(|(_, params, ..)| execute(IMPORT, params.clone())));
    calls.push(inspect());
    calls.push(execute("edit.undo", json!({})));
    let replies = session(&["--project".as_ref(), archive.as_os_str()], &calls);
    let before = replies[1].ok();
    assert_eq!(before["project"]["name"], "Unsaved edit");
    for ((case, _, code, text), reply) in refusals.iter().zip(&replies[2..]) {
        assert_eq!(reply.code(), *code, "{case}: {reply:?}");
        assert!(reply.message().contains(text), "{case}: {reply:?}");
    }
    assert_eq!(replies[replies.len() - 2].ok(), before);
    assert_eq!(replies[replies.len() - 1].ok()["project"]["name"], "Kept", "the edit before the refusals is still the one Undo takes back");
    assert_eq!(std::fs::read(&archive).unwrap(), saved);
}

/// The session reads with the permissions of its process: an input, a same-name companion, a
/// child sheet or a board the process may not read refuses the import and names the file. A
/// schematic keeps the code the importer gives a sheet it cannot read.
#[cfg(unix)]
#[test]
fn unreadable_inputs_and_dependencies_refuse_the_import() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("Kept.pc");
    let saved = saved_project(&archive);

    let locked_manifest = project(&dir.path().join("manifest"));
    let locked_schematic = project(&dir.path().join("schematic"));
    let locked_board = project(&dir.path().join("board"));
    let locked_child = schematic(&dir.path().join("child"), true);
    let root = schematic(&dir.path().join("explicit"), false);
    let explicit_board = dir.path().join("explicit").join("Routed.kicad_pcb");
    std::fs::write(&explicit_board, ROUTED_BOARD).unwrap();
    let standalone = dir.path().join("Standalone.kicad_pcb");
    std::fs::write(&standalone, ROUTED_BOARD).unwrap();
    let locked = [
        locked_manifest.clone(),
        locked_schematic.with_extension("kicad_sch"),
        locked_board.with_extension("kicad_pcb"),
        locked_child.with_file_name("child.kicad_sch"),
        explicit_board.clone(),
        standalone.clone(),
    ];
    if !locked.iter().all(|path| make_unreadable(path)) {
        eprintln!("skipped: this user reads files without permission");
        return;
    }
    let cases = [
        ("project file", json!({"path": locked_manifest}), "unavailable", "Divider.kicad_pro"),
        ("companion schematic", json!({"path": locked_schematic}), "invalid_params", "Divider.kicad_sch"),
        ("companion board", json!({"path": locked_board}), "unavailable", "Divider.kicad_pcb"),
        ("child sheet", json!({"path": locked_child}), "invalid_params", "child.kicad_sch"),
        ("explicit board", json!({"path": root, "board": explicit_board}), "unavailable", "Routed.kicad_pcb"),
        ("standalone board", json!({"path": standalone}), "unavailable", "Standalone.kicad_pcb"),
    ];
    let mut calls = vec![inspect()];
    calls.extend(cases.iter().map(|(_, params, ..)| execute(IMPORT, params.clone())));
    calls.push(inspect());
    let replies = session(&["--project".as_ref(), archive.as_os_str()], &calls);
    for ((case, _, code, text), reply) in cases.iter().zip(&replies[1..]) {
        assert_eq!(reply.code(), *code, "{case}: {reply:?}");
        assert!(reply.message().contains(text), "{case}: {reply:?}");
        assert!(reply.message().to_lowercase().contains("permission denied"), "{case}: {reply:?}");
    }
    assert_eq!(replies[replies.len() - 1].ok(), replies[0].ok());
    assert_eq!(std::fs::read(&archive).unwrap(), saved);
}

/// A pipe given as the input or as the board is refused at once: the session does not wait on
/// it, names the file, and answers the next request with the project it had.
#[cfg(target_os = "linux")]
#[test]
fn a_pipe_as_input_is_refused_and_the_session_keeps_answering() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("Kept.pc");
    saved_project(&archive);
    let root = schematic(&dir.path().join("explicit"), false);
    let pipes = [dir.path().join("Piped.kicad_pro"), dir.path().join("Piped.kicad_pcb"), dir.path().join("explicit").join("Routed.kicad_pcb")];
    if !pipes.iter().all(|pipe| std::process::Command::new("mkfifo").arg(pipe).status().is_ok_and(|status| status.success())) {
        eprintln!("skipped: mkfifo is not available");
        return;
    }
    let calls = [inspect(), import(&pipes[0]), import(&pipes[1]), execute(IMPORT, json!({"path": root, "board": pipes[2]})), inspect()];
    let replies = session(&["--project".as_ref(), archive.as_os_str()], &calls);
    for (pipe, reply) in pipes.iter().zip(&replies[1..]) {
        assert_eq!(reply.code(), "unavailable", "{reply:?}");
        assert!(reply.message().contains(pipe.file_name().unwrap().to_str().unwrap()), "{reply:?}");
        assert!(reply.message().ends_with("not a regular file"), "{reply:?}");
    }
    assert_eq!(replies[4].ok(), replies[0].ok());
}

/// A read-only session lists the command as not allowed and refuses it before reading anything:
/// a valid input and a missing one get the same `out_of_scope` answer.
#[test]
fn read_only_sessions_refuse_the_import() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("Kept.pc");
    let saved = saved_project(&archive);
    let manifest = project(&dir.path().join("kicad"));
    let replies = session(
        &["--read-only".as_ref(), "--project".as_ref(), archive.as_os_str()],
        &[inspect(), import(&manifest), import(&dir.path().join("absent.kicad_pro")), ("describe_command", json!({"command": IMPORT})), inspect()],
    );
    for refused in &replies[1..3] {
        assert_eq!(refused.code(), "out_of_scope", "{refused:?}");
        assert_eq!(refused.error()["details"], json!({"command": IMPORT, "scope": "read_only"}));
    }
    assert_eq!(replies[3].ok()["allowed"], false);
    assert_eq!(replies[4].ok(), replies[0].ok());
    assert_eq!(std::fs::read(&archive).unwrap(), saved);
}

/// An edit session describes the command with the live editor's parameter names, keeps the
/// report with `inspect: false`, takes the import back with one Undo, and still runs the
/// single-sheet text command.
#[test]
fn the_import_is_described_and_is_one_undo_step() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("Kept.pc");
    saved_project(&archive);
    let manifest = project(&dir.path().join("kicad"));
    let replies = session(
        &["--project".as_ref(), archive.as_os_str()],
        &[
            ("describe_command", json!({"command": IMPORT})),
            ("execute", json!({"command": IMPORT, "params": {"path": manifest}, "inspect": false})),
            inspect(),
            execute("file.save", json!({})),
            execute("edit.undo", json!({})),
            execute("project.import_kicad_schematic", json!({"text": DIVIDER, "name": "From text"})),
            inspect(),
        ],
    );
    let described = replies[0].ok();
    assert_eq!(described["id"], IMPORT);
    assert_eq!(described["params"]["required"], json!(["path"]));
    assert_eq!(described["params"]["properties"].as_object().unwrap().keys().collect::<Vec<_>>(), ["board", "path"]);
    assert!(described.get("allowed").is_none());
    let imported = replies[1].ok();
    assert!(!imported["report"].as_array().unwrap().is_empty());
    assert_eq!(replies[2].ok()["project"]["name"], "Divider");
    assert_eq!(replies[2].ok()["revision"], imported["revision"]);
    assert_eq!(replies[2].ok()["can_undo"], true);
    assert_eq!(replies[3].code(), "unavailable", "the imported project is not the one this session opened");
    assert_eq!(replies[4].ok()["project"]["name"], "Kept");
    assert!(replies[5].ok()["report"].is_array(), "{:?}", replies[5]);
    assert_eq!(replies[6].ok()["project"]["name"], "From text");
}

/// One session offers the import beside the saved-design comparison: an edit session describes
/// both, compares the design it has just imported without changing it, and a read-only session
/// refuses both before reading anything.
#[test]
fn the_import_and_the_design_comparison_share_one_session() {
    const COMPARE: &str = "file.compare_design";
    let dir = tempfile::tempdir().unwrap();
    let manifest = project(&dir.path().join("kicad"));
    let describe = |command: &str| ("describe_command", json!({"command": command}));
    let compare = || execute(COMPARE, json!({"source": "outstanding"}));
    let replies = session(&[], &[describe(IMPORT), describe(COMPARE), import(&manifest), compare(), inspect()]);
    assert_eq!(replies[0].ok()["id"], IMPORT);
    assert_eq!(replies[1].ok()["id"], COMPARE);
    let imported = replies[2].ok();
    // The engine answers, not the window-command refusal: an imported board has no accepted
    // baseline yet, so the comparison may be `unavailable`.
    match &replies[3].0 {
        Ok(compared) => assert_eq!(compared["revision"], imported["revision"]),
        Err(error) => assert_eq!(error["code"], "unavailable", "{error:?}"),
    }
    assert_eq!(replies[4].ok()["revision"], imported["revision"]);
    assert_eq!(replies[4].ok()["project"]["name"], "Divider");

    let archive = dir.path().join("Kept.pc");
    let saved = saved_project(&archive);
    let replies = session(&["--read-only".as_ref(), "--project".as_ref(), archive.as_os_str()], &[import(&manifest), compare(), inspect()]);
    for (refused, command) in replies[..2].iter().zip([IMPORT, COMPARE]) {
        assert_eq!(refused.code(), "out_of_scope", "{refused:?}");
        assert_eq!(refused.error()["details"], json!({"command": command, "scope": "read_only"}));
    }
    assert_eq!(replies[2].ok()["project"]["name"], "Kept");
    assert_eq!(std::fs::read(&archive).unwrap(), saved);
}

/// Importing the files the opened project came from replaces that project too: `file.save`
/// refuses, the edit saved before stays on disk, and Undo gives the save location back.
#[test]
fn a_repeated_import_does_not_save_over_the_opened_project() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = project(&dir.path().join("kicad"));
    let opened = dir.path().join("Opened");
    cli_import(None, &manifest, &opened);
    let save = || execute("file.save", json!({}));
    let replies = session(
        &["--project".as_ref(), opened.as_os_str()],
        &[
            execute("project.rename", json!({"name": "Edited"})),
            save(),
            import(&manifest),
            inspect(),
            save(),
            execute("edit.undo", json!({})),
            save(),
        ],
    );
    replies[1].ok();
    replies[2].ok();
    assert_eq!(replies[3].ok()["project"]["name"], "Divider");
    assert!(replies[4].0.is_err(), "file.save wrote the import over the saved project: {:?}", replies[4]);
    assert_eq!(replies[4].code(), "unavailable");
    assert!(replies[4].message().contains("file.save_as"), "{:?}", replies[4]);
    replies[6].ok();
    let reopened = session(&["--project".as_ref(), opened.as_os_str()], &[inspect()]);
    assert_eq!(reopened[0].ok()["project"]["name"], "Edited");
}

/// One session offers the import beside the local saved versions. The versions belong to the
/// project the session opened: after an import of another design both local-version commands
/// and `file.save` refuse without writing, and Undo gives all three back.
#[test]
fn the_import_and_the_local_versions_share_one_session() {
    const LIST: &str = "file.local_versions";
    const RESTORE: &str = "file.restore_local_version";
    let dir = tempfile::tempdir().unwrap();
    let manifest = project(&dir.path().join("kicad"));
    let archive = dir.path().join("Kept.pc");
    saved_project(&archive);
    let copy = dir.path().join("copy");
    let list = || execute(LIST, json!({}));
    let restore = || execute(RESTORE, json!({"id": "0".repeat(64), "destination": copy}));
    // A private store, so the versions of the user's own projects are never read.
    let mut cli = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"));
    cli.env(pcbcraft_storage::recovery::DIR_VARIABLE, dir.path().join("store"));
    let replies = session_with(
        cli,
        &["--project".as_ref(), archive.as_os_str()],
        &[
            ("describe_commands", json!({"commands": [IMPORT, LIST, RESTORE]})),
            list(),
            import(&manifest),
            list(),
            restore(),
            execute("file.save", json!({})),
            execute("edit.undo", json!({})),
            list(),
            restore(),
            execute("file.save", json!({})),
            inspect(),
        ],
    );
    let described: Vec<_> = replies[0].ok().as_array().unwrap().iter().map(|command| command["id"].clone()).collect();
    assert_eq!(described, [IMPORT, LIST, RESTORE]);
    assert_eq!(replies[1].ok()["versions"], json!([]));
    replies[2].ok();
    for refused in &replies[3..5] {
        assert_eq!(refused.code(), "unavailable", "{refused:?}");
        assert!(refused.message().contains("not the one this session opened"), "{refused:?}");
    }
    assert_eq!(replies[5].code(), "unavailable", "{:?}", replies[5]);
    assert!(replies[5].message().contains("file.save_as"), "{:?}", replies[5]);
    replies[6].ok();
    assert_eq!(replies[7].ok()["versions"], json!([]));
    assert_eq!(replies[8].code(), "unavailable", "{:?}", replies[8]);
    assert!(replies[8].message().contains("unknown or has expired"), "{:?}", replies[8]);
    replies[9].ok();
    assert_eq!(replies[10].ok()["project"]["name"], "Kept");
    assert!(!copy.exists());
    // The opened project is unedited after Undo, so the save keeps its contents.
    let reopened = session(&["--read-only".as_ref(), "--project".as_ref(), archive.as_os_str()], &[inspect()]);
    assert_eq!(reopened[0].ok()["project"]["name"], "Kept");
}

/// Each reader keeps its own code for an input over its size limit: project settings over
/// 4 MiB and a sheet over 8 MiB are `cap_exceeded`, while the board reader refuses a board over
/// 96 MiB as `invalid_params`, alone or paired. A board that is not UTF-8 text is not read as
/// one, so it is `unavailable`.
#[test]
fn oversize_inputs_keep_the_code_of_the_reader_that_refuses_them() {
    let dir = tempfile::tempdir().unwrap();
    let settings = project(&dir.path().join("settings"));
    std::fs::write(&settings, " ".repeat((4 << 20) + 1)).unwrap();
    let sheet = schematic(&dir.path().join("sheet"), false);
    std::fs::write(&sheet, " ".repeat((8 << 20) + 1)).unwrap();
    let board = dir.path().join("Large.kicad_pcb");
    std::fs::write(&board, " ".repeat((96 << 20) + 1)).unwrap();
    let binary = dir.path().join("Binary.kicad_pcb");
    std::fs::write(&binary, [0xff_u8]).unwrap();
    let root = schematic(&dir.path().join("paired"), false);
    let refusals = [
        ("project settings", json!({"path": settings}), "cap_exceeded", "KiCad project settings exceed 4 MiB"),
        ("sheet", json!({"path": sheet}), "cap_exceeded", "MiB of source text"),
        ("standalone board", json!({"path": board}), "invalid_params", "the board is larger than 96 MiB"),
        ("paired board", json!({"path": root, "board": board}), "invalid_params", "the board is larger than 96 MiB"),
        ("board that is not text", json!({"path": binary}), "unavailable", "Binary.kicad_pcb"),
    ];
    let calls: Vec<_> = refusals.iter().map(|(_, params, ..)| execute(IMPORT, params.clone())).collect();
    for ((case, _, code, text), reply) in refusals.iter().zip(&session(&[], &calls)) {
        assert_eq!(reply.code(), *code, "{case}: {reply:?}");
        assert!(reply.message().contains(text), "{case}: {reply:?}");
    }
}

/// Only the suffix of `path` selects how it is read, in any letter case: `.kicad_pro` as project
/// settings, `.kicad_pcb` as a standalone board and any other name as a root schematic. `board`
/// is read as a board whatever it is called. Neither suffix is checked before the file is read.
/// Each reader then checks the content only as far as it needs it: a schematic or a board that
/// does not parse is refused, while project settings need only be a JSON object, so unrelated
/// JSON is accepted and the same-name schematic imports.
#[test]
fn the_suffix_of_the_path_selects_how_a_file_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path
    };
    let sheet = write("notes.txt", DIVIDER);
    let upper = write("Upper.KICAD_PCB", ROUTED_BOARD);
    let layout = write("layout.txt", ROUTED_BOARD);
    let junk = write("junk.txt", "not a KiCad file");
    let settings = write("Sheet.kicad_pro", DIVIDER);
    let unrelated = write("Other.kicad_pro", r#"{"unrelated":true}"#);
    write("Other.kicad_sch", DIVIDER);
    let pair = |path: &Path, board: &Path| execute(IMPORT, json!({"path": path, "board": board}));
    let replies = session(
        &[],
        &[
            import(&sheet),
            inspect(),
            import(&upper),
            inspect(),
            pair(&sheet, &layout),
            inspect(),
            import(&junk),
            pair(&sheet, &junk),
            import(&settings),
            inspect(),
            import(&unrelated),
            inspect(),
        ],
    );
    replies[0].ok();
    assert_eq!(replies[1].ok()["project"]["name"], "notes");
    assert!(!replies[1].ok()["project"]["components"].as_array().unwrap().is_empty());
    replies[2].ok();
    assert_eq!(replies[3].ok()["project"]["components"].as_array().unwrap().len(), 0, "a standalone board has no schematic");
    let paired = replies[4].ok()["revision"].clone();
    assert!(!replies[5].ok()["project"]["boards"][0]["tracks"].as_array().unwrap().is_empty());
    for (refused, named) in replies[6..9].iter().zip(["junk.txt", "junk.txt", "Invalid KiCad project settings"]) {
        assert_eq!(refused.code(), "invalid_params", "{refused:?}");
        assert!(refused.message().contains(named), "{refused:?}");
    }
    assert_eq!(replies[9].ok()["revision"], paired, "the refusals left the paired import open");
    let report = replies[10].ok()["report"].as_array().unwrap();
    assert!(report.iter().any(|entry| entry["what"] == "matching KiCad board file not found"), "{report:?}");
    assert_eq!(replies[11].ok()["project"]["name"], "Other");
}
