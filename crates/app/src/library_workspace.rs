//! Library browsing owns per-pane presentation; reviewed adoption uses shared project history.
mod adoption;
mod row_actions;
use row_actions::RowAction;
#[cfg(not(target_arch = "wasm32"))]
pub(super) mod checks;
pub(super) mod project;
#[cfg(not(target_arch = "wasm32"))]
mod saved_uses;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
use crate::{Dialog, PcbApp, ViewId};
use pcbcraft_chrome::{
    controls, library_workspace as chrome, menu, shell,
    workspace::{self, Placement, RibbonTool, ToolIcon},
};
use pcbcraft_engine::library::{
    parts::{Alignment, ModelBinding, PartDefinition, Reference},
    sources::{Item, Key, Kind},
};
use serde_json::Value;
#[cfg(not(target_arch = "wasm32"))]
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) use tests::place_reviewable_symbol;

/// Disposable navigation is copied when opening beside and retained by its own pane.
#[derive(Clone, Debug, Default)]
pub(super) struct State {
    row_action: Option<RowAction>,
    pub(crate) preview_binding: Option<(Reference, Reference, Option<Alignment>)>,
    pub(crate) part_document: Option<u64>,
    pub(crate) part_order: Vec<u64>,
    adoption: Option<adoption::Review>,
    source: Option<String>,
    project: Option<uuid::Uuid>,
    project_library: Option<String>,
    kind: usize,
    query: String,
    selected: Option<Key>,
    expanded: BTreeSet<Key>,
    closed: BTreeSet<String>,
    opened: BTreeSet<String>,
    /// Kind rows (source ID, kind index) whose item names are shown in the Browser tree.
    opened_kinds: BTreeSet<(String, usize)>,
    /// Browser tree counts and rows derived from the current catalog snapshot.
    tree_cache: TreeCache,
    pub(crate) compact: usize,
    tab: usize,
    preview_collapsed: bool,
    browser: chrome::Browser,
    preview_width: chrome::ColumnWidth,
    preview_key: Option<Key>,
    where_used: Option<project::WhereUsedPreview>,
    all_revisions: bool,
    uses_expanded: bool,
    uses_height: Option<f32>,
    uses_filter: String,
    #[cfg(not(target_arch = "wasm32"))]
    search_scope: saved_uses::Scope,
    #[cfg(not(target_arch = "wasm32"))]
    saved_where_used: saved_uses::SavedUses,
    symbol_camera: crate::library_preview::Camera,
    footprint_camera: crate::library_preview::Camera,
    /// Parts picked with Add to comparison from an item row's context menu; two open the
    /// Comparison tab beside the items until Close comparison.
    pub(crate) compare: crate::parts_browser::comparison::Comparison,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) model_preview: crate::model_preview::State,
}
impl State {
    /// Stop work owned by this pane without forgetting its visible review selection.
    pub(super) fn cancel_adoption(&mut self) {
        if let Some(review) = &mut self.adoption {
            review.cancel_pending();
            if review.is_empty() {
                self.adoption = None;
            }
        }
    }

    /// Only source-owned model selections can resolve saved library geometry.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn model_selection(&self) -> Option<(&String, &Key)> {
        if self.project.is_some() || self.part_document.is_some() {
            return None;
        }
        let key = self.selected.as_ref().filter(|key| key.kind == Kind::Model)?;
        Some((self.source.as_ref()?, key))
    }

    /// Authoring actions retain the exact selected revision rather than choosing the latest item.
    pub(crate) fn selected_key(&self) -> Option<&Key> {
        self.selected.as_ref()
    }
    /// Whether either workspace column sash is currently being dragged.
    pub(super) fn is_resizing(&self) -> bool {
        self.browser.is_resizing() || self.preview_width.is_resizing()
    }
    /// Restore column widths if focus or host ownership changes during a sash drag.
    pub(super) fn cancel_resize(&mut self) {
        self.browser.cancel_resize();
        self.preview_width.cancel_resize();
    }
    pub(crate) fn expand_preview(&mut self) {
        self.preview_collapsed = false;
    }
    /// Collapse Preview as its panel header does, so tests can start from a collapsed pane.
    #[cfg(test)]
    pub(crate) fn collapse_preview(&mut self) {
        self.preview_collapsed = true;
    }
    /// Whether `item`, listed under `source` in the Browser tree, is the selected identity of a
    /// source view (not a project pin view), whatever revision is previewed.
    fn tree_selects(&self, source: &str, item: &Key) -> bool {
        self.project.is_none()
            && self.source.as_deref() == Some(source)
            && self.selected.as_ref().is_some_and(|key| key.kind == item.kind && key.library == item.library && key.id == item.id)
    }
    /// Source capability belongs to the selected registration, independently of its display name.
    pub(crate) fn source_id(&self) -> Option<&str> {
        self.source.as_deref()
    }
    /// Show `key` from `source` in Browse, as choosing it in the item list does: the list shows
    /// its kind with no search and a narrow pane shows Preview, expanded if it was collapsed.
    /// Without a key, nothing is selected and a collapsed Preview stays collapsed; without a
    /// source, the current source stays. A project-pin view and an open Updates review give way
    /// to the sources, so the result is visible at once.
    pub(crate) fn show_item(&mut self, source: Option<String>, key: Option<Key>) {
        self.project = None;
        self.project_library = None;
        self.part_document = None;
        self.adoption = None;
        if source.is_some() {
            self.source = source;
        }
        if let Some(key) = &key {
            self.kind = kind_index(key.kind);
            self.query.clear();
            self.compact = 2;
            self.preview_collapsed = false;
        } else {
            self.compact = 1;
        }
        self.selected = key;
        self.sync_preview();
    }
    /// Selection changes clear usage results and reset both independent cameras exactly once,
    /// including when a command selects an item and configures its camera in the same request.
    fn sync_preview(&mut self) {
        if self.preview_key != self.selected {
            self.preview_binding = None;
            self.preview_key = self.selected.clone();
            self.all_revisions = false;
            self.uses_expanded = false;
            self.uses_filter.clear();
            self.where_used = None;
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.saved_where_used = Default::default();
            }
            self.symbol_camera = Default::default();
            self.footprint_camera = Default::default();
            #[cfg(not(target_arch = "wasm32"))]
            self.model_preview.clear_selection();
        }
    }

    /// Inspect stable source/item identities without granting project edit authority.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn inspect(&self) -> Value {
        json!({"scope":if self.project.is_some(){"project"}else{"sources"},"project":self.project,"library":self.project_library,"source":self.source,"type":self.kind,"query":self.query,"selected":self.selected,"part_document":self.part_document,"preview_collapsed":self.preview_collapsed,"browser_collapsed":self.browser.collapsed,"browser_width":self.browser.width(),"preview_width":self.preview_width.preferred(),"tree_open":self.opened,"tree_open_kinds":self.opened_kinds.iter().map(|(source, kind)| json!({"source":source,"kind":kind_slug(*kind).0})).collect::<Vec<_>>(),"previews":{"symbol":self.symbol_camera.inspect(),"footprint":self.footprint_camera.inspect(),"model":self.model_preview.inspect()},"ribbon_tab":if self.tab==0 {"manage"}else{"view"}})
    }
}

/// All source actions are shared by ribbon and future host command clients.
#[derive(Clone, Copy, Debug)]
enum Action {
    NewLibrary,
    Add,
    AddConnection,
    Refresh,
    Relocate,
    Remove,
    Delete,
    #[cfg(not(target_arch = "wasm32"))]
    Check,
    Export,
    Split,
    Detach,
    Window,
}

/// Which **Item** deletion tool, or live command, is asking: each acts only on its own kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeleteTool {
    /// **Delete part** and `app.library_delete_part`: generic and orderable parts.
    Part,
    /// **Delete symbol** and `app.library_delete_symbol` (#707).
    Symbol,
    /// **Delete footprint** and `app.library_delete_footprint` (#707).
    Footprint,
}
impl DeleteTool {
    /// The tool behind a live deletion command, or `None` for any other command.
    #[cfg(not(target_arch = "wasm32"))]
    fn for_command(id: &str) -> Option<Self> {
        match id {
            "app.library_delete_part" => Some(Self::Part),
            "app.library_delete_symbol" => Some(Self::Symbol),
            "app.library_delete_footprint" => Some(Self::Footprint),
            _ => None,
        }
    }
    /// Whether a selected item of `kind` is what this tool deletes.
    fn accepts(self, kind: Kind) -> bool {
        match self {
            Self::Part => matches!(kind, Kind::Part | Kind::ManufacturerPart),
            Self::Symbol => kind == Kind::Symbol,
            Self::Footprint => kind == Kind::Footprint,
        }
    }
    /// The item noun used in this tool's refusals: "part", "symbol" or "footprint".
    #[cfg(not(target_arch = "wasm32"))]
    fn noun(self) -> &'static str {
        match self {
            Self::Part => "part",
            Self::Symbol => "symbol",
            Self::Footprint => "footprint",
        }
    }
}

impl PcbApp {
    /// Existing Sources/Manage libraries navigation replaces the former management modal.
    pub(super) fn open_library_workspace(&mut self, ctx: &egui::Context) {
        self.dialog = Dialog::None;
        self.message = self.enter_workspace(ctx, "library", Placement::Here).err();
    }
    /// Schematic's Libraries › Updates opens the same pane review as Parts Library's Project › Updates.
    pub(super) fn open_library_updates(&mut self, ctx: &egui::Context) {
        self.open_library_workspace(ctx);
        if self.message.is_some() {
            return;
        }
        if self.library_sources.command_refusal(pcbcraft_engine::library::sources::AVAILABLE_REVISIONS).is_some() {
            // The pane already states this refusal in place of its review button.
            return;
        }
        self.start_library_updates(ctx);
    }

