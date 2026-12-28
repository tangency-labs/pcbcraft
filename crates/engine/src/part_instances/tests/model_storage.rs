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
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

mod adoption;
mod model_states;

const SET: &str = "project.set_model_storage";
const BODY: &[u8] = b"ISO-10303-21;\n/* body */\nEND-ISO-10303-21;\n";
const TALL: &[u8] = b"ISO-10303-21;\n/* tall */\nEND-ISO-10303-21;\n";
const WIDE: &[u8] = b"ISO-10303-21;\n/* wide */\nEND-ISO-10303-21;\n";
const MODEL_FORMAT: &str = "pcbcraft-project/70";
const SIMULATION_FORMAT: &str = "pcbcraft-project/71";
const STORAGE_FORMAT: &str = "pcbcraft-project/72";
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
    let mut session = unplaced(models, library, Arc::default());
    for index in 0..models.len() {
        place(&mut session, models, index);
    }
    session
}

/// Install a library with one part per model, as [`fixture`] does, without placing any part.
/// Every byte request the library answers is counted in `reads`.
fn unplaced(models: &[(&str, &[u8], &str)], library: BTreeMap<String, Vec<u8>>, reads: Arc<AtomicUsize>) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut documents = documents();
    let template: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    for (index, (model, bytes, redistribution)) in models.iter().enumerate() {
        let id = part_id(models, index);
        let mut part = template.clone();
        part["id"] = json!(id);
        part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
        part["packages"]["0603"]["model"] = json!({"kind":"library","definition":{"library":"parts-demo","id":model,"revision":1},
            "alignment":{"rotation_mdeg":{"x":0,"y":0,"z":90000}}});
        documents.insert(format!("parts/{id}.json"), part.to_string());
        documents.insert(format!("models/{model}.json"), record(model, bytes, redistribution).encode().unwrap());
    }
    let source = NativeSource::load(&documents).unwrap().with_model_reader(move |record: &ModelRecord| {
        reads.fetch_add(1, Ordering::SeqCst);
        library.get(&record.geometry.sha256).cloned().ok_or_else(|| "not in this library".into())
    });
    session.install_library_source("native-parts", Arc::new(source)).unwrap();
    session
}

/// The library part id of the `index`th model of a fixture.
fn part_id(models: &[(&str, &[u8], &str)], index: usize) -> String {
    if index == 0 { "resistor".to_owned() } else { format!("resistor-{}", models[index].0) }
}

