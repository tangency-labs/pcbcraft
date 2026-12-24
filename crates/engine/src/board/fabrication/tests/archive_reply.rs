//! `format: "zip"` on the two export commands returns the archive the desktop app saves.
use super::*;
use base64::Engine as _;

/// Decode the reply's file, unpack it and check every member against the embedded manifest:
/// the manifest lists exactly the other members, with each one's size and SHA-256.
fn unpack(reply: &Value) -> (String, Vec<u8>, BTreeMap<String, Vec<u8>>) {
    let file = &reply["file"];
    assert_eq!(file["encoding"], "base64", "{reply}");
    let bytes = base64::engine::general_purpose::STANDARD.decode(file["contents"].as_str().unwrap()).unwrap();
    let mut archive = ::zip::ZipArchive::new(std::io::Cursor::new(bytes.as_slice())).unwrap();
    let mut members = BTreeMap::new();
    for index in 0..archive.len() {
        let mut member = archive.by_index(index).unwrap();
        let mut contents = Vec::new();
        member.read_to_end(&mut contents).unwrap();
        assert!(members.insert(member.name().unwrap().into_owned(), contents).is_none());
    }
    let manifest: Manifest = serde_json::from_slice(&members["manifest.json"]).unwrap();
    assert_eq!(manifest.files.len() + 1, members.len());
    for artifact in &manifest.files {
        let contents = &members[&artifact.name];
        assert_eq!(artifact.size_bytes, contents.len() as u64, "{}", artifact.name);
        assert_eq!(artifact.sha256, format!("{:x}", Sha256::digest(contents)), "{}", artifact.name);
    }
    (file["name"].as_str().unwrap().to_owned(), bytes, members)
}

/// In an edit session and in a read-only one, `format: "zip"` returns the bytes and name of the
/// archive the desktop app saves, every member matches the manifest, Manufacturing opens the
/// fabrication archive and the assembly archive holds the BOM and placement files. A call
/// without `format` keeps its reply, and nothing is edited.
#[test]
fn zip_format_returns_the_archive_the_desktop_app_saves() {
    let mut edit = round_trip_fixture().unwrap();
    let mut read_only = Session::with_scope(crate::SessionScope::ReadOnly);
    read_only.open_snapshot(edit.snapshot().unwrap());
    for s in [&mut edit, &mut read_only] {
        let before = s.inspect();
        let project = s.project().unwrap();
        let names = [archive_name(&project.name), crate::board::assembly::archive_name(project, None)];

        let plain = s.execute(EXPORT_FABRICATION, &json!({})).unwrap();
        let keys: Vec<_> = plain["fabrication"].as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["drill_census", "drill_chart", "files", "manifest", "origin", "outline"]);
        let reply = s.execute(EXPORT_FABRICATION, &json!({"format":"zip"})).unwrap();
        assert_eq!(reply["revision"], plain["revision"]);
        let (name, bytes, members) = unpack(&reply["fabrication"]);
        assert_eq!(name, names[0]);
        assert_eq!(bytes, s.export_fabrication_archive(&json!({})).unwrap().bytes());
        assert!(!review::Package::read(&bytes).unwrap().layers.is_empty());
        for file in plain["fabrication"]["files"].as_array().unwrap() {
            assert_eq!(members[file["name"].as_str().unwrap()], file["contents"].as_str().unwrap().as_bytes());
        }

        let plain = s.execute(crate::EXPORT_ASSEMBLY, &json!({})).unwrap();
        let keys: Vec<_> = plain["assembly"].as_object().unwrap().keys().map(String::as_str).collect();
        assert!(keys.contains(&"files") && !keys.contains(&"file"), "{keys:?}");
        let reply = s.execute(crate::EXPORT_ASSEMBLY, &json!({"format":"zip"})).unwrap();
        assert_eq!(reply["revision"], plain["revision"]);
        let (name, bytes, members) = unpack(&reply["assembly"]);
        assert_eq!(name, names[1]);
        assert_eq!(bytes, s.export_assembly_archive(&json!({})).unwrap().bytes());
        let stem = name.trim_end_matches("-assembly.zip");
        for suffix in ["-BOM.csv", "-BOM_Grouped.csv", "-Placement.csv"] {
            assert!(!members[&format!("{stem}{suffix}")].is_empty(), "{suffix}");
        }
        for file in plain["assembly"]["files"].as_array().unwrap() {
            assert_eq!(members[file["name"].as_str().unwrap()], file["contents"].as_str().unwrap().as_bytes());
        }
        assert_eq!(s.inspect(), before);
    }
}

