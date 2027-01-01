//! Opt-in recovery of missing correspondence without inferring new physical package intent.

use super::{Baseline, Package};
use crate::Project;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::sync::Arc;

/// Move only selected ownership addresses in a detached predecessor. The usual
/// candidate checks then see retained placements, not a removal and an addition.
pub(super) fn candidate(project: &Project, selected: &Baseline, pairs: &BTreeMap<u64, u64>, check_locks: bool) -> Result<Project, String> {
    let mut accepted = project.board.baseline.clone().ok_or("relink requires an accepted board baseline")?;
    let included = pairs.iter().filter(|(_, new)| selected.components.contains_key(*new)).map(|(&old, &new)| (old, new)).collect();
    remap(Arc::make_mut(&mut accepted), &included);
    let mut input = project.clone();
    let board = Arc::make_mut(&mut input.board);
    for footprint in &mut board.footprints {
        if let Some(owner) = footprint.schematic_owner()
            && let Some(&component) = included.get(&owner)
        {
            footprint.component = component;
        }
    }
    board.reindex_footprints();
    for &id in included.values() {
        if let Entry::Vacant(entry) = board.assignments.entry(id)
            && let Some(assignment) = selected.components.get(&id).and_then(|part| part.package.as_ref()).and_then(|package| package.assignment(id))
        {
            entry.insert(assignment);
        }
    }
    board.baseline = Some(accepted.clone());
    super::build_selected_candidate(&input, &accepted, selected, check_locks)
}

/// Index exact, annotated references; a duplicate poisons the key on that side.
pub(super) fn unique_designators<'a>(parts: impl IntoIterator<Item = (u64, &'a str)>) -> BTreeMap<&'a str, Option<u64>> {
    let mut unique = BTreeMap::new();
    for (id, reference) in parts {
        if !reference.contains('?') {
            unique.entry(reference).and_modify(|entry| *entry = None).or_insert(Some(id));
        }
    }
    unique
}

/// Match only orphaned accepted parts to unmatched live parts. Both designators
/// must be unique in their whole source, and recovery must preserve the pinned
/// symbol, terminals, package and mapping. A different terminal set or package,
/// or a native Part without a selected package, remains ordinary update work.
pub(super) fn pairs(project: &Project, accepted: &Baseline, desired: &mut BTreeMap<u64, Package>) -> BTreeMap<u64, u64> {
    // Relinking requires captured display names; do not derive them from remapped IDs.
    if accepted.nets.iter().any(|net| net.display_name.is_none()) {
        return BTreeMap::new();
    }
    let old = unique_designators(accepted.components.iter().map(|(&id, part)| (id, part.reference.as_str())));
    let live = unique_designators(project.components.iter().map(|(&id, part)| (id, part.reference.as_str())));
    let mut pairs = BTreeMap::new();
    for (reference, old) in old {
        let (Some(old), Some(&Some(new))) = (old, live.get(reference)) else { continue };
        if project.components.contains_key(&old)
            || accepted.components.contains_key(&new)
            || !project.component_is_board_eligible(new)
            || project.board.by_component.contains_key(&new)
        {
            continue;
        }
        let (Some(previous), Some(live_part)) = (accepted.components.get(&old), project.components.get(&new)) else {
            continue;
        };
        // A native Part's missing package is explicit intent, not a lost choice.
        if live_part.part.as_ref().is_some_and(|selection| selection.package.is_none()) {
            continue;
        }
        let current = &live_part.definition;
        let Some(package) = &previous.package else { continue };
        if package.library.is_none()
            || previous.library != current.library
            || previous.definition != current.id
            || previous.revision != current.revision()
            || desired.get(&new).is_some_and(|choice| choice != package)
        {
            continue;
        }
        // A validated accepted mapping covers the historical terminal set, which
        // can differ from the live set even when the pinned symbol tuple agrees.
        let live_terminals: BTreeSet<_> = current.pins().iter().map(|pin| pin.number.as_str()).collect();
        if previous.terminals.iter().map(String::as_str).collect::<BTreeSet<_>>() != live_terminals {
            continue;
        }
        desired.entry(new).or_insert_with(|| package.clone());
        pairs.insert(old, new);
    }
    pairs
}

/// Re-key accepted membership in a disposable baseline. The caller supplies a
/// one-to-one map between disjoint ID sets, including when reversing skipped pairs.
pub(super) fn remap(baseline: &mut Baseline, pairs: &BTreeMap<u64, u64>) {
    if pairs.is_empty() {
        return;
    }
    for (old, new) in pairs {
        if let Some(part) = baseline.components.remove(old) {
            baseline.components.insert(*new, part);
        }
    }
    for net in &mut baseline.nets {
        let mut changed = false;
        for terminal in &mut net.terminals {
            if let Some(&new) = pairs.get(&terminal.component) {
                terminal.component = new;
                changed = true;
            }
        }
        if changed {
            net.terminals.sort_unstable();
        }
    }
    baseline.nets.sort_unstable_by(|left, right| left.terminals.cmp(&right.terminals));
}
