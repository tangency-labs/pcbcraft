//! Version History over a project in a real repository.
use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use pcbcraft_engine::{PLACE_RESISTOR, Session, persistence::encode_documents};
use std::path::Path;

type App = Harness<'static, PcbApp>;

/// Run Git in `folder` as a fixed author, whatever the machine's settings are. A repository
/// named by the environment, as in a Git hook, is never touched.
fn git(folder: &Path, arguments: &[&str]) -> String {
    let mut command = std::process::Command::new("git");
    for name in pcbcraft_storage::versions::REDIRECTING_ENVIRONMENT {
        command.env_remove(name);
    }
    let output = command
        .current_dir(folder)
        .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "commit.gpgSign=false", "-c", "core.hooksPath="])
        .args(["-c", "core.autocrlf=false"])
        .args(arguments)
        .output()
        .unwrap();
    assert!(output.status.success(), "{arguments:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn place(session: &mut Session, x_nm: i64) {
    session.apply(PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()})).unwrap();
}

/// An app with a project open that has two commits: one part, tagged `v1`, then two parts.
fn opened() -> (App, tempfile::TempDir, [String; 2]) {
    let folder = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(folder.path()).unwrap().join("board");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Board"})).unwrap();
    git(folder.path(), &["init", "-q"]);
    let mut saved = None;
    let commits = [(0, "First layout"), (10_160_000, "Second part")].map(|(x_nm, message)| {
        place(&mut session, x_nm);
        let documents = encode_documents(session.snapshot().unwrap()).unwrap();
        pcbcraft_storage::save(&root, saved.as_ref(), &documents, &mut |_| Ok(())).unwrap();
        saved = Some(documents);
        git(folder.path(), &["add", "-A"]);
        git(folder.path(), &["commit", "-q", "-m", message]);
        git(folder.path(), &["rev-parse", "HEAD"])
    });
    git(folder.path(), &["tag", "v1", &commits[0]]);
    let mut h = crate::tests::harness();
    h.state_mut().automation.observing = true;
    let revision = h.state().session.revision();
    h.state_mut().files.open_path_for_test(&root.join("project.json"), revision);
    for _ in 0..500 {
        h.step();
        if !h.state().files.busy() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(parts(&h), 2);
    (h, folder, commits)
}

fn parts(h: &App) -> usize {
    h.state().session.project().map_or(0, |project| project.symbols().len())
}

fn run(h: &mut App, command: &str, params: &Value) -> Result<(), String> {
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, command, params)
}

