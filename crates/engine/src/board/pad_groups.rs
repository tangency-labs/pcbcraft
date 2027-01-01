//! Footprint-local intent for conductive ties and connections inside the component.

use super::{definition::RectPad, track::CopperPresentation, view::BoardView};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod connectivity;

const MAX_GROUPS: usize = 128;
const MAX_MEMBERS: usize = 128;

/// The stable ID and installed pad addresses of one local connection group.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub pads: Vec<String>,
}

/// Check references before saving or applying any group. A pad may have an internal
/// connection and an intentional copper tie, but it cannot bridge two distinct tie groups.
pub(super) fn validate(pads: &[RectPad], ties: &[Group], jumpers: &[Group]) -> Result<(), String> {
    if ties.is_empty() && jumpers.is_empty() {
        return Ok(());
    }
    let addresses: BTreeSet<_> = pads.iter().map(|pad| pad.number.as_str()).collect();
    validate_groups(ties, &addresses, "net-tie", true)?;
    validate_groups(jumpers, &addresses, "internal jumper", false)
}

/// Require distinct physical pads per tie while permitting named jumper groups to overlap.
fn validate_groups(groups: &[Group], addresses: &BTreeSet<&str>, name: &str, disjoint: bool) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    let mut assigned = BTreeSet::new();
    if groups.len() > MAX_GROUPS {
        return Err(format!("a footprint can contain at most {MAX_GROUPS} {name} groups"));
    }
    for group in groups {
        if !super::definition::valid_id(&group.id) || !ids.insert(&group.id) {
            return Err(format!("invalid or duplicate {name} group ID"));
        }
        let mut local = BTreeSet::new();
        if !(2..=MAX_MEMBERS).contains(&group.pads.len()) || group.pads.iter().any(|pad| !addresses.contains(pad.as_str()) || !local.insert(pad)) {
            return Err(format!("{name} group {:?} must contain 2–{MAX_MEMBERS} distinct existing pads", group.id));
        }
        if disjoint && local.into_iter().any(|pad| !assigned.insert(pad)) {
            return Err(format!("{name} group {:?} shares a pad with another {name} group", group.id));
        }
    }
    Ok(())
}

/// Resolve the actual locally placed land on this physical face, including omissions.
pub(crate) fn face_land(pad: &RectPad, side: super::user_artwork::LocalSide) -> Option<super::view::PadLand> {
    use super::{
        definition::CopperBinding,
        padstack::{CopperSelector, LayerFeature},
        user_artwork::LocalSide,
    };
    if side == LocalSide::Opposite && pad.copper != CopperBinding::AllCopper {
        return None;
    }
    let selector = if side == LocalSide::Mounting { CopperSelector::Mounting } else { CopperSelector::Opposite };
    match pad.pad_stack.as_ref().and_then(|stack| stack.copper.iter().find(|entry| entry.layer == selector)) {
        Some(entry) => match &entry.feature {
            LayerFeature::Omitted => None,
            LayerFeature::Shape { land } => land.place(pad.center, &|p| p),
        },
        None => {
            let legacy = (side == LocalSide::Opposite).then_some(pad.opposite_copper.as_deref()).flatten();
            Some(legacy.cloned().unwrap_or_else(|| pad.land()).place(pad.center, &|p| p))
        }
    }
}

/// Resolve contacts only against lands present on the artwork's physical face.
pub(crate) fn face_land_contacts<'a>(
    definition: &'a super::definition::FootprintDefinition,
    side: super::user_artwork::LocalSide,
    copper: &super::geometry::Contour,
) -> Vec<&'a str> {
    definition.pads.iter().filter_map(|pad| copper.touches(&face_land(pad, side)?.contour()).then_some(pad.number.as_str())).collect()
}

