//! Kill a native save process without dropping its staging files or lock handles first.

use super::*;
use pcbcraft_engine::{
    Session,
    persistence::encode_documents,
    sheets::{CREATE_SHEET, DELETE_SHEET},
};
use serde_json::json;

#[path = "../../../../../tests/support/save_kill.rs"]
mod save_kill;

const TEST: &str = "project_files::native::interruption_tests::interrupted_native_saves_reopen_at_every_checkpoint";
const REPLACEMENT: &str = "replacement.pc";

/// Create a small baseline and a wide transaction through ordinary commands. Each added
/// sheet contributes a payload, resolution and publication boundary; deleting a sheet also
/// exercises removal during recovery. The two snapshots retain one UUID.
fn projects() -> (Arc<Project>, Arc<Project>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Interruption fixture"})).unwrap();
    session.apply(CREATE_SHEET, &json!({"name":"Remove me","expected_revision":session.revision()})).unwrap();
    let old = session.snapshot().unwrap();
    let obsolete = old.sheets().find(|sheet| sheet.name == "Remove me").unwrap().target.id();
    session.apply(DELETE_SHEET, &json!({"sheet":obsolete,"expected_revision":session.revision()})).unwrap();
    for i in 0..33 {
        session.apply(CREATE_SHEET, &json!({"name":format!("Added {i:02}"),"expected_revision":session.revision()})).unwrap();
    }
    (old, session.snapshot().unwrap())
}

/// Replace an existing project through the app's ordinary native save path.
fn replace(path: &Path, after: Arc<Project>, hook: &mut impl FnMut(&str) -> Result<(), String>) -> Result<Outcome, String> {
    let baseline = load(path)?;
    save_target(after, Some(&baseline.snapshot), baseline.target, hook)
}

/// The child loads the same replacement snapshot as the parent without sharing live state.
/// An exact cut parks at the selected callback; a timed window parks at the following one.
fn child_save(path: &Path, cut: save_kill::Cut) -> ! {
    let replacement = path.parent().unwrap().parent().unwrap().join(REPLACEMENT);
    let after = load(&replacement).unwrap().snapshot;
    let mut index = 0;
    let result = replace(path, after, &mut |phase| {
        cut.reached(index, phase);
        index += 1;
        Ok(())
    });
    assert!(result.is_ok(), "child save returned an error: {:?}", result.err());
    panic!("child save finished without being killed at checkpoint {}", cut.index);
}

/// Trace a successful save, then kill one fresh process at every callback occurrence and at
/// seeded delays in selected intervals. The expected version is determined by the atomic
/// rename, not by a child exit code. Reopen twice to test completion and idempotence.
fn sweep(format: SaveFormat, before: &Arc<Project>, after: &Arc<Project>) -> usize {
    let name = if format == SaveFormat::Archive { "synthetic.pc" } else { "synthetic" };
    let root = tempfile::tempdir().unwrap();
    let replacement = root.path().join(REPLACEMENT);
    save_new(after.clone(), None, SaveFormat::Archive, replacement.clone()).unwrap();
    let after = load(&replacement).unwrap().snapshot;
    let probe = tempfile::tempdir_in(root.path()).unwrap();
    let path = probe.path().join(name);
    save_new(before.clone(), None, format, path.clone()).unwrap();
    let old = encode_documents(before.clone()).unwrap();
    let new = encode_documents(after.clone()).unwrap();
    assert_ne!(old, new, "the fixture must detect a no-op replacement");
    assert_eq!(encode_documents(load(&path).unwrap().snapshot).unwrap(), old);
    let mut trace = Vec::new();
    replace(&path, after, &mut |phase| {
        trace.push(phase.to_owned());
        Ok(())
    })
    .unwrap();
    assert_eq!(encode_documents(load(&path).unwrap().snapshot).unwrap(), new);
    let commit = if format == SaveFormat::Archive { "published" } else { "journal" };
    let boundary = trace.iter().position(|phase| phase == commit).unwrap();
    if format == SaveFormat::Folder {
        assert_eq!(trace.last().map(String::as_str), Some("completed"));
        assert!(trace.iter().any(|step| step.starts_with("published:sheets/")));
    } else {
        assert_eq!(trace, ["staged", "verified", "published"]);
    }

    let check = |index: usize, delay: Option<std::time::Duration>| {
        let case = tempfile::tempdir_in(root.path()).unwrap();
        let path = case.path().join(name);
        save_new(before.clone(), None, format, path.clone()).unwrap();
        let phase = &trace[index];
        save_kill::kill_at(TEST, &path, index, phase, delay);
        let read = || {
            let loaded = load(&path).unwrap_or_else(|error| panic!("cut {index} ({phase}, {delay:?}) could not reopen: {error}"));
            encode_documents(loaded.snapshot).unwrap()
        };
        let opened = read();
        let can_be_old = index < boundary;
        let can_be_new = index + usize::from(delay.is_some()) >= boundary;
        assert!(
            (can_be_old && opened == old) || (can_be_new && opened == new),
            "cut {index}: {phase} ({delay:?}) reopened neither permitted complete version"
        );
        assert_eq!(read(), opened, "cut {index}: {phase} ({delay:?}) changed on second open");
        if format == SaveFormat::Folder {
            assert!(!path.join(".pcbcraft-save").exists(), "cut {index}: {phase} ({delay:?})");
        }
    };
    for index in 0..trace.len() {
        check(index, None);
    }
    // Include the interval straddling the rename, plus intervals spread over both sides.
    let mut windows = vec![0, boundary - 1, trace.len() - 2];
    if format == SaveFormat::Folder {
        windows.extend([boundary / 2, (boundary + trace.len() - 2) / 2]);
    }
    windows.sort_unstable();
    windows.dedup();
    let mut seed = 0x51a7_0505;
    for index in windows {
        check(index, Some(save_kill::sample_delay(&mut seed)));
    }
    trace.len()
}

/// Replacing a folder or archive keeps a complete project at every tested cut. Require at
/// least 100 distinct callback occurrences without counting the additional timed windows.
#[test]
fn interrupted_native_saves_reopen_at_every_checkpoint() {
    if let Some((path, cut)) = save_kill::child() {
        child_save(&path, cut);
    }
    let (before, after) = projects();
    let archive = sweep(SaveFormat::Archive, &before, &after);
    let folder = sweep(SaveFormat::Folder, &before, &after);
    assert!(archive + folder >= 100, "only {archive} archive plus {folder} folder cuts");
}
