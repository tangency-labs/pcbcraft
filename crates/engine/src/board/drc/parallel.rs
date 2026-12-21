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

use self::path::{Coverage, Path};
use super::{Findings, Kind, Point, ShortNet, Violation, mm};
use crate::board::{
    arc::geometry::ArcGeometry,
    clearance::{BoardGeometry, index::Tree},
    rules::{ParallelLayers, ParallelRun},
    view::BoardView,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, Ordering},
    vec::IntoIter,
};
use uuid::Uuid;

/// Float noise allowed when comparing distances and lengths, so equality passes a rule.
const EPSILON_NM: f64 = 0.01;

/// Maximum work units (piece scans, candidate queries, or piece-pair/limit measurements)
/// performed between cancellation checks in [`analyze_pair`] and [`net_violations_excluding`].
pub(in crate::board) const PAIR_ANALYSIS_CANCEL_BATCH: usize = 256;

/// Returned when a cooperative cancellation flag stops parallel-run analysis mid-flight.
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
    unavailable: IntoIter<String>,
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
                    unavailable.push(format!("Parallel run limit {} was not checked: its net class no longer exists", index + 1));
                }
                known
            })
            .map(|(_, rule)| Limit { classes: rule.classes, layers: rule.layers, gap: rule.gap_nm as f64, length: rule.length_nm as f64 })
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
        for _ in 0..budget {
            if let Some(message) = self.unavailable.next() {
                found.push(Violation {
                    kind: Kind::ParallelRunUnavailable,
                    message,
                    at: Point { x_nm: 0, y_nm: 0 },
                    items: Vec::new(),
                    clearance: None,
                    nets: Vec::new(),
                    measure: None,
                });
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
                    found.push(finding);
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

/// Evaluate one pair's accumulated stretches with [`Coverage`]: returns `(length, noise, [net0, net1])`
/// where `length` is the longer of the two nets' covered lengths, matching [`ParallelCheck::finding`].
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
    fn on_cancel_check(&mut self) {}
    fn on_piece_scan(&mut self) {}
    fn on_candidate_pair(&mut self) {}
    fn on_limit_measurement(&mut self) {}
}

struct NoopObserver;
impl PairObserver for NoopObserver {}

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
/// in tests to verify spatial pruning and bounded cancellation batches.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::board) struct PairAnalysisStats {
    pub(in crate::board) piece_scans: usize,
    pub(in crate::board) candidate_pairs: usize,
    pub(in crate::board) limit_measurements: usize,
    pub(in crate::board) cancel_checks: usize,
}

type PairRunKey = (usize, usize, usize);

enum PairAnalysisPhase {
    Init,
    CollectTracks {
        track_idx: usize,
    },
    CollectArcs {
        arc_idx: usize,
    },
    BucketSideB {
        next: usize,
        by_layer: Vec<Vec<usize>>,
    },
    BuildTrees {
        by_layer: IntoIter<Vec<usize>>,
        layers_b: Vec<(Vec<usize>, Tree)>,
    },
    ScanSideA {
        layers_b: Vec<(Vec<usize>, Tree)>,
        a_idx: usize,
        current_a: usize,
        candidates: Vec<usize>,
        cand_idx: usize,
        limit_idx: usize,
        runs_map: BTreeMap<PairRunKey, Runs>,
    },
    EvaluateRuns {
        pending: Vec<(PairRunKey, Runs)>,
        eval_idx: usize,
        evaluations: Vec<LimitEvaluation>,
    },
    Done,
}

