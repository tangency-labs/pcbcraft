//! Snapshot-local association of physical intent with existing schematic identity.

use super::UnmatchedReason;
use crate::{
    board::{
        update::{NetOrigin, TerminalKey},
        view::BoardView,
    },
    identity::Kind,
    nets::{NetAddress, Registry, State},
};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub(super) struct Net {
    pub terminals: Vec<TerminalKey>,
    pub address: Option<NetAddress>,
    stable: Vec<Option<Uuid>>,
    unavailable: Option<UnmatchedReason>,
}

impl Net {
    /// Cross-revision overlap uses only held schematic component UUIDs and terminal tokens.
    fn tokens(&self) -> impl Iterator<Item = (Uuid, &str)> {
        self.terminals.iter().zip(&self.stable).filter_map(|(key, id)| Some(((*id)?, key.terminal.as_str())))
    }

    /// Unmatched copper still has local membership, so it can veto attribution on a mixed island.
    pub(super) fn memberships(&self) -> impl Iterator<Item = ((u64, &str), Option<Uuid>)> {
        self.terminals.iter().zip(&self.stable).map(|(key, id)| ((key.component, key.terminal.as_str()), *id))
    }
}

/// Resolve current identity onto accepted membership only when all eligible logical terminals
/// agree in this snapshot. Baselines preserve terminal membership but don't store net UUIDs.
/// A new board with no accepted history uses current schematic intent.
pub(super) fn project_intent(view: BoardView<'_>) -> Vec<Net> {
    let project = view.project();
    let baseline = project.board.baseline.as_deref();
    let electrical = project.electrical_connectivity();
    let ids = project.persistent_net_ids();
    let ambiguous: BTreeSet<_> = project
        .net_registry
        .records
        .iter()
        .filter_map(|record| match &record.state {
            State::Ambiguous { branches, .. } => Some(branches.as_slice()),
            _ => None,
        })
        .flatten()
        .copied()
        .collect();
    let symbols: BTreeMap<_, _> = project.all_symbols().map(|symbol| (symbol.ordinal, symbol.component)).collect();
    let mut current = BTreeMap::<Vec<TerminalKey>, Vec<Option<Uuid>>>::new();
    let mut pinless = BTreeSet::new();
    for (index, terminals) in electrical.nets.iter().enumerate() {
        let mut keys: Vec<_> = terminals
            .iter()
            .filter_map(|pin| {
                let component = *symbols.get(&pin.symbol)?;
                project.component_is_board_eligible(component).then(|| TerminalKey { component, terminal: pin.number().into() })
            })
            .collect();
        keys.sort_unstable();
        keys.dedup();
        let id = ids.as_ref().ok().and_then(|ids| ids.get(index).copied().flatten());
        if keys.is_empty() {
            // Active nets with only board-excluded schematic pins (such as power symbols) act as
            // terminal-free intent unless they collide with a component still accepted in baseline.
            let collides_with_baseline = baseline.is_some_and(|baseline| {
                terminals.iter().any(|pin| symbols.get(&pin.symbol).is_some_and(|component| baseline.components.contains_key(component)))
            });
            if !collides_with_baseline {
                pinless.extend(id);
            }
        } else if baseline.is_some() || keys.len() >= 2 || !electrical.net_names(index).is_empty() || id.is_some() {
            current.entry(keys).or_default().push(id);
        }
    }

    let make_net = |terminals: Vec<TerminalKey>, candidates: Option<&[Option<Uuid>]>| {
        let id = match candidates {
            Some([id]) => *id,
            _ => None,
        };
        let stable: Vec<_> = terminals.iter().map(|key| project.object_ids().get((Kind::PartInstance, key.component))).collect();
        let unavailable = if ids.is_err() {
            Some(UnmatchedReason::UnresolvedSchematicIdentity)
        } else if candidates.is_none() {
            Some(UnmatchedReason::AcceptedTopologyDiffers)
        } else if candidates.is_some_and(|rows| rows.len() != 1) || id.is_some_and(|id| ambiguous.contains(&id)) {
            Some(UnmatchedReason::AmbiguousTopology)
        } else if id.is_none() {
            Some(UnmatchedReason::MissingPersistentNetId)
        } else if stable.iter().any(Option::is_none) {
            Some(UnmatchedReason::MissingPersistentTerminalId)
        } else {
            None
        };
        let address = id.map(|net| NetAddress { project: view.target.project, scope: project.net_scope(), net });
        Net { terminals, address, stable, unavailable }
    };
    let mut projected: Vec<_> = if let Some(baseline) = baseline {
        baseline
            .nets
            .iter()
            .map(|row| {
                let candidates =
                    (row.accepted_origin() == Some(NetOrigin::Schematic)).then(|| current.get(&row.terminals).map(Vec::as_slice)).flatten();
                make_net(row.terminals.clone(), candidates)
            })
            .collect()
    } else {
        current.into_iter().map(|(keys, candidates)| make_net(keys, Some(&candidates))).collect()
    };
    // Genuinely pinless networks can own native explicit vias; they cannot stand in for
    // an accepted pin-bearing group whose eligible membership no longer agrees.
    projected.extend(pinless.into_iter().map(|id| make_net(Vec::new(), Some(&[Some(id)]))));
    projected
}

