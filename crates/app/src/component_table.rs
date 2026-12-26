//! Project-wide component table: one row per physical component from `part.inspect_fields`'s
//! rows, a display-only filter and sort, and a grouped field edit that is previewed and applied
//! through the shared `part.set_fields` command as one undo step.
use crate::{Dialog, PcbApp};
use pcbcraft_chrome::{
    automation, controls,
    library_workspace::{self as tables, ColumnSort, TableEntry},
    properties, shell,
};
use pcbcraft_engine::{
    Project,
    library::parts::PadIds,
    part_instances::{ComponentRow, SET_FIELDS},
    schematic::fields::{self, STANDARD},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Standard fields shown as their own columns, after reference, value and footprint.
const FIXED_FIELDS: [(&str, &str); 3] = [("manufacturer", "Manufacturer"), ("manufacturer_part_number", "Part number"), ("datasheet", "Datasheet")];

/// What one column shows and what a grouped edit of it writes.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Column {
    Reference,
    Value,
    Footprint,
    /// A standard field by stable ID.
    Standard(&'static str),
    /// Other fields grouped by name, case-insensitively: custom fields have their own ID per part.
    Named(String),
}

impl Column {
    fn edit_text<'a>(&self, text: &'a str) -> &'a str {
        match self {
            Self::Reference | Self::Value => text.trim(),
            Self::Standard(_) | Self::Named(_) | Self::Footprint => text,
        }
    }

    /// The grouped edit's field choice. Unlike the label it tells a custom field apart from a
    /// standard column with the same header.
    fn key(&self) -> String {
        match self {
            Self::Reference => "reference".into(),
            Self::Value => "value".into(),
            Self::Footprint => "footprint".into(),
            Self::Standard(id) => format!("field:{id}"),
            Self::Named(name) => format!("named:{}", name.to_lowercase()),
        }
    }

    /// The header text, which is also the field choice's readable name.
    fn label(&self) -> String {
        match self {
            Self::Reference => "Reference".into(),
            Self::Value => "Value".into(),
            Self::Footprint => "Footprint".into(),
            Self::Standard(id) => FIXED_FIELDS.iter().chain(&STANDARD).find(|(key, _)| key == id).map_or(*id, |(_, name)| *name).into(),
            Self::Named(name) => custom_label(name),
        }
    }

    /// The cell text of `row`; an absent field or assignment is empty.
    fn cell<'a>(&self, row: &'a ComponentRow) -> &'a str {
        match self {
            Self::Reference => &row.reference,
            Self::Value => &row.value,
            Self::Footprint => row.footprint.as_ref().map_or("", |footprint| footprint.name.as_str()),
            Self::Standard(id) => row.fields.get(*id).map_or("", |field| field.value.as_str()),
            Self::Named(name) => named(row, name).map_or("", |(_, field)| field.value.as_str()),
        }
    }
}

/// A custom field's readable name, marked when a standard column has the same name so the
/// header, the field choice and the preview tell the two apart.
fn custom_label(name: &str) -> String {
    let lower = name.to_lowercase();
    if FIXED_FIELDS.iter().chain(&STANDARD).any(|(_, label)| label.to_lowercase() == lower) {
        format!("{name} (custom field)")
    } else {
        name.to_owned()
    }
}

/// The custom field of `row` with this name, compared without case the way `columns` groups
/// names and the engine refuses duplicates.
fn named<'a>(row: &'a ComponentRow, name: &str) -> Option<(&'a String, &'a fields::Field)> {
    let name = name.to_lowercase();
    row.fields.iter().find(|(id, field)| !STANDARD.iter().any(|(key, _)| key == id) && field.name.to_lowercase() == name)
}

/// Fixed columns, then the description when any part has one, then every custom field name in
/// natural order. Columns follow the data, never the display order.
fn columns(rows: &[ComponentRow]) -> Vec<Column> {
    let mut columns = vec![Column::Reference, Column::Value, Column::Footprint];
    columns.extend(FIXED_FIELDS.iter().map(|(id, _)| Column::Standard(id)));
    if rows.iter().any(|row| row.fields.contains_key("description")) {
        columns.push(Column::Standard("description"));
    }
    let mut names = BTreeMap::new();
    for (id, field) in rows.iter().flat_map(|row| &row.fields) {
        if !STANDARD.iter().any(|(key, _)| key == id) {
            names.entry(field.name.to_lowercase()).or_insert_with(|| field.name.clone());
        }
    }
    let mut names: Vec<_> = names.into_values().collect();
    names.sort_by(|a, b| pcbcraft_engine::authoring::natural_cmp(a, b));
    columns.extend(names.into_iter().map(Column::Named));
    columns
}

