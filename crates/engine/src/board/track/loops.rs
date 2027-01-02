//! Loop removal after re-route (`pcb.add_tracks` with `remove_loops: true`) and
//! the editor's revision-bound last-route cleanup.
//!
//! When a new route (or the last placed route) closes a cycle with
//! existing copper on the same island, redundant old chains in that cycle are removed in
//! the same undo step while keeping pad connectivity and copper outside the cycle intact.
//!
//! Old paths wider than the new route, containing locked copper, a segment holding the
//! island's only board-local net assignment, copper touching a copper pour that may carry the
//! island's net, or an internal via with an explicit net assignment or a test-point mark are
//! kept and reported in the result. Pours are kept out of the cleanup graph, so copper that a
//! pour may join to other copper is never deleted. Locks take
//! precedence: a wider path that also holds protected copper is reported in `kept_locked`
//! only. A segment that is only split keeps its board-local assignment on the surviving
//! tails, so splitting it never counts as losing the island's net. Removals that would
//! disconnect any surviving item, create a new contact between a split tail and copper
//! outside the original island (or hit the narrow-phase pair cap during that check), or
//! delete an island's only board-local assignment whole, are cancelled for the island.
//!
//! Circular tracks take part like straight ones, with their exact sweep, but are never split.
use super::*;
use crate::board::{
    arc::{ArcTrack, Direction, geometry::ArcGeometry},
    local_nets::LocalNets,
    pad_groups::{DirectPadTies, allows_direct_pad_tie},
    work::yield_unit,
    zones::Zone,
};
use pcbcraft_geometry::planar::Regions;
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, btree_map::Entry},
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Waker},
};

/// Work items processed between cooperative yields during budgeted loop removal.
pub(super) const WORK_CHUNK: usize = 64;

/// One old straight track physically split by loop removal, keeping its non-redundant outer tail(s).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SplitTrack {
    /// Original track UUID removed from the board.
    pub original: Uuid,
    /// Fresh UUID(s) of the surviving tail segment(s), in UUID order.
    pub kept_tracks: Vec<Uuid>,
}

/// Maximum touching item pairs processed on one affected island before refusing loop cleanup.
/// Bounds contact-scan work on dense overlapping clusters without storing a contact-pair buffer.
pub(super) const MAX_CONTACT_PAIRS: usize = 262_144;

/// Maximum interior contact split entries (and added-via bridge links) accumulated on one
/// affected island before refusing loop cleanup. Bounds graph expansion in memory and time.
const MAX_INTERIOR_CONTACTS: usize = 65_536;

/// Materialized split-tail count at or above which external-copper contact checks build a
/// resumable spatial index over the split tails instead of testing every tail directly.
pub(super) const TAIL_INDEX_THRESHOLD: usize = 16;

// A cancelled split leaves no tails in the report. Observe the index build in stepped tests.
#[cfg(test)]
thread_local! {
    pub(super) static INDEXED_TAILS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Result of loop removal for one `pcb.add_tracks` edit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoopRemovalReport {
    /// Free Highlight drags can change connectivity, so no cleanup search ran.
    pub skipped_copper_collisions: bool,
    /// Track segments added by this route, in UUID order.
    pub added_tracks: Vec<Uuid>,
    /// Vias added by this route, in UUID order.
    pub added_vias: Vec<Uuid>,
    /// Redundant old track segments removed (including originals replaced by split tails), in UUID order.
    pub removed_tracks: Vec<Uuid>,
    /// Redundant old circular tracks removed, in UUID order.
    pub removed_arcs: Vec<Uuid>,
    /// Redundant old vias removed along with their loops, in UUID order.
    pub removed_vias: Vec<Uuid>,
    /// Authored teardrops removed because their attached track or via was removed, in UUID order.
    pub removed_teardrops: Vec<Uuid>,
    /// Old straight tracks physically split at interior loop contacts, sorted by original UUID.
    pub split_tracks: Vec<SplitTrack>,
    /// Old loop track segments kept because the new route is narrower and the path holds no
    /// locked or protected copper (those paths are reported in `kept_locked` only), in UUID order.
    pub kept_narrower: Vec<Uuid>,
    /// Old loop copper kept by locks, authored via assignments, test-point marks, an island's
    /// only board-local track assignment, or contact with a copper pour that may carry the
    /// island's net, in UUID order.
    pub kept_locked: Vec<Uuid>,
    /// Internal old vias kept because `remove_vias` was false, in UUID order.
    pub kept_vias: Vec<Uuid>,
}

impl LoopRemovalReport {
    /// Whether any old track, circular track, via or teardrop was removed.
    pub fn changed(&self) -> bool {
        !self.removed_tracks.is_empty() || !self.removed_arcs.is_empty() || !self.removed_vias.is_empty() || !self.removed_teardrops.is_empty()
    }

    /// JSON diff returned to command and MCP callers.
    pub fn report(&self, board: Uuid, dry_run: bool) -> Value {
        let mut result = json!({
            "board": board,
            "added_tracks": self.added_tracks,
            "added_vias": self.added_vias,
            "removed_tracks": self.removed_tracks,
            "removed_arcs": self.removed_arcs,
            "removed_vias": self.removed_vias,
            "removed_teardrops": self.removed_teardrops,
            "split_tracks": self.split_tracks,
            "kept_narrower": self.kept_narrower,
            "kept_locked": self.kept_locked,
            "kept_vias": self.kept_vias,
            "changed": self.changed(),
            "dry_run": dry_run,
        });
        if self.skipped_copper_collisions {
            result["cleanup_skipped"] = json!("allow_copper_collisions");
        }
        result
    }
}

/// Resumable planner future returning the updated candidate and report or a command
/// error, including a cap, identity-allocation or footprint rule-area refusal.
type PlannerFuture = Pin<Box<dyn Future<Output = Result<(Arc<Project>, LoopRemovalReport), CommandError>> + Send>>;

/// Own candidate inputs while native or browser work queues advance loop removal in
/// bounded units. Dropping the planner cancels all remaining work without mutating state.
pub(super) struct Planner {
    work: PlannerFuture,
    completed: usize,
}

/// Route item -> (placement order, cleanup disabled, explicit terminal landing).
type PlacementHistory = BTreeMap<Uuid, (usize, bool, bool)>;

impl Planner {
    /// Test fixtures without interactive placement history.
    #[cfg(test)]
    pub(super) fn new(
        source: Arc<Project>,
        candidate: Arc<Project>,
        lands: Arc<Vec<Land>>,
        members: Vec<Vec<usize>>,
        added: BTreeSet<Uuid>,
        displaced: Option<BTreeSet<Uuid>>,
        remove_vias: bool,
    ) -> Self {
        Self::with_preserved(source, candidate, lands, members, added, displaced, remove_vias, PlacementHistory::new(), false)
    }

    /// Keep the pre-edit snapshot for split-tail rule checks. The first planning unit runs when polled.
    /// `Some(displaced)` indicates compound clearance validation, even for an empty set.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn with_preserved(
        source: Arc<Project>,
        candidate: Arc<Project>,
        lands: Arc<Vec<Land>>,
        members: Vec<Vec<usize>>,
        added: BTreeSet<Uuid>,
        displaced: Option<BTreeSet<Uuid>>,
        remove_vias: bool,
        preserved: PlacementHistory,
        reshaping: bool,
    ) -> Self {
        Self {
            work: Box::pin(remove_redundant_loops_async(source, candidate, lands, members, added, displaced, remove_vias, preserved, reshaping)),
            completed: 0,
        }
    }

    /// Consume at most `budget` units, retaining loop-removal state between polls.
    pub(super) fn step(&mut self, budget: usize) -> Option<Result<(Arc<Project>, LoopRemovalReport), CommandError>> {
        let mut context = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            match self.work.as_mut().poll(&mut context) {
                Poll::Ready(result) => return Some(result),
                Poll::Pending => self.completed = self.completed.saturating_add(1),
            }
        }
        None
    }

    /// Logical progress units completed so far.
    pub(super) fn completed(&self) -> usize {
        self.completed
    }
}

/// Return the cleaned candidate and report without publishing either. Displaced tracks and
/// vias are protected, not new route copper. With `remove_vias` off, keep chains that need
/// an old internal via removed. Only straight tracks can split; remove arcs only whole.
/// Without added tracks or arcs, return the candidate unchanged.
///
/// Keep the island's old copper if its tails would break connectivity, risk an external
/// contact, escape the original copper after compound clearance validation, exhaust the
/// external pair budget or exceed the track limit. Invalid arc geometry,
/// graph contact/expansion limits, ID allocation failures and forbidden split tails instead
/// fail the edit. Yield cooperatively so dropping the planner cancels the work without
/// changing the session.
#[allow(clippy::too_many_arguments)]
async fn remove_redundant_loops_async(
    source: Arc<Project>,
    candidate: Arc<Project>,
    lands: Arc<Vec<Land>>,
    members: Vec<Vec<usize>>,
    added: BTreeSet<Uuid>,
    displaced: Option<BTreeSet<Uuid>>,
    remove_vias: bool,
    preserved: PlacementHistory,
    reshaping: bool,
) -> Result<(Arc<Project>, LoopRemovalReport), CommandError> {
    let compound = displaced.is_some();
    let displaced = displaced.unwrap_or_default();
    let mut added_tracks = BTreeSet::new();
    let mut displaced_tracks = BTreeSet::new();
    let mut new_width_nm: Option<i64> = None;
    let joint = |layer: Uuid, p: Point| (layer, p.x_nm, p.y_nm);
    let mut fixed = Vec::new();
    for (step, track) in candidate.board.tracks.iter().enumerate() {
        if step > 0 && step.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if displaced.contains(&track.id) {
            displaced_tracks.insert(track.id);
        } else if added.contains(&track.id) {
            new_width_nm = Some(new_width_nm.map_or(track.width_nm, |w| w.min(track.width_nm)));
            added_tracks.insert(track.id);
            // Only reshapes change existing IDs. An unchanged end still leads back along
            // the user's approach to the drag, not along the redundant old detour.
            if let Ok(i) = source.board.tracks.binary_search_by_key(&track.id, |old| old.id) {
                let old = &source.board.tracks[i];
                if (old.start, old.end) != (track.start, track.end) {
                    for p in [track.start, track.end] {
                        if p == old.start || p == old.end {
                            fixed.push((joint(track.layer, p), track.id));
                        }
                    }
                }
            }
        }
    }
    // Rounded corners are part of the replacement, not old copper eligible for removal.
    for (step, arc) in candidate.board.arcs.iter().enumerate() {
        if step > 0 && step.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if displaced.contains(&arc.id) {
            displaced_tracks.insert(arc.id);
        } else if added.contains(&arc.id) {
            new_width_nm = Some(new_width_nm.map_or(arc.width_nm, |w| w.min(arc.width_nm)));
            added_tracks.insert(arc.id);
        }
    }
    let mut added_vias = BTreeSet::new();
    let mut displaced_vias = BTreeSet::new();
    for (step, via) in candidate.board.vias.iter().enumerate() {
        if step > 0 && step.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if displaced.contains(&via.id) {
            displaced_vias.insert(via.id);
        } else if added.contains(&via.id) {
            added_vias.insert(via.id);
        }
    }
    let mut report = LoopRemovalReport {
        added_tracks: collect_set_async(&added_tracks).await,
        added_vias: collect_set_async(&added_vias).await,
        ..LoopRemovalReport::default()
    };
    if added_tracks.is_empty() {
        return Ok((candidate, report));
    }
    // Protect unchanged approach legs up to a pad, via or branch. Otherwise a locked
    // or via-protected detour can make the solver cut the approach instead. Keep these
    // out of the report's added IDs: they were not themselves edited.
    if !fixed.is_empty() {
        let mut ends = BTreeMap::<_, Vec<_>>::new();
        for (step, t) in candidate.board.tracks.iter().enumerate() {
            if step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let (a, b) = (joint(t.layer, t.start), joint(t.layer, t.end));
            ends.entry(a).or_default().push((t.id, b));
            ends.entry(b).or_default().push((t.id, a));
        }
        let mut pins = BTreeSet::new();
        for (step, p) in lands.iter().map(|land| land.center).chain(candidate.board.vias.iter().map(|via| via.at)).enumerate() {
            if step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            pins.insert((p.x_nm, p.y_nm));
        }
        let mut steps = 0usize;
        while let Some((at, prev)) = fixed.pop() {
            steps += 1;
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if pins.contains(&(at.1, at.2)) {
                continue;
            }
            if let Some([a, b]) = ends.get(&at).map(Vec::as_slice) {
                let &(id, next) = if a.0 == prev { b } else { a };
                if !displaced_tracks.contains(&id) && added_tracks.insert(id) {
                    fixed.push((next, id));
                }
            }
        }
    }
    let new_width_nm = new_width_nm.unwrap_or(0);
    let direct_pad_ties =
        candidate.board_target().and_then(|target| candidate.board_view(target)).map_or_else(DirectPadTies::default, DirectPadTies::capture);
    yield_unit().await;

    // A reshaped branch is not a new path. Omitting it from the candidate's old graph
    // alone would turn the opposite side of an existing ring into removable bridges.
    let mut source_rings = BTreeSet::new();
    if reshaping {
        let original = Strand::all_async(&source).await?;
        let items = CopperItems { lands: &lands, tracks: &source.board.tracks, vias: &source.board.vias, arcs: &source.board.arcs };
        let mut builder = IslandBuilder::try_with_arcs(items).map_err(CommandError::InvalidParams)?;
        while !builder.step(WORK_CHUNK) {
            yield_unit().await;
        }
        builder.begin_pad_contacts();
        builder.install_direct_pad_ties(&lands, &direct_pad_ties);
        while !builder.step_pads(lands.len(), WORK_CHUNK) {
            yield_unit().await;
        }
        let empty = BTreeSet::new();
        let mut steps = 0usize;
        // Each replacement retains its source ID on one leg. Only source groups
        // containing changed copper can lose a ring edge during this reshape.
        for group in builder.finish_members() {
            let (mut pads, mut tracks, mut vias) = (Vec::new(), Vec::new(), Vec::new());
            let mut affected = false;
            for node in group {
                steps += 1;
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let Some(index) = node.checked_sub(lands.len()) else {
                    pads.push(node);
                    continue;
                };
                // Contact nodes are tracks, vias, arcs. Strands omit the via block.
                if (items.tracks.len()..items.tracks.len() + items.vias.len()).contains(&index) {
                    let via = index - items.tracks.len();
                    affected |= added.contains(&items.vias[via].id);
                    vias.push(via);
                } else {
                    let strand = if index < items.tracks.len() { index } else { index - items.vias.len() };
                    affected |= added.contains(&original[strand].id());
                    tracks.push(strand);
                }
            }
            if !affected {
                continue;
            }
            let ctx = IslandContext {
                lands: &lands,
                tracks: &original,
                vias: &source.board.vias,
                local_nets: &source.board.local_nets,
                safe_local_nets: &BTreeSet::new(),
                direct_pad_ties: &direct_pad_ties,
                island_lands: &pads,
                island_tracks: &tracks,
                island_vias: &vias,
                added_tracks: &empty,
                added_vias: &empty,
                preserved: &PlacementHistory::new(),
                displaced_tracks: &empty,
                displaced_vias: &empty,
                pour_items: &empty,
                prior_split_tails: &[],
                compound: false,
                new_width_nm,
                remove_vias,
            };
            ctx.solve_async(Topology::Capture(&mut source_rings)).await?;
        }
    }

    let n_lands = lands.len();
    let n_tracks = candidate.board.tracks.len();
    let n_vias = candidate.board.vias.len();
    let strands = Strand::all_async(&candidate).await?;
    let mut removed_tracks = BTreeSet::new();
    let mut removed_vias = BTreeSet::new();
    let mut planned_splits: Vec<PlannedSplit> = Vec::new();
    let mut kept_narrower = BTreeSet::new();
    let mut kept_locked = BTreeSet::new();
    let mut kept_vias = BTreeSet::new();
    let mut member_steps = 0usize;
    let mut pours = PourScan::new(candidate.board.zones.len());
    let mut accepted_split_tails: Vec<AcceptedSplitTail> = Vec::new();
    let mut projected_track_count = n_tracks;

    for (island_idx, island) in members.iter().enumerate() {
        member_steps = member_steps.saturating_add(1);
        if member_steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        let mut island_lands = Vec::new();
        let mut island_tracks = Vec::new();
        let mut island_vias = Vec::new();
        let mut has_added = false;
        let mut has_old_track = false;
        // Board-local nets carried by island items that always survive loop removal: pads, added
        // copper, and vias (an old via with a board-local assignment is protected, so never removed).
        // A via's board-local row counts only when the net resolver uses it: an explicit via net
        // address shadows that row (`node_membership_with_arcs`), even when the address is inactive.
        let local_nets = &candidate.board.local_nets;
        let mut safe_local_nets = BTreeSet::new();

        for &node in island {
            member_steps = member_steps.saturating_add(1);
            if member_steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if node < n_lands {
                island_lands.push(node);
                if let Some(member) = lands.get(node).and_then(|land| land.role_membership) {
                    safe_local_nets.insert(member);
                }
            } else if let Some(ti) = node.checked_sub(n_lands) {
                // The nodes follow as tracks, vias, then arcs; a strand index skips the vias.
                let strand = if ti < n_tracks { Some(ti) } else { ti.checked_sub(n_vias).filter(|strand| *strand >= n_tracks) };
                if let Some((index, strand)) = strand.and_then(|index| Some((index, strands.get(index)?))) {
                    island_tracks.push(index);
                    if added_tracks.contains(&strand.id()) {
                        has_added = true;
                        safe_local_nets.extend(local_nets.copper(strand.id()));
                    } else if displaced_tracks.contains(&strand.id()) {
                        // Displaced neighbor copper is never removed by loop removal, so it
                        // always survives like added copper.
                        safe_local_nets.extend(local_nets.copper(strand.id()));
                    } else {
                        has_old_track = true;
                    }
                } else if let Some(vi) = ti.checked_sub(n_tracks)
                    && let Some(via) = candidate.board.vias.get(vi)
                {
                    island_vias.push(vi);
                    if via.net_assignment.is_none() {
                        safe_local_nets.extend(local_nets.copper(via.id));
                    }
                    if added_vias.contains(&via.id) {
                        has_added = true;
                    }
                }
            }
        }

        if !has_added || !has_old_track {
            continue;
        }

        let mut strands_here = Vec::with_capacity(island_tracks.len());
        for &ti in &island_tracks {
            member_steps = member_steps.saturating_add(1);
            if member_steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let Some(strand) = strands.get(ti) {
                strands_here.push(strand);
            }
        }
        let pour_items = pours.old_items_in_pours_async(&candidate, &lands, &island_lands, &strands_here, &island_vias, &added).await;
        let ctx = IslandContext {
            lands: &lands,
            tracks: &strands,
            vias: &candidate.board.vias,
            local_nets,
            safe_local_nets: &safe_local_nets,
            direct_pad_ties: &direct_pad_ties,
            island_lands: &island_lands,
            island_tracks: &island_tracks,
            island_vias: &island_vias,
            added_tracks: &added_tracks,
            added_vias: &added_vias,
            preserved: &preserved,
            displaced_tracks: &displaced_tracks,
            displaced_vias: &displaced_vias,
            pour_items: &pour_items,
            prior_split_tails: &accepted_split_tails,
            compound,
            new_width_nm,
            remove_vias,
        };
        let outcome = ctx.solve_async(Topology::Preserve(&source_rings)).await?;
        // Reserve the entire island before publishing any tails or dependent removals. Whole
        // deletions free slots; each split reuses its original slot for the first tail.
        let mut island_count = projected_track_count;
        // Arcs share the removal set until reporting, but never free a straight-track slot.
        for id in &outcome.removed_tracks {
            member_steps = member_steps.saturating_add(1);
            if member_steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if candidate.board.tracks.binary_search_by_key(id, |track| track.id).is_ok() {
                island_count = island_count.saturating_sub(1);
            }
        }
        for split in &outcome.planned_splits {
            member_steps = member_steps.saturating_add(1);
            if member_steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            island_count = island_count.saturating_add(split.tail_spans.len().saturating_sub(1));
        }
        if island_count > MAX_TRACKS {
            extend_set_async(&mut kept_narrower, outcome.initial_kept_narrower).await;
            extend_set_async(&mut kept_locked, outcome.initial_kept_locked).await;
            extend_set_async(&mut kept_vias, outcome.initial_kept_vias).await;
            continue;
        }
        projected_track_count = island_count;
        // The external scan conservatively also checks earlier islands' original copper.
        if island_idx + 1 < members.len() && !outcome.planned_splits.is_empty() {
            for split in &outcome.planned_splits {
                member_steps = member_steps.saturating_add(1);
                if member_steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let radius = split.original.width_nm as f64 / 2.;
                for &(start, end) in &split.tail_spans {
                    member_steps = member_steps.saturating_add(1);
                    if member_steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    let contour = PadContour::capsule(start, end, radius);
                    let bounds = contour.bounds();
                    accepted_split_tails.push(AcceptedSplitTail { layer: split.original.layer, bounds, contour });
                }
            }
        }
        extend_set_async(&mut removed_tracks, outcome.removed_tracks).await;
        extend_set_async(&mut removed_vias, outcome.removed_vias).await;
        extend_vec_async(&mut planned_splits, outcome.planned_splits).await;
        extend_set_async(&mut kept_narrower, outcome.kept_narrower).await;
        extend_set_async(&mut kept_locked, outcome.kept_locked).await;
        extend_set_async(&mut kept_vias, outcome.kept_vias).await;
    }

    let mut added_split_tracks: Vec<Track> = Vec::new();
    let mut split_tracks_map: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
    let mut split_origins: BTreeMap<Uuid, Uuid> = BTreeMap::new();
    let mut tail_ends: BTreeMap<Uuid, (Point, Point)> = BTreeMap::new();
    let mut materialize_steps = 0usize;
    for split in planned_splits {
        materialize_steps = materialize_steps.saturating_add(1);
        if materialize_steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        let mut kept_ids = Vec::with_capacity(split.tail_spans.len());
        for (start, end) in split.tail_spans {
            materialize_steps = materialize_steps.saturating_add(1);
            if materialize_steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let id = crate::fresh_id()?;
            kept_ids.push(id);
            split_origins.insert(id, split.original.id);
            tail_ends.insert(id, (start, end));
            added_split_tracks.push(Track {
                id,
                locked: split.original.locked,
                layer: split.original.layer,
                width_nm: split.original.width_nm,
                start,
                end,
            });
        }
        sort_uuids_async(&mut kept_ids, &mut materialize_steps).await;
        removed_tracks.insert(split.original.id);
        split_tracks_map.insert(split.original.id, kept_ids);
    }

    // A teardrop on a split old track follows the surviving tail that still ends at its via;
    // every other teardrop attached to removed copper is removed with it.
    let mut removed_teardrops = Vec::new();
    let mut retargeted_teardrops: BTreeMap<Uuid, Uuid> = BTreeMap::new();
    if !removed_tracks.is_empty() || !removed_vias.is_empty() {
        let mut teardrop_steps = 0usize;
        for td in &candidate.board.teardrops {
            teardrop_steps = teardrop_steps.saturating_add(1);
            if teardrop_steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if removed_vias.contains(&td.via) {
                removed_teardrops.push(td.id);
                continue;
            }
            if !removed_tracks.contains(&td.track) {
                continue;
            }
            let at = candidate
                .board
                .vias
                .binary_search_by_key(&td.via, |via| via.id)
                .ok()
                .and_then(|index| candidate.board.vias.get(index))
                .map(|via| via.at);
            let mut tail = None;
            if let (Some(kept_ids), Some(at)) = (split_tracks_map.get(&td.track), at) {
                for kept_id in kept_ids {
                    teardrop_steps = teardrop_steps.saturating_add(1);
                    if teardrop_steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    if tail_ends.get(kept_id).is_some_and(|&(start, end)| start == at || end == at) {
                        tail = Some(*kept_id);
                        break;
                    }
                }
            }
            match tail {
                Some(tail) => {
                    retargeted_teardrops.insert(td.id, tail);
                }
                None => removed_teardrops.push(td.id),
            }
        }
        sort_uuids_async(&mut removed_teardrops, &mut teardrop_steps).await;
    }

    drop(strands);
    let mut removed_arcs = BTreeSet::new();
    for (step, arc) in candidate.board.arcs.iter().enumerate() {
        if step > 0 && step.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if removed_tracks.remove(&arc.id) {
            removed_arcs.insert(arc.id);
        }
    }
    let mut project = Arc::unwrap_or_clone(candidate);
    if !removed_tracks.is_empty() || !removed_arcs.is_empty() || !removed_vias.is_empty() {
        let board = Arc::make_mut(&mut project.board);
        if !removed_tracks.is_empty() {
            retain_vec_async(&mut board.tracks, |track| !removed_tracks.contains(&track.id)).await;
        }
        if !added_split_tracks.is_empty() {
            merge_sorted_tracks_async(&mut board.tracks, added_split_tracks).await;
            if let Some(nets) = board.local_nets.with_track_fragments_async(&split_origins, WORK_CHUNK).await {
                board.local_nets = Arc::new(nets);
            }
        }
        if !removed_arcs.is_empty() {
            retain_vec_async(&mut board.arcs, |arc| !removed_arcs.contains(&arc.id)).await;
        }
        if !removed_vias.is_empty() {
            retain_vec_async(&mut board.vias, |via| !removed_vias.contains(&via.id)).await;
        }
        if !retargeted_teardrops.is_empty() {
            for (step, td) in board.teardrops.iter_mut().enumerate() {
                if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if let Some(&tail) = retargeted_teardrops.get(&td.id) {
                    td.track = tail;
                }
            }
        }
    }

    // Rounding a cut can put new copper outside the original capsule. Check the actual
    // tails with their final connectivity, without counting them as route additions.
    if !split_origins.is_empty() {
        check_split_tails_async(&source, &project, &split_origins).await?;
    }

    let removed_tracks_len = removed_tracks.len();
    let removed_arcs_len = removed_arcs.len();
    let removed_vias_len = removed_vias.len();
    let split_tracks_len = split_tracks_map.len();
    let kept_narrower_len = kept_narrower.len();
    let kept_locked_len = kept_locked.len();
    let kept_vias_len = kept_vias.len();
    report.removed_tracks = into_vec_async(removed_tracks, removed_tracks_len).await;
    report.removed_arcs = into_vec_async(removed_arcs, removed_arcs_len).await;
    report.removed_vias = into_vec_async(removed_vias, removed_vias_len).await;
    report.removed_teardrops = removed_teardrops;
    report.split_tracks =
        into_vec_async(split_tracks_map.into_iter().map(|(original, kept_tracks)| SplitTrack { original, kept_tracks }), split_tracks_len).await;
    report.kept_narrower = into_vec_async(kept_narrower, kept_narrower_len).await;
    report.kept_locked = into_vec_async(kept_locked, kept_locked_len).await;
    report.kept_vias = into_vec_async(kept_vias, kept_vias_len).await;
    Ok((Arc::new(project), report))
}

