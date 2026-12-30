//! The macOS menu bar: PCBCraft's existing commands as native menus. Adapted from SolidCraft's
//! `apps/solidcraft/src/native_menu.rs` and the shared kit's `window_chrome::native_menu`. The kit's
//! menu fixes each entry's key when it is built, and PCBCraft's change with the keymap and with
//! what has the keyboard, so the bar is made with `muda`, the crate the kit uses.
//!
//! File, View, Window and Help entries call the handlers of the in-window controls. Edit entries
//! depend on what has the keyboard (a canvas, a text field, a library editor), so the choice is
//! passed to the focused window as the key press or clipboard request it stands for, and is
//! routed there as before.
//!
//! macOS gives a key to the menu bar first, and an entry that is off still swallows its key. So
//! while a dialog or a system panel is open the entries are not only off but lose their keys
//! ([`Keys`]), and the dialog's text fields and shortcut recorder get them as before.
//!
//! The entries build on every system so that their tests run everywhere; only macOS shows them.

use egui::{Context, Event, Id, Key, Modifiers, ViewportCommand, ViewportId};
use serde_json::{Value, json};

use crate::{Dialog, Help, PcbApp, editor_layout::HostId, editor_windows, keymap, recent_projects::RecentProject, unsaved, window_commands::Panel};

/// Shift+Command+Z is the Redo chord of macOS menus and text fields.
const MAC_REDO: &str = "Ctrl+Shift+Z";

/// What a menu entry does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Preferences,
    Quit,
    New,
    Open,
    OpenRecent,
    ClearRecent,
    Import,
    ImportArtwork,
    Save,
    SaveAs,
    Versions,
    ExportPdf,
    CloseProject,
    Rename,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Duplicate,
    SelectAll,
    Schematic,
    Board,
    Panel(Panel, &'static str),
    Fit,
    ZoomToSelection,
    Units,
    Assistant,
    Search,
    NewWindow,
    Detach,
    Help(Help),
}

/// One entry of the bar: its menu id, label, and the shortcut action whose key it shows (or "").
type Row = (Entry, &'static str, &'static str, &'static str);

const PREFERENCES: Row = (Entry::Preferences, "file.preferences", "Preferences…", keymap::FILE_PREFERENCES);
const QUIT: Row = (Entry::Quit, "file.quit", "Quit PCBCraft", keymap::FILE_QUIT);
const CLEAR_RECENT: Row = (Entry::ClearRecent, "file.clear_recent", "Clear Menu", "");
/// Above Open Recent.
const FILE_TOP: &[Row] = &[(Entry::New, "file.new", "New Project", keymap::FILE_NEW), (Entry::Open, "file.open", "Open…", keymap::FILE_OPEN)];
/// Below Open Recent, in groups set apart by separators, as are the lists that follow.
const FILE: &[&[Row]] = &[
    &[(Entry::Import, "file.import", "Import…", ""), (Entry::ImportArtwork, "file.import_artwork", "Import Artwork…", "")],
    &[
        (Entry::Save, "file.save", "Save", keymap::FILE_SAVE),
        (Entry::SaveAs, "file.save_as", "Save As…", keymap::FILE_SAVE_AS),
        (Entry::Versions, "file.versions", "Version History…", ""),
        (Entry::ExportPdf, "file.export_pdf", "Export Schematic PDF…", ""),
    ],
    &[(Entry::Rename, "file.rename", "Rename Project…", ""), (Entry::CloseProject, "file.close", "Close Project", "")],
];
const EDIT: &[&[Row]] = &[
    &[(Entry::Undo, "edit.undo", "Undo", keymap::EDIT_UNDO), (Entry::Redo, "edit.redo", "Redo", keymap::EDIT_REDO)],
    &[
        (Entry::Cut, "edit.cut", "Cut", keymap::EDIT_CUT),
        (Entry::Copy, "edit.copy", "Copy", keymap::EDIT_COPY),
        (Entry::Paste, "edit.paste", "Paste", keymap::EDIT_PASTE),
        (Entry::Duplicate, "edit.duplicate", "Duplicate", keymap::EDIT_DUPLICATE),
        (Entry::SelectAll, "edit.select_all", "Select All", keymap::EDIT_SELECT_ALL),
    ],
];
const VIEW: &[&[Row]] = &[
    &[(Entry::Schematic, "view.schematic", "Schematic", ""), (Entry::Board, "view.board", "PCB Layout", "")],
    &[
        (Entry::Panel(Panel::Browser, "browser"), "view.browser", "Show or Hide Browser", ""),
        (Entry::Panel(Panel::Parts, "parts"), "view.parts", "Show or Hide Parts Catalog", ""),
        (Entry::Panel(Panel::Nets, "nets"), "view.nets", "Show or Hide Nets", ""),
        (Entry::Panel(Panel::Comments, "comments"), "view.comments", "Show or Hide Comments", ""),
        (Entry::Panel(Panel::Properties, "properties"), "view.properties", "Show or Hide Properties", ""),
        (Entry::Panel(Panel::Filters, "selection_filters"), "view.filters", "Show or Hide Selection Filters", ""),
        (Entry::Assistant, "view.assistant", "Show or Hide Assistant", keymap::ASSISTANT_TOGGLE),
    ],
    &[
        (Entry::Fit, "view.fit", "Zoom to Fit", ""),
        (Entry::ZoomToSelection, "view.zoom_to_selection", "Zoom to Selection", ""),
        (Entry::Units, "view.switch_units", "Switch Units", keymap::VIEW_SWITCH_UNITS),
    ],
];
const WINDOWS: &[&[Row]] = &[&[(Entry::NewWindow, "window.new", "New Window", ""), (Entry::Detach, "window.detach", "Move View to New Window", "")]];
const HELP: &[&[Row]] = &[
    &[
        (Entry::Search, "help.search", "Search Commands…", keymap::FILE_COMMAND_SEARCH),
        (Entry::Help(Help::Shortcuts), "help.shortcuts", "Keyboard Shortcuts", ""),
    ],
    &[
        (Entry::Help(Help::Connect), "help.connect", "Connect AI Assistants…", ""),
        (Entry::Help(Help::CheckUpdates), "help.updates", "Check for Updates…", ""),
        (Entry::Help(Help::Report), "help.report", "Report an Issue…", ""),
    ],
];

/// Every entry of the bar but the recent projects.
fn rows() -> impl Iterator<Item = &'static Row> {
    let grouped = [FILE, EDIT, VIEW, WINDOWS, HELP].into_iter().flatten().copied().flatten();
    [&PREFERENCES, &QUIT, &CLEAR_RECENT].into_iter().chain(FILE_TOP).chain(grouped)
}

