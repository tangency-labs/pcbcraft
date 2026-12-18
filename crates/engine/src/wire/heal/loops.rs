//! Loop removal only follows existing electrical identities. Crossings between separate
//! routes never acquire a connection, and no pin or intermediate branch may be discarded.

use super::{Edit, on_segment, simplify_keeping};
use crate::{
    CommandError,
    schematic::{Point, Wire, WireEndpoint},
};
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

/// Ends looked up one by one before the whole incidence index is built once.
const SINGLE_LOOKUPS: usize = 16;

/// The wires at each endpoint, in index order, found only for the ends a walk reaches.
struct Incident<'a> {
    wires: &'a [Wire],
    found: HashMap<WireEndpoint, Vec<usize>>,
    all: Option<HashMap<WireEndpoint, Vec<usize>>>,
}

impl<'a> Incident<'a> {
    fn new(wires: &'a [Wire]) -> Self {
        Self { wires, found: HashMap::new(), all: None }
    }

    /// Indices of the wires ending at `end`, in wire-list order; a wire with both ends there
    /// (a self-loop) appears twice. The first `SINGLE_LOOKUPS` distinct ends are each found by
    /// one scan and remembered; the next new end builds the complete index once, which then
    /// answers every later lookup. The wire list must not change while this is in use.
    fn at(&mut self, end: WireEndpoint) -> Vec<usize> {
        if let Some(all) = &self.all {
            return all.get(&end).cloned().unwrap_or_default();
        }
        if let Some(found) = self.found.get(&end) {
            return found.clone();
        }
        if self.found.len() < SINGLE_LOOKUPS {
            let found: Vec<_> = self.wires.iter().enumerate().flat_map(|(i, w)| w.endpoints.map(|e| (e == end).then_some(i))).flatten().collect();
            self.found.insert(end, found.clone());
            return found;
        }
        let mut all = HashMap::<WireEndpoint, Vec<usize>>::with_capacity(2 * self.wires.len());
        for (index, wire) in self.wires.iter().enumerate() {
            for end in wire.endpoints {
                all.entry(end).or_default().push(index);
            }
        }
        let found = all.get(&end).cloned().unwrap_or_default();
        self.all = Some(all);
        found
    }
}

/// Find the first intersection along the later orthogonal leg, including a collinear return.
fn intersection(a: Point, b: Point, c: Point, d: Point) -> Option<Point> {
    let candidates = [c, d, a, b, Point { x_nm: a.x_nm, y_nm: c.y_nm }, Point { x_nm: c.x_nm, y_nm: a.y_nm }];
    candidates
        .into_iter()
        .filter(|&p| on_segment(p, a, b) && on_segment(p, c, d))
        .min_by_key(|p| u128::from(p.x_nm.abs_diff(c.x_nm)) + u128::from(p.y_nm.abs_diff(c.y_nm)))
}

/// Erase returns to an earlier point on this same wire. Its endpoints remain fixed, and a loop
/// that carries one of `keep` (a label or power pin sitting on the route) stays, so the splice
/// never drops a marker off its net. Each splice removes points; the shared comparison budget
/// bounds dense self-intersections.
pub(super) fn erase_path_loops(path: &mut Vec<Point>, keep: &[Point], budget: &mut usize) -> Result<(), CommandError> {
    loop {
        let mut found = None;
        'scan: for later in 2..path.len().saturating_sub(1) {
            for earlier in 0..later - 1 {
                *budget =
                    budget.checked_sub(1).ok_or_else(|| CommandError::CapExceeded("wire healing exceeds this edit's comparison budget".into()))?;
                if let Some(at) = intersection(path[earlier], path[earlier + 1], path[later], path[later + 1])
                    && !loop_carries(path, earlier, later, at, keep)
                {
                    found = Some((earlier, later, at));
                    break 'scan;
                }
            }
        }
        let Some((earlier, later, at)) = found else { return Ok(()) };
        path.splice(earlier + 1..later + 1, [at]);
        simplify_keeping(path, keep);
    }
}

/// Whether the loop a splice at `at` would remove, from `at` through `path[earlier + 1..=later]`
/// and back to `at`, passes a kept point other than `at` itself.
fn loop_carries(path: &[Point], earlier: usize, later: usize, at: Point, keep: &[Point]) -> bool {
    let route: Vec<Point> = std::iter::once(at).chain(path[earlier + 1..=later].iter().copied()).chain(std::iter::once(at)).collect();
    keep.iter().any(|&point| point != at && route.windows(2).any(|leg| on_segment(point, leg[0], leg[1])))
}

