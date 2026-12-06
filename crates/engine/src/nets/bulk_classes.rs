//! Complete-set assignment preparation shared by single-target and bulk commands.
use super::{Anchor, ClassBinding, ClassTarget, SET_CLASSES_BULK, State, graph::Graph, reconcile::allocate};
use crate::{CommandError, Project, Session, net_classes, package_completion::ProjectEditSource};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

/// A request cannot address more networks than the registry can retain.
pub(crate) const MAX_TARGETS: usize = super::MAX_RECORDS;

/// One complete class set for one target.
#[derive(Debug)]
pub(crate) struct Assignment {
    target: ClassTarget,
    classes: Vec<Uuid>,
}

/// Discover bounded entries for the complete-set bulk assignment command.
pub(crate) fn schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_TARGETS,"items":{"type":"object","additionalProperties":false,
        "required":["target","classes"],"properties":{"target":super::class_target_schema(),"classes":net_classes::set_schema()}}})
}

/// Validate only the batch envelope so the command can report all invalid rows together.
pub(crate) fn parse(value: &Value) -> Result<&[Value], CommandError> {
    let values = value.as_array().ok_or_else(|| CommandError::InvalidParams("Expected a class-assignment array.".into()))?;
    if values.is_empty() || values.len() > MAX_TARGETS {
        return Err(CommandError::InvalidParams(format!("Class assignments require 1–{MAX_TARGETS} targets.")));
    }
    Ok(values)
}

/// Read a complete row without copying a terminal that exceeds the anchor's byte limit.
fn parse_row(value: &Value) -> Result<Assignment, CommandError> {
    if !value.as_object().is_some_and(|fields| fields.len() == 2 && fields.contains_key("target") && fields.contains_key("classes")) {
        return Err(CommandError::InvalidParams("Expected complete target/classes entries without other fields.".into()));
    }
    if value["target"]["anchor"]["terminal"].as_str().is_some_and(|terminal| terminal.len() > 256) {
        return Err(CommandError::InvalidParams("Derived anchor terminal exceeds 256 bytes.".into()));
    }
    Ok(Assignment { target: ClassTarget::parse(&value["target"])?, classes: net_classes::parse_set(&value["classes"])? })
}

/// Resolve against one immutable snapshot. Multi-row requests index once; a lone row uses
/// direct lookups and does not allocate a whole-registry or whole-network index.
pub(super) struct TargetLookup<'a> {
    project: &'a Project,
    graph: Option<Graph>,
    records: Option<BTreeMap<Uuid, usize>>,
    networks: Option<NetworkIndex>,
}

/// Cached derived-network properties used only when several targets can reuse them.
struct NetworkIndex {
    active: Vec<Option<usize>>,
    meaningful: Vec<bool>,
}

