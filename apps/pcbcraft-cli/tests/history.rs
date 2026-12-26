//! Headless history commands, on the command line and over MCP, operate on the same saved-version
//! store as the desktop.
#![allow(clippy::unwrap_used)]

use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::Arc,
    time::SystemTime,
};

use pcbcraft_engine::{
    Session,
    persistence::{Documents, Encoding, decode_packed, encode_documents, encode_packed_documents},
};
use pcbcraft_storage::{
    conversion,
    history::{Previous, Retention, Store, unix_millis},
    in_place,
    recovery::DIR_VARIABLE,
};
use serde_json::{Value, json};

/// Give CLI and MCP children the same private store and default retention, regardless of the
/// user's settings. Leave the test process's environment alone so parallel tests cannot interfere.
fn history_command(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"));
    command.env(DIR_VARIABLE, root).env_remove("PCBCRAFT_HISTORY_VERSIONS").env_remove("PCBCRAFT_HISTORY_DAYS");
    command
}

fn cli(root: &Path, args: &[&str]) -> std::io::Result<Output> {
    history_command(root).args(args).output()
}

/// Exercise the history fixtures with and without a user's restrictive count and permissive age.
/// Run in separate processes rather than changing the environment of parallel tests.
#[test]
fn check_retention_environments() {
    for custom in [false, true] {
        let mut tests = Command::new(std::env::current_exe().unwrap());
        if custom {
            tests.env("PCBCRAFT_HISTORY_VERSIONS", "1").env("PCBCRAFT_HISTORY_DAYS", "365");
        } else {
            tests.env_remove("PCBCRAFT_HISTORY_VERSIONS").env_remove("PCBCRAFT_HISTORY_DAYS");
        }
        let output = tests.arg("mcp_").output().unwrap();
        let results = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && results.contains("4 passed"), "custom={custom}: {results}");
    }
}

/// List a real saved version, restore the exact archive, and export the same documents.
#[test]
fn lists_restores_and_exports_saved_version() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("recovery");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Saved version"})).unwrap();
    let project = session.snapshot().unwrap();
    let uuid = project.id().to_string();
    let documents = encode_documents(project).unwrap();
    let original = encode_packed_documents(documents.clone()).unwrap();
    let store = Store::new(&root, &uuid, Retention::new(20, 30).unwrap()).unwrap();
    store.record(Previous::Archive(&original), unix_millis(SystemTime::now())).unwrap();
    let listed = cli(&root, &["project.list_history", &uuid]).unwrap();
    assert!(listed.status.success(), "{:?}", listed.stderr);
    let listed: Vec<Value> = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["format"], "archive");
    let id = listed[0]["id"].as_str().unwrap();

    let restored = dir.path().join("restored.pc");
    let outfile = restored.to_str().unwrap();
    let args = ["project.restore_history", &uuid, id, outfile];
    assert!(cli(&root, &args).unwrap().status.success());
    assert_eq!(fs::read(&restored).unwrap(), original);
    assert!(!cli(&root, &args).unwrap().status.success());
    assert_eq!(fs::read(&restored).unwrap(), original);

    let exported = dir.path().join("exported");
    assert!(cli(&root, &["project.export_history", &uuid, id, exported.to_str().unwrap()]).unwrap().status.success());
    assert_eq!(pcbcraft_storage::load(&exported).unwrap(), documents);
}

