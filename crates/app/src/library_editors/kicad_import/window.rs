//! The **Import from KiCad…** window over [`State`]: Parts Library › Share › Import.

use super::{Found, Preview, Show, State, Status, Target, is_symbol_library};
use crate::{Dialog, PcbApp};
use egui::{Context, Key, Modifiers, Ui};
use pcbcraft_chrome::{MenuItem, Tokens, controls, properties, symbol_import as chrome};
use pcbcraft_engine::library::sources;
use std::path::PathBuf;

/// The prefix of the window's live targets, and the scope of its Import and Cancel buttons.
pub(crate) const SCOPE: &str = "kicad_symbol_import";
/// The window's title.
pub(crate) const TITLE: &str = "Import from KiCad";

/// What the window's controls asked for in one frame, applied after it is drawn.
#[derive(Default)]
struct Asked {
    /// Pick a library file (`false`) or folder (`true`).
    pick: Option<bool>,
    new_library: bool,
    reveal: bool,
    /// Open the folder's current library.
    open_listed: bool,
}

impl PcbApp {
    /// Open the **Import from KiCad…** window, empty or reading the library or folder at `path`
    /// (`app.library_open_kicad_import`). Refuses while another dialog is open.
    pub(crate) fn open_kicad_import(&mut self, ctx: &Context, path: Option<PathBuf>) -> Result<(), String> {
        if !matches!(self.dialog, Dialog::None) || self.library_editors.publisher.kicad_window.is_some() {
            return Err("Close the open dialog first.".into());
        }
        if path.as_ref().is_some_and(|path| !is_symbol_library(path) && !path.is_dir()) {
            return Err("Choose a .kicad_sym file, a .kicad_symdir folder or a folder with such libraries.".into());
        }
        let mut state = Box::new(State::new(self.preferred_library_source().unwrap_or_default()));
        if let Some(path) = path {
            state.open(ctx, path)?;
        }
        self.dialog = Dialog::KicadSymbolImport(state);
        ctx.request_repaint();
        Ok(())
    }

    /// Show the window again once its **New library…** form or folder picker is done, however
    /// that ended. It waits for any other dialog.
    pub(crate) fn resume_kicad_window(&mut self) {
        if matches!(self.dialog, Dialog::None)
            && !self.library_editors.publisher.busy()
            && let Some(state) = self.library_editors.publisher.kicad_window.take()
        {
            self.dialog = Dialog::KicadSymbolImport(state);
        }
    }

    /// The destination the window imports into: the one chosen in it while that is writable,
    /// otherwise the last import's or the first there is.
    fn kicad_target(&self, state: &mut State, writable: &[(String, String)]) -> Option<Target> {
        let known = |source: &str| writable.iter().any(|(id, _)| id == source);
        if !known(&state.into) {
            let last = self.library_editors.publisher.kicad_into.clone().filter(|source| known(source));
            state.into = last.or_else(|| writable.first().map(|(id, _)| id.clone())).unwrap_or_default();
        }
        let (library, path) = self.registered_library(&state.into).ok()?;
        let generation = self.session.libraries().source_generation(&state.into);
        Some(Target { source: state.into.clone(), path, library, generation })
    }

