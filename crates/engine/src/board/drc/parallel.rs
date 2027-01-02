//! Optional limits on how long two nets may run side by side, shared by the synchronous checker
//! and the resumable job.
//!
//! Only tracks and arcs count, each on one net. A stretch of one track is side by side with
//! another track when it faces it, runs within 45° of its direction and their copper edges are
//! closer than the rule's gap, measured in the plane of the board. For neighbouring copper
//! layers the same distance is measured as if both were on one layer. The stretches of a pair of
//! nets add up per layer or pair of layers, counted once where several tracks cover them.
//!
//! This is a limit on geometry. It estimates no coupling or crosstalk.
pub(super) mod path;

use self::path::{Coverage, CoverageBuilder, Path};
use super::{Findings, Kind, Point, ShortNet, Violation, mm};
use crate::board::{
    arc::geometry::ArcGeometry,
    clearance::{BoardGeometry, index::Tree},
    rules::{ParallelLayers, ParallelRun},
    view::BoardView,
};
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::{Bound, Range},
    vec::IntoIter,
};
use uuid::Uuid;

/// Float noise allowed when comparing distances and lengths, so equality passes a rule.
const EPSILON_NM: f64 = 0.01;

/// Maximum work units (piece scans, candidate queries, or piece-pair/limit measurements)
/// performed between cancellation checks in [`PairAnalysisStepper`] and [`NetViolationsStepper`].
pub(in crate::board) const PAIR_ANALYSIS_CANCEL_BATCH: usize = 256;

/// Returned when a cooperative cancellation flag stops parallel-run analysis mid-flight.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::board) struct AnalysisCanceled;

/// The centreline of one track or arc.
#[derive(Clone, Copy)]
struct Piece {
    /// Snapshot-local net membership.
    net: usize,
    /// Position in the copper stack, from the front.
    layer: usize,
    path: Path,
    half: f64,
    /// The geometry object it belongs to.
    item: usize,
}

impl Piece {
    /// Bounds of the copper, without the round ends' extra reach beyond its half width.
    fn bounds(&self) -> [f64; 4] {
        self.path.bounds(self.half)
    }

    /// The stretches of this centreline that face `other` with less than `gap` between their
    /// copper edges, and the smallest gap there.
    fn faces(&self, other: &Self, gap: f64) -> Option<(Vec<[f64; 2]>, f64)> {
        let halves = self.half + other.half;
        let (stretches, nearest) = self.path.facing(&other.path, gap + halves - EPSILON_NM)?;
        Some((stretches, (nearest - halves).max(0.)))
    }
}

/// A saved limit with its lengths as floats.
struct Limit {
    index: usize,
    classes: [Option<Uuid>; 2],
    layers: ParallelLayers,
    gap: f64,
    length: f64,
}

/// Stretches found for one limit, one other net and one layer or pair of layers.
#[derive(Default)]
struct Runs {
    /// Stretches along the inspected net, then along the other one: piece, from, to.
    stretches: [Vec<(usize, [f64; 2])>; 2],
    gap: Option<f64>,
}

/// Limit, other net, and the copper stack positions of the two layers, upper one first. Either
/// net may be on either layer.
type Key = (usize, usize, usize, usize);

/// A resumable pass. Each step spends a bounded number of work units on candidate queries, pair
/// measurements and findings; without a limit it finishes on its first step with no findings.
///
/// Nets are inspected one at a time, each against the nets after it. Only the inspected net's
/// stretches are held, and they are reported before the next net starts.
pub(super) struct ParallelCheck {
    limits: Vec<Limit>,
    /// Ordered by net.
    pieces: Vec<Piece>,
    /// Per copper layer: its pieces, and a bounds index over them.
    layers: Vec<(Vec<usize>, Tree)>,
    /// The widest gap on one layer and between neighbouring ones, when a limit uses them.
    reach: [Option<f64>; 2],
    classes: BTreeMap<usize, BTreeSet<Uuid>>,
    /// Both orders of each differential pair's nets; its members are meant to run together.
    pairs: BTreeSet<(usize, usize)>,
    /// Limits that could not be checked, still to report.
    unavailable: IntoIter<(usize, String)>,
    next: usize,
    candidates: Option<IntoIter<usize>>,
    runs: BTreeMap<Key, Runs>,
}

impl ParallelCheck {
    /// Capture the tracks and arcs on one net, their classes and the differential pairs. With no
    /// limit nothing is collected or indexed.
    pub(super) fn new(
        view: BoardView<'_>,
        geometry: &BoardGeometry,
        context: Option<&crate::board::class_rules::Context>,
        rules: &[ParallelRun],
    ) -> Self {
        let mut unavailable = Vec::new();
        let limits: Vec<_> = rules
            .iter()
            .enumerate()
            .filter(|(index, rule)| {
                let known = rule.classes.iter().flatten().all(|class| view.net_class_name(*class).is_some());
                if !known {
                    unavailable.push((*index, format!("Parallel run limit {} was not checked: its net class no longer exists", index + 1)));
                }
                known
            })
            .map(|(index, rule)| Limit { index, classes: rule.classes, layers: rule.layers, gap: rule.gap_nm as f64, length: rule.length_nm as f64 })
            .collect();
        let reach = widest_reach(&limits);
        let order = view.setup().map(crate::board::padstack::copper_order).unwrap_or_default();
        let mut classes = BTreeMap::<usize, BTreeSet<Uuid>>::new();
        let mut pieces = Vec::new();
        if !limits.is_empty() {
            let mut add = |item: usize, layer: Uuid, width_nm: i64, path: Path| {
                let (Some(object), Some(layer)) = (geometry.items.get(item), order.iter().position(|id| *id == layer)) else { return };
                let [net] = object.intended_nets[..] else { return };
                if let Some(policy) = context.and_then(|context| context.object(item)) {
                    classes.entry(net).or_default().extend(policy.bindings.iter().map(|binding| binding.class));
                }
                pieces.push(Piece { net, layer, path, half: width_nm as f64 / 2., item });
            };
            let tracks = geometry.lands.len();
            for (index, track) in view.tracks().iter().enumerate() {
                if track.start != track.end {
                    add(tracks + index, track.layer, track.width_nm, Path::Line(track.start, track.end));
                }
            }
            let arcs = tracks + view.tracks().len() + view.vias().len();
            for (index, arc) in view.arc_tracks().iter().enumerate() {
                if let Ok(shape) = ArcGeometry::from_track(arc) {
                    add(arcs + index, arc.layer, arc.width_nm, Path::Arc(shape));
                }
            }
            pieces.sort_by_key(|piece| piece.net);
        }
        let all: Vec<usize> = (0..pieces.len()).collect();
        let layers = build_layer_trees(order.len(), &pieces, &all);
        let pairs = if pieces.is_empty() { BTreeSet::new() } else { pair_memberships(view) };
        Self { limits, pieces, layers, reach, classes, pairs, unavailable: unavailable.into_iter(), next: 0, candidates: None, runs: BTreeMap::new() }
    }

    /// Track pieces this pass inspects, for progress reporting.
    pub(super) fn len(&self) -> usize {
        self.pieces.len()
    }

    /// Track pieces already inspected, for progress reporting.
    pub(super) fn done(&self) -> usize {
        self.next
    }

    /// Spend up to `budget` work units, returning true once every net has been inspected and
    /// every finding pushed. A candidate query, a measurement and the evaluation of one pair of
    /// nets each cost one unit; unfinished work carries over between steps, and the findings do
    /// not depend on the budget. A zero budget does no work.
    pub(super) fn step(&mut self, view: BoardView<'_>, geometry: &BoardGeometry, budget: usize, found: &mut Findings) -> bool {
        self.advance(view, geometry, budget, &mut |_, finding| found.push(finding))
    }

    /// [`Self::step`], handing each finding to `emit` with the run it is about, or `None` for a
    /// limit that could not be checked.
    fn advance(
        &mut self,
        view: BoardView<'_>,
        geometry: &BoardGeometry,
        budget: usize,
        emit: &mut dyn FnMut(Option<(usize, Key)>, Violation),
    ) -> bool {
        for _ in 0..budget {
            if let Some((index, message)) = self.unavailable.next() {
                let finding = Violation {
                    origin: super::Origin::Parallel(index),
                    kind: Kind::ParallelRunUnavailable,
                    message,
                    at: Point { x_nm: 0, y_nm: 0 },
                    items: Vec::new(),
                    clearance: None,
                    nets: Vec::new(),
                    measure: None,
                };
                emit(None, finding);
                continue;
            }
            if let Some(candidates) = &mut self.candidates {
                match candidates.next() {
                    Some(other) => self.measure(self.next, other),
                    None => {
                        self.candidates = None;
                        self.next += 1;
                    }
                }
                continue;
            }
            let current = self.pieces.get(self.next).copied();
            let finished = self.next.checked_sub(1).map(|last| self.pieces[last].net).filter(|net| current.is_none_or(|piece| piece.net != *net));
            if let Some(net) = finished
                && let Some((key, runs)) = self.runs.pop_first()
            {
                if let Some(finding) = self.finding(view, geometry, net, key, &runs) {
                    emit(Some((net, key)), finding);
                }
                continue;
            }
            let Some(piece) = current else { return true };
            let near: Vec<_> =
                layer_candidates(&self.layers, piece, self.reach).into_iter().filter(|other| self.pieces[*other].net > piece.net).collect();
            self.candidates = Some(near.into_iter());
        }
        false
    }

    /// Whether `limit` covers these two nets, in either order.
    fn covers(&self, limit: &Limit, nets: [usize; 2]) -> bool {
        limit_covers(&self.classes, limit, nets)
    }

