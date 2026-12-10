//! Handle-bound document publication. Paths select a directory once; later I/O uses that
//! verified handle, so replacing a board parent with a symlink cannot redirect a write.

#[cfg(unix)]
use rustix::fs::{AtFlags, Mode, OFlags};
#[cfg(not(unix))]
use std::fs;
#[cfg(not(unix))]
use std::path::PathBuf;

use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    sync::Arc,
};

#[cfg(test)]
thread_local! {
    /// Test seam: while set on this thread, [`Directory::open`] fails as it would with no
    /// descriptors left.
    pub(crate) static DENY_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Test seam: while set on this thread, [`Directory::identity`] fails as an unreadable
    /// identity would.
    pub(crate) static DENY_IDENTITY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[derive(Clone, Debug)]
pub(super) struct Directory {
    file: Arc<File>,
    #[cfg(not(unix))]
    path: PathBuf,
    // Windows forbids renaming/deleting any captured ancestor while these handles live.
    #[cfg(windows)]
    ancestors: Vec<Arc<File>>,
}

impl Directory {
    /// Capture a non-symlink project root. Its caller supplies the trusted host-selected prefix.
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        #[cfg(test)]
        if DENY_OPEN.with(std::cell::Cell::get) {
            return Err(io::Error::other("Too many open files (test)"));
        }
        #[cfg(unix)]
        let file = File::from(rustix::fs::open(path, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?);
        #[cfg(windows)]
        let file = windows_directory(path)?;
        #[cfg(not(any(unix, windows)))]
        let file = File::open(path)?;
        Ok(Self {
            file: Arc::new(file),
            #[cfg(not(unix))]
            path: path.to_owned(),
            #[cfg(windows)]
            ancestors: Vec::new(),
        })
    }

    /// Bind a confirmation token to one captured filesystem directory, independently of its
    /// spelling or a different folder containing identical native documents.
    pub(super) fn identity(&self) -> io::Result<String> {
        #[cfg(test)]
        if DENY_IDENTITY.with(std::cell::Cell::get) {
            return Err(io::Error::other("identity unavailable (test)"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = self.file.metadata()?;
            Ok(format!("{}:{}", metadata.dev(), metadata.ino()))
        }
        #[cfg(windows)]
        {
            let (volume, index) = windows_identity(&self.file)?;
            Ok(format!("{volume:x}:{index:x}"))
        }
        #[cfg(not(any(unix, windows)))]
        {
            Err(io::Error::new(io::ErrorKind::Unsupported, "Stable directory identity is unavailable on this platform"))
        }
    }

    /// Filesystem identity of the directory held for a saved-project read.
    pub(super) fn filesystem_identity(&self) -> io::Result<(u64, u64)> {
        file_filesystem_identity(&self.file)
    }

    /// Refuse a moved/replaced root before passing a private recovery folder to system trash.
    /// Unix compares the captured handle's device/inode; Windows compares the volume serial
    /// number and file index of the captured handle with a fresh no-follow open of `path`.
    /// Other hosts stay unavailable until an equivalent stable identity check is qualified.
    pub(super) fn matches_path(&self, path: &Path) -> io::Result<bool> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let current = Self::open(path)?;
            let before = self.file.metadata()?;
            let after = current.file.metadata()?;
            Ok(before.dev() == after.dev() && before.ino() == after.ino())
        }
        #[cfg(windows)]
        {
            let current = windows_directory(path)?;
            Ok(windows_identity(&self.file)? == windows_identity(&current)?)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = path;
            Err(io::Error::new(io::ErrorKind::Unsupported, "Safe per-part deletion is not available on this platform"))
        }
    }

    /// Open one directory component without following links. Creation never adopts a raced-in
    /// symlink: an AlreadyExists result still goes through the no-follow open and type check.
    pub(super) fn child(&self, name: &str, create: bool) -> io::Result<Option<Self>> {
        component(name)?;
        let open = || {
            #[cfg(unix)]
            return rustix::fs::openat(
                self.file.as_ref(),
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map(File::from)
            .map_err(io::Error::from);
            #[cfg(windows)]
            return windows_directory(&self.path.join(name));
            #[cfg(not(any(unix, windows)))]
            return Err(io::Error::new(io::ErrorKind::Unsupported, "Handle-bound directory traversal is unsupported on this platform"));
        };
        let file = match open() {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound && !create => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if self.make_dir(name)? {
                    self.sync()?;
                }
                open()?
            }
            Err(error) => return Err(error),
        };
        Ok(Some(Self {
            file: Arc::new(file),
            #[cfg(not(unix))]
            path: self.path.join(name),
            #[cfg(windows)]
            ancestors: self.ancestors.iter().cloned().chain(std::iter::once(self.file.clone())).collect(),
        }))
    }

    /// List a bounded set of UTF-8 entry names at this exact directory, without opening leaves.
    /// Non-UTF-8 entries still consume the traversal budget.
    pub(super) fn names(&self, remaining: &mut usize) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        let mut count = |name: Option<&str>| -> io::Result<()> {
            if matches!(name, Some("." | "..")) {
                return Ok(());
            }
            *remaining = remaining.checked_sub(1).ok_or_else(|| io::Error::other("Project has too many directory entries"))?;
            if let Some(name) = name {
                names.push(name.to_owned());
            }
            Ok(())
        };
        #[cfg(unix)]
        for entry in rustix::fs::Dir::read_from(self.file.as_ref())? {
            count(entry?.file_name().to_str().ok())?;
        }
        #[cfg(not(unix))]
        for entry in fs::read_dir(&self.path)? {
            count(entry?.file_name().to_str())?;
        }
        Ok(names)
    }

    /// Create one directory entry through this parent. Returns `true` only when this call made
    /// it, and `false` when the name already existed, whether a folder made by another process,
    /// a file or a link; callers that remove what they created must record only `true`. Nothing
    /// is opened or synced here, so the caller can record ownership before any later step fails.
    pub(super) fn make_dir(&self, name: &str) -> io::Result<bool> {
        component(name)?;
        #[cfg(unix)]
        let created = rustix::fs::mkdirat(self.file.as_ref(), name, Mode::from_raw_mode(0o777)).map_err(io::Error::from);
        #[cfg(not(unix))]
        let created = fs::create_dir(self.path.join(name));
        match created {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Open a regular leaf through this parent and reject symlinks, reparse points and special files.
    /// Nonblocking Unix open prevents a raced-in FIFO from stalling the file worker.
    pub(super) fn open_file(&self, name: &str) -> io::Result<Option<File>> {
        self.open_leaf(name, false)
    }

    /// Confirm the exact bytes and flush the same handle. Windows FlushFileBuffers requires
    /// write access; ordinary reads remain read-only and this open never creates or truncates.
    pub(super) fn confirm_file(&self, name: &str, expected: &[u8]) -> io::Result<()> {
        let file = self.open_leaf(name, cfg!(windows))?.ok_or_else(|| io::Error::other("Published file disappeared"))?;
        let mut bytes = Vec::new();
        (&file).take(expected.len() as u64 + 1).read_to_end(&mut bytes)?;
        if bytes != expected {
            return Err(io::Error::other("Published revision bytes differ"));
        }
        file.sync_all()
    }

    /// Apply identical no-follow and regular-file checks to reading and durable confirmation.
    fn open_leaf(&self, name: &str, writable: bool) -> io::Result<Option<File>> {
        component(name)?;
        #[cfg(unix)]
        let opened = rustix::fs::openat(
            self.file.as_ref(),
            name,
            (if writable { OFlags::RDWR } else { OFlags::RDONLY }) | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(io::Error::from);
        #[cfg(not(unix))]
        let opened = {
            let mut options = fs::OpenOptions::new();
            options.read(true);
            options.write(writable);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                options.custom_flags(0x00200000);
            }
            options.open(self.path.join(name))
        };
        let file = match opened {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other("Reparse-point document refused"));
            }
        }
        if !metadata.is_file() {
            return Err(io::Error::other("Document is not a regular file"));
        }
        Ok(Some(file))
    }

    /// Read a bounded regular leaf through its captured parent; an absent leaf remains absent.
    pub(super) fn read(&self, name: &str, limit: usize) -> io::Result<Option<Vec<u8>>> {
        let Some(file) = self.open_file(name)? else { return Ok(None) };
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > limit {
            return Err(io::Error::other("Document exceeds size limit"));
        }
        Ok(Some(bytes))
    }

    /// Create an unused recovery temporary without following or truncating an existing leaf.
    pub(super) fn create(&self, name: &str) -> io::Result<File> {
        component(name)?;
        #[cfg(unix)]
        return rustix::fs::openat(
            self.file.as_ref(),
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )
        .map(File::from)
        .map_err(io::Error::from);
        #[cfg(not(unix))]
        return fs::OpenOptions::new().write(true).create_new(true).open(self.path.join(name));
    }

    /// Create a new regular document through this captured folder, refusing an existing leaf
    /// or link rather than replacing or following it. Unlike [`Self::create`], ordinary
    /// permissions apply (subject to the process umask), so other tools can read the document.
    pub(super) fn create_document(&self, name: &str) -> io::Result<File> {
        component(name)?;
        #[cfg(unix)]
        return rustix::fs::openat(
            self.file.as_ref(),
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o666),
        )
        .map(File::from)
        .map_err(io::Error::from);
        #[cfg(not(unix))]
        return fs::OpenOptions::new().write(true).create_new(true).open(self.path.join(name));
    }

    /// Atomically rename a leaf between captured parents. A final symlink is replaced, never followed.
    pub(super) fn rename(&self, name: &str, destination: &Self, new_name: &str) -> io::Result<()> {
        component(name)?;
        component(new_name)?;
        #[cfg(unix)]
        return rustix::fs::renameat(self.file.as_ref(), name, destination.file.as_ref(), new_name).map_err(io::Error::from);
        #[cfg(not(unix))]
        return fs::rename(self.path.join(name), destination.path.join(new_name));
    }

    /// Publish a complete staged file under an unused name. Hard-link creation is atomic and
    /// refuses collisions on all supported hosts, without replacing an immutable revision.
    pub(super) fn publish_new(&self, staged: &str, destination: &Self, name: &str) -> io::Result<()> {
        component(staged)?;
        component(name)?;
        #[cfg(unix)]
        rustix::fs::linkat(self.file.as_ref(), staged, destination.file.as_ref(), name, AtFlags::empty())?;
        #[cfg(not(unix))]
        fs::hard_link(self.path.join(staged), destination.path.join(name))?;
        Ok(())
    }

    /// Open a reusable writable lock through its captured parent, refusing links and devices.
    /// On Windows a new lock file is created hidden; an existing one keeps its attributes.
    pub(super) fn lock_file(&self, name: &str) -> io::Result<File> {
        component(name)?;
        #[cfg(unix)]
        let file = File::from(rustix::fs::openat(
            self.file.as_ref(),
            name,
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?);
        #[cfg(not(unix))]
        let file = {
            let mut options = fs::OpenOptions::new();
            options.read(true).write(true).create(true).truncate(false);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                options.custom_flags(0x00200000).attributes(crate::FILE_ATTRIBUTE_HIDDEN);
            }
            options.open(self.path.join(name))?
        };
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("Lock is not a regular file"));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if file.metadata()?.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other("Reparse-point lock refused"));
            }
        }
        Ok(file)
    }

    /// Remove a leaf entry rather than following it. Missing entries are already removed.
    pub(super) fn remove_file(&self, name: &str) -> io::Result<()> {
        component(name)?;
        #[cfg(unix)]
        let removed = rustix::fs::unlinkat(self.file.as_ref(), name, AtFlags::empty()).map_err(io::Error::from);
        #[cfg(not(unix))]
        let removed = fs::remove_file(self.path.join(name));
        match removed {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    /// Remove only an empty directory entry; no symlink is followed and user contents prevent removal.
    pub(super) fn remove_dir(&self, name: &str) -> io::Result<()> {
        component(name)?;
        #[cfg(unix)]
        return rustix::fs::unlinkat(self.file.as_ref(), name, AtFlags::REMOVEDIR).map_err(io::Error::from);
        #[cfg(not(unix))]
        return fs::remove_dir(self.path.join(name));
    }

    /// Flush the captured directory where supported, without resolving its pathname again.
    pub(super) fn sync(&self) -> io::Result<()> {
        #[cfg(unix)]
        self.file.sync_all()?;
        Ok(())
    }
}

/// Identify the entry `name` inside `parent` without following it or opening it on Unix,
/// in the same format as [`file_identity`] and [`Directory::identity`]. A missing entry is
/// `NotFound`. Windows opens the entry briefly, allowing delete sharing, and closes it before
/// returning, so a later removal is not blocked by this handle.
pub(super) fn entry_identity(parent: &Directory, name: &str) -> io::Result<String> {
    component(name)?;
    #[cfg(unix)]
    {
        let stat = rustix::fs::statat(parent.file.as_ref(), name, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(format!("{}:{}", stat.st_dev, stat.st_ino))
    }
    #[cfg(not(unix))]
    return path_identity(&parent.path.join(name));
}

/// Identify an entry by path without following a final link, for platforms without a
/// handle-relative stat. Windows opens the entry briefly with delete sharing.
#[cfg(not(unix))]
fn path_identity(path: &Path) -> io::Result<String> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_READ_ATTRIBUTES; share read, write and delete; backup semantics; open reparse point.
        let file = fs::OpenOptions::new().access_mode(0x80).share_mode(0x1 | 0x2 | 0x4).custom_flags(0x02000000 | 0x00200000).open(path)?;
        let (volume, index) = windows_identity(&file)?;
        Ok(format!("{volume:x}:{index:x}"))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(io::Error::new(io::ErrorKind::Unsupported, "Stable file identity is unavailable on this platform"))
    }
}

