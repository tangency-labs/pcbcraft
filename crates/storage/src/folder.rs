//! Recoverable publication of the independently diffable project documents.

use pcbcraft_engine::persistence::{
    Documents, ENTRY_POINT, MAX_DOCUMENT_BYTES, MAX_DOCUMENTS, MAX_STORED_BYTES, SIMULATION_SETUP_PATH, decode_documents, document_limit,
    is_asset_path, is_document_path, is_model_asset_path, project_owns_comments, project_owns_simulation_setup, project_owns_variants,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

#[cfg(test)]
use crate::power_loss::{Op, observe};

const TRANSACTION: &str = ".pcbcraft-save";

/// The refusal for a folder whose interrupted save has not been recovered, which a reader that
/// must not write, such as [`crate::preview`], returns instead of recovering it.
pub const RECOVERY_PENDING: &str = "Project folder needs recovery, but its save lock is not writable. Open a writable copy to recover it.";
const JOURNAL_LIMIT: usize = 4 * 1024 * 1024;
/// Names that Windows reads as a device, not a file, when they come before the first dot of a
/// file or folder name in a usual (not `\\?\`) path, so `C:\…\con.r2.json` means the console
/// (#156). Conversion destination names also allow Unicode, so include the superscript digits
/// 1–3 Windows recognizes in COM/LPT device names. Document IDs are restricted to ASCII.
/// Checked with `GetFullPathNameW` on Windows 10: `com0`, `lpt0` and `com10` are ordinary names.
const WINDOWS_DEVICE_NAMES: [&str; 28] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5",
    "lpt6", "lpt7", "lpt8", "lpt9", "com¹", "com²", "com³", "lpt¹", "lpt²", "lpt³",
];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    version: u32,
    changes: Vec<Change>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Change {
    path: String,
    before: Option<Payload>,
    after: Option<Payload>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    size: usize,
    sha256: String,
}

/// Recover and read under the writer lock. If opening the lock file is denied by filesystem
/// permissions, allow a read without recovery only while no committed journal exists.
pub fn load(root: &Path) -> Result<Documents, String> {
    load_with_upgrade(root).map(|(documents, _)| documents)
}

/// Move an archived working folder to system Trash while holding its normal save lock.
/// The caller must first durably publish and verify the archive. The folder must still match
/// the open baseline and contain only managed files and ordinary desktop metadata.
pub fn trash_archived_folder(root: &Path, expected: &Documents) -> Result<(), String> {
    trash_archived_folder_with(root, expected, crate::trash::directory)
}

/// Validate the complete source before passing it to the injected trash operation.
fn trash_archived_folder_with(root: &Path, expected: &Documents, trash: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    regular_directory(root)?;
    let _lock = lock(root, false)?;
    require_no_journal(root)?;
    for directory in root.ancestors() {
        if has_git_metadata(directory)? {
            return Err("The original folder is in a Git working tree.".into());
        }
    }
    let raw = read_documents(root, false)?;
    if &readable_documents(raw.clone())? != expected {
        return Err("The original project changed on disk.".into());
    }
    let owned: BTreeSet<_> = raw.keys().map(|name| root.join(name)).collect();
    let directories: BTreeSet<_> = owned
        .iter()
        .flat_map(|file| file.ancestors().skip(1).take_while(|path| *path != root).map(Path::to_owned))
        .chain(["assets", "library", "sheets"].map(|name| root.join(name)))
        .collect();
    check_archive_source(root, &owned, &directories)?;
    if read_documents(root, false)? != raw {
        return Err("The original project changed while preparing to move it to Trash.".into());
    }
    trash(root)
}

/// A worktree has a Git pointer file or a metadata directory with a HEAD reference.
fn has_git_metadata(directory: &Path) -> Result<bool, String> {
    let git = directory.join(".git");
    match fs::symlink_metadata(&git) {
        Ok(metadata) if metadata.is_dir() => git.join("HEAD").try_exists().map_err(error),
        Ok(_) => Ok(true),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(error(err)),
    }
}

/// Reject extra paths and symlinks, including in directories outside the usual project scans.
fn check_archive_source(directory: &Path, owned: &BTreeSet<PathBuf>, directories: &BTreeSet<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(directory).map_err(error)? {
        let entry = entry.map_err(error)?;
        let path = entry.path();
        let kind = entry.file_type().map_err(error)?;
        if kind.is_dir() && directories.contains(&path) {
            check_archive_source(&path, owned, directories)?;
        } else if !(kind.is_file()
            && (owned.contains(&path) || matches!(entry.file_name().to_str(), Some(".DS_Store" | "Thumbs.db" | "desktop.ini"))))
        {
            return Err(format!("The original folder contains an unpackaged item at {}.", path.display()));
        }
    }
    Ok(())
}

/// Read, recover if needed, and validate a split project folder, also reporting whether reading
/// normalized a legacy entry point (`project.pc`) or power-marker representation in memory.
pub fn load_with_upgrade(root: &Path) -> Result<(Documents, bool), String> {
    load_for_edit(root, None)
}

/// For an exporting session, verify the raw inventory through the retained directory under the save lock.
pub(super) fn load_for_edit(root: &Path, binding: Option<&crate::PreviewFolder>) -> Result<(Documents, bool), String> {
    regular_directory(root)?;
    let lock = lock(root, true)?;
    if lock.can_recover {
        recover(root, &mut |_| Ok(()))?;
    } else {
        require_no_journal(root)?;
    }
    let mut raw = read_documents(root, false)?;
    if let Some(folder) = binding {
        confirm_payloads(&folder.0, &mut raw)?;
        if !folder.0.matches_path(root).map_err(error)? {
            return Err("Project folder changed while opening".to_owned());
        }
    }
    let documents = readable_documents(raw.clone())?;
    let upgraded = documents != raw;
    if !lock.can_recover {
        require_no_journal(root)?;
    }
    decode_documents(&documents)?;
    Ok((documents, upgraded))
}

/// Read a disposable preview without recovering data or holding a lock during I/O.
/// Compare the raw document sets so a save that finishes between lock probes can be detected.
pub(super) fn preview(root: &Path) -> Result<Documents, String> {
    preview_with_reader(root, None, |root| read_documents(root, false))
}

/// Keep the directory whose raw bytes were decoded, not a path to resolve again at export.
/// The two inventory reads detect ordinary saves. Confirm every selected payload through the
/// retained root before normalizing a legacy layout; an identical replacement is not authority.
pub(super) fn bound_preview(root: &Path) -> Result<(Documents, crate::PreviewFolder), String> {
    let binding = crate::PreviewFolder::open(root).map_err(error)?;
    let documents = preview_with_reader(root, Some(&binding.0), |root| read_documents(root, false))?;
    Ok((documents, binding))
}

/// Decode only bytes obtained from the held root, rejecting any disagreement with the inventory.
fn confirm_payloads(directory: &crate::bound::Directory, documents: &mut Documents) -> Result<(), String> {
    let changed = "Project changed while reading its preview.";
    for (name, bytes) in documents {
        let confirmed = bound_existing(directory, name)?.ok_or(changed)?;
        if confirmed != *bytes {
            return Err(changed.to_owned());
        }
        *bytes = confirmed;
    }
    Ok(())
}

/// Check the journal and existing lock around two bounded document reads. Refuse a changed
/// set rather than retrying, and normalize legacy documents only after comparing raw bytes.
fn preview_with_reader(
    root: &Path,
    binding: Option<&crate::bound::Directory>,
    mut read: impl FnMut(&Path) -> Result<Documents, String>,
) -> Result<Documents, String> {
    regular_directory(root)?;
    let path = lock_path(root)?;
    let had_lock = probe_preview_lock(&path)?;
    require_no_journal(root)?;
    let mut baseline = read(root)?;
    require_no_journal(root)?;
    let changed = "Project changed while reading its preview.";
    if let Some(directory) = binding {
        confirm_payloads(directory, &mut baseline)?;
    }
    if read(root)? != baseline || binding.is_some_and(|dir| !dir.matches_path(root).unwrap_or(false)) {
        return Err(changed.to_owned());
    }
    require_no_journal(root)?;
    if probe_preview_lock(&path)? && !had_lock {
        return Err(changed.to_owned());
    }
    readable_documents(baseline)
}