/// The entry with menu id `id`.
fn entry(id: &str) -> Option<Entry> {
    rows().find(|row| row.1 == id).map(|row| row.0)
}

/// Which entries show, and so take, their keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keys {
    All,
    /// A symbol or footprint editor has the focus: shortcuts it never runs stay with it, since it
    /// reads some of their chords as its own (Shift with the Save chord publishes).
    Definition,
    /// A dialog or a system panel is in front, or no window has the focus.
    Quit,
    /// A shortcut is being recorded.
    None,
}

impl Keys {
    fn shows(self, action: &str) -> bool {
        match self {
            Self::All => true,
            Self::Definition => !keymap::inactive_in_definition_editors().contains(&action),
            Self::Quit => action == keymap::FILE_QUIT,
            Self::None => false,
        }
    }
}

/// `key` as a menu accelerator. Only Command chords on a character key qualify: a plain letter in
/// the menu bar would be taken from text fields. Other bindings keep working in the window.
fn accelerator(key: &str) -> Option<String> {
    let chord = keymap::chord(key).filter(|chord| chord.modifiers.ctrl && !chord.modifiers.mac_cmd)?;
    let name = chord.logical_key.name();
    let plain = name.len() == 1 && name.bytes().all(|byte| byte.is_ascii_alphanumeric());
    if !plain && !matches!(name, "Comma" | "Period" | "Slash") {
        return None;
    }
    let (alt, shift) = (if chord.modifiers.alt { "Alt+" } else { "" }, if chord.modifiers.shift { "Shift+" } else { "" });
    Some(format!("Cmd+{alt}{shift}{name}"))
}

/// The accelerator an entry shows for shortcut `action`: its first Command chord. Redo prefers
/// the macOS chord while the person has it bound.
fn shortcut(keymap: &keymap::Keymap, action: &str) -> String {
    let keys = keymap.keys(action);
    let mac_redo = keys.iter().find(|key| action == keymap::EDIT_REDO && *key == MAC_REDO);
    mac_redo.into_iter().chain(&keys).find_map(|key| accelerator(key)).unwrap_or_default()
}

/// The key `row` shows while `keys` applies, or "".
fn key(keymap: &keymap::Keymap, keys: Keys, row: &Row) -> String {
    if keys.shows(row.3) { shortcut(keymap, row.3) } else { String::new() }
}

/// The Open Recent labels. Projects of one name are told apart by their paths. The native menu
/// reads a single `&` as a mnemonic mark.
fn recent_labels(recent: &[RecentProject]) -> Vec<String> {
    let label = |project: &RecentProject| {
        let twins = recent.iter().filter(|other| other.name == project.name).count() > 1;
        if twins { format!("{} ({})", project.name, project.path.display()) } else { project.name.clone() }
    };
    recent.iter().map(|project| label(project).replace('&', "&&")).collect()
}

/// Shortcut actions chosen in the menu and waiting for the window that had the focus.
fn queue_id() -> Id {
    Id::unique("menu-bar-actions")
}

fn queue(ctx: &Context, window: ViewportId, action: &'static str) {
    ctx.data_mut(|data| data.get_temp_mut_or_default::<Vec<(ViewportId, &'static str)>>(queue_id()).push((window, action)));
    ctx.request_repaint_of(window);
}

/// Hand this window the shortcut actions chosen for it, as the key presses they stand for. Call it
/// before the window reads its keys. A focused text field gets the chord it knows itself, not the
/// person's binding. A focused browser row counts as its editor. Returns the actions that have no
/// key here.
pub(crate) fn deliver(ctx: &Context, keymap: &keymap::Keymap) -> Vec<&'static str> {
    let window = ctx.viewport_id();
    let actions: Vec<&'static str> = ctx.data_mut(|data| {
        let queue = data.get_temp_mut_or_default::<Vec<(ViewportId, &'static str)>>(queue_id());
        let mine = queue.iter().filter(|(target, _)| *target == window).map(|(_, action)| *action).collect();
        queue.retain(|(target, _)| *target != window);
        mine
    });
    let typing = crate::clipboard::clipboard_keyboard_blocked(ctx);
    let mut left = Vec::new();
    for action in actions {
        let chord = if typing {
            match action {
                keymap::EDIT_UNDO => Some((Key::Z, Modifiers::NONE)),
                keymap::EDIT_REDO => Some((Key::Z, Modifiers::SHIFT)),
                keymap::EDIT_SELECT_ALL => Some((Key::A, Modifiers::NONE)),
                _ => continue,
            }
            .map(|(key, extra)| (key, command() | extra))
        } else {
            keymap.keys(action).first().and_then(|key| keymap::chord(key)).map(|chord| {
                let Modifiers { alt, shift, ctrl, mac_cmd, .. } = chord.modifiers;
                let extra = Modifiers { alt, shift, ..Modifiers::NONE };
                let held = match (ctrl, mac_cmd) {
                    // Physical Control with Command, which macOS tells apart from Command alone.
                    (true, true) => Modifiers { ctrl: true, mac_cmd: true, command: true, ..Modifiers::NONE },
                    (true, false) => command(),
                    _ => Modifiers::NONE,
                };
                (chord.logical_key, held | extra)
            })
        };
        match chord {
            Some((key, modifiers)) => {
                ctx.input_mut(|input| input.events.push(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }));
            }
            None => left.push(action),
        }
    }
    left
}

