//! Exercise the headless command against two production-generated saved revisions.
#![allow(clippy::unwrap_used)]

use std::{
    ffi::OsStr,
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

use pcbcraft_engine::{
    INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, PLACE_RESISTOR, SET_SYMBOL_FIELDS, Session,
    board::{setup::LayerPurpose, track},
    persistence,
};
use serde_json::{Value, json};

/// Build a native project via the command catalog, optionally with a two-layer board.
fn project(create_board: bool) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":create_board})).unwrap();
    if create_board {
        session
            .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
            .unwrap();
    }
    session
}

/// Save a command-built snapshot through the production archive encoder.
fn save(session: &Session, path: &Path) -> Vec<u8> {
    let bytes = persistence::encode_packed(session.snapshot().unwrap()).unwrap();
    fs::write(path, &bytes).unwrap();
    bytes
}

/// Run the actual executable, preserving paths as OS strings.
fn compare(before: &Path, after: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).arg("compare").args([before, after]).output().unwrap()
}

/// Drive the built MCP stdio server with a short request stream and close stdin on exit.
fn mcp(options: &[&OsStr], requests: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"))
        .arg("mcp")
        .args(options)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for request in requests {
            writeln!(stdin, "{request}").unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.stderr.is_empty());
    String::from_utf8(output.stdout).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

/// A detached 5 mm track is a real object change but cannot be charged to a net.
/// Both CLI and MCP report the same change without writing either revision.
/// A client cannot replace launcher-selected inputs or dispatch ordinary editing tools.
#[test]
fn board_compare_reports_the_saved_change_without_writing_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let before = dir.path().join("before revision.pc");
    let after = dir.path().join("after revision.pc");
    let mut session = project(true);
    let before_bytes = save(&session, &before);
    let snapshot = session.snapshot().unwrap();
    let board = snapshot.board_target().unwrap();
    let layer = snapshot.board_view(board).unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
    session
        .apply(
            track::ADD_TRACKS,
            &json!({"layer":layer,"width_nm":track::DEFAULT_WIDTH_NM,"points":[{"x_nm":0,"y_nm":0},{"x_nm":5_000_000,"y_nm":0}],"expected_revision":session.revision()}),
        )
        .unwrap();
    let track_id = session.project().unwrap().board_view(board).unwrap().tracks()[0].id;
    let after_bytes = save(&session, &after);
    let cli = compare(&before, &after);
    assert!(cli.status.success(), "{}", String::from_utf8_lossy(&cli.stderr));
    assert!(cli.stderr.is_empty());
    let report: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(report["objects"]["board"], json!(board));
    assert_eq!(report["objects"]["counts"], json!({"added":1,"removed":0,"changed":0}));
    assert_eq!(report["objects"]["changes"][0]["id"], json!(track_id));
    let physical = &report["electrical"]["physical_only"][0];
    assert_eq!(physical["id"], json!(track_id));
    assert_eq!(physical["side"], "after");
    assert_eq!(physical["length_mm"], 5.0);

    let replies = mcp(
        &[OsStr::new("--compare"), before.as_os_str(), after.as_os_str()],
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"compare_boards","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"compare_boards","arguments":{"after":"other.pc"}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"execute","arguments":{"command":"edit.undo"}}}),
        ],
    );
    assert_eq!(replies.len(), 5);
    let tools = replies[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0]["name"], "compare_boards");
    assert_eq!(tools[1]["name"], "compare_design");
    assert!(tools.iter().all(|entry| entry["annotations"]["readOnlyHint"] == true));
    let mcp_report: Value = serde_json::from_str(replies[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(report, mcp_report);
    assert_eq!(replies[3]["error"]["code"], -32602);
    assert_eq!(replies[4]["error"]["code"], -32602);

    let same = compare(&after, &after);
    assert!(same.status.success());
    let same: Value = serde_json::from_slice(&same.stdout).unwrap();
    assert_eq!(same["objects"]["counts"], json!({"added":0,"removed":0,"changed":0}));
    assert_eq!(same["objects"]["changes"], json!([]));
    assert_eq!(same["electrical"]["changes"], json!([]));
    assert_eq!(fs::read(before).unwrap(), before_bytes);
    assert_eq!(fs::read(after).unwrap(), after_bytes);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

/// Ordinary MCP keeps its original tool schema and cannot access the comparison tool.
#[test]
fn board_compare_is_not_exposed_in_ordinary_mcp() {
    let replies = mcp(
        &[],
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"compare_boards","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"compare_design","arguments":{}}}),
        ],
    );
    assert_eq!(replies[0]["result"]["tools"], json!(pcbcraft_mcp::tool_definitions()));
    assert_eq!(replies[1]["error"]["code"], -32602);
    assert_eq!(replies[2]["error"]["code"], -32602);
}

/// Compare a schematic-only value edit through both launch surfaces without granting path
/// replacement or write access. Legacy board history failures produce no partial CLI JSON.
#[test]
fn design_compare_cli_and_mcp_return_the_same_read_only_report() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.pc");
    let schematic = dir.path().join("schematic.pc");
    let legacy = dir.path().join("without baseline.pc");
    let mut session = project(true);
    let edit = |session: &mut Session, command, mut params: Value| {
        params["expected_revision"] = json!(session.revision());
        session.apply(command, &params).unwrap();
    };
    edit(&mut session, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let inspected = session.project().unwrap().inspect_schematic();
    let symbol = inspected["symbols"][0]["uuid"].as_str().unwrap();
    edit(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1","value":"10k"}));
    edit(&mut session, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0402","pin_1_pad":1,"x_nm":0,"y_nm":0}));
    let legacy_bytes = save(&session, &legacy);
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let board_bytes = save(&session, &board);
    edit(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1","value":"20k"}));
    let schematic_bytes = save(&session, &schematic);
    let run = |before: &Path| Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).arg("compare-design").args([before, &schematic]).output().unwrap();
    let cli = run(&board);
    assert!(cli.status.success(), "{}", String::from_utf8_lossy(&cli.stderr));
    let report: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(report["components"]["total"], 1);
    assert_eq!(report["components"]["rows"][0]["fields"], json!(["value"]));
    assert_eq!(report["components"]["rows"][0]["before"]["value"], "10k");
    assert_eq!(report["components"]["rows"][0]["after"]["value"], "20k");
    let replies = mcp(
        &[OsStr::new("--compare"), board.as_os_str(), schematic.as_os_str()],
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"compare_design","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"compare_design","arguments":{"board":"another.pc"}}}),
        ],
    );
    let remote: Value = serde_json::from_str(replies[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(report, remote);
    assert_eq!(replies[1]["error"]["code"], -32602);
    let cli = run(&legacy);
    assert_eq!(cli.status.code(), Some(1));
    assert!(cli.stdout.is_empty());
    assert!(String::from_utf8_lossy(&cli.stderr).contains("no accepted schematic baseline"));
    for (path, bytes) in [(board, board_bytes), (schematic, schematic_bytes), (legacy, legacy_bytes)] {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
}

/// Comparison has no project resources, even when a client already knows their URIs.
/// The same requests against an ordinary session still discover and read both resources.
#[test]
fn board_compare_keeps_project_resources_in_ordinary_mcp_only() {
    let dir = tempfile::tempdir().unwrap();
    let saved = dir.path().join("saved.pc");
    save(&project(true), &saved);
    let uris = ["pcbcraft://project", "pcbcraft://commands"];
    let requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"resources/list"}),
        json!({"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":uris[0]}}),
        json!({"jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":uris[1]}}),
    ];

    let comparison = mcp(&[OsStr::new("--compare"), saved.as_os_str(), saved.as_os_str()], &requests);
    assert_eq!(comparison.len(), requests.len());
    assert_eq!(comparison[0]["result"]["resources"], json!([]));
    for (reply, uri) in comparison[1..].iter().zip(uris) {
        assert_eq!(reply["error"]["code"], -32002, "{uri}: {reply}");
    }

    let ordinary = mcp(&[OsStr::new("--project"), saved.as_os_str()], &requests);
    assert_eq!(ordinary.len(), requests.len());
    let resources = ordinary[0]["result"]["resources"].as_array().unwrap();
    let value_kinds: [fn(&Value) -> bool; 2] = [Value::is_object, Value::is_array];
    for ((reply, uri), value_kind) in ordinary[1..].iter().zip(uris).zip(value_kinds) {
        assert!(resources.iter().any(|item| item["uri"] == uri), "{uri}");
        let contents = &reply["result"]["contents"][0];
        assert_eq!(contents["uri"], uri);
        assert_eq!(contents["mimeType"], "application/json");
        let payload: Value = serde_json::from_str(contents["text"].as_str().unwrap()).unwrap();
        assert!(value_kind(&payload), "{uri}");
    }
}