/// Compare only split tails with their pre-edit tracks, yielding between chunks.
/// The route changes neither footprint placements nor pad assignments; share one
/// area index, but resolve intended copper nets lazily on each snapshot separately.
async fn check_split_tails_async(source: &Project, project: &Project, origins: &BTreeMap<Uuid, Uuid>) -> Result<(), CommandError> {
    use crate::board::footprint_rule_area::{AddedCopper, CopperKeepouts, Restriction};
    let view =
        project.board_target().and_then(|target| project.board_view(target)).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
    let keepouts = CopperKeepouts::forbidding(view, &[Restriction::Tracks]).map_err(CommandError::Unavailable)?;
    if !keepouts.has(Restriction::Tracks) {
        return Ok(());
    }
    let before = source.board_view(view.target).ok_or_else(|| CommandError::Unavailable("source board unavailable".into()))?;
    let original = AddedCopper::new(before);
    let copper = AddedCopper::new(view);
    let tracks = view.tracks();
    for (step, (id, origin)) in origins.iter().enumerate() {
        if step > 0 && step.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        let index = tracks.binary_search_by_key(id, |track| track.id).map_err(|_| CommandError::Unavailable("split tail missing".into()))?;
        let old =
            before.tracks().binary_search_by_key(origin, |track| track.id).map_err(|_| CommandError::Unavailable("split origin missing".into()))?;
        copper.refuse_split_tail(&keepouts, &tracks[index], &original, &before.tracks()[old])?;
    }
    Ok(())
}

/// One materialized surviving tail of a split track with its precomputed bounding box.
struct SurvivingTail {
    node: usize,
    bounds: [f64; 4],
    contour: PadContour,
}

/// One materialized split tail already accepted on an earlier island in the same edit.
struct AcceptedSplitTail {
    layer: Uuid,
    bounds: [f64; 4],
    contour: PadContour,
}

/// One straight track with a strict subset of its sub-edges removed, ready to materialize kept tails.
struct PlannedSplit {
    /// Island-local index of the split track (its item is `track_port_base + local_track`).
    local_track: usize,
    original: Track,
    tail_spans: Vec<(Point, Point)>,
}

/// Per-island loop removal result before applying deletions and splits to the board.
#[derive(Default)]
struct IslandOutcome {
    /// Straight and circular tracks to remove.
    removed_tracks: BTreeSet<Uuid>,
    removed_vias: BTreeSet<Uuid>,
    planned_splits: Vec<PlannedSplit>,
    kept_narrower: BTreeSet<Uuid>,
    kept_locked: BTreeSet<Uuid>,
    kept_vias: BTreeSet<Uuid>,
    /// Retention reasons found in the first pass over each block, before any removal: exactly
    /// what applies to the restored graph when the final connectivity check cancels removals.
    initial_kept_narrower: BTreeSet<Uuid>,
    initial_kept_locked: BTreeSet<Uuid>,
    initial_kept_vias: BTreeSet<Uuid>,
}

/// One routed segment on a copper layer: a straight track, or a circular one with its sweep.
/// Strands are numbered as every track of the board followed by every arc.
pub(super) enum Strand<'a> {
    Straight(&'a Track),
    Circular(&'a ArcTrack, Box<ArcGeometry>),
}

impl<'a> Strand<'a> {
    /// Every strand of the board. Fails when a stored arc has no valid sweep.
    async fn all_async(project: &'a Project) -> Result<Vec<Self>, CommandError> {
        let (tracks, arcs) = (&project.board.tracks, &project.board.arcs);
        let mut strands = Vec::with_capacity(tracks.len() + arcs.len());
        for (step, track) in tracks.iter().enumerate() {
            if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            strands.push(Self::Straight(track));
        }
        for (step, arc) in arcs.iter().enumerate() {
            if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            strands.push(Self::Circular(arc, Box::new(ArcGeometry::from_track(arc).map_err(CommandError::InvalidParams)?)));
        }
        Ok(strands)
    }

    /// The ID of the track or the arc.
    fn id(&self) -> Uuid {
        match self {
            Self::Straight(track) => track.id,
            Self::Circular(arc, _) => arc.id,
        }
    }

    /// The copper layer of the track or the arc.
    fn layer(&self) -> Uuid {
        match self {
            Self::Straight(track) => track.layer,
            Self::Circular(arc, _) => arc.layer,
        }
    }

    /// The copper width of the track or the arc.
    fn width_nm(&self) -> i64 {
        match self {
            Self::Straight(track) => track.width_nm,
            Self::Circular(arc, _) => arc.width_nm,
        }
    }

    /// Both ends of the centerline.
    fn ends(&self) -> [Point; 2] {
        match self {
            Self::Straight(track) => [track.start, track.end],
            Self::Circular(arc, _) => [arc.start, arc.end],
        }
    }

    /// Whether the strand runs far from its ends although they are close together: an arc of more
    /// than half a turn. Any other strand is at most π/2 times as long as its ends are apart.
    fn loops_back(&self) -> bool {
        matches!(self, Self::Circular(_, sweep) if sweep.sweep() > std::f64::consts::PI)
    }

    /// Whether the author locked it. Circular tracks have no lock.
    fn locked(&self) -> bool {
        matches!(self, Self::Straight(track) if track.locked)
    }

    /// The copper outline.
    fn contour(&self) -> PadContour {
        match self {
            Self::Straight(track) => PadContour::capsule(track.start, track.end, track.width_nm as f64 / 2.),
            Self::Circular(_, geometry) => PadContour::from_arc(**geometry),
        }
    }

    /// Rounded length along the centerline in nanometres, for deterministic chain comparison.
    fn length_nm(&self) -> u128 {
        match self {
            Self::Straight(track) => {
                let dx = (track.end.x_nm - track.start.x_nm) as f64;
                let dy = (track.end.y_nm - track.start.y_nm) as f64;
                dx.hypot(dy).round() as u128
            }
            Self::Circular(_, geometry) => (geometry.radius() * geometry.sweep()).round() as u128,
        }
    }

    /// Where `p` lies along the strand, from 0 at its start to 1 at its end. A point beside the
    /// strand projects onto it, and one beyond an end gives that end.
    fn project(&self, (x, y): (f64, f64)) -> f64 {
        match self {
            Self::Straight(track) => {
                let (dx, dy) = ((track.end.x_nm - track.start.x_nm) as f64, (track.end.y_nm - track.start.y_nm) as f64);
                let len2 = dx * dx + dy * dy;
                if len2 <= 0. {
                    return 0.;
                }
                (((x - track.start.x_nm as f64) * dx + (y - track.start.y_nm as f64) * dy) / len2).clamp(0., 1.)
            }
            Self::Circular(_, geometry) => {
                let center = geometry.center();
                let turn = (y - center.1).atan2(x - center.0) - geometry.start_angle();
                // Y points down, so a clockwise sweep runs towards larger angles.
                let turn = if geometry.direction() == Direction::Clockwise { turn } else { -turn }.rem_euclid(std::f64::consts::TAU);
                let sweep = geometry.sweep();
                if turn <= sweep {
                    turn / sweep
                } else if turn - sweep < std::f64::consts::TAU - turn {
                    1.
                } else {
                    0.
                }
            }
        }
    }
}

/// Stubs of a removed path that must stay: protected ones, and ones wider than the new route.
#[derive(Default)]
struct KeptStubs {
    locked: Vec<Uuid>,
    wider: Vec<Uuid>,
    /// Stubs removed inside a pad or via that stays. They come back alone, before the rest of
    /// the removals, when copper turns out to depend on one.
    landed: Vec<Uuid>,
}

/// One topological junction vertex after merging touching ports.
#[derive(Default)]
struct Vertex {
    has_pad: bool,
    /// Island pad indices of the vertex.
    pads: Vec<usize>,
    has_added: bool,
    has_displaced: bool,
    old_vias: Vec<usize>,
}

/// One topological edge belonging to a track segment (or a sub-segment between interior touches).
struct Edge {
    u: usize,
    v: usize,
    track_local: usize,
    sub_index: usize,
    length_nm: u128,
    is_added: bool,
    is_displaced: bool,
}

/// One edge in the compressed block graph: either an `is_added` edge or a maximal chain of
/// old edges between junction vertices.
struct CompEdge {
    u: usize,
    v: usize,
    is_added: bool,
    removed: bool,
    /// Index of one representative base edge inside the current block's `HdtConnectivity` graph.
    rep_base_edge: usize,
    /// Set once `HdtConnectivity` proves this chain is a bridge of the current block.
    known_bridge: bool,
    /// Map from local track index to the set of sub-edge indices of that track in this chain.
    track_sub_edges: BTreeMap<usize, BTreeSet<usize>>,
    /// Total number of sub-edges across `track_sub_edges` for small-to-large merging.
    sub_edge_total: usize,
    /// Number of non-splittable tracks in `track_sub_edges` missing at least one sub-edge.
    incomplete_tracks: usize,
    via_locals: BTreeSet<usize>,
    max_width_nm: i64,
    length_nm: u128,
    min_id: Uuid,
    locked_ids: Vec<Uuid>,
    has_displaced: bool,
    atomic: bool,
    all_old_bridges: bool,
    eligible: bool,
}

impl CompEdge {
    /// Empty removed placeholder used to move a chain's owned collections in O(1) without cloning.
    fn tombstone() -> Self {
        Self {
            u: 0,
            v: 0,
            is_added: false,
            removed: true,
            rep_base_edge: usize::MAX,
            known_bridge: false,
            track_sub_edges: BTreeMap::new(),
            sub_edge_total: 0,
            incomplete_tracks: 0,
            via_locals: BTreeSet::new(),
            max_width_nm: 0,
            length_nm: 0,
            min_id: Uuid::from_u128(u128::MAX),
            locked_ids: Vec::new(),
            has_displaced: false,
            atomic: false,
            all_old_bridges: false,
            eligible: false,
        }
    }
}

/// Priority key ordering removable chains longest-first, breaking ties by smallest `min_id`.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
struct RemoveKey {
    length_nm: u128,
    min_id: Reverse<Uuid>,
    ci: Reverse<usize>,
}

impl RemoveKey {
    fn of(ci: usize, ce: &CompEdge) -> Self {
        Self { length_nm: ce.length_nm, min_id: Reverse(ce.min_id), ci: Reverse(ci) }
    }
}

/// Disjoint-set union over port or compact vertex indices.
struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    async fn new_async(len: usize) -> Self {
        let mut parent = Vec::with_capacity(len);
        for i in 0..len {
            if i > 0 && i.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            parent.push(i);
        }
        Self { parent }
    }

    fn alloc(&mut self) -> usize {
        let id = self.parent.len();
        self.parent.push(id);
        id
    }

    /// Return the root of `x`'s set, shortening the path as it goes; an index outside the
    /// forest is its own root.
    fn find(&mut self, mut x: usize) -> usize {
        while let Some(&p) = self.parent.get(x) {
            if p == x {
                break;
            }
            if let Some(&gp) = self.parent.get(p)
                && let Some(slot) = self.parent.get_mut(x)
            {
                *slot = gp;
            }
            x = p;
        }
        x
    }

    /// Join the sets of `a` and `b`, keeping the lower root so the result is deterministic.
    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            let (lo, hi) = (ra.min(rb), ra.max(rb));
            if let Some(slot) = self.parent.get_mut(hi) {
                *slot = lo;
            }
        }
    }
}

/// Port union-find and per-track interior contact projections for one topological view
/// (either the post-route graph or the pre-route old-copper graph).
struct ContactGraph {
    uf: UnionFind,
    interior: Vec<Vec<(f64, usize)>>,
    interior_contacts: usize,
}

impl ContactGraph {
    async fn new_async(port_count: usize, n_tracks: usize) -> Self {
        Self { uf: UnionFind::new_async(port_count).await, interior: vec![Vec::new(); n_tracks], interior_contacts: 0 }
    }

    fn push_interior(&mut self, track_local: usize, s: f64, port: usize) -> Result<(), CommandError> {
        let next = self.interior_contacts.saturating_add(1);
        if next > MAX_INTERIOR_CONTACTS {
            return Err(CommandError::CapExceeded(format!(
                "loop removal exceeds the {MAX_INTERIOR_CONTACTS}-contact expansion bound on one dense island"
            )));
        }
        self.interior_contacts = next;
        if let Some(slot) = self.interior.get_mut(track_local) {
            slot.push((s, port));
        }
        Ok(())
    }

    /// Record one touching pair `(lo, hi)` with `lo < hi` into port connectivity and interior
    /// track projections, enforcing `MAX_INTERIOR_CONTACTS`.
    #[allow(clippy::too_many_arguments)]
    fn record_contact(
        &mut self,
        lo: usize,
        hi: usize,
        track_port_base: usize,
        contours: &[PadContour],
        start_caps: &[PadContour],
        end_caps: &[PadContour],
        lands: &[Land],
        tracks: &[Strand<'_>],
        vias: &[Via],
        island_lands: &[usize],
        island_tracks: &[usize],
        island_vias: &[usize],
    ) -> Result<(), CommandError> {
        let is_track_lo = lo >= track_port_base;
        let is_track_hi = hi >= track_port_base;
        match (is_track_lo, is_track_hi) {
            (false, false) => {
                // Pad-Pad, Pad-Via, Via-Via.
                self.uf.union(lo, hi);
            }
            (false, true) => {
                // Point-like item `lo` (Pad or Via) touching Track `t`.
                let t = hi - track_port_base;
                let (Some(c_item), Some(sc), Some(ec)) = (contours.get(lo), start_caps.get(t), end_caps.get(t)) else {
                    return Ok(());
                };
                let hit_s = c_item.touches(sc);
                let hit_e = c_item.touches(ec);
                if hit_s {
                    self.uf.union(lo, track_port_base + 2 * t);
                }
                if hit_e {
                    self.uf.union(lo, track_port_base + 2 * t + 1);
                }
                if !hit_s
                    && !hit_e
                    && let Some(track) = island_tracks.get(t).and_then(|&ti| tracks.get(ti))
                {
                    let center = as_f64(item_center(lo, lands, vias, island_lands, island_vias));
                    self.push_interior(t, track.project(center), lo)?;
                }
            }
            (true, true) => {
                // Track `t1` touching Track `t2`.
                let t1 = lo - track_port_base;
                let t2 = hi - track_port_base;
                let (Some(sc1), Some(ec1), Some(sc2), Some(ec2), Some(c1), Some(c2)) =
                    (start_caps.get(t1), end_caps.get(t1), start_caps.get(t2), end_caps.get(t2), contours.get(lo), contours.get(hi))
                else {
                    return Ok(());
                };
                let p1s = track_port_base + 2 * t1;
                let p1e = p1s + 1;
                let p2s = track_port_base + 2 * t2;
                let p2e = p2s + 1;
                let mut end_contact = false;
                if sc1.touches(sc2) {
                    self.uf.union(p1s, p2s);
                    end_contact = true;
                }
                if sc1.touches(ec2) {
                    self.uf.union(p1s, p2e);
                    end_contact = true;
                }
                if ec1.touches(sc2) {
                    self.uf.union(p1e, p2s);
                    end_contact = true;
                }
                if ec1.touches(ec2) {
                    self.uf.union(p1e, p2e);
                    end_contact = true;
                }
                if !end_contact {
                    let (Some(tr1), Some(tr2)) =
                        (island_tracks.get(t1).and_then(|&ti| tracks.get(ti)), island_tracks.get(t2).and_then(|&ti| tracks.get(ti)))
                    else {
                        return Ok(());
                    };
                    let mut tip_on_interior = false;
                    let ([start1, end1], [start2, end2]) = (tr1.ends().map(as_f64), tr2.ends().map(as_f64));
                    if sc1.touches(c2) {
                        self.push_interior(t2, tr2.project(start1), p1s)?;
                        tip_on_interior = true;
                    }
                    if ec1.touches(c2) {
                        self.push_interior(t2, tr2.project(end1), p1e)?;
                        tip_on_interior = true;
                    }
                    if sc2.touches(c1) {
                        self.push_interior(t1, tr1.project(start2), p2s)?;
                        tip_on_interior = true;
                    }
                    if ec2.touches(c1) {
                        self.push_interior(t1, tr1.project(end2), p2e)?;
                        tip_on_interior = true;
                    }
                    if !tip_on_interior {
                        let crossings = crossings(tr1, tr2);
                        if self.interior_contacts.saturating_add(2 * crossings.len()) > MAX_INTERIOR_CONTACTS {
                            return Err(CommandError::CapExceeded(format!(
                                "loop removal exceeds the {MAX_INTERIOR_CONTACTS}-contact expansion bound on one dense island"
                            )));
                        }
                        for (s1, s2) in crossings {
                            let cross_port = self.uf.alloc();
                            self.push_interior(t1, s1, cross_port)?;
                            self.push_interior(t2, s2, cross_port)?;
                        }
                    }
                }
            }
            (true, false) => {}
        }
        Ok(())
    }
}

/// Zone outlines and the accepted-net map, built on first use and shared by every island of
/// one loop-removal run.
///
/// The cleanup graph holds only pads, tracks and vias. A copper pour can join old copper to
/// copper that graph does not reach (for example a remote back-layer pad fed through a
/// same-net pour), so removing that copper could disconnect it even when the new route keeps
/// the route's own endpoints. Old copper that touches a pour outline is therefore kept unless
/// the pour provably belongs to another net. The authored outline is used rather than the
/// current fill: every fill lies inside its outline, and the refill after this edit may reach
/// copper that a stale or disabled fill does not.
struct PourScan {
    /// Outline material per zone, built on first use; a build error counts as touching.
    outlines: Vec<Option<Result<Regions, String>>>,
    /// Accepted membership index to persistent net, built on first use; `None` inside when the
    /// map is unavailable, which leaves every island's net unknown.
    memberships: Option<Option<BTreeMap<usize, Option<Uuid>>>>,
}

impl PourScan {
    fn new(zones: usize) -> Self {
        Self { outlines: (0..zones).map(|_| None).collect(), memberships: None }
    }

    /// Old (not `added`) island tracks and vias whose copper touches the outline of a zone that
    /// may carry this island's net. A track is checked against zones on its own layer; a via
    /// against the zones on the layers it reaches, which is every zone for a through via. A zone is skipped only when the island's net is known and differs
    /// from the zone's net; an outline or contact error counts as touching. Yields every
    /// [`WORK_CHUNK`] item-zone checks; a board without zones returns at once.
    async fn old_items_in_pours_async(
        &mut self,
        project: &Project,
        lands: &[Land],
        island_lands: &[usize],
        island_tracks: &[&Strand<'_>],
        island_vias: &[usize],
        added: &BTreeSet<Uuid>,
    ) -> BTreeSet<Uuid> {
        let mut touching = BTreeSet::new();
        let zones = &project.board.zones;
        if zones.is_empty() {
            return touching;
        }
        let tracks = island_tracks.iter().map(|strand| (strand.id(), Some(vec![strand.layer()]), strand.contour()));
        let vias = island_vias
            .iter()
            .filter_map(|&vi| project.board.vias.get(vi))
            .map(|via| (via.id, via.span_layers(), PadContour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.)));
        let mut island_net: Option<Option<Uuid>> = None;
        let mut steps = 0usize;
        for (id, layers, contour) in tracks.chain(vias) {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if added.contains(&id) {
                continue;
            }
            let bounds = contour.bounds();
            for (index, zone) in zones.iter().enumerate() {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if layers.as_ref().is_some_and(|layers| !layers.iter().any(|layer| zone.on_layer(*layer)))
                    || !self.touches(index, zone, &contour, bounds)
                {
                    continue;
                }
                let net = match island_net {
                    Some(net) => net,
                    None => *island_net.insert(self.island_net_async(project, lands, island_lands).await),
                };
                if net.is_none_or(|net| net == zone.net) {
                    touching.insert(id);
                    break;
                }
            }
        }
        touching
    }

    /// Whether `contour` meets the outline of zone `index`; any geometry error counts as contact.
    fn touches(&mut self, index: usize, zone: &Zone, contour: &PadContour, bounds: [f64; 4]) -> bool {
        let Some(slot) = self.outlines.get_mut(index) else { return true };
        match slot.get_or_insert_with(|| crate::board::fill::zone_material(zone)) {
            Ok(outline) => match outline.may_intersect_box(bounds) {
                Ok(false) => false,
                Ok(true) => crate::board::fill::intersects_copper(outline, contour, 0).unwrap_or(true),
                Err(_) => true,
            },
            Err(_) => true,
        }
    }

