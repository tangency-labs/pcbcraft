//! Read-only package review, with independent presentation in each editor pane.
mod check;
mod files;
mod pane;

use crate::{Dialog, PcbApp, ViewId, board_outputs::AutoReview, canvas_camera::Camera, editor_windows};
pub(super) use check::Checks;
pub(super) use files::Files;
use pcbcraft_chrome::workspace::{self, Placement, RibbonTool, ToolIcon};
use pcbcraft_engine::board::fabrication::review::{
    LayerRole, Mark, Package,
    connectivity::{PadRef, Report},
};
use pcbcraft_engine::schematic::Point;
use std::sync::Arc;

/// Errors take precedence over notices in the status bar, so report both outcomes together.
pub(super) const EXPORT_OPEN_ERROR: &str = "Saved fabrication ZIP. Manufacturing could not open it: ";

/// The package read Home's Gerber Viewer started. It belongs to one visit to Home, and its
/// result waits here until the project result of the same tick has been applied.
#[derive(Debug)]
pub(super) struct HomePackage {
    binding: Arc<()>,
    /// Home was left and shown again after the card was chosen.
    stale: bool,
    /// The automatic review that was waiting when the card was chosen, if any.
    waiting_review: Option<std::sync::Weak<()>>,
    arrived: Option<files::Completion>,
}

#[derive(Debug)]
struct Opened {
    name: String,
    package: Package,
    /// Where each pad named by a copper plot is, so finding rows don't search the plots.
    pads: PadLocations,
}

/// The centre of each named pad's first mark, with the index of its copper layer.
type PadLocations = std::collections::BTreeMap<PadRef, (Point, usize)>;

impl Opened {
    /// Index the pads of a validated package. Copper layers are read in order and the first
    /// plot that marks a pad wins.
    fn new(name: String, package: Package) -> Self {
        let mut pads = PadLocations::new();
        for (index, layer) in package.layers.iter().enumerate().filter(|(_, layer)| layer.copper.is_some()) {
            for pad in &layer.pads {
                let Some([a, b]) = layer.marks.get(pad.marks.start).map(Mark::bounds) else { continue };
                let center = Point { x_nm: a.x_nm.midpoint(b.x_nm), y_nm: a.y_nm.midpoint(b.y_nm) };
                pads.entry(PadRef { reference: pad.reference.clone(), pad: pad.pin.clone() }).or_insert((center, index));
            }
        }
        Self { name, package, pads }
    }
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
    pub(super) camera: Camera,
    highlighted: Option<Point>,
    tab: usize,
    connectivity: Option<Checked>,
}

impl State {
    /// Whether a fabrication package is currently loaded in this pane.
    pub(super) fn is_opened(&self) -> bool {
        self.opened.is_some()
    }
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
    /// Embedded editors reject this workspace before changing the layout.
    pub(super) fn place_manufacturing(&mut self, ctx: &egui::Context, placement: Placement) -> Result<(), String> {
        self.require_workspace("manufacturing")?;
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

    /// Starting a manual open supersedes deferred review. Keep the existing package visible until success.
    pub(super) fn open_fabrication_package(&mut self, ctx: &egui::Context, id: ViewId, path: Option<std::path::PathBuf>) -> Result<(), String> {
        if self.home || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return Err("Finish the current project operation before opening a fabrication ZIP.".into());
        }
        let state = self.views.view_mut(id).and_then(|view| view.manufacturing.as_mut()).ok_or("Choose a Manufacturing pane.")?;
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.manufacturing_files.open(ctx, id, &state.binding, path, directory)?;
        self.fabrication_exports.cancel_auto_open();
        state.failure = None;
        Ok(())
    }

    /// Whether Home's Gerber Viewer can start: no project file job and no other package read.
    pub(super) fn gerber_viewer_ready(&self) -> bool {
        !self.files.busy() && !self.manufacturing_files.busy()
    }

