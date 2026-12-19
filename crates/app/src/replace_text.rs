//! "Find and Replace…" lists every text a search would change, with the nets the new names join
//! or split, and replaces the ticked ones as one undo step. The engine searches, decides which
//! texts can change and compares the nets; this form edits the search and shows the answer.

use crate::{Dialog, PcbApp, ViewInput, hierarchy};
use pcbcraft_chrome::{Tokens, automation, controls, settings, shell};
use pcbcraft_engine::{
    Project, SheetTarget,
    schematic::replace_text::{Address, Kind, Match, REPLACE_TEXT, Review, Search},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Shown in place of Replace once the form no longer matches its view or revision.
const STALE: &str = "View or project changed. Cancel, then choose Find and Replace again.";
/// Width of the text fields.
const FIELD_WIDTH: f32 = 320.0;
/// Widths of the object, sheet, old text and new text columns.
const COLUMNS: [f32; 4] = [210.0, 130.0, 190.0, 190.0];
/// Height of the list before it scrolls.
const LIST_HEIGHT: f32 = 300.0;
/// Longest object name shown beside a checkbox, in characters.
const OBJECT_CHARS: usize = 28;

/// Where to search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    Selection,
    Sheet,
    Project,
}

/// The texts a search found, and what replacing the ticked ones would do.
#[derive(Debug)]
struct Found {
    search: Search,
    matches: Vec<Match>,
    /// The ticked texts the review is for.
    ticked: Vec<Address>,
    review: Review,
}

#[derive(Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    sheet: SheetTarget,
    /// The texts of the selected items, when any were selected.
    selected: BTreeSet<Address>,
    find: String,
    replace: String,
    kinds: BTreeSet<Kind>,
    scope: Scope,
    match_case: bool,
    whole: bool,
    /// Texts left out by their checkbox. They stay out while the search is edited.
    cleared: BTreeSet<Address>,
    found: Option<Result<Found, (Search, String)>>,
    /// Put the cursor in the first field once.
    focus: bool,
    error: Option<String>,
}

impl Edit {
    /// The live target prefix `replace_text:<view>` of this form's controls.
    fn scope_name(&self) -> String {
        format!("replace_text:{}", self.source.view().0)
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope_name())
    }

    /// The search the form describes, or `None` while there is nothing to look for.
    fn search(&self) -> Option<Search> {
        (!self.find.is_empty() && !self.kinds.is_empty()).then(|| Search {
            find: self.find.clone(),
            replace: self.replace.clone(),
            kinds: self.kinds.clone(),
            match_case: self.match_case,
            whole: self.whole,
            sheet: (self.scope == Scope::Sheet).then(|| self.sheet.id()),
            items: (self.scope == Scope::Selection).then(|| self.selected.clone()),
        })
    }

    /// Search again when the search changed, and review again when the ticked texts did.
    fn refresh(&mut self, project: &Project) {
        let Some(search) = self.search() else {
            self.found = None;
            return;
        };
        let current = match &self.found {
            Some(Ok(found)) => found.search == search,
            Some(Err((failed, _))) => *failed == search,
            None => false,
        };
        if !current {
            self.found = Some(match project.text_matches(&search) {
                Ok(matches) => Ok(Found { search, matches, ticked: Vec::new(), review: Review::default() }),
                Err(error) => Err((search, error.to_string())),
            });
        }
        if let Some(Ok(found)) = &mut self.found {
            let chosen: Vec<_> = found.matches.iter().filter(|text| !self.cleared.contains(text.chosen_by())).cloned().collect();
            let ticked: Vec<_> = chosen.iter().map(|text| text.address.clone()).collect();
            if !current || ticked != found.ticked {
                found.review = project.review_replacements(&chosen);
                found.ticked = ticked;
            }
        }
    }

    /// The command parameters that replace the ticked texts. `None` when an edit in this frame
    /// changed the search or a row after the texts were found, so that only what the form showed
    /// is replaced.
    fn request(&self) -> Option<Value> {
        let Some(Ok(Found { search, matches, ticked, .. })) = &self.found else { return None };
        let chosen = matches.iter().filter(|text| !self.cleared.contains(text.chosen_by())).map(|text| &text.address);
        if self.search().as_ref() != Some(search) || !chosen.eq(ticked) {
            return None;
        }
        Some(json!({"find":search.find,"replace":search.replace,"kinds":search.kinds,"match_case":search.match_case,"whole":search.whole,
            "items":ticked,"expected_revision":self.source.revision}))
    }
}

