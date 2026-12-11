//! Project model storage: a pinned model record is linked by default, and Embed copies its exact
//! bytes into the project once per hash, as `assets/<sha256>.step`.
use super::*;
use crate::{
    library::{parts::ModelRecord, sources::NativeSource},
    persistence::{Documents, ENTRY_POINT, document_format, has_current_write_formats},
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read, Write},
    sync::Arc,
};

const SET: &str = "project.set_model_storage";
const BODY: &[u8] = b"ISO-10303-21;\n/* body */\nEND-ISO-10303-21;\n";
const TALL: &[u8] = b"ISO-10303-21;\n/* tall */\nEND-ISO-10303-21;\n";
const MODEL_FORMAT: &str = "pcbcraft-project/70";
const STORAGE_FORMAT: &str = "pcbcraft-project/71";
const BODY_RECORD: &str = "library/models/parts-demo/resistor-body.r1.json";
const TALL_RECORD: &str = "library/models/parts-demo/resistor-tall.r1.json";

/// The project path of a model's embedded bytes.
fn asset(bytes: &[u8]) -> String {
    format!("assets/{:x}.step", Sha256::digest(bytes))
}

/// A synthetic record describing `bytes` exactly.
fn record(id: &str, bytes: &[u8], redistribution: &str) -> ModelRecord {
    serde_json::from_value(json!({"format":"pcbcraft-model/1","library":"parts-demo","id":id,"revision":1,
        "name":id,"license":"CC0-1.0","source":{"kind":"original","reference":"pcbcraft","locator":"tests"},
        "redistribution":redistribution,"geometry":{"kind":"step","sha256":format!("{:x}", Sha256::digest(bytes)),"size_bytes":bytes.len()}}))
    .unwrap()
}

/// Place one part per `(model id, record bytes, redistribution)`, each bound to its own model.
/// The library answers byte requests from `library`, keyed by SHA-256, as a folder source does.
fn fixture(models: &[(&str, &[u8], &str)], library: BTreeMap<String, Vec<u8>>) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut documents = documents();
    let template: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    let mut parts = Vec::new();
    for (index, (model, bytes, redistribution)) in models.iter().enumerate() {
        let id = if index == 0 { "resistor".to_owned() } else { format!("resistor-{model}") };
        let mut part = template.clone();
        part["id"] = json!(id);
        part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
        part["packages"]["0603"]["model"] = json!({"kind":"library","definition":{"library":"parts-demo","id":model,"revision":1},
            "alignment":{"rotation_mdeg":{"x":0,"y":0,"z":90000}}});
        documents.insert(format!("parts/{id}.json"), part.to_string());
        documents.insert(format!("models/{model}.json"), record(model, bytes, redistribution).encode().unwrap());
        parts.push(id);
    }
    let source = NativeSource::load(&documents)
        .unwrap()
        .with_model_reader(move |record: &ModelRecord| library.get(&record.geometry.sha256).cloned().ok_or_else(|| "not in this library".into()));
    session.install_library_source("native-parts", Arc::new(source)).unwrap();
    for (index, id) in parts.iter().enumerate() {
        let reference = Reference { library: "parts-demo".into(), id: id.clone(), revision: 1 };
        let resolved = session.libraries.resolve_part(&reference).unwrap();
        let params = json!({"library":"parts-demo","definition":id,"definition_revision":1,
            "definition_digest":sources::part_digest(resolved),"x_nm":10_000_000 * index as i64,"y_nm":0});
        apply(&mut session, PLACE_PART, params);
    }
    session
}

/// A library holding the exact bytes of each listed model.
fn library(models: &[&[u8]]) -> BTreeMap<String, Vec<u8>> {
    models.iter().map(|bytes| (format!("{:x}", Sha256::digest(bytes)), bytes.to_vec())).collect()
}

/// Apply a model storage edit at the current revision, returning the refusal text.
fn try_set(session: &mut Session, mut params: Json) -> Result<(), String> {
    params["expected_revision"] = json!(session.revision());
    session.apply(SET, &params).map(|_| ()).map_err(|error| error.to_string())
}

