//! Transactional continuation evidence comes from frozen before/after graphs, never saved members.

use super::{
    Anchor, AnchorKind, Appearance, Lineage, MAX_RECORDS, Pair, PairState, Record, Registry, Retirement, Scope, State,
    graph::{Graph, Network},
};
use crate::{CommandError, Project, Terminal, WireEndpoint, board::update::SourceCapture, schematic::Connectivity};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Allocate one net at the current record count. The collision set also reserves pair UUIDs,
/// but those do not consume net-record capacity.
pub(super) fn allocate(net_count: usize, ids: &mut BTreeSet<Uuid>) -> Result<Uuid, CommandError> {
    if net_count >= MAX_RECORDS {
        return Err(CommandError::Unavailable("Net identity registry is full.".into()));
    }
    for _ in 0..4 {
        let id = crate::fresh_id()?;
        if ids.insert(id) {
            return Ok(id);
        }
    }
    Err(CommandError::Unavailable("Could not allocate a distinct net identity.".into()))
}

/// Capture once only when an authored edit actually needs historical lineage/disposition.
fn source_capture(capture: &mut Option<SourceCapture>, before: &Project) -> Result<SourceCapture, CommandError> {
    if let Some(capture) = capture {
        return Ok(capture.clone());
    }
    let saved = crate::phase_timing::timed("source_capture", || crate::board::update::capture_source(before))?;
    *capture = Some(saved.clone());
    Ok(saved)
}

/// Current instance storage follows a first-board scope transfer; lineage keeps its captured owner.
pub(super) fn requalify(records: &mut Registry, scope: Scope) {
    for record in Arc::make_mut(&mut records.records) {
        if !matches!(record.state, State::Active {}) {
            continue;
        }
        record.primary.scope = scope;
        for anchor in &mut record.fallbacks {
            anchor.scope = scope;
        }
    }
}

/// Choose only unique persisted anchor or name evidence, never largest membership or traversal order.
///
/// A sole target continues the net, and so does the branch holding the stored primary. When the
/// primary is lost, the one branch that still carries the net's authored name (its surviving
/// same-name labels, ports or power symbols) continues it, even if a stored fallback terminal went
/// to an unnamed branch: fallbacks are not refreshed when labels join, so a lone fallback can be a
/// pin that left with the deleted label. Otherwise the one branch holding every surviving fallback
/// continues the net, and anything else stays ambiguous.
fn continuation(record: &Record, names: &BTreeSet<String>, targets: &[usize], after: &Graph, relocated: &BTreeMap<Anchor, Anchor>) -> Option<usize> {
    if targets.len() == 1 {
        return targets.first().copied();
    }
    let lookup = |anchor: &Anchor| after.network(anchor).or_else(|| relocated.get(anchor).and_then(|mapped| after.network(mapped)));
    if let Some(index) = lookup(&record.primary).filter(|index| targets.contains(index)) {
        return Some(index);
    }
    let mut named = targets.iter().copied().filter(|index| !after.networks[*index].names.is_disjoint(names));
    if let (Some(index), None) = (named.next(), named.next()) {
        return Some(index);
    }
    let fallbacks: BTreeSet<_> = record.fallbacks.iter().filter_map(lookup).filter(|index| targets.contains(index)).collect();
    if fallbacks.len() == 1 { fallbacks.first().copied() } else { None }
}

/// Report whether a derived network carries an authored name or explicit non-terminal anchor
/// (label or hierarchical port), separating named rails and labelled nets from anonymous
/// pin-only networks. Canonical anchor ordering puts labels and ports before terminals, so
/// inspecting the first anchor is constant-time.
fn is_named_network(network: &Network) -> bool {
    !network.names.is_empty() || network.anchors.first().is_some_and(|anchor| anchor.kind != AnchorKind::Terminal)
}