impl<'a> TargetLookup<'a> {
    /// Build a graph only for derived addresses, and allocate indices only for multi-row lookups.
    pub(super) fn for_targets<'t>(project: &'a Project, targets: impl Iterator<Item = &'t ClassTarget>) -> Result<Self, CommandError> {
        let (count, derived) = targets.fold((0, false), |(count, derived), target| {
            (
                count + 1,
                derived || matches!(target, ClassTarget::Derived { anchor } if anchor.project == project.id && anchor.scope == project.net_scope()),
            )
        });
        let indexed = count > 1;
        let graph = derived.then(|| Graph::build(project).map_err(CommandError::InvalidParams)).transpose()?;
        let records = indexed.then(|| project.net_registry.records.iter().enumerate().map(|(i, record)| (record.id, i)).collect());
        let networks = graph.as_ref().filter(|_| indexed).map(|graph| {
            let meaningful = graph.networks.iter().map(super::graph::Network::meaningful).collect();
            let mut active = vec![None; graph.networks.len()];
            for (slot, record) in project.net_registry.records.iter().enumerate() {
                if matches!(record.state, State::Active {})
                    && let Some(network) = graph.network(&record.primary)
                {
                    active[network].get_or_insert(slot);
                }
            }
            NetworkIndex { active, meaningful }
        });
        Ok(Self { project, graph, records, networks })
    }

    /// Resolve a scoped persistent identity or an attached meaningful network. Return registry
    /// and graph positions; an unregistered derived net has only a graph position.
    pub(super) fn resolve(&self, target: &ClassTarget) -> Result<(Option<usize>, Option<usize>), CommandError> {
        match target {
            ClassTarget::Persistent { project, scope, net } => {
                let foreign = || CommandError::NotFound("Unknown or foreign scoped net identity.".into());
                if *project != self.project.id || *scope != self.project.net_scope() {
                    return Err(foreign());
                }
                let slot = match &self.records {
                    Some(records) => records.get(net).copied(),
                    None => self.project.net_registry.records.iter().position(|record| record.id == *net),
                }
                .ok_or_else(foreign)?;
                Ok((Some(slot), None))
            }
            ClassTarget::Derived { anchor } => self.resolve_derived(anchor),
        }
    }

    /// Resolve only the requested network when a derived target has no shared index.
    fn resolve_derived(&self, anchor: &Anchor) -> Result<(Option<usize>, Option<usize>), CommandError> {
        if anchor.project != self.project.id || anchor.scope != self.project.net_scope() {
            return Err(CommandError::InvalidParams("Foreign derived net owner.".into()));
        }
        let graph = self.graph.as_ref().ok_or_else(|| CommandError::InvalidParams("Missing derived graph.".into()))?;
        let network = graph
            .network(anchor)
            .filter(|&network| self.networks.as_ref().map_or_else(|| graph.networks[network].meaningful(), |index| index.meaningful[network]))
            .ok_or_else(|| CommandError::InvalidParams("Class assignment requires a current meaningful net.".into()))?;
        let slot = match &self.networks {
            Some(index) => index.active[network],
            None => self
                .project
                .net_registry
                .records
                .iter()
                .position(|record| matches!(record.state, State::Active {}) && graph.network(&record.primary) == Some(network)),
        };
        Ok((slot, Some(network)))
    }
}

/// Preview retains complete bindings, including unchanged inherited origins.
#[derive(Serialize)]
pub(crate) struct AssignmentChange {
    #[serde(skip)]
    request_index: usize,
    target: ClassTarget,
    before: Vec<ClassBinding>,
    after: Vec<ClassBinding>,
}

/// Validated bulk net-class request and immutable snapshot; capturing this builds no graph.
pub struct NetClassBulkJob {
    source: ProjectEditSource,
    params: Value,
    preview: bool,
}

/// Complete, validated bulk net-class candidate or dry-run report.
pub struct PreparedNetClassBulk {
    job: NetClassBulkJob,
    candidate: Option<(Arc<Project>, u64)>,
    preview: Option<Value>,
}

impl NetClassBulkJob {
    /// Snapshot authority to check while the worker runs.
    pub fn source(&self) -> &ProjectEditSource {
        &self.source
    }

    /// Drain preparation synchronously for live hosts without a worker dispatcher.
    pub fn finish(self) -> Result<PreparedNetClassBulk, CommandError> {
        self.run_cancellable(&AtomicBool::new(false))?.ok_or_else(|| CommandError::Unavailable("Class assignment canceled.".into()))
    }

