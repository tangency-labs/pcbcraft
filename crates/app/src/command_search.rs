//! Command search: one box that finds every command the live MCP connection offers by its title
//! or id, moves through the matches with the arrow keys and runs the highlighted one with Enter.
//! The list and every run go through the live dispatcher MCP uses, so the box offers the same
//! commands with the same refusals; the window fills in only what its own controls would.

use egui::{Context, Key, Modifiers};
use pcbcraft_chrome::{controls, shell};
use pcbcraft_mcp::live::call_editor;
use serde_json::{Value, json};

use crate::{Dialog, PcbApp, editor_view::ViewId, live_control::LiveEditor};

/// The most the result list takes before it scrolls: eight rows, as the toolkit draws them.
const ROWS_HEIGHT: f32 = 8.0 * 38.0;

/// A command as the box lists it, read from its `engine.commands` descriptor.
#[derive(Clone, Debug)]
struct Entry {
    id: String,
    title: String,
    /// Required values the window does not fill in, typed as JSON after the id.
    needs: Vec<String>,
    /// An engine command that checks the project revision gets the current one.
    revision: bool,
    /// A window command that addresses a view gets the focused one.
    view: bool,
}

impl Entry {
    /// Read a descriptor; one without an id is left out. A missing title shows the id.
    fn from_descriptor(descriptor: &Value) -> Option<Self> {
        let id = descriptor["id"].as_str()?.to_owned();
        let title = descriptor["title"].as_str().unwrap_or(&id).to_owned();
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
        Some(Self { id, title, needs, revision, view })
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
}

/// A line typed as `id {values}`: the id and the text from the first brace on, or `None` for a
/// plain search.
fn typed(query: &str) -> Option<(&str, &str)> {
    let (id, values) = query.trim().split_at_checked(query.trim().find('{')?)?;
    Some((id.trim(), values))
}

impl Search {
    /// The positions in `entries` of the commands the query finds, best first. A typed line
    /// finds the command with exactly its id. Otherwise every word of the query must appear in
    /// the title or the id, case-insensitively; titles that start with the query come first, then
    /// titles with a word that starts with it, each group by title. An empty query lists all.
    fn matches(&self) -> Vec<usize> {
        if let Some((id, _)) = typed(&self.query) {
            return self.entries.iter().position(|entry| entry.id == id).into_iter().collect();
        }
        let query = self.query.trim().to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut found: Vec<(u8, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(position, entry)| {
                let title = entry.title.to_lowercase();
                let text = format!("{title} {}", entry.id.to_lowercase());
                if !words.iter().all(|word| text.contains(word)) {
                    return None;
                }
                let rank = if title.starts_with(&query) {
                    0
                } else if title.split_whitespace().any(|word| word.starts_with(&query)) {
                    1
                } else {
                    2
                };
                Some((rank, position))
            })
            .collect();
        let title = |position: usize| self.entries.get(position).map(|entry| (&entry.title, &entry.id));
        found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| title(a.1).cmp(&title(b.1))));
        found.into_iter().map(|(_, position)| position).collect()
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

    /// The text in the field.
    #[cfg(test)]
    pub(super) fn query(&self) -> &str {
        &self.query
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
    fn pick_command(&mut self, ctx: &Context, mut search: Box<Search>, row: usize, keep_open: bool) {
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

    /// Run `entry` with `params` as an MCP `execute` call through the live dispatcher, after
    /// filling in what the window's own controls give it: the current revision, the focused
    /// view, the auto-heal preference and the focused sheet (see [`Self::window_defaults`]).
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
        let request = json!({"method": "engine.execute", "params": {"command": entry.id, "params": params}});
        let revision = self.session.revision();
        let result = call_editor(&mut LiveEditor { app: self, ctx }, &request);
        if self.session.revision() != revision {
            self.views.sync(&self.session);
        }
        self.repaint_editors(ctx);
        result.map(|_| ()).map_err(|failure| failure.message().to_owned())
    }
}