    /// Add the stretches two pieces of different nets share under every limit that covers them.
    fn measure(&mut self, a: usize, b: usize) {
        let (first, second) = (self.pieces[a], self.pieces[b]);
        if self.pairs.contains(&(first.net, second.net)) {
            return;
        }
        let layers = if first.layer == second.layer { ParallelLayers::Same } else { ParallelLayers::Neighboring };
        for index in 0..self.limits.len() {
            let limit = &self.limits[index];
            if limit.layers != layers || !self.covers(limit, [first.net, second.net]) {
                continue;
            }
            let sides = [(a, first.faces(&second, limit.gap)), (b, second.faces(&first, limit.gap))];
            for (side, (piece, facing)) in sides.into_iter().enumerate() {
                let Some((stretches, gap)) = facing else { continue };
                let key = (index, second.net, first.layer.min(second.layer), first.layer.max(second.layer));
                let runs = self.runs.entry(key).or_default();
                runs.stretches[side].extend(stretches.into_iter().map(|stretch| (piece, stretch)));
                runs.gap = Some(runs.gap.map_or(gap, |known| known.min(gap)));
            }
        }
    }

    /// Judge one pair of nets on one layer or pair of layers. The run is the longer of the two
    /// nets' own covered lengths, and the marker is the middle of the longest unbroken stretch.
    fn finding(&self, view: BoardView<'_>, geometry: &BoardGeometry, net: usize, key: Key, runs: &Runs) -> Option<Violation> {
        let (index, other, upper, lower) = key;
        let limit = self.limits.get(index)?;
        let (covered, length, noise, _) = evaluate_runs(&self.pieces, runs);
        if length <= limit.length + noise {
            return None;
        }
        let ([x, y], _) = covered.iter().filter_map(Coverage::longest).max_by(|(_, a), (_, b)| a.total_cmp(b))?;
        let at = Point { x_nm: x.round() as i64, y_nm: y.round() as i64 };
        let items: BTreeSet<_> =
            runs.stretches.iter().flatten().filter_map(|(piece, _)| Some(geometry.items.get(self.pieces.get(*piece)?.item)?.name.clone())).collect();
        let nets = [net, other].map(|net| ShortNet {
            net,
            name: view.net_membership_name(net).unwrap_or_default(),
            terminals: Vec::new(),
            pads: Vec::new(),
            network: None,
        });
        let name = |net: &ShortNet| if net.name.is_empty() { "An unnamed net".to_owned() } else { net.name.clone() };
        let order = view.setup().map(crate::board::padstack::copper_order).unwrap_or_default();
        let layer = |index: usize| {
            let id = order.get(index);
            view.setup()
                .and_then(|setup| setup.layers().iter().find(|layer| Some(&layer.id) == id))
                .map_or_else(String::new, |layer| layer.name.clone())
        };
        let place = if upper == lower { layer(upper) } else { format!("{} and {}", layer(upper), layer(lower)) };
        let gap = runs.gap.unwrap_or_default();
        let nearest = if gap > 0. || upper == lower { format!("{} apart at the closest", mm(gap)) } else { "overlapping".to_owned() };
        Some(Violation {
            origin: super::Origin::Parallel(limit.index),
            kind: Kind::ParallelRun,
            message: format!(
                "{} and {} run side by side for {} on {place}, {nearest}; nets closer than {} may do so for {}",
                name(&nets[0]),
                name(&nets[1]),
                mm(length),
                mm(limit.gap),
                mm(limit.length)
            ),
            at,
            items: items.into_iter().collect(),
            clearance: None,
            nets: nets.into(),
            measure: Some(super::Measure { gap_limit: Some(limit.gap.round() as i64), ..super::Measure::new(length, limit.length.round() as i64) }),
        })
    }
}

/// One run: the inspected net, then the limit, the other net and the two layers.
pub(in crate::board) type RunId = (usize, (usize, usize, usize, usize));

/// Runs longer than a saved limit allows.
pub(in crate::board) type LongRuns = BTreeMap<RunId, Violation>;

/// Every parallel run over its limit, yielding between bounded steps. Track widths come from
/// `view`, so a caller that changes only widths can reuse the `geometry` of the board it started from.
pub(in crate::board) async fn long_runs(
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    context: Option<&crate::board::class_rules::Context>,
    rules: &[ParallelRun],
) -> LongRuns {
    let mut check = ParallelCheck::new(view, geometry, context, rules);
    let mut runs = BTreeMap::new();
    while !check.advance(view, geometry, 64, &mut |run, finding| {
        if let Some(run) = run {
            runs.insert(run, finding);
        }
    }) {
        crate::board::work::yield_unit().await;
    }
    runs
}

/// Runs added, lengthened or extended to new contributors. The checker emits sorted item IDs.
pub(in crate::board) fn worse_runs(before: &LongRuns, after: &LongRuns) -> Vec<RunId> {
    let length = |finding: &Violation| finding.measure.map_or(0, |measure| measure.value);
    after
        .iter()
        // Already rounded to nanometres: any extra allowance would accumulate on repeat.
        .filter(|(run, finding)| {
            let Some(old) = before.get(run) else { return true };
            length(finding) > length(old) || finding.items.iter().any(|item| old.items.binary_search(item).is_err())
        })
        .map(|(&run, _)| run)
        .collect()
}

/// Widest gap on one layer and between neighbouring layers across `limits`.
fn widest_reach<'a>(limits: impl IntoIterator<Item = &'a Limit>) -> [Option<f64>; 2] {
    let mut same: Option<f64> = None;
    let mut neighboring: Option<f64> = None;
    for limit in limits {
        let slot = match limit.layers {
            ParallelLayers::Same => &mut same,
            ParallelLayers::Neighboring => &mut neighboring,
        };
        *slot = Some(slot.map_or(limit.gap, |known| known.max(limit.gap)));
    }
    [same, neighboring]
}

/// Build one spatial [`Tree`] per copper layer over the selected `indices` into `pieces`.
fn build_layer_trees(layer_count: usize, pieces: &[Piece], indices: &[usize]) -> Vec<(Vec<usize>, Tree)> {
    let mut by_layer: Vec<Vec<usize>> = vec![Vec::new(); layer_count];
    for &index in indices {
        if let Some(bucket) = by_layer.get_mut(pieces[index].layer) {
            bucket.push(index);
        }
    }
    by_layer
        .into_iter()
        .map(|own| {
            let tree = Tree::new(own.iter().map(|&index| pieces[index].bounds()).collect());
            (own, tree)
        })
        .collect()
}

/// Query spatial candidates on `piece`'s layer (for `Same`) and adjacent copper layers (for
/// `Neighboring`) using [`ParallelCheck`]'s per-layer bounds trees.
fn layer_candidates(layers: &[(Vec<usize>, Tree)], piece: Piece, reach: [Option<f64>; 2]) -> Vec<usize> {
    let [same, neighboring] = reach;
    let beside = [piece.layer.checked_sub(1), piece.layer.checked_add(1)].into_iter().flatten().map(|layer| (layer, neighboring));
    std::iter::once((piece.layer, same))
        .chain(beside)
        .filter_map(|(layer, reach)| Some((layers.get(layer)?, reach?)))
        .flat_map(|((own, tree), reach)| tree.candidates(piece.bounds(), reach).into_iter().map(|index| own[index]))
        .collect()
}

/// Whether `limit` covers these two nets, in either order.
fn limit_covers(classes: &BTreeMap<usize, BTreeSet<Uuid>>, limit: &Limit, nets: [usize; 2]) -> bool {
    let member = |class: Option<Uuid>, net: usize| class.is_none_or(|class| classes.get(&net).is_some_and(|own| own.contains(&class)));
    let [a, b] = limit.classes;
    (member(a, nets[0]) && member(b, nets[1])) || (member(b, nets[0]) && member(a, nets[1]))
}

/// Whether at least one class slot of `limit` can match `net`.
fn limit_can_cover_net(classes: &BTreeMap<usize, BTreeSet<Uuid>>, limit: &Limit, net: usize) -> bool {
    let member = |class: Option<Uuid>| class.is_none_or(|class| classes.get(&net).is_some_and(|own| own.contains(&class)));
    member(limit.classes[0]) || member(limit.classes[1])
}

/// Evaluate one pair's accumulated stretches with [`Coverage`]: returns
/// `(covered, length, noise, [net0, net1])` where `covered` is each net's coverage and `length` is the longer of the two nets' covered lengths, matching [`ParallelCheck::finding`].
fn evaluate_runs(pieces: &[Piece], runs: &Runs) -> ([Coverage; 2], f64, f64, [f64; 2]) {
    let covered = runs.stretches.each_ref().map(|stretches| {
        let placed = stretches.iter().filter_map(|(piece, stretch)| pieces.get(*piece).map(|piece| (piece.layer, piece.path, *stretch)));
        Coverage::new(placed)
    });
    let [own, others] = covered.each_ref().map(Coverage::length);
    let (length, noise) = if others.0 > own.0 { others } else { own };
    (covered, length, noise, [own.0, others.0])
}

trait PairObserver {
    #[cfg(test)]
    fn on_cancel_check(&mut self) {}
    fn on_piece_scan(&mut self) {}
    fn on_index_work(&mut self) {}
    fn on_candidate_pair(&mut self) {}
    fn on_limit_measurement(&mut self) {}
}

struct NoopObserver;
impl PairObserver for NoopObserver {}

const BVH_NODE_SIZE: usize = 16;

fn near_bounds(a: [f64; 4], b: [f64; 4], clearance: f64) -> bool {
    a[0] - clearance <= b[2] && a[2] + clearance >= b[0] && a[1] - clearance <= b[3] && a[3] + clearance >= b[1]
}

