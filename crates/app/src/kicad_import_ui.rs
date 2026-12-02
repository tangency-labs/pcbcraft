//! The desktop KiCad import action and its worker progress and results.

use crate::{Dialog, PcbApp, project_files::KiCadInput, shell, unsaved};
use pcbcraft_chrome::controls;
use pcbcraft_engine::kicad_import::Report;

#[derive(Debug)]
pub(super) enum Status {
    ChooseSources { include_board: bool },
    Loading,
    Imported(Report),
    Failed(String),
}

impl PcbApp {
    /// Use the normal Save, Don't Save, and Cancel prompt before asking for a schematic.
    pub(super) fn request_kicad_import(&mut self, ctx: &egui::Context) {
        self.unless_unsaved(unsaved::Then::ImportKiCad, ctx);
    }

    /// Show the source options after the usual unsaved-project decision.
    pub(super) fn choose_kicad_sources(&mut self) {
        self.dialog = Dialog::KiCadImport(Status::ChooseSources { include_board: false });
    }

    /// Capture the current revision and start the common native import worker.
    pub(super) fn begin_kicad_import(&mut self, input: KiCadInput, ctx: &egui::Context) -> Result<(), String> {
        self.files.import_kicad(input, self.session.revision(), ctx)?;
        self.file_notice = None;
        self.message = None;
        self.dialog = Dialog::KiCadImport(Status::Loading);
        Ok(())
    }

    /// Let the user include the matching board before starting the native picker sequence.
    fn kicad_sources_dialog(&mut self, ctx: &egui::Context, mut include_board: bool) {
        let (mut proceed, mut cancel) = (false, false);
        let dismissed = shell::dialog(ctx, "kicad_sources", "Import KiCad Project", |ui| {
            let option = controls::checkbox(ui, &mut include_board, "Include matching PCB");
            pcbcraft_chrome::automation::publish(ui, &option, "file:import:kicad:include_board");
            ui.horizontal(|ui| {
                proceed = controls::named_button(ui, true, "Choose Files…", "file:import:kicad:choose").clicked();
                cancel = controls::named_button(ui, true, "Cancel", "file:import:kicad:options_cancel").clicked();
            });
        });
        if proceed {
            if let Err(error) = self.begin_kicad_import(KiCadInput::Picker { include_board }, ctx) {
                self.dialog = Dialog::KiCadImport(Status::Failed(error));
            }
        } else if !cancel && !dismissed {
            self.dialog = Dialog::KiCadImport(Status::ChooseSources { include_board });
        }
    }

    /// Bind views to the newly adopted project and show the conversion report.
    pub(super) fn finish_kicad_import(&mut self, report: Report) {
        self.views.bind_opened_project(&self.session);
        for view in self.views.all_mut() {
            view.fit_opened_project();
        }
        self.home = false;
        self.message = None;
        self.file_notice = Some("KiCad project imported".into());
        self.dialog = Dialog::KiCadImport(Status::Imported(report));
    }

    /// Keep progress visible without blocking the editor. Cancel abandons the captured worker
    /// result and preserves the open project. Show a scrollable report for either outcome.
    pub(super) fn kicad_import_dialog(&mut self, ctx: &egui::Context, status: Status) {
        if let Status::ChooseSources { include_board } = status {
            self.kicad_sources_dialog(ctx, include_board);
            return;
        }
        if matches!(status, Status::Loading) && !self.files.busy() {
            return;
        }
        let mut clicked = false;
        let loading = matches!(status, Status::Loading);
        let title = match &status {
            Status::ChooseSources { .. } | Status::Loading => "Import KiCad Project",
            Status::Imported(_) => "KiCad Import Report",
            Status::Failed(_) => "KiCad Import Failed",
        };
        let dismissed = shell::dialog(ctx, "kicad_import", title, |ui| {
            match &status {
                Status::ChooseSources { .. } => {}
                Status::Loading => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Choose the KiCad sources or wait for import to finish.");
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
