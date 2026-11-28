//! Exercise the real CLI and stdio MCP on command-generated synthetic projects.
#![allow(clippy::unwrap_used)]

use std::{
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
    sync::Arc,
};

use pcbcraft_engine::{
    Session,
    command_api::{CAPABILITIES, COMMAND_API_VERSION},
    persistence::{encode_documents, encode_packed_documents},
};
use pcbcraft_storage::recovery::{DIR_VARIABLE, JournalRecorder, new_entry_id};
use serde_json::{Value, json};

/// Run a bounded CLI request: the input pipe closes after at most one MCP request.
fn run(dir: &Path, args: &[&str], request: Option<Value>) -> Output {
    exchange(dir, args, request)
}

/// Send a fixed sequence of requests to one session, then close stdin.
fn exchange(dir: &Path, args: &[&str], requests: impl IntoIterator<Item = Value>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"))
        .env(DIR_VARIABLE, dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut input = child.stdin.take().unwrap();
        for request in requests {
            writeln!(input, "{request}").unwrap();
        }
    }
    child.wait_with_output().unwrap()
}

/// All headless responses carry the same MCP JSON-RPC tool envelope.
fn call(name: &str, arguments: Value) -> Value {
    json!({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{"name":name,"arguments":arguments}})
}

/// Decode the actual tool text result, not stderr or the diagnostic envelope.
fn tool_result(output: Output) -> Value {
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    let text = response["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap()
}

/// List reports the abandoned entry, Accept opens recorded edits for MCP without saving, and
/// explicit Discard removes only recovery data. The saved archive is byte-identical throughout.
#[test]
fn list_accept_and_discard_preserve_saved_project_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("recovery");
    let path = temp.path().join("Saved.pc");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Saved"})).unwrap();
    let saved = session.snapshot().unwrap();
    let project = saved.id().to_string();
    let id = new_entry_id(&saved);
    let bytes = encode_packed_documents(encode_documents(saved).unwrap()).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let recorder = Arc::new(JournalRecorder::start(store.clone(), id.clone()).unwrap());
    session.observe_edits(Some(recorder.clone()));
    session.apply("project.rename", &json!({"name":"Only in recovery"})).unwrap();
    recorder.sync().unwrap();
    session.observe_edits(None);
    Arc::into_inner(recorder).unwrap().finish().unwrap();

    let listed = run(&store, &["recovery", "list", &project], None);
    assert!(listed.status.success());
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(listed["entries"][0]["id"], id);
    assert_eq!(listed["entries"][0]["project_id"], project);

    let inspection = tool_result(run(&store, &["recovery", "accept", &id], Some(call("inspect_project", json!({})))));
    assert_eq!(inspection["project"]["name"], "Only in recovery");
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(store.join(format!("{id}.pc")).is_file());

    let result = tool_result(run(&store, &["mcp", "--recovery"], Some(call("execute", json!({"command":"project.recover", "params":{"id":id}})))));
    assert_eq!(result["unsaved"], true);
    assert_eq!(result["partial"], false);
    assert_eq!(result["session"]["project"]["name"], "Only in recovery");
    assert!(run(&store, &["recovery", "discard", &id], None).status.success());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(!store.join(format!("{id}.pc")).exists());
    assert!(!store.join(format!("{id}.journal")).exists());
    assert!(!run(&store, &["recovery", "accept", &id], None).status.success());
}

/// Both MCP discovery tools expose the three recovery commands only in the opt-in session,
/// which reports the same edit scope as an ordinary headless session.
/// Pin the wire schemas independently of the storage constants and descriptor builder.
#[test]
fn recovery_catalog_exposes_exact_commands_only_when_opted_in() {
    let dir = tempfile::tempdir().unwrap();
    let ordinary = ["mcp"];
    let opt_in = ["mcp", "--recovery"];
    let list = |args: &[&str]| {
        let output = run(dir.path(), args, Some(call("list_commands", json!({}))));
        assert!(output.status.success());
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["result"]["structuredContent"]["command_api_version"], COMMAND_API_VERSION);
        assert_eq!(response["result"]["structuredContent"]["capabilities"], json!(CAPABILITIES));
        assert_eq!(response["result"]["structuredContent"]["scope"], "edit");
        tool_result(output)
    };
    let ordinary_catalog = list(&ordinary);
    let recovery_catalog = list(&opt_in);
    let ordinary_catalog = ordinary_catalog.as_array().unwrap();
    let recovery_catalog = recovery_catalog.as_array().unwrap();
    for (id, schema) in [
        (
            "project.recovery_list",
            json!({"type":"object", "properties":{"project_id":{"type":"string"}}, "required":[], "additionalProperties":false}),
        ),
        ("project.recover", json!({"type":"object", "properties":{"id":{"type":"string"}}, "required":["id"], "additionalProperties":false})),
        (
            "project.recovery_discard",
            json!({"type":"object", "properties":{"id":{"type":"string"}}, "required":["id"], "additionalProperties":false}),
        ),
    ] {
        assert!(ordinary_catalog.iter().all(|command| command["id"] != id), "{id} leaked into ordinary MCP");
        let mut matches = recovery_catalog.iter().filter(|command| command["id"] == id);
        let command = matches.next().unwrap();
        assert_eq!(command["params"], schema, "{id}");
        assert!(matches.next().is_none(), "duplicate recovery command: {id}");

        let describe = || call("describe_command", json!({"command":id}));
        let described = tool_result(run(dir.path(), &opt_in, Some(describe())));
        assert_eq!(&described, command, "{id}");

        let refused = run(dir.path(), &ordinary, Some(describe()));
        assert!(refused.status.success(), "{}", String::from_utf8_lossy(&refused.stderr));
        let refused: Value = serde_json::from_slice(&refused.stdout).unwrap();
        assert_eq!(refused["result"]["isError"], true, "{id}");
        assert_eq!(refused["result"]["content"][0]["text"], format!("unknown command `{id}`"));
    }
}