/// Place the part of the `index`th model, 10 mm right of the one before it.
fn place(session: &mut Session, models: &[(&str, &[u8], &str)], index: usize) {
    let id = part_id(models, index);
    let reference = Reference { library: "parts-demo".into(), id: id.clone(), revision: 1 };
    let resolved = session.libraries.resolve_part(&reference).unwrap();
    let params = json!({"library":"parts-demo","definition":id,"definition_revision":1,
        "definition_digest":sources::part_digest(resolved),"x_nm":10_000_000 * index as i64,"y_nm":0,"connect_pins":false});
    apply(session, PLACE_PART, params);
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

/// Deferred insertion saves the same STEP and reports the same refusal as synchronous insertion.
#[test]
fn deferred_block_embeds_new_model_pins_and_preserves_refusals() {
    use crate::clipboard::blocks::{CAPTURE, INSERT};
    let models = [("resistor-body", BODY, "allowed"), ("resistor-tall", TALL, "not_allowed")];
    let mut source = fixture(&models, library(&[BODY, TALL]));
    let capture = source.execute(CAPTURE, &json!({"expected_revision":source.revision(),"name":"Pair"})).unwrap();
    let mut results = Vec::new();
    for mode in ["sync", "native", "browser"] {
        let mut dest = unplaced(&models, library(&[BODY, TALL]), Arc::default());
        try_set(&mut dest, json!({"default":"embed"})).unwrap();
        let params = json!({"expected_revision":dest.revision(),"text":capture["block"],"x_nm":0,"y_nm":0});
        if mode != "sync" {
            let job = dest.prepare_insert_block(&params).unwrap();
            let prepared = if mode == "browser" {
                job.browser_transfer(|| true).unwrap()
            } else {
                std::thread::spawn(move || job.finish()).join().unwrap().unwrap()
            };
            let notices = prepared.model_notices();
            dest.commit_block(prepared, false).unwrap();
            assert_eq!(notices, dest.model_notices());
        } else {
            dest.apply(INSERT, &params).unwrap();
        }
        let docs = encode_documents(dest.snapshot().unwrap()).unwrap();
        assert_eq!(docs.get(&asset(BODY)).map(Vec::as_slice), Some(BODY));
        assert!(!docs.contains_key(&asset(TALL)));
        assert_eq!(dest.model_notices()[0]["reason"], "redistribution: not_allowed");
        results.push((docs[&asset(BODY)].clone(), dest.model_notices().to_vec()));
    }
    assert_eq!(results[0], results[1]);
    assert_eq!(results[0], results[2]);
}

/// A cancellation between chunks of an installed model must discard the entire overlay.
#[test]
fn browser_block_can_cancel_while_verifying_new_model_bytes() {
    use crate::clipboard::blocks::CAPTURE;
    let large = vec![42; 1024 * 1024];
    let models = [("resistor-body", large.as_slice(), "allowed")];
    let mut source = fixture(&models, library(&[&large]));
    let capture = source.execute(CAPTURE, &json!({"expected_revision":source.revision(),"name":"Large model"})).unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let mut dest = unplaced(&models, library(&[&large]), reads.clone());
    try_set(&mut dest, json!({"default":"embed"})).unwrap();
    let original = dest.snapshot().unwrap();
    let params = json!({"expected_revision":dest.revision(),"text":capture["block"],"x_nm":0,"y_nm":0});
    let mut after_read = 0;
    let result = dest.prepare_insert_block(&params).unwrap().browser_transfer(|| {
        if reads.load(Ordering::SeqCst) > 0 {
            after_read += 1;
        }
        after_read < 2
    });
    assert_eq!(after_read, 2);
    assert!(result.is_none());
    assert!(Arc::ptr_eq(&original, &dest.snapshot().unwrap()));
    let prepared = dest.prepare_insert_block(&params).unwrap().browser_transfer(|| true).unwrap();
    dest.commit_block(prepared, false).unwrap();
    assert_eq!(dest.project().unwrap().asset_payload(&asset(&large)), Some(large.as_slice()));
}

/// Embed saves the record and the bytes once, under project/72 and container/4; the project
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
    let reopened = decode_documents(&orphan).unwrap();
    assert!(!has_current_write_formats(&orphan, &reopened), "an unchanged save must rewrite the folder without the orphan");
    assert_eq!(encode_documents(reopened).unwrap(), native);

    let mut empty = native.clone();
    empty.insert(asset(BODY), Vec::new());
    let reopened = decode_documents(&empty).unwrap_or_else(|error| panic!("an empty model asset blocked the open: {error}"));
    assert_eq!(reopened.asset_payload(&asset(BODY)), None);
    assert_eq!(encode_documents(reopened).unwrap(), expected);
}

/// An archive whose orphan model asset was left out on open is rewritten by the next save:
/// its documents no longer count as current, so a save re-encodes them without the orphan.
#[test]
fn an_archive_orphan_model_asset_is_rewritten_once() {
    let mut session = fixture(&[("resistor-body", BODY, "allowed")], library(&[BODY]));
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    let mut entries = unzip(&encode_packed(session.snapshot().unwrap()).unwrap());
    let mut manifest: Json = serde_json::from_slice(&entries["manifest.json"]).unwrap();
    let assets = manifest["assets"].as_array_mut().unwrap();
    assets.push(json!({"path":asset(TALL),"size_bytes":TALL.len(),"sha256":format!("{:x}", Sha256::digest(TALL))}));
    assets.sort_by_key(|entry| entry["path"].as_str().unwrap().to_owned());
    entries.insert("manifest.json".into(), serde_json::to_vec(&manifest).unwrap());
    entries.insert(asset(TALL), TALL.to_vec());
    let opened = decode_packed(&zip(&entries)).unwrap();
    assert!(opened.needs_manifest);
    assert_eq!(opened.project.asset_payload(&asset(TALL)), None);
    assert!(!has_current_write_formats(&opened.documents, &opened.project), "the original documents still carry the orphan");
}

