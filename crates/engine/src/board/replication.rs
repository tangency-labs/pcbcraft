//! Find repeated copies of a placed source block on one board, as the first step of layout reuse.
//!
//! Matching reads only the board's accepted parts and connectivity (its baseline), so pending
//! schematic edits on live symbols cannot change which parts belong to a copy. Deleting a symbol
//! before accepting a board update is an exception: retiring it copies its last visible shared
//! fields into the retained baseline record, so deleting a part after a pending value edit can
//! change whether it matches. Two parts can correspond when they have the same accepted library
//! part, revision, value, terminals and package. Their terminals must land on corresponding nets:
//! a net that stays inside the source block must correspond to a net that stays inside the target,
//! and a net that also leaves the block (for example a shared ground) must correspond to a net
//! that leaves the target too. A target net that touches the source block must be that same net.
//! Schematic channel identity is not used.
//!
//! Matching grows each copy from one anchored group of the source block through nets that map to
//! a different net, such as the copy's own internal node or input. A part tied to that group
//! only by nets shared with the rest of the board (for example a decoupling capacitor on supply
//! and ground, or a separate sub-block joined only on ground) or with no connected terminals
//! could pair with any matching part on the board, so it is reported as undecided instead of
//! being paired by footprint order. Separate sub-blocks joined only by shared nets should be
//! matched in separate calls.
pub(crate) mod layout;
pub use layout::MAX_TARGETS;
mod suggest;
#[cfg(test)]
mod tests;

use crate::{CommandError, Project};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

/// Find copies of a source block of placed footprints without editing.
pub const MATCH_BLOCK_TARGETS: &str = "pcb.match_block_targets";

/// Most source parts one request may match.
pub(crate) const MAX_SOURCE_PARTS: usize = 256;

/// Most candidate trials one request may spend across all targets and ambiguity checks.
pub(crate) const MAX_STEPS: usize = 200_000;

/// Largest compact JSON reply body (`{"revision":...,"block":...}`) `pcb.match_block_targets`
/// may emit. Leaves 1 MiB of the 16 MiB live editor reply limit for the transport envelope and
/// warnings.
pub const MAX_REPLY_BYTES: usize = 15 << 20;

/// One placed footprint with an accepted component, reduced to what matching compares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Part {
    /// Equal classes mean the accepted part, revision, value, terminals and package agree.
    pub(crate) class: usize,
    /// Accepted terminal names with the connected net, if any, in accepted order.
    pub(crate) pins: Vec<(String, Option<usize>)>,
}

/// Accepted connectivity of the placed parts. Net sizes count every accepted terminal,
/// including those of unplaced components, so a net is never smaller than it really is.
#[derive(Clone, Debug, Default)]
pub(crate) struct Graph {
    pub(crate) parts: Vec<Part>,
    pub(crate) net_size: Vec<usize>,
    /// Placed members of each net, indexed by terminal name in sorted, deduplicated part order.
    pub(crate) members_by_terminal: Vec<BTreeMap<String, Vec<usize>>>,
}

/// One target copy: `parts[i]` corresponds to the i-th source part, or is `None` when the
/// connectivity leaves that part undecided, and each group in `ambiguous` lists decided source
/// positions whose targets could be exchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) parts: Vec<Option<usize>>,
    pub(crate) ambiguous: Vec<Vec<usize>>,
}

/// Precomputed source-block indices shared across every search and ambiguity check.
struct SourceBlock<'a> {
    parts: &'a [usize],
    members: BTreeSet<usize>,
    /// For each net, how many source terminals it has.
    terminals: BTreeMap<usize, usize>,
}

/// Backtracking state for one attempt to map the whole source block.
struct Search<'a> {
    graph: &'a Graph,
    source: &'a SourceBlock<'a>,
    allowed: &'a dyn Fn(usize) -> bool,
    assigned: Vec<Option<usize>>,
    used: BTreeSet<usize>,
    nets: BTreeMap<usize, usize>,
    reverse: BTreeMap<usize, usize>,
    steps: &'a mut usize,
}

