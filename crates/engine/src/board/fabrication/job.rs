//! A cooperatively polled fabrication writer over one immutable project snapshot.
use super::{Build, Captured, CommandError, EXPORT_FABRICATION, Selection, Session, Value, output_recipe};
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
        let stem = content.as_ref().map_or(snapshot.name.as_str(), |c| c.file_stem.as_str());
        let zip_name = super::wants_archive(params).then(|| super::archive_name(stem));
        let build_params = serde_json::json!({"variant": params["variant"], "skip_unfitted_paste": params["skip_unfitted_paste"]});
        let writer = Box::pin(async move {
            let view = snapshot.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
            let selection = Selection::output_setup(content.as_ref());
            let build = Build::requested(&snapshot, &build_params)?;
            let captured = Captured::inline(view, selection, build, neutral).await?;
            match zip_name {
                Some(name) => super::archive_reply(name, &captured.into_archive()?, super::MAX_ARCHIVE_REPLY_BYTES),
                None => Ok(captured.report()),
            }
        });
        Ok(FabricationExportJob { source, writer: Some(writer), completed: 0, result: None })
    }
}
