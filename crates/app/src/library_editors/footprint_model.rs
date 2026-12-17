//! Edit a linked default in one footprint history entry, preserving unrelated imported bodies.
use super::*;
use crate::part_documents::form::{ALIGNMENT_FIELDS, alignment_values, parse_alignment};
use pcbcraft_chrome::controls;
use pcbcraft_engine::{
    board::{definition::FootprintDefinition, footprint_assets::default_step},
    library::{
        parts::{Alignment, Reference},
        sources::{self, Key},
    },
};
use std::sync::Arc;

#[derive(Debug)]
pub(crate) struct Draft {
    document: u64,
    revision: u64,
    footprint: Arc<FootprintDefinition>,
    selected: String,
    fields: Vec<(String, String)>,
    pub(crate) preview: crate::model_preview::State,
    error: Option<String>,
}

fn label(model: &Reference) -> String {
    format!("{}/{} r{}", model.library, model.id, model.revision)
}

impl Document {
    pub(super) fn model_section(&mut self, ui: &mut Ui, scope: &str) {
        properties::section(ui, "3D model");
        let item = self.session.snapshot();
        if let Some(link) = default_step::read(&item.assets, &item.imported_body_models) {
            ui.label(label(&link.model));
        }
        ui.horizontal_wrapped(|ui| {
            for (action, title, import) in [("browse", "Browse…", false), ("import", "Import STEP…", true)] {
                if controls::named_button(ui, !self.pending_any(), title, format!("{scope}:model:{action}")).clicked() {
                    self.model_requested = Some(import);
                }
            }
        });
    }
}

impl PcbApp {
    pub(crate) fn begin_footprint_model(&mut self, ctx: &Context, document: u64, import: bool) -> Result<(), String> {
        let doc = self.library_editors.documents.get(&document).ok_or("Footprint closed.")?;
        let revision = doc.session.revision();
        if doc.pending_any() {
            return Err("Apply or reset pending footprint fields first.".into());
        }
        let item = doc.session.snapshot();
        let footprint = Arc::new(item.draft_footprint()?);
        if import {
            return self.import_footprint_step(ctx, document, revision);
        }
        let link = default_step::read(&item.assets, &item.imported_body_models);
        let values = alignment_values(link.as_ref().and_then(|l| l.alignment));
        let fields = ALIGNMENT_FIELDS.into_iter().zip(values).map(|((_, key), v)| (key.into(), v)).collect();
        self.dialog = Dialog::FootprintModel(Box::new(Draft {
            document,
            revision,
            footprint,
            fields,
            selected: link.map(|l| label(&l.model)).unwrap_or_default(),
            preview: Default::default(),
            error: None,
        }));
        Ok(())
    }

    pub(super) fn assign_footprint_model(
        &mut self,
        document: u64,
        revision: u64,
        binding: Option<(Reference, Option<Alignment>)>,
    ) -> Result<(), String> {
        let doc = self.library_editors.documents.get(&document).ok_or("Footprint closed.")?;
        if doc.pending_any() || doc.session.revision() != revision {
            return Err("Footprint changed. Reopen the model chooser.".into());
        }
        let item = doc.session.snapshot();
        let mut assets = item.assets.clone();
        let mut imported_body_models = item.imported_body_models.clone();
        let record = if let Some((model, alignment)) = binding {
            let key = Key { library: model.library, id: model.id, revision: model.revision, kind: sources::Kind::Model };
            Some((self.session.libraries().item(&key)?.model().ok_or("Model unavailable.")?, alignment))
        } else {
            None
        };
        default_step::replace(&mut assets, &mut imported_body_models, record.as_ref().map(|(r, a)| (r.as_ref(), *a)))?;
        self.library_editors.edit(
            document,
            revision,
            Action::SetFootprintAssets { assets, imported_body_models, reference_images: item.reference_images.clone() },
        )
    }

