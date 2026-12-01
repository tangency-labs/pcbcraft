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

/// Remove redundant old loop copper replaced by the newly added route on the affected
/// island(s), mutating `tracks` and `vias` in place while keeping their UUID-sorted order.
/// Only an old chain whose ends the new route alone now joins a second way is redundant; a
/// ring that existed before the route keeps both of its paths.
pub(crate) fn remove_redundant_loops(
    lands: &[Land],
    tracks: &mut Vec<Track>,
    vias: &mut Vec<Via>,
    members: &[Vec<usize>],
    added_tracks: &BTreeSet<Uuid>,
    added_vias: &BTreeSet<Uuid>,
    new_width_nm: i64,
) -> LoopRemovalReport {
    let mut report = LoopRemovalReport {
        added_tracks: added_tracks.iter().copied().collect(),
        added_vias: added_vias.iter().copied().collect(),
        ..LoopRemovalReport::default()
    };
    if added_tracks.is_empty() {
        return report;
    }

    let n_lands = lands.len();
    let n_tracks = tracks.len();
    let mut removed_tracks = BTreeSet::new();
    let mut removed_vias = BTreeSet::new();
    let mut kept_narrower = BTreeSet::new();
    let mut kept_locked = BTreeSet::new();

    for island in members {
        let mut island_lands = Vec::new();
        let mut island_tracks = Vec::new();
        let mut island_vias = Vec::new();
        let mut has_added = false;
        let mut has_old_track = false;

        for &node in island {
            if node < n_lands {
                island_lands.push(node);
            } else if let Some(ti) = node.checked_sub(n_lands) {
                if let Some(track) = tracks.get(ti) {
                    island_tracks.push(ti);
                    if added_tracks.contains(&track.id) {
                        has_added = true;
                    } else {
                        has_old_track = true;
                    }
                } else if let Some(vi) = ti.checked_sub(n_tracks)
                    && let Some(via) = vias.get(vi)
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
            lands,
            tracks,
            vias,
            island_lands: &island_lands,
            island_tracks: &island_tracks,
            island_vias: &island_vias,
            added_tracks,
            added_vias,
            new_width_nm,
        };
        let outcome = ctx.solve();
        removed_tracks.extend(outcome.removed_tracks);
        removed_vias.extend(outcome.removed_vias);
        kept_narrower.extend(outcome.kept_narrower);
        kept_locked.extend(outcome.kept_locked);
    }

    if !removed_tracks.is_empty() {
        tracks.retain(|track| !removed_tracks.contains(&track.id));
    }
    if !removed_vias.is_empty() {
        vias.retain(|via| !removed_vias.contains(&via.id));
    }

    report.removed_tracks = removed_tracks.into_iter().collect();
    report.removed_vias = removed_vias.into_iter().collect();
    report.kept_narrower = kept_narrower.into_iter().collect();
    report.kept_locked = kept_locked.into_iter().collect();
    report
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
    removed: bool,
}

/// A maximal chain of old edges between two junction vertices inside an `added`-containing block.
struct Chain {
    edge_indices: Vec<usize>,
    track_locals: BTreeSet<usize>,
    via_locals: BTreeSet<usize>,
    u: usize,
    v: usize,
    max_width_nm: i64,
    length_nm: u128,
    min_id: Uuid,
    locked_ids: Vec<Uuid>,
    atomic: bool,
}

/// Disjoint-set union over port indices.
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
    /// Build the topological graph for one island and iteratively remove eligible redundant old chains.
    fn solve(&self) -> IslandOutcome {
        let lands = self.lands;
        let tracks = self.tracks;
        let vias = self.vias;
        let island_lands = self.island_lands;
        let island_tracks = self.island_tracks;
        let island_vias = self.island_vias;
        let added_tracks = self.added_tracks;
        let added_vias = self.added_vias;
        let new_width_nm = self.new_width_nm;
        let n_pads = island_lands.len();
        let n_vias = island_vias.len();
        let n_tracks = island_tracks.len();
        let n_items = n_pads + n_vias + n_tracks;

        let mut contours = Vec::with_capacity(n_items);
        let mut bounds = Vec::with_capacity(n_items);
        let mut layers: Vec<Option<Vec<Uuid>>> = Vec::with_capacity(n_items);

        for &li in island_lands {
            if let Some(land) = lands.get(li) {
                let contour = land.contour();
                bounds.push(contour.bounds());
                contours.push(contour);
                layers.push(Some(land.layers.clone()));
            }
        }
        for &vi in island_vias {
            if let Some(via) = vias.get(vi) {
                let contour = PadContour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.);
                bounds.push(contour.bounds());
                contours.push(contour);
                layers.push(None);
            }
        }
        let mut start_caps = Vec::with_capacity(n_tracks);
        let mut end_caps = Vec::with_capacity(n_tracks);
        for &ti in island_tracks {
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
            if let Some(land) = lands.get(li) {
                if let Some(&first_port) = pad_key_port.get(&land.key) {
                    uf.union(first_port, local_pi);
                } else {
                    pad_key_port.insert(&land.key, local_pi);
                }
            }
        }

        let pairs = collect_contact_pairs(&contours, &bounds, &layers);
        for (i, j) in pairs {
            // Ensure i < j (already true from collect_contact_pairs).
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
            let v = vert_of(p, &mut uf, &mut verts);
            if let Some(vert) = verts.get_mut(v) {
                vert.has_pad = true;
            }
        }
        for (local_vi, &vi) in island_vias.iter().enumerate() {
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
            let is_added = tracks.get(ti).is_some_and(|t| added_tracks.contains(&t.id));
            let vs = vert_of(track_port_base + 2 * local_ti, &mut uf, &mut verts);
            let ve = vert_of(track_port_base + 2 * local_ti + 1, &mut uf, &mut verts);
            let mut seq = vec![vs];
            if let Some(slot) = interior.get_mut(local_ti) {
                slot.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                for &(_, port) in slot.iter() {
                    let vm = vert_of(port, &mut uf, &mut verts);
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
                    edges.push(Edge { u, v, track_local: local_ti, is_added, removed: false });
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
        let is_old_bridge = old_bridge_flags(verts.len(), &edges);

        loop {
            let mut adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); verts.len()];
            for (ei, edge) in edges.iter().enumerate() {
                if !edge.removed {
                    if let Some(list) = adj.get_mut(edge.u) {
                        list.push((ei, edge.v));
                    }
                    if let Some(list) = adj.get_mut(edge.v) {
                        list.push((ei, edge.u));
                    }
                }
            }
            let blocks = biconnected_blocks(verts.len(), &adj);

            let mut chosen_chains: Vec<Chain> = Vec::new();
            let mut blocked_narrower: Vec<Uuid> = Vec::new();
            let mut blocked_locked: Vec<Uuid> = Vec::new();

            for block in blocks {
                if !block.iter().any(|&ei| edges.get(ei).is_some_and(|e| e.is_added)) {
                    continue;
                }
                let chains = self.extract_old_chains(&block, &verts, &edges, &adj, &sub_edge_count);
                let mut block_eligible: Vec<Chain> = Vec::new();
                for chain in chains {
                    if !chain.atomic {
                        continue;
                    }
                    // Every chain inside an `added`-containing biconnected block has an alternate
                    // path in `adj` without it. Skip chains that already lay in a pre-existing old
                    // ring so rings keep both sides and are never reported as narrower or locked.
                    if chain.u == chain.v || !chain.edge_indices.iter().all(|&ei| is_old_bridge.get(ei).copied().unwrap_or(false)) {
                        continue;
                    }
                    if !chain.locked_ids.is_empty() {
                        blocked_locked.extend(chain.locked_ids.iter().copied());
                        continue;
                    }
                    if new_width_nm < chain.max_width_nm {
                        for &lt in &chain.track_locals {
                            if let Some(track) = island_tracks.get(lt).and_then(|&ti| tracks.get(ti)) {
                                blocked_narrower.push(track.id);
                            }
                        }
                        continue;
                    }
                    block_eligible.push(chain);
                }
                // Distinct biconnected blocks are edge-disjoint and share at most a cut vertex,
                // so removing the winning chain from each block in one pass is independent.
                if let Some(best) = block_eligible.into_iter().max_by(|a, b| a.length_nm.cmp(&b.length_nm).then_with(|| b.min_id.cmp(&a.min_id))) {
                    chosen_chains.push(best);
                }
            }

            if chosen_chains.is_empty() {
                outcome.kept_locked.extend(blocked_locked);
                outcome.kept_narrower.extend(blocked_narrower);
                break;
            }

            for chosen in chosen_chains {
                for &ei in &chosen.edge_indices {
                    if let Some(edge) = edges.get_mut(ei) {
                        edge.removed = true;
                    }
                }
                for &lt in &chosen.track_locals {
                    if let Some(track) = island_tracks.get(lt).and_then(|&ti| tracks.get(ti)) {
                        outcome.removed_tracks.insert(track.id);
                    }
                }
                for &lv in &chosen.via_locals {
                    if let Some(via) = island_vias.get(lv).and_then(|&vi| vias.get(vi)) {
                        outcome.removed_vias.insert(via.id);
                    }
                }
            }
        }

        outcome
    }

    /// Extract all maximal old chains within one `added`-containing biconnected block.
    fn extract_old_chains(
        &self,
        block: &[usize],
        verts: &[Vertex],
        edges: &[Edge],
        adj: &[Vec<(usize, usize)>],
        sub_edge_count: &[usize],
    ) -> Vec<Chain> {
        let tracks = self.tracks;
        let vias = self.vias;
        let island_tracks = self.island_tracks;
        let island_vias = self.island_vias;
        let block_set: BTreeSet<usize> = block.iter().copied().collect();
        let mut visited: BTreeSet<usize> = BTreeSet::new();
        let mut chains = Vec::new();

        let is_internal = |v: usize| -> bool {
            verts.get(v).is_some_and(|vert| !vert.has_pad && !vert.has_added) && adj.get(v).is_some_and(|list| list.len() == 2)
        };

        for &start_ei in block {
            if visited.contains(&start_ei) {
                continue;
            }
            let Some(start_edge) = edges.get(start_ei) else { continue };
            if start_edge.removed || start_edge.is_added {
                continue;
            }

            let mut chain_edges = vec![start_ei];
            visited.insert(start_ei);
            let mut internal_verts = Vec::new();

            // Walk from one endpoint until hitting a junction vertex or a non-block/added edge.
            let mut walk = |mut cur_v: usize, mut prev_ei: usize| -> usize {
                while is_internal(cur_v) {
                    let Some(neighbors) = adj.get(cur_v) else { break };
                    let next = neighbors.iter().copied().find(|&(ei, _)| ei != prev_ei);
                    let Some((next_ei, next_v)) = next else { break };
                    if !block_set.contains(&next_ei) || visited.contains(&next_ei) || edges.get(next_ei).is_none_or(|e| e.removed || e.is_added) {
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

            let mut track_locals = BTreeSet::new();
            let mut counts_in_chain: BTreeMap<usize, usize> = BTreeMap::new();
            for &ei in &chain_edges {
                if let Some(edge) = edges.get(ei) {
                    track_locals.insert(edge.track_local);
                    *counts_in_chain.entry(edge.track_local).or_default() += 1;
                }
            }
            let atomic = counts_in_chain.iter().all(|(&lt, &count)| sub_edge_count.get(lt).copied() == Some(count));

            let mut via_locals = BTreeSet::new();
            for &iv in &internal_verts {
                if let Some(vert) = verts.get(iv) {
                    via_locals.extend(vert.old_vias.iter().copied());
                }
            }

            let mut max_width_nm = 0i64;
            let mut length_nm = 0u128;
            let mut min_id = Uuid::from_u128(u128::MAX);
            let mut locked_ids = Vec::new();
            for &lt in &track_locals {
                if let Some(track) = island_tracks.get(lt).and_then(|&ti| tracks.get(ti)) {
                    max_width_nm = max_width_nm.max(track.width_nm);
                    length_nm = length_nm.saturating_add(track_length_nm(track));
                    min_id = min_id.min(track.id);
                    if track.locked {
                        locked_ids.push(track.id);
                    }
                }
            }
            for &lv in &via_locals {
                if let Some(via) = island_vias.get(lv).and_then(|&vi| vias.get(vi))
                    && (via.locked || via.net_assignment.is_some() || !via.test_points.is_empty())
                {
                    locked_ids.push(via.id);
                }
            }

            chains.push(Chain {
                edge_indices: chain_edges,
                track_locals,
                via_locals,
                u: end_u,
                v: end_v,
                max_width_nm,
                length_nm,
                min_id,
                locked_ids,
                atomic,
            });
        }

        chains
    }
}

/// Collect all touching item pairs `(i, j)` with `i < j` using the same layer and contour
/// contact rules as `IslandBuilder`.
fn collect_contact_pairs(contours: &[PadContour], bounds: &[[f64; 4]], layers: &[Option<Vec<Uuid>>]) -> Vec<(usize, usize)> {
    let n = contours.len();
    let mut pairs = Vec::new();
    let index = (n >= PAIRWISE_BELOW).then(|| PairIndex::new(contours.iter()));
    let mut search = Search::default();

    for i in 1..n {
        let Some(&bi) = bounds.get(i) else { continue };
        let Some(ci) = contours.get(i) else { continue };
        let Some(li) = layers.get(i) else { continue };

        let mut test_pair = |j: usize| {
            let (Some(&bj), Some(cj), Some(lj)) = (bounds.get(j), contours.get(j), layers.get(j)) else {
                return;
            };
            let share_layer = match (li, lj) {
                (Some(a), Some(b)) => a.iter().any(|l| b.contains(l)),
                (None, Some(b)) => !b.is_empty(),
                (Some(a), None) => !a.is_empty(),
                (None, None) => true,
            };
            if share_layer && bi[0] <= bj[2] && bj[0] <= bi[2] && bi[1] <= bj[3] && bj[1] <= bi[3] && ci.touches(cj) {
                pairs.push((j, i));
            }
        };

        if let Some(idx) = &index {
            idx.begin(&mut search, 0.);
            loop {
                match idx.next(i, &mut search) {
                    Hit::Pending => {}
                    Hit::Candidate(j) => test_pair(j),
                    Hit::Done => break,
                }
            }
        } else {
            for j in 0..i {
                test_pair(j);
            }
        }
    }
    pairs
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
fn old_bridge_flags(n_verts: usize, edges: &[Edge]) -> Vec<bool> {
    let mut old_adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n_verts];
    for (ei, edge) in edges.iter().enumerate().filter(|(_, edge)| !edge.is_added) {
        if let Some(list) = old_adj.get_mut(edge.u) {
            list.push((ei, edge.v));
        }
        if let Some(list) = old_adj.get_mut(edge.v) {
            list.push((ei, edge.u));
        }
    }
    let mut flags = vec![false; edges.len()];
    for block in biconnected_blocks(n_verts, &old_adj) {
        if block.len() == 1
            && let Some(&ei) = block.first()
            && let Some(slot) = flags.get_mut(ei)
        {
            *slot = true;
        }
    }
    flags
}

/// Iterative Tarjan's biconnected components over `adj`, handling parallel edges
/// via `parent_edge` tracking. Each returned block is a list of edge indices.
fn biconnected_blocks(n_verts: usize, adj: &[Vec<(usize, usize)>]) -> Vec<Vec<usize>> {
    let mut disc: Vec<usize> = vec![0; n_verts];
    let mut low: Vec<usize> = vec![0; n_verts];
    let mut timer = 0usize;
    let mut edge_stack: Vec<usize> = Vec::new();
    let mut blocks: Vec<Vec<usize>> = Vec::new();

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
