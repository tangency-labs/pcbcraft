//! The desktop KiCad import action and its worker progress and results.

mod folders;
mod progress;
use crate::{Dialog, PcbApp, project_files::KiCadInput, shell, unsaved};
use pcbcraft_chrome::controls;
use pcbcraft_engine::kicad_import::Report;
pub(super) use progress::Progress;

/// The window command that closes a finished import report without UI input, so a live client
/// whose editor window lacks focus is not left behind the modal report.
pub(crate) const CLOSE_REPORT: &str = "file.close_import_report";

#[derive(Debug)]
pub(super) enum Status {
    Options { embed: bool, directories: Vec<String>, remember: bool, folders: Box<folders::Folders> },
    Loading,
    Imported(Report),
    Failed(String),
}

impl PcbApp {
    /// Use the normal Save, Don't Save, and Cancel prompt before opening the import picker.
    pub(super) fn request_kicad_import(&mut self, ctx: &egui::Context) {
        self.unless_unsaved(unsaved::Then::ImportKiCad, ctx);
    }

    /// Ask for fresh consent before the native picker, even with saved directories.
    pub(super) fn pick_kicad_source(&mut self) {
        self.dismiss_unapplied_preferences();
        self.dialog = Dialog::KiCadImport(Status::Options {
            embed: false,
            directories: self.preferences.kicad_model_directories(),
            remember: false,
            folders: Box::default(),
        });
    }

    /// Only the folders can persist. With none, models resolve from the environment.
    fn kicad_options(
        &mut self,
        ctx: &egui::Context,
        mut embed: bool,
        mut directories: Vec<String>,
        mut remember: bool,
        mut folders: Box<folders::Folders>,
    ) {
        folders.poll(&mut directories);
        let mut choose = false;
        let mut cancel = false;
        let dismissed = shell::dialog_width(ctx, "kicad_import", "Import KiCad", 460., |ui| {
            let t = pcbcraft_chrome::Tokens::get();
            controls::named_checkbox(ui, &mut embed, "Embed STEP models", "file:import:kicad:embed");
            ui.label(
                egui::RichText::new(
                    "Models stay linked unless embedded. Configured folders may include network shares. Only embed models you may copy.",
                )
                .color(t.text_dim),
            );
            ui.add_space(t.space_8);
            let valid = ui
                .add_enabled_ui(!folders.picking(), |ui| {
                    let valid = folders.fields(ui, &mut directories);
                    controls::named_checkbox(ui, &mut remember, "Use these folders by default", "file:import:kicad:remember");
                    valid
                })
                .inner;
            ui.add_space(t.space_8);
            ui.separator();
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), t.control_height), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let pick = ui.add_enabled(!folders.picking() && valid, controls::action("Choose file…", true));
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
            self.dialog = Dialog::KiCadImport(Status::Options { embed, directories, remember, folders });
            return;
        }
        let paths: Vec<String> = directories.iter().map(|path| path.trim().to_owned()).filter(|path| !path.is_empty()).collect();
        let options = Some(pcbcraft_storage::kicad::ModelOptions { embed, directories: paths.iter().map(Into::into).collect() });
        if let Err(error) = self.begin_kicad_import(KiCadInput::Picker(options, remember.then_some(paths)), ctx) {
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
        let title = match status {
            Status::Options { embed, directories, remember, folders } => return self.kicad_options(ctx, embed, directories, remember, folders),
            Status::Loading => "Importing KiCad",
            Status::Imported(_) => "KiCad Import Report",
            Status::Failed(_) => "KiCad Import Failed",
        };
        let dismissed = if loading {
            shell::dialog_width(ctx, "kicad_import", title, 400., |ui| {
                let progress = self.files.import_progress.as_ref().and_then(|state| state.lock().ok().map(|value| *value)).unwrap_or_default();
                progress.show(ui);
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
                let lines = match status {
                    Status::Failed(error) if !expanded => compact_failure(error),
                    _ => report_lines(status),
                };
                for line in lines {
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

/// Collapse consecutive occurrences of the same pad refusal only in the compact view.
fn compact_failure(error: &str) -> Vec<String> {
    const REASON: &str = "board-only pad has an explicit net; importing board-only net connections is unsupported";
    let mut lines = error.lines().peekable();
    let mut result = Vec::new();
    while let Some(line) = lines.next() {
        let is_pad = |text: &str| text.starts_with("- KiCad footprint ") && text.contains(": pad ") && text.ends_with(REASON);
        if !is_pad(line) {
            result.push(line.to_owned());
            continue;
        }
        let mut pads = vec![line];
        while let Some(next) = lines.next_if(|next| is_pad(next)) {
            pads.push(next);
        }
        if pads.len() == 1 {
            result.push(line.to_owned());
        } else {
            let examples = pads
                .iter()
                .take(3)
                .filter_map(|entry| entry.strip_prefix("- KiCad footprint ")?.split_once(": pad ").map(|p| p.0))
                .collect::<Vec<_>>();
            result.push(format!(
                "{} pads on board-only footprints have assigned nets. PCBcraft cannot import those connections. Affected footprints include {}.",
                pads.len(),
                examples.join(", ")
            ));
        }
    }
    result
}

#[test]
fn compact_pad_refusals_leave_the_full_report_available() {
    let reason = "board-only pad has an explicit net; importing board-only net connections is unsupported";
    let text = format!("Board refused\n- KiCad footprint A: pad 1: {reason}\n- KiCad footprint B: pad 1: {reason}\nOther issue");
    let summary = compact_failure(&text);
    assert_eq!(summary.len(), 3);
    assert!(summary[1].contains("2 pads") && summary[1].contains("A, B"));
    assert_eq!(summary[2], "Other issue");
    assert_eq!(report_lines(&Status::Failed(text.clone())), [text]);
}
