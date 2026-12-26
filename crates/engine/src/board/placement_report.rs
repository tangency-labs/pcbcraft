//! Read-only placement figures derived from the accepted ratsnest.
//!
//! The report summarises the airwires [`BoardView::ratsnest`] draws, so an agent can compare two
//! placements before routing: total airwire length, proper crossings between airwires, and
//! per-net, per-net-class and per-footprint totals with the longest airwires. It never builds a second
//! connection model; a different display approximation changes these figures with it.

use super::{
    ratsnest::{Airwire, Endpoint},
    view::BoardView,
};
use crate::schematic::Point;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, BinaryHeap},
    ops::ControlFlow,
};

pub const PLACEMENT_REPORT: &str = "pcb.placement_report";

/// Format version of the `placement_report` object.
pub const REPORT_VERSION: u32 = 1;

/// Default and largest number of rows in each ranked list.
pub const DEFAULT_LIMIT: usize = 20;
pub const MAX_LIMIT: usize = 1_000;

/// Catalog schema of the optional `limit` parameter.
pub(crate) fn limit_schema() -> Value {
    json!({"type":"integer","minimum":1,"maximum":MAX_LIMIT,"default":DEFAULT_LIMIT})
}

/// Accept a whole number of rows from 1 to [`MAX_LIMIT`].
pub(crate) fn validate_limit(value: &Value) -> Result<(), &'static str> {
    if value.as_u64().is_some_and(|n| (1..=MAX_LIMIT as u64).contains(&n)) { Ok(()) } else { Err("must be a whole number of rows from 1 to 1000") }
}

/// One pad end of a listed airwire.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReportEndpoint {
    pub footprint: String,
    pub reference: Option<String>,
    pub pad: String,
    pub position: Point,
}

/// One airwire in the longest-first listing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LongAirwire {
    pub net: String,
    pub length_nm: i64,
    pub from: ReportEndpoint,
    pub to: ReportEndpoint,
}

/// Totals for one accepted net.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NetRow {
    pub net: String,
    pub airwires: usize,
    pub length_nm: i64,
    pub crossings: usize,
}

/// Which nets one [`ClassRow`] adds up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClassGroup {
    /// The nets of one net class.
    Class,
    /// Nets without a net class.
    Unclassified,
    /// Board nets that no current schematic net matches, such as one waiting for Update PCB, so
    /// their classes are not known.
    Unresolved,
}

/// Totals for the nets of one net class. A net with several classes counts in each of them, so
/// rows can add up to more than the board totals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ClassRow {
    pub group: ClassGroup,
    /// The class's ID and name; `None` for the two groups that are not a class.
    pub class: Option<uuid::Uuid>,
    pub name: Option<String>,
    /// Nets with at least one listed airwire.
    pub nets: usize,
    pub airwires: usize,
    pub length_nm: i64,
}

/// Totals for one placed footprint: every airwire with at least one end on it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FootprintRow {
    pub footprint: String,
    pub reference: Option<String>,
    pub airwires: usize,
    pub length_nm: i64,
}

/// Straight distance from one capacitor pad on a supply net to the nearest pad of one IC on
/// that net.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DecouplingRow {
    pub net: String,
    pub distance_nm: i64,
    pub capacitor: ReportEndpoint,
    pub ic: ReportEndpoint,
}

/// Crossings between the airwires of two nets, or of one net with itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NetPairRow {
    pub nets: [String; 2],
    pub crossings: usize,
}

/// A ranked list cut to the requested limit, with the number of rows left out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Ranked<T> {
    pub rows: Vec<T>,
    pub omitted: usize,
}

impl<T> Ranked<T> {
    /// Keep the first `limit` rows of an already ranked list.
    fn cut(mut rows: Vec<T>, limit: usize) -> Self {
        let omitted = rows.len().saturating_sub(limit);
        rows.truncate(limit);
        Self { rows, omitted }
    }
}

