//! Whole-net correspondence between current schematic groups and accepted board membership.

use super::BoardView;
use crate::{
    Project,
    board::update::{NetOrigin, TerminalKey, includes_schematic_net},
    schematic::wiring::Connectivity,
};
use std::collections::{BTreeMap, BTreeSet};

/// The result of looking for the same electrical group in the other workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetCounterpart {
    /// The matching group index in the receiving workspace's snapshot.
    Matched(usize),
    /// A board update is needed to reconcile current and accepted connectivity.
    PendingUpdate,
    /// The source has no supported counterpart, such as an isolated pad-only group.
    Unavailable,
}

/// Read-only net correspondence. Indexes belong to the exact snapshot used to build it.
#[derive(Debug)]
pub struct NetCounterparts {
    schematic: Vec<NetCounterpart>,
    board: Vec<NetCounterpart>,
}

impl NetCounterparts {
    /// Look up a current project-wide schematic connectivity index.
    pub fn schematic_to_board(&self, index: usize) -> NetCounterpart {
        self.schematic.get(index).copied().unwrap_or(NetCounterpart::Unavailable)
    }

    /// Look up an accepted board membership index. Values outside the accepted range are
    /// unavailable, including synthetic memberships used for via intent.
    pub fn board_to_schematic(&self, index: usize) -> NetCounterpart {
        self.board.get(index).copied().unwrap_or(NetCounterpart::Unavailable)
    }
}

impl BoardView<'_> {
    /// Read a display label for one board membership in this exact snapshot.
    pub fn net_membership_name(self, index: usize) -> Option<String> {
        if let Some(name) = self.project.board.local_nets.name(index) {
            return Some(name.to_owned());
        }
        let name = if let Some(baseline) = &self.project.board.baseline {
            baseline.net_name(index)
        } else {
            let graph = self.project.borrowed_electrical_connectivity();
            graph.nets.get(index).map(|_| graph.net_name(index))
        };
        // A zone-only persistent net can have a synthetic membership even without via intent.
        name.or_else(|| self.project.accepted_net_memberships().names.remove(&index))
    }

    /// Every name [`Self::net_membership_name`] can give a net of this board, sorted and without
    /// repeats: the board's own net names, as an imported board keeps them whether or not a pad
    /// is on the net, the accepted or current schematic net names, and persistent membership
    /// names, including via intent and zone-only nets.
    pub fn net_membership_names(self) -> Vec<String> {
        let mut names: BTreeSet<String> = self.project.board.local_nets.names().map(|(_, name)| name).collect();
        if let Some(baseline) = &self.project.board.baseline {
            names.extend((0..).map_while(|index| baseline.net_name(index)));
        } else {
            let graph = self.project.borrowed_electrical_connectivity();
            names.extend((0..graph.nets.len()).map(|index| graph.net_name(index)));
        }
        names.extend(self.project.accepted_net_memberships().names.into_values());
        names.into_iter().collect()
    }

    /// Named board-local and assigned memberships, including routes without pad contacts.
    /// Indices are meaningful only in this board snapshot.
    pub fn net_intent_names(self) -> BTreeMap<usize, String> {
        self.project.board_intent_memberships().names
    }

    /// Sorted, deduplicated net-class UUIDs currently bound to persistent net `net` in this
    /// project's net registry, filtered to classes present in the project's net-class catalog.
    pub fn net_class_ids(self, net: uuid::Uuid) -> Vec<uuid::Uuid> {
        let Some(record) = self.project.net_registry.record(net) else {
            return Vec::new();
        };
        let classes = self.project.net_classes();
        let ids: BTreeSet<_> = record.class_bindings.iter().map(|binding| binding.class).filter(|class| classes.get(*class).is_some()).collect();
        ids.into_iter().collect()
    }

    /// Resolve both directions by complete physical-terminal membership. Names are presentation
    /// metadata. Legacy boards derive membership from the current schematic, so their indices
    /// coincide whenever a net has a board-eligible terminal.
    pub fn net_counterparts(self) -> NetCounterparts {
        let project = self.project;
        let graph = project.borrowed_electrical_connectivity();
        let current = projected_terminals(project, graph);
        let Some(baseline) = &project.board.baseline else {
            let rows: Vec<_> = current
                .iter()
                .enumerate()
                .map(|(index, terminals)| if terminals.is_empty() { NetCounterpart::Unavailable } else { NetCounterpart::Matched(index) })
                .collect();
            return NetCounterparts { schematic: rows.clone(), board: rows };
        };
        let accepted = baseline.terminal_net_index();
        let mut results = NetCounterparts {
            schematic: vec![NetCounterpart::Unavailable; current.len()],
            board: vec![NetCounterpart::Unavailable; baseline.nets.len()],
        };
        for (index, terminals) in current.iter().enumerate() {
            let mut candidates = terminals.iter().filter_map(|key| accepted.get(&(key.component, key.terminal.as_str())).copied());
            if let Some(first) = candidates.next() {
                let matches = baseline.nets[first].accepted_origin() != Some(NetOrigin::PadOnly)
                    && terminals.len() == baseline.nets[first].terminals.len()
                    && baseline.nets[first].terminals.iter().all(|key| terminals.contains(key));
                if matches {
                    results.schematic[index] = NetCounterpart::Matched(first);
                    results.board[first] = NetCounterpart::Matched(index);
                } else {
                    results.schematic[index] = NetCounterpart::PendingUpdate;
                    for accepted in std::iter::once(first).chain(candidates) {
                        results.board[accepted] = NetCounterpart::PendingUpdate;
                    }
                }
            } else if includes_schematic_net(terminals.len(), !graph.net_names(index).is_empty(), || {
                terminals.first().is_some_and(|terminal| has_multiple_desired_lands(project, terminal))
            }) {
                results.schematic[index] = NetCounterpart::PendingUpdate;
            }
        }
        for (index, net) in baseline.nets.iter().enumerate() {
            if results.board[index] == NetCounterpart::Unavailable && net.accepted_origin() == Some(NetOrigin::Schematic) {
                results.board[index] = NetCounterpart::PendingUpdate;
            }
        }
        results
    }
}

