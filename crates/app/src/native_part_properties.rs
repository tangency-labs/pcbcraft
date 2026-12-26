//! Native part selection forms capture view authority and submit one shared engine transaction.
use crate::{Dialog, PcbApp, ViewInput};
use pcbcraft_chrome::{automation, properties, shell};
use pcbcraft_engine::library::parts::{Requirement, Value};
use pcbcraft_engine::part_instances::{SET_PART, Selection};
use serde_json::json;
use std::collections::BTreeMap;

use crate::requirement_input::Draft;

/// A part form owns no source writes, board geometry or project mutation before Apply.
#[derive(Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    pub(super) update_review: Option<Box<crate::board_update::Edit>>,
    component: String,
    selection: Selection,
    original_manufacturer: Option<pcbcraft_engine::library::parts::Reference>,
    drafts: BTreeMap<String, Draft>,
    error: Option<String>,
    reveal_error: bool,
}
impl Edit {
    /// Parse a full candidate before sending any field to the shared engine.
    fn candidate(&self) -> Result<Selection, String> {
        let mut selection = self.selection.clone();
        selection.requirements.clear();
        if let Some(category) = &selection.resolved.category {
            for (id, draft) in &self.drafts {
                if selection.resolved.definition.fixed_parameters.contains_key(id) {
                    continue;
                }
                let field = category.fields.get(id).ok_or("Unknown category field.")?;
                if let Some(requirement) = draft.requirement(field).map_err(|error| format!("{}: {error}", field.name))? {
                    selection.requirements.insert(id.clone(), requirement);
                }
            }
        }
        selection.validate()?;
        Ok(selection)
    }
}
impl PcbApp {
    /// Capture the explicitly selected part and source view; later source or project changes cannot retarget it.
    pub(super) fn begin_native_part_properties(&mut self, component: String) {
        let Some(source) = self.views.active.input(&self.session) else {
            return;
        };
        let Some(part) =
            self.session.project().and_then(|project| project.components().find(|part| part.id() == component)).and_then(|part| part.part.clone())
        else {
            return;
        };
        let effective = part.effective_requirements();
        let drafts = part
            .resolved
            .category
            .as_ref()
            .map(|category| category.fields.keys().map(|id| (id.clone(), Draft::new(effective.get(id)))).collect())
            .unwrap_or_default();
        let original_manufacturer = part.manufacturer.as_ref().map(|record| record.reference());
        self.dialog = Dialog::NativePart(Box::new(Edit {
            source,
            update_review: None,
            component,
            selection: part,
            original_manufacturer,
            drafts,
            error: None,
            reveal_error: false,
        }));
    }
    /// Package, MPN and all typed requirement edits commit once; cancellation and errors preserve the snapshot.
    /// When opened by a board review, Cancel restores it and Apply refreshes its invalidated plan.
    pub(super) fn native_part_properties_dialog(&mut self, ctx: &egui::Context, mut edit: Edit) {
        let reference = self
            .session
            .project()
            .and_then(|project| project.components().find(|part| part.id() == edit.component))
            .map(|part| part.reference().to_owned())
            .unwrap_or_default();
        let scope = format!("native_part_properties:{}:{}", edit.source.view().0, edit.component);
        let form = |ui: &mut egui::Ui| {
            properties::identity(ui, &reference, &edit.selection.resolved.definition.name);
            properties::field(ui, "Package", |ui| {
                let label = edit
                    .selection
                    .package
                    .as_ref()
                    .and_then(|id| edit.selection.resolved.definition.packages.get(id))
                    .map_or("Unassigned", |package| package.name.as_str());
                let response = egui::ComboBox::from_id_salt("native_package")
                    .width(ui.available_width())
                    .truncate()
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        let unassigned = ui.selectable_value(&mut edit.selection.package, None, "Unassigned");
                        automation::publish(ui, &unassigned, format!("{scope}:package:unassigned"));
                        for (id, package) in &edit.selection.resolved.definition.packages {
                            let response = ui.selectable_value(&mut edit.selection.package, Some(id.clone()), &package.name);
                            automation::publish(ui, &response, format!("{scope}:package:{}", json!(id)));
                        }
                    })
                    .response;
                shell::keep_dropdown_above(ui, &response);
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Package"));
                automation::publish(ui, &response, format!("{scope}:package"));
            });
            properties::field(ui, "Manufacturer part", |ui| {
                let label = edit
                    .selection
                    .manufacturer
                    .as_ref()
                    .map(|record| format!("{} · {}", record.manufacturer, record.mpn))
                    .unwrap_or_else(|| "Generic".into());
                let mut records = self.session.libraries().manufacturers_for(&edit.selection.resolved.definition.reference());
                if let Some(current) = &edit.selection.manufacturer {
                    records.retain(|record| record.reference() != current.reference());
                    records.push(current.clone());
                }
                let response = egui::ComboBox::from_id_salt("native_manufacturer")
                    .width(ui.available_width())
                    .truncate()
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        let generic = ui.selectable_label(edit.selection.manufacturer.is_none(), "Generic");
                        automation::publish(ui, &generic, format!("{scope}:manufacturer:generic"));
                        if generic.clicked() {
                            edit.selection.manufacturer = None;
                        }
                        for record in records {
                            let address = record.reference();
                            let selected = edit.selection.manufacturer.as_ref().is_some_and(|current| current.reference() == address);
                            let response = ui.selectable_label(selected, format!("{} · {}", record.manufacturer, record.mpn));
                            let key = json!([address.library, address.id, address.revision]);
                            automation::publish(ui, &response, format!("{scope}:manufacturer:{key}"));
                            if response.clicked() {
                                edit.selection.package = Some(record.package.clone());
                                edit.selection.manufacturer = Some(record);
                            }
                        }
                    })
                    .response;
                shell::keep_dropdown_above(ui, &response);
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Manufacturer part"));
                automation::publish(ui, &response, format!("{scope}:manufacturer"));
            });
            if let Some(category) = &edit.selection.resolved.category {
                properties::section(ui, "Design requirements");
                for (id, field) in &category.fields {
                    if let Some(draft) = edit.drafts.get_mut(id) {
                        ui.push_id(id, |ui| {
                            let fixed = edit.selection.resolved.definition.fixed_parameters.contains_key(id);
                            let field_scope = format!("{scope}:requirement:{id}");
                            ui.add_enabled_ui(!fixed, |ui| {
                                let label = if fixed { format!("{} (fixed)", field.name) } else { field.name.clone() };
                                draft.show(ui, &label, &field_scope);
                            });
                        });
                    }
                }
            }
            if let Some(manufacturer) = &edit.selection.manufacturer {
                properties::section(ui, "Manufacturer specifications");
                for (id, value) in &manufacturer.specifications {
                    let name = edit
                        .selection
                        .resolved
                        .category
                        .as_ref()
                        .and_then(|category| category.fields.get(id))
                        .map_or(id.as_str(), |field| field.name.as_str());
                    properties::field(ui, name, |ui| {
                        ui.label(value.display());
                    });
                }
                if let Some(datasheet) = &manufacturer.datasheet {
                    properties::field(ui, "Datasheet", |ui| {
                        ui.hyperlink(datasheet);
                    });
                }
                if edit.candidate().is_ok_and(|candidate| candidate.compatibility()["status"] == "does_not_meet_requirements") {
                    ui.label(shell::error("The selected manufacturer part does not meet the current requirements."));
                }
            }
            if let Some(error) = &edit.error {
                let refusal = ui.label(shell::error(error));
                if std::mem::take(&mut edit.reveal_error) {
                    refusal.scroll_to_me(Some(egui::Align::Center));
                }
            }
        };
        let action = pcbcraft_chrome::catalog::property_form(ctx, "native_part_selection", "Part selection", 760.0, "Apply", |ui| {
            properties::label_column(ui, ui.available_width() * 0.4, form);
        });
        if action.primary {
            let result = edit.candidate().and_then(|selection| {
                if !self.views.active.accepts(edit.source, &self.session) {
                    return Err("View or project changed; reopen part selection.".into());
                }
                let mut params = json!({
                    "component": edit.component,
                    "package": selection.package,
                    "requirements": selection.requirements,
                    "expected_revision": edit.source.revision
                });
                let manufacturer = selection.manufacturer.as_ref().map(|record| record.reference());
                let unmet = unmet_requirements(&selection);
                if manufacturer.is_some() && manufacturer != edit.original_manufacturer && !unmet.is_empty() {
                    // The engine refuses this choice too, but its message carries the findings as JSON for agents.
                    return Err(unmet.join("\n"));
                }
                if manufacturer != edit.original_manufacturer {
                    params["manufacturer"] = json!(manufacturer);
                    if let Some(record) = &selection.manufacturer {
                        params["manufacturer_digest"] = json!(pcbcraft_engine::library::sources::manufacturer_digest(record));
                    }
                }
                self.session.apply(SET_PART, &params).map_err(|error| error.to_string())?;
                Ok(())
            });
            match result {
                Ok(()) => {
                    self.views.sync(&self.session);
                    self.dialog = Dialog::None;
                    if let Some(mut review) = edit.update_review.take() {
                        review.invalidate_review();
                        self.resume_board_update(review);
                    }
                    self.repaint_editors(ctx);
                }
                Err(error) => {
                    edit.error = Some(error);
                    edit.reveal_error = true;
                    self.dialog = Dialog::NativePart(Box::new(edit));
                }
            }
        } else if action.close {
            self.dialog = Dialog::None;
            if let Some(review) = edit.update_review.take() {
                self.resume_board_update(review);
            }
            self.repaint_editors(ctx);
        } else {
            self.dialog = Dialog::NativePart(Box::new(edit));
        }
    }
}