fn union_bounds(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

fn spread_bits(v: u16) -> u32 {
    let mut x = u32::from(v);
    x = (x | (x << 8)) & 0x00FF_00FF;
    x = (x | (x << 4)) & 0x0F0F_0F0F;
    x = (x | (x << 2)) & 0x3333_3333;
    (x | (x << 1)) & 0x5555_5555
}

fn morton_code(bounds: [f64; 4], bbox: [f64; 4]) -> u32 {
    let cx = (bounds[0] + bounds[2]) * 0.5;
    let cy = (bounds[1] + bounds[3]) * 0.5;
    let dx = bbox[2] - bbox[0];
    let dy = bbox[3] - bbox[1];
    let nx = if dx > 0. { ((cx - bbox[0]) / dx).clamp(0., 1.) } else { 0. };
    let ny = if dy > 0. { ((cy - bbox[1]) / dy).clamp(0., 1.) } else { 0. };
    let qx = (nx * 65535.).round() as u16;
    let qy = (ny * 65535.).round() as u16;
    spread_bits(qx) | (spread_bits(qy) << 1)
}

#[derive(Clone, Copy)]
struct BvhItem {
    piece_idx: usize,
    bounds: [f64; 4],
    morton: u32,
}

#[derive(Clone, Copy)]
struct BvhNode {
    bounds: [f64; 4],
    start: usize,
    end: usize,
    is_leaf: bool,
}

/// Resumably built and resumably queried per-layer bounding volume hierarchy.
#[derive(Default)]
struct BvhTree {
    items: Vec<BvhItem>,
    nodes: Vec<BvhNode>,
}

/// Incremental Morton-ordered bottom-up BVH builder: charges one unit per bounds evaluation,
/// Morton key, merge-sort element move, and node child addition.
enum BvhBuilder {
    Bounds {
        own: Vec<usize>,
        idx: usize,
        items: Vec<BvhItem>,
        bbox: [f64; 4],
    },
    Keys {
        items: Vec<BvhItem>,
        idx: usize,
        bbox: [f64; 4],
    },
    Sort {
        items: Vec<BvhItem>,
        scratch: Vec<BvhItem>,
        width: usize,
        run_start: usize,
        i: usize,
        j: usize,
        mid: usize,
        end: usize,
    },
    PackLeaves {
        items: Vec<BvhItem>,
        nodes: Vec<BvhNode>,
        idx: usize,
        group_start: usize,
        group_bounds: [f64; 4],
    },
    PackInternal {
        items: Vec<BvhItem>,
        nodes: Vec<BvhNode>,
        level_start: usize,
        level_end: usize,
        idx: usize,
        group_start: usize,
        group_bounds: [f64; 4],
    },
}

impl BvhBuilder {
    fn new(own: Vec<usize>) -> Self {
        let cap = own.len();
        Self::Bounds { own, idx: 0, items: Vec::with_capacity(cap), bbox: [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY] }
    }

    fn step(&mut self, pieces: &[Piece], remaining: &mut usize, observer: &mut impl PairObserver) -> Option<BvhTree> {
        while *remaining > 0 {
            match self {
                Self::Bounds { own, idx, items, bbox } => {
                    if own.is_empty() {
                        return Some(BvhTree::default());
                    }
                    while *remaining > 0 && *idx < own.len() {
                        *remaining -= 1;
                        observer.on_index_work();
                        let piece_idx = own[*idx];
                        let bounds = pieces[piece_idx].bounds();
                        *bbox = union_bounds(*bbox, bounds);
                        items.push(BvhItem { piece_idx, bounds, morton: 0 });
                        *idx += 1;
                    }
                    if *idx >= own.len() {
                        let items = std::mem::take(items);
                        let bbox = *bbox;
                        *self = Self::Keys { items, idx: 0, bbox };
                    }
                }
                Self::Keys { items, idx, bbox } => {
                    while *remaining > 0 && *idx < items.len() {
                        *remaining -= 1;
                        observer.on_index_work();
                        items[*idx].morton = morton_code(items[*idx].bounds, *bbox);
                        *idx += 1;
                    }
                    if *idx >= items.len() {
                        let items = std::mem::take(items);
                        let n = items.len();
                        if n <= 1 {
                            *self = Self::PackLeaves { items, nodes: Vec::with_capacity(1), idx: 0, group_start: 0, group_bounds: [0.; 4] };
                        } else {
                            let scratch = Vec::with_capacity(n);
                            *self = Self::Sort { items, scratch, width: 1, run_start: 0, i: 0, j: 1, mid: 1, end: 2.min(n) };
                        }
                    }
                }
                Self::Sort { items, scratch, width, run_start, i, j, mid, end } => {
                    let n = items.len();
                    while *remaining > 0 {
                        if *i < *mid && (*j >= *end || items[*i].morton <= items[*j].morton) {
                            *remaining -= 1;
                            observer.on_index_work();
                            scratch.push(items[*i]);
                            *i += 1;
                        } else if *j < *end {
                            *remaining -= 1;
                            observer.on_index_work();
                            scratch.push(items[*j]);
                            *j += 1;
                        } else {
                            *run_start = *end;
                            if *run_start < n {
                                *mid = (*run_start + *width).min(n);
                                *end = (*run_start + *width * 2).min(n);
                                *i = *run_start;
                                *j = *mid;
                            } else {
                                std::mem::swap(items, scratch);
                                scratch.clear();
                                *width *= 2;
                                if *width >= n {
                                    let items = std::mem::take(items);
                                    let cap = items.len().div_ceil(BVH_NODE_SIZE) * 2;
                                    *self = Self::PackLeaves { items, nodes: Vec::with_capacity(cap), idx: 0, group_start: 0, group_bounds: [0.; 4] };
                                    break;
                                }
                                *run_start = 0;
                                *mid = (*width).min(n);
                                *end = (*width * 2).min(n);
                                *i = 0;
                                *j = *mid;
                            }
                        }
                    }
                }
                Self::PackLeaves { items, nodes, idx, group_start, group_bounds } => {
                    while *remaining > 0 && *idx < items.len() {
                        *remaining -= 1;
                        observer.on_index_work();
                        let b = items[*idx].bounds;
                        if *idx == *group_start {
                            *group_bounds = b;
                        } else {
                            *group_bounds = union_bounds(*group_bounds, b);
                        }
                        *idx += 1;
                        if *idx - *group_start == BVH_NODE_SIZE || *idx == items.len() {
                            nodes.push(BvhNode { bounds: *group_bounds, start: *group_start, end: *idx, is_leaf: true });
                            *group_start = *idx;
                        }
                    }
                    if *idx >= items.len() {
                        let items = std::mem::take(items);
                        let nodes = std::mem::take(nodes);
                        let level_end = nodes.len();
                        if level_end <= 1 {
                            return Some(BvhTree { items, nodes });
                        }
                        *self = Self::PackInternal { items, nodes, level_start: 0, level_end, idx: 0, group_start: 0, group_bounds: [0.; 4] };
                    }
                }
                Self::PackInternal { items, nodes, level_start, level_end, idx, group_start, group_bounds } => {
                    while *remaining > 0 && *idx < *level_end {
                        *remaining -= 1;
                        observer.on_index_work();
                        let b = nodes[*idx].bounds;
                        if *idx == *group_start {
                            *group_bounds = b;
                        } else {
                            *group_bounds = union_bounds(*group_bounds, b);
                        }
                        *idx += 1;
                        if *idx - *group_start == BVH_NODE_SIZE || *idx == *level_end {
                            nodes.push(BvhNode { bounds: *group_bounds, start: *group_start, end: *idx, is_leaf: false });
                            *group_start = *idx;
                        }
                    }
                    if *idx >= *level_end {
                        let new_start = *level_end;
                        let new_end = nodes.len();
                        if new_end - new_start <= 1 {
                            return Some(BvhTree { items: std::mem::take(items), nodes: std::mem::take(nodes) });
                        }
                        *level_start = new_start;
                        *level_end = new_end;
                        *idx = new_start;
                        *group_start = new_start;
                    }
                }
            }
        }
        None
    }
}

enum BvhQueryStep {
    Hit(usize),
    Pending,
    Done,
}

/// Incremental spatial query across a piece's own layer and adjacent layers.
/// Charges one unit per visited BVH node or leaf item without collecting all hits at once.
struct LayerBvhQuery {
    targets: [(usize, f64); 3],
    target_len: usize,
    target_idx: usize,
    initialized_target: bool,
    stack: Vec<usize>,
    leaf_range: Range<usize>,
}

impl LayerBvhQuery {
    fn new(layer: usize, layer_count: usize, reach: [Option<f64>; 2]) -> Self {
        let mut targets = [(0, 0.); 3];
        let mut target_len = 0;
        let [same, neighboring] = reach;
        if let Some(r) = same
            && layer < layer_count
        {
            targets[target_len] = (layer, r);
            target_len += 1;
        }
        if let Some(r) = neighboring {
            if let Some(above) = layer.checked_sub(1)
                && above < layer_count
            {
                targets[target_len] = (above, r);
                target_len += 1;
            }
            if layer + 1 < layer_count {
                targets[target_len] = (layer + 1, r);
                target_len += 1;
            }
        }
        Self { targets, target_len, target_idx: 0, initialized_target: false, stack: Vec::new(), leaf_range: 0..0 }
    }

    fn next_hit(&mut self, layers: &[BvhTree], query_bounds: [f64; 4], remaining: &mut usize) -> BvhQueryStep {
        while *remaining > 0 {
            if self.target_idx >= self.target_len {
                return BvhQueryStep::Done;
            }
            let (layer, reach) = self.targets[self.target_idx];
            let tree = &layers[layer];
            if !self.initialized_target {
                self.initialized_target = true;
                self.stack.clear();
                self.leaf_range = 0..0;
                if let Some(root) = tree.nodes.len().checked_sub(1) {
                    self.stack.push(root);
                }
            }
            if let Some(item_idx) = self.leaf_range.next() {
                *remaining -= 1;
                if near_bounds(query_bounds, tree.items[item_idx].bounds, reach) {
                    return BvhQueryStep::Hit(tree.items[item_idx].piece_idx);
                }
                continue;
            }
            if let Some(node_idx) = self.stack.pop() {
                *remaining -= 1;
                let node = &tree.nodes[node_idx];
                if near_bounds(query_bounds, node.bounds, reach) {
                    if node.is_leaf {
                        self.leaf_range = node.start..node.end;
                    } else {
                        self.stack.extend(node.start..node.end);
                    }
                }
                continue;
            }
            self.target_idx += 1;
            self.initialized_target = false;
        }
        BvhQueryStep::Pending
    }
}

/// Budgeted differential-pair membership builder. Fast-paths to 1 unit when the board has no
/// differential pairs; otherwise steps through terminal memberships and pair expansion.
struct PairMembershipsBuilder {
    members: BTreeMap<Uuid, BTreeSet<usize>>,
    pairs: BTreeSet<(usize, usize)>,
    phase: PairMembershipsPhase,
}

enum TerminalLookup {
    Baseline(crate::board::update::TerminalNets),
    Live(crate::Connectivity),
}

type TerminalEntries = std::collections::btree_map::IntoIter<(u64, String), Uuid>;

enum PairMembershipsPhase {
    Init,
    ResolveTerminals {
        lookup: Box<TerminalLookup>,
    },
    Terminals {
        lookup: Box<TerminalLookup>,
        entries: TerminalEntries,
    },
    ResolveIntent,
    Intent {
        entries: std::collections::btree_map::IntoIter<Uuid, usize>,
    },
    /// `last` is the member pair recorded last for the differential pair at `pair_idx`.
    Expand {
        pair_idx: usize,
        last: Option<(usize, usize)>,
    },
}

/// The member pair after `last` in ascending order, or the first one when `last` is `None`.
/// Reads the sets in place, so a net with many members costs no copy.
pub(in crate::board) fn next_member_pair(
    positive: &BTreeSet<usize>,
    negative: &BTreeSet<usize>,
    last: Option<(usize, usize)>,
) -> Option<(usize, usize)> {
    let after = |set: &BTreeSet<usize>, member: usize| set.range((Bound::Excluded(member), Bound::Unbounded)).next().copied();
    let a = match last {
        None => positive.first().copied()?,
        Some((a, b)) => match after(negative, b) {
            Some(b) => return Some((a, b)),
            None => after(positive, a)?,
        },
    };
    Some((a, negative.first().copied()?))
}

impl PairMembershipsBuilder {
    fn new() -> Self {
        Self { members: BTreeMap::new(), pairs: BTreeSet::new(), phase: PairMembershipsPhase::Init }
    }

    fn step(&mut self, view: BoardView<'_>, remaining: &mut usize) -> Option<BTreeSet<(usize, usize)>> {
        let project = view.project();
        while *remaining > 0 {
            match &mut self.phase {
                PairMembershipsPhase::Init => {
                    *remaining -= 1;
                    if project.differential_pairs().is_empty() {
                        return Some(BTreeSet::new());
                    }
                    let lookup = Box::new(match project.board.baseline.as_ref() {
                        Some(baseline) => TerminalLookup::Baseline(baseline.terminal_nets()),
                        None => TerminalLookup::Live(project.electrical_connectivity()),
                    });
                    self.phase = PairMembershipsPhase::ResolveTerminals { lookup };
                    // Each whole-project resolution is one shared call: end the step after it, so
                    // cancellation is honored before the next one.
                    *remaining = 0;
                }
                PairMembershipsPhase::ResolveTerminals { .. } => {
                    let entries = project.persistent_terminal_nets().unwrap_or_default().into_iter();
                    let resolved = std::mem::replace(&mut self.phase, PairMembershipsPhase::ResolveIntent);
                    if let PairMembershipsPhase::ResolveTerminals { lookup } = resolved {
                        self.phase = PairMembershipsPhase::Terminals { lookup, entries };
                    }
                    *remaining = 0;
                }
                PairMembershipsPhase::Terminals { lookup, entries } => {
                    while *remaining > 0 {
                        let Some(((component, terminal), net)) = entries.next() else {
                            self.phase = PairMembershipsPhase::ResolveIntent;
                            break;
                        };
                        *remaining -= 1;
                        let member = match lookup.as_ref() {
                            TerminalLookup::Baseline(accepted) => accepted.get(component, &terminal),
                            TerminalLookup::Live(graph) => project.component_terminal(component, &terminal).and_then(|t| graph.net_index_for(t)),
                        };
                        self.members.entry(net).or_default().extend(member);
                    }
                }
                PairMembershipsPhase::ResolveIntent => {
                    let entries = project.board_intent_memberships().ids.into_iter();
                    self.phase = PairMembershipsPhase::Intent { entries };
                    *remaining = 0;
                }
                PairMembershipsPhase::Intent { entries } => {
                    while *remaining > 0 {
                        let Some((net, member)) = entries.next() else {
                            self.phase = PairMembershipsPhase::Expand { pair_idx: 0, last: None };
                            break;
                        };
                        *remaining -= 1;
                        self.members.entry(net).or_default().insert(member);
                    }
                }
                PairMembershipsPhase::Expand { pair_idx, last } => {
                    let Some(pair) = project.differential_pairs().get(*pair_idx) else {
                        return Some(std::mem::take(&mut self.pairs));
                    };
                    *remaining -= 1;
                    let members = self.members.get(&pair.positive).zip(self.members.get(&pair.negative));
                    *last = members.and_then(|(positive, negative)| next_member_pair(positive, negative, *last));
                    match *last {
                        Some((a, b)) if a != b => self.pairs.extend([(a, b), (b, a)]),
                        Some(_) => {}
                        None => *pair_idx += 1,
                    }
                }
            }
        }
        None
    }
}

/// One valid saved parallel-run limit that applies to a pair of nets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::board) struct ApplicableLimit {
    pub(in crate::board) index: usize,
    pub(in crate::board) layers: ParallelLayers,
    pub(in crate::board) gap_nm: i64,
    pub(in crate::board) length_nm: i64,
}