    /// The island's persistent net when every accepted pad membership on it maps to one known
    /// net; `None` (unknown) when the map is unavailable, a membership has no persistent net,
    /// or two pads disagree. Pads without an accepted membership are ignored. Yields every
    /// [`WORK_CHUNK`] pads.
    async fn island_net_async(&mut self, project: &Project, lands: &[Land], island_lands: &[usize]) -> Option<Uuid> {
        let memberships = self
            .memberships
            .get_or_insert_with(|| {
                project
                    .board_target()
                    .and_then(|target| project.board_view(target))
                    .and_then(|view| crate::board::fill::persistent_memberships(view).ok())
            })
            .as_ref()?;
        let mut net = None;
        for (step, member) in island_lands.iter().filter_map(|&land| lands.get(land)?.role_membership).enumerate() {
            if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let id = memberships.get(&member).copied().flatten()?;
            if net.replace(id).is_some_and(|previous| previous != id) {
                return None;
            }
        }
        net
    }
}

/// The source pass stops at bridge classification. The candidate pass also solves the edit.
enum Topology<'a> {
    Capture(&'a mut BTreeSet<Uuid>),
    Preserve(&'a BTreeSet<Uuid>),
}

/// Borrowed board data and island membership for one loop-removal solve.
struct IslandContext<'a> {
    lands: &'a [Land],
    /// Straight and circular tracks; `island_tracks` holds indexes into it.
    tracks: &'a [Strand<'a>],
    vias: &'a [Via],
    local_nets: &'a LocalNets,
    /// Board-local net memberships held by island items that always survive.
    safe_local_nets: &'a BTreeSet<usize>,
    direct_pad_ties: &'a DirectPadTies,
    island_lands: &'a [usize],
    island_tracks: &'a [usize],
    island_vias: &'a [usize],
    /// New route tracks only, excluding displaced legs.
    added_tracks: &'a BTreeSet<Uuid>,
    added_vias: &'a BTreeSet<Uuid>,
    preserved: &'a PlacementHistory,
    displaced_tracks: &'a BTreeSet<Uuid>,
    displaced_vias: &'a BTreeSet<Uuid>,
    /// Old island tracks and vias that touch an authored copper pour which may carry this
    /// island's net; see [`PourScan::old_items_in_pours_async`].
    pour_items: &'a BTreeSet<Uuid>,
    /// Materialized split tails already accepted on earlier islands in this edit.
    prior_split_tails: &'a [AcceptedSplitTail],
    /// The edit checked compound clearance on the unsplit candidate.
    compound: bool,
    new_width_nm: i64,
    remove_vias: bool,
}

