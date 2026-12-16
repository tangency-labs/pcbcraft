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

    h.get_by_label_contains("First layout (v1)").click();
    h.run();
    assert_eq!(h.state().inspect_versions()["selected"], json!(commits[0]));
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
/// without a saved location has no versions, and closing the project closes the dialog.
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
    assert!(!h.state().can_show_versions());
    assert!(run(&mut h, "file.versions", &json!({})).unwrap_err().contains("Save the project first"));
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
    let edit = Edit { path, listing: None, listed: None, selected: None, restoring: Some(restoring), error: None };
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
