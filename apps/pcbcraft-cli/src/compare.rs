//! Compare two saved project revisions without opening either for edit.

use std::{
    fs::{self, File},
    io::Write,
    path::Path,
    sync::Arc,
};

use pcbcraft_engine::{
    Project,
    board::diff,
    error_codes::ErrorCode,
    persistence::{ENTRY_POINT, Encoding, decode_packed, read_bytes},
};
use pcbcraft_mcp::{Backend, Failure};
use serde_json::{Value, json};

/// Two immutable snapshots selected by the launcher, never adopted into an edit session.
pub(crate) struct SavedBoards {
    before: Arc<Project>,
    after: Arc<Project>,
}

impl SavedBoards {
    /// Read both inputs before accepting requests. Neither path comes from an MCP message.
    pub(crate) fn open(before: &Path, after: &Path) -> Result<Self, String> {
        Ok(Self { before: read_revision("before", before)?, after: read_revision("after", after)? })
    }

    /// Return both reports or no report. The before revision's saved board address must
    /// also exist in the after revision.
    fn report(&self) -> Result<Value, String> {
        let board = self.before.resolve_board(None).map_err(|error| format!("before revision: {error}"))?;
        let objects = diff::compare(&self.before, &self.after, board, diff::MAX_REPORTED_CHANGES).map_err(|error| error.to_string())?;
        let electrical = diff::electrical::compare(&self.before, &self.after, board).map_err(|error| error.to_string())?;
        let objects = serde_json::to_value(objects).map_err(|error| format!("could not encode object differences: {error}"))?;
        let electrical = serde_json::to_value(electrical).map_err(|error| format!("could not encode electrical differences: {error}"))?;
        Ok(json!({"objects": objects, "electrical": electrical}))
    }

    /// Compare accepted board input with the selected schematic and its saved library.
    fn design_report(&self) -> Result<Value, String> {
        let board = self.before.resolve_board(None).map_err(|error| format!("board revision: {error}"))?;
        let report = diff::design::compare(&self.before, &self.after, board)?;
        serde_json::to_value(report).map_err(|error| format!("could not encode design differences: {error}"))
    }
}

impl Backend for SavedBoards {
    /// Dispatch only the read-only comparison, never edits or inspections of an open project.
    fn call(&mut self, method: &str, _params: Value) -> Result<Value, Failure> {
        match method {
            "board.compare" => self.report().map_err(Failure::from),
            "board.compare_design" => self.design_report().map_err(Failure::from),
            _ => Err(Failure::new(ErrorCode::Unavailable, "the comparison session has no open project or editor")),
        }
    }

    fn is_board_comparison(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        "a read-only session over two saved board revisions".to_owned()
    }
}

/// Print the same report as MCP, without opening a server or modifying either input.
pub(crate) fn run(before: &Path, after: &Path) -> Result<(), String> {
    let report = SavedBoards::open(before, after)?.report()?;
    writeln!(std::io::stdout().lock(), "{report}").map_err(|error| format!("could not write comparison: {error}"))
}

/// Run the same design comparison as the read-only MCP tool.
pub(crate) fn run_design(board: &Path, schematic: &Path) -> Result<(), String> {
    let report = SavedBoards { before: read_revision("board", board)?, after: read_revision("schematic", schematic)? }.design_report()?;
    writeln!(std::io::stdout().lock(), "{report}").map_err(|error| format!("could not write design comparison: {error}"))
}

/// Attach the input side and path without changing the shared archive diagnostic.
fn read_revision(side: &str, path: &Path) -> Result<Arc<Project>, String> {
    read_archive(path).map_err(|error| format!("could not read {side} revision {}: {error}", path.display()))
}

/// Read a single bounded archive without editor upgrades, save locks, or journal replay.
/// A split-folder preview is not a snapshot: a save can publish between document reads.
fn read_archive(path: &Path) -> Result<Arc<Project>, String> {
    const SPLIT: &str = "split project folders are not supported; use a saved packed .pc archive";
    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if metadata.is_dir() {
        return Err(SPLIT.to_owned());
    }
    if !metadata.is_file() {
        return Err("project path is not a regular file".to_owned());
    }
    let file = File::open(path).map_err(|error| error.to_string())?;
    let bytes = read_bytes(file).map_err(|error| error.to_string())?;
    if Encoding::detect(&bytes) == Encoding::Json && path.file_name().is_some_and(|name| name == ENTRY_POINT || name == "project.pc") {
        return Err(SPLIT.to_owned());
    }
    decode_packed(&bytes).map(|packed| packed.project)
}
