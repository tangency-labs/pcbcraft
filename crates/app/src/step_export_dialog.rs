//! "Export STEP…" in the File menu: choose what the assembly holds, then save the STEP file
//! that `pcb.export_step` writes. The board solid and each placed part's bound 3D model are one
//! assembly whose parts are named by reference designator.
//!
//! Export captures the project snapshot and the installed model catalog, then reads the models,
//! builds the solids and writes the STEP text on a worker thread, so the editor keeps drawing.
//! The form stays open with a progress line until the worker reports; its bytes then go to the
//! export slot's save dialog, or its refusal to the form's error line. Cancel closes the form at
//! once, signals a running export to stop at its next step and drops its result.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

use crate::{Dialog, PcbApp, ViewId, board_outputs, dialog_target, render_workspace::step_export};
use pcbcraft_chrome::{automation, controls, properties, shell};
use pcbcraft_engine::board::output_recipe;

/// The form's choices.
#[derive(Debug)]
pub(super) struct Edit {
    /// The view the form opened from; it draws in that view's window.
    pub(super) view: ViewId,
    pub(super) options: step_export::Options,
    /// Why the last attempt gave no file.
    error: Option<String>,
    /// The export running on its worker, if any.
    running: Option<Running>,
}

/// Sets the shared cancellation flag when dropped, so Cancel stops a running worker at its next
/// step.
#[derive(Debug)]
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// An export on its worker thread, with where its file is offered when it finishes.
#[derive(Debug)]
struct Running {
    /// The suggested file name, `<project>.step`.
    name: String,
    /// The folder the save dialog opens in.
    directory: Option<PathBuf>,
    _cancel: CancelOnDrop,
    result: Receiver<Result<step_export::Export, String>>,
}

