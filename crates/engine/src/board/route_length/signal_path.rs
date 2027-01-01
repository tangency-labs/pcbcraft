//! Read-only length of one signal path that crosses nets through two-terminal
//! series parts, such as a termination resistor or a ferrite.
//!
//! The path runs from a `from` pad to a `to` pad. Each net it crosses is one
//! segment, measured by the same pad-to-pad walk as `pcb.measure_routes`
//! ([`super::path_report`]); each series part between two segments adds the
//! straight distance between its two pad centres. The series parts are either
//! named in `through` or found as the only chain of two-pad parts between the
//! end nets, whose intermediate nets join nothing else.
//! Any choice the board does not settle (two candidate chains of any length, a branching
//! `through` list, a part with more than two pads) is a status with a reason,
//! never a guess.
//!
//! Finding the chain costs a bounded number of passes over the series parts,
//! whatever its length: one breadth-first search for the shortest chain, one
//! bridge search to decide whether a second chain exists, and at most one more
//! breadth-first search to name it.

use super::{conventions, path_report, stackup_layers, unmeasured};
use crate::{
    CommandError, Project, Session,
    board::{
        power::{
            pad_name,
            voltage_drop::graph::{self, ZoneCopper},
        },
        view::{BoardView, FootprintView, NetCounterpart, NetCounterparts},
    },
    nets::State,
    schematic::Point,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use uuid::Uuid;

/// Measure the routed length of a path from one pad to another through
/// two-terminal series parts on different nets. When both pads are on one net,
/// the path is that net's single segment with no series parts; naming series
/// parts in `through` then makes it `unsupported`, since they would go unused.
pub const MEASURE_SIGNAL_PATH: &str = "pcb.measure_signal_path";

/// Version of the signal-path report contract, raised when the report shape changes.
const REPORT_VERSION: u8 = 1;

/// Candidate series parts named in an ambiguity before the list is truncated.
const MAX_CANDIDATES: usize = 16;

/// One placed part with exactly two pads on two different nets.
struct SeriesPart {
    footprint: String,
    reference: String,
    /// Pad number, net membership and pad centre of each pad, in footprint order.
    pads: [(String, usize, Point); 2],
}

impl SeriesPart {
    /// The pad index on `net`, if the part has a pad there.
    fn pad_on(&self, net: usize) -> Option<usize> {
        self.pads.iter().position(|(_, membership, _)| *membership == net)
    }

    /// The span convention: the straight distance between the two pad centres.
    fn span_nm(&self) -> i64 {
        let (a, b) = (self.pads[0].2, self.pads[1].2);
        ((b.x_nm - a.x_nm) as f64).hypot((b.y_nm - a.y_nm) as f64).round() as i64
    }

    /// The `footprint (reference)` label used in reasons.
    fn label(&self) -> String {
        if self.reference.is_empty() { self.footprint.clone() } else { format!("{} ({})", self.footprint, self.reference) }
    }
}

/// How one footprint qualifies as a series part.
enum Qualifies {
    Yes(SeriesPart),
    /// Not a two-terminal series part, with the reason.
    No(String),
}

/// Classify one placed footprint: exactly two pads, each on a net, the nets different.
fn classify(footprint: &FootprintView<'_>) -> Qualifies {
    let label = if footprint.reference.is_empty() { footprint.id.clone() } else { format!("{} ({})", footprint.id, footprint.reference) };
    if footprint.pads.len() != 2 {
        return Qualifies::No(format!("{label} has {} pads; only two-terminal series parts are measured", footprint.pads.len()));
    }
    let mut pads: Vec<(String, usize, Point)> = Vec::with_capacity(2);
    for pad in &footprint.pads {
        let Some(membership) = pad.net_membership else {
            return Qualifies::No(format!("pad {} of {label} is on no net", pad.number));
        };
        pads.push((pad.number.clone(), membership, pad.center));
    }
    if pads[0].1 == pads[1].1 {
        return Qualifies::No(format!("both pads of {label} are on one net, so it is not a series part"));
    }
    let second = pads.pop();
    let first = pads.pop();
    let (Some(first), Some(second)) = (first, second) else {
        return Qualifies::No(format!("{label} does not have two pads"));
    };
    Qualifies::Yes(SeriesPart { footprint: footprint.id.clone(), reference: footprint.reference.to_string(), pads: [first, second] })
}

/// One series part in walking order: the part and the index of the pad the path enters it on.
type Step = (usize, usize);

/// The outcome of choosing the series chain.
enum Chain {
    /// The parts in walking order from the `from` net to the `to` net.
    Found(Vec<Step>),
    /// No chain is measurable: a status, reasons and any candidate parts.
    Refused(&'static str, Vec<String>, Vec<String>),
}

/// Order the explicitly named series parts into one chain from `from_net` to `to_net`.
///
/// At each net exactly one remaining part must continue: none is `unsupported`
/// (the parts do not join the pads), two or more is a branch, also `unsupported`.
/// A chain that returns to a net it already crossed, or leaves named parts
/// unused, is `unsupported` too.
fn explicit_chain(parts: &[SeriesPart], from_net: usize, to_net: usize, name: &dyn Fn(usize) -> String) -> Chain {
    let mut remaining: BTreeSet<usize> = (0..parts.len()).collect();
    let mut crossed = BTreeSet::from([from_net]);
    let mut current = from_net;
    let mut steps = Vec::new();
    while current != to_net {
        let next: Vec<usize> = remaining.iter().copied().filter(|index| parts[*index].pad_on(current).is_some()).collect();
        match next.as_slice() {
            [] => {
                return Chain::Refused("unsupported", vec![format!("no part in through continues the path from net {}", name(current))], Vec::new());
            }
            [part] => {
                let entry = parts[*part].pad_on(current).unwrap_or_default();
                remaining.remove(part);
                steps.push((*part, entry));
                current = parts[*part].pads[1 - entry].1;
                if !crossed.insert(current) {
                    return Chain::Refused(
                        "unsupported",
                        vec![format!("the path returns to net {} after {}", name(current), parts[*part].label())],
                        Vec::new(),
                    );
                }
            }
            several => {
                let labels: Vec<String> = several.iter().map(|index| parts[*index].label()).collect();
                return Chain::Refused(
                    "unsupported",
                    vec![format!("the path branches at net {}: {} all continue from it", name(current), labels.join(", "))],
                    several.iter().map(|index| parts[*index].footprint.clone()).collect(),
                );
            }
        }
    }
    if !remaining.is_empty() {
        let labels: Vec<String> = remaining.iter().map(|index| parts[*index].label()).collect();
        return Chain::Refused("unsupported", vec![format!("{} in through are not between the from and to pads", labels.join(", "))], Vec::new());
    }
    Chain::Found(steps)
}

/// A net reached by the breadth-first search: its distance in parts, the
/// number of shortest chains to it (saturating at two), and the part and net it
/// was first reached through.
type Reached = (usize, u8, Option<(usize, usize)>);

/// Each net's series parts, by index into `parts`, in part order.
fn adjacency(parts: &[SeriesPart]) -> BTreeMap<usize, Vec<usize>> {
    let mut adjacency: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (index, part) in parts.iter().enumerate() {
        for (_, net, _) in &part.pads {
            adjacency.entry(*net).or_default().push(index);
        }
    }
    adjacency
}

/// Breadth-first net distances from `start` over the series parts, with the
/// number of shortest chains to each net (saturating at two) and the part and
/// net each net was first reached through. The part `skip`, when given, is
/// treated as absent, so the search finds chains that avoid it.
fn distances(parts: &[SeriesPart], adjacency: &BTreeMap<usize, Vec<usize>>, start: usize, skip: Option<usize>) -> BTreeMap<usize, Reached> {
    let mut reached: BTreeMap<usize, Reached> = BTreeMap::from([(start, (0, 1, None))]);
    let mut queue = VecDeque::from([start]);
    while let Some(net) = queue.pop_front() {
        let (distance, count, _) = reached[&net];
        for &part in adjacency.get(&net).into_iter().flatten().filter(|part| Some(**part) != skip) {
            let entry = parts[part].pad_on(net).unwrap_or_default();
            let other = parts[part].pads[1 - entry].1;
            match reached.get_mut(&other) {
                None => {
                    reached.insert(other, (distance + 1, count, Some((part, net))));
                    queue.push_back(other);
                }
                Some((other_distance, other_count, _)) if *other_distance == distance + 1 => *other_count = (*other_count + count).min(2),
                Some(_) => {}
            }
        }
    }
    reached
}

/// The chain to `net` recorded by a breadth-first search, in walking order from
/// its start; empty when `net` is the start. Each net's first-reached part
/// gives a chain that never crosses a net twice.
fn walk_back(parts: &[SeriesPart], reached: &BTreeMap<usize, Reached>, mut net: usize) -> Vec<Step> {
    let mut steps = Vec::new();
    while let Some((_, _, Some((part, before)))) = reached.get(&net) {
        steps.push((*part, parts[*part].pad_on(*before).unwrap_or_default()));
        net = *before;
    }
    steps.reverse();
    steps
}

/// The series parts that are bridges in the component of `start`: parts whose
/// removal disconnects their two nets.
///
/// One depth-first search over nets (Tarjan's bridge test) with an explicit
/// stack, so long chains cannot overflow the call stack. Each net and part is
/// visited a bounded number of times. Only the part a net was reached by is
/// skipped when looking back, by part rather than by net, so two parts joining
/// the same pair of nets are a cycle and neither is a bridge.
fn bridges(parts: &[SeriesPart], adjacency: &BTreeMap<usize, Vec<usize>>, start: usize) -> BTreeSet<usize> {
    // Each discovered net's discovery order and lowest order reachable from its subtree.
    let mut order: BTreeMap<usize, (usize, usize)> = BTreeMap::from([(start, (0, 0))]);
    let mut found = BTreeSet::new();
    // Each frame: the net, the part it was reached by, and the next adjacency index.
    let mut stack: Vec<(usize, Option<usize>, usize)> = vec![(start, None, 0)];
    while let Some(frame) = stack.last_mut() {
        let (net, via, cursor) = *frame;
        if let Some(&part) = adjacency.get(&net).and_then(|edges| edges.get(cursor)) {
            frame.2 += 1;
            if Some(part) == via {
                continue;
            }
            let entry = parts[part].pad_on(net).unwrap_or_default();
            let other = parts[part].pads[1 - entry].1;
            if let Some(&(discovered, _)) = order.get(&other) {
                if let Some((_, low)) = order.get_mut(&net) {
                    *low = (*low).min(discovered);
                }
            } else {
                let next = order.len();
                order.insert(other, (next, next));
                stack.push((other, Some(part), 0));
            }
            continue;
        }
        stack.pop();
        let (Some(part), Some(&(parent, _, _))) = (via, stack.last()) else {
            continue;
        };
        let low = order.get(&net).map_or(0, |(_, low)| *low);
        if let Some((discovered, parent_low)) = order.get_mut(&parent) {
            *parent_low = (*parent_low).min(low);
            if low > *discovered {
                found.insert(part);
            }
        }
    }
    found
}

/// One step of the search in [`parts_between`]: the net, the part it was reached by with the number
/// of open parts before it, and the next adjacency index.
type Frame = (usize, Option<(usize, usize)>, usize);

/// Every part on any chain from `from_net` to `to_net` that crosses no net twice.
///
/// With one more part joining the two end nets, these are the parts that lie on a cycle with it:
/// its biconnected component. One depth-first search finds that component (Tarjan's algorithm
/// with an explicit stack), starting along the extra part. Each net and part is visited a bounded
/// number of times, whatever the number of chains.
fn parts_between(parts: &[SeriesPart], from_net: usize, to_net: usize) -> Vec<usize> {
    if from_net == to_net {
        return Vec::new();
    }
    let adjacency = adjacency(parts);
    // Each discovered net's discovery order and lowest order reachable from its subtree.
    let mut order: BTreeMap<usize, (usize, usize)> = BTreeMap::from([(from_net, (0, 0)), (to_net, (1, 0))]);
    // The parts walked so far that may still share a component with the extra part.
    let mut open: Vec<usize> = Vec::new();
    // The extra part leads to the first frame.
    let mut stack: Vec<Frame> = vec![(to_net, None, 0)];
    while let Some(frame) = stack.last_mut() {
        let (net, via, cursor) = *frame;
        let (discovered, low) = order.get(&net).copied().unwrap_or_default();
        if let Some(&part) = adjacency.get(&net).and_then(|edges| edges.get(cursor)) {
            frame.2 += 1;
            if via.is_some_and(|(via, _)| via == part) {
                continue;
            }
            let entry = parts[part].pad_on(net).unwrap_or_default();
            let other = parts[part].pads[1 - entry].1;
            match order.get(&other) {
                Some(&(earlier, _)) if earlier < discovered => {
                    open.push(part);
                    order.insert(net, (discovered, low.min(earlier)));
                }
                // Already walked from the other side.
                Some(_) => {}
                None => {
                    let next = order.len();
                    order.insert(other, (next, next));
                    stack.push((other, Some((part, open.len())), 0));
                    open.push(part);
                }
            }
            continue;
        }
        stack.pop();
        let (Some((_, before)), Some(&(parent, _, _))) = (via, stack.last()) else { continue };
        if let Some((discovered, parent_low)) = order.get_mut(&parent) {
            *parent_low = (*parent_low).min(low);
            if low >= *discovered {
                // Nothing below `parent` leads past it, so no chain comes back from there.
                open.truncate(before);
            }
        }
    }
    open
}

/// A second chain from `from_net` to `to_net` besides `chosen`, if one exists.
///
/// Another chain that never crosses a net twice exists exactly when some part
/// of `chosen` is not a bridge. If every chosen part is a bridge, every chain
/// between the end nets uses all of them, and a chain that never crosses a net
/// twice and contains the whole of `chosen` is `chosen`. If a chosen part is
/// not a bridge, its nets stay joined without it, so a search that skips it
/// still reaches `to_net` along a different chain. So one bridge search and at
/// most one further breadth-first search decide it, whatever the chain length.
fn alternative_chain(
    parts: &[SeriesPart],
    adjacency: &BTreeMap<usize, Vec<usize>>,
    from_net: usize,
    to_net: usize,
    chosen: &[Step],
) -> Option<Vec<Step>> {
    let bridges = bridges(parts, adjacency, from_net);
    let &(skip, _) = chosen.iter().find(|(part, _)| !bridges.contains(part))?;
    let reached = distances(parts, adjacency, from_net, Some(skip));
    reached.contains_key(&to_net).then(|| walk_back(parts, &reached, to_net))
}

/// Find the series chain automatically: the only chain of two-pad series parts
/// from `from_net` to `to_net`.
///
/// No chain is `unsupported`. Two or more chains with the fewest parts are
/// `ambiguous`, naming the parts that lie on any of them. A unique shortest
/// chain is still `ambiguous` when any other chain joins the nets, whatever
/// its length: two shunt parts joined through a shared reference net are
/// shorter than a series chain of three, so the fewest parts can be the wrong
/// path. That result names the parts of both chains and leaves the choice to
/// `through`. Finally, every net the only chain crosses between its parts must
/// join exactly the two pads of those parts (`pad_counts` holds every placed
/// pad per net); a crossed net with any other pad may be a shunt through a
/// shared net, and is `ambiguous` too, naming the chain's parts.
fn automatic_chain(
    parts: &[SeriesPart],
    from_net: usize,
    to_net: usize,
    pad_counts: &BTreeMap<usize, usize>,
    name: &dyn Fn(usize) -> String,
) -> Chain {
    let adjacency = adjacency(parts);
    let forward = distances(parts, &adjacency, from_net, None);
    let Some(&(length, count, _)) = forward.get(&to_net) else {
        return Chain::Refused(
            "unsupported",
            vec![format!(
                "no chain of two-pad series parts joins net {} to net {}; parts with more than two pads are not followed, so name the parts in through",
                name(from_net),
                name(to_net)
            )],
            Vec::new(),
        );
    };
    if count > 1 {
        let backward = distances(parts, &adjacency, to_net, None);
        let on_shortest = |part: &SeriesPart| {
            let [(_, a, _), (_, b, _)] = &part.pads;
            let joins = |near: &usize, far: &usize| {
                forward.get(near).zip(backward.get(far)).is_some_and(|((before, _, _), (after, _, _))| before + 1 + after == length)
            };
            joins(a, b) || joins(b, a)
        };
        let candidates: Vec<String> = parts.iter().filter(|part| on_shortest(part)).map(|part| part.footprint.clone()).take(MAX_CANDIDATES).collect();
        return Chain::Refused(
            "ambiguous",
            vec![format!(
                "more than one chain of {length} series part(s) joins net {} to net {}; name the parts in through",
                name(from_net),
                name(to_net)
            )],
            candidates,
        );
    }
    let steps = walk_back(parts, &forward, to_net);
    if let Some(other) = alternative_chain(parts, &adjacency, from_net, to_net, &steps) {
        let labels = |chain: &[Step]| chain.iter().map(|&(part, _)| parts[part].label()).collect::<Vec<_>>().join(", ");
        let mut candidates: Vec<String> = Vec::new();
        for &(part, _) in steps.iter().chain(&other) {
            let footprint = &parts[part].footprint;
            if !candidates.contains(footprint) {
                candidates.push(footprint.clone());
            }
        }
        candidates.truncate(MAX_CANDIDATES);
        return Chain::Refused(
            "ambiguous",
            vec![format!(
                "more than one chain of series parts joins net {} to net {}: {} and {}; the shorter one may be a shunt through a shared net, so name the parts in through",
                name(from_net),
                name(to_net),
                labels(&steps[..]),
                labels(&other[..])
            )],
            candidates,
        );
    }
    let shared: Vec<String> = steps[..steps.len().saturating_sub(1)]
        .iter()
        .filter_map(|&(part, entry)| {
            let net = parts[part].pads[1 - entry].1;
            let pads = pad_counts.get(&net).copied().unwrap_or_default();
            (pads != 2).then(|| format!("net {} after {} joins {pads} pads, not only the two of the chain", name(net), parts[part].label()))
        })
        .collect();
    if !shared.is_empty() {
        let mut reasons = shared;
        reasons.push("the only chain may be a shunt through a shared net rather than the series path; name the parts in through".into());
        return Chain::Refused("ambiguous", reasons, steps.iter().map(|&(part, _)| parts[part].footprint.clone()).collect());
    }
    Chain::Found(steps)
}

/// Each board membership's active registry identity, used for zone matching and
/// the reported segment targets, resolved once per request from `counterparts`.
///
/// A record resolves as a persistent target does in
/// [`crate::board::power::resolve_net_membership`]: its primary anchor gives the
/// current schematic net, and that net's matched board membership is the
/// record's. A record with no terminal counterpart falls back to its via-intent
/// membership; one whose net awaits a board update maps to nothing, and
/// board-local nets have no record. When two records reach one membership, the
/// first active one in registry order is kept.
pub(crate) fn persistent_nets(project: &Project, counterparts: &NetCounterparts) -> BTreeMap<usize, Uuid> {
    let connectivity = project.borrowed_electrical_connectivity();
    let intent = project.board_intent_memberships();
    let mut nets = BTreeMap::new();
    for record in project.net_registry.records.iter().filter(|record| matches!(record.state, State::Active {})) {
        let Some(index) = project.anchor_endpoint(&record.primary).and_then(|endpoint| connectivity.net_index_for_endpoint(endpoint)) else {
            continue;
        };
        let membership = match counterparts.schematic_to_board(index) {
            NetCounterpart::Matched(membership) => Some(membership),
            NetCounterpart::PendingUpdate => None,
            NetCounterpart::Unavailable => intent.ids.get(&record.id).copied(),
        };
        if let Some(membership) = membership {
            nets.entry(membership).or_insert(record.id);
        }
    }
    nets
}

/// A `footprint:pad` geometry name as its two parts.
fn split_pad(name: &str) -> (&str, &str) {
    name.split_once(':').unwrap_or((name, ""))
}

/// Combine segment statuses: `unsupported` outranks `ambiguous`, which outranks
/// `not_connected`; all `measured` is `measured`.
fn overall_status(statuses: &[&str]) -> &'static str {
    ["unsupported", "ambiguous", "not_connected"].into_iter().find(|status| statuses.contains(status)).unwrap_or("measured")
}

impl Session {
    /// Measure one signal path from a pad to a pad through two-terminal series
    /// parts, without changing revision, history or saved bytes.
    ///
    /// `from` and `to` are pads of the explicit or only board; each must be on a
    /// net, and they must differ. Pads on one net give one segment and no series
    /// parts, or `unsupported` when `through` names parts they would leave
    /// unused. With `through`, those footprints are the series parts, ordered by
    /// walking from `from`; without it, the only chain of two-pad parts between
    /// the end nets is used, never passing through the footprints that carry the
    /// end pads, and only when each net it crosses joins just the two pads of the
    /// chain there. A second chain of any length makes the path `ambiguous`.
    /// Footprints pending removal by a board update are never series parts: named
    /// in `through` they make the path `unsupported`. An unknown pad or `through`
    /// footprint is `NotFound`; a chain that cannot be chosen is reported with a
    /// status rather than refused. A segment whose net awaits a board update, or
    /// whose end pad has no copper, is `unsupported` while the other segments are
    /// still measured. Each segment lists at most 1000 path objects, with
    /// `object_total` counting all of them.
    pub(crate) fn measure_signal_path_query(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let (from, to) = (pad_name(params, "from")?, pad_name(params, "to")?);
        let through = params.get("through").and_then(Value::as_array).map(Vec::as_slice);
        let copper = graph::BoardCopper::prepare(view);
        let mut report = signal_path(project, view, copper.as_ref(), &view.net_counterparts(), &from, &to, through)?;
        for segment in report["segments"].as_array_mut().into_iter().flatten() {
            super::cap_path_objects(segment);
        }
        report["board"] = json!(board);
        Ok(json!({"revision": self.revision(), "signal_path": report}))
    }
}

/// A net's name on the board, or its number when it has none.
fn net_name(view: BoardView<'_>, net: usize) -> String {
    view.net_membership_name(net).unwrap_or_else(|| format!("#{net}"))
}

/// The series chain chosen between two pads.
struct Selection {
    from_net: usize,
    /// The parts the chain's steps index.
    parts: Vec<SeriesPart>,
    chain: Chain,
}

/// A board's placed footprints, read once so several paths can choose their series chains. It
/// reads pads and their nets only, never copper, so a routing error cannot affect the choice.
pub(crate) struct PlacedFootprints<'a> {
    view: BoardView<'a>,
    footprints: Vec<FootprintView<'a>>,
}