impl IslandContext<'_> {
    /// Build the topological graph for one island and remove eligible redundant old chains
    /// inside each `added`-containing biconnected block. Keep the island if a split
    /// would invalidate the compound edit's clearance check.
    async fn solve_async(&self, mut topology: Topology<'_>) -> Result<IslandOutcome, CommandError> {
        let lands = self.lands;
        let tracks = self.tracks;
        let vias = self.vias;
        let island_lands = self.island_lands;
        let island_tracks = self.island_tracks;
        let island_vias = self.island_vias;
        let added_vias = self.added_vias;
        let displaced_tracks = self.displaced_tracks;
        let displaced_vias = self.displaced_vias;
        let n_pads = island_lands.len();
        let n_vias = island_vias.len();
        let n_tracks = island_tracks.len();
        let n_items = n_pads + n_vias + n_tracks;

        let mut contours = Vec::with_capacity(n_items);
        let mut bounds = Vec::with_capacity(n_items);
        let mut layers: Vec<Option<Vec<Uuid>>> = Vec::with_capacity(n_items);
        let mut pad_ties = Vec::new();
        if !self.direct_pad_ties.is_empty() {
            pad_ties.reserve(n_pads);
        }

        for (step, &li) in island_lands.iter().enumerate() {
            if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let Some(land) = lands.get(li) {
                let contour = land.contour();
                bounds.push(contour.bounds());
                contours.push(contour);
                layers.push(Some(land.layers.clone()));
                if !self.direct_pad_ties.is_empty() {
                    pad_ties.push(self.direct_pad_ties.member(&land.key));
                }
            }
        }
        let mut via_is_added = Vec::with_capacity(n_vias);
        let mut via_is_displaced = Vec::with_capacity(n_vias);
        for (step, &vi) in island_vias.iter().enumerate() {
            if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let Some(via) = vias.get(vi) {
                let contour = PadContour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.);
                bounds.push(contour.bounds());
                contours.push(contour);
                layers.push(via.span_layers());
                via_is_added.push(added_vias.contains(&via.id));
                via_is_displaced.push(displaced_vias.contains(&via.id));
            }
        }
        let mut start_caps = Vec::with_capacity(n_tracks);
        let mut end_caps = Vec::with_capacity(n_tracks);
        let mut track_is_added = Vec::with_capacity(n_tracks);
        let mut track_is_displaced = Vec::with_capacity(n_tracks);
        for (step, &ti) in island_tracks.iter().enumerate() {
            if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let Some(track) = tracks.get(ti) {
                let radius = track.width_nm() as f64 / 2.;
                let contour = track.contour();
                bounds.push(contour.bounds());
                contours.push(contour);
                layers.push(Some(vec![track.layer()]));
                let [start, end] = track.ends();
                start_caps.push(PadContour::capsule(start, start, radius));
                end_caps.push(PadContour::capsule(end, end, radius));
                track_is_added.push(self.added_tracks.contains(&track.id()));
                track_is_displaced.push(displaced_tracks.contains(&track.id()));
            }
        }

        // Ports: [0..n_pads) pads, [n_pads..n_pads+n_vias) vias, then 2 ports per track (start, end).
        let track_port_base = n_pads + n_vias;
        let port_count = track_port_base + 2 * n_tracks;
        let mut post_graph = ContactGraph::new_async(port_count, n_tracks).await;
        let mut old_graph = ContactGraph::new_async(port_count, n_tracks).await;
        let mut post_add_item_uf = UnionFind::new_async(n_items).await;
        let mut added_via_links: Vec<(usize, usize)> = Vec::new();

        // Separate copper groups of one per-layer padstack share one plated barrel,
        // matching `IslandBuilder::join_plated_lands`.
        let mut pad_key_port: BTreeMap<&(String, String), usize> = BTreeMap::new();
        for (local_pi, &li) in island_lands.iter().enumerate() {
            if local_pi > 0 && local_pi.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let Some(land) = lands.get(li) {
                if let Some(&first_port) = pad_key_port.get(&land.key) {
                    post_graph.uf.union(first_port, local_pi);
                    old_graph.uf.union(first_port, local_pi);
                    post_add_item_uf.union(first_port, local_pi);
                } else {
                    pad_key_port.insert(&land.key, local_pi);
                }
            }
        }

        // Stream contacts incrementally without materializing an O(N^2) pair buffer. Added vias
        // connect their touched ports through explicit `is_added` edges rather than unioning
        // them directly, so pre-route bridge detection never merges layers through a new via
        // while the affected post-route cycle still includes the new via's bridge.
        // Large islands build the broad phase in resumable units inside the same work budget;
        // small islands keep the direct scan.
        let index = if n_items >= PAIRWISE_BELOW { Some(PairIndex::new_async(&contours, WORK_CHUNK).await) } else { None };
        let mut search = Search::default();
        let mut tested = 0usize;
        let mut contact_pairs = 0usize;

        for i in 1..n_items {
            tested = tested.saturating_add(1);
            if tested.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let Some(&bi) = bounds.get(i) else { continue };
            let Some(ci) = contours.get(i) else { continue };
            let Some(li) = layers.get(i) else { continue };

            if let Some(idx) = &index {
                idx.begin(&mut search, 0.);
                loop {
                    match idx.next(i, &mut search) {
                        Hit::Pending => {
                            tested = tested.saturating_add(1);
                            if tested.is_multiple_of(WORK_CHUNK) {
                                yield_unit().await;
                            }
                        }
                        Hit::Candidate(j) => {
                            tested = tested.saturating_add(1);
                            if !is_direct_pad_tie_pair(j, i, n_pads, &pad_ties) && test_contact_pair(i, j, bi, ci, li, &contours, &bounds, &layers) {
                                process_contact_pair(
                                    j,
                                    i,
                                    n_pads,
                                    track_port_base,
                                    &via_is_added,
                                    &track_is_added,
                                    &contours,
                                    &start_caps,
                                    &end_caps,
                                    lands,
                                    tracks,
                                    vias,
                                    island_lands,
                                    island_tracks,
                                    island_vias,
                                    &mut contact_pairs,
                                    &mut post_add_item_uf,
                                    &mut post_graph,
                                    &mut old_graph,
                                    &mut added_via_links,
                                )?;
                            }
                            if tested.is_multiple_of(WORK_CHUNK) {
                                yield_unit().await;
                            }
                        }
                        Hit::Done => break,
                    }
                }
            } else {
                for j in 0..i {
                    tested = tested.saturating_add(1);
                    if !is_direct_pad_tie_pair(j, i, n_pads, &pad_ties) && test_contact_pair(i, j, bi, ci, li, &contours, &bounds, &layers) {
                        process_contact_pair(
                            j,
                            i,
                            n_pads,
                            track_port_base,
                            &via_is_added,
                            &track_is_added,
                            &contours,
                            &start_caps,
                            &end_caps,
                            lands,
                            tracks,
                            vias,
                            island_lands,
                            island_tracks,
                            island_vias,
                            &mut contact_pairs,
                            &mut post_add_item_uf,
                            &mut post_graph,
                            &mut old_graph,
                            &mut added_via_links,
                        )?;
                    }
                    if tested.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                }
            }
        }

        // Pre-route bridge flags computed strictly on pre-existing copper (no added tracks or
        // added vias), then dropped before post-route block solving to minimize peak memory.
        let mut track_is_old_bridge = old_track_bridge_flags_async(n_tracks, track_port_base, &track_is_added, &mut old_graph).await;
        drop(old_graph);
        for (i, bridge) in track_is_old_bridge.iter_mut().enumerate() {
            if i > 0 && i.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let id = tracks[island_tracks[i]].id();
            match &mut topology {
                Topology::Capture(rings) if !*bridge => {
                    rings.insert(id);
                }
                Topology::Preserve(rings) if rings.contains(&id) => *bridge = false,
                _ => {}
            }
        }
        if matches!(topology, Topology::Capture(_)) {
            return Ok(IslandOutcome::default());
        }

        // Assign compact vertex IDs to each post-route port root.
        let mut root_to_vert: BTreeMap<usize, usize> = BTreeMap::new();
        let mut verts: Vec<Vertex> = Vec::new();
        let mut vert_of = |port: usize, uf: &mut UnionFind, verts: &mut Vec<Vertex>| -> usize {
            let root = uf.find(port);
            if let Some(&v) = root_to_vert.get(&root) {
                return v;
            }
            let v = verts.len();
            verts.push(Vertex::default());
            root_to_vert.insert(root, v);
            v
        };

        for p in 0..n_pads {
            if p > 0 && p.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let v = vert_of(p, &mut post_graph.uf, &mut verts);
            if let Some(vert) = verts.get_mut(v) {
                vert.has_pad = true;
                vert.pads.push(p);
            }
        }
        for (local_vi, &is_added) in via_is_added.iter().enumerate() {
            if local_vi > 0 && local_vi.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let v = vert_of(n_pads + local_vi, &mut post_graph.uf, &mut verts);
            if let Some(vert) = verts.get_mut(v) {
                if is_added {
                    vert.has_added = true;
                } else if via_is_displaced.get(local_vi).copied().unwrap_or(false) {
                    vert.has_displaced = true;
                } else {
                    vert.old_vias.push(local_vi);
                }
            }
        }
        for (local_ti, &is_added) in track_is_added.iter().enumerate() {
            if local_ti > 0 && local_ti.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let is_displaced = track_is_displaced.get(local_ti).copied().unwrap_or(false);
            let vs = vert_of(track_port_base + 2 * local_ti, &mut post_graph.uf, &mut verts);
            let ve = vert_of(track_port_base + 2 * local_ti + 1, &mut post_graph.uf, &mut verts);
            if is_added {
                if let Some(vert) = verts.get_mut(vs) {
                    vert.has_added = true;
                }
                if let Some(vert) = verts.get_mut(ve) {
                    vert.has_added = true;
                }
            } else if is_displaced {
                if let Some(vert) = verts.get_mut(vs) {
                    vert.has_displaced = true;
                }
                if let Some(vert) = verts.get_mut(ve) {
                    vert.has_displaced = true;
                }
            }
        }

        // Build edges (splitting a track along its centerline wherever interior contacts exist).
        let mut edges: Vec<Edge> = Vec::new();
        let mut placement_order = BTreeMap::<usize, Vec<(usize, bool)>>::new();
        let mut sub_edge_count: Vec<usize> = vec![0; n_tracks];
        let mut splittable: Vec<bool> = vec![false; n_tracks];
        let mut track_sub_edges: Vec<Vec<(Point, Point)>> = vec![Vec::new(); n_tracks];
        // Old tracks so short that both ends touch the same neighbor, by that vertex. They join
        // nothing, so they are in no chain. An arc around most of a circle is no such stub: it is
        // copper of its own, and the connectivity check below keeps what it hangs on.
        let mut stubs: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut split_steps = 0usize;
        for (local_ti, &is_added) in track_is_added.iter().enumerate() {
            split_steps = split_steps.saturating_add(1);
            if split_steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let Some(track) = island_tracks.get(local_ti).and_then(|&ti| tracks.get(ti)) else { continue };
            let is_displaced = track_is_displaced.get(local_ti).copied().unwrap_or(false);
            let vs = vert_of(track_port_base + 2 * local_ti, &mut post_graph.uf, &mut verts);
            let ve = vert_of(track_port_base + 2 * local_ti + 1, &mut post_graph.uf, &mut verts);
            let [start, end] = track.ends();
            let mut seq: Vec<(usize, Point)> = vec![(vs, start)];
            if let Some(slot) = post_graph.interior.get_mut(local_ti) {
                sort_interior_async(slot, &mut split_steps).await;
                for &(s, port) in slot.iter() {
                    split_steps = split_steps.saturating_add(1);
                    if split_steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    let vm = vert_of(port, &mut post_graph.uf, &mut verts);
                    if is_added && let Some(vert) = verts.get_mut(vm) {
                        vert.has_added = true;
                    } else if is_displaced && let Some(vert) = verts.get_mut(vm) {
                        vert.has_displaced = true;
                    }
                    if seq.last().map(|&(v, _)| v) != Some(vm) {
                        // Only straight sub-edges can become physical tails. An arc is
                        // indivisible; its interior ports need only the graph vertex.
                        let point = match track {
                            Strand::Straight(line) => point_on_track(line, s),
                            Strand::Circular(..) => start,
                        };
                        seq.push((vm, point));
                    }
                }
            }
            if seq.last().map(|&(v, _)| v) != Some(ve) {
                seq.push((ve, end));
            } else if let Some((_, last_pt)) = seq.last_mut() {
                *last_pt = end;
            }
            let mut emitted = 0usize;
            let mut all_nonzero = true;
            let mut sub_pts = Vec::with_capacity(seq.len().saturating_sub(1));
            for pair in seq.windows(2) {
                split_steps = split_steps.saturating_add(1);
                if split_steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if let [(u, start_pt), (v, end_pt)] = *pair {
                    if start_pt == end_pt {
                        all_nonzero = false;
                    }
                    let length_nm = match track {
                        Strand::Straight(_) => segment_length_nm(start_pt, end_pt),
                        Strand::Circular(..) if emitted == 0 => track.length_nm(),
                        Strand::Circular(..) => 0,
                    };
                    if is_added && let Some(&(step, disabled, terminal)) = self.preserved.get(&track.id()) {
                        let landing = terminal && emitted + 2 == seq.len();
                        placement_order.entry(step).or_default().push((edges.len(), disabled && !landing));
                    }
                    edges.push(Edge { u, v, track_local: local_ti, sub_index: emitted, length_nm, is_added, is_displaced });
                    sub_pts.push((start_pt, end_pt));
                    emitted += 1;
                }
            }
            if let Some(count) = sub_edge_count.get_mut(local_ti) {
                *count = emitted;
            }
            if let Some(slot) = splittable.get_mut(local_ti) {
                *slot = matches!(track, Strand::Straight(_)) && emitted > 0 && all_nonzero && !is_displaced;
            }
            if let Some(slot) = track_sub_edges.get_mut(local_ti) {
                *slot = sub_pts;
            }
            if emitted == 0 && !is_added && !is_displaced && !track.loops_back() {
                stubs.entry(vs).or_default().push(local_ti);
            }
        }

        // Emit deduplicated `is_added` bridge edges for added vias so their inter-layer
        // contacts participate in affected cycle selection without merging pre-route vertices.
        let mut seen_via_edges: BTreeSet<(usize, usize)> = BTreeSet::new();
        for (step, &(p_va, p_other)) in added_via_links.iter().enumerate() {
            if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let u = vert_of(p_va, &mut post_graph.uf, &mut verts);
            let v = vert_of(p_other, &mut post_graph.uf, &mut verts);
            if let Some(vert) = verts.get_mut(u) {
                vert.has_added = true;
            }
            if let Some(vert) = verts.get_mut(v) {
                vert.has_added = true;
            }
            if u != v && seen_via_edges.insert((u.min(v), u.max(v))) {
                if let Some(via) = island_vias.get(p_va - n_pads).and_then(|&i| vias.get(i))
                    && let Some(&(step, disabled, _)) = self.preserved.get(&via.id)
                {
                    placement_order.entry(step).or_default().push((edges.len(), disabled));
                }
                edges.push(Edge { u, v, track_local: usize::MAX, sub_index: 0, length_nm: 0, is_added: true, is_displaced: false });
            }
        }
        drop(seen_via_edges);
        drop(added_via_links);
        drop(post_graph);

        let mut outcome = IslandOutcome::default();
        let mut removed_sub_edges: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();

        // Build the full-island adjacency and run biconnected blocks ONCE on the full island.
        // Non-`added` blocks can never enter an `added`-containing block after removals, and
        // distinct `added`-containing blocks are edge-disjoint and independent.
        let mut adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); verts.len()];
        for (ei, edge) in edges.iter().enumerate() {
            if ei > 0 && ei.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let Some(list) = adj.get_mut(edge.u) {
                list.push((ei, edge.v));
            }
            if let Some(list) = adj.get_mut(edge.v) {
                list.push((ei, edge.u));
            }
        }
        let blocks = biconnected_blocks_async(verts.len(), &adj).await;

        // Replay only connectivity, not geometry. Even an interior crossing creates a
        // graph vertex. A disabled approach is harmless until it actually closes a
        // cycle; the rest of that same leg may start a later, independent replacement.
        let mut closed_off = BTreeSet::new();
        if !placement_order.is_empty() {
            let mut prefix = UnionFind::new_async(verts.len()).await;
            for (i, edge) in edges.iter().enumerate() {
                if i.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if !edge.is_added {
                    prefix.union(edge.u, edge.v);
                }
            }
            let mut steps = 0usize;
            for indices in placement_order.into_values() {
                for (ei, disabled) in indices {
                    steps += 1;
                    if steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    let edge = &edges[ei];
                    if disabled && prefix.find(edge.u) == prefix.find(edge.v) {
                        closed_off.insert(ei);
                    }
                    prefix.union(edge.u, edge.v);
                }
            }
        }

        let mut block_scan_steps = 0usize;
        for block in blocks {
            block_scan_steps = block_scan_steps.saturating_add(1);
            if block_scan_steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let mut has_added = false;
            for &ei in &block {
                block_scan_steps = block_scan_steps.saturating_add(1);
                if block_scan_steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if edges.get(ei).is_some_and(|e| e.is_added) {
                    if closed_off.contains(&ei) {
                        has_added = false;
                        break;
                    }
                    has_added = true;
                    if closed_off.is_empty() {
                        break;
                    }
                }
            }
            if !has_added {
                continue;
            }
            self.solve_block_async(
                &block,
                &verts,
                &edges,
                &adj,
                &sub_edge_count,
                &splittable,
                &track_is_old_bridge,
                &mut outcome,
                &mut removed_sub_edges,
            )
            .await;
        }

        // Resolve removed sub-edges into whole-track deletions vs physical mid-segment splits.
        // Split tracks keep their board-local assignment on the surviving tails; a splittable
        // track whose sub-spans were removed by several chains can still end up deleted whole,
        // so any whole deletion of an island's only board-local assignment is caught here.
        let mut lost_local_net_tracks: Vec<Uuid> = Vec::new();
        let mut finalize_steps = 0usize;
        for (&local_ti, removed_subs) in &removed_sub_edges {
            finalize_steps = finalize_steps.saturating_add(1);
            if finalize_steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let Some(track) = island_tracks.get(local_ti).and_then(|&ti| tracks.get(ti)) else {
                continue;
            };
            let Some(sub_pts) = track_sub_edges.get(local_ti) else {
                continue;
            };
            let total = sub_pts.len();
            if total == 0 || removed_subs.is_empty() {
                continue;
            }
            if removed_subs.len() >= total {
                if self.holds_unsafe_local_net(track) {
                    lost_local_net_tracks.push(track.id());
                }
                outcome.removed_tracks.insert(track.id());
                continue;
            }
            let mut tail_spans: Vec<(Point, Point)> = Vec::new();
            let mut run_start: Option<Point> = None;
            let mut run_end: Option<Point> = None;
            for (sub_idx, &(p_start, p_end)) in sub_pts.iter().enumerate() {
                finalize_steps = finalize_steps.saturating_add(1);
                if finalize_steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if removed_subs.contains(&sub_idx) {
                    if let (Some(rs), Some(re)) = (run_start.take(), run_end.take())
                        && rs != re
                    {
                        tail_spans.push((rs, re));
                    }
                } else {
                    if run_start.is_none() {
                        run_start = Some(p_start);
                    }
                    run_end = Some(p_end);
                }
            }
            if let (Some(rs), Some(re)) = (run_start, run_end)
                && rs != re
            {
                tail_spans.push((rs, re));
            }
            if tail_spans.is_empty() {
                if self.holds_unsafe_local_net(track) {
                    lost_local_net_tracks.push(track.id());
                }
                outcome.removed_tracks.insert(track.id());
            } else {
                let Strand::Straight(line) = track else {
                    // A partial circular chain cannot be materialized. Keep the entire island.
                    return Ok(IslandOutcome::default());
                };
                outcome.planned_splits.push(PlannedSplit { local_track: local_ti, original: (*line).clone(), tail_spans });
            }
        }

        if !lost_local_net_tracks.is_empty() {
            // Cancel the island's removals as the connectivity check does, and report the tracks
            // whose only board-local assignment would have been deleted.
            let mut kept_locked = std::mem::take(&mut outcome.initial_kept_locked);
            extend_set_async(&mut kept_locked, lost_local_net_tracks).await;
            let kept_narrower = std::mem::take(&mut outcome.initial_kept_narrower);
            let kept_vias = std::mem::take(&mut outcome.initial_kept_vias);
            return Ok(IslandOutcome { kept_locked, kept_narrower, kept_vias, ..IslandOutcome::default() });
        }

        let mut kept_stubs = self.remove_stubs_async(&stubs, &verts, &edges, &adj, &removed_sub_edges, &mut outcome).await;

        // Verify exact surviving-copper connectivity and split-tail isolation before publishing
        // removals: if deleting the planned old chains or split spans would split any surviving
        // item from the copper it touched (a pad group when a new route only touched an old track
        // tip, two pads bridged only by a deleted end cap, or an old spur whose only contact was
        // a deleted end cap or a removed middle span), or if a rounded split tail would create a
        // new contact with copper outside this island, keep the old copper on this island.
        if !outcome.removed_tracks.is_empty() || !outcome.removed_vias.is_empty() || !outcome.planned_splits.is_empty() {
            let mut safe = loop {
                let safe = verify_surviving_connectivity_async(
                    n_pads,
                    n_vias,
                    n_items,
                    lands,
                    tracks,
                    vias,
                    island_lands,
                    island_tracks,
                    island_vias,
                    &contours,
                    &bounds,
                    &layers,
                    &pad_ties,
                    index.as_ref(),
                    &mut post_add_item_uf,
                    &outcome,
                )
                .await;
                if safe || kept_stubs.landed.is_empty() {
                    break safe;
                }
                for id in kept_stubs.landed.drain(..) {
                    outcome.removed_tracks.remove(&id);
                }
            };
            if safe && !outcome.planned_splits.is_empty() {
                safe = verify_split_tails_clear_external_copper_async(
                    lands,
                    tracks,
                    vias,
                    island_lands,
                    island_tracks,
                    island_vias,
                    &outcome.planned_splits,
                    self.prior_split_tails,
                    self.compound,
                )
                .await;
            }
            if !safe {
                // Cancel only the removals. Restoring every old chain gives back the pre-removal
                // graph, so the retention reasons that apply are those of the first pass.
                let initial_kept_locked = std::mem::take(&mut outcome.initial_kept_locked);
                let initial_kept_narrower = std::mem::take(&mut outcome.initial_kept_narrower);
                let initial_kept_vias = std::mem::take(&mut outcome.initial_kept_vias);
                outcome = IslandOutcome {
                    kept_locked: initial_kept_locked,
                    kept_narrower: initial_kept_narrower,
                    kept_vias: initial_kept_vias,
                    ..IslandOutcome::default()
                };
                extend_set_async(&mut outcome.kept_locked, kept_stubs.locked).await;
                extend_set_async(&mut outcome.kept_narrower, kept_stubs.wider).await;
            }
        }

        Ok(outcome)
    }

    /// Remove the `stubs` at vertices that lost every track, via and pad with the planned chains;
    /// such a stub, for example a small corner arc, is part of the removed path. Copper of the new
    /// route over the stub does not keep it: the stub's old neighbors are gone, so it leads nowhere.
    /// At a pad or via that stays, a stub inside that land goes too when it continued a removed
    /// track and no old track still ends on it ([`Self::remove_landed_stubs_async`]).
    /// Returns the ones that must stay, and those removed inside a land. One left without contact
    /// cancels the island's removals.
    async fn remove_stubs_async(
        &self,
        stubs: &BTreeMap<usize, Vec<usize>>,
        verts: &[Vertex],
        edges: &[Edge],
        adj: &[Vec<(usize, usize)>],
        removed_sub_edges: &BTreeMap<usize, BTreeSet<usize>>,
        outcome: &mut IslandOutcome,
    ) -> KeptStubs {
        let mut kept = KeptStubs::default();
        if removed_sub_edges.is_empty() {
            return kept;
        }
        let strand = |local: usize| self.island_tracks.get(local).and_then(|&index| self.tracks.get(index));
        let mut steps = 0usize;
        for (&vertex, stubs) in stubs {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let (Some(vert), Some(neighbors)) = (verts.get(vertex), adj.get(vertex)) else { continue };
            let via_stays = |&local: &usize| {
                self.island_vias.get(local).and_then(|&index| self.vias.get(index)).filter(|via| !outcome.removed_vias.contains(&via.id))
            };
            let mut stays = Vec::new();
            for local in &vert.old_vias {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                stays.extend(via_stays(local));
            }
            if !vert.has_displaced && (vert.has_pad || !stays.is_empty()) {
                self.remove_landed_stubs_async(stubs, vert, &stays, neighbors, edges, removed_sub_edges, &mut kept, outcome, &mut steps).await;
                continue;
            }
            let mut used = vert.has_displaced;
            let mut lost_track = false;
            for &(edge, _) in neighbors {
                if used {
                    break;
                }
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let Some(edge) = edges.get(edge) else {
                    used = true;
                    break;
                };
                if edge.is_added {
                    continue;
                }
                lost_track = removed_sub_edges.get(&edge.track_local).is_some_and(|subs| subs.contains(&edge.sub_index));
                used = edge.is_displaced || !lost_track;
            }
            if used || !lost_track {
                continue;
            }
            for &local in stubs {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let Some(stub) = strand(local) else {
                    continue;
                };
                self.remove_stub(stub, &mut kept, outcome);
            }
        }
        kept
    }

    /// Remove `stub` unless it is protected or wider than the new route, which `kept` then
    /// records. Returns whether it was removed.
    fn remove_stub(&self, stub: &Strand<'_>, kept: &mut KeptStubs, outcome: &mut IslandOutcome) -> bool {
        if self.is_protected_track(stub, false) {
            kept.locked.push(stub.id());
            false
        } else if stub.width_nm() > self.new_width_nm {
            kept.wider.push(stub.id());
            false
        } else {
            outcome.removed_tracks.insert(stub.id())
        }
    }

    /// Remove the `stubs` at a vertex whose pads or `vias` stay, so a re-route leaves no piece of
    /// the old track under the new one. Such a stub goes when its centerline ends lie in one of
    /// those lands, a removed track ended on it, and no old track that stays ends at that same
    /// point, including another stub that is locked, too wide or reaches out of the land. Removing one can release the next, so the scan repeats until nothing changes. A
    /// land's center never counts as such an end: the old path stops there, and another track may
    /// start there with an end piece of its own.
    #[allow(clippy::too_many_arguments)]
    async fn remove_landed_stubs_async(
        &self,
        stubs: &[usize],
        vert: &Vertex,
        vias: &[&Via],
        neighbors: &[(usize, usize)],
        edges: &[Edge],
        removed_sub_edges: &BTreeMap<usize, BTreeSet<usize>>,
        kept: &mut KeptStubs,
        outcome: &mut IslandOutcome,
        steps: &mut usize,
    ) {
        let strand = |local: usize| self.island_tracks.get(local).and_then(|&index| self.tracks.get(index));
        let key = |layer: Uuid, point: Point| (layer, point.x_nm, point.y_nm);
        let (mut released, mut held) = (BTreeSet::new(), BTreeSet::new());
        for &(edge, _) in neighbors {
            *steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let Some(edge) = edges.get(edge).filter(|edge| !edge.is_added) else { continue };
            let Some(track) = strand(edge.track_local) else { continue };
            let lost = removed_sub_edges.get(&edge.track_local).is_some_and(|subs| subs.contains(&edge.sub_index));
            let ends = track.ends().map(|end| key(track.layer(), end));
            if lost { released.extend(ends) } else { held.extend(ends) }
        }
        if released.is_empty() {
            return;
        }
        let in_land = |layer: Uuid, point: Point| {
            let spot = super::round_end(point, 0.);
            vias.iter().any(|via| via.reaches(layer) && super::linear_copper_touches(&super::round_end(via.at, via.diameter_nm as f64 / 2.), &spot))
                || vert
                    .pads
                    .iter()
                    .filter_map(|&pad| self.island_lands.get(pad).and_then(|&index| self.lands.get(index)))
                    .any(|land| land.layers.contains(&layer) && super::linear_copper_touches(&land.contour(), &spot))
        };
        let centers: BTreeSet<(i64, i64)> = vias
            .iter()
            .map(|via| via.at)
            .chain(vert.pads.iter().filter_map(|&pad| self.island_lands.get(pad).and_then(|&index| self.lands.get(index))).map(|land| land.center))
            .map(|center| (center.x_nm, center.y_nm))
            .collect();
        // Stubs that stay, by their ends: each holds its end for the others, not for itself.
        let mut pinned: BTreeMap<(Uuid, i64, i64), BTreeSet<Uuid>> = BTreeMap::new();
        let mut waiting: Vec<&Strand<'_>> = Vec::new();
        for &local in stubs {
            *steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let Some(stub) = strand(local) else { continue };
            let landed = stub.ends().iter().all(|&end| in_land(stub.layer(), end));
            if !landed || self.is_protected_track(stub, false) || stub.width_nm() > self.new_width_nm {
                for end in stub.ends() {
                    pinned.entry(key(stub.layer(), end)).or_default().insert(stub.id());
                }
            }
            if landed {
                waiting.push(stub);
            }
        }
        loop {
            let mut changed = false;
            let mut rest = Vec::new();
            for stub in waiting {
                *steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let ends = stub.ends().map(|end| key(stub.layer(), end));
                let free = |end: &(Uuid, i64, i64)| {
                    released.contains(end)
                        && !held.contains(end)
                        && !centers.contains(&(end.1, end.2))
                        && pinned.get(end).is_none_or(|stubs| stubs.iter().all(|id| *id == stub.id()))
                };
                if !ends.iter().any(free) {
                    rest.push(stub);
                } else if self.remove_stub(stub, kept, outcome) {
                    kept.landed.push(stub.id());
                    released.extend(ends);
                    changed = true;
                }
            }
            if !changed {
                return;
            }
            waiting = rest;
        }
    }

    /// Compress one `added`-containing block into junction-to-junction chains and solve it in
    /// bounded passes without rescanning unrelated island copper or re-running full-island Tarjan.
    #[allow(clippy::too_many_arguments)]
    async fn solve_block_async(
        &self,
        block: &[usize],
        verts: &[Vertex],
        edges: &[Edge],
        adj: &[Vec<(usize, usize)>],
        sub_edge_count: &[usize],
        splittable: &[bool],
        track_is_old_bridge: &[bool],
        outcome: &mut IslandOutcome,
        removed_sub_edges: &mut BTreeMap<usize, BTreeSet<usize>>,
    ) {
        let mut block_deg: BTreeMap<usize, usize> = BTreeMap::new();
        let mut block_set: BTreeSet<usize> = BTreeSet::new();
        for (step, &ei) in block.iter().enumerate() {
            if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            block_set.insert(ei);
            if let Some(edge) = edges.get(ei) {
                *block_deg.entry(edge.u).or_default() += 1;
                *block_deg.entry(edge.v).or_default() += 1;
            }
        }

        let is_pinned_orig = |v: usize| -> bool {
            let outside = adj.get(v).map_or(0, Vec::len) > block_deg.get(&v).copied().unwrap_or(0);
            outside || verts.get(v).is_some_and(|vert| vert.has_pad || vert.has_added || vert.has_displaced)
        };
        let is_internal_orig = |v: usize| -> bool { !is_pinned_orig(v) && block_deg.get(&v).copied() == Some(2) };

        let mut orig_to_cv: BTreeMap<usize, usize> = BTreeMap::new();
        let mut orig_v: Vec<usize> = Vec::new();
        let mut cv_pinned: Vec<bool> = Vec::new();
        let cv_of = |v: usize, orig_to_cv: &mut BTreeMap<usize, usize>, orig_v: &mut Vec<usize>, cv_pinned: &mut Vec<bool>| -> usize {
            if let Some(&cv) = orig_to_cv.get(&v) {
                return cv;
            }
            let cv = orig_v.len();
            orig_v.push(v);
            cv_pinned.push(is_pinned_orig(v));
            orig_to_cv.insert(v, cv);
            cv
        };

        let mut comp_edges: Vec<CompEdge> = Vec::new();
        let mut visited: BTreeSet<usize> = BTreeSet::new();

        for (step, &start_ei) in block.iter().enumerate() {
            if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if visited.contains(&start_ei) {
                continue;
            }
            let Some(start_edge) = edges.get(start_ei) else { continue };
            if start_edge.is_added {
                visited.insert(start_ei);
                let u = cv_of(start_edge.u, &mut orig_to_cv, &mut orig_v, &mut cv_pinned);
                let v = cv_of(start_edge.v, &mut orig_to_cv, &mut orig_v, &mut cv_pinned);
                comp_edges.push(CompEdge {
                    u,
                    v,
                    is_added: true,
                    removed: false,
                    rep_base_edge: usize::MAX,
                    known_bridge: false,
                    track_sub_edges: BTreeMap::new(),
                    sub_edge_total: 0,
                    incomplete_tracks: 0,
                    via_locals: BTreeSet::new(),
                    max_width_nm: 0,
                    length_nm: 0,
                    min_id: Uuid::from_u128(u128::MAX),
                    locked_ids: Vec::new(),
                    has_displaced: false,
                    atomic: false,
                    all_old_bridges: false,
                    eligible: false,
                });
                continue;
            }

            let mut chain_edges = vec![start_ei];
            visited.insert(start_ei);
            let mut internal_verts = Vec::new();
            let mut walk_steps = 0usize;

            let mut end_u = start_edge.u;
            let mut prev_ei = start_ei;
            while is_internal_orig(end_u) {
                walk_steps += 1;
                if walk_steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let Some(neighbors) = adj.get(end_u) else { break };
                let next = neighbors.iter().copied().find(|&(ei, _)| ei != prev_ei);
                let Some((next_ei, next_v)) = next else { break };
                if !block_set.contains(&next_ei) || visited.contains(&next_ei) || edges.get(next_ei).is_none_or(|e| e.is_added) {
                    break;
                }
                internal_verts.push(end_u);
                visited.insert(next_ei);
                chain_edges.push(next_ei);
                prev_ei = next_ei;
                end_u = next_v;
            }

            let mut end_v = start_edge.v;
            prev_ei = start_ei;
            while is_internal_orig(end_v) {
                walk_steps += 1;
                if walk_steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let Some(neighbors) = adj.get(end_v) else { break };
                let next = neighbors.iter().copied().find(|&(ei, _)| ei != prev_ei);
                let Some((next_ei, next_v)) = next else { break };
                if !block_set.contains(&next_ei) || visited.contains(&next_ei) || edges.get(next_ei).is_none_or(|e| e.is_added) {
                    break;
                }
                internal_verts.push(end_v);
                visited.insert(next_ei);
                chain_edges.push(next_ei);
                prev_ei = next_ei;
                end_v = next_v;
            }
            let u = cv_of(end_u, &mut orig_to_cv, &mut orig_v, &mut cv_pinned);
            let v = cv_of(end_v, &mut orig_to_cv, &mut orig_v, &mut cv_pinned);
            comp_edges.push(
                self.build_comp_edge_async(u, v, &chain_edges, &internal_verts, verts, edges, sub_edge_count, splittable, track_is_old_bridge).await,
            );
        }

        let n_cv = orig_v.len();
        let mut cv_to_local = vec![usize::MAX; n_cv];
        let mut first_pass = true;
        loop {
            yield_unit().await;

            // Compact tombstoned chains before rebuilding adjacency so `comp_edges` never grows
            // across passes.
            retain_vec_async(&mut comp_edges, |ce| !ce.removed).await;

            // Build adjacency over remaining edges in the compressed graph.
            let mut cadj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n_cv];
            for (ci, ce) in comp_edges.iter().enumerate() {
                if ci > 0 && ci.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if let Some(list) = cadj.get_mut(ce.u) {
                    list.push((ci, ce.v));
                }
                if let Some(list) = cadj.get_mut(ce.v) {
                    list.push((ci, ce.u));
                }
            }

            // Re-merge any unpinned vertices that dropped to degree 2 after prior removals.
            let mut needs_merge = false;
            for cv in 0..n_cv {
                if cv > 0 && cv.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if !cv_pinned.get(cv).copied().unwrap_or(true)
                    && cadj.get(cv).is_some_and(|list| {
                        list.len() == 2
                            && list.first().zip(list.get(1)).is_some_and(|(&(c1, _), &(c2, _))| {
                                c1 != c2 && comp_edges.get(c1).is_some_and(|e| !e.is_added) && comp_edges.get(c2).is_some_and(|e| !e.is_added)
                            })
                    })
                {
                    needs_merge = true;
                    break;
                }
            }
            if needs_merge {
                self.merge_deg2_comp_edges(&mut comp_edges, &cadj, &cv_pinned, &orig_v, verts, sub_edge_count, splittable).await;
                retain_vec_async(&mut comp_edges, |ce| !ce.removed).await;
                for (cv, list) in cadj.iter_mut().enumerate() {
                    if cv > 0 && cv.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    list.clear();
                }
                for (ci, ce) in comp_edges.iter().enumerate() {
                    if ci > 0 && ci.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    if let Some(list) = cadj.get_mut(ce.u) {
                        list.push((ci, ce.v));
                    }
                    if let Some(list) = cadj.get_mut(ce.v) {
                        list.push((ci, ce.u));
                    }
                }
            }

            let cblocks = biconnected_blocks_async(n_cv, &cadj).await;
            let mut added_blocks: Vec<Vec<usize>> = Vec::new();
            let mut in_added_block = vec![false; comp_edges.len()];
            let mut kept_deg = vec![0usize; n_cv];
            let mut cblock_steps = 0usize;

            for cblock in cblocks {
                cblock_steps = cblock_steps.saturating_add(1);
                if cblock_steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let mut has_added = false;
                for &ci in &cblock {
                    cblock_steps = cblock_steps.saturating_add(1);
                    if cblock_steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    if comp_edges.get(ci).is_some_and(|e| e.is_added) {
                        has_added = true;
                        break;
                    }
                }
                if !has_added {
                    continue;
                }
                for &ci in &cblock {
                    cblock_steps = cblock_steps.saturating_add(1);
                    if cblock_steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    if let Some(slot) = in_added_block.get_mut(ci) {
                        *slot = true;
                    }
                    if let Some(ce) = comp_edges.get(ci) {
                        if let Some(d) = kept_deg.get_mut(ce.u) {
                            *d += 1;
                        }
                        if let Some(d) = kept_deg.get_mut(ce.v) {
                            *d += 1;
                        }
                    }
                }
                added_blocks.push(cblock);
            }

            if added_blocks.is_empty() {
                break;
            }

            // Vertices with incident edges outside the kept `added` blocks stay permanently pinned,
            // and edges outside `added` blocks are pruned from subsequent compressed passes.
            for cv in 0..n_cv {
                if cv > 0 && cv.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if cadj.get(cv).map_or(0, Vec::len) > kept_deg.get(cv).copied().unwrap_or(0)
                    && let Some(slot) = cv_pinned.get_mut(cv)
                {
                    *slot = true;
                }
            }
            for (ci, ce) in comp_edges.iter_mut().enumerate() {
                if ci > 0 && ci.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if !in_added_block.get(ci).copied().unwrap_or(false) {
                    ce.removed = true;
                }
            }

            let mut any_removed = false;
            let mut blocked_locked: Vec<Uuid> = Vec::new();
            let mut blocked_narrower: Vec<Uuid> = Vec::new();
            let mut blocked_vias: Vec<Uuid> = Vec::new();
            let mut added_block_steps = 0usize;

            for cblock in added_blocks {
                added_block_steps = added_block_steps.saturating_add(1);
                if added_block_steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let mut local_verts: Vec<usize> = Vec::new();
                let mut local_deg: Vec<usize> = Vec::new();
                let mut local_adj: Vec<Vec<usize>> = Vec::new();

                for &ci in &cblock {
                    added_block_steps = added_block_steps.saturating_add(1);
                    if added_block_steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    let Some(ce) = comp_edges.get(ci) else { continue };
                    for end_cv in [ce.u, ce.v] {
                        let l_end = if let Some(&existing) = cv_to_local.get(end_cv)
                            && existing != usize::MAX
                        {
                            existing
                        } else {
                            let idx = local_verts.len();
                            local_verts.push(end_cv);
                            local_deg.push(0);
                            local_adj.push(Vec::new());
                            if let Some(slot) = cv_to_local.get_mut(end_cv) {
                                *slot = idx;
                            }
                            idx
                        };
                        if let Some(d) = local_deg.get_mut(l_end) {
                            *d += 1;
                        }
                        if let Some(list) = local_adj.get_mut(l_end) {
                            list.push(ci);
                        }
                    }
                }

                let local_n = local_verts.len();
                let mut local_pinned = vec![false; local_n];
                for (l_idx, &cv) in local_verts.iter().enumerate() {
                    added_block_steps = added_block_steps.saturating_add(1);
                    if added_block_steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    let deg = local_deg.get(l_idx).copied().unwrap_or(0);
                    let pinned = cv_pinned.get(cv).copied().unwrap_or(true) || deg < kept_deg.get(cv).copied().unwrap_or(0);
                    if let Some(slot) = local_pinned.get_mut(l_idx) {
                        *slot = pinned;
                    }
                }

                // Build `added_uf` once per block: shared by both the fast linear pass and the
                // inline tree-swap check.
                let mut added_uf = UnionFind::new_async(local_n).await;
                let mut all_old_eligible = true;
                let mut has_old = false;
                for &ci in &cblock {
                    added_block_steps = added_block_steps.saturating_add(1);
                    if added_block_steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    let Some(ce) = comp_edges.get(ci) else { continue };
                    if ce.is_added {
                        if let (Some(lu), Some(lv)) = (local_idx(&cv_to_local, ce.u), local_idx(&cv_to_local, ce.v)) {
                            added_uf.union(lu, lv);
                        }
                    } else {
                        has_old = true;
                        if !ce.eligible {
                            all_old_eligible = false;
                        }
                    }
                }

                // Fast linear pass: when every old chain in this block is eligible, no unpinned
                // vertex carries a protected via, and the `added` edges already connect every
                // pinned vertex in the block, every old chain and unpinned internal via is
                // provably redundant in one O(|cblock|) pass.
                let mut can_remove_all = has_old && all_old_eligible;
                if can_remove_all {
                    let mut pinned_root: Option<usize> = None;
                    'check_all: for (l_idx, &cv) in local_verts.iter().enumerate() {
                        added_block_steps = added_block_steps.saturating_add(1);
                        if added_block_steps.is_multiple_of(WORK_CHUNK) {
                            yield_unit().await;
                        }
                        if local_pinned.get(l_idx).copied().unwrap_or(true) {
                            let root = added_uf.find(l_idx);
                            match pinned_root {
                                None => pinned_root = Some(root),
                                Some(first) if root != first => {
                                    can_remove_all = false;
                                    break;
                                }
                                Some(_) => {}
                            }
                        } else if let Some(vert) = orig_v.get(cv).and_then(|&ov| verts.get(ov)) {
                            for &lv in &vert.old_vias {
                                added_block_steps = added_block_steps.saturating_add(1);
                                if added_block_steps.is_multiple_of(WORK_CHUNK) {
                                    yield_unit().await;
                                }
                                if !self.remove_vias || self.is_protected_via(lv) {
                                    can_remove_all = false;
                                    break 'check_all;
                                }
                            }
                        }
                    }
                }

                if can_remove_all {
                    for &ci in &cblock {
                        added_block_steps = added_block_steps.saturating_add(1);
                        if added_block_steps.is_multiple_of(WORK_CHUNK) {
                            yield_unit().await;
                        }
                        let remove = if let Some(ce) = comp_edges.get_mut(ci)
                            && !ce.is_added
                        {
                            ce.removed = true;
                            true
                        } else {
                            false
                        };
                        if remove && let Some(ce) = comp_edges.get(ci) {
                            self.record_removed_edge_async(ce, outcome, removed_sub_edges).await;
                        }
                    }
                    for (l_idx, &cv) in local_verts.iter().enumerate() {
                        added_block_steps = added_block_steps.saturating_add(1);
                        if added_block_steps.is_multiple_of(WORK_CHUNK) {
                            yield_unit().await;
                        }
                        if !local_pinned.get(l_idx).copied().unwrap_or(true)
                            && let Some(vert) = orig_v.get(cv).and_then(|&ov| verts.get(ov))
                        {
                            for &lv in &vert.old_vias {
                                added_block_steps = added_block_steps.saturating_add(1);
                                if added_block_steps.is_multiple_of(WORK_CHUNK) {
                                    yield_unit().await;
                                }
                                if let Some(via) = self.island_vias.get(lv).and_then(|&vi| self.vias.get(vi)) {
                                    outcome.removed_vias.insert(via.id);
                                }
                            }
                        }
                    }
                    any_removed = true;
                    clear_local_map_async(&mut cv_to_local, &local_verts).await;
                    continue;
                }

                // General exact pass: peel eligible non-bridge chains longest-first (tie-breaking
                // by smallest `min_id`) using decremental Holm-de Lichtenberg-Thorup dynamic
                // connectivity on the block's base edges, with incremental small-to-large
                // contraction of unpinned degree-2 vertices. Because every eligible chain has
                // `all_old_bridges == true`, every cycle containing it includes an `is_added`
                // edge, and contracting unpinned degree-2 vertices preserves base-graph
                // connectivity with dangling stubs, giving exact greedy order in
                // O(|cblock| log^2 |cblock|) amortized time without outer-pass restarts.
                let mut base_edges: Vec<(usize, usize)> = Vec::with_capacity(cblock.len());
                let mut elig_heap: BinaryHeap<RemoveKey> = BinaryHeap::new();

                for &ci in &cblock {
                    added_block_steps = added_block_steps.saturating_add(1);
                    if added_block_steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    let base_idx = base_edges.len();
                    let Some((u, v, is_added, eligible, atomic, all_old_bridges, has_displaced, max_width_nm, key)) =
                        comp_edges.get_mut(ci).map(|ce| {
                            ce.rep_base_edge = base_idx;
                            ce.known_bridge = false;
                            (
                                ce.u,
                                ce.v,
                                ce.is_added,
                                ce.eligible,
                                ce.atomic,
                                ce.all_old_bridges,
                                ce.has_displaced,
                                ce.max_width_nm,
                                RemoveKey::of(ci, ce),
                            )
                        })
                    else {
                        continue;
                    };
                    let (Some(lu), Some(lv)) = (local_idx(&cv_to_local, u), local_idx(&cv_to_local, v)) else {
                        continue;
                    };
                    base_edges.push((lu, lv));
                    if is_added {
                        continue;
                    }
                    if eligible {
                        elig_heap.push(key);
                        continue;
                    }
                    if !atomic || u == v || !all_old_bridges || has_displaced {
                        continue;
                    }
                    if let Some(ce) = comp_edges.get(ci) {
                        if !ce.locked_ids.is_empty() {
                            for &id in &ce.locked_ids {
                                added_block_steps = added_block_steps.saturating_add(1);
                                if added_block_steps.is_multiple_of(WORK_CHUNK) {
                                    yield_unit().await;
                                }
                                blocked_locked.push(id);
                            }
                        } else {
                            if self.new_width_nm < max_width_nm {
                                for &lt in ce.track_sub_edges.keys() {
                                    added_block_steps = added_block_steps.saturating_add(1);
                                    if added_block_steps.is_multiple_of(WORK_CHUNK) {
                                        yield_unit().await;
                                    }
                                    if let Some(track) = self.island_tracks.get(lt).and_then(|&ti| self.tracks.get(ti)) {
                                        blocked_narrower.push(track.id());
                                    }
                                }
                            }
                            if !self.remove_vias && !ce.via_locals.is_empty() {
                                for &lv in &ce.via_locals {
                                    added_block_steps = added_block_steps.saturating_add(1);
                                    if added_block_steps.is_multiple_of(WORK_CHUNK) {
                                        yield_unit().await;
                                    }
                                    if let Some(via) = self.island_vias.get(lv).and_then(|&vi| self.vias.get(vi)) {
                                        blocked_vias.push(via.id);
                                    }
                                }
                            }
                        }
                    }
                }

                if elig_heap.is_empty() {
                    clear_local_map_async(&mut cv_to_local, &local_verts).await;
                    continue;
                }

                let mut hdt = HdtConnectivity::new_async(local_n, &base_edges).await;
                let mut peel_steps = 0usize;

                while let Some(key) = elig_heap.pop() {
                    peel_steps += 1;
                    if peel_steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    let remove_ci = key.ci.0;
                    let Some((u, v, rep_base)) = comp_edges
                        .get(remove_ci)
                        .filter(|ce| !ce.removed && ce.eligible && !ce.known_bridge)
                        .map(|ce| (ce.u, ce.v, ce.rep_base_edge))
                    else {
                        continue;
                    };

                    if !hdt.delete_if_non_bridge_async(rep_base).await {
                        if let Some(ce) = comp_edges.get_mut(remove_ci) {
                            ce.known_bridge = true;
                        }
                        continue;
                    }

                    if let Some(ce) = comp_edges.get_mut(remove_ci) {
                        ce.removed = true;
                    }
                    if let Some(ce) = comp_edges.get(remove_ci) {
                        self.record_removed_edge_async(ce, outcome, removed_sub_edges).await;
                    }
                    any_removed = true;

                    let mut pending_deg2 = Vec::new();
                    for end_cv in [u, v] {
                        if let Some(l_end) = local_idx(&cv_to_local, end_cv)
                            && let Some(d) = local_deg.get_mut(l_end)
                        {
                            *d = d.saturating_sub(1);
                            if *d == 2 && !local_pinned.get(l_end).copied().unwrap_or(true) {
                                pending_deg2.push(end_cv);
                            }
                        }
                    }

                    while let Some(w_cv) = pending_deg2.pop() {
                        peel_steps += 1;
                        if peel_steps.is_multiple_of(WORK_CHUNK) {
                            yield_unit().await;
                        }
                        let Some(lw) = local_idx(&cv_to_local, w_cv) else { continue };
                        if local_pinned.get(lw).copied().unwrap_or(true) || local_deg.get(lw).copied().unwrap_or(0) != 2 {
                            continue;
                        }
                        let Some((c1, c2)) = live_two_edges_async(lw, &mut local_adj, &comp_edges).await else {
                            continue;
                        };
                        if c1 == c2 {
                            continue;
                        }
                        let (Some(e1), Some(e2)) = (comp_edges.get(c1), comp_edges.get(c2)) else {
                            continue;
                        };
                        if e1.is_added || e2.is_added {
                            continue;
                        }
                        let x_cv = if e1.u == w_cv { e1.v } else { e1.u };
                        let y_cv = if e2.u == w_cv { e2.v } else { e2.u };

                        if x_cv == y_cv {
                            let c1_rep = e1.rep_base_edge;
                            if let Some(ce) = comp_edges.get_mut(c1) {
                                ce.removed = true;
                            }
                            if let Some(ce) = comp_edges.get_mut(c2) {
                                ce.removed = true;
                            }
                            if let Some(d) = local_deg.get_mut(lw) {
                                *d = 0;
                            }
                            if let Some(lx) = local_idx(&cv_to_local, x_cv) {
                                if let Some(d) = local_deg.get_mut(lx) {
                                    *d = d.saturating_sub(2);
                                }
                                if let Some(p) = local_pinned.get_mut(lx) {
                                    *p = true;
                                }
                            }
                            if let Some(p) = cv_pinned.get_mut(x_cv) {
                                *p = true;
                            }
                            let _ = hdt.delete_if_non_bridge_async(c1_rep).await;
                            continue;
                        }

                        let a = comp_edges.get_mut(c1).map_or_else(CompEdge::tombstone, |ce| std::mem::replace(ce, CompEdge::tombstone()));
                        let b = comp_edges.get_mut(c2).map_or_else(CompEdge::tombstone, |ce| std::mem::replace(ce, CompEdge::tombstone()));
                        let mid_ov = orig_v.get(w_cv).copied().unwrap_or(usize::MAX);
                        let merged = self.merge_two_comp_edges_async(a, b, x_cv, y_cv, mid_ov, verts, sub_edge_count, splittable).await;

                        let new_ci = comp_edges.len();
                        if let Some(d) = local_deg.get_mut(lw) {
                            *d = 0;
                        }
                        if let Some(lx) = local_idx(&cv_to_local, x_cv)
                            && let Some(list) = local_adj.get_mut(lx)
                        {
                            list.push(new_ci);
                        }
                        if let Some(ly) = local_idx(&cv_to_local, y_cv)
                            && let Some(list) = local_adj.get_mut(ly)
                        {
                            list.push(new_ci);
                        }

                        let push_key = (merged.eligible && !merged.known_bridge).then(|| RemoveKey::of(new_ci, &merged));
                        comp_edges.push(merged);
                        if let Some(mkey) = push_key {
                            elig_heap.push(mkey);
                        }
                    }
                }

                clear_local_map_async(&mut cv_to_local, &local_verts).await;
            }

            // The first pass sees this block's full pre-removal graph: keep its retention reasons
            // for the case where the final connectivity check restores every old chain.
            if first_pass {
                first_pass = false;
                extend_set_async(&mut outcome.initial_kept_locked, blocked_locked.iter().copied()).await;
                extend_set_async(&mut outcome.initial_kept_narrower, blocked_narrower.iter().copied()).await;
                extend_set_async(&mut outcome.initial_kept_vias, blocked_vias.iter().copied()).await;
            }
            if !any_removed {
                extend_set_async(&mut outcome.kept_locked, blocked_locked).await;
                extend_set_async(&mut outcome.kept_narrower, blocked_narrower).await;
                extend_set_async(&mut outcome.kept_vias, blocked_vias).await;
                break;
            }
        }
    }

    /// Merge maximal runs of old compressed edges across unpinned degree-2 vertices in one pass
    /// using incremental small-to-large merges so repeated contractions stay O(N log^2 N).
    #[allow(clippy::too_many_arguments)]
    async fn merge_deg2_comp_edges(
        &self,
        comp_edges: &mut Vec<CompEdge>,
        cadj: &[Vec<(usize, usize)>],
        cv_pinned: &[bool],
        orig_v: &[usize],
        verts: &[Vertex],
        sub_edge_count: &[usize],
        splittable: &[bool],
    ) {
        let mut internal_cv = vec![false; cadj.len()];
        for cv in 0..cadj.len() {
            if cv > 0 && cv.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let is_int = !cv_pinned.get(cv).copied().unwrap_or(true)
                && cadj.get(cv).is_some_and(|list| {
                    list.len() == 2
                        && list.first().zip(list.get(1)).is_some_and(|(&(c1, _), &(c2, _))| {
                            c1 != c2 && comp_edges.get(c1).is_some_and(|e| !e.is_added) && comp_edges.get(c2).is_some_and(|e| !e.is_added)
                        })
                });
            if let Some(slot) = internal_cv.get_mut(cv) {
                *slot = is_int;
            }
        }

        let n_ce = comp_edges.len();
        let mut visited = vec![false; n_ce];
        let mut merged_additions: Vec<CompEdge> = Vec::new();

        for start_ci in 0..n_ce {
            if start_ci > 0 && start_ci.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if visited.get(start_ci).copied().unwrap_or(true) {
                continue;
            }
            let Some(start) = comp_edges.get(start_ci) else { continue };
            if start.removed || start.is_added {
                continue;
            }
            let (start_u, start_v) = (start.u, start.v);
            if !internal_cv.get(start_u).copied().unwrap_or(false) && !internal_cv.get(start_v).copied().unwrap_or(false) {
                continue;
            }

            let mut run = vec![start_ci];
            if let Some(slot) = visited.get_mut(start_ci) {
                *slot = true;
            }
            let mut merged_internal_cvs = Vec::new();
            let mut walk_steps = 0usize;

            let mut end_u = start_u;
            let mut prev_ci = start_ci;
            while internal_cv.get(end_u).copied().unwrap_or(false) {
                walk_steps += 1;
                if walk_steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let Some(neighbors) = cadj.get(end_u) else { break };
                let next = neighbors.iter().copied().find(|&(ci, _)| ci != prev_ci);
                let Some((next_ci, next_cv)) = next else { break };
                if visited.get(next_ci).copied().unwrap_or(true) || comp_edges.get(next_ci).is_none_or(|e| e.removed || e.is_added) {
                    break;
                }
                merged_internal_cvs.push(end_u);
                if let Some(slot) = visited.get_mut(next_ci) {
                    *slot = true;
                }
                run.push(next_ci);
                prev_ci = next_ci;
                end_u = next_cv;
            }

            let mut end_v = start_v;
            prev_ci = start_ci;
            while internal_cv.get(end_v).copied().unwrap_or(false) {
                walk_steps += 1;
                if walk_steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let Some(neighbors) = cadj.get(end_v) else { break };
                let next = neighbors.iter().copied().find(|&(ci, _)| ci != prev_ci);
                let Some((next_ci, next_cv)) = next else { break };
                if visited.get(next_ci).copied().unwrap_or(true) || comp_edges.get(next_ci).is_none_or(|e| e.removed || e.is_added) {
                    break;
                }
                merged_internal_cvs.push(end_v);
                if let Some(slot) = visited.get_mut(next_ci) {
                    *slot = true;
                }
                run.push(next_ci);
                prev_ci = next_ci;
                end_v = next_cv;
            }
            if run.len() <= 1 {
                continue;
            }

            let mut iter = run.into_iter();
            let Some(first_ci) = iter.next() else { continue };
            let mut acc = comp_edges.get_mut(first_ci).map_or_else(CompEdge::tombstone, |ce| std::mem::replace(ce, CompEdge::tombstone()));
            let mut cv_iter = merged_internal_cvs.into_iter();
            for (merge_step, next_ci) in iter.enumerate() {
                if merge_step > 0 && merge_step.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let next_ce = comp_edges.get_mut(next_ci).map_or_else(CompEdge::tombstone, |ce| std::mem::replace(ce, CompEdge::tombstone()));
                let mid_ov = cv_iter.next().and_then(|cv| orig_v.get(cv).copied()).unwrap_or(usize::MAX);
                acc = self.merge_two_comp_edges_async(acc, next_ce, end_u, end_v, mid_ov, verts, sub_edge_count, splittable).await;
            }
            for (via_step, cv) in cv_iter.enumerate() {
                if via_step > 0 && via_step.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if let Some(&ov) = orig_v.get(cv) {
                    self.absorb_vertex_vias_async(&mut acc, ov, verts).await;
                }
            }
            acc.u = end_u;
            acc.v = end_v;
            acc.eligible = self.is_chain_eligible(&acc);
            merged_additions.push(acc);
        }

        for (step, ce) in merged_additions.into_iter().enumerate() {
            if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            comp_edges.push(ce);
        }
    }

    /// Merge two old compressed chains across an eliminated vertex using small-to-large
    /// container merging so repeated contractions never rebuild track/via sets from scratch.
    #[allow(clippy::too_many_arguments)]
    async fn merge_two_comp_edges_async(
        &self,
        a: CompEdge,
        b: CompEdge,
        new_u: usize,
        new_v: usize,
        mid_ov: usize,
        verts: &[Vertex],
        sub_edge_count: &[usize],
        splittable: &[bool],
    ) -> CompEdge {
        let (mut dst, src) = if a.sub_edge_total + a.via_locals.len() >= b.sub_edge_total + b.via_locals.len() { (a, b) } else { (b, a) };

        dst.length_nm = dst.length_nm.saturating_add(src.length_nm);
        dst.has_displaced = dst.has_displaced || src.has_displaced;

        let mut steps = 0usize;
        for (lt, src_subs) in src.track_sub_edges {
            steps += 1;
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let total_sub = sub_edge_count.get(lt).copied().unwrap_or(0);
            let can_split = splittable.get(lt).copied().unwrap_or(false);
            match dst.track_sub_edges.entry(lt) {
                Entry::Vacant(entry) => {
                    let cnt = src_subs.len();
                    dst.sub_edge_total = dst.sub_edge_total.saturating_add(cnt);
                    entry.insert(src_subs);
                    if !can_split && cnt != total_sub {
                        dst.incomplete_tracks += 1;
                    }
                    if let Some(track) = self.island_tracks.get(lt).and_then(|&ti| self.tracks.get(ti)) {
                        dst.max_width_nm = dst.max_width_nm.max(track.width_nm());
                        dst.min_id = dst.min_id.min(track.id());
                        if self.is_protected_track(track, can_split && cnt != total_sub) {
                            dst.locked_ids.push(track.id());
                        }
                    }
                }
                Entry::Occupied(mut entry) => {
                    let old_cnt = entry.get().len();
                    if !can_split && old_cnt != total_sub {
                        dst.incomplete_tracks = dst.incomplete_tracks.saturating_sub(1);
                    }
                    for sub in src_subs {
                        steps += 1;
                        if steps.is_multiple_of(WORK_CHUNK) {
                            yield_unit().await;
                        }
                        if entry.get_mut().insert(sub) {
                            dst.sub_edge_total = dst.sub_edge_total.saturating_add(1);
                        }
                    }
                    let new_cnt = entry.get().len();
                    if !can_split && new_cnt != total_sub {
                        dst.incomplete_tracks += 1;
                    }
                    // A splittable track that this merge completes would now be removed whole,
                    // so its only board-local assignment protects the chain like an unsplittable one.
                    if can_split
                        && old_cnt != total_sub
                        && new_cnt == total_sub
                        && let Some(track) = self.island_tracks.get(lt).and_then(|&ti| self.tracks.get(ti))
                        && !track.locked()
                        && self.holds_unsafe_local_net(track)
                    {
                        dst.locked_ids.push(track.id());
                    }
                }
            }
        }

        for lv in src.via_locals {
            steps += 1;
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if dst.via_locals.insert(lv)
                && self.is_protected_via(lv)
                && let Some(via) = self.island_vias.get(lv).and_then(|&vi| self.vias.get(vi))
            {
                dst.locked_ids.push(via.id);
            }
        }
        if mid_ov != usize::MAX {
            self.absorb_vertex_vias_async(&mut dst, mid_ov, verts).await;
        }

        dst.u = new_u;
        dst.v = new_v;
        dst.is_added = false;
        dst.removed = false;
        if dst.rep_base_edge == usize::MAX {
            dst.rep_base_edge = src.rep_base_edge;
        }
        dst.known_bridge = dst.known_bridge || src.known_bridge;
        dst.atomic = dst.incomplete_tracks == 0;
        dst.all_old_bridges = dst.all_old_bridges && src.all_old_bridges;
        dst.eligible = self.is_chain_eligible(&dst);
        dst
    }

    /// Record any old vias at `orig_vert` into `ce.via_locals` and `ce.locked_ids`.
    async fn absorb_vertex_vias_async(&self, ce: &mut CompEdge, orig_vert: usize, verts: &[Vertex]) {
        if let Some(vert) = verts.get(orig_vert) {
            for (step, &lv) in vert.old_vias.iter().enumerate() {
                if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if ce.via_locals.insert(lv)
                    && self.is_protected_via(lv)
                    && let Some(via) = self.island_vias.get(lv).and_then(|&vi| self.vias.get(vi))
                {
                    ce.locked_ids.push(via.id);
                }
            }
        }
    }

    /// Compute cached eligibility, width, length, lock and via metadata for an old compressed chain.
    #[allow(clippy::too_many_arguments)]
    async fn build_comp_edge_async(
        &self,
        u: usize,
        v: usize,
        edge_indices: &[usize],
        internal_verts: &[usize],
        verts: &[Vertex],
        edges: &[Edge],
        sub_edge_count: &[usize],
        splittable: &[bool],
        track_is_old_bridge: &[bool],
    ) -> CompEdge {
        let mut track_sub_edges: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        let mut sub_edge_total = 0usize;
        let mut length_nm = 0u128;
        let mut all_old_bridges = true;
        let mut has_displaced = false;
        for (step, &ei) in edge_indices.iter().enumerate() {
            if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let Some(edge) = edges.get(ei) {
                if !track_is_old_bridge.get(edge.track_local).copied().unwrap_or(false) {
                    all_old_bridges = false;
                }
                if edge.is_displaced {
                    has_displaced = true;
                }
                if track_sub_edges.entry(edge.track_local).or_default().insert(edge.sub_index) {
                    sub_edge_total = sub_edge_total.saturating_add(1);
                    length_nm = length_nm.saturating_add(edge.length_nm);
                }
            } else {
                all_old_bridges = false;
            }
        }

        let mut incomplete_tracks = 0usize;
        let mut max_width_nm = 0i64;
        let mut min_id = Uuid::from_u128(u128::MAX);
        let mut locked_ids = Vec::new();
        for (step, (&lt, subs)) in track_sub_edges.iter().enumerate() {
            if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let can_split = splittable.get(lt).copied().unwrap_or(false);
            if !can_split && sub_edge_count.get(lt).copied() != Some(subs.len()) {
                incomplete_tracks += 1;
            }
            if let Some(track) = self.island_tracks.get(lt).and_then(|&ti| self.tracks.get(ti)) {
                max_width_nm = max_width_nm.max(track.width_nm());
                min_id = min_id.min(track.id());
                if self.is_protected_track(track, can_split && sub_edge_count.get(lt).copied() != Some(subs.len())) {
                    locked_ids.push(track.id());
                }
            }
        }

        let mut via_locals = BTreeSet::new();
        let mut via_steps = 0usize;
        for &iv in internal_verts {
            via_steps = via_steps.saturating_add(1);
            if via_steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let Some(vert) = verts.get(iv) {
                for &lv in &vert.old_vias {
                    via_steps = via_steps.saturating_add(1);
                    if via_steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    if via_locals.insert(lv)
                        && self.is_protected_via(lv)
                        && let Some(via) = self.island_vias.get(lv).and_then(|&vi| self.vias.get(vi))
                    {
                        locked_ids.push(via.id);
                    }
                }
            }
        }

        let atomic = incomplete_tracks == 0;
        let mut ce = CompEdge {
            u,
            v,
            is_added: false,
            removed: false,
            rep_base_edge: usize::MAX,
            known_bridge: false,
            track_sub_edges,
            sub_edge_total,
            incomplete_tracks,
            via_locals,
            max_width_nm,
            length_nm,
            min_id,
            locked_ids,
            has_displaced,
            atomic,
            all_old_bridges,
            eligible: false,
        };
        ce.eligible = self.is_chain_eligible(&ce);
        ce
    }

    /// Whether an old compressed chain is eligible for removal under current rules.
    fn is_chain_eligible(&self, ce: &CompEdge) -> bool {
        ce.atomic
            && ce.u != ce.v
            && ce.all_old_bridges
            && !ce.has_displaced
            && ce.locked_ids.is_empty()
            && (self.remove_vias || ce.via_locals.is_empty())
            && self.new_width_nm >= ce.max_width_nm
    }

    /// Whether an old track must stay: it is locked, it touches a copper pour that may carry
    /// the island's net (the pour can join it to copper the pad/track/via graph does not see),
    /// or it holds a board-local net assignment
    /// that no surviving pad, via or added copper on this island carries, so deleting it could
    /// erase the island's only `board.local_nets` membership (finalization drops the row of a
    /// deleted object and does not move it to replacement copper). `partial` marks a splittable
    /// track of which the chain holds only some sub-spans: removing that chain splits the track
    /// and its surviving tails inherit the assignment, so only a lock or pour contact protects it.
    fn is_protected_track(&self, track: &Strand<'_>, partial: bool) -> bool {
        track.locked() || self.pour_items.contains(&track.id()) || (!partial && self.holds_unsafe_local_net(track))
    }

    /// Whether an old track holds a board-local net assignment that no always-surviving island
    /// item (pad, via, added or displaced copper) also carries.
    fn holds_unsafe_local_net(&self, track: &Strand<'_>) -> bool {
        self.local_nets.copper(track.id()).is_some_and(|member| !self.safe_local_nets.contains(&member))
    }

    /// Whether an old via carries a lock, explicit net assignment (including board-local nets)
    /// or test-point mark, or touches a copper pour that may carry the island's net.
    fn is_protected_via(&self, local_vi: usize) -> bool {
        self.island_vias.get(local_vi).and_then(|&vi| self.vias.get(vi)).is_some_and(|via| {
            via.locked
                || self.pour_items.contains(&via.id)
                || via.net_assignment.is_some()
                || self.local_nets.copper(via.id).is_some()
                || !via.test_points.is_empty()
        })
    }

    /// Record all removed track sub-edges and internal vias of one removed old chain.
    async fn record_removed_edge_async(&self, ce: &CompEdge, outcome: &mut IslandOutcome, removed_sub_edges: &mut BTreeMap<usize, BTreeSet<usize>>) {
        let mut steps = 0usize;
        for (&lt, subs) in &ce.track_sub_edges {
            let slot = removed_sub_edges.entry(lt).or_default();
            for &sub in subs {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                slot.insert(sub);
            }
        }
        for &lv in &ce.via_locals {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let Some(via) = self.island_vias.get(lv).and_then(|&vi| self.vias.get(vi)) {
                outcome.removed_vias.insert(via.id);
            }
        }
    }
}