    /// Home's Gerber Viewer: show the fabrication ZIP picker without leaving Home or touching the
    /// workspace. The read belongs to the app, not to a pane, and the picker does not start in
    /// the open project's folder, so the package is not tied to that project.
    /// [`Self::poll_manufacturing`] opens Manufacturing only once a valid package has loaded.
    /// A deferred automatic review that is waiting now is remembered, so that only it is
    /// superseded if the package opens. Refused during a project operation, an open dialog or
    /// another package read.
    pub(super) fn open_gerber_viewer(&mut self, ctx: &egui::Context) -> Result<(), String> {
        if self.files.busy() || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return Err("Finish the current project operation before opening a fabrication ZIP.".into());
        }
        let started = self.manufacturing_files.start(ctx, None, None, None)?;
        let binding = Arc::new(());
        self.manufacturing_files.adopt(started, self.views.active.id(), &binding, None);
        let waiting_review = self.fabrication_exports.waiting_review();
        self.home_package = Some(HomePackage { binding, stale: false, waiting_review, arrived: None });
        Ok(())
    }

    /// Showing Home again ends the visit a pending Gerber Viewer request belongs to, so its
    /// package no longer opens.
    pub(super) fn retire_gerber_viewer_request(&mut self) {
        if let Some(pending) = &mut self.home_package {
            pending.stale = true;
        }
    }

    /// Finish the read Home's Gerber Viewer started, once its result has arrived and the
    /// project result of the same tick has been applied. While the visit to Home that chose
    /// it is still up, a valid package enters Manufacturing in the focused view, through the
    /// same boundary as the workspace picker, and supersedes the automatic review that was
    /// waiting when the card was chosen, not one requested later. Nothing else supersedes
    /// that review. Once the user has left Home, or a project has
    /// opened, the view they went to keeps its place and its unfinished input, also when Home
    /// is shown again later: the package is dropped and the status bar says so. A cancelled
    /// picker changes nothing. A failed read, or a workspace that cannot be entered now,
    /// reports in the status bar and leaves Home, the focused view and any package it already
    /// shows as they were.
    pub(super) fn finish_gerber_viewer(&mut self, ctx: &egui::Context) {
        let Some(HomePackage { stale, waiting_review, arrived: Some(completion), .. }) =
            self.home_package.take_if(|pending| pending.arrived.is_some())
        else {
            return;
        };
        match completion {
            Ok(Some(_)) if stale || !self.home => {
                self.message =
                    Some("The fabrication ZIP was not opened because Home was closed first. Choose Gerber Viewer again to open it.".into());
            }
            Ok(Some(opened)) => {
                let id = self.views.active.id();
                match self.enter_workspace(ctx, "manufacturing", Placement::Here) {
                    Ok(()) => {
                        if let Some(waiting) = &waiting_review {
                            self.fabrication_exports.cancel_auto_open_of(waiting);
                        }
                        if let Some(state) = self.views.view_mut(id).and_then(|view| view.manufacturing.as_mut()) {
                            state.install(opened);
                        }
                    }
                    Err(error) => self.message = Some(error),
                }
            }
            Ok(None) => {}
            Err(error) => self.message = Some(error),
        }
        self.repaint_editors(ctx);
    }

    /// Whether live workspace, canvas, picker or modal state should keep focus before review opens.
    /// Dispatch checks raw events after all hosts render, even if a widget consumed them.
    /// For scheduling a follow-up frame only retained work matters.
    fn automatic_review_blocked(&self, ctx: &egui::Context, include_events: bool) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        let choosing_file = crate::native_picker::NativePicker::busy(ctx);
        #[cfg(target_arch = "wasm32")]
        let choosing_file = false;
        let typed = |input: &egui::InputState| {
            use egui::Event;
            input.raw.events.iter().any(|event| {
                matches!(
                    event,
                    Event::Key { pressed: true, .. }
                        | Event::Text(_)
                        | Event::Ime(_)
                        | Event::Copy
                        | Event::Cut
                        | Event::Paste(_)
                        | Event::PasteImage(_)
                )
            })
        };
        let arriving = include_events && ctx.input(|input| input.pointer.any_released());
        let host_input = self
            .views
            .hosts
            .keys()
            .any(|&host| ctx.input_for(editor_windows::viewport(host), |input| input.pointer.any_down() || (include_events && typed(input))));
        self.home
            || self.windows.has_active_drag()
            || arriving
            || host_input
            || self.clipboard_request.is_some()
            || self.views.has_pending_input(&self.session)
            || egui::DragAndDrop::payload::<crate::PartDrag>(ctx).is_some()
            // The main render slot is restored between frames, even when a child owns the offer.
            || self.message.as_deref().is_some_and(|message| {
                self.views.hosts.values().filter_map(|host| self.views.view(host.focused)).any(|view| view.board.dimension.offered(message))
            })
            || self.has_library_gesture()
            || self.files.busy()
            || choosing_file
            || self.theme_import.busy()
            || self.canvas_scheme_files.busy()
            || self.library_editors.busy()
            || self.library_sources.busy()
            || self.project_action_pending()
            || !matches!(self.dialog, Dialog::None)
            || self.fabrication_exports.busy()
            || self.manufacturing_files.busy()
            || self.manufacturing_checks.busy()
            // Review may focus another viewport, not just the host being rendered.
            || self.views.hosts.keys().any(|&host| self.host_catalog_is_modal(host) || self.host_catalog_is_dragging(host))
    }

    /// Leave focus alone during an inline draft, board check, dialog, native picker,
    /// workspace drag, modal catalog, project operation, save or package read.
    /// Only the current export can start, once, on the first unblocked frame.
    pub(super) fn open_saved_fabrication_when_ready(&mut self, ctx: &egui::Context) {
        if !self.fabrication_exports.auto_open_pending() {
            return;
        }
        let blocked = self.automatic_review_blocked(ctx, true);
        if let Some((path, save)) = self.fabrication_exports.take_auto_open(&self.session, blocked)
            && let Err(error) = self.open_exported_fabrication_package(ctx, path, save)
        {
            self.message = Some(format!("{EXPORT_OPEN_ERROR}{error}"));
        }
    }

    /// Schedule one follow-up frame when the last blocker cleared during this frame's UI pass.
    pub(super) fn repaint_for_saved_fabrication(&self, ctx: &egui::Context) {
        if self.fabrication_exports.auto_open_pending() && !self.automatic_review_blocked(ctx, false) {
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }

    /// Open or focus a Manufacturing pane and load a saved fabrication ZIP in it.
    /// Prefer a visible Manufacturing pane, then a retained tab or collapsed split, before opening one beside
    /// the active view. Preconditions are checked and the review worker is started before the
    /// layout or focus changes, so a refusal or a worker that cannot start leaves the workspace
    /// unchanged. Once the pane exists, the started worker is bound to it.
    fn open_exported_fabrication_package(&mut self, ctx: &egui::Context, path: std::path::PathBuf, save: AutoReview) -> Result<(), String> {
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        let started = self.manufacturing_files.start(ctx, Some(path), directory, Some(save.bytes.clone()))?;
        let existing = if self.views.active.manufacturing.is_some() {
            Some((self.views.host, self.views.active.id()))
        } else {
            let hosts = std::iter::once(self.views.host).chain(self.views.host_order().into_iter().filter(|&host| host != self.views.host));
            [false, true].into_iter().find_map(|retained| {
                hosts.clone().find_map(|host_id| {
                    let host = self.views.hosts.get(&host_id)?;
                    let ids = if retained { host.collapsed.as_ref().unwrap_or(&host.layout).views() } else { host.layout.visible_views() };
                    let id = ids.into_iter().find(|&id| self.views.view(id).is_some_and(|view| view.manufacturing.is_some()))?;
                    Some((host_id, id))
                })
            })
        };
        let id = if let Some((host, id)) = existing {
            self.library_editors.focus(None)?;
            // Restore the remembered groups before activation: parked views have no visible owner.
            if let Some(entry) = self.views.hosts.get_mut(&host)
                && entry.parked.contains(&id)
                && let Some(layout) = entry.collapsed.take()
            {
                entry.layout = layout;
                entry.parked.clear();
                entry.keep_copied_cameras_on_reopen = false;
                entry.rects.clear();
            }
            if host == self.views.host {
                self.activate_editor(ctx, id);
            } else if let Some(entry) = self.views.hosts.get_mut(&host) {
                entry.focused = id;
                entry.layout.activate(id);
                if let Some(collapsed) = &mut entry.collapsed {
                    collapsed.activate(id);
                }
            }
            ctx.send_viewport_cmd_to(editor_windows::viewport(host), egui::ViewportCommand::Focus);
            self.repaint_editors(ctx);
            id
        } else {
            self.place_manufacturing(ctx, Placement::Beside)?;
            self.views.active.id()
        };
        let state = self.views.view_mut(id).and_then(|view| view.manufacturing.as_mut()).ok_or("Manufacturing pane is unavailable.")?;
        self.manufacturing_files.adopt(started, id, &state.binding, Some(save));
        state.failure = None;
        Ok(())
    }

    /// Start checking the package shown in review `id` against the project's board with the
    /// checker behind `pcb.check_fabrication_connectivity`. The pane already holds the verified
    /// package, so the check reuses it instead of rereading the ZIP. The expected nets are read
    /// here, at the current revision; the copper comparison, which can take seconds on a large
    /// board, runs on a worker and [`Self::poll_manufacturing`] installs its report. Edits
    /// nothing. Fails, leaving any earlier report, without a project, board, Manufacturing pane
    /// or open package, or while another check runs. The browser has no worker for the
    /// comparison, so it refuses there instead of freezing the page.
    pub(super) fn check_package_connectivity(&mut self, ctx: &egui::Context, id: ViewId) -> Result<(), String> {
        if crate::IN_BROWSER {
            return Err(CHECK_NEEDS_DESKTOP.into());
        }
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
    /// inactive. A project switch discards both success and failure of an automatic read, not
    /// a manual read or the displayed package. Drop a connectivity report if its pane closed or
    /// now shows a different package; show a report from before a later edit as out of date.
    /// A read started by Home's Gerber Viewer belongs to no pane: its result is kept for
    /// [`Self::finish_gerber_viewer`].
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
        let Some((id, binding, save, completion)) = self.manufacturing_files.poll() else { return };
        if save.as_ref().is_some_and(|save| !save.source.current(&self.session)) {
            // The pane can survive a project switch. Stop showing the busy state there.
            self.repaint_editors(ctx);
            return;
        }
        if let Some(pending) = self.home_package.as_mut().filter(|pending| Arc::ptr_eq(&pending.binding, &binding)) {
            pending.arrived = Some(completion);
            return;
        }
        let Some(state) = self.views.view_mut(id).and_then(|view| view.manufacturing.as_mut()).filter(|state| Arc::ptr_eq(&state.binding, &binding))
        else {
            return;
        };
        match completion {
            Ok(Some(opened)) => state.install(opened),
            Ok(None) => {}
            Err(error) => {
                if save.is_some_and(|save| save.binding.upgrade().is_some()) {
                    self.message = Some(format!("{EXPORT_OPEN_ERROR}{error}"));
                }
                state.failure = Some(error);
            }
        }
        self.repaint_editors(ctx);
    }

    /// Paint the focused review with the standard shell and pane host, without project edit keys.
    /// The bottom status bar names the project and shows the error, else the latest notice.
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
                // Messages live in the painted status bar, as in the schematic and board.
                let name = self.session.project().map_or("No project open", |project| project.name.as_str());
                pcbcraft_chrome::shell::status_bar(
                    ui,
                    |ui| {
                        // A long name truncates first, so the message keeps room.
                        ui.scope(|ui| {
                            ui.set_max_width(ui.available_width() * 0.4);
                            ui.label(pcbcraft_chrome::shell::dim(name));
                        });
                        pcbcraft_chrome::shell::status_message(ui, self.message.as_deref(), self.file_notice.as_deref());
                    },
                    |_| {},
                );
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
        open.push(check_tool(crate::IN_BROWSER, loaded && board && !checking));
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
            workspace::Workspaces { entries: &entries, search: Some(&search), ..crate::WORKSPACES },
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
        if response.search {
            self.open_command_search(ui.ctx());
        }
        if let Some(pick) = response.workspace {
            self.pick_workspace(ui.ctx(), pick);
        }
    }
}

