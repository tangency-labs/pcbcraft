//! Recorded successors of identities retired by one transaction, for references that must follow them.

use super::{Record, Registry, State};
use crate::Project;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

impl Registry {
    /// Find an exact record in this validated UUID-sorted registry. An unsorted registry finds
    /// nothing rather than a wrong record.
    fn sorted_record(&self, id: Uuid) -> Option<&Record> {
        self.records.binary_search_by_key(&id, |record| record.id).ok().map(|index| &self.records[index])
    }

    /// Map each identity retired in `self` that was live or ambiguous in `before` to the single
    /// active identity its recorded successors lead to. A merge or an explicit ambiguity
    /// resolution records one successor; a chain of single successors is followed to its active
    /// end. Removals, several successors, ambiguous ends and identities that were already retired
    /// in `before` are left out, so a caller never chooses among candidates or silently repairs
    /// an older historical reference. Uses lineage only, never names or graph membership.
    pub(crate) fn retired_successors(&self, before: &Registry) -> BTreeMap<Uuid, Uuid> {
        let mut map = BTreeMap::new();
        for record in &self.records {
            let State::Retired { successors, .. } = &record.state else { continue };
            if before.sorted_record(record.id).is_none_or(|old| matches!(old.state, State::Retired { .. })) {
                continue;
            }
            if let Some(live) = self.live_successor(successors) {
                map.insert(record.id, live);
            }
        }
        map
    }

    /// Follow a unique successor chain to an active identity. Returns `None` for several or no
    /// successors, an ambiguous or missing link, or a chain longer than the registry (a cycle).
    fn live_successor(&self, successors: &[Uuid]) -> Option<Uuid> {
        let &[first] = successors else { return None };
        let mut next = first;
        for _ in 0..=self.records.len() {
            match &self.sorted_record(next)?.state {
                State::Active {} => return Some(next),
                State::Retired { successors, .. } => match successors.as_slice() {
                    [one] => next = *one,
                    _ => return None,
                },
                State::Ambiguous { .. } => return None,
            }
        }
        None
    }
}

impl Project {
    /// Move board references off identities this transaction retired with a unique active
    /// successor (see [`Registry::retired_successors`]): zones and explicit via assignments in
    /// the current project and net scope. Foreign via addresses, ambiguous identities and
    /// removals stay as they are and keep their review findings. Runs inside the edit's
    /// preparation, so the change shares its history step and Undo restores both together.
    /// Leaves the board shared and untouched when nothing refers to a retired identity.
    pub(super) fn follow_retired_nets(&mut self, before: &Registry) {
        let successors = self.net_registry.retired_successors(before);
        if successors.is_empty() {
            return;
        }
        let (project, scope) = (self.id, self.net_scope());
        crate::board::net_successors::retarget(&mut self.board, &successors, |address| address.project == project && address.scope == scope);
    }

    /// Describe why a board reference's net is not usable, for zone and via findings and
    /// refusals. Names the referenced UUID; an ambiguous split lists its current candidate nets
    /// and a retirement lists any recorded successors, each by display name and UUID, so the
    /// reviewer can choose without guessing. Reads only; candidate names need one graph build,
    /// done only when there are candidates. An active net reads `active`.
    pub(crate) fn inactive_net_detail(&self, net: Uuid) -> String {
        let Some(record) = self.net_registry.record(net) else {
            return format!("missing (net {net})");
        };
        let named = |ids: &[Uuid]| {
            let rows = self.inspect_net_registry().unwrap_or(Value::Null);
            ids.iter()
                .map(|id| {
                    rows["nets"]
                        .as_array()
                        .and_then(|rows| rows.iter().find(|row| row["id"] == json!(id)))
                        .and_then(|row| row["name"].as_str())
                        .filter(|name| !name.is_empty())
                        .map_or_else(|| id.to_string(), |name| format!("{name} ({id})"))
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        match &record.state {
            State::Active {} => "active".into(),
            State::Ambiguous { branches, .. } => {
                format!("ambiguous: net {net} split and no saved anchor chooses a continuation; candidates are {}", named(branches))
            }
            State::Retired { successors, .. } if successors.is_empty() => format!("retired: net {net} has no remaining connection"),
            State::Retired { successors, .. } => format!("retired: net {net} continues as {}", named(successors)),
        }
    }
}
