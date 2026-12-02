//! Pure DC computation for the request-local voltage-drop analysis (issue #760, slice 2).
//!
//! Everything here is plain math over resolved geometry and typed quantities: copper
//! resistivity with its temperature coefficient, straight-track and via-barrel
//! resistance, exact arc lengths, and tree-shaped branch-current accumulation. Net
//! resolution, graph construction from board copper and the command adapter are later
//! slices; nothing in this module reads a project or session.

use super::super::arc::{ArcTrack, geometry::ArcGeometry};
use crate::CommandError;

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
/// The arc's own geometry adapter resolves the span in the authored direction, so a
/// three-quarter turn measures three quarters of the circumference, never the straight
/// chord. Arcs whose geometry cannot be resolved refuse rather than approximate.
pub(crate) fn arc_length_nm(arc: &ArcTrack) -> Result<f64, CommandError> {
    let geometry = ArcGeometry::from_track(arc).map_err(CommandError::InvalidParams)?;
    Ok(geometry.radius() * geometry.sweep())
}

/// The barrel-resistance bounds of one plated through via.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Barrel {
    /// Both plating bounds apply: the pessimistic (thin wall) and optimistic (thick
    /// wall) resistance in ohms.
    Range { pessimistic_ohm: f64, optimistic_ohm: f64 },
    /// The published plating range does not cover this drill — at or below twice its
    /// ceiling the wall would close the hole — so the barrel is reported unknown
    /// rather than guessed in either direction.
    Unsupported,
}

/// The barrel resistance of one plated through via, bounded by the published wall
/// plating range.
///
/// The barrel is a hollow cylinder: `R = ρ·h / (π·t·(d−t))` with drill `d`, plating `t`
/// and span `h`, the exact annulus behind the thin-wall approximation `π·d·t` published
/// in public via-resistance references. Drills at or below twice the plating ceiling
/// cannot carry the ceiling as a wall, so they report [`Barrel::Unsupported`] instead of
/// a bound computed for a barrel that cannot exist. The model ignores the annular rings
/// as parallel copper, which raises both bounds; the method block names that.
/// Whether a drill can carry the published plating range without plugging;
/// drills at or below twice the plating ceiling cannot.
pub(crate) fn via_drill_is_feasible(drill_nm: i64) -> bool {
    drill_nm > 2 * VIA_PLATING_RANGE_NM.1
}

pub(crate) fn via_barrel_bounds_ohm(drill_nm: i64, height_nm: i64, rise_k: f64) -> Barrel {
    if !via_drill_is_feasible(drill_nm) {
        return Barrel::Unsupported;
    }
    let (thin, thick) = VIA_PLATING_RANGE_NM;
    let barrel = |plating_nm: i64| {
        let metres = 1e-9;
        let drill = drill_nm as f64 * metres;
        let plating = plating_nm as f64 * metres;
        let height = height_nm as f64 * metres;
        copper_rho_ohm_m(rise_k) * height / (std::f64::consts::PI * plating * (drill - plating))
    };
    Barrel::Range { pessimistic_ohm: barrel(thin), optimistic_ohm: barrel(thick) }
}

/// One resistive connection between two nodes of a routed net's graph. Zone islands
/// join their contacted copper with zero resistance; a via contributes one barrel
/// bound at a time, so bounded results come from two runs over two edge sets.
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

/// Branch currents and drops of one tree-shaped net.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Flow {
    /// Current through each edge, indexed like the input edges.
    pub edge_currents_a: Vec<f64>,
    /// Voltage drop from the source to each load, indexed like the input loads.
    pub load_drops_v: Vec<f64>,
}

/// Why a net's graph cannot be solved by tree accumulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlowError {
    /// The graph contains a cycle: parallel copper paths share current, and a spanning
    /// tree would silently ignore that sharing.
    ParallelPaths,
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
    Ok(Flow { edge_currents_a, load_drops_v })
}

pub(crate) mod graph;

#[cfg(test)]
mod tests;
