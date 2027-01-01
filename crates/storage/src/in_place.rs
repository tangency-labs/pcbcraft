//! Open a native project with the baseline its next in-place Save checks, and write a snapshot
//! back to it or to a new destination with the fewest changed bytes. The desktop file worker
//! and the headless CLI share this one implementation; dialogs, dirty state and messages stay
//! with each host.
//!
//! No lock is held between operations. Each save takes the folder's or archive's writer lock
//! only while it checks the baseline and publishes, so another writer that changed the project
//! since it was opened or last saved makes the save fail and leaves the files as they were.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use pcbcraft_engine::{
    Project,
    persistence::{
        Documents, ENTRY_POINT, Encoding, decode_documents, decode_packed, encode_deflated_packed_documents, encode_documents,
        encode_packed_documents, has_current_write_formats, read_bytes, retain_unchanged_documents,
    },
};

/// A project location and the exact state last read from or written to it: the baseline the
/// next in-place save compares the disk against and keeps unchanged bytes from.
#[derive(Clone, Debug)]
pub struct Baseline {
    path: PathBuf,
    /// The archive's exact bytes; empty for a folder.
    bytes: Arc<[u8]>,
    encoding: Encoding,
    /// The readable documents; `None` only before a new destination's first publication.
    documents: Option<Arc<Documents>>,
    needs_manifest: bool,
    needs_upgrade: bool,
    deflated: bool,
    /// The documents of this session's own folder save that failed after publishing its
    /// recovery journal. The next save also accepts a folder holding exactly these (#1046).
    committed: Option<Arc<Documents>>,
}

/// A refused or failed [`Baseline::save`]. The write may be unpublished, already complete,
/// or pending recovery from a published journal that the next open or save completes.
#[derive(Debug)]
pub struct SaveError {
    message: String,
    retry: Option<Baseline>,
}

impl SaveError {
    /// What went wrong, for the person saving.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The baseline to keep in place of the one that failed, when the failure came after this
    /// save published its recovery journal. It still pairs with the same `previous` snapshot,
    /// but its next save also accepts the folder this save's recovery completes. `None` means
    /// keep the baseline that was used.
    pub fn retry(&self) -> Option<&Baseline> {
        self.retry.as_ref()
    }

    /// Split into the message and the [`Self::retry`] baseline.
    pub fn into_parts(self) -> (String, Option<Baseline>) {
        (self.message, self.retry)
    }
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl From<String> for SaveError {
    /// A failure that leaves nothing to reconcile: keep the baseline that was used.
    fn from(message: String) -> Self {
        Self { message, retry: None }
    }
}

impl Baseline {
    /// The normalized project folder or `.pc` archive.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// [`Encoding::Zip`] for a `.pc` archive, [`Encoding::Json`] for a project folder.
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// The documents read or written last, when known.
    pub fn documents(&self) -> Option<&Documents> {
        self.documents.as_deref()
    }

    /// The archive's exact bytes; empty for a folder.
    pub fn bytes(&self) -> &Arc<[u8]> {
        &self.bytes
    }

    /// Whether the archive lacks a current manifest, which its next save adds.
    pub fn needs_manifest(&self) -> bool {
        self.needs_manifest
    }

    /// Whether the next save to this location performs a first-time container, entry-point,
    /// layout or document-format upgrade, even for an unchanged snapshot.
    pub fn needs_upgrade(&self) -> bool {
        self.needs_upgrade
    }

    /// Write `snapshot` back to this location and return the saved snapshot with the baseline
    /// that replaces this one. `previous` is the snapshot this baseline was read or saved as;
    /// documents the edit left unchanged keep their exact bytes, and when `snapshot` is
    /// `previous` and needs no upgrade nothing is written at all. The project's layout is
    /// prepared as on its first save, so the returned snapshot may differ from `snapshot` in
    /// storage metadata only.
    ///
    /// A folder is published through the journaled folder save and an archive is staged and
    /// atomically replaced; both refuse when the disk no longer matches this baseline, leaving
    /// the files as they were. `checkpoint` is called at each publication phase and an error
    /// from it stops the save, as an interruption would. This baseline is never changed. On
    /// failure the caller keeps it, or the [`SaveError::retry`] baseline when a folder save
    /// failed after publishing its journal: recovery then completes that save's documents, and
    /// the retry baseline lets the next save accept them as this session's own (#1046).
    pub fn save(
        &self,
        snapshot: Arc<Project>,
        previous: Option<&Arc<Project>>,
        checkpoint: &mut impl FnMut(&str) -> Result<(), String>,
    ) -> Result<(Arc<Project>, Baseline), SaveError> {
        self.save_inner(snapshot, previous, false, checkpoint).map(|(snapshot, target, _)| (snapshot, target))
    }

