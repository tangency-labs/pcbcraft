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
    assert!(decode_packed(&zip_files(&unsupported, "", false)).err().unwrap().contains("bundled assets are not yet supported"));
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

/// ZIP links and payloads over per-part limits are refused before document adoption.
#[test]
fn rejects_links_oversized_parts_and_truncated_archives() {
    for path in ["project.json", "__MACOSX/._project.json", "sheets/.DS_Store"] {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer.add_symlink(path, "/tmp/elsewhere", SimpleFileOptions::default()).unwrap();
        assert!(decode_packed(&writer.finish().unwrap().into_inner()).err().unwrap().contains("unsupported ZIP entry"));
    }
    for path in ["board.json", "__MACOSX/._project.json", "sheets/.DS_Store"] {
        let mut d = documents(&session());
        d.insert(path.to_owned(), vec![b' '; MAX_DOCUMENT_BYTES + 1]);
        assert!(decode_packed(&zip_files(&d, "", false)).err().unwrap().contains("size limit"));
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

/// The refusal for a document written by a newer release, naming the found and newest formats.
fn newer(path: &str, found: &str, newest: &str) -> String {
    format!("{path}: saved by a newer PCBCraft in format {found}; this version reads formats up to {newest}.")
}

/// Each versioned document saved by a newer release is refused as newer before any field or
/// cross-document check, through full decoding and the entry-point path helpers alike. The input
/// is the production encoder's output with only the format number raised.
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
        ENTRY_POINT => CURRENT_PROJECT_FORMAT,
        path if path.ends_with("/instances.json") => CURRENT_INSTANCES_FORMAT,
        path if path.ends_with("/board.json") => CURRENT_BOARD_FORMAT,
        path if path.starts_with("sheets/") => super::documents::SHEET_PIN_FORMAT,
        path if path.starts_with("library/symbols/") => crate::library::SYMBOL_FORMAT_V8,
        path if path.starts_with("library/footprints/") => crate::board::definition::CURRENT_FORMAT,
        path => panic!("unexpected versioned document {path}"),
    };
    // Collect every refusal before comparing, so one run reports each document kind.
    let (mut actual, mut expected, mut kinds) = (Vec::new(), Vec::new(), BTreeSet::new());
    for path in saved.keys() {
        let current = newest(path);
        let found = format!("{}/99", current.split_once('/').unwrap().0);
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
        value["format"] = json!("pcbcraft-board/99");
        value["field_from_the_future"] = json!(true);
    });
    assert_eq!(decode_documents(&extended).unwrap_err(), newer(&board, "pcbcraft-board/99", CURRENT_BOARD_FORMAT));

    // Retired or skipped older numbers keep their own refusal.
    let mut skipped = saved.clone();
    edit(&mut skipped, &board, |value| value["format"] = json!("pcbcraft-board/30"));
    assert!(!decode_documents(&skipped).unwrap_err().contains("newer"));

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
            packed_refusals.1.push(newer("manifest.json", "pcbcraft-container/99", "pcbcraft-container/3"));
        }
    }
    assert_eq!(packed_refusals.0, packed_refusals.1);
}
