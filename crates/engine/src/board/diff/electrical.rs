//! Read-only routed length and copper connectivity comparison using persistent net identity.

mod copper;
mod intent;

use crate::{
    Project,
    board::{update::TerminalKey, view::BoardTarget},
    nets::NetAddress,
};
use serde::Serialize;
use uuid::Uuid;

/// The electrical comparison requires an addressable board with linear copper on both sides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElectricalDiffError {
    MissingBeforeBoard,
    MissingAfterBoard,
    UnsupportedArcs,
    UnsupportedTeardrops,
    UnsupportedPostMachining,
    UnresolvedPadGeometry,
}

/// Which immutable input a diagnostic describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionSide {
    Before,
    After,
}

/// Why this physical-intent net could not take part in an electrical comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnmatchedReason {
    /// The accepted terminals no longer describe a complete current schematic group.
    AcceptedTopologyDiffers,
    /// The native schematic identity projection could not resolve the current graph.
    UnresolvedSchematicIdentity,
    /// The current group has no active saved net identity.
    MissingPersistentNetId,
    /// The registry has an unresolved choice or the comparison is not one-to-one.
    AmbiguousTopology,
    /// The other revision has no candidate with the same persistent address.
    NoCounterpart,
    /// The other revision has the address but cannot prove its association.
    CounterpartUnresolved,
}

/// One net excluded from the electrical changes. The terminals locate the net within `side`;
/// those board-local component handles are not cross-revision identities.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UnmatchedNet {
    pub side: RevisionSide,
    pub reason: UnmatchedReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<NetAddress>,
    pub terminals: Vec<TerminalKey>,
}

/// Why a track or via remains physical-only in this comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PhysicalOnlyReason {
    NoNetIntent,
    UnmatchedNet,
    ConflictingNetIntent,
    UnresolvedViaIntent,
}

/// A track or via with no unambiguous, matched electrical attribution. Its ID can be used
/// with the authored-object comparison. A via has no planar routed length.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PhysicalOnlyCopper {
    pub side: RevisionSide,
    pub id: Uuid,
    pub reason: PhysicalOnlyReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length_mm: Option<f64>,
}

/// Changed observations for one net matched by its scoped persistent UUID.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NetChange {
    pub net: NetAddress,
    /// Track centreline subtotals for unambiguously attributed copper only, not via barrels.
    pub before_length_mm: f64,
    pub after_length_mm: f64,
    pub length_delta_mm: f64,
    /// Before islands separated into multiple after islands among pads present on both sides.
    pub split_islands: usize,
    /// After islands joined from multiple before islands among pads present on both sides.
    pub joined_islands: usize,
}

/// Electrical changes sorted by net UUID, plus side-specific diagnostics (not changes).
/// Only physical lands, straight tracks and through vias participate; no zone fill or DRC.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ElectricalDiff {
    pub board: BoardTarget,
    pub changes: Vec<NetChange>,
    pub unmatched: Vec<UnmatchedNet>,
    pub physical_only: Vec<PhysicalOnlyCopper>,
}

/// Compare immutable revisions of the same explicitly addressed board. Missing boards, arcs,
/// via teardrops, unsupported machining or unresolved pad geometry refuse the comparison.
/// Missing or ambiguous identity retains separate physical evidence
/// rather than guessing a net. Does not edit the board, registry, or accepted baseline.
pub fn compare(before: &Project, after: &Project, board: BoardTarget) -> Result<ElectricalDiff, ElectricalDiffError> {
    let before_view = before.board_view(board).ok_or(ElectricalDiffError::MissingBeforeBoard)?;
    let after_view = after.board_view(board).ok_or(ElectricalDiffError::MissingAfterBoard)?;
    if !before_view.arc_tracks().is_empty() || !after_view.arc_tracks().is_empty() {
        return Err(ElectricalDiffError::UnsupportedArcs);
    }
    if !before_view.teardrops().is_empty() || !after_view.teardrops().is_empty() {
        return Err(ElectricalDiffError::UnsupportedTeardrops);
    }
    if before_view.require_post_machining_support().is_err() || after_view.require_post_machining_support().is_err() {
        return Err(ElectricalDiffError::UnsupportedPostMachining);
    }
    let before = intent::project_intent(before_view);
    let after = intent::project_intent(after_view);
    let (forward, reverse) = intent::correspondence(&before, &after, &before_view.project().net_registry, &after_view.project().net_registry);
    let mut physical_only = Vec::new();
    let old = copper::measure(before_view, &before, &forward, RevisionSide::Before, &mut physical_only)?;
    let new = copper::measure(after_view, &after, &reverse, RevisionSide::After, &mut physical_only)?;
    let mut changes = Vec::new();
    for ((net, peer), metrics) in before.iter().zip(&forward).zip(&old) {
        let (Ok(peer), Some(net)) = (peer, net.address) else { continue };
        let Some(peer_metrics) = new.get(*peer) else { continue };
        if let Some(change) = copper::change(net, metrics, peer_metrics) {
            changes.push(change);
        }
    }
    changes.sort_unstable_by_key(|change| change.net.net);
    let mut unmatched = Vec::new();
    for (side, nets, pairs) in [(RevisionSide::Before, before, forward), (RevisionSide::After, after, reverse)] {
        unmatched.extend(
            nets.into_iter()
                .zip(pairs)
                .filter_map(|(net, pair)| Some(UnmatchedNet { side, reason: pair.err()?, net: net.address, terminals: net.terminals })),
        );
    }
    Ok(ElectricalDiff { board, changes, unmatched, physical_only })
}

#[cfg(test)]
mod tests;