/// Whole-board or footprint-scoped placement figures. Lengths are straight pad-to-pad
/// distances in nanometres, each rounded to the nearest nanometre before summing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlacementReport {
    pub airwires: usize,
    pub length_nm: i64,
    pub crossings: usize,
    /// Whether every crossing was counted. `false` when the sweep reached
    /// [`MAX_CROSSING_CANDIDATES`]: `crossings`, per-net crossings and `crossing_net_pairs`
    /// are then lower bounds, while airwire counts and lengths stay exact.
    pub crossings_complete: bool,
    /// Why crossings are incomplete, or `None` when they are complete.
    pub crossings_incomplete_reason: Option<String>,
    pub missing_endpoints: usize,
    pub nets: Ranked<NetRow>,
    /// Totals per net class, longest first.
    pub net_classes: Ranked<ClassRow>,
    pub footprints: Ranked<FootprintRow>,
    pub crossing_net_pairs: Ranked<NetPairRow>,
    pub longest_airwires: Ranked<LongAirwire>,
    /// Capacitor pads on supply nets by distance to each IC on the same net, farthest first.
    pub decoupling: Ranked<DecouplingRow>,
    /// Whether every part on a supply net could be classified. `false` when a part whose
    /// schematic symbol was deleted cannot be told apart from an IC: `decoupling` may then
    /// lack rows.
    pub decoupling_complete: bool,
    /// Why `decoupling` may lack rows, or `None` when it is complete.
    pub decoupling_incomplete_reason: Option<String>,
}

/// Straight pad-to-pad length of one airwire, rounded to the nearest nanometre.
pub fn airwire_length_nm(from: Point, to: Point) -> i64 {
    let dx = to.x_nm as f64 - from.x_nm as f64;
    let dy = to.y_nm as f64 - from.y_nm as f64;
    dx.hypot(dy).round() as i64
}

/// Sign of the turn from `a`→`b` to `a`→`c`, exact over the whole `i64` range: each
/// difference fits in `i128`, and each product's magnitude fits in `u128`, so the two
/// products are compared by sign and magnitude without overflow.
fn orientation(a: Point, b: Point, c: Point) -> i8 {
    /// A product of two differences as (sign, magnitude).
    fn product(left: i128, right: i128) -> (i8, u128) {
        let sign = (left.signum() * right.signum()) as i8;
        (sign, left.unsigned_abs() * right.unsigned_abs())
    }
    let delta = |to: i64, from: i64| i128::from(to) - i128::from(from);
    let first = product(delta(b.x_nm, a.x_nm), delta(c.y_nm, a.y_nm));
    let second = product(delta(b.y_nm, a.y_nm), delta(c.x_nm, a.x_nm));
    // Sign of first - second.
    match (first.0, second.0) {
        (f, s) if f > s => 1,
        (f, s) if f < s => -1,
        (0, _) => 0,
        (1, _) => first.1.cmp(&second.1) as i8,
        _ => second.1.cmp(&first.1) as i8,
    }
}

/// Whether two segments cross at one point inside both. Shared or touching ends, an end lying
/// on the other segment, collinear overlaps and zero-length segments are not crossings.
pub fn segments_cross(a: (Point, Point), b: (Point, Point)) -> bool {
    let (d1, d2) = (orientation(a.0, a.1, b.0), orientation(a.0, a.1, b.1));
    let (d3, d4) = (orientation(b.0, b.1, a.0), orientation(b.0, b.1, a.1));
    d1 * d2 < 0 && d3 * d4 < 0
}

/// Most candidate pairs one crossing sweep examines before it stops. Every pair whose
/// X and widened Y windows meet counts, including pairs then rejected by the exact Y overlap
/// check or the crossing test, so the live report does bounded work however dense the
/// airwires are.
pub const MAX_CROSSING_CANDIDATES: u64 = 20_000_000;

/// Why a crossing sweep ended before it visited every crossing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SweepStop {
    /// The visitor returned `Break`.
    Visitor,
    /// The candidate budget ran out; the crossings visited so far are a lower bound.
    WorkBudget,
}

