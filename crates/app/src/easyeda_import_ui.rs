//! The desktop EasyEDA Pro import action and its worker progress and results.

use crate::{Dialog, PcbApp, project_files::EasyedaInput, shell, unsaved};
use pcbcraft_chrome::controls;
use pcbcraft_engine::easyeda_import::Report;

/// The window command that closes a finished EasyEDA import report without UI input.
pub(crate) const CLOSE_REPORT: &str = "file.close_easyeda_import_report";

#[derive(Debug)]
pub(super) enum Status {
    Loading,
    Imported(Report),
    Failed(String),
}

impl PcbApp {
    /// Use the normal Save, Don't Save and Cancel prompt before opening the EasyEDA picker.
    pub(super) fn request_easyeda_import(&mut self, ctx: &egui::Context) {
        self.unless_unsaved(unsaved::Then::ImportEasyEDA, ctx);
    }

    /// Open the native picker after the unsaved-project decision.
    pub(super) fn pick_easyeda_source(&mut self, ctx: &egui::Context) {
        if let Err(error) = self.begin_easyeda_import(EasyedaInput::Picker, ctx) {
            self.dialog = Dialog::EasyEDAImport(Status::Failed(error));
        }
    }

    /// Capture the current revision and start the common EasyEDA import worker.
    pub(super) fn begin_easyeda_import(&mut self, input: EasyedaInput, ctx: &egui::Context) -> Result<(), String> {
        self.files.import_easyeda(input, self.session.revision(), ctx)?;
        self.file_notice = None;
        self.message = None;
        self.dialog = Dialog::EasyEDAImport(Status::Loading);
        Ok(())
    }

    /// Bind views to the newly adopted project, open the Board workspace when it has a board and
    /// the Schematic workspace otherwise, and show the conversion report.
    pub(super) fn finish_easyeda_import(&mut self, report: Report) {
        self.views.bind_opened_project(&self.session);
        // A project with a board opens in the board workspace; one without opens in the schematic.
        let has_board = self.session.snapshot().is_some_and(|project| project.board_target().is_some());
        let workspace = if has_board { crate::Workspace::Board } else { crate::Workspace::Schematic };
        self.views.switch_workspace(self.views.active.id(), workspace, &self.session);
        for view in self.views.all_mut() {
            view.fit_opened_project();
        }
        self.home = false;
        self.message = None;
        self.file_notice = Some("EasyEDA Pro project imported".into());
        self.dialog = Dialog::EasyEDAImport(Status::Imported(report));
    }

    /// Close the completed or failed EasyEDA report, as its Close button does.
    ///
    /// # Errors
    /// Returns a message when no completed or failed EasyEDA import report is open.
    pub(super) fn close_easyeda_import_report(&mut self) -> Result<(), String> {
        if !matches!(self.dialog, Dialog::EasyEDAImport(Status::Imported(_) | Status::Failed(_))) {
            return Err("No EasyEDA import report is open.".into());
        }
        self.dialog = Dialog::None;
        Ok(())
    }

    /// Keep progress visible without blocking the editor. Cancel abandons the captured worker
    /// result and preserves the open project. Show a scrollable report for either outcome.
    pub(super) fn easyeda_import_dialog(&mut self, ctx: &egui::Context, status: Status) {
        if matches!(status, Status::Loading) && !self.files.busy() {
            return;
        }
        let mut clicked = false;
        let loading = matches!(status, Status::Loading);
        let title = match &status {
            Status::Loading => "Import",
            Status::Imported(_) => "EasyEDA Import Report",
            Status::Failed(_) => "EasyEDA Import Failed",
        };
        let dismissed = shell::dialog(ctx, "easyeda_import", title, |ui| {
            match &status {
                Status::Loading => {
                    // A bar once the import knows its size; until then, the picker or reading the file.
                    match self.files.easyeda_progress.as_ref().and_then(|progress| progress.fraction()) {
                        Some(fraction) => {
                            ui.label("Converting the EasyEDA project…");
                            ui.add(egui::ProgressBar::new(fraction).show_percentage());
                            ctx.request_repaint_after(std::time::Duration::from_millis(100));
                        }
                        None => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Waiting for the file picker or the import to start.");
                            });
                            ctx.request_repaint_after(std::time::Duration::from_millis(100));
                        }
                    }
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
            let (label, handle) = if loading { ("Cancel", "file:import:easyeda:cancel") } else { ("Close", "file:import:easyeda:close") };
            clicked = controls::named_button(ui, true, label, handle).clicked();
        });
        if !(clicked || dismissed) {
            self.dialog = Dialog::EasyEDAImport(status);
        } else if loading && let Err(error) = self.stop_waiting_for_file(None) {
            self.message = Some(error);
            self.dialog = Dialog::EasyEDAImport(status);
        }
    }
}