    /// Validate targets, rebuild changed bindings and reconcile nets with per-row cancellation.
    pub fn run_cancellable(self, cancel: &AtomicBool) -> Result<Option<PreparedNetClassBulk>, CommandError> {
        let cancelled = || cancel.load(Ordering::Relaxed);
        let before = &self.source.snapshot;
        let Some((candidate, mut assignments)) = prepare_net_class_assignments_on_snapshot(before, &self.params, self.preview, cancelled)? else {
            return Ok(None);
        };
        if cancelled() {
            return Ok(None);
        }
        if self.preview {
            if let Some(candidate) = candidate {
                let (candidate, _) = Session::prepare_snapshot_change(&self.source, candidate)?;
                if cancelled() {
                    return Ok(None);
                }
                let targets = TargetLookup::for_targets(&candidate, assignments.iter().map(|assignment| &assignment.target))?;
                for assignment in &mut assignments {
                    if cancelled() {
                        return Ok(None);
                    }
                    let (slot, _) = targets.resolve(&assignment.target)?;
                    assignment.after = slot.map(|slot| candidate.net_registry.records[slot].class_bindings.clone()).unwrap_or_default();
                }
            }
            let preview = json!({"revision": self.source.revision(), "assignments": assignments});
            return Ok((!cancelled()).then_some(PreparedNetClassBulk { job: self, candidate: None, preview: Some(preview) }));
        }
        let prepared = match candidate {
            Some(candidate) => {
                let (candidate, highest) = Session::prepare_snapshot_change(&self.source, candidate)?;
                let candidate = Project::with_allocation_watermark(Arc::new(candidate), before.numeric_id_high_water);
                Some((candidate, highest))
            }
            None => None,
        };
        Ok((!cancelled()).then_some(PreparedNetClassBulk { job: self, candidate: prepared, preview: None }))
    }
}

impl PreparedNetClassBulk {
    /// Whether committing this result publishes a new snapshot and Undo step.
    pub fn is_effectful(&self) -> bool {
        self.candidate.is_some()
    }

    /// The dry-run preview payload, when this job was prepared with `dry_run: true`.
    pub fn preview(&self) -> Option<&Value> {
        self.preview.as_ref()
    }
}

/// Prepared candidate snapshot (when effectful) and requested preview rows.
type PreparedAssignments = (Option<Project>, Vec<AssignmentChange>);