/// One stretch of a single track or arc participating in a parallel run.
#[derive(Clone, Copy, Debug)]
pub(in crate::board) struct TrackStretch {
    /// Index into `geometry.items`.
    pub(in crate::board) item: usize,
    /// Straight track UUID, or `None` when the piece is an arc.
    pub(in crate::board) track_id: Option<Uuid>,
    /// Arc track UUID, or `None` when the piece is a straight track.
    pub(in crate::board) arc_id: Option<Uuid>,
    /// `[from_nm, to_nm]` along the track or arc centreline.
    pub(in crate::board) span: [f64; 2],
}

/// Measured parallel run for one applicable limit and one layer (or pair of neighbouring layers)
/// between the two requested nets, using the exact [`ParallelCheck`] rules.
#[derive(Clone, Debug)]
pub(in crate::board) struct LimitEvaluation {
    pub(in crate::board) limit: ApplicableLimit,
    /// Copper layer UUIDs: `[layer, layer]` for `Same`, `[upper, lower]` for `Neighboring`.
    pub(in crate::board) layer_ids: [Uuid; 2],
    /// The longer of the two nets' covered parallel lengths.
    pub(in crate::board) length_nm: f64,
    /// Smallest copper-edge distance across the facing stretches.
    pub(in crate::board) gap_nm: f64,
    /// Whether this evaluation violates the limit (`length_nm > limit.length_nm + noise_nm`).
    pub(in crate::board) violated: bool,
    /// Participating stretches for `[nets[0], nets[1]]`.
    pub(in crate::board) stretches: [Vec<TrackStretch>; 2],
}

/// Result of inspecting one pair of nets under the saved parallel-run rules.
#[derive(Clone, Debug)]
pub(in crate::board) struct PairAnalysis {
    pub(in crate::board) is_differential_pair: bool,
    pub(in crate::board) unavailable_limits: Vec<String>,
    pub(in crate::board) applicable_limits: Vec<ApplicableLimit>,
    pub(in crate::board) evaluations: Vec<LimitEvaluation>,
}

/// Work counters captured by [`analyze_pair_observed`] and [`net_violations_excluding_observed`]
/// in tests to verify spatial pruning, bounded indexing, and bounded cancellation batches.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::board) struct PairAnalysisStats {
    pub(in crate::board) piece_scans: usize,
    pub(in crate::board) index_work: usize,
    pub(in crate::board) candidate_pairs: usize,
    pub(in crate::board) limit_measurements: usize,
    pub(in crate::board) cancel_checks: usize,
}

type PairRunKey = (usize, usize, usize);

struct ActivePairEval {
    key: PairRunKey,
    runs: Runs,
    side: usize,
    stretch_idx: usize,
    builders: [CoverageBuilder; 2],
    lengths: [Option<(f64, f64)>; 2],
    out_stretches: [Vec<TrackStretch>; 2],
    stage: u8,
}

enum PairAnalysisPhase {
    InitRules {
        rule_idx: usize,
    },
    CollectTracks {
        track_idx: usize,
    },
    CollectArcs {
        arc_idx: usize,
    },
    PairMemberships {
        builder: Box<PairMembershipsBuilder>,
    },
    FilterLimits {
        idx: usize,
    },
    BucketSideB {
        next: usize,
        by_layer: Vec<Vec<usize>>,
    },
    BuildTrees {
        by_layer: IntoIter<Vec<usize>>,
        active: Option<BvhBuilder>,
        layers_b: Vec<BvhTree>,
    },
    ScanSideA {
        layers_b: Vec<BvhTree>,
        a_idx: usize,
        current_a: usize,
        query: Option<LayerBvhQuery>,
        current_b: Option<usize>,
        limit_idx: usize,
        runs_map: BTreeMap<PairRunKey, Runs>,
    },
    EvaluateRuns {
        runs_map: BTreeMap<PairRunKey, Runs>,
        active: Option<Box<ActivePairEval>>,
        evaluations: Vec<LimitEvaluation>,
    },
    Done,
}

