//! Native source loading shared by desktop and command-line KiCad import.

mod model_refs;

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
    if is_board_file(source) {
        if board.is_some() || schematic.is_some() {
            return Err("A standalone KiCad board does not take a companion path".into());
        }
        let name = source.file_stem().map(|stem| stem.to_string_lossy()).unwrap_or_else(|| "Imported".into());
        return load_board(source, |text, resolve| pcbcraft_engine::kicad_import::board::import_standalone(&name, text, resolve));
    }
    import_paired(source, board, None)
}

/// Check only the selected entry-point extension; file content is validated separately.
pub fn is_project_file(path: &Path) -> bool {
    path.extension().is_some_and(|suffix| suffix.eq_ignore_ascii_case("kicad_pro"))
}

/// Identify the standalone board entry point for import and initial workspace selection.
pub fn is_board_file(path: &Path) -> bool {
    path.extension().is_some_and(|suffix| suffix.eq_ignore_ascii_case("kicad_pcb"))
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
    load_board(board, |text, resolve| pcbcraft_engine::kicad_import::board::import_with_model_files(imported, text, settings, resolve))
}

/// Read one bounded board source and resolve model paths relative to that source.
fn load_board(
    board: &Path,
    convert: impl FnOnce(
        &str,
        &mut dyn FnMut(&str) -> Option<pcbcraft_engine::board::footprint_assets::Asset>,
    ) -> Result<Imported, pcbcraft_engine::CommandError>,
) -> Result<Imported, String> {
    use pcbcraft_engine::kicad_import::board::MAX_TEXT_BYTES;
    let read = |error: std::io::Error| format!("{}: {error}", board.display());
    let mut text = String::new();
    File::open(board).map_err(read)?.take(MAX_TEXT_BYTES as u64 + 1).read_to_string(&mut text).map_err(read)?;
    let mut models = model_refs::ModelFiles::new(board);
    convert(&text, &mut |path| models.resolve(path)).map_err(|error| format!("{}: {error}", board.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::persistence::{decode_packed, encode_documents, encode_packed};
    use sha2::{Digest, Sha256};

    #[test]
    fn import_links_local_model_identity_and_reopens_without_the_source() {
        let source = tempfile::tempdir().unwrap();
        let folder = source.path();
        let schematic = folder.join("Board.kicad_sch");
        let board = folder.join("Board.kicad_pcb");
        let model_bytes = b"ISO-10303-21; local model fixture identity";
        std::fs::write(folder.join("body.step"), model_bytes).unwrap();
        std::fs::write(
            &schematic,
            r#"(kicad_sch (version 20231120) (paper "A4") (lib_symbols)
               (uuid "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee") (sheet_instances (path "/" (page "1"))))"#,
        )
        .unwrap();
        std::fs::write(
            &board,
            r#"(kicad_pcb (version 20260206)
               (footprint "Original:Model" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
                 (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
                 (model "body.step" (offset (xyz 0 0 0)) (scale (xyz 1 1 1)) (rotate (xyz 0 0 0)))
                 (model "../other.step") (model "body.step" (offset (xyz 0 0 0.25)))))"#,
        )
        .unwrap();
        let imported = import_project(&schematic, Some(&board)).unwrap();
        assert!(imported.report.notes().any(|(note, count)| note.contains("references retained without resolving model files") && count == 1));

        let archive = encode_packed(imported.project).unwrap();
        source.close().unwrap();
        let project = decode_packed(&archive).unwrap().project;
        assert_eq!(encode_packed(project.clone()).unwrap(), archive);
        let documents = encode_documents(project).unwrap();
        let definition = documents
            .values()
            .filter_map(|bytes| serde_json::from_slice::<serde_json::Value>(bytes).ok())
            .find(|record| record["format"] == "pcbcraft-footprint/14")
            .unwrap();
        let assets = definition["assets"].as_array().unwrap();
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0]["path"], "body.step");
        assert_eq!(assets[0]["sha256"], format!("{:x}", Sha256::digest(model_bytes)));
        let references = definition["imported_body_models"].as_array().unwrap();
        assert_eq!(references.len(), 3);
        assert_eq!(references[0]["asset"], assets[0]["id"]);
        assert!(references[1].get("asset").is_none());
        assert_eq!(references[2]["asset"], assets[0]["id"]);
        assert_eq!(references[2]["offset"]["z_nm"], 250_000);
    }
}