/// With Embed already the default, a part placed later with a new model embeds that model's
/// bytes in the same edit, so the project reopens with them after the library is gone.
#[test]
fn a_model_pinned_under_an_embed_default_is_embedded() {
    let models: &[(&str, &[u8], &str)] = &[("resistor-body", BODY, "allowed"), ("resistor-tall", TALL, "allowed")];
    let mut session = unplaced(models, library(&[BODY, TALL]), Arc::default());
    place(&mut session, models, 0);
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    place(&mut session, models, 1);
    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(native.get(&asset(TALL)).map(Vec::as_slice), Some(TALL), "the new model was not embedded");
    assert_eq!(session.inspect()["project"]["model_storage"], json!({"default":"embed"}));
    let reopened = decode_documents(&native).unwrap();
    assert_eq!(reopened.asset_payload(&asset(TALL)), Some(TALL));
    assert_eq!(reopened.asset_payload(&asset(BODY)), Some(BODY));
}

/// A model pinned under an Embed default that cannot be embedded (its record forbids it, or no
/// library holds its bytes) keeps its Embed setting without bytes. The placement is not refused:
/// it reports the model and the reason, and the next change no longer does.
#[test]
fn a_model_pinned_under_an_embed_default_that_cannot_be_embedded_is_reported() {
    for (redistribution, held, reason) in
        [("not_allowed", library(&[BODY, TALL]), "redistribution: not_allowed"), ("allowed", library(&[BODY]), "bytes are unavailable")]
    {
        let models: &[(&str, &[u8], &str)] = &[("resistor-body", BODY, "allowed"), ("resistor-tall", TALL, redistribution)];
        let mut session = unplaced(models, held, Arc::default());
        place(&mut session, models, 0);
        try_set(&mut session, json!({"default":"embed"})).unwrap();
        place(&mut session, models, 1);
        assert_eq!(session.inspect()["project"]["model_storage"], json!({"default":"embed"}), "{redistribution}");
        let notices = session.model_notices();
        assert_eq!(notices.len(), 1, "{redistribution}");
        assert_eq!(notices[0]["code"], "model_not_embedded");
        assert_eq!(notices[0]["model"], json!({"library":"parts-demo","id":"resistor-tall","revision":1}));
        assert!(notices[0]["reason"].as_str().unwrap().starts_with(reason), "{}", notices[0]);
        let native = encode_documents(session.snapshot().unwrap()).unwrap();
        assert!(!native.contains_key(&asset(TALL)));
        assert_eq!(encode_documents(decode_documents(&native).unwrap()).unwrap(), native);
        let symbol = session.snapshot().unwrap().sheets[0].symbols[0].id();
        apply(&mut session, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R99"}));
        assert!(session.model_notices().is_empty(), "a later edit repeated the warning");
    }
}

/// Records that share one SHA-256 read the library once: later records reuse the bytes the same
/// edit already added.
#[test]
fn records_sharing_bytes_read_the_library_once() {
    let models: &[(&str, &[u8], &str)] = &[("resistor-body", BODY, "allowed"), ("resistor-twin", BODY, "allowed")];
    let reads = Arc::new(AtomicUsize::new(0));
    let mut session = unplaced(models, library(&[BODY]), reads.clone());
    place(&mut session, models, 0);
    place(&mut session, models, 1);
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(native.keys().filter(|path| path.starts_with("assets/")).count(), 1);
}

/// A choice for a model whose last part was deleted can still be removed with `mode: null`;
/// a new Link or Embed choice still needs a placed part.
#[test]
fn a_choice_outliving_its_part_can_be_removed() {
    let mut session = fixture(&[("resistor-body", BODY, "allowed"), ("resistor-tall", TALL, "allowed")], library(&[BODY, TALL]));
    let tall = json!({"library":"parts-demo","id":"resistor-tall","revision":1});
    try_set(&mut session, json!({"models":[{"model":tall,"mode":"embed"}]})).unwrap();
    let symbol = session.snapshot().unwrap().sheets[0].symbols.iter().max_by_key(|symbol| symbol.position.x_nm).unwrap().id();
    apply(&mut session, crate::DELETE_SYMBOL, json!({"symbol":symbol}));
    assert!(session.snapshot().unwrap().pinned_models().keys().all(|reference| reference.id != "resistor-tall"));
    let error = try_set(&mut session, json!({"models":[{"model":tall,"mode":"link"}]})).unwrap_err();
    assert!(error.contains("no placed part pins"), "{error}");
    try_set(&mut session, json!({"models":[{"model":tall,"mode":null}]})).unwrap();
    assert!(session.inspect()["project"].get("model_storage").is_none());
}

/// The setting and model assets need project/72; an older header, project/71 included, refuses
/// them, and a stored
/// choice equal to the default is not canonical.
#[test]
fn model_storage_is_gated_to_project_72() {
    let mut session = fixture(&[("resistor-body", BODY, "allowed")], library(&[BODY]));
    let linked = encode_documents(session.snapshot().unwrap()).unwrap();
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    let entry = String::from_utf8(native[ENTRY_POINT].clone()).unwrap();

    for format in [MODEL_FORMAT, SIMULATION_FORMAT] {
        let mut older = native.clone();
        older.insert(ENTRY_POINT.into(), entry.replacen(STORAGE_FORMAT, format, 1).into_bytes());
        let error = decode_documents(&older).unwrap_err();
        assert!(error.contains("model_storage") && error.contains(format), "{error}");
    }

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

/// An edit that pins no new model keeps every existing choice, even for an Embed model whose
/// bytes went missing and that no library holds now.
#[test]
fn an_edit_that_pins_nothing_new_keeps_existing_choices() {
    let mut session = fixture(&[("resistor-body", BODY, "allowed")], library(&[BODY]));
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    let mut native = encode_documents(session.snapshot().unwrap()).unwrap();
    native.remove(&asset(BODY));
    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    session.open_snapshot(decode_documents(&native).unwrap());
    let symbol = session.snapshot().unwrap().sheets[0].symbols[0].id();
    apply(&mut session, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R99"}));
    assert_eq!(session.inspect()["project"]["model_storage"], json!({"default":"embed"}));
}

/// Bytes of a model that no placed part pins any more are dropped before a new model is
/// embedded, so they never count against the total for embedded models.
#[test]
fn bytes_no_part_uses_are_dropped_before_a_new_model_is_embedded() {
    let models: &[(&str, &[u8], &str)] =
        &[("resistor-body", BODY, "allowed"), ("resistor-tall", TALL, "allowed"), ("resistor-wide", WIDE, "allowed")];
    let mut session = unplaced(models, library(&[BODY, TALL, WIDE]), Arc::default());
    place(&mut session, models, 0);
    place(&mut session, models, 1);
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    let symbol = session.snapshot().unwrap().sheets[0].symbols.iter().max_by_key(|symbol| symbol.position.x_nm).unwrap().id();
    apply(&mut session, crate::DELETE_SYMBOL, json!({"symbol":symbol}));
    place(&mut session, models, 2);
    let snapshot = session.snapshot().unwrap();
    assert_eq!(snapshot.asset_payload(&asset(TALL)), None, "unused bytes still count against the total");
    assert_eq!(snapshot.asset_payload(&asset(WIDE)), Some(WIDE));
    assert_eq!(snapshot.asset_payload(&asset(BODY)), Some(BODY));
}

/// A restricted model that shares its bytes with an embedded one is still reported: the shared
/// bytes never stand in for the record's own permission.
#[test]
fn a_restricted_model_sharing_embedded_bytes_is_reported() {
    let models: &[(&str, &[u8], &str)] = &[("resistor-body", BODY, "allowed"), ("resistor-copy", BODY, "not_allowed")];
    let mut session = unplaced(models, library(&[BODY]), Arc::default());
    place(&mut session, models, 0);
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    place(&mut session, models, 1);
    assert_eq!(session.inspect()["project"]["model_storage"], json!({"default":"embed"}));
    let reported: Vec<_> = session.model_notices().iter().map(|notice| (notice["model"]["id"].clone(), notice["reason"].clone())).collect();
    assert_eq!(reported, [(json!("resistor-copy"), json!("redistribution: not_allowed"))]);
}

/// A placement is never refused for its model, even when the project already keeps the most
/// model choices: a new model that cannot be embedded then keeps its Embed setting without
/// bytes, as after an open, and the stored choices stay within the limit.
#[test]
fn a_placement_at_the_choice_limit_is_not_refused_for_its_model() {
    let models: &[(&str, &[u8], &str)] = &[("resistor-body", BODY, "allowed"), ("resistor-copy", BODY, "not_allowed")];
    let mut session = unplaced(models, library(&[BODY]), Arc::default());
    place(&mut session, models, 0);
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    let mut native = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut project: Json = serde_json::from_slice(&native["project.json"]).unwrap();
    let stale: Vec<Json> = (0..crate::part_instances::model_storage::MAX_MODEL_CHOICES)
        .map(|index| json!({"library":"stale","id":format!("m{index:04}"),"revision":1,"mode":"link"}))
        .collect();
    project["model_storage"]["models"] = json!(stale);
    native.insert("project.json".into(), project.to_string().into_bytes());
    session.open_snapshot(decode_documents(&native).unwrap());
    place(&mut session, models, 1);
    let storage = &session.inspect()["project"]["model_storage"];
    assert_eq!(storage["models"].as_array().unwrap().len(), crate::part_instances::model_storage::MAX_MODEL_CHOICES);
    assert!(storage["models"].as_array().unwrap().iter().all(|choice| choice["library"] == "stale"));
}

/// Bytes that only a restricted model in Embed uses are dropped before a new model is embedded,
/// so they never count against the total.
#[test]
fn bytes_only_a_restricted_model_uses_are_dropped() {
    let models: &[(&str, &[u8], &str)] =
        &[("resistor-body", BODY, "allowed"), ("resistor-copy", BODY, "not_allowed"), ("resistor-tall", TALL, "allowed")];
    let mut session = unplaced(models, library(&[BODY, TALL]), Arc::default());
    place(&mut session, models, 0);
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    place(&mut session, models, 1);
    let symbol = session.snapshot().unwrap().sheets[0].symbols.iter().min_by_key(|symbol| symbol.position.x_nm).unwrap().id();
    apply(&mut session, crate::DELETE_SYMBOL, json!({"symbol":symbol}));
    place(&mut session, models, 2);
    let snapshot = session.snapshot().unwrap();
    assert_eq!(snapshot.asset_payload(&asset(BODY)), None, "bytes only a restricted model uses were kept");
    assert_eq!(snapshot.asset_payload(&asset(TALL)), Some(TALL));
}

/// Place the built-in voltage source and give it its own source settings, which need
/// project/71 or newer. Returns the settings as stored.
fn add_simulation_source(session: &mut Session) -> crate::schematic::source::SourceSettings {
    use crate::schematic::source::{VoltageSource, Wave};
    let source = session.libraries.latest_symbol("simulation", "voltage-source").unwrap();
    let params = json!({"library":"simulation","definition":"voltage-source","definition_revision":source.revision(),
        "definition_digest":sources::symbol_digest(&source).unwrap(),"x_nm":0,"y_nm":20_000_000});
    apply(session, crate::PLACE_SYMBOL, params);
    let symbol = session.project().unwrap().symbols().last().unwrap().id().to_string();
    let settings = VoltageSource { dc: 3.0, ac: 0.0, phase_deg: 0.0, wave: Wave::Constant };
    apply(session, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"simulation_source":settings}));
    simulation_sources(session.project().unwrap())[0]
}

/// The simulation source settings of every placed part, in project order.
fn simulation_sources(project: &crate::Project) -> Vec<crate::schematic::source::SourceSettings> {
    project.components().filter_map(|part| part.simulation_source).collect()
}

/// A project with simulation source settings and no model storage setting stays project/71:
/// it reopens with its settings, and an unchanged save writes the same bytes.
#[test]
fn a_simulation_only_project_stays_project_71() {
    let mut session = fixture(&[("resistor-body", BODY, "allowed")], library(&[BODY]));
    let settings = add_simulation_source(&mut session);
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&native[ENTRY_POINT]).as_deref(), Some(SIMULATION_FORMAT));
    assert!(!String::from_utf8_lossy(&native[ENTRY_POINT]).contains("model_storage"));
    assert!(!native.keys().any(|path| path.starts_with("assets/")));

    let reopened = decode_documents(&native).unwrap();
    assert_eq!(simulation_sources(&reopened), vec![settings]);
    assert!(has_current_write_formats(&native, &reopened));
    assert_eq!(encode_documents(reopened).unwrap(), native);
}

