//! Recorded successors of identities retired by one transaction, for references that must follow them.

use super::{Record, Registry, State};
use crate::Project;
use serde_json::Value;
use std::{cell::OnceCell, collections::BTreeMap};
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
        for record in self.records.iter() {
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

    /// Describe why a board reference's net is not usable; see [`NetNames::inactive_detail`].
    /// Builds the name lookup for this one call: loops over findings share a [`NetNames`].
    pub(crate) fn inactive_net_detail(&self, net: Uuid) -> String {
        NetNames::new(self).inactive_detail(net)
    }
}

/// Display names of the registry's nets, built on first use and shared by the findings of one
/// pass, so a check with many references to unusable nets inspects the registry at most once.
pub(crate) struct NetNames<'a> {
    project: &'a Project,
    names: OnceCell<BTreeMap<Uuid, String>>,
}

impl<'a> NetNames<'a> {
    /// A lookup over `project`'s registry; nothing is built until a name is needed.
    pub(crate) fn new(project: &'a Project) -> Self {
        Self { project, names: OnceCell::new() }
    }

    /// Each id as `name (id)`, or the bare id when the net has no display name, comma-separated.
    fn named(&self, ids: &[Uuid]) -> String {
        let names = self.names.get_or_init(|| {
            let rows = self.project.inspect_net_registry().unwrap_or(Value::Null);
            rows["nets"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| {
                    let id = Uuid::parse_str(row["id"].as_str()?).ok()?;
                    let name = row["name"].as_str().filter(|name| !name.is_empty())?;
                    Some((id, name.to_owned()))
                })
                .collect()
        });
        ids.iter().map(|id| names.get(id).map_or_else(|| id.to_string(), |name| format!("{name} ({id})"))).collect::<Vec<_>>().join(", ")
    }

    /// Describe why a board reference's net is not usable, for zone and via findings and
    /// refusals. Names the referenced UUID; an ambiguous split lists its current candidate nets
    /// and a retirement lists any recorded successors, each by display name and UUID, so the
    /// reviewer can choose without guessing. Reads only; names are built only when there are
    /// candidates. An active net reads `active`.
    pub(crate) fn inactive_detail(&self, net: Uuid) -> String {
        let Some(record) = self.project.net_registry.record(net) else {
            return format!("missing (net {net})");
        };
        match &record.state {
            State::Active {} => "active".into(),
            State::Ambiguous { branches, .. } => {
                format!("ambiguous: net {net} split and no saved anchor chooses a continuation; candidates are {}", self.named(branches))
            }
            State::Retired { successors, .. } if successors.is_empty() => format!("retired: net {net} has no remaining connection"),
            State::Retired { successors, .. } => format!("retired: net {net} continues as {}", self.named(successors)),
        }
    }
}