/// Validate all targets and detect no-ops against one immutable snapshot, checking cancellation
/// between rows so live bulk requests can prepare off the editor thread.
fn prepare_net_class_assignments_on_snapshot(
    original: &Project,
    params: &Value,
    preview: bool,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Option<PreparedAssignments>, CommandError> {
    if cancelled() {
        return Ok(None);
    }
    let bulk = params.get("targets").is_some();
    let single_edit = !bulk && params["dry_run"].as_bool() != Some(true);
    let entries = if bulk {
        if params.get("target").is_some() || params.get("classes").is_some() {
            return Err(CommandError::InvalidParams("Use target and classes, or targets, not both.".into()));
        }
        parse(&params["targets"])?.iter().map(parse_row).collect::<Vec<_>>()
    } else {
        for required in ["target", "classes"] {
            if params.get(required).is_none() {
                return Err(CommandError::InvalidParams(format!("`nets.set_classes` needs `{required}`")));
            }
        }
        vec![Ok(Assignment { target: ClassTarget::parse(&params["target"])?, classes: net_classes::parse_set(&params["classes"])? })]
    };
    if cancelled() {
        return Ok(None);
    }
    let targets = TargetLookup::for_targets(original, entries.iter().filter_map(|row| row.as_ref().ok().map(|entry| &entry.target)))?;
    let known_classes = targets.records.as_ref().map(|_| original.net_classes.definitions.iter().map(|class| class.id).collect::<BTreeSet<_>>());
    let mut prepared = Vec::with_capacity(entries.len());
    let mut failures = Vec::new();
    let mut seen = BTreeSet::new();
    for (index, entry) in entries.into_iter().enumerate() {
        if cancelled() {
            return Ok(None);
        }
        let resolved = (|| {
            let entry = entry?;
            if entry
                .classes
                .iter()
                .any(|class| !known_classes.as_ref().map_or_else(|| original.net_classes.get(*class).is_some(), |known| known.contains(class)))
            {
                return Err(CommandError::NotFound("Unknown net class.".into()));
            }
            let (existing, network) = targets.resolve(&entry.target)?;
            if existing.is_none() && !single_edit {
                return Err(CommandError::NotFound("Class assignment requires a registered net identity.".into()));
            }
            if let Some(slot) = existing {
                let record = &original.net_registry.records[slot];
                if !matches!(record.state, State::Active {}) {
                    return Err(CommandError::InvalidParams("Class assignment requires an active net identity.".into()));
                }
            }
            let key = (existing, if existing.is_some() { None } else { network });
            if !seen.insert(key) {
                return Err(CommandError::InvalidParams("Duplicate assignment target names the same net.".into()));
            }
            Ok((entry, existing, network))
        })();
        match resolved {
            Ok(resolved) => prepared.push(resolved),
            Err(error) if !bulk => return Err(error),
            Err(error) => failures.push(format!("Target {index}: {error}")),
        }
    }
    if !failures.is_empty() {
        return Err(CommandError::InvalidParams(format!("Class assignments refused: {}", failures.join("; "))));
    }
    let mut changes = Vec::with_capacity(if preview { prepared.len() } else { 0 });
    let mut replacements = Vec::new();
    for (index, (entry, existing, network)) in prepared.into_iter().enumerate() {
        if cancelled() {
            return Ok(None);
        }
        let before = existing.map(|slot| original.net_registry.records[slot].class_bindings.as_slice()).unwrap_or_default();
        let wanted: BTreeSet<_> = entry.classes.into_iter().collect();
        let explicit: BTreeSet<_> = before.iter().map(|binding| binding.class).collect();
        if explicit == wanted {
            if preview {
                changes.push(AssignmentChange { request_index: index, target: entry.target, before: before.to_vec(), after: Vec::new() });
            }
        } else {
            replacements.push((index, entry.target, existing, network, wanted, explicit));
        }
    }
    if replacements.is_empty() {
        for change in &mut changes {
            change.after.clone_from(&change.before);
        }
        return Ok(Some((None, changes)));
    }
    if cancelled() {
        return Ok(None);
    }
    let mut registry = (*original.net_registry).clone();
    let mut promotion_ids = None;
    for (index, target, existing, network, wanted, explicit) in replacements {
        if cancelled() {
            return Ok(None);
        }
        let record_index = match existing {
            Some(slot) => slot,
            None => {
                let ClassTarget::Derived { anchor } = &target else {
                    return Err(CommandError::InvalidParams("A derived net needs a current anchor.".into()));
                };
                let graph = targets.graph.as_ref().ok_or_else(|| CommandError::InvalidParams("Missing derived graph.".into()))?;
                let index = network.ok_or_else(|| CommandError::InvalidParams("Missing derived network.".into()))?;
                let ids = promotion_ids.get_or_insert_with(|| registry.reserved_ids());
                let id = allocate(registry.records.len(), ids)?;
                Arc::make_mut(&mut registry.records).push(graph.networks[index].record(id, Some(anchor)).map_err(CommandError::InvalidParams)?);
                registry.records.len() - 1
            }
        };
        let record = &mut Arc::make_mut(&mut registry.records)[record_index];
        let id = record.id;
        let before = if preview { record.class_bindings.clone() } else { Vec::new() };
        record.class_bindings.retain(|binding| wanted.contains(&binding.class));
        record.class_bindings.extend(wanted.difference(&explicit).map(|&class| ClassBinding { class, origin: id }));
        record.class_bindings.sort();
        if preview {
            // The validated candidate supplies final bindings after reconciliation.
            changes.push(AssignmentChange { request_index: index, target, before, after: Vec::new() });
        }
    }
    if cancelled() {
        return Ok(None);
    }
    changes.sort_by_key(|change| change.request_index);
    // Only a single edit can need metadata adoption. Batch and preview targets must
    // already be registered, and a nonempty registry requires sheet occurrences.
    let mut candidate = if single_edit && original.layout.is_none() {
        original.with_board_folders(".").map_err(CommandError::InvalidParams)?
    } else {
        original.clone()
    };
    if single_edit && !candidate.has_sheet_occurrences() {
        candidate = candidate.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
    }
    Arc::make_mut(&mut registry.records).sort_by_key(|record| record.id);
    candidate.net_registry = Arc::new(registry);
    candidate.net_registry.validate(&candidate).map_err(CommandError::InvalidParams)?;
    Ok(Some((Some(candidate), changes)))
}

impl Session {
    /// Validate scope, revision and outer array envelope without building a net graph or cloning
    /// the registry.
    pub fn prepare_net_class_bulk(&self, params: &Value) -> Result<NetClassBulkJob, CommandError> {
        self.authorize_command(SET_CLASSES_BULK)?;
        self.refuse_stale(SET_CLASSES_BULK, params)?;
        self.validate_project_command(SET_CLASSES_BULK, params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let preview = params["dry_run"].as_bool() == Some(true);
        Ok(NetClassBulkJob { source: ProjectEditSource::capture(self, snapshot), params: params.clone(), preview })
    }

    /// Recheck live scope and snapshot currency, then return a preview or publish one Undo step.
    pub fn commit_net_class_bulk(&mut self, prepared: PreparedNetClassBulk) -> Result<Option<Value>, CommandError> {
        self.authorize_command(SET_CLASSES_BULK)?;
        if !prepared.job.source.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        if let Some(preview) = prepared.preview {
            return Ok(Some(preview));
        }
        if let Some((candidate, highest)) = prepared.candidate {
            self.publish_change(candidate, highest);
            self.report_committed(SET_CLASSES_BULK, &prepared.job.params);
        }
        Ok(None)
    }

    /// Validate all targets and detect no-ops before copying the registry. Only previews build
    /// before/after payloads; real edits share graph preparation and identity allocation.
    /// Duplicate aliases of the same network are refused, even if their sets agree.
    pub(crate) fn prepare_net_class_assignments(
        &self,
        params: &Value,
        preview: bool,
    ) -> Result<(Option<Project>, Vec<AssignmentChange>), CommandError> {
        self.check_revision(params)?;
        let original = self.open_project()?;
        prepare_net_class_assignments_on_snapshot(original, params, preview, || false)?
            .ok_or_else(|| CommandError::Unavailable("Class assignment canceled.".into()))
    }

    /// Return per-target bindings after the same final validation as publication, preserving all
    /// session state.
    pub(crate) fn preview_net_class_assignments(&self, params: &Value) -> Result<Value, CommandError> {
        let (candidate, mut assignments) = self.prepare_net_class_assignments(params, true)?;
        if let Some(candidate) = candidate {
            let candidate = self.prepare_change(candidate)?.snapshot;
            let targets = TargetLookup::for_targets(&candidate, assignments.iter().map(|assignment| &assignment.target))?;
            for assignment in &mut assignments {
                let (slot, _) = targets.resolve(&assignment.target)?;
                assignment.after = slot.map(|slot| candidate.net_registry.records[slot].class_bindings.clone()).unwrap_or_default();
            }
        }
        Ok(json!({"revision":self.revision(),"assignments":assignments}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shared resolver allocates registry and network indices only for multiple rows.
    #[test]
    fn single_target_lookup_uses_no_batch_indices() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":false})).unwrap();
        session
            .apply(crate::net_labels::ADD, &json!({"name":"SIGNAL","style":"local","x_nm":0,"y_nm":0,"expected_revision":session.revision()}))
            .unwrap();
        let project = session.project().unwrap();
        let record = &project.net_registry.records[0];
        let persistent = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: record.id };
        let derived = ClassTarget::Derived { anchor: record.primary.clone() };
        let single = TargetLookup::for_targets(project, std::iter::once(&persistent)).unwrap();
        assert!(single.records.is_none() && single.networks.is_none() && single.graph.is_none());
        assert_eq!(single.resolve(&persistent).unwrap(), (Some(0), None));
        let single = TargetLookup::for_targets(project, std::iter::once(&derived)).unwrap();
        assert!(single.records.is_none() && single.networks.is_none() && single.graph.is_some());
        let batch = TargetLookup::for_targets(project, [&persistent, &derived].into_iter()).unwrap();
        let networks = batch.networks.as_ref().unwrap();
        assert_eq!(batch.records.as_ref().unwrap().len(), 1);
        assert_eq!(networks.active.iter().filter(|slot| slot.is_some()).count(), 1);
        assert_eq!(batch.resolve(&derived).unwrap(), single.resolve(&derived).unwrap());
        assert_eq!(batch.resolve(&derived).unwrap().0, Some(0));
    }
}
