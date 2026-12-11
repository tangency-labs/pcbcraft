//! Read-only package review, with independent presentation in each editor pane.
mod check;
mod files;
mod pane;

use crate::{Dialog, PcbApp, ViewId, canvas_camera::Camera, editor_windows};
pub(super) use check::Checks;
pub(super) use files::Files;
use pcbcraft_chrome::workspace::{self, Placement, RibbonTool, ToolIcon};
use pcbcraft_engine::board::fabrication::review::{LayerRole, Package, connectivity::Report};
use std::sync::Arc;

#[derive(Debug)]
struct Opened {
    name: String,
    package: Package,
}

/// The last connectivity check of the package shown in a review, and the session revision it
/// checked against, so a later board or schematic edit marks it out of date.
#[derive(Debug)]
struct Checked {
    revision: u64,
    report: Report,
}

#[derive(Debug, Default)]
pub(super) struct State {
    binding: Arc<()>,
    opened: Option<Arc<Opened>>,
    failure: Option<String>,
    visible: Vec<bool>,
    camera: Camera,
    highlighted: Option<pcbcraft_engine::schematic::Point>,
    tab: usize,
    connectivity: Option<Checked>,
}

impl State {
    /// Duplicate only the completed package and its presentation, with a fresh file owner.
    pub(super) fn fork(&mut self) -> Self {
        Self { opened: self.opened.clone(), visible: self.visible.clone(), camera: self.camera.fork_navigation(), tab: self.tab, ..Self::default() }
    }

    /// The canvas zoom, for the native-only tests of its navigation.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) fn zoom(&self) -> f32 {
        self.camera.zoom()
    }

    /// Fit the current package on the next paint using the shared editor camera.
    pub(super) fn fit(&mut self) {
        self.camera.request_fit();
    }

    /// Replace the package atomically after validation and seed the top-side overlay, with any
    /// top assembly layer over it.
    fn install(&mut self, opened: Arc<Opened>) {
        self.visible = opened
            .package
            .layers
            .iter()
            .map(|layer| {
                matches!(
                    layer.role,
                    LayerRole::TopCopper
                        | LayerRole::TopSilkscreen
                        | LayerRole::TopAssembly
                        | LayerRole::Profile
                        | LayerRole::PlatedDrill
                        | LayerRole::NonPlatedDrill
                )
            })
            .collect();
        self.opened = Some(opened);
        self.highlighted = None;
        self.failure = None;
        self.connectivity = None;
        self.fit();
    }

    /// Set visibility by exact archive member name, independently in each pane.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn set_layer(&mut self, name: &str, visible: bool) -> Result<(), String> {
        let index = self
            .opened
            .as_ref()
            .and_then(|opened| opened.package.layers.iter().position(|layer| layer.name == name))
            .ok_or("No fabrication layer with that filename is open in this pane.")?;
        self.visible[index] = visible;
        Ok(())
    }

    /// Expose the same verified drill tool counts, findings, layer visibility and last
    /// connectivity report, with the session revision it checked, as the pane, and whether a
    /// package read or a connectivity check for this pane is running.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn inspect(&self, files: &Files, checks: &Checks, id: ViewId) -> serde_json::Value {
        let package = self.opened.as_ref().map(|opened| {
            serde_json::json!({
                "filename": opened.name,
                "generator_version": opened.package.generator_version,
                "selected_outputs": opened.package.selected_outputs,
                "layers": opened.package.layers.iter().zip(&self.visible).map(|(layer, visible)| serde_json::json!({
                    "filename": layer.name, "role": layer.role, "visible": visible, "drill_tools": layer.tools,
                })).collect::<Vec<_>>(),
                "findings": opened.package.findings,
            })
        });
        let connectivity = self.connectivity.as_ref().map(|checked| serde_json::json!({"revision": checked.revision, "report": checked.report}));
        serde_json::json!({"package": package, "error": self.failure, "reading": files.reading(id, &self.binding), "checking": checks.checking(id, &self.binding), "connectivity": connectivity})
    }
}

impl PcbApp {
    /// Place a service view through the same workspace choices as Parts Library.
    pub(super) fn place_manufacturing(&mut self, ctx: &egui::Context, placement: Placement) -> Result<(), String> {
        let source = self.views.active.id();
        let (id, host) = match placement {
            Placement::Here => (source, self.views.host),
            Placement::Beside => (self.views.open_beside(source).ok_or("Could not create a Manufacturing pane.")?, self.views.host),
            Placement::Window if !crate::IN_BROWSER => {
                let host = self.views.open_window(source).ok_or("Could not create a Manufacturing window.")?;
                (self.views.hosts[&host].focused, host)
            }
            Placement::Window => return Err("Native windows are unavailable in the browser.".into()),
        };
        let view = self.views.view_mut(id).ok_or("Manufacturing pane is unavailable.")?;
        view.release_input();
        view.definition = None;
        view.library = None;
        view.render = None;
        view.manufacturing.get_or_insert_with(State::default);
        self.library_editors.focus(None)?;
        self.home = false;
        if host == self.views.host {
            self.activate_editor(ctx, id);
        }
        ctx.send_viewport_cmd_to(editor_windows::viewport(host), egui::ViewportCommand::Focus);
        self.repaint_editors(ctx);
        Ok(())
    }

