//! Snapshot-local, whole-net selection, independent of the display and asynchronous pour cache.
use super::{Pad, clipboard::BoardSelection, track::CopperPresentation, view::BoardView};
use crate::{CommandError, Session};
use serde::Deserialize;
use serde_json::{Value, json};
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

    /// Select by accepted membership, never a display name. Use authored contacts like board
    /// queries, so a pending, suppressed or completed pour selects the same authored objects.
    pub fn resolve_connectivity(self, target: Target) -> Result<Selection, String> {
        self.resolve_connectivity_inner(target).map_err(ResolveError::into_message)
    }

    /// Refuse teardrops board-wide, even before returning an unassigned pad alone. Reject unknown
    /// or ambiguous targets and copper without a unique net; surface failed copper queries as
    /// unavailable rather than returning a partial selection.
    fn resolve_connectivity_inner(self, target: Target) -> Result<Selection, ResolveError> {
        self.require_no_teardrops().map_err(ResolveError::Unavailable)?;
        let invalid = |msg: &str| ResolveError::Invalid(msg.into());
        let mut result = Selection::default();
        let pad_member = if let Target::Pad { footprint, pad } = &target {
            let placement = self.footprint(footprint).ok_or_else(|| invalid("Unknown footprint."))?;
            let land = placement.pads.iter().find(|p| p.number == *pad).ok_or_else(|| invalid("Unknown pad."))?;
            let Some(member) = land.net_membership else {
                result.pads.push(Pad::parse(footprint, pad).ok_or_else(|| invalid("Invalid pad."))?.on_board(self.target.board));
                return Ok(result);
            };
            Some(member)
        } else {
            None
        };
        let zone_net = match &target {
            Target::Copper { id } => self.copper_target_zone_net(*id).map_err(invalid)?,
            _ => None,
        };
        let intent = self.project().accepted_net_memberships();
        let routed = self.copper_query_memberships(&intent).map_err(ResolveError::Unavailable)?;
        let member = match target {
            Target::Net { index } => {
                if !intent.names.contains_key(&index) && self.net_membership_name(index).is_none() {
                    return Err(invalid("Unknown board net."));
                }
                index
            }
            Target::Copper { id } => match zone_net {
                Some(net) => intent.ids.get(&net),
                None => routed.get(&id),
            }
            .copied()
            .ok_or_else(|| invalid("Unknown copper or no unambiguous net."))?,
            Target::Pad { .. } => pad_member.ok_or_else(|| invalid("Unknown pad."))?,
        };
        result.membership = Some(member);
        for footprint in self.footprints() {
            for land in footprint.pads.iter().filter(|p| p.net_membership == Some(member)) {
                result.pads.push(Pad::parse(&footprint.id, &land.number).ok_or_else(|| invalid("Invalid pad."))?.on_board(self.target.board));
            }
        }
        let belongs = |id: &Uuid| routed.get(id) == Some(&member);
        result.items.tracks.extend(self.tracks().iter().map(|item| item.id).filter(belongs));
        result.items.arcs.extend(self.arc_tracks().iter().map(|item| item.id).filter(belongs));
        result.items.vias.extend(self.vias().iter().map(|item| item.id).filter(belongs));
        result.items.zones.extend(self.zones().iter().filter(|zone| intent.ids.get(&zone.net) == Some(&member)).map(|zone| zone.id));
        Ok(result)
    }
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