/// Result of [`sweep_crossings`]: the candidate pairs examined and, if the sweep ended
/// early, why. `stop: None` means every crossing was visited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SweepOutcome {
    pub candidates: u64,
    pub stop: Option<SweepStop>,
}

/// Call `visit(i, j)` with `i < j` once for every crossing pair, without storing the pairs,
/// examining at most `budget` candidate pairs.
///
/// A sweep over X keeps the segments whose X range still reaches the current one, ordered
/// by their lowest Y. For each segment it examines only active segments whose lowest Y lies
/// between its own lowest Y less the tallest active Y span and its highest Y, which
/// includes every active segment whose Y range overlaps it; those whose boxes then overlap
/// get the exact crossing test. Segments with disjoint Y ranges are therefore never
/// candidates unless a taller active segment widens the window.
///
/// Every examined candidate counts against `budget`, whether or not its boxes overlap.
/// When one more candidate would exceed the budget, the sweep stops with
/// [`SweepStop::WorkBudget`]. When `visit` returns `Break`, it stops at once with
/// [`SweepStop::Visitor`] and tests no further pair. Otherwise every crossing is visited
/// exactly once and `stop` is `None`.
pub fn sweep_crossings(segments: &[(Point, Point)], budget: u64, mut visit: impl FnMut(usize, usize) -> ControlFlow<()>) -> SweepOutcome {
    let bounds = |(a, b): (Point, Point)| (a.x_nm.min(b.x_nm), a.x_nm.max(b.x_nm), a.y_nm.min(b.y_nm), a.y_nm.max(b.y_nm));
    let mut order: Vec<usize> = (0..segments.len()).collect();
    order.sort_by_key(|&index| (bounds(segments[index]).0, index));
    // Active segments by (lowest Y, index); their X ends, soonest first; and a count of
    // their Y spans, so the tallest active span is the last key.
    let mut active = BTreeSet::<(i64, usize)>::new();
    let mut expiry = BinaryHeap::<Reverse<(i64, usize)>>::new();
    let mut spans = BTreeMap::<u64, usize>::new();
    let mut candidates = 0_u64;
    for &index in &order {
        let (min_x, max_x, min_y, max_y) = bounds(segments[index]);
        while let Some(&Reverse((end_x, other))) = expiry.peek() {
            if end_x >= min_x {
                break;
            }
            expiry.pop();
            let (_, _, other_min_y, other_max_y) = bounds(segments[other]);
            active.remove(&(other_min_y, other));
            let span = other_max_y.abs_diff(other_min_y);
            if let Some(count) = spans.get_mut(&span) {
                *count -= 1;
                if *count == 0 {
                    spans.remove(&span);
                }
            }
        }
        let tallest = spans.last_key_value().map_or(0, |(&span, _)| span);
        let low = i64::try_from(i128::from(min_y) - i128::from(tallest)).unwrap_or(i64::MIN);
        for &(other_min_y, other) in active.range((low, 0)..=(max_y, usize::MAX)) {
            if candidates >= budget {
                return SweepOutcome { candidates, stop: Some(SweepStop::WorkBudget) };
            }
            candidates += 1;
            let other_max_y = bounds(segments[other]).3;
            if other_max_y >= min_y
                && other_min_y <= max_y
                && segments_cross(segments[other], segments[index])
                && visit(other.min(index), other.max(index)).is_break()
            {
                return SweepOutcome { candidates, stop: Some(SweepStop::Visitor) };
            }
        }
        active.insert((min_y, index));
        expiry.push(Reverse((max_x, index)));
        *spans.entry(max_y.abs_diff(min_y)).or_default() += 1;
    }
    SweepOutcome { candidates, stop: None }
}

