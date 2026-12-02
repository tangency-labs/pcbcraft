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
    copy: Option<CandidateCopy>,
    encoder: Option<DocumentsEncoder>,
    prepared: Option<PreparedRename>,
    error: Option<CommandError>,
    done: bool,
}

/// A private partial copy, never shared with a session or the save encoder.
struct CandidateCopy {
    owner: u64,
    reference: String,
    parts: std::collections::BTreeMap<u64, schematic::PartInstance>,
    sheets: Vec<crate::sheets::SchematicSheet>,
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
    /// Exact response to an effectful Apply: publication advances the revision, pushes one
    /// Undo step, clears Redo and discards the board-update preview. Build it on the worker.
    pub fn apply_reply(&self, inspect: bool) -> Option<Value> {
        if self.command != APPLY_REFERENCE_RENAME {
            return None;
        }
        let project = self.candidate.as_deref()?;
        let revision = self.source.revision() + 1;
        Some(if inspect {
            Session::inspect_snapshot(Some(project), revision, crate::SessionScope::Edit, true, false)
        } else {
            json!({"revision":revision})
        })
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
        Ok(RenameJob { source, command, params: params.clone(), copy: None, encoder: None, prepared: None, error: None, done: false })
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

    /// Count copied records, with one final unit for the native-document check.
    pub fn progress(&self) -> Progress {
        let total = self.source.snapshot.components.len() + self.source.snapshot.sheets.len() + 1;
        let completed = if self.done {
            total
        } else if self.encoder.is_some() {
            total - 1
        } else {
            self.copy.as_ref().map_or(0, |c| c.parts.len() + c.sheets.len())
        };
        Progress { stage: "Checking reference rename", completed, total }
    }

    #[cfg(test)]
    pub(super) fn component_encoding_progress(&self) -> Option<(u64, usize)> {
        self.encoder.as_ref()?.component_encoding_progress()
    }

    /// Yield to the scheduler after each candidate row or native writer unit.
    pub fn step(&mut self, budget: usize) -> bool {
        if self.done || budget == 0 {
            return self.done;
        }
        match self.advance() {
            Ok(done) => self.done = done,
            Err(error) => {
                self.error = Some(error);
                self.done = true;
            }
        }
        self.done
    }

    fn advance(&mut self) -> Result<bool, CommandError> {
        if let Some(encoder) = &mut self.encoder {
            // A single component record can contain 64 dense fields. Return control to the
            // browser's clock and cancellation checks before serializing the next record.
            return Ok(encoder.step(1).map_err(CommandError::InvalidParams)?.is_some());
        }
        let project = &self.source.snapshot;
        if let Some(copy) = &mut self.copy {
            // One part can contain many custom fields. Yield even if the caller's encoder
            // budget would otherwise copy hundreds of such parts in one browser frame.
            use std::ops::Bound::{Excluded, Unbounded};
            let start = copy.parts.last_key_value().map_or(Unbounded, |(&id, _)| Excluded(id));
            if let Some((&id, part)) = project.components.range((start, Unbounded)).next() {
                if id != copy.owner && part.reference() == copy.reference {
                    return Err(CommandError::InvalidParams(format!("another component is already {}", copy.reference)));
                }
                let mut part = part.clone();
                if id == copy.owner {
                    part.reference.clone_from(&copy.reference);
                }
                copy.parts.insert(id, part);
                return Ok(false);
            }
            if let Some(sheet) = project.sheets.get(copy.sheets.len()) {
                let mut sheet = sheet.clone();
                sheet.connectivity = Arc::default();
                copy.sheets.push(sheet);
                return Ok(false);
            }
            // A rename introduces no numeric ID. Preserve the validated source watermark
            // rather than scanning unchanged labels, wires and board objects to rediscover it.
            let next = Arc::new(Project {
                components: Arc::new(std::mem::take(&mut copy.parts)),
                sheets: Arc::new(std::mem::take(&mut copy.sheets)),
                named_graph: Arc::default(),
                ..(**project).clone()
            });
            self.copy = None;
            self.encoder = Some(DocumentsEncoder::new(next.clone()));
            self.prepared.as_mut().expect("copy has a proposal").candidate = Some(next);
            return Ok(false);
        }
        let (target, part, reference) = reference_proposal(project, &self.params)?;
        let mut changes = Vec::new();
        if part.reference() != reference {
            changes.push(json!({"kind":"reference", "part_instance":part.id(), "footprint":self.params["footprint"],
                "before":part.reference(), "after":reference}));
            self.copy = Some(CandidateCopy { owner: part.ordinal, reference: reference.to_owned(), parts: Default::default(), sheets: Vec::new() });
        }
        let report = json!({"revision":self.source.revision(), "back_annotation_preview":{"board":target.board,"changes":changes}});
        self.prepared =
            Some(PreparedRename { source: self.source.clone(), command: self.command, params: self.params.take(), candidate: None, report });
        Ok(self.copy.is_none())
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
