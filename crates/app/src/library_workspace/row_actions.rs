//! Table actions use the clicked revision, even when another row was selected.
use super::*;

#[derive(Clone, Copy, Debug)]
pub(super) enum RowAction {
    Edit(bool),
    #[cfg(not(target_arch = "wasm32"))]
    Model(bool),
    Delete,
}

impl PcbApp {
    pub(super) fn item_table(&self, ui: &mut egui::Ui, state: &mut State, headers: &[&str], rows: &[chrome::TableEntry], items: &[&Item]) {
        let idle = !self.library_sources.busy() && !self.library_mutation_busy();
        let project = state.project.is_some();
        let writable = !project && state.source.as_ref().is_some_and(|s| self.writable_libraries().iter().any(|(id, _)| id == s));
        let inventory = state.project.and_then(|_| self.project_library_inventory().ok());
        let menus: Vec<_> = items
            .iter()
            .map(|item| {
                let mut menu = Vec::new();
                let local = inventory.as_ref().is_some_and(|inv| inv.editable_import(&item.key));
                let entry = |key, label, enabled| chrome::RowMenuItem { key, label, shortcut: "", enabled, separated: false, danger: false };
                let available = idle && (project || !self.session.libraries().conflicting(&item.key));
                if matches!(item.key.kind, Kind::Symbol | Kind::Footprint | Kind::Part | Kind::ManufacturerPart) {
                    if writable || local {
                        menu.push(entry("edit", "Edit", available));
                    }
                    menu.push(entry("edit_copy", "Edit copy", available));
                    #[cfg(not(target_arch = "wasm32"))]
                    if matches!(item.key.kind, Kind::Footprint | Kind::Part) {
                        menu.push(entry("model", model_action_label(writable || local), available));
                    }
                }
                if !project && matches!(item.key.kind, Kind::Part | Kind::ManufacturerPart) {
                    menu.extend(state.compare.menu(&item.key));
                }
                menu.push(entry("copy_reference", "Copy reference", true));
                if writable && [DeleteTool::Part, DeleteTool::Symbol, DeleteTool::Footprint].iter().any(|tool| tool.accepts(item.key.kind)) {
                    menu.push(chrome::RowMenuItem { separated: true, danger: true, ..entry("delete", "Delete…", available) });
                }
                menu
            })
            .collect();
        let slices: Vec<_> = menus.iter().map(Vec::as_slice).collect();
        let ctx = ui.ctx().clone();
        chrome::table_with_menus(ui, headers, rows, &slices, |action| match action {
            chrome::ItemAction::Select(i) => state.selected = Some(items[i].key.clone()),
            chrome::ItemAction::Toggle(i) => toggle(&mut state.expanded, items[i].key.clone()),
            chrome::ItemAction::Menu(i, j) => {
                let item = items[i];
                let key = &item.key;
                state.selected = Some(key.clone());
                match menus[i][j].key {
                    "edit" => state.row_action = Some(RowAction::Edit(false)),
                    "edit_copy" => state.row_action = Some(RowAction::Edit(true)),
                    #[cfg(not(target_arch = "wasm32"))]
                    "model" => {
                        state.row_action = Some(RowAction::Model(!writable && !inventory.as_ref().is_some_and(|inv| inv.editable_import(key))))
                    }
                    "delete" => state.row_action = Some(RowAction::Delete),
                    "compare" => state.compare.add(crate::parts_browser::comparison::record_candidate(item)),
                    "copy_reference" => ctx.copy_text(format!("{}/{} r{}", key.library, key.id, key.revision)),
                    _ => {}
                }
            }
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn model_action_label(writable: bool) -> &'static str {
    if writable { "Edit 3D model…" } else { "3D model on copy…" }
}