/// Resumable parallel-run analysis for one pair of distinct nets `[net_a, net_b]`.
/// Each call to [`Self::step`] performs at most `budget` bounded units across track/arc
/// collection, spatial index preparation, candidate measurement, and run evaluation.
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
            phase: PairAnalysisPhase::Init,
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
        self.pieces.push(Piece { net, layer, path, half: width_nm as f64 / 2., item });
        self.sources.push((track_id, arc_id));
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
                PairAnalysisPhase::Init => {
                    remaining -= 1;
                    for (index, rule) in rules.iter().enumerate() {
                        let known = rule.classes.iter().flatten().all(|class| view.net_class_name(*class).is_some());
                        if !known {
                            self.unavailable_limits
                                .push(format!("Parallel run limit {} was not checked: its net class no longer exists", index + 1));
                            continue;
                        }
                        self.limits.push((
                            ApplicableLimit { index, layers: rule.layers, gap_nm: rule.gap_nm, length_nm: rule.length_nm },
                            Limit { classes: rule.classes, layers: rule.layers, gap: rule.gap_nm as f64, length: rule.length_nm as f64 },
                        ));
                    }
                    self.order = view.setup().map(crate::board::padstack::copper_order).unwrap_or_default();
                    self.phase = PairAnalysisPhase::CollectTracks { track_idx: 0 };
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
                            self.add_piece(geometry, context, base + idx, track.layer, track.width_nm, Path::Line(track.start, track.end), Some(track.id), None);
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
                        self.is_differential_pair = pair_memberships(view).contains(&(self.nets[0], self.nets[1]));
                        let limits = std::mem::take(&mut self.limits);
                        self.applicable = limits.into_iter().filter(|(_, limit)| limit_covers(&self.classes, limit, self.nets)).collect();
                        self.applicable_limits = self.applicable.iter().map(|(info, _)| *info).collect();
                        if self.is_differential_pair || self.applicable.is_empty() {
                            return Some(self.finish_with(Vec::new()));
                        }
                        self.side_a = (0..self.pieces.len()).filter(|&i| self.pieces[i].net == self.nets[0]).collect();
                        self.side_b = (0..self.pieces.len()).filter(|&i| self.pieces[i].net == self.nets[1]).collect();
                        if self.side_a.is_empty() || self.side_b.is_empty() {
                            return Some(self.finish_with(Vec::new()));
                        }
                        self.reach = widest_reach(self.applicable.iter().map(|(_, limit)| limit));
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
                        self.phase = PairAnalysisPhase::BuildTrees { by_layer: buckets.into_iter(), layers_b: Vec::with_capacity(self.order.len()) };
                    }
                }
                PairAnalysisPhase::BuildTrees { by_layer, layers_b } => {
                    while remaining > 0 {
                        let Some(own) = by_layer.next() else {
                            let built = std::mem::take(layers_b);
                            self.phase = PairAnalysisPhase::ScanSideA {
                                layers_b: built,
                                a_idx: 0,
                                current_a: 0,
                                candidates: Vec::new(),
                                cand_idx: 0,
                                limit_idx: 0,
                                runs_map: BTreeMap::new(),
                            };
                            return None;
                        };
                        remaining -= 1;
                        let tree = Tree::new(own.iter().map(|&index| self.pieces[index].bounds()).collect());
                        layers_b.push((own, tree));
                    }
                }
                PairAnalysisPhase::ScanSideA { layers_b, a_idx, current_a, candidates, cand_idx, limit_idx, runs_map } => {
                    if *cand_idx < candidates.len() {
                        let a = *current_a;
                        let b = candidates[*cand_idx];
                        let first = self.pieces[a];
                        let second = self.pieces[b];
                        if *limit_idx == 0 {
                            observer.on_candidate_pair();
                        }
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
                            *cand_idx += 1;
                            *limit_idx = 0;
                        }
                    } else if *a_idx < self.side_a.len() {
                        remaining -= 1;
                        *current_a = self.side_a[*a_idx];
                        *a_idx += 1;
                        *candidates = layer_candidates(layers_b, self.pieces[*current_a], self.reach);
                        *cand_idx = 0;
                        *limit_idx = 0;
                    } else {
                        let pending: Vec<(PairRunKey, Runs)> = std::mem::take(runs_map).into_iter().collect();
                        let cap = pending.len();
                        self.phase = PairAnalysisPhase::EvaluateRuns { pending, eval_idx: 0, evaluations: Vec::with_capacity(cap) };
                        return None;
                    }
                }
                PairAnalysisPhase::EvaluateRuns { pending, eval_idx, evaluations } => {
                    while remaining > 0 && *eval_idx < pending.len() {
                        remaining -= 1;
                        let ((pos, upper, lower), runs) = &pending[*eval_idx];
                        *eval_idx += 1;
                        let (info, limit) = &self.applicable[*pos];
                        let (Some(&upper_id), Some(&lower_id)) = (self.order.get(*upper), self.order.get(*lower)) else { continue };
                        let (_, length_nm, noise_nm, _) = evaluate_runs(&self.pieces, runs);
                        let stretches = runs.stretches.each_ref().map(|list| {
                            list.iter()
                                .filter_map(|&(piece_idx, span)| {
                                    let piece = self.pieces.get(piece_idx)?;
                                    let &(track_id, arc_id) = self.sources.get(piece_idx)?;
                                    Some(TrackStretch { item: piece.item, track_id, arc_id, span })
                                })
                                .collect()
                        });
                        evaluations.push(LimitEvaluation {
                            limit: *info,
                            layer_ids: [upper_id, lower_id],
                            length_nm,
                            gap_nm: runs.gap.unwrap_or_default(),
                            violated: length_nm > limit.length + noise_nm,
                            stretches,
                        });
                    }
                    if *eval_idx >= pending.len() {
                        let evaluations = std::mem::take(evaluations);
                        return Some(self.finish_with(evaluations));
                    }
                }
                PairAnalysisPhase::Done => return None,
            }
        }
        None
    }
}

