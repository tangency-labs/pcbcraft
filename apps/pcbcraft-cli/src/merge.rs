//! `pcbcraft-cli merge`: combine two edited copies of one project from their common base, for a
//! person at a terminal and as a Git merge driver for `.pc` packages.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use pcbcraft_engine::{
    Project,
    persistence::{
        Documents, Encoding, decode_documents, decode_packed, encode_deflated_packed_documents, encode_documents, encode_packed_documents,
        prepare_opened, read_bytes,
    },
    project_merge::{self, Refusal, Side},
};
use pcbcraft_storage::{conversion, in_place};

/// What a merge that could run ended with.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The merged project is written. The lines say what was settled and renumbered.
    Merged(Vec<String>),
    /// Nothing is written: these edits need a choice.
    Conflicts(Vec<String>),
}

/// Read the options after the four paths: at most one of `--ours` and `--theirs`. Anything else
/// gives `None`.
pub fn preference(options: &[OsString]) -> Option<Option<Side>> {
    match options {
        [] => Some(None),
        [side] if side == "--ours" => Some(Some(Side::Ours)),
        [side] if side == "--theirs" => Some(Some(Side::Theirs)),
        _ => None,
    }
}

/// Merge `theirs` into `ours`, both edited from `base`, and write the result to `output`. Each
/// input is a project folder or a `.pc` package, read without a lock and never changed. `output`
/// must be unused, or name the package `ours` itself, which is then replaced in one step; that is
/// how Git calls a merge driver. With conflicts and no `prefer` nothing is written.
///
/// Errors name the input that cannot be read, say why the copies cannot be merged, or report a
/// failed write, which leaves `output` as it was: a new folder is written under a hidden name
/// beside it and renamed into place when complete, and a replaced package is published as the
/// editor saves it, under its writer lock and with its permissions. The exception is a new
/// package or folder whose parent folder cannot be synced after it is published: the error is
/// returned and the output stays at `output`, so a second run refuses it until it is removed.
pub fn merge([base, ours, theirs]: [&Path; 3], output: &Path, prefer: Option<Side>) -> Result<Outcome, String> {
    let replaced = replaced_package(ours, output)?;
    let (our_documents, our_folder) = match &replaced {
        Some(package) => (documents(ours, decode_packed(&package.bytes)?.project)?, None),
        None => read(ours)?,
    };
    let (base_documents, base_folder) = read(base)?;
    let (their_documents, their_folder) = read(theirs)?;
    let destination = match &replaced {
        Some(package) => package.path.clone(),
        None => outside_folders(output, [(base, base_folder), (ours, our_folder), (theirs, their_folder)])?,
    };
    let merged = match project_merge::merge(&base_documents, &our_documents, &their_documents, prefer) {
        Ok(merged) => merged,
        Err(Refusal::Conflicts(conflicts)) => return Ok(Outcome::Conflicts(conflicts.iter().map(ToString::to_string).collect())),
        Err(Refusal::Invalid(message)) => return Err(message),
    };
    match replaced {
        // Nothing to take over: the file stays byte for byte, whichever format it is in, but is
        // still checked under its writer lock, so a stale merge is refused as a real one is.
        Some(package) if merged.documents == our_documents => package.keep()?,
        Some(package) => package.replace(merged.documents)?,
        None => create(decode_documents(&merged.documents)?, &destination)?,
    }
    let side = if prefer == Some(Side::Theirs) { "theirs" } else { "ours" };
    let mut notes: Vec<_> = merged.settled.iter().map(|conflict| format!("settled for {side}: {conflict}")).collect();
    if merged.renumbered > 0 {
        notes.push("New objects of theirs have new internal numbers, because both copies had used the same ones.".into());
    }
    Ok(Outcome::Merged(notes))
}

/// The documents of the project at `path`, as this version saves them, so copies saved by
/// different versions compare equal where nothing was edited, and the resolved folder that holds
/// it. The folder is the project's own whether `path` names it or its entry file; a package has
/// none.
fn read(path: &Path) -> Result<(Documents, Option<PathBuf>), String> {
    let (project, folder) = open(path)?;
    Ok((documents(path, project)?, folder))
}

