use super::*;
use crate::library::{
    parts::{ModelRecord, UpAxis},
    sources::PREPARE_MODEL_IMPORT,
};
use serde_json::json;
use sha2::{Digest, Sha256};

/// A generated one-solid STEP box from the geometry crate's fixtures.
const BOX: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");

fn manifest() -> String {
    crate::authoring::publishing::new_library("workshop", "Workshop", "MIT").unwrap()
}

/// A destination holding the manifest and the given extra documents.
fn destination(extra: &Documents) -> NativeSource {
    let mut documents = extra.clone();
    documents.insert("library.json".into(), manifest());
    NativeSource::load(&documents).unwrap()
}

fn metadata(changes: serde_json::Value) -> serde_json::Value {
    let mut value = json!({"name":"Box body","license":"CC0-1.0","redistribution":"allowed",
        "source":{"kind":"original","reference":"pcbcraft","locator":"geometry fixtures"}});
    for (key, change) in changes.as_object().unwrap() {
        value[key] = change.clone();
    }
    value
}

fn prepare_box(source: &NativeSource, meta: serde_json::Value, latest: u32, base: Option<u32>, allow_older: bool) -> Result<Prepared, String> {
    prepare(BOX, &Metadata::parse(&meta)?, source, &manifest(), latest, base, allow_older)
}

/// A valid box gives an r1 record whose text round-trips through the codec, and one asset whose
/// path and record both carry the SHA-256 and size of the exact bytes.
#[test]
fn a_valid_step_file_prepares_an_r1_record_and_its_asset() {
    let prepared = prepare_box(&destination(&Documents::new()), metadata(json!({})), 0, None, false).unwrap();
    let sha = format!("{:x}", Sha256::digest(BOX));
    let (path, text) = prepared.documents().iter().next().unwrap();
    assert_eq!(prepared.documents().len(), 1);
    assert_eq!(path, "models/box-body-r1.json");
    let record = ModelRecord::read(text).unwrap();
    assert_eq!(&record, prepared.record());
    assert_eq!(record.encode().unwrap(), *text);
    assert_eq!((record.library.as_str(), record.id.as_str(), record.revision), ("workshop", "box-body", 1));
    assert_eq!((record.geometry.sha256.as_str(), record.geometry.size_bytes), (sha.as_str(), BOX.len() as u64));
    assert!(record.source_frame.is_none());
    let (asset, bytes) = prepared.asset().unwrap();
    assert_eq!(asset, format!("models/assets/{sha}.step"));
    assert_eq!(bytes, BOX);
    let inspected = prepared.inspect();
    assert_eq!(inspected["address"], json!({"library":"workshop","id":"box-body","revision":1}));
    assert_eq!(inspected["asset"], json!({"path":asset,"sha256":sha,"size_bytes":BOX.len()}));
    assert_eq!(inspected["saved"], false);
    assert_eq!(inspected["documents"][path], json!(text));
}

/// A Y-up file with an origin offset gets the canonical source frame; Z up and a zero offset are
/// the identity and are omitted.
#[test]
fn up_axis_and_offset_give_the_canonical_source_frame() {
    let source = destination(&Documents::new());
    let offset = json!({"x_nm":0,"y_nm":0,"z_nm":-350000});
    let framed = prepare_box(&source, metadata(json!({"up_axis":"y","origin_offset":offset})), 0, None, false).unwrap();
    let frame = framed.record().source_frame.unwrap();
    assert_eq!(frame.up_axis, Some(UpAxis::Y));
    assert_eq!(frame.origin_offset.map(|o| o.z_nm), Some(-350_000));
    assert!(framed.documents().values().next().unwrap().contains("\"up_axis\": \"y\""));
    let identity = metadata(json!({"up_axis":"z","origin_offset":{"x_nm":0,"y_nm":0,"z_nm":0}}));
    assert!(prepare_box(&source, identity, 0, None, false).unwrap().record().source_frame.is_none());
}