/// Read only the selected split project's registered documents and native pin namespace. This
/// does not walk arbitrary trees, open the project for editing, or recover interrupted saves.
pub(super) fn selected_documents(root: &crate::bound::Directory, parent: &crate::bound::Directory, path: &Path) -> Result<Documents, String> {
    selected_with_reader(root, parent, path, read_selected)
}

/// Check the journal and existing lock around two bounded reads of the held folder. The sibling
/// lock persists after the first save, so a save that starts and finishes between the probes
/// leaves no trace there; comparing the raw document sets refuses such a mixed snapshot.
fn selected_with_reader(
    root: &crate::bound::Directory,
    parent: &crate::bound::Directory,
    path: &Path,
    mut read: impl FnMut(&crate::bound::Directory) -> Result<Documents, String>,
) -> Result<Documents, String> {
    // The caller holds the same directory it identified for deduplication. The path is only
    // used to derive the sibling save lock's name; it must not be reopened for documents.
    let lock = lock_path(path)?;
    // Do not consult sibling lock files for directories that have no project entry point.
    selected_entry(root)?;
    let lock_name = lock.file_name().and_then(|name| name.to_str()).ok_or("Invalid save lock name")?;
    let probe = || -> Result<bool, String> {
        let Some(file) = parent.open_file(lock_name).map_err(error)? else { return Ok(false) };
        crate::try_lock_shared(&file).map_err(|e| format!("Could not read while the project is being saved: {e}"))?;
        file.unlock().map_err(error)?;
        Ok(true)
    };
    let stable = || match root.child(TRANSACTION, false).map_err(error)? {
        None => Ok(()),
        Some(_) => Err("Project has a pending save or requires recovery; open it separately before searching".to_owned()),
    };
    let had_lock = probe()?;
    stable()?;
    let baseline = read(root)?;
    stable()?;
    let changed = "Project changed while reading";
    if read(root)? != baseline {
        return Err(changed.into());
    }
    stable()?;
    if probe()? && !had_lock {
        return Err(changed.into());
    }
    normalize_entry_name(baseline)
}

/// Keep the actual entry name through both reads so even a byte-identical migration is detected.
pub(super) fn selected_entry(root: &crate::bound::Directory) -> Result<&'static str, String> {
    match (root.open_file(ENTRY_POINT).map_err(error)?, root.open_file("project.pc").map_err(error)?) {
        (Some(_), None) => Ok(ENTRY_POINT),
        (None, Some(_)) => Ok("project.pc"),
        (Some(_), Some(_)) => Err("Project contains both project.json and project.pc; refusing an ambiguous layout.".into()),
        (None, None) => Err("No project.json or project.pc in the selected project folder".into()),
    }
}

/// One bounded read of the registered documents, native pin namespace and packaged assets of a held folder.
fn read_selected(root: &crate::bound::Directory) -> Result<Documents, String> {
    use pcbcraft_engine::persistence::{project_board_path, project_instances_path, project_sheet_paths};
    let name = selected_entry(root)?;
    let entry = root.read(name, MAX_DOCUMENT_BYTES).map_err(error)?.ok_or("Project entry disappeared while reading")?;
    let paths = project_sheet_paths(&entry)?.into_iter().chain(project_board_path(&entry)?).chain(project_instances_path(&entry)?);
    // Only a variant entry point owns `variants/`; older projects may keep unrelated data there.
    let owns_variants = project_owns_variants(&entry);
    let owns_comments = project_owns_comments(&entry);
    let owns_setup = project_owns_simulation_setup(&entry);
    let mut remaining_bytes = MAX_STORED_BYTES - entry.len();
    let mut documents = Documents::from([(name.into(), entry)]);
    for relative in paths {
        read_selected_document(root, &relative, &mut documents, &mut remaining_bytes)?;
    }
    if owns_setup {
        read_selected_document(root, SIMULATION_SETUP_PATH, &mut documents, &mut remaining_bytes)?;
    }
    let mut remaining_entries = MAX_DOCUMENTS * 2;
    if let Some(library) = root.child("library", false).map_err(error)? {
        for relative in ["library/project-items.json", "library/lifecycle.json"] {
            read_selected_document(root, relative, &mut documents, &mut remaining_bytes)?;
        }
        for kind in ["symbols", "footprints", "parts", "categories", "manufacturer-parts", "models"] {
            let Some(family) = library.child(kind, false).map_err(error)? else { continue };
            for id in family.names(&mut remaining_entries).map_err(error)? {
                let prefix = format!("library/{kind}/{id}");
                if !is_document_path(&format!("{prefix}/probe.r1.json")) {
                    continue;
                }
                let Some(group) = family.child(&id, false).map_err(error)? else { continue };
                for name in group.names(&mut remaining_entries).map_err(error)? {
                    let relative = format!("{prefix}/{name}");
                    if is_document_path(&relative) {
                        append_selected(
                            group.read(&name, remaining_bytes.min(MAX_DOCUMENT_BYTES)).map_err(error)?,
                            relative,
                            &mut documents,
                            &mut remaining_bytes,
                        )?;
                    }
                }
            }
        }
    }
    if let Some(assets) = root.child("assets", false).map_err(error)? {
        for name in assets.names(&mut remaining_entries).map_err(error)? {
            let relative = format!("assets/{name}");
            if is_document_path(&relative) {
                append_selected(
                    assets.read(&name, remaining_bytes.min(document_limit(&relative))).map_err(error)?,
                    relative,
                    &mut documents,
                    &mut remaining_bytes,
                )?;
            }
        }
    }
    // Read only the direct variant documents, as the folder reader does: subfolders, whatever their
    // name, and user files in `variants/` are skipped, and the decoder reports any registered one
    // that is missing. A link is not a subfolder, so reading a linked document still fails.
    if owns_variants && let Some(variants) = root.child("variants", false).map_err(error)? {
        for name in variants.names(&mut remaining_entries).map_err(error)? {
            let relative = format!("variants/{name}");
            if is_document_path(&relative) && !variants.is_directory(&name).map_err(error)? {
                append_selected(
                    variants.read(&name, remaining_bytes.min(MAX_DOCUMENT_BYTES)).map_err(error)?,
                    relative,
                    &mut documents,
                    &mut remaining_bytes,
                )?;
            }
        }
    }
    // Likewise read only the direct review-comment documents when the entry point owns `comments/`.
    if owns_comments && let Some(comments) = root.child("comments", false).map_err(error)? {
        for name in comments.names(&mut remaining_entries).map_err(error)? {
            let relative = format!("comments/{name}");
            if is_document_path(&relative) && !comments.is_directory(&name).map_err(error)? {
                append_selected(
                    comments.read(&name, remaining_bytes.min(MAX_DOCUMENT_BYTES)).map_err(error)?,
                    relative,
                    &mut documents,
                    &mut remaining_bytes,
                )?;
            }
        }
    }
    Ok(documents)
}

/// Follow only validated document paths through the captured directory and budget each read.
fn read_selected_document(root: &crate::bound::Directory, relative: &str, documents: &mut Documents, remaining: &mut usize) -> Result<(), String> {
    let Some(bound) = bind_document(root, relative, false)? else { return Ok(()) };
    let bytes = bound.parent.read(&bound.name, (*remaining).min(MAX_DOCUMENT_BYTES)).map_err(error)?;
    append_selected(bytes, relative.into(), documents, remaining)
}

/// Charge only present managed documents; the decoder diagnoses any required missing documents.
fn append_selected(bytes: Option<Vec<u8>>, relative: String, documents: &mut Documents, remaining: &mut usize) -> Result<(), String> {
    if let Some(bytes) = bytes {
        if documents.len() == MAX_DOCUMENTS {
            return Err("Project has too many documents".into());
        }
        *remaining -= bytes.len();
        documents.insert(relative, bytes);
    }
    Ok(())
}

/// Read an old split folder for conversion without creating locks or replaying its journal.
/// An existing lock stays shared across both reads; an introduced lock, pending recovery, mixed
/// layout or detected source change refuses conversion without modifying the source.
pub(super) fn load_legacy(root: &Path) -> Result<Documents, String> {
    regular_directory(root)?;
    let lock_path = lock_path(root)?;
    let file = match fs::symlink_metadata(&lock_path) {
        Ok(metadata) if metadata.is_file() => {
            let file = File::open(&lock_path).map_err(error)?;
            crate::try_lock_shared(&file).map_err(|e| format!("Could not lock conversion source: {e}"))?;
            Some(file)
        }
        Ok(_) => return Err("Save lock is not a regular file.".to_owned()),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(error(e)),
    };
    let lock = FolderLock { file, can_recover: false };
    require_no_journal(root)?;
    if root.join(ENTRY_POINT).try_exists().map_err(error)? {
        return Err("Conversion requires the previous project.pc layout, without project.json.".to_owned());
    }
    let documents = read_documents_at(root, false, "project.pc")?;
    require_no_journal(root)?;
    if documents != read_documents_at(root, false, "project.pc")? || (lock.file.is_none() && probe_preview_lock(&lock_path)?) {
        return Err("Project changed while reading conversion source.".to_owned());
    }
    require_no_journal(root)?;
    pcbcraft_engine::persistence::convert_legacy_documents(documents)
}

