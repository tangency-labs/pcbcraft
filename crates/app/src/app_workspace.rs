//! Shell workspace navigation keeps library documents independent of project view targets.
use crate::{Dialog, PcbApp, WORKSPACES, Workspace};
use pcbcraft_chrome::workspace::{self, Placement};
use pcbcraft_engine::authoring::Kind;

impl PcbApp {
    /// Guest navigation offers only the two project editors, including through the command.
    fn workspace_available(&self, key: &str) -> bool {
        #[cfg(all(feature = "experimental-host-pane", not(target_arch = "wasm32")))]
        if self.embedded_example {
            return matches!(key, "board" | "schematic");
        }
        let _ = key;
        true
    }

    /// Refuse placement of a workspace outside the guest's exposed project editors.
    pub(super) fn require_workspace(&self, key: &str) -> Result<(), String> {
        self.workspace_available(key).then_some(()).ok_or_else(|| "This workspace is unavailable in the embedded editor.".into())
    }

    /// Iterate the picker catalog in display order for both painting and index resolution.
    fn workspace_catalog(&self) -> impl Iterator<Item = workspace::Workspace<'static>> + '_ {
        WORKSPACES.entries.iter().copied().filter(|entry| self.workspace_available(entry.id))
    }

    /// Describe the session shared by the workspaces offered in this picker.
    pub(super) fn workspace_footer(&self) -> &'static str {
        if self.workspace_available("library") { WORKSPACES.footer } else { "Schematic and PCB Layout share this project." }
    }

    /// Identify the visible workspace in the bound host, including definition authoring.
    pub(super) fn workspace_key(&self) -> &'static str {
        if self.views.active.is_simulation() {
            return "simulate";
        }
        if self.views.active.render.is_some() {
            return "render";
        }
        if self.views.active.manufacturing.is_some() {
            return "manufacturing";
        }
        if self.views.active.library.is_some() {
            return "library";
        }
        if let Some(kind) = self.views.active.definition.and_then(|id| self.library_kind(id)) {
            return if kind == Kind::Symbol { "symbol_editor" } else { "footprint_editor" };
        }
        if self.views.active.workspace == Workspace::Board { "board" } else { "schematic" }
    }

    /// Every workspace uses the same contributions and current badge; library documents do
    /// not masquerade as project sheets or physical boards.
    pub(super) fn workspace_entries(&self) -> Vec<workspace::Workspace<'static>> {
        let current = self.workspace_key();
        self.workspace_catalog()
            .map(|mut entry| {
                entry.current = entry.id == current && (!matches!(entry.id, "schematic" | "board") || !self.views.active.unavailable());
                entry
            })
            .collect()
    }

    /// Resolve a presentation index through its stable key before invoking shared navigation.
    pub(super) fn pick_workspace(&mut self, ctx: &egui::Context, pick: workspace::WorkspacePick) {
        let entry = self.workspace_catalog().nth(pick.index);
        if let Some(entry) = entry {
            self.message = self.enter_workspace(ctx, entry.id, pick.placement).err();
        }
    }

    /// GUI and live MCP switch through this boundary. Entering an authoring workspace resumes
    /// its last document, creating one only on first entry. Successful navigation clears an old
    /// library notice. Refused navigation retains the notice and focus.
    pub(super) fn enter_workspace(&mut self, ctx: &egui::Context, key: &str, placement: Placement) -> Result<(), String> {
        self.require_workspace(key)?;
        if !matches!(self.dialog, Dialog::None) || self.files.busy() || self.project_action_pending() {
            return Err("Finish the current project operation before switching workspaces.".into());
        }
        if placement == Placement::Window && !self.supports_native_windows() {
            return Err("Native windows are unavailable in this editor.".into());
        }
        match key {
            "library" => self.place_library_workspace(ctx, placement)?,
            "manufacturing" => self.place_manufacturing(ctx, placement)?,
            #[cfg(not(target_arch = "wasm32"))]
            "render" => self.place_render(ctx, placement)?,
            #[cfg(not(target_arch = "wasm32"))]
            "simulate" => self.place_simulation(ctx, placement)?,
            "symbol_editor" | "footprint_editor" => {
                let kind = if key == "symbol_editor" { Kind::Symbol } else { Kind::Footprint };
                let preferred = self.preferred_library_source();
                self.library_editors.enter(kind)?;
                let id = self.library_editors.active.ok_or("No library document is open.")?;
                self.library_editors.suggest_destination(id, preferred);
                self.place_library_document(ctx, id, placement)?;
            }
            "schematic" | "board" => {
                if self.session.project().is_none() {
                    return Err("Open or create a project to use this workspace.".into());
                }
                self.library_editors.focus(None)?;
                self.home = false;
                let workspace = if key == "board" { Workspace::Board } else { Workspace::Schematic };
                self.open_workspace(workspace, placement, ctx);
            }
            _ => return Err("Unknown workspace.".into()),
        }
        self.library_editors.notice = None;
        ctx.request_repaint();
        Ok(())
    }
}
