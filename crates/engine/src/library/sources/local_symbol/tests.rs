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
                },
            ),
            (
                "alt".into(),
                Package {
                    name: "Alternate".into(),
                    footprint: Reference { library: LIB.into(), id: "sensor-alt".into(), revision: 1 },
                    mapping: BTreeMap::from([("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])]),
                    unconnected_pads: Vec::new(),
                },
            ),
        ]),
        terminal_ratings: BTreeMap::new(),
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

/// Native part symbol customization pins a project-local symbol carrying origin and revision in its
/// record, derives a local generic part preserving category/fixed params/packages/mappings, leaves
/// sibling instances and external catalogs untouched, survives offline round trips, and undoes in one step.
#[test]
fn native_part_local_symbol_variant_keeps_origin_roundtrips_and_undoes() {
    let (mut session, docs, first, second) = two_native_parts(false);
    let before = session.snapshot().unwrap();
    let before_bytes = encode_documents(before.clone()).unwrap();
    let before_rev = session.revision();
    let draft = forked_edited_symbol(&session, &first);
    let draft_json = serde_json::to_value(&draft).unwrap();

    // Preview does not mutate snapshot, revision or history and reports readable symbol delta.
    let preview = session.execute(PREVIEW_LOCAL_SYMBOL, &json!({"part_instance":first,"item":draft_json,"expected_revision":before_rev})).unwrap();
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["revision"], before_rev);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(preview["origin_symbol"], json!({"library":"basic-components","kind":"symbol","id":"resistor","revision":3}));
    assert_eq!(preview["origin_part"], json!({"library":LIB,"kind":"part","id":"sensor-2p","revision":1}));
    assert_eq!(preview["delta"]["changed_pin_count"], 1);
    assert_eq!(preview["delta"]["pins"][0]["name_changed"]["after"], "IN");

    // Apply commits in one undo step.
    let applied = session.execute(APPLY_LOCAL_SYMBOL, &json!({"part_instance":first,"item":draft_json,"expected_revision":before_rev})).unwrap();
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["revision"], before_rev + 1);
    let local_lib = format!("project-{}", before.id().simple());
    assert_eq!(applied["local_symbol"]["library"], local_lib);
    assert_eq!(applied["local_symbol"]["revision"], 1);
    assert_eq!(applied["local_part"]["library"], local_lib);
    assert_eq!(applied["local_part"]["revision"], 1);
    assert!(applied["local_symbol"]["id"].as_str().unwrap().starts_with("symbol-"));
    assert!(applied["local_part"]["id"].as_str().unwrap().starts_with("part-"));

    let after = session.snapshot().unwrap();
    let first_ordinal = part_instance_key(&first).unwrap();
    let second_ordinal = part_instance_key(&second).unwrap();
    let first_component = &after.components[&first_ordinal];
    let second_component = &after.components[&second_ordinal];

    // Variant symbol keeps origin and revision in its record.
    let origin_ref = Reference { library: "basic-components".into(), id: "resistor".into(), revision: 3 };
    let provenance = first_component.definition.provenance.as_ref().unwrap();
    assert_eq!(provenance.library_name, "Project-only");
    assert_eq!(provenance.origin.as_ref(), Some(&origin_ref));
    assert_eq!(first_component.definition.library, local_lib);
    assert_eq!(first_component.definition.revision(), 1);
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

/// An orderable MPN selection must be cleared explicitly before applying a local symbol variant.
#[test]
fn uncleared_mpn_is_refused_until_explicitly_cleared() {
    let (mut session, _, first, _) = two_native_parts(true);
    let draft_json = serde_json::to_value(forked_edited_symbol(&session, &first)).unwrap();
    let rev = session.revision();
    let err = session.execute(APPLY_LOCAL_SYMBOL, &json!({"part_instance":first,"item":draft_json,"expected_revision":rev})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("Clear the orderable manufacturer part selection")), "{err:?}");
    assert_eq!(session.revision(), rev);

    // Explicitly clear the MPN selection; applying the same local variant now succeeds.
    session.apply(SET_PART, &json!({"component":first,"manufacturer":null,"expected_revision":session.revision()})).unwrap();
    let applied =
        session.execute(APPLY_LOCAL_SYMBOL, &json!({"part_instance":first,"item":draft_json,"expected_revision":session.revision()})).unwrap();
    assert_eq!(applied["applied"], true);
    assert!(applied["local_part"].is_object());
}

