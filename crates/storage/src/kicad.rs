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

/// Import a selected KiCad entry point into a new project. A project file supplies same-stem
/// companions and project settings. An explicit board path remains available to CLI and MCP.
pub fn import_project(source: &Path, board: Option<&Path>) -> Result<Imported, String> {
    import_project_with_schematic(source, board, None)
}

/// The desktop can supply a root schematic chosen when the same-stem companion was missing.
pub fn import_project_with_schematic(source: &Path, board: Option<&Path>, schematic: Option<&Path>) -> Result<Imported, String> {
    if is_project_file(source) {
        let read = |error: std::io::Error| format!("{}: {error}", source.display());
        const MAX_PROJECT_BYTES: u64 = 4 << 20;
        let mut bytes = Vec::new();
        File::open(source).map_err(read)?.take(MAX_PROJECT_BYTES + 1).read_to_end(&mut bytes).map_err(read)?;
        if bytes.len() as u64 > MAX_PROJECT_BYTES {
            return Err("KiCad project settings exceed 4 MiB".into());
        }
        let settings: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| format!("Invalid KiCad project settings: {error}"))?;
        if !settings.is_object() {
            return Err("KiCad project settings must be a JSON object".into());
        }
        let adjacent_schematic = source.with_extension("kicad_sch");
        let schematic = schematic.unwrap_or(&adjacent_schematic);
        let pcb = source.with_extension("kicad_pcb");
        let board = match board {
            Some(board) => Some(board),
            None => pcb.try_exists().map_err(read)?.then_some(pcb.as_path()),
        };
        let mut imported = import_paired(schematic, board, Some(&settings))?;
        if board.is_none() {
            imported.report.note("matching KiCad board file not found");
        }
        return Ok(imported);
    }
    if source.extension().is_some_and(|suffix| suffix.eq_ignore_ascii_case("kicad_pcb")) {
        return Err("A standalone KiCad board cannot be imported yet. Select its .kicad_pro file to import the board and schematic together.".into());
    }
    import_paired(source, board, None)
}

/// Check only the selected entry-point extension; file content is validated separately.
pub fn is_project_file(path: &Path) -> bool {
    path.extension().is_some_and(|suffix| suffix.eq_ignore_ascii_case("kicad_pro"))
}

/// Convert a schematic hierarchy and, when supplied, its matching routed board. Verify the
/// board against the converted schematic before returning either document to the caller.
fn import_paired(schematic: &Path, board: Option<&Path>, settings: Option<&serde_json::Value>) -> Result<Imported, String> {
    let mut imported = import_schematic(schematic)?;
    let Some(board) = board else {
        if let Some(settings) = settings {
            pcbcraft_engine::kicad_import::project_settings::apply(&mut imported, settings).map_err(|error| error.to_string())?;
        }
        return Ok(imported);
    };
    use pcbcraft_engine::kicad_import::board::{MAX_TEXT_BYTES, import_with_settings};
    let read = |error: std::io::Error| format!("{}: {error}", board.display());
    let mut text = String::new();
    File::open(board).map_err(read)?.take(MAX_TEXT_BYTES as u64 + 1).read_to_string(&mut text).map_err(read)?;
    import_with_settings(imported, &text, settings).map_err(|error| format!("{}: {error}", board.display()))
}