/// Why Check connectivity is disabled in the browser.
const CHECK_NEEDS_DESKTOP: &str = "Check connectivity needs the desktop app";

/// The Check connectivity command, enabled when `ready`. In the browser it is always disabled and
/// its tooltip and accessible name say why: the comparison would block the page.
fn check_tool(in_browser: bool, ready: bool) -> RibbonTool<'static> {
    let description = if in_browser { CHECK_NEEDS_DESKTOP } else { "Check the package copper against the schematic nets" };
    tool(ToolIcon::Erc, "Check connectivity", description, ready && !in_browser)
}

fn tool<'a>(icon: ToolIcon, label: &'a str, description: &'static str, enabled: bool) -> RibbonTool<'a> {
    RibbonTool { icon, label, description, shortcut: "", enabled, active: false, menu_check: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A detached field can receive its first input before the root sees a retained draft.
    #[test]
    fn detached_editor_input_blocks_automatic_review() {
        let mut app = PcbApp { home: false, ..Default::default() };
        let host = app.views.open_window(app.views.active.id()).unwrap();
        let viewport_id = editor_windows::viewport(host);
        let ctx = egui::Context::default();
        let key = egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        for events in [vec![key], vec![], vec![egui::Event::Text("a".into())], vec![]] {
            let busy = !events.is_empty();
            let mut raw = egui::RawInput { viewport_id, events, ..Default::default() };
            raw.viewports.entry(viewport_id).or_default();
            // Queued child input is invisible until its pass and can be consumed during it.
            if busy {
                assert!(!app.automatic_review_blocked(&ctx, true));
            }
            ctx.run_ui(raw, |ui| ui.ctx().input_mut(|input| input.events.clear())).textures_delta.clear();
            assert_eq!(app.automatic_review_blocked(&ctx, true), busy);
            assert!(!app.automatic_review_blocked(&ctx, false));
        }
    }

    /// The browser disables Check connectivity with its reason, whatever is open; the desktop
    /// enables it when a package and board are ready and no check runs.
    #[test]
    fn check_connectivity_is_disabled_with_a_reason_in_the_browser() {
        for ready in [false, true] {
            let browser = check_tool(true, ready);
            assert!(!browser.enabled);
            assert_eq!(browser.description, CHECK_NEEDS_DESKTOP);
            let desktop = check_tool(false, ready);
            assert_eq!(desktop.enabled, ready);
            assert_ne!(desktop.description, CHECK_NEEDS_DESKTOP);
            assert_eq!(desktop.label, browser.label, "the live handle is the same on both");
        }
    }
}