/// Missing and invalid inputs report which side failed; unrelated boards are never matched by
/// their names. Errors carry no partial JSON and are ordinary failures, not usage errors.
#[test]
fn board_compare_refuses_unreadable_or_unrelated_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let before = dir.path().join("before.pc");
    let after = dir.path().join("after.pc");
    let mut session = project(false);
    save(&session, &before);
    session.apply("pcb.create_board", &json!({"expected_revision":session.revision()})).unwrap();
    save(&session, &after);
    let missing = dir.path().join("missing.pc");
    let invalid = dir.path().join("invalid.pc");
    fs::write(&invalid, b"invalid archive").unwrap();
    let foreign = dir.path().join("foreign.pc");
    save(&project(true), &foreign);
    for (a, b, message) in [
        (&missing, &after, "could not read before revision"),
        (&after, &invalid, "could not read after revision"),
        (&before, &after, "before revision: no physical board"),
        (&after, &foreign, "the requested board is absent from the after revision"),
    ] {
        let output = compare(a, b);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(message), "{stderr}");
    }
    let replies = mcp(
        &[OsStr::new("--compare"), after.as_os_str(), foreign.as_os_str()],
        &[json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"compare_boards","arguments":{}}})],
    );
    assert_eq!(replies[0]["result"]["isError"], true);
    assert_eq!(replies[0]["result"]["content"][0]["text"], "the requested board is absent from the after revision");
}

