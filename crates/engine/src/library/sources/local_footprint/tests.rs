use super::*;
use crate::{
    ASSIGN_FOOTPRINT, CommandError, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, Session,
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
        sources::{APPLY_LOCAL_FOOTPRINT, Documents, LOAD, PREVIEW_LOCAL_FOOTPRINT, REMOVE, RESOLVE_PART, manufacturer_digest},
    },
    part_instances::{PLACE_PART, SET_PART},
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
};
use std::collections::BTreeMap;

const LIB: &str = "connector-demo";
const LICENSE: &str = "MIT OR Apache-2.0";

/// Build a native footprint JSON document with two electrical pads ("1" and "2").
fn make_footprint_doc(id: &str, name: &str, pad_width_nm: i64) -> String {
    let mut item = Draft::new(DraftKind::Footprint).unwrap();
    item.library = LIB.into();
    item.id = id.into();
    item.revision = 1;
    item.name = name.into();
    item.license = LICENSE.into();
    for primitive in item.objects.values_mut() {
        if let Primitive::Pad { pad } = primitive {
            pad.width_nm = pad_width_nm;
        }
    }
    serde_json::to_string_pretty(&item.export_native().unwrap()).unwrap()
}

/// Build an external native library containing a two-package connector part, its category,
/// fixed parameters, and an orderable manufacturer part for the `"std"` package.
fn native_connector_library() -> Documents {
    let source = Source { kind: "manual".into(), reference: "Connector datasheet rev A".into(), locator: "https://example.invalid/conn".into() };
    let category = Category {
        format: CATEGORY_FORMAT.into(),
        library: LIB.into(),
        id: "connector".into(),
        revision: 1,
        name: "Connector".into(),
        license: LICENSE.into(),
        fields: BTreeMap::from([("connector-demo:pitch".into(), Field { name: "Pitch".into(), value_type: FieldType::Text {} })]),
    };
    let part = PartDefinition {
        format: PART_FORMAT.into(),
        library: LIB.into(),
        id: "conn-2p".into(),
        revision: 1,
        name: "2-pin Board Connector".into(),
        license: LICENSE.into(),
        source: source.clone(),
        symbol: Some(Reference { library: "basic-components".into(), id: "resistor".into(), revision: 3 }),
        category: Some(CategoryBinding { definition: category.reference(), primary_value: None }),
        fixed_parameters: BTreeMap::from([("connector-demo:pitch".into(), PartValue::Text { value: "2.54 mm".into() })]),
        packages: BTreeMap::from([
            (
                "std".into(),
                Package {
                    name: "Standard".into(),
                    footprint: Reference { library: LIB.into(), id: "conn-std".into(), revision: 1 },
                    model: None,
                    mapping: BTreeMap::from([("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])]),
                    unconnected_pads: Vec::new(),
                },
            ),
            (
                "alt".into(),
                Package {
                    name: "Alternate".into(),
                    footprint: Reference { library: LIB.into(), id: "conn-alt".into(), revision: 1 },
                    model: None,
                    mapping: BTreeMap::from([("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])]),
                    unconnected_pads: Vec::new(),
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
        id: "conn-2p-mpn".into(),
        revision: 1,
        name: "Vendor 2-pin Connector".into(),
        license: LICENSE.into(),
        source,
        manufacturer: "ExampleConn".into(),
        mpn: "EC-2P-STD".into(),
        part: part.reference(),
        package: "std".into(),
        datasheet: None,
        specifications: BTreeMap::from([("connector-demo:pitch".into(), PartValue::Text { value: "2.54 mm".into() })]),
    };
    Documents::from([
        ("library.json".into(), new_library(LIB, "Connector Demo", LICENSE).unwrap()),
        ("categories/connector.json".into(), serde_json::to_string_pretty(&category).unwrap()),
        ("footprints/conn-std.json".into(), make_footprint_doc("conn-std", "Connector Standard", 1_000_000)),
        ("footprints/conn-alt.json".into(), make_footprint_doc("conn-alt", "Connector Alternate", 1_200_000)),
        ("parts/conn-2p.json".into(), serde_json::to_string_pretty(&part).unwrap()),
        ("manufacturer-parts/conn-2p-mpn.json".into(), serde_json::to_string_pretty(&mpn).unwrap()),
    ])
}

/// Place two native connector instances onto a board and return their instance IDs.
fn two_connector_board(with_mpn: bool) -> (Session, Documents, String, String) {
    let docs = native_connector_library();
    let mut session = Session::default();
    assert!(!session.available(PREVIEW_LOCAL_FOOTPRINT));
    assert!(!session.available(APPLY_LOCAL_FOOTPRINT));
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    assert!(session.available(PREVIEW_LOCAL_FOOTPRINT));
    assert!(session.available(APPLY_LOCAL_FOOTPRINT));
    let loaded = session.execute(LOAD, &json!({"source":LIB,"documents":docs})).unwrap();
    let source = loaded.as_array().unwrap().iter().find(|s| s["source"] == LIB).unwrap();
    assert_eq!(source["problems"], json!([]));
    let resolved = session.execute(RESOLVE_PART, &json!({"library":LIB,"definition":"conn-2p","definition_revision":1})).unwrap();
    let mpn_record = session.libraries().manufacturer_part(&Reference { library: LIB.into(), id: "conn-2p-mpn".into(), revision: 1 }).unwrap();
    let mut ids = Vec::new();
    for (index, x_nm) in [0, 20_000_000].into_iter().enumerate() {
        let mut params = json!({
            "library": LIB,
            "definition": "conn-2p",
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
        session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":id,"x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        ids.push(id);
    }
    session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    (session, docs, ids[0].clone(), ids[1].clone())
}

/// Fork the pinned footprint of `instance_id` and widen pad "1" by `delta_width_nm`.
fn forked_widened_footprint(session: &Session, instance_id: &str, delta_width_nm: i64) -> Draft {
    let project = session.project().unwrap();
    let ordinal = part_instance_key(instance_id).unwrap();
    let assignment = project.package_assignments().get(&ordinal).unwrap();
    let pinned = project.assignment_definition(&assignment.key()).unwrap();
    let mut draft = Draft::from_footprint(pinned).unwrap();
    for primitive in draft.objects.values_mut() {
        if let Primitive::Pad { pad } = primitive
            && pad.number == "1"
        {
            pad.width_nm += delta_width_nm;
        }
    }
    draft
}

/// Native part footprint customization derives a project-local footprint and part for one instance,
/// preserves symbol/category/fixed params/mappings/unrelated packages, leaves sibling instances and
/// external sources untouched, survives folder + archive offline roundtrips, and undoes in one step.
#[test]
fn native_part_local_footprint_variant_applies_roundtrips_and_undoes() {
    let (mut session, docs, first, second) = two_connector_board(false);
    let before = session.snapshot().unwrap();
    let before_bytes = encode_documents(before.clone()).unwrap();
    let before_rev = session.revision();
    let draft = forked_widened_footprint(&session, &first, 400_000);
    let draft_json = serde_json::to_value(&draft).unwrap();

    // Preview does not mutate snapshot, revision or history and reports pad delta.
    let preview = session.execute(PREVIEW_LOCAL_FOOTPRINT, &json!({"part_instance":first,"item":draft_json,"expected_revision":before_rev})).unwrap();
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["revision"], before_rev);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(preview["origin_footprint"], json!({"library":LIB,"kind":"footprint","id":"conn-std","revision":1}));
    assert_eq!(preview["origin_part"], json!({"library":LIB,"kind":"part","id":"conn-2p","revision":1}));
    assert_eq!(preview["package"], "std");
    assert!(preview["delta"].is_object());

    // Apply commits in one undo step.
    let applied = session.execute(APPLY_LOCAL_FOOTPRINT, &json!({"part_instance":first,"item":draft_json,"expected_revision":before_rev})).unwrap();
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["revision"], before_rev + 1);
    let local_lib = format!("project-{}", before.id().simple());
    assert_eq!(applied["local_footprint"]["library"], local_lib);
    assert_eq!(applied["local_footprint"]["revision"], 1);
    assert_eq!(applied["local_part"]["library"], local_lib);
    assert_eq!(applied["local_part"]["revision"], 1);
    assert!(applied["local_footprint"]["id"].as_str().unwrap().starts_with("footprint-"));
    assert!(applied["local_part"]["id"].as_str().unwrap().starts_with("part-"));

    let after = session.snapshot().unwrap();
    let first_ordinal = part_instance_key(&first).unwrap();
    let second_ordinal = part_instance_key(&second).unwrap();
    let first_part = after.components[&first_ordinal].part.as_ref().unwrap();
    let second_part = after.components[&second_ordinal].part.as_ref().unwrap();

    // Derived part preserves symbol, category, fixed parameters, mappings, and unrelated packages.
    let derived_part = &first_part.resolved.definition;
    assert_eq!(derived_part.library, local_lib);
    assert_eq!(derived_part.symbol, Some(Reference { library: "basic-components".into(), id: "resistor".into(), revision: 3 }));
    assert_eq!(derived_part.category.as_ref().unwrap().definition.id, "connector");
    assert_eq!(derived_part.fixed_parameters["connector-demo:pitch"], PartValue::Text { value: "2.54 mm".into() });
    assert!(derived_part.source.reference.contains("Fork of connector-demo/conn-2p r1"));
    assert_eq!(derived_part.packages["alt"].footprint, Reference { library: LIB.into(), id: "conn-alt".into(), revision: 1 });
    assert_eq!(derived_part.packages["std"].footprint.library, local_lib);
    assert_eq!(derived_part.packages["std"].footprint.id, applied["local_footprint"]["id"]);
    assert_eq!(derived_part.packages["std"].footprint.revision, 1);

    // Derived footprint keeps origin provenance and updated pad width.
    let derived_fp = &first_part.resolved.footprints["std"];
    assert!(derived_fp.source.reference.contains("Fork of connector-demo/conn-std r1"));
    assert_eq!(derived_fp.pads.iter().find(|p| p.number == "1").unwrap().width_nm, 1_400_000);

    // Sibling instance retains its original part and footprint unchanged.
    assert_eq!(second_part.resolved.definition.library, LIB);
    assert_eq!(second_part.resolved.definition.id, "conn-2p");
    assert_eq!(second_part.resolved.footprints["std"].library, LIB);
    assert_eq!(second_part.resolved.footprints["std"].pads.iter().find(|p| p.number == "1").unwrap().width_nm, 1_000_000);

    // Inventory classifies local records as Project-only; external publish rejects project-* targets.
    let inventory = Inventory::from_project(&after).unwrap();
    let local_fp_key =
        Key { library: local_lib.clone(), kind: Kind::Footprint, id: applied["local_footprint"]["id"].as_str().unwrap().into(), revision: 1 };
    assert_eq!(inventory.status(inventory.item(&local_fp_key).unwrap(), session.libraries()), "Project-only");
    let new_err = new_library(&local_lib, "Reserved", LICENSE).unwrap_err();
    assert!(new_err.contains("project-"), "{new_err}");
    let bad_manifest = json!({"format": crate::library::LIBRARY_FORMAT, "id": local_lib, "name": "Reserved", "license": LICENSE}).to_string();
    let prep_err = prepare(Arc::new(draft), &bad_manifest, 0, None, false).unwrap_err();
    assert!(prep_err.contains("project-"), "{prep_err}");

    // External source catalog is untouched.
    let orig_fp = session
        .libraries()
        .item(&Key { library: LIB.into(), kind: Kind::Footprint, id: "conn-std".into(), revision: 1 })
        .unwrap()
        .footprint()
        .unwrap();
    assert_eq!(orig_fp.pads.iter().find(|p| p.number == "1").unwrap().width_nm, 1_000_000);

    // Folder and archive save/reopen offline roundtrip without the external library loaded.
    let folder = encode_documents(after.clone()).unwrap();
    let archive = encode_packed(after.clone()).unwrap();
    session.execute(REMOVE, &json!({"source":LIB})).unwrap();
    let reopened_folder = decode_documents(&folder).unwrap();
    let reopened_archive = decode_packed(&archive).unwrap().project;
    assert_eq!(encode_documents(reopened_folder).unwrap(), folder);
    assert_eq!(encode_packed(reopened_archive).unwrap(), archive);

    // Source documents map never mutated.
    assert_eq!(docs["footprints/conn-std.json"], native_connector_library()["footprints/conn-std.json"]);

    // One-step undo restores exact prior snapshot and redo restores the local variant.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), folder);
}

/// An orderable MPN selection must be cleared explicitly before applying a local footprint variant.
#[test]
fn uncleared_mpn_is_refused_until_explicitly_cleared() {
    let (mut session, _, first, _) = two_connector_board(true);
    let draft_json = serde_json::to_value(forked_widened_footprint(&session, &first, 300_000)).unwrap();
    let rev = session.revision();
    let err = session.execute(APPLY_LOCAL_FOOTPRINT, &json!({"part_instance":first,"item":draft_json,"expected_revision":rev})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("Clear the orderable manufacturer part selection")), "{err:?}");
    assert_eq!(session.revision(), rev);

    // Explicitly clear the MPN selection; applying the same local variant now succeeds.
    session.apply(SET_PART, &json!({"component":first,"manufacturer":null,"expected_revision":session.revision()})).unwrap();
    let applied =
        session.execute(APPLY_LOCAL_FOOTPRINT, &json!({"part_instance":first,"item":draft_json,"expected_revision":session.revision()})).unwrap();
    assert_eq!(applied["applied"], true);
    assert!(applied["local_part"].is_object());
}

/// Adding, removing or renumbering pads, passing a symbol item, or using a stale revision are refused.
#[test]
fn pad_identity_changes_wrong_kind_and_stale_revision_are_refused() {
    let (mut session, _, first, _) = two_connector_board(false);
    let rev = session.revision();
    let base_draft = forked_widened_footprint(&session, &first, 200_000);

    // Added pad refused.
    let mut authoring = crate::authoring::Session::new(base_draft.clone(), false).unwrap();
    let pad_id = base_draft.objects.iter().find_map(|(k, p)| matches!(p, Primitive::Pad { .. }).then_some(*k)).unwrap();
    authoring
        .execute(0, crate::authoring::Action::Duplicate { objects: vec![pad_id], offset: crate::schematic::Point { x_nm: 2_000_000, y_nm: 0 } })
        .unwrap();
    let added = authoring.snapshot();
    added.validate().unwrap();
    let err = session.execute(APPLY_LOCAL_FOOTPRINT, &json!({"part_instance":first,"item":added,"expected_revision":rev})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("preserve exact pad identities")), "{err:?}");

    // Removed pad refused.
    let mut removed = base_draft.clone();
    let pad_key = removed.objects.iter().find_map(|(k, p)| matches!(p, Primitive::Pad { pad } if pad.number == "2").then_some(*k)).unwrap();
    removed.objects.remove(&pad_key);
    let err = session.execute(APPLY_LOCAL_FOOTPRINT, &json!({"part_instance":first,"item":removed,"expected_revision":rev})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("preserve exact pad identities")), "{err:?}");

    // Renumbered pad refused.
    let mut renumbered = base_draft.clone();
    for primitive in renumbered.objects.values_mut() {
        if let Primitive::Pad { pad } = primitive
            && pad.number == "2"
        {
            pad.number = "3".into();
        }
    }
    let err = session.execute(APPLY_LOCAL_FOOTPRINT, &json!({"part_instance":first,"item":renumbered,"expected_revision":rev})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("preserve exact pad identities")), "{err:?}");

    // Symbol authoring item refused.
    let symbol = Draft::new(DraftKind::Symbol).unwrap();
    let err = session.execute(APPLY_LOCAL_FOOTPRINT, &json!({"part_instance":first,"item":symbol,"expected_revision":rev})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("only to footprint items")), "{err:?}");

    // Stale revision refused.
    let err = session.execute(APPLY_LOCAL_FOOTPRINT, &json!({"part_instance":first,"item":base_draft,"expected_revision":rev + 1})).unwrap_err();
    assert!(matches!(err, CommandError::StaleRevision { current } if current == rev), "{err:?}");
    assert_eq!(session.revision(), rev);
}

/// A draft with no fork origin is refused by both commands, even when its pads match the placed
/// footprint, so another footprint's geometry can't be applied unnoticed (#1956). The same draft
/// with its origin applies.
#[test]
fn a_draft_without_a_fork_origin_is_refused() {
    let (mut session, _, first, _) = two_connector_board(false);
    let before = session.snapshot().unwrap();
    let rev = session.revision();
    let draft = serde_json::to_value(forked_widened_footprint(&session, &first, 200_000)).unwrap();
    let mut detached = draft.clone();
    assert!(detached.as_object_mut().unwrap().remove("forked_footprint").is_some());
    for command in [PREVIEW_LOCAL_FOOTPRINT, APPLY_LOCAL_FOOTPRINT] {
        let err = session.execute(command, &json!({"part_instance":first,"item":detached,"expected_revision":rev})).unwrap_err();
        assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("no fork origin")), "{command}: {err:?}");
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
    session.execute(APPLY_LOCAL_FOOTPRINT, &json!({"part_instance":first,"item":draft,"expected_revision":rev})).unwrap();
    assert_eq!(session.revision(), rev + 1);
}

/// Symbol-only instances receive a local footprint without deriving a native part, roundtrip offline, and undo cleanly.
#[test]
fn symbol_only_instance_local_footprint_applies_and_undoes() {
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
    session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":id,"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let before_bytes = encode_documents(session.snapshot().unwrap()).unwrap();
    let draft = forked_widened_footprint(&session, &id, 250_000);
    let applied = session.execute(APPLY_LOCAL_FOOTPRINT, &json!({"part_instance":id,"item":draft,"expected_revision":session.revision()})).unwrap();
    assert_eq!(applied["applied"], true);
    assert!(applied["origin_part"].is_null());
    assert!(applied["local_part"].is_null());
    assert!(applied["package"].is_null());
    assert!(applied["delta"].is_object());
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
}

/// Locked placements, pad test-point marks, and divergent placement/assignment terminal maps are
/// refused consistently by preview and apply without modifying snapshot, revision, or history.
#[test]
fn locked_test_points_and_divergent_mapping_are_refused() {
    let (mut session, _, first, _) = two_connector_board(false);
    let draft = forked_widened_footprint(&session, &first, 250_000);
    let ordinal = part_instance_key(&first).unwrap();

    // Locked placement refused on both preview and apply; succeeds after unlock.
    Arc::make_mut(&mut Arc::make_mut(session.project.as_mut().unwrap()).board).footprints_mut()[0].locked = true;
    let before = session.snapshot().unwrap();
    let rev = session.revision();
    for command in [PREVIEW_LOCAL_FOOTPRINT, APPLY_LOCAL_FOOTPRINT] {
        let err = session.execute(command, &json!({"part_instance":first,"item":draft,"expected_revision":rev})).unwrap_err();
        assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("Unlock the footprint")), "{command}: {err:?}");
        assert_eq!(session.revision(), rev);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
    Arc::make_mut(&mut Arc::make_mut(session.project.as_mut().unwrap()).board).footprints_mut()[0].locked = false;

    // Pad test-point marks refused on both preview and apply.
    Arc::make_mut(&mut Arc::make_mut(session.project.as_mut().unwrap()).board).footprints_mut()[0]
        .test_points
        .insert("1".into(), crate::board::test_points::Flags { assembly: Some(crate::board::test_points::Sides::Top), fabrication: None });
    let before = session.snapshot().unwrap();
    for command in [PREVIEW_LOCAL_FOOTPRINT, APPLY_LOCAL_FOOTPRINT] {
        let err = session.execute(command, &json!({"part_instance":first,"item":draft,"expected_revision":rev})).unwrap_err();
        assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("test-point marks")), "{command}: {err:?}");
        assert_eq!(session.revision(), rev);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
    Arc::make_mut(&mut Arc::make_mut(session.project.as_mut().unwrap()).board).footprints_mut()[0].test_points.clear();

    // Divergent placement vs assignment terminal map refused on both preview and apply.
    Arc::make_mut(&mut Arc::make_mut(session.project.as_mut().unwrap()).board).assignments.get_mut(&ordinal).unwrap().mapping =
        crate::board::parse_mapping(&json!({"1":"2","2":"1"})).unwrap();
    let before = session.snapshot().unwrap();
    for command in [PREVIEW_LOCAL_FOOTPRINT, APPLY_LOCAL_FOOTPRINT] {
        let err = session.execute(command, &json!({"part_instance":first,"item":draft,"expected_revision":rev})).unwrap_err();
        assert!(matches!(&err, CommandError::InvalidParams(msg) if msg.contains("different terminal maps")), "{command}: {err:?}");
        assert_eq!(session.revision(), rev);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
}

/// Read-only sessions allow previewing a local footprint variant but refuse applying it.
#[test]
fn read_only_session_allows_preview_and_refuses_apply() {
    let (session, _, first, _) = two_connector_board(false);
    let draft = forked_widened_footprint(&session, &first, 250_000);
    let mut read_only = Session::with_scope(crate::SessionScope::ReadOnly);
    read_only.open_snapshot(session.snapshot().unwrap());
    assert!(read_only.available(PREVIEW_LOCAL_FOOTPRINT));
    assert!(read_only.scope().admits(PREVIEW_LOCAL_FOOTPRINT));
    assert!(!read_only.scope().admits(APPLY_LOCAL_FOOTPRINT));
    let before = read_only.snapshot().unwrap();
    let rev = read_only.revision();

    let preview = read_only.execute(PREVIEW_LOCAL_FOOTPRINT, &json!({"part_instance":first,"item":draft,"expected_revision":rev})).unwrap();
    assert_eq!(preview["applied"], false);
    assert!(Arc::ptr_eq(&before, &read_only.snapshot().unwrap()));

    let err = read_only.execute(APPLY_LOCAL_FOOTPRINT, &json!({"part_instance":first,"item":draft,"expected_revision":rev})).unwrap_err();
    assert!(matches!(err, CommandError::OutOfScope { command: APPLY_LOCAL_FOOTPRINT }), "{err:?}");
    assert_eq!(read_only.revision(), rev);
    assert!(Arc::ptr_eq(&before, &read_only.snapshot().unwrap()));
}

/// Unplaced schematic-only instances with a pinned native footprint accept local variants,
/// roundtrip offline without a board, and undo cleanly.
#[test]
fn unplaced_schematic_only_instance_applies_and_undoes() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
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
    let draft = forked_widened_footprint(&session, &id, 200_000);
    let applied = session.execute(APPLY_LOCAL_FOOTPRINT, &json!({"part_instance":id,"item":draft,"expected_revision":session.revision()})).unwrap();
    assert_eq!(applied["applied"], true);
    assert!(applied["footprint"].is_null());
    assert!(applied["delta"].is_null());
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
}

/// Fork provenance avoids false prefix matches across revision numbers (e.g. r1 vs r10).
#[test]
fn fork_reference_distinguishes_revision_prefixes() {
    assert_eq!(fork_reference("lib", "fp", 1, ""), "Fork of lib/fp r1");
    assert_eq!(fork_reference("lib", "fp", 1, "Fork of lib/fp r1"), "Fork of lib/fp r1");
    assert_eq!(fork_reference("lib", "fp", 1, "Fork of lib/fp r1; original"), "Fork of lib/fp r1; original");
    assert_eq!(fork_reference("lib", "fp", 1, "Fork of lib/fp r10; original"), "Fork of lib/fp r1; Fork of lib/fp r10; original");
}

/// Preview and Apply build one copper index each, independent of the number of changed pads.
/// Vary the copper population separately and ensure Undo restores it in one step.
#[test]
fn preview_and_apply_scale_linearly_with_board_copper() {
    for tracks in [1024_usize, 8192] {
        let (mut session, _, first, _) = two_connector_board(false);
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
        Arc::make_mut(&mut Arc::make_mut(session.project.as_mut().unwrap()).board).tracks = (1..=tracks)
            .map(|i| {
                let y_nm = 10_000_000 + 110_000 * i64::try_from(i).unwrap();
                crate::board::track::Track {
                    id: uuid::Uuid::from_u128(u128::try_from(i).unwrap()),
                    locked: false,
                    layer: front,
                    width_nm: 100_000,
                    start: crate::schematic::Point { x_nm: 0, y_nm },
                    end: crate::schematic::Point { x_nm: 500_000, y_nm },
                }
            })
            .collect();
        let copper = session.snapshot().unwrap().board.tracks.clone();
        for changed in [1, 2] {
            let mut draft = forked_widened_footprint(&session, &first, 300_000);
            if changed == 2 {
                for primitive in draft.objects.values_mut() {
                    if let Primitive::Pad { pad } = primitive
                        && pad.number == "2"
                    {
                        pad.width_nm += 300_000;
                    }
                }
            }
            let rev = session.revision();
            let params = json!({"part_instance":first,"item":draft,"expected_revision":rev});
            footprint_delta::INDEX_BUILDS.set(0);
            let preview = session.execute(PREVIEW_LOCAL_FOOTPRINT, &params).unwrap();
            assert_eq!(footprint_delta::INDEX_BUILDS.replace(0), 1);
            assert_eq!(preview["delta"]["pads"].as_array().unwrap().len(), changed);
            assert_eq!(preview["applied"], false);
            let applied = session.execute(APPLY_LOCAL_FOOTPRINT, &params).unwrap();
            assert_eq!(footprint_delta::INDEX_BUILDS.replace(0), 1);
            assert_eq!(applied["delta"], preview["delta"]);
            assert_eq!(applied["revision"], rev + 1);
            assert_eq!(session.snapshot().unwrap().board.tracks, copper);
            session.apply("edit.undo", &Value::Null).unwrap();
            assert_eq!(session.revision(), rev + 2);
            assert_eq!(session.snapshot().unwrap().board.tracks, copper);
        }
    }
}

/// A native footprint placed directly with `pcb.place_footprint` (no explicit `board.assignments`
/// entry) can be previewed, applied, saved/reopened offline, and undone; explicit assignment
/// mismatches are still refused.
#[test]
fn placed_native_footprint_without_explicit_assignment_previews_and_applies() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let (id, symbol_id) = {
        let project = session.project().unwrap();
        (project.components().next().unwrap().id(), project.symbols().first().unwrap().id())
    };
    session
        .apply(
            crate::PLACE_FOOTPRINT,
            &json!({
                "symbol": symbol_id,
                "definition": "resistor-0603",
                "x_nm": 0,
                "y_nm": 0,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    assert!(session.project().unwrap().package_assignments().is_empty(), "pcb.place_footprint leaves board.assignments empty");

    let before = session.snapshot().unwrap();
    let before_bytes = encode_documents(before.clone()).unwrap();
    let before_rev = session.revision();
    let ordinal = part_instance_key(&id).unwrap();
    let placement = before.board.footprint_for_part_instance(ordinal).unwrap();
    let pinned = before.board.definition_for(placement).unwrap();
    let mut draft = Draft::from_footprint(pinned).unwrap();
    for primitive in draft.objects.values_mut() {
        if let Primitive::Pad { pad } = primitive
            && pad.number == "1"
        {
            pad.width_nm += 250_000;
        }
    }
    let draft_json = serde_json::to_value(&draft).unwrap();

    let preview = session.execute(PREVIEW_LOCAL_FOOTPRINT, &json!({"part_instance":id,"item":draft_json,"expected_revision":before_rev})).unwrap();
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["revision"], before_rev);
    assert!(preview["delta"].is_object());
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));

    let applied = session.execute(APPLY_LOCAL_FOOTPRINT, &json!({"part_instance":id,"item":draft_json,"expected_revision":before_rev})).unwrap();
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["revision"], before_rev + 1);
    assert!(applied["local_footprint"]["library"].as_str().unwrap().starts_with("project-"));

    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);

    // An explicit assignment entry still takes precedence and triggers the mismatch refusal.
    Arc::make_mut(&mut Arc::make_mut(session.project.as_mut().unwrap()).board).assignments.insert(
        ordinal,
        crate::board::assignment::Assignment {
            component: ordinal,
            library: "basic-components".into(),
            definition: "resistor-0402".into(),
            definition_revision: 1,
            mapping: crate::board::parse_mapping(&json!({"1":"1","2":"2"})).unwrap(),
            unconnected_pads: Vec::new(),
        },
    );
    let rev = session.revision();
    for command in [PREVIEW_LOCAL_FOOTPRINT, APPLY_LOCAL_FOOTPRINT] {
        let err = session.execute(command, &json!({"part_instance":id,"item":draft_json,"expected_revision":rev})).unwrap_err();
        assert!(
            matches!(&err, CommandError::InvalidParams(msg) if msg.contains("Placed footprint and current package choice differ")),
            "{command}: {err:?}"
        );
    }
}

