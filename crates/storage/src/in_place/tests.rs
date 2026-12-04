//! The shared in-place save core: zero diff for an unchanged save, one-record diffs for an edit,
//! and refusal when the project changed on disk since it was opened.

use super::*;
use pcbcraft_engine::{
    MOVE_SYMBOL, Session,
    persistence::{decode, prepare_opened},
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const FIXTURE: &[u8] = include_bytes!("../../../app/tests/fixtures/two-resistors.pc");

/// Every file under `root` (or `root` itself when it is a file) with its bytes.
fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    if root.is_file() {
        found.insert(root.to_owned(), fs::read(root).unwrap());
        return found;
    }
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(tree(&path));
        } else {
            found.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
    found
}

/// Publish the two-resistor fixture as a new current-format folder or archive at `path` and
/// open it as the desktop and the CLI do.
fn published(path: &Path, encoding: Encoding) -> (Arc<Project>, Baseline) {
    let project = prepare_opened(decode(FIXTURE).unwrap()).unwrap();
    create(project, None, path.to_owned(), encoding, false).unwrap();
    open(path).unwrap()
}

/// `snapshot` with symbol-2 moved by one grid step, through the shared command set.
fn moved(snapshot: &Arc<Project>, x_nm: i64) -> Arc<Project> {
    let mut session = Session::default();
    session.open_snapshot(snapshot.clone());
    let params = json!({"symbol": "symbol-2", "x_nm": x_nm, "y_nm": 0, "expected_revision": session.revision()});
    session.apply(MOVE_SYMBOL, &params).unwrap();
    session.snapshot().unwrap()
}

/// Saving an opened folder or archive without edits stages nothing and leaves every byte as it was.
#[test]
fn unchanged_save_writes_nothing() {
    for encoding in [Encoding::Json, Encoding::Zip] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(if encoding == Encoding::Json { "project" } else { "project.pc" });
        let (snapshot, baseline) = published(&path, encoding);
        assert!(!baseline.needs_upgrade(), "{encoding:?}");
        let before = tree(&path);
        let (saved, next) = baseline.save(snapshot.clone(), Some(&snapshot), &mut |_| Err("an unchanged save must not stage".to_owned())).unwrap();
        assert!(Arc::ptr_eq(&saved, &snapshot), "{encoding:?}");
        assert_eq!(next.documents(), baseline.documents());
        assert_eq!(tree(&path), before, "{encoding:?}");
    }
}

/// Moving one part rewrites one line of its sheet document and nothing else, and the advanced
/// baseline accepts a second edit.
#[test]
fn moving_one_part_changes_only_its_line() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let (snapshot, baseline) = published(&root, Encoding::Json);
    let before = tree(&root);
    let (saved, baseline) = baseline.save(moved(&snapshot, 1_270_000), Some(&snapshot), &mut |_| Ok(())).unwrap();
    let after = tree(&root);
    let changed: BTreeSet<_> = before.keys().chain(after.keys()).filter(|path| before.get(*path) != after.get(*path)).collect();
    assert_eq!(changed.len(), 1, "{changed:?}");
    let path = *changed.iter().next().unwrap();
    let (old, new) = (std::str::from_utf8(&before[path]).unwrap(), std::str::from_utf8(&after[path]).unwrap());
    assert_eq!(old.lines().count(), new.lines().count());
    assert_eq!(old.lines().zip(new.lines()).filter(|(old, new)| old != new).count(), 1);

    let (_, third) = baseline.save(moved(&saved, 2_540_000), Some(&saved), &mut |_| Ok(())).unwrap();
    assert_ne!(third.documents(), baseline.documents());
    assert_eq!(open(&root).unwrap().1.documents(), third.documents());
}

/// A folder or archive changed on disk after it was opened refuses the save and keeps the
/// other writer's bytes.
#[test]
fn save_refuses_a_project_changed_on_disk() {
    for encoding in [Encoding::Json, Encoding::Zip] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(if encoding == Encoding::Json { "project" } else { "project.pc" });
        let (snapshot, baseline) = published(&path, encoding);
        if encoding == Encoding::Json {
            let mut entry = fs::read(path.join(ENTRY_POINT)).unwrap();
            entry.extend_from_slice(b"\n");
            fs::write(path.join(ENTRY_POINT), entry).unwrap();
        } else {
            let other = dir.path().join("other.pc");
            create(Arc::new(snapshot.renamed("Other writer").unwrap()), None, other.clone(), Encoding::Zip, false).unwrap();
            fs::copy(&other, &path).unwrap();
        }
        let external = tree(&path);
        let refused = baseline.save(moved(&snapshot, 1_270_000), Some(&snapshot), &mut |_| Ok(()));
        assert!(refused.err().unwrap().contains("changed on disk"), "{encoding:?}");
        assert_eq!(tree(&path), external, "{encoding:?}");
    }
}

/// A writer lock held by another saver refuses even an unchanged archive save, at once and
/// without touching the archive.
#[test]
fn held_lock_refuses_an_unchanged_archive_save() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("project.pc");
    let (snapshot, baseline) = published(&path, Encoding::Zip);
    let before = tree(&path);
    let other = crate::open_archive_save_lock(&path).unwrap();
    other.try_lock().unwrap();
    let refused = baseline.save(snapshot.clone(), Some(&snapshot), &mut |_| Err("a refused save must not stage".to_owned())).unwrap_err();
    assert!(refused.contains("lock"), "{refused}");
    assert_eq!(tree(&path), before);
    drop(other);
    baseline.save(snapshot.clone(), Some(&snapshot), &mut |_| Err("an unchanged save must not stage".to_owned())).unwrap();
    assert_eq!(tree(&path), before);
}
