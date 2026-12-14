//! "Waive…" asks why one finding of the electrical rules check is accepted. It opens from the ERC
//! dialog and returns there. The engine finds the circuit behind the finding and keeps the waiver.

use crate::{Dialog, PcbApp, dialog_target, editor_view::ViewInput, no_connect::Inspection};
use pcbcraft_chrome::{controls, properties, shell};
use pcbcraft_engine::erc::{
    Report,
    waivers::{FindingId, WAIVE},
};
use serde_json::json;

/// One finding about to be accepted, as the ERC dialog described it.
#[derive(Debug)]
pub(super) struct Draft {
    /// The sheet view the ERC dialog works for.
    source: ViewInput,
    /// The revision the check describes; the engine refuses the waiver after an edit.
    revision: u64,
    finding: FindingId,
    summary: String,
    reason: String,
    focused: bool,
    error: Option<String>,
}

impl Draft {
    /// Start from a listed finding. When its circuit changed under an earlier waiver, the reason
    /// of that waiver is offered again.
    pub(super) fn new(source: ViewInput, report: &Report, finding: FindingId, summary: String) -> Self {
        let earlier = report.stale_waivers.iter().find(|stale| stale.waiver.finding == finding);
        let reason = earlier.map(|stale| stale.waiver.reason.clone()).unwrap_or_default();
        Self { source, revision: report.revision, finding, summary, reason, focused: false, error: None }
    }
}

impl PcbApp {
    /// Render the form. Waive stores the waiver in one Undo step and runs the check again. Cancel
    /// and closing go back to the ERC dialog without a change; a refusal stays in the form.
    pub(super) fn waive_erc_dialog(&mut self, ctx: &egui::Context, mut draft: Box<Draft>) {
        let (mut submit, mut cancel) = (false, false);
        let closing = shell::dialog_width(ctx, "waive_erc_finding", "Waive Finding", 440.0, |ui| {
            ui.label(draft.summary.as_str());
            let reason = properties::named_text(ui, "Reason", &mut draft.reason, dialog_target!("waive_erc_finding", "reason"));
            if !draft.focused {
                reason.request_focus();
                draft.focused = true;
            }
            let ready = !draft.reason.trim().is_empty();
            submit = ready && reason.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if let Some(error) = &draft.error {
                ui.label(shell::error(error.as_str()));
            }
            ui.horizontal(|ui| {
                submit |= controls::named_button(ui, ready, "Waive", dialog_target!("waive_erc_finding", "waive")).clicked();
                cancel = controls::named_button(ui, true, "Cancel", dialog_target!("waive_erc_finding", "cancel")).clicked();
            });
        });
        if closing || cancel {
            self.dialog = Dialog::NoConnects(Box::new(Inspection::new(draft.source)));
            return;
        }
        if submit {
            let params = json!({"finding":draft.finding,"reason":draft.reason,"expected_revision":draft.revision});
            match self.run_project_command(WAIVE, &params, None) {
                None => {
                    self.run_erc_from(draft.source);
                    return;
                }
                Some(error) => {
                    self.message = None;
                    draft.error = Some(error.to_string());
                }
            }
        }
        self.dialog = Dialog::WaiveErc(draft);
    }
}
