//! Acceptance tests for split-document ownership, migration and portable packaging.
use super::*;
use crate::{DELETE_SYMBOL, DELETE_WIRE, DRAW_WIRE, MOVE_SYMBOL, PLACE_FOOTPRINT, PLACE_SYMBOL, ROTATE_SYMBOL, SET_SYMBOL_FIELDS, Session};
use serde_json::{Value, json};
use std::io::Cursor;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const FIXTURE: &[u8] = include_bytes!("../../../app/tests/fixtures/two-resistors.pc");

/// Open the stable fixture through the real legacy migration, retaining its document IDs.
fn session() -> Session {
    let mut s = Session::default();
    s.open_snapshot(decode(FIXTURE).unwrap());
    s
}

/// Run an ordinary editor command against the latest revision.
fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// Encode through the public working-format writer.
fn documents(s: &Session) -> Documents {
    encode_documents(s.snapshot().unwrap()).unwrap()
}

/// Return the exact paths changed, including new and deleted files.
fn changed(a: &Documents, b: &Documents) -> BTreeSet<String> {
    a.keys().chain(b.keys()).filter(|path| a.get(*path) != b.get(*path)).cloned().collect()
}

/// Edit one parsed test document, allowing schema and cross-file failures to be isolated.
fn edit(d: &mut Documents, path: &str, f: impl FnOnce(&mut Value)) {
    let mut value = serde_json::from_slice(&d[path]).unwrap();
    f(&mut value);
    d.insert(path.to_owned(), serde_json::to_vec(&value).unwrap());
}

/// Locate the sheet without assuming a generated filename in individual tests.
fn sheet(d: &Documents) -> String {
    d.keys().find(|path| path.starts_with("sheets/")).unwrap().clone()
}

/// Resolve the physical document from its registered path.
fn board_path(d: &Documents) -> String {
    super::project_board_path(&d[ENTRY_POINT]).unwrap().unwrap()
}

/// Missing mandatory fields identify the incoming envelope, not its shared layout vocabulary.
#[test]
fn missing_numeric_id_high_water_reports_the_incoming_envelope() {
    for create_board in [false, true] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":create_board})).unwrap();
        let mut docs = documents(&session);
        let instance = session.snapshot().unwrap().instances_document_path();
        for (project_header, instance_header) in [("pcbcraft-project/68", "pcbcraft-instances/12"), ("pcbcraft-project/63", "pcbcraft-instances/10")]
        {
            edit(&mut docs, ENTRY_POINT, |entry| entry["format"] = json!(project_header));
            if let Some(path) = &instance {
                edit(&mut docs, path, |entry| entry["format"] = json!(instance_header));
            }
            decode_documents(&docs).unwrap();
            let mut missing = docs.clone();
            edit(&mut missing, ENTRY_POINT, |entry| assert!(entry.as_object_mut().unwrap().remove("numeric_id_high_water").is_some()));
            assert_eq!(decode_documents(&missing).unwrap_err(), format!("{ENTRY_POINT}: {project_header} requires numeric_id_high_water."));
        }
    }
}

/// A bare legacy board retains its identity and absent setup through the first current save.
#[test]
fn bare_board_migrates_to_current_folder_and_archive_bytes() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let project = session.snapshot().unwrap();
    let mut legacy = documents(&session);
    let path = board_path(&legacy);
    let current = legacy.clone();
    edit(&mut legacy, &path, |board| {
        assert_eq!(board["format"], CURRENT_BOARD_FORMAT);
        assert!(board.get("setup").is_none());
        assert_eq!(board["footprints"], json!([]));
        board["format"] = json!("pcbcraft-board/1");
    });
    let reopened = decode_documents(&legacy).unwrap();
    assert_eq!(reopened.board_target(), project.board_target());
    assert_eq!(reopened.board_document_path().as_deref(), Some(path.as_str()));
    assert!(reopened.board_setup().is_none());
    let first_save = encode_documents(reopened.clone()).unwrap();
    assert_eq!(first_save, current);
    let archive = encode_packed(reopened).unwrap();
    let unpacked = decode_packed(&archive).unwrap();
    assert_eq!(unpacked.documents, first_save);
    assert_eq!(encode_packed(unpacked.project).unwrap(), archive);
    assert_eq!(encode_documents(decode_documents(&first_save).unwrap()).unwrap(), first_save);
}

/// The split and packed readers accept exactly the byte limit and refuse the first extra
/// byte. Padding a valid document with whitespace does not change its canonical encoding.
#[test]
fn split_document_byte_boundary_is_inclusive() {
    let session = session();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let canonical = documents(&session);
    let mut documents = canonical.clone();
    documents.get_mut(ENTRY_POINT).unwrap().resize(MAX_DOCUMENT_BYTES, b' ');
    assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), canonical);
    for prefix in ["", "wrapped/"] {
        let archive = zip_files(&documents, prefix, false);
        assert_eq!(encode_documents(decode_packed(&archive).unwrap().project).unwrap(), canonical);
    }
    documents.get_mut(ENTRY_POINT).unwrap().push(b' ');
    let expected = format!("{ENTRY_POINT}: limit document_bytes ({MAX_DOCUMENT_BYTES}) exceeded: count {}", MAX_DOCUMENT_BYTES + 1);
    assert_eq!(decode_documents(&documents).unwrap_err(), expected);
    for prefix in ["", "wrapped/"] {
        let archive = zip_files(&documents, prefix, false);
        assert_eq!(decode_packed(&archive).err().unwrap(), format!("{prefix}{expected}"));
    }
    let entry = documents.remove(ENTRY_POINT).unwrap();
    documents.insert("project.pc".into(), entry);
    for prefix in ["", "wrapped/"] {
        let archive = zip_files(&documents, prefix, false);
        assert_eq!(
            decode_packed(&archive).err().unwrap(),
            format!("{prefix}project.pc: limit document_bytes ({MAX_DOCUMENT_BYTES}) exceeded: count {}", MAX_DOCUMENT_BYTES + 1)
        );
    }
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), canonical);
}

/// The component-record bound is separate from the placed symbols and wires in the sheets.
#[test]
fn split_project_refuses_first_excess_part_instance_record() {
    let mut docs = documents(&session());
    let maximum = crate::schematic::MAX_SYMBOLS;
    edit(&mut docs, ENTRY_POINT, |project| {
        let components = project["components"].as_array_mut().unwrap();
        let mut template = components[0].clone();
        for index in components.len()..=maximum {
            let number = index + 1;
            template["id"] = json!(100_000 + number);
            template["reference_number"] = json!(number);
            template["reference"] = json!(format!("R{number}"));
            components.push(template.clone());
        }
    });
    assert_eq!(
        decode_documents(&docs).unwrap_err(),
        format!("{ENTRY_POINT}, sheets, board.json: limit part_instances ({maximum}) exceeded: count {}", maximum + 1)
    );
}

/// Split and legacy forms retain identities, pin mappings, wire geometry and sheet names.
/// The oldest split fixture opens; its entry point with the preceding format is refused.
#[test]
fn round_trip_and_legacy_migrations_have_identical_documents() {
    let expected = documents(&session());
    let fixtures = [
        (ENTRY_POINT, include_bytes!("../../../app/tests/fixtures/split/two-resistors/project.json").as_slice()),
        ("board.json", include_bytes!("../../../app/tests/fixtures/split/two-resistors/board.json").as_slice()),
        (
            "sheets/0bbcf5e3-dd21-47b3-ae6b-bd66c8f97989.json",
            include_bytes!("../../../app/tests/fixtures/split/two-resistors/sheets/0bbcf5e3-dd21-47b3-ae6b-bd66c8f97989.json").as_slice(),
        ),
        (
            "library/symbols/starter/resistor.r1.json",
            include_bytes!("../../../app/tests/fixtures/split/two-resistors/library/symbols/starter/resistor.r1.json").as_slice(),
        ),
    ];
    let old_documents: Documents = fixtures.into_iter().map(|(path, bytes)| (path.to_owned(), bytes.to_vec())).collect();
    assert_eq!(expected, encode_documents(decode_documents(&old_documents).unwrap()).unwrap());
    let mut too_old = old_documents;
    edit(&mut too_old, ENTRY_POINT, |entry| {
        assert_eq!(entry["format"], OLDEST_READABLE_PROJECT_FORMAT);
        entry["format"] = json!("pcbcraft-project/4");
    });
    assert!(
        matches!(decode_documents(&too_old), Err(refusal) if refusal == "project.json: unsupported project format or incompatible board registration for pcbcraft-project/4.")
    );
    let old_archive = decode_packed(include_bytes!("../../../app/tests/fixtures/split/two-resistors.pc")).unwrap();
    assert_eq!(expected, encode_documents(old_archive.project).unwrap());
    for bytes in [
        include_bytes!("../../../app/tests/fixtures/two-resistors-format-1.pc").as_slice(),
        include_bytes!("../../../app/tests/fixtures/two-resistors-format-2.pc").as_slice(),
        FIXTURE,
    ] {
        let project = decode(bytes).unwrap();
        assert_eq!(encode_documents(project).unwrap(), expected);
    }
    let format3 = std::str::from_utf8(include_bytes!("../../../app/tests/fixtures/two-resistors-format-2.pc"))
        .unwrap()
        .replace("pcbcraft-project/2", "pcbcraft-project/3");
    assert_eq!(encode_documents(decode(format3.as_bytes()).unwrap()).unwrap(), expected);
    assert_eq!(encode_documents(decode_documents(&expected).unwrap()).unwrap(), expected);
    let mut renamed = expected.clone();
    edit(&mut renamed, ENTRY_POINT, |value| value["sheets"][0]["name"] = json!("Power supply"));
    let reopened = decode_documents(&renamed).unwrap();
    let canonical = encode_documents(reopened.clone()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&canonical[ENTRY_POINT]).unwrap()["sheets"][0]["name"], "Power supply");
    let packed = encode_packed(reopened).unwrap();
    assert_eq!(encode_documents(decode_packed(&packed).unwrap().project).unwrap(), canonical);
}

/// Nonallocating edits change only their owning document; allocating edits also reserve IDs
/// in the project entry point. Existing authored records retain one-line diffs.
#[test]
fn edit_to_file_boundaries_and_one_record_diffs() {
    for (command, params, owner) in [
        (MOVE_SYMBOL, json!({"symbol":"symbol-2","x_nm":1270000,"y_nm":0}), "sheet"),
        (ROTATE_SYMBOL, json!({"symbol":"symbol-2"}), "sheet"),
        (SET_SYMBOL_FIELDS, json!({"symbol":"symbol-2","reference":"R7","value":"10k"}), ENTRY_POINT),
        (PLACE_FOOTPRINT, json!({"symbol":"symbol-2","definition":"generic-through-hole-2","pin_1_pad":2,"x_nm":0,"y_nm":0}), "board.json"),
    ] {
        let mut s = session();
        let before = documents(&s);
        apply(&mut s, command, params);
        let after = documents(&s);
        let path = match owner {
            "sheet" => sheet(&before),
            "board.json" => board_path(&before),
            _ => owner.to_owned(),
        };
        let mut expected = BTreeSet::from([path.clone()]);
        if command == PLACE_FOOTPRINT {
            // Placement can advance the allocation watermark.
            expected.insert(ENTRY_POINT.to_owned());
        }
        assert_eq!(changed(&before, &after), expected);
        if command != PLACE_FOOTPRINT {
            let a = std::str::from_utf8(&before[&path]).unwrap();
            let b = std::str::from_utf8(&after[&path]).unwrap();
            assert_eq!(a.lines().count(), b.lines().count());
            assert_eq!(a.lines().zip(b.lines()).filter(|(a, b)| a != b).count(), 1);
        }
        assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);
    }
}

/// Wire/component allocations update their owning documents and retain allocation metadata
/// after deletion, while unused pinned definitions are removed.
#[test]
fn wire_and_definition_changes_remain_local() {
    let mut s = session();
    let before = documents(&s);
    let path = sheet(&before);
    apply(&mut s, DRAW_WIRE, json!({"from":{"x_nm":0,"y_nm":1270000},"to":{"x_nm":2540000,"y_nm":1270000},"bends":[]}));
    let wired = documents(&s);
    assert_eq!(changed(&before, &wired), BTreeSet::from([ENTRY_POINT.to_owned(), path.clone()]));
    let wire = s.inspect()["project"]["schematic"]["wires"].as_array().unwrap().last().unwrap()["id"].clone();
    apply(&mut s, DELETE_WIRE, json!({"wire":wire}));
    crate::assert_same_content(&decode_documents(&before).unwrap(), &s.snapshot().unwrap());
    apply(&mut s, PLACE_SYMBOL, json!({"definition":"led","x_nm":0,"y_nm":0}));
    let added = documents(&s);
    let new_file = added.keys().find(|path| !before.contains_key(*path)).unwrap().clone();
    assert_eq!(changed(&before, &added), BTreeSet::from([ENTRY_POINT.to_owned(), path, new_file]));
    let id = s.inspect()["project"]["schematic"]["symbols"].as_array().unwrap().last().unwrap()["id"].clone();
    apply(&mut s, DELETE_SYMBOL, json!({"symbol":id}));
    crate::assert_same_content(&decode_documents(&before).unwrap(), &s.snapshot().unwrap());
}

/// Appending records keeps all earlier record lines intact, including their separators.
#[test]
fn appends_preserve_existing_record_lines() {
    let mut s = session();
    let before = documents(&s);
    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let after = documents(&s);
    for path in [ENTRY_POINT.to_owned(), sheet(&before)] {
        let a = std::str::from_utf8(&before[&path]).unwrap();
        let b = std::str::from_utf8(&after[&path]).unwrap();
        for line in a.lines().filter(|line| line.trim_start().starts_with("{\"id\":")) {
            assert!(b.lines().any(|candidate| line == candidate));
        }
    }
}

/// Missing, extra, mistyped and cross-document records fail before any project is returned.
#[test]
fn reject_incomplete_or_inconsistent_document_sets() {
    let original = documents(&session());
    let path = sheet(&original);
    for name in original.keys() {
        let mut d = original.clone();
        d.remove(name);
        assert!(decode_documents(&d).is_err());
    }
    for (name, field, value) in [
        (ENTRY_POINT, "extra", json!(true)),
        (ENTRY_POINT, "sheets", Value::Null),
        (path.as_str(), "junctions", Value::Null),
        (path.as_str(), "id", json!(Uuid::nil())),
        (board_path(&original).as_str(), "footprints", Value::Null),
    ] {
        let mut d = original.clone();
        edit(&mut d, name, |v| v[field] = value);
        assert!(decode_documents(&d).unwrap_err().contains(name));
    }
    let mut d = original.clone();
    edit(&mut d, &path, |v| v["symbols"][0]["component"] = json!(999));
    assert!(decode_documents(&d).is_err());
    let mut d = original.clone();
    edit(&mut d, &path, |v| v["wires"][0]["bends"] = Value::Null);
    assert!(decode_documents(&d).is_err());
    let mut d = original.clone();
    let library = d.keys().find(|p| p.starts_with("library/")).unwrap().clone();
    edit(&mut d, &library, |v| v["revision"] = json!(999));
    assert!(decode_documents(&d).unwrap_err().contains(&library));
    let mut d = original.clone();
    d.insert("../project.json".to_owned(), b"{}".to_vec());
    assert!(decode_documents(&d).is_err());
    let mut s = session();
    apply(&mut s, PLACE_FOOTPRINT, json!({"symbol":"symbol-2","definition":"generic-through-hole-2","pin_1_pad":1,"x_nm":0,"y_nm":0}));
    let mut d = documents(&s);
    let path = board_path(&d);
    edit(&mut d, &path, |v| v["footprints"][0]["id"] = json!(2));
    assert!(decode_documents(&d).unwrap_err().contains("duplicate"));
}

/// Construct ordinary OS-style archives, optionally including explicit directory entries.
fn zip_files(d: &Documents, prefix: &str, dirs: bool) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    if dirs && !prefix.is_empty() {
        writer.add_directory(prefix, options).unwrap();
    }
    if dirs {
        writer.add_directory(format!("{prefix}sheets/"), options).unwrap();
    }
    for (path, bytes) in d {
        writer.start_file(format!("{prefix}{path}"), options).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// Hand-zipped folders with or without a single wrapper directory open without a manifest.
#[test]
fn accepts_missing_manifest_and_adds_one_on_export() {
    let expected = documents(&session());
    for prefix in ["", "my-board/"] {
        let bytes = zip_files(&expected, prefix, true);
        let opened = decode_packed(&bytes).unwrap();
        assert!(opened.needs_manifest);
        assert_eq!(encode_documents(opened.project.clone()).unwrap(), expected);
        let packed = encode_packed(opened.project.clone()).unwrap();
        assert!(!decode_packed(&packed).unwrap().needs_manifest);
        assert_eq!(packed, encode_packed(opened.project).unwrap());
    }
}

/// The new inventory names the fixed JSON entry point, while earlier manifested containers
/// and hand-zipped old layouts fail even when the outer archive is renamed to `.pc`.
#[test]
fn container_three_inventory_and_breaking_layout_boundary() {
    let expected = documents(&session());
    let packed = encode_packed_documents(expected.clone()).unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(&packed)).unwrap();
    let mut manifest = String::new();
    zip.by_name("manifest.json").unwrap().read_to_string(&mut manifest).unwrap();
    let manifest: Value = serde_json::from_str(&manifest).unwrap();
    assert_eq!(manifest["format"], "pcbcraft-container/3");
    let entry = manifest["parts"].as_array().unwrap().iter().find(|part| part["path"] == "project.json").unwrap();
    assert_eq!(entry["size_bytes"], expected[ENTRY_POINT].len());
    assert!(zip.by_name("project.pc").is_err());
    assert_eq!(decode_packed(&packed).unwrap().documents, expected);

    for version in ["pcbcraft-container/1", "pcbcraft-container/2"] {
        let mut old = expected.clone();
        let mut header = manifest.clone();
        header["format"] = json!(version);
        old.insert("manifest.json".to_owned(), serde_json::to_vec(&header).unwrap());
        let error = decode_packed(&zip_files(&old, "", false)).err().unwrap();
        assert!(error.contains("unsupported container format") && error.contains(version), "{error}");
    }
    let mut old = expected;
    let entry = old.remove(ENTRY_POINT).unwrap();
    old.insert("project.pc".to_owned(), entry);
    for prefix in ["", "myproject/"] {
        assert!(decode_packed(&zip_files(&old, prefix, true)).unwrap().needs_manifest);
    }
}

/// A ZIP that holds no PCBCraft project, such as a fabrication output, is refused with a sentence
/// that says so and names what is missing, not with the internal container format tag.
#[test]
fn zips_that_hold_no_project_say_so() {
    let gerber = b"%FSLAX46Y46*%\nM02*\n".to_vec();
    let fabrication = json!({"generator_version": "0.1.0", "files": [{"name": "board-F_Cu.gbr", "size_bytes": gerber.len(), "sha256": "0"}]});
    let foreign = json!({"format": "other-archive/1"});
    let cases = [
        (vec![("manifest.json", serde_json::to_vec(&fabrication).unwrap()), ("board-F_Cu.gbr", gerber)], "manifest.json"),
        (vec![("manifest.json", serde_json::to_vec(&foreign).unwrap())], "other-archive/1"),
        (vec![("notes.txt", b"hello".to_vec()), ("photos/readme.txt", b"hello".to_vec())], "project.json"),
    ];
    for (files, detail) in cases {
        let files: Documents = files.into_iter().map(|(path, bytes)| (path.to_owned(), bytes)).collect();
        let error = decode_packed(&zip_files(&files, "", false)).err().unwrap();
        assert!(error.starts_with("This ZIP is not a PCBCraft project") && error.contains(detail), "{error}");
        assert!(!error.contains("pcbcraft-container"), "{error}");
    }
    let broken: Documents = [("manifest.json".to_owned(), b"not json".to_vec())].into();
    let error = decode_packed(&zip_files(&broken, "", false)).err().unwrap();
    assert!(error.starts_with("This ZIP is not a readable PCBCraft project") && error.contains("manifest.json is not valid JSON"), "{error}");
    // A newer PCBCraft container keeps its own wording.
    let mut newer = documents(&session());
    newer.insert("manifest.json".to_owned(), serde_json::to_vec(&json!({"format": "pcbcraft-container/9", "parts": [], "assets": []})).unwrap());
    let error = decode_packed(&zip_files(&newer, "", false)).err().unwrap();
    assert!(error.contains("saved by a newer PCBCraft"), "{error}");
}

