//! Authored via intent and transient projection onto accepted physical net memberships.
use super::{
    fill::{FillObservation, SlotStamp},
    track::{Land, Via},
    view::BoardView,
};
use crate::{
    CommandError, Project, Session,
    nets::{ClassTarget, NetAddress, State},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Weak};
use uuid::Uuid;

/// Assign selected vias to one current scoped net, or return them to automatic mode.
pub const SET_VIA_NET: &str = "pcb.set_via_net";

/// Resolve selected vias' physical contacts after clipping copper to the Board Outline.
pub const INSPECT_VIA_CONTACTS: &str = "pcb.inspect_via_contacts";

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
        let records = &self.net_registry.records;
        match records.binary_search_by_key(&address.net, |record| record.id).ok().map(|i| &records[i].state) {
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
    /// Each via reports its authored `protection` (null follows the board default) and the
    /// `effective_protection` it is manufactured with (null when unspecified).
    /// Unsupported teardrop geometry leaves derived fields null and reports its error, while
    /// retaining the authored assignment and its registry state. Use `pcb.inspect_via_contacts`
    /// to account for board-profile clipping and current poured copper.
    pub fn inspect_vias(self) -> Vec<Value> {
        if self.vias().is_empty() {
            return Vec::new();
        }
        self.inspect_routed().vias
    }

    /// Inspect tracks, circular arcs and vias with their resolved copper nets from one island
    /// pass, so a board inspection resolves connectivity once. Each record gains `net` (the
    /// island's display net or null), `net_id`, `net_status` and `connected_to_pad`; vias also
    /// report `assignment_mode` and `net_state`. `net_id` is the active persistent net of the
    /// same island membership that names `net`, or null when `net` is null, that membership has
    /// no single active persistent net (board-local nets never do), or the net's accepted name
    /// differs from `net`. `net_status` is `resolved` when `net` is set,
    /// `conflict` when the island's contacts name two or more nets, `unresolved` when an
    /// explicit via assignment on it targets an inactive net, and `none` when it reaches no net.
    /// Unsupported geometry such as teardrops leaves the derived fields null, sets `net_status`
    /// to `geometry_error` and reports the error, while keeping every authored field.
    /// A board with no routed copper resolves nothing.
    pub fn inspect_routed(self) -> RoutedInspection {
        self.inspect_routed_from(self.filled_zones().and_then(Result::ok).as_deref())
    }

    /// Project the exact fill observation used to key a paged inspection, without rereading the slot.
    pub(crate) fn inspect_routed_from(self, fill: Option<&super::fill::Fill>) -> RoutedInspection {
        let (tracks, arcs, vias) = (self.tracks(), self.arc_tracks(), self.vias());
        if tracks.is_empty() && arcs.is_empty() && vias.is_empty() {
            return RoutedInspection::default();
        }
        match self.copper_presentation_from(fill) {
            Ok(p) => {
                let net = super::track::NetPresentation {
                    names: p.names,
                    net_memberships: p.net_memberships,
                    net_ids: p.net_ids,
                    net_gaps: p.net_gaps,
                    routed_gaps: p.routed_gaps,
                    routed_members: p.routed_members,
                    accepted_intent: p.accepted_intent,
                };
                self.inspect_routed_with_contacts(Ok((&p.copper, &net)))
            }
            Err(error) => self.inspect_routed_with_contacts(Err(&error)),
        }
    }

    /// Project tracks, circular arcs and vias from snapshot-local contacts, or preserve authored
    /// intent and the geometry error.
    pub(super) fn inspect_routed_with_contacts(
        self,
        membership: Result<(&super::track::Copper, &super::track::NetPresentation), &str>,
    ) -> RoutedInspection {
        let (tracks, arcs, vias) = (self.tracks(), self.arc_tracks(), self.vias());
        if tracks.is_empty() && arcs.is_empty() && vias.is_empty() {
            return RoutedInspection::default();
        }
        let pad_islands: BTreeSet<_> = membership.as_ref().map(|(copper, _)| copper.pads.values().copied().collect()).unwrap_or_default();
        let net_ids = membership
            .as_ref()
            .ok()
            .filter(|(_, p)| !p.routed_members.is_empty())
            .map(|(_, p)| persistent_net_ids(self.project(), p.accepted_intent.as_ref()))
            .unwrap_or_default();
        let resolve = |mut value: Value, id: Uuid| {
            match &membership {
                Ok((copper, presentation)) => {
                    let net = presentation.names.get(&id);
                    value["net"] = json!(net);
                    // The ID must name the same net as the display name; otherwise report none.
                    let net_id = presentation
                        .routed_members
                        .get(&id)
                        .and_then(|member| net_ids.get(member))
                        .filter(|(_, name)| net.is_some_and(|net| net == name))
                        .map(|(id, _)| *id);
                    value["net_id"] = json!(net_id);
                    value["net_status"] = json!(match (net, presentation.net_gaps.get(&id)) {
                        (Some(_), _) => "resolved",
                        (None, Some(gap)) => gap.as_str(),
                        (None, None) => "none",
                    });
                    value["connected_to_pad"] = json!(copper.island_for(&id).is_some_and(|island| pad_islands.contains(&island)));
                }
                Err(error) => {
                    value["net"] = Value::Null;
                    value["net_id"] = Value::Null;
                    value["net_status"] = json!("geometry_error");
                    value["connected_to_pad"] = Value::Null;
                    value["geometry_error"] = json!(error);
                }
            }
            value
        };
        RoutedInspection {
            tracks: tracks.iter().map(|track| resolve(track.inspect(), track.id)).collect(),
            arcs: arcs.iter().map(|arc| resolve(json!(arc), arc.id)).collect(),
            vias: vias
                .iter()
                .map(|via| {
                    let mut value = via.inspect();
                    value["assignment_mode"] = json!(if via.net_assignment.is_some() { "explicit" } else { "automatic" });
                    value["net_state"] = json!(via.net_assignment.map(|a| self.project().via_net_state(a)).unwrap_or("automatic"));
                    value["protection"] = json!(via.protection);
                    value["effective_protection"] = json!(self.via_protection(via));
                    resolve(value, via.id)
                })
                .collect(),
        }
    }

    /// Answer `connected_to_pad` from copper clipped to the resolved Board Outline, preserving
    /// unknown contact and reporting any geometry failure in the row.
    fn apply_profile_contacts(value: &mut Value, via: Uuid, contacts: &ContactReport) {
        match contacts {
            Ok(answers) => {
                value["connected_to_pad"] = match answers.get(&via) {
                    Some(Some(true)) => json!(true),
                    Some(Some(false)) => json!(false),
                    // Unknown includes boundary ambiguity and, without a current fill, a
                    // disconnect that unseen zone copper could heal.
                    _ => Value::Null,
                };
            }
            Err(message) => {
                value["connected_to_pad"] = Value::Null;
                value["geometry_error"] = json!(message);
            }
        }
    }

    /// Reuse a physical via-contact report for the same board, part definitions and captured
    /// fill slot. Pending and suppressed pours both omit zone copper from the calculation.
    fn profile_contact_report(self, capture: &FillObservation) -> ContactReport {
        let project = self.project();
        let board = Arc::downgrade(&project.board);
        let components = Arc::downgrade(&project.components);
        let observation = match capture {
            FillObservation::Pending | FillObservation::Suppressed => ContactFill::Absent,
            FillObservation::Failed { stamp, .. } => ContactFill::Failed(stamp.clone()),
            FillObservation::Ready { stamp, .. } => ContactFill::Ready(stamp.clone()),
        };
        let mut cache = project.via_contacts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) =
            cache.as_ref().filter(|cached| cached.board.ptr_eq(&board) && cached.components.ptr_eq(&components) && cached.observation == observation)
        {
            return cached.report.clone();
        }
        let report = match capture {
            FillObservation::Ready { fill, .. } => super::track::profile_pad_connections(self, Some(fill), || Ok(())),
            FillObservation::Failed { message, .. } => Err(message.clone()),
            FillObservation::Pending | FillObservation::Suppressed => super::track::profile_pad_connections(self, None, || Ok(())),
        }
        .map(Arc::new);
        *cache = Some(ViaContactCache { board, components, observation, report: report.clone() });
        report
    }
}