/// Read the project at `path` without a lock, with the resolved folder that holds it, as for [`read`].
pub(crate) fn open(path: &Path) -> Result<(Arc<Project>, Option<PathBuf>), String> {
    let (project, split) = pcbcraft_storage::preview_with_folder_root(path).map_err(|error| format!("could not open {}: {error}", path.display()))?;
    let folder = split.map(|_| resolve(if path.is_dir() { path } else { parent(path) })).transpose()?;
    Ok((project, folder))
}

/// Write `project` to the unused `output`: a package for a `.pc` name, else a new folder. A failure
/// leaves no `output`, except where its parent folder could not be synced; see [`merge`].
pub(crate) fn create(project: Arc<Project>, output: &Path) -> Result<(), String> {
    match conversion::encoding_for(output) {
        Encoding::Zip => conversion::create(project, output, Encoding::Zip),
        Encoding::Json => create_folder(project, output),
    }
}

/// The folder `path` is in: the current one for a bare name.
fn parent(path: &Path) -> &Path {
    path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

/// `path` with symbolic links followed, or an error that names it.
fn resolve(path: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(path).map_err(|error| format!("could not open {}: {error}", path.display()))
}

/// `project`, read from `path`, in the current document formats.
fn documents(path: &Path, project: Arc<Project>) -> Result<Documents, String> {
    prepare_opened(project).and_then(encode_documents).map_err(|error| format!("could not read {}: {error}", path.display()))
}

/// Refuse a new `output` inside the resolved project folder of any input, where the next open of
/// that project would find an unexpected file or a second entry point. The nearest existing
/// folder above `output` is resolved, following symbolic links, and compared with each folder;
/// package inputs have none to protect. An unresolvable path is an error. Returns `output` in its
/// resolved folder: writing there keeps to the folder checked here, even if a link in `output`
/// changes in the meantime.
pub(crate) fn outside_folders<'a>(output: &Path, inputs: impl IntoIterator<Item = (&'a Path, Option<PathBuf>)>) -> Result<PathBuf, String> {
    let folder = parent(output);
    let existing = folder.ancestors().find(|folder| fs::metadata(folder).is_ok()).unwrap_or(Path::new("."));
    let above = resolve(existing)?;
    for (input, folder) in inputs {
        if folder.is_some_and(|folder| above.starts_with(folder)) {
            return Err(format!("{} is inside the input project {}; choose an output outside it", output.display(), input.display()));
        }
    }
    if existing != folder {
        return Err(format!("{} does not exist; choose an output in an existing folder", folder.display()));
    }
    Ok(above.join(output.file_name().ok_or("the output has no filename")?))
}

/// The package a merge writes back to, with the bytes it was read as.
struct Package {
    path: PathBuf,
    bytes: Vec<u8>,
}

/// `ours` as a package when `output` names that same file, or `None` for an unused `output`. A
/// project folder cannot be replaced in one step, so it is refused, as is any other existing file.
fn replaced_package(ours: &Path, output: &Path) -> Result<Option<Package>, String> {
    if fs::symlink_metadata(output).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) {
        return Ok(None);
    }
    let path = resolve(output)?;
    if path != resolve(ours)? {
        return Err(format!("{} already exists; choose an unused output", output.display()));
    }
    if !path.is_file() {
        return Err("a merged project folder needs an unused output folder; only a .pc package can be replaced".into());
    }
    let bytes = fs::File::open(&path).and_then(read_bytes).map_err(|error| format!("could not open {}: {error}", ours.display()))?;
    if Encoding::detect(&bytes) != Encoding::Zip {
        return Err(format!("{} is not a .pc package, so it cannot be replaced; choose an unused output", ours.display()));
    }
    Ok(Some(Package { path, bytes }))
}

impl Package {
    /// Replace the package with one that holds `documents`, compressed as before, as the editor's
    /// Save does: under the package's writer lock, the file still read as before is replaced in
    /// one step by one with its permissions. Refused when another program holds the lock or the
    /// file changed since it was read; a failure leaves the old file.
    fn replace(self, documents: Documents) -> Result<(), String> {
        let Self { path, bytes } = self;
        let packed = if decode_packed(&bytes)?.deflated { encode_deflated_packed_documents(documents) } else { encode_packed_documents(documents) }?;
        Self { path, bytes }.publish(&packed)
    }

