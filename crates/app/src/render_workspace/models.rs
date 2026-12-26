//! The 3D workspace's Models panel: the board's model states from `pcb.inspect_model_states`.
//! The check runs as an engine job on the shared background queue, never in the frame; the panel
//! shows the latest completed report for the board it was run on, marked stale once the project
//! changes, until the user checks again.
use crate::{
    PcbApp,
    board_drc::jobs::{Queue, Request},
};
use egui::{Context, Id, Rect, Ui};
use pcbcraft_chrome::render_workspace::{self as chrome, ModelCoverage, ModelRow};
use pcbcraft_engine::{
    Session,
    board::{
        drc::CheckSource,
        model_states::{Job, Report, State},
        view::BoardTarget,
    },
};
use serde_json::json;
use std::time::Duration;

/// A finished check's source and report, or why it failed.
type Outcome = Result<(CheckSource, Report), String>;

/// The latest model state check, shared by the 3D views of one window.
#[derive(Default)]
pub(crate) struct Models {
    queue: Queue<Job>,
    /// Identity of the latest submitted check; only its completion is kept.
    next: u64,
    /// The latest progress sample of request `next`. A sample can be unavailable while the
    /// worker holds it, so the card keeps showing this one instead of dropping to idle.
    progress: (usize, usize),
    /// The latest finished check and the source it was computed from, or why it failed.
    result: Option<(BoardTarget, Outcome)>,
}

impl std::fmt::Debug for Models {
    /// Occupancy only; reports are not formatted.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Models").field("queue", &self.queue).field("checked", &self.result.is_some()).finish()
    }
}

impl Models {
    /// What the card shows for `target`: progress while a check of it runs, else its latest
    /// result, else nothing yet.
    fn coverage(&self, target: BoardTarget) -> Option<Coverage<'_>> {
        if self.running(target) {
            let (completed, total) = self.queue.progress_for(self.next).map_or(self.progress, |progress| (progress.completed, progress.total));
            return Some(Coverage::Checking(completed, total));
        }
        match &self.result {
            Some((checked, result)) if *checked == target => Some(match result {
                Ok((source, report)) => Coverage::Checked(source, report),
                Err(message) => Coverage::Failed(message),
            }),
            _ => None,
        }
    }
}

/// [`Models::coverage`] before it is lent to the card.
enum Coverage<'a> {
    Checking(usize, usize),
    Checked(&'a CheckSource, &'a Report),
    Failed(&'a str),
}

impl Models {
    /// Draw the Models panel for `target` in `area` and start a check when its button is
    /// pressed. Returns what the user asked of the panel; the caller owns showing and closing it.
    pub(super) fn panel(
        &mut self,
        session: &Session,
        ui: &Ui,
        id: Id,
        area: Rect,
        collapsed: bool,
        target: BoardTarget,
    ) -> chrome::ModelsPanelResponse {
        let coverage = self.coverage(target);
        let (counts, rows): (Vec<(&str, usize)>, Vec<ModelRow<'_>>) = match &coverage {
            Some(Coverage::Checked(_, report)) => (
                report.counts.iter().map(|(state, count)| (state_name(*state), *count)).collect(),
                report
                    .footprints
                    .iter()
                    .filter(|row| row.state != State::Bound)
                    .map(|row| ModelRow { reference: &row.reference, state: state_name(row.state), reason: row.reason.as_deref() })
                    .collect(),
            ),
            _ => (Vec::new(), Vec::new()),
        };
        let shown = match coverage {
            None => ModelCoverage::Unchecked,
            Some(Coverage::Checking(completed, total)) => ModelCoverage::Checking { completed, total },
            Some(Coverage::Checked(source, _)) => ModelCoverage::Checked { counts: &counts, rows: &rows, stale: !source.is_current(session) },
            Some(Coverage::Failed(message)) => ModelCoverage::Failed(message),
        };
        let response = chrome::models_panel(ui, id, area, collapsed, &shown);
        if response.check {
            self.check(session, target);
            ui.ctx().request_repaint();
        }
        response
    }

