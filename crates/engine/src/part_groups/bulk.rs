//! Atomic complete-set membership preparation for single and bulk assignment.
use super::*;
use crate::{CommandError, Session, package_completion::ProjectEditSource};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// The project-wide instance bound also bounds one membership request.
pub(crate) const MAX_TARGETS: usize = crate::schematic::MAX_SYMBOLS;

/// A complete set of groups for one stable part-instance address.
#[derive(Debug)]
pub(crate) struct Assignment {
    part_instance: String,
    groups: Vec<Uuid>,
}

/// Publish bounded complete-set entries; numeric suffix and UUID equality checks remain semantic.
pub(crate) fn schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_TARGETS,"items":{"type":"object","additionalProperties":false,
        "required":["part_instance","groups"],"properties":{"part_instance":{"type":"string","pattern":"^component-[1-9][0-9]*$","maxLength":29},"groups":crate::net_classes::set_schema()}}})
}

/// Validate only the batch envelope so the command can report all invalid rows together.
pub(crate) fn parse(value: &Value) -> Result<&[Value], CommandError> {
    let values = value.as_array().ok_or_else(|| CommandError::InvalidParams("Expected a group-assignment array.".into()))?;
    if values.is_empty() || values.len() > MAX_TARGETS {
        return Err(CommandError::InvalidParams(format!("Group assignments require 1–{MAX_TARGETS} part instances.")));
    }
    Ok(values)
}

/// Validate one complete row and bound its address before copying it.
fn parse_row(value: &Value) -> Result<Assignment, CommandError> {
    if !value.as_object().is_some_and(|fields| fields.len() == 2 && fields.contains_key("part_instance") && fields.contains_key("groups")) {
        return Err(CommandError::InvalidParams("Expected complete part_instance/groups entries without other fields.".into()));
    }
    let part_instance = value["part_instance"]
        .as_str()
        .filter(|address| part_instance_key(address).is_some())
        .ok_or_else(|| CommandError::InvalidParams("Invalid part-instance address.".into()))?;
    Ok(Assignment { part_instance: part_instance.into(), groups: crate::net_classes::parse_set(&value["groups"])? })
}

/// A preview lists the before and after sets even when that entry is unchanged.
#[derive(Serialize)]
pub(crate) struct AssignmentChange {
    part_instance: String,
    before: Vec<Uuid>,
    after: Vec<Uuid>,
}

/// Validated bulk part-group request and immutable snapshot; capturing this copies no memberships.
pub struct PartGroupBulkJob {
    source: ProjectEditSource,
    params: Value,
    preview: bool,
}

/// Complete, validated bulk part-group candidate or dry-run report.
pub struct PreparedPartGroupBulk {
    job: PartGroupBulkJob,
    candidate: Option<(Arc<Project>, u64)>,
    preview: Option<Value>,
}

impl PartGroupBulkJob {
    /// Snapshot authority to check while the worker runs.
    pub fn source(&self) -> &ProjectEditSource {
        &self.source
    }

    /// Drain preparation synchronously for live hosts without a worker dispatcher.
    pub fn finish(self) -> Result<PreparedPartGroupBulk, CommandError> {
        self.run_cancellable(&AtomicBool::new(false))?.ok_or_else(|| CommandError::Unavailable("Group assignment canceled.".into()))
    }

    /// Validate targets, replace changed membership sets and check snapshot invariants with
    /// cancellation points between rows.
    pub fn run_cancellable(self, cancel: &AtomicBool) -> Result<Option<PreparedPartGroupBulk>, CommandError> {
        let cancelled = || cancel.load(Ordering::Relaxed);
        let before = &self.source.snapshot;
        let Some((candidate, assignments)) = prepare_part_group_assignments_on_snapshot(before, &self.params, self.preview, cancelled)? else {
            return Ok(None);
        };
        if cancelled() {
            return Ok(None);
        }
        if self.preview {
            if let Some(candidate) = candidate {
                Session::prepare_snapshot_change(&self.source, candidate)?;
            }
            let preview = json!({"revision": self.source.revision(), "assignments": assignments});
            return Ok((!cancelled()).then_some(PreparedPartGroupBulk { job: self, candidate: None, preview: Some(preview) }));
        }
        let prepared = match candidate {
            Some(candidate) => {
                let (candidate, highest) = Session::prepare_snapshot_change(&self.source, candidate)?;
                let candidate = Project::with_allocation_watermark(Arc::new(candidate), before.numeric_id_high_water);
                Some((candidate, highest))
            }
            None => None,
        };
        Ok((!cancelled()).then_some(PreparedPartGroupBulk { job: self, candidate: prepared, preview: None }))
    }
}

