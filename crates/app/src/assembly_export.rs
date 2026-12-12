//! The BOM table from Analyze > Reports in both design workspaces. It shows the engine's
//! `project.bom` rows from the schematic, so no board is needed: per part or grouped, for Base
//! or one assembly variant, sortable like the component fields table. It saves the same table
//! as a CSV, TSV, XLSX or HTML file, and, when a board exists, configures the placement file's
//! recipe, assembly profile, column order and custom titles with a live preview of the first
//! rows before saving the BOM and placement ZIP. Every file is captured from one engine snapshot
//! and saved through the board output export slot.
use crate::{Dialog, PcbApp, board_outputs, editor_view::Workspace};
use pcbcraft_chrome::{
    controls,
    library_workspace::{self as tables, ColumnSort, TableEntry},
    properties, shell,
    workspace::{RibbonTool, ToolIcon},
};
use pcbcraft_engine::{
    BOM, EXPORT_ASSEMBLY, Project, SessionScope,
    board::{
        assembly::{PlacementColumn, PlacementField, archive_name, archive_name_for_recipe, validate_placement_columns},
        output_recipe::{Recipe, SET_OUTPUT_RECIPE},
        view::BoardTarget,
    },
};
use serde_json::{Value, json};

/// The tool's description, which is also its accessible name.
pub(super) const BOM_DESCRIPTION: &str = "Show the bill of materials and export it";

/// File formats offered by the table, as (engine key, label).
const FORMATS: [(&str, &str); 4] = [("csv", "CSV"), ("tsv", "TSV"), ("xlsx", "Excel (XLSX)"), ("html", "HTML")];

/// One editable column row in the placement CSV layout editor.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ColumnRow {
    field: PlacementField,
    enabled: bool,
    /// Custom CSV column header; empty uses `field.default_title()`.
    title: String,
}

impl ColumnRow {
    fn defaults() -> Vec<Self> {
        PlacementField::ALL.into_iter().map(|field| Self { field, enabled: true, title: String::new() }).collect()
    }

    fn from_layout(layout: Option<&[PlacementColumn]>) -> Vec<Self> {
        let Some(layout) = layout else { return Self::defaults() };
        let mut rows: Vec<Self> =
            layout.iter().map(|column| Self { field: column.field, enabled: true, title: column.title.clone().unwrap_or_default() }).collect();
        for field in PlacementField::ALL {
            if !rows.iter().any(|row| row.field == field) {
                rows.push(Self { field, enabled: false, title: String::new() });
            }
        }
        rows
    }
}

/// Table state owned by the open dialog and kept for the session when it closes. The build, row
/// mode, format, recipe, profile, column layout and sort never touch the project until saved to
/// a recipe explicitly.
#[derive(Clone, Debug)]
pub(super) struct Table {
    /// Base (empty) or a variant ID.
    build: String,
    /// No recipe (empty) or the ID of a saved output recipe for this board.
    recipe: String,
    /// The recipe whose column layout was last loaded into `columns`.
    loaded_recipe: String,
    /// Generic placement rows (empty) or the ID of an assembly profile the board adopts.
    profile: String,
    /// Editable placement CSV columns: enabled state, order and optional custom titles.
    columns: Vec<ColumnRow>,
    /// `parts` or `grouped`.
    rows: String,
    format: String,
    sort: ColumnSort,
    /// Exact raw CSV bytes returned by the most recent `pcb.export_assembly` dry-run preview.
    pub(crate) placement_preview_csv: String,
}

impl Default for Table {
    fn default() -> Self {
        Self {
            build: String::new(),
            recipe: String::new(),
            loaded_recipe: String::new(),
            profile: String::new(),
            columns: ColumnRow::defaults(),
            rows: "parts".into(),
            format: "csv".into(),
            sort: ColumnSort::default(),
            placement_preview_csv: String::new(),
        }
    }
}

impl Table {
    /// The engine parameters of the shown BOM table: the row mode and the build, null for Base.
    fn params(&self) -> Value {
        let variant = (!self.build.is_empty()).then(|| self.build.clone());
        json!({"grouped": self.rows == "grouped", "variant": variant})
    }

    /// Whether `columns` is the standard 8-column default layout with default titles.
    fn is_default_columns(&self) -> bool {
        self.columns.len() == PlacementField::ALL.len()
            && self.columns.iter().zip(PlacementField::ALL).all(|(row, field)| row.enabled && row.field == field && row.title.is_empty())
    }

    /// Enabled placement columns in authored order, ready for command parameters or saving.
    fn authored_columns(&self) -> Vec<PlacementColumn> {
        self.columns
            .iter()
            .filter(|row| row.enabled)
            .map(|row| PlacementColumn { field: row.field, title: (!row.title.is_empty()).then(|| row.title.clone()) })
            .collect()
    }