impl Session {
    /// Answer the selected vias against one captured board and zone fill. Ordinary project
    /// inspection continues to use its authored island projection and never runs this query.
    pub(crate) fn inspect_via_contacts(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let vias = super::track::ids(params, "vias", |id| view.vias().binary_search_by_key(id, |via| via.id).is_ok())?;
        let (_, fill) = view.observe_zone_fill();
        let fill_state = match &fill {
            FillObservation::Pending => "pending",
            FillObservation::Suppressed => "suppressed",
            FillObservation::Ready { .. } => "ready",
            FillObservation::Failed { .. } => "failed",
        };
        let contacts = view.profile_contact_report(&fill);
        let rows: Vec<_> = vias
            .into_iter()
            .map(|via| {
                let mut row = json!({"id":via});
                BoardView::apply_profile_contacts(&mut row, via, &contacts);
                row
            })
            .collect();
        Ok(json!({"revision":self.revision(),"board":target.board,"fill_state":fill_state,"vias":rows}))
    }
}

/// One physical via-contact report: every via's definite, disconnected or unknown pad contact.
pub(crate) type ContactReport = Result<Arc<BTreeMap<Uuid, Option<bool>>>, String>;

/// Which fill observation a retained physical via-contact report was computed from. Completed
/// observations retain the slot's identity without retaining the fill itself.
#[derive(Debug, PartialEq)]
enum ContactFill {
    Absent,
    Failed(SlotStamp),
    Ready(SlotStamp),
}

