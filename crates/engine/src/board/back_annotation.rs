//! Review schematic reference proposals from a physical board.
mod batch;

/// Review all placed parts in board position order.
pub const PREVIEW_REFERENCE_RENUMBER: &str = "pcb.preview_reference_renumber";
/// Commit the exact reviewed batch in one undo step.
pub const APPLY_REFERENCE_RENAME: &str = "pcb.apply_reference_rename";

use serde_json::{Value, json};

use crate::{CommandError, Session, schematic};

/// Preview one explicitly proposed reference change without issuing an Apply token.
pub const PREVIEW_REFERENCE_RENAME: &str = "pcb.preview_reference_rename";

impl Session {
    /// Follow a placed footprint's live part identity, never its printed label or historical
    /// metadata. Validate the same reference text and uniqueness as a direct schematic edit.
    /// The preview does not touch the forward-update cache or document history.
    pub(crate) fn preview_reference_rename(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params["board"].as_str())?;
        let id = params["footprint"].as_str().unwrap_or_default();
        let placement = project
            .board_view(target)
            .and_then(|board| board.placement(id))
            .ok_or_else(|| CommandError::NotFound("unknown placed footprint".into()))?;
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
        let reference = params["reference"].as_str().unwrap_or_default().trim();
        schematic::check_reference(reference).map_err(CommandError::InvalidParams)?;
        let mut changes = Vec::new();
        if reference != part.reference() {
            project.check_reference_available(owner, reference)?;
            changes.push(json!({
                "kind":"reference", "part_instance":part.id(), "footprint":id,
                "before":part.reference(), "after":reference
            }));
        }
        Ok(json!({"revision":self.revision(), "back_annotation_preview":{"board":target.board,"changes":changes}}))
    }
}

#[cfg(test)]
mod tests;
