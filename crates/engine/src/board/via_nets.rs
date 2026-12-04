//! Authored via intent and transient projection onto accepted physical net memberships.
use super::{
    track::{Land, Via},
    view::BoardView,
};
use crate::{
    CommandError, Project,
    nets::{ClassTarget, NetAddress, State},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Assign selected vias to one current scoped net, or return them to automatic mode.
pub const SET_VIA_NET: &str = "pcb.set_via_net";

/// Snapshot-local memberships include synthetic indices for active intent with no accepted pads.
/// These indices are never persisted and never join physically separate islands.
#[derive(Default)]
pub(crate) struct Memberships {
    pub ids: BTreeMap<Uuid, usize>,
    pub names: BTreeMap<usize, String>,
}

impl Project {
    /// Historical or foreign saved targets remain inspectable; only active local targets grant intent.
    pub fn via_net_state(&self, address: NetAddress) -> &'static str {
        if address.project != self.id || address.scope != self.net_scope() {
            return "foreign";
        }
        match self.net_registry.record(address.net).map(|r| &r.state) {
            Some(State::Active {}) => "active",
            Some(State::Ambiguous { .. }) => "ambiguous",
            Some(State::Retired { .. }) => "retired",
            None => "missing",
        }
    }

    /// Promote a current chooser target inside its eventual copper transaction; inactive targets fail.
    pub(crate) fn with_via_target(&self, value: &Value) -> Result<(Self, NetAddress), CommandError> {
        let (next, net) = self.with_promoted_net(&ClassTarget::parse(value)?)?;
        let address = NetAddress { project: next.id, scope: next.net_scope(), net };
        if next.via_net_state(address) != "active" {
            return Err(CommandError::InvalidParams("Choose an active net; unresolved identities require review.".into()));
        }
        Ok((next, address))
    }
}

/// Explicit native addresses must be present objects with non-nil identities; absence is automatic.
pub(crate) fn stored_assignment<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<NetAddress>, D::Error> {
    use serde::Deserialize;
    let address = NetAddress::deserialize(de)?;
    if address.project.is_nil() || address.scope.id.is_nil() || address.net.is_nil() {
        return Err(serde::de::Error::custom("Via net addresses require non-nil identities."));
    }
    Ok(Some(address))
}

