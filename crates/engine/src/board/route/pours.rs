//! Plane contacts that routing and final route validation keep, read from the shared fill.
//!
//! Zone fill is derived from committed copper: on refill, a pour of another net clears around
//! new or displaced copper with the same effective rules the design check applies to it. So
//! routing does not treat filled copper as a blocking obstacle. It must not pull a via away from
//! a pour of its own net that the via already touches, because that silently drops a plane
//! connection. The planner and the final validator ask the same question of the same capture.
use super::super::{
    clearance::{Authority, Object},
    fill::Fill,
};
use crate::CommandError;
use pcbcraft_geometry::planar::Regions;
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::Arc,
};
use uuid::Uuid;

#[cfg(test)]
mod tests;

/// Which pour geometry stands for the board's copper planes in one capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::board) enum Basis {
    /// Pours are removed or the board has no zones, so there is no plane contact to keep.
    Removed,
    /// The completed fill under the capture's pour authority.
    Filled,
    /// Fill is pending, failed or superseded. Authored outlines stand in for it; retained fill
    /// always lies inside its outline, so this never allows a move the fill would forbid.
    Outlines,
}

/// Lazily resolved pour state for one immutable capture. Share it across the vias of one plan or
/// one validation, never across captures: the basis is decided once, at the first check.
#[derive(Default)]
pub(in crate::board) struct PlaneContacts {
    basis: Option<Basis>,
    fill: Option<Arc<Fill>>,
    memberships: Option<BTreeMap<usize, Option<Uuid>>>,
    pub(super) outlines: BTreeMap<Uuid, Regions>,
}

impl PlaneContacts {
    /// Decide which geometry this capture checks against, without starting or waiting for fill
    /// work. A board whose captured view is unavailable falls back to outlines, so the following
    /// check reports the missing board instead of allowing the move.
    pub(in crate::board) fn basis(&mut self, authority: &Authority) -> Basis {
        if let Some(basis) = self.basis {
            return basis;
        }
        let basis = match authority.view() {
            Some(view) if !super::has_enabled_zone_pours(view) => Basis::Removed,
            _ => match authority.ready_fill() {
                Some(fill) => {
                    self.fill = Some(fill);
                    Basis::Filled
                }
                None => Basis::Outlines,
            },
        };
        self.basis = Some(basis);
        basis
    }

    /// Whether `via` touches a pour of its own net and so must stay where it is. Copper with
    /// unknown or conflicting membership has no plane of its own to keep. With completed fill,
    /// the fill's own island-contact predicate decides on the via's layers; otherwise any overlap
    /// with an authored outline of the via's net does. Geometry failures are errors, never a
    /// silent "no contact".
    pub(in crate::board) fn pins(&mut self, authority: &Authority, via: &Object) -> Result<bool, CommandError> {
        let [index] = via.intended_nets.as_slice() else { return Ok(false) };
        if self.basis(authority) == Basis::Removed {
            return Ok(false);
        }
        let view = authority.view().ok_or_else(|| CommandError::Unavailable("The captured board is no longer available.".into()))?;
        let memberships = match &mut self.memberships {
            Some(cached) => cached,
            None => self.memberships.insert(super::super::fill::persistent_memberships(view).map_err(CommandError::Unavailable)?),
        };
        let Some(Some(net)) = memberships.get(index).copied() else { return Ok(false) };
        if let Some(fill) = &self.fill {
            for zone in fill.zones.iter().filter(|zone| zone.net == net && via.layers.contains(&zone.layer)) {
                for island in &zone.islands {
                    if super::super::fill::island_contacts_copper(&island.region, via).map_err(CommandError::Unavailable)? {
                        return Ok(true);
                    }
                }
            }
            return Ok(false);
        }
        for zone in view.zones().iter().filter(|zone| zone.net == net) {
            let region = match self.outlines.entry(zone.id) {
                Entry::Occupied(cached) => cached.into_mut(),
                Entry::Vacant(entry) => entry.insert(super::super::fill::zone_material(zone).map_err(CommandError::Unavailable)?),
            };
            if super::super::fill::intersects_copper(region, &via.contour, 0).map_err(CommandError::Unavailable)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
