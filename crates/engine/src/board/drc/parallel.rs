//! Optional limits on how long two nets may run side by side, shared by the synchronous checker
//! and the resumable job.
//!
//! Only tracks and arcs count, each on one net. A stretch of one track is side by side with
//! another track when it faces it, runs within 45° of its direction and their copper edges are
//! closer than the rule's gap, measured in the plane of the board. For neighbouring copper
//! layers the same distance is measured as if both were on one layer. The stretches of a pair of
//! nets add up per layer or layer pair, counted once where several tracks cover them.
//!
//! This is a limit on geometry. It estimates no coupling or crosstalk.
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

/// Arcs are measured as chords no farther than this from the arc.
const CHORD_NM: f64 = 1_000.;
/// Float noise allowed when comparing distances and lengths, so equality passes a rule.
const EPSILON_NM: f64 = 0.01;

/// A straight stretch of one track's centreline, or one chord of an arc.
#[derive(Clone, Copy)]
struct Piece {
    /// Snapshot-local net membership.
    net: usize,
    /// Position in the copper stack, from the front.
    layer: usize,
    start: [f64; 2],
    end: [f64; 2],
    half: f64,
    /// The geometry object it belongs to.
    item: usize,
}

impl Piece {
    /// Bounds of the copper, without the round ends' extra reach beyond its half width.
    fn bounds(&self) -> [f64; 4] {
        let axis = |i: usize| (self.start[i].min(self.end[i]) - self.half, self.start[i].max(self.end[i]) + self.half);
        let ((left, right), (top, bottom)) = (axis(0), axis(1));
        [left, top, right, bottom]
    }

    /// Centreline direction and length; `None` for a piece without length.
    fn direction(&self) -> Option<([f64; 2], f64)> {
        let delta = [self.end[0] - self.start[0], self.end[1] - self.start[1]];
        let length = delta[0].hypot(delta[1]);
        (length > 0.).then(|| ([delta[0] / length, delta[1] / length], length))
    }

    /// The stretch of this centreline, in nanometres from its start, that faces `other` with
    /// less than `gap` between their copper edges, and the smallest gap there. Centrelines 45°
    /// or more apart cross rather than run along each other and have none.
    fn faces(&self, other: &Self, gap: f64) -> Option<([f64; 2], f64)> {
        let ((own, length), (along, other_length)) = (self.direction()?, other.direction()?);
        let offset = [self.start[0] - other.start[0], self.start[1] - other.start[1]];
        let cosine = own[0] * along[0] + own[1] * along[1];
        if cosine.abs() <= std::f64::consts::FRAC_1_SQRT_2 + 1e-9 {
            return None;
        }
        let (mut from, mut to) = (0_f64, length);
        // Keep the part where low < base + slope * s < high.
        let mut keep = |base: f64, slope: f64, low: f64, high: f64| {
            if slope.abs() < 1e-12 {
                if base <= low || base >= high {
                    to = from;
                }
                return;
            }
            let (a, b) = ((low - base) / slope, (high - base) / slope);
            from = from.max(a.min(b));
            to = to.min(a.max(b));
        };
        keep(offset[0] * along[0] + offset[1] * along[1], cosine, 0., other_length);
        let reach = gap + self.half + other.half - EPSILON_NM;
        let (base, slope) = (along[0] * offset[1] - along[1] * offset[0], along[0] * own[1] - along[1] * own[0]);
        keep(base, slope, -reach, reach);
        if to - from <= EPSILON_NM {
            return None;
        }
        let (a, b) = (base + slope * from, base + slope * to);
        let nearest = if (a < 0.) == (b < 0.) { a.abs().min(b.abs()) } else { 0. };
        Some(([from, to], (nearest - self.half - other.half).max(0.)))
    }
}

/// A saved limit with its lengths as floats.
struct Limit {
    classes: [Option<Uuid>; 2],
    layers: ParallelLayers,
    gap: f64,
    length: f64,
}

/// Stretches found for one limit, one other net and one layer pair.
#[derive(Default)]
struct Runs {
    /// Stretches along the inspected net, then along the other one: piece, from, to.
    stretches: [Vec<(usize, [f64; 2])>; 2],
    gap: Option<f64>,
}

