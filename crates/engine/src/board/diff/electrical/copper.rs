//! Cross-revision observations over local physical islands; island numbers never cross snapshots.

use super::{ElectricalDiffError, NetChange, PhysicalOnlyCopper, PhysicalOnlyReason, RevisionSide, intent};
use crate::{
    board::{
        Pad,
        pad_groups::accepted_jumpers,
        track::{Track, comparison_islands, split_lands},
        view::BoardView,
    },
    nets::NetAddress,
};
use pcbcraft_units::NM_PER_MM;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct LandKey {
    component: u64,
    terminal: String,
    pad: String,
}

#[derive(Default)]
pub(super) struct Metrics {
    steps: BTreeMap<(i64, i64), i128>,
    lands: BTreeMap<LandKey, usize>,
}

impl Metrics {
    /// Count primitive steps exactly before measuring. Reflections have the same length;
    /// reversing, subdividing or reordering a segment cannot change the floating-point sum.
    fn add_track(&mut self, track: &Track) {
        let dx = (track.end.x_nm - track.start.x_nm).abs();
        let dy = (track.end.y_nm - track.start.y_nm).abs();
        let (mut a, mut b) = (dx, dy);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        if a != 0 {
            *self.steps.entry((dx / a, dy / a)).or_default() += i128::from(a);
        }
    }