/// Collect persistent net IDs referenced by schematic directives, differential pairs, unresolved
/// ambiguity choices, authored working-voltage references (on nets or net classes) or board
/// objects in `before`, so an unnamed network carrying such references is never treated as a
/// disposable anonymous network during merge reconciliation.
fn collect_referenced_ids(before: &Project, registry: &Registry, old_scope: Scope) -> BTreeSet<Uuid> {
    let mut ids = BTreeSet::new();
    for directive in before.schematic_directives() {
        ids.extend(directive.targets());
    }
    for pair in registry.pairs.iter() {
        ids.insert(pair.positive);
        ids.insert(pair.negative);
    }
    for record in registry.records.iter() {
        if let State::Ambiguous { branches, .. } = &record.state {
            ids.extend(branches.iter().copied());
        }
        if let Some(net) = record.authored_intent.referenced_net() {
            ids.insert(net);
        }
    }
    for class in &before.net_classes.definitions {
        if let Some(net) = class.authored_intent.referenced_net() {
            ids.insert(net);
        }
    }
    for zone in &before.board.zones {
        ids.insert(zone.net);
    }
    for via in &before.board.vias {
        if let Some(address) = &via.net_assignment
            && address.project == before.id
            && address.scope == old_scope
        {
            ids.insert(address.net);
        }
    }
    for group in before.board.matching_groups.iter() {
        for member in &group.members {
            // Path members address pads, not nets, so only net members name an identity here.
            if let crate::board::matching_groups::Member::Net { net } = member {
                ids.insert(*net);
            }
        }
    }
    ids
}

/// Shared read-only inputs for deciding whether a reconciled network retains an existing source ID.
struct RetainContext<'a> {
    old: &'a Graph,
    targets: &'a [Vec<usize>],
    by_source: &'a BTreeMap<usize, Record>,
    chosen: &'a BTreeMap<Uuid, Option<usize>>,
    before: &'a Project,
    registry: &'a Registry,
    old_scope: Scope,
    referenced_ids: Option<BTreeSet<Uuid>>,
}

impl<'a> RetainContext<'a> {
    /// Choose the surviving source identity for `after_index`, or `None` when the network must
    /// receive a fresh identity.
    ///
    /// A single parent retains its ID whenever `chosen` selects `after_index` as its continuation.
    /// When multiple parents join, an existing named net still retains its ID if it is the sole
    /// named parent, `chosen` selects `after_index` as its continuation, and every other parent is
    /// a wholly absorbed unnamed network (not split into another result) without authored net
    /// intent, class bindings, appearance overrides or external references (schematic directive
    /// targets, pairs, ambiguity branches, working-voltage references, zones, explicit vias or
    /// matching groups). Joins between two named nets, two unnamed nets, any splitting unnamed
    /// parent, or any unnamed net with authored state or external references remain real merges
    /// and receive a fresh ID with lineage to all sources.
    fn source(&mut self, after_index: usize, parents: &[usize]) -> Option<&'a Record> {
        if let &[source] = parents {
            return self.by_source.get(&source).filter(|record| self.chosen.get(&record.id) == Some(&Some(after_index)));
        }
        if parents.len() < 2 {
            return None;
        }
        let mut named_parent = None;
        for &source in parents {
            if is_named_network(&self.old.networks[source]) {
                if named_parent.is_some() {
                    return None;
                }
                named_parent = Some(source);
            }
        }
        let named_source = named_parent?;
        let candidate = self.by_source.get(&named_source).filter(|record| self.chosen.get(&record.id) == Some(&Some(after_index)))?;
        for &source in parents {
            if source == named_source {
                continue;
            }
            if self.targets[source].len() > 1 {
                return None;
            }
            let Some(other) = self.by_source.get(&source) else { continue };
            if !other.class_bindings.is_empty() || !other.authored_intent.is_empty() || other.appearance.is_some() {
                return None;
            }
            let referenced = self.referenced_ids.get_or_insert_with(|| collect_referenced_ids(self.before, self.registry, self.old_scope));
            if referenced.contains(&other.id) {
                return None;
            }
        }
        Some(candidate)
    }
}

/// Keep deterministic unique references without storing any endpoint membership on a record.
fn unique(ids: impl IntoIterator<Item = Uuid>) -> Vec<Uuid> {
    ids.into_iter().collect::<BTreeSet<_>>().into_iter().collect()
}

