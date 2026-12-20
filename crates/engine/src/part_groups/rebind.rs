//! Snapshot-bound preparation for a live part-group rebind.
use super::REMOVE;
use crate::{CommandError, Project, Session, package_completion::ProjectEditSource};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

/// Only an explicit, non-preview replacement needs dense membership reconstruction.
pub fn is_rebind(command: &str, params: &Value) -> bool {
    command == REMOVE && params.get("rebind").is_some() && params["dry_run"].as_bool() != Some(true)
}

/// Validated request and immutable snapshot; capturing this does not copy any memberships.
pub struct GroupRebindJob {
    source: ProjectEditSource,
    old: Uuid,
    replacement: Uuid,
    params: Value,
}

/// Complete, validated candidate. Only the capturing session may install it.
pub struct PreparedGroupRebind {
    job: GroupRebindJob,
    candidate: Arc<Project>,
    highest: u64,
}

impl GroupRebindJob {
    /// Snapshot authority to check while the worker runs.
    pub fn source(&self) -> &ProjectEditSource {
        &self.source
    }

    /// Drain preparation synchronously for live hosts without a worker dispatcher.
    pub fn finish(self) -> Result<PreparedGroupRebind, CommandError> {
        self.run_cancellable(&AtomicBool::new(false))?.ok_or_else(|| CommandError::Unavailable("Group rebind canceled.".into()))
    }

    /// Rebuild on the worker with one cancellation boundary per group set (at most 256 UUIDs).
    pub fn run_cancellable(self, cancel: &AtomicBool) -> Result<Option<PreparedGroupRebind>, CommandError> {
        let cancelled = || cancel.load(Ordering::Relaxed);
        let before = &self.source.snapshot;
        let Some(candidate) = before.removed_group(self.old, Some(self.replacement), cancelled)? else { return Ok(None) };
        if cancelled() {
            return Ok(None);
        }
        let (candidate, highest) = Session::prepare_change_from_snapshot(
            Some(before),
            self.source.revision(),
            self.source.defer_net_reconciliation,
            self.source.relation_stage,
            candidate,
            Project::reconcile_nets,
            crate::board::relations::Disclosure::require_no_decisions,
        )?;
        let candidate = Project::with_allocation_watermark(Arc::new(candidate), before.numeric_id_high_water);
        Ok((!cancelled()).then_some(PreparedGroupRebind { job: self, candidate, highest }))
    }
}

impl Session {
    /// Validate scope, revision and both catalog IDs without touching the membership index.
    pub fn prepare_group_rebind(&self, params: &Value) -> Result<GroupRebindJob, CommandError> {
        self.authorize_command(REMOVE)?;
        self.refuse_stale(REMOVE, params)?;
        if !is_rebind(REMOVE, params) {
            return Err(CommandError::InvalidParams("Expected an explicit group rebind, not a preview.".into()));
        }
        let removal = self.prepare_class_removal(REMOVE, params)?;
        let replacement = removal.replacement.ok_or_else(|| CommandError::InvalidParams("Expected replacement group.".into()))?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        Ok(GroupRebindJob { source: ProjectEditSource::capture(self, snapshot), old: removal.source, replacement, params: params.clone() })
    }

    /// Recheck the exact source and live scope, then publish one history entry.
    pub fn commit_group_rebind(&mut self, prepared: PreparedGroupRebind) -> Result<u64, CommandError> {
        self.authorize_command(REMOVE)?;
        if !prepared.job.source.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        self.publish_change(prepared.candidate, prepared.highest);
        self.report_committed(REMOVE, &prepared.job.params);
        Ok(self.revision())
    }
}
