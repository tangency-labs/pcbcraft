//! The shared in-place save core: zero diff for an unchanged save, one-record diffs for an edit,
//! and refusal when the project changed on disk since it was opened.

use super::*;
use pcbcraft_engine::{
    MOVE_SYMBOL, PLACE_SYMBOL, Session,
    library::sources,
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
        assert!(refused.unwrap_err().message().contains("changed on disk"), "{encoding:?}");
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
    crate::try_lock(&other).unwrap();
    let refused = baseline.save(snapshot.clone(), Some(&snapshot), &mut |_| Err("a refused save must not stage".to_owned())).unwrap_err();
    assert!(refused.message().contains("lock"), "{refused}");
    assert_eq!(tree(&path), before);
    drop(other);
    baseline.save(snapshot.clone(), Some(&snapshot), &mut |_| Err("an unchanged save must not stage".to_owned())).unwrap();
    assert_eq!(tree(&path), before);
}

/// A checkpoint that fails, as an interruption would, at the first phase starting with `phase`.
fn interrupt_at(phase: &'static str) -> impl FnMut(&str) -> Result<(), String> {
    let mut done = false;
    move |reached: &str| {
        if !done && reached.starts_with(phase) {
            done = true;
            return Err(format!("simulated interruption at {reached}"));
        }
        Ok(())
    }
}

/// A folder save that fails after publishing its journal hands back a retry baseline. With it,
/// the next save recovers that journal under the writer lock, accepts the session's own
/// recovered write and publishes newer edits; the baseline that was used would refuse (#1046).
/// Covers a failure right after the journal rename, part-way through recovery and after it.
#[test]
fn retry_after_a_published_failure_saves_newer_edits() {
    for phase in ["journal", "resolved:", "published:", "completed"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let (snapshot, baseline) = published(&root, Encoding::Json);
        let first = moved(&snapshot, 1_270_000);
        let failed = baseline.save(first.clone(), Some(&snapshot), &mut interrupt_at(phase)).unwrap_err();
        assert!(failed.message().contains("simulated interruption"), "{phase}: {failed}");
        let retry = failed.retry().expect("a published failure hands back a retry baseline").clone();
        assert_eq!(retry.documents(), baseline.documents(), "{phase}: retained bytes still pair with the previous snapshot");
        assert!(retry.committed.as_deref().is_some_and(|committed| Some(committed) != baseline.documents()), "{phase}");

        // The baseline that was used sees the session's own recovered write as an external change.
        let newer = moved(&first, 2_540_000);
        let stale = baseline.save(newer.clone(), Some(&snapshot), &mut |_| Ok(())).unwrap_err();
        assert!(stale.message().contains("changed on disk"), "{phase}: {stale}");
        assert!(stale.retry().is_none(), "{phase}");

        let (saved, next) = retry.save(newer, Some(&snapshot), &mut |_| Ok(())).unwrap();
        assert!(!root.join(".pcbcraft-save").exists(), "{phase}");
        assert_eq!(open(&root).unwrap().1.documents(), next.documents(), "{phase}");
        assert_ne!(next.documents(), retry.committed.as_deref(), "{phase}: the newer edits were written");
        assert!(next.committed.is_none(), "{phase}");

        // The advanced baseline no longer carries the recovered save and keeps saving normally.
        next.save(moved(&saved, 3_810_000), Some(&saved), &mut |_| Ok(())).unwrap();
    }
}

/// Retrying a published failure with no newer edits succeeds once the folder holds the failed
/// save's documents, including after a failure past the `completed` checkpoint, where nothing
/// is left to write and the save only syncs the folder (#1046).
#[test]
fn retry_without_newer_edits_finishes_the_failed_save() {
    for phase in ["journal", "published:", "completed"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let (snapshot, baseline) = published(&root, Encoding::Json);
        let first = moved(&snapshot, 1_270_000);
        let failed = baseline.save(first.clone(), Some(&snapshot), &mut interrupt_at(phase)).unwrap_err();
        let retry = failed.retry().expect("a published failure hands back a retry baseline").clone();
        let (_, next) = retry.save(first, Some(&snapshot), &mut |_| Ok(())).unwrap();
        assert!(!root.join(".pcbcraft-save").exists(), "{phase}");
        assert_eq!(open(&root).unwrap().1.documents(), next.documents(), "{phase}");
        assert_eq!(next.documents(), retry.committed.as_deref(), "{phase}: the failed save's documents stay");
    }
}

