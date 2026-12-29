//! Read Git objects in a disposable bare repository. Never check out a work tree,
//! run filters, or open an existing cache as a repository.
use super::*;
mod discovery;
pub use discovery::{Discovery, LibraryChoice, discover};
use pcbcraft_engine::library::sources::{GitHistory, GitOrigin};
use process_wrap::std::CommandWrap;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Cached {
    documents: Documents,
    history: GitHistory,
}
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// A personal registration, including the address of its immutable offline snapshot.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    /// Transport address and explicit selection.
    pub selection: Selection,
    /// Peeled commit ID, not the mutable ref.
    pub commit: String,
    object: String,
    digest: String,
    // Only revisions no longer in the pinned tree need independent storage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retained: Option<GitHistory>,
}

/// Only explicit fully qualified heads or tags are accepted.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    /// Credential-free HTTPS URL or absolute local repository path.
    pub origin: String,
    /// refs/heads/... or refs/tags/...
    pub reference: String,
    /// Empty for repository root.
    pub folder: String,
}

/// Pre-validate a fully qualified `refs/heads/...` or `refs/tags/...` name separately from
/// subfolder paths so valid Git refs (including `+` and non-ASCII names such as
/// `refs/heads/release+fix` or `refs/heads/café`) can reach `git check-ref-format`, while
/// rejecting control characters, whitespace, refspec metacharacters and malformed segments before
/// spawning Git.
fn safe_ref(reference: &str) -> bool {
    let Some(rest) = reference.strip_prefix("refs/heads/").or_else(|| reference.strip_prefix("refs/tags/")) else {
        return false;
    };
    !rest.is_empty()
        && reference.len() <= 256
        && !reference.contains("..")
        && !reference.contains("@{")
        && !reference.ends_with('.')
        && rest.split('/').all(|segment| {
            !segment.is_empty()
                && !segment.starts_with('.')
                && !segment.ends_with(".lock")
                && segment.chars().all(|c| !c.is_control() && !c.is_whitespace() && !matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
        })
}

impl Selection {
    /// Keep transport options and embedded authentication out of saved metadata.
    pub fn validate(&self) -> Result<(), String> {
        if !GitOrigin::valid_location(&self.origin, &self.folder)
            || !(self.origin.starts_with("https://") || Path::new(&self.origin).is_absolute())
            || !safe_ref(&self.reference)
        {
            return Err("Use a credential-free HTTPS URL or absolute path, refs/heads/name or refs/tags/name and an optional relative folder".into());
        }
        Ok(())
    }
}

fn oid(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Snapshot {
    /// Different selections may share one immutable cache file.
    pub fn same_file(&self, other: &Self) -> bool {
        self.digest == other.digest
    }

    /// Verify the entire cached document map before decoding any records.
    pub fn reopen(&self, cache: &Path) -> Result<NativeSource, String> {
        self.read_cache_checked(cache, None).map(|(source, _)| source)
    }

    /// Verify and decode the cached snapshot while polling `cancel` between I/O and decode phases,
    /// so background save verification can abort cooperatively without blocking cancellation.
    pub fn reopen_cancellable(&self, cache: &Path, cancel: &AtomicBool) -> Result<NativeSource, String> {
        self.read_cache_checked(cache, Some(cancel)).map(|(source, _)| source)
    }

    /// Keep the desktop locator small. Store removed addresses separately from disposable
    /// documents, under the digest of the complete snapshot they must reproduce.
    pub fn store_retained(&mut self, directory: &Path) -> Result<(), String> {
        let Some(history) = &self.retained else { return Ok(()) };
        let path = self.history_path(directory)?;
        fs::create_dir_all(directory).map_err(|e| e.to_string())?;
        let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut file, history).map_err(|e| e.to_string())?;
        file.persist(path).map_err(|e| e.to_string())?;
        self.retained = None;
        Ok(())
    }

    /// Use the snapshot digest as the history filename only if it is 64 hex digits.
    fn history_path(&self, directory: &Path) -> Result<std::path::PathBuf, String> {
        if self.digest.len() != 64 || !oid(&self.digest) {
            return Err("Invalid Git registration".into());
        }
        Ok(directory.join(&self.digest))
    }

    /// Explicit desktop acquisition only. Never follow a branch when rebuilding a missing
    /// cache entry, and never repair an edited cache or discard prior revision history.
    /// Recover desktop history only on a cache miss; the complete digest still has to match.
    pub fn fetch_exact(&self, cache: &Path, cancel: &AtomicBool, directory: Option<&Path>) -> Result<NativeSource, String> {
        match self.reopen_cancellable(cache, cancel) {
            Ok(source) => return Ok(source),
            Err(error)
                if error == "Git snapshot unavailable"
                    && cache.join(&self.digest).symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {}
            Err(error) => return Err(error),
        }
        let mut pin = self.clone();
        if pin.retained.is_none()
            && let Some(directory) = directory
        {
            let path = self.history_path(directory)?;
            match path.symlink_metadata() {
                Ok(meta) if meta.is_file() && meta.len() <= (MAX_SOURCE_BYTES * 2) as u64 => {
                    let file = fs::File::open(path).map_err(|e| e.to_string())?;
                    let reader = std::io::BufReader::new(file.take((MAX_SOURCE_BYTES * 2) as u64));
                    pin.retained = Some(serde_json::from_reader(reader).map_err(|e| e.to_string())?);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                _ => return Err("Invalid retained Git history".into()),
            }
        }
        let (source, _) = acquire(cache, self.selection.clone(), None, cancel, |_| {}, &mut None, Some(&pin))?;
        Ok(source)
    }

    /// Read, hash-verify, decode and history-check a cached snapshot file, optionally aborting on
    /// `cancel` between bounded read chunks and decode stages.
    fn read_cache_checked(&self, cache: &Path, cancel: Option<&AtomicBool>) -> Result<(NativeSource, GitHistory), String> {
        let check_cancel = || -> Result<(), String> {
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return Err("Git operation cancelled".into());
            }
            Ok(())
        };
        check_cancel()?;
        self.selection.validate()?;
        if self.digest.len() != 64 || !oid(&self.digest) || !oid(&self.commit) || !oid(&self.object) {
            return Err("Invalid Git registration".into());
        }
        let path = cache.join(&self.digest);
        if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            return Err("Git snapshot unavailable".into());
        }
        let mut reader = fs::File::open(path).map_err(|e| e.to_string())?.take((MAX_SOURCE_BYTES * 2 + 1) as u64);
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 64 * 1024];
        loop {
            check_cancel()?;
            let read = reader.read(&mut chunk).map_err(|e| e.to_string())?;
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..read]);
        }
        check_cancel()?;
        if bytes.len() > MAX_SOURCE_BYTES * 2 || format!("{:x}", Sha256::digest(&bytes)) != self.digest {
            return Err("Git cache has local edits; refusing to use modified snapshot".into());
        }
        check_cancel()?;
        let cached: Cached = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        check_cancel()?;
        let mut source = self.decode(&cached.documents)?;
        check_cancel()?;
        if source.extend_git_history(cached.history.clone())? != &cached.history {
            return Err("Invalid Git revision history".into());
        }
        check_cancel()?;
        Ok((source, cached.history))
    }

    fn decode(&self, documents: &Documents) -> Result<NativeSource, String> {
        let mut source = NativeSource::load(documents)?;
        if let Some(problem) = source.problems().first() {
            return Err(problem.clone());
        }
        source.set_git_origin(GitOrigin {
            origin: self.selection.origin.clone(),
            commit: self.commit.clone(),
            folder: self.selection.folder.clone(),
            snapshot_sha256: format!("{:x}", Sha256::digest(serde_json::to_vec(documents).map_err(|e| e.to_string())?)),
        });
        Ok(source)
    }
}