/// Look up the compact block-local vertex index of compressed vertex `cv`.
fn local_idx(cv_to_local: &[usize], cv: usize) -> Option<usize> {
    cv_to_local.get(cv).copied().filter(|&idx| idx != usize::MAX)
}

/// Reset the reusable `cv_to_local` scratch map for the vertices touched by one `cblock`.
async fn clear_local_map_async(cv_to_local: &mut [usize], local_verts: &[usize]) {
    for (step, &cv) in local_verts.iter().enumerate() {
        if step > 0 && step.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if let Some(slot) = cv_to_local.get_mut(cv) {
            *slot = usize::MAX;
        }
    }
}

/// Compact tombstoned entries from `local_adj[lv]` and return its two live incident edges.
async fn live_two_edges_async(lv: usize, local_adj: &mut [Vec<usize>], comp_edges: &[CompEdge]) -> Option<(usize, usize)> {
    let list = local_adj.get_mut(lv)?;
    retain_vec_async(list, |&ci| comp_edges.get(ci).is_some_and(|ce| !ce.removed)).await;
    let (&c1, &c2) = list.first().zip(list.get(1))?;
    Some((c1, c2))
}

/// Cooperatively extend a `Vec` from an iterator, yielding every `WORK_CHUNK` insertions.
async fn extend_vec_async<T>(dst: &mut Vec<T>, src: impl IntoIterator<Item = T>) {
    for (step, item) in src.into_iter().enumerate() {
        if step > 0 && step.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        dst.push(item);
    }
}

