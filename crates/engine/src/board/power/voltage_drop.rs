//! Pure DC computation for the request-local voltage-drop analysis (issue #760, slice 2).
//!
//! Everything here is plain math over resolved geometry and typed quantities: copper
//! resistivity with its temperature coefficient, straight-track and via-barrel
//! resistance, exact arc lengths, and tree-shaped branch-current accumulation. Net
//! resolution, graph construction from board copper and the command adapter are later
//! slices; nothing in this module reads a project or session.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

/// Resistivity of annealed copper at 20 °C, in ohm-metres. The value and its coefficient
/// below are the standard-annealed-copper figures published by the NBS copper wire
/// tables (Circular 31) and reproduced in independent public references such as the
/// GSU hyperphysics resistivity table; sources are named in the guide page.
pub(crate) const COPPER_RHO_20C_OHM_M: f64 = 1.724e-8;

/// Temperature coefficient of copper resistance per kelvin above 20 °C.
const COPPER_ALPHA_PER_K: f64 = 0.00393;

/// The published via wall-plating range used for barrel-resistance bounds, in
/// nanometres: the IPC-6012 Class 2 minimum average of 20 µm as the pessimistic floor,
/// and a generous 35 µm high-reliability target as the optimistic ceiling. Fabricator
/// guidance targets 25–30 µm typically; sources are named in the guide page.
pub(crate) const VIA_PLATING_RANGE_NM: (i64, i64) = (20_000, 35_000);

/// Copper resistivity at the given rise above 20 °C, as the standard linear model
/// `ρ20 · (1 + α·ΔT)`; the coefficient is accurate well past any rise a board's
/// copper is asked to survive. The voltage-drop analysis reports the drop at the
/// operating temperature the caller asked about, not a 20 °C basis.
pub(crate) fn copper_rho_ohm_m(rise_k: f64) -> f64 {
    COPPER_RHO_20C_OHM_M * (1.0 + COPPER_ALPHA_PER_K * rise_k)
}

/// Resistance of one straight rectangular conductor of uniform cross-section.
///
/// All dimensions are in nanometres and must be positive; the caller validates geometry
/// before evaluation. `rise_k` scales resistivity above 20 °C.
pub(crate) fn track_resistance_ohm(length_nm: i64, width_nm: i64, thickness_nm: i64, rise_k: f64) -> f64 {
    let metres = 1e-9;
    copper_rho_ohm_m(rise_k) * (length_nm as f64 * metres) / ((width_nm as f64 * metres) * (thickness_nm as f64 * metres))
}

/// The exact swept length of one routed arc, radius times angular span.
///
/// The barrel-resistance bounds of one plated through via.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Barrel {
    /// Both plating bounds apply: the pessimistic (thin wall) and optimistic (thick
    /// wall) resistance in ohms.
    Range { pessimistic_ohm: f64, optimistic_ohm: f64 },
    /// The finished hole diameter, barrel height or resistivity is non-positive or
    /// non-finite, so no valid plated barrel exists and the barrel is reported
    /// unsupported rather than guessed.
    Unsupported,
}

/// Whether a finished hole diameter can carry a plated barrel.
///
/// Throughout PCBCraft (`-PTH.drl`, `-Via-Protection.csv`, capability and DRC checks),
/// `via.drill_nm` is the finished hole diameter after plating (the inner bore).
/// Copper plating of wall thickness `t` extends outward from radius `d/2` to `d/2 + t`,
/// so any positive finished hole diameter forms a valid hollow cylinder without plugging.
pub(crate) fn via_drill_is_feasible(drill_nm: i64) -> bool {
    drill_nm > 0
}

/// Annular copper cross-sectional area of one plated through via barrel, in square
/// nanometres, for finished hole diameter `drill_nm` (`d`) and wall plating thickness
/// `plating_nm` (`t`).
///
/// Copper extends from radius `d/2` to `d/2 + t`, giving
/// `A = π · ((d/2 + t)² − (d/2)²) = π · t · (d + t)` (mean diameter `d + t`, matching
/// Infineon AN52209 equation 17). Both barrel resistance and barrel ampacity share this
/// geometry.
fn via_barrel_area_nm2(drill_nm: i64, plating_nm: i64) -> f64 {
    let drill = drill_nm as f64;
    let plating = plating_nm as f64;
    std::f64::consts::PI * plating * (drill + plating)
}