struct Fetch<'a> {
    root: &'a Path,
    cancel: &'a AtomicBool,
    start: Instant,
}

impl Fetch<'_> {
    fn checkpoint(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err("Git fetch cancelled".into());
        }
        if self.start.elapsed() >= Duration::from_secs(120) {
            return Err("Git fetch timed out".into());
        }
        Ok(())
    }

    // Keep fetched objects packed (fetch.unpackLimit=1). Stop oversized transfers even
    // when the selected library is a tiny subfolder of a much larger repository.
    fn check_pack(&self) -> Result<(), String> {
        let mut bytes = 0u64;
        for (index, file) in fs::read_dir(self.root.join("objects/pack")).map_err(|e| e.to_string())?.enumerate() {
            if index >= 32 {
                return Err("Too many Git pack files".into());
            }
            let file = file.map_err(|e| e.to_string())?;
            match file.metadata() {
                Ok(meta) => bytes = bytes.saturating_add(meta.len()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue, // Git renamed the incoming pack.
                Err(e) => return Err(e.to_string()),
            }
            if bytes > 256 << 20 {
                return Err("Git transfer exceeds the 256 MiB pack budget".into());
            }
        }
        Ok(())
    }

    fn configure_command(&self, command: &mut Command, args: &[&str], fetching: bool) {
        command.env_remove("GIT_SSL_NO_VERIFY").args(["-c", "http.sslVerify=true"]);
        // URL-specific settings outrank even a command-line global http.sslVerify.
        if fetching && let Some(origin) = args.iter().find(|s| s.starts_with("https://")) {
            command.arg("-c").arg(format!("http.{origin}.sslVerify=true"));
        }
        command
            .current_dir(self.root)
            .env_remove("GIT_DIR")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_SHALLOW_FILE")
            .env_remove("GIT_NAMESPACE")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_DEFAULT_HASH")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "https:file")
            .args(["-c", "core.hooksPath=disabled-hooks", "-c", "gc.auto=0", "-c", "fetch.fsckObjects=true", "-c", "fetch.unpackLimit=1"])
            .args(args);
    }

    fn run(&self, args: &[&str], limit: usize) -> Result<Vec<u8>, String> {
        self.checkpoint()?;
        let fetching = args.first() == Some(&"fetch") || args.starts_with(&["ls-remote", "--symref"]);
        let mut output = tempfile::tempfile_in(self.root).map_err(|e| e.to_string())?;
        let stderr = fetching.then(|| tempfile::tempfile_in(self.root)).transpose().map_err(|e| e.to_string())?;
        let mut command = Command::new("git");
        self.configure_command(&mut command, args, fetching);
        command.stdin(Stdio::null()).stdout(output.try_clone().map_err(|e| e.to_string())?);
        if let Some(err) = &stderr {
            command.stderr(err.try_clone().map_err(|e| e.to_string())?);
        } else {
            command.stderr(Stdio::null());
        }
        self.supervise(command, fetching, &output, stderr.as_ref(), limit)?;
        use std::io::Seek;
        output.rewind().map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        output.take(limit as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() > limit {
            return Err("Git output exceeds limit".into());
        }
        Ok(bytes)
    }

    fn supervise(&self, command: Command, fetching: bool, output: &fs::File, stderr: Option<&fs::File>, limit: usize) -> Result<(), String> {
        let mut group = CommandWrap::from(command);
        #[cfg(unix)]
        group.wrap(process_wrap::std::ProcessGroup::leader());
        #[cfg(windows)]
        group.wrap(process_wrap::std::JobObject);
        let mut child = group.spawn().map_err(|_| "Cannot start Git")?;
        loop {
            let result = self
                .checkpoint()
                .and_then(|()| if fetching { self.check_pack() } else { Ok(()) })
                .and_then(|()| if output.metadata().is_ok_and(|m| m.len() <= limit as u64) { Ok(()) } else { Err("Git output exceeds limit".into()) })
                .and_then(|()| {
                    if stderr.is_none_or(|err| err.metadata().is_ok_and(|m| m.len() <= (1 << 20))) {
                        Ok(())
                    } else {
                        Err("Git diagnostic output exceeds limit".into())
                    }
                })
                .and_then(|()| child.try_wait().map_err(|e| e.to_string()));
            match result {
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Ok(Some(status)) => {
                    // A Unix leader can exit before its helpers; finish the group too.
                    #[cfg(unix)]
                    let _ = child.start_kill();
                    if status.success() {
                        return Ok(());
                    }
                    if let Some(mut err) = stderr.and_then(|file| file.try_clone().ok()) {
                        use std::io::Seek;
                        let mut diag = Vec::new();
                        if err.rewind().is_ok() && err.take(8192).read_to_end(&mut diag).is_ok() {
                            let text = String::from_utf8_lossy(&diag).to_ascii_lowercase();
                            if text.contains("mismatched algorithms") || text.contains("server does not support this repository's object format") {
                                return Err("Unsupported Git object format (SHA-256 repositories are not supported)".into());
                            }
                        }
                    }
                    return Err("Git operation failed; check authentication, network, selection and branch history".into());
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error);
                }
            }
        }
    }

    fn check_origin(&self, origin: &str) -> Result<(), String> {
        // Ask Git itself to expand insteadOf without contacting the remote. Never
        // log the expanded URL: a local rewrite may contain credentials.
        let expanded = self.run(&["ls-remote", "--get-url", "--", origin], 8192)?;
        if expanded != format!("{origin}\n").as_bytes() {
            return Err("Git URL rewriting is not supported; select the repository directly".into());
        }
        Ok(())
    }

    fn resolve(&self, name: &str) -> Result<String, String> {
        let bytes = self.run(&["rev-parse", "--verify", name], 128)?;
        let id = String::from_utf8_lossy(&bytes).trim().to_owned();
        if !oid(&id) {
            return Err("Invalid Git object ID".into());
        }
        Ok(id)
    }
}

