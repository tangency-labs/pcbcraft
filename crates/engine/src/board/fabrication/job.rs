//! A cooperatively polled fabrication writer over one immutable project snapshot.
use super::{Archive, CommandError, EXPORT_FABRICATION, OriginSource, Selection, Session, Value, output_recipe, report_value, zip_selection};
use crate::board::work::{Progress, Source};
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};

/// A headless export runs the same continuation to completion. Its only pending points
/// are explicit work boundaries, never I/O or external events.
pub(super) fn finish<F: Future>(writer: F) -> F::Output {
    let mut writer = std::pin::pin!(writer);
    let mut ctx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = writer.as_mut().poll(&mut ctx) {
            return value;
        }
    }
}

type Writer = Pin<Box<dyn Future<Output = Result<Value, CommandError>> + Send>>;

/// Read-only live export. Dropping the job discards its private partial files.
pub struct FabricationExportJob {
    source: Source,
    writer: Option<Writer>,
    completed: usize,
    result: Option<Result<Value, CommandError>>,
}

impl FabricationExportJob {
    /// Authority the host rechecks before it publishes any result.
    pub fn source(&self) -> &Source {
        &self.source
    }
    /// Completed writer units; the exact total is unknown until generation finishes.
    pub fn progress(&self) -> Progress {
        Progress {
            stage: "Writing fabrication outputs",
            completed: self.completed,
            total: self.completed.saturating_add(usize::from(self.writer.is_some())).max(1),
        }
    }
    /// Advance up to `budget` cooperative boundaries on the worker, never on the editor.
    pub fn step(&mut self, budget: usize) -> bool {
        let Some(writer) = &mut self.writer else {
            return true;
        };
        let mut ctx = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            self.completed = self.completed.saturating_add(1);
            if let Poll::Ready(result) = writer.as_mut().poll(&mut ctx) {
                self.result = Some(result);
                self.writer = None;
                return true;
            }
        }
        false
    }
    /// Take the completed report once.
    pub fn take_result(&mut self) -> Option<Result<Value, CommandError>> {
        self.result.take()
    }
}

impl Session {
    /// Capture the addressed snapshot and configuration; no copper or file generation here.
    pub fn prepare_fabrication_export(&self, params: &Value) -> Result<FabricationExportJob, CommandError> {
        self.validate_project_command(EXPORT_FABRICATION, params)?;
        if super::requested_recipe(params)?.is_some() {
            return Err(CommandError::InvalidParams("Deferred fabrication export does not run saved output recipes.".into()));
        }
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let content = params.get("configuration").map(output_recipe::parse).transpose().map_err(CommandError::InvalidParams)?.flatten();
        let configured = content.as_ref().map(|c| c.board.to_string());
        let target = snapshot.resolve_board(params.get("board").and_then(Value::as_str).or(configured.as_deref()))?;
        if content.as_ref().is_some_and(|c| c.board != target.board) {
            return Err(CommandError::InvalidParams("The output configuration belongs to a different board.".into()));
        }
        let view = snapshot.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let source = Source {
            effective: view.effective_rules(),
            fill_authority: snapshot.fill_authority(),
            fill_slot_stamp: None,
            snapshot: snapshot.clone(),
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
            target,
        };
        let neutral = params.get("neutral_net_names").and_then(Value::as_bool) == Some(true);
        let writer = Box::pin(async move {
            let view = snapshot.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
            let fabrication = view
                .write_fabrication(Selection(content.as_ref()), OriginSource::OutputSetup, "", None, neutral)
                .await
                .map_err(CommandError::Unavailable)?;
            if content.as_ref().is_some_and(|c| c.assembly_layers) {
                let bytes = zip_selection(&fabrication.files, true).map_err(CommandError::Unavailable)?;
                Archive::reviewed(bytes).map_err(|error| {
                    CommandError::Unavailable(format!("Manufacturing cannot open this package, so no files were generated: {error}"))
                })?;
            }
            Ok(report_value(fabrication, content.is_some()))
        });
        Ok(FabricationExportJob { source, writer: Some(writer), completed: 0, result: None })
    }
}
