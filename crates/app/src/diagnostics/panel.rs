//! Review a snapshot, so the bytes copied or exported stay fixed while events arrive.
use super::{ClearPermit, Duration, LEVELS, LOGGER, Logger, Message, Ordering, Review, mpsc};
use pcbcraft_chrome::{automation, controls};

const PREFIX: &str = crate::dialog_target!("report_issue", "diagnostics");

#[derive(Default, Debug)]
pub(crate) struct Panel {
    pending: Option<mpsc::Receiver<Result<String, &'static str>>>,
    text: String,
    permit: Option<ClearPermit>,
    notice: Option<&'static str>,
    confirm: bool,
    live: bool,
}

/// Publish both the trigger and visible choices independently of the display text.
fn threshold(ui: &mut egui::Ui, id: &str, label: &str, value: &mut usize) {
    let menu = controls::Choice::from_label(label).selected_text(LEVELS[*value]).width(90.0).show_ui(ui, |ui| {
        for (i, name) in LEVELS.iter().enumerate() {
            let row = ui.selectable_value(value, i, *name);
            automation::publish(ui, &row, format!("{PREFIX}:{id}:{}", name.to_ascii_lowercase()));
            if row.changed() {
                ui.close();
            }
        }
    });
    automation::publish(ui, &menu.response, format!("{PREFIX}:{id}"));
}

impl Panel {
    /// Discard the old preview, queued reply and confirmation before changing which
    /// sessions may be displayed, copied or exported, even if the panel is collapsed.
    pub(crate) fn set_live(&mut self, live: bool) {
        if self.live != live {
            *self = Self { live, ..Self::default() };
        }
    }

    /// Return the reviewed text only on a local export action. Logging is opt-in each run.
    fn content(&mut self, ui: &mut egui::Ui, log: &Logger, can_save: bool) -> Option<String> {
        let mut export = None;
        if self.permit.as_ref().is_some_and(|permit| !permit.valid()) {
            *self = Self { live: self.live, notice: Some("Access changed. Review the logs again."), ..Self::default() };
        }
        let applying = log.applying.load(Ordering::Acquire);
        let mut stderr = log.stderr.load(Ordering::Relaxed);
        let mut file = log.file.load(Ordering::Relaxed);
        let before = (stderr, file);
        ui.add_enabled_ui(!applying, |ui| {
            ui.horizontal_wrapped(|ui| {
                threshold(ui, "stderr", "stderr", &mut stderr);
                threshold(ui, "file", "Log file", &mut file);
            });
        });
        if before != (stderr, file) {
            self.notice = (!log.request_settings(stderr, file)).then_some("Logging is busy. Try again.");
        }
        if applying || before != (stderr, file) {
            if log.applying.load(Ordering::Acquire) {
                ui.label("Waiting for logging settings to take effect…");
                ui.ctx().request_repaint_after(Duration::from_millis(200));
            } else {
                ui.ctx().request_repaint();
            }
        }
        if log.failed.load(Ordering::Relaxed) {
            ui.label("File logging unavailable. Check permissions, disk space and other running instances.");
        }
        if let Some(path) = &log.path {
            ui.label(path.join("desktop.log").display().to_string());
        }
        if self.live {
            ui.label("Only this session is visible while live MCP is enabled or the Assistant is connected. Disable live MCP and disconnect the Assistant to review or clear history.");
        }
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    ui.label("Waiting for the logging worker…");
                    ui.ctx().request_repaint_after(Duration::from_millis(200));
                }
                other => {
                    self.pending = None;
                    match other.unwrap_or(Err("Diagnostic worker unavailable.")) {
                        Ok(text) => {
                            self.notice = text.is_empty().then_some("No recorded events.");
                            self.text = text;
                        }
                        Err(message) => self.notice = Some(message),
                    }
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            let ready = self.pending.is_none();
            let review = controls::named_button(ui, ready, "Review / refresh", format!("{PREFIX}:review")).clicked();
            if controls::named_button(ui, ready && !self.text.is_empty(), "Copy log", format!("{PREFIX}:copy")).clicked() {
                ui.ctx().copy_text(self.text.clone());
            }
            if controls::named_button(ui, ready && can_save && !self.text.is_empty(), "Export log", format!("{PREFIX}:export")).clicked() {
                export = Some(self.text.clone());
            }
            let clear = if self.confirm {
                if controls::named_button(ui, true, "Cancel", format!("{PREFIX}:cancel_clear")).clicked() {
                    self.confirm = false;
                }
                controls::named_button(ui, true, "Delete local logs", format!("{PREFIX}:confirm_clear")).clicked()
            } else {
                if controls::named_button(ui, ready && self.permit.is_some() && !self.text.is_empty(), "Clear…", format!("{PREFIX}:clear")).clicked()
                {
                    self.confirm = true;
                }
                false
            };
            if review || clear {
                self.confirm = false;
                let (reply, rx) = mpsc::sync_channel(1);
                let action = if self.live {
                    Review::Session
                } else if clear {
                    let Some(permit) = self.permit.take() else { return };
                    Review::Clear { expected: self.text.clone(), permit }
                } else {
                    // Bind authorization to this review, including time spent in the queue.
                    self.text.clear();
                    self.permit = log.review_permit();
                    Review::All
                };
                if log.tx.try_send(Message::Review { action, reply }).is_ok() {
                    self.pending = Some(rx);
                    self.notice = None;
                    ui.ctx().request_repaint();
                } else {
                    self.notice = Some("Logging is busy. Try again.");
                }
            }
        });
        if let Some(msg) = self.notice {
            ui.label(msg);
        }
        if !self.text.is_empty() {
            let lines: Vec<_> = self.text.lines().collect();
            let height = ui.text_style_height(&egui::TextStyle::Monospace);
            egui::ScrollArea::both().max_height(170.0).stick_to_bottom(true).show_rows(ui, height, lines.len(), |ui, range| {
                for line in &lines[range] {
                    ui.add(egui::Label::new(egui::RichText::new(*line).monospace()).extend());
                }
            });
        }
        export
    }

    /// Hide the panel when no logger is installed. Only offer export when `can_save`
    /// permits it, returning the reviewed snapshot if the user chooses Export log.
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, can_save: bool) -> Option<String> {
        let log = LOGGER.get()?;
        controls::named_collapsing(ui, "diagnostics", "Local diagnostics", false, None, PREFIX.into(), |ui| self.content(ui, log, can_save)).flatten()
    }
}

/// A connection opened during a review must neither retain nor reload the old preview.
#[test]
fn live_scope_invalidates_pending_history_and_confirmation() {
    let (tx, rx) = mpsc::sync_channel(1);
    let mut panel = Panel { pending: Some(rx), text: "older session".into(), confirm: true, ..Panel::default() };
    panel.set_live(true);
    assert!(panel.text.is_empty() && !panel.confirm && panel.pending.is_none());
    assert!(tx.try_send(Ok("late history".into())).is_err());
}