/// Reclaim orphaned managed snapshots between jobs. Leave edited files, symlinks and
/// unrelated cache entries alone. Bound cleanup independently of repository size.
pub fn prune(cache: &Path, roots: &[Snapshot], cancel: &AtomicBool) {
    let Ok(entries) = fs::read_dir(cache) else { return };
    let keep: std::collections::BTreeSet<_> = roots.iter().map(|s| s.digest.as_str()).collect();
    let mut budget = (MAX_SOURCE_BYTES * 4) as u64;
    for entry in entries.take(MAX_FILES).flatten() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.len() != 64 || !oid(name) || keep.contains(name) || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let Ok(file) = fs::File::open(entry.path()) else { continue };
        let Ok(metadata) = file.metadata() else { continue };
        if metadata.len() > budget || metadata.len() > (MAX_SOURCE_BYTES * 2) as u64 {
            continue;
        }
        budget -= metadata.len();
        let mut hash = Sha256::new();
        if std::io::copy(&mut file.take(metadata.len() + 1), &mut hash).is_ok() && format!("{:x}", hash.finalize()) == name {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Fetch a single selection. Only a successful caller replaces the personal locator.
pub fn fetch(
    cache: &Path,
    selection: Selection,
    previous: Option<&Snapshot>,
    cancel: &AtomicBool,
    progress: impl Fn(&str),
) -> Result<(NativeSource, Snapshot), String> {
    let mut previous_cache_verified = None;
    fetch_with_cache_status(cache, selection, previous, cancel, progress, &mut previous_cache_verified)
}

/// Fetch a single selection and report whether an existing cached snapshot passed (`Some(true)`)
/// or failed (`Some(false)`) integrity verification independently of remote fetch errors.
pub fn fetch_with_cache_status(
    cache: &Path,
    selection: Selection,
    previous: Option<&Snapshot>,
    cancel: &AtomicBool,
    progress: impl Fn(&str),
    previous_cache_verified: &mut Option<bool>,
) -> Result<(NativeSource, Snapshot), String> {
    acquire(cache, selection, previous, cancel, progress, previous_cache_verified, None)
}

/// Follow the selected ref for a new connection or a refresh from `previous`.
/// With `exact`, fetch the saved commit and require the rebuilt records and history
/// to match its digest. `previous_cache_verified` starts unset, becomes true on a
/// verified prior cache and turns false on a non-cancelled failure checking that
/// cache. Transport failures alone do not invalidate a verified cache.
fn acquire(
    cache: &Path,
    selection: Selection,
    previous: Option<&Snapshot>,
    cancel: &AtomicBool,
    progress: impl Fn(&str),
    previous_cache_verified: &mut Option<bool>,
    exact: Option<&Snapshot>,
) -> Result<(NativeSource, Snapshot), String> {
    *previous_cache_verified = None;
    selection.validate()?;
    progress("Checking Git cache");
    let old = match previous {
        Some(last) => match last.read_cache_checked(cache, Some(cancel)) {
            Ok(old) => {
                *previous_cache_verified = Some(true);
                Some(old)
            }
            Err(error) => {
                if !cancel.load(Ordering::Relaxed) {
                    *previous_cache_verified = Some(false);
                }
                return Err(error);
            }
        },
        None => None,
    };
    fs::create_dir_all(cache).map_err(|e| e.to_string())?;
    let tmp = tempfile::tempdir_in(cache).map_err(|e| e.to_string())?;
    let git = Fetch { root: tmp.path(), cancel, start: Instant::now() };
    git.run(&["-c", "init.defaultObjectFormat=sha1", "init", "--quiet", "--bare", "--template="], 1024)?;
    git.run(&["check-ref-format", &selection.reference], 1024)?;
    git.check_origin(&selection.origin)?;
    progress("Fetching Git revision");
    git.run(
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--depth=128",
            "--",
            &selection.origin,
            &format!("{}:refs/pcbcraft/selected", exact.map_or(&selection.reference, |pin| &pin.commit)),
        ],
        1024,
    )?;
    git.check_pack()?;
    let object = git.resolve("refs/pcbcraft/selected")?;
    let commit = git.resolve("refs/pcbcraft/selected^{commit}")?;
    if exact.is_some_and(|pin| pin.commit != commit) {
        return Err("The repository did not return the saved Git commit".into());
    }
    if let Some(last) = previous {
        if last.selection.origin != selection.origin || last.selection.folder != selection.folder || last.selection.reference != selection.reference {
            return Err("Git selection changed".into());
        }
        if selection.reference.starts_with("refs/tags/") && last.object != object {
            return Err("Git tag moved".into());
        }
        if last.commit != commit {
            git.run(&["merge-base", "--is-ancestor", &last.commit, &commit], 1024)?;
        }
    }
    progress("Reading native Git records");
    let tree = if selection.folder.is_empty() { commit.clone() } else { format!("{commit}:{}", selection.folder) };
    let list = git.run(&["ls-tree", "-rz", &tree], 4 << 20)?;
    let mut docs = Documents::new();
    let mut total = 0;
    for row in list.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let split = row.iter().position(|b| *b == b'\t').ok_or("Invalid Git tree")?;
        let name = &row[split + 1..];
        if name != b"library.json" && !name.ends_with(b".json") {
            continue;
        }
        let path = match std::str::from_utf8(name) {
            Ok(path) if is_document_path(path) => path,
            Ok(_) => continue,
            Err(_) => {
                // Substitute one byte per non-ASCII byte to preserve the filename byte limit.
                let probe: String = name.iter().map(|&b| if b.is_ascii() { char::from(b) } else { '_' }).collect();
                if is_document_path(&probe) {
                    return Err("Invalid Git path".into());
                }
                continue;
            }
        };
        let meta = std::str::from_utf8(&row[..split]).map_err(|_| "Invalid Git tree")?;
        let blob = meta.split_whitespace().last().ok_or("Missing Git object")?;
        if !meta.starts_with("100") || !oid(blob) || docs.len() >= MAX_FILES {
            return Err("Invalid or excessive Git records".into());
        }
        let size = git.run(&["cat-file", "-s", blob], 32)?;
        let size = String::from_utf8_lossy(&size).trim().parse::<usize>().map_err(|_| "Invalid Git blob size")?;
        if size > MAX_FILE_BYTES || size > MAX_SOURCE_BYTES - total {
            return Err("Git record exceeds byte limit".into());
        }
        let bytes = git.run(&["cat-file", "blob", blob], MAX_FILE_BYTES)?;
        total += bytes.len();
        if total > MAX_SOURCE_BYTES {
            return Err("Git library exceeds byte limit".into());
        }
        docs.insert(path.to_owned(), String::from_utf8(bytes).map_err(|_| "Invalid UTF-8 record")?);
    }
    let mut snapshot = Snapshot { selection, commit, object, digest: String::new(), retained: None };
    let mut source = snapshot.decode(&docs)?;
    let history = if let Some((old, history)) = old {
        if old.library() != source.library() {
            return Err("Git library identity changed".into());
        }
        history
    } else {
        exact.and_then(|pin| pin.retained.clone()).unwrap_or_default()
    };
    let cached = Cached { documents: docs, history: source.extend_git_history(history)?.clone() };
    if previous.is_some() {
        snapshot.retained = source.retained_git_history();
    }
    let bytes = serde_json::to_vec(&cached).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_SOURCE_BYTES * 2 {
        return Err("Git snapshot exceeds cache limit".into());
    }
    snapshot.digest = format!("{:x}", Sha256::digest(&bytes));
    if exact.is_some_and(|pin| !pin.same_file(&snapshot)) {
        return Err("Cannot reproduce saved Git records and revision history; restore the original cache".into());
    }
    git.checkpoint()?;
    let mut file = tempfile::NamedTempFile::new_in(cache).map_err(|e| e.to_string())?;
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    if let Err(e) = file.persist_noclobber(cache.join(&snapshot.digest)) {
        if e.error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(e.error.to_string());
        }
        if let Err(error) = snapshot.reopen_cancellable(cache, cancel) {
            if previous.is_some_and(|last| last.same_file(&snapshot)) && !cancel.load(Ordering::Relaxed) {
                *previous_cache_verified = Some(false);
            }
            return Err(error);
        }
    }
    if let Some(last) = previous
        && let Err(error) = last.reopen_cancellable(cache, cancel)
    {
        if !cancel.load(Ordering::Relaxed) {
            *previous_cache_verified = Some(false);
        }
        return Err(error);
    }
    git.checkpoint()?;
    Ok((source, snapshot))
}