/// An unrelated ZIP and a PCBCraft project that lost its `project.json` get different refusals,
/// at the top level and under one wrapper folder: only a manifest that identifies the project
/// turns a missing entry point into "incomplete", and that refusal names the missing file.
#[test]
fn incomplete_projects_are_not_called_unrelated_zips() {
    let packed = encode_packed_documents(documents(&session())).unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(packed)).unwrap();
    let mut project = Documents::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        project.insert(entry.name().unwrap().into_owned(), bytes);
    }
    assert!(project.contains_key("manifest.json") && project.remove("project.json").is_some());
    let fabrication = json!({"generator_version": "0.1.0", "files": [{"name": "board-F_Cu.gbr", "size_bytes": 1, "sha256": "0"}]});
    let unrelated: Documents =
        [("manifest.json".to_owned(), serde_json::to_vec(&fabrication).unwrap()), ("board-F_Cu.gbr".to_owned(), b"M02*\n".to_vec())].into();
    for prefix in ["", "my-board/"] {
        let error = decode_packed(&zip_files(&project, prefix, false)).err().unwrap();
        assert_eq!(error, format!("This PCBCraft project is incomplete: {prefix}project.json is missing."));
        let error = decode_packed(&zip_files(&unrelated, prefix, false)).err().unwrap();
        assert!(error.starts_with("This ZIP is not a PCBCraft project") && error.contains("manifest.json"), "{prefix}: {error}");
    }
}

/// A foreign format tag is quoted with JSON escaping, so a raw line break cannot split the
/// one-line diagnostic.
#[test]
fn foreign_format_tags_stay_on_one_line() {
    let foreign: Documents = [("manifest.json".to_owned(), serde_json::to_vec(&json!({"format": "other/1\nline two"})).unwrap())].into();
    let error = decode_packed(&zip_files(&foreign, "", false)).err().unwrap();
    assert_eq!(error, r#"This ZIP is not a PCBCraft project: its manifest.json names the format "other/1\nline two"."#);
}

/// Every `.pc` entry records Unix as its creator with a regular 0644 mode, whichever platform
/// built PCBCraft, so archives match byte for byte across desktops and the browser and readers
/// apply the stored mode instead of deriving one from MS-DOS attributes.
#[test]
fn packed_entries_are_unix_regular_files_on_every_platform() {
    let packed = encode_packed_documents(documents(&session())).unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(&packed)).unwrap();
    for index in 0..zip.len() {
        let entry = zip.by_index(index).unwrap();
        assert_eq!(entry.system(), zip::System::Unix, "{:?}", entry.name());
        assert_eq!(entry.unix_mode(), Some(0o100644), "{:?}", entry.name());
    }
}

/// OS-created sidecars are ignored only after ZIP validation and never become project documents.
#[test]
fn manifestless_archives_ignore_os_metadata_before_root_discovery() {
    let expected = documents(&session());
    for prefix in ["", "my-board/"] {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        if !prefix.is_empty() {
            writer.add_directory(prefix, options).unwrap();
        }
        for directory in ["__MACOSX/", "__MACOSX/my-board/", "__MACOSX/my-board/sheets/"] {
            writer.add_directory(directory, options).unwrap();
        }
        for (path, bytes) in &expected {
            writer.start_file(format!("{prefix}{path}"), options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        let mut metadata =
            vec!["__MACOSX/._my-board".to_owned(), "__MACOSX/project.json".to_owned(), "__MACOSX/my-board/sheets/._sheet.json".to_owned()];
        for name in [".DS_Store", "Thumbs.db", "desktop.ini"] {
            metadata.extend([name.to_owned(), format!("{prefix}sheets/{name}"), format!("{prefix}library/symbols/starter/{name}")]);
        }
        for path in metadata {
            writer.start_file(path, options).unwrap();
            writer.write_all(b"OS metadata").unwrap();
        }
        let opened = decode_packed(&writer.finish().unwrap().into_inner()).unwrap();
        assert!(opened.needs_manifest);
        assert_eq!(&opened.documents, &expected);
        let saved = encode_packed_documents(opened.documents).unwrap();
        let reopened = decode_packed(&saved).unwrap();
        assert!(!reopened.needs_manifest);
        assert_eq!(&reopened.documents, &expected);
    }
}

/// A present manifest is authoritative: corrupted claims never fall back to hand-ZIP mode.
#[test]
fn rejects_bad_manifests_and_extra_archive_entries() {
    let packed = encode_packed(session().snapshot().unwrap()).unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(&packed)).unwrap();
    let mut d = Documents::new();
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        d.insert(file.name().unwrap().into_owned(), bytes);
    }
    for (field, value) in [("sha256", json!("0".repeat(64))), ("size_bytes", json!(0)), ("path", json!("missing.json"))] {
        let mut bad = d.clone();
        edit(&mut bad, "manifest.json", |v| v["parts"][0][field] = value);
        assert!(decode_packed(&zip_files(&bad, "", false)).is_err());
    }
    for manifest in [b"null".as_slice(), b"{}", b"broken", b"{\"format\":\"pcbcraft-container/999\",\"parts\":[],\"assets\":[]}"] {
        let mut bad = d.clone();
        bad.insert("manifest.json".to_owned(), manifest.to_vec());
        assert!(decode_packed(&zip_files(&bad, "", false)).is_err());
    }
    for prefix in ["", "wrapped/"] {
        for path in [".DS_Store", "sheets/Thumbs.db", "library/desktop.ini", "__MACOSX/._project.json"] {
            let mut bad = d.clone();
            bad.insert(path.to_owned(), b"OS metadata".to_vec());
            assert!(decode_packed(&zip_files(&bad, prefix, false)).is_err(), "manifest must reject {prefix}{path}");
        }
    }
    let mut duplicate = d.clone();
    let manifest = std::str::from_utf8(&d["manifest.json"]).unwrap();
    let duplicate_fields = manifest.replacen("\"assets\":[]", "\"assets\":[],\"assets\":[]", 1);
    assert_ne!(duplicate_fields, manifest);
    duplicate.insert("manifest.json".to_owned(), duplicate_fields.into_bytes());
    for prefix in ["", "wrapped/"] {
        let error = decode_packed(&zip_files(&duplicate, prefix, false)).err().expect("duplicate fields must be refused");
        assert!(error.contains("duplicate field `assets`"), "{prefix}manifest.json: {error}");
    }
    let mut unsupported = d.clone();
    edit(&mut unsupported, "manifest.json", |value| {
        value["assets"] = json!([{"path":format!("assets/{}", "0".repeat(64)), "size_bytes":0, "sha256":"0".repeat(64)}]);
    });
    assert!(decode_packed(&zip_files(&unsupported, "", false)).err().unwrap().contains("missing manifest part"));
    for path in ["notes.txt", "__MACOSX", "../evil", "/evil", "C:/evil", "library/symbols/starter/unused.r1.json", "second/project.json"] {
        let mut bad = documents(&session());
        bad.insert(path.to_owned(), b"{}".to_vec());
        assert!(decode_packed(&zip_files(&bad, "", false)).is_err());
    }
    let mut missing = d.clone();
    missing.remove(&board_path(&d));
    assert!(decode_packed(&zip_files(&missing, "", false)).is_err());
    let mut extra = d;
    extra.remove("manifest.json");
    extra.insert("outside.json".to_owned(), b"{}".to_vec());
    assert!(decode_packed(&zip_files(&extra, "wrapped/", false)).is_err());
    let mut asset = documents(&session());
    asset.insert(format!("assets/{}", "0".repeat(64)), Vec::new());
    assert!(decode_packed(&zip_files(&asset, "", false)).is_err());
}

#[test]
fn binary_project_assets_round_trip_in_their_own_manifest_list() {
    use sha2::{Digest, Sha256};

    let bytes = b"unique anchored asset bytes";
    let hash = format!("{:x}", Sha256::digest(bytes));
    let path = format!("assets/{hash}");
    let mut input = documents(&session());
    input.insert(path.clone(), bytes.to_vec());
    let project = decode_documents(&input).unwrap();
    assert_eq!(project.asset_payload(&path), Some(bytes.as_slice()));
    assert_eq!(encode_documents(project.clone()).unwrap()[&path], bytes);
    let packed = encode_packed(project).unwrap();
    let reopened = decode_packed(&packed).unwrap();
    assert_eq!(reopened.project.asset_payload(&path), Some(bytes.as_slice()));
    assert_eq!(reopened.documents[&path], bytes);
    assert_eq!(encode_packed(reopened.project).unwrap(), packed);

    let mut zip = zip::ZipArchive::new(Cursor::new(&packed)).unwrap();
    let mut entries = Documents::new();
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).unwrap();
        let mut content = Vec::new();
        file.read_to_end(&mut content).unwrap();
        entries.insert(file.name().unwrap().into_owned(), content);
    }
    let manifest: serde_json::Value = serde_json::from_slice(&entries["manifest.json"]).unwrap();
    assert_eq!(manifest["assets"], json!([{"path":path,"size_bytes":bytes.len(),"sha256":hash}]));
    assert!(manifest["parts"].as_array().unwrap().iter().all(|record| record["path"] != path));
    entries.get_mut(&path).unwrap()[0] ^= 1;
    assert!(decode_packed(&zip_files(&entries, "", false)).err().unwrap().contains("digest mismatch"));
    assert!(
        decode_documents(&{
            input.get_mut(&path).unwrap()[0] ^= 1;
            input
        })
        .unwrap_err()
        .contains("SHA-256 path")
    );
}

/// Oversized binary project assets are refused under the 8 MiB asset limit, never misreported as
/// the 18 MiB JSON `document_bytes` cap, in both split-document and root/wrapped packed opens.
#[test]
fn oversized_binary_project_asset_never_reports_document_bytes() {
    let path = format!("assets/{}", "a".repeat(64));
    for size in [MAX_ASSET_BYTES + 1, MAX_DOCUMENT_BYTES + 1] {
        let mut input = documents(&session());
        input.insert(path.clone(), vec![0u8; size]);
        let direct = decode_documents(&input).unwrap_err();
        assert_eq!(direct, format!("{path}: asset payload is empty or exceeds its size limit"));
        assert!(!direct.contains("document_bytes"), "{direct}");
        for prefix in ["", "wrapped/"] {
            let error = decode_packed(&zip_files(&input, prefix, false)).err().unwrap();
            assert_eq!(error, format!("{prefix}{path}: asset payload is empty or exceeds its size limit"));
            assert!(!error.contains("document_bytes"), "{error}");
        }
    }
}

/// ZIP links and payloads over per-part limits are refused before document adoption.
#[test]
fn rejects_links_oversized_parts_and_truncated_archives() {
    for path in ["project.json", "__MACOSX/._project.json", "sheets/.DS_Store"] {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer.add_symlink(path, "/tmp/elsewhere", SimpleFileOptions::default()).unwrap();
        assert!(decode_packed(&writer.finish().unwrap().into_inner()).err().unwrap().contains("unsupported ZIP entry"));
    }
    for path in ["board.json", "__MACOSX/project.json", "sheets/.DS_Store"] {
        let mut d = documents(&session());
        d.insert(path.to_owned(), vec![b' '; MAX_DOCUMENT_BYTES + 1]);
        let error = decode_packed(&zip_files(&d, "", false)).err().unwrap();
        if path == "board.json" {
            assert_eq!(error, format!("{path}: limit document_bytes ({MAX_DOCUMENT_BYTES}) exceeded: count {}", MAX_DOCUMENT_BYTES + 1));
        } else {
            assert!(error.contains("size limit"), "{error}");
        }
    }
    for path in ["__MACOSX/../outside", "sheets/../.DS_Store"] {
        let mut d = documents(&session());
        d.insert(path.to_owned(), b"metadata".to_vec());
        assert!(decode_packed(&zip_files(&d, "", false)).err().unwrap().contains("unsafe ZIP path"));
    }
    let packed = encode_packed(session().snapshot().unwrap()).unwrap();
    assert!(decode_packed(&packed[..packed.len() - 1]).is_err());
}

/// ZIP64 local headers, duplicate names and bad CRCs are rejected before manifest validation.
#[test]
fn rejects_zip64_duplicates_and_crc_corruption() {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, bytes) in documents(&session()) {
        writer.start_file(path, SimpleFileOptions::default().large_file(true)).unwrap();
        writer.write_all(&bytes).unwrap();
    }
    assert!(decode_packed(&writer.finish().unwrap().into_inner()).is_err());
    let mut entries = documents(&session());
    entries.insert("other.json".to_owned(), b"{}".to_vec());
    let mut duplicate = zip_files(&entries, "", false);
    for index in (0..duplicate.len() - 10).rev() {
        if &duplicate[index..index + 10] == b"other.json" {
            duplicate[index..index + 10].copy_from_slice(b"board.json");
        }
    }
    assert!(decode_packed(&duplicate).is_err());
    let mut corrupt = encode_packed(session().snapshot().unwrap()).unwrap();
    let position = corrupt.windows(13).position(|bytes| bytes == b"Two resistors").unwrap();
    corrupt[position] = b'X';
    assert!(decode_packed(&corrupt).is_err());
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let mut d = documents(&session());
    d.insert("sheets/.DS_Store".to_owned(), b"unique metadata payload".to_vec());
    for (path, bytes) in d {
        writer.start_file(path, SimpleFileOptions::default().compression_method(CompressionMethod::Stored)).unwrap();
        writer.write_all(&bytes).unwrap();
    }
    let mut corrupt = writer.finish().unwrap().into_inner();
    let position = corrupt.windows(23).position(|bytes| bytes == b"unique metadata payload").unwrap();
    corrupt[position] = b'X';
    assert!(decode_packed(&corrupt).err().unwrap().contains(".DS_Store"));
}

/// Explicit conversion checks old manifest hashes before renaming paths and preserves every
/// payload byte; normal Open accepts the same validated previous split archives.
#[test]
fn explicit_conversion_preserves_old_split_packages_and_validates_integrity() {
    use sha2::{Digest, Sha256};
    let expected = documents(&session());
    let mut old = expected.clone();
    let expected = migrate_board_layout(expected, ".").unwrap();
    let entry = old.remove(ENTRY_POINT).unwrap();
    old.insert("project.pc".to_owned(), entry);
    let parts: Vec<_> =
        old.iter().map(|(path, bytes)| json!({"path":path,"size_bytes":bytes.len(),"sha256":format!("{:x}",Sha256::digest(bytes))})).collect();
    old.insert("manifest.json".to_owned(), serde_json::to_vec(&json!({"format":"pcbcraft-container/2","parts":parts,"assets":[]})).unwrap());
    for prefix in ["", "wrapped/"] {
        let archive = zip_files(&old, prefix, false);
        let opened = decode_packed(&archive).unwrap();
        assert_eq!(opened.documents, expected);
        assert!(opened.needs_manifest);
        let converted = decode_legacy_packed(&archive).unwrap();
        assert_eq!(converted.documents, expected);
        assert_eq!(decode_packed(&encode_packed_documents(converted.documents).unwrap()).unwrap().documents, expected);
    }
    let payload = old.get_mut("project.pc").unwrap();
    payload.push(b' ');
    assert!(decode_legacy_packed(&zip_files(&old, "", false)).err().unwrap().contains("digest mismatch"));
    old.remove("manifest.json");
    assert!(decode_legacy_packed(&zip_files(&old, "", false)).is_ok());
    old.insert("project.json".to_owned(), old["project.pc"].clone());
    assert!(decode_legacy_packed(&zip_files(&old, "", false)).is_err());
    assert!(decode_legacy_packed(&encode_packed_documents(expected).unwrap()).is_err());
}

/// Every sheet format that carries drawings is above sheet/17, the newest sheet format of the
/// releases before drawings, so their reader (which checks the tag against that newest format
/// before naming the unknown `graphics` field) refuses such a sheet as saved by a newer build.
#[test]
fn drawing_sheet_formats_are_newer_than_releases_without_drawings() {
    use super::documents::{DRAWING_BUS_SHEET_FORMAT, DRAWING_LOCK_SHEET_FORMAT, DRAWING_SHEET_FORMAT, refuse_newer_format};
    for format in [DRAWING_SHEET_FORMAT, DRAWING_BUS_SHEET_FORMAT, DRAWING_LOCK_SHEET_FORMAT] {
        let refused = refuse_newer_format("sheets/s.json", format, "pcbcraft-sheet/17").unwrap_err();
        assert!(refused.contains("saved by a newer PCBCraft"), "{format}: {refused}");
    }
}

/// A reader that predates panels can identify the newer envelope even when it cannot decode the recipe.
#[test]
fn panel_recipe_signals_a_newer_project_to_a_reader_up_to_86() {
    use super::documents::{SIZING_PROJECT_FORMAT, refuse_newer_format};
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = s.project().unwrap().board_target().unwrap().board;
    apply(
        &mut s,
        crate::SET_OUTPUT_RECIPE,
        json!({"recipe":Uuid::from_u128(1),"content":{
            "name":"Panel","board":board,"units":"mm","file_stem":"panel","gerber_layers":[],"drill":true,
            "panel":{"rows":1,"columns":2,"spacing_nm":1_000_000}
        }}),
    );
    let saved = documents(&s);
    let entry: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
    let refused = refuse_newer_format(ENTRY_POINT, entry["format"].as_str().unwrap(), SIZING_PROJECT_FORMAT).unwrap_err();
    assert_eq!(refused, newer(ENTRY_POINT, "pcbcraft-project/87", "pcbcraft-project/86"));
}

