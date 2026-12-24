//! Assembly variants from Analyze > Reports: create, rename and delete the project's named
//! builds, and choose per part whether a build fits it, through the engine's variant commands.
//! No board is needed. Every edit is one undo step and leaves the Base DNP flags alone.
//!
//! The dialog resizes from its edges and gives the room to the table, whose headings and
//! Reference column stay in view. Two separate choices name a build: the variant the edits go
//! to, and, in the schematic, the build previewed on the canvas. A badge beside a build's
//! heading says which one it is. Neither choice changes the project or the BOM table's own
//! build and placement choices.
use crate::{Dialog, PcbApp};
use pcbcraft_chrome::{
    controls,
    library_workspace::{self as tables, ColumnSort, Pinned, TableEntry},
    properties, shell,
    workspace::{RibbonTool, ToolIcon},
};
use pcbcraft_engine::{
    CREATE_VARIANT, DELETE_VARIANT, RENAME_VARIANT, SET_VARIANT_OVERRIDES, SET_VARIANT_POPULATION, SET_VARIANT_SUBSTITUTION,
    schematic::fields::new_id,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

/// The tool's description, which is also its accessible name.
pub(super) const VARIANTS_DESCRIPTION: &str = "Create assembly variants and choose the parts each one fits";

/// The matrix column of the first variant, after Reference, Value and Base.
const BUILD_COLUMN: usize = 3;
/// The least width of the Reference column, which stays at the table's left edge, in points.
const REFERENCE_WIDTH: f32 = 110.;
/// The least width of every other column, in points.
const COLUMN_WIDTH: f32 = 180.;
/// The dialog body's opening size and the smallest size it can be dragged to, in points.
const SIZE: shell::DialogSize = shell::DialogSize { default: egui::vec2(720., 560.), min: egui::vec2(480., 380.) };

/// What the state badge of a build column reads: whether the build is the variant being
/// edited, the build previewed on the schematic, or both, and `None` for any other build. The
/// table draws it beside the heading, apart from the build's name, so a build whose name ends
/// like a state never reads as the build that has it.
fn state(editing: bool, preview: bool) -> Option<&'static str> {
    match (editing, preview) {
        (true, true) => Some("editing, preview"),
        (true, false) => Some("editing"),
        (false, true) => Some("preview"),
        (false, false) => None,
    }
}

/// Dialog state. The variant choice, name box, sort and selection never touch the project.
#[derive(Debug, Default)]
pub(super) struct Table {
    /// The variant the edits go to.
    variant: String,
    /// The variant whose column was last scrolled into view; another choice reveals its own.
    shown: String,
    name: String,
    sort: ColumnSort,
    selected: BTreeSet<String>,
    anchor: Option<String>,
    error: Option<String>,
}

impl PcbApp {
    /// Whether the Variants table can open: a project is open, with or without a board.
    pub(super) fn variants_enabled(&self) -> bool {
        self.session.available(CREATE_VARIANT)
    }

