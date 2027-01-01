//! Native source loading shared by desktop and command-line KiCad import.

mod model_dirs;
mod model_refs;
pub use model_dirs::configured_model_directories;
pub use model_refs::{MAX_DIRECTORIES, restore_links};

/// Link external files by default. Only explicit embedding copies STEP bytes.
/// The chosen directories are searched in order for stock, relative and absolute references.
/// Stock models they don't hold use KiCad preferences, then the matching environment variable.
#[derive(Clone, Debug, Default)]
pub struct ModelOptions {
    pub embed: bool,
    pub directories: Vec<std::path::PathBuf>,
}

use pcbcraft_engine::kicad_import::Imported;
use std::{fs::File, io::Read, path::Path};

/// Convert a root schematic and its bounded hierarchy without writing any source or destination.
/// Child paths must resolve to regular UTF-8 files under the root schematic directory.
pub fn import_schematic(source: &Path) -> Result<Imported, String> {
    convert_schematic(source, None, &mut |_| {})?.map_err(|error| error.to_string())
}

/// [`import_schematic`], keeping the engine's error apart: the outer error is a path problem,
/// the inner one what loading or converting the hierarchy returned, so a refusal can be told
/// from other failures.
fn convert_schematic(
    source: &Path,
    settings: Option<&serde_json::Value>,
    progress: &mut dyn FnMut(ImportStage),
) -> Result<Result<Imported, pcbcraft_engine::CommandError>, String> {
    progress(ImportStage::SchematicRead);
    let source = source.canonicalize().map_err(|error| format!("{}: {error}", source.display()))?;
    let folder = source.parent().ok_or("the KiCad schematic has no parent directory")?;
    let root = source.file_name().and_then(|name| name.to_str()).ok_or("the KiCad schematic filename is not UTF-8")?;
    let mut files = 0;
    let mut total = 0;
    let loaded = pcbcraft_engine::kicad_import::hierarchy::load(root, |file, remaining| {
        let path = folder.join(file).canonicalize().map_err(|error| error.to_string())?;
        if !path.starts_with(folder) || !path.is_file() {
            return Err("sheet source is outside the project directory or is not a regular file".into());
        }
        let mut bytes = Vec::new();
        open_sheet(folder, &path).and_then(|source| source.take(remaining as u64 + 1).read_to_end(&mut bytes)).map_err(|error| error.to_string())?;
        files += 1;
        total += bytes.len();
        String::from_utf8(bytes).map_err(|_| "sheet source is not UTF-8 text".to_owned())
    });
    let name = source.file_stem().map(|stem| stem.to_string_lossy()).unwrap_or_else(|| "Imported".into());
    let occurrences = match loaded {
        Ok(occurrences) => occurrences,
        Err(error) => return Ok(Err(error)),
    };
    progress(ImportStage::SchematicConvert { files, bytes: total, sheets: occurrences.len() });
    Ok(pcbcraft_engine::kicad_import::hierarchy::import_with_progress(&occurrences, &name, settings, &mut |step| progress(ImportStage::Work(step))))
}

/// Import a selected KiCad entry point into a new project. A project file supplies same-stem
/// companions and project settings. An explicit board path remains available to CLI and MCP.
pub fn import_project(source: &Path, board: Option<&Path>) -> Result<Imported, String> {
    import_project_with_schematic(source, board, None)
}

/// The desktop can supply a root schematic chosen when the same-stem companion was missing.
pub fn import_project_with_schematic(source: &Path, board: Option<&Path>, schematic: Option<&Path>) -> Result<Imported, String> {
    import_with_models(source, board, schematic, None)
}

/// Load a project or standalone board with optional local STEP embedding.
pub fn import_with_models(source: &Path, board: Option<&Path>, schematic: Option<&Path>, embed: Option<&ModelOptions>) -> Result<Imported, String> {
    import_with_progress(source, board, schematic, embed, &mut |_| {})
}

/// Only aggregate counts and catalog codes may reach shared diagnostics.
#[derive(Clone, Copy, Debug)]
pub enum ImportStage {
    Work(pcbcraft_engine::kicad_import::Progress),
    ProjectSettings,
    SchematicRead,
    SchematicConvert { files: usize, bytes: usize, sheets: usize },
    BoardRead,
    BoardConvert { bytes: usize },
    BoardDefaults,
    Refused { code: pcbcraft_engine::error_codes::ErrorCode, reason: &'static str },
}

fn refusal(error: &pcbcraft_engine::CommandError) -> ImportStage {
    // Only report fixed categories. Never pass through the path or the source record.
    let reason = match error {
        pcbcraft_engine::CommandError::InvalidParams(message) if message.starts_with("KiCad stackup ") => "stackup",
        pcbcraft_engine::CommandError::InvalidParams(message) if message.contains("board-only pad has an explicit net") => "board_only_net",
        pcbcraft_engine::CommandError::InvalidParams(message) if message.contains("per-layer via copper is unsupported") => "via_copper",
        pcbcraft_engine::CommandError::CapExceeded(message) if message.ends_with("sheet occurrences.") => "sheet_count",
        pcbcraft_engine::CommandError::CapExceeded(message) if message.ends_with("MiB of source text.") => "source_size",
        _ => "conversion",
    };
    ImportStage::Refused { code: error.code(), reason }
}

/// Report bounded stage transitions without exposing source paths or design contents.
pub fn import_with_progress(
    source: &Path,
    board: Option<&Path>,
    schematic: Option<&Path>,
    embed: Option<&ModelOptions>,
    progress: &mut dyn FnMut(ImportStage),
) -> Result<Imported, String> {
    if is_project_file(source) {
        use pcbcraft_engine::error_codes::ErrorCode;
        progress(ImportStage::ProjectSettings);
        let read = |error: std::io::Error| format!("{}: {error}", source.display());
        const MAX_PROJECT_BYTES: u64 = 4 << 20;
        let mut bytes = Vec::new();
        open_regular(source).map_err(read)?.take(MAX_PROJECT_BYTES + 1).read_to_end(&mut bytes).map_err(read)?;
        if bytes.len() as u64 > MAX_PROJECT_BYTES {
            progress(ImportStage::Refused { code: ErrorCode::CapExceeded, reason: "source_size" });
            return Err("KiCad project settings exceed 4 MiB".into());
        }
        let settings: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| {
            progress(ImportStage::Refused { code: ErrorCode::InvalidParams, reason: "settings_json" });
            format!("Invalid KiCad project settings: {error}")
        })?;
        if !settings.is_object() {
            progress(ImportStage::Refused { code: ErrorCode::InvalidParams, reason: "settings_shape" });
            return Err("KiCad project settings must be a JSON object".into());
        }
        let adjacent_schematic = source.with_extension("kicad_sch");
        let schematic = schematic.unwrap_or(&adjacent_schematic);
        let pcb = source.with_extension("kicad_pcb");
        let board = match board {
            Some(board) => Some(board),
            None => pcb.try_exists().map_err(read)?.then_some(pcb.as_path()),
        };
        let mut imported = import_paired(schematic, board, Some(&settings), embed, progress)?;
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
        let mut imported = load_board(source, embed, progress, |text, resolve, update| {
            pcbcraft_engine::kicad_import::board::import_standalone_with_progress(&name, text, resolve, update)
        })?;
        note_default_rules(&mut imported, source, None);
        return Ok(imported);
    }
    let mut imported = import_paired(source, board, None, embed, progress)?;
    if let Some(board) = board {
        note_default_rules(&mut imported, board, Some(source));
    }
    Ok(imported)
}