/// Simulation source settings and embedded models save together under project/72 and
/// container/4, reopen offline with both, and an unchanged save writes the same bytes.
#[test]
fn simulation_sources_and_embedded_models_save_and_reopen_together() {
    let mut session = fixture(&[("resistor-body", BODY, "allowed")], library(&[BODY]));
    let settings = add_simulation_source(&mut session);
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&native[ENTRY_POINT]).as_deref(), Some(STORAGE_FORMAT));
    assert_eq!(native.get(&asset(BODY)).map(Vec::as_slice), Some(BODY));

    let reopened = decode_documents(&native).unwrap();
    assert_eq!(reopened.asset_payload(&asset(BODY)), Some(BODY));
    assert_eq!(simulation_sources(&reopened), vec![settings]);
    assert!(has_current_write_formats(&native, &reopened));
    assert_eq!(encode_documents(reopened).unwrap(), native);

    let packed = encode_packed(session.snapshot().unwrap()).unwrap();
    let manifest: Json = serde_json::from_slice(&unzip(&packed)["manifest.json"]).unwrap();
    assert_eq!(manifest["format"], "pcbcraft-container/4");
    let unpacked = decode_packed(&packed).unwrap();
    assert_eq!(unpacked.documents, native);
    assert_eq!(simulation_sources(&unpacked.project), vec![settings]);
    assert_eq!(encode_packed(unpacked.project).unwrap(), packed);
    session
        .apply(crate::net_labels::ADD, &json!({"name":"${PROJECTNAME}","style":"local","x_nm":0,"y_nm":0,"expected_revision":session.revision()}))
        .unwrap();
    let with_expression = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&with_expression[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/73"));
    let reopened = decode_documents(&with_expression).unwrap();
    assert_eq!(reopened.asset_payload(&asset(BODY)), Some(BODY));
    assert_eq!(simulation_sources(&reopened), vec![settings]);
    assert_eq!(reopened.net_labels()[0].name, "${PROJECTNAME}");
    assert_eq!(encode_documents(reopened).unwrap(), with_expression);
}