/// Choose the drawing appearance a rebuilt successor inherits from its contributing sources.
///
/// Appearance is net-owned presentation intent, so a successor keeps the effective override of
/// any source it merges or splits from, even after that source retires: `wire_appearances` reads
/// only active records, and leaving a fresh successor unset would silently drop the override.
/// A single source override is inherited unchanged. Conflicting overrides resolve to the source
/// with the lowest UUID, matching the UUID-sorted registry and `unique()` ordering so the result
/// never depends on graph traversal or authoring order. Sources without an override contribute
/// nothing, leaving an unstyled net unstyled. Retired records are not consulted for their state
/// and always keep their own saved appearance as historical evidence.
fn inherited_appearance(parents: &[usize], by_source: &BTreeMap<usize, Record>) -> Option<Appearance> {
    parents
        .iter()
        .filter_map(|source| by_source.get(source))
        .filter(|record| record.appearance.is_some())
        .min_by_key(|record| record.id)
        .and_then(|record| record.appearance)
}

/// Preserve source-qualified identity evidence even when first-board creation changes live scope.
fn source_anchor(anchor: &Anchor, scope: Scope) -> Anchor {
    Anchor { scope, ..anchor.clone() }
}

/// Persist the exact numbers previously shown by a legacy graph before an edit can remove
/// its naming anchors. Current explicit records keep their IDs, primary choices and bindings.
fn adopt_numbers(registry: &mut Registry, graph: &Graph, plan: &super::numbering::Plan) -> Result<(), CommandError> {
    let mut ids = registry.reserved_ids();
    let mut last = plan.records.values().copied().chain(plan.networks.iter().flatten().copied()).max().unwrap_or(0);
    let records = Arc::make_mut(&mut registry.records);
    for record in records.iter_mut() {
        if record.generated_number.is_none() {
            record.generated_number =
                Some(match plan.records.get(&record.id).copied().or_else(|| graph.network(&record.primary).and_then(|index| plan.networks[index])) {
                    Some(number) => number,
                    None => super::numbering::allocate(&mut last).map_err(CommandError::InvalidParams)?,
                });
        }
    }
    let existing: BTreeSet<_> =
        records.iter().filter(|record| matches!(record.state, State::Active {})).filter_map(|record| graph.network(&record.primary)).collect();
    for (index, network) in graph.networks.iter().enumerate().filter(|(_, network)| network.meaningful()) {
        if !existing.contains(&index) {
            let mut record = network.record(allocate(records.len(), &mut ids)?, None).map_err(CommandError::InvalidParams)?;
            record.generated_number = plan.networks[index];
            records.push(record);
        }
    }
    records.sort_by_key(|record| record.id);
    Ok(())
}

/// Compare logical endpoint membership (terminals and ports) without allocating.
fn endpoints_changed(before: &Network, after: &Network) -> bool {
    before.anchors.iter().filter(|a| a.kind != AnchorKind::Label).ne(after.anchors.iter().filter(|a| a.kind != AnchorKind::Label))
}

/// Explain why a topology change invalidated one pair member, or return `None` when its
/// active identity and endpoint membership survived intact.
fn member_invalidation_reason(
    member: Uuid,
    result: &BTreeMap<Uuid, Record>,
    old: &Graph,
    after: &Graph,
    old_index_by_id: &BTreeMap<Uuid, usize>,
    after_index_by_id: &BTreeMap<Uuid, usize>,
    targets: &[Vec<usize>],
) -> Option<&'static str> {
    match result.get(&member).map(|record| &record.state) {
        Some(State::Active {}) => {
            if let (Some(&old_index), Some(&after_index)) = (old_index_by_id.get(&member), after_index_by_id.get(&member)) {
                if targets[old_index].len() > 1 {
                    return Some("Member net split; review endpoints.");
                }
                if endpoints_changed(&old.networks[old_index], &after.networks[after_index]) {
                    return Some("Member net endpoints changed; review endpoints.");
                }
            }
            None
        }
        Some(State::Retired { reason: Retirement::Removed, .. }) => Some("Member net retired; review endpoints."),
        Some(State::Retired { reason: Retirement::Merged, .. }) => Some("Member net merged; review endpoints."),
        Some(State::Retired { reason: Retirement::Resolution, .. }) => Some("Member net resolved to another net; review endpoints."),
        Some(State::Ambiguous { .. }) => Some("Member net split ambiguously; review endpoints."),
        None => Some("Member net is no longer active; review endpoints."),
    }
}

