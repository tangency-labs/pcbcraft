//! Snapshot authority and progress shared by checker and copper preparation jobs.
use super::view::BoardTarget;
use crate::{Project, Session};
use std::sync::Arc;

/// Runtime authority for a report, independent of display names or persisted net indices.
#[derive(Clone, Debug)]
pub struct Source {
    pub(crate) snapshot: Arc<Project>,
    pub(crate) fill_authority: Arc<()>,
    pub(crate) fill_slot_stamp: Option<super::fill::SlotStamp>,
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
    /// Reject explicit repour/removal and, for a Ready reader, replacement of its exact slot.
    pub(crate) fn fill_current(&self) -> bool {
        self.snapshot.fill_source_current(self.target, &self.fill_authority, self.fill_slot_stamp.as_ref())
    }
    /// Whether `fill` belongs to the exact board, fill authority and slot captured by this source.
    pub fn matches_fill(&self, fill: &super::fill::FillIdentity) -> bool {
        self.target == fill.board
            && std::ptr::eq(Arc::as_ptr(&self.fill_authority), fill.authority.as_ptr())
            && self.fill_slot_stamp.as_ref() == Some(&fill.stamp)
            && self.fill_current()
    }
    /// Session identity survives edits and is independent of snapshot freshness.
    pub(crate) fn belongs_to(&self, session: &Session) -> bool {
        Arc::ptr_eq(&self.session, &session.clearance_identity)
    }
    /// Whether this source was captured from `session`'s current project opening, at any
    /// revision. Edits keep the opening; reopening or replacing the project does not.
    pub fn same_opening(&self, session: &Session) -> bool {
        self.belongs_to(session) && self.opening == session.history_root_revision()
    }
    /// Reject a different session, project opening, authored revision or required fill source.
    pub fn is_current(&self, session: &Session) -> bool {
        self.fill_current()
            && self.belongs_to(session)
            && self.opening == session.history_root_revision()
            && self.revision == session.revision()
            && session.snapshot().is_some_and(|p| Arc::ptr_eq(&p, &self.snapshot))
            && self.snapshot.board_view(self.target).is_some()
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
