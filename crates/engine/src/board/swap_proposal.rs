//! Read-only pin and gate swap proposals that shorten connections.
//!
//! For each placed part whose pinned symbol declares swap groups, the search tries every exchange
//! those groups allow, measures the accepted nets the exchange would move, and keeps the exchange
//! that saves the most connection length. It repeats on the result until no exchange saves any,
//! so the proposals apply in the order listed. Nothing is edited: applying a swap is a separate,
//! reviewed change.
//!
//! Connection length is the exact Euclidean minimum spanning tree over each accepted net's
//! placed pads, each edge rounded to the nearest nanometre, as the ratsnest draws it on a board
//! without copper. Copper never counts as joining pads, so routed and unrouted nets are measured
//! alike. Clearance and routability are not considered.

use super::{
    Board, Footprint,
    fill::{Fill, FillObservation, IslandComponent},
    pad_groups::{DirectPadTies, JumperSet, accepted_jumpers},
    placement_report::{Ranked, airwire_length_nm},
    ratsnest::{DistSq, dist_sq},
    track::{Copper, CopperItems, IslandBuilder, Land, lands},
    update::{Baseline, NetOrigin, NetState, Package},
    view::BoardView,
};
use crate::schematic::{Point, SymbolDefinition};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};

mod job;
use job::Inputs;
pub use job::Job;

/// The read-only command that proposes length-saving pin and gate swaps.
pub const PROPOSE_SWAPS: &str = "pcb.propose_swaps";

/// Format version of the `swap_proposals` object.
pub const REPORT_VERSION: u32 = 1;

/// Default number of proposals and skipped rows listed.
pub const DEFAULT_LIMIT: usize = super::placement_report::DEFAULT_LIMIT;

/// Most work one search does: each measured net costs the square of its placed pad count.
/// Past it the search stops and keeps the proposals found so far.
pub const MAX_SEARCH_WORK: u64 = 50_000_000;

/// Whether a proposal exchanges whole gates or two pins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SwapKind {
    Gate,
    Pin,
}

/// Why a declared swap group member was left out of the search.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// The part has swap groups but no placement on this board.
    Unplaced,
    /// A terminal of the member maps to no pad, or to a pad the footprint does not define.
    MissingPad,
    /// The accepted symbol, package or net membership is no longer current.
    StaleMapping,
    /// The placed part or one of its counterparts cannot be resolved uniquely.
    IncompatibleMapping,
    /// Copper joins a pad of the member to something else, and `include_routed` was not set.
    Routed,
}

/// One terminal's assignment before and after this step. Net indices address the
/// accepted baseline at the reported revision; null denotes an unwired terminal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Assignment {
    pub terminal: String,
    pub pads: Vec<String>,
    pub old_net: Option<usize>,
    pub proposed_net: Option<usize>,
}

/// One proposed exchange. Each `terminal_map` pair names two physical terminals whose schematic
/// nets trade places; lengths cover `nets` plus any multi-land inter-pad obligations gained or
/// absorbed when a terminal's wired state changes, after every earlier proposal has been applied.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SwapProposal {
    pub footprint: String,
    pub component: String,
    pub assignments: Vec<Assignment>,
    pub reference: Option<String>,
    pub kind: SwapKind,
    /// Unit ID for a gate swap, terminal ID for a pin swap.
    pub from: String,
    pub to: String,
    pub terminal_map: Vec<[String; 2]>,
    /// Affected accepted net indices and corresponding display names, in index order.
    pub net_indices: Vec<usize>,
    pub nets: Vec<String>,
    /// Whether the exchange moves a terminal whose pad has routed copper.
    pub routed: bool,
    pub length_before_nm: i64,
    pub length_after_nm: i64,
    pub drop_nm: i64,
}

/// A part, unit or terminal the search could not move.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SkippedMember {
    pub footprint: Option<String>,
    pub reference: Option<String>,
    pub unit: Option<String>,
    pub terminal: Option<String>,
    pub reason: SkipReason,
}

/// Connection length of every schematic net any proposal changes, plus any multi-land inter-pad
/// obligations absorbed or exposed, before the first proposal and after the last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SwapTotals {
    pub nets: usize,
    pub length_before_nm: i64,
    pub length_after_nm: i64,
    pub drop_nm: i64,
}

/// Proposed swaps in the order they apply, with the members left out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SwapProposals {
    /// Placed parts with swap groups in scope of the search. When `complete` is `false`, the
    /// search may have stopped before reaching some of them.
    pub parts: usize,
    pub proposals: Ranked<SwapProposal>,
    /// Totals cover every proposal, including those past `limit`.
    pub totals: SwapTotals,
    pub skipped: Ranked<SkippedMember>,
    /// `false` when the search reached [`MAX_SEARCH_WORK`]; the listed proposals still apply
    /// in order, but more swaps might save more length.
    pub complete: bool,
    pub incomplete_reason: Option<String>,
}

/// Keep the first `limit` rows and count the rest.
fn cut<T>(mut rows: Vec<T>, limit: usize) -> Ranked<T> {
    let omitted = rows.len().saturating_sub(limit);
    rows.truncate(limit);
    Ranked { rows, omitted }
}

/// Internal jumper island identity `(footprint_id, jumper_set_index)` shared by pads on one part.
type JumperIsland = (u64, usize);

/// One placed pad center paired with its optional internal jumper island.
type PadIsland = (Point, Option<JumperIsland>);

/// Exact Euclidean minimum spanning tree length over `points`, each edge rounded to the nearest
/// nanometre as [`airwire_length_nm`] rounds an airwire. Every minimum spanning tree has the
/// same edge lengths, so the total does not depend on how equal edges are chosen.
#[cfg(test)]
pub(super) fn spanning_length_nm(points: &[Point]) -> i64 {
    let items: Vec<PadIsland> = points.iter().map(|&point| (point, None)).collect();
    spanning_length_islands_nm(&items, &AtomicBool::new(false)).unwrap()
}

