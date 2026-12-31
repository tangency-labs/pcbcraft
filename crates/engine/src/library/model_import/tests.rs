use super::*;
use crate::library::{
    parts::{ModelRecord, UpAxis},
    sources::PREPARE_MODEL_IMPORT,
};
use serde_json::json;
use sha2::{Digest, Sha256};

/// A generated one-solid STEP box from the geometry crate's fixtures.
const BOX: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");

fn manifest() -> String {
    crate::authoring::publishing::new_library("workshop", "Workshop", "MIT").unwrap()
}

/// A destination holding the manifest and the given extra documents.
fn destination(extra: &Documents) -> NativeSource {
    let mut documents = extra.clone();
    documents.insert("library.json".into(), manifest());
    NativeSource::load(&documents).unwrap()
}

fn metadata(changes: serde_json::Value) -> serde_json::Value {
    let mut value = json!({"name":"Box body","license":"CC0-1.0","redistribution":"allowed",
        "source":{"kind":"original","reference":"pcbcraft","locator":"geometry fixtures"}});
    for (key, change) in changes.as_object().unwrap() {
        value[key] = change.clone();
    }
    value
}

fn prepare_box(source: &NativeSource, meta: serde_json::Value, latest: u32, base: Option<u32>, allow_older: bool) -> Result<Prepared, String> {
    prepare(BOX, &Metadata::parse(&meta)?, source, &manifest(), latest, base, allow_older)
}

/// A valid box gives an r1 record whose text round-trips through the codec, and one asset whose
/// path and record both carry the SHA-256 and size of the exact bytes.
#[test]
fn a_valid_step_file_prepares_an_r1_record_and_its_asset() {
    let prepared = prepare_box(&destination(&Documents::new()), metadata(json!({})), 0, None, false).unwrap();
    let sha = format!("{:x}", Sha256::digest(BOX));
    let (path, text) = prepared.documents().iter().next().unwrap();
    assert_eq!(prepared.documents().len(), 1);
    assert_eq!(path, "models/box-body-r1.json");
    let record = ModelRecord::read(text).unwrap();
    assert_eq!(&record, prepared.record());
    assert_eq!(record.encode().unwrap(), *text);
    assert_eq!((record.library.as_str(), record.id.as_str(), record.revision), ("workshop", "box-body", 1));
    assert_eq!((record.geometry.sha256.as_str(), record.geometry.size_bytes), (sha.as_str(), BOX.len() as u64));
    assert!(record.source_frame.is_none());
    let (asset, bytes) = prepared.asset().unwrap();
    assert_eq!(asset, format!("models/assets/{sha}.step"));
    assert_eq!(bytes, BOX);
    let inspected = prepared.inspect();
    assert_eq!(inspected["address"], json!({"library":"workshop","id":"box-body","revision":1}));
    assert_eq!(inspected["asset"], json!({"path":asset,"sha256":sha,"size_bytes":BOX.len()}));
    assert_eq!(inspected["saved"], false);
    assert_eq!(inspected["documents"][path], json!(text));
}

/// A Y-up file with an origin offset gets the canonical source frame; Z up and a zero offset are
/// the identity and are omitted.
#[test]
fn up_axis_and_offset_give_the_canonical_source_frame() {
    let source = destination(&Documents::new());
    let offset = json!({"x_nm":0,"y_nm":0,"z_nm":-350000});
    let framed = prepare_box(&source, metadata(json!({"up_axis":"y","origin_offset":offset})), 0, None, false).unwrap();
    let frame = framed.record().source_frame.unwrap();
    assert_eq!(frame.up_axis, Some(UpAxis::Y));
    assert_eq!(frame.origin_offset.map(|o| o.z_nm), Some(-350_000));
    assert!(framed.documents().values().next().unwrap().contains("\"up_axis\": \"y\""));
    let identity = metadata(json!({"up_axis":"z","origin_offset":{"x_nm":0,"y_nm":0,"z_nm":0}}));
    assert!(prepare_box(&source, identity, 0, None, false).unwrap().record().source_frame.is_none());
}