/// One cached physical via-contact report with the board allocation and fill observation it
/// was computed from, so only an unchanged snapshot and observation can reuse it.
#[derive(Debug)]
pub(crate) struct ViaContactCache {
    board: Weak<crate::Board>,
    components: Weak<BTreeMap<u64, crate::PartInstance>>,
    observation: ContactFill,
    report: ContactReport,
}

/// Map each naming membership index to its active persistent net and that net's accepted name,
/// keeping only memberships that exactly one active net claims.
///
/// When board intent was the accepted memberships (board-local nets or explicit via
/// assignments), the presentation keeps that very table, so the lookup uses the key that
/// produced the name rather than a recomputed one. Otherwise board intent was empty and copper
/// was named by raw baseline or schematic net indices. The accepted memberships alias a record
/// to that same raw index only when the record's terminals resolve to it alone; unaliased
/// records get indices past every raw net and board-local nets use a separate reserved range,
/// so neither can match. Callers still require the accepted name to equal the display name.
pub(super) fn persistent_net_ids(project: &Project, accepted_intent: Option<&Memberships>) -> BTreeMap<usize, (Uuid, String)> {
    let recomputed;
    let intent = match accepted_intent {
        Some(intent) => intent,
        None => {
            recomputed = project.accepted_net_memberships();
            &recomputed
        }
    };
    let mut claims = BTreeMap::<usize, Vec<Uuid>>::new();
    for (&net, &member) in &intent.ids {
        claims.entry(member).or_default().push(net);
    }
    claims
        .into_iter()
        .filter_map(|(member, nets)| match nets[..] {
            [net] => Some((member, (net, intent.names.get(&member)?.clone()))),
            _ => None,
        })
        .collect()
}

/// Board inspection rows for routed copper, each carrying its resolved net; see
/// [`BoardView::inspect_routed`].
#[derive(Default)]
pub struct RoutedInspection {
    /// Straight track records in stable ID order.
    pub tracks: Vec<Value>,
    /// Circular arc track records in stable ID order.
    pub arcs: Vec<Value>,
    /// Via records in stable ID order.
    pub vias: Vec<Value>,
}

/// One net a caller may choose for a via placed where authored zones of several nets, or a zone
/// of an inactive net, contain the point. Only active nets are offered.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ZoneNetChoice {
    /// The persistent `target` that `pcb.add_via` takes to choose this net.
    pub target: ClassTarget,
    /// The net's current name, or `None` when it has none.
    pub name: Option<String>,
    /// One entry per copper layer of each authored zone of this net containing the point.
    /// Zones are visited in board order and layers in each zone's stored order. The same
    /// zone ID appears in multiple entries when the zone spans multiple layers.
    pub zones: Vec<ChoiceZone>,
}

/// An authored zone offered by a [`ZoneNetChoice`] and the copper layer it lies on.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ChoiceZone {
    /// The zone's persistent ID.
    pub zone: Uuid,
    /// The zone's copper layer ID.
    pub layer: Uuid,
    /// The copper layer's current name.
    pub layer_name: String,
}

