//! Retain only one package review per document; edits still use the engine's part history.
use super::Document;
use pcbcraft_chrome::{controls, properties};
use pcbcraft_engine::library::{
    parts::{PinMap, PinMapEdit, PinMapPreview, ReleasedPad},
    sources::Catalog,
};

/// Captured preview, usable only with the same edit, draft revision and source generation.
#[derive(Debug, serde::Serialize)]
pub(super) struct Review {
    revision: u64,
    generation: u64,
    edit: PinMapEdit,
    preview: PinMapPreview,
}

/// GUI and the live adapter pass the same actions to the document.
pub(super) enum Action {
    Preview(PinMapEdit),
    Apply(PinMapEdit),
    Cancel,
}

impl Document {
    /// Find the read-only selection for the displayed package without borrowing the remap input.
    fn selected_pin_map_terminal(&self, package: &str) -> &str {
        self.pin_map_selection.as_ref().filter(|(id, _)| id == package).map_or("", |(_, terminal)| terminal.as_str())
    }

    /// Package that owns the current pending remap input or retained review, if any.
    fn pending_pin_map_package(&self) -> Option<&str> {
        (!self.pin_map_input.package.is_empty())
            .then_some(self.pin_map_input.package.as_str())
            .or_else(|| self.pin_map_review.as_ref().map(|review| review.edit.package.as_str()))
    }

    /// Whether previewing `edit` would overwrite pending remap input or a retained review for another edit.
    fn pin_map_preview_conflicts(&self, edit: &PinMapEdit) -> bool {
        if self.pin_map_input != PinMapEdit::default() {
            self.pin_map_input != *edit || self.pin_map_review.as_ref().is_some_and(|review| review.edit.package != edit.package)
        } else {
            self.pin_map_review.as_ref().is_some_and(|review| review.edit != *edit)
        }
    }

    /// Validate without mutation, or apply only the exact retained preview via one engine replacement.
    /// Unapplied fields block preview and apply; already-applied text buffers clear only after a successful apply.
    /// Preview never overwrites pending input or a retained review for another edit; refusals preserve the draft,
    /// its history, and any pending remap, while cancellation removes only transient review input.
    pub(super) fn pin_map_action(&mut self, revision: u64, catalog: &Catalog, action: Action) -> Result<(), String> {
        if revision != self.session.revision() {
            return Err("Part document changed; inspect its current revision.".into());
        }
        if !matches!(&action, Action::Cancel) && self.has_unapplied() {
            return Err("Apply or reset typed fields before changing the pin map.".into());
        }
        match action {
            Action::Preview(edit) => {
                if self.pin_map_preview_conflicts(&edit) {
                    return Err("Apply or cancel the pending pin-map remap before previewing another edit.".into());
                }
                let (_, preview) = self.session.prepare_pin_map(revision, catalog, &edit)?;
                self.pin_map_input = edit.clone();
                self.pin_map_review = Some(Review { revision, generation: catalog.generation(), edit, preview });
            }
            Action::Apply(edit) => {
                let review = self.pin_map_review.as_ref().ok_or("Preview the pin map before applying it.")?;
                if review.revision != revision
                    || review.generation != catalog.generation()
                    || review.edit != edit
                    || self.pin_map_input != review.edit
                {
                    return Err("Pin map review changed; preview the edit again.".into());
                }
                let (candidate, preview) = self.session.prepare_pin_map(revision, catalog, &edit)?;
                if preview != review.preview {
                    return Err("Pin map review changed; preview the edit again.".into());
                }
                self.session.replace(revision, candidate)?;
                self.pending.clear();
                self.clear_pin_map_review();
            }
            Action::Cancel => self.clear_pin_map_review(),
        }
        Ok(())
    }

    /// Clear only the temporary form state, never the authored record.
    fn clear_pin_map_review(&mut self) {
        self.pin_map_input = PinMapEdit::default();
        self.pin_map_review = None;
    }

    /// Expose the captured edit and change record without mutating the document.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn pin_map_review(&self) -> Option<&impl serde::Serialize> {
        self.pin_map_review.as_ref()
    }
}

/// Express which live actions require an edit and which forbid one.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn phase_schema() -> serde_json::Value {
    serde_json::json!([
        {"properties":{"action":{"enum":["preview","apply"]}},"required":["edit"]},
        {"properties":{"action":{"const":"cancel"}},"not":{"required":["edit"]}}
    ])
}

