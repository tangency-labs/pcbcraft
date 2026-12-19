use super::*;
use crate::recovery::{EditJournal, JournalRecorder, new_entry_id};
use pcbcraft_engine::{Session, persistence::encode_documents};
use serde_json::json;
use std::sync::Arc;

/// Set up a bounded recovery entry through the ordinary project and recorder APIs.
fn entry(dir: &Path) -> (String, String, Arc<JournalRecorder>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Before"})).unwrap();
    let project = session.snapshot().unwrap();
    let id = new_entry_id(&project);
    let recorder = Arc::new(JournalRecorder::start(dir.to_path_buf(), id.clone()).unwrap());
    session.observe_edits(Some(recorder.clone()));
    session.apply("project.rename", &json!({"name":"Unsaved"})).unwrap();
    recorder.sync().unwrap();
    (id, project.id().to_string(), recorder)
}

/// A live entry is unavailable to every decision. A recovered entry stays claimed until
/// its new owner explicitly removes it or lets it become available again.
#[test]
fn offers_abandoned_entries_and_excludes_live_or_claimed_ones() {
    let dir = tempfile::tempdir().unwrap();
    let (id, project_id, recorder) = entry(dir.path());
    assert!(list(dir.path(), None).unwrap().is_empty());
    assert!(recover(dir.path(), &id).unwrap_err().contains("busy or no longer available"));
    assert!(discard(dir.path(), &id).unwrap_err().contains("busy or no longer available"));
    Arc::into_inner(recorder).unwrap().finish().unwrap();
    assert!(list(dir.path(), Some("different-project")).unwrap().is_empty());
    let entries = list(dir.path(), Some(&project_id)).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, id);
    assert!(entries[0].modified_unix_seconds.is_some());
    let upper = list(dir.path(), Some(&project_id.to_ascii_uppercase())).unwrap();
    assert_eq!(upper.len(), 1);
    assert_eq!(upper[0].id, id);
    let (held, recovered) = recover(dir.path(), &id).unwrap();
    assert_eq!(recovered.project.name, "Unsaved");
    assert!(list(dir.path(), None).unwrap().is_empty());
    assert!(discard(dir.path(), &id).unwrap_err().contains("busy or no longer available"));
    drop(held);
    assert_eq!(list(dir.path(), None).unwrap().len(), 1);
    recover(dir.path(), &id).unwrap().0.discard().unwrap();
    assert!(list(dir.path(), None).unwrap().is_empty());
}

/// An unsupported or missing snapshot stays on the discard path, and a removed lock
/// is not silently recreated. Merely scanning never creates a store or lock file.
#[test]
fn unsupported_and_partial_entries_can_be_discarded_without_replay() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let documents = encode_documents(session.snapshot().unwrap()).unwrap();
    for id in ["newer", "partial", "missing-lock"] {
        drop(EditJournal::create(dir.path(), id, documents.clone()).unwrap());
    }
    fs::write(dir.path().join("newer.pc"), b"pcbcraft-recovery/9\nunsupported").unwrap();
    fs::remove_file(dir.path().join("partial.pc")).unwrap();
    fs::remove_file(dir.path().join("missing-lock.lock")).unwrap();
    assert!(list(&dir.path().join("absent"), None).unwrap().is_empty());
    assert!(!dir.path().join("absent").exists());
    assert_eq!(list(dir.path(), None).unwrap().len(), 2);
    assert!(recover(dir.path(), "newer").unwrap_err().contains("Unsupported recovery snapshot format"));
    assert!(recover(dir.path(), "partial").unwrap_err().contains("partial.pc"));
    for id in ["newer", "partial"] {
        assert!(dir.path().join(format!("{id}.journal")).exists());
        discard(dir.path(), id).unwrap();
        assert!(!dir.path().join(format!("{id}.journal")).exists());
    }
    for (id, reason) in [("missing-lock", "busy or no longer available"), ("../outside", "Invalid recovery entry ID")] {
        assert!(recover(dir.path(), id).unwrap_err().contains(reason));
        assert!(discard(dir.path(), id).unwrap_err().contains(reason));
    }
    assert!(dir.path().join("missing-lock.pc").exists());
    assert!(!dir.path().join("missing-lock.lock").exists());
}

