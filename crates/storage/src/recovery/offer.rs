//! Discover and decide on abandoned entries without opening or saving the original project.

use super::{Recovered, entry_file, entry_gate, recover as replay, remove_if_present, valid_id};
use crate::LockedFile;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions, TryLockError},
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// List candidates without replaying them.
pub const LIST: &str = "project.recovery_list";
/// Open a claimed entry as unsaved work.
pub const RECOVER: &str = "project.recover";
/// Explicitly remove an abandoned entry.
pub const DISCARD: &str = "project.recovery_discard";

/// A candidate, not a promise that its contents decode or that it remains available.
#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub id: String,
    /// The UUID prefix of an entry written by a desktop session, when present.
    pub project_id: Option<String>,
    /// The newest snapshot or journal modification time, not a saved-project revision.
    pub modified_unix_seconds: Option<u64>,
}

const SCAN_LIMIT: usize = 16_384;

/// List unlocked entries for all projects, or for one exact project UUID. This reads only
/// directory and lock metadata, not project contents; a missing store is an empty list.
pub fn list(dir: &Path, project_id: Option<&str>) -> Result<Vec<Entry>, String> {
    let files = match fs::read_dir(dir) {
        Ok(files) => files,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("Could not list the recovery folder: {error}")),
    };
    let mut candidates = BTreeMap::new();
    for (index, file) in files.enumerate() {
        if index >= SCAN_LIMIT {
            return Err("The recovery folder has too many files to list. Move older entries out of the folder and try again.".into());
        }
        let file = file.map_err(|error| error.to_string())?;
        let name = file.file_name();
        let Some((id, extension)) = name.to_str().and_then(|name| name.rsplit_once('.')) else { continue };
        if !valid_id(id)
            || !matches!(extension, "pc" | "journal")
            || project_id.is_some_and(|filter| uuid_prefix(id).is_none_or(|prefix| !prefix.eq_ignore_ascii_case(filter)))
        {
            continue;
        }
        let time = match file.metadata() {
            Ok(meta) if meta.is_file() => meta.modified().ok(),
            Ok(_) => continue,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error.to_string()),
        };
        let latest = candidates.entry(id.to_owned()).or_insert(None::<SystemTime>);
        *latest = (*latest).max(time);
    }
    let mut entries = Vec::new();
    for (id, time) in candidates {
        // A live recorder or a second recovery session owns this entry. An entry whose lock
        // disappeared isn't identifiable as abandoned, so never offer or recreate its lock.
        if probe(dir, &id)? {
            entries.push(Entry {
                project_id: uuid_prefix(&id).map(str::to_owned),
                modified_unix_seconds: time.and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map(|time| time.as_secs()),
                id,
            });
        }
    }
    entries.sort_unstable_by(|a, b| b.modified_unix_seconds.cmp(&a.modified_unix_seconds).then_with(|| a.id.cmp(&b.id)));
    Ok(entries)
}

/// Recognize the UUID prefix of the existing desktop entry name without decoding the project.
fn uuid_prefix(id: &str) -> Option<&str> {
    let prefix = id.get(..36)?;
    (id.as_bytes().get(36) == Some(&b'-')
        && prefix.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() }))
    .then_some(prefix)
}

/// Cooperate with the writer's close/unlink pair. Keep both handles inside this candidate
/// probe, releasing the entry lock before the folder gate. Never create a gate on listing.
fn probe(dir: &Path, id: &str) -> Result<bool, String> {
    let gate = match OpenOptions::new().read(true).write(true).open(dir.join(".entries.lock")) {
        Ok(gate) => gate,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    let gate = match LockedFile::try_lock(gate) {
        Ok(gate) => gate,
        Err(TryLockError::WouldBlock) => return Err("Recovery entries are being opened or removed. Refresh to try again.".into()),
        Err(TryLockError::Error(error)) => return Err(error.to_string()),
    };
    let available = lock_entry(dir, id)?.is_some();
    drop(gate);
    Ok(available)
}

/// Open and try-lock an existing regular lock file without creating or waiting for one.
/// A live entry, removed lock or non-regular object is never owned by a recovery consumer.
fn lock_entry(dir: &Path, id: &str) -> Result<Option<LockedFile>, String> {
    let path = entry_file(dir, id, "lock");
    let metadata = match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0x1 | 0x2);
    }
    let lock = match options.open(&path) {
        Ok(lock) => lock,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    match LockedFile::try_lock(lock) {
        Ok(lock) => {
            if check_lock(&path, lock.as_file(), &metadata)? {
                Ok(Some(lock))
            } else {
                Ok(None)
            }
        }
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error.to_string()),
    }
}

