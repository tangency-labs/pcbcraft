//! Assembly variants from Analyze > Reports: create, rename and delete the project's named
//! builds, and choose per part whether a build fits it, through the engine's variant commands.
//! No board is needed. Every edit is one undo step and leaves the Base DNP flags alone.
use crate::{Dialog, PcbApp};
use pcbcraft_chrome::{
    controls,
    library_workspace::{self as tables, ColumnSort, TableEntry},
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

/// Dialog state. The variant choice, name box, sort and selection never touch the project.
#[derive(Debug, Default)]
pub(super) struct Table {
    variant: String,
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
    pub(super) fn variants_dialog(&mut self, ctx: &egui::Context, mut table: Box<Table>) {
        let Some(project) = self.session.snapshot() else { return };
        let variants: Vec<_> = project.assembly_variants().iter().collect();
        if !variants.iter().any(|variant| variant.id.to_string() == table.variant) {
            table.variant = variants.first().map(|variant| variant.id.to_string()).unwrap_or_default();
        }
        let variant = variants.iter().find(|variant| variant.id.to_string() == table.variant).copied();
        let matrix = project.variant_matrix();
        let headers: Vec<_> = matrix.header.iter().map(String::as_str).collect();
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
        let closing = shell::dialog_width(ctx, "variants", "Assembly variants", 720., |ui| {
            if self.views.active.workspace == crate::Workspace::Schematic {
                let preview = &mut self.views.active.schematic.variant_preview;
                if !options.iter().any(|(id, _)| *id == preview.as_str()) {
                    preview.clear();
                }
                let mut choices = vec![("", "Base".to_owned())];
                choices.extend_from_slice(&options);
                properties::named_choice(ui, "Schematic preview", "variant_preview", preview, &choices, crate::dialog_target!("variants", "preview"));
            }
            if options.is_empty() {
                ui.label("This project has no variants yet. Every BOM uses Base.");
            } else {
                properties::choice(ui, "Variant", "variants_choice", &mut table.variant, &options);
            }
            ui.horizontal(|ui| {
                let label = ui.label("Variant name");
                controls::text(ui, &mut table.name).labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                create = controls::enabled_button(ui, named, "Create variant").clicked();
                rename = controls::enabled_button(ui, named && variant.is_some(), "Rename variant").clicked();
                delete = controls::enabled_button(ui, variant.is_some(), "Delete variant").clicked();
            });
            egui::ScrollArea::horizontal().id_salt("matrix_columns").show(ui, |ui| {
                ui.set_min_width(180. * headers.len() as f32);
                if let Some(index) = tables::sortable_table(ui, "variants_table", &headers, &mut table.sort, &entries, "No components", 320.) {
                    clicked = Some((index, ui.input(|i| i.modifiers)));
                }
            });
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
        });
        if let Some((index, modifiers)) = clicked {
            self.views.reveal_component(keys[index], &self.session);
            crate::component_table::click(&mut table.selected, &mut table.anchor, &keys, index, modifiers);
        }
        if export {
            let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
            table.error = project
                .variant_matrix_csv()
                .map_err(|error| error.to_string())
                .and_then(|csv| {
                    self.fabrication_exports.start_file(ctx, crate::board_outputs::Kind::Matrix, "Variants.csv".into(), csv.into_bytes(), directory)
                })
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