/// Identify an open file in the same format as [`entry_identity`].
pub(super) fn file_identity(file: &File) -> io::Result<String> {
    #[cfg(unix)]
    {
        let stat = rustix::fs::fstat(file)?;
        Ok(format!("{}:{}", stat.st_dev, stat.st_ino))
    }
    #[cfg(windows)]
    {
        let (volume, index) = windows_identity(file)?;
        Ok(format!("{volume:x}:{index:x}"))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        Err(io::Error::new(io::ErrorKind::Unsupported, "Stable file identity is unavailable on this platform"))
    }
}

/// A volume/device and file ID obtained from the held file or directory, never from its name.
pub(super) fn file_filesystem_identity(file: &File) -> io::Result<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        Ok((metadata.dev(), metadata.ino()))
    }
    #[cfg(windows)]
    {
        let (volume, index) = windows_identity(file)?;
        if index == 0 {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "The selected filesystem did not provide a file ID"));
        }
        Ok((volume, index))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        Err(io::Error::new(io::ErrorKind::Unsupported, "Stable file identity is unavailable on this platform"))
    }
}

/// Only one portable leaf is accepted by handle-relative operations, never traversal or a prefix.
fn component(name: &str) -> io::Result<()> {
    if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
        Err(io::Error::other("Invalid directory-relative component"))
    } else {
        Ok(())
    }
}