    fn start_library_updates(&mut self, ctx: &egui::Context) {
        match adoption::start_discover(self, ctx) {
            Ok(review) => {
                if let Some(state) = self.views.active.library.as_mut() {
                    state.adoption = Some(review);
                }
                self.message = None;
            }
            Err(error) => self.message = Some(error),
        }
    }
    /// Open Library through the normal pane/window ownership path without requiring a project.
    pub(super) fn place_library_workspace(&mut self, ctx: &egui::Context, placement: Placement) -> Result<(), String> {
        self.place_library_view(ctx, self.views.active.id(), placement).map(|_| ())
    }
    /// Show Parts Library in `source`, beside it or in a new window, as the workspace picker
    /// does, and return the pane that shows it. The pane becomes active when it is in the bound
    /// window; documents shown in other panes stay open and unchanged.
    pub(crate) fn place_library_view(&mut self, ctx: &egui::Context, source: ViewId, placement: Placement) -> Result<ViewId, String> {
        if placement == Placement::Window && crate::IN_BROWSER {
            return Err("Native windows are unavailable in the browser.".into());
        }
        // The pane stays in the window that shows `source`, which is not always the bound one.
        let owner = self.views.owner(source).ok_or("Unknown view ID")?;
        let (view, host) = match placement {
            Placement::Here => (source, owner),
            Placement::Beside => (self.views.open_beside(source).ok_or("Could not create a Library pane")?, owner),
            Placement::Window => {
                let host = self.views.open_window(source).ok_or("Could not create a Library window")?;
                (self.views.hosts[&host].focused, host)
            }
        };
        if let Some(view) = self.views.view_mut(view) {
            view.release_input();
            view.definition = None;
            view.manufacturing = None;
            view.render = None;
            view.library.get_or_insert_with(State::default);
        }
        self.library_editors.focus(None)?;
        self.home = false;
        if host == self.views.host {
            self.activate_editor(ctx, view);
        }
        ctx.send_viewport_cmd_to(crate::editor_windows::viewport(host), egui::ViewportCommand::Focus);
        self.repaint_editors(ctx);
        Ok(view)
    }
    /// Share the project File menu and title while the catalog retains its own canvas input.
    /// Opening Home or a dialog in another window asks that window to take focus.
    pub(super) fn library_workspace_frame(&mut self, ui: &mut egui::Ui, integrated: bool) -> egui::Rect {
        ui.painter().rect_filled(ui.max_rect(), 0, pcbcraft_chrome::Tokens::get().backdrop);
        let ctx = ui.ctx().clone();
        let main = self.views.host == self.views.main;
        // Assistant focus only withholds editing keys, so Ctrl+, below stays available.
        #[cfg(not(target_arch = "wasm32"))]
        if main {
            self.assistant_shortcuts(&ctx, &crate::keymap::inactive_outside_editors());
        }
        let had_dialog = !matches!(self.dialog, Dialog::None);
        let enabled = !had_dialog && !self.files.busy() && !self.project_action_pending();
        let project = self.project_title();
        let title = project.as_ref().map_or(("Parts Library", false), |(name, dirty)| (name.as_str(), *dirty));
        let mut home = false;
        let mut picked = crate::Utilities::default();
        let assistant = self.assistant_toolbar();
        let update = self.update_version_owned();
        let menu_entry = self.menu_entry_available();
        let preferences_shortcut = self.keymap.display_or_empty(crate::keymap::FILE_PREFERENCES);
        let assistant_shortcut = self.keymap.display_or_empty(crate::keymap::ASSISTANT_TOGGLE);
        let draw_views = self.view_controls();
        let mut strip = None;
        shell::app_bar(
            ui,
            Some(title),
            integrated,
            enabled,
            |ui| home = menu::quick_action(ui, menu::MenuIcon::Home, "Home", "", true).clicked(),
            |ui| {
                menu::file(ui, |ui| self.file_menu(ui));
            },
            |ui| strip = draw_views(ui),
            |ui, width| picked = crate::utilities(ui, width, assistant, update.as_deref(), menu_entry, &preferences_shortcut, &assistant_shortcut),
        );
        if let Some(action) = strip {
            self.strip_action(ui.ctx(), action);
        }
        if home {
            self.show_home();
            if !main {
                ctx.send_viewport_cmd_to(crate::editor_windows::viewport(self.views.main), egui::ViewportCommand::Focus);
            }
        }
        self.apply_utilities(&ctx, picked);
        if enabled && matches!(self.dialog, Dialog::None) && ctx.input(|input| input.focused) && !ctx.egui_wants_keyboard_input() {
            // No editor runs in the catalog, so editor bindings never block these application chords.
            let inactive = crate::keymap::inactive_outside_editors();
            #[cfg(not(target_arch = "wasm32"))]
            if self.keymap.consume_ignoring(&ctx, crate::keymap::FILE_COMMAND_SEARCH, &inactive) {
                self.open_command_search(&ctx);
            }
            if self.keymap.consume_ignoring(&ctx, crate::keymap::FILE_PREFERENCES, &inactive) {
                self.open_preferences();
            } else {
                self.project_file_shortcuts(&ctx);
            }
        }
        let area = ui
            .add_enabled_ui(enabled, |ui| {
                self.library_workspace_ribbon(ui);
                let loaded = self.session.libraries().inspect();
                let mut sources: BTreeSet<String> =
                    loaded.as_array().into_iter().flatten().filter_map(|s| s["source"].as_str().map(str::to_owned)).collect();
                sources.extend(self.library_sources.registered.iter().map(|r| r.source.clone()));
                sources.extend(self.library_sources.statuses.keys().cloned());
                // Messages live in the painted status bar, as in the schematic and board; the band
                // under the ribbon has no surface of its own.
                let (message, notice) = (self.message.as_deref(), self.library_editors.notice());
                shell::status_bar(
                    ui,
                    |ui| {
                        ui.label(format!("Libraries · {} {}", sources.len(), if sources.len() == 1 { "library" } else { "libraries" }));
                        shell::status_message(ui, message, notice);
                    },
                    |_| {},
                );
                let area = ui.available_rect_before_wrap();
                self.editor_workspace(ui, area);
                #[cfg(not(target_arch = "wasm32"))]
                if main {
                    // An open part document gives the Assistant a document without a project.
                    let part = self.views.active.library.as_ref().is_some_and(|state| state.part_document.is_some());
                    self.host_assistant(&ctx, Some(area), enabled, part || self.session.project().is_some());
                }
                area
            })
            .inner;
        let dialog_host = self.dialog_host();
        if self.views.host == dialog_host {
            self.project_dialogs(&ctx);
        } else if !had_dialog && !matches!(self.dialog, Dialog::None) {
            ctx.send_viewport_cmd_to(crate::editor_windows::viewport(dialog_host), egui::ViewportCommand::Focus);
        }
        area
    }
    /// Shared ribbon metrics and source-qualified availability match the existing workspaces.
    fn library_workspace_ribbon(&mut self, ui: &mut egui::Ui) {
        let entries = self.workspace_entries();
        let mut tab = self.views.active.library.as_ref().map_or(0, |s| s.tab);
        let source = self.views.active.library.as_ref().and_then(|s| s.source.as_deref());
        let project = self.views.active.library.as_ref().and_then(|s| s.project);
        let idle = !self.library_sources.busy() && !self.library_mutation_busy();
        let can_import_model = idle && !crate::IN_BROWSER && !self.writable_libraries().is_empty();
        // An unconfirmed import turns the tool into its explicit verify action.
        let verify_model = self.library_editors.publisher.unconfirmed() == Some(0);
        // A source tool that cannot act names why in its tooltip and accessible name.
        let is_git = self.is_git_source(source);
        let add_connection_refusal = if crate::IN_BROWSER {
            Some("Add connection: Needs the desktop app")
        } else if !(idle && self.library_sources.can_add()) {
            Some("Add connection: Wait for the current library operation to finish")
        } else {
            None
        };
        let [refresh, relocate, remove, delete] =
            [Action::Refresh, Action::Relocate, Action::Remove, Action::Delete].map(|action| self.source_action_refusal(action, source));
        #[cfg(not(target_arch = "wasm32"))]
        let check = self.source_action_refusal(Action::Check, source);
        let tools = [
            (
                Action::Add,
                ToolIcon::LibraryFolder(workspace::LibraryFolderAction::Add),
                "Add library",
                "Add library",
                idle && self.library_sources.can_add(),
            ),
            (
                Action::AddConnection,
                ToolIcon::Shared("plus"),
                "Add connection",
                add_connection_refusal.unwrap_or("Add connection"),
                add_connection_refusal.is_none(),
            ),
            (
                Action::Refresh,
                ToolIcon::LibraryRefresh,
                "Refresh",
                refresh.as_deref().unwrap_or(if crate::IN_BROWSER {
                    "Reopen library"
                } else if is_git {
                    "Refresh Git connection"
                } else {
                    "Refresh library"
                }),
                refresh.is_none(),
            ),
            (
                Action::Relocate,
                ToolIcon::LibraryFolder(workspace::LibraryFolderAction::Relocate),
                "Relocate",
                relocate.as_deref().unwrap_or("Relocate library"),
                relocate.is_none(),
            ),
            (
                Action::Remove,
                ToolIcon::LibraryFolder(workspace::LibraryFolderAction::Remove),
                if is_git { "Disconnect" } else { "Remove" },
                remove.as_deref().unwrap_or(if is_git { "Disconnect Git connection" } else { "Remove library registration" }),
                remove.is_none(),
            ),
            (Action::Delete, ToolIcon::Delete, "Delete library", delete.as_deref().unwrap_or("Delete library folder"), delete.is_none()),
            #[cfg(not(target_arch = "wasm32"))]
            (
                Action::Check,
                ToolIcon::Drc,
                "Check library",
                check.as_deref().unwrap_or("Check the selected native folder for duplicate pads and package-map findings"),
                check.is_none(),
            ),
        ];
        let layouts = [
            (Action::Split, ToolIcon::SplitView, "Split", "Split Library workspace", true),
            (
                Action::Detach,
                ToolIcon::EditorWindow,
                if self.views.host == self.views.main { "Detach" } else { "Dock" },
                "Detach or dock Library pane",
                !crate::IN_BROWSER,
            ),
            (Action::Window, ToolIcon::EditorWindow, "New window", "New Library window", !crate::IN_BROWSER),
        ];
        let mut action = None;
        let mut acquisition = None;
        #[cfg(not(target_arch = "wasm32"))]
        let mut connect_provider = None;
        let mut authoring_action = None;
        let selected = self.views.active.library.as_ref().and_then(|state| state.selected.as_ref()).is_some_and(|key| {
            matches!(key.kind, Kind::Symbol | Kind::Footprint | Kind::Part | Kind::ManufacturerPart)
                && (self.views.active.library.as_ref().is_some_and(|state| state.project.is_some()) || !self.session.libraries().conflicting(key))
        });
        let local_edit = idle
            && self.views.active.library.as_ref().is_some_and(|s| {
                s.project.is_some()
                    && s.selected.as_ref().is_some_and(|key| self.project_library_inventory().is_ok_and(|inv| inv.editable_import(key)))
            });
        let editable = selected && idle && source.is_some_and(|source| self.writable_libraries().iter().any(|(id, _)| id == source));
        // Updates reviews the open project's placed parts. A folder operation names its refusal
        // in the tool's tooltip and accessible name instead of loose text in the pane.
        let updates_refusal = self.library_sources.command_refusal(pcbcraft_engine::library::sources::AVAILABLE_REVISIONS);
        let delete_part_refusal = self.delete_item_refusal(DeleteTool::Part, idle, editable);
        let delete_symbol_refusal = self.delete_item_refusal(DeleteTool::Symbol, idle, editable);
        let delete_footprint_refusal = self.delete_item_refusal(DeleteTool::Footprint, idle, editable);
        let updates = (
            "Updates",
            ToolIcon::Sync,
            updates_refusal.unwrap_or("Review library updates"),
            self.session.project().is_some() && updates_refusal.is_none(),
        );
        let search = self.command_search_shortcut();
        let response = workspace::ribbon(
            ui,
            "Parts Library",
            &["Manage", "View"],
            &mut tab,
            workspace::Workspaces { entries: &entries, search: Some(&search), ..crate::WORKSPACES },
            &[],
            |ui, shown| {
                let rows = if shown == 0 { &tools[..] } else { &layouts[..] };
                let entries: Vec<_> = rows
                    .iter()
                    .map(|(_, icon, label, description, enabled)| RibbonTool {
                        icon: *icon,
                        label,
                        description,
                        shortcut: "",
                        enabled: *enabled,
                        active: false,
                        menu_check: None,
                    })
                    .collect();
                let mut add_triggered = false;
                let mut connection_triggered = false;
                if let Some(index) =
                    workspace::ribbon_group_with_popups(ui, if shown == 0 { "Sources" } else { "Layout" }, &entries, &[], |_ui, index, trigger| {
                        if shown == 0 && index == 0 {
                            add_triggered = trigger.clicked();
                            egui::Popup::menu(trigger).frame(menu::frame()).show(|ui| {
                                let (folder, bundle) = chrome::add_choices(ui);
                                if folder || bundle {
                                    acquisition = Some(folder);
                                }
                            });
                        } else if shown == 0 && index == 1 {
                            connection_triggered = trigger.clicked();
                            #[cfg(not(target_arch = "wasm32"))]
                            egui::Popup::menu(trigger).frame(menu::frame()).show(|ui| {
                                if let Some(choice) = chrome::connection_choices(ui, &crate::native_sources::connection::PROVIDER_CHOICES) {
                                    connect_provider = crate::native_sources::connection::PROVIDERS.get(choice).copied();
                                }
                            });
                        }
                    })
                {
                    // Add library and Add connection open their anchored menus directly;
                    // caption-menu activation uses their dialog fallbacks below.
                    let handled_by_popup = shown == 0 && ((index == 0 && add_triggered) || (index == 1 && connection_triggered));
                    if !handled_by_popup {
                        action = Some(rows[index].0);
                    }
                }
                if shown == 0 {
                    for (group, title, labels) in [
                        (
                            0,
                            "New",
                            vec![
                                ("Library", ToolIcon::Shared("library"), "Create native library", idle && !crate::IN_BROWSER),
                                ("Symbol", ToolIcon::Symbol, "New symbol", true),
                                ("Footprint", ToolIcon::Footprint, "New footprint", true),
                                ("Generic part", ToolIcon::Bom, "New generic part", true),
                                (
                                    "3D model",
                                    ToolIcon::Shared("box"),
                                    if verify_model { "Verify unconfirmed 3D model import" } else { "Import 3D model…" },
                                    can_import_model,
                                ),
                            ],
                        ),
                        (
                            1,
                            "Item",
                            vec![
                                ("Edit", ToolIcon::Shared("edit"), "Edit library item", editable || local_edit),
                                ("Edit copy", ToolIcon::Shared("copy"), "Edit a copy under a new identity", selected),
                                (
                                    "Delete part",
                                    ToolIcon::Delete,
                                    delete_part_refusal.unwrap_or("Delete selected part"),
                                    delete_part_refusal.is_none(),
                                ),
                                (
                                    "Delete symbol",
                                    ToolIcon::Delete,
                                    delete_symbol_refusal.unwrap_or("Delete selected symbol"),
                                    delete_symbol_refusal.is_none(),
                                ),
                                (
                                    "Delete footprint",
                                    ToolIcon::Delete,
                                    delete_footprint_refusal.unwrap_or("Delete selected footprint"),
                                    delete_footprint_refusal.is_none(),
                                ),
                                ("Compare", ToolIcon::Shared("compare"), "Compare items · Planned", false),
                            ],
                        ),
                        (
                            2,
                            "Share",
                            vec![(
                                "Export",
                                ToolIcon::Shared("export"),
                                "Export library as a bundle file",
                                idle && project.is_none() && source.is_some(),
                            )],
                        ),
                        (3, "Project", vec![updates]),
                    ] {
                        workspace::ribbon_separator(ui);
                        let entries: Vec<_> = labels
                            .iter()
                            .map(|(label, icon, description, enabled)| RibbonTool {
                                icon: *icon,
                                label,
                                description,
                                shortcut: "",
                                enabled: *enabled,
                                active: false,
                                menu_check: None,
                            })
                            .collect();
                        if let Some(index) = workspace::ribbon_group(ui, title, &entries) {
                            authoring_action = Some((group, index));
                        }
                    }
                }
            },
        );
        if let Some(state) = self.views.active.library.as_mut() {
            state.tab = tab;
        }
        if response.search {
            self.open_command_search(ui.ctx());
        }
        if let Some(pick) = response.workspace {
            self.pick_workspace(ui.ctx(), pick);
        }
        // A new action replaces the previous library notice, so an old result or error never
        // looks current; the action sets its own notice or message when it has something to say.
        #[cfg(not(target_arch = "wasm32"))]
        let opening_connection = connect_provider.is_some();
        #[cfg(target_arch = "wasm32")]
        let opening_connection = false;
        if acquisition.is_some() || opening_connection || authoring_action.is_some() || action.is_some() {
            self.library_editors.notice = None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(provider) = connect_provider {
            self.open_connection_flow(Some(provider));
        }
        if let Some(folder) = acquisition {
            self.message = self.acquire_library(ui.ctx(), None, folder, None).err();
        }
        // Tools are addressed by (group, index within the group) as listed above.
        if authoring_action == Some((2, 0)) {
            action = Some(Action::Export);
        }
        if let Some(action) = authoring_action {
            match action {
                (0, 0) => self.message = self.library_source_action(ui.ctx(), Action::NewLibrary, None, None).err(),
                (0, kind @ (1 | 2)) => self.new_library_item(if kind == 1 {
                    pcbcraft_engine::authoring::Kind::Symbol
                } else {
                    pcbcraft_engine::authoring::Kind::Footprint
                }),
                (0, 3) => self.message = self.new_part_document(ui.ctx(), None).map(|_| ()).err(),
                #[cfg(not(target_arch = "wasm32"))]
                (0, 4) if self.library_editors.publisher.unconfirmed() == Some(0) => self.message = self.verify_model_import(ui.ctx()).err(),
                #[cfg(not(target_arch = "wasm32"))]
                (0, 4) => self.message = self.pick_model_import(ui.ctx()).err(),
                (1, copy @ (0 | 1)) => self.message = self.edit_catalog_selection(ui.ctx(), copy == 1).err(),
                (1, tool @ (2..=4)) => {
                    // Each tool deletes only its own kind, even if its enabled state were wrong.
                    let tool = match tool {
                        2 => DeleteTool::Part,
                        3 => DeleteTool::Symbol,
                        _ => DeleteTool::Footprint,
                    };
                    let target = self
                        .views
                        .active
                        .library
                        .as_ref()
                        .and_then(|state| state.source.clone().zip(state.selected.clone().filter(|key| tool.accepts(key.kind))));
                    if let Some((source, key)) = target {
                        self.message = self.begin_library_item_delete(ui.ctx(), &source, &key).err();
                    }
                }
                (3, 0) => self.start_library_updates(ui.ctx()),
                _ => {}
            }
        }
        if let Some(action) = action {
            let source = self.views.active.library.as_ref().and_then(|s| s.source.clone());
            self.message = self.library_source_action(ui.ctx(), action, source, None).err();
        }
    }
    /// Whether `source` is a Git library connection (registered snapshot or loaded Git origin).
    fn is_git_source(&self, source: Option<&str>) -> bool {
        let Some(id) = source else { return false };
        #[cfg(not(target_arch = "wasm32"))]
        if self.library_sources.registered.iter().any(|r| r.source == id && r.path.starts_with(crate::native_sources::git::PREFIX)) {
            return true;
        }
        self.session.libraries().inspect().as_array().into_iter().flatten().any(|s| s["source"] == id && s["git"].is_object())
    }

    /// Select a newly connected source in the initiating Library workspace pane if it is still
    /// open as a Library pane. When `view` is `Some` and the pane closed or switched workspaces,
    /// keep the registration without changing another pane.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn select_library_source(&mut self, view: Option<ViewId>, id: String) {
        let target = match view {
            Some(view) if self.views.owner(view).is_some() => self.views.view_mut(view).and_then(|v| v.library.as_mut()),
            Some(_) => None,
            None => self.views.active.library.as_mut(),
        };
        if let Some(state) = target {
            let counts = state.tree_cache.counts(self.session.libraries(), &id);
            state.project = None;
            state.project_library = None;
            state.source = Some(id.clone());
            state.kind = default_source_kind(&id, counts);
            state.query.clear();
            state.selected = None;
            state.compact = 1;
            state.part_document = None;
            state.adoption = None;
            state.sync_preview();
        }
    }

