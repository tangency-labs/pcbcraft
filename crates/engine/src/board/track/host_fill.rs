//! Zone fills that a planner needs in the middle of its work, calculated by the host.
//!
//! The browser runs a planner in short steps on the page's own thread, where one zone fill would
//! freeze the page. There the planner asks for the fill and waits, the host has an isolated worker
//! calculate it, and planning continues with the answer. Everywhere else the planner calculates it
//! itself.
use crate::{Project, board::fill::Fill, board::work::yield_unit};
use std::sync::{Arc, Mutex, PoisonError};

/// Why a board has no fill, or the fill.
type Filled = Result<Arc<Fill>, String>;

#[derive(Default)]
struct State {
    /// Whether the host answers requests. A planner that asks nobody would wait forever.
    hosted: bool,
    wanted: Option<Arc<Project>>,
    /// The host's answer; `Some(None)` when it cannot have the fill calculated elsewhere.
    answer: Option<Option<Filled>>,
}

/// The one request a planner and its host exchange at a time.
#[derive(Clone, Default)]
pub(super) struct HostFill(Arc<Mutex<State>>);

impl HostFill {
    /// Run `change` on the shared state. No holder can leave it half changed.
    fn with<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        change(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Promise to answer every request from now on.
    pub(super) fn serve(&self) {
        self.with(|state| state.hosted = true);
    }

    /// The board a planner waits for, once per request.
    pub(super) fn take_wanted(&self) -> Option<Arc<Project>> {
        self.with(|state| state.wanted.take())
    }

    /// Answer the request. `None` lets the planner calculate the fill itself.
    pub(super) fn answer(&self, fill: Option<Filled>) {
        self.with(|state| state.answer = Some(fill));
    }

    /// The host's fill of `project`, waiting for it one yield at a time. `None` when the planner
    /// has to calculate it.
    pub(super) async fn request(&self, project: &Arc<Project>) -> Option<Filled> {
        let hosted = self.with(|state| {
            state.answer = None;
            state.wanted = state.hosted.then(|| project.clone());
            state.hosted
        });
        if !hosted {
            return None;
        }
        loop {
            yield_unit().await;
            if let Some(answer) = self.with(|state| state.answer.take()) {
                return answer;
            }
        }
    }
}
