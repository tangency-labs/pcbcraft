//! Accepting design check findings: the Waive Finding dialog, and the waived and stale waiver
//! lists in the DRC card. The engine owns the records; this only edits them through commands.
use crate::{Dialog, PcbApp, board_drc::Action, dialog_target};
use egui::Ui;
use pcbcraft_chrome::{automation, controls, properties, shell};
use pcbcraft_engine::board::{
    drc::{
        Report, Violation,
        waivers::{Measure, REMOVE_WAIVER, Stale, StaleWaiver, WAIVE_FINDING},
    },
    view::BoardTarget,
};
use serde_json::json;
use uuid::Uuid;

/// One finding about to be accepted, as the check listed it.
#[derive(Clone, Debug)]
pub(super) struct Draft {
    /// The view whose DRC card opened the dialog; it hosts the dialog and is checked again.
    pub(super) view: crate::ViewId,
    board: BoardTarget,
    /// The revision the check describes; an edit since then is refused by the engine.
    revision: u64,
    finding: Violation,
    /// A stale waiver about the same objects, removed in the same step.
    replaces: Option<Uuid>,
    reason: String,
    focused: bool,
    error: Option<String>,
}

impl Draft {
    /// Start from a finding listed in the card of `view`. A stale waiver for the same kind,
    /// objects and layer is replaced, and its reason is offered again.
    pub(super) fn new(view: crate::ViewId, board: BoardTarget, revision: u64, finding: &Violation, report: &Report) -> Self {
        let mut items = finding.items.clone();
        items.sort();
        let layer = |measure: Option<Measure>| measure.and_then(|measure| measure.layer);
        let earlier = report
            .stale_waivers
            .iter()
            .map(|stale| &stale.waiver)
            .find(|waiver| waiver.kind == finding.kind && waiver.items == items && layer(waiver.measure) == layer(finding.measure));
        Self {
            view,
            board,
            revision,
            finding: finding.clone(),
            replaces: earlier.map(|waiver| waiver.id),
            reason: earlier.map_or_else(String::new, |waiver| waiver.reason.clone()),
            focused: false,
            error: None,
        }
    }
}

/// Why a waiver does not apply, as the card shows it.
fn stale_label(stale: Stale) -> &'static str {
    match stale {
        Stale::Worse => "worse than accepted",
        Stale::LimitChanged => "limit changed",
        Stale::Moved => "moved",
        Stale::NetsChanged => "jumper nets changed",
        Stale::ObjectMissing => "object removed",
        Stale::Resolved => "no longer found",
        Stale::NotChecked => "not checked",
    }
}

/// List the waived findings and the stale waivers of a report. A click selects a row, and shows
/// a waived finding's objects; the selected row offers Remove waiver. Rows publish
/// `board_drc:{view}:waived:{waiver}` and `board_drc:{view}:stale_waiver:{waiver}`, the button
/// `board_drc:{view}:remove_waiver`; all are disabled when the result is out of date. Returns the
/// action, whether a row was clicked, and the Remove waiver button's bounds while it is revealed.
pub(super) fn lists(
    ui: &mut Ui,
    report: &Report,
    board: BoardTarget,
    current: bool,
    view: u64,
    selected: &mut Option<Uuid>,
    reveal: bool,
) -> (Option<Action>, bool, Option<egui::Rect>) {
    let mut action = None;
    let mut clicked = false;
    let mut revealed = None;
    let remove = |ui: &mut Ui, waiver: Uuid, scroll: bool, action: &mut Option<Action>, revealed: &mut Option<egui::Rect>| {
        let button = controls::named_button(ui, current, "Remove waiver", format!("board_drc:{view}:remove_waiver"));
        if scroll {
            button.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
            *revealed = Some(button.rect);
        }
        if button.clicked() {
            *action = Some(Action::RemoveWaiver { board, waiver });
        }
    };
    if !report.waived.is_empty() {
        properties::section(ui, &format!("Waived ({})", report.waived.len()));
        for waived in &report.waived {
            let text = format!("{} · {}\n{}", crate::board_drc::label(waived.finding.kind), waived.finding.message, waived.reason);
            let row = ui.add_enabled(current, egui::Button::selectable(*selected == Some(waived.waiver), text));
            automation::publish(ui, &row, format!("board_drc:{view}:waived:{}", waived.waiver));
            if row.clicked() {
                *selected = Some(waived.waiver);
                clicked = true;
                action = Some(Action::FocusItems { at: waived.finding.at, board, items: waived.finding.items.clone() });
            }
            if *selected == Some(waived.waiver) {
                remove(ui, waived.waiver, row.clicked() || reveal, &mut action, &mut revealed);
            }
        }
    }
    if !report.stale_waivers.is_empty() {
        properties::section(ui, &format!("Stale waivers ({})", report.stale_waivers.len()));
        for StaleWaiver { status, waiver } in &report.stale_waivers {
            let text = format!("{} · {}\n{}", crate::board_drc::label(waiver.kind), stale_label(*status), waiver.reason);
            let row = ui.add_enabled(current, egui::Button::selectable(*selected == Some(waiver.id), text));
            automation::publish(ui, &row, format!("board_drc:{view}:stale_waiver:{}", waiver.id));
            if row.clicked() {
                *selected = Some(waiver.id);
                clicked = true;
            }
            if *selected == Some(waiver.id) {
                remove(ui, waiver.id, row.clicked() || reveal, &mut action, &mut revealed);
            }
        }
    }
    (action, clicked, revealed)
}