/// Resumable parallel-run analysis for one pair of distinct nets `[net_a, net_b]`.
/// Each call to [`Self::step`] performs at most `budget` bounded units across rule setup,
/// track/arc collection, spatial index construction, candidate queries, limit measurements,
/// and run coverage evaluation.
pub(in crate::board) struct PairAnalysisStepper {
    nets: [usize; 2],
    unavailable_limits: Vec<String>,
    limits: Vec<(ApplicableLimit, Limit)>,
    order: Vec<Uuid>,
    classes: BTreeMap<usize, BTreeSet<Uuid>>,
    pieces: Vec<Piece>,
    sources: Vec<(Option<Uuid>, Option<Uuid>)>,
    is_differential_pair: bool,
    applicable: Vec<(ApplicableLimit, Limit)>,
    applicable_limits: Vec<ApplicableLimit>,
    side_a: Vec<usize>,
    side_b: Vec<usize>,
    reach: [Option<f64>; 2],
    phase: PairAnalysisPhase,
}

impl PairAnalysisStepper {
    /// Number of tracks scanned so far, only while source track collection is active.
    #[cfg(test)]
    pub(in crate::board) fn collected_tracks(&self) -> Option<usize> {
        match self.phase {
            PairAnalysisPhase::CollectTracks { track_idx } => Some(track_idx),
            _ => None,
        }
    }

    /// Persistent terminals still to charge, while the differential-pair stage is reading them.
    #[cfg(test)]
    pub(in crate::board) fn terminals_left(&self) -> Option<usize> {
        match &self.phase {
            PairAnalysisPhase::PairMemberships { builder } => match &builder.phase {
                PairMembershipsPhase::Terminals { entries, .. } => Some(entries.len()),
                _ => None,
            },
            _ => None,
        }
    }

    pub(in crate::board) fn new(nets: [usize; 2]) -> Self {
        Self {
            nets,
            unavailable_limits: Vec::new(),
            limits: Vec::new(),
            order: Vec::new(),
            classes: BTreeMap::new(),
            pieces: Vec::new(),
            sources: Vec::new(),
            is_differential_pair: false,
            applicable: Vec::new(),
            applicable_limits: Vec::new(),
            side_a: Vec::new(),
            side_b: Vec::new(),
            reach: [None, None],
            phase: PairAnalysisPhase::InitRules { rule_idx: 0 },
        }
    }

    pub(in crate::board) fn step(
        &mut self,
        view: BoardView<'_>,
        geometry: &BoardGeometry,
        context: Option<&crate::board::class_rules::Context>,
        rules: &[ParallelRun],
        budget: usize,
    ) -> Option<PairAnalysis> {
        self.step_observed(view, geometry, context, rules, budget, &mut NoopObserver)
    }

    #[allow(clippy::too_many_arguments)]
    fn add_piece(
        &mut self,
        geometry: &BoardGeometry,
        context: Option<&crate::board::class_rules::Context>,
        item: usize,
        layer: Uuid,
        width_nm: i64,
        path: Path,
        track_id: Option<Uuid>,
        arc_id: Option<Uuid>,
    ) {
        let (Some(object), Some(layer)) = (geometry.items.get(item), self.order.iter().position(|id| *id == layer)) else { return };
        let [net] = object.intended_nets[..] else { return };
        if net != self.nets[0] && net != self.nets[1] {
            return;
        }
        if let Some(policy) = context.and_then(|context| context.object(item)) {
            self.classes.entry(net).or_default().extend(policy.bindings.iter().map(|binding| binding.class));
        }
        let piece_idx = self.pieces.len();
        self.pieces.push(Piece { net, layer, path, half: width_nm as f64 / 2., item });
        self.sources.push((track_id, arc_id));
        if net == self.nets[0] {
            self.side_a.push(piece_idx);
        } else {
            self.side_b.push(piece_idx);
        }
    }

    fn finish_with(&mut self, evaluations: Vec<LimitEvaluation>) -> PairAnalysis {
        self.phase = PairAnalysisPhase::Done;
        PairAnalysis {
            is_differential_pair: self.is_differential_pair,
            unavailable_limits: std::mem::take(&mut self.unavailable_limits),
            applicable_limits: std::mem::take(&mut self.applicable_limits),
            evaluations,
        }
    }

