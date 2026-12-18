//! Embedded 3D model bytes in project folders: the bytes come from a library folder's
//! `models/assets/`, and a project folder saves and reopens them offline.

use crate::{library, load, save};
use pcbcraft_engine::{
    Session,
    library::parts::ModelRecord,
    part_instances::PLACE_PART,
    persistence::{decode_documents, encode_documents},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, sync::Arc};

const BODY: &[u8] = b"ISO-10303-21;\n/* body */\nEND-ISO-10303-21;\n";

/// Write the example parts library to `root` with its part bound to a model whose exact bytes
/// sit under `models/assets/`, as model import publishes them.
fn library_folder(root: &Path, body: &[u8]) {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/native-parts");
    for path in ["library.json", "symbols/resistor.json", "footprints/resistor-0603.json", "categories/resistor.json"] {
        fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        fs::copy(example.join(path), root.join(path)).unwrap();
    }
    let mut part: Value = serde_json::from_slice(&fs::read(example.join("parts/resistor.json")).unwrap()).unwrap();
    part["format"] = json!(pcbcraft_engine::library::parts::BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({"kind":"library","definition":{"library":"parts-demo","id":"resistor-body","revision":1}});
    fs::create_dir_all(root.join("parts")).unwrap();
    fs::write(root.join("parts/resistor.json"), part.to_string()).unwrap();
    let sha256 = format!("{:x}", Sha256::digest(body));
    let record: ModelRecord = serde_json::from_value(json!({"format":"pcbcraft-model/1","library":"parts-demo","id":"resistor-body",
        "revision":1,"name":"Resistor body","license":"CC0-1.0","source":{"kind":"original","reference":"pcbcraft","locator":"tests"},
        "redistribution":"allowed","geometry":{"kind":"step","sha256":sha256,"size_bytes":body.len()}}))
    .unwrap();
    fs::create_dir_all(root.join("models/assets")).unwrap();
    fs::write(root.join("models/resistor-body.json"), record.encode().unwrap()).unwrap();
    fs::write(root.join(format!("models/assets/{sha256}.step")), body).unwrap();
}

/// Create a project with one placed part embedding the supplied model.
pub(crate) fn embedded_project(root: &Path, body: &[u8]) -> Session {
    library_folder(root, body);
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Embedded","create_board":true})).unwrap();
    session.install_library_source("native-parts", Arc::new(library::load(root).unwrap())).unwrap();
    let reference = pcbcraft_engine::library::parts::Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let digest = pcbcraft_engine::library::sources::part_digest(session.libraries().resolve_part(&reference).unwrap());
    let revision = session.revision();
    session
        .apply(
            PLACE_PART,
            &json!({"expected_revision":revision,"library":"parts-demo","definition":"resistor","definition_revision":1,
            "definition_digest":digest,"x_nm":0,"y_nm":0}),
        )
        .unwrap();
    let revision = session.revision();
    session.apply("project.set_model_storage", &json!({"expected_revision":revision,"default":"embed"})).unwrap();
    session
}

/// Embed reads the bytes from the library folder; the project folder saves them as
/// `assets/<sha256>.step` and reopens with them after the library is gone.
#[test]
fn embedded_model_bytes_come_from_the_library_folder_and_reopen_offline() {
    let temp = tempfile::tempdir().unwrap();
    let mut session = embedded_project(&temp.path().join("lib"), BODY);
    let documents = encode_documents(session.snapshot().unwrap()).unwrap();
    let asset = format!("assets/{:x}.step", Sha256::digest(BODY));
    assert_eq!(documents.get(&asset).map(Vec::as_slice), Some(BODY));

    fs::remove_dir_all(temp.path().join("lib")).unwrap();
    let folder = temp.path().join("project");
    save(&folder, None, &documents, &mut |_| Ok(())).unwrap();
    assert_eq!(fs::read(folder.join(&asset)).unwrap(), BODY);
    let reopened = load(&folder).unwrap();
    assert_eq!(reopened, documents);
    assert_eq!(decode_documents(&reopened).unwrap().asset_payload(&asset), Some(BODY));
    assert_eq!(pcbcraft_engine::persistence::document_format(&reopened["project.json"]).as_deref(), Some("pcbcraft-project/72"));

    let setup = pcbcraft_engine::simulation_setup::Configuration { playback_speed: 2.0, ..Default::default() };
    let target = session.project().unwrap().sheet_target();
    session
        .apply(
            pcbcraft_engine::net_labels::ADD,
            &json!({"sheet":target.id(),"name":"${PROJECTNAME}",
        "style":"local","x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let expressions = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(pcbcraft_engine::persistence::document_format(&expressions["project.json"]).as_deref(), Some("pcbcraft-project/73"));
    session
        .apply(
            pcbcraft_engine::simulation_setup::SET_SETUP,
            &json!({"sheet":target.id(),"configuration":setup,"expected_revision":session.revision()}),
        )
        .unwrap();
    let combined = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(pcbcraft_engine::persistence::document_format(&combined["project.json"]).as_deref(), Some("pcbcraft-project/74"));
    save(&folder, Some(&reopened), &combined, &mut |_| Ok(())).unwrap();
    let combined = decode_documents(&load(&folder).unwrap()).unwrap();
    assert_eq!(combined.asset_payload(&asset), Some(BODY));
    assert_eq!(combined.simulation_setup(), Some(&setup));
    assert_eq!(combined.net_labels()[0].name, "${PROJECTNAME}");
    assert_eq!(combined.resolved_net_name("${PROJECTNAME}"), "Embedded");
}