    /// Why a Sources tool cannot act on the selected source, or `None` when it can. The ribbon
    /// uses the text as the tool's tooltip, accessible name and key, so it starts with the
    /// tool's name: a screen reader names the action, and each tool's text stays unique. A
    /// folder that did not load cannot be deleted, even when its saved registration says
    /// writable; a remembered one can still be relocated, removed or checked. Delete also needs
    /// a writable folder registered on this desktop. `library_source_action`,
    /// `begin_library_delete` and `check_library_folder` check again when the tool runs.
    fn source_action_refusal(&self, action: Action, source: Option<&str>) -> Option<String> {
        let is_git = self.is_git_source(source);
        let name = match action {
            Action::Refresh => "Refresh",
            Action::Relocate => "Relocate",
            Action::Remove => {
                if is_git {
                    "Disconnect"
                } else {
                    "Remove"
                }
            }
            Action::Delete => "Delete library",
            #[cfg(not(target_arch = "wasm32"))]
            Action::Check => "Check library",
            _ => return None,
        };
        #[cfg(not(target_arch = "wasm32"))]
        if matches!(action, Action::Check) && self.views.active.library.as_ref().is_some_and(|s| s.project.is_some()) {
            return Some(format!("{name}: Only libraries added from a folder can be checked"));
        }
        let Some(id) = source else {
            return Some(format!("{name}: Select a library first"));
        };
        let loaded = self.session.libraries().inspect();
        let data = loaded.as_array().into_iter().flatten().find(|s| s["source"] == id);
        let registration = self.library_sources.registered.iter().find(|r| r.source == id && !r.path.is_empty());
        #[cfg(not(target_arch = "wasm32"))]
        if is_git && matches!(action, Action::Relocate | Action::Delete | Action::Check) {
            return Some(format!("{name}: Git connections are read-only; use Refresh or Disconnect"));
        }
        // Checked after the busy test: an idle source missing from the catalog failed to load.
        // A folder whose last read failed counts too, even while its last loaded library is shown.
        let failed = !data.is_some_and(|s| s["available"] == true) || self.library_sources.kept_last_loaded(self.session.libraries(), id);
        #[cfg(not(target_arch = "wasm32"))]
        if matches!(action, Action::Check) {
            let reason = if data.is_some_and(|s| s["builtin"] == true) {
                "Only libraries added from a folder can be checked"
            } else if self.library_sources.busy() || self.library_mutation_busy() {
                "Wait for the current library operation to finish"
            } else if self.library_checks.busy() {
                "A library check is already running"
            } else if registration.is_none() {
                "Only libraries added from a folder can be checked"
            } else {
                return None;
            };
            return Some(format!("{name}: {reason}"));
        }
        let reason = if data.is_some_and(|s| s["builtin"] == true) {
            "Built-in libraries are read-only"
        } else if crate::IN_BROWSER && matches!(action, Action::Relocate | Action::Delete) {
            "Needs the desktop app"
        } else if self.library_sources.busy() || self.library_mutation_busy() {
            "Wait for the current library operation to finish"
        } else if matches!(action, Action::Relocate) && registration.is_none() {
            if failed {
                "This folder did not load as a library. Use Refresh to choose its folder again, or Remove to take it off the list."
            } else {
                "Only libraries added from a folder can be relocated"
            }
        } else if matches!(action, Action::Delete) && (failed || !registration.is_some_and(|r| r.writable)) {
            if failed && registration.is_some() {
                "This folder did not load as a library. Use Relocate to choose its new folder, or Remove to take it off the list; no files are changed."
            } else if failed {
                "This folder did not load as a library. Use Remove to take it off the list; no files are changed."
            } else if registration.is_none() {
                "Only libraries added from a folder can be deleted"
            } else {
                "This library folder is read-only"
            }
        } else {
            return None;
        };
        Some(format!("{name}: {reason}"))
    }
    /// Why **Item › Delete part**, **Delete symbol** or **Delete footprint** is unavailable for
    /// the active Library pane, shown as the tool's tooltip; `None` enables it. The pane must
    /// show Browse, not a project pin or an open authoring document, because Browse keeps its
    /// selection while a draft is shown, and the selection must be of the tool's kind.
    /// `editable` already requires an idle, writable folder library and a non-conflicting
    /// selection. An open document for the item, or a draft that uses it, also disables the
    /// tool. The tooltip is also the tool's accessible name and key, so symbol and footprint
    /// refusals start with the tool's name and never repeat another tool's refusal. The command
    /// path repeats these checks.
    fn delete_item_refusal(&self, tool: DeleteTool, idle: bool, editable: bool) -> Option<&'static str> {
        let state = self.views.active.library.as_ref();
        let item = state.and_then(|state| state.selected.as_ref()).filter(|key| tool.accepts(key.kind));
        // The refusal text for this tool, given the part, symbol and footprint wording.
        let text = |part, symbol, footprint| match tool {
            DeleteTool::Part => part,
            DeleteTool::Symbol => symbol,
            DeleteTool::Footprint => footprint,
        };
        if crate::IN_BROWSER {
            Some(text("Delete part needs the desktop app", "Delete symbol needs the desktop app", "Delete footprint needs the desktop app"))
        } else if !cfg!(any(unix, windows)) {
            Some(text(
                "Delete part is not available on this platform",
                "Delete symbol is not available on this platform",
                "Delete footprint is not available on this platform",
            ))
        } else if state.is_none_or(|state| state.project.is_some() || state.part_document.is_some()) || item.is_none() {
            Some(text(
                "Select a generic or orderable part in Browse to delete it; symbols and footprints are kept",
                "Delete symbol: Select a symbol in Browse to delete it; parts and footprints are kept",
                "Delete footprint: Select a footprint in Browse to delete it; parts and symbols are kept",
            ))
        } else if !idle {
            Some(text(
                "Wait for the current library operation to finish",
                "Delete symbol: Wait for the current library operation to finish",
                "Delete footprint: Wait for the current library operation to finish",
            ))
        } else if item.is_some_and(|key| self.session.libraries().conflicting(key)) {
            Some(text(
                "Resolve the conflicting revision before deleting this part",
                "Delete symbol: Resolve the conflicting revision before deleting this symbol",
                "Delete footprint: Resolve the conflicting revision before deleting this footprint",
            ))
        } else if !editable {
            Some(text(
                "Delete part works only in a writable folder library",
                "Delete symbol works only in a writable folder library",
                "Delete footprint works only in a writable folder library",
            ))
        } else if item.is_some_and(|key| self.item_drafts_open(key)) {
            Some(text(
                "Close this part's open authoring tab and any orderable drafts that use it, then delete it",
                "Delete symbol: Close this symbol's open document and any part drafts that use it, then delete it",
                "Delete footprint: Close this footprint's open document and any part drafts that use it, then delete it",
            ))
        } else {
            None
        }
    }

    /// Refuse a folder action while another library folder operation runs, and an action on an
    /// existing source that is built in or unknown. Other actions pass unchecked.
    fn check_source_target(&self, action: &Action, source: Option<&str>) -> Result<(), String> {
        if !matches!(action, Action::Add | Action::AddConnection | Action::Refresh | Action::Relocate | Action::Remove | Action::Delete) {
            return Ok(());
        }
        if self.library_mutation_busy() || self.library_sources.installing() {
            return Err("A library folder operation is running".into());
        }
        if matches!(action, Action::Add | Action::AddConnection) {
            return Ok(());
        }
        let id = source.ok_or("Choose a library first")?;
        let loaded = self.session.libraries().inspect();
        if loaded.as_array().into_iter().flatten().any(|s| s["source"] == id && s["builtin"] == true) {
            return Err("Built-in libraries are read-only".into());
        }
        if !self.library_sources.registered.iter().any(|r| r.source == id)
            && !self.library_sources.statuses.contains_key(id)
            && !loaded.as_array().into_iter().flatten().any(|s| s["source"] == id)
        {
            return Err("Unknown library source".into());
        }
        Ok(())
    }

    /// Execute a source action after the presentation pass, with availability checked again.
    /// `path` names the folder for Add and Relocate instead of opening the picker.
    fn library_source_action(
        &mut self,
        ctx: &egui::Context,
        action: Action,
        source: Option<String>,
        path: Option<std::path::PathBuf>,
    ) -> Result<(), String> {
        use crate::editor_windows::ViewAction;
        self.check_source_target(&action, source.as_deref())?;
        self.repaint_editors(ctx);
        match action {
            Action::NewLibrary => {
                if crate::IN_BROWSER {
                    return Err("Native library creation is desktop-only.".into());
                }
                if self.library_mutation_busy() || self.library_sources.busy() || self.library_editors.busy() {
                    return Err("Finish the current library operation first.".into());
                }
                self.dismiss_unapplied_preferences();
                self.dialog = Dialog::NewLibrary(Default::default());
                Ok(())
            }
            Action::Add if path.is_some() => self.acquire_library(ctx, None, true, path),
            Action::Add => {
                self.dismiss_unapplied_preferences();
                self.dialog = Dialog::AddLibrary(None);
                Ok(())
            }
            Action::AddConnection => {
                #[cfg(target_arch = "wasm32")]
                {
                    Err("Library connections need the desktop app.".into())
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    if self.library_sources.busy() || self.library_mutation_busy() {
                        return Err("Finish the current library operation first.".into());
                    }
                    self.library_sources.clear_staged_git_preview();
                    let flow = crate::native_sources::connection::Flow::choose_provider().with_view(self.views.active.id());
                    self.dialog = Dialog::AddConnection(Box::new(flow));
                    Ok(())
                }
            }
            Action::Split => {
                self.split_editors(ctx, !self.views.is_split());
                Ok(())
            }
            Action::Detach => {
                self.queue_view_action(
                    ctx,
                    self.views.active.id(),
                    if self.views.host == self.views.main { ViewAction::Detach } else { ViewAction::Dock },
                );
                Ok(())
            }
            Action::Window => {
                self.queue_view_action(ctx, self.views.active.id(), ViewAction::OpenWindow);
                Ok(())
            }
            Action::Remove => {
                if let Some(source) = source {
                    self.library_sources.remove(&source, &mut self.session);
                    ctx.request_repaint();
                }
                Ok(())
            }
            Action::Refresh | Action::Relocate => {
                #[cfg(target_arch = "wasm32")]
                if matches!(action, Action::Refresh) {
                    self.dismiss_unapplied_preferences();
                    self.dialog = Dialog::AddLibrary(source);
                    return Ok(());
                }
                if let Some(source) = source {
                    let registration = self.library_sources.registered.iter().find(|r| r.source == source).cloned();
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(text) = registration.as_ref().and_then(|r| r.path.strip_prefix(crate::native_sources::git::PREFIX)) {
                        if matches!(action, Action::Relocate) {
                            return Err("Disconnect this Git connection and connect the new repository instead".into());
                        }
                        return self.library_sources.refresh_git(ctx, self.session.libraries().generation(), source, text);
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    if matches!(action, Action::Refresh)
                        && let Some(registration) = registration
                    {
                        return self.library_sources.load_path(registration.source, registration.path, ctx, self.session.libraries().generation());
                    }
                    #[cfg(target_arch = "wasm32")]
                    let _ = registration;
                    // Relocate looks for the existing library, so an empty folder is not offered for creation.
                    self.library_sources.pick_folder(source, ctx, self.session.libraries().generation(), false, path)
                } else {
                    Ok(())
                }
            }
            Action::Delete => self.begin_library_delete(ctx, source.as_deref()),
            #[cfg(not(target_arch = "wasm32"))]
            Action::Check => self.check_library_folder(ctx, source.as_deref()),
            Action::Export => {
                self.library_editors.export_library(ctx, self.session.libraries().export_bundle(source.as_deref().unwrap_or_default())?)
            }
        }
    }

    /// Check a registered native folder without importing it or bypassing editor interaction guards.
    #[cfg(not(target_arch = "wasm32"))]
    fn check_library_folder(&mut self, ctx: &egui::Context, source: Option<&str>) -> Result<(), String> {
        use pcbcraft_mcp::live::Editor as _;
        if self.library_sources.busy() || self.library_mutation_busy() {
            return Err("Finish the current library folder operation before checking it".into());
        }
        let command = pcbcraft_engine::library::check::CHECK;
        if let Some(reason) = (crate::live_control::LiveEditor { app: self, ctx }).refusal(command) {
            return Err(reason);
        }
        let folder = self
            .library_sources
            .registered
            .iter()
            .find(|row| source == Some(row.source.as_str()) && !row.path.is_empty() && !row.path.starts_with(crate::native_sources::git::PREFIX))
            .map(|row| std::path::PathBuf::from(&row.path))
            .ok_or("Select a registered native library folder first")?;
        let catalog = self.session.libraries().cache_identity();
        self.library_checks.start(ctx, folder, self.session.library_check_job(), catalog)
    }

    /// Refuse `wait: true` unless it can be honoured: only `refresh` waits, and only for a source
    /// whose folder is registered on this desktop, so the refresh starts a background read rather
    /// than the folder picker an unregistered source would open. The live endpoint then holds the
    /// reply until the read ends. Requests without `wait: true` always pass.
    #[cfg(not(target_arch = "wasm32"))]
    fn check_waited_refresh(&self, action: &Action, source: Option<&str>, params: &Value) -> Result<(), String> {
        if params["wait"] != true {
            return Ok(());
        }
        if !matches!(action, Action::Refresh) {
            return Err("wait applies only to refresh".into());
        }
        let id = source.ok_or("Choose a library first")?;
        if self.has_git_registration(id) {
            return Err(format!(
                "wait applies only to refreshing a local library folder; `{id}` is a Git connection, whose refresh can be cancelled and keep its old snapshot"
            ));
        }
        if !self.has_local_folder(id) {
            return Err(format!("wait needs a library folder registered on this desktop; `{id}` has none, so refresh would ask for a folder"));
        }
        Ok(())
    }

    /// Whether `source` has a local library folder registered on this desktop, so a refresh
    /// rereads it from disk on a worker. A source without one (for example loaded through
    /// `library.load_source`) would make a refresh open the folder picker instead, and a Git
    /// connection's refresh fetches from its remote.
    #[cfg(not(target_arch = "wasm32"))]
    fn has_local_folder(&self, source: &str) -> bool {
        self.library_sources
            .registered
            .iter()
            .any(|r| r.source == source && !r.path.is_empty() && !r.path.starts_with(crate::native_sources::git::PREFIX))
    }

    /// Whether `source` is registered on this desktop as a Git connection, whose refresh fetches
    /// from the stored origin instead of rereading a local folder.
    #[cfg(not(target_arch = "wasm32"))]
    fn has_git_registration(&self, source: &str) -> bool {
        self.library_sources.registered.iter().any(|r| r.source == source && r.path.starts_with(crate::native_sources::git::PREFIX))
    }

    /// Live source management invokes the same host operations and confirmations as the ribbon.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn library_workspace_command(&mut self, ctx: &egui::Context, id: &str, params: &Value) -> Result<(), String> {
        // Refreshing a named source reloads its local folder from disk and touches no pane, so a
        // script can pick up library files written on disk without opening a Library workspace.
        // It never fetches a Git connection or opens a folder picker.
        if id == "app.library_source" && params.get("view").is_none_or(Value::is_null) {
            let source = params["source"].as_str();
            return match (params["action"].as_str(), source) {
                (Some("refresh"), Some(source)) => {
                    if ["path", "name", "library_id", "license", "origin", "reference", "folder"].iter().any(|field| params.get(*field).is_some()) {
                        return Err("refresh takes only source; path, name, library_id and license apply to new, add and relocate, and origin, reference and folder to git".into());
                    }
                    // A busy, built-in or unknown source gets its own refusal first. Without a pane
                    // the reload is limited to a local folder: a Git connection would contact its
                    // remote, and nobody can answer a folder picker.
                    self.check_source_target(&Action::Refresh, Some(source))?;
                    if self.has_git_registration(source) {
                        return Err(format!(
                            "refresh without a view reloads only a local library folder; `{source}` is a Git connection, so refresh it from a Library pane (pass view)"
                        ));
                    }
                    if !self.has_local_folder(source) {
                        return Err(format!(
                            "refresh without a view needs a library folder registered on this desktop; `{source}` has none, so refresh would ask for a folder"
                        ));
                    }
                    self.check_waited_refresh(&Action::Refresh, Some(source), params)?;
                    self.library_source_action(ctx, Action::Refresh, Some(source.to_owned()), None)
                }
                (Some("refresh"), None) => Err("refresh without a view needs source, a registration ID from inspect_editor".into()),
                _ => Err("view is required for this library source action; only refresh with source runs without a Library pane".into()),
            };
        }
        let view = ViewId(params["view"].as_u64().unwrap_or(self.views.active.id().0));
        let host = self.views.owner(view).ok_or("Unknown view ID")?;
        if self.views.view(view).is_none_or(|view| view.library.is_none()) {
            return Err("Choose the Library workspace in this pane first".into());
        }
        if let Some(tool) = DeleteTool::for_command(id) {
            if params["phase"].as_str().unwrap_or("prepare") != "prepare" {
                return self.library_item_delete_phase(ctx, id, params["phase"].as_str().unwrap_or_default(), params["token"].as_str());
            }
            if !matches!(self.dialog, crate::Dialog::None) {
                return Err("Confirm or cancel the current deletion review first.".into());
            }
            let state = self.views.view(view).and_then(|v| v.library.as_ref()).ok_or("Choose a Library pane.")?;
            let noun = tool.noun();
            if state.project.is_some() || state.part_document.is_some() {
                return Err(format!(
                    "Choose Browse and a published {noun} in an external library. Delete {noun} applies to external folder libraries, not project pins."
                ));
            }
            let source = state.source.clone().ok_or("Select a library folder.")?;
            let key = state.selected.clone().filter(|key| tool.accepts(key.kind)).ok_or(match tool {
                DeleteTool::Part => "Select a generic or orderable part.",
                DeleteTool::Symbol => "Select a symbol.",
                DeleteTool::Footprint => "Select a footprint.",
            })?;
            return self.begin_library_item_delete(ctx, &source, &key);
        }
        if id == "app.library_source" {
            let path = params["path"].as_str().map(std::path::PathBuf::from);
            if path.is_some() && !matches!(params["action"].as_str(), Some("new" | "add" | "relocate")) {
                return Err("path applies only to new, add and relocate".into());
            }
            if ["name", "library_id", "license"].iter().any(|field| params.get(*field).is_some()) && !(path.is_some() && params["action"] == "new") {
                return Err("name, library_id and license apply only to new with a path".into());
            }
            if params["action"] != "git" && ["origin", "reference", "folder"].iter().any(|field| params.get(*field).is_some()) {
                return Err("origin, reference and folder apply only to git".into());
            }
            // Refuse an unsupported wait before any action, including the Git branches below.
            if params["wait"] == true && params["action"] != "refresh" {
                return Err("wait applies only to refresh".into());
            }
            if matches!(params["action"].as_str(), Some("git" | "cancel_git")) && params.get("source").is_some() {
                return Err("source does not apply to Git connection or cancellation".into());
            }
            if params["action"] == "cancel_git" {
                return self.library_sources.cancel_git();
            }
            if params["action"] == "git" {
                return self.connect_git(
                    ctx,
                    pcbcraft_storage::library::git::Selection {
                        origin: params["origin"].as_str().ok_or("Specify the repository origin")?.into(),
                        reference: params["reference"].as_str().ok_or("Specify a branch or tag")?.into(),
                        folder: params["folder"].as_str().unwrap_or_default().into(),
                    },
                );
            }
            let action = match params["action"].as_str() {
                Some("new") => Action::NewLibrary,
                Some("add") => Action::Add,
                Some("refresh") => Action::Refresh,
                Some("relocate") => Action::Relocate,
                Some("remove") => Action::Remove,
                Some("delete") => Action::Delete,
                Some("export") => Action::Export,
                _ => return Err("Unknown library action".into()),
            };
            let source = params["source"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| self.views.view(view).and_then(|v| v.library.as_ref()).and_then(|s| s.source.clone()));
            self.check_waited_refresh(&action, source.as_deref(), params)?;
            self.bind_editor_host(host);
            self.activate_editor(ctx, view);
            let result = match path {
                Some(path) if matches!(action, Action::NewLibrary) => self.create_native_library_at(ctx, path, params),
                path => self.library_source_action(ctx, action, source, path),
            };
            self.bind_editor_host(self.views.main);
            return result;
        }
        if id == "app.library_catalog_edit" {
            self.bind_editor_host(host);
            self.activate_editor(ctx, view);
            let result = self.edit_catalog_selection(ctx, params["copy"] == true);
            self.bind_editor_host(self.views.main);
            return result;
        }
        let mut state = self.library_navigation(view, params)?;
        if ["scope", "source", "library", "item", "query", "type"].iter().any(|field| params.get(*field).is_some()) {
            state.part_document = None;
        }
        if let Some(width) = params["browser_width"].as_f64() {
            state.browser.set_width(width as f32)?;
        }
        if let Some(width) = params["preview_width"].as_f64() {
            state.preview_width.set_preview_width(width as f32)?;
        }
        if let Some(action) = params["tree_action"].as_str() {
            self.library_tree_action(
                &mut state,
                match action {
                    "expand_all" => chrome::TreeAction::ExpandAll,
                    "collapse_all" => chrome::TreeAction::CollapseAll,
                    _ => return Err("Choose expand_all or collapse_all".into()),
                },
            );
        }
        state.sync_preview();
        let camera = match params["preview"].as_str() {
            Some("symbol") => Some(&mut state.symbol_camera),
            Some("footprint") => Some(&mut state.footprint_camera),
            Some(_) => return Err("Choose symbol or footprint preview".into()),
            None => None,
        };
        let zoom = params.get("zoom_percent").map(|v| v.as_f64().map(|z| z as f32 / 100.0).ok_or("Preview zoom must be a number")).transpose()?;
        let pan = match (params.get("pan_x"), params.get("pan_y")) {
            (None, None) => None,
            (Some(x), Some(y)) => {
                Some(egui::vec2(x.as_f64().ok_or("pan_x must be a number")? as f32, y.as_f64().ok_or("pan_y must be a number")? as f32))
            }
            _ => return Err("Preview pan requires both pan_x and pan_y".into()),
        };
        let fit = params.get("fit").map(|v| v.as_bool().ok_or("fit must be a boolean")).transpose()?.unwrap_or(false);
        if let Some(camera) = camera {
            *camera = camera.configured(fit, zoom, pan)?;
        } else if fit || zoom.is_some() || pan.is_some() {
            return Err("Choose a preview before changing its camera".into());
        }
        let pane = self.views.view_mut(view).ok_or("Library pane is unavailable")?;
        // Validation uses a navigation clone, whose model runtime and running saved-project
        // search are deliberately empty for independent pane forks. A commit within this pane
        // must keep each one that still describes the same selection.
        if let Some(previous) = pane.library.as_mut() {
            if state.model_selection() == previous.model_selection() {
                state.model_preview = std::mem::take(&mut previous.model_preview);
            }
            if state.preview_key == previous.preview_key && state.all_revisions == previous.all_revisions {
                state.saved_where_used = std::mem::take(&mut previous.saved_where_used);
            }
        }
        pane.library = Some(state);
        self.repaint_editors(ctx);
        Ok(())
    }

    /// Render a pane from its own navigation state, including inactive mixed editor panes.
    pub(super) fn library_workspace_pane(&mut self, ui: &mut egui::Ui, view: ViewId) {
        ui.painter().rect_filled(ui.max_rect(), 0, pcbcraft_chrome::Tokens::get().backdrop);
        let Some(mut state) = self.views.view_mut(view).and_then(|v| v.library.take()) else { return };
        if adoption::panel(ui, self, &mut state.adoption) {
            if let Some(target) = self.views.view_mut(view) {
                target.library = Some(state);
            }
            return;
        }
        if state.project.is_some() && state.project != self.session.project().map(|project| project.id()) {
            state.project = self.session.project().map(|project| project.id());
            state.project_library = None;
            state.selected = None;
        }
        let loaded = self.session.libraries().inspect();
        let mut ids: BTreeSet<String> = loaded.as_array().into_iter().flatten().filter_map(|s| s["source"].as_str().map(str::to_owned)).collect();
        ids.extend(self.library_sources.registered.iter().map(|r| r.source.clone()));
        ids.extend(self.library_sources.statuses.keys().cloned());
        if state.project.is_none() && state.source.as_ref().is_none_or(|id| !ids.contains(id)) {
            state.source = ids
                .iter()
                .min_by_key(|id| {
                    let data = loaded.as_array().into_iter().flatten().find(|s| s["source"].as_str() == Some(id.as_str()));
                    // The first row the tree shows: built-in before external, then by shown name.
                    (data.is_none_or(|s| s["builtin"] != true), self.source_tree_name(id, data).to_lowercase(), id.to_string())
                })
                .cloned();
            state.kind = state.source.as_deref().map_or(0, |id| default_source_kind(id, state.tree_cache.counts(self.session.libraries(), id)));
            state.selected = None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.library_checks.panel(ui);
        #[cfg(not(target_arch = "wasm32"))]
        self.git_panel(ui);
        self.part_update_actions(ui);
        self.part_document_tabs(ui, &mut state);
        // Move the runtime panel out temporarily: Clone intentionally drops live drags.
        let mut preview = self.views.view_mut(view).map(|v| std::mem::take(&mut v.panels[crate::workspace_panels::PROPERTIES])).unwrap_or_default();
        let mut preview_collapsed = state.preview_collapsed;
        let mut browser = std::mem::take(&mut state.browser);
        let mut preview_width = std::mem::take(&mut state.preview_width);
        let previous_compact = state.compact;
        let mut compact = state.compact;
        let action =
            chrome::workspace(ui, &mut compact, &mut preview, &mut preview_collapsed, &mut browser, &mut preview_width, |ui, region| match region {
                chrome::Region::Browser => {
                    let before = (state.source.clone(), state.project, state.project_library.clone(), state.kind);
                    self.library_tree(ui, &mut state, &ids, &loaded);
                    if before != (state.source.clone(), state.project, state.project_library.clone(), state.kind) {
                        state.part_document = None;
                    }
                }
                chrome::Region::Items => {
                    if let Some(id) = state.part_document {
                        self.part_document_form(ui, id);
                    } else if state.compare.tabs(ui, "library:compare:tab") {
                        state.compare.show(ui, self.session.libraries(), "library:compare", |_| Default::default());
                    } else {
                        self.library_items(ui, &mut state, &loaded);
                    }
                }
                chrome::Region::Preview => {
                    if let Some(id) = state.part_document {
                        #[cfg(not(target_arch = "wasm32"))]
                        if self.library_editors.parts.get(&id).and_then(|doc| doc.preview_binding()).is_some() {
                            self.library_model_preview(ui, view, &mut state);
                            return;
                        }
                        self.part_document_preview(ui, id);
                    } else {
                        self.library_item_preview(ui, &mut state, view);
                    }
                }
            });
        if let Some(id) = self.pending_part_navigation.take() {
            state.part_document = Some(id);
        }
        if let Some(action) = action {
            self.library_tree_action(&mut state, action);
        }
        if state.compact == previous_compact {
            state.compact = compact;
        }
        state.preview_collapsed = preview_collapsed;
        state.browser = browser;
        state.preview_width = preview_width;
        let row_action = state.row_action.take();
        if let Some(target) = self.views.view_mut(view) {
            target.panels[crate::workspace_panels::PROPERTIES] = preview;
            target.library = Some(state);
        }
        if let Some(action) = row_action
            && self.views.active.id() == view
        {
            self.message = match action {
                RowAction::Edit(copy) => self.edit_catalog_selection(ui.ctx(), copy).err(),
                #[cfg(not(target_arch = "wasm32"))]
                RowAction::Model(copy) => {
                    let footprint = self.views.active.library.as_ref().and_then(|s| s.selected.as_ref()).is_some_and(|k| k.kind == Kind::Footprint);
                    self.edit_catalog_selection(ui.ctx(), copy)
                        .and_then(|()| {
                            if footprint {
                                let id = self.library_editors.active.ok_or("Footprint closed.")?;
                                self.begin_footprint_model(ui.ctx(), id, false)
                            } else {
                                Ok(())
                            }
                        })
                        .err()
                }
                RowAction::Delete => {
                    let target = self.views.active.library.as_ref().and_then(|s| s.source.clone().zip(s.selected.clone()));
                    target.and_then(|(source, key)| self.begin_library_item_delete(ui.ctx(), &source, &key).err())
                }
            };
        }
    }
    /// Name a source row shows, as [`crate::native_sources::Sources::display_name`] resolves it: the
    /// loaded library's name, its registered name, the folder name of a failed first read, and
    /// only then its source ID.
    fn source_tree_name<'a>(&'a self, id: &'a str, data: Option<&'a Value>) -> &'a str {
        self.library_sources.display_name(id, data.and_then(|s| s["name"].as_str()))
    }
    /// Project pins and the two source groups share the pinned toolkit tree presentation.
    /// Within each group, sources are ordered by their shown name, case-insensitively. An open
    /// source lists its kinds with identity counts; an open kind lists its item names (#619).
    fn library_tree(&mut self, ui: &mut egui::Ui, state: &mut State, ids: &BTreeSet<String>, loaded: &Value) {
        egui::ScrollArea::vertical().id_salt("library_source_tree").auto_shrink([false, false]).show(ui, |ui| {
            self.project_library_tree(ui, state, loaded);
            for (builtin, title) in [(true, "Built-in"), (false, "Sources")] {
                let open = !state.closed.contains(title);
                let header = |ui: &mut egui::Ui| {
                    chrome::tree(
                        ui,
                        ui.make_persistent_id(title),
                        chrome::Node {
                            label: title,
                            depth: 0,
                            fold: Some(open),
                            selected: false,
                            count: "",
                            readonly: false,
                            problem: None,
                            icon: ToolIcon::Shared("library"),
                            accessible: title,
                            target: None,
                        },
                    )
                };
                #[cfg(target_arch = "wasm32")]
                let (_, fold) = header(ui);
                #[cfg(not(target_arch = "wasm32"))]
                let (_, fold) = if builtin {
                    header(ui)
                } else {
                    ui.horizontal(|ui| {
                        let size = egui::vec2((ui.available_width() - 42.).max(0.), ui.spacing().interact_size.y);
                        let row = ui.allocate_ui(size, header).inner;
                        let enabled = !self.library_sources.busy() && !self.library_mutation_busy();
                        let trigger = controls::named_button(ui, enabled, "+", "library:add_connection").on_hover_text("Add connection");
                        egui::Popup::menu(&trigger).frame(menu::frame()).show(|ui| {
                            if let Some(choice) = chrome::connection_choices(ui, &crate::native_sources::connection::PROVIDER_CHOICES) {
                                self.open_connection_flow(crate::native_sources::connection::PROVIDERS.get(choice).copied());
                            }
                        });
                        row
                    })
                    .inner
                };
                if fold {
                    toggle(&mut state.closed, title.to_owned());
                }
                if !open {
                    continue;
                }
                // Sources are listed by the name the row shows, not by their internal ID.
                let mut rows: Vec<_> = ids
                    .iter()
                    .map(|id| (id, loaded.as_array().into_iter().flatten().find(|s| s["source"] == *id)))
                    .filter(|(_, data)| data.is_some_and(|s| s["builtin"] == true) == builtin)
                    .map(|(id, data)| (id, data, self.source_tree_name(id, data)))
                    .collect();
                rows.sort_by_cached_key(|(id, _, name)| (name.to_lowercase(), (*id).clone()));
                for (id, data, name) in rows {
                    let registration = self.library_sources.registered.iter().find(|r| r.source == *id);
                    let kept = self.library_sources.kept_last_loaded(self.session.libraries(), id);
                    let status = match self.library_sources.status(self.session.libraries(), id) {
                        Some("Available") => None,
                        Some("Loading…") if kept => Some("Loading… · Showing the library as last loaded."),
                        text => text,
                    };
                    let problems: Vec<_> = data.into_iter().flat_map(|s| s["problems"].as_array()).flatten().filter_map(Value::as_str).collect();
                    let problem = status.or_else(|| problems.first().copied());
                    // Counts follow Items and the item rows: the latest revision of each identity.
                    let counts = state.tree_cache.counts(self.session.libraries(), id);
                    let count = counts[1..].iter().sum::<usize>().to_string();
                    let open = state.opened.contains(id);
                    let (clicked, fold) = chrome::tree(
                        ui,
                        ui.make_persistent_id(id),
                        chrome::Node {
                            label: name,
                            depth: 1,
                            fold: (count != "0").then_some(open),
                            selected: state.source.as_ref() == Some(id) && (state.kind == 0 || !open),
                            count: &count,
                            readonly: builtin || kept || registration.is_some_and(|r| !r.writable && !crate::IN_BROWSER),
                            problem,
                            icon: ToolIcon::Shared("folder"),
                            accessible: name,
                            target: None,
                        },
                    );
                    if fold {
                        toggle(&mut state.opened, id.clone());
                    }
                    if clicked {
                        state.project = None;
                        state.project_library = None;
                        state.source = Some(id.clone());
                        state.kind = default_source_kind(id, counts);
                        state.query.clear();
                        state.selected = None;
                        state.compact = 1;
                        state.part_document = None;
                    }
                    if open {
                        for (kind, label) in TREE_KINDS {
                            if counts[kind] == 0 {
                                continue;
                            }
                            let count = counts[kind].to_string();
                            let kind_open = state.opened_kinds.contains(&(id.clone(), kind));
                            let rows = if kind_open { state.tree_cache.rows(self.session.libraries(), id, kind) } else { Arc::from([]) };
                            // An open kind row hands the highlight to its selected item row, if
                            // that row is among the ones shown.
                            let item_shown = rows.iter().take(TREE_ITEM_LIMIT).any(|row| state.tree_selects(id, &row.key));
                            let (slug, icon) = kind_slug(kind);
                            let target = format!("library_tree:{id}:{slug}");
                            let (clicked, fold) = chrome::tree(
                                ui,
                                ui.make_persistent_id((id, kind)),
                                chrome::Node {
                                    label,
                                    depth: 2,
                                    fold: Some(kind_open),
                                    selected: state.source.as_ref() == Some(id) && state.kind == kind && !item_shown,
                                    count: &count,
                                    readonly: false,
                                    problem: None,
                                    icon,
                                    accessible: &format!("{label} in {name}"),
                                    target: Some(&target),
                                },
                            );
                            if fold {
                                toggle(&mut state.opened_kinds, (id.clone(), kind));
                            }
                            if clicked {
                                state.project = None;
                                state.project_library = None;
                                state.source = Some(id.clone());
                                state.kind = kind;
                                state.selected = None;
                                state.compact = 1;
                                state.part_document = None;
                            }
                            if kind_open {
                                Self::library_tree_items(ui, state, id, kind, name, &rows);
                            }
                        }
                    }
                    if state.source.as_ref() == Some(id) {
                        if let Some(status) = status.filter(|status| *status != "Available") {
                            ui.label(egui::RichText::new(status).color(if matches!(status, "Needs reopening" | "Loading…") {
                                pcbcraft_chrome::Tokens::get().text_dim
                            } else {
                                pcbcraft_chrome::Tokens::get().error
                            }));
                        }
                        for problem in problems {
                            ui.label(egui::RichText::new(problem).small().color(pcbcraft_chrome::Tokens::get().error));
                        }
                    }
                }
            }
        });
    }
    /// Item rows under an open kind row of a source, from [`TreeCache::rows`]: at most
    /// [`TREE_ITEM_LIMIT`] rows followed by how many more the list has. Clicking a row selects
    /// that item for Items and Preview, as choosing it in the list does, clears the search so the
    /// list shows it, and shows Preview in a narrow pane. Each row publishes
    /// `library_tree:<source>:<kind>:item:<id>`; the fixed `item` segment keeps an item whose ID
    /// is `fold` apart from the kind row's `library_tree:<source>:<kind>:fold` arrow.
    fn library_tree_items(ui: &mut egui::Ui, state: &mut State, source: &str, kind: usize, library: &str, items: &[TreeRow]) {
        let (slug, icon) = kind_slug(kind);
        for item in items.iter().take(TREE_ITEM_LIMIT) {
            let selected = state.tree_selects(source, &item.key);
            let target = format!("library_tree:{source}:{slug}:item:{}", item.key.id);
            let (clicked, _) = chrome::tree(
                ui,
                ui.make_persistent_id((source, kind, &item.key.id)),
                chrome::Node {
                    label: &item.name,
                    depth: 3,
                    fold: None,
                    selected,
                    count: "",
                    readonly: false,
                    problem: None,
                    icon,
                    accessible: &format!("{} in {library}", item.name),
                    target: Some(&target),
                },
            );
            if clicked {
                state.project = None;
                state.project_library = None;
                state.source = Some(source.to_owned());
                state.kind = kind;
                state.query.clear();
                state.selected = Some(item.key.clone());
                state.compact = 2;
                state.part_document = None;
                state.sync_preview();
            }
        }
        if items.len() > TREE_ITEM_LIMIT {
            ui.label(
                egui::RichText::new(format!("{} more in Items", items.len() - TREE_ITEM_LIMIT))
                    .small()
                    .color(pcbcraft_chrome::Tokens::get().text_dim),
            );
        }
    }
    /// Latest revisions form the list; an explicit preview revision can still address an older item.
    fn library_items(&self, ui: &mut egui::Ui, state: &mut State, loaded: &Value) {
        if state.project.is_some() {
            self.project_library_items(ui, state, loaded);
            return;
        }
        let Some(source) = state.source.as_deref() else {
            ui.label("No libraries");
            return;
        };
        let data = loaded.as_array().into_iter().flatten().find(|s| s["source"] == source);
        let registration = self.library_sources.registered.iter().find(|r| r.source == source);
        chrome::title(ui, self.library_sources.display_name(source, data.and_then(|s| s["name"].as_str())));
        let builtin = data.is_some_and(|s| s["builtin"] == true);
        let live_available = data.is_some_and(|s| s["available"] == true);
        #[cfg(not(target_arch = "wasm32"))]
        let git_snapshot = registration.and_then(|r| crate::native_sources::git::snapshot_details(&r.path));
        #[cfg(target_arch = "wasm32")]
        let git_snapshot: Option<()> = None;
        let loaded_git = data.and_then(|s| s.get("git")).filter(|v| v.is_object());
        #[cfg(not(target_arch = "wasm32"))]
        let snapshot_matches_loaded = git_snapshot.as_ref().is_some_and(|snapshot| {
            loaded_git.is_some_and(|git| {
                git["origin"].as_str() == Some(snapshot.selection.origin.as_str())
                    && git["folder"].as_str() == Some(snapshot.selection.folder.as_str())
                    && git["commit"].as_str() == Some(snapshot.commit.as_str())
            })
        });
        #[cfg(target_arch = "wasm32")]
        let snapshot_matches_loaded = false;
        #[cfg(not(target_arch = "wasm32"))]
        let live_occupies_saved_git = live_available && git_snapshot.is_some() && !snapshot_matches_loaded;
        #[cfg(target_arch = "wasm32")]
        let live_occupies_saved_git = false;
        let is_git = if live_occupies_saved_git { loaded_git.is_some() } else { git_snapshot.is_some() || loaded_git.is_some() };
        let kind = if builtin {
            "Built-in"
        } else if is_git {
            "Git"
        } else if !live_occupies_saved_git && registration.is_some_and(|r| !r.path.is_empty()) {
            "Folder"
        } else {
            "Local files"
        };
        let access = if registration.is_some_and(|r| r.writable) && !self.library_sources.kept_last_loaded(self.session.libraries(), source) {
            "Writable"
        } else {
            "Read-only"
        };
        let license = data.and_then(|s| s["license"].as_str()).unwrap_or("");
        ui.label(
            egui::RichText::new(format!("{kind} · {access}{}", if license.is_empty() { String::new() } else { format!(" · {license}") }))
                .small()
                .color(pcbcraft_chrome::Tokens::get().text_dim),
        );
        #[cfg(not(target_arch = "wasm32"))]
        if live_occupies_saved_git {
            if let Some(git) = loaded_git {
                let origin = git["origin"].as_str().unwrap_or("");
                let folder = git["folder"].as_str().unwrap_or("");
                let commit = git["commit"].as_str().unwrap_or("");
                if !origin.is_empty() {
                    let location = if folder.is_empty() { origin.to_owned() } else { format!("{origin} · {folder}") };
                    ui.add(egui::Label::new(egui::RichText::new(&location).small().color(pcbcraft_chrome::Tokens::get().text_dim)).truncate())
                        .on_hover_text(location);
                }
                let live_line = if commit.is_empty() { "Loaded in session".to_owned() } else { format!("Revision {commit} · Loaded in session") };
                ui.add(egui::Label::new(egui::RichText::new(&live_line).small().color(pcbcraft_chrome::Tokens::get().text_dim)).truncate())
                    .on_hover_text(live_line);
            } else {
                ui.label(egui::RichText::new("Loaded in session").small().color(pcbcraft_chrome::Tokens::get().text_dim));
            }
            if let Some(snapshot) = &git_snapshot {
                let saved_line =
                    format!("Saved Git connection: Revision {} ({}) · Superseded by live source", snapshot.commit, snapshot.selection.reference);
                let saved_hover = if snapshot.selection.folder.is_empty() {
                    format!("{}\n{saved_line}", snapshot.selection.origin)
                } else {
                    format!("{} · {}\n{saved_line}", snapshot.selection.origin, snapshot.selection.folder)
                };
                ui.add(egui::Label::new(egui::RichText::new(&saved_line).small().color(pcbcraft_chrome::Tokens::get().text_dim)).truncate())
                    .on_hover_text(saved_hover);
            }
        }
        if !live_occupies_saved_git && is_git {
            #[cfg(not(target_arch = "wasm32"))]
            let (origin, folder, reference, commit) = if let Some(snapshot) = &git_snapshot {
                (
                    snapshot.selection.origin.as_str(),
                    snapshot.selection.folder.as_str(),
                    Some(snapshot.selection.reference.as_str()),
                    snapshot.commit.as_str(),
                )
            } else {
                (
                    loaded_git.and_then(|g| g["origin"].as_str()).unwrap_or(""),
                    loaded_git.and_then(|g| g["folder"].as_str()).unwrap_or(""),
                    None,
                    loaded_git.and_then(|g| g["commit"].as_str()).unwrap_or(""),
                )
            };
            #[cfg(target_arch = "wasm32")]
            let (origin, folder, reference, commit) = (
                loaded_git.and_then(|g| g["origin"].as_str()).unwrap_or(""),
                loaded_git.and_then(|g| g["folder"].as_str()).unwrap_or(""),
                Option::<&str>::None,
                loaded_git.and_then(|g| g["commit"].as_str()).unwrap_or(""),
            );
            if !origin.is_empty() {
                let location = if folder.is_empty() { origin.to_owned() } else { format!("{origin} · {folder}") };
                ui.add(egui::Label::new(egui::RichText::new(&location).small().color(pcbcraft_chrome::Tokens::get().text_dim)).truncate())
                    .on_hover_text(location);
            }
            let available = if git_snapshot.is_some() { live_available && snapshot_matches_loaded } else { live_available };
            #[cfg(not(target_arch = "wasm32"))]
            let cache_unverified = self.library_sources.is_git_cache_unverified(source);
            #[cfg(target_arch = "wasm32")]
            let cache_unverified = false;
            let availability = if available && !cache_unverified {
                "Available offline (cached)"
            } else if available {
                "Loaded in memory; cache cannot reopen offline"
            } else {
                self.library_sources.statuses.get(source).map(String::as_str).unwrap_or("Unavailable offline")
            };
            let revision_line = match (commit.is_empty(), reference) {
                (false, Some(reference)) => format!("Revision {commit} ({reference}) · {availability}"),
                (false, None) => format!("Revision {commit} · {availability}"),
                (true, Some(reference)) => format!("{reference} · {availability}"),
                (true, None) => availability.to_owned(),
            };
            ui.add(egui::Label::new(egui::RichText::new(&revision_line).small().color(pcbcraft_chrome::Tokens::get().text_dim)).truncate())
                .on_hover_text(revision_line);
        } else if !live_occupies_saved_git && let Some(path) = registration.map(|r| r.path.as_str()).filter(|s| !s.is_empty()) {
            ui.add(egui::Label::new(egui::RichText::new(path).small().color(pcbcraft_chrome::Tokens::get().text_dim)).truncate()).on_hover_text(path);
        }
        let previous_kind = state.kind;
        chrome::toolbar(ui, &mut state.query, &mut state.kind);
        if state.kind != previous_kind {
            state.selected = None;
        }
        let catalog = self.session.libraries();
        let all = catalog.source_items(source);
        if state.selected.as_ref().is_some_and(|key| !all.iter().any(|item| item.key == *key)) {
            state.selected = None;
            state.sync_preview();
        }
        let query = state.query.trim().to_lowercase();
        let mut items: Vec<_> = latest_items(all)
            .into_iter()
            .filter(|item| {
                let kind = kind_index(item.key.kind);
                (state.kind == 0 || state.kind == kind)
                    && format!(
                        "{} {} {} {}",
                        item.name,
                        item.key.id,
                        item.manufacturer_part().map(|m| format!("{} {}", m.manufacturer, m.mpn)).unwrap_or_default(),
                        item.part().map_or_else(String::new, |part| part.search_text())
                    )
                    .to_lowercase()
                    .contains(&query)
            })
            .collect();
        items.sort_by_key(|item| (item.key.kind != Kind::Part, item.name.to_lowercase(), item.key.id.clone()));
        let manufacturers = latest_manufacturers(all);
        let mut counts = BTreeMap::<(String, String), usize>::new();
        for item in &manufacturers {
            if let Some(record) = item.manufacturer_part() {
                *counts.entry((record.part.library.clone(), record.part.id.clone())).or_default() += 1;
            }
        }
        // Generic views nest exact MPN records under the generic revision they reference.
        if state.kind == 0 || state.kind == 3 {
            let mut nested = Vec::new();
            for item in &items {
                if item.key.kind == Kind::ManufacturerPart
                    && state.kind == 0
                    && items.iter().any(|parent| {
                        parent.part().is_some_and(|p| item.manufacturer_part().is_some_and(|m| m.part.library == p.library && m.part.id == p.id))
                    })
                {
                    continue;
                }
                nested.push((*item, false));
                if state.expanded.contains(&item.key)
                    && let Some(part) = item.part()
                {
                    for &child in &manufacturers {
                        if child.manufacturer_part().is_some_and(|m| m.part.library == part.library && m.part.id == part.id) {
                            nested.push((child, true));
                        }
                    }
                }
            }
            self.library_table(ui, state, &nested, false, &counts);
        } else {
            let rows: Vec<_> = items.iter().map(|i| (*i, false)).collect();
            self.library_table(ui, state, &rows, state.kind == 4, &counts);
        }
    }
    /// Build domain columns while the chrome adapter owns selectable table rendering. Part and
    /// orderable rows have a context menu with Add to comparison.
    fn library_table(
        &self,
        ui: &mut egui::Ui,
        state: &mut State,
        items: &[(&Item, bool)],
        orderable: bool,
        counts: &BTreeMap<(String, String), usize>,
    ) {
        let rows: Vec<_> = items
            .iter()
            .map(|(item, nested)| {
                let cells = if orderable {
                    item.manufacturer_part()
                        .map(|m| {
                            vec![
                                m.manufacturer.clone(),
                                m.mpn.clone(),
                                m.part.id.clone(),
                                m.package.clone(),
                                m.specifications.values().map(|v| v.display()).collect::<Vec<_>>().join(", "),
                                m.datasheet.clone().unwrap_or_else(|| "—".into()),
                                format!("r{}", item.key.revision),
                            ]
                        })
                        .unwrap_or_default()
                } else {
                    let part = item.part();
                    let count = part.as_ref().and_then(|p| counts.get(&(p.library.clone(), p.id.clone()))).copied().unwrap_or(0);
                    vec![
                        item.name.clone(),
                        kind_name(item.key.kind).into(),
                        part.as_ref().and_then(|p| p.category.as_ref()).map(|c| c.definition.id.clone()).unwrap_or_else(|| "—".into()),
                        part.as_ref().map(|p| p.packages.values().map(|p| p.name.clone()).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
                        if part.is_some() { count.to_string() } else { String::new() },
                        format!("r{}{}", item.key.revision, if self.session.libraries().conflicting(&item.key) { " · conflict" } else { "" }),
                    ]
                };
                chrome::TableEntry {
                    key: format!("{} {}/{} r{}", kind_name(item.key.kind), item.key.library, item.key.id, item.key.revision),
                    cells,
                    selected: state.selected.as_ref() == Some(&item.key),
                    branch: item.part().map(|_| state.expanded.contains(&item.key)),
                    nested: *nested,
                }
            })
            .collect();
        ui.label(egui::RichText::new(format!("{} items", items.len())).small().color(pcbcraft_chrome::Tokens::get().text_dim));
        let headers: &[&str] = if orderable {
            &["Manufacturer", "Part number", "Generic part", "Package", "Value", "Datasheet", "Rev"]
        } else {
            &["Name", "Type", "Category", "Packages", "Orderable", "Rev"]
        };
        let entries: Vec<_> = items.iter().map(|(item, _)| *item).collect();
        self.item_table(ui, state, headers, &rows, &entries);
    }
    /// Preview exact metadata and dependencies, with an opt-in use report for an open project.
    fn library_item_preview(&mut self, ui: &mut egui::Ui, state: &mut State, _view: ViewId) {
        state.sync_preview();
        state.preview_binding = None;
        let inventory = state.project.and_then(|_| self.project_library_inventory().ok());
        let all: Vec<&Item> = if let Some(inventory) = &inventory {
            inventory.entries().map(|entry| &entry.item).collect()
        } else {
            self.session.libraries().source_items(state.source.as_deref().unwrap_or("")).iter().collect()
        };
        let Some(item) = state.selected.as_ref().and_then(|key| all.iter().find(|i| i.key == *key)).map(|item| (*item).clone()) else {
            #[cfg(not(target_arch = "wasm32"))]
            state.model_preview.clear_selection();
            ui.label("Select an item");
            return;
        };
        let mut revisions: Vec<Key> = all
            .iter()
            .filter(|other| other.key.library == item.key.library && other.key.kind == item.key.kind && other.key.id == item.key.id)
            .map(|other| other.key.clone())
            .collect();
        revisions.sort_by_key(|key| std::cmp::Reverse(key.revision));
        revisions.dedup();
        let imported = inventory.as_ref().and_then(|inv| inv.imported_part(&item.key));
        let searchable = imported.is_none() && !inventory.as_ref().is_some_and(|inv| inv.grouped_definition(&item.key));
        let height = ui.available_height();
        if searchable {
            ui.horizontal_wrapped(|ui| {
                ui.strong("Where Used");
                if controls::small_button(ui, if state.uses_expanded { "Collapse" } else { "Expand" }).clicked() {
                    state.uses_expanded = !state.uses_expanded;
                }
            });
            if state.uses_expanded {
                let kind = kind_name(item.key.kind);
                let identity = format!("{kind} · {} · {}/{} · r{}", item.name, item.key.library, item.key.id, item.key.revision);
                ui.add(egui::Label::new(&identity).truncate()).on_hover_text(identity);
                #[cfg(not(target_arch = "wasm32"))]
                ui.label(state.saved_where_used.scope_label(&state.search_scope, self.session.project().is_some()));
                #[cfg(target_arch = "wasm32")]
                ui.label("Current project · Live");
            }
            ui.horizontal_wrapped(|ui| {
                let previous = state.all_revisions;
                ui.selectable_value(&mut state.all_revisions, false, "This revision");
                ui.selectable_value(&mut state.all_revisions, true, "All revisions");
                if previous != state.all_revisions {
                    state.where_used = None;
                    state.uses_filter.clear();
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        state.saved_where_used = Default::default();
                    }
                }
            });
            if state.uses_expanded || !state.uses_filter.is_empty() {
                ui.horizontal(|ui| {
                    if controls::small_button(ui, "Clear filter").clicked() {
                        state.uses_filter.clear();
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut state.uses_filter)
                            .hint_text("Project, board or reference")
                            .desired_width(ui.available_width()),
                    );
                });
            }
            let available = (ui.available_height() - 14.).max(48.);
            let limit =
                if state.uses_expanded { state.uses_height.unwrap_or(available).clamp(48., available) } else { (height * 0.42).min(available) };
            egui::ScrollArea::vertical().id_salt("where_used_controls").max_height(limit).auto_shrink([false, !state.uses_expanded]).show_viewport(
                ui,
                |ui, viewport| {
                    self.where_used_preview(ui, state, &item.key);
                    #[cfg(not(target_arch = "wasm32"))]
                    saved_uses::show(ui, state, &item.key, &mut self.files.recent);
                    // Preserve the top visible row across Expand, Collapse and divider resizes,
                    // even when the target viewport is taller than the remaining trailing rows.
                    if viewport.min.y > 0. {
                        let last_page = (ui.min_size().y - 48.).max(0.);
                        let keep = viewport.min.y.min(last_page);
                        if keep > 0. && limit + keep > ui.min_size().y {
                            ui.set_min_height(limit + keep);
                        }
                    }
                },
            );
            if state.uses_expanded {
                let (rect, drag) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 7.), egui::Sense::drag());
                ui.painter().hline(rect.x_range(), rect.center().y, ui.visuals().widgets.active.bg_stroke);
                if drag.dragged() {
                    state.uses_height = Some((limit + drag.drag_delta().y).clamp(48., available));
                }
                drag.widget_info(|| egui::WidgetInfo::labeled(egui::Role::GenericContainer, ui.is_enabled(), "Resize Where Used height"));
                drag.on_hover_cursor(egui::CursorIcon::ResizeVertical);
            }
        }
        egui::ScrollArea::vertical().id_salt("library_preview_content").auto_shrink([false, false]).show(ui, |ui| {
            chrome::title(ui, &item.name);
            ui.label(
                egui::RichText::new(format!("{} · {}/{} · r{}", kind_name(item.key.kind), item.key.library, item.key.id, item.key.revision)).small(),
            );
            if let Some(inventory) = &inventory {
                chrome::detail(ui, "Source status", self.project_source_status(inventory, &item));
                let usage = inventory
                    .entries()
                    .find(|entry| entry.item.key == item.key)
                    .map(|entry| entry.used_by.iter().cloned().collect::<Vec<_>>().join(", "))
                    .unwrap_or_default();
                chrome::detail(ui, "Used by", &usage);
            } else if self.session.libraries().conflicting(&item.key) {
                ui.label(egui::RichText::new("Quarantined: conflicting content at this revision").color(pcbcraft_chrome::Tokens::get().error));
            }
            if let Some(symbol) = item.symbol() {
                crate::library_preview::workspace_symbol(ui, &symbol, &mut state.symbol_camera);
                chrome::detail(ui, "Units", &symbol.units().len().to_string());
                if let Some(source) = &symbol.source {
                    chrome::detail(ui, "Source", &source.reference);
                    chrome::detail(ui, "Source kind", &source.kind);
                    chrome::detail(ui, "Source locator", &source.locator);
                }
            }
            if let Some(footprint) = item.footprint() {
                crate::library_preview::workspace_footprint(ui, &footprint, &mut state.footprint_camera);
                let address = Reference { library: item.key.library.clone(), id: item.key.id.clone(), revision: item.key.revision };
                state.preview_binding = self.default_preview_binding(state.project, &address, &footprint);
            }
            if let Some(model) = item.model() {
                chrome::detail(ui, "Geometry", &format!("STEP · {} bytes", model.geometry.size_bytes));
                chrome::detail(ui, "Source", &model.source.reference);
                chrome::detail(ui, "Source kind", &model.source.kind);
                chrome::detail(ui, "Source locator", &model.source.locator);
                #[cfg(not(target_arch = "wasm32"))]
                self.library_model_preview(ui, _view, state);
                #[cfg(target_arch = "wasm32")]
                ui.label("STEP previews require the desktop renderer.");
            }
            chrome::detail(ui, "License", &item.license);
            let mut references = Vec::new();
            if let Some(part) = item.part() {
                self.generic_preview(ui, &part, None, &mut references, state);
            }
            if let Some(record) = item.manufacturer_part() {
                chrome::detail(ui, "Manufacturer", &record.manufacturer);
                chrome::detail(ui, "Part number", &record.mpn);
                chrome::detail(ui, "Generic part", &record.part.id);
                chrome::detail(ui, "Package", &record.package);
                if let Some(url) = record.datasheet.as_ref() {
                    ui.hyperlink_to("Datasheet", url);
                }
                chrome::section(ui, "Specifications");
                let category = self.library_preview_part(state, &record.part).ok().and_then(|p| p.category.clone());
                for (name, value) in &record.specifications {
                    let label = category.as_ref().and_then(|c| c.fields.get(name)).map_or(name.as_str(), |f| f.name.as_str());
                    chrome::detail(ui, label, &value.display());
                }
                chrome::detail(ui, "Source", &record.source.reference);
                references.push(record.part.clone());
                match self.library_preview_part(state, &record.part) {
                    Ok(part) => {
                        self.generic_preview(ui, &part.definition, Some(&record.package), &mut references, state);
                    }
                    Err(error) => {
                        ui.label(egui::RichText::new(error).color(pcbcraft_chrome::Tokens::get().error));
                    }
                }
            }
            if let Some(symbol) = item.symbol()
                && let Some(binding) = &symbol.category
            {
                references.push(binding.definition.clone());
            }
            if let Some((model, _, _)) = &state.preview_binding {
                chrome::section(ui, "3D model");
                ui.label(format!("{}/{} r{}", model.library, model.id, model.revision));
                #[cfg(not(target_arch = "wasm32"))]
                self.library_model_preview(ui, _view, state);
            } else if let (Some(details), Some(inv)) = (imported, inventory.as_ref())
                && !details.models.is_empty()
            {
                chrome::section(ui, if details.models.len() == 1 { "3D model" } else { "3D models" });
                for key in &details.models {
                    let Some(model) = inv.item(key) else { continue };
                    let clicked = ui
                        .horizontal_wrapped(|ui| {
                            let clicked = controls::small_button(ui, &model.name).clicked();
                            ui.weak(self.project_source_status(inv, model));
                            clicked
                        })
                        .inner;
                    if clicked {
                        state.project_library = Some(inv.project_collection(&key.library).into());
                        state.kind = kind_index(Kind::Model);
                        state.query.clear();
                        state.selected = Some(key.clone());
                    }
                }
                #[cfg(not(target_arch = "wasm32"))]
                if details.models.len() == 1 && state.selected.as_ref() == Some(&item.key) {
                    self.library_model_preview(ui, _view, state);
                }
            }
            if let Some(details) = imported {
                for (name, value) in &details.fields {
                    chrome::detail(ui, name, value);
                }
                return;
            }
            #[cfg(not(target_arch = "wasm32"))]
            if matches!(item.key.kind, Kind::Footprint | Kind::Part) {
                let writable =
                    state.project.is_none() && state.source.as_ref().is_some_and(|s| self.writable_libraries().iter().any(|(id, _)| id == s));
                let enabled = !self.library_sources.busy()
                    && !self.library_mutation_busy()
                    && (state.project.is_some() || !self.session.libraries().conflicting(&item.key));
                if controls::named_button(ui, enabled, row_actions::model_action_label(writable), "library:edit_model").clicked() {
                    state.row_action = Some(RowAction::Model(!writable));
                }
            }
            chrome::section(ui, "Revisions");
            for revision in revisions {
                let label = format!("r{}", revision.revision);
                if chrome::revision(ui, &label, revision == item.key) {
                    state.selected = Some(revision);
                }
            }
            chrome::section(ui, "Depends on");
            if references.is_empty() {
                ui.label("None");
            }
            let mut seen = BTreeSet::new();
            for reference in references.into_iter().filter(|r| seen.insert((r.library.clone(), r.id.clone(), r.revision))) {
                ui.label(format!("{}/{} r{}", reference.library, reference.id, reference.revision));
            }
        });
    }
    /// Show authored search metadata and HTTP(S) references alongside geometry. Orderable records
    /// choose their exact package; generic browsing uses the first package. Missing selections
    /// never fall back silently.
    fn default_preview_binding(
        &self,
        project: Option<uuid::Uuid>,
        address: &Reference,
        fp: &pcbcraft_engine::board::definition::FootprintDefinition,
    ) -> Option<(Reference, Reference, Option<Alignment>)> {
        let link = pcbcraft_engine::board::footprint_assets::default_step::read(&fp.assets, &fp.imported_body_models)?;
        let draft = self.draft_catalog(project);
        link.resolve(draft.as_deref().unwrap_or_else(|| self.session.libraries())).ok()?;
        Some((link.model, address.clone(), link.alignment))
    }

    fn generic_preview(&self, ui: &mut egui::Ui, part: &PartDefinition, package: Option<&str>, references: &mut Vec<Reference>, state: &mut State) {
        references.extend(part.symbol.clone());
        if let Some(category) = &part.category {
            references.push(category.definition.clone());
            chrome::detail(ui, "Category", &category.definition.id);
        }
        chrome::detail(ui, "Source", &part.source.reference);
        if let Some(description) = &part.description {
            chrome::detail(ui, "Description", description);
        }
        if !part.keywords.is_empty() {
            chrome::detail(ui, "Keywords", &part.keywords.join(", "));
        }
        for link in &part.links {
            // Native validation already restricts references to HTTP(S); recheck before
            // turning one into a clickable action in case a pinned record was hand-edited.
            if let Some(url) = pcbcraft_chrome::properties::web_link(&link.url) {
                ui.horizontal(|ui| {
                    ui.label(format!("{}:", link.label));
                    ui.hyperlink_to(url, url);
                });
            } else {
                chrome::detail(ui, &link.label, &link.url);
            }
        }
        match self.library_preview_part(state, &part.reference()) {
            Ok(resolved) => {
                if let Some(symbol) = &resolved.symbol {
                    chrome::detail(ui, "Units", &symbol.units().len().to_string());
                }
                let selected = package.map_or_else(|| part.packages.values().next(), |id| part.packages.get(id));
                if let Some(package) = selected {
                    if let Some(ModelBinding::Library { definition, alignment }) = &package.model {
                        state.preview_binding = Some((definition.clone(), package.footprint.clone(), *alignment));
                    }
                    let footprint = if state.project.is_some() {
                        self.project_library_inventory().ok().and_then(|inventory| inventory.footprint(&package.footprint))
                    } else {
                        self.session.libraries().footprint(&package.footprint.library, &package.footprint.id, package.footprint.revision)
                    };
                    if package.model.is_none()
                        && let Some(fp) = &footprint
                    {
                        state.preview_binding = self.default_preview_binding(state.project, &package.footprint, fp);
                    }
                    if let Some(symbol) = &resolved.symbol {
                        ui.columns(2, |columns| {
                            chrome::detail(&mut columns[0], "Symbol", &symbol.name);
                            chrome::detail(&mut columns[1], "Footprint", &package.name);
                        });
                        // Start both controls and canvases below the taller wrapped caption.
                        ui.columns(2, |columns| {
                            crate::library_preview::workspace_symbol(&mut columns[0], symbol, &mut state.symbol_camera);
                            if let Some(footprint) = footprint {
                                crate::library_preview::workspace_footprint(&mut columns[1], &footprint, &mut state.footprint_camera);
                            }
                        });
                    } else if let Some(footprint) = footprint {
                        chrome::detail(ui, "Footprint", &package.name);
                        crate::library_preview::workspace_footprint(ui, &footprint, &mut state.footprint_camera);
                    }
                } else {
                    if let Some(symbol) = &resolved.symbol {
                        crate::library_preview::workspace_symbol(ui, symbol, &mut state.symbol_camera);
                    }
                    if let Some(package) = package {
                        ui.label(egui::RichText::new(format!("Package {package} is unavailable")).color(pcbcraft_chrome::Tokens::get().error));
                    }
                }
            }
            Err(error) => {
                ui.label(egui::RichText::new(error).color(pcbcraft_chrome::Tokens::get().error));
            }
        }
        chrome::section(ui, "Packages");
        if part.packages.is_empty() {
            ui.label("No packages");
        }
        for package in part.packages.values() {
            references.push(package.footprint.clone());
            if let Some(ModelBinding::Library { definition, .. }) = &package.model {
                references.push(definition.clone());
            }
            chrome::detail(ui, &package.name, &format!("{} terminals mapped", package.mapping.len()));
            controls::collapsing(ui, ("package_mapping", &package.name), "Pin map", false, None, |ui| {
                let mut rows: Vec<(&str, Vec<&str>)> = package
                    .mapping
                    .iter()
                    .map(|(terminal, pads)| {
                        let mut sorted_pads: Vec<&str> = pads.iter().map(String::as_str).collect();
                        sorted_pads.sort_by(|a, b| pcbcraft_engine::authoring::natural_cmp(a, b));
                        (terminal.as_str(), sorted_pads)
                    })
                    .collect();
                rows.sort_by(|(a, _), (b, _)| pcbcraft_engine::authoring::natural_cmp(a, b));
                for (terminal, pads) in rows {
                    chrome::detail(ui, terminal, &pads.join(", "));
                }
                if !package.unconnected_pads.is_empty() {
                    let mut unconnected: Vec<&str> = package.unconnected_pads.iter().map(String::as_str).collect();
                    unconnected.sort_by(|a, b| pcbcraft_engine::authoring::natural_cmp(a, b));
                    chrome::detail(ui, "Unconnected pads", &unconnected.join(", "));
                }
            });
        }
        chrome::section(ui, "Orderable parts");
        let records = if state.project.is_some() {
            self.project_library_inventory()
                .map(|inventory| {
                    inventory
                        .entries()
                        .filter_map(|entry| entry.item.manufacturer_part())
                        .filter(|record| record.part == part.reference())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        } else {
            self.session.libraries().manufacturers_for(&part.reference())
        };
        for record in records {
            ui.label(format!("{} · {}", record.manufacturer, record.mpn));
        }
    }
    /// Project previews resolve their pinned closure; source previews resolve the current catalog.
    fn library_preview_part(&self, state: &State, reference: &Reference) -> Result<pcbcraft_engine::library::sources::ResolvedPart, String> {
        if state.project.is_some() {
            self.project_library_inventory()?.resolve_part(reference).cloned()
        } else {
            self.session.libraries().resolve_part(reference).cloned()
        }
    }
}
/// The kind's word in live target names and inspection, and its Browser tree icon, for a kind
/// index from [`kind_index`].
fn kind_slug(kind: usize) -> (&'static str, ToolIcon) {
    match kind {
        1 => ("symbol", ToolIcon::Symbol),
        2 => ("footprint", ToolIcon::Footprint),
        3 => ("part", ToolIcon::Bom),
        4 => ("orderable", ToolIcon::Shared("library")),
        _ => ("model", ToolIcon::Shared("box")),
    }
}

const TREE_KINDS: [(usize, &str); 5] = [(1, "Symbols"), (2, "Footprints"), (3, "Generic parts"), (4, "Orderable parts"), (5, "3D models")];

/// Start the built-in collection with complete parts, leaving individual definitions
/// accessible through the type selector and tree. Preserve folder library browsing.
fn default_source_kind(source: &str, counts: [usize; 6]) -> usize {
    let parts = kind_index(Kind::Part);
    if source == "bundled-basic-components" && counts[parts] > 0 { parts } else { 0 }
}
/// Stable kind mapping keeps display vocabulary separate from stored schema names.
fn kind_index(kind: Kind) -> usize {
    match kind {
        Kind::Symbol => 1,
        Kind::Footprint => 2,
        Kind::Part => 3,
        Kind::ManufacturerPart => 4,
        Kind::Model => 5,
        Kind::Category => 0,
    }
}
/// User-facing names follow #315 without renaming persisted records or commands.
fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Symbol => "Symbol",
        Kind::Footprint => "Footprint",
        Kind::Part => "Generic part",
        Kind::ManufacturerPart => "Orderable part",
        Kind::Category => "Category",
        Kind::Model => "3D model",
    }
}
/// One item row of the Browser tree: the shown name and the latest revision's key.
#[derive(Clone, Debug)]
struct TreeRow {
    name: String,
    key: Key,
}

