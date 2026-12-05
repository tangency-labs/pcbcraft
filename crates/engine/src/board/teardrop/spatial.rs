//! Append-only per-layer and spanning R-trees for private teardrop regeneration.
use crate::{CommandError, board::geometry::Contour};
use std::collections::BTreeMap;
use uuid::Uuid;

const MAX_ENTRIES: usize = 8;
const MIN_ENTRIES: usize = 3;

#[derive(Clone, Copy, Debug)]
struct Aabb {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

impl Aabb {
    /// Closed bounds retain tangent copper even at zero clearance.
    fn from_contour(contour: &Contour, margin: f64) -> Self {
        let margin = margin.max(0.);
        let [x0, y0, x1, y1] = contour.bounds();
        Self { min_x: x0 - margin, min_y: y0 - margin, max_x: x1 + margin, max_y: y1 + margin }
    }

    fn intersects(self, other: Self) -> bool {
        self.min_x <= other.max_x && other.min_x <= self.max_x && self.min_y <= other.max_y && other.min_y <= self.max_y
    }

    fn union(self, other: Self) -> Self {
        Self {
            min_x: self.min_x.min(other.min_x),
            min_y: self.min_y.min(other.min_y),
            max_x: self.max_x.max(other.max_x),
            max_y: self.max_y.max(other.max_y),
        }
    }

    fn area(self) -> f64 {
        (self.max_x - self.min_x).max(0.) * (self.max_y - self.min_y).max(0.)
    }

    fn half_perimeter(self) -> f64 {
        (self.max_x - self.min_x).max(0.) + (self.max_y - self.min_y).max(0.)
    }

