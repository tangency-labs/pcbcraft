//! Desktop view of the shared design comparison, prepared on the preview worker.

use std::path::Path;

use pcbcraft_chrome::controls;
use pcbcraft_engine::board::{diff::design, update::PartInstanceState};

/// Render only the bounded report and reuse the worker's JSON for clipboard export.
#[derive(Debug)]
pub(super) struct Preview {
    report: design::DesignDiff,
    json: String,
}

impl Preview {
    /// Read packed revisions through the same read-only desktop path as the board overlay.
    pub(super) fn read(board: &Path, schematic: &Path) -> Result<Self, String> {
        let board = super::read_archive(board).map_err(|error| format!("Could not read the board revision: {error}"))?;
        let schematic = super::read_archive(schematic).map_err(|error| format!("Could not read the schematic revision: {error}"))?;
        let target = board.resolve_board(None).map_err(|error| format!("Board revision: {error}"))?;
        let report = design::compare(&board, &schematic, target)?;
        let json = serde_json::to_string_pretty(&report).map_err(|error| format!("Could not encode design comparison: {error}"))?;
        Ok(Self { report, json })
    }

    /// Keep the result bounded vertically so closing and copying remain outside the scroll area.
    pub(super) fn show(&self, ui: &mut egui::Ui) {
        let components = &self.report.components;
        let library = &self.report.library;
        let unresolved = &self.report.unresolved_board_part_instances;
        ui.heading("Board, schematic and saved library");
        if controls::button(ui, "Copy design comparison JSON").clicked() {
            ui.ctx().copy_text(self.json.clone());
        }
        egui::ScrollArea::vertical().id_salt("design_compare_details").max_height(112.0).show(ui, |ui| {
            ui.label(format!("Component differences: {}", components.total));
            if components.total > components.rows.len() {
                ui.label(format!("Showing the first {} component differences; totals include all changes.", components.rows.len()));
            }
            for part in &components.rows {
                let before = part.before.as_ref().map_or_else(|| "Not on accepted board".into(), part_label);
                let after = part.after.as_ref().map_or_else(|| "Not in schematic intent".into(), part_label);
                ui.label(format!("{before} → {after}"));
                if !part.fields.is_empty() {
                    ui.label(format!("Changed: {}", part.fields.join(", ")));
                }
            }
            if unresolved.total > 0 {
                ui.label(format!("Accepted components without recoverable identity: {}", unresolved.total));
            }
            if let Some(connections) = &self.report.connections {
                ui.label(format!("Logical groups added: {}; removed: {}", connections.added.total, connections.removed.total));
            } else {
                ui.label("Logical group comparison unavailable: some accepted terminals lack recoverable identity.");
            }
            ui.label(format!("Saved library differences or missing pins: {}", library.total));
            if library.total > library.rows.len() {
                ui.label(format!("Showing the first {} saved library differences; totals include all changes.", library.rows.len()));
            }
            for change in &library.rows {
                let pin = match change.exact_pin {
                    design::ExactPin::Missing => "exact pin not in selected save",
                    design::ExactPin::DifferentContent => "exact pin has different content",
                    design::ExactPin::Same => "exact pin matches",
                };
                let newest = change.newest_saved_revision.map_or_else(|| "none".to_owned(), |revision| revision.to_string());
                ui.label(format!("{}/{} rev {}: {pin}; newest saved revision: {newest}", change.library, change.footprint, change.board_revision));
            }
            ui.label("Copy JSON for the retained pin groups, identifiers and full before/after details.");
        });
    }
}

/// Name the saved component, displayed value and exact footprint pin without consulting a catalog.
fn part_label(part: &PartInstanceState) -> String {
    let package = part
        .package
        .as_ref()
        .map_or_else(|| "no footprint".into(), |p| format!("{}/{} rev {}", p.library.as_deref().unwrap_or("legacy"), p.definition, p.revision));
    format!("{} · {} · {package}", part.reference, part.display_value())
}
