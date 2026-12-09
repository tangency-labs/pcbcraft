//! A project pins the model records its parts' packages bind, in Link mode: the record only.
use super::*;
use crate::library::{parts::ModelRecord, sources::inventory::Inventory};

const MODEL_PATH: &str = "library/models/parts-demo/resistor-body.r1.json";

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
        documents.insert("models/resistor-body.json".into(), record().encode().unwrap());
    }
    let source = session.execute(sources::LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    let loaded = source.as_array().unwrap().iter().find(|source| source["source"] == "native-parts").unwrap();
    assert_eq!(loaded["problems"], json!([]));
    let params = placement(&session, false);
    apply(&mut session, PLACE_PART, params);
    session
}

/// A synthetic record; its bytes are never needed in Link mode.
fn record() -> ModelRecord {
    serde_json::from_value(json!({"format":"pcbcraft-model/1","library":"parts-demo","id":"resistor-body","revision":1,
        "name":"Resistor body","license":"CC0-1.0","source":{"kind":"original","reference":"pcbcraft","locator":"tests"},
        "redistribution":"allowed","geometry":{"kind":"step","sha256":"b".repeat(64),"size_bytes":4096}}))
    .unwrap()
}

/// The model records the project inventory lists, as native Save pins them.
fn pinned_models(project: &crate::Project) -> Vec<ModelRecord> {
    let inventory = Inventory::from_project(project).unwrap();
    inventory.entries().filter_map(|entry| entry.item.model()).map(|model| model.as_ref().clone()).collect()
}

/// Save pins the bound record beside the package footprint, folders and `.pc` agree, and the
/// project reopens offline with the same bytes. No geometry bytes and no asset are written.
#[test]
fn bound_model_records_are_pinned_and_reopen_offline() {
    let mut session = bound_fixture(true);
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(native.get(MODEL_PATH).map(|bytes| String::from_utf8_lossy(bytes).into_owned()), Some(record().encode().unwrap()));
    assert!(!native.keys().any(|path| path.starts_with("assets/")));
    assert_eq!(pinned_models(&session.snapshot().unwrap()), [record()]);

    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    let packed = encode_packed(session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&native).unwrap();
    let unpacked = decode_packed(&packed).unwrap();
    assert_eq!(unpacked.documents, native);
    assert_eq!(encode_documents(reopened.clone()).unwrap(), native);
    assert_eq!(encode_packed(unpacked.project).unwrap(), packed);
    assert_eq!(pinned_models(&reopened), [record()]);
}

/// A missing or unreadable pinned record never blocks the open. The binding stays as authored,
/// and the next save leaves the bad file out; every other document is unchanged.
#[test]
fn missing_or_unreadable_model_records_keep_the_binding_and_open() {
    let session = bound_fixture(true);
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut expected = native.clone();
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
        let selection = reopened.components().next().unwrap().part.clone().unwrap();
        assert!(selection.resolved.definition.packages["0603"].model.is_some());
        assert_eq!(encode_documents(reopened).unwrap(), expected);
    }
}

/// A binding whose record is not loaded still places; nothing is pinned for it.
#[test]
fn a_binding_without_a_loaded_record_places_without_a_pin() {
    let session = bound_fixture(false);
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(!native.contains_key(MODEL_PATH));
    assert!(decode_documents(&native).is_ok());
}