/// The barrel resistance of one plated through via, bounded by the published wall
/// plating range.
///
/// The barrel is a hollow cylinder around finished hole diameter `d` with wall
/// thickness `t` and span `h`, so copper extends from radius `d/2` to `d/2 + t` and
/// `R = ρ·h / (π·t·(d + t))`. Non-positive finished hole diameters or spans report
/// [`Barrel::Unsupported`]. The model ignores the annular rings as parallel copper,
/// which raises both bounds; the method block names that.
pub(crate) fn via_barrel_bounds_ohm(drill_nm: i64, height_nm: i64, rise_k: f64) -> Barrel {
    let rho = copper_rho_ohm_m(rise_k);
    if !via_drill_is_feasible(drill_nm) || height_nm <= 0 || !rho.is_finite() || rho <= 0.0 {
        return Barrel::Unsupported;
    }
    let (thin, thick) = VIA_PLATING_RANGE_NM;
    let height_m = height_nm as f64 * 1e-9;
    let barrel = |plating_nm: i64| {
        let area_m2 = via_barrel_area_nm2(drill_nm, plating_nm) * 1e-18;
        rho * height_m / area_m2
    };
    Barrel::Range { pessimistic_ohm: barrel(thin), optimistic_ohm: barrel(thick) }
}

/// The IPC-2221 current-carrying capacity bounds of one plated through via barrel,
/// in amperes, across the published plating-thickness range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BarrelCapacity {
    /// Pessimistic (thin wall, lower ampacity) and optimistic (thick wall, higher
    /// ampacity) barrel current limits in amperes.
    Range { pessimistic_a: f64, optimistic_a: f64 },
    /// The finished hole diameter is non-positive or the temperature rise is
    /// non-positive or non-finite.
    Unsupported,
}

/// Current-carrying capacity of one plated through via barrel under IPC-2221
/// external-layer coefficients (`k = 0.048`, `I = k · ΔT^0.44 · A_mil^0.725`),
/// using the same finished-hole barrel cross-section `A = π · t · (d + t)` as
/// [`via_barrel_bounds_ohm`] over [`VIA_PLATING_RANGE_NM`].
pub(crate) fn via_barrel_capacity_bounds_a(drill_nm: i64, rise_k: f64) -> BarrelCapacity {
    if !via_drill_is_feasible(drill_nm) || !rise_k.is_finite() || rise_k <= 0.0 {
        return BarrelCapacity::Unsupported;
    }
    let (thin, thick) = VIA_PLATING_RANGE_NM;
    let nm_per_mil = pcbcraft_units::NM_PER_MIL as f64;
    let nm2_per_mil2 = nm_per_mil * nm_per_mil;
    let capacity = |plating_nm: i64| {
        let area_mil_sq = via_barrel_area_nm2(drill_nm, plating_nm) / nm2_per_mil2;
        super::IPC2221_K_OUTER * rise_k.powf(super::RISE_EXPONENT) * area_mil_sq.powf(super::AREA_EXPONENT)
    };
    BarrelCapacity::Range { pessimistic_a: capacity(thin), optimistic_a: capacity(thick) }
}

/// One resistive connection between two nodes of a routed net's graph. Zone islands
/// join their contacted copper with zero resistance; a via contributes one barrel
/// bound at a time, so bounded results come from two runs over two edge sets.
#[cfg(test)]
pub(crate) struct ResistiveEdge {
    pub from: usize,
    pub to: usize,
    pub resistance_ohm: f64,
}

/// A current drawn at one node.
pub(crate) struct Load {
    pub node: usize,
    pub current_a: f64,
}