/// Footprints carrying project-embedded packaged assets (such as KiCad-imported reference images)
/// can be previewed, applied, and roundtripped while their payloads exist in the project;
/// standalone `export_native()` still refuses packaged assets and missing payloads are rejected.
#[test]
fn packaged_reference_image_footprint_previews_and_applies_while_standalone_export_refuses() {
    use crate::{
        board::footprint_assets::{Asset, MediaType, ReferenceImage, Storage},
        persistence::assets,
        schematic::Point,
    };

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
    session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":id,"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();

    // Attach a valid packaged reference-image asset to the pinned footprint and store its payload.
    let ordinal = part_instance_key(&id).unwrap();
    let (path, sha256) = {
        let project = Arc::make_mut(session.project.as_mut().unwrap());
        let (path, sha256) = assets::store(Arc::make_mut(&mut project.asset_payloads), b"\x89PNG\r\n\x1a\npackaged-image".to_vec()).unwrap();
        let key = project.package_assignments()[&ordinal].key();
        let mut with_asset = (**project.board.definitions.get(&key).unwrap()).clone();
        with_asset.format = crate::board::definition::CURRENT_FORMAT.into();
        with_asset.assets.push(Asset {
            id: "image-1".into(),
            sha256: sha256.clone(),
            media_type: MediaType::Png,
            storage: Storage::Packaged,
            path: path.clone(),
        });
        with_asset.reference_images.push(ReferenceImage {
            asset: "image-1".into(),
            source_layer: Some("F.Fab".into()),
            center: Point { x_nm: 0, y_nm: 0 },
            width_nm: 2_000_000,
            height_nm: 1_000_000,
            rotation_mdeg: Some(0),
            opacity_ppm: None,
            visible: None,
        });
        with_asset.validate().unwrap();
        Arc::make_mut(&mut project.board).definitions.insert(key, Arc::new(with_asset));
        (path, sha256)
    };

    let before = session.snapshot().unwrap();
    let before_bytes = encode_documents(before.clone()).unwrap();
    let before_rev = session.revision();
    let draft = forked_widened_footprint(&session, &id, 200_000);
    assert!(draft.export_native().is_err(), "standalone export_native must still reject packaged assets");

    let draft_json = serde_json::to_value(&draft).unwrap();
    let preview = session.execute(PREVIEW_LOCAL_FOOTPRINT, &json!({"part_instance":id,"item":draft_json,"expected_revision":before_rev})).unwrap();
    assert_eq!(preview["applied"], false);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));

    let applied = session.execute(APPLY_LOCAL_FOOTPRINT, &json!({"part_instance":id,"item":draft_json,"expected_revision":before_rev})).unwrap();
    assert_eq!(applied["applied"], true);
    let after = session.snapshot().unwrap();
    let local_def = after.board.definition_for(after.board.footprint_for_part_instance(ordinal).unwrap()).unwrap();
    assert_eq!(local_def.assets.len(), 1);
    assert_eq!(local_def.assets[0].storage, Storage::Packaged);
    assert_eq!(local_def.assets[0].path, path);
    assert_eq!(local_def.assets[0].sha256, sha256);
    assert_eq!(local_def.reference_images.len(), 1);

    let saved = encode_documents(after).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);

    // A packaged asset referencing a payload absent from the project must be refused on preview and apply.
    let mut missing = draft;
    let unknown_digest = "f".repeat(64);
    missing.assets[0].sha256 = unknown_digest.clone();
    missing.assets[0].path = format!("assets/{unknown_digest}");
    let missing_json = serde_json::to_value(&missing).unwrap();
    let rev = session.revision();
    let snap = session.snapshot().unwrap();
    for command in [PREVIEW_LOCAL_FOOTPRINT, APPLY_LOCAL_FOOTPRINT] {
        let err = session.execute(command, &json!({"part_instance":id,"item":missing_json,"expected_revision":rev})).unwrap_err();
        assert!(
            matches!(&err, CommandError::InvalidParams(msg) if msg.contains("missing or mismatched packaged footprint asset")),
            "{command}: {err:?}"
        );
        assert_eq!(session.revision(), rev);
        assert!(Arc::ptr_eq(&snap, &session.snapshot().unwrap()));
    }
}