/// An inline draft belongs to a physical part, not a display index. Capture the revision on
/// entry, before the user has had a chance to type over a concurrent edit.
#[derive(Debug)]
struct Draft {
    component: String,
    column: Column,
    value: String,
    revision: u64,
    opening: bool,
    /// A context-menu edit previews the selection instead of committing one cell on Enter.
    selection: bool,
}

enum Operation {
    Set(u64),
    Fill,
    Replace,
    Inline(Draft),
}

#[derive(Debug, PartialEq)]
struct Inputs {
    selected: Vec<String>,
    anchor: Option<String>,
    filter: String,
    field: String,
    value: String,
    footprint: String,
    find: String,
    replacement: String,
}

/// A dry-run reply held for review, with the exact rows and revision Apply submits and the
/// inputs it was made from.
#[derive(Debug)]
struct Preview {
    edits: Value,
    revision: u64,
    changes: Vec<Value>,
    inputs: Inputs,
}

/// Table state owned by the open dialog. Filter, sort and selection never touch the project.
#[derive(Debug, Default)]
pub(super) struct Table {
    filter: String,
    sort: ColumnSort,
    selected: BTreeSet<String>,
    anchor: Option<String>,
    field: String,
    value: String,
    footprint: String,
    find: String,
    replacement: String,
    last_cell: Option<egui::Id>,
    draft: Option<Draft>,
    preview: Option<Preview>,
    error: Option<String>,
}

/// Whether any shown cell contains every space-separated word of `filter`, ignoring case.
fn matches(row: &ComponentRow, columns: &[Column], filter: &str) -> bool {
    filter.split_whitespace().all(|word| {
        let word = word.to_lowercase();
        columns.iter().any(|column| column.cell(row).to_lowercase().contains(&word))
    })
}

/// A footprint choice's key in the edit dropdown.
fn footprint_key(library: &str, id: &str, revision: u32) -> String {
    format!("{library}/{id}/{revision}")
}

/// Readable text of one changed field for the preview: a field's value, a package's name or
/// address, or "(none)" when absent.
fn change_text(value: &Value) -> String {
    match value {
        Value::Null => "(none)".into(),
        Value::String(text) => text.clone(),
        Value::Object(object) if object.contains_key("definition") => format!(
            "{} / {} r{}",
            object.get("library").and_then(Value::as_str).unwrap_or_default(),
            object.get("definition").and_then(Value::as_str).unwrap_or_default(),
            object.get("definition_revision").map(Value::to_string).unwrap_or_default()
        ),
        Value::Object(object) => object.get("value").and_then(Value::as_str).unwrap_or_default().to_owned(),
        other => other.to_string(),
    }
}

/// The preview's name for a changed field: its own name when it carries one, marked as a
/// column header is for a custom field named like a standard one.
fn change_field(change: &Value) -> String {
    let field = change["field"].as_str().unwrap_or_default();
    let named = [&change["new"], &change["old"]].into_iter().find_map(|value| value.get("name").and_then(Value::as_str));
    match (field, named) {
        ("reference", _) => "Reference".into(),
        ("value", _) => "Value".into(),
        ("footprint", _) => "Footprint".into(),
        (id, Some(name)) if !STANDARD.iter().any(|(key, _)| *key == id) => custom_label(name),
        (_, Some(name)) => name.into(),
        (id, None) => id.into(),
    }
}

impl Table {
    #[cfg(test)]
    pub(super) fn clear_error(&mut self) {
        self.error = None;
    }

    fn replacement_toolbar(&mut self, ui: &mut egui::Ui, shown: usize) -> bool {
        let mut preview = false;
        controls::named_collapsing_unindented(
            ui,
            "component_table_replace",
            &format!("Find and Replace · All shown rows ({shown}), regardless of selection"),
            true,
            None,
            crate::dialog_target!("component_table", "toggle_replace").into(),
            |ui| {
                let height = pcbcraft_chrome::Tokens::get().control_height;
                ui.spacing_mut().interact_size.y = height;
                ui.horizontal_wrapped(|ui| {
                    for (label, text, handle) in [
                        ("Find", &mut self.find, crate::dialog_target!("component_table", "find")),
                        ("Replace with", &mut self.replacement, crate::dialog_target!("component_table", "replace")),
                    ] {
                        let label = ui.label(label);
                        ui.allocate_ui_with_layout(egui::vec2(200., height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let response = controls::text(ui, text).labelled_by(label.id);
                            automation::publish(ui, &response, handle);
                        });
                    }
                    preview = controls::enabled_button(ui, !self.find.is_empty() && shown > 0, "Preview replacements in shown rows").clicked();
                });
            },
        );
        preview
    }

