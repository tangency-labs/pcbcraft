//! Reuse clearance and short findings across edits to one open board.

use super::{DirtyRegion, Findings, Report, clearance_finding};
use crate::{
    CommandError,
    board::{
        clearance::{Authority, ClearanceQuery},
        track::CopperItems,
        view::BoardView,
    },
};
use std::{collections::BTreeSet, sync::Arc};

/// Clearance and physical short findings for one immutable, straight-copper, unpoured board.
/// This does not run the rest of design DRC. The report retains its own capped detail page and
/// exact totals; if the page was truncated, the next update starts from a full copper check.
pub struct CopperCheck {
    query: ClearanceQuery,
    report: Report,
}

impl CopperCheck {
    /// Start from a complete, canonical copper query. Disposable routing and teardrop
    /// projections are refused even when their source authority is current. Boards with zones
    /// must use ordinary design DRC, whose fill may affect findings beyond the edited area.
    pub fn new(query: ClearanceQuery) -> Result<Self, CommandError> {
        let view = supported_view(&query)?;
        let report = finish(&query, view, full(&query, view));
        Ok(Self { query, report })
    }

    /// Advance to a complete capture of the same open board. Recheck both former and current
    /// neighborhoods and their complete contact islands. If the prior page, identities or
    /// nonlocal inputs cannot be reused, perform a full copper check. Refusals leave the
    /// previous result untouched.
    pub fn update(&mut self, query: ClearanceQuery) -> Result<(), CommandError> {
        if !self.authority().same_open_board(query.authority()) || query.authority().revision() < self.authority().revision() {
            return Err(CommandError::InvalidParams("copper check requires the same open board and a nondecreasing revision".into()));
        }
        let view = supported_view(&query)?;
        let found = recheck(self, &query, view).unwrap_or_else(|| full(&query, view));
        self.report = finish(&query, view, found);
        self.query = query;
        Ok(())
    }

    /// Snapshot authority. Consumers must check `is_current` before displaying findings as current.
    pub fn authority(&self) -> &Authority {
        self.query.authority()
    }

    /// Clearance and short findings in the same order and representation as ordinary DRC.
    pub fn report(&self) -> &Report {
        &self.report
    }

    /// Whether `query` can update this check through the incremental reuse path rather than
    /// falling back to a full copper scan.
    #[cfg(test)]
    pub(super) fn can_recheck(&self, query: &ClearanceQuery) -> bool {
        self.authority().same_open_board(query.authority())
            && query.authority().revision() >= self.authority().revision()
            && supported_view(query).ok().is_some_and(|view| recheck(self, query, view).is_some())
    }
}

/// Only canonical linear copper includes every represented object and its connectivity.
/// Zone geometry has separate fill and connectivity authority, not represented by this query.
fn supported_view(query: &ClearanceQuery) -> Result<BoardView<'_>, CommandError> {
    let view = query.complete_view()?;
    view.require_linear_copper().map_err(CommandError::Unavailable)?;
    if !view.zones().is_empty() {
        return Err(CommandError::Unavailable("Boards with zones require a full design check".into()));
    }
    Ok(view)
}

/// Preserve report rules and provenance from the snapshot actually checked.
fn finish(query: &ClearanceQuery, view: BoardView<'_>, found: Findings) -> Report {
    let authority = query.authority();
    let class_rules = authority.class_rules().filter(|context| !context.policies.is_empty()).cloned();
    found.finish(view, authority.rules().clone(), class_rules)
}

/// Evaluate all clearance pairs and short islands with the ordinary DRC predicates.
fn full(query: &ClearanceQuery, view: BoardView<'_>) -> Findings {
    let geometry = query.geometry();
    let authority = query.authority();
    let mut found = Findings::default();
    for decision in geometry.clearance_pairs(authority.rules().values.clearance_nm, authority.class_rules()) {
        if let Some(finding) = clearance_finding(query.objects(), decision) {
            found.push(finding);
        }
    }
    collect_shorts(query, view, &geometry.members, &mut found);
    found
}