    /// Measure each direction once in sorted order and round only the net total.
    fn length_nm(&self) -> i64 {
        let mut total = 0.0;
        for (&(x, y), &count) in &self.steps {
            let dx = i128::from(x) * count;
            let dy = i128::from(y) * count;
            total += (dx as f64).hypot(dy as f64);
        }
        total.round() as i64
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Membership {
    Projected(usize),
    BoardLocal(usize),
}

/// Resolve a verified set through its mapped members, not the baseline's transient net ordinal.
/// A set lends a net to its unmapped pads only when every mapped member resolves to that net.
pub(super) fn jumper_intent<'a>(view: BoardView<'a>, by_terminal: &BTreeMap<(u64, &str), usize>) -> BTreeMap<(u64, &'a str), usize> {
    let board = &view.project().board;
    let mut inherited = BTreeMap::new();
    for (id, sets) in accepted_jumpers(view) {
        let Some(placement) = board.placement(id) else { continue };
        let terminals = placement.terminals_by_pad();
        for set in sets {
            let mut mapped = set.pads.iter().filter_map(|pad| by_terminal.get(&(placement.component, *terminals.get(pad)?)).copied());
            let Some(net) = mapped.next() else { continue };
            if mapped.all(|other| other == net) {
                inherited.extend(set.pads.into_iter().map(|pad| ((id, pad), net)));
            }
        }
    }
    inherited
}

/// Compute each side independently, using local memberships only to attribute islands that
/// contact exactly one net. An explicit via is evidence only if its native address projects
/// to a local intent net. Automatic vias and isolated tracks never acquire independent intent.
pub(super) fn measure(
    view: BoardView<'_>,
    nets: &[intent::Net],
    pairs: &[intent::Pair],
    side: RevisionSide,
    fallback: &mut Vec<PhysicalOnlyCopper>,
) -> Result<Vec<Metrics>, ElectricalDiffError> {
    let by_terminal: BTreeMap<_, _> = nets.iter().enumerate().flat_map(|(net, row)| row.tokens().map(move |key| (key, net))).collect();
    let by_id = intent::uuid_index(nets);
    let mut lands = Vec::new();
    for footprint in view.footprints() {
        if footprint.pad_copper_error.is_some() {
            return Err(ElectricalDiffError::UnresolvedPadGeometry);
        }
        for pad in footprint.pads {
            for land in split_lands(&footprint.id, pad) {
                land.validate_material().map_err(|_| ElectricalDiffError::UnresolvedPadGeometry)?;
                lands.push(land);
            }
        }
    }
    let tracks = view.tracks();
    let vias = view.vias();
    let board = &view.project().board;
    let jumpers = jumper_intent(view, &by_terminal);
    let pad_intent: Vec<_> = lands
        .iter()
        .map(|land| {
            let pad = Pad::parse(&land.key.0, &land.key.1)?;
            if let Some((net, _)) = board.local_nets.pad(pad) {
                return Some((Membership::BoardLocal(net), None));
            }
            if let Some((component, terminal)) = board.component_pin_for(pad)
                && let Some(&net) = by_terminal.get(&(component, terminal))
            {
                let key = LandKey { component, terminal: terminal.into(), pad: land.key.1.clone() };
                return Some((Membership::Projected(net), Some(key)));
            }
            let &net = jumpers.get(&(pad.footprint, pad.number.as_str()))?;
            Some((Membership::Projected(net), None))
        })
        .collect();
    let mut metrics: Vec<_> = (0..nets.len()).map(|_| Metrics::default()).collect();
    let (islands, _) = comparison_islands(&lands, tracks, vias, &crate::board::pad_groups::DirectPadTies::capture(view));
    let start = fallback.len();
    for (island, members) in islands.into_iter().enumerate() {
        let mut local = BTreeSet::new();
        let mut unresolved_via = false;
        for &node in &members {
            if let Some((net, key)) = pad_intent.get(node).and_then(Option::as_ref) {
                local.insert(*net);
                if let (Membership::Projected(net), Some(key)) = (net, key)
                    && pairs.get(*net).is_some_and(Result::is_ok)
                    && let Some(row) = metrics.get_mut(*net)
                {
                    row.lands.insert(key.clone(), island);
                }
            }
            let Some(index) = node.checked_sub(lands.len()) else { continue };
            let via = index.checked_sub(tracks.len()).and_then(|i| vias.get(i));
            let object = tracks.get(index).map(|track| track.id).or_else(|| via.map(|via| via.id));
            if let Some(net) = object.and_then(|id| board.local_nets.copper(id)) {
                local.insert(Membership::BoardLocal(net));
            }
            if let Some(address) = via.and_then(|via| via.net_assignment) {
                match by_id.get(&address.net).copied().filter(|net| nets.get(*net).is_some_and(|row| row.address == Some(address))) {
                    Some(net) => {
                        local.insert(Membership::Projected(net));
                    }
                    None => unresolved_via = true,
                }
            }
        }
        // A short does not grant ownership to either touching net. Only the pad partition is
        // geometric; length sums exclude every route object in a conflicting/contact-unknown island.
        let attribution = match (local.len(), local.first(), unresolved_via) {
            (_, _, true) => Err(PhysicalOnlyReason::UnresolvedViaIntent),
            (0, _, _) => Err(PhysicalOnlyReason::NoNetIntent),
            (1, Some(&Membership::Projected(net)), _) if pairs.get(net).is_some_and(Result::is_ok) => Ok(net),
            (1, _, _) => Err(PhysicalOnlyReason::UnmatchedNet),
            _ => Err(PhysicalOnlyReason::ConflictingNetIntent),
        };
        for node in members.into_iter().filter_map(|node| node.checked_sub(lands.len())) {
            match (tracks.get(node), attribution) {
                (Some(track), Ok(net)) => {
                    if let Some(row) = metrics.get_mut(net) {
                        row.add_track(track);
                    }
                }
                (Some(track), Err(reason)) => {
                    fallback.push(PhysicalOnlyCopper { side, id: track.id, reason, length_mm: Some(mm(length_nm(track).round() as i64)) })
                }
                (None, Err(reason)) => {
                    if let Some(via) = node.checked_sub(tracks.len()).and_then(|index| vias.get(index)) {
                        fallback.push(PhysicalOnlyCopper { side, id: via.id, reason, length_mm: None });
                    }
                }
                (None, Ok(_)) => {}
            }
        }
    }
    if let Some(rows) = fallback.get_mut(start..) {
        rows.sort_unstable_by_key(|item| item.id);
    }
    Ok(metrics)
}

/// Report differences, not matching observations. Shared pad tokens compare partitions by
/// correspondence rather than comparing the arbitrary ordinals of two contact graphs.
pub(super) fn change(net: NetAddress, before: &Metrics, after: &Metrics) -> Option<NetChange> {
    let shared = before.lands.iter().filter_map(|(key, &old)| Some((old, *after.lands.get(key)?)));
    let mut forward = BTreeMap::<_, BTreeSet<_>>::new();
    let mut reverse = BTreeMap::<_, BTreeSet<_>>::new();
    for (old, new) in shared {
        forward.entry(old).or_default().insert(new);
        reverse.entry(new).or_default().insert(old);
    }
    let split_islands = forward.values().filter(|peers| peers.len() > 1).count();
    let joined_islands = reverse.values().filter(|peers| peers.len() > 1).count();
    let before_nm = before.length_nm();
    let after_nm = after.length_nm();
    let delta = after_nm - before_nm;
    (delta != 0 || split_islands != 0 || joined_islands != 0).then(|| NetChange {
        net,
        before_length_mm: mm(before_nm),
        after_length_mm: mm(after_nm),
        length_delta_mm: mm(delta),
        split_islands,
        joined_islands,
    })
}

/// Physical-only observations describe individual stored segments.
fn length_nm(track: &Track) -> f64 {
    ((track.end.x_nm - track.start.x_nm) as f64).hypot((track.end.y_nm - track.start.y_nm) as f64)
}

fn mm(nm: i64) -> f64 {
    nm as f64 / NM_PER_MM as f64
}
