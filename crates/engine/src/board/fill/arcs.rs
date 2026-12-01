//! Arc projections for zone fill. The linear clearance and DRC object model stays separate.

use super::{BoardGeometry, BoardView, Copper, Operation, Regions, clip, persistent_memberships};
use crate::board::{
    arc::{
        ArcTrack, Direction,
        geometry::{ArcGeometry, CONTACT_TOLERANCE_NM},
    },
    class_rules::NetRules,
    track::{self, CopperItems},
    via_nets::node_membership_with_arcs,
};
use std::collections::BTreeSet;
use uuid::Uuid;

/// The same conductive node order as `track`: pads, tracks, vias and then arcs.
pub(super) struct ArcInput {
    pub copper: Copper,
    pub members: Vec<Vec<usize>>,
    pub roots: Vec<usize>,
    pub obstacles: Vec<ArcObstacle>,
}

pub(super) struct ArcObstacle {
    pub id: Uuid,
    pub layer: Uuid,
    pub node: usize,
    pub net: Option<Uuid>,
    pub clearance_nm: i64,
    geometry: ArcGeometry,
    copper: Regions,
    authored_cap: Option<Regions>,
    end_error_nm: f64,
}

impl ArcObstacle {
    /// Keep the curved centerline, round sides, and both exact endpoint caps.
    fn new(arc: &ArcTrack, node: usize, net: Option<Uuid>, clearance_nm: i64) -> Result<Self, String> {
        let geometry = ArcGeometry::from_track(arc)?;
        let (cx, cy) = geometry.center();
        let (x, y) = geometry.end();
        let end_error_nm = ((x - cx).hypot(y - cy) - geometry.radius()).abs();
        let copper = stroke(&geometry, 0.0).map_err(|err| format!("Arc {}: {err}", arc.id))?;
        let authored_cap = (end_error_nm > CONTACT_TOLERANCE_NM)
            .then(|| Regions::circle([arc.end.x_nm, arc.end.y_nm], arc.width_nm).map_err(|e| e.to_string()))
            .transpose()?;
        Ok(Self { id: arc.id, layer: arc.layer, node, net, clearance_nm, geometry, copper, authored_cap, end_error_nm })
    }

    /// Native arc bounds already include its nominal half width and both endpoints.
    pub fn bounds(&self) -> [f64; 4] {
        self.geometry.bounds()
    }

    /// Expand conservatively to include the authored endpoint disk, whose center may
    /// differ by up to one nanometre from the projected circular endpoint.
    pub fn exclusion(&self, margin: i64) -> Result<Regions, String> {
        let extension = if self.authored_cap.is_some() { self.end_error_nm.ceil() } else { 0.0 };
        stroke(&self.geometry, margin as f64 + extension).map_err(|err| format!("Arc {} clearance: {err}", self.id))
    }

    /// Contact uses positive-area overlap with the nominal curved stroke or the
    /// authored endpoint disk. Conservative clearance expansion never joins islands.
    pub fn contacts(&self, island: &Regions) -> Result<bool, String> {
        if !clip(island, &self.copper, Operation::Intersection)?.is_empty() {
            return Ok(true);
        }
        self.authored_cap.as_ref().map_or(Ok(false), |cap| clip(island, cap, Operation::Intersection).map(|hit| !hit.is_empty()))
    }
}

/// Translate native arc direction into a signed analytic stroke and retain fractional widths.
fn stroke(geometry: &ArcGeometry, expansion: f64) -> Result<Regions, String> {
    let (x, y) = geometry.center();
    let direction = match geometry.direction() {
        Direction::Clockwise => 1.0,
        Direction::Counterclockwise => -1.0,
    };
    Regions::circular_stroke(
        [x as i64, y as i64],
        geometry.radius(),
        geometry.start_angle(),
        direction * geometry.sweep(),
        geometry.half_width() + expansion,
    )
    .map_err(|err| err.to_string())
}

/// Resolve routed net intent through arcs before generating any zone material.
/// Adjust only the fill job's disposable projection of existing linear objects.
pub(super) fn prepare(view: BoardView<'_>, geometry: &mut BoardGeometry) -> Result<ArcInput, String> {
    let items = CopperItems { lands: &geometry.lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
    let (copper, members) = track::islands_with_arcs(items)?;
    let joined = track::with_pad_contacts(items.lands, &copper, members.clone());
    let project = view.project();
    let intents = project.board_intent_memberships();
    let intrinsic = node_membership_with_arcs(project, items, &intents);
    let via_offset = items.lands.len() + items.tracks.len();
    let arc_offset = via_offset + items.vias.len();
    let mut by_node = vec![Vec::new(); intrinsic.len()];
    for group in &joined {
        let unresolved = group
            .iter()
            .filter_map(|node| node.checked_sub(via_offset).and_then(|n| items.vias.get(n)))
            .any(|via| via.net_assignment.is_some_and(|address| project.via_net_state(address) != "active"));
        let nets = group.iter().filter_map(|&n| intrinsic[n]).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
        for &node in group {
            if let Some(net) = intrinsic[node].filter(|_| node < items.lands.len()) {
                by_node[node] = vec![net];
            } else if !unresolved || nets.len() > 1 {
                by_node[node].clone_from(&nets);
            }
        }
    }
    for (object, nets) in geometry.items.iter_mut().zip(&by_node[..arc_offset]) {
        object.intended_nets.clone_from(nets);
    }
    geometry.members = joined;
    let membership = persistent_memberships(view)?;
    let effective = view.effective_rules();
    let default_clearance = effective.values.clearance_nm;
    let classes = NetRules::new(view, effective).map_err(|err| err.to_string())?;
    let obstacles = items
        .arcs
        .iter()
        .enumerate()
        .map(|(index, arc)| {
            let node = arc_offset + index;
            let nets = &by_node[node];
            let net = match nets.as_slice() {
                [index] => membership.get(index).copied().flatten(),
                _ => None,
            };
            let clearance = classes.as_ref().map_or(default_clearance, |rules| rules.clearance(nets));
            ArcObstacle::new(arc, node, net, clearance)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut roots = vec![0; intrinsic.len()];
    for (root, group) in members.iter().enumerate() {
        for &node in group {
            roots[node] = root;
        }
    }
    Ok(ArcInput { copper, members, roots, obstacles })
}