    fn step_observed(
        &mut self,
        view: BoardView<'_>,
        geometry: &BoardGeometry,
        context: Option<&crate::board::class_rules::Context>,
        rules: &[ParallelRun],
        budget: usize,
        observer: &mut impl PairObserver,
    ) -> Option<PairAnalysis> {
        let mut remaining = budget;
        while remaining > 0 {
            match &mut self.phase {
                PairAnalysisPhase::InitRules { rule_idx } => {
                    if *rule_idx == 0 {
                        self.order = view.setup().map(crate::board::padstack::copper_order).unwrap_or_default();
                    }
                    while remaining > 0 && *rule_idx < rules.len() {
                        remaining -= 1;
                        let index = *rule_idx;
                        *rule_idx += 1;
                        let rule = &rules[index];
                        let known = rule.classes.iter().flatten().all(|class| view.net_class_name(*class).is_some());
                        if !known {
                            self.unavailable_limits.push(format!("Parallel run limit {} was not checked: its net class no longer exists", index + 1));
                            continue;
                        }
                        self.limits.push((
                            ApplicableLimit { index, layers: rule.layers, gap_nm: rule.gap_nm, length_nm: rule.length_nm },
                            Limit { index, classes: rule.classes, layers: rule.layers, gap: rule.gap_nm as f64, length: rule.length_nm as f64 },
                        ));
                    }
                    if *rule_idx >= rules.len() {
                        if rules.is_empty() {
                            remaining -= 1;
                        }
                        self.phase = PairAnalysisPhase::CollectTracks { track_idx: 0 };
                    }
                }
                PairAnalysisPhase::CollectTracks { track_idx } => {
                    let tracks = view.tracks();
                    let base = geometry.lands.len();
                    let mut idx = *track_idx;
                    while remaining > 0 && idx < tracks.len() {
                        remaining -= 1;
                        observer.on_piece_scan();
                        let track = &tracks[idx];
                        if track.start != track.end {
                            self.add_piece(
                                geometry,
                                context,
                                base + idx,
                                track.layer,
                                track.width_nm,
                                Path::Line(track.start, track.end),
                                Some(track.id),
                                None,
                            );
                        }
                        idx += 1;
                    }
                    if idx < tracks.len() {
                        self.phase = PairAnalysisPhase::CollectTracks { track_idx: idx };
                    } else {
                        self.phase = PairAnalysisPhase::CollectArcs { arc_idx: 0 };
                    }
                }
                PairAnalysisPhase::CollectArcs { arc_idx } => {
                    let arcs = view.arc_tracks();
                    let base = geometry.lands.len() + view.tracks().len() + view.vias().len();
                    let mut idx = *arc_idx;
                    while remaining > 0 && idx < arcs.len() {
                        remaining -= 1;
                        observer.on_piece_scan();
                        let arc = &arcs[idx];
                        if let Ok(shape) = ArcGeometry::from_track(arc) {
                            self.add_piece(geometry, context, base + idx, arc.layer, arc.width_nm, Path::Arc(shape), None, Some(arc.id));
                        }
                        idx += 1;
                    }
                    if idx < arcs.len() {
                        self.phase = PairAnalysisPhase::CollectArcs { arc_idx: idx };
                    } else {
                        self.phase = PairAnalysisPhase::PairMemberships { builder: Box::new(PairMembershipsBuilder::new()) };
                    }
                }
                PairAnalysisPhase::PairMemberships { builder } => {
                    let pairs = builder.step(view, &mut remaining)?;
                    self.is_differential_pair = pairs.contains(&(self.nets[0], self.nets[1]));
                    if self.is_differential_pair {
                        return Some(self.finish_with(Vec::new()));
                    }
                    self.phase = PairAnalysisPhase::FilterLimits { idx: 0 };
                }
                PairAnalysisPhase::FilterLimits { idx } => {
                    while remaining > 0 && *idx < self.limits.len() {
                        remaining -= 1;
                        let pos = *idx;
                        *idx += 1;
                        let (info, limit) = &self.limits[pos];
                        if limit_covers(&self.classes, limit, self.nets) {
                            let slot = match limit.layers {
                                ParallelLayers::Same => &mut self.reach[0],
                                ParallelLayers::Neighboring => &mut self.reach[1],
                            };
                            *slot = Some(slot.map_or(limit.gap, |known| known.max(limit.gap)));
                            self.applicable.push((
                                *info,
                                Limit { index: limit.index, classes: limit.classes, layers: limit.layers, gap: limit.gap, length: limit.length },
                            ));
                            self.applicable_limits.push(*info);
                        }
                    }
                    if *idx >= self.limits.len() {
                        self.limits.clear();
                        if self.applicable.is_empty() || self.side_a.is_empty() || self.side_b.is_empty() {
                            return Some(self.finish_with(Vec::new()));
                        }
                        let by_layer = vec![Vec::new(); self.order.len()];
                        self.phase = PairAnalysisPhase::BucketSideB { next: 0, by_layer };
                    }
                }
                PairAnalysisPhase::BucketSideB { next, by_layer } => {
                    while remaining > 0 && *next < self.side_b.len() {
                        remaining -= 1;
                        let index = self.side_b[*next];
                        if let Some(bucket) = by_layer.get_mut(self.pieces[index].layer) {
                            bucket.push(index);
                        }
                        *next += 1;
                    }
                    if *next >= self.side_b.len() {
                        let buckets = std::mem::take(by_layer);
                        self.phase = PairAnalysisPhase::BuildTrees {
                            by_layer: buckets.into_iter(),
                            active: None,
                            layers_b: Vec::with_capacity(self.order.len()),
                        };
                    }
                }
                PairAnalysisPhase::BuildTrees { by_layer, active, layers_b } => {
                    while remaining > 0 {
                        if let Some(builder) = active.as_mut() {
                            if let Some(tree) = builder.step(&self.pieces, &mut remaining, observer) {
                                layers_b.push(tree);
                                *active = None;
                            }
                        } else if let Some(own) = by_layer.next() {
                            if own.is_empty() {
                                remaining -= 1;
                                layers_b.push(BvhTree::default());
                            } else {
                                *active = Some(BvhBuilder::new(own));
                            }
                        } else {
                            let built = std::mem::take(layers_b);
                            self.phase = PairAnalysisPhase::ScanSideA {
                                layers_b: built,
                                a_idx: 0,
                                current_a: 0,
                                query: None,
                                current_b: None,
                                limit_idx: 0,
                                runs_map: BTreeMap::new(),
                            };
                            return None;
                        }
                    }
                }
                PairAnalysisPhase::ScanSideA { layers_b, a_idx, current_a, query, current_b, limit_idx, runs_map } => {
                    if let Some(b) = *current_b {
                        let a = *current_a;
                        let first = self.pieces[a];
                        let second = self.pieces[b];
                        let layers = if first.layer == second.layer { ParallelLayers::Same } else { ParallelLayers::Neighboring };
                        let upper = first.layer.min(second.layer);
                        let lower = first.layer.max(second.layer);
                        while *limit_idx < self.applicable.len() && remaining > 0 {
                            remaining -= 1;
                            let pos = *limit_idx;
                            *limit_idx += 1;
                            let (_, limit) = &self.applicable[pos];
                            if limit.layers != layers {
                                continue;
                            }
                            observer.on_limit_measurement();
                            let sides = [(a, first.faces(&second, limit.gap)), (b, second.faces(&first, limit.gap))];
                            for (side, (piece, facing)) in sides.into_iter().enumerate() {
                                let Some((stretches, gap)) = facing else { continue };
                                let runs = runs_map.entry((pos, upper, lower)).or_default();
                                runs.stretches[side].extend(stretches.into_iter().map(|stretch| (piece, stretch)));
                                runs.gap = Some(runs.gap.map_or(gap, |known| known.min(gap)));
                            }
                        }
                        if *limit_idx >= self.applicable.len() {
                            *current_b = None;
                            *limit_idx = 0;
                        }
                    } else if let Some(q) = query.as_mut() {
                        match q.next_hit(layers_b, self.pieces[*current_a].bounds(), &mut remaining) {
                            BvhQueryStep::Hit(b) => {
                                observer.on_candidate_pair();
                                *current_b = Some(b);
                                *limit_idx = 0;
                            }
                            BvhQueryStep::Pending => return None,
                            BvhQueryStep::Done => {
                                *query = None;
                            }
                        }
                    } else if *a_idx < self.side_a.len() {
                        remaining -= 1;
                        *current_a = self.side_a[*a_idx];
                        *a_idx += 1;
                        *query = Some(LayerBvhQuery::new(self.pieces[*current_a].layer, layers_b.len(), self.reach));
                    } else {
                        let runs_map = std::mem::take(runs_map);
                        let cap = runs_map.len();
                        self.phase = PairAnalysisPhase::EvaluateRuns { runs_map, active: None, evaluations: Vec::with_capacity(cap) };
                        return None;
                    }
                }
                PairAnalysisPhase::EvaluateRuns { runs_map, active, evaluations } => {
                    while remaining > 0 {
                        if let Some(eval) = active.as_mut() {
                            match eval.stage {
                                0 => {
                                    while remaining > 0 && eval.side < 2 {
                                        let list = &eval.runs.stretches[eval.side];
                                        if eval.stretch_idx < list.len() {
                                            remaining -= 1;
                                            let (piece_idx, span) = list[eval.stretch_idx];
                                            eval.stretch_idx += 1;
                                            if let Some(piece) = self.pieces.get(piece_idx) {
                                                eval.builders[eval.side].push(piece.layer, piece.path, span);
                                                if let Some(&(track_id, arc_id)) = self.sources.get(piece_idx) {
                                                    eval.out_stretches[eval.side].push(TrackStretch { item: piece.item, track_id, arc_id, span });
                                                }
                                            }
                                        } else {
                                            eval.side += 1;
                                            eval.stretch_idx = 0;
                                        }
                                    }
                                    if eval.side >= 2 {
                                        eval.stage = 1;
                                    }
                                }
                                1 => {
                                    if let Some(len0) = eval.builders[0].step_merge(&mut remaining) {
                                        eval.lengths[0] = Some(len0);
                                        eval.stage = 2;
                                    }
                                }
                                _ => {
                                    if let Some(len1) = eval.builders[1].step_merge(&mut remaining) {
                                        let len0 = eval.lengths[0].unwrap_or((0., 0.));
                                        let (length_nm, noise_nm) = if len1.0 > len0.0 { len1 } else { len0 };
                                        let (pos, upper, lower) = eval.key;
                                        let (info, limit) = &self.applicable[pos];
                                        if let (Some(&upper_id), Some(&lower_id)) = (self.order.get(upper), self.order.get(lower)) {
                                            let stretches = std::mem::take(&mut eval.out_stretches);
                                            evaluations.push(LimitEvaluation {
                                                limit: *info,
                                                layer_ids: [upper_id, lower_id],
                                                length_nm,
                                                gap_nm: eval.runs.gap.unwrap_or_default(),
                                                violated: length_nm > limit.length + noise_nm,
                                                stretches,
                                            });
                                        }
                                        *active = None;
                                    }
                                }
                            }
                        } else if let Some((key, runs)) = runs_map.pop_first() {
                            remaining -= 1;
                            *active = Some(Box::new(ActivePairEval {
                                key,
                                runs,
                                side: 0,
                                stretch_idx: 0,
                                builders: [CoverageBuilder::new(), CoverageBuilder::new()],
                                lengths: [None, None],
                                out_stretches: [Vec::new(), Vec::new()],
                                stage: 0,
                            }));
                        } else {
                            let evaluations = std::mem::take(evaluations);
                            return Some(self.finish_with(evaluations));
                        }
                    }
                }
                PairAnalysisPhase::Done => return None,
            }
        }
        None
    }
}

#[cfg(test)]
pub(in crate::board) fn analyze_pair_observed(
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    context: Option<&crate::board::class_rules::Context>,
    rules: &[ParallelRun],
    nets: [usize; 2],
    canceled: &AtomicBool,
    mut on_measurement: impl FnMut(&PairAnalysisStats),
) -> (Result<PairAnalysis, AnalysisCanceled>, PairAnalysisStats) {
    struct StatsObserver<F> {
        stats: PairAnalysisStats,
        on_measurement: F,
    }
    impl<F: FnMut(&PairAnalysisStats)> PairObserver for StatsObserver<F> {
        fn on_cancel_check(&mut self) {
            self.stats.cancel_checks += 1;
        }
        fn on_piece_scan(&mut self) {
            self.stats.piece_scans += 1;
        }
        fn on_index_work(&mut self) {
            self.stats.index_work += 1;
        }
        fn on_candidate_pair(&mut self) {
            self.stats.candidate_pairs += 1;
        }
        fn on_limit_measurement(&mut self) {
            self.stats.limit_measurements += 1;
            (self.on_measurement)(&self.stats);
        }
    }
    let mut observer = StatsObserver { stats: PairAnalysisStats::default(), on_measurement: |s: &PairAnalysisStats| on_measurement(s) };
    let result = analyze_pair_core(view, geometry, context, rules, nets, canceled, &mut observer);
    (result, observer.stats)
}

#[cfg(test)]
fn analyze_pair_core(
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    context: Option<&crate::board::class_rules::Context>,
    rules: &[ParallelRun],
    nets: [usize; 2],
    canceled: &AtomicBool,
    observer: &mut impl PairObserver,
) -> Result<PairAnalysis, AnalysisCanceled> {
    let mut stepper = PairAnalysisStepper::new(nets);
    loop {
        observer.on_cancel_check();
        if canceled.load(Ordering::Acquire) {
            return Err(AnalysisCanceled);
        }
        if let Some(analysis) = stepper.step_observed(view, geometry, context, rules, PAIR_ANALYSIS_CANCEL_BATCH, observer) {
            return Ok(analysis);
        }
    }
}

/// Violated parallel-run lengths keyed by `(limit_index, other_net, upper_layer_id, lower_layer_id)`.
pub(in crate::board) type NetViolations = BTreeMap<(usize, usize, Uuid, Uuid), f64>;

struct ActiveNetEval {
    key: Key,
    runs: Runs,
    side: usize,
    stretch_idx: usize,
    builders: [CoverageBuilder; 2],
    lengths: [Option<(f64, f64)>; 2],
    stage: u8,
}

enum NetViolationsPhase {
    InitRules {
        rule_idx: usize,
    },
    CollectTracks {
        track_idx: usize,
    },
    CollectArcs {
        arc_idx: usize,
    },
    FilterLimits {
        idx: usize,
    },
    PairMemberships {
        builder: Box<PairMembershipsBuilder>,
    },
    BucketPieces {
        next: usize,
        by_layer: Vec<Vec<usize>>,
    },
    BuildTrees {
        by_layer: IntoIter<Vec<usize>>,
        active: Option<BvhBuilder>,
        layers: Vec<BvhTree>,
    },
    ScanNetPieces {
        layers: Vec<BvhTree>,
        a_pos: usize,
        current_a: usize,
        query: Option<LayerBvhQuery>,
        current_b: Option<usize>,
        cand_admitted: bool,
        limit_pos: usize,
        runs_map: BTreeMap<Key, Runs>,
    },
    EvaluateRuns {
        runs_map: BTreeMap<Key, Runs>,
        active: Option<Box<ActiveNetEval>>,
        violated: NetViolations,
    },
    Done,
}