impl Graph {
    /// Record one placed part's terminal on `net`, maintaining sorted deduplicated part order.
    pub(crate) fn add_net_member(&mut self, net: usize, terminal: String, part: usize) {
        let members = self.members_by_terminal[net].entry(terminal).or_default();
        if members.last().is_none_or(|&last| last < part) {
            members.push(part);
        } else if let Err(index) = members.binary_search(&part) {
            members.insert(index, part);
        }
    }

    /// Find disjoint copies of `source` (part indices), greedily in part order, and the
    /// exchangeable parts of each copy. Exceeding the trial budget is refused, not truncated.
    pub(crate) fn match_targets(&self, source: &[usize]) -> Result<Vec<Target>, CommandError> {
        self.match_targets_with_steps(source).map(|(targets, _)| targets)
    }

    /// Match `source` and return both the targets and the candidate trial count spent.
    fn match_targets_with_steps(&self, source: &[usize]) -> Result<(Vec<Target>, usize), CommandError> {
        if source.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let counts = self.class_counts();
        let rarity = |part: usize| counts.get(&self.parts[part].class).copied().unwrap_or(0);
        let block = SourceBlock { parts: source, members: source.iter().copied().collect(), terminals: self.source_terminals(source) };
        let mut private_group: Vec<usize> = (0..source.len()).collect();
        let mut private_owner: BTreeMap<usize, usize> = BTreeMap::new();
        for (position, &part) in source.iter().enumerate() {
            for net in self.parts[part].pins.iter().filter_map(|(_, net)| *net) {
                if self.net_size[net] == block.terminals.get(&net).copied().unwrap_or(0) {
                    match private_owner.entry(net) {
                        Entry::Occupied(entry) => {
                            let (a, b) = (root(&private_group, *entry.get()), root(&private_group, position));
                            private_group[a.max(b)] = a.min(b);
                        }
                        Entry::Vacant(entry) => {
                            entry.insert(position);
                        }
                    }
                }
            }
        }
        // Anchor on connected parts ahead of unconnected ones, preferring a net private to the
        // block, then the smallest net, then the fewest nets shared outside it, then rarest class.
        let mut order: Vec<(usize, bool, bool)> = source
            .iter()
            .enumerate()
            .map(|(position, &part)| {
                let mut connected = false;
                let mut private = false;
                for net in self.parts[part].pins.iter().filter_map(|(_, net)| *net) {
                    connected = true;
                    if self.net_size[net] == block.terminals.get(&net).copied().unwrap_or(0) {
                        private = true;
                    }
                }
                (position, connected, private)
            })
            .collect();
        let any_connected = order.iter().any(|&(_, connected, _)| connected);
        if !any_connected {
            return Ok((Vec::new(), 0));
        }
        order.sort_by_cached_key(|&(position, connected, private)| {
            let part = source[position];
            let mut min_net = usize::MAX;
            let mut shared = 0;
            for net in self.parts[part].pins.iter().filter_map(|(_, net)| *net) {
                min_net = min_net.min(self.net_size[net]);
                if self.net_size[net] > block.terminals.get(&net).copied().unwrap_or(0) {
                    shared += 1;
                }
            }
            (!connected, !private, min_net, shared, rarity(part), part)
        });
        let mut used = block.members.clone();
        let mut tried_private: BTreeSet<usize> = BTreeSet::new();
        let mut steps = 0;
        let mut targets = Vec::new();
        for (anchor_position, connected, private) in order {
            if !connected {
                continue;
            }
            if private && !tried_private.insert(root(&private_group, anchor_position)) {
                continue;
            }
            let anchor = source[anchor_position];
            for candidate in 0..self.parts.len() {
                if used.contains(&candidate) || self.parts[candidate].class != self.parts[anchor].class {
                    continue;
                }
                let free = |part: usize| !used.contains(&part);
                let Some(parts) = self.search(&block, anchor_position, candidate, &free, &mut steps)? else { continue };
                used.extend(parts.iter().flatten().copied());
                let ambiguous = self.exchangeable(&block, &parts, &mut steps)?;
                targets.push(Target { parts, ambiguous });
            }
            if !targets.is_empty() {
                break;
            }
        }
        Ok((targets, steps))
    }