/// Records every checkpoint a save reaches.
fn recorder(reached: &mut Vec<String>) -> impl FnMut(&str) -> Result<(), String> + '_ {
    move |phase: &str| {
        reached.push(phase.to_owned());
        Ok(())
    }
}

/// A save that fails after replacing a document but before syncing its parent leaves matching
/// bytes and an active journal. The retry's recovery still syncs that parent before it retires
/// the journal, although it has nothing left to write there (#1046).
#[test]
fn retry_after_a_failed_parent_sync_syncs_it_before_retiring_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let (snapshot, baseline) = published(&root, Encoding::Json);
    let first = moved(&snapshot, 1_270_000);
    let failed = baseline.save(first.clone(), Some(&snapshot), &mut interrupt_at("replaced:")).unwrap_err();
    let path = failed.message().rsplit_once("replaced:").expect("interrupted after a replacement").1.to_owned();
    assert!(root.join(".pcbcraft-save").exists(), "the journal stays active");
    let retry = failed.retry().expect("a published failure hands back a retry baseline").clone();

    let mut reached = Vec::new();
    let (_, next) = retry.save(first, Some(&snapshot), &mut recorder(&mut reached)).unwrap();
    let synced = reached.iter().position(|phase| *phase == format!("synced:{path}")).unwrap_or_else(|| panic!("{path} parent synced: {reached:?}"));
    assert!(!reached.contains(&format!("replaced:{path}")), "{path} already held its new bytes: {reached:?}");
    let completed = reached.iter().position(|phase| phase == "completed").expect("the journal was retired");
    assert!(synced < completed, "{reached:?}");
    assert!(!root.join(".pcbcraft-save").exists());
    assert_eq!(open(&root).unwrap().1.documents(), next.documents());
}

/// An identical retry after the failed save already retired its journal has nothing to write,
/// but still syncs the project root before it reports success (#1046).
#[test]
fn identical_retry_after_journal_retirement_syncs_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let (snapshot, baseline) = published(&root, Encoding::Json);
    let first = moved(&snapshot, 1_270_000);
    let failed = baseline.save(first.clone(), Some(&snapshot), &mut interrupt_at("completed")).unwrap_err();
    assert!(!root.join(".pcbcraft-save").exists(), "the journal was already retired");
    let retry = failed.retry().expect("a published failure hands back a retry baseline").clone();

    let mut reached = Vec::new();
    let (_, next) = retry.save(first, Some(&snapshot), &mut recorder(&mut reached)).unwrap();
    assert_eq!(reached, ["root-synced"], "nothing left to write, only the root sync");
    assert_eq!(open(&root).unwrap().1.documents(), next.documents());
}

/// A failure before the journal is published leaves the folder as it was and hands back no
/// retry baseline: the baseline that was used still matches the disk.
#[test]
fn failure_before_publication_keeps_the_baseline() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let (snapshot, baseline) = published(&root, Encoding::Json);
    let before = tree(&root);
    let failed = baseline.save(moved(&snapshot, 1_270_000), Some(&snapshot), &mut interrupt_at("staged")).unwrap_err();
    assert!(failed.retry().is_none());
    assert_eq!(tree(&root), before);
    baseline.save(moved(&snapshot, 2_540_000), Some(&snapshot), &mut |_| Ok(())).unwrap();
}

/// The retry baseline accepts only the session's own recovered write: a folder another program
/// changed after the failed save is still refused, and its bytes are kept.
#[test]
fn retry_refuses_an_independent_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let (snapshot, baseline) = published(&root, Encoding::Json);
    let first = moved(&snapshot, 1_270_000);
    let retry = baseline.save(first.clone(), Some(&snapshot), &mut interrupt_at("journal")).unwrap_err().retry().unwrap().clone();

    // Another program edits a document the interrupted save did not touch.
    let mut entry = fs::read(root.join(ENTRY_POINT)).unwrap();
    entry.extend_from_slice(b"\n");
    fs::write(root.join(ENTRY_POINT), &entry).unwrap();

    let refused = retry.save(moved(&first, 2_540_000), Some(&snapshot), &mut |_| Ok(())).unwrap_err();
    assert!(refused.message().contains("changed on disk"), "{refused}");
    assert!(refused.retry().is_none());
    assert_eq!(fs::read(root.join(ENTRY_POINT)).unwrap(), entry);
    // Recovery under the lock completed the session's own journal before the comparison.
    assert!(!root.join(".pcbcraft-save").exists());
}

