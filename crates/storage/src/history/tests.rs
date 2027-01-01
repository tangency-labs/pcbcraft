//! Saved-version integrity and retention of synthetic projects.

use super::*;
use pcbcraft_engine::{
    Session,
    persistence::{encode_documents, encode_packed_documents},
};
use serde_json::json;

/// One embedded model exceeds both the per-document and aggregate JSON budgets.
#[test]
fn folder_history_preserves_large_embedded_models() {
    let dir = tempfile::tempdir().unwrap();
    let mut body = b"ISO-10303-21;\n/*".to_vec();
    body.resize(pcbcraft_engine::persistence::MAX_DOCUMENTS_BYTES, b' ');
    body.extend_from_slice(b"*/\nEND-ISO-10303-21;\n");
    let asset = format!("assets/{}.step", digest(&body));
    let project = crate::model_storage_tests::embedded_project(&dir.path().join("lib"), &body).snapshot().unwrap();
    let store = Store::new(dir.path(), &project.id().to_string(), Retention::new(20, 30).unwrap()).unwrap();
    let documents = encode_documents(project).unwrap();
    assert!(documents[&asset] == body);
    store.record(Previous::Folder(&documents), unix_millis(SystemTime::now())).unwrap();
    drop(documents);
    let id = store.list().unwrap().remove(0).id;
    let restored = dir.path().join("restored");
    let exported = dir.path().join("exported");
    store.restore(&id, &restored).unwrap();
    store.export(&id, &exported).unwrap();
    for folder in [restored, exported] {
        assert!(fs::read(folder.join(&asset)).unwrap() == body);
    }
}

/// Reject overgrown objects before hashing or publishing either destination.
#[test]
fn folder_history_bounds_models_and_json_separately() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path(), "00000000-0000-0000-0000-000000000001", Retention::new(20, 30).unwrap()).unwrap();
    for name in [ENTRY_POINT.to_owned(), format!("assets/{}.step", digest(b"model"))] {
        let bytes = name.as_bytes().to_vec();
        let object = store.root.join(&store.project).join("objects").join(digest(&bytes));
        let documents = Documents::from([(name.clone(), bytes)]);
        store.record(Previous::Folder(&documents), unix_millis(SystemTime::now())).unwrap();
        let id = store.list().unwrap().remove(0).id;
        File::create(object).unwrap().set_len(document_limit(&name) as u64 + 1).unwrap();
        let destination = dir.path().join("copy");
        let expected = "Local history: History file exceeds its size limit.";
        assert_eq!(store.restore(&id, &destination).unwrap_err(), expected);
        assert_eq!(store.export(&id, &destination).unwrap_err(), expected);
        assert!(!destination.exists());
    }
}

/// Consecutive saves share unchanged document objects; an expired version is unavailable
/// and its unreferenced objects disappear on the next record.
#[test]
fn deduplicates_documents_and_expires_versions() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"First version"})).unwrap();
    let project = session.snapshot().unwrap();
    let first = encode_documents(project.clone()).unwrap();
    let project_id = project.id().to_string();
    let store = Store::new(dir.path(), &project_id, Retention::new(20, 30).unwrap()).unwrap();
    let now = unix_millis(SystemTime::now());
    store.record(Previous::Folder(&first), now - 2 * MILLIS_PER_DAY).unwrap();
    let first_id = store.list().unwrap().remove(0).id;
    session.apply("project.rename", &json!({"name":"Second version"})).unwrap();
    let second = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(first.iter().any(|(path, bytes)| second.get(path) == Some(bytes)));
    store.record(Previous::Folder(&second), now).unwrap();
    let project_dir = dir.path().join("history").join(&project_id);
    let objects = project_dir.join("objects");
    let hashes = first.values().chain(second.values()).map(|bytes| digest(bytes)).collect::<BTreeSet<_>>();
    assert_eq!(fs::read_dir(&objects).unwrap().count(), hashes.len());
    let limited = Store::new(dir.path(), &project_id, Retention::new(20, 1).unwrap()).unwrap();
    assert_eq!(limited.list().unwrap().len(), 1);
    assert_eq!(limited.restore(&first_id, &dir.path().join("expired")).unwrap_err(), "History version is not retained.");
    limited.record(Previous::Folder(&second), now).unwrap();
    assert_eq!(fs::read_dir(&objects).unwrap().count(), second.values().map(|bytes| digest(bytes)).collect::<BTreeSet<_>>().len());
}