/// Call `visit(i, j)` with `i < j` once for every crossing pair with no candidate budget.
/// Returns `Break` as soon as `visit` does, testing no further pair; otherwise every
/// crossing is visited and it returns `Continue`.
pub fn for_each_crossing(segments: &[(Point, Point)], visit: impl FnMut(usize, usize) -> ControlFlow<()>) -> ControlFlow<()> {
    match sweep_crossings(segments, u64::MAX, visit).stop {
        None => ControlFlow::Continue(()),
        Some(_) => ControlFlow::Break(()),
    }
}

/// Most distinct net pairs a report may count crossings for; past it the report is refused
/// rather than holding a map that grows with the crossing count.
pub const MAX_CROSSING_NET_PAIRS: usize = 65_536;

/// Rank crossing counts per net pair: most crossings first, then by the pair's names with
/// the smaller name first, then by net index, so a cut list keeps the documented rows.
fn rank_net_pairs(pairs: BTreeMap<(usize, usize), usize>, name: impl Fn(usize) -> String) -> Vec<NetPairRow> {
    let mut rows: Vec<(NetPairRow, (usize, usize))> = pairs
        .into_iter()
        .map(|((a, b), crossings)| {
            let (first, second) = (name(a), name(b));
            let nets = if first <= second { [first, second] } else { [second, first] };
            (NetPairRow { nets, crossings }, (a, b))
        })
        .collect();
    rows.sort_by(|a, b| b.0.crossings.cmp(&a.0.crossings).then_with(|| a.0.nets.cmp(&b.0.nets)).then(a.1.cmp(&b.1)));
    rows.into_iter().map(|(row, _)| row).collect()
}

/// Finds the symbol an accepted part names once its schematic part is deleted.
pub type RetiredSymbol<'a> = &'a dyn Fn(&super::update::PartInstanceState) -> Option<std::sync::Arc<crate::schematic::SymbolDefinition>>;

