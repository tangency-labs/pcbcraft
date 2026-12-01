//! Editable component metadata and physical field appearance share the property transaction.
use super::*;
use pcbcraft_engine::schematic::{
    TextAlign,
    fields::{self, Field, Layout, Layouts, Metadata},
};
use std::collections::BTreeMap;

/// Text drafts preserve invalid physical input until corrected or cancelled.
#[derive(Clone, Debug)]
pub(crate) struct Appearance {
    layout: Layout,
    automatic: bool,
    x: String,
    y: String,
    height: String,
    original: Layout,
}

impl Appearance {
    /// Capture an explicit layout or the field's automatic default in the active display unit.
    pub(crate) fn new(layout: Layout, unit: Unit) -> Self {
        let point = layout.offset.unwrap_or(Point { x_nm: 0, y_nm: 0 });
        Self {
            automatic: layout.offset.is_none(),
            x: units::edit_label(point.x_nm, unit),
            y: units::edit_label(point.y_nm, unit),
            height: units::edit_label(layout.height_nm, unit),
            original: layout.clone(),
            layout,
        }
    }

    /// Parse complete physical values before changing any component field or placement.
    pub(crate) fn read(&self, unit: Unit) -> Result<Layout, String> {
        let mut layout = self.layout.clone();
        layout.offset = if self.automatic {
            None
        } else {
            Some(Point {
                x_nm: units::parse_length(&self.x, unit).map_err(|e| format!("Text X: {e}"))?,
                y_nm: units::parse_length(&self.y, unit).map_err(|e| format!("Text Y: {e}"))?,
            })
        };
        layout.height_nm = units::parse_length(&self.height, unit).map_err(|e| format!("Text height: {e}"))?;
        Ok(layout)
    }

    /// Reformat valid drafts without applying them or overwriting invalid input.
    pub(crate) fn set_units(&mut self, from: Unit, to: Unit) {
        for value in [&mut self.x, &mut self.y, &mut self.height] {
            if let Ok(nm) = units::parse_length(value, from) {
                *value = units::edit_label(nm, to);
            }
        }
    }
    /// Show the shared physical text controls; the caller owns default/reset policy.
    fn controls(&mut self, ui: &mut Ui, handle: &str) -> bool {
        use pcbcraft_chrome::{automation, controls};

        ui.horizontal_wrapped(|ui| {
            controls::named_checkbox(ui, &mut self.layout.show_name, "Show name", format!("{handle}:show_name"));
            controls::named_checkbox(ui, &mut self.automatic, "Automatic position", format!("{handle}:automatic"));
        });
        if !self.automatic {
            chrome::named_text(ui, "Text X", &mut self.x, format!("{handle}:x"));
            chrome::named_text(ui, "Text Y", &mut self.y, format!("{handle}:y"));
        }
        chrome::named_text(ui, "Text height", &mut self.height, format!("{handle}:height"));
        chrome::field(ui, "Text rotation", |ui| {
            let response = controls::Choice::from_id_salt("field_rotation")
                .selected_text(format!("{}°", self.layout.rotation))
                .show_ui(ui, |ui| {
                    for rotation in [0, 90, 180, 270] {
                        let response = ui.selectable_value(&mut self.layout.rotation, rotation, format!("{rotation}°"));
                        automation::publish(ui, &response, format!("{handle}:rotation:{rotation}"));
                    }
                })
                .response
                .accessible_name("Field rotation");
            automation::publish(ui, &response, format!("{handle}:rotation"));
        });
        chrome::field(ui, "Align", |ui| {
            let response = controls::Choice::from_id_salt("text_align")
                .selected_text(match self.layout.align {
                    TextAlign::Start => "Left",
                    TextAlign::Middle => "Center",
                    TextAlign::End => "Right",
                })
                .show_ui(ui, |ui| {
                    for (align, key, label) in
                        [(TextAlign::Start, "left", "Left"), (TextAlign::Middle, "center", "Center"), (TextAlign::End, "right", "Right")]
                    {
                        let response = ui.selectable_value(&mut self.layout.align, align, label);
                        automation::publish(ui, &response, format!("{handle}:align:{key}"));
                    }
                })
                .response
                .accessible_name("Field text alignment");
            automation::publish(ui, &response, format!("{handle}:align"));
        });
        controls::named_button(ui, true, "Reset appearance", format!("{handle}:reset")).clicked()
    }
}

