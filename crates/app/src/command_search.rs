//! Command search: one box that finds every command the live MCP connection offers using the
//! shared ranked keyword and EDA-synonym search core, moves through the matches with the arrow
//! keys and runs the highlighted one with Enter. Search shares the live command list and refusals.
//! Board ZIPs use the interactive archive capture so the save gets the reviewed bytes, and the
//! test-point plot is saved straight from the session, without the live reply size limit.

use crate::board_outputs::{Kind, Source};
use egui::{Context, Key, Modifiers};
use pcbcraft_chrome::{controls, shell};
use pcbcraft_engine::command_search::{SearchableCommand, search_commands};
use pcbcraft_engine::{
    EXPORT_ASSEMBLY, EXPORT_FABRICATION,
    board::{assembly, fabrication},
};
use pcbcraft_mcp::live::{Editor as _, call_editor};
use serde_json::{Value, json};

use crate::{Dialog, PcbApp, editor_view::ViewId, live_editor::LiveEditor};

/// The most the result list takes before it scrolls: eight rows, as the toolkit draws them.
const ROWS_HEIGHT: f32 = 8.0 * 38.0;

/// A command as the box lists it, read from its `engine.commands` descriptor.
#[derive(Clone, Debug)]
struct Entry {
    id: String,
    title: String,
    summary: String,
    /// Required values the window does not fill in, typed as JSON after the id.
    needs: Vec<String>,
    /// An engine command that checks the project revision gets the current one.
    revision: bool,
    /// A window command that addresses a view gets the focused one.
    view: bool,
}

impl Entry {
    /// Read a descriptor; one without an id is left out. A missing title shows the id. A missing
    /// or non-string summary gives empty summary search text, so the command stays searchable by
    /// its id and title only.
    fn from_descriptor(descriptor: &Value) -> Option<Self> {
        let id = descriptor["id"].as_str()?.to_owned();
        let title = descriptor["title"].as_str().unwrap_or(&id).to_owned();
        let summary = descriptor["summary"].as_str().unwrap_or_default().to_owned();
        let declares = |name: &str| descriptor["params"]["properties"].get(name).is_some();
        let engine = pcbcraft_engine::command(&id).is_some();
        let revision = engine && declares("expected_revision");
        let view = !engine && descriptor["scope"] == "window" && declares("view");
        let needs = descriptor["params"]["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|name| !(revision && *name == "expected_revision") && !(view && *name == "view"))
            .map(str::to_owned)
            .collect();
        Some(Self { id, title, summary, needs, revision, view })
    }

    /// Borrow the command fields consumed by the shared engine search core.
    fn as_searchable(&self) -> SearchableCommand<'_> {
        SearchableCommand { id: &self.id, title: &self.title, summary: &self.summary }
    }
}

/// The open box: what is typed, the highlighted match and the commands it searches.
#[derive(Debug, Default)]
pub(super) struct Search {
    query: String,
    /// The highlighted match, as a position in [`Search::matches`].
    index: usize,
    /// Ask the field for keyboard focus on the next frame, which also puts the caret at the end.
    focus: bool,
    /// Why the last Enter did not run a command.
    error: Option<String>,
    entries: Vec<Entry>,
    /// The box has been drawn; a click outside it closes it from then on.
    shown: bool,
    /// The editor that opened the box. Its window draws the box, and commands run from it fill
    /// in that editor's view and sheet; a closed editor leaves both to the main window.
    pub(super) view: Option<ViewId>,
    pub(super) block_generation: Option<u64>,
    pub(super) keep_after_block: bool,
}

/// A line typed as `id {values}`: the id and the text from the first brace on, or `None` for a
/// plain search.
fn typed(query: &str) -> Option<(&str, &str)> {
    let (id, values) = query.trim().split_at_checked(query.trim().find('{')?)?;
    Some((id.trim(), values))
}

