//! Read Git objects in a disposable bare repository. Never check out a work tree,
//! run filters, or open an existing cache as a repository.
use super::*;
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

fn safe_path(path: &str) -> bool {
    path.split('/').all(|p| !p.is_empty() && p != "." && p != ".." && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
}

impl Selection {
    /// Keep transport options and embedded authentication out of saved metadata.
    pub fn validate(&self) -> Result<(), String> {
        if !GitOrigin::valid_location(&self.origin, &self.folder)
            || !(self.origin.starts_with("https://") || Path::new(&self.origin).is_absolute())
            || self.reference.len() > 256
            || !safe_path(&self.reference)
            || !(self.reference.starts_with("refs/heads/") || self.reference.starts_with("refs/tags/"))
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

    fn run(&self, args: &[&str], limit: usize) -> Result<Vec<u8>, String> {
        self.checkpoint()?;
        let mut output = tempfile::tempfile_in(self.root).map_err(|e| e.to_string())?;
        let mut command = Command::new("git");
        command.env_remove("GIT_SSL_NO_VERIFY").args(["-c", "http.sslVerify=true"]);
        // URL-specific settings outrank even a command-line global http.sslVerify.
        if args.first() == Some(&"fetch")
            && let Some(origin) = args.iter().find(|s| s.starts_with("https://"))
        {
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
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "https:file")
            .args(["-c", "core.hooksPath=disabled-hooks", "-c", "gc.auto=0", "-c", "fetch.fsckObjects=true", "-c", "fetch.unpackLimit=1"])
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(output.try_clone().map_err(|e| e.to_string())?);
        self.supervise(command, args.first() == Some(&"fetch"), &output, limit)?;
        use std::io::Seek;
        output.rewind().map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        output.take(limit as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() > limit {
            return Err("Git output exceeds limit".into());
        }
        Ok(bytes)
    }

    fn supervise(&self, command: Command, fetching: bool, output: &fs::File, limit: usize) -> Result<(), String> {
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
                .and_then(|()| child.try_wait().map_err(|e| e.to_string()));
            match result {
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Ok(Some(status)) => {
                    // A Unix leader can exit before its helpers; finish the group too.
                    #[cfg(unix)]
                    let _ = child.start_kill();
                    return if status.success() {
                        Ok(())
                    } else {
                        Err("Git operation failed; check authentication, network, selection and branch history".into())
                    };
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
    selection.validate()?;
    progress("Checking Git cache");
    let old = previous.map(|s| s.read_cache_checked(cache, Some(cancel))).transpose()?;
    fs::create_dir_all(cache).map_err(|e| e.to_string())?;
    let tmp = tempfile::tempdir_in(cache).map_err(|e| e.to_string())?;
    let git = Fetch { root: tmp.path(), cancel, start: Instant::now() };
    git.run(&["init", "--quiet", "--bare", "--template="], 1024)?;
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
            &format!("{}:refs/pcbcraft/selected", selection.reference),
        ],
        1024,
    )?;
    git.check_pack()?;
    let object = git.resolve("refs/pcbcraft/selected")?;
    let commit = git.resolve("refs/pcbcraft/selected^{commit}")?;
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
    let mut snapshot = Snapshot { selection, commit, object, digest: String::new() };
    let mut source = snapshot.decode(&docs)?;
    let history = if let Some((old, history)) = old {
        if old.library() != source.library() {
            return Err("Git library identity changed".into());
        }
        history
    } else {
        GitHistory::default()
    };
    let cached = Cached { documents: docs, history: source.extend_git_history(history)?.clone() };
    let bytes = serde_json::to_vec(&cached).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_SOURCE_BYTES * 2 {
        return Err("Git snapshot exceeds cache limit".into());
    }
    snapshot.digest = format!("{:x}", Sha256::digest(&bytes));
    git.checkpoint()?;
    let mut file = tempfile::NamedTempFile::new_in(cache).map_err(|e| e.to_string())?;
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    if let Err(e) = file.persist_noclobber(cache.join(&snapshot.digest)) {
        if e.error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(e.error.to_string());
        }
        snapshot.reopen(cache)?;
    }
    if let Some(last) = previous {
        last.reopen(cache)?;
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
        let worker = scope.spawn(|| git.supervise(command, false, &output, 1024));
        reader.read_exact(&mut [0])?;
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(worker.join(), Ok(Err(error)) if error.contains("cancelled")));
        // The helper inherits the socket; killing just its parent would time out here.
        assert_eq!(reader.read(&mut [0])?, 0);
        Ok(())
    })
}