impl BoardView<'_> {
    /// Inspect saved intent against the exact board owner without exposing mutable project access.
    pub fn via_net_state(self, address: NetAddress) -> &'static str {
        self.project().via_net_state(address)
    }

    /// Read the explicit chooser target's dimensional policy without promotion or geometry edits.
    pub fn via_target_rules(self, target: &ClassTarget) -> Result<Option<super::class_rules::Applied>, CommandError> {
        Ok(self.project().resolve_net_target(target)?.map(|r| super::class_rules::Applied {
            nets: vec![r.address],
            bindings: r.bindings,
            resolution: r.resolution,
        }))
    }

    /// Inspect authored intent independently of resolved island membership and physical pad contact.
    /// Unsupported teardrop geometry leaves derived fields null and reports its error, while
    /// retaining the authored assignment and its registry state. On boards with an authored
    /// Board Outline, `connected_to_pad` comes from the board-profile-clipped physical model
    /// instead: zone copper is omitted without a current Ready fill (a proven connection stays
    /// proven; an apparent disconnect it could heal stays unknown), and a refusal to resolve
    /// the physical geometry leaves the field null with `geometry_error`.
    pub fn inspect_vias(self) -> Vec<Value> {
        if self.vias().is_empty() {
            return Vec::new();
        }
        let membership = self.copper_with_nets();
        let pad_islands: BTreeSet<_> = membership.as_ref().map(|(copper, _)| copper.pads.values().copied().collect()).unwrap_or_default();
        let profile = match (&membership, self.authored_outline().is_empty() && self.footprint_outline().next().is_none()) {
            // The authored channel decides the whole row when it cannot resolve. Footprint-owned
            // cutouts cannot exist without an authored outline; footprint-owned outline segments
            // can, so both count towards the physical gate.
            (Err(_), _) | (Ok(_), true) => None,
            (Ok(_), false) => match self.filled_zones() {
                // A failed pour slot is an error to report, not an absence to omit: the board's
                // zone copper state is broken and the message says why, instead of silently
                // reading as a merely unfilled board.
                Some(Err(message)) => Some(Err(message)),
                other => {
                    let fill = other.and_then(Result::ok);
                    Some(super::track::profile_pad_connections(self, fill.as_deref(), || Ok(())))
                }
            },
        };
        self.vias()
            .iter()
            .map(|via| {
                let mut value = via.inspect();
                value["assignment_mode"] = json!(if via.net_assignment.is_some() { "explicit" } else { "automatic" });
                value["net_state"] = json!(via.net_assignment.map(|a| self.project().via_net_state(a)).unwrap_or("automatic"));
                match &membership {
                    Ok((copper, nets)) => {
                        value["net"] = json!(nets.get(&via.id));
                        value["connected_to_pad"] = match &profile {
                            Some(Ok(answers)) => match answers.get(&via.id) {
                                Some(Some(true)) => json!(true),
                                Some(Some(false)) => json!(false),
                                // Unknown includes both boundary ambiguity and, without a current
                                // fill, a disconnect that unseen zone copper could heal.
                                _ => Value::Null,
                            },
                            Some(Err(message)) => {
                                value["geometry_error"] = json!(message);
                                Value::Null
                            }
                            None => json!(copper.vias.get(&via.id).is_some_and(|island| pad_islands.contains(island))),
                        };
                    }
                    Err(error) => {
                        value["net"] = Value::Null;
                        value["connected_to_pad"] = Value::Null;
                        value["geometry_error"] = json!(error);
                    }
                }
                value
            })
            .collect()
    }
}

/// Give a via placed without a chosen net the net of the authored zones containing its centre.
/// A through via spans every copper layer, so a zone on any copper layer counts. Copper the via
/// already touches decides first: when it has a net, the via stays automatic. One distinct active
/// zone net becomes a retained assignment. Different nets, or a zone whose net is not active,
/// refuse the placement, naming each net with its UUID and showing the `target` form that
/// chooses one explicitly. Returns the assigned address, or `None` when the via stays automatic.
pub(super) fn inherit_zone_net(next: &mut Project, via: Uuid) -> Result<Option<NetAddress>, CommandError> {
    let Some(placed) = next.board.vias.iter().find(|v| v.id == via).cloned() else {
        return Ok(None);
    };
    let at = placed.at;
    let nets: BTreeSet<Uuid> = next.board.zones.iter().filter(|zone| zone.contains(at)).map(|zone| zone.net).collect();
    if nets.is_empty() {
        return Ok(None);
    }
    let target = next.board_target().ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let view = next.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    // Copper whose membership cannot be resolved keeps the automatic result: zones never guess.
    // Only a via that touches copper needs the board's islands to learn that copper's net.
    let Ok(touches) = super::track::via_touches_copper(view, &placed) else {
        return Ok(None);
    };
    if touches {
        let Ok((_, contacted)) = view.copper_with_nets() else {
            return Ok(None);
        };
        if contacted.contains_key(&via) {
            return Ok(None);
        }
    }
    let rows = next.inspect_net_registry().unwrap_or(Value::Null);
    // Registry records keep no name, so a retired or ambiguous net (no current network row) is
    // identified by its UUID alone; its former name is not recoverable without inference.
    let name = |net: Uuid| {
        rows["nets"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == json!(net)))
            .and_then(|row| row["name"].as_str())
            .filter(|name| !name.is_empty())
            .map_or_else(|| format!("net {net}"), |name| format!("{name} (net {net})"))
    };
    if let Some(&net) = nets.iter().find(|&&net| next.zone_net_state(net) != "active") {
        return Err(CommandError::InvalidParams(format!(
            "A zone here has a net that is {}; choose the via net explicitly: {}",
            next.inactive_net_detail(net),
            target_hint(next, "<an active net ID>")
        )));
    }
    let mut nets = nets.into_iter();
    let (Some(net), None) = (nets.next(), nets.next()) else {
        let names: Vec<_> =
            next.board.zones.iter().filter(|zone| zone.contains(at)).map(|zone| name(zone.net)).collect::<BTreeSet<_>>().into_iter().collect();
        return Err(CommandError::InvalidParams(format!(
            "Zones of several nets contain this point ({}); choose the via net: {}",
            names.join(", "),
            target_hint(next, "<one of these net IDs>")
        )));
    };
    let address = NetAddress { project: next.id, scope: next.net_scope(), net };
    let board = std::sync::Arc::make_mut(&mut next.board);
    if let Some(placed) = board.vias.iter_mut().find(|v| v.id == via) {
        placed.net_assignment = Some(address);
    }
    Ok(Some(address))
}

