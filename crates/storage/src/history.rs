//! Best-effort history of previous saves, separate from unsaved-work recovery.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, File, TryLockError},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use pcbcraft_engine::persistence::{
    Documents, ENTRY_POINT, Encoding, MAX_DOCUMENT_BYTES, MAX_DOCUMENTS, MAX_STORED_BYTES, decode_documents, decode_packed, document_limit,
    read_bytes,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const INDEX_LIMIT: usize = 16 * 1024 * 1024;
const MILLIS_PER_DAY: u64 = 24 * 60 * 60 * 1_000;
const MAX_VERSIONS: usize = 100;

/// Count and age limits for each project's history. Invalid settings use the defaults.
#[derive(Clone, Copy)]
pub struct Retention {
    versions: usize,
    days: u64,
}

impl Retention {
    /// Set limits within the supported ranges (1–100 versions and 1–365 days).
    pub fn new(versions: usize, days: u64) -> Option<Self> {
        ((1..=MAX_VERSIONS).contains(&versions) && (1..=365).contains(&days)).then_some(Self { versions, days })
    }

    /// Read the desktop/CLI settings from the environment; do not touch the filesystem.
    pub fn configured() -> Self {
        let versions = std::env::var("PCBCRAFT_HISTORY_VERSIONS").ok().and_then(|value| value.parse().ok());
        let days = std::env::var("PCBCRAFT_HISTORY_DAYS").ok().and_then(|value| value.parse().ok());
        Self {
            versions: versions.filter(|n| (1..=MAX_VERSIONS).contains(n)).unwrap_or(20),
            days: days.filter(|n| (1..=365).contains(n)).unwrap_or(30),
        }
    }

    /// Discard versions outside the age or count limit, most recent first.
    fn retain(self, versions: &mut Vec<Version>, now: u64) {
        versions.retain(|version| now.saturating_sub(version.saved_until) <= self.days * MILLIS_PER_DAY);
        versions.sort_by_key(|version| std::cmp::Reverse((version.saved_until, version.sequence)));
        versions.truncate(self.versions);
    }
}

