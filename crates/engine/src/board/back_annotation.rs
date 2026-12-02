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

impl Session {
    /// Report the proposal without touching the forward-update cache or document history.
    pub(crate) fn preview_reference_rename(&self, params: &Value) -> Result<Value, CommandError> {
        let (target, part, reference) = reference_proposal(self.open_project()?, params)?;
        let mut changes = Vec::new();
        if reference != part.reference() {
            changes.push(json!({
                "kind":"reference", "part_instance":part.id(), "footprint":params.get("footprint"),
                "before":part.reference(), "after":reference
            }));
        }
        Ok(json!({"revision":self.revision(), "back_annotation_preview":{"board":target.board,"changes":changes}}))
    }

    /// Revalidate the exact proposal before publishing. Unchanged references don't create history.
    /// Only the shared part's reference is edited; neither geometry nor local ink is reassigned.
    pub(crate) fn apply_reference_rename(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let (_, part, reference) = reference_proposal(project, params)?;
        if reference == part.reference() {
            return Ok(());
        }
        let mut next = project.clone();
        let mut part = part.clone();
        reference.clone_into(&mut part.reference);
        Arc::make_mut(&mut next.components).insert(part.ordinal, part);
        // Reference edits keep physical copper and net topology identical; only derived
        // schematic presentation caches depend on part designators.
        next.named_graph = Arc::default();
        for sheet in Arc::make_mut(&mut next.sheets) {
            sheet.connectivity = Arc::default();
        }
        self.publish_prepared_change(next, self.revision);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