    /// For each net, how many terminals of the source block it has.
    fn source_terminals(&self, source: &[usize]) -> BTreeMap<usize, usize> {
        let mut terminals = BTreeMap::new();
        for &part in source {
            for net in self.parts[part].pins.iter().filter_map(|(_, net)| *net) {
                *terminals.entry(net).or_insert(0) += 1;
            }
        }
        terminals
    }

    /// How many placed parts share each class; rarer classes anchor the search.
    fn class_counts(&self) -> BTreeMap<usize, usize> {
        let mut counts = BTreeMap::new();
        for part in &self.parts {
            *counts.entry(part.class).or_insert(0) += 1;
        }
        counts
    }

    /// Partition decided source positions in one target by iterative 1-WL color refinement on the
    /// decided target subgraph. Any valid exchange within this target preserves part class, pin
    /// occupancy, pin-labeled net incidences, source-touching net identities, and whether each
    /// unfixed net leaves the target, so positions with different final colors cannot exchange.
    fn target_colors(&self, source: &SourceBlock<'_>, parts: &[Option<usize>]) -> Vec<usize> {
        let decided: Vec<(usize, usize)> =
            parts.iter().enumerate().filter_map(|(position, target)| target.map(|target| (position, target))).collect();
        let mut result = vec![usize::MAX; source.parts.len()];
        if decided.len() <= 1 {
            for (index, &(position, _)) in decided.iter().enumerate() {
                result[position] = index;
            }
            return result;
        }
        let mut net_ids: BTreeMap<usize, usize> = BTreeMap::new();
        let mut net_list: Vec<usize> = Vec::new();
        let mut net_inc: Vec<Vec<(usize, usize)>> = Vec::new();
        for (local, &(_, target)) in decided.iter().enumerate() {
            for (pin_index, (_, net)) in self.parts[target].pins.iter().enumerate() {
                if let Some(net) = *net {
                    let net_idx = *net_ids.entry(net).or_insert_with(|| {
                        let next = net_list.len();
                        net_list.push(net);
                        net_inc.push(Vec::new());
                        next
                    });
                    net_inc[net_idx].push((local, pin_index));
                }
            }
        }
        let mut part_colors = compress(decided.iter().map(|&(_, target)| {
            let part = &self.parts[target];
            let open_mask: Vec<bool> = part.pins.iter().map(|(_, net)| net.is_some()).collect();
            (part.class, open_mask)
        }));
        let mut net_colors = compress(net_list.iter().enumerate().map(|(net_idx, &net)| {
            if source.terminals.contains_key(&net) {
                (0u8, net)
            } else if self.net_size[net] > net_inc[net_idx].len() {
                (1u8, 0)
            } else {
                (2u8, 0)
            }
        }));
        let mut part_classes = part_colors.iter().copied().max().map_or(0, |max| max + 1);
        let mut net_classes = net_colors.iter().copied().max().map_or(0, |max| max + 1);
        while part_classes < decided.len() {
            let next_nets = compress((0..net_list.len()).map(|net_idx| {
                let mut incident: Vec<(usize, usize)> = net_inc[net_idx].iter().map(|&(local, pin_index)| (pin_index, part_colors[local])).collect();
                incident.sort_unstable();
                (net_colors[net_idx], incident)
            }));
            let next_parts = compress(decided.iter().enumerate().map(|(local, &(_, target))| {
                let pins: Vec<Option<usize>> =
                    self.parts[target].pins.iter().map(|(_, net)| net.and_then(|net| net_ids.get(&net).map(|&net_idx| next_nets[net_idx]))).collect();
                (part_colors[local], pins)
            }));
            let next_net_classes = next_nets.iter().copied().max().map_or(0, |max| max + 1);
            let next_part_classes = next_parts.iter().copied().max().map_or(0, |max| max + 1);
            net_colors = next_nets;
            part_colors = next_parts;
            if next_net_classes == net_classes && next_part_classes == part_classes {
                break;
            }
            net_classes = next_net_classes;
            part_classes = next_part_classes;
        }
        for (local, &(position, _)) in decided.iter().enumerate() {
            result[position] = part_colors[local];
        }
        result
    }