impl Search {
    /// Keep the original command editable when preparation or save dispatch fails.
    pub(super) fn block_error(&mut self, reason: String) {
        self.error = Some(reason);
        self.focus = true;
    }

    /// The positions in `entries` of the commands the query finds, best first. A typed `id {json}`
    /// line finds the command with exactly its id; plain queries delegate to the shared engine
    /// ranked keyword and EDA-synonym search core so desktop search matches MCP `list_commands`.
    fn matches(&self) -> Vec<usize> {
        if let Some((id, _)) = typed(&self.query) {
            return self.entries.iter().position(|entry| entry.id == id).into_iter().collect();
        }
        let searchable: Vec<SearchableCommand<'_>> = self.entries.iter().map(Entry::as_searchable).collect();
        search_commands(&searchable, &self.query).into_iter().map(|hit| hit.index).collect()
    }

    /// The command at match position `row`, if there is one.
    fn entry(&self, row: usize) -> Option<&Entry> {
        self.matches().get(row).and_then(|&position| self.entries.get(position))
    }

    /// The ids of every command the box searches, in catalog order.
    #[cfg(test)]
    pub(super) fn ids(&self) -> Vec<&str> {
        self.entries.iter().map(|entry| entry.id.as_str()).collect()
    }

    /// The ids of the current ranked matches, best first.
    #[cfg(test)]
    pub(super) fn matched_ids(&self) -> Vec<&str> {
        self.matches().into_iter().filter_map(|position| self.entries.get(position)).map(|entry| entry.id.as_str()).collect()
    }

    /// The text in the field.
    #[cfg(test)]
    pub(super) fn query(&self) -> &str {
        &self.query
    }

    /// Replace the text in the field, as typing does.
    #[cfg(test)]
    pub(super) fn set_query(&mut self, query: String) {
        self.query = query;
    }

    /// The refusal or failure shown under the list.
    #[cfg(test)]
    pub(super) fn error(&mut self) -> &mut Option<String> {
        &mut self.error
    }

    /// The title of the highlighted match, the one Enter acts on.
    #[cfg(test)]
    pub(super) fn highlighted(&self) -> Option<&str> {
        self.entry(self.index).map(|entry| entry.title.as_str())
    }
}

/// Show the values hint or the reason a command did not run in a slot two text lines high that
/// is reserved even when empty, so the box never moves or resizes as the note comes and goes.
/// Text longer than the slot is clipped; hovering it shows the whole `full` text.
fn note_line(ui: &mut egui::Ui, note: Option<(egui::RichText, String)>) {
    let height = 2.0 * ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y;
    let (slot, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());
    let Some((text, full)) = note else { return };
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(slot).layout(egui::Layout::top_down(egui::Align::Min)));
    child.set_clip_rect(child.clip_rect().intersect(slot));
    child.add(egui::Label::new(text).wrap()).on_hover_text(full);
}

impl PcbApp {
    /// Open command search over every command the live connection lists now, with the field
    /// focused and the first match highlighted.
    pub(super) fn open_command_search(&mut self, ctx: &Context) {
        for view in self.views.all_mut() {
            view.nav_toggle.clear();
        }
        match call_editor(&mut LiveEditor { app: self, ctx }, &json!({"method": "engine.commands"})) {
            Ok(listed) => {
                let entries = listed.as_array().into_iter().flatten().filter_map(Entry::from_descriptor).collect();
                self.dialog =
                    Dialog::CommandSearch(Box::new(Search { focus: true, entries, view: Some(self.views.active.id()), ..Search::default() }));
            }
            Err(failure) => self.message = Some(failure.message().to_owned()),
        }
    }

