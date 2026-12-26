//! A file this program creates from a project it only reads.

use std::{
    io::{ErrorKind, Write},
    path::Path,
};

use pcbcraft_storage::{ExternalOutput, PreviewFolder};

/// A new file outside the input's split project folder. Binding resolves the destination before
/// any slow work; nothing exists on disk until [`Self::write`].
pub struct NewOutput<'a> {
    path: &'a Path,
    bound: Option<ExternalOutput>,
    /// What the file is, for messages: `snapshot output`, say.
    what: &'static str,
}

impl<'a> NewOutput<'a> {
    /// Choose `path`, refusing a destination without an ordinary filename or one inside `folder`,
    /// the split project folder the input was read from. A packed project has no such folder.
    pub fn bind(path: &'a Path, folder: Option<&PreviewFolder>, what: &'static str) -> Result<Self, String> {
        if pcbcraft_storage::output_filename(path).is_none() {
            return Err(format!("{what} must have an ordinary filename"));
        }
        let bound = folder
            .map(|folder| ExternalOutput::bind(path, folder))
            .transpose()
            .map_err(|error| format!("could not select {}: {error}", path.display()))?;
        Ok(Self { path, bound, what })
    }

    /// Report the resolved parent for a bound output, not a possibly retargeted alias.
    pub fn destination(&self) -> std::path::PathBuf {
        self.bound.as_ref().map_or_else(|| self.path.to_owned(), ExternalOutput::resolved_path)
    }

    /// Create the file with `bytes`. An existing file is refused and left as it is. See
    /// [`ExternalOutput::write_new`] for the platform concurrency contract on Windows vs Unix.
    pub fn write(self, bytes: &[u8]) -> Result<(), String> {
        self.write_with(bytes, ExternalOutput::write_new)
    }

    /// Like [`Self::write`], but for a folder project too the file is staged and linked into
    /// place, through [`ExternalOutput::publish_complete`]. That method writes directly when the
    /// link is refused, where a failed write can leave a partial file.
    pub fn write_complete(self, bytes: &[u8]) -> Result<(), String> {
        self.write_with(bytes, ExternalOutput::publish_complete)
    }

    /// Write through `bound_write` for a folder project, or stage and publish otherwise.
    fn write_with(self, bytes: &[u8], bound_write: fn(ExternalOutput, &[u8]) -> std::io::Result<()>) -> Result<(), String> {
        let Self { path, bound, what } = self;
        let exists = || format!("{what} already exists: {}", path.display());
        match bound {
            Some(bound) => bound_write(bound, bytes).map_err(|error| match error.kind() {
                ErrorKind::AlreadyExists => exists(),
                _ => format!("could not write {}: {error}", path.display()),
            }),
            None => {
                if path.exists() {
                    return Err(exists());
                }
                // Stage the bytes beside the destination and publish the finished file without
                // replacing anything, so a failed write leaves no partial file to block a retry.
                let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
                let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(|error| format!("could not create {}: {error}", path.display()))?;
                staged
                    .write_all(bytes)
                    .and_then(|()| staged.as_file().sync_all())
                    .map_err(|error| format!("could not write {}: {error}", path.display()))?;
                staged.persist_noclobber(path).map(drop).map_err(|error| match error.error.kind() {
                    ErrorKind::AlreadyExists => exists(),
                    _ => format!("could not write {}: {}", path.display(), error.error),
                })
            }
        }
    }
}