impl PreparedPartGroupBulk {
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

/// Validate all memberships against one immutable snapshot, checking cancellation between rows
/// so live bulk requests can prepare off the editor thread.
fn prepare_part_group_assignments_on_snapshot(
    original: &Project,
    params: &Value,
    preview: bool,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Option<PreparedAssignments>, CommandError> {
    if cancelled() {
        return Ok(None);
    }
    let bulk = params.get("part_instances").is_some();
    let entries = if bulk {
        if params.get("part_instance").is_some() || params.get("groups").is_some() {
            return Err(CommandError::InvalidParams("Use part_instance and groups, or part_instances, not both.".into()));
        }
        parse(&params["part_instances"])?.iter().map(parse_row).collect::<Vec<_>>()
    } else {
        for required in ["part_instance", "groups"] {
            if params.get(required).is_none() {
                return Err(CommandError::InvalidParams(format!("`part_instances.set_groups` needs `{required}`")));
            }
        }
        vec![Ok(Assignment {
            part_instance: params["part_instance"]
                .as_str()
                .ok_or_else(|| CommandError::InvalidParams("Expected a part-instance ID.".into()))?
                .into(),
            groups: crate::net_classes::parse_set(&params["groups"])?,
        })]
    };
    let mut failures = Vec::new();
    let mut seen = BTreeSet::new();
    let mut changes = Vec::with_capacity(if preview { entries.len() } else { 0 });
    let known_groups: BTreeSet<_> = original.part_groups.groups.iter().map(|group| group.id).collect();
    let mut replacements = BTreeMap::new();
    for (index, entry) in entries.into_iter().enumerate() {
        if cancelled() {
            return Ok(None);
        }
        let resolved = (|| {
            let entry = entry?;
            let key = super::commands::parse_part_instance(&json!(entry.part_instance))?;
            if !original.has_part_instance(key) {
                return Err(CommandError::InvalidParams("Unknown part instance.".into()));
            }
            if entry.groups.iter().any(|group| !known_groups.contains(group)) {
                return Err(CommandError::InvalidParams("Unknown part group.".into()));
            }
            if !seen.insert(key) {
                return Err(CommandError::InvalidParams("Duplicate part-instance assignment target.".into()));
            }
            Ok((key, entry))
        })();
        match resolved {
            Ok((key, entry)) => {
                let groups: BTreeSet<_> = entry.groups.into_iter().collect();
                let changed = !original.groups_of_part_instance(key).eq(groups.iter().copied());
                if preview {
                    changes.push(AssignmentChange {
                        part_instance: entry.part_instance,
                        before: original.groups_of_part_instance(key).collect(),
                        after: groups.iter().copied().collect(),
                    });
                }
                if changed {
                    replacements.insert(key, groups);
                }
            }
            Err(error) if !bulk => return Err(error),
            Err(error) => failures.push(format!("Target {index}: {error}")),
        }
    }
    if !failures.is_empty() {
        return Err(CommandError::InvalidParams(format!("Group assignments refused: {}", failures.join("; "))));
    }
    if replacements.is_empty() {
        return Ok(Some((None, changes)));
    }
    if cancelled() {
        return Ok(None);
    }
    let mut candidate = original.group_candidate()?;
    if !Arc::make_mut(&mut candidate.part_group_memberships).replace_all(replacements, &mut cancelled) {
        return Ok(None);
    }
    Ok(Some((Some(candidate), changes)))
}

impl Session {
    /// Validate scope, revision and outer array envelope without copying the membership index.
    pub fn prepare_part_group_bulk(&self, params: &Value) -> Result<PartGroupBulkJob, CommandError> {
        self.authorize_command(SET_GROUPS_BULK)?;
        self.refuse_stale(SET_GROUPS_BULK, params)?;
        self.validate_project_command(SET_GROUPS_BULK, params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let preview = params["dry_run"].as_bool() == Some(true);
        Ok(PartGroupBulkJob { source: ProjectEditSource::capture(self, snapshot), params: params.clone(), preview })
    }

    /// Recheck live scope and snapshot currency, then return a preview or publish one Undo step.
    pub fn commit_part_group_bulk(&mut self, prepared: PreparedPartGroupBulk) -> Result<Option<Value>, CommandError> {
        self.authorize_command(SET_GROUPS_BULK)?;
        if !prepared.job.source.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        if let Some(preview) = prepared.preview {
            return Ok(Some(preview));
        }
        if let Some((candidate, highest)) = prepared.candidate {
            self.publish_change(candidate, highest);
            self.report_committed(SET_GROUPS_BULK, &prepared.job.params);
        }
        Ok(None)
    }

    /// Validate all memberships before cloning the candidate index. Only changed per-instance
    /// sets are allocated; ordinary edits do not build preview payloads or publish partial work.
    pub(crate) fn prepare_part_group_assignments(
        &self,
        params: &Value,
        preview: bool,
    ) -> Result<(Option<Project>, Vec<AssignmentChange>), CommandError> {
        self.check_revision(params)?;
        let original = self.open_project()?;
        prepare_part_group_assignments_on_snapshot(original, params, preview, || false)?
            .ok_or_else(|| CommandError::Unavailable("Group assignment canceled.".into()))
    }

    /// Validate the same final candidate as publication without changing the session. No-op
    /// requests skip candidate validation entirely.
    pub(crate) fn preview_part_group_assignments(&self, params: &Value) -> Result<Value, CommandError> {
        let (candidate, assignments) = self.prepare_part_group_assignments(params, true)?;
        if let Some(candidate) = candidate {
            self.prepare_change(candidate)?;
        }
        Ok(json!({"revision":self.revision(),"assignments":assignments}))
    }
}