    /// Draw the window for one frame and apply what was asked in it.
    pub(crate) fn kicad_symbol_import_dialog(&mut self, ctx: &Context, mut state: Box<State>) {
        let writable = self.writable_libraries();
        let target = self.kicad_target(&mut state, &writable);
        let libraries = self.session.libraries();
        state.target(target, |target| super::remembered(libraries, target));
        self.take_kicad_result(&mut state);
        state.update(ctx);
        let importing = state.importing.is_some();
        // A running import keeps the symbol it is writing for recovery; that isn't a problem yet.
        let unconfirmed = !importing && self.library_editors.publisher.recovery.is_some();
        let progress = state.importing.as_ref().map(|import| import.progress(self.library_editors.publisher.kicad_progress));
        let count = state.importable().len();
        // Symbols out of sight aren't imported.
        let count = if state.browsing { 0 } else { count };
        let primary = match (importing, unconfirmed, count) {
            (true, ..) => "Importing…".to_owned(),
            (_, true, _) => "Verify".to_owned(),
            (.., 0) => "Import".to_owned(),
            (.., 1) => "Import 1 symbol".to_owned(),
            (.., count) => format!("Import {count} symbols"),
        };
        let dismiss = if state.selected.is_empty() || importing { "Close" } else { "Cancel" };
        let t = Tokens::get();
        let size =
            pcbcraft_chrome::shell::DialogSize { default: egui::vec2(1000., t.control_height * 21.), min: egui::vec2(480., t.control_height * 13.) };
        let license = libraries
            .inspect()
            .as_array()
            .into_iter()
            .flatten()
            .find(|entry| entry["source"] == state.into.as_str())
            .map(|entry| entry["license"].as_str().unwrap_or_default().to_owned());
        let existing = state
            .preview
            .as_ref()
            .and_then(|preview| preview.converted.as_ref().ok())
            .zip(state.destination.as_ref())
            .and_then(|(converted, destination)| libraries.latest_symbol(&destination.target.library, &converted.id));
        let mut asked = Asked::default();
        let action = pcbcraft_chrome::catalog::settings_form_resizable(
            ctx,
            SCOPE,
            TITLE,
            size,
            (&primary, dismiss),
            // A library still being opened would replace the window's state, and with it the import's.
            !importing && state.opening.is_none() && (unconfirmed || count > 0),
            |ui| {
                egui::Frame::new().inner_margin(t.space_16).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(t.space_8, t.space_8);
                    header(ui, &mut state, &mut asked);
                    ui.add_enabled_ui(!importing, |ui| {
                        if state.browsing {
                            let height = (ui.available_height() - 2. * (t.control_height + t.space_8)).max(t.control_height * 4.);
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());
                            let mut pane = ui.new_child(egui::UiBuilder::new().id_salt("kicad_libraries").max_rect(rect));
                            libraries_pane(&mut pane, &mut state, &mut asked);
                            return destination(ui, &mut state, &writable, license.as_deref(), &mut asked);
                        }
                        filter(ui, &mut state);
                        keys(ui, &mut state);
                        state.list();
                        // Two rows of fixed height stay below the table: destination and summary.
                        let below = 2. * (t.control_height + t.space_8);
                        let height = (ui.available_height() - below).max(t.control_height * 4.);
                        let mut compact = state.compact;
                        chrome::body(ui, SCOPE, height, &mut compact, |ui, preview| {
                            if preview {
                                preview_pane(ui, &mut state, existing.as_deref());
                            } else {
                                symbols_pane(ui, &mut state);
                            }
                        });
                        state.compact = compact;
                        destination(ui, &mut state, &writable, license.as_deref(), &mut asked);
                    });
                    footer_line(ui, &state, unconfirmed, progress.as_deref(), &mut asked);
                });
            },
        );
        if asked.reveal
            && let Some((source, id)) = state.saved.take()
        {
            return self.show_imported_symbol(ctx, source, &id);
        }
        if action.close {
            return;
        }
        if asked.new_library {
            self.library_editors.publisher.kicad_window = Some(state);
            self.dialog = Dialog::NewLibrary(Default::default());
            return;
        }
        if let Some(folder) = asked.pick
            && let Err(error) = state.pick(ctx, folder)
        {
            state.error = Some(error);
        }
        if asked.open_listed
            && let Some(path) = state.folder.as_ref().and_then(|folder| folder.library())
            && let Err(error) = state.open(ctx, path)
        {
            state.error = Some(error);
        }
        if action.primary
            && let Err(error) = self.start_window_import(ctx, &mut state, unconfirmed)
        {
            state.error = Some(error);
        }
        self.dialog = Dialog::KicadSymbolImport(state);
    }

    /// Import what the window's last check found to be new, or verify the symbol an earlier
    /// import left unconfirmed. The publication worker gets the library the window shows.
    fn start_window_import(&mut self, ctx: &Context, state: &mut State, unconfirmed: bool) -> Result<(), String> {
        let verifying = unconfirmed && self.verify_kicad_symbols(ctx)?;
        let mut count = 1;
        if !verifying {
            let choices = state.importable();
            count = choices.len();
            let Some(opened) = state.opened.clone().filter(|_| !choices.is_empty()) else { return Ok(()) };
            self.start_kicad_import(ctx, state.into.clone(), choices, false, move || Ok(opened))?;
            self.library_editors.publisher.kicad_into = Some(state.into.clone());
        }
        state.error = None;
        state.notice = None;
        state.forget_failures();
        state.importing = Some(super::Import { job: self.library_editors.publisher.kicad_job, source: state.into.clone(), count, verifying });
        Ok(())
    }

    /// Take the outcome of the import this window started, once its worker is done: the summary
    /// where there is one, otherwise the notice that says what went wrong or was verified.
    pub(super) fn take_kicad_result(&self, state: &mut State) {
        let publisher = &self.library_editors.publisher;
        if publisher.busy() {
            return;
        }
        let Some(import) = state.importing.take() else { return };
        if import.job != publisher.kicad_job {
            return;
        }
        match publisher.kicad_import.as_ref().and_then(|summary| summary["symbols"].as_array()) {
            Some(symbols) => {
                state.finish_import(import.source, symbols);
                if let Some(warning) = &publisher.kicad_refresh_error {
                    // The Parts Library doesn't have the symbols yet, so there is nothing to show in it.
                    state.saved = None;
                    state.error = Some(warning.clone());
                }
            }
            None if import.verifying => state.notice = self.library_editors.notice.clone(),
            None => state.error = self.library_editors.notice.clone(),
        }
        // The summary counts what was written; only a problem beyond it needs its own words.
        if publisher.recovery.is_some() {
            state.error = self.library_editors.notice.clone();
        }
    }

    /// Show the imported symbol `id` of `source` in the Parts Library.
    fn show_imported_symbol(&mut self, ctx: &Context, source: String, id: &str) {
        let libraries = self.session.libraries();
        let key = libraries
            .source_items(&source)
            .iter()
            .filter(|item| item.key.kind == sources::Kind::Symbol && item.key.id == id)
            .max_by_key(|item| item.key.revision)
            .map(|item| item.key.clone());
        self.open_library_workspace(ctx);
        self.select_library_item(source, key);
    }
}