/// Sheet connectivity caches are cleared on every project edit whenever named anchors exist.
/// Compare authored sheet collections by pointer identity so cache invalidation never defeats reuse.
fn same_sheets(before: &Arc<Vec<crate::sheets::SchematicSheet>>, after: &Arc<Vec<crate::sheets::SchematicSheet>>) -> bool {
    Arc::ptr_eq(before, after)
        || (before.len() == after.len()
            && before.iter().zip(after.iter()).all(|(old, new)| {
                let crate::sheets::SchematicSheet {
                    sheet_id: old_id,
                    sheet_name: old_name,
                    occurrence_id: old_occurrence,
                    symbols: old_symbols,
                    wires: old_wires,
                    junctions: old_junctions,
                    labels: old_labels,
                    net_labels: old_net_labels,
                    subsheets: old_subsheets,
                    connectivity: _,
                    generated_legs: old_generated_legs,
                    no_connect_ends: old_no_connect_ends,
                    page: _,
                    parameters: old_parameters,
                    texts: _,
                    graphics: _,
                    buses: old_buses,
                    bus_entries: old_bus_entries,
                } = old;
                let crate::sheets::SchematicSheet {
                    sheet_id: new_id,
                    sheet_name: new_name,
                    occurrence_id: new_occurrence,
                    symbols: new_symbols,
                    wires: new_wires,
                    junctions: new_junctions,
                    labels: new_labels,
                    net_labels: new_net_labels,
                    subsheets: new_subsheets,
                    connectivity: _,
                    generated_legs: new_generated_legs,
                    no_connect_ends: new_no_connect_ends,
                    page: _,
                    parameters: new_parameters,
                    texts: _,
                    graphics: _,
                    buses: new_buses,
                    bus_entries: new_bus_entries,
                } = new;
                old_id == new_id
                    && old_name == new_name
                    && old_occurrence == new_occurrence
                    && Arc::ptr_eq(old_symbols, new_symbols)
                    && Arc::ptr_eq(old_wires, new_wires)
                    && Arc::ptr_eq(old_junctions, new_junctions)
                    && Arc::ptr_eq(old_labels, new_labels)
                    && Arc::ptr_eq(old_net_labels, new_net_labels)
                    && Arc::ptr_eq(old_subsheets, new_subsheets)
                    && Arc::ptr_eq(old_generated_legs, new_generated_legs)
                    && Arc::ptr_eq(old_no_connect_ends, new_no_connect_ends)
                    && Arc::ptr_eq(old_parameters, new_parameters)
                    && Arc::ptr_eq(old_buses, new_buses)
                    && Arc::ptr_eq(old_bus_entries, new_bus_entries)
            }))
}

/// Reuse only across geometry edits with the same source of pad-to-terminal and net identity.
/// Class rules can change for entire islands, and explicit via intent can renumber reported nets.
fn local_inputs(before: &ClearanceQuery, after: &ClearanceQuery, view: BoardView<'_>) -> Option<()> {
    let prior = before.authority().view()?;
    let old = prior.project();
    let new = view.project();
    (before.authority().rules() == after.authority().rules()
        && before.authority().class_rules().is_none()
        && after.authority().class_rules().is_none()
        && old.net_scope() == new.net_scope()
        && same_sheets(&old.sheets, &new.sheets)
        && Arc::ptr_eq(&old.components, &new.components)
        && Arc::ptr_eq(&old.units, &new.units)
        && Arc::ptr_eq(&old.pin_functions, &new.pin_functions)
        && Arc::ptr_eq(&old.net_registry, &new.net_registry)
        && Arc::ptr_eq(&old.net_classes, &new.net_classes)
        && Arc::ptr_eq(&old.parameters, &new.parameters)
        && Arc::ptr_eq(&old.board.local_nets, &new.board.local_nets)
        && old.board.baseline == new.board.baseline
        && old.board.footprints() == new.board.footprints()
        && old.board.definitions == new.board.definitions
        && prior.setup() == view.setup()
        && prior.vias().iter().chain(view.vias()).all(|via| via.net_assignment.is_none()))
    .then_some(())
}

