//! Snapshot-owned preparation for fabrication profile edits. The editor captures pointers and
//! transfers the command payload; its worker can yield between native save-size batches.
use super::{PIN_FABRICATION_PROFILE, SET_FABRICATION_PROFILE};
use crate::{
    CommandError, Project, Session,
    board::{
        relations::RelationStage,
        work::{Progress, Source},
    },
    persistence::DocumentsEncoder,
};
use serde_json::Value;
use std::sync::Arc;

/// A detached edit bound to the project opening and revision that supplied its inputs.
pub struct ProfileJob {
    source: Source,
    command: &'static str,
    params: Value,
    defer_nets: bool,
    relation_stage: RelationStage,
    pending: Option<(Arc<Project>, u64, DocumentsEncoder)>,
    result: Option<Result<PreparedProfile, CommandError>>,
}

/// Only the worker can construct this value, after native-size preflight has succeeded.
pub struct PreparedProfile {
    source: Source,
    command: &'static str,
    params: Value,
    candidate: Option<(Arc<Project>, u64)>,
}

impl PreparedProfile {
    /// Identical content and repeated unpin are not publications.
    pub fn is_effectful(&self) -> bool {
        self.candidate.is_some()
    }
}

impl Session {
    /// Capture authority without cloning the wire document or visiting any copper rows.
    pub fn prepare_profile_edit(&self, id: &str, params: Value) -> Result<ProfileJob, CommandError> {
        let command = match id {
            SET_FABRICATION_PROFILE => SET_FABRICATION_PROFILE,
            PIN_FABRICATION_PROFILE => PIN_FABRICATION_PROFILE,
            _ => return Err(CommandError::Unknown(id.to_owned())),
        };
        self.authorize_command(command)?;
        self.refuse_stale(command, &params)?;
        self.validate_project_state(command, &params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let target = snapshot.resolve_board(params["board"].as_str())?;
        let effective = snapshot.board_view(target).ok_or_else(|| CommandError::Unavailable("board is unavailable".into()))?.effective_rules();
        Ok(ProfileJob {
            source: Source {
                fill_authority: snapshot.fill_authority(),
                fill_slot_stamp: None,
                snapshot,
                session: self.clearance_identity.clone(),
                opening: self.history_root_revision(),
                revision: self.revision(),
                target,
                effective,
            },
            command,
            params,
            defer_nets: self.defer_net_reconciliation,
            relation_stage: self.relation_stage,
            pending: None,
            result: None,
        })
    }

    /// Commit a prepared edit without re-encoding on the caller's thread.
    pub fn commit_profile_edit(&mut self, edit: PreparedProfile) -> Result<u64, CommandError> {
        self.authorize_command(edit.command)?;
        if !edit.source.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        if let Some((candidate, highest)) = edit.candidate {
            self.publish_change(candidate, highest);
            self.report_committed(edit.command, &edit.params);
        }
        Ok(self.revision())
    }
}

impl ProfileJob {
    /// Authority the worker queue must check again before publication.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// The two phases are candidate preparation and metered native encoding.
    pub fn progress(&self) -> Progress {
        Progress {
            stage: "Preparing fabrication profile",
            completed: if self.result.is_some() { 2 } else { usize::from(self.pending.is_some()) },
            total: 2,
        }
    }

    /// Run at most one candidate phase or one encoder batch. Dropping the job is cancellation.
    pub fn step(&mut self, budget: usize) -> bool {
        if self.result.is_none() && budget != 0 {
            match self.advance(budget) {
                Ok(None) => (),
                Ok(Some(edit)) => self.result = Some(Ok(edit)),
                Err(err) => self.result = Some(Err(err)),
            }
        }
        self.result.is_some()
    }

    fn advance(&mut self, budget: usize) -> Result<Option<PreparedProfile>, CommandError> {
        let board = self.command == PIN_FABRICATION_PROFILE;
        let candidate = if let Some((_, _, encoder)) = self.pending.as_mut() {
            if !encoder.step_profile_preflight(budget, board).map_err(CommandError::InvalidParams)? {
                return Ok(None);
            }
            self.pending.take().map(|(candidate, highest, _)| (candidate, highest))
        } else {
            let contract = crate::command(self.command).ok_or_else(|| CommandError::Unknown(self.command.into()))?;
            crate::check_params(contract, &self.params)?;
            if self.params["expected_revision"].as_u64() != Some(self.source.revision()) {
                return Err(CommandError::StaleRevision { current: self.source.revision() });
            }
            let project = &self.source.snapshot;
            let candidate = if board { project.pin_candidate(&self.params)? } else { project.profile_candidate(&self.params)? };
            if let Some(candidate) = candidate {
                let (candidate, highest) = Session::prepare_profile_from_snapshot(
                    Some(project),
                    self.source.revision(),
                    self.defer_nets,
                    self.relation_stage,
                    candidate,
                    Project::reconcile_nets,
                )?;
                let candidate = Project::with_allocation_watermark(Arc::new(candidate), project.numeric_id_high_water);
                self.pending = Some((candidate.clone(), highest, DocumentsEncoder::new(candidate)));
                return Ok(None);
            }
            None
        };
        Ok(Some(PreparedProfile { source: self.source.clone(), command: self.command, params: std::mem::take(&mut self.params), candidate }))
    }

    /// Consume the completed result once.
    pub fn take_result(&mut self) -> Result<Option<PreparedProfile>, CommandError> {
        self.result.take().transpose()
    }

    /// Drain on synchronous hosts only; the interactive host schedules individual batches.
    pub fn finish(mut self) -> Result<PreparedProfile, CommandError> {
        while !self.step(128) {}
        self.take_result()?.ok_or_else(|| CommandError::Unavailable("profile preparation did not complete".into()))
    }
}
