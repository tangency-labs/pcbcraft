//! Lock or unlock schematic wires so Clean Up Wires keeps them exactly as drawn.
//!
//! The lock is authored intent saved on the wire. In this slice only wire cleanup reads it;
//! other wire edits neither refuse nor clear it, and an edit that keeps a wire's ID keeps
//! its lock.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::{CommandError, Session, selection::Selection};

/// Lock or unlock the selected wires as one undo step.
pub const SET_WIRES_LOCKED: &str = "schematic.set_wires_locked";

impl Session {
    /// Set the lock on every wire in `items` at the caller's revision, as one undo step.
    /// The selection must name one or more wires on the addressed sheet and nothing else; an
    /// unknown wire refuses the whole request. When every named wire already has the requested
    /// state, revision and history stay unchanged.
    pub(crate) fn set_wires_locked(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let items = Selection::parse(&params["items"]).ok_or_else(|| CommandError::InvalidParams("invalid wire selection".into()))?;
        if items.wires.is_empty() || items.len() != items.wires.len() {
            return Err(CommandError::InvalidParams("select one or more wires, and nothing else, to lock or unlock".into()));
        }
        let locked = params["locked"].as_bool().ok_or_else(|| CommandError::InvalidParams("locked must be a boolean".into()))?;
        let project = self.open_project()?;
        let ordinals = existing_wires(project.wires.iter().map(|wire| (wire.id(), wire.ordinal)), &items.wires)?;
        if !project.wires.iter().any(|wire| ordinals.contains(&wire.ordinal) && wire.locked != locked) {
            return Ok(());
        }
        let mut next = project.clone();
        for wire in std::sync::Arc::make_mut(&mut next.sheet_mut().wires).iter_mut().filter(|wire| ordinals.contains(&wire.ordinal)) {
            wire.locked = locked;
        }
        self.change(next)
    }
}

/// Resolve every selected wire ID against the sheet's wires. Any ID that names no wire there
/// refuses the request, so a partial lock never happens.
fn existing_wires(wires: impl Iterator<Item = (String, u64)>, selected: &BTreeSet<String>) -> Result<BTreeSet<u64>, CommandError> {
    let found: BTreeSet<u64> = wires.filter(|(id, _)| selected.contains(id)).map(|(_, ordinal)| ordinal).collect();
    if found.len() != selected.len() {
        return Err(CommandError::NotFound("a selected wire does not exist on this sheet".into()));
    }
    Ok(found)
}

#[cfg(test)]
mod tests;