/// Place the two connectors on a configured board and return the target instance and front copper layer.
fn configured_connector_board() -> (Session, String, uuid::Uuid) {
    let (mut session, _, first, _) = two_connector_board(false);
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
    (session, first, front)
}

/// Both local commands need a complete report and neither accepts a pad filter.
#[test]
fn local_footprint_dense_contacts_offer_supported_recovery() {
    let (mut session, first, front) = configured_connector_board();
    let mut draft = forked_widened_footprint(&session, &first, 0);
    let pad = draft
        .objects
        .values_mut()
        .find_map(|primitive| match primitive {
            Primitive::Pad { pad } if pad.number == "1" => Some(pad),
            _ => None,
        })
        .unwrap();
    let center = pad.center;
    pad.center.y_nm += 3_000_000;
    Arc::make_mut(&mut Arc::make_mut(session.project.as_mut().unwrap()).board).tracks = (1..=5121_u32)
        .map(|i| crate::board::track::Track {
            id: uuid::Uuid::from_u128(u128::from(i)),
            locked: false,
            layer: front,
            width_nm: 100_000,
            start: center,
            end: crate::schematic::Point { x_nm: center.x_nm + i64::from(i), ..center },
        })
        .collect();
    let before = session.snapshot().unwrap();
    let params = json!({"part_instance":first,"item":draft,"expected_revision":session.revision()});
    for command in [PREVIEW_LOCAL_FOOTPRINT, APPLY_LOCAL_FOOTPRINT] {
        let err = session.execute(command, &params).unwrap_err();
        assert!(
            matches!(&err, CommandError::CapExceeded(msg) if msg.contains("10240") && msg.contains("reroute") && !msg.contains("pad parameter")),
            "{err}"
        );
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
}

/// With another instance retaining the original footprint, the new pin costs exactly one document.
#[test]
fn local_footprint_respects_saved_document_limit() {
    use crate::persistence::{MAX_DOCUMENTS, assets};
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for x in [0, 20_000_000] {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let id = session.project().unwrap().components().last().unwrap().id();
        session.apply(ASSIGN_FOOTPRINT, &json!({"component":id,"library":"basic-components","definition":"resistor-0603","definition_revision":4,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()})).unwrap();
        session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":id,"x_nm":x,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let id = session.project().unwrap().components().next().unwrap().id();
    let draft = forked_widened_footprint(&session, &id, 250_000);
    let params = json!({"part_instance":id,"item":draft,"expected_revision":session.revision()});
    let count = encode_documents(session.snapshot().unwrap()).unwrap().len();
    let payloads = Arc::make_mut(&mut Arc::make_mut(session.project.as_mut().unwrap()).asset_payloads);
    for i in count..MAX_DOCUMENTS {
        assets::store(payloads, i.to_le_bytes().to_vec()).unwrap();
    }
    let before = session.snapshot().unwrap();
    assert_eq!(encode_documents(before.clone()).unwrap().len(), MAX_DOCUMENTS);
    for command in [PREVIEW_LOCAL_FOOTPRINT, APPLY_LOCAL_FOOTPRINT] {
        let err = session.execute(command, &params).unwrap_err();
        assert!(err.to_string().contains("document count"), "{err}");
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
    Arc::make_mut(&mut Arc::make_mut(session.project.as_mut().unwrap()).asset_payloads).pop_first();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap().len(), MAX_DOCUMENTS - 1);
    session.execute(PREVIEW_LOCAL_FOOTPRINT, &params).unwrap();
    session.execute(APPLY_LOCAL_FOOTPRINT, &params).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap().len(), MAX_DOCUMENTS);
}

/// An unrelated circular track stays in place across preview, the one-step footprint edit and Undo.
#[test]
fn preview_and_apply_preserve_an_unrelated_arc() {
    use crate::{
        board::arc::{ArcTrack, Direction, SET_ARCS},
        schematic::Point,
    };

    let (mut session, first, front) = configured_connector_board();
    let board_id = session.project().unwrap().board_target().unwrap().board;
    let arc = ArcTrack {
        id: uuid::Uuid::from_u128(0xa11c),
        layer: front,
        width_nm: 250_000,
        center: Point { x_nm: 0, y_nm: 20_000_000 },
        start: Point { x_nm: 5_000_000, y_nm: 20_000_000 },
        end: Point { x_nm: 0, y_nm: 25_000_000 },
        direction: Direction::Clockwise,
    };
    session.apply(SET_ARCS, &json!({"board":board_id,"expected_revision":session.revision(),"arcs":[arc]})).unwrap();

    let before = session.snapshot().unwrap();
    assert_eq!(before.board.arcs, [arc]);
    let (rev, steps) = (session.revision(), session.undo.len());
    let draft = forked_widened_footprint(&session, &first, 250_000);
    let params = json!({"part_instance":first,"item":draft,"expected_revision":rev});
    let preview = session.execute(PREVIEW_LOCAL_FOOTPRINT, &params).unwrap();
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["delta"]["pads"][0]["number"], "1");
    assert_eq!(preview["delta"]["pads"][0]["loose_ends"], json!([]));
    assert_eq!((session.revision(), session.undo.len()), (rev, steps));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));

    let applied = session.execute(APPLY_LOCAL_FOOTPRINT, &params).unwrap();
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["delta"], preview["delta"]);
    assert_eq!((session.revision(), session.undo.len()), (rev + 1, steps + 1));
    let after = session.snapshot().unwrap();
    assert_eq!(after.board.arcs, before.board.arcs);
    let placement = after.board.footprint_for_part_instance(part_instance_key(&first).unwrap()).unwrap();
    let definition = after.board.definition_for(placement).unwrap();
    assert_eq!(definition.id, applied["local_footprint"]["id"]);
    assert_eq!(definition.pads.iter().find(|pad| pad.number == "1").unwrap().width_nm, 1_250_000);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(session.project().unwrap().board == before.board);
}

