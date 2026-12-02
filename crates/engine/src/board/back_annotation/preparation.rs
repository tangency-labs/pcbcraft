//! Prepare the exact bytes a proposed rename would save without publishing an edit.
use super::*;
use crate::{
    board::work::{Progress, Source},
    persistence::DocumentsEncoder,
};

/// A revision-bound proposal. Native editors advance the encoder on their bounded worker.
pub struct RenameJob {
    source: Source,
    command: &'static str,
    params: Value,
    encoder: Option<DocumentsEncoder>,
    prepared: Option<PreparedRename>,
    error: Option<CommandError>,
    done: bool,
}

/// Only the engine can construct this checked candidate.
pub struct PreparedRename {
    source: Source,
    command: &'static str,
    params: Value,
    candidate: Option<Arc<Project>>,
    report: Value,
}

impl std::fmt::Debug for PreparedRename {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedRename").field("revision", &self.source.revision()).finish_non_exhaustive()
    }
}

impl PreparedRename {
    /// Exact review data bound to the saved candidate and its source snapshot.
    pub fn report(&self) -> &Value {
        &self.report
    }
    /// A preview or unchanged reference never needs a commit grant.
    pub fn is_effectful(&self) -> bool {
        self.command == APPLY_REFERENCE_RENAME && self.candidate.is_some()
    }
}

impl Session {
    /// Capture authority without copying records or encoding documents in the input handler.
    pub fn prepare_reference_rename(&self, command: &str, params: &Value) -> Result<RenameJob, CommandError> {
        let command = match command {
            PREVIEW_REFERENCE_RENAME => PREVIEW_REFERENCE_RENAME,
            APPLY_REFERENCE_RENAME => APPLY_REFERENCE_RENAME,
            _ => return Err(CommandError::Unknown(command.to_owned())),
        };
        self.authorize_command(command)?;
        self.refuse_stale(command, params)?;
        self.validate_project_command(command, params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("No project is open".into()))?;
        let target = snapshot.resolve_board(params["board"].as_str())?;
        let effective = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("Unknown board".into()))?.effective_rules();
        let source = Source {
            fill_authority: snapshot.fill_authority(),
            snapshot,
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
            target,
            effective,
        };
        Ok(RenameJob { source, command, params: params.clone(), encoder: None, prepared: None, error: None, done: false })
    }

    /// Apply the exact preview held by the local form, not a client-supplied assertion. Admission
    /// as a preview confers no edit grant; explicitly validate Apply's scope and parameters.
    pub fn apply_reviewed_reference(&mut self, mut edit: PreparedRename) -> Result<u64, CommandError> {
        self.authorize_command(APPLY_REFERENCE_RENAME)?;
        self.validate_project_command(APPLY_REFERENCE_RENAME, &edit.params)?;
        edit.command = APPLY_REFERENCE_RENAME;
        self.complete_reference_rename(edit).map(|(revision, _)| revision)
    }

    /// Consume a worker result after checking the same session, snapshot, revision and scope.
    pub fn complete_reference_rename(&mut self, edit: PreparedRename) -> Result<(u64, Option<Value>), CommandError> {
        self.authorize_command(edit.command)?;
        if !edit.source.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        if edit.command == PREVIEW_REFERENCE_RENAME {
            return Ok((self.revision(), Some(edit.report)));
        }
        if let Some(candidate) = edit.candidate {
            self.publish_change(candidate, self.revision());
            self.report_committed(edit.command, &edit.params);
        }
        Ok((self.revision(), None))
    }
}

impl RenameJob {
    /// Captured authority for the snapshot queue.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Two phases: construct the candidate, then check its native documents.
    pub fn progress(&self) -> Progress {
        Progress { stage: "Checking reference rename", completed: if self.done { 2 } else { usize::from(self.prepared.is_some()) }, total: 2 }
    }

    /// Advance native save checks in the same record batches as the split-document writer.
    pub fn step(&mut self, budget: usize) -> bool {
        if self.done || budget == 0 {
            return self.done;
        }
        match self.advance(budget) {
            Ok(done) => self.done = done,
            Err(error) => {
                self.error = Some(error);
                self.done = true;
            }
        }
        self.done
    }

    fn advance(&mut self, budget: usize) -> Result<bool, CommandError> {
        if let Some(encoder) = &mut self.encoder {
            return Ok(encoder.step(budget).map_err(CommandError::InvalidParams)?.is_some());
        }
        let project = &self.source.snapshot;
        let (target, part, reference) = reference_proposal(project, &self.params)?;
        let mut changes = Vec::new();
        let mut candidate = None;
        if part.reference() != reference {
            changes.push(json!({"kind":"reference", "part_instance":part.id(), "footprint":self.params["footprint"],
                "before":part.reference(), "after":reference}));
            let mut next = (**project).clone();
            let mut part = part.clone();
            reference.clone_into(&mut part.reference);
            Arc::make_mut(&mut next.components).insert(part.ordinal, part);
            next.named_graph = Arc::default();
            for sheet in Arc::make_mut(&mut next.sheets) {
                sheet.connectivity = Arc::default();
            }
            let next = Project::with_allocation_watermark(Arc::new(next), project.numeric_id_high_water);
            self.encoder = Some(DocumentsEncoder::new(next.clone()));
            candidate = Some(next);
        }
        let report = json!({"revision":self.source.revision(), "back_annotation_preview":{"board":target.board,"changes":changes}});
        self.prepared = Some(PreparedRename { source: self.source.clone(), command: self.command, params: self.params.take(), candidate, report });
        Ok(self.encoder.is_none())
    }

    /// An incomplete, abandoned or failed encoder never yields a publishable candidate.
    pub fn take_result(&mut self) -> Result<Option<PreparedRename>, CommandError> {
        if let Some(error) = self.error.take() {
            self.prepared = None;
            return Err(error);
        }
        Ok(if self.done { self.prepared.take() } else { None })
    }

    pub(super) fn finish(mut self) -> Result<PreparedRename, CommandError> {
        while !self.step(256) {}
        self.take_result()?.ok_or_else(|| CommandError::Unavailable("No prepared reference rename".into()))
    }
}

impl Session {
    pub(crate) fn preview_reference_rename(&self, params: &Value) -> Result<Value, CommandError> {
        Ok(self.prepare_reference_rename(PREVIEW_REFERENCE_RENAME, params)?.finish()?.report)
    }

    pub(crate) fn apply_reference_rename(&mut self, params: &Value) -> Result<(), CommandError> {
        let prepared = self.prepare_reference_rename(APPLY_REFERENCE_RENAME, params)?.finish()?;
        if let Some(candidate) = prepared.candidate {
            self.publish_change(candidate, self.revision());
        }
        Ok(())
    }
}