    /// The inputs a preview of `targets` is made from now.
    fn inputs(&self, targets: &[&ComponentRow]) -> Inputs {
        Inputs {
            selected: targets.iter().map(|row| row.component.clone()).collect(),
            anchor: self.anchor.clone(),
            filter: self.filter.clone(),
            field: self.field.clone(),
            value: self.value.clone(),
            footprint: self.footprint.clone(),
            find: self.find.clone(),
            replacement: self.replacement.clone(),
        }
    }

    fn anchor_row<'a>(&self, targets: &[&'a ComponentRow]) -> Option<&'a ComponentRow> {
        targets.iter().copied().find(|row| self.anchor.as_ref() == Some(&row.component))
    }

    fn proposals<'a>(
        &self,
        operation: &Operation,
        column: &Column,
        shown: &[&'a ComponentRow],
        targets: &[&'a ComponentRow],
    ) -> Vec<(&'a ComponentRow, String)> {
        match operation {
            Operation::Set(_) => targets.iter().map(|&row| (row, self.value.clone())).collect(),
            Operation::Inline(draft) => {
                shown.iter().copied().find(|row| row.component == draft.component).map(|row| (row, draft.value.clone())).into_iter().collect()
            }
            Operation::Fill => {
                let Some(anchor) = self.anchor_row(targets) else { return Vec::new() };
                let value = column.cell(anchor);
                targets.iter().copied().filter(|row| column.cell(row) != value).map(|row| (row, value.to_owned())).collect()
            }
            Operation::Replace => shown
                .iter()
                .copied()
                .filter_map(|row| {
                    let old = column.cell(row);
                    if !old.contains(&self.find) {
                        return None;
                    }
                    let new = old.replace(&self.find, &self.replacement);
                    (column.edit_text(&new) != old).then_some((row, new))
                })
                .collect(),
        }
    }

    /// Build one `part.set_fields` row per target using that row's proposed text.
    /// An empty value removes a field; a footprint keeps a row's saved mapping and unconnected pads
    /// for the same package, else takes the catalog default mapping or matching terminal and pad
    /// numbers, and the engine judges whether that mapping fits.
    fn edits(&self, project: &Project, rows: &[(&ComponentRow, String)], column: &Column) -> Result<Vec<Value>, String> {
        let footprint = match column {
            Column::Footprint => Some(
                project
                    .footprint_catalog()
                    .into_iter()
                    .find(|d| footprint_key(&d.library, &d.id, d.revision) == self.footprint)
                    .ok_or("Choose a footprint to assign.")?,
            ),
            _ => None,
        };
        rows.iter()
            .map(|(row, text)| {
                let value = column.edit_text(text);
                let mut edit = json!({"component": row.component});
                match column {
                    Column::Reference => edit["reference"] = json!(value),
                    Column::Value => edit["value"] = json!(value),
                    Column::Footprint => {
                        let definition = footprint.as_ref().ok_or("Choose a footprint to assign.")?;
                        // A reused saved mapping is only valid with the pads it leaves unconnected.
                        let (mapping, unconnected) = project.default_footprint_choice(&row.component, definition).unwrap_or_else(|| {
                            let numbers = project
                                .components()
                                .find(|part| part.id() == row.component)
                                .map(|part| {
                                    part.definition.pins().iter().map(|pin| (pin.number.clone(), PadIds::from(pin.number.as_str()))).collect()
                                })
                                .unwrap_or_default();
                            (numbers, Vec::new())
                        });
                        edit["footprint"] = json!({"library":definition.library,"definition":definition.id,
                            "definition_revision":definition.revision,"mapping":mapping,"unconnected_pads":unconnected});
                    }
                    Column::Standard(id) => {
                        let name = row
                            .fields
                            .get(*id)
                            .map_or_else(|| STANDARD.iter().find(|(key, _)| key == id).map_or(*id, |(_, n)| *n).to_owned(), |f| f.name.clone());
                        let id = (*id).to_owned();
                        edit["fields"] = json!({id: (!value.is_empty()).then(|| json!({"name": name, "value": value}))});
                    }
                    Column::Named(name) => match named(row, name) {
                        Some((id, field)) => edit["fields"] = json!({id: (!value.is_empty()).then(|| json!({"name": field.name, "value": value}))}),
                        None if !value.is_empty() => {
                            let id = fields::new_id()?;
                            edit["fields"] = json!({id: {"name": name, "value": value}});
                        }
                        None => {}
                    },
                }
                Ok(edit)
            })
            .collect()
    }
}

