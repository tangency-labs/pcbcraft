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

impl PcbApp {
    /// Collect before drawing the bar so file actions can still borrow the application.
    pub(super) fn view_controls(&self) -> impl FnOnce(&mut egui::Ui) -> Option<pcbcraft_chrome::editor::StripAction> + use<> {
        let chips = self.view_chips();
        let entries = self.workspace_entries();
        let split = self.views.is_split();
        let restore = self.views.hosts.get(&self.views.host).is_some_and(|h| h.collapsed.is_some());
        move |ui| pcbcraft_chrome::editor::view_strip(ui, &chips, &entries, split, restore, !crate::IN_BROWSER)
    }

    /// Snapshot only this window's panes. Cached sheets stay in their owning pane.
    pub(super) fn view_chips(&self) -> Vec<pcbcraft_chrome::editor::ViewChip> {
        use workspace::WorkspaceIcon;
        if self.home && self.views.host == self.views.main {
            return Vec::new();
        }
        let Some(host) = self.views.hosts.get(&self.views.host) else { return Vec::new() };
        let closable = host.split() || self.views.host != self.views.main;
        let mut chips = Vec::new();
        let mut titles = std::collections::HashSet::new();
        let mut suffixes = std::collections::HashMap::new();
        for id in host.layout.visible_views() {
            let Some(view) = self.views.view(id) else { continue };
            if !view.auxiliary() && self.session.project().is_none() {
                continue;
            }
            let path = self.view_title(id);
            let icon = if view.is_simulation() {
                WorkspaceIcon::Simulate
            } else if view.render.is_some() {
                WorkspaceIcon::Render
            } else if view.manufacturing.is_some() {
                WorkspaceIcon::Factory
            } else if view.library.is_some() || view.definition.is_some() {
                WorkspaceIcon::Library
            } else if view.workspace == Workspace::Board {
                WorkspaceIcon::Layout
            } else {
                WorkspaceIcon::Schematic
            };
            let name = path.rsplit(" › ").next().unwrap_or(&path);
            let base = match (icon, name) {
                (WorkspaceIcon::Schematic, "Main") => "Schematic",
                (WorkspaceIcon::Layout, "Board") => "PCB Layout",
                _ => name,
            };
            let mut title = base.to_owned();
            while !titles.insert(title.clone()) {
                let n = suffixes.entry(base.to_owned()).or_insert(1);
                *n += 1;
                title = format!("{base} {n}");
            }
            chips.push(pcbcraft_chrome::editor::ViewChip { id: id.0, title, icon, closable, active: self.views.active.id() == id });
        }
        chips
    }

    /// Route title-bar choices through the same active editor, workspace and native drag paths.
    pub(super) fn strip_action(&mut self, ctx: &egui::Context, action: pcbcraft_chrome::editor::StripAction) {
        use crate::editor_windows::ViewAction;
        use pcbcraft_chrome::editor::StripAction;
        if self.navigation_blocked() {
            return;
        }
        let id = self.views.active.id();
        match action {
            StripAction::Focus(key) => self.activate_editor(ctx, crate::ViewId(key)),
            StripAction::Close(key) => self.queue_view_action(ctx, crate::ViewId(key), ViewAction::Close),
            StripAction::Drag(key) => self.begin_editor_drag(ctx, crate::ViewId(key)),
            StripAction::Add(index) => self.pick_workspace(ctx, workspace::WorkspacePick { index, placement: Placement::Beside }),
            StripAction::Toggle => self.toggle_view_size(ctx, id),
            StripAction::Arrange(axis) => {
                if !self.views.is_split() {
                    self.split_editors(ctx, true);
                }
                if let Some(host) = self.views.hosts.get_mut(&self.views.host) {
                    host.layout.arrange(axis);
                    host.rects.clear();
                }
                ctx.request_repaint();
            }
            StripAction::Detach => self.queue_view_action(ctx, id, ViewAction::Detach),
            StripAction::OpenWindow => self.queue_view_action(ctx, id, ViewAction::NewWindow),
            StripAction::OpenBeside => self.queue_view_action(ctx, id, ViewAction::OpenBeside),
        }
    }

    /// Zoom a pane temporarily and keep each independent camera for the restore.
    pub(super) fn toggle_view_size(&mut self, ctx: &egui::Context, id: crate::ViewId) {
        if self.navigation_blocked() {
            return;
        }
        self.activate_editor(ctx, id);
        let split = self.views.is_split();
        self.split_editors(ctx, !split);
        if split && let Some(host) = self.views.hosts.get_mut(&self.views.host) {
            host.keep_copied_cameras_on_reopen = true;
        }
    }
}
