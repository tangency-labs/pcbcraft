//! The open editor as the live dispatcher sees it: the window commands it offers, the refusals
//! its dialogs and jobs impose, and the handlers its controls use. The desktop's local MCP
//! connection and command search run through it, and so does command search in the browser,
//! which has no connection.

use pcbcraft_engine::{Session, error_codes::ErrorCode, is_footprint_revision};
use pcbcraft_mcp::{Failure, live::Editor};
use serde_json::Value;

use crate::{Dialog, PcbApp};

/// The window and UI input commands every open editor offers, described like engine commands.
/// The browser offers none: its catalog is the engine commands alone.
pub(crate) fn described_window_commands() -> Vec<Value> {
    #[cfg(test)]
    WINDOW_CATALOG_BUILDS.with(|builds| builds.set(builds.get() + 1));
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut commands = crate::window_commands::window_catalog();
        commands.extend(crate::ui_automation::catalog());
        commands
    }
    // shortcut: window command handlers are native-only, so the browser lists engine commands; offer them once those handlers build for the web.
    #[cfg(target_arch = "wasm32")]
    Vec::new()
}

#[cfg(test)]
thread_local! {
    /// How often this thread described the editor's window commands, for any purpose (a whole
    /// discovery or the one-time [`live_catalog_revision`]), for tests that check a cached
    /// catalog is reused rather than rebuilt.
    pub(crate) static WINDOW_CATALOG_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The [`catalog_revision`](pcbcraft_engine::command_api::catalog_revision) of the live catalog
/// every open editor offers. The window and UI catalogs are fixed for the process, so it is
/// computed (one catalog build) the first time it is asked for and reused after that.
pub(crate) fn live_catalog_revision() -> &'static str {
    static REVISION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    REVISION.get_or_init(|| pcbcraft_engine::command_api::catalog_revision(&pcbcraft_mcp::live::live_catalog(described_window_commands())))
}

/// The open editor as the live connection sees it, for one request on the editor thread.
pub(super) struct LiveEditor<'a> {
    pub(super) app: &'a mut PcbApp,
    pub(super) ctx: &'a egui::Context,
}

impl LiveEditor<'_> {
    /// The dialog, file job or project action that holds `command`, as the GUI disables its
    /// controls. `file.abandon` is how a client releases a stalled file job, so nothing holds it;
    /// the library item deletion and pin remap reviews let their own command act on their dialog.
    fn modal_blocker(&self, command: &str) -> Option<crate::dialog_report::Blocker> {
        #[cfg(not(target_arch = "wasm32"))]
        if command == crate::kicad_import_ui::CLOSE_REPORT || command == crate::easyeda_import_ui::CLOSE_REPORT {
            return None;
        }
        if command == "file.abandon" {
            return None;
        }
        let app = &*self.app;
        #[cfg(not(target_arch = "wasm32"))]
        let item_delete_review = matches!(&app.dialog, Dialog::DeleteLibraryItem(draft) if draft.command() == command);
        #[cfg(target_arch = "wasm32")]
        let item_delete_review = false;
        let pin_remap_review = command == "app.library_pin_remap" && matches!(app.dialog, Dialog::LibraryPinRemap(_));
        // Reading the displayed ERC report exempts only its dialog, not a pending file or project action.
        let erc_report = command == pcbcraft_engine::erc::REPORT && matches!(app.dialog, Dialog::NoConnects(_));
        app.editor_blocker(item_delete_review || pin_remap_review || erc_report)
    }

    /// Why the editor cannot run `command` now, in the order the GUI would stop it, with the
    /// dialog, file job or project action when that is what holds it. `None` lets it run.
    fn refuse(&self, command: &str) -> Option<(String, Option<crate::dialog_report::Blocker>)> {
        let app = &*self.app;
        #[cfg(not(target_arch = "wasm32"))]
        if app.automation.busy() {
            return Some(("Wait for the queued UI input to complete, or cancel it, before running another command".into(), None));
        }
        if let Some(reason) = app.library_sources.command_refusal(command) {
            return Some((reason.into(), None));
        }
        // Footprint apply is a PCB command, not a member of the `library.*` family.
        if is_footprint_revision(command) && (app.library_sources.mutating() || app.library_sources.installing()) {
            return Some(("Finish the current library folder operation before changing its sources or editors".into(), None));
        }
        if app.library_editors.publisher.busy()
            && matches!(command, pcbcraft_engine::library::sources::LOAD | pcbcraft_engine::library::sources::REMOVE | "app.library_source")
        {
            return Some(("Finish the current publication before changing library sources".into(), None));
        }
        if app.views.editing_text() {
            return Some((format!("Finish the current text edit before running `{command}`"), None));
        }
        if let Some(blocker) = self.modal_blocker(command) {
            return Some((blocker.message(command), Some(blocker)));
        }
        if app.parts.is_modal()
            && !matches!(command, "window.set_catalog_collection" | "window.set_catalog_mode" | "window.set_catalog_query" | "window.set_panel")
        {
            return Some((format!("Close the Parts Catalog or switch it to compact mode before running `{command}`"), None));
        }
        if pcbcraft_engine::replaces_project(command) && app.files.dirty(&app.session) {
            return Some(("The open project has unsaved changes. Save or discard them in the editor before replacing the project.".to_owned(), None));
        }
        None
    }
}

