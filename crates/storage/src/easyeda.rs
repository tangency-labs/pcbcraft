//! Native source loading shared by desktop and command-line EasyEDA Pro import.

use crate::{ExternalOutput, PreviewFolder};
use pcbcraft_engine::{Project, easyeda_export, easyeda_import::Imported};
use std::{fs::File, io::Read, io::Write, path::Path};

/// Most `.epru` text bytes read directly from disk.
const MAX_EPRU_BYTES: u64 = pcbcraft_engine::easyeda_import::MAX_TEXT_BYTES as u64;
/// Most `.epro2` archive bytes read from disk.
const MAX_EPRO2_BYTES: u64 = pcbcraft_easyeda::MAX_EPRU_BYTES as u64;

/// Whether `path` has an EasyEDA Pro board/project extension.
pub fn is_easyeda_file(path: &Path) -> bool {
    path.extension().is_some_and(|suffix| suffix.eq_ignore_ascii_case("epru") || suffix.eq_ignore_ascii_case("epro2"))
}

/// Read at most `limit` + 1 bytes from `path`, which must be a regular file. The file is opened
/// without blocking on Unix, so a pipe nothing writes to is refused instead of waited on.
fn read_regular(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, rustix::fs::OFlags::NONBLOCK.bits() as i32);
    let file = options.open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !file.metadata().map_err(|error| format!("{}: {error}", path.display()))?.is_file() {
        return Err(format!("{}: choose an EasyEDA Pro file, not a folder or pipe", path.display()));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(bytes)
}

/// Import an EasyEDA Pro `.epru` row database or `.epro2` archive without writing anything.
/// The format and project name come from the name the user supplied, before any link is
/// resolved; the resolved path is used only to read the file, which must be a regular file.
pub fn import_project(source: &Path) -> Result<Imported, String> {
    import_project_with_progress(source, &pcbcraft_engine::easyeda_import::Progress::default())
}

/// [`import_project`], counting the conversion's steps into `progress` for a caller that shows it.
pub fn import_project_with_progress(source: &Path, progress: &pcbcraft_engine::easyeda_import::Progress) -> Result<Imported, String> {
    let archive = source.extension().is_some_and(|suffix| suffix.eq_ignore_ascii_case("epro2"));
    if !archive && !source.extension().is_some_and(|suffix| suffix.eq_ignore_ascii_case("epru")) {
        return Err(format!("{}: select an EasyEDA Pro .epru or .epro2 file", source.display()));
    }
    let name = source.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_else(|| "Imported".into());
    let resolved = source.canonicalize().map_err(|error| format!("{}: {error}", source.display()))?;
    if archive {
        let bytes = read_regular(&resolved, MAX_EPRO2_BYTES)?;
        if bytes.len() as u64 > MAX_EPRO2_BYTES {
            return Err(format!("{}: EasyEDA archive exceeds {} MiB", source.display(), MAX_EPRO2_BYTES >> 20));
        }
        pcbcraft_engine::easyeda_import::import_archive_with_progress(&name, &bytes, progress).map_err(|error| error.to_string())
    } else {
        let bytes = read_regular(&resolved, MAX_EPRU_BYTES)?;
        if bytes.len() as u64 > MAX_EPRU_BYTES {
            return Err(format!("{}: EasyEDA row database exceeds {} MiB", source.display(), MAX_EPRU_BYTES >> 20));
        }
        let text = String::from_utf8(bytes).map_err(|_| format!("{}: EasyEDA row database is not UTF-8 text", source.display()))?;
        pcbcraft_engine::easyeda_import::import_standalone_with_progress(&name, &text, progress).map_err(|error| error.to_string())
    }
}

/// Export every schematic sheet of `project` to a new EasyEDA Pro file at `destination`: an
/// `.epro2` archive, or a bare `.epru` row database. The project name is the file stem.
///
/// This variant has no split project folder to protect; callers that read `project` from a
/// folder project should use [`export_schematic_outside`] so the output cannot land inside it.
pub fn export_schematic(project: &Project, destination: &Path) -> Result<easyeda_export::Report, String> {
    export_schematic_outside(project, destination, None)
}

/// Export like [`export_schematic`], refusing a `destination` inside `folder`, the split project
/// folder `project` was read from (as returned by `preview_with_folder_root`). A file written
/// into a folder project's owned directories would make the project unreadable.
///
/// An existing destination is never overwritten. Without a `folder` the file is staged beside
/// the destination and published only once complete, so a refused or failed export leaves
/// nothing behind. With a `folder`, the bound [`ExternalOutput::write_new`] creates the
/// destination before writing, so a failed write can leave a partial file there; a retry then
/// reports `already exists` until the caller removes it. Returns what was left out or changed.
pub fn export_schematic_outside(project: &Project, destination: &Path, folder: Option<&PreviewFolder>) -> Result<easyeda_export::Report, String> {
    let archive = destination.extension().is_some_and(|suffix| suffix.eq_ignore_ascii_case("epro2"));
    if !archive && !destination.extension().is_some_and(|suffix| suffix.eq_ignore_ascii_case("epru")) {
        return Err(format!("{}: choose a .epro2 or .epru destination", destination.display()));
    }
    // Bind before the slow export work so a destination inside the project folder is refused
    // up front, by directory identity rather than by spelling.
    let bound =
        folder.map(|folder| ExternalOutput::bind(destination, folder)).transpose().map_err(|error| format!("{}: {error}", destination.display()))?;
    if destination.exists() {
        return Err(format!("{}: already exists", destination.display()));
    }
    let title = destination.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_else(|| "Exported".into());
    let exported = easyeda_export::export_schematic(project, &title).map_err(|error| error.to_string())?;
    let bytes =
        if archive { easyeda_export::archive(&title, &exported.epru).map_err(|error| error.to_string())? } else { exported.epru.into_bytes() };
    if let Some(bound) = bound {
        bound.write_new(&bytes).map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => format!("{}: already exists", destination.display()),
            _ => format!("{}: {error}", destination.display()),
        })?;
        return Ok(exported.report);
    }
    let parent = destination.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|error| format!("{}: {error}", destination.display()))?;
    file.write_all(&bytes).map_err(|error| format!("{}: {error}", destination.display()))?;
    file.persist_noclobber(destination).map_err(|error| format!("{}: {}", destination.display(), error.error))?;
    Ok(exported.report)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn export_refuses_unknown_extensions_and_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &serde_json::json!({})).unwrap();
        let project = session.project().unwrap();
        assert!(export_schematic(&project, &dir.path().join("out.txt")).unwrap_err().contains("choose a .epro2"));
        let taken = dir.path().join("taken.epro2");
        std::fs::write(&taken, "x").unwrap();
        assert!(export_schematic(&project, &taken).unwrap_err().contains("already exists"));
    }

    #[test]
    fn recognizes_easyeda_extensions_and_rejects_other_sources() {
        assert!(is_easyeda_file(Path::new("board.epru")));
        assert!(is_easyeda_file(Path::new("Project.EPRO2")));
        assert!(!is_easyeda_file(Path::new("board.kicad_pcb")));
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("Missing.epru");
        assert!(import_project(&missing).is_err());
        let other = dir.path().join("board.txt");
        std::fs::write(&other, "not EasyEDA").unwrap();
        assert!(import_project(&other).unwrap_err().contains("select an EasyEDA Pro"));
    }
}