/// Give a via placed without a chosen net the net of the authored zones containing its centre.
/// A through via spans every copper layer, so a zone on any copper layer counts. Copper the via
/// already touches decides first: when it has a net, the via stays automatic. One distinct active
/// zone net becomes a retained assignment. Different nets, or a zone whose net is not active,
/// refuse the placement, naming each net with its UUID and showing the `target` form that
/// chooses one explicitly. When any active net is among them, the refusal is
/// [`CommandError::ChooseViaNet`], carrying one typed choice per active net. On a board with straight via teardrops the touched copper's net
/// cannot be resolved yet, so a via that touches copper inside a zone is refused the same way
/// rather than saved without a net; a via that touches no copper still takes the zone's net.
/// Returns the assigned address, or `None` when the via stays automatic.
pub(super) fn inherit_zone_net(next: &mut Project, via: Uuid) -> Result<Option<NetAddress>, CommandError> {
    let Some(placed) = next.board.vias.iter().find(|v| v.id == via).cloned() else {
        return Ok(None);
    };
    let at = placed.at;
    let nets: BTreeSet<Uuid> = next
        .board
        .zones
        .iter()
        .filter(|zone| zone.contains(at) && zone.layers.iter().any(|&layer| placed.reaches(layer)))
        .map(|zone| zone.net)
        .collect();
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
        // Island membership refuses boards with teardrops; do not turn that into no net.
        if !view.teardrops().is_empty() {
            return Err(CommandError::InvalidParams(format!(
                "This via touches copper inside a zone on a board with straight via teardrops, where the copper's net cannot be resolved yet; choose the via net explicitly: {}",
                target_hint(next, "<an active net ID>")
            )));
        }
        let Ok((_, contacted)) = view.copper_with_nets() else {
            return Ok(None);
        };
        if contacted.contains_key(&via) {
            return Ok(None);
        }
    }
    let layers: BTreeMap<Uuid, String> = view.layers().into_iter().map(|layer| (layer.id, layer.name)).collect();
    let rows = next.inspect_net_registry().unwrap_or(Value::Null);
    // Registry records keep no name, so a retired or ambiguous net (no current network row) is
    // identified by its UUID alone; its former name is not recoverable without inference.
    let registry_name = |net: Uuid| {
        rows["nets"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == json!(net)))
            .and_then(|row| row["name"].as_str())
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    };
    let name = |net: Uuid| registry_name(net).map_or_else(|| format!("net {net}"), |name| format!("{name} (net {net})"));
    let message = if let Some(&net) = nets.iter().find(|&&net| next.zone_net_state(net) != "active") {
        format!(
            "A zone here has a net that is {}; choose the via net explicitly: {}",
            next.inactive_net_detail(net),
            target_hint(next, "<an active net ID>")
        )
    } else if nets.len() > 1 {
        let names: Vec<_> = nets.iter().map(|&net| name(net)).collect::<BTreeSet<_>>().into_iter().collect();
        format!(
            "Zones of several nets contain this point ({}); choose the via net: {}",
            names.join(", "),
            target_hint(next, "<one of these net IDs>")
        )
    } else {
        String::new()
    };
    let Some(&net) = nets.first().filter(|_| message.is_empty()) else {
        let choices = zone_net_choices(next, &placed, &layers, registry_name);
        return Err(if choices.is_empty() { CommandError::InvalidParams(message) } else { CommandError::ChooseViaNet { message, choices } });
    };
    let address = NetAddress { project: next.id, scope: next.net_scope(), net };
    let board = std::sync::Arc::make_mut(&mut next.board);
    if let Some(placed) = board.vias.iter_mut().find(|v| v.id == via) {
        placed.net_assignment = Some(address);
    }
    Ok(Some(address))
}

/// The active nets of the authored zones that contain `via` on a layer it reaches, in net ID order,
/// each with its persistent target, current name and one entry per such layer of each zone. Retired, missing and ambiguous nets
/// are never offered, so a stale or unresolved identity cannot be chosen.
fn zone_net_choices(
    project: &Project,
    via: &super::track::Via,
    layers: &BTreeMap<Uuid, String>,
    name: impl Fn(Uuid) -> Option<String>,
) -> Vec<ZoneNetChoice> {
    let mut choices = BTreeMap::<Uuid, ZoneNetChoice>::new();
    let reached = |zone: &super::zones::Zone| zone.contains(via.at) && zone.layers.iter().any(|&layer| via.reaches(layer));
    for zone in project.board.zones.iter().filter(|zone| reached(zone) && project.zone_net_state(zone.net) == "active") {
        let choice = choices.entry(zone.net).or_insert_with(|| ZoneNetChoice {
            target: ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: zone.net },
            name: name(zone.net),
            zones: Vec::new(),
        });
        choice.zones.extend(zone.layers.iter().copied().filter(|&layer| via.reaches(layer)).map(|layer| ChoiceZone {
            zone: zone.id,
            layer,
            layer_name: layers.get(&layer).cloned().unwrap_or_default(),
        }));
    }
    choices.into_values().collect()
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

#[cfg(test)]
mod routed_tests;