/// Exact Euclidean minimum spanning tree length over placed pad islands, each edge rounded to
/// the nearest nanometre as [`airwire_length_nm`] rounds an airwire. Pads sharing the same
/// `Some(island)` (internally jumpered pads on one footprint) are already joined at 0 nm.
fn spanning_length_islands_nm(points: &[PadIsland], cancel: &AtomicBool) -> Result<i64, Exhausted> {
    struct Outside {
        point: Point,
        island: Option<JumperIsland>,
        distance: DistSq,
        near: Point,
    }
    let Some(&(first_point, first_island)) = points.first() else { return Ok(0) };
    let mut tree = vec![first_point];
    let mut outside = Vec::with_capacity(points.len().saturating_sub(1));
    for &(point, island) in &points[1..] {
        if first_island.is_some() && island == first_island {
            tree.push(point);
        } else {
            outside.push(Outside { point, island, distance: dist_sq(first_point, point), near: first_point });
        }
    }
    for &in_tree in &tree[1..] {
        if cancel.load(Ordering::Relaxed) {
            return Err(Exhausted);
        }
        for item in &mut outside {
            let candidate = dist_sq(in_tree, item.point);
            if candidate < item.distance {
                item.distance = candidate;
                item.near = in_tree;
            }
        }
    }
    let mut total = 0_i64;
    while let Some(index) = outside.iter().enumerate().min_by_key(|(_, item)| item.distance).map(|(index, _)| index) {
        if cancel.load(Ordering::Relaxed) {
            return Err(Exhausted);
        }
        let joined = outside.swap_remove(index);
        total += airwire_length_nm(joined.near, joined.point);
        let mut added = vec![joined.point];
        if let Some(group) = joined.island {
            let mut i = 0;
            while i < outside.len() {
                if outside[i].island == Some(group) {
                    added.push(outside.swap_remove(i).point);
                } else {
                    i += 1;
                }
            }
        }
        for item in &mut outside {
            for &in_tree in &added {
                let candidate = dist_sq(in_tree, item.point);
                if candidate < item.distance {
                    item.distance = candidate;
                    item.near = in_tree;
                }
            }
        }
    }
    Ok(total)
}

/// Pads on any island that carries routed copper, a zone contact or more than one pad.
fn routed_from_copper(copper: &Copper, mut wired: BTreeSet<usize>) -> BTreeSet<(String, String)> {
    wired.extend(copper.tracks.values().chain(copper.vias.values()).chain(copper.arcs.values()).copied());
    let mut seen = BTreeSet::new();
    for &island in copper.pads.values() {
        if !seen.insert(island) {
            wired.insert(island);
        }
    }
    copper.pads.iter().filter(|(_, island)| wired.contains(*island)).map(|(key, _)| key.clone()).collect()
}

/// Propagate routed status across internally jumpered pads on each footprint so copper touching
/// an auxiliary or peer jumper pad marks every pad in that jumper set routed.
fn propagate_jumper_routed(routed: &mut BTreeSet<(String, String)>, jumpers: &BTreeMap<u64, Vec<JumperSet<'_>>>) {
    for (&footprint, sets) in jumpers {
        let id = format!("footprint-{footprint}");
        for set in sets {
            if set.pads.iter().any(|&pad| routed.contains(&(id.clone(), pad.to_owned()))) {
                for &pad in &set.pads {
                    routed.insert((id.clone(), pad.to_owned()));
                }
            }
        }
    }
}

/// Bound each contact pass independently of the later search. Never classify a moving pad
/// using partially joined roots, even when the caller explicitly includes routed terminals.
const MAX_CONTACT_WORK: usize = 50_000_000;

/// Check cancellation between batches of the island builder's indexed or pairwise walk.
fn walk_contacts(inputs: &Inputs, budget: usize, mut step: impl FnMut(usize) -> bool) -> Result<(), String> {
    let mut remaining = budget;
    while remaining > 0 {
        inputs.checkpoint()?;
        let batch = remaining.min(256);
        if step(batch) {
            return Ok(());
        }
        remaining -= batch;
    }
    Err(format!("Swap proposals require more than {budget} copper contact work units in one pass"))
}

/// Charge every island, including those with no copper root, across all layers of the fill.
fn zone_contacts(fill: &Fill, inputs: &Inputs, budget: usize) -> Result<BTreeSet<usize>, String> {
    let mut remaining = budget;
    let mut wired = BTreeSet::new();
    for (z, zone) in fill.zones.iter().enumerate() {
        remaining = remaining.checked_sub(zone.islands.len()).ok_or_else(|| format!("Swap proposals exceed {budget} zone islands"))?;
        for i in 0..zone.islands.len() {
            inputs.checkpoint()?;
            if let IslandComponent::Copper(root) = fill.island_component(z, i).ok_or("missing zone contact information")? {
                wired.insert(root);
            }
        }
    }
    Ok(wired)
}

