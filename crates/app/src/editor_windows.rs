//! Native hosts borrow one application/session synchronously. Each host keeps its own panels.

#[cfg(not(target_arch = "wasm32"))]
use std::collections::BTreeMap;

use egui::{Context, ViewportCommand, ViewportId};

use crate::{Dialog, IN_BROWSER, PcbApp, ViewInput, editor_layout::HostId};

mod drag;

/// Window presentation and queued view actions never own project data, files or services.
#[derive(Debug, Default)]
pub(super) struct EditorWindows {
    drag: Option<drag::PaneDrag>,
    drag_geometry: std::collections::BTreeMap<HostId, drag::HostGeometry>,
    spawn_positions: std::collections::BTreeMap<HostId, egui::Pos2>,
    pub(super) bounds: std::collections::BTreeMap<HostId, crate::arrangements::WindowBounds>,
    restore_bounds: std::collections::BTreeSet<HostId>,
    focused: Option<ViewportId>,
    #[cfg(not(target_arch = "wasm32"))]
    panels: BTreeMap<HostId, Panels>,
    pending: Vec<(ViewInput, ViewAction)>,
    pub(super) quit_requested: bool,
    /// The title last sent to the main native window. `None` while that window's host is gone,
    /// so a recreated window, which starts with the startup title, is titled again.
    #[cfg(not(target_arch = "wasm32"))]
    root_title: Option<String>,
}

impl EditorWindows {
    /// Whether an in-process pane drag or queued view-layout transition is still active.
    pub(super) fn has_active_drag(&self) -> bool {
        self.drag.is_some() || !self.pending.is_empty()
    }
}

/// The application name in native window titles, shown alone or after the window's document.
pub const APP_TITLE: &str = "PCBCraft";

/// The desktop application ID shared by every native PCBcraft window.
///
/// It names the Linux desktop entry (`io.tangencylabs.pcbcraft.desktop`) and its icon, so it is
/// the Wayland `app_id` and the X11 `WM_CLASS` class that compositors and task managers use to
/// match a window to the launcher, its icon and its pinned entry.
pub const APP_ID: &str = "io.tangencylabs.pcbcraft";

/// The PCBcraft mark as a 256 px PNG, the same artwork as the installed hicolor icon.
#[cfg(not(target_arch = "wasm32"))]
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon/io.tangencylabs.pcbcraft-256.png");

/// The window icon for the main viewport; child viewports inherit it in eframe.
///
/// Decodes the embedded PNG once. Returns `None` only if that bundled image is invalid, in which
/// case the caller keeps eframe's default icon.
#[cfg(not(target_arch = "wasm32"))]
pub fn app_icon() -> Option<std::sync::Arc<egui::IconData>> {
    static ICON: std::sync::OnceLock<Option<std::sync::Arc<egui::IconData>>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| eframe::icon_data::from_png_bytes(APP_ICON_PNG).ok().map(std::sync::Arc::new)).clone()
}

/// Give a native editor viewport the application's integrated title bar.
/// macOS keeps its frame and draws its own window buttons over the bar's left end.
pub fn desktop_window_chrome(viewport: egui::ViewportBuilder) -> egui::ViewportBuilder {
    integrated_window_chrome(viewport, cfg!(target_os = "macos"))
}

/// The window settings behind [`desktop_window_chrome`]. With `macos`, the system frame and its
/// window buttons stay, over content that reaches under a hidden title bar. Otherwise the window has
/// no system decorations, and the integrated title bar draws its own buttons.
fn integrated_window_chrome(viewport: egui::ViewportBuilder, macos: bool) -> egui::ViewportBuilder {
    if macos {
        // AppKit owns edge resizing. Winit cannot begin a native resize from a client gesture.
        viewport
            .with_decorations(true)
            .with_titlebar_shown(false)
            .with_title_shown(false)
            .with_titlebar_buttons_shown(true)
            .with_fullsize_content_view(true)
    } else {
        viewport.with_decorations(false)
    }
}

#[cfg(test)]
#[test]
fn desktop_chrome_hides_the_system_title_bar_and_keeps_macos_buttons_and_resize() {
    let viewport = egui::ViewportBuilder::default().with_title("Board");
    let mac = integrated_window_chrome(viewport.clone(), true);
    assert_eq!(mac.decorations, Some(true));
    assert_eq!(mac.titlebar_shown, Some(false));
    assert_eq!(mac.title_shown, Some(false));
    assert_eq!(mac.titlebar_buttons_shown, Some(true));
    assert_eq!(mac.fullsize_content_view, Some(true));
    assert_eq!(mac.title, viewport.title);
    let client = integrated_window_chrome(viewport.clone(), false);
    assert_eq!(client.decorations, Some(false));
    assert_eq!(client.title, viewport.title);
}

