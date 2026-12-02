//! Static 2D bounding-box index for sparse wire contact and overlap queries.
//!
//! Built on demand during wire contact resolution and overlap discovery when more than a handful
//! of symbols or wires are involved, so dragging a large disjoint selection prunes non-meeting
//! subtrees instead of scanning every `(symbol, wire)` or `(touched, wire)` pair.

use super::super::boxes_meet;
use crate::schematic::Point;

/// Closed axis-aligned bounding box `(low, high)` with `low <= high` on both axes.
pub(super) type Box2 = (Point, Point);

/// Maximum entries stored directly in one leaf before splitting.
const LEAF_SIZE: usize = 8;

/// One wire index paired with its route's closed bounding box.
#[derive(Clone, Copy)]
struct Entry {
    index: usize,
    bounds: Box2,
}

/// One node in the flat bounding-volume tree.
struct Node {
    bounds: Box2,
    /// Largest wire index in this subtree; lets streaming queries skip subtrees with no `j >= min_index`.
    max_index: usize,
    kind: NodeKind,
}

enum NodeKind {
    Leaf { start: usize, end: usize },
    Branch { left: usize, right: usize },
}

/// Check whether two closed boxes meet, counting every broad-phase test in test builds.
#[inline]
pub(super) fn check_boxes_meet(a: Box2, b: Box2) -> bool {
    #[cfg(test)]
    crate::wire::HEAL_BOX_CHECKS.set(crate::wire::HEAL_BOX_CHECKS.get() + 1);
    boxes_meet(a, b)
}

/// Flat median-split bounding-volume hierarchy over wire route boxes.
pub(super) struct BoxIndex {
    entries: Vec<Entry>,
    nodes: Vec<Node>,
}

impl BoxIndex {
    /// Build a static 2D box index over `(wire_index, bounds)` pairs.
    pub(super) fn build(items: impl IntoIterator<Item = (usize, Box2)>) -> Self {
        let mut entries: Vec<Entry> = items.into_iter().map(|(index, bounds)| Entry { index, bounds }).collect();
        if entries.is_empty() {
            return Self { entries, nodes: Vec::new() };
        }
        let mut nodes = Vec::with_capacity((entries.len() / LEAF_SIZE).saturating_mul(2).saturating_add(1));
        let len = entries.len();
        build_node(&mut entries, &mut nodes, 0, len);
        Self { entries, nodes }
    }

    /// Call `visit` for every indexed wire index `j >= min_index` whose box meets `target`.
    /// Stops early if `visit` returns `false`.
    pub(super) fn query(&self, target: Box2, min_index: usize, stack: &mut Vec<usize>, mut visit: impl FnMut(usize) -> bool) {
        if self.nodes.is_empty() {
            return;
        }
        stack.clear();
        stack.push(0);
        while let Some(node_idx) = stack.pop() {
            let node = &self.nodes[node_idx];
            if node.max_index < min_index || !check_boxes_meet(node.bounds, target) {
                continue;
            }
            match node.kind {
                NodeKind::Leaf { start, end } => {
                    for entry in &self.entries[start..end] {
                        if entry.index >= min_index && check_boxes_meet(entry.bounds, target) && !visit(entry.index) {
                            return;
                        }
                    }
                }
                NodeKind::Branch { left, right } => {
                    stack.push(right);
                    stack.push(left);
                }
            }
        }
    }
}

/// Twice a closed interval's midpoint without overflow across the full `i64` range.
#[inline]
fn doubled_mid(low: i64, high: i64) -> i128 {
    i128::from(low) + i128::from(high)
}

/// Partition `entries[start..end]` along the axis with the wider midpoint spread.
fn build_node(entries: &mut [Entry], nodes: &mut Vec<Node>, start: usize, end: usize) -> usize {
    let first = entries[start];
    let (mut low, mut high) = first.bounds;
    let mut max_index = first.index;
    let mut min_mx = doubled_mid(low.x_nm, high.x_nm);
    let mut max_mx = min_mx;
    let mut min_my = doubled_mid(low.y_nm, high.y_nm);
    let mut max_my = min_my;
    for entry in &entries[start + 1..end] {
        let (a, b) = entry.bounds;
        low.x_nm = low.x_nm.min(a.x_nm);
        low.y_nm = low.y_nm.min(a.y_nm);
        high.x_nm = high.x_nm.max(b.x_nm);
        high.y_nm = high.y_nm.max(b.y_nm);
        max_index = max_index.max(entry.index);
        let mx = doubled_mid(a.x_nm, b.x_nm);
        let my = doubled_mid(a.y_nm, b.y_nm);
        min_mx = min_mx.min(mx);
        max_mx = max_mx.max(mx);
        min_my = min_my.min(my);
        max_my = max_my.max(my);
    }
    let bounds = (low, high);
    if end - start <= LEAF_SIZE {
        let idx = nodes.len();
        nodes.push(Node { bounds, max_index, kind: NodeKind::Leaf { start, end } });
        return idx;
    }
    let split_x = (max_mx - min_mx) >= (max_my - min_my);
    let rel_mid = (end - start) / 2;
    entries[start..end].select_nth_unstable_by_key(rel_mid, |entry| {
        let (a, b) = entry.bounds;
        if split_x { (doubled_mid(a.x_nm, b.x_nm), a.x_nm, entry.index) } else { (doubled_mid(a.y_nm, b.y_nm), a.y_nm, entry.index) }
    });
    let mid = start + rel_mid;
    let idx = nodes.len();
    nodes.push(Node { bounds, max_index, kind: NodeKind::Leaf { start, end } });
    let left = build_node(entries, nodes, start, mid);
    let right = build_node(entries, nodes, mid, end);
    nodes[idx].kind = NodeKind::Branch { left, right };
    idx
}
