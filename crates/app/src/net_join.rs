//! Review of the nets that a placed or moved part would join, before the edit is made.
//! The engine refuses such an edit and lists every join; accepting runs the same command again,
//! at the revision that was reviewed.

use crate::{Dialog, PcbApp, ViewInput};
use pcbcraft_chrome::shell;
use pcbcraft_engine::CommandError;
use serde_json::{Value, json};

/// Shown once the project changed under the review, as its list may no longer be right.
const STALE: &str = "View or project changed. Cancel, then place or move the part again.";

/// Height of the list, after which it scrolls.
const LIST_HEIGHT: f32 = 240.0;

/// A refused command with the joins it would make.
#[derive(Debug)]
pub(super) struct Review {
    pub(super) source: ViewInput,
    command: String,
    params: Value,
    /// One line for each pair of nets.
    joins: Vec<String>,
    error: Option<String>,
}

impl Review {
    /// The live target prefix `net_join:<view>` of this dialog's controls.
    fn scope(&self) -> String {
        format!("net_join:{}", self.source.view().0)
    }

    /// The Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }
}

/// The joins that a refusal lists, one line each; `None` for any other error.
pub(super) fn joins(error: &CommandError) -> Option<Vec<String>> {
    let details = error.details();
    if details["reason"] != "joins_nets" {
        return None;
    }
    let net = |name: &Value| name.as_str().unwrap_or("an unnamed net").to_owned();
    let line = |merge: &Value| {
        let pin = merge["pin"]["terminal"].as_str().unwrap_or_default();
        format!("{} and {}, at pin {pin} of {}", net(&merge["nets"][0]), net(&merge["nets"][1]), merge["part"].as_str().unwrap_or_default())
    };
    Some(details["merges"].as_array()?.iter().map(line).collect())
}

impl PcbApp {
    /// Open the review when `error` refused `command` because it would join nets and the command can
    /// accept that. Any other error, and an error while another dialog is open, stays a message.
    pub(super) fn review_net_joins(&mut self, command: &str, params: &Value, error: &CommandError) {
        let accepts = pcbcraft_engine::command(command).is_some_and(|command| command.params.iter().any(|param| param.name == "join_nets"));
        let Some(joins) = joins(error).filter(|_| accepts && matches!(self.dialog, Dialog::None)) else { return };
        let Some(source) = self.views.active.input(&self.session) else { return };
        let mut params = params.clone();
        self.window_defaults(command, &mut params);
        params["join_nets"] = json!(true);
        self.dialog = Dialog::NetJoin(Box::new(Review { source, command: command.to_owned(), params, joins, error: None }));
    }

    /// List the joins with the choice to make them or leave the project as it is.
    pub(super) fn net_join_dialog(&mut self, ctx: &egui::Context, mut review: Box<Review>) {
        let current = self.views.view(review.source.view()).is_some_and(|view| view.control_input(&self.session) == Some(review.source));
        let (mut submit, mut cancel) = (false, false);
        let closing = shell::dialog_width(ctx, "net_join_dialog", "Join Nets?", 420.0, |ui| {
            ui.label(if review.joins.len() == 1 { "This edit joins two nets:" } else { "This edit joins these nets:" });
            egui::ScrollArea::vertical().max_height(LIST_HEIGHT).show(ui, |ui| {
                for join in &review.joins {
                    ui.label(join);
                }
            });
            if !current {
                ui.label(shell::error(STALE));
            }
            if let Some(error) = &review.error {
                ui.label(shell::error(error.as_str()));
            }
            ui.horizontal(|ui| {
                let target = format!("{}:ok", review.scope());
                submit = pcbcraft_chrome::controls::named_button(ui, current, "Join Nets", target).clicked();
                cancel = pcbcraft_chrome::controls::named_button(ui, true, "Cancel", review.dismiss_target()).clicked();
            });
        });
        if submit && current {
            if let Some(error) = self.run_project_command(&review.command, &review.params, None) {
                review.error = Some(error.to_string());
                self.dialog = Dialog::NetJoin(review);
            }
            self.repaint_editors(ctx);
        } else if closing || cancel {
            self.message = None;
        } else {
            self.dialog = Dialog::NetJoin(review);
        }
    }
}
