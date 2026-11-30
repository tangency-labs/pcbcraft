//! Confirmed per-item removal stages exact revisions reversibly before invoking system trash.
use crate::bound::{Cleanup, Directory};
use pcbcraft_engine::library::sources::{Documents, ItemRemoval, Key, MAX_FILE_BYTES, NativeSource};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

/// Reserved root-level folders retain a native recovery library until trash or rollback completes.
pub(super) const RECOVERY_PREFIX: &str = "pcbcraft-deleted-part-";

/// A bounded immutable disk capture, held with the root's verified directory handle.
#[derive(Clone, Debug)]
pub struct Plan {
    removal: ItemRemoval,
    documents: Documents,
    directory: Directory,
    token: String,
}
impl Plan {
    /// Inspect the captured target without allowing callers to change the reviewed file set.
    pub fn removal(&self) -> &ItemRemoval {
        &self.removal
    }

    /// Confirmation names this exact disk snapshot rather than a mutable browser selection.
    pub fn token(&self) -> &str {
        &self.token
    }
}
/// Plan only a writable, non-reserved, diagnostic-free native folder; no records are moved.
pub fn prepare(root: &Path, key: &Key) -> Result<Plan, String> {
    if !super::writable(root) {
        return Err("Choose a writable library folder.".into());
    }
    let directory = Directory::open(root).map_err(|e| e.to_string())?;
    if !directory.matches_path(root).map_err(|e| e.to_string())? {
        return Err("Library folder changed.".into());
    }
    let (documents, problems) = super::read_documents(root)?;
    let mut source = NativeSource::load(&documents)?;
    source.add_adapter_problems(problems);
    if pcbcraft_engine::authoring::publishing::reserved_destination(source.library()) {
        return Err("Built-in library records cannot be deleted.".into());
    }
    let removal = source.item_removal(key)?;
    let token = format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(
                &serde_json::json!({"root":directory.identity().map_err(|e|e.to_string())?,"kind":removal.kind,"id":removal.id,"documents":documents})
            )
            .map_err(|e| e.to_string())?
        )
    );
    let plan = Plan { removal, documents, directory, token };
    verify(root, &plan)?;
    Ok(plan)
}
/// Revalidate all reviewed native bytes through captured parents. New records also invalidate
/// the review, so a raced-in dependent cannot silently bypass the source's relationship check.
fn verify(root: &Path, plan: &Plan) -> Result<(), String> {
    if !plan.directory.matches_path(root).map_err(|e| e.to_string())? {
        return Err("Library folder moved or was replaced; refresh before deleting.".into());
    }
    let (current, problems) = super::read_documents(root)?;
    if !problems.is_empty() || current != plan.documents {
        return Err("Library folder changed; review deletion again.".into());
    }
    for (path, text) in &plan.documents {
        let bytes = if let Some((parent, name)) = path.split_once('/') {
            plan.directory.child(parent, false).map_err(|e| e.to_string())?.ok_or("Native item directory disappeared.")?.read(name, MAX_FILE_BYTES)
        } else {
            plan.directory.read(path, MAX_FILE_BYTES)
        }
        .map_err(|e| e.to_string())?;
        if bytes.as_deref() != Some(text.as_bytes()) {
            return Err("Library contents changed through the captured directory.".into());
        }
    }
    Ok(())
}
/// Move every reviewed revision of one identity to system trash. Recovery bytes are never
/// permanently deleted: errors restore unused source paths or retain a named recovery folder.
pub fn execute(root: &Path, plan: &Plan) -> Result<NativeSource, String> {
    execute_with(root, plan, crate::trash::directory)
}
/// A testable boundary around the platform trash service retains the same lock and rollback
/// behavior for real operations, including a partial/uncertain platform outcome.
fn execute_with(root: &Path, plan: &Plan, trash: impl FnOnce(&Path) -> Result<(), String>) -> Result<NativeSource, String> {
    let lock = plan.directory.lock_file(".library-publish.pcbcraft-lock").map_err(|e| e.to_string())?;
    lock.try_lock().map_err(|e| format!("Another publisher is using this library: {e}"))?;
    let _lock = super::publishing::Lock(lock);
    verify(root, plan)?;
    let recovery = tempfile::Builder::new().prefix(RECOVERY_PREFIX).tempdir_in(root).map_err(|e| e.to_string())?.keep();
    let archive = Directory::open(&recovery).map_err(|e| e.to_string())?;
    let recovery_name = recovery.file_name().and_then(|name| name.to_str()).ok_or("Invalid recovery directory name.")?;
    let captured_archive = plan.directory.child(recovery_name, false).map_err(|e| e.to_string())?.ok_or("Recovery directory moved.")?;
    let archive_identity = archive.identity().map_err(|e| e.to_string())?;
    if !plan.directory.matches_path(root).map_err(|e| e.to_string())? || archive_identity != captured_archive.identity().map_err(|e| e.to_string())? {
        return Err("Library changed while preparing recovery; no records were moved.".into());
    }
    // Windows refuses to move or remove a directory while any handle to it is open.
    drop(captured_archive);
    let mut manifest = archive.create("library.json").map_err(|e| e.to_string())?;
    manifest.write_all(plan.documents["library.json"].as_bytes()).and_then(|_| manifest.sync_all()).map_err(|e| e.to_string())?;
    drop(manifest);
    // Rollback restores records with hard links, which FAT32 and exFAT drives don't support.
    // Refuse before any record moves rather than strand records in the recovery folder.
    if let Err(error) = archive.publish_new("library.json", &archive, HARD_LINK_PROBE).and_then(|_| archive.remove_file(HARD_LINK_PROBE)) {
        let cleanup = archive.remove_file(HARD_LINK_PROBE).and_then(|_| archive.remove_file("library.json"));
        drop(archive);
        return Err(if cleanup.and_then(|_| std::fs::remove_dir(&recovery)).is_ok() {
            format!("This library's drive can't restore records if the move to trash fails ({error}); no records were moved.")
        } else {
            format!(
                "This library's drive can't restore records if the move to trash fails ({error}); no records were moved. Remove the empty recovery folder {}.",
                recovery.display()
            )
        });
    }
    // Persist the native recovery marker and its root entry before moving any record, so a
    // later loader can diagnose interrupted staging without relying on the in-memory list.
    archive.sync().and_then(|_| plan.directory.sync()).map_err(|e| e.to_string())?;
    let mut moved = Vec::new();
    let staged = (|| {
        for path in &plan.removal.files {
            let (parent, name) = path.split_once('/').ok_or("Invalid native record path.")?;
            let source = plan.directory.child(parent, false).map_err(|e| e.to_string())?.ok_or("Native item directory disappeared.")?;
            let target = archive.child(parent, true).map_err(|e| e.to_string())?.ok_or("Could not create the recovery record directory.")?;
            let target_identity = target.identity().map_err(|e| e.to_string())?;
            let expected = plan.documents.get(path).ok_or("Missing reviewed native bytes.")?;
            source.rename(name, &target, name).map_err(|e| e.to_string())?;
            moved.push(Moved { source, parent: parent.into(), name: name.into(), target: target_identity, reviewed: expected.clone() });
            target.confirm_file(name, expected.as_bytes()).map_err(|e| e.to_string())?;
        }
        for moved in &moved {
            let target = archive.child(&moved.parent, false).map_err(|e| e.to_string())?.ok_or("Recovery record directory disappeared.")?;
            moved.source.sync().and_then(|_| target.sync()).map_err(|e| e.to_string())?;
        }
        archive.sync().and_then(|_| plan.directory.sync()).map_err(|e| e.to_string())?;
        if !plan.directory.matches_path(root).map_err(|e| e.to_string())? {
            return Err("Library moved during deletion.".into());
        }
        Ok::<_, String>(())
    })();
    if let Err(error) = staged {
        return Err(restore(archive, &archive_identity, &moved, &recovery, error));
    }
    // No handle inside the recovery folder may stay open, or Windows refuses to move it.
    drop(archive);
    if let Err(error) = trash(&recovery) {
        return match Directory::open(&recovery) {
            Ok(archive) => Err(restore(archive, &archive_identity, &moved, &recovery, error)),
            Err(_) => Err(format!("Trash completion is uncertain: {error}. Refresh the library before retrying.")),
        };
    }
    if recovery.exists() {
        let archive = Directory::open(&recovery).map_err(|e| e.to_string())?;
        return Err(restore(archive, &archive_identity, &moved, &recovery, "System trash did not remove the recovery folder".into()));
    }
    super::load(root).map_err(|e| format!("Part records were moved to trash, but refreshing the library failed: {e}"))
}
/// Never overwrite a new source file during rollback. A failed restore preserves the private
/// recovery directory for inspection instead of allowing a TempDir destructor to remove data.
/// Only the source parent stays open; the recovery side is reopened by name so that no handle
/// inside the recovery folder outlives staging (Windows can't move a folder with open handles).
/// `target` is the identity of the recovery record directory captured during staging, and
/// `reviewed` holds the record's bytes as confirmed for deletion.
struct Moved {
    source: Directory,
    parent: String,
    name: String,
    target: String,
    reviewed: String,
}
/// Temporary name inside the recovery folder used to check hard-link support before staging.
const HARD_LINK_PROBE: &str = "hard-link-check.tmp";
/// Restore only unused source names, keeping raced-in replacements and durable recovery copies.
/// Cleanup failures name the retained folder even after all reviewed records were restored.
/// Records that could not be restored, changed recovery copies and copies that could not be
/// removed are tracked separately and each named in the message (see `rollback_message`).
/// Takes the recovery handle by value and closes it before removing the emptied folder.
/// The reopened recovery folder and each record directory must still have the identity
/// captured during staging; otherwise nothing from them is published and the folder is kept,
/// so a replacement planted under the same name never reaches the library.
/// Each record is republished from the reviewed bytes held in memory, never from the recovery
/// copy, so the library only ever receives the revision that was reviewed. A recovery copy
/// that no longer matches those bytes is kept for inspection and the message names it.
fn restore(archive: Directory, archive_identity: &str, moved: &[Moved], recovery: &PathBuf, error: String) -> String {
    if archive.identity().ok().as_deref() != Some(archive_identity) {
        return format!(
            "{error}. The recovery folder {} was moved or replaced, so no records were restored. Find the moved folder and refresh before retrying.",
            recovery.display()
        );
    }
    let mut retained = false;
    let mut changed = Vec::new();
    let mut unrestored = Vec::new();
    let mut uncleaned = Vec::new();
    for (index, moved) in moved.iter().enumerate().rev() {
        let record = format!("{}/{}", moved.parent, moved.name);
        let Some(target) =
            archive.child(&moved.parent, false).ok().flatten().filter(|target| target.identity().ok().as_deref() == Some(moved.target.as_str()))
        else {
            retained = true;
            unrestored.push(record);
            continue;
        };
        if !republish(&archive, index, moved) {
            retained = true;
            unrestored.push(record);
            continue;
        }
        match target.remove_if_unchanged(&moved.name, moved.reviewed.as_bytes()) {
            Ok(Cleanup::Removed) => {}
            Ok(Cleanup::Kept(kept)) => {
                changed.push(format!("{}/{kept}", moved.parent));
                retained = true;
            }
            Err(_) => {
                uncleaned.push(record);
                retained = true;
            }
        }
    }
    if !retained {
        let parents: std::collections::BTreeSet<_> = moved.iter().map(|m| m.parent.as_str()).collect();
        for parent in parents {
            if archive.remove_dir(parent).is_err() {
                retained = true;
            }
        }
        if !retained {
            let manifest_cleanup = archive.remove_file("library.json");
            drop(archive);
            let folder_cleanup = std::fs::remove_dir(recovery);
            retained = manifest_cleanup.is_err() || folder_cleanup.is_err();
        }
    }
    rollback_message(&error, recovery, moved.len(), unrestored, changed, uncleaned, retained)
}
/// Describe a rollback result: whether all, some or none of the `total` reviewed records were
/// restored, which ones were not (`unrestored`), which recovery copies changed after review
/// and were kept (`changed`), which unchanged copies could not be removed (`uncleaned`), and where the retained recovery folder is. The original trash
/// `error` always comes first. Lists are given in reverse staging order and shown in order.
fn rollback_message(
    error: &str,
    recovery: &Path,
    total: usize,
    mut unrestored: Vec<String>,
    mut changed: Vec<String>,
    mut uncleaned: Vec<String>,
    retained: bool,
) -> String {
    unrestored.reverse();
    uncleaned.reverse();
    changed.reverse();
    let mut message = if unrestored.is_empty() {
        format!("{error}. The reviewed records were restored")
    } else if unrestored.len() == total {
        format!(
            "{error}. No reviewed records were restored, because their names were taken, their recovery folders changed or writing them failed: {}",
            unrestored.join(", ")
        )
    } else {
        format!(
            "{error}. Only some reviewed records were restored. These were not, because their names were taken, their recovery folders changed or writing them failed: {}",
            unrestored.join(", ")
        )
    };
    if !uncleaned.is_empty() {
        message.push_str(&format!(". These recovery copies could not be removed and were kept: {}", uncleaned.join(", ")));
    }
    if !changed.is_empty() {
        message.push_str(&format!(". These recovery copies changed after the deletion was reviewed and were kept: {}", changed.join(", ")));
    }
    if retained {
        message.push_str(&format!(". Recovery folder retained at {}. Refresh before retrying.", recovery.display()));
    } else {
        message.push_str("; refresh before retrying.");
    }
    message
}
/// Write the reviewed bytes from memory to an unused staging file in the recovery folder and
/// hard-link it under the record's library name, the same way publishing stages a revision.
/// Returns `false` without touching the library when staging fails or the name is taken.
/// A staging file that can't be removed stays in the recovery folder, which then is retained.
fn republish(archive: &Directory, index: usize, moved: &Moved) -> bool {
    let staged = format!("restore-{index}.pending");
    let Ok(mut file) = archive.create(&staged) else { return false };
    let written = file.write_all(moved.reviewed.as_bytes()).and_then(|_| file.sync_all());
    drop(file);
    let published = written.is_ok() && archive.publish_new(&staged, &moved.source, &moved.name).is_ok() && moved.source.sync().is_ok();
    let _ = archive.remove_file(&staged);
    published
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::{
        authoring::publishing::Publication,
        library::{parts::Reference, sources::Catalog},
        part_authoring::{Record, ReferenceField, Session},
    };
    use std::sync::Arc;
    /// Build original records through the production authoring and immutable publisher, with
    /// two revisions of the target and a separate item that deletion must leave untouched.
    #[allow(clippy::unwrap_used, clippy::panic)]
    fn fixture() -> (tempfile::TempDir, PathBuf, Key) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let manifest = pcbcraft_engine::authoring::publishing::new_library("delete-test", "Delete test", "MIT OR Apache-2.0").unwrap();
        super::super::publishing::create(&root, &manifest).unwrap();
        let catalog = Catalog::bundled();
        let record = Record::new_part(None)
            .unwrap()
            .select_reference(
                &ReferenceField::NewPackage { package: "physical".into() },
                Some(Reference { library: "basic-components".into(), id: "header-1x02-254".into(), revision: 3 }),
                &catalog,
            )
            .unwrap();
        let mut session = Session::new(record, false).unwrap();
        let first = session.prepare(&catalog, &manifest, 0, false, false).unwrap();
        super::super::publishing::publish(&root, &first).unwrap();
        session.confirm(&first);
        let mut record = session.record().clone();
        let Record::Part(part) = &mut record else { panic!() };
        part.name = "Reviewed physical part".into();
        session.replace(session.revision(), record).unwrap();
        let second = session.prepare(&catalog, &manifest, 1, false, false).unwrap();
        super::super::publishing::publish(&root, &second).unwrap();
        let unrelated = Session::new(Record::new_part(None).unwrap(), false).unwrap().prepare(&catalog, &manifest, 0, false, false).unwrap();
        super::super::publishing::publish(&root, &unrelated).unwrap();
        let r = second.reference();
        (temp, root, Key { library: r.library, id: r.id, revision: r.revision, kind: pcbcraft_engine::library::sources::Kind::Part })
    }
    /// A successful removal includes all target revisions but no shared dependency or other item.
    #[test]
    fn deletion_is_source_local_and_keeps_unrelated_records() {
        let (_temp, root, key) = fixture();
        let before = super::super::read_documents(&root).unwrap().0;
        let plan = prepare(&root, &key).unwrap();
        assert_eq!(plan.removal.files.len(), 2);
        let after = execute_with(&root, &plan, |archive| {
            assert_eq!(std::fs::read_dir(archive).unwrap().count(), 2);
            std::fs::remove_dir_all(archive).map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(after.items().len(), 1);
        assert!(after.items().iter().all(|item| item.key.id != key.id));
        let actual = super::super::read_documents(&root).unwrap().0;
        for (path, bytes) in before.iter().filter(|(path, _)| !plan.removal.files.contains(path)) {
            assert_eq!(&actual[path], bytes);
        }
    }
    /// Trash failure restores exact native bytes, while source edits after review reject before
    /// the trash callback runs. The shared publisher lock also refuses overlap rather than waiting.
    #[test]
    fn failed_trash_changed_files_and_publication_lock_preserve_data() {
        let (_temp, root, key) = fixture();
        let before = super::super::read_documents(&root).unwrap().0;
        let plan = prepare(&root, &key).unwrap();
        assert!(execute_with(&root, &plan, |_| Err("Simulated unavailable trash".into())).unwrap_err().contains("restored"));
        assert_eq!(super::super::read_documents(&root).unwrap().0, before);
        let lock = plan.directory.lock_file(".library-publish.pcbcraft-lock").unwrap();
        lock.try_lock().unwrap();
        assert!(execute_with(&root, &plan, |_| panic!("must not trash")).unwrap_err().contains("publisher"));
        drop(lock);
        let path = &plan.removal.files[0];
        std::fs::write(root.join(path), format!("{}\n", before[path])).unwrap();
        assert!(execute_with(&root, &plan, |_| panic!("must not trash")).unwrap_err().contains("changed"));
    }
    /// Rollback never overwrites a raced-in replacement. Original bytes remain in the private
    /// recovery directory when restoring that source name would destroy newer content.
    #[test]
    fn rollback_collision_retains_recovery_and_never_overwrites() {
        let (_temp, root, key) = fixture();
        let plan = prepare(&root, &key).unwrap();
        let collision = root.join(&plan.removal.files[0]);
        let error = execute_with(&root, &plan, |_| {
            std::fs::write(&collision, "external replacement").unwrap();
            Err("Simulated trash failure".into())
        })
        .unwrap_err();
        assert_eq!(std::fs::read_to_string(collision).unwrap(), "external replacement");
        assert!(error.contains("Recovery folder retained"));
        let recovery = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.file_name().unwrap().to_str().unwrap().starts_with("pcbcraft-deleted-part-"))
            .unwrap();
        assert_eq!(super::super::load(&recovery).unwrap().items().len(), 1);
    }
    /// Rollback publishes only from the recovery folders staging created. A same-named
    /// replacement of the whole recovery folder, or of one record directory inside it, is
    /// never published into the library, and the reviewed bytes stay where they were moved.
    #[test]
    fn rollback_ignores_replaced_recovery_folders() {
        for whole_folder in [true, false] {
            let (temp, root, key) = fixture();
            let plan = prepare(&root, &key).unwrap();
            let path = plan.removal.files[0].clone();
            let (parent, _) = path.split_once('/').unwrap();
            let moved_away = temp.path().join("moved-away");
            let error = execute_with(&root, &plan, |archive| {
                let replaced = if whole_folder { archive.to_path_buf() } else { archive.join(parent) };
                std::fs::rename(&replaced, &moved_away).unwrap();
                let planted = archive.join(&path);
                std::fs::create_dir_all(planted.parent().unwrap()).unwrap();
                std::fs::write(&planted, "planted replacement").unwrap();
                Err("Simulated trash failure".into())
            })
            .unwrap_err();
            assert!(!root.join(&path).exists(), "{error}");
            assert!(error.contains("Simulated trash failure"));
            assert!(error.contains(if whole_folder { "moved or replaced" } else { "Recovery folder retained" }));
            let kept = if whole_folder { moved_away.join(&path) } else { moved_away.join(path.split_once('/').unwrap().1) };
            assert_eq!(std::fs::read_to_string(kept).unwrap(), plan.documents[&path]);
        }
    }
    /// A staged record edited in place, with its record directory left intact, never reaches
    /// the library: rollback republishes the reviewed bytes, keeps the changed copy in the
    /// recovery folder and names it in the message. The unchanged record is restored as usual.
    #[test]
    fn rollback_keeps_records_changed_after_review_in_recovery() {
        let (_temp, root, key) = fixture();
        let plan = prepare(&root, &key).unwrap();
        let changed = plan.removal.files[0].clone();
        let unchanged = plan.removal.files[1].clone();
        let mut recovery = PathBuf::new();
        let error = execute_with(&root, &plan, |archive| {
            recovery = archive.to_path_buf();
            let mut file = std::fs::OpenOptions::new().append(true).open(archive.join(&changed)).unwrap();
            file.write_all(
                b"
",
            )
            .unwrap();
            Err("Simulated trash failure".into())
        })
        .unwrap_err();
        assert!(error.contains("Simulated trash failure"), "{error}");
        assert!(error.contains("changed after the deletion was reviewed"), "{error}");
        assert!(error.contains(&changed), "{error}");
        assert_eq!(std::fs::read_to_string(root.join(&changed)).unwrap(), plan.documents[&changed]);
        assert_eq!(
            std::fs::read_to_string(recovery.join(&changed)).unwrap(),
            format!(
                "{}
",
                plan.documents[&changed]
            )
        );
        assert_eq!(std::fs::read_to_string(root.join(&unchanged)).unwrap(), plan.documents[&unchanged]);
        assert!(!recovery.join(&unchanged).exists());
    }
    /// When one record can't be restored because its name was taken and another record's
    /// recovery copy changed, the message says that only some records were restored, names
    /// both records and the retained folder, and keeps the original trash error (#712).
    #[test]
    fn rollback_reports_partial_restoration() {
        let (_temp, root, key) = fixture();
        let plan = prepare(&root, &key).unwrap();
        let taken = plan.removal.files[0].clone();
        let changed = plan.removal.files[1].clone();
        let mut recovery = PathBuf::new();
        let error = execute_with(&root, &plan, |archive| {
            recovery = archive.to_path_buf();
            std::fs::write(root.join(&taken), "external replacement").unwrap();
            std::fs::OpenOptions::new()
                .append(true)
                .open(archive.join(&changed))
                .unwrap()
                .write_all(
                    b"
",
                )
                .unwrap();
            Err("Simulated trash failure".into())
        })
        .unwrap_err();
        assert!(error.starts_with("Simulated trash failure"), "{error}");
        assert!(error.contains("Only some reviewed records were restored"), "{error}");
        assert!(
            error
                .contains(&format!("These were not, because their names were taken, their recovery folders changed or writing them failed: {taken}")),
            "{error}"
        );
        assert!(error.contains(&format!("changed after the deletion was reviewed and were kept: {changed}")), "{error}");
        assert!(error.contains("Recovery folder retained"), "{error}");
        assert!(!error.contains("The reviewed records were restored"), "{error}");
        assert_eq!(std::fs::read_to_string(root.join(&taken)).unwrap(), "external replacement");
        assert_eq!(std::fs::read_to_string(recovery.join(&taken)).unwrap(), plan.documents[&taken]);
        assert_eq!(std::fs::read_to_string(root.join(&changed)).unwrap(), plan.documents[&changed]);
        assert_eq!(
            std::fs::read_to_string(recovery.join(&changed)).unwrap(),
            format!(
                "{}
",
                plan.documents[&changed]
            )
        );
    }
    /// The message counts restored records: all, some or none, and lists those not restored.
    #[test]
    fn rollback_message_counts_restored_records() {
        let folder = Path::new("recovery");
        let all = rollback_message("Failed", folder, 2, vec![], vec![], vec![], false);
        assert_eq!(all, "Failed. The reviewed records were restored; refresh before retrying.");
        let some = rollback_message("Failed", folder, 2, vec!["b/2.json".into()], vec![], vec!["a/1.json".into()], true);
        assert!(some.starts_with("Failed. Only some reviewed records were restored. These were not"), "{some}");
        assert!(some.contains("These recovery copies could not be removed and were kept: a/1.json"), "{some}");
        assert!(some.ends_with(&format!("a/1.json. Recovery folder retained at {}. Refresh before retrying.", folder.display())), "{some}");
        let none = rollback_message("Failed", folder, 2, vec!["b/2.json".into(), "a/1.json".into()], vec![], vec![], true);
        assert!(none.contains("No reviewed records were restored"), "{none}");
        assert!(none.contains("a/1.json, b/2.json"), "{none}");
    }
    /// On Windows a recovery copy another process holds open for writing is never removed,
    /// because its bytes could still change after the comparison. The library still gets the
    /// reviewed bytes and the recovery folder is retained.
    #[cfg(windows)]
    #[test]
    fn rollback_keeps_recovery_copies_open_for_writing() {
        let (_temp, root, key) = fixture();
        let plan = prepare(&root, &key).unwrap();
        let held = plan.removal.files[0].clone();
        let mut recovery = PathBuf::new();
        let mut writer = None;
        let error = execute_with(&root, &plan, |archive| {
            recovery = archive.to_path_buf();
            writer = Some(std::fs::OpenOptions::new().write(true).open(archive.join(&held)).unwrap());
            Err("Simulated trash failure".into())
        })
        .unwrap_err();
        drop(writer);
        assert!(error.contains("Recovery folder retained"), "{error}");
        assert_eq!(std::fs::read_to_string(root.join(&held)).unwrap(), plan.documents[&held]);
        assert_eq!(std::fs::read_to_string(recovery.join(&held)).unwrap(), plan.documents[&held]);
    }
    /// Root replacement and record symlinks cannot redirect a reviewed operation to another folder.
    #[cfg(unix)]
    #[test]
    fn replaced_root_and_symlinked_record_are_rejected() {
        let (temp, root, key) = fixture();
        let plan = prepare(&root, &key).unwrap();
        let moved = temp.path().join("moved");
        std::fs::rename(&root, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &root).unwrap();
        assert!(execute_with(&root, &plan, |_| panic!("must not trash")).is_err());
        std::fs::remove_file(&root).unwrap();
        std::fs::rename(&moved, &root).unwrap();
        let outside = temp.path().join("outside");
        std::fs::write(&outside, "preserved").unwrap();
        let file = root.join(&plan.removal.files[0]);
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&outside, &file).unwrap();
        assert!(execute_with(&root, &plan, |_| panic!("must not trash")).is_err());
        assert_eq!(std::fs::read_to_string(outside).unwrap(), "preserved");
    }
    /// Native dependency checks also run against disk, independent of the UI catalog cache.
    #[test]
    fn orderable_reference_blocks_generic_deletion() {
        let (_temp, root, key) = fixture();
        let mut catalog = Catalog::bundled();
        catalog.install("local", Arc::new(super::super::load(&root).unwrap())).unwrap();
        let reference = Reference { library: key.library.clone(), id: key.id.clone(), revision: key.revision };
        let mut record = Record::new_orderable(&catalog, reference).unwrap();
        let Record::Orderable(m) = &mut record else { panic!() };
        m.manufacturer = "Test maker".into();
        m.mpn = "REFERENCES-TARGET".into();
        let manifest = super::super::publishing::read_manifest(&root).unwrap();
        let prepared = Session::new(record, false).unwrap().prepare(&catalog, &manifest, 0, false, false).unwrap();
        super::super::publishing::publish(&root, &prepared).unwrap();
        assert!(prepare(&root, &key).unwrap_err().contains("referenced"));
        let mut other = Catalog::bundled();
        other.install("parts", Arc::new(super::super::load(&root).unwrap())).unwrap();
        assert!(other.item_removal("parts", &key).unwrap_err().contains("referenced"));
        let mpn = Key {
            library: prepared.reference().library,
            id: prepared.reference().id,
            revision: 1,
            kind: pcbcraft_engine::library::sources::Kind::ManufacturerPart,
        };
        let mpn_plan = prepare(&root, &mpn).unwrap();
        assert_eq!(mpn_plan.removal.files.len(), 1);
    }
    /// Review tokens bind the actual directory and item, even when folder contents are identical.
    #[test]
    fn tokens_bind_root_and_target() {
        let (_temp, root, key) = fixture();
        let first = prepare(&root, &key).unwrap();
        let other = super::super::load(&root).unwrap().items().iter().find(|item| item.key.id != key.id).unwrap().key.clone();
        assert_ne!(first.token(), prepare(&root, &other).unwrap().token());
        let copy = root.parent().unwrap().join("copy");
        std::fs::create_dir(&copy).unwrap();
        for (path, text) in &first.documents {
            let destination = copy.join(path);
            std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
            std::fs::write(destination, text).unwrap();
        }
        assert_ne!(first.token(), prepare(&copy, &key).unwrap().token());
    }
    /// A dependent in another loaded library blocks deletion too, while built-ins and shared
    /// assets remain outside the removal contract.
    #[test]
    fn catalog_blocks_cross_source_references_and_builtin_assets() {
        let (temp, root, key) = fixture();
        let mut catalog = Catalog::bundled();
        catalog.install("local", Arc::new(super::super::load(&root).unwrap())).unwrap();
        let removal = catalog.item_removal("local", &key).unwrap();
        let reference = Reference { library: key.library.clone(), id: key.id.clone(), revision: key.revision };
        let mut record = Record::new_orderable(&catalog, reference).unwrap();
        let Record::Orderable(m) = &mut record else { panic!() };
        m.manufacturer = "Other maker".into();
        m.mpn = "DEPENDENT".into();
        let manifest = pcbcraft_engine::authoring::publishing::new_library("other-delete-test", "Other", "MIT OR Apache-2.0").unwrap();
        let other = temp.path().join("other");
        super::super::publishing::create(&other, &manifest).unwrap();
        let publication = Session::new(record, false).unwrap().prepare(&catalog, &manifest, 0, false, false).unwrap();
        super::super::publishing::publish(&other, &publication).unwrap();
        catalog.install("other", Arc::new(super::super::load(&other).unwrap())).unwrap();
        assert!(catalog.check_item_removal(&removal).unwrap_err().contains("referenced"));
        assert!(catalog.item_removal("local", &key).unwrap_err().contains("referenced"));
        let asset = catalog
            .source_items("bundled-basic-components")
            .iter()
            .find(|item| item.key.kind == pcbcraft_engine::library::sources::Kind::Footprint)
            .unwrap()
            .key
            .clone();
        assert!(catalog.item_removal("bundled-basic-components", &asset).is_err());
        assert!(super::super::load(&root).unwrap().item_removal(&asset).is_err());
    }
    /// Exercise the real Windows Recycle Bin (#630, #707). Reached through a UNC path, the
    /// library has no Recycle Bin: deletion fails with a clear error and every record is restored
    /// in place. Through the local path the reviewed records go to the Recycle Bin as one native
    /// recovery library. Run on demand:
    /// `cargo test -p pcbcraft-storage -- --ignored windows_recycle_bin`. Needs `\\localhost\C$`.
    #[cfg(windows)]
    #[test]
    #[ignore = r"uses the real Recycle Bin and the administrative share \\localhost\C$"]
    fn windows_recycle_bin_or_restored_records() {
        let (_temp, root, key) = fixture();
        let before = super::super::read_documents(&root).unwrap().0;
        let local = root.to_str().unwrap();
        let unc = PathBuf::from(format!(r"\\localhost\{}${}", &local[..1], &local[2..]));
        let plan = prepare(&unc, &key).unwrap();
        let error = execute(&unc, &plan).unwrap_err();
        assert!(error.contains("Recycle Bin") && error.contains("restored"), "{error}");
        assert_eq!(super::super::read_documents(&root).unwrap().0, before);
        assert!(super::super::load(&root).unwrap().problems().is_empty());
        let plan = prepare(&root, &key).unwrap();
        let after = execute(&root, &plan).unwrap();
        assert_eq!(after.items().len(), 1);
        for path in &plan.removal.files {
            assert!(!root.join(path).exists());
        }
    }
    /// Exercise the real Linux trash adapter using only a test-owned isolated XDG trash folder.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires the host gio trash service"]
    fn isolated_gio_trash_preserves_native_recovery_records() {
        let (temp, root, key) = fixture();
        let plan = prepare(&root, &key).unwrap();
        let xdg = temp.path().join("xdg");
        std::fs::create_dir(&xdg).unwrap();
        let after = execute_with(&root, &plan, |archive| {
            let mut command = std::process::Command::new("gio");
            command.arg("trash").arg("--").arg(archive).env("XDG_DATA_HOME", &xdg);
            let status = crate::trash::wait_for_trash(&mut command, std::time::Duration::from_secs(10))?;
            if status.success() { Ok(()) } else { Err("gio failed".into()) }
        })
        .unwrap();
        assert_eq!(after.items().len(), 1);
        let trashed = std::fs::read_dir(xdg.join("Trash/files")).unwrap().next().unwrap().unwrap().path();
        let restored = super::super::load(&trashed).unwrap();
        assert_eq!(restored.items().len(), 2);
        for path in &plan.removal.files {
            assert_eq!(std::fs::read_to_string(trashed.join(path)).unwrap(), plan.documents[path]);
        }
    }
    /// Simulate termination after staging without executing the ordinary error rollback. A
    /// fresh load must expose the recovery folder and retain every original revision there.
    #[test]
    fn interrupted_staging_is_visible_on_reload_and_blocks_writes() {
        let (_temp, root, key) = fixture();
        let plan = prepare(&root, &key).unwrap();
        let result = std::panic::catch_unwind(|| execute_with(&root, &plan, |_| panic!("simulated termination")));
        assert!(result.is_err());
        let loaded = super::super::load(&root).unwrap();
        assert!(loaded.problems().iter().any(|problem| problem.contains("Pending part-deletion recovery")));
        let recovery = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.file_name().unwrap().to_str().unwrap().starts_with(RECOVERY_PREFIX))
            .unwrap();
        assert_eq!(super::super::load(&recovery).unwrap().items().len(), 2);
        for path in &plan.removal.files {
            assert_eq!(std::fs::read_to_string(recovery.join(path)).unwrap(), plan.documents[path]);
        }
        assert!(prepare(&root, loaded.items().first().map(|item| &item.key).unwrap()).unwrap_err().contains("diagnostics"));
        let manifest = super::super::publishing::read_manifest(&root).unwrap();
        let publication =
            Session::new(Record::new_part(None).unwrap(), false).unwrap().prepare(&Catalog::bundled(), &manifest, 0, false, false).unwrap();
        assert!(super::super::publishing::publish(&root, &publication).unwrap_err().to_string().contains("diagnostics"));
        // Resolve the pending operation by restoring the original native files explicitly.
        for path in &plan.removal.files {
            std::fs::rename(recovery.join(path), root.join(path)).unwrap();
        }
        std::fs::remove_dir_all(&recovery).unwrap();
        assert!(super::super::load(&root).unwrap().problems().is_empty());
    }
    /// Even after record restoration succeeds, failed metadata or directory cleanup must name
    /// the retained folder while preserving the original trash failure and external contents.
    #[test]
    fn cleanup_failures_report_retained_folder_and_original_error() {
        for marker_failure in [true, false] {
            let (_temp, root, key) = fixture();
            let before = super::super::read_documents(&root).unwrap().0;
            let plan = prepare(&root, &key).unwrap();
            let error = execute_with(&root, &plan, |archive| {
                if marker_failure {
                    std::fs::remove_file(archive.join("library.json")).unwrap();
                    std::fs::create_dir(archive.join("library.json")).unwrap();
                } else {
                    std::fs::write(archive.join("external-note"), "preserved external contents").unwrap();
                }
                Err("Simulated trash failure".into())
            })
            .unwrap_err();
            let recovery = std::fs::read_dir(&root)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| path.file_name().unwrap().to_str().unwrap().starts_with(RECOVERY_PREFIX))
                .unwrap();
            assert!(error.contains("Simulated trash failure"));
            assert!(error.contains("Recovery folder retained"));
            assert!(error.contains(recovery.to_str().unwrap()));
            assert_eq!(super::super::read_documents(&root).unwrap().0, before);
            assert!(super::super::load(&root).unwrap().problems().iter().any(|problem| problem.contains("Pending part-deletion recovery")));
            if marker_failure {
                assert!(recovery.join("library.json").is_dir());
            } else {
                assert_eq!(std::fs::read_to_string(recovery.join("external-note")).unwrap(), "preserved external contents");
            }
        }
    }
}