/// Check the stored owner references. Installed contact is checked against the resolved copper face.
pub(super) fn validate_copper_owners(definition: &super::definition::FootprintDefinition) -> Result<(), String> {
    use super::user_artwork::{CopperOwner, LayerRef};
    for artwork in &definition.layer_artwork {
        let LayerRef::Copper { owner, .. } = artwork.layer() else { continue };
        match owner {
            CopperOwner::Pad { number } if definition.pads.iter().any(|pad| pad.number == *number) => {}
            CopperOwner::NetTie { id } if definition.net_ties.iter().any(|group| group.id == *id) => {}
            _ => return Err("footprint copper artwork names an unknown pad or net-tie group".into()),
        }
    }
    Ok(())
}

/// One internally connected set, proven to belong to a single accepted net.
pub(super) struct JumperSet<'a> {
    pub(super) net: usize,
    pub(super) pads: BTreeSet<&'a str>,
    group_count: usize,
}

/// One connected component of overlapping internal jumper groups on a footprint definition.
pub(super) struct JumperComponent<'a> {
    /// Sorted group IDs belonging to this connected component.
    pub(super) groups: Vec<&'a str>,
    /// All pad numbers belonging to this connected component, in canonical sorted order.
    pub(super) pads: BTreeSet<&'a str>,
}

/// Partition overlapping jumper groups into connected components so shared pads are evaluated
/// across every group they belong to.
pub(super) fn jumper_components<'a>(groups: &'a [Group]) -> Vec<JumperComponent<'a>> {
    let mut by_pad = BTreeMap::<&str, Vec<usize>>::new();
    for (index, group) in groups.iter().enumerate() {
        for pad in &group.pads {
            by_pad.entry(pad.as_str()).or_default().push(index);
        }
    }
    let mut visited = vec![false; groups.len()];
    let mut components = Vec::new();
    for first in 0..groups.len() {
        if std::mem::replace(&mut visited[first], true) {
            continue;
        }
        let mut pending = vec![first];
        let mut group_ids = Vec::new();
        let mut pads = BTreeSet::new();
        while let Some(index) = pending.pop() {
            group_ids.push(groups[index].id.as_str());
            for pad in &groups[index].pads {
                if pads.insert(pad.as_str()) {
                    for &neighbor in by_pad.get(pad.as_str()).into_iter().flatten() {
                        if !std::mem::replace(&mut visited[neighbor], true) {
                            pending.push(neighbor);
                        }
                    }
                }
            }
        }
        group_ids.sort_unstable();
        components.push(JumperComponent { groups: group_ids, pads });
    }
    components
}

/// Resolve overlapping groups together so a shared pad cannot propagate conflicting nets.
pub(super) fn jumper_sets<'a>(groups: &'a [Group], net_of: impl Fn(&str) -> Option<usize>) -> Vec<JumperSet<'a>> {
    jumper_components(groups)
        .into_iter()
        .filter_map(|component| {
            let group_count = component.groups.len();
            let mut nets = component.pads.iter().filter_map(|pad| net_of(pad));
            let net = nets.next()?;
            nets.all(|member| member == net).then_some(JumperSet { net, pads: component.pads, group_count })
        })
        .collect()
}