/// The selected texts: labels, notes, the fields of selected parts and the pins of a selected
/// sheet symbol.
fn selected_texts(project: &Project, selection: &pcbcraft_engine::selection::Selection, held: Option<(hierarchy::Kind, u64)>) -> BTreeSet<Address> {
    let address = |id: String| Address { id, field: None };
    let parts = project.symbols().iter().filter(|symbol| selection.symbols.contains(&symbol.id())).map(|symbol| symbol.component_id());
    let pins = match held {
        Some((hierarchy::Kind::Label | hierarchy::Kind::SheetPin, id)) => vec![id],
        Some((hierarchy::Kind::Sheet, id)) => {
            let block = project.sheet_symbols().iter().find(|block| block.id == id);
            block.into_iter().flat_map(|block| project.sheet_pins(block)).map(|pin| pin.label.id).collect()
        }
        None => Vec::new(),
    };
    let pins = pins.into_iter().map(|id| format!("label-{id}"));
    selection.net_labels.iter().chain(&selection.texts).cloned().chain(parts).chain(pins).map(address).collect()
}

/// The part of an old and a new text where they first differ: that line only, starting shortly
/// before the difference when it begins far into the line.
fn excerpt(old: &str, new: &str) -> (String, String) {
    /// Equal characters kept in front of the difference.
    const LEAD: usize = 12;
    let (old_lines, new_lines): (Vec<_>, Vec<_>) = (old.split('\n').collect(), new.split('\n').collect());
    let (old, new) = if old_lines.len() == new_lines.len() {
        old_lines.into_iter().zip(new_lines).find(|(old, new)| old != new).unwrap_or((old, new))
    } else {
        (old, new)
    };
    let equal = old.chars().zip(new.chars()).take_while(|(old, new)| old == new).count();
    let shown = |text: &str| {
        let line = text.replace('\n', " ");
        if equal > 2 * LEAD { std::iter::once('…').chain(line.chars().skip(equal - LEAD)).collect() } else { line }
    };
    (shown(old), shown(new))
}

/// What a row's checkbox is called: the kind of label, or the part and its field.
fn object(text: &Match) -> String {
    let name = match (text.kind, &text.field) {
        (Kind::NetLabels, _) if text.follows.is_some() => "Repeated label".to_owned(),
        (Kind::NetLabels, _) => "Net label".to_owned(),
        (Kind::HierarchicalLabels, _) => "Hierarchical label".to_owned(),
        (Kind::Notes, _) => "Note".to_owned(),
        (Kind::Fields, Some((reference, name))) => format!("{reference} {name}"),
        (Kind::Fields, None) => "Field".to_owned(),
    };
    if name.chars().count() > OBJECT_CHARS { name.chars().take(OBJECT_CHARS - 1).chain(['…']).collect() } else { name }
}

/// The lines about nets that join or split: the first few of each, then how many more.
fn warnings(review: &Review) -> Vec<String> {
    /// Nets listed before the rest is only counted, and names listed for each net.
    const LISTED: usize = 3;
    let names = |names: &[String]| {
        let listed = names.iter().take(LISTED).cloned().collect::<Vec<_>>().join(", ");
        match names.len().saturating_sub(LISTED) {
            0 => listed,
            more => format!("{listed} and {more} more"),
        }
    };
    let mut lines: Vec<_> =
        review.joined.iter().take(LISTED).map(|(net, from)| format!("{} nets become one, {net}: {}.", from.len(), names(from))).collect();
    if let more @ 1.. = review.joined.len().saturating_sub(LISTED) {
        lines.push(format!("Joined nets not listed: {more}."));
    }
    lines.extend(review.split.iter().take(LISTED).map(|(net, into)| format!("{net} splits into {} nets: {}.", into.len(), names(into))));
    if let more @ 1.. = review.split.len().saturating_sub(LISTED) {
        lines.push(format!("Split nets not listed: {more}."));
    }
    lines
}