/// Send `requests` to one headless MCP session over stdio, with the store at `root` and the default
/// retention, and return each tool result.
fn mcp(root: &Path, args: &[&str], requests: &[(&str, Value)]) -> Vec<Value> {
    let mut child = history_command(root)
        .env_remove(pcbcraft_mcp::TIMING_ENV)
        .arg("mcp")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for (name, arguments) in requests {
        writeln!(input, "{}", json!({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{"name":name, "arguments":arguments}})).unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let replies: Vec<Value> =
        String::from_utf8(output.stdout).unwrap().lines().map(|line| serde_json::from_str::<Value>(line).unwrap()["result"].clone()).collect();
    assert_eq!(replies.len(), requests.len());
    replies
}

/// One `execute` request, without the project inspection that edits add to their reply.
fn execute(command: &str, params: Value) -> (&'static str, Value) {
    ("execute", json!({"command": command, "params": params, "inspect": false}))
}

/// The JSON a successful tool result carries.
fn reply(result: &Value) -> Value {
    assert_ne!(result["isError"], true, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

/// Every file under `root` with its bytes.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }
    found
}

/// The documents of the project folder or `.pc` archive at `path`.
fn documents(path: &Path) -> Documents {
    if path.is_file() { decode_packed(&fs::read(path).unwrap()).unwrap().documents } else { pcbcraft_storage::load(path).unwrap() }
}

/// A project saved three times at one path, with the two replaced saves in a private store.
struct Saved {
    _dir: tempfile::TempDir,
    dir: PathBuf,
    /// The recovery root that holds the store.
    root: PathBuf,
    path: PathBuf,
    uuid: String,
    /// The documents of the first save.
    first: Documents,
    /// The archive bytes of the first save, for an archive project.
    first_bytes: Option<Vec<u8>>,
}

impl Saved {
    /// Save "First", "Second" and "Third" at a new path and record each replaced save, as the
    /// desktop's Save does.
    fn new(encoding: Encoding) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = fs::canonicalize(temp.path()).unwrap();
        let root = dir.join("recovery");
        let path = dir.join(if encoding == Encoding::Zip { "board.pc" } else { "board" });
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"First"})).unwrap();
        let project = session.snapshot().unwrap();
        let uuid = project.id().to_string();
        conversion::create(project, &path, encoding).unwrap();
        let first = documents(&path);
        let first_bytes = path.is_file().then(|| fs::read(&path).unwrap());
        let store = Store::new(&root, &uuid, Retention::new(20, 30).unwrap()).unwrap();
        let now = unix_millis(SystemTime::now());
        for (name, saved_until) in [("Second", now - 2_000), ("Third", now - 1_000)] {
            let bytes = path.is_file().then(|| fs::read(&path).unwrap());
            let replaced = documents(&path);
            let (opened, baseline) = in_place::open(&path).unwrap();
            let mut session = Session::default();
            session.open_snapshot(Arc::clone(&opened));
            session.apply("project.rename", &json!({"name":name})).unwrap();
            assert!(baseline.save(session.snapshot().unwrap(), Some(&opened), &mut |_| Ok(())).is_ok());
            let previous = bytes.as_deref().map_or(Previous::Folder(&replaced), Previous::Archive);
            store.record(previous, saved_until).unwrap();
        }
        Self { _dir: temp, dir, root, path, uuid, first, first_bytes }
    }

    /// Run `requests` in an edit session started with the project.
    fn session(&self, requests: &[(&str, Value)]) -> Vec<Value> {
        mcp(&self.root, &["--project", self.path.to_str().unwrap()], requests)
    }

    /// What `project.list_history` lists on the command line.
    fn command_line_list(&self) -> Value {
        let listed = cli(&self.root, &["project.list_history", &self.uuid]).unwrap();
        assert!(listed.status.success(), "{:?}", listed.stderr);
        serde_json::from_slice(&listed.stdout).unwrap()
    }

    /// The ID of the oldest version, the first save.
    fn first_id(&self) -> String {
        self.command_line_list()[1]["id"].as_str().unwrap().to_owned()
    }
}

