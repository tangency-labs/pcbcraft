//! Read-only placement figures derived from the accepted ratsnest.
//!
//! The report summarises the airwires [`BoardView::ratsnest`] draws, so an agent can compare two
//! placements before routing: total airwire length, proper crossings between airwires, and
//! per-net and per-footprint totals with the longest airwires. It never builds a second
//! connection model; a different display approximation changes these figures with it.

use super::{
    ratsnest::{Airwire, Endpoint},
    view::BoardView,
};
use crate::schematic::Point;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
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

/// Totals for one placed footprint: every airwire with at least one end on it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FootprintRow {
    pub footprint: String,
    pub reference: Option<String>,
    pub airwires: usize,
    pub length_nm: i64,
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
    pub missing_endpoints: usize,
    pub nets: Ranked<NetRow>,
    pub footprints: Ranked<FootprintRow>,
    pub crossing_net_pairs: Ranked<NetPairRow>,
    pub longest_airwires: Ranked<LongAirwire>,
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

/// Call `visit(i, j)` with `i < j` once for every crossing pair, in sweep order, without
/// storing the pairs. A sweep over X keeps only segments whose X range still reaches the
/// current one and tests a pair exactly once its bounding boxes overlap, so the cost is
/// O(n log n) plus the overlapping-box pairs, not a test of every pair. When `visit`
/// returns `Break`, the sweep stops at once, tests no further pair and returns `Break`;
/// otherwise every crossing is visited and it returns `Continue`.
pub fn for_each_crossing(segments: &[(Point, Point)], mut visit: impl FnMut(usize, usize) -> ControlFlow<()>) -> ControlFlow<()> {
    let bounds = |(a, b): (Point, Point)| (a.x_nm.min(b.x_nm), a.x_nm.max(b.x_nm), a.y_nm.min(b.y_nm), a.y_nm.max(b.y_nm));
    let mut order: Vec<usize> = (0..segments.len()).collect();
    order.sort_by_key(|&index| (bounds(segments[index]).0, index));
    let mut active: Vec<usize> = Vec::new();
    for &index in &order {
        let (min_x, _, min_y, max_y) = bounds(segments[index]);
        active.retain(|&other| bounds(segments[other]).1 >= min_x);
        for &other in &active {
            let (_, _, other_min_y, other_max_y) = bounds(segments[other]);
            if other_max_y >= min_y && other_min_y <= max_y && segments_cross(segments[other], segments[index]) {
                visit(other.min(index), other.max(index))?;
            }
        }
        active.push(index);
    }
    ControlFlow::Continue(())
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

impl BoardView<'_> {
    /// Summarise the airwires the ratsnest draws on this board. `footprints` keeps only
    /// airwires with an end on one of those placements and lists only those placements;
    /// `None` reports the whole board. Each ranked list keeps `limit` rows: nets and
    /// footprints by length, longest first; net pairs by crossings, most first; ties by
    /// name or ID, so the same placement always gives the same report. The ratsnest's own
    /// errors, such as a board without accepted connectivity, are `unavailable`; crossings
    /// among more than [`MAX_CROSSING_NET_PAIRS`] net pairs are `cap_exceeded`, with no
    /// partial totals.
    pub fn placement_report(self, footprints: Option<&BTreeSet<u64>>, limit: usize) -> Result<PlacementReport, crate::CommandError> {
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
        let sweep = for_each_crossing(&segments, |left, right| {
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
        if sweep.is_break() {
            return Err(crate::CommandError::CapExceeded(format!(
                "Airwires cross between more than {MAX_CROSSING_NET_PAIRS} pairs of nets; narrow the report with `footprints`."
            )));
        }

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
        Ok(PlacementReport {
            airwires: lines.len(),
            length_nm: lengths.iter().sum(),
            crossings,
            missing_endpoints,
            nets: Ranked::cut(net_rows, limit),
            footprints: Ranked::cut(part_rows.into_iter().map(|(_, row)| row).collect(), limit),
            crossing_net_pairs: Ranked::cut(rank_net_pairs(pairs, net_name), limit),
            longest_airwires: Ranked { omitted: lines.len() - longest.len(), rows: longest_rows },
        })
    }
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
        let footprints = match params.get("footprints").and_then(Value::as_array) {
            None => None,
            Some(ids) => Some(
                ids.iter()
                    .map(|id| {
                        let id = id.as_str().unwrap_or_default();
                        view.placement(id)
                            .map(|placement| placement.id)
                            .ok_or_else(|| crate::CommandError::NotFound(format!("unknown footprint `{id}`")))
                    })
                    .collect::<Result<BTreeSet<u64>, _>>()?,
            ),
        };
        let report = view.placement_report(footprints.as_ref(), limit)?;
        let mut value = serde_json::to_value(&report).map_err(|error| crate::CommandError::Unavailable(error.to_string()))?;
        value["version"] = json!(REPORT_VERSION);
        value["board"] = json!(board.board);
        value["limit"] = json!(limit);
        value["footprint_filter"] = params.get("footprints").cloned().unwrap_or(Value::Null);
        Ok(json!({"revision": self.revision(), "placement_report": value}))
    }
}

#[cfg(test)]
mod tests;