/// A project with sizing targets stays readable in project/86, advances to project/87 when a
/// panel recipe is added and project/89 with directives. Reopen and clear each addition to
/// recover the preceding format and bytes.
#[test]
fn project_with_sizing_target_and_panel_round_trips_and_keeps_format_86_readable() {
    use super::documents::{SIZING_PROJECT_FORMAT, refuse_newer_format};
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut s, crate::net_labels::ADD, json!({"name":"VIN","style":"local","x_nm":0,"y_nm":0}));
    apply(&mut s, crate::net_classes::CREATE, json!({"name":"Power","rules":{}}));
    let (board, class_target, net_target) = {
        use crate::nets::{AnchorKind, NetAddress};
        let project = s.project().unwrap();
        let board = project.board_target().unwrap().board;
        let class_id = project.net_classes().definitions[0].id;
        let label = project.net_labels().iter().find(|label| label.name == "VIN").unwrap();
        let net_id = project.net_registry.records.iter().find(|r| r.primary.kind == AnchorKind::Label && r.primary.object == label.id).unwrap().id;
        let net_address = NetAddress { project: project.id(), scope: project.net_scope(), net: net_id };
        (board, json!({"kind":"net_class","project":project.id(),"class":class_id}), json!({"kind":"net","address":net_address}))
    };
    let class_intent = json!({"allowed_temperature_rise":{"value":"10","unit":"K"}});
    let net_intent = json!({"maximum_continuous_current":{"value":"3","unit":"A"}});
    apply(&mut s, crate::nets::intent::SET, json!({"version":1,"target":class_target,"intent":class_intent}));
    apply(&mut s, crate::nets::intent::SET, json!({"version":1,"target":net_target,"intent":net_intent}));
    let sizing_only = documents(&s);
    assert_eq!(document_format(&sizing_only[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/86"));
    let reopened_86 = decode_documents(&sizing_only).unwrap();
    assert_eq!(reopened_86.net_classes(), s.project().unwrap().net_classes());
    assert_eq!(reopened_86.net_registry, s.project().unwrap().net_registry);
    assert_eq!(encode_documents(reopened_86).unwrap(), sizing_only);

    let recipe = Uuid::from_u128(0x87);
    apply(
        &mut s,
        crate::SET_OUTPUT_RECIPE,
        json!({"recipe":recipe,"content":{
            "name":"Panel","board":board,"units":"mm","file_stem":"panel","gerber_layers":[],"drill":true,
            "panel":{"rows":2,"columns":3,"spacing_nm":1_000_000,"rotations":[0,90]}
        }}),
    );
    let combined = documents(&s);
    assert_eq!(document_format(&combined[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/87"));
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(reopened.net_classes(), s.project().unwrap().net_classes());
    assert_eq!(reopened.net_registry, s.project().unwrap().net_registry);
    assert_eq!(reopened.output_recipes(), s.project().unwrap().output_recipes());
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    let mut reopened_session = Session::default();
    reopened_session.open_snapshot(reopened);
    let class_report = reopened_session.execute(crate::nets::intent::INSPECT, &json!({"version":1,"target":class_target})).unwrap();
    let net_report = reopened_session.execute(crate::nets::intent::INSPECT, &json!({"version":1,"target":net_target})).unwrap();
    assert_eq!(class_report["intent"]["allowed_temperature_rise"], json!({"value":"10","unit":"K"}));
    assert_eq!(net_report["intent"]["maximum_continuous_current"], json!({"value":"3","unit":"A"}));

    let refused_reader = refuse_newer_format(ENTRY_POINT, "pcbcraft-project/87", SIZING_PROJECT_FORMAT).unwrap_err();
    assert_eq!(refused_reader, newer(ENTRY_POINT, "pcbcraft-project/87", "pcbcraft-project/86"));

    let mut downgraded = combined.clone();
    edit(&mut downgraded, ENTRY_POINT, |v| v["format"] = json!("pcbcraft-project/86"));
    assert!(decode_documents(&downgraded).unwrap_err().contains("panel recipes require pcbcraft-project/87"));

    let mut missing_panel = combined.clone();
    edit(&mut missing_panel, ENTRY_POINT, |v| {
        v["output_recipes"][0]["content"].as_object_mut().unwrap().remove("panel");
    });
    assert!(decode_documents(&missing_panel).unwrap_err().contains("panel recipes require pcbcraft-project/87"));

    let project = s.project().unwrap();
    let id = project.id();
    let directive = crate::directives::Directive {
        id: Uuid::from_u128(0x88),
        net: project.net_registry.records[0].id,
        entries: vec![crate::directives::Entry::Class { class: project.net_classes().definitions[0].id }],
        topology_changed: false,
    };
    s.set_schematic_directives(id, s.revision(), vec![directive]).unwrap();
    let with_directives = documents(&s);
    assert_eq!(document_format(&with_directives[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/89"));
    let reopened = decode_documents(&with_directives).unwrap();
    assert_eq!(reopened.output_recipes(), s.project().unwrap().output_recipes());
    assert_eq!(reopened.schematic_directives(), s.project().unwrap().schematic_directives());
    assert_eq!(encode_documents(reopened).unwrap(), with_directives);
    s.set_schematic_directives(id, s.revision(), vec![]).unwrap();
    assert_eq!(documents(&s), combined);

    apply(&mut s, crate::SET_OUTPUT_RECIPE, json!({"recipe":recipe,"content":Value::Null}));
    let without_panel = documents(&s);
    assert_eq!(document_format(&without_panel[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/86"));
    assert_eq!(without_panel, sizing_only);
}

/// A project with sizing targets (/86) and a panel recipe (/87) advances to project/88 only when
/// BOM-only parts are present, round-trips all three settings intact (including with either sizing
/// or panel omitted), and returns to /87 and /86 as BOM-only parts and the panel are removed.
#[test]
fn project_with_sizing_panel_and_bom_only_parts_round_trips_format_88() {
    use super::documents::{BOM_PARTS_PROJECT_FORMAT, PANEL_PROJECT_FORMAT, refuse_newer_format};
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    apply(&mut s, crate::net_labels::ADD, json!({"name":"VIN","style":"local","x_nm":0,"y_nm":10_160_000}));
    apply(&mut s, crate::net_classes::CREATE, json!({"name":"Power","rules":{}}));
    let (board, component_id, class_target, net_target) = {
        use crate::nets::{AnchorKind, NetAddress};
        let project = s.project().unwrap();
        let board = project.board_target().unwrap().board;
        let component_id = project.components().next().unwrap().id();
        let class_id = project.net_classes().definitions[0].id;
        let label = project.net_labels().iter().find(|label| label.name == "VIN").unwrap();
        let net_id = project.net_registry.records.iter().find(|r| r.primary.kind == AnchorKind::Label && r.primary.object == label.id).unwrap().id;
        let net_address = NetAddress { project: project.id(), scope: project.net_scope(), net: net_id };
        (board, component_id, json!({"kind":"net_class","project":project.id(),"class":class_id}), json!({"kind":"net","address":net_address}))
    };

    // Sizing targets select project/86.
    let class_intent = json!({"allowed_temperature_rise":{"value":"10","unit":"K"}});
    let net_intent = json!({"maximum_continuous_current":{"value":"3","unit":"A"}});
    apply(&mut s, crate::nets::intent::SET, json!({"version":1,"target":class_target,"intent":class_intent}));
    apply(&mut s, crate::nets::intent::SET, json!({"version":1,"target":net_target,"intent":net_intent}));
    let sizing_only = documents(&s);
    assert_eq!(document_format(&sizing_only[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/86"));

    // Adding a panel recipe advances to project/87 without using /88.
    let recipe = Uuid::from_u128(0x88);
    let panel_content = json!({
        "name":"Panel","board":board,"units":"mm","file_stem":"panel","gerber_layers":[],"drill":true,
        "panel":{
            "rows":2,"columns":3,"spacing_nm":1_000_000,"rotations":[0,90],
            "rails_nm":[4_000_000,0,0,0],"fiducials":[[2_000_000,2_000_000,1_000_000]],
            "tooling_holes":[[6_000_000,2_000_000,2_000_000]]
        }
    });
    apply(&mut s, crate::SET_OUTPUT_RECIPE, json!({"recipe":recipe,"content":panel_content}));
    let sizing_and_panel = documents(&s);
    assert_eq!(document_format(&sizing_and_panel[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/87"));

    // Attaching BOM-only parts advances to project/88 while keeping sizing targets and panel recipe.
    let screw = json!({
        "value":"M3 screw",
        "quantity":4,
        "manufacturer":"McMaster-Carr",
        "mpn":"91292A113",
        "description":"M3x8 socket head screw",
        "fields":{"Cost":"$0.05"}
    });
    apply(&mut s, crate::part_instances::SET_FIELDS, json!({"edits":[{"component":component_id,"bom_parts":[screw]}]}));
    let combined = documents(&s);
    assert_eq!(document_format(&combined[ENTRY_POINT]).as_deref(), Some(BOM_PARTS_PROJECT_FORMAT));
    assert_eq!(BOM_PARTS_PROJECT_FORMAT, "pcbcraft-project/88");

    let reopened = decode_documents(&combined).unwrap();
    assert!(has_current_write_formats(&combined, &reopened));
    assert_eq!(reopened.net_classes(), s.project().unwrap().net_classes());
    assert_eq!(reopened.net_registry, s.project().unwrap().net_registry);
    assert_eq!(reopened.output_recipes(), s.project().unwrap().output_recipes());
    assert_eq!(reopened.components().next().unwrap().bom_parts, s.project().unwrap().components().next().unwrap().bom_parts);
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);

    let mut reopened_session = Session::default();
    reopened_session.open_snapshot(reopened);
    let class_report = reopened_session.execute(crate::nets::intent::INSPECT, &json!({"version":1,"target":class_target})).unwrap();
    let net_report = reopened_session.execute(crate::nets::intent::INSPECT, &json!({"version":1,"target":net_target})).unwrap();
    assert_eq!(class_report["intent"]["allowed_temperature_rise"], json!({"value":"10","unit":"K"}));
    assert_eq!(net_report["intent"]["maximum_continuous_current"], json!({"value":"3","unit":"A"}));
    let bom = reopened_session.execute(crate::EXPORT_BOM, &json!({"format":"csv","grouped":false})).unwrap();
    assert!(bom["file"]["contents"].as_str().unwrap().contains("M3 screw"));

    // A reader up to project/87 refuses project/88 as newer.
    let refused_reader = refuse_newer_format(ENTRY_POINT, BOM_PARTS_PROJECT_FORMAT, PANEL_PROJECT_FORMAT).unwrap_err();
    assert_eq!(refused_reader, newer(ENTRY_POINT, "pcbcraft-project/88", "pcbcraft-project/87"));

    // Earlier formats refuse BOM-only parts; project/88 refuses missing BOM-only parts.
    for earlier in ["pcbcraft-project/86", "pcbcraft-project/87"] {
        let mut downgraded = combined.clone();
        edit(&mut downgraded, ENTRY_POINT, |v| v["format"] = json!(earlier));
        assert!(decode_documents(&downgraded).unwrap_err().contains("BOM-only parts require pcbcraft-project/88"));
    }
    let mut without_bom = combined.clone();
    edit(&mut without_bom, ENTRY_POINT, |v| {
        v["components"][0].as_object_mut().unwrap().remove("bom_parts");
    });
    assert!(decode_documents(&without_bom).unwrap_err().contains("that format requires them"));

    // Panel recipes and sizing targets are each independently optional inside project/88.
    apply(&mut s, crate::SET_OUTPUT_RECIPE, json!({"recipe":recipe,"content":Value::Null}));
    let sizing_and_bom = documents(&s);
    assert_eq!(document_format(&sizing_and_bom[ENTRY_POINT]).as_deref(), Some(BOM_PARTS_PROJECT_FORMAT));
    assert_eq!(encode_documents(decode_documents(&sizing_and_bom).unwrap()).unwrap(), sizing_and_bom);
    apply(&mut s, crate::SET_OUTPUT_RECIPE, json!({"recipe":recipe,"content":panel_content}));
    assert_eq!(documents(&s), combined);

    // Clearing BOM-only parts returns to project/87 with sizing + panel bytes unchanged.
    apply(&mut s, crate::part_instances::SET_FIELDS, json!({"edits":[{"component":component_id,"bom_parts":[]}]}));
    let after_clearing_bom = documents(&s);
    assert_eq!(document_format(&after_clearing_bom[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/87"));
    assert_eq!(after_clearing_bom, sizing_and_panel);

    // Removing the panel recipe returns to project/86 with sizing bytes unchanged.
    apply(&mut s, crate::SET_OUTPUT_RECIPE, json!({"recipe":recipe,"content":Value::Null}));
    let after_clearing_panel = documents(&s);
    assert_eq!(document_format(&after_clearing_panel[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/86"));
    assert_eq!(after_clearing_panel, sizing_only);
}

/// A project saved with custom placement columns writes `pcbcraft-project/83`, so a reader that
/// stops at `pcbcraft-project/82` refuses it as saved by a newer PCBCraft before inspecting the
/// unknown `placement_columns` recipe field.
#[test]
fn a_format_placement_columns_is_refused_by_a_reader_up_to_82() {
    use super::documents::{PLACEMENT_COLUMNS_PROJECT_FORMAT, WAIVER_PROJECT_FORMAT, refuse_newer_format};
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"PlacementFormat", "create_board":true})).unwrap();
    let (board_id, layer) = {
        let board = s.project().unwrap().boards().next().unwrap();
        (board.target.board, board.layers()[0].id)
    };
    apply(
        &mut s,
        crate::board::output_recipe::SET_OUTPUT_RECIPE,
        json!({
            "recipe": Uuid::from_u128(0x80),
            "content": {
                "name": "JLC",
                "board": board_id,
                "units": "mm",
                "file_stem": "jlc",
                "gerber_layers": [layer],
                "drill": true,
                "placement_columns": [{"field": "reference", "title": "Designator"}],
            },
        }),
    );
    let saved = documents(&s);
    let format = document_format(&saved[ENTRY_POINT]).unwrap();
    assert_eq!(format, PLACEMENT_COLUMNS_PROJECT_FORMAT);
    assert_eq!(format, "pcbcraft-project/83");
    assert_eq!(WAIVER_PROJECT_FORMAT, "pcbcraft-project/82");
    let refused = refuse_newer_format(ENTRY_POINT, &format, WAIVER_PROJECT_FORMAT).unwrap_err();
    assert_eq!(refused, newer(ENTRY_POINT, PLACEMENT_COLUMNS_PROJECT_FORMAT, WAIVER_PROJECT_FORMAT));

    // Project merge and folder ownership share the same flag rule for this format.
    assert!(!super::documents::project_owns_simulation_setup(&saved[ENTRY_POINT]));
    let target = s.project().unwrap().sheet_target();
    apply(&mut s, crate::simulation_setup::SET_SETUP, json!({"sheet":target.id(), "configuration":{"playback_speed":2.0}}));
    let with_setup = documents(&s);
    assert_eq!(document_format(&with_setup[ENTRY_POINT]).unwrap(), PLACEMENT_COLUMNS_PROJECT_FORMAT);
    assert!(super::documents::project_owns_simulation_setup(&with_setup[ENTRY_POINT]));
    assert!(with_setup.contains_key(SIMULATION_SETUP_PATH));
    decode_documents(&with_setup).unwrap();

    // A class limit raises the format without losing either the layout or setup ownership.
    apply(&mut s, crate::net_classes::CREATE, json!({"name":"Power","rules":{"min_plated_drill_nm":500_000}}));
    let combined = documents(&s);
    assert_eq!(document_format(&combined[ENTRY_POINT]).unwrap(), "pcbcraft-project/84");
    assert!(super::documents::project_owns_simulation_setup(&combined[ENTRY_POINT]));
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(reopened.output_recipes(), s.project().unwrap().output_recipes());
}

/// The refusal for a document written by a newer release, naming the found and newest formats.
fn newer(path: &str, found: &str, newest: &str) -> String {
    format!("{path}: saved by a newer PCBCraft in format {found}; this version reads formats up to {newest}.")
}

/// A reader that supports placement columns but not class hole limits must refuse the saved entry.
#[test]
fn a_format_84_project_with_class_hole_limits_is_refused_by_a_format_83_reader() {
    use super::documents::{PLACEMENT_COLUMNS_PROJECT_FORMAT, refuse_newer_format};
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    apply(&mut s, crate::net_classes::CREATE, json!({"name":"Power","rules":{"min_plated_drill_nm":500_000}}));
    let saved = documents(&s);
    let entry: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
    let format = entry["format"].as_str().unwrap();
    assert_eq!(format, "pcbcraft-project/84");
    let refused = refuse_newer_format(ENTRY_POINT, format, PLACEMENT_COLUMNS_PROJECT_FORMAT).unwrap_err();
    assert_eq!(refused, newer(ENTRY_POINT, "pcbcraft-project/84", "pcbcraft-project/83"));
}

/// A reader up to project/85 refuses a saved sizing target as a newer file, before it inspects the
/// intent fields it does not know.
#[test]
fn a_format_86_project_with_a_sizing_target_is_refused_by_a_format_85_reader() {
    use super::documents::{MATCHING_PROJECT_FORMAT, refuse_newer_format};
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    apply(&mut s, crate::net_classes::CREATE, json!({"name":"Power","rules":{}}));
    let project = s.project().unwrap();
    let target = json!({"kind":"net_class","project":project.id(),"class":project.net_classes().definitions[0].id});
    let intent = json!({"allowed_temperature_rise":{"value":"10","unit":"K"}});
    apply(&mut s, crate::nets::intent::SET, json!({"version":1,"target":target,"intent":intent}));
    let format = document_format(&documents(&s)[ENTRY_POINT]).unwrap();
    assert_eq!(format, "pcbcraft-project/86");
    let refused = refuse_newer_format(ENTRY_POINT, &format, MATCHING_PROJECT_FORMAT).unwrap_err();
    assert_eq!(refused, newer(ENTRY_POINT, "pcbcraft-project/86", "pcbcraft-project/85"));
}

/// Build a project with distinct Base and substitution-only STEP assets in Embed mode.
pub(crate) fn embedded_substitution() -> (Session, String, String, &'static str) {
    embedded_substitution_with(true, |_| {})
}

/// Optionally add native library items before placing the Base part and its substitute.
fn embedded_substitution_with(
    create_board: bool,
    extend: impl FnOnce(&mut crate::library::sources::Documents),
) -> (Session, String, String, &'static str) {
    use crate::library::{
        parts::{BOUND_PART_FORMAT, ModelRecord, Reference},
        sources::{NativeSource, part_digest},
    };
    use sha2::{Digest, Sha256};

    const BASE_BODY: &[u8] = b"ISO-10303-21;\n/* base */\nEND-ISO-10303-21;\n";
    const SUB_BODY: &[u8] = b"ISO-10303-21;\n/* substitute */\nEND-ISO-10303-21;\n";
    let base_sha = format!("{:x}", Sha256::digest(BASE_BODY));
    let sub_sha = format!("{:x}", Sha256::digest(SUB_BODY));
    let sub_path = format!("assets/{sub_sha}.step");

    let example = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/native-parts");
    let read = |rel: &str| std::fs::read_to_string(example.join(rel)).unwrap();
    let mut base_part: Value = serde_json::from_str(&read("parts/resistor.json")).unwrap();
    base_part["format"] = json!(BOUND_PART_FORMAT);
    base_part["packages"]["0603"]["model"] = json!({"kind":"library","definition":{"library":"parts-demo","id":"base-body","revision":1}});
    let mut sub_part = base_part.clone();
    sub_part["id"] = json!("resistor-sub");
    sub_part["packages"]["0603"]["model"] = json!({"kind":"library","definition":{"library":"parts-demo","id":"sub-body","revision":1}});
    let make_model = |id: &str, sha: &str, len: usize| {
        serde_json::from_value::<ModelRecord>(json!({
            "format":"pcbcraft-model/1","library":"parts-demo","id":id,"revision":1,
            "name":id,"license":"CC0-1.0","source":{"kind":"original","reference":"pcbcraft","locator":"tests"},
            "redistribution":"allowed","geometry":{"kind":"step","sha256":sha,"size_bytes":len}
        }))
        .unwrap()
        .encode()
        .unwrap()
    };
    let mut files = BTreeMap::from([
        ("library.json".into(), read("library.json")),
        ("symbols/resistor.json".into(), read("symbols/resistor.json")),
        ("footprints/resistor-0603.json".into(), read("footprints/resistor-0603.json")),
        ("categories/resistor.json".into(), read("categories/resistor.json")),
        ("parts/resistor.json".into(), base_part.to_string()),
        ("parts/resistor-sub.json".into(), sub_part.to_string()),
        ("models/base-body.json".into(), make_model("base-body", &base_sha, BASE_BODY.len())),
        ("models/sub-body.json".into(), make_model("sub-body", &sub_sha, SUB_BODY.len())),
    ]);
    extend(&mut files);
    let base_sha_copy = base_sha.clone();
    let sub_sha_copy = sub_sha.clone();
    let source = NativeSource::load(&files).unwrap().with_model_reader(move |record| {
        if record.geometry.sha256 == base_sha_copy {
            Ok(BASE_BODY.to_vec())
        } else if record.geometry.sha256 == sub_sha_copy {
            Ok(SUB_BODY.to_vec())
        } else {
            Err("unknown model".into())
        }
    });

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": create_board})).unwrap();
    s.install_library_source("parts-demo", Arc::new(source)).unwrap();
    let base_ref = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let base_digest = part_digest(s.libraries().resolve_part(&base_ref).unwrap());
    apply(
        &mut s,
        crate::part_instances::PLACE_PART,
        json!({"library":"parts-demo","definition":"resistor","definition_revision":1,"definition_digest":base_digest,"x_nm":0,"y_nm":0}),
    );
    apply(&mut s, crate::part_instances::model_storage::SET_MODEL_STORAGE, json!({"default":"embed"}));
    let component = s.project().unwrap().components().next().unwrap().id();
    let variant = "11110000-0000-4000-8000-000000000001";
    apply(&mut s, "project.create_variant", json!({"variant": variant, "name": "Alt"}));
    let base_only = documents(&s);
    assert_eq!(document_format(&base_only[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/72"));
    let mut forged = base_only.clone();
    edit(&mut forged, ENTRY_POINT, |v| v["format"] = json!(VARIANT_MODEL_STORAGE_PROJECT_FORMAT));
    assert!(decode_documents(&forged).unwrap_err().contains("requires an embedded model pinned only by an assembly variant"));

    let sub_ref = Reference { library: "parts-demo".into(), id: "resistor-sub".into(), revision: 1 };
    let sub_digest = part_digest(s.libraries().resolve_part(&sub_ref).unwrap());
    apply(
        &mut s,
        "project.set_variant_substitution",
        json!({
            "variant": variant,
            "component": component,
            "substitute": {"library":"parts-demo","definition":"resistor-sub","definition_revision":1,"definition_digest":sub_digest}
        }),
    );
    assert_eq!(s.project().unwrap().asset_payload(&sub_path), Some(SUB_BODY));
    (s, sub_path, component, variant)
}

/// A schematic footprint can share the substitute's bytes until its last owner is deleted.
/// Clearing the assignment first leaves a cached definition, not a persisted STEP owner.
#[test]
fn clearing_then_deleting_a_schematic_package_upgrades_variant_storage() {
    use crate::{
        board::{definition, footprint_assets::Storage, footprint_assets::default_step},
        library::{parts::ModelRecord, parts::Reference, sources::part_digest},
        part_instances::{PLACE_PART, SET_PART},
    };

    let (mut s, path, _, _) = embedded_substitution_with(false, |files| {
        let mut footprint: definition::FootprintDefinition = serde_json::from_str(&files["footprints/resistor-0603.json"]).unwrap();
        footprint.id = "shared".into();
        footprint.format = definition::CURRENT_FORMAT.into();
        let model = ModelRecord::read(&files["models/sub-body.json"]).unwrap();
        default_step::replace(&mut footprint.assets, &mut footprint.imported_body_models, Some((&model, None))).unwrap();
        footprint.assets[0].storage = Storage::Packaged;
        footprint.assets[0].path = format!("assets/{}.step", model.geometry.sha256);
        let mut part: Value = serde_json::from_str(&files["parts/resistor.json"]).unwrap();
        part["id"] = json!("shared");
        part["packages"]["0603"]["footprint"]["id"] = json!("shared");
        files.insert("footprints/shared.json".into(), serde_json::to_string(&footprint).unwrap());
        files.insert("parts/shared.json".into(), part.to_string());
    });
    let reference = Reference { library: "parts-demo".into(), id: "shared".into(), revision: 1 };
    let digest = part_digest(s.libraries().resolve_part(&reference).unwrap());
    apply(
        &mut s,
        PLACE_PART,
        json!({"library":"parts-demo","definition":"shared","definition_revision":1,"definition_digest":digest,"x_nm":10_000_000,"y_nm":0}),
    );
    let project = s.project().unwrap();
    assert!(project.board_target().is_none());
    let component = project.components().last().unwrap().id();
    let symbol = project.symbols().last().unwrap().id();
    let shared = documents(&s);
    assert!(shared.contains_key("library/footprints/parts-demo/shared.r1.json"));
    assert_eq!(document_format(&shared[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/72"));
    apply(&mut s, SET_PART, json!({"component":component,"package":null}));
    // Even unselected, the reusable part itself still pins its footprint.
    assert_eq!(document_format(&documents(&s)[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/72"));
    apply(&mut s, DELETE_SYMBOL, json!({"symbol":symbol}));
    let saved = documents(&s);
    assert_eq!(document_format(&saved[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/90"));
    assert!(!saved.contains_key("library/footprints/parts-demo/shared.r1.json"));
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.asset_payload(&path), Some(shared[&path].as_slice()));
    assert_eq!(encode_documents(reopened).unwrap(), saved);
}

/// An embedded 3D model retained only by a variant substitution writes `pcbcraft-project/90` so
/// readers up to project/89 refuse it instead of dropping the STEP bytes on resave.
#[test]
fn a_format_90_project_with_a_substitute_only_embedded_model_is_refused_by_earlier_readers() {
    use super::documents::{BOM_PARTS_PROJECT_FORMAT, DIRECTIVES_PROJECT_FORMAT, PANEL_PROJECT_FORMAT, SIZING_PROJECT_FORMAT, refuse_newer_format};

    let (mut s, sub_path, component, variant) = embedded_substitution();
    let saved = documents(&s);
    let format = document_format(&saved[ENTRY_POINT]).unwrap();
    assert_eq!(format, VARIANT_MODEL_STORAGE_PROJECT_FORMAT);
    let archive = encode_packed(s.snapshot().unwrap()).unwrap();
    let unpacked = decode_packed(&archive).unwrap();
    assert_eq!(unpacked.documents, saved);
    assert_eq!(encode_packed(unpacked.project).unwrap(), archive);
    let reopened = decode_documents(&saved).unwrap();
    assert!(has_current_write_formats(&saved, &reopened));
    assert_eq!(encode_documents(reopened).unwrap(), saved);
    for earlier in [SIZING_PROJECT_FORMAT, PANEL_PROJECT_FORMAT, BOM_PARTS_PROJECT_FORMAT, DIRECTIVES_PROJECT_FORMAT] {
        let refused = refuse_newer_format(ENTRY_POINT, &format, earlier).unwrap_err();
        assert_eq!(refused, newer(ENTRY_POINT, "pcbcraft-project/90", earlier));
    }

    let mut downgraded = saved.clone();
    edit(&mut downgraded, ENTRY_POINT, |v| v["format"] = json!("pcbcraft-project/72"));
    assert!(decode_documents(&downgraded).unwrap_err().contains("require pcbcraft-project/90"));

    // An older project/72 without substitution-only asset bytes remains readable and keeps /72.
    let mut legacy_72 = saved.clone();
    legacy_72.remove(&sub_path);
    edit(&mut legacy_72, ENTRY_POINT, |v| v["format"] = json!("pcbcraft-project/72"));
    let legacy_project = decode_documents(&legacy_72).unwrap();
    assert!(has_current_write_formats(&legacy_72, &legacy_project));
    let legacy_resaved = encode_documents(legacy_project).unwrap();
    assert_eq!(document_format(&legacy_resaved[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/72"));
    assert!(!legacy_resaved.contains_key(&sub_path));
    assert_eq!(encode_documents(decode_documents(&legacy_resaved).unwrap()).unwrap(), legacy_resaved);

    // Missing or tampered substitution-only bytes never block opening a project/90 file.
    let mut missing = saved.clone();
    missing.remove(&sub_path);
    assert!(decode_documents(&missing).unwrap().asset_payload(&sub_path).is_none());
    let mut tampered = saved.clone();
    tampered.get_mut(&sub_path).unwrap()[0] ^= 1;
    assert!(decode_documents(&tampered).unwrap().asset_payload(&sub_path).is_none());

    // Optional project/80..89 records and ownership flags coexist with project/90.
    let sheet = s.project().unwrap().sheet_target().id();
    apply(&mut s, crate::simulation_setup::SET_SETUP, json!({"sheet": sheet, "configuration": {"playback_speed": 2.0}}));
    let comment = json!({"expected_revision": s.revision(), "at": {"x_nm": 0, "y_nm": 0}, "text": "Check substitute body", "author": "Ada"});
    s.execute(crate::review_comments::ADD, &comment).unwrap();
    apply(&mut s, crate::net_classes::CREATE, json!({"name": "Power", "rules": {}}));
    let project = s.project().unwrap();
    let target = json!({"kind": "net_class", "project": project.id(), "class": project.net_classes().definitions[0].id});
    let intent = json!({"allowed_temperature_rise": {"value": "10", "unit": "K"}});
    apply(&mut s, crate::nets::intent::SET, json!({"version": 1, "target": target, "intent": intent}));
    let combined = documents(&s);
    let entry: Value = serde_json::from_slice(&combined[ENTRY_POINT]).unwrap();
    assert_eq!(entry["format"], "pcbcraft-project/90");
    assert_eq!(entry["comments"], json!(true));
    assert_eq!(entry["simulation_setup"], json!(true));
    assert!(project_owns_comments(&combined[ENTRY_POINT]));
    assert!(project_owns_simulation_setup(&combined[ENTRY_POINT]));
    assert!(project_owns_variants(&combined[ENTRY_POINT]));
    let combined_open = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(combined_open).unwrap(), combined);
    let mut downgraded_86 = combined.clone();
    edit(&mut downgraded_86, ENTRY_POINT, |v| v["format"] = json!("pcbcraft-project/86"));
    assert!(decode_documents(&downgraded_86).unwrap_err().contains("require pcbcraft-project/90"));

    // A panel can coexist with the embedded substitute, but /87 alone cannot protect its bytes.
    let mut panel = Session::default();
    panel.open_snapshot(s.snapshot().unwrap());
    let board = panel.project().unwrap().board_target().unwrap().board;
    apply(
        &mut panel,
        crate::SET_OUTPUT_RECIPE,
        json!({"recipe":Uuid::from_u128(1),"content":{
            "name":"Panel","board":board,"units":"mm","file_stem":"panel","gerber_layers":[],"drill":true,
            "panel":{"rows":1,"columns":2,"spacing_nm":1_000_000}
        }}),
    );
    let mut both = documents(&panel);
    assert_eq!(document_format(&both[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/90"));
    assert_eq!(encode_documents(decode_documents(&both).unwrap()).unwrap(), both);
    edit(&mut both, ENTRY_POINT, |v| v["format"] = json!(PANEL_PROJECT_FORMAT));
    assert!(decode_documents(&both).unwrap_err().contains("require pcbcraft-project/90"));
    apply(&mut panel, "project.set_variant_substitution", json!({"variant": variant, "component": component, "substitute": null}));
    let panel_only = documents(&panel);
    assert_eq!(document_format(&panel_only[ENTRY_POINT]).as_deref(), Some(PANEL_PROJECT_FORMAT));
    assert_eq!(encode_documents(decode_documents(&panel_only).unwrap()).unwrap(), panel_only);

    // Clearing the substitution removes the asset and steps the header back to project/86 (sizing target remains).
    apply(&mut s, "project.set_variant_substitution", json!({"variant": variant, "component": component, "substitute": null}));
    let cleared = documents(&s);
    assert!(!cleared.contains_key(&sub_path));
    assert_eq!(document_format(&cleared[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/86"));
}

/// BOM-only parts (`/88`), schematic directives (`/89`), panels and sizing targets stay optional
/// beside a substitution-only embedded model. Each earlier header refuses the combined project, and
/// clearing one record at a time restores the exact bytes and header of the remaining ones.
#[test]
fn format_90_round_trips_beside_bom_parts_directives_panels_and_sizing() {
    use super::documents::{BOM_PARTS_PROJECT_FORMAT, DIRECTIVES_PROJECT_FORMAT, PANEL_PROJECT_FORMAT, omitted_entry_bytes};
    use crate::directives::{Directive, Entry};

    let check = |s: &Session, format: &str| {
        let saved = documents(s);
        assert_eq!(document_format(&saved[ENTRY_POINT]).as_deref(), Some(format));
        let reopened = decode_documents(&saved).unwrap();
        assert!(has_current_write_formats(&saved, &reopened));
        assert_eq!(encode_documents(reopened).unwrap(), saved);
        saved
    };
    let bom_parts = |s: &mut Session, component: &str, parts: Value| {
        apply(s, crate::part_instances::SET_FIELDS, json!({"edits":[{"component":component,"bom_parts":parts}]}));
    };
    let directives = |s: &mut Session, list: Vec<Directive>| {
        let id = s.project().unwrap().id();
        s.set_schematic_directives(id, s.revision(), list).unwrap();
    };

    let (mut s, path, component, variant) = embedded_substitution();
    apply(&mut s, crate::net_labels::ADD, json!({"name":"VIN","style":"local","x_nm":0,"y_nm":25_400_000}));
    apply(&mut s, crate::net_classes::CREATE, json!({"name":"Power","rules":{}}));
    let sheet = s.project().unwrap().sheet_target().id();
    apply(&mut s, crate::simulation_setup::SET_SETUP, json!({"sheet":sheet,"configuration":{"playback_speed":2.0}}));
    let comment = json!({"expected_revision":s.revision(),"at":{"x_nm":0,"y_nm":0},"text":"Check substitute body","author":"Ada"});
    s.execute(crate::review_comments::ADD, &comment).unwrap();
    let substitute_only = check(&s, VARIANT_MODEL_STORAGE_PROJECT_FORMAT);

    let project = s.project().unwrap();
    let class = project.net_classes().definitions[0].id;
    let target = json!({"kind":"net_class","project":project.id(),"class":class});
    let board = project.board_target().unwrap().board;
    let directive = Directive {
        id: Uuid::from_u128(0x90),
        net: project.net_registry.records[0].id,
        entries: vec![Entry::Class { class }],
        topology_changed: false,
    };

    // The substitute alone keeps the ownership flags, so only the directives count as omitted.
    directives(&mut s, vec![directive.clone()]);
    let directed = check(&s, VARIANT_MODEL_STORAGE_PROJECT_FORMAT);
    let full = s.snapshot().unwrap();
    let mut stripped = (*full).clone();
    stripped.schematic_directives = Arc::default();
    assert_eq!(omitted_entry_bytes(&full, &stripped).unwrap(), directed[ENTRY_POINT].len() - substitute_only[ENTRY_POINT].len());
    assert_eq!(encode_documents(Arc::new(stripped)).unwrap(), substitute_only);
    let mut empty = directed.clone();
    edit(&mut empty, ENTRY_POINT, |v| v["schematic_directives"] = json!([]));
    assert!(decode_documents(&empty).unwrap_err().contains("must hold at least one directive"));

    let hardware = json!([{"value":"M3 screw","quantity":2}]);
    bom_parts(&mut s, &component, hardware.clone());
    apply(
        &mut s,
        crate::SET_OUTPUT_RECIPE,
        json!({"recipe":Uuid::from_u128(1),"content":{
            "name":"Panel","board":board,"units":"mm","file_stem":"panel","gerber_layers":[],"drill":true,
            "panel":{"rows":1,"columns":2,"spacing_nm":1_000_000}
        }}),
    );
    apply(&mut s, crate::nets::intent::SET, json!({"version":1,"target":target,"intent":{"allowed_temperature_rise":{"value":"10","unit":"K"}}}));
    let combined = check(&s, VARIANT_MODEL_STORAGE_PROJECT_FORMAT);
    let entry: Value = serde_json::from_slice(&combined[ENTRY_POINT]).unwrap();
    assert_eq!((&entry["comments"], &entry["simulation_setup"]), (&json!(true), &json!(true)));
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(reopened.asset_payload(&path), Some(combined[&path].as_slice()));
    assert_eq!(reopened.schematic_directives(), std::slice::from_ref(&directive));
    assert_eq!(reopened.components().next().unwrap().bom_parts.len(), 1);
    assert_eq!(reopened.output_recipes(), s.project().unwrap().output_recipes());
    assert!(reopened.net_classes().has_sizing());

    // Each earlier header refuses the first record it cannot hold; /89 lacks only the embedded model.
    for (earlier, reason) in [
        (PANEL_PROJECT_FORMAT, "schematic_directives"),
        (BOM_PARTS_PROJECT_FORMAT, "schematic_directives"),
        (DIRECTIVES_PROJECT_FORMAT, "require pcbcraft-project/90"),
    ] {
        let mut downgraded = combined.clone();
        edit(&mut downgraded, ENTRY_POINT, |v| v["format"] = json!(earlier));
        let error = decode_documents(&downgraded).unwrap_err();
        assert!(error.contains(reason), "{earlier}: {error}");
    }

    // Without the substitute the header follows the newest remaining record.
    apply(&mut s, "project.set_variant_substitution", json!({"variant":variant,"component":component,"substitute":null}));
    let without_substitute = check(&s, DIRECTIVES_PROJECT_FORMAT);
    assert!(!without_substitute.contains_key(&path));
    directives(&mut s, vec![]);
    let with_hardware = check(&s, BOM_PARTS_PROJECT_FORMAT);
    bom_parts(&mut s, &component, json!([]));
    check(&s, PANEL_PROJECT_FORMAT);
    bom_parts(&mut s, &component, hardware);
    assert_eq!(check(&s, BOM_PARTS_PROJECT_FORMAT), with_hardware);
    directives(&mut s, vec![directive]);
    assert_eq!(check(&s, DIRECTIVES_PROJECT_FORMAT), without_substitute);
}

/// Losing the substitute record must not block electrical editing. Its package binding survives
/// recovery, but without a record to verify the bytes they no longer select project/90.
#[test]
fn a_format_90_project_recovers_when_the_only_substitute_record_is_lost() {
    let (s, path, _, _) = embedded_substitution();
    let saved = documents(&s);
    let record = "library/models/parts-demo/sub-body.r1.json";
    for corrupt in [false, true] {
        let mut damaged = saved.clone();
        if corrupt {
            damaged.get_mut(record).unwrap().clear();
        } else {
            damaged.remove(record).unwrap();
        }
        let recovered = decode_documents(&damaged).unwrap();
        assert!(recovered.asset_payload(&path).is_none());
        let resaved = encode_documents(recovered).unwrap();
        assert_eq!(document_format(&resaved[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/72"));
        assert!(!resaved.contains_key(record));
        assert!(!resaved.contains_key(&path));
        let part = "library/parts/parts-demo/resistor-sub.r1.json";
        assert_eq!(resaved[part], saved[part]);
        assert_eq!(encode_documents(decode_documents(&resaved).unwrap()).unwrap(), resaved);
    }
}

/// A substitute cannot invalidate a Base asset with the same hash and a different declared size,
/// and losing the Base record on a shared `/72` body recovers and upgrades to `/90` on save.
#[test]
fn a_format_90_project_needs_bytes_not_already_retained_by_base() {
    let (s, path, _, _) = embedded_substitution();
    let mut shared = documents(&s);
    shared.remove(&path);
    edit(&mut shared, ENTRY_POINT, |v| v["format"] = json!("pcbcraft-project/72"));
    let base_record = "library/models/parts-demo/base-body.r1.json";
    let base: Value = serde_json::from_slice(&shared[base_record]).unwrap();
    let base_size = base["geometry"]["size_bytes"].as_u64().unwrap();
    let base_path = format!("assets/{}.step", base["geometry"]["sha256"].as_str().unwrap());
    let sub_record = "library/models/parts-demo/sub-body.r1.json";
    for size in [1, base_size] {
        edit(&mut shared, sub_record, |v| {
            v["geometry"]["sha256"] = base["geometry"]["sha256"].clone();
            v["geometry"]["size_bytes"] = json!(size);
        });
        let resaved = encode_documents(decode_documents(&shared).unwrap()).unwrap();
        assert_eq!(document_format(&resaved[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/72"));
        assert_eq!(resaved[&base_path], shared[&base_path]);
    }
    let shared = encode_documents(decode_documents(&shared).unwrap()).unwrap();

    // An intact non-embeddable Base record still enforces the clean /90 downgrade refusal.
    let mut restricted_base = shared.clone();
    edit(&mut restricted_base, base_record, |v| v["redistribution"] = json!("not_allowed"));
    assert!(decode_documents(&restricted_base).unwrap_err().contains("require pcbcraft-project/90"));

    // Losing or corrupting the Base record on a shared /72 body opens editable, retains only bytes
    // independently verified by the surviving substitute record, upgrades to /90 on save, and reopens stably.
    let base_part = "library/parts/parts-demo/resistor.r1.json";
    let check_editable = |project: Arc<Project>| {
        let mut editable = Session::default();
        editable.open_snapshot(project);
        let symbol = editable.project().unwrap().symbols()[0].id();
        apply(&mut editable, SET_SYMBOL_FIELDS, json!({"symbol": symbol, "reference": "R9"}));
        assert_eq!(editable.project().unwrap().asset_payload(&base_path), Some(shared[&base_path].as_slice()));
    };
    for corrupt in [false, true] {
        let mut damaged = shared.clone();
        if corrupt {
            damaged.get_mut(base_record).unwrap().clear();
        } else {
            damaged.remove(base_record).unwrap();
        }
        let stray = format!("assets/{}.step", "0".repeat(64));
        damaged.insert(stray.clone(), b"unverified stray step".to_vec());
        let recovered = decode_documents(&damaged).unwrap();
        assert_eq!(recovered.asset_payload(&base_path), Some(shared[&base_path].as_slice()));
        assert!(recovered.asset_payload(&stray).is_none());
        assert!(!has_current_write_formats(&damaged, &recovered));
        check_editable(recovered.clone());
        let resaved = encode_documents(recovered).unwrap();
        assert_eq!(document_format(&resaved[ENTRY_POINT]).as_deref(), Some(VARIANT_MODEL_STORAGE_PROJECT_FORMAT));
        assert!(!resaved.contains_key(base_record));
        assert!(!resaved.contains_key(&stray));
        assert_eq!(resaved[&base_path], shared[&base_path]);
        assert_eq!(resaved[sub_record], shared[sub_record]);
        assert_eq!(resaved[base_part], shared[base_part]);
        let reopened = decode_documents(&resaved).unwrap();
        assert!(has_current_write_formats(&resaved, &reopened));
        assert_eq!(reopened.asset_payload(&base_path), Some(shared[&base_path].as_slice()));
        assert_eq!(encode_documents(reopened).unwrap(), resaved);
    }

    // Tampered shared bytes are not adopted during Base-record recovery and stay at /72 on resave.
    let mut tampered = shared.clone();
    tampered.remove(base_record).unwrap();
    tampered.get_mut(&base_path).unwrap()[0] ^= 1;
    let recovered = decode_documents(&tampered).unwrap();
    assert!(recovered.asset_payload(&base_path).is_none());
    let resaved = encode_documents(recovered).unwrap();
    assert_eq!(document_format(&resaved[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/72"));
    assert!(!resaved.contains_key(&base_path));

    // Container/4 drops a damaged listed Base record before decoding; the archive still opens
    // editable with the substitute's verified bytes and upgrades to /90 on resave.
    let packed = encode_packed_documents(shared.clone()).unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(&packed)).unwrap();
    let mut entries = Documents::new();
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).unwrap();
        let mut content = Vec::new();
        file.read_to_end(&mut content).unwrap();
        entries.insert(file.name().unwrap().into_owned(), content);
    }
    let manifest: Value = serde_json::from_slice(&entries["manifest.json"]).unwrap();
    assert_eq!(manifest["format"], "pcbcraft-container/4");
    entries.insert(base_record.into(), b"not json".to_vec());
    let opened = decode_packed(&zip_files(&entries, "", false)).unwrap();
    assert!(opened.needs_manifest);
    assert!(!opened.documents.contains_key(base_record));
    assert!(!has_current_write_formats(&opened.documents, &opened.project));
    assert_eq!(opened.project.asset_payload(&base_path), Some(shared[&base_path].as_slice()));
    check_editable(opened.project.clone());
    let resaved_archive = encode_packed(opened.project).unwrap();
    let reopened = decode_packed(&resaved_archive).unwrap();
    assert!(!reopened.needs_manifest);
    assert_eq!(document_format(&reopened.documents[ENTRY_POINT]).as_deref(), Some(VARIANT_MODEL_STORAGE_PROJECT_FORMAT));
    assert!(has_current_write_formats(&reopened.documents, &reopened.project));
    assert!(!reopened.documents.contains_key(base_record));
    assert_eq!(reopened.documents[&base_path], shared[&base_path]);
    assert_eq!(reopened.project.asset_payload(&base_path), Some(shared[&base_path].as_slice()));
    assert_eq!(encode_packed(reopened.project).unwrap(), resaved_archive);
}

/// Readers up to project/86, project/87 or project/88 identify a saved directive as requiring a newer build.
#[test]
fn schematic_directives_signal_a_newer_project_to_readers_up_to_88() {
    use super::documents::{BOM_PARTS_PROJECT_FORMAT, PANEL_PROJECT_FORMAT, SIZING_PROJECT_FORMAT, refuse_newer_format};
    use crate::{
        directives::{Directive, Entry},
        net_classes::Property,
    };
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    apply(&mut s, crate::net_labels::ADD, json!({"name":"CLK","style":"local","x_nm":0,"y_nm":0}));
    let project = s.project().unwrap();
    let net = project.net_registry.records[0].id;
    let directive = Directive {
        id: Uuid::from_u128(1),
        net,
        topology_changed: false,
        entries: vec![Entry::Rule { property: Property::ClearanceNm, value_nm: 150_000, priority: 1 }],
    };
    s.set_schematic_directives(project.id(), s.revision(), vec![directive]).unwrap();
    let format = document_format(&documents(&s)[ENTRY_POINT]).unwrap();
    assert_eq!(format, "pcbcraft-project/89");
    for newest in [SIZING_PROJECT_FORMAT, PANEL_PROJECT_FORMAT, BOM_PARTS_PROJECT_FORMAT] {
        let refused = refuse_newer_format(ENTRY_POINT, &format, newest).unwrap_err();
        assert_eq!(refused, newer(ENTRY_POINT, "pcbcraft-project/89", newest));
    }
}

/// Each versioned document saved by a newer release is refused as newer before any field or
/// cross-document check, through full decoding and the entry-point path helpers alike. The input
/// is the production encoder's output with only the format number raised.
/// Unrecognized headers beyond the newest supported version report a newer-format error for each document kind.
#[test]
fn newer_document_formats_are_refused_as_newer() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol = s.project().unwrap().symbols().last().unwrap().id();
    apply(&mut s, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}));
    let saved = documents(&s);
    let newest = |path: &str| match path {
        ENTRY_POINT => super::documents::CLEARANCE_PROJECT_FORMAT,
        path if path.ends_with("/instances.json") => CURRENT_INSTANCES_FORMAT,
        path if path.ends_with("/board.json") => super::documents::REMOVAL_LIMIT_BOARD_FORMAT,
        path if path.starts_with("sheets/") => super::documents::JUSTIFIED_SHEET_FORMAT,
        path if path.starts_with("library/symbols/") => crate::library::SYMBOL_FORMAT_V13,
        path if path.starts_with("library/footprints/") => *crate::board::definition::FORMATS.last().unwrap(),
        path => panic!("unexpected versioned document {path}"),
    };
    // Collect every refusal before comparing, so one run reports each document kind.
    let (mut actual, mut expected, mut kinds) = (Vec::new(), Vec::new(), BTreeSet::new());
    for path in saved.keys() {
        let current = newest(path);
        let (family, version) = current.split_once('/').unwrap();
        let found = format!("{family}/{}", version.parse::<u32>().unwrap() + 1);
        let mut raised = saved.clone();
        edit(&mut raised, path, |value| value["format"] = json!(found));
        actual.push(decode_documents(&raised).unwrap_err());
        expected.push(newer(path, &found, current));
        if path == ENTRY_POINT {
            let entry = &raised[ENTRY_POINT];
            actual.push(project_board_path(entry).err().unwrap_or_default());
            actual.push(project_layout_root(entry).err().unwrap_or_default());
            actual.push(project_instances_path(entry).err().unwrap_or_default());
            actual.push(project_registered_board_id(entry).err().unwrap_or_default());
            expected.extend([newer(path, &found, current), newer(path, &found, current), newer(path, &found, current), newer(path, &found, current)]);
        }
        kinds.insert(current);
    }
    assert_eq!(actual, expected);
    assert_eq!(kinds.len(), 6, "{kinds:?}");

    // A newer release that also adds fields is still named as newer, not as malformed.
    let board = board_path(&saved);
    let mut extended = saved.clone();
    edit(&mut extended, &board, |value| {
        value["format"] = json!("pcbcraft-board/103");
        value["field_from_the_future"] = json!(true);
    });
    assert_eq!(decode_documents(&extended).unwrap_err(), newer(&board, "pcbcraft-board/103", super::documents::REMOVAL_LIMIT_BOARD_FORMAT));

    // Retired or skipped older numbers keep their own refusal.
    let mut skipped = saved.clone();
    edit(&mut skipped, &board, |value| value["format"] = json!("pcbcraft-board/30"));
    assert!(!decode_documents(&skipped).unwrap_err().contains("newer"));
    // Sheet format 13 was reserved for drawings but never written; it is refused by name.
    let sheet = saved.keys().find(|path| path.starts_with("sheets/")).unwrap().clone();
    let mut unassigned = saved.clone();
    edit(&mut unassigned, &sheet, |value| value["format"] = json!("pcbcraft-sheet/13"));
    let refused = decode_documents(&unassigned).unwrap_err();
    assert!(refused.contains("sheet format 13 is not a PCBCraft sheet format") && !refused.contains("newer"), "{refused}");

    // A packed project from a newer release names its container format the same way, whether
    // its files sit at the archive root or under one top-level folder, and when the newer
    // manifest also adds a field.
    let packed = encode_packed_documents(saved.clone()).unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(&packed)).unwrap();
    let mut text = String::new();
    zip.by_name("manifest.json").unwrap().read_to_string(&mut text).unwrap();
    let current: Value = serde_json::from_str(&text).unwrap();
    let mut packed_refusals = (Vec::new(), Vec::new());
    for prefix in ["", "bundle/"] {
        for added_field in [false, true] {
            let mut manifest = current.clone();
            manifest["format"] = json!("pcbcraft-container/99");
            if added_field {
                manifest["field_from_the_future"] = json!(true);
            }
            let mut raised = saved.clone();
            raised.insert("manifest.json".to_owned(), serde_json::to_vec(&manifest).unwrap());
            packed_refusals.0.push(decode_packed(&zip_files(&raised, prefix, false)).err().unwrap_or_default());
            packed_refusals.1.push(newer("manifest.json", "pcbcraft-container/99", "pcbcraft-container/4"));
        }
    }
    assert_eq!(packed_refusals.0, packed_refusals.1);
}

/// Drive test encoder steps to completion, returning an error if the call limit is exhausted.
fn bounded_document_steps(label: &str, max_calls: usize, mut step: impl FnMut() -> Result<Option<Documents>, String>) -> Result<Documents, String> {
    for _ in 0..max_calls {
        if let Some(encoded) = step()? {
            return Ok(encoded);
        }
    }
    Err(format!("{label} did not finish within {max_calls} calls"))
}

/// An encoder that keeps yielding without completing is rejected at the call limit.
#[test]
fn bounded_document_steps_rejects_a_stalled_encoder() {
    let mut calls = 0;
    let stalled = bounded_document_steps("stalled save", 3, || {
        calls += 1;
        Ok(None)
    });
    assert_eq!(stalled, Err("stalled save did not finish within 3 calls".to_owned()));
    assert_eq!(calls, 3);
}

/// Generated-leg matching indexes sheet wires and scans legs within the step batch budget,
/// cancels cleanly mid-leg, and preserves bytes across bounded small and large batches and a
/// decode round trip.
#[test]
fn generated_leg_matching_is_bounded_cancellable_and_byte_exact() {
    let mut s = session();
    for index in 0..64_i64 {
        let y_nm = (index + 100) * 2_540_000;
        apply(&mut s, DRAW_WIRE, json!({"from":{"x_nm":0,"y_nm":y_nm},"to":{"x_nm":2_540_000,"y_nm":y_nm},"bends":[]}));
    }
    let mut snapshot = s.snapshot().unwrap();
    let project = Arc::make_mut(&mut snapshot);
    let sheet_data = &mut Arc::make_mut(&mut project.sheets)[0];
    let mut legs: Vec<crate::wire::GeneratedLeg> = sheet_data
        .wires
        .iter()
        .filter(|wire| wire.bends().is_some())
        .map(|wire| {
            let [other, end] = wire.endpoints();
            crate::wire::GeneratedLeg { wire: wire.ordinal(), end, other, bends: wire.bends().map(|bends| bends.to_vec()) }
        })
        .collect();
    let live_count = legs.len();
    assert!(live_count >= 64);
    let wire_count = sheet_data.wires.len();
    let sample = legs[0].clone();
    legs.push(crate::wire::GeneratedLeg { wire: 999_999, end: sample.end, other: sample.other, bends: sample.bends.clone() });
    legs.push(crate::wire::GeneratedLeg { wire: sample.wire, end: sample.other, other: sample.end, bends: sample.bends });
    let leg_count = legs.len();
    sheet_data.generated_legs = Arc::new(legs);

    // Leave headroom for later phases to stream the same records, but bound every full save.
    let max_calls = 512 + 8 * (wire_count + leg_count);
    let encode_reference = |label, project| {
        let mut encoder = DocumentsEncoder::new(project);
        bounded_document_steps(label, max_calls, || encoder.step(256)).unwrap()
    };
    let expected = encode_reference("large-batch reference save", snapshot.clone());
    let sheet_path = sheet(&expected);
    let parsed_sheet: Value = serde_json::from_slice(&expected[&sheet_path]).unwrap();
    assert_eq!(parsed_sheet["generated_legs"].as_array().unwrap().len(), live_count);

    let batch = 8;
    let mut encoder = DocumentsEncoder::new(snapshot.clone());
    let mut wire_index_steps = 0_usize;
    let mut leg_match_steps = 0_usize;
    let mut prev_wire_cursor = 0_usize;
    let mut prev_leg_cursor = 0_usize;
    // Phase 25 drains the wire index one entry per record, so it runs with a one-record budget:
    // each step must remove exactly one entry, and the phase ends only after the index is empty.
    let mut budget = batch;
    let mut draining: Option<usize> = None;
    let mut drain_steps = 0_usize;
    let mut drains_finished = 0_usize;
    let incremental = bounded_document_steps("observed stepped save", max_calls, || {
        let encoded = encoder.step(budget)?;
        budget = batch;
        let progress = encoder.generated_leg_scan_progress();
        if let Some(remaining) = draining.take() {
            match progress {
                Some((25, _, indexed, _)) => {
                    assert!(remaining > 0, "an empty wire index must end the drain");
                    assert_eq!(indexed, remaining - 1, "one record drains exactly one wire index entry");
                }
                _ => {
                    assert_eq!(remaining, 0, "the drain ended with wire index entries left");
                    drains_finished += 1;
                }
            }
        }
        if encoded.is_some() {
            return Ok(encoded);
        }
        if let Some((phase, cursor, indexed, matched)) = progress {
            match phase {
                23 => {
                    wire_index_steps += 1;
                    assert!(cursor >= prev_wire_cursor);
                    assert!(cursor - prev_wire_cursor <= batch);
                    assert_eq!(indexed, cursor, "each scanned wire adds one index entry");
                    prev_wire_cursor = cursor;
                }
                24 => {
                    leg_match_steps += 1;
                    assert!(cursor >= prev_leg_cursor);
                    assert!(cursor - prev_leg_cursor <= batch);
                    assert!(matched <= cursor);
                    assert_eq!(indexed, wire_count, "leg matching keeps the whole wire index");
                    prev_leg_cursor = cursor;
                    // Stop at the last leg so the step that enters phase 25 drains nothing.
                    budget = (leg_count - cursor).clamp(1, batch);
                }
                25 => {
                    if drain_steps == 0 {
                        assert_eq!(indexed, wire_count, "entering the drain must not remove entries");
                    }
                    drain_steps += 1;
                    assert!(drain_steps <= wire_count + 1, "the wire index drain must end within one step per entry");
                    draining = Some(indexed);
                    budget = 1;
                }
                phase => panic!("generated-leg scan reported unexpected phase {phase}"),
            }
        }
        Ok(None)
    })
    .unwrap();
    assert!(wire_index_steps >= 6, "wire indexing should span multiple bounded steps");
    assert!(leg_match_steps >= 6, "generated-leg matching should span multiple bounded steps");
    assert_eq!(drains_finished, 1, "the wire index drain should finish exactly once");
    assert_eq!(drain_steps, wire_count + 1, "the drain should take one step per wire index entry");
    assert_eq!(incremental, expected);

    // Cancel strictly mid-leg during phase 24 and verify a subsequent save is unaffected.
    let mut cancelled = DocumentsEncoder::new(snapshot.clone());
    let mut paused_mid_leg = false;
    for _ in 0..512 {
        assert!(cancelled.step(4).unwrap().is_none());
        if let Some((24, cursor, _indexed, matched)) = cancelled.generated_leg_scan_progress()
            && cursor > 0
            && cursor < live_count
            && matched < live_count
        {
            paused_mid_leg = true;
            break;
        }
    }
    assert!(paused_mid_leg, "encoder should yield mid-leg before finishing phase 24");
    drop(cancelled);
    assert_eq!(encode_reference("post-cancellation save", snapshot), expected);

    // Decode uses the indexed wire lookup and round-trips byte-for-byte.
    let reopened = decode_documents(&expected).unwrap();
    assert_eq!(reopened.sheets[0].generated_legs.len(), live_count);
    assert_eq!(encode_reference("reopened snapshot save", reopened), expected);
}

/// Native board copper serialization stays within the caller's step budget across arrays,
/// can be cancelled mid-tracks or mid-vias without affecting the snapshot, and produces
/// byte-exact `board.json` output matching the canonical array framing.
#[test]
fn board_copper_encoding_is_step_bounded_cancellable_and_byte_exact() {
    use crate::{ADD_TRACKS, ADD_VIA, INITIALIZE_BOARD_SETUP, board::setup::LayerPurpose};

    const TRACK_COUNT: usize = 64;
    const VIA_COUNT: usize = 48;
    const BUDGET: usize = 5;

    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Copper streaming","create_board":true})).unwrap();
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let front = s.project().unwrap().board_setup().unwrap().layers().iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
    for i in 0..TRACK_COUNT {
        let y = (i as i64) * 2_000_000;
        apply(&mut s, ADD_TRACKS, json!({"layer":front,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":y},{"x_nm":5_000_000,"y_nm":y}]}));
    }
    for i in 0..VIA_COUNT {
        let x = 10_000_000 + (i as i64) * 2_000_000;
        apply(&mut s, ADD_VIA, json!({"at":{"x_nm":x,"y_nm":0},"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    }
    let snapshot = s.snapshot().unwrap();
    assert_eq!(snapshot.board.tracks.len(), TRACK_COUNT);
    assert_eq!(snapshot.board.vias.len(), VIA_COUNT);

    let mut encoder = DocumentsEncoder::new(snapshot.clone());
    let mut track_steps = 0usize;
    let mut via_steps = 0usize;
    let mut mid_tracks_seen = false;
    let mut mid_vias_seen = false;
    let mut mixed_step_seen = false;
    let (mut prev_tracks, mut prev_vias) = (0, 0);
    let incremental = (0..512)
        .find_map(|_| {
            // Pause one track before the boundary, then give the next call enough units to begin vias too.
            let budget = if (TRACK_COUNT - BUDGET..TRACK_COUNT - 1).contains(&prev_tracks) { 1 } else { BUDGET };
            let docs = encoder.step(budget).unwrap();
            let (tracks, vias) = encoder.board_copper_progress();
            assert!(tracks >= prev_tracks && vias >= prev_vias, "copper progress went backwards");
            let (track_delta, via_delta) = (tracks - prev_tracks, vias - prev_vias);
            assert!(
                track_delta + via_delta <= budget,
                "copper step exceeded budget {budget}: ({prev_tracks} tracks, {prev_vias} vias) -> ({tracks} tracks, {vias} vias)"
            );
            track_steps += usize::from(track_delta > 0);
            via_steps += usize::from(via_delta > 0);
            mixed_step_seen |= track_delta > 0 && via_delta > 0;
            mid_tracks_seen |= tracks > 0 && tracks < TRACK_COUNT;
            mid_vias_seen |= vias > 0 && vias < VIA_COUNT;
            (prev_tracks, prev_vias) = (tracks, vias);
            docs
        })
        .unwrap();
    assert_eq!((prev_tracks, prev_vias), (TRACK_COUNT, VIA_COUNT));
    assert!(mixed_step_seen, "one call must emit both tracks and vias");
    assert!(mid_tracks_seen, "encoder must yield mid-tracks");
    assert!(mid_vias_seen, "encoder must yield mid-vias");
    assert!(track_steps >= TRACK_COUNT / BUDGET, "too few track steps: {track_steps}");
    assert!(via_steps >= VIA_COUNT / BUDGET, "too few via steps: {via_steps}");

    for (target_kind, target_total) in [("tracks", TRACK_COUNT), ("vias", VIA_COUNT)] {
        let mut cancelled = DocumentsEncoder::new(snapshot.clone());
        let cancelled_mid = (0..512).any(|_| {
            assert!(cancelled.step(BUDGET).unwrap().is_none(), "finished before mid-{target_kind} pause");
            let (tracks, vias) = cancelled.board_copper_progress();
            let written = if target_kind == "tracks" { tracks } else { vias };
            written > 0 && written < target_total
        });
        assert!(cancelled_mid, "did not reach mid-{target_kind} state to cancel");
        drop(cancelled);
    }

    let reference = encode_documents(snapshot.clone()).unwrap();
    assert_eq!(incremental, reference);
    let mut one_by_one = DocumentsEncoder::new(snapshot.clone());
    let single_step = (0..512).find_map(|_| one_by_one.step(1).unwrap()).unwrap();
    assert_eq!(single_step, reference);
    check_board_document_size(&snapshot).unwrap();

    let board_path = snapshot.board_document_path().unwrap();
    let board_text = std::str::from_utf8(&incremental[&board_path]).unwrap();
    let mut expected_copper = String::from("  \"tracks\": [\n");
    for (index, track) in snapshot.board.tracks.iter().enumerate() {
        if index > 0 {
            expected_copper.push_str("\n    ,\n");
        }
        expected_copper.push_str("    ");
        expected_copper.push_str(&serde_json::to_string(track).unwrap());
        expected_copper.push('\n');
    }
    expected_copper.push_str("  ],\n  \"vias\": [\n");
    for (index, via) in snapshot.board.vias.iter().enumerate() {
        if index > 0 {
            expected_copper.push_str("\n    ,\n");
        }
        expected_copper.push_str("    ");
        expected_copper.push_str(&serde_json::to_string(via).unwrap());
        expected_copper.push('\n');
    }
    expected_copper.push_str("  ],\n  \"footprints\": [\n");
    assert!(board_text.contains(&expected_copper), "board.json copper formatting drifted");
    assert_eq!(encode_documents(decode_documents(&incremental).unwrap()).unwrap(), incremental);
}

/// Native document encoding meters net-registry graph rebuild, record/lineage validation,
/// compact 8 MiB byte metering, and Phase 16 `RecordEncoding` emission across budgeted steps,
/// tolerates mid-validation and mid-record cancellation without mutating the snapshot, and
/// matches Serde byte-for-byte.
#[test]
fn documents_encoder_steps_large_net_lineage_incrementally_and_matches_serde() {
    const LINEAGE_LEN: usize = 64;
    for board in [false, true] {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board": board})).unwrap();
        let mut pins = Vec::new();
        for index in 0..4 {
            apply(&mut s, crate::PLACE_RESISTOR, json!({"x_nm": index as i64 * 25_400_000, "y_nm": 0}));
            pins.push(json!({"symbol": s.project().unwrap().symbols().last().unwrap().id(), "terminal": "1"}));
        }
        apply(&mut s, crate::CONNECT_PINS, json!({"from": pins[0], "to": pins[1]}));
        apply(&mut s, crate::CONNECT_PINS, json!({"from": pins[2], "to": pins[3]}));
        apply(&mut s, crate::nets::PROMOTE, json!({"anchor": pins[0]}));
        apply(&mut s, crate::nets::PROMOTE, json!({"anchor": pins[2]}));

        let small = s.snapshot().unwrap();
        let mut large_project = (*small).clone();
        let registry = Arc::make_mut(&mut large_project.net_registry);
        assert_eq!(registry.records.len(), 2);
        let second_id = registry.records[1].id;
        let anchor = registry.records[0].primary.clone();
        Arc::make_mut(&mut registry.records)[0].lineage = (0..LINEAGE_LEN)
            .map(|index| crate::nets::Lineage {
                snapshot: crate::board::update::SourceCapture { capture_id: Uuid::from_u128(100 + index as u128), content_digest: "a".repeat(64) },
                net: (index % 2 == 0).then_some(second_id),
                anchor: anchor.clone(),
            })
            .collect();
        let large = Arc::new(large_project);

        let mut small_encoder = DocumentsEncoder::new(small);
        let mut small_steps = 0usize;
        while small_encoder.step(1).unwrap().is_none() {
            small_steps += 1;
        }

        let mut large_encoder = DocumentsEncoder::new(large.clone());
        let mut large_steps = 0usize;
        let mut build_graph_steps = 0usize;
        let mut validate_record_steps = 0usize;
        let mut meter_record_steps = 0usize;
        let incremental_1 = loop {
            if let Some(docs) = large_encoder.step(1).unwrap() {
                break docs;
            }
            match large_encoder.registry_validation_stage() {
                Some("build_graph") => build_graph_steps += 1,
                Some("validate_records") => validate_record_steps += 1,
                Some("meter_records") => meter_record_steps += 1,
                _ => {}
            }
            large_steps += 1;
        };
        assert!(build_graph_steps > 1);
        assert!(validate_record_steps >= 2 * LINEAGE_LEN);
        assert!(meter_record_steps >= LINEAGE_LEN);
        assert_eq!(large_steps, small_steps + 4 * LINEAGE_LEN + 4);

        for target_stage in ["validate_records", "meter_records"] {
            let mut cancelled = DocumentsEncoder::new(large.clone());
            while cancelled.registry_validation_stage() != Some(target_stage) {
                assert!(cancelled.step(1).unwrap().is_none());
            }
            for _ in 0..10 {
                assert!(cancelled.step(1).unwrap().is_none());
                assert_eq!(cancelled.registry_validation_stage(), Some(target_stage));
            }
            drop(cancelled);
        }

        let mut cancelled = DocumentsEncoder::new(large.clone());
        for _ in 0..large_steps / 2 {
            assert!(cancelled.step(1).unwrap().is_none());
        }
        drop(cancelled);

        let mut resumed = DocumentsEncoder::new(large.clone());
        let incremental_7 = loop {
            if let Some(docs) = resumed.step(7).unwrap() {
                break docs;
            }
        };

        let one_shot = encode_documents(large.clone()).unwrap();
        assert_eq!(incremental_1, one_shot);
        assert_eq!(incremental_7, one_shot);

        let path = large.instances_document_path().unwrap_or_else(|| ENTRY_POINT.to_owned());
        let text = std::str::from_utf8(&one_shot[&path]).unwrap();
        let first_row = serde_json::to_string(&large.net_registry.records[0]).unwrap();
        let second_row = serde_json::to_string(&large.net_registry.records[1]).unwrap();
        let expected_pair = format!("    {first_row}\n\n    ,\n    {second_row}\n");
        assert!(text.contains(&expected_pair));

        let reopened = decode_documents(&incremental_1).unwrap();
        assert_eq!(reopened.net_registry, large.net_registry);
        assert_eq!(encode_documents(reopened).unwrap(), one_shot);
    }
}

/// A sheet with both live generated legs and free text notes must keep the wire-index drain
/// on phase 25 separate from the optional `texts` array, yield incrementally for each note,
/// allow cancellation mid-notes, and round-trip byte-for-byte.
#[test]
fn sheet_texts_and_generated_legs_stream_without_phase_collision() {
    let mut s = session();
    let sheet_id = s.project().unwrap().sheet_target().id();
    for index in 0..12_i64 {
        let y_nm = (index + 100) * 2_540_000;
        apply(&mut s, DRAW_WIRE, json!({"from":{"x_nm":0,"y_nm":y_nm},"to":{"x_nm":2_540_000,"y_nm":y_nm},"bends":[]}));
    }
    for index in 0..8_i64 {
        apply(&mut s, "schematic.place_text", json!({"sheet":sheet_id,"text":format!("Note {index}"),"x_nm":index * 2_540_000,"y_nm":0}));
    }
    let mut snapshot = s.snapshot().unwrap();
    let project = Arc::make_mut(&mut snapshot);
    let sheet_data = &mut Arc::make_mut(&mut project.sheets)[0];
    let legs: Vec<crate::wire::GeneratedLeg> = sheet_data
        .wires
        .iter()
        .filter(|wire| wire.bends().is_some())
        .map(|wire| {
            let [other, end] = wire.endpoints();
            crate::wire::GeneratedLeg { wire: wire.ordinal(), end, other, bends: wire.bends().map(|bends| bends.to_vec()) }
        })
        .collect();
    let live_count = legs.len();
    let wire_count = sheet_data.wires.len();
    assert!(live_count >= 12);
    sheet_data.generated_legs = Arc::new(legs);

    let max_calls = 512 + 8 * (wire_count + live_count + 8);
    let mut encoder = DocumentsEncoder::new(snapshot.clone());
    let mut saw_phase_23 = false;
    let mut saw_phase_24 = false;
    let mut drain_steps = 0_usize;
    let mut text_cursors = Vec::new();
    let incremental = bounded_document_steps("sheet legs + texts save", max_calls, || {
        let encoded = encoder.step(1)?;
        let leg_progress = encoder.generated_leg_scan_progress();
        let text_progress = encoder.sheet_text_progress();
        assert!(!(leg_progress.is_some() && text_progress.is_some()), "generated-leg drain and sheet text streaming must use distinct phases");
        if let Some((phase, _, _, _)) = leg_progress {
            match phase {
                23 => saw_phase_23 = true,
                24 => saw_phase_24 = true,
                25 => drain_steps += 1,
                other => panic!("unexpected generated-leg phase {other}"),
            }
        }
        if let Some(cursor) = text_progress {
            text_cursors.push(cursor);
        }
        Ok(encoded)
    })
    .unwrap();
    assert!(saw_phase_23 && saw_phase_24, "generated-leg indexing and matching must both run");
    assert_eq!(drain_steps, wire_count + 1, "phase 25 must drain every wire index entry before writing the sheet header");
    assert_eq!(text_cursors, (0..=8).collect::<Vec<_>>(), "sheet texts must stream one note per step");

    let mut cancelled = DocumentsEncoder::new(snapshot.clone());
    let mut paused_mid_texts = false;
    for _ in 0..max_calls {
        assert!(cancelled.step(1).unwrap().is_none());
        if cancelled.sheet_text_progress() == Some(4) {
            paused_mid_texts = true;
            break;
        }
    }
    assert!(paused_mid_texts, "encoder should yield mid-texts");
    drop(cancelled);

    let one_shot = encode_documents(snapshot).unwrap();
    assert_eq!(incremental, one_shot);
    let sheet_path = sheet(&one_shot);
    let parsed: Value = serde_json::from_slice(&one_shot[&sheet_path]).unwrap();
    assert_eq!(parsed["generated_legs"].as_array().unwrap().len(), live_count);
    assert_eq!(parsed["texts"].as_array().unwrap().len(), 8);
    let reopened = decode_documents(&one_shot).unwrap();
    assert_eq!(encode_documents(reopened).unwrap(), one_shot);
}

/// Metered board checks validate pad stacks and select the board write format one footprint
/// per step, stay cancellable mid-pass, match `check_board_document_size`, and preserve exact bytes.
#[test]
fn board_footprint_padstack_and_format_checks_are_step_bounded_and_exact() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Footprint checks","create_board":true})).unwrap();
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    const FOOTPRINTS: usize = 10;
    for index in 0..FOOTPRINTS as i64 {
        apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":index * 5_080_000,"y_nm":0}));
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        apply(
            &mut s,
            PLACE_FOOTPRINT,
            json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":index * 5_000_000,"y_nm":0}),
        );
    }

    let plain = s.snapshot().unwrap();
    let mut encoder = DocumentsEncoder::new(plain.clone());
    let mut seen_indices = Vec::new();
    let plain_docs = bounded_document_steps("plain footprint check save", 2048, || {
        let encoded = encoder.step(1)?;
        if let Some(index) = encoder.board_footprint_checks_progress() {
            seen_indices.push(index);
        }
        Ok(encoded)
    })
    .unwrap();
    assert_eq!(seen_indices, (0..=FOOTPRINTS).collect::<Vec<_>>(), "phase 31 must check one footprint per step");
    assert_eq!(plain_docs, encode_documents(plain.clone()).unwrap());
    let plain_board: Value = serde_json::from_slice(&plain_docs[&board_path(&plain_docs)]).unwrap();
    assert_eq!(plain_board["format"], CURRENT_BOARD_FORMAT);
    assert!(super::documents::check_board_document_size(&plain).is_ok());

    let mut cancelled = DocumentsEncoder::new(plain.clone());
    let mut paused = false;
    for _ in 0..2048 {
        assert!(cancelled.step(1).unwrap().is_none());
        if cancelled.board_footprint_checks_progress() == Some(FOOTPRINTS / 2) {
            paused = true;
            break;
        }
    }
    assert!(paused, "encoder should yield mid-footprint validation");
    drop(cancelled);

    let target = s.project().unwrap().board_target().unwrap();
    let last_id = s.project().unwrap().board_view(target).unwrap().footprints().last().unwrap().id;
    let mut override_pad = s.project().unwrap().board_view(target).unwrap().pad_properties(&last_id, "1").unwrap().default.clone();
    override_pad.width_nm += 50_000;
    apply(&mut s, crate::board::padstack::SET_PAD_PROPERTIES, json!({"footprint":last_id,"pad":"1","properties":override_pad}));
    let overridden = s.snapshot().unwrap();
    let overridden_docs = encode_documents(overridden.clone()).unwrap();
    let overridden_board: Value = serde_json::from_slice(&overridden_docs[&board_path(&overridden_docs)]).unwrap();
    assert_eq!(overridden_board["format"], super::documents::PAD_OVERRIDE_BOARD_FORMAT);
    assert!(super::documents::check_board_document_size(&overridden).is_ok());
    assert_eq!(encode_documents(decode_documents(&overridden_docs).unwrap()).unwrap(), overridden_docs);

    let mut board_only = (*overridden).clone();
    let last_fp = Arc::make_mut(&mut board_only.board).footprints_mut().last_mut().unwrap();
    last_fp.board_reference = Some("FID1".into());
    let board_only = Arc::new(board_only);
    let board_only_docs = encode_documents(board_only.clone()).unwrap();
    let board_only_json: Value = serde_json::from_slice(&board_only_docs[&board_path(&board_only_docs)]).unwrap();
    assert_eq!(board_only_json["format"], super::documents::BOARD_ONLY_FORMAT);
    assert!(super::documents::check_board_document_size(&board_only).is_ok());

    let mut invalid = (*overridden).clone();
    let bad_fp = Arc::make_mut(&mut invalid.board).footprints_mut().last_mut().unwrap();
    bad_fp.pad_overrides.get_mut("1").unwrap().number = "99".into();
    let invalid = Arc::new(invalid);
    let expected_err = crate::board::padstack::validate_board(&invalid.board).unwrap_err();
    assert_eq!(encode_documents(invalid.clone()).unwrap_err(), expected_err);
    assert_eq!(super::documents::check_board_document_size(&invalid).unwrap_err(), expected_err);
}

/// Saving a cold-cache no-pairs project with non-empty `net_registry.records` via
/// `DocumentsEncoder::step(256)` enters phase 39 (`RegistryValidation` -> `GraphBuilder` ->
/// `borrowed_electrical_connectivity()`), warms `named_graph` incrementally, scales linearly
/// across project size, omits `pairs`, and matches `encode_documents` byte-for-byte.
#[test]
fn no_pairs_cold_save_step_256_is_linear_and_byte_exact() {
    use crate::{ADD_TRACKS, CONNECT_PINS, INITIALIZE_BOARD_SETUP, board::setup::LayerPurpose};
    use std::time::Instant;

    let measure = |scale: usize| -> (usize, u128, u128) {
        let mut s = Session::default();
        s.apply("project.new", &json!({"name":"No-pairs scale","create_board":true})).unwrap();
        apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
        let front = s.project().unwrap().board_setup().unwrap().layers().iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
        let sheet_id = s.project().unwrap().sheet_target().id();
        let mut symbol_ids = Vec::with_capacity(16 * scale);
        for i in 0..(16 * scale) as i64 {
            let x = (i % 16) * 10_160_000;
            let y = (i / 16) * 10_160_000;
            apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x,"y_nm":y,"connect_pins":false}));
            let symbol = s.project().unwrap().symbols().last().unwrap().id();
            symbol_ids.push(symbol.clone());
            apply(&mut s, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":y}));
        }
        for pair in 0..(8 * scale) {
            let from = json!({"symbol": symbol_ids[pair * 2], "terminal": "1"});
            let to = json!({"symbol": symbol_ids[pair * 2 + 1], "terminal": "1"});
            apply(&mut s, CONNECT_PINS, json!({"from": from, "to": to}));
            apply(&mut s, crate::nets::PROMOTE, json!({"anchor": from}));
        }
        for i in 0..(256 * scale) as i64 {
            let col = i % 32;
            let row = i / 32;
            let x0 = col * 5_080_000;
            let y = (row + 24) * 2_540_000;
            apply(&mut s, DRAW_WIRE, json!({"from":{"x_nm":x0,"y_nm":y},"to":{"x_nm":x0 + 2_540_000,"y_nm":y},"bends":[]}));
            apply(&mut s, ADD_TRACKS, json!({"layer":front,"width_nm":250_000,"points":[{"x_nm":x0,"y_nm":y},{"x_nm":x0 + 2_540_000,"y_nm":y}]}));
        }
        for i in 0..(32 * scale) as i64 {
            let col = i % 32;
            let row = i / 32;
            apply(
                &mut s,
                "schematic.place_text",
                json!({"sheet":sheet_id,"text":format!("Note {i}"),"x_nm":col * 5_080_000,"y_nm":-((row + 2) * 2_540_000)}),
            );
        }

        let expected = documents(&s);
        let decoded = decode_documents(&expected).unwrap();
        let make_cold = || {
            let mut project = (*decoded).clone();
            project.named_graph = Arc::default();
            Arc::new(project)
        };

        if scale == 1 {
            let cold_probe = make_cold();
            assert_eq!(cold_probe.net_registry.records.len(), 8);
            assert!(cold_probe.net_registry.pairs.is_empty());
            assert!(cold_probe.named_graph.get().is_none(), "connectivity cache must start cold before Save");

            let mut probe = DocumentsEncoder::new(cold_probe.clone());
            let mut build_graph_steps = 0_usize;
            let mut validate_record_steps = 0_usize;
            let mut meter_record_steps = 0_usize;
            let mut warmed_during_build_graph = false;
            let mut entered_build_graph = false;
            let probe_docs = loop {
                if let Some(docs) = probe.step(1).unwrap() {
                    break docs;
                }
                match probe.registry_validation_stage() {
                    Some("build_graph") => {
                        entered_build_graph = true;
                        build_graph_steps += 1;
                        if cold_probe.named_graph.get().is_some() {
                            warmed_during_build_graph = true;
                        }
                    }
                    Some("validate_records") => validate_record_steps += 1,
                    Some("meter_records") => meter_record_steps += 1,
                    _ => {
                        if !entered_build_graph {
                            assert!(cold_probe.named_graph.get().is_none(), "named_graph must not warm before phase 39 build_graph");
                        }
                    }
                }
            };
            assert!(build_graph_steps > 1, "phase 39 build_graph must span multiple steps");
            assert!(validate_record_steps >= 8, "phase 39 must validate all promoted net records");
            assert!(meter_record_steps >= 8, "phase 39 must meter all promoted net records");
            assert!(warmed_during_build_graph, "phase 39 GraphBuilder must warm the cold connectivity cache");
            assert!(cold_probe.named_graph.get().is_some());
            assert_eq!(probe_docs, expected);

            let cold_pre_cancel = make_cold();
            let mut pre_cancelled = DocumentsEncoder::new(cold_pre_cancel.clone());
            while pre_cancelled.registry_validation_stage() != Some("scan_records") {
                assert!(pre_cancelled.step(1).unwrap().is_none());
            }
            assert!(pre_cancelled.step(1).unwrap().is_none());
            drop(pre_cancelled);
            assert!(cold_pre_cancel.named_graph.get().is_none(), "dropping before build_graph must leave the cold connectivity cache unpopulated");
            let mut resumed_pre = DocumentsEncoder::new(cold_pre_cancel.clone());
            let resumed_pre_docs = loop {
                if let Some(docs) = resumed_pre.step(256).unwrap() {
                    break docs;
                }
            };
            assert!(cold_pre_cancel.named_graph.get().is_some());
            assert_eq!(resumed_pre_docs, expected);

            let cold_mid_cancel = make_cold();
            let mut mid_cancelled = DocumentsEncoder::new(cold_mid_cancel.clone());
            while mid_cancelled.registry_validation_stage() != Some("build_graph") {
                assert!(mid_cancelled.step(1).unwrap().is_none());
            }
            assert!(cold_mid_cancel.named_graph.get().is_none(), "entering build_graph must not warm named_graph before GraphBuilder phase 0 runs");
            assert!(mid_cancelled.step(1).unwrap().is_none());
            assert_eq!(mid_cancelled.registry_validation_stage(), Some("build_graph"));
            drop(mid_cancelled);
            assert!(cold_mid_cancel.named_graph.get().is_some(), "GraphBuilder phase 0 initializes named_graph through OnceLock::get_or_init");
            let mut resumed_mid = DocumentsEncoder::new(cold_mid_cancel.clone());
            let resumed_mid_docs = loop {
                if let Some(docs) = resumed_mid.step(256).unwrap() {
                    break docs;
                }
            };
            assert_eq!(resumed_mid_docs, expected);
        }

        let cold = make_cold();
        assert_eq!(cold.net_registry.records.len(), 8 * scale);
        assert!(cold.net_registry.pairs.is_empty());
        assert!(cold.named_graph.get().is_none(), "connectivity cache must start cold before step(256) Save");

        let mut encoder = DocumentsEncoder::new(cold.clone());
        let mut batches = 0_usize;
        let mut max_batch_us = 0_u128;
        let start = Instant::now();
        let encoded = loop {
            let step_start = Instant::now();
            let result = encoder.step(256).unwrap();
            max_batch_us = max_batch_us.max(step_start.elapsed().as_micros());
            batches += 1;
            if let Some(docs) = result {
                break docs;
            }
        };
        let total_us = start.elapsed().as_micros();
        assert!(cold.named_graph.get().is_some(), "step(256) Save must warm the cold connectivity cache");
        assert_eq!(encoded, expected);
        let instances_path = cold.instances_document_path().unwrap_or_else(|| ENTRY_POINT.to_owned());
        let instances_text = std::str::from_utf8(&encoded[&instances_path]).unwrap();
        assert!(instances_text.contains("\"net_registry\""));
        assert!(!instances_text.contains("\"pairs\""));
        (batches, total_us, max_batch_us)
    };

    let (batches_1, total_1, max_1) = measure(1);
    let (batches_4, total_4, max_4) = measure(4);
    assert!(batches_4 > batches_1, "larger project should span more step(256) batches");
    assert!(batches_4 <= batches_1 * 5, "step(256) batch count grew super-linearly: {batches_1} -> {batches_4}");
    eprintln!(
        "no_pairs_cold_save_step_256 scale=1 batches={batches_1} total_us={total_1} max_batch_us={max_1} | scale=4 batches={batches_4} total_us={total_4} max_batch_us={max_4}"
    );
}

/// A footprint definition shared by many placements is scanned for layer-specific pads once
/// per board pass, not once per placement: stepped Save, `encode_documents`,
/// `check_board_document_size` and `validate_board` each visit the 1,024 pads of the shared
/// definition exactly once for 512 placements, and the mixed board adds only the one pad
/// scanned in the padstack definition. Cancelling a stepped Save while it is between pinned
/// definitions leaves the snapshot clean, so the next Save writes the same documents. The
/// missing-stackup, inner-layer-override and invalid-override errors stay the same on all
/// three paths with the same scan count, and an unplaced padstack definition without a
/// stackup does not reject the ordinary placements.
#[test]
fn shared_definition_padstack_scan_runs_once_per_board_pass() {
    use crate::board::{
        Footprint,
        definition::{
            CURRENT_FORMAT, CopperBinding, FootprintDefinition, LAYER_PADSTACK_FORMAT, MAX_PADS, PadShape, RectPad, Source, take_padstack_scan_visits,
        },
        padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack},
    };
    use crate::schematic::Point;
    use std::time::Instant;

    const PLACEMENTS: usize = 512;

    let ordinary_pads: Vec<RectPad> = (0..MAX_PADS)
        .map(|i| RectPad {
            number: (i + 1).to_string(),
            center: Point { x_nm: (i % 32) as i64 * 1_000_000, y_nm: (i / 32) as i64 * 1_000_000 },
            width_nm: 400_000,
            height_nm: 400_000,
            rotation: 0,
            shape: PadShape::Rectangle,
            copper: if i == 0 { CopperBinding::AllCopper } else { CopperBinding::ComponentSide },
            corner_radius_nm: 0,
            drill_nm: (i == 0).then_some(200_000),
            plated_slot: None,
            machining: Vec::new(),
            opposite_copper: None,
            pad_stack: None,
            process: None,
            castellated: false,
            finished_hole: None,
        })
        .collect();
    let ordinary_def = Arc::new(FootprintDefinition {
        format: CURRENT_FORMAT.into(),
        library: "custom".into(),
        id: "bga-1024".into(),
        revision: 1,
        name: "Ordinary 1024-pad BGA".into(),
        license: "CC0-1.0".into(),
        source: Source { kind: "standard".into(), reference: "IPC-7351B".into(), locator: "BGA1024".into() },
        pads: ordinary_pads,
        non_plated_holes: Vec::new(),
        mechanical_slots: Vec::new(),
        user_layers: Vec::new(),
        layer_artwork: Vec::new(),
        fields: Vec::new(),
        process: None,
        outline_cutouts: Vec::new(),
        outline_segments: Vec::new(),
        net_ties: Vec::new(),
        jumper_groups: Vec::new(),
        rule_areas: Vec::new(),
        assets: Vec::new(),
        imported_body_models: Vec::new(),
        reference_images: Vec::new(),
        graphics: Vec::new(),
        artwork: Vec::new(),
        silkscreen: Vec::new(),
        reference: None,
        reference_offset: None,
        orientation: None,
        assembly_label: None,
        courtyard_required: false,
    });
    ordinary_def.validate().unwrap();

    let padstack_def = Arc::new(FootprintDefinition {
        format: LAYER_PADSTACK_FORMAT.into(),
        library: "custom".into(),
        id: "th-padstack".into(),
        revision: 1,
        name: "Through-hole padstack".into(),
        license: "CC0-1.0".into(),
        source: Source { kind: "standard".into(), reference: "IPC-7351B".into(), locator: "TH2".into() },
        pads: vec![
            RectPad {
                number: "1".into(),
                center: Point { x_nm: 0, y_nm: 0 },
                width_nm: 1_200_000,
                height_nm: 1_200_000,
                rotation: 0,
                shape: PadShape::Circle,
                copper: CopperBinding::AllCopper,
                corner_radius_nm: 0,
                drill_nm: Some(600_000),
                plated_slot: None,
                machining: Vec::new(),
                opposite_copper: None,
                pad_stack: Some(Box::new(PadStack {
                    copper: vec![CopperOverride {
                        layer: CopperSelector::Opposite,
                        feature: LayerFeature::Shape {
                            land: OffsetLand {
                                geometry: LandGeometry {
                                    width_nm: 1_400_000,
                                    height_nm: 1_400_000,
                                    rotation: 0,
                                    shape: PadShape::Circle,
                                    corner_radius_nm: 0,
                                },
                                offset: Point { x_nm: 0, y_nm: 0 },
                            },
                        },
                    }],
                    ..PadStack::default()
                })),
                process: None,
                castellated: false,
                finished_hole: None,
            },
            RectPad {
                number: "2".into(),
                center: Point { x_nm: 2_540_000, y_nm: 0 },
                width_nm: 1_200_000,
                height_nm: 1_200_000,
                rotation: 0,
                shape: PadShape::Circle,
                copper: CopperBinding::AllCopper,
                corner_radius_nm: 0,
                drill_nm: Some(600_000),
                plated_slot: None,
                machining: Vec::new(),
                opposite_copper: None,
                pad_stack: None,
                process: None,
                castellated: false,
                finished_hole: None,
            },
        ],
        non_plated_holes: Vec::new(),
        mechanical_slots: Vec::new(),
        user_layers: Vec::new(),
        layer_artwork: Vec::new(),
        fields: Vec::new(),
        process: None,
        outline_cutouts: Vec::new(),
        outline_segments: Vec::new(),
        net_ties: Vec::new(),
        jumper_groups: Vec::new(),
        rule_areas: Vec::new(),
        assets: Vec::new(),
        imported_body_models: Vec::new(),
        reference_images: Vec::new(),
        graphics: Vec::new(),
        artwork: Vec::new(),
        silkscreen: Vec::new(),
        reference: None,
        reference_offset: None,
        orientation: None,
        assembly_label: None,
        courtyard_required: false,
    });
    padstack_def.validate().unwrap();

    let make_placement = |id: u64, reference: String, def: &FootprintDefinition, index: usize| -> Footprint {
        let mut fp = Footprint::new(id, 0, 0, Point { x_nm: (index % 40) as i64 * 2_000_000, y_nm: (index / 40) as i64 * 2_000_000 });
        fp.board_reference = Some(reference);
        fp.library = Some(def.library.clone());
        fp.definition = def.id.clone();
        fp.definition_revision = def.revision;
        fp.mapping = Some(BTreeMap::new());
        fp.unconnected_pads = def.pads.iter().map(|pad| pad.number.clone()).collect();
        assert!(fp.valid(), "constructed board-only placement must satisfy Footprint::valid()");
        fp
    };

    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Shared padstack fast path","create_board":true})).unwrap();
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let mut project = (*s.snapshot().unwrap()).clone();
    let mut next_id = project.numeric_id_high_water.unwrap_or(0) + 1;
    {
        let board = Arc::make_mut(&mut project.board);
        board.definitions.insert(ordinary_def.key(), ordinary_def.clone());
        for i in 0..PLACEMENTS {
            board.append_saved(make_placement(next_id, format!("U{}", i + 1), &ordinary_def, i)).unwrap();
            next_id += 1;
        }
    }
    project.numeric_id_high_water = Some(next_id - 1);
    let ordinary_only = Arc::new(project);

    let _ = take_padstack_scan_visits();
    let step_start = Instant::now();
    let mut encoder = DocumentsEncoder::new(ordinary_only.clone());
    let stepped_docs = loop {
        if let Some(docs) = encoder.step(256).unwrap() {
            break docs;
        }
    };
    let save_step_256_us = step_start.elapsed().as_micros();
    let step_visits = take_padstack_scan_visits();
    assert_eq!(step_visits, MAX_PADS, "step(256) Save must scan the 1,024-pad definition once, not per placement");

    let _ = take_padstack_scan_visits();
    let encoded_docs = encode_documents(ordinary_only.clone()).unwrap();
    let encode_visits = take_padstack_scan_visits();
    assert_eq!(encode_visits, MAX_PADS);
    assert_eq!(stepped_docs, encoded_docs);

    let _ = take_padstack_scan_visits();
    let size_start = Instant::now();
    super::documents::check_board_document_size(&ordinary_only).unwrap();
    let size_check_us = size_start.elapsed().as_micros();
    let size_visits = take_padstack_scan_visits();
    assert_eq!(size_visits, MAX_PADS, "check_board_document_size must scan the 1,024-pad definition once");

    let _ = take_padstack_scan_visits();
    let validate_start = Instant::now();
    crate::board::padstack::validate_board(&ordinary_only.board).unwrap();
    let validate_board_us = validate_start.elapsed().as_micros();
    let validate_visits = take_padstack_scan_visits();
    assert_eq!(validate_visits, MAX_PADS, "validate_board must scan the 1,024-pad definition once");

    let round_tripped = decode_documents(&encoded_docs).unwrap();
    assert_eq!(encode_documents(round_tripped).unwrap(), encoded_docs);

    eprintln!(
        "shared_definition_padstack_scan placements={PLACEMENTS} pads={MAX_PADS} save_step_256_us={save_step_256_us} size_check_us={size_check_us} validate_board_us={validate_board_us} visits={step_visits}/{size_visits}/{validate_visits}"
    );

    // Mixed board: 512 ordinary placements (one with a valid width override) plus one padstack placement.
    let mut mixed_project = (*ordinary_only).clone();
    let mut override_pad = ordinary_def.pads[0].clone();
    override_pad.width_nm += 50_000;
    {
        let board = Arc::make_mut(&mut mixed_project.board);
        board.definitions.insert(padstack_def.key(), padstack_def.clone());
        board.footprints_mut()[PLACEMENTS - 1].pad_overrides.insert("1".into(), override_pad.clone());
        board.append_saved(make_placement(next_id, "J1".into(), &padstack_def, PLACEMENTS)).unwrap();
        next_id += 1;
    }
    mixed_project.numeric_id_high_water = Some(next_id - 1);
    let mixed = Arc::new(mixed_project);

    // Expected visits: 1,024 pads for the ordinary definition (no padstack) + 1 pad for th-padstack (first pad matches).
    let expected_mixed_visits = MAX_PADS + 1;

    let _ = take_padstack_scan_visits();
    let mut mixed_encoder = DocumentsEncoder::new(mixed.clone());
    let mixed_stepped = loop {
        if let Some(docs) = mixed_encoder.step(256).unwrap() {
            break docs;
        }
    };
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);

    let _ = take_padstack_scan_visits();
    let mixed_encoded = encode_documents(mixed.clone()).unwrap();
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);
    assert_eq!(mixed_stepped, mixed_encoded);

    let _ = take_padstack_scan_visits();
    super::documents::check_board_document_size(&mixed).unwrap();
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);

    let _ = take_padstack_scan_visits();
    crate::board::padstack::validate_board(&mixed.board).unwrap();
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);

    assert_eq!(encode_documents(decode_documents(&mixed_encoded).unwrap()).unwrap(), mixed_encoded);

    // Cancelling mid-definition-pass leaves the snapshot clean for a subsequent Save.
    let mut cancelling = DocumentsEncoder::new(mixed.clone());
    let mut paused_in_defs = false;
    for _ in 0..2048 {
        assert!(cancelling.step(1).unwrap().is_none());
        if cancelling.checking_board_definitions() {
            paused_in_defs = true;
            break;
        }
    }
    assert!(paused_in_defs, "encoder must yield between pinned footprint definitions in phase 31");
    drop(cancelling);
    assert_eq!(encode_documents(mixed.clone()).unwrap(), mixed_encoded);

    // Missing stackup fails identically across validate_board, encode_documents and check_board_document_size.
    let mut no_setup = (*mixed).clone();
    Arc::make_mut(&mut no_setup.board).setup = None;
    let no_setup = Arc::new(no_setup);
    let _ = take_padstack_scan_visits();
    let missing_setup_err = crate::board::padstack::validate_board(&no_setup.board).unwrap_err();
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);
    assert_eq!(missing_setup_err, "layer-specific pads require a configured copper stackup");
    let _ = take_padstack_scan_visits();
    assert_eq!(encode_documents(no_setup.clone()).unwrap_err(), missing_setup_err);
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);
    let _ = take_padstack_scan_visits();
    assert_eq!(super::documents::check_board_document_size(&no_setup).unwrap_err(), missing_setup_err);
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);

    // An unplaced padstack definition without a configured stackup must not reject ordinary placements.
    let mut unplaced_padstack = (*ordinary_only).clone();
    {
        let board = Arc::make_mut(&mut unplaced_padstack.board);
        board.setup = None;
        board.definitions.insert(padstack_def.key(), padstack_def.clone());
    }
    let unplaced_padstack = Arc::new(unplaced_padstack);
    let _ = take_padstack_scan_visits();
    crate::board::padstack::validate_board(&unplaced_padstack.board).unwrap();
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);
    let _ = take_padstack_scan_visits();
    super::documents::check_board_document_size(&unplaced_padstack).unwrap();
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);
    let _ = take_padstack_scan_visits();
    encode_documents(unplaced_padstack).unwrap();
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);

    // Per-placement override referencing an inner layer on a 2-layer board still fails on an ordinary definition.
    let mut bad_stack_override = (*mixed).clone();
    let mut inner_override = ordinary_def.pads[0].clone();
    inner_override.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Inner { index: 1 }, feature: LayerFeature::Omitted }],
        ..PadStack::default()
    }));
    Arc::make_mut(&mut bad_stack_override.board).footprints_mut()[PLACEMENTS - 1].pad_overrides.insert("1".into(), inner_override);
    let bad_stack_override = Arc::new(bad_stack_override);
    let _ = take_padstack_scan_visits();
    let stack_err = crate::board::padstack::validate_board(&bad_stack_override.board).unwrap_err();
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);
    assert!(stack_err.contains("needs a compatible copper stackup"), "unexpected error: {stack_err}");
    let _ = take_padstack_scan_visits();
    assert_eq!(encode_documents(bad_stack_override.clone()).unwrap_err(), stack_err);
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);
    let _ = take_padstack_scan_visits();
    assert_eq!(super::documents::check_board_document_size(&bad_stack_override).unwrap_err(), stack_err);
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);

    // Invalid pad override on the last ordinary placement still fails identically across all three paths.
    let mut bad_override = (*mixed).clone();
    let mut invalid_pad = override_pad;
    invalid_pad.number = "9999".into();
    Arc::make_mut(&mut bad_override.board).footprints_mut()[PLACEMENTS - 1].pad_overrides.insert("1".into(), invalid_pad);
    let bad_override = Arc::new(bad_override);
    let _ = take_padstack_scan_visits();
    let override_err = crate::board::padstack::validate_board(&bad_override.board).unwrap_err();
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);
    assert!(override_err.contains("has an invalid board override for pad 1"), "unexpected error: {override_err}");
    let _ = take_padstack_scan_visits();
    assert_eq!(encode_documents(bad_override.clone()).unwrap_err(), override_err);
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);
    let _ = take_padstack_scan_visits();
    assert_eq!(super::documents::check_board_document_size(&bad_override).unwrap_err(), override_err);
    assert_eq!(take_padstack_scan_visits(), expected_mixed_visits);
}

/// Phase 31 checks board drawings one item per step for curved-drawing write-format selection,
/// reads past the first curved drawing, stops at the first code, matches `Project::board_write_format()` and
/// `check_board_document_size`, and restores the lower precedence format once curved drawings are removed.
#[test]
fn metered_board_drawing_checks_select_curved_format_and_stop_at_a_code() {
    use crate::{ADD_DRAWING, DELETE_DRAWING, board::setup::LayerPurpose};

    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Metered drawing checks","create_board":true})).unwrap();
    let outline_layer =
        s.project().unwrap().boards().next().unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let straight_points = |index: i64| json!([{"x_nm":index * 5_000_000,"y_nm":0},{"x_nm":index * 5_000_000 + 2_000_000,"y_nm":0}]);
    for index in 0..4_i64 {
        apply(&mut s, ADD_DRAWING, json!({"layer":outline_layer,"points":straight_points(index),"closed":false}));
    }

    let straight = s.snapshot().unwrap();
    let mut encoder = DocumentsEncoder::new(straight.clone());
    let mut seen_straight = Vec::new();
    let straight_docs = bounded_document_steps("straight drawing check save", 2048, || {
        let encoded = encoder.step(1)?;
        if let Some(index) = encoder.board_drawing_checks_progress() {
            seen_straight.push(index);
        }
        Ok(encoded)
    })
    .unwrap();
    assert_eq!(seen_straight, vec![0, 1, 2, 3, 4], "phase 31 must check one straight drawing per step");
    assert_eq!(straight_docs, encode_documents(straight.clone()).unwrap());
    let straight_board: Value = serde_json::from_slice(&straight_docs[&board_path(&straight_docs)]).unwrap();
    assert_eq!(straight_board["format"], CURRENT_BOARD_FORMAT);
    assert_eq!(straight.board_write_format(), CURRENT_BOARD_FORMAT);
    assert!(super::documents::check_board_document_size(&straight).is_ok());

    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Metered curved short-circuit","create_board":true})).unwrap();
    let outline_layer =
        s.project().unwrap().boards().next().unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    for index in 0..2_i64 {
        apply(&mut s, ADD_DRAWING, json!({"layer":outline_layer,"points":straight_points(index),"closed":false}));
    }
    apply(
        &mut s,
        ADD_DRAWING,
        json!({
            "layer": outline_layer,
            "points": [{"x_nm":5_000_000,"y_nm":0},{"x_nm":0,"y_nm":5_000_000}],
            "arcs": [{"edge":0,"center":{"x_nm":0,"y_nm":0},"direction":"clockwise"}],
            "closed": false
        }),
    );
    let curved_id = s.project().unwrap().board.drawings.as_ref().unwrap().items.iter().find(|item| !item.arcs.is_empty()).unwrap().id;
    for index in 3..5_i64 {
        apply(&mut s, ADD_DRAWING, json!({"layer":outline_layer,"points":straight_points(index),"closed":false}));
    }

    // Place the curved drawing deterministically at index 2 (after two straight drawings and before two more)
    // so short-circuiting does not depend on random UUID sort order.
    let mut curved_ordered = (*s.snapshot().unwrap()).clone();
    let items = &mut Arc::make_mut(&mut curved_ordered.board).drawings.as_mut().unwrap().items;
    let curved_pos = items.iter().position(|item| item.id == curved_id).unwrap();
    let curved_item = items.remove(curved_pos);
    items.insert(2, curved_item);
    for (index, item) in items.iter_mut().enumerate() {
        item.id = uuid::Uuid::from_u128(index as u128 + 1);
    }
    let curved = Arc::new(curved_ordered);
    let mut encoder = DocumentsEncoder::new(curved.clone());
    let mut seen_curved = Vec::new();
    let curved_docs = bounded_document_steps("curved drawing check save", 2048, || {
        let encoded = encoder.step(1)?;
        if let Some(index) = encoder.board_drawing_checks_progress() {
            seen_curved.push(index);
        }
        Ok(encoded)
    })
    .unwrap();
    assert_eq!(seen_curved, vec![0, 1, 2, 3, 4, 5], "a code after the curved drawing would need a newer header");
    assert_eq!(curved_docs, encode_documents(curved.clone()).unwrap());
    let curved_board: Value = serde_json::from_slice(&curved_docs[&board_path(&curved_docs)]).unwrap();
    assert_eq!(curved_board["format"], super::documents::CURVED_DRAWING_BOARD_FORMAT);
    assert_eq!(curved.board_write_format(), super::documents::CURVED_DRAWING_BOARD_FORMAT);
    assert!(super::documents::check_board_document_size(&curved).is_ok());
    assert_eq!(encode_documents(decode_documents(&curved_docs).unwrap()).unwrap(), curved_docs);

    // A code settles the highest header a drawing needs, so nothing after it is read.
    let mut laid_out = Session::default();
    laid_out.apply("project.new", &json!({"name":"Metered code check","create_board":true})).unwrap();
    apply(&mut laid_out, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let layers = laid_out.project().unwrap().boards().next().unwrap().layers();
    let silkscreen = layers.into_iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen).unwrap().id;
    for index in 0..5_i64 {
        apply(&mut laid_out, ADD_DRAWING, json!({"layer":silkscreen,"points":straight_points(index),"closed":false,"stroke_nm":150_000}));
    }
    let mut coded = (*laid_out.snapshot().unwrap()).clone();
    let item = &mut Arc::make_mut(&mut coded.board).drawings.as_mut().unwrap().items[3];
    item.points.truncate(1);
    item.stroke_nm = None;
    item.code = Some(serde_json::from_value(json!({"symbology":"qr","content":"A1","module_nm":250_000})).unwrap());
    let mut encoder = DocumentsEncoder::new(Arc::new(coded));
    let mut seen_code = Vec::new();
    bounded_document_steps("code drawing check save", 2048, || {
        let encoded = encoder.step(1)?;
        seen_code.extend(encoder.board_drawing_checks_progress());
        Ok(encoded)
    })
    .unwrap();
    assert_eq!(seen_code, vec![0, 1, 2, 3], "the first code ends the check");

    // Curved drawings take precedence over board-only footprints and pad overrides, and revert once removed.
    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol = s.project().unwrap().symbols()[0].id();
    apply(&mut s, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}));
    let mut combined = (*s.snapshot().unwrap()).clone();
    let fp = Arc::make_mut(&mut combined.board).footprints_mut().last_mut().unwrap();
    fp.board_reference = Some("FID1".into());
    let combined = Arc::new(combined);
    let combined_docs = encode_documents(combined.clone()).unwrap();
    let combined_board: Value = serde_json::from_slice(&combined_docs[&board_path(&combined_docs)]).unwrap();
    assert_eq!(combined_board["format"], super::documents::CURVED_DRAWING_BOARD_FORMAT);
    assert_eq!(combined.board_write_format(), super::documents::CURVED_DRAWING_BOARD_FORMAT);
    assert!(super::documents::check_board_document_size(&combined).is_ok());

    apply(&mut s, DELETE_DRAWING, json!({"drawing":curved_id}));
    let mut reverted = (*s.snapshot().unwrap()).clone();
    Arc::make_mut(&mut reverted.board).footprints_mut().last_mut().unwrap().board_reference = Some("FID1".into());
    let reverted = Arc::new(reverted);
    let reverted_docs = encode_documents(reverted.clone()).unwrap();
    let reverted_board: Value = serde_json::from_slice(&reverted_docs[&board_path(&reverted_docs)]).unwrap();
    assert_eq!(reverted_board["format"], super::documents::BOARD_ONLY_FORMAT);
    assert_eq!(reverted.board_write_format(), super::documents::BOARD_ONLY_FORMAT);
    assert!(super::documents::check_board_document_size(&reverted).is_ok());
}

/// `pcbcraft-board/85` coexists with `/63`–`/67` features (zone holes, pour keepouts,
/// standalone silkscreen text, local nets, and windowed paste overrides), agrees across
/// `encode_documents`, `DocumentsEncoder`, `board_write_format()`, and `check_board_document_size`,
/// round-trips cleanly through `decode_documents`, and steps back down the `/67` -> `/66` -> `/65`
/// -> `/64` -> `/63` precedence ladder once curved drawings and higher-precedence features are removed.
#[test]
fn curved_board_76_coexists_with_63_through_67_and_downgrades_cleanly() {
    use crate::{
        ADD_DRAWING, CONNECT_PINS, DELETE_DRAWING, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_RESISTOR,
        board::{
            definition::PadShape,
            drawing::{Text, VerticalAlign},
            local_nets::{LocalNets, Row},
            padstack::{LandGeometry, OffsetLand, PadStack, SET_PAD_PROPERTIES},
            setup::LayerPurpose,
            zones::{ADD_ZONE, PourKeepout},
        },
        schematic::{Point, TextAlign},
    };

    /// Verify synchronous encoding, metered encoding, `board_write_format()`, size check,
    /// and decode round-trip all agree on `expected_format`.
    fn verify_format(project: &Arc<Project>, expected_format: &str) -> (Documents, Arc<Project>) {
        let docs = encode_documents(project.clone()).unwrap();
        let mut encoder = DocumentsEncoder::new(project.clone());
        let metered = bounded_document_steps("metered coexistence save", 4096, || encoder.step(1)).unwrap();
        assert_eq!(metered, docs);
        let board_json: Value = serde_json::from_slice(&docs[&board_path(&docs)]).unwrap();
        assert_eq!(board_json["format"], expected_format);
        assert_eq!(project.board_write_format(), expected_format);
        assert!(super::documents::check_board_document_size(project).is_ok());
        let reopened = decode_documents(&docs).unwrap();
        assert_eq!(encode_documents(reopened.clone()).unwrap(), docs);
        (docs, reopened)
    }

    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Coexistence 76 + 63..67","create_board":true})).unwrap();
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":25_400_000,"y_nm":0}));
    apply(&mut s, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    apply(
        &mut s,
        PLACE_FOOTPRINT,
        json!({"symbol":"symbol-2","definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":10_000_000,"y_nm":10_000_000}),
    );

    let view = s.project().unwrap().boards().next().unwrap();
    let copper_layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
    let outline_layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let silk_layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Silkscreen).unwrap().id;
    let net_anchor = s.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    let footprint_id = view.footprints().next().unwrap().id;

    // 1. Add a zone with an interior hole (/63).
    let zone_exterior = [
        Point { x_nm: 0, y_nm: 0 },
        Point { x_nm: 20_000_000, y_nm: 0 },
        Point { x_nm: 20_000_000, y_nm: 20_000_000 },
        Point { x_nm: 0, y_nm: 20_000_000 },
    ];
    let zone_hole = [
        Point { x_nm: 5_000_000, y_nm: 5_000_000 },
        Point { x_nm: 15_000_000, y_nm: 5_000_000 },
        Point { x_nm: 15_000_000, y_nm: 15_000_000 },
        Point { x_nm: 5_000_000, y_nm: 15_000_000 },
    ];
    apply(
        &mut s,
        ADD_ZONE,
        json!({
            "layer": copper_layer,
            "target": {"kind": "derived", "anchor": net_anchor},
            "options": crate::board::zones::Options::default(),
            "points": zone_exterior,
            "holes": [zone_hole]
        }),
    );
    verify_format(&s.snapshot().unwrap(), super::documents::ZONE_HOLES_BOARD_FORMAT);

    // 2. Add a curved drawing -> steps to /85 while retaining /63 zone holes; deleting it reverts to /63.
    apply(
        &mut s,
        ADD_DRAWING,
        json!({
            "layer": outline_layer,
            "points": [{"x_nm": 25_000_000, "y_nm": 0}, {"x_nm": 35_000_000, "y_nm": 0}],
            "closed": true,
            "arcs": [
                {"edge": 0, "center": {"x_nm": 30_000_000, "y_nm": 0}, "direction": "clockwise"},
                {"edge": 1, "center": {"x_nm": 30_000_000, "y_nm": 0}, "direction": "clockwise"}
            ]
        }),
    );
    let curved_id = s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| !d.arcs.is_empty()).unwrap().id;
    let (_, reopened_63_85) = verify_format(&s.snapshot().unwrap(), super::documents::CURVED_DRAWING_BOARD_FORMAT);
    assert_eq!(reopened_63_85.board.zones.len(), 1);
    assert_eq!(reopened_63_85.board.zones[0].holes.len(), 1);
    assert_eq!(reopened_63_85.board.zones[0].holes[0], zone_hole);

    apply(&mut s, DELETE_DRAWING, json!({"drawing": curved_id}));
    let (_, reverted_63) = verify_format(&s.snapshot().unwrap(), super::documents::ZONE_HOLES_BOARD_FORMAT);
    assert_eq!(reverted_63.board.zones[0].holes, vec![zone_hole.to_vec()]);

    // 3. Re-add the curved drawing alongside all /63–/67 features:
    //    zone hole (/63), pour keepout (/64), standalone silkscreen text (/65),
    //    local net (/66), and windowed paste override (/67).
    apply(
        &mut s,
        ADD_DRAWING,
        json!({
            "layer": outline_layer,
            "points": [{"x_nm": 25_000_000, "y_nm": 0}, {"x_nm": 35_000_000, "y_nm": 0}],
            "closed": true,
            "arcs": [
                {"edge": 0, "center": {"x_nm": 30_000_000, "y_nm": 0}, "direction": "clockwise"},
                {"edge": 1, "center": {"x_nm": 30_000_000, "y_nm": 0}, "direction": "clockwise"}
            ]
        }),
    );
    let curved_id = s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| !d.arcs.is_empty()).unwrap().id;

    // Add standalone silkscreen text (/65).
    let label = Text {
        content: "REV B".into(),
        height_nm: 1_000_000,
        width_nm: 1_000_000,
        rotation_mdeg: 0,
        horizontal: TextAlign::Start,
        vertical: VerticalAlign::Middle,
        mirrored: false,
    };
    apply(
        &mut s,
        ADD_DRAWING,
        json!({
            "layer": silk_layer,
            "points": [{"x_nm": 2_000_000, "y_nm": 2_000_000}],
            "closed": false,
            "stroke_nm": 150_000,
            "text": label
        }),
    );
    let text_id = s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.text.is_some()).unwrap().id;

    // Add windowed paste override (/67) on pad 1 of the placed 0402 footprint.
    let mut windowed = s.project().unwrap().boards().next().unwrap().pad_properties(&footprint_id, "1").unwrap().default.clone();
    let window = |x_nm, y_nm| OffsetLand {
        geometry: LandGeometry { width_nm: 200_000, height_nm: 200_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
        offset: Point { x_nm, y_nm },
    };
    windowed.pad_stack = Some(Box::new(PadStack {
        mounting_paste_openings: [(-130_000, -130_000), (130_000, -130_000), (-130_000, 130_000), (130_000, 130_000)]
            .map(|(x, y)| window(x, y))
            .into(),
        ..PadStack::default()
    }));
    apply(&mut s, SET_PAD_PROPERTIES, json!({"footprint": footprint_id, "pad": "1", "properties": windowed}));

    // Attach pour keepout (/64), local net (/66), and via protection (/68) to the snapshot.
    let mut full = (*s.snapshot().unwrap()).clone();
    let keepout = PourKeepout { name: "Antenna keepout".into(), layers: vec![copper_layer], points: zone_exterior.to_vec(), holes: Vec::new() };
    Arc::make_mut(&mut full.board).pour_keepouts.push(keepout.clone());
    let local_nets = LocalNets::from_rows(vec![Row::Net { id: 1, name: "LOCAL_RF".into() }], &full.board).unwrap();
    Arc::make_mut(&mut full.board).local_nets = Arc::new(local_nets);
    Arc::make_mut(&mut full.board).via_protection = Some(crate::board::via_protection::ViaProtection::TentedTop);
    let full = Arc::new(full);

    let (_, reopened_full) = verify_format(&full, super::documents::CURVED_DRAWING_BOARD_FORMAT);
    assert_eq!(reopened_full.board.zones[0].holes, vec![zone_hole.to_vec()]);
    assert_eq!(reopened_full.board.pour_keepouts, vec![keepout]);
    assert_eq!(reopened_full.board.local_nets.rows().len(), 1);
    assert_eq!(reopened_full.board.via_protection, Some(crate::board::via_protection::ViaProtection::TentedTop));
    assert!(reopened_full.boards().next().unwrap().drawings().iter().any(|d| d.id == text_id && d.text.as_ref() == Some(&label)));
    assert!(reopened_full.boards().next().unwrap().drawings().iter().any(|d| d.id == curved_id && d.arcs.len() == 2));
    assert_eq!(
        reopened_full
            .boards()
            .next()
            .unwrap()
            .footprint(&footprint_id)
            .unwrap()
            .pads
            .into_iter()
            .find(|pad| pad.number == "1")
            .unwrap()
            .paste_openings(crate::board::setup::Side::Front)
            .len(),
        4
    );

    // 4. Remove curved drawing -> downgrades cleanly to /68 (via protection).
    let mut step_68 = (*reopened_full).clone();
    Arc::make_mut(&mut step_68.board).drawings.as_mut().unwrap().items.retain(|d| d.id != curved_id);
    let step_68 = Arc::new(step_68);
    let (_, reopened_68) = verify_format(&step_68, super::documents::VIA_PROTECTION_BOARD_FORMAT);

    // 5. Remove via protection -> downgrades cleanly to /67 (windowed paste overrides).
    let mut step_67 = (*reopened_68).clone();
    Arc::make_mut(&mut step_67.board).via_protection = None;
    let step_67 = Arc::new(step_67);
    let (_, reopened_67) = verify_format(&step_67, super::documents::WINDOWED_PASTE_BOARD_FORMAT);

    // 5. Remove windowed paste override -> downgrades to /66 (local nets).
    let mut step_66 = (*reopened_67).clone();
    Arc::make_mut(&mut step_66.board).footprints_mut().iter_mut().for_each(|fp| fp.pad_overrides.clear());
    let step_66 = Arc::new(step_66);
    let (_, reopened_66) = verify_format(&step_66, super::documents::LOCAL_NETS_BOARD_FORMAT);

    // 6. Remove local nets -> downgrades to /65 (standalone silkscreen text).
    let mut step_65 = (*reopened_66).clone();
    Arc::make_mut(&mut step_65.board).local_nets = Arc::default();
    let step_65 = Arc::new(step_65);
    let (_, reopened_65) = verify_format(&step_65, super::documents::BOARD_TEXT_FORMAT);

    // 7. Remove standalone silkscreen text -> downgrades to /64 (pour keepouts).
    let mut step_64 = (*reopened_65).clone();
    Arc::make_mut(&mut step_64.board).drawings.as_mut().unwrap().items.retain(|d| d.id != text_id);
    let step_64 = Arc::new(step_64);
    let (_, reopened_64) = verify_format(&step_64, super::documents::POUR_KEEPOUT_BOARD_FORMAT);

    // 8. Remove pour keepout -> downgrades to /63 (zone holes).
    let mut step_63 = (*reopened_64).clone();
    Arc::make_mut(&mut step_63.board).pour_keepouts.clear();
    let step_63 = Arc::new(step_63);
    verify_format(&step_63, super::documents::ZONE_HOLES_BOARD_FORMAT);
}

mod solder_mask_format;

/// Model assets have their own bounds, 64 MiB each and 256 MiB together, and the 48 MiB
/// document-set total does not count them.
#[test]
fn model_asset_bounds_are_counted_apart_from_documents() {
    let path = |n: u8| format!("assets/{}.step", format!("{n:02x}").repeat(32));
    let mib = 1024 * 1024;
    let mut documents = Documents::new();
    documents.insert(path(1), vec![0; 64 * mib]);
    assert_eq!(super::documents::check_documents(&documents), Ok(()));
    documents.insert(path(1), vec![0; 64 * mib + 1]);
    let error = super::documents::check_documents(&documents).unwrap_err();
    assert!(error.contains(&path(1)) && error.contains("size limit"), "{error}");
    for n in 1..=4 {
        documents.insert(path(n), vec![0; 64 * mib]);
    }
    assert_eq!(super::documents::check_documents(&documents), Ok(()));
    documents.insert(path(5), vec![0; 1]);
    let error = super::documents::check_documents(&documents).unwrap_err();
    assert!(error.contains("model asset"), "{error}");
}

/// Reject aliased sheet UUIDs and unknown fields rather than silently dropping data.
#[test]
fn simulation_setup_documents_reject_ambiguous_or_unknown_fields() {
    let mut s = session();
    let target = s.project().unwrap().sheet_target();
    let sheet = target.sheet.to_string();
    apply(&mut s, crate::simulation_setup::SET_SETUP, json!({"sheet":target.id(), "configuration":{"playback_speed":2.0}}));
    let original = documents(&s);
    let mut duplicate = original.clone();
    duplicate.insert(
        SIMULATION_SETUP_PATH.into(),
        format!(
            r#"{{"format":"pcbcraft-project-simulation/1","sheets":{{"{sheet}":{{"playback_speed":2.0}},"{}":{{"playback_speed":3.0}}}}}}"#,
            target.sheet.simple(),
        )
        .into_bytes(),
    );
    let error = decode_documents(&duplicate).unwrap_err();
    assert!(error.contains("duplicate Simulation sheet UUID"), "{error}");

    let pin = json!({"symbol":"symbol-1","number":"1","extra":true});
    let wire = json!({"id":"wire-1","at":{"x_nm":0,"y_nm":0},"extra":true});
    for invalid in [
        json!({"setup":{"stop_ms":10,"stop_mss":20}}),
        json!({"probes":[{"anchor":{"Pin":pin},"reading":{"Voltage":"n"}}]}),
        json!({"probes":[{"anchor":{"WirePoint":wire},"reading":{"Voltage":"n"}}]}),
        json!({"probes":[{"anchor":{"Wire":"wire-1"},"reading":{"Voltage":"n"},"extra":true}]}),
    ] {
        let mut documents = original.clone();
        edit(&mut documents, SIMULATION_SETUP_PATH, |document| document["sheets"][&sheet] = invalid);
        let error = decode_documents(&documents).unwrap_err();
        assert!(error.contains("unknown field"), "{error}");
    }
}

/// A project-wide clearance must retain embedded models owned only by an assembly variant.
#[test]
fn project_clearance_preserves_variant_only_models() {
    let (mut s, path, _, _) = embedded_substitution();
    let original = documents(&s);
    apply(&mut s, crate::net_labels::SET_CLEARANCE, json!({"distance_nm":254000}));
    let saved = documents(&s);
    assert_eq!(document_format(&saved[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/92"));
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.net_label_clearance_nm(), 254000);
    assert_eq!(reopened.asset_payload(&path), Some(original[&path].as_slice()));
    assert_eq!(encode_documents(reopened).unwrap(), saved);
    apply(&mut s, crate::net_labels::SET_CLEARANCE, json!({"distance_nm":127000}));
    assert_eq!(documents(&s), original);
}