/// Adding, removing or renumbering terminals, changing unit IDs, passing a footprint item, or
/// using a stale revision are refused without modifying the project.
#[test]
fn terminal_or_unit_identity_changes_wrong_kind_and_stale_revision_are_refused() {
    let (mut session, _, first, _) = two_native_parts(false);
    let rev = session.revision();
    let base_draft = forked_edited_symbol(&session, &first);

    // Added terminal refused.
    let mut authoring = crate::authoring::Session::new(base_draft.clone(), false).unwrap();
    let pin_id = base_draft.objects.iter().find_map(|(k, p)| matches!(p, Primitive::Pin { .. }).then_some(*k)).unwrap();
    authoring.execute(0, crate::authoring::Action::Duplicate { objects: vec![pin_id], offset: Point { x_nm: 0, y_nm: GRID_NM * 2 } }).unwrap();
    let added = authoring.snapshot();
    added.validate().unwrap();
    let err = session.execute(APPLY_LOCAL_SYMBOL, &json!({"part_instance":first,"item":added,"expected_revision":rev})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("preserve exact terminal identities")), "{err:?}");

    // Removed terminal refused.
    let mut removed = base_draft.clone();
    let pin_key = removed.objects.iter().find_map(|(k, p)| matches!(p, Primitive::Pin { number, .. } if number == "2").then_some(*k)).unwrap();
    removed.objects.remove(&pin_key);
    let err = session.execute(APPLY_LOCAL_SYMBOL, &json!({"part_instance":first,"item":removed,"expected_revision":rev})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("preserve exact terminal identities")), "{err:?}");

    // Renumbered terminal refused.
    let mut renumbered = base_draft.clone();
    for primitive in renumbered.objects.values_mut() {
        if let Primitive::Pin { number, .. } = primitive
            && number == "2"
        {
            *number = "3".into();
        }
    }
    let err = session.execute(APPLY_LOCAL_SYMBOL, &json!({"part_instance":first,"item":renumbered,"expected_revision":rev})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("preserve exact terminal identities")), "{err:?}");

    // Renamed unit identity refused.
    let mut renamed_unit = base_draft.clone();
    renamed_unit.unit = "alt".into();
    let err = session.execute(APPLY_LOCAL_SYMBOL, &json!({"part_instance":first,"item":renamed_unit,"expected_revision":rev})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("preserve exact unit identities")), "{err:?}");

    // Footprint authoring item refused.
    let footprint = Draft::new(DraftKind::Footprint).unwrap();
    let err = session.execute(APPLY_LOCAL_SYMBOL, &json!({"part_instance":first,"item":footprint,"expected_revision":rev})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("only to symbol items")), "{err:?}");

    // A terminal can keep its identity and still be invalid because it moved or changed type.
    for (move_point, expected) in [(true, "preserve the connection point"), (false, "preserve the electrical type")] {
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
        let err = session.execute(APPLY_LOCAL_SYMBOL, &json!({"part_instance":first,"item":draft,"expected_revision":rev})).unwrap_err();
        assert!(matches!(err, CommandError::InvalidParams(ref msg) if msg.contains(expected)), "{err:?}");
    }
    // Stale revision refused.
    let err = session.execute(APPLY_LOCAL_SYMBOL, &json!({"part_instance":first,"item":base_draft,"expected_revision":rev + 1})).unwrap_err();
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
    let applied = session.execute(APPLY_LOCAL_SYMBOL, &json!({"part_instance":id,"item":draft,"expected_revision":session.revision()})).unwrap();
    assert_eq!(applied["applied"], true);
    assert!(applied["origin_part"].is_null());
    assert!(applied["local_part"].is_null());
    assert_eq!(applied["origin_symbol"], json!({"library":"basic-components","kind":"symbol","id":"resistor","revision":3}));
    assert_eq!(applied["delta"]["changed_pin_count"], 1);

    let after = session.snapshot().unwrap();
    let ordinal = part_instance_key(&id).unwrap();
    let provenance = after.components[&ordinal].definition.provenance.as_ref().unwrap();
    assert_eq!(provenance.origin, Some(Reference { library: "basic-components".into(), id: "resistor".into(), revision: 3 }));

    assert_eq!(after.components[&ordinal].definition.format(), crate::library::SYMBOL_FORMAT_V10);
    let saved = encode_documents(after).unwrap();
    let local_path = format!(
        "library/symbols/{}/{}.r1.json",
        applied["local_symbol"]["library"].as_str().unwrap(),
        applied["local_symbol"]["id"].as_str().unwrap()
    );
    let local: Value = serde_json::from_slice(&saved[&local_path]).unwrap();
    assert_eq!(local["format"], crate::library::SYMBOL_FORMAT_V10);
    let mut wrong_version = local.clone();
    wrong_version["format"] = json!(crate::library::SYMBOL_FORMAT_V9);
    assert!(crate::library::read_saved_copy(wrong_version).unwrap_err().contains("requires pcbcraft-symbol/10"));
    let mut missing_origin = local;
    missing_origin["provenance"].as_object_mut().unwrap().remove("origin");
    assert!(crate::library::read_saved_copy(missing_origin).unwrap_err().contains("requires saved project-only origin provenance"));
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
        let err = session.execute(command, &json!({"part_instance":component,"item":exchanged,"expected_revision":revision})).unwrap_err();
        assert!(matches!(err, CommandError::InvalidParams(ref msg) if msg.contains("preserve terminal membership of unit a")), "{err:?}");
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
        session.execute(APPLY_LOCAL_SYMBOL, &json!({"part_instance": component, "item": draft, "expected_revision": session.revision()})).unwrap();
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
    let reopened = decode_documents(&encode_documents(after).unwrap()).unwrap();
    let reopened_wire = reopened.wires().first().unwrap();
    assert_eq!(reopened_wire.endpoints(), wire.endpoints());
    assert_eq!(reopened.wire_path(reopened_wire), path);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
}

