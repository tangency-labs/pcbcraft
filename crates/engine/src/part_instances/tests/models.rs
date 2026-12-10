//! A project pins the model records its parts' packages bind, in Link mode: the record only.
use super::*;
use crate::{
    CREATE_VARIANT, DELETE_SYMBOL, DELETE_VARIANT,
    library::{parts::ModelRecord, sources::inventory::Inventory},
    persistence::{CURRENT_PROJECT_FORMAT, ENTRY_POINT, VARIANT_PROJECT_FORMAT, document_format, encode_packed_documents, has_current_write_formats},
};

const MODEL_PATH: &str = "library/models/parts-demo/resistor-body.r1.json";
const SECOND_MODEL_PATH: &str = "library/models/parts-demo/resistor-tall.r1.json";
const MODEL_FORMAT: &str = "pcbcraft-project/70";
const LITE: &str = "00000000-0000-0000-0000-000000000086";

/// The example part with its package bound to a synthetic model record, and that record when loaded.
fn bound_fixture(with_record: bool) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut documents = documents();
    let mut part: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({"kind":"library","definition":{"library":"parts-demo","id":"resistor-body","revision":1},
        "alignment":{"rotation_mdeg":{"x":0,"y":0,"z":90000}}});
    documents.insert("parts/resistor.json".into(), part.to_string());
    if with_record {
        documents.insert("models/resistor-body.json".into(), record("resistor-body", "Resistor body").encode().unwrap());
    }
    let source = session.execute(sources::LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    let loaded = source.as_array().unwrap().iter().find(|source| source["source"] == "native-parts").unwrap();
    assert_eq!(loaded["problems"], json!([]));
    let params = placement(&session, false);
    apply(&mut session, PLACE_PART, params);
    session
}

/// Place a second part binding a distinct model record so one record can be damaged while another
/// stays valid.
fn add_second_bound_part(session: &mut Session) {
    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    let mut documents = documents();
    let mut part: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    part["id"] = json!("resistor-tall");
    part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({"kind":"library","definition":{"library":"parts-demo","id":"resistor-tall","revision":1}});
    documents.insert("parts/resistor-tall.json".into(), part.to_string());
    documents.insert("models/resistor-tall.json".into(), record("resistor-tall", "Tall resistor body").encode().unwrap());
    let source = session.execute(sources::LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    let loaded = source.as_array().unwrap().iter().find(|source| source["source"] == "native-parts").unwrap();
    assert_eq!(loaded["problems"], json!([]));
    let reference = Reference { library: "parts-demo".into(), id: "resistor-tall".into(), revision: 1 };
    let resolved = session.libraries.resolve_part(&reference).unwrap();
    let params = json!({"library":"parts-demo","definition":"resistor-tall","definition_revision":1,
        "definition_digest":sources::part_digest(resolved),"x_nm":10_000_000,"y_nm":0});
    apply(session, PLACE_PART, params);
}

/// A synthetic record; its bytes are never needed in Link mode.
fn record(id: &str, name: &str) -> ModelRecord {
    serde_json::from_value(json!({"format":"pcbcraft-model/1","library":"parts-demo","id":id,"revision":1,
        "name":name,"license":"CC0-1.0","source":{"kind":"original","reference":"pcbcraft","locator":"tests"},
        "redistribution":"allowed","geometry":{"kind":"step","sha256":"b".repeat(64),"size_bytes":4096}}))
    .unwrap()
}

/// Replace the entry-point format tag while keeping every other byte in `documents`.
fn with_project_format(documents: &crate::persistence::Documents, from: &str, to: &str) -> crate::persistence::Documents {
    let mut edited = documents.clone();
    let entry = String::from_utf8(documents[ENTRY_POINT].clone()).unwrap();
    assert!(entry.contains(from), "{entry}");
    edited.insert(ENTRY_POINT.into(), entry.replacen(from, to, 1).into_bytes());
    edited
}

/// The model records the project inventory lists, as native Save pins them.
fn pinned_models(project: &crate::Project) -> Vec<ModelRecord> {
    let inventory = Inventory::from_project(project).unwrap();
    inventory.entries().filter_map(|entry| entry.item.model()).map(|model| model.as_ref().clone()).collect()
}

/// Save pins the bound record beside the package footprint under `pcbcraft-project/70`, folders
/// and `.pc` agree, and the project reopens offline with the same bytes. No geometry bytes and no
/// asset are written.
#[test]
fn bound_model_records_are_pinned_and_reopen_offline() {
    let mut session = bound_fixture(true);
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&native[ENTRY_POINT]).as_deref(), Some(MODEL_FORMAT));
    assert_eq!(
        native.get(MODEL_PATH).map(|bytes| String::from_utf8_lossy(bytes).into_owned()),
        Some(record("resistor-body", "Resistor body").encode().unwrap())
    );
    assert!(!native.keys().any(|path| path.starts_with("assets/")));
    assert_eq!(pinned_models(&session.snapshot().unwrap()), [record("resistor-body", "Resistor body")]);

    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    let packed = encode_packed(session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&native).unwrap();
    let unpacked = decode_packed(&packed).unwrap();
    assert!(has_current_write_formats(&native, &reopened));
    assert_eq!(unpacked.documents, native);
    assert_eq!(encode_documents(reopened.clone()).unwrap(), native);
    assert_eq!(encode_packed(unpacked.project).unwrap(), packed);
    assert_eq!(pinned_models(&reopened), [record("resistor-body", "Resistor body")]);
}