/// Apply a row click to the shown rows' `keys`: plain selects one row, Ctrl/Command toggles it,
/// and Shift selects the shown rows between the last clicked row and this one.
pub(super) fn click(selected: &mut BTreeSet<String>, anchor: &mut Option<String>, keys: &[&str], index: usize, modifiers: egui::Modifiers) {
    let Some(key) = keys.get(index).map(|key| (*key).to_owned()) else { return };
    let from = anchor.as_ref().and_then(|anchor| keys.iter().position(|key| key == anchor));
    if let (true, Some(from)) = (modifiers.shift, from) {
        *selected = keys[from.min(index)..=from.max(index)].iter().map(|key| (*key).to_owned()).collect();
        return;
    }
    if modifiers.command {
        if !selected.remove(&key) {
            selected.insert(key.clone());
        }
    } else {
        *selected = BTreeSet::from([key.clone()]);
    }
    *anchor = Some(key);
}

/// Name the component a refusal starts with by its reference; the engine names it by its id.
fn refusal(error: &str, rows: &[ComponentRow]) -> String {
    let named =
        error.split_once(": ").and_then(|(id, rest)| rows.iter().find(|row| row.component == id).map(|row| format!("{}: {rest}", row.reference)));
    named.unwrap_or_else(|| error.to_owned())
}

impl PcbApp {
    /// Open the table over the current project; nothing is captured until a preview.
    pub(super) fn open_component_table(&mut self) {
        if self.session.project().is_some() {
            self.dialog = Dialog::ComponentTable(Box::default());
        }
    }