/// The size bound is checked before anything reads the bytes.
#[test]
fn empty_and_oversized_files_are_refused() {
    assert!(check_size(0).unwrap_err().contains("empty"));
    assert!(check_size(MAX_MODEL_BYTES as usize + 1).unwrap_err().contains("64 MiB"));
    check_size(1).unwrap();
    check_size(MAX_MODEL_BYTES as usize).unwrap();
    let source = destination(&Documents::new());
    let meta = Metadata::parse(&metadata(json!({}))).unwrap();
    assert!(prepare(&[], &meta, &source, &manifest(), 0, None, false).unwrap_err().contains("empty"));
}

/// Bytes that are not STEP, or a file with one refused solid beside a valid one, are refused and
/// the message names the geometry code and the first refused entity.
#[test]
fn unreadable_files_and_refused_solids_are_refused() {
    let source = destination(&Documents::new());
    let meta = Metadata::parse(&metadata(json!({}))).unwrap();
    let error = prepare(b"not a step file", &meta, &source, &manifest(), 0, None, false).unwrap_err();
    assert!(error.contains("model_unreadable"), "{error}");

    let text = String::from_utf8(BOX.to_vec()).unwrap().replace("\r\n", "\n");
    let footer = "ENDSEC;\nEND-ISO-10303-21;";
    let spliced = text.replacen("('box',(#159,#167", "('box',(#159,#900,#167", 1).replacen(
        footer,
        &format!("#900=SHELL_BASED_SURFACE_MODEL('',(#901));\n#901=CLOSED_SHELL('',());\n{footer}"),
        1,
    );
    assert!(spliced.contains("#159,#900,#167") && spliced.contains("#901=CLOSED_SHELL"));
    let error = prepare(spliced.as_bytes(), &meta, &source, &manifest(), 0, None, false).unwrap_err();
    assert!(error.contains("unreadable") && error.contains("#900"), "{error}");
}

/// A pin cut at an angle, whose elliptic edge has no closed-form curve on its side, is imported: the
/// 3D views can show it, though the exact reader refuses it.
#[test]
fn a_file_the_3d_views_can_show_is_imported() {
    let pin: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step-fitted/slanted_pin.step");
    assert_eq!(pcbcraft_geometry::read_step(pin).unwrap().refused.len(), 1);
    let meta = Metadata::parse(&metadata(json!({}))).unwrap();
    let prepared = prepare(pin, &meta, &destination(&Documents::new()), &manifest(), 0, None, false).unwrap();
    assert_eq!(prepared.record().geometry.size_bytes, pin.len() as u64);
}

/// Metadata is required and checked: redistribution and source have no default, text and IDs
/// follow the record rules, and frame values stay within their bounds.
#[test]
fn missing_or_invalid_metadata_is_refused() {
    let source = destination(&Documents::new());
    let mut missing = metadata(json!({}));
    missing.as_object_mut().unwrap().remove("redistribution");
    let mut no_source = metadata(json!({}));
    no_source.as_object_mut().unwrap().remove("source");
    for meta in [
        missing,
        no_source,
        metadata(json!({"redistribution":"maybe"})),
        metadata(json!({"name":" padded"})),
        metadata(json!({"license":""})),
        metadata(json!({"id":"Bad ID"})),
        metadata(json!({"up_axis":"x"})),
        metadata(json!({"origin_offset":{"x_nm":100_000_001,"y_nm":0,"z_nm":0}})),
        metadata(json!({"source":{"kind":"","reference":"r","locator":"l"}})),
        metadata(json!({"unit":"mm"})),
    ] {
        assert!(prepare_box(&source, meta.clone(), 0, None, false).is_err(), "{meta}");
    }
}

