//! Loop removal after re-route.
//!
//! When a new route (`pcb.add_tracks` with `remove_loops: true`) closes a cycle with
//! existing copper on the same island, redundant old chains in that cycle are removed in
//! the same undo step while keeping pad connectivity and copper outside the cycle intact.
//!
//! Old paths wider than the new route, containing locked copper, or containing an
//! internal via with an explicit net assignment or a test-point mark are kept and
//! reported in the result.
use super::*;
use crate::board::work::yield_unit;
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, btree_map::Entry},
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Waker},
};

/// Work items processed between cooperative yields during budgeted loop removal.
const WORK_CHUNK: usize = 64;

/// Result of loop removal for one `pcb.add_tracks` edit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoopRemovalReport {
    /// Track segments added by this route, in UUID order.
    pub added_tracks: Vec<Uuid>,
    /// Vias added by this route, in UUID order.
    pub added_vias: Vec<Uuid>,
    /// Redundant old track segments removed, in UUID order.
    pub removed_tracks: Vec<Uuid>,
    /// Redundant old vias removed along with their loops, in UUID order.
    pub removed_vias: Vec<Uuid>,
    /// Old loop track segments kept because the new route is narrower, in UUID order.
    pub kept_narrower: Vec<Uuid>,
    /// Old loop copper kept by locks or authored via assignments or test-point marks, in UUID order.
    pub kept_locked: Vec<Uuid>,
}

impl LoopRemovalReport {
    /// Whether any old track or via was removed.
    pub fn changed(&self) -> bool {
        !self.removed_tracks.is_empty() || !self.removed_vias.is_empty()
    }

    /// JSON diff returned to command and MCP callers.
    pub fn report(&self, board: Uuid, dry_run: bool) -> Value {
        json!({
            "board": board,
            "added_tracks": self.added_tracks,
            "added_vias": self.added_vias,
            "removed_tracks": self.removed_tracks,
            "removed_vias": self.removed_vias,
            "kept_narrower": self.kept_narrower,
            "kept_locked": self.kept_locked,
            "changed": self.changed(),
            "dry_run": dry_run,
        })
    }
}

/// Own candidate inputs while native or browser work queues advance loop removal in
/// bounded units. Dropping the planner cancels all remaining work without mutating state.
pub(super) struct Planner {
    work: Pin<Box<dyn Future<Output = (Arc<Project>, LoopRemovalReport)> + Send>>,
    completed: usize,
}

impl Planner {
    /// Capture owned candidate state; the first planning unit runs when polled.
    pub(super) fn new(candidate: Arc<Project>, lands: Arc<Vec<Land>>, members: Vec<Vec<usize>>, added: BTreeSet<Uuid>) -> Self {
        Self { work: Box::pin(async move { remove_redundant_loops_async(candidate, lands, members, added).await }), completed: 0 }
    }

