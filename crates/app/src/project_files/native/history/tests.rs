//! The real native save path reports success even with a full or broken history store.

use super::*;
use pcbcraft_engine::Session;
use pcbcraft_storage::{self as storage, history::Retention, recovery::documents_sha256};
use serde_json::json;
use std::{fs, path::Path};

type SavedTarget = (Arc<Project>, Target);

/// Extract the native outcome for the next in-place save without a picker.
fn saved(result: Result<Outcome, String>) -> SavedTarget {
    match result {
        Ok(Outcome::Saved(saved, _)) => (saved.snapshot, saved.target),
        Ok(_) => panic!("Expected a completed save"),
        Err(error) => panic!("Save failed: {error}"),
    }
}

/// Use the real save and report code. Run the queued work inline only after verifying that the
/// editor already received the outcome and its repaint callback, making the test deterministic.
fn replace(session: &mut Session, previous: SavedTarget, name: &str, root: &Path) -> (SavedTarget, Result<(), String>) {
    session.apply("project.rename", &json!({"name": name})).unwrap();
    let result = super::super::save(session.snapshot().unwrap(), Some(&previous), None);
    let store = Store::new(root, &previous.0.id().to_string(), Retention::new(2, 30).unwrap());
    let (send, receive) = mpsc::channel();
    let notified = std::cell::Cell::new(false);
    let mut reported = None;
    report(
        result,
        Some(previous),
        None,
        send,
        || notified.set(true),
        |job| {
            assert!(notified.get());
            let outcome = saved(receive.try_recv().expect("Save must be reported before history starts"));
            reported = Some((outcome, job.record(store)));
        },
    );
    reported.expect("A changed in-place save should offer history")
}

/// Exercise the real queue and worker with a private root, and join the worker before
/// examining the saved version. No environment override or sleep is needed.
#[test]
fn queued_history_writes_only_to_the_injected_store() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("private-recovery");
    let path = dir.path().join("design.pc");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"First version"})).unwrap();
    let first = saved(super::super::save_new(session.snapshot().unwrap(), None, SaveFormat::Archive, path.clone()));
    let before = fs::read(&path).unwrap();
    let uuid = first.0.id().to_string();
    let retention = Retention::new(2, 30).unwrap();
    let store = Store::new(&root, &uuid, retention).unwrap();
    let (writer, worker) = start_writer(move |id| Store::new(&root, &id.to_string(), retention)).unwrap();
    let (send, receive) = mpsc::channel();
    let notified = std::cell::Cell::new(false);
    session.apply("project.rename", &json!({"name":"Second version"})).unwrap();
    let result = super::super::save(session.snapshot().unwrap(), Some(&first), None);
    report(
        result,
        Some(first),
        None,
        send,
        || notified.set(true),
        |job| {
            assert!(notified.get());
            assert_eq!(saved(receive.try_recv().unwrap()).0.name, "Second version");
            submit(&writer, job);
        },
    );
    drop(writer);
    worker.join().unwrap();
    let entries = store.list().unwrap();
    assert_eq!(entries.len(), 1);
    let restored = dir.path().join("restored.pc");
    store.restore(&entries[0].id, &restored).unwrap();
    assert_eq!(fs::read(restored).unwrap(), before);
    assert_eq!(fs::read(dir.path().join("design.pc.bak")).unwrap(), before);
    assert_eq!(storage::open(&path).unwrap().name, "Second version");
}