impl<'a> PlacedFootprints<'a> {
    pub(crate) fn new(view: BoardView<'a>) -> Self {
        Self { view, footprints: view.footprints().collect() }
    }

    /// Whether a `footprint:pad` geometry name is on a net, or `None` when it is not placed.
    pub(crate) fn has_net(&self, name: &str) -> Option<bool> {
        let (footprint, number) = split_pad(name);
        let placed = self.footprints.iter().find(|placed| placed.id == footprint)?;
        placed.pads.iter().find(|pad| pad.number == number).map(|pad| pad.net_membership.is_some())
    }

    /// Why no series chain can be chosen between two `footprint:pad` geometry names without
    /// `through`, or no reasons when [`signal_path`] would find one. Fails as that does for equal,
    /// unplaced and unconnected pads.
    pub(crate) fn chain_refusal(&self, from: &str, to: &str) -> Result<Vec<String>, CommandError> {
        Ok(match self.select(from, to, None)?.chain {
            Chain::Found(_) => Vec::new(),
            Chain::Refused(_, reasons, _) => reasons,
        })
    }

    /// The nets that a path between two `footprint:pad` geometry names can run on: those of both
    /// pads and of every series part on any chain between them, however many there are. A part
    /// waiting for removal by Update PCB still counts, by the board's pad nets, since its copper
    /// is still on the board. Fails as [`signal_path`] does for equal, unplaced and unconnected
    /// pads, and when no chain joins the pads.
    pub(crate) fn chain_nets(&self, from: &str, to: &str) -> Result<BTreeSet<usize>, CommandError> {
        let [from_net, to_net] = self.end_nets(from, to)?;
        let parts = self.automatic_parts(from, to, true);
        let between = parts_between(&parts, from_net, to_net);
        if between.is_empty() && from_net != to_net {
            return Err(CommandError::Unavailable("No chain of two-pad series parts joins the pads.".into()));
        }
        Ok(between.into_iter().flat_map(|part| parts[part].pads.iter().map(|pad| pad.1)).chain([from_net, to_net]).collect())
    }