/// Candidate preparation still refuses changing a footprint beside stored teardrops. Preview
/// must report the same refusal as Apply without publishing the candidate or changing history.
#[test]
fn preview_and_apply_both_refuse_footprint_change_beside_unchanged_teardrop() {
    use crate::{
        board::{
            setup::LayerPurpose,
            teardrop::{EDIT_TEARDROPS, Length, Parameters, Record, UNSUPPORTED},
        },
        schematic::Point,
    };

    let (mut session, first, front) = configured_connector_board();
    let view = session.project().unwrap().boards().next().unwrap();
    let board = view.target.board;
    let outline = view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let corners = [(-5_000_000, -5_000_000), (25_000_000, -5_000_000), (25_000_000, 45_000_000), (-5_000_000, 45_000_000)]
        .map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    session
        .apply(crate::ADD_DRAWING, &json!({"board":board,"layer":outline,"points":corners,"closed":true,"expected_revision":session.revision()}))
        .unwrap();
    let at = Point { x_nm: 0, y_nm: 20_000_000 };
    let end = Point { x_nm: 600_000, ..at };
    session
        .apply(
            crate::ADD_VIA,
            &json!({"board":board,"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()}),
        )
        .unwrap();
    session.apply(crate::ADD_TRACKS, &json!({"layer":front,"width_nm":100_000,"points":[at,end],"expected_revision":session.revision()})).unwrap();
    let view = session.project().unwrap().boards().next().unwrap();
    let record = Record {
        id: uuid::Uuid::from_u128(0x7ea1),
        via: view.vias()[0].id,
        track: view.tracks()[0].id,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    session.apply(EDIT_TEARDROPS, &json!({"board":board,"expected_revision":session.revision(),"edits":{"add":[record],"remove":[]}})).unwrap();
    let before = session.snapshot().unwrap();
    assert_eq!(before.board.teardrops, [record]);
    let (rev, steps) = (session.revision(), session.undo.len());
    let draft = forked_widened_footprint(&session, &first, 250_000);
    let params = json!({"part_instance":first,"item":draft,"expected_revision":rev});
    for command in [PREVIEW_LOCAL_FOOTPRINT, APPLY_LOCAL_FOOTPRINT] {
        let err = session.execute(command, &params).unwrap_err();
        assert!(matches!(&err, CommandError::Unavailable(msg) if msg == UNSUPPORTED), "{command}: {err:?}");
        assert_eq!((session.revision(), session.undo.len()), (rev, steps));
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
}