#[cfg(test)]
impl Edit {
    /// Whether an export is still running on its worker.
    pub(super) fn running(&self) -> bool {
        self.running.is_some()
    }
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
        self.dialog =
            Dialog::StepExport(Box::new(Edit { view: self.views.active.id(), options: step_export::Options::default(), error: None, running: None }));
    }

    /// Draw the form. Export starts the worker and keeps the form open with a progress line; a
    /// finished export hands the STEP file to the export slot and closes the form, and a
    /// refusal, such as a board without an outline, keeps it open with the reason.
    pub(super) fn step_export_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        if let Some(running) = edit.running.take() {
            match finished(&running.result) {
                None => edit.running = Some(running),
                Some(result) => match self.offer_step(ctx, running, result) {
                    Ok(()) => return,
                    Err(error) => edit.error = Some(error),
                },
            }
        }
        let idle = !self.fabrication_exports.busy() && edit.running.is_none();
        let (mut export, mut cancel) = (false, false);
        let body = |ui: &mut egui::Ui, edit: &mut Box<Edit>| {
            ui.add_enabled_ui(edit.running.is_none(), |ui| {
                let options = &mut edit.options;
                if let Some(project) = self.session.project()
                    && !project.assembly_variants().is_empty()
                {
                    let mut choices = vec![("", "Base".to_owned())];
                    choices.extend(project.assembly_variants().iter().map(|build| (build.name.as_str(), build.name.clone())));
                    let mut name = options.variant.clone().unwrap_or_default();
                    properties::named_choice(ui, "Variant", "step_variant", &mut name, &choices, dialog_target!("step_export", "variant"));
                    options.variant = (!name.is_empty()).then_some(name);
                }
                let components = controls::checkbox(ui, &mut options.include_components, "Component models");
                automation::publish(ui, &components, dialog_target!("step_export", "components"));
                let copper = controls::checkbox(ui, &mut options.include_copper, "Outer copper layers");
                automation::publish(ui, &copper, dialog_target!("step_export", "copper"));
                if options.variant.is_some() {
                    ui.label("Only parts fitted in this variant are included.");
                } else {
                    let dnp = controls::checkbox(ui, &mut options.exclude_dnp, "Leave out do-not-populate parts");
                    automation::publish(ui, &dnp, dialog_target!("step_export", "exclude_dnp"));
                }
                ui.label("Export origin (mm, +Y up, +Z above board)");
                ui.horizontal(|ui| {
                    for (axis, nm) in ["X", "Y", "Z"].into_iter().zip(&mut options.origin_nm) {
                        let label = ui.label(axis);
                        let mut mm = *nm as f64 / 1_000_000.;
                        if ui
                            .add(egui::DragValue::new(&mut mm).speed(0.01).max_decimals(6).range(-1_000_000.0..=1_000_000.0))
                            .labelled_by(label.id)
                            .changed()
                        {
                            *nm = (mm * 1_000_000.).round() as i64;
                        }
                    }
                });
            });
        };
        let closing = shell::form_dialog_width(ctx, "step_export", "Export STEP", 400., &mut edit, body, |ui, edit| {
            if edit.running.is_some() {
                ui.label("Writing the STEP assembly…");
            } else if let Some(error) = &edit.error {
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
            edit.error = None;
            match self.start_step_export(ctx, edit.options.clone()) {
                Ok(running) => edit.running = Some(running),
                Err(error) => edit.error = Some(error),
            }
        }
        self.dialog = Dialog::StepExport(edit);
    }

    /// Capture the snapshot, board, model catalog and file name, and start the export on a
    /// worker. Nothing is read or written on this thread. Returns why no export started.
    fn start_step_export(&self, ctx: &egui::Context, options: step_export::Options) -> Result<Running, String> {
        let project = self.session.snapshot().ok_or("No project is open.")?;
        let target = project.board_target().ok_or("The project has no board.")?;
        let catalog = self.session.model_catalog();
        let stem = output_recipe::default_file_stem(self.files.project_file_name(&self.session).unwrap_or(&project.name));
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        let (send, result) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("pcbcraft-step-export".into())
            .spawn(move || {
                let export = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<Option<step_export::Export>, String> {
                    let board = project.board_view(target).ok_or("The project has no board.")?;
                    step_export::export_cancellable(&project, board, Some(&*catalog), options, &worker_cancel).map_err(|error| error.to_string())
                }))
                .unwrap_or_else(|_| Err("The STEP export stopped before it completed.".into()));
                if let Some(result) = export.transpose() {
                    let _ = send.send(result);
                    ctx.request_repaint();
                }
            })
            .map_err(|error| format!("Could not start the STEP export. {error}"))?;
        Ok(Running { name: format!("{stem}.step"), directory, _cancel: CancelOnDrop(cancel), result })
    }

    /// Hand a finished export's file to the export slot. Any note about placed parts with no
    /// readable model is kept until saving completes, so cancellation stays quiet and the error
    /// slot never hides the saved notice. Returns why there is no file.
    fn offer_step(&mut self, ctx: &egui::Context, running: Running, finished: Result<step_export::Export, String>) -> Result<(), String> {
        let export = finished?;
        let omissions = export.omissions();
        let note = (!omissions.is_empty()).then(|| omissions.join(" "));
        self.file_notice = None;
        self.fabrication_exports.start_file(ctx, board_outputs::Kind::Step, running.name, export.step, running.directory)?;
        self.message = None;
        self.step_export_note = note;
        Ok(())
    }

    /// Show the STEP result after project polling, preserving a simultaneous save notice.
    pub(super) fn finish_step_export_notice(&mut self) {
        let Some(saved) = self.saved_step_notice.take() else { return };
        self.placement_notice = None;
        self.file_notice = Some(match self.file_notice.take() {
            Some(project) => format!("{project} · {saved}"),
            None => saved,
        });
    }
}

/// The worker's result once it has reported; a worker that stopped without reporting is an
/// error. `None` while it still runs.
fn finished(result: &Receiver<Result<step_export::Export, String>>) -> Option<Result<step_export::Export, String>> {
    match result.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(Err("The STEP export stopped before reporting its result.".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dropping a running export signals its worker to stop.
    #[test]
    fn dropping_running_sets_the_cancel_flag() {
        let cancel = Arc::new(AtomicBool::new(false));
        let (_send, result) = mpsc::sync_channel(1);
        let running = Running { name: "board.step".into(), directory: None, _cancel: CancelOnDrop(Arc::clone(&cancel)), result };
        assert!(!cancel.load(Ordering::Relaxed));
        drop(running);
        assert!(cancel.load(Ordering::Relaxed));
    }
}
