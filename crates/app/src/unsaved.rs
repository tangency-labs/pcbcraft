//! The unsaved-changes question asked before closing the window, starting a new project or
//! opening another: **Save**, **Don't Save** or **Cancel**, with shared Craft dialog styling.
//!
//! Native window Close dismisses just that window while another editor survives. The last
//! editor and explicit File → Quit / Ctrl+Q use one project-close decision. The browser keeps
//! its own leave warning on while the project has unsaved changes (see [`PcbApp::warn_before_leaving`]).

use egui::{ViewportCommand, ViewportId};

use super::{Dialog, IN_BROWSER, PcbApp, shell};

/// What the person was doing when the open project's unsaved changes had to be answered for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Then {
    Close,
    /// Unload the project and show Home while the application remains open.
    CloseProject,
    New,
    /// Start an empty project in PCB layout after the same save decision as New Project.
    NewBoard,
    Open,
    /// Open a fresh copy of the bundled example with this stable ID.
    OpenExample(&'static str),
    #[cfg(not(target_arch = "wasm32"))]
    ImportKiCad,
    #[cfg(not(target_arch = "wasm32"))]
    ImportEasyEDA,
    /// Pick a project to start a new one from.
    #[cfg(not(target_arch = "wasm32"))]
    NewFromTemplate,
    /// Capture the chosen path so a save can reorder history without changing the destination.
    #[cfg(not(target_arch = "wasm32"))]
    OpenRecent(std::path::PathBuf),
}

/// An action held back until the running file operation finishes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Waiting {
    /// Closing was requested while a file operation ran: decide once it ends, asking if anything
    /// is still unsaved.
    ToDecide(Then),
    /// The person answered Save: carry on only if that save leaves nothing unsaved.
    ForSave(Then),
    /// The person answered Don't Save while a file operation ran: carry on once it ends, so its
    /// result is still recorded, whatever is left unsaved.
    Discarding(Then),
}

/// Longest project name shown in the question before it is shortened with an ellipsis.
const SHOWN_NAME: usize = 40;

impl PcbApp {
    /// Close Project is available for an open project when no file action is in flight.
    pub(super) fn can_close_document(&self) -> bool {
        self.can_save_project() && !self.project_action_pending() && matches!(self.dialog, Dialog::None)
    }

    /// Shared Close Project entry point. An unfinished file action keeps its project and owner.
    /// The normal save prompt decides the outcome of unsaved changes.
    pub(super) fn request_close_document(&mut self, ctx: &egui::Context) -> Result<(), String> {
        if !self.can_close_document() {
            return Err("Open a project and finish the current dialog or file operation before closing it.".into());
        }
        self.views.cancel_gestures();
        ctx.send_viewport_cmd_to(crate::editor_windows::viewport(self.views.main), ViewportCommand::Focus);
        self.unless_unsaved(Then::CloseProject, ctx);
        self.repaint_editors(ctx);
        Ok(())
    }

    /// Carry out `then` at once when nothing unsaved would be lost, otherwise ask first.
    /// Displacing a remap or board setup form retires its review without editing either document.
    /// Detach Branch and its canvas mark are dismissed before asking; Cancel does not restore the preview.
    pub(crate) fn unless_unsaved(&mut self, then: Then, ctx: &egui::Context) {
        self.dismiss_library_pin_remap();
        self.dismiss_board_setup();
        self.dismiss_detach_branch(ctx);
        if self.files.dirty(&self.session) {
            self.dismiss_unapplied_preferences();
            self.dialog = Dialog::SaveChanges(then);
        } else {
            self.carry_on(then, ctx);
        }
    }