/// Report that a board imported without its project file has PCBcraft's default rules, since
/// DRC could otherwise pass spacing that the source's rules refuse.
///
/// The note names the project file next to `board` with the same name. It advises importing that
/// file only if this takes the same `board` and `schematic`, since a project file always brings
/// its own companions, by their lowercase extensions. A board chosen as `Main.KICAD_PCB` can
/// therefore be another file than the project's. The files are only looked up, never opened:
/// the choice of source stays with the user.
fn note_default_rules(imported: &mut Imported, board: &Path, schematic: Option<&Path>) {
    let project = board.with_extension("kicad_pro");
    let companion = board.with_extension("kicad_sch");
    let hint = match project.file_name().map(|name| name.to_string_lossy()) {
        Some(name) if project.is_file() => {
            let same =
                |chosen: &Path, taken: &Path| matches!((chosen.canonicalize(), taken.canonicalize()), (Ok(chosen), Ok(taken)) if chosen == taken);
            let same_board = same(board, &project.with_extension("kicad_pcb"));
            if same_board && companion.is_file() && schematic.is_none_or(|chosen| same(chosen, &companion)) {
                format!("; import \"{name}\" to use its rules")
            } else {
                format!("; \"{name}\" next to the board was not read")
            }
        }
        _ => String::new(),
    };
    imported
        .report
        .note(&format!("KiCad board rules and net classes not read without a .kicad_pro, so the board has PCBCraft's default rules{hint}"));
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
///
/// When the schematic is refused (`invalid_params`) and a board is supplied, the board is still
/// checked on its own ([`check_alone`](pcbcraft_engine::kicad_import::board::check_alone)) and
/// its problems follow the schematic's in the same error, led by the board path, so one attempt
/// names both (#1029). Any other schematic failure, such as a size limit, is returned alone.
fn import_paired(
    schematic: &Path,
    board: Option<&Path>,
    settings: Option<&serde_json::Value>,
    embed: Option<&ModelOptions>,
    progress: &mut dyn FnMut(ImportStage),
) -> Result<Imported, String> {
    let mut imported = match (convert_schematic(schematic, settings, progress)?.inspect_err(|error| progress(refusal(error))), board) {
        (Ok(imported), _) => imported,
        (Err(error @ pcbcraft_engine::CommandError::InvalidParams(_)), Some(board)) => {
            let checked = read_board(board).map(|text| pcbcraft_engine::kicad_import::board::check_alone(&text));
            let board_part = checked.map_or_else(|error| error, |section| format!("{}: {section}", board.display()));
            return Err(format!("{error}\n{board_part}"));
        }
        (Err(error), _) => return Err(error.to_string()),
    };
    let Some(board) = board else {
        if let Some(settings) = settings {
            progress(ImportStage::BoardDefaults);
            pcbcraft_engine::kicad_import::project_settings::apply_board_defaults(&mut imported, settings)
                .inspect_err(|error| progress(refusal(error)))
                .map_err(|error| error.to_string())?;
        }
        return Ok(imported);
    };
    load_board(board, embed, progress, |text, resolve, update| {
        pcbcraft_engine::kicad_import::board::import_with_progress(imported, text, settings, resolve, update)
    })
}

/// Read one bounded board source and resolve model paths relative to that source.
fn load_board(
    board: &Path,
    embed: Option<&ModelOptions>,
    progress: &mut dyn FnMut(ImportStage),
    convert: impl FnOnce(
        &str,
        &mut dyn FnMut(&str) -> Option<pcbcraft_engine::kicad_import::board::ModelFile>,
        &mut dyn FnMut(pcbcraft_engine::kicad_import::Progress),
    ) -> Result<Imported, pcbcraft_engine::CommandError>,
) -> Result<Imported, String> {
    progress(ImportStage::BoardRead);
    let text = read_board(board)?;
    progress(ImportStage::BoardConvert { bytes: text.len() });
    let mut models = model_refs::ModelFiles::new(board);
    let mut imported = convert(&text, &mut |path| models.lookup(path, embed), &mut |step| progress(ImportStage::Work(step)))
        .inspect_err(|error| progress(refusal(error)))
        .map_err(|error| format!("{}: {error}", board.display()))?;
    models.attach(&mut imported.project);
    Ok(imported)
}

/// Opens a child sheet for reading by its resolved path, which the caller checked to lie in
/// `folder`. On Unix the check and the read can't come apart: every entry from the folder down
/// is opened as itself, never through a link, and the opened file must be regular, so a sheet
/// or a folder replaced by a link after the check is refused instead of being read from
/// outside the folder. The open doesn't wait for a pipe. On Linux the folders need search
/// permission only; other Unix systems also need permission to list them. Elsewhere the
/// resolved path is opened as it is.
fn open_sheet(folder: &Path, resolved: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags};
        let outside =
            || std::io::Error::new(std::io::ErrorKind::InvalidInput, "sheet source is outside the project directory or is not a regular file");
        let inside = resolved.strip_prefix(folder).map_err(|_| outside())?;
        // Where the platform has a search-only handle, a folder the process may enter but not
        // list still leads to its sheets, as it does for an open by path.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let folder_entry = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let folder_entry = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let sheet_entry = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let mut at = rustix::fs::open(folder, folder_entry, Mode::empty())?;
        let mut names = inside.components().peekable();
        while let Some(name) = names.next() {
            let flags = if names.peek().is_some() { folder_entry } else { sheet_entry };
            at = rustix::fs::openat(&at, name.as_os_str(), flags, Mode::empty())?;
        }
        let file = File::from(at);
        if file.metadata()?.is_file() { Ok(file) } else { Err(outside()) }
    }
    #[cfg(not(unix))]
    {
        let _ = folder;
        File::open(resolved)
    }
}