/// A new ID starts at r1; the next import of the same ID is r2 when based on r1, and an import
/// not based on the latest revision needs `allow_older`. Identical content is refused.
#[test]
fn revisions_follow_the_shared_publication_rules() {
    let first = prepare_box(&destination(&Documents::new()), metadata(json!({"id":"box"})), 0, None, false).unwrap();
    let published = destination(first.documents());
    let changed = metadata(json!({"id":"box","redistribution":"unknown"}));
    let error = prepare_box(&published, changed.clone(), 1, None, false).unwrap_err();
    assert!(error.contains("already has revision 1") && error.contains("`base_revision: 1`") && error.contains("revision 2"), "{error}");
    // A stale base names both revisions.
    let parsed = Metadata::parse(&changed).unwrap();
    let error = check_revision(&parsed, "workshop", 3, Some(2), false).unwrap_err();
    assert!(error.contains("`base_revision` 2 is older than revision 3") && error.contains("`base_revision: 3`"), "{error}");
    assert_eq!(check_revision(&parsed, "workshop", 3, Some(3), false), Ok(()));
    assert_eq!(check_revision(&parsed, "workshop", 3, None, true), Ok(()));
    let second = prepare_box(&published, changed.clone(), 1, Some(1), false).unwrap();
    assert_eq!(second.record().revision, 2);
    assert_eq!(second.documents().keys().next().unwrap(), "models/box-body-r2.json");
    assert_eq!(prepare_box(&published, changed, 1, None, true).unwrap().record().revision, 2);
    let error = prepare_box(&published, metadata(json!({"id":"box"})), 1, Some(1), false).unwrap_err();
    assert!(error.contains("already published as r1"), "{error}");
}

/// An ID derived from the name never silently becomes a new revision of an existing model.
#[test]
fn a_derived_id_that_already_exists_is_refused() {
    let first = prepare_box(&destination(&Documents::new()), metadata(json!({})), 0, None, false).unwrap();
    let published = destination(first.documents());
    let error = prepare_box(&published, metadata(json!({"license":"MIT"})), 1, Some(1), false).unwrap_err();
    assert!(error.contains("box-body") && error.contains("`id`"), "{error}");
}

/// The shared command returns the address, record document and asset identity, never the bytes,
/// and changes no project or catalog. It is headless-only, so an open editor never reads STEP on
/// its loop.
#[test]
fn the_prepare_command_returns_the_record_and_asset_without_the_bytes() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let mut session = crate::Session::default();
    let before = session.libraries().inspect();
    let encoded = STANDARD.encode(BOX);
    let params = json!({"documents":{"library.json":manifest()},"metadata":metadata(json!({})),"step_base64":encoded});
    let result = session.execute(PREPARE_MODEL_IMPORT, &params).unwrap();
    let sha = format!("{:x}", Sha256::digest(BOX));
    assert_eq!(result["address"], json!({"library":"workshop","id":"box-body","revision":1}));
    assert_eq!(result["asset"], json!({"path":format!("models/assets/{sha}.step"),"sha256":sha,"size_bytes":BOX.len()}));
    assert_eq!(result["saved"], false);
    let record = ModelRecord::read(result["documents"]["models/box-body-r1.json"].as_str().unwrap()).unwrap();
    assert_eq!(record.geometry.sha256, sha);
    assert_eq!(result["inspection"]["solid_count"], 1, "{result}");
    assert_eq!(result["inspection"]["bounding_box"]["max_nm"]["z_nm"], 10_000_000);
    assert!(!result.to_string().contains(&encoded[..64]));
    assert_eq!(session.libraries().inspect(), before);
    assert!(crate::headless_only(PREPARE_MODEL_IMPORT));

    let mut invalid = params.clone();
    invalid["step_base64"] = json!("not base64!");
    assert_eq!(session.execute(PREPARE_MODEL_IMPORT, &invalid).unwrap_err().code(), crate::error_codes::ErrorCode::InvalidParams);
    let mut path = params;
    path["path"] = json!("/tmp/box.step");
    assert!(session.execute(PREPARE_MODEL_IMPORT, &path).is_err());
}

