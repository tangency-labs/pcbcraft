//! Private, destination-scoped staging with a nonblocking parent lock and descriptor-relative I/O.

use rustix::{
    fs::{
        AtFlags, Dir, FileType, FlockOperation, Mode, OFlags, Stat, StatxFlags, chmodat, fchmod, flock, fstat, mkdirat, open, openat, readlinkat,
        statat, statx, symlinkat, unlinkat,
    },
    io::Errno,
    process::geteuid,
};
use sha2::{Digest, Sha256};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

const PREFIX: &str = ".pcbcraft-fabrication-v1-";
const MAX_ANCESTOR_STEPS: usize = 4096;

/// A concurrently spawned child can inherit a duplicate of the open file description
/// until exec, even with CLOEXEC. End the lock with the publication, without waiting
/// for the last duplicate to close.
pub(super) struct ParentLock(File);

impl ParentLock {
    pub(super) fn file(&self) -> &File {
        &self.0
    }
}

impl Drop for ParentLock {
    fn drop(&mut self) {
        // Closing the handle remains the fallback if explicit unlock fails.
        let _ = flock(&self.0, FlockOperation::Unlock);
    }
}

/// The marker precedes any staged directory; it stays until directory cleanup succeeds.
/// All publisher calls hold the same parent lock from marker inspection through cleanup,
/// and bind every staging, cleanup, commit and sync operation to that opened parent fd.
pub(super) struct Stage {
    lock: ParentLock,
    slot: File,
    marker_name: String,
    dir_name: String,
    tag: String,
    display_parent: PathBuf,
}

impl Stage {
    /// Under the parent lock, validate the parent directory and optional project-exclusion
    /// boundary, then recover only the marked slot for this exact destination name.
    /// Never scan for temporary directories or adopt an unmarked, occupied slot.
    #[cfg(test)]
    pub(super) fn begin(parent: &Path, destination: &Path) -> io::Result<Self> {
        Self::begin_with_excluded_root(parent, destination, None)
    }