impl BoardView<'_> {
    /// Whether each project-wide schematic net has an accepted terminal on this board, in net order.
    /// Unlike [`Self::net_counterparts`], a pending update makes no difference: a net that has a
    /// pad here stays here until an update removes it, also when its component was since excluded from
    /// the board, and a new one is not here before it.
    pub(crate) fn schematic_nets_present(self) -> Vec<bool> {
        let accepted = self.project.board.baseline.as_ref().map(|baseline| baseline.terminal_net_index());
        let current = terminals_where(self.project, self.project.borrowed_electrical_connectivity(), |component| {
            accepted.is_some() || self.project.component_is_board_eligible(component)
        });
        let present = |key: &TerminalKey| accepted.as_ref().is_none_or(|accepted| accepted.contains_key(&(key.component, key.terminal.as_str())));
        current.iter().map(|terminals| terminals.iter().any(present)).collect()
    }
}

/// Use the same package priority as the update preview. Explicit assignments win over
/// the placed package. Legacy footprints without a map can only have one land per pin.
fn has_multiple_desired_lands(project: &Project, terminal: &TerminalKey) -> bool {
    let board = &project.board;
    let mapping = if let Some(assignment) = board.assignments.get(&terminal.component) {
        Some(&assignment.mapping)
    } else {
        board.by_component.get(&terminal.component).and_then(|&index| board.footprints().get(index)).and_then(|footprint| footprint.mapping.as_ref())
    };
    mapping.and_then(|mapping| mapping.get(&terminal.terminal)).is_some_and(|pads| pads.pads().len() > 1)
}

/// Strip schematic-only components and deduplicate shared unit appearances using the same
/// component terminal identities as board capture.
pub(super) fn projected_terminals(project: &Project, graph: &Connectivity) -> Vec<BTreeSet<TerminalKey>> {
    terminals_where(project, graph, |component| project.component_is_board_eligible(component))
}

/// The terminals of every schematic net, in net order, for the components that `include` accepts.
fn terminals_where(project: &Project, graph: &Connectivity, include: impl Fn(u64) -> bool) -> Vec<BTreeSet<TerminalKey>> {
    let symbols: BTreeMap<_, _> =
        project.all_symbols().filter(|symbol| include(symbol.component)).map(|symbol| (symbol.ordinal, symbol.component)).collect();
    graph
        .nets
        .iter()
        .map(|pins| {
            pins.iter().filter_map(|pin| Some(TerminalKey { component: *symbols.get(&pin.symbol)?, terminal: pin.number().into() })).collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::board::local_nets::{LocalNets, Row};
    use crate::board::track::tests::{copper_layers, route, routed_fixture, view};
    use crate::schematic::Point;
    use std::sync::Arc;

    /// A board-local net that only a track carries, as an imported board keeps it, is among the
    /// board's net names, next to the schematic's.
    #[test]
    fn board_net_names_include_nets_without_pads() {
        let mut session = routed_fixture();
        let layer = copper_layers(&session)[0];
        let start = Point { x_nm: -40_000_000, y_nm: -40_000_000 };
        route(&mut session, layer, &[start, Point { x_nm: -38_000_000, y_nm: -40_000_000 }]).unwrap();
        let track = view(&session).tracks().iter().find(|track| track.start == start || track.end == start).unwrap().id;
        let before = view(&session).net_membership_names();
        let mut project = session.snapshot().unwrap().as_ref().clone();
        {
            let board = Arc::make_mut(&mut project.board);
            let rows = vec![Row::Net { id: 1, name: "CLK 100 nm".into() }, Row::Copper { object: track, net: 1 }];
            board.local_nets = Arc::new(LocalNets::from_rows(rows, board).unwrap());
        }
        session.open_snapshot(Arc::new(project));
        let names = view(&session).net_membership_names();
        assert!(names.iter().any(|name| name == "CLK 100 nm"), "{names:?}");
        assert!(before.iter().all(|name| names.contains(name)), "the schematic's names stay");
        assert!(names.windows(2).all(|pair| pair[0] < pair[1]), "sorted without repeats");
    }
}