/// Opens KiCad project settings or a board for reading. Only a regular file is read: a folder,
/// pipe or device is refused with `not a regular file`, because reading one could wait without
/// end and hold up the session that asked for the import. A symbolic link to a regular file is
/// followed. On Unix the open doesn't wait for a pipe's writer and the check is made on the
/// opened file, so a file replaced after a check is refused too.
fn open_regular(path: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags};
        File::from(rustix::fs::open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())?)
    };
    #[cfg(not(unix))]
    let file = File::open(path)?;
    if file.metadata()?.is_file() { Ok(file) } else { Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a regular file")) }
}

/// A diagnostic-only board check never looks up model files.
fn read_board(board: &Path) -> Result<String, String> {
    use pcbcraft_engine::kicad_import::board::MAX_TEXT_BYTES;
    let read = |error: std::io::Error| format!("{}: {error}", board.display());
    let mut text = String::new();
    open_regular(board).map_err(read)?.take(MAX_TEXT_BYTES as u64 + 1).read_to_string(&mut text).map_err(read)?;
    Ok(text)
}

/// Read the KiCad symbol library at `path` for import, as an index of its symbols that converts
/// each only when asked for, and return it with the path that names the library: a `.kicad_sym`
/// file, or a `.kicad_symdir` folder, which a file inside it also stands for.
///
/// An unpacked library reads its regular `.kicad_sym` files only, in name order; symlinks and
/// other entries are skipped, and an entry whose type can't be read, or a symbol file whose name isn't UTF-8,
/// refuses the library. It may hold at most
/// [`MAX_FILES`](pcbcraft_engine::library::sources::MAX_FILES) of them, and the file, or the
/// folder's files together, at most
/// [`MAX_BYTES`](pcbcraft_engine::kicad_import::symbol_library::import::MAX_BYTES). A file that
/// can't be opened or isn't UTF-8, or a library over either limit, refuses the whole library;
/// a file that isn't a valid symbol file refuses only its own symbol. A packed library must be
/// a regular file: a link, folder, pipe or device is refused before it is opened. Every file
/// is opened without following a link and without waiting ([`open_symbol_file`]) and read only
/// when the opened file is regular, so one replaced by a link or pipe after it was checked is
/// refused too. Nothing is written or locked. Call from a worker.
pub fn load_symbol_library(
    path: &Path,
) -> Result<(pcbcraft_engine::kicad_import::symbol_library::import::KicadSymbolLibrary, std::path::PathBuf), String> {
    use pcbcraft_engine::{
        kicad_import::symbol_library::import::{KicadSymbolLibrary, MAX_BYTES},
        library::sources::MAX_FILES,
    };
    let inside = path.parent().filter(|parent| parent.extension().is_some_and(|extension| extension == "kicad_symdir") && path.is_file());
    let root = inside.unwrap_or(path);
    let too_large = || format!("{}: a KiCad symbol library may hold at most {} MiB", root.display(), MAX_BYTES >> 20);
    let read = |file: &Path, remaining: usize| -> Result<String, String> {
        let mut bytes = Vec::new();
        let source = open_symbol_file(file).map_err(|error| format!("{}: {error}", file.display()))?;
        if !source.metadata().map_err(|error| format!("{}: {error}", file.display()))?.is_file() {
            return Err(format!("{}: a KiCad symbol library file must be a regular file", file.display()));
        }
        source.take(remaining as u64 + 1).read_to_end(&mut bytes).map_err(|error| format!("{}: {error}", file.display()))?;
        if bytes.len() > remaining {
            return Err(too_large());
        }
        String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8 text", file.display()))
    };
    let source = if root.extension().is_some_and(|extension| extension == "kicad_symdir") {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(root).map_err(|error| format!("{}: {error}", root.display()))? {
            let entry = entry.map_err(|error| format!("{}: {error}", root.display()))?;
            let regular = entry.file_type().map_err(|error| format!("{}: {error}", entry.path().display()))?.is_file();
            let file = entry.path();
            if regular && file.extension().is_some_and(|extension| extension == "kicad_sym") {
                let name = entry.file_name().into_string().map_err(|_| format!("{}: the file name is not UTF-8", file.display()))?;
                if names.len() == MAX_FILES {
                    return Err(format!("{}: a KiCad symbol library folder may hold at most {MAX_FILES} symbol files", root.display()));
                }
                names.push(name);
            }
        }
        names.sort();
        let mut files = Vec::with_capacity(names.len());
        let mut remaining = MAX_BYTES;
        for file in names {
            let text = read(&root.join(&file), remaining)?;
            remaining -= text.len();
            files.push((file, text));
        }
        KicadSymbolLibrary::unpacked(files)?
    } else {
        // Like a native folder, only a regular file is read: opening a pipe or device could wait
        // forever and hold the app's only library read.
        if !std::fs::symlink_metadata(root).map_err(|error| format!("{}: {error}", root.display()))?.is_file() {
            return Err(format!("{}: a KiCad symbol library must be a regular file", root.display()));
        }
        KicadSymbolLibrary::packed(read(root, MAX_BYTES)?)?
    };
    Ok((source, root.to_path_buf()))
}

/// List the KiCad symbol libraries directly in `folder`, by name: its regular `.kicad_sym` files
/// and its `.kicad_symdir` folders. Symlinks and everything else are skipped, and nothing is
/// opened. Refuses a folder that can't be read, that holds none, or that holds more than
/// [`MAX_FILES`](pcbcraft_engine::library::sources::MAX_FILES). Call from a worker.
pub fn symbol_libraries(folder: &Path) -> Result<Vec<std::path::PathBuf>, String> {
    use pcbcraft_engine::library::sources::MAX_FILES;
    let failed = |error: std::io::Error| format!("{}: {error}", folder.display());
    let mut libraries = Vec::new();
    for entry in std::fs::read_dir(folder).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let path = entry.path();
        let Some(extension) = path.extension() else { continue };
        let kind = entry.file_type().map_err(failed)?;
        if (extension == "kicad_sym" && kind.is_file()) || (extension == "kicad_symdir" && kind.is_dir()) {
            if libraries.len() == MAX_FILES {
                return Err(format!("{}: a folder may hold at most {MAX_FILES} KiCad symbol libraries", folder.display()));
            }
            libraries.push(path);
        }
    }
    if libraries.is_empty() {
        return Err(format!("{}: no KiCad symbol libraries (.kicad_sym or .kicad_symdir) in this folder", folder.display()));
    }
    libraries.sort_by_cached_key(|path| (path.file_name().unwrap_or_default().to_string_lossy().to_lowercase(), path.clone()));
    Ok(libraries)
}

