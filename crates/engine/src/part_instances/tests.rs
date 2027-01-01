//! Original native fixtures exercise the full selection/placement boundary, independent of vendors.
use super::*;
use crate::{
    Session,
    library::sources,
    part_instances::{PLACE_PART, SET_PART},
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
};
use serde_json::json;

mod alternates;
mod bom_parts;
mod capacity;
mod fields;
mod library_fields;
mod metadata;
mod model_storage;
mod models;
mod retained;
mod supply_range;
mod supply_snapshot;
mod table;
mod tolerance;
mod units;
mod voltage_rating;

/// Inventory mirrors native Save's complete pinned closure and remains authoritative offline.
#[test]
fn project_inventory_matches_native_dependency_closure_and_deduplicates_uses() {
    use crate::library::sources::inventory::Inventory;
    for board in [false, true] {
        let mut session = fixture(board);
        for x in [0, 5_000_000] {
            let mut params = placement(&session, true);
            params["x_nm"] = json!(x);
            apply(&mut session, PLACE_PART, params);
        }
        let before = session.snapshot().unwrap();
        let inspect = session.inspect();
        let inventory = Inventory::from_project(&before).unwrap();
        assert_eq!(inventory.entries().count(), 5);
        assert!(inventory.entries().all(|entry| entry.used_by.len() == 2));
        assert!(inventory.entries().all(|entry| inventory.status(&entry.item, session.libraries()) == "Matches source"));
        let documents = encode_documents(before.clone()).unwrap();
        let paths: std::collections::BTreeSet<_> = inventory
            .entries()
            .map(|entry| {
                let key = &entry.item.key;
                let kind = match key.kind {
                    sources::Kind::Symbol => "symbols",
                    sources::Kind::Footprint => "footprints",
                    sources::Kind::Part => "parts",
                    sources::Kind::Category => "categories",
                    sources::Kind::ManufacturerPart => "manufacturer-parts",
                    sources::Kind::Model => "models",
                };
                format!("library/{kind}/{}/{}.r{}.json", key.library, key.id, key.revision)
            })
            .collect();
        assert_eq!(paths, documents.keys().filter(|path| path.starts_with("library/")).cloned().collect());
        session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
        assert!(inventory.entries().all(|entry| inventory.status(&entry.item, session.libraries()) == "Source unavailable"));
        let reopened = Inventory::from_project(&decode_documents(&documents).unwrap()).unwrap();
        assert_eq!(
            reopened.entries().map(|entry| entry.item.inspect()).collect::<Vec<_>>(),
            inventory.entries().map(|entry| entry.item.inspect()).collect::<Vec<_>>()
        );
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(inspect["project"], session.inspect()["project"]);
    }
}