/// The bundled window icon decodes to the 256 px mark that the desktop packages install.
#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn app_icon_decodes_the_bundled_mark() {
    let icon = app_icon().expect("the bundled icon is a valid PNG");
    assert_eq!((icon.width, icon.height), (256, 256));
    assert_eq!(icon.rgba.len(), 256 * 256 * 4);
}

/// The smallest client size of the main native window, in logical points.
pub const MAIN_WINDOW_MIN_SIZE: [f32; 2] = [640.0, 400.0];

/// The smallest client size of a detached editor window, in logical points.
#[cfg(not(target_arch = "wasm32"))]
pub(super) const DETACHED_WINDOW_MIN_SIZE: [f32; 2] = [480.0, 400.0];

/// The native title for a window showing `document`, the same for the main and detached
/// windows. An empty document (Home, or no project open) gives the application name alone.
#[cfg(not(target_arch = "wasm32"))]
fn window_title(document: &str) -> String {
    if document.is_empty() { APP_TITLE.to_owned() } else { format!("{document} — {APP_TITLE}") }
}

/// Presentation actions address an existing view, independently of its current render slot.
#[derive(Clone, Debug)]
pub(super) enum ViewAction {
    Browse(crate::project_browser::Action),
    Workspace {
        workspace: crate::editor_view::Workspace,
        placement: pcbcraft_chrome::workspace::Placement,
    },
    /// New window: a native host laid out like the addressed view's window.
    NewWindow,
    /// Open in new window: the addressed view alone in a new native host.
    OpenWindow,
    Detach,
    Dock,
    OpenBeside,
    OpenAt(pcbcraft_chrome::editor::DockSide),
    OpenInto(ViewInput, Option<pcbcraft_chrome::editor::DockSide>),
    Close,
    MoveBeside(ViewInput),
    MoveTo(ViewInput, pcbcraft_chrome::editor::DockSide),
    MoveToWindow(ViewInput, pcbcraft_chrome::editor::DockSide),
    Reorder(ViewInput),
    DetachAt(Option<egui::Pos2>),
}

/// Stationary contextual controls belong to one host even as its focused pane changes.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
struct Panels {
    browser: crate::project_browser::ProjectBrowser,
    parts: crate::parts_browser::PartsBrowser,
    nets: crate::net_inspector::NetInspector,
    comments: crate::comments::Comments,
    power_tree: crate::power_tree::View,
    ribbon: usize,
    pointer: Option<pcbcraft_engine::schematic::Point>,
    pointer_next: Option<pcbcraft_engine::schematic::Point>,
    placed: bool,
    properties: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for Panels {
    /// New native hosts use the same Properties visibility as a fresh arrangement.
    fn default() -> Self {
        Self {
            browser: Default::default(),
            parts: Default::default(),
            nets: Default::default(),
            comments: Default::default(),
            power_tree: Default::default(),
            ribbon: 0,
            pointer: None,
            pointer_next: None,
            placed: false,
            properties: crate::arrangements::PanelState::default().properties,
        }
    }
}

/// A host's panel visibility and ribbon tab, as window inspection reports them.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HostPanels {
    pub(super) browser: bool,
    pub(super) parts: bool,
    pub(super) catalog_mode: &'static str,
    pub(super) repeat_placement: bool,
    pub(super) nets: bool,
    pub(super) comments: bool,
    pub(super) properties: bool,
    pub(super) ribbon: usize,
    /// Whether the schematic Browser card is folded to its header.
    pub(super) browser_collapsed: bool,
    /// Whether the Net Inspector card is folded to its header.
    pub(super) nets_collapsed: bool,
    /// Whether the Comments card is folded to its header.
    pub(super) comments_collapsed: bool,
}

/// A viewport's identity belongs to its host, independently of the views displayed inside it.
pub(super) fn viewport(host: HostId) -> ViewportId {
    if host == HostId::ROOT { ViewportId::ROOT } else { ViewportId::from_hash_of(("pcbcraft_editor", host)) }
}

