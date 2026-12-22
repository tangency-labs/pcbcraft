//! Compare a board's accepted design with schematic intent and pinned footprint assets.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use serde::Serialize;

use crate::{
    Project,
    board::{
        library_migration::migrate_components,
        update::{Baseline, NetState, Package, PartInstanceState, SourceCapture},
        view::BoardTarget,
    },
    library::compatibility::migration,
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
    pub id: u64,
    pub possible_matches: Rows<u64>,
    pub fields: Vec<&'static str>,
    pub before: Option<PartInstanceState>,
    pub after: Option<PartInstanceState>,
}

/// An uncertain pair is not a component edit. Include even unchanged groups on both sides.
#[derive(Debug, Serialize)]
pub struct Uncertain {
    pub candidates: PartChange,
    pub reason: &'static str,
    pub accepted_groups: Rows<ConnectionGroup>,
    pub selected_groups: Rows<ConnectionGroup>,
}

/// Evidence from the two live schematics, not inferred history from the board capture.
#[derive(Debug, Serialize)]
pub struct Matching {
    pub basis: &'static str,
    pub shared_history: bool,
    pub board_watermark: Option<u64>,
    pub selected_watermark: Option<u64>,
    pub divergence_detected: Option<bool>,
    pub compares_primary_quantity: bool,
}

/// A terminal address uses its component number and logical pin number, not its pad or reference.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Terminal {
    pub component: u64,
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
    pub limitations: Vec<&'static str>,
    pub unresolved_selected_parts: Rows<PartChange>,
    pub components: Rows<PartChange>,
    pub matching: Matching,
    pub uncertain: Rows<Uncertain>,
    pub unresolved_board_part_instances: Rows<PartChange>,
    pub connections: Connections,
    pub library: Rows<LibraryChange>,
}

/// Logical comparison is not a measurement of routed copper.
pub const MEASUREMENT_LIMIT: &str = "No routed length, zone fill, via barrel or copper connectivity measurements.";

/// Exactly the Update PCB review rows, plus display details. No plan or apply token is created.
#[derive(Debug, Serialize)]
pub struct Outstanding {
    pub board: BoardTarget,
    pub changes: crate::board::update::Preview,
    pub details: Rows<PartChange>,
    pub limitations: Vec<&'static str>,
}

/// Reconcile the current schematic with the actual (possibly partially accepted) board input.
pub fn outstanding(project: &Project, board: BoardTarget) -> Result<Outstanding, String> {
    if project.board_view(board).is_none() {
        return Err("the requested board is absent from the board revision".into());
    }
    let (accepted, proposed, changes) = crate::board::update::reconcile(project).map_err(|error| error.to_string())?;
    let mut limitations = vec![MEASUREMENT_LIMIT, "Live references and values alone are not Update PCB changes."];
    if project.board.baseline.is_none() {
        limitations.push("No accepted baseline; Update PCB starts from an empty board.");
    } else if !accepted.supports_primary_quantity() {
        limitations.push("The accepted baseline does not record typed quantities.");
    }
    let mut details = Rows::default();
    for change in &changes.components {
        let id = change.component();
        details.push(|| PartChange {
            id,
            possible_matches: Rows::default(),
            fields: match change {
                crate::board::update::ComponentChange::Definition { .. } => vec!["symbol"],
                crate::board::update::ComponentChange::Package { .. } => vec!["footprint"],
                crate::board::update::ComponentChange::Mapping { .. } => vec!["mapping"],
                _ => Vec::new(),
            },
            before: accepted.components.get(&id).cloned(),
            after: proposed.components.get(&id).cloned(),
        });
    }
    Ok(Outstanding { board, changes, details, limitations })
}

/// The accepted addresses on disk before an editor upgrade, tied to the exact upgraded
/// baseline. Keep only the historical input and pins, not another whole project.
#[derive(Debug)]
pub struct SavedDesign {
    opened: Arc<Baseline>,
    original: Arc<Baseline>,
    definitions: Definitions,
}

type Definitions = BTreeMap<crate::board::definition::Key, Arc<crate::board::definition::FootprintDefinition>>;

impl SavedDesign {
    /// Capture only if opening rewrote accepted input. A later board update publishes
    /// a different baseline and must not inherit these historical addresses.
    pub fn before_upgrade(saved: &Project, opened: &Project) -> Option<Self> {
        let original = saved.board.baseline.as_ref()?;
        let opened = opened.board.baseline.as_ref()?;
        if Arc::ptr_eq(original, opened) || original == opened || original.source != opened.source {
            return None;
        }
        Some(Self { opened: opened.clone(), original: original.clone(), definitions: saved.board.definitions.clone() })
    }
}

/// Compare the addressed board's accepted input with current intent from another saved
/// snapshot of the same project. A legacy board without accepted input is refused rather
/// than silently treating its current schematic as the board's historical values or nets.
/// No commands, capture IDs, filesystem I/O or document state changes are required.
pub fn compare(board_revision: &Project, schematic: &Project, board: BoardTarget) -> Result<DesignDiff, String> {
    compare_saved(board_revision, schematic, board, None)
}

