//! Read-only interpretation of the finished physical partition. No shape or net-name tests.
use super::*;
use crate::board::{track, via_nets};

/// Modeled connectivity only; not a test of ground, current capacity or return paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IslandStatus {
    /// Reaches the net's reference terminal group.
    Connected,
    /// Reaches a pad or via, but not the reference group.
    Split,
    /// No same-net pad or via anywhere in this group.
    Floating,
    /// Via-bearing group on a net with no pad reference.
    Unanchored,
    /// Missing or competing membership prevents a reliable answer.
    Unknown,
}

/// One retained island. Direct facts describe only this patch, not the whole component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IslandConnectivity {
    pub component: IslandComponent,
    pub status: IslandStatus,
    pub direct_pad: bool,
    pub direct_via: bool,
    /// Distinct same-net pad terminals directly contacting this retained patch.
    pub direct_pads: usize,
    /// Distinct same-net or unassigned non-unknown vias directly contacting this retained patch.
    pub direct_vias: usize,
    /// Distinct same-net pad terminals reachable anywhere in this patch's copper group.
    pub group_pads: usize,
    /// Distinct vias reachable anywhere in this patch's copper group.
    pub group_vias: usize,
}

impl IslandConnectivity {
    /// Tracks, arcs and overlap with another pour do not count as local pads or vias.
    pub fn no_direct_pad_or_via(self) -> bool {
        !self.direct_pad && !self.direct_via
    }

    /// True when this patch has no direct pad or via contact itself, yet its physical group
    /// reaches at least one pad or via indirectly (through tracks, arcs, or overlapping pours).
    pub fn indirect_only(self) -> bool {
        self.no_direct_pad_or_via() && (self.group_pads > 0 || self.group_vias > 0)
    }
}

type Terminal = (String, String);

#[derive(Default)]
struct Group<'a> {
    intrinsic: Option<usize>,
    net: Option<Uuid>,
    unknown: bool,
    pads: BTreeSet<&'a Terminal>,
    via: bool,
    vias: usize,
}

impl Group<'_> {
    /// Distinct accepted board nets must stay conflicting even when a pending schematic merge
    /// projects them onto one current persistent UUID.
    fn observe_intrinsic(&mut self, intrinsic: usize) {
        self.unknown |= self.intrinsic.is_some_and(|previous| previous != intrinsic);
        self.intrinsic = Some(intrinsic);
    }

    /// A physical short must not turn two logical nets into one reference.
    fn observe(&mut self, net: Uuid) {
        self.unknown |= self.net.is_some_and(|previous| previous != net);
        self.net = Some(net);
    }

    fn status(&self, component: IslandComponent, reference: Option<IslandComponent>) -> IslandStatus {
        if self.unknown || self.net.is_none() {
            IslandStatus::Unknown
        } else if self.pads.is_empty() && !self.via {
            IslandStatus::Floating
        } else if reference == Some(component) {
            IslandStatus::Connected
        } else if reference.is_none() {
            IslandStatus::Unanchored
        } else {
            IslandStatus::Split
        }
    }
}

/// Every land of one pad has the same stable (footprint ID, pad number) identity. Distinct
/// components have disjoint terminal sets, so their first keys suffice to break equal counts.
fn references(groups: &BTreeMap<IslandComponent, Group<'_>>) -> BTreeMap<Uuid, IslandComponent> {
    let mut winners = BTreeMap::new();
    for (&component, group) in groups {
        if !group.unknown
            && let (Some(net), Some(first)) = (group.net, group.pads.first())
        {
            let score = (std::cmp::Reverse(group.pads.len()), *first);
            let winner = winners.entry(net).or_insert((score, component));
            if score < winner.0 {
                *winner = (score, component);
            }
        }
    }
    winners.into_iter().map(|(net, (_, component))| (net, component)).collect()
}

/// Source identities in the same node order as the copper builder. A route without an
/// assignment inherits its physical group's intent; it is never a terminal by itself.
struct Nodes<'a> {
    items: track::CopperItems<'a>,
    intrinsic: Vec<Option<usize>>,
    nets: Vec<Option<Uuid>>,
    unknown: Vec<bool>,
}

