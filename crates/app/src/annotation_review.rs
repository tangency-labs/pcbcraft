//! Review proposed schematic designators and apply exactly the reviewed proposal.
use std::collections::{BTreeMap, BTreeSet};

use crate::{Dialog, PcbApp, ViewId, editor_view::DocumentTarget};
use pcbcraft_chrome::{controls, pcb_update as form, properties, shell};
use pcbcraft_engine::{CommandError, Project, SessionScope, SheetTarget, annotation};
use serde_json::{Map, Value, json};
use uuid::Uuid;

const ORDERS: &[(&str, &str)] = &[
    ("across_then_down", "Across, then down"),
    ("across_then_up", "Across, then up"),
    ("up_then_across", "Up, then across"),
    ("down_then_across", "Down, then across"),
];
const ORIGINS: &[(&str, &str)] = &[("part_center", "Part center"), ("designator", "Designator anchor")];

/// Wide enough for the longest order and reference point beside the dropdown's arrow.
const CHOICE_WIDTH: f32 = 180.0;

/// Which parts the review previews.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Scope {
    Project,
    Sheet,
    Selection,
}

#[derive(Debug)]
struct SheetOptions {
    id: Uuid,
    name: String,
    start: String,
    suffix: String,
}

/// Cached duplicate-reference notice text for the open project, invalidated when the project
/// ID or session revision changes so idle repaints do not scan the component map.
#[derive(Debug, Default)]
pub(super) struct DuplicateNotice {
    cached: Option<(Uuid, u64, Option<String>)>,
}

impl DuplicateNotice {
    /// Return the cached duplicate-reference notice for the open project, recomputing it when
    /// the project ID or session revision changes and clearing the cache when no project is open.
    /// Returns `None` when no project is open or the project has no duplicate references.
    fn text(&mut self, session: &pcbcraft_engine::Session) -> Option<&str> {
        let Some(project) = session.project() else {
            self.cached = None;
            return None;
        };
        let key = (project.id(), session.revision());
        if self.cached.as_ref().is_none_or(|(id, revision, _)| (*id, *revision) != key) {
            let duplicates = project.duplicate_references();
            let text = (!duplicates.is_empty()).then(|| format_duplicate_notice(&duplicates));
            self.cached = Some((key.0, key.1, text));
        }
        self.cached.as_ref().and_then(|(_, _, text)| text.as_deref())
    }
}

/// Format a concise notice listing duplicated references and pointing to Reset duplicates only.
fn format_duplicate_notice(duplicates: &[annotation::DuplicateReference]) -> String {
    const MAX_LISTED: usize = 8;
    let listed = duplicates
        .iter()
        .take(MAX_LISTED)
        .map(|group| format!("{} ({} parts)", group.reference, group.part_instances.len()))
        .collect::<Vec<_>>()
        .join(", ");
    let summary = if duplicates.len() > MAX_LISTED { format!("{listed}, and {} more", duplicates.len() - MAX_LISTED) } else { listed };
    format!("Duplicate references: {summary}. Open Analyze → Annotate and enable Reset duplicates only to repair them.")
}

/// One opened review. The engine owns the proposal and its token; this keeps only the
/// opening, the chosen scope/options and the frozen report, so a reopened project revives nothing.
#[derive(Debug)]
pub(super) struct Edit {
    project: Uuid,
    opening: u64,
    /// The sheet shown when the review opened, offered as the narrower scope.
    sheet: Option<(SheetTarget, String)>,
    /// Part instances of the symbols selected when the review opened, offered as a scope.
    selected: BTreeSet<String>,
    scope: Scope,
    order: usize,
    origin: usize,
    renumber: bool,
    reset_duplicates: bool,
    sheets: Vec<SheetOptions>,
    review: Option<Review>,
    /// Number of parts renamed by this review's successful Apply.
    applied: Option<usize>,
    error: Option<String>,
    stale: bool,
    groups: form::Groups,
}