/// Resumable third-net parallel-run violation scan for `net` against every net other than
/// `exclude_other`. Advances rule setup, track/arc collection, spatial index construction,
/// candidate queries, limit measurements, and run coverage evaluation in bounded `budget`
/// batches so hosts can yield or cancel during preprocessing as well as scanning.
pub(in crate::board) struct NetViolationsStepper {
    net: usize,
    exclude_other: usize,
    limits: Vec<Limit>,
    order: Vec<Uuid>,
    classes: BTreeMap<usize, BTreeSet<Uuid>>,
    pieces: Vec<Piece>,
    pairs: BTreeSet<(usize, usize)>,
    net_limits: Vec<usize>,
    net_pieces: Vec<usize>,
    net_reach: [Option<f64>; 2],
    phase: NetViolationsPhase,
}

impl NetViolationsStepper {
    pub(in crate::board) fn new(net: usize, exclude_other: usize) -> Self {
        Self {
            net,
            exclude_other,
            limits: Vec::new(),
            order: Vec::new(),
            classes: BTreeMap::new(),
            pieces: Vec::new(),
            pairs: BTreeSet::new(),
            net_limits: Vec::new(),
            net_pieces: Vec::new(),
            net_reach: [None, None],
            phase: NetViolationsPhase::InitRules { rule_idx: 0 },
        }
    }

    pub(in crate::board) fn step(
        &mut self,
        view: BoardView<'_>,
        geometry: &BoardGeometry,
        context: Option<&crate::board::class_rules::Context>,
        rules: &[ParallelRun],
        budget: usize,
    ) -> Option<NetViolations> {
        self.step_observed(view, geometry, context, rules, budget, &mut NoopObserver)
    }

    #[cfg(test)]
    pub(in crate::board) fn step_with_stats(
        &mut self,
        view: BoardView<'_>,
        geometry: &BoardGeometry,
        context: Option<&crate::board::class_rules::Context>,
        rules: &[ParallelRun],
        budget: usize,
    ) -> (Option<NetViolations>, PairAnalysisStats) {
        struct CountObserver(PairAnalysisStats);
        impl PairObserver for CountObserver {
            fn on_piece_scan(&mut self) {
                self.0.piece_scans += 1;
            }
            fn on_index_work(&mut self) {
                self.0.index_work += 1;
            }
            fn on_candidate_pair(&mut self) {
                self.0.candidate_pairs += 1;
            }
            fn on_limit_measurement(&mut self) {
                self.0.limit_measurements += 1;
            }
        }
        let mut observer = CountObserver(PairAnalysisStats::default());
        let out = self.step_observed(view, geometry, context, rules, budget, &mut observer);
        (out, observer.0)
    }

    fn add_piece(
        &mut self,
        geometry: &BoardGeometry,
        context: Option<&crate::board::class_rules::Context>,
        item: usize,
        layer: Uuid,
        width_nm: i64,
        path: Path,
    ) {
        let (Some(object), Some(layer)) = (geometry.items.get(item), self.order.iter().position(|id| *id == layer)) else { return };
        let [net] = object.intended_nets[..] else { return };
        if let Some(policy) = context.and_then(|context| context.object(item)) {
            self.classes.entry(net).or_default().extend(policy.bindings.iter().map(|binding| binding.class));
        }
        let piece_idx = self.pieces.len();
        self.pieces.push(Piece { net, layer, path, half: width_nm as f64 / 2., item });
        if net == self.net {
            self.net_pieces.push(piece_idx);
        }
    }

