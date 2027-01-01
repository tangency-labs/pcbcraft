use super::*;
use pcbcraft_engine::{
    MOVE_SYMBOL, Session,
    persistence::{
        CURRENT_BOARD_FORMAT, CURRENT_INSTANCES_FORMAT, CURRENT_PROJECT_FORMAT, CURRENT_SHEET_FORMAT, ENTRY_POINT, decode, decode_documents,
        encode_documents, has_current_write_formats, migrate_bundled_libraries,
    },
};
use serde_json::json;

/// Construct a test download baseline with the same format decision as browser Open.
fn original_for_project(snapshot: Arc<Project>, documents: Arc<Documents>, current: &Project) -> Option<Original> {
    let current_formats = has_current_write_formats(&documents, &snapshot);
    Original::for_project(snapshot, documents, current_formats, current)
}

/// Exercise the browser's actual incremental encoder without invoking its OS download endpoint.
fn encode(current: Arc<Project>, original: Option<Original>) -> Documents {
    let mut encoder = Encoder::new(current, original).unwrap();
    for _ in 0..10_000 {
        if let Some(documents) = encoder.step(1).unwrap() {
            return documents;
        }
    }
    panic!("bounded fixture download did not complete");
}

/// An otherwise unchanged archive with a previous entry-point version must go through the
/// incremental download writer. An unchanged download from the result can reuse its bytes.
#[test]
fn unchanged_download_advances_the_project_header() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let current = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut previous = current.clone();
    let entry = String::from_utf8(previous[ENTRY_POINT].clone()).unwrap().replacen(CURRENT_PROJECT_FORMAT, "pcbcraft-project/16", 1);
    previous.insert(ENTRY_POINT.into(), entry.into_bytes());
    let opened = decode_documents(&previous).unwrap();
    let baseline = original_for_project(opened.clone(), Arc::new(previous), &opened).unwrap();
    assert!(baseline.unchanged(&opened).is_none());
    assert_eq!(encode(opened, Some(baseline)), current);
    let reopened = decode_documents(&current).unwrap();
    let baseline = original_for_project(reopened.clone(), Arc::new(current.clone()), &reopened).unwrap();
    assert_eq!(baseline.unchanged(&reopened).unwrap().as_ref(), &current);
}

/// Migration preserves unrelated formatting but must never restore changed sheet/library addresses.
#[test]
fn migrated_download_reuses_only_logically_unchanged_documents() {
    for current_layout in [false, true] {
        let snapshot = decode(include_bytes!("../../../tests/fixtures/two-resistors.pc")).unwrap();
        let snapshot = if current_layout { Arc::new(snapshot.with_board_folders(".").unwrap().with_sheet_occurrences().unwrap()) } else { snapshot };
        let mut original = encode_documents(snapshot).unwrap();
        for bytes in original.values_mut() {
            bytes.extend_from_slice(b"\n \t");
        }
        let saved = decode_documents(&original).unwrap();
        let current = migrate_bundled_libraries(saved.clone()).unwrap();
        assert!(!Arc::ptr_eq(&saved, &current));
        let baseline = original_for_project(saved.clone(), Arc::new(original.clone()), &current).unwrap();
        assert!(baseline.unchanged(&current).is_none(), "migrated input cannot download the old document set");
        assert_eq!(baseline.unchanged(&saved).unwrap().as_ref(), &original);
        let downloaded = encode(current.clone(), Some(baseline));
        let reopened = decode_documents(&downloaded).unwrap();
        assert!(reopened.has_sheet_occurrences());
        assert!(reopened.layout_root().is_some());
        assert!(reopened.components().all(|component| component.definition.library == "basic-components"));
        assert!(!downloaded.keys().any(|path| path.contains("/starter/")));
        let old_board = saved.board_document_path().unwrap();
        let new_board = reopened.board_document_path().unwrap();
        assert_eq!(downloaded[&new_board], original[&old_board]);
        assert_ne!(downloaded["project.json"], original["project.json"], "migrated component references must not be restored");
        for (path, bytes) in original.iter().filter(|(path, _)| path.starts_with("sheets/")) {
            assert_eq!(&downloaded[path], bytes, "unaffected unit placements retain their exact formatting");
        }
        let mut other = Session::default();
        other.apply("project.new", &json!({})).unwrap();
        assert!(original_for_project(saved, Arc::new(original), other.project().unwrap()).is_none());
    }
}