/// Inspect one pair of distinct nets `[net_a, net_b]` using the same limit matching, spatial
/// candidate trees, facing and coverage rules as [`ParallelCheck`]. Only tracks and arcs belonging
/// to those two nets are measured, checking `canceled` in bounded batches of
/// [`PAIR_ANALYSIS_CANCEL_BATCH`] work units.
pub(in crate::board) fn analyze_pair(
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    context: Option<&crate::board::class_rules::Context>,
    rules: &[ParallelRun],
    nets: [usize; 2],
    canceled: &AtomicBool,
) -> Result<PairAnalysis, AnalysisCanceled> {
    analyze_pair_core(view, geometry, context, rules, nets, canceled, &mut NoopObserver)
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

enum NetViolationsPhase {
    Init,
    CollectTracks {
        track_idx: usize,
    },
    CollectArcs {
        arc_idx: usize,
    },
    BucketPieces {
        next: usize,
        by_layer: Vec<Vec<usize>>,
    },
    BuildTrees {
        by_layer: IntoIter<Vec<usize>>,
        layers: Vec<(Vec<usize>, Tree)>,
    },
    ScanNetPieces {
        layers: Vec<(Vec<usize>, Tree)>,
        a_pos: usize,
        current_a: usize,
        candidates: Vec<usize>,
        cand_idx: usize,
        limit_pos: usize,
        runs_map: BTreeMap<Key, Runs>,
    },
    EvaluateRuns {
        pending: Vec<(Key, Runs)>,
        eval_idx: usize,
        violated: NetViolations,
    },
    Done,
}

/// Resumable third-net parallel-run violation scan for `net` against every net other than
/// `exclude_other`. Advances collection, spatial index construction, candidate queries, limit
/// measurements, and run evaluation in bounded `budget` batches so hosts can yield or cancel
/// during preprocessing as well as scanning.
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
            phase: NetViolationsPhase::Init,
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
        self.pieces.push(Piece { net, layer, path, half: width_nm as f64 / 2., item });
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
                NetViolationsPhase::Init => {
                    remaining -= 1;
                    self.limits = rules
                        .iter()
                        .filter(|rule| rule.classes.iter().flatten().all(|class| view.net_class_name(*class).is_some()))
                        .map(|rule| Limit { classes: rule.classes, layers: rule.layers, gap: rule.gap_nm as f64, length: rule.length_nm as f64 })
                        .collect();
                    if self.limits.is_empty() {
                        self.phase = NetViolationsPhase::Done;
                        return Some(BTreeMap::new());
                    }
                    self.order = view.setup().map(crate::board::padstack::copper_order).unwrap_or_default();
                    self.phase = NetViolationsPhase::CollectTracks { track_idx: 0 };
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
                    } else {
                        if self.pieces.is_empty() {
                            self.phase = NetViolationsPhase::Done;
                            return Some(BTreeMap::new());
                        }
                        self.net_limits = self
                            .limits
                            .iter()
                            .enumerate()
                            .filter(|(_, limit)| limit_can_cover_net(&self.classes, limit, self.net))
                            .map(|(index, _)| index)
                            .collect();
                        if self.net_limits.is_empty() {
                            self.phase = NetViolationsPhase::Done;
                            return Some(BTreeMap::new());
                        }
                        self.net_pieces = (0..self.pieces.len()).filter(|&i| self.pieces[i].net == self.net).collect();
                        if self.net_pieces.is_empty() {
                            self.phase = NetViolationsPhase::Done;
                            return Some(BTreeMap::new());
                        }
                        self.net_reach = widest_reach(self.net_limits.iter().map(|&index| &self.limits[index]));
                        self.pairs = pair_memberships(view);
                        let by_layer = vec![Vec::new(); self.order.len()];
                        self.phase = NetViolationsPhase::BucketPieces { next: 0, by_layer };
                    }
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
                        self.phase = NetViolationsPhase::BuildTrees { by_layer: buckets.into_iter(), layers: Vec::with_capacity(self.order.len()) };
                    }
                }
                NetViolationsPhase::BuildTrees { by_layer, layers } => {
                    while remaining > 0 {
                        let Some(own) = by_layer.next() else {
                            let built = std::mem::take(layers);
                            self.phase = NetViolationsPhase::ScanNetPieces {
                                layers: built,
                                a_pos: 0,
                                current_a: 0,
                                candidates: Vec::new(),
                                cand_idx: 0,
                                limit_pos: 0,
                                runs_map: BTreeMap::new(),
                            };
                            return None;
                        };
                        remaining -= 1;
                        let tree = Tree::new(own.iter().map(|&index| self.pieces[index].bounds()).collect());
                        layers.push((own, tree));
                    }
                }
                NetViolationsPhase::ScanNetPieces { layers, a_pos, current_a, candidates, cand_idx, limit_pos, runs_map } => {
                    if *cand_idx < candidates.len() {
                        let a = *current_a;
                        let b = candidates[*cand_idx];
                        let first = self.pieces[a];
                        let second = self.pieces[b];
                        if *limit_pos == 0 {
                            remaining -= 1;
                            observer.on_candidate_pair();
                            if second.net == self.net || second.net == self.exclude_other || self.pairs.contains(&(first.net, second.net)) {
                                *cand_idx += 1;
                                continue;
                            }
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
                            *cand_idx += 1;
                            *limit_pos = 0;
                        }
                    } else if *a_pos < self.net_pieces.len() {
                        remaining -= 1;
                        *current_a = self.net_pieces[*a_pos];
                        *a_pos += 1;
                        *candidates = layer_candidates(layers, self.pieces[*current_a], self.net_reach);
                        *cand_idx = 0;
                        *limit_pos = 0;
                    } else {
                        let pending: Vec<(Key, Runs)> = std::mem::take(runs_map).into_iter().collect();
                        self.phase = NetViolationsPhase::EvaluateRuns { pending, eval_idx: 0, violated: BTreeMap::new() };
                        return None;
                    }
                }
                NetViolationsPhase::EvaluateRuns { pending, eval_idx, violated } => {
                    while remaining > 0 && *eval_idx < pending.len() {
                        remaining -= 1;
                        let ((index, other, upper, lower), runs) = &pending[*eval_idx];
                        *eval_idx += 1;
                        let Some(limit) = self.limits.get(*index) else { continue };
                        let (Some(&upper_id), Some(&lower_id)) = (self.order.get(*upper), self.order.get(*lower)) else { continue };
                        let (_, length, noise, _) = evaluate_runs(&self.pieces, runs);
                        if length > limit.length + noise {
                            violated.insert((*index, *other, upper_id, lower_id), length);
                        }
                    }
                    if *eval_idx >= pending.len() {
                        let violated = std::mem::take(violated);
                        self.phase = NetViolationsPhase::Done;
                        return Some(violated);
                    }
                }
                NetViolationsPhase::Done => return None,
            }
        }
        None
    }
}

/// Violated parallel-run lengths involving `net` against every net other than `exclude_other`,
/// keyed by `(limit_index, other_net, upper_layer_id, lower_layer_id)`. Used so spacing one
/// net away from `exclude_other` does not introduce or worsen a parallel-run violation with a
/// third net. Checks `canceled` in bounded batches of [`PAIR_ANALYSIS_CANCEL_BATCH`] work units,
/// including during the initial track/arc board scan and spatial index preparation.
pub(in crate::board) fn net_violations_excluding(
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    context: Option<&crate::board::class_rules::Context>,
    rules: &[ParallelRun],
    net: usize,
    exclude_other: usize,
    canceled: &AtomicBool,
) -> Result<NetViolations, AnalysisCanceled> {
    net_violations_excluding_core(view, geometry, context, rules, net, exclude_other, canceled, &mut NoopObserver)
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