/// One sentence per finding of the engine's compatibility report, using category field names and
/// the value text the form shows. Empty when the selection meets its requirements or has no MPN.
fn unmet_requirements(selection: &Selection) -> Vec<String> {
    let compatibility = selection.compatibility();
    compatibility["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|finding| {
            let id = finding["field"].as_str().unwrap_or_default();
            let name = selection.resolved.category.as_ref().and_then(|category| category.fields.get(id)).map_or(id, |field| field.name.as_str());
            finding_text(finding, name)
        })
        .collect()
}

/// A missed requirement reads "Resistance 100 mΩ does not meet 4.7 kΩ to 5.1 kΩ."; a finding that
/// carries a reason instead (a different package, an unknown specification) gives that reason,
/// after the field name unless the finding is about the package.
fn finding_text(finding: &serde_json::Value, name: &str) -> String {
    let requirement = serde_json::from_value::<Requirement>(finding["requirement"].clone());
    let specification = serde_json::from_value::<Value>(finding["specification"].clone());
    let reason = finding["reason"].as_str().unwrap_or("Manufacturer specification does not meet the requirement.");
    match (requirement, specification) {
        (Ok(requirement), Ok(specification)) => format!("{name} {} does not meet {}.", specification.display(), requirement_text(&requirement)),
        _ if finding["field"] == "package" => reason.to_owned(),
        _ => format!("{name}: {reason}"),
    }
}