    /// The nets of both end pads. Fails for equal, unplaced and unconnected pads.
    fn end_nets(&self, from: &str, to: &str) -> Result<[usize; 2], CommandError> {
        if from == to {
            return Err(CommandError::InvalidParams("The from and to pads must differ.".into()));
        }
        let footprints = &self.footprints;
        let net_of = |name: &str, role: &str| -> Result<usize, CommandError> {
            let (footprint, number) = split_pad(name);
            let pad = footprints
                .iter()
                .find(|placed| placed.id == footprint)
                .and_then(|placed| placed.pads.iter().find(|pad| pad.number == number))
                .ok_or_else(|| CommandError::NotFound(format!("The {role} pad is not placed on this board.")))?;
            pad.net_membership.ok_or_else(|| CommandError::InvalidParams(format!("The {role} pad is on no net.")))
        };
        Ok([net_of(from, "from")?, net_of(to, "to")?])
    }

    /// Every part that an automatic chain between two pads can use: those that qualify as series
    /// parts, without the parts that carry the end pads, and without the parts that wait for
    /// removal unless `pending` keeps them.
    fn automatic_parts(&self, from: &str, to: &str, pending: bool) -> Vec<SeriesPart> {
        let ends = [split_pad(from).0, split_pad(to).0];
        self.footprints
            .iter()
            .filter(|placed| (pending || !placed.pending_removal) && !ends.contains(&placed.id.as_str()))
            .filter_map(|placed| match classify(placed) {
                Qualifies::Yes(part) => Some(part),
                Qualifies::No(_) => None,
            })
            .collect()
    }