/// Browser tree counts and item rows for one catalog snapshot, so drawing a frame neither
/// rescans nor resorts a source (#619). Any source change gives the catalog a new
/// [`Catalog::cache_identity`](pcbcraft_engine::library::sources::Catalog::cache_identity); the
/// cache then drops everything and recomputes only what the tree shows.
#[derive(Clone, Debug, Default)]
struct TreeCache {
    identity: Option<Arc<()>>,
    counts: BTreeMap<String, [usize; 6]>,
    rows: BTreeMap<(String, usize), Arc<[TreeRow]>>,
}
impl TreeCache {
    /// Forget everything derived from an older catalog snapshot.
    fn sync(&mut self, catalog: &pcbcraft_engine::library::sources::Catalog) {
        let identity = catalog.cache_identity();
        if !self.identity.as_ref().is_some_and(|known| Arc::ptr_eq(known, &identity)) {
            *self = Self { identity: Some(identity), ..Self::default() };
        }
    }
    /// Identity counts per kind for `source`, as [`latest_counts`] computes them.
    fn counts(&mut self, catalog: &pcbcraft_engine::library::sources::Catalog, source: &str) -> [usize; 6] {
        self.sync(catalog);
        *self.counts.entry(source.to_owned()).or_insert_with(|| latest_counts(catalog.source_items(source)))
    }
    /// The rows an open kind row lists: the latest revision of each identity of that kind in
    /// `source`, ordered by name and then ID.
    fn rows(&mut self, catalog: &pcbcraft_engine::library::sources::Catalog, source: &str, kind: usize) -> Arc<[TreeRow]> {
        self.sync(catalog);
        self.rows
            .entry((source.to_owned(), kind))
            .or_insert_with(|| {
                let mut rows: Vec<_> = latest_items(catalog.source_items(source))
                    .into_iter()
                    .filter(|item| kind_index(item.key.kind) == kind)
                    .map(|item| TreeRow { name: item.name.clone(), key: item.key.clone() })
                    .collect();
                rows.sort_by_cached_key(|row| (row.name.to_lowercase(), row.key.id.clone()));
                rows.into()
            })
            .clone()
    }
}