/// Each Save has a distinct ID and age even when the same contents recur, including ties.
#[test]
fn repeated_payload_keeps_distinct_save_occurrences() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"A"})).unwrap();
    let project = session.snapshot().unwrap();
    let uuid = project.id().to_string();
    let a = encode_documents(project).unwrap();
    session.apply("project.rename", &json!({"name":"B"})).unwrap();
    let b = encode_documents(session.snapshot().unwrap()).unwrap();
    let store = Store::new(dir.path(), &uuid, Retention::new(3, 30).unwrap()).unwrap();
    let now = unix_millis(SystemTime::now());
    store.record(Previous::Folder(&a), now - 1).unwrap();
    let first = store.list().unwrap().remove(0);
    store.record(Previous::Folder(&b), now).unwrap();
    let middle = store.list().unwrap().remove(0);
    store.record(Previous::Folder(&a), now).unwrap();
    let entries = store.list().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].saved_until, now);
    assert_eq!(entries[1].id, middle.id);
    assert_eq!(entries[2].id, first.id);
    assert_eq!(entries[2].saved_until, now - 1);
    assert_ne!(entries[0].id, entries[2].id);
    let both = a.values().chain(b.values()).map(|bytes| digest(bytes)).collect::<BTreeSet<_>>();
    assert_eq!(fs::read_dir(dir.path().join("history").join(&uuid).join("objects")).unwrap().count(), both.len());
    for (i, entry) in [entries[0].id.as_str(), first.id.as_str()].into_iter().enumerate() {
        let copy = dir.path().join(format!("copy-{i}"));
        store.restore(entry, &copy).unwrap();
        assert_eq!(crate::load(&copy).unwrap(), a);
    }
}

/// Refuse outputs inside current and legacy split projects. A standalone packed project
/// named `project.pc` is not a folder entry point and does not block sibling output.
#[test]
fn restore_and_export_refuse_destinations_inside_projects() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Current project"})).unwrap();
    let project = session.snapshot().unwrap();
    let uuid = project.id().to_string();
    let documents = encode_documents(project).unwrap();
    let folder = dir.path().join("current");
    super::super::conversion::publish(&folder, documents.clone(), Encoding::Json).unwrap();
    let archive = encode_packed_documents(documents.clone()).unwrap();
    let store = Store::new(dir.path(), &uuid, Retention::new(3, 30).unwrap()).unwrap();
    store.record(Previous::Archive(&archive), unix_millis(SystemTime::now())).unwrap();
    let id = store.list().unwrap().remove(0).id;
    let refusal = "Choose a destination outside existing project folders.";
    let would_conflict = folder.join("project.pc");
    let nested = folder.join("sheets").join("exported");
    fs::create_dir_all(nested.parent().unwrap()).unwrap();
    assert_eq!(store.restore(&id, &would_conflict).unwrap_err(), refusal);
    assert_eq!(store.export(&id, &nested).unwrap_err(), refusal);
    assert!(!would_conflict.exists());
    assert!(!nested.exists());
    assert_eq!(crate::load(&folder).unwrap(), documents);
    fs::rename(folder.join(ENTRY_POINT), folder.join("project.pc")).unwrap();
    let legacy_output = folder.join("new-copy");
    assert_eq!(store.restore(&id, &legacy_output).unwrap_err(), refusal);
    assert_eq!(store.export(&id, &legacy_output).unwrap_err(), refusal);
    assert!(!legacy_output.exists());
    assert_eq!(crate::load(&folder).unwrap(), documents);

    let in_store = dir.path().join("history").join("copy.pc");
    assert_eq!(store.check_destination(&in_store).unwrap_err(), "Choose a destination outside the local history store.");
    assert_eq!(store.restore(&id, &in_store).unwrap_err(), "Choose a destination outside the local history store.");
    assert!(!in_store.exists());
    assert!(store.check_destination(&folder).unwrap_err().contains("unused destination"));
    assert_eq!(store.check_destination(&nested).unwrap_err(), refusal);
    let unused = dir.path().join("unused");
    assert_eq!(store.check_destination(&unused).unwrap(), fs::canonicalize(dir.path()).unwrap().join("unused"));
    assert!(!unused.exists(), "a check writes nothing");

    let standalone = dir.path().join("project.pc");
    fs::write(&standalone, &archive).unwrap();
    let restored = dir.path().join("restored.pc");
    store.restore(&id, &restored).unwrap();
    assert_eq!(fs::read(&restored).unwrap(), archive);
    store.export(&id, &dir.path().join("outside")).unwrap();
    assert_eq!(crate::load(&dir.path().join("outside")).unwrap(), documents);
    assert_eq!(fs::read(&standalone).unwrap(), archive);
}