/// Keep original pair and member UUIDs across topology changes, surfacing `NeedsReview`
/// whenever a member ceases to be active or its endpoint membership changes.
fn reconcile_pairs(
    pairs: Arc<Vec<Arc<Pair>>>,
    result: &BTreeMap<Uuid, Record>,
    by_source: &BTreeMap<usize, Record>,
    assigned: &[Option<Uuid>],
    old: &Graph,
    after: &Graph,
    targets: &[Vec<usize>],
) -> Arc<Vec<Arc<Pair>>> {
    if pairs.is_empty() {
        return pairs;
    }
    let old_index_by_id: BTreeMap<_, _> = by_source.iter().map(|(&index, record)| (record.id, index)).collect();
    let after_index_by_id: BTreeMap<_, _> = assigned.iter().enumerate().filter_map(|(index, id)| id.map(|id| (id, index))).collect();
    let mut changed = false;
    let updated: Vec<Arc<Pair>> = pairs
        .iter()
        .map(|pair| {
            let reason = member_invalidation_reason(pair.positive, result, old, after, &old_index_by_id, &after_index_by_id, targets)
                .or_else(|| member_invalidation_reason(pair.negative, result, old, after, &old_index_by_id, &after_index_by_id, targets));
            if let Some(reason) = reason {
                let next_state = PairState::NeedsReview { reason: reason.into() };
                if pair.state != next_state {
                    changed = true;
                    return Arc::new(Pair { state: next_state, ..(**pair).clone() });
                }
            }
            pair.clone()
        })
        .collect();
    if changed { Arc::new(updated) } else { pairs }
}

impl Project {
    /// Validate a unit transfer's exact electrical continuation, including connected appearances
    /// of shared pins. Unlike an ordinary wire edit, a transfer may replace every anchor of a
    /// net; identity follows the verified endpoint correspondence, not the old owner number.
    /// `action` starts a refusal, such as "Package completion".
    pub(crate) fn rekey_nets(&mut self, before: &Project, pins: &BTreeMap<Terminal, Terminal>, action: &str) -> Result<(), CommandError> {
        let old = Graph::build(before).map_err(CommandError::InvalidParams)?;
        let new = Graph::build(self).map_err(CommandError::InvalidParams)?;
        let remap = |endpoint| match endpoint {
            WireEndpoint::Terminal(pin) => WireEndpoint::Terminal(pins.get(&pin).copied().unwrap_or(pin)),
            _ => endpoint,
        };
        let changed = || CommandError::InvalidParams(format!("{action} would change connectivity, including shared terminals."));
        if old.endpoints.len() != new.endpoints.len() || old.networks.len() != new.networks.len() {
            return Err(changed());
        }
        let mut forward = BTreeMap::new();
        let mut reverse = BTreeMap::new();
        let mut anchors = BTreeMap::new();
        for (&(sheet, endpoint), source) in &old.endpoints {
            let target = new.endpoints.get(&(sheet, remap(endpoint))).ok_or_else(changed)?;
            let (old_net, new_net) = (old.by_anchor[source], new.by_anchor[target]);
            if forward.insert(old_net, new_net).is_some_and(|previous| previous != new_net)
                || reverse.insert(new_net, old_net).is_some_and(|previous| previous != old_net)
                || anchors.insert(source, target).is_some_and(|previous| previous != target)
            {
                return Err(changed());
            }
        }
        for (source, target) in forward {
            let (source, target) = (&old.networks[source], &new.networks[target]);
            if source.meaningful() != target.meaningful() || source.names != target.names {
                return Err(changed());
            }
        }
        if anchors.iter().all(|(source, target)| *source == *target) {
            return Ok(());
        }
        before.net_registry.validate(before).map_err(CommandError::InvalidParams)?;
        let mut registry = (*before.net_registry).clone();
        let numbered: BTreeSet<_> = registry
            .records
            .iter()
            .filter(|record| matches!(record.state, State::Active {}) && record.generated_number.is_some())
            .filter_map(|record| old.network(&record.primary))
            .collect();
        if old.networks.iter().enumerate().any(|(index, network)| network.meaningful() && !numbered.contains(&index)) {
            return Err(CommandError::InvalidParams(format!("{action} requires persisted net identities and numbers.")));
        }
        for record in Arc::make_mut(&mut registry.records) {
            if matches!(record.state, State::Active {}) {
                record.primary = (*anchors.get(&record.primary).ok_or_else(changed)?).clone();
                let mut seen = BTreeSet::from([record.primary.clone()]);
                for fallback in &mut record.fallbacks {
                    *fallback = (*anchors.get(fallback).ok_or_else(changed)?).clone();
                }
                record.fallbacks.retain(|anchor| seen.insert(anchor.clone()));
            }
        }
        if registry != *self.net_registry {
            self.net_registry = Arc::new(registry);
            self.invalidate_net_presentation();
            self.net_registry.validate(self).map_err(CommandError::InvalidParams)?;
        }
        Ok(())
    }