/// Inline STEP is capped at 8 MiB so the escaped frame fits the 16 MiB transports; the refusal
/// names the desktop command for larger files.
#[test]
fn inline_step_is_capped_at_8_mib() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let at_limit = STANDARD.encode(vec![0_u8; MAX_TRANSPORT_BYTES]);
    assert_eq!(decode_inline(&at_limit).unwrap().len(), MAX_TRANSPORT_BYTES);
    let over = STANDARD.encode(vec![0_u8; MAX_TRANSPORT_BYTES + 1]);
    assert!(decode_inline(&over).unwrap_err().contains("app.library_import_model"));
    let mut session = crate::Session::default();
    let params = json!({"documents":{"library.json":manifest()},"metadata":metadata(json!({})),"step_base64":over});
    let error = session.execute(PREPARE_MODEL_IMPORT, &params).unwrap_err();
    assert!(error.to_string().contains("app.library_import_model"), "{error}");
}

/// One STEP fixture of the geometry crate with the record `expected.json` keeps for it.
fn fixture(file: &str) -> (Vec<u8>, serde_json::Value) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../geometry/tests/fixtures/step");
    let expected: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("expected.json")).unwrap()).unwrap();
    let record = expected["fixtures"].as_array().unwrap().iter().find(|f| f["file"] == file).unwrap().clone();
    (std::fs::read(dir.join(file)).unwrap(), record)
}

/// The `inspection` of a fixture prepared with `meta` into an empty library.
fn inspection_of(file: &str, meta: serde_json::Value) -> serde_json::Value {
    let (bytes, _) = fixture(file);
    let source = destination(&Documents::new());
    prepare(&bytes, &Metadata::parse(&meta).unwrap(), &source, &manifest(), 0, None, false).unwrap().inspect()["inspection"].clone()
}

/// The reported corner as `[x, y, z]`; a missing box fails the test.
fn reported_corner(inspection: &serde_json::Value, corner: &str) -> [i64; 3] {
    let point = &inspection["bounding_box"][corner];
    ["x_nm", "y_nm", "z_nm"].map(|axis| point[axis].as_i64().unwrap_or_else(|| panic!("no {corner}.{axis} in {inspection}")))
}

/// Assert both reported corners lie within the fixtures' 1 µm tolerance of `min` and `max`.
fn assert_box(inspection: &serde_json::Value, min: [i64; 3], max: [i64; 3]) {
    for (corner, expected) in [("min_nm", min), ("max_nm", max)] {
        let reported = reported_corner(inspection, corner);
        assert!(reported.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1_000), "{corner}: {reported:?} is not {expected:?}");
    }
    assert_eq!(inspection["bounding_box_problem"], serde_json::Value::Null);
}

/// The corners `expected.json` records for a fixture, in the file's world frame.
fn expected_box(record: &serde_json::Value) -> ([i64; 3], [i64; 3]) {
    let corner = |key: &str| -> [i64; 3] { serde_json::from_value(record[key].clone()).unwrap() };
    (corner("min_nm"), corner("max_nm"))
}

/// The prepared reply reports what the reader saw: one solid, millimetres, and the box of the
/// body, with every key of the fixed shape present.
#[test]
fn the_prepared_import_reports_solids_units_and_the_bounding_box() {
    let inspection = inspection_of("box.step", metadata(json!({})));
    assert_eq!(inspection["solid_count"], 1, "{inspection}");
    assert_eq!(inspection["body_count"], 1);
    assert_eq!(inspection["length_units"], json!([{"millimetres_per_unit":1.0,"name":"millimetre"}]));
    assert_box(&inspection, [-5_000_000, 2_500_000, 0], [25_000_000, 22_500_000, 10_000_000]);
    let mut keys: Vec<&str> = inspection.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["body_count", "bounding_box", "bounding_box_problem", "length_units", "solid_count"]);
}