/// Older project headers (including `pcbcraft-project/68` and `pcbcraft-project/69`) refuse
/// `library/models/...` documents in both split and packed inputs, and `pcbcraft-project/70`
/// refuses an unbound model file.
#[test]
fn pinned_model_records_are_read_gated_to_project_70() {
    let session = bound_fixture(true);
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&native[ENTRY_POINT]).as_deref(), Some(MODEL_FORMAT));
    let downgraded_68 = with_project_format(&native, MODEL_FORMAT, CURRENT_PROJECT_FORMAT);
    let err = decode_documents(&downgraded_68).err().unwrap();
    assert!(err.contains(MODEL_PATH) && err.contains(MODEL_FORMAT), "{err}");
    let packed_68 = encode_packed_documents(downgraded_68).unwrap();
    let err = decode_packed(&packed_68).err().unwrap();
    assert!(err.contains(MODEL_PATH) && err.contains(MODEL_FORMAT), "{err}");

    let mut with_variant = bound_fixture(true);
    apply(&mut with_variant, CREATE_VARIANT, json!({"variant":LITE,"name":"Lite"}));
    let variant_native = encode_documents(with_variant.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&variant_native[ENTRY_POINT]).as_deref(), Some(MODEL_FORMAT));
    let downgraded_69 = with_project_format(&variant_native, MODEL_FORMAT, VARIANT_PROJECT_FORMAT);
    let err = decode_documents(&downgraded_69).err().unwrap();
    assert!(err.contains(MODEL_PATH) && err.contains(MODEL_FORMAT), "{err}");
    let packed_69 = encode_packed_documents(downgraded_69).unwrap();
    let err = decode_packed(&packed_69).err().unwrap();
    assert!(err.contains(MODEL_PATH) && err.contains(MODEL_FORMAT), "{err}");

    let mut unbound = native.clone();
    unbound.insert(SECOND_MODEL_PATH.into(), record("resistor-tall", "Tall resistor body").encode().unwrap().into_bytes());
    let err = decode_documents(&unbound).unwrap_err();
    assert!(err.contains(SECOND_MODEL_PATH), "{err}");
}

/// A missing or unreadable pinned record never blocks the open. The binding stays as authored;
/// when no valid pinned model remains, re-encoding leaves the bad file out and returns
/// `project.json` to `pcbcraft-project/68`. When another pinned model stays valid, the project
/// keeps `pcbcraft-project/70` and `has_current_write_formats` stays true.
#[test]
fn missing_or_unreadable_model_records_keep_the_binding_and_open() {
    let session = bound_fixture(true);
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&native[ENTRY_POINT]).as_deref(), Some(MODEL_FORMAT));
    let mut expected = with_project_format(&native, MODEL_FORMAT, CURRENT_PROJECT_FORMAT);
    expected.remove(MODEL_PATH);
    let mut renamed: Json = serde_json::from_slice(&native[MODEL_PATH]).unwrap();
    renamed["id"] = json!("other-body");
    for damage in [None, Some(b"not json".to_vec()), Some(serde_json::to_vec_pretty(&renamed).unwrap())] {
        let mut documents = native.clone();
        match damage {
            Some(bytes) => documents.insert(MODEL_PATH.into(), bytes),
            None => documents.remove(MODEL_PATH),
        };
        let reopened = decode_documents(&documents).unwrap();
        assert!(pinned_models(&reopened).is_empty());
        assert!(!has_current_write_formats(&documents, &reopened));
        let selection = reopened.components().next().unwrap().part.clone().unwrap();
        assert!(selection.resolved.definition.packages["0603"].model.is_some());
        assert_eq!(encode_documents(reopened).unwrap(), expected);
    }

    let mut two_models = bound_fixture(true);
    add_second_bound_part(&mut two_models);
    let both = encode_documents(two_models.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&both[ENTRY_POINT]).as_deref(), Some(MODEL_FORMAT));
    let mut one_damaged = both.clone();
    one_damaged.insert(MODEL_PATH.into(), b"not json".to_vec());
    let reopened = decode_documents(&one_damaged).unwrap();
    assert_eq!(pinned_models(&reopened), [record("resistor-tall", "Tall resistor body")]);
    assert!(has_current_write_formats(&one_damaged, &reopened));
    let mut expected_remaining = both;
    expected_remaining.remove(MODEL_PATH);
    assert_eq!(encode_documents(reopened).unwrap(), expected_remaining);
}