/// Namesakes do not make an unrelated workspace a project, but a pending folder
/// transaction protects its tree even before the entry point is visible.
#[test]
fn restore_and_export_allow_namesakes_but_refuse_pending_journals() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Saved project"})).unwrap();
    let project = session.snapshot().unwrap();
    let uuid = project.id().to_string();
    let documents = encode_documents(project).unwrap();
    let archive = encode_packed_documents(documents.clone()).unwrap();
    let store = Store::new(dir.path(), &uuid, Retention::new(3, 30).unwrap()).unwrap();
    store.record(Previous::Archive(&archive), unix_millis(SystemTime::now())).unwrap();
    let id = store.list().unwrap().remove(0).id;

    let workspace = dir.path().join("unrelated");
    let nested = workspace.join("nested");
    fs::create_dir_all(nested.join(ENTRY_POINT)).unwrap();
    fs::write(workspace.join(ENTRY_POINT), b"{}").unwrap();
    fs::write(workspace.join("project.pc"), b"not a PCBCraft entry").unwrap();
    let copy = nested.join("copy.pc");
    let exported = nested.join("exported");
    store.restore(&id, &copy).unwrap();
    store.export(&id, &exported).unwrap();
    assert_eq!(fs::read(copy).unwrap(), archive);
    assert_eq!(crate::load(&exported).unwrap(), documents);
    assert_eq!(fs::read(workspace.join(ENTRY_POINT)).unwrap(), b"{}");
    assert_eq!(fs::read(workspace.join("project.pc")).unwrap(), b"not a PCBCraft entry");

    let journal = dir.path().join("pending").join(".pcbcraft-save");
    fs::create_dir_all(&journal).unwrap();
    let pending = journal.parent().unwrap().join("new-copy");
    let refusal = "Choose a destination outside existing project folders.";
    assert_eq!(store.restore(&id, &pending).unwrap_err(), refusal);
    assert_eq!(store.export(&id, &pending).unwrap_err(), refusal);
    assert!(!pending.exists());
    assert!(journal.is_dir());
}

/// A broken object must not create or overwrite any requested project destination.
#[test]
fn refuses_to_restore_corrupted_history_object() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let project = session.snapshot().unwrap();
    let project_id = project.id().to_string();
    let archive = encode_packed_documents(encode_documents(project).unwrap()).unwrap();
    let store = Store::new(dir.path(), &project_id, Retention::new(20, 30).unwrap()).unwrap();
    store.record(Previous::Archive(&archive), unix_millis(SystemTime::now())).unwrap();
    let id = store.list().unwrap().remove(0).id;
    let blob = dir.path().join("history").join(&project_id).join("objects").join(digest(&archive));
    fs::write(blob, b"not the archived data").unwrap();
    let path = dir.path().join("restored.pc");
    assert!(store.restore(&id, &path).unwrap_err().contains("failed its integrity check"));
    assert!(!path.exists());
}

/// Later saves must not perpetuate a bad shared object or lose the older version.
#[test]
fn repairs_corrupt_shared_document_before_recording_later_version() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"First version"})).unwrap();
    let project = session.snapshot().unwrap();
    let uuid = project.id().to_string();
    let first = encode_documents(project).unwrap();
    let store = Store::new(dir.path(), &uuid, Retention::new(20, 30).unwrap()).unwrap();
    let now = unix_millis(SystemTime::now());
    store.record(Previous::Folder(&first), now - 1).unwrap();
    let first_id = store.list().unwrap().remove(0).id;
    session.apply("project.rename", &json!({"name":"Second version"})).unwrap();
    let second = encode_documents(session.snapshot().unwrap()).unwrap();
    let unchanged = first.values().find(|bytes| !bytes.is_empty() && second.values().any(|other| other == *bytes)).unwrap();
    let path = dir.path().join("history").join(&uuid).join("objects").join(digest(unchanged));
    let mut damaged = unchanged.clone();
    damaged[0] ^= 1;
    fs::write(&path, damaged).unwrap();
    let first_copy = dir.path().join("first-copy");
    assert!(store.restore(&first_id, &first_copy).unwrap_err().contains("failed its integrity check"));
    store.record(Previous::Folder(&second), now).unwrap();
    assert_eq!(fs::read(path).unwrap().as_slice(), unchanged.as_slice());
    let current_id = store.list().unwrap().remove(0).id;
    assert_ne!(first_id, current_id);
    let second_copy = dir.path().join("second-copy");
    store.restore(&first_id, &first_copy).unwrap();
    store.restore(&current_id, &second_copy).unwrap();
    assert_eq!(crate::load(&first_copy).unwrap(), first);
    assert_eq!(crate::load(&second_copy).unwrap(), second);
}