impl Edit {
    /// Measure a branch of a loop and collect its marker contacts across all its
    /// wires. Charge each marker scan against the same budget as the loop walk.
    fn loop_branch<'a>(&mut self, branch: impl IntoIterator<Item = &'a Wire>, keep: &[Point]) -> Result<(u128, BTreeSet<usize>), CommandError> {
        let mut length = 0;
        let mut contacts = BTreeSet::new();
        for wire in branch {
            let path = self.route(wire);
            length += path.windows(2).map(|p| u128::from(p[0].x_nm.abs_diff(p[1].x_nm)) + u128::from(p[0].y_nm.abs_diff(p[1].y_nm))).sum::<u128>();
            for (index, &point) in keep.iter().enumerate() {
                self.budget = self
                    .budget
                    .checked_sub(path.len())
                    .ok_or_else(|| CommandError::CapExceeded("wire healing exceeds this edit's comparison budget".into()))?;
                if crate::wire::path_contains_point(&path, point) {
                    contacts.insert(index);
                }
            }
        }
        Ok((length, contacts))
    }

    /// Remove one redundant alternative route to a touched edge. Only degree-two junctions
    /// may lie inside the alternative; pins, authored endpoints and branches stop the walk.
    /// Keep the active drawing gesture and all marker contacts. When either path
    /// works, prefer the shorter path and break length ties by older wire ID.
    /// Geometry alone never joins nets.
    pub(super) fn remove_redundant_loop(&mut self, keep: &[Point]) -> Result<bool, CommandError> {
        let wires = self.project.wires.clone();
        let mut adjacent = Incident::new(&wires);
        for (index, wire) in wires.iter().enumerate() {
            if !self.touched.contains(&wire.ordinal) {
                continue;
            }
            let [from, to] = wire.endpoints;
            let starts = adjacent.at(from);
            for &start in starts.iter().filter(|&&i| i != index) {
                let mut visited = BTreeSet::from([from]);
                let mut at = from;
                let mut next = start;
                let mut alternative = Vec::new();
                loop {
                    self.compare()?;
                    if next == index {
                        break;
                    }
                    alternative.push(next);
                    let ends = wires[next].endpoints;
                    at = if ends[0] == at { ends[1] } else { ends[0] };
                    if at == to {
                        let (current_length, current_contacts) = self.loop_branch([wire], keep)?;
                        let (distance, other_contacts) = self.loop_branch(alternative.iter().map(|&i| &wires[i]), keep)?;
                        let oldest = alternative.iter().map(|&i| wires[i].ordinal).min().unwrap_or(wire.ordinal);
                        let current_preferred = self.preferred.contains(&wire.ordinal);
                        let alternative_preferred = alternative.iter().any(|&i| self.preferred.contains(&wires[i].ordinal));
                        let must_keep_current = (current_preferred && !alternative_preferred) || !current_contacts.is_subset(&other_contacts);
                        let must_keep_other = (alternative_preferred && !current_preferred) || !other_contacts.is_subset(&current_contacts);
                        if must_keep_current && must_keep_other {
                            return Err(CommandError::InvalidParams(
                                "Removing this wire loop would disconnect a label or power pin. Reroute the wire first.".into(),
                            ));
                        }
                        let remove_current = must_keep_other || (!must_keep_current && (current_length, wire.ordinal) > (distance, oldest));
                        let remove: BTreeSet<_> =
                            if remove_current { BTreeSet::from([wire.ordinal]) } else { alternative.iter().map(|&i| wires[i].ordinal).collect() };
                        self.touched.extend(alternative.iter().map(|&i| wires[i].ordinal));
                        Arc::make_mut(&mut self.project.sheet_mut().wires).retain(|w| !remove.contains(&w.ordinal));
                        self.project.prune_junctions();
                        return Ok(true);
                    }
                    if !matches!(at, WireEndpoint::Junction(_)) || self.protected.contains(&at) || !visited.insert(at) {
                        break;
                    }
                    let edges = adjacent.at(at);
                    if edges.len() != 2 {
                        break;
                    }
                    next = if edges[0] == next { edges[1] } else { edges[0] };
                }
            }
        }
        Ok(false)
    }
}