impl State {
    /// Import into `source` from now on; a library made with **New library…** comes back so.
    pub(crate) fn import_into(&mut self, source: String) {
        self.into = source;
    }

    /// Ask for a library file or a folder and read it, all on a worker. Cancelling keeps what is open.
    fn pick(&mut self, ctx: &Context, folder: bool) -> Result<(), String> {
        let picker = crate::native_picker::NativePicker::start(ctx);
        let listed = self.folder.as_ref().map(|folder| folder.path.clone());
        let start = listed.or_else(|| self.opened.as_ref().and_then(|opened| opened.path.parent().map(PathBuf::from)));
        self.start_opening(ctx, move || {
            let mut dialog = rfd::FileDialog::new();
            if let Some(start) = start {
                dialog = dialog.set_directory(start);
            }
            let path = if folder {
                dialog.set_title("Open a folder with KiCad symbol libraries").pick_folder()
            } else {
                dialog.set_title("Open a KiCad symbol library").add_filter("KiCad symbol library", &["kicad_sym"]).pick_file()
            };
            drop(picker);
            let Some(path) = path else { return Ok(None) };
            if !folder && !is_symbol_library(&path) {
                return Err("Choose a .kicad_sym file.".into());
            }
            Found::read(&path).map(Some)
        })
    }
}