/// Include contacts with tracks, vias, arcs, direct pad overlaps (respecting intentional net
/// ties), internal footprint jumpers and zone fills even if a pad is the only object on a filled
/// island. On zoned boards, capture one ready fill so copper and zone contacts come from the
/// same snapshot, refusing pending, unfilled or failed fills rather than deciding from partial
/// copper. On zero-zone boards, enforce the same pad-group and post-machining checks before
/// building lands so invalid pad copper or groups fail closed.
fn routed_pads(view: BoardView<'_>, jumpers: &BTreeMap<u64, Vec<JumperSet<'_>>>, inputs: &Inputs) -> Result<BTreeSet<(String, String)>, String> {
    inputs.checkpoint()?;
    let mut routed = if let Some(observation) = &inputs.fill {
        let fill = match observation {
            FillObservation::Ready { fill, .. } => fill,
            FillObservation::Pending => return Err("zone fill unavailable for swap proposals".into()),
            FillObservation::Suppressed => return Err("copper pours are removed; pour copper before proposing swaps".into()),
            FillObservation::Failed { message, .. } => return Err(message.clone()),
        };
        routed_from_copper(&fill.copper, zone_contacts(fill, inputs, MAX_CONTACT_WORK)?)
    } else {
        view.require_pad_group_drc_support()?;
        view.require_post_machining_support()?;
        inputs.checkpoint()?;
        let lands = lands(view);
        lands.iter().try_for_each(Land::validate_material)?;
        inputs.checkpoint()?;
        let items = CopperItems { lands: &lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
        let ties = DirectPadTies::capture(view);
        let mut builder = IslandBuilder::try_with_arcs(items)?;
        walk_contacts(inputs, MAX_CONTACT_WORK, |batch| builder.step(batch))?;
        builder.begin_pad_contacts();
        builder.install_direct_pad_ties(&lands, &ties);
        walk_contacts(inputs, MAX_CONTACT_WORK, |batch| builder.step_pads(lands.len(), batch))?;
        let (copper, _) = builder.finish_with_arcs(items);
        routed_from_copper(&copper, BTreeSet::new())
    };
    propagate_jumper_routed(&mut routed, jumpers);
    Ok(routed)
}

/// Terminals of `footprint` anchored by footprint pad groups so they cannot move:
/// - terminals whose pads share an internal jumper set with another terminal (moving one side
///   would split the jumper across nets), and
/// - terminals whose pads (or any pad sharing an accepted internal jumper set with them) belong
///   to a footprint `net_tie` (moving the terminal would redirect the permanent copper bridge).
fn blocked_pad_group_terminals<'a>(board: &Board, footprint: &'a Footprint, sets: &[JumperSet<'_>]) -> BTreeSet<&'a str> {
    let by_pad = footprint.terminals_by_pad();
    let tied_pads: BTreeSet<&str> = board
        .definition_for(footprint)
        .into_iter()
        .flat_map(|definition| &definition.net_ties)
        .flat_map(|group| group.pads.iter().map(String::as_str))
        .collect();
    let mut blocked: BTreeSet<&'a str> = tied_pads.iter().filter_map(|pad| by_pad.get(pad).copied()).collect();
    for set in sets {
        let terminals: BTreeSet<&str> = set.pads.iter().filter_map(|pad| by_pad.get(pad).copied()).collect();
        if terminals.len() > 1 || set.pads.iter().any(|pad| tied_pads.contains(pad)) {
            blocked.extend(terminals);
        }
    }
    blocked
}

/// What the pads of one terminal allow, worst last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Pads {
    Free,
    Routed,
    Incompatible,
    Missing,
}

impl Pads {
    /// Classify the pads a terminal maps to on one placement.
    fn of(board: &Board, footprint: &Footprint, routed: &BTreeSet<(String, String)>, blocked: &BTreeSet<&str>, terminal: &str) -> Self {
        let numbers = footprint.pads_for(terminal);
        if numbers.is_empty() || numbers.iter().any(|&number| footprint.pad_position(number, board).is_none()) {
            return Self::Missing;
        }
        if blocked.contains(terminal) {
            return Self::Incompatible;
        }
        let id = format!("footprint-{}", footprint.id);
        if numbers.iter().any(|number| routed.contains(&(id.clone(), number.as_str().to_owned()))) { Self::Routed } else { Self::Free }
    }

    /// The reason a member in this state is left out, or `None` when the search may move it.
    fn skip(self, include_routed: bool) -> Option<SkipReason> {
        match self {
            Self::Free => None,
            Self::Routed if include_routed => None,
            Self::Routed => Some(SkipReason::Routed),
            Self::Incompatible => Some(SkipReason::IncompatibleMapping),
            Self::Missing => Some(SkipReason::MissingPad),
        }
    }
}

/// One exchange a part's swap groups allow between two movable members.
struct Candidate {
    kind: SwapKind,
    from: String,
    to: String,
    /// Physical terminals whose nets trade places; shared gate terminals are left out.
    pairs: Vec<(String, String)>,
    routed: bool,
}

/// A member left out of one part's search: `(unit, terminal, reason)`.
type LeftOut = (Option<String>, Option<String>, SkipReason);

/// List the exchanges one placed part allows, gates first, each group's members in declared
/// order, and the members that cannot move.
fn part_candidates(
    board: &Board,
    footprint: &Footprint,
    definition: &SymbolDefinition,
    routed: &BTreeSet<(String, String)>,
    jumpers: &[JumperSet<'_>],
    include_routed: bool,
) -> (Vec<Candidate>, Vec<LeftOut>) {
    let groups = definition.swap_groups();
    let blocked = blocked_pad_group_terminals(board, footprint, jumpers);
    let pads = |terminal: &str| Pads::of(board, footprint, routed, &blocked, terminal);
    let mut candidates = Vec::new();
    let mut skipped = Vec::new();
    for group in &groups.gates {
        let Some(first) = group.first() else { continue };
        // A role every member shares, such as a supply pin, stays where it is.
        let moving: Vec<usize> =
            (0..first.terminals.len()).filter(|&role| !group.iter().all(|member| member.terminals.get(role) == first.terminals.get(role))).collect();
        let states: Vec<Pads> = group
            .iter()
            .map(|member| {
                moving.iter().filter_map(|&role| member.terminals.get(role)).map(|terminal| pads(terminal.as_str())).max().unwrap_or(Pads::Free)
            })
            .collect();
        for (member, state) in group.iter().zip(&states) {
            if let Some(reason) = state.skip(include_routed) {
                skipped.push((Some(member.unit.clone()), None, reason));
            }
        }
        for (i, (from, from_state)) in group.iter().zip(&states).enumerate() {
            for (to, to_state) in group.iter().zip(&states).skip(i + 1) {
                if from_state.skip(include_routed).is_some() || to_state.skip(include_routed).is_some() {
                    continue;
                }
                let Ok((from, to)) = definition.gate_swap_pair(&from.unit, &to.unit) else { continue };
                let pairs = from.terminals.iter().cloned().zip(to.terminals.iter().cloned()).filter(|(a, b)| a != b).collect();
                let routed = *from_state == Pads::Routed || *to_state == Pads::Routed;
                candidates.push(Candidate { kind: SwapKind::Gate, from: from.unit.clone(), to: to.unit.clone(), pairs, routed });
            }
        }
    }
    for group in &groups.pins {
        let states: Vec<Pads> = group.iter().map(|terminal| pads(terminal.as_str())).collect();
        for (terminal, state) in group.iter().zip(&states) {
            if let Some(reason) = state.skip(include_routed) {
                skipped.push((None, Some(terminal.clone()), reason));
            }
        }
        for (i, (from, from_state)) in group.iter().zip(&states).enumerate() {
            for (to, to_state) in group.iter().zip(&states).skip(i + 1) {
                if from_state.skip(include_routed).is_some() || to_state.skip(include_routed).is_some() {
                    continue;
                }
                let routed = *from_state == Pads::Routed || *to_state == Pads::Routed;
                if definition.check_pin_swap(from, to).is_err() {
                    continue;
                }
                candidates.push(Candidate {
                    kind: SwapKind::Pin,
                    from: from.clone(),
                    to: to.clone(),
                    pairs: vec![(from.clone(), to.clone())],
                    routed,
                });
            }
        }
    }
    (candidates, skipped)
}

/// Cap the expansion before constructing any pairs. Each gate pair reserves at least
/// one slot, including roles that turn out to be shared. Pin pairs cost one each.
const MAX_PAIR_SLOTS: usize = 16_384;

fn pair_slots(definition: &SymbolDefinition) -> usize {
    let groups = definition.swap_groups();
    let pairs = |n: usize| n * n.saturating_sub(1) / 2;
    groups.pins.iter().map(|group| pairs(group.len())).sum::<usize>()
        + groups.gates.iter().map(|group| pairs(group.len()) * group.first().map_or(1, |member| member.terminals.len())).sum::<usize>()
}

/// Reject stale connectivity by terminal identity, not display name. Do not estimate a
/// partial net if any of its endpoints is unresolved. Propagate that failure to all
/// participants of the net, but not to unrelated nets on their other components.
fn mapping_failures(project: &crate::Project, accepted: &Baseline, inputs: &Inputs) -> Result<BTreeMap<u64, SkipReason>, String> {
    use crate::authoring::remap::{MAX_PREVIEW_GRAPH_TEXT_BYTES, MAX_PREVIEW_GRAPH_WORK, check_preview_graph};
    let board = &project.board;
    inputs.checkpoint()?;
    // Apply the same whole-project graph admission as pin-remap previews, warm or cold.
    check_preview_graph(project).map_err(|_| {
        format!("Swap proposal exceeds connectivity limits ({MAX_PREVIEW_GRAPH_WORK} graph units or {MAX_PREVIEW_GRAPH_TEXT_BYTES} text bytes)")
    })?;
    inputs.checkpoint()?;
    let choices = Baseline::current_choices(project);
    inputs.checkpoint()?;
    let current = Baseline::proposed(project, &choices, accepted.source.clone())?;
    inputs.checkpoint()?;
    if (current.project, current.board) != (accepted.project, accepted.board) {
        return Err("accepted mapping belongs to another board".into());
    }
    let mut failures = BTreeMap::new();
    for (&id, part) in &accepted.components {
        inputs.checkpoint()?;
        let Some(live) = current.components.get(&id) else {
            failures.insert(id, SkipReason::StaleMapping);
            continue;
        };
        if part.library != live.library
            || part.definition != live.definition
            || part.revision != live.revision
            || part.terminals != live.terminals
            || part.package != live.package
        {
            failures.insert(id, SkipReason::StaleMapping);
            continue;
        }
        let Some(fp) = board.by_component.get(&id).and_then(|&i| board.footprints.get(i)) else {
            failures.insert(id, SkipReason::Unplaced);
            continue;
        };
        if fp.component != id || part.package.as_ref() != Some(&Package::from_footprint(fp)) {
            failures.insert(id, SkipReason::IncompatibleMapping);
        } else if part.terminals.iter().any(|terminal| {
            let pads = fp.pads_for(terminal);
            pads.is_empty() || pads.into_iter().any(|pad| fp.pad_position(pad, board).is_none())
        }) {
            failures.insert(id, SkipReason::MissingPad);
        }
    }
    let old: BTreeSet<_> = accepted.nets.iter().map(|net| &net.terminals).collect();
    let new: BTreeSet<_> = current.nets.iter().map(|net| &net.terminals).collect();
    for terminals in old.symmetric_difference(&new) {
        for key in terminals.iter() {
            failures.insert(key.component, SkipReason::StaleMapping);
        }
    }
    let current_origins: BTreeMap<_, _> = current.nets.iter().map(|net| (&net.terminals, net.accepted_origin())).collect();
    for net in &accepted.nets {
        match (net.accepted_origin(), current_origins.get(&net.terminals).copied().flatten()) {
            (None, _) => {
                for key in &net.terminals {
                    failures.entry(key.component).or_insert(SkipReason::IncompatibleMapping);
                }
            }
            (Some(accepted_origin), Some(current_origin)) if accepted_origin != current_origin => {
                for key in &net.terminals {
                    failures.insert(key.component, SkipReason::StaleMapping);
                }
            }
            _ => {}
        }
    }
    let mut invalid = failures.clone();
    for net in &accepted.nets {
        if net.terminals.iter().any(|key| failures.contains_key(&key.component)) {
            for key in &net.terminals {
                invalid.entry(key.component).or_insert(SkipReason::IncompatibleMapping);
            }
        }
    }
    Ok(invalid)
}

/// Stop searching on budget exhaustion or cancellation. Canceled jobs discard the entire reply.
#[derive(Debug)]
struct Exhausted;

/// One net's length before and after an exchange: `(net, before, after)`.
type NetChange = (usize, i64, i64);

/// Measured schematic net changes plus physical multi-land obligations whose wired state flips.
struct Evaluation {
    changes: Vec<NetChange>,
    /// Inter-land lengths absorbed when unwired multi-land terminals receive a schematic net.
    pad_only_before: i64,
    /// Inter-land lengths exposed when wired multi-land terminals become logically unwired.
    pad_only_after: i64,
}

impl Evaluation {
    fn length_before_nm(&self) -> i64 {
        self.changes.iter().map(|&(_, before, _)| before).sum::<i64>() + self.pad_only_before
    }

    fn length_after_nm(&self) -> i64 {
        self.changes.iter().map(|&(_, _, after)| after).sum::<i64>() + self.pad_only_after
    }

    fn saved_nm(&self) -> i64 {
        self.length_before_nm() - self.length_after_nm()
    }
}

/// Exchanges committed on one part, as candidate indices with each exchange's evaluation.
type Committed = Vec<(usize, Evaluation)>;

/// Exchange state shared by every part searched. Terminals not in `at` or `on` sit on their
/// own pads; a committed exchange moves logical terminals (as accepted schematic nets name them)
/// onto other physical terminals of the same part, while physical multi-land obligations stay
/// bound to their physical terminals whenever those terminals are unwired.
struct Search<'a> {
    view: BoardView<'a>,
    cancel: &'a AtomicBool,
    nets: &'a [NetState],
    /// Per footprint: pad number -> connected internal jumper set index.
    jumper_of: BTreeMap<u64, BTreeMap<&'a str, usize>>,
    /// Single-land physical terminals `(component, terminal)` participating in an internal jumper
    /// set; swapping one to an unwired net would leave its jumper group without an accepted net.
    single_land_jumpered: BTreeSet<(u64, String)>,
    /// Per searched component: the accepted schematic-origin net of each logical terminal.
    net_of: BTreeMap<u64, BTreeMap<&'a str, usize>>,
    /// Per component: logical terminal -> the physical terminal it now uses.
    at: BTreeMap<u64, BTreeMap<String, String>>,
    /// Per component: physical terminal -> the logical terminal now on it.
    on: BTreeMap<u64, BTreeMap<String, String>>,
    /// Length of each measured schematic net in the committed state.
    lengths: BTreeMap<usize, i64>,
    /// Length of each changed schematic net before the first proposal that changed it.
    initial: BTreeMap<usize, i64>,
    /// Cached inter-land spanning length of each multi-land physical terminal.
    pad_only_lengths: BTreeMap<u64, BTreeMap<String, i64>>,
    /// Cumulative absorbed and exposed physical multi-land obligations across committed swaps.
    pad_only_before: i64,
    pad_only_after: i64,
    work: u64,
    budget: u64,
}

impl Search<'_> {
    /// The logical terminal on a physical terminal of `component`.
    fn logical_on(&self, component: u64, physical: &str) -> String {
        self.on.get(&component).and_then(|on| on.get(physical)).cloned().unwrap_or_else(|| physical.to_owned())
    }

    /// The transferable schematic net currently assigned to `physical`, or `None` when unwired.
    fn schematic_net_on(&self, component: u64, physical: &str) -> Option<usize> {
        let logical = self.logical_on(component, physical);
        self.net_of.get(&component)?.get(logical.as_str()).copied()
    }

    /// Put `logical` on `physical`, forgetting entries that return a terminal to its own pad.
    fn put(&mut self, component: u64, logical: String, physical: &str) {
        let at = self.at.entry(component).or_default();
        let on = self.on.entry(component).or_default();
        if logical == physical {
            at.remove(&logical);
            on.remove(physical);
        } else {
            on.insert(physical.to_owned(), logical.clone());
            at.insert(logical, physical.to_owned());
        }
    }

    /// Trade the nets on each pair of physical terminals. Pairs are disjoint, so exchanging the
    /// same pairs again restores the previous state.
    fn exchange(&mut self, component: u64, pairs: &[(String, String)]) {
        for (p, q) in pairs {
            let (on_p, on_q) = (self.logical_on(component, p), self.logical_on(component, q));
            self.put(component, on_p, q);
            self.put(component, on_q, p);
        }
    }

    /// Accepted schematic nets an exchange of `pairs` would move, in index order.
    fn affected(&self, component: u64, pairs: &[(String, String)]) -> BTreeSet<usize> {
        pairs.iter().flat_map(|(p, q)| [p, q]).filter_map(|physical| self.schematic_net_on(component, physical)).collect()
    }

    /// Resolve one physical terminal's placed pads and any internal jumper islands.
    fn pad_islands(&self, board: &Board, footprint: &Footprint, physical: &str) -> Option<Vec<PadIsland>> {
        let jumpers = self.jumper_of.get(&footprint.id);
        footprint
            .pads_for(physical)
            .into_iter()
            .map(|number| {
                let point = footprint.pad_position(number, board)?;
                let island = jumpers.and_then(|map| map.get(number.as_str())).map(|&group| (footprint.id, group));
                Some((point, island))
            })
            .collect()
    }

    /// Inter-land spanning length required on one physical terminal when it is unwired.
    /// Single-land terminals need no inter-land copper; multi-land results are cached and charged.
    fn inter_land_length(&mut self, component: u64, physical: &str) -> Result<i64, Exhausted> {
        if let Some(&length) = self.pad_only_lengths.get(&component).and_then(|map| map.get(physical)) {
            return Ok(length);
        }
        let board: &Board = &self.view.project().board;
        let Some(footprint) = board.by_component.get(&component).and_then(|&index| board.footprints.get(index)) else {
            return Ok(0);
        };
        if footprint.pads_for(physical).len() <= 1 {
            return Ok(0);
        }
        let points = self.pad_islands(board, footprint, physical).unwrap_or_default();
        let count = points.len() as u64;
        self.work = self.work.saturating_add(count.saturating_mul(count).max(1));
        if self.work > self.budget {
            return Err(Exhausted);
        }
        let length = spanning_length_islands_nm(&points, self.cancel)?;
        self.pad_only_lengths.entry(component).or_default().insert(physical.to_owned(), length);
        Ok(length)
    }

    /// Measure one net in the current state, charging its work.
    fn measure(&mut self, net: usize) -> Result<i64, Exhausted> {
        let board: &Board = &self.view.project().board;
        let mut points = Vec::new();
        for key in self.nets.get(net).map_or(&[][..], |state| state.terminals.as_slice()) {
            let Some(footprint) = board.by_component.get(&key.component).and_then(|&index| board.footprints.get(index)) else { continue };
            let physical = self.at.get(&key.component).and_then(|at| at.get(key.terminal.as_str())).map_or(key.terminal.as_str(), String::as_str);
            // Like the ratsnest, a terminal with an unresolved pad contributes no endpoint.
            points.extend(self.pad_islands(board, footprint, physical).into_iter().flatten());
        }
        let count = points.len() as u64;
        self.work = self.work.saturating_add(count.saturating_mul(count).max(1));
        if self.work > self.budget {
            return Err(Exhausted);
        }
        spanning_length_islands_nm(&points, self.cancel)
    }

    /// The committed length of one net, measured once.
    fn current(&mut self, net: usize) -> Result<i64, Exhausted> {
        if let Some(&length) = self.lengths.get(&net) {
            return Ok(length);
        }
        let length = self.measure(net)?;
        self.lengths.insert(net, length);
        Ok(length)
    }

    /// Length of each net the exchange moves (plus any multi-land inter-pad obligations gained or
    /// absorbed), before and after it, leaving the state unchanged. Charge even an unwired
    /// exchange and include moved nets with unchanged lengths.
    fn evaluate(&mut self, component: u64, pairs: &[(String, String)]) -> Result<Evaluation, Exhausted> {
        self.work = self.work.saturating_add(1 + pairs.len() as u64);
        if self.work > self.budget {
            return Err(Exhausted);
        }
        let mut pad_only_before = 0_i64;
        let mut pad_only_after = 0_i64;
        for (p, q) in pairs {
            match (self.schematic_net_on(component, p).is_some(), self.schematic_net_on(component, q).is_some()) {
                (true, false) => {
                    pad_only_before += self.inter_land_length(component, q)?;
                    pad_only_after += self.inter_land_length(component, p)?;
                }
                (false, true) => {
                    pad_only_before += self.inter_land_length(component, p)?;
                    pad_only_after += self.inter_land_length(component, q)?;
                }
                _ => {}
            }
        }
        let nets = self.affected(component, pairs);
        let mut before = Vec::with_capacity(nets.len());
        for &net in &nets {
            before.push(self.current(net)?);
        }
        self.exchange(component, pairs);
        let after: Result<Vec<i64>, Exhausted> = nets.iter().map(|&net| self.measure(net)).collect();
        self.exchange(component, pairs);
        let changes = nets.into_iter().zip(before).zip(after?).map(|((net, before), after)| (net, before, after)).collect();
        Ok(Evaluation { changes, pad_only_before, pad_only_after })
    }

    /// Apply an evaluated exchange to the committed state.
    fn commit(&mut self, component: u64, pairs: &[(String, String)], evaluation: &Evaluation) {
        self.exchange(component, pairs);
        for &(net, before, after) in &evaluation.changes {
            self.initial.entry(net).or_insert(before);
            self.lengths.insert(net, after);
        }
        self.pad_only_before += evaluation.pad_only_before;
        self.pad_only_after += evaluation.pad_only_after;
    }

    /// Greedily commit the exchange that saves the most length on one part until none saves
    /// any. Ties keep the first candidate in listing order. Every commit shortens the total
    /// length by at least one nanometre, so the loop ends. When the budget runs out, the
    /// exchanges committed so far come back with the error.
    fn search_part(&mut self, component: u64, candidates: &[Candidate]) -> Result<Committed, (Committed, Exhausted)> {
        let mut committed = Vec::new();
        let mut used = BTreeSet::new();
        loop {
            let mut best: Option<(i64, usize, Evaluation)> = None;
            for (index, candidate) in candidates.iter().enumerate() {
                if self.cancel.load(Ordering::Relaxed) {
                    return Err((committed, Exhausted));
                }
                if candidate.pairs.iter().any(|(a, b)| used.contains(a) || used.contains(b)) {
                    continue;
                }
                let would_unwire_jumper = candidate.pairs.iter().any(|(a, b)| {
                    (self.single_land_jumpered.contains(&(component, a.clone())) && self.schematic_net_on(component, b).is_none())
                        || (self.single_land_jumpered.contains(&(component, b.clone())) && self.schematic_net_on(component, a).is_none())
                });
                if would_unwire_jumper {
                    continue;
                }
                let evaluation = match self.evaluate(component, &candidate.pairs) {
                    Ok(evaluation) => evaluation,
                    Err(exhausted) => return Err((committed, exhausted)),
                };
                let saved = evaluation.saved_nm();
                if saved > 0 && best.as_ref().is_none_or(|(most, ..)| saved > *most) {
                    best = Some((saved, index, evaluation));
                }
            }
            let Some((_, index, evaluation)) = best else { return Ok(committed) };
            let Some(candidate) = candidates.get(index) else { return Ok(committed) };
            for (a, b) in &candidate.pairs {
                used.insert(a.clone());
                used.insert(b.clone());
            }
            self.commit(component, &candidate.pairs, &evaluation);
            committed.push((index, evaluation));
        }
    }
}