/// A packed archive is readable; a split folder is not a coherent saved revision for compare.
/// Refuse both split path forms before considering recovery, and leave their bytes alone.
#[test]
fn board_compare_refuses_split_folders_and_their_entry_points() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("folder");
    let packed = dir.path().join("project.pc");
    let session = project(true);
    let packed_bytes = save(&session, &packed);
    let documents = persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    pcbcraft_storage::save(&folder, None, &documents, &mut |_| Ok(())).unwrap();
    assert!(compare(&packed, &packed).status.success());
    let entry = folder.join(persistence::ENTRY_POINT);
    let entry_bytes = fs::read(&entry).unwrap();
    let pending = folder.join(".pcbcraft-save");
    let marker = pending.join("journal.json");
    for has_pending_save in [false, true] {
        if has_pending_save {
            fs::create_dir(&pending).unwrap();
            fs::write(&marker, b"simulated interrupted save").unwrap();
        }
        for (before, after, side) in [(&folder, &packed, "before"), (&packed, &entry, "after")] {
            let output = compare(before, after);
            assert_eq!(output.status.code(), Some(1));
            assert!(output.stdout.is_empty());
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(stderr.starts_with(&format!("pcbcraft-cli: could not read {side} revision")), "{stderr}");
            assert!(stderr.contains("split project folders are not supported; use a saved packed .pc archive"), "{stderr}");
        }
        assert_eq!(fs::read(&entry).unwrap(), entry_bytes);
        assert_eq!(fs::read(&packed).unwrap(), packed_bytes);
    }
    assert_eq!(fs::read(marker).unwrap(), b"simulated interrupted save");
}
