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
    /// Placed members of each net as (part, terminal).
    pub(crate) members: Vec<Vec<(usize, String)>>,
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
            if any_connected && !connected {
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

impl Search<'_> {
    /// Assign every source position that an anchoring net reaches, backtracking on failure.
    /// Positions no anchoring net reaches stay undecided.
    fn extend(&mut self) -> Result<bool, CommandError> {
        let Some((position, candidates)) = self.next_anchored() else { return Ok(true) };
        for candidate in candidates {
            if let Some(added) = self.assign(position, candidate)? {
                if self.extend()? {
                    return Ok(true);
                }
                self.unassign(position, &added);
            }
        }
        Ok(false)
    }

    /// The unassigned source position anchored by the smallest mapped net (`mapped != net`), and
    /// its candidates: the members of that target net on the same terminal. Choosing the smallest
    /// mapped net first (MRV) avoids scanning large external rails when a smaller local net is
    /// already mapped. A net mapped to itself is shared with the rest of the board and anchors
    /// nothing.
    fn next_anchored(&self) -> Option<(usize, Vec<usize>)> {
        let mut best: Option<(usize, usize, &str, usize)> = None;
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
                let size = self.graph.members[mapped].len();
                if best.is_none_or(|(best_size, _, _, _)| size < best_size) {
                    best = Some((size, position, terminal.as_str(), mapped));
                }
            }
        }
        let (_, position, terminal, mapped) = best?;
        let mut found: Vec<usize> = self.graph.members[mapped].iter().filter(|(_, name)| name == terminal).map(|(member, _)| *member).collect();
        found.sort_unstable();
        found.dedup();
        Some((position, found))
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
    let mut graph = Graph { members: vec![Vec::new(); net_size.len()], net_size, parts: Vec::new() };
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
                graph.members[net].push((part, terminal.clone()));
            }
            pins.push((terminal.clone(), net));
        }
        graph.parts.push(Part { class, pins });
        footprints.push(footprint.id);
        by_footprint.insert(footprint.id, part);
    }
    Ok((graph, footprints, by_footprint))
}

impl crate::Session {
    /// Find copies of the requested source block on the addressed board without changing
    /// revision, history or saved bytes. Each target lists its decided part pairs, the source
    /// parts it leaves undecided, and any groups of parts whose pairs could be exchanged.
    pub(crate) fn match_block_targets(&self, params: &Value) -> Result<Value, CommandError> {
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
        let found: Vec<Value> = targets
            .iter()
            .map(|found| {
                let parts: Vec<Value> = source
                    .iter()
                    .zip(&found.parts)
                    .filter_map(|(&from, &to)| to.map(|to| (from, to)))
                    .map(|(from, to)| json!({"source":name(from),"target":name(to),"source_reference":reference(from),"target_reference":reference(to)}))
                    .collect();
                let undecided: Vec<Value> = source
                    .iter()
                    .zip(&found.parts)
                    .filter(|(_, to)| to.is_none())
                    .map(|(&from, _)| json!({"source":name(from),"reference":reference(from)}))
                    .collect();
                let ambiguous: Vec<Value> = found
                    .ambiguous
                    .iter()
                    .map(|group| {
                        let (source, references) = rows(&mut group.iter().map(|&position| source[position]));
                        let (targets, target_references) = rows(&mut group.iter().filter_map(|&position| found.parts[position]));
                        json!({"source":source,"references":references,"targets":targets,"target_references":target_references})
                    })
                    .collect();
                json!({"parts":parts,"undecided":undecided,"ambiguous":ambiguous})
            })
            .collect();
        let (ids, references) = rows(&mut source.iter().copied());
        let source_rows: Vec<Value> =
            ids.into_iter().zip(references).map(|(footprint, reference)| json!({"footprint":footprint,"reference":reference})).collect();
        Ok(json!({"revision":self.revision(),"block":{"board":target,"source":source_rows,"targets":found}}))
    }
}
