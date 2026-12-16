//! Two segments per session, plus the preceding session. Keep the writer lock across
//! rotations so a second desktop cannot truncate a running editor's log.
use super::Review;
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
};
const LIMIT: u64 = 128 * 1024;
const CURRENT: &str = "desktop.log";
const OLDER: &str = "desktop.1.log";
const ROLLOVER: &str = "rollover.pending";
const PREVIOUS: &str = "previous.log";

pub(super) struct Log {
    dir: PathBuf,
    lock: File,
    size: u64,
    file: Option<File>,
}

/// Reject substituted links and devices. Even an externally enlarged file has a bounded read.
fn read(path: &Path, limit: u64) -> io::Result<String> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Ok(m) if m.is_file() => {}
        _ => return Err(io::ErrorKind::InvalidData.into()),
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(limit).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// A failed write can leave the last record without its newline. Keep the next
/// segment's first record separate before archiving or matching session fields.
fn append_segment(text: &mut String, next: &str) {
    if !text.is_empty() && !text.ends_with('\n') && !next.is_empty() {
        text.push('\n');
    }
    text.push_str(next);
}

/// Treat missing segments as already cleared and surface other failures.
fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Read or discard a previous run without initiating a new logging session.
pub(super) fn review_closed(dir: &Path, action: Review, session: &str) -> io::Result<String> {
    if !dir.try_exists()? {
        return Ok(String::new());
    }
    Log::acquire(dir)?.review(action, session)
}

impl Log {
    /// Competing instances fail immediately instead of waiting for the active writer.
    fn acquire(dir: &Path) -> io::Result<Self> {
        let path = dir.join("active");
        if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let lock = File::options().read(true).write(true).create(true).truncate(false).open(path)?;
        lock.try_lock()?;
        if dir.join(ROLLOVER).try_exists()? {
            Self::finish_rollover(dir)?;
        }
        Ok(Self { dir: dir.to_owned(), lock, size: 0, file: None })
    }

    /// Once the complete archive has been published, retry only removal of its
    /// source segments. Keep the marker until both removals have succeeded.
    fn finish_rollover(dir: &Path) -> io::Result<()> {
        if !dir.join(PREVIOUS).symlink_metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        remove(&dir.join(OLDER))?;
        remove(&dir.join(CURRENT))?;
        remove(&dir.join(ROLLOVER))
    }

    /// Use the locked handle itself, including on systems where a second reader is denied.
    fn marker(&mut self) -> io::Result<Option<String>> {
        let mut marker = String::new();
        Read::by_ref(&mut self.lock).take(64).read_to_string(&mut marker)?;
        self.lock.rewind()?;
        Ok((!marker.is_empty()).then(|| if marker.bytes().all(|b| b.is_ascii_digit() || b == b'-') { marker } else { "unknown".to_owned() }))
    }

    /// Preserve the last run on first enable. A marker still present under the exclusive
    /// lock means we did not observe a normal shutdown. Never infer the reason.
    pub(super) fn open(dir: &Path, session: &str) -> io::Result<(Self, Option<String>)> {
        fs::create_dir_all(dir)?;
        let mut disk = Self::acquire(dir)?;
        let prior = disk.marker()?.filter(|id| id != session);
        let mut recent = read(&dir.join(OLDER), LIMIT)?;
        append_segment(&mut recent, &read(&dir.join(CURRENT), LIMIT)?);
        let field = format!("session={session}");
        if !recent.is_empty() && recent.lines().next_back().and_then(|l| l.split_whitespace().nth(2)) != Some(field.as_str()) {
            let tmp = dir.join("previous.tmp");
            remove(&tmp)?;
            File::create_new(&tmp)?.write_all(recent.as_bytes())?;
            fs::rename(tmp, dir.join(PREVIOUS))?;
            File::create_new(dir.join(ROLLOVER))?;
            Self::finish_rollover(dir)?;
        }
        disk.resume()?;
        disk.lock.set_len(0)?;
        disk.lock.write_all(session.as_bytes())?;
        Ok((disk, prior))
    }

    fn resume(&mut self) -> io::Result<()> {
        let path = self.dir.join(CURRENT);
        let file = File::options().append(true).create(true).open(path)?;
        self.size = file.metadata()?.len();
        self.file = Some(file);
        Ok(())
    }

    /// Rotate before writing a whole event so the active segment stays within its budget.
    pub(super) fn append(&mut self, line: &str) -> io::Result<()> {
        let len = line.len() as u64;
        if len > LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if self.size + len > LIMIT {
            self.file = None;
            fs::rename(self.dir.join(CURRENT), self.dir.join(OLDER))?;
            self.resume()?;
        }
        self.file.as_mut().ok_or(io::ErrorKind::NotConnected)?.write_all(line.as_bytes())?;
        self.size += len;
        Ok(())
    }

    /// Read and check the reviewed snapshot under the same writer lock as deletion.
    /// A live connection can request this session only, even after recording stops.
    pub(super) fn review(&mut self, action: Review, session: &str) -> io::Result<String> {
        let older = read(&self.dir.join(OLDER), LIMIT)?;
        let current = read(&self.dir.join(CURRENT), LIMIT)?;
        // An archive can contain two full segments plus one repaired newline.
        let mut text = read(&self.dir.join(PREVIOUS), 2 * LIMIT + 1)?;
        // Interrupted rollover can leave a raw legacy archive or a repaired
        // archive alongside its sources. Prefer the sources in either case.
        let raw_duplicate = text.strip_prefix(&older) == Some(current.as_str());
        let mut recent = older;
        append_segment(&mut recent, &current);
        if raw_duplicate || text == recent {
            text = recent;
        } else {
            append_segment(&mut text, &recent);
        }
        if matches!(action, Review::Session) {
            let field = format!("session={session}");
            return Ok(text.split_inclusive('\n').filter(|line| line.split_whitespace().nth(2) == Some(field.as_str())).collect());
        }

        if self.file.is_none()
            && let Some(id) = self.marker()?
        {
            append_segment(&mut text, &format!("session.interrupted previous={id} cause=unknown\n"));
        }
        let Review::Clear { expected, permit } = action else { return Ok(text) };
        if expected.is_empty() || expected != text {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let _deletion = permit.begin()?;
        for name in [PREVIOUS, OLDER, "previous.tmp"] {
            remove(&self.dir.join(name))?;
        }
        if let Some(file) = &self.file {
            file.set_len(0)?;
            self.size = 0;
        } else {
            remove(&self.dir.join(CURRENT))?;
            self.finish()?;
        }
        Ok(String::new())
    }

    pub(super) fn finish(&mut self) -> io::Result<()> {
        self.lock.set_len(0)
    }
}
