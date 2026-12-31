//! Stitch groups: a saved record of which vias were placed together, so they can be removed as one.
//!
//! A group is only a shared UUID on its vias. It has no geometry, name or rules of its own, and
//! it exists while at least one via carries it. Copies and pastes leave the group behind.
use crate::{CommandError, Project, Session};
use serde_json::Value;
use std::collections::BTreeSet;
use uuid::Uuid;

/// Put addressed vias into one stitch group, or take them out of any group.
pub const SET_VIA_STITCH_GROUP: &str = "pcb.set_via_stitch_group";
/// Delete every via of one stitch group in one undo step, leaving all other copper unchanged.
pub const REMOVE_STITCH_GROUP: &str = "pcb.remove_stitch_group";

/// Read the addressed via UUIDs; each must name an existing via on the board.
fn addressed_vias(project: &Project, params: &Value) -> Result<BTreeSet<Uuid>, CommandError> {
    let ids: Vec<Uuid> = serde_json::from_value(params["vias"].clone()).map_err(|error| CommandError::InvalidParams(format!("vias: {error}")))?;
    let unique: BTreeSet<Uuid> = ids.iter().copied().collect();
    if unique.is_empty() || unique.len() != ids.len() || !unique.iter().all(|id| project.board.vias.binary_search_by_key(id, |via| via.id).is_ok()) {
        return Err(CommandError::InvalidParams("vias must be unique IDs of existing vias on the board".into()));
    }
    Ok(unique)
}

/// Read a non-nil stitch group UUID.
fn group(params: &Value) -> Result<Uuid, CommandError> {
    params["group"]
        .as_str()
        .and_then(|text| Uuid::parse_str(text).ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(|| CommandError::InvalidParams("group must be a non-nil UUID".into()))
}

impl Session {
    /// Set or clear the stitch group of the addressed vias in one undo step. Exactly one of
    /// `group` and `clear: true` is required. Unknown or duplicate vias, and locked vias whose
    /// group would change, refuse the whole request. A request that changes nothing leaves the
    /// revision and history alone.
    pub(crate) fn set_via_stitch_group(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let vias = addressed_vias(project, params)?;
        let target = match (params.get("group"), params.get("clear")) {
            (Some(_), None) => Some(group(params)?),
            (None, Some(value)) if value.as_bool() == Some(true) => None,
            _ => return Err(CommandError::InvalidParams("give either a stitch group or clear: true".into())),
        };
        if project.board.vias.iter().filter(|via| vias.contains(&via.id)).all(|via| via.stitch_group == target) {
            return Ok(());
        }
        let mut next = project.clone();
        for via in std::sync::Arc::make_mut(&mut next.board).vias.iter_mut().filter(|via| vias.contains(&via.id)) {
            via.stitch_group = target;
        }
        self.change(next)
    }

    /// Delete every via of one stitch group in one undo step. A group no via carries is not
    /// found; a locked via in the group refuses the whole removal.
    pub(crate) fn remove_stitch_group(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let group = group(params)?;
        let project = self.open_project()?;
        if !project.board.vias.iter().any(|via| via.stitch_group == Some(group)) {
            return Err(CommandError::NotFound(format!("no via belongs to stitch group {group}")));
        }
        let mut next = project.clone();
        std::sync::Arc::make_mut(&mut next.board).vias.retain(|via| via.stitch_group != Some(group));
        self.change(next)
    }
}

pub(crate) mod fence;
mod fence_path;
pub(crate) mod region;
pub(crate) mod verify;
pub use fence::{FENCE_ROUTE, MAX_FENCE_OFFSET_NM};
pub use fence_path::MAX_FENCE_LEGS;
pub use region::STITCH_ZONES;
pub use verify::MAX_STITCH_PITCH_NM;

#[cfg(test)]
mod tests;