/// The `.pc` entries, manifest included, as plain bytes.
fn unzip(packed: &[u8]) -> Documents {
    let mut zip = zip::ZipArchive::new(Cursor::new(packed)).unwrap();
    (0..zip.len())
        .map(|index| {
            let mut entry = zip.by_index(index).unwrap();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            (entry.name().unwrap().into_owned(), bytes)
        })
        .collect()
}

/// Write entries back, manifest first, as the native writer orders them.
fn zip(entries: &Documents) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in
        entries.iter().filter(|(name, _)| *name == "manifest.json").chain(entries.iter().filter(|(name, _)| *name != "manifest.json"))
    {
        writer.start_file(name, options).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// Embed saves the record and the bytes once, under project/71 and container/4; the project
/// reopens offline from a folder or an archive, and an unchanged save changes no byte.
#[test]
fn embedded_models_save_their_bytes_and_reopen_offline() {
    let mut session = fixture(&[("resistor-body", BODY, "allowed")], library(&[BODY]));
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    let entry = String::from_utf8(native[ENTRY_POINT].clone()).unwrap();
    assert_eq!(document_format(&native[ENTRY_POINT]).as_deref(), Some(STORAGE_FORMAT));
    assert!(entry.contains("\"model_storage\": {\"default\":\"embed\"},"), "{entry}");
    assert_eq!(native.get(&asset(BODY)).map(Vec::as_slice), Some(BODY));
    assert!(native.contains_key(BODY_RECORD));
    assert_eq!(native.keys().filter(|path| path.starts_with("assets/")).count(), 1);

    let reopened = decode_documents(&native).unwrap();
    assert_eq!(reopened.asset_payload(&asset(BODY)), Some(BODY));
    assert!(has_current_write_formats(&native, &reopened));
    assert_eq!(encode_documents(reopened).unwrap(), native);

    let packed = encode_packed(session.snapshot().unwrap()).unwrap();
    let manifest: Json = serde_json::from_slice(&unzip(&packed)["manifest.json"]).unwrap();
    assert_eq!(manifest["format"], "pcbcraft-container/4");
    assert_eq!(manifest["assets"][0]["path"], asset(BODY));
    let unpacked = decode_packed(&packed).unwrap();
    assert_eq!(unpacked.documents, native);
    assert!(!unpacked.needs_manifest);
    assert_eq!(encode_packed(unpacked.project).unwrap(), packed);
}

/// Switching back to Link drops the bytes and the setting, and every other byte is what the
/// project saved before it was embedded: record identity, binding and alignment are unchanged.
#[test]
fn switching_back_to_link_keeps_record_identity_and_alignment() {
    let mut session = fixture(&[("resistor-body", BODY, "allowed")], library(&[BODY]));
    let linked = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&linked[ENTRY_POINT]).as_deref(), Some(MODEL_FORMAT));
    assert!(session.inspect()["project"].get("model_storage").is_none(), "Link is not reported");
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    assert_eq!(session.inspect()["project"]["model_storage"], json!({"default":"embed"}));
    try_set(&mut session, json!({"default":"link"})).unwrap();
    assert!(session.inspect()["project"].get("model_storage").is_none());
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), linked);
    let revision = session.revision();
    try_set(&mut session, json!({"default":"link"})).unwrap();
    assert_eq!(session.revision(), revision, "a no-op publishes nothing");
}