/// Check an existing lock nonblockingly and immediately release it, creating no file. Keeping
/// a shared lock across a slow preview read would make an explicit Open/Save fail behind it.
fn probe_preview_lock(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            let file = File::open(path).map_err(error)?;
            crate::try_lock_shared(&file).map_err(|e| format!("Could not lock preview: {e}"))?;
            file.unlock().map_err(error)?;
            Ok(true)
        }
        Ok(_) => Err("Save lock is not a regular file.".to_owned()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(error(e)),
    }
}

/// Validate document schemas and platform filenames before creating any destination or lock.
/// Folder saves and explicit conversion share this preflight; portable ZIPs retain ZIP rules.
pub(super) fn preflight(documents: &Documents) -> Result<(), String> {
    decode_documents(documents)?;
    // The app saves through canonical `\\?\` paths, where Windows writes these names as ordinary
    // files, but Git for Windows then can't add them and programs that open them by their usual
    // path reach the device instead. Through a usual path the publish fails after the journal
    // commit, so recovery would fail on every open. Refuse before the lock, staging folder or
    // journal exist, leaving the destination as it was (#156).
    if cfg!(windows) {
        refuse_windows_device_names(documents)?;
    }
    Ok(())
}

/// Stage and flush every changed payload and its backup before atomically publishing a
/// recovery journal. Once published, recovery completes the transaction before any open.
/// A checkpoint failure simulates interruption; committed journals remain available for recovery.
/// `expected` is the folder's documents as last read or written (`None` for a new destination);
/// a folder that no longer holds them refuses the save. See [`save_after`] for a retry.
pub fn save(
    root: &Path,
    expected: Option<&Documents>,
    documents: &Documents,
    checkpoint: &mut impl FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    save_after(root, expected, None, documents, checkpoint).map_err(|failure| failure.message)
}

/// A failed folder save. `published` is true once the save's recovery journal was renamed into
/// place: the folder then holds, or recovery completes, exactly the documents that save wrote,
/// unless another writer changed them too.
pub(crate) struct Failure {
    pub(crate) message: String,
    pub(crate) published: bool,
}

/// [`save`], also accepting a folder that holds exactly `committed`: the documents of this
/// session's own earlier save that failed after publishing its journal (#1046). The comparison
/// runs under the writer lock after that journal is recovered, so the session's own recovered
/// write is not mistaken for an external change. Any other difference from `expected` is still
/// refused. The failure reports whether this save published its own journal.
pub(crate) fn save_after(
    root: &Path,
    expected: Option<&Documents>,
    committed: Option<&Documents>,
    documents: &Documents,
    checkpoint: &mut impl FnMut(&str) -> Result<(), String>,
) -> Result<(), Failure> {
    let mut published = false;
    publish(root, expected, committed, documents, checkpoint, &mut published).map_err(|message| Failure { message, published })
}

/// The body of [`save_after`]. Sets `published` once the journal rename succeeds. After that
/// point the write may be complete already or may still need recovery from its active journal.
/// A retry that finds the folder already holding `documents` syncs the root before reporting
/// success, so a root sync that failed after the journal was retired is not skipped.
fn publish(
    root: &Path,
    expected: Option<&Documents>,
    committed: Option<&Documents>,
    documents: &Documents,
    checkpoint: &mut impl FnMut(&str) -> Result<(), String>,
    published: &mut bool,
) -> Result<(), String> {
    preflight(documents)?;
    let _lock = lock(root, false)?;
    if !root.exists() {
        fs::create_dir(root).map_err(error)?;
        #[cfg(test)]
        observe(Op::Directory(root));
        sync_dir(root.parent().ok_or("missing project parent")?)?;
    }
    regular_directory(root)?;
    // A journal left by an earlier failed save is completed first, reporting the same phases.
    recover(root, checkpoint)?;
    let baseline = read_documents(root, false)?;
    match expected {
        None if !baseline.is_empty() => return Err("That folder already contains a project. Choose a new or empty folder.".to_owned()),
        // Exact bytes: a recovered journal of this session's failed save leaves `committed`.
        Some(expected) if committed != Some(&baseline) && expected != &readable_documents(baseline.clone())? => {
            return Err("Project folder changed on disk. Use Save As to keep your edits in a separate folder.".to_owned());
        }
        _ => {}
    }
    if &baseline == documents {
        // A retry after a post-completion failure may find nothing left to write, but the
        // earlier save's final root sync may not have happened.
        if committed.is_some() {
            sync_dir(root)?;
            checkpoint("root-synced")?;
        }
        return Ok(());
    }
    crate::layout::preflight_ownership(root, &readable_documents(baseline.clone())?, documents)?;
    let stage = tempfile::Builder::new().prefix(".pcbcraft-stage-").tempdir_in(root).map_err(error)?;
    #[cfg(test)]
    observe(Op::Directory(stage.path()));
    let mut changes = Vec::new();
    let paths: BTreeSet<_> = baseline.keys().chain(documents.keys()).collect();
    for path in paths {
        let (before, after) = (baseline.get(path), documents.get(path));
        if before == after {
            continue;
        }
        let index = changes.len();
        let mut payload = |bytes: Option<&Vec<u8>>, suffix: &str| -> Result<Option<Payload>, String> {
            bytes
                .map(|bytes| {
                    write_synced(&stage.path().join(format!("{index}.{suffix}")), bytes)?;
                    checkpoint("payload")?;
                    Ok(Payload { size: bytes.len(), sha256: digest(bytes) })
                })
                .transpose()
        };
        changes.push(Change { path: path.clone(), before: payload(before, "old")?, after: payload(after, "new")? });
    }
    let journal = serde_json::to_vec(&Journal { version: 1, changes }).map_err(error)?;
    if journal.len() > JOURNAL_LIMIT {
        return Err("Save journal exceeds its size limit.".to_owned());
    }
    write_synced(&stage.path().join("journal.json"), &journal)?;
    sync_dir(stage.path())?;
    checkpoint("staged")?;
    // Recheck after staging; an external editor need not cooperate with our lock.
    if read_documents(root, false)? != baseline {
        return Err("Project folder changed while saving.".to_owned());
    }
    crate::layout::preflight_ownership(root, &readable_documents(baseline.clone())?, documents)?;
    let transaction = root.join(TRANSACTION);
    fs::rename(stage.path(), &transaction).map_err(error)?;
    *published = true;
    #[cfg(test)]
    observe(Op::Rename(stage.path(), &transaction));
    sync_dir(root)?;
    checkpoint("journal")?;
    recover(root, checkpoint)
}