/// The unit is the one the file's representation context states, and the box is in nanometres
/// whatever that unit is: an inch and a metre file report their unit and their real size.
#[test]
fn the_inspection_names_the_file_unit_and_converts_the_box() {
    for (file, scale, name) in [("box_inch.step", 25.4, "inch"), ("box_metre.step", 1000.0, "metre"), ("assembly_inch.step", 25.4, "inch")] {
        let (_, record) = fixture(file);
        let inspection = inspection_of(file, metadata(json!({})));
        let units = inspection["length_units"].as_array().unwrap();
        assert_eq!(units.len(), 1, "{file}: {inspection}");
        assert!((units[0]["millimetres_per_unit"].as_f64().unwrap() - scale).abs() < 1e-9, "{file}: {inspection}");
        assert_eq!(units[0]["name"], name, "{file}");
        let (min, max) = expected_box(&record);
        assert_box(&inspection, min, max);
    }
}

/// The box bounds the curved faces, not only the vertices: a cylinder's circular edges have one
/// vertex each, and the reported box still reaches a full radius on both sides of the axis.
#[test]
fn the_inspection_box_reaches_curved_extrema() {
    for file in ["cylinder.step", "cylinder_x_axis_ap203.step", "hole_plate.step"] {
        let (_, record) = fixture(file);
        let (min, max) = expected_box(&record);
        assert_box(&inspection_of(file, metadata(json!({}))), min, max);
    }
    let cylinder = inspection_of("cylinder.step", metadata(json!({})));
    let (min, max) = (reported_corner(&cylinder, "min_nm"), reported_corner(&cylinder, "max_nm"));
    assert!((max[0] - min[0]).abs_diff(8_000_000) <= 1_000 && (max[1] - min[1]).abs_diff(8_000_000) <= 1_000, "{cylinder}");
}

/// Each use of a body counts as a solid and is measured where the file places it: a part placed
/// twice is one body and two solids, and turned or mapped placements move the box.
#[test]
fn the_inspection_applies_the_file_placements() {
    for file in [
        "assembly.step",
        "assembly_shared_part_turned.step",
        "assembly_nested_rotated.step",
        "assembly_mapped_rotated.step",
        "mapped_offset_origin.step",
    ] {
        let (_, record) = fixture(file);
        let inspection = inspection_of(file, metadata(json!({})));
        assert_eq!(inspection["body_count"], record["bodies"], "{file}: {inspection}");
        assert_eq!(inspection["solid_count"], record["placements"], "{file}: {inspection}");
        let (min, max) = expected_box(&record);
        assert_box(&inspection, min, max);
    }
    let shared = inspection_of("assembly_shared_part_turned.step", metadata(json!({})));
    assert_eq!((shared["body_count"].as_u64(), shared["solid_count"].as_u64()), (Some(1), Some(2)));
}

/// The box is in the model frame: the record's source frame is applied, so a Y-up file with an
/// origin offset reports a body seated on Z = 0 and centred on the origin, while the same file
/// without a source frame reports the file's own frame.
#[test]
fn the_inspection_box_is_in_the_model_frame() {
    let (_, record) = fixture("y_up.step");
    let (min, max) = expected_box(&record);
    assert_eq!((min, max), ([0, 0, -80_000_000], [100_000_000, 6_600_000, 0]));
    assert_box(&inspection_of("y_up.step", metadata(json!({}))), min, max);
    assert_box(&inspection_of("y_up.step", metadata(json!({"up_axis":"y"}))), [0, 0, 0], [100_000_000, 80_000_000, 6_600_000]);
    let offset = json!({"x_nm":-50_000_000,"y_nm":-40_000_000,"z_nm":0});
    let seated = inspection_of("y_up.step", metadata(json!({"up_axis":"y","origin_offset":offset})));
    assert_box(&seated, [-50_000_000, -40_000_000, 0], [50_000_000, 40_000_000, 6_600_000]);
    let shifted = inspection_of("box.step", metadata(json!({"origin_offset":{"x_nm":5_000_000,"y_nm":-2_500_000,"z_nm":1_000}})));
    assert_box(&shifted, [0, 0, 1_000], [30_000_000, 20_000_000, 10_001_000]);
}