    fn overlap_area(self, other: Self) -> f64 {
        let dx = (self.max_x.min(other.max_x) - self.min_x.max(other.min_x)).max(0.);
        let dy = (self.max_y.min(other.max_y) - self.min_y.max(other.min_y)).max(0.);
        dx * dy
    }
}

#[derive(Clone, Copy)]
struct LeafEntry {
    aabb: Aabb,
    position: usize,
}

#[derive(Clone, Copy)]
struct BranchEntry {
    aabb: Aabb,
    child: usize,
}

enum Node {
    Leaf(Vec<LeafEntry>),
    Internal(Vec<BranchEntry>),
}

/// Arena-backed append-only R-tree with R*-style axis/overlap splitting.
#[derive(Default)]
struct Tree {
    nodes: Vec<Node>,
    root: Option<usize>,
}

impl Tree {
    fn insert(&mut self, aabb: Aabb, position: usize) {
        let Some(mut current) = self.root else {
            self.nodes.push(Node::Leaf(vec![LeafEntry { aabb, position }]));
            self.root = Some(0);
            return;
        };
        let mut path = Vec::new();
        loop {
            match &self.nodes[current] {
                Node::Leaf(_) => break,
                Node::Internal(children) => {
                    let mut best = 0;
                    let mut best_key = (f64::INFINITY, f64::INFINITY);
                    for (slot, child) in children.iter().enumerate() {
                        let area = child.aabb.area();
                        let enlargement = child.aabb.union(aabb).area() - area;
                        let key = (enlargement, area);
                        if key.0.total_cmp(&best_key.0).then_with(|| key.1.total_cmp(&best_key.1)).is_lt() {
                            best = slot;
                            best_key = key;
                        }
                    }
                    let next = children[best].child;
                    path.push((current, best));
                    current = next;
                }
            }
        }
        let split = match &mut self.nodes[current] {
            Node::Leaf(entries) => {
                entries.push(LeafEntry { aabb, position });
                if entries.len() <= MAX_ENTRIES {
                    None
                } else {
                    let (left_box, right_entries, right_box) = split_entries(entries, |entry| entry.aabb);
                    Some((left_box, Node::Leaf(right_entries), right_box))
                }
            }
            Node::Internal(_) => return,
        };
        let Some((mut left_box, right_node, mut right_box)) = split else {
            for (parent, slot) in path.into_iter().rev() {
                if let Node::Internal(children) = &mut self.nodes[parent] {
                    children[slot].aabb = children[slot].aabb.union(aabb);
                }
            }
            return;
        };
        let mut right_idx = self.nodes.len();
        self.nodes.push(right_node);
        while let Some((parent, slot)) = path.pop() {
            let next_split = match &mut self.nodes[parent] {
                Node::Internal(children) => {
                    children[slot].aabb = left_box;
                    children.push(BranchEntry { aabb: right_box, child: right_idx });
                    if children.len() <= MAX_ENTRIES {
                        None
                    } else {
                        let (lbox, right_children, rbox) = split_entries(children, |entry| entry.aabb);
                        Some((lbox, Node::Internal(right_children), rbox))
                    }
                }
                Node::Leaf(_) => return,
            };
            match next_split {
                None => {
                    let merged = left_box.union(right_box);
                    for (ancestor, ancestor_slot) in path.into_iter().rev() {
                        if let Node::Internal(children) = &mut self.nodes[ancestor] {
                            children[ancestor_slot].aabb = children[ancestor_slot].aabb.union(merged);
                        }
                    }
                    return;
                }
                Some((lbox, node, rbox)) => {
                    left_box = lbox;
                    right_box = rbox;
                    right_idx = self.nodes.len();
                    self.nodes.push(node);
                }
            }
        }
        let old_root = self.root.unwrap_or(0);
        let new_root = self.nodes.len();
        self.nodes.push(Node::Internal(vec![BranchEntry { aabb: left_box, child: old_root }, BranchEntry { aabb: right_box, child: right_idx }]));
        self.root = Some(new_root);
    }
}

fn bounds_of<T: Copy>(slice: &[T], aabb_of: impl Fn(T) -> Aabb) -> Aabb {
    let mut result = aabb_of(slice[0]);
    for &item in &slice[1..] {
        result = result.union(aabb_of(item));
    }
    result
}

/// R*-style split: pick axis with smaller perimeter sum, then split with minimal overlap and area.
fn split_entries<T: Copy>(entries: &mut Vec<T>, aabb_of: impl Fn(T) -> Aabb) -> (Aabb, Vec<T>, Aabb) {
    let len = entries.len();
    let mut order_x_lo = entries.clone();
    order_x_lo.sort_by(|&a, &b| {
        let (ba, bb) = (aabb_of(a), aabb_of(b));
        ba.min_x.total_cmp(&bb.min_x).then_with(|| ba.max_x.total_cmp(&bb.max_x))
    });
    let mut order_x_hi = entries.clone();
    order_x_hi.sort_by(|&a, &b| {
        let (ba, bb) = (aabb_of(a), aabb_of(b));
        ba.max_x.total_cmp(&bb.max_x).then_with(|| ba.min_x.total_cmp(&bb.min_x))
    });
    let mut order_y_lo = entries.clone();
    order_y_lo.sort_by(|&a, &b| {
        let (ba, bb) = (aabb_of(a), aabb_of(b));
        ba.min_y.total_cmp(&bb.min_y).then_with(|| ba.max_y.total_cmp(&bb.max_y))
    });
    let mut order_y_hi = entries.clone();
    order_y_hi.sort_by(|&a, &b| {
        let (ba, bb) = (aabb_of(a), aabb_of(b));
        ba.max_y.total_cmp(&bb.max_y).then_with(|| ba.min_y.total_cmp(&bb.min_y))
    });
    let margin_sum = |order: &[T]| -> f64 {
        let mut total = 0.;
        for k in MIN_ENTRIES..=(len - MIN_ENTRIES) {
            total += bounds_of(&order[..k], &aabb_of).half_perimeter() + bounds_of(&order[k..], &aabb_of).half_perimeter();
        }
        total
    };
    let x_margin = margin_sum(&order_x_lo) + margin_sum(&order_x_hi);
    let y_margin = margin_sum(&order_y_lo) + margin_sum(&order_y_hi);
    let candidates = if x_margin.total_cmp(&y_margin).is_le() { [&order_x_lo, &order_x_hi] } else { [&order_y_lo, &order_y_hi] };
    let mut best_order = 0usize;
    let mut best_split = MIN_ENTRIES;
    let mut best_key = (f64::INFINITY, f64::INFINITY);
    let mut best_boxes = (aabb_of(entries[0]), aabb_of(entries[0]));
    for (order_idx, order) in candidates.iter().enumerate() {
        for k in MIN_ENTRIES..=(len - MIN_ENTRIES) {
            let lbox = bounds_of(&order[..k], &aabb_of);
            let rbox = bounds_of(&order[k..], &aabb_of);
            let key = (lbox.overlap_area(rbox), lbox.area() + rbox.area());
            if key.0.total_cmp(&best_key.0).then_with(|| key.1.total_cmp(&best_key.1)).is_lt() {
                best_order = order_idx;
                best_split = k;
                best_key = key;
                best_boxes = (lbox, rbox);
            }
        }
    }
    let chosen = candidates[best_order];
    entries.clear();
    entries.extend_from_slice(&chosen[..best_split]);
    let right = chosen[best_split..].to_vec();
    (best_boxes.0, right, best_boxes.1)
}

/// Single-layer items stay on their own layer tree; multi-layer items share the spanning tree.
#[derive(Default)]
pub(in crate::board) struct Index {
    single: BTreeMap<Uuid, Tree>,
    spanning: Tree,
    version: u64,
}

impl Index {
    pub(in crate::board) fn new() -> Self {
        Self::default()
    }

