use super::*;
use crate::{
    ASSIGN_FOOTPRINT, CommandError, PLACE_RESISTOR, Session,
    authoring::{
        Item as Draft, Kind as DraftKind, Primitive,
        publishing::{new_library, prepare},
    },
    board::definition::Source,
    library::{
        parts::{
            CATEGORY_FORMAT, Category, CategoryBinding, Field, FieldType, MANUFACTURER_PART_FORMAT, ManufacturerPart, PART_FORMAT, Package,
            PartDefinition, Value as PartValue,
        },
        sources::{APPLY_LOCAL_SYMBOL, Documents, LOAD, PREVIEW_LOCAL_SYMBOL, REMOVE, RESOLVE_PART, manufacturer_digest},
    },
    part_groups::part_instance_key,
    part_instances::{PLACE_PART, SET_PART},
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
    schematic::{ElectricalType, GRID_NM, Point},
};
use std::collections::BTreeMap;

const LIB: &str = "symbol-variant-demo";
const LICENSE: &str = "MIT OR Apache-2.0";

/// Build a native footprint JSON document with two electrical pads ("1" and "2").
fn make_footprint_doc(id: &str, name: &str) -> String {
    let mut item = Draft::new(DraftKind::Footprint).unwrap();
    item.library = LIB.into();
    item.id = id.into();
    item.revision = 1;
    item.name = name.into();
    item.license = LICENSE.into();
    serde_json::to_string_pretty(&item.export_native().unwrap()).unwrap()
}