    /// The Variants tool of the PCB Analyze tab, matching the schematic ribbon's.
    pub(super) fn variants_tool(&self) -> RibbonTool<'static> {
        RibbonTool {
            icon: ToolIcon::Bom,
            label: "Variants",
            description: VARIANTS_DESCRIPTION,
            shortcut: "",
            enabled: self.variants_enabled(),
            active: false,
            menu_check: None,
        }
    }

    /// Open the table on the project's variants.
    pub(super) fn open_variants(&mut self) {
        if self.variants_enabled() {
            self.dialog = Dialog::Variants(Box::default());
        }
    }

    /// Run one variant edit at the current revision; a refusal stays in the dialog.
    fn edit_variant(&mut self, error: &mut Option<String>, command: &str, mut params: Value) -> bool {
        params["expected_revision"] = json!(self.session.revision());
        self.run(command, &params);
        *error = self.message.take();
        error.is_none()
    }

    /// Draw the table: one row per part with its Base and variant population, and the edits.
    /// The table takes the height the resizable dialog leaves under and above its controls, and
    /// choosing the variant to edit scrolls that variant's column into view in the pass after
    /// the choice, when the headings show its state badge.
    pub(super) fn variants_dialog(&mut self, ctx: &egui::Context, mut table: Box<Table>) {
        let Some(project) = self.session.snapshot() else { return };
        let variants: Vec<_> = project.assembly_variants().iter().collect();
        if !variants.iter().any(|variant| variant.id.to_string() == table.variant) {
            table.variant = variants.first().map(|variant| variant.id.to_string()).unwrap_or_default();
        }
        let variant = variants.iter().find(|variant| variant.id.to_string() == table.variant).copied();
        let matrix = project.variant_matrix();
        let schematic = self.views.active.workspace == crate::Workspace::Schematic;
        let previewed = if schematic { self.views.active.schematic.variant_preview.as_str() } else { "" };
        // The variant the badges below are built for; a choice made in this pass changes it.
        let badged = table.variant.clone();
        let marks: Vec<(usize, &str)> = variants
            .iter()
            .enumerate()
            .filter_map(|(index, variant)| {
                let id = variant.id.to_string();
                state(id == table.variant, !previewed.is_empty() && id == previewed).map(|text| (index + BUILD_COLUMN, text))
            })
            .collect();
        let headers: Vec<_> = matrix
            .header
            .iter()
            .enumerate()
            .map(|(column, name)| (name.as_str(), if column == 0 { REFERENCE_WIDTH } else { COLUMN_WIDTH }))
            .collect();
        let mut shown = matrix.rows;
        table.sort.apply(&mut shown, |(_, cells), column| cells.get(column).map_or("", String::as_str));
        let keys: Vec<_> = shown.iter().map(|(key, _)| key.as_str()).collect();
        let present: BTreeSet<_> = keys.iter().copied().collect();
        table.selected.retain(|key| present.contains(key.as_str()));
        let entries: Vec<TableEntry> = shown
            .iter()
            .map(|(key, cells)| TableEntry {
                key: key.clone(),
                cells: cells.clone(),
                selected: table.selected.contains(key),
                branch: None,
                nested: false,
            })
            .collect();
        // The table clears stale fitted choices; field overrides and substitutions are edited
        // through the engine commands only, so their stale entries point there.
        let stale = variant.map(|variant| variant.stale_choices(&project)).unwrap_or_default();
        let stale_entries = variant.map(|variant| variant.stale_entries(&project)).unwrap_or_default();
        let options: Vec<(String, String)> = variants.iter().map(|variant| (variant.id.to_string(), variant.name.clone())).collect();
        let options: Vec<(&str, String)> = options.iter().map(|(id, name)| (id.as_str(), name.clone())).collect();
        let named = !table.name.trim().is_empty();
        let (mut create, mut rename, mut delete, mut clear, mut close) = (false, false, false, false, false);
        let (mut population, mut clicked) = (None, None);
        let mut export = false;
        let idle = !self.fabrication_exports.busy() && !self.files.busy() && !self.project_action_pending();
        let closing = shell::resizable_dialog(ctx, "variants", "Assembly variants", SIZE, |ui| {
            properties::label_column(ui, 200., |ui| {
                if schematic {
                    let preview = &mut self.views.active.schematic.variant_preview;
                    if !options.iter().any(|(id, _)| *id == preview.as_str()) {
                        preview.clear();
                    }
                    let mut choices = vec![("", "Base".to_owned())];
                    choices.extend_from_slice(&options);
                    properties::named_choice(
                        ui,
                        "Preview on schematic",
                        "variant_preview",
                        preview,
                        &choices,
                        crate::dialog_target!("variants", "preview"),
                    )
                    .on_hover_text("Draws this build on the schematic. It does not change the variant being edited, the BOM or the placement file.");
                }
                if options.is_empty() {
                    ui.label("This project has no variants yet. Every BOM uses Base.");
                } else {
                    properties::named_choice(
                        ui,
                        "Edit variant",
                        "variants_choice",
                        &mut table.variant,
                        &options,
                        crate::dialog_target!("variants", "variant"),
                    )
                    .on_hover_text("The variant that Rename, Delete and the Mark buttons change. The table puts an editing badge on its column and keeps it in view.");
                }
            });
            ui.horizontal(|ui| {
                let label = ui.label("Variant name");
                controls::text(ui, &mut table.name).labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                create = controls::enabled_button(ui, named, "Create variant").clicked();
                rename = controls::enabled_button(ui, named && variant.is_some(), "Rename variant").clicked();
                delete = controls::enabled_button(ui, variant.is_some(), "Delete variant").clicked();
            });
            // A variant chosen or created since the last pass gets its column scrolled into view,
            // once the headings carry its badge: the badge can widen the column, so a pass whose
            // headings were built before the choice would bring too little of it into view.
            let column = variants.iter().position(|variant| variant.id.to_string() == table.variant).map(|index| index + BUILD_COLUMN);
            let reveal = column.filter(|_| table.shown != table.variant && badged == table.variant);
            if reveal.is_some() {
                table.shown.clone_from(&table.variant);
            }
            if badged != table.variant {
                ui.ctx().request_repaint();
            }
            // The table gets what the controls under it leave; their height is the last pass's.
            let t = pcbcraft_chrome::Tokens::get();
            let under_id = ui.make_persistent_id("variants_under_table");
            let under = ui.data(|data| data.get_temp::<f32>(under_id)).unwrap_or(3. * t.control_height + 2. * t.space_8);
            let height = (ui.available_height() - under - ui.spacing().item_spacing.y).max(4. * t.control_height);
            let pinned = Pinned { columns: 1, reveal, height, marks: &marks };
            if let Some(index) = tables::pinned_sortable_table(ui, "variants_table", &headers, &mut table.sort, &entries, "No components", pinned) {
                clicked = Some((index, ui.input(|i| i.modifiers)));
            }
            let drawn = ui
                .scope(|ui| {
                    export = controls::enabled_button(ui, idle, "Export matrix CSV").clicked();
                    ui.horizontal(|ui| {
                        let enabled = variant.is_some() && !table.selected.is_empty();
                        for (label, value) in [("Mark fitted", json!(true)), ("Mark not fitted", json!(false)), ("Follow Base", Value::Null)] {
                            if controls::enabled_button(ui, enabled, label).clicked() {
                                population = Some(value);
                            }
                        }
                    });
                    if !stale.is_empty() {
                        ui.label(shell::error(format!(
                            "Choices for removed parts: {}. The variant cannot be exported until they are cleared.",
                            stale.join(", ")
                        )));
                        clear = controls::button(ui, "Clear removed parts").clicked();
                    }
                    if !stale_entries.is_empty() {
                        ui.label(shell::error(format!(
                            "Field overrides or substituted parts for removed parts: {}. The variant cannot be exported until they are cleared with {SET_VARIANT_OVERRIDES} and {SET_VARIANT_SUBSTITUTION} (null); Clear removed parts does not clear them.",
                            stale_entries.join(", ")
                        )));
                    }
                    if let Some(error) = &table.error {
                        ui.label(shell::error(error));
                    }
                    close = controls::named_button(ui, true, "Close", crate::dialog_target!("variants", "close")).clicked();
                })
                .response
                .rect
                .height();
            if (drawn - under).abs() >= 0.5 {
                ui.data_mut(|data| data.insert_temp(under_id, drawn));
                ui.ctx().request_repaint();
            }
        });
        if let Some((index, modifiers)) = clicked {
            self.views.reveal_component(keys[index], &self.session);
            crate::component_table::click(&mut table.selected, &mut table.anchor, &keys, index, modifiers);
        }
        if export {
            let command = pcbcraft_engine::EXPORT_VARIANT_MATRIX;
            table.error = self
                .session
                .execute(command, &json!({}))
                .map_err(|error| error.to_string())
                .and_then(|reply| self.save_searched_file(ctx, command, &reply))
                .err();
        }
        let name = table.name.trim().to_owned();
        if create {
            match new_id() {
                Ok(id) if self.edit_variant(&mut table.error, CREATE_VARIANT, json!({"variant": id, "name": name})) => {
                    table.variant = id;
                    table.name.clear();
                }
                Ok(_) => {}
                Err(error) => table.error = Some(error),
            }
        }
        if rename && self.edit_variant(&mut table.error, RENAME_VARIANT, json!({"variant": table.variant, "name": name})) {
            table.name.clear();
        }
        if delete && self.edit_variant(&mut table.error, DELETE_VARIANT, json!({"variant": table.variant})) {
            table.variant.clear();
        }
        if let Some(value) = population {
            let changes: Map<String, Value> = table.selected.iter().map(|component| (component.clone(), value.clone())).collect();
            self.edit_variant(&mut table.error, SET_VARIANT_POPULATION, json!({"variant": table.variant, "population": changes}));
        }
        if clear {
            let changes: Map<String, Value> = stale.into_iter().map(|component| (component, Value::Null)).collect();
            self.edit_variant(&mut table.error, SET_VARIANT_POPULATION, json!({"variant": table.variant, "population": changes}));
        }
        if !close && !closing {
            self.dialog = Dialog::Variants(table);
        }
    }
}