/// Edited downloads retain the same saved baseline but write changed geometry and remain offline-openable.
#[test]
fn edited_download_keeps_unaffected_bytes_and_new_geometry() {
    let saved = migrate_bundled_libraries(decode(include_bytes!("../../../tests/fixtures/two-resistors.pc")).unwrap()).unwrap();
    let saved = Arc::new(saved.with_board_folders(".").unwrap().with_sheet_occurrences().unwrap());
    let mut original = encode_documents(saved).unwrap();
    for bytes in original.values_mut() {
        bytes.extend_from_slice(b"\n \t");
    }
    let saved = decode_documents(&original).unwrap();
    let mut session = Session::default();
    session.open_snapshot(saved.clone());
    session.apply(MOVE_SYMBOL, &json!({"symbol":"symbol-2","x_nm":1270000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let current = session.snapshot().unwrap();
    let baseline = original_for_project(saved, Arc::new(original.clone()), &current).unwrap();
    let downloaded = encode(current.clone(), Some(baseline));
    assert_eq!(downloaded["project.json"], original["project.json"]);
    let changed: Vec<_> = original.keys().filter(|path| original[*path] != downloaded[*path]).collect();
    assert_eq!(changed.len(), 1);
    assert!(changed[0].starts_with("sheets/"));
    assert_eq!(encode_documents(decode_documents(&downloaded).unwrap()).unwrap(), encode_documents(current).unwrap());
}

/// A papered legacy sheet is rewritten by the incremental browser download even when
/// no in-memory edits or paper adoption were needed.
#[test]
fn unchanged_download_advances_the_sheet_header() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let snapshot = session.snapshot().unwrap();
    let path = format!("sheets/{}.json", snapshot.sheet_target().id());
    let current = encode_documents(snapshot).unwrap();
    let mut previous = current.clone();
    let historical = String::from_utf8(current[&path].clone()).unwrap().replacen(CURRENT_SHEET_FORMAT, "pcbcraft-sheet/9", 1);
    previous.insert(path, historical.into_bytes());
    let opened = decode_documents(&previous).unwrap();
    let baseline = original_for_project(opened.clone(), Arc::new(previous), &opened).unwrap();
    assert!(baseline.unchanged(&opened).is_none());
    let migrated = encode(opened, Some(baseline));
    assert_eq!(migrated, current);
    let reopened = decode_documents(&migrated).unwrap();
    let baseline = original_for_project(reopened.clone(), Arc::new(migrated), &reopened).unwrap();
    assert_eq!(baseline.unchanged(&reopened).as_deref(), Some(&current));
}

/// A packed browser reopen/download keeps custom board bytes for current /59 and /85.
/// Old /42 and /43 bytes must not survive either an unchanged or an unrelated-edit download.
#[test]
fn saved_board_formats_keep_current_raw_bytes_on_download() {
    use pcbcraft_engine::persistence::{decode_packed, encode_packed_documents};

    let seed = migrate_bundled_libraries(decode(include_bytes!("../../../tests/fixtures/two-resistors.pc")).unwrap()).unwrap();
    let seed = Arc::new(seed.with_board_folders(".").unwrap().with_sheet_occurrences().unwrap());
    for version in ["42", "43", "59", "85"] {
        let legacy = matches!(version, "42" | "43");
        let mut session = Session::default();
        session.open_snapshot(seed.clone());
        if version == "85" {
            use pcbcraft_engine::{ADD_DRAWING, board::setup::LayerPurpose};
            let layer = session
                .project()
                .unwrap()
                .boards()
                .next()
                .unwrap()
                .layers()
                .into_iter()
                .find(|layer| layer.purpose == LayerPurpose::Outline)
                .unwrap();
            let p = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
            session
                .apply(
                    ADD_DRAWING,
                    &json!({"layer":layer.id,"points":[p(5_000_000,0),p(0,5_000_000)],"closed":false,
                "arcs":[{"edge":0,"center":p(0,0),"direction":"clockwise"}],"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        let path = session.project().unwrap().board_document_path().unwrap();
        let canonical = encode_documents(session.snapshot().unwrap()).unwrap();
        let mut source = canonical.clone();
        let board = std::str::from_utf8(&source[&path]).unwrap();
        assert!(board.contains(if version == "85" { "pcbcraft-board/85" } else { CURRENT_BOARD_FORMAT }));
        let board = if legacy { board.replacen(CURRENT_BOARD_FORMAT, &format!("pcbcraft-board/{version}"), 1) } else { board.to_owned() };
        source.insert(path.clone(), format!("{board}\n \t").into_bytes());
        let packed = decode_packed(&encode_packed_documents(source.clone()).unwrap()).unwrap();
        let saved = packed.project;
        let original = Arc::new(packed.documents);
        assert_eq!(original.as_ref(), &source);
        let baseline = || original_for_project(saved.clone(), original.clone(), &saved).unwrap();
        if legacy {
            assert!(baseline().unchanged(&saved).is_none());
            assert_eq!(encode(saved.clone(), Some(baseline())), canonical);
        } else {
            assert_eq!(baseline().unchanged(&saved).as_deref(), Some(&source));
        }
        session.open_snapshot(saved.clone());
        session.apply(MOVE_SYMBOL, &json!({"symbol":"symbol-2","x_nm":1_270_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let current = session.snapshot().unwrap();
        let downloaded = encode(current.clone(), Some(baseline()));
        let expected = if legacy { &canonical[&path] } else { &source[&path] };
        assert_eq!(&downloaded[&path], expected, "{version}");
        assert!(downloaded.iter().any(|(name, bytes)| name.starts_with("sheets/") && source.get(name) != Some(bytes)));
        assert_eq!(encode_documents(decode_documents(&downloaded).unwrap()).unwrap(), encode_documents(current).unwrap());
    }
}

/// The browser encoder must retain a current non-default sheet with explicit parent pins,
/// including when an edit to the root forces an incremental re-encoding.
#[test]
fn explicit_parent_pin_sheet_retains_exact_download_bytes() {
    use pcbcraft_engine::kicad_import::hierarchy::{build_sheet_structure, load};

    let root = r#"(kicad_sch (uuid "30000000-0000-4000-8000-000000000000")
        (sheet (uuid "30000000-0000-4000-8000-000000000001") (at 10 20) (size 25 25)
          (property "Sheetname" "Child") (property "Sheetfile" "child.kicad_sch")
          (pin "OUT" output (at 35 23.23 0))))"#;
    let child = r#"(kicad_sch (hierarchical_label "OUT" (shape output) (at 40 45 180)))"#;
    let occurrences = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.into() } else { child.into() })).unwrap();
    let imported = build_sheet_structure(&occurrences, "Parent pin download").unwrap();
    let snapshot = Arc::new(imported.with_sheet_occurrences().unwrap());
    let child = snapshot.child_sheet(snapshot.sheet_symbols()[0].id).unwrap();
    let parent = snapshot.sheet_target();
    let child_path = format!("sheets/{}.json", child.id());
    let parent_path = format!("sheets/{}.json", parent.id());
    let mut documents = encode_documents(snapshot).unwrap();
    let header: serde_json::Value = serde_json::from_slice(&documents[&child_path]).unwrap();
    assert_eq!(header["format"], "pcbcraft-sheet/11");
    assert!(header["labels"][0]["parent_pin"].is_object());
    documents.get_mut(&child_path).unwrap().extend_from_slice(b"\n \t");
    let saved = decode_documents(&documents).unwrap();
    assert!(!needs_layout(&saved));
    let documents = Arc::new(documents);
    let baseline = original_for_project(saved.clone(), documents.clone(), &saved).unwrap();
    assert!(Arc::ptr_eq(&baseline.unchanged(&saved).expect("current sheet /11 must bypass no-op encoding"), &documents));

    let mut session = Session::default();
    session.open_snapshot(saved);
    session
        .apply(
            "schematic.place_text",
            &json!({"sheet":parent.id(),"text":"Only the parent changes","x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let edited = session.snapshot().unwrap();
    assert!(baseline.unchanged(&edited).is_none());
    let downloaded = encode(edited.clone(), Some(baseline));
    assert_ne!(downloaded[&parent_path], documents[&parent_path]);
    assert_eq!(downloaded[&child_path], documents[&child_path]);
    assert_eq!(encode_documents(decode_documents(&downloaded).unwrap()).unwrap(), encode_documents(edited).unwrap());
}

/// An unchanged archive with an older instance document bypasses raw reuse once.
#[test]
fn unchanged_download_advances_the_instances_header() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let snapshot = session.snapshot().unwrap();
    let path = snapshot.instances_document_path().unwrap();
    let current = encode_documents(snapshot).unwrap();
    let mut previous = current.clone();
    let historical = String::from_utf8(current[&path].clone()).unwrap().replacen(CURRENT_INSTANCES_FORMAT, "pcbcraft-instances/1", 1);
    previous.insert(path, historical.into_bytes());
    let opened = decode_documents(&previous).unwrap();
    let baseline = original_for_project(opened.clone(), Arc::new(previous), &opened).unwrap();
    assert!(baseline.unchanged(&opened).is_none());
    let migrated = encode(opened, Some(baseline));
    assert_eq!(migrated, current);
    let reopened = decode_documents(&migrated).unwrap();
    let baseline = original_for_project(reopened.clone(), Arc::new(migrated), &reopened).unwrap();
    assert_eq!(baseline.unchanged(&reopened).as_deref(), Some(&current));
}

/// Current metal-base downloads reuse unchanged and unrelated-to-edit source bytes.
#[test]
fn metal_base_download_preserves_board_bytes_on_schematic_edit() {
    let snapshot = crate::project_files::metal_base_test_snapshot();
    let board_path = snapshot.board_document_path().unwrap();
    let mut original = encode_documents(snapshot).unwrap();
    original.get_mut(&board_path).unwrap().extend_from_slice(b"\n \t");
    let saved = decode_documents(&original).unwrap();
    let original = Arc::new(original);
    let baseline = original_for_project(saved.clone(), original.clone(), &saved).unwrap();
    assert!(Arc::ptr_eq(&baseline.unchanged(&saved).unwrap(), &original));

    let mut session = Session::default();
    session.open_snapshot(saved.clone());
    session.apply(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Another sheet","expected_revision":session.revision()})).unwrap();
    let edited = session.snapshot().unwrap();
    let sheet_count = saved.sheets().count();
    let baseline = original_for_project(saved, original.clone(), &edited).unwrap();
    let downloaded = encode(edited, Some(baseline));
    assert_eq!(decode_documents(&downloaded).unwrap().sheets().count(), sheet_count + 1);
    assert_eq!(downloaded[&board_path], original[&board_path]);
}

/// Browser downloads migrate a historical board with or without an unrelated edit,
/// and subsequent exports keep the current format when groups are added.
#[test]
fn legacy_board_download_migrates_and_groups_keep_the_current_format() {
    let saved = migrate_bundled_libraries(decode(include_bytes!("../../../tests/fixtures/two-resistors.pc")).unwrap()).unwrap();
    let saved = Arc::new(saved.with_board_folders(".").unwrap().with_sheet_occurrences().unwrap());
    let current = encode_documents(saved.clone()).unwrap();
    let mut original = current.clone();
    let board_path = saved.board_document_path().unwrap();
    let old = String::from_utf8(current[&board_path].clone()).unwrap().replacen(CURRENT_BOARD_FORMAT, "pcbcraft-board/1", 1);
    original.insert(board_path.clone(), format!("{old}\n \t").into_bytes());
    let saved = decode_documents(&original).unwrap();
    let original = Arc::new(original);
    let mut session = Session::default();
    session.open_snapshot(saved.clone());
    let baseline = original_for_project(saved.clone(), original.clone(), &saved).unwrap();
    assert!(baseline.unchanged(&saved).is_none());
    assert_eq!(encode(saved.clone(), Some(baseline)), current);
    session.apply(MOVE_SYMBOL, &json!({"symbol":"symbol-2","x_nm":1270000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let edited = session.snapshot().unwrap();
    let edited_baseline = original_for_project(saved, original.clone(), &edited).unwrap();
    let downloaded = encode(edited.clone(), Some(edited_baseline));
    assert_eq!(downloaded[&board_path], current[&board_path]);
    assert_eq!(encode_documents(decode_documents(&downloaded).unwrap()).unwrap(), encode_documents(edited).unwrap());

    session
        .apply(
            pcbcraft_engine::INITIALIZE_BOARD_SETUP,
            &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}),
        )
        .unwrap();
    let top = session.project().unwrap().board_setup().unwrap().copper_stack().next().unwrap().layer;
    let mut setup = serde_json::to_value(session.project().unwrap().board_setup().unwrap()).unwrap();
    setup["stackup"]["layer_groups"] = json!([{"id":uuid::Uuid::from_u128(1),"name":"Outer","layers":[top]}]);
    session.apply(pcbcraft_engine::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":session.revision()})).unwrap();
    let grouped = session.snapshot().unwrap();
    let grouped_download = encode(grouped.clone(), None);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&grouped_download[&board_path]).unwrap()["format"], CURRENT_BOARD_FORMAT);
    assert_eq!(encode_documents(decode_documents(&grouped_download).unwrap()).unwrap(), encode_documents(grouped).unwrap());
}