    /// Group decided source positions whose parts in this target could map the other way round:
    /// a mapping exists that decides the same positions within this target and sends one of them
    /// to the other's target part.
    fn exchangeable(&self, source: &SourceBlock<'_>, parts: &[Option<usize>], steps: &mut usize) -> Result<Vec<Vec<usize>>, CommandError> {
        let within: BTreeSet<usize> = parts.iter().flatten().copied().collect();
        let inside = |part: usize| within.contains(&part);
        let decided: Vec<bool> = parts.iter().map(Option::is_some).collect();
        let colors = self.target_colors(source, parts);
        let mut by_color: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
        let mut target_to_pos: BTreeMap<usize, usize> = BTreeMap::new();
        for (position, target) in parts.iter().enumerate().filter_map(|(position, target)| target.map(|target| (position, target))) {
            by_color.entry(colors[position]).or_default().push((position, target));
            target_to_pos.insert(target, position);
        }
        let mut group: Vec<usize> = (0..source.parts.len()).collect();
        for bucket in by_color.into_values() {
            if bucket.len() < 2 {
                continue;
            }
            for (index, &(position, _)) in bucket.iter().enumerate() {
                for &(other, target) in &bucket[index + 1..] {
                    if root(&group, other) == root(&group, position) {
                        continue;
                    }
                    let alternative = self.search(source, position, target, &inside, steps)?;
                    if let Some(found) = alternative
                        && found.iter().map(Option::is_some).eq(decided.iter().copied())
                    {
                        for (moved, mapped) in found.iter().enumerate().filter_map(|(moved, mapped)| mapped.map(|mapped| (moved, mapped))) {
                            if let Some(&mapped_pos) = target_to_pos.get(&mapped) {
                                let (a, b) = (root(&group, moved), root(&group, mapped_pos));
                                group[a.max(b)] = a.min(b);
                            }
                        }
                    }
                }
            }
        }
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for position in 0..source.parts.len() {
            groups.entry(root(&group, position)).or_default().push(position);
        }
        Ok(groups.into_values().filter(|members| members.len() > 1).collect())
    }

    /// Map the source block, sending position `start` to `seed` and taking only allowed parts
    /// outside the source block. Returns target parts in source order, `None` where undecided,
    /// or nothing when no net of the block maps to a different net, so nothing is decided.
    fn search(
        &self,
        source: &SourceBlock<'_>,
        start: usize,
        seed: usize,
        allowed: &dyn Fn(usize) -> bool,
        steps: &mut usize,
    ) -> Result<Option<Vec<Option<usize>>>, CommandError> {
        let mut search = Search {
            graph: self,
            source,
            allowed,
            assigned: vec![None; source.parts.len()],
            used: BTreeSet::new(),
            nets: BTreeMap::new(),
            reverse: BTreeMap::new(),
            steps,
        };
        if search.assign(start, seed)?.is_some() && search.extend()? && search.nets.iter().any(|(from, to)| from != to) {
            return Ok(Some(search.assigned));
        }
        Ok(None)
    }
}

