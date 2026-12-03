//! Keep a saved project's exact document bytes where an edit did not change them, so a save
//! with no changes gives zero diff and an edit changes only the documents it touched. Desktop
//! saves, the headless CLI and browser downloads share these checks.

use super::{
    CURRENT_BOARD_FORMAT, CURRENT_INSTANCES_FORMAT, CURRENT_PROJECT_FORMAT, CURRENT_SHEET_FORMAT, Documents, ENTRY_POINT, project_board_path,
};
use crate::Project;

/// Whether the stored document at `path` declares the `expected` format header. A missing,
/// unreadable or differently versioned document does not.
fn has_document_format(documents: &Documents, path: &str, expected: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Header {
        format: String,
    }
    documents.get(path).and_then(|bytes| serde_json::from_slice::<Header>(bytes).ok()).is_some_and(|header| header.format == expected)
}

/// Whether every managed document of `snapshot` in `documents` (the entry point, its board,
/// its instance document and each sheet) already uses the current write format. Only then may
/// a save reuse the stored documents unchanged.
pub fn has_current_write_formats(documents: &Documents, snapshot: &Project) -> bool {
    has_document_format(documents, ENTRY_POINT, CURRENT_PROJECT_FORMAT)
        && snapshot.board_document_path().is_none_or(|path| has_document_format(documents, &path, CURRENT_BOARD_FORMAT))
        && snapshot.instances_document_path().is_none_or(|path| has_document_format(documents, &path, CURRENT_INSTANCES_FORMAT))
        && snapshot.sheets().all(|sheet| has_document_format(documents, &format!("sheets/{}.json", sheet.target.id()), CURRENT_SHEET_FORMAT))
}

/// Replace each freshly encoded document in `documents` with its exact stored bytes from
/// `original` when the edit left it unchanged: `canonical` is the previous snapshot's current
/// encoding, compared document by document. A board document is looked up under `old_board`
/// when it moved to `new_board`. Managed documents with an older format header are left
/// freshly encoded, so Save upgrades their headers even when their authored data is unchanged.
/// Fails only when the canonical entry point's board path cannot be read.
pub fn retain_unchanged_documents(
    documents: &mut Documents,
    canonical: &Documents,
    original: &Documents,
    old_board: Option<&str>,
    new_board: Option<&str>,
) -> Result<(), String> {
    let current = has_document_format(original, ENTRY_POINT, CURRENT_PROJECT_FORMAT);
    let canonical_board = project_board_path(&canonical[ENTRY_POINT])?;
    for (path, bytes) in documents {
        if path == ENTRY_POINT && !current {
            continue;
        }
        let (comparison, source) = if Some(path.as_str()) == new_board {
            let source = old_board.unwrap_or(path);
            if !has_document_format(original, source, CURRENT_BOARD_FORMAT) {
                continue;
            }
            (canonical_board.as_deref().unwrap_or(path), source)
        } else {
            (path.as_str(), path.as_str())
        };
        if canonical.get(comparison) == Some(bytes)
            && let Some(retained) = original.get(source)
            && (!path.starts_with("sheets/") || has_document_format(original, source, CURRENT_SHEET_FORMAT))
            && (!path.ends_with("/instances.json") || has_document_format(original, source, CURRENT_INSTANCES_FORMAT))
        {
            bytes.clone_from(retained);
        }
    }
    Ok(())
}