impl BoardView<'_> {
    /// Summarise the airwires the ratsnest draws on this board. `footprints` keeps only
    /// airwires with an end on one of those placements and lists only those placements;
    /// `None` reports the whole board. Each ranked list keeps `limit` rows: nets, net classes and
    /// footprints by length, longest first; net pairs by crossings, most first; ties by
    /// name or ID, so the same placement always gives the same report. The ratsnest's own
    /// errors, such as a board without accepted connectivity, are `unavailable`; crossings
    /// among more than [`MAX_CROSSING_NET_PAIRS`] net pairs are `cap_exceeded`, with no
    /// partial totals. A crossing sweep that examines [`MAX_CROSSING_CANDIDATES`] candidate
    /// pairs stops there and reports crossings as incomplete. `retired_symbol` finds the symbol
    /// an accepted part names once its schematic part is deleted, to classify it for `decoupling`.
    pub fn placement_report(
        self,
        footprints: Option<&BTreeSet<u64>>,
        limit: usize,
        retired_symbol: RetiredSymbol,
    ) -> Result<PlacementReport, crate::CommandError> {
        self.placement_report_within(footprints, limit, MAX_CROSSING_CANDIDATES, retired_symbol)
    }

    /// [`Self::placement_report`] with an explicit crossing candidate budget. When the sweep
    /// stops at `budget`, the report keeps the crossings found so far, sets
    /// `crossings_complete` to `false` and names the reason; every other figure is exact.
    fn placement_report_within(
        self,
        footprints: Option<&BTreeSet<u64>>,
        limit: usize,
        budget: u64,
        retired_symbol: RetiredSymbol,
    ) -> Result<PlacementReport, crate::CommandError> {
        let ratsnest = self.ratsnest().map_err(crate::CommandError::Unavailable)?;
        let project = self.project();
        let baseline = project.board.baseline.as_ref();
        let net_name = |net: usize| baseline.and_then(|baseline| baseline.net_name(net)).unwrap_or_else(|| "Unresolved net".into());
        let reference = |footprint: u64| project.board.placement(footprint).and_then(|placement| placement.reference_on(project)).map(str::to_owned);
        let selected = |endpoint: &Endpoint| footprints.is_none_or(|set| set.contains(&endpoint.pad.footprint));
        let lines: Vec<&Airwire> = ratsnest.lines.iter().filter(|line| selected(&line.from) || selected(&line.to)).collect();
        let lengths: Vec<i64> = lines.iter().map(|line| airwire_length_nm(line.from.position, line.to.position)).collect();
        let segments: Vec<(Point, Point)> = lines.iter().map(|line| (line.from.position, line.to.position)).collect();

        let mut nets = BTreeMap::<usize, (usize, i64, usize)>::new();
        let mut parts = BTreeMap::<u64, (usize, i64)>::new();
        for (line, &length) in lines.iter().zip(&lengths) {
            let net = nets.entry(line.net).or_default();
            net.0 += 1;
            net.1 += length;
            let ends: BTreeSet<u64> = [line.from.pad.footprint, line.to.pad.footprint].into_iter().collect();
            for footprint in ends.into_iter().filter(|&footprint| footprints.is_none_or(|set| set.contains(&footprint))) {
                let part = parts.entry(footprint).or_default();
                part.0 += 1;
                part.1 += length;
            }
        }
        let mut pairs = BTreeMap::<(usize, usize), usize>::new();
        let mut crossings = 0_usize;
        let sweep = sweep_crossings(&segments, budget, |left, right| {
            let (a, b) = (lines[left].net, lines[right].net);
            let key = (a.min(b), a.max(b));
            if !pairs.contains_key(&key) && pairs.len() >= MAX_CROSSING_NET_PAIRS {
                return ControlFlow::Break(());
            }
            *pairs.entry(key).or_default() += 1;
            crossings += 1;
            nets.entry(a).or_default().2 += 1;
            if a != b {
                nets.entry(b).or_default().2 += 1;
            }
            ControlFlow::Continue(())
        });
        if sweep.stop == Some(SweepStop::Visitor) {
            return Err(crate::CommandError::CapExceeded(format!(
                "Airwires cross between more than {MAX_CROSSING_NET_PAIRS} pairs of nets; narrow the report with `footprints`."
            )));
        }

        let class_rows = self.net_class_rows(&nets);
        let mut net_rows: Vec<NetRow> =
            nets.into_iter().map(|(net, (airwires, length_nm, crossings))| NetRow { net: net_name(net), airwires, length_nm, crossings }).collect();
        net_rows.sort_by(|a, b| b.length_nm.cmp(&a.length_nm).then_with(|| a.net.cmp(&b.net)));
        let mut part_rows: Vec<(u64, FootprintRow)> = parts
            .into_iter()
            .map(|(id, (airwires, length_nm))| {
                (id, FootprintRow { footprint: format!("footprint-{id}"), reference: reference(id), airwires, length_nm })
            })
            .collect();
        part_rows.sort_by(|a, b| b.1.length_nm.cmp(&a.1.length_nm).then(a.0.cmp(&b.0)));
        let mut longest: Vec<usize> = (0..lines.len()).collect();
        longest.sort_by(|&a, &b| lengths[b].cmp(&lengths[a]).then(a.cmp(&b)));
        longest.truncate(limit);
        let end = |endpoint: &Endpoint| ReportEndpoint {
            footprint: endpoint.footprint.clone(),
            reference: reference(endpoint.pad.footprint),
            pad: endpoint.pad.number.as_str().to_owned(),
            position: endpoint.position,
        };
        let longest_rows = longest
            .iter()
            .map(|&index| LongAirwire {
                net: net_name(lines[index].net),
                length_nm: lengths[index],
                from: end(&lines[index].from),
                to: end(&lines[index].to),
            })
            .collect();
        let missing_endpoints = ratsnest
            .missing
            .iter()
            .filter(|missing| {
                footprints.is_none_or(|set| {
                    project
                        .board
                        .by_component
                        .get(&missing.terminal.component)
                        .and_then(|&index| project.board.footprints.get(index))
                        .is_some_and(|f| set.contains(&f.id))
                })
            })
            .count();
        let (decoupling, decoupling_incomplete) = self.decoupling_rows(footprints, limit, retired_symbol);
        Ok(PlacementReport {
            airwires: lines.len(),
            length_nm: lengths.iter().sum(),
            crossings,
            crossings_complete: sweep.stop.is_none(),
            crossings_incomplete_reason: (sweep.stop == Some(SweepStop::WorkBudget)).then(|| {
                format!(
                    "The crossing search stopped after examining {budget} candidate pairs of airwires; crossings are a lower bound. Narrow the report with `footprints`."
                )
            }),
            missing_endpoints,
            nets: Ranked::cut(net_rows, limit),
            net_classes: Ranked::cut(class_rows, limit),
            footprints: Ranked::cut(part_rows.into_iter().map(|(_, row)| row).collect(), limit),
            crossing_net_pairs: Ranked::cut(rank_net_pairs(pairs, net_name), limit),
            longest_airwires: Ranked { omitted: lines.len() - longest.len(), rows: longest_rows },
            decoupling,
            decoupling_complete: decoupling_incomplete.is_none(),
            decoupling_incomplete_reason: decoupling_incomplete,
        })
    }

    /// Add up `nets`, keyed by accepted-net index with (airwires, length, crossings), per net
    /// class: longest first, then by name and class ID, with the groups that are not a class last
    /// among equals. A board net takes the classes of the current schematic net its terminals
    /// match; one without such a net is [`ClassGroup::Unresolved`], never guessed by name.
    fn net_class_rows(self, nets: &BTreeMap<usize, (usize, i64, usize)>) -> Vec<ClassRow> {
        let counterparts = self.net_counterparts();
        let registered = super::route_length::signal_path::persistent_nets(self.project(), &counterparts);
        let mut totals = BTreeMap::<(ClassGroup, Option<uuid::Uuid>), (usize, usize, i64)>::new();
        for (net, &(airwires, length_nm, _)) in nets {
            // Only a net that still matches the schematic has known classes. An older project can
            // match without a persistent record, and then it has none.
            let matched = matches!(counterparts.board_to_schematic(*net), super::view::NetCounterpart::Matched(_));
            let classes = registered.get(net).map(|&id| self.net_class_ids(id)).unwrap_or_default();
            let groups: Vec<_> = match (matched, classes.is_empty()) {
                (false, _) => vec![(ClassGroup::Unresolved, None)],
                (true, true) => vec![(ClassGroup::Unclassified, None)],
                (true, false) => classes.into_iter().map(|class| (ClassGroup::Class, Some(class))).collect(),
            };
            for group in groups {
                let total = totals.entry(group).or_default();
                total.0 += 1;
                total.1 += airwires;
                total.2 += length_nm;
            }
        }
        let mut rows: Vec<ClassRow> = totals
            .into_iter()
            .map(|((group, class), (nets, airwires, length_nm))| {
                let name = class.and_then(|class| self.net_class_name(class)).map(str::to_owned);
                ClassRow { group, class, name, nets, airwires, length_nm }
            })
            .collect();
        rows.sort_by(|a, b| b.length_nm.cmp(&a.length_nm).then_with(|| (a.group, &a.name, a.class).cmp(&(b.group, &b.name, b.class))));
        rows
    }

    /// Distances from capacitor pads to the ICs they may decouple, farthest first. A supply net
    /// is an accepted net that reaches a `power_in` terminal of a part that is not a capacitor;
    /// every such part on it is an IC. A capacitor is a part whose symbol's reference prefix
    /// is `C`. Each capacitor pad on a supply net gets one row per IC on that net, measured
    /// straight to the nearest pad the IC has on the net, at the pad positions the ratsnest
    /// uses. Unplaced or unmapped terminals are left out. `footprints` keeps rows whose
    /// capacitor or IC is one of those placements. Ties rank by capacitor reference and pad,
    /// then IC reference, then footprint IDs and net index. A part whose symbol was deleted
    /// keeps its accepted footprint until Update PCB, so it is classified from the symbol the
    /// accepted baseline names (`retired_symbol`), by primary pin types because its pin
    /// function choices went with it; when that symbol is not loaded, its saved reference
    /// still shows a capacitor and nothing shows an IC. Only the
    /// best `limit` rows are kept while the pairs are counted, so a large board never holds
    /// every capacitor and IC pair at once.
    fn decoupling_rows(
        self,
        footprints: Option<&BTreeSet<u64>>,
        limit: usize,
        retired_symbol: RetiredSymbol,
    ) -> (Ranked<DecouplingRow>, Option<String>) {
        let project = self.project();
        let board = &project.board;
        let Some(baseline) = board.baseline.as_ref() else { return (Ranked { rows: Vec::new(), omitted: 0 }, None) };
        let reference = |footprint: u64| board.placement(footprint).and_then(|placement| placement.reference_on(project)).map(str::to_owned);
        let mut ranked = Vec::new();
        let mut total = 0usize;
        let mut unclassified = false;
        for (net, state) in baseline.nets.iter().enumerate() {
            // Placed pads of each footprint on this net, and whether that part is a capacitor
            // or has a supply pin here.
            let mut parts = BTreeMap::<u64, (bool, bool, Vec<(String, Point)>)>::new();
            let mut unknown = false;
            for key in &state.terminals {
                let Some(footprint) = board.by_component.get(&key.component).and_then(|&index| board.footprints.get(index)) else { continue };
                let (capacitor, supply) = match project.components.get(&key.component) {
                    Some(part) => (
                        part.definition.reference_prefix() == "C",
                        part.definition
                            .pins()
                            .iter()
                            .any(|pin| pin.number == key.terminal && project.effective_pin(part, pin).1 == crate::schematic::ElectricalType::PowerIn),
                    ),
                    None => match baseline.components.get(&key.component) {
                        Some(retired) => match retired_symbol(retired) {
                            Some(symbol) => {
                                let pin = symbol.pins().iter().find(|pin| pin.number == key.terminal);
                                let power = crate::schematic::ElectricalType::PowerIn;
                                // The deleted part no longer records its chosen function. The
                                // supply role is still known if every function agrees on it.
                                let ambiguous = pin.is_some_and(|pin| {
                                    pin.alternates.iter().any(|function| (function.electrical_type == power) != (pin.electrical_type == power))
                                });
                                unknown |= ambiguous;
                                (symbol.reference_prefix() == "C", !ambiguous && pin.is_some_and(|pin| pin.electrical_type == power))
                            }
                            None => {
                                unknown = true;
                                (retired.reference.split(|c: char| !c.is_ascii_alphabetic()).next() == Some("C"), false)
                            }
                        },
                        None => continue,
                    },
                };
                let entry = parts.entry(footprint.id).or_default();
                entry.0 = capacitor;
                entry.1 |= supply;
                for number in footprint.pads_for(&key.terminal) {
                    if let Some(position) = footprint.pad_position(number, board) {
                        entry.2.push((number.as_str().to_owned(), position));
                    }
                }
            }
            // An unclassified part could be a capacitor or an IC, so it matters on any net it shares.
            unclassified |= unknown && parts.len() > 1;
            let end = |footprint: u64, (pad, position): &(String, Point)| ReportEndpoint {
                footprint: format!("footprint-{footprint}"),
                reference: reference(footprint),
                pad: pad.clone(),
                position: *position,
            };
            let ics: Vec<_> = parts.iter().filter(|(_, (capacitor, supply, pads))| !capacitor && *supply && !pads.is_empty()).collect();
            for (&capacitor, (_, _, pads)) in parts.iter().filter(|(_, (capacitor, _, _))| *capacitor) {
                for pad in pads {
                    for &(&ic, (_, _, ic_pads)) in &ics {
                        if footprints.is_some_and(|set| !set.contains(&capacitor) && !set.contains(&ic)) {
                            continue;
                        }
                        let Some((distance_nm, nearest)) = ic_pads
                            .iter()
                            .map(|other| (airwire_length_nm(pad.1, other.1), other))
                            .min_by_key(|(distance, other)| (*distance, &other.0))
                        else {
                            continue;
                        };
                        let row = DecouplingRow {
                            net: baseline.net_name(net).unwrap_or_else(|| "Unresolved net".into()),
                            distance_nm,
                            capacitor: end(capacitor, pad),
                            ic: end(ic, nearest),
                        };
                        total += 1;
                        ranked.push((
                            (Reverse(distance_nm), row.capacitor.reference.clone(), pad.0.clone(), row.ic.reference.clone(), capacitor, ic, net),
                            row,
                        ));
                        if ranked.len() >= limit.saturating_mul(2).max(64) {
                            settle_decoupling(&mut ranked, limit);
                        }
                    }
                }
            }
        }
        settle_decoupling(&mut ranked, limit);
        let incomplete = unclassified.then(|| {
            "A part whose schematic symbol was deleted could not be classified from the accepted board, so decoupling rows may be missing; Update PCB accepts its removal."
                .to_owned()
        });
        (Ranked { omitted: total - ranked.len(), rows: ranked.into_iter().map(|entry| entry.1).collect() }, incomplete)
    }
}