impl Edit {
    /// Refresh sheet names and order from `project`, preserving any entered starts and suffixes.
    fn sync_sheets(&mut self, project: &Project) {
        let mut entered: BTreeMap<Uuid, (String, String)> = self.sheets.drain(..).map(|sheet| (sheet.id, (sheet.start, sheet.suffix))).collect();
        self.sheets = project
            .sheets()
            .map(|sheet| {
                let id = sheet.target.id();
                let (start, suffix) = entered.remove(&id).unwrap_or_default();
                SheetOptions { id, name: sheet.name.to_owned(), start, suffix }
            })
            .collect();
        if let Some((target, name)) = &mut self.sheet
            && let Some(sheet) = project.sheets().find(|sheet| sheet.target == *target)
        {
            name.clear();
            name.push_str(sheet.name);
        }
    }

    /// Convert form entries into `annotate.preview` parameters; blank starts stay automatic.
    fn query(&self, revision: u64) -> Result<Value, String> {
        let scope_sheet = self.sheet.as_ref().filter(|_| self.scope == Scope::Sheet).map(|(target, _)| target.id());
        let mut sheets = Map::new();
        for sheet in self.sheets.iter().filter(|sheet| scope_sheet.is_none_or(|id| id == sheet.id)) {
            let mut numbering = Map::new();
            let start = sheet.start.trim();
            if !start.is_empty() {
                let start = start
                    .parse::<u64>()
                    .ok()
                    .filter(|&number| number >= 1)
                    .ok_or_else(|| format!("Enter a positive whole-number start for {}.", sheet.name))?;
                numbering.insert("start".into(), json!(start));
            }
            if !sheet.suffix.is_empty() {
                numbering.insert("suffix".into(), json!(sheet.suffix));
            }
            if !numbering.is_empty() {
                sheets.insert(sheet.id.to_string(), Value::Object(numbering));
            }
        }
        let &(order, _) = ORDERS.get(self.order).ok_or_else(|| "Choose an annotation order.".to_owned())?;
        let &(origin, _) = ORIGINS.get(self.origin).ok_or_else(|| "Choose an annotation anchor.".to_owned())?;
        let mut params = json!({
            "expected_revision": revision,
            "options": {
                "order": order,
                "origin": origin,
                "renumber_unlocked": self.renumber,
                "reset_duplicates": self.reset_duplicates,
                "sheets": sheets,
            },
        });
        if let Some(id) = scope_sheet {
            params["sheet"] = json!(id);
        } else if self.scope == Scope::Selection {
            params["part_instances"] = json!(self.selected);
        }
        Ok(params)
    }
}

/// Draw one dropdown through shared Craft controls and say whether its value changed.
fn choose(ui: &mut egui::Ui, label: &str, index: &mut usize, choices: &[(&str, &str)]) -> bool {
    let old = *index;
    controls::Choice::from_label(label).width(CHOICE_WIDTH).selected_text(choices.get(old).map_or("", |choice| choice.1)).show_ui(ui, |ui| {
        for (i, (_, name)) in choices.iter().enumerate() {
            if ui.selectable_value(index, i, *name).changed() {
                ui.close();
            }
        }
    });
    *index != old
}

/// The report of one preview, with the revision and token that authorize its Apply.
#[derive(Debug)]
struct Review {
    token: String,
    revision: u64,
    renames: usize,
    errors: usize,
    report: Vec<form::Message>,
    /// The engine refused this token; only a new preview can authorize Apply again.
    refused: bool,
}

impl PcbApp {
    /// Open the review from `view` and preview the whole project at once. Previewing is
    /// read-only: opening changes no revision, history, file or selection.
    pub(super) fn begin_annotation(&mut self, view: ViewId) -> Result<(), String> {
        self.begin_annotation_mode(view, false)
    }

    /// Open the review from `view` with Reset duplicates only already enabled for the whole project.
    pub(super) fn begin_annotation_reset_duplicates(&mut self, view: ViewId) -> Result<(), String> {
        self.begin_annotation_mode(view, true)
    }