impl PcbApp {
    /// Open the form over the active schematic view, searching the selected items when there are
    /// any and every sheet otherwise. An open form or an active tool opens nothing.
    pub(super) fn begin_replace_text(&mut self) {
        let schematic = &self.views.active.schematic;
        if !matches!(self.dialog, Dialog::None) || schematic.tool.is_some() {
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else { return };
        let Some(project) = self.views.active.snapshot(&self.session) else { return };
        let selected = selected_texts(&project, &schematic.selection, schematic.selected_hierarchy);
        self.message = None;
        self.dialog = Dialog::ReplaceText(Box::new(Edit {
            source,
            sheet: project.sheet_target(),
            // One selected item is more often where the user was than what they want searched.
            scope: if selected.len() > 1 { Scope::Selection } else { Scope::Project },
            selected,
            find: String::new(),
            replace: String::new(),
            kinds: Kind::ALL.into(),
            match_case: true,
            whole: false,
            cleared: BTreeSet::new(),
            found: None,
            focus: true,
            error: None,
        }));
    }

    /// Render the form. Cancel and closing change nothing; a refusal stays on screen with the
    /// draft. Once the originating view or the project changes, only Cancel remains.
    pub(super) fn replace_text_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.views.view(edit.source.view()).is_some_and(|view| view.control_input(&self.session) == Some(edit.source));
        if let Some(project) = self.session.project().filter(|_| current) {
            edit.refresh(project);
        }
        let (count, refused) = match &edit.found {
            Some(Ok(found)) => (found.ticked.len(), found.review.refused.len()),
            _ => (0, 0),
        };
        let ready = current && count > 0 && refused == 0;
        let scope = edit.scope_name();
        let (mut submit, mut cancel) = (false, false);
        let body = |ui: &mut egui::Ui, edit: &mut Box<Edit>| {
            choices(ui, edit, &scope);
            ui.add_space(8.0);
            list(ui, edit, &scope);
        };
        let closing = shell::form_dialog_width(ctx, "replace_text_dialog", "Find and Replace", 800.0, &mut edit, body, |ui, edit| {
            if !current {
                ui.label(shell::error(STALE));
            } else if let Some(reason) = &edit.error {
                ui.label(shell::error(reason.as_str()));
            } else if let Some(Err((_, reason))) = &edit.found {
                ui.label(shell::error(reason.as_str()));
            } else if let Some(Ok(found)) = &edit.found {
                if refused > 0 {
                    ui.label(shell::error(format!("{refused} of the ticked texts cannot change. Clear them or use other text.")));
                }
                for line in warnings(&found.review) {
                    ui.label(line);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if count == 0 { "Replace".to_owned() } else { format!("Replace {count}") };
                let replace = ui.add_enabled(ready, controls::action(&label, true));
                let dismiss = ui.add(controls::action("Cancel", false));
                automation::publish(ui, &replace, format!("{scope}:ok"));
                automation::publish(ui, &dismiss, edit.dismiss_target());
                submit = replace.clicked();
                cancel = dismiss.clicked();
            });
        });
        if submit
            && ready
            && let Some(params) = edit.request()
        {
            match self.session.apply(REPLACE_TEXT, &params) {
                Ok(_) => {
                    self.views.sync(&self.session);
                    self.message = None;
                    self.file_notice = None;
                    self.repaint_editors(ctx);
                    return;
                }
                Err(error) => edit.error = Some(error.to_string()),
            }
        } else if closing || cancel {
            return;
        }
        self.dialog = Dialog::ReplaceText(edit);
    }
}