/// Project only jumper-bearing footprints on the board addressed by the accepted baseline.
pub(super) fn accepted_jumpers(view: BoardView<'_>) -> BTreeMap<u64, Vec<JumperSet<'_>>> {
    let board = &view.project().board;
    if !board.definitions.values().any(|definition| !definition.jumper_groups.is_empty()) || !view.has_accepted_connectivity() {
        return BTreeMap::new();
    }
    let Some(baseline) = &board.baseline else { return BTreeMap::new() };
    let nets = baseline.terminal_net_index();
    board
        .footprints()
        .iter()
        .filter_map(|footprint| {
            let groups = &board.definition_for(footprint)?.jumper_groups;
            if groups.is_empty() {
                return None;
            }
            let terminals = footprint.terminals_by_pad();
            let sets = jumper_sets(groups, |pad| nets.get(&(footprint.component, *terminals.get(pad)?)).copied());
            Some((footprint.id, sets))
        })
        .collect()
}

/// Find candidates through the selected terminals, then retain all accepted assignments
/// for those candidates so an unselected net can still disprove a jumper set.
pub(super) async fn accepted_jumpers_for_nets<'a, const COOPERATIVE: bool>(
    view: BoardView<'a>,
    selected: &[usize],
) -> BTreeMap<u64, Vec<JumperSet<'a>>> {
    let board = &view.project().board;
    let Some(baseline) = &board.baseline else { return BTreeMap::new() };
    let mut candidates = BTreeMap::new();
    for &index in selected {
        let Some(net) = baseline.nets.get(index) else { continue };
        for terminal in &net.terminals {
            if COOPERATIVE {
                super::work::yield_unit().await;
            }
            if candidates.contains_key(&terminal.component) {
                continue;
            }
            let Some(footprint) = board.footprint_for_part_instance(terminal.component) else { continue };
            let Some(definition) = board.definition_for(footprint).filter(|d| !d.jumper_groups.is_empty()) else { continue };
            candidates.insert(terminal.component, (footprint, &definition.jumper_groups, footprint.terminals_by_pad()));
        }
    }
    if candidates.is_empty() {
        return BTreeMap::new();
    }
    let mut nets = BTreeMap::new();
    for (index, net) in baseline.nets.iter().enumerate() {
        for terminal in &net.terminals {
            if COOPERATIVE {
                super::work::yield_unit().await;
            }
            if candidates.contains_key(&terminal.component) {
                nets.insert((terminal.component, terminal.terminal.as_str()), index);
            }
        }
    }
    let mut result = BTreeMap::new();
    for (component, (footprint, groups, terminals)) in candidates {
        if COOPERATIVE {
            super::work::yield_unit().await;
        }
        let sets = jumper_sets(groups, |pad| nets.get(&(component, *terminals.get(pad)?)).copied())
            .into_iter()
            .filter(|set| selected.binary_search(&set.net).is_ok())
            .collect();
        result.insert(footprint.id, sets);
    }
    result
}

/// Require a single accepted net for each connected set of internal jumpers.
fn check_jumpers(footprint: u64, groups: &[Group], verified: &BTreeMap<u64, Vec<JumperSet<'_>>>) -> Result<(), String> {
    let proven = verified.get(&footprint).into_iter().flatten().map(|set| set.group_count).sum::<usize>();
    if proven == groups.len() {
        Ok(())
    } else {
        Err(format!(
            "Internal jumper pads on footprint {footprint} need one accepted net per connected group. Check for missing or conflicting net assignments."
        ))
    }
}

pub(super) fn has_pad_copper(definition: &super::definition::FootprintDefinition) -> bool {
    use super::user_artwork::{CopperOwner, LayerRef};
    definition.layer_artwork.iter().any(|artwork| matches!(artwork.layer(), LayerRef::Copper { owner: CopperOwner::Pad { .. }, .. }))
}

fn has_connections(definition: &super::definition::FootprintDefinition) -> bool {
    !definition.net_ties.is_empty() || !definition.jumper_groups.is_empty() || has_pad_copper(definition)
}

/// Placement-local pad identities whose declared group has proven copper geometry.
/// The tuple holds the snapshot's group identity and the pad's independent intended net.
#[derive(Default)]
pub(super) struct DirectPadTies {
    pads: BTreeMap<String, BTreeMap<String, (usize, Option<usize>)>>,
    pub(super) bridges: Vec<PlacedBridge>,
}

/// One exact copper outline belonging to a geometrically verified placed tie group.
/// Its supported member nets describe contact permission, separate from electrical intent.
pub(super) struct PlacedBridge {
    pub(super) name: String,
    pub(super) group: usize,
    pub(super) member_nets: Vec<usize>,
    pub(super) layer: uuid::Uuid,
    pub(super) points: Vec<crate::schematic::Point>,
}