/// The modifiers egui reports for a held Command key, or Ctrl where that is the command key.
fn command() -> Modifiers {
    if cfg!(target_os = "macos") {
        Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE }
    } else {
        Modifiers { ctrl: true, command: true, ..Modifiers::NONE }
    }
}

/// What the person chose.
#[derive(Clone, Debug)]
enum Choice {
    Entry(Entry),
    Recent(std::path::PathBuf),
}

/// Where a menu choice goes.
#[derive(Clone, Copy, Debug)]
struct Target {
    /// The focused window of this app, which may be the Assistant's. `None` while a system panel
    /// has the focus or every window is minimized.
    window: Option<ViewportId>,
    /// The editor window whose view the choice acts on; the main one when none has the focus.
    host: HostId,
}

impl PcbApp {
    fn menu_target(&self, ctx: &Context) -> Target {
        let window = ctx.input(|input| input.raw.viewports.iter().find(|(_, info)| info.focused == Some(true)).map(|(id, _)| *id));
        let host = self.views.hosts.keys().copied().find(|host| Some(editor_windows::viewport(*host)) == window).unwrap_or(self.views.main);
        Target { window, host }
    }

    /// Whether the bound host shows a symbol or footprint editor, which has its own Save and history.
    fn menu_in_definition(&self) -> bool {
        self.views.active.definition.is_some() && !(self.home && self.views.host == self.views.main)
    }

    /// Whether nothing is in front of the workspace. The expanded Parts Catalog covers it too.
    fn menu_ready(&self, target: Target) -> bool {
        target.window.is_some() && matches!(self.dialog, Dialog::None) && !self.parts.is_modal() && !self.project_action_pending()
    }

    /// Which entries take their keys now, with `target`'s host bound.
    fn menu_keys(&self, target: Target) -> Keys {
        if self.keymap.capturing() {
            Keys::None
        } else if !self.menu_ready(target) {
            Keys::Quit
        } else if self.menu_in_definition() {
            Keys::Definition
        } else {
            Keys::All
        }
    }

    /// Whether `entry` can run now, with `target`'s host bound. Everything but Quit waits for what
    /// is in front of the workspace, except that the Parts Catalog's own entry closes it.
    fn menu_enabled(&self, entry: Entry, target: Target) -> bool {
        if entry == Entry::Quit {
            return !self.keymap.capturing() && !self.project_action_pending();
        }
        let closes_catalog = self.parts.is_modal() && matches!(self.dialog, Dialog::None) && matches!(entry, Entry::Panel(Panel::Parts, _));
        if !self.menu_ready(target) && !closes_catalog {
            return false;
        }
        let ready = !self.files.busy();
        let shown = self.session.project().is_some() && !(self.home && self.views.host == self.views.main);
        // A window with its own text or history decides for itself what Undo means.
        let own_history = self.menu_in_definition() || target.window != Some(editor_windows::viewport(self.views.host));
        match entry {
            Entry::Quit | Entry::Preferences | Entry::Search | Entry::Units | Entry::Assistant | Entry::Help(_) => true,
            Entry::New => self.session.available("project.new"),
            Entry::Open | Entry::OpenRecent | Entry::Import => ready,
            Entry::ClearRecent => !self.files.recent.entries().is_empty(),
            Entry::ImportArtwork => self.can_import_artwork(),
            // A library editor does not publish while a text field has the keyboard.
            Entry::Save if self.menu_in_definition() => !self.menu_typing && self.library_save_available(),
            Entry::Save => self.can_save_project(),
            Entry::SaveAs => self.can_save_project(),
            Entry::Versions => ready && self.can_show_versions(),
            Entry::ExportPdf => self.can_export_schematic_pdf(),
            Entry::CloseProject => self.can_close_document(),
            Entry::Rename => self.session.available("project.rename"),
            Entry::Undo => own_history || self.menu_typing || self.session.available("edit.undo"),
            Entry::Redo => own_history || self.menu_typing || self.session.available("edit.redo"),
            Entry::Cut | Entry::Copy | Entry::Paste => true,
            Entry::Duplicate => !self.keymap.keys(keymap::EDIT_DUPLICATE).is_empty(),
            Entry::SelectAll => !self.keymap.keys(keymap::EDIT_SELECT_ALL).is_empty(),
            Entry::Panel(..) => shown && !self.views.active.auxiliary(),
            Entry::Schematic | Entry::Board | Entry::Fit | Entry::ZoomToSelection | Entry::NewWindow | Entry::Detach => shown,
        }
    }