/// Cooperatively sort a slice of UUIDs in ascending order, yielding every `WORK_CHUNK` steps.
async fn sort_uuids_async(items: &mut [Uuid], steps: &mut usize) {
    let n = items.len();
    if n <= 1 {
        return;
    }
    if n <= WORK_CHUNK {
        items.sort_unstable();
        return;
    }
    let mut scratch = vec![Uuid::nil(); n];
    let mut width = 1usize;
    while width < n {
        let mut left = 0usize;
        while left < n {
            let mid = left.saturating_add(width).min(n);
            let right = left.saturating_add(width.saturating_mul(2)).min(n);
            let mut i = left;
            let mut j = mid;
            let mut k = left;
            while i < mid && j < right {
                *steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let (Some(&a), Some(&b)) = (items.get(i), items.get(j)) else { break };
                if a <= b {
                    if let Some(slot) = scratch.get_mut(k) {
                        *slot = a;
                    }
                    i += 1;
                } else {
                    if let Some(slot) = scratch.get_mut(k) {
                        *slot = b;
                    }
                    j += 1;
                }
                k += 1;
            }
            while i < mid {
                *steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if let (Some(&a), Some(slot)) = (items.get(i), scratch.get_mut(k)) {
                    *slot = a;
                }
                i += 1;
                k += 1;
            }
            while j < right {
                *steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if let (Some(&b), Some(slot)) = (items.get(j), scratch.get_mut(k)) {
                    *slot = b;
                }
                j += 1;
                k += 1;
            }
            for idx in left..right {
                *steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if let (Some(&val), Some(slot)) = (scratch.get(idx), items.get_mut(idx)) {
                    *slot = val;
                }
            }
            left = right;
        }
        width = width.saturating_mul(2);
    }
}

/// Cooperatively sort `added` tracks by UUID and merge them into an already-sorted `existing` list.
async fn merge_sorted_tracks_async(existing: &mut Vec<Track>, mut added: Vec<Track>) {
    let n = added.len();
    let mut steps = 0usize;
    if n > 1 {
        if n <= WORK_CHUNK {
            added.sort_by_key(|track| track.id);
        } else {
            let mut src: Vec<Option<Track>> = Vec::with_capacity(n);
            for item in added {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                src.push(Some(item));
            }
            let mut dst: Vec<Option<Track>> = Vec::with_capacity(n);
            for _ in 0..n {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                dst.push(None);
            }
            let mut width = 1usize;
            while width < n {
                let mut left = 0usize;
                while left < n {
                    let mid = left.saturating_add(width).min(n);
                    let right = left.saturating_add(width.saturating_mul(2)).min(n);
                    let mut i = left;
                    let mut j = mid;
                    let mut k = left;
                    while i < mid && j < right {
                        steps = steps.saturating_add(1);
                        if steps.is_multiple_of(WORK_CHUNK) {
                            yield_unit().await;
                        }
                        let take_left = match (src.get(i).and_then(Option::as_ref), src.get(j).and_then(Option::as_ref)) {
                            (Some(a), Some(b)) => a.id <= b.id,
                            _ => true,
                        };
                        let item = if take_left {
                            let v = src.get_mut(i).and_then(Option::take);
                            i += 1;
                            v
                        } else {
                            let v = src.get_mut(j).and_then(Option::take);
                            j += 1;
                            v
                        };
                        if let Some(slot) = dst.get_mut(k) {
                            *slot = item;
                        }
                        k += 1;
                    }
                    while i < mid {
                        steps = steps.saturating_add(1);
                        if steps.is_multiple_of(WORK_CHUNK) {
                            yield_unit().await;
                        }
                        if let Some(slot) = dst.get_mut(k) {
                            *slot = src.get_mut(i).and_then(Option::take);
                        }
                        i += 1;
                        k += 1;
                    }
                    while j < right {
                        steps = steps.saturating_add(1);
                        if steps.is_multiple_of(WORK_CHUNK) {
                            yield_unit().await;
                        }
                        if let Some(slot) = dst.get_mut(k) {
                            *slot = src.get_mut(j).and_then(Option::take);
                        }
                        j += 1;
                        k += 1;
                    }
                    left = right;
                }
                std::mem::swap(&mut src, &mut dst);
                width = width.saturating_mul(2);
            }
            let mut sorted = Vec::with_capacity(n);
            for slot in src {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if let Some(item) = slot {
                    sorted.push(item);
                }
            }
            added = sorted;
        }
    }

    let old = std::mem::take(existing);
    let mut merged = Vec::with_capacity(old.len() + added.len());
    let mut a_iter = old.into_iter().peekable();
    let mut b_iter = added.into_iter().peekable();
    loop {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        match (a_iter.peek(), b_iter.peek()) {
            (Some(a), Some(b)) => {
                if a.id <= b.id {
                    if let Some(item) = a_iter.next() {
                        merged.push(item);
                    }
                } else if let Some(item) = b_iter.next() {
                    merged.push(item);
                }
            }
            (Some(_), None) => {
                if let Some(item) = a_iter.next() {
                    merged.push(item);
                }
            }
            (None, Some(_)) => {
                if let Some(item) = b_iter.next() {
                    merged.push(item);
                }
            }
            (None, None) => break,
        }
    }
    *existing = merged;
}

/// Cooperatively extend a `BTreeSet` from an iterator, yielding every `WORK_CHUNK` insertions.
async fn extend_set_async<T: Ord>(dst: &mut BTreeSet<T>, src: impl IntoIterator<Item = T>) {
    for (step, item) in src.into_iter().enumerate() {
        if step > 0 && step.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        dst.insert(item);
    }
}

/// Cooperatively copy a `BTreeSet` into a `Vec` in sorted order, yielding every `WORK_CHUNK` items.
async fn collect_set_async<T: Copy>(src: &BTreeSet<T>) -> Vec<T> {
    let mut out = Vec::with_capacity(src.len());
    for (step, &item) in src.iter().enumerate() {
        if step > 0 && step.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        out.push(item);
    }
    out
}

/// Cooperatively collect an iterator into a `Vec`, yielding every `WORK_CHUNK` items.
async fn into_vec_async<T>(src: impl IntoIterator<Item = T>, cap: usize) -> Vec<T> {
    let mut out = Vec::with_capacity(cap);
    for (step, item) in src.into_iter().enumerate() {
        if step > 0 && step.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        out.push(item);
    }
    out
}

/// Cooperatively retain matching elements of `vec` in order, yielding every `WORK_CHUNK` items.
async fn retain_vec_async<T>(vec: &mut Vec<T>, mut keep: impl FnMut(&T) -> bool) {
    let old = std::mem::take(vec);
    let mut kept = Vec::with_capacity(old.len());
    for (step, item) in old.into_iter().enumerate() {
        if step > 0 && step.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if keep(&item) {
            kept.push(item);
        }
    }
    *vec = kept;
}

/// Cooperatively sort interior contact projections `(s, port)` by `(s, port)`, yielding
/// every `WORK_CHUNK` merge or copy steps so a single rail touching many rungs stays bounded.
async fn sort_interior_async(slot: &mut [(f64, usize)], steps: &mut usize) {
    let n = slot.len();
    if n <= 1 {
        return;
    }
    if n <= WORK_CHUNK {
        slot.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        return;
    }
    let mut scratch = vec![(0.0_f64, 0usize); n];
    let mut width = 1usize;
    while width < n {
        let mut left = 0usize;
        while left < n {
            let mid = left.saturating_add(width).min(n);
            let right = left.saturating_add(width.saturating_mul(2)).min(n);
            let mut i = left;
            let mut j = mid;
            let mut k = left;
            while i < mid && j < right {
                *steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let (Some(&a), Some(&b)) = (slot.get(i), slot.get(j)) else { break };
                if a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).is_le() {
                    if let Some(dst) = scratch.get_mut(k) {
                        *dst = a;
                    }
                    i += 1;
                } else {
                    if let Some(dst) = scratch.get_mut(k) {
                        *dst = b;
                    }
                    j += 1;
                }
                k += 1;
            }
            while i < mid {
                *steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if let (Some(&a), Some(dst)) = (slot.get(i), scratch.get_mut(k)) {
                    *dst = a;
                }
                i += 1;
                k += 1;
            }
            while j < right {
                *steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if let (Some(&b), Some(dst)) = (slot.get(j), scratch.get_mut(k)) {
                    *dst = b;
                }
                j += 1;
                k += 1;
            }
            left = right;
        }
        for (dst, &src) in slot.iter_mut().zip(scratch.iter()) {
            *steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            *dst = src;
        }
        width = width.saturating_mul(2);
    }
}

/// Sentinel index for a missing node in treap-backed Euler tour trees.
const ETT_NONE: u32 = u32::MAX;
/// Node flag: vertex occurrence (contributes 1 to `vert_count`).
const ETT_IS_VERT: u8 = 1 << 0;
/// Node flag: forward half-edge belonging to a tree edge at this HDT level.
const ETT_HAS_TREE: u8 = 1 << 1;
/// Subtree OR of `ETT_HAS_TREE`.
const ETT_SUB_TREE: u8 = 1 << 2;
/// Node flag: vertex with at least one pending non-tree edge at this HDT level.
const ETT_HAS_NT: u8 = 1 << 3;
/// Subtree OR of `ETT_SUB_NT`.
const ETT_SUB_NT: u8 = 1 << 4;