/// Windows holds every verified directory without FILE_SHARE_DELETE, making subsequent relative
/// path operations stable. OPEN_REPARSE_POINT opens the entry itself, which is then type-checked.
#[cfg(windows)]
fn windows_directory(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let file = fs::OpenOptions::new().read(true).share_mode(0x1 | 0x2).custom_flags(0x02000000 | 0x00200000).open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 {
        return Err(io::Error::other("Not a regular directory"));
    }
    Ok(file)
}

/// The volume serial number and file index that identify an open file or directory on
/// Windows, read from the handle itself so a later rename or replacement of the path is seen.
/// Fails when the file system reports the all-ones index (ReFS uses it for identifiers that
/// do not fit in 64 bits), because every such file would then share one identity.
#[cfg(windows)]
fn windows_identity(file: &File) -> io::Result<(u64, u64)> {
    let information = winapi_util::file::information(file)?;
    let index = information.file_index();
    if index == u64::MAX {
        return Err(io::Error::other("This drive does not report a stable file identifier"));
    }
    Ok((information.volume_serial_number(), index))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::io::Write;

    /// Leaf symlinks cannot be read or truncated, even after the parent handle is captured.
    #[cfg(unix)]
    #[test]
    fn leaf_links_cannot_redirect_reads_or_creation() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.json");
        std::fs::write(&outside, b"private").unwrap();
        let parent = dir.path().join("parent");
        std::fs::create_dir(&parent).unwrap();
        let directory = Directory::open(&parent).unwrap();
        std::os::unix::fs::symlink(&outside, parent.join("board.json")).unwrap();
        assert!(directory.read("board.json", 100).is_err());
        assert!(directory.create("board.json").is_err());
        let mut staged = directory.create("temporary").unwrap();
        staged.write_all(b"replacement").unwrap();
        drop(staged);
        directory.rename("temporary", &directory, "board.json").unwrap();
        assert_eq!(std::fs::read(&outside).unwrap(), b"private");
        assert_eq!(directory.read("board.json", 100).unwrap().unwrap(), b"replacement");
    }

    /// A directory's identity is stable across opens and spellings and differs between
    /// folders, so deletion tokens and moved-root checks work on Windows (#707).
    #[cfg(windows)]
    #[test]
    fn windows_identity_binds_one_directory() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        let captured = Directory::open(&first).unwrap();
        assert_eq!(captured.identity().unwrap(), Directory::open(&first).unwrap().identity().unwrap());
        assert_ne!(captured.identity().unwrap(), Directory::open(&second).unwrap().identity().unwrap());
        assert!(captured.matches_path(&first).unwrap());
        assert!(captured.matches_path(&dir.path().join("second").join("..").join("first")).unwrap());
        assert!(!captured.matches_path(&second).unwrap());
    }

    /// On Windows a new directory lock is created hidden, as its leading dot hides it on Linux and
    /// macOS (#160 did the same for project save locks). A visible lock left by an earlier build
    /// keeps its attributes and still locks.
    #[cfg(windows)]
    #[test]
    fn windows_directory_locks_are_created_hidden() {
        use std::os::windows::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let hidden = |name: &str| std::fs::metadata(dir.path().join(name)).unwrap().file_attributes() & crate::FILE_ATTRIBUTE_HIDDEN != 0;
        let directory = Directory::open(dir.path()).unwrap();
        let fresh = directory.lock_file(".library-publish.pcbcraft-lock").unwrap();
        fresh.try_lock().unwrap();
        assert!(hidden(".library-publish.pcbcraft-lock"));

        std::fs::write(dir.path().join(".earlier.pcbcraft-lock"), b"").unwrap();
        directory.lock_file(".earlier.pcbcraft-lock").unwrap().try_lock().unwrap();
        assert!(!hidden(".earlier.pcbcraft-lock"));
    }

    /// Windows denies ancestor renaming while a verified descendant binding is alive.
    #[cfg(windows)]
    #[test]
    fn captured_ancestors_cannot_be_replaced_on_windows() {
        let dir = tempfile::tempdir().unwrap();
        let root = Directory::open(dir.path()).unwrap();
        let boards = root.child("boards", true).unwrap().unwrap();
        let board = boards.child("board-test", true).unwrap().unwrap();
        drop(boards);
        assert!(std::fs::rename(dir.path().join("boards"), dir.path().join("renamed")).is_err());
        drop(board);
        std::fs::rename(dir.path().join("boards"), dir.path().join("renamed")).unwrap();
    }
}
