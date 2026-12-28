//! The Home page: open from the house button in the app bar. It replaces the ribbon and canvas
//! while it is shown and leaves the open project, its history and any unsaved edits untouched.
//! Document actions reuse the existing dialogs and file jobs.

use egui::Ui;
use pcbcraft_chrome::{home, menu::MenuIcon};

use super::{Dialog, IN_BROWSER, PcbApp, keymap};

/// What a Home row or tile asked for, applied after the page is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Back,
    New,
    NewBoard,
    Open,
    #[cfg(not(target_arch = "wasm32"))]
    StopWaiting(u64),
    #[cfg(not(target_arch = "wasm32"))]
    OpenPath,
    #[cfg(not(target_arch = "wasm32"))]
    ImportKiCad,
    #[cfg(not(target_arch = "wasm32"))]
    ImportEasyEDA,
    /// Start a new project from a saved one.
    #[cfg(not(target_arch = "wasm32"))]
    NewFromTemplate,
    /// Import SVG or DXF artwork onto the open board.
    ImportArtwork,
    Save,
    SaveAs,
    CloseProject,
    Preferences,
    About,
    /// Pick a PCBcraft fabrication ZIP and review it in Manufacturing.
    GerberViewer,
    /// Open a fresh copy of the bundled example with this stable ID.
    OpenExample(&'static str),
    #[cfg(not(target_arch = "wasm32"))]
    CheckUpdates,
    #[cfg(not(target_arch = "wasm32"))]
    OpenRecent(usize),
    Recovery,
    #[cfg(not(target_arch = "wasm32"))]
    RemoveRecent(usize),
    #[cfg(not(target_arch = "wasm32"))]
    ClearRecent,
    /// Connect AI assistants, the Help row the narrow app bar gives way to. Desktop only.
    #[cfg(not(target_arch = "wasm32"))]
    Connect,
}

impl PcbApp {
    /// Hide the main editors and cancel work whose owner and Cancel control will be hidden. A
    /// Gerber Viewer request from an earlier visit to Home no longer opens its package: only a
    /// change from an editor to Home ends that visit, so showing Home while it is already up
    /// keeps the request it started. Library preparation in a hidden view is cancelled on every
    /// call.
    pub(super) fn show_home(&mut self) {
        if !self.home {
            self.retire_gerber_viewer_request();
        }
        self.views.cancel_hidden_adoption(true);
        self.home = true;
        self.views.suspend();
    }

