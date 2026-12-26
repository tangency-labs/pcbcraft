use super::*;
use crate::authoring::{
    Item as Draft, Kind as DraftKind,
    publishing::{new_library, prepare},
};

/// Pinned revisions coexist; current, newer, absent and conflicting sources never replace them.
#[test]
fn exact_revisions_status_and_deliberate_variants_remain_distinct() {
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    let first = prepare(Arc::new(Draft::new(DraftKind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let mut draft = first.item().as_ref().clone();
    draft.name = "Later symbol".into();
    let second = prepare(Arc::new(draft), &manifest, 1, Some(1), false).unwrap();
    let mut inventory = Inventory::default();
    inventory.insert(Definition::Symbol(first.item().symbol().unwrap()), "U1").unwrap();
    inventory.insert(Definition::Symbol(second.item().symbol().unwrap()), "U2").unwrap();
    let mut documents = first.documents().clone();
    documents.extend(second.documents().clone());
    documents.insert("library.json".into(), manifest.clone());
    let mut catalog = Catalog::default();
    catalog.install("source", Arc::new(super::super::NativeSource::load(&documents).unwrap())).unwrap();
    let rows: Vec<_> = inventory.entries().collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(inventory.status(&rows[0].item, &catalog), "Update available");
    assert_eq!(inventory.status(&rows[1].item, &catalog), "Matches source");
    // Higher revisions beside this identity, including the same ID in another kind/library,
    // cannot manufacture an update or keep a removed source available.
    let mut neighbors = super::super::Documents::from([("library.json".into(), manifest.clone())]);
    let mut neighbor = first.item().as_ref().clone();
    neighbor.id.push_str("-neighbor");
    neighbors.extend(prepare(Arc::new(neighbor), &manifest, 200, None, true).unwrap().documents().clone());
    let mut footprint = Draft::new(DraftKind::Footprint).unwrap();
    footprint.id = first.item().id.clone();
    neighbors.extend(prepare(Arc::new(footprint), &manifest, u32::MAX - 3, None, true).unwrap().documents().clone());
    catalog.install("neighbors", Arc::new(super::super::NativeSource::load(&neighbors).unwrap())).unwrap();
    let other_manifest = new_library("workshop-next", "Neighbor library", "MIT OR Apache-2.0").unwrap();
    let mut other = first.item().as_ref().clone();
    other.library = "workshop-next".into();
    let mut documents = prepare(Arc::new(other), &other_manifest, 200, None, true).unwrap().documents().clone();
    documents.insert("library.json".into(), other_manifest);
    catalog.install("other-library", Arc::new(super::super::NativeSource::load(&documents).unwrap())).unwrap();
    assert_eq!(inventory.status(&rows[0].item, &catalog), "Update available");
    assert_eq!(inventory.status(&rows[1].item, &catalog), "Matches source");
    catalog.remove("source").unwrap();
    assert!(rows.iter().all(|row| inventory.status(&row.item, &catalog) == "Source unavailable"));
    let mut conflicting = first.item().as_ref().clone();
    conflicting.name = "Conflicting symbol".into();
    let changed = prepare(Arc::new(conflicting), &manifest, 0, None, false).unwrap();
    let mut changed_docs = changed.documents().clone();
    changed_docs.insert("library.json".into(), manifest);
    catalog.install("source", Arc::new(super::super::NativeSource::load(&changed_docs).unwrap())).unwrap();
    assert_eq!(inventory.status(&rows[0].item, &catalog), "Conflict");
    assert_ne!(rows[0].item.name, "Conflicting symbol");
    let mut variant = Draft::new(DraftKind::Footprint).unwrap();
    variant.library = "project-owned-test".into();
    inventory.insert(Definition::Footprint(Arc::new(variant.footprint().unwrap())), "U3").unwrap();
    let variant = inventory.entries().find(|entry| entry.item.key.library == "project-owned-test").unwrap();
    assert_eq!(inventory.status(&variant.item, &catalog), "Project-only");
}

#[test]
fn kicad_sheet_libraries_group_only_identical_symbols() {
    let mut inventory = Inventory::default();
    let schematic = |more: &str, kind: &str| {
        format!(
            r#"(kicad_sch (version 20231120)
        (lib_symbols
         (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
            (symbol "R_1_1" (pin {kind} line (at -2.54 0 0) (length 1.27) (name "~") (number "1"))))
         (symbol "Test:C" (property "Reference" "C") (property "Value" "C")
            (symbol "C_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
        (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1")) {more})"#
        )
    };
    let extra = r#"(symbol (lib_id "Test:C") (at 40 40 0) (unit 1) (property "Reference" "C1"))"#;
    for (r, more, kind) in [("R1", "", "passive"), ("R2", extra, "passive"), ("R3", "", "input")] {
        let project = crate::kicad_import::import(&schematic(more, kind), "Source").unwrap().project;
        let component = project.components().find(|c| c.reference() == "R1").unwrap();
        inventory.insert(Definition::Symbol(component.definition.clone()), r).unwrap();
    }
    assert_eq!(inventory.entries().count(), 3);
    inventory.group_symbols();
    assert_eq!(inventory.entries().count(), 2);
    assert!(inventory.entries().any(|e| e.used_by == BTreeSet::from(["R1".into(), "R2".into()])));
    for key in inventory.aliases.keys() {
        assert!(inventory.item(key).is_some());
    }
}

#[test]
fn purchasing_identity_requires_both_fields_and_rejects_conflicts() {
    let mut fields = BTreeMap::from([("Manuf. Part #".to_owned(), " C-100 ".to_owned())]);
    assert_eq!(imported::purchasing_identity(&fields), None);
    fields.insert("MANUFACTURER".into(), "Example".into());
    assert_eq!(imported::purchasing_identity(&fields), Some(("Example", "C-100")));
    fields.insert("MPN".into(), "C-200".into());
    assert_eq!(imported::purchasing_identity(&fields), None);
}

#[test]
fn standalone_value_turns_upright_without_rotating_literal_art() {
    use crate::board::user_artwork::{Artwork, Field};
    let style =
        serde_json::json!({"height_nm":1000000,"width_nm":1000000,"stroke_nm":150000,"rotation_mdeg":180000,"horizontal":"start","vertical":"top"});
    let mut fields: Vec<Field> =
        serde_json::from_value(serde_json::json!([{"id":"field-2","name":"Value","value":"0.1u","visible":true,"role":"value","style":style}]))
            .unwrap();
    let mut artwork:Vec<Artwork>=serde_json::from_value(serde_json::json!([{"kind":"text","layer":{"kind":"technical","purpose":"fabrication","side":"mounting"},"text":{"at":{"x_nm":0,"y_nm":0},"style":style,"content":{"kind":"literal","value":"A"}}}])).unwrap();
    let original = artwork.clone();
    upright_import_labels(&mut artwork, &mut fields);
    let label = fields[0].style.unwrap();
    assert_eq!(label.rotation_mdeg, 0);
    assert_eq!(label.horizontal, Some(crate::schematic::TextAlign::End));
    assert_eq!(label.vertical, Some(crate::board::drawing::VerticalAlign::Bottom));
    assert_eq!(artwork, original);
}

#[test]
fn imported_revision_survives_reopen_before_reviewed_adoption() {
    use crate::library::sources::{APPLY_ADOPTION, PREVIEW_ADOPTION};
    use crate::persistence::{decode_packed, encode_packed};
    use serde_json::json;
    let project = crate::kicad_import::import(
        r#"(kicad_sch (version 20231120)
        (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
            (symbol "R_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
        (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1")))"#,
        "Local",
    )
    .unwrap()
    .project;
    let mut session = crate::Session::default();
    session.open_snapshot(project.clone());
    let inv = Inventory::for_browser(&project).unwrap();
    let original = &inv.entries().next().unwrap().item;
    let mut draft = Draft::edit_symbol(&original.symbol().unwrap()).unwrap();
    draft.name = "Edited resistor".into();
    let revision = session.revision();
    let save = |s: &mut crate::Session, r| s.save_import_item(project.id(), r, Some(&original.key), Kind::Symbol, draft.native().unwrap());
    #[derive(Debug, Default)]
    struct Events(std::sync::Mutex<Vec<String>>);
    impl crate::edits::EditObserver for Events {
        fn opened(&self, _: Arc<crate::Project>) {}
        fn committed(&self, edit: crate::edits::CommittedEdit) {
            self.0.lock().unwrap().push(edit.command);
        }
    }
    let events = Arc::new(Events::default());
    session.observe_edits(Some(events.clone()));
    let key = save(&mut session, revision).unwrap();
    assert_eq!(key.revision, 2);
    assert!(save(&mut session, revision).is_err());
    let current = session.revision();
    assert!(save(&mut session, current).is_err());
    assert_eq!(current, session.revision());
    assert_eq!(*events.0.lock().unwrap(), [super::super::SAVE_PROJECT_ITEM]);
    session.observe_edits(None);
    assert!(session.libraries().item(&key).is_err());
    let reopen = |s: &crate::Session| decode_packed(&encode_packed(s.snapshot().unwrap()).unwrap()).unwrap().project;
    let saved = reopen(&session);
    assert_eq!(Inventory::for_browser(&saved).unwrap().item(&key).unwrap().name, draft.name);
    let mut selection = crate::selection::Selection::default();
    selection.symbols.insert(saved.all_symbols().next().unwrap().id());
    let text = crate::clipboard::Fragment::capture(&saved, &selection).unwrap().to_text().unwrap();
    assert!(!text.contains("project-items.json") && !text.contains("Edited resistor"));
    let browser = Inventory::for_browser(&saved).unwrap();
    let mut overlay = browser.draft_catalog(session.libraries());
    overlay.index.insert(Key { revision: 3, ..key.clone() }, ("external".into(), 0));
    assert_eq!(browser.latest_key(&original.key, &overlay), Some(&key));
    assert_eq!(browser.status(original, &overlay), "Update available");
    let component = saved.components().next().unwrap();
    assert_eq!(component.definition.revision(), 1);
    let id = component.id();
    session.open_snapshot(saved);
    let mut params = json!({"instances":[id],"expected_revision":session.revision()});
    params["preview"] = session.execute(PREVIEW_ADOPTION, &params).unwrap()["preview"].clone();
    session.execute(APPLY_ADOPTION, &params).unwrap();
    let updated = reopen(&session);
    assert_eq!(updated.components().next().unwrap().definition.revision(), 2);
    assert!(Inventory::for_browser(&updated).unwrap().item(&original.key).is_some());
}

#[test]
fn missing_packaged_step_keeps_project_model_identity() {
    use crate::kicad_import::board::{ModelFile, import_standalone_with_assets};
    use crate::persistence::{decode_documents, encode_documents};
    let source = r#"(kicad_pcb (version 20260206)
        (footprint "Test:Part" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
            (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
            (model "body.step")))"#;
    let project = import_standalone_with_assets("Body", source, &mut |_| Some(ModelFile::Step(b"ISO-10303-21; body".to_vec()))).unwrap().project;
    let inventory = Inventory::for_browser(&project).unwrap();
    let model = inventory.entries().find(|e| e.item.model().is_some()).unwrap();
    let fp = &inventory.entries().find(|e| e.item.footprint().is_some()).unwrap().item;
    let mut session = crate::Session::default();
    session.open_snapshot(project.clone());
    session.save_import_item(project.id(), session.revision(), Some(&fp.key), Kind::Footprint, fp.canonical().clone()).unwrap();
    let mut docs = encode_documents(session.snapshot().unwrap()).unwrap();
    docs.retain(|path, _| !path.ends_with(".step"));
    let loaded = decode_documents(&docs).unwrap();
    assert!(loaded.placed_models().is_empty());
    let registered = Catalog::default();
    let updates = loaded.library_updates(&registered).unwrap();
    assert_eq!(updates.item(&model.item.key).unwrap().model(), model.item.model());
    let reopened = Inventory::for_browser(&loaded).unwrap();
    assert_eq!(reopened.item_digest(&model.item.key), inventory.item_digest(&model.item.key));
}
