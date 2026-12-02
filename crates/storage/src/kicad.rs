//! Native source loading shared by desktop and command-line KiCad import.

use pcbcraft_engine::kicad_import::Imported;
use std::{fs::File, io::Read, path::Path};

/// Convert a root schematic and its bounded hierarchy without writing any source or destination.
/// Child paths must resolve to regular UTF-8 files under the root schematic directory.
pub fn import_schematic(source: &Path) -> Result<Imported, String> {
    let source = source.canonicalize().map_err(|error| format!("{}: {error}", source.display()))?;
    let folder = source.parent().ok_or("the KiCad schematic has no parent directory")?;
    let root = source.file_name().and_then(|name| name.to_str()).ok_or("the KiCad schematic filename is not UTF-8")?;
    let occurrences = pcbcraft_engine::kicad_import::hierarchy::load(root, |file, remaining| {
        let path = folder.join(file).canonicalize().map_err(|error| error.to_string())?;
        if !path.starts_with(folder) || !path.is_file() {
            return Err("sheet source is outside the project directory or is not a regular file".into());
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path).and_then(|source| source.take(remaining as u64 + 1).read_to_end(&mut bytes)).map_err(|error| error.to_string())?;
        String::from_utf8(bytes).map_err(|_| "sheet source is not UTF-8 text".to_owned())
    })
    .map_err(|error| error.to_string())?;
    let name = source.file_stem().map(|stem| stem.to_string_lossy()).unwrap_or_else(|| "Imported".into());
    pcbcraft_engine::kicad_import::hierarchy::import(&occurrences, &name).map_err(|error| error.to_string())
}

/// Convert a schematic hierarchy and, when supplied, its matching routed board. Verify the
/// board against the converted schematic before returning either document to the caller.
pub fn import_project(schematic: &Path, board: Option<&Path>) -> Result<Imported, String> {
    let imported = import_schematic(schematic)?;
    let Some(board) = board else { return Ok(imported) };
    use pcbcraft_engine::kicad_import::board::{MAX_TEXT_BYTES, import};
    let read = |error: std::io::Error| format!("{}: {error}", board.display());
    let mut text = String::new();
    File::open(board).map_err(read)?.take(MAX_TEXT_BYTES as u64 + 1).read_to_string(&mut text).map_err(read)?;
    import(imported, &text).map_err(|error| format!("{}: {error}", board.display()))
}