    /// Consume at most `budget` units, retaining loop-removal state between polls.
    pub(super) fn step(&mut self, budget: usize) -> Option<(Arc<Project>, LoopRemovalReport)> {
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

/// Remove redundant old loop copper replaced by the newly added route on the affected
/// island(s), yielding cooperatively so `CopperEditJob::step` stays bounded and cancellable.
async fn remove_redundant_loops_async(
    candidate: Arc<Project>,
    lands: Arc<Vec<Land>>,
    members: Vec<Vec<usize>>,
    added: BTreeSet<Uuid>,
) -> (Arc<Project>, LoopRemovalReport) {
    let added_tracks: BTreeSet<Uuid> = candidate.board.tracks.iter().filter(|t| added.contains(&t.id)).map(|t| t.id).collect();
    let added_vias: BTreeSet<Uuid> = candidate.board.vias.iter().filter(|v| added.contains(&v.id)).map(|v| v.id).collect();
    let mut report = LoopRemovalReport {
        added_tracks: added_tracks.iter().copied().collect(),
        added_vias: added_vias.iter().copied().collect(),
        ..LoopRemovalReport::default()
    };
    if added_tracks.is_empty() {
        return (candidate, report);
    }
    let new_width_nm = candidate.board.tracks.iter().find(|t| added_tracks.contains(&t.id)).map_or(0, |t| t.width_nm);
    yield_unit().await;

    let n_lands = lands.len();
    let n_tracks = candidate.board.tracks.len();
    let mut removed_tracks = BTreeSet::new();
    let mut removed_vias = BTreeSet::new();
    let mut kept_narrower = BTreeSet::new();
    let mut kept_locked = BTreeSet::new();

    for island in &members {
        let mut island_lands = Vec::new();
        let mut island_tracks = Vec::new();
        let mut island_vias = Vec::new();
        let mut has_added = false;
        let mut has_old_track = false;

        for (step, &node) in island.iter().enumerate() {
            if step > 0 && step % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            if node < n_lands {
                island_lands.push(node);
            } else if let Some(ti) = node.checked_sub(n_lands) {
                if let Some(track) = candidate.board.tracks.get(ti) {
                    island_tracks.push(ti);
                    if added_tracks.contains(&track.id) {
                        has_added = true;
                    } else {
                        has_old_track = true;
                    }
                } else if let Some(vi) = ti.checked_sub(n_tracks)
                    && let Some(via) = candidate.board.vias.get(vi)
                {
                    island_vias.push(vi);
                    if added_vias.contains(&via.id) {
                        has_added = true;
                    }
                }
            }
        }

        if !has_added || !has_old_track {
            continue;
        }

        let ctx = IslandContext {
            lands: &lands,
            tracks: &candidate.board.tracks,
            vias: &candidate.board.vias,
            island_lands: &island_lands,
            island_tracks: &island_tracks,
            island_vias: &island_vias,
            added_tracks: &added_tracks,
            added_vias: &added_vias,
            new_width_nm,
        };
        let outcome = ctx.solve_async().await;
        removed_tracks.extend(outcome.removed_tracks);
        removed_vias.extend(outcome.removed_vias);
        kept_narrower.extend(outcome.kept_narrower);
        kept_locked.extend(outcome.kept_locked);
    }

    let mut project = Arc::unwrap_or_clone(candidate);
    if !removed_tracks.is_empty() || !removed_vias.is_empty() {
        let board = Arc::make_mut(&mut project.board);
        if !removed_tracks.is_empty() {
            board.tracks.retain(|track| !removed_tracks.contains(&track.id));
        }
        if !removed_vias.is_empty() {
            board.vias.retain(|via| !removed_vias.contains(&via.id));
        }
    }

    report.removed_tracks = removed_tracks.into_iter().collect();
    report.removed_vias = removed_vias.into_iter().collect();
    report.kept_narrower = kept_narrower.into_iter().collect();
    report.kept_locked = kept_locked.into_iter().collect();
    (Arc::new(project), report)
}

/// Per-island loop removal result before applying deletions to the board.
#[derive(Default)]
struct IslandOutcome {
    removed_tracks: BTreeSet<Uuid>,
    removed_vias: BTreeSet<Uuid>,
    kept_narrower: BTreeSet<Uuid>,
    kept_locked: BTreeSet<Uuid>,
}

/// One topological junction vertex after merging touching ports.
#[derive(Default)]
struct Vertex {
    has_pad: bool,
    has_added: bool,
    old_vias: Vec<usize>,
}

/// One topological edge belonging to a track segment (or a sub-segment between interior touches).
struct Edge {
    u: usize,
    v: usize,
    track_local: usize,
    is_added: bool,
}

/// One edge in the compressed block graph: either an `is_added` edge or a maximal chain of
/// old edges between junction vertices.
struct CompEdge {
    u: usize,
    v: usize,
    is_added: bool,
    removed: bool,
    in_tree: bool,
    /// Map from local track index to the count of sub-edges of that track in this chain.
    track_counts: BTreeMap<usize, usize>,
    /// Number of tracks in `track_counts` missing at least one sub-edge (`count != sub_edge_count`).
    incomplete_tracks: usize,
    via_locals: BTreeSet<usize>,
    max_width_nm: i64,
    length_nm: u128,
    min_id: Uuid,
    locked_ids: Vec<Uuid>,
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
            in_tree: false,
            track_counts: BTreeMap::new(),
            incomplete_tracks: 0,
            via_locals: BTreeSet::new(),
            max_width_nm: 0,
            length_nm: 0,
            min_id: Uuid::from_u128(u128::MAX),
            locked_ids: Vec::new(),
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
    fn new(len: usize) -> Self {
        Self { parent: (0..len).collect() }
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

/// Borrowed board data and island membership for one loop-removal solve.
struct IslandContext<'a> {
    lands: &'a [Land],
    tracks: &'a [Track],
    vias: &'a [Via],
    island_lands: &'a [usize],
    island_tracks: &'a [usize],
    island_vias: &'a [usize],
    added_tracks: &'a BTreeSet<Uuid>,
    added_vias: &'a BTreeSet<Uuid>,
    new_width_nm: i64,
}

impl IslandContext<'_> {
    /// Build the topological graph for one island and remove eligible redundant old chains
    /// inside each `added`-containing biconnected block.
    async fn solve_async(&self) -> IslandOutcome {
        let lands = self.lands;
        let tracks = self.tracks;
        let vias = self.vias;
        let island_lands = self.island_lands;
        let island_tracks = self.island_tracks;
        let island_vias = self.island_vias;
        let added_tracks = self.added_tracks;
        let added_vias = self.added_vias;
        let n_pads = island_lands.len();
        let n_vias = island_vias.len();
        let n_tracks = island_tracks.len();
        let n_items = n_pads + n_vias + n_tracks;

        let mut contours = Vec::with_capacity(n_items);
        let mut bounds = Vec::with_capacity(n_items);
        let mut layers: Vec<Option<Vec<Uuid>>> = Vec::with_capacity(n_items);

        for (step, &li) in island_lands.iter().enumerate() {
            if step > 0 && step % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            if let Some(land) = lands.get(li) {
                let contour = land.contour();
                bounds.push(contour.bounds());
                contours.push(contour);
                layers.push(Some(land.layers.clone()));
            }
        }
        for (step, &vi) in island_vias.iter().enumerate() {
            if step > 0 && step % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            if let Some(via) = vias.get(vi) {
                let contour = PadContour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.);
                bounds.push(contour.bounds());
                contours.push(contour);
                layers.push(None);
            }
        }
        let mut start_caps = Vec::with_capacity(n_tracks);
        let mut end_caps = Vec::with_capacity(n_tracks);
        for (step, &ti) in island_tracks.iter().enumerate() {
            if step > 0 && step % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            if let Some(track) = tracks.get(ti) {
                let radius = track.width_nm as f64 / 2.;
                let contour = PadContour::capsule(track.start, track.end, radius);
                bounds.push(contour.bounds());
                contours.push(contour);
                layers.push(Some(vec![track.layer]));
                start_caps.push(PadContour::capsule(track.start, track.start, radius));
                end_caps.push(PadContour::capsule(track.end, track.end, radius));
            }
        }

        // Ports: [0..n_pads) pads, [n_pads..n_pads+n_vias) vias, then 2 ports per track (start, end).
        let track_port_base = n_pads + n_vias;
        let mut uf = UnionFind::new(track_port_base + 2 * n_tracks);
        let mut interior: Vec<Vec<(f64, usize)>> = vec![Vec::new(); n_tracks];

        // Separate copper groups of one per-layer padstack share one plated barrel,
        // matching `IslandBuilder::join_plated_lands`.
        let mut pad_key_port: BTreeMap<&(String, String), usize> = BTreeMap::new();
        for (local_pi, &li) in island_lands.iter().enumerate() {
            if local_pi > 0 && local_pi % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            if let Some(land) = lands.get(li) {
                if let Some(&first_port) = pad_key_port.get(&land.key) {
                    uf.union(first_port, local_pi);
                } else {
                    pad_key_port.insert(&land.key, local_pi);
                }
            }
        }

        let pairs = collect_contact_pairs_async(&contours, &bounds, &layers).await;
        for (step, (i, j)) in pairs.into_iter().enumerate() {
            if step > 0 && step % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            // Ensure i < j (already true from collect_contact_pairs_async).
            let is_track_i = i >= track_port_base;
            let is_track_j = j >= track_port_base;
            match (is_track_i, is_track_j) {
                (false, false) => {
                    // Pad-Pad, Pad-Via, Via-Via.
                    uf.union(i, j);
                }
                (false, true) => {
                    // Point-like item i (Pad or Via) touching Track t.
                    let t = j - track_port_base;
                    let (Some(c_item), Some(sc), Some(ec)) = (contours.get(i), start_caps.get(t), end_caps.get(t)) else {
                        continue;
                    };
                    let hit_s = c_item.touches(sc);
                    let hit_e = c_item.touches(ec);
                    if hit_s {
                        uf.union(i, track_port_base + 2 * t);
                    }
                    if hit_e {
                        uf.union(i, track_port_base + 2 * t + 1);
                    }
                    if !hit_s
                        && !hit_e
                        && let Some(track) = island_tracks.get(t).and_then(|&ti| tracks.get(ti))
                        && let Some(slot) = interior.get_mut(t)
                    {
                        let center = item_center(i, lands, vias, island_lands, island_vias);
                        slot.push((project_s(track, center), i));
                    }
                }
                (true, true) => {
                    // Track t1 touching Track t2.
                    let t1 = i - track_port_base;
                    let t2 = j - track_port_base;
                    let (Some(sc1), Some(ec1), Some(sc2), Some(ec2), Some(c1), Some(c2)) =
                        (start_caps.get(t1), end_caps.get(t1), start_caps.get(t2), end_caps.get(t2), contours.get(i), contours.get(j))
                    else {
                        continue;
                    };
                    let p1s = track_port_base + 2 * t1;
                    let p1e = p1s + 1;
                    let p2s = track_port_base + 2 * t2;
                    let p2e = p2s + 1;
                    let mut end_contact = false;
                    if sc1.touches(sc2) {
                        uf.union(p1s, p2s);
                        end_contact = true;
                    }
                    if sc1.touches(ec2) {
                        uf.union(p1s, p2e);
                        end_contact = true;
                    }
                    if ec1.touches(sc2) {
                        uf.union(p1e, p2s);
                        end_contact = true;
                    }
                    if ec1.touches(ec2) {
                        uf.union(p1e, p2e);
                        end_contact = true;
                    }
                    if !end_contact {
                        let (Some(tr1), Some(tr2)) =
                            (island_tracks.get(t1).and_then(|&ti| tracks.get(ti)), island_tracks.get(t2).and_then(|&ti| tracks.get(ti)))
                        else {
                            continue;
                        };
                        let mut tip_on_interior = false;
                        if sc1.touches(c2) {
                            if let Some(slot) = interior.get_mut(t2) {
                                slot.push((project_s(tr2, tr1.start), p1s));
                            }
                            tip_on_interior = true;
                        }
                        if ec1.touches(c2) {
                            if let Some(slot) = interior.get_mut(t2) {
                                slot.push((project_s(tr2, tr1.end), p1e));
                            }
                            tip_on_interior = true;
                        }
                        if sc2.touches(c1) {
                            if let Some(slot) = interior.get_mut(t1) {
                                slot.push((project_s(tr1, tr2.start), p2s));
                            }
                            tip_on_interior = true;
                        }
                        if ec2.touches(c1) {
                            if let Some(slot) = interior.get_mut(t1) {
                                slot.push((project_s(tr1, tr2.end), p2e));
                            }
                            tip_on_interior = true;
                        }
                        if !tip_on_interior {
                            let cross_port = uf.alloc();
                            let (s1, s2) = crossing_params(tr1, tr2);
                            if let Some(slot) = interior.get_mut(t1) {
                                slot.push((s1, cross_port));
                            }
                            if let Some(slot) = interior.get_mut(t2) {
                                slot.push((s2, cross_port));
                            }
                        }
                    }
                }
                (true, false) => {}
            }
        }

        // Assign compact vertex IDs to each port root.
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
            if p > 0 && p % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            let v = vert_of(p, &mut uf, &mut verts);
            if let Some(vert) = verts.get_mut(v) {
                vert.has_pad = true;
            }
        }
        for (local_vi, &vi) in island_vias.iter().enumerate() {
            if local_vi > 0 && local_vi % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            let v = vert_of(n_pads + local_vi, &mut uf, &mut verts);
            if let (Some(vert), Some(via)) = (verts.get_mut(v), vias.get(vi)) {
                if added_vias.contains(&via.id) {
                    vert.has_added = true;
                } else {
                    vert.old_vias.push(local_vi);
                }
            }
        }
        for (local_ti, &ti) in island_tracks.iter().enumerate() {
            if local_ti > 0 && local_ti % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            let is_added = tracks.get(ti).is_some_and(|t| added_tracks.contains(&t.id));
            let vs = vert_of(track_port_base + 2 * local_ti, &mut uf, &mut verts);
            let ve = vert_of(track_port_base + 2 * local_ti + 1, &mut uf, &mut verts);
            if is_added {
                if let Some(vert) = verts.get_mut(vs) {
                    vert.has_added = true;
                }
                if let Some(vert) = verts.get_mut(ve) {
                    vert.has_added = true;
                }
            }
        }

        // Build edges (splitting a track logically if interior contacts exist).
        let mut edges: Vec<Edge> = Vec::new();
        let mut sub_edge_count: Vec<usize> = vec![0; n_tracks];
        for (local_ti, &ti) in island_tracks.iter().enumerate() {
            if local_ti > 0 && local_ti % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            let is_added = tracks.get(ti).is_some_and(|t| added_tracks.contains(&t.id));
            let vs = vert_of(track_port_base + 2 * local_ti, &mut uf, &mut verts);
            let ve = vert_of(track_port_base + 2 * local_ti + 1, &mut uf, &mut verts);
            let mut seq = vec![vs];
            if let Some(slot) = interior.get_mut(local_ti) {
                slot.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                for &(_, port) in slot.iter() {
                    let vm = vert_of(port, &mut uf, &mut verts);
                    if is_added && let Some(vert) = verts.get_mut(vm) {
                        vert.has_added = true;
                    }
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
                if let [u, v] = *pair {
                    edges.push(Edge { u, v, track_local: local_ti, is_added });
                    emitted += 1;
                }
            }
            if let Some(count) = sub_edge_count.get_mut(local_ti) {
                *count = emitted;
            }
        }

        let mut outcome = IslandOutcome::default();

        // Connectivity before this route: an old edge that already belonged to a multi-edge
        // biconnected block was part of a pre-existing ring, not copper the new route replaced,
        // so it is never removed. Computing bridge flags once avoids per-chain BFS traversals.
        let is_old_bridge = old_bridge_flags_async(verts.len(), &edges).await;

        // Build the full-island adjacency and run biconnected blocks ONCE on the full island.
        // Non-`added` blocks can never enter an `added`-containing block after removals, and
        // distinct `added`-containing blocks are edge-disjoint and independent.
        let mut adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); verts.len()];
        for (ei, edge) in edges.iter().enumerate() {
            if ei > 0 && ei % WORK_CHUNK == 0 {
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

        for block in blocks {
            if !block.iter().any(|&ei| edges.get(ei).is_some_and(|e| e.is_added)) {
                continue;
            }
            self.solve_block_async(&block, &verts, &edges, &adj, &sub_edge_count, &is_old_bridge, &mut outcome).await;
        }

        outcome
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
        is_old_bridge: &[bool],
        outcome: &mut IslandOutcome,
    ) {
        let mut block_deg: BTreeMap<usize, usize> = BTreeMap::new();
        let mut block_set: BTreeSet<usize> = BTreeSet::new();
        for (step, &ei) in block.iter().enumerate() {
            if step > 0 && step % WORK_CHUNK == 0 {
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
            outside || verts.get(v).is_some_and(|vert| vert.has_pad || vert.has_added)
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
            if step > 0 && step % WORK_CHUNK == 0 {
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
                    in_tree: false,
                    track_counts: BTreeMap::new(),
                    incomplete_tracks: 0,
                    via_locals: BTreeSet::new(),
                    max_width_nm: 0,
                    length_nm: 0,
                    min_id: Uuid::from_u128(u128::MAX),
                    locked_ids: Vec::new(),
                    atomic: false,
                    all_old_bridges: false,
                    eligible: false,
                });
                continue;
            }

            let mut chain_edges = vec![start_ei];
            visited.insert(start_ei);
            let mut internal_verts = Vec::new();

            let mut walk = |mut cur_v: usize, mut prev_ei: usize| -> usize {
                while is_internal_orig(cur_v) {
                    let Some(neighbors) = adj.get(cur_v) else { break };
                    let next = neighbors.iter().copied().find(|&(ei, _)| ei != prev_ei);
                    let Some((next_ei, next_v)) = next else { break };
                    if !block_set.contains(&next_ei) || visited.contains(&next_ei) || edges.get(next_ei).is_none_or(|e| e.is_added) {
                        break;
                    }
                    internal_verts.push(cur_v);
                    visited.insert(next_ei);
                    chain_edges.push(next_ei);
                    prev_ei = next_ei;
                    cur_v = next_v;
                }
                cur_v
            };

            let end_u = walk(start_edge.u, start_ei);
            let end_v = walk(start_edge.v, start_ei);
            drop(walk);
            let u = cv_of(end_u, &mut orig_to_cv, &mut orig_v, &mut cv_pinned);
            let v = cv_of(end_v, &mut orig_to_cv, &mut orig_v, &mut cv_pinned);
            comp_edges.push(self.build_comp_edge_async(u, v, &chain_edges, &internal_verts, verts, edges, sub_edge_count, is_old_bridge).await);
        }

        let n_cv = orig_v.len();
        let mut cv_to_local = vec![usize::MAX; n_cv];
        loop {
            yield_unit().await;

            // Compact tombstoned chains before rebuilding adjacency so `comp_edges` never grows
            // across passes.
            comp_edges.retain(|ce| !ce.removed);

            // Build adjacency over remaining edges in the compressed graph.
            let mut cadj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n_cv];
            for (ci, ce) in comp_edges.iter().enumerate() {
                if ci > 0 && ci % WORK_CHUNK == 0 {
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
                if cv > 0 && cv % WORK_CHUNK == 0 {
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
                self.merge_deg2_comp_edges(&mut comp_edges, &cadj, &cv_pinned, &orig_v, verts, sub_edge_count).await;
                comp_edges.retain(|ce| !ce.removed);
                cadj.iter_mut().for_each(Vec::clear);
                for (ci, ce) in comp_edges.iter().enumerate() {
                    if ci > 0 && ci % WORK_CHUNK == 0 {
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
                cblock_steps += 1;
                if cblock_steps % WORK_CHUNK == 0 {
                    yield_unit().await;
                }
                if !cblock.iter().any(|&ci| comp_edges.get(ci).is_some_and(|e| e.is_added)) {
                    continue;
                }
                for &ci in &cblock {
                    cblock_steps += 1;
                    if cblock_steps % WORK_CHUNK == 0 {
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
                if cv > 0 && cv % WORK_CHUNK == 0 {
                    yield_unit().await;
                }
                if cadj.get(cv).map_or(0, Vec::len) > kept_deg.get(cv).copied().unwrap_or(0)
                    && let Some(slot) = cv_pinned.get_mut(cv)
                {
                    *slot = true;
                }
            }
            for (ci, ce) in comp_edges.iter_mut().enumerate() {
                if ci > 0 && ci % WORK_CHUNK == 0 {
                    yield_unit().await;
                }
                if !in_added_block.get(ci).copied().unwrap_or(false) {
                    ce.removed = true;
                }
            }

            let mut any_removed = false;
            let mut blocked_locked: Vec<Uuid> = Vec::new();
            let mut blocked_narrower: Vec<Uuid> = Vec::new();

            for cblock in added_blocks {
                let mut local_verts: Vec<usize> = Vec::new();
                let mut local_deg: Vec<usize> = Vec::new();
                let mut local_adj: Vec<Vec<usize>> = Vec::new();

                for (step, &ci) in cblock.iter().enumerate() {
                    if step > 0 && step % WORK_CHUNK == 0 {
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
                    if l_idx > 0 && l_idx % WORK_CHUNK == 0 {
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
                let mut added_uf = UnionFind::new(local_n);
                let mut all_old_eligible = true;
                let mut has_old = false;
                for (step, &ci) in cblock.iter().enumerate() {
                    if step > 0 && step % WORK_CHUNK == 0 {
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
                    for (l_idx, &cv) in local_verts.iter().enumerate() {
                        if l_idx > 0 && l_idx % WORK_CHUNK == 0 {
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
                        } else if orig_v
                            .get(cv)
                            .and_then(|&ov| verts.get(ov))
                            .is_some_and(|vert| vert.old_vias.iter().any(|&lv| self.is_protected_via(lv)))
                        {
                            can_remove_all = false;
                            break;
                        }
                    }
                }

                if can_remove_all {
                    for (step, &ci) in cblock.iter().enumerate() {
                        if step > 0 && step % WORK_CHUNK == 0 {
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
                            self.record_removed_edge_async(ce, outcome).await;
                        }
                    }
                    for (l_idx, &cv) in local_verts.iter().enumerate() {
                        if l_idx > 0 && l_idx % WORK_CHUNK == 0 {
                            yield_unit().await;
                        }
                        if !local_pinned.get(l_idx).copied().unwrap_or(true)
                            && let Some(vert) = orig_v.get(cv).and_then(|&ov| verts.get(ov))
                        {
                            for &lv in &vert.old_vias {
                                if let Some(via) = self.island_vias.get(lv).and_then(|&vi| self.vias.get(vi)) {
                                    outcome.removed_vias.insert(via.id);
                                }
                            }
                        }
                    }
                    any_removed = true;
                    clear_local_map(&mut cv_to_local, &local_verts);
                    continue;
                }

                // General exact pass: seed a minimum spanning forest `T` with `added` and
                // non-eligible edges, then keep shortest eligible chains (Kruskal). Redundant
                // eligible chains are peeled longest-first with incremental small-to-large
                // contraction of unpinned degree-2 vertices so unpinned comb/tree spines peel
                // in O(|cblock| log |cblock|) without rescanning the block per rung.
                let mut keep_uf = UnionFind::new(local_n);
                let mut tree_deg = vec![0usize; local_n];
                let mut elig: Vec<usize> = Vec::new();

                for (step, &ci) in cblock.iter().enumerate() {
                    if step > 0 && step % WORK_CHUNK == 0 {
                        yield_unit().await;
                    }
                    let Some((u, v, is_added, eligible, atomic, all_old_bridges, max_width_nm)) = comp_edges.get_mut(ci).map(|ce| {
                        ce.in_tree = false;
                        (ce.u, ce.v, ce.is_added, ce.eligible, ce.atomic, ce.all_old_bridges, ce.max_width_nm)
                    }) else {
                        continue;
                    };
                    if is_added {
                        if let (Some(lu), Some(lv)) = (local_idx(&cv_to_local, u), local_idx(&cv_to_local, v))
                            && keep_uf.find(lu) != keep_uf.find(lv)
                        {
                            keep_uf.union(lu, lv);
                            if let Some(ce) = comp_edges.get_mut(ci) {
                                ce.in_tree = true;
                            }
                            if let Some(d) = tree_deg.get_mut(lu) {
                                *d += 1;
                            }
                            if let Some(d) = tree_deg.get_mut(lv) {
                                *d += 1;
                            }
                        }
                        continue;
                    }
                    if eligible {
                        elig.push(ci);
                        continue;
                    }
                    if let (Some(lu), Some(lv)) = (local_idx(&cv_to_local, u), local_idx(&cv_to_local, v))
                        && keep_uf.find(lu) != keep_uf.find(lv)
                    {
                        keep_uf.union(lu, lv);
                        if let Some(ce) = comp_edges.get_mut(ci) {
                            ce.in_tree = true;
                        }
                        if let Some(d) = tree_deg.get_mut(lu) {
                            *d += 1;
                        }
                        if let Some(d) = tree_deg.get_mut(lv) {
                            *d += 1;
                        }
                    }
                    if !atomic || u == v || !all_old_bridges {
                        continue;
                    }
                    if let Some(ce) = comp_edges.get(ci) {
                        if !ce.locked_ids.is_empty() {
                            blocked_locked.extend(ce.locked_ids.iter().copied());
                        } else if self.new_width_nm < max_width_nm {
                            for &lt in ce.track_counts.keys() {
                                if let Some(track) = self.island_tracks.get(lt).and_then(|&ti| self.tracks.get(ti)) {
                                    blocked_narrower.push(track.id);
                                }
                            }
                        }
                    }
                }

                if elig.is_empty() {
                    clear_local_map(&mut cv_to_local, &local_verts);
                    continue;
                }

                // Keep order: shortest `length_nm` first, largest `min_id` first on tie
                // (exact inverse of longest `length_nm`, smallest `min_id` removal order).
                elig.sort_by(|&a, &b| {
                    let ca = comp_edges.get(a);
                    let cb = comp_edges.get(b);
                    match (ca, cb) {
                        (Some(ca), Some(cb)) => ca.length_nm.cmp(&cb.length_nm).then_with(|| cb.min_id.cmp(&ca.min_id)),
                        _ => std::cmp::Ordering::Equal,
                    }
                });

                let mut non_tree_heap: BinaryHeap<RemoveKey> = BinaryHeap::new();
                let mut dirty_tree_heap: BinaryHeap<RemoveKey> = BinaryHeap::new();
                for (step, &ci) in elig.iter().enumerate() {
                    if step > 0 && step % WORK_CHUNK == 0 {
                        yield_unit().await;
                    }
                    let Some((u, v, key)) = comp_edges.get(ci).map(|ce| (ce.u, ce.v, RemoveKey::of(ci, ce))) else {
                        continue;
                    };
                    if let (Some(lu), Some(lv)) = (local_idx(&cv_to_local, u), local_idx(&cv_to_local, v))
                        && keep_uf.find(lu) != keep_uf.find(lv)
                    {
                        keep_uf.union(lu, lv);
                        if let Some(ce) = comp_edges.get_mut(ci) {
                            ce.in_tree = true;
                        }
                        if let Some(d) = tree_deg.get_mut(lu) {
                            *d += 1;
                        }
                        if let Some(d) = tree_deg.get_mut(lv) {
                            *d += 1;
                        }
                    } else {
                        non_tree_heap.push(key);
                    }
                }

                let mut peel_steps = 0usize;
                let mut need_recheck = false;
                while !need_recheck {
                    peel_steps += 1;
                    if peel_steps % WORK_CHUNK == 0 {
                        yield_unit().await;
                    }

                    let top_nt = loop {
                        match non_tree_heap.peek().copied() {
                            Some(key) if comp_edges.get(key.ci.0).is_some_and(|ce| !ce.removed && !ce.in_tree && ce.eligible) => {
                                break Some(key);
                            }
                            Some(_) => {
                                non_tree_heap.pop();
                            }
                            None => break None,
                        }
                    };
                    let top_dt = loop {
                        match dirty_tree_heap.peek().copied() {
                            Some(key) if comp_edges.get(key.ci.0).is_some_and(|ce| !ce.removed && ce.in_tree && ce.eligible) => {
                                break Some(key);
                            }
                            Some(_) => {
                                dirty_tree_heap.pop();
                            }
                            None => break None,
                        }
                    };

                    let remove_ci = match (top_nt, top_dt) {
                        (None, None) => break,
                        (Some(nt), None) => {
                            non_tree_heap.pop();
                            nt.ci.0
                        }
                        (Some(nt), Some(d)) if nt > d => {
                            non_tree_heap.pop();
                            nt.ci.0
                        }
                        (_, Some(dt)) => {
                            // A tree edge whose length grew after degree-2 contraction is at least
                            // as long as every non-tree edge. If either endpoint is a leaf of `T`,
                            // its incident non-tree edges are the exact fundamental cut of `d_ci`,
                            // so swapping in the globally lightest one preserves the exact MST;
                            // otherwise re-run Kruskal in the next outer pass.
                            dirty_tree_heap.pop();
                            let d_ci = dt.ci.0;
                            let Some((du, dv, d_keep)) = comp_edges.get(d_ci).map(|ce| (ce.u, ce.v, keep_key(ce))) else {
                                continue;
                            };
                            let (Some(lu), Some(lv)) = (local_idx(&cv_to_local, du), local_idx(&cv_to_local, dv)) else {
                                break;
                            };
                            let leaf_pair = if tree_deg.get(lu).copied() == Some(1) {
                                Some((lu, lv))
                            } else if tree_deg.get(lv).copied() == Some(1) {
                                Some((lv, lu))
                            } else {
                                None
                            };
                            let Some((leaf_l, other_l)) = leaf_pair else {
                                break;
                            };
                            match find_leaf_cut_replacement(leaf_l, d_ci, d_keep, &mut local_adj, &cv_to_local, &comp_edges) {
                                LeafCut::Swap(f_ci, f_other_l) => {
                                    if let Some(f) = comp_edges.get_mut(f_ci) {
                                        f.in_tree = true;
                                    }
                                    if let Some(d) = comp_edges.get_mut(d_ci) {
                                        d.in_tree = false;
                                    }
                                    if let Some(d) = tree_deg.get_mut(other_l) {
                                        *d = d.saturating_sub(1);
                                    }
                                    if let Some(d) = tree_deg.get_mut(f_other_l) {
                                        *d += 1;
                                    }
                                    d_ci
                                }
                                LeafCut::KeepInTree => continue,
                                LeafCut::Overflow => break,
                            }
                        }
                    };

                    let Some((u, v)) = comp_edges.get_mut(remove_ci).map(|ce| {
                        ce.removed = true;
                        (ce.u, ce.v)
                    }) else {
                        continue;
                    };
                    if let Some(ce) = comp_edges.get(remove_ci) {
                        self.record_removed_edge_async(ce, outcome).await;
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
                        let Some(lw) = local_idx(&cv_to_local, w_cv) else { continue };
                        if local_pinned.get(lw).copied().unwrap_or(true) || local_deg.get(lw).copied().unwrap_or(0) != 2 {
                            continue;
                        }
                        let Some((c1, c2)) = live_two_edges(lw, &mut local_adj, &comp_edges) else {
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
                        let (e1_in_tree, e2_in_tree) = (e1.in_tree, e2.in_tree);
                        let (e1_elig, e2_elig) = (e1.eligible, e2.eligible);

                        if x_cv == y_cv {
                            if let Some(ce) = comp_edges.get_mut(c1) {
                                ce.removed = true;
                            }
                            if let Some(ce) = comp_edges.get_mut(c2) {
                                ce.removed = true;
                            }
                            if let Some(d) = local_deg.get_mut(lw) {
                                *d = 0;
                            }
                            if let Some(d) = tree_deg.get_mut(lw) {
                                *d = 0;
                            }
                            if let Some(lx) = local_idx(&cv_to_local, x_cv) {
                                if let Some(d) = local_deg.get_mut(lx) {
                                    *d = d.saturating_sub(2);
                                }
                                let dec = usize::from(e1_in_tree) + usize::from(e2_in_tree);
                                if dec > 0
                                    && let Some(d) = tree_deg.get_mut(lx)
                                {
                                    *d = d.saturating_sub(dec);
                                }
                                if let Some(p) = local_pinned.get_mut(lx) {
                                    *p = true;
                                }
                            }
                            if let Some(p) = cv_pinned.get_mut(x_cv) {
                                *p = true;
                            }
                            if e1_in_tree && e2_in_tree {
                                need_recheck = true;
                                break;
                            }
                            continue;
                        }

                        let a = comp_edges.get_mut(c1).map_or_else(CompEdge::tombstone, |ce| std::mem::replace(ce, CompEdge::tombstone()));
                        let b = comp_edges.get_mut(c2).map_or_else(CompEdge::tombstone, |ce| std::mem::replace(ce, CompEdge::tombstone()));
                        let mid_ov = orig_v.get(w_cv).copied().unwrap_or(usize::MAX);
                        let mut merged = self.merge_two_comp_edges_async(a, b, x_cv, y_cv, mid_ov, verts, sub_edge_count).await;

                        let new_ci = comp_edges.len();
                        if let Some(d) = local_deg.get_mut(lw) {
                            *d = 0;
                        }
                        if let Some(d) = tree_deg.get_mut(lw) {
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

                        match (e1_in_tree, e2_in_tree) {
                            (true, false) | (false, true) => {
                                // `w` was a leaf of `T`; removing `w` and its tree edge keeps `T`
                                // an exact MST of `V \ {w}` with `merged` as a non-tree edge.
                                let tree_end_cv = if e1_in_tree { x_cv } else { y_cv };
                                if let Some(lt) = local_idx(&cv_to_local, tree_end_cv)
                                    && let Some(d) = tree_deg.get_mut(lt)
                                {
                                    *d = d.saturating_sub(1);
                                }
                                merged.in_tree = false;
                                let merged_elig = merged.eligible;
                                let merged_key = RemoveKey::of(new_ci, &merged);
                                comp_edges.push(merged);
                                if e1_elig && e2_elig && merged_elig {
                                    non_tree_heap.push(merged_key);
                                } else {
                                    need_recheck = true;
                                    break;
                                }
                            }
                            (true, true) => {
                                // Both incident edges were in `T`; `merged` replaces them in `T`.
                                merged.in_tree = true;
                                let merged_elig = merged.eligible;
                                let merged_key = RemoveKey::of(new_ci, &merged);
                                comp_edges.push(merged);
                                if merged_elig {
                                    dirty_tree_heap.push(merged_key);
                                }
                            }
                            (false, false) => {
                                merged.in_tree = false;
                                comp_edges.push(merged);
                                need_recheck = true;
                                break;
                            }
                        }
                    }
                }

                clear_local_map(&mut cv_to_local, &local_verts);
            }

            if !any_removed {
                outcome.kept_locked.extend(blocked_locked);
                outcome.kept_narrower.extend(blocked_narrower);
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
    ) {
        let mut internal_cv = vec![false; cadj.len()];
        for cv in 0..cadj.len() {
            if cv > 0 && cv % WORK_CHUNK == 0 {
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
            if start_ci > 0 && start_ci % WORK_CHUNK == 0 {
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

            let mut walk = |mut cur_cv: usize, mut prev_ci: usize| -> usize {
                while internal_cv.get(cur_cv).copied().unwrap_or(false) {
                    let Some(neighbors) = cadj.get(cur_cv) else { break };
                    let next = neighbors.iter().copied().find(|&(ci, _)| ci != prev_ci);
                    let Some((next_ci, next_cv)) = next else { break };
                    if visited.get(next_ci).copied().unwrap_or(true) || comp_edges.get(next_ci).is_none_or(|e| e.removed || e.is_added) {
                        break;
                    }
                    merged_internal_cvs.push(cur_cv);
                    if let Some(slot) = visited.get_mut(next_ci) {
                        *slot = true;
                    }
                    run.push(next_ci);
                    prev_ci = next_ci;
                    cur_cv = next_cv;
                }
                cur_cv
            };

            let end_u = walk(start_u, start_ci);
            let end_v = walk(start_v, start_ci);
            drop(walk);
            if run.len() <= 1 {
                continue;
            }

            let mut iter = run.into_iter();
            let Some(first_ci) = iter.next() else { continue };
            let mut acc = comp_edges.get_mut(first_ci).map_or_else(CompEdge::tombstone, |ce| std::mem::replace(ce, CompEdge::tombstone()));
            let mut cv_iter = merged_internal_cvs.into_iter();
            for next_ci in iter {
                let next_ce = comp_edges.get_mut(next_ci).map_or_else(CompEdge::tombstone, |ce| std::mem::replace(ce, CompEdge::tombstone()));
                let mid_ov = cv_iter.next().and_then(|cv| orig_v.get(cv).copied()).unwrap_or(usize::MAX);
                acc = self.merge_two_comp_edges_async(acc, next_ce, end_u, end_v, mid_ov, verts, sub_edge_count).await;
            }
            for cv in cv_iter {
                if let Some(&ov) = orig_v.get(cv) {
                    self.absorb_vertex_vias(&mut acc, ov, verts);
                }
            }
            acc.u = end_u;
            acc.v = end_v;
            acc.eligible = acc.atomic && end_u != end_v && acc.all_old_bridges && acc.locked_ids.is_empty() && self.new_width_nm >= acc.max_width_nm;
            merged_additions.push(acc);
        }

        comp_edges.extend(merged_additions);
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
    ) -> CompEdge {
        let (mut dst, src) = if a.track_counts.len() + a.via_locals.len() >= b.track_counts.len() + b.via_locals.len() { (a, b) } else { (b, a) };

        let mut steps = 0usize;
        for (lt, cnt) in src.track_counts {
            steps += 1;
            if steps % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            let total_sub = sub_edge_count.get(lt).copied().unwrap_or(0);
            match dst.track_counts.entry(lt) {
                Entry::Vacant(entry) => {
                    entry.insert(cnt);
                    if cnt != total_sub {
                        dst.incomplete_tracks += 1;
                    }
                    if let Some(track) = self.island_tracks.get(lt).and_then(|&ti| self.tracks.get(ti)) {
                        dst.max_width_nm = dst.max_width_nm.max(track.width_nm);
                        dst.length_nm = dst.length_nm.saturating_add(track_length_nm(track));
                        dst.min_id = dst.min_id.min(track.id);
                        if track.locked {
                            dst.locked_ids.push(track.id);
                        }
                    }
                }
                Entry::Occupied(mut entry) => {
                    let old_cnt = *entry.get();
                    if old_cnt != total_sub {
                        dst.incomplete_tracks = dst.incomplete_tracks.saturating_sub(1);
                    }
                    let new_cnt = old_cnt.saturating_add(cnt);
                    *entry.get_mut() = new_cnt;
                    if new_cnt != total_sub {
                        dst.incomplete_tracks += 1;
                    }
                }
            }
        }

        for lv in src.via_locals {
            steps += 1;
            if steps % WORK_CHUNK == 0 {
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
            self.absorb_vertex_vias(&mut dst, mid_ov, verts);
        }

        dst.u = new_u;
        dst.v = new_v;
        dst.is_added = false;
        dst.removed = false;
        dst.in_tree = false;
        dst.atomic = dst.incomplete_tracks == 0;
        dst.all_old_bridges = dst.all_old_bridges && src.all_old_bridges;
        dst.eligible = dst.atomic && new_u != new_v && dst.all_old_bridges && dst.locked_ids.is_empty() && self.new_width_nm >= dst.max_width_nm;
        dst
    }

    /// Record any old vias at `orig_vert` into `ce.via_locals` and `ce.locked_ids`.
    fn absorb_vertex_vias(&self, ce: &mut CompEdge, orig_vert: usize, verts: &[Vertex]) {
        if let Some(vert) = verts.get(orig_vert) {
            for &lv in &vert.old_vias {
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
        is_old_bridge: &[bool],
    ) -> CompEdge {
        let mut track_counts: BTreeMap<usize, usize> = BTreeMap::new();
        let mut all_old_bridges = true;
        for (step, &ei) in edge_indices.iter().enumerate() {
            if step > 0 && step % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            if !is_old_bridge.get(ei).copied().unwrap_or(false) {
                all_old_bridges = false;
            }
            if let Some(edge) = edges.get(ei) {
                *track_counts.entry(edge.track_local).or_default() += 1;
            }
        }

        let mut incomplete_tracks = 0usize;
        let mut max_width_nm = 0i64;
        let mut length_nm = 0u128;
        let mut min_id = Uuid::from_u128(u128::MAX);
        let mut locked_ids = Vec::new();
        for (step, (&lt, &count)) in track_counts.iter().enumerate() {
            if step > 0 && step % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            if sub_edge_count.get(lt).copied() != Some(count) {
                incomplete_tracks += 1;
            }
            if let Some(track) = self.island_tracks.get(lt).and_then(|&ti| self.tracks.get(ti)) {
                max_width_nm = max_width_nm.max(track.width_nm);
                length_nm = length_nm.saturating_add(track_length_nm(track));
                min_id = min_id.min(track.id);
                if track.locked {
                    locked_ids.push(track.id);
                }
            }
        }

        let mut via_locals = BTreeSet::new();
        for (step, &iv) in internal_verts.iter().enumerate() {
            if step > 0 && step % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            if let Some(vert) = verts.get(iv) {
                for &lv in &vert.old_vias {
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
        let eligible = atomic && u != v && all_old_bridges && locked_ids.is_empty() && self.new_width_nm >= max_width_nm;
        CompEdge {
            u,
            v,
            is_added: false,
            removed: false,
            in_tree: false,
            track_counts,
            incomplete_tracks,
            via_locals,
            max_width_nm,
            length_nm,
            min_id,
            locked_ids,
            atomic,
            all_old_bridges,
            eligible,
        }
    }

    /// Whether an old via carries a lock, explicit net assignment or test-point mark.
    fn is_protected_via(&self, local_vi: usize) -> bool {
        self.island_vias
            .get(local_vi)
            .and_then(|&vi| self.vias.get(vi))
            .is_some_and(|via| via.locked || via.net_assignment.is_some() || !via.test_points.is_empty())
    }

    /// Record all tracks and internal vias of one removed old chain in `outcome`.
    async fn record_removed_edge_async(&self, ce: &CompEdge, outcome: &mut IslandOutcome) {
        for (step, &lt) in ce.track_counts.keys().enumerate() {
            if step > 0 && step % WORK_CHUNK == 0 {
                yield_unit().await;
            }
            if let Some(track) = self.island_tracks.get(lt).and_then(|&ti| self.tracks.get(ti)) {
                outcome.removed_tracks.insert(track.id);
            }
        }
        for (step, &lv) in ce.via_locals.iter().enumerate() {
            if step > 0 && step % WORK_CHUNK == 0 {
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
fn clear_local_map(cv_to_local: &mut [usize], local_verts: &[usize]) {
    for &cv in local_verts {
        if let Some(slot) = cv_to_local.get_mut(cv) {
            *slot = usize::MAX;
        }
    }
}

/// Compact tombstoned entries from `local_adj[lv]` and return its two live incident edges.
fn live_two_edges(lv: usize, local_adj: &mut [Vec<usize>], comp_edges: &[CompEdge]) -> Option<(usize, usize)> {
    let list = local_adj.get_mut(lv)?;
    list.retain(|&ci| comp_edges.get(ci).is_some_and(|ce| !ce.removed));
    let (&c1, &c2) = list.first().zip(list.get(1))?;
    Some((c1, c2))
}

/// Result of inspecting the exact fundamental cut of a leaf-incident tree edge.
enum LeafCut {
    /// Replace the leaf edge in `T` with `(edge_idx, other_local_vertex)` and remove the leaf edge.
    Swap(usize, usize),
    /// No strictly lighter live edge leaves the leaf vertex, so the tree edge stays in `T`.
    KeepInTree,
    /// The leaf vertex had too many live incident edges for a bounded scan; re-run Kruskal.
    Overflow,
}

/// Keep-priority key for Kruskal: non-eligible edges first, then shortest length, then largest `min_id`.
fn keep_key(ce: &CompEdge) -> (bool, u128, Reverse<Uuid>) {
    (ce.eligible, ce.length_nm, Reverse(ce.min_id))
}

/// Inspect all live incident edges of a leaf `leaf_l` of `T` (compacting tombstones on the fly)
/// to find the globally lightest replacement edge across the fundamental cut of `d_ci`.
fn find_leaf_cut_replacement(
    leaf_l: usize,
    d_ci: usize,
    d_keep: (bool, u128, Reverse<Uuid>),
    local_adj: &mut [Vec<usize>],
    cv_to_local: &[usize],
    comp_edges: &[CompEdge],
) -> LeafCut {
    const MAX_LIVE_SCAN: usize = 64;
    let Some(list) = local_adj.get_mut(leaf_l) else {
        return LeafCut::KeepInTree;
    };
    let mut best: Option<((bool, u128, Reverse<Uuid>), usize, usize)> = None;
    let mut live_seen = 0usize;
    let mut idx = 0usize;
    while idx < list.len() {
        let Some(&ci) = list.get(idx) else { break };
        let Some(ce) = comp_edges.get(ci) else {
            list.swap_remove(idx);
            continue;
        };
        if ce.removed {
            list.swap_remove(idx);
            continue;
        }
        idx += 1;
        if ci == d_ci {
            continue;
        }
        live_seen += 1;
        if live_seen > MAX_LIVE_SCAN {
            return LeafCut::Overflow;
        }
        if ce.in_tree {
            continue;
        }
        let (Some(lu), Some(lv)) = (local_idx(cv_to_local, ce.u), local_idx(cv_to_local, ce.v)) else {
            continue;
        };
        if lu == lv {
            continue;
        }
        let other = if lu == leaf_l { lv } else { lu };
        let cand = (keep_key(ce), ci, other);
        if best.is_none_or(|cur| cand.0 < cur.0) {
            best = Some(cand);
        }
    }
    match best {
        Some((k, ci, other)) if k < d_keep => LeafCut::Swap(ci, other),
        _ => LeafCut::KeepInTree,
    }
}

/// Collect all touching item pairs `(i, j)` with `i < j` using the same layer and contour
/// contact rules as `IslandBuilder`, yielding cooperatively across items.
async fn collect_contact_pairs_async(contours: &[PadContour], bounds: &[[f64; 4]], layers: &[Option<Vec<Uuid>>]) -> Vec<(usize, usize)> {
    let n = contours.len();
    let mut pairs = Vec::new();
    let index = (n >= PAIRWISE_BELOW).then(|| PairIndex::new(contours.iter()));
    let mut search = Search::default();
    let mut tested = 0usize;

    for i in 1..n {
        if i % WORK_CHUNK == 0 {
            yield_unit().await;
        }
        let Some(&bi) = bounds.get(i) else { continue };
        let Some(ci) = contours.get(i) else { continue };
        let Some(li) = layers.get(i) else { continue };

        if let Some(idx) = &index {
            idx.begin(&mut search, 0.);
            loop {
                match idx.next(i, &mut search) {
                    Hit::Pending => {}
                    Hit::Candidate(j) => {
                        tested = tested.saturating_add(1);
                        if test_contact_pair(i, j, bi, ci, li, contours, bounds, layers) {
                            pairs.push((j, i));
                        }
                        if tested % WORK_CHUNK == 0 {
                            yield_unit().await;
                        }
                    }
                    Hit::Done => break,
                }
            }
        } else {
            for j in 0..i {
                if test_contact_pair(i, j, bi, ci, li, contours, bounds, layers) {
                    pairs.push((j, i));
                }
            }
        }
    }
    pairs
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
    let share_layer = match (li, lj) {
        (Some(a), Some(b)) => a.iter().any(|l| b.contains(l)),
        (None, Some(b)) => !b.is_empty(),
        (Some(a), None) => !a.is_empty(),
        (None, None) => true,
    };
    share_layer && bi[0] <= bj[2] && bj[0] <= bi[2] && bi[1] <= bj[3] && bj[1] <= bi[3] && ci.touches(cj)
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

/// Normalized projection parameter `s` in `[0, 1]` of `p` onto `track`.
fn project_s(track: &Track, p: Point) -> f64 {
    let dx = (track.end.x_nm - track.start.x_nm) as f64;
    let dy = (track.end.y_nm - track.start.y_nm) as f64;
    let len2 = dx * dx + dy * dy;
    if len2 <= 0. {
        return 0.;
    }
    let px = (p.x_nm - track.start.x_nm) as f64;
    let py = (p.y_nm - track.start.y_nm) as f64;
    ((px * dx + py * dy) / len2).clamp(0., 1.)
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

/// Rounded Euclidean segment length in nanometers for deterministic chain comparison.
fn track_length_nm(track: &Track) -> u128 {
    let dx = (track.end.x_nm - track.start.x_nm) as f64;
    let dy = (track.end.y_nm - track.start.y_nm) as f64;
    dx.hypot(dy).round() as u128
}

/// Mark every old (non-added) edge that is a bridge in the pre-route graph: an old edge in a
/// single-edge biconnected block had no alternate old path before the new route arrived.
async fn old_bridge_flags_async(n_verts: usize, edges: &[Edge]) -> Vec<bool> {
    let mut old_adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n_verts];
    for (ei, edge) in edges.iter().enumerate() {
        if ei > 0 && ei % WORK_CHUNK == 0 {
            yield_unit().await;
        }
        if edge.is_added {
            continue;
        }
        if let Some(list) = old_adj.get_mut(edge.u) {
            list.push((ei, edge.v));
        }
        if let Some(list) = old_adj.get_mut(edge.v) {
            list.push((ei, edge.u));
        }
    }
    let mut flags = vec![false; edges.len()];
    for (step, block) in biconnected_blocks_async(n_verts, &old_adj).await.into_iter().enumerate() {
        if step > 0 && step % WORK_CHUNK == 0 {
            yield_unit().await;
        }
        if block.len() == 1
            && let Some(&ei) = block.first()
            && let Some(slot) = flags.get_mut(ei)
        {
            *slot = true;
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
            if steps % WORK_CHUNK == 0 {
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
                if let (Some(child), Some(parent)) = (finished, stack.last()) {
                    let child_low = low.get(child.u).copied().unwrap_or(usize::MAX);
                    let parent_disc = disc.get(parent.u).copied().unwrap_or(0);
                    if let Some(pl) = low.get_mut(parent.u)
                        && child_low < *pl
                    {
                        *pl = child_low;
                    }
                    if child_low >= parent_disc
                        && let Some(pe) = child.parent_edge
                    {
                        let mut block = Vec::new();
                        while let Some(e) = edge_stack.pop() {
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