impl PcbApp {
    /// Ask why the finding is accepted, then waive it and refresh DRC in the view that opened
    /// the dialog, which the caller binds while the dialog draws, preserving live monitoring when
    /// active. The reason is required. Cancel, Escape and a click outside change nothing; a
    /// refusal stays in the dialog.
    pub(super) fn waive_dialog(&mut self, ctx: &egui::Context, mut draft: Box<Draft>) {
        let (mut submit, mut cancel) = (false, false);
        let closing = shell::dialog(ctx, "waive_finding", "Waive Finding", |ui| {
            ui.label(format!("{} · {}", crate::board_drc::label(draft.finding.kind), draft.finding.message));
            let reason = properties::named_text(ui, "Reason", &mut draft.reason, dialog_target!("waive_finding", "reason"));
            if !draft.focused {
                reason.request_focus();
                draft.focused = true;
            }
            let ready = !draft.reason.trim().is_empty();
            submit |= ready && reason.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if draft.replaces.is_some() {
                ui.label(shell::dim("Replaces the stale waiver for the same objects."));
            }
            if let Some(error) = &draft.error {
                ui.label(shell::error(error.as_str()));
            }
            ui.horizontal(|ui| {
                submit |= controls::named_button(ui, ready, "Waive", dialog_target!("waive_finding", "waive")).clicked();
                cancel = controls::named_button(ui, true, "Cancel", dialog_target!("waive_finding", "cancel")).clicked();
            });
        });
        if closing || cancel {
            return;
        }
        if submit {
            let mut params = json!({"board":draft.board.board,"finding":draft.finding,"reason":draft.reason,"expected_revision":draft.revision});
            if let Some(replaced) = draft.replaces {
                params["replaces"] = json!(replaced);
            }
            match self.run_project_command(WAIVE_FINDING, &params, None) {
                None => return self.refresh_drc(),
                Some(error) => draft.error = Some(error.to_string()),
            }
        }
        self.dialog = Dialog::Waive(draft);
    }

    /// Open the dialog for a finding of the active view's current result.
    pub(super) fn open_waive(&mut self, index: usize) {
        if let Some(draft) = self.views.active.board.drc.waive_draft(&self.session, self.views.active.board.target, index, self.views.active.id()) {
            self.dialog = Dialog::Waive(Box::new(draft));
        }
    }

    /// Remove one waiver in one Undo step and refresh DRC, preserving live monitoring when active.
    pub(super) fn remove_waiver(&mut self, board: BoardTarget, waiver: Uuid) {
        let params = json!({"board":board.board,"waiver":waiver,"expected_revision":self.session.revision()});
        if self.run_project_command(REMOVE_WAIVER, &params, None).is_none() {
            self.refresh_drc();
        }
    }
}