impl DirectPadTies {
    /// Build only placed groups that pass the local geometry check. A failed group has no
    /// exempt edges; checks for contacts outside the footprint still run separately.
    pub(super) fn capture(view: BoardView<'_>) -> Self {
        let board = &view.project().board;
        if !board.definitions.values().any(|definition| !definition.net_ties.is_empty()) {
            return Self::default();
        }
        let definitions: BTreeMap<_, _> = board
            .footprints()
            .iter()
            .filter_map(|footprint| {
                let definition = board.definition_for(footprint).filter(|definition| !definition.net_ties.is_empty())?;
                Some((format!("footprint-{}", footprint.id), definition))
            })
            .collect();
        let ids = definitions.keys().cloned().collect();
        let layers: Vec<_> =
            view.layers().into_iter().filter(|layer| layer.purpose == super::setup::LayerPurpose::Copper).map(|layer| layer.id).collect();
        let mut ties = Self::default();
        let mut next_group = 0;
        for placed in view.footprints_for_ids(&ids) {
            for group in &definitions[&placed.id].net_ties {
                if connectivity::check_tie(&placed, group, &layers).is_err() {
                    continue;
                }
                let pads = ties.pads.entry(placed.id.clone()).or_default();
                let mut member_nets = BTreeSet::new();
                for pad in placed.pads.iter().filter(|pad| group.pads.contains(&pad.number)) {
                    pads.insert(pad.number.clone(), (next_group, pad.net_membership));
                    member_nets.extend(pad.net_membership);
                }
                let member_nets: Vec<_> = member_nets.into_iter().collect();
                ties.bridges.extend(placed.user_graphics.iter().enumerate().filter_map(|(index, path)| {
                    let is_bridge = matches!(&path.copper_owner, Some(super::user_artwork::CopperOwner::NetTie { id }) if *id == group.id);
                    is_bridge.then(|| PlacedBridge {
                        name: format!("{}:net-tie:{}:{}", placed.id, group.id, index + 1),
                        group: next_group,
                        member_nets: member_nets.clone(),
                        layer: path.layer,
                        points: path.points.clone(),
                    })
                }));
                next_group += 1;
            }
        }
        ties
    }

    /// Build only placed groups that pass the local geometry check, yielding per definition,
    /// placement, tie group, pad, and bridge outline, and reusing a caller-built accepted
    /// terminal index instead of rebuilding it synchronously.
    pub(super) async fn capture_cooperative<'a>(view: BoardView<'a>, accepted: Option<&BTreeMap<(u64, &'a str), usize>>) -> Self {
        use super::work::yield_unit;

        let board = &view.project().board;
        let mut any_tie_def = false;
        for definition in board.definitions.values() {
            yield_unit().await;
            if !definition.net_ties.is_empty() {
                any_tie_def = true;
                break;
            }
        }
        if !any_tie_def {
            return Self::default();
        }
        let layers: Vec<_> =
            view.layers().into_iter().filter(|layer| layer.purpose == super::setup::LayerPurpose::Copper).map(|layer| layer.id).collect();
        let mut ties = Self::default();
        let mut next_group = 0;
        for footprint in board.footprints() {
            yield_unit().await;
            let Some(definition) = board.definition_for(footprint).filter(|definition| !definition.net_ties.is_empty()) else { continue };
            let Some(placed) = view.resolve_footprint_with_accepted(footprint, accepted) else { continue };
            for group in &definition.net_ties {
                yield_unit().await;
                if connectivity::check_tie(&placed, group, &layers).is_err() {
                    continue;
                }
                let pads = ties.pads.entry(placed.id.clone()).or_default();
                let mut member_nets = BTreeSet::new();
                for pad in &placed.pads {
                    yield_unit().await;
                    if group.pads.contains(&pad.number) {
                        pads.insert(pad.number.clone(), (next_group, pad.net_membership));
                        member_nets.extend(pad.net_membership);
                    }
                }
                let member_nets: Vec<_> = member_nets.into_iter().collect();
                for (index, path) in placed.user_graphics.iter().enumerate() {
                    yield_unit().await;
                    let is_bridge = matches!(&path.copper_owner, Some(super::user_artwork::CopperOwner::NetTie { id }) if *id == group.id);
                    if is_bridge {
                        ties.bridges.push(PlacedBridge {
                            name: format!("{}:net-tie:{}:{}", placed.id, group.id, index + 1),
                            group: next_group,
                            member_nets: member_nets.clone(),
                            layer: path.layer,
                            points: path.points.clone(),
                        });
                    }
                }
                next_group += 1;
            }
        }
        ties
    }