/// A box that could not be measured keeps the import and the fixed reply shape: the box is null
/// and the reason is given in words, so a caller never reads a missing box as a checked one.
#[test]
fn an_unmeasured_box_reports_the_problem_instead_of_a_box() {
    let bounds = Err("operation_failed: no finite box".to_string());
    let inspection = Inspection { solids: 1, bodies: 1, length_units_mm: vec![1.0], bounds }.report();
    assert_eq!(inspection["bounding_box"], serde_json::Value::Null);
    assert_eq!(inspection["bounding_box_problem"], "operation_failed: no finite box");
    assert_eq!(world_bounds(&pcbcraft_geometry::StepRead::default(), 0), Err("The reader placed no body to measure.".into()));
}

/// A generated assembly that places one 10 × 4 × 2 mm block twice: once moved, once turned 30°
/// about Z, a placement that is not on the axes.
fn turned_assembly() -> Vec<u8> {
    use pcbcraft_geometry::{AssemblyPart, Body, Occurrence, Transform, write_step_assembly};
    let block = Body::cuboid("Block", [0, 0, 0], [10_000_000, 4_000_000, 2_000_000]).unwrap();
    let bodies = [&block];
    let (sin, cos) = 30_f64.to_radians().sin_cos();
    let turn = Transform { axes: [[cos, sin, 0.0], [-sin, cos, 0.0], [0.0, 0.0, 1.0]], translation_nm: [0; 3] };
    let parts = [AssemblyPart { name: "Block", bodies: &bodies }];
    let occurrences = [
        Occurrence { name: "moved", part: 0, transform: Transform::translation([0, -10_000_000, 0]) },
        Occurrence { name: "turned", part: 0, transform: turn },
    ];
    write_step_assembly("Turned", &parts, &occurrences).unwrap()
}

/// A body turned off the axes is moved before it is measured, so the box is that of the turned
/// faces: the 30° block reaches x = −4 sin 30° and y = 10 sin 30° + 4 cos 30°. The moved copy
/// below it is measured from the block's own box.
#[test]
fn a_freely_turned_solid_is_measured_after_its_placement() {
    let bytes = turned_assembly();
    let source = destination(&Documents::new());
    let prepared = prepare(&bytes, &Metadata::parse(&metadata(json!({}))).unwrap(), &source, &manifest(), 0, None, false).unwrap();
    let inspection = prepared.inspect()["inspection"].clone();
    assert_eq!((inspection["body_count"].as_u64(), inspection["solid_count"].as_u64()), (Some(1), Some(2)), "{inspection}");
    assert_box(&inspection, [-2_000_000, -10_000_000, 0], [10_000_000, 8_464_102, 2_000_000]);
}

/// The measuring work is bounded: placements on the axes cost nothing in the kernel and are never
/// counted, while placements off the axes past the limit give the reason instead of a box.
#[test]
fn turned_placements_past_the_limit_are_not_measured() {
    let turned = pcbcraft_geometry::read_step_preview(&turned_assembly()).unwrap();
    assert!(world_bounds(&turned, 1).is_ok());
    let refused = world_bounds(&turned, 0).unwrap_err();
    assert!(refused.contains("more than 0 placed solids off the axes"), "{refused}");
    for file in ["assembly.step", "assembly_shared_part_turned.step", "mapped_offset_origin.step", "box_inch.step"] {
        let read = pcbcraft_geometry::read_step_preview(&fixture(file).0).unwrap();
        assert!(world_bounds(&read, 0).is_ok(), "{file}: its placements are on the axes");
    }
}

/// Measuring from a body's own box agrees with moving the body first, within a nanometre, for
/// every fixture, whichever way each placement was measured.
#[test]
fn the_bounded_measurement_agrees_with_moving_every_body() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../geometry/tests/fixtures/step");
    let mut files: Vec<_> =
        std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()).filter(|path| path.extension().is_some_and(|e| e == "step")).collect();
    files.sort();
    assert!(files.len() >= 13, "{files:?}");
    for path in files {
        let read = pcbcraft_geometry::read_step_preview(&std::fs::read(&path).unwrap()).unwrap();
        let moved = read.bounding_box().unwrap().unwrap();
        let bounded = world_bounds(&read, MAX_TURNED_PLACEMENTS).unwrap();
        assert!(bounded.max_deviation_nm(&moved) <= 1, "{path:?}: {bounded:?} against {moved:?}");
    }
}

