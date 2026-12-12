//! The live BOM view from Analyze > Reports in both design workspaces. It reads `project.bom`
//! from the schematic on every frame, so no board is needed and schematic edits appear at once:
//! per part or grouped, grouped by designator-prefix category with counts and numeric field
//! subtotals and totals (or flat), for Base or one assembly variant, sortable like the component
//! fields table. It saves the same table as a CSV, TSV, XLSX or HTML file, and, when a board
//! exists, the BOM and placement ZIP, whose placement file can apply one of the board's adopted
//! assembly profiles. Every file is captured from one engine snapshot and saved through the board
//! output export slot.
use crate::{Dialog, PcbApp, board_outputs, editor_view::Workspace};
use pcbcraft_chrome::{
    controls,
    library_workspace::{self as tables, ColumnSort, TableEntry},
    properties, shell,
    workspace::{RibbonTool, ToolIcon},
};
use pcbcraft_engine::{
    BOM, Project,
    board::{
        assembly::{
            archive_name,
            bom::{BomCategory, BomView, FieldTotal},
        },
        view::BoardTarget,
    },
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The tool's description, which is also its accessible name.
pub(super) const BOM_DESCRIPTION: &str = "Show the bill of materials and export it";

/// File formats offered by the table, as (engine key, label).
const FORMATS: [(&str, &str); 4] = [("csv", "CSV"), ("tsv", "TSV"), ("xlsx", "Excel (XLSX)"), ("html", "HTML")];

/// Table state owned by the open dialog and kept for the session when it closes. The build, row
/// mode, category grouping, collapsed sections, format, profile and sort never touch the project.
#[derive(Clone, Debug)]
pub(super) struct Table {
    /// Base (empty) or a variant ID.
    build: String,
    /// Generic placement rows (empty) or the ID of an assembly profile the board adopts.
    profile: String,
    /// `parts` or `grouped`.
    rows: String,
    /// `categories` (grouped by designator prefix) or `flat`.
    view: String,
    /// Collapsed category keys when `view == "categories"`.
    collapsed: BTreeSet<String>,
    format: String,
    sort: ColumnSort,
}

impl Default for Table {
    fn default() -> Self {
        Self {
            build: String::new(),
            profile: String::new(),
            rows: "parts".into(),
            view: "categories".into(),
            collapsed: BTreeSet::new(),
            format: "csv".into(),
            sort: ColumnSort::default(),
        }
    }
}

impl Table {
    /// The engine parameters of the shown table: the row mode and the build, null for Base.
    fn params(&self) -> Value {
        let variant = (!self.build.is_empty()).then(|| self.build.clone());
        json!({"grouped": self.rows == "grouped", "variant": variant})
    }
}

impl PcbApp {
    /// The board a BOM describes: the active PCB view's board, otherwise the project's board.
    pub(super) fn bom_board(&self) -> Option<BoardTarget> {
        let active = &self.views.active;
        let shown = (active.workspace == Workspace::Board && active.definition.is_none()).then_some(active.board.target).flatten();
        shown.or_else(|| self.session.project()?.board_target())
    }

    /// Whether the BOM table can open: a project is open. No board is needed.
    pub(super) fn bom_export_enabled(&self) -> bool {
        self.session.available(BOM)
    }

    /// The BOM tool of the PCB Analyze tab, matching the schematic ribbon's.
    pub(super) fn bom_tool(&self) -> RibbonTool<'static> {
        RibbonTool {
            icon: ToolIcon::Bom,
            label: "BOM",
            description: BOM_DESCRIPTION,
            shortcut: "",
            enabled: self.bom_export_enabled(),
            active: false,
            menu_check: None,
        }
    }

    /// Open the BOM table with the choices it had when last closed, at first Base, per part, CSV.
    pub(super) fn open_bom(&mut self) {
        if self.bom_export_enabled() {
            self.dialog = Dialog::Bom(Box::new(self.bom_table.clone()));
        }
    }

    /// Whether a file or ZIP can be saved now: no save, export or project action is running.
    fn bom_save_idle(&self) -> bool {
        !self.fabrication_exports.busy() && !self.files.busy() && !self.project_action_pending()
    }

    /// Draw the table and its exports. A variant the engine refuses (one with choices for
    /// deleted parts) shows the refusal instead of rows.
    pub(super) fn bom_dialog(&mut self, ctx: &egui::Context, mut table: Box<Table>) {
        let Some(project) = self.session.snapshot() else { return };
        let mut builds = vec![(String::new(), "Base".to_owned())];
        builds.extend(project.assembly_variants().iter().map(|variant| (variant.id.to_string(), variant.name.clone())));
        if !builds.iter().any(|(id, _)| *id == table.build) {
            table.build.clear();
        }
        let profiles = profile_choices(&project, self.bom_board());
        if !profiles.iter().any(|(id, _)| *id == table.profile) {
            table.profile.clear();
        }
        let reply = self.session.bom_view(&table.params());
        let (headers, entries, toggle_keys) = match &reply {
            Ok(view) => {
                let (entries, toggle_keys) = build_entries(view, &table);
                (view.columns.clone(), entries, toggle_keys)
            }
            Err(_) => (Vec::new(), Vec::new(), Vec::new()),
        };
        let header_refs: Vec<&str> = headers.iter().map(String::as_str).collect();
        let build_options: Vec<(&str, String)> = builds.iter().map(|(id, name)| (id.as_str(), name.clone())).collect();
        let profile_options: Vec<(&str, String)> = profiles.iter().map(|(id, name)| (id.as_str(), name.clone())).collect();
        let row_options = [("parts", "Per part".to_owned()), ("grouped", "Grouped".to_owned())];
        let view_options = [("categories", "By prefix".to_owned()), ("flat", "Flat".to_owned())];
        let format_options: Vec<(&str, String)> = FORMATS.iter().map(|(key, label)| (*key, (*label).to_owned())).collect();
        let (idle, board) = (self.bom_save_idle(), self.bom_board().is_some());
        let (mut export, mut assembly, mut close) = (false, false, false);
        let mut clicked = None;
        let closing = shell::dialog_width(ctx, "bom", "Bill of materials", 1040., |ui| {
            properties::named_choice(ui, "Build", "bom_build", &mut table.build, &build_options, crate::dialog_target!("bom", "build"));
            properties::named_choice(ui, "Rows", "bom_rows", &mut table.rows, &row_options, crate::dialog_target!("bom", "rows"));
            properties::named_choice(ui, "Categories", "bom_categories", &mut table.view, &view_options, crate::dialog_target!("bom", "categories"));
            match &reply {
                Ok(view) => {
                    ui.label(format!("{} rows · {} parts", view.totals.row_count, view.totals.quantity));
                }
                Err(error) => {
                    ui.label(shell::error(error.to_string()));
                }
            }
            clicked = tables::sortable_table(ui, "bom_table", &header_refs, &mut table.sort, &entries, "No parts", 360.);
            if let Ok(view) = &reply
                && !view.totals.fields.is_empty()
            {
                ui.label(totals_summary(&view.totals.fields));
            }
            properties::named_choice(ui, "Format", "bom_format", &mut table.format, &format_options, crate::dialog_target!("bom", "format"));
            if board {
                properties::named_choice(ui, "Profile", "bom_profile", &mut table.profile, &profile_options, crate::dialog_target!("bom", "profile"));
            }
            ui.horizontal(|ui| {
                export = controls::named_button(ui, idle && reply.is_ok(), "Export file", crate::dialog_target!("bom", "export")).clicked();
                assembly = controls::named_button(ui, idle && board, "Export assembly ZIP", crate::dialog_target!("bom", "assembly")).clicked();
            });
            close = controls::named_button(ui, true, "Close", crate::dialog_target!("bom", "close")).clicked();
        });
        if let Some(Some(category)) = clicked.and_then(|index| toggle_keys.get(index))
            && !table.collapsed.remove(category)
        {
            table.collapsed.insert(category.clone());
        }
        if export {
            self.message = self.start_bom_file(ctx, &table).err();
        }
        if assembly {
            self.message = self.start_bom_export(ctx, &table.build, &table.profile).err();
        }
        if close || closing {
            self.bom_table = *table;
        } else {
            self.dialog = Dialog::Bom(table);
        }
    }

    /// Capture the shown table in the chosen format and start its save.
    fn start_bom_file(&mut self, ctx: &egui::Context, table: &Table) -> Result<(), String> {
        let mut params = table.params();
        params["format"] = json!(table.format);
        let file = self.session.export_bom(&params).map_err(|error| error.to_string())?;
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.file_notice = None;
        self.fabrication_exports.start_file(ctx, board_outputs::Kind::Bom, file.name, file.bytes, directory)
    }

    /// Capture the BOM and placement ZIP of Base (an empty `build`) or a variant and start its
    /// save, or return why the board cannot be exported. A nonempty `profile` names the adopted
    /// assembly profile whose corrections the placement file applies; empty writes generic rows.
    fn start_bom_export(&mut self, ctx: &egui::Context, build: &str, profile: &str) -> Result<(), String> {
        let board = self.bom_board().ok_or("Create a board before exporting the placement file.")?;
        let project = self.session.project().ok_or("Open a project first.")?;
        let variant = project.assembly_variants().iter().find(|variant| variant.id.to_string() == build).map(|variant| variant.name.clone());
        let mut params = json!({"board": board.board, "variant": variant.as_ref().map(|_| build)});
        if !profile.is_empty() {
            params["assembly_profile"] = json!(profile);
        }
        let archive = self.session.export_assembly_archive(&params).map_err(|error| error.to_string())?;
        let project = self.session.project().map(|project| project.name.clone()).unwrap_or_default();
        let name = archive_name(&project, variant.as_deref());
        let source = board_outputs::Source { board, opening: self.session.history_root_revision(), kind: board_outputs::Kind::Assembly };
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.file_notice = None;
        self.fabrication_exports.start(ctx, source, name, archive, directory)
    }
}