/// The validated on-disk input displaced by a successful Save.
#[derive(Clone, Copy)]
pub enum Previous<'a> {
    Folder(&'a Documents),
    Archive(&'a [u8]),
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Contents {
    Folder { documents: BTreeMap<String, String> },
    Archive { blob: String },
}

#[derive(Deserialize, Serialize)]
struct Version {
    id: String,
    sequence: u64,
    /// Unix milliseconds when this version was displaced by the next successful Save.
    saved_until: u64,
    contents: Contents,
}

/// The information returned by `project.list_history`.
#[derive(Debug, Serialize)]
pub struct Entry {
    pub id: String,
    pub saved_until: u64,
    pub format: &'static str,
}

/// A private store, partitioned by project UUID and rooted beside recovery entries.
/// Recording and materializing versions share a lock; listing reads the atomically replaced index
/// without that lock. Ordinary Save takes neither the history lock nor the backup lock.
pub struct Store {
    root: PathBuf,
    project: String,
    retention: Retention,
}

impl Store {
    /// Select the same recovery root and retention settings as the desktop.
    pub fn configured(project: &str) -> Result<Self, String> {
        let root = super::recovery::default_dir().ok_or("No local history directory is available.")?;
        Self::new(&root, project, Retention::configured())
    }

    /// Select one project's history; never interpret its ID as a path.
    pub fn new(recovery_root: &Path, project: &str, retention: Retention) -> Result<Self, String> {
        let canonical = project.len() == 36
            && project.bytes().enumerate().all(|(i, byte)| if matches!(i, 8 | 13 | 18 | 23) { byte == b'-' } else { byte.is_ascii_hexdigit() });
        if !canonical {
            return Err("Expected a project UUID.".to_owned());
        }
        Ok(Self { root: recovery_root.join("history"), project: project.to_ascii_lowercase(), retention })
    }

    /// Best-effort recording, called only by the background history writer. The clock value is
    /// taken at Save completion, not when a slow history writer reaches the job.
    pub fn record(&self, previous: Previous<'_>, saved_until: u64) -> Result<(), String> {
        let dir = self.root.join(&self.project);
        fs::create_dir_all(&dir).map_err(|error| format!("Could not create local history directory: {error}"))?;
        let _lock = lock(&dir.join(".lock"))?;
        let mut versions = index(&dir)?;
        let old_objects = object_ids(&versions);
        let objects = dir.join("objects");
        fs::create_dir_all(&objects).map_err(error)?;
        let contents = match previous {
            Previous::Folder(documents) => {
                Contents::Folder { documents: documents.iter().map(|(name, bytes)| (name.clone(), digest(bytes))).collect() }
            }
            Previous::Archive(bytes) => Contents::Archive { blob: digest(bytes) },
        };
        let sequence = versions.iter().map(|version| version.sequence).max().unwrap_or(0).checked_add(1).ok_or("Local history sequence is full.")?;
        let id = version_id(sequence, saved_until, &contents)?;
        versions.push(Version { id: id.clone(), sequence, saved_until, contents });
        self.retention.retain(&mut versions, unix_millis(SystemTime::now()));
        let bytes = serde_json::to_vec(&versions).map_err(error)?;
        if bytes.len() > INDEX_LIMIT {
            return Err("Local history index is full.".to_owned());
        }
        let publish = || {
            if let Some(version) = versions.iter().find(|version| version.id == id) {
                match (&version.contents, previous) {
                    (Contents::Folder { documents }, Previous::Folder(raw)) => {
                        for (name, hash) in documents {
                            let bytes = raw.get(name).ok_or("Missing document in local history input.")?;
                            put(&objects, hash, bytes)?;
                        }
                    }
                    (Contents::Archive { blob }, Previous::Archive(raw)) => put(&objects, blob, raw)?,
                    _ => return Err("Inconsistent local history contents.".to_owned()),
                }
            }
            super::folder::sync_dir(&objects)?;
            replace(&dir.join("index.json"), &bytes)
        };
        if let Err(error) = publish() {
            // If storage fills up partway through, keep the old index and reclaim its orphans.
            prune(&objects, &old_objects);
            return Err(error);
        }
        // Flush the published index before deleting anything the old one might still refer to.
        super::folder::sync_dir(&dir)?;
        prune(&objects, &object_ids(&versions));
        Ok(())
    }

    /// List retained versions without opening or mutating any project document.
    pub fn list(&self) -> Result<Vec<Entry>, String> {
        let dir = self.root.join(&self.project);
        let mut versions = index(&dir)?;
        self.retention.retain(&mut versions, unix_millis(SystemTime::now()));
        Ok(versions
            .into_iter()
            .map(|version| Entry {
                id: version.id,
                saved_until: version.saved_until,
                format: match version.contents {
                    Contents::Folder { .. } => "folder",
                    Contents::Archive { .. } => "archive",
                },
            })
            .collect())
    }

    /// Restore as the stored format at an unused path, preserving every saved document byte
    /// and, for an archive, the original archive bytes. Never overwrite the active project.
    pub fn restore(&self, id: &str, destination: &Path) -> Result<(), String> {
        self.materialize(id, destination, false)
    }

    /// Write a portable project folder at an unused destination, even for an archive version.
    pub fn export(&self, id: &str, destination: &Path) -> Result<(), String> {
        self.materialize(id, destination, true)
    }

    /// Resolve an unused destination that is outside existing project folders and this store.
    /// Nothing is written, so a host can tell a refused destination from a version that cannot
    /// be read. [`Self::restore`] and [`Self::export`] make the same check themselves.
    pub fn check_destination(&self, destination: &Path) -> Result<PathBuf, String> {
        let destination = super::conversion::new_destination(destination)?;
        refuse_project_tree(&destination)?;
        match fs::canonicalize(&self.root) {
            Ok(root) if destination.starts_with(&root) => Err("Choose a destination outside the local history store.".to_owned()),
            Ok(_) => Ok(destination),
            // Without a store there is nothing to protect, and no version to write either.
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(destination),
            Err(e) => Err(error(e)),
        }
    }

    /// Validate the whole version before attempting publication. Release the history lock
    /// before writing to a user destination, so a slow export cannot hold the store busy.
    fn materialize(&self, id: &str, destination: &Path, export_folder: bool) -> Result<(), String> {
        let destination = self.check_destination(destination)?;
        let data = self.read(id)?;
        match data {
            Data::Folder(documents) => super::conversion::publish(&destination, documents, Encoding::Json),
            Data::Archive(_, documents) if export_folder => super::conversion::publish(&destination, documents, Encoding::Json),
            Data::Archive(bytes, _) => super::conversion::publish_archive(&destination, &bytes),
        }
    }

    /// Look up a retained version and check every object, the complete project and its UUID.
    fn read(&self, id: &str) -> Result<Data, String> {
        if !is_digest(id) {
            return Err("Expected a history version ID from project.list_history.".to_owned());
        }
        let dir = self.root.join(&self.project);
        if !dir.try_exists().map_err(error)? {
            return Err("This project has no local history.".to_owned());
        }
        let _lock = lock(&dir.join(".lock"))?;
        let mut versions = index(&dir)?;
        self.retention.retain(&mut versions, unix_millis(SystemTime::now()));
        let version = versions.into_iter().find(|version| version.id == id).ok_or("History version is not retained.")?;
        let objects = dir.join("objects");
        let (data, project) = match version.contents {
            Contents::Folder { documents } => {
                let mut raw = Documents::new();
                let mut total = 0;
                for (name, hash) in documents {
                    let path = objects.join(&hash);
                    let bytes = checked_bytes(&hash, bounded(regular(&path).map_err(error)?, document_limit(&name)).map_err(error)?)?;
                    total += bytes.len();
                    if total > MAX_STORED_BYTES {
                        return Err("History documents exceed the project limit.".to_owned());
                    }
                    raw.insert(name, bytes);
                }
                let project = decode_documents(&raw)?;
                (Data::Folder(raw), project)
            }
            Contents::Archive { blob } => {
                let bytes = checked_bytes(&blob, read_bytes(regular(&objects.join(&blob)).map_err(error)?).map_err(error)?)?;
                let packed = decode_packed(&bytes)?;
                (Data::Archive(bytes, packed.documents), packed.project)
            }
        };
        if project.id().to_string() != self.project {
            return Err("The history version belongs to a different project.".to_owned());
        }
        Ok(data)
    }
}

/// An unused name inside a project may still conflict with its entry point or managed files.
/// The destination parent is already canonicalized, so aliases do not bypass this check.
fn refuse_project_tree(destination: &Path) -> Result<(), String> {
    for ancestor in destination.ancestors().skip(1) {
        match fs::symlink_metadata(ancestor.join(".pcbcraft-save")) {
            Ok(_) => return Err("Choose a destination outside existing project folders.".to_owned()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(error(e)),
        }
        for entry in [ENTRY_POINT, "project.pc"] {
            if has_split_entry(ancestor, entry).map_err(error)? {
                return Err("Choose a destination outside existing project folders.".to_owned());
            }
        }
    }
    Ok(())
}

/// Recognize the versioned JSON entry point used by both split layouts. A namesake or a
/// stand-alone ZIP is not a split project. Do not inspect documents or run recovery.
fn has_split_entry(root: &Path, entry: &str) -> io::Result<bool> {
    #[derive(Deserialize)]
    struct EntryFormat {
        format: String,
    }

    match fs::symlink_metadata(root.join(entry)) {
        Ok(metadata) if metadata.is_file() && metadata.len() <= MAX_DOCUMENT_BYTES as u64 => {
            let Some(bytes) = super::bound::Directory::open(root)?.read(entry, MAX_DOCUMENT_BYTES)? else { return Ok(false) };
            if bytes.iter().copied().find(|b| !b.is_ascii_whitespace()) != Some(b'{') {
                return Ok(false);
            }
            Ok(serde_json::from_slice::<EntryFormat>(&bytes).is_ok_and(|entry| {
                entry
                    .format
                    .strip_prefix("pcbcraft-project/")
                    .is_some_and(|version| !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit()))
            }))
        }
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

enum Data {
    Folder(Documents),
    Archive(Vec<u8>, Documents),
}

impl Store {
    /// Update the conventional backup without taking the source project's save lock. Lock the
    /// backup destination as for a normal archive Save, and require a private ownership record and
    /// matching bytes before rotating. A temporary hard link identifies the publication even if a
    /// later save repeats its bytes. No open archive handle is passed between workers.
    pub fn archive_backup(&self, path: &Path, published: &Path, previous: &[u8], saved: &[u8]) -> Result<(), String> {
        let filename = path.file_name().ok_or("Archive has no name.")?;
        let parent = path.parent().ok_or("Archive has no parent folder.")?;
        let mut backup_name = filename.to_os_string();
        backup_name.push(".bak");
        let mut lock_name = OsString::from(".");
        lock_name.push(&backup_name);
        lock_name.push(".pcbcraft-lock");
        let _lock = lock(&parent.join(lock_name))?;
        let backup = parent.join(backup_name);
        let owners = self.root.join(&self.project).join("archive-backups");
        let marker = owners.join(digest(backup.as_os_str().as_encoded_bytes()));
        let next_hash = digest(previous);
        let staged = stage(parent, previous)?;
        let current = regular(path).map_err(error)?;
        if !super::bound::same_open_file(&regular(published).map_err(error)?, &current).map_err(error)?
            || read_bytes(current).map_err(error)? != saved
        {
            return Ok(());
        }
        fs::create_dir_all(&owners).map_err(error)?;
        let marker_bytes = stage(&owners, next_hash.as_bytes())?;
        match fs::symlink_metadata(&backup) {
            Ok(metadata) if metadata.is_file() => {
                let known = regular(&marker).and_then(|file| bounded(file, 64));
                let Ok(known) = known else {
                    return Err("Local history will not replace an unowned archive backup.".to_owned());
                };
                let current = read_bytes(regular(&backup).map_err(error)?).map_err(error)?;
                if digest(&current).as_bytes() != known.as_slice() {
                    return Err("Local history will not replace an unowned archive backup.".to_owned());
                }
                staged.persist(&backup).map_err(error)?;
            }
            Ok(_) => return Err("The archive backup path is not a regular file.".to_owned()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                staged.persist_noclobber(&backup).map_err(error)?;
            }
            Err(e) => return Err(error(e)),
        }
        // Never claim ownership before publishing the bytes. A crash in between leaves the
        // destination safe but may require moving it aside before rotation resumes.
        super::folder::sync_dir(parent)?;
        marker_bytes.persist(marker).map_err(error)?;
        super::folder::sync_dir(&owners)
    }
}

/// Return the integer milliseconds used for ordering and age limits.
pub fn unix_millis(time: SystemTime) -> u64 {
    u64::try_from(time.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis()).unwrap_or(u64::MAX)
}

/// Read the atomically replaced index under a strict size bound. A missing index is empty;
/// reject a malformed one rather than pruning any objects it might still reference.
fn index(dir: &Path) -> Result<Vec<Version>, String> {
    let file = match regular(&dir.join("index.json")) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(error(e)),
    };
    let bytes = bounded(file, INDEX_LIMIT).map_err(error)?;
    let versions: Vec<Version> = serde_json::from_slice(&bytes).map_err(error)?;
    if versions.len() > MAX_VERSIONS || versions.iter().any(|version| !valid_version(version)) {
        return Err("Invalid local history index.".to_owned());
    }
    Ok(versions)
}

/// Hash a Save occurrence separately from its shared payload object names.
fn version_id(sequence: u64, saved_until: u64, contents: &Contents) -> Result<String, String> {
    Ok(digest(&serde_json::to_vec(&(sequence, saved_until, contents)).map_err(error)?))
}

/// Verify the occurrence ID and the safe shape of the referenced objects.
fn valid_version(version: &Version) -> bool {
    let valid = match &version.contents {
        Contents::Folder { documents } => documents.len() <= MAX_DOCUMENTS && documents.values().all(|hash| is_digest(hash)),
        Contents::Archive { blob } => is_digest(blob),
    };
    valid && version.sequence > 0 && version_id(version.sequence, version.saved_until, &version.contents).is_ok_and(|id| id == version.id)
}

/// Collect object names, not paths, used by a published index.
fn object_ids(versions: &[Version]) -> BTreeSet<String> {
    let mut live = BTreeSet::new();
    for version in versions {
        match &version.contents {
            Contents::Folder { documents } => live.extend(documents.values().cloned()),
            Contents::Archive { blob } => {
                live.insert(blob.clone());
            }
        }
    }
    live
}

/// Keep every object referenced by the published index and remove only our own unreferenced blobs.
fn prune(directory: &Path, live: &BTreeSet<String>) {
    if let Ok(entries) = fs::read_dir(directory) {
        for entry in entries.flatten() {
            if entry.file_name().to_str().is_some_and(|name| is_digest(name) && !live.contains(name))
                && entry.file_type().is_ok_and(|kind| kind.is_file())
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// Reuse an object only if it matches the current Save bytes. While holding the history
/// lock, replace damaged regular objects with their known-good contents before publishing
/// any index that points at them. Never write through a special file.
fn put(directory: &Path, hash: &str, bytes: &[u8]) -> Result<(), String> {
    let path = directory.join(hash);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => {
            if metadata.len() == bytes.len() as u64 && object_matches(regular(&path).map_err(error)?, bytes).map_err(error)? {
                return Ok(());
            }
            replace(&path, bytes)
        }
        Ok(_) => Err("Local history object is not a regular file.".to_owned()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            stage(directory, bytes)?.persist_noclobber(path).map_err(error)?;
            Ok(())
        }
        Err(e) => Err(error(e)),
    }
}

/// Verify exact content and EOF without allocating a second object-sized buffer.
fn object_matches(mut file: File, expected: &[u8]) -> io::Result<bool> {
    let mut buffer = [0; 8192];
    for chunk in expected.chunks(buffer.len()) {
        let Some(window) = buffer.get_mut(..chunk.len()) else {
            return Ok(false);
        };
        match file.read_exact(&mut *window) {
            Ok(()) if *window == *chunk => {}
            Ok(()) => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    let mut probe = [0; 1];
    Ok(file.read(&mut probe)? == 0)
}

/// Stage and flush replacement content before making it visible.
fn stage(parent: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile, String> {
    let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(error)?;
    staged.write_all(bytes).and_then(|()| staged.as_file().sync_all()).map_err(error)?;
    Ok(staged)
}

/// Atomically replace the index without a window in which it is missing.
fn replace(path: &Path, bytes: &[u8]) -> Result<(), String> {
    stage(path.parent().ok_or("History index has no parent.")?, bytes)?.persist(path).map_err(error)?;
    Ok(())
}

/// Use a nonblocking and independent lock, even when an explicit history command is running.
fn lock(path: &Path) -> Result<crate::LockedFile, String> {
    let file = super::open_lock_file(path).map_err(error)?;
    match crate::LockedFile::try_lock(file) {
        Ok(locked) => Ok(locked),
        Err(TryLockError::WouldBlock) => Err("Local history is busy; try again later.".to_owned()),
        Err(TryLockError::Error(e)) => Err(error(e)),
    }
}

/// Read only regular objects; an unexpected special file is not part of the store.
fn regular(path: &Path) -> io::Result<File> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "History path is not a regular file."));
    }
    File::open(path)
}

/// Enforce the byte limit even if a history file grows while it is read.
fn bounded(file: File, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "History file exceeds its size limit."));
    }
    Ok(bytes)
}

/// Verify the bytes before decoding or publishing them.
fn checked_bytes(hash: &str, bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    if digest(&bytes) != hash {
        return Err("Local history object failed its integrity check.".to_owned());
    }
    Ok(bytes)
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn is_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn error(value: impl std::fmt::Display) -> String {
    format!("Local history: {value}")
}

#[cfg(test)]
mod tests;