/// What is open, the menu that opens something else, and for a library from a listed folder the
/// choice between its symbols and the folder's libraries.
fn header(ui: &mut Ui, state: &mut State, asked: &mut Asked) {
    ui.horizontal(|ui| {
        let idle = state.opening.is_none() && state.importing.is_none();
        pcbcraft_chrome::menu::named_button(ui, idle, "Choose…", &format!("{SCOPE}:source"), |ui| {
            for (folder, label, key) in [(false, "Library file (.kicad_sym)…", "file"), (true, "Folder of libraries…", "folder")] {
                if MenuItem::new(label).named(&format!("{SCOPE}:source:{key}")).show(ui) {
                    asked.pick = Some(folder);
                }
            }
        });
        if state.opening.is_some() {
            ui.label("Reading…");
            return;
        }
        if let Some(folder) = &state.folder {
            if state.opened.is_some() {
                let options = [(true, "libraries", "Libraries"), (false, "symbols", "Symbols")];
                ui.add_enabled_ui(idle, |ui| properties::named_tabs(ui, &mut state.browsing, &options, &format!("{SCOPE}:view")));
            }
            if state.browsing {
                let name = folder.path.file_name().unwrap_or_default().to_string_lossy();
                let text = format!("{name} · {} {}", folder.len(), if folder.len() == 1 { "library" } else { "libraries" });
                let hover = folder.path.display().to_string();
                ui.add(egui::Label::new(text).truncate().show_tooltip_when_elided(false)).on_hover_text(hover);
                return;
            }
        }
        let Some(opened) = &state.opened else {
            ui.label("Choose a KiCad symbol library, or a folder of them");
            return;
        };
        let symbols = opened.library.symbols().len();
        let refused = (0..symbols).filter(|&position| opened.problem(position).is_some()).count();
        let mut text = format!("{} · {symbols} {}", opened.file_name, if symbols == 1 { "symbol" } else { "symbols" });
        if refused > 0 {
            text.push_str(&format!(" · {refused} can't be read"));
        }
        let problems = opened.library.problems();
        if !problems.is_empty() {
            text.push_str(" · incomplete");
        }
        let hover = std::iter::once(opened.path.display().to_string()).chain(problems).collect::<Vec<_>>().join("\n");
        ui.add(egui::Label::new(text).truncate().show_tooltip_when_elided(false)).on_hover_text(hover);
    });
}

/// The listed folder's libraries with their search field. A click opens one, as Enter does the
/// current row, which Up and Down move also while searching.
fn libraries_pane(ui: &mut Ui, state: &mut State, asked: &mut Asked) {
    let Some(folder) = &mut state.folder else { return };
    ui.add_enabled_ui(state.opening.is_none(), |ui| {
        if ui.is_enabled() && !egui::Popup::is_any_open(ui.ctx()) {
            for (key, forward) in [(Key::ArrowDown, true), (Key::ArrowUp, false)] {
                if ui.input_mut(|input| input.consume_key(Modifiers::NONE, key)) {
                    folder.step(forward);
                }
            }
        }
        let id = egui::Id::unique("kicad_symbol_import_library_search");
        // Enter in another control, such as Choose…, is that control's.
        if ui.is_enabled()
            && ui.memory(|memory| memory.focused()).is_none_or(|focused| focused == id)
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter))
        {
            asked.open_listed = true;
        }
        let response = controls::search(ui, id, &mut folder.query, "Library name", "Search KiCad libraries");
        pcbcraft_chrome::automation::publish(ui, &response, format!("{SCOPE}:library_search"));
        if std::mem::take(&mut state.focus) {
            response.request_focus();
        }
        folder.list();
        let listed = folder.listed();
        ui.label(format!("{listed} {} · click one to open it", if listed == 1 { "library" } else { "libraries" }));
        let reveal = folder.take_reveal();
        if let Some(index) = chrome::libraries(ui, SCOPE, listed, reveal, "No matching libraries", |index| folder.row(index)) {
            folder.pick(index);
            asked.open_listed = true;
        }
    });
}