#[cfg(test)]
#[test]
fn reject_rewritten_git_mirror_before_transport() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let cancel = AtomicBool::new(false);
    let git = Fetch { root: root.path(), cancel: &cancel, start: Instant::now() };
    git.run(&["init", "--quiet", "--bare", "--template="], 1024)?;
    let origin = "https://library.invalid/native";
    git.check_origin(origin)?;
    git.run(&["config", "--local", "url.https://mirror.invalid/.insteadOf", "https://library.invalid/"], 1024)?;
    git.run(&["config", "--local", "http.https://mirror.invalid/.sslVerify", "false"], 1024)?;
    assert!(git.check_origin(origin).is_err_and(|e| e.contains("rewriting")));
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn cancellation_closes_blocked_helpers_before_worker_reuse() -> std::io::Result<()> {
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    let root = tempfile::tempdir()?;
    let output = tempfile::tempfile_in(root.path())?;
    let cancel = AtomicBool::new(false);
    let git = Fetch { root: root.path(), cancel: &cancel, start: Instant::now() };
    let (mut reader, writer) = UnixStream::pair()?;
    reader.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut command = Command::new("sh");
    command.args(["-c", "(printf x; exec sleep 30) & wait"]).stdout(OwnedFd::from(writer));
    std::thread::scope(|scope| -> std::io::Result<()> {
        let worker = scope.spawn(|| git.supervise(command, false, &output, None, 1024));
        reader.read_exact(&mut [0])?;
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(worker.join(), Ok(Err(error)) if error.contains("cancelled")));
        // The helper inherits the socket; killing just its parent would time out here.
        assert_eq!(reader.read(&mut [0])?, 0);
        Ok(())
    })
}