impl BoardView<'_> {
    /// Propose pin and gate swaps within each placed part's declared swap groups that shorten
    /// the accepted connections, without editing. `footprints` limits the search to those
    /// placements; `None` searches every placed part with swap groups and lists parts with swap
    /// groups but no placement as skipped. A member whose pads have routed copper stays unless
    /// `include_routed` is set. `limit` caps the listed proposals and skipped rows; totals
    /// always cover every proposal. A board without accepted connectivity, or with teardrops,
    /// is `unavailable`.
    pub fn propose_swaps(self, footprints: Option<&BTreeSet<u64>>, include_routed: bool, limit: usize) -> Result<SwapProposals, crate::CommandError> {
        self.propose_swaps_within(footprints, include_routed, limit, MAX_SEARCH_WORK, &Inputs::capture(self).1)
    }

    /// [`Self::propose_swaps`] with an explicit work budget.
    fn propose_swaps_within(
        self,
        footprints: Option<&BTreeSet<u64>>,
        include_routed: bool,
        limit: usize,
        budget: u64,
        inputs: &Inputs,
    ) -> Result<SwapProposals, crate::CommandError> {
        self.require_no_teardrops().map_err(crate::CommandError::Unavailable)?;
        let project = self.project();
        let board: &Board = &project.board;
        let baseline = board
            .baseline
            .as_ref()
            .filter(|_| self.has_accepted_connectivity())
            .ok_or_else(|| crate::CommandError::Unavailable("board has no accepted connectivity".into()))?;
        let invalid = mapping_failures(project, baseline, inputs).map_err(crate::CommandError::Unavailable)?;
        inputs.checkpoint().map_err(crate::CommandError::Unavailable)?;
        let jumpers = accepted_jumpers(self);
        let routed = routed_pads(self, &jumpers, inputs).map_err(crate::CommandError::Unavailable)?;
        let reference = |footprint: &Footprint| footprint.reference_on(project).map(str::to_owned);

        let mut skipped = Vec::new();
        if footprints.is_none() {
            for (&component, part) in project.components.iter() {
                if !part.definition.swap_groups().is_empty() && !board.by_component.contains_key(&component) {
                    skipped.push(SkippedMember {
                        footprint: None,
                        reference: Some(part.reference().to_owned()),
                        unit: None,
                        terminal: None,
                        reason: SkipReason::Unplaced,
                    });
                }
            }
        }
        let mut parts = Vec::new();
        let mut remaining = MAX_PAIR_SLOTS;
        let mut complete = true;
        for footprint in board.footprints() {
            inputs.checkpoint().map_err(crate::CommandError::Unavailable)?;
            if footprint.component == 0 || footprints.is_some_and(|set| !set.contains(&footprint.id)) {
                continue;
            }
            let id = footprint.component;
            let part = project.components.get(&id);
            if part.is_some_and(|part| part.definition.swap_groups().is_empty()) {
                continue;
            }
            let reason = if part.is_none()
                || !baseline.components.contains_key(&id)
                || board.by_component.get(&id).and_then(|&i| board.footprints.get(i)).map(|fp| fp.id) != Some(footprint.id)
            {
                Some(SkipReason::IncompatibleMapping)
            } else {
                invalid.get(&id).copied()
            };
            if let Some(reason) = reason {
                skipped.push(SkippedMember {
                    footprint: Some(format!("footprint-{}", footprint.id)),
                    reference: reference(footprint),
                    unit: None,
                    terminal: None,
                    reason,
                });
                continue;
            }
            let Some(part) = part else { continue };
            let Some(rest) = remaining.checked_sub(pair_slots(&part.definition)) else {
                complete = false;
                break;
            };
            remaining = rest;
            let fp_jumpers = jumpers.get(&footprint.id).map_or(&[][..], Vec::as_slice);
            let (candidates, left_out) = part_candidates(board, footprint, &part.definition, &routed, fp_jumpers, include_routed);
            for (unit, terminal, reason) in left_out {
                skipped.push(SkippedMember {
                    footprint: Some(format!("footprint-{}", footprint.id)),
                    reference: reference(footprint),
                    unit,
                    terminal,
                    reason,
                });
            }
            parts.push((footprint, candidates));
        }

        let searched: BTreeSet<u64> = parts.iter().map(|(footprint, _)| footprint.component).collect();
        let mut jumper_of = BTreeMap::<u64, BTreeMap<&str, usize>>::new();
        for (&footprint, sets) in &jumpers {
            let entry = jumper_of.entry(footprint).or_default();
            for (group, set) in sets.iter().enumerate() {
                for &pad in &set.pads {
                    entry.insert(pad, group);
                }
            }
        }
        let mut single_land_jumpered = BTreeSet::new();
        for &(footprint, _) in &parts {
            let Some(sets) = jumpers.get(&footprint.id) else { continue };
            let by_pad = footprint.terminals_by_pad();
            for set in sets {
                for &pad in &set.pads {
                    if let Some(&terminal) = by_pad.get(pad)
                        && footprint.pads_for(terminal).len() == 1
                    {
                        single_land_jumpered.insert((footprint.component, terminal.to_owned()));
                    }
                }
            }
        }
        let mut net_of = BTreeMap::<u64, BTreeMap<&str, usize>>::new();
        for (net, state) in baseline.nets.iter().enumerate() {
            // Only schematic-origin nets are transferable logical assignments; pad-only
            // singletons stay tied to their physical multi-land terminals.
            if state.accepted_origin() != Some(NetOrigin::Schematic) {
                continue;
            }
            for key in state.terminals.iter().filter(|key| searched.contains(&key.component)) {
                net_of.entry(key.component).or_default().insert(key.terminal.as_str(), net);
            }
        }
        let mut search = Search {
            view: self,
            cancel: &inputs.cancel,
            nets: &baseline.nets,
            jumper_of,
            single_land_jumpered,
            net_of,
            at: BTreeMap::new(),
            on: BTreeMap::new(),
            lengths: BTreeMap::new(),
            initial: BTreeMap::new(),
            pad_only_lengths: BTreeMap::new(),
            pad_only_before: 0,
            pad_only_after: 0,
            work: 0,
            budget,
        };
        let net_name = |net: usize| baseline.net_name(net).unwrap_or_else(|| "Unresolved net".into());
        let mut proposals = Vec::new();
        for &(footprint, ref candidates) in &parts {
            let (committed, stopped) = match search.search_part(footprint.component, candidates) {
                Ok(committed) => (committed, false),
                Err((committed, Exhausted)) => (committed, true),
            };
            inputs.checkpoint().map_err(crate::CommandError::Unavailable)?;
            for (index, evaluation) in committed {
                let Some(candidate) = candidates.get(index) else { continue };
                let nets = search.net_of.get(&footprint.component);
                // Committed exchanges are disjoint, so each old assignment is still the accepted one.
                let assignment = |a: &String, b: &String| Assignment {
                    terminal: a.clone(),
                    pads: footprint.pads_for(a).iter().map(|pad| pad.as_str().to_owned()).collect(),
                    old_net: nets.and_then(|map| map.get(a.as_str()).copied()),
                    proposed_net: nets.and_then(|map| map.get(b.as_str()).copied()),
                };
                let length_before_nm = evaluation.length_before_nm();
                let length_after_nm = evaluation.length_after_nm();
                proposals.push(SwapProposal {
                    footprint: format!("footprint-{}", footprint.id),
                    reference: reference(footprint),
                    component: format!("component-{}", footprint.component),
                    assignments: candidate.pairs.iter().flat_map(|(a, b)| [assignment(a, b), assignment(b, a)]).collect(),
                    kind: candidate.kind,
                    from: candidate.from.clone(),
                    to: candidate.to.clone(),
                    terminal_map: candidate.pairs.iter().map(|(p, q)| [p.clone(), q.clone()]).collect(),
                    net_indices: evaluation.changes.iter().map(|&(net, ..)| net).collect(),
                    nets: evaluation.changes.iter().map(|&(net, ..)| net_name(net)).collect(),
                    routed: candidate.routed,
                    length_before_nm,
                    length_after_nm,
                    drop_nm: length_before_nm - length_after_nm,
                });
            }
            if stopped {
                complete = false;
                break;
            }
        }
        let length_before_nm: i64 = search.initial.values().sum::<i64>() + search.pad_only_before;
        let length_after_nm: i64 = search.initial.keys().filter_map(|net| search.lengths.get(net)).sum::<i64>() + search.pad_only_after;
        let totals = SwapTotals { nets: search.initial.len(), length_before_nm, length_after_nm, drop_nm: length_before_nm - length_after_nm };
        Ok(SwapProposals {
            parts: parts.len(),
            proposals: cut(proposals, limit),
            totals,
            skipped: cut(skipped, limit),
            complete,
            incomplete_reason: (!complete).then(|| {
                format!(
                    "The search stopped at a limit ({MAX_PAIR_SLOTS} pair slots or {budget} estimation units). Narrow the search with `footprints`."
                )
            }),
        })
    }
}