/// Preview and apply validate only the derived local symbol and optional derived part closure,
/// never encoding the whole project or board copper on the editor thread.
#[test]
fn preview_and_apply_bound_serialization_to_local_symbol_closure() {
    let (mut session, _, first, _) = two_native_parts(false);
    if session.project().unwrap().boards().next().unwrap().setup().is_none() {
        session
            .apply(
                crate::INITIALIZE_BOARD_SETUP,
                &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let board = session.project().unwrap().boards().next().unwrap();
    let front = board
        .setup()
        .unwrap()
        .layers()
        .iter()
        .find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Copper && layer.side == Some(crate::board::setup::Side::Front))
        .unwrap()
        .id;
    Arc::make_mut(&mut Arc::make_mut(session.project.as_mut().unwrap()).board).tracks = (1..=8192_usize)
        .map(|i| {
            let y_nm = 10_000_000 + 110_000 * i64::try_from(i).unwrap();
            crate::board::track::Track {
                id: uuid::Uuid::from_u128(u128::try_from(i).unwrap()),
                locked: false,
                layer: front,
                width_nm: 100_000,
                start: Point { x_nm: 0, y_nm },
                end: Point { x_nm: 500_000, y_nm },
            }
        })
        .collect();
    let copper = session.snapshot().unwrap().board.tracks.clone();
    let draft = serde_json::to_value(forked_edited_symbol(&session, &first)).unwrap();
    let rev = session.revision();
    let params = json!({"part_instance": first, "item": draft, "expected_revision": rev});

    let _ = crate::persistence::take_board_record_writes();
    let preview = session.execute(PREVIEW_LOCAL_SYMBOL, &params).unwrap();
    assert_eq!(preview["applied"], false);
    assert_eq!(crate::persistence::take_board_record_writes(), 0, "preview must not encode board documents");

    let applied = session.execute(APPLY_LOCAL_SYMBOL, &params).unwrap();
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["revision"], rev + 1);
    assert_eq!(crate::persistence::take_board_record_writes(), 0, "apply must not encode board documents");
    assert_eq!(session.snapshot().unwrap().board.tracks, copper);

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.revision(), rev + 2);
    assert_eq!(session.snapshot().unwrap().board.tracks, copper);
}