/// A scale that is no common unit is reported as a number without a name, and each distinct unit
/// of a mixed file is listed once, smallest first.
#[test]
fn unusual_and_mixed_units_are_listed_without_guessing_a_name() {
    let bounds = Err(String::new());
    let report = Inspection { solids: 3, bodies: 3, length_units_mm: vec![25.4, 1.0, 25.4, 7.5], bounds }.report();
    assert_eq!(
        report["length_units"],
        json!([{"millimetres_per_unit":1.0,"name":"millimetre"},{"millimetres_per_unit":7.5,"name":null},{"millimetres_per_unit":25.4,"name":"inch"}])
    );
}

/// A read of one 10 × 4 × 2 mm block whose least corner is `origin_nm`, placed once by
/// `transform`.
fn one_block(origin_nm: [i64; 3], transform: pcbcraft_geometry::Transform) -> StepRead {
    let block = pcbcraft_geometry::Body::cuboid("Block", origin_nm, [10_000_000, 4_000_000, 2_000_000]).unwrap();
    let placements = vec![pcbcraft_geometry::Placement { body: 0, transform }];
    StepRead { bodies: vec![block], length_units_mm: vec![1.0], placements, ..StepRead::default() }
}

/// A box is reported only inside the range the geometry layer holds, one kilometre either side
/// of zero, whichever way the placement was measured. A block moved past the range is refused
/// from its own box as it is when the kernel moves it, and so is a box the source frame carries
/// past the range.
#[test]
fn a_box_outside_the_supported_range_is_not_reported() {
    use pcbcraft_geometry::Transform;
    use pcbcraft_units::MAX_LENGTH_NM;
    let past = one_block([0; 3], Transform::translation([MAX_LENGTH_NM - 1_000_000, 0, 0]));
    assert!(past.bounding_box().is_err(), "moving the body in the kernel refuses the box");
    let refused = world_bounds(&past, 0).unwrap_err();
    assert!(refused.contains("outside the supported range"), "{refused}");
    let inside = one_block([0; 3], Transform::translation([MAX_LENGTH_NM - 11_000_000, 0, 0]));
    assert!(world_bounds(&inside, 0).is_ok());
    assert!(Inspection::of(&inside, None).bounds.is_ok());
    let frame = SourceFrame { up_axis: None, origin_offset: Some(PointNm { x_nm: 2_000_000, y_nm: 0, z_nm: 0 }) };
    let carried = Inspection::of(&inside, Some(frame)).bounds.unwrap_err();
    assert!(carried.contains("outside the supported range"), "{carried}");
}

/// A placement a rounding residue off the axes is measured from the body's own box only while
/// the residue moves no point of the body by half a nanometre. Far from its own origin the same
/// residue moves the box by nanometres, so that body is moved in the kernel, counts against the
/// limit, and its box still agrees with moving the body.
#[test]
fn an_axis_residue_on_a_distant_body_is_measured_in_the_kernel() {
    let residue = pcbcraft_geometry::Transform { axes: [[1.0, 0.0, 0.0], [-1e-12, 1.0, 0.0], [-1e-12, 0.0, 1.0]], translation_nm: [0; 3] };
    assert!(world_bounds(&one_block([0; 3], residue), 0).is_ok(), "a residue on a body near its origin stays on the axes");
    let far = one_block([0, 900_000_000_000, 900_000_000_000], residue);
    let moved = far.bounding_box().unwrap().unwrap();
    let bounded = world_bounds(&far, MAX_TURNED_PLACEMENTS).unwrap();
    assert!(bounded.max_deviation_nm(&moved) <= 1, "{bounded:?} against {moved:?}");
    let counted = world_bounds(&far, 0).unwrap_err();
    assert!(counted.contains("off the axes"), "{counted}");
}