    /// Open a ZIP for the requested review pane, leaving its existing package visible until success.
    pub(super) fn open_fabrication_package(&mut self, ctx: &egui::Context, id: ViewId, path: Option<std::path::PathBuf>) -> Result<(), String> {
        if self.home || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return Err("Finish the current project operation before opening a fabrication ZIP.".into());
        }
        let state = self.views.view_mut(id).and_then(|view| view.manufacturing.as_mut()).ok_or("Choose a Manufacturing pane.")?;
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.manufacturing_files.open(ctx, id, &state.binding, path, directory)?;
        state.failure = None;
        Ok(())
    }

    /// Start checking the package shown in review `id` against the project's board with the
    /// checker behind `pcb.check_fabrication_connectivity`. The pane already holds the verified
    /// package, so the check reuses it instead of rereading the ZIP. The expected nets are read
    /// here, at the current revision; the copper comparison, which can take seconds on a large
    /// board, runs on a worker and [`Self::poll_manufacturing`] installs its report. Edits
    /// nothing. Fails, leaving any earlier report, without a project, board, Manufacturing pane
    /// or open package, or while another check runs.
    pub(super) fn check_package_connectivity(&mut self, ctx: &egui::Context, id: ViewId) -> Result<(), String> {
        if self.manufacturing_checks.busy() {
            return Err("Finish the current connectivity check first.".into());
        }
        let project = self.session.project().ok_or("Open a project with a board first.")?;
        let board = project.board_target().and_then(|target| project.board_view(target)).ok_or("Create a board before checking connectivity.")?;
        let revision = self.session.revision();
        let state = self.views.view_mut(id).and_then(|view| view.manufacturing.as_mut()).ok_or("Choose a Manufacturing pane.")?;
        let opened = state.opened.clone().ok_or("Open a fabrication ZIP first.")?;
        let prepared = board.prepare_fabrication_check(&opened.package);
        self.manufacturing_checks.start(ctx, id, &state.binding, opened, revision, prepared)?;
        state.failure = None;
        Ok(())
    }

    /// Install finished work only in the review that started it, including when that pane is
    /// inactive. A connectivity report is dropped when its pane closed or now shows a different
    /// package; one checked before a later edit is installed and shown as out of date.
    pub(super) fn poll_manufacturing(&mut self, ctx: &egui::Context) {
        if let Some(finished) = self.manufacturing_checks.poll() {
            if let Some(state) = self
                .views
                .view_mut(finished.owner)
                .and_then(|view| view.manufacturing.as_mut())
                .filter(|state| Arc::ptr_eq(&state.binding, &finished.binding))
                .filter(|state| state.opened.as_ref().is_some_and(|opened| Arc::ptr_eq(opened, &finished.package)))
            {
                match finished.report {
                    Ok(report) => state.connectivity = Some(Checked { revision: finished.revision, report }),
                    Err(error) => state.failure = Some(error),
                }
            }
            self.repaint_editors(ctx);
        }
        let Some((id, binding, completion)) = self.manufacturing_files.poll() else { return };
        let Some(state) = self.views.view_mut(id).and_then(|view| view.manufacturing.as_mut()).filter(|state| Arc::ptr_eq(&state.binding, &binding))
        else {
            return;
        };
        match completion {
            Ok(Some(opened)) => state.install(opened),
            Ok(None) => {}
            Err(error) => state.failure = Some(error),
        }
        self.repaint_editors(ctx);
    }

    /// Paint the focused review with the standard shell and pane host, without project edit keys.
    pub(super) fn manufacturing_frame(&mut self, ui: &mut egui::Ui, integrated: bool) -> egui::Rect {
        let ctx = ui.ctx().clone();
        let enabled = matches!(self.dialog, Dialog::None) && !self.files.busy() && !self.project_action_pending();
        let previous = std::mem::replace(&mut self.integrated_titlebar, integrated);
        self.app_bar(ui, enabled);
        self.integrated_titlebar = previous;
        let area = ui
            .add_enabled_ui(enabled, |ui| {
                if self.home && self.views.host == self.views.main {
                    self.status(ui);
                    let area = ui.available_rect_before_wrap();
                    self.home_page(ui);
                    return area;
                }
                self.manufacturing_ribbon(ui);
                if let Some(error) = &self.message {
                    ui.add(egui::Label::new(pcbcraft_chrome::shell::error(error.as_str())).wrap());
                } else if let Some(notice) = &self.file_notice {
                    ui.add(egui::Label::new(pcbcraft_chrome::shell::dim(notice.as_str())).wrap());
                }
                let area = ui.available_rect_before_wrap();
                self.editor_workspace(ui, area);
                #[cfg(not(target_arch = "wasm32"))]
                if self.views.host == self.views.main {
                    self.host_assistant(&ctx, Some(area), enabled, self.session.project().is_some());
                }
                area
            })
            .inner;
        let dialog_host = self.dialog_host();
        if self.views.host == dialog_host {
            self.project_dialogs(&ctx);
        }
        area
    }

    /// Use the standard picker and layout tools in the read-only workspace ribbon.
    fn manufacturing_ribbon(&mut self, ui: &mut egui::Ui) {
        let entries = self.workspace_entries();
        let search = self.command_search_shortcut();
        let id = self.views.active.id();
        let setup = self.output_setup_tool();
        let Some(state) = self.views.active.manufacturing.as_mut() else { return };
        let loaded = state.opened.is_some();
        let mirrored = state.camera.mirrored();
        let mut tab = state.tab;
        let docked = self.views.host == self.views.main;
        let ready = !self.manufacturing_files.busy();
        let checking = self.manufacturing_checks.busy();
        let latest = self.fabrication_exports.latest(&self.session).map(std::path::Path::to_owned);
        let board = self.session.project().and_then(|project| project.board_target()).is_some();
        let mut open = vec![setup, tool(ToolIcon::Shared("folder"), "Open ZIP", "Open a PCBcraft fabrication ZIP", ready)];
        if latest.is_some() {
            open.push(tool(ToolIcon::Outputs, "Last export", "Open the last saved fabrication ZIP", ready));
        }
        let check = open.len();
        open.push(tool(ToolIcon::Erc, "Check connectivity", "Check the package copper against the schematic nets", loaded && board && !checking));
        let view = [
            tool(ToolIcon::Fit, "Fit", "Fit fabrication artwork", loaded),
            RibbonTool {
                active: mirrored,
                menu_check: Some(pcbcraft_chrome::menu::CheckKind::Toggle),
                ..tool(ToolIcon::FlipView, "Flip view", "View from the bottom", loaded)
            },
        ];
        let layout = [
            tool(ToolIcon::SplitView, "Split", "Split Manufacturing workspace", true),
            tool(ToolIcon::EditorWindow, if docked { "Detach" } else { "Dock" }, "Detach or dock Manufacturing pane", !crate::IN_BROWSER),
            tool(ToolIcon::EditorWindow, "New window", "Open Manufacturing in a new window", !crate::IN_BROWSER),
        ];
        let (mut package_action, mut view_action, mut layout_action) = (None, None, None);
        let response = workspace::ribbon(
            ui,
            "Manufacturing",
            &["Review", "View"],
            &mut tab,
            workspace::Workspaces { entries: &entries, search: search.as_deref(), ..crate::WORKSPACES },
            &[],
            |ui, shown| {
                if shown == 0 {
                    package_action = workspace::ribbon_group(ui, "Package", &open);
                }
                view_action = workspace::ribbon_group(ui, "Canvas", &view);
                if shown == 1 {
                    layout_action = workspace::ribbon_group(ui, "Layout", &layout);
                }
            },
        );
        state.tab = tab;
        match view_action {
            Some(0) => state.fit(),
            Some(1) => state.camera.set_mirrored(!mirrored),
            _ => {}
        }
        if let Some(action) = layout_action {
            match action {
                0 => self.split_editors(ui.ctx(), !self.views.is_split()),
                1 => self.toggle_editor_window(ui.ctx()),
                // One Manufacturing view, not a copy of the window's layout.
                _ => self.queue_view_action(ui.ctx(), self.views.active.id(), crate::editor_windows::ViewAction::OpenWindow),
            }
        }
        match package_action {
            Some(0) => self.begin_output_setup(),
            Some(action) if action == check => {
                if let Err(error) = self.check_package_connectivity(ui.ctx(), id)
                    && let Some(state) = self.views.active.manufacturing.as_mut()
                {
                    state.failure = Some(error);
                }
            }
            Some(action) => {
                if let Err(error) = self.open_fabrication_package(ui.ctx(), id, if action == 1 { None } else { latest })
                    && let Some(state) = self.views.active.manufacturing.as_mut()
                {
                    state.failure = Some(error);
                }
            }
            None => {}
        }
        #[cfg(not(target_arch = "wasm32"))]
        if response.search {
            self.open_command_search(ui.ctx());
        }
        if let Some(pick) = response.workspace {
            self.pick_workspace(ui.ctx(), pick);
        }
    }
}

fn tool<'a>(icon: ToolIcon, label: &'a str, description: &'static str, enabled: bool) -> RibbonTool<'a> {
    RibbonTool { icon, label, description, shortcut: "", enabled, active: false, menu_check: None }
}
