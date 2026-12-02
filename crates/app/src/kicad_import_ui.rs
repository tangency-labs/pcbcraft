//! The desktop KiCad import action and its worker progress and results.

use crate::{Dialog, PcbApp, shell, unsaved};
use pcbcraft_chrome::controls;
use pcbcraft_engine::kicad_import::Report;

#[derive(Debug)]
pub(super) enum Status {
    Loading,
    Imported(Report),
    Failed(String),
}

impl PcbApp {
    /// Use the normal Save, Don't Save, and Cancel prompt before asking for a schematic.
    pub(super) fn request_kicad_import(&mut self, ctx: &egui::Context) {
        self.unless_unsaved(unsaved::Then::ImportKiCad, ctx);
    }

    /// Capture the current revision and start a read-only picker and conversion job.
    pub(super) fn start_kicad_import(&mut self, ctx: &egui::Context) {
        if let Err(error) = self.begin_kicad_import(None, ctx) {
            self.dialog = Dialog::KiCadImport(Status::Failed(error));
        }
    }

    /// Start the common desktop import from a native picker or a live client's absolute path.
    pub(super) fn begin_kicad_import(&mut self, path: Option<std::path::PathBuf>, ctx: &egui::Context) -> Result<(), String> {
        self.files.import_kicad(path, self.session.revision(), ctx)?;
        self.file_notice = None;
        self.message = None;
        self.dialog = Dialog::KiCadImport(Status::Loading);
        Ok(())
    }

    /// Bind views to the newly adopted project and show the conversion report.
    pub(super) fn finish_kicad_import(&mut self, report: Report) {
        self.views.bind_opened_project(&self.session);
        for view in self.views.all_mut() {
            view.fit_opened_project();
        }
        self.home = false;
        self.message = None;
        self.file_notice = Some("KiCad schematic imported".into());
        self.dialog = Dialog::KiCadImport(Status::Imported(report));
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
            Status::Loading => "Import KiCad Schematic",
            Status::Imported(_) => "KiCad Import Report",
            Status::Failed(_) => "KiCad Import Failed",
        };
        let dismissed = shell::dialog(ctx, "kicad_import", title, |ui| {
            match &status {
                Status::Loading => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Choose a KiCad schematic or wait for import to finish.");
                    });
                    if let Some(error) = &self.message {
                        ui.label(shell::error(error.as_str()));
                    }
                }
                Status::Imported(report) => {
                    if report.notes().next().is_none() {
                        ui.label("Schematic imported with no reported omissions or conversions.");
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
