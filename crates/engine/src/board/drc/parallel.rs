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
    vec::IntoIter,
};
use uuid::Uuid;

/// Float noise allowed when comparing distances and lengths, so equality passes a rule.
const EPSILON_NM: f64 = 0.01;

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
        let widest = |layers| limits.iter().filter(|limit| limit.layers == layers).map(|limit| limit.gap).reduce(f64::max);
        let reach = [widest(ParallelLayers::Same), widest(ParallelLayers::Neighboring)];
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
        let layers = (0..order.len())
            .map(|layer| {
                let own: Vec<_> = (0..pieces.len()).filter(|index| pieces[*index].layer == layer).collect();
                let tree = Tree::new(own.iter().map(|index| pieces[*index].bounds()).collect());
                (own, tree)
            })
            .collect();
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
            let [same, neighboring] = self.reach;
            let beside = [piece.layer.checked_sub(1), piece.layer.checked_add(1)].into_iter().flatten().map(|layer| (layer, neighboring));
            let near: Vec<_> = std::iter::once((piece.layer, same))
                .chain(beside)
                .filter_map(|(layer, reach)| Some((self.layers.get(layer)?, reach?)))
                .flat_map(|((own, tree), reach)| tree.candidates(piece.bounds(), reach).into_iter().map(|index| own[index]))
                .filter(|other| self.pieces[*other].net > piece.net)
                .collect();
            self.candidates = Some(near.into_iter());
        }
        false
    }

    /// Whether `limit` covers these two nets, in either order.
    fn covers(&self, limit: &Limit, nets: [usize; 2]) -> bool {
        let member = |class: Option<Uuid>, net: usize| class.is_none_or(|class| self.classes.get(&net).is_some_and(|own| own.contains(&class)));
        let [a, b] = limit.classes;
        (member(a, nets[0]) && member(b, nets[1])) || (member(b, nets[0]) && member(a, nets[1]))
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
        let covered = runs.stretches.each_ref().map(|stretches| {
            let placed = stretches.iter().filter_map(|(piece, stretch)| self.pieces.get(*piece).map(|piece| (piece.layer, piece.path, *stretch)));
            Coverage::new(placed)
        });
        let [own, others] = covered.each_ref().map(Coverage::length);
        let (length, noise) = if others.0 > own.0 { others } else { own };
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
