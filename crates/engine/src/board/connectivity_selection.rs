//! Snapshot-local connected-island and explicit whole-net selection.
use super::{
    Pad,
    clipboard::BoardSelection,
    fill::{Fill, IslandComponent},
    track::CopperPresentation,
    view::BoardView,
};
use crate::{CommandError, Session};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Read the exact pad and authored copper identities without changing selection or history.
pub const RESOLVE: &str = "pcb.resolve_connectivity";

/// A source in the addressed board revision. A copper UUID can also identify a zone.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Target {
    Pad { footprint: String, pad: String },
    Copper { id: Uuid },
    Net { index: usize },
}

impl From<Pad> for Target {
    fn from(pad: Pad) -> Self {
        Self::Pad { footprint: format!("footprint-{}", pad.footprint), pad: pad.number.as_str().to_owned() }
    }
}

impl Target {
    /// Shared live and headless source vocabulary.
    pub fn schema() -> Value {
        json!({"oneOf":[
            {"type":"object","properties":{"kind":{"const":"net"},"index":{"type":"integer","minimum":0,"maximum":u32::MAX}},"required":["kind","index"],"additionalProperties":false},
            {"type":"object","properties":{"kind":{"const":"pad"},"footprint":{"type":"string","maxLength":64},"pad":{"type":"string","maxLength":64}},"required":["kind","footprint","pad"],"additionalProperties":false},
            {"type":"object","properties":{"kind":{"const":"copper"},"id":{"type":"string","format":"uuid"}},"required":["kind","id"],"additionalProperties":false}
        ]})
    }

    /// Check identifiers before resolving any geometry.
    pub fn parse(value: &Value) -> Result<Self, &'static str> {
        let invalid = "must specify a board pad, copper UUID or membership index";
        let target: Self = serde_json::from_value(value.clone()).map_err(|_| invalid)?;
        let valid = match &target {
            Self::Pad { footprint, pad } => Pad::parse(footprint, pad).is_some(),
            Self::Copper { id } => !id.is_nil(),
            Self::Net { index } => u32::try_from(*index).is_ok(),
        };
        valid.then_some(target).ok_or(invalid)
    }
}

/// Pads are inspection addresses, not permission to move or delete their entire footprints.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub membership: Option<usize>,
    pub pads: Vec<Pad>,
    pub items: BoardSelection,
}

impl CopperPresentation {
    /// Resolve a persistent zone net even if it has no associated routed island or pad.
    /// Requires a presentation requested with persistent IDs.
    pub fn zone_membership(&self, net: Uuid) -> Option<usize> {
        self.accepted_intent.as_ref()?.ids.get(&net).copied()
    }
}

enum ResolveError {
    Invalid(String),
    Unavailable(String),
}

impl ResolveError {
    /// Show the original diagnostic for either an invalid target or unavailable connectivity in the editor.
    fn into_message(self) -> String {
        match self {
            Self::Invalid(msg) | Self::Unavailable(msg) => msg,
        }
    }

    /// Report bad targets as invalid parameters and preserve board or connectivity failures as unavailable.
    fn into_command_error(self) -> CommandError {
        match self {
            Self::Invalid(msg) => CommandError::InvalidParams(msg),
            Self::Unavailable(msg) => CommandError::Unavailable(msg),
        }
    }
}