#[cfg(test)]
#[test]
fn accept_valid_git_refs_with_plus_and_reject_unsafe_refs() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let cancel = AtomicBool::new(false);
    let git = Fetch { root: root.path(), cancel: &cancel, start: Instant::now() };
    git.run(&["-c", "init.defaultObjectFormat=sha1", "init", "--quiet", "--bare", "--template="], 1024)?;
    for valid in [
        "refs/heads/release+fix",
        "refs/tags/v1.0.0+build.1",
        "refs/heads/team/release+1",
        "refs/heads/café",
        "refs/tags/v1.0-café",
        "refs/heads/日本語/release+1",
    ] {
        let selection = Selection { origin: "https://example.invalid/lib.git".into(), reference: valid.into(), folder: String::new() };
        selection.validate()?;
        git.run(&["check-ref-format", valid], 1024)?;
    }
    for invalid in [
        "refs/heads/",
        "refs/tags/",
        "refs/other/release+fix",
        "refs/heads/a:b",
        "refs/heads/a..b",
        "refs/heads/a b",
        "refs/heads/a\u{00a0}b",
        "refs/heads/a\u{0085}b",
        "refs/heads/a\x7fb",
        "refs/heads/foo@{0}",
        "refs/heads/.hidden",
        "refs/heads/end.lock",
        "refs/heads/trailing.",
        &format!("refs/heads/{}", "a".repeat(250)),
    ] {
        let selection = Selection { origin: "https://example.invalid/lib.git".into(), reference: invalid.into(), folder: String::new() };
        assert!(selection.validate().is_err(), "expected {invalid:?} to fail validation");
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn distinguish_sha256_object_format_mismatch_from_generic_fetch_errors() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let remote = root.path().join("sha256-remote");
    let cache = root.path().join("cache");
    let empty_config = root.path().join("empty.gitconfig");
    fs::create_dir(&remote).map_err(|e| e.to_string())?;
    fs::write(&empty_config, "").map_err(|e| e.to_string())?;

    let run_git = |args: &[&str], input: &str| -> Result<String, String> {
        let mut command = Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
                command.env_remove(key);
            }
        }
        let mut child = command
            .current_dir(&remote)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_SYSTEM", &empty_config)
            .env("GIT_CONFIG_GLOBAL", &empty_config)
            .arg("-c")
            .arg(format!("core.excludesFile={}", empty_config.display()))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(input.as_bytes()).map_err(|e| e.to_string())?;
        }
        let output = child.wait_with_output().map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into_owned());
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };

    if run_git(&["init", "--quiet", "--object-format=sha256", "--template="], "").is_err() {
        return Ok(());
    }
    fs::write(remote.join("library.json"), r#"{"format":"pcbcraft-library/1","id":"sha256-demo","name":"SHA256","license":"MIT"}"#)
        .map_err(|e| e.to_string())?;
    run_git(&["add", "library.json"], "")?;
    let tree = run_git(&["write-tree"], "")?;
    let author = "Fixture <fixture@example.invalid> 1700000000 +0000";
    let commit = run_git(&["hash-object", "-w", "-t", "commit", "--stdin"], &format!("tree {tree}\nauthor {author}\ncommitter {author}\n\nInit\n"))?;
    run_git(&["update-ref", "refs/heads/main", &commit], "")?;

    let origin = remote.to_str().ok_or("utf8")?.to_owned();
    let selection = Selection { origin: origin.clone(), reference: "refs/heads/main".into(), folder: String::new() };
    let cancel = AtomicBool::new(false);
    let error = fetch(&cache, selection, None, &cancel, |_| {}).unwrap_err();
    assert!(error.contains("SHA-256"), "expected SHA-256 unsupported error, got: {error}");

    // Exercise explicit client protocol versions 0, 1 and 2 so both protocol-2 ("mismatched
    // algorithms") and protocol-0/1 ("Server does not support this repository's object format")
    // diagnostics map to the unsupported object-format error regardless of host Git defaults.
    for version in ["0", "1", "2"] {
        let bare = tempfile::tempdir_in(&cache).map_err(|e| e.to_string())?;
        let git = Fetch { root: bare.path(), cancel: &cancel, start: Instant::now() };
        git.run(&["-c", "init.defaultObjectFormat=sha1", "init", "--quiet", "--bare", "--template="], 1024)?;
        git.run(&["config", "--local", "protocol.version", version], 1024)?;
        let err = git
            .run(
                &[
                    "fetch",
                    "--quiet",
                    "--no-tags",
                    "--no-write-fetch-head",
                    "--no-recurse-submodules",
                    "--depth=128",
                    "--",
                    &origin,
                    "refs/heads/main:refs/pcbcraft/selected",
                ],
                1024,
            )
            .unwrap_err();
        assert!(err.contains("SHA-256"), "expected SHA-256 error for protocol.version={version}, got: {err}");
    }

    // A generic fetch failure (missing repository) still reports the generic error.
    let missing = Selection {
        origin: root.path().join("does-not-exist").to_str().ok_or("utf8")?.into(),
        reference: "refs/heads/main".into(),
        folder: String::new(),
    };
    let generic = fetch(&cache, missing, None, &cancel, |_| {}).unwrap_err();
    assert!(!generic.contains("SHA-256"), "expected generic fetch error, got: {generic}");
    assert!(generic.contains("Git operation failed"), "unexpected generic error: {generic}");
    Ok(())
}

#[cfg(test)]
#[test]
fn sha1_temp_repo_ignores_inherited_git_default_hash_sha256() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let cancel = AtomicBool::new(false);
    let git = Fetch { root: root.path(), cancel: &cancel, start: Instant::now() };
    let mut command = Command::new("git");
    command.env("GIT_DEFAULT_HASH", "sha256");
    git.configure_command(&mut command, &["-c", "init.defaultObjectFormat=sha1", "init", "--quiet", "--bare", "--template="], false);
    assert!(command.get_envs().any(|(key, value)| key == "GIT_DEFAULT_HASH" && value.is_none()));
    let output = command.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    assert!(output.status.success(), "git init failed: {}", String::from_utf8_lossy(&output.stderr));
    let format = git.run(&["rev-parse", "--show-object-format"], 64)?;
    assert_eq!(String::from_utf8_lossy(&format).trim(), "sha1");
    Ok(())
}