/// Replay a validated journal. Each path must still hold its old or new bytes, and every
/// staged payload is checked before the first mutation. Unrelated changes stop recovery.
/// Before the journal is retired, every directory on a replaced document's path and the root
/// are synced once each, reporting `synced-directory:<prefix>` (empty for the root), so an
/// entry an earlier interrupted recovery created but never synced is made durable on Unix
/// (directory syncs do nothing on Windows; see the storage manual). A failure
/// before retirement, including a failed sync, returns the error and leaves the journal active
/// for a later retry. A failure after retirement, such as a later sync or the `completed`
/// checkpoint, returns the error with the journal already moved out of its active location.
fn recover(root: &Path, checkpoint: &mut impl FnMut(&str) -> Result<(), String>) -> Result<(), String> {
    let transaction = root.join(TRANSACTION);
    match fs::symlink_metadata(&transaction) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(error(e)),
        Ok(metadata) if !metadata.is_dir() => return Err("Recovery journal path is not a directory.".to_owned()),
        Ok(_) => {}
    }
    let root_directory = crate::bound::Directory::open(root).map_err(error)?;
    let recovery = root_directory.child(TRANSACTION, false).map_err(error)?.ok_or("Missing recovery directory")?;
    let journal_bytes = recovery.read("journal.json", JOURNAL_LIMIT).map_err(error)?.ok_or("Missing recovery journal")?;
    let journal: Journal = serde_json::from_slice(&journal_bytes).map_err(|e| format!("Invalid save journal: {e}"))?;
    if journal.version != 1 || journal.changes.is_empty() || journal.changes.len() > MAX_DOCUMENTS * 2 {
        return Err("Unsupported or oversized save journal.".to_owned());
    }
    let mut seen = BTreeSet::new();
    let mut replacements = Vec::new();
    let mut total = 0;
    for (index, change) in journal.changes.iter().enumerate() {
        let legacy_removal = change.path == "project.pc" && change.before.is_some() && change.after.is_none();
        if !(is_document_path(&change.path) || legacy_removal) || !seen.insert(&change.path) || (change.before.is_none() && change.after.is_none()) {
            return Err(format!("Invalid save journal path: {}", change.path));
        }

        let mut payload = |claimed: &Option<Payload>, suffix: &str| -> Result<Option<Vec<u8>>, String> {
            claimed
                .as_ref()
                .map(|claimed| {
                    if claimed.size > document_limit(&change.path) {
                        return Err("Recovery payload exceeds its size limit.".to_owned());
                    }
                    let bytes = recovery.read(&format!("{index}.{suffix}"), claimed.size).map_err(error)?.ok_or("Missing recovery payload")?;
                    total += bytes.len();
                    if total > MAX_STORED_BYTES * 2 || bytes.len() != claimed.size || digest(&bytes) != claimed.sha256 {
                        return Err("Recovery payload size or digest mismatch.".to_owned());
                    }
                    Ok(bytes)
                })
                .transpose()
        };
        let before = payload(&change.before, "old")?;
        let after = payload(&change.after, "new")?;
        let current = bound_existing(&root_directory, &change.path)?;
        if current != before && current != after {
            return Err(format!("{} changed outside the interrupted save; recovery stopped.", change.path));
        }
        replacements.push((change.path.clone(), before, after));
    }
    // Validate the complete proposed project before completing an interrupted transaction.
    let mut result = read_documents(root, true)?;
    for (path, _, after) in &replacements {
        if let Some(bytes) = after {
            result.insert(path.clone(), bytes.clone());
        } else {
            result.remove(path);
        }
    }
    decode_documents(&result)?;
    // Every directory prefix of a replaced document, synced once after publication.
    let mut directories = BTreeSet::new();
    for (index, (relative, before, after)) in replacements.into_iter().enumerate() {
        let mut prefix = relative.as_str();
        while let Some((parent, _)) = prefix.rsplit_once('/') {
            directories.insert(parent.to_owned());
            prefix = parent;
        }
        let bound = bind_document(&root_directory, &relative, true)?.ok_or("Missing publication parent")?;
        // This checkpoint exercises a directory being replaced after resolution. Publication
        // remains bound to the captured parent, and the final consistency check refuses adoption.
        checkpoint(&format!("resolved:{relative}"))?;
        let current = read_bound(&bound, &relative).map_err(|e| format!("{relative}: {e}"))?;
        if current != before && current != after {
            return Err(format!("{relative} changed during recovery; publication stopped."));
        }
        let removed_owned_leaf = after.is_none()
            && (relative.ends_with("/board.json")
                || relative.ends_with("/instances.json")
                || relative.starts_with("variants/")
                || relative.starts_with("comments/"));
        if current != after {
            if let Some(bytes) = after {
                let temporary = format!("publication-{index}.tmp");
                recovery.remove_file(&temporary).map_err(error)?;
                let mut file = recovery.create(&temporary).map_err(error)?;
                #[cfg(unix)]
                if let Some(previous) = bound.parent.open_file(&bound.name).map_err(error)? {
                    file.set_permissions(previous.metadata().map_err(error)?.permissions()).map_err(error)?;
                }
                write_and_sync(&mut file, &bytes, || transaction.join(&temporary))?;
                drop(file);
                recovery.rename(&temporary, &bound.parent, &bound.name).map_err(error)?;
            } else {
                bound.parent.remove_file(&bound.name).map_err(error)?;
            }
            // Exercises a failure between the leaf change and its parent sync.
            checkpoint(&format!("replaced:{relative}"))?;
        }
        // Sync even when the leaf already holds `after`: an interrupted earlier recovery may
        // have replaced it without syncing its parent, and the journal is retired below.
        bound.parent.sync().map_err(error)?;
        checkpoint(&format!("synced:{relative}"))?;
        if removed_owned_leaf {
            bound.remove_empty_parent()?;
        }
        checkpoint(&format!("published:{relative}"))?;
    }
    // `Directory::child` syncs a containing directory only when it creates the entry. If an
    // earlier recovery created `library/symbols` and failed before or while syncing `library`,
    // binding finds the directory and skips that sync, so sync every prefix and the root here.
    for directory in &directories {
        // A missing prefix was an emptied board directory removed above, whose containing
        // directory was synced then and is also in this set.
        if let Some(bound) = bind_directory(&root_directory, directory)? {
            bound.sync().map_err(error)?;
            checkpoint(&format!("synced-directory:{directory}"))?;
        }
    }
    root_directory.sync().map_err(error)?;
    checkpoint("synced-directory:")?;
    // A moved/replaced parent must not turn a successful write to the captured directory into
    // a successful save of a different visible tree. Keep the journal for an explicit recovery.
    if read_documents(root, true)? != result {
        return Err("Project directory changed during publication; recovery stopped.".into());
    }
    // Close the recovery directory before renaming it on Windows, whose captured directory
    // handles intentionally deny deletion/renaming. The source and cleanup parents stay bound.
    drop(recovery);
    let cleanup = tempfile::Builder::new().prefix(".pcbcraft-stage-").tempdir_in(root).map_err(error)?;
    #[cfg(test)]
    observe(Op::Directory(cleanup.path()));
    let cleanup_directory = crate::bound::Directory::open(cleanup.path()).map_err(error)?;
    root_directory.rename(TRANSACTION, &cleanup_directory, "completed").map_err(error)?;
    root_directory.sync().map_err(error)?;
    cleanup_directory.sync().map_err(error)?;
    checkpoint("completed")?;
    Ok(())
}

/// Fail with a message naming the first document whose path Windows reads as a device (#156),
/// suggesting a `.pc` archive, which stores documents as ZIP entries rather than files.
fn refuse_windows_device_names(documents: &Documents) -> Result<(), String> {
    match documents.keys().find_map(|path| windows_device_name(path).map(|device| (path, device))) {
        Some((path, device)) => Err(format!(
            "{path}: Windows reserves the name \"{device}\" for a device, so this project can't be saved as a folder here. \
             Save it as a .pc archive, or change that library or item ID."
        )),
        None => Ok(()),
    }
}

/// Return the first part of a `/`-separated document path, such as `con` in
/// `library/symbols/workshop/con.r2.json`, whose text before its first dot is one of
/// [`WINDOWS_DEVICE_NAMES`], ignoring ASCII case and trailing ASCII spaces in that stem.
/// Return the stem without those spaces; `None` means no part matches a device name.
pub(crate) fn windows_device_name(relative: &str) -> Option<&str> {
    relative
        .split('/')
        .map(|part| part.split_once('.').map_or(part, |(stem, _)| stem))
        .map(|stem| stem.trim_end_matches(' '))
        .find(|stem| WINDOWS_DEVICE_NAMES.iter().any(|device| stem.eq_ignore_ascii_case(device)))
}

/// Read the managed files only. Root-level README/Git files are left alone; files under
/// sheets, library and assets must belong to the supported schema, apart from regular OS metadata
/// files. Links and special files are refused even when named like OS metadata. A folder
/// containing an old `project.pc` retains its actual entry name for journaled migration.
fn read_documents(root: &Path, recovering: bool) -> Result<Documents, String> {
    let current = existing(&root.join(ENTRY_POINT))?;
    let legacy = existing(&root.join("project.pc"))?;
    if current.is_some() && legacy.is_some() && !recovering {
        return Err("Project contains both project.json and project.pc; refusing an ambiguous layout.".into());
    }
    let mut documents = read_documents_at(
        root,
        recovering,
        if current.is_some() {
            ENTRY_POINT
        } else if legacy.is_some() {
            "project.pc"
        } else {
            ENTRY_POINT
        },
    )?;
    if recovering && let Some(legacy) = legacy {
        documents.insert("project.pc".into(), legacy);
    }
    Ok(documents)
}