    /// Choose the series chain from `from` to `to`: the parts named in `through`, or else the only
    /// chain between the pads' nets. See [`signal_path`] for the errors.
    fn select(&self, from: &str, to: &str, through: Option<&[Value]>) -> Result<Selection, CommandError> {
        let footprints = &self.footprints;
        let [from_net, to_net] = self.end_nets(from, to)?;
        let name = |net: usize| net_name(self.view, net);
        let ends = [split_pad(from).0, split_pad(to).0];

        let mut parts: Vec<SeriesPart> = Vec::new();
        let mut refusal: Option<(&str, Vec<String>)> = None;
        if let Some(through) = through {
            for id in through.iter().filter_map(Value::as_str) {
                let placed = footprints
                    .iter()
                    .find(|placed| placed.id == id)
                    .ok_or_else(|| CommandError::NotFound(format!("The through footprint {id} is not placed on this board.")))?;
                if ends.contains(&id) {
                    refusal.get_or_insert(("unsupported", Vec::new())).1.push(format!("{id} carries an end pad, so it cannot be a series part"));
                    continue;
                }
                if placed.pending_removal {
                    refusal
                        .get_or_insert(("unsupported", Vec::new()))
                        .1
                        .push(format!("{id} is pending removal by a board update, so it cannot be a series part"));
                    continue;
                }
                match classify(placed) {
                    Qualifies::Yes(part) => parts.push(part),
                    Qualifies::No(reason) => refusal.get_or_insert(("unsupported", Vec::new())).1.push(reason),
                }
            }
        } else {
            parts = self.automatic_parts(from, to, false);
        }
        let chain = match refusal {
            Some((status, reasons)) => Chain::Refused(status, reasons, Vec::new()),
            None if through.is_some() => explicit_chain(&parts, from_net, to_net, &name),
            None => {
                let mut pad_counts: BTreeMap<usize, usize> = BTreeMap::new();
                for pad in footprints.iter().flat_map(|placed| &placed.pads) {
                    if let Some(net) = pad.net_membership {
                        *pad_counts.entry(net).or_default() += 1;
                    }
                }
                automatic_chain(&parts, from_net, to_net, &pad_counts, &name)
            }
        };
        Ok(Selection { from_net, parts, chain })
    }
}