    /// Write `snapshot` back to this location like [`Self::save`], and when an existing archive
    /// is replaced return a temporary sibling hard link to the published file (not an open
    /// handle) so a background history writer can verify identity before rotating a `.bak` copy.
    /// A failed hard link skips only the witness, never the project save.
    pub fn save_with_witness(
        &self,
        snapshot: Arc<Project>,
        previous: Option<&Arc<Project>>,
        checkpoint: &mut impl FnMut(&str) -> Result<(), String>,
    ) -> Result<(Arc<Project>, Baseline, Option<tempfile::TempPath>), SaveError> {
        self.save_inner(snapshot, previous, true, checkpoint)
    }

    /// Shared publication path for [`Self::save`] and [`Self::save_with_witness`].
    fn save_inner(
        &self,
        snapshot: Arc<Project>,
        previous: Option<&Arc<Project>>,
        create_witness: bool,
        checkpoint: &mut impl FnMut(&str) -> Result<(), String>,
    ) -> Result<(Arc<Project>, Baseline, Option<tempfile::TempPath>), SaveError> {
        let mut target = self.clone();
        // After a published failure the folder holds the committed layout, so plan against it;
        // retained bytes still come from `documents`, which pairs with `previous`.
        let layout = target.committed.as_deref().or(target.documents.as_deref());
        let snapshot = crate::layout::prepare(snapshot, (target.encoding == Encoding::Json).then_some(target.path.as_path()), layout)?;
        let unchanged = previous.is_some_and(|old| Arc::ptr_eq(old, &snapshot));
        let witness = if target.encoding == Encoding::Zip {
            let bytes = if unchanged && !target.needs_upgrade {
                target.bytes.clone()
            } else {
                let documents = working_documents(&snapshot, previous, target.documents.as_deref())?;
                let bytes = pack(documents.clone(), target.deflated)?;
                target.documents = Some(Arc::new(documents));
                Arc::from(bytes)
            };
            let witness = publish(&target.path, previous.map(|_| target.bytes.as_ref()), &bytes, create_witness, checkpoint)?;
            target.needs_manifest = false;
            target.needs_upgrade = false;
            target.bytes = bytes;
            witness
        } else {
            let documents = working_documents(&snapshot, previous, target.documents.as_deref())?;
            if let Err(failure) =
                crate::folder::save_after(&target.path, target.documents.as_deref(), target.committed.as_deref(), &documents, checkpoint)
            {
                let retry = failure.published.then(|| Baseline { committed: Some(Arc::new(documents)), ..self.clone() });
                return Err(SaveError { message: failure.message, retry });
            }
            target.needs_upgrade = false;
            target.documents = Some(Arc::new(documents));
            target.committed = None;
            None
        };
        Ok((snapshot, target, witness))
    }

    /// Take the archive's writer lock, for a caller that must keep the published archive from
    /// changing while it finishes, such as moving the archived folder to Trash. Hold the
    /// returned guard until done; the lock is released when it is dropped.
    pub fn lock_archive(&self) -> Result<crate::LockedFile, String> {
        lock_archive(&self.path)
    }

