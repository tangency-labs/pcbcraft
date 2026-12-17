//! The desktop KiCad import action and its worker progress and results.

use crate::{Dialog, PcbApp, project_files::KiCadInput, shell, unsaved};
use pcbcraft_chrome::controls;
use pcbcraft_engine::kicad_import::Report;

/// The window command that closes a finished import report without UI input, so a live client
/// whose editor window lacks focus is not left behind the modal report.
pub(crate) const CLOSE_REPORT: &str = "file.close_import_report";

#[derive(Debug)]
pub(super) enum Status {
    Options { embed: bool, directory: String, remember: bool },
    Loading,
    Imported(Report),
    Failed(String),
}

impl PcbApp {
    /// Use the normal Save, Don't Save, and Cancel prompt before opening the import picker.
    pub(super) fn request_kicad_import(&mut self, ctx: &egui::Context) {
        self.unless_unsaved(unsaved::Then::ImportKiCad, ctx);
    }

    /// Ask for fresh consent before the native picker, even with a saved directory.
    pub(super) fn pick_kicad_source(&mut self) {
        self.dialog =
            Dialog::KiCadImport(Status::Options { embed: false, directory: self.preferences.kicad_step_directory.clone(), remember: false });
    }

    /// Only the folder can persist. A blank override restores environment-based resolution.
    fn kicad_options(&mut self, ctx: &egui::Context, mut embed: bool, mut directory: String, mut remember: bool) {
        let mut choose = false;
        let mut cancel = false;
        let dismissed = shell::dialog_width(ctx, "kicad_import", "Import KiCad", 460., |ui| {
            let t = pcbcraft_chrome::Tokens::get();
            controls::named_checkbox(ui, &mut embed, "Embed STEP models", "file:import:kicad:embed");
            ui.label(
                egui::RichText::new("Embedding reads configured folders, including network shares. Only include models you have permission to copy.")
                    .color(t.text_dim),
            );
            ui.add_space(t.space_8);
            let valid = ui
                .add_enabled_ui(embed, |ui| {
                    let label = ui.label("KiCad 3D model folder path (optional)");
                    controls::text_with_hint(ui, &mut directory, "Leave blank to find models automatically").labelled_by(label.id);
                    let valid = directory.trim().is_empty() || std::path::Path::new(directory.trim()).is_absolute();
                    if !valid {
                        ui.label(shell::error("Enter a full folder path or leave it blank."));
                    }
                    controls::named_checkbox(ui, &mut remember, "Use this folder by default", "file:import:kicad:remember");
                    valid
                })
                .inner;
            ui.add_space(t.space_8);
            ui.separator();
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), t.control_height), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let pick = ui.add_enabled(!embed || valid, controls::action("Choose file…", true));
                let dismiss = ui.add(controls::action("Cancel", false));
                pcbcraft_chrome::automation::publish(ui, &pick, "file:import:kicad:choose");
                pcbcraft_chrome::automation::publish(ui, &dismiss, "file:import:kicad:cancel");
                choose = pick.clicked();
                cancel = dismiss.clicked();
            });
        });
        if cancel || dismissed {
            return;
        }
        if !choose {
            self.dialog = Dialog::KiCadImport(Status::Options { embed, directory, remember });
            return;
        }
        let path = directory.trim();
        let options = embed.then(|| pcbcraft_storage::kicad::EmbedStep { directory: (!path.is_empty()).then(|| path.into()) });
        if let Err(error) = self.begin_kicad_import(KiCadInput::Picker(options, (embed && remember).then(|| path.to_owned())), ctx) {
            self.dialog = Dialog::KiCadImport(Status::Failed(error));
        }
    }

    /// Capture the current revision and start the common native import worker.
    pub(super) fn begin_kicad_import(&mut self, input: KiCadInput, ctx: &egui::Context) -> Result<(), String> {
        self.files.import_kicad(input, self.session.revision(), ctx)?;
        self.file_notice = None;
        self.message = None;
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
        let title = match status {
            Status::Options { embed, directory, remember } => return self.kicad_options(ctx, embed, directory, remember),
            Status::Loading => "Import",
            Status::Imported(_) => "KiCad Import Report",
            Status::Failed(_) => "KiCad Import Failed",
        };
        let dismissed = if loading {
            shell::dialog(ctx, "kicad_import", title, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Waiting for the file picker or import to finish.");
                });
                if let Some(error) = &self.message {
                    ui.label(shell::error(error.as_str()));
                }
                ui.separator();
                clicked = controls::named_button(ui, true, "Cancel", "file:import:kicad:cancel").clicked();
            })
        } else {
            report_dialog(ctx, title, &status)
        };
        if !(clicked || dismissed) {
            self.dialog = Dialog::KiCadImport(status);
        } else if loading && let Err(error) = self.stop_waiting_for_file(None) {
            self.message = Some(error);
            self.dialog = Dialog::KiCadImport(status);
        }
    }
}

/// Format the complete result independently of scroll position and line wrapping.
fn report_lines(status: &Status) -> Vec<String> {
    match status {
        Status::Failed(error) => vec![error.clone()],
        Status::Imported(report) if report.notes().next().is_none() => vec!["Project imported with no reported omissions or conversions.".into()],
        Status::Imported(report) => {
            std::iter::once("Omissions and conversions".into()).chain(report.notes().map(|(note, count)| format!("{note} ({count}×)"))).collect()
        }
        _ => Vec::new(),
    }
}

/// Keep the report actions accessible even when the list exceeds the viewport.
fn report_dialog(ctx: &egui::Context, title: &str, status: &Status) -> bool {
    let key = egui::Id::unique("kicad_import_expanded");
    let expanded = ctx.data(|d| d.get_temp::<bool>(key).unwrap_or_default());
    let width = if expanded { ctx.content_rect().width() } else { 540. };
    let mut close = false;
    let dismissed = shell::form_dialog_width(
        ctx,
        "kicad_import",
        title,
        width,
        &mut (),
        |ui, _| {
            let show = |ui: &mut egui::Ui| {
                for line in report_lines(status) {
                    if matches!(status, Status::Failed(_)) {
                        ui.label(shell::error(line));
                    } else {
                        ui.label(line);
                    }
                }
            };
            if expanded {
                show(ui);
            } else {
                egui::ScrollArea::vertical().max_height(300.).show(ui, show);
            }
        },
        |ui, _| {
            ui.horizontal_wrapped(|ui| {
                if controls::named_button(ui, true, "Copy report", "file:import:kicad:copy").clicked() {
                    ui.ctx().copy_text(format!("{title}\n{}", report_lines(status).join("\n")));
                }
                if controls::named_button(ui, true, if expanded { "Restore" } else { "Expand" }, "file:import:kicad:expand").clicked() {
                    ctx.data_mut(|d| d.insert_temp(key, !expanded));
                }
                close = controls::named_button(ui, true, "Close", "file:import:kicad:close").clicked();
            });
        },
    );
    close || dismissed
}