impl PcbApp {
    /// Whether the addressed host's catalog owns modal input, without rebinding the render slot.
    pub(super) fn host_catalog_is_modal(&self, host: HostId) -> bool {
        if host == self.views.host {
            return self.parts.is_modal();
        }
        #[cfg(not(target_arch = "wasm32"))]
        return self.windows.panels.get(&host).is_some_and(|panels| panels.parts.is_modal());
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// Whether the addressed host's compact catalog header is currently being dragged.
    pub(super) fn host_catalog_is_dragging(&self, host: HostId) -> bool {
        if host == self.views.host {
            return self.parts.is_dragging();
        }
        #[cfg(not(target_arch = "wasm32"))]
        return self.windows.panels.get(&host).is_some_and(|panels| panels.parts.is_dragging());
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// Read host presentation without exchanging its render slot or cached document objects.
    pub(super) fn saved_editor_panels(&self, host: HostId) -> crate::arrangements::PanelState {
        if host == self.views.host {
            return crate::arrangements::PanelState {
                browser: self.browser.saved_state(),
                parts: self.parts.saved_state(),
                nets: self.net_inspector.open,
                comments: self.comments.open,
                properties: self.properties_open,
                ribbon: self.ribbon_tab,
            };
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(panels) = self.windows.panels.get(&host) {
            return crate::arrangements::PanelState {
                browser: panels.browser.saved_state(),
                parts: panels.parts.saved_state(),
                nets: panels.nets.open,
                comments: panels.comments.open,
                properties: panels.properties,
                ribbon: panels.ribbon,
            };
        }
        crate::arrangements::PanelState::default()
    }

    /// Restore contextual controls with empty caches, invalidating queued placement actions.
    pub(super) fn restore_editor_panels(&mut self, state: &crate::arrangements::Snapshot) {
        self.windows = EditorWindows::default();
        for (id, host) in self.views.host_order().into_iter().zip(&state.hosts) {
            if let Some(bounds) = &host.bounds {
                self.windows.bounds.insert(id, bounds.clone());
                self.windows.restore_bounds.insert(id);
            }
            let browser = crate::project_browser::ProjectBrowser::from_state(host.panels.browser);
            let parts = crate::parts_browser::PartsBrowser::from_state(&host.panels.parts);
            let mut nets = crate::net_inspector::NetInspector::default();
            nets.open = host.panels.nets;
            let mut comments = crate::comments::Comments::default();
            comments.open = host.panels.comments;
            if id == self.views.host {
                self.browser = browser;
                self.parts = parts;
                self.net_inspector = nets;
                self.comments = comments;
                self.properties_open = host.panels.properties;
                self.ribbon_tab = host.panels.ribbon;
                self.pointer = None;
                self.pointer_next = None;
            } else {
                #[cfg(not(target_arch = "wasm32"))]
                self.windows.panels.insert(
                    id,
                    Panels { browser, parts, nets, comments, properties: host.panels.properties, ribbon: host.panels.ribbon, ..Panels::default() },
                );
            }
        }
    }

    /// Remember settled native bounds. Restored windows are constrained to the currently
    /// reported monitor; positions that cannot be verified fall back beside the visible host.
    pub(super) fn editor_window_geometry(&mut self, ctx: &Context) {
        if IN_BROWSER {
            return;
        }
        let host = self.views.host;
        let info = ctx.input(|input| input.viewport().clone());
        let (Some(outer), Some(inner)) = (info.outer_rect, info.inner_rect) else {
            return;
        };
        if self.windows.restore_bounds.remove(&host) {
            if let Some(saved) = self.windows.bounds.get(&host) {
                let monitor = info.monitor_size.unwrap_or(inner.size());
                let size = egui::vec2(saved.size[0], saved.size[1]).min(monitor).max(egui::vec2(100.0, 100.0));
                let desired = egui::Rect::from_min_size(egui::pos2(saved.position[0], saved.position[1]), size);
                let reachable = egui::Rect::from_min_size(egui::Pos2::ZERO, monitor).contains_rect(desired);
                let position = if reachable { desired.min } else { outer.min };
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(position));
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
                ctx.send_viewport_cmd(ViewportCommand::Maximized(saved.maximized));
                ctx.request_repaint();
            }
            return;
        }
        let bounds = crate::arrangements::WindowBounds {
            position: [outer.min.x, outer.min.y],
            size: [inner.width(), inner.height()],
            maximized: info.maximized.unwrap_or(false),
        };
        if bounds.valid() {
            self.windows.bounds.insert(host, bounds);
        }
    }

    /// Repaint every visible editor after a shared edit or selection intent.
    pub(super) fn repaint_editors(&self, ctx: &Context) {
        for host in self.views.hosts.keys() {
            ctx.request_repaint_of(viewport(*host));
        }
    }

    /// Capture the view's current input address. Modal, pending-project and browser restrictions
    /// apply to every caller; actions execute after all render slots return to the current main host.
    pub(super) fn queue_view_action(&mut self, ctx: &Context, id: crate::ViewId, action: ViewAction) {
        if self.home
            || self.project_action_pending()
            || !matches!(self.dialog, Dialog::None)
            || (IN_BROWSER
                && matches!(
                    action,
                    ViewAction::NewWindow
                        | ViewAction::OpenWindow
                        | ViewAction::Detach
                        | ViewAction::Dock
                        | ViewAction::MoveBeside(_)
                        | ViewAction::DetachAt(_)
                ))
        {
            return;
        }
        if self.views.owner(id).is_some()
            && let Some(source) = self.views.view(id).and_then(|view| view.control_input(&self.session))
        {
            self.windows.pending.push((source, action));
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    /// Detach the primary host's focused view, or explicitly dock the current native pane.
    /// Neither operation targets an arbitrary companion window.
    pub(super) fn toggle_editor_window(&mut self, ctx: &Context) {
        let action = if self.views.host == self.views.main { ViewAction::Detach } else { ViewAction::Dock };
        self.queue_view_action(ctx, self.views.active.id(), action);
    }

    /// Create another native window laid out like the current one, with no intermediate split
    /// or movement of a view.
    pub(super) fn open_editor_window(&mut self, ctx: &Context) {
        self.queue_view_action(ctx, self.views.active.id(), ViewAction::NewWindow);
    }

    /// Apply queued layout actions after every child restores the current main host's slots and panels.
    /// A closed/rebound view or an intervening edit/layout action invalidates its captured input.
    pub(super) fn finish_view_actions(&mut self, ctx: &Context) {
        for (source, action) in std::mem::take(&mut self.windows.pending) {
            if self.home
                || self.project_action_pending()
                || !matches!(self.dialog, Dialog::None)
                || !self.views.view(source.view()).is_some_and(|view| view.control_input(&self.session) == Some(source))
            {
                continue;
            }
            self.apply_view_action(ctx, source.view(), action);
        }
    }

    /// Apply Browser navigation/selection/centering, sheet-tab and ribbon actions, and their
    /// window commands. Call only with the main host bound and no project dialog or action
    /// pending. The deferred queue drops stale captured input before reaching this handler;
    /// invalid Browser targets leave every view unchanged. Unknown views, a sole primary pane's
    /// Close and Dock of an already docked view also leave layouts unchanged.
    pub(super) fn apply_view_action(&mut self, ctx: &Context, id: crate::ViewId, action: ViewAction) {
        match action {
            ViewAction::Browse(crate::project_browser::Action::CloseProject) => self.message = self.request_close_document(ctx).err(),
            ViewAction::Browse(crate::project_browser::Action::SaveBlock(sheet)) => {
                self.begin_save_block_for_sheet(ctx, id, sheet);
            }
            ViewAction::Browse(crate::project_browser::Action::InsertBlock(sheet)) => {
                self.begin_insert_block_for_sheet(ctx, id, sheet, None);
            }
            ViewAction::Browse(action) => {
                self.apply_browser_action(ctx, id, action);
                if matches!(self.dialog, Dialog::Sheet(_) | Dialog::Hierarchy(_) | Dialog::BoardUpdate(_)) {
                    ctx.send_viewport_cmd_to(viewport(self.views.main), ViewportCommand::Focus);
                }
            }
            ViewAction::Workspace { workspace, placement } => self.apply_workspace(id, workspace, placement),
            ViewAction::NewWindow => {
                if let Some((_, copies)) = self.views.open_window_like(id) {
                    self.seed_copied_library_views(&copies);
                }
            }
            ViewAction::OpenWindow => {
                self.views.open_window(id);
            }
            ViewAction::Detach => {
                self.views.detach_view(id);
            }
            ViewAction::Dock => {
                self.views.dock_view(id);
                ctx.send_viewport_cmd_to(viewport(self.views.main), ViewportCommand::Focus);
            }
            ViewAction::OpenBeside => {
                self.views.open_beside(id);
            }
            ViewAction::OpenAt(side) => {
                self.views.open_at(id, Some(side));
            }
            ViewAction::OpenInto(target, side) => {
                if self.views.view(target.view()).is_some_and(|view| view.control_input(&self.session) == Some(target)) {
                    self.views.open_into(id, target.view(), side);
                }
            }
            ViewAction::Close => self.views.close_view(id),
            ViewAction::MoveBeside(target) => {
                if self.views.view(target.view()).is_some_and(|view| view.control_input(&self.session) == Some(target))
                    && self.views.move_beside(id, target.view())
                    && let Some(host) = self.views.owner(id)
                {
                    ctx.send_viewport_cmd_to(viewport(host), ViewportCommand::Focus);
                }
            }
            ViewAction::MoveTo(target, side) => {
                if self.views.view(target.view()).is_some_and(|view| view.control_input(&self.session) == Some(target))
                    && self.views.move_to(id, target.view(), Some(side))
                    && let Some(host) = self.views.owner(id)
                {
                    ctx.send_viewport_cmd_to(viewport(host), ViewportCommand::Focus);
                }
            }
            ViewAction::MoveToWindow(target, side) => {
                if self.views.view(target.view()).is_some_and(|view| view.control_input(&self.session) == Some(target))
                    && self.views.move_to_window(id, target.view(), side)
                    && let Some(host) = self.views.owner(id)
                {
                    ctx.send_viewport_cmd_to(viewport(host), ViewportCommand::Focus);
                }
            }
            ViewAction::Reorder(target) => {
                if self.views.view(target.view()).is_some_and(|view| view.control_input(&self.session) == Some(target)) {
                    self.views.reorder_view(id, target.view());
                }
            }
            ViewAction::DetachAt(position) => {
                let source = self.views.owner(id);
                if let Some(host) = self.views.detach_view(id) {
                    if let Some(position) = position {
                        if source != Some(host) {
                            self.windows.spawn_positions.insert(host, position);
                        }
                        ctx.send_viewport_cmd_to(viewport(host), ViewportCommand::OuterPosition(position));
                    }
                    ctx.send_viewport_cmd_to(viewport(host), ViewportCommand::Focus);
                }
            }
        }
        self.sync_library_bindings();
        self.parts.release_focus(ctx);
        egui::DragAndDrop::clear_payload(ctx);
        self.repaint_editors(ctx);
    }

    /// The search text of `host`'s own Net Inspector, whether or not the host is bound or its
    /// card is showing. A host that has not been drawn yet has none.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn host_net_inspector_query(&self, host: HostId) -> &str {
        if host == self.views.host { self.net_inspector.query() } else { self.windows.panels.get(&host).map_or("", |panels| panels.nets.query()) }
    }

    /// Which contextual panels `host` shows and its ribbon tab, whether or not it is bound.
    /// A host that has not been drawn yet reports the panels it will start with.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn host_panels(&self, host: HostId) -> HostPanels {
        if host == self.views.host {
            return HostPanels {
                browser: self.browser.open,
                parts: self.parts.open,
                catalog_mode: self.parts.presentation(),
                repeat_placement: self.parts.repeats(),
                nets: self.net_inspector.open,
                comments: self.comments.open,
                properties: self.properties_open,
                ribbon: self.ribbon_tab,
                browser_collapsed: self.browser.collapsed,
                nets_collapsed: self.net_inspector.collapsed,
                comments_collapsed: self.comments.collapsed,
            };
        }
        let fresh = Panels::default();
        let panels = self.windows.panels.get(&host).unwrap_or(&fresh);
        HostPanels {
            browser: panels.browser.open,
            parts: panels.parts.open,
            catalog_mode: panels.parts.presentation(),
            repeat_placement: panels.parts.repeats(),
            nets: panels.nets.open,
            comments: panels.comments.open,
            properties: panels.properties,
            ribbon: panels.ribbon,
            browser_collapsed: panels.browser.collapsed,
            nets_collapsed: panels.nets.collapsed,
            comments_collapsed: panels.comments.collapsed,
        }
    }

    /// The search text of `host`'s own Parts Catalog, whether or not the host is bound or its
    /// catalog is showing. A host that has not been drawn yet has none.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn host_catalog_query(&self, host: HostId) -> &str {
        if host == self.views.host { self.parts.query() } else { self.windows.panels.get(&host).map_or("", |panels| panels.parts.query()) }
    }

    /// The library choice of `host`'s own Parts Catalog, whether or not the host is bound or its
    /// catalog is showing. A host that has not been drawn yet shows all libraries.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn host_catalog_collection(&self, host: HostId) -> String {
        if host == self.views.host {
            self.parts.collection_key()
        } else {
            self.windows.panels.get(&host).map_or_else(|| "all".to_owned(), |panels| panels.parts.collection_key())
        }
    }