/// The search field and which symbols the table lists.
fn filter(ui: &mut Ui, state: &mut State) {
    ui.add_enabled_ui(state.opened.is_some(), |ui| {
        let choice = |ui: &mut Ui, show: &mut Show| {
            let options = [(Show::All, "all", "All"), (Show::Selected, "selected", "Selected"), (Show::Refused, "refused", "Can't import")];
            properties::named_tabs(ui, show, &options, &format!("{SCOPE}:show"));
        };
        let search = |ui: &mut Ui, state: &mut State| {
            let id = egui::Id::unique("kicad_symbol_import_search");
            let response = controls::search(ui, id, &mut state.query, "Name, description, keywords or footprint", "Search KiCad symbols");
            pcbcraft_chrome::automation::publish(ui, &response, format!("{SCOPE}:search"));
            if std::mem::take(&mut state.focus) {
                response.request_focus();
            }
        };
        let t = Tokens::get();
        let width = ui.available_width();
        if width < 600. {
            search(ui, state);
            choice(ui, &mut state.show);
        } else {
            ui.horizontal(|ui| {
                ui.allocate_ui(egui::vec2(width * 0.62, t.control_height), |ui| search(ui, state));
                choice(ui, &mut state.show);
            });
        }
    });
}

/// Up and Down move the preview also while searching. Space and Ctrl+A act on the table only
/// while no control has the keyboard.
fn keys(ui: &mut Ui, state: &mut State) {
    if state.opened.is_none() || egui::Popup::is_any_open(ui.ctx()) || !ui.is_enabled() {
        return;
    }
    for (key, forward) in [(Key::ArrowDown, true), (Key::ArrowUp, false)] {
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, key)) {
            state.step(forward);
        }
    }
    if ui.memory(|memory| memory.focused()).is_some() {
        return;
    }
    if ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::A)) {
        state.error = state.choose_listed().err();
    }
    if let Some(current) = state.current
        && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Space))
    {
        state.error = state.choose(current, !state.selected.contains(&current)).err();
    }
}

/// The symbol table, with the choices for everything it lists above it.
fn symbols_pane(ui: &mut Ui, state: &mut State) {
    let opened = state.opened.clone();
    ui.horizontal(|ui| {
        let listed = state.rows.len();
        ui.label(format!("{listed} {}", if listed == 1 { "symbol" } else { "symbols" }));
        if controls::named_button(ui, listed > 0, "Select all", format!("{SCOPE}:select_all")).clicked() {
            state.error = state.choose_listed().err();
        }
        if controls::named_button(ui, !state.selected.is_empty(), "Select none", format!("{SCOPE}:select_none")).clicked() {
            state.choose_none();
        }
    });
    let reveal = std::mem::take(&mut state.reveal).then(|| state.rows.iter().position(|row| Some(*row) == state.current)).flatten();
    let symbols = opened.as_ref().map(|opened| opened.library.symbols()).unwrap_or_default();
    let empty = match (&opened, state.show) {
        (None, _) => "No library open",
        (Some(_), Show::Selected) if state.selected.is_empty() => "No symbols selected",
        _ => "No matching symbols",
    };
    let action = chrome::table(ui, SCOPE, state.rows.len(), reveal, empty, |index| {
        let position = state.rows[index];
        let symbol = &symbols[position];
        let status = state.status(position);
        chrome::Row {
            name: &symbol.name,
            description: symbol.description.as_deref().unwrap_or_default(),
            status: status.as_ref().map(Status::label).unwrap_or_default(),
            detail: status.as_ref().map(Status::sentence).unwrap_or_default(),
            chosen: state.choosable(position).then(|| state.selected.contains(&position)),
            current: state.current == Some(position),
        }
    });
    match action {
        Some(chrome::RowAction::Show(index)) => state.current = state.rows.get(index).copied(),
        Some(chrome::RowAction::Choose(index, chosen)) => {
            if let Some(&position) = state.rows.get(index) {
                state.current = Some(position);
                state.error = state.choose(position, chosen).err();
            }
        }
        None => {}
    }
}