/// A compact recovery reports the revision without inspection. An already occupied
/// session refuses recovery before touching even a nonexistent entry.
#[test]
fn compact_recovery_omits_inspection_and_refuses_an_occupied_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Recovered only when empty"})).unwrap();
    let project = session.snapshot().unwrap();
    let id = new_entry_id(&project);
    drop(pcbcraft_storage::recovery::EditJournal::create(dir.path(), &id, encode_documents(project).unwrap()).unwrap());
    let args = ["mcp", "--recovery"];
    let recover =
        |id: &str| call("execute", json!({"command":"project.recover", "params":{"id":id}, "inspect":false, "version":COMMAND_API_VERSION}));
    let compact = tool_result(run(dir.path(), &args, Some(recover(&id))));
    let revision = compact["revision"].as_u64().unwrap();
    assert!(revision > 0);
    assert_eq!(compact, json!({"unsaved":true, "partial":false, "recovery_commands_replayed":0, "revision":revision}));

    let output = exchange(
        dir.path(),
        &args,
        [
            call("execute", json!({"command":"project.new", "params":{"name":"Keep this project"}, "inspect":false, "version":COMMAND_API_VERSION})),
            call("execute", json!({"command":"project.new", "params":{"name":"Wrong version"}, "version":COMMAND_API_VERSION + 1})),
            recover("missing-entry"),
            call("inspect_project", json!({})),
        ],
    );
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let replies = String::from_utf8(output.stdout).unwrap();
    let replies: Vec<Value> = replies.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(replies.len(), 4);
    assert!(replies[0]["result"]["isError"].is_null());
    assert_eq!(replies[1]["result"]["structuredContent"]["error"]["code"], "version_mismatch");
    assert_eq!(replies[2]["result"]["structuredContent"]["error"]["code"], "unavailable");
    assert_eq!(replies[2]["result"]["content"][0]["text"], "Recovery requires an empty session. Start a separate recovery session.");
    let inspected: Value = serde_json::from_str(replies[3]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(inspected["project"]["name"], "Keep this project");
    assert_eq!(pcbcraft_storage::recovery::offer::list(dir.path(), None).unwrap()[0].id, id);
}

/// Ordinary MCP cannot access recovery. Even the opt-in backend refuses a request with extra
/// parameters, rather than guessing which project or entry it should change.
#[test]
fn recovery_discovery_is_opt_in_and_arguments_are_checked() {
    for (args, params, code) in
        [(&["mcp"][..], json!({}), "unknown_command"), (&["mcp", "--recovery"][..], json!({"unknown":true}), "invalid_params")]
    {
        let dir = tempfile::tempdir().unwrap();
        let output = run(dir.path(), args, Some(call("execute", json!({"command":"project.recovery_list", "params":params}))));
        assert!(output.status.success());
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["result"]["isError"], true);
        assert_eq!(response["result"]["structuredContent"]["error"]["code"], code);
    }
}

/// The opt-in recovery session can edit, so it cannot also be read-only or serve a project.
#[test]
fn recovery_session_refuses_read_only_and_project_options() {
    let dir = tempfile::tempdir().unwrap();
    for args in
        [&["mcp", "--recovery", "--read-only"][..], &["mcp", "--read-only", "--recovery"][..], &["mcp", "--recovery", "--project", "x.pc"][..]]
    {
        let output = run(dir.path(), args, None);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&output.stderr).starts_with("Usage: pcbcraft-cli"), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
}

/// Unrecognized recovery subcommands fail with the CLI usage exit code before touching the store.
#[test]
fn recovery_usage_errors_exit_with_code_two() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["recovery"][..],
        &["recovery", "unknown"][..],
        &["recovery", "accept"][..],
        &["recovery", "discard"][..],
        &["recovery", "list", "one", "extra"][..],
    ] {
        let output = run(dir.path(), args, None);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&output.stderr).starts_with("Usage: pcbcraft-cli"), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
}