    /// Distinguish a native window dismissal from explicit Quit. Closing the original window
    /// releases its native surface when editors survive; only the final window or Quit ends the app.
    pub(crate) fn handle_close_request(&mut self, ctx: &egui::Context) {
        if IN_BROWSER || self.close_allowed || !ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        if std::mem::take(&mut self.windows.quit_requested) {
            self.begin_project_close(ctx);
        } else {
            #[cfg(not(target_arch = "wasm32"))]
            self.close_editor_host(crate::editor_layout::HostId::ROOT, ctx);
        }
        if !self.close_allowed {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::CancelClose);
        }
    }

    /// Ask once before ending the project. Running file jobs retain their owner and captured
    /// decision; a repeated request cannot overwrite a pending Save or Don't Save answer.
    /// A displaced remap or board setup form loses its review authority even if the close question
    /// is cancelled. Closing also dismisses Detach Branch and clears its mark before any prompt.
    /// Cancelling the close does not restore the preview.
    pub(super) fn begin_project_close(&mut self, ctx: &egui::Context) {
        self.dismiss_library_pin_remap();
        self.dismiss_board_setup();
        self.dismiss_detach_branch(ctx);
        if self.library_editors.unsaved() || self.library_editors.busy() {
            self.dismiss_unapplied_preferences();
            self.dialog = Dialog::LibraryClose(None);
            ctx.send_viewport_cmd_to(crate::editor_windows::viewport(self.views.main), ViewportCommand::Focus);
            return;
        }
        self.views.cancel_gestures();
        if self.waiting.is_some() || matches!(self.dialog, Dialog::SaveChanges(Then::Close)) {
            return;
        }
        if self.files.busy() || self.reusable_block_busy() {
            self.waiting = Some(Waiting::ToDecide(Then::Close));
            self.file_notice = Some("PCBCraft will close when the file operation finishes".to_owned());
        } else if self.files.dirty(&self.session) {
            self.dismiss_unapplied_preferences();
            ctx.send_viewport_cmd_to(crate::editor_windows::viewport(self.views.main), ViewportCommand::Focus);
            self.dialog = Dialog::SaveChanges(Then::Close);
        } else {
            self.carry_on(Then::Close, ctx);
        }
    }

    /// Once the file operation an action waits on has finished, carry it out if nothing is left
    /// unsaved. If changes remain and a close still needs a decision, ask now. Before asking,
    /// dismiss Detach Branch and clear its canvas mark. Cancel does not restore the preview.
    ///
    /// If the person chose Save, do not ask again when the operation finishes. Any
    /// unsaved work left behind (a cancelled or failed save, or edits made while it ran) keeps the
    /// project open; the save's own status explains why. After Don't Save, carry on regardless.
    /// If the delayed prompt displaces Preferences, roll back unapplied shortcuts. If it displaces
    /// a remap or board setup form, retire its captured review. An open report draft holds the action
    /// until its own Close or Escape, so the action never discards it.
    pub(crate) fn finish_waiting(&mut self, ctx: &egui::Context) {
        if self.files.busy() || self.reusable_block_busy() || matches!(self.dialog, Dialog::Report(_)) {
            return;
        }
        let Some(waiting) = self.waiting.take() else { return };
        let (then, ask) = match waiting {
            Waiting::ToDecide(then) => (then, true),
            Waiting::ForSave(then) => (then, false),
            Waiting::Discarding(then) => {
                self.carry_on(then, ctx);
                return;
            }
        };
        if !self.files.dirty(&self.session) {
            self.carry_on(then, ctx);
        } else if ask {
            self.dismiss_unapplied_preferences();
            self.dismiss_library_pin_remap();
            self.dismiss_board_setup();
            self.dismiss_detach_branch(ctx);
            self.dialog = Dialog::SaveChanges(then);
        }
    }

    /// Stop waiting for a stalled open (see `ProjectFiles::abandon`): a live client names the
    /// job it observed, the person closing names none. A held action goes on as
    /// [`Self::finish_waiting`] decides once no job runs. An abandoned startup open returns no
    /// poll result, so its terminal-report arming is cleared here; a refused abandon leaves the
    /// arming alone.
    pub(crate) fn stop_waiting_for_file(&mut self, expected: Option<u64>) -> Result<(), String> {
        self.message = Some(self.files.abandon(expected)?);
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.startup_open_pending = false;
            self.startup_live_mcp = None;
        }
        self.file_notice = None;
        Ok(())
    }

    /// Drop a KiCad or EasyEDA "Loading" dialog once no file job runs. The job's own result
    /// replaces the dialog; an abandoned or cancelled job leaves none, and this runs on the
    /// unpainted tick so a minimized window does not keep refusing commands behind it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn clear_idle_import_loading(&mut self) {
        let loading = matches!(
            self.dialog,
            Dialog::KiCadImport(crate::kicad_import_ui::Status::Loading) | Dialog::EasyEDAImport(crate::easyeda_import_ui::Status::Loading)
        );
        if loading && !self.files.busy() {
            self.dialog = Dialog::None;
        }
    }

    /// Close at once while a save still runs, as the person chose in the Close Project wait. The
    /// process ends with the worker: an archive is replaced atomically and a folder save's journal
    /// completes or rolls back on the next open, so the project on disk is the earlier or the
    /// new version (nothing, for a first save). Unsaved edits are lost, which the wait dialog says;
    /// on the desktop the recovery entry stays, since exit with the job still running isn't approved.
    pub(crate) fn close_without_waiting(&mut self, ctx: &egui::Context) {
        self.waiting = None;
        self.file_notice = None;
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.close_keeps_recovery = true;
        }
        self.carry_on(Then::Close, ctx);
    }

    /// Do what the question held back. Closing marks the window as allowed to close and asks again.
    fn carry_on(&mut self, then: Then, ctx: &egui::Context) {
        match then {
            Then::Close => {
                self.close_allowed = true;
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.close_approved_revision = Some(self.session.revision());
                }
                ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
            }
            Then::New => self.start_new_project(),
            Then::CloseProject => self.unload_project(),
            Then::NewBoard => self.start_new_project_in(crate::editor_view::Workspace::Board),
            Then::Open => self.pick_project_file(ctx),
            Then::OpenExample(id) => self.begin_example_open(id, ctx),
            #[cfg(not(target_arch = "wasm32"))]
            Then::ImportKiCad => self.pick_kicad_source(),
            #[cfg(not(target_arch = "wasm32"))]
            Then::ImportEasyEDA => self.pick_easyeda_source(ctx),
            #[cfg(not(target_arch = "wasm32"))]
            Then::NewFromTemplate => self.pick_template(ctx),
            #[cfg(not(target_arch = "wasm32"))]
            Then::OpenRecent(path) => {
                self.file_notice = None;
                self.message = self.files.open_path(path, self.session.revision(), ctx).err();
            }
        }
    }

    /// Retire the saved location and document bindings after the save decision has completed.
    /// Independent library and manufacturing panes use the existing project replacement path.
    fn unload_project(&mut self) {
        self.checkpoint_arrangements();
        self.arrangements.release_project();
        #[cfg(target_arch = "wasm32")]
        let recovery_error = self.browser_recovery.discard_open().err();
        #[cfg(not(target_arch = "wasm32"))]
        let recovery_error: Option<String> = None;
        self.session.close_project();
        self.files.release_project();
        self.views.bind_opened_project(&self.session);
        self.file_notice = None;
        self.message = recovery_error.map(|error| format!("Project closed, but its recovery copy could not be removed: {error}"));
        self.show_home();
        #[cfg(target_arch = "wasm32")]
        self.warn_before_leaving();
    }

    /// Draw the question and act on the answer. Save starts the ordinary save, which asks for a
    /// destination for a project never saved, and `then` follows once it succeeds. Don't Save
    /// carries on without writing anything, after any running file operation ends so that its
    /// result isn't dropped (an Open would replace it). Cancel, Escape or a click outside keep working. The
    /// browser offers no Save here, since a download doesn't confirm the project was kept.
    pub(crate) fn save_changes_dialog(&mut self, ctx: &egui::Context, then: Then) {
        let name = self.session.project().map_or_else(|| "The project".to_owned(), |project| shown_name(&project.name));
        let decision = shell::save_changes(
            ctx,
            &format!("Save changes to {name}?"),
            &format!("{name} has unsaved changes. If you don't save, they are lost."),
            !IN_BROWSER,
            !self.files.busy() && !self.reusable_block_busy(),
        );
        let save = decision == Some(shell::SaveDecision::Save);
        let discard = decision == Some(shell::SaveDecision::Discard);
        if save {
            self.save_project_file(None, ctx);
            if self.message.is_none() {
                self.waiting = Some(Waiting::ForSave(then));
            }
        } else if discard && (self.files.busy() || self.reusable_block_busy()) {
            self.waiting = Some(Waiting::Discarding(then));
            self.file_notice = Some("Continuing when the file operation finishes".to_owned());
        } else if discard {
            self.carry_on(then, ctx);
        } else if decision.is_none() {
            self.dialog = Dialog::SaveChanges(then);
        }
    }

    /// Keep the browser's leave-page warning on exactly while the project has unsaved changes.
    /// Downloads leave it on, because a download doesn't confirm the project was kept.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn warn_before_leaving(&mut self) {
        let unsaved = self.files.dirty(&self.session) || self.library_editors.unsaved();
        if self.leave_warning != Some(unsaved) {
            self.leave_warning = Some(unsaved);
            super::project_files::warn_before_leaving(unsaved);
        }
    }
}

/// Shorten a long project name for the question, keeping whole characters.
fn shown_name(name: &str) -> String {
    if name.chars().count() <= SHOWN_NAME { name.to_owned() } else { format!("{}…", name.chars().take(SHOWN_NAME - 1).collect::<String>()) }
}

#[cfg(test)]
mod tests {
    /// Long names are cut to a fixed number of whole characters; short ones are shown as they are.
    #[test]
    fn long_names_are_shortened_for_the_question() {
        assert_eq!(super::shown_name("Untitled"), "Untitled");
        let long = "é".repeat(super::SHOWN_NAME + 5);
        let shown = super::shown_name(&long);
        assert_eq!(shown.chars().count(), super::SHOWN_NAME);
        assert!(shown.ends_with('…'));
    }
}