    fn step_observed(
        &mut self,
        view: BoardView<'_>,
        geometry: &BoardGeometry,
        context: Option<&crate::board::class_rules::Context>,
        rules: &[ParallelRun],
        budget: usize,
        observer: &mut impl PairObserver,
    ) -> Option<NetViolations> {
        let mut remaining = budget;
        while remaining > 0 {
            match &mut self.phase {
                NetViolationsPhase::InitRules { rule_idx } => {
                    if *rule_idx == 0 {
                        self.order = view.setup().map(crate::board::padstack::copper_order).unwrap_or_default();
                    }
                    while remaining > 0 && *rule_idx < rules.len() {
                        remaining -= 1;
                        let index = *rule_idx;
                        let rule = &rules[index];
                        *rule_idx += 1;
                        if rule.classes.iter().flatten().all(|class| view.net_class_name(*class).is_some()) {
                            self.limits.push(Limit {
                                index,
                                classes: rule.classes,
                                layers: rule.layers,
                                gap: rule.gap_nm as f64,
                                length: rule.length_nm as f64,
                            });
                        }
                    }
                    if *rule_idx >= rules.len() {
                        if rules.is_empty() {
                            remaining -= 1;
                        }
                        if self.limits.is_empty() {
                            self.phase = NetViolationsPhase::Done;
                            return Some(BTreeMap::new());
                        }
                        self.phase = NetViolationsPhase::CollectTracks { track_idx: 0 };
                    }
                }
                NetViolationsPhase::CollectTracks { track_idx } => {
                    let tracks = view.tracks();
                    let base = geometry.lands.len();
                    let mut idx = *track_idx;
                    while remaining > 0 && idx < tracks.len() {
                        remaining -= 1;
                        observer.on_piece_scan();
                        let track = &tracks[idx];
                        if track.start != track.end {
                            self.add_piece(geometry, context, base + idx, track.layer, track.width_nm, Path::Line(track.start, track.end));
                        }
                        idx += 1;
                    }
                    if idx < tracks.len() {
                        self.phase = NetViolationsPhase::CollectTracks { track_idx: idx };
                    } else {
                        self.phase = NetViolationsPhase::CollectArcs { arc_idx: 0 };
                    }
                }
                NetViolationsPhase::CollectArcs { arc_idx } => {
                    let arcs = view.arc_tracks();
                    let base = geometry.lands.len() + view.tracks().len() + view.vias().len();
                    let mut idx = *arc_idx;
                    while remaining > 0 && idx < arcs.len() {
                        remaining -= 1;
                        observer.on_piece_scan();
                        let arc = &arcs[idx];
                        if let Ok(shape) = ArcGeometry::from_track(arc) {
                            self.add_piece(geometry, context, base + idx, arc.layer, arc.width_nm, Path::Arc(shape));
                        }
                        idx += 1;
                    }
                    if idx < arcs.len() {
                        self.phase = NetViolationsPhase::CollectArcs { arc_idx: idx };
                    } else if self.pieces.is_empty() || self.net_pieces.is_empty() {
                        self.phase = NetViolationsPhase::Done;
                        return Some(BTreeMap::new());
                    } else {
                        self.phase = NetViolationsPhase::FilterLimits { idx: 0 };
                    }
                }
                NetViolationsPhase::FilterLimits { idx } => {
                    while remaining > 0 && *idx < self.limits.len() {
                        remaining -= 1;
                        let index = *idx;
                        *idx += 1;
                        let limit = &self.limits[index];
                        if limit_can_cover_net(&self.classes, limit, self.net) {
                            let slot = match limit.layers {
                                ParallelLayers::Same => &mut self.net_reach[0],
                                ParallelLayers::Neighboring => &mut self.net_reach[1],
                            };
                            *slot = Some(slot.map_or(limit.gap, |known| known.max(limit.gap)));
                            self.net_limits.push(index);
                        }
                    }
                    if *idx >= self.limits.len() {
                        if self.net_limits.is_empty() {
                            self.phase = NetViolationsPhase::Done;
                            return Some(BTreeMap::new());
                        }
                        self.phase = NetViolationsPhase::PairMemberships { builder: Box::new(PairMembershipsBuilder::new()) };
                    }
                }
                NetViolationsPhase::PairMemberships { builder } => {
                    let pairs = builder.step(view, &mut remaining)?;
                    self.pairs = pairs;
                    let by_layer = vec![Vec::new(); self.order.len()];
                    self.phase = NetViolationsPhase::BucketPieces { next: 0, by_layer };
                }
                NetViolationsPhase::BucketPieces { next, by_layer } => {
                    while remaining > 0 && *next < self.pieces.len() {
                        remaining -= 1;
                        if let Some(bucket) = by_layer.get_mut(self.pieces[*next].layer) {
                            bucket.push(*next);
                        }
                        *next += 1;
                    }
                    if *next >= self.pieces.len() {
                        let buckets = std::mem::take(by_layer);
                        self.phase = NetViolationsPhase::BuildTrees {
                            by_layer: buckets.into_iter(),
                            active: None,
                            layers: Vec::with_capacity(self.order.len()),
                        };
                    }
                }
                NetViolationsPhase::BuildTrees { by_layer, active, layers } => {
                    while remaining > 0 {
                        if let Some(builder) = active.as_mut() {
                            if let Some(tree) = builder.step(&self.pieces, &mut remaining, observer) {
                                layers.push(tree);
                                *active = None;
                            }
                        } else if let Some(own) = by_layer.next() {
                            if own.is_empty() {
                                remaining -= 1;
                                layers.push(BvhTree::default());
                            } else {
                                *active = Some(BvhBuilder::new(own));
                            }
                        } else {
                            let built = std::mem::take(layers);
                            self.phase = NetViolationsPhase::ScanNetPieces {
                                layers: built,
                                a_pos: 0,
                                current_a: 0,
                                query: None,
                                current_b: None,
                                cand_admitted: false,
                                limit_pos: 0,
                                runs_map: BTreeMap::new(),
                            };
                            return None;
                        }
                    }
                }
                NetViolationsPhase::ScanNetPieces { layers, a_pos, current_a, query, current_b, cand_admitted, limit_pos, runs_map } => {
                    if let Some(b) = *current_b {
                        let a = *current_a;
                        let first = self.pieces[a];
                        let second = self.pieces[b];
                        if !*cand_admitted {
                            remaining -= 1;
                            observer.on_candidate_pair();
                            if second.net == self.net || second.net == self.exclude_other || self.pairs.contains(&(first.net, second.net)) {
                                *current_b = None;
                                *limit_pos = 0;
                                continue;
                            }
                            *cand_admitted = true;
                        }
                        let layers_kind = if first.layer == second.layer { ParallelLayers::Same } else { ParallelLayers::Neighboring };
                        while *limit_pos < self.net_limits.len() && remaining > 0 {
                            remaining -= 1;
                            let index = self.net_limits[*limit_pos];
                            *limit_pos += 1;
                            let limit = &self.limits[index];
                            if limit.layers != layers_kind || !limit_covers(&self.classes, limit, [first.net, second.net]) {
                                continue;
                            }
                            observer.on_limit_measurement();
                            let sides = [(a, first.faces(&second, limit.gap)), (b, second.faces(&first, limit.gap))];
                            for (side, (piece, facing)) in sides.into_iter().enumerate() {
                                let Some((stretches, gap)) = facing else { continue };
                                let key = (index, second.net, first.layer.min(second.layer), first.layer.max(second.layer));
                                let runs = runs_map.entry(key).or_default();
                                runs.stretches[side].extend(stretches.into_iter().map(|stretch| (piece, stretch)));
                                runs.gap = Some(runs.gap.map_or(gap, |known| known.min(gap)));
                            }
                        }
                        if *limit_pos >= self.net_limits.len() {
                            *current_b = None;
                            *cand_admitted = false;
                            *limit_pos = 0;
                        }
                    } else if let Some(q) = query.as_mut() {
                        match q.next_hit(layers, self.pieces[*current_a].bounds(), &mut remaining) {
                            BvhQueryStep::Hit(b) => {
                                *current_b = Some(b);
                                *cand_admitted = false;
                                *limit_pos = 0;
                            }
                            BvhQueryStep::Pending => return None,
                            BvhQueryStep::Done => {
                                *query = None;
                            }
                        }
                    } else if *a_pos < self.net_pieces.len() {
                        remaining -= 1;
                        *current_a = self.net_pieces[*a_pos];
                        *a_pos += 1;
                        *query = Some(LayerBvhQuery::new(self.pieces[*current_a].layer, layers.len(), self.net_reach));
                    } else {
                        let runs_map = std::mem::take(runs_map);
                        self.phase = NetViolationsPhase::EvaluateRuns { runs_map, active: None, violated: BTreeMap::new() };
                        return None;
                    }
                }
                NetViolationsPhase::EvaluateRuns { runs_map, active, violated } => {
                    while remaining > 0 {
                        if let Some(eval) = active.as_mut() {
                            match eval.stage {
                                0 => {
                                    while remaining > 0 && eval.side < 2 {
                                        let list = &eval.runs.stretches[eval.side];
                                        if eval.stretch_idx < list.len() {
                                            remaining -= 1;
                                            let (piece_idx, span) = list[eval.stretch_idx];
                                            eval.stretch_idx += 1;
                                            if let Some(piece) = self.pieces.get(piece_idx) {
                                                eval.builders[eval.side].push(piece.layer, piece.path, span);
                                            }
                                        } else {
                                            eval.side += 1;
                                            eval.stretch_idx = 0;
                                        }
                                    }
                                    if eval.side >= 2 {
                                        eval.stage = 1;
                                    }
                                }
                                1 => {
                                    if let Some(len0) = eval.builders[0].step_merge(&mut remaining) {
                                        eval.lengths[0] = Some(len0);
                                        eval.stage = 2;
                                    }
                                }
                                _ => {
                                    if let Some(len1) = eval.builders[1].step_merge(&mut remaining) {
                                        let len0 = eval.lengths[0].unwrap_or((0., 0.));
                                        let (length, noise) = if len1.0 > len0.0 { len1 } else { len0 };
                                        let (index, other, upper, lower) = eval.key;
                                        if let (Some(limit), Some(&upper_id), Some(&lower_id)) =
                                            (self.limits.get(index), self.order.get(upper), self.order.get(lower))
                                            && length > limit.length + noise
                                        {
                                            violated.insert((limit.index, other, upper_id, lower_id), length);
                                        }
                                        *active = None;
                                    }
                                }
                            }
                        } else if let Some((key, runs)) = runs_map.pop_first() {
                            remaining -= 1;
                            *active = Some(Box::new(ActiveNetEval {
                                key,
                                runs,
                                side: 0,
                                stretch_idx: 0,
                                builders: [CoverageBuilder::new(), CoverageBuilder::new()],
                                lengths: [None, None],
                                stage: 0,
                            }));
                        } else {
                            let violated = std::mem::take(violated);
                            self.phase = NetViolationsPhase::Done;
                            return Some(violated);
                        }
                    }
                }
                NetViolationsPhase::Done => return None,
            }
        }
        None
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(in crate::board) fn net_violations_excluding_observed(
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    context: Option<&crate::board::class_rules::Context>,
    rules: &[ParallelRun],
    net: usize,
    exclude_other: usize,
    canceled: &AtomicBool,
    mut on_candidate: impl FnMut(&PairAnalysisStats),
) -> (Result<NetViolations, AnalysisCanceled>, PairAnalysisStats) {
    struct StatsObserver<F> {
        stats: PairAnalysisStats,
        on_candidate: F,
    }
    impl<F: FnMut(&PairAnalysisStats)> PairObserver for StatsObserver<F> {
        fn on_cancel_check(&mut self) {
            self.stats.cancel_checks += 1;
        }
        fn on_piece_scan(&mut self) {
            self.stats.piece_scans += 1;
        }
        fn on_candidate_pair(&mut self) {
            self.stats.candidate_pairs += 1;
            (self.on_candidate)(&self.stats);
        }
        fn on_limit_measurement(&mut self) {
            self.stats.limit_measurements += 1;
        }
    }
    let mut observer = StatsObserver { stats: PairAnalysisStats::default(), on_candidate: |s: &PairAnalysisStats| on_candidate(s) };
    let result = net_violations_excluding_core(view, geometry, context, rules, net, exclude_other, canceled, &mut observer);
    (result, observer.stats)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(in crate::board) fn net_violations_excluding_scan_observed(
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    context: Option<&crate::board::class_rules::Context>,
    rules: &[ParallelRun],
    net: usize,
    exclude_other: usize,
    canceled: &AtomicBool,
    mut on_scan: impl FnMut(&PairAnalysisStats),
) -> (Result<NetViolations, AnalysisCanceled>, PairAnalysisStats) {
    struct ScanObserver<F> {
        stats: PairAnalysisStats,
        on_scan: F,
    }
    impl<F: FnMut(&PairAnalysisStats)> PairObserver for ScanObserver<F> {
        fn on_cancel_check(&mut self) {
            self.stats.cancel_checks += 1;
        }
        fn on_piece_scan(&mut self) {
            self.stats.piece_scans += 1;
            (self.on_scan)(&self.stats);
        }
        fn on_candidate_pair(&mut self) {
            self.stats.candidate_pairs += 1;
        }
        fn on_limit_measurement(&mut self) {
            self.stats.limit_measurements += 1;
        }
    }
    let mut observer = ScanObserver { stats: PairAnalysisStats::default(), on_scan: |s: &PairAnalysisStats| on_scan(s) };
    let result = net_violations_excluding_core(view, geometry, context, rules, net, exclude_other, canceled, &mut observer);
    (result, observer.stats)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn net_violations_excluding_core(
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    context: Option<&crate::board::class_rules::Context>,
    rules: &[ParallelRun],
    net: usize,
    exclude_other: usize,
    canceled: &AtomicBool,
    observer: &mut impl PairObserver,
) -> Result<NetViolations, AnalysisCanceled> {
    let mut stepper = NetViolationsStepper::new(net, exclude_other);
    loop {
        observer.on_cancel_check();
        if canceled.load(Ordering::Acquire) {
            return Err(AnalysisCanceled);
        }
        if let Some(violated) = stepper.step_observed(view, geometry, context, rules, PAIR_ANALYSIS_CANCEL_BATCH, observer) {
            return Ok(violated);
        }
    }
}

/// Both orders of every two memberships that the nets of one differential pair have on this
/// board. They come from the accepted copper, as net classes do, so a schematic change that the
/// board has not taken over yet does not turn a pair into two unrelated nets. A pair awaiting
/// review still names the nets its owner meant to run together.
fn pair_memberships(view: BoardView<'_>) -> BTreeSet<(usize, usize)> {
    let project = view.project();
    if project.differential_pairs().is_empty() {
        return BTreeSet::new();
    }
    let mut members = BTreeMap::<Uuid, BTreeSet<usize>>::new();
    let accepted = project.board.baseline.as_ref().map(|baseline| baseline.terminal_net_index());
    let graph = accepted.is_none().then(|| project.electrical_connectivity());
    for ((component, terminal), net) in project.persistent_terminal_nets().unwrap_or_default() {
        let member = match &accepted {
            Some(accepted) => accepted.get(&(component, terminal.as_str())).copied(),
            None => project.component_terminal(component, &terminal).and_then(|terminal| graph.as_ref()?.net_index_for(terminal)),
        };
        members.entry(net).or_default().extend(member);
    }
    for (net, member) in project.board_intent_memberships().ids {
        members.entry(net).or_default().insert(member);
    }
    let mut pairs = BTreeSet::new();
    for pair in project.differential_pairs() {
        let (Some(positive), Some(negative)) = (members.get(&pair.positive), members.get(&pair.negative)) else { continue };
        for &a in positive {
            pairs.extend(negative.iter().filter(|&&b| b != a).flat_map(|&b| [(a, b), (b, a)]));
        }
    }
    pairs
}