/// One copy deletes the only part using an embedded model, which drops its bytes; the other
/// places a second part using that model. The merged project keeps the second part with its
/// embedded bytes. When the other copy edits something else instead, no part uses the model and
/// the merged project carries no bytes for it.
#[test]
fn a_merge_keeps_embedded_bytes_for_a_surviving_part() {
    let models: &[(&str, &[u8], &str)] = &[("resistor-body", BODY, "allowed")];
    let mut session = fixture(models, library(&[BODY]));
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    let start = session.snapshot().unwrap();
    let base = encode_documents(start.clone()).unwrap();
    let mut edit = |change: &dyn Fn(&mut Session)| {
        session.open_snapshot(start.clone());
        change(&mut session);
        encode_documents(session.snapshot().unwrap()).unwrap()
    };
    let ours = edit(&|session| {
        let symbol = session.project().unwrap().symbols()[0].id();
        apply(session, crate::DELETE_SYMBOL, json!({"symbol":symbol}));
    });
    let theirs = edit(&|session| place(session, models, 0));
    let unrelated = edit(&|session| apply(session, crate::parameters::SET, json!({"scope":"project","name":"Revision","value":"B"})));
    assert!(!ours.contains_key(&asset(BODY)) && theirs.contains_key(&asset(BODY)));

    let merged = crate::project_merge::merge(&base, &ours, &theirs, None).unwrap();
    assert_eq!(merged.documents.get(&asset(BODY)).map(Vec::as_slice), Some(BODY));
    let project = decode_documents(&merged.documents).unwrap();
    assert_eq!(project.components().count(), 1);
    assert_eq!(project.asset_payload(&asset(BODY)), Some(BODY));

    let merged = crate::project_merge::merge(&base, &ours, &unrelated, None).unwrap();
    assert!(!merged.documents.keys().any(|path| path.starts_with("assets/")), "{:?}", merged.documents.keys().collect::<Vec<_>>());
}

