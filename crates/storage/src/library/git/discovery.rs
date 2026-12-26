//! Inspect manifests only. No item documents, catalog, registration or persistent cache.
use super::*;
#[cfg(test)]
mod tests;

/// A native manifest found at the selected commit.
#[derive(Debug)]
pub struct LibraryChoice {
    /// Relative directory, empty for the root.
    pub folder: String,
    /// Display name from the native manifest.
    pub name: String,
    /// Stable native library identity.
    pub id: String,
}

/// Repository metadata for the connection picker. An empty reference means HEAD is ambiguous.
#[derive(Debug, Default)]
pub struct Discovery {
    /// Supported fully qualified branch and tag names.
    pub references: Vec<String>,
    /// Selected branch or tag.
    pub reference: String,
    /// Peeled commit to compare before registration.
    pub commit: String,
    object: String,
    /// Valid native manifests at this revision.
    pub libraries: Vec<LibraryChoice>,
    /// First unreadable manifest, without hiding other usable choices.
    pub warning: Option<String>,
}

impl Discovery {
    /// Reject a changed annotated tag even when it still points at the same commit.
    pub fn matches_snapshot(&self, snapshot: &Snapshot) -> bool {
        self.reference == snapshot.selection.reference && self.commit == snapshot.commit && self.object == snapshot.object
    }
}

/// Resolve remote HEAD unless explicitly overridden. Keep all transport restrictions and the
/// process deadline of registration, but inspect only one shallow revision and its manifests.
/// A single dot targets the root manifest only; returned choices use the canonical empty folder.
pub fn discover(selection: &Selection, cancel: &AtomicBool) -> Result<Discovery, String> {
    let root_only = selection.folder == ".";
    let mut normalized = selection.clone();
    if root_only {
        normalized.folder.clear();
    }
    let selection = &normalized;
    let mut checked = selection.clone();
    if checked.reference.is_empty() {
        checked.reference = "refs/heads/placeholder".into();
    }
    checked.validate()?;
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let git = Fetch { root: tmp.path(), cancel, start: Instant::now() };
    git.run(&["-c", "init.defaultObjectFormat=sha1", "init", "--quiet", "--bare", "--template="], 1024)?;
    git.check_origin(&selection.origin)?;
    let mut result = Discovery { reference: selection.reference.clone(), ..Default::default() };
    // An explicit ref is fetched directly, even when the repository is too large for the chooser.
    let refs = if selection.reference.is_empty() {
        git.run(&["ls-remote", "--symref", "--", &selection.origin, "HEAD", "refs/heads/*", "refs/tags/*"], 1 << 20)?
    } else {
        result.references.push(selection.reference.clone());
        Vec::new()
    };
    for row in refs.split(|b| *b == b'\n') {
        let Ok(line) = std::str::from_utf8(row) else { continue };
        let Some((value, name)) = line.split_once('\t') else { continue };
        if name == "HEAD"
            && result.reference.is_empty()
            && let Some(branch) = value.strip_prefix("ref: ").filter(|s| safe_ref(s))
        {
            result.reference = branch.into();
        } else if safe_ref(name) && oid(value) {
            if result.references.len() >= 4096 {
                return Err("Too many Git branches and tags; enter a revision under Advanced".into());
            }
            result.references.push(name.into());
        }
    }
    if result.reference.is_empty() {
        result.warning = Some("No default branch advertised. Choose a branch or tag.".into());
        return Ok(result);
    }
    git.run(&["check-ref-format", &result.reference], 1024)?;
    git.run(
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--depth=1",
            "--",
            &selection.origin,
            &format!("{}:refs/pcbcraft/selected", result.reference),
        ],
        1024,
    )?;
    git.check_pack()?;
    result.object = git.resolve("refs/pcbcraft/selected")?;
    result.commit = git.resolve("refs/pcbcraft/selected^{commit}")?;
    let tree = if root_only {
        git.run(&["ls-tree", "-z", &result.commit, "--", "library.json"], 4096)?
    } else if selection.folder.is_empty() {
        git.run(&["ls-tree", "-rz", &result.commit], 4 << 20)?
    } else {
        let subtree = format!("{}:{}", result.commit, selection.folder);
        git.run(&["ls-tree", "-z", &subtree, "--", "library.json"], 4096)?
    };
    let mut count = 0;
    let mut remaining = MAX_SOURCE_BYTES;
    for row in tree.split(|b| *b == 0) {
        let Ok(line) = std::str::from_utf8(row) else { continue };
        let Some((meta, path)) = line.split_once('\t') else { continue };
        let folder = match path {
            "library.json" => selection.folder.as_str(),
            _ => match path.strip_suffix("/library.json") {
                Some(folder) => folder,
                None => continue,
            },
        };
        count += 1;
        if count > 256 {
            return Err("More than 256 manifests; enter a subfolder or . for root under Advanced".into());
        }
        if !meta.starts_with("100") || !GitOrigin::valid_location(&selection.origin, folder) {
            result.warning.get_or_insert_with(|| "Skipped unsupported library path or symlink".into());
            continue;
        }
        let blob = meta.split_whitespace().last().filter(|id| oid(id)).ok_or("Invalid Git manifest object")?;
        let size = git.run(&["cat-file", "-s", blob], 32)?;
        let size = String::from_utf8_lossy(&size).trim().parse::<usize>().map_err(|_| "Invalid manifest size")?;
        if size > MAX_FILE_BYTES {
            result.warning.get_or_insert_with(|| format!("{path}: manifest too large"));
            continue;
        }
        remaining = remaining.checked_sub(size).ok_or("Manifest budget exceeded; enter a subfolder or . for root under Advanced")?;
        let bytes = git.run(&["cat-file", "blob", blob], size)?;
        let manifest = String::from_utf8(bytes)
            .map_err(|_| "Invalid UTF-8 manifest".to_owned())
            .and_then(|text| NativeSource::load(&Documents::from([("library.json".into(), text)])));
        match manifest {
            Ok(source) => result.libraries.push(LibraryChoice { folder: folder.into(), name: source.name().into(), id: source.library().into() }),
            Err(error) => {
                result.warning.get_or_insert_with(|| format!("{path}: {error}"));
            }
        }
    }
    if result.libraries.is_empty() {
        result.warning.get_or_insert_with(|| "No native library.json found at this revision and path".into());
    }
    git.checkpoint()?;
    Ok(result)
}