/// Tell a caller refused by [`inherit_zone_net`] how to name the via net: `pcb.add_via` takes it
/// only as `target`, never as a `net` parameter. The persistent form is filled with this project
/// and its current net scope; `net` is the placeholder for the net UUID the caller picks.
fn target_hint(project: &Project, net: &str) -> String {
    let persistent = json!({"kind": "persistent", "project": project.id, "scope": project.net_scope(), "net": net});
    format!(
        "pass `target` to `pcb.add_via` as {persistent} (or a derived {{\"kind\":\"derived\",\"anchor\":...}} target), or pick the net with the ribbon's Via net button, then place the via again."
    )
}

/// One node's intrinsic intent: pad membership or an active authored via target, never a name.
pub(super) fn node_membership(
    project: &Project,
    lands: &[Land],
    tracks: &[super::track::Track],
    vias: &[Via],
    memberships: &Memberships,
) -> Vec<Option<usize>> {
    node_membership_with_arcs(project, super::track::CopperItems { lands, tracks, vias, arcs: &[] }, memberships)
}

/// Resolve intrinsic net intent from schematic or board-owned assignments independently of contacts.
pub(super) fn node_membership_with_arcs(project: &Project, items: super::track::CopperItems<'_>, memberships: &Memberships) -> Vec<Option<usize>> {
    let accepted = project.board.baseline.as_ref().map(|b| b.terminal_net_index());
    let graph = accepted.is_none().then(|| project.electrical_connectivity());
    let jumpers = project.board_target().and_then(|target| project.board_view(target)).map(super::pad_groups::accepted_jumpers);
    let local = &project.board.local_nets;
    items
        .lands
        .iter()
        .map(|land| {
            let pad = super::Pad::parse(&land.key.0, &land.key.1)?;
            if let Some((member, _)) = local.pad(pad) {
                return Some(member);
            }
            let assigned = project.board.component_pin_for(pad).and_then(|(component, terminal)| {
                if let Some(accepted) = &accepted {
                    accepted.get(&(component, terminal)).copied()
                } else {
                    graph.as_ref()?.net_index_for(project.component_terminal(component, terminal)?)
                }
            });
            assigned.or_else(|| jumpers.as_ref()?.get(&pad.footprint)?.iter().find(|set| set.pads.contains(pad.number.as_str())).map(|set| set.net))
        })
        .chain(items.tracks.iter().map(|track| local.copper(track.id)))
        .chain(items.vias.iter().map(|via| {
            if let Some(address) = via.net_assignment {
                (project.via_net_state(address) == "active").then(|| memberships.ids.get(&address.net).copied()).flatten()
            } else {
                local.copper(via.id)
            }
        }))
        .chain(items.arcs.iter().map(|arc| local.copper(arc.id)))
        .collect()
}

#[cfg(test)]
mod tests;