    /// Parameters for `pcb.export_assembly`, shared identically by live dry-run preview and ZIP
    /// export.
    fn assembly_params(&self, board: BoardTarget, project: &Project, dry_run: bool) -> Value {
        let variant = project.assembly_variants().iter().find(|variant| variant.id.to_string() == self.build).map(|_| self.build.as_str());
        let mut params = json!({"board": board.board, "variant": variant});
        let saved_recipe = (!self.recipe.is_empty()).then(|| find_recipe(project, board, &self.recipe)).flatten();
        if let Some(recipe) = saved_recipe {
            params["recipe"] = json!(recipe.id.to_string());
        }
        if !self.profile.is_empty() {
            params["assembly_profile"] = json!(self.profile);
        }
        let matches_recipe = match saved_recipe {
            Some(recipe) => self.columns == ColumnRow::from_layout(recipe.content.placement_columns.as_deref()),
            None => self.is_default_columns(),
        };
        if !matches_recipe {
            params["placement_columns"] = json!(self.authored_columns());
        }
        if dry_run {
            params["dry_run"] = json!(true);
        }
        params
    }

    /// Load a newly selected recipe's placement columns (and adopted profile, when present).
    fn sync_recipe(&mut self, project: &Project, board: Option<BoardTarget>) {
        if self.recipe == self.loaded_recipe {
            return;
        }
        self.loaded_recipe.clone_from(&self.recipe);
        let Some(board) = board else { return };
        let Some(recipe) = find_recipe(project, board, &self.recipe) else {
            self.columns = ColumnRow::defaults();
            return;
        };
        self.columns = ColumnRow::from_layout(recipe.content.placement_columns.as_deref());
        if let Some(adoption) = &recipe.content.assembly_profile
            && project.board_view(board).is_some_and(|view| view.assembly_profiles().contains(adoption))
        {
            self.profile = adoption.profile.to_string();
        }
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
        let bom_board = self.bom_board();
        let mut builds = vec![(String::new(), "Base".to_owned())];
        builds.extend(project.assembly_variants().iter().map(|variant| (variant.id.to_string(), variant.name.clone())));
        if !builds.iter().any(|(id, _)| *id == table.build) {
            table.build.clear();
        }
        let recipes = recipe_choices(&project, bom_board);
        if !recipes.iter().any(|(id, _)| *id == table.recipe) {
            table.recipe.clear();
        }
        let profiles = profile_choices(&project, bom_board);
        if !profiles.iter().any(|(id, _)| *id == table.profile) {
            table.profile.clear();
        }
        table.sync_recipe(&project, bom_board);
        let reply = self.session.execute(BOM, &table.params());
        let (headers, mut rows): (Vec<String>, Vec<Vec<String>>) = match &reply {
            Ok(reply) => (strings(&reply["columns"]), reply["rows"].as_array().map_or_else(Vec::new, |rows| rows.iter().map(strings).collect())),
            Err(_) => (Vec::new(), Vec::new()),
        };
        table.sort.apply(&mut rows, |cells, column| cells.get(column).map_or("", String::as_str));
        let entries: Vec<TableEntry> = rows
            .iter()
            .enumerate()
            .map(|(index, cells)| TableEntry { key: index.to_string(), cells: cells.clone(), selected: false, branch: None, nested: false })
            .collect();
        let quantity: usize = rows.iter().filter_map(|cells| cells.last()?.parse::<usize>().ok()).sum();
        let header_refs: Vec<&str> = headers.iter().map(String::as_str).collect();
        let build_options: Vec<(&str, String)> = builds.iter().map(|(id, name)| (id.as_str(), name.clone())).collect();
        let recipe_options: Vec<(&str, String)> = recipes.iter().map(|(id, name)| (id.as_str(), name.clone())).collect();
        let profile_options: Vec<(&str, String)> = profiles.iter().map(|(id, name)| (id.as_str(), name.clone())).collect();
        let row_options = [("parts", "Per part".to_owned()), ("grouped", "Grouped".to_owned())];
        let format_options: Vec<(&str, String)> = FORMATS.iter().map(|(key, label)| (*key, (*label).to_owned())).collect();
        let preview = if reply.is_ok() {
            bom_board.map(|target| self.session.execute(EXPORT_ASSEMBLY, &table.assembly_params(target, &project, true)))
        } else {
            None
        };
        table.placement_preview_csv = preview
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .and_then(|reply| reply["assembly"]["placement_preview"]["contents"].as_str())
            .unwrap_or_default()
            .to_owned();
        let (idle, board) = (self.bom_save_idle(), bom_board.is_some());
        let can_save_recipe = !table.recipe.is_empty() && self.session.scope() == SessionScope::Edit && !self.project_action_pending();
        let (mut export, mut assembly, mut save_recipe, mut close) = (false, false, false, false);
        let table_height = if board { 160. } else { 360. };
        let closing = shell::dialog_width(ctx, "bom", "Bill of materials", 1040., |ui| {
            properties::named_choice(ui, "Build", "bom_build", &mut table.build, &build_options, crate::dialog_target!("bom", "build"));
            properties::named_choice(ui, "Rows", "bom_rows", &mut table.rows, &row_options, crate::dialog_target!("bom", "rows"));
            match &reply {
                Ok(_) => {
                    ui.label(format!("{} rows · {quantity} parts", rows.len()));
                }
                Err(error) => {
                    ui.label(shell::error(error.to_string()));
                }
            }
            tables::sortable_table(ui, "bom_table", &header_refs, &mut table.sort, &entries, "No parts", table_height);
            properties::named_choice(ui, "Format", "bom_format", &mut table.format, &format_options, crate::dialog_target!("bom", "format"));
            if board {
                ui.separator();
                properties::named_choice(ui, "Recipe", "bom_recipe", &mut table.recipe, &recipe_options, crate::dialog_target!("bom", "recipe"));
                properties::named_choice(ui, "Profile", "bom_profile", &mut table.profile, &profile_options, crate::dialog_target!("bom", "profile"));
                let preview_ref = preview.as_ref();
                if ui.available_width() >= 720.0 {
                    ui.columns(2, |columns| {
                        save_recipe |= placement_columns_editor(&mut columns[0], &mut table.columns, can_save_recipe);
                        placement_preview_panel(&mut columns[1], preview_ref);
                    });
                } else {
                    save_recipe |= placement_columns_editor(ui, &mut table.columns, can_save_recipe);
                    placement_preview_panel(ui, preview_ref);
                }
            }
            ui.horizontal(|ui| {
                export = controls::named_button(ui, idle && reply.is_ok(), "Export file", crate::dialog_target!("bom", "export")).clicked();
                assembly = controls::named_button(ui, idle && board, "Export assembly ZIP", crate::dialog_target!("bom", "assembly")).clicked();
            });
            close = controls::named_button(ui, true, "Close", crate::dialog_target!("bom", "close")).clicked();
        });
        if export {
            self.message = self.start_bom_file(ctx, &table).err();
        }
        if save_recipe {
            self.message = self.save_placement_columns_to_recipe(&table).err();
        }
        if assembly {
            self.message = self.start_bom_export(ctx, &table).err();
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

    /// Save the dialog's current placement column layout onto the selected output recipe through
    /// `pcb.set_output_recipe` in one undo step.
    fn save_placement_columns_to_recipe(&mut self, table: &Table) -> Result<(), String> {
        let board = self.bom_board().ok_or("Create a board before saving a recipe.")?;
        let project = self.session.snapshot().ok_or("Open a project first.")?;
        let recipe = find_recipe(&project, board, &table.recipe).ok_or("Select a saved output recipe first.")?;
        let mut content = recipe.content.clone();
        if table.is_default_columns() {
            content.placement_columns = None;
        } else {
            let columns = table.authored_columns();
            validate_placement_columns(&columns)?;
            content.placement_columns = Some(columns);
        }
        let params = json!({"recipe": recipe.id, "expected_revision": self.session.revision(), "content": content});
        self.run(SET_OUTPUT_RECIPE, &params);
        if let Some(error) = self.message.take() {
            return Err(error);
        }
        Ok(())
    }

    /// Capture the BOM and placement ZIP of Base (an empty `build`) or a variant and start its
    /// save, or return why the board cannot be exported. Uses the exact same `pcb.export_assembly`
    /// parameters shown in the live placement preview.
    fn start_bom_export(&mut self, ctx: &egui::Context, table: &Table) -> Result<(), String> {
        let board = self.bom_board().ok_or("Create a board before exporting the placement file.")?;
        let project = self.session.snapshot().ok_or("Open a project first.")?;
        let variant = project.assembly_variants().iter().find(|variant| variant.id.to_string() == table.build).map(|variant| variant.name.clone());
        let params = table.assembly_params(board, &project, false);
        let archive = self.session.export_assembly_archive(&params).map_err(|error| error.to_string())?;
        let name = match find_recipe(&project, board, &table.recipe) {
            Some(recipe) => archive_name_for_recipe(&recipe.content.file_stem, variant.as_deref()),
            None => archive_name(&project.name, variant.as_deref()),
        };
        let source = board_outputs::Source { board, opening: self.session.history_root_revision(), kind: board_outputs::Kind::Assembly };
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.file_notice = None;
        self.fabrication_exports.start(ctx, source, name, archive, directory)
    }
}

/// Column order, inclusion and custom title editor for the placement CSV.
fn placement_columns_editor(ui: &mut egui::Ui, columns: &mut [ColumnRow], can_save_recipe: bool) -> bool {
    let mut save_recipe = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new("Placement columns").strong());
        let reset = controls::small_button(ui, "Reset columns");
        pcbcraft_chrome::automation::publish(ui, &reset, crate::dialog_target!("bom", "columns:reset"));
        if reset.clicked() {
            let defaults = ColumnRow::defaults();
            columns.clone_from_slice(&defaults);
        }
        if can_save_recipe {
            let save = controls::small_button(ui, "Save to recipe");
            pcbcraft_chrome::automation::publish(ui, &save, crate::dialog_target!("bom", "columns:save"));
            if save.clicked() {
                save_recipe = true;
            }
        }
    });
    let mut swap: Option<(usize, usize)> = None;
    let count = columns.len();
    for (index, row) in columns.iter_mut().enumerate() {
        let key = row.field.key();
        let default_title = row.field.default_title();
        ui.push_id(key, |ui| {
            ui.horizontal(|ui| {
                let scope = crate::dialog_target!("bom");
                let up = ui.add_enabled(index > 0, egui::Button::new("↑").small());
                pcbcraft_chrome::automation::publish(ui, &up, format!("{scope}:column:{key}:up"));
                if up.clicked() {
                    swap = Some((index, index - 1));
                }
                let down = ui.add_enabled(index + 1 < count, egui::Button::new("↓").small());
                pcbcraft_chrome::automation::publish(ui, &down, format!("{scope}:column:{key}:down"));
                if down.clicked() {
                    swap = Some((index, index + 1));
                }
                controls::named_checkbox(ui, &mut row.enabled, default_title, format!("{scope}:column:{key}:enabled"));
                let title_edit =
                    ui.add_sized(egui::vec2(160.0, 22.0), egui::TextEdit::singleline(&mut row.title).hint_text(default_title).desired_width(160.0));
                let title_edit = title_edit.accessible_name(format!("{default_title} column title"));
                pcbcraft_chrome::automation::publish(ui, &title_edit, format!("{scope}:column:{key}:title"));
            });
        });
    }
    if let Some((a, b)) = swap {
        columns.swap(a, b);
    }
    save_recipe
}

