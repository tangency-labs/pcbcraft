//! Read the physical board identities needed to assemble a request-local voltage-drop run.

use super::resolve_net_membership;
use crate::{
    CommandError, Session,
    board::{
        Pad,
        clearance::{BoardGeometry, ObjectKind},
        view::{BoardView, FootprintView},
    },
    nets::ClassTarget,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// At most this many distinct pad addresses are returned. Refuse larger lists
/// rather than making an omitted source or load appear to be off-net.
pub(crate) const MAX_CONTEXT_PADS: usize = 512;

impl Session {
    /// Return a snapshot-qualified net target and all eligible pads for an explicit
    /// straight-track UUID. Context does not solve, change the project or infer roles.
    pub(crate) fn voltage_drop_context(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let board_id = params["board"].as_str().ok_or_else(|| CommandError::InvalidParams("An explicit board UUID is required.".into()))?;
        let board = project.resolve_board(Some(board_id))?;
        let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let track: Uuid =
            serde_json::from_value(params["track"].clone()).map_err(|_| CommandError::InvalidParams("A straight-track UUID is required.".into()))?;
        view.require_linear_copper().map_err(CommandError::Unavailable)?;
        view.tracks()
            .binary_search_by_key(&track, |row| row.id)
            .map_err(|_| CommandError::NotFound("No straight track with that UUID exists on the addressed board.".into()))?;
        let mut failed_pad_copper = FailedPadCopper::default();
        let geometry = BoardGeometry::try_with_validated_lands(view, |placed| failed_pad_copper.record(placed)).map_err(CommandError::Unavailable)?;
        let track_address = track.to_string();
        let selected = geometry
            .items
            .iter()
            .find(|item| item.kind == ObjectKind::Track && item.name == track_address)
            .ok_or_else(|| CommandError::Unavailable("The selected track is missing from the prepared copper geometry.".into()))?;
        let membership = match selected.intended_nets.as_slice() {
            [membership] => *membership,
            [] => return Err(CommandError::Unavailable("The selected track has no resolved net. Select routed copper connected to one net.".into())),
            _ => {
                return Err(CommandError::Unavailable(
                    "The selected track joins distinct intended nets. Resolve its connectivity before estimating voltage drop.".into(),
                ));
            }
        };
        if has_competing_membership(&geometry, membership) {
            return Err(CommandError::Unavailable(
                "The selected net shares a copper island with another intended net. Resolve that connection before estimating voltage drop.".into(),
            ));
        }
        if geometry.participates_in_net_tie(membership) {
            return Err(CommandError::Unavailable(
                "The selected net participates in a placed net tie. This voltage-drop context does not model that connection.".into(),
            ));
        }
        failed_pad_copper.require_complete(membership)?;
        // The resistance graph models intact copper. Reuse the projected openings
        // and their layer spans; an overlap can remove copper without severing it.
        if geometry.items.iter().any(|item| item.mechanical)
            && geometry
                .items
                .iter()
                .enumerate()
                .any(|(index, item)| item.intended_nets.contains(&membership) && geometry.mechanical_violation(index, 0))
        {
            return Err(CommandError::Unavailable(
                "The selected net touches a non-plated opening (drill, slot, or recess) on a copper layer. This voltage-drop context assumes intact copper."
                    .into(),
            ));
        }
        // The solver tests the actual region for contact, but its straight-track
        // split location uses gap_midpoint, which returns only the region anchor.
        if geometry
            .items
            .iter()
            .any(|item| item.kind == ObjectKind::Pad && item.intended_nets.contains(&membership) && item.contour.resolved_regions().is_some())
        {
            return Err(CommandError::Unavailable(
                "The selected net includes pad copper with a resolved region outline. This voltage-drop context does not model its track junctions."
                    .into(),
            ));
        }
        let target = project
            .net_class_target_for_board_membership(membership)?
            .ok_or_else(|| CommandError::Unavailable("The selected net has no current scoped target.".into()))?;
        let (resolved, persistent) = resolve_net_membership(project, view, &target)?;
        if resolved != membership {
            return Err(CommandError::Unavailable(
                "The selected copper no longer matches the resolved net. Review the board update before estimating voltage drop.".into(),
            ));
        }
        // This context supports the straight-track editing loop without depending on
        // fill that can change at the same document revision. The separate analyzer
        // continues to handle its own zone-supported requests.
        if persistent.is_some_and(|net| view.zones().iter().any(|zone| zone.net == net)) {
            return Err(CommandError::Unavailable("The selected net has an authored zone. This layout context does not support zone-dependent runs; use pcb.analyze_voltage_drop to inspect the zone model.".into()));
        }
        // Prefer an already registered net identity when available. The shared
        // resolver also accepts a derived anchor and never promotes it on read.
        let target = persistent.map_or(target, |net| ClassTarget::Persistent { project: project.id(), scope: project.net_scope(), net });
        let pads = candidate_pads(view, &geometry, membership)?;
        Ok(json!({"revision":self.revision(),"voltage_drop_context":{
            "board":board,"track":track,"net":{"target":target,"name":view.net_membership_name(membership)},"pads":pads
        }}))
    }
}

/// Pad-owned artwork is attached atomically per placement. Until the failure is
/// repaired, even a target pad other than the named owner may lack its overlay.
/// Use the projected pad's own membership, including pads with no usable land.
#[derive(Default)]
struct FailedPadCopper(BTreeMap<usize, String>);

impl FailedPadCopper {
    /// Retain the first original error affecting each net. A fully projected
    /// footprint contributes no allocation here unless its artwork failed.
    fn record(&mut self, placed: &FootprintView<'_>) {
        if let Some(error) = &placed.pad_copper_error {
            for membership in placed.pads.iter().filter_map(|pad| pad.net_membership) {
                self.0.entry(membership).or_insert_with(|| error.clone());
            }
        }
    }

    /// Leave unrelated failures to the normal board checks, without substituting
    /// a bare pad contour when this net's artwork could not be resolved.
    fn require_complete(mut self, membership: usize) -> Result<(), CommandError> {
        self.0.remove(&membership).map_or(Ok(()), |error| Err(CommandError::Unavailable(error)))
    }
}

/// Inspect every island relevant to the target, even when the picked track sits
/// on a clean island. Two intrinsically different pads in direct contact can each
/// have only one intended membership, so inspecting object rows in isolation is
/// insufficient (the shared island still contains both).
fn has_competing_membership(geometry: &BoardGeometry, target: usize) -> bool {
    geometry.members.iter().any(|nodes| {
        let mut on_target = false;
        let mut on_other = false;
        for membership in nodes.iter().flat_map(|&node| &geometry.items[node].intended_nets) {
            on_target |= *membership == target;
            on_other |= *membership != target;
            if on_target && on_other {
                return true;
            }
        }
        false
    })
}

/// Keep actual lands with an intrinsic pad membership, not the net inherited
/// by clearance geometry through copper contact. Deduplicate layer-specific
/// shapes and return the accepted pad-to-terminal binding without reprojecting
/// any footprint geometry or consulting an unaccepted package assignment.
fn candidate_pads(view: BoardView<'_>, geometry: &BoardGeometry, membership: usize) -> Result<Vec<Value>, CommandError> {
    let project = view.project();
    let mut keys = BTreeSet::new();
    for land in geometry.lands.iter().filter(|land| land.role_membership == Some(membership)) {
        keys.insert(&land.key);
        if keys.len() > MAX_CONTEXT_PADS {
            return Err(CommandError::CapExceeded(format!("Voltage-drop context supports at most {MAX_CONTEXT_PADS} distinct pads on one net.")));
        }
    }
    keys.into_iter()
        .map(|(footprint, number)| {
            let placed = view.placement(footprint).ok_or_else(|| CommandError::Unavailable("A candidate pad has no current placement.".into()))?;
            let owner = placed.schematic_owner();
            if placed.pending_removal(project)
                || owner.and_then(|owner| project.board.assignments.get(&owner)).is_some_and(|package| package.pending_update(project))
            {
                return Err(CommandError::Unavailable(
                    "A candidate pad belongs to a pending board update. Review it before estimating voltage drop.".into(),
                ));
            }
            let reference =
                placed.reference_on(project).ok_or_else(|| CommandError::Unavailable("A candidate pad has no current board reference.".into()))?;
            let terminal = Pad::parse(footprint, number).and_then(|pad| project.board.component_pin_for(pad).map(|(_, terminal)| terminal));
            Ok(json!({"target":{"footprint":footprint,"pad":number},"reference":reference,
                "component":owner.map(|owner|format!("component-{owner}")),"terminal":terminal}))
        })
        .collect()
}