/// Transport the same original native source data that folder and browser bundle loading use.
fn documents() -> sources::Documents {
    [
        ("library.json", include_str!("../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text.into()))
    .collect()
}
/// All project edits use the ordinary revision-checked shared commands.
fn apply(session: &mut Session, command: &str, mut params: Json) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}
/// A complete native part may be placed without a physical board or with one already registered.
pub(crate) fn fixture(board: bool) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":board})).unwrap();
    let mut documents = documents();
    let mut part: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    part["fixed_parameters"] = json!({"pcbcraft:resistance":{"type":"quantity","value":"0.1","unit":"Ohm"}});
    documents.insert("parts/resistor.json".into(), part.to_string());
    let source = session.execute(sources::LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    let loaded = source.as_array().unwrap().iter().find(|source| source["source"] == "native-parts").unwrap();
    assert_eq!(loaded["problems"], json!([]));
    session
}
/// Freeze a source-backed placement selection using the same digest exposed by library inspection.
pub(crate) fn placement(session: &Session, manufacturer: bool) -> Json {
    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let resolved = session.libraries.resolve_part(&reference).unwrap();
    let mut params = json!({"library":"parts-demo","definition":"resistor","definition_revision":1,"definition_digest":sources::part_digest(resolved),"x_nm":0,"y_nm":0,"connect_pins":false});
    if manufacturer {
        let record = session.libraries.manufacturers_for(&reference).pop().unwrap();
        params["manufacturer"] = json!(record.reference());
        params["manufacturer_digest"] = json!(sources::manufacturer_digest(&record));
    }
    params
}

/// Central part, category, package and MPN records pin together and reopen with no sources loaded.
#[test]
fn native_part_selection_is_atomic_offline_and_shared_by_its_package() {
    for board in [false, true] {
        let mut session = fixture(board);
        let before = session.snapshot().unwrap();
        let params = placement(&session, true);
        apply(&mut session, PLACE_PART, params);
        let project = session.snapshot().unwrap();
        let instance = project.components().next().unwrap();
        assert_eq!(instance.value(), "0.1 Ohm");
        let selected = instance.part.as_ref().unwrap();
        assert_eq!(selected.package.as_deref(), Some("0603"));
        assert_eq!(selected.manufacturer.as_ref().unwrap().mpn, "TEST-R100M-0603");
        assert_eq!(project.footprint_assignments().len(), 1);
        let docs = encode_documents(project.clone()).unwrap();
        let header: Json = serde_json::from_slice(&docs[crate::persistence::ENTRY_POINT]).unwrap();
        assert_eq!(header["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
        // Isolate the older vocabulary: remove occurrence records through the historical codec
        // before forging the format header, so only native part selections cause this rejection.
        let reserved_format =
            crate::persistence::historical_documents(crate::persistence::diagnostic_snapshot(project.clone()), "pcbcraft-project/14");
        let error = decode_documents(&reserved_format).unwrap_err();
        assert!(error.contains("pinned part selections are not allowed in pcbcraft-project/14"), "unexpected rejection: {error}");
        assert!(docs.keys().any(|path| path.starts_with("library/parts/")));
        assert!(docs.keys().any(|path| path.starts_with("library/categories/")));
        assert!(docs.keys().any(|path| path.starts_with("library/manufacturer-parts/")));
        let reopened = decode_documents(&docs).unwrap();
        assert_eq!(encode_documents(reopened).unwrap(), docs);
        assert_eq!(encode_documents(decode_packed(&encode_packed(project.clone()).unwrap()).unwrap().project).unwrap(), docs);
        session.apply("edit.undo", &serde_json::Value::Null).unwrap();
        assert!(session.project().unwrap().components().next().is_none());
        assert!(before.components().next().is_none());
        session.apply("edit.redo", &serde_json::Value::Null).unwrap();
        session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
        if board {
            let component = session.project().unwrap().components().next().unwrap().id();
            apply(&mut session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
            assert_eq!(session.project().unwrap().board.footprints().len(), 1);
            let docs = encode_documents(session.snapshot().unwrap()).unwrap();
            assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
        }
    }
}

/// A blocked package change must retain the absence of live intent across partial Apply and save/reopen.
#[test]
fn selective_board_update_does_not_restore_cleared_part_package() {
    use crate::board::update::{APPLY_UPDATE, PREVIEW_UPDATE};

    let mut session = fixture(true);
    let params = placement(&session, false);
    apply(&mut session, PLACE_PART, params);
    let old = session.project().unwrap().components().next().unwrap().id();
    let old_id: u64 = old.strip_prefix("component-").unwrap().parse().unwrap();
    let preview = |session: &mut Session| {
        session.execute(PREVIEW_UPDATE, &json!({"expected_revision":session.revision()})).unwrap()["board_update_preview"].clone()
    };
    let first = preview(&mut session);
    apply(&mut session, APPLY_UPDATE, json!({"plan_token":first["plan_token"]}));
    let project = session.project().unwrap();
    assert!(project.board.footprints().is_empty());
    assert_eq!(project.footprint_assignments()[0]["pending_update"], false);

    apply(&mut session, SET_PART, json!({"component":old,"package":null}));
    assert!(session.project().unwrap().footprint_assignments().is_empty());
    let mut params = placement(&session, false);
    params["x_nm"] = json!(10_000_000);
    apply(&mut session, PLACE_PART, params);
    let independent = session.project().unwrap().components().last().unwrap().id();
    let partial = preview(&mut session);
    let blocker = json!([{"kind":"missing_package","component":old_id}]);
    assert_eq!(partial["changes"]["blockers"], blocker);
    apply(&mut session, APPLY_UPDATE, json!({"plan_token":partial["plan_token"],"exclude_changes":[]}));

    let project = session.snapshot().unwrap();
    let assignments = project.footprint_assignments();
    assert_eq!(assignments.len(), 1);
    assert_eq!(assignments[0]["component"], independent);
    assert_eq!(assignments[0]["pending_update"], false);
    assert!(project.board.baseline.as_ref().unwrap().components[&old_id].package.is_some());
    assert_eq!(preview(&mut session)["changes"]["blockers"], blocker);

    let docs = encode_documents(project).unwrap();
    let reopened = decode_documents(&docs).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), docs);
    assert_eq!(reopened.footprint_assignments(), assignments);
    session.open_snapshot(reopened);
    let pending = preview(&mut session);
    assert_eq!(pending["changes"]["blockers"], blocker);
    assert_eq!(pending["changes"]["components"], json!([{"kind":"package","component":old_id}]));
}

/// A resolved part carries both packages even when only one is assigned.
fn two_package_session() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut docs = documents();
    let mut alternate: Json = serde_json::from_str(&docs["footprints/resistor-0603.json"]).unwrap();
    alternate["id"] = json!("resistor-alt");
    docs.insert("footprints/resistor-alt.json".into(), alternate.to_string());
    let mut part: Json = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["packages"]["alternate"] = part["packages"]["0603"].clone();
    part["packages"]["alternate"]["footprint"]["id"] = json!("resistor-alt");
    part["packages"]["alternate"]["mapping"] = json!({"1":["2"],"2":["1"]});
    docs.insert("parts/resistor.json".into(), part.to_string());
    s.execute(sources::LOAD, &json!({"source":"native-parts","documents":docs})).unwrap();
    s
}

/// Only the unused package embeds the board's accepted pin in the selected save.
#[test]
fn design_compares_unassigned_package_dependencies_after_reopen() {
    use crate::board::{diff::design, update};
    let mut s = two_package_session();
    let mut params = placement(&s, false);
    params["package"] = json!("0603");
    apply(&mut s, PLACE_PART, params);
    let mut docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let id = s.project().unwrap().components().next().unwrap().id();
    apply(&mut s, SET_PART, json!({"component":id,"package":"alternate"}));
    apply(&mut s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":id,"x_nm":0,"y_nm":0}));
    apply(&mut s, update::INITIALIZE_BASELINE, json!({}));
    let board = s.snapshot().unwrap();
    let compare = |docs: &crate::persistence::Documents| {
        let saved = decode_documents(docs).unwrap();
        assert!(saved.board.definitions.keys().all(|key| key.1 != "resistor-alt"));
        design::compare(&board, &saved, board.board_target().unwrap()).unwrap().library
    };
    assert_eq!(compare(&docs).total, 0);
    let path = "library/footprints/parts-demo/resistor-alt.r1.json";
    let mut fp: Json = serde_json::from_slice(&docs[path]).unwrap();
    fp["name"] = json!("Revised alternate");
    docs.insert(path.into(), serde_json::to_vec(&fp).unwrap());
    assert!(matches!(compare(&docs).rows[0].exact_pin, design::ExactPin::DifferentContent));
    docs.remove(path);
    fp["revision"] = json!(2);
    docs.insert("library/footprints/parts-demo/resistor-alt.r2.json".into(), serde_json::to_vec(&fp).unwrap());
    let part = docs.get_mut("library/parts/parts-demo/resistor.r1.json").unwrap();
    let mut record: Json = serde_json::from_slice(part).unwrap();
    record["packages"]["alternate"]["footprint"]["revision"] = json!(2);
    *part = serde_json::to_vec(&record).unwrap();
    let newer = compare(&docs);
    assert!(matches!(newer.rows[0].exact_pin, design::ExactPin::Missing));
    assert_eq!(newer.rows[0].newest_saved_revision, Some(2));
}

/// Part placement and package edits use their real native inner assignments, not a second relation preparation.
#[test]
fn a_nest_native_part_placement_and_package_edit_prepare_only_outer() {
    use crate::board::{
        relations::{
            commands::LIST,
            probes::trace,
            tests::{Observe, add, assert_stage, origin, pick, run},
        },
        update,
    };
    use std::sync::Arc;
    let mut s = two_package_session();
    let mut params = placement(&s, false);
    params["package"] = json!("0603");
    apply(&mut s, PLACE_PART, params.clone());
    let id = s.project().unwrap().components().next().unwrap().id();
    apply(&mut s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":id,"x_nm":3_000_000,"y_nm":0}));
    let reference = pick(&mut s, 0, "pad.center", Some("1"));
    add(&mut s, "horizontal", origin(), reference);
    params["x_nm"] = json!(10_000_000);
    let observer: Arc<Observe> = Arc::default();
    s.observe_edits(Some(observer.clone()));
    let history = s.undo.len();
    let (_, ops) = trace(|| run(&mut s, PLACE_PART, params).unwrap());
    // Part placement is a sheet command: its symbol and package steps and the sheet
    // transaction each stage raw once, and only the project change prepares the outer stage.
    assert_stage(&ops, 3, 1, 1);
    assert_eq!(s.undo.len(), history + 1);
    run(&mut s, update::INITIALIZE_BASELINE, json!({})).unwrap();
    observer.0.lock().unwrap().clear();
    let pose = s.project().unwrap().board.footprints().to_vec();
    let history = s.undo.len();
    let (_, ops) = trace(|| run(&mut s, SET_PART, json!({"component":id,"package":"alternate"})).unwrap());
    assert_stage(&ops, 1, 1, 1);
    assert_eq!(s.undo.len(), history + 1);
    assert_eq!(observer.0.lock().unwrap()[0].command, SET_PART);
    assert_eq!(observer.0.lock().unwrap().len(), 1);
    assert_eq!(s.project().unwrap().board.footprints(), pose);
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "reference");
    let (r, ops) = trace(|| run(&mut s, update::PREVIEW_UPDATE, json!({})).unwrap()["board_update_preview"].clone());
    assert_stage(&ops, 0, 1, 0);
    let loss = &r["relation_detail"]["losses"][0]["id"];
    assert!(loss.is_string());
    let (_, ops) =
        trace(|| run(&mut s, update::APPLY_UPDATE, json!({"plan_token":r["plan_token"],"accept_loss":[loss],"confirm_remaps":[]})).unwrap());
    assert_stage(&ops, 0, 0, 1);
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "lost");
}

/// A complete map for another footprint on a placed native part is refused with the reason, the
/// part's selected package, instead of a mapping error (#840). The project stays unchanged.
#[test]
fn placed_native_part_package_change_names_its_selected_package() {
    let mut session = fixture(true);
    let params = placement(&session, true);
    apply(&mut session, PLACE_PART, params);
    let component = session.project().unwrap().components().next().unwrap().id();
    apply(&mut session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
    apply(&mut session, crate::INITIALIZE_UPDATE_BASELINE, json!({}));
    let before = session.snapshot().unwrap();
    let change = json!({"component":component, "library":"basic-components", "definition":"resistor-0402",
        "definition_revision":4, "mapping":{"1":"1","2":"2"}, "expected_revision":session.revision()});
    let error = session.apply(crate::ASSIGN_FOOTPRINT, &change).unwrap_err().to_string();
    assert!(error.contains("selected package `0603`"), "{error}");
    assert!(error.contains("part.set_selection"), "{error}");
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// Requirement edits retain the chosen MPN and expose incompatibility; choosing an unsuitable MPN is refused.
#[test]
fn manufacturer_specifications_are_distinct_from_instance_requirements() {
    let mut session = fixture(true);
    let params = placement(&session, true);
    apply(&mut session, PLACE_PART, params);
    let part = session.project().unwrap().components().next().unwrap().id();
    apply(
        &mut session,
        SET_PART,
        json!({"component":part,"requirements":{"pcbcraft:tolerance":{"operator":"at_most","value":{"type":"quantity","value":"0.005","unit":"1"}}}}),
    );
    let selected = session.project().unwrap().components().next().unwrap().part.as_ref().unwrap();
    assert!(selected.manufacturer.is_some());
    assert_eq!(selected.compatibility()["status"], "does_not_meet_requirements");
    let before = session.snapshot().unwrap();
    let mut params = placement(&session, true);
    params["requirements"] = json!({"pcbcraft:tolerance":{"operator":"at_most","value":{"type":"quantity","value":"0.005","unit":"1"}}});
    params["expected_revision"] = json!(session.revision());
    assert!(session.apply(PLACE_PART, &params).is_err());
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// One Gerber side includes compatible orderable data, omits incompatible and unselected data,
/// and preserves known footprint/package facts across attribute dictionary resets.
#[test]
fn gerber_x3_only_writes_orderable_metadata_for_compatible_parts() {
    let mut session = fixture(true);
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let mut ids = Vec::new();
    for (index, selected) in [true, true, false].into_iter().enumerate() {
        let x = index as i64 * 10_000_000;
        let mut params = placement(&session, selected);
        params["x_nm"] = json!(x);
        params["package"] = json!("0603");
        apply(&mut session, PLACE_PART, params);
        let part = session.project().unwrap().components().last().unwrap().id();
        apply(&mut session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":part,"x_nm":x,"y_nm":0}));
        ids.push(part);
    }
    apply(
        &mut session,
        SET_PART,
        json!({"component":ids[1],"requirements":{"pcbcraft:tolerance":{"operator":"at_most","value":{"type":"quantity","value":"0.005","unit":"1"}}}}),
    );
    let project = session.project().unwrap();
    let statuses =
        project.components().map(|part| part.part.as_ref().unwrap().compatibility()["status"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(statuses, ["meets_requirements", "does_not_meet_requirements", "unselected"]);
    let files = project.board_view(project.board_target().unwrap()).unwrap().gerber_part_layers().unwrap().files;
    let [top] = files.as_slice() else { panic!("Expected only a top layer") };
    let body = top.contents.split_once("\nD10*\n").unwrap().1;
    // Main flashes carry .C and end with D03. Pins instead carry .P, and outlines end with D01.
    let objects: Vec<_> = body
        .split("%TD*%\n")
        .filter_map(|object| {
            let start = object.find("%TO.C,")?;
            object.ends_with("D03*\n").then_some(&object[start..])
        })
        .collect();
    assert_eq!(objects.len(), 3);
    assert!(objects[0].contains("%TO.CMfr,Illustrative Manufacturer*%\n%TO.CMPN,TEST-R100M-0603*%"));
    for object in &objects[1..] {
        assert!(!object.contains("%TO.CMfr,"));
        assert!(!object.contains("%TO.CMPN,"));
    }
    for (index, object) in objects.iter().enumerate() {
        assert!(object.starts_with(&format!("%TO.C,R{}*%\n", index + 1)));
        assert!(object.contains("%TO.CFtp,Resistor 0603 (1608 metric)*%\n%TO.CPgN,0603*%"));
        assert!(object.ends_with("D03*\n"));
    }
}

/// Canonical equivalent unit edits preserve part identity and fixed requirements; conflicting edits are atomic.
#[test]
fn primary_value_uses_canonical_units_and_fixed_part_values() {
    let mut session = fixture(true);
    let params = placement(&session, false);
    apply(&mut session, PLACE_PART, params);
    let symbol = session.project().unwrap().symbols()[0].id();
    let revision = session.revision();
    let shown = {
        let component = session.project().unwrap().components().next().unwrap();
        assert_eq!(component.value(), "0.1 Ohm");
        component.display_value().into_owned()
    };
    assert_eq!(shown, "100 mΩ");
    // Submitting the shown text unchanged must not round, re-store or dirty the canonical value.
    apply(&mut session, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1","value":shown}));
    assert_eq!(session.revision(), revision);
    assert_eq!(session.project().unwrap().components().next().unwrap().value(), "0.1 Ohm");
    let before = session.snapshot().unwrap();
    assert!(
        session
            .apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"reference":"R1","value":"1 Ohm","expected_revision":session.revision()}))
            .is_err()
    );
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// A shown value survives undo/redo and folder/archive reopen unchanged; an unset value is not zero.
#[test]
fn displayed_primary_value_survives_history_and_reopen() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    session.execute(sources::LOAD, &json!({"source":"native-parts","documents":documents()})).unwrap();
    let params = placement(&session, false);
    apply(&mut session, PLACE_PART, params);
    let shown = |session: &Session| session.project().unwrap().components().next().unwrap().display_value().into_owned();
    let unset = shown(&session);
    assert!(session.project().unwrap().components().next().unwrap().part.as_ref().unwrap().display_primary_value().is_none());
    assert_ne!(unset, "0 Ω");
    let symbol = session.project().unwrap().symbols()[0].id();
    apply(&mut session, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1","value":"4.7k"}));
    assert_eq!(shown(&session), "4.7 kΩ");
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    let params = json!({"symbol":symbol,"reference":"R1","value":shown(&session)});
    apply(&mut session, crate::SET_SYMBOL_FIELDS, params);
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    let archive = decode_packed(&encode_packed(session.snapshot().unwrap()).unwrap()).unwrap().project;
    for project in [decode_documents(&saved).unwrap(), archive] {
        let component = project.components().next().unwrap();
        assert_eq!((component.value(), &*component.display_value()), ("4700 Ohm", "4.7 kΩ"));
        assert_eq!(encode_documents(project).unwrap(), saved);
    }
    session.apply("edit.undo", &Json::Null).unwrap();
    assert_eq!(shown(&session), unset);
    session.apply("edit.redo", &Json::Null).unwrap();
    assert_eq!(shown(&session), "4.7 kΩ");
}

/// Inspection reports the SI value drawn on the schematic symbol, the component and its board
/// footprint next to the stored canonical value, so MCP clients can check the shown text (#844).
#[test]
fn inspection_reports_displayed_primary_value_beside_stored_value() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.execute(sources::LOAD, &json!({"source":"native-parts","documents":documents()})).unwrap();
    let params = placement(&session, false);
    apply(&mut session, PLACE_PART, params);
    let (symbol, component) = {
        let project = session.project().unwrap();
        (project.symbols()[0].id(), project.components().next().unwrap().id())
    };
    apply(&mut session, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1","value":"4.7k"}));
    apply(&mut session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
    let project = session.project().unwrap();
    let inspected = project.inspect_schematic();
    assert_eq!((&inspected["symbols"][0]["value"], &inspected["symbols"][0]["display_value"]), (&json!("4700 Ohm"), &json!("4.7 kΩ")));
    let part = project.components().next().unwrap().inspect();
    assert_eq!((&part["value"], &part["display_value"]), (&json!("4700 Ohm"), &json!("4.7 kΩ")));
    assert_eq!(project.board.footprints()[0].inspect_with_catalog(project, None)["display_value"], "4.7 kΩ");
}

/// Every mapped land participates in accepted copper connectivity, including a terminal with no wire.
#[test]
fn multipad_and_nc_packages_are_versioned_and_preserved_offline() {
    let mut documents = documents();
    let mut footprint: Json = serde_json::from_str(&documents["footprints/resistor-0603.json"]).unwrap();
    for (number, x) in [("3", -2_000_000), ("4", 2_000_000)] {
        let mut pad = footprint["pads"][0].clone();
        pad["number"] = json!(number);
        pad["center"] = json!({"x_nm":x,"y_nm":3_000_000});
        footprint["pads"].as_array_mut().unwrap().push(pad);
    }
    documents.insert("footprints/resistor-0603.json".into(), footprint.to_string());
    let mut part: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    part["packages"]["0603"]["mapping"] = json!({"1":["1","3"],"2":["2"]});
    part["packages"]["0603"]["unconnected_pads"] = json!(["4"]);
    documents.insert("parts/resistor.json".into(), part.to_string());
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.execute(sources::LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    let params = placement(&session, false);
    apply(&mut session, PLACE_PART, params);
    let component = session.project().unwrap().components().next().unwrap().id();
    apply(&mut session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
    apply(&mut session, crate::board::update::INITIALIZE_BASELINE, json!({}));
    let project = session.snapshot().unwrap();
    let baseline = project.board.baseline.as_ref().unwrap();
    let definition = project.footprint_catalog().into_iter().find(|d| d.library == "parts-demo" && d.id == "resistor-0603").unwrap();
    assert_eq!(project.default_footprint_mapping(&component, &definition).unwrap(), project.board.footprints()[0].mapping.clone().unwrap());
    assert_eq!(baseline.format, "pcbcraft-board-baseline/5");
    assert_eq!(baseline.nets[0].origin, Some(crate::board::update::NetOrigin::PadOnly));
    let ratsnest = project.board_view(project.board_target().unwrap()).unwrap().ratsnest().unwrap();
    assert_eq!(ratsnest.net_count, 1);
    assert_eq!(ratsnest.lines.len(), 1, "both lands on a singleton logical terminal still need copper");
    let pads = [&ratsnest.lines[0].from, &ratsnest.lines[0].to]
        .into_iter()
        .map(|endpoint| endpoint.pad.inspect()["pad"].as_str().unwrap().to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(pads, std::collections::BTreeSet::from(["1".to_owned(), "3".to_owned()]));
    assert!(ratsnest.missing.is_empty());
    let inspection = project.board.footprints()[0].inspect_with_catalog(&project, None);
    assert_eq!(inspection["pins"].as_array().unwrap().len(), 4);
    let nc = inspection["pins"].as_array().unwrap().iter().find(|pad| pad["unconnected"] == true).unwrap();
    assert!(nc["terminal"].is_null());
    let selection = crate::board::clipboard::BoardSelection {
        footprints: std::collections::BTreeSet::from([format!("footprint-{}", project.board.footprints()[0].id)]),
        ..Default::default()
    };
    let fragment = crate::board::clipboard::BoardFragment::capture(&project, &selection, false).unwrap();
    let text = fragment.to_text().unwrap();
    assert_eq!(crate::board::clipboard::BoardFragment::from_text(&text).unwrap().to_text().unwrap(), text);
    let docs = encode_documents(project.clone()).unwrap();
    let board_path = docs.iter().find(|(_, bytes)| String::from_utf8_lossy(bytes).contains(crate::persistence::CURRENT_BOARD_FORMAT)).unwrap().0;
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
    let mut old = docs.clone();
    let text = String::from_utf8(old[board_path].clone()).unwrap().replace(crate::persistence::CURRENT_BOARD_FORMAT, "pcbcraft-board/16");
    old.insert(board_path.clone(), text.into_bytes());
    assert!(decode_documents(&old).is_err());
    let mut old_baseline = baseline.as_ref().clone();
    old_baseline.format = "pcbcraft-board-baseline/1".into();
    assert!(old_baseline.validate().is_err());
    apply(&mut session, crate::SET_SYMBOL_FIELDS, json!({"symbol":project.symbols()[0].id(),"reference":"R1","value":"1k"}));
    let current = session.project().unwrap();
    let proposed =
        crate::board::update::Baseline::proposed(current, &crate::board::update::Baseline::current_choices(current), baseline.source.clone())
            .unwrap();
    assert_eq!(proposed.format, "pcbcraft-board-baseline/5");
    assert!(crate::board::update::preview(baseline, &proposed).unwrap().is_noop());
    proposed.validate_assets(current).unwrap();
    session.apply("edit.undo", &Json::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), docs);
    apply(&mut session, crate::SET_SYMBOL_FIELDS, json!({"symbol":project.symbols()[0].id(),"reference":"R2","value":"R"}));
    session.apply("edit.undo", &Json::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), docs);
}

/// A dependency refresh invalidates a draft, while missing pinned files reject opening atomically.
#[test]
fn dependency_digests_and_pinned_closure_are_enforced() {
    let mut session = fixture(false);
    let stale = placement(&session, false);
    let mut source_documents = documents();
    let mut category: Json = serde_json::from_str(&source_documents["categories/resistor.json"]).unwrap();
    category["name"] = json!("Changed resistor category");
    source_documents.insert("categories/resistor.json".into(), category.to_string());
    session.execute(sources::LOAD, &json!({"source":"native-parts","documents":source_documents})).unwrap();
    let before = session.snapshot().unwrap();
    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    let mut source_documents = documents();
    let mut category: Json = serde_json::from_str(&source_documents["categories/resistor.json"]).unwrap();
    category["name"] = json!("Changed resistor category");
    source_documents.insert("categories/resistor.json".into(), category.to_string());
    session.execute(sources::LOAD, &json!({"source":"native-parts","documents":source_documents})).unwrap();
    let mut stale = stale;
    stale["expected_revision"] = json!(session.revision());
    assert!(session.apply(PLACE_PART, &stale).is_err());
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    let params = placement(&session, true);
    apply(&mut session, PLACE_PART, params);
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    for path in docs.keys().filter(|path| path.starts_with("library/")) {
        let mut missing = docs.clone();
        missing.remove(path);
        assert!(decode_documents(&missing).is_err(), "missing {path}");
    }
}

/// Copying a native part transports its complete closure and optional manufacturer selection without a source.
#[test]
fn native_part_clipboard_is_portable() {
    let mut source = fixture(false);
    let params = placement(&source, true);
    apply(&mut source, PLACE_PART, params);
    let symbol = source.project().unwrap().symbols()[0].id();
    let copied = source
        .execute(crate::clipboard::COPY, &json!({"items":{"symbols":[symbol],"wires":[],"net_labels":[]},"expected_revision":source.revision()}))
        .unwrap();
    let mut target = Session::default();
    target.apply("project.new", &json!({"create_board":false})).unwrap();
    let before = target.snapshot().unwrap();
    apply(&mut target, crate::clipboard::PASTE, json!({"text":copied["clipboard"],"x_nm":0,"y_nm":0}));
    let project = target.snapshot().unwrap();
    let part = project.components().next().unwrap().part.as_ref().unwrap();
    assert_eq!(part.manufacturer.as_ref().unwrap().mpn, "TEST-R100M-0603");
    let docs = encode_documents(project).unwrap();
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
    target.apply("edit.undo", &Json::Null).unwrap();
    assert!(target.project().unwrap().components().next().is_none());
    assert!(before.components().next().is_none());
}

/// A native destination can insert a `.pcblock` without its source catalog. Save and reopen
/// retain the existing schematic and all new pins, fields, and package choices.
#[test]
fn offline_reusable_block_survives_native_save_and_reopen() {
    use crate::{
        clipboard::blocks::{CAPTURE, INSERT},
        persistence::{MAX_DOCUMENT_BYTES, MAX_DOCUMENTS, MAX_DOCUMENTS_BYTES},
    };

    let mut source = fixture(false);
    for x in [0, 25_400_000] {
        let mut params = placement(&source, true);
        params["x_nm"] = json!(x);
        apply(&mut source, PLACE_PART, params);
    }
    let first = source.project().unwrap().symbols()[0].id();
    let second = source.project().unwrap().symbols()[1].id();
    apply(&mut source, crate::CONNECT_PINS, json!({"from":{"symbol":first,"terminal":"1"},"to":{"symbol":second,"terminal":"1"}}));
    let request = json!({"name":"Native resistor pair","expected_revision":source.revision()});
    let result = source.execute(CAPTURE, &request).unwrap();
    let text = result["block"].as_str().unwrap();
    assert!(text.len() <= crate::clipboard::MAX_BYTES);
    let original = source.snapshot().unwrap();
    let original_part = original.components().next().unwrap();
    let original_assignment = original.package_assignments().get(&original_part.ordinal).unwrap();
    drop(source);

    let mut destination = Session::default();
    destination.apply("project.new", &json!({"create_board":false})).unwrap();
    for x in [0, 25_400_000] {
        apply(&mut destination, crate::PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
    }
    let first = destination.project().unwrap().symbols()[0].id();
    let second = destination.project().unwrap().symbols()[1].id();
    apply(&mut destination, crate::CONNECT_PINS, json!({"from":{"symbol":first,"terminal":"1"},"to":{"symbol":second,"terminal":"1"}}));
    let destination_docs = encode_documents(destination.snapshot().unwrap()).unwrap();
    let mut offline = Session { libraries: Arc::new(sources::Catalog::default()), ..Session::default() };
    offline.open_snapshot(decode_documents(&destination_docs).unwrap());
    let before = offline.snapshot().unwrap();
    let highest = before.allocation_high_water();
    let old_symbols: Vec<_> = before.symbols().iter().map(|sym| (sym.id(), before.reference(sym), before.value(sym))).collect();
    let old_wires: Vec<_> = before.wires().iter().map(|wire| wire.id()).collect();
    apply(&mut offline, INSERT, json!({"text":text,"x_nm":0,"y_nm":25_400_000}));
    let saved = encode_documents(offline.snapshot().unwrap()).unwrap();
    assert!(saved.len() <= MAX_DOCUMENTS);
    assert!(saved.values().all(|document| document.len() <= MAX_DOCUMENT_BYTES));
    assert!(saved.values().map(Vec::len).sum::<usize>() <= MAX_DOCUMENTS_BYTES);
    offline.open_snapshot(decode_documents(&saved).unwrap());
    let reopened = offline.snapshot().unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    assert_eq!(reopened.symbols().iter().map(|sym| (sym.id(), reopened.reference(sym), reopened.value(sym))).collect::<Vec<_>>(), old_symbols);
    assert_eq!(reopened.wires().iter().map(|wire| wire.id()).collect::<Vec<_>>(), old_wires);
    let placed: Vec<_> = reopened.all_symbols().filter(|symbol| symbol.definition.library == "parts-demo").collect();
    assert_eq!(placed.len(), 2);
    let mut references = std::collections::BTreeSet::new();
    for symbol in &placed {
        let component = reopened.component(symbol).unwrap();
        assert!(component.ordinal > highest);
        assert!(references.insert(component.reference()));
        assert!(!old_symbols.iter().any(|(_, reference, _)| reference == component.reference()));
        assert_eq!(component.value(), original_part.value());
        assert_eq!(component.definition, original_part.definition);
        let part = component.part.as_ref().unwrap();
        assert_eq!(part.package, original_part.part.as_ref().unwrap().package);
        assert_eq!(part.manufacturer.as_ref().unwrap().mpn, "TEST-R100M-0603");
        let assignment = &reopened.package_assignments()[&component.ordinal];
        assert_eq!(assignment.key(), original_assignment.key());
        assert_eq!(assignment.mapping, original_assignment.mapping);
        assert!(reopened.assignment_definition(&assignment.key()).is_some());
    }
    let connectivity = reopened.electrical_connectivity();
    assert_eq!(connectivity.net_index_for(placed[0].terminals()[0]).unwrap(), connectivity.net_index_for(placed[1].terminals()[0]).unwrap());
}

/// Native selections preserve a legacy flat layout until first-save migration, then retain every pinned record.
#[test]
fn native_part_selection_survives_first_save_storage_migration() {
    for board in [false, true] {
        let mut session = fixture(board);
        // Project the original command-created circuit into the supported historical flat encoding.
        let mut flat = crate::Project::clone(&crate::persistence::diagnostic_snapshot(session.snapshot().unwrap()));
        flat.layout = None;
        let old = crate::persistence::historical_documents(Arc::new(flat), "pcbcraft-project/9");
        session.open_snapshot(decode_documents(&old).unwrap());
        let params = placement(&session, true);
        apply(&mut session, PLACE_PART, params);
        let before = session.snapshot().unwrap();
        let docs = crate::persistence::historical_documents(before.clone(), "pcbcraft-project/15");
        let migrated = crate::persistence::migrate_board_layout(docs.clone(), "electronics").unwrap();
        let reopened = decode_documents(&migrated).unwrap();
        assert_eq!(reopened.layout_root(), Some("electronics"));
        assert_eq!(reopened.id(), before.id());
        assert_eq!(reopened.board_target(), before.board_target());
        assert_eq!(reopened.components().next().unwrap().part, before.components().next().unwrap().part);
        assert_eq!(encode_documents(reopened.clone()).unwrap(), migrated);
        for (path, bytes) in &docs {
            if path != crate::persistence::ENTRY_POINT && path != "board.json" {
                assert_eq!(migrated.get(path), Some(bytes), "migration changed {path}");
            }
        }
        if board {
            assert_eq!(migrated[&reopened.board_document_path().unwrap()], docs["board.json"]);
        }
    }
}

/// Placing a schematic-only native part also upgrades the allocation contract of a pre-watermark project.
#[test]
fn native_part_without_package_adopts_legacy_allocation_watermark() {
    let mut session = fixture(true);
    let mut historical = crate::Project::clone(&crate::persistence::diagnostic_snapshot(session.snapshot().unwrap()));
    historical.layout = None;
    historical.numeric_id_high_water = None;
    Arc::make_mut(&mut historical.board).ownership = crate::board::identity::Ownership::Legacy;
    let documents = crate::persistence::historical_documents(Arc::new(historical), "pcbcraft-project/6");
    session = Session { libraries: session.libraries.clone(), ..Default::default() };
    session.open_snapshot(decode_documents(&documents).unwrap());
    assert!(session.project().unwrap().numeric_id_high_water.is_none());
    let mut params = placement(&session, false);
    params["package"] = Json::Null;
    apply(&mut session, PLACE_PART, params);
    let project = session.snapshot().unwrap();
    assert!(project.numeric_id_high_water.is_some());
    assert!(project.footprint_assignments().is_empty());
    let documents = encode_documents(project).unwrap();
    assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), documents);
}

/// Re-registering different dependency content under the same revision cannot retarget an existing part through MPN selection.
#[test]
fn manufacturer_selection_rejects_conflicting_pinned_dependencies() {
    let mut session = fixture(true);
    let params = placement(&session, false);
    apply(&mut session, PLACE_PART, params);
    let before = session.snapshot().unwrap();
    let component = before.components().next().unwrap().id();
    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    let mut documents = documents();
    let mut part: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    part["fixed_parameters"] = json!({"pcbcraft:resistance":{"type":"quantity","value":"0.1","unit":"Ohm"}});
    documents.insert("parts/resistor.json".into(), part.to_string());
    let mut footprint: Json = serde_json::from_str(&documents["footprints/resistor-0603.json"]).unwrap();
    footprint["pads"][0]["width_nm"] = json!(760_000);
    documents.insert("footprints/resistor-0603.json".into(), footprint.to_string());
    session.execute(sources::LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    let manufacturer =
        session.libraries.manufacturers_for(&Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 }).pop().unwrap();
    let result = session.apply(
        SET_PART,
        &json!({"component":component,"manufacturer":manufacturer.reference(),
        "manufacturer_digest":sources::manufacturer_digest(&manufacturer),"expected_revision":session.revision()}),
    );
    assert!(result.unwrap_err().to_string().contains("pinned part revision"));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// Designator recovery must respect a native Part's cleared package while still recovering a compatible Part.
#[test]
fn designator_relink_skips_native_part_without_package() {
    use crate::board::update::{APPLY_UPDATE, PREVIEW_UPDATE};

    let mut session = fixture(true);
    let place = |session: &mut Session, x_nm: i64, reference: &str| {
        let mut params = placement(session, false);
        params["x_nm"] = json!(x_nm);
        apply(session, PLACE_PART, params);
        let project = session.project().unwrap();
        let (&id, part) = project.components.last_key_value().unwrap();
        let value = part.value().to_owned();
        let symbol = project.symbols().iter().find(|symbol| symbol.component == id).unwrap().id();
        apply(session, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":reference,"value":value}));
        (id, symbol)
    };
    let preview = |session: &mut Session, relink| {
        session.execute(PREVIEW_UPDATE, &json!({"expected_revision":session.revision(),"relink_by_designator":relink})).unwrap()
            ["board_update_preview"]
            .clone()
    };
    let (old_missing, old_missing_symbol) = place(&mut session, 0, "R1");
    let (old_valid, old_valid_symbol) = place(&mut session, 10_000_000, "R2");
    let first = preview(&mut session, false);
    apply(&mut session, APPLY_UPDATE, json!({"plan_token":first["plan_token"]}));

    for symbol in [old_missing_symbol, old_valid_symbol] {
        apply(&mut session, crate::DELETE_SYMBOL, json!({"symbol":symbol}));
    }
    let (missing, _) = place(&mut session, 0, "R1");
    let (valid, _) = place(&mut session, 10_000_000, "R2");
    apply(&mut session, SET_PART, json!({"component":format!("component-{missing}"),"package":null}));

    let report = preview(&mut session, true);
    assert_eq!(
        report["changes"]["components"],
        json!([
            {"kind":"added","component":missing},
            {"kind":"removed","component":old_missing},
            {"kind":"relinked","previous_part_instance":old_valid,"component":valid}
        ])
    );
    assert_eq!(report["changes"]["blockers"], json!([{"kind":"missing_package","component":missing}]));
    apply(&mut session, APPLY_UPDATE, json!({"plan_token":report["plan_token"],"exclude_changes":[report["change_choices"][1]["id"]]}));

    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let project = decode_documents(&docs).unwrap();
    assert!(project.components[&missing].part.as_ref().unwrap().package.is_none());
    assert!(!project.package_assignments().contains_key(&missing));
    assert!(project.package_assignments().contains_key(&valid));
    let baseline = project.board.baseline.as_ref().unwrap();
    assert!(baseline.components.contains_key(&old_missing));
    assert!(!baseline.components.contains_key(&missing));
    assert!(baseline.components.contains_key(&valid));
    assert!(!baseline.components.contains_key(&old_valid));
}