/// The placement profile choices: generic rows (an empty ID), then each assembly profile the
/// board adopts, labelled with its name and adopted revision. No board offers only generic rows.
fn profile_choices(project: &Project, board: Option<BoardTarget>) -> Vec<(String, String)> {
    let mut choices = vec![(String::new(), "None (generic rows)".to_owned())];
    let Some(view) = board.and_then(|board| project.board_view(board)) else { return choices };
    for adoption in view.assembly_profiles() {
        if let Some(profile) = project.assembly_profiles().get(adoption) {
            choices.push((adoption.profile.to_string(), format!("{} (revision {})", profile.content.name, adoption.revision)));
        }
    }
    choices
}

/// Stable key for a category header row, distinct for prefix categories and the catch-all.
fn category_key(category: &BomCategory) -> String {
    format!("category:{}:{}", if category.catch_all { "other" } else { "prefix" }, category.category)
}

/// Label for a category header row: the category name and its row count.
fn category_label(category: &BomCategory) -> String {
    let unit = if category.row_count == 1 { "row" } else { "rows" };
    format!("{} ({} {unit})", category.category, category.row_count)
}

/// Build the table entries and optional category toggle key per display row.
fn build_entries(view: &BomView, table: &Table) -> (Vec<TableEntry>, Vec<Option<String>>) {
    if table.view == "flat" {
        let mut rows: Vec<(usize, &[String])> = view.rows.iter().enumerate().map(|(index, cells)| (index, cells.as_slice())).collect();
        table.sort.apply(&mut rows, |(_, cells), column| cells.get(column).map_or("", String::as_str));
        let entries = rows
            .into_iter()
            .map(|(index, cells)| TableEntry { key: format!("row:{index}"), cells: cells.to_vec(), selected: false, branch: None, nested: false })
            .collect::<Vec<_>>();
        let toggles = vec![None; entries.len()];
        return (entries, toggles);
    }

    let mut entries = Vec::new();
    let mut toggles = Vec::new();
    for category in &view.categories {
        let key = category_key(category);
        let expanded = !table.collapsed.contains(&key);
        let mut cells = vec![String::new(); view.columns.len()];
        if let Some(first) = cells.first_mut() {
            *first = category_label(category);
        }
        for (column, header) in view.columns.iter().enumerate() {
            if let Some(subtotal) = category.subtotals.get(header) {
                cells[column] = subtotal.value.clone();
            }
        }
        if cells.len() > 1
            && let Some(last) = cells.last_mut()
        {
            *last = category.quantity.to_string();
        }
        entries.push(TableEntry { key: key.clone(), cells, selected: false, branch: Some(expanded), nested: false });
        toggles.push(Some(key));
        if expanded {
            let mut rows: Vec<(usize, &[String])> = category.rows.iter().map(|&index| (index, view.rows[index].as_slice())).collect();
            table.sort.apply(&mut rows, |(_, cells), column| cells.get(column).map_or("", String::as_str));
            for (index, cells) in rows {
                entries.push(TableEntry { key: format!("row:{index}"), cells: cells.to_vec(), selected: false, branch: None, nested: true });
                toggles.push(None);
            }
        }
    }
    if !view.rows.is_empty() && !view.totals.fields.is_empty() {
        let mut cells = vec![String::new(); view.columns.len()];
        if let Some(first) = cells.first_mut() {
            *first = "Total".into();
        }
        for (column, header) in view.columns.iter().enumerate() {
            if let Some(total) = view.totals.fields.get(header) {
                cells[column] = total.value.clone();
            }
        }
        if cells.len() > 1
            && let Some(last) = cells.last_mut()
        {
            *last = view.totals.quantity.to_string();
        }
        entries.push(TableEntry { key: "bom:total".into(), cells, selected: false, branch: None, nested: false });
        toggles.push(None);
    }
    (entries, toggles)
}

/// One-line summary of grand totals for all numeric custom fields, always visible below the table.
fn totals_summary(fields: &BTreeMap<String, FieldTotal>) -> String {
    let parts: Vec<String> =
        fields
            .iter()
            .map(|(header, total)| {
                if total.missing > 0 {
                    format!("{header}: {} ({} missing)", total.value, total.missing)
                } else {
                    format!("{header}: {}", total.value)
                }
            })
            .collect();
    format!("Totals · {}", parts.join(" · "))
}