impl Editor for LiveEditor<'_> {
    /// Removal revokes every addressed board-view worker through the shared command path.
    fn zone_unfill(&mut self, params: &Value) -> Option<Result<Value, pcbcraft_engine::CommandError>> {
        Some(self.app.queue_zone_unfill(self.ctx, params))
    }
    /// Refill returns source-qualified pending state while the existing bounded worker runs, in
    /// the browser too, so a cold pour never blocks the page as the engine's one-call refill would.
    fn zone_refill(&mut self, params: &Value) -> Option<Result<Value, pcbcraft_engine::CommandError>> {
        Some(self.app.queue_zone_refill(self.ctx, params))
    }
    /// UI actions retain normal dialog and text-field interaction rather than bypassing them
    /// through project commands. The queue validates native focus and endpoint ownership.
    /// UI handler refusals read as unavailable, apart from parameters the catalog refuses.
    #[cfg(not(target_arch = "wasm32"))]
    fn ui_command(&mut self, id: &str, params: &Value) -> Result<Value, Failure> {
        crate::ui_automation::check_command(id, params)?;
        self.app.automation_command(self.ctx, id, params).map_err(Failure::from)
    }
    /// Finish a local color Undo or Redo inside the request that moved the history cursor.
    fn restore_local_history(&mut self) {
        self.app.restore_local_history();
        self.app.repaint_editors(self.ctx);
    }
    fn session(&mut self) -> &mut Session {
        &mut self.app.session
    }

    /// Hold commands while an inline edit, dialog, file operation or project close owns the editor, as the
    /// GUI disables its controls. Catalog library, mode, search text and panel commands can use its own
    /// modal controls, including closing the catalog through the same panel command that opened it.
    /// New Project waits for unsaved changes to be saved or
    /// discarded in the editor, which is where the GUI asks.
    fn refusal(&self, command: &str) -> Option<String> {
        self.refuse(command).map(|(reason, _)| reason)
    }

    /// Carry the dialog, file job or project action that refused `command` in `details`
    /// (`blocker`, plus `dialog` for a dialog). Earlier refusals keep empty details.
    fn refusal_failure(&self, command: &str) -> Option<Failure> {
        let (reason, blocker) = self.refuse(command)?;
        let failure = Failure::new(ErrorCode::Unavailable, reason);
        Some(match blocker {
            Some(blocker) => failure.with_details(blocker.details()),
            None => failure,
        })
    }

    fn window_commands(&self) -> Vec<Value> {
        described_window_commands()
    }

    /// The window and UI catalogs are fixed for the process, so the live catalog's revision is
    /// computed once and a conditional discovery of an unchanged revision builds nothing.
    fn catalog_revision(&self) -> Option<String> {
        Some(live_catalog_revision().to_owned())
    }

    /// The editor's windows, views and settings; the browser, which runs no window commands,
    /// reports none.
    fn inspect(&self) -> Value {
        #[cfg(not(target_arch = "wasm32"))]
        {
            crate::window_commands::inspect_editor(self.app)
        }
        #[cfg(target_arch = "wasm32")]
        {
            serde_json::json!({})
        }
    }

    /// An unknown id or parameters the window catalog refuses fail with their own codes;
    /// a handler's refusal reads as unavailable.
    /// The browser lists no window commands and refuses one by id as unavailable.
    fn run_window_command(&mut self, id: &str, params: &Value) -> Result<(), Failure> {
        self.run_window_command_result(id, params).map(|_| ())
    }

    /// Validate and run one window command, returning any compact command-specific acknowledgment
    /// fields. Unknown IDs or parameters the window catalog refuses fail with their own codes;
    /// a handler's refusal reads as unavailable. The browser refuses all window commands.
    fn run_window_command_result(&mut self, id: &str, params: &Value) -> Result<Option<Value>, Failure> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            crate::window_commands::check_command(id, params)?;
            self.app.run_window_command_result(self.ctx, id, params).map_err(Failure::from)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = params;
            Err(Failure::new(ErrorCode::Unavailable, format!("`{id}` is not available in the browser")))
        }
    }
}
