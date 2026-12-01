//! Private, destination-scoped staging with a nonblocking parent lock.

use rustix::{
    fs::{FlockOperation, Mode, OFlags, flock, open},
    process::geteuid,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Permissions},
    io,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
};

const PREFIX: &str = ".pcbcraft-fabrication-v1-";

/// The marker precedes any staged directory; it stays until directory cleanup succeeds.
/// All publisher calls hold the same parent lock from marker inspection through cleanup.
pub(super) struct Stage {
    marker: PathBuf,
    directory: PathBuf,
    tag: PathBuf,
    lock: File,
}

impl Stage {
    /// Under the parent lock, recover only the marked slot for this exact destination name.
    /// Never scan for temporary directories or adopt an unmarked, occupied slot.
    pub(super) fn begin(parent: &Path, destination: &Path) -> io::Result<Self> {
        let name = destination.file_name().ok_or_else(|| io::Error::other("A fabrication package needs a destination folder name."))?;
        let bytes = name.as_bytes();
        if bytes.get(..PREFIX.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(PREFIX.as_bytes())) {
            return Err(io::Error::other("The fabrication package name is reserved for staging."));
        }
        // Require a directory at open, before even a malformed path can block on a FIFO.
        let lock = File::from(open(parent, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?);
        let parent_meta = lock.metadata()?;
        if parent_meta.uid() != geteuid().as_raw() || parent_meta.mode() & 0o022 != 0 {
            return Err(io::Error::other("The fabrication destination parent must be a directory owned by this user and not writable by others."));
        }
        flock(&lock, FlockOperation::NonBlockingLockExclusive)
            .map_err(|error| io::Error::other(format!("Could not lock the fabrication destination parent (busy or unsupported): {error}")))?;
        let key = format!("{PREFIX}{:x}", Sha256::digest(bytes));
        let stage = Self {
            marker: parent.join(format!("{key}.owner")),
            directory: parent.join(format!("{key}.stage")),
            tag: PathBuf::from(format!("{key}.pcbcraft-owned")),
            lock,
        };
        match metadata(&stage.marker)? {
            Some(_) => stage.clean()?,
            None if metadata(&stage.directory)?.is_some() => return Err(unknown_stage(&stage.directory)),
            None => {}
        }
        // Atomic creation of the marker binds the otherwise unused slot before creating it.
        symlink(&stage.tag, &stage.marker)?;
        if let Err(error) = fs::DirBuilder::new().mode(0o700).create(&stage.directory) {
            // A failed mkdir didn't grant ownership of a directory that might have appeared.
            return Err(match fs::remove_file(&stage.marker) {
                Ok(()) => error,
                Err(cleanup) => io::Error::other(format!("{error}; staging marker cleanup failed: {cleanup}")),
            });
        }
        if let Err(error) = fs::set_permissions(&stage.directory, Permissions::from_mode(0o700)) {
            // Keep the marked slot for recovery if cleanup cannot complete.
            return Err(match stage.clean() {
                Ok(()) => error,
                Err(cleanup) => io::Error::other(format!("{error}; staging cleanup failed: {cleanup}")),
            });
        }
        Ok(stage)
    }

    /// The directory that becomes visible in the single rename or exchange.
    pub(super) fn package(&self) -> PathBuf {
        self.directory.join("package")
    }

    /// Reclaim a marked slot only if it still holds the expected private shape. Keep both
    /// marker and unexpected data on refusal. The marker alone is also a valid state.
    pub(super) fn clean(&self) -> io::Result<()> {
        let uid = geteuid().as_raw();
        let marker = fs::symlink_metadata(&self.marker)?;
        if !marker.is_symlink() || marker.uid() != uid || fs::read_link(&self.marker)? != self.tag {
            return Err(unknown_stage(&self.marker));
        }
        if let Some(dir) = metadata(&self.directory)? {
            let parent = self.lock.metadata()?;
            if !dir.is_dir() || dir.uid() != uid || dir.mode() & 0o077 != 0 || dir.dev() != parent.dev() {
                return Err(unknown_stage(&self.directory));
            }
            if remove_inaccessible_setup_directory(&self.directory, &dir)? {
                return fs::remove_file(&self.marker);
            }
            for item in fs::read_dir(&self.directory)? {
                let item = item?;
                let package = fs::symlink_metadata(item.path())?;
                if item.file_name() != "package" || !package.is_dir() || package.uid() != uid || package.dev() != dir.dev() {
                    return Err(unknown_stage(&item.path()));
                }
                if remove_inaccessible_setup_directory(&item.path(), &package)? {
                    continue;
                }
                for member in fs::read_dir(item.path())? {
                    let member = member?;
                    let meta = fs::symlink_metadata(member.path())?;
                    if !meta.is_file() || meta.uid() != uid || meta.dev() != dir.dev() {
                        return Err(unknown_stage(&member.path()));
                    }
                }
            }
            fs::remove_dir_all(&self.directory)?;
        }
        fs::remove_file(&self.marker)
    }
}

/// A restrictive umask can mask owner access between mkdir and chmod. For a slot or
/// inner directory already recognized by its caller, let rmdir verify emptiness without
/// traversal. Refuse anything it cannot remove, without changing its permissions.
fn remove_inaccessible_setup_directory(path: &Path, metadata: &fs::Metadata) -> io::Result<bool> {
    if metadata.mode() & 0o500 == 0o500 {
        return Ok(false);
    }
    fs::remove_dir(path)
        .map_err(|error| io::Error::other(format!("Could not remove inaccessible fabrication staging at {}: {error}", path.display())))?;
    Ok(true)
}

/// Look up a leaf without following links; only actual absence is a missing slot.
fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn unknown_stage(path: &Path) -> io::Error {
    io::Error::other(format!("Refusing to remove unrecognized fabrication staging at {}", path.display()))
}