/// Reject invalid action/parameter combinations before consulting the document.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn check_phase(params: &serde_json::Value) -> Result<(), String> {
    match (params.get("action").and_then(serde_json::Value::as_str), params.get("edit").is_some()) {
        (Some("preview" | "apply"), true) | (Some("cancel"), false) => Ok(()),
        _ => Err("Preview and Apply require an edit; Cancel takes no edit.".into()),
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Action {
    /// Decode the live request; Cancel must not include an edit to be silently ignored.
    pub(super) fn from_params(params: &serde_json::Value) -> Result<Self, String> {
        check_phase(params)?;
        match (params.get("action").and_then(serde_json::Value::as_str), params.get("edit")) {
            (Some(action @ ("preview" | "apply")), Some(edit)) => {
                let edit = serde_json::from_value(edit.clone()).map_err(|error| error.to_string())?;
                Ok(if action == "preview" { Self::Preview(edit) } else { Self::Apply(edit) })
            }
            (Some("cancel"), None) => Ok(Self::Cancel),
            _ => Err("Preview and Apply require an edit; Cancel takes no edit.".into()),
        }
    }
}

/// A pending review can still be cancelled after losing the package or one of its drawings.
pub(super) fn cancel_button(ui: &mut egui::Ui, doc: &Document, scope: &str) -> Option<Action> {
    (doc.has_pending_pin_map() && controls::named_button(ui, true, "Cancel remap", format!("{scope}:cancel")).clicked()).then_some(Action::Cancel)
}

/// Render the bounded terminal view and a keyboard-accessible review form within the existing scroller.
/// The form returns intent rather than changing the part while rendering the other form fields.
/// All interactive controls publish stable live targets under `scope`.
pub(super) fn form(
    ui: &mut egui::Ui,
    scope: &str,
    doc: &mut Document,
    package: &str,
    map: impl FnOnce() -> Result<PinMap, String>,
    generation: u64,
) -> Option<Action> {
    let mut action = None;
    controls::named_collapsing(ui, "terminal_map", "Terminal pin map", doc.pin_map_review.is_some(), None, scope.to_owned(), |ui| {
        let map = match map() {
            Ok(map) => map,
            Err(error) => {
                ui.label(format!("Complete the pad assignments below before remapping: {error}"));
                action = cancel_button(ui, doc, scope);
                return;
            }
        };
        let pad_text: Vec<_> = map.rows.iter().map(|row| row.pads.join(", ")).collect();
        let rows: Vec<_> = map
            .rows
            .iter()
            .zip(&pad_text)
            .map(|(row, text)| [row.terminal.as_str(), row.name.as_deref().unwrap_or("—"), row.electrical_type.as_str(), text.as_str()])
            .collect();
        let row_handle = format!("{scope}:terminal");
        if let Some(row) = pcbcraft_chrome::part_form::terminal_map(ui, &rows, doc.selected_pin_map_terminal(package), &row_handle)
            .and_then(|index| map.rows.get(index))
        {
            doc.pin_map_selection = Some((package.into(), row.terminal.clone()));
        }
        ui.add(egui::Label::new(format!("Unconnected pads: {}", pads(&map.unconnected_pads))).wrap());
        let row = map.rows.iter().find(|row| row.terminal == doc.selected_pin_map_terminal(package));
        if let Some(row) = row {
            ui.add(
                egui::Label::new(format!("Terminal {} · {} · {}", row.terminal, row.name.as_deref().unwrap_or("—"), row.electrical_type.as_str()))
                    .wrap(),
            );
            ui.add(egui::Label::new(format!("Pads for terminal {}: {}", row.terminal, pads(&row.pads))).wrap());
        }
        if let Some(pending) = doc.pending_pin_map_package().filter(|pending| *pending != package) {
            ui.label(format!("A remap is pending in package {pending}."));
        } else {
            let mut input = doc.pin_map_input.clone();
            if input.package.is_empty() {
                input.package = package.into();
                if let Some(row) = row {
                    input.terminal.clone_from(&row.terminal);
                    if let [pad] = row.pads.as_slice() {
                        input.old_pad.clone_from(pad);
                    }
                }
            }
            let initial = input.clone();
            properties::named_text(ui, "Terminal ID", &mut input.terminal, format!("{scope}:terminal_id"));
            properties::named_text(ui, "Current pad", &mut input.old_pad, format!("{scope}:old_pad"));
            properties::named_text(ui, "Replacement pad", &mut input.new_pad, format!("{scope}:new_pad"));
            let mut release = if input.released == ReleasedPad::Swap { "swap" } else { "unconnected" }.to_owned();
            properties::named_choice(
                ui,
                "Released pad",
                ui.scope_id().with("release"),
                &mut release,
                &[("swap", "Swap pads".into()), ("unconnected", "Mark old pad unconnected".into())],
                &format!("{scope}:released"),
            );
            input.released = if release == "swap" { ReleasedPad::Swap } else { ReleasedPad::Unconnected };
            if input != initial {
                doc.pin_map_input = input.clone();
            }
            if controls::named_button(ui, input.validate().is_ok() && !doc.has_unapplied(), "Preview remap", format!("{scope}:preview")).clicked() {
                action = Some(Action::Preview(input.clone()));
            }
            if let Some(review) = &doc.pin_map_review {
                for row in &review.preview.changes {
                    ui.label(format!("Terminal {}: {} → {}", row.terminal, pads(&row.before), pads(&row.after)));
                }
                if review.preview.unconnected_before != review.preview.unconnected_after {
                    ui.label(format!("Unconnected pads: {} → {}", pads(&review.preview.unconnected_before), pads(&review.preview.unconnected_after)));
                }
                let unchanged = review.edit == input && review.revision == doc.session.revision() && review.generation == generation;
                if !unchanged {
                    ui.label("Preview the current inputs again before applying.");
                }
                if controls::named_button(ui, unchanged && !doc.has_unapplied(), "Apply remap", format!("{scope}:apply")).clicked() {
                    action = Some(Action::Apply(input.clone()));
                }
            }
        }
        action = cancel_button(ui, doc, scope).or(action.take());
    });
    action
}

/// Show empty lists explicitly, including before/after preview rows.
fn pads(ids: &[String]) -> String {
    if ids.is_empty() { "None".into() } else { ids.join(", ") }
}