    /// Whether a check of `target` is running or queued.
    pub(super) fn running(&self, target: BoardTarget) -> bool {
        self.queue.busy() && self.queue.source().is_some_and(|source| source.target() == target)
    }

    /// Whether opening the panel for `target` should check it: only when no result for it is
    /// kept and no check of it from this project opening is under way. A kept result, even a
    /// stale one, is shown instead; **Check again** refreshes it. A running check survives
    /// edits, but one left from an earlier opening of the project does not stand in.
    pub(super) fn needs_check(&self, session: &Session, target: BoardTarget) -> bool {
        let kept = self.result.as_ref().is_some_and(|(checked, _)| *checked == target);
        let running = self.running(target) && self.queue.source().is_some_and(|source| source.same_opening(session));
        !kept && !running
    }

    /// Stop a running or queued check so its worker slot is released; the kept result stays.
    pub(super) fn cancel(&mut self) {
        self.queue.cancel();
    }

    /// Capture a model state check of `target` and queue it, replacing any check still running.
    /// A refusal is kept as the card's result.
    pub(crate) fn check(&mut self, session: &Session, target: BoardTarget) {
        self.next = self.next.wrapping_add(1);
        self.progress = (0, 0);
        match session.model_states_job(&json!({"board": target.board})) {
            Ok(job) => self.queue.submit(Request { id: self.next, job }),
            Err(error) => {
                self.queue.cancel();
                self.result = Some((target, Err(error.to_string())));
            }
        }
    }
}

impl PcbApp {
    /// Keep the latest check's completion and repaint while one runs. A canceled check keeps
    /// the previous result.
    pub(super) fn poll_render_models(&mut self, ctx: &Context) {
        let models = &mut self.render_models;
        if let Some(completion) = models.queue.poll()
            && completion.id == models.next
        {
            let target = completion.source.target();
            match completion.report {
                Ok(Some(report)) => models.result = Some((target, Ok((completion.source, report)))),
                Ok(None) => {}
                Err(error) => models.result = Some((target, Err(error))),
            }
            ctx.request_repaint();
        }
        if let Some(progress) = models.queue.progress_for(models.next) {
            models.progress = (progress.completed, progress.total);
        }
        if models.queue.busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

/// The contract's name of a state, as the MCP report spells it.
fn state_name(state: State) -> &'static str {
    match state {
        State::NoBody => "no_body",
        State::Unbound => "unbound",
        State::RecordMissing => "record_missing",
        State::GeometryUnavailable => "geometry_unavailable",
        State::HashMismatch => "hash_mismatch",
        State::KernelUnavailable => "kernel_unavailable",
        State::Unreadable => "unreadable",
        State::Bound => "bound",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    /// A check under way still counts after an edit, so **Check models** does not restart it.
    /// Once it completes, the kept result is shown instead of a new check.
    #[test]
    fn a_running_check_survives_edits_and_a_kept_result_needs_none() {
        let mut h = crate::tests::harness();
        crate::tests::resistor_with_board_at_origin(&mut h);
        let app = h.state_mut();
        let symbol = app.session.project().unwrap().symbols()[0].id();
        let params = json!({"symbol":symbol,"definition":"header-1x02-254","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()});
        app.session.apply(pcbcraft_engine::PLACE_FOOTPRINT, &params).unwrap();
        let target = app.session.project().unwrap().board_target().unwrap();
        assert!(app.render_models.needs_check(&app.session, target));

        app.render_models.check(&app.session, target);
        let id = app.render_models.next;
        app.session
            .apply(
                pcbcraft_engine::PLACE_SYMBOL,
                &json!({"definition":"resistor","x_nm":10_000_000,"y_nm":0,"expected_revision":app.session.revision()}),
            )
            .unwrap();
        assert!(!app.render_models.needs_check(&app.session, target), "an edit made the running check restart");
        assert_eq!(app.render_models.next, id);

        let ctx = h.ctx.clone();
        for _ in 0..500 {
            h.state_mut().poll_render_models(&ctx);
            if h.state().render_models.result.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let app = h.state();
        assert!(app.render_models.result.is_some(), "the check did not complete");
        assert!(!app.render_models.needs_check(&app.session, target), "a kept result started another check");
    }
}
