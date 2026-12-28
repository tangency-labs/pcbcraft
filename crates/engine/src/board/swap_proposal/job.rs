//! Capture swap reads without resolving connectivity or constructing copper on the editor thread.
use super::{BoardView, FillObservation, PROPOSE_SWAPS};
use crate::{
    CommandError, Session,
    board::work::{Progress, Source},
};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Use exactly the fill observed at dispatch, even if a pending pour completes during the read.
pub(super) struct Inputs {
    pub(super) fill: Option<FillObservation>,
    pub(super) cancel: Arc<AtomicBool>,
}

impl Inputs {
    /// Observe only the cache slot, never starting or waiting for a fill.
    pub(super) fn capture(view: BoardView<'_>) -> (Arc<()>, Self) {
        let (authority, fill) = if view.zones().is_empty() {
            (view.project().fill_authority(), None)
        } else {
            let (authority, observation) = view.observe_zone_fill();
            (authority, Some(observation))
        };
        (authority, Self { fill, cancel: Arc::new(AtomicBool::new(false)) })
    }

    /// Stop at phase boundaries and inside contact walks. A canceled job publishes no result.
    pub(super) fn checkpoint(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) { Err("Swap proposal canceled".into()) } else { Ok(()) }
    }
}

/// One read-only snapshot job. Hosts must run it off the editor thread and recheck
/// [`Source::is_current`] before returning the report to the requesting peer.
pub struct Job {
    source: Source,
    params: Value,
    inputs: Inputs,
    result: Option<Result<Value, CommandError>>,
}

impl Session {
    /// Check policy and bounded request parameters, then retain only snapshot handles, fill
    /// evidence and the validated parameters. Even footprint lookup is left to the worker.
    pub fn swap_proposal_job(&self, params: &Value) -> Result<Job, CommandError> {
        self.authorize_command(PROPOSE_SWAPS)?;
        self.refuse_stale(PROPOSE_SWAPS, params)?;
        self.validate_project_command(PROPOSE_SWAPS, params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("No project is open.".into()))?;
        let target = snapshot.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = snapshot.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let (fill_authority, inputs) = Inputs::capture(view);
        let fill_slot_stamp = match &inputs.fill {
            Some(FillObservation::Ready { stamp, .. } | FillObservation::Failed { stamp, .. }) => Some(stamp.clone()),
            _ => None,
        };
        let effective = view.effective_rules();
        Ok(Job {
            source: Source {
                snapshot,
                fill_authority,
                fill_slot_stamp,
                session: self.clearance_identity.clone(),
                opening: self.history_root_revision(),
                revision: self.revision(),
                target,
                effective,
            },
            params: params.clone(),
            inputs,
            result: None,
        })
    }
}

impl Job {
    /// Session, opening, board, revision and fill authority for publication.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// The shared snapshot queue signals this when the peer or source goes away.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.inputs.cancel.clone()
    }

    /// This native worker produces one complete reply, not incremental previews.
    pub fn progress(&self) -> Progress {
        Progress { stage: "Estimating swaps", completed: usize::from(self.result.is_some()), total: 1 }
    }

    /// Run all board-dependent work and assemble the JSON on the worker, not during publication.
    pub fn run(&mut self) {
        if self.inputs.cancel.load(Ordering::Relaxed) || !self.source.fill_current() {
            return;
        }
        // A cold get_or_init on the shared graph would make the next editor reader wait
        // for this worker. Reuse warm graphs but build cold ones in a private slot.
        let mut project = self.source.snapshot.as_ref().clone();
        if project.named_graph.get().is_none() {
            project.named_graph = Arc::default();
        }
        if let Some(view) = project.board_view(self.source.target()) {
            self.result = Some(view.swap_reply(&self.params, self.source.revision(), &self.inputs));
        }
    }

    /// Preserve typed command failures but discard results revoked even after computation.
    pub fn take_result(&mut self) -> Option<Result<Value, CommandError>> {
        let result = self.result.take()?;
        (!self.inputs.cancel.load(Ordering::Relaxed) && self.source.fill_current()).then_some(result)
    }
}
