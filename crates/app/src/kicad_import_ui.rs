//! The desktop KiCad import action and its worker progress and results.

use crate::{Dialog, PcbApp, project_files::KiCadInput, shell, unsaved};
use pcbcraft_chrome::controls;
use pcbcraft_engine::kicad_import::Report;

/// The window command that closes a finished import report without UI input, so a live client
/// whose editor window lacks focus is not left behind the modal report.
pub(crate) const CLOSE_REPORT: &str = "file.close_import_report";

#[derive(Debug)]
pub(super) enum Status {
    Loading,
    Imported(Report),
    Failed(String),
}

impl PcbApp {
    /// Use the normal Save, Don't Save, and Cancel prompt before opening the import picker.
    pub(super) fn request_kicad_import(&mut self, ctx: &egui::Context) {
        self.unless_unsaved(unsaved::Then::ImportKiCad, ctx);
    }

    /// Open the native picker after the unsaved-project decision.
    pub(super) fn pick_kicad_source(&mut self, ctx: &egui::Context) {
        if let Err(error) = self.begin_kicad_import(KiCadInput::Picker, ctx) {
            self.dismiss_unapplied_preferences();
            self.dialog = Dialog::KiCadImport(Status::Failed(error));
        }
    }

    /// Capture the current revision and start the common native import worker.
    pub(super) fn begin_kicad_import(&mut self, input: KiCadInput, ctx: &egui::Context) -> Result<(), String> {
        self.files.import_kicad(input, self.session.revision(), ctx)?;
        self.file_notice = None;
        self.message = None;
        self.dismiss_unapplied_preferences();
        self.dialog = Dialog::KiCadImport(Status::Loading);
        Ok(())
    }

    /// Bind views to the newly adopted project and show the conversion report.
    pub(super) fn finish_kicad_import(&mut self, report: Report, standalone_board: bool) {
        self.views.bind_opened_project(&self.session);
        if standalone_board {
            self.views.switch_workspace(self.views.active.id(), crate::Workspace::Board, &self.session);
        }
        for view in self.views.all_mut() {
            view.fit_opened_project();
        }
        self.home = false;
        self.message = None;
        self.file_notice = Some("KiCad project imported".into());
        self.dismiss_unapplied_preferences();
        self.dialog = Dialog::KiCadImport(Status::Imported(report));
    }

    /// Close the completed or failed import report, as its Close button does. A loading import
    /// is stopped with `file.abandon` instead, and any other dialog is left alone.
    ///
    /// # Errors
    /// Returns a message when no completed or failed import report is open.
    pub(super) fn close_kicad_import_report(&mut self) -> Result<(), String> {
        if !matches!(self.dialog, Dialog::KiCadImport(Status::Imported(_) | Status::Failed(_))) {
            return Err("No KiCad import report is open.".into());
        }
        self.dialog = Dialog::None;
        Ok(())
    }

    /// Keep progress visible without blocking the editor. Cancel abandons the captured worker
    /// result and preserves the open project. Show a scrollable report for either outcome.
    pub(super) fn kicad_import_dialog(&mut self, ctx: &egui::Context, status: Status) {
        if matches!(status, Status::Loading) && !self.files.busy() {
            return;
        }
        let mut clicked = false;
        let loading = matches!(status, Status::Loading);
        let title = match &status {
            Status::Loading => "Import",
            Status::Imported(_) => "KiCad Import Report",
            Status::Failed(_) => "KiCad Import Failed",
        };
        let dismissed = shell::dialog(ctx, "kicad_import", title, |ui| {
            match &status {
                Status::Loading => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Waiting for the file picker or import to finish.");
                    });
                    if let Some(error) = &self.message {
                        ui.label(shell::error(error.as_str()));
                    }
                }
                Status::Imported(report) => {
                    if report.notes().next().is_none() {
                        ui.label("Project imported with no reported omissions or conversions.");
                    } else {
                        ui.label("Omissions and conversions");
                        egui::ScrollArea::vertical().max_height(260.).show(ui, |ui| {
                            for (note, count) in report.notes() {
                                ui.label(format!("{note} ({count}×)"));
                            }
                        });
                    }
                }
                Status::Failed(error) => {
                    egui::ScrollArea::vertical().max_height(260.).show(ui, |ui| {
                        ui.label(shell::error(error.as_str()));
                    });
                }
            }
            ui.separator();
            let (label, handle) = if loading { ("Cancel", "file:import:kicad:cancel") } else { ("Close", "file:import:kicad:close") };
            clicked = controls::named_button(ui, true, label, handle).clicked();
        });
        if !(clicked || dismissed) {
            self.dialog = Dialog::KiCadImport(status);
        } else if loading && let Err(error) = self.stop_waiting_for_file(None) {
            self.message = Some(error);
            self.dialog = Dialog::KiCadImport(status);
        }
    }
}