    /// Open, validate and lock `parent`, check that the opened parent handle and destination
    /// entry sit outside `excluded_root`, and prepare the private marked staging slot strictly
    /// through descriptor-relative operations on that parent fd.
    pub(super) fn begin_with_excluded_root(parent: &Path, destination: &Path, excluded_root: Option<&Path>) -> io::Result<Self> {
        let name = destination.file_name().ok_or_else(|| io::Error::other("A fabrication package needs a destination folder name."))?;
        validate_leaf_name(name)?;
        let bytes = name.as_bytes();
        if bytes.get(..PREFIX.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(PREFIX.as_bytes())) {
            return Err(io::Error::other("The fabrication package name is reserved for staging."));
        }
        // Require a directory at open, before even a malformed path can block on a FIFO.
        let lock = File::from(open(parent, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?);
        if let Some(root) = excluded_root {
            ensure_outside_project(&lock, name, root)?;
        }
        let parent_stat = fstat(&lock)?;
        if parent_stat.st_uid != geteuid().as_raw() || parent_stat.st_mode & 0o022 != 0 {
            return Err(io::Error::other("The fabrication destination parent must be a directory owned by this user and not writable by others."));
        }
        flock(&lock, FlockOperation::NonBlockingLockExclusive)
            .map_err(|error| io::Error::other(format!("Could not lock the fabrication destination parent (busy or unsupported): {error}")))?;
        let guard = ParentLock(lock);
        let lock = guard.file();
        if let Some(root) = excluded_root {
            ensure_outside_project(lock, name, root)?;
        }
        let key = format!("{PREFIX}{:x}", Sha256::digest(bytes));
        let marker_name = format!("{key}.owner");
        let dir_name = format!("{key}.stage");
        let tag = format!("{key}.pcbcraft-owned");
        let display_parent = parent.to_owned();
        match stat_at(lock, &marker_name)? {
            Some(_) => clean_at(lock, &marker_name, &dir_name, &tag, &display_parent)?,
            None if stat_at(lock, &dir_name)?.is_some() => return Err(unknown_stage(&display_parent.join(&dir_name))),
            None => {}
        }
        // Atomic creation of the marker binds the otherwise unused slot before creating it.
        symlinkat(&tag, lock, &marker_name)?;
        if let Err(error) = mkdirat(lock, &dir_name, Mode::from_raw_mode(0o700)) {
            // A failed mkdir didn't grant ownership of a directory that might have appeared.
            let error = io::Error::from(error);
            return Err(match unlinkat(lock, &marker_name, AtFlags::empty()) {
                Ok(()) => error,
                Err(cleanup) => io::Error::other(format!("{error}; staging marker cleanup failed: {cleanup}")),
            });
        }
        let slot = match open_and_chmod_dir_at(lock, &dir_name, 0o700) {
            Ok(slot) => slot,
            Err(error) => {
                // Keep the marked slot for recovery if cleanup cannot complete.
                return Err(match clean_at(lock, &marker_name, &dir_name, &tag, &display_parent) {
                    Ok(()) => error,
                    Err(cleanup) => io::Error::other(format!("{error}; staging cleanup failed: {cleanup}")),
                });
            }
        };
        Ok(Self { lock: guard, slot, marker_name, dir_name, tag, display_parent })
    }

    /// The validated, exclusively locked parent directory handle.
    pub(super) fn parent_fd(&self) -> &File {
        self.lock.file()
    }

    /// The private marked `.stage` directory handle opened through `parent_fd`.
    pub(super) fn slot_fd(&self) -> &File {
        &self.slot
    }

    /// Re-verify that this bound parent handle and destination leaf remain outside `excluded_root`.
    pub(super) fn verify_outside_project(&self, dest_name: &OsStr, excluded_root: Option<&Path>) -> io::Result<()> {
        if let Some(root) = excluded_root {
            ensure_outside_project(self.parent_fd(), dest_name, root)?;
        }
        Ok(())
    }

    /// Display/inspection path of the staged package directory (never used for production I/O).
    pub(super) fn package_display_path(&self) -> PathBuf {
        self.display_parent.join(&self.dir_name).join("package")
    }

    /// Reclaim a marked slot only if it still holds the expected private shape. Keep both
    /// marker and unexpected data on refusal. Returns the still-locked parent directory handle
    /// so the caller can sync it before releasing the parent lock.
    pub(super) fn clean(self) -> (io::Result<()>, ParentLock) {
        let Self { lock, slot, marker_name, dir_name, tag, display_parent } = self;
        drop(slot);
        let result = clean_at(lock.file(), &marker_name, &dir_name, &tag, &display_parent);
        (result, lock)
    }
}

/// Mount identity of an opened directory handle used to verify that child entries and
/// descriptors stay on the same VFS mount without crossing bind mounts or submounts.
/// On Linux >= 5.8, `statx(STATX_MNT_ID)` identifies the VFS mount directly, which stays
/// consistent across directories and regular files on overlayfs (where directories report the
/// overlayfs virtual `st_dev` while regular files report the underlying layer's `st_dev`).
/// When `STATX_MNT_ID` is unavailable, falls back to comparing `st_dev`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct DirMount {
    mnt_id: Option<u64>,
    dev: u64,
}

impl DirMount {
    /// Capture the open directory's mount ID and fallback device; propagate lookup errors.
    pub(super) fn from_fd(dir_fd: &File, dir_stat: &Stat) -> io::Result<Self> {
        Ok(Self { mnt_id: mount_id_of_fd(dir_fd)?, dev: dir_stat.st_dev })
    }

    #[cfg(test)]
    /// Supply a mount ID or device-only fallback for tests.
    pub(super) fn from_raw(mnt_id: Option<u64>, dev: u64) -> Self {
        Self { mnt_id, dev }
    }

    #[cfg(test)]
    /// Return the optional captured mount ID for test assertions.
    pub(super) fn mnt_id(self) -> Option<u64> {
        self.mnt_id
    }

    /// Compare a named child without following links. Use its device only if the parent lacks
    /// a mount ID; propagate lookup errors and reject a missing child ID otherwise.
    pub(super) fn matches_entry(&self, dir_fd: &File, name: &OsStr, entry_dev: u64) -> io::Result<bool> {
        match self.mnt_id {
            Some(expected) => Ok(mount_id_at(dir_fd, name)? == Some(expected)),
            None => Ok(entry_dev == self.dev),
        }
    }