    /// Run a chosen entry. The choice is checked again: the state can change between the native
    /// menu's last update and the frame that reads it.
    fn choose_menu_entry(&mut self, ctx: &Context, choice: Choice) {
        let target = self.menu_target(ctx);
        self.bind_editor_host(target.host);
        match choice {
            Choice::Entry(entry) if self.menu_enabled(entry, target) => self.run_menu_entry(ctx, entry, target),
            Choice::Recent(path) if self.menu_enabled(Entry::OpenRecent, target) => self.unless_unsaved(unsaved::Then::OpenRecent(path), ctx),
            _ => {}
        }
        self.bind_editor_host(self.views.main);
        self.repaint_editors(ctx);
    }

    fn run_menu_entry(&mut self, ctx: &Context, entry: Entry, target: Target) {
        let window = target.window.unwrap_or(ViewportId::ROOT);
        let view = self.views.active.id().0;
        let command = match entry {
            Entry::Preferences => return self.open_preferences(),
            Entry::Quit => return self.request_project_close(ctx),
            Entry::New => return self.new_project(ctx),
            Entry::Open => return self.open_project_file(ctx),
            // Chosen with its path, in `choose_menu_entry`.
            Entry::OpenRecent => return,
            Entry::ClearRecent => return self.files.recent.clear(),
            Entry::Import => return self.request_kicad_import(ctx),
            Entry::ImportArtwork => return self.open_artwork_import(),
            // A library editor publishes its own document.
            Entry::Save if self.menu_in_definition() => return queue(ctx, window, keymap::FILE_SAVE),
            Entry::Save => return self.primary_save(ctx),
            Entry::SaveAs => {
                self.dialog = Dialog::SaveEncoding;
                return;
            }
            Entry::Versions => {
                self.message = self.show_versions(ctx).err();
                return;
            }
            Entry::ExportPdf => return self.open_schematic_pdf(),
            Entry::CloseProject => {
                self.message = self.request_close_document(ctx).err();
                return;
            }
            Entry::Rename => return self.ask_name("project.rename"),
            Entry::Undo => return queue(ctx, window, keymap::EDIT_UNDO),
            Entry::Redo => return queue(ctx, window, keymap::EDIT_REDO),
            Entry::Duplicate => return queue(ctx, window, keymap::EDIT_DUPLICATE),
            Entry::SelectAll => return queue(ctx, window, keymap::EDIT_SELECT_ALL),
            Entry::Cut => return ctx.send_viewport_cmd_to(window, ViewportCommand::RequestCut),
            Entry::Copy => return ctx.send_viewport_cmd_to(window, ViewportCommand::RequestCopy),
            Entry::Paste => return ctx.send_viewport_cmd_to(window, ViewportCommand::RequestPaste),
            Entry::Units => {
                self.preferences.units = self.preferences.units.toggled();
                return;
            }
            Entry::Assistant => return self.toggle_assistant(ctx),
            Entry::Search => return self.open_command_search(ctx),
            Entry::Help(pick) => return self.help_action(pick),
            Entry::Schematic => ("view.set_workspace", json!({"view": view, "workspace": "schematic"})),
            Entry::Board => ("view.set_workspace", json!({"view": view, "workspace": "board"})),
            Entry::Panel(panel, name) => ("window.set_panel", json!({"window": target.host.0, "panel": name, "open": !self.panel_open(panel)})),
            Entry::Fit => ("view.fit", json!({"view": view})),
            Entry::ZoomToSelection => ("view.zoom_to_selection", json!({"view": view})),
            Entry::NewWindow => ("view.open_window", json!({"view": view})),
            Entry::Detach => ("view.detach", json!({"view": view})),
        };
        self.bind_editor_host(self.views.main);
        self.message = self.run_window_command(ctx, command.0, &command.1).err();
    }