impl<'a> Search<'a> {
    /// Assign every source position that an anchoring net reaches, backtracking on failure.
    /// Positions no anchoring net reaches stay undecided.
    fn extend(&mut self) -> Result<bool, CommandError> {
        let Some((position, candidates)) = self.next_anchored() else { return Ok(true) };
        for &candidate in candidates {
            if let Some(added) = self.assign(position, candidate)? {
                if self.extend()? {
                    return Ok(true);
                }
                self.unassign(position, &added);
            }
        }
        Ok(false)
    }

    /// The unassigned source position anchored by the smallest mapped `(net, terminal)` bucket
    /// (`mapped != net`), and its candidates in sorted, deduplicated part order. Choosing the
    /// smallest bucket first (MRV) rejects missing `(net, terminal)` pairs immediately without
    /// scanning other terminals on a large rail. A net mapped to itself is shared with the rest
    /// of the board and anchors nothing.
    fn next_anchored(&self) -> Option<(usize, &'a [usize])> {
        let mut best: Option<(usize, usize, &'a [usize])> = None;
        for position in 0..self.source.parts.len() {
            if self.assigned[position].is_some() {
                continue;
            }
            for (terminal, net) in &self.graph.parts[self.source.parts[position]].pins {
                let Some(net) = *net else { continue };
                let Some(&mapped) = self.nets.get(&net) else { continue };
                if mapped == net {
                    continue;
                }
                let candidates = self.graph.members_by_terminal[mapped].get(terminal.as_str()).map_or(&[][..], Vec::as_slice);
                if candidates.is_empty() {
                    return Some((position, candidates));
                }
                if best.is_none_or(|(best_size, _, _)| candidates.len() < best_size) {
                    best = Some((candidates.len(), position, candidates));
                }
            }
        }
        best.map(|(_, position, candidates)| (position, candidates))
    }

    /// Map one source position to one target part if classes, nets and availability agree.
    /// Returns the nets newly mapped, which `unassign` reverts.
    fn assign(&mut self, position: usize, target: usize) -> Result<Option<Vec<usize>>, CommandError> {
        *self.steps += 1;
        if *self.steps > MAX_STEPS {
            return Err(CommandError::CapExceeded(format!("block matching needs more than {MAX_STEPS} trials; select a smaller block")));
        }
        let graph = self.graph;
        let source = &graph.parts[self.source.parts[position]];
        if self.used.contains(&target)
            || self.source.members.contains(&target)
            || !(self.allowed)(target)
            || graph.parts[target].class != source.class
        {
            return Ok(None);
        }
        let mut added = Vec::new();
        for ((_, from), (_, to)) in source.pins.iter().zip(&graph.parts[target].pins) {
            let consistent = match (*from, *to) {
                (None, None) => true,
                (Some(from), Some(to)) => match (self.nets.get(&from), self.reverse.get(&to)) {
                    (Some(&mapped), _) => mapped == to,
                    (None, Some(_)) => false,
                    (None, None) => {
                        let inside = self.source.terminals.get(&from).copied().unwrap_or(0);
                        let touches_source = self.source.terminals.contains_key(&to);
                        let ok = (!touches_source || to == from) && (graph.net_size[from] > inside) == (graph.net_size[to] > inside);
                        if ok {
                            self.nets.insert(from, to);
                            self.reverse.insert(to, from);
                            added.push(from);
                        }
                        ok
                    }
                },
                _ => false,
            };
            if !consistent {
                self.forget(&added);
                return Ok(None);
            }
        }
        self.assigned[position] = Some(target);
        self.used.insert(target);
        Ok(Some(added))
    }

    /// Undo one assignment and the nets it mapped.
    fn unassign(&mut self, position: usize, added: &[usize]) {
        if let Some(target) = self.assigned[position].take() {
            self.used.remove(&target);
        }
        self.forget(added);
    }

    /// Remove net correspondences made by a reverted assignment.
    fn forget(&mut self, added: &[usize]) {
        for from in added {
            if let Some(to) = self.nets.remove(from) {
                self.reverse.remove(&to);
            }
        }
    }
}

/// Assign dense 0..k integer colors to equal keys in first-seen order.
fn compress<K: Ord>(keys: impl IntoIterator<Item = K>) -> Vec<usize> {
    let mut table: BTreeMap<K, usize> = BTreeMap::new();
    keys.into_iter()
        .map(|key| {
            let next = table.len();
            *table.entry(key).or_insert(next)
        })
        .collect()
}

/// Union-find root without path compression; groups stay small.
fn root(group: &[usize], mut index: usize) -> usize {
    while group[index] != index {
        index = group[index];
    }
    index
}

/// The matching graph of one board's accepted state, the footprint ID of each graph part, and
/// each footprint's part. Placements whose component has no accepted record stay out of it.
type Accepted = (Graph, Vec<u64>, BTreeMap<u64, usize>);

/// Build the matching graph from the board's accepted parts and nets. Nets with fewer than two
/// accepted terminals count as unconnected.
fn accepted_graph(project: &Project) -> Result<Accepted, CommandError> {
    let baseline = project.board.baseline.as_deref().ok_or_else(|| CommandError::Unavailable("board has no accepted connectivity".into()))?;
    let index = baseline.terminal_net_index();
    let mut classes: BTreeMap<String, usize> = BTreeMap::new();
    let net_size: Vec<usize> = baseline.nets.iter().map(|net| net.terminals.len()).collect();
    let mut graph = Graph { members_by_terminal: vec![BTreeMap::new(); net_size.len()], net_size, parts: Vec::new() };
    let mut footprints = Vec::new();
    let mut by_footprint = BTreeMap::new();
    for footprint in project.board.footprints() {
        let Some(owner) = footprint.schematic_owner() else { continue };
        let Some(component) = baseline.components.get(&owner) else { continue };
        let signature =
            json!([component.library, component.definition, component.revision, component.display_value(), component.terminals, component.package])
                .to_string();
        let next = classes.len();
        let class = *classes.entry(signature).or_insert(next);
        let part = graph.parts.len();
        let mut pins = Vec::with_capacity(component.terminals.len());
        for terminal in &component.terminals {
            let net = index.get(&(owner, terminal.as_str())).copied().filter(|&net| graph.net_size[net] >= 2);
            if let Some(net) = net {
                graph.add_net_member(net, terminal.clone(), part);
            }
            pins.push((terminal.clone(), net));
        }
        graph.parts.push(Part { class, pins });
        footprints.push(footprint.id);
        by_footprint.insert(footprint.id, part);
    }
    Ok((graph, footprints, by_footprint))
}

/// Remaining compact JSON byte budget for one `pcb.match_block_targets` reply.
struct ReplyBudget {
    remaining: usize,
}

impl ReplyBudget {
    fn new(limit: usize) -> Self {
        Self { remaining: limit }
    }