/// A delayed job from the first B must not rotate the backup for the second, byte-identical B.
#[test]
fn delayed_job_preserves_backup_when_archive_bytes_recur() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("design.pc");
    let backup = dir.path().join("design.pc.bak");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"A"})).unwrap();
    let first = saved(super::super::save_new(session.snapshot().unwrap(), None, SaveFormat::Archive, path.clone()));
    let project_id = first.0.id().to_string();
    let store = || Store::new(dir.path(), &project_id, Retention::new(20, 30).unwrap());
    let replace = |snapshot, previous| {
        let result = super::super::save(snapshot, Some(&previous), None);
        let (send, receive) = mpsc::channel();
        let mut queued = None;
        report(result, Some(previous), None, send, || {}, |job| queued = Some(job));
        let current = saved(receive.try_recv().unwrap());
        assert!(current.1.published_archive.is_none());
        (current, queued.unwrap())
    };
    session.apply("project.rename", &json!({"name":"B"})).unwrap();
    let (second, late) = replace(session.snapshot().unwrap(), first);
    let witness = late.saved.published_archive.as_ref().unwrap().to_path_buf();
    assert!(witness.is_file());
    let b = second.0.clone();
    let b_bytes = fs::read(&path).unwrap();
    session.apply("project.rename", &json!({"name":"C"})).unwrap();
    let (third, to_c) = replace(session.snapshot().unwrap(), second);
    let c_bytes = fs::read(&path).unwrap();
    to_c.record(store()).unwrap();
    assert_eq!(fs::read(&backup).unwrap(), b_bytes);
    let (_, back_to_b) = replace(b, third);
    assert_eq!(fs::read(&path).unwrap(), b_bytes);
    back_to_b.record(store()).unwrap();
    assert_eq!(fs::read(&backup).unwrap(), c_bytes);
    late.record(store()).unwrap();
    assert!(!witness.exists());
    assert_eq!(fs::read(&backup).unwrap(), c_bytes);
    assert_eq!(fs::read(path).unwrap(), b_bytes);
}

/// The stand-in must release the same publication witness as the normal delivery path.
#[test]
fn stand_in_archive_replacement_releases_publication_witness() {
    use crate::project_files::{ProjectFiles, Update};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("design.pc");
    let ctx = egui::Context::default();
    let mut files = ProjectFiles::default();
    files.use_stand_in();
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"First"})).unwrap();
    for (name, format) in [("First", Some(SaveFormat::Archive)), ("Second", None), ("Third", None)] {
        if format.is_none() {
            session.apply("project.rename", &json!({"name":name})).unwrap();
        }
        files.save(&session, format, &ctx).unwrap();
        files.finish_stand_in(path.clone());
        assert!(matches!(files.poll(&mut session, &ctx), Some(Update::Message(_))));
        assert_eq!(storage::open(&path).unwrap().name, name);
        assert!(fs::read_dir(dir.path()).unwrap().all(|entry| !entry.unwrap().file_name().to_string_lossy().starts_with(".pcbcraft-backup-")));
    }
}

/// Three native saves can restore the first byte-for-byte in either format. A fourth save
/// succeeds at a full two-entry cap, evicts the oldest, and leaves the current project intact.
#[test]
fn three_saves_restore_first_and_full_history_keeps_saving() {
    for format in [SaveFormat::Folder, SaveFormat::Archive] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("recovery");
        let path = dir.path().join(if format == SaveFormat::Archive { "design.pc" } else { "design" });
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"First version"})).unwrap();
        let first = saved(super::super::save_new(session.snapshot().unwrap(), None, format, path.clone()));
        let first_archive = first.1.bytes.clone();
        let first_hash = documents_sha256(first.1.documents.as_deref().unwrap());
        let store = Store::new(&root, &first.0.id().to_string(), Retention::new(2, 30).unwrap()).unwrap();
        assert!(store.list().unwrap().is_empty());

        let (second, recorded) = replace(&mut session, first, "Second version", &root);
        recorded.unwrap();
        let first_id = store.list().unwrap().remove(0).id;
        let second_archive = second.1.bytes.clone();
        let (third, recorded) = replace(&mut session, second, "Third version", &root);
        recorded.unwrap();
        assert_eq!(store.list().unwrap().len(), 2);
        let restored = dir.path().join("restored.pc");
        store.restore(&first_id, &restored).unwrap();
        let exported = dir.path().join("exported");
        store.export(&first_id, &exported).unwrap();
        assert_eq!(documents_sha256(&storage::load(&exported).unwrap()), first_hash);
        if format == SaveFormat::Archive {
            assert_eq!(fs::read(&restored).unwrap().as_slice(), first_archive.as_ref());
            assert_eq!(fs::read(dir.path().join("design.pc.bak")).unwrap().as_slice(), second_archive.as_ref());
        } else {
            assert_eq!(documents_sha256(&storage::load(&restored).unwrap()), first_hash);
        }
        assert_eq!(store.restore(&first_id, &path).unwrap_err(), "Choose an unused destination; existing files and folders are never replaced.");
        assert_eq!(storage::open(&path).unwrap().name, "Third version");
        let (_, recorded) = replace(&mut session, third, "Fourth version", &root);
        recorded.unwrap();
        let retained = store.list().unwrap();
        assert_eq!(retained.len(), 2);
        assert!(retained.iter().all(|entry| entry.id != first_id));
        assert_eq!(storage::open(&path).unwrap().name, "Fourth version");
    }
}