/// Paint frames, as a visible window does, until no worker is left, and return what live clients read.
fn settle(h: &mut App) -> Value {
    for _ in 0..1000 {
        h.step();
        let state = h.state().inspect_versions();
        if state["busy"] != true {
            h.run();
            return state;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the repository was not read");
}

/// The list shows each commit with its tags. Restoring one replaces the content, unsaved edits
/// included, and one Undo brings that back. The files stay as they are until the next save.
#[test]
fn a_version_is_chosen_and_restored() {
    let (mut h, folder, commits) = opened();
    place(&mut h.state_mut().session, 20_320_000);
    run(&mut h, "file.versions", &json!({})).unwrap();
    let state = settle(&mut h);
    assert_eq!(state["error"], Value::Null, "{state}");
    let listed: Vec<_> = state["versions"].as_array().unwrap().iter().map(|version| version["commit"].as_str().unwrap()).collect();
    assert_eq!(listed, [commits[1].as_str(), commits[0].as_str()]);
    assert_eq!(state["versions"][1]["tags"], json!(["v1"]));

    assert_eq!(state["tab"], "local", "Local History is the first tab");
    h.get_by_label("Git History").click();
    h.run();
    assert_eq!(h.state().inspect_versions()["tab"], "git");
    h.get_by_label_contains("First layout (v1)").click();
    h.run();
    assert_eq!(h.state().inspect_versions()["selected"], json!(commits[0]));
    h.get_by_label_contains("Undo brings the current content back");
    h.get_by_label("Restore").click();
    h.run_steps(2);
    assert_eq!(settle(&mut h), Value::Null, "the dialog closes after the restore");
    assert_eq!(parts(&h), 1);
    assert!(h.state().file_notice.as_deref().unwrap().starts_with("Restored First layout (v1), "));
    assert!(h.state().files.dirty(&h.state().session));
    assert_eq!(git(folder.path(), &["status", "--porcelain"]), "");

    h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(parts(&h), 3, "the unsaved edit is back too");
}

/// A live client restores by commit ID without the list. A version that is already open changes
/// nothing, and one that is not there leaves the reason in the dialog. Each restore reports its
/// end under the ID it started with.
#[test]
fn a_live_client_restores_by_commit() {
    let (mut h, _folder, commits) = opened();
    let revision = h.state().session.revision();
    for (commit, reason) in [(commits[1].as_str(), "already has the content"), (&"0".repeat(40), "Git could not read"), ("main", "full commit ID")] {
        run(&mut h, "file.restore_version", &json!({ "commit": commit })).unwrap();
        let id = h.state().inspect_version_restores()["operation"]["id"].clone();
        let state = settle(&mut h);
        assert!(state["error"].as_str().unwrap().contains(reason), "{state}");
        let ended = h.state().inspect_version_restores();
        assert_eq!((&ended["last"]["id"], &ended["last"]["status"], &ended["last"]["error"]), (&id, &json!("failed"), &state["error"]));
        assert_eq!(h.state().session.revision(), revision);
        h.state_mut().dialog = Dialog::None;
    }
    run(&mut h, "file.restore_version", &json!({"commit":commits[0]})).unwrap();
    assert_eq!(settle(&mut h), Value::Null);
    assert_eq!(parts(&h), 1);
    let ended = h.state().inspect_version_restores();
    assert_eq!((&ended["operation"], &ended["last"]["id"], &ended["last"]["status"]), (&Value::Null, &json!(4), &json!("done")), "{ended}");
    assert_eq!((&ended["last"]["commit"], &ended["last"]["revision"]), (&json!(commits[0]), &json!(h.state().session.revision())));
}

/// A restore whose dialog closes before the version is read ends as cancelled, and its late
/// result changes nothing.
#[test]
fn a_closed_dialog_cancels_its_restore() {
    let (mut h, _folder, commits) = opened();
    let revision = h.state().session.revision();
    run(&mut h, "file.restore_version", &json!({"commit":commits[0]})).unwrap();
    let started = h.state().inspect_version_restores();
    assert_eq!((&started["operation"]["id"], &started["operation"]["commit"]), (&json!(1), &json!(commits[0])));
    h.state_mut().dialog = Dialog::None;
    h.step();
    let ended = h.state().inspect_version_restores();
    assert_eq!((&ended["operation"], &ended["last"]["id"], &ended["last"]["status"]), (&Value::Null, &json!(1), &json!("cancelled")), "{ended}");
    for _ in 0..20 {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!((parts(&h), h.state().session.revision()), (2, revision));
}

/// An edit while the version is read refuses the restore, so no edit is lost unseen. A project
/// without a saved location has no Git versions, and closing the project closes the dialog.
#[test]
fn a_restore_never_replaces_a_later_edit() {
    let (mut h, _folder, commits) = opened();
    run(&mut h, "file.restore_version", &json!({"commit":commits[0]})).unwrap();
    place(&mut h.state_mut().session, 20_320_000);
    let state = settle(&mut h);
    assert!(state["error"].as_str().unwrap().contains("project changed"), "{state}");
    assert_eq!(parts(&h), 3);

    h.state_mut().session.apply("project.new", &json!({})).unwrap();
    settle(&mut h);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(run(&mut h, "file.restore_version", &json!({"commit":commits[0]})).unwrap_err().contains("Save the project first"));
    run(&mut h, "file.versions", &json!({})).unwrap();
    assert!(settle(&mut h)["error"].as_str().unwrap().contains("Save the project first"));
}

/// Workers that a closed dialog leaves behind are limited, so a repository on a stalled disk
/// cannot collect them. A slot is free again as soon as one ends.
#[test]
fn left_behind_workers_are_limited() {
    let ctx = egui::Context::default();
    let workers = Workers::default();
    let stalled: Vec<_> = (0..MAX_WORKERS)
        .map(|_| {
            let (release, wait) = mpsc::channel::<()>();
            let pending = Pending::start(&workers, &ctx, move || wait.recv().map_err(|error| error.to_string())).unwrap();
            drop(pending);
            release
        })
        .collect();
    assert!(Pending::start(&workers, &ctx, || Ok(())).unwrap_err().contains("still being read"));
    for release in stalled {
        release.send(()).unwrap();
    }
    for _ in 0..500 {
        if workers.running() == 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(Pending::start(&workers, &ctx, || Ok(())).is_ok());
}

/// A restore refused for want of workers leaves the open dialog and the restore it runs alone:
/// that restore still ends on its own and is not cancelled.
#[test]
fn a_refused_restore_keeps_the_running_one() {
    let (mut h, _folder, commits) = opened();
    let ctx = h.ctx.clone();
    let stalled = |h: &App| {
        let (release, wait) = mpsc::channel::<()>();
        let pending = Pending::start(&h.state().version_workers, &ctx, move || {
            wait.recv().map_err(|error| error.to_string())?;
            Err::<PreparedRestore, _>("Released.".to_owned())
        })
        .unwrap();
        (release, pending)
    };
    let (release, prepared) = stalled(&h);
    let path = h.state().versions_source().unwrap();
    let restoring = Restoring { id: 1, commit: commits[0].clone(), prepared };
    let project = h.state().session.project().unwrap().id();
    let edit = Edit {
        tab: Tab::Git,
        project,
        path: Some(path),
        listing: None,
        listed: None,
        selected: None,
        restoring: Some(restoring),
        error: None,
        local: Local::default(),
    };
    h.state_mut().dialog = Dialog::Versions(Box::new(edit));
    h.state_mut().version_restores.begin(1, &commits[0]);
    let others: Vec<_> = (0..2).map(|_| stalled(&h)).collect();

    let error = run(&mut h, "file.restore_version", &json!({"commit":commits[1]})).unwrap_err();
    assert!(error.contains("still being read"), "{error}");
    h.step();
    assert_eq!(h.state().inspect_versions()["restoring"], json!(commits[0]));
    assert_eq!(h.state().inspect_version_restores()["operation"]["id"], json!(1));

    release.send(()).unwrap();
    let state = settle(&mut h);
    assert_eq!(state["error"], json!("Released."));
    let ended = h.state().inspect_version_restores();
    assert_eq!((&ended["last"]["id"], &ended["last"]["status"]), (&json!(1), &json!("failed")), "{ended}");
    for (release, _) in others {
        release.send(()).unwrap();
    }
}

/// Keep the open project's current content as a saved version in the history store at `root`,
/// replaced at `saved_until`, as a Save does, and return its ID.
fn record(root: &Path, h: &App, saved_until: u64) -> String {
    let project = h.state().session.snapshot().unwrap();
    let retention = pcbcraft_storage::history::Retention::new(20, 30).unwrap();
    let store = Store::new(root, &project.id().to_string(), retention).unwrap();
    let documents = encode_documents(project).unwrap();
    store.record(pcbcraft_storage::history::Previous::Folder(&documents), saved_until).unwrap();
    store.list().unwrap().into_iter().find(|entry| entry.saved_until == saved_until).unwrap().id
}

/// Read the app's Local History from a private folder for the rest of this test.
fn private_history() -> tempfile::TempDir {
    let history = tempfile::tempdir().unwrap();
    LOCAL_ROOT.with_borrow_mut(|root| *root = Some(history.path().to_owned()));
    history
}

fn minutes_ago(minutes: u64) -> u64 {
    pcbcraft_storage::history::unix_millis(std::time::SystemTime::now()) - minutes * 60_000
}

/// Paint frames until neither tab has a worker left, and return what live clients read.
fn settle_local(h: &mut App) -> Value {
    for _ in 0..1000 {
        h.step();
        let state = h.state().inspect_versions();
        if state["busy"] != true && state["local"]["busy"] != true {
            h.run();
            return state;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the local history was not read");
}

/// Whether the live target `name` is published, and if so whether it is enabled.
fn target(h: &App, name: &str) -> Option<bool> {
    pcbcraft_chrome::automation::targets(&h.ctx).into_iter().find(|target| target.name == name).map(|target| target.enabled)
}

/// Version History opens on Local History, which lists the saved versions of a project that
/// is neither saved in a folder nor in a Git repository, newest first. The Git tab explains why
/// it has no list, and switching tabs back and forth keeps both. The tabs and each version are
/// live targets. Without a folder to write beside, Restore as Copy is off and says why; a live
/// client still writes a copy where it says, and the open project stays as it is.
#[test]
fn local_history_needs_no_git() {
    let history = private_history();
    let mut h = crate::tests::harness();
    h.state_mut().automation.observing = true;
    h.state_mut().session.apply("project.new", &json!({"name":"Board"})).unwrap();
    place(&mut h.state_mut().session, 0);
    let older = record(history.path(), &h, minutes_ago(180));
    place(&mut h.state_mut().session, 10_160_000);
    let newer = record(history.path(), &h, minutes_ago(5));
    assert!(h.state().can_show_versions(), "an unsaved project has its Local History");

    run(&mut h, "file.versions", &json!({})).unwrap();
    let state = settle_local(&mut h);
    assert_eq!(state["tab"], "local");
    assert_eq!(state["local"]["error"], Value::Null, "{state}");
    let listed: Vec<_> = state["local"]["versions"].as_array().unwrap().iter().map(|version| version["id"].as_str().unwrap()).collect();
    assert_eq!(listed, [newer.as_str(), older.as_str()]);
    assert_eq!(state["local"]["versions"][0]["copy_to"], Value::Null);
    assert!(state["error"].as_str().unwrap().contains("Save the project first"), "{state}");
    h.get_by_label_contains("replaced 3 h ago");
    for name in ["versions:tab:local", "versions:tab:git", format!("versions:local:{newer}").as_str(), format!("versions:local:{older}").as_str()] {
        assert_eq!(target(&h, name), Some(true), "{name}");
    }
    assert_eq!(target(&h, RESTORE_COPY), Some(false), "nothing is chosen yet");

    h.get_by_label_contains("replaced 5 min ago").click();
    h.run();
    assert_eq!(h.state().inspect_versions()["local"]["selected"], json!(newer));
    h.get_by_label(COPY_NEEDS_FOLDER);
    assert_eq!(target(&h, RESTORE_COPY), Some(false), "there is no folder to write the copy in");

    h.get_by_label("Git History").click();
    h.run();
    assert_eq!(h.state().inspect_versions()["tab"], "git");
    h.get_by_label_contains("Save the project first. Its versions come from the Git repository");
    assert_eq!(target(&h, &format!("versions:local:{newer}")), None);
    h.get_by_label("Local History").click();
    h.run();
    assert_eq!(h.state().inspect_versions()["tab"], "local");
    assert_eq!(h.state().inspect_versions()["local"]["selected"], json!(newer), "the choice survives the tab switch");

    let revision = h.state().session.revision();
    let destination = tempfile::tempdir().unwrap();
    let copy = std::fs::canonicalize(destination.path()).unwrap().join("older");
    run(&mut h, "file.restore_local_version", &json!({"id": older, "destination": copy})).unwrap();
    let state = settle_local(&mut h);
    assert_eq!((&state["local"]["copied"], &state["local"]["error"]), (&json!(copy), &Value::Null), "{state}");
    assert!(copy.join("project.json").is_file());
    assert_eq!((parts(&h), h.state().session.revision()), (2, revision), "the open project is not changed");
    let again = run(&mut h, "file.restore_local_version", &json!({"id": older, "destination": copy}));
    assert!(again.is_ok());
    let state = settle_local(&mut h);
    assert!(state["local"]["error"].as_str().unwrap().contains("unused destination"), "{state}");
}

/// A live client writes an archive version in its stored format unless it asks for a folder with
/// `as_folder`. Both copies hold the same documents, and the open project stays as it is.
#[test]
fn a_live_client_exports_an_archive_version_as_a_folder() {
    let history = private_history();
    let mut h = crate::tests::harness();
    h.state_mut().session.apply("project.new", &json!({"name":"Board"})).unwrap();
    let project = h.state().session.snapshot().unwrap();
    let retention = pcbcraft_storage::history::Retention::new(20, 30).unwrap();
    let store = Store::new(history.path(), &project.id().to_string(), retention).unwrap();
    let documents = encode_documents(project).unwrap();
    let archive = pcbcraft_engine::persistence::encode_packed_documents(documents.clone()).unwrap();
    store.record(pcbcraft_storage::history::Previous::Archive(&archive), minutes_ago(1)).unwrap();
    let id = store.list().unwrap().remove(0).id;
    let revision = h.state().session.revision();
    let destination = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(destination.path()).unwrap();

    let (stored, unset, folder) = (root.join("stored.pc"), root.join("unset.pc"), root.join("folder"));
    for (copy, params) in [
        (&stored, json!({"id": id, "destination": stored})),
        (&unset, json!({"id": id, "destination": unset, "as_folder": false})),
        (&folder, json!({"id": id, "destination": folder, "as_folder": true})),
    ] {
        run(&mut h, "file.restore_local_version", &params).unwrap();
        let state = settle_local(&mut h);
        assert_eq!((&state["local"]["copied"], &state["local"]["error"]), (&json!(copy), &Value::Null), "{state}");
    }
    assert_eq!(std::fs::read(&stored).unwrap(), archive);
    assert_eq!(std::fs::read(&unset).unwrap(), archive);
    assert_eq!(pcbcraft_storage::load(&folder).unwrap(), documents);
    assert_eq!(h.state().session.revision(), revision);
}

/// Restore as Copy names where the copy goes before it is pressed: beside the saved project,
/// named after it and the version. It writes a separate project there and leaves the open
/// project alone; a second copy of the same version gets the next free name.
#[test]
fn a_local_version_is_restored_as_a_copy() {
    let history = private_history();
    let (mut h, folder, _commits) = opened();
    let id = record(history.path(), &h, minutes_ago(1));
    run(&mut h, "file.versions", &json!({})).unwrap();
    let state = settle_local(&mut h);
    // The editor uses the equivalent plain Windows path for the saved project and its siblings.
    let parent = pcbcraft_storage::plain_path_if_equivalent(std::fs::canonicalize(folder.path()).unwrap());
    let expected = parent.join(format!("board (earlier version {})", &id[..8]));
    assert_eq!(state["local"]["versions"][0]["copy_to"], json!(expected), "{state}");
    assert_eq!(target(&h, RESTORE_COPY), Some(false));

    h.get_by_label_contains("replaced 1 min ago").click();
    h.run();
    h.get_by_label_contains(&format!("as a separate project at {}. The open project is not changed.", expected.display()));
    assert_eq!(target(&h, RESTORE_COPY), Some(true));
    let revision = h.state().session.revision();
    h.get_by_label("Restore as Copy").click();
    h.run();
    let state = settle_local(&mut h);
    assert_eq!(state["local"]["copied"], json!(expected), "{state}");
    assert!(expected.join("project.json").is_file());
    assert!(h.state().file_notice.as_deref().unwrap().contains("The open project is unchanged"));
    assert!(matches!(h.state().dialog, Dialog::Versions(_)), "the dialog stays open after a copy");
    assert_eq!((parts(&h), h.state().session.revision()), (2, revision));

    h.get_by_label("Restore as Copy").click();
    h.run();
    let state = settle_local(&mut h);
    let second = parent.join(format!("board (earlier version {}) 2", &id[..8]));
    assert_eq!(state["local"]["copied"], json!(second), "{state}");
}

/// The default copy is named after a folder or archive project, takes the stored version's
/// form, and the next free number when its name is taken.
#[test]
fn copies_are_named_after_the_project_and_version() {
    let entry = |format| Entry { id: "0123456789abcdef".repeat(4), saved_until: 0, format };
    let folder = Path::new("/work/my.board");
    assert_eq!(copy_destination(folder, &entry("folder")).unwrap(), Path::new("/work/my.board (earlier version 01234567)"));
    let archive = Path::new("/work/Board.PC");
    assert_eq!(copy_destination(archive, &entry("archive")).unwrap(), Path::new("/work/Board (earlier version 01234567).pc"));
    let taken = tempfile::tempdir().unwrap();
    let first = taken.path().join("Board (earlier version 01234567).pc");
    std::fs::write(&first, b"").unwrap();
    assert_eq!(unused(&first).unwrap(), taken.path().join("Board (earlier version 01234567) 2.pc"));
    assert_eq!(age(0, 59_000), "less than a minute ago");
    assert_eq!(age(0, 2 * 86_400_000), "2 d ago");
}