    /// Subtracts `bytes` from the remaining budget.
    /// Returns `CapExceeded` and leaves the budget unchanged when `bytes` exceeds it.
    fn reserve(&mut self, bytes: usize) -> Result<(), CommandError> {
        self.remaining = self.remaining.checked_sub(bytes).ok_or_else(reply_cap_exceeded)?;
        Ok(())
    }

    fn write_json<T: serde::Serialize>(&mut self, value: &T) -> Result<(), CommandError> {
        serde_json::to_writer(&mut *self, value).map_err(|_| reply_cap_exceeded())
    }
}

impl std::io::Write for ReplyBudget {
    /// Consumes `bytes.len()` from the remaining budget and returns that length.
    /// Returns an `io::Error` and leaves the budget unchanged when the write exceeds it.
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let Some(remaining) = self.remaining.checked_sub(bytes.len()) else {
            return Err(std::io::Error::other("block matching reply byte limit exceeded"));
        };
        self.remaining = remaining;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Exact compact JSON byte length of any serializable value without retaining an encoded buffer.
fn json_bytes<T: serde::Serialize>(value: &T) -> usize {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    let _ = serde_json::to_writer(&mut counter, value);
    counter.0
}

fn reply_cap_exceeded() -> CommandError {
    CommandError::CapExceeded(
        "block matching reply exceeds the reply size limit; select fewer footprints or omit unconnected and shared-rail parts".into(),
    )
}

impl crate::Session {
    /// Find copies of the requested source block on the addressed board without changing
    /// revision, history or saved bytes. Each target lists its decided part pairs, the source
    /// parts it leaves undecided, and any groups of parts whose pairs could be exchanged.
    /// Replies larger than [`MAX_REPLY_BYTES`] are refused with `cap_exceeded` before expanding
    /// target and undecided rows.
    pub(crate) fn match_block_targets(&self, params: &Value) -> Result<Value, CommandError> {
        self.match_block_targets_within(params, MAX_REPLY_BYTES)
    }