    /// Insert one original or already-approved envelope with its physical layers and local position.
    pub(in crate::board) fn insert(&mut self, contour: &Contour, layers: &[Uuid], position: usize) {
        if layers.is_empty() {
            return;
        }
        self.version = self.version.wrapping_add(1);
        let aabb = Aabb::from_contour(contour, 0.);
        if let [layer] = layers {
            self.single.entry(*layer).or_default().insert(aabb, position);
        } else {
            self.spanning.insert(aabb, position);
        }
    }

    /// Free at most `budget` arena nodes or emptied layer trees, returning the unused budget.
    /// Each node owns one entry list, so a freed node is one deallocation. A live cursor is
    /// invalidated, since a released tree is no longer searchable.
    pub(in crate::board) fn release(&mut self, mut budget: usize) -> usize {
        self.version = self.version.wrapping_add(1);
        self.spanning.root = None;
        while budget > 0 {
            if self.spanning.nodes.pop().is_some() {
                budget -= 1;
                continue;
            }
            let Some(mut tree) = self.single.first_entry() else { break };
            tree.get_mut().root = None;
            if tree.get_mut().nodes.pop().is_none() {
                tree.remove();
            }
            budget -= 1;
        }
        budget
    }
}

pub(in crate::board) enum Hit {
    Pending,
    Candidate(usize),
    Done,
}

enum Target {
    Single(Uuid),
    Spanning,
    Done,
}

/// Resumable O(1)-step cursor storing only arena node indices and slot offsets.
/// Mutating the index while a cursor is live invalidates it via the version check.
pub(in crate::board) struct Search {
    version: u64,
    area: Aabb,
    target: Target,
    stack: Vec<(usize, usize)>,
    seeded: bool,
}

impl Search {
    pub(in crate::board) fn new(index: &Index, contour: &Contour, layer: Uuid, margin: f64) -> Self {
        let target = if index.single.contains_key(&layer) { Target::Single(layer) } else { Target::Spanning };
        Self { version: index.version, area: Aabb::from_contour(contour, margin), target, stack: Vec::new(), seeded: false }
    }

    fn advance_target(&mut self) -> Hit {
        self.seeded = false;
        self.stack.clear();
        self.target = match self.target {
            Target::Single(_) => Target::Spanning,
            Target::Spanning | Target::Done => Target::Done,
        };
        if matches!(self.target, Target::Done) { Hit::Done } else { Hit::Pending }
    }