/// Normalize only the previous entry-point name in memory without running semantic migrations.
fn normalize_entry_name(mut documents: Documents) -> Result<Documents, String> {
    if let Some(entry) = documents.remove("project.pc")
        && documents.insert(ENTRY_POINT.into(), entry).is_some()
    {
        return Err("Project contains both project.json and project.pc.".into());
    }
    Ok(documents)
}

/// Normalize the previous entry name and power markers in memory, retaining unaffected bytes.
/// Callers validate the resulting split document set before adopting it.
fn readable_documents(documents: Documents) -> Result<Documents, String> {
    pcbcraft_engine::persistence::migrate_power_markers(normalize_entry_name(documents)?)
}

/// Read the selected split layout using the normal file/size limits and managed-path policy.
fn read_documents_at(root: &Path, recovering: bool, entry_point: &str) -> Result<Documents, String> {
    // An interrupted save may temporarily contain both removed and added definitions.
    let multiplier = if recovering { 2 } else { 1 };
    let mut entries = 0;
    regular_directory(root)?;
    let mut documents = Documents::new();
    for name in [entry_point, "board.json"] {
        if let Some(bytes) = existing(&root.join(name))? {
            documents.insert(name.to_owned(), bytes);
        }
    }
    if documents.get(entry_point).is_some_and(|entry| project_owns_simulation_setup(entry))
        && let Some(bytes) = existing(&root.join(SIMULATION_SETUP_PATH))?
    {
        documents.insert(SIMULATION_SETUP_PATH.into(), bytes);
    }
    if let Some(entry) = documents.get(entry_point)
        && let Some(path) = pcbcraft_engine::persistence::project_board_path(entry)?
        && path != "board.json"
        && let Some(bytes) = bound_existing(&crate::bound::Directory::open(root).map_err(error)?, &path)?
    {
        documents.insert(path, bytes);
    }
    if let Some(entry) = documents.get(entry_point)
        && let Some(path) = pcbcraft_engine::persistence::project_instances_path(entry)?
        && let Some(bytes) = bound_existing(&crate::bound::Directory::open(root).map_err(error)?, &path)?
    {
        documents.insert(path, bytes);
    }
    // Only a variant entry point owns this namespace. Read its direct variant documents so
    // decode can identify missing or unregistered documents. Older projects may use the path
    // for unrelated data or for their registered board layout.
    let variant_folder = documents.get(entry_point).filter(|entry| project_owns_variants(entry)).map(|_| "variants");
    // Likewise only a project with review comments owns `comments`.
    let comment_folder = documents.get(entry_point).filter(|entry| project_owns_comments(entry)).map(|_| "comments");
    for name in ["sheets", "library", "assets"].into_iter().chain(variant_folder).chain(comment_folder) {
        let path = root.join(name);
        match fs::symlink_metadata(&path) {
            Ok(_) => scan(root, &path, &mut documents, 0, !matches!(name, "variants" | "comments"), multiplier, &mut entries)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(error(e)),
        }
    }
    if documents.len() > MAX_DOCUMENTS * multiplier || documents.values().map(Vec::len).sum::<usize>() > MAX_STORED_BYTES * multiplier {
        return Err("Project folder exceeds its document or size limit.".to_owned());
    }
    Ok(documents)
}

/// Walk bounded owned subdirectories, leaving ordinary OS metadata untouched and refusing
/// every other unexpected file before reading it. Ignored files still count toward the scan bound.
fn scan(
    root: &Path,
    directory: &Path,
    documents: &mut Documents,
    depth: usize,
    descend: bool,
    multiplier: usize,
    entries: &mut usize,
) -> Result<(), String> {
    regular_directory(directory)?;
    if depth > 3 {
        return Err(format!("{}: unexpected project directory", directory.display()));
    }
    for entry in fs::read_dir(directory).map_err(error)? {
        *entries += 1;
        if *entries > MAX_DOCUMENTS * multiplier * 2 {
            return Err("Project has too many directory entries.".to_owned());
        }
        let path = entry.map_err(error)?.path();
        let metadata = fs::symlink_metadata(&path).map_err(error)?;
        if metadata.is_dir() {
            if descend {
                scan(root, &path, documents, depth + 1, true, multiplier, entries)?;
            }
            continue;
        }
        let relative = path.strip_prefix(root).map_err(error)?.to_str().ok_or("Invalid document filename")?.replace(std::path::MAIN_SEPARATOR, "/");
        if metadata.is_file() && matches!(path.file_name().and_then(|name| name.to_str()), Some(".DS_Store" | "Thumbs.db" | "desktop.ini")) {
            continue;
        }
        // A file directly in `variants` or `comments` that is not such a document belongs to the user.
        if !descend && !is_document_path(&relative) {
            continue;
        }
        if !is_document_path(&relative) || !metadata.is_file() {
            return Err(format!("{relative}: unexpected project file"));
        }
        let bytes = read_regular_entry(&path, document_limit(&relative), is_asset_path(&relative))?;
        documents.insert(relative, bytes);
        if documents.len() > MAX_DOCUMENTS * multiplier || documents.values().map(Vec::len).sum::<usize>() > MAX_STORED_BYTES * multiplier {
            return Err("Project folder exceeds its document or size limit.".to_owned());
        }
    }
    Ok(())
}

/// The persistent sibling lock name, shared by ordinary file jobs and read-only previews.
fn lock_path(root: &Path) -> Result<PathBuf, String> {
    let parent = root.parent().ok_or("Project folder has no parent")?;
    let name = root.file_name().ok_or("Project folder has no name")?;
    let mut lock_name = std::ffi::OsString::from(".");
    lock_name.push(name);
    lock_name.push(".pcbcraft-lock");
    Ok(parent.join(lock_name))
}

/// Hold a nonblocking sibling lock across recovery, baseline checks and publication. Loading
/// may use an existing read-only lock in shared mode, or read unlocked if it cannot be created.
/// Either fallback requires a permission/read-only error and no journal; contention and unsafe
/// lock paths remain fatal, and a shared lock never authorizes recovery.
fn lock(root: &Path, allow_read_only: bool) -> Result<FolderLock, String> {
    let path = lock_path(root)?;
    if let Ok(metadata) = fs::symlink_metadata(&path)
        && !metadata.is_file()
    {
        return Err("Save lock is not a regular file.".to_owned());
    }
    let file = match crate::open_lock_file(&path) {
        Ok(file) => file,
        Err(e) if allow_read_only && matches!(e.kind(), ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem) => {
            require_no_journal(root)?;
            return match File::open(&path) {
                Ok(file) => {
                    crate::try_lock_shared(&file).map_err(|e| format!("Could not lock project folder: {e}"))?;
                    Ok(FolderLock { file: Some(file), can_recover: false })
                }
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(FolderLock { file: None, can_recover: false }),
                Err(e) => Err(error(e)),
            };
        }
        Err(e) => return Err(error(e)),
    };
    crate::try_lock(&file).map_err(|e| format!("Could not lock project folder: {e}"))?;
    Ok(FolderLock { file: Some(file), can_recover: true })
}

/// Refuse an unlocked read if recovery is pending or its absence cannot be established.
/// Use symlink metadata so even a dangling journal link is treated as an obstruction.
fn require_no_journal(root: &Path) -> Result<(), String> {
    match fs::symlink_metadata(root.join(TRANSACTION)) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(error(e)),
        Ok(_) => Err(RECOVERY_PENDING.to_owned()),
    }
}

/// Explicit unlock prevents a concurrently forked child retaining our advisory lock after
/// the save finishes; closing this process's descriptor alone need not release that lock.
struct FolderLock {
    file: Option<File>,
    can_recover: bool,
}

impl Drop for FolderLock {
    /// Release the lock on every success and error path, including interrupted staging.
    fn drop(&mut self) {
        if let Some(file) = &self.file {
            let _ = file.unlock();
        }
    }
}

/// A validated document leaf and its captured parent, with its containing directory for
/// optional empty-board cleanup. Windows ancestor handles remain alive throughout publication.
struct BoundDocument {
    parent: crate::bound::Directory,
    name: String,
    containing: Option<(crate::bound::Directory, String)>,
}