/// One copy switches every model to Link, which drops the embedded bytes, and the other edits only
/// a project parameter. The merged project links every model and carries no model bytes, which its
/// format would refuse, instead of restoring them from the other copy.
#[test]
fn a_merge_after_a_switch_to_link_carries_no_model_bytes() {
    let models: &[(&str, &[u8], &str)] = &[("resistor-body", BODY, "allowed")];
    let mut session = fixture(models, library(&[BODY]));
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    let start = session.snapshot().unwrap();
    let base = encode_documents(start.clone()).unwrap();
    let mut edit = |change: &dyn Fn(&mut Session)| {
        session.open_snapshot(start.clone());
        change(&mut session);
        encode_documents(session.snapshot().unwrap()).unwrap()
    };
    let ours = edit(&|session| try_set(session, json!({"default":"link"})).unwrap());
    let theirs = edit(&|session| apply(session, crate::parameters::SET, json!({"scope":"project","name":"Revision","value":"B"})));
    assert!(base.contains_key(&asset(BODY)) && !ours.contains_key(&asset(BODY)) && theirs.contains_key(&asset(BODY)));

    for (ours, theirs) in [(&ours, &theirs), (&theirs, &ours)] {
        let merged = crate::project_merge::merge(&base, ours, theirs, None).unwrap();
        assert!(!merged.documents.keys().any(|path| path.starts_with("assets/")), "{:?}", merged.documents.keys().collect::<Vec<_>>());
        let project = decode_documents(&merged.documents).unwrap();
        assert!(project.model_storage().is_default());
        assert_eq!(project.resolve_text(None, "${REVISION}").text, "B");
    }
}