    /// Whether `host`'s own compact catalog shows only its header, bound or not. A host that has
    /// not been drawn yet starts with the whole catalog.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn host_catalog_header_only(&self, host: HostId) -> bool {
        if host == self.views.host {
            self.parts.header_only()
        } else {
            self.windows.panels.get(&host).is_some_and(|panels| panels.parts.header_only())
        }
    }

    /// Cancel old host input on actual native focus changes, never on repaint. A modal retains
    /// its captured view address until it is submitted or cancelled in the primary window.
    /// An accepted PCB placement handoff can wait for its target host to receive focus; after
    /// that initial handoff, losing focus cancels it normally.
    pub(super) fn editor_window_focus(&mut self, ctx: &Context) {
        let focused = ctx.input(|input| input.focused);
        // Only a just-accepted Update PCB handoff may wait for its originating native host.
        // Once interactive, ordinary focus loss cancels it like every other canvas gesture.
        let waiting = self
            .views
            .active
            .board
            .placement
            .as_ref()
            .is_some_and(|placement| placement.handoff && self.views.active.accepts(placement.source, &self.session));
        let handoff = if waiting { self.views.active.board.placement.take() } else { None };
        if !focused {
            self.views.active.cancel_gesture();
            self.cancel_library_host_gestures();
        } else {
            let host = ctx.viewport_id();
            if self.windows.focused != Some(host) {
                if self.windows.focused.is_some() && self.windows.drag.is_none() && matches!(self.dialog, Dialog::None) {
                    self.views.suspend();
                    self.cancel_library_gestures();
                    egui::DragAndDrop::clear_payload(ctx);
                }
                self.windows.focused = Some(host);
            }
        }
        if let Some(mut placement) = handoff
            && let Some(source) = self.views.active.input(&self.session)
        {
            placement.source = source;
            placement.handoff = !focused;
            self.views.active.board.placement = Some(placement);
        }
    }

    /// Hold editing while a project action awaits a file worker or shutdown is approved.
    /// The merged unsaved-changes controller remains the sole owner of those decisions.
    pub(super) fn project_action_pending(&self) -> bool {
        self.waiting.is_some() || self.close_allowed
    }

    /// Mark explicit Quit separately from window Close, then wake the shared project-close handler.
    pub(super) fn request_project_close(&mut self, ctx: &Context) {
        if !IN_BROWSER {
            self.windows.quit_requested = true;
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
        }
    }

    /// Draw project dialogs once in their owner window (normally the main host). A fields,
    /// marker, package or setup/rules dialog temporarily binds its originating editor for revision validation. Sheet forms, and
    /// any dialog that navigates (a check's Show), can change the focused document, so they restore the host's resulting
    /// focus rather than its old slot: otherwise the canvas shows the new sheet while the Browser, breadcrumb and
    /// Properties keep reading the old one.
    pub(super) fn project_dialogs(&mut self, ctx: &Context) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.render_browse_host().is_some_and(|host| host != self.views.host) {
            return;
        }
        if self.rule_dialog_host().is_some_and(|host| host != self.views.host) {
            return;
        }
        let painting_host = self.views.host;
        let previous = self.views.active.id();
        let sheet_form = matches!(self.dialog, Dialog::Sheet(_) | Dialog::Hierarchy(_));
        let focus: Vec<_> = self.views.hosts.values().map(|host| host.focused).collect();
        if let Some(source) = self.rule_dialog_source() {
            self.views.bind(source.view());
        }
        match &self.dialog {
            Dialog::BoardProperties(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::NativePart(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::EditFields(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::NetLabel(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::Text(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::Footprint(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::BoardUpdate(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::BoardRenumber(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::SplitSheet(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::MergeSheet(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::CommandSearch(search) => {
                if let Some(view) = search.view {
                    self.views.bind(view);
                }
            }
            Dialog::ReplaceText(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::LabelPins(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::UnitSwap(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::NetJoin(review) => {
                self.views.bind(review.source.view());
            }
            Dialog::WireCleanup(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::SaveBlock(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::InsertBlock(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::DetachBranch(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::OutlineCorners(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::Fanout(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::StraightenTracks(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::SelectMatching(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::Code(edit) => {
                self.views.bind(edit.source.view());
            }
            Dialog::ArtworkImport(edit) => {
                self.views.bind(edit.view);
            }
            Dialog::Decoupling(edit) => {
                self.views.bind(edit.view());
            }
            Dialog::OutlinePreview { view, .. } => {
                self.views.bind(*view);
            }
            Dialog::TestPoints(edit) => {
                self.views.bind(edit.view);
            }
            Dialog::CopyLayout(edit) => {
                self.views.bind(edit.view);
            }
            Dialog::SchematicPdf(edit) => {
                self.views.bind(edit.view);
            }
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::StepExport(edit) => {
                self.views.bind(edit.view);
            }
            Dialog::ArrangeCircle(edit) => {
                self.views.bind(edit.view());
            }
            Dialog::FootprintArray(edit) => {
                self.views.bind(edit.view());
            }
            Dialog::Waive(draft) => {
                self.views.bind(draft.view);
            }
            Dialog::ViaZoneNet(choice) => {
                self.views.bind(choice.source().view());
            }
            _ => {}
        }
        self.dialogs(ctx);
        if sheet_form || self.views.hosts.values().map(|host| host.focused).ne(focus) {
            if painting_host == self.views.main {
                self.views.bind_main();
            } else if let Some(layout) = self.views.hosts.get(&painting_host) {
                self.views.bind(layout.focused);
            }
        } else {
            self.views.bind(previous);
        }
        use crate::unsaved::{Then, Waiting};
        let quitting =
            matches!(self.waiting, Some(Waiting::ToDecide(Then::Close) | Waiting::ForSave(Then::Close) | Waiting::Discarding(Then::Close)));
        let closing_project = matches!(self.waiting, Some(Waiting::ForSave(Then::CloseProject) | Waiting::Discarding(Then::CloseProject)));
        if (self.files.busy() || self.reusable_block_busy()) && (quitting || closing_project) && matches!(self.dialog, Dialog::None) {
            let (mut cancel, mut stop, mut close) = (false, false, false);
            let open = self.files.busy() && self.files.abandonable() && !self.reusable_block_busy();
            let warning = if self.files.busy() && !self.files.abandonable() {
                Some(
                    "Closing now loses edits the save hasn't written. On disk the project keeps its earlier version or the new one; a first save may leave nothing.",
                )
            } else if self.files.dirty(&self.session) {
                Some("Closing now loses the project's unsaved changes.")
            } else if self.reusable_block_busy() {
                Some("Closing now abandons the in-progress reusable block operation.")
            } else {
                None
            };
            // A save or open stalled on an unresponsive disk would otherwise hold the close forever.
            let dismissed = pcbcraft_chrome::shell::dialog(ctx, "close_wait", "Close Project", |ui| {
                ui.label("Waiting for the current file operation before closing.");
                if quitting && let Some(warning) = warning {
                    ui.label(warning);
                }
                // Stopping an open returns to the editor and its Save question, so it obeys the stalled-worker limit.
                stop = quitting && open && pcbcraft_chrome::controls::button(ui, "Stop waiting").clicked();
                close = quitting && pcbcraft_chrome::controls::button(ui, "Close without waiting").clicked();
                cancel = pcbcraft_chrome::controls::button(ui, "Cancel close").clicked();
            });
            if close {
                self.close_without_waiting(ctx);
            } else if stop && let Err(error) = self.stop_waiting_for_file(None) {
                self.message = Some(error);
            } else if cancel || dismissed {
                // Keep the worker and its immutable snapshot while withdrawing the close request.
                self.waiting = None;
                self.file_notice = None;
            }
        }
    }

    /// Keep the main window's OS title on its focused document, as detached windows do, so
    /// taskbars and window switchers tell projects apart (#220). Home on the main window shows
    /// the application name alone. The title is sent only when it changes. While the root host
    /// is gone (its window released) the remembered title is cleared, so a window recreated by
    /// an arrangement is titled again; its command waits in eframe until the window exists.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn root_window_title(&mut self, ctx: &Context) {
        let Some(focused) = self.views.hosts.get(&HostId::ROOT).map(|host| host.focused) else {
            self.windows.root_title = None;
            return;
        };
        let document = if self.home && self.views.main == HostId::ROOT { String::new() } else { self.view_title(focused) };
        let title = window_title(&document);
        if self.windows.root_title.as_deref() != Some(title.as_str()) {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Title(title.clone()));
            self.windows.root_title = Some(title);
        }
    }

    /// Render every non-root native host once, restoring the main host's controls afterwards.
    /// Close dismisses that host while another survives, or starts the last-window save decision.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn detached_editor(&mut self, ctx: &Context) {
        self.windows.panels.retain(|host, _| self.views.hosts.contains_key(host));
        for host in self.views.detached_hosts() {
            let Some(id) = self.views.hosts.get(&host).map(|host| host.focused) else {
                continue;
            };
            let title = window_title(&self.view_title(id));
            let integrated_titlebar = self.integrated_titlebar;
            let panels = self.windows.panels.entry(host).or_default();
            let builder = egui::ViewportBuilder::default().with_title(title).with_app_id(APP_ID).with_min_inner_size(DETACHED_WINDOW_MIN_SIZE);
            let mut builder = if integrated_titlebar { desktop_window_chrome(builder) } else { builder.with_decorations(true) };
            if !panels.placed {
                builder = builder.with_inner_size([1100.0, 760.0]);
                if let Some(position) = self.windows.spawn_positions.remove(&host) {
                    builder = builder.with_position(position);
                }
                panels.placed = true;
            }
            self.automation_stage(ctx, host);
            ctx.show_viewport_immediate(viewport(host), builder, |ui, class| {
                self.automation_child_input(ui.ctx(), host);
                if class != egui::ViewportClass::EmbeddedWindow && ui.ctx().input(|input| input.viewport().close_requested()) {
                    self.close_editor_host(host, ui.ctx());
                    if !self.views.hosts.contains_key(&host) {
                        return;
                    }
                    // The last window stays visible while its save decision or file job runs.
                    ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
                }
                self.bind_editor_host(host);
                ui.push_id(viewport(host), |ui| self.editor_host_frame(ui, integrated_titlebar && class != egui::ViewportClass::EmbeddedWindow));
                self.bind_editor_host(self.views.main);
            });
            self.automation_unstage(ctx);
        }
        self.windows.panels.retain(|host, _| self.views.hosts.contains_key(host));
    }

    /// `host`'s own Browser, whether or not the host is bound. A host that has not been drawn
    /// yet has none.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn host_browser(&self, host: HostId) -> Option<&crate::project_browser::ProjectBrowser> {
        if host == self.views.host { Some(&self.browser) } else { self.windows.panels.get(&host).map(|panels| &panels.browser) }
    }

    /// Exchange only this host's panels; project, files, dialogs and services stay shared.
    #[cfg(not(target_arch = "wasm32"))]
    fn swap_editor_panels(&mut self, host: HostId) {
        let panels = self.windows.panels.entry(host).or_default();
        std::mem::swap(&mut self.browser, &mut panels.browser);
        std::mem::swap(&mut self.parts, &mut panels.parts);
        std::mem::swap(&mut self.net_inspector, &mut panels.nets);
        std::mem::swap(&mut self.comments, &mut panels.comments);
        std::mem::swap(&mut self.power_tree, &mut panels.power_tree);
        std::mem::swap(&mut self.properties_open, &mut panels.properties);
        std::mem::swap(&mut self.ribbon_tab, &mut panels.ribbon);
        std::mem::swap(&mut self.pointer, &mut panels.pointer);
        std::mem::swap(&mut self.pointer_next, &mut panels.pointer_next);
    }

    /// `host`'s own Net Inspector, whether or not the host is bound. A host that has not been
    /// drawn yet has none.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn host_net_inspector(&self, host: HostId) -> Option<&crate::net_inspector::NetInspector> {
        if host == self.views.host { Some(&self.net_inspector) } else { self.windows.panels.get(&host).map(|panels| &panels.nets) }
    }

    /// Move the render slot and contextual controls together. The surviving native window keeps
    /// its ID, geometry and UI state when it takes over project-level dialogs and the assistant.
    pub(super) fn bind_editor_host(&mut self, host: HostId) {
        if host != self.views.host {
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.swap_editor_panels(self.views.host);
                self.swap_editor_panels(host);
            }
            self.views.host = host;
        }
        if let Some(layout) = self.views.hosts.get(&host) {
            self.views.bind(layout.focused);
        }
        self.sync_library_focus();
    }

    /// Close just the addressed native window and discard its unfinished arrangement form or its
    /// board report while another survives. An open problem report moves to the surviving main window.
    /// The final window uses the shared unsaved-changes controller; neither
    /// dismissal nor promotion changes the project.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn close_editor_host(&mut self, host: HostId, ctx: &Context) {
        if !self.views.hosts.contains_key(&host) {
            return;
        }
        if self.views.hosts.len() == 1 {
            self.begin_project_close(ctx);
            return;
        }
        let dialog_view = match &self.dialog {
            Dialog::Statistics(report) => Some(report.view),
            Dialog::Mass(report) => Some(report.view),
            Dialog::FabricationCheck(edit) => Some(edit.view),
            Dialog::OutlinePreview { view, .. } => Some(*view),
            Dialog::InsertBlock(draft) => Some(draft.source.view()),
            Dialog::CommandSearch(search) if search.block_generation.is_some() => search.view,
            _ => None,
        };
        let owned = dialog_view.is_some_and(|view| self.views.owner(view) == Some(host));
        let close_dialog = owned || self.rule_dialog_host() == Some(host) || self.render_browse_host() == Some(host);
        let next = if host == self.views.main { self.views.hosts.keys().copied().find(|id| *id != host) } else { Some(self.views.main) };
        if let Some(next) = next {
            self.bind_editor_host(next);
        }
        self.views.close_host(host);
        if let Dialog::Report(draft) = &mut self.dialog
            && draft.host == host
        {
            draft.host = self.views.main;
        }
        if close_dialog || self.arrangement_dialog_host() == Some(host) {
            let closing_search = matches!(&self.dialog, Dialog::CommandSearch(search)
                if search.block_generation.is_some() && search.block_generation == self.reusable_block_files.search_generation());
            if matches!(self.dialog, Dialog::InsertBlock(_)) || closing_search {
                self.cancel_block_preparation();
            }
            let dismissed = std::mem::replace(&mut self.dialog, Dialog::None);
            if let Dialog::BoardSetup(mut edit) = dismissed {
                self.cancel_ipc_preview(&mut edit);
            }
        }
        self.windows.panels.remove(&host);
        self.windows.bounds.remove(&host);
        self.windows.restore_bounds.remove(&host);
        self.windows.spawn_positions.remove(&host);
        egui::DragAndDrop::clear_payload(ctx);
        ctx.send_viewport_cmd_to(viewport(self.views.main), ViewportCommand::Focus);
        ctx.request_repaint_of(ViewportId::ROOT);
        self.repaint_editors(ctx);
    }
}
