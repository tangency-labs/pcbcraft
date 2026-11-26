//! Headless history commands operate on the same saved-version store as the desktop.

use std::{
    fs,
    path::Path,
    process::{Command, Output},
    time::SystemTime,
};

use pcbcraft_engine::{
    Session,
    persistence::{encode_documents, encode_packed_documents},
};
use pcbcraft_storage::{
    history::{Previous, Retention, Store, unix_millis},
    recovery::DIR_VARIABLE,
};
use serde_json::{Value, json};

/// Give only the child a private recovery root so parallel tests cannot switch stores.
fn cli(root: &Path, args: &[&str]) -> std::io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).env(DIR_VARIABLE, root).args(args).output()
}

/// List a real saved version, restore the exact archive, and export the same documents.
#[test]
fn lists_restores_and_exports_saved_version() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("recovery");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Saved version"})).unwrap();
    let project = session.snapshot().unwrap();
    let uuid = project.id().to_string();
    let documents = encode_documents(project).unwrap();
    let original = encode_packed_documents(documents.clone()).unwrap();
    let store = Store::new(&root, &uuid, Retention::new(20, 30).unwrap()).unwrap();
    store.record(Previous::Archive(&original), unix_millis(SystemTime::now())).unwrap();
    let listed = cli(&root, &["project.list_history", &uuid]).unwrap();
    assert!(listed.status.success(), "{:?}", listed.stderr);
    let listed: Vec<Value> = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["format"], "archive");
    let id = listed[0]["id"].as_str().unwrap();

    let restored = dir.path().join("restored.pc");
    let outfile = restored.to_str().unwrap();
    let args = ["project.restore_history", &uuid, id, outfile];
    assert!(cli(&root, &args).unwrap().status.success());
    assert_eq!(fs::read(&restored).unwrap(), original);
    assert!(!cli(&root, &args).unwrap().status.success());
    assert_eq!(fs::read(&restored).unwrap(), original);

    let exported = dir.path().join("exported");
    assert!(cli(&root, &["project.export_history", &uuid, id, exported.to_str().unwrap()]).unwrap().status.success());
    assert_eq!(pcbcraft_storage::load(&exported).unwrap(), documents);
}
