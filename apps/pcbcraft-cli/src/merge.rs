//! `pcbcraft-cli merge`: combine two edited copies of one project from their common base, for a
//! person at a terminal and as a Git merge driver for `.pc` packages.

use std::{
    ffi::OsString,
    fs,
    io::Write,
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
use pcbcraft_storage::conversion;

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
/// failed write, which leaves `output` as it was.
pub fn merge([base, ours, theirs]: [&Path; 3], output: &Path, prefer: Option<Side>) -> Result<Outcome, String> {
    let replaced = replaced_package(ours, output)?;
    let our_documents = match &replaced {
        Some(package) => documents(ours, decode_packed(&package.bytes)?.project)?,
        None => read(ours)?,
    };
    let merged = match project_merge::merge(&read(base)?, &our_documents, &read(theirs)?, prefer) {
        Ok(merged) => merged,
        Err(Refusal::Conflicts(conflicts)) => return Ok(Outcome::Conflicts(conflicts.iter().map(ToString::to_string).collect())),
        Err(Refusal::Invalid(message)) => return Err(message),
    };
    match replaced {
        // Nothing to take over: the file stays byte for byte, whichever format it is in.
        Some(_) if merged.documents == our_documents => {}
        Some(package) => package.replace(merged.documents)?,
        None => conversion::create(decode_documents(&merged.documents)?, output, conversion::encoding_for(output))?,
    }
    let side = if prefer == Some(Side::Theirs) { "theirs" } else { "ours" };
    let mut notes: Vec<_> = merged.settled.iter().map(|conflict| format!("settled for {side}: {conflict}")).collect();
    if merged.renumbered > 0 {
        notes.push("New objects of theirs have new internal numbers, because both copies had used the same ones.".into());
    }
    Ok(Outcome::Merged(notes))
}

/// The documents of the project at `path`, as this version saves them, so copies saved by
/// different versions compare equal where nothing was edited.
fn read(path: &Path) -> Result<Documents, String> {
    documents(path, pcbcraft_storage::preview(path).map_err(|error| format!("could not open {}: {error}", path.display()))?)
}

/// `project`, read from `path`, in the current document formats.
fn documents(path: &Path, project: Arc<Project>) -> Result<Documents, String> {
    prepare_opened(project).and_then(encode_documents).map_err(|error| format!("could not read {}: {error}", path.display()))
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
    let resolve = |path: &Path| fs::canonicalize(path).map_err(|error| format!("could not open {}: {error}", path.display()));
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
    /// Replace the package with one that holds `documents`, compressed as before. The new file is
    /// written beside it and renamed over it, so a failure leaves the old one. Refused when the
    /// file changed since it was read.
    fn replace(self, documents: Documents) -> Result<(), String> {
        let Self { path, bytes } = self;
        let packed = if decode_packed(&bytes)?.deflated { encode_deflated_packed_documents(documents) } else { encode_packed_documents(documents) }?;
        let mut name = OsString::from(".");
        name.push(path.file_name().unwrap_or_default());
        name.push(format!(".merge-{}", std::process::id()));
        let staged = path.with_file_name(name);
        let failed = |error: std::io::Error| format!("could not write {}: {error}", path.display());
        let mut file = fs::File::create_new(&staged).map_err(failed)?;
        let written = file.write_all(&packed).and_then(|()| file.sync_all()).map_err(failed);
        drop(file);
        let published = written.and_then(|()| {
            if fs::read(&path).map_err(failed)? != bytes {
                return Err(format!("{} changed while it was merged; run the merge again", path.display()));
            }
            fs::rename(&staged, &path).map_err(failed)
        });
        if published.is_err() {
            // The first error says what went wrong; a leftover staging file is harmless.
            let _ = fs::remove_file(&staged);
        }
        published
    }
}