    /// Resolve an exact placed pad, for callers that have already established an actual
    /// same-layer copper contact with the other endpoint.
    pub(super) fn member(&self, pad: &(String, String)) -> Option<(usize, usize)> {
        let (group, net) = self.owner(pad)?;
        Some((group, net?))
    }

    /// Pad ownership remains valid without an independently resolved logical net.
    pub(super) fn owner(&self, pad: &(String, String)) -> Option<(usize, Option<usize>)> {
        self.pads.get(&pad.0)?.get(&pad.1).copied()
    }

    /// Avoid projecting a per-land map on ordinary boards.
    pub(super) fn is_empty(&self) -> bool {
        self.pads.values().all(BTreeMap::is_empty)
    }
}

/// Only a contact between two resolved, distinct intended nets in the same valid
/// placed group is intentionally omitted from logical net traversal.
pub(super) fn allows_direct_pad_tie(first: Option<(usize, usize)>, second: Option<(usize, usize)>) -> bool {
    matches!((first, second), (Some((group, net)), Some((other_group, other_net))) if group == other_group && net != other_net)
}

/// Validate the contact policy without merging the two intended nets across the tie.
fn check_placed_tie(
    view: BoardView<'_>,
    placed: &super::view::FootprintView<'_>,
    group: &Group,
    layers: &[uuid::Uuid],
    placements: &[super::view::FootprintView<'_>],
    copper: &mut Option<CopperPresentation>,
) -> Result<(), String> {
    use super::geometry::Contour;

    let conductors = connectivity::check_tie(placed, group, layers)?;
    if placements.iter().any(|other| other.id != placed.id && connectivity::touches_footprint(&conductors, other)) {
        return Err(format!("Net tie {:?} on {} touches another footprint.", group.id, placed.reference));
    }

    let touches = |layers: Option<&[uuid::Uuid]>, route: &Contour| {
        conductors
            .iter()
            .flatten()
            .any(|(copper_layer, contour)| layers.is_none_or(|layers| layers.contains(copper_layer)) && connectivity::touching(contour, route))
    };
    let track_contacts = view
        .tracks()
        .iter()
        .filter(|track| touches(Some(&[track.layer]), &Contour::capsule(track.start, track.end, track.width_nm as f64 / 2.0)))
        .map(|track| track.id);
    let via_contacts = view
        .vias()
        .iter()
        .filter(|via| touches(via.span_layers().as_deref(), &Contour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.0)))
        .map(|via| via.id);
    let mut contacts: Vec<_> = track_contacts.chain(via_contacts).collect();
    for arc in view.arc_tracks() {
        if touches(Some(&[arc.layer]), &Contour::circular(arc).map_err(|error| error.to_string())?) {
            contacts.push(arc.id);
        }
    }

    if !contacts.is_empty() {
        if copper.is_none() {
            *copper = Some(view.copper_presentation(false)?);
        }
        let approved: BTreeSet<_> = placed.pads.iter().filter(|pad| group.pads.contains(&pad.number)).filter_map(|pad| pad.net_membership).collect();
        if let Some(copper) = copper
            && contacts.iter().any(|id| {
                copper
                    .copper
                    .island_for(id)
                    .and_then(|index| copper.net_memberships.get(index))
                    .and_then(|net| *net)
                    .is_none_or(|net| !approved.contains(&net))
            })
        {
            return Err(format!(
                "Net tie {:?} on {} touches routed copper whose net ownership is unresolved or outside its pad group.",
                group.id, placed.reference
            ));
        }
    }
    Ok(())
}