/// Opens a KiCad symbol library file read-only as the entry itself: a symbolic link isn't
/// followed (Unix `O_NOFOLLOW`; on Windows the reparse point is opened), so the caller's
/// regular-file check on the opened file refuses it, and on Unix a pipe or device doesn't make
/// the open wait.
fn open_symbol_file(path: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags};
        rustix::fs::open(path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())
            .map(File::from)
            .map_err(std::io::Error::from)
    }
    #[cfg(not(unix))]
    {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_FLAG_OPEN_REPARSE_POINT
            options.custom_flags(0x00200000);
        }
        options.open(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::persistence::{decode_packed, encode_documents, encode_packed};
    use sha2::{Digest, Sha256};

    /// A folder lists its libraries by name and nothing else in it; one without any is refused.
    #[test]
    fn symbol_libraries_lists_files_and_library_folders_by_name() {
        let dir = tempfile::tempdir().unwrap();
        assert!(symbol_libraries(dir.path()).unwrap_err().contains("no KiCad symbol libraries"));
        for file in ["beta.kicad_sym", "Alpha.kicad_sym", "notes.txt", "sym-lib-table"] {
            std::fs::write(dir.path().join(file), "").unwrap();
        }
        for folder in ["gamma.kicad_symdir", "other", "folder.kicad_sym"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        std::fs::write(dir.path().join("other").join("deep.kicad_sym"), "").unwrap();
        let names: Vec<_> = symbol_libraries(dir.path()).unwrap().iter().map(|path| path.file_name().unwrap().to_str().unwrap().to_owned()).collect();
        assert_eq!(names, ["Alpha.kicad_sym", "beta.kicad_sym", "gamma.kicad_symdir"]);
        assert!(symbol_libraries(&dir.path().join("gone")).is_err());
    }

    #[test]
    fn import_progress_reports_stackup_failure_without_paths_or_input_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private-board.kicad_pcb");
        let board = r#"(kicad_pcb (version 20260206) (setup (stackup
            (layer "dielectric private-name" (thickness 0.1) (thickness 0.2)))))"#;
        std::fs::write(&path, board).unwrap();
        let mut events = Vec::new();
        let result = import_with_progress(&path, None, None, None, &mut |event| events.push(event));
        assert!(result.err().unwrap().contains("private-name"));
        assert!(
            matches!(events[..], [ImportStage::BoardRead, ImportStage::BoardConvert {bytes}, ImportStage::Refused { reason: "stackup", .. }] if bytes == board.len())
        );
        assert!(!format!("{events:?}").contains("private"));
    }

    #[test]
    fn import_progress_distinguishes_bad_settings_from_a_missing_source() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private.kicad_pro");
        let mut events = Vec::new();
        for input in [None, Some("not JSON"), Some("[]")] {
            if let Some(text) = input {
                std::fs::write(&path, text).unwrap();
            }
            events.clear();
            assert!(import_with_progress(&path, None, None, None, &mut |event| events.push(event)).is_err());
            assert!(matches!(events[0], ImportStage::ProjectSettings));
            match input {
                None => assert_eq!(events.len(), 1),
                Some("[]") => assert!(matches!(events[1], ImportStage::Refused { reason: "settings_shape", .. })),
                _ => assert!(matches!(events[1], ImportStage::Refused { reason: "settings_json", .. })),
            }
        }
    }

    /// Selecting the project supplies electrical variables before validation; selecting an
    /// isolated schematic cannot guess them. Neither path modifies the source files.
    #[test]
    fn project_variables_are_available_before_schematic_validation() {
        let source = tempfile::tempdir().unwrap();
        let schematic = source.path().join("Variables.kicad_sch");
        let project_file = source.path().join("Variables.kicad_pro");
        let text = r#"(kicad_sch (version 20231120) (paper "A4") (lib_symbols)
            (uuid "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee")
            (label "${SIGNAL}" (at 10 10 0))
            (sheet_instances (path "/" (page "1"))))"#;
        let settings = r#"{"text_variables":{"SIGNAL":"~{RESET}"}}"#;
        std::fs::write(&schematic, text).unwrap();
        std::fs::write(&project_file, settings).unwrap();
        assert!(import_schematic(&schematic).unwrap_err().contains("declared project text variable"));
        let imported = import_project(&project_file, None).unwrap();
        assert_eq!(imported.project.net_labels()[0].name, "${SIGNAL}");
        assert_eq!(imported.project.resolved_net_name("${SIGNAL}"), "~{RESET}");
        assert_eq!(std::fs::read_to_string(schematic).unwrap(), text);
        assert_eq!(std::fs::read_to_string(project_file).unwrap(), settings);
    }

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
        use pcbcraft_engine::kicad_import::Progress;
        let mut work = Vec::new();
        let imported = import_with_progress(&schematic, Some(&board), None, None, &mut |event| {
            if let ImportStage::Work(step) = event {
                work.push(step);
            }
        })
        .unwrap();
        assert!(
            work.windows(4)
                .any(|steps| steps == [Progress::Models(0, 3), Progress::Models(1, 3), Progress::Models(2, 3), Progress::Footprints(0, 1)]),
            "{work:?}"
        );
        assert!(imported.report.notes().any(|(note, count)| note.contains("references retained without resolving model files") && count == 1));

        let root = folder.join("saved");
        crate::save(&root, None, &encode_documents(imported.project.clone()).unwrap(), &mut |_| Ok(())).unwrap();
        std::fs::write(root.join("body.step"), model_bytes).unwrap();
        assert!(!root.join("project.pc").exists());
        assert_eq!(crate::open(&root.join("project.pc")).unwrap().placed_models().len(), 1);
        let archive = encode_packed(imported.project).unwrap();
        source.close().unwrap();
        let project = decode_packed(&archive).unwrap().project;
        assert_eq!(encode_packed(project.clone()).unwrap(), archive);
        let documents = encode_documents(project).unwrap();
        let definition = documents
            .values()
            .filter_map(|bytes| serde_json::from_slice::<serde_json::Value>(bytes).ok())
            .find(|record| record["format"] == "pcbcraft-footprint/22")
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

    /// Review of #896: identical schematic, board and model path with different local STEP
    /// bytes give a different footprint library pin; identical bytes give identical archives.
    #[test]
    fn changed_local_model_bytes_change_the_footprint_pin() {
        let import = |model_bytes: &[u8]| {
            let source = tempfile::tempdir().unwrap();
            let folder = source.path();
            std::fs::write(folder.join("body.step"), model_bytes).unwrap();
            std::fs::write(
                folder.join("Board.kicad_sch"),
                r#"(kicad_sch (version 20231120) (paper "A4") (lib_symbols)
                   (uuid "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee") (sheet_instances (path "/" (page "1"))))"#,
            )
            .unwrap();
            std::fs::write(
                folder.join("Board.kicad_pcb"),
                r#"(kicad_pcb (version 20260206)
                   (footprint "Original:Model" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
                     (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
                     (model "body.step" (offset (xyz 0 0 0)) (scale (xyz 1 1 1)) (rotate (xyz 0 0 0)))))"#,
            )
            .unwrap();
            let project = import_project(&folder.join("Board.kicad_sch"), Some(&folder.join("Board.kicad_pcb"))).unwrap().project;
            let archive = encode_packed(project.clone()).unwrap();
            let pin = encode_documents(project)
                .unwrap()
                .values()
                .filter_map(|bytes| serde_json::from_slice::<serde_json::Value>(bytes).ok())
                .find(|record| record["format"] == "pcbcraft-footprint/22")
                .map(|definition| definition["library"].clone())
                .unwrap();
            (pin, archive)
        };
        let (pin, archive) = import(b"ISO-10303-21; first model bytes");
        assert_eq!((pin.clone(), archive), import(b"ISO-10303-21; first model bytes"));
        assert_ne!(pin, import(b"ISO-10303-21; second model bytes").0);
    }

    /// The issue #875 demo: every random-ID source a paired import reaches.
    const DEMO_SCHEMATIC: &str = r#"(kicad_sch
  (version 20231120)
  (generator "handwritten")
  (generator_version "8.0")
  (uuid "11111111-1111-4111-8111-000000000001")
  (paper "A4")
  (lib_symbols
    (symbol "MWE:Conn2"
      (property "Reference" "J")
      (property "Value" "Conn2")
      (symbol "Conn2_0_1"
        (rectangle (start -2.54 -3.81) (end 0 3.81)))
      (symbol "Conn2_1_1"
        (pin passive line (at -3.81 2.54 0) (length 1.27) (name "1") (number "1"))
        (pin passive line (at -3.81 -2.54 0) (length 1.27) (name "2") (number "2"))))
    (symbol "MWE:R"
      (property "Reference" "R")
      (property "Value" "R")
      (symbol "R_0_1"
        (rectangle (start -2.54 -1.27) (end 2.54 1.27)))
      (symbol "R_1_1"
        (pin passive line (at -3.81 0 0) (length 1.27) (name "1") (number "1"))
        (pin passive line (at 3.81 0 180) (length 1.27) (name "2") (number "2"))))
    (symbol "MWE:LED"
      (property "Reference" "D")
      (property "Value" "LED")
      (symbol "LED_0_1"
        (rectangle (start -2.54 -1.27) (end 2.54 1.27)))
      (symbol "LED_1_1"
        (pin passive line (at -3.81 0 0) (length 1.27) (name "A") (number "1"))
        (pin passive line (at 3.81 0 180) (length 1.27) (name "K") (number "2")))))
  (symbol
    (lib_id "MWE:Conn2")
    (at 25.4 38.1 0)
    (unit 1)
    (uuid "11111111-1111-4111-8111-000000000101")
    (property "Reference" "J1")
    (property "Value" "HDR_2P")
    (property "Footprint" "MWE:HDR_2P"))
  (symbol
    (lib_id "MWE:R")
    (at 25.4 25.4 0)
    (unit 1)
    (uuid "11111111-1111-4111-8111-000000000102")
    (property "Reference" "R1")
    (property "Value" "1k")
    (property "Footprint" "MWE:SMD_2P"))
  (symbol
    (lib_id "MWE:LED")
    (at 40.64 25.4 0)
    (unit 1)
    (uuid "11111111-1111-4111-8111-000000000103")
    (property "Reference" "D1")
    (property "Value" "RED")
    (property "Footprint" "MWE:SMD_2P"))
  (wire (pts (xy 21.59 35.56) (xy 15.24 35.56) (xy 15.24 25.4) (xy 21.59 25.4))
    (uuid "11111111-1111-4111-8111-000000000201"))
  (wire (pts (xy 29.21 25.4) (xy 36.83 25.4))
    (uuid "11111111-1111-4111-8111-000000000202"))
  (wire (pts (xy 44.45 25.4) (xy 44.45 40.64) (xy 21.59 40.64))
    (uuid "11111111-1111-4111-8111-000000000203"))
  (label "VCC" (at 15.24 25.4 0)
    (uuid "11111111-1111-4111-8111-000000000301"))
  (label "LED_A" (at 33.02 25.4 0)
    (uuid "11111111-1111-4111-8111-000000000302"))
  (label "GND" (at 44.45 40.64 0)
    (uuid "11111111-1111-4111-8111-000000000303"))
  (sheet_instances
    (path "/" (page "1"))))"#;
    const DEMO_BOARD: &str = r#"(kicad_pcb
  (version 20240108)
  (generator "handwritten")
  (generator_version "8.0")
  (layers
    (0 "F.Cu" signal)
    (31 "B.Cu" signal))
  (net 0 "")
  (net 1 "VCC")
  (net 2 "LED_A")
  (net 3 "GND")
  (gr_rect (start 0 0) (end 30 20) (stroke (width 0.1) (type default)) (layer "Edge.Cuts")
    (uuid "22222222-2222-4222-8222-000000000010"))
  (footprint "MWE:HDR_2P" (layer "F.Cu") (at 5 10)
    (uuid "22222222-2222-4222-8222-000000000101")
    (property "Reference" "J1")
    (pad "1" thru_hole rect (at 0 -2) (size 1.6 1.6) (drill 0.8) (layers "*.Cu" "*.Mask") (net 1 "VCC")
      (uuid "22222222-2222-4222-8222-000000000111"))
    (pad "2" thru_hole circle (at 0 2) (size 1.6 1.6) (drill 0.8) (layers "*.Cu" "*.Mask") (net 3 "GND")
      (uuid "22222222-2222-4222-8222-000000000112")))
  (footprint "MWE:SMD_2P" (layer "F.Cu") (at 15 8)
    (uuid "22222222-2222-4222-8222-000000000102")
    (property "Reference" "R1")
    (pad "1" smd rect (at -2 0) (size 1.0 1.2) (layers "F.Cu" "F.Mask" "F.Paste") (net 1 "VCC")
      (uuid "22222222-2222-4222-8222-000000000121"))
    (pad "2" smd rect (at 2 0) (size 1.0 1.2) (layers "F.Cu" "F.Mask" "F.Paste") (net 2 "LED_A")
      (uuid "22222222-2222-4222-8222-000000000122")))
  (footprint "MWE:SMD_2P" (layer "F.Cu") (at 25 10)
    (uuid "22222222-2222-4222-8222-000000000103")
    (property "Reference" "D1")
    (pad "1" smd rect (at -2 0) (size 1.0 1.2) (layers "F.Cu" "F.Mask" "F.Paste") (net 2 "LED_A")
      (uuid "22222222-2222-4222-8222-000000000131"))
    (pad "2" smd rect (at 2 0) (size 1.0 1.2) (layers "F.Cu" "F.Mask" "F.Paste") (net 3 "GND")
      (uuid "22222222-2222-4222-8222-000000000132")))
  (segment (start 5 8) (end 13 8) (width 0.25) (layer "F.Cu") (net 1)
    (uuid "22222222-2222-4222-8222-000000000201"))
  (segment (start 17 8) (end 20 8) (width 0.25) (layer "F.Cu") (net 2)
    (uuid "22222222-2222-4222-8222-000000000202"))
  (via (at 20 8) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2)
    (uuid "22222222-2222-4222-8222-000000000203"))
  (segment (start 20 8) (end 23 10) (width 0.25) (layer "B.Cu") (net 2)
    (uuid "22222222-2222-4222-8222-000000000204"))
  (segment (start 5 12) (end 27 12) (width 0.25) (layer "F.Cu") (net 3)
    (uuid "22222222-2222-4222-8222-000000000205"))
  (segment (start 27 12) (end 27 10) (width 0.25) (layer "F.Cu") (net 3)
    (uuid "22222222-2222-4222-8222-000000000206"))
  (zone (net 3) (net_name "GND") (layer "F.Cu")
    (uuid "22222222-2222-4222-8222-000000000301")
    (connect_pads (clearance 0.2))
    (min_thickness 0.2)
    (fill yes (thermal_gap 0.3) (thermal_bridge_width 0.3))
    (polygon (pts (xy 2 13) (xy 28 13) (xy 28 18) (xy 2 18) (xy 2 13)))))"#;

    /// A root schematic refused for its diagonal bus, with nothing else in it.
    const DIAGONAL_BUS_SCHEMATIC: &str = r#"(kicad_sch (version 20231120) (paper "A4") (lib_symbols)
       (uuid "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee") (bus (pts (xy 0 20) (xy 5 25)))
       (sheet_instances (path "/" (page "1"))))"#;
    /// A board with a mounting hole's offset drill and a via to a layer it doesn't have.
    const TWO_PROBLEM_BOARD: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../kicad/tests/fixtures/board-text-two-problems.kicad_pcb"));

    /// The board's own problems, which need no schematic part, are named in the same refusal as
    /// the schematic's, whether the board is given alongside or found next to a `.kicad_pro`
    /// (#1029). Checks that need the schematic's parts are named as waiting.
    #[test]
    fn schematic_and_board_problems_are_refused_together() {
        let source = tempfile::tempdir().unwrap();
        let folder = source.path();
        std::fs::write(folder.join("Board.kicad_sch"), DIAGONAL_BUS_SCHEMATIC).unwrap();
        std::fs::write(folder.join("Board.kicad_pcb"), TWO_PROBLEM_BOARD).unwrap();
        std::fs::write(folder.join("Board.kicad_pro"), "{}").unwrap();
        let alongside = import_project(&folder.join("Board.kicad_sch"), Some(&folder.join("Board.kicad_pcb"))).err().unwrap();
        let project = import_project(&folder.join("Board.kicad_pro"), None).err().unwrap();
        for message in [alongside, project] {
            let schematic = message.find("This KiCad schematic can't be imported exactly:").expect(&message);
            let board = message.find("Board.kicad_pcb: This KiCad board can't be imported exactly:").expect(&message);
            assert!(schematic < board, "{message}");
            assert!(message[schematic..board].contains("\n- a bus from (0.00 mm, 20.00 mm) to (5.00 mm, 25.00 mm) is diagonal"), "{message}");
            let board_part = &message[board..];
            assert!(
                board_part
                    .lines()
                    .any(|line| line.starts_with("- KiCad footprint H1: pad") && line.ends_with("offset non-plated drills are unsupported")),
                "{message}"
            );
            assert!(
                board_part.lines().any(|line| line.starts_with("- KiCad routing record 1") && line.ends_with("via must span F.Cu to B.Cu")),
                "{message}"
            );
            assert!(
                board_part.lines().any(|line| line.starts_with("Checked once these are fixed:") && line.contains("connections between the board and the schematic")),
                "{message}"
            );
        }
    }

    /// A board imported without its project file reports that it has default rules, whether it is
    /// chosen alone or beside a schematic. A chosen project file, or a schematic without a board,
    /// adds no such note. The note advises importing the project file next to the board only when
    /// that takes the same board and schematic. A project file takes the board with a lowercase
    /// extension, so one chosen as `Main.KICAD_PCB` gets no such advice where that is another file.
    #[test]
    fn a_board_without_its_project_file_reports_the_default_rules() {
        const NOTE: &str = "KiCad board rules and net classes not read without a .kicad_pro, so the board has PCBCraft's default rules";
        let source = tempfile::tempdir().unwrap();
        let folder = source.path();
        let file = |name: &str| folder.join(name);
        let write = |name: &str, text: &str| std::fs::write(file(name), text).unwrap();
        let schematic = r#"(kicad_sch (version 20231120) (paper "A4") (lib_symbols)
        (uuid "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee") (sheet_instances (path "/" (page "1"))))"#;
        let board = r#"(kicad_pcb (version 20241229) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)))"#;
        let settings = r#"{"net_settings": {"classes": [{"name": "Default", "clearance": 0.5}]}}"#;
        let import = |source: &str, board: Option<&str>| {
            let imported = import_project(&file(source), board.map(file).as_deref()).unwrap();
            let project = &imported.project;
            let clearance =
                project.board_target().and_then(|target| project.board_view(target)).map(|board| board.effective_rules().values.clearance_nm);
            let notes: Vec<_> =
                imported.report.notes().map(|(note, _)| note).filter(|note| note.starts_with("KiCad board rules")).map(str::to_owned).collect();
            (notes, clearance)
        };
        let default = Some(pcbcraft_engine::board::rules::Values::default().clearance_nm);
        let noted = |hint: &str| (vec![format!("{NOTE}{hint}")], default);

        write("Main.kicad_pcb", board);
        write("Other.kicad_sch", schematic);
        assert_eq!(import("Main.kicad_pcb", None), noted(""));
        assert_eq!(import("Other.kicad_sch", Some("Main.kicad_pcb")), noted(""));
        assert_eq!(import("Other.kicad_sch", None), (vec![], None));

        // Without its own schematic, the project file can't be imported.
        write("Main.kicad_pro", settings);
        let unread = noted("; \"Main.kicad_pro\" next to the board was not read");
        assert_eq!(import("Main.kicad_pcb", None), unread);
        assert_eq!(import("Other.kicad_sch", Some("Main.kicad_pcb")), unread);

        // With it, the project file brings the same files, unless another schematic was chosen.
        write("Main.kicad_sch", schematic);
        let advice = noted("; import \"Main.kicad_pro\" to use its rules");
        assert_eq!(import("Main.kicad_pcb", None), advice);
        assert_eq!(import("Main.kicad_sch", Some("Main.kicad_pcb")), advice);
        assert_eq!(import("./Main.kicad_sch", Some("Main.kicad_pcb")), advice);
        assert_eq!(import("Other.kicad_sch", Some("Main.kicad_pcb")), unread);

        // A project file beside the schematic would bring another board than the chosen one.
        write("Routed.kicad_pcb", board);
        assert_eq!(import("Main.kicad_sch", Some("Routed.kicad_pcb")), noted(""));
        assert_eq!(import("Main.kicad_pro", None), (vec![], Some(500_000)));

        // Where names differ by case, the project file doesn't take a board chosen with an
        // uppercase extension: it finds no board, or another one.
        std::fs::create_dir(file("case")).unwrap();
        write("case/Main.KICAD_PCB", board);
        write("case/Main.kicad_pro", settings);
        write("case/Main.kicad_sch", schematic);
        if file("case/Main.kicad_pcb").exists() {
            return; // The file system ignores case, so both names are the same board.
        }
        for other_board in [false, true] {
            if other_board {
                write("case/Main.kicad_pcb", board);
            }
            assert_eq!(import("case/Main.KICAD_PCB", None), unread, "other board: {other_board}");
            assert_eq!(import("case/Main.kicad_sch", Some("case/Main.KICAD_PCB")), unread, "other board: {other_board}");
        }
        assert_eq!(import("case/Main.kicad_pcb", None), advice);
    }

    /// A board that matches its schematic's parts isn't refused for them while the schematic is
    /// refused: footprints owned by parts, their nets, routing and zones raise nothing, and the
    /// refusal says the board has nothing of its own to fix (#1029).
    #[test]
    fn a_sound_board_beside_a_refused_schematic_adds_no_reasons() {
        let source = tempfile::tempdir().unwrap();
        let schematic = source.path().join("demo.kicad_sch");
        let board = source.path().join("demo.kicad_pcb");
        std::fs::write(&schematic, DIAGONAL_BUS_SCHEMATIC).unwrap();
        std::fs::write(&board, DEMO_BOARD).unwrap();
        let message = import_project(&schematic, Some(&board)).err().unwrap();
        assert!(message.contains("\n- a bus from (0.00 mm, 20.00 mm) to (5.00 mm, 25.00 mm) is diagonal"), "{message}");
        assert!(message.ends_with(&format!("demo.kicad_pcb: {}", pcbcraft_engine::kicad_import::board::CHECKED_ALONE)), "{message}");
    }

    /// Every regular file under `root`, by `/`-separated relative path.
    fn tree(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(folder) = pending.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    let relative = path.strip_prefix(root).unwrap().components().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>();
                    files.insert(relative.join("/"), std::fs::read(&path).unwrap());
                }
            }
        }
        files
    }

    /// Two imports of the same KiCad schematic and board into fresh folders write the same
    /// folder names, file names and bytes.
    #[test]
    fn reimporting_the_same_kicad_sources_writes_identical_trees() {
        let source = tempfile::tempdir().unwrap();
        let schematic = source.path().join("demo.kicad_sch");
        let board = source.path().join("demo.kicad_pcb");
        std::fs::write(&schematic, DEMO_SCHEMATIC).unwrap();
        std::fs::write(&board, DEMO_BOARD).unwrap();
        let output = tempfile::tempdir().unwrap();
        let trees = ["out1", "out2"].map(|name| {
            let destination = output.path().join(name);
            let imported = import_project(&schematic, Some(&board)).unwrap();
            crate::conversion::create(imported.project, &destination, crate::conversion::encoding_for(&destination)).unwrap();
            tree(&destination)
        });
        assert!(trees[0].keys().any(|path| path.starts_with("boards/")));
        assert_eq!(trees[0].keys().collect::<Vec<_>>(), trees[1].keys().collect::<Vec<_>>());
        for (path, bytes) in &trees[0] {
            assert!(trees[1][path] == *bytes, "{path} differs between identical imports");
        }
    }

    /// A pipe chosen as the project settings or as a board is refused at once and never read:
    /// reading it would wait for a writer and hold up the session that asked for the import.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_pipe_as_project_settings_or_board_is_refused_without_waiting() {
        use rustix::fs::{CWD, Mode, mkfifoat};
        let dir = tempfile::tempdir().unwrap();
        for name in ["Piped.kicad_pro", "Piped.kicad_pcb"] {
            let pipe = dir.path().join(name);
            mkfifoat(CWD, &pipe, Mode::RUSR | Mode::WUSR).unwrap();
            let (send, receive) = std::sync::mpsc::channel();
            let source = pipe.clone();
            std::thread::spawn(move || send.send(import_project(&source, None).map(|_| ())));
            let outcome = receive.recv_timeout(std::time::Duration::from_secs(10));
            assert!(outcome.is_ok(), "{name}: the import waited on a pipe");
            assert_eq!(outcome.unwrap().unwrap_err(), format!("{}: not a regular file", pipe.display()));
        }
    }

    /// A child sheet, or a folder on the way to it, that is replaced by a link after its path was
    /// checked is not read through the link: the read stays inside the schematic's folder.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_sheet_replaced_by_a_link_after_the_check_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let (folder, outside) = (dir.join("design"), dir.join("outside"));
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        for sheet in [folder.join("top.kicad_sch"), folder.join("sub").join("child.kicad_sch")] {
            std::fs::write(&sheet, "inside").unwrap();
            let mut text = String::new();
            open_sheet(&folder, &sheet).unwrap().read_to_string(&mut text).unwrap();
            assert_eq!(text, "inside");
        }
        std::fs::write(outside.join("child.kicad_sch"), "outside").unwrap();

        std::fs::rename(folder.join("sub"), folder.join("moved")).unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("sub")).unwrap();
        assert!(open_sheet(&folder, &folder.join("sub").join("child.kicad_sch")).is_err(), "a linked folder was followed");

        std::fs::remove_file(folder.join("top.kicad_sch")).unwrap();
        std::os::unix::fs::symlink(outside.join("child.kicad_sch"), folder.join("top.kicad_sch")).unwrap();
        assert!(open_sheet(&folder, &folder.join("top.kicad_sch")).is_err(), "a linked sheet was followed");
        assert!(open_sheet(&folder, &outside.join("child.kicad_sch")).is_err(), "a path outside the folder was opened");
    }

    /// A sheet in folders the process may enter but not list still opens, as it did when sheets
    /// were opened by path.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_sheet_in_search_only_folders_still_opens() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap().join("design");
        let sheet = folder.join("sub").join("child.kicad_sch");
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(&sheet, "inside").unwrap();
        let folders = [folder.join("sub"), folder.clone()];
        for path in &folders {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o111)).unwrap();
        }
        let opened = open_sheet(&folder, &sheet).map(|_| ()).map_err(|error| error.kind());
        for path in folders.iter().rev() {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(opened, Ok(()));
    }

    /// A packed library that isn't a regular file is refused before it is opened.
    #[test]
    fn a_packed_symbol_library_must_be_a_regular_file() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("Not a file.kicad_sym");
        std::fs::create_dir(&folder).unwrap();
        let error = load_symbol_library(&folder).unwrap_err();
        assert!(error.ends_with("a KiCad symbol library must be a regular file"), "{error}");
    }

    /// Reopening must reject a same-size replacement without losing the link.
    #[test]
    fn stock_links_verify_before_rendering_and_never_enter_the_archive() {
        let temp = tempfile::tempdir().unwrap();
        let stock = temp.path().join("private-stock-root");
        std::fs::create_dir(&stock).unwrap();
        let bytes = include_bytes!("../../geometry/tests/fixtures/step/box.step");
        let model = stock.join("body 1.step");
        std::fs::write(&model, bytes).unwrap();
        let board = temp.path().join("Board.kicad_pcb");
        std::fs::write(
            &board,
            r#"(kicad_pcb (version 20260206)
          (footprint "Test:Model" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
            (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
            (model "${KICAD10_3DMODEL_DIR}/body 1.step") (model "${KICAD10_3DMODEL_DIR}/missing.step")))"#,
        )
        .unwrap();
        let options = ModelOptions { embed: false, directories: vec![stock.clone()] };
        let imported = import_with_models(&board, None, None, Some(&options)).unwrap();
        assert!(imported.report.notes().any(|(note, n)| note.contains("resolved through a KiCad") && n == 1));
        assert!(imported.report.notes().any(|(note, n)| note.contains("without resolving") && n == 1));
        let placed = imported.project.placed_models();
        assert_eq!(placed.len(), 1);
        let record = &placed[0].record;
        assert!(!placed[0].is_embedded());
        assert!(imported.project.embedded_model_bytes(record).is_none());
        assert_eq!(record.geometry.size_bytes, bytes.len() as u64);
        assert_eq!(record.geometry.sha256, format!("{:x}", Sha256::digest(bytes)));
        let docs = encode_documents(imported.project.clone()).unwrap();
        assert!(docs.iter().all(|(key, v)| !key.ends_with(".step") && !String::from_utf8_lossy(v).contains("private-stock-root")));
        let archive = encode_packed(imported.project).unwrap();
        let reopen = || {
            let mut project = decode_packed(&archive).unwrap().project;
            assert!(project.placed_models().is_empty());
            restore_links(&mut project, &board, std::slice::from_ref(&stock));
            assert_eq!(encode_packed(project.clone()).unwrap(), archive);
            project
        };
        assert_eq!(&*reopen().placed_models()[0].read(&Default::default()).unwrap(), bytes);
        let mut changed = bytes.to_vec();
        *changed.last_mut().unwrap() ^= 1;
        std::fs::write(&model, changed).unwrap();
        assert!(reopen().placed_models().is_empty());
        std::fs::remove_file(&model).unwrap();
        assert_eq!(reopen().linked_model_size(&record.geometry.sha256), Some(bytes.len() as u64));
    }

    #[test]
    fn kicad_import_reopens_packaged_step_without_source() {
        let source = tempfile::tempdir().unwrap();
        let folder = source.path();
        let board = folder.join("Board.kicad_pcb");
        let stock = folder.join("stock");
        std::fs::create_dir(&stock).unwrap();
        let bytes = include_bytes!("../../geometry/tests/fixtures/step/box.step");
        std::fs::write(stock.join("box.stp"), bytes).unwrap();
        std::fs::write(folder.join("body.step"), bytes).unwrap();
        std::fs::write(
            &board,
            r#"(kicad_pcb (version 20260206)
           (footprint "Original:Model" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
             (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
             (model "${KICAD10_3DMODEL_DIR}/box.stp" (offset (xyz 0 0 0.25)) (scale (xyz 2 1 1)) (rotate (xyz 0 0 90)))
             (model "${KIPRJMOD}/body.step") (model "${KICAD10_3DMODEL_DIR}/../body.step")
             (model "body.step" (hide yes)) (model "missing.step")))"#,
        )
        .unwrap();
        assert_eq!(import_project(&board, None).unwrap().project.placed_models()[0].placements.len(), 1);
        let options = ModelOptions { embed: true, directories: vec![stock] };
        let schematic = folder.join("Board.kicad_sch");
        let manifest = folder.join("Board.kicad_pro");
        std::fs::write(&manifest, "{}").unwrap();
        std::fs::write(
            &schematic,
            r#"(kicad_sch (version 20231120) (paper "A4") (lib_symbols)
        (uuid "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee") (sheet_instances (path "/" (page "1"))))"#,
        )
        .unwrap();
        let paired = import_with_models(&manifest, None, None, Some(&options)).unwrap();
        assert_eq!(paired.project.placed_models()[0].placements.len(), 2);
        let imported = import_with_models(&board, None, None, Some(&options)).unwrap();
        assert_eq!(imported.report.notes().filter(|(s, _)| s.contains("without resolving")).map(|(_, n)| n).sum::<usize>(), 2);
        let archive = encode_packed(imported.project).unwrap();
        source.close().unwrap();
        let project = decode_packed(&archive).unwrap().project;
        let models = project.placed_models();
        assert_eq!(models.len(), 1);
        let model = &models[0];
        model.record.validate().unwrap();
        assert_eq!(&*model.read(&Default::default()).unwrap(), bytes);
        assert_eq!(model.placements.len(), 2);
        let first = model.placements[0];
        assert_eq!(first.alignment.unwrap().offset.unwrap().z_nm, 250_000);
        assert_eq!(first.alignment.unwrap().rotation_mdeg.unwrap().z, 90_000);
        assert_eq!(first.scale_ppm.unwrap().x, 2_000_000);
        assert_eq!(encode_documents(project).unwrap().keys().filter(|k| k.starts_with("assets/")).count(), 1);
    }

    /// A KiCad library file is opened as the entry itself: a symbolic link to a valid library
    /// isn't read through, so a file replaced by a link after its type check is refused.
    #[test]
    fn a_symbol_file_opened_as_a_link_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("elsewhere.kicad_sym");
        std::fs::write(&target, "(kicad_symbol_lib (version 20251024))").unwrap();
        let link = dir.path().join("chosen.kicad_sym");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&target, &link);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&target, &link);
        if linked.is_err() {
            // Creating links needs a privilege on Windows; nothing to check without one.
            return;
        }
        let regular = open_symbol_file(&link).and_then(|file| file.metadata()).map(|metadata| metadata.is_file());
        assert!(!matches!(regular, Ok(true)), "a link was followed");
        assert!(open_symbol_file(&target).unwrap().metadata().unwrap().is_file());
    }
}