    /// Keep the package as it is after checking, under its writer lock, that it still holds the
    /// bytes it was read as. Refused, as [`Package::replace`] is, when another program holds the
    /// lock or the file changed; nothing is written either way.
    fn keep(self) -> Result<(), String> {
        let bytes = self.bytes.clone();
        self.publish(&bytes)
    }

    /// Publish `packed` over the package if it still holds the bytes it was read as; identical
    /// bytes only check the file under the lock. A changed file is reported as such, so the
    /// caller knows to run the merge again; other failures name the write that failed.
    fn publish(self, packed: &[u8]) -> Result<(), String> {
        let Self { path, bytes } = self;
        in_place::replace_archive(&path, &bytes, packed).map_err(|error| {
            if fs::read(&path).is_ok_and(|now| now != bytes) {
                format!("{} changed while it was merged; run the merge again", path.display())
            } else {
                format!("could not write {}: {error}", path.display())
            }
        })
    }
}

/// Sync the folder holding `output`, so a rename into it survives a crash. Only Unix systems can
/// open a folder to sync it; elsewhere this does nothing.
fn sync_parent(output: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        fs::File::open(output.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."))).and_then(|parent| parent.sync_all())
    }
    #[cfg(not(unix))]
    {
        let _ = output;
        Ok(())
    }
}

/// The result of a folder renamed into place at `output`, given whether its parent folder was
/// then `synced`. A failed sync is an error: the folder stays at `output` but may not survive a
/// crash, so the caller must not take it as durably written. As with a new package, a second run
/// refuses the existing `output` until it is checked or removed.
fn installed(output: &Path, synced: std::io::Result<()>) -> Result<(), String> {
    synced.map_err(|error| {
        format!(
            "{} was written, but its parent folder could not be synced, so it may not survive a crash: {error}. Check or delete it before running this again.",
            output.display()
        )
    })
}

/// Write `project` as a new project folder at the unused `output`. It is written into a hidden
/// folder beside `output` and renamed into place only when complete, so a failure leaves no
/// `output`; the hidden folder is removed in either case. Refused when `output` appeared
/// meanwhile, even as an empty folder, where the platform renames without replacing; see
/// [`conversion::publish_folder`].
fn create_folder(project: Arc<Project>, output: &Path) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("could not write {}: {error}", output.display());
    let name = output.file_name().ok_or_else(|| format!("{} has no folder name", output.display()))?;
    let mut hidden = OsString::from(".");
    hidden.push(name);
    hidden.push(format!(".merge-{}", std::process::id()));
    let stage = output.with_file_name(hidden);
    fs::create_dir(&stage).map_err(failed)?;
    let staged = stage.join(name);
    let written = conversion::create(project, &staged, Encoding::Json).and_then(|()| {
        conversion::publish_folder(&staged, output).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                format!("{} already exists; choose an unused output", output.display())
            } else {
                failed(error)
            }
        })?;
        installed(output, sync_parent(output))
    });
    // The first error says what went wrong; a leftover hidden folder is harmless.
    let _ = fs::remove_dir_all(&stage);
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder renamed into place whose parent folder cannot be synced is reported as an error
    /// naming the output, not as a durable write; a synced one is written.
    #[test]
    fn an_unsynced_folder_is_reported_as_a_failure() {
        let output = Path::new("merged");
        assert_eq!(installed(output, Ok(())), Ok(()));
        let error = installed(output, Err(std::io::Error::other("disk full"))).unwrap_err();
        assert!(error.starts_with("merged was written") && error.contains("could not be synced") && error.contains("disk full"), "{error}");
    }

    /// The checked destination keeps to its folder when a link in the chosen path changes later.
    #[cfg(unix)]
    #[test]
    fn a_checked_output_stays_in_its_folder() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let (outside, project, link) = (root.join("outside"), root.join("project"), root.join("link"));
        fs::create_dir(&outside).unwrap();
        fs::create_dir(&project).unwrap();
        symlink(&outside, &link).unwrap();
        let inputs = || [(project.as_path(), Some(project.clone()))];
        let destination = outside_folders(&link.join("copy.pc"), inputs()).unwrap();
        fs::remove_file(&link).unwrap();
        symlink(&project, &link).unwrap();
        assert_eq!(destination, outside.join("copy.pc"));
        assert!(outside_folders(&link.join("copy.pc"), inputs()).is_err());
        assert!(outside_folders(&root.join("missing/copy.pc"), inputs()).is_err());
    }
}