/// The current symbol as an import would convert it, or the library's own in its place, with
/// what KiCad says about it and the choice to import it as a copy.
fn preview_pane(ui: &mut Ui, state: &mut State, existing: Option<&pcbcraft_engine::schematic::SymbolDefinition>) {
    let (Some(opened), Some(mut preview)) = (state.opened.clone(), state.preview.take()) else {
        ui.label(if state.current.is_some() { "Reading the symbol…" } else { "No symbol selected" });
        return;
    };
    let position = preview.position;
    let status = state.status(position);
    let symbol = &opened.library.symbols()[position];
    properties::section(ui, &symbol.name);
    if let Some(status) = &status {
        let text = egui::RichText::new(status.sentence());
        let bad = matches!(status, Status::Refused(_) | Status::NotWritten(_) | Status::Unconfirmed(_));
        ui.add(egui::Label::new(if bad { text.color(Tokens::get().error) } else { text }).wrap());
    }
    copy_choice(ui, state, position, status.as_ref());
    draw_symbol(ui, &mut preview, existing.filter(|_| matches!(state.known.get(&position), Some(Status::Differs))));
    let detail = |ui: &mut Ui, label: &str, value: &str| {
        if !value.is_empty() {
            properties::field(ui, label, |ui| {
                ui.add(egui::Label::new(value).truncate().show_tooltip_when_elided(false)).on_hover_text(value);
            });
        }
    };
    if let Ok(converted) = &preview.converted {
        detail(ui, "Native ID", &converted.id);
        detail(ui, "Pins", &converted.definition.units().iter().map(|unit| unit.pins().len()).sum::<usize>().to_string());
    }
    detail(ui, "Description", symbol.description.as_deref().unwrap_or_default());
    detail(ui, "Keywords", symbol.keywords.as_deref().unwrap_or_default());
    if let Ok(converted) = &preview.converted {
        let datasheet = converted.definition.defaults.as_ref().and_then(|defaults| defaults.metadata.fields.get("datasheet"));
        detail(ui, "Datasheet", datasheet.map(|field| field.value.as_str()).unwrap_or_default());
    }
    if let Some(footprint) = symbol.footprint.as_deref().filter(|footprint| !footprint.is_empty()) {
        properties::field(ui, "KiCad footprint", |ui| {
            ui.add(egui::Label::new(footprint).truncate().show_tooltip_when_elided(false))
                .on_hover_text(format!("{footprint}\nFor information: the footprint isn't imported with the symbol"));
        });
    }
    detail(ui, "Extends", &opened.extends(position).join(" › "));
    if let Ok(converted) = &preview.converted {
        let notes: Vec<_> =
            converted.report.notes().map(|(what, count)| if count > 1 { format!("{what} ({count}×)") } else { what.to_owned() }).collect();
        if !notes.is_empty() {
            properties::section(ui, "Left out");
            for note in notes {
                ui.add(egui::Label::new(note).wrap());
            }
        }
    }
    state.preview = Some(preview);
}

/// The drawing, with a choice of its units and, for a symbol that differs from the library's
/// (`existing`), of which one to look at.
fn draw_symbol(ui: &mut Ui, preview: &mut Preview, existing: Option<&pcbcraft_engine::schematic::SymbolDefinition>) {
    if existing.is_some() {
        let before = preview.in_library;
        let options = [(false, "kicad", "KiCad"), (true, "in_library", "In library")];
        properties::named_tabs(ui, &mut preview.in_library, &options, &format!("{SCOPE}:compare"));
        if before != preview.in_library {
            preview.unit = 0;
        }
    } else {
        preview.in_library = false;
    }
    let own = preview.converted.as_ref().ok().map(|converted| &converted.definition);
    let Some(definition) = existing.filter(|_| preview.in_library).or(own) else { return };
    let units = definition.units().len();
    if units < 2 {
        crate::library_preview::workspace_symbol(ui, definition, &mut preview.camera);
        return;
    }
    let keys: Vec<(String, String)> = (0..units).map(|unit| (unit.to_string(), format!("{} of {units}", unit + 1))).collect();
    let options: Vec<(&str, String)> = keys.iter().map(|(key, name)| (key.as_str(), name.clone())).collect();
    let mut unit = preview.unit.min(units - 1).to_string();
    properties::named_choice(ui, "Unit", ui.scope_id().with("kicad_symbol_unit"), &mut unit, &options, &format!("{SCOPE}:unit"));
    preview.unit = unit.parse().unwrap_or(0);
    crate::library_preview::symbol_unit(ui, definition, preview.unit, &mut preview.camera);
}