/// A headless session lists the two replaced saves of a folder and an archive project with the
/// command line's IDs, newest first, and restores the first save as a separate project. The
/// session keeps its unsaved edit, revision and Undo, and no saved file changes.
#[test]
fn mcp_lists_and_restores_replaced_saves() {
    for (encoding, format) in [(Encoding::Json, "folder"), (Encoding::Zip, "archive")] {
        let saved = Saved::new(encoding);
        let listed = saved.command_line_list();
        assert_eq!(listed.as_array().unwrap().len(), 2);
        assert!(listed[0]["saved_until"].as_u64() > listed[1]["saved_until"].as_u64(), "{listed}");
        // The copies and the lock files that saving a folder leaves beside it go here.
        let copies = saved.dir.join("copies");
        fs::create_dir(&copies).unwrap();
        let copy = copies.join(if encoding == Encoding::Zip { "copy.pc" } else { "copy" });
        let kept = copies.join("kept");
        let before = files(&saved.dir);
        let replies = saved.session(&[
            execute("project.rename", json!({"name":"Unsaved edit"})),
            execute("file.local_versions", json!({})),
            execute("file.restore_local_version", json!({"id":saved.first_id(), "destination":copy})),
            execute("file.save_as", json!({"path":kept, "format":"folder"})),
            execute("edit.undo", json!({})),
        ]);
        assert_eq!(reply(&replies[1]), json!({"versions": listed}));
        assert_eq!(listed[1]["format"], format);
        let revision = &reply(&replies[0])["revision"];
        assert!(revision.is_u64(), "{}", replies[0]);
        assert_eq!(reply(&replies[2]), json!({"id":saved.first_id(), "path":copy, "format":format, "revision":revision}));
        assert_eq!(&reply(&replies[3])["revision"], revision);
        assert_eq!(pcbcraft_storage::open(&kept).unwrap().name, "Unsaved edit");
        reply(&replies[4]);

        assert_eq!(documents(&copy), saved.first);
        assert_eq!(copy.is_file().then(|| fs::read(&copy).unwrap()), saved.first_bytes);
        assert_eq!(pcbcraft_storage::open(&copy).unwrap().name, "First");
        let mut after = files(&saved.dir);
        after.retain(|path, _| !path.starts_with(&copies));
        assert_eq!(after, before);
    }
}

/// `as_folder` exports an archive version as a project folder that opens with the same content.
#[test]
fn mcp_exports_an_archive_version_as_a_folder() {
    let saved = Saved::new(Encoding::Zip);
    let exported = saved.dir.join("exported");
    let params = json!({"id":saved.first_id(), "destination":exported, "as_folder":true});
    let replies = saved.session(&[execute("file.restore_local_version", params)]);
    assert_eq!(reply(&replies[0])["format"], "folder");
    assert_eq!(pcbcraft_storage::load(&exported).unwrap(), saved.first);
    assert_eq!(pcbcraft_storage::open(&exported).unwrap().name, "First");
}