/// Live monospace preview of the first rows of the placement CSV, directly from the engine's
/// `pcb.export_assembly` dry-run serializer.
fn placement_preview_panel(ui: &mut egui::Ui, preview: Option<&Result<Value, pcbcraft_engine::CommandError>>) {
    ui.label(egui::RichText::new("Placement preview (first 5 rows)").strong());
    let Some(preview) = preview else {
        ui.label(shell::dim("Placement preview unavailable until the selected build is valid."));
        return;
    };
    match preview {
        Ok(reply) => {
            let preview = &reply["assembly"]["placement_preview"];
            let name = preview["name"].as_str().unwrap_or("Placement.csv");
            let shown = preview["shown_rows"].as_u64().unwrap_or(0);
            let total = preview["total_rows"].as_u64().unwrap_or(0);
            let caption =
                if total > shown { format!("{name} · showing {shown} of {total} placed parts") } else { format!("{name} · {total} placed parts") };
            ui.label(shell::dim(caption));
            let display = preview["contents"].as_str().unwrap_or_default().replace("\r\n", "\n");
            egui::Frame::group(ui.style()).show(ui, |ui| {
                egui::ScrollArea::horizontal().id_salt("bom_placement_preview_scroll").show(ui, |ui| {
                    let label = ui.add(egui::Label::new(egui::RichText::new(display).monospace()).extend());
                    pcbcraft_chrome::automation::publish(ui, &label, crate::dialog_target!("bom", "placement_preview"));
                });
            });
        }
        Err(error) => {
            ui.label(shell::error(error.to_string()));
        }
    }
}

/// Saved output recipes targeting `board`, preceded by the default/custom choice.
fn recipe_choices(project: &Project, board: Option<BoardTarget>) -> Vec<(String, String)> {
    let mut choices = vec![(String::new(), "None (default / custom)".to_owned())];
    let Some(board) = board else { return choices };
    for recipe in project.output_recipes() {
        if recipe.content.board == board.board {
            choices.push((recipe.id.to_string(), recipe.content.name.clone()));
        }
    }
    choices
}

fn find_recipe<'a>(project: &'a Project, board: BoardTarget, id: &str) -> Option<&'a Recipe> {
    project.output_recipes().iter().find(|recipe| recipe.content.board == board.board && recipe.id.to_string() == id)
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

/// The string items of a JSON array; anything else is empty.
fn strings(value: &Value) -> Vec<String> {
    value.as_array().map_or_else(Vec::new, |items| items.iter().map(|item| item.as_str().unwrap_or_default().to_owned()).collect())
}