impl BoardView<'_> {
    /// Disambiguate a bare copper UUID before looking up connectivity. Routed objects share
    /// one ID namespace; zones have their own. An inactive zone or an isolated route still
    /// owns its ID. Return the authored net for a zone and `None` for a routed object.
    pub fn copper_target_zone_net(self, id: Uuid) -> Result<Option<Uuid>, &'static str> {
        let zone = self.zones().iter().find(|zone| zone.id == id);
        let routed = self.tracks().iter().any(|track| track.id == id)
            || self.arc_tracks().iter().any(|arc| arc.id == id)
            || self.vias().iter().any(|via| via.id == id);
        match (zone, routed) {
            (Some(_), true) => Err("Ambiguous copper UUID."),
            (Some(zone), false) => Ok(Some(zone.net)),
            (None, true) => Ok(None),
            (None, false) => Err("Unknown copper UUID."),
        }
    }

    /// Resolve connected copper for a pad or copper target (matching `BoardView::copper` and the
    /// editor's `U` action, including zones joined through the current ready fill; refusing a zone
    /// whose retained fill spans multiple disconnected components), or resolve the whole net for
    /// an explicit `Target::Net`.
    pub fn resolve_connectivity(self, target: Target) -> Result<Selection, String> {
        self.resolve_connectivity_inner(target).map_err(ResolveError::into_message)
    }

    /// Refuse teardrops board-wide, even before returning an isolated pad or copper item alone.
    /// Reject unknown or ambiguous targets; surface failed copper geometry as unavailable rather
    /// than returning a partial selection.
    fn resolve_connectivity_inner(self, target: Target) -> Result<Selection, ResolveError> {
        self.require_no_teardrops().map_err(ResolveError::Unavailable)?;
        let invalid = |msg: &str| ResolveError::Invalid(msg.into());
        let mut result = Selection::default();
        match target {
            Target::Net { index } => {
                let intent = self.project().accepted_net_memberships();
                if !intent.names.contains_key(&index) && self.net_membership_name(index).is_none() {
                    return Err(invalid("Unknown board net."));
                }
                let routed = self.copper_query_memberships(&intent).map_err(ResolveError::Unavailable)?;
                result.membership = Some(index);
                for footprint in self.footprints() {
                    for land in footprint.pads.iter().filter(|p| p.net_membership == Some(index)) {
                        result.pads.push(Pad::parse(&footprint.id, &land.number).ok_or_else(|| invalid("Invalid pad."))?.on_board(self.target.board));
                    }
                }
                let belongs = |id: &Uuid| routed.get(id) == Some(&index);
                result.items.tracks.extend(self.tracks().iter().map(|item| item.id).filter(belongs));
                result.items.arcs.extend(self.arc_tracks().iter().map(|item| item.id).filter(belongs));
                result.items.vias.extend(self.vias().iter().map(|item| item.id).filter(belongs));
                result.items.zones.extend(self.zones().iter().filter(|zone| intent.ids.get(&zone.net) == Some(&index)).map(|zone| zone.id));
                Ok(result)
            }
            Target::Pad { footprint, pad } => {
                let placement = self.footprint(&footprint).ok_or_else(|| invalid("Unknown footprint."))?;
                let land = placement.pads.iter().find(|p| p.number == pad).ok_or_else(|| invalid("Unknown pad."))?;
                // Capture one ready fill snapshot so copper islands and zone-island components agree.
                let fill = self.filled_zones().and_then(Result::ok);
                if fill.is_none() {
                    super::track::lands(self).iter().try_for_each(super::track::Land::validate_material).map_err(ResolveError::Unavailable)?;
                }
                let presentation = self.copper_presentation_with_fill(true, fill.as_deref()).map_err(ResolveError::Unavailable)?;
                let Some(&island) = presentation.copper.pads.get(&(footprint.clone(), pad.clone())) else {
                    result.membership = land.net_membership;
                    result.pads.push(Pad::parse(&footprint, &pad).ok_or_else(|| invalid("Invalid pad."))?.on_board(self.target.board));
                    return Ok(result);
                };
                self.collect_copper_island(&presentation, fill.as_deref(), Some(IslandComponent::Copper(island)), None, &mut result)?;
                Ok(result)
            }
            Target::Copper { id } => {
                let zone_net = self.copper_target_zone_net(id).map_err(invalid)?;
                // Capture one ready fill snapshot so copper islands and zone-island components agree.
                let fill = self.filled_zones().and_then(Result::ok);
                if fill.is_none() {
                    super::track::lands(self).iter().try_for_each(super::track::Land::validate_material).map_err(ResolveError::Unavailable)?;
                }
                let presentation = self.copper_presentation_with_fill(true, fill.as_deref()).map_err(ResolveError::Unavailable)?;
                if let Some(net) = zone_net {
                    let mut components = BTreeSet::new();
                    if let Some(fill) = fill.as_deref() {
                        for (z, zone) in fill.zones.iter().enumerate().filter(|(_, zone)| zone.id == id) {
                            for i in 0..zone.islands.len() {
                                if let Some(component) = zone_island_component(fill, z, i) {
                                    components.insert(component);
                                }
                            }
                        }
                    }
                    if components.len() > 1 {
                        return Err(invalid(
                            "Zone spans multiple disconnected copper islands. Pick a pad or route, or select the whole net instead.",
                        ));
                    }
                    result.items.zones.insert(id);
                    let component = components.into_iter().next();
                    self.collect_copper_island(&presentation, fill.as_deref(), component, presentation.zone_membership(net), &mut result)?;
                    return Ok(result);
                }
                let island = presentation.copper.island_for(&id).ok_or_else(|| invalid("Unknown copper UUID."))?;
                self.collect_copper_island(&presentation, fill.as_deref(), Some(IslandComponent::Copper(island)), None, &mut result)?;
                Ok(result)
            }
        }
    }

    /// Populate `result` with every pad, track, arc, via and filled zone sharing the single
    /// physical `component`, if any.
    fn collect_copper_island(
        self,
        presentation: &CopperPresentation,
        fill: Option<&Fill>,
        component: Option<IslandComponent>,
        zone_membership: Option<usize>,
        result: &mut Selection,
    ) -> Result<(), ResolveError> {
        let invalid = |msg: &str| ResolveError::Invalid(msg.into());
        let island = match component {
            Some(IslandComponent::Copper(island)) => Some(island),
            Some(IslandComponent::Floating(_)) | None => None,
        };
        result.membership = match (zone_membership, island) {
            (Some(zone_member), Some(island)) => presentation.net_memberships.get(island).copied().flatten().filter(|&m| m == zone_member),
            (None, Some(island)) => presentation.net_memberships.get(island).copied().flatten(),
            (zone_member, None) => zone_member,
        };
        if let Some(island) = island {
            for footprint in self.footprints() {
                for land in &footprint.pads {
                    if presentation.copper.pads.get(&(footprint.id.clone(), land.number.clone())) == Some(&island) {
                        result.pads.push(Pad::parse(&footprint.id, &land.number).ok_or_else(|| invalid("Invalid pad."))?.on_board(self.target.board));
                    }
                }
            }
            let in_island = |id: &Uuid| presentation.copper.island_for(id) == Some(island);
            result.items.tracks.extend(self.tracks().iter().map(|item| item.id).filter(in_island));
            result.items.arcs.extend(self.arc_tracks().iter().map(|item| item.id).filter(in_island));
            result.items.vias.extend(self.vias().iter().map(|item| item.id).filter(in_island));
        }
        if let (Some(fill), Some(component)) = (fill, component) {
            for (z, zone) in fill.zones.iter().enumerate() {
                if (0..zone.islands.len()).any(|i| zone_island_component(fill, z, i) == Some(component)) {
                    result.items.zones.insert(zone.id);
                }
            }
        }
        Ok(())
    }
}

/// Resolve the completed graph component for a retained zone island across both native and
/// browser-worker fills.
fn zone_island_component(fill: &Fill, zone: usize, island: usize) -> Option<IslandComponent> {
    fill.island_connectivity(zone, island).map(|info| info.component).or_else(|| fill.island_component(zone, island))
}

impl Session {
    /// Resolve only against the addressed board and report the revision used for the selection.
    pub(crate) fn connectivity_selection(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let source = Target::parse(&params["target"]).map_err(|msg| CommandError::InvalidParams(msg.into()))?;
        let Selection { membership, pads, items } = view.resolve_connectivity_inner(source).map_err(ResolveError::into_command_error)?;
        Ok(
            json!({"board":target.board,"revision":self.revision(),"membership":membership,"pads":pads.into_iter().map(Pad::inspect).collect::<Vec<_>>(),
            "tracks":items.tracks,"arcs":items.arcs,"vias":items.vias,"zones":items.zones}),
        )
    }
}