/// Only `zip` is a format, and a dry run has no archive to return.
#[test]
fn zip_format_refuses_other_formats_and_a_dry_run() {
    let mut s = round_trip_fixture().unwrap();
    for (command, params) in [
        (EXPORT_FABRICATION, json!({"format":"tar"})),
        (EXPORT_FABRICATION, json!({"format":null})),
        (crate::EXPORT_ASSEMBLY, json!({"format":"tar"})),
        (crate::EXPORT_ASSEMBLY, json!({"format":"zip","dry_run":true})),
    ] {
        let error = s.execute(command, &params).unwrap_err();
        assert_eq!(error.code(), crate::error_codes::ErrorCode::InvalidParams, "{command} {params}: {error}");
    }
    assert!(s.execute(crate::EXPORT_ASSEMBLY, &json!({"format":"zip","dry_run":false})).is_ok());
}

/// A configured export is named by the configuration's stem, as Output Setup names it, and
/// holds only the selected members.
#[test]
fn zip_format_names_a_configured_export_by_its_stem() {
    let mut s = round_trip_fixture().unwrap();
    let configuration = full_recipe(&s, "kit");
    let reply = s.execute(EXPORT_FABRICATION, &json!({"format":"zip","configuration":configuration})).unwrap();
    let (name, bytes, members) = unpack(&reply["fabrication"]);
    assert_eq!(name, archive_name("kit"));
    assert_eq!(bytes, s.export_fabrication_archive(&json!({"configuration":configuration})).unwrap().bytes());
    assert!(members.keys().all(|member| member == "manifest.json" || member.starts_with("kit-")), "{:?}", members.keys());
}

/// An archive one byte over the limit is refused with `cap_exceeded`, its size and the limit;
/// one exactly at the limit is returned.
#[test]
fn zip_format_refuses_an_archive_over_the_limit() {
    let s = round_trip_fixture().unwrap();
    let archive = s.export_fabrication_archive(&json!({})).unwrap();
    let size = archive.bytes().len();
    let fits = archive_reply("board-fabrication.zip".into(), &archive, size).unwrap();
    assert_eq!(fits["file"]["name"], "board-fabrication.zip");
    let error = archive_reply("board-fabrication.zip".into(), &archive, size - 1).unwrap_err();
    assert_eq!(error.code(), crate::error_codes::ErrorCode::CapExceeded);
    let message = error.to_string();
    assert!(message.contains(&size.to_string()) && message.contains(&(size - 1).to_string()), "{message}");
    assert_eq!(MAX_ARCHIVE_REPLY_BYTES, 8 << 20);
}

/// A saved recipe's ZIP reply holds the run record of the capture that built the archive: the
/// record's manifest fields are those of the archive's `manifest.json` and its time is the
/// creation date in every Gerber. A default export is no capture, so its ZIP reply has no run record.
#[test]
fn zip_format_returns_the_run_record_of_a_saved_recipe_capture() {
    const RECIPE: Uuid = Uuid::from_u128(0x5260);
    let mut s = routed_fixture();
    outline(&mut s);
    let content = full_recipe(&s, "kit");
    s.apply(crate::board::output_recipe::SET_OUTPUT_RECIPE, &json!({"recipe": RECIPE, "expected_revision": s.revision(), "content": content}))
        .unwrap();
    let before = s.inspect();

    let reply = s.execute(EXPORT_FABRICATION, &json!({"recipe": RECIPE, "format": "zip"})).unwrap()["fabrication"].clone();
    let keys: Vec<_> = reply.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["file", "run"]);
    let (name, _, members) = unpack(&reply);
    assert_eq!(name, archive_name("kit"));
    let run = &reply["run"];
    assert_eq!(run["recipe"], json!(RECIPE));
    let manifest: Value = serde_json::from_slice(&members["manifest.json"]).unwrap();
    assert!(!manifest["files"].as_array().unwrap().is_empty());
    for (field, value) in manifest.as_object().unwrap() {
        assert_eq!(&run[field], value, "{field}");
    }
    let date = format!("%TF.CreationDate,{}*%", run["captured_at_utc"].as_str().unwrap());
    let gerbers: Vec<_> = members.iter().filter(|(member, _)| member.ends_with(".gbr")).collect();
    assert!(!gerbers.is_empty());
    for (member, contents) in gerbers {
        assert!(String::from_utf8_lossy(contents).contains(&date), "{member}");
    }
    assert_eq!(s.inspect(), before);

    let default = s.execute(EXPORT_FABRICATION, &json!({"format": "zip"})).unwrap();
    let keys: Vec<_> = default["fabrication"].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["file"]);
}