/// Limit, other net, and the copper stack positions of the inspected and the other net.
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
        let widest = |layers| limits.iter().filter(|limit| limit.layers == layers).map(|limit| limit.gap).reduce(f64::max);
        let reach = [widest(ParallelLayers::Same), widest(ParallelLayers::Neighboring)];
        let order = view.setup().map(crate::board::padstack::copper_order).unwrap_or_default();
        let mut classes = BTreeMap::<usize, BTreeSet<Uuid>>::new();
        let mut pieces = Vec::new();
        if !limits.is_empty() {
            let mut add = |item: usize, layer: Uuid, width_nm: i64, points: &[[f64; 2]]| {
                let (Some(object), Some(layer)) = (geometry.items.get(item), order.iter().position(|id| *id == layer)) else { return };
                let [net] = object.intended_nets[..] else { return };
                if let Some(policy) = context.and_then(|context| context.object(item)) {
                    classes.entry(net).or_default().extend(policy.bindings.iter().map(|binding| binding.class));
                }
                let half = width_nm as f64 / 2.;
                pieces.extend(points.windows(2).map(|ends| Piece { net, layer, start: ends[0], end: ends[1], half, item }));
            };
            let tracks = geometry.lands.len();
            for (index, track) in view.tracks().iter().enumerate() {
                let point = |at: Point| [at.x_nm as f64, at.y_nm as f64];
                add(tracks + index, track.layer, track.width_nm, &[point(track.start), point(track.end)]);
            }
            let arcs = tracks + view.tracks().len() + view.vias().len();
            for (index, arc) in view.arc_tracks().iter().enumerate() {
                if let Ok(shape) = ArcGeometry::from_track(arc) {
                    add(arcs + index, arc.layer, arc.width_nm, &chords(&shape));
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
        for _ in 0..budget {
            if let Some(message) = self.unavailable.next() {
                found.push(Violation {
                    kind: Kind::ParallelRunUnavailable,
                    message,
                    at: Point { x_nm: 0, y_nm: 0 },
                    items: Vec::new(),
                    nets: Vec::new(),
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
                let Some((stretch, gap)) = facing else { continue };
                let runs = self.runs.entry((index, second.net, first.layer, second.layer)).or_default();
                runs.stretches[side].push((piece, stretch));
                runs.gap = Some(runs.gap.map_or(gap, |known| known.min(gap)));
            }
        }
    }

    /// Judge one pair of nets on one layer pair. The run is the longer of the two nets' own
    /// covered lengths, and the marker is the middle of its longest unbroken stretch.
    fn finding(&self, view: BoardView<'_>, geometry: &BoardGeometry, net: usize, key: Key, runs: &Runs) -> Option<Violation> {
        let (index, other, own_layer, other_layer) = key;
        let limit = self.limits.get(index)?;
        let covered = runs.stretches.each_ref().map(|stretches| union(stretches));
        let total = |stretches: &[(usize, [f64; 2])]| stretches.iter().map(|(_, [from, to])| to - from).sum::<f64>();
        let longer = if total(&covered[1]) > total(&covered[0]) { &covered[1] } else { &covered[0] };
        let length = total(longer);
        if length <= limit.length + EPSILON_NM * longer.len() as f64 {
            return None;
        }
        let (piece, [from, to]) = longer.iter().copied().max_by(|(_, a), (_, b)| (a[1] - a[0]).total_cmp(&(b[1] - b[0])))?;
        let piece = self.pieces.get(piece)?;
        let (direction, _) = piece.direction()?;
        let middle = (from + to) / 2.;
        let at =
            Point { x_nm: (piece.start[0] + direction[0] * middle).round() as i64, y_nm: (piece.start[1] + direction[1] * middle).round() as i64 };
        let items: BTreeSet<_> =
            covered.iter().flatten().filter_map(|(piece, _)| Some(geometry.items.get(self.pieces.get(*piece)?.item)?.name.clone())).collect();
        let nets = [net, other].map(|net| ShortNet { net, name: view.net_membership_name(net).unwrap_or_default(), terminals: Vec::new() });
        let name = |net: &ShortNet| if net.name.is_empty() { "An unnamed net".to_owned() } else { net.name.clone() };
        let order = view.setup().map(crate::board::padstack::copper_order).unwrap_or_default();
        let layer = |index: usize| {
            let id = order.get(index);
            view.setup()
                .and_then(|setup| setup.layers().iter().find(|layer| Some(&layer.id) == id))
                .map_or_else(String::new, |layer| layer.name.clone())
        };
        let place = if own_layer == other_layer { layer(own_layer) } else { format!("{} and {}", layer(own_layer), layer(other_layer)) };
        let gap = runs.gap.unwrap_or_default();
        let nearest = if gap > 0. || own_layer == other_layer { format!("{} apart at the closest", mm(gap)) } else { "overlapping".to_owned() };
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
            nets: nets.into(),
        })
    }
}

/// The union of stretches, each piece's joined where they meet or overlap.
fn union(stretches: &[(usize, [f64; 2])]) -> Vec<(usize, [f64; 2])> {
    let mut sorted = stretches.to_vec();
    sorted.sort_by(|(a, x), (b, y)| a.cmp(b).then(x[0].total_cmp(&y[0])));
    let mut joined: Vec<(usize, [f64; 2])> = Vec::new();
    for (piece, [from, to]) in sorted {
        match joined.last_mut() {
            Some((last, stretch)) if *last == piece && from <= stretch[1] => stretch[1] = stretch[1].max(to),
            _ => joined.push((piece, [from, to])),
        }
    }
    joined
}

/// Points along an arc's circular centreline whose chords stay within [`CHORD_NM`] of it.
pub(super) fn chords(arc: &ArcGeometry) -> Vec<[f64; 2]> {
    let step = 2. * (1. - (CHORD_NM / arc.radius()).min(1.)).acos();
    let count = (arc.sweep() / step).ceil().max(1.);
    let sign = match arc.direction() {
        crate::board::arc::Direction::Clockwise => 1.,
        crate::board::arc::Direction::Counterclockwise => -1.,
    };
    (0..=count as usize)
        .map(|index| {
            let (x, y) = arc.point_at_angle(arc.start_angle() + sign * arc.sweep() * index as f64 / count);
            [x, y]
        })
        .collect()
}

/// The memberships of every differential pair whose two nets resolve on this board, in both
/// orders. A pair awaiting review still names the nets its owner meant to run together.
fn pair_memberships(view: BoardView<'_>) -> BTreeSet<(usize, usize)> {
    let project = view.project();
    if project.differential_pairs().is_empty() {
        return BTreeSet::new();
    }
    let counterparts = view.net_counterparts();
    let member = |net: Uuid| {
        let target = crate::nets::ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
        crate::board::power::resolve_net_membership_using(project, &target, |index| counterparts.schematic_to_board(index))
            .ok()
            .map(|(index, _)| index)
    };
    project
        .differential_pairs()
        .iter()
        .filter_map(|pair| Some((member(pair.positive)?, member(pair.negative)?)))
        .flat_map(|(positive, negative)| [(positive, negative), (negative, positive)])
        .collect()
}