/// Deterministic splitmix64 hash used for balanced treap priorities.
fn ett_prio(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// One node in a treap-backed Euler tour tree (either a vertex occurrence or a directed half-edge).
struct EttNode {
    prio: u64,
    left: u32,
    right: u32,
    parent: u32,
    vert_count: u32,
    payload: u32,
    flags: u8,
}

/// One level of Holm-de Lichtenberg-Thorup decremental connectivity backed by a treap Euler tour forest.
struct EttLevel {
    nodes: Vec<EttNode>,
    edge_fwd: Vec<u32>,
    nt_adj: Vec<Vec<usize>>,
    level_seed: u64,
}

impl EttLevel {
    async fn new_async(n_verts: usize, n_edges: usize, level_idx: usize) -> Self {
        let level_seed = (level_idx as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
        let mut nodes = Vec::with_capacity(n_verts);
        let mut nt_adj = Vec::with_capacity(n_verts);
        for v in 0..n_verts {
            if v > 0 && v.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            nodes.push(EttNode {
                prio: ett_prio(level_seed ^ (v as u64)),
                left: ETT_NONE,
                right: ETT_NONE,
                parent: ETT_NONE,
                vert_count: 1,
                payload: v as u32,
                flags: ETT_IS_VERT,
            });
            nt_adj.push(Vec::new());
        }
        Self { nodes, edge_fwd: vec![ETT_NONE; n_edges], nt_adj, level_seed }
    }

    fn pull(&mut self, idx: u32) {
        let i = idx as usize;
        let Some((left, right, self_flags)) = self.nodes.get(i).map(|n| (n.left, n.right, n.flags)) else {
            return;
        };
        let mut vc = u32::from((self_flags & ETT_IS_VERT) != 0);
        let mut sub_tree = (self_flags & ETT_HAS_TREE) != 0;
        let mut sub_nt = (self_flags & ETT_HAS_NT) != 0;
        if left != ETT_NONE
            && let Some(ln) = self.nodes.get(left as usize)
        {
            vc += ln.vert_count;
            sub_tree |= (ln.flags & ETT_SUB_TREE) != 0;
            sub_nt |= (ln.flags & ETT_SUB_NT) != 0;
        }
        if right != ETT_NONE
            && let Some(rn) = self.nodes.get(right as usize)
        {
            vc += rn.vert_count;
            sub_tree |= (rn.flags & ETT_SUB_TREE) != 0;
            sub_nt |= (rn.flags & ETT_SUB_NT) != 0;
        }
        if let Some(n) = self.nodes.get_mut(i) {
            n.vert_count = vc;
            let mut flags = n.flags & !(ETT_SUB_TREE | ETT_SUB_NT);
            if sub_tree {
                flags |= ETT_SUB_TREE;
            }
            if sub_nt {
                flags |= ETT_SUB_NT;
            }
            n.flags = flags;
        }
    }

    fn root(&self, mut x: u32) -> u32 {
        while let Some(n) = self.nodes.get(x as usize) {
            if n.parent == ETT_NONE {
                break;
            }
            x = n.parent;
        }
        x
    }

    fn vert_count(&self, root: u32) -> u32 {
        self.nodes.get(root as usize).map_or(0, |n| n.vert_count)
    }

    fn payload(&self, node: u32) -> u32 {
        self.nodes.get(node as usize).map_or(0, |n| n.payload)
    }

    fn set_flag_bit(&mut self, mut node: u32, bit: u8, on: bool) {
        if let Some(n) = self.nodes.get_mut(node as usize) {
            if on {
                n.flags |= bit;
            } else {
                n.flags &= !bit;
            }
        }
        while node != ETT_NONE {
            self.pull(node);
            node = self.nodes.get(node as usize).map_or(ETT_NONE, |n| n.parent);
        }
    }

    fn merge(&mut self, a: u32, b: u32) -> u32 {
        if a == ETT_NONE {
            if b != ETT_NONE
                && let Some(nb) = self.nodes.get_mut(b as usize)
            {
                nb.parent = ETT_NONE;
            }
            return b;
        }
        if b == ETT_NONE {
            if let Some(na) = self.nodes.get_mut(a as usize) {
                na.parent = ETT_NONE;
            }
            return a;
        }
        let pa = self.nodes.get(a as usize).map_or(0, |n| n.prio);
        let pb = self.nodes.get(b as usize).map_or(0, |n| n.prio);
        if pa >= pb {
            let a_right = self.nodes.get(a as usize).map_or(ETT_NONE, |n| n.right);
            let merged_right = self.merge(a_right, b);
            if let Some(na) = self.nodes.get_mut(a as usize) {
                na.right = merged_right;
                na.parent = ETT_NONE;
            }
            if merged_right != ETT_NONE
                && let Some(nr) = self.nodes.get_mut(merged_right as usize)
            {
                nr.parent = a;
            }
            self.pull(a);
            a
        } else {
            let b_left = self.nodes.get(b as usize).map_or(ETT_NONE, |n| n.left);
            let merged_left = self.merge(a, b_left);
            if let Some(nb) = self.nodes.get_mut(b as usize) {
                nb.left = merged_left;
                nb.parent = ETT_NONE;
            }
            if merged_left != ETT_NONE
                && let Some(nl) = self.nodes.get_mut(merged_left as usize)
            {
                nl.parent = b;
            }
            self.pull(b);
            b
        }
    }

    /// Split the treap containing `x` into `(strictly before x, x and after x)`.
    fn split_before(&mut self, x: u32) -> (u32, u32) {
        let mut left = self.nodes.get(x as usize).map_or(ETT_NONE, |n| n.left);
        let mut cur = x;
        let mut parent = self.nodes.get(x as usize).map_or(ETT_NONE, |n| n.parent);
        if let Some(nx) = self.nodes.get_mut(x as usize) {
            nx.left = ETT_NONE;
            nx.parent = ETT_NONE;
        }
        if left != ETT_NONE
            && let Some(nl) = self.nodes.get_mut(left as usize)
        {
            nl.parent = ETT_NONE;
        }
        self.pull(x);
        let mut right = x;

        while parent != ETT_NONE {
            let (gp, was_right) = self.nodes.get(parent as usize).map_or((ETT_NONE, false), |p| (p.parent, p.right == cur));
            if let Some(np) = self.nodes.get_mut(parent as usize) {
                np.parent = ETT_NONE;
                if was_right {
                    np.right = left;
                } else {
                    np.left = right;
                }
            }
            if was_right {
                if left != ETT_NONE
                    && let Some(nl) = self.nodes.get_mut(left as usize)
                {
                    nl.parent = parent;
                }
                self.pull(parent);
                left = parent;
            } else {
                if right != ETT_NONE
                    && let Some(nr) = self.nodes.get_mut(right as usize)
                {
                    nr.parent = parent;
                }
                self.pull(parent);
                right = parent;
            }
            cur = parent;
            parent = gp;
        }
        (left, right)
    }

    /// Split the treap containing `x` into `(before x and x, strictly after x)`.
    fn split_after(&mut self, x: u32) -> (u32, u32) {
        let mut right = self.nodes.get(x as usize).map_or(ETT_NONE, |n| n.right);
        let mut cur = x;
        let mut parent = self.nodes.get(x as usize).map_or(ETT_NONE, |n| n.parent);
        if let Some(nx) = self.nodes.get_mut(x as usize) {
            nx.right = ETT_NONE;
            nx.parent = ETT_NONE;
        }
        if right != ETT_NONE
            && let Some(nr) = self.nodes.get_mut(right as usize)
        {
            nr.parent = ETT_NONE;
        }
        self.pull(x);
        let mut left = x;

        while parent != ETT_NONE {
            let (gp, was_right) = self.nodes.get(parent as usize).map_or((ETT_NONE, false), |p| (p.parent, p.right == cur));
            if let Some(np) = self.nodes.get_mut(parent as usize) {
                np.parent = ETT_NONE;
                if was_right {
                    np.right = left;
                } else {
                    np.left = right;
                }
            }
            if was_right {
                if left != ETT_NONE
                    && let Some(nl) = self.nodes.get_mut(left as usize)
                {
                    nl.parent = parent;
                }
                self.pull(parent);
                left = parent;
            } else {
                if right != ETT_NONE
                    && let Some(nr) = self.nodes.get_mut(right as usize)
                {
                    nr.parent = parent;
                }
                self.pull(parent);
                right = parent;
            }
            cur = parent;
            parent = gp;
        }
        (left, right)
    }

    fn reroot(&mut self, v: u32) -> u32 {
        let (left, right) = self.split_before(v);
        self.merge(right, left)
    }

    /// Return whether `a` precedes `b` in inorder within the same treap.
    fn comes_before(&self, a: u32, b: u32) -> bool {
        let mut path_a = Vec::new();
        let mut cur = a;
        while cur != ETT_NONE {
            path_a.push(cur);
            cur = self.nodes.get(cur as usize).map_or(ETT_NONE, |n| n.parent);
        }
        let mut path_b = Vec::new();
        cur = b;
        while cur != ETT_NONE {
            path_b.push(cur);
            cur = self.nodes.get(cur as usize).map_or(ETT_NONE, |n| n.parent);
        }
        let mut lca = ETT_NONE;
        while let (Some(&ra), Some(&rb)) = (path_a.last(), path_b.last()) {
            if ra != rb {
                break;
            }
            lca = ra;
            path_a.pop();
            path_b.pop();
        }
        let lca_left = self.nodes.get(lca as usize).map_or(ETT_NONE, |n| n.left);
        match (path_a.last().copied(), path_b.last().copied()) {
            (Some(ca), Some(_)) => ca == lca_left,
            (Some(ca), None) => ca == lca_left,
            (None, Some(cb)) => cb != lca_left,
            (None, None) => false,
        }
    }

    fn link(&mut self, e: usize, u: usize, v: usize, is_level_tree: bool) {
        let f_idx = self.nodes.len() as u32;
        let r_idx = f_idx + 1;
        let f_flags = if is_level_tree { ETT_HAS_TREE | ETT_SUB_TREE } else { 0 };
        self.nodes.push(EttNode {
            prio: ett_prio(self.level_seed ^ ((f_idx as u64).wrapping_mul(0x9e37_79b9))),
            left: ETT_NONE,
            right: ETT_NONE,
            parent: ETT_NONE,
            vert_count: 0,
            payload: e as u32,
            flags: f_flags,
        });
        self.nodes.push(EttNode {
            prio: ett_prio(self.level_seed ^ ((r_idx as u64).wrapping_mul(0x9e37_79b9))),
            left: ETT_NONE,
            right: ETT_NONE,
            parent: ETT_NONE,
            vert_count: 0,
            payload: e as u32,
            flags: 0,
        });
        if let Some(slot) = self.edge_fwd.get_mut(e) {
            *slot = f_idx;
        }
        let tu = self.reroot(u as u32);
        let tv = self.reroot(v as u32);
        let t1 = self.merge(tu, f_idx);
        let t2 = self.merge(t1, tv);
        let _ = self.merge(t2, r_idx);
    }

    fn cut(&mut self, e: usize) {
        let Some(&f_idx) = self.edge_fwd.get(e) else { return };
        if f_idx == ETT_NONE {
            return;
        }
        let r_idx = f_idx + 1;
        if let Some(slot) = self.edge_fwd.get_mut(e) {
            *slot = ETT_NONE;
        }
        let (first, second) = if self.comes_before(f_idx, r_idx) { (f_idx, r_idx) } else { (r_idx, f_idx) };
        let (a, _) = self.split_before(first);
        let (_, _) = self.split_after(first);
        let (_, _) = self.split_before(second);
        let (_, c) = self.split_after(second);
        let _ = self.merge(a, c);
    }

    fn add_nt_edge(&mut self, e: usize, u: usize, v: usize) {
        if let Some(list) = self.nt_adj.get_mut(u) {
            list.push(e);
        }
        self.set_flag_bit(u as u32, ETT_HAS_NT, true);
        if let Some(list) = self.nt_adj.get_mut(v) {
            list.push(e);
        }
        self.set_flag_bit(v as u32, ETT_HAS_NT, true);
    }

    fn find_flagged(&self, root: u32, sub_bit: u8, self_bit: u8) -> Option<u32> {
        let mut cur = root;
        if cur == ETT_NONE || self.nodes.get(cur as usize).is_none_or(|n| (n.flags & sub_bit) == 0) {
            return None;
        }
        loop {
            let n = self.nodes.get(cur as usize)?;
            if n.left != ETT_NONE && self.nodes.get(n.left as usize).is_some_and(|ln| (ln.flags & sub_bit) != 0) {
                cur = n.left;
            } else if (n.flags & self_bit) != 0 {
                return Some(cur);
            } else if n.right != ETT_NONE && self.nodes.get(n.right as usize).is_some_and(|rn| (rn.flags & sub_bit) != 0) {
                cur = n.right;
            } else {
                return None;
            }
        }
    }
}

/// Decremental Holm-de Lichtenberg-Thorup dynamic connectivity structure supporting exact
/// bridge detection and edge deletion in O(log^2 N) amortized time per edge.
struct HdtConnectivity {
    n_verts: usize,
    edge_u: Vec<usize>,
    edge_v: Vec<usize>,
    edge_deleted: Vec<bool>,
    edge_in_tree: Vec<bool>,
    edge_level: Vec<usize>,
    levels: Vec<EttLevel>,
}

impl HdtConnectivity {
    async fn new_async(n_verts: usize, edges: &[(usize, usize)]) -> Self {
        let n_edges = edges.len();
        let mut edge_u = Vec::with_capacity(n_edges);
        let mut edge_v = Vec::with_capacity(n_edges);
        let edge_deleted = vec![false; n_edges];
        let mut edge_in_tree = vec![false; n_edges];
        let edge_level = vec![0usize; n_edges];
        let mut level0 = EttLevel::new_async(n_verts, n_edges, 0).await;
        let mut uf = UnionFind::new_async(n_verts).await;

        for (e, &(u, v)) in edges.iter().enumerate() {
            if e > 0 && e.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            edge_u.push(u);
            edge_v.push(v);
            if u == v || u >= n_verts || v >= n_verts {
                continue;
            }
            if uf.find(u) != uf.find(v) {
                uf.union(u, v);
                if let Some(slot) = edge_in_tree.get_mut(e) {
                    *slot = true;
                }
                level0.link(e, u, v, true);
            } else {
                level0.add_nt_edge(e, u, v);
            }
        }
        Self { n_verts, edge_u, edge_v, edge_deleted, edge_in_tree, edge_level, levels: vec![level0] }
    }

    async fn ensure_level_async(&mut self, lvl: usize) {
        let n_edges = self.edge_u.len();
        while self.levels.len() <= lvl {
            let idx = self.levels.len();
            let level = EttLevel::new_async(self.n_verts, n_edges, idx).await;
            self.levels.push(level);
        }
    }

    /// Delete base edge `e` if it lies on a cycle and return `true`; if `e` is a bridge, leave
    /// it permanently cut from the connectivity forest (preserving all remaining cycles) and
    /// return `false`.
    async fn delete_if_non_bridge_async(&mut self, e: usize) -> bool {
        if self.edge_deleted.get(e).copied().unwrap_or(true) {
            return false;
        }
        if !self.edge_in_tree.get(e).copied().unwrap_or(false) {
            if let Some(slot) = self.edge_deleted.get_mut(e) {
                *slot = true;
            }
            return true;
        }

        if let Some(slot) = self.edge_deleted.get_mut(e) {
            *slot = true;
        }
        if let Some(slot) = self.edge_in_tree.get_mut(e) {
            *slot = false;
        }
        let l0 = self.edge_level.get(e).copied().unwrap_or(0);
        let u = self.edge_u.get(e).copied().unwrap_or(0);
        let v = self.edge_v.get(e).copied().unwrap_or(0);

        for lvl in 0..=l0 {
            if let Some(ett) = self.levels.get_mut(lvl) {
                ett.cut(e);
            }
        }

        let mut steps = 0usize;
        for lvl in (0..=l0).rev() {
            let (small_root, has_work) = match self.levels.get(lvl) {
                Some(ett) => {
                    let ru = ett.root(u as u32);
                    let rv = ett.root(v as u32);
                    let sr = if ett.vert_count(ru) <= ett.vert_count(rv) { ru } else { rv };
                    (sr, true)
                }
                None => (ETT_NONE, false),
            };
            if !has_work || small_root == ETT_NONE {
                continue;
            }

            // Promote every level-`lvl` tree edge in the smaller component to `lvl + 1`.
            loop {
                let next_tree = self.levels.get(lvl).and_then(|ett| ett.find_flagged(small_root, ETT_SUB_TREE, ETT_HAS_TREE));
                let Some(tnode) = next_tree else { break };
                steps += 1;
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let te = self.levels.get(lvl).map_or(0, |ett| ett.payload(tnode) as usize);
                if let Some(ett) = self.levels.get_mut(lvl) {
                    ett.set_flag_bit(tnode, ETT_HAS_TREE, false);
                }
                if let Some(slot) = self.edge_level.get_mut(te) {
                    *slot = lvl + 1;
                }
                self.ensure_level_async(lvl + 1).await;
                let (tu, tv) = (self.edge_u.get(te).copied().unwrap_or(0), self.edge_v.get(te).copied().unwrap_or(0));
                if let Some(next_ett) = self.levels.get_mut(lvl + 1) {
                    next_ett.link(te, tu, tv, true);
                }
            }

            // Scan level-`lvl` non-tree edges incident to vertices in the smaller component.
            loop {
                let next_nt = self.levels.get(lvl).and_then(|ett| ett.find_flagged(small_root, ETT_SUB_NT, ETT_HAS_NT));
                let Some(wnode) = next_nt else { break };
                let w = wnode as usize;
                loop {
                    steps += 1;
                    if steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    let popped = self.levels.get_mut(lvl).and_then(|ett| ett.nt_adj.get_mut(w)).and_then(Vec::pop);
                    let Some(f) = popped else {
                        if let Some(ett) = self.levels.get_mut(lvl) {
                            ett.set_flag_bit(wnode, ETT_HAS_NT, false);
                        }
                        break;
                    };
                    if self.edge_deleted.get(f).copied().unwrap_or(true)
                        || self.edge_in_tree.get(f).copied().unwrap_or(false)
                        || self.edge_level.get(f).copied().unwrap_or(usize::MAX) != lvl
                    {
                        continue;
                    }
                    let (fu, fv) = (self.edge_u.get(f).copied().unwrap_or(0), self.edge_v.get(f).copied().unwrap_or(0));
                    let other = if fu == w { fv } else { fu };
                    let crosses = self.levels.get(lvl).is_some_and(|ett| ett.root(other as u32) != small_root);
                    if crosses {
                        if let Some(slot) = self.edge_in_tree.get_mut(f) {
                            *slot = true;
                        }
                        for k in 0..=lvl {
                            if let Some(ett) = self.levels.get_mut(k) {
                                ett.link(f, fu, fv, k == lvl);
                            }
                        }
                        return true;
                    }
                    if let Some(slot) = self.edge_level.get_mut(f) {
                        *slot = lvl + 1;
                    }
                    self.ensure_level_async(lvl + 1).await;
                    if let Some(next_ett) = self.levels.get_mut(lvl + 1) {
                        next_ett.add_nt_edge(f, fu, fv);
                    }
                }
            }
        }

        false
    }
}

/// Whether item index `item` belongs to the newly added route (added via or added track).
fn is_added_item(item: usize, n_pads: usize, track_port_base: usize, via_is_added: &[bool], track_is_added: &[bool]) -> bool {
    if item < n_pads {
        false
    } else if item < track_port_base {
        via_is_added.get(item - n_pads).copied().unwrap_or(false)
    } else {
        track_is_added.get(item - track_port_base).copied().unwrap_or(false)
    }
}

/// Whether `(lo, hi)` is an intentional direct pad-to-pad tie edge excluded by `IslandBuilder`.
fn is_direct_pad_tie_pair(lo: usize, hi: usize, n_pads: usize, pad_ties: &[Option<(usize, usize)>]) -> bool {
    lo < n_pads
        && hi < n_pads
        && !pad_ties.is_empty()
        && allows_direct_pad_tie(pad_ties.get(lo).copied().flatten(), pad_ties.get(hi).copied().flatten())
}

/// Process one touching item pair `(lo, hi)` with `lo < hi` incrementally into the post-route
/// graph, pre-route old-copper graph, added-via bridge list, and item-level connectivity DSU.
#[allow(clippy::too_many_arguments)]
fn process_contact_pair(
    lo: usize,
    hi: usize,
    n_pads: usize,
    track_port_base: usize,
    via_is_added: &[bool],
    track_is_added: &[bool],
    contours: &[PadContour],
    start_caps: &[PadContour],
    end_caps: &[PadContour],
    lands: &[Land],
    tracks: &[Strand<'_>],
    vias: &[Via],
    island_lands: &[usize],
    island_tracks: &[usize],
    island_vias: &[usize],
    contact_pairs: &mut usize,
    post_add_item_uf: &mut UnionFind,
    post_graph: &mut ContactGraph,
    old_graph: &mut ContactGraph,
    added_via_links: &mut Vec<(usize, usize)>,
) -> Result<(), CommandError> {
    let next_pairs = contact_pairs.saturating_add(1);
    if next_pairs > MAX_CONTACT_PAIRS {
        return Err(CommandError::CapExceeded(format!("loop removal exceeds the {MAX_CONTACT_PAIRS}-pair contact bound on one dense island")));
    }
    *contact_pairs = next_pairs;
    post_add_item_uf.union(lo, hi);

    let lo_added = is_added_item(lo, n_pads, track_port_base, via_is_added, track_is_added);
    let hi_added = is_added_item(hi, n_pads, track_port_base, via_is_added, track_is_added);
    let lo_added_via = lo >= n_pads && lo < track_port_base && lo_added;
    let hi_added_via = hi >= n_pads && hi < track_port_base && hi_added;

    if lo_added_via || hi_added_via {
        record_added_via_contact(
            lo,
            hi,
            lo_added_via,
            track_port_base,
            contours,
            start_caps,
            end_caps,
            lands,
            tracks,
            vias,
            island_lands,
            island_tracks,
            island_vias,
            post_graph,
            added_via_links,
        )?;
        return Ok(());
    }

    post_graph.record_contact(
        lo,
        hi,
        track_port_base,
        contours,
        start_caps,
        end_caps,
        lands,
        tracks,
        vias,
        island_lands,
        island_tracks,
        island_vias,
    )?;

    if !lo_added && !hi_added {
        old_graph.record_contact(
            lo,
            hi,
            track_port_base,
            contours,
            start_caps,
            end_caps,
            lands,
            tracks,
            vias,
            island_lands,
            island_tracks,
            island_vias,
        )?;
    }
    Ok(())
}

/// Record a contact involving an added via as explicit `is_added` bridge links rather than
/// merging ports across copper layers, preserving layer separation for old-bridge analysis
/// while keeping the added via's contacts in the post-route cycle graph.
#[allow(clippy::too_many_arguments)]
fn record_added_via_contact(
    lo: usize,
    hi: usize,
    lo_is_added_via: bool,
    track_port_base: usize,
    contours: &[PadContour],
    start_caps: &[PadContour],
    end_caps: &[PadContour],
    lands: &[Land],
    tracks: &[Strand<'_>],
    vias: &[Via],
    island_lands: &[usize],
    island_tracks: &[usize],
    island_vias: &[usize],
    post_graph: &mut ContactGraph,
    added_via_links: &mut Vec<(usize, usize)>,
) -> Result<(), CommandError> {
    let (via_item, other) = if lo_is_added_via { (lo, hi) } else { (hi, lo) };
    let mut push_link = |a: usize, b: usize| -> Result<(), CommandError> {
        if added_via_links.len() >= MAX_INTERIOR_CONTACTS {
            return Err(CommandError::CapExceeded(format!(
                "loop removal exceeds the {MAX_INTERIOR_CONTACTS}-contact expansion bound on one dense island"
            )));
        }
        added_via_links.push((a, b));
        Ok(())
    };
    if other < track_port_base {
        push_link(via_item, other)?;
        return Ok(());
    }
    let t = other - track_port_base;
    let (Some(c_via), Some(sc), Some(ec)) = (contours.get(via_item), start_caps.get(t), end_caps.get(t)) else {
        return Ok(());
    };
    let hit_s = c_via.touches(sc);
    let hit_e = c_via.touches(ec);
    if hit_s {
        push_link(via_item, track_port_base + 2 * t)?;
    }
    if hit_e {
        push_link(via_item, track_port_base + 2 * t + 1)?;
    }
    if !hit_s
        && !hit_e
        && let Some(track) = island_tracks.get(t).and_then(|&ti| tracks.get(ti))
    {
        let center = as_f64(item_center(via_item, lands, vias, island_lands, island_vias));
        let hit_port = post_graph.uf.alloc();
        post_graph.push_interior(t, track.project(center), hit_port)?;
        push_link(via_item, hit_port)?;
    }
    Ok(())
}

/// Whether two axis-aligned bounding boxes `[min_x, min_y, max_x, max_y]` touch or overlap.
fn boxes_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

/// Whether two copper layer sets (`None` = through via spanning every copper layer) share a layer.
fn layers_overlap(li: &Option<Vec<Uuid>>, lj: &Option<Vec<Uuid>>) -> bool {
    match (li, lj) {
        (Some(a), Some(b)) => a.iter().any(|l| b.contains(l)),
        (None, Some(b)) | (Some(b), None) => !b.is_empty(),
        (None, None) => true,
    }
}

/// Test whether items `j < i` share a copper layer and touch geometrically.
#[allow(clippy::too_many_arguments)]
fn test_contact_pair(
    _i: usize,
    j: usize,
    bi: [f64; 4],
    ci: &PadContour,
    li: &Option<Vec<Uuid>>,
    contours: &[PadContour],
    bounds: &[[f64; 4]],
    layers: &[Option<Vec<Uuid>>],
) -> bool {
    let (Some(&bj), Some(cj), Some(lj)) = (bounds.get(j), contours.get(j), layers.get(j)) else {
        return false;
    };
    layers_overlap(li, lj) && boxes_overlap(bi, bj) && ci.touches(cj)
}

/// Connect surviving union-find nodes of items `i` and `j`. Non-split items occupy their own
/// item index; each surviving tail of a split track occupies its own union-find node so an
/// isolated tail cannot piggyback on another tail's contact.
#[allow(clippy::too_many_arguments)]
async fn connect_surviving_pair_async(
    i: usize,
    j: usize,
    bi: [f64; 4],
    ci: &PadContour,
    li: &Option<Vec<Uuid>>,
    n_pads: usize,
    contours: &[PadContour],
    bounds: &[[f64; 4]],
    layers: &[Option<Vec<Uuid>>],
    pad_ties: &[Option<(usize, usize)>],
    split_tails: &BTreeMap<usize, Vec<SurvivingTail>>,
    surviving_uf: &mut UnionFind,
    tested: &mut usize,
) {
    let (tails_i, tails_j) = (split_tails.get(&i), split_tails.get(&j));
    if tails_i.is_none() && tails_j.is_none() {
        if surviving_uf.find(j) != surviving_uf.find(i)
            && !is_direct_pad_tie_pair(j, i, n_pads, pad_ties)
            && test_contact_pair(i, j, bi, ci, li, contours, bounds, layers)
        {
            surviving_uf.union(j, i);
        }
        return;
    }
    if is_direct_pad_tie_pair(j, i, n_pads, pad_ties) {
        return;
    }
    let (Some(&bj), Some(cj), Some(lj)) = (bounds.get(j), contours.get(j), layers.get(j)) else {
        return;
    };
    let first_root = match tails_i {
        Some(ts) => match ts.first() {
            Some(tail) => surviving_uf.find(tail.node),
            None => return,
        },
        None => surviving_uf.find(i),
    };
    let mut all_connected = true;
    if let Some(ts) = tails_i {
        for tail in ts {
            *tested = tested.saturating_add(1);
            if tested.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if surviving_uf.find(tail.node) != first_root {
                all_connected = false;
                break;
            }
        }
    }
    if all_connected {
        match tails_j {
            Some(ts) => {
                for tail in ts {
                    *tested = tested.saturating_add(1);
                    if tested.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    if surviving_uf.find(tail.node) != first_root {
                        all_connected = false;
                        break;
                    }
                }
            }
            None => {
                if surviving_uf.find(j) != first_root {
                    all_connected = false;
                }
            }
        }
    }
    // Rounded split tails stay inside the original track's bounding box (their endpoints lie
    // between the original endpoints on each axis), even though rounding can step off the
    // original centerline; gate only on shared layer and original bounds, then test the actual
    // materialized tail contours.
    if all_connected || !layers_overlap(li, lj) || !boxes_overlap(bi, bj) {
        return;
    }
    match (tails_i, tails_j) {
        (Some(ti), Some(tj)) => {
            for a in ti {
                for b in tj {
                    *tested = tested.saturating_add(1);
                    if tested.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    if surviving_uf.find(a.node) != surviving_uf.find(b.node) && boxes_overlap(a.bounds, b.bounds) && a.contour.touches(&b.contour) {
                        surviving_uf.union(a.node, b.node);
                    }
                }
            }
        }
        (Some(ti), None) => {
            for a in ti {
                *tested = tested.saturating_add(1);
                if tested.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if surviving_uf.find(a.node) != surviving_uf.find(j) && boxes_overlap(a.bounds, bj) && a.contour.touches(cj) {
                    surviving_uf.union(a.node, j);
                }
            }
        }
        (None, Some(tj)) => {
            for b in tj {
                *tested = tested.saturating_add(1);
                if tested.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if surviving_uf.find(i) != surviving_uf.find(b.node) && boxes_overlap(bi, b.bounds) && ci.touches(&b.contour) {
                    surviving_uf.union(i, b.node);
                }
            }
        }
        (None, None) => {}
    }
}

/// Lazily resolved contour for an external board copper item tested against split tails.
enum ExternalContour<'a> {
    Ready(&'a PadContour),
    Via { at: Point, radius: f64 },
}

impl<'a> ExternalContour<'a> {
    /// Borrow a ready contour or build a via disc once on first use. Start with an empty
    /// cache for each external item and reuse it only across that item's tail comparisons.
    fn get<'b>(&'a self, cached: &'b mut Option<PadContour>) -> &'b PadContour
    where
        'a: 'b,
    {
        match self {
            Self::Ready(contour) => contour,
            Self::Via { at, radius } => cached.get_or_insert_with(|| round_end(*at, *radius)),
        }
    }
}

/// Test whether one copper item outside the current island touches any materialized split tail
/// (or hits the narrow-phase pair cap, failing closed). Yields every [`WORK_CHUNK`] operations.
#[allow(clippy::too_many_arguments)]
async fn external_touches_any_tail_async(
    ext_layers: Option<&[Uuid]>,
    ext_bounds: [f64; 4],
    ext_contour: ExternalContour<'_>,
    tail_contours: &[PadContour],
    tail_bounds: &[[f64; 4]],
    tail_layer_ids: &[Uuid],
    tail_index: Option<&PairIndex>,
    search: &mut Search,
    narrow_checks: &mut usize,
    steps: &mut usize,
) -> bool {
    let mut cached: Option<PadContour> = None;
    if let Some(idx) = tail_index {
        let contour = ext_contour.get(&mut cached);
        let target = PairBounds::from_contour(contour);
        idx.begin(search, 0.);
        loop {
            match idx.next_for(target, search) {
                Hit::Pending => {
                    *steps = steps.saturating_add(1);
                    if steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                }
                Hit::Candidate(ti) => {
                    *steps = steps.saturating_add(1);
                    if steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    let (Some(&tb), Some(&tl), Some(tc)) = (tail_bounds.get(ti), tail_layer_ids.get(ti), tail_contours.get(ti)) else {
                        continue;
                    };
                    if ext_layers.is_some_and(|ls| !ls.contains(&tl)) || !boxes_overlap(ext_bounds, tb) {
                        continue;
                    }
                    *narrow_checks = narrow_checks.saturating_add(1);
                    if *narrow_checks > MAX_CONTACT_PAIRS || tc.touches(contour) {
                        return true;
                    }
                }
                Hit::Done => break,
            }
        }
        return false;
    }
    for (ti, (&tb, &tl)) in tail_bounds.iter().zip(tail_layer_ids).enumerate() {
        *steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if ext_layers.is_some_and(|ls| !ls.contains(&tl)) || !boxes_overlap(ext_bounds, tb) {
            continue;
        }
        *narrow_checks = narrow_checks.saturating_add(1);
        if *narrow_checks > MAX_CONTACT_PAIRS {
            return true;
        }
        let contour = ext_contour.get(&mut cached);
        if tail_contours.get(ti).is_some_and(|tc| tc.touches(contour)) {
            return true;
        }
    }
    false
}

/// Verify that no materialized split tail creates a new geometric contact with copper outside
/// the current island (external pads, tracks, vias, or split tails already accepted on earlier
/// islands). Return `false` on a new contact, pair cap, or a compound cut outside the
/// original centerline: even a fraction of a nanometre can consume the clearance margin.
#[allow(clippy::too_many_arguments)]
async fn verify_split_tails_clear_external_copper_async(
    lands: &[Land],
    tracks: &[Strand<'_>],
    vias: &[Via],
    island_lands: &[usize],
    island_tracks: &[usize],
    island_vias: &[usize],
    planned_splits: &[PlannedSplit],
    prior_split_tails: &[AcceptedSplitTail],
    compound: bool,
) -> bool {
    let mut tail_layers: BTreeSet<Uuid> = BTreeSet::new();
    let mut tail_contours: Vec<PadContour> = Vec::new();
    let mut tail_bounds: Vec<[f64; 4]> = Vec::new();
    let mut tail_layer_ids: Vec<Uuid> = Vec::new();
    let mut union_bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut steps = 0usize;

    for split in planned_splits {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        let radius = split.original.width_nm as f64 / 2.;
        for &(start, end) in &split.tail_spans {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            // Compound validation ran before cleanup. With unchanged width and layer,
            // a closed subsegment's capsule is contained in the original, so no gap to
            // other copper or the board edge can shrink. Test both rounded ends exactly.
            if compound && ![start, end].into_iter().all(|p| crate::board::geometry::point_on_segment(p, split.original.start, split.original.end)) {
                return false;
            }
            let contour = PadContour::capsule(start, end, radius);
            let b = contour.bounds();
            union_bounds = [union_bounds[0].min(b[0]), union_bounds[1].min(b[1]), union_bounds[2].max(b[2]), union_bounds[3].max(b[3])];
            tail_layers.insert(split.original.layer);
            tail_layer_ids.push(split.original.layer);
            tail_bounds.push(b);
            tail_contours.push(contour);
        }
    }
    if tail_contours.is_empty() {
        return true;
    }

    let mut in_island_land = vec![false; lands.len()];
    let mut in_island_count = 0usize;
    for &li in island_lands {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if let Some(slot) = in_island_land.get_mut(li)
            && !*slot
        {
            *slot = true;
            in_island_count += 1;
        }
    }
    let mut in_island_track = vec![false; tracks.len()];
    for &ti in island_tracks {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if let Some(slot) = in_island_track.get_mut(ti)
            && !*slot
        {
            *slot = true;
            in_island_count += 1;
        }
    }
    let mut in_island_via = vec![false; vias.len()];
    for &vi in island_vias {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if let Some(slot) = in_island_via.get_mut(vi)
            && !*slot
        {
            *slot = true;
            in_island_count += 1;
        }
    }
    if in_island_count == lands.len() + tracks.len() + vias.len() && prior_split_tails.is_empty() {
        return true;
    }

    let tail_index = if tail_contours.len() >= TAIL_INDEX_THRESHOLD {
        let index = PairIndex::new_async(&tail_contours, WORK_CHUNK).await;
        #[cfg(test)]
        INDEXED_TAILS.set(tail_contours.len());
        Some(index)
    } else {
        None
    };
    let mut search = Search::default();
    let mut narrow_checks = 0usize;

    for (li, land) in lands.iter().enumerate() {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if in_island_land.get(li).copied().unwrap_or(false) || !land.layers.iter().any(|layer| tail_layers.contains(layer)) {
            continue;
        }
        let contour = land.contour();
        let eb = contour.bounds();
        if !boxes_overlap(eb, union_bounds) {
            continue;
        }
        if external_touches_any_tail_async(
            Some(&land.layers),
            eb,
            ExternalContour::Ready(&contour),
            &tail_contours,
            &tail_bounds,
            &tail_layer_ids,
            tail_index.as_ref(),
            &mut search,
            &mut narrow_checks,
            &mut steps,
        )
        .await
        {
            return false;
        }
    }

    for (ti, track) in tracks.iter().enumerate() {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if in_island_track.get(ti).copied().unwrap_or(false) || !tail_layers.contains(&track.layer()) {
            continue;
        }
        let contour = track.contour();
        let eb = contour.bounds();
        if !boxes_overlap(eb, union_bounds) {
            continue;
        }
        if external_touches_any_tail_async(
            Some(&[track.layer()]),
            eb,
            ExternalContour::Ready(&contour),
            &tail_contours,
            &tail_bounds,
            &tail_layer_ids,
            tail_index.as_ref(),
            &mut search,
            &mut narrow_checks,
            &mut steps,
        )
        .await
        {
            return false;
        }
    }

    for (vi, via) in vias.iter().enumerate() {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if in_island_via.get(vi).copied().unwrap_or(false) {
            continue;
        }
        let radius = via.diameter_nm as f64 / 2.;
        let eb = [via.at.x_nm as f64 - radius, via.at.y_nm as f64 - radius, via.at.x_nm as f64 + radius, via.at.y_nm as f64 + radius];
        if !boxes_overlap(eb, union_bounds) {
            continue;
        }
        let via_layers = via.span_layers();
        if external_touches_any_tail_async(
            via_layers.as_deref(),
            eb,
            ExternalContour::Via { at: via.at, radius },
            &tail_contours,
            &tail_bounds,
            &tail_layer_ids,
            tail_index.as_ref(),
            &mut search,
            &mut narrow_checks,
            &mut steps,
        )
        .await
        {
            return false;
        }
    }

    for prev in prior_split_tails {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if !tail_layers.contains(&prev.layer) || !boxes_overlap(prev.bounds, union_bounds) {
            continue;
        }
        if external_touches_any_tail_async(
            Some(std::slice::from_ref(&prev.layer)),
            prev.bounds,
            ExternalContour::Ready(&prev.contour),
            &tail_contours,
            &tail_bounds,
            &tail_layer_ids,
            tail_index.as_ref(),
            &mut search,
            &mut narrow_checks,
            &mut steps,
        )
        .await
        {
            return false;
        }
    }

    true
}

/// Verify that every surviving item (pad, via or track, old or added — and each surviving tail
/// of a split track independently) stays in one component with every other surviving item it
/// was connected to before loop removal, through the surviving copper after applying `outcome`.
#[allow(clippy::too_many_arguments)]
async fn verify_surviving_connectivity_async(
    n_pads: usize,
    n_vias: usize,
    n_items: usize,
    lands: &[Land],
    tracks: &[Strand<'_>],
    vias: &[Via],
    island_lands: &[usize],
    island_tracks: &[usize],
    island_vias: &[usize],
    contours: &[PadContour],
    bounds: &[[f64; 4]],
    layers: &[Option<Vec<Uuid>>],
    pad_ties: &[Option<(usize, usize)>],
    index: Option<&PairIndex>,
    post_add_item_uf: &mut UnionFind,
    outcome: &IslandOutcome,
) -> bool {
    let track_port_base = n_pads + n_vias;
    let mut surviving = vec![true; n_items];
    for (local_vi, &vi) in island_vias.iter().enumerate() {
        if local_vi > 0 && local_vi.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if vias.get(vi).is_some_and(|via| outcome.removed_vias.contains(&via.id))
            && let Some(slot) = surviving.get_mut(n_pads + local_vi)
        {
            *slot = false;
        }
    }
    for (local_ti, &ti) in island_tracks.iter().enumerate() {
        if local_ti > 0 && local_ti.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if tracks.get(ti).is_some_and(|track| outcome.removed_tracks.contains(&track.id()))
            && let Some(slot) = surviving.get_mut(track_port_base + local_ti)
        {
            *slot = false;
        }
    }

    // A split old track survives only as its kept tail capsules; each tail gets its own
    // union-find node (tail 0 reuses the original item index; tails 1.. get fresh indices)
    // so an isolated tail cannot pass via another tail's contact. Rounding can move a cut
    // point up to half a nanometer on each axis off the original centerline, so a tail can
    // extend slightly outside the original capsule laterally; its endpoints remain within
    // the original segment's axis and diagonal coordinate ranges, so the original bounds
    // and spatial index still return every within-island candidate a tail can touch.
    let mut split_tails: BTreeMap<usize, Vec<SurvivingTail>> = BTreeMap::new();
    let mut extra_tail_owners: Vec<(usize, usize)> = Vec::new();
    let mut total_nodes = n_items;
    let mut split_steps = 0usize;
    for split in &outcome.planned_splits {
        split_steps = split_steps.saturating_add(1);
        if split_steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        let item = track_port_base + split.local_track;
        if !surviving.get(item).copied().unwrap_or(false) || split.tail_spans.is_empty() {
            continue;
        }
        let radius = split.original.width_nm as f64 / 2.;
        let mut tails = Vec::with_capacity(split.tail_spans.len());
        for (tail_idx, &(start, end)) in split.tail_spans.iter().enumerate() {
            split_steps = split_steps.saturating_add(1);
            if split_steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let node = if tail_idx == 0 {
                item
            } else {
                let id = total_nodes;
                total_nodes += 1;
                extra_tail_owners.push((id, item));
                id
            };
            let contour = PadContour::capsule(start, end, radius);
            let bounds = contour.bounds();
            tails.push(SurvivingTail { node, bounds, contour });
        }
        split_tails.insert(item, tails);
    }

    let mut surviving_uf = UnionFind::new_async(total_nodes).await;
    let mut pad_key_port: BTreeMap<&(String, String), usize> = BTreeMap::new();
    for (local_pi, &li) in island_lands.iter().enumerate() {
        if local_pi > 0 && local_pi.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if let Some(land) = lands.get(li) {
            if let Some(&first_port) = pad_key_port.get(&land.key) {
                surviving_uf.union(first_port, local_pi);
            } else {
                pad_key_port.insert(&land.key, local_pi);
            }
        }
    }
    // Consecutive tails of one split straight track are ordered along the same line; connect
    // adjacent tails whose endcaps still physically touch across a short removed span.
    for tails in split_tails.values() {
        split_steps = split_steps.saturating_add(1);
        if split_steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        for pair in tails.windows(2) {
            split_steps = split_steps.saturating_add(1);
            if split_steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let [a, b] = pair
                && surviving_uf.find(a.node) != surviving_uf.find(b.node)
                && boxes_overlap(a.bounds, b.bounds)
                && a.contour.touches(&b.contour)
            {
                surviving_uf.union(a.node, b.node);
            }
        }
    }

    let mut search = Search::default();
    let mut tested = 0usize;
    for i in 1..n_items {
        tested = tested.saturating_add(1);
        if tested.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if !surviving.get(i).copied().unwrap_or(false) {
            continue;
        }
        let Some(&bi) = bounds.get(i) else { continue };
        let Some(ci) = contours.get(i) else { continue };
        let Some(li) = layers.get(i) else { continue };

        if let Some(idx) = index {
            idx.begin(&mut search, 0.);
            loop {
                match idx.next(i, &mut search) {
                    Hit::Pending => {
                        tested = tested.saturating_add(1);
                        if tested.is_multiple_of(WORK_CHUNK) {
                            yield_unit().await;
                        }
                    }
                    Hit::Candidate(j) => {
                        tested = tested.saturating_add(1);
                        if tested.is_multiple_of(WORK_CHUNK) {
                            yield_unit().await;
                        }
                        if surviving.get(j).copied().unwrap_or(false) {
                            connect_surviving_pair_async(
                                i,
                                j,
                                bi,
                                ci,
                                li,
                                n_pads,
                                contours,
                                bounds,
                                layers,
                                pad_ties,
                                &split_tails,
                                &mut surviving_uf,
                                &mut tested,
                            )
                            .await;
                        }
                    }
                    Hit::Done => break,
                }
            }
        } else {
            for j in 0..i {
                tested = tested.saturating_add(1);
                if tested.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if surviving.get(j).copied().unwrap_or(false) {
                    connect_surviving_pair_async(
                        i,
                        j,
                        bi,
                        ci,
                        li,
                        n_pads,
                        contours,
                        bounds,
                        layers,
                        pad_ties,
                        &split_tails,
                        &mut surviving_uf,
                        &mut tested,
                    )
                    .await;
                }
            }
        }
    }

    // Every surviving item — and every surviving tail of a split track — that belonged to the
    // same connected group before loop removal must remain in the same surviving connected
    // component: pads and added copper, and also old copper outside the removed cycle (a spur
    // that touched only a deleted end cap or a rounded-away split tail is caught here; one the
    // new route touches directly stays connected and does not block removal).
    let mut group_surv_root: BTreeMap<usize, usize> = BTreeMap::new();
    for item in 0..n_items {
        if item > 0 && item.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if !surviving.get(item).copied().unwrap_or(false) {
            continue;
        }
        let pre_root = post_add_item_uf.find(item);
        let surv_root = surviving_uf.find(item);
        match group_surv_root.entry(pre_root) {
            Entry::Vacant(entry) => {
                entry.insert(surv_root);
            }
            Entry::Occupied(entry) if *entry.get() != surv_root => return false,
            Entry::Occupied(_) => {}
        }
    }
    for (step, &(tail_node, orig_item)) in extra_tail_owners.iter().enumerate() {
        if step > 0 && step.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        let pre_root = post_add_item_uf.find(orig_item);
        let surv_root = surviving_uf.find(tail_node);
        match group_surv_root.entry(pre_root) {
            Entry::Vacant(entry) => {
                entry.insert(surv_root);
            }
            Entry::Occupied(entry) if *entry.get() != surv_root => return false,
            Entry::Occupied(_) => {}
        }
    }
    true
}

/// Representative board point of a pad or via item for interior projection.
fn item_center(item: usize, lands: &[Land], vias: &[Via], island_lands: &[usize], island_vias: &[usize]) -> Point {
    if let Some(&li) = island_lands.get(item)
        && let Some(land) = lands.get(li)
    {
        return land.center;
    }
    if let Some(vi_local) = item.checked_sub(island_lands.len())
        && let Some(&vi) = island_vias.get(vi_local)
        && let Some(via) = vias.get(vi)
    {
        return via.at;
    }
    Point { x_nm: 0, y_nm: 0 }
}

/// A board point as floating-point nanometres.
fn as_f64(p: Point) -> (f64, f64) {
    (p.x_nm as f64, p.y_nm as f64)
}

/// The positions along `a` and `b` where their centerlines cross: one for two straight tracks,
/// up to two with a circular one. Strands whose copper meets without their centerlines crossing
/// give one pair at their closest approach.
pub(super) fn crossings(a: &Strand<'_>, b: &Strand<'_>) -> Vec<(f64, f64)> {
    let at = |point: (f64, f64)| (a.project(point), b.project(point));
    let (points, nearest) = match (a, b) {
        (Strand::Straight(a), Strand::Straight(b)) => return vec![crossing_params(a, b)],
        (Strand::Straight(track), Strand::Circular(_, arc)) | (Strand::Circular(_, arc), Strand::Straight(track)) => {
            let (start, end, (cx, cy)) = (as_f64(track.start), as_f64(track.end), arc.center());
            let (dx, dy) = (end.0 - start.0, end.1 - start.1);
            let length2 = (dx * dx + dy * dy).max(1.);
            // The foot of the circle's center on the line, then half the chord to either side.
            let foot = ((cx - start.0) * dx + (cy - start.1) * dy) / length2;
            let distance2 = (start.0 + foot * dx - cx).powi(2) + (start.1 + foot * dy - cy).powi(2);
            let half = ((arc.radius().powi(2) - distance2).max(0.) / length2).sqrt();
            let on = |s: f64| (start.0 + s * dx, start.1 + s * dy);
            let crosses = distance2 <= arc.radius().powi(2);
            ([foot - half, foot + half].into_iter().filter(|s| crosses && (0. ..=1.).contains(s)).map(on).collect::<Vec<_>>(), on(foot.clamp(0., 1.)))
        }
        (Strand::Circular(_, a), Strand::Circular(_, b)) => {
            let ((ax, ay), (bx, by)) = (a.center(), b.center());
            let (dx, dy) = (bx - ax, by - ay);
            let distance = dx.hypot(dy).max(1.);
            let along = (distance * distance + a.radius().powi(2) - b.radius().powi(2)) / (2. * distance);
            let half2 = a.radius().powi(2) - along * along;
            let half = half2.max(0.).sqrt();
            let on = |along: f64, side: f64| (ax + (along * dx - side * dy) / distance, ay + (along * dy + side * dx) / distance);
            (if half2 >= 0. { vec![on(along, half), on(along, -half)] } else { Vec::new() }, on(a.radius(), 0.))
        }
    };
    let on_sweep = |strand: &Strand<'_>, (x, y): (f64, f64)| match strand {
        Strand::Straight(_) => true,
        Strand::Circular(_, arc) => arc.contains_angle((y - arc.center().1).atan2(x - arc.center().0)),
    };
    let crossed: Vec<_> = points.into_iter().filter(|point| on_sweep(a, *point) && on_sweep(b, *point)).map(at).collect();
    if crossed.is_empty() { vec![at(nearest)] } else { crossed }
}

/// Normalized intersection parameters `(s_a, s_b)` for two crossing track segments.
fn crossing_params(a: &Track, b: &Track) -> (f64, f64) {
    let ax = (a.end.x_nm - a.start.x_nm) as f64;
    let ay = (a.end.y_nm - a.start.y_nm) as f64;
    let bx = (b.end.x_nm - b.start.x_nm) as f64;
    let by = (b.end.y_nm - b.start.y_nm) as f64;
    let denom = ax * by - ay * bx;
    if denom.abs() > 1e-9 {
        let rx = (b.start.x_nm - a.start.x_nm) as f64;
        let ry = (b.start.y_nm - a.start.y_nm) as f64;
        let s = ((rx * by - ry * bx) / denom).clamp(0., 1.);
        let t = ((rx * ay - ry * ax) / denom).clamp(0., 1.);
        return (s, t);
    }
    (0.5, 0.5)
}

/// Point along `track`'s centerline at normalized parameter `s` in `[0, 1]`, rounded to nanometres.
fn point_on_track(track: &Track, s: f64) -> Point {
    let s = s.clamp(0., 1.);
    let dx = (track.end.x_nm - track.start.x_nm) as f64;
    let dy = (track.end.y_nm - track.start.y_nm) as f64;
    Point { x_nm: track.start.x_nm + (s * dx).round() as i64, y_nm: track.start.y_nm + (s * dy).round() as i64 }
}

/// Rounded Euclidean segment length in nanometers for deterministic chain comparison.
fn segment_length_nm(start: Point, end: Point) -> u128 {
    let dx = (end.x_nm - start.x_nm) as f64;
    let dy = (end.y_nm - start.y_nm) as f64;
    dx.hypot(dy).round() as u128
}

/// Mark every old track whose pre-route sub-edges were all bridges before any added track or
/// added via existed: any old track touching a multi-edge biconnected block (or forming a
/// pre-existing self-loop) belonged to a pre-existing ring and is never removed.
async fn old_track_bridge_flags_async(n_tracks: usize, track_port_base: usize, track_is_added: &[bool], old_graph: &mut ContactGraph) -> Vec<bool> {
    let mut root_to_vert: BTreeMap<usize, usize> = BTreeMap::new();
    let mut old_verts = 0usize;
    let mut old_vert_of = |port: usize, uf: &mut UnionFind| -> usize {
        let root = uf.find(port);
        if let Some(&v) = root_to_vert.get(&root) {
            return v;
        }
        let v = old_verts;
        old_verts += 1;
        root_to_vert.insert(root, v);
        v
    };

    let mut old_edges: Vec<(usize, usize, usize)> = Vec::new();
    let mut flags = vec![false; n_tracks];
    let mut steps = 0usize;

    for (local_ti, &is_added) in track_is_added.iter().enumerate() {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if is_added {
            continue;
        }
        let vs = old_vert_of(track_port_base + 2 * local_ti, &mut old_graph.uf);
        let ve = old_vert_of(track_port_base + 2 * local_ti + 1, &mut old_graph.uf);
        let mut seq = vec![vs];
        if let Some(slot) = old_graph.interior.get_mut(local_ti) {
            sort_interior_async(slot, &mut steps).await;
            for &(_, port) in slot.iter() {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let vm = old_vert_of(port, &mut old_graph.uf);
                if seq.last().copied() != Some(vm) {
                    seq.push(vm);
                }
            }
        }
        if seq.last().copied() != Some(ve) {
            seq.push(ve);
        }
        let mut emitted = 0usize;
        for pair in seq.windows(2) {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let [u, v] = *pair {
                old_edges.push((u, v, local_ti));
                emitted += 1;
            }
        }
        if emitted > 0
            && let Some(slot) = flags.get_mut(local_ti)
        {
            *slot = true;
        }
    }

    let mut old_adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); old_verts];
    for (ei, &(u, v, _)) in old_edges.iter().enumerate() {
        if ei > 0 && ei.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if let Some(list) = old_adj.get_mut(u) {
            list.push((ei, v));
        }
        if let Some(list) = old_adj.get_mut(v) {
            list.push((ei, u));
        }
    }

    let mut block_steps = 0usize;
    for block in biconnected_blocks_async(old_verts, &old_adj).await {
        block_steps = block_steps.saturating_add(1);
        if block_steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if block.len() > 1 {
            for ei in block {
                block_steps = block_steps.saturating_add(1);
                if block_steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if let Some(&(_, _, local_ti)) = old_edges.get(ei)
                    && let Some(slot) = flags.get_mut(local_ti)
                {
                    *slot = false;
                }
            }
        }
    }
    flags
}

/// Iterative Tarjan's biconnected components over `adj`, handling parallel edges via
/// `parent_edge` tracking and yielding cooperatively across DFS steps.
async fn biconnected_blocks_async(n_verts: usize, adj: &[Vec<(usize, usize)>]) -> Vec<Vec<usize>> {
    let mut disc: Vec<usize> = vec![0; n_verts];
    let mut low: Vec<usize> = vec![0; n_verts];
    let mut timer = 0usize;
    let mut edge_stack: Vec<usize> = Vec::new();
    let mut blocks: Vec<Vec<usize>> = Vec::new();
    let mut steps = 0usize;

    struct Frame {
        u: usize,
        parent_edge: Option<usize>,
        next_idx: usize,
    }

    for start in 0..n_verts {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if disc.get(start).copied().unwrap_or(1) != 0 || adj.get(start).is_none_or(Vec::is_empty) {
            continue;
        }
        timer += 1;
        if let Some(d) = disc.get_mut(start) {
            *d = timer;
        }
        if let Some(l) = low.get_mut(start) {
            *l = timer;
        }
        let mut stack = vec![Frame { u: start, parent_edge: None, next_idx: 0 }];

        while let Some(frame) = stack.last_mut() {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let u = frame.u;
            let parent_edge = frame.parent_edge;
            let next_neighbor = adj.get(u).and_then(|list| list.get(frame.next_idx)).copied();
            if let Some((ei, v)) = next_neighbor {
                frame.next_idx += 1;
                if Some(ei) == parent_edge {
                    continue;
                }
                let dv = disc.get(v).copied().unwrap_or(0);
                let du = disc.get(u).copied().unwrap_or(0);
                if dv == 0 {
                    edge_stack.push(ei);
                    timer += 1;
                    if let Some(d) = disc.get_mut(v) {
                        *d = timer;
                    }
                    if let Some(l) = low.get_mut(v) {
                        *l = timer;
                    }
                    stack.push(Frame { u: v, parent_edge: Some(ei), next_idx: 0 });
                } else if dv < du {
                    // Back-edge to an ancestor (or parallel edge to parent).
                    edge_stack.push(ei);
                    if let Some(lu) = low.get_mut(u)
                        && dv < *lu
                    {
                        *lu = dv;
                    }
                }
            } else {
                let finished = stack.pop();
                if let (Some(child), Some(parent_u)) = (finished, stack.last().map(|p| p.u)) {
                    let child_low = low.get(child.u).copied().unwrap_or(usize::MAX);
                    let parent_disc = disc.get(parent_u).copied().unwrap_or(0);
                    if let Some(pl) = low.get_mut(parent_u)
                        && child_low < *pl
                    {
                        *pl = child_low;
                    }
                    if child_low >= parent_disc
                        && let Some(pe) = child.parent_edge
                    {
                        let mut block = Vec::new();
                        while let Some(e) = edge_stack.pop() {
                            steps = steps.saturating_add(1);
                            if steps.is_multiple_of(WORK_CHUNK) {
                                yield_unit().await;
                            }
                            block.push(e);
                            if e == pe {
                                break;
                            }
                        }
                        if !block.is_empty() {
                            blocks.push(block);
                        }
                    }
                }
            }
        }
    }

    blocks
}

/// Poll only the indexed lookup: neither building the index nor preparing the edit can
/// contribute a yield. Count both tree visits and exact checks against the shared budget.
#[test]
fn indexed_split_tail_walk_yields_at_work_chunk_boundaries() {
    // Every tail passes all four projection tests, but its end is just over two radii
    // from the via center. The walk must exhaust the index rather than stop on contact.
    let tail = PadContour::capsule(Point { x_nm: -200_000, y_nm: 0 }, Point { x_nm: 0, y_nm: 0 }, 50_000.);
    let via = round_end(Point { x_nm: 95_000, y_nm: 40_000 }, 50_000.);
    let tails = vec![tail; 2 * WORK_CHUNK];
    let bounds = vec![tails[0].bounds(); tails.len()];
    let layers = vec![Uuid::nil(); tails.len()];
    let index = PairIndex::new(tails.iter());
    let mut search = Search::default();
    // Count work independently, including tree visits. Start one step short of a yield
    // so skipping the first branch suspension cannot hide behind later candidate checks.
    let target = PairBounds::from_contour(&via);
    let mut steps = WORK_CHUNK - 1;
    let mut expected_steps = steps;
    index.begin(&mut search, 0.);
    while !matches!(index.next_for(target, &mut search), Hit::Done) {
        expected_steps += 1;
    }
    let mut narrow_checks = 0;
    {
        let mut walk = std::pin::pin!(external_touches_any_tail_async(
            None,
            via.bounds(),
            ExternalContour::Ready(&via),
            &tails,
            &bounds,
            &layers,
            Some(&index),
            &mut search,
            &mut narrow_checks,
            &mut steps,
        ));
        let mut context = Context::from_waker(Waker::noop());
        for chunk in 1..=expected_steps / WORK_CHUNK {
            assert!(walk.as_mut().poll(&mut context).is_pending(), "missing yield for chunk {chunk}");
        }
        assert_eq!(walk.as_mut().poll(&mut context), Poll::Ready(false));
    }
    assert_eq!(steps, expected_steps);
    assert_eq!(narrow_checks, tails.len());
}
