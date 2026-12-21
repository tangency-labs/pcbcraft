//! Token-local choices for the changes already reported by the board update planner.

use super::{Baseline, ComponentChange, NetState, Preview, relink};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// One entry per component change, removed net, added net and promoted net, in that order.
/// Entries with the same ID are one indivisible change: selecting just one could
/// leave duplicate connections, missing terminals or an invalid pin mapping.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct ChangeChoice {
    /// Positive, preview-local ID. Meaningful only with the matching plan token.
    pub id: u32,
    /// The component named in the report blocker for this group.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<u64>,
}

/// A dependency partition over the ordered rows of a single immutable preview.
#[derive(Debug)]
pub(super) struct Selection {
    pub choices: Vec<ChangeChoice>,
}

impl Selection {
    /// Group operations only where accepting either end alone could leave an
    /// invalid baseline. Unchanged nets and untouched parts are not operations.
    pub(super) fn new(before: &Baseline, after: &Baseline, changes: &Preview) -> Result<Self, String> {
        let removed_start = changes.components.len();
        let added_start = removed_start + changes.removed_nets.len();
        let count = added_start + changes.added_nets.len() + changes.promoted_nets.len();
        let mut groups = Groups((0..count).collect());
        let mut parts = BTreeMap::new();
        let mut relinked = BTreeSet::new();
        for (row, change) in changes.components.iter().enumerate() {
            let component = change.component();
            if matches!(change, ComponentChange::Relinked { .. }) {
                relinked.insert(component);
            }
            if let Some(other) = parts.insert(component, row) {
                groups.join(row, other);
            }
        }
        let before_nets: BTreeSet<_> = before.nets.iter().flat_map(|net| net.terminals.iter()).collect();
        let after_nets: BTreeSet<_> = after.nets.iter().flat_map(|net| net.terminals.iter()).collect();
        // Compare in live ID space. A display-only replacement still shares one
        // choice across both net rows, but either name works with either owner.
        let added: BTreeMap<_, _> = changes.added_nets.iter().map(|net| (net.terminals.as_slice(), net)).collect();
        let display_only: BTreeSet<_> = changes
            .removed_nets
            .iter()
            .filter(|old| {
                added
                    .get(old.terminals.as_slice())
                    .is_some_and(|new| old.names == new.names && old.origin == new.origin && old.display_name != new.display_name)
            })
            .map(|net| net.terminals.as_slice())
            .collect();
        let mut terminals = BTreeMap::new();
        for (row, net) in changes.removed_nets.iter().chain(&changes.added_nets).enumerate() {
            let row = row + removed_start;
            let rename = display_only.contains(net.terminals.as_slice());
            for key in &net.terminals {
                if let Some(other) = terminals.insert(key, row) {
                    groups.join(row, other);
                }
                if let Some(&part_row) = parts.get(&key.component) {
                    let has_terminal = |baseline: &Baseline| {
                        baseline.components.get(&key.component).is_some_and(|part| part.terminals.binary_search(&key.terminal).is_ok())
                    };
                    let multi_land = |baseline: &Baseline| {
                        baseline
                            .components
                            .get(&key.component)
                            .and_then(|part| part.package.as_ref())
                            .and_then(|package| package.mapping.get(&key.terminal))
                            .is_some_and(|pads| pads.pads().len() > 1)
                    };
                    // A removed singleton may stay with the new package, or an added
                    // one with the old package, if that pin still has multiple lands.
                    let opposite = if row < added_start { after } else { before };
                    if relinked.contains(&key.component) && rename {
                        continue;
                    }
                    if relinked.contains(&key.component)
                        || has_terminal(before) != has_terminal(after)
                        || (net.terminals.len() == 1 && net.names.is_empty() && !multi_land(opposite))
                        || (multi_land(after) && !before_nets.contains(key))
                        || (multi_land(before) && !after_nets.contains(key))
                    {
                        groups.join(row, part_row);
                    }
                }
            }
        }
        let blockers: BTreeMap<_, _> = changes
            .blockers
            .iter()
            .filter_map(|blocker| {
                let component = blocker.component();
                Some((groups.root(*parts.get(&component)?), component))
            })
            .collect();
        let choices = (0..count)
            .map(|row| -> Result<ChangeChoice, String> {
                let root = groups.root(row);
                // Total rows are bounded by twice the maximum baseline net count
                // plus twice the maximum part count, well within u32; refuse otherwise.
                let id = u32::try_from(root)
                    .ok()
                    .and_then(|root| root.checked_add(1))
                    .ok_or_else(|| "board update preview has too many changes to choose between".to_string())?;
                Ok(ChangeChoice { id, blocked_by: blockers.get(&root).copied() })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Self { choices })
    }

    /// Build the accepted subset from the frozen predecessor and proposal. The
    /// physical transaction still has to validate this candidate before commit.
    pub(super) fn baseline(
        &self,
        before: &Baseline,
        after: &Baseline,
        changes: &Preview,
        excluded: &BTreeSet<u32>,
    ) -> Result<Option<Baseline>, String> {
        let ids: BTreeSet<_> = self.choices.iter().map(|choice| choice.id).collect();
        if !excluded.is_subset(&ids) {
            return Err("excluded change IDs must belong to the current board update preview".into());
        }
        let included = |row: usize| self.choices.get(row).is_some_and(|choice| choice.blocked_by.is_none() && !excluded.contains(&choice.id));
        if !(0..self.choices.len()).any(included) {
            return Ok(None);
        }
        if (0..self.choices.len()).all(included) {
            return Ok(Some(after.clone()));
        }
        let mut next = before.clone();
        next.source = after.source.clone();
        for (_, change) in changes.components.iter().enumerate().filter(|(row, _)| included(*row)) {
            let id = change.component();
            if let Some(part) = after.components.get(&id) {
                next.components.insert(id, part.clone());
            } else {
                next.components.remove(&id);
            }
        }
        let removed_start = changes.components.len();
        let added_start = removed_start + changes.removed_nets.len();
        let removed: BTreeSet<&NetState> =
            changes.removed_nets.iter().enumerate().filter(|(row, _)| included(removed_start + row)).map(|(_, net)| net).collect();
        next.nets.retain(|net| !removed.contains(net));
        next.nets.extend(changes.added_nets.iter().enumerate().filter(|(row, _)| included(added_start + row)).map(|(_, net)| net.clone()));
        check_capacity(next.components.len(), crate::MAX_SYMBOLS, next.nets.len(), super::MAX_BASELINE_NETS)?;
        let promotion_start = added_start + changes.added_nets.len();
        let promotions: BTreeMap<_, _> =
            changes.promoted_nets.iter().enumerate().map(|(row, net)| (net.terminals.as_slice(), included(promotion_start + row))).collect();
        // A legacy record whose shown name and origin already match has no review row.
        // Use its exact proposed encoding only when recording names for a selected net.
        // Never upgrade a deferred removal, replacement or promotion this way.
        if promotions.values().any(|&chosen| chosen) || next.nets.iter().any(|net| net.display_name.is_some()) {
            let proposed: BTreeMap<_, _> = after.nets.iter().map(|net| (net.terminals.as_slice(), net)).collect();
            let ordinary: BTreeSet<_> = changes.removed_nets.iter().map(|net| net.terminals.as_slice()).collect();
            for net in &mut next.nets {
                let key = net.terminals.as_slice();
                if promotions.get(key).copied().unwrap_or_else(|| net.display_name.is_none() && !ordinary.contains(key)) {
                    *net = (*proposed.get(key).ok_or("Missing proposed net for board update")?).clone();
                }
            }
        }
        next.nets.sort_by(|left, right| left.terminals.cmp(&right.terminals));
        if next.nets.iter().any(|net| net.display_name.is_some()) && next.nets.iter().any(|net| net.display_name.is_none()) {
            return Err("Choose all legacy net renames and replacements with new nets, or defer those rows together. Resolve blocked changes before upgrading net names.".into());
        }
        let format = super::baseline_format(&next.components, &next.nets);
        if format == super::NET_ORIGIN_FORMAT && next.nets.iter().any(|net| net.needs_origin() && net.origin.is_none()) {
            return Err("Choose all legacy net origin updates and singleton replacements with new singleton nets, or defer those rows together. Resolve any blockers and apply the whole update once to record net origins, then select changes".into());
        }
        // Unnamed legacy nets derive their labels from historical references. A
        // physical change must not rename a retained net as a side effect.
        for net in next.nets.iter().filter(|net| net.display_name.is_none() && net.names.is_empty()) {
            for key in &net.terminals {
                if let (Some(old), Some(part)) = (before.components.get(&key.component), next.components.get_mut(&key.component)) {
                    part.reference.clone_from(&old.reference);
                }
            }
        }
        next.format = format.into();
        // The diff uses live addresses. A skipped link must keep its historical
        // identity even when its component and net records otherwise compare equal.
        let skipped = changes
            .components
            .iter()
            .enumerate()
            .filter_map(|(row, change)| match *change {
                ComponentChange::Relinked { previous_part_instance, component } if !included(row) => Some((component, previous_part_instance)),
                _ => None,
            })
            .collect();
        relink::remap(&mut next, &skipped);
        Ok(Some(next))
    }
}

struct Groups(Vec<usize>);

impl Groups {
    /// Find a representative and shorten its chain for later lookups.
    fn root(&mut self, mut row: usize) -> usize {
        while let Some(&parent) = self.0.get(row).filter(|&&parent| parent != row) {
            let grandparent = self.0.get(parent).copied().unwrap_or(parent);
            if let Some(slot) = self.0.get_mut(row) {
                *slot = grandparent;
            }
            row = grandparent;
        }
        row
    }