    /// Compare an open member by mount ID, propagating errors, or by device for a device-only parent.
    pub(super) fn matches_fd(&self, fd: &File, fd_dev: u64) -> io::Result<bool> {
        match self.mnt_id {
            Some(expected) => Ok(mount_id_of_fd(fd)? == Some(expected)),
            None => Ok(fd_dev == self.dev),
        }
    }
}

/// Read the open file's mount ID. Missing support or EPERM yields None; other errors propagate.
fn mount_id_of_fd(fd: &File) -> io::Result<Option<u64>> {
    match statx(fd, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID) {
        Ok(stx) if stx.stx_mask & StatxFlags::MNT_ID.bits() != 0 => Ok(Some(stx.stx_mnt_id)),
        Ok(_) | Err(Errno::NOSYS | Errno::PERM | Errno::OPNOTSUPP) => Ok(None),
        Err(error) => Err(io::Error::from(error)),
    }
}

/// Query a directory entry without following links. Missing support or EPERM yields None;
/// other errors, including disappearance of the entry, propagate.
fn mount_id_at(dir_fd: &File, name: &OsStr) -> io::Result<Option<u64>> {
    match statx(dir_fd, name, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::MNT_ID) {
        Ok(stx) if stx.stx_mask & StatxFlags::MNT_ID.bits() != 0 => Ok(Some(stx.stx_mnt_id)),
        Ok(_) | Err(Errno::NOSYS | Errno::PERM | Errno::OPNOTSUPP) => Ok(None),
        Err(error) => Err(io::Error::from(error)),
    }
}

/// Reject traversal or separator syntax in a single directory leaf name.
pub(super) fn validate_leaf_name(name: &OsStr) -> io::Result<()> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes == b"." || bytes == b".." || bytes.contains(&b'/') || bytes.contains(&0) {
        return Err(io::Error::other("A fabrication package needs a single destination folder name."));
    }
    Ok(())
}

/// Open a newly created private subdirectory through `parent_fd` without following symlinks and
/// install `mode` on that handle. Falls back to `chmodat` after `statat` verification only if a
/// restrictive umask stripped owner read/execute bits between `mkdirat` and `openat`.
pub(super) fn open_and_chmod_dir_at(parent_fd: &File, name: &str, mode: u32) -> io::Result<File> {
    let uid = geteuid().as_raw();
    let parent_stat = fstat(parent_fd)?;
    let parent_mount = DirMount::from_fd(parent_fd, &parent_stat)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = match openat(parent_fd, name, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::ACCESS) => {
            let stat = statat(parent_fd, name, AtFlags::SYMLINK_NOFOLLOW)?;
            if FileType::from_raw_mode(stat.st_mode) != FileType::Directory
                || stat.st_uid != uid
                || stat.st_dev != parent_stat.st_dev
                || !parent_mount.matches_entry(parent_fd, OsStr::new(name), stat.st_dev)?
            {
                return Err(io::Error::other("Expected a private staging directory."));
            }
            chmodat(parent_fd, name, Mode::from_raw_mode(mode), AtFlags::empty())?;
            File::from(openat(parent_fd, name, flags, Mode::empty())?)
        }
        Err(error) => return Err(io::Error::from(error)),
    };
    let stat = fstat(&file)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory
        || stat.st_uid != uid
        || stat.st_dev != parent_stat.st_dev
        || !parent_mount.matches_fd(&file, stat.st_dev)?
    {
        return Err(io::Error::other("Expected a private staging directory."));
    }
    fchmod(&file, Mode::from_raw_mode(mode))?;
    Ok(file)
}