    /// Draw the table and its grouped edit. A preview is a dry run of the exact rows Apply sends;
    /// Apply carries the preview's revision, so an edit made elsewhere since is refused, and the
    /// engine's refusals show as they are. Rows the filter hides are never edited.
    pub(super) fn component_table_dialog(&mut self, ctx: &egui::Context, mut table: Box<Table>) {
        let Some(project) = self.session.snapshot() else { return };
        let rows = project.component_rows();
        let columns = columns(&rows);
        let mut shown: Vec<&ComponentRow> = Vec::new();
        let mut targets: Vec<&ComponentRow> = Vec::new();
        let headers: Vec<String> = columns.iter().map(Column::label).collect();
        let header_refs: Vec<_> = headers.iter().map(|s| (s.as_str(), 1.)).collect();
        let keys: Vec<String> = columns.iter().map(Column::key).collect();
        if !keys.contains(&table.field) {
            table.field = Column::Value.key();
        }
        let mut preview = None;
        let (mut apply, mut cancel, mut close) = (false, false, false);
        let mut clicked = None;
        let mut begin = None;
        let mut editing = false;
        let revision = self.session.revision();
        if table.draft.is_some() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            table.draft = None;
        }
        let closing = shell::dialog_width(ctx, "component_table", "Component fields", 1040., |ui| {
            controls::search(ui, ui.make_persistent_id("component_table_filter"), &mut table.filter, "Filter components", "Filter components");
            // Use the post-search filter for both the proposed edits and the preview's input snapshot.
            shown = rows.iter().filter(|row| matches(row, &columns, &table.filter)).collect();
            table.sort.apply(&mut shown, |row, column| columns.get(column).map_or("", |c| c.cell(row)));
            targets = shown.iter().copied().filter(|row| table.selected.contains(&row.component)).collect();
            if table.preview.as_ref().is_some_and(|review| review.inputs != table.inputs(&targets)) {
                table.preview = None;
            }
            let entries: Vec<TableEntry> = shown
                .iter()
                .map(|row| TableEntry {
                    key: row.component.clone(),
                    cells: columns.iter().map(|column| column.cell(row).to_owned()).collect(),
                    selected: table.selected.contains(&row.component),
                    branch: None,
                    nested: false,
                })
                .collect();
            ui.label(format!("{} components · {} shown · {} selected", rows.len(), shown.len(), targets.len()));
            let active_row = table.draft.as_ref().and_then(|draft| shown.iter().position(|row| row.component == draft.component));
            let can_fill = targets.len() > 1 && table.anchor_row(&targets).is_some();
            let menu = [
                tables::RowMenuItem { key: "fill", label: "Fill down", shortcut: "", separated: false, enabled: can_fill, danger: false },
                tables::RowMenuItem { key: "set", label: "Set value for selection", shortcut: "", separated: false, enabled: true, danger: false },
            ];
            let row_click = tables::sortable_table_with_cells(
                ui,
                "component_table",
                &header_refs,
                &mut table.sort,
                &entries,
                ("No matching components", 360., active_row),
                |ui, index, col| {
                    let row = shown[index];
                    let column = &columns[col];
                    if *column == Column::Footprint {
                        return false;
                    }
                    let handle = format!("component_table/{}/{}", row.component, keys[col]);
                    if let Some(draft) = &mut table.draft
                        && draft.component == row.component
                        && draft.column == *column
                    {
                        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let response = tables::cell_field(ui, &mut draft.value, std::mem::take(&mut draft.opening), &handle);
                        // Widget focus survives switching applications, unlike Response::has_focus.
                        editing = ctx.memory(|memory| memory.has_focus(response.id));
                        if (editing || response.lost_focus()) && enter {
                            preview = table.draft.take().map(|draft| {
                                if draft.selection {
                                    table.value = draft.value;
                                    table.field = draft.column.key();
                                    Operation::Set(draft.revision)
                                } else {
                                    Operation::Inline(draft)
                                }
                            });
                        }
                        return true;
                    }
                    let response = ui.interact(ui.max_rect(), ui.make_persistent_id((&handle, "select")), egui::Sense::click());
                    let action = if entries[index].selected {
                        tables::row_context_menu(ui, &response, "component_table", &format!("{}/{}", row.component, keys[col]), &menu)
                    } else {
                        None
                    };
                    automation::publish(ui, &response, handle);
                    let enter = response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    // egui counts rapid clicks even when they land on different cells. A fast
                    // Shift/Ctrl selection must not start an editor on the second row.
                    let modifiers = ui.input(|i| i.modifiers);
                    let double = response.double_clicked() && table.last_cell == Some(response.id) && !modifiers.shift && !modifiers.command;
                    if action.is_some() {
                        table.field.clone_from(&keys[col]);
                    }
                    if action == Some(0) {
                        preview = Some(Operation::Fill);
                    } else if action == Some(1) || double || enter {
                        begin = Some(Draft {
                            component: row.component.clone(),
                            column: column.clone(),
                            value: column.cell(row).to_owned(),
                            revision,
                            opening: true,
                            selection: action == Some(1),
                        });
                    } else if response.clicked() {
                        response.request_focus();
                        table.last_cell = Some(response.id);
                        clicked = Some((index, modifiers));
                        if !modifiers.shift && *column != Column::Reference {
                            table.field.clone_from(&keys[col]);
                        }
                    }
                    false
                },
            );
            if let Some(index) = row_click
                && clicked.is_none()
                && begin.is_none()
                && !editing
            {
                clicked = Some((index, ui.input(|i| i.modifiers)));
            }
            if table.draft.as_ref().is_some_and(|draft| draft.selection) {
                ui.label(format!("Enter to preview changes to {} selected rows · Escape to cancel", targets.len()));
            }
            let options: Vec<(&str, String)> = keys.iter().zip(&headers).map(|(key, label)| (key.as_str(), label.clone())).collect();
            properties::choice(ui, "Field", "component_table_field", &mut table.field, &options);
            if table.field == Column::Footprint.key() {
                let catalog = project.footprint_catalog();
                let keys: Vec<String> = catalog.iter().map(|d| footprint_key(&d.library, &d.id, d.revision)).collect();
                let footprints: Vec<(&str, String)> = catalog
                    .iter()
                    .zip(&keys)
                    .map(|(d, key)| (key.as_str(), format!("{} · {} / {} r{}", d.name, d.library, d.id, d.revision)))
                    .collect();
                properties::choice(ui, "Footprint", "component_table_footprint", &mut table.footprint, &footprints);
            } else {
                ui.horizontal(|ui| {
                    let label = ui.label("New value");
                    controls::text(ui, &mut table.value).labelled_by(label.id);
                });
            }
            ui.horizontal(|ui| {
                if controls::enabled_button(ui, !targets.is_empty(), format!("Preview change to {} selected", targets.len())).clicked() {
                    preview = Some(Operation::Set(revision));
                }
                if table.field != Column::Footprint.key() {
                    let anchor = table.anchor_row(&targets);
                    if controls::enabled_button(ui, can_fill, "Preview fill-down").clicked() {
                        preview = Some(Operation::Fill);
                    }
                    if let Some(row) = anchor {
                        ui.label(format!("From {} in the chosen field", row.reference));
                    }
                }
            });
            if table.field != Column::Footprint.key() && table.replacement_toolbar(ui, shown.len()) {
                preview = Some(Operation::Replace);
            }
            if let Some(error) = &table.error {
                ui.label(shell::error(refusal(error, &rows)));
            }
            if let Some(review) = &table.preview {
                if review.changes.is_empty() {
                    ui.label("The selected components already have this value.");
                } else {
                    let changes: Vec<TableEntry> = review
                        .changes
                        .iter()
                        .enumerate()
                        .map(|(index, change)| TableEntry {
                            key: index.to_string(),
                            cells: vec![
                                change["reference"].as_str().unwrap_or_default().to_owned(),
                                change_field(change),
                                change_text(&change["old"]),
                                change_text(&change["new"]),
                            ],
                            selected: false,
                            branch: None,
                            nested: false,
                        })
                        .collect();
                    ui.label(format!("{} field changes on {} components", changes.len(), review.edits.as_array().map_or(0, Vec::len)));
                    ui.allocate_ui(egui::vec2(ui.available_width(), 180.), |ui| {
                        tables::table(ui, &["Component", "Field", "Old", "New"], &changes, |_| {})
                    });
                }
                ui.horizontal(|ui| {
                    apply = controls::enabled_button(ui, !review.changes.is_empty(), "Apply").clicked();
                    cancel = controls::button(ui, "Cancel").clicked();
                });
            }
            close = controls::named_button(ui, true, "Close", crate::dialog_target!("component_table", "close")).clicked();
        });
        if !editing {
            table.draft = None;
        }
        if let Some(draft) = begin {
            table.draft = Some(draft);
            table.error = None;
            table.preview = None;
            ctx.request_repaint();
        }
        if cancel || clicked.is_some() || table.preview.as_ref().is_some_and(|review| review.inputs != table.inputs(&targets)) {
            table.preview = None;
        }
        if let Some((index, modifiers)) = clicked {
            let keys: Vec<&str> = shown.iter().map(|row| row.component.as_str()).collect();
            click(&mut table.selected, &mut table.anchor, &keys, index, modifiers);
        }
        if let Some(operation) = preview {
            table.preview = None;
            table.error = None;
            let (column, revision) = match &operation {
                Operation::Inline(draft) => (&draft.column, draft.revision),
                _ => {
                    let revision = if let Operation::Set(start) = &operation { *start } else { revision };
                    (columns.iter().find(|column| column.key() == table.field).unwrap_or(&Column::Value), revision)
                }
            };
            let proposals = table.proposals(&operation, column, &shown, &targets);
            match table.edits(&project, &proposals, column) {
                Ok(edits) if edits.is_empty() => table.error = Some("No matching changes.".into()),
                Ok(edits) => {
                    let params = json!({"edits": edits, "dry_run": true, "expected_revision": revision});
                    match self.session.execute(SET_FIELDS, &params) {
                        Ok(reply) => {
                            let changes = reply["changes"].as_array().cloned().unwrap_or_default();
                            apply = matches!(operation, Operation::Inline(_));
                            if !apply || !changes.is_empty() {
                                table.preview = Some(Preview { edits: params["edits"].clone(), revision, changes, inputs: table.inputs(&targets) });
                            }
                        }
                        Err(error) => {
                            table.error = Some(error.to_string());
                            if let Operation::Inline(mut draft) = operation {
                                // Enter surrendered focus. Reopen the same draft without rebasing its revision.
                                draft.opening = true;
                                table.draft = Some(draft);
                                ctx.request_repaint();
                            }
                        }
                    }
                }
                Err(error) => table.error = Some(error),
            }
        }
        if apply && let Some(review) = table.preview.take() {
            self.run(SET_FIELDS, &json!({"edits": review.edits, "expected_revision": review.revision}));
            table.error = self.message.take();
        }
        if !close && !closing {
            self.dialog = Dialog::ComponentTable(table);
        }
    }
}