impl BoundDocument {
    /// Release the leaf-parent handle before Windows removal; a symlink or nonempty directory
    /// is never removed. Repeating cleanup after an interrupted deletion remains harmless.
    fn remove_empty_parent(self) -> Result<(), String> {
        let Self { parent, containing, .. } = self;
        drop(parent);
        if let Some((directory, name)) = containing
            && directory.remove_dir(&name).is_ok()
        {
            directory.sync().map_err(error)?;
        }
        Ok(())
    }
}

/// Traverse one no-follow directory component at a time and retain its verified handle.
/// Missing parents represent absent documents unless publication explicitly creates them.
fn bind_document(root: &crate::bound::Directory, relative: &str, create: bool) -> Result<Option<BoundDocument>, String> {
    if !is_document_path(relative) && relative != "project.pc" {
        return Err("Unsafe project document path.".into());
    }
    let mut pieces = relative.split('/').peekable();
    let mut parent = root.clone();
    let mut containing = None;
    while let Some(piece) = pieces.next() {
        if pieces.peek().is_none() {
            return Ok(Some(BoundDocument { parent, name: piece.into(), containing }));
        }
        let Some(child) = parent.child(piece, create).map_err(|error| format!("{relative}: {error}"))? else { return Ok(None) };
        containing = Some((parent, piece.into()));
        parent = child;
    }
    Err("Missing project document leaf".into())
}

/// Read a bound document or binary asset with its corresponding size limit and diagnostic.
fn read_bound(bound: &BoundDocument, relative: &str) -> std::io::Result<Option<Vec<u8>>> {
    if is_model_asset_path(relative) {
        bound.parent.read(&bound.name, document_limit(relative))
    } else if is_asset_path(relative) {
        bound.parent.read_asset(&bound.name)
    } else {
        bound.parent.read_document(&bound.name)
    }
}

/// Open an existing project directory one no-follow component at a time, as [`bind_document`]
/// binds a document's parent. `None` when a component is missing; nothing is created.
fn bind_directory(root: &crate::bound::Directory, relative: &str) -> Result<Option<crate::bound::Directory>, String> {
    let mut directory = root.clone();
    for piece in relative.split('/') {
        let Some(child) = directory.child(piece, false).map_err(|error| format!("{relative}: {error}"))? else { return Ok(None) };
        directory = child;
    }
    Ok(Some(directory))
}

/// Read through the same no-follow parent binding used for writes, preserving absence.
fn bound_existing(root: &crate::bound::Directory, relative: &str) -> Result<Option<Vec<u8>>, String> {
    let Some(bound) = bind_document(root, relative, false)? else { return Ok(None) };
    read_bound(&bound, relative).map_err(|error| format!("{relative}: {error}"))
}

/// Refuse symlinked or non-directory roots and owned subdirectories.
fn regular_directory(path: &Path) -> Result<(), String> {
    if fs::symlink_metadata(path).map_err(error)?.is_dir() { Ok(()) } else { Err(format!("{}: not a regular directory", path.display())) }
}

/// A missing regular file is an absent document; other failures must remain visible.
fn existing(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(error(e)),
        Ok(_) => read_regular(path, MAX_DOCUMENT_BYTES).map(Some),
    }
}

/// Bound the actual bytes read even if a file grows after its metadata is inspected.
fn read_regular(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    read_regular_entry(path, limit, false)
}

fn read_regular_entry(path: &Path, limit: usize, is_asset: bool) -> Result<Vec<u8>, String> {
    if !fs::symlink_metadata(path).map_err(error)?.is_file() {
        return Err(format!("{}: not a regular file", path.display()));
    }
    let mut bytes = Vec::new();
    File::open(path).map_err(error)?.take(limit as u64 + 1).read_to_end(&mut bytes).map_err(error)?;
    if bytes.len() > limit {
        return Err(if is_asset {
            format!("{}: asset payload is empty or exceeds its size limit", path.display())
        } else {
            format!("{}: {}", path.display(), crate::document_size_error(limit, bytes.len()))
        });
    }
    Ok(bytes)
}

/// Write a new staging file and flush it before making the journal visible.
fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path).map_err(error)?;
    #[cfg(test)]
    observe(Op::File(path));
    write_and_sync(&mut file, bytes, || path.to_owned())
}

/// Flush both staged and publication files. The test path identifies the file being traced;
/// it is never resolved by this operation, which writes through the captured file handle.
fn write_and_sync(file: &mut File, bytes: &[u8], _trace_path: impl FnOnce() -> PathBuf) -> Result<(), String> {
    file.write_all(bytes).map_err(error)?;
    #[cfg(test)]
    let path = _trace_path();
    #[cfg(test)]
    observe(Op::Write(&path, bytes));
    file.sync_all().map_err(error)?;
    #[cfg(test)]
    observe(Op::SyncFile(&path));
    Ok(())
}

/// Sync directory entry changes where the platform exposes directory fsync.
pub(super) fn sync_dir(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    File::open(path).and_then(|file| file.sync_all()).map_err(error)?;
    #[cfg(not(unix))]
    let _ = path;
    #[cfg(test)]
    observe(Op::SyncDir(path));
    Ok(())
}

