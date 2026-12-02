//! Compare a board's accepted design with schematic intent and pinned footprint assets.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use uuid::Uuid;

use crate::{
    Project,
    board::{
        update::{Baseline, NetState, Package, PartInstanceState, SourceCapture},
        view::BoardTarget,
    },
    identity::Kind,
};

/// Each category retains a bounded prefix independently of the total number of changes.
const ROW_LIMIT: usize = 64;
const TERMINAL_LIMIT: usize = 16;

/// Detail rows in stable key order and the full count, even when rows are omitted.
#[derive(Debug, Serialize)]
pub struct Rows<T> {
    pub total: usize,
    pub rows: Vec<T>,
}

impl<T> Rows<T> {
    /// Count one change and materialize it only if it is inside the retained prefix.
    fn push(&mut self, row: impl FnOnce() -> T) {
        self.total += 1;
        if self.rows.len() < ROW_LIMIT {
            self.rows.push(row());
        }
    }
}

impl<T> Default for Rows<T> {
    fn default() -> Self {
        Self { total: 0, rows: Vec::new() }
    }
}

/// Changed logical fields. An absent side means a component was added or removed.
#[derive(Debug, Serialize)]
pub struct PartChange {
    pub id: Uuid,
    pub fields: Vec<&'static str>,
    pub before: Option<PartInstanceState>,
    pub after: Option<PartInstanceState>,
}

/// A terminal address uses its component UUID and logical pin number, not its pad or reference.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Terminal {
    pub component: Uuid,
    pub terminal: String,
}

/// Added and removed complete groups of two or more logical terminals, not copper continuity.
#[derive(Debug, Serialize)]
pub struct Connections {
    pub added: Rows<ConnectionGroup>,
    pub removed: Rows<ConnectionGroup>,
}

/// One group present in only one design; `terminal_count` covers omitted terminals.
#[derive(Debug, Serialize)]
pub struct ConnectionGroup {
    pub terminal_count: usize,
    pub terminals: Vec<Terminal>,
}

/// A change or an unavailable exact pin in the selected saved project library.
#[derive(Debug, Serialize)]
pub struct LibraryChange {
    pub library: String,
    pub footprint: String,
    pub board_revision: u32,
    pub newest_saved_revision: Option<u32>,
    pub exact_pin: ExactPin,
}

/// Whether the board's exact revision is present and has the same definition.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExactPin {
    Missing,
    DifferentContent,
    Same,
}

/// Read-only comparison against an explicitly selected schematic snapshot in the same project.
#[derive(Debug, Serialize)]
pub struct DesignDiff {
    pub board: BoardTarget,
    pub accepted_source: SourceCapture,
    pub components: Rows<PartChange>,
    /// These historical handles lack a recoverable UUID in the board revision.
    pub unresolved_board_part_instances: Rows<String>,
    /// Absent when an accepted multi-terminal group includes a terminal without recoverable identity.
    pub connections: Option<Connections>,
    pub library: Rows<LibraryChange>,
}

/// Compare the addressed board's accepted input with current intent from another saved
/// snapshot of the same project. A legacy board without accepted input is refused rather
/// than silently treating its current schematic as the board's historical values or nets.
/// No commands, capture IDs, filesystem I/O or document state changes are required.
pub fn compare(board_revision: &Project, schematic: &Project, board: BoardTarget) -> Result<DesignDiff, String> {
    if board_revision.board_view(board).is_none() {
        return Err("the requested board is absent from the board revision".into());
    }
    if schematic.id() != board.project {
        return Err("the schematic revision belongs to a different project".into());
    }
    if schematic.board_target().is_some_and(|target| target != board) {
        return Err("the schematic revision has package intent for a different board".into());
    }
    let accepted = board_revision.board.baseline.as_deref().ok_or("the board has no accepted schematic baseline to compare")?;
    let mut choices = Baseline::current_choices(schematic);
    choices.extend(schematic.schematic_packages.assignments.iter().map(|(&id, choice)| (id, Package::from_assignment(choice))));
    let desired = Baseline::logical_input(schematic, &choices, false);

    let mut unresolved = Rows::default();
    let mut unknown = BTreeSet::new();
    let mut before_ids = BTreeMap::new();
    let mut before = BTreeMap::new();
    for (&counter, part) in &accepted.components {
        // A deleted component may have had a random UUID. Never invent its identity from its counter.
        if board_revision.components.contains_key(&counter) {
            let id = board_revision.object_uuid(Kind::PartInstance, counter).ok_or("a live board component lacks a permanent UUID")?;
            before_ids.insert(counter, id);
            before.insert(id, part);
        } else {
            unknown.insert(counter);
            unresolved.push(|| crate::identity::handle((Kind::PartInstance, counter)));
        }
    }
    let after_ids: BTreeMap<_, _> = desired
        .components
        .keys()
        .map(|&counter| {
            schematic.object_uuid(Kind::PartInstance, counter).map(|id| (counter, id)).ok_or("a schematic component lacks a permanent UUID")
        })
        .collect::<Result<_, _>>()?;
    let after: BTreeMap<_, _> = desired.components.iter().map(|(&counter, part)| (after_ids[&counter], (counter, part))).collect();
    let compare_quantities = accepted.supports_primary_quantity();
    let mut components = Rows::default();
    for id in before.keys().chain(after.keys()).copied().collect::<BTreeSet<_>>() {
        let old = before.get(&id).copied();
        let new = after.get(&id).copied();
        // A live row with the same legacy handle on the other branch might be the
        // unresolved historical part. Do not silently match it or call it an addition.
        if old.is_none() && new.is_some_and(|(counter, _)| unknown.contains(&counter)) {
            continue;
        }
        let new = new.map(|(_, part)| part);
        let fields = match (old, new) {
            (Some(old), Some(new)) => {
                let fields = changed_fields(old, new, compare_quantities);
                if fields.is_empty() {
                    continue;
                }
                fields
            }
            _ => Vec::new(),
        };
        components.push(|| PartChange { id, fields, before: old.cloned(), after: new.cloned() });
    }

    let connections = groups(&accepted.nets, &before_ids)
        .zip(groups(&desired.nets, &after_ids))
        .map(|(before, after)| Connections { added: group_changes(after.difference(&before)), removed: group_changes(before.difference(&after)) });
    Ok(DesignDiff {
        board,
        accepted_source: accepted.source.clone(),
        components,
        unresolved_board_part_instances: unresolved,
        connections,
        library: library_changes(board_revision, schematic, accepted),
    })
}