impl<'a> Nodes<'a> {
    fn new(view: BoardView<'a>, lands: &'a [track::Land]) -> Self {
        let project = view.project();
        let items = track::CopperItems { lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
        let intrinsic = via_nets::node_membership_with_arcs(project, items, &project.board_intent_memberships());
        let persistent = persistent_memberships(view).unwrap_or_default();
        let nets: Vec<_> = intrinsic.iter().map(|member| member.and_then(|id| persistent.get(&id).copied().flatten())).collect();
        let unknown = intrinsic
            .iter()
            .enumerate()
            .map(|(node, member)| {
                let assigned_via = node
                    .checked_sub(lands.len() + items.tracks.len())
                    .and_then(|i| items.vias.get(i))
                    .is_some_and(|via| via.net_assignment.is_some());
                nets[node].is_none() && (member.is_some() || node < lands.len() || assigned_via)
            })
            .collect();
        Self { items, intrinsic, nets, unknown }
    }

    fn via(&self, node: usize) -> bool {
        let start = self.items.lands.len() + self.items.tracks.len();
        (start..start + self.items.vias.len()).contains(&node)
    }

    /// A direct mesh contact must actually be on the island's layer.
    fn reaches(&self, node: usize, layer: Uuid) -> bool {
        let items = self.items;
        if let Some(land) = items.lands.get(node) {
            return land.layers.contains(&layer);
        }
        let index = node - items.lands.len();
        if let Some(track) = items.tracks.get(index) {
            return track.layer == layer;
        }
        let index = index - items.tracks.len();
        if let Some(via) = items.vias.get(index) {
            return via.reaches(layer);
        }
        items.arcs.get(index - items.vias.len()).is_some_and(|arc| arc.layer == layer)
    }

    /// Check the complete partition against source addresses, not just indices supplied by the worker.
    fn validate(&self, fill: &Fill) -> Result<(), String> {
        let items = self.items;
        let mut expected = Vec::with_capacity(self.nets.len());
        expected.extend(items.lands.iter().map(|land| fill.copper.pads.get(&land.key)));
        expected.extend(items.tracks.iter().map(|track| fill.copper.tracks.get(&track.id)));
        expected.extend(items.vias.iter().map(|via| fill.copper.vias.get(&via.id)));
        expected.extend(items.arcs.iter().map(|arc| fill.copper.arcs.get(&arc.id)));
        if items.lands.iter().map(|land| &land.key).collect::<BTreeSet<_>>().len() != fill.copper.pads.len() {
            return Err("Invalid fill worker pad addresses.".into());
        }
        let mut count = 0;
        for (id, nodes) in fill.members.iter().enumerate() {
            if nodes.is_empty() || nodes.windows(2).any(|pair| pair[0] >= pair[1]) || nodes.iter().any(|&node| expected.get(node) != Some(&Some(&id)))
            {
                return Err("Invalid fill worker copper partition.".into());
            }
            count += nodes.len();
        }
        if count != expected.len() {
            return Err("Incomplete fill worker copper partition.".into());
        }
        for zone in &fill.zones {
            if zone.islands.iter().flat_map(|island| &island.contacts).any(|&node| !self.reaches(node, zone.layer)) {
                return Err("Fill worker contact is on the wrong layer.".into());
            }
        }
        Ok(())
    }
}

/// Called once after all contact and overlap joins, never from a canvas pass. Include copper
/// outside every fill in the election. A missing source net cannot win by numerical accident.
pub(super) fn classify(fill: &mut Fill, view: BoardView<'_>, lands: &[track::Land], worker: bool) -> Result<(), String> {
    let nodes = Nodes::new(view, lands);
    if worker {
        nodes.validate(fill)?;
    }
    let mut groups = BTreeMap::<IslandComponent, Group<'_>>::new();
    for (id, members) in fill.members.iter().enumerate() {
        let group = groups.entry(IslandComponent::Copper(id)).or_default();
        for &node in members {
            group.unknown |= nodes.unknown[node];
            if let Some(intrinsic) = nodes.intrinsic[node] {
                group.observe_intrinsic(intrinsic);
            }
            if let Some(net) = nodes.nets[node] {
                group.observe(net);
                if let Some(land) = lands.get(node) {
                    group.pads.insert(&land.key);
                }
            }
            if nodes.via(node) {
                group.via = true;
                group.vias += 1;
            }
        }
    }
    for (zone, partition) in fill.zones.iter().zip(&fill.island_components) {
        for &component in &partition.components {
            let group = groups.entry(component).or_default();
            if matches!(component, IslandComponent::Copper(_)) && group.net.is_none() {
                group.unknown = true;
            }
            group.observe(zone.net);
        }
    }
    let winners = references(&groups);
    for (zone, partition) in fill.zones.iter().zip(&mut fill.island_components) {
        let reference = winners.get(&zone.net).copied();
        partition.connectivity = zone
            .islands
            .iter()
            .zip(&partition.components)
            .map(|(island, &component)| {
                let group = &groups[&component];
                let status = group.status(component, reference);
                let mut direct_pad_keys = BTreeSet::new();
                let mut direct_via_nodes = BTreeSet::new();
                for &node in &island.contacts {
                    if node < lands.len() && nodes.nets[node] == Some(zone.net) {
                        direct_pad_keys.insert(&lands[node].key);
                    } else if nodes.via(node) && nodes.nets[node].is_none_or(|net| net == zone.net) && !nodes.unknown[node] {
                        direct_via_nodes.insert(node);
                    }
                }
                let direct_pads = direct_pad_keys.len();
                let direct_vias = direct_via_nodes.len();
                IslandConnectivity {
                    component,
                    status,
                    direct_pad: direct_pads > 0,
                    direct_via: direct_vias > 0,
                    direct_pads,
                    direct_vias,
                    group_pads: group.pads.len(),
                    group_vias: group.vias,
                }
            })
            .collect();
        if worker {
            // Worker groups are display evidence only, not native graph evidence for
            // ratsnest previews or reference checks.
            partition.components = Vec::new();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_connectivity_elects_distinct_terminals_not_root_numbers() {
        let net = Uuid::from_u128(1);
        let a = ("footprint-1".to_owned(), "A".to_owned());
        let b = ("footprint-1".to_owned(), "B".to_owned());
        let c = ("footprint-2".to_owned(), "B".to_owned());
        for (first, second) in [(0, 9), (9, 0)] {
            let (first, second) = (IslandComponent::Copper(first), IslandComponent::Copper(second));
            let mut groups = BTreeMap::from([
                (first, Group { net: Some(net), pads: BTreeSet::from([&a]), ..Group::default() }),
                (second, Group { net: Some(net), pads: BTreeSet::from([&b, &b]), ..Group::default() }),
            ]);
            assert_eq!(references(&groups)[&net], first);
            groups.get_mut(&second).unwrap().pads.insert(&c);
            assert_eq!(references(&groups)[&net], second);
            groups.get_mut(&second).unwrap().observe(Uuid::from_u128(2));
            assert_eq!(groups[&second].status(second, Some(second)), IslandStatus::Unknown);
            assert_eq!(references(&groups)[&net], first);
        }
    }

    #[test]
    fn retained_connectivity_neither_a_track_stub_nor_an_isolated_via_is_an_anchor() {
        let root = IslandComponent::Copper(0);
        let other = Some(IslandComponent::Copper(1));
        let mut group = Group::default();
        assert_eq!(group.status(root, None), IslandStatus::Unknown);
        group.observe(Uuid::from_u128(1));
        assert_eq!(group.status(root, other), IslandStatus::Floating);
        assert_eq!(group.status(root, None), IslandStatus::Floating);
        group.via = true;
        assert_eq!(group.status(root, other), IslandStatus::Split);
        assert_eq!(group.status(root, None), IslandStatus::Unanchored);
    }

    #[test]
    fn retained_connectivity_rejects_competing_intrinsic_nets_on_same_uuid() {
        let net = Uuid::from_u128(1);
        let a = ("footprint-1".to_owned(), "A".to_owned());
        let b = ("footprint-1".to_owned(), "B".to_owned());
        let c = ("footprint-2".to_owned(), "C".to_owned());
        let first = IslandComponent::Copper(0);
        let second = IslandComponent::Copper(1);
        let mut single = Group::default();
        single.observe_intrinsic(0);
        single.observe(net);
        single.pads.insert(&a);
        let mut bridged = Group::default();
        bridged.observe_intrinsic(0);
        bridged.observe(net);
        bridged.pads.insert(&b);
        // An automatic route contributes no intrinsic net; observing the same intrinsic ID stays valid.
        bridged.observe_intrinsic(0);
        bridged.observe(net);
        bridged.pads.insert(&c);
        let mut groups = BTreeMap::from([(first, single), (second, bridged)]);
        assert_eq!(references(&groups)[&net], second);
        assert_eq!(groups[&second].status(second, Some(second)), IslandStatus::Connected);
        // A second distinct accepted net projecting onto the same live UUID disqualifies the group.
        groups.get_mut(&second).unwrap().observe_intrinsic(1);
        groups.get_mut(&second).unwrap().observe(net);
        assert_eq!(groups[&second].status(second, Some(second)), IslandStatus::Unknown);
        assert_eq!(references(&groups)[&net], first);
    }
}
