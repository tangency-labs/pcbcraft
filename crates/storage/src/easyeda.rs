//! Native source loading shared by desktop and command-line EasyEDA Pro import.

use pcbcraft_engine::easyeda_import::Imported;
use std::{fs::File, io::Read, path::Path};

/// Most `.epru` text bytes read directly from disk.
const MAX_EPRU_BYTES: u64 = pcbcraft_engine::easyeda_import::MAX_TEXT_BYTES as u64;
/// Most `.epro2` archive bytes read from disk.
const MAX_EPRO2_BYTES: u64 = pcbcraft_easyeda::MAX_EPRU_BYTES as u64;

/// Whether `path` has an EasyEDA Pro board/project extension.
pub fn is_easyeda_file(path: &Path) -> bool {
    path.extension().is_some_and(|suffix| suffix.eq_ignore_ascii_case("epru") || suffix.eq_ignore_ascii_case("epro2"))
}

/// Import an EasyEDA Pro `.epru` row database or `.epro2` archive without writing anything.
/// The project name comes from the file stem.
pub fn import_project(source: &Path) -> Result<Imported, String> {
    let source = source.canonicalize().map_err(|error| format!("{}: {error}", source.display()))?;
    let name = source.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_else(|| "Imported".into());
    if source.extension().is_some_and(|suffix| suffix.eq_ignore_ascii_case("epro2")) {
        let mut bytes = Vec::new();
        File::open(&source)
            .map_err(|error| format!("{}: {error}", source.display()))?
            .take(MAX_EPRO2_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("{}: {error}", source.display()))?;
        if bytes.len() as u64 > MAX_EPRO2_BYTES {
            return Err(format!("{}: EasyEDA archive exceeds {} MiB", source.display(), MAX_EPRO2_BYTES >> 20));
        }
        pcbcraft_engine::easyeda_import::import_archive(&name, &bytes).map_err(|error| error.to_string())
    } else if source.extension().is_some_and(|suffix| suffix.eq_ignore_ascii_case("epru")) {
        let mut text = String::new();
        File::open(&source)
            .map_err(|error| format!("{}: {error}", source.display()))?
            .take(MAX_EPRU_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|error| format!("{}: {error}", source.display()))?;
        if text.len() as u64 > MAX_EPRU_BYTES {
            return Err(format!("{}: EasyEDA row database exceeds {} MiB", source.display(), MAX_EPRU_BYTES >> 20));
        }
        pcbcraft_engine::easyeda_import::import_standalone(&name, &text).map_err(|error| error.to_string())
    } else {
        Err(format!("{}: select an EasyEDA Pro .epru or .epro2 file", source.display()))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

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