    /// Open the Annotate dialog from `view` for the whole project, with `reset_duplicates`
    /// pre-selected when requested. Refuses while on Home, while a file or project operation is
    /// pending, while another dialog is open, or when no project is open; otherwise captures the
    /// current sheet and selected part instances for scope choices, runs an initial read-only
    /// preview, and sets `self.dialog` to `Dialog::Annotate`.
    fn begin_annotation_mode(&mut self, view: ViewId, reset_duplicates: bool) -> Result<(), String> {
        if self.home || self.files.busy() || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return Err("Finish the current dialog or project operation before annotating.".into());
        }
        let project = self.session.project().ok_or("No project is open.")?;
        let view = self.views.view(view);
        let sheet = match view.and_then(|view| view.target()) {
            Some(DocumentTarget::Sheet(target)) => project.sheets().find(|sheet| sheet.target == target).map(|sheet| (target, sheet.name.to_owned())),
            _ => None,
        };
        // Any selected unit stands for its whole part, so the units of one part stay together.
        let selected = view
            .filter(|_| sheet.is_some())
            .map(|view| {
                let symbols = &view.schematic.selection.symbols;
                project.all_symbols().filter(|unit| symbols.contains(&unit.id())).map(|unit| unit.component_id()).collect()
            })
            .unwrap_or_default();
        let mut edit = Edit {
            project: project.id(),
            opening: self.session.history_root_revision(),
            sheet,
            selected,
            scope: Scope::Project,
            order: 0,
            origin: 0,
            renumber: false,
            reset_duplicates,
            sheets: Vec::new(),
            review: None,
            applied: None,
            error: None,
            stale: false,
            groups: form::Groups::default(),
        };
        edit.sync_sheets(project);
        self.preview_annotation(&mut edit);
        self.dialog = Dialog::Annotate(Box::new(edit));
        Ok(())
    }

    /// Persistent notice strip shown while the open project contains duplicate displayed
    /// references. Stays visible across saves and ordinary edits until all duplicates are gone.
    pub(super) fn duplicate_references_notice(&mut self, ui: &mut egui::Ui) {
        let Some(text) = self.duplicate_notice.text(&self.session).map(str::to_owned) else {
            return;
        };
        let can_open = !self.files.busy() && !self.project_action_pending() && matches!(self.dialog, Dialog::None);
        let t = pcbcraft_chrome::Tokens::get();
        let height = t.control_height + t.space_8;
        let mut open_repair = false;
        egui::Panel::top("duplicate_references_notice")
            .exact_size(height)
            .resizable(false)
            .frame(egui::Frame::new().fill(t.panel).inner_margin(egui::Margin::symmetric(t.space_8 as i8, 0)))
            .show(ui, |ui| {
                let bar = ui.max_rect();
                let layout = |layout: egui::Layout, rect: egui::Rect| egui::UiBuilder::new().max_rect(rect).layout(layout);
                let used = ui
                    .scope_builder(layout(egui::Layout::right_to_left(egui::Align::Center), bar), |ui| {
                        open_repair = controls::named_button(ui, can_open, "Repair duplicates…", "duplicate_references_notice:repair").clicked();
                    })
                    .response
                    .rect;
                let mut room = bar;
                if used.width() > 0.0 {
                    room.max.x = (used.min.x - t.space_8).max(bar.min.x);
                }
                ui.scope_builder(layout(egui::Layout::left_to_right(egui::Align::Center), room), |ui| {
                    ui.set_clip_rect(room.intersect(ui.clip_rect()));
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                    controls::warning(ui, "duplicate_references_notice", &text).on_hover_text(&text);
                });
            });
        if open_repair && let Err(error) = self.begin_annotation_reset_duplicates(self.views.active.id()) {
            self.message = Some(error);
        }
    }

    /// Whether the review still addresses the project opening it was started for.
    fn annotation_context(&self, edit: &Edit) -> bool {
        self.session.history_root_revision() == edit.opening && self.session.project().is_some_and(|project| project.id() == edit.project)
    }

    /// Ask the engine for a fresh proposal in the chosen scope and options. Its token replaces
    /// any earlier one, including another client's; a failure keeps no report that Apply could use.
    fn preview_annotation(&mut self, edit: &mut Edit) {
        edit.applied = None;
        edit.review = None;
        if let Some(project) = self.session.project() {
            edit.sync_sheets(project);
        }
        let params = match edit.query(self.session.revision()) {
            Ok(params) => params,
            Err(error) => {
                edit.error = Some(error);
                return;
            }
        };
        let result = self.session.execute(annotation::PREVIEW, &params);
        edit.error = match (result, self.session.project()) {
            (Ok(reply), Some(project)) => {
                edit.review = review(project, &reply, edit.renumber, edit.reset_duplicates);
                edit.review.is_none().then(|| "The annotation preview could not be read. Preview again.".into())
            }
            (Ok(_), None) => Some("No project is open.".into()),
            (Err(error), _) => Some(error.to_string()),
        };
    }

    /// Apply the reviewed token once. A refusal changes nothing, is explained in words and
    /// retires the token, keeping the report readable until a new preview.
    fn apply_annotation(&mut self, edit: &mut Edit) {
        let Some(review) = edit.review.as_mut() else { return };
        match self.session.apply(annotation::APPLY, &json!({"token": review.token})) {
            Ok(_) => {
                edit.applied = Some(review.renames);
                edit.error = None;
            }
            Err(error) => {
                review.refused = true;
                edit.error = Some(refusal(&error));
            }
        }
    }

    /// Draw the review. Apply is enabled only for the current preview of this opening with
    /// renames and no errors in an editing session; every other state says why it is not.
    pub(super) fn annotation_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let context = self.annotation_context(&edit);
        let read_only = self.session.scope() == SessionScope::ReadOnly;
        let revision = self.session.revision();
        let reviewed = edit.review.as_ref().is_some_and(|review| context && edit.applied.is_none() && review.revision == revision);
        let stale = context && edit.applied.is_none() && edit.review.is_some() && !reviewed;
        let current = reviewed && edit.review.as_ref().is_some_and(|review| !review.refused);
        let can_apply = current && !read_only && edit.review.as_ref().is_some_and(|review| review.renames > 0 && review.errors == 0);
        if stale != edit.stale {
            edit.stale = stale;
            // An edit made outside the dialog changes the status; show it before the next click.
            self.repaint_editors(ctx);
        }
        let mut scope = edit.scope;
        let mut order = edit.order;
        let mut origin = edit.origin;
        let mut renumber = edit.renumber;
        let mut reset_duplicates = edit.reset_duplicates;
        let mut text_changed = false;
        let mut again = false;
        let response = form::review_form(ctx, "annotation_review", "Annotate Schematic", "Annotate", can_apply, true, |ui| {
            if !context {
                ui.label("The project changed. Close this review and open Annotate again.");
                return;
            }
            ui.strong("Scope");
            let sheet_label = edit.sheet.as_ref().map(|(_, name)| format!("Current sheet: {name}"));
            let count = edit.selected.len();
            let selection_label = format!("Selection: {count} {}", if count == 1 { "part" } else { "parts" });
            let mut options = vec![(Scope::Project, "project", "Entire project")];
            if let Some(label) = &sheet_label {
                options.push((Scope::Sheet, "sheet", label.as_str()));
            }
            // Offered only when the canvas had parts selected as the review opened.
            if count > 0 {
                options.push((Scope::Selection, "selection", selection_label.as_str()));
            }
            properties::named_tabs(ui, &mut scope, &options, "annotation_review:scope");
            let space = pcbcraft_chrome::Tokens::get().space_8;
            ui.add_space(space);
            choose(ui, "Order", &mut order, ORDERS);
            choose(ui, "Reference point", &mut origin, ORIGINS);
            if controls::checkbox(ui, &mut renumber, "Renumber all unlocked part instances").changed() && renumber {
                reset_duplicates = false;
            }
            if controls::checkbox(ui, &mut reset_duplicates, "Reset duplicates only").changed() && reset_duplicates {
                renumber = false;
            }
            let scope_sheet = edit.sheet.as_ref().filter(|_| scope == Scope::Sheet).map(|(target, _)| target.id());
            text_changed = controls::collapsing(ui, "annotation_sheet_options", "Sheet numbering", false, None, |ui| {
                let mut changed = false;
                for sheet in edit.sheets.iter_mut().filter(|sheet| scope_sheet.is_none_or(|id| id == sheet.id)) {
                    ui.push_id(sheet.id, |ui| {
                        ui.strong(sheet.name.as_str());
                        ui.label("Start (blank for automatic)");
                        changed |= controls::text(ui, &mut sheet.start).accessible_name(format!("Start number for {}", sheet.name)).changed();
                        ui.label("Suffix");
                        changed |= controls::text(ui, &mut sheet.suffix).accessible_name(format!("Designator suffix for {}", sheet.name)).changed();
                    });
                }
                changed
            })
            .unwrap_or(false);
            ui.add_space(space);
            // One status row above the report, always present, so a changed state never
            // moves the report or pushes the reason out of the bounded body.
            ui.horizontal(|ui| {
                again = controls::named_button(ui, true, "Preview again", "annotation_review:preview_again").clicked();
                match (&edit.error, &edit.review) {
                    (Some(error), _) => {
                        ui.label(shell::error(error));
                    }
                    (None, Some(review)) => {
                        ui.label(status(review, edit.applied, stale, read_only));
                    }
                    (None, None) => {
                        ui.label("Settings changed. Preview again before annotating.");
                    }
                }
            });
            ui.add_space(space);
            if let Some(review) = &edit.review {
                let messages: Vec<_> = review.report.iter().collect();
                if form::report(ui, &messages, &mut edit.groups, false, true, None, "annotation_review:report").copy {
                    ui.ctx().copy_text(review.report.iter().map(|message| message.text.as_str()).collect::<Vec<_>>().join("\n"));
                }
            }
        });
        if response.close {
            self.repaint_editors(ctx);
            return;
        }
        let changed = scope != edit.scope
            || order != edit.order
            || origin != edit.origin
            || renumber != edit.renumber
            || reset_duplicates != edit.reset_duplicates;
        if changed {
            edit.scope = scope;
            edit.order = order;
            edit.origin = origin;
            edit.renumber = renumber;
            edit.reset_duplicates = reset_duplicates;
            again = true;
        }
        if text_changed {
            edit.review = None;
            edit.applied = None;
            edit.error = None;
        }
        if context && again {
            self.preview_annotation(&mut edit);
            self.repaint_editors(ctx);
        } else if response.primary && can_apply && !text_changed {
            self.apply_annotation(&mut edit);
            self.views.sync(&self.session);
            self.repaint_editors(ctx);
        }
        self.dialog = Dialog::Annotate(edit);
    }
}