/// Listing cannot open a candidate while cleanup owns the path gate. After the candidate
/// disappears, the stale scan item is skipped and no lock is recreated.
#[test]
fn listing_probe_respects_gate_and_skips_removed_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let (id, _, recorder) = entry(dir.path());
    Arc::into_inner(recorder).unwrap().finish().unwrap();
    let gate = entry_gate(dir.path()).unwrap();
    assert_eq!(list(dir.path(), None).unwrap_err(), "Recovery entries are being opened or removed. Refresh to try again.");
    assert!(dir.path().join(format!("{id}.lock")).exists());
    drop(gate);
    discard(dir.path(), &id).unwrap();
    assert!(!probe(dir.path(), &id).unwrap());
    assert!(!dir.path().join(format!("{id}.lock")).exists());
}

/// A noncooperating Unix unlink between open and metadata recheck is a vanished candidate,
/// not a failure of the entire directory listing.
#[cfg(unix)]
#[test]
fn lock_identity_check_skips_an_unlinked_candidate() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vanished.lock");
    let lock = File::create(&path).unwrap();
    crate::try_lock(&lock).unwrap();
    let before = lock.metadata().unwrap();
    fs::remove_file(&path).unwrap();
    assert!(!check_lock(&path, &lock, &before).unwrap());
}

/// Folder-gate contention must leave the underlying entry untouched and retryable.
#[test]
fn cleanup_refuses_a_busy_gate_then_can_be_retried() {
    let dir = tempfile::tempdir().unwrap();
    let (id, _, recorder) = entry(dir.path());
    Arc::into_inner(recorder).unwrap().finish().unwrap();
    let (held, _) = recover(dir.path(), &id).unwrap();
    let gate = entry_gate(dir.path()).unwrap();
    assert!(held.discard().unwrap_err().contains("being opened or removed"));
    assert!(dir.path().join(format!("{id}.pc")).exists());
    drop(gate);
    discard(dir.path(), &id).unwrap();
    assert!(list(dir.path(), None).unwrap().is_empty());
}

/// On Unix, a forked child before execve holds a duplicate descriptor to the same open file
/// description (`File::try_clone` reproduces this deterministically). Dropping a recovery lock
/// must explicitly unlock before closing so listing and re-locking succeed immediately even
/// while the duplicated descriptor remains open.
#[cfg(unix)]
#[test]
fn dropping_recovery_locks_releases_flock_even_with_cloned_descriptors() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Cloned"})).unwrap();
    let documents = encode_documents(session.snapshot().unwrap()).unwrap();

    // EditJournal drop must unlock its entry lock despite an inherited duplicate fd.
    let journal = EditJournal::create(dir.path(), "cloned", documents).unwrap();
    let inherited_journal_lock = journal._lock.as_file().try_clone().unwrap();
    drop(journal);
    let listed = list(dir.path(), None).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "cloned");
    drop(inherited_journal_lock);

    // Claim drop must unlock its entry lock despite an inherited duplicate fd.
    let (held, _) = recover(dir.path(), "cloned").unwrap();
    let inherited_claim_lock = held.lock.as_file().try_clone().unwrap();
    drop(held);
    let listed = list(dir.path(), None).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "cloned");
    drop(inherited_claim_lock);

    // Folder gate drop must unlock `.entries.lock` despite an inherited duplicate fd.
    let gate = entry_gate(dir.path()).unwrap();
    let inherited_gate = gate.as_file().try_clone().unwrap();
    drop(gate);
    let listed = list(dir.path(), None).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "cloned");
    drop(inherited_gate);
}
