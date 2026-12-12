//! Class thermal settings beside a saved Simulation setup, in a project folder and an archive.

use crate::{load, save};
use pcbcraft_engine::{
    Session, net_classes,
    persistence::{Documents, SIMULATION_SETUP_PATH, decode_documents, decode_packed, document_format, encode_documents, encode_packed},
    simulation_setup::SET_SETUP,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Encode the project, then require the same bytes back from its folder and its archive.
fn round_trip(session: &Session, folder: &Path, before: Option<&Documents>, format: &str) -> Documents {
    let project = session.snapshot().unwrap();
    let documents = encode_documents(project.clone()).unwrap();
    assert_eq!(document_format(&documents["project.json"]).as_deref(), Some(format));
    save(folder, before, &documents, &mut |_| Ok(())).unwrap();
    assert_eq!(load(folder).unwrap(), documents);
    let packed = decode_packed(&encode_packed(project).unwrap()).unwrap();
    for reopened in [decode_documents(&documents).unwrap(), packed.project] {
        assert_eq!(encode_documents(reopened).unwrap(), documents);
    }
    documents
}

/// A Simulation setup alone still saves as project/74. Beside class thermal settings both are kept
/// under project/75, and removing the setup removes its file. From then on a `simulation.json` in
/// the folder is the user's own and is not read.
#[test]
fn class_thermal_settings_and_a_simulation_setup_round_trip_together() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("project");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Both","create_board":true})).unwrap();
    let sheet = session.project().unwrap().sheet_target().id();
    apply(&mut session, SET_SETUP, json!({"sheet":sheet,"configuration":{"playback_speed":2.0}}));
    let setup_only = round_trip(&session, &folder, None, "pcbcraft-project/74");

    let thermal = json!({"connection":"thermal","spoke_width_nm":250_000});
    apply(&mut session, net_classes::CREATE, json!({"name":"Power","rules":{},"thermal":thermal}));
    let both = round_trip(&session, &folder, Some(&setup_only), "pcbcraft-project/75");
    assert_eq!(both[SIMULATION_SETUP_PATH], setup_only[SIMULATION_SETUP_PATH]);
    let reopened = decode_documents(&load(&folder).unwrap()).unwrap();
    assert_eq!(reopened.simulation_setup(), session.project().unwrap().simulation_setup());
    assert_eq!(reopened.net_classes().definitions, session.project().unwrap().net_classes().definitions);

    apply(&mut session, SET_SETUP, json!({"sheet":sheet,"configuration":{}}));
    let thermal_only = round_trip(&session, &folder, Some(&both), "pcbcraft-project/75");
    assert!(!thermal_only.contains_key(SIMULATION_SETUP_PATH) && !folder.join(SIMULATION_SETUP_PATH).exists());
    fs::write(folder.join(SIMULATION_SETUP_PATH), b"user data").unwrap();
    assert_eq!(load(&folder).unwrap(), thermal_only);
}