/// The searched and the new text, what to search and where, and how to match.
fn choices(ui: &mut egui::Ui, edit: &mut Edit, scope: &str) {
    let mut changed = false;
    egui::Grid::new("replace_text_choices").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
        ui.label("Find");
        let find = field(ui, "Find", &mut edit.find, format!("{scope}:find"));
        if std::mem::take(&mut edit.focus) {
            find.request_focus();
        }
        changed |= find.changed();
        ui.end_row();
        ui.label("Replace with");
        changed |= field(ui, "Replace with", &mut edit.replace, format!("{scope}:replace")).changed();
        ui.end_row();
        ui.label("Search in");
        ui.horizontal(|ui| {
            let kinds = [
                (Kind::NetLabels, "net_labels", "Net labels"),
                (Kind::HierarchicalLabels, "hierarchical_labels", "Hierarchical labels"),
                (Kind::Notes, "notes", "Notes"),
                (Kind::Fields, "fields", "Values and fields"),
            ];
            for (kind, key, label) in kinds {
                let mut searched = edit.kinds.contains(&kind);
                if controls::named_checkbox(ui, &mut searched, label, format!("{scope}:kind:{key}")).changed() {
                    if searched {
                        edit.kinds.insert(kind)
                    } else {
                        edit.kinds.remove(&kind)
                    };
                    changed = true;
                }
            }
        });
        ui.end_row();
        ui.label("Where");
        let mut places = vec![(Scope::Project, "project", "All sheets"), (Scope::Sheet, "sheet", "Current sheet")];
        if !edit.selected.is_empty() {
            places.push((Scope::Selection, "selection", "Selected items"));
        }
        changed |= settings::named_choice(ui, "Where", &mut edit.scope, &places, &format!("{scope}:where"));
        ui.end_row();
        ui.label("Match");
        ui.horizontal(|ui| {
            changed |= controls::named_checkbox(ui, &mut edit.match_case, "Match case", format!("{scope}:match_case")).changed();
            changed |= controls::named_checkbox(ui, &mut edit.whole, "Whole text only", format!("{scope}:whole")).changed();
        });
        ui.end_row();
    });
    if changed {
        edit.error = None;
    }
}

/// One line per found text: its checkbox, sheet, old text and new text, or why it cannot change.
fn list(ui: &mut egui::Ui, edit: &mut Edit, scope: &str) {
    let Some(Ok(found)) = &edit.found else { return };
    if found.matches.is_empty() {
        ui.label(shell::dim("No text to change."));
        return;
    }
    ui.horizontal(|ui| {
        if controls::named_button(ui, true, "Choose All", format!("{scope}:all")).clicked() {
            edit.cleared.clear();
        }
        if controls::named_button(ui, true, "Choose None", format!("{scope}:none")).clicked() {
            edit.cleared.extend(found.matches.iter().map(|text| text.address.clone()));
        }
        ui.label(shell::dim(format!("{} found", found.matches.len())));
    });
    ui.horizontal(|ui| {
        for (width, heading) in COLUMNS.into_iter().zip(["Object", "Sheet", "Old text", "New text"]) {
            cell(ui, width, |ui| ui.strong(heading));
        }
    });
    let height = Tokens::get().control_height;
    egui::ScrollArea::vertical().id_salt("replace_text_rows").max_height(LIST_HEIGHT).auto_shrink([false, true]).show_rows(
        ui,
        height,
        found.matches.len(),
        |ui, range| {
            for text in found.matches.get(range).unwrap_or_default() {
                let address = &text.address;
                let key = address.field.as_ref().map_or_else(|| address.id.clone(), |field| format!("{}:{field}", address.id));
                let refusal = found.review.refused.get(address).or(text.refusal.as_ref());
                let (old, new) = excerpt(&text.old, &text.new);
                ui.push_id(&key, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_height(height);
                        cell(ui, COLUMNS[0], |ui| {
                            let mut ticked = !edit.cleared.contains(text.chosen_by());
                            if text.follows.is_some() {
                                // Its hierarchical label decides, so this row has no choice of its own.
                                let row = format!("{scope}:row:{key}");
                                let repeated = ui.add_enabled_ui(false, |ui| controls::named_checkbox(ui, &mut ticked, &object(text), row)).inner;
                                return repeated.on_disabled_hover_text("This label repeats a hierarchical label and takes its name.");
                            }
                            let response = controls::named_checkbox(ui, &mut ticked, &object(text), format!("{scope}:row:{key}"));
                            if response.changed() {
                                if ticked {
                                    edit.cleared.remove(address)
                                } else {
                                    edit.cleared.insert(address.clone())
                                };
                            }
                            response
                        });
                        cell(ui, COLUMNS[1], |ui| clipped(ui, text.sheet_name.as_str().into(), &text.sheet_name));
                        cell(ui, COLUMNS[2], |ui| clipped(ui, old.into(), &text.old));
                        cell(ui, COLUMNS[3], |ui| match refusal {
                            Some(refusal) => clipped(ui, shell::error(refusal.as_str()).into(), refusal),
                            None => clipped(ui, new.into(), &text.new),
                        });
                    });
                });
            }
        },
    );
}