#[test]
fn clipboard_keeps_packaged_step_on_unassigned_variant() {
    use crate::board::footprint_assets::{Storage, default_step};
    const BINARY_STEP: &[u8] = b"ISO-10303-21;\n/* \xff */\nEND-ISO-10303-21;\n";
    let mut source = super::fixture(false);
    let params = placement(&source, true);
    apply(&mut source, PLACE_PART, params);
    let mut snapshot = source.snapshot().unwrap();
    let project = Arc::make_mut(&mut snapshot);
    let part = Arc::make_mut(&mut project.components).values_mut().next().unwrap().part.as_mut().unwrap();
    let resolved = Arc::make_mut(&mut part.resolved);
    let mut alternate = (*resolved.footprints["0603"]).clone();
    alternate.id = "alternate".into();
    alternate.format = crate::board::definition::CURRENT_FORMAT.into();
    let model = record("alternate", BINARY_STEP, "allowed");
    default_step::replace(&mut alternate.assets, &mut alternate.imported_body_models, Some((&model, None))).unwrap();
    alternate.assets[0].storage = Storage::Packaged;
    alternate.assets[0].path = asset(BINARY_STEP);
    let mut package = resolved.definition.packages["0603"].clone();
    package.footprint.id.clone_from(&alternate.id);
    package.name = "Alternate".into();
    Arc::make_mut(&mut resolved.definition).packages.insert("alternate".into(), package);
    resolved.footprints.insert("alternate".into(), Arc::new(alternate));
    Arc::make_mut(&mut project.asset_payloads).insert(asset(BINARY_STEP), Arc::from(BINARY_STEP));
    source.open_snapshot(snapshot);
    let symbol = source.project().unwrap().symbols()[0].id();
    let copied = source
        .execute(crate::clipboard::COPY, &json!({"items":{"symbols":[symbol],"wires":[],"net_labels":[]},"expected_revision":source.revision()}))
        .unwrap();
    let mut envelope: Json = serde_json::from_str(copied["clipboard"].as_str().unwrap()).unwrap();
    assert_eq!(envelope["format"], "pcbcraft-clipboard/16");
    envelope["format"] = json!("pcbcraft-clipboard/1");
    assert!(crate::clipboard::Fragment::from_text(&envelope.to_string()).is_err());
    envelope["format"] = json!("pcbcraft-clipboard/16");
    envelope["documents"][asset(BINARY_STEP)] = json!("duplicate");
    assert!(crate::clipboard::Fragment::from_text(&envelope.to_string()).is_err());
    let mut target = Session::default();
    target.apply("project.new", &json!({"create_board":false})).unwrap();
    apply(&mut target, crate::clipboard::PASTE, json!({"text":copied["clipboard"],"x_nm":0,"y_nm":0}));
    let docs = encode_documents(target.snapshot().unwrap()).unwrap();
    assert_eq!(docs.get(&asset(BINARY_STEP)).map(Vec::as_slice), Some(BINARY_STEP));
}