/// Compare stored text for every baseline. When history could record a primary quantity,
/// gaining or losing that quantity also changes the value, even with identical text.
fn changed_fields(before: &PartInstanceState, after: &PartInstanceState, compare_quantities: bool) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if before.reference != after.reference {
        fields.push("reference");
    }
    if before.value != after.value || (compare_quantities && before.primary_quantity != after.primary_quantity) {
        fields.push("value");
    }
    if (&before.library, &before.definition, before.revision) != (&after.library, &after.definition, after.revision) {
        fields.push("symbol");
    }
    if before.terminals != after.terminals {
        fields.push("terminals");
    }
    if package_key(before.package.as_ref()) != package_key(after.package.as_ref()) {
        fields.push("footprint");
    }
    if let (Some(before), Some(after)) = (&before.package, &after.package)
        && (before.mapping != after.mapping || before.unconnected_pads != after.unconnected_pads)
    {
        fields.push("mapping");
    }
    fields
}

/// Compare versioned package identities without cloning or considering mapping.
fn package_key(package: Option<&Package>) -> Option<(Option<&str>, &str, u32)> {
    package.map(|p| (p.library.as_deref(), p.definition.as_str(), p.revision))
}

type Group<'a> = Vec<(Uuid, &'a str)>;

/// Retain only connections between distinct logical terminals. The update projection
/// can also retain singletons for authored names or multiple physical pads per pin.
/// A retained group with a missing component UUID makes comparison unavailable.
fn groups<'a>(nets: &'a [NetState], ids: &BTreeMap<u64, Uuid>) -> Option<BTreeSet<Group<'a>>> {
    nets.iter()
        .filter(|net| net.terminals.len() >= 2)
        .map(|net| {
            let mut terminals =
                net.terminals.iter().map(|key| Some((*ids.get(&key.component)?, key.terminal.as_str()))).collect::<Option<Vec<_>>>()?;
            terminals.sort_unstable();
            Some(terminals)
        })
        .collect()
}

/// Count every changed group but copy only the prefix of the first retained groups.
fn group_changes<'a, 'b: 'a>(groups: impl Iterator<Item = &'a Group<'b>>) -> Rows<ConnectionGroup> {
    let mut changes = Rows::default();
    for group in groups {
        changes.push(|| ConnectionGroup {
            terminal_count: group.len(),
            terminals: group.iter().take(TERMINAL_LIMIT).map(|&(component, terminal)| Terminal { component, terminal: terminal.into() }).collect(),
        });
    }
    changes
}

/// Compare each distinct accepted real footprint pin against only the selected saved
/// library. A newer pin is informational; a missing one is not a global library claim.
fn library_changes(board: &Project, schematic: &Project, accepted: &Baseline) -> Rows<LibraryChange> {
    let mut changes = Rows::default();
    let pins: BTreeSet<_> = accepted.package_keys().collect();
    let definitions = schematic.board.definitions.iter().chain(&schematic.schematic_packages.definitions);
    let mut newest: BTreeMap<_, u32> = BTreeMap::new();
    for ((library, footprint, revision), _) in definitions {
        let newest = newest.entry((library.as_str(), footprint.as_str())).or_default();
        *newest = (*newest).max(*revision);
    }
    for (library, footprint, revision) in pins {
        let key = (library, footprint, revision);
        let selected = schematic.board.definitions.get(&key).or_else(|| schematic.schematic_packages.definitions.get(&key));
        let exact_pin = match selected {
            None => ExactPin::Missing,
            Some(definition) if Some(definition) != board.board.definitions.get(&key) => ExactPin::DifferentContent,
            Some(_) => ExactPin::Same,
        };
        let (library, footprint, board_revision) = key;
        let newest_saved_revision = newest.get(&(library.as_str(), footprint.as_str())).copied();
        if !matches!(exact_pin, ExactPin::Same) || newest_saved_revision.is_some_and(|newest| newest > board_revision) {
            changes.push(|| LibraryChange { library, footprint, board_revision, newest_saved_revision, exact_pin });
        }
    }
    changes
}

#[cfg(test)]
mod tests;