/// One column of a row: left-aligned content in a fixed width.
fn cell(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui) -> egui::Response) {
    let size = egui::vec2(width, ui.available_height().min(Tokens::get().control_height));
    ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_width(width);
        ui.set_max_width(width);
        add(ui)
    });
}

/// One line of text cut to its column, with the whole text on hover.
fn clipped(ui: &mut egui::Ui, text: egui::WidgetText, whole: &str) -> egui::Response {
    ui.add(egui::Label::new(text).truncate().show_tooltip_when_elided(false)).on_hover_text(whole)
}

/// A fixed-width text field with its accessible name and live target.
fn field(ui: &mut egui::Ui, label: &str, text: &mut String, handle: String) -> egui::Response {
    ui.scope(|ui| {
        ui.set_width(FIELD_WIDTH);
        let response = controls::text(ui, text);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, label));
        automation::publish(ui, &response, handle);
        response
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only texts the form has listed are replaced: once the search or a row changes, there is
    /// nothing to apply until the list is brought up to date.
    #[test]
    fn a_change_after_the_search_stops_the_replacement() {
        let mut app = PcbApp::default();
        app.run("project.new", &json!({"name":"Labels"}));
        for (row, name) in ["CLK_A", "CLK_B"].into_iter().enumerate() {
            let params = json!({"name":name,"style":"local","x_nm":0,"y_nm":row as i64 * 5_080_000,"expected_revision":app.session.revision()});
            app.run("schematic.place_net_label", &params);
        }
        assert_eq!(app.message, None);
        app.begin_replace_text();
        let Dialog::ReplaceText(mut edit) = std::mem::replace(&mut app.dialog, Dialog::None) else { panic!("no form") };
        let project = app.session.project().unwrap();
        (edit.find, edit.replace) = ("CLK".into(), "SCK".into());
        assert_eq!(edit.request(), None, "nothing is listed yet");
        edit.refresh(project);
        assert_eq!(edit.request().unwrap()["items"].as_array().unwrap().len(), 2);

        edit.replace.push('X');
        assert_eq!(edit.request(), None);
        edit.refresh(project);
        assert_eq!(edit.request().unwrap()["replace"], "SCKX");

        let Some(Ok(found)) = &edit.found else { panic!("{:?}", edit.found) };
        let row = found.matches[0].address.clone();
        edit.cleared.insert(row);
        assert_eq!(edit.request(), None);
        edit.refresh(project);
        assert_eq!(edit.request().unwrap()["items"].as_array().unwrap().len(), 1);
    }

    /// A long note shows the line that changes, from shortly before the change.
    #[test]
    fn excerpts_show_the_first_difference() {
        let pair = |old: &str, new: &str| (old.to_owned(), new.to_owned());
        assert_eq!(excerpt("SPI1_CLK", "FLASH_CLK"), pair("SPI1_CLK", "FLASH_CLK"));
        assert_eq!(excerpt("Notes\nuse SPI1\nend", "Notes\nuse SPI2\nend"), pair("use SPI1", "use SPI2"));
        let lead = "x".repeat(40);
        assert_eq!(excerpt(&format!("{lead}A"), &format!("{lead}B")), pair("…xxxxxxxxxxxxA", "…xxxxxxxxxxxxB"));
        assert_eq!(excerpt("a\nb", "a"), pair("a b", "a"));
    }

    /// Long lists of nets are cut short and counted.
    #[test]
    fn joined_and_split_nets_are_listed_then_counted() {
        let names = |count: usize| (0..count).map(|n| format!("N{n}")).collect::<Vec<_>>();
        let mut review = Review { joined: vec![("SDA".into(), names(2)); 4], split: vec![("CLK".into(), names(5))], ..Review::default() };
        let lines = warnings(&review);
        assert_eq!(lines[0], "2 nets become one, SDA: N0, N1.");
        assert_eq!(lines[3], "Joined nets not listed: 1.");
        assert_eq!(lines[4], "CLK splits into 5 nets: N0, N1, N2 and 2 more.");
        review.joined.clear();
        review.split.clear();
        assert!(warnings(&review).is_empty());
    }
}
