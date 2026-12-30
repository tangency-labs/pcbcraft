//! Maximum via count per net (#1390), shared by the synchronous checker and the resumable job.
//!
//! Each net membership resolves its own maximum via count from the net classes assigned to its
//! persistent net(s), taking the strictest (smallest) limit when several classes apply. Shorted
//! islands never leak limits onto neighboring nets. Incomplete nets, shorted nets, copper loops,
//! connections touching a copper pour (filled island or unfilled zone outline), and nets whose
//! topology cannot be built are reported as [`Kind::ViaCountUnavailable`], never passed.
use super::{Findings, Kind, Point, ShortNet, TerminalKey, Violation};
use crate::board::{
    clearance::BoardGeometry,
    fill::Fill,
    power::voltage_drop::graph::{self, BoardCopper, ContactScan, CopperSlot, ZoneCopper},
    ratsnest::Ratsnest,
    view::BoardView,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Captured ratsnest completeness state for nets on this board snapshot.
#[derive(Clone, Debug)]
pub(super) enum RatsnestSummary {
    /// Ratsnest succeeded; holds every board net membership with an airwire or missing terminal.
    Ready(BTreeSet<usize>),
    /// Ratsnest could not be built (for example, the board has no accepted connectivity yet).
    Unavailable(String),
}

impl RatsnestSummary {
    /// Summarize unrouted and unplaced net memberships from a ratsnest result.
    pub(super) fn from_ratsnest(view: BoardView<'_>, ratsnest: &Result<Ratsnest, String>) -> Self {
        let Ok(ratsnest) = ratsnest else {
            let reason = ratsnest.as_ref().err().cloned().unwrap_or_default();
            return Self::Unavailable(reason);
        };
        let mut incomplete: BTreeSet<usize> = ratsnest.lines.iter().map(|line| line.net).collect();
        if let Some(baseline) = view.project().board.baseline.as_ref() {
            let terminal_nets = baseline.terminal_net_index();
            for missing in &ratsnest.missing {
                if let Some(&net) = terminal_nets.get(&(missing.terminal.component, missing.terminal.terminal.as_str())) {
                    incomplete.insert(net);
                }
            }
        }
        Self::Ready(incomplete)
    }
}

/// One board net membership with a resolved maximum via count to verify.
struct TargetNet {
    membership: usize,
    name: String,
    terminals: Vec<TerminalKey>,
    persistent_nets: Vec<Uuid>,
    limit: u32,
}

/// Resumable per-net maximum via count pass. Does zero work when no net class sets a limit.
pub(super) struct ViaCountCheck {
    targets: Vec<TargetNet>,
    shorted: BTreeSet<usize>,
    incomplete: RatsnestSummary,
    /// Non-mechanical copper item indices per target membership, ascending: the markers of
    /// unavailable findings and the membership index the topology build reuses every slice.
    target_items: BTreeMap<usize, Vec<usize>>,
    next: usize,
    /// The contact scan of target `next` when a step stopped inside it.
    scan: Option<ContactScan>,
    /// Board slots of the target nets' tracks, arcs and vias, found once so each step resolves
    /// only the nets it finishes.
    slots: BTreeMap<Uuid, CopperSlot>,
    /// Findings for limited nets with no accepted membership, reported by the first step.
    unaccepted: Vec<Violation>,
}

impl ViaCountCheck {
    /// Collect all board net memberships that inherit a maximum via count from their own net
    /// classes. Returns an empty pass immediately when no class in the project sets a limit.
    pub(super) fn new(view: BoardView<'_>, geometry: &BoardGeometry, members: &[Vec<usize>], incomplete: RatsnestSummary) -> Self {
        let project = view.project();
        if !project.net_classes().has_max_via_count() {
            return Self {
                targets: Vec::new(),
                shorted: BTreeSet::new(),
                incomplete,
                target_items: BTreeMap::new(),
                next: 0,
                scan: None,
                slots: BTreeMap::new(),
                unaccepted: Vec::new(),
            };
        }
        let Ok(classified_terminals) = project.classified_terminals() else {
            // `capture_class_rules` already reports `UnsupportedNetClasses` for the board.
            return Self {
                targets: Vec::new(),
                shorted: BTreeSet::new(),
                incomplete,
                target_items: BTreeMap::new(),
                next: 0,
                scan: None,
                slots: BTreeMap::new(),
                unaccepted: Vec::new(),
            };
        };
        let baseline = project.board.baseline.as_ref().filter(|b| b.project == view.target.project && b.board == view.target.board);
        let accepted = baseline.map(|b| b.terminal_net_index());
        let graph = accepted.is_none().then(|| project.electrical_connectivity());

        let mut by_membership = BTreeMap::<usize, BTreeSet<Uuid>>::new();
        // Classified terminals found in each accepted membership.
        let mut mapped = BTreeMap::<usize, usize>::new();
        let mut without_membership = BTreeSet::<Uuid>::new();
        for ((component, terminal), persistent_id) in classified_terminals {
            let membership = if let Some(accepted) = &accepted {
                accepted.get(&(component, terminal.as_str())).copied()
            } else {
                project.component_terminal(component, &terminal).and_then(|t| graph.as_ref()?.net_index_for(t))
            };
            match membership {
                Some(membership) => {
                    by_membership.entry(membership).or_default().insert(persistent_id);
                    *mapped.entry(membership).or_default() += 1;
                }
                // A board-excluded component never reaches the board, so its terminal is not missing.
                None if project.component_is_board_eligible(component) => {
                    without_membership.insert(persistent_id);
                }
                None => {}
            }
        }
        let intent = project.board_intent_memberships();
        for via in view.vias() {
            if let Some(address) = via.net_assignment
                && address.project == project.id
                && address.scope == project.net_scope()
                && let Some(&member) = intent.ids.get(&address.net)
            {
                by_membership.entry(member).or_default().insert(address.net);
            }
        }

        let mut terminals_by_net = BTreeMap::<usize, Vec<TerminalKey>>::new();
        if let Some(accepted) = &accepted {
            for (&(component, terminal), &net) in accepted {
                if by_membership.contains_key(&net) {
                    terminals_by_net.entry(net).or_default().push(TerminalKey { component, terminal: terminal.to_owned() });
                }
            }
        } else if let Some(graph) = &graph {
            for land in &geometry.lands {
                if let Some(pad) = crate::board::Pad::parse(&land.key.0, &land.key.1)
                    && let Some((component, terminal)) = project.board.component_pin_for(pad)
                    && let Some(term) = project.component_terminal(component, terminal)
                    && let Some(net) = graph.net_index_for(term)
                    && by_membership.contains_key(&net)
                {
                    terminals_by_net.entry(net).or_default().push(TerminalKey { component, terminal: terminal.to_owned() });
                }
            }
        }

        let measured: BTreeSet<Uuid> = by_membership.values().flatten().copied().collect();
        let mut unaccepted = Self::unaccepted(view, without_membership.difference(&measured).copied());
        // A net found in more than one membership joins nets that the board accepted separately:
        // no single accepted tree gives the via count of the net as it is now.
        let mut seen = BTreeSet::new();
        let joined: BTreeSet<Uuid> = by_membership.values().flatten().copied().filter(|&id| !seen.insert(id)).collect();
        let mut unmeasured = BTreeSet::new();

        let mut targets = Vec::new();
        for (membership, persistent_ids) in by_membership {
            if !persistent_ids.is_disjoint(&joined) {
                unmeasured.extend(persistent_ids);
                continue;
            }
            let mut classes = BTreeSet::new();
            for &id in &persistent_ids {
                if let Some(record) = project.net_registry.record(id) {
                    for binding in &record.class_bindings {
                        classes.insert(binding.class);
                    }
                }
            }
            if classes.is_empty() {
                continue;
            }
            let classes: Vec<Uuid> = classes.into_iter().collect();
            let Ok(Some(resolved)) = project.resolve_class_via_count(&classes) else {
                continue;
            };
            let mut terminals = terminals_by_net.remove(&membership).unwrap_or_default();
            terminals.sort();
            terminals.dedup();
            let name = intent
                .names
                .get(&membership)
                .cloned()
                .or_else(|| view.net_membership_name(membership))
                .unwrap_or_else(|| format!("net {}", membership + 1));
            // An accepted net that the schematic has since split holds copper and vias of another
            // net: it carries several current nets, or accepted terminals that left this net.
            let split = accepted.is_some() && (persistent_ids.len() > 1 || mapped.get(&membership).copied().unwrap_or(0) != terminals.len());
            // A terminal added after acceptance is not on the board's copper yet: measuring the
            // accepted terminals alone would pass a net that is not complete.
            if split || !persistent_ids.is_disjoint(&without_membership) {
                unaccepted.push(Self::not_accepted(&name));
                continue;
            }
            targets.push(TargetNet {
                membership,
                name,
                terminals,
                persistent_nets: persistent_ids.into_iter().collect(),
                limit: resolved.max_via_count,
            });
        }
        unaccepted.extend(Self::unaccepted(view, unmeasured.into_iter()));

        if targets.is_empty() {
            return Self {
                targets,
                shorted: BTreeSet::new(),
                incomplete,
                target_items: BTreeMap::new(),
                next: 0,
                scan: None,
                slots: BTreeMap::new(),
                unaccepted,
            };
        }

        let target_set: BTreeSet<usize> = targets.iter().map(|target| target.membership).collect();
        let mut shorted = BTreeSet::new();
        // A pad of a pin without a net inherits the net of the copper it touches, so intended
        // nets alone do not show that short. The short check reads the pin itself; so does this.
        let own_nets = crate::board::via_nets::node_membership_with_arcs(
            project,
            crate::board::track::CopperItems { lands: &geometry.lands, tracks: &[], vias: &[], arcs: &[] },
            &intent,
        );
        let pin_without_net = |node: usize| {
            matches!(own_nets.get(node), Some(None))
                && geometry
                    .lands
                    .get(node)
                    .and_then(|land| crate::board::Pad::parse(&land.key.0, &land.key.1))
                    .is_some_and(|pad| project.board.component_pin_for(pad).is_some())
        };
        for island in members {
            let mut island_nets = BTreeSet::new();
            let mut joins_pin_without_net = false;
            for &node in island {
                if let Some(item) = geometry.items.get(node) {
                    island_nets.extend(item.intended_nets.iter().copied());
                }
                joins_pin_without_net |= pin_without_net(node);
            }
            if island_nets.len() > 1 || joins_pin_without_net {
                for net in island_nets {
                    if target_set.contains(&net) {
                        shorted.insert(net);
                    }
                }
            }
        }
        let mut target_items = BTreeMap::<usize, Vec<usize>>::new();
        for (index, item) in geometry.items.iter().enumerate() {
            if item.mechanical {
                continue;
            }
            if item.intended_nets.len() > 1 {
                for &net in &item.intended_nets {
                    if target_set.contains(&net) {
                        shorted.insert(net);
                    }
                }
            }
            for &net in &item.intended_nets {
                if target_set.contains(&net) {
                    target_items.entry(net).or_default().push(index);
                }
            }
        }

        let slots = graph::copper_slots(view, geometry, target_items.values().flatten().copied());
        Self { targets, shorted, incomplete, target_items, next: 0, scan: None, slots, unaccepted }
    }

    /// Total target nets queued for this pass (at least 1 so progress bars never divide by zero).
    pub(super) fn len(&self) -> usize {
        self.targets.len().max(1)
    }

    /// Target nets finished so far.
    pub(super) fn done(&self) -> usize {
        self.next
    }

    /// A `ViaCountUnavailable` finding for each of `ids` whose classes set a limit. These nets have
    /// classified terminals but no accepted membership, so they have no copper of their own to
    /// measure and must not borrow another net's.
    fn unaccepted(view: BoardView<'_>, ids: impl Iterator<Item = Uuid>) -> Vec<Violation> {
        let project = view.project();
        let records = &project.net_registry.records;
        ids.filter_map(|id| {
            let index = records.iter().position(|record| record.id == id)?;
            let classes: BTreeSet<Uuid> = records[index].class_bindings.iter().map(|binding| binding.class).collect();
            project.resolve_class_via_count(&classes.into_iter().collect::<Vec<_>>()).ok().flatten()?;
            let name = project.pair_chooser_identity(index).map_or_else(|| id.to_string(), |(_, _, name)| name);
            Some(Self::not_accepted(&name))
        })
        .collect()
    }

    /// The finding for a limited net whose terminals are not all in the accepted connectivity.
    fn not_accepted(name: &str) -> Violation {
        Violation {
            origin: super::Origin::Standard,
            kind: Kind::ViaCountUnavailable,
            message: format!("Net {name} is not in the board's accepted connectivity, so its via count was not measured."),
            at: Point { x_nm: 0, y_nm: 0 },
            items: Vec::new(),
            clearance: None,
            nets: Vec::new(),
            measure: None,
        }
    }

    /// Check target nets until the copper pairs they examined reach `budget`, returning `true`
    /// once every target has been checked. Each call makes progress; a net's contact scan
    /// stops at the budget and resumes on the next call.
    pub(super) fn step(
        &mut self,
        view: BoardView<'_>,
        geometry: &BoardGeometry,
        fill: Option<&Arc<Fill>>,
        budget: usize,
        found: &mut Findings,
    ) -> bool {
        self.unaccepted.drain(..).for_each(|finding| found.push(finding));
        let mut next = self.next;
        let mut scan = self.scan.take();
        {
            let this = &*self;
            let mut copper: Option<BoardCopper<'_>> = None;
            let mut spent = 0usize;
            while spent < budget.max(1)
                && let Some(target) = this.targets.get(next)
            {
                if this.blocked(target).is_none() {
                    let members = || this.target_items.get(&target.membership).cloned().unwrap_or_default();
                    let scan = scan.get_or_insert_with(|| ContactScan::new(geometry, members()));
                    spent = spent.saturating_add(scan.advance(geometry, budget.max(1) - spent));
                    if !scan.is_done() {
                        break;
                    }
                }
                this.check_target(view, geometry, fill, &mut copper, target, scan.take().as_ref(), found);
                spent = spent.saturating_add(1);
                next += 1;
            }
        }
        self.scan = scan;
        self.next = next;
        self.next >= self.targets.len()
    }

    /// Why a target net cannot be measured before its copper is built, if it cannot.
    fn blocked(&self, target: &TargetNet) -> Option<String> {
        if self.shorted.contains(&target.membership) {
            return Some(format!("Net {} is shorted to another net, so its via count was not measured.", target.name));
        }
        match &self.incomplete {
            RatsnestSummary::Unavailable(reason) => Some(format!("Net {} via count was not measured: {reason}.", target.name)),
            RatsnestSummary::Ready(incomplete) if incomplete.contains(&target.membership) => {
                Some(format!("Net {} is incomplete, so its via count was not measured.", target.name))
            }
            RatsnestSummary::Ready(_) => None,
        }
    }

    /// Evaluate one target net, reporting either `ViaCount` when above limit or
    /// `ViaCountUnavailable` whenever measurement is blocked by shorts, pours, loops, or
    /// incomplete routing. `scan` is the net's finished contact scan, when the caller ran one.
    #[allow(clippy::too_many_arguments)]
    fn check_target<'a>(
        &'a self,
        view: BoardView<'a>,
        geometry: &'a BoardGeometry,
        fill: Option<&Arc<Fill>>,
        copper_cache: &mut Option<BoardCopper<'a>>,
        target: &TargetNet,
        scan: Option<&ContactScan>,
        found: &mut Findings,
    ) {
        let short_net =
            ShortNet { net: target.membership, name: target.name.clone(), terminals: target.terminals.clone(), pads: Vec::new(), network: None };
        let unavailable = |message: String, found: &mut Findings| {
            let (at, items) = self.representative_copper(geometry, target.membership);
            found.push(Violation {
                origin: super::Origin::Standard,
                kind: Kind::ViaCountUnavailable,
                message,
                at,
                items,
                clearance: None,
                nets: vec![short_net.clone()],
                measure: None,
            });
        };

        if let Some(message) = self.blocked(target) {
            unavailable(message, found);
            return;
        }

        let copper = copper_cache.get_or_insert_with(|| BoardCopper::from_geometry(view, geometry, fill.cloned(), &self.target_items));
        copper.admit(target.membership, &self.slots);
        let primary_persistent = target.persistent_nets.first().copied();
        let mut topology = match graph::topology_scanned(copper, target.membership, primary_persistent, ZoneCopper::TouchedFillOrOutline, scan) {
            Ok(topology) => topology,
            Err(error) => {
                unavailable(format!("Net {} via count was not measured: {error}.", target.name), found);
                return;
            }
        };

        // Check whether any zone belonging to any of this net's persistent IDs touches its copper,
        // including secondary persistent IDs on a pending merge or zones missing from a partial fill.
        let mut touches_pour = !topology.zone_touched.is_empty();
        if !touches_pour {
            for &net_id in &target.persistent_nets {
                if let Some(fill) = fill {
                    let filled_for_net: Vec<_> = fill.zones.iter().filter(|zone| zone.net == net_id).collect();
                    if filled_for_net.iter().any(|zone| zone.islands.iter().any(|island| !island.contacts.is_empty())) {
                        touches_pour = true;
                        break;
                    }
                    // If an authored zone on this net did not produce fill entries, check its outline.
                    let missing_fill =
                        view.zones().iter().any(|zone| zone.net == net_id && !filled_for_net.iter().any(|filled| filled.id == zone.id));
                    if missing_fill {
                        match copper.outline_contacts(target.membership, net_id) {
                            Ok(contacts) if !contacts.is_empty() => {
                                touches_pour = true;
                                break;
                            }
                            Ok(_) => {}
                            Err(error) => {
                                unavailable(format!("Net {} via count was not measured: {error}.", target.name), found);
                                return;
                            }
                        }
                    }
                } else if Some(net_id) != primary_persistent {
                    match copper.outline_contacts(target.membership, net_id) {
                        Ok(contacts) if !contacts.is_empty() => {
                            touches_pour = true;
                            break;
                        }
                        Ok(_) => {}
                        Err(error) => {
                            unavailable(format!("Net {} via count was not measured: {error}.", target.name), found);
                            return;
                        }
                    }
                }
            }
        }
        if touches_pour {
            unavailable(format!("Net {} connects through a copper pour, so its via count was not measured.", target.name), found);
            return;
        }
        if !topology.refusals().is_empty() {
            unavailable(format!("Net {} via count was not measured: {}.", target.name, topology.refusals().join("; ")), found);
            return;
        }

        let indexed: Vec<_> = topology.edges.iter().enumerate().map(|(index, edge)| (edge.from, edge.to, index)).collect();
        let (node_count, edges, pads) = topology.compact(indexed);
        if pads.is_empty() || topology.vias.iter().any(|via| via.contacted.is_empty()) {
            unavailable(format!("Net {} is incomplete, so its via count was not measured.", target.name), found);
            return;
        }
        let (components, has_loop) = graph_shape(node_count, &edges);
        if components > 1 {
            unavailable(format!("Net {} is incomplete, so its via count was not measured.", target.name), found);
            return;
        }
        if has_loop {
            unavailable(format!("Net {} contains a copper loop, so its via count was not measured.", target.name), found);
            return;
        }

        let count = topology.vias.len();
        if count > target.limit as usize {
            let mut items: Vec<String> = topology.vias.iter().map(|via| via.id.to_string()).collect();
            items.sort();
            let at = items
                .first()
                .and_then(|first| view.vias().iter().find(|via| via.id.to_string() == *first).map(|via| via.at))
                .unwrap_or_else(|| self.representative_copper(geometry, target.membership).0);
            let noun = if count == 1 { "via" } else { "vias" };
            found.push(Violation {
                origin: super::Origin::Standard,
                kind: Kind::ViaCount,
                message: format!("Net {} has {count} {noun}, above the {} maximum.", target.name, target.limit),
                at,
                items,
                clearance: None,
                nets: vec![short_net],
                measure: None,
            });
        }
    }

    /// Pick a deterministic marker position and item list for an unmeasured net: vias on the net
    /// first (sorted by UUID), otherwise pads/tracks on the net, or origin when unplaced.
    fn representative_copper(&self, geometry: &BoardGeometry, membership: usize) -> (Point, Vec<String>) {
        let Some(indices) = self.target_items.get(&membership) else {
            return (Point { x_nm: 0, y_nm: 0 }, Vec::new());
        };
        let mut vias: Vec<(&str, Point)> = Vec::new();
        let mut others: Vec<(&str, Point)> = Vec::new();
        for &index in indices {
            let Some(item) = geometry.items.get(index) else { continue };
            if item.kind == crate::board::clearance::ObjectKind::Via {
                vias.push((item.name.as_str(), item.at));
            } else {
                others.push((item.name.as_str(), item.at));
            }
        }
        let chosen = if !vias.is_empty() { &mut vias } else { &mut others };
        chosen.sort_by(|left, right| left.0.cmp(right.0));
        chosen.dedup_by(|left, right| left.0 == right.0);
        let at = chosen.first().map_or(Point { x_nm: 0, y_nm: 0 }, |entry| entry.1);
        let items = chosen.iter().map(|entry| entry.0.to_owned()).collect();
        (at, items)
    }
}

/// Count connected components and detect any cycle in a compacted undirected copper graph.
fn graph_shape(node_count: usize, edges: &[(usize, usize, usize)]) -> (usize, bool) {
    let mut parent: Vec<usize> = (0..node_count).collect();
    let mut components = node_count;
    let mut has_loop = false;
    for &(from, to, _) in edges {
        let a = root(&mut parent, from);
        let b = root(&mut parent, to);
        if a == b {
            has_loop = true;
        } else {
            parent[b] = a;
            components = components.saturating_sub(1);
        }
    }
    (components, has_loop)
}

/// Union-find root with path halving.
fn root(parent: &mut [usize], mut node: usize) -> usize {
    while parent[node] != node {
        parent[node] = parent[parent[node]];
        node = parent[node];
    }
    node
}