/// Findings use stable names as invalidation keys and snapshot order to format pair labels
/// and place short markers. Reject ambiguous names and any reorder of surviving objects.
fn stable_names(before: &ClearanceQuery, after: &ClearanceQuery) -> bool {
    let old = before.objects();
    let new = after.objects();
    let old_names: BTreeSet<_> = old.iter().map(|object| object.name.as_str()).collect();
    let new_names: BTreeSet<_> = new.iter().map(|object| object.name.as_str()).collect();
    old_names.len() == old.len()
        && new_names.len() == new.len()
        && old
            .iter()
            .map(|object| object.name.as_str())
            .filter(|name| new_names.contains(name))
            .eq(new.iter().map(|object| object.name.as_str()).filter(|name| old_names.contains(name)))
}

/// Expand each neighborhood to full old/new islands. A split or merge can alter a pair's
/// physical or intended-net exemption far from the object that broke or made the contact.
fn include_islands<'a>(query: &'a ClearanceQuery, seeds: &BTreeSet<&str>, affected: &mut BTreeSet<&'a str>) {
    let items = query.objects();
    for island in &query.geometry().members {
        if island.iter().any(|&i| seeds.contains(items[i].name.as_str())) {
            affected.extend(island.iter().map(|&i| items[i].name.as_str()));
        }
    }
}

/// Keep exact prior findings outside the touched islands. Use the prepared index for current
/// affected pairs, evaluating each canonical pair only once even if both endpoints changed.
fn recheck(prior: &CopperCheck, query: &ClearanceQuery, view: BoardView<'_>) -> Option<Findings> {
    if prior.report.total != prior.report.violations.len() || !stable_names(&prior.query, query) {
        return None;
    }
    local_inputs(&prior.query, query, view)?;
    let old = DirtyRegion::between_geometry_edits(query, &prior.query).ok()?;
    let new = DirtyRegion::between_geometry_edits(&prior.query, query).ok()?;
    let seeds: BTreeSet<&str> = old.dirty_names().iter().chain(new.dirty_names()).map(String::as_str).collect();
    let mut affected = seeds.clone();
    include_islands(&prior.query, &seeds, &mut affected);
    include_islands(query, &seeds, &mut affected);
    let mut found = Findings::default();
    for finding in &prior.report.violations {
        if finding.items.iter().all(|name| !affected.contains(name.as_str())) {
            found.push(finding.clone());
        }
    }

    let items = query.objects();
    let geometry = query.geometry();
    let clearance = query.authority().rules().values.clearance_nm;
    for (i, item) in items.iter().enumerate() {
        if !affected.contains(item.name.as_str()) || item.layers.is_empty() {
            continue;
        }
        for j in query.candidates(&item.contour, &item.layers).ok()? {
            if i == j || (j < i && affected.contains(items[j].name.as_str())) {
                continue;
            }
            if let Some(finding) =
                geometry.clearance_decision(i.min(j), i.max(j), clearance, None).and_then(|decision| clearance_finding(items, decision))
            {
                found.push(finding);
            }
        }
    }
    let islands = geometry.members.iter().filter(|island| island.iter().any(|&i| affected.contains(items[i].name.as_str())));
    collect_shorts(query, view, islands, &mut found);
    Some(found)
}

/// Use the same intended-net and terminal projection as ordinary DRC on the selected islands.
fn collect_shorts<'a>(query: &ClearanceQuery, view: BoardView<'_>, islands: impl IntoIterator<Item = &'a Vec<usize>>, found: &mut Findings) {
    let mut islands = islands.into_iter().peekable();
    if islands.peek().is_none() {
        return;
    }
    let geometry = query.geometry();
    let copper = CopperItems { lands: &geometry.lands, tracks: view.tracks(), vias: view.vias(), arcs: &[] };
    let intent = view.project().board_intent_memberships();
    view.collect_shorts(copper, islands, &intent, |i| (geometry.items[i].name.clone(), geometry.items[i].at), found);
}

#[cfg(test)]
mod tests;
