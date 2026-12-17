//! Read Git objects in a disposable bare repository. Never check out a work tree,
//! run filters, or open an existing cache as a repository.
use super::*;
use pcbcraft_engine::library::sources::GitOrigin;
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
        let https = self.origin.strip_prefix("https://").and_then(|url| url.split_once('/')).is_some_and(|(host, path)| {
            !host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b)) && safe_path(path)
        });
        if !(https || Path::new(&self.origin).is_absolute() && !self.origin.starts_with("//"))
            || self.origin.contains(['@', '?', '#', '\n', '\r', '\0'])
            || self.origin.len() > 1024
            || self.reference.len() > 256
            || !safe_path(&self.reference)
            || !(self.reference.starts_with("refs/heads/") || self.reference.starts_with("refs/tags/"))
            || self.folder.len() > 512
            || !(self.folder.is_empty() || safe_path(&self.folder))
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
    /// Verify the entire cached document map before decoding any records.
    pub fn reopen(&self, cache: &Path) -> Result<NativeSource, String> {
        self.selection.validate()?;
        if !oid(&self.digest) || !oid(&self.commit) || !oid(&self.object) {
            return Err("Invalid Git registration".into());
        }
        let path = cache.join(&self.digest);
        if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            return Err("Git snapshot unavailable".into());
        }
        let mut bytes = Vec::new();
        fs::File::open(path)
            .map_err(|e| e.to_string())?
            .take((MAX_SOURCE_BYTES * 2 + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > MAX_SOURCE_BYTES * 2 || format!("{:x}", Sha256::digest(&bytes)) != self.digest {
            return Err("Git cache has local edits; refusing refresh".into());
        }
        self.decode(&bytes)
    }

    fn decode(&self, bytes: &[u8]) -> Result<NativeSource, String> {
        let documents: Documents = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        let mut source = NativeSource::load(&documents)?;
        if let Some(problem) = source.problems().first() {
            return Err(problem.clone());
        }
        source.set_git_origin(GitOrigin {
            origin: self.selection.origin.clone(),
            commit: self.commit.clone(),
            folder: self.selection.folder.clone(),
            snapshot_sha256: self.digest.clone(),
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
        let mut child = Command::new("git")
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
            .stdout(output.try_clone().map_err(|e| e.to_string())?)
            .spawn()
            .map_err(|_| "Cannot start Git")?;
        loop {
            if let Err(error) = self
                .checkpoint()
                .and_then(|()| if args.first() == Some(&"fetch") { self.check_pack() } else { Ok(()) })
                .and_then(|()| if output.metadata().is_ok_and(|m| m.len() <= limit as u64) { Ok(()) } else { Err("Git output exceeds limit".into()) })
            {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                if !status.success() {
                    return Err("Git operation failed; check authentication, network, selection and branch history".into());
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        use std::io::Seek;
        output.rewind().map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        output.take(limit as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() > limit {
            return Err("Git output exceeds limit".into());
        }
        Ok(bytes)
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
    let old = previous.map(|s| s.reopen(cache)).transpose()?;
    fs::create_dir_all(cache).map_err(|e| e.to_string())?;
    let tmp = tempfile::tempdir_in(cache).map_err(|e| e.to_string())?;
    let git = Fetch { root: tmp.path(), cancel, start: Instant::now() };
    git.run(&["init", "--quiet", "--bare", "--template="], 1024)?;
    git.run(&["check-ref-format", &selection.reference], 1024)?;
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
        let (meta, path) = std::str::from_utf8(row).map_err(|_| "Invalid Git path")?.split_once('\t').ok_or("Invalid Git tree")?;
        if !is_document_path(path) {
            continue;
        }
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
    let bytes = serde_json::to_vec(&docs).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_SOURCE_BYTES * 2 {
        return Err("Git snapshot exceeds cache limit".into());
    }
    let snapshot = Snapshot { selection, commit, object, digest: format!("{:x}", Sha256::digest(&bytes)) };
    let source = snapshot.decode(&bytes)?;
    if let Some(old) = old {
        source.check_git_refresh(&old)?;
    }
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
