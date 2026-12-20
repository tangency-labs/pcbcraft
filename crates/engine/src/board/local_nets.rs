//! Board-authored net assignments for copper without a schematic counterpart.

use super::{Board, Pad};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

// Keep local membership separate from bounded schematic indices and exactly representable in MCP JSON.
const MEMBERSHIP_BASE: usize = 1_000_000_000;

/// Stable board-local assignments. Numeric IDs are separate from transient schematic indices.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LocalNets {
    names: BTreeMap<u32, String>,
    pads: BTreeMap<u64, BTreeMap<String, u32>>,
    copper: BTreeMap<Uuid, u32>,
    rows: Vec<Row>,
}

/// One independently encoded row of the board-local net table.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Row {
    Net { id: u32, name: String },
    Pad { footprint: u64, pad: String, net: u32 },
    Copper { object: Uuid, net: u32 },
}

impl LocalNets {
    /// Build the table from validated native objects, rejecting ambiguous and dangling assignments.
    pub(crate) fn from_rows(mut rows: Vec<Row>, board: &Board) -> Result<Self, String> {
        let mut nets = Self::default();
        let copper: BTreeSet<_> = board
            .tracks
            .iter()
            .map(|item| item.id)
            .chain(board.vias.iter().map(|item| item.id))
            .chain(board.arcs.iter().map(|item| item.id))
            .collect();
        rows.sort_unstable();
        for row in &rows {
            match row {
                Row::Net { id, name } => {
                    if !(1..=1_000_000).contains(id) || name.is_empty() || name.len() > 4096 || nets.names.insert(*id, name.clone()).is_some() {
                        return Err("Invalid or duplicate board net.".into());
                    }
                }
                Row::Pad { footprint, pad, net } => {
                    let valid = board
                        .placement(*footprint)
                        .filter(|placement| placement.schematic_owner().is_none())
                        .and_then(|placement| board.definition_for(placement))
                        .is_some_and(|definition| definition.pads.iter().any(|definition| definition.number == *pad));
                    if !valid || nets.pads.entry(*footprint).or_default().insert(pad.clone(), *net).is_some() {
                        return Err("Invalid or duplicate board net pad assignment.".into());
                    }
                }
                Row::Copper { object, net } => {
                    if !copper.contains(object) || nets.copper.insert(*object, *net).is_some() {
                        return Err("Invalid or duplicate board net copper assignment.".into());
                    }
                }
            }
        }
        if nets.pads.values().flat_map(|pads| pads.values()).chain(nets.copper.values()).any(|net| !nets.names.contains_key(net)) {
            return Err("Board copper refers to an unknown local net.".into());
        }
        nets.rows = rows;
        Ok(nets)
    }

    /// Empty tables use the existing board storage formats.
    pub(crate) fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// Map a local ID into the reserved display membership range.
    fn membership(id: u32) -> usize {
        MEMBERSHIP_BASE + id as usize
    }

    /// Resolve a placed pad without consulting schematic connectivity.
    pub(super) fn pad(&self, pad: Pad) -> Option<(usize, &str)> {
        let id = *self.pads.get(&pad.footprint)?.get(pad.number.as_str())?;
        Some((Self::membership(id), self.names.get(&id)?))
    }

    /// Resolve a placed pad's local net membership without constructing a `Pad`.
    pub(super) fn pad_net(&self, footprint: u64, pad: &str) -> Option<usize> {
        self.pads.get(&footprint)?.get(pad).copied().map(Self::membership)
    }

    /// Group assignments without disturbing canonical row order or copying pad strings.
    pub(super) fn assignments_by_net(&self) -> BTreeMap<usize, Vec<&Row>> {
        let mut assignments = BTreeMap::<usize, Vec<&Row>>::new();
        for row in &self.rows {
            if let Row::Pad { net, .. } | Row::Copper { net, .. } = row {
                assignments.entry(Self::membership(*net)).or_default().push(row);
            }
        }
        assignments
    }

    /// Read a single local display name without constructing the full copper index.
    pub(super) fn name(&self, member: usize) -> Option<&str> {
        let id = u32::try_from(member.checked_sub(MEMBERSHIP_BASE)?).ok()?;
        self.names.get(&id).map(String::as_str)
    }

    /// Resolve a routed item's declared net independently of physical contacts.
    pub(super) fn copper(&self, object: Uuid) -> Option<usize> {
        self.copper.get(&object).copied().map(Self::membership)
    }

