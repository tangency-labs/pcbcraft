//! Handle-bound document publication. Paths select a directory once; later I/O uses that
//! verified handle, so replacing a board parent with a symlink cannot redirect a write.

#[cfg(unix)]
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
#[cfg(not(unix))]
use std::fs;
#[cfg(any(not(unix), test))]
use std::path::PathBuf;

#[cfg(test)]
use crate::power_loss::{Op, observe};

use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read},
    path::Path,
    sync::Arc,
    time::Instant,
};

#[derive(Clone, Copy)]
enum ReadKind {
    Document,
    Asset,
    Recovery,
}

#[cfg(test)]
type OutputCheckpoint = Box<dyn FnMut(&str) -> io::Result<()>>;

#[cfg(test)]
thread_local! {
    /// Test seam: while set on this thread, [`Directory::open`] fails as it would with no
    /// descriptors left.
    pub(crate) static DENY_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Test seam: while set on this thread, [`Directory::identity`] fails as an unreadable
    /// identity would.
    pub(crate) static DENY_IDENTITY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Test seam for [`ExternalOutput::write_new`]: tests may interleave filesystem changes or
    /// inject failures at `after_open_parent` (Unix only, inside `check_parent_chain`, after
    /// `openat("..")` opens the next parent during the upward walk), `after_confirm_parent` (Unix
    /// only, inside `check_parent_chain`, after each top-down `openat("..")` confirmation step),
    /// `after_walk` (inside `verify_location`, after `Self::walk` returns and before the
    /// directory-identity comparison), `before_create` (after the pre-check, before creation),
    /// `before_write` (after creation and post-create location check, before writing), and
    /// `after_write` (Unix only, after writing and before the final location check).
    static OUTPUT_CHECKPOINT: std::cell::RefCell<Option<OutputCheckpoint>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn output_checkpoint(step: &str) -> io::Result<()> {
    OUTPUT_CHECKPOINT.with(|hook| hook.borrow_mut().as_mut().map_or(Ok(()), |hook| hook(step)))
}

#[derive(Clone, Debug)]
pub(super) struct Directory {
    file: Arc<File>,
    #[cfg(any(not(unix), test))]
    path: PathBuf,
    // Windows forbids renaming/deleting any captured ancestor while these handles live.
    #[cfg(windows)]
    ancestors: Vec<Arc<File>>,
    #[cfg(windows)]
    share_write: bool,
}

pub(super) fn check_deadline(deadline: Option<Instant>) -> io::Result<()> {
    if deadline.is_some_and(|end| Instant::now() >= end) {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(())
}

impl Directory {
    /// Capture a non-symlink project root. Its caller supplies the trusted host-selected prefix.
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        Self::open_until(path, None)
    }

    pub(super) fn open_until(path: &Path, deadline: Option<Instant>) -> io::Result<Self> {
        Self::open_with(path, true, deadline)
    }

    /// External output selection also denies concurrent Windows reparse-point changes.
    fn open_with(path: &Path, share_write: bool, deadline: Option<Instant>) -> io::Result<Self> {
        check_deadline(deadline)?;
        #[cfg(not(windows))]
        let _ = share_write;
        #[cfg(test)]
        if DENY_OPEN.with(std::cell::Cell::get) {
            return Err(io::Error::other("Too many open files (test)"));
        }
        #[cfg(unix)]
        let file = File::from(rustix::fs::open(path, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?);
        #[cfg(windows)]
        let file = windows_directory(path, share_write, deadline)?;
        #[cfg(not(any(unix, windows)))]
        let file = File::open(path)?;
        Ok(Self {
            file: Arc::new(file),
            #[cfg(any(not(unix), test))]
            path: path.to_owned(),
            #[cfg(windows)]
            ancestors: Vec::new(),
            #[cfg(windows)]
            share_write,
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
            let current = windows_directory(path, self.share_write, None)?;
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
        self.child_component(OsStr::new(name), create, None)
    }

    pub(super) fn child_until(&self, name: &str, deadline: Option<Instant>) -> io::Result<Option<Self>> {
        component(name)?;
        self.child_component(OsStr::new(name), false, deadline)
    }

    /// `name` must have already been validated as one ordinary native filename.
    fn child_component(&self, name: &OsStr, create: bool, deadline: Option<Instant>) -> io::Result<Option<Self>> {
        let open = || {
            check_deadline(deadline)?;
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
            return windows_directory(&self.path.join(name), self.share_write, deadline);
            #[cfg(not(any(unix, windows)))]
            return Err(io::Error::new(io::ErrorKind::Unsupported, "Handle-bound directory traversal is unsupported on this platform"));
        };
        let file = match open() {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound && !create => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if self.make_dir_component(name)? {
                    self.sync()?;
                }
                open()?
            }
            Err(error) => return Err(error),
        };
        Ok(Some(Self {
            file: Arc::new(file),
            #[cfg(any(not(unix), test))]
            path: self.path.join(name),
            #[cfg(windows)]
            ancestors: self.ancestors.iter().cloned().chain(std::iter::once(self.file.clone())).collect(),
            #[cfg(windows)]
            share_write: self.share_write,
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

    /// Whether the entry `name` is itself a directory. Links are never followed, so a link to a
    /// directory is not one, and an entry that has disappeared is not one either.
    pub(super) fn is_directory(&self, name: &str) -> io::Result<bool> {
        component(name)?;
        #[cfg(unix)]
        let directory = rustix::fs::statat(self.file.as_ref(), name, AtFlags::SYMLINK_NOFOLLOW)
            .map(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Directory)
            .map_err(io::Error::from);
        #[cfg(not(unix))]
        let directory = fs::symlink_metadata(self.path.join(name)).map(|metadata| metadata.is_dir());
        match directory {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            directory => directory,
        }
    }

    /// Create one directory entry through this parent. Returns `true` only when this call made
    /// it, and `false` when the name already existed, whether a folder made by another process,
    /// a file or a link; callers that remove what they created must record only `true`. Nothing
    /// is opened or synced here, so the caller can record ownership before any later step fails.
    pub(super) fn make_dir(&self, name: &str) -> io::Result<bool> {
        component(name)?;
        self.make_dir_component(OsStr::new(name))
    }

    /// `name` must have already been validated as one ordinary native filename.
    fn make_dir_component(&self, name: &OsStr) -> io::Result<bool> {
        #[cfg(unix)]
        let created = rustix::fs::mkdirat(self.file.as_ref(), name, Mode::from_raw_mode(0o777)).map_err(io::Error::from);
        #[cfg(not(unix))]
        let created = fs::create_dir(self.path.join(name));
        match created {
            Ok(()) => {
                #[cfg(test)]
                observe(Op::Directory(&self.path.join(name)));
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Open a regular leaf through this parent and reject symlinks, reparse points and special files.
    /// Nonblocking Unix open prevents a raced-in FIFO from stalling the file worker.
    pub(super) fn open_file(&self, name: &str) -> io::Result<Option<File>> {
        self.open_file_until(name, None)
    }

    pub(super) fn open_file_until(&self, name: &str, deadline: Option<Instant>) -> io::Result<Option<File>> {
        self.open_leaf(name, false, deadline)
    }

    /// Confirm the exact bytes and flush the same handle. Windows FlushFileBuffers requires
    /// write access; ordinary reads remain read-only and this open never creates or truncates.
    pub(super) fn confirm_file(&self, name: &str, expected: &[u8]) -> io::Result<()> {
        let file = self.open_leaf(name, cfg!(windows), None)?.ok_or_else(|| io::Error::other("Published file disappeared"))?;
        let mut bytes = Vec::new();
        (&file).take(expected.len() as u64 + 1).read_to_end(&mut bytes)?;
        if bytes != expected {
            return Err(io::Error::other("Published revision bytes differ"));
        }
        file.sync_all()
    }

    /// Apply identical no-follow and regular-file checks to reading and durable confirmation.
    fn open_leaf(&self, name: &str, writable: bool, deadline: Option<Instant>) -> io::Result<Option<File>> {
        check_deadline(deadline)?;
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
        check_deadline(deadline)?;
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
        self.read_bounded(name, limit, ReadKind::Recovery)
    }

    /// The size error reports the observed document prefix, not the unchecked file length.
    pub(super) fn read_document(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        self.read_bounded(name, pcbcraft_engine::persistence::MAX_DOCUMENT_BYTES, ReadKind::Document)
    }

    /// Read a binary project asset up to `MAX_ASSET_BYTES` without reporting `document_bytes`.
    pub(super) fn read_asset(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        self.read_bounded(name, pcbcraft_engine::persistence::MAX_ASSET_BYTES, ReadKind::Asset)
    }

    /// Share the no-follow read while keeping document, asset and recovery diagnostics distinct.
    fn read_bounded(&self, name: &str, limit: usize, kind: ReadKind) -> io::Result<Option<Vec<u8>>> {
        let Some(file) = self.open_file(name)? else { return Ok(None) };
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > limit {
            return Err(io::Error::other(match kind {
                ReadKind::Document => crate::document_size_error(limit, bytes.len()),
                ReadKind::Asset => "asset payload is empty or exceeds its size limit".into(),
                ReadKind::Recovery => "Document exceeds size limit".into(),
            }));
        }
        Ok(Some(bytes))
    }

    /// Create an unused recovery temporary without following or truncating an existing leaf.
    pub(super) fn create(&self, name: &str) -> io::Result<File> {
        component(name)?;
        self.create_component(OsStr::new(name))
    }

    /// `name` must have already been validated as one ordinary native filename.
    fn create_component(&self, name: &OsStr) -> io::Result<File> {
        #[cfg(unix)]
        let file = File::from(rustix::fs::openat(
            self.file.as_ref(),
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?);
        #[cfg(not(unix))]
        let file = fs::OpenOptions::new().write(true).create_new(true).open(self.path.join(name))?;
        #[cfg(test)]
        observe(Op::File(&self.path.join(name)));
        Ok(file)
    }

    /// Create a new regular document through this captured folder, refusing an existing leaf
    /// or link rather than replacing or following it. Unlike [`Self::create`], ordinary
    /// permissions apply (subject to the process umask), so other tools can read the document.
    pub(super) fn create_document(&self, name: &str) -> io::Result<File> {
        component(name)?;
        #[cfg(unix)]
        let file = File::from(rustix::fs::openat(
            self.file.as_ref(),
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o666),
        )?);
        #[cfg(not(unix))]
        let file = fs::OpenOptions::new().write(true).create_new(true).open(self.path.join(name))?;
        #[cfg(test)]
        observe(Op::File(&self.path.join(name)));
        Ok(file)
    }

    /// Atomically rename a leaf between captured parents. A final symlink is replaced, never followed.
    pub(super) fn rename(&self, name: &str, destination: &Self, new_name: &str) -> io::Result<()> {
        component(name)?;
        component(new_name)?;
        #[cfg(unix)]
        rustix::fs::renameat(self.file.as_ref(), name, destination.file.as_ref(), new_name)?;
        #[cfg(not(unix))]
        fs::rename(self.path.join(name), destination.path.join(new_name))?;
        #[cfg(test)]
        observe(Op::Rename(&self.path.join(name), &destination.path.join(new_name)));
        Ok(())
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
        #[cfg(test)]
        if removed.is_ok() {
            observe(Op::Remove(&self.path.join(name)));
        }
        match removed {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    /// Remove only an empty directory entry; no symlink is followed and user contents prevent removal.
    pub(super) fn remove_dir(&self, name: &str) -> io::Result<()> {
        component(name)?;
        #[cfg(unix)]
        rustix::fs::unlinkat(self.file.as_ref(), name, AtFlags::REMOVEDIR)?;
        #[cfg(not(unix))]
        fs::remove_dir(self.path.join(name))?;
        #[cfg(test)]
        observe(Op::Remove(&self.path.join(name)));
        Ok(())
    }

    /// Flush the captured directory where supported, without resolving its pathname again.
    pub(super) fn sync(&self) -> io::Result<()> {
        #[cfg(unix)]
        self.file.sync_all()?;
        #[cfg(test)]
        observe(Op::SyncDir(&self.path));
        Ok(())
    }
}

/// Compare open regular files. The caller's hard link keeps the original identity from being
/// recycled between publication and this comparison, without holding an open archive handle.
#[cfg(unix)]
pub(super) fn same_open_file(first: &File, second: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let (a, b) = (first.metadata()?, second.metadata()?);
    Ok(a.ino() != 0 && a.dev() == b.dev() && a.ino() == b.ino())
}

#[cfg(windows)]
pub(super) fn same_open_file(first: &File, second: &File) -> io::Result<bool> {
    let a = windows_identity(first)?;
    Ok(a.1 != 0 && a == windows_identity(second)?)
}

#[cfg(not(any(unix, windows)))]
pub(super) fn same_open_file(_: &File, _: &File) -> io::Result<bool> {
    Ok(false)
}

/// The directory retained by a split preview, also used to confirm its decoded payloads.
#[derive(Debug)]
pub struct PreviewFolder(pub(super) Directory);

impl PreviewFolder {
    /// Bind a split project's directory for external output checks.
    ///
    /// # Errors
    /// Returns the resolution or open error instead of silently dropping protection.
    pub fn for_project(path: &Path) -> io::Result<Self> {
        Self::open(&std::fs::canonicalize(path)?)
    }

    /// Retain the reader's identity without blocking Windows directory maintenance between exports.
    ///
    /// # Errors
    /// Fails if a delete-sharing handle cannot be obtained for the same pinned directory.
    pub fn into_session(self) -> io::Result<SessionFolder> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, default sharing includes DELETE.
            let file = fs::OpenOptions::new().read(true).custom_flags(0x02000000 | 0x00200000).open(&self.0.path)?;
            if !same_open_file(&self.0.file, &file)? {
                return Err(io::Error::other("Project folder changed while opening"));
            }
            Ok(SessionFolder { file, path: self.0.path })
        }
        #[cfg(not(windows))]
        Ok(SessionFolder { folder: self })
    }

    /// Windows uses paths for child opens, so keep every ancestor pinned during bound reads.
    pub(super) fn open(resolved: &Path) -> io::Result<Self> {
        #[cfg(windows)]
        let root = ExternalOutput::walk(resolved, None)?;
        #[cfg(not(windows))]
        let root = Directory::open(resolved)?;
        Ok(Self(root))
    }
}

/// A split editor session's original directory identity, without long-lived Windows path pins.
#[derive(Debug)]
pub struct SessionFolder {
    #[cfg(windows)]
    file: File,
    #[cfg(windows)]
    path: PathBuf,
    #[cfg(not(windows))]
    folder: PreviewFolder,
}

impl SessionFolder {
    /// Pin the reader's folder for one export, checking identity before accepting a Windows path.
    ///
    /// # Errors
    /// Refuses a missing or replaced project directory on Windows.
    pub fn for_export(&self) -> io::Result<PreviewFolder> {
        #[cfg(windows)]
        {
            let folder = PreviewFolder::open(&self.path)?;
            if !same_open_file(&self.file, &folder.0.file)? {
                return Err(io::Error::other("Project folder changed since opening"));
            }
            Ok(folder)
        }
        #[cfg(not(windows))]
        Ok(PreviewFolder(self.folder.0.clone()))
    }
}

/// A new output selected outside a split project. Retain the directory, not just its spelling,
/// while the caller prepares the output bytes.
#[derive(Debug)]
pub struct ExternalOutput {
    parent: Directory,
    resolved: std::path::PathBuf,
    name: std::ffi::OsString,
    excluded: Directory,
}

impl ExternalOutput {
    /// Resolve existing aliases once, walk the resolved components without following new links,
    /// and refuse the project directory (by identity) anywhere on that walk or on the held
    /// parent's upward Unix ancestry chain.
    pub fn bind(output: &Path, project_folder: &PreviewFolder) -> io::Result<Self> {
        let name = output_filename(output).ok_or_else(|| io::Error::other("snapshot output must have an ordinary filename"))?;
        let parent = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let resolved = std::fs::canonicalize(parent)?;
        let excluded = project_folder.0.clone();
        let parent = Self::walk(&resolved, Some(&excluded))?;
        let bound = Self { parent, resolved, name: name.to_owned(), excluded };
        #[cfg(unix)]
        bound.check_parent_chain()?;
        Ok(bound)
    }

    /// The output name under the directory resolved at bind time, independent of later alias changes.
    pub fn resolved_path(&self) -> std::path::PathBuf {
        self.resolved.join(&self.name)
    }

    fn walk(resolved: &Path, excluded: Option<&Directory>) -> io::Result<Directory> {
        let excluded = excluded.map(Directory::identity).transpose()?;
        let mut chain: Vec<_> = resolved.ancestors().collect();
        let root = chain.pop().ok_or_else(|| io::Error::other("Missing filesystem root"))?;
        let mut directory = Directory::open_with(root, false, None)?;
        loop {
            if let Some(excluded) = &excluded
                && &directory.identity()? == excluded
            {
                return Err(io::Error::other("snapshot output must be outside the input project folder"));
            }
            let Some(path) = chain.pop() else { return Ok(directory) };
            let name =
                path.file_name().filter(|name| ordinary_filename(name)).ok_or_else(|| io::Error::other("Invalid resolved directory component"))?;
            directory = directory.child_component(name, false, None)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        }
    }

    /// Check upwards from the held destination, independently of the walk down its spelling.
    /// Bound the walk by the selected path depth and fail closed if a move makes it deeper.
    /// After reaching root, re-confirm each climbed directory's immediate `..` parent (top-down,
    /// finishing with `self.parent`) so a concurrent move after `openat("..")` during the upward
    /// walk fails closed instead of returning success along the stale parent chain. Because each
    /// confirmation step is a separate `openat("..")` syscall, an ancestor renamed after its own
    /// confirmation step is not re-checked within this same call (see [`Self::write_new`]).
    #[cfg(unix)]
    fn check_parent_chain(&self) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let identity = |file: &File| -> io::Result<_> {
            let metadata = file.metadata()?;
            Ok((metadata.dev(), metadata.ino()))
        };
        let excluded = identity(&self.excluded.file)?;
        let mut directory = self.parent.file.try_clone()?;
        let mut climbed = Vec::new();
        for _ in self.resolved.ancestors() {
            let here = identity(&directory)?;
            if here == excluded {
                return Err(io::Error::other("snapshot output must be outside the input project folder"));
            }
            let up = File::from(rustix::fs::openat(&directory, "..", OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?);
            #[cfg(test)]
            output_checkpoint("after_open_parent")?;
            let up_id = identity(&up)?;
            if up_id == here {
                for (child, expected_parent) in climbed.into_iter().rev() {
                    let current_parent =
                        File::from(rustix::fs::openat(&child, "..", OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?);
                    let current_parent_id = identity(&current_parent)?;
                    if current_parent_id == excluded {
                        return Err(io::Error::other("snapshot output must be outside the input project folder"));
                    }
                    if current_parent_id != expected_parent {
                        return Err(io::Error::other("snapshot output ancestry changed"));
                    }
                    #[cfg(test)]
                    output_checkpoint("after_confirm_parent")?;
                }
                return Ok(());
            }
            climbed.push((directory, up_id));
            directory = up;
        }
        Err(io::Error::other("snapshot output ancestry changed"))
    }

    /// Verify the bound destination still sits at its selected path and outside the excluded
    /// project folder. On Unix, check the upward `..` chain (with a post-root stability
    /// confirmation) before the path walk, on walk errors, and again after the walk and
    /// directory-identity comparison so a concurrent move into the project after [`Self::walk`]
    /// returns or during the upward walk cannot pass on a stale parent chain.
    fn verify_location(&self) -> io::Result<()> {
        #[cfg(unix)]
        self.check_parent_chain()?;
        #[cfg(unix)]
        let current = match Self::walk(&self.resolved, Some(&self.excluded)) {
            Ok(current) => current,
            Err(error) => {
                self.check_parent_chain()?;
                return Err(error);
            }
        };
        #[cfg(not(unix))]
        let current = Self::walk(&self.resolved, Some(&self.excluded))?;
        #[cfg(test)]
        output_checkpoint("after_walk")?;
        let same_directory = current.identity()? == self.parent.identity()?;
        #[cfg(unix)]
        self.check_parent_chain()?;
        if !same_directory {
            return Err(io::Error::other("snapshot output directory changed"));
        }
        Ok(())
    }

    /// Neither POSIX `unlinkat` nor safe `std::fs::remove_file` can conditionally remove a
    /// directory entry only when it still refers to `file`. Close our handle without unlinking
    /// by name so a concurrent replacement placed by another process is never deleted, and report
    /// the cleanup limitation to the caller.
    fn left_in_place(error: io::Error, file: File) -> io::Error {
        drop(file);
        io::Error::new(error.kind(), format!("{error}; created snapshot output could not be safely removed and was left in place"))
    }

    /// Verify the directory selection is still outside the excluded project folder, create the
    /// output exclusively through the bound parent, and write `bytes`.
    ///
    /// # Platform concurrency contract
    ///
    /// - **Windows**: Open directory handles without `FILE_SHARE_DELETE` pin the entire ancestor
    ///   chain of both the excluded project folder and the destination directory against
    ///   concurrent renames, preventing creation inside the project folder.
    /// - **Unix**: POSIX provides no unprivileged directory-move lock across `openat`, no atomic
    ///   "create only outside an excluded ancestor" syscall, and no atomic conditional `unlinkat`.
    ///   Because another process with permission on the parent directories can rename an open
    ///   directory at any syscall boundary, Unix enforces **fail-closed detection at bounded
    ///   verification points** rather than atomic prevention of concurrent external renames:
    ///   1. `verify_location` runs before creation, immediately after creation (before writing
    ///      bytes), and after writing, and each upward `check_parent_chain` re-confirms every
    ///      climbed directory's immediate `..` parent top-down after reaching root.
    ///   2. Moves detected before creation (steady-state paths, symlinks, and moves after `bind`,
    ///      after `Self::walk`, or during the upward `..` walk before that ancestor's own
    ///      confirmation step runs) fail closed without creating a file.
    ///   3. Because each `..` confirmation step is a separate POSIX syscall, an intermediate
    ///      ancestor moved after its own `..` parent is confirmed (and before the remaining
    ///      descendant confirmation steps finish) is not re-observed within that same
    ///      `check_parent_chain` call:
    ///      - In the pre-create check (or between that check and `openat(O_CREAT | O_EXCL)`), an
    ///        empty file can still be created in the moved directory; the immediate post-create
    ///        `verify_location` detects the move before any PNG bytes are written and fails closed.
    ///      - In the post-create check (or between that check and writing), bytes can be written;
    ///        the final post-write `verify_location` detects the move and fails closed.
    ///      - Because neither POSIX `unlinkat` nor safe `std::fs::remove_file` can conditionally
    ///        remove a path only when it still refers to the created file, any post-create failure
    ///        (write failure on any platform, or post-create/post-write location failure on Unix)
    ///        leaves the created entry in place rather than unlinking by name (avoiding deletion of
    ///        a replacement placed by another process) and reports that cleanup limitation in the
    ///        error.
    ///   4. In the final post-write `check_parent_chain`, once an ancestor's `..` confirmation
    ///      syscall succeeds, creation and writing have already completed while that ancestor was
    ///      verified outside the project. A concurrent rename of that already-confirmed ancestor
    ///      between confirmation steps (or any rename after the final confirmation syscall) is
    ///      unprotected and may return `Ok(())` with the output now under the moved ancestor; on
    ///      POSIX this is indistinguishable from another process moving that directory into the
    ///      project after `write_new` returns and is outside the supported protection boundary.
    pub fn write_new(self, bytes: &[u8]) -> io::Result<()> {
        self.create_and_write(bytes)
    }

    /// Like [`Self::write_new`], but the destination appears only once its bytes are complete:
    /// they are staged beside it and hard-linked into place, which never replaces a file. A
    /// failed write removes the staged file and leaves no destination. Where the filesystem
    /// refuses the hard link, this falls back to [`Self::write_new`].
    pub fn publish_complete(self, bytes: &[u8]) -> io::Result<()> {
        self.verify_location()?;
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_nanos());
        let staged = format!(".pcbcraft-export-{}-{nanos}.tmp", std::process::id());
        // Owner-only, like [`Self::write_new`]: the link keeps these permissions.
        let mut file = self.parent.create(&staged)?;
        let written = (|| {
            #[cfg(test)]
            output_checkpoint("before_write")?;
            io::Write::write_all(&mut file, bytes)?;
            file.sync_all()?;
            self.verify_location()
        })();
        let linked = written.map(|()| self.link_staged(&staged));
        // Best effort: the staged name is our own, and a leftover does not affect the result.
        let _ = self.parent.remove_file(&staged);
        match linked? {
            Ok(()) => {
                #[cfg(unix)]
                if let Err(error) = self.verify_location() {
                    return Err(Self::left_in_place(error, file));
                }
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
            Err(_) => {
                drop(file);
                self.create_and_write(bytes)
            }
        }
    }

    /// Give the staged file the destination's name, refusing an existing entry.
    fn link_staged(&self, staged: &str) -> io::Result<()> {
        #[cfg(test)]
        output_checkpoint("before_link")?;
        #[cfg(unix)]
        rustix::fs::linkat(self.parent.file.as_ref(), staged, self.parent.file.as_ref(), &self.name, AtFlags::empty())?;
        #[cfg(not(unix))]
        fs::hard_link(self.parent.path.join(staged), self.parent.path.join(&self.name))?;
        Ok(())
    }

    /// The exclusive create-then-write behind [`Self::write_new`].
    fn create_and_write(&self, bytes: &[u8]) -> io::Result<()> {
        self.verify_location()?;
        #[cfg(test)]
        output_checkpoint("before_create")?;
        let mut file = self.parent.create_component(&self.name)?;
        #[cfg(unix)]
        if let Err(error) = self.verify_location() {
            return Err(Self::left_in_place(error, file));
        }
        #[cfg(test)]
        let write_result = output_checkpoint("before_write").and_then(|()| io::Write::write_all(&mut file, bytes));
        #[cfg(not(test))]
        let write_result = io::Write::write_all(&mut file, bytes);
        if let Err(error) = write_result.and_then(|()| file.sync_all()) {
            return Err(Self::left_in_place(error, file));
        }
        #[cfg(unix)]
        {
            #[cfg(test)]
            if let Err(error) = output_checkpoint("after_write") {
                return Err(Self::left_in_place(error, file));
            }
            if let Err(error) = self.verify_location() {
                return Err(Self::left_in_place(error, file));
            }
        }
        drop(file);
        Ok(())
    }
}

/// Accept a literal filename at the end of the supplied path. `file_name` alone normalizes
/// directory syntax such as `image.png/` and `image.png/.` before returning a leaf.
pub fn output_filename(output: &Path) -> Option<&OsStr> {
    let last = output.as_os_str().as_encoded_bytes().rsplit(|&b| b == b'/' || (cfg!(windows) && b == b'\\')).next()?;
    output.file_name().filter(|name| name.as_encoded_bytes() == last && ordinary_filename(name))
}

/// Reject an extracted filename that gains a prefix, stream, or other path syntax on its own.
fn ordinary_filename(name: &OsStr) -> bool {
    let mut parts = Path::new(name).components();
    matches!(parts.next(), Some(std::path::Component::Normal(part)) if part == name)
        && parts.next().is_none()
        && !(cfg!(windows) && name.as_encoded_bytes().contains(&b':'))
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
fn windows_directory(path: &Path, share_write: bool, deadline: Option<Instant>) -> io::Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let share = if share_write { 0x1 | 0x2 } else { 0x1 };
    let file = fs::OpenOptions::new().read(true).share_mode(share).custom_flags(0x02000000 | 0x00200000).open(path)?;
    check_deadline(deadline)?;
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

    struct OutputHookGuard;

    impl OutputHookGuard {
        fn set(hook: impl FnMut(&str) -> io::Result<()> + 'static) -> Self {
            OUTPUT_CHECKPOINT.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
            Self
        }
    }

    impl Drop for OutputHookGuard {
        fn drop(&mut self) {
            OUTPUT_CHECKPOINT.with(|slot| *slot.borrow_mut() = None);
        }
    }

    /// Moving the output directory inside the excluded project folder fails closed: a move
    /// before creation creates nothing; a move during creation or writing does not unlink by
    /// name (avoiding a replacement race) and reports that the created entry was left in place.
    #[cfg(unix)]
    #[test]
    fn external_output_moved_into_project_fails_closed_without_racy_unlink() {
        for phase in ["after_bind", "before_create", "after_write"] {
            let dir = tempfile::tempdir().unwrap();
            let project = dir.path().join("project");
            let export = dir.path().join("export");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&export).unwrap();
            let preview = PreviewFolder::open(&project).unwrap();
            let bound = ExternalOutput::bind(&export.join("image.png"), &preview).unwrap();
            let moved = project.join("export");
            if phase == "after_bind" {
                std::fs::rename(&export, &moved).unwrap();
            }
            let (from, to) = (export.clone(), moved.clone());
            let _guard = OutputHookGuard::set(move |step| {
                if step == phase {
                    std::fs::rename(&from, &to)?;
                }
                Ok(())
            });
            let error = bound.write_new(b"png-bytes").unwrap_err();
            let message = error.to_string();
            assert!(message.contains("outside the input project folder"), "{phase}: {message}");
            if phase == "after_bind" {
                assert!(!message.contains("left in place"), "{phase}: {message}");
                assert!(!moved.join("image.png").exists(), "{phase}: created file leaked into project");
                assert!(std::fs::read_dir(&moved).unwrap().next().is_none(), "{phase}: moved dir must be empty");
            } else {
                assert!(message.contains("left in place"), "{phase}: {message}");
                assert!(moved.join("image.png").exists(), "{phase}: entry should be left in place");
                if phase == "before_create" {
                    assert!(std::fs::read(moved.join("image.png")).unwrap().is_empty(), "{phase}: bytes must not be written");
                }
            }
        }
    }

    /// Moving the output directory into the project after `Self::walk` returns (before the
    /// directory-identity comparison) must still fail closed on the post-walk upward ancestry
    /// check at every verification point (pre-create, post-create before writing, and post-write).
    #[cfg(unix)]
    #[test]
    fn external_output_moved_into_project_after_walk_fails_closed() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        for (phase, target_walk) in [("pre_create", 1usize), ("post_create", 2usize), ("post_write", 3usize)] {
            let dir = tempfile::tempdir().unwrap();
            let project = dir.path().join("project");
            let export = dir.path().join("export");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&export).unwrap();
            let preview = PreviewFolder::open(&project).unwrap();
            let bound = ExternalOutput::bind(&export.join("image.png"), &preview).unwrap();
            let moved = project.join("export");
            let (from, to) = (export.clone(), moved.clone());
            let walks = Arc::new(AtomicUsize::new(0));
            let hook_walks = walks.clone();
            let _guard = OutputHookGuard::set(move |step| {
                if step == "after_walk" && hook_walks.fetch_add(1, Ordering::Relaxed) + 1 == target_walk {
                    std::fs::rename(&from, &to)?;
                }
                Ok(())
            });
            let error = bound.write_new(b"png-bytes").unwrap_err();
            assert_eq!(walks.load(Ordering::Relaxed), target_walk, "{phase}: unexpected walk count");
            let message = error.to_string();
            assert!(message.contains("outside the input project folder"), "{phase}: {message}");
            if phase == "pre_create" {
                assert!(!message.contains("left in place"), "{phase}: {message}");
                assert!(!moved.join("image.png").exists(), "{phase}: created file leaked into project");
                assert!(std::fs::read_dir(&moved).unwrap().next().is_none(), "{phase}: moved dir must be empty");
            } else {
                assert!(message.contains("left in place"), "{phase}: {message}");
                assert!(moved.join("image.png").exists(), "{phase}: entry should be left in place");
                if phase == "post_create" {
                    assert!(std::fs::read(moved.join("image.png")).unwrap().is_empty(), "{phase}: bytes must not be written");
                } else {
                    assert_eq!(std::fs::read(moved.join("image.png")).unwrap(), b"png-bytes", "{phase}: bytes should match");
                }
            }
        }
    }

    /// Moving the output directory into the project during the upward `check_parent_chain` walk
    /// (immediately after `openat("..")` opens its old parent) must still fail closed on the
    /// post-root stability confirmation at every verification point (pre-create, post-create
    /// before writing, and post-write).
    #[cfg(unix)]
    #[test]
    fn external_output_moved_into_project_during_upward_walk_fails_closed() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        for (phase, target_walk) in [("pre_create", 1usize), ("post_create", 2usize), ("post_write", 3usize)] {
            let dir = tempfile::tempdir().unwrap();
            let project = dir.path().join("project");
            let export = dir.path().join("export");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&export).unwrap();
            let preview = PreviewFolder::open(&project).unwrap();
            let bound = ExternalOutput::bind(&export.join("image.png"), &preview).unwrap();
            let moved = project.join("export");
            let (from, to) = (export.clone(), moved.clone());
            let walks = Arc::new(AtomicUsize::new(0));
            let moved_once = Arc::new(AtomicBool::new(false));
            let hook_walks = walks.clone();
            let hook_moved = moved_once.clone();
            let _guard = OutputHookGuard::set(move |step| {
                if step == "after_walk" {
                    hook_walks.fetch_add(1, Ordering::Relaxed);
                } else if step == "after_open_parent"
                    && hook_walks.load(Ordering::Relaxed) == target_walk
                    && !hook_moved.swap(true, Ordering::Relaxed)
                {
                    std::fs::rename(&from, &to)?;
                }
                Ok(())
            });
            let error = bound.write_new(b"png-bytes").unwrap_err();
            assert_eq!(walks.load(Ordering::Relaxed), target_walk, "{phase}: unexpected walk count");
            assert!(moved_once.load(Ordering::Relaxed), "{phase}: upward-walk move hook did not fire");
            let message = error.to_string();
            assert!(message.contains("outside the input project folder"), "{phase}: {message}");
            if phase == "pre_create" {
                assert!(!message.contains("left in place"), "{phase}: {message}");
                assert!(!moved.join("image.png").exists(), "{phase}: created file leaked into project");
                assert!(std::fs::read_dir(&moved).unwrap().next().is_none(), "{phase}: moved dir must be empty");
            } else {
                assert!(message.contains("left in place"), "{phase}: {message}");
                assert!(moved.join("image.png").exists(), "{phase}: entry should be left in place");
                if phase == "post_create" {
                    assert!(std::fs::read(moved.join("image.png")).unwrap().is_empty(), "{phase}: bytes must not be written");
                } else {
                    assert_eq!(std::fs::read(moved.join("image.png")).unwrap(), b"png-bytes", "{phase}: bytes should match");
                }
            }
        }
    }

    /// During the final post-write upward walk, moving an intermediate ancestor into the project
    /// after its `..` is opened or moving the output directory into a nested project subfolder
    /// must both fail closed on the stability confirmation.
    #[cfg(unix)]
    #[test]
    fn external_output_ancestor_or_nested_move_during_upward_walk_fails_closed() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        // Case 1: intermediate ancestor `mid` moved into `project/mid` right after `mid/..` opens.
        {
            let dir = tempfile::tempdir().unwrap();
            let project = dir.path().join("project");
            let mid = dir.path().join("mid");
            let export = mid.join("export");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir_all(&export).unwrap();
            let preview = PreviewFolder::open(&project).unwrap();
            let bound = ExternalOutput::bind(&export.join("image.png"), &preview).unwrap();
            let moved_mid = project.join("mid");
            let (from, to) = (mid.clone(), moved_mid.clone());
            let walks = Arc::new(AtomicUsize::new(0));
            let opens_after_walk = Arc::new(AtomicUsize::new(0));
            let hook_walks = walks.clone();
            let hook_opens = opens_after_walk.clone();
            let _guard = OutputHookGuard::set(move |step| {
                if step == "after_walk" {
                    hook_walks.fetch_add(1, Ordering::Relaxed);
                } else if step == "after_open_parent"
                    && hook_walks.load(Ordering::Relaxed) == 3
                    && hook_opens.fetch_add(1, Ordering::Relaxed) + 1 == 2
                {
                    std::fs::rename(&from, &to)?;
                }
                Ok(())
            });
            let error = bound.write_new(b"png-bytes").unwrap_err();
            assert_eq!(walks.load(Ordering::Relaxed), 3);
            assert!(opens_after_walk.load(Ordering::Relaxed) >= 2);
            let message = error.to_string();
            assert!(message.contains("outside the input project folder"), "{message}");
            assert!(message.contains("left in place"), "{message}");
            assert_eq!(std::fs::read(moved_mid.join("export").join("image.png")).unwrap(), b"png-bytes");
        }
        // Case 2: output directory moved into `project/sub/export` right after `export/..` opens.
        {
            let dir = tempfile::tempdir().unwrap();
            let project = dir.path().join("project");
            let sub = project.join("sub");
            let export = dir.path().join("export");
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::create_dir(&export).unwrap();
            let preview = PreviewFolder::open(&project).unwrap();
            let bound = ExternalOutput::bind(&export.join("image.png"), &preview).unwrap();
            let moved = sub.join("export");
            let (from, to) = (export.clone(), moved.clone());
            let walks = Arc::new(AtomicUsize::new(0));
            let opens_after_walk = Arc::new(AtomicUsize::new(0));
            let hook_walks = walks.clone();
            let hook_opens = opens_after_walk.clone();
            let _guard = OutputHookGuard::set(move |step| {
                if step == "after_walk" {
                    hook_walks.fetch_add(1, Ordering::Relaxed);
                } else if step == "after_open_parent"
                    && hook_walks.load(Ordering::Relaxed) == 3
                    && hook_opens.fetch_add(1, Ordering::Relaxed) + 1 == 1
                {
                    std::fs::rename(&from, &to)?;
                }
                Ok(())
            });
            let error = bound.write_new(b"png-bytes").unwrap_err();
            assert_eq!(walks.load(Ordering::Relaxed), 3);
            assert!(opens_after_walk.load(Ordering::Relaxed) >= 1);
            let message = error.to_string();
            assert!(message.contains("snapshot output ancestry changed"), "{message}");
            assert!(message.contains("left in place"), "{message}");
            assert_eq!(std::fs::read(moved.join("image.png")).unwrap(), b"png-bytes");
        }
    }

    /// Regression test for moving an intermediate ancestor (`mid -> project/mid`) immediately
    /// after `mid/..` is confirmed in `check_parent_chain`'s top-down confirmation pass and before
    /// `export/..` is confirmed. Because POSIX cannot confirm multiple ancestors atomically across
    /// separate `openat("..")` syscalls, that inter-confirmation window is unprotected within a
    /// single `check_parent_chain` call:
    /// - During `pre_create`, the immediate post-create `verify_location` catches the move before
    ///   any PNG bytes are written and leaves only the empty entry in place.
    /// - During `post_create`, the final post-write `verify_location` catches the move and fails
    ///   closed with the entry left in place.
    /// - During the final `post_write` confirmation pass, creation and writing already completed
    ///   while `mid` was verified outside `project`, so `write_new` returns `Ok(())` (outside the
    ///   POSIX protection boundary documented on [`ExternalOutput::write_new`]).
    #[cfg(unix)]
    #[test]
    fn external_output_intermediate_ancestor_move_between_confirmation_steps_matches_contract() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        for (phase, target_walk) in [("pre_create", 1usize), ("post_create", 2usize), ("post_write", 3usize)] {
            let dir = tempfile::tempdir().unwrap();
            let project = dir.path().join("project");
            let mid = dir.path().join("mid");
            let export = mid.join("export");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir_all(&export).unwrap();
            let preview = PreviewFolder::open(&project).unwrap();
            let bound = ExternalOutput::bind(&export.join("image.png"), &preview).unwrap();
            // `climbed` holds every non-root ancestor from `export` up to the top directory under `/`,
            // so top-down confirmation checks `climbed.len() == resolved.ancestors().count() - 1`
            // entries: `mid/..` is second-to-last (`total_confirms - 1`), immediately before `export/..`.
            let total_confirms = bound.resolved.ancestors().count() - 1;
            let mid_confirm_index = total_confirms - 1;
            let moved_mid = project.join("mid");
            let (from, to) = (mid.clone(), moved_mid.clone());
            let walks = Arc::new(AtomicUsize::new(0));
            let confirms_after_walk = Arc::new(AtomicUsize::new(0));
            let moved_once = Arc::new(AtomicBool::new(false));
            let hook_walks = walks.clone();
            let hook_confirms = confirms_after_walk.clone();
            let hook_moved = moved_once.clone();
            let _guard = OutputHookGuard::set(move |step| {
                if step == "after_walk" {
                    hook_walks.fetch_add(1, Ordering::Relaxed);
                } else if step == "after_confirm_parent"
                    && hook_walks.load(Ordering::Relaxed) == target_walk
                    && hook_confirms.fetch_add(1, Ordering::Relaxed) + 1 == mid_confirm_index
                    && !hook_moved.swap(true, Ordering::Relaxed)
                {
                    std::fs::rename(&from, &to)?;
                }
                Ok(())
            });
            let result = bound.write_new(b"png-bytes");
            assert!(moved_once.load(Ordering::Relaxed), "{phase}: inter-confirmation move hook did not fire");
            assert_eq!(confirms_after_walk.load(Ordering::Relaxed), total_confirms, "{phase}: export/.. confirmation did not finish");
            let output_path = moved_mid.join("export").join("image.png");
            if phase == "pre_create" {
                let message = result.unwrap_err().to_string();
                assert_eq!(walks.load(Ordering::Relaxed), 1, "{phase}: expected post-create pre-walk check to catch move");
                assert!(message.contains("outside the input project folder"), "{phase}: {message}");
                assert!(message.contains("left in place"), "{phase}: {message}");
                assert!(std::fs::read(&output_path).unwrap().is_empty(), "{phase}: bytes must not be written");
            } else if phase == "post_create" {
                let message = result.unwrap_err().to_string();
                assert_eq!(walks.load(Ordering::Relaxed), 2, "{phase}: expected post-write pre-walk check to catch move");
                assert!(message.contains("outside the input project folder"), "{phase}: {message}");
                assert!(message.contains("left in place"), "{phase}: {message}");
                assert_eq!(std::fs::read(&output_path).unwrap(), b"png-bytes", "{phase}: bytes should match");
            } else {
                assert!(result.is_ok(), "{phase}: expected Ok(()) for post-write inter-confirmation move, got {result:?}");
                assert_eq!(walks.load(Ordering::Relaxed), 3);
                assert_eq!(std::fs::read(&output_path).unwrap(), b"png-bytes", "{phase}: bytes should match");
            }
        }
    }

    /// If another process replaces the created file before a post-create failure returns, the
    /// replacement is never unlinked by name and the error reports the cleanup limitation.
    #[cfg(unix)]
    #[test]
    fn external_output_post_create_failure_keeps_replaced_leaf() {
        for phase in ["before_write", "after_write"] {
            let dir = tempfile::tempdir().unwrap();
            let project = dir.path().join("project");
            let export = dir.path().join("export");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&export).unwrap();
            let preview = PreviewFolder::open(&project).unwrap();
            let bound = ExternalOutput::bind(&export.join("image.png"), &preview).unwrap();
            let moved = project.join("export");
            let (from, to) = (export.clone(), moved.clone());
            let _guard = OutputHookGuard::set(move |step| {
                if step == phase {
                    if phase == "after_write" {
                        std::fs::rename(&from, &to)?;
                        std::fs::remove_file(to.join("image.png"))?;
                        std::fs::write(to.join("image.png"), b"other-process")?;
                    } else {
                        std::fs::remove_file(from.join("image.png"))?;
                        std::fs::write(from.join("image.png"), b"other-process")?;
                        return Err(io::Error::new(io::ErrorKind::BrokenPipe, "simulated write failure"));
                    }
                }
                Ok(())
            });
            let error = bound.write_new(b"png-bytes").unwrap_err();
            let message = error.to_string();
            assert!(message.contains("left in place"), "{phase}: {message}");
            if phase == "after_write" {
                assert!(message.contains("outside the input project folder"), "{phase}: {message}");
                assert_eq!(std::fs::read(moved.join("image.png")).unwrap(), b"other-process");
            } else {
                assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
                assert!(message.contains("simulated write failure"), "{phase}: {message}");
                assert_eq!(std::fs::read(export.join("image.png")).unwrap(), b"other-process");
            }
        }
    }

    /// A staged publication leaves nothing after a failed write, never replaces a file, and
    /// still publishes where hard links are refused.
    #[test]
    fn publish_complete_leaves_no_partial_output() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let export = dir.path().join("export");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&export).unwrap();
        let preview = PreviewFolder::open(&project).unwrap();
        let target = export.join("board.epru");
        let publish = |bytes: &[u8], failing: &'static str| {
            let bound = ExternalOutput::bind(&target, &preview).unwrap();
            let _guard = OutputHookGuard::set(move |step| {
                if step == failing {
                    return Err(io::Error::new(io::ErrorKind::Unsupported, "simulated failure"));
                }
                Ok(())
            });
            bound.publish_complete(bytes)
        };
        assert!(publish(b"rows", "before_write").is_err());
        assert_eq!(std::fs::read_dir(&export).unwrap().count(), 0);
        publish(b"rows", "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o077, 0);
        }
        std::fs::remove_file(&target).unwrap();
        publish(b"rows", "before_link").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"rows");
        assert_eq!(publish(b"other", "").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&target).unwrap(), b"rows");
        assert_eq!(std::fs::read_dir(&export).unwrap().count(), 1);
    }

    /// On any platform, a write failure after exclusive creation leaves the created entry in
    /// place rather than removing the path by name, reports the cleanup limitation, and a second
    /// call still refuses the existing path via exclusive creation.
    #[test]
    fn external_output_write_failure_leaves_entry_and_preserves_exclusive_create() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let export = dir.path().join("export");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&export).unwrap();
        let preview = PreviewFolder::open(&project).unwrap();
        let bound = ExternalOutput::bind(&export.join("image.png"), &preview).unwrap();
        let _guard = OutputHookGuard::set(|step| {
            if step == "before_write" {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "simulated write failure"));
            }
            Ok(())
        });
        let error = bound.write_new(b"png-bytes").unwrap_err();
        drop(_guard);
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        let message = error.to_string();
        assert!(message.contains("simulated write failure"), "{message}");
        assert!(message.contains("left in place"), "{message}");
        assert!(export.join("image.png").exists());
        assert!(std::fs::read(export.join("image.png")).unwrap().is_empty());

        let second = ExternalOutput::bind(&export.join("image.png"), &preview).unwrap();
        let exists = second.write_new(b"second-bytes").unwrap_err();
        assert_eq!(exists.kind(), io::ErrorKind::AlreadyExists);
        assert!(std::fs::read(export.join("image.png")).unwrap().is_empty());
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
        crate::try_lock(&fresh).unwrap();
        assert!(hidden(".library-publish.pcbcraft-lock"));

        std::fs::write(dir.path().join(".earlier.pcbcraft-lock"), b"").unwrap();
        crate::try_lock(&directory.lock_file(".earlier.pcbcraft-lock").unwrap()).unwrap();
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