/// Refuse a replaced lock before using or removing the entry. Windows sharing prevents lock
/// removal while our handle is open; Unix needs the additional device/inode check.
fn check_lock(path: &Path, lock: &File, before: &fs::Metadata) -> Result<bool, String> {
    let actual = match fs::symlink_metadata(path) {
        Ok(actual) => actual,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    let held = lock.metadata().map_err(|error| error.to_string())?;
    if !(same_file(before, &actual) && same_file(&held, &actual)) {
        return Err("The recovery entry lock was replaced; leaving the entry alone.".into());
    }
    Ok(true)
}

/// Compare regular file identities on Unix; on Windows a held entry lock denies deletion.
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (a.dev(), a.ino()) != (b.dev(), b.ino()) {
            return false;
        }
    }
    a.is_file() && b.is_file()
}

/// Exclusive ownership of the original recovery entry, not of any saved project. Dropping it
/// keeps the recovery files for a later start, even after a successful replay.
#[derive(Debug)]
pub struct Claim {
    dir: PathBuf,
    id: String,
    lock: LockedFile,
}

impl Claim {
    /// Delete the claimed entry after an explicit discard or a completed save. If the folder
    /// gate is busy, return without deleting anything; the entry can be retried later.
    pub fn discard(self) -> Result<(), String> {
        let Self { dir, id, lock } = self;
        let _gate = entry_gate(&dir).map_err(|error| error.to_string())?;
        let lock_path = entry_file(&dir, &id, "lock");
        let held = lock.as_file().metadata().map_err(|error| error.to_string())?;
        if !check_lock(&lock_path, lock.as_file(), &held)? {
            return Err("The recovery entry lock disappeared; leaving the entry alone.".into());
        }
        for extension in ["pc", "journal"] {
            remove_if_present(&entry_file(&dir, &id, extension))?;
        }
        drop(lock);
        remove_if_present(&lock_path)
    }
}

/// Take exclusive ownership for a decision. Only run a decision while holding this claim.
fn claim(dir: &Path, id: &str) -> Result<Claim, String> {
    if !valid_id(id) {
        return Err("Invalid recovery entry ID.".into());
    }
    let _gate = entry_gate(dir).map_err(|error| error.to_string())?;
    let lock = lock_entry(dir, id)?.ok_or("The recovery entry is busy or no longer available. List entries again.")?;
    Ok(Claim { dir: dir.to_owned(), id: id.to_owned(), lock })
}

/// Replay a claimed entry. An unreadable snapshot or unsupported journal returns an error and
/// releases ownership without deleting either file. A torn tail returns the last good state.
pub fn recover(dir: &Path, id: &str) -> Result<(Claim, Recovered), String> {
    let claim = claim(dir, id)?;
    for extension in ["pc", "journal"] {
        let path = entry_file(dir, id, extension);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {}
            Err(error) if error.kind() == ErrorKind::NotFound && extension == "journal" => {}
            Ok(_) => return Err(format!("Recovery {extension} is not a regular file.")),
            Err(error) => return Err(format!("Could not read recovery file {}: {error}", path.display())),
        }
    }
    Ok((claim, replay(dir, id)?))
}

/// Delete one abandoned entry without reading its contents or touching a saved project.
pub fn discard(dir: &Path, id: &str) -> Result<(), String> {
    claim(dir, id)?.discard()
}

#[cfg(test)]
mod tests;