/// Fingerprint recovery payloads independently of ZIP manifests.
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Preserve filesystem errors for the status bar without discarding the underlying cause.
fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::{Session, library::sources, persistence::encode_documents};
    use serde_json::json;
    use std::collections::BTreeMap;

    /// Only the exact saved folder is eligible for Trash, even if its normal reader ignores
    /// extra files or would normalize its documents.
    #[test]
    fn archive_folder_cleanup_rechecks_contents_and_git() {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join(".git");
        let root = dir.path().join("project");
        let documents = pinning("archive", "resistor");
        save(&root, None, &documents, &mut |_| Ok(())).unwrap();
        let extra = root.join("notes.txt");
        fs::write(&extra, "personal notes").unwrap();
        let trash = |_: &Path| panic!("unsafe folder reached Trash");
        let reason = trash_archived_folder_with(&root, &documents, trash).unwrap_err();
        assert!(reason.contains("notes.txt"), "{reason}");
        assert!(extra.is_file());
        fs::remove_file(extra).unwrap();
        fs::create_dir(&git).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(trash_archived_folder_with(&root, &documents, trash).unwrap_err().contains("Git working tree"));
        fs::remove_file(git.join("HEAD")).unwrap();
        fs::remove_dir(git).unwrap();
        let entry = root.join(ENTRY_POINT);
        let mut changed = documents[ENTRY_POINT].clone();
        changed.push(b'\n');
        fs::write(&entry, changed).unwrap();
        assert!(trash_archived_folder_with(&root, &documents, trash).unwrap_err().contains("changed on disk"));
        fs::write(entry, &documents[ENTRY_POINT]).unwrap();
        let recycled = dir.path().join("recycled");
        trash_archived_folder_with(&root, &documents, |source| fs::rename(source, &recycled).map_err(error)).unwrap();
        assert_eq!(load(&recycled).unwrap(), documents);
        assert!(!root.exists());
    }

    /// On Windows, archiving moves a local original to the real Recycle Bin, and keeps the same
    /// original unchanged when it is reached through a UNC path with no Recycle Bin (#630).
    /// Run on demand: `cargo test -p pcbcraft-storage -- --ignored archived_folder_recycle`.
    /// Needs the administrative share `\\localhost\C$` and adds a Recycle Bin entry.
    #[cfg(windows)]
    #[test]
    #[ignore = "uses the real Recycle Bin and the administrative share \\\\localhost\\C$"]
    fn archived_folder_recycle_bin_or_kept() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("archive-recycle-test");
        let documents = pinning("archive", "resistor");
        save(&root, None, &documents, &mut |_| Ok(())).unwrap();
        let local = root.to_str().unwrap();
        let unc = PathBuf::from(format!(r"\\localhost\{}${}", &local[..1], &local[2..]));
        let reason = trash_archived_folder(&unc, &documents).unwrap_err();
        assert!(reason.contains("Recycle Bin"), "{reason}");
        assert_eq!(load(&root).unwrap(), documents);
        trash_archived_folder(&root, &documents).unwrap();
        assert!(!root.exists());
    }

    /// Documents for a project that pins one symbol from a loaded native library, placed through
    /// production commands, so both IDs reach the folder paths.
    fn pinning(library: &str, symbol: &str) -> Documents {
        encode_documents(pinned_project(library, symbol)).unwrap()
    }

    /// The project behind [`pinning`], for checks that need it rather than its folder documents.
    fn pinned_project(library: &str, symbol: &str) -> std::sync::Arc<pcbcraft_engine::Project> {
        let mut definition: serde_json::Value =
            serde_json::from_str(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../libraries/basic-components/symbols/resistor.json")))
                .unwrap();
        definition["id"] = json!(symbol);
        let revision = u32::try_from(definition["revision"].as_u64().unwrap()).unwrap();
        let source = sources::Documents::from([
            (
                "library.json".to_owned(),
                json!({"format":"pcbcraft-library/1","id":library,"name":"Workshop","license":"MIT OR Apache-2.0"}).to_string(),
            ),
            // An ordinary file name on purpose: an item's ID comes from its JSON, not its file.
            ("symbols/part.json".to_owned(), definition.to_string()),
        ]);
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        session.execute(sources::LOAD, &json!({"source":"workshop","documents":source})).unwrap();
        let digest = sources::symbol_digest(&session.libraries().symbol(library, symbol, revision).unwrap()).unwrap();
        let place = json!({"library":library,"definition":symbol,"definition_revision":revision,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":session.revision()});
        session.apply(pcbcraft_engine::PLACE_SYMBOL, &place).unwrap();
        session.snapshot().unwrap()
    }

    /// Every folder and file below `root`, with file bytes, to show what a save wrote.
    fn tree(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        let mut found = BTreeMap::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(&directory).unwrap() {
                let path = entry.unwrap().path();
                let relative = path.strip_prefix(root).unwrap().to_path_buf();
                if path.is_dir() {
                    found.insert(relative, None);
                    pending.push(path);
                } else {
                    found.insert(relative, Some(fs::read(&path).unwrap()));
                }
            }
        }
        found
    }

    /// An external save after the first entry read can leave a valid-looking mixed snapshot.
    /// Refuse it without creating a lock or writing anything beyond the fixture's two revisions.
    #[test]
    fn preview_refuses_mixed_documents_without_writing() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("project");
        let lock = lock_path(&root).unwrap();
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Before","create_board":true})).unwrap();
        let project = session.snapshot().unwrap();
        let board = project.board_document_path().unwrap();
        let before = encode_documents(project).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        session.apply("project.rename", &json!({"name":"After"})).unwrap();
        let after = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_ne!(before[ENTRY_POINT], after[ENTRY_POINT]);
        assert_ne!(before[&board], after[&board]);

        let write_fixture = |documents: &Documents| {
            for (path, bytes) in documents {
                let path = root.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, bytes).unwrap();
            }
        };
        write_fixture(&before);
        let initial = tree(parent.path());
        let mut written = None;
        let mut reads = 0;
        let result = preview_with_reader(&root, None, |path| {
            reads += 1;
            if reads == 1 {
                let old_entry = fs::read(path.join(ENTRY_POINT)).unwrap();
                assert!(!lock.exists());
                assert_eq!(tree(parent.path()), initial);
                write_fixture(&after);
                written = Some(tree(parent.path()));
                // Model the rest of the first scan after publication, keeping the entry already read.
                let mut mixed = read_documents(path, false)?;
                mixed.insert(ENTRY_POINT.to_owned(), old_entry);
                assert_eq!(mixed[&board], after[&board]);
                assert_eq!(decode_documents(&mixed).unwrap().name, "Before");
                return Ok(mixed);
            }
            read_documents(path, false)
        });
        assert_eq!(result.unwrap_err(), "Project changed while reading its preview.");
        assert_eq!(reads, 2);
        assert!(!lock.exists());
        let written = written.unwrap();
        assert_eq!(tree(parent.path()), written);
        assert_eq!(preview(&root).unwrap(), after);
        assert!(!lock.exists());
        assert_eq!(tree(parent.path()), written);
    }

    /// A save that starts and finishes while a selected folder is read leaves the persistent
    /// sibling lock as it was. The where-used read must still refuse the mixed snapshot, then
    /// read the completed save, without writing anything itself.
    #[test]
    fn selected_documents_refuse_a_save_completed_between_reads() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("project");
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Before","create_board":true})).unwrap();
        let project = session.snapshot().unwrap();
        let board = project.board_document_path().unwrap();
        let before = encode_documents(project).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        session.apply("project.rename", &json!({"name":"After"})).unwrap();
        let after = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_ne!(before[&board], after[&board]);

        let write_fixture = |documents: &Documents| {
            for (path, bytes) in documents {
                let path = root.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, bytes).unwrap();
            }
        };
        write_fixture(&before);
        // The lock an earlier save left behind: present before and after, never held here.
        fs::write(lock_path(&root).unwrap(), b"").unwrap();
        let held = crate::bound::Directory::open(&root).unwrap();
        let held_parent = crate::bound::Directory::open(parent.path()).unwrap();
        let initial = tree(parent.path());
        let mut written = None;
        let mut reads = 0;
        let result = selected_with_reader(&held, &held_parent, &root, |directory| {
            reads += 1;
            if reads == 1 {
                let old_entry = directory.read(ENTRY_POINT, MAX_DOCUMENT_BYTES).unwrap().unwrap();
                assert_eq!(tree(parent.path()), initial);
                write_fixture(&after);
                written = Some(tree(parent.path()));
                // Model the rest of the first read after publication, keeping the entry already read.
                let mut mixed = read_selected(directory)?;
                mixed.insert(ENTRY_POINT.to_owned(), old_entry);
                assert_eq!(mixed[&board], after[&board]);
                assert_eq!(decode_documents(&mixed).unwrap().name, "Before");
                return Ok(mixed);
            }
            read_selected(directory)
        });
        assert_eq!(result.unwrap_err(), "Project changed while reading");
        assert_eq!(reads, 2);
        let written = written.unwrap();
        assert_eq!(tree(parent.path()), written);
        let documents = selected_documents(&held, &held_parent, &root).unwrap();
        assert_eq!(decode_documents(&documents).unwrap().name, "After");
        assert_eq!(documents[&board], after[&board]);
        assert_eq!(tree(parent.path()), written);
    }

    /// Any part of a document path can name a device, judged by its text before the first dot.
    /// Longer names that only start with a device name stay ordinary (#156).
    #[test]
    fn device_names_are_found_in_any_part_of_a_document_path() {
        for (path, device) in [
            ("library/symbols/workshop/con.r2.json", "con"),
            ("library/footprints/aux/sot23.r1.json", "aux"),
            ("library/symbols/nul/prn.r1.json", "nul"),
            ("library/symbols/workshop/com1.r3.json", "com1"),
            ("library/symbols/lpt9/resistor.r2.json", "lpt9"),
            ("library/symbols/workshop/CON.r2.json", "CON"),
        ] {
            assert_eq!(windows_device_name(path), Some(device), "{path}");
        }
        for path in [
            ENTRY_POINT,
            "board.json",
            "sheets/d731c904-8549-4214-9fba-9e6487892c7a.json",
            "library/symbols/workshop/console.r2.json",
            "library/symbols/con-1/aux-jack.r2.json",
            "library/symbols/workshop/com10.r1.json",
            "library/symbols/workshop/com0.r1.json",
            "library/footprints/workshop/lpt0.r1.json",
        ] {
            assert_eq!(windows_device_name(path), None, "{path}");
        }
    }

    /// Windows reserves the Latin-1 superscript digits 1–3 in COM/LPT names, including
    /// mixed-case names with extensions. Similar prefixes and other digits stay ordinary.
    #[test]
    fn superscript_device_names_are_reserved() {
        for device in ["COM¹", "com²", "CoM³", "LPT¹", "lpt²", "LpT³"] {
            for path in [device.to_owned(), format!("{device}.pc"), format!("library/{device}/item.r1.json"), format!("{device}.tar.gz")] {
                assert_eq!(windows_device_name(&path), Some(device), "{path}");
            }
        }
        for name in ["COM¹-extra.pc", "LPT²backup", "COM¹0.pc", "COM⁰.pc", "COM⁴.pc", "LPT⁴.pc", "¹COM.pc"] {
            assert_eq!(windows_device_name(name), None, "{name}");
        }
    }

    /// Trailing ASCII spaces must not hide a device name, including before the first dot.
    /// Internal spaces, ordinary prefixes and other Unicode whitespace do not select a device.
    #[test]
    fn trailing_spaces_do_not_hide_device_names() {
        for (path, device) in [
            ("NUL ", "NUL"),
            ("aux   ", "aux"),
            ("COM¹ ", "COM¹"),
            ("lPt³  .pc", "lPt³"),
            ("NUL .tar.gz", "NUL"),
            ("library/COM²  /item.r1.json", "COM²"),
            ("library/workshop/CoN .r2.json", "CoN"),
        ] {
            assert_eq!(windows_device_name(path), Some(device), "{path:?}");
        }
        for name in ["NUL-backup ", "COM¹0 ", "NU L ", "ordinary NUL ", "NUL\u{a0}", "COM¹\u{2003}.pc"] {
            assert_eq!(windows_device_name(name), None, "{name:?}");
        }
    }

    /// Conversion runs the same Windows preflight before exclusively creating its destination.
    #[cfg(windows)]
    #[test]
    fn windows_conversion_refuses_device_names_before_destination_creation() {
        let parent = tempfile::tempdir().unwrap();
        for (library, symbol) in [("workshop", "con"), ("workshop", "aux"), ("nul", "resistor")] {
            let root = parent.path().join("converted");
            let error = crate::conversion::publish(&root, pinning(library, symbol), pcbcraft_engine::persistence::Encoding::Json).unwrap_err();
            assert!(error.contains("Windows reserves the name"), "{error}");
            assert!(tree(parent.path()).is_empty());
        }
    }

    /// On Windows, a folder save that needs a device-named file or folder fails with a message
    /// naming it before anything is written. A new destination isn't created, and an existing
    /// project keeps its files, lock and journal state, and still opens (#156).
    #[cfg(windows)]
    #[test]
    fn windows_folder_saves_refuse_device_names_before_writing() {
        // The app's Save passes a canonical `\\?\` root (`project_files::native::normalize`), where
        // Windows would write the file; other callers may pass a usual root. Both are refused.
        for canonical in [false, true] {
            let parent = tempfile::tempdir().unwrap();
            let base = if canonical { fs::canonicalize(parent.path()).unwrap() } else { parent.path().to_path_buf() };
            let root = base.join("board");
            for (library, symbol) in [("workshop", "con"), ("workshop", "aux"), ("nul", "resistor")] {
                let error = save(&root, None, &pinning(library, symbol), &mut |_| Ok(())).unwrap_err();
                assert!(error.contains("Windows reserves the name") && error.contains(".pc"), "{error}");
                assert!(tree(parent.path()).is_empty(), "{library}/{symbol} wrote {:?}", tree(parent.path()));
            }
            let ordinary = pinning("workshop", "resistor");
            save(&root, None, &ordinary, &mut |_| Ok(())).unwrap();
            let before = tree(parent.path());
            let error = save(&root, Some(&ordinary), &pinning("workshop", "con"), &mut |_| Ok(())).unwrap_err();
            assert!(error.starts_with("library/symbols/workshop/con.r"), "{error}");
            assert_eq!(tree(parent.path()), before);
            assert_eq!(load(&root).unwrap(), ordinary);
        }
    }

    /// Elsewhere these are ordinary names: folders save and reopen with the same documents, and
    /// a repeated save leaves every directory, file byte, lock and journal state unchanged.
    #[cfg(not(windows))]
    #[test]
    fn other_platforms_save_device_names_as_ordinary_files() {
        for (library, symbol) in [("workshop", "con"), ("workshop", "aux"), ("nul", "resistor"), ("con", "aux")] {
            let parent = tempfile::tempdir().unwrap();
            let root = parent.path().join("board");
            let documents = pinning(library, symbol);
            save(&root, None, &documents, &mut |_| Ok(())).unwrap();
            assert_eq!(load(&root).unwrap(), documents);
            let before = tree(parent.path());
            save(&root, Some(&documents), &documents, &mut |_| Ok(())).unwrap();
            assert_eq!(tree(parent.path()), before);
        }
    }

    /// Archives retain device-named library and symbol IDs on every platform because document
    /// paths are ZIP entries, so the alternative suggested by the Windows refusal reopens intact.
    #[test]
    fn archives_preserve_device_named_documents() {
        for (library, symbol) in [("workshop", "con"), ("workshop", "aux"), ("nul", "resistor"), ("con", "aux")] {
            let parent = tempfile::tempdir().unwrap();
            let project = pinned_project(library, symbol);
            let archive = parent.path().join("board.pc");
            fs::write(&archive, pcbcraft_engine::persistence::encode_packed(project.clone()).unwrap()).unwrap();
            assert_eq!(encode_documents(crate::open(&archive).unwrap()).unwrap(), encode_documents(project).unwrap());
        }
    }

    /// An unrecognized top-level `library/<doc>.json` document in a project folder is refused on
    /// load, open and read-only preview, naming its path.
    #[test]
    fn unrecognized_top_level_library_document_is_refused_on_folder_load() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("board");
        let documents = pinning("workshop", "resistor");
        save(&root, None, &documents, &mut |_| Ok(())).unwrap();
        fs::create_dir_all(root.join("library")).unwrap();
        fs::write(root.join("library/future-advisory.json"), br#"{"format":"pcbcraft-future-advisory/1","entries":[]}"#).unwrap();

        let expected = "library/future-advisory.json: unexpected project file";
        assert_eq!(load(&root).err().as_deref(), Some(expected));
        assert_eq!(load_with_upgrade(&root).err().as_deref(), Some(expected));
        assert_eq!(crate::open(&root).err().as_deref(), Some(expected));
        assert_eq!(crate::open(&root.join(ENTRY_POINT)).err().as_deref(), Some(expected));
        assert_eq!(crate::preview(&root).err().as_deref(), Some(expected));
    }

    /// Oversized binary project assets above `MAX_ASSET_BYTES` or `MAX_DOCUMENT_BYTES` are refused
    /// as asset payloads during folder scan, open, preview and journal recovery, never misreported
    /// as the 18 MiB JSON `document_bytes` limit.
    #[test]
    fn oversized_binary_project_asset_is_refused_without_document_bytes_on_folder_open_and_recovery() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("board");
        let documents = pinning("workshop", "resistor");
        save(&root, None, &documents, &mut |_| Ok(())).unwrap();

        let payload = b"packaged asset bytes";
        let asset_hash = digest(payload);
        let asset_path = format!("assets/{asset_hash}");
        let disk_asset = root.join("assets").join(&asset_hash);
        fs::create_dir_all(disk_asset.parent().unwrap()).unwrap();

        for size in [pcbcraft_engine::persistence::MAX_ASSET_BYTES + 1, MAX_DOCUMENT_BYTES + 1] {
            File::create(&disk_asset).unwrap().set_len(size as u64).unwrap();
            let suffix = format!("{asset_hash}: asset payload is empty or exceeds its size limit");
            for error in [
                load(&root).unwrap_err(),
                crate::open(&root).unwrap_err(),
                crate::open(&root.join(ENTRY_POINT)).unwrap_err(),
                crate::preview(&root).unwrap_err(),
            ] {
                assert!(error.ends_with(&suffix), "{error}");
                assert!(!error.contains("document_bytes"), "{error}");
                assert!(!error.contains(r"\\?\"), "{error}");
            }
        }
        fs::remove_file(&disk_asset).unwrap();

        // Interrupt a save that adds the asset so recovery reads `assets/<64-hex>` through both
        // `bound_existing` (pre-check) and the post-resolve bound read.
        let mut with_asset = documents.clone();
        with_asset.insert(asset_path.clone(), payload.to_vec());
        let interrupted = save(&root, Some(&documents), &with_asset, &mut |step| {
            if step == "journal" { Err("stop after journal".into()) } else { Ok(()) }
        });
        assert_eq!(interrupted.unwrap_err(), "stop after journal");

        // Pre-check path (`bound_existing`): oversized asset already on disk during recovery.
        File::create(&disk_asset).unwrap().set_len((MAX_DOCUMENT_BYTES + 1) as u64).unwrap();
        let pre_error = load(&root).unwrap_err();
        assert_eq!(pre_error, format!("{asset_path}: asset payload is empty or exceeds its size limit"));
        assert!(!pre_error.contains("document_bytes"), "{pre_error}");
        fs::remove_file(&disk_asset).unwrap();

        // Post-resolve path: oversized asset appears after `bind_document` resolves its parent.
        let post_error = recover(&root, &mut |step| {
            if step == format!("resolved:{asset_path}") {
                File::create(&disk_asset).unwrap().set_len((MAX_DOCUMENT_BYTES + 1) as u64).unwrap();
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(post_error, format!("{asset_path}: asset payload is empty or exceeds its size limit"));
        assert!(!post_error.contains("document_bytes"), "{post_error}");
    }
}