    /// Draw the Home page in the space below the app bar and apply the chosen action.
    pub(super) fn home_page(&mut self, ui: &mut Ui) {
        #[cfg(not(target_arch = "wasm32"))]
        self.files.recent.prepare_previews(ui.ctx());
        self.example_previews.prepare(ui.ctx());
        let (mut navigation, mut start) = (None, None);
        #[cfg(not(target_arch = "wasm32"))]
        let mut path = self.home_open_path.take();
        home::page(
            ui,
            |ui| self.home_navigation(ui, &mut navigation),
            |ui| {
                self.home_start(
                    ui,
                    &mut start,
                    #[cfg(not(target_arch = "wasm32"))]
                    &mut path,
                )
            },
        );
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.home_open_path = path;
        }
        if let Some(action) = navigation.or(start) {
            self.home_action(ui.ctx(), action);
        }
    }

    /// The rail: back to the workspace, then the project and app actions with their shortcuts.
    /// Save rows are disabled without a project or while a file job runs, like the File menu.
    fn home_navigation(&self, ui: &mut Ui, action: &mut Option<Action>) {
        if home::back_to(ui, self.session.project().map(|project| project.name.as_str())).clicked() {
            *action = Some(Action::Back);
        }
        let key = |id| if IN_BROWSER { String::new() } else { self.keymap.display_or_empty(id) };
        let file_ready = !self.files.busy();
        let can_save = self.can_save_project();
        let mut rows = vec![
            ("home:start", "Start", String::new(), true, None),
            ("home:new", "New Project", key(keymap::FILE_NEW), self.session.available("project.new"), Some(Action::New)),
            ("home:open", "Open…", key(keymap::FILE_OPEN), file_ready, Some(Action::Open)),
        ];
        if IN_BROWSER {
            rows.push(("home:save", "Download Project…", String::new(), can_save, Some(Action::Save)));
        } else {
            rows.push(("home:save", "Save", key(keymap::FILE_SAVE), can_save, Some(Action::Save)));
            rows.push(("home:save_as", "Save As…", key(keymap::FILE_SAVE_AS), can_save, Some(Action::SaveAs)));
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            rows.insert(2, ("home:new_from_template", "New from Template…", String::new(), file_ready, Some(Action::NewFromTemplate)));
            rows.insert(4, ("home:import_kicad", "Import…", String::new(), file_ready, Some(Action::ImportKiCad)));
            rows.insert(5, ("home:import_easyeda", "Import EasyEDA Pro…", String::new(), file_ready, Some(Action::ImportEasyEDA)));
        }
        let can_import_artwork = self.can_import_artwork();
        let artwork_row = if IN_BROWSER { 3 } else { 6 };
        rows.insert(artwork_row, ("home:import_artwork", "Import Artwork…", String::new(), can_import_artwork, Some(Action::ImportArtwork)));
        let first_save = artwork_row + 1;
        if self.session.project().is_none() {
            rows.push(("home:recovery", "Recover unsaved work…", String::new(), file_ready, Some(Action::Recovery)));
        }
        rows.push(("home:close_project", "Close Project", String::new(), self.can_close_document(), Some(Action::CloseProject)));
        let first_app = rows.len();
        rows.push(("home:preferences", "Preferences", self.keymap.display_or_empty(keymap::FILE_PREFERENCES), true, Some(Action::Preferences)));
        rows.push(("home:about", "About PCBCraft", String::new(), true, Some(Action::About)));
        #[cfg(not(target_arch = "wasm32"))]
        rows.push(("home:check_updates", "Check for Updates…", String::new(), true, Some(Action::CheckUpdates)));
        #[cfg(not(target_arch = "wasm32"))]
        rows.push(("home:connect", "Connect AI assistants…", String::new(), true, Some(Action::Connect)));
        for (index, (id, label, shortcut, enabled, picked)) in rows.into_iter().enumerate() {
            if index == first_save || index == first_app {
                home::separator(ui);
            }
            let row = home::nav_row(ui, id, label, &shortcut, picked.is_none(), enabled);
            if picked == Some(Action::ImportArtwork) {
                pcbcraft_chrome::automation::publish_enabled(ui, &row, id, enabled);
            }
            #[cfg(not(target_arch = "wasm32"))]
            if matches!(picked, Some(Action::ImportKiCad | Action::ImportEasyEDA | Action::NewFromTemplate | Action::Recovery)) {
                pcbcraft_chrome::automation::publish_enabled(ui, &row, id, enabled);
            }
            #[cfg(target_arch = "wasm32")]
            if picked == Some(Action::Recovery) {
                pcbcraft_chrome::automation::publish_enabled(ui, &row, id, enabled);
            }
            if row.clicked() {
                *action = picked;
            }
        }
    }

    /// The Start section: project actions, the quick tools that need no project, desktop history
    /// from successful file jobs, then the bundled examples.
    fn home_start(&self, ui: &mut Ui, action: &mut Option<Action>, #[cfg(not(target_arch = "wasm32"))] path: &mut Option<String>) {
        home::heading(ui, "Start", "Create a schematic or PCB, or open a saved project.");
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(activity) = self.files.home_activity() {
            ui.horizontal_wrapped(|ui| {
                ui.label(activity);
                if self.waiting.is_none()
                    && let Some(id) = self.files.abandonable_operation()
                    && pcbcraft_chrome::controls::named_button(ui, true, "Stop waiting", "home:stop_waiting").clicked()
                {
                    *action = Some(Action::StopWaiting(id));
                }
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !self.files.busy()
            && let Some(value) = path
        {
            let field = pcbcraft_chrome::properties::named_text(ui, "Project path", value, "home:project_path");
            let valid = std::path::Path::new(value.trim()).is_absolute();
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let mut dismiss = false;
            ui.horizontal(|ui| {
                if pcbcraft_chrome::controls::named_button(ui, valid, "Open by path", "home:open_path").clicked() || (valid && enter) {
                    *action = Some(Action::OpenPath);
                }
                dismiss = pcbcraft_chrome::controls::button(ui, "Dismiss").clicked();
            });
            if dismiss {
                *path = None;
            }
        }
        let open_caption = if IN_BROWSER {
            "Choose a .pc project file".to_owned()
        } else if let Some(shortcut) = self.keymap.display_for(keymap::FILE_OPEN) {
            format!("Choose project.json or a .pc file ({shortcut})")
        } else {
            "Choose project.json or a .pc file".to_owned()
        };
        let tiles = [
            (
                "home:new_tile",
                MenuIcon::New,
                "New Schematic",
                "Start an empty schematic".to_owned(),
                true,
                self.session.available("project.new"),
                Action::New,
            ),
            (
                "home:new_board_tile",
                MenuIcon::NewBoard,
                "New PCB",
                "Start an empty PCB".to_owned(),
                false,
                self.session.available("project.new"),
                Action::NewBoard,
            ),
            ("home:open_tile", MenuIcon::Open, "Open Project", open_caption, false, !self.files.busy(), Action::Open),
        ];
        home::section(ui, "New", |ui| {
            home::action_grid(ui, "home_new", tiles.len(), |ui, index, width| {
                let Some((id, icon, label, caption, primary, enabled, picked)) = tiles.get(index) else { return };
                let tile = home::Tile { icon: *icon, label, caption, primary: *primary, enabled: *enabled };
                if home::action_tile(ui, id, width, tile).clicked() {
                    *action = Some(*picked);
                }
            });
        });
        self.home_quick_tools(ui, action);
        #[cfg(not(target_arch = "wasm32"))]
        home::section(ui, "Recent projects", |ui| {
            let entries = self.files.recent.entries();
            if entries.is_empty() {
                home::empty_recents(ui);
                return;
            }
            home::grid(ui, "recent_projects", entries.len(), |ui, index, width| {
                let Some(entry) = entries.get(index) else { return };
                let path = entry.path.to_string_lossy();
                let preview = self.files.recent.preview(&entry.path);
                let state = match preview {
                    Some(Some(preview)) if preview.is_empty() => home::PreviewState::Empty,
                    Some(Some(_)) => home::PreviewState::Ready,
                    Some(None) => home::PreviewState::Unavailable,
                    None => home::PreviewState::Loading,
                };
                let card = home::RecentCard { title: &entry.name, path: &path, enabled: !self.files.busy(), preview: state };
                let picked = home::recent_card(ui, &path, width, card, |painter, rect| {
                    if let Some(Some(preview)) = preview {
                        preview.paint(painter, rect, self.preferences.paper());
                    }
                });
                if picked.open {
                    *action = Some(Action::OpenRecent(index));
                } else if picked.remove {
                    *action = Some(Action::RemoveRecent(index));
                }
            });
            if home::clear_recents(ui).clicked() {
                *action = Some(Action::ClearRecent);
            }
        });
        self.home_examples(ui, action);
    }

    /// Tools that work without a project, as action cards that wrap with the page like the New
    /// cards. Gerber Viewer is the live target `home:gerber_viewer_tile`; its caption names the
    /// only files it opens, and it is disabled while a file job or another package read runs.
    fn home_quick_tools(&self, ui: &mut Ui, action: &mut Option<Action>) {
        let tiles = [(
            "home:gerber_viewer_tile",
            MenuIcon::Search,
            "Gerber Viewer",
            "PCBcraft fabrication ZIPs only",
            self.gerber_viewer_ready(),
            Action::GerberViewer,
        )];
        home::section(ui, "Quick tools", |ui| {
            home::action_grid(ui, "home_quick_tools", tiles.len(), |ui, index, width| {
                let Some((id, icon, label, caption, enabled, picked)) = tiles.get(index) else { return };
                let tile = home::Tile { icon: *icon, label, caption, primary: false, enabled: *enabled };
                if home::action_tile(ui, id, width, tile).clicked() {
                    *action = Some(*picked);
                }
            });
        });
    }

    /// Example project cards with their preferred project previews. Each card is the live target
    /// `home:example:<id>`, disabled like Open Project while a file job runs.
    fn home_examples(&self, ui: &mut Ui, action: &mut Option<Action>) {
        let examples = &crate::example_projects::EXAMPLES;
        home::section(ui, "Example projects", |ui| {
            home::grid(ui, "example_projects", examples.len(), |ui, index, width| {
                let Some(example) = examples.get(index) else { return };
                let preview = self.example_previews.preview(index);
                let state = if preview.is_some() { home::PreviewState::Ready } else { home::PreviewState::Unavailable };
                let card = home::ExampleCard { title: example.title, description: example.description, enabled: !self.files.busy(), preview: state };
                let picked = home::example_card(ui, &example.target(), width, card, |painter, rect| {
                    if let Some(texture) = preview {
                        crate::project_thumbnail::paint_texture(painter, rect, texture);
                    }
                });
                if picked.clicked() {
                    *action = Some(Action::OpenExample(example.id));
                }
            });
        });
    }

    /// Start opening a fresh copy of the bundled example `id` after the unsaved-changes decision.
    /// An unknown ID or a file job that is already running reports in the status bar and leaves
    /// the open project and Home as they were.
    pub(super) fn begin_example_open(&mut self, id: &str, ctx: &egui::Context) {
        self.file_notice = None;
        self.message = match crate::example_projects::find(id) {
            Some(example) => self.files.open_example(example, self.session.revision(), ctx).err(),
            None => Some(format!("There is no example project `{id}`.")),
        };
    }

    /// Apply a Home action. New opens an Untitled project in the workspace at once. Open and the
    /// example cards keep Home up until the project is opened, so cancelling returns to it; saving
    /// returns to the workspace like SolidCraft's start page. Example and recent cards ask about
    /// unsaved changes first and are ignored while a file job runs. Gerber Viewer keeps Home up
    /// until its package has loaded and reports a refusal in the status bar.
    fn home_action(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Back => self.home = false,
            Action::New => self.new_project(ctx),
            Action::NewBoard => self.unless_unsaved(super::unsaved::Then::NewBoard, ctx),
            Action::Open => self.open_project_file(ctx),
            #[cfg(not(target_arch = "wasm32"))]
            Action::StopWaiting(id) => {
                let opening = self.files.opening_project();
                if let Err(error) = self.stop_waiting_for_file(Some(id)) {
                    self.message = Some(error);
                } else if opening {
                    self.home_open_path.get_or_insert_with(String::new);
                }
                ctx.request_repaint();
            }
            #[cfg(not(target_arch = "wasm32"))]
            Action::OpenPath => {
                if !self.files.busy()
                    && let Some(path) = self.home_open_path.as_deref()
                {
                    self.unless_unsaved(super::unsaved::Then::OpenRecent(path.trim().into()), ctx);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Action::ImportKiCad => self.request_kicad_import(ctx),
            #[cfg(not(target_arch = "wasm32"))]
            Action::ImportEasyEDA => self.request_easyeda_import(ctx),
            #[cfg(not(target_arch = "wasm32"))]
            Action::NewFromTemplate => self.new_from_template(ctx),
            Action::ImportArtwork => self.open_artwork_import(),
            Action::Save => {
                self.home = false;
                self.primary_save(ctx);
            }
            Action::SaveAs => {
                self.home = false;
                self.dialog = Dialog::SaveEncoding;
            }
            Action::Preferences => self.open_preferences(),
            Action::CloseProject => self.message = self.request_close_document(ctx).err(),
            Action::About => self.dialog = Dialog::About,
            Action::GerberViewer => self.message = self.open_gerber_viewer(ctx).err(),
            Action::OpenExample(id) => {
                if !self.files.busy() {
                    self.unless_unsaved(super::unsaved::Then::OpenExample(id), ctx);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Action::CheckUpdates => self.help_action(super::Help::CheckUpdates),
            #[cfg(not(target_arch = "wasm32"))]
            Action::OpenRecent(index) => {
                if !self.files.busy()
                    && let Some(entry) = self.files.recent.entries().get(index)
                {
                    self.unless_unsaved(super::unsaved::Then::OpenRecent(entry.path.clone()), ctx);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Action::RemoveRecent(index) => {
                if let Some(entry) = self.files.recent.entries().get(index) {
                    let path = entry.path.clone();
                    self.files.recent.remove(&path);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Action::ClearRecent => self.files.recent.clear(),
            #[cfg(not(target_arch = "wasm32"))]
            Action::Connect => self.dialog = Dialog::LocalMcp { error: None, copied: false },
            Action::Recovery => self.open_recovery_offer(ctx),
        }
    }
}