/// Branch currents and drops of one network.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Flow {
    /// In a cycle, changing one barrel can redistribute current through others.
    pub has_cycle: bool,
    /// Current through each edge, indexed like the input edges.
    pub edge_currents_a: Vec<f64>,
    /// Voltage drop from the source to each load, indexed like the input loads.
    pub load_drops_v: Vec<f64>,
}

/// Why a net's branch currents cannot be solved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlowError {
    /// The graph contains a cycle: parallel copper paths share current, and a spanning
    /// tree would silently ignore that sharing.
    ParallelPaths,
    /// Invalid resistance, ambiguous zero-ohm split or numerical failure.
    DegenerateNetwork,
    /// A load node is not reachable from the source.
    UnreachableLoad,
}

/// Accumulate branch currents and per-load drops over a tree-shaped resistor graph.
///
/// `node_count` bounds every node index; `source` and every load node must be below
/// it, and load currents are nonnegative — the command adapter validates quantities,
/// and a negative load would silently model a second source. The source-reachable
/// graph must be a tree: reaching an already-visited node over a
/// non-parent edge reports [`FlowError::ParallelPaths`] instead of approximating, and a
/// load outside the source's component reports [`FlowError::UnreachableLoad`]. Copper
/// outside the source's component that carries no load is ignored, like an unrouted
/// stub. Loads at the source itself drop zero.
#[cfg(test)]
pub(crate) fn accumulate(node_count: usize, edges: &[ResistiveEdge], source: usize, loads: &[Load]) -> Result<Flow, FlowError> {
    if source >= node_count || loads.iter().any(|load| load.node >= node_count) {
        return Err(FlowError::UnreachableLoad);
    }
    let mut adjacency = vec![Vec::<(usize, usize)>::new(); node_count];
    for (index, edge) in edges.iter().enumerate() {
        if edge.from >= node_count || edge.to >= node_count {
            return Err(FlowError::UnreachableLoad);
        }
        adjacency[edge.from].push((edge.to, index));
        adjacency[edge.to].push((edge.from, index));
    }
    // Pre-order walk from the source records each reachable node's parent edge and
    // refuses cycles: a second arrival over a non-parent edge is parallel copper.
    let mut parent_edge = vec![usize::MAX; node_count];
    let mut order = Vec::with_capacity(node_count);
    let mut stack = vec![source];
    parent_edge[source] = usize::MAX - 1;
    while let Some(node) = stack.pop() {
        order.push(node);
        for &(next, edge) in &adjacency[node] {
            if edge == parent_edge[node] {
                continue;
            }
            if parent_edge[next] != usize::MAX {
                return Err(FlowError::ParallelPaths);
            }
            parent_edge[next] = edge;
            stack.push(next);
        }
    }
    let mut own_load = vec![0.0_f64; node_count];
    for load in loads {
        own_load[load.node] += load.current_a;
    }
    // Post-order over the recorded order accumulates each subtree's total current.
    let mut subtree = own_load;
    for &node in order.iter().rev() {
        if node != source && parent_edge[node] != usize::MAX {
            let edge = &edges[parent_edge[node]];
            let parent = if edge.from == node { edge.to } else { edge.from };
            subtree[parent] += subtree[node];
        }
    }
    // Pre-order again turns subtree currents into drops along each path.
    let mut drop_v = vec![0.0_f64; node_count];
    let mut edge_currents_a = vec![0.0_f64; edges.len()];
    for &node in &order {
        if node == source {
            continue;
        }
        let index = parent_edge[node];
        let edge = &edges[index];
        let parent = if edge.from == node { edge.to } else { edge.from };
        edge_currents_a[index] = subtree[node];
        drop_v[node] = drop_v[parent] + subtree[node] * edge.resistance_ohm;
    }
    let mut load_drops_v = Vec::with_capacity(loads.len());
    for load in loads {
        if parent_edge[load.node] == usize::MAX {
            return Err(FlowError::UnreachableLoad);
        }
        load_drops_v.push(drop_v[load.node]);
    }
    Ok(Flow { edge_currents_a, load_drops_v, has_cycle: false })
}