/// Most item rows one kind row of the Browser tree shows; the rest stay reachable in Items.
const TREE_ITEM_LIMIT: usize = 500;

/// How many identities of each kind `items` holds, counting each identity once whatever its
/// revisions, indexed like [`kind_index`] (index 0 collects categories).
fn latest_counts(items: &[Item]) -> [usize; 6] {
    let mut counts = [0; 6];
    for item in latest_items(items) {
        counts[kind_index(item.key.kind)] += 1;
    }
    counts
}

/// The latest revision of each (kind, ID) identity among `items`, in no particular order.
fn latest_items(items: &[Item]) -> Vec<&Item> {
    let mut latest: BTreeMap<(Kind, &str), &Item> = BTreeMap::new();
    for item in items {
        let key = (item.key.kind, item.key.id.as_str());
        if latest.get(&key).is_none_or(|old| old.key.revision < item.key.revision) {
            latest.insert(key, item);
        }
    }
    latest.into_values().collect()
}

/// Toggle an independent branch without coupling Browser and list expansion state.
fn toggle<T: Ord>(values: &mut BTreeSet<T>, value: T) {
    if !values.remove(&value) {
        values.insert(value);
    }
}

/// Both nested and flat views represent the same latest orderable records, including records
/// that deliberately retain a dependency on an older generic-part revision.
fn latest_manufacturers(items: &[Item]) -> Vec<&Item> {
    let mut latest: BTreeMap<(&str, &str), &Item> = BTreeMap::new();
    for item in items.iter().filter(|i| i.key.kind == Kind::ManufacturerPart) {
        let key = (item.key.library.as_str(), item.key.id.as_str());
        if latest.get(&key).is_none_or(|old| old.key.revision < item.key.revision) {
            latest.insert(key, item);
        }
    }
    latest.into_values().collect()
}