/// A binding whose record is not loaded still places without a pin and keeps the prior project
/// format (`pcbcraft-project/68`, or `pcbcraft-project/69` with assembly variants).
#[test]
fn a_binding_without_a_loaded_record_places_without_a_pin() {
    let mut session = bound_fixture(false);
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(!native.contains_key(MODEL_PATH));
    assert_eq!(document_format(&native[ENTRY_POINT]).as_deref(), Some(CURRENT_PROJECT_FORMAT));
    let reopened = decode_documents(&native).unwrap();
    assert!(has_current_write_formats(&native, &reopened));
    assert!(reopened.components().next().unwrap().part.as_ref().unwrap().resolved.definition.packages["0603"].model.is_some());
    let packed = encode_packed(session.snapshot().unwrap()).unwrap();
    assert_eq!(decode_packed(&packed).unwrap().documents, native);

    apply(&mut session, CREATE_VARIANT, json!({"variant":LITE,"name":"Lite"}));
    let with_variant = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(!with_variant.contains_key(MODEL_PATH));
    assert_eq!(document_format(&with_variant[ENTRY_POINT]).as_deref(), Some(VARIANT_PROJECT_FORMAT));
    assert_eq!(decode_packed(&encode_packed(session.snapshot().unwrap()).unwrap()).unwrap().documents, with_variant);
}

/// Projects with both pinned model records and assembly variants save under `pcbcraft-project/70`
/// with `assembly_variants`, round-trip through split and packed codecs, refuse an empty variant
/// registry, and return to `pcbcraft-project/69` when the last pinned model is removed.
#[test]
fn pinned_model_records_combine_with_assembly_variants() {
    let mut session = bound_fixture(true);
    apply(&mut session, CREATE_VARIANT, json!({"variant":LITE,"name":"Lite"}));
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    let entry = String::from_utf8(native[ENTRY_POINT].clone()).unwrap();
    assert_eq!(document_format(&native[ENTRY_POINT]).as_deref(), Some(MODEL_FORMAT));
    assert!(entry.contains(&format!("\"assembly_variants\": [\"{LITE}\"]")), "{entry}");
    assert!(native.contains_key(MODEL_PATH));
    assert!(native.contains_key(&format!("variants/{LITE}.json")));

    let packed = encode_packed(session.snapshot().unwrap()).unwrap();
    for project in [decode_documents(&native).unwrap(), decode_packed(&packed).unwrap().project] {
        assert!(has_current_write_formats(&native, &project));
        assert_eq!(project.assembly_variants().len(), 1);
        assert_eq!(pinned_models(&project), [record("resistor-body", "Resistor body")]);
        assert_eq!(encode_documents(project).unwrap(), native);
    }

    let mut empty_variants = native.clone();
    empty_variants.insert(ENTRY_POINT.into(), entry.replace(&format!("[\"{LITE}\"]"), "[]").into_bytes());
    assert!(decode_documents(&empty_variants).unwrap_err().contains("assembly_variants"));

    // Deleting the last variant keeps project/70 for the pinned model.
    apply(&mut session, DELETE_VARIANT, json!({"variant":LITE}));
    let without_variant = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&without_variant[ENTRY_POINT]).as_deref(), Some(MODEL_FORMAT));
    assert!(!without_variant.contains_key(&format!("variants/{LITE}.json")));
    assert!(without_variant.contains_key(MODEL_PATH));

    // Re-adding the variant and deleting the part drops the pinned model and returns to project/69.
    apply(&mut session, CREATE_VARIANT, json!({"variant":LITE,"name":"Lite"}));
    let symbol = session.project().unwrap().symbols()[0].id();
    apply(&mut session, DELETE_SYMBOL, json!({"symbol":symbol}));
    let variant_only = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&variant_only[ENTRY_POINT]).as_deref(), Some(VARIANT_PROJECT_FORMAT));
    assert!(!variant_only.contains_key(MODEL_PATH));
    assert!(variant_only.contains_key(&format!("variants/{LITE}.json")));
    assert_eq!(encode_documents(decode_documents(&variant_only).unwrap()).unwrap(), variant_only);
}
