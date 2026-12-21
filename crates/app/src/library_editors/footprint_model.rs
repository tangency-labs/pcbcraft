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
                if import && self.local.is_some() {
                    continue;
                }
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
        let (selected, alignment) = if doc.local.is_some() {
            let inventory = self.project_library_inventory()?;
            project_binding(&footprint, &inventory)?
        } else {
            (link.as_ref().map(|l| label(&l.model)).unwrap_or_default(), link.and_then(|l| l.alignment))
        };
        let values = alignment_values(alignment);
        let fields = ALIGNMENT_FIELDS.into_iter().zip(values).map(|((_, key), v)| (key.into(), v)).collect();
        self.dialog =
            Dialog::FootprintModel(Box::new(Draft { document, revision, footprint, fields, selected, preview: Default::default(), error: None }));
        Ok(())
    }

    /// Sets or clears (`binding: None`) the footprint's default 3D model, as chosen in the model chooser.
    ///
    /// Refuses with "Footprint changed. Reopen the model chooser." when the document has pending field
    /// edits or its session revision is no longer `revision`, the one the chooser opened at. It also
    /// refuses when the document is closed or the chosen model can't be resolved. A project-local
    /// footprint resolves the model in the project library inventory and must still pass the project
    /// binding check; any other footprint resolves it in the open library sources.
    ///
    /// For a project-local footprint the binding is stored as an imported body rather than a linked
    /// default: it replaces the footprint's last imported body and its asset, and points the asset at
    /// the packaged copy, or else at the linked STEP source. Imported bodies store the inverse rotation
    /// of the linked default (`Rz(-z)·Ry(-y)·Rx(-x)` instead of `Rx(x)·Ry(y)·Rz(z)`), so the alignment's
    /// `rotation_mdeg` is converted with [`RotationMdeg::inverse`](pcbcraft_engine::library::parts::RotationMdeg::inverse)
    /// and a compound turn keeps the orientation the chooser previewed. When the chooser's rotation is
    /// still the value derived from the replaced body, its stored angles are kept exactly instead:
    /// the rounded inverse isn't an exact involution for every compound turn, so an unchanged Apply
    /// would otherwise move one angle by a millidegree. The two are compared with a zero rotation
    /// and no rotation treated alike, as the chooser's form parses them, so stored angles whose
    /// inverse displays as zero (such as `(180000, 180000, 180000)`) are kept too.
    ///
    /// Nothing is written until every check passes. Then the edit commits as one `SetFootprintAssets`
    /// action (one footprint history entry) through the shared document edit path at `revision`.
    /// A refusal leaves the document unchanged.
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
        let local = doc.local.is_some();
        let chosen_rotation = chooser_rotation(binding.as_ref().and_then(|(_, alignment)| *alignment));
        let record = if let Some((model, alignment)) = binding {
            let key = Key { library: model.library, id: model.id, revision: model.revision, kind: sources::Kind::Model };
            let record = if local {
                self.project_library_inventory()?.item(&key).and_then(|item| item.model())
            } else {
                self.session.libraries().item(&key)?.model()
            };
            Some((record.ok_or("Model unavailable.")?, alignment))
        } else {
            None
        };
        // The stored rotation of the body being replaced, kept when the chooser's rotation is still
        // the one derived from it (`Some(None)` keeps a body without a stored rotation).
        let mut kept_rotation = None;
        if local {
            let (_, derived) = project_binding(&item.draft_footprint()?, self.project_library_inventory()?.as_ref())?;
            if let Some(body) = imported_body_models.pop() {
                assets.retain(|a| Some(&a.id) != body.asset.as_ref());
                if chooser_rotation(derived) == chosen_rotation {
                    kept_rotation = Some(body.rotation_mdeg);
                }
            }
        }
        default_step::replace(&mut assets, &mut imported_body_models, record.as_ref().map(|(r, a)| (r.as_ref(), *a)))?;
        if local && let Some((record, _)) = record {
            let asset = assets.last_mut().ok_or("Missing STEP asset.")?;
            let body = imported_body_models.last_mut().ok_or("Missing STEP body.")?;
            let project = self.session.project().ok_or("Project closed.")?;
            if project.embedded_model_bytes(&record).is_some() {
                asset.path = format!("assets/{}.step", record.geometry.sha256);
                asset.storage = pcbcraft_engine::board::footprint_assets::Storage::Packaged;
                body.source_path = Some(record.name.clone());
            } else {
                // Preserve the external binding even when the source is temporarily offline.
                let source = project
                    .linked_step_sources()
                    .into_iter()
                    .find(|(_, hash, _)| hash == &asset.sha256)
                    .ok_or("No linked STEP source for this model.")?;
                body.source_path = Some(source.0);
            }
            match kept_rotation {
                // An unchanged chooser rotation keeps the stored angles, even when the form left
                // a zero rotation out: inverting the rounded inverse again can move a compound
                // turn by a millidegree, and a dropped field would lose the stored triple.
                Some(stored) => body.rotation_mdeg = stored,
                None => {
                    if let Some(r) = &mut body.rotation_mdeg {
                        let imported = pcbcraft_engine::library::parts::RotationMdeg { x: r.x, y: r.y, z: r.z }.inverse();
                        (r.x, r.y, r.z) = (imported.x, imported.y, imported.z);
                    }
                }
            }
        }
        self.library_editors.edit(
            document,
            revision,
            Action::SetFootprintAssets { assets, imported_body_models, reference_images: item.reference_images.clone() },
        )
    }

    pub(crate) fn footprint_model_dialog(&mut self, ctx: &Context, mut draft: Box<Draft>) {
        let mut close = false;
        let dismissed = shell::scrolling_dialog_width(ctx, "footprint_model", "Footprint 3D model", 720.0, |ui| {
            let owner = self.library_editors.documents.get(&draft.document).and_then(|doc| doc.local.as_ref()).map(|d| d.owner);
            let choices: BTreeMap<_, _> = if owner.is_some() {
                self.project_library_inventory()
                    .ok()
                    .into_iter()
                    .flat_map(|inv| {
                        inv.entries()
                            .filter_map(|e| {
                                let r = e.item.model()?;
                                let project = self.session.project()?;
                                if project.embedded_model_bytes(&r).is_none() && project.linked_model_size(&r.geometry.sha256).is_none() {
                                    return None;
                                }
                                Some((label(&r.reference()), (e.item.key.clone(), r)))
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect()
            } else {
                self.session
                    .libraries()
                    .search_revisions("", Some(sources::Kind::Model))
                    .into_iter()
                    .filter(|(_, i)| !self.session.libraries().conflicting(&i.key))
                    .filter_map(|(_, i)| i.model().map(|r| (label(&r.reference()), (i.key.clone(), r))))
                    .collect()
            };
            let mut options = vec![("", "No default".into())];
            if !draft.selected.is_empty() && !choices.contains_key(&draft.selected) {
                draft.selected = "unresolved".into();
                options.push(("unresolved", "Unavailable model".into()));
            }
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
                        self.footprint_model_preview(
                            &mut cols[1],
                            &mut draft.preview,
                            (owner, key.clone()),
                            record.clone(),
                            draft.footprint.clone(),
                            a,
                        );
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
                if owner.is_none() && controls::named_button(ui, true, "Import STEP…", "footprint_model:import").clicked() {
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

/// The rotation an alignment shows in the chooser, with a zero rotation and no rotation alike:
/// the form's parser leaves a zero rotation out, so both mean "not turned".
fn chooser_rotation(alignment: Option<Alignment>) -> Option<pcbcraft_engine::library::parts::RotationMdeg> {
    alignment.and_then(|a| a.rotation_mdeg).filter(|r| *r != pcbcraft_engine::library::parts::RotationMdeg::default())
}

/// A single-model chooser must never discard additional imported bodies or transforms.
fn project_binding(fp: &FootprintDefinition, inv: &sources::inventory::Inventory) -> Result<(String, Option<Alignment>), String> {
    let [body] = fp.imported_body_models.as_slice() else {
        if fp.imported_body_models.is_empty() {
            return Ok((String::new(), None));
        }
        return Err("This footprint has multiple model bodies.".into());
    };
    if body.scale_ppm.is_some_and(|s| (s.x, s.y, s.z) != (1_000_000, 1_000_000, 1_000_000))
        || body.opacity_ppm.is_some_and(|o| o != 1_000_000)
        || body.visible == Some(false)
    {
        return Err("This model has appearance settings that the chooser cannot preserve.".into());
    }
    let selected = fp
        .assets
        .iter()
        .find(|a| Some(&a.id) == body.asset.as_ref())
        .and_then(|asset| inv.entries().filter_map(|e| e.item.model()).find(|m| m.geometry.sha256 == asset.sha256))
        .map_or_else(|| "unresolved".to_owned(), |m| label(&m.reference()));
    // Imported bodies store the inverse of the native rotation; a compound turn needs the whole
    // inverse rotation, not each angle negated, or the preview and the board disagree.
    let rotation_mdeg = body.rotation_mdeg.map(|r| pcbcraft_engine::library::parts::RotationMdeg { x: r.x, y: r.y, z: r.z }.inverse());
    Ok((selected, Some(Alignment { offset: body.offset, rotation_mdeg })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn unresolved_body_allows_replacement_with_existing_offset() {
        let board = r#"(kicad_pcb (version 20260206)
            (footprint "Test:Part" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
                (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
                (model "absent.step" (offset (xyz 0 0 0.25)))))"#;
        let project = pcbcraft_engine::kicad_import::board::import_standalone_with_assets("Body", board, &mut |_| None).unwrap().project;
        let inv = sources::inventory::Inventory::for_browser(&project).unwrap();
        let fp = inv.entries().find_map(|entry| entry.item.footprint()).unwrap();
        let (choice, alignment) = project_binding(&fp, &inv).unwrap();
        assert_eq!(choice, "unresolved");
        assert_eq!(alignment.unwrap().offset.unwrap().z_nm, 250_000);
    }

    /// An imported body turned about all three axes previews in the chooser with the same
    /// orientation the 3D board view gives it: the transpose of its stored angles' rotation.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn compound_imported_rotation_previews_as_the_board_places_it() {
        let board = r#"(kicad_pcb (version 20260206)
            (footprint "Test:Part" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
                (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
                (model "absent.step" (rotate (xyz 20 30 40)))))"#;
        let project = pcbcraft_engine::kicad_import::board::import_standalone_with_assets("Body", board, &mut |_| None).unwrap().project;
        let inv = sources::inventory::Inventory::for_browser(&project).unwrap();
        let fp = inv.entries().find_map(|entry| entry.item.footprint()).unwrap();
        let stored = fp.imported_body_models[0].rotation_mdeg.unwrap();
        let stored = pcbcraft_engine::library::parts::RotationMdeg { x: stored.x, y: stored.y, z: stored.z };
        let board_axes = crate::model_frame::alignment_transform(Some(Alignment { offset: None, rotation_mdeg: Some(stored) })).axes;
        let (_, alignment) = project_binding(&fp, &inv).unwrap();
        let preview_axes = crate::model_frame::alignment_transform(alignment).axes;
        for i in 0..3 {
            for j in 0..3 {
                assert!((preview_axes[i][j] - board_axes[j][i]).abs() < 1e-4, "{preview_axes:?} vs transpose of {board_axes:?}");
            }
        }
    }

    /// A project with one footprint whose embedded body has the KiCad `rotate` angles `xyz`,
    /// opened as a project-local footprint document: the app, the document ID and the model.
    #[allow(clippy::unwrap_used)]
    fn local_footprint_with_body(xyz: &str) -> (PcbApp, u64, Reference) {
        let sheet = r#"(kicad_sch (version 20231120)
            (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
               (symbol "R_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
            (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1") (property "Value" "1k")))"#;
        let board = format!(
            r#"(kicad_pcb (version 20260206)
                (footprint "Test:Body" (layer "F.Cu") (at 10 10) (property "Reference" "R1")
                   (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
                   (model "body.step" (offset (xyz 0 0 0.25)) (rotate (xyz {xyz})))))"#
        );
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Body.kicad_sch");
        let pcb = path.with_extension("kicad_pcb");
        std::fs::write(&path, sheet).unwrap();
        std::fs::write(&pcb, board).unwrap();
        std::fs::write(folder.path().join("body.step"), include_bytes!("../../../geometry/tests/fixtures/step/box.step")).unwrap();
        let options = pcbcraft_storage::kicad::ModelOptions { embed: true, directories: Vec::new() };
        let project = pcbcraft_storage::kicad::import_with_models(&path, Some(&pcb), None, Some(&options)).unwrap().project;
        let ctx = Context::default();
        let mut app = PcbApp::default();
        app.session.open_snapshot(project.clone());
        app.place_library_workspace(&ctx, pcbcraft_chrome::workspace::Placement::Here).unwrap();
        let inv = app.project_library_inventory().unwrap();
        let footprint = inv.entries().find(|entry| entry.item.key.kind == sources::Kind::Footprint).unwrap().item.key.clone();
        let model = inv.entries().find_map(|entry| entry.item.model()).unwrap().reference();
        let view = app.views.active.id().0;
        let browse = serde_json::json!({"view":view,"scope":"project","library":footprint.library,"type":2,"item":footprint.id});
        app.run_window_command(&ctx, "app.library_browse", &browse).unwrap();
        app.edit_catalog_selection(&ctx, false).unwrap();
        let id = app.library_editors.documents.iter().find(|(_, doc)| doc.local.is_some()).map(|(id, _)| *id).unwrap();
        (app, id, model)
    }

    /// The single imported body of an open footprint document.
    #[allow(clippy::unwrap_used)]
    fn body(app: &PcbApp, id: u64) -> pcbcraft_engine::board::footprint_assets::BodyModel {
        let fp = app.library_editors.documents[&id].session.snapshot().draft_footprint().unwrap();
        assert_eq!(fp.imported_body_models.len(), 1);
        fp.imported_body_models[0].clone()
    }

    /// Open the chooser as the GUI does, apply `edit` to its six alignment fields (offset X, Y, Z
    /// in mm, then rotation X, Y, Z in degrees), parse them as Apply does and apply. Returns the
    /// stored body before and after.
    #[allow(clippy::unwrap_used)]
    fn apply_chooser(
        xyz: &str,
        edit: impl FnOnce(&mut [String; 6]),
    ) -> (pcbcraft_engine::board::footprint_assets::BodyModel, pcbcraft_engine::board::footprint_assets::BodyModel) {
        let (mut app, id, model) = local_footprint_with_body(xyz);
        let before = body(&app, id);
        app.begin_footprint_model(&Context::default(), id, false).unwrap();
        let crate::Dialog::FootprintModel(draft) = std::mem::take(&mut app.dialog) else { panic!("the chooser did not open") };
        let mut texts: [String; 6] = std::array::from_fn(|i| draft.fields[i].1.clone());
        edit(&mut texts);
        let fields: Vec<(String, String)> = draft.fields.iter().zip(texts).map(|((key, _), text)| (key.clone(), text)).collect();
        let alignment = parse_alignment(&fields).unwrap();
        app.assign_footprint_model(id, draft.revision, Some((model, alignment))).unwrap();
        (before, body(&app, id))
    }

    /// An unchanged Apply keeps a compound stored rotation exactly, even though inverting the
    /// chooser's rounded value again would move Y from 30000 to 29999 (review of #1818).
    #[test]
    #[allow(clippy::unwrap_used)]
    fn unchanged_apply_keeps_a_compound_rotation_exactly() {
        let (before, after) = apply_chooser("20 30 40", |_| {});
        let stored = before.rotation_mdeg.unwrap();
        let derived = pcbcraft_engine::library::parts::RotationMdeg { x: stored.x, y: stored.y, z: stored.z }.inverse();
        assert_ne!(derived.inverse(), pcbcraft_engine::library::parts::RotationMdeg { x: stored.x, y: stored.y, z: stored.z });
        assert_eq!(after.rotation_mdeg, before.rotation_mdeg);
        assert_eq!(after.offset, before.offset);
    }

    /// Changing only the offset keeps the compound rotation exactly and stores the new offset.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn offset_only_apply_keeps_a_compound_rotation_exactly() {
        let (before, after) = apply_chooser("20 30 40", |texts| (texts[0], texts[2]) = ("1".into(), "0.5".into()));
        assert_eq!(after.rotation_mdeg, before.rotation_mdeg);
        assert_eq!(after.offset.map(|o| (o.x_nm, o.y_nm, o.z_nm)), Some((1_000_000, 0, 500_000)));
        assert_ne!(after.offset, before.offset);
    }

    /// Stored angles whose inverse shows as no rotation in the chooser, here a half turn about
    /// every axis, are kept exactly by an unchanged Apply and by an offset-only edit, although
    /// the form's parser drops the zero rotation (review of #1818).
    #[test]
    #[allow(clippy::unwrap_used)]
    fn apply_keeps_stored_angles_that_show_as_no_rotation() {
        let (before, after) = apply_chooser("180 180 180", |texts| assert_eq!(texts[3..], ["0", "0", "0"].map(String::from)));
        assert_eq!(before.rotation_mdeg.map(|r| (r.x, r.y, r.z)), Some((180_000, 180_000, 180_000)));
        assert_eq!(after.rotation_mdeg, before.rotation_mdeg);
        assert_eq!(after.offset, before.offset);
        let (before, after) = apply_chooser("180 180 180", |texts| texts[0] = "2".into());
        assert_eq!(after.rotation_mdeg, before.rotation_mdeg);
        assert_eq!(after.offset.map(|o| (o.x_nm, o.z_nm)), Some((2_000_000, 250_000)));
    }

    /// A body turned about one axis round-trips exactly, unchanged or not.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn single_axis_apply_keeps_its_rotation_exactly() {
        let (before, after) = apply_chooser("0 0 90", |_| {});
        assert_eq!(after.rotation_mdeg, before.rotation_mdeg);
        assert_eq!(after.offset, before.offset);
    }

    /// An edited compound rotation is stored as the inverse of the chooser's angles, as the
    /// imported-body convention requires.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn edited_compound_rotation_is_stored_as_its_inverse() {
        use pcbcraft_engine::library::parts::RotationMdeg;
        let chosen = RotationMdeg { x: 10_000, y: 50_000, z: 70_000 };
        let (before, after) = apply_chooser("20 30 40", |texts| {
            for (text, value) in texts[3..].iter_mut().zip(["10", "50", "70"]) {
                *text = value.into();
            }
        });
        let stored = after.rotation_mdeg.unwrap();
        assert_eq!(RotationMdeg { x: stored.x, y: stored.y, z: stored.z }, chosen.inverse());
        assert_ne!(after.rotation_mdeg, before.rotation_mdeg);
        assert_eq!(after.offset, before.offset);
    }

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
