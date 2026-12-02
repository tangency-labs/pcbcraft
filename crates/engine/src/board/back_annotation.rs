//! Reviewed changes from a physical board to its shared schematic part instances.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::{CommandError, Project, Session, schematic};

/// Preview one explicitly proposed reference change without issuing an Apply token.
pub const PREVIEW_REFERENCE_RENAME: &str = "pcb.preview_reference_rename";
/// Apply the explicit reference proposal at its reviewed revision in one undo step.
pub const APPLY_REFERENCE_RENAME: &str = "pcb.apply_reference_rename";

/// Follow a placement's live part identity, not its printed label or historical metadata.
/// Both commands require the same eligible target, valid text and unique reference.
fn reference_proposal<'a>(
    project: &'a Project,
    params: &'a Value,
) -> Result<(super::view::BoardTarget, &'a schematic::PartInstance, &'a str), CommandError> {
    let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
    let id = params.get("footprint").and_then(Value::as_str).unwrap_or_default();
    let placement =
        project.board_view(target).and_then(|board| board.placement(id)).ok_or_else(|| CommandError::NotFound("unknown placed footprint".into()))?;
    let owner = placement
        .schematic_owner()
        .ok_or_else(|| CommandError::Unavailable("board-only footprints have no schematic part instance to rename".into()))?;
    let part = project
        .components
        .get(&owner)
        .ok_or_else(|| CommandError::NotFound("the footprint is pending removal: its schematic part instance is missing".into()))?;
    if !project.component_is_board_eligible(owner) {
        return Err(CommandError::Unavailable("the footprint is pending removal: its schematic part instance is excluded from the board".into()));
    }
    let reference = params.get("reference").and_then(Value::as_str).unwrap_or_default().trim();
    schematic::check_reference(reference).map_err(CommandError::InvalidParams)?;
    if reference != part.reference() {
        project.check_reference_available(owner, reference)?;
    }
    Ok((target, part, reference))
}

mod preparation;
pub use preparation::{PreparedRename, RenameJob};

#[cfg(test)]
mod tests;