    /// Supply display names for the same memberships used by copper contact analysis.
    pub(crate) fn names(&self) -> impl Iterator<Item = (usize, String)> + '_ {
        self.names.iter().map(|(&id, name)| (Self::membership(id), name.clone()))
    }

    /// Give each fresh replacement fragment the original track's authored net.
    /// Reusing the original ID already preserves its assignment.
    pub(super) fn with_track_fragments(&self, origins: &BTreeMap<Uuid, Uuid>) -> Option<Self> {
        if self.copper.is_empty() {
            return None;
        }
        let mut assignments = origins
            .iter()
            .filter(|(fragment, original)| fragment != original)
            .filter_map(|(&fragment, original)| self.copper.get(original).map(|&net| (fragment, net)))
            .peekable();
        assignments.peek()?;
        let mut nets = self.clone();
        for (object, net) in assignments {
            nets.copper.insert(object, net);
            nets.rows.push(Row::Copper { object, net });
        }
        nets.rows.sort_unstable();
        Some(nets)
    }

    /// Cooperatively give each fresh replacement fragment the original track's authored net,
    /// yielding every `chunk` work steps so budgeted callers stay bounded per poll.
    pub(super) async fn with_track_fragments_async(&self, origins: &BTreeMap<Uuid, Uuid>, chunk: usize) -> Option<Self> {
        if self.copper.is_empty() {
            return None;
        }
        let chunk = chunk.max(1);
        let mut steps = 0usize;
        let mut assignments: Vec<(Uuid, u32)> = Vec::new();
        for (&fragment, original) in origins {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(chunk) {
                super::work::yield_unit().await;
            }
            if fragment != *original
                && let Some(&net) = self.copper.get(original)
            {
                assignments.push((fragment, net));
            }
        }
        if assignments.is_empty() {
            return None;
        }

        let mut names = BTreeMap::new();
        for (&id, name) in &self.names {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(chunk) {
                super::work::yield_unit().await;
            }
            names.insert(id, name.clone());
        }

        let mut pads: BTreeMap<u64, BTreeMap<String, u32>> = BTreeMap::new();
        for (&footprint, pad_map) in &self.pads {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(chunk) {
                super::work::yield_unit().await;
            }
            let mut copied = BTreeMap::new();
            for (pad, &net) in pad_map {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(chunk) {
                    super::work::yield_unit().await;
                }
                copied.insert(pad.clone(), net);
            }
            pads.insert(footprint, copied);
        }

        let mut copper = BTreeMap::new();
        for (&object, &net) in &self.copper {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(chunk) {
                super::work::yield_unit().await;
            }
            copper.insert(object, net);
        }
        for &(object, net) in &assignments {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(chunk) {
                super::work::yield_unit().await;
            }
            copper.insert(object, net);
        }

        // `self.rows` is already sorted and `assignments` comes from `origins: BTreeMap<Uuid, Uuid>`,
        // so `Row::Copper { object, net }` is already in strictly ascending `Row` order.
        let mut rows = Vec::with_capacity(self.rows.len().saturating_add(assignments.len()));
        let mut existing = self.rows.iter().peekable();
        let mut added = assignments.into_iter().map(|(object, net)| Row::Copper { object, net }).peekable();
        loop {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(chunk) {
                super::work::yield_unit().await;
            }
            match (existing.peek(), added.peek()) {
                (Some(&a), Some(b)) => {
                    if a <= b {
                        if let Some(item) = existing.next() {
                            rows.push(item.clone());
                        }
                    } else if let Some(item) = added.next() {
                        rows.push(item);
                    }
                }
                (Some(_), None) => {
                    if let Some(item) = existing.next() {
                        rows.push(item.clone());
                    }
                }
                (None, Some(_)) => {
                    if let Some(item) = added.next() {
                        rows.push(item);
                    }
                }
                (None, None) => break,
            }
        }
        Some(Self { names, pads, copper, rows })
    }

    /// Preserve the existing table unless an edit removed an assigned object.
    pub(crate) fn without_deleted_objects(&self, board: &Board) -> Option<Self> {
        let has_placement = |footprint| board.placement(footprint).is_some();
        let has_copper = |id: &Uuid| {
            board.tracks.binary_search_by_key(id, |item| item.id).is_ok()
                || board.vias.binary_search_by_key(id, |item| item.id).is_ok()
                || board.arcs.binary_search_by_key(id, |item| item.id).is_ok()
        };
        if self.pads.keys().copied().all(has_placement) && self.copper.keys().all(has_copper) {
            return None;
        }
        let mut nets = self.clone();
        nets.pads.retain(|&footprint, _| has_placement(footprint));
        nets.copper.retain(|id, _| has_copper(id));
        nets.rows.retain(|row| match row {
            Row::Net { .. } => true,
            Row::Pad { footprint, .. } => nets.pads.contains_key(footprint),
            Row::Copper { object, .. } => nets.copper.contains_key(object),
        });
        Some(nets)
    }

    /// Borrow the canonical rows so the save writer can encode one at a time.
    pub(crate) fn rows(&self) -> &[Row] {
        &self.rows
    }
}