/// Every refusal has its code and a reason, and writes nothing: a taken destination, one inside a
/// project or the store, a relative path, a folder that is not there, wrong parameters, an unknown
/// or expired version, a busy store, and a session without the project file.
#[test]
fn mcp_refusals_write_nothing() {
    let saved = Saved::new(Encoding::Json);
    let id = saved.first_id();
    let store = Store::new(&saved.root, &saved.uuid, Retention::new(20, 365).unwrap()).unwrap();
    store.record(Previous::Folder(&saved.first), unix_millis(SystemTime::now()) - 40 * 24 * 60 * 60 * 1_000).unwrap();
    let expired = store.list().unwrap().pop().unwrap().id;
    let taken = saved.dir.join("taken.pc");
    fs::write(&taken, "keep").unwrap();
    let copy = saved.dir.join("copy");
    let before = files(&saved.dir);
    let restore = |id: &str, destination: &Path| execute("file.restore_local_version", json!({"id":id, "destination":destination}));
    let check = |replies: &[Value], expected: &[(&str, &str)]| {
        assert_eq!(replies.len(), expected.len());
        for (result, (code, reason)) in replies.iter().zip(expected) {
            assert_eq!(result["isError"], true, "{result}");
            let error = &result["structuredContent"]["error"];
            assert_eq!(error["code"], *code, "{result}");
            assert!(error["message"].as_str().unwrap().contains(reason), "expected {reason}: {result}");
        }
        assert_eq!(files(&saved.dir), before);
        assert!(!copy.exists());
    };

    let replies = saved.session(&[
        restore(&id, &taken),
        restore(&id, &saved.path),
        restore(&id, &saved.path.join("inside")),
        restore(&id, &saved.root.join("history").join("inside")),
        restore(&id, Path::new("relative-copy")),
        restore(&id, &saved.dir.join("missing").join("copy")),
        restore(&"0".repeat(64), &copy),
        restore(&expired, &copy),
        restore("latest", &copy),
        execute("file.restore_local_version", json!({"id":id})),
        execute("file.restore_local_version", json!({"id":id, "destination":copy, "as_folder":"yes"})),
        execute("file.restore_local_version", json!({"id":id, "destination":copy, "format":"folder"})),
        execute("file.local_versions", json!({"limit":1})),
    ]);
    check(
        &replies,
        &[
            ("invalid_params", "already exists"),
            ("invalid_params", "already exists"),
            ("invalid_params", "outside existing project folders"),
            ("invalid_params", "outside the local history store"),
            ("invalid_params", "`destination` must be an absolute path"),
            ("unavailable", "could not open the folder"),
            ("unavailable", "unknown or has expired"),
            ("unavailable", "unknown or has expired"),
            ("invalid_params", "`id` must be a version ID"),
            ("invalid_params", "`destination` must be an absolute path"),
            ("invalid_params", "`as_folder` must be true or false"),
            ("invalid_params", "no parameter `format`"),
            ("invalid_params", "no parameter `limit`"),
        ],
    );

    let lock = fs::File::open(saved.root.join("history").join(&saved.uuid).join(".lock")).unwrap();
    lock.lock().unwrap();
    let busy = saved.session(&[restore(&id, &copy)]);
    // Windows cannot read a locked file, so compare the files after unlocking.
    lock.unlock().unwrap();
    check(&busy, &[("unavailable", "busy")]);

    let list = || execute("file.local_versions", json!({}));
    check(&mcp(&saved.root, &[], &[list(), restore(&id, &copy)]), &[("unavailable", "No project is open"), ("unavailable", "No project is open")]);
    let new = || execute("project.new", json!({"name":"Another"}));
    let replies = mcp(&saved.root, &[], &[new(), list(), restore(&id, &copy)]);
    check(&replies[1..], &[("unavailable", "without a project file"), ("unavailable", "without a project file")]);
    let replies = saved.session(&[new(), list(), restore(&id, &copy)]);
    check(&replies[1..], &[("unavailable", "not the one this session opened"), ("unavailable", "not the one this session opened")]);
}

/// Discovery lists both commands. A read-only session marks them as not allowed and refuses them
/// as out of scope without writing.
#[test]
fn mcp_read_only_sessions_refuse_local_versions() {
    let saved = Saved::new(Encoding::Json);
    let copy = saved.dir.join("copy");
    let before = files(&saved.dir);
    let ids = ["file.local_versions", "file.restore_local_version"];
    let requests = [
        ("describe_commands", json!({"commands": ids})),
        execute("file.local_versions", json!({})),
        execute("file.restore_local_version", json!({"id":saved.first_id(), "destination":copy})),
    ];
    let editable = reply(&saved.session(&requests[..1])[0]);
    let replies = mcp(&saved.root, &["--read-only", "--project", saved.path.to_str().unwrap()], &requests);
    let read_only = reply(&replies[0]);
    for (index, id) in ids.iter().enumerate() {
        assert_eq!(editable[index]["id"], *id);
        assert!(editable[index].get("allowed").is_none(), "{editable}");
        assert_eq!(read_only[index]["id"], *id);
        assert_eq!(read_only[index]["allowed"], false);
        assert_eq!(replies[index + 1]["structuredContent"]["error"]["code"], "out_of_scope", "{}", replies[index + 1]);
    }
    assert_eq!(files(&saved.dir), before);
}