/// Compare with the original saved pins when the session still holds the upgraded baseline.
pub fn compare_saved(board_revision: &Project, schematic: &Project, board: BoardTarget, saved: Option<&SavedDesign>) -> Result<DesignDiff, String> {
    if board_revision.board_view(board).is_none() {
        return Err("the requested board is absent from the board revision".into());
    }
    if schematic.id() != board.project {
        return Err("the schematic revision belongs to a different project".into());
    }
    if schematic.board_target().is_some_and(|target| target != board) {
        return Err("the schematic revision has package intent for a different board".into());
    }
    let live = board_revision.board.baseline.as_ref().ok_or("the board has no accepted schematic baseline to compare")?;
    let (pins, definitions) = match saved.filter(|saved| Arc::ptr_eq(live, &saved.opened)) {
        Some(saved) => (&saved.original, &saved.definitions),
        None => (live, &board_revision.board.definitions),
    };
    let mut choices = Baseline::current_choices(schematic);
    choices.extend(schematic.schematic_packages.assignments.iter().map(|(&id, choice)| (id, Package::from_assignment(choice))));
    let mut desired = Baseline::logical_input(schematic, &choices, false);
    // Compare intent in the editor's address space, but check exact pins against raw assets below.
    let mut accepted = live.clone();
    if let Some(plan) = migration::plan(board_revision)? {
        migrate_components(&mut Arc::make_mut(&mut accepted).components, &plan);
    }
    let mut historical = schematic.board.baseline.clone();
    if let Some(plan) = migration::plan(schematic)? {
        migrate_components(&mut desired.components, &plan);
        if let Some(input) = &mut historical {
            migrate_components(&mut Arc::make_mut(input).components, &plan);
        }
    }
    // The same immutable accepted record (including capture UUID, source digest, parts and
    // nets) anchors the numbers that existed at the fork. A project ID alone cannot do so.
    let shared_history = historical.as_ref() == Some(&accepted);
    let mut limitations = vec![MEASUREMENT_LIMIT];
    if !shared_history {
        limitations.push("No identical accepted capture. Part identities and connections cannot be verified.");
    }
    if !accepted.supports_primary_quantity() {
        limitations.push("The accepted baseline does not record typed quantities.");
    }
    let mut unresolved_selected_parts = Rows::default();
    let mut unresolved = Rows::default();
    let before = &accepted.components;
    let after = &desired.components;
    let mut prior = groups(&accepted.nets);
    let mut current = groups(&desired.nets);
    let mut uncertain = Rows::default();
    let mut excluded = BTreeSet::new();
    let divergence_detected = board_revision.numeric_id_high_water.zip(schematic.numeric_id_high_water).map(|(left, right)| {
        let a = objects(board_revision);
        let b = objects(schematic);
        a.difference(&b).any(|&(id, _)| id <= right) && b.difference(&a).any(|&(id, _)| id <= left)
    });
    let known = |id| schematic.numeric_id_high_water.is_some_and(|high| id <= high);
    let changed_members: BTreeSet<_> = prior.symmetric_difference(&current).flatten().map(|&(id, _)| id).collect();
    let compare_quantities = accepted.supports_primary_quantity();
    let mut components = Rows::default();
    for id in before.keys().chain(after.keys()).copied().collect::<BTreeSet<_>>() {
        let old = before.get(&id);
        let new = after.get(&id);
        let row = |fields, possible_matches| PartChange { id, fields, possible_matches, before: old.cloned(), after: new.cloned() };
        match (old, new) {
            (Some(old), Some(new)) => {
                let fields = changed_fields(old, new, compare_quantities);
                let touching = |group: &&Group<'_>| group.iter().any(|&(part, _)| part == id);
                let both = fields.contains(&"symbol") && fields.contains(&"reference");
                let changed_group = divergence_detected == Some(true) && changed_members.contains(&id);
                if shared_history && fields.is_empty() && !changed_group {
                    continue;
                }
                if !shared_history || both || divergence_detected == Some(true) {
                    excluded.insert(id);
                    uncertain.push(|| Uncertain {
                        candidates: row(fields, Rows::default()),
                        reason: if both {
                            "symbol_and_reference"
                        } else if divergence_detected == Some(true) {
                            "divergent_saves"
                        } else {
                            "unverified_history"
                        },
                        accepted_groups: group_changes(prior.iter().filter(touching)),
                        selected_groups: group_changes(current.iter().filter(touching)),
                    });
                } else {
                    components.push(|| row(fields, Rows::default()));
                }
            }
            (None, Some(_)) if !shared_history => {
                excluded.insert(id);
                unresolved_selected_parts.push(|| row(Vec::new(), Rows::default()));
            }
            (Some(_), None) if !shared_history || !known(id) => {
                excluded.insert(id);
                unresolved.push(|| row(Vec::new(), Rows::default()));
            }
            (Some(part), None) | (None, Some(part)) => components.push(|| {
                let mut hints = Rows::default();
                let others = if old.is_some() { after } else { before };
                for (&other, candidate) in others {
                    let opposite = if old.is_some() { !before.contains_key(&other) } else { !after.contains_key(&other) && known(other) };
                    if opposite && candidate.reference == part.reference && symbol_key(candidate) == symbol_key(part) {
                        hints.push(|| other);
                    }
                }
                row(Vec::new(), hints)
            }),
            (None, None) => continue,
        }
    }

    let certain = |group: &Group<'_>| !group.iter().any(|(id, _)| excluded.contains(id));
    prior.retain(certain);
    current.retain(certain);
    let connections = Connections { added: group_changes(current.difference(&prior)), removed: group_changes(prior.difference(&current)) };
    if !excluded.is_empty() {
        limitations.push("Groups involving uncertain or unresolved parts are excluded from connection totals.");
    }
    Ok(DesignDiff {
        board,
        limitations,
        unresolved_selected_parts,
        accepted_source: accepted.source.clone(),
        components,
        matching: Matching {
            basis: if shared_history { "accepted_capture_and_component_number" } else { "unverified_candidates_only" },
            shared_history,
            board_watermark: board_revision.numeric_id_high_water,
            selected_watermark: schematic.numeric_id_high_water,
            divergence_detected,
            compares_primary_quantity: compare_quantities,
        },
        uncertain,
        unresolved_board_part_instances: unresolved,
        connections,
        library: library_changes(definitions, schematic, pins)?,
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
    if symbol_key(before) != symbol_key(after) {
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

/// Keep kinds distinct: an independently allocated wire can reuse a symbol number.
fn objects(project: &Project) -> BTreeSet<(u64, &'static str)> {
    project
        .components
        .keys()
        .map(|&id| (id, "part"))
        .chain(project.all_symbols().map(|symbol| (symbol.ordinal, "symbol")))
        .chain(project.sheets.iter().flat_map(|sheet| sheet.wires.iter()).map(|wire| (wire.ordinal(), "wire")))
        .collect()
}

/// The complete versioned symbol identity, independent of its designator.
fn symbol_key(part: &PartInstanceState) -> (&str, &str, u32) {
    (&part.library, &part.definition, part.revision)
}

type Group<'a> = Vec<(u64, &'a str)>;

/// Retain only connections between distinct logical terminals. The update projection
/// can also retain singletons for authored names or multiple physical pads per pin.
fn groups(nets: &[NetState]) -> BTreeSet<Group<'_>> {
    nets.iter()
        .filter(|net| net.terminals.len() >= 2)
        .map(|net| {
            let mut terminals: Vec<_> = net.terminals.iter().map(|key| (key.component, key.terminal.as_str())).collect();
            terminals.sort_unstable();
            terminals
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
fn library_changes(board: &Definitions, schematic: &Project, accepted: &Baseline) -> Result<Rows<LibraryChange>, String> {
    let mut changes = Rows::default();
    let pins: BTreeSet<_> = accepted.package_keys().collect();
    let parts = schematic
        .components
        .values()
        .filter_map(|component| component.part.as_ref())
        .chain(schematic.assembly_variants.iter().flat_map(|variant| variant.substitutions.values()));
    let local = schematic.local_library.footprints().collect::<Result<Vec<_>, _>>()?;
    let mut definitions = BTreeMap::new();
    let mut newest: BTreeMap<_, u32> = BTreeMap::new();
    for definition in schematic
        .board
        .definitions
        .values()
        .chain(schematic.schematic_packages.definitions.values())
        .chain(parts.flat_map(|selection| selection.resolved.footprints.values()))
        .chain(&local)
    {
        // Prefer the pinned copy over a project-local library entry with the same address.
        definitions.entry(definition.key()).or_insert(definition);
        let newest = newest.entry((definition.library.as_str(), definition.id.as_str())).or_default();
        *newest = (*newest).max(definition.revision);
    }
    // A missing raw address can only be satisfied by the editor's exact bundled
    // migration pair. Never hide changed content at an existing raw address.
    let mut legacy = BTreeMap::new();
    for (key, definition) in &definitions {
        if let Some(target) = migration::footprint_target(definition) {
            legacy.insert(target.key(), (key, target));
        }
    }
    for mut key in pins {
        let expected = board.get(&key);
        let exact_pin = match definitions.get(&key).copied() {
            Some(definition) if Some(definition) != expected => ExactPin::DifferentContent,
            Some(_) => ExactPin::Same,
            None => {
                if let Some(target) = expected.and_then(|pin| migration::footprint_target(pin))
                    && definitions.get(&target.key()).copied() == Some(&target)
                {
                    key = target.key();
                    ExactPin::Same
                } else if let Some((address, target)) = legacy.get(&key)
                    && Some(target) == expected
                {
                    key = (*address).clone();
                    ExactPin::Same
                } else {
                    ExactPin::Missing
                }
            }
        };
        let (library, footprint, board_revision) = key;
        let newest_saved_revision = newest.get(&(library.as_str(), footprint.as_str())).copied();
        if !matches!(exact_pin, ExactPin::Same) || newest_saved_revision.is_some_and(|newest| newest > board_revision) {
            changes.push(|| LibraryChange { library, footprint, board_revision, newest_saved_revision, exact_pin });
        }
    }
    Ok(changes)
}

#[cfg(test)]
mod tests;