impl BoardView<'_> {
    /// Plot a proven copper tie as etched component geometry. Routed contact to a tie
    /// needs the checked net ownership of the touching conductors before it can be plotted.
    pub(super) fn etched_footprint_copper(self) -> Result<Vec<(String, super::view::UserGraphicView)>, String> {
        use super::{setup::LayerPurpose, user_artwork::CopperOwner};

        let board = &self.project().board;
        if !board.definitions.values().any(|definition| has_connections(definition)) {
            return Ok(Vec::new());
        }
        let layers: Vec<_> = self.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect();
        let placements: Vec<_> = self.footprints().collect();
        let mut artwork = Vec::new();
        let verified_jumpers = accepted_jumpers(self);
        let mut copper = None;
        for footprint in board.footprints() {
            let Some(definition) = board.definition_for(footprint).filter(|definition| has_connections(definition)) else { continue };
            let id = format!("footprint-{}", footprint.id);
            let placed = placements.iter().find(|placed| placed.id == id).ok_or("The copper footprint is unavailable.")?;
            if let Err(reason) = check_jumpers(footprint.id, &definition.jumper_groups, &verified_jumpers) {
                let groups = &definition.jumper_groups;
                let pads: BTreeSet<_> = groups.iter().flat_map(|group| &group.pads).collect();
                let details = placed
                    .pads
                    .iter()
                    .filter(|pad| pads.contains(&pad.number))
                    .map(|pad| format!("{id}:{} ({})", pad.number, pad.net.as_deref().unwrap_or("unassigned")))
                    .collect::<Vec<_>>()
                    .join(", ");
                if !self.has_accepted_connectivity() {
                    return Err(format!(
                        "Accept the PCB connectivity baseline before exporting internal jumper pads on footprint {}: {details}.",
                        footprint.id
                    ));
                }
                return Err(format!("{reason} {details}"));
            }
            if let Some(error) = &placed.pad_copper_error {
                return Err(error.clone());
            }
            for group in &definition.net_ties {
                check_placed_tie(self, placed, group, &layers, &placements, &mut copper)?;
            }
            let reference = placed.reference.to_string();
            artwork.extend(
                placed
                    .user_graphics
                    .iter()
                    .filter(|path| matches!(path.copper_owner, Some(CopperOwner::NetTie { .. })))
                    .map(|path| (reference.clone(), path.clone())),
            );
        }
        Ok(artwork)
    }

    /// Require complete placed pad material and check the geometry of declared ties.
    /// Internal jumper net conflicts are emitted as structured DRC findings rather than aborting.
    pub(super) fn require_pad_group_geometry_support(self) -> Result<(), String> {
        use super::setup::LayerPurpose;
        let board = &self.project().board;
        if !board.definitions.values().any(|definition| !definition.net_ties.is_empty() || has_pad_copper(definition)) {
            return Ok(());
        }
        let layers: Vec<_> = self.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect();
        let ids: BTreeSet<_> = board
            .footprints()
            .iter()
            .filter(|footprint| {
                board.definition_for(footprint).is_some_and(|definition| !definition.net_ties.is_empty() || has_pad_copper(definition))
            })
            .map(|footprint| format!("footprint-{}", footprint.id))
            .collect();
        let placed: BTreeMap<_, _> = self.footprints_for_ids(&ids).map(|view| (view.id.clone(), view)).collect();
        for footprint in board.footprints() {
            let Some(definition) = board.definition_for(footprint).filter(|definition| !definition.net_ties.is_empty() || has_pad_copper(definition))
            else {
                continue;
            };
            let placed = placed.get(&format!("footprint-{}", footprint.id)).ok_or("The copper footprint is unavailable.")?;
            if let Some(error) = placed.pad_copper_error.as_ref() {
                return Err(error.clone());
            }
            for group in &definition.net_ties {
                connectivity::check_tie(placed, group, &layers)?;
            }
        }
        Ok(())
    }

    /// Require complete placed pad material, single-net jumper proof, and declared tie geometry.
    pub(super) fn require_pad_group_drc_support(self) -> Result<(), String> {
        let board = &self.project().board;
        if !board.definitions.values().any(|definition| has_connections(definition)) {
            return Ok(());
        }
        let verified_jumpers = accepted_jumpers(self);
        for footprint in board.footprints() {
            let Some(definition) = board.definition_for(footprint).filter(|definition| !definition.jumper_groups.is_empty()) else { continue };
            check_jumpers(footprint.id, &definition.jumper_groups, &verified_jumpers)?;
        }
        self.require_pad_group_geometry_support()
    }

    /// Require complete geometry and prove every placed tie's electrical contacts.
    pub(super) fn require_pad_group_support(self) -> Result<(), String> {
        self.etched_footprint_copper().map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authoring::{Action, Item, Kind, Session};
    use std::sync::Arc;

    /// An unassigned pad inherits the proven jumper net, but overlapping groups
    /// can never carry that proof between pads on two distinct accepted nets.
    #[test]
    fn jumper_infers_only_one_net_across_overlapping_groups() {
        use super::super::{
            track::{Track, lands, tests::routed_fixture},
            via_nets,
        };
        let session = routed_fixture();
        let mut project = session.project().unwrap().clone();
        let target = project.board_target().unwrap();
        let id = format!("footprint-{}", project.board.footprints()[1].id);
        let view = project.board_view(target).unwrap();
        let footprint = view.footprint(&id).unwrap();
        let net = footprint.pads[1].net_membership.unwrap();
        assert_ne!(footprint.pads[0].net_membership.unwrap(), net);
        let key = project.board.footprints()[1].key().unwrap();
        let set_groups = |project: &mut crate::Project, conflicting: bool| {
            let board = Arc::make_mut(&mut project.board);
            let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
            if !conflicting {
                let mut extra = definition.pads[0].clone();
                extra.number = "3".into();
                extra.center.y_nm += 10_000_000;
                definition.pads.push(extra);
            }
            definition.jumper_groups = vec![Group { id: "first".into(), pads: vec!["3".into(), "2".into()] }];
            if conflicting {
                definition.jumper_groups.push(Group { id: "second".into(), pads: vec!["3".into(), "1".into()] });
            }
        };
        for conflicting in [false, true] {
            set_groups(&mut project, conflicting);
            let view = project.board_view(target).unwrap();
            let expected = (!conflicting).then_some(net);
            let shown = view.footprint(&id).unwrap().pads.into_iter().find(|pad| pad.number == "3").unwrap();
            assert_eq!(shown.net_membership, expected);
            let lands = lands(view);
            let pad = lands.iter().position(|pad| pad.key.0 == id && pad.key.1 == "3").unwrap();
            let intrinsic = via_nets::node_membership(&project, &lands, &[], &[], &Default::default());
            assert_eq!(intrinsic[pad], expected);
            assert_eq!(view.require_pad_group_drc_support().is_err(), conflicting);
            if conflicting {
                let report = view.check_design(super::super::drc::Rules::default());
                assert!(!report.violations.iter().any(|violation| violation.kind == super::super::drc::Kind::UnsupportedGeometry));
                let jumpers: Vec<_> = report.violations.iter().filter(|violation| violation.kind == super::super::drc::Kind::JumperNets).collect();
                let finding = jumpers
                    .iter()
                    .find(|violation| violation.items.first().is_some_and(|item| item.starts_with(&format!("{id}:"))))
                    .unwrap_or_else(|| panic!("missing jumper finding for {id}: {jumpers:#?}"));
                assert_eq!(finding.items, [format!("{id}:1"), format!("{id}:2"), format!("{id}:3")]);
                assert_eq!(finding.nets.len(), 2);
            } else {
                let remote = view
                    .footprints()
                    .filter(|footprint| footprint.id != id)
                    .flat_map(|footprint| footprint.pads)
                    .find(|pad| pad.number == "2" && pad.net_membership == Some(net))
                    .unwrap();
                let airwires = |view: BoardView<'_>| view.ratsnest().unwrap().lines.into_iter().filter(|wire| wire.net == net).count();
                let before = airwires(view);
                let route = Track {
                    id: uuid::Uuid::from_u128(1),
                    layer: lands[pad].layers[0],
                    start: shown.center,
                    end: remote.center,
                    width_nm: 100_000,
                    locked: false,
                };
                Arc::make_mut(&mut project.board).tracks.push(route);
                assert_eq!(airwires(project.board_view(target).unwrap()) + 1, before);
            }
        }
    }

    /// An approved direct contact cannot merge distinct intended nets. A separate routed
    /// conductor still joins the two pads physically and remains visible to the short checker.
    #[test]
    fn direct_pad_ties_do_not_exempt_routed_bridges_or_other_placements() {
        use super::super::track::{IslandBuilder, Track, islands, lands, tests::routed_fixture, with_logical_pad_contacts};
        let session = routed_fixture();
        let mut project = session.project().unwrap().clone();
        let target = project.board_target().unwrap();
        let board = Arc::make_mut(&mut project.board);
        let key = board.footprints()[0].key().unwrap();
        let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.net_ties = vec![Group { id: "bridge".into(), pads: vec!["1".into(), "2".into()] }];
        definition.pads[1].center = definition.pads[0].center;
        let view = project.board_view(target).unwrap();
        let ties = DirectPadTies::capture(view);
        let lands = lands(view);
        let first_index = lands
            .windows(2)
            .position(|pair| allows_direct_pad_tie(ties.member(&pair[0].key), ties.member(&pair[1].key)))
            .expect("fixture has a proven tie between distinct intended nets");
        let second_index = first_index + 1;
        let first = &lands[first_index];
        let other = lands.iter().find(|land| land.key.0 != first.key.0 && ties.member(&land.key).is_some()).unwrap();
        assert!(!allows_direct_pad_tie(ties.member(&first.key), ties.member(&other.key)));
        assert!(!allows_direct_pad_tie(ties.member(&first.key), None));

        let track = Track {
            id: uuid::Uuid::from_u128(1),
            layer: first.layers[0],
            start: first.center,
            end: crate::schematic::Point { x_nm: first.center.x_nm, y_nm: first.center.y_nm + 1_000_000 },
            width_nm: 100_000,
            locked: false,
        };
        let tracks = [track];
        for (tracks, should_join) in [([].as_slice(), false), (tracks.as_slice(), true)] {
            let (copper, roots) = islands(&lands, tracks, &[]);
            let mut logical = with_logical_pad_contacts(&lands, &copper, roots.clone(), &ties);
            assert_eq!(logical.iter().any(|nodes| nodes.contains(&first_index) && nodes.contains(&second_index)), should_join);
            let mut builder = IslandBuilder::pad_contacts(&lands, tracks, &[], &roots).with_direct_pad_ties(&lands, &ties);
            while !builder.step_pads(lands.len(), 1) {}
            let mut resumable = builder.finish(&lands, tracks, &[]).1;
            logical.sort_unstable();
            resumable.sort_unstable();
            assert_eq!(resumable, logical);
            let (mut compared, _) = super::super::track::comparison_islands(&lands, tracks, &[], &ties);
            compared.sort_unstable();
            assert_eq!(compared, logical);
        }
    }

    #[test]
    fn groups_round_trip_through_the_authoring_item_and_refuse_missing_pad_addresses() {
        let group = |id: &str, pads: [&str; 2]| Group { id: id.into(), pads: pads.map(str::to_owned).into() };
        let mut editor = Session::new(Item::new(Kind::Footprint).unwrap(), true).unwrap();
        let ties = vec![group("bridge", ["1", "2"])];
        let jumpers = vec![group("inside", ["2", "1"])];
        editor.execute(editor.revision(), Action::SetFootprintPadGroups { net_ties: ties.clone(), jumper_groups: jumpers.clone() }).unwrap();
        let snapshot = editor.snapshot();
        let definition = snapshot.footprint().unwrap();
        assert_eq!(definition.format, super::super::definition::CURRENT_FORMAT);
        assert_eq!(definition.net_ties, ties);
        assert_eq!(definition.jumper_groups, jumpers);
        let reopened: Item = serde_json::from_value(serde_json::to_value(snapshot.as_ref()).unwrap()).unwrap();
        assert_eq!(reopened.footprint().unwrap(), definition);
        let invalid = Action::SetFootprintPadGroups { net_ties: vec![group("bridge", ["1", "missing"])], jumper_groups: Vec::new() };
        assert!(editor.execute(editor.revision(), invalid).unwrap_err().contains("distinct existing pads"));
        assert_eq!(editor.snapshot().footprint().unwrap(), definition);
    }
}