    /// [`Self::match_block_targets`] with an explicit compact JSON byte budget.
    pub(crate) fn match_block_targets_within(&self, params: &Value, reply_budget: usize) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let requested: Vec<u64> = params["footprints"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|id| id.as_str().and_then(|id| crate::schematic::wiring::parse_id(id, "footprint-")))
            .collect::<Option<_>>()
            .ok_or_else(|| CommandError::NotFound("unknown footprint ID".into()))?;
        if requested.len() > MAX_SOURCE_PARTS {
            return Err(CommandError::InvalidParams(format!("a source block may have at most {MAX_SOURCE_PARTS} footprints")));
        }
        let placed: BTreeMap<u64, Option<u64>> =
            project.board.footprints().iter().map(|footprint| (footprint.id, footprint.schematic_owner())).collect();
        if requested.is_empty() || requested.iter().any(|id| !placed.contains_key(id)) {
            return Err(CommandError::NotFound("unknown footprint ID".into()));
        }
        let (graph, footprints, by_footprint) = accepted_graph(project)?;
        let source: Vec<usize> = requested
            .iter()
            .map(|id| by_footprint.get(id).copied())
            .collect::<Option<_>>()
            .ok_or_else(|| CommandError::Unavailable("a source footprint has no accepted component; update the board first".into()))?;
        let targets = graph.match_targets(&source)?;
        let owners: Vec<Option<u64>> = footprints.iter().map(|id| placed.get(id).copied().flatten()).collect();
        let suggested = suggest::suggest(project, &graph, &owners, &source, &targets);
        let baseline = project.board.baseline.as_deref();
        let reference = |part: usize| {
            placed
                .get(&footprints[part])
                .copied()
                .flatten()
                .and_then(|component| {
                    project
                        .components
                        .get(&component)
                        .map(|live| live.reference.clone())
                        .or_else(|| baseline.and_then(|baseline| baseline.components.get(&component)).map(|accepted| accepted.reference.clone()))
                })
                .unwrap_or_default()
        };
        let name = |part: usize| format!("footprint-{}", footprints[part]);
        let rows = |parts: &mut dyn Iterator<Item = usize>| parts.map(|part| (name(part), reference(part))).unzip::<_, _, Vec<_>, Vec<_>>();
        let (source_ids, source_refs) = rows(&mut source.iter().copied());
        let source_rows: Vec<Value> =
            source_ids.iter().zip(&source_refs).map(|(footprint, reference)| json!({"footprint":footprint,"reference":reference})).collect();
        let mut budget = ReplyBudget::new(reply_budget);
        let mut reply = json!({"revision":self.revision(),"block":{"board":target,"source":source_rows,"targets":[]}});
        budget.write_json(&reply)?;