/// Say what Annotate will do, or why it is unavailable, in the order a person must act on it.
fn status(review: &Review, applied: Option<usize>, stale: bool, read_only: bool) -> String {
    let plural = |count: usize, one: &str, many: &str| format!("{count} {}", if count == 1 { one } else { many });
    if let Some(count) = applied {
        format!("Annotated {}. Undo restores the previous designators.", plural(count, "part", "parts"))
    } else if stale {
        "The design changed after this preview. Preview again before annotating.".into()
    } else if review.errors > 0 {
        "Fix the errors listed below before annotating.".into()
    } else if review.renames == 0 {
        "Nothing to annotate.".into()
    } else if read_only {
        "This session is read-only. You can review annotation but not apply it.".into()
    } else {
        format!("{} will change.", plural(review.renames, "designator", "designators"))
    }
}

/// Explain an Apply refusal. The dialog never sends a stale or read-only Apply, so the
/// engine refuses only a token another client replaced, or a reason it states itself.
fn refusal(error: &CommandError) -> String {
    match error {
        CommandError::Unavailable(_) => "Another preview replaced this one. Preview again before annotating.".into(),
        CommandError::StaleAnnotation { .. } => "The design changed after this preview. Preview again before annotating.".into(),
        _ => error.to_string(),
    }
}