/// One resistive edge in a routed power network, distinguishing via barrels from
/// planar copper so parallel via transitions can be solved by nodal analysis while
/// same-layer track cycles remain refused.
pub(crate) struct NetworkEdge {
    pub from: usize,
    pub to: usize,
    pub resistance_ohm: f64,
    pub is_via: bool,
}

fn uf_find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

/// Solve branch currents and per-load drops over a single-source resistive network
/// whose cycles pass through via barrels (e.g. parallel via arrays and stitched
/// layer transitions).
///
/// Purely tree-shaped networks take the exact linear-time tree pass. Cycles
/// composed solely of non-via edges (parallel same-layer tracks, collinear overlaps,
/// or closed track loops) still return [`FlowError::ParallelPaths`]. Any load
/// outside the source's connected component returns [`FlowError::UnreachableLoad`].
pub(crate) fn solve_network(node_count: usize, edges: &[NetworkEdge], source: usize, loads: &[Load]) -> Result<Flow, FlowError> {
    if source >= node_count || loads.iter().any(|load| load.node >= node_count) {
        return Err(FlowError::UnreachableLoad);
    }
    let mut adjacency = vec![Vec::<(usize, usize)>::new(); node_count];
    for (index, edge) in edges.iter().enumerate() {
        if edge.from >= node_count || edge.to >= node_count {
            return Err(FlowError::UnreachableLoad);
        }
        if !edge.resistance_ohm.is_finite() || edge.resistance_ohm < 0.0 {
            return Err(FlowError::DegenerateNetwork);
        }
        adjacency[edge.from].push((edge.to, index));
        if edge.from != edge.to {
            adjacency[edge.to].push((edge.from, index));
        }
    }

    // DFS from the source to find reachability and test whether the reachable
    // subgraph is a tree.
    let mut parent_edge = vec![usize::MAX; node_count];
    let mut order = Vec::with_capacity(node_count);
    let mut stack = vec![source];
    let mut has_cycle = false;
    parent_edge[source] = usize::MAX - 1;
    while let Some(node) = stack.pop() {
        order.push(node);
        for &(next, edge) in &adjacency[node] {
            if edge == parent_edge[node] {
                continue;
            }
            if next == node || parent_edge[next] != usize::MAX {
                has_cycle = true;
                continue;
            }
            parent_edge[next] = edge;
            stack.push(next);
        }
    }

    // Report disconnected islands before checking whether the source component
    // alone would be solvable. A loop there cannot make an isolated load reachable.
    if loads.iter().any(|load| parent_edge[load.node] == usize::MAX) {
        return Err(FlowError::UnreachableLoad);
    }

    // Non-via edges in the source's component must form a forest; any non-via cycle
    // (parallel tracks on a layer or collinear overlapping tracks) stays refused.
    if has_cycle {
        let mut non_via_parent: Vec<usize> = (0..node_count).collect();
        for edge in edges {
            if parent_edge[edge.from] == usize::MAX || parent_edge[edge.to] == usize::MAX || edge.is_via {
                continue;
            }
            if edge.from == edge.to {
                return Err(FlowError::DegenerateNetwork);
            }
            let ra = uf_find(&mut non_via_parent, edge.from);
            let rb = uf_find(&mut non_via_parent, edge.to);
            if ra == rb {
                return Err(FlowError::ParallelPaths);
            }
            non_via_parent[rb] = ra;
        }
    }

    let mut own_load = vec![0.0_f64; node_count];
    for load in loads {
        own_load[load.node] += load.current_a;
    }

    // Fast tree path: identical O(V + E) accumulation when there are no cycles.
    if !has_cycle {
        let mut subtree = own_load;
        for &node in order.iter().rev() {
            if node != source && parent_edge[node] != usize::MAX {
                let edge = &edges[parent_edge[node]];
                let parent = if edge.from == node { edge.to } else { edge.from };
                subtree[parent] += subtree[node];
            }
        }
        let mut drop_v = vec![0.0_f64; node_count];
        let mut edge_currents_a = vec![0.0_f64; edges.len()];
        for &node in &order {
            if node == source {
                continue;
            }
            let index = parent_edge[node];
            let edge = &edges[index];
            let parent = if edge.from == node { edge.to } else { edge.from };
            edge_currents_a[index] = subtree[node];
            drop_v[node] = drop_v[parent] + subtree[node] * edge.resistance_ohm;
        }
        let load_drops_v = loads.iter().map(|load| drop_v[load.node]).collect();
        return Ok(Flow { edge_currents_a, load_drops_v, has_cycle });
    }

    // Contract reachable zero-resistance edges into equipotential super-nodes.
    // Parallel zero-resistance edges have an undefined current split and are refused.
    let mut zero_parent: Vec<usize> = (0..node_count).collect();
    let mut zero_edges = Vec::new();
    for (index, edge) in edges.iter().enumerate() {
        if parent_edge[edge.from] == usize::MAX || parent_edge[edge.to] == usize::MAX || edge.resistance_ohm > 0.0 {
            continue;
        }
        if edge.from == edge.to {
            continue;
        }
        let ra = uf_find(&mut zero_parent, edge.from);
        let rb = uf_find(&mut zero_parent, edge.to);
        if ra == rb {
            return Err(FlowError::DegenerateNetwork);
        }
        zero_parent[rb] = ra;
        zero_edges.push(index);
    }
    let mut super_id = vec![usize::MAX; node_count];
    for &node in &order {
        super_id[node] = uf_find(&mut zero_parent, node);
    }
    let source_super = super_id[source];

    // Map every non-source reachable super-node to a compact row index 0..m.
    let mut row_of_super = vec![usize::MAX; node_count];
    let mut m = 0usize;
    for &node in &order {
        let su = super_id[node];
        if su != source_super && row_of_super[su] == usize::MAX {
            row_of_super[su] = m;
            m += 1;
        }
    }

    let mut drop_v = vec![0.0_f64; node_count];
    if m > 0 {
        let mut diag = vec![0.0_f64; m];
        let mut adj: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); m];
        let mut rhs = vec![0.0_f64; m];
        for &node in &order {
            let su = super_id[node];
            if su != source_super && own_load[node] != 0.0 {
                rhs[row_of_super[su]] += own_load[node];
            }
        }
        for edge in edges {
            if parent_edge[edge.from] == usize::MAX || parent_edge[edge.to] == usize::MAX || edge.resistance_ohm <= 0.0 {
                continue;
            }
            let su = super_id[edge.from];
            let sv = super_id[edge.to];
            if su == sv {
                continue;
            }
            let g = 1.0 / edge.resistance_ohm;
            let ru = row_of_super[su];
            let rv = row_of_super[sv];
            if ru != usize::MAX {
                diag[ru] += g;
            }
            if rv != usize::MAX {
                diag[rv] += g;
            }
            if ru != usize::MAX && rv != usize::MAX {
                *adj[ru].entry(rv).or_insert(0.0) -= g;
                *adj[rv].entry(ru).or_insert(0.0) -= g;
            }
        }

        // Exact sparse minimum-degree LDL^T factorization on the SPD grounded Laplacian.
        let mut eliminated = vec![false; m];
        let mut d_vals = vec![0.0_f64; m];
        let mut l_cols: Vec<Vec<(usize, f64)>> = vec![Vec::new(); m];
        let mut elim_order = Vec::with_capacity(m);
        let mut heap: BinaryHeap<Reverse<(usize, usize)>> = (0..m).map(|i| Reverse((adj[i].len(), i))).collect();

        while elim_order.len() < m {
            let Some(Reverse((deg, k))) = heap.pop() else {
                return Err(FlowError::DegenerateNetwork);
            };
            if eliminated[k] || deg != adj[k].len() {
                continue;
            }
            eliminated[k] = true;
            elim_order.push(k);
            let piv = diag[k];
            if !(piv > 0.0 && piv.is_finite()) {
                return Err(FlowError::DegenerateNetwork);
            }
            d_vals[k] = piv;
            let nbrs: Vec<(usize, f64)> = std::mem::take(&mut adj[k]).into_iter().collect();
            let l_col: Vec<(usize, f64)> = nbrs.iter().map(|&(j, val)| (j, val / piv)).collect();
            let rk = rhs[k];
            if rk != 0.0 {
                for &(j, ljk) in &l_col {
                    rhs[j] -= ljk * rk;
                }
            }
            for &(j, _) in &nbrs {
                adj[j].remove(&k);
            }
            for (idx_a, &(j, val_j)) in nbrs.iter().enumerate() {
                let lj = l_col[idx_a].1;
                diag[j] -= lj * val_j;
                for &(p, val_p) in &nbrs[idx_a + 1..] {
                    let delta = lj * val_p;
                    *adj[j].entry(p).or_insert(0.0) -= delta;
                    *adj[p].entry(j).or_insert(0.0) -= delta;
                }
            }
            for &(j, _) in &nbrs {
                heap.push(Reverse((adj[j].len(), j)));
            }
            l_cols[k] = l_col;
        }

        let mut x = vec![0.0_f64; m];
        for &k in elim_order.iter().rev() {
            let mut val = rhs[k] / d_vals[k];
            for &(j, ljk) in &l_cols[k] {
                val -= ljk * x[j];
            }
            if !val.is_finite() {
                return Err(FlowError::DegenerateNetwork);
            }
            x[k] = val;
        }
        for &node in &order {
            let su = super_id[node];
            if su != source_super {
                drop_v[node] = x[row_of_super[su]].max(0.0);
            }
        }
    }

    let mut edge_currents_a = vec![0.0_f64; edges.len()];
    let mut net_outflow = own_load;
    for (index, edge) in edges.iter().enumerate() {
        if parent_edge[edge.from] == usize::MAX || parent_edge[edge.to] == usize::MAX || edge.resistance_ohm <= 0.0 {
            continue;
        }
        // Current flowing from `from` to `to`: (V_from - V_to) / R = (drop_to - drop_from) / R.
        let i_from_to = (drop_v[edge.to] - drop_v[edge.from]) / edge.resistance_ohm;
        edge_currents_a[index] = i_from_to.abs();
        if !zero_edges.is_empty() {
            net_outflow[edge.from] += i_from_to;
            net_outflow[edge.to] -= i_from_to;
        }
    }

    // Recover branch currents across any contracted zero-resistance tree edges via KCL.
    if !zero_edges.is_empty() {
        let mut zero_adj = vec![Vec::<(usize, usize)>::new(); node_count];
        for &index in &zero_edges {
            let edge = &edges[index];
            zero_adj[edge.from].push((edge.to, index));
            zero_adj[edge.to].push((edge.from, index));
        }
        let mut z_parent_edge = vec![usize::MAX; node_count];
        let mut roots: Vec<usize> = Vec::new();
        if !zero_adj[source].is_empty() {
            roots.push(source);
        }
        for &node in &order {
            if !zero_adj[node].is_empty() {
                roots.push(node);
            }
        }
        for root in roots {
            if z_parent_edge[root] != usize::MAX {
                continue;
            }
            let mut z_order = Vec::new();
            let mut z_stack = vec![root];
            z_parent_edge[root] = usize::MAX - 1;
            while let Some(node) = z_stack.pop() {
                z_order.push(node);
                for &(next, index) in &zero_adj[node] {
                    if index == z_parent_edge[node] || z_parent_edge[next] != usize::MAX {
                        continue;
                    }
                    z_parent_edge[next] = index;
                    z_stack.push(next);
                }
            }
            for &node in z_order.iter().rev() {
                if node == root {
                    continue;
                }
                let index = z_parent_edge[node];
                let edge = &edges[index];
                let parent = if edge.from == node { edge.to } else { edge.from };
                edge_currents_a[index] = net_outflow[node].abs();
                net_outflow[parent] += net_outflow[node];
            }
        }
    }

    let load_drops_v = loads.iter().map(|load| drop_v[load.node]).collect();
    Ok(Flow { edge_currents_a, load_drops_v, has_cycle })
}

pub(crate) mod graph;

#[cfg(test)]
mod tests;
