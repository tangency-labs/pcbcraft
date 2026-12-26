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
                publish(staged, cfg!(windows), |file| file.persist_noclobber(path)).map_err(|error| match error.kind() {
                    ErrorKind::AlreadyExists => exists(),
                    _ => format!("could not write {}: {error}", path.display()),
                })
            }
        }
    }
}

/// A Windows reader can briefly deny rename access to the staged file. Retry only that
/// sharing violation, retaining the synced file and the no-replacement operation each time.
fn publish(
    mut staged: tempfile::NamedTempFile,
    windows: bool,
    mut persist: impl FnMut(tempfile::NamedTempFile) -> Result<std::fs::File, tempfile::PersistError>,
) -> std::io::Result<()> {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    let mut delays_ms = [10, 20, 40, 80, 160, 320].into_iter();
    loop {
        match persist(staged) {
            Ok(_) => return Ok(()),
            Err(failure) if windows && failure.error.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => {
                let Some(delay) = delays_ms.next() else { return Err(failure.error) };
                staged = failure.file;
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            Err(failure) => return Err(failure.error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    /// A temporary lock delays publishing the original bytes. A competing writer still wins.
    #[test]
    fn sharing_violation_preserves_staged_bytes_and_never_replaces_a_racing_file() -> io::Result<()> {
        for race in [false, true] {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("packed.png");
            let mut staged = tempfile::NamedTempFile::new_in(dir.path())?;
            staged.write_all(b"snapshot")?;
            let mut attempts = 0;
            let result = publish(staged, true, |file| {
                attempts += 1;
                if attempts == 1 {
                    if race {
                        fs::write(&path, b"existing").unwrap();
                    }
                    // On Windows hold a real reader without FILE_SHARE_DELETE for one attempt.
                    #[cfg(windows)]
                    if !race {
                        use std::os::windows::fs::OpenOptionsExt;
                        let _reader = fs::OpenOptions::new().read(true).share_mode(0x1 | 0x2).open(file.path()).unwrap();
                        return file.persist_noclobber(&path);
                    }
                    return Err(tempfile::PersistError { file, error: io::Error::from_raw_os_error(32) });
                }
                file.persist_noclobber(&path)
            });
            assert!(attempts >= 2);
            if race {
                assert_eq!(result.unwrap_err().kind(), ErrorKind::AlreadyExists);
                assert_eq!(fs::read(&path)?, b"existing");
            } else {
                result?;
                assert_eq!(fs::read(&path)?, b"snapshot");
            }
            assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        }
        Ok(())
    }

    /// The same number on Unix has a different meaning. Other Windows failures are final too.
    #[test]
    fn unrelated_publication_errors_are_returned_immediately() {
        for (windows, code) in [(false, 32), (true, 5)] {
            let mut attempts = 0;
            let error = publish(tempfile::NamedTempFile::new().unwrap(), windows, |file| {
                attempts += 1;
                Err(tempfile::PersistError { file, error: io::Error::from_raw_os_error(code) })
            })
            .unwrap_err();
            assert_eq!(attempts, 1);
            assert_eq!(error.raw_os_error(), Some(code));
        }
    }
}