/// Turn a preview reply into report rows: errors, each proposed rename, and placeholders that
/// stay unnumbered because they are locked. Direct users to project-wide repair for duplicates
/// entirely outside the preview rows. Unchanged numbered parts are not listed. Returns `None`
/// when the reply lacks its token or revision.
fn review(project: &Project, reply: &Value, renumber: bool, reset_duplicates: bool) -> Option<Review> {
    let token = reply["token"].as_str()?.to_owned();
    let revision = reply["revision"].as_u64()?;
    let preview = &reply["annotation_preview"];
    let names: BTreeMap<String, &str> = project.sheets().map(|sheet| (sheet.target.id().to_string(), sheet.name)).collect();
    let rows = preview["rows"].as_array().map(Vec::as_slice).unwrap_or_default();
    let text = |value: &Value, key: &str| value[key].as_str().unwrap_or_default().to_owned();
    // Every sheet the shared designator changes on, not only the representative unit's sheet.
    let sheet_names = |row: &Value| -> Vec<&str> {
        row["sheets"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|id| id.as_str().and_then(|id| names.get(id)).copied())
            .collect()
    };
    let listed = |sheets: Vec<&str>| if sheets.is_empty() { String::new() } else { format!(" · {}", sheets.join(", ")) };
    let sheet = |row: &Value| listed(sheet_names(row));
    let message = |kind, text| form::Message { kind, text, probe: false, action: None, choice: None };
    let mut report = Vec::new();
    let errors = preview["errors"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut rows_by_part: BTreeMap<&str, (usize, &Value)> = BTreeMap::new();
    if !errors.is_empty() {
        for (index, row) in rows.iter().enumerate() {
            if let Some(id) = row["part_instance"].as_str() {
                rows_by_part.entry(id).or_insert((index, row));
            }
        }
    }
    let lookup = |id: &str| {
        #[cfg(test)]
        tests::count_lookup();
        rows_by_part.get(id).copied()
    };
    let claimant_sheets = |ids: &[Value]| -> (Vec<&str>, bool) {
        let mut matched: Vec<(usize, &Value)> = ids.iter().filter_map(|id| id.as_str().and_then(&lookup)).collect();
        let outside_scope = matched.is_empty();
        matched.sort_unstable_by_key(|&(index, _)| index);
        let mut seen = BTreeSet::new();
        let mut sheets: Vec<&str> = Vec::new();
        for (_, row) in matched {
            for name in sheet_names(row) {
                if seen.insert(name) {
                    sheets.push(name);
                }
            }
        }
        (sheets, outside_scope)
    };
    for error in errors {
        report.push(message(
            form::Kind::Error,
            match error["code"].as_str() {
                Some("duplicate_reference") => {
                    let ids = error["part_instances"].as_array().map(Vec::as_slice).unwrap_or_default();
                    let (sheets, outside_scope) = claimant_sheets(ids);
                    if reset_duplicates {
                        format!(
                            "{} is used by {} parts{}. Switch scope to Entire project or unlock the duplicate before repairing.",
                            text(error, "reference"),
                            ids.len(),
                            listed(sheets)
                        )
                    } else if outside_scope {
                        format!(
                            "{} is used by {} parts outside this scope. Choose Entire project and Reset duplicates only.",
                            text(error, "reference"),
                            ids.len()
                        )
                    } else {
                        format!("{} is used by {} parts{}. Rename all but one by hand.", text(error, "reference"), ids.len(), listed(sheets))
                    }
                }
                Some("duplicate_locked_reference") => {
                    let ids = error["part_instances"].as_array().map(Vec::as_slice).unwrap_or_default();
                    let (sheets, _) = claimant_sheets(ids);
                    format!(
                        "{} is locked on more than one of {} parts{}. Unlock all but one before repairing duplicates.",
                        text(error, "reference"),
                        ids.len(),
                        listed(sheets)
                    )
                }
                Some("start_collision") => {
                    let sheet = error["sheet"].as_str().and_then(|id| names.get(id).copied()).unwrap_or("This sheet");
                    format!("{sheet}: the requested start would use {}, which is already reserved.", text(error, "reference"))
                }
                Some("no_available_reference") => match error["part_instance"].as_str().and_then(&lookup) {
                    Some((_, row)) => format!("No free number for {}{}.", text(row, "current"), sheet(row)),
                    None => "No free number for a part.".into(),
                },
                _ => format!("The preview reported `{}`.", text(error, "code")),
            },
        ));
    }
    let (mut renames, mut held) = (0, 0);
    for row in rows {
        let (current, proposed) = (text(row, "current"), text(row, "proposed"));
        if current != proposed {
            renames += 1;
            report.push(message(form::Kind::Action, format!("{current} → {proposed}{}", sheet(row))));
        } else if row["locked"] == true && current.ends_with('?') {
            held += 1;
            report.push(message(form::Kind::Info, format!("{current}{} is locked and stays unnumbered.", sheet(row))));
        }
    }
    if renames == 0 && errors.is_empty() {
        // A locked placeholder still lacks a number, so the design is not complete.
        let text = if held > 0 {
            "No unlocked placeholder can be annotated."
        } else if reset_duplicates {
            "No duplicate designators in this scope."
        } else if renumber {
            "No unlocked designators need to change."
        } else {
            "Every part in this scope already has a designator."
        };
        report.push(message(form::Kind::Info, text.into()));
    }
    Some(Review { token, revision, renames, errors: errors.len(), report, refused: false })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        static ROW_LOOKUPS: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn count_lookup() {
        ROW_LOOKUPS.with(|count| count.set(count.get() + 1));
    }

    fn measure_lookups<T>(work: impl FnOnce() -> T) -> (T, usize) {
        ROW_LOOKUPS.with(|count| count.set(0));
        let output = work();
        let lookups = ROW_LOOKUPS.with(Cell::get);
        (output, lookups)
    }

    /// Editor commands refuse duplicates, so the report is checked from a reply:
    /// every claimant's sheet is named and every error kind counts against Apply.
    #[test]
    fn duplicate_start_collision_and_exhausted_rows_are_reported_as_errors() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let project = session.project().unwrap();
        let sheet = project.sheets().next().unwrap();
        let reply = json!({"revision":4,"token":"t","annotation_preview":{
            "rows":[
                {"part_instance":"component-1","sheets":[sheet.target.id()],"locked":false,"current":"R1","proposed":"R1"},
                {"part_instance":"component-2","sheets":[sheet.target.id()],"locked":false,"current":"R1","proposed":"R1"},
                {"part_instance":"component-3","sheets":[sheet.target.id()],"locked":false,"current":"C?","proposed":"C?"},
                {"part_instance":"component-4","sheets":[sheet.target.id()],"locked":true,"current":"D?","proposed":"D?"}],
            "errors":[
                {"code":"duplicate_reference","reference":"R1","part_instances":["component-1","component-2"]},
                {"code":"start_collision","reference":"R100","sheet":sheet.target.id(),"part_instance":"component-3"},
                {"code":"no_available_reference","part_instance":"component-3"}]}});
        let review = review(project, &reply, false, false).unwrap();
        let texts: Vec<_> = review.report.iter().map(|message| (message.kind, message.text.as_str())).collect();
        let name = sheet.name;
        assert_eq!(
            texts,
            [
                (form::Kind::Error, format!("R1 is used by 2 parts · {name}. Rename all but one by hand.").as_str()),
                (form::Kind::Error, format!("{name}: the requested start would use R100, which is already reserved.").as_str()),
                (form::Kind::Error, format!("No free number for C? · {name}.").as_str()),
                (form::Kind::Info, format!("D? · {name} is locked and stays unnumbered.").as_str()),
            ]
        );
        assert_eq!((review.renames, review.errors), (0, 3));
        assert_eq!(status(&review, None, false, false), "Fix the errors listed below before annotating.");
        assert!(super::review(project, &json!({"annotation_preview":{}}), false, false).is_none());
    }

    /// Projecting 4,096-part error replies indexes rows once instead of scanning rows per error,
    /// preserving exact error text and row-order sheet attribution for both exhausted and duplicate sets.
    #[test]
    fn large_error_sets_project_via_indexed_row_lookups_without_quadratic_scans() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let revision = session.revision();
        session.apply(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Power","expected_revision":revision})).unwrap();
        let project = session.project().unwrap();
        let mut sheets = project.sheets();
        let first = sheets.next().unwrap();
        let second = sheets.next().unwrap();
        let (first_id, first_name) = (first.target.id(), first.name);
        let (second_id, second_name) = (second.target.id(), second.name);

        // 4,096 parts with 4,095 `no_available_reference` errors (mirrors Start = 1_000_000 + renumber_unlocked).
        let total = 4096usize;
        let rows: Vec<Value> = (1..=total)
            .map(|n| {
                let reference = format!("R{n}");
                json!({
                    "part_instance": format!("component-{n}"),
                    "sheets": [first_id],
                    "locked": false,
                    "current": reference,
                    "proposed": reference,
                })
            })
            .collect();
        let errors: Vec<Value> = (2..=total).map(|n| json!({"code": "no_available_reference", "part_instance": format!("component-{n}")})).collect();
        let exhausted_reply = json!({"revision": 1, "token": "exhausted", "annotation_preview": {"rows": rows, "errors": errors}});
        let (exhausted, exhausted_lookups) = measure_lookups(|| review(project, &exhausted_reply, true, false).unwrap());
        assert_eq!((exhausted.renames, exhausted.errors, exhausted.report.len()), (0, total - 1, total - 1));
        assert_eq!(exhausted.report[0].text, format!("No free number for R2 · {first_name}."));
        assert_eq!(exhausted.report[total - 2].text, format!("No free number for R{total} · {first_name}."));
        assert_eq!(exhausted_lookups, total - 1);

        // 2,048 `duplicate_reference` errors across 4,096 parts on two sheets, with `part_instances`
        // listed in reverse row order to verify row-order sheet attribution is preserved.
        let pairs = total / 2;
        let mut dup_rows = Vec::with_capacity(total);
        let mut dup_errors = Vec::with_capacity(pairs);
        for pair in 1..=pairs {
            let reference = format!("R{pair}");
            let on_first = format!("component-a-{pair}");
            let on_second = format!("component-b-{pair}");
            dup_rows.push(json!({"part_instance": on_first, "sheets": [first_id], "locked": false, "current": reference, "proposed": reference}));
            dup_rows.push(json!({"part_instance": on_second, "sheets": [second_id], "locked": false, "current": reference, "proposed": reference}));
            dup_errors.push(json!({"code": "duplicate_reference", "reference": reference, "part_instances": [on_second, on_first]}));
        }
        let duplicate_reply = json!({"revision": 2, "token": "dups", "annotation_preview": {"rows": dup_rows, "errors": dup_errors}});
        let (duplicates, duplicate_lookups) = measure_lookups(|| review(project, &duplicate_reply, false, false).unwrap());
        assert_eq!((duplicates.renames, duplicates.errors, duplicates.report.len()), (0, pairs, pairs));
        assert_eq!(duplicates.report[0].text, format!("R1 is used by 2 parts · {first_name}, {second_name}. Rename all but one by hand."));
        assert_eq!(
            duplicates.report[pairs - 1].text,
            format!("R{pairs} is used by 2 parts · {first_name}, {second_name}. Rename all but one by hand.")
        );
        assert_eq!(duplicate_lookups, total);

        // `duplicate_locked_reference` uses the same indexed lookup path and explains unlocking.
        let locked_reply = json!({"revision": 3, "token": "locked", "annotation_preview": {
            "rows": [
                {"part_instance": "component-1", "sheets": [first_id], "locked": true, "current": "R5", "proposed": "R5"},
                {"part_instance": "component-2", "sheets": [second_id], "locked": true, "current": "R5", "proposed": "R5"}
            ],
            "errors": [{"code": "duplicate_locked_reference", "reference": "R5", "part_instances": ["component-2", "component-1"]}]
        }});
        let (locked, locked_lookups) = measure_lookups(|| review(project, &locked_reply, false, true).unwrap());
        assert_eq!((locked.renames, locked.errors, locked_lookups), (0, 1, 2));
        assert_eq!(
            locked.report[0].text,
            format!("R5 is locked on more than one of 2 parts · {first_name}, {second_name}. Unlock all but one before repairing duplicates.")
        );

        let clean_reply = json!({"revision": 4, "token": "clean", "annotation_preview": {
            "rows": [{"part_instance": "component-1", "sheets": [first_id], "locked": false, "current": "R1", "proposed": "R1"}],
            "errors": []
        }});
        let clean = review(project, &clean_reply, false, true).unwrap();
        assert_eq!(clean.report[0].text, "No duplicate designators in this scope.");
    }
}