    /// Reconcile one canonical candidate before history publication. Non-anchor changes keep exact
    /// registry bytes; allocation/validation failure leaves the owning session untouched.
    /// Rebuilt records inherit the union of active source parents' class bindings, deduplicated
    /// by class and origin. Inherited classes must exist in the catalog, and meaningful splits
    /// require every inherited property to be shareable. Missing classes, unsupported split
    /// inheritance or a union above `MAX_BINDINGS` refuse the edit before session publication.
    /// Stored pair and member identities are preserved; active pairs whose member retires,
    /// merges, splits or changes endpoint membership are flagged `NeedsReview`.
    /// An explicit pair edit combined with a topology change is refused rather than discarded.
    /// Newly adopted registries and changed registries on unchanged topology also validate,
    /// even when they contain pairs but no net records. Rebuilt successors carry forward the
    /// effective appearance of their contributing sources; conflicting overrides resolve to the
    /// lowest source UUID (see [`inherited_appearance`]).
    ///
    /// Wholly joining one or more anonymous, unauthored networks (not split across multiple
    /// results, and with no authored name, class bindings, authored intent, appearance override or
    /// external schematic-directive/pair/ambiguity/voltage/board references) into a single named
    /// net whose chosen continuation is the resulting network retains that named net's persistent
    /// ID and retires the absorbed anonymous records as merged into it.
    ///
    /// Stored schematic directives retain their original target net IDs; any declaration targeting
    /// a net that splits or merges during reconciliation is marked `topology_changed = true` in
    /// `schematic_directives` so it requires explicit review even if its primary anchor kept the
    /// UUID.
    ///
    /// Board zones and explicit via assignments on an identity this edit retires with a unique
    /// active successor (a merge or an explicit ambiguity resolution) follow that successor in
    /// the same transaction; ambiguous and removed identities keep their references for review.
    pub(crate) fn reconcile_nets(&mut self, before: Option<&Project>) -> Result<(), CommandError> {
        self.reconcile_nets_with_anchors(before, &BTreeMap::new())
    }

    /// Reconcile nets while following explicit old-to-new anchor relocations (for example a
    /// surviving net label whose occurrence changed when its child sheet merged into its parent).
    pub(crate) fn reconcile_nets_with_anchors(&mut self, before: Option<&Project>, relocated: &BTreeMap<Anchor, Anchor>) -> Result<(), CommandError> {
        crate::phase_timing::timed("registry", || self.reconcile_registry(before, relocated))?;
        if let Some(before) = before.filter(|before| before.same_document(self))
            && !Arc::ptr_eq(&before.net_registry, &self.net_registry)
        {
            crate::phase_timing::timed("follow_retired", || self.follow_retired_nets(&before.net_registry));
        }
        Ok(())
    }