/// Measure one signal path between two `footprint:pad` geometry names on the board, returning
/// the `signal_path` report body without its `board` field, which the caller adds.
///
/// `through`, when given, names the series parts' footprint IDs; otherwise the only chain of
/// two-pad parts between the end nets is used. `copper` and `counterparts` are the board-wide
/// inputs prepared once per request, so several paths share them; a `copper` preparation error
/// is returned only once a chain is found and a segment needs measuring. Equal pads are
/// `InvalidParams`, an unplaced pad or `through` footprint is `NotFound` and a pad on no net is
/// `InvalidParams`. A chain that cannot be chosen, and segment copper that cannot be measured,
/// are statuses with reasons, not errors. Each measured segment lists every object it crosses;
/// the command reply caps the lists ([`super::cap_path_objects`]).
pub(crate) fn signal_path(
    project: &Project,
    view: BoardView<'_>,
    copper: Result<&graph::BoardCopper<'_>, &CommandError>,
    counterparts: &NetCounterparts,
    from: &str,
    to: &str,
    through: Option<&[Value]>,
) -> Result<Value, CommandError> {
    let footprints = PlacedFootprints::new(view);
    let Selection { from_net, parts, chain } = footprints.select(from, to, through)?;
    let name = |net: usize| net_name(view, net);
    let mut report = json!({
        "version": REPORT_VERSION,
        "from": super::pad_value(from),
        "to": super::pad_value(to),
        "series_selection": if through.is_some() { "explicit" } else { "automatic" },
        "conventions": signal_conventions()
    });
    let steps = match chain {
        Chain::Found(steps) => steps,
        Chain::Refused(status, reasons, candidates) => {
            report["status"] = json!(status);
            report["reasons"] = json!(reasons);
            report["candidates"] = json!(candidates);
            report["segments"] = json!([]);
            report["series_parts"] = json!([]);
            report["length_nm"] = Value::Null;
            report["barrel_length_nm"] = Value::Null;
            report["with_vias_nm"] = Value::Null;
            return Ok(report);
        }
    };

    // Segment k runs on the k-th net crossed, between the pad the path
    // enters that net on and the pad it leaves it by.
    let mut segment_ends: Vec<(usize, String, String)> = Vec::new();
    let (mut net, mut start) = (from_net, from.to_owned());
    for &(part, entry) in &steps {
        let series = &parts[part];
        segment_ends.push((net, start, format!("{}:{}", series.footprint, series.pads[entry].0)));
        net = series.pads[1 - entry].1;
        start = format!("{}:{}", series.footprint, series.pads[1 - entry].0);
    }
    segment_ends.push((net, start, to.to_owned()));

    let mut segments: Vec<Value> = Vec::new();
    let mut layers = None;
    let registered = persistent_nets(project, counterparts);
    for (index, (net, start, end)) in segment_ends.iter().enumerate() {
        let persistent = registered.get(net).copied();
        let mut segment = if counterparts.board_to_schematic(*net) == NetCounterpart::PendingUpdate {
            // The net's registry identity, and so its filled zones, cannot be
            // matched until the update is reviewed.
            unmeasured("unsupported", vec!["a board update is pending for this net; review it before measuring".into()])
        } else {
            let copper = copper.map_err(Clone::clone)?;
            let mut topology = graph::topology_in(copper, *net, persistent, ZoneCopper::TouchedFillOrOutline)?;
            let layers = layers.get_or_insert_with(|| stackup_layers(view, &topology));
            match path_report(view, &mut topology, start, end, layers) {
                // Both pads are placed on this net, so a missing node is a pad with no copper.
                Err(CommandError::NotFound(_)) => {
                    unmeasured("unsupported", vec![format!("{start} or {end} has no copper, so no routed length reaches it")])
                }
                other => other?,
            }
        };
        segment["index"] = json!(index);
        segment["net"] = json!({
            "name": view.net_membership_name(*net),
            "target": persistent.map(|id| json!({"kind": "persistent", "project": project.id, "scope": project.net_scope(), "net": id}))
        });
        segment["from"] = super::pad_value(start);
        segment["to"] = super::pad_value(end);
        segments.push(segment);
    }
    let series_parts: Vec<Value> = steps
        .iter()
        .map(|&(part, entry)| {
            let series = &parts[part];
            json!({
                "footprint": series.footprint,
                "reference": series.reference,
                "from": {"footprint": series.footprint, "pad": series.pads[entry].0},
                "to": {"footprint": series.footprint, "pad": series.pads[1 - entry].0},
                "span_nm": series.span_nm()
            })
        })
        .collect();

    let statuses: Vec<&str> = segments.iter().map(|segment| segment["status"].as_str().unwrap_or("unsupported")).collect();
    let status = overall_status(&statuses);
    let mut reasons: Vec<String> = Vec::new();
    for (segment, (net, start, end)) in segments.iter().zip(&segment_ends) {
        if segment["status"] == "measured" {
            continue;
        }
        for reason in segment["reasons"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            reasons.push(format!(
                "segment {} on net {} from {start} to {end} is {}: {reason}",
                segment["index"],
                name(*net),
                segment["status"].as_str().unwrap_or_default()
            ));
        }
    }
    let (length, barrels) = if status == "measured" {
        let routed: i64 = segments.iter().filter_map(|segment| segment["length_nm"].as_i64()).sum();
        let spans: i64 = series_parts.iter().filter_map(|part| part["span_nm"].as_i64()).sum();
        let barrels = segments.iter().try_fold(0_i64, |total, segment| segment["barrel_length_nm"].as_i64().map(|barrel| total + barrel));
        if barrels.is_none() {
            reasons.push("a via barrel's layer distance is unspecified in the stackup".into());
        }
        (Some(routed + spans), barrels)
    } else {
        (None, None)
    };
    report["status"] = json!(status);
    report["reasons"] = json!(reasons);
    report["candidates"] = json!([]);
    report["segments"] = json!(segments);
    report["series_parts"] = json!(series_parts);
    report["length_nm"] = json!(length);
    report["barrel_length_nm"] = json!(barrels);
    report["with_vias_nm"] = json!(length.zip(barrels).map(|(length, barrels)| length + barrels));
    Ok(report)
}

/// The route-length conventions plus the signal-path ones, repeated in every report.
fn signal_conventions() -> Value {
    let mut conventions = conventions();
    conventions["series_span"] = json!("a series part adds the straight distance between its two pad centres; copper inside its pads is not counted");
    conventions["segments"] = json!("each net crossed is one segment, measured between its two pads as pcb.measure_routes measures a path");
    conventions["series_selection"] = json!(
        "without through, the only chain of two-pad series parts between the end nets is used; a second chain of any length, or a chain crossing a net that joins any pad besides the chain's own two, is ambiguous; parts with more than two pads and the footprints carrying the end pads are never followed"
    );
    conventions
}

#[cfg(test)]
pub(crate) mod tests;