/// A separate history reader may hold the store lock while a real project save succeeds.
/// The skipped record leaves the previous index intact; dropping the lock allows the next one.
#[test]
fn busy_history_store_preserves_existing_history_and_does_not_fail_save() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"First version"})).unwrap();
    let path = dir.path().join("project");
    let root = dir.path().join("recovery");
    let first = saved(super::super::save_new(session.snapshot().unwrap(), None, SaveFormat::Folder, path.clone()));
    let uuid = first.0.id().to_string();
    let store = Store::new(&root, &uuid, Retention::new(2, 30).unwrap()).unwrap();
    let (second, recorded) = replace(&mut session, first, "Second version", &root);
    recorded.unwrap();
    let first_id = store.list().unwrap().remove(0).id;
    let lock = storage::open_lock_file(&root.join("history").join(&uuid).join(".lock")).unwrap();
    lock.try_lock().unwrap();
    let (third, recorded) = replace(&mut session, second, "Third version", &root);
    assert_eq!(recorded.unwrap_err(), "Local history is busy; try again later.");
    assert_eq!(storage::open(&path).unwrap().name, "Third version");
    drop(lock);
    let entries = store.list().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, first_id);
    let (_, recorded) = replace(&mut session, third, "Fourth version", &root);
    recorded.unwrap();
    assert_eq!(store.list().unwrap().len(), 2);
}

/// No history directory can exist under a regular file. That failure is after the result,
/// and reopening verifies the ordinary folder Save still completed.
#[test]
fn unusable_history_root_does_not_fail_save() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"First version"})).unwrap();
    let path = dir.path().join("project");
    let first = saved(super::super::save_new(session.snapshot().unwrap(), None, SaveFormat::Folder, path.clone()));
    let blocked = dir.path().join("not-a-directory");
    fs::write(&blocked, b"unrelated data").unwrap();
    let (_, recorded) = replace(&mut session, first, "Still saved", &blocked);
    assert!(recorded.unwrap_err().starts_with("Could not create local history directory:"));
    assert_eq!(storage::open(&path).unwrap().name, "Still saved");
    assert_eq!(fs::read(blocked).unwrap(), b"unrelated data");
}

/// Save As never records the displaced source, even when the old path was deleted externally and reused.
#[test]
fn save_as_to_deleted_source_path_does_not_record_history() {
    for format in [SaveFormat::Folder, SaveFormat::Archive] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(if format == SaveFormat::Archive { "design.pc" } else { "design" });
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"First version"})).unwrap();
        let first = saved(super::super::save_new(session.snapshot().unwrap(), None, format, path.clone()));
        if format == SaveFormat::Archive {
            fs::remove_file(&path).unwrap();
        } else {
            fs::remove_dir_all(&path).unwrap();
        }
        session.apply("project.rename", &json!({"name":"Second version"})).unwrap();
        let result = super::super::save_new(session.snapshot().unwrap(), Some(&first), format, path.clone());
        let (send, receive) = mpsc::channel();
        let notified = std::cell::Cell::new(false);
        let mut enqueued = false;
        report(result, Some(first), Some(format), send, || notified.set(true), |_| enqueued = true);
        assert!(notified.get());
        assert!(!enqueued);
        let outcome = saved(receive.try_recv().unwrap());
        assert_eq!(outcome.0.name, "Second version");
        assert!(outcome.1.published_archive.is_none());
        assert_eq!(storage::open(&path).unwrap().name, "Second version");
        if format == SaveFormat::Archive {
            assert!(!dir.path().join("design.pc.bak").exists());
        }
    }
}