/// Load a one-symbol native library `workshop` holding the bundled resistor as `resistor`, and
/// return that symbol's revision.
fn load_workshop(session: &mut Session) -> u32 {
    let mut definition: serde_json::Value =
        serde_json::from_str(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../libraries/basic-components/symbols/resistor.json"))).unwrap();
    definition["id"] = json!("resistor");
    let revision = u32::try_from(definition["revision"].as_u64().unwrap()).unwrap();
    let source = sources::Documents::from([
        (
            "library.json".to_owned(),
            json!({"format":"pcbcraft-library/1","id":"workshop","name":"Workshop","license":"MIT OR Apache-2.0"}).to_string(),
        ),
        ("symbols/part.json".to_owned(), definition.to_string()),
    ]);
    session.execute(sources::LOAD, &json!({"source":"workshop","documents":source})).unwrap();
    revision
}

/// A save that pins a symbol from a new library creates `library/symbols/workshop/` during
/// recovery. If it fails right after those directories were created, the retry finds them and
/// creates nothing, but its recovery still syncs each directory on the path and the project
/// root before it retires the journal (#1046).
#[test]
fn retry_after_nested_directory_creation_syncs_each_directory_before_retiring_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    create(session.snapshot().unwrap(), None, root.clone(), Encoding::Json, false).unwrap();
    let (opened, baseline) = open(&root).unwrap();
    assert!(!root.join("library/symbols").exists(), "the save must create both nested directories");

    let mut session = Session::default();
    session.open_snapshot(opened.clone());
    let revision = load_workshop(&mut session);
    let digest = sources::symbol_digest(&session.libraries().symbol("workshop", "resistor", revision).unwrap()).unwrap();
    let place = json!({"library":"workshop","definition":"resistor","definition_revision":revision,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":session.revision()});
    session.apply(PLACE_SYMBOL, &place).unwrap();
    let placed = session.snapshot().unwrap();
    let document = format!("library/symbols/workshop/resistor.r{revision}.json");

    // `resolved:` fires after binding created the directories and before the document is written.
    let failed = baseline.save(placed.clone(), Some(&opened), &mut interrupt_at("resolved:library/symbols/")).unwrap_err();
    assert!(failed.message().ends_with(&format!("resolved:{document}")), "{failed}");
    assert!(root.join("library/symbols/workshop").is_dir());
    assert!(!root.join(&document).exists());
    assert!(root.join(".pcbcraft-save").exists(), "the journal stays active");
    let retry = failed.retry().expect("a published failure hands back a retry baseline").clone();

    let mut reached = Vec::new();
    let (_, next) = retry.save(placed, Some(&opened), &mut recorder(&mut reached)).unwrap();
    let completed = reached.iter().position(|phase| phase == "completed").unwrap_or_else(|| panic!("the journal was retired: {reached:?}"));
    for prefix in ["library", "library/symbols", "library/symbols/workshop", ""] {
        let phase = format!("synced-directory:{prefix}");
        let at = reached.iter().position(|reached| *reached == phase).unwrap_or_else(|| panic!("{phase}: {reached:?}"));
        assert!(at < completed, "{phase}: {reached:?}");
    }
    let synced: Vec<_> = reached.iter().filter(|phase| phase.starts_with("synced-directory:")).collect();
    assert_eq!(synced.len(), synced.iter().collect::<BTreeSet<_>>().len(), "each directory is synced once: {reached:?}");
    assert!(!root.join(".pcbcraft-save").exists());
    assert!(root.join(&document).is_file());
    assert_eq!(open(&root).unwrap().1.documents(), next.documents());
}