/// Build editable appearance drafts without materializing absent automatic layouts in saves.
pub(super) fn appearances(metadata: &Metadata, layouts: &Layouts, unit: Unit) -> BTreeMap<String, Appearance> {
    ["reference", "value"]
        .into_iter()
        .chain(metadata.fields.keys().map(String::as_str))
        .map(|id| {
            let layout = layouts.get(id).cloned().unwrap_or_else(|| Layout { visible: matches!(id, "reference" | "value"), ..Layout::default() });
            (id.to_owned(), Appearance::new(layout, unit))
        })
        .collect()
}

impl Edit {
    /// Keep implicit defaults implicit; remove appearance only when its optional field is removed.
    pub(super) fn layouts(&self) -> Result<Layouts, String> {
        let mut layouts = self.original_layout.clone();
        layouts.retain(|id, _| fields::known(id, &self.metadata));
        for (id, draft) in &self.appearance {
            if !fields::known(id, &self.metadata) {
                continue;
            }
            let layout = draft.read(self.units)?;
            if layout != draft.original {
                layouts.insert(id.clone(), layout);
            }
        }
        fields::validate_layouts(&layouts, &self.metadata)?;
        Ok(layouts)
    }

    /// Standard optional fields remain absent until authored; custom fields have independent IDs.
    pub(super) fn metadata_fields(&mut self, ui: &mut Ui) -> bool {
        let scope = self.scope();
        chrome::field_header(ui);
        let reference = row(ui, "Reference", &mut self.reference, self.appearance.get_mut("reference"), None, &format!("{scope}:reference"));
        if !self.focused {
            reference.request_focus();
            self.focused = true;
        }
        self.designator_lock(ui);
        let value = row(ui, "Value", &mut self.value, self.appearance.get_mut("value"), None, &format!("{scope}:value"));
        let enter = (reference.lost_focus() || value.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
        for (id, name) in fields::STANDARD {
            let mut value = self.metadata.fields.get(id).map(|f| f.value.clone()).unwrap_or_default();
            if row(ui, name, &mut value, self.appearance.get_mut(id), (id == "datasheet").then_some(name), &format!("{scope}:field:{id}")).changed() {
                if value.is_empty() {
                    self.metadata.fields.remove(id);
                    self.appearance.remove(id);
                } else {
                    self.metadata.fields.insert(id.into(), Field { name: name.into(), value });
                    self.appearance.entry(id.into()).or_insert_with(|| {
                        Appearance::new(
                            self.original_layout.get(id).cloned().unwrap_or_else(|| Layout { visible: false, ..Layout::default() }),
                            self.units,
                        )
                    });
                }
            }
        }
        let mut remove = None;
        for (id, field) in &mut self.metadata.fields {
            if fields::STANDARD.iter().any(|(key, _)| *key == id) {
                continue;
            }
            ui.push_id(id, |ui| {
                let handle = format!("{scope}:field:{id}");
                ui.separator();
                chrome::named_text(ui, "Field name", &mut field.name, format!("{handle}:name"));
                row(ui, &field.name, &mut field.value, self.appearance.get_mut(id), Some(&field.name), &handle);
                if pcbcraft_chrome::controls::named_button(ui, true, "Remove field", format!("{handle}:remove")).clicked() {
                    remove = Some(id.clone());
                }
            });
        }
        if let Some(id) = remove {
            self.metadata.fields.remove(&id);
            self.appearance.remove(&id);
        }
        let mut added = None;
        ui.horizontal(|ui| {
            let enabled = self.metadata.fields.len() < 64;
            if pcbcraft_chrome::controls::named_button(ui, enabled, "Add field", format!("{scope}:add_field")).clicked() {
                added = Some("Field");
            }
            if pcbcraft_chrome::controls::named_button(ui, enabled, "Add link", format!("{scope}:add_link")).clicked() {
                added = Some("Link");
            }
        });
        if let Some(kind) = added {
            let id = match fields::new_id() {
                Ok(id) => id,
                Err(error) => {
                    self.refuse(error);
                    return false;
                }
            };
            let name = (1..=65)
                .map(|n| format!("{kind} {n}"))
                .find(|name| !self.metadata.fields.values().any(|f| f.name.eq_ignore_ascii_case(name)))
                .unwrap_or_default();
            self.metadata.fields.insert(id.clone(), Field { name, value: String::new() });
            self.appearance.insert(id, Appearance::new(Layout { visible: false, ..Layout::default() }, self.units));
        }
        enter
    }

    /// Each field's controls edit the same draft as canvas movement, with offsets in symbol space.
    pub(super) fn field_appearance(&mut self, ui: &mut Ui) {
        let scope = format!("{}:appearance:field", self.scope());
        let names: Vec<_> = [("reference".to_owned(), "Reference".to_owned()), ("value".to_owned(), "Value".to_owned())]
            .into_iter()
            .chain(self.metadata.fields.iter().map(|(id, f)| (id.clone(), f.name.clone())))
            .collect();
        if !names.iter().any(|(id, _)| id == &self.appearance_field) {
            self.appearance_field = "reference".into();
        }
        chrome::field(ui, "Field", |ui| {
            let current = names.iter().find(|(id, _)| id == &self.appearance_field).map(|(_, name)| name.as_str()).unwrap_or("Reference");
            let response = pcbcraft_chrome::controls::Choice::from_id_salt("appearance_field")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for (id, name) in &names {
                        let response = ui.selectable_value(&mut self.appearance_field, id.clone(), name);
                        pcbcraft_chrome::automation::publish(ui, &response, format!("{scope}:{id}"));
                    }
                })
                .response
                .accessible_name("Field appearance target");
            pcbcraft_chrome::automation::publish(ui, &response, &scope);
        });
        let Some(draft) = self.appearance.get_mut(&self.appearance_field) else { return };
        ui.push_id(&self.appearance_field, |ui| {
            if draft.controls(ui, &format!("{scope}:{}:layout", self.appearance_field)) {
                *draft = Appearance::new(
                    Layout { visible: matches!(self.appearance_field.as_str(), "reference" | "value"), ..Layout::default() },
                    self.units,
                );
                draft.original = self.original_layout.get(&self.appearance_field).cloned().unwrap_or_else(|| draft.original.clone());
            }
        });
    }

    /// Attributes store component intent independently of displayed text; consumers inspect the
    /// same flags through the engine. Unsupported exporters do not fabricate output from them.
    pub(super) fn attributes(&mut self, ui: &mut Ui) {
        let a = &mut self.metadata.attributes;
        pcbcraft_chrome::controls::checkbox(ui, &mut a.do_not_populate, "Do not populate");
        pcbcraft_chrome::controls::checkbox(ui, &mut a.exclude_from_bom, "Exclude from bill of materials");
        pcbcraft_chrome::controls::checkbox(ui, &mut a.exclude_from_board, "Exclude from board");
        pcbcraft_chrome::controls::checkbox(ui, &mut a.exclude_from_simulation, "Exclude from simulation");
        pcbcraft_chrome::controls::checkbox(ui, &mut a.exclude_from_position_files, "Exclude from pick-and-place files")
            .on_hover_text("Omit from assembly position exports. PCBcraft stores this setting; export generation is not implemented yet.");
    }
}

/// Field content and visibility share a row so routine editing does not require another page.
fn row(ui: &mut Ui, name: &str, value: &mut String, appearance: Option<&mut Appearance>, link: Option<&str>, handle: &str) -> egui::Response {
    chrome::field_row(ui, name, value, appearance.map(|appearance| &mut appearance.layout.visible), link, handle)
}