    /// Reconcile the net registry and flag affected `schematic_directives`; see
    /// [`Self::reconcile_nets`] for the contract.
    fn reconcile_registry(&mut self, before: Option<&Project>, relocated: &BTreeMap<Anchor, Anchor>) -> Result<(), CommandError> {
        let Some(before) = before.filter(|before| before.same_document(self)) else {
            return self.net_registry.validate(self).map_err(CommandError::InvalidParams);
        };
        let old_scope = before.net_scope();
        let scope = self.net_scope();
        if old_scope == scope
            && Arc::ptr_eq(&before.sheets, &self.sheets)
            && Arc::ptr_eq(&before.units, &self.units)
            && Arc::ptr_eq(&before.components, &self.components)
            && Arc::ptr_eq(&before.net_registry, &self.net_registry)
        {
            if self.net_registry.records.is_empty() || self.net_registry.has_records_proof(self) {
                return Ok(());
            }
            if before.net_registry.has_records_proof(before) && !Arc::ptr_eq(&before.net_classes, &self.net_classes) {
                return self.net_registry.revalidate_class_bindings(self).map_err(CommandError::InvalidParams);
            }
            return self.net_registry.validate(self).map_err(CommandError::InvalidParams);
        }
        #[cfg(test)]
        crate::annotation::tests::count_work(|work| work.reconcile_graphs += 1);
        let mut old = crate::phase_timing::timed("graph_before", || Graph::build(before)).map_err(CommandError::InvalidParams)?;
        #[cfg(test)]
        crate::annotation::tests::count_work(|work| work.reconcile_graphs += 1);
        // Build the wiring once. Its display names depend on the registry, so they are assigned
        // only when the registry is final. Only wiring built here is trusted for that: with a
        // graph that was cached before this call, the result is rebuilt and validated in full.
        let topology = self.named_graph.get().is_none().then(|| crate::phase_timing::timed("topology", || self.build_net_topology(None)));
        let after = crate::phase_timing::timed("graph_after", || match &topology {
            Some(topology) => Graph::build_over(self, topology),
            None => Graph::build(self),
        })
        .map_err(CommandError::InvalidParams)?;
        let mut registry = crate::phase_timing::timed("registry_clone", || (*before.net_registry).clone());
        if old_scope != scope {
            old.requalify(scope);
            requalify(&mut registry, scope);
        }
        if crate::phase_timing::timed("networks_equal", || old.networks == after.networks) {
            let mut explicit = (*self.net_registry).clone();
            if old_scope != scope {
                requalify(&mut explicit, scope);
            }
            let identity_changed = old_scope != scope || explicit != *before.net_registry;
            if identity_changed {
                let plan = super::numbering::plan(&registry, &old.networks).map_err(CommandError::InvalidParams)?;
                adopt_numbers(&mut explicit, &after, &plan)?;
            }
            if explicit != *self.net_registry {
                self.net_registry = Arc::new(explicit);
            }
            let fresh = topology.is_some();
            if identity_changed {
                self.rename_net_presentation(topology);
            } else {
                self.cache_net_presentation(topology);
            }
            return self.validate_reconciled(fresh.then_some(&after));
        }
        if !Arc::ptr_eq(&self.net_registry.pairs, &registry.pairs) && self.net_registry.pairs != registry.pairs {
            return Err(CommandError::InvalidParams("Differential pair edits cannot accompany net topology changes.".into()));
        }
        crate::phase_timing::timed("validate_before", || before.net_registry.validate_source(before)).map_err(CommandError::InvalidParams)?;
        let plan =
            crate::phase_timing::timed("numbering", || super::numbering::plan(&registry, &old.networks)).map_err(CommandError::InvalidParams)?;
        crate::phase_timing::timed("adopt_numbers", || adopt_numbers(&mut registry, &old, &plan))?;
        let mut by_source = BTreeMap::<usize, Record>::new();
        for record in registry.records.as_slice() {
            if matches!(record.state, State::Active {}) {
                let index = old.network(&record.primary).ok_or_else(|| CommandError::InvalidParams("Missing source net primary.".into()))?;
                by_source.insert(index, record.clone());
            }
        }
        let mut relocated_storage = None;
        let relocated = if old_scope != scope && !relocated.is_empty() {
            relocated_storage.insert(
                relocated
                    .iter()
                    .map(|(old_anchor, new_anchor)| (Anchor { scope, ..old_anchor.clone() }, Anchor { scope, ..new_anchor.clone() }))
                    .collect::<BTreeMap<_, _>>(),
            )
        } else {
            relocated
        };
        let lookup = |anchor: &Anchor| after.network(anchor).or_else(|| relocated.get(anchor).and_then(|mapped| after.network(mapped)));
        let targets: Vec<Vec<usize>> = old
            .networks
            .iter()
            .map(|network| {
                if !network.meaningful() {
                    return Vec::new();
                }
                network.anchors.iter().filter_map(lookup).filter(|i| after.networks[*i].meaningful()).collect::<BTreeSet<_>>().into_iter().collect()
            })
            .collect();
        let mut sources = vec![Vec::new(); after.networks.len()];
        for (index, branches) in targets.iter().enumerate() {
            for branch in branches {
                sources[*branch].push(index);
            }
        }
        let chosen: BTreeMap<_, _> =
            by_source.iter().map(|(index, r)| (r.id, continuation(r, &old.networks[*index].names, &targets[*index], &after, relocated))).collect();
        let mut result: BTreeMap<_, _> = registry.records.iter().map(|r| (r.id, r.clone())).collect();
        let mut ids = registry.reserved_ids();
        let mut assigned = vec![None; after.networks.len()];
        let mut capture = None;
        let mut last_number = registry.records.iter().filter_map(|record| record.generated_number).max().unwrap_or(0);
        let mut retain = RetainContext {
            old: &old,
            targets: &targets,
            by_source: &by_source,
            chosen: &chosen,
            before,
            registry: &registry,
            old_scope,
            referenced_ids: None,
        };
        for (index, network) in after.networks.iter().enumerate().filter(|(_, n)| n.meaningful()) {
            let parents = &sources[index];
            let persistent = parents.iter().any(|source| by_source.contains_key(source));
            let retained = retain.source(index, parents);
            let mut record = if let Some(retained) = retained {
                network.retained_with_anchors(retained, relocated).map_err(CommandError::InvalidParams)?
            } else {
                let mut record = network.record(allocate(result.len(), &mut ids)?, None).map_err(CommandError::InvalidParams)?;
                record.generated_number = Some(super::numbering::allocate(&mut last_number).map_err(CommandError::InvalidParams)?);
                if persistent || parents.len() > 1 {
                    let snapshot = source_capture(&mut capture, before)?;
                    for source in parents {
                        let primary = by_source
                            .get(source)
                            .map(|r| &r.primary)
                            .or_else(|| old.networks[*source].anchors.first())
                            .ok_or_else(|| CommandError::InvalidParams("Source network has no identity anchor.".into()))?;
                        record.lineage.push(Lineage {
                            snapshot: snapshot.clone(),
                            net: by_source.get(source).filter(|r| before.net_registry.record(r.id).is_some()).map(|r| r.id),
                            anchor: source_anchor(primary, old_scope),
                        });
                    }
                }
                record
            };
            let mut inherited = BTreeSet::new();
            for parent in parents {
                if let Some(source) = by_source.get(parent) {
                    for binding in &source.class_bindings {
                        let class =
                            self.net_classes.get(binding.class).ok_or_else(|| CommandError::InvalidParams("Unknown inherited class.".into()))?;
                        if targets[*parent].len() > 1 && class.rules.keys().any(|property| !property.shareable_on_split()) {
                            return Err(CommandError::Unavailable("A class property does not support automatic split inheritance.".into()));
                        }
                        inherited.insert(binding.clone());
                        if inherited.len() > super::classes::MAX_BINDINGS {
                            return Err(CommandError::CapExceeded("Net assignment origin limit exceeded.".into()));
                        }
                    }
                }
            }
            record.class_bindings = inherited.into_iter().collect();
            record.appearance = inherited_appearance(parents, &by_source);
            assigned[index] = Some(record.id);
            result.insert(record.id, record);
        }
        let mut continuations = BTreeMap::<Uuid, Vec<Uuid>>::new();
        for (index, record) in &by_source {
            let branches = unique(targets[*index].iter().filter_map(|i| assigned[*i]));
            continuations.insert(record.id, branches.clone());
            let mut next = record.clone();
            next.primary.scope = old_scope;
            for anchor in &mut next.fallbacks {
                anchor.scope = old_scope;
            }
            next.state = if branches.is_empty() {
                State::Retired { snapshot: source_capture(&mut capture, before)?, reason: Retirement::Removed, successors: Vec::new() }
            } else if let Some(Some(chosen)) = chosen.get(&record.id) {
                if assigned[*chosen] == Some(record.id) {
                    continue;
                }
                let successor = assigned[*chosen].ok_or_else(|| CommandError::InvalidParams("Missing merge result identity.".into()))?;
                State::Retired { snapshot: source_capture(&mut capture, before)?, reason: Retirement::Merged, successors: vec![successor] }
            } else {
                State::Ambiguous { snapshot: source_capture(&mut capture, before)?, branches }
            };
            result.insert(record.id, next);
        }
        // Existing unresolved decisions survive later graph edits with current result references.
        // No surviving candidate means retirement; choosing among survivors remains explicit.
        for record in registry.records.as_slice() {
            if let State::Ambiguous { snapshot, branches } = &record.state {
                let branches = unique(branches.iter().flat_map(|id| continuations.get(id).into_iter().flatten().copied()));
                let mut next = record.clone();
                next.state = if branches.is_empty() {
                    State::Retired { snapshot: source_capture(&mut capture, before)?, reason: Retirement::Removed, successors: Vec::new() }
                } else {
                    State::Ambiguous { snapshot: snapshot.clone(), branches }
                };
                result.insert(record.id, next);
            }
        }
        // A primary anchor may keep the old UUID through a split or merge. Retain the
        // request once, on its original identities, but require explicit review.
        if !self.schematic_directives.is_empty() {
            let changed: BTreeSet<_> = by_source
                .iter()
                .filter_map(|(&index, record)| {
                    let branches = &targets[index];
                    (branches.len() > 1 || branches.iter().any(|&branch| sources[branch].len() > 1)).then_some(record.id)
                })
                .collect();
            let affects = |d: &crate::directives::Directive| !d.topology_changed && d.targets().any(|id| changed.contains(&id));
            if !changed.is_empty() && self.schematic_directives.iter().any(affects) {
                for directive in Arc::make_mut(&mut self.schematic_directives) {
                    if affects(directive) {
                        directive.topology_changed = true;
                    }
                }
            }
        }
        let pairs = reconcile_pairs(registry.pairs, &result, &by_source, &assigned, &old, &after, &targets);
        let next = Registry { records: Arc::new(result.into_values().collect()), pairs };
        if crate::phase_timing::timed("registry_equal", || next == *self.net_registry) {
            if !next.records.is_empty() {
                // Geometry can change while every authored identity survives. Reuse the
                // already constructed graph to prove the new immutable inputs at publication.
                crate::phase_timing::timed("validate_records", || self.net_registry.validate_records_against(self, &after))
                    .map_err(CommandError::InvalidParams)?;
            }
            self.cache_net_presentation(topology);
            return Ok(());
        }
        self.net_registry = Arc::new(next);
        // The first saved net adopts the layout and occurrences, which the graph's anchors
        // refer to, so nothing built before that can be kept.
        let adopts = !self.net_registry.records.is_empty() && (self.layout.is_none() || !self.has_sheet_occurrences());
        let topology = topology.filter(|_| !adopts);
        let fresh = topology.is_some();
        self.rename_net_presentation(topology);
        if self.net_registry.records.is_empty() {
            return Ok(());
        }
        if self.layout.is_none() {
            *self = self.with_board_folders(".").map_err(CommandError::InvalidParams)?;
        }
        if !self.has_sheet_occurrences() {
            *self = self.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
        }
        self.validate_reconciled(fresh.then_some(&after))
    }

