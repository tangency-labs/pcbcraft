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
                #[cfg(unix)]
                let created = rustix::fs::mkdirat(self.file.as_ref(), name, Mode::from_raw_mode(0o777)).map_err(io::Error::from);
                #[cfg(not(unix))]
                let created = fs::create_dir(self.path.join(name));
                match created {
                    Ok(()) => self.sync()?,
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error),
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

    /// Remove a regular leaf only while it still holds exactly `expected`.
    ///
    /// Returns `Ok(true)` once the leaf is removed or was already absent, and `Ok(false)` with
    /// the leaf kept when its bytes differ. On Windows the leaf is opened without write sharing
    /// before the comparison, so no other process can change it until it is removed; a leaf
    /// another process holds open for writing is refused with an error and kept. Unix has no
    /// mandatory locking: a writer that already holds the file open can still change it after
    /// the comparison, and that change is removed with the leaf.
    pub(super) fn remove_if_unchanged(&self, name: &str, expected: &[u8]) -> io::Result<bool> {
        let Some(file) = self.open_leaf_with(name, false, true)? else { return Ok(true) };
        let mut bytes = Vec::new();
        (&file).take(expected.len() as u64 + 1).read_to_end(&mut bytes)?;
        if bytes != expected {
            return Ok(false);
        }
        // The open handle shares deletion, so Windows removes the name while it still denies writers.
        self.remove_file(name)?;
        drop(file);
        Ok(true)
    }

    /// Apply identical no-follow and regular-file checks to reading and durable confirmation.
    fn open_leaf(&self, name: &str, writable: bool) -> io::Result<Option<File>> {
        self.open_leaf_with(name, writable, false)
    }

    /// `open_leaf` with an optional Windows share mode that denies other writers (read and
    /// delete sharing only) for as long as the returned handle lives. Ignored on other hosts.
    fn open_leaf_with(&self, name: &str, writable: bool, deny_writers: bool) -> io::Result<Option<File>> {
        component(name)?;
        #[cfg(not(windows))]
        let _ = deny_writers;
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
                if deny_writers {
                    // FILE_SHARE_READ | FILE_SHARE_DELETE
                    options.share_mode(0x1 | 0x4);
                }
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
                options.custom_flags(0x00200000);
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