    /// Use the first related row as the deterministic preview-local group ID.
    fn join(&mut self, left: usize, right: usize) {
        let left = self.root(left);
        let right = self.root(right);
        if let Some(slot) = self.0.get_mut(left.max(right)) {
            *slot = left.min(right);
        }
    }
}

/// Refuse composed subsets whose kept removals and accepted additions exceed baseline record caps.
fn check_capacity(components: usize, max_components: usize, nets: usize, max_nets: usize) -> Result<(), String> {
    if components > max_components {
        let excess = components - max_components;
        let s = if excess == 1 { "" } else { "s" };
        return Err(format!(
            "Selected changes would keep {components} parts in the board baseline, above the {max_components} limit. Include at least {excess} pending part removal{s} or defer {excess} part addition{s}; resolve any blockers first."
        ));
    }
    if nets > max_nets {
        let excess = nets - max_nets;
        let s = if excess == 1 { "" } else { "s" };
        return Err(format!(
            "Selected changes would keep {nets} nets in the board baseline, above the {max_nets} limit. Include at least {excess} pending net removal{s} or defer {excess} net addition{s}; resolve any blockers first."
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::check_capacity;

    #[test]
    fn capacity_check_enforces_exact_component_and_net_bounds() {
        assert_eq!(check_capacity(crate::MAX_SYMBOLS, crate::MAX_SYMBOLS, super::super::MAX_BASELINE_NETS, super::super::MAX_BASELINE_NETS), Ok(()));
        let part_one = check_capacity(crate::MAX_SYMBOLS + 1, crate::MAX_SYMBOLS, 0, super::super::MAX_BASELINE_NETS).unwrap_err();
        assert!(
            part_one.contains("4097 parts") && part_one.contains("Include at least 1 pending part removal or defer 1 part addition"),
            "{part_one}"
        );
        let part_many = check_capacity(crate::MAX_SYMBOLS + 3, crate::MAX_SYMBOLS, 0, super::super::MAX_BASELINE_NETS).unwrap_err();
        assert!(
            part_many.contains("4099 parts") && part_many.contains("Include at least 3 pending part removals or defer 3 part additions"),
            "{part_many}"
        );
        let net_one = check_capacity(0, crate::MAX_SYMBOLS, super::super::MAX_BASELINE_NETS + 1, super::super::MAX_BASELINE_NETS).unwrap_err();
        assert!(net_one.contains("262145 nets") && net_one.contains("Include at least 1 pending net removal or defer 1 net addition"), "{net_one}");
        let net_many = check_capacity(0, crate::MAX_SYMBOLS, super::super::MAX_BASELINE_NETS + 2, super::super::MAX_BASELINE_NETS).unwrap_err();
        assert!(
            net_many.contains("262146 nets") && net_many.contains("Include at least 2 pending net removals or defer 2 net additions"),
            "{net_many}"
        );
    }
}