/// A requirement in the form's operator words and value formatting, such as "4.7 kΩ to 5.1 kΩ".
pub(crate) fn requirement_text(requirement: &Requirement) -> String {
    match requirement {
        Requirement::Exact { value } => value.display(),
        Requirement::AtLeast { value } => format!("at least {}", value.display()),
        Requirement::AtMost { value } => format!("at most {}", value.display()),
        Requirement::Range { minimum, maximum } => format!("{} to {}", minimum.display(), maximum.display()),
        Requirement::OneOf { values } => format!("one of {}", values.iter().map(Value::display).collect::<Vec<_>>().join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::{Requirement, Value, finding_text, requirement_text};
    use serde_json::json;

    /// Every requirement operator and finding kind reads as a sentence in the form's vocabulary.
    #[test]
    fn findings_read_as_sentences_with_form_values() {
        let ohms = |value: &str| Value::Quantity { value: value.into(), unit: "Ohm".into() };
        assert_eq!(requirement_text(&Requirement::Exact { value: ohms("10000") }), "10 kΩ");
        assert_eq!(requirement_text(&Requirement::AtLeast { value: ohms("4700") }), "at least 4.7 kΩ");
        assert_eq!(requirement_text(&Requirement::AtMost { value: ohms("5100") }), "at most 5.1 kΩ");
        assert_eq!(requirement_text(&Requirement::OneOf { values: vec![ohms("4700"), ohms("5100")] }), "one of 4.7 kΩ, 5.1 kΩ");
        let range = Requirement::Range { minimum: ohms("4700"), maximum: ohms("5100") };
        let missed = json!({"field":"pcbcraft:resistance","status":"does_not_meet","requirement":range,"specification":ohms("0.1")});
        assert_eq!(finding_text(&missed, "Resistance"), "Resistance 100 mΩ does not meet 4.7 kΩ to 5.1 kΩ.");
        let package = json!({"field":"package","status":"does_not_meet","reason":"Selected package differs from the manufacturer's package."});
        assert_eq!(finding_text(&package, "package"), "Selected package differs from the manufacturer's package.");
        let unknown = json!({"field":"pcbcraft:tolerance","status":"unknown","reason":"Manufacturer specification is unknown."});
        assert_eq!(finding_text(&unknown, "Tolerance"), "Tolerance: Manufacturer specification is unknown.");
    }
}