    pub(crate) fn footprint_model_dialog(&mut self, ctx: &Context, mut draft: Box<Draft>) {
        let mut close = false;
        let dismissed = shell::scrolling_dialog_width(ctx, "footprint_model", "Footprint 3D model", 720.0, |ui| {
            let choices: BTreeMap<_, _> = self
                .session
                .libraries()
                .search_revisions("", Some(sources::Kind::Model))
                .into_iter()
                .filter(|(_, i)| !self.session.libraries().conflicting(&i.key))
                .filter_map(|(_, i)| i.model().map(|r| (label(&r.reference()), (i.key.clone(), r))))
                .collect();
            let mut options = vec![("", "No default".into())];
            options.extend(choices.iter().map(|(key, (_, r))| (key.as_str(), format!("{} · {} r{}", r.name, r.library, r.revision))));
            properties::named_choice(ui, "3D model", "footprint_model", &mut draft.selected, &options, "footprint_model:choose");
            let binding = if draft.selected.is_empty() {
                Ok(None)
            } else if let Some((key, record)) = choices.get(&draft.selected) {
                let mut alignment = Ok(None);
                ui.columns(2, |cols| {
                    properties::section(&mut cols[0], "Alignment (mm, °)");
                    for ((title, key), (_, text)) in ALIGNMENT_FIELDS.iter().zip(&mut draft.fields) {
                        properties::named_text(&mut cols[0], title, text, format!("footprint_model:{key}"));
                    }
                    alignment = parse_alignment(&draft.fields);
                    if let Ok(a) = alignment {
                        self.footprint_model_preview(&mut cols[1], &mut draft.preview, key.clone(), record.clone(), draft.footprint.clone(), a);
                    }
                });
                alignment.map(|a| Some((record.reference(), a)))
            } else {
                Err(format!("Unavailable model {}", draft.selected))
            };
            if let Some(error) = binding.as_ref().err().or(draft.error.as_ref()) {
                ui.colored_label(pcbcraft_chrome::Tokens::get().error, error);
            }
            ui.horizontal_wrapped(|ui| {
                if controls::named_button(ui, true, "Import STEP…", "footprint_model:import").clicked() {
                    draft.error = self.import_footprint_step(ctx, draft.document, draft.revision).err();
                    close = draft.error.is_none();
                }
                if controls::named_button(ui, true, "Cancel", "footprint_model:cancel").clicked() {
                    close = true;
                }
                if controls::named_button(ui, binding.is_ok(), "Apply", "footprint_model:apply").clicked()
                    && let Ok(binding) = binding
                {
                    draft.error = self.assign_footprint_model(draft.document, draft.revision, binding).err();
                    close = draft.error.is_none();
                }
            });
        });
        if !dismissed && !close {
            self.dialog = Dialog::FootprintModel(draft);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn default_chip_model_round_trips_with_alignment_and_undo() {
        let mut app = PcbApp::default();
        let definition = app.session.libraries().footprint("basic-components", "resistor-0603", 4).unwrap();
        let item = Item::from_footprint(&definition).unwrap();
        let id = app.library_editors.open(item, false).unwrap();
        let rev = app.library_editors.documents[&id].session.revision();
        let model = Reference { library: "basic-components".into(), id: "chip-resistor-0603".into(), revision: 1 };
        let alignment = parse_alignment(&["0", "0", "0.1", "0", "0", "90"].map(|s| (String::new(), s.into()))).unwrap();
        app.assign_footprint_model(id, rev, Some((model.clone(), alignment))).unwrap();
        assert!(app.assign_footprint_model(id, rev, None).is_err());
        let doc = &app.library_editors.documents[&id];
        let fp = doc.session.snapshot().draft_footprint().unwrap();
        let link = default_step::read(&fp.assets, &fp.imported_body_models).unwrap();
        assert_eq!(link.resolve(app.session.libraries()).unwrap().reference(), model);
        assert_eq!(link.alignment, alignment);
        app.library_editors.edit(id, doc.session.revision(), Action::Undo).unwrap();
        assert!(app.library_editors.documents[&id].session.snapshot().assets.is_empty());
    }
}