    /// Draw command search, expanded in place from the ribbon's Search commands control with the
    /// matches directly below the field. Up and Down move the highlight; Enter or a click acts on
    /// the highlighted command (see [`Self::pick_command`]), and Shift+Enter keeps the box open
    /// after a run; Tab fills in the highlighted command's id. Escape or a click outside closes
    /// the box without running anything, even when Enter arrives in the same frame.
    pub(super) fn command_search_dialog(&mut self, ctx: &Context, mut search: Box<Search>) {
        // The keys are taken before the field sees them. Enter is only read: the field gives
        // up focus on it, so asking for focus again puts the caret at the end of new text.
        let (up, down, tab, escape) = ctx.input_mut(|input| {
            (
                input.consume_key(Modifiers::NONE, Key::ArrowUp),
                input.consume_key(Modifiers::NONE, Key::ArrowDown),
                input.consume_key(Modifiers::NONE, Key::Tab),
                input.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if let Some(generation) = search.block_generation {
            if self.reusable_block_files.search_generation() != Some(generation) {
                return;
            }
            let mut status = "Preparing reusable block… Press Escape to cancel.".to_owned();
            let outside = controls::command_search_popup(ctx, &mut status, false, false, false, |_, _| {});
            if escape || outside {
                self.reusable_block_files.cancel_job();
            } else {
                self.dialog = Dialog::CommandSearch(search);
            }
            return;
        }
        let (enter, keep_open) =
            ctx.input(|input| (input.key_pressed(Key::Enter), input.modifiers.matches_exact(Modifiers::SHIFT) && input.key_pressed(Key::Enter)));
        let opened = !std::mem::replace(&mut search.shown, true);
        let mut clicked = None;
        let focus = std::mem::take(&mut search.focus);
        let before = search.query.clone();
        let command_line = typed(&search.query).is_some();
        let (mut query, invalid) = (std::mem::take(&mut search.query), search.error.is_some());
        let outside = controls::command_search_popup(ctx, &mut query, invalid, focus, command_line, |ui, query| {
            search.query = query.to_owned();
            let query_changed = search.query != before;
            if query_changed {
                search.index = 0;
                search.error = None;
            }
            let matches = search.matches();
            let last = matches.len().saturating_sub(1);
            search.index = if down {
                (search.index + 1).min(last)
            } else if up {
                search.index.saturating_sub(1)
            } else {
                search.index.min(last)
            };
            let highlight = if typed(&search.query).is_some() { "" } else { search.query.as_str() };
            controls::command_search_heading(ui, matches.len());
            // A fixed height keeps the box still while typing narrows the list.
            let rows = (ctx.content_rect().height() * 0.5).min(ROWS_HEIGHT);
            egui::ScrollArea::vertical().max_height(rows).min_scrolled_height(rows).auto_shrink([false, false]).show(ui, |ui| {
                for (row, entry) in matches.iter().filter_map(|&position| search.entries.get(position)).enumerate() {
                    let response = controls::command_search_row(ui, highlight, &entry.title, &entry.id, row == search.index, !entry.needs.is_empty());
                    // A new query moves the highlight to the first match, which may sit above a scrolled list.
                    if row == search.index && (up || down || query_changed) {
                        response.scroll_to_me(None);
                    }
                    if response.clicked() {
                        clicked = Some(row);
                    }
                }
                if matches.is_empty() {
                    ui.label(shell::dim("No command matches"));
                }
            });
            let note = if let Some(error) = &search.error {
                Some((shell::error(error.as_str()), error.clone()))
            } else {
                search.entry(search.index).filter(|entry| typed(&search.query).is_some() && !entry.needs.is_empty()).map(|entry| {
                    let hint = format!("{} needs {}. Type the values as JSON, then press Enter.", entry.title, entry.needs.join(", "));
                    (shell::dim(hint.as_str()), hint)
                })
            };
            note_line(ui, note);
        });
        // The opening click lands outside the box that it opens.
        if escape || (outside && !opened) {
            return;
        }
        if tab && let Some(entry) = search.entry(search.index) {
            search.query = format!("{} {{{}", entry.id, if entry.needs.is_empty() { "}" } else { "" });
            search.error = None;
            search.focus = true;
            self.dialog = Dialog::CommandSearch(search);
            return;
        }
        match clicked.or(enter.then_some(search.index)) {
            Some(row) => self.pick_command(ctx, search, row, keep_open),
            None => self.dialog = Dialog::CommandSearch(search),
        }
    }

    /// Act on match `row`: run a typed `id {values}` line, run a command that needs no values,
    /// or put the id of one that does in the field, followed by `{` for its values. A refusal, a
    /// failure, an unknown id or invalid JSON keeps the box open with the reason, unless the
    /// command opened a dialog of its own; then the reason goes to the status bar.
    pub(super) fn pick_command(&mut self, ctx: &Context, mut search: Box<Search>, row: usize, keep_open: bool) {
        let entry = search.entry(row).cloned();
        let outcome = match (typed(&search.query), entry) {
            (Some((id, _)), None) => Err(format!("`{id}` is not a command")),
            (Some((id, values)), Some(entry)) => match serde_json::from_str::<Value>(values) {
                Ok(params) => self.run_searched_command(ctx, &entry, params),
                Err(error) => Err(format!("The values after `{id}` are not valid JSON: {error}")),
            },
            (None, Some(entry)) if !entry.needs.is_empty() => {
                search.query = format!("{} {{", entry.id);
                search.focus = true;
                self.dialog = Dialog::CommandSearch(search);
                return;
            }
            (None, Some(entry)) => self.run_searched_command(ctx, &entry, json!({})),
            (None, None) => Err("No command matches".to_owned()),
        };
        match outcome {
            Ok(()) if self.reusable_block_files.search_generation().is_some() => {
                search.block_generation = self.reusable_block_files.search_generation();
                search.keep_after_block = keep_open;
                search.error = None;
                search.focus = true;
                self.message = None;
                self.dialog = Dialog::CommandSearch(search);
            }
            Ok(()) if keep_open && matches!(self.dialog, Dialog::None) => {
                self.message = None;
                search.error = None;
                search.focus = true;
                self.dialog = Dialog::CommandSearch(search);
            }
            Ok(()) => self.message = None,
            Err(reason) if matches!(self.dialog, Dialog::None) => {
                search.error = Some(reason);
                search.focus = true;
                self.dialog = Dialog::CommandSearch(search);
            }
            Err(reason) => self.message = Some(reason),
        }
    }

    /// Run `entry` through live dispatch (or direct capture for board packages and the test-point
    /// plot, whose files are not live replies) after filling in what the window's own controls give
    /// it: the current revision, the focused view, the auto-heal and keep-wires preferences and the
    /// focused sheet (see [`Self::window_defaults`]).
    /// Values already given are kept. Returns the dispatcher's refusal or failure message.
    fn run_searched_command(&mut self, ctx: &Context, entry: &Entry, mut params: Value) -> Result<(), String> {
        if let Some(object) = params.as_object_mut() {
            if entry.revision {
                object.entry("expected_revision").or_insert(json!(self.session.revision()));
            }
            if entry.view {
                object.entry("view").or_insert(json!(self.views.active.id().0));
            }
        }
        self.window_defaults(&entry.id, &mut params);
        use pcbcraft_engine::clipboard::blocks::{CAPTURE, INSERT};
        if matches!(entry.id.as_str(), CAPTURE | INSERT) {
            if let Some(reason) = (LiveEditor { app: self, ctx }).refusal(&entry.id) {
                return Err(reason);
            }
            return self.start_searched_block(ctx, &entry.id, &params);
        }
        if matches!(entry.id.as_str(), EXPORT_FABRICATION | EXPORT_ASSEMBLY) {
            return self.save_searched_archive(ctx, &entry.id, &params);
        }
        if entry.id == pcbcraft_engine::EXPORT_TEST_POINT_PLOT {
            return self.save_searched_plot(ctx, &entry.id, &params);
        }
        let request = json!({"method": "engine.execute", "params": {"command": entry.id, "params": params}});
        let revision = self.session.revision();
        let result = call_editor(&mut LiveEditor { app: self, ctx }, &request);
        if self.session.revision() != revision {
            self.views.sync(&self.session);
        }
        self.repaint_editors(ctx);
        let reply = result.map_err(|failure| failure.message().to_owned())?;
        self.save_searched_file(ctx, &entry.id, &reply)
    }

    /// Deliver a single file through the same desktop picker or browser download as the menus.
    pub(super) fn save_searched_file(&mut self, ctx: &Context, id: &str, reply: &Value) -> Result<(), String> {
        use base64::Engine as _;
        let kind = match id {
            pcbcraft_engine::schematic_pdf::EXPORT_PDF => Kind::Schematic,
            assembly::drawing::EXPORT_ASSEMBLY_DRAWING => Kind::Drawing,
            pcbcraft_engine::EXPORT_TEST_POINT_PLOT => Kind::TestPointPlot,
            pcbcraft_engine::EXPORT_BOM => Kind::Bom,
            pcbcraft_engine::EXPORT_VARIANT_MATRIX => Kind::Matrix,
            pcbcraft_engine::COMPARE_BOM if reply.get("file").is_some() => Kind::Bom,
            _ => return Ok(()),
        };
        let file = &reply["file"];
        let name = file["name"].as_str().ok_or("The export returned no filename.")?;
        let contents = file["contents"].as_str().ok_or("The export returned no file contents.")?;
        let bytes = match file["encoding"].as_str() {
            Some("utf-8") => contents.as_bytes().to_vec(),
            Some("base64") => base64::engine::general_purpose::STANDARD.decode(contents).map_err(|error| format!("Cannot decode {name}: {error}"))?,
            _ => return Err("The export returned an unsupported file encoding.".into()),
        };
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.fabrication_exports.start_file(ctx, kind, name.to_owned(), bytes, directory)?;
        self.file_notice = None;
        Ok(())
    }

    /// Save the test-point plot from this session. The file never crosses the live connection, so
    /// its reply size limit does not apply; the editor's refusals and the export slot still do.
    fn save_searched_plot(&mut self, ctx: &Context, id: &str, params: &Value) -> Result<(), String> {
        if let Some(reason) = (LiveEditor { app: self, ctx }).refusal(id) {
            return Err(reason);
        }
        self.fabrication_exports.idle()?;
        let reply = self.session.execute(id, params).map_err(|error| error.to_string())?;
        self.save_searched_file(ctx, id, &reply)
    }

    /// Capture the selected outputs once, preserving the board identity for Manufacturing review.
    fn save_searched_archive(&mut self, ctx: &Context, id: &str, params: &Value) -> Result<(), String> {
        if let Some(reason) = (LiveEditor { app: self, ctx }).refusal(id) {
            return Err(reason);
        }
        self.fabrication_exports.idle()?;
        let archive = self.session.export_board_archive(id, params).map_err(|error| error.to_string())?;
        let project = self.session.project().ok_or("Open a project first.")?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str)).map_err(|error| error.to_string())?;
        let selected = |key: &str| params[key].as_str().and_then(|id| uuid::Uuid::parse_str(id).ok());
        let (kind, name) = if id == EXPORT_ASSEMBLY {
            let variant = selected("variant").and_then(|id| project.assembly_variants().iter().find(|v| v.id == id));
            (Kind::Assembly, assembly::archive_name(project, variant))
        } else {
            let recipe = selected("recipe").and_then(|id| project.output_recipes().iter().find(|r| r.id == id));
            let stem =
                params["configuration"]["file_stem"].as_str().or_else(|| recipe.map(|r| r.content.file_stem.as_str())).unwrap_or(&project.name);
            (Kind::Fabrication, fabrication::archive_name(stem))
        };
        let source = Source { board, opening: self.session.history_root_revision(), kind };
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.fabrication_exports.start(ctx, source, name, archive, directory, self.preferences.open_manufacturing_after_export)?;
        self.file_notice = None;
        Ok(())
    }
}