        // Check the exact encoded size of every target before expanding target or undecided rows.
        let source_id_bytes: Vec<usize> = source_ids.iter().map(json_bytes).collect();
        let source_ref_bytes: Vec<usize> = source_refs.iter().map(json_bytes).collect();
        let undecided_row = |position: usize, suggestion: Option<usize>| {
            let mut row = json!({"source":source_ids[position],"reference":source_refs[position]});
            if let Some(part) = suggestion {
                (row["suggested"], row["suggested_reference"]) = (json!(name(part)), json!(reference(part)));
            }
            row
        };
        let empty_target_bytes = json_bytes(&json!({"parts":[],"undecided":[],"ambiguous":[]}));
        let part_row_overhead = json_bytes(&json!({"source":"","target":"","source_reference":"","target_reference":""})).saturating_sub(8);
        let ambiguous_group_overhead = json_bytes(&json!({"source":[],"references":[],"targets":[],"target_references":[]}));
        for (target_index, found_target) in targets.iter().enumerate() {
            budget.reserve(usize::from(target_index > 0).saturating_add(empty_target_bytes))?;
            let mut first_part = true;
            let mut first_undecided = true;
            for (position, &to) in found_target.parts.iter().enumerate() {
                if let Some(to) = to {
                    let row_bytes = part_row_overhead
                        .saturating_add(source_id_bytes[position])
                        .saturating_add(source_ref_bytes[position])
                        .saturating_add(json_bytes(&name(to)))
                        .saturating_add(json_bytes(&reference(to)));
                    budget.reserve(usize::from(!first_part).saturating_add(row_bytes))?;
                    first_part = false;
                } else {
                    let row_bytes = json_bytes(&undecided_row(position, suggested[target_index][position]));
                    budget.reserve(usize::from(!first_undecided).saturating_add(row_bytes))?;
                    first_undecided = false;
                }
            }
            for (group_index, group) in found_target.ambiguous.iter().enumerate() {
                budget.reserve(usize::from(group_index > 0).saturating_add(ambiguous_group_overhead))?;
                let mut first_source = true;
                let mut first_target = true;
                for &position in group {
                    let sep = usize::from(!first_source);
                    budget.reserve(sep.saturating_add(source_id_bytes[position]).saturating_add(sep).saturating_add(source_ref_bytes[position]))?;
                    first_source = false;
                    if let Some(to) = found_target.parts[position] {
                        let sep = usize::from(!first_target);
                        budget.reserve(sep.saturating_add(json_bytes(&name(to))).saturating_add(sep).saturating_add(json_bytes(&reference(to))))?;
                        first_target = false;
                    }
                }
            }
        }

        let found: Vec<Value> = targets
            .iter()
            .zip(&suggested)
            .map(|(found, suggested)| {
                let parts: Vec<Value> = source_ids
                    .iter()
                    .zip(&source_refs)
                    .zip(&found.parts)
                    .filter_map(|((from_id, from_ref), &to)| to.map(|to| (from_id, from_ref, to)))
                    .map(|(from_id, from_ref, to)| {
                        json!({"source":from_id,"target":name(to),"source_reference":from_ref,"target_reference":reference(to)})
                    })
                    .collect();
                let undecided: Vec<Value> = (0..source_ids.len())
                    .filter(|&position| found.parts[position].is_none())
                    .map(|position| undecided_row(position, suggested[position]))
                    .collect();
                let ambiguous: Vec<Value> = found
                    .ambiguous
                    .iter()
                    .map(|group| {
                        let source: Vec<&str> = group.iter().map(|&position| source_ids[position].as_str()).collect();
                        let references: Vec<&str> = group.iter().map(|&position| source_refs[position].as_str()).collect();
                        let (targets, target_references) = rows(&mut group.iter().filter_map(|&position| found.parts[position]));
                        json!({"source":source,"references":references,"targets":targets,"target_references":target_references})
                    })
                    .collect();
                json!({"parts":parts,"undecided":undecided,"ambiguous":ambiguous})
            })
            .collect();
        if let Some(block) = reply.get_mut("block").and_then(Value::as_object_mut) {
            block.insert("targets".into(), Value::Array(found));
        }
        Ok(reply)
    }
}