impl crate::Session {
    /// Answer `pcb.propose_swaps` without changing revision, history or saved bytes. An omitted
    /// `limit` lists [`DEFAULT_LIMIT`] rows. A `footprints` entry that names no placement on the
    /// board is `not_found`; a board without accepted connectivity is `unavailable`.
    pub(crate) fn propose_swaps_query(&self, params: &Value) -> Result<Value, crate::CommandError> {
        let project = self.open_project()?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(board).ok_or_else(|| crate::CommandError::Unavailable("Board unavailable.".into()))?;
        view.swap_reply(params, self.revision(), &Inputs::capture(view).1)
    }
}

impl BoardView<'_> {
    /// Resolve placements and assemble the same report on a native worker or a headless caller.
    fn swap_reply(self, params: &Value, revision: u64, inputs: &Inputs) -> Result<Value, crate::CommandError> {
        let limit = params.get("limit").and_then(Value::as_u64).map_or(DEFAULT_LIMIT, |limit| limit as usize);
        let include_routed = params.get("include_routed").and_then(Value::as_bool).unwrap_or(false);
        let footprints = match params.get("footprints").and_then(Value::as_array) {
            None => None,
            Some(ids) => Some(
                ids.iter()
                    .map(|id| {
                        let id = id.as_str().unwrap_or_default();
                        self.placement(id)
                            .map(|placement| placement.id)
                            .ok_or_else(|| crate::CommandError::NotFound(format!("unknown footprint `{id}`")))
                    })
                    .collect::<Result<BTreeSet<u64>, _>>()?,
            ),
        };
        let report = self.propose_swaps_within(footprints.as_ref(), include_routed, limit, MAX_SEARCH_WORK, inputs)?;
        inputs.checkpoint().map_err(crate::CommandError::Unavailable)?;
        let mut value = serde_json::to_value(&report).map_err(|error| crate::CommandError::Unavailable(error.to_string()))?;
        value["version"] = json!(REPORT_VERSION);
        value["board"] = json!(self.target.board);
        value["limit"] = json!(limit);
        value["include_routed"] = json!(include_routed);
        value["footprint_filter"] = params.get("footprints").cloned().unwrap_or(Value::Null);
        Ok(json!({"revision": revision, "swap_proposals": value}))
    }
}

#[cfg(test)]
mod tests;
