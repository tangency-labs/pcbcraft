//! Folder and packed storage coverage for feature-gated pinned 3D model records (`pcbcraft-project/70`),
//! including projects that also carry assembly variants and unmanaged `variants/` paths.

use crate::{in_place, load, open, preview, save};
use pcbcraft_engine::{
    CREATE_VARIANT, DELETE_SYMBOL, DELETE_VARIANT, Session,
    library::{parts::ModelRecord, sources},
    part_instances::PLACE_PART,
    persistence::{
        CURRENT_PROJECT_FORMAT, ENTRY_POINT, Encoding, VARIANT_PROJECT_FORMAT, decode_packed, document_format, encode_documents,
        encode_packed_documents,
    },
};
use serde_json::{Value, json};
use std::{fs, path::Path};

const MODEL_PATH: &str = "library/models/parts-demo/resistor-body.r1.json";
const MODEL_FORMAT: &str = "pcbcraft-project/70";
const LITE: &str = "00000000-0000-0000-0000-000000000086";

/// Build a synthetic native-parts library source with a `pcbcraft-part/7` model binding and an
/// optional loaded `pcbcraft-model/1` record.
fn bound_session(with_record: bool) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Model board","create_board":true})).unwrap();
    let mut docs: sources::Documents = [
        ("library.json", include_str!("../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text.into()))
    .collect();
    let mut part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["format"] = json!(pcbcraft_engine::library::parts::BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({
        "kind": "library",
        "definition": {"library": "parts-demo", "id": "resistor-body", "revision": 1},
        "alignment": {"rotation_mdeg": {"x": 0, "y": 0, "z": 90000}}
    });
    docs.insert("parts/resistor.json".into(), part.to_string());
    if with_record {
        let record: ModelRecord = serde_json::from_value(json!({
            "format": "pcbcraft-model/1",
            "library": "parts-demo",
            "id": "resistor-body",
            "revision": 1,
            "name": "Resistor body",
            "license": "CC0-1.0",
            "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
            "redistribution": "allowed",
            "geometry": {"kind": "step", "sha256": "b".repeat(64), "size_bytes": 4096}
        }))
        .unwrap();
        docs.insert("models/resistor-body.json".into(), record.encode().unwrap());
    }
    let loaded = session.execute(sources::LOAD, &json!({"source":"native-parts","documents":docs})).unwrap();
    assert_eq!(loaded.as_array().unwrap().iter().find(|s| s["source"] == "native-parts").unwrap()["problems"], json!([]));
    let reference = pcbcraft_engine::library::parts::Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let resolved = session.libraries().resolve_part(&reference).unwrap();
    let params = json!({
        "library": "parts-demo",
        "definition": "resistor",
        "definition_revision": 1,
        "definition_digest": sources::part_digest(resolved),
        "x_nm": 0,
        "y_nm": 0,
        "expected_revision": session.revision()
    });
    session.apply(PLACE_PART, &params).unwrap();
    session
}

/// Replace the entry-point format tag while keeping every other byte in `documents`.
fn replace_entry_format(documents: &pcbcraft_engine::persistence::Documents, from: &str, to: &str) -> pcbcraft_engine::persistence::Documents {
    let mut edited = documents.clone();
    let entry = String::from_utf8(documents[ENTRY_POINT].clone()).unwrap();
    assert!(entry.contains(from), "{entry}");
    edited.insert(ENTRY_POINT.into(), entry.replacen(from, to, 1).into_bytes());
    edited
}

/// Write a raw document map directly to a folder on disk for read-gate refusal tests.
fn write_raw_folder(root: &Path, documents: &pcbcraft_engine::persistence::Documents) {
    for (relative, bytes) in documents {
        let target = root.join(relative);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, bytes).unwrap();
    }
}

/// Folder and packed saves write `pcbcraft-project/70` only when a model record is pinned, keep
/// `pcbcraft-project/68` and `pcbcraft-project/69` for unpinned bindings, combine pinned models
/// with assembly variants (preserving unmanaged `variants/` paths until the first variant save),
/// and refuse `library/models/...` under older project headers in both formats.
#[test]
fn pinned_model_folder_and_packed_saves_with_variants() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Pinned model without assembly variants: folder + packed save use project/70, and
    //    `variants/` remains unowned until the project actually creates a variant.
    let mut session = bound_session(true);
    let model_only = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&model_only[ENTRY_POINT]).as_deref(), Some(MODEL_FORMAT));
    assert!(model_only.contains_key(MODEL_PATH));

    let folder = dir.path().join("model-folder");
    save(&folder, None, &model_only, &mut |_| Ok(())).unwrap();
    assert_eq!(load(&folder).unwrap(), model_only);
    assert_eq!(encode_documents(open(&folder).unwrap()).unwrap(), model_only);

    let archive = dir.path().join("model-only.pc");
    let (_, baseline) = in_place::create(session.snapshot().unwrap(), None, archive.clone(), Encoding::Zip, false).unwrap();
    assert_eq!(baseline.documents(), Some(&model_only));
    let (reopened_packed, opened_baseline) = in_place::open(&archive).unwrap();
    assert!(!opened_baseline.needs_upgrade());
    assert_eq!(encode_documents(reopened_packed).unwrap(), model_only);

    // Unmanaged `variants/` paths stay untouched while project/70 has no assembly variants, and
    // adding the first variant refuses to clobber an unregistered variant filename.
    session.apply(CREATE_VARIANT, &json!({"variant":LITE,"name":"Lite","expected_revision":session.revision()})).unwrap();
    let with_variant = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&with_variant[ENTRY_POINT]).as_deref(), Some(MODEL_FORMAT));
    assert!(with_variant.contains_key(MODEL_PATH));
    assert!(with_variant.contains_key(&format!("variants/{LITE}.json")));

    let variants_dir = folder.join("variants");
    fs::create_dir(&variants_dir).unwrap();
    let unmanaged = variants_dir.join(format!("{LITE}.json"));
    fs::write(&unmanaged, b"unmanaged").unwrap();
    assert!(open(&folder).unwrap().assembly_variants().is_empty());
    assert!(preview(&folder).is_ok());
    let collision = save(&folder, Some(&model_only), &with_variant, &mut |_| Ok(())).unwrap_err();
    assert!(collision.contains("variants"), "{collision}");
    fs::rename(&unmanaged, variants_dir.join("README.md")).unwrap();

    // 2. Pinned model WITH assembly variants: folder and packed saves both preserve variants and
    //    pinned models, and a stray unlisted variant file is refused once variants are owned.
    save(&folder, Some(&model_only), &with_variant, &mut |_| Ok(())).unwrap();
    assert_eq!(load(&folder).unwrap(), with_variant);
    let reopened = open(&folder).unwrap();
    assert_eq!(reopened.assembly_variants().len(), 1);
    assert_eq!(encode_documents(reopened).unwrap(), with_variant);
    assert_eq!(fs::read(variants_dir.join("README.md")).unwrap(), b"unmanaged");

    let stray = variants_dir.join("00000000-0000-0000-0000-000000000087.json");
    fs::write(&stray, &with_variant[&format!("variants/{LITE}.json")]).unwrap();
    assert!(open(&folder).unwrap_err().contains("00000000-0000-0000-0000-000000000087.json"));
    assert!(preview(&folder).unwrap_err().contains("00000000-0000-0000-0000-000000000087.json"));
    fs::remove_file(&stray).unwrap();

    let variant_archive = dir.path().join("model-and-variant.pc");
    let (_, packed_baseline) = in_place::create(session.snapshot().unwrap(), None, variant_archive.clone(), Encoding::Zip, true).unwrap();
    assert_eq!(packed_baseline.documents(), Some(&with_variant));
    let (reopened_packed, opened_baseline) = in_place::open(&variant_archive).unwrap();
    assert!(!opened_baseline.needs_upgrade());
    assert_eq!(reopened_packed.assembly_variants().len(), 1);
    assert_eq!(encode_documents(reopened_packed).unwrap(), with_variant);

    // Deleting the part while keeping the variant drops the pinned model and returns to project/69.
    let symbol = session.project().unwrap().symbols()[0].id();
    session.apply(DELETE_SYMBOL, &json!({"symbol":symbol,"expected_revision":session.revision()})).unwrap();
    let variant_only = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&variant_only[ENTRY_POINT]).as_deref(), Some(VARIANT_PROJECT_FORMAT));
    save(&folder, Some(&with_variant), &variant_only, &mut |_| Ok(())).unwrap();
    assert_eq!(load(&folder).unwrap(), variant_only);
    assert!(!folder.join(MODEL_PATH).exists());
    assert_eq!(open(&folder).unwrap().assembly_variants().len(), 1);

    // 3. Model binding WITHOUT a pinned record keeps project/68 (and project/69 with variants) in
    //    both folder and packed saves.
    let mut unpinned = bound_session(false);
    let unpinned_docs = encode_documents(unpinned.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&unpinned_docs[ENTRY_POINT]).as_deref(), Some(CURRENT_PROJECT_FORMAT));
    assert!(!unpinned_docs.contains_key(MODEL_PATH));
    let unpinned_folder = dir.path().join("unpinned-folder");
    save(&unpinned_folder, None, &unpinned_docs, &mut |_| Ok(())).unwrap();
    assert_eq!(load(&unpinned_folder).unwrap(), unpinned_docs);
    let unpinned_archive = dir.path().join("unpinned.pc");
    in_place::create(unpinned.snapshot().unwrap(), None, unpinned_archive.clone(), Encoding::Zip, false).unwrap();
    assert_eq!(decode_packed(&fs::read(&unpinned_archive).unwrap()).unwrap().documents, unpinned_docs);

    unpinned.apply(CREATE_VARIANT, &json!({"variant":LITE,"name":"Lite","expected_revision":unpinned.revision()})).unwrap();
    let unpinned_variant_docs = encode_documents(unpinned.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&unpinned_variant_docs[ENTRY_POINT]).as_deref(), Some(VARIANT_PROJECT_FORMAT));
    save(&unpinned_folder, Some(&unpinned_docs), &unpinned_variant_docs, &mut |_| Ok(())).unwrap();
    assert_eq!(load(&unpinned_folder).unwrap(), unpinned_variant_docs);
    let unpinned_variant_archive = dir.path().join("unpinned-variant.pc");
    in_place::create(unpinned.snapshot().unwrap(), None, unpinned_variant_archive.clone(), Encoding::Zip, false).unwrap();
    assert_eq!(decode_packed(&fs::read(&unpinned_variant_archive).unwrap()).unwrap().documents, unpinned_variant_docs);

    // Deleting the variant restores project/68 cleanly.
    unpinned.apply(DELETE_VARIANT, &json!({"variant":LITE,"expected_revision":unpinned.revision()})).unwrap();
    let restored = encode_documents(unpinned.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&restored[ENTRY_POINT]).as_deref(), Some(CURRENT_PROJECT_FORMAT));
    save(&unpinned_folder, Some(&unpinned_variant_docs), &restored, &mut |_| Ok(())).unwrap();
    assert_eq!(load(&unpinned_folder).unwrap(), restored);

    // 4. Read gate on BOTH folder open and packed open: project/68 and project/69 refuse
    //    `library/models/...`.
    for (name, downgraded) in [
        ("bad-68", replace_entry_format(&model_only, MODEL_FORMAT, CURRENT_PROJECT_FORMAT)),
        ("bad-69", replace_entry_format(&with_variant, MODEL_FORMAT, VARIANT_PROJECT_FORMAT)),
    ] {
        let bad_folder = dir.path().join(name);
        write_raw_folder(&bad_folder, &downgraded);
        let err = open(&bad_folder).unwrap_err();
        assert!(err.contains(MODEL_PATH) && err.contains(MODEL_FORMAT), "{name} folder: {err}");
        let bad_archive = dir.path().join(format!("{name}.pc"));
        fs::write(&bad_archive, encode_packed_documents(downgraded).unwrap()).unwrap();
        let err = in_place::open(&bad_archive).err().unwrap();
        assert!(err.contains(MODEL_PATH) && err.contains(MODEL_FORMAT), "{name} packed: {err}");
    }
}