/// Different-length corrupt objects must be replaced without holding an open read handle on them.
#[test]
fn repairs_different_length_corrupt_shared_document_before_recording_later_version() {
    enum Damage {
        Empty,
        Truncated,
        Extended,
    }
    for case in [Damage::Empty, Damage::Truncated, Damage::Extended] {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"First version"})).unwrap();
        let project = session.snapshot().unwrap();
        let uuid = project.id().to_string();
        let first = encode_documents(project).unwrap();
        let store = Store::new(dir.path(), &uuid, Retention::new(20, 30).unwrap()).unwrap();
        let now = unix_millis(SystemTime::now());
        store.record(Previous::Folder(&first), now - 1).unwrap();
        let first_id = store.list().unwrap().remove(0).id;
        session.apply("project.rename", &json!({"name":"Second version"})).unwrap();
        let second = encode_documents(session.snapshot().unwrap()).unwrap();
        let unchanged = first.values().find(|bytes| !bytes.is_empty() && second.values().any(|other| other == *bytes)).unwrap();
        let damaged = match case {
            Damage::Empty => Vec::new(),
            Damage::Truncated => unchanged[..unchanged.len() - 1].to_vec(),
            Damage::Extended => [unchanged.as_slice(), b"!"].concat(),
        };
        assert_ne!(damaged.len(), unchanged.len());
        let path = dir.path().join("history").join(&uuid).join("objects").join(digest(unchanged));
        fs::write(&path, damaged).unwrap();
        let first_copy = dir.path().join("first-copy");
        assert!(store.restore(&first_id, &first_copy).unwrap_err().contains("failed its integrity check"));
        assert!(!first_copy.exists());
        store.record(Previous::Folder(&second), now).unwrap();
        assert_eq!(fs::read(&path).unwrap().as_slice(), unchanged.as_slice());
        let current_id = store.list().unwrap().remove(0).id;
        assert_ne!(first_id, current_id);
        let second_copy = dir.path().join("second-copy");
        store.restore(&first_id, &first_copy).unwrap();
        store.restore(&current_id, &second_copy).unwrap();
        assert_eq!(crate::load(&first_copy).unwrap(), first);
        assert_eq!(crate::load(&second_copy).unwrap(), second);
    }
}

fn archive_test_store(dir: &Path) -> Store {
    Store::new(dir, "d7a9ccc0-feae-4eb1-ae3e-ed1ed39d304c", Retention::new(20, 30).unwrap()).unwrap()
}

/// Existing sibling files are not adopted, and externally replaced backups are no longer owned.
#[test]
fn refuses_unowned_or_changed_backup() {
    let dir = tempfile::tempdir().unwrap();
    let store = archive_test_store(dir.path());
    let archive = dir.path().join("design.pc");
    let backup = dir.path().join("design.pc.bak");
    fs::write(&archive, b"second").unwrap();
    fs::write(&backup, b"unrelated data").unwrap();
    let published = dir.path().join("published");
    fs::hard_link(&archive, &published).unwrap();
    let refusal = "Local history will not replace an unowned archive backup.";
    assert_eq!(store.archive_backup(&archive, &published, b"first", b"second").unwrap_err(), refusal);
    assert_eq!(fs::read(&backup).unwrap(), b"unrelated data");

    fs::remove_file(&backup).unwrap();
    store.archive_backup(&archive, &published, b"first", b"second").unwrap();
    fs::write(&backup, b"user replacement").unwrap();
    fs::write(&archive, b"third").unwrap();
    assert_eq!(store.archive_backup(&archive, &published, b"second", b"third").unwrap_err(), refusal);
    assert_eq!(fs::read(&backup).unwrap(), b"user replacement");
}

/// First creation and rotation both preserve the original bytes of the displaced archive.
#[test]
fn rotates_owned_archive_backup() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("design.pc");
    let backup = dir.path().join("design.pc.bak");
    fs::write(&archive, b"second").unwrap();
    archive_test_store(dir.path()).archive_backup(&archive, &archive, b"first", b"second").unwrap();
    assert_eq!(fs::read(&backup).unwrap(), b"first");
    fs::write(&archive, b"third").unwrap();
    archive_test_store(dir.path()).archive_backup(&archive, &archive, b"second", b"third").unwrap();
    assert_eq!(fs::read(&backup).unwrap(), b"second");
    assert_eq!(fs::read(&archive).unwrap(), b"third");
}

/// A delayed background job must not overwrite the backup after another save won the race.
#[test]
fn late_archive_backup_does_not_replace_a_newer_one() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("design.pc");
    fs::write(&archive, b"third").unwrap();
    let store = archive_test_store(dir.path());
    let published = dir.path().join("published");
    fs::hard_link(&archive, &published).unwrap();
    store.archive_backup(&archive, &published, b"second", b"third").unwrap();
    store.archive_backup(&archive, &published, b"first", b"second").unwrap();
    assert_eq!(fs::read(dir.path().join("design.pc.bak")).unwrap(), b"second");
    assert_eq!(fs::read(archive).unwrap(), b"third");
}