    /// Inspect at most one child entry or pop one exhausted node in O(1) time.
    pub(in crate::board) fn next(&mut self, index: &Index) -> Result<Hit, CommandError> {
        if self.version != index.version {
            return Err(CommandError::Unavailable("teardrop clearance index changed during a probe".into()));
        }
        let tree = match self.target {
            Target::Single(layer) => {
                index.single.get(&layer).ok_or_else(|| CommandError::Unavailable("teardrop clearance layer index disappeared".into()))?
            }
            Target::Spanning => &index.spanning,
            Target::Done => return Ok(Hit::Done),
        };
        if !self.seeded {
            self.seeded = true;
            if let Some(root) = tree.root {
                self.stack.push((root, 0));
            } else {
                return Ok(self.advance_target());
            }
        }
        let Some((node_idx, next_slot)) = self.stack.last_mut() else {
            return Ok(self.advance_target());
        };
        let node = tree.nodes.get(*node_idx).ok_or_else(|| CommandError::Unavailable("teardrop clearance node is out of range".into()))?;
        match node {
            Node::Internal(children) => {
                if let Some(child) = children.get(*next_slot) {
                    *next_slot += 1;
                    if self.area.intersects(child.aabb) {
                        self.stack.push((child.child, 0));
                    }
                    Ok(Hit::Pending)
                } else {
                    self.stack.pop();
                    Ok(Hit::Pending)
                }
            }
            Node::Leaf(entries) => {
                if let Some(entry) = entries.get(*next_slot) {
                    *next_slot += 1;
                    Ok(if self.area.intersects(entry.aabb) { Hit::Candidate(entry.position) } else { Hit::Pending })
                } else {
                    self.stack.pop();
                    Ok(Hit::Pending)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schematic::Point;

    /// Branches, per-layer trees, spanning items and closed bounds agree with a linear oracle,
    /// including exact zero-gap tangency, unrelated-layer exclusion and live mutation refusal.
    #[test]
    fn resumed_search_matches_closed_envelope_oracle() {
        let capsule = |x, y, r| {
            let point = Point { x_nm: x, y_nm: y };
            Contour::capsule(point, point, r)
        };
        let layer_a = Uuid::from_u128(1);
        let layer_b = Uuid::from_u128(2);
        let objects: Vec<_> = (0..512)
            .map(|i| {
                let shape = capsule(i % 32 * 100, i / 32 * 100, if i % 13 == 0 { 18.5 } else { 5. });
                let layers = match i % 5 {
                    0 => vec![layer_a, layer_b],
                    1 => vec![layer_b],
                    _ => vec![layer_a],
                };
                (shape, layers)
            })
            .collect();
        let mut index = Index::new();
        for (i, (item, layers)) in objects.iter().enumerate() {
            index.insert(item, layers, i);
        }
        // Empty-layer entry is ignored; extra staged obstacle on layer_a touches x=400 exactly.
        index.insert(&capsule(400, 400, 5.), &[], 99_999);
        let extra = (capsule(405, 400, 5.), vec![layer_a]);
        index.insert(&extra.0, &extra.1, objects.len());

        for (x, y, margin, query_layer) in [
            (400, 400, 0., layer_a),
            (193, 300, 0., layer_a),
            (350, 400, 45., layer_a),
            (3150, 1500, 100., layer_a),
            (-1000, -1000, 50., layer_a),
            (400, 400, 10., layer_b),
        ] {
            let probe = capsule(x, y, 0.);
            let mut search = Search::new(&index, &probe, query_layer, margin);
            let mut actual = Vec::new();
            let mut visits = 0;
            loop {
                visits += 1;
                assert!(visits < 256, "local search did not prune unrelated branches: {visits}");
                match search.next(&index).unwrap() {
                    Hit::Pending => (),
                    Hit::Done => break,
                    Hit::Candidate(i) => actual.push(i),
                }
            }
            actual.sort_unstable();
            let expected: Vec<_> = objects
                .iter()
                .chain([&extra])
                .enumerate()
                .filter_map(|(i, (item, layers))| {
                    let [a, b, c, d] = item.bounds();
                    (layers.contains(&query_layer)
                        && x as f64 >= a - margin
                        && x as f64 <= c + margin
                        && y as f64 >= b - margin
                        && y as f64 <= d + margin)
                        .then_some(i)
                })
                .collect();
            assert_eq!(actual, expected);
            if (x, y, margin, query_layer) == (400, 400, 0., layer_a) {
                assert!(actual.contains(&objects.len()));
            }
        }

        // Mutating the index while a cursor is live must fail explicitly rather than read stale nodes.
        let probe = capsule(400, 400, 0.);
        let mut stale = Search::new(&index, &probe, layer_a, 10.);
        let _ = stale.next(&index).unwrap();
        index.insert(&capsule(500, 500, 5.), &[layer_a], objects.len() + 1);
        assert!(matches!(stale.next(&index), Err(CommandError::Unavailable(_))));
    }
}