    /// Whether the archive on disk still holds exactly this baseline's bytes. A missing archive
    /// does not; an unreadable one is an error.
    pub fn archive_unchanged(&self) -> Result<bool, String> {
        Ok(existing(&self.path)?.as_deref() == Some(self.bytes.as_ref()))
    }
}

/// Whether first Save would add missing storage layout or sheet-occurrence metadata.
fn snapshot_needs_layout_upgrade(snapshot: &Project) -> bool {
    snapshot.layout_root().is_none() || !snapshot.has_sheet_occurrences()
}

/// Read a project folder, its `project.json` or `project.pc` entry point, or a `.pc` archive,
/// and return the decoded snapshot exactly as saved with its [`Baseline`]. Opening upgrades
/// such as [`pcbcraft_engine::persistence::prepare_opened`] are the caller's: keep the returned
/// snapshot as the next save's `previous`. Nameless paths (`..`, filesystem roots) are
/// canonicalized; other paths keep their name under a canonical parent. A folder save
/// interrupted earlier is recovered under the writer lock first, and the lock is released
/// before returning. Unsupported layouts and unreadable or invalid documents are errors.
pub fn open(path: &Path) -> Result<(Arc<Project>, Baseline), String> {
    open_using(path, |root| open_folder(root, None))
}

/// Open as for [`open`], retaining the directory used to read split documents for later output checks.
/// Packed archives have no project folder.
///
/// # Errors
/// Also refuses a split project whose directory or payloads cannot be confirmed during the read.
pub fn open_for_export(path: &Path) -> Result<(Arc<Project>, Baseline, Option<crate::SessionFolder>), String> {
    let mut folder = None;
    let (project, baseline) = open_using(path, |root| {
        let binding = crate::PreviewFolder::for_project(root).map_err(|error| error.to_string())?;
        let opened = open_folder(root, Some(&binding))?;
        folder = Some(binding.into_session().map_err(|error| error.to_string())?);
        Ok(opened)
    })?;
    Ok((project, baseline, folder))
}

/// Route directory and entry-point forms through the same caller-selected split reader.
fn open_using(path: &Path, open_folder: impl FnOnce(&Path) -> Result<(Arc<Project>, Baseline), String>) -> Result<(Arc<Project>, Baseline), String> {
    let path = if path.file_name().is_none() {
        fs::canonicalize(path).map(crate::plain_path_if_equivalent).map_err(|error| error.to_string())?
    } else {
        normalize(path)?
    };
    // Keep old recent-history entry paths usable after successful entry-point migration.
    if path.file_name().is_some_and(|name| name == "project.pc")
        && matches!(fs::symlink_metadata(&path), Err(e) if e.kind() == io::ErrorKind::NotFound)
        && let Some(root) = path.parent()
        && root.join(ENTRY_POINT).try_exists().map_err(|e| e.to_string())?
    {
        return open_folder(root);
    }
    if path.file_name().is_some_and(|name| name == ENTRY_POINT || name == "project.pc")
        && let Some(root) = path.parent()
        && root.join(".pcbcraft-save").try_exists().map_err(|e| e.to_string())?
    {
        return open_folder(root);
    }
    if fs::symlink_metadata(&path).map_err(|e| e.to_string())?.is_dir() {
        return open_folder(&path);
    }
    // A folder entry point has one fixed name; other files must be complete ZIP packages.
    let bytes = read(&path).map_err(|error| format!("Could not read project {}: {error}", path.display()))?;
    let encoding = Encoding::detect(&bytes);
    if encoding == Encoding::Json {
        if path.file_name().is_some_and(|name| name == ENTRY_POINT || name == "project.pc") {
            return open_folder(path.parent().ok_or("Project has no parent folder")?);
        }
        return Err(pcbcraft_engine::persistence::UNSUPPORTED_PROJECT_LAYOUT.to_owned());
    }
    let packed = decode_packed(&bytes)?;
    let needs_upgrade =
        packed.needs_manifest || !has_current_write_formats(&packed.documents, &packed.project) || snapshot_needs_layout_upgrade(&packed.project);
    let baseline = Baseline {
        path,
        bytes: bytes.into(),
        encoding,
        documents: Some(Arc::new(packed.documents)),
        needs_manifest: packed.needs_manifest,
        needs_upgrade,
        deflated: packed.deflated,
        committed: None,
    };
    Ok((packed.project, baseline))
}

/// Read and cross-validate all folder documents before returning an adoptable snapshot.
fn open_folder(root: &Path, binding: Option<&crate::PreviewFolder>) -> Result<(Arc<Project>, Baseline), String> {
    let (documents, migrated_documents) = crate::folder::load_for_edit(root, binding)?;
    let snapshot = decode_documents(&documents)?;
    let needs_upgrade = migrated_documents || !has_current_write_formats(&documents, &snapshot) || snapshot_needs_layout_upgrade(&snapshot);
    let baseline = Baseline {
        path: root.to_owned(),
        bytes: Arc::from([]),
        encoding: Encoding::Json,
        documents: Some(Arc::new(documents)),
        needs_manifest: false,
        needs_upgrade,
        deflated: false,
        committed: None,
    };
    Ok((snapshot, baseline))
}

/// Replace the archive at `path` with `bytes` as an in-place Save does, for a caller that wrote
/// the new archive itself, such as a merge. The archive must still hold exactly `expected`: under
/// its writer lock the new file is staged beside it with the old file's permissions, the archive
/// is compared again, and the new file is renamed over it. A held lock, a changed or missing
/// archive or a failed write is an error and leaves the old archive in place.
pub fn replace_archive(path: &Path, expected: &[u8], bytes: &[u8]) -> Result<(), String> {
    publish(path, Some(expected), bytes, false, &mut |_| Ok(())).map(|_| ())
}

/// Publish `snapshot` at a new `path`, which must not hold a project yet: a `.pc` archive for
/// [`Encoding::Zip`], else a project folder. Documents unchanged since `previous` (a snapshot
/// and the baseline it was read or saved with) keep their exact bytes. A `deflated` archive is
/// compressed and decoded again before publication to check that it reproduces the documents.
/// The layout is prepared as on a first save; the prepared snapshot and the new location's
/// baseline are returned. An existing archive or non-empty folder is refused and never replaced.
pub fn create(
    snapshot: Arc<Project>,
    previous: Option<(&Arc<Project>, &Baseline)>,
    path: PathBuf,
    encoding: Encoding,
    deflated: bool,
) -> Result<(Arc<Project>, Baseline), String> {
    let mut target =
        Baseline { path, bytes: Arc::from([]), encoding, documents: None, needs_manifest: false, needs_upgrade: false, deflated, committed: None };
    let snapshot = crate::layout::prepare(snapshot, (target.encoding == Encoding::Json).then_some(target.path.as_path()), None)?;
    let documents = working_documents(&snapshot, previous.map(|(old, _)| old), previous.and_then(|(_, baseline)| baseline.documents()))?;
    if target.encoding == Encoding::Zip {
        target.bytes = pack(documents.clone(), target.deflated)?.into();
        if deflated && decode_packed(&target.bytes)?.documents != documents {
            return Err("The archive did not reproduce the saved project documents.".into());
        }
        publish(&target.path, None, &target.bytes, false, &mut |_| Ok(()))?;
    } else {
        crate::folder::save(&target.path, None, &documents, &mut |_| Ok(()))?;
    }
    target.documents = Some(Arc::new(documents));
    Ok((snapshot, target))
}

/// The documents a save of `snapshot` writes, in current formats. When `snapshot` is
/// `previous` and `original` (the documents `previous` was read or saved as) already use
/// current formats, they are returned unchanged; otherwise each document the edit left
/// unchanged keeps its exact `original` bytes. Encoding failures are errors.
pub fn working_documents(snapshot: &Arc<Project>, previous: Option<&Arc<Project>>, original: Option<&Documents>) -> Result<Documents, String> {
    if previous.is_some_and(|old| Arc::ptr_eq(old, snapshot))
        && let Some(original) = original
        && has_current_write_formats(original, snapshot)
    {
        return Ok(original.clone());
    }
    let mut documents = encode_documents(snapshot.clone())?;
    if let (Some(old), Some(original)) = (previous, original) {
        let canonical = encode_documents(old.clone())?;
        retain_unchanged_documents(
            &mut documents,
            &canonical,
            original,
            old.board_document_path().as_deref(),
            snapshot.board_document_path().as_deref(),
        )?;
    }
    Ok(documents)
}

/// Preserve the project's chosen ZIP encoding on subsequent saves.
fn pack(documents: Documents, deflated: bool) -> Result<Vec<u8>, String> {
    if deflated { encode_deflated_packed_documents(documents) } else { encode_packed_documents(documents) }
}

/// Canonicalize the parent directory so application instances use the same lock for the destination.
/// The result is also what Recent projects show and store, so a Windows target comes back in its
/// plain `C:\…` spelling, not `\\?\C:\…`, whenever Windows reads that spelling as the same file
/// (#154). Otherwise, for example a name ending in a dot, or `CON.pc` on Windows 10 and
/// earlier, it keeps `\\?\`. A path without a parent or name, or an unresolvable parent, is an error.
pub fn normalize(path: &Path) -> Result<PathBuf, String> {
    let parent = path.parent().ok_or("Project file has no parent directory")?;
    let name = path.file_name().ok_or("Project file has no name")?;
    // Check the whole target, not just the parent: the file name decides whether the plain
    // spelling is safe.
    fs::canonicalize(parent).map(|parent| crate::plain_path_if_equivalent(parent.join(name))).map_err(|error| error.to_string())
}

/// Read only regular files and enforce the size bound even if the file grows after opening.
fn read(path: &Path) -> io::Result<Vec<u8>> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "project path is not a regular file"));
    }
    read_bytes(File::open(path)?)
}