/// The size bound is checked before anything reads the bytes.
#[test]
fn empty_and_oversized_files_are_refused() {
    assert!(check_size(0).unwrap_err().contains("empty"));
    assert!(check_size(MAX_MODEL_BYTES as usize + 1).unwrap_err().contains("64 MiB"));
    check_size(1).unwrap();
    check_size(MAX_MODEL_BYTES as usize).unwrap();
    let source = destination(&Documents::new());
    let meta = Metadata::parse(&metadata(json!({}))).unwrap();
    assert!(prepare(&[], &meta, &source, &manifest(), 0, None, false).unwrap_err().contains("empty"));
}

/// Bytes that are not STEP, or a file with one refused solid beside a valid one, are refused and
/// the message names the geometry code and the first refused entity.
#[test]
fn unreadable_files_and_refused_solids_are_refused() {
    let source = destination(&Documents::new());
    let meta = Metadata::parse(&metadata(json!({}))).unwrap();
    let error = prepare(b"not a step file", &meta, &source, &manifest(), 0, None, false).unwrap_err();
    assert!(error.contains("model_unreadable"), "{error}");

    let text = String::from_utf8(BOX.to_vec()).unwrap().replace("\r\n", "\n");
    let footer = "ENDSEC;\nEND-ISO-10303-21;";
    let spliced = text.replacen("('box',(#159,#167", "('box',(#159,#900,#167", 1).replacen(
        footer,
        &format!("#900=SHELL_BASED_SURFACE_MODEL('',(#901));\n#901=CLOSED_SHELL('',());\n{footer}"),
        1,
    );
    assert!(spliced.contains("#159,#900,#167") && spliced.contains("#901=CLOSED_SHELL"));
    let error = prepare(spliced.as_bytes(), &meta, &source, &manifest(), 0, None, false).unwrap_err();
    assert!(error.contains("unreadable") && error.contains("#900"), "{error}");
}

/// A pin cut at an angle, whose elliptic edge has no closed-form curve on its side, is imported: the
/// 3D views can show it, though the exact reader refuses it.
#[test]
fn a_file_the_3d_views_can_show_is_imported() {
    let pin: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step-fitted/slanted_pin.step");
    assert_eq!(pcbcraft_geometry::read_step(pin).unwrap().refused.len(), 1);
    let meta = Metadata::parse(&metadata(json!({}))).unwrap();
    let prepared = prepare(pin, &meta, &destination(&Documents::new()), &manifest(), 0, None, false).unwrap();
    assert_eq!(prepared.record().geometry.size_bytes, pin.len() as u64);
}

/// Metadata is required and checked: redistribution and source have no default, text and IDs
/// follow the record rules, and frame values stay within their bounds.
#[test]
fn missing_or_invalid_metadata_is_refused() {
    let source = destination(&Documents::new());
    let mut missing = metadata(json!({}));
    missing.as_object_mut().unwrap().remove("redistribution");
    let mut no_source = metadata(json!({}));
    no_source.as_object_mut().unwrap().remove("source");
    for meta in [
        missing,
        no_source,
        metadata(json!({"redistribution":"maybe"})),
        metadata(json!({"name":" padded"})),
        metadata(json!({"license":""})),
        metadata(json!({"id":"Bad ID"})),
        metadata(json!({"up_axis":"x"})),
        metadata(json!({"origin_offset":{"x_nm":100_000_001,"y_nm":0,"z_nm":0}})),
        metadata(json!({"source":{"kind":"","reference":"r","locator":"l"}})),
        metadata(json!({"unit":"mm"})),
    ] {
        assert!(prepare_box(&source, meta.clone(), 0, None, false).is_err(), "{meta}");
    }
}