/// Scoped UUID is the only pairing key. Shared terminals and saved lineage can disprove
/// one-to-one correspondence but never establish it. Indices never leave their snapshot.
pub(super) fn correspondence(before: &[Net], after: &[Net], before_registry: &Registry, after_registry: &Registry) -> (Vec<Pair>, Vec<Pair>) {
    let mut forward = vec![BTreeSet::new(); before.len()];
    let mut reverse = vec![BTreeSet::new(); after.len()];
    let before_ids = uuid_index(before);
    let after_ids = uuid_index(after);
    let mut link = |old: usize, new: usize| {
        if let Some(peers) = forward.get_mut(old) {
            peers.insert(new);
        }
        if let Some(peers) = reverse.get_mut(new) {
            peers.insert(old);
        }
    };
    let mut by_token = BTreeMap::<_, Vec<_>>::new();
    for (index, net) in after.iter().enumerate() {
        for token in net.tokens() {
            by_token.entry(token).or_default().push(index);
        }
    }
    for (index, net) in before.iter().enumerate() {
        let id_peer = net.address.and_then(|a| after_ids.get(&a.net).copied());
        let peers = net.tokens().filter_map(|token| by_token.get(&token)).flatten().copied().chain(id_peer);
        for peer in peers {
            link(index, peer);
        }
    }
    visit_new_lineage(after, &before_ids, after_registry, &mut link);
    visit_new_lineage(before, &after_ids, before_registry, |source, old| link(old, source));
    (resolve(before, after, &forward, &reverse), resolve(after, before, &reverse, &forward))
}

/// An unshared branch can inherit a veto through retired or ambiguous intermediate
/// records. Stop at the first opposite-side UUID or a still-active local record. A local
/// visited set also bounds traversal of repeated or cyclic historical references.
fn visit_new_lineage(local: &[Net], other_ids: &BTreeMap<Uuid, usize>, registry: &Registry, mut visit: impl FnMut(usize, usize)) {
    let records: BTreeMap<_, _> = registry.records.iter().map(|record| (record.id, record)).collect();
    let mut seen = BTreeSet::new();
    let mut pending = Vec::new();
    for (index, net) in local.iter().enumerate() {
        let Some(record) = net.address.filter(|a| !other_ids.contains_key(&a.net)).and_then(|a| records.get(&a.net)) else { continue };
        seen.clear();
        seen.insert(record.id);
        pending.extend(record.lineage.iter().filter_map(|source| source.net));
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            if let Some(&source) = other_ids.get(&id) {
                visit(source, index);
            } else if let Some(record) = records.get(&id).filter(|record| !matches!(record.state, State::Active {})) {
                pending.extend(record.lineage.iter().filter_map(|source| source.net));
            }
        }
    }
}

pub(super) type Pair = Result<usize, UnmatchedReason>;

/// A projected UUID identifies at most one local net. The outer board compare has already
/// required one project and board, so every address here has the same owner scope.
pub(super) fn uuid_index(nets: &[Net]) -> BTreeMap<Uuid, usize> {
    nets.iter().enumerate().filter_map(|(index, net)| Some((net.address?.net, index))).collect()
}

/// Reject split/merge candidates in both directions, including a surviving UUID branch.
/// An unavailable peer cannot authorize any electrical deltas.
fn resolve(local: &[Net], other: &[Net], edges: &[BTreeSet<usize>], back: &[BTreeSet<usize>]) -> Vec<Pair> {
    local
        .iter()
        .zip(edges)
        .map(|(net, peers)| {
            if peers.len() > 1 || peers.iter().any(|peer| back.get(*peer).is_some_and(|row| row.len() > 1)) {
                return Err(UnmatchedReason::AmbiguousTopology);
            }
            if let Some(reason) = net.unavailable {
                return Err(reason);
            }
            let peer = peers.first().copied().ok_or(UnmatchedReason::NoCounterpart)?;
            let counterpart = other.get(peer).filter(|other| other.address == net.address).ok_or(UnmatchedReason::NoCounterpart)?;
            if counterpart.unavailable.is_some() || net.terminals.is_empty() != counterpart.terminals.is_empty() {
                return Err(UnmatchedReason::CounterpartUnresolved);
            }
            Ok(peer)
        })
        .collect()
}
