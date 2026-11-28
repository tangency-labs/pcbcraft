//! Snapshot authority and progress shared by checker and copper preparation jobs.
use super::view::BoardTarget;
use crate::{Project, Session};
use std::sync::Arc;

/// Runtime authority for a report, independent of display names or persisted net indices.
#[derive(Clone, Debug)]
pub struct Source {
    pub(crate) snapshot: Arc<Project>,
    pub(crate) fill_authority: Arc<()>,
    pub(crate) session: Arc<()>,
    pub(crate) opening: u64,
    pub(crate) revision: u64,
    pub(crate) target: BoardTarget,
    pub(crate) effective: super::rules::Effective,
}

impl Source {
    /// Address of the captured physical board.
    pub fn target(&self) -> BoardTarget {
        self.target
    }
    /// Revision checked, including rule edits and Undo/Redo.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Reject explicit repour/removal even though it leaves authored revision unchanged.
    pub(crate) fn fill_current(&self) -> bool {
        Arc::ptr_eq(&self.fill_authority, &self.snapshot.fill_authority())
    }
    /// Whether this source still belongs to the displayed board in the same project opening.
    /// This allows read-only display of stale data, not use as current results.
    pub fn is_same_open_board(&self, session: &Session, target: Option<BoardTarget>) -> bool {
        Some(self.target) == target
            && Arc::ptr_eq(&self.session, &session.clearance_identity)
            && self.opening == session.history_root_revision()
            && session.project().is_some_and(|p| p.board_view(self.target).is_some())
    }

    /// Reject a different session, project reopening, changed rules or replaced snapshot.
    pub fn is_current(&self, session: &Session) -> bool {
        self.fill_current()
            && self.revision == session.revision()
            && session.snapshot().is_some_and(|p| Arc::ptr_eq(&p, &self.snapshot))
            && self.is_same_open_board(session, Some(self.target))
    }
}

/// Monotonic stage progress. Pair counts are work units, not a wall-clock estimate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub stage: &'static str,
    pub completed: usize,
    pub total: usize,
}

/// Suspend one snapshot work unit without timers, executors or authored-state access.
/// Synchronous and batched hosts explicitly poll the same continuation.
pub(crate) async fn yield_unit() {
    let mut yielded = false;
    std::future::poll_fn(move |_| if std::mem::replace(&mut yielded, true) { std::task::Poll::Ready(()) } else { std::task::Poll::Pending }).await
}
