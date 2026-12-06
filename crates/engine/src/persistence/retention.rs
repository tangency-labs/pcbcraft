//! Keep a saved project's exact document bytes where an edit did not change them, so a save
//! with no changes gives zero diff and an edit changes only the documents it touched. Desktop
//! saves, the headless CLI and browser downloads share these checks.

use super::{Documents, ENTRY_POINT, document_format, project_board_path};

/// Replace each freshly encoded document in `documents` with its exact stored bytes from
/// `original` when the edit left it unchanged: `canonical` is the previous snapshot's current
/// encoding, compared document by document. A board document is looked up under `old_board`
/// when it moved to `new_board`. A managed document (entry point, board, sheet or instances)
/// keeps its stored bytes only when its format header matches the fresh encoding's, so Save
/// upgrades older headers even when their authored data is unchanged.
/// Fails only when the canonical entry point's board path cannot be read.
pub fn retain_unchanged_documents(
    documents: &mut Documents,
    canonical: &Documents,
    original: &Documents,
    old_board: Option<&str>,
    new_board: Option<&str>,
) -> Result<(), String> {
    let canonical_board = project_board_path(&canonical[ENTRY_POINT])?;
    for (path, bytes) in documents {
        let is_board = Some(path.as_str()) == new_board;
        let (comparison, source) =
            if is_board { (canonical_board.as_deref().unwrap_or(path), old_board.unwrap_or(path)) } else { (path.as_str(), path.as_str()) };
        if canonical.get(comparison) == Some(bytes)
            && let Some(retained) = original.get(source)
        {
            if bytes == retained {
                continue;
            }
            let managed = is_board || path == ENTRY_POINT || path.starts_with("sheets/") || path.ends_with("/instances.json");
            if !managed || document_format(retained).is_some_and(|format| document_format(bytes).as_deref() == Some(format.as_str())) {
                bytes.clone_from(retained);
            }
        }
    }
    Ok(())
}
