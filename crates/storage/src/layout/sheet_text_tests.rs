use pcbcraft_engine::{
    Session,
    persistence::{decode_documents, encode_documents, encode_packed},
    sheet_text,
};
use serde_json::json;
use std::path::Path;

/// A project saved before notes existed opens with none, keeps every sheet in its earlier
/// format and re-encodes to the same bytes; placing a note then changes only that sheet.
#[test]
fn projects_saved_before_text_open_and_save_unchanged() {
    let archive = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/native-open/dual-led-flasher-v3.pc");
    let project = crate::open(&archive).unwrap();
    let docs = encode_documents(project.clone()).unwrap();
    for (path, bytes) in docs.iter().filter(|(path, _)| path.starts_with("sheets/")) {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains("\"texts\""), "{path}");
    }
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
    let mut s = Session::default();
    s.open_snapshot(project);
    s.apply(sheet_text::ADD, &json!({"text":"Check LED polarity","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    let changed: Vec<_> = after.iter().filter(|(path, bytes)| docs.get(*path) != Some(*bytes)).map(|(path, _)| path.as_str()).collect();
    assert!(changed.iter().all(|path| *path == "project.json" || path.starts_with("sheets/")), "{changed:?}");
    assert_eq!(changed.iter().filter(|path| path.starts_with("sheets/")).count(), 1, "{changed:?}");
}

/// The real folder writer saves a note's sheet in the current format with a `texts` record. Reopening the folder or an archive
/// gives the same documents, saving them again stages no write, and an interrupted save
/// recovers to either the old or the new documents.
#[test]
fn sheet_text_folder_and_archive_round_trip_without_rewrites() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    s.apply(sheet_text::ADD, &json!({"text":"Fit before power-up","x_nm":0,"y_nm":0,"rotation":90,"expected_revision":s.revision()})).unwrap();
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, sheet) = after.iter().find(|(path, _)| path.starts_with("sheets/")).unwrap();
    let sheet = String::from_utf8_lossy(sheet);
    assert!(sheet.contains("pcbcraft-sheet/10") && sheet.contains("\"texts\""), "{sheet}");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    crate::save(&root, None, &before, &mut |_| Ok(())).unwrap();
    let mut checkpoints = Vec::new();
    crate::save(&root, Some(&before), &after, &mut |step| {
        checkpoints.push(step.to_string());
        Ok(())
    })
    .unwrap();
    assert_eq!(crate::load(&root).unwrap(), after);
    let reopened = crate::open(&root).unwrap();
    assert_eq!(reopened.texts(), s.project().unwrap().texts());
    assert_eq!(encode_documents(reopened).unwrap(), after);
    crate::save(&root, Some(&after), &after, &mut |_| Err("No-op staged a write".into())).unwrap();
    let archive = dir.path().join("project.pc");
    std::fs::write(&archive, encode_packed(s.snapshot().unwrap()).unwrap()).unwrap();
    assert_eq!(encode_documents(crate::open(&archive).unwrap()).unwrap(), after);
    for (failed, checkpoint) in checkpoints.iter().enumerate() {
        let root = dir.path().join(format!("interrupted-{failed}"));
        crate::save(&root, None, &before, &mut |_| Ok(())).unwrap();
        let mut step = 0;
        assert!(
            crate::save(&root, Some(&before), &after, &mut |_| {
                let stop = step == failed;
                step += 1;
                if stop { Err("interrupted".into()) } else { Ok(()) }
            })
            .is_err()
        );
        let committed = root.join(".pcbcraft-save").exists() || checkpoint == "completed";
        assert_eq!(crate::load(&root).unwrap(), if committed { after.clone() } else { before.clone() });
    }
}