/// Treat a missing destination as an empty baseline and propagate other failures.
fn existing(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Could not check destination: {error}")),
    }
}

/// Lock the archive's sibling lock file across publication or verified folder cleanup.
/// A lock held by another writer fails at once rather than waiting.
fn lock_archive(path: &Path) -> Result<crate::LockedFile, String> {
    let lock = crate::open_archive_save_lock(path).map_err(|error| format!("Could not open save lock: {error}"))?;
    crate::LockedFile::try_lock(lock).map_err(|error| format!("Could not lock project for saving: {error}"))
}

/// Serialize writers using a persistent sibling lock. Stage, flush, check the destination again,
/// then atomically publish. Preserve Unix permissions on replacement and leave an unchanged file
/// untouched; the lock is taken before that check, so a held lock refuses even an unchanged save.
/// `expected` is the archive's bytes at the baseline, or `None` for a new archive; a mismatch
/// refuses the save before anything is replaced.
fn publish(
    path: &Path,
    expected: Option<&[u8]>,
    bytes: &[u8],
    create_witness: bool,
    checkpoint: &mut impl FnMut(&str) -> Result<(), String>,
) -> Result<Option<tempfile::TempPath>, String> {
    let verify = || {
        if existing(path)?.as_deref() != expected {
            let message = if expected.is_some() {
                "Project file changed on disk. Use Save As to keep your edits in a separate file."
            } else {
                "A file already exists at that destination. Choose a new filename."
            };
            return Err(message.to_owned());
        }
        Ok(())
    };
    // Take the writer lock first, so an unchanged save is refused under contention too.
    let _lock = lock_archive(path)?;
    if expected == Some(bytes) {
        return verify().map(|()| None);
    }
    let parent = path.parent().ok_or("Project file has no parent directory")?;

    let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    staged.write_all(bytes).and_then(|()| staged.as_file().sync_all()).map_err(|error| format!("Could not stage project: {error}"))?;
    checkpoint("staged")?;
    #[cfg(unix)]
    if expected.is_some() {
        let metadata = fs::symlink_metadata(path).map_err(|error| format!("Could not read project permissions: {error}"))?;
        if !metadata.is_file() {
            return Err("Project destination is no longer a regular file.".to_owned());
        }
        staged
            .as_file()
            .set_permissions(metadata.permissions())
            .and_then(|()| staged.as_file().sync_all())
            .map_err(|error| format!("Could not preserve project permissions: {error}"))?;
    }
    verify()?;
    checkpoint("verified")?;
    // Pin the staged file's identity without keeping it open after publication. A failed
    // link (for example on FAT) skips only the sibling backup, never the project save.
    let witness = if create_witness && expected.is_some() {
        tempfile::Builder::new()
            .prefix(".pcbcraft-backup-")
            .make_in(parent, |name| fs::hard_link(staged.path(), name))
            .ok()
            .map(tempfile::NamedTempFile::into_temp_path)
    } else {
        None
    };
    if expected.is_some() {
        staged.persist(path).map_err(|error| format!("Could not replace project: {error}"))?;
    } else {
        staged.persist_noclobber(path).map_err(|error| format!("Could not publish project: {error}"))?;
    }
    checkpoint("published")?;
    Ok(witness)
}

#[cfg(test)]
mod tests;