/// Importing under another ID, offered for a symbol whose ID the library uses for a different
/// one. The status above says when the typed ID can't be used.
fn copy_choice(ui: &mut Ui, state: &mut State, position: usize, status: Option<&Status>) {
    let copied = state.copies.contains_key(&position);
    if !copied && status != Some(&Status::Differs) {
        return;
    }
    let mut copy = copied;
    if controls::named_checkbox(ui, &mut copy, "Import as a copy", format!("{SCOPE}:copy")).changed() {
        let id = copy.then(|| state.suggested_copy(position));
        state.error = state.copy_as(position, id).err();
    }
    if let Some(id) = state.copies.get(&position) {
        let mut id = id.clone();
        if properties::named_text(ui, "Copy's ID", &mut id, format!("{SCOPE}:copy_id")).changed() {
            state.error = state.copy_as(position, Some(id.trim().to_owned())).err();
        }
    }
}

/// The library to import into, with its license, which every imported symbol takes.
fn destination(ui: &mut Ui, state: &mut State, writable: &[(String, String)], license: Option<&str>, asked: &mut Asked) {
    let choices: Vec<_> = writable.iter().map(|(id, name)| (id.as_str(), name.clone())).collect();
    ui.horizontal(|ui| {
        let width = (ui.available_width() * 0.5).max(260.).min(ui.available_width());
        ui.allocate_ui(egui::vec2(width, Tokens::get().control_height), |ui| {
            let id = egui::Id::unique("kicad_symbol_import_into");
            asked.new_library = properties::choice_with_action(ui, "Into", id, &mut state.into, &choices, "New library…", &format!("{SCOPE}:into"));
        });
        if let Some(license) = license.filter(|license| !license.is_empty()) {
            let hover = "Imported symbols take this library's license. Choose a library whose license fits the KiCad library's.";
            ui.add(egui::Label::new(format!("License: {license}")).truncate().show_tooltip_when_elided(false)).on_hover_text(hover);
        }
    });
}

/// One line on what the import would do, does (`progress`) or did; an error takes its place.
fn footer_line(ui: &mut Ui, state: &State, unconfirmed: bool, progress: Option<&str>, asked: &mut Asked) {
    let t = Tokens::get();
    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), t.control_height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        if state.saved.is_some()
            && controls::named_button(ui, state.importing.is_none(), "Show in Parts Library", format!("{SCOPE}:reveal")).clicked()
        {
            asked.reveal = true;
        }
        // Said of a selection that is checked and in sight.
        let overflow = state.overflow.as_ref().filter(|_| !unconfirmed && progress.is_none() && !state.browsing && state.checked());
        let (text, error) = match (state.error.as_ref().or(state.check_error.as_ref()).or(overflow), unconfirmed) {
            (Some(error), _) => (error.clone(), true),
            (None, true) => ("An earlier library change isn't confirmed. Verify it before importing.".into(), true),
            (None, false) if let Some(progress) = progress => (progress.to_owned(), false),
            (None, false) if state.browsing => (String::new(), false),
            (None, false) => (state.notice.clone().unwrap_or_else(|| state.summary()), false),
        };
        let shown = egui::RichText::new(&text);
        ui.add(egui::Label::new(if error { shown.color(t.error) } else { shown }).truncate().show_tooltip_when_elided(false)).on_hover_text(text);
    });
}