/// Verify that `parent_fd` and any existing entry at `dest_name` inside `parent_fd` lie outside
/// `project_root`, using only opened directory descriptors and upward `..` ancestry confirmation.
pub(super) fn ensure_outside_project(parent_fd: &File, dest_name: &OsStr, project_root: &Path) -> io::Result<()> {
    validate_leaf_name(dest_name)?;
    let root_fd = File::from(
        open(project_root, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
            .map_err(|error| io::Error::other(format!("Cannot verify {}: {error}", project_root.display())))?,
    );
    let root_stat = fstat(&root_fd)?;
    let root_id = (root_stat.st_dev, root_stat.st_ino);
    check_dir_outside_root(parent_fd, root_id)?;
    let Some(dest_stat) = stat_at_os(parent_fd, dest_name)? else {
        return Ok(());
    };
    if (dest_stat.st_dev, dest_stat.st_ino) == root_id {
        return Err(outside_project_error());
    }
    if matches!(FileType::from_raw_mode(dest_stat.st_mode), FileType::Directory | FileType::Symlink) {
        match openat(parent_fd, dest_name, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()) {
            Ok(dest_fd) => {
                let dest_dir = File::from(dest_fd);
                check_dir_outside_root(&dest_dir, root_id)?;
            }
            Err(Errno::NOTDIR | Errno::NOENT | Errno::LOOP) => {}
            Err(error) => return Err(io::Error::from(error)),
        }
    }
    Ok(())
}

/// Walk upward from `dir_fd` via `openat("..")`, refusing if any ancestor matches `root_id`,
/// then re-confirm each climbed directory's immediate `..` parent top-down so a concurrent move
/// into the project during the walk fails closed.
fn check_dir_outside_root(dir_fd: &File, root_id: (u64, u64)) -> io::Result<()> {
    let identity = |file: &File| -> io::Result<(u64, u64)> {
        let stat = fstat(file)?;
        Ok((stat.st_dev, stat.st_ino))
    };
    let mut current = dir_fd.try_clone()?;
    let mut climbed = Vec::new();
    for _ in 0..MAX_ANCESTOR_STEPS {
        let here = identity(&current)?;
        if here == root_id {
            return Err(outside_project_error());
        }
        let up = File::from(openat(&current, "..", OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?);
        let up_id = identity(&up)?;
        if up_id == here {
            for (child, expected_parent) in climbed.into_iter().rev() {
                let confirmed = File::from(openat(&child, "..", OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?);
                let confirmed_id = identity(&confirmed)?;
                if confirmed_id == root_id {
                    return Err(outside_project_error());
                }
                if confirmed_id != expected_parent {
                    return Err(io::Error::other("Fabrication destination ancestry changed during verification."));
                }
            }
            return Ok(());
        }
        climbed.push((current, up_id));
        current = up;
    }
    Err(io::Error::other("Fabrication destination ancestry exceeded depth limit."))
}

fn outside_project_error() -> io::Error {
    io::Error::other("Choose a fabrication package folder outside the open project.")
}

/// Reclaim a marked slot strictly through `parent_fd`. Keep both marker and unexpected data on
/// refusal. The marker alone is also a valid state.
fn clean_at(parent_fd: &File, marker_name: &str, dir_name: &str, tag: &str, display_parent: &Path) -> io::Result<()> {
    let uid = geteuid().as_raw();
    let marker_path = display_parent.join(marker_name);
    let marker = statat(parent_fd, marker_name, AtFlags::SYMLINK_NOFOLLOW)?;
    if FileType::from_raw_mode(marker.st_mode) != FileType::Symlink || marker.st_uid != uid {
        return Err(unknown_stage(&marker_path));
    }
    let link = readlinkat(parent_fd, marker_name, Vec::new())?;
    if link.as_bytes() != tag.as_bytes() {
        return Err(unknown_stage(&marker_path));
    }
    let dir_path = display_parent.join(dir_name);
    if let Some(dir) = stat_at(parent_fd, dir_name)? {
        let parent_stat = fstat(parent_fd)?;
        let parent_mount = DirMount::from_fd(parent_fd, &parent_stat)?;
        if FileType::from_raw_mode(dir.st_mode) != FileType::Directory
            || dir.st_uid != uid
            || dir.st_mode & 0o077 != 0
            || dir.st_dev != parent_stat.st_dev
            || !parent_mount.matches_entry(parent_fd, OsStr::new(dir_name), dir.st_dev)?
        {
            return Err(unknown_stage(&dir_path));
        }
        if remove_inaccessible_setup_directory_at(parent_fd, dir_name, &dir, &dir_path)? {
            unlinkat(parent_fd, marker_name, AtFlags::empty())?;
            return Ok(());
        }
        let slot_fd =
            File::from(openat(parent_fd, dir_name, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?);
        let slot_stat = fstat(&slot_fd)?;
        if slot_stat.st_dev != dir.st_dev
            || slot_stat.st_ino != dir.st_ino
            || slot_stat.st_uid != uid
            || slot_stat.st_mode & 0o077 != 0
            || !parent_mount.matches_fd(&slot_fd, slot_stat.st_dev)?
        {
            return Err(unknown_stage(&dir_path));
        }
        for item_name in read_dir_names(&slot_fd)? {
            let item_path = dir_path.join(&item_name);
            if item_name.as_bytes() != b"package" {
                return Err(unknown_stage(&item_path));
            }
            let package = statat(&slot_fd, "package", AtFlags::SYMLINK_NOFOLLOW)?;
            if FileType::from_raw_mode(package.st_mode) != FileType::Directory
                || package.st_uid != uid
                || package.st_dev != dir.st_dev
                || !parent_mount.matches_entry(&slot_fd, OsStr::new("package"), package.st_dev)?
            {
                return Err(unknown_stage(&item_path));
            }
            if remove_inaccessible_setup_directory_at(&slot_fd, "package", &package, &item_path)? {
                continue;
            }
            let package_fd =
                File::from(openat(&slot_fd, "package", OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?);
            let package_stat = fstat(&package_fd)?;
            if package_stat.st_dev != package.st_dev
                || package_stat.st_ino != package.st_ino
                || package_stat.st_uid != uid
                || !parent_mount.matches_fd(&package_fd, package_stat.st_dev)?
            {
                return Err(unknown_stage(&item_path));
            }
            let members = read_dir_names(&package_fd)?;
            for member_name in &members {
                let meta = statat(&package_fd, member_name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)?;
                if FileType::from_raw_mode(meta.st_mode) != FileType::RegularFile
                    || meta.st_uid != uid
                    || !parent_mount.matches_entry(&package_fd, member_name.as_os_str(), meta.st_dev)?
                {
                    return Err(unknown_stage(&item_path.join(member_name)));
                }
            }
            for member_name in &members {
                unlinkat(&package_fd, member_name.as_os_str(), AtFlags::empty())?;
            }
            drop(package_fd);
            unlinkat(&slot_fd, "package", AtFlags::REMOVEDIR)?;
        }
        drop(slot_fd);
        unlinkat(parent_fd, dir_name, AtFlags::REMOVEDIR)?;
    }
    unlinkat(parent_fd, marker_name, AtFlags::empty())?;
    Ok(())
}

/// Enumerate every entry name directly inside an already-opened directory fd, skipping `.` and `..`.
pub(super) fn read_dir_names(dir_fd: &File) -> io::Result<Vec<OsString>> {
    let iter_fd = openat(dir_fd, ".", OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
    let dir = Dir::new(iter_fd)?;
    let mut names = Vec::new();
    for entry in dir {
        let entry = entry?;
        let raw = entry.file_name().to_bytes();
        if raw == b"." || raw == b".." {
            continue;
        }
        names.push(OsStr::from_bytes(raw).to_os_string());
    }
    Ok(names)
}

/// A restrictive umask can mask owner access between mkdir and chmod. For a slot or
/// inner directory already recognized by its caller, let `unlinkat(REMOVEDIR)` verify emptiness
/// without traversal. Refuse anything it cannot remove, without changing its permissions.
fn remove_inaccessible_setup_directory_at(parent_fd: &File, name: &str, stat: &Stat, display: &Path) -> io::Result<bool> {
    if stat.st_mode & 0o500 == 0o500 {
        return Ok(false);
    }
    unlinkat(parent_fd, name, AtFlags::REMOVEDIR)
        .map_err(|error| io::Error::other(format!("Could not remove inaccessible fabrication staging at {}: {error}", display.display())))?;
    Ok(true)
}

/// Look up a leaf inside `parent_fd` without following links; only actual absence is `Ok(None)`.
fn stat_at(parent_fd: &File, name: &str) -> io::Result<Option<Stat>> {
    stat_at_os(parent_fd, OsStr::new(name))
}

/// Stat a native name relative to the parent without following links. Only ENOENT yields None.
fn stat_at_os(parent_fd: &File, name: &OsStr) -> io::Result<Option<Stat>> {
    match statat(parent_fd, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(stat)),
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(io::Error::from(error)),
    }
}

fn unknown_stage(path: &Path) -> io::Error {
    io::Error::other(format!("Refusing to remove unrecognized fabrication staging at {}", path.display()))
}
