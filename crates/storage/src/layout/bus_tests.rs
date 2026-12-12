use pcbcraft_engine::{
    Session, buses,
    persistence::{decode_documents, encode_documents, encode_packed},
};
use serde_json::json;
use std::path::Path;

/// A project saved before buses existed opens with none and re-encodes to the same bytes;
/// drawing a bus then changes only its sheet.
#[test]
fn projects_saved_before_buses_open_and_save_unchanged() {
    let archive = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/native-open/dual-led-flasher-v3.pc");
    let project = crate::open(&archive).unwrap();
    let docs = encode_documents(project.clone()).unwrap();
    for (path, bytes) in docs.iter().filter(|(path, _)| path.starts_with("sheets/")) {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains("\"buses\"") && !text.contains("\"bus_entries\""), "{path}");
    }
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
    let mut s = Session::default();
    s.open_snapshot(project);
    let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":12_700_000,"y_nm":0}]);
    s.apply(buses::DRAW, &json!({"points":points,"expected_revision":s.revision()})).unwrap();
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    let changed: Vec<_> = after.iter().filter(|(path, bytes)| docs.get(*path) != Some(*bytes)).map(|(path, _)| path.as_str()).collect();
    assert!(changed.iter().all(|path| *path == "project.json" || path.starts_with("sheets/")), "{changed:?}");
    assert_eq!(changed.iter().filter(|path| path.starts_with("sheets/")).count(), 1, "{changed:?}");
}

/// The folder writer saves buses and entries; reopening the folder or an archive gives the
/// same documents, and saving them again stages no write.
#[test]
fn bus_folder_and_archive_round_trip_without_rewrites() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":12_700_000,"y_nm":0}]);
    s.apply(buses::DRAW, &json!({"points":points,"expected_revision":s.revision()})).unwrap();
    s.apply(buses::PLACE_ENTRY, &json!({"x_nm":2_540_000,"y_nm":0,"direction":"down_right","expected_revision":s.revision()})).unwrap();
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    crate::save(&root, None, &before, &mut |_| Ok(())).unwrap();
    crate::save(&root, Some(&before), &after, &mut |_| Ok(())).unwrap();
    assert_eq!(crate::load(&root).unwrap(), after);
    let reopened = crate::open(&root).unwrap();
    assert_eq!(reopened.buses(), s.project().unwrap().buses());
    assert_eq!(reopened.bus_entries(), s.project().unwrap().bus_entries());
    assert_eq!(encode_documents(reopened).unwrap(), after);
    crate::save(&root, Some(&after), &after, &mut |_| Err("No-op staged a write".into())).unwrap();
    let archive = dir.path().join("project.pc");
    std::fs::write(&archive, encode_packed(s.snapshot().unwrap()).unwrap()).unwrap();
    assert_eq!(encode_documents(crate::open(&archive).unwrap()).unwrap(), after);
}