    /// Give the current window its waiting menu choices. Save, Undo and Redo without a key of their
    /// own run as the buttons in the window do; a library editor reads them in its own frame.
    pub(crate) fn deliver_menu_actions(&mut self, ctx: &Context) {
        if ctx.input(|input| input.viewport().focused != Some(false)) {
            self.menu_typing = crate::clipboard::clipboard_keyboard_blocked(ctx);
        }
        self.menu_unbound.clear();
        for action in deliver(ctx, &self.keymap) {
            if self.menu_in_definition() {
                self.menu_unbound.push(action);
            } else if matches!(action, keymap::EDIT_UNDO | keymap::EDIT_REDO) && self.session.available(action) {
                self.run(action, &Value::Null);
                self.repaint_editors(ctx);
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use native::Installed;

#[cfg(target_os = "macos")]
mod native {
    use std::sync::mpsc::{Receiver, sync_channel};

    use muda::{AboutMetadata, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu, accelerator::Accelerator};

    use super::*;

    /// Recent projects' menu ids are this and their place in the list.
    const RECENT: &str = "file.recent.";

    /// One entry as the native menu holds it.
    struct Shown {
        row: &'static Row,
        menu: Submenu,
        item: MenuItem,
        /// The key it takes, or "".
        key: String,
    }

    impl Shown {
        /// Show and take `key`, or none for "". The menu crate ignores the removal of a key on
        /// macOS, so an entry that loses its key is replaced by a fresh one in the same place.
        fn set_key(&mut self, key: String) -> muda::Result<()> {
            if self.key == key {
                return Ok(());
            }
            // A key the menu crate can't read stays with the window.
            match key.parse::<Accelerator>() {
                Ok(accelerator) => self.item.set_accelerator(Some(accelerator))?,
                Err(_) => {
                    let place = self.menu.items().iter().position(|other| other.id() == self.item.id());
                    let bare = MenuItem::with_id(self.row.1, self.row.2, self.item.is_enabled(), None);
                    self.menu.remove(&self.item)?;
                    match place {
                        Some(place) => self.menu.insert(&bare, place)?,
                        None => self.menu.append(&bare)?,
                    }
                    self.item = bare;
                }
            }
            self.key = key;
            Ok(())
        }
    }

    /// The installed menu bar with what it currently shows.
    pub(crate) struct Installed {
        items: Vec<Shown>,
        recent_menu: Submenu,
        recent_items: Vec<MenuItem>,
        recent: Vec<RecentProject>,
        keymap: keymap::Keymap,
        keys: Keys,
        events: Receiver<MenuEvent>,
        /// Keeps the native menu alive.
        _menu: Menu,
    }

    impl std::fmt::Debug for Installed {
        /// The native menu has no readable form of its own.
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Installed").field("recent", &self.recent).field("keys", &self.keys).finish_non_exhaustive()
        }
    }

    fn separator() -> PredefinedMenuItem {
        PredefinedMenuItem::separator()
    }

    impl Installed {
        /// Build the bar in the system's layout and make it the app's. The keys and the recent
        /// projects follow with the first [`Self::refresh`]. Main thread only, once: the menu
        /// crate keeps the first event handler it is given.
        fn new(ctx: &Context) -> muda::Result<Self> {
            let mut items = Vec::new();
            let mut add = |menu: &Submenu, row: &'static Row| {
                let item = MenuItem::with_id(row.1, row.2, false, None);
                menu.append(&item)?;
                items.push(Shown { row, menu: menu.clone(), item, key: String::new() });
                muda::Result::Ok(())
            };

            let app = Submenu::new("PCBCraft", true);
            let about = AboutMetadata { name: Some("PCBCraft".into()), version: Some(crate::display_version()), ..Default::default() };
            app.append_items(&[&PredefinedMenuItem::about(Some("About PCBCraft"), Some(about)), &separator()])?;
            add(&app, &PREFERENCES)?;
            app.append_items(&[
                &separator(),
                &PredefinedMenuItem::services(None),
                &separator(),
                &PredefinedMenuItem::hide(Some("Hide PCBCraft")),
                &PredefinedMenuItem::hide_others(None),
                &PredefinedMenuItem::show_all(None),
                &separator(),
            ])?;
            add(&app, &QUIT)?;

            let recent_menu = Submenu::new("Open Recent", true);
            recent_menu.append(&separator())?;
            add(&recent_menu, &CLEAR_RECENT)?;

            let menu = Menu::new();
            menu.append(&app)?;
            for (title, groups) in [("File", FILE), ("Edit", EDIT), ("View", VIEW), ("Window", WINDOWS), ("Help", HELP)] {
                let submenu = Submenu::new(title, true);
                if title == "File" {
                    for row in FILE_TOP {
                        add(&submenu, row)?;
                    }
                    submenu.append_items(&[&recent_menu, &separator()])?;
                }
                for (index, group) in groups.iter().enumerate() {
                    if index > 0 {
                        submenu.append(&separator())?;
                    }
                    for row in *group {
                        add(&submenu, row)?;
                    }
                }
                if title == "Window" {
                    submenu.append_items(&[
                        &separator(),
                        &PredefinedMenuItem::minimize(None),
                        &PredefinedMenuItem::maximize(None),
                        &PredefinedMenuItem::fullscreen(None),
                        &separator(),
                        &PredefinedMenuItem::bring_all_to_front(None),
                    ])?;
                }
                menu.append(&submenu)?;
                match title {
                    // macOS lists the open windows in the one and puts its menu search in the other.
                    "Window" => submenu.set_as_windows_menu_for_nsapp(),
                    "Help" => submenu.set_as_help_menu_for_nsapp(),
                    _ => {}
                }
            }

            let (sender, events) = sync_channel(64);
            let ctx = ctx.clone();
            MenuEvent::set_event_handler(Some(move |event| {
                // A full queue means the app has not drawn for 64 choices; the next ones are dropped.
                let _ = sender.try_send(event);
                ctx.request_repaint();
            }));
            menu.init_for_nsapp();
            Ok(Self {
                items,
                recent_menu,
                recent_items: Vec::new(),
                recent: Vec::new(),
                keymap: keymap::Keymap::default(),
                keys: Keys::None,
                events,
                _menu: menu,
            })
        }

        /// What was chosen since the last call.
        fn choices(&self) -> Vec<Choice> {
            let choice = |event: MenuEvent| {
                let id = event.id.as_ref();
                match id.strip_prefix(RECENT) {
                    Some(index) => self.recent.get(index.parse::<usize>().ok()?).map(|project| Choice::Recent(project.path.clone())),
                    None => entry(id).map(Choice::Entry),
                }
            };
            self.events.try_iter().filter_map(choice).collect()
        }

        /// Show the keys `keymap` gives the entries while `keys` applies, and the `recent` projects.
        fn refresh(&mut self, keymap: &keymap::Keymap, keys: Keys, recent: &[RecentProject]) -> muda::Result<()> {
            if self.keys != keys || self.keymap != *keymap {
                (self.keys, self.keymap) = (keys, keymap.clone());
                for shown in &mut self.items {
                    shown.set_key(key(keymap, keys, shown.row))?;
                }
            }
            if self.recent != recent {
                for item in self.recent_items.drain(..) {
                    self.recent_menu.remove(&item)?;
                }
                for (index, label) in recent_labels(recent).iter().enumerate() {
                    let item = MenuItem::with_id(format!("{RECENT}{index}"), label, true, None);
                    self.recent_menu.insert(&item, index)?;
                    self.recent_items.push(item);
                }
                self.recent = recent.to_vec();
            }
            Ok(())
        }

        /// Turn the entries on or off.
        fn enable(&self, enabled: impl Fn(Entry) -> bool) {
            let entries = self.items.iter().map(|shown| (shown.row.0, &shown.item));
            for (entry, item) in entries.chain(self.recent_items.iter().map(|item| (Entry::OpenRecent, item))) {
                let on = enabled(entry);
                if item.is_enabled() != on {
                    item.set_enabled(on);
                }
            }
        }
    }

    impl PcbApp {
        /// Replace the system's default menu bar with PCBCraft's. Call it once on the main thread,
        /// after the event loop has started. On failure the default bar stays and the status bar
        /// says why.
        pub fn install_menu_bar(&mut self, ctx: &Context) {
            match Installed::new(ctx) {
                Ok(bar) => self.menu_bar = Some(bar),
                Err(error) => self.message = Some(format!("The menu bar is unavailable: {error}")),
            }
        }

        /// Run the entries chosen since the last pass, then bring the bar up to date with the
        /// shortcuts, recent projects and what can run now. Also call it in passes that paint
        /// nothing, so the bar works while every window is minimized.
        pub(crate) fn menu_bar_tick(&mut self, ctx: &Context) {
            let Some(mut bar) = self.menu_bar.take() else { return };
            for choice in bar.choices() {
                self.choose_menu_entry(ctx, choice);
            }
            let target = self.menu_target(ctx);
            self.bind_editor_host(target.host);
            if let Err(error) = bar.refresh(&self.keymap, self.menu_keys(target), self.files.recent.entries()) {
                self.message = Some(format!("The menu bar could not be updated: {error}"));
            }
            bar.enable(|entry| self.menu_enabled(entry, target));
            self.bind_editor_host(self.views.main);
            self.menu_bar = Some(bar);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{click, harness, new_project};
    use egui_kittest::{
        Harness,
        kittest::{NodeT as _, Queryable as _},
    };

    fn focus(h: &mut Harness<'_, PcbApp>) {
        h.input_mut().viewports.entry(ViewportId::ROOT).or_default().focused = Some(true);
        h.run();
    }

    /// Choose the entry `id` as the native menu reports it.
    fn choose(h: &mut Harness<'_, PcbApp>, id: &str) {
        let ctx = h.ctx.clone();
        h.state_mut().choose_menu_entry(&ctx, Choice::Entry(entry(id).unwrap()));
        h.run();
    }

    fn keys(h: &Harness<'_, PcbApp>) -> Keys {
        h.state().menu_keys(h.state().menu_target(&h.ctx))
    }

    fn enabled(h: &mut Harness<'_, PcbApp>, entry: Entry) -> bool {
        let target = h.state().menu_target(&h.ctx);
        h.state().menu_enabled(entry, target)
    }

    #[test]
    fn every_entry_has_its_own_id_and_key() {
        let keymap = keymap::Keymap::default();
        let shown: Vec<_> = rows().map(|row| (row.1, key(&keymap, Keys::All, row))).collect();
        for (index, (id, key)) in shown.iter().enumerate() {
            for (other, other_key) in &shown[index + 1..] {
                assert_ne!(id, other);
                assert!(key.is_empty() || key != other_key, "{id} and {other}");
            }
        }
        let key = |id: &str| shown.iter().find(|(other, _)| *other == id).map(|(_, key)| key.as_str());
        assert_eq!(key("file.save"), Some("Cmd+S"));
        assert_eq!(key("file.save_as"), Some("Cmd+Shift+S"));
        assert_eq!(key("file.preferences"), Some("Cmd+Comma"));
        assert_eq!(key("edit.redo"), Some("Cmd+Shift+Z"), "the macOS chord, not Command+Y");
    }

    #[test]
    fn recent_projects_of_one_name_show_their_paths() {
        let project = |name: &str, path: &str| RecentProject { name: name.into(), path: path.into() };
        let labels = recent_labels(&[project("R&D", "/a.pc"), project("Board", "/b.pc"), project("Board", "/c.pc")]);
        assert_eq!(labels, ["R&&D", "Board (/b.pc)", "Board (/c.pc)"]);
    }

    /// The menu crate must read every key the bar shows, or the entry would silently have none.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_menu_crate_reads_every_key() {
        for row in rows() {
            let key = key(&keymap::Keymap::default(), Keys::All, row);
            assert!(key.is_empty() || key.parse::<muda::accelerator::Accelerator>().is_ok(), "{} {key}", row.1);
        }
    }

    /// The bar shows the person's own Command chords. Plain keys, which text fields need, never
    /// become menu keys.
    #[test]
    fn menu_keys_follow_the_keymap() {
        let mut keymap = keymap::Keymap::default();
        keymap.bind(keymap::FILE_SAVE, "Ctrl+Alt+J", true).unwrap();
        assert_eq!(shortcut(&keymap, keymap::FILE_SAVE), "Cmd+Alt+J");
        keymap.bind(keymap::FILE_SAVE, "J", true).unwrap();
        assert_eq!(shortcut(&keymap, keymap::FILE_SAVE), "");
        keymap.clear(keymap::FILE_SAVE).unwrap();
        assert_eq!(shortcut(&keymap, keymap::FILE_SAVE), "");
        assert_eq!(accelerator("Ctrl+Cmd+J"), None, "physical Control has no menu form here");
        assert_eq!(accelerator("Ctrl+F5"), None);
    }

    /// Entries that are off leave their keys to the panel or dialog in front.
    #[test]
    fn a_system_panel_with_the_focus_turns_the_entries_off() {
        let mut h = harness();
        focus(&mut h);
        assert!(enabled(&mut h, Entry::Copy));
        h.input_mut().viewports.entry(ViewportId::ROOT).or_default().focused = Some(false);
        h.run();
        assert!(!enabled(&mut h, Entry::Copy));
        assert_eq!(keys(&h), Keys::Quit);
    }

    /// macOS gives the menu bar every key it shows, so keys a dialog or editor needs are not shown.
    #[test]
    fn keys_needed_elsewhere_leave_the_menu_bar() {
        let shown = |keys| -> Vec<String> {
            let keymap = keymap::Keymap::default();
            rows().filter(|row| !key(&keymap, keys, row).is_empty()).map(|row| row.1.to_owned()).collect()
        };
        assert_eq!(shown(Keys::None), Vec::<String>::new());
        assert_eq!(shown(Keys::Quit), ["file.quit"]);
        let definition = shown(Keys::Definition);
        assert!(definition.contains(&"file.save".to_owned()) && definition.contains(&"edit.undo".to_owned()), "{definition:?}");
        assert!(!definition.contains(&"file.save_as".to_owned()), "Shift with the Save chord publishes there");
    }

    #[test]
    fn undo_and_redo_reach_the_project_or_the_focused_text_field() {
        let mut h = harness();
        new_project(&mut h);
        focus(&mut h);
        h.state_mut().run("project.rename", &json!({"name": "Renamed"}));
        h.run();
        let name = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().name.clone();
        choose(&mut h, "edit.undo");
        assert_ne!(name(&h), "Renamed");
        choose(&mut h, "edit.redo");
        assert_eq!(name(&h), "Renamed");
        // Without a key of its own, the entry still works.
        h.state_mut().keymap.clear(keymap::EDIT_UNDO).unwrap();
        choose(&mut h, "edit.undo");
        assert_ne!(name(&h), "Renamed");
        choose(&mut h, "edit.redo");

        // A focused field takes its own Undo, whatever the binding is; the project keeps its state.
        choose(&mut h, "view.nets");
        let field = |h: &Harness<'_, PcbApp>| h.get_all_by_role(egui::accesskit::Role::TextInput).next().expect("a text field").value();
        h.get_all_by_role(egui::accesskit::Role::TextInput).next().expect("a text field").focus();
        h.run();
        assert!(h.ctx.egui_wants_keyboard_input());
        let before = field(&h);
        h.event(Event::Text("abc".into()));
        h.run();
        assert_ne!(field(&h), before);
        assert!(enabled(&mut h, Entry::Undo));
        choose(&mut h, "edit.undo");
        assert_eq!(field(&h), before, "the field takes back its text");
        assert_eq!(name(&h), "Renamed");
    }

    /// Physical Control with Command is another chord than Command alone.
    #[test]
    fn a_control_command_binding_is_delivered_with_both() {
        let ctx = Context::default();
        let mut keymap = keymap::Keymap::default();
        for (chord, ctrl) in [("Ctrl+Cmd+J", true), ("Ctrl+J", cfg!(not(target_os = "macos")))] {
            keymap.clear(keymap::EDIT_UNDO).unwrap();
            keymap.bind(keymap::EDIT_UNDO, chord, true).unwrap();
            queue(&ctx, ViewportId::ROOT, keymap::EDIT_UNDO);
            ctx.begin_pass(egui::RawInput::default());
            assert!(deliver(&ctx, &keymap).is_empty());
            let sent = ctx.input(|input| input.events.last().cloned());
            let Some(Event::Key { key, modifiers, .. }) = sent else { panic!("{sent:?}") };
            assert_eq!((keymap::key_name(key, modifiers).as_str(), modifiers.ctrl), (chord, ctrl));
            let mut output = ctx.end_pass();
            output.textures_delta.clear();
        }
    }

    /// In a library editor, Save waits while a text field has the keyboard, and Save, Undo and Redo
    /// also work without a key of their own.
    #[test]
    fn a_library_editor_runs_entries_without_a_key() {
        let mut h = harness();
        h.state_mut().new_library_item(pcbcraft_engine::authoring::Kind::Symbol);
        focus(&mut h);
        let id = h.state().library_editors.active.unwrap();
        assert!(h.state().menu_in_definition());
        assert!(enabled(&mut h, Entry::Save));
        h.get_all_by_role(egui::accesskit::Role::TextInput).next().expect("a text field").focus();
        h.run();
        assert!(!enabled(&mut h, Entry::Save), "the editor would not publish now");
        let focused = h.ctx.memory(|memory| memory.focused()).unwrap();
        h.ctx.memory_mut(|memory| memory.surrender_focus(focused));
        h.run();
        assert!(enabled(&mut h, Entry::Save));

        for action in [keymap::FILE_SAVE, keymap::EDIT_UNDO, keymap::EDIT_REDO] {
            h.state_mut().keymap.clear(action).unwrap();
        }
        let state = |h: &Harness<'_, PcbApp>| crate::window_commands::inspect_editor(h.state())["library_editors"]["documents"][0]["state"].clone();
        let history = |h: &Harness<'_, PcbApp>| {
            let state = state(h);
            (state["can_undo"].as_bool().unwrap(), state["can_redo"].as_bool().unwrap())
        };
        let ctx = h.ctx.clone();
        let edit = json!({"document": id, "expected_revision": 0, "action": {"operation": "delete", "objects": [3]}});
        h.state_mut().run_window_command(&ctx, "app.library_edit", &edit).unwrap();
        h.run();
        assert_eq!(history(&h), (true, false));
        choose(&mut h, "edit.undo");
        assert_eq!(history(&h), (false, true));
        choose(&mut h, "edit.redo");
        assert_eq!(history(&h), (true, false));
        // Undo and Redo chosen before the next frame both run, though only Undo could at its start.
        let revision = state(&h)["revision"].as_u64().unwrap();
        for entry in [Entry::Undo, Entry::Redo] {
            h.state_mut().choose_menu_entry(&ctx, Choice::Entry(entry));
        }
        h.run();
        assert_eq!((history(&h), state(&h)["revision"].as_u64().unwrap()), ((true, false), revision + 2));
        choose(&mut h, "file.save");
        assert!(matches!(h.state().dialog, Dialog::LibraryPublish(_)));
    }

    /// Save is off while a property field holds an edit that was not applied, as the Save button is,
    /// also after the field lost the keyboard.
    #[test]
    fn save_waits_for_a_pending_library_field() {
        let mut h = harness();
        h.set_size(egui::vec2(1200., 800.));
        h.state_mut().new_library_item(pcbcraft_engine::authoring::Kind::Footprint);
        focus(&mut h);
        h.state_mut().keymap.clear(keymap::FILE_SAVE).unwrap();
        click(&mut h, "Pad 1 · 1");
        assert!(enabled(&mut h, Entry::Save));
        h.get_by_label("Width (mm)").click();
        h.run();
        h.get_by_label("Width (mm)").type_text("7");
        h.run();
        let focused = h.ctx.memory(|memory| memory.focused()).unwrap();
        h.ctx.memory_mut(|memory| memory.surrender_focus(focused));
        h.run();
        assert!(!h.state().menu_typing);
        assert!(!enabled(&mut h, Entry::Save));
        assert!(h.get_by_label("Publish Library Item").accesskit_node().is_disabled());
        h.get_by_label("Reset").scroll_to_me();
        h.run();
        click(&mut h, "Reset");
        assert!(enabled(&mut h, Entry::Save));
        choose(&mut h, "file.save");
        assert!(matches!(h.state().dialog, Dialog::LibraryPublish(_)));
    }

    #[test]
    fn a_dialog_turns_the_entries_off_but_not_quit() {
        let mut h = harness();
        new_project(&mut h);
        focus(&mut h);
        assert!(enabled(&mut h, Entry::Save) && enabled(&mut h, Entry::Quit));
        choose(&mut h, "file.preferences");
        assert!(matches!(h.state().dialog, Dialog::Preferences(_)));
        for entry in [Entry::Save, Entry::New, Entry::Undo, Entry::Copy, Entry::Search] {
            assert!(!enabled(&mut h, entry), "{entry:?}");
        }
        assert!(enabled(&mut h, Entry::Quit));
        assert_eq!(keys(&h), Keys::Quit);
        h.state_mut().keymap.start_capture(keymap::FILE_SAVE, 0);
        assert!(!enabled(&mut h, Entry::Quit), "a recorded shortcut may be Command+Q");
        assert_eq!(keys(&h), Keys::None);
        h.state_mut().keymap.stop_capture();
        click(&mut h, "Cancel");
        assert!(enabled(&mut h, Entry::Save));
        assert_eq!(keys(&h), Keys::All);
    }

    /// Quit goes through the save question, unlike the system's default Quit entry.
    #[test]
    fn quit_asks_the_window_to_close() {
        let mut h = harness();
        new_project(&mut h);
        let ctx = h.ctx.clone();
        h.state_mut().choose_menu_entry(&ctx, Choice::Entry(Entry::Quit));
        assert!(h.state().windows.quit_requested);
        h.step();
        assert!(h.output().viewport_output[&ViewportId::ROOT].commands.contains(&ViewportCommand::Close));
    }

    /// A recent project replaces the open one only after the question about unsaved changes.
    #[test]
    fn a_recent_project_asks_about_unsaved_changes_first() {
        let mut h = harness();
        new_project(&mut h);
        focus(&mut h);
        h.state_mut().run("project.rename", &json!({"name": "Unsaved"}));
        h.run();
        let ctx = h.ctx.clone();
        h.state_mut().choose_menu_entry(&ctx, Choice::Recent("/work/other.pc".into()));
        assert!(matches!(h.state().dialog, Dialog::SaveChanges(unsaved::Then::OpenRecent(_))));
    }

    #[test]
    fn view_entries_switch_the_workspace_and_panels() {
        let mut h = harness();
        new_project(&mut h);
        focus(&mut h);
        for (entry, id, _, _) in VIEW[1] {
            let Entry::Panel(panel, _) = *entry else { continue };
            let before = h.state().panel_open(panel);
            choose(&mut h, id);
            assert_eq!(h.state().message, None, "{id}");
            assert_ne!(h.state().panel_open(panel), before, "{id}");
            choose(&mut h, id);
            assert_eq!(h.state().panel_open(panel), before, "{id}");
        }
        choose(&mut h, "view.board");
        assert_eq!(h.state().message, None);
        assert_eq!(h.state().views.active.workspace, crate::Workspace::Board);
        choose(&mut h, "view.schematic");
        assert_eq!(h.state().views.active.workspace, crate::Workspace::Schematic);
        choose(&mut h, "window.new");
        assert_eq!(h.state().views.detached_hosts().len(), 1);
    }
}