/// Ranking key of one decoupling row: distance (farthest first), capacitor reference and pad,
/// IC reference, then capacitor ID, IC ID and net index.
type DecouplingKey = (Reverse<i64>, Option<String>, String, Option<String>, u64, u64, usize);

/// Sort ranked decoupling entries and drop all but the best `limit`.
fn settle_decoupling(ranked: &mut Vec<(DecouplingKey, DecouplingRow)>, limit: usize) {
    ranked.sort_by(|a, b| a.0.cmp(&b.0));
    ranked.truncate(limit);
}

impl crate::Session {
    /// Answer `pcb.placement_report` without changing revision, history or saved bytes. An
    /// omitted `limit` lists [`DEFAULT_LIMIT`] rows per ranking. A `footprints` entry that
    /// names no placement on the board is `not_found`; a board without accepted connectivity
    /// is `unavailable`.
    pub(crate) fn placement_report_query(&self, params: &Value) -> Result<Value, crate::CommandError> {
        let project = self.open_project()?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(board).ok_or_else(|| crate::CommandError::Unavailable("Board unavailable.".into()))?;
        let limit = params.get("limit").and_then(Value::as_u64).map_or(DEFAULT_LIMIT, |limit| limit as usize);
        let footprints = footprint_filter(view, params)?;
        let report =
            view.placement_report(footprints.as_ref(), limit, &|state| self.libraries.symbol(&state.library, &state.definition, state.revision))?;
        let mut value = serde_json::to_value(&report).map_err(|error| crate::CommandError::Unavailable(error.to_string()))?;
        value["version"] = json!(REPORT_VERSION);
        value["board"] = json!(board.board);
        value["limit"] = json!(limit);
        value["footprint_filter"] = params.get("footprints").cloned().unwrap_or(Value::Null);
        Ok(json!({"revision": self.revision(), "placement_report": value}))
    }
}

/// The placements named by the optional `footprints` parameter, `None` when it is omitted. An
/// entry that names no placement on the board is `not_found`.
pub(super) fn footprint_filter(view: BoardView<'_>, params: &Value) -> Result<Option<BTreeSet<u64>>, crate::CommandError> {
    let Some(ids) = params.get("footprints").and_then(Value::as_array) else { return Ok(None) };
    ids.iter()
        .map(|id| {
            let id = id.as_str().unwrap_or_default();
            view.placement(id).map(|placement| placement.id).ok_or_else(|| crate::CommandError::NotFound(format!("unknown footprint `{id}`")))
        })
        .collect::<Result<BTreeSet<u64>, _>>()
        .map(Some)
}

#[cfg(test)]
mod tests;
