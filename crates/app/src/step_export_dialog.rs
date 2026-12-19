//! "Export STEP…" in the File menu: choose what the assembly holds, then save the STEP file
//! that `pcb.export_step` writes. The board solid and each placed part's bound 3D model are one
//! assembly whose parts are named by reference designator.

use crate::{Dialog, PcbApp, ViewId, board_outputs, dialog_target, render_workspace::step_export};
use pcbcraft_chrome::{automation, controls, shell};
use pcbcraft_engine::board::output_recipe;

/// The form's choices.
#[derive(Debug)]
pub(super) struct Edit {
    /// The view the form opened from; it draws in that view's window.
    pub(super) view: ViewId,
    pub(super) options: step_export::Options,
    /// Why the last attempt gave no file.
    error: Option<String>,
}

impl PcbApp {
    /// Whether the board assembly can be exported now: a project is open and no file job runs.
    pub(super) fn can_export_step(&self) -> bool {
        matches!(self.dialog, Dialog::None)
            && self.can_save_project()
            && !self.fabrication_exports.busy()
            && self.session.project().is_some_and(|project| project.board_target().is_some())
    }

    /// Open the form with the default choices: components on, copper off, every part.
    pub(super) fn open_step_export(&mut self) {
        if !self.can_export_step() {
            return;
        }
        self.dialog = Dialog::StepExport(Box::new(Edit { view: self.views.active.id(), options: step_export::Options::default(), error: None }));
    }

    /// Draw the form. Export hands the STEP file to the export slot and closes the form; a
    /// refusal, such as a board without an outline, keeps it open with the reason.
    pub(super) fn step_export_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let idle = !self.fabrication_exports.busy();
        let (mut export, mut cancel) = (false, false);
        let body = |ui: &mut egui::Ui, edit: &mut Box<Edit>| {
            let options = &mut edit.options;
            let components = controls::checkbox(ui, &mut options.include_components, "Component models");
            automation::publish(ui, &components, dialog_target!("step_export", "components"));
            let copper = controls::checkbox(ui, &mut options.include_copper, "Outer copper layers");
            automation::publish(ui, &copper, dialog_target!("step_export", "copper"));
            let dnp = controls::checkbox(ui, &mut options.exclude_dnp, "Leave out do-not-populate parts");
            automation::publish(ui, &dnp, dialog_target!("step_export", "exclude_dnp"));
        };
        let closing = shell::form_dialog_width(ctx, "step_export", "Export STEP", 400., &mut edit, body, |ui, edit| {
            if let Some(error) = &edit.error {
                ui.label(shell::error(error.as_str()));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let accept = ui.add_enabled(idle, controls::action("Export", true));
                let dismiss = ui.add(controls::action("Cancel", false));
                automation::publish(ui, &accept, dialog_target!("step_export", "ok"));
                automation::publish(ui, &dismiss, dialog_target!("step_export", "cancel"));
                export = accept.clicked();
                cancel = dismiss.clicked();
            });
        });
        if closing || cancel {
            return;
        }
        if export {
            match self.export_step(ctx, &edit) {
                Ok(()) => return,
                Err(error) => edit.error = Some(error),
            }
        }
        self.dialog = Dialog::StepExport(edit);
    }

    /// Write the assembly and start saving it. Returns why there is no file. Parts with no
    /// readable model are named in the notice line.
    pub(super) fn export_step(&mut self, ctx: &egui::Context, edit: &Edit) -> Result<(), String> {
        let project = self.session.snapshot().ok_or("No project is open.")?;
        let target = project.board_target().ok_or("The project has no board.")?;
        let board = project.board_view(target).ok_or("The project has no board.")?;
        let catalog = self.session.model_catalog();
        let export = step_export::export(&project, board, Some(&*catalog), edit.options).map_err(|error| error.to_string())?;
        let stem = output_recipe::default_file_stem(self.files.project_file_name(&self.session).unwrap_or(&project.name));
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.file_notice = None;
        self.fabrication_exports.start_file(ctx, board_outputs::Kind::Step, format!("{stem}.step"), export.step, directory)?;
        self.message = (!export.unbound.is_empty()).then(|| {
            let parts: Vec<_> = export.unbound.iter().map(|part| part.reference.as_str()).collect();
            format!("No 3D model was written for {}.", parts.join(", "))
        });
        Ok(())
    }
}