/// A new ID starts at r1; the next import of the same ID is r2 when based on r1, and an import
/// not based on the latest revision needs `allow_older`. Identical content is refused.
#[test]
fn revisions_follow_the_shared_publication_rules() {
    let first = prepare_box(&destination(&Documents::new()), metadata(json!({"id":"box"})), 0, None, false).unwrap();
    let published = destination(first.documents());
    let changed = metadata(json!({"id":"box","redistribution":"unknown"}));
    let error = prepare_box(&published, changed.clone(), 1, None, false).unwrap_err();
    assert!(error.contains("already has revision 1") && error.contains("`base_revision: 1`") && error.contains("revision 2"), "{error}");
    // A stale base names both revisions.
    let parsed = Metadata::parse(&changed).unwrap();
    let error = check_revision(&parsed, "workshop", 3, Some(2), false).unwrap_err();
    assert!(error.contains("`base_revision` 2 is older than revision 3") && error.contains("`base_revision: 3`"), "{error}");
    assert_eq!(check_revision(&parsed, "workshop", 3, Some(3), false), Ok(()));
    assert_eq!(check_revision(&parsed, "workshop", 3, None, true), Ok(()));
    let second = prepare_box(&published, changed.clone(), 1, Some(1), false).unwrap();
    assert_eq!(second.record().revision, 2);
    assert_eq!(second.documents().keys().next().unwrap(), "models/box-body-r2.json");
    assert_eq!(prepare_box(&published, changed, 1, None, true).unwrap().record().revision, 2);
    let error = prepare_box(&published, metadata(json!({"id":"box"})), 1, Some(1), false).unwrap_err();
    assert!(error.contains("already published as r1"), "{error}");
}

/// An ID derived from the name never silently becomes a new revision of an existing model.
#[test]
fn a_derived_id_that_already_exists_is_refused() {
    let first = prepare_box(&destination(&Documents::new()), metadata(json!({})), 0, None, false).unwrap();
    let published = destination(first.documents());
    let error = prepare_box(&published, metadata(json!({"license":"MIT"})), 1, Some(1), false).unwrap_err();
    assert!(error.contains("box-body") && error.contains("`id`"), "{error}");
}

/// The shared command returns the address, record document and asset identity, never the bytes,
/// and changes no project or catalog. It is headless-only, so an open editor never reads STEP on
/// its loop.
#[test]
fn the_prepare_command_returns_the_record_and_asset_without_the_bytes() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let mut session = crate::Session::default();
    let before = session.libraries().inspect();
    let encoded = STANDARD.encode(BOX);
    let params = json!({"documents":{"library.json":manifest()},"metadata":metadata(json!({})),"step_base64":encoded});
    let result = session.execute(PREPARE_MODEL_IMPORT, &params).unwrap();
    let sha = format!("{:x}", Sha256::digest(BOX));
    assert_eq!(result["address"], json!({"library":"workshop","id":"box-body","revision":1}));
    assert_eq!(result["asset"], json!({"path":format!("models/assets/{sha}.step"),"sha256":sha,"size_bytes":BOX.len()}));
    assert_eq!(result["saved"], false);
    let record = ModelRecord::read(result["documents"]["models/box-body-r1.json"].as_str().unwrap()).unwrap();
    assert_eq!(record.geometry.sha256, sha);
    assert!(!result.to_string().contains(&encoded[..64]));
    assert_eq!(session.libraries().inspect(), before);
    assert!(crate::headless_only(PREPARE_MODEL_IMPORT));

    let mut invalid = params.clone();
    invalid["step_base64"] = json!("not base64!");
    assert_eq!(session.execute(PREPARE_MODEL_IMPORT, &invalid).unwrap_err().code(), crate::error_codes::ErrorCode::InvalidParams);
    let mut path = params;
    path["path"] = json!("/tmp/box.step");
    assert!(session.execute(PREPARE_MODEL_IMPORT, &path).is_err());
}

/// Inline STEP is capped at 8 MiB so the escaped frame fits the 16 MiB transports; the refusal
/// names the desktop command for larger files.
#[test]
fn inline_step_is_capped_at_8_mib() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let at_limit = STANDARD.encode(vec![0_u8; MAX_TRANSPORT_BYTES]);
    assert_eq!(decode_inline(&at_limit).unwrap().len(), MAX_TRANSPORT_BYTES);
    let over = STANDARD.encode(vec![0_u8; MAX_TRANSPORT_BYTES + 1]);
    assert!(decode_inline(&over).unwrap_err().contains("app.library_import_model"));
    let mut session = crate::Session::default();
    let params = json!({"documents":{"library.json":manifest()},"metadata":metadata(json!({})),"step_base64":over});
    let error = session.execute(PREPARE_MODEL_IMPORT, &params).unwrap_err();
    assert!(error.to_string().contains("app.library_import_model"), "{error}");
}