/// A model that may not be redistributed is never embedded silently: Embed is refused with the
/// model named, until the same edit keeps it linked by choice. The other model is embedded.
#[test]
fn a_restricted_model_needs_an_explicit_link_choice() {
    let mut session = fixture(&[("resistor-body", BODY, "allowed"), ("resistor-tall", TALL, "not_allowed")], library(&[BODY, TALL]));
    let revision = session.revision();
    let error = try_set(&mut session, json!({"default":"embed"})).unwrap_err();
    assert!(error.contains("parts-demo/resistor-tall r1") && error.contains("not_allowed"), "{error}");
    assert!(!error.contains("resistor-body"), "{error}");
    assert_eq!(session.revision(), revision);

    let tall = json!({"library":"parts-demo","id":"resistor-tall","revision":1});
    try_set(&mut session, json!({"default":"embed","models":[{"model":tall,"mode":"link"}]})).unwrap();
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    let entry = String::from_utf8(native[ENTRY_POINT].clone()).unwrap();
    assert!(
        entry
            .contains(r#""model_storage": {"default":"embed","models":[{"library":"parts-demo","id":"resistor-tall","revision":1,"mode":"link"}]},"#),
        "{entry}"
    );
    assert!(native.contains_key(&asset(BODY)) && !native.contains_key(&asset(TALL)));
    assert!(native.contains_key(BODY_RECORD) && native.contains_key(TALL_RECORD));
    assert_eq!(encode_documents(decode_documents(&native).unwrap()).unwrap(), native);
}

/// Bytes that no library holds, or that differ from the record, are refused and never
/// substituted; nothing is embedded.
#[test]
fn unavailable_or_changed_bytes_are_refused() {
    let mut missing = fixture(&[("resistor-body", BODY, "allowed")], BTreeMap::new());
    let error = try_set(&mut missing, json!({"default":"embed"})).unwrap_err();
    assert!(error.contains("parts-demo/resistor-body r1") && error.contains("bytes are unavailable"), "{error}");

    let changed = BTreeMap::from([(format!("{:x}", Sha256::digest(BODY)), TALL.to_vec())]);
    let mut session = fixture(&[("resistor-body", BODY, "allowed")], changed);
    let error = try_set(&mut session, json!({"default":"embed"})).unwrap_err();
    assert!(error.contains("parts-demo/resistor-body r1") && error.contains("bytes are unavailable"), "{error}");
    assert!(!encode_documents(session.snapshot().unwrap()).unwrap().keys().any(|path| path.starts_with("assets/")));
}

/// In a folder, a model asset whose bytes differ from its name, or that no embedded record uses,
/// never blocks the open and is not adopted, so the next save leaves it out.
#[test]
fn unverified_model_assets_open_and_are_left_out() {
    let mut session = fixture(&[("resistor-body", BODY, "allowed")], library(&[BODY]));
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut expected = native.clone();
    expected.remove(&asset(BODY));

    let mut tampered = native.clone();
    tampered.insert(asset(BODY), TALL.to_vec());
    let reopened = decode_documents(&tampered).unwrap();
    assert_eq!(reopened.asset_payload(&asset(BODY)), None);
    assert_eq!(encode_documents(reopened).unwrap(), expected);

    let mut orphan = native.clone();
    orphan.insert(asset(TALL), TALL.to_vec());
    assert_eq!(encode_documents(decode_documents(&orphan).unwrap()).unwrap(), native);
}

/// The setting and model assets need project/71; an older header refuses them, and a stored
/// choice equal to the default is not canonical.
#[test]
fn model_storage_is_gated_to_project_71() {
    let mut session = fixture(&[("resistor-body", BODY, "allowed")], library(&[BODY]));
    let linked = encode_documents(session.snapshot().unwrap()).unwrap();
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    let entry = String::from_utf8(native[ENTRY_POINT].clone()).unwrap();

    let mut older = native.clone();
    older.insert(ENTRY_POINT.into(), entry.replacen(STORAGE_FORMAT, MODEL_FORMAT, 1).into_bytes());
    let error = decode_documents(&older).unwrap_err();
    assert!(error.contains("model_storage") && error.contains(MODEL_FORMAT), "{error}");

    let mut stray = linked.clone();
    stray.insert(asset(BODY), BODY.to_vec());
    let error = decode_documents(&stray).unwrap_err();
    assert!(error.contains(&asset(BODY)) && error.contains(STORAGE_FORMAT), "{error}");

    let redundant = entry.replacen(
        r#"{"default":"embed"}"#,
        r#"{"default":"embed","models":[{"library":"parts-demo","id":"resistor-body","revision":1,"mode":"embed"}]}"#,
        1,
    );
    let mut documents = native.clone();
    documents.insert(ENTRY_POINT.into(), redundant.into_bytes());
    let error = decode_documents(&documents).unwrap_err();
    assert!(error.contains("model_storage"), "{error}");
}

/// In container/4, a listed model record or model asset that is missing or changed is dropped
/// and the project opens; the next save rewrites the archive. Ordinary entries stay strict, and
/// an unlisted file still fails.
#[test]
fn container_4_recovers_model_entries_and_keeps_documents_strict() {
    let mut session = fixture(&[("resistor-body", BODY, "allowed")], library(&[BODY]));
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    let entries = unzip(&encode_packed(session.snapshot().unwrap()).unwrap());

    let mut missing_asset = entries.clone();
    missing_asset.remove(&asset(BODY));
    let opened = decode_packed(&zip(&missing_asset)).unwrap();
    assert_eq!(opened.project.asset_payload(&asset(BODY)), None);
    assert!(opened.needs_manifest);

    let mut changed_asset = entries.clone();
    changed_asset.insert(asset(BODY), TALL.to_vec());
    let opened = decode_packed(&zip(&changed_asset)).unwrap();
    assert_eq!(opened.project.asset_payload(&asset(BODY)), None);
    assert!(opened.needs_manifest);

    let mut changed_record = entries.clone();
    changed_record.insert(BODY_RECORD.into(), b"not json".to_vec());
    let opened = decode_packed(&zip(&changed_record)).unwrap();
    assert!(!opened.documents.contains_key(BODY_RECORD) && opened.needs_manifest);
    let selection = opened.project.components().next().unwrap().part.clone().unwrap();
    assert!(selection.resolved.models.is_empty() && selection.resolved.definition.packages["0603"].model.is_some());

    let mut changed_entry_point = entries.clone();
    changed_entry_point.get_mut(ENTRY_POINT).unwrap().push(b' ');
    let error = decode_packed(&zip(&changed_entry_point)).err().unwrap();
    assert!(error.contains("manifest size or digest mismatch"), "{error}");

    let mut unlisted = entries;
    unlisted.insert(asset(TALL), TALL.to_vec());
    let error = decode_packed(&zip(&unlisted)).err().unwrap();
    assert!(error.contains("unlisted"), "{error}");
}

/// Archives without a model entry stay container/3; a pinned record alone selects container/4.
#[test]
fn only_archives_with_model_entries_use_container_4() {
    let plain = fixture(&[], BTreeMap::new());
    let manifest: Json = serde_json::from_slice(&unzip(&encode_packed(plain.snapshot().unwrap()).unwrap())["manifest.json"]).unwrap();
    assert_eq!(manifest["format"], "pcbcraft-container/3");
    let linked = fixture(&[("resistor-body", BODY, "allowed")], BTreeMap::new());
    let manifest: Json = serde_json::from_slice(&unzip(&encode_packed(linked.snapshot().unwrap()).unwrap())["manifest.json"]).unwrap();
    assert_eq!(manifest["format"], "pcbcraft-container/4");
}

/// A listed model asset in an archive is read up to 64 MiB and refused above it, before the
/// manifest or any record is consulted; an asset that no record uses is then left out.
#[test]
fn archive_model_assets_are_bounded_per_entry() {
    let mut session = fixture(&[("resistor-body", BODY, "allowed")], library(&[BODY]));
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    let entries = unzip(&encode_packed(session.snapshot().unwrap()).unwrap());
    let limit = 64 * 1024 * 1024;
    for size in [limit, limit + 1] {
        let bytes = vec![b'x'; size];
        let mut edited = entries.clone();
        let mut manifest: Json = serde_json::from_slice(&edited["manifest.json"]).unwrap();
        let assets = manifest["assets"].as_array_mut().unwrap();
        assets.push(json!({"path":asset(&bytes),"size_bytes":size,"sha256":format!("{:x}", Sha256::digest(&bytes))}));
        assets.sort_by_key(|entry| entry["path"].as_str().unwrap().to_owned());
        edited.insert("manifest.json".into(), serde_json::to_vec(&manifest).unwrap());
        edited.insert(asset(&bytes), bytes.clone());
        let result = decode_packed(&zip(&edited));
        if size == limit {
            let opened = result.unwrap_or_else(|error| panic!("{error}"));
            assert_eq!(opened.project.asset_payload(&asset(&bytes)), None);
            assert_eq!(opened.project.asset_payload(&asset(BODY)), Some(BODY));
        } else {
            let error = result.err().unwrap();
            assert!(error.contains("exceeds its size limit"), "{error}");
        }
    }
}