/// Build an external native library containing a two-package generic part, its category,
/// fixed parameters, and an orderable manufacturer part for the `"std"` package.
fn native_part_library() -> Documents {
    let source = Source { kind: "manual".into(), reference: "Sensor datasheet rev A".into(), locator: "https://example.invalid/sensor".into() };
    let category = Category {
        format: CATEGORY_FORMAT.into(),
        library: LIB.into(),
        id: "sensor".into(),
        revision: 1,
        name: "Sensor".into(),
        license: LICENSE.into(),
        fields: BTreeMap::from([("symbol-variant-demo:range".into(), Field { name: "Range".into(), value_type: FieldType::Text {} })]),
    };
    let part = PartDefinition {
        format: PART_FORMAT.into(),
        library: LIB.into(),
        id: "sensor-2p".into(),
        revision: 1,
        name: "2-pin Sensor".into(),
        license: LICENSE.into(),
        source: source.clone(),
        symbol: Some(Reference { library: "basic-components".into(), id: "resistor".into(), revision: 3 }),
        category: Some(CategoryBinding { definition: category.reference(), primary_value: None }),
        fixed_parameters: BTreeMap::from([("symbol-variant-demo:range".into(), PartValue::Text { value: "0..5 V".into() })]),
        packages: BTreeMap::from([
            (
                "std".into(),
                Package {
                    name: "Standard".into(),
                    footprint: Reference { library: LIB.into(), id: "sensor-std".into(), revision: 1 },
                    mapping: BTreeMap::from([("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])]),
                    unconnected_pads: Vec::new(),
                    model: None,
                },
            ),
            (
                "alt".into(),
                Package {
                    name: "Alternate".into(),
                    footprint: Reference { library: LIB.into(), id: "sensor-alt".into(), revision: 1 },
                    mapping: BTreeMap::from([("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])]),
                    unconnected_pads: Vec::new(),
                    model: None,
                },
            ),
        ]),
        terminal_ratings: BTreeMap::new(),
        capacitor_polarity: None,
        description: None,
        keywords: Vec::new(),
        links: Vec::new(),
    };
    let mpn = ManufacturerPart {
        format: MANUFACTURER_PART_FORMAT.into(),
        library: LIB.into(),
        id: "sensor-2p-mpn".into(),
        revision: 1,
        name: "Vendor 2-pin Sensor".into(),
        license: LICENSE.into(),
        source,
        manufacturer: "ExampleSense".into(),
        mpn: "ES-2P-STD".into(),
        part: part.reference(),
        package: "std".into(),
        datasheet: None,
        specifications: BTreeMap::from([("symbol-variant-demo:range".into(), PartValue::Text { value: "0..5 V".into() })]),
    };
    Documents::from([
        ("library.json".into(), new_library(LIB, "Symbol Variant Demo", LICENSE).unwrap()),
        ("categories/sensor.json".into(), serde_json::to_string_pretty(&category).unwrap()),
        ("footprints/sensor-std.json".into(), make_footprint_doc("sensor-std", "Sensor Standard")),
        ("footprints/sensor-alt.json".into(), make_footprint_doc("sensor-alt", "Sensor Alternate")),
        ("parts/sensor-2p.json".into(), serde_json::to_string_pretty(&part).unwrap()),
        ("manufacturer-parts/sensor-2p-mpn.json".into(), serde_json::to_string_pretty(&mpn).unwrap()),
    ])
}

/// Place two native part instances onto a schematic and return their instance IDs.
fn two_native_parts(with_mpn: bool) -> (Session, Documents, String, String) {
    let docs = native_part_library();
    let mut session = Session::default();
    assert!(!session.available(PREVIEW_LOCAL_SYMBOL));
    assert!(!session.available(APPLY_LOCAL_SYMBOL));
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    assert!(session.available(PREVIEW_LOCAL_SYMBOL));
    assert!(session.available(APPLY_LOCAL_SYMBOL));
    let loaded = session.execute(LOAD, &json!({"source":LIB,"documents":docs})).unwrap();
    let source = loaded.as_array().unwrap().iter().find(|s| s["source"] == LIB).unwrap();
    assert_eq!(source["problems"], json!([]));
    let resolved = session.execute(RESOLVE_PART, &json!({"library":LIB,"definition":"sensor-2p","definition_revision":1})).unwrap();
    let mpn_record = session.libraries().manufacturer_part(&Reference { library: LIB.into(), id: "sensor-2p-mpn".into(), revision: 1 }).unwrap();
    let mut ids = Vec::new();
    for (index, x_nm) in [0, 20_000_000].into_iter().enumerate() {
        let mut params = json!({
            "library": LIB,
            "definition": "sensor-2p",
            "definition_revision": 1,
            "definition_digest": resolved["digest"],
            "package": "std",
            "x_nm": x_nm,
            "y_nm": 0,
            "expected_revision": session.revision(),
        });
        if with_mpn && index == 0 {
            params["manufacturer"] = json!(mpn_record.reference());
            params["manufacturer_digest"] = json!(manufacturer_digest(&mpn_record));
        }
        session.apply(PLACE_PART, &params).unwrap();
        let id = session.project().unwrap().components().last().unwrap().id();
        ids.push(id);
    }
    (session, docs, ids[0].clone(), ids[1].clone())
}

/// Fork the pinned symbol of `instance_id` and edit its display name and terminal label.
fn forked_edited_symbol(session: &Session, instance_id: &str) -> Draft {
    let project = session.project().unwrap();
    let ordinal = part_instance_key(instance_id).unwrap();
    let pinned = &project.components[&ordinal].definition;
    let mut draft = Draft::from_symbol(pinned).unwrap();
    draft.name = "Custom Sensor Symbol".into();
    for primitive in draft.objects.values_mut() {
        if let Primitive::Pin { number, name, .. } = primitive
            && number == "1"
        {
            *name = Some("IN".into());
        }
    }
    draft
}

/// The `instances` parameter for one or more part instance IDs.
fn targets(ids: &[&str]) -> Value {
    json!(ids)
}

/// Native part symbol customization pins a Project-only symbol carrying origin and revision in its
/// record, derives a local generic part preserving category/fixed params/packages/mappings, leaves
/// the sibling instance and external catalogs untouched, survives offline round trips, and undoes
/// and redoes in one step.
#[test]
fn native_part_local_symbol_variant_keeps_origin_roundtrips_and_undoes() {
    let (mut session, docs, first, second) = two_native_parts(false);
    let before = session.snapshot().unwrap();
    let before_bytes = encode_documents(before.clone()).unwrap();
    let before_rev = session.revision();
    let mut draft = forked_edited_symbol(&session, &first);
    assert_eq!(draft.license, LICENSE);
    // An editable draft field must not rewrite attribution of the pinned source.
    draft.license = "BSD-3-Clause".into();
    let origin_ref = Reference { library: "basic-components".into(), id: "resistor".into(), revision: 3 };
    assert_eq!(draft.forked_symbol.as_ref(), Some(&origin_ref));
    let draft_json = serde_json::to_value(&draft).unwrap();

    // Preview does not mutate snapshot, revision or history and reports readable symbol delta.
    let params = json!({"instances":targets(&[&first]),"item":draft_json,"expected_revision":before_rev});
    let preview = session.execute(PREVIEW_LOCAL_SYMBOL, &params).unwrap();
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["revision"], before_rev);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(preview["origin_symbol"], json!({"library":"basic-components","kind":"symbol","id":"resistor","revision":3}));
    assert_eq!(preview["instances"][0]["part_instance"], first);
    assert_eq!(preview["instances"][0]["origin_part"], json!({"library":LIB,"kind":"part","id":"sensor-2p","revision":1}));
    assert_eq!(preview["delta"]["changed_pin_count"], 1);
    assert_eq!(preview["delta"]["pins"][0]["name_changed"]["after"], "IN");

    // Apply commits in one undo step.
    let applied = session.execute(APPLY_LOCAL_SYMBOL, &params).unwrap();
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["revision"], before_rev + 1);
    let local_lib = format!("project-{}", before.id().simple());
    assert_eq!(applied["local_symbol"]["library"], local_lib);
    assert_eq!(applied["local_symbol"]["revision"], 1);
    let local_part = &applied["instances"][0]["local_part"];
    assert_eq!(local_part["library"], local_lib);
    assert_eq!(local_part["revision"], 1);
    assert!(applied["local_symbol"]["id"].as_str().unwrap().starts_with("symbol-"));
    assert!(local_part["id"].as_str().unwrap().starts_with("part-"));

    let after = session.snapshot().unwrap();
    let first_ordinal = part_instance_key(&first).unwrap();
    let second_ordinal = part_instance_key(&second).unwrap();
    let first_component = &after.components[&first_ordinal];
    let second_component = &after.components[&second_ordinal];

    // Variant symbol keeps origin and revision in its record and is saved as format 13.
    let provenance = first_component.definition.provenance.as_ref().unwrap();
    assert_eq!(provenance.library_name, "Project-only");
    assert_eq!(provenance.license, LICENSE);
    assert_eq!(provenance.origin.as_ref(), Some(&origin_ref));
    assert_eq!(first_component.definition.library, local_lib);
    assert_eq!(first_component.definition.revision(), 1);
    assert_eq!(first_component.definition.format(), crate::library::SYMBOL_FORMAT_V13);
    assert_eq!(first_component.definition.pins.iter().find(|p| p.number == "1").unwrap().name.as_deref(), Some("IN"));

    // Placed schematic symbol on the sheet matches the component's local variant.
    let placed_first = after.symbols().iter().find(|s| s.component == first_ordinal).unwrap();
    assert_eq!(placed_first.definition, first_component.definition);

    // Derived part preserves category, fixed parameters, packages, and mappings while pointing to the local symbol.
    let derived_part = &first_component.part.as_ref().unwrap().resolved.definition;
    assert_eq!(derived_part.library, local_lib);
    assert_eq!(
        derived_part.symbol,
        Some(Reference { library: local_lib.clone(), id: applied["local_symbol"]["id"].as_str().unwrap().into(), revision: 1 })
    );
    assert_eq!(derived_part.category.as_ref().unwrap().definition.id, "sensor");
    assert_eq!(derived_part.fixed_parameters["symbol-variant-demo:range"], PartValue::Text { value: "0..5 V".into() });
    assert!(derived_part.source.reference.contains("Fork of symbol-variant-demo/sensor-2p r1"));
    assert_eq!(derived_part.packages["std"].footprint, Reference { library: LIB.into(), id: "sensor-std".into(), revision: 1 });
    assert_eq!(derived_part.packages["alt"].footprint, Reference { library: LIB.into(), id: "sensor-alt".into(), revision: 1 });
    assert_eq!(derived_part.packages["std"].mapping, BTreeMap::from([("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])]));

    // Sibling instance retains its original symbol and part unchanged.
    assert_eq!(second_component.definition.library, "basic-components");
    assert_eq!(second_component.definition.id, "resistor");
    assert_eq!(second_component.definition.revision(), 3);
    assert_eq!(second_component.part.as_ref().unwrap().resolved.definition.library, LIB);
    assert_eq!(second_component.part.as_ref().unwrap().resolved.definition.id, "sensor-2p");

    // Inventory classifies local records as Project-only and exposes origin; external publish rejects project-* targets.
    let inventory = Inventory::from_project(&after).unwrap();
    let local_sym_key =
        Key { library: local_lib.clone(), kind: Kind::Symbol, id: applied["local_symbol"]["id"].as_str().unwrap().into(), revision: 1 };
    let local_sym_item = inventory.item(&local_sym_key).unwrap();
    assert_eq!(inventory.status(local_sym_item, session.libraries()), "Project-only");
    assert_eq!(local_sym_item.inspect()["origin"], json!(origin_ref));
    let bad_manifest = json!({"format": crate::library::LIBRARY_FORMAT, "id": local_lib, "name": "Reserved", "license": LICENSE}).to_string();
    assert!(prepare(Arc::new(draft), &bad_manifest, 0, None, false).is_err());

    // Offline folder and archive save/reopen preserve provenance.origin without the external source loaded.
    let folder = encode_documents(after.clone()).unwrap();
    let archive = encode_packed(after.clone()).unwrap();
    session.execute(REMOVE, &json!({"source":LIB})).unwrap();
    let reopened_folder = decode_documents(&folder).unwrap();
    let reopened_archive = decode_packed(&archive).unwrap().project;
    assert_eq!(reopened_folder.components[&first_ordinal].definition.provenance.as_ref().unwrap().origin.as_ref(), Some(&origin_ref));
    assert_eq!(reopened_archive.components[&first_ordinal].definition.provenance.as_ref().unwrap().origin.as_ref(), Some(&origin_ref));
    assert_eq!(encode_documents(reopened_folder).unwrap(), folder);
    assert_eq!(encode_packed(reopened_archive).unwrap(), archive);

    // Source documents map never mutated.
    assert_eq!(docs["parts/sensor-2p.json"], native_part_library()["parts/sensor-2p.json"]);

    // One-step undo restores exact prior snapshot and redo restores the local variant.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), folder);
}

/// Selecting both instances that share a part applies one Project-only symbol and one derived part
/// to both in a single undo step. A later draft forked from the old symbol is stale, and a set
/// whose instances no longer share one symbol is refused, both without editing the project.
#[test]
fn shared_instances_take_one_variant_and_stale_or_mixed_sets_are_refused() {
    let (mut session, _, first, second) = two_native_parts(false);
    let stale = serde_json::to_value(forked_edited_symbol(&session, &first)).unwrap();
    let draft = serde_json::to_value(forked_edited_symbol(&session, &first)).unwrap();
    let before = session.snapshot().unwrap();
    let rev = session.revision();
    for bad in [json!([]), json!([first, first]), json!(["first"]), json!("component-1")] {
        let err = session.execute(PREVIEW_LOCAL_SYMBOL, &json!({"instances":bad,"item":draft})).unwrap_err();
        assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("unique component IDs")), "{err:?}");
    }
    let err = session.execute(PREVIEW_LOCAL_SYMBOL, &json!({"instances":["component-999"],"item":draft})).unwrap_err();
    assert!(matches!(err, CommandError::NotFound(_)), "{err:?}");

    let applied = session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances":[first, second],"item":draft,"expected_revision":rev})).unwrap();
    assert_eq!(applied["revision"], rev + 1);
    let rows = applied["instances"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["local_part"], rows[1]["local_part"]);
    let after = session.snapshot().unwrap();
    let (a, b) = (part_instance_key(&first).unwrap(), part_instance_key(&second).unwrap());
    assert_eq!(after.components[&a].definition, after.components[&b].definition);
    assert!(Arc::ptr_eq(&after.components[&a].definition, &after.components[&b].definition));
    assert_eq!(after.components[&a].part.as_ref().unwrap().resolved.definition, after.components[&b].part.as_ref().unwrap().resolved.definition);

    // The draft forked before Apply names the replaced symbol.
    let revision = session.revision();
    let err = session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances":[first],"item":stale,"expected_revision":revision})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("draft is stale")), "{err:?}");
    assert_eq!(session.revision(), revision);

    // After Undo, the same instances share the original symbol again, so the stale draft applies to one.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), encode_documents(before).unwrap());
    let revision = session.revision();
    session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances":[first],"item":stale,"expected_revision":revision})).unwrap();
    let mixed = session.snapshot().unwrap();
    let err =
        session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances":[first, second],"item":draft,"expected_revision":session.revision()})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("uses another symbol revision")), "{err:?}");
    assert!(Arc::ptr_eq(&mixed, &session.snapshot().unwrap()));
}

#[test]
fn invalid_mapping_in_an_unselected_package_refuses_the_whole_edit() {
    let (mut session, _, first, second) = two_native_parts(false);
    let draft = forked_edited_symbol(&session, &first);
    // Simulate a damaged pin in the alternate package, not the active one.
    let project = Arc::make_mut(session.project.as_mut().unwrap());
    let instance = Arc::make_mut(&mut project.components).get_mut(&part_instance_key(&first).unwrap()).unwrap();
    let resolved = Arc::make_mut(&mut instance.part.as_mut().unwrap().resolved);
    let part = Arc::make_mut(&mut resolved.definition);
    part.packages.get_mut("alt").unwrap().mapping.insert("1".into(), vec!["missing".into()]);
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let params = json!({"instances":[first, second],"item":draft,"expected_revision":revision});
    for command in [PREVIEW_LOCAL_SYMBOL, APPLY_LOCAL_SYMBOL] {
        let error = session.execute(command, &params).unwrap_err();
        assert!(matches!(&error, CommandError::InvalidParams(reason) if reason.contains("pad")), "{error:?}");
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
}

/// An orderable MPN selection names the original part, so applying is refused for every selected
/// instance until that selection is cleared.
#[test]
fn uncleared_mpn_is_refused_until_explicitly_cleared() {
    let (mut session, _, first, second) = two_native_parts(true);
    let draft_json = serde_json::to_value(forked_edited_symbol(&session, &first)).unwrap();
    let before = session.snapshot().unwrap();
    let rev = session.revision();
    let reference = before.components[&part_instance_key(&first).unwrap()].reference().to_owned();
    let err = session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances":[second, first],"item":draft_json,"expected_revision":rev})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.starts_with(&reference) && msg.contains("clear that selection")), "{err:?}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));

    // Explicitly clear the MPN selection; applying the same local variant now succeeds.
    session.apply(SET_PART, &json!({"component":first,"manufacturer":null,"expected_revision":session.revision()})).unwrap();
    let applied =
        session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances":[first],"item":draft_json,"expected_revision":session.revision()})).unwrap();
    assert_eq!(applied["applied"], true);
    assert!(applied["instances"][0]["local_part"].is_object());
}

/// Adding, removing or renumbering terminals, changing unit IDs, moving a pin or changing its
/// electrical type, passing a footprint item, or using a stale revision are refused through the
/// shared connection check without modifying the project.
#[test]
fn connection_changes_wrong_kind_and_stale_revision_are_refused() {
    let (mut session, _, first, _) = two_native_parts(false);
    let before = session.snapshot().unwrap();
    let rev = session.revision();
    let base_draft = forked_edited_symbol(&session, &first);
    let refused = |session: &mut Session, item: Value, expected: &str| {
        for command in [PREVIEW_LOCAL_SYMBOL, APPLY_LOCAL_SYMBOL] {
            let err = session.execute(command, &json!({"instances":[first],"item":item,"expected_revision":rev})).unwrap_err();
            assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains(expected)), "{command}: {err:?}");
        }
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    };

    // Added terminal refused.
    let mut authoring = crate::authoring::Session::new(base_draft.clone(), false).unwrap();
    let pin_id = base_draft.objects.iter().find_map(|(k, p)| matches!(p, Primitive::Pin { .. }).then_some(*k)).unwrap();
    authoring.execute(0, crate::authoring::Action::Duplicate { objects: vec![pin_id], offset: Point { x_nm: 0, y_nm: GRID_NM * 2 } }).unwrap();
    let added = authoring.snapshot();
    added.validate().unwrap();
    refused(&mut session, serde_json::to_value(added.as_ref()).unwrap(), "pins are added, removed, renumbered or reordered");

    // Removed terminal refused.
    let mut removed = base_draft.clone();
    let pin_key = removed.objects.iter().find_map(|(k, p)| matches!(p, Primitive::Pin { number, .. } if number == "2").then_some(*k)).unwrap();
    removed.objects.remove(&pin_key);
    refused(&mut session, serde_json::to_value(&removed).unwrap(), "pins are added, removed, renumbered or reordered");

    // Renumbered terminal refused.
    let mut renumbered = base_draft.clone();
    for primitive in renumbered.objects.values_mut() {
        if let Primitive::Pin { number, .. } = primitive
            && number == "2"
        {
            *number = "3".into();
        }
    }
    refused(&mut session, serde_json::to_value(&renumbered).unwrap(), "pins are added, removed, renumbered or reordered");

    // Renamed unit identity refused.
    let mut renamed_unit = base_draft.clone();
    renamed_unit.unit = "alt".into();
    refused(&mut session, serde_json::to_value(&renamed_unit).unwrap(), "units are added, removed, renamed or reordered");

    // Footprint authoring item refused.
    let footprint = Draft::new(DraftKind::Footprint).unwrap();
    refused(&mut session, serde_json::to_value(&footprint).unwrap(), "only to symbol items");

    // A terminal can keep its identity and still change connections because it moved or changed type.
    for (move_point, expected) in [(true, "pin 1 moves to another connection point"), (false, "pin 1 changes its electrical type")] {
        let mut draft = base_draft.clone();
        for primitive in draft.objects.values_mut() {
            if let Primitive::Pin { number, electrical_type, at, .. } = primitive
                && number == "1"
            {
                if move_point {
                    at.y_nm += GRID_NM;
                } else {
                    *electrical_type = ElectricalType::Input;
                }
            }
        }
        refused(&mut session, serde_json::to_value(&draft).unwrap(), &format!("The symbol copy changes connections: {expected}."));
    }
    // Stale revision refused.
    let err = session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances":[first],"item":base_draft,"expected_revision":rev + 1})).unwrap_err();
    assert!(matches!(err, CommandError::StaleRevision { current } if current == rev), "{err:?}");
    assert_eq!(session.revision(), rev);
}

/// Symbol-only instances receive a local symbol carrying origin and revision without deriving a
/// native part, keep existing footprint assignments valid, round trip offline, and undo cleanly.
/// Also verifies raw JSON provenance rejects positional arrays, explicit null origin, unknown fields
/// and zero revisions while preserving exact bytes when origin is absent.
#[test]
fn symbol_only_instance_local_symbol_applies_roundtrips_and_undoes() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let id = session.project().unwrap().components().next().unwrap().id();
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({
                "component": id,
                "library": "basic-components",
                "definition": "resistor-0603",
                "definition_revision": 4,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let before_bytes = encode_documents(session.snapshot().unwrap()).unwrap();
    let draft = forked_edited_symbol(&session, &id);
    let applied = session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances":[id],"item":draft,"expected_revision":session.revision()})).unwrap();
    assert_eq!(applied["applied"], true);
    assert!(applied["instances"][0]["origin_part"].is_null());
    assert!(applied["instances"][0]["local_part"].is_null());
    assert_eq!(applied["origin_symbol"], json!({"library":"basic-components","kind":"symbol","id":"resistor","revision":3}));
    assert_eq!(applied["delta"]["changed_pin_count"], 1);

    let after = session.snapshot().unwrap();
    let ordinal = part_instance_key(&id).unwrap();
    let provenance = after.components[&ordinal].definition.provenance.as_ref().unwrap();
    assert_eq!(provenance.origin, Some(Reference { library: "basic-components".into(), id: "resistor".into(), revision: 3 }));

    assert_eq!(after.components[&ordinal].definition.format(), crate::library::SYMBOL_FORMAT_V13);
    let saved = encode_documents(after).unwrap();
    let local_path = format!(
        "library/symbols/{}/{}.r1.json",
        applied["local_symbol"]["library"].as_str().unwrap(),
        applied["local_symbol"]["id"].as_str().unwrap()
    );
    let local: Value = serde_json::from_slice(&saved[&local_path]).unwrap();
    assert_eq!(local["format"], crate::library::SYMBOL_FORMAT_V13);
    for older in [crate::library::SYMBOL_FORMAT_V9, crate::library::SYMBOL_FORMAT_V11, crate::library::SWAP_GROUP_FORMAT] {
        let mut wrong_version = local.clone();
        wrong_version["format"] = json!(older);
        assert!(crate::library::read_saved_copy(wrong_version).unwrap_err().contains("requires pcbcraft-symbol/13"));
    }
    let mut missing_origin = local.clone();
    missing_origin["provenance"].as_object_mut().unwrap().remove("origin");
    assert!(crate::library::read_saved_copy(missing_origin).unwrap_err().contains("requires saved Project-only origin provenance"));
    let mut published = local;
    let object = published.as_object_mut().unwrap();
    object.remove("library");
    object.remove("provenance");
    assert!(crate::library::parse_symbol(&published.to_string()).is_err(), "format 13 is not a publication format");
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);

    // Raw JSON negative checks on Provenance::from_json.
    for bad in [
        json!(["Project-only", "MIT OR Apache-2.0", null]),
        json!({"library_name": "Project-only", "license": "MIT OR Apache-2.0", "origin": null}),
        json!({"library_name": "Project-only", "license": "MIT OR Apache-2.0", "origin": ["basic-components", "resistor", 3]}),
        json!({"library_name": "Project-only", "license": "MIT OR Apache-2.0", "origin": {"library": "basic-components", "id": "resistor", "revision": 0}}),
        json!({"library_name": "Project-only", "license": "MIT OR Apache-2.0", "extra": true}),
    ] {
        assert!(Provenance::from_json(bad).is_err());
    }
    // Absence of origin omits the key so older symbol provenance bytes remain unchanged.
    let plain = Provenance { library_name: "Basic".into(), license: LICENSE.into(), origin: None };
    let serialized = serde_json::to_value(&plain).unwrap();
    assert!(serialized.get("origin").is_none());
}

/// A cross-unit exchange of terminals would strand a wired endpoint. Both preview and apply
/// refuse it without changing the snapshot. A label edit preserves the wire and round-trips.
#[test]
fn multi_unit_local_symbol_updates_all_placed_units_and_reports_delta() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let dual = include_str!("../../../../../../examples/native-parts/symbols/dual-amplifier.json");
    let loaded = session
        .execute(
            LOAD,
            &json!({
                "source": "multi-demo",
                "documents": {
                    "library.json": new_library("multi-demo", "Multi Demo", LICENSE).unwrap(),
                    "symbols/dual-amplifier.json": dual,
                }
            }),
        )
        .unwrap();
    let source = loaded.as_array().unwrap().iter().find(|s| s["source"] == "multi-demo").unwrap();
    assert_eq!(source["problems"], json!([]));
    let definition = session.libraries().symbol("multi-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    session
        .apply(
            crate::PLACE_SYMBOL,
            &json!({
                "library": "multi-demo",
                "definition": "dual-amplifier",
                "definition_revision": 1,
                "definition_digest": digest,
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let component = session.project().unwrap().components().next().unwrap().id();
    session
        .apply(
            crate::PLACE_UNIT,
            &json!({"component": component, "unit": "b", "x_nm": 25_400_000, "y_nm": 0, "expected_revision": session.revision()}),
        )
        .unwrap();
    let placements = session.project().unwrap().symbols();
    let a = placements.iter().find(|symbol| symbol.unit_id() == "a").unwrap().id();
    let b = placements.iter().find(|symbol| symbol.unit_id() == "b").unwrap().id();
    session
        .apply(
            crate::DRAW_WIRE,
            &json!({
                "from": {"symbol":a,"terminal":"1"}, "to": {"symbol":b,"terminal":"5"},
                "bends": [], "expected_revision":session.revision()
            }),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    let before_bytes = encode_documents(before.clone()).unwrap();
    let wire = before.wires().first().unwrap();
    let path = before.wire_path(wire);
    assert!(path.len() >= 2);
    let ordinal = part_instance_key(&component).unwrap();
    let mut draft = Draft::from_symbol(&before.components[&ordinal].definition).unwrap();
    let mut exchanged = draft.clone();
    for primitive in exchanged.objects.values_mut() {
        if let Primitive::Pin { number, .. } = primitive
            && number == "1"
        {
            *number = "6".into();
        }
    }
    for primitive in exchanged.other_units.get_mut("b").unwrap().values_mut() {
        if let Primitive::Pin { number, .. } = primitive
            && number == "6"
        {
            *number = "1".into();
        }
    }
    exchanged.validate().unwrap();
    let revision = session.revision();
    for command in [PREVIEW_LOCAL_SYMBOL, APPLY_LOCAL_SYMBOL] {
        let err = session.execute(command, &json!({"instances":[component],"item":exchanged,"expected_revision":revision})).unwrap_err();
        assert!(matches!(err, CommandError::InvalidParams(ref msg) if msg.contains("unit a shows different pins")), "{err:?}");
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
    for primitive in draft.objects.values_mut() {
        if let Primitive::Pin { number, name, .. } = primitive
            && number == "1"
        {
            *name = Some("OUT_A_LOCAL".into());
        }
    }
    let applied =
        session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances": [component], "item": draft, "expected_revision": session.revision()})).unwrap();
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["origin_symbol"], json!({"library":"multi-demo","kind":"symbol","id":"dual-amplifier","revision":1}));
    assert_eq!(applied["delta"]["changed_pin_count"], 1);

    let after = session.snapshot().unwrap();
    let placed: Vec<_> = after.symbols().iter().filter(|s| s.component == ordinal).collect();
    assert_eq!(placed.len(), 2);
    let expected_origin = Reference { library: "multi-demo".into(), id: "dual-amplifier".into(), revision: 1 };
    for placement in placed {
        assert_eq!(placement.definition, after.components[&ordinal].definition);
        assert_eq!(placement.unit_definition().unit_id(), placement.unit_id());
        assert_eq!(placement.definition.provenance.as_ref().unwrap().origin.as_ref(), Some(&expected_origin));
    }
    let saved = encode_documents(after.clone()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    let reopened_wire = reopened.wires().first().unwrap();
    assert_eq!(reopened_wire.endpoints(), wire.endpoints());
    assert_eq!(reopened.wire_path(reopened_wire), path);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
}

/// A format-12 symbol with authored swap groups forks to format 13, round-trips with its
/// swap groups and origin intact, and preserves them across a second local edit.
#[test]
fn swap_group_symbol_forks_to_format_13_and_roundtrips() {
    let mut symbol_json: Value = serde_json::from_str(include_str!("../../../../../../libraries/simulation/symbols/npn.json")).unwrap();
    symbol_json["format"] = json!(crate::library::SWAP_GROUP_FORMAT);
    symbol_json["id"] = json!("swappable-npn");
    symbol_json["swap_groups"] = json!({"pins": [["C", "E"]]});
    let source_docs = Documents::from([
        ("library.json".into(), new_library("swap-demo", "Swap Demo", LICENSE).unwrap()),
        ("symbols/swappable-npn.json".into(), serde_json::to_string_pretty(&symbol_json).unwrap()),
    ]);

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    session.execute(LOAD, &json!({"source": "swap-demo", "documents": source_docs})).unwrap();
    let source_symbol = session.libraries().latest_symbol("swap-demo", "swappable-npn").unwrap();
    let digest = crate::library::sources::symbol_digest(&source_symbol).unwrap();
    session
        .apply(
            "schematic.place_symbol",
            &json!({
                "library": "swap-demo",
                "definition": "swappable-npn",
                "definition_revision": 1,
                "definition_digest": digest,
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let id = session.project().unwrap().components().next().unwrap().id();
    let ordinal = part_instance_key(&id).unwrap();
    assert_eq!(session.snapshot().unwrap().components[&ordinal].definition.format(), crate::library::SWAP_GROUP_FORMAT);

    let mut draft = Draft::from_symbol(&session.snapshot().unwrap().components[&ordinal].definition).unwrap();
    draft.name = "Swappable NPN Local".into();
    let applied =
        session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances": [id.clone()], "item": draft, "expected_revision": session.revision()})).unwrap();
    assert_eq!(applied["applied"], true);

    let after = session.snapshot().unwrap();
    let def = &after.components[&ordinal].definition;
    assert_eq!(def.format(), crate::library::SYMBOL_FORMAT_V13);
    assert_eq!(def.swap_groups().pins, vec![vec!["C".to_owned(), "E".to_owned()]]);
    assert_eq!(def.provenance.as_ref().unwrap().origin, Some(Reference { library: "swap-demo".into(), id: "swappable-npn".into(), revision: 1 }));

    let saved = encode_documents(after).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    let reopened_def = &reopened.components[&ordinal].definition;
    assert_eq!(reopened_def.format(), crate::library::SYMBOL_FORMAT_V13);
    assert_eq!(reopened_def.swap_groups().pins, vec![vec!["C".to_owned(), "E".to_owned()]]);
    assert_eq!(
        reopened_def.provenance.as_ref().unwrap().origin,
        Some(Reference { library: "swap-demo".into(), id: "swappable-npn".into(), revision: 1 })
    );

    // Re-editing the format-13 local copy keeps its swap groups as well.
    let mut second_draft = Draft::from_symbol(reopened_def).unwrap();
    second_draft.name = "Swappable NPN Local 2".into();
    let second =
        session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances": [id], "item": second_draft, "expected_revision": session.revision()})).unwrap();
    assert_eq!(second["applied"], true);
    let final_def = &session.snapshot().unwrap().components[&ordinal].definition;
    assert_eq!(final_def.format(), crate::library::SYMBOL_FORMAT_V13);
    assert_eq!(final_def.swap_groups().pins, vec![vec!["C".to_owned(), "E".to_owned()]]);
}

/// Forking an older retained shipped revision keeps the shipped MIT OR Apache-2.0 licence
/// instead of falling back to "Not recorded".
#[test]
fn older_retained_shipped_revision_keeps_shipped_license() {
    let old_resistor = crate::library::basic_components().symbol_revision("resistor", 1).unwrap();
    assert!(old_resistor.provenance.is_none());
    assert_eq!(Draft::symbol_license(old_resistor), LICENSE);

    let legacy = crate::persistence::decode(include_bytes!("../../../../../app/tests/fixtures/two-resistors.pc")).unwrap();
    let mut session = Session::default();
    session.open_snapshot(legacy);
    let id = session.project().unwrap().components().next().unwrap().id();
    let ordinal = part_instance_key(&id).unwrap();
    assert_eq!(session.snapshot().unwrap().components[&ordinal].definition.revision(), 1);
    assert!(session.snapshot().unwrap().components[&ordinal].definition.provenance.is_none());

    let draft = forked_edited_symbol(&session, &id);
    let applied = session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances": [id], "item": draft, "expected_revision": session.revision()})).unwrap();
    assert_eq!(applied["applied"], true);
    let after = session.snapshot().unwrap();
    let provenance = after.components[&ordinal].definition.provenance.as_ref().unwrap();
    assert_eq!(provenance.license, LICENSE);
    assert_eq!(provenance.origin, Some(Reference { library: "starter".into(), id: "resistor".into(), revision: 1 }));
}

/// A legacy `simulation/voltage-source` r1 without provenance gets an unrecorded draft license,
/// which standalone exports still refuse while Project-only Preview and Apply accept the edit,
/// retain pinned attribution and preserve the inferred voltage-source simulation binding.
#[test]
fn legacy_unrecorded_license_symbol_preview_and_apply_preserve_inferred_simulation_model() {
    let mut legacy_json: Value = serde_json::from_str(include_str!("../../../../../../libraries/simulation/symbols/voltage-source.json")).unwrap();
    legacy_json["format"] = json!(crate::library::SYMBOL_FORMAT_V5);
    legacy_json["library"] = json!("simulation");
    legacy_json["revision"] = json!(1);
    legacy_json.as_object_mut().unwrap().remove("simulation");
    let legacy = crate::library::read_saved_copy(legacy_json).unwrap();
    assert!(legacy.provenance.is_none());
    assert!(legacy.simulation.is_none());
    assert_eq!(Draft::symbol_license(&legacy), "Not recorded");

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    session.apply(PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": session.revision()})).unwrap();
    let id = session.project().unwrap().components().next().unwrap().id();
    let ordinal = part_instance_key(&id).unwrap();
    {
        let project = Arc::make_mut(session.project.as_mut().unwrap());
        Arc::make_mut(&mut project.components).get_mut(&ordinal).unwrap().definition = legacy.clone();
        Arc::make_mut(&mut Arc::make_mut(&mut project.sheets)[0].symbols)[0].definition = legacy.clone();
    }

    let mut draft = forked_edited_symbol(&session, &id);
    assert_eq!(draft.license, "Not recorded");
    assert!(draft.encode().unwrap_err().contains("Record the source license"));
    assert!(draft.export_native().unwrap_err().contains("Record the source license"));

    let rev = session.revision();
    let params = json!({"instances": [id.clone()], "item": &draft, "expected_revision": rev});
    let preview = session.execute(PREVIEW_LOCAL_SYMBOL, &params).unwrap();
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["delta"]["changed_pin_count"], 1);
    assert_eq!(preview["delta"]["pins"][0]["name_changed"]["after"], "IN");

    // Editable draft license text cannot forge the pinned attribution of a legacy symbol.
    draft.license = "BSD-3-Clause".into();
    let applied = session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances": [id], "item": &draft, "expected_revision": rev})).unwrap();
    assert_eq!(applied["applied"], true);

    let after = session.snapshot().unwrap();
    let def = &after.components[&ordinal].definition;
    assert_eq!(def.format(), crate::library::SYMBOL_FORMAT_V13);
    assert_eq!(def.pins.iter().find(|pin| pin.number == "1").unwrap().name.as_deref(), Some("IN"));
    let provenance = def.provenance.as_ref().unwrap();
    assert_eq!(provenance.library_name, "Project-only");
    assert_eq!(provenance.license, "Not recorded");
    assert_eq!(provenance.origin, Some(Reference { library: "simulation".into(), id: "voltage-source".into(), revision: 1 }));
    let binding = def.simulation.as_ref().expect("inferred voltage-source binding must be preserved");
    assert_eq!(binding.model, crate::library::SimulationModel::VoltageSource);
    assert_eq!(binding.terminals, vec!["1".to_owned(), "2".to_owned()]);

    let reopened = decode_documents(&encode_documents(after.clone()).unwrap()).unwrap();
    let reopened_def = &reopened.components[&ordinal].definition;
    assert_eq!(reopened_def.simulation, def.simulation);
    assert_eq!(reopened_def.provenance, def.provenance);
}

/// Preview and Apply refuse a terminal rename that would invalidate an accepted assembly variant
/// substitution without modifying any selected instance, while drawing-only edits, edits on
/// unsubstituted siblings and edits after clearing the substitution still succeed.
#[test]
fn terminal_rename_refused_when_it_breaks_an_assembly_variant_substitution() {
    use crate::board::assembly::variants::{CREATE_VARIANT, SET_VARIANT_SUBSTITUTION};
    use uuid::Uuid;

    let (mut session, _, first, second) = two_native_parts(false);
    let variant_id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0042);
    session.apply(CREATE_VARIANT, &json!({"variant": variant_id.to_string(), "name": "Lite", "expected_revision": session.revision()})).unwrap();
    let resolved = session.execute(RESOLVE_PART, &json!({"library": LIB, "definition": "sensor-2p", "definition_revision": 1})).unwrap();
    let mpn_record = session.libraries().manufacturer_part(&Reference { library: LIB.into(), id: "sensor-2p-mpn".into(), revision: 1 }).unwrap();
    let substitute = json!({
        "library": LIB,
        "definition": "sensor-2p",
        "definition_revision": 1,
        "definition_digest": resolved["digest"],
        "package": "std",
        "manufacturer": mpn_record.reference(),
        "manufacturer_digest": manufacturer_digest(&mpn_record),
    });
    session
        .apply(
            SET_VARIANT_SUBSTITUTION,
            &json!({"variant": variant_id.to_string(), "component": first, "substitute": substitute, "expected_revision": session.revision()}),
        )
        .unwrap();
    session.project().unwrap().usable_variant(variant_id).unwrap();

    // A drawing/metadata edit that keeps terminal names unchanged still succeeds and keeps the variant usable.
    let mut drawing_only = Draft::from_symbol(&session.project().unwrap().components[&part_instance_key(&first).unwrap()].definition).unwrap();
    drawing_only.name = "Custom Sensor Drawing".into();
    let rev = session.revision();
    session.execute(PREVIEW_LOCAL_SYMBOL, &json!({"instances": [first], "item": &drawing_only, "expected_revision": rev})).unwrap();
    session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances": [first], "item": &drawing_only, "expected_revision": rev})).unwrap();
    session.project().unwrap().usable_variant(variant_id).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();

    // Renaming terminal 1 breaks the accepted substitution: both Preview and Apply refuse single and
    // multi-instance selections without partial edits.
    let renamed = forked_edited_symbol(&session, &first);
    let before = session.snapshot().unwrap();
    let rev = session.revision();
    let reference = before.components[&part_instance_key(&first).unwrap()].reference().to_owned();
    for targets_param in [json!([first]), json!([second, first])] {
        for command in [PREVIEW_LOCAL_SYMBOL, APPLY_LOCAL_SYMBOL] {
            let err = session.execute(command, &json!({"instances": targets_param, "item": &renamed, "expected_revision": rev})).unwrap_err();
            assert!(
                matches!(
                    &err,
                    CommandError::InvalidParams(msg)
                        if msg.starts_with(&reference)
                            && msg.contains("Lite")
                            && msg.contains("terminal function:")
                            && msg.contains(SET_VARIANT_SUBSTITUTION)
                ),
                "{command}: {err:?}"
            );
            assert_eq!(session.revision(), rev);
            assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        }
    }

    // An unsubstituted sibling still accepts the terminal rename.
    session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances": [second], "item": &renamed, "expected_revision": rev})).unwrap();
    session.project().unwrap().usable_variant(variant_id).unwrap();

    // Clearing the substitution on `first` unblocks the terminal rename there as well.
    session
        .apply(
            SET_VARIANT_SUBSTITUTION,
            &json!({"variant": variant_id.to_string(), "component": first, "substitute": null, "expected_revision": session.revision()}),
        )
        .unwrap();
    let applied =
        session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances": [first], "item": &renamed, "expected_revision": session.revision()})).unwrap();
    assert_eq!(applied["applied"], true);
    session.project().unwrap().usable_variant(variant_id).unwrap();
}

/// Saving a forked symbol draft as a standalone `.pcitem.json` copy omits `forked_symbol` so
/// older editors can reopen the edited draft under its existing `pcbcraft-library-item/*` format,
/// while the live in-memory draft keeps `forked_symbol` for stale-target checks.
#[test]
fn encoded_library_copy_omits_forked_symbol_while_live_draft_keeps_it() {
    let (mut session, _, first, _) = two_native_parts(false);
    let origin_ref = Reference { library: "basic-components".into(), id: "resistor".into(), revision: 3 };
    let draft = forked_edited_symbol(&session, &first);
    assert_eq!(draft.forked_symbol.as_ref(), Some(&origin_ref));
    assert!(serde_json::to_value(&draft).unwrap().get("forked_symbol").is_some());

    let encoded = draft.encode().unwrap();
    let raw: Value = serde_json::from_slice(&encoded).unwrap();
    assert!(raw.get("forked_symbol").is_none(), "saved standalone copy must not emit forked_symbol: {raw}");

    let reopened = Draft::decode(&encoded).unwrap();
    assert_eq!(reopened.forked_symbol, None);
    assert_eq!(reopened.name, "Custom Sensor Symbol");
    assert_eq!(reopened.symbol().unwrap().pins.iter().find(|pin| pin.number == "1").unwrap().name.as_deref(), Some("IN"));
    assert_eq!(reopened.encode().unwrap(), encoded);

    // Direct MCP Preview/Apply refuse the detached standalone copy (no `forked_symbol`) both
    // against the original symbol and after the instance moves to a successor symbol.
    let before = session.snapshot().unwrap();
    let rev = session.revision();
    for command in [PREVIEW_LOCAL_SYMBOL, APPLY_LOCAL_SYMBOL] {
        let err = session.execute(command, &json!({"instances": [first], "item": &reopened, "expected_revision": rev})).unwrap_err();
        assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("no fork origin")), "{command}: {err:?}");
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }

    // Saving a standalone copy never strips the live draft's fork origin: replacing the placed
    // symbol still makes the earlier live draft stale, and the detached copy remains refused.
    let mut replacement = forked_edited_symbol(&session, &first);
    replacement.name = "Replacement".into();
    session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances": [first], "item": replacement, "expected_revision": session.revision()})).unwrap();
    let after_replacement = session.snapshot().unwrap();
    let rev_after = session.revision();
    let err = session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances": [first], "item": draft, "expected_revision": rev_after})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("draft is stale")), "{err:?}");
    for command in [PREVIEW_LOCAL_SYMBOL, APPLY_LOCAL_SYMBOL] {
        let err = session.execute(command, &json!({"instances": [first], "item": &reopened, "expected_revision": rev_after})).unwrap_err();
        assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("no fork origin")), "{command}: {err:?}");
        assert!(Arc::ptr_eq(&after_replacement, &session.snapshot().unwrap()));
    }
}

/// Preview and Apply preserve the pinned symbol's effective simulation model: direct MCP payloads
/// cannot replace an inferred legacy model, alter or drop an explicit format-10+ simulation
/// binding, or attach a simulation binding to a symbol that had none.
#[test]
fn simulation_model_changes_are_refused() {
    use crate::library::{SimulationBinding, SimulationModel};

    // 1. Legacy pre-format-10 resistor has inferred Resistor model; replacing it with Capacitor is refused.
    let (mut session, _, first, _) = two_native_parts(false);
    let before = session.snapshot().unwrap();
    let rev = session.revision();
    let mut replaced = forked_edited_symbol(&session, &first);
    replaced.simulation =
        Some(SimulationBinding { model: SimulationModel::Capacitor, terminals: vec!["1".into(), "2".into()], parameters: Default::default() });
    let mut replaced_json = serde_json::to_value(&replaced).unwrap();
    replaced_json["format"] = json!("pcbcraft-library-item/14");
    for command in [PREVIEW_LOCAL_SYMBOL, APPLY_LOCAL_SYMBOL] {
        let err = session.execute(command, &json!({"instances": [first], "item": &replaced_json, "expected_revision": rev})).unwrap_err();
        assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("simulation model")), "{command}: {err:?}");
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }

    // 2. Format-11 NPN has an explicit simulation binding; clearing or altering it is refused.
    let mut npn_session = Session::default();
    npn_session.apply("project.new", &json!({"create_board": false})).unwrap();
    let npn = npn_session.libraries().latest_symbol("simulation", "npn").unwrap();
    let npn_digest = crate::library::sources::symbol_digest(&npn).unwrap();
    npn_session
        .apply(
            "schematic.place_symbol",
            &json!({
                "library": "simulation",
                "definition": "npn",
                "definition_revision": npn.revision(),
                "definition_digest": npn_digest,
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": npn_session.revision(),
            }),
        )
        .unwrap();
    let npn_id = npn_session.project().unwrap().components().next().unwrap().id();
    let npn_before = npn_session.snapshot().unwrap();
    let npn_rev = npn_session.revision();
    let npn_pinned = &npn_before.components[&part_instance_key(&npn_id).unwrap()].definition;

    let mut cleared = Draft::from_symbol(npn_pinned).unwrap();
    cleared.simulation = None;
    let mut altered = Draft::from_symbol(npn_pinned).unwrap();
    altered.simulation.as_mut().unwrap().parameters.insert("BF".into(), "250".into());
    for candidate in [&cleared, &altered] {
        for command in [PREVIEW_LOCAL_SYMBOL, APPLY_LOCAL_SYMBOL] {
            let err = npn_session.execute(command, &json!({"instances": [npn_id], "item": candidate, "expected_revision": npn_rev})).unwrap_err();
            assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("simulation model")), "{command}: {err:?}");
            assert!(Arc::ptr_eq(&npn_before, &npn_session.snapshot().unwrap()));
        }
    }

    // 3. A symbol with no simulation model refuses an added binding.
    let mut plain_json: Value = serde_json::from_str(include_str!("../../../../../../libraries/basic-components/symbols/resistor.json")).unwrap();
    plain_json["format"] = json!(crate::library::SYMBOL_FORMAT_V10);
    plain_json["id"] = json!("plain-two-pin");
    plain_json["revision"] = json!(1);
    plain_json.as_object_mut().unwrap().remove("simulation");
    let source_docs = Documents::from([
        ("library.json".into(), new_library("plain-lib", "Plain Lib", LICENSE).unwrap()),
        ("symbols/plain-two-pin.json".into(), serde_json::to_string_pretty(&plain_json).unwrap()),
    ]);
    let mut plain_session = Session::default();
    plain_session.apply("project.new", &json!({"create_board": false})).unwrap();
    plain_session.execute(LOAD, &json!({"source": "plain-lib", "documents": source_docs})).unwrap();
    let plain_sym = plain_session.libraries().latest_symbol("plain-lib", "plain-two-pin").unwrap();
    let plain_digest = crate::library::sources::symbol_digest(&plain_sym).unwrap();
    plain_session
        .apply(
            "schematic.place_symbol",
            &json!({
                "library": "plain-lib",
                "definition": "plain-two-pin",
                "definition_revision": 1,
                "definition_digest": plain_digest,
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": plain_session.revision(),
            }),
        )
        .unwrap();
    let plain_id = plain_session.project().unwrap().components().next().unwrap().id();
    let plain_before = plain_session.snapshot().unwrap();
    let plain_rev = plain_session.revision();
    let plain_pinned = &plain_before.components[&part_instance_key(&plain_id).unwrap()].definition;
    assert!(plain_pinned.simulation.is_none());

    let mut added = Draft::from_symbol(plain_pinned).unwrap();
    added.simulation =
        Some(SimulationBinding { model: SimulationModel::Resistor, terminals: vec!["1".into(), "2".into()], parameters: Default::default() });
    for command in [PREVIEW_LOCAL_SYMBOL, APPLY_LOCAL_SYMBOL] {
        let err = plain_session.execute(command, &json!({"instances": [plain_id], "item": &added, "expected_revision": plain_rev})).unwrap_err();
        assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("simulation model")), "{command}: {err:?}");
        assert!(Arc::ptr_eq(&plain_before, &plain_session.snapshot().unwrap()));
    }
}