    /// Validate the reconciled registry against `after`, the graph of these same sheets, or
    /// against a newly built graph without one.
    fn validate_reconciled(&self, after: Option<&Graph>) -> Result<(), CommandError> {
        crate::phase_timing::timed("validate_after", || match after {
            Some(after) => self.net_registry.validate_with_graph(self, after),
            None => self.net_registry.validate(self),
        })
        .map_err(CommandError::InvalidParams)
    }

    /// Cache `topology`, built from the current sheets, with the display names the current
    /// registry gives it. Without one, the next reader builds the graph if it is missing.
    fn cache_net_presentation(&self, topology: Option<Connectivity>) {
        if let Some(mut graph) = topology {
            crate::phase_timing::timed("display", || super::display::assign(self, &mut graph));
            let _ = self.named_graph.set(graph);
        }
    }

    /// Drop presentation derived from the previous registry, then name `topology` from the
    /// current one so the next reader does not rebuild the wiring.
    fn rename_net_presentation(&mut self, topology: Option<Connectivity>) {
        self.invalidate_net_presentation();
        self.cache_net_presentation(topology);
    }

    /// Number adoption changes presentation without changing electrical topology. Drop both
    /// the project graph and sheet projections so readers cannot keep a provisional name.
    fn invalidate_net_presentation(&mut self) {
        self.named_graph = Arc::default();
        for sheet in Arc::make_mut(&mut self.sheets) {
            sheet.connectivity = Arc::default();
        }
    }
}
