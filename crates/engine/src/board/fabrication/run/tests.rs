use super::*;
use crate::{
    ADD_DRAWING, SET_BOARD_SETUP,
    board::{
        drc::tests::outline,
        fill::{REFILL_ZONES, UNFILL_ZONES},
        origin::Source,
        output_recipe::SET_OUTPUT_RECIPE,
        setup::{LayerPurpose, Side},
        track::tests::{copper_layers, routed_fixture, view},
        zones::{ADD_ZONE, Options as ZoneOptions},
    },
    persistence::decode_documents,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use web_time::UNIX_EPOCH;

const RECIPE: Uuid = Uuid::from_u128(0x123);

/// Select two real layers on a board built with the same commands as the editor.
fn fixture() -> (Session, Value) {
    let mut session = routed_fixture();
    outline(&mut session);
    let board = view(&session);
    let outline = board.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap();
    let content = json!({"board":board.target.board,"name":"Prototype","units":"mm","file_stem":"proto",
        "gerber_layers":[outline.id,copper_layers(&session)[1]],"drill":false,
        "origin":{"kind":"point","x_nm":100,"y_nm":-200}});
    (session, content)
}

/// Select a closed outline and front mask on a fresh board with zero DRC violations.
fn clean_fixture() -> (Session, Value) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    outline(&mut session);
    let board = view(&session);
    let layers = board.layers();
    let outline_id = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let mask_id = layers.iter().find(|layer| layer.purpose == LayerPurpose::Mask && layer.side == Some(Side::Front)).unwrap().id;
    let content = json!({"board":board.target.board,"name":"Clean","units":"mm","file_stem":"clean",
        "gerber_layers":[outline_id,mask_id],"drill":false,
        "origin":{"kind":"board_zero"}});
    (session, content)
}

/// Store the recipe through the shared command, not by mutating the captured project.
fn set_recipe(session: &mut Session, content: &Value) {
    session.apply(SET_OUTPUT_RECIPE, &json!({"recipe":RECIPE,"expected_revision":session.revision(),"content":content})).unwrap();
}

/// Only finish a real DRC job on the fixture; use a bounded loop so a stalled job fails the test.
fn completed_check(session: &Session, params: &Value) -> CompletedCheck {
    let mut job = session.design_check_job(params).unwrap();
    assert!(job.completed_source().is_none());
    for _ in 0..256 {
        if job.step(128) {
            let before_take = job.completed_source().unwrap();
            let report = job.take_report().unwrap();
            let after_take = job.completed_source().unwrap();
            assert_eq!(before_take.violation_count(), report.total);
            assert_eq!(after_take.violation_count(), report.total);
            return after_take;
        }
    }
    panic!("fixture DRC did not complete");
}

/// Verify a captured fabrication run sets `uses_rule_overrides` only when a fabrication profile
/// strictly raises at least one effective design-rule minimum, which also reports a rule-level
/// finding for the looser minimum.
#[test]
fn captured_fabrication_run_marks_only_profile_limits_that_raised_a_minimum() {
    let (mut session, content) = clean_fixture();
    set_recipe(&mut session, &content);
    let checked_revision = session.revision();
    let clearance = crate::board::drc::DEFAULT_CLEARANCE_NM;
    for (spacing, expected) in [
        (clearance - 1, DrcFreshness::Clean { checked_revision, uses_rule_overrides: false }),
        (clearance, DrcFreshness::Clean { checked_revision, uses_rule_overrides: false }),
        (clearance + 1, DrcFreshness::Failed { checked_revision, violation_count: 1, uses_rule_overrides: true }),
    ] {
        let profile = json!({"format":crate::board::fabrication_profile::CURRENT_FORMAT,"id":Uuid::from_u128(7),"revision":1,"name":"Standard",
            "version_date":"2026-12-13","provenance":{"document":"Synthetic capability table"},"units":{"length":"nm","ratio":"1"},
            "constraints":{"copper":{"min_copper_spacing_nm":spacing}}});
        let completed = completed_check(&session, &json!({"board":content["board"],"fabrication_profile":profile}));
        let captured = session.capture_fabrication_run(RECIPE, checked_revision, Some(&completed)).unwrap();
        assert_eq!(captured.drc(), expected);
    }
}

/// A saved recipe selects the original outline layer, even after another precedes it.
#[test]
fn selected_outline_keeps_the_saved_gerber_layer() {
    let (mut s, content) = clean_fixture();
    let first = Uuid::from_u128(0x101);
    let mechanical = Uuid::from_u128(0x102);
    let mut setup = json!(s.project().unwrap().board_setup().unwrap());
    let layers = setup["layers"].as_array_mut().unwrap();
    layers.insert(0, json!({"id":first,"name":"Alternate outline","purpose":"outline"}));
    layers.push(json!({"id":mechanical,"name":"Mechanical","purpose":"mechanical"}));
    s.apply(SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
    let p = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
    let points = [p(0, 0), p(20_000_000, 0), p(20_000_000, 20_000_000), p(0, 20_000_000)];
    s.apply(ADD_DRAWING, &json!({"layer":mechanical,"points":points,"closed":true,"stroke_nm":150_000,"expected_revision":s.revision()})).unwrap();
    let source = view(&s).drawings().into_iter().find(|d| d.layer == mechanical).unwrap().id;
    set_recipe(&mut s, &content);
    let generate = |s: &Session| s.capture_fabrication_run(RECIPE, s.revision(), None).unwrap().generate().unwrap();
    let before = generate(&s);
    let mut params = json!({"drawings":[source],"expected_revision":s.revision(),"dry_run":true});
    let preview = s.execute(crate::SET_OUTLINE_FROM_DRAWINGS, &params).unwrap();
    assert_eq!(preview["outline_from_drawings"]["layer"], content["gerber_layers"][0]);
    params["dry_run"] = json!(false);
    s.apply(crate::SET_OUTLINE_FROM_DRAWINGS, &params).unwrap();
    assert_ne!(generate(&s).files, before.files);

    // A split profile needs an explicit decision rather than a silent layer change.
    let cutout = [p(1_000_000, 1_000_000), p(2_000_000, 1_000_000), p(1_000_000, 2_000_000)];
    s.apply(ADD_DRAWING, &json!({"layer":first,"points":cutout,"closed":true,"expected_revision":s.revision()})).unwrap();
    let revision = s.revision();
    params["expected_revision"] = json!(revision);
    let error = s.execute(crate::SET_OUTLINE_FROM_DRAWINGS, &params).unwrap_err();
    assert!(error.to_string().contains("multiple Board Outline layers"));
    assert_eq!(s.revision(), revision);
    params["layer"] = content["gerber_layers"][0].clone();
    s.apply(crate::SET_OUTLINE_FROM_DRAWINGS, &params).unwrap();
    generate(&s);
}
/// A clean DRC records `Clean`, stays isolated in an already captured run across later edits,
/// and turns `Stale` on any post-capture edit while a fresh check restores `Clean`.
#[test]
fn captured_fabrication_run_records_clean_drc_and_turns_stale_after_edit() {
    let (mut session, content) = clean_fixture();
    set_recipe(&mut session, &content);
    let revision = session.revision();
    let completed = completed_check(&session, &json!({"board":content["board"]}));
    assert_eq!(completed.violation_count(), 0);
    assert!(completed.is_current(&session));

    let fixed_clock = || UNIX_EPOCH + Duration::from_millis(951_827_696_999);
    let capture = |s: &Session, drc: Option<&CompletedCheck>| s.capture_fabrication_run_with_clock(RECIPE, s.revision(), drc, fixed_clock).unwrap();
    let captured = capture(&session, Some(&completed));
    assert_eq!(captured.drc(), DrcFreshness::Clean { checked_revision: revision, uses_rule_overrides: false });
    let reference = capture(&session, Some(&completed)).generate().unwrap();
    assert_eq!(captured.snapshot_id(), reference.record.snapshot_id);
    assert_eq!(captured.snapshot_sha256(), reference.record.snapshot_sha256);
    assert_eq!(reference.record.drc, DrcFreshness::Clean { checked_revision: revision, uses_rule_overrides: false });
    let serialized = serde_json::to_value(&reference.record).unwrap();
    assert_eq!(serialized["drc"], json!({"status":"clean","checked_revision":revision,"uses_rule_overrides":false}));
    assert_eq!(serialized["snapshot_id"], json!(reference.record.snapshot_id));
    assert_eq!(serialized["snapshot_sha256"], json!(reference.record.snapshot_sha256));
    assert_eq!(serialized["source_revision"], json!(reference.record.source_revision));
    assert_eq!(serialized["selected_outputs"], json!(true));
    assert_eq!(serialized["files"].as_array().unwrap().len(), 2);

    // Edit the front mask layer inside the board outline after capture.
    session
        .apply(
            ADD_DRAWING,
            &json!({"layer":content["gerber_layers"][1],"closed":false,"stroke_nm":100_000,"points":[
                {"x_nm":5_000_000,"y_nm":5_000_000},{"x_nm":15_000_000,"y_nm":5_000_000}],"expected_revision":revision}),
        )
        .unwrap();
    assert!(!completed.is_current(&session));

    // Pre-edit capture stays completely isolated from the post-capture edit.
    let frozen = captured.generate().unwrap();
    assert_eq!(frozen, reference);

    // New capture with the pre-edit check records `Stale` with its original violation count.
    let post_edit = capture(&session, Some(&completed)).generate().unwrap();
    assert_ne!(post_edit.files, reference.files);
    assert_ne!(post_edit.record.snapshot_id, reference.record.snapshot_id);
    assert_ne!(post_edit.record.snapshot_sha256, reference.record.snapshot_sha256);
    assert_eq!(post_edit.record.drc, DrcFreshness::Stale { checked_revision: revision, violation_count: 0, uses_rule_overrides: false });
    assert_eq!(json!(post_edit.record.drc), json!({"status":"stale","checked_revision":revision,"violation_count":0,"uses_rule_overrides":false}));

    // A fresh DRC on the edited board restores `Clean` at the new revision.
    let edited_revision = session.revision();
    let refreshed = completed_check(&session, &json!({"board":content["board"]}));
    assert_eq!(refreshed.violation_count(), 0);
    assert!(refreshed.is_current(&session));
    let clean_again = capture(&session, Some(&refreshed)).generate().unwrap();
    assert_eq!(clean_again.record.drc, DrcFreshness::Clean { checked_revision: edited_revision, uses_rule_overrides: false });

    // Undoing the edit invalidates both prior checks and never revives the pre-edit check.
    session.apply("edit.undo", &Value::Null).unwrap();
    let after_undo = capture(&session, Some(&completed)).generate().unwrap();
    assert_eq!(after_undo.record.drc, DrcFreshness::Stale { checked_revision: revision, violation_count: 0, uses_rule_overrides: false });
}

/// Generation after a live edit uses the pre-edit geometry, recipe and check status. A new
/// capture records the old check revision as stale, without rerunning DRC or editing the board.
#[test]
fn captured_fabrication_run_uses_pre_edit_bytes_and_records_drc_revision() {
    let (mut authored, mut content) = fixture();
    set_recipe(&mut authored, &content);
    let saved = encode_documents(authored.snapshot().unwrap()).unwrap();
    let mut session = Session::default();
    session.open_snapshot(decode_documents(&saved).unwrap());
    let revision = session.revision();
    let completed = completed_check(&session, &json!({"board":content["board"]}));
    let violations = completed.violation_count();
    assert!(violations > 0, "routed_fixture has unrouted airwires so DRC fails");
    let fixed_clock = || UNIX_EPOCH + Duration::from_millis(951_827_696_999);
    let capture = |s: &Session| s.capture_fabrication_run_with_clock(RECIPE, revision, Some(&completed), fixed_clock).unwrap();
    let reference = capture(&session).generate().unwrap();
    // Leave this capture unrun until the edit; the reference must not prime its output.
    let captured = capture(&session);
    assert_eq!(captured.captured_at_utc(), "2000-02-29T12:34:56Z");
    assert_eq!(captured.project_guid(), view(&session).target.project);
    assert_eq!(captured.source_revision(), &reference.record.snapshot_sha256[..24]);
    assert_eq!(captured.snapshot_id(), reference.record.snapshot_id);
    assert_eq!(captured.snapshot_sha256(), reference.record.snapshot_sha256);
    assert_eq!(reference.record.drc, DrcFreshness::Failed { checked_revision: revision, violation_count: violations, uses_rule_overrides: false });
    assert_eq!(
        json!(reference.record.drc),
        json!({"status":"failed","checked_revision":revision,"violation_count":violations,"uses_rule_overrides":false})
    );
    assert_eq!(reference.record.revision, revision);
    assert_eq!(reference.record.target, view(&session).target);
    assert_eq!(reference.record.origin.source, Source::Recipe { recipe: RECIPE });
    assert_eq!((reference.record.origin.at.x_nm, reference.record.origin.at.y_nm), (100, -200));
    assert_eq!(reference.files.len(), 2);
    assert_eq!(reference.files[1].name, "proto-Outline.gbr");
    assert!(reference.files[0].contents.contains("%TF.FileFunction,Copper,L2,Bot*%"));
    assert_eq!(reference.record.manifest.files.len(), reference.files.len());
    assert!(reference.record.manifest.selected_outputs);
    assert!(reference.outline.is_some());
    for (file, artifact) in reference.files.iter().zip(&reference.record.manifest.files) {
        assert_eq!(file.name, artifact.name);
        assert_eq!(file.contents.len() as u64, artifact.size_bytes);
        assert_eq!(format!("{:x}", Sha256::digest(file.contents.as_bytes())), artifact.sha256);
    }
    assert_eq!(reference.record.manifest.generator_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(reference.record.snapshot_id.len(), 64);
    assert_eq!(reference.record.snapshot_sha256.len(), 64);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    assert_eq!(session.revision(), revision);

    // Add a closed cutout inside the fixture perimeter; open strokes are not exported to Profile.
    let point = |x_nm: i64, y_nm: i64| json!({"x_nm":x_nm,"y_nm":y_nm});
    let cutout = [point(-4_000_000, -4_000_000), point(-3_000_000, -4_000_000), point(-3_000_000, -3_000_000), point(-4_000_000, -3_000_000)];
    session.apply(ADD_DRAWING, &json!({"layer":content["gerber_layers"][0],"closed":true,"points":cutout,"expected_revision":revision})).unwrap();
    let edited = session.snapshot().unwrap();
    let edited_revision = session.revision();
    let rerun = session.capture_fabrication_run_with_clock(RECIPE, edited_revision, Some(&completed), fixed_clock).unwrap().generate().unwrap();
    assert_eq!(rerun.files[0].name, reference.files[0].name);
    let old_id = format!(",{}*%", captured.source_revision());
    let new_id = format!(",{}*%", rerun.record().source_revision);
    assert!(reference.files[0].contents.contains(old_id.as_str()));
    assert_eq!(rerun.files[0].contents, reference.files[0].contents.replace(old_id.as_str(), new_id.as_str()));
    assert_ne!(rerun.files[1].contents, reference.files[1].contents.replace(old_id.as_str(), new_id.as_str()));
    assert_ne!(rerun.record.snapshot_id, reference.record.snapshot_id);
    assert_ne!(rerun.record.snapshot_sha256, reference.record.snapshot_sha256);
    assert_eq!(rerun.record.recipe_sha256, reference.record.recipe_sha256);
    assert_eq!(rerun.record.revision, edited_revision);
    assert_eq!(rerun.record.drc, DrcFreshness::Stale { checked_revision: revision, violation_count: violations, uses_rule_overrides: false });
    let frozen = captured.generate().unwrap();
    assert_eq!(frozen.files, reference.files);
    assert_eq!(frozen.record().captured_at_utc, "2000-02-29T12:34:56Z");
    assert_eq!(frozen.record().revision, revision);
    assert_eq!(frozen.record().source_revision, captured.source_revision());
    assert_ne!(rerun.record().source_revision, frozen.record().source_revision);
    assert_eq!(serde_json::to_vec(&frozen.record).unwrap(), serde_json::to_vec(&reference.record).unwrap());
    assert!(Arc::ptr_eq(&edited, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), edited_revision);
    // One undo removes the drawing: neither capture nor generation added a history item.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);

    content["file_stem"] = json!("changed");
    set_recipe(&mut session, &content);
    let renamed = session.capture_fabrication_run(RECIPE, session.revision(), None).unwrap();
    assert_ne!(renamed.generate().unwrap().record.recipe_sha256, reference.record.recipe_sha256);
    assert_eq!(captured.generate().unwrap(), reference);
}

/// Ucamco Gerber 2026.05 §§5.6.6 and 5.6.8: a new capture date reaches each selected
/// Gerber header, while reopening unchanged content preserves the project identity.
#[test]
fn captured_fabrication_run_identifies_content_across_openings() {
    let (mut authored, mut content) = fixture();
    let layers: Vec<_> = view(&authored)
        .layers()
        .into_iter()
        .filter(|layer| {
            matches!(
                layer.purpose,
                LayerPurpose::Copper | LayerPurpose::Mask | LayerPurpose::Paste | LayerPurpose::Silkscreen | LayerPurpose::Outline
            )
        })
        .map(|layer| layer.id)
        .collect();
    content["gerber_layers"] = json!(layers);
    content["drill"] = json!(true);
    set_recipe(&mut authored, &content);
    let saved = encode_documents(authored.snapshot().unwrap()).unwrap();
    let capture = |s: &Session, seconds| {
        s.capture_fabrication_run_with_clock(RECIPE, s.revision(), None, || UNIX_EPOCH + Duration::from_secs(seconds)).unwrap()
    };
    let first = capture(&authored, 1);
    let before = first.generate().unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    let second = capture(&reopened, 301);
    let reopened_run = second.generate().unwrap();
    // The fixture clock has advanced five minutes, but the same capture is still byte-identical.
    let later = first.generate().unwrap();
    assert_eq!(before, later);
    assert_eq!(super::super::zip(before.files()).unwrap(), super::super::zip(later.files()).unwrap());
    assert_eq!(before.clone().into_archive().unwrap(), later.into_archive().unwrap());
    assert_ne!(first.captured_at_utc(), second.captured_at_utc());
    assert_eq!(first.project_guid(), second.project_guid());
    assert_eq!(first.source_revision(), second.source_revision());
    assert_eq!(second.source_revision().len(), 24);
    let project_name = &authored.project().unwrap().name;
    let project_id = format!("%TF.ProjectId,{project_name},{},{}*%\n", first.project_guid(), first.source_revision());
    let captured_date = "%TF.CreationDate,1970-01-01T00:00:01Z*%\n";
    let reopened_date = "%TF.CreationDate,1970-01-01T00:05:01Z*%\n";
    let ordinary_fill = view(&authored).capture_zone_fill();
    let ordinary_recipe = view(&authored)
        .fabrication_selection(
            Selection::recipe(&authored.project().unwrap().output_recipes()[0], "", &ordinary_fill),
            crate::board::fabrication::Build::default(),
        )
        .unwrap();
    let capture_header = format!("{captured_date}{project_id}");
    assert_eq!(before.files().len(), layers.len() + 1);
    assert_eq!(before.files().len(), reopened_run.files().len());
    assert_eq!(before.files().len(), ordinary_recipe.files.len());
    for ((original, same_design), plain) in before.files().iter().zip(reopened_run.files()).zip(&ordinary_recipe.files) {
        assert_eq!(original.name, same_design.name);
        assert_eq!(original.name, plain.name);
        if original.name.ends_with(".drl") {
            assert_eq!(original, same_design);
            assert_eq!(original, plain);
            continue;
        }
        assert!(original.name.ends_with(".gbr"));
        let (header, body) = original.contents.split_once("%FSLAX46Y46*%").unwrap();
        assert!(header.ends_with(capture_header.as_str()));
        assert_eq!(header.matches("%TF.CreationDate,").count(), 1);
        assert_eq!(header.matches("%TF.ProjectId,").count(), 1);
        assert!(!body.contains("%TF."));
        assert_eq!(original.contents.replace(captured_date, reopened_date), same_design.contents);
        assert_eq!(original.contents.replace(capture_header.as_str(), ""), plain.contents);
    }
    let ordinary = authored.export_fabrication(&json!({})).unwrap();
    assert!(ordinary.iter().all(|file| !file.contents.contains("%TF.CreationDate,") && !file.contents.contains("%TF.ProjectId,")));
    let board = reopened.project().unwrap().board_target().unwrap().board;
    let comment = json!({"board":board,"at":{"x_nm":0,"y_nm":0},"text":"Check","author":"Ada","expected_revision":reopened.revision()});
    reopened.execute(crate::review_comments::ADD, &comment).unwrap();
    assert_eq!(capture(&reopened, 2).source_revision(), second.source_revision(), "a review comment is no part of the outputs");
    content["file_stem"] = json!("new-stem");
    set_recipe(&mut reopened, &content);
    let changed = capture(&reopened, 2);
    assert_eq!(second.project_guid(), changed.project_guid());
    assert_ne!(second.source_revision(), changed.source_revision());
}

/// Native projects with a non-Gerber UUID can still generate their saved drill-only
/// recipe. The same UUID is refused when a Gerber file would contain it.
#[test]
fn captured_drill_only_recipe_accepts_a_native_uuid_without_gerber_support() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let id = "698c64ee-a831-5c7d-b68b-02ffa2e94ed0".parse().unwrap();
    let mut source = session.snapshot().unwrap();
    // Adopt the fixture ID before any board-owned records are authored.
    Arc::make_mut(&mut source).id = id;
    session.open_snapshot(source);
    session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    outline(&mut session);
    let board = view(&session).target.board;
    let gerber_layers = json!([copper_layers(&session)[0]]);
    let mut content = json!({"board":board,"name":"Drill only","units":"mm","file_stem":"holes","gerber_layers":[],"drill":true});
    set_recipe(&mut session, &content);

    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    let capture = |s: &Session| s.capture_fabrication_run_with_clock(RECIPE, s.revision(), None, || UNIX_EPOCH).unwrap();
    let drill = capture(&reopened);
    assert_eq!(drill.project_guid(), id);
    let generated = drill.generate().unwrap();
    let expected_fill = view(&reopened).capture_zone_fill();
    let expected = view(&reopened)
        .fabrication_selection(
            Selection::recipe(&reopened.project().unwrap().output_recipes()[0], "", &expected_fill),
            crate::board::fabrication::Build::default(),
        )
        .unwrap();
    assert_eq!(generated.files(), expected.files.as_slice());
    assert_eq!(generated.files().len(), 1);
    assert!(generated.files()[0].name.ends_with("-PTH.drl"));

    let mut assembly_only = content.clone();
    assembly_only["assembly_layers"] = json!(true);
    set_recipe(&mut reopened, &assembly_only);
    assert!(capture(&reopened).generate().unwrap_err().contains("Gerber project ID"));

    content["gerber_layers"] = gerber_layers;
    set_recipe(&mut reopened, &content);
    assert!(capture(&reopened).generate().unwrap_err().contains("Gerber project ID"));
}

/// The capture clock must represent a UTC date. Refuse an invalid clock at capture,
/// never silently stamp generation time or mutate the project revision.
#[test]
fn captured_fabrication_run_rejects_unsupported_clock_dates() {
    let (mut s, content) = fixture();
    set_recipe(&mut s, &content);
    let revision = s.revision();
    let result = s.capture_fabrication_run_with_clock(RECIPE, revision, None, || UNIX_EPOCH - Duration::from_secs(1));
    assert!(matches!(result, Err(CommandError::Unavailable(message)) if message.contains("system clock")));
    assert_eq!(s.revision(), revision);
    assert_eq!(capture_time::format_utc(UNIX_EPOCH).as_deref(), Some("1970-01-01T00:00:00Z"));
    let century = UNIX_EPOCH + Duration::from_secs(4_107_542_400);
    assert_eq!(capture_time::format_utc(century).as_deref(), Some("2100-03-01T00:00:00Z"));
    let max_supported = UNIX_EPOCH + Duration::from_secs(253_402_300_799);
    assert_eq!(capture_time::format_utc(max_supported).as_deref(), Some("9999-12-31T23:59:59Z"));
    let unsupported = UNIX_EPOCH + Duration::from_secs(253_402_300_800);
    assert_eq!(capture_time::format_utc(unsupported), None);
}

/// Matching revision numbers from distinct openings do not make a check current; overrides
/// are visible independently of freshness. A run with no completed check says so explicitly.
#[test]
fn captured_fabrication_run_does_not_confuse_openings_or_override_rules() {
    let (mut authored, content) = fixture();
    set_recipe(&mut authored, &content);
    let snapshot = authored.snapshot().unwrap();
    let mut s = Session::default();
    let mut other = Session::default();
    s.open_snapshot(snapshot.clone());
    other.open_snapshot(snapshot);
    let rev = s.revision();
    assert_eq!(rev, other.revision());
    let completed = completed_check(&s, &json!({"clearance_nm":300_000}));
    let violations = completed.violation_count();
    assert!(violations > 0);
    let generate = |s: &Session, completed: Option<&CompletedCheck>| s.capture_fabrication_run(RECIPE, rev, completed).unwrap().generate().unwrap();
    assert_eq!(
        generate(&s, Some(&completed)).record.drc,
        DrcFreshness::Failed { checked_revision: rev, violation_count: violations, uses_rule_overrides: true }
    );
    assert_eq!(
        generate(&other, Some(&completed)).record.drc,
        DrcFreshness::Stale { checked_revision: rev, violation_count: violations, uses_rule_overrides: true }
    );
    assert_eq!(json!(generate(&s, None).record.drc), json!({"status":"not_recorded"}));
    // A completed check belonging to another physical board is never attributed to this board.
    let (other_board, other_content) = clean_fixture();
    let foreign = completed_check(&other_board, &json!({"board":other_content["board"]}));
    assert_eq!(generate(&s, Some(&foreign)).record.drc, DrcFreshness::NotRecorded);
}

/// Missing or ambiguous inputs produce no files, and unsupported settings stay authorable
/// without ever being mistaken for supported fabrication outputs.
#[test]
fn captured_fabrication_run_refuses_missing_or_unsupported_inputs() {
    let (mut s, content) = fixture();
    assert!(s.capture_fabrication_run(RECIPE, s.revision(), None).err().unwrap().to_string().contains("not saved"));
    let old = s.revision();
    set_recipe(&mut s, &content);
    assert!(matches!(s.capture_fabrication_run(RECIPE, old, None), Err(CommandError::StaleRevision { current }) if current == s.revision()));
    let setup = view(&s).setup().unwrap().with_added_technical_layer("Extra mask".into(), LayerPurpose::Mask, Some(Side::Front)).unwrap();
    s.apply(SET_BOARD_SETUP, &json!({"setup":setup,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();
    let layers = view(&s).layers();
    let select = |purpose| layers.iter().filter(move |layer| layer.purpose == purpose && layer.side == Some(Side::Front)).map(|layer| layer.id);
    let masks: Vec<_> = select(LayerPurpose::Mask).collect();
    assert_eq!(masks.len(), 2);
    for (field, value, reason) in [
        ("units", json!("in"), "only millimeters"),
        ("assembly_profile", json!({"profile":Uuid::from_u128(13),"revision":1}), "assembly profile"),
        ("gerber_layers", json!([Uuid::from_u128(13)]), "unavailable"),
        ("gerber_layers", json!([select(LayerPurpose::Courtyard).next().unwrap()]), "does not support"),
    ] {
        let mut invalid = content.clone();
        invalid[field] = value;
        set_recipe(&mut s, &invalid);
        let snapshot = s.snapshot().unwrap();
        let revision = s.revision();
        let captured = s.capture_fabrication_run(RECIPE, revision, None).unwrap();
        assert!(captured.generate().unwrap_err().contains(reason), "{field}: {reason}");
        assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
        assert_eq!(revision, s.revision());
    }

    // Selecting one of two same-side mask layers plots only that layer's artwork
    // and matches Output Setup on Gerber body and manifest metadata.
    let point = |x_nm: i64, y_nm: i64| json!({"x_nm":x_nm,"y_nm":y_nm});
    let mask_a = [point(1_000_000, 1_000_000), point(2_000_000, 1_000_000)];
    let mask_b = [point(3_000_000, 3_000_000), point(4_000_000, 3_000_000)];
    s.apply(ADD_DRAWING, &json!({"layer":masks[0],"closed":false,"stroke_nm":100_000,"points":mask_a,"expected_revision":s.revision()})).unwrap();
    s.apply(ADD_DRAWING, &json!({"layer":masks[1],"closed":false,"stroke_nm":100_000,"points":mask_b,"expected_revision":s.revision()})).unwrap();
    let mut one_mask = content.clone();
    one_mask["gerber_layers"] = json!([masks[0]]);
    set_recipe(&mut s, &one_mask);
    let captured_single = s.capture_fabrication_run(RECIPE, s.revision(), None).unwrap();
    let single = captured_single.generate().unwrap();
    assert_eq!(single.files.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["proto-Mask_Top.gbr"]);
    assert!(single.files[0].contents.contains("X999900Y-1000200D02*"));
    assert!(!single.files[0].contents.contains("X2999900Y-3000200D02*"));
    assert!(single.outline.is_none());
    let single_header = format!(
        "%TF.CreationDate,{}*%\n%TF.ProjectId,{},{},{}*%\n",
        captured_single.captured_at_utc(),
        s.project().unwrap().name,
        captured_single.project_guid(),
        captured_single.source_revision()
    );
    let setup_report = s.execute(super::super::EXPORT_FABRICATION, &json!({"board":one_mask["board"],"configuration":one_mask})).unwrap();
    assert!(single.files[0].contents.contains(single_header.as_str()));
    assert_eq!(single.files[0].contents.replace(single_header.as_str(), ""), setup_report["fabrication"]["files"][0]["contents"].as_str().unwrap());
    assert_eq!(single.record.manifest.generator_version, setup_report["fabrication"]["manifest"]["generator_version"].as_str().unwrap());
    assert_eq!(single.record.manifest.selected_outputs, setup_report["fabrication"]["manifest"]["selected_outputs"].as_bool().unwrap());

    let mut drill = content;
    drill["gerber_layers"] = json!(masks);
    drill["drill"] = json!(true);
    set_recipe(&mut s, &drill);
    let both = s.capture_fabrication_run(RECIPE, s.revision(), None).unwrap().generate().unwrap();
    assert_eq!(both.files.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["proto-Mask_Top.gbr", "proto-PTH.drl"]);
    assert!(both.files[0].contents.contains("X999900Y-1000200D02*"));
    assert!(both.files[0].contents.contains("X2999900Y-3000200D02*"));
    drill["gerber_layers"] = json!([]);
    set_recipe(&mut s, &drill);
    let drill_only = s.capture_fabrication_run(RECIPE, s.revision(), None).unwrap().generate().unwrap();
    assert_eq!(drill_only.files, both.files[1..]);
}

/// Read back the active `.N` attribute on every `Conductor` pour region (`G36*`..`G37*`)
/// through the strict Gerber X2 object-attribute state machine (`%TO.N` / `%TD.N`).
fn active_conductor_pour_nets(text: &str) -> Result<Vec<Option<String>>, &'static str> {
    let read = super::super::tests::try_read_gerber(text, "Copper,L1,Top", "Positive")?;
    Ok(read
        .drawn
        .iter()
        .zip(&read.objects)
        .filter(|(drawn, _)| matches!(drawn, super::super::tests::Drawn::Pour(_)))
        .map(|(_, (function, object))| {
            assert_eq!(*function, Some("Conductor"));
            object.net.clone()
        })
        .collect())
}

/// Capture freezes the current copper zone fill alongside the project snapshot: a later
/// pour removal, repour or live edit + repour cannot alter or break an already-captured run,
/// while new captures reflect the updated pour and check state.
#[test]
fn captured_fabrication_run_freezes_zone_fill_across_repour_and_unfill() {
    let (mut s, mut content) = fixture();
    let front = copper_layers(&s)[0];
    let silk = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(Side::Front)).unwrap().id;
    let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    content["gerber_layers"] = json!([front]);
    content["test_netlist"] = json!(true);
    set_recipe(&mut s, &content);
    let (target, pad_pin, zone_design_net) = {
        let board = view(&s);
        let (footprint, reference, pad, net) = board
            .footprints()
            .find_map(|footprint| {
                let (pad, net) = footprint.pads.into_iter().find_map(|pad| {
                    let net = pad.net.filter(|net| !net.is_empty())?;
                    Some((pad.number, net))
                })?;
                Some((footprint.id, footprint.reference.into_owned(), pad, net))
            })
            .unwrap();
        let target = board.net_class_target_for_copper(&format!("{footprint}:{pad}")).unwrap().unwrap();
        (target, (reference, pad), net)
    };
    let point = |x_mm: i64, y_mm: i64| json!({"x_nm":x_mm * 1_000_000,"y_nm":y_mm * 1_000_000});
    let zone = [point(-10, -10), point(30, -10), point(30, 40), point(-10, 40)];
    s.apply(ADD_ZONE, &json!({"target":target,"layer":front,"points":zone,"options":ZoneOptions::default(),"expected_revision":s.revision()}))
        .unwrap();
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");

    // An inline selection keeps the current pour and reports its active `.N` attribute with the
    // expected neutral net (matching both the design export's sorted order and the target pad) on
    // both the headless and the deferred route, without claiming a captured recipe run.
    let design_report = s.execute(crate::EXPORT_FABRICATION, &json!({"configuration":content})).unwrap()["fabrication"].clone();
    let design_copper = design_report["files"][0]["contents"].as_str().unwrap();
    let design_read = super::super::tests::try_read_gerber(design_copper, "Copper,L1,Top", "Positive").unwrap();
    let design_pad_net = design_read
        .objects
        .iter()
        .find_map(|(_, object)| (object.pin.as_ref() == Some(&pad_pin)).then_some(object.net.as_deref()).flatten())
        .expect("target pad net in design export");
    assert_eq!(design_pad_net, zone_design_net);
    let design_pours = active_conductor_pour_nets(design_copper).unwrap();
    assert!(!design_pours.is_empty(), "expected at least one poured conductor region");
    assert!(design_pours.iter().all(|net| net.as_deref() == Some(zone_design_net.as_str())));

    let design_names: BTreeSet<&str> =
        design_read.objects.iter().filter_map(|(_, object)| object.net.as_deref().filter(|name| !name.is_empty())).collect();
    assert!(design_names.len() >= 2, "fixture should carry at least two distinct named nets: {design_names:?}");
    let neutral_map: BTreeMap<&str, String> = design_names.iter().zip(1_usize..).map(|(name, number)| (*name, format!("N{number}"))).collect();
    let expected_neutral = &neutral_map[zone_design_net.as_str()];
    let other_neutral = neutral_map.values().find(|id| *id != expected_neutral).expect("second distinct neutral net");
    assert_ne!(expected_neutral, &zone_design_net);

    let params = json!({"configuration":content,"neutral_net_names":true});
    let report = s.execute(crate::EXPORT_FABRICATION, &params).unwrap()["fabrication"].clone();
    let copper = report["files"][0]["contents"].as_str().unwrap();
    let neutral_read = super::super::tests::try_read_gerber(copper, "Copper,L1,Top", "Positive").unwrap();
    let neutral_pad_net = neutral_read
        .objects
        .iter()
        .find_map(|(_, object)| (object.pin.as_ref() == Some(&pad_pin)).then_some(object.net.as_deref()).flatten())
        .expect("target pad net in neutral export");
    assert_eq!(neutral_pad_net, expected_neutral);
    assert!(!copper.contains(&format!("%TO.N,{zone_design_net}*%")));

    let neutral_pours = active_conductor_pour_nets(copper).unwrap();
    assert_eq!(neutral_pours, vec![Some(expected_neutral.clone()); design_pours.len()]);

    // Verify the active-attribute readback rejects both a missing pour `.N` (even when an earlier
    // pad emitted and cleared the expected neutral net) and a different valid neutral ID.
    let lines: Vec<&str> = copper.lines().collect();
    let g36 = (1..lines.len()).find(|&i| lines[i] == "G36*" && lines[i - 1] == "%TA.AperFunction,Conductor*%").expect("conductor region");
    let net_line = if g36 >= 2 && lines[g36 - 2] == "G75*" { g36 - 3 } else { g36 - 2 };
    let expected_to = format!("%TO.N,{expected_neutral}*%");
    assert_eq!(lines[net_line], expected_to);
    let g37 = ((g36 + 1)..lines.len()).find(|&i| lines[i] == "G37*").expect("conductor region end");
    assert_eq!(lines[g37 + 1], "%TD.AperFunction*%");
    assert_eq!(lines[g37 + 2], "%TD.N*%");
    assert!(lines[..net_line].contains(&expected_to.as_str()), "preceding pad should set the same neutral net before clearing it");

    let missing_net = format!(
        "{}\n",
        lines.iter().enumerate().filter_map(|(i, line)| (i != net_line && i != g37 + 2).then_some(*line)).collect::<Vec<_>>().join("\n")
    );
    let missing_pours = active_conductor_pour_nets(&missing_net).unwrap();
    assert_eq!(missing_pours[0], None);
    assert_ne!(missing_pours, neutral_pours);

    for wrong_id in [other_neutral.as_str(), "N999"] {
        let wrong_to = format!("%TO.N,{wrong_id}*%");
        let wrong_net = format!(
            "{}\n",
            lines.iter().enumerate().map(|(i, line)| if i == net_line { wrong_to.as_str() } else { *line }).collect::<Vec<_>>().join("\n")
        );
        let wrong_pours = active_conductor_pour_nets(&wrong_net).unwrap();
        assert_eq!(wrong_pours[0].as_deref(), Some(wrong_id));
        assert_ne!(wrong_pours, neutral_pours);
    }

    assert_eq!(report["manifest"]["selected_outputs"], true);
    let mut job = s.prepare_fabrication_export(&params).unwrap();
    while !job.step(32) {}
    assert_eq!(job.take_result().unwrap().unwrap(), report);

    let revision = s.revision();
    let completed = completed_check(&s, &json!({"board":content["board"]}));
    let violations = completed.violation_count();
    assert!(violations > 0);
    let fixed_clock = || UNIX_EPOCH + Duration::from_secs(951_827_696);
    let captured = s.capture_fabrication_run_with_clock(RECIPE, revision, Some(&completed), fixed_clock).unwrap();
    let reference = captured.generate().unwrap();
    assert_eq!(reference.record.drc, DrcFreshness::Failed { checked_revision: revision, violation_count: violations, uses_rule_overrides: false });
    assert_eq!(reference.files.len(), 2, "the copper and the test netlist");
    assert!(reference.files[0].contents.contains("G36*"));
    assert!(reference.files[0].contents.contains("%TF.CreationDate,2000-02-29T12:34:56Z*%"));
    assert!(reference.files[0].contents.contains(&format!(
        "%TF.ProjectId,{},{},{}*%",
        s.project().unwrap().name,
        captured.project_guid(),
        captured.source_revision()
    )));

    // Unfilling suppresses the session's shared fill cache without changing authored revision,
    // yet the earlier capture still produces byte-identical copper pours and record while a
    // fresh copper capture is refused.
    assert_eq!(s.execute(UNFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "unfilled");
    assert_eq!(s.revision(), revision);
    assert_eq!(captured.generate().unwrap(), reference);
    let unfilled = s.capture_fabrication_run_with_clock(RECIPE, revision, Some(&completed), fixed_clock).unwrap();
    assert!(unfilled.generate().unwrap_err().contains("Copper pours are removed"));

    // Repouring restores live fills without leaking into the earlier unfilled capture, and
    // invalidates the pre-unfill DRC authority even at the same authored revision.
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    assert_eq!(s.revision(), revision);
    assert!(unfilled.generate().unwrap_err().contains("Copper pours are removed"));
    assert_eq!(captured.generate().unwrap(), reference);
    let repoured = s.capture_fabrication_run_with_clock(RECIPE, revision, Some(&completed), fixed_clock).unwrap().generate().unwrap();
    assert_eq!(repoured.record.drc, DrcFreshness::Stale { checked_revision: revision, violation_count: violations, uses_rule_overrides: false });

    // A live board edit + repour replaces the shared fill cache's board pointer and slot, yet
    // the pre-edit capture still generates byte-identical pours, headers and record.
    let stroke = [point(1, 1), point(2, 1)];
    s.apply(ADD_DRAWING, &json!({"layer":silk,"closed":false,"stroke_nm":100_000,"points":stroke,"expected_revision":revision})).unwrap();
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    assert_eq!(captured.generate().unwrap(), reference);
    let post_edit = s.capture_fabrication_run_with_clock(RECIPE, s.revision(), Some(&completed), fixed_clock).unwrap().generate().unwrap();
    assert_eq!(post_edit.record.drc, DrcFreshness::Stale { checked_revision: revision, violation_count: violations, uses_rule_overrides: false });
    assert_ne!(post_edit.record.source_revision, reference.record.source_revision);

    // A fresh non-copper capture after unfill succeeds and records the pre-unfill check as stale.
    assert_eq!(s.execute(UNFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "unfilled");
    assert_eq!(captured.generate().unwrap(), reference);
    content["gerber_layers"] = json!([outline_layer]);
    content["test_netlist"] = json!(false);
    set_recipe(&mut s, &content);
    let outline_only = s.capture_fabrication_run_with_clock(RECIPE, s.revision(), Some(&completed), fixed_clock).unwrap().generate().unwrap();
    assert_eq!(outline_only.files.len(), 1);
    assert_eq!(outline_only.record.drc, DrcFreshness::Stale { checked_revision: revision, violation_count: violations, uses_rule_overrides: false });
}

/// A captured recipe with `assembly_layers` appends Gerber X3 component layers in the recipe
/// frame, stamps capture provenance onto each Gerber file, verifies the package once through
/// Manufacturing's reader to match Output Setup, and refuses invalid assembly packages without
/// changing session state.
#[test]
fn captured_fabrication_run_matches_output_setup_for_assembly_layers() {
    let (mut s, mut content) = fixture();
    content["assembly_layers"] = json!(true);
    set_recipe(&mut s, &content);
    let fixed_clock = || UNIX_EPOCH + Duration::from_secs(951_827_696);
    let captured = s.capture_fabrication_run_with_clock(RECIPE, s.revision(), None, fixed_clock).unwrap();
    let before = super::super::archive_builds();
    let generated = captured.generate().unwrap();
    assert_eq!(super::super::archive_builds() - before, 1, "assembly_layers run reviews the package once");
    assert_eq!(generated.record.origin.source, Source::Recipe { recipe: RECIPE });
    assert_eq!(generated.files.last().unwrap().name, "proto-Assembly_Top.gbr");
    let capture_header = format!(
        "%TF.CreationDate,{}*%\n%TF.ProjectId,{},{},{}*%\n",
        captured.captured_at_utc(),
        s.project().unwrap().name,
        captured.project_guid(),
        captured.source_revision()
    );
    let setup_report = s.execute(super::super::EXPORT_FABRICATION, &json!({"board":content["board"],"configuration":content})).unwrap();
    let setup_files = setup_report["fabrication"]["files"].as_array().unwrap();
    assert_eq!(generated.files.len(), setup_files.len());
    for (recipe_file, setup_file) in generated.files.iter().zip(setup_files) {
        assert_eq!(recipe_file.name, setup_file["name"].as_str().unwrap());
        if recipe_file.name.ends_with(".gbr") {
            assert!(recipe_file.contents.contains(capture_header.as_str()));
            assert_eq!(recipe_file.contents.replace(capture_header.as_str(), ""), setup_file["contents"].as_str().unwrap());
        } else {
            assert_eq!(recipe_file.contents, setup_file["contents"].as_str().unwrap());
        }
    }
    assert_eq!(generated.record.manifest.generator_version, setup_report["fabrication"]["manifest"]["generator_version"].as_str().unwrap());
    assert_eq!(generated.record.manifest.selected_outputs, setup_report["fabrication"]["manifest"]["selected_outputs"].as_bool().unwrap());
    let setup_manifest_names: Vec<_> =
        setup_report["fabrication"]["manifest"]["files"].as_array().unwrap().iter().map(|file| file["name"].as_str().unwrap()).collect();
    assert_eq!(generated.record.manifest.files.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), setup_manifest_names);

    // Disabling assembly layers later neither alters the earlier capture nor runs archive review.
    content["assembly_layers"] = json!(false);
    set_recipe(&mut s, &content);
    let without_assembly = s.capture_fabrication_run_with_clock(RECIPE, s.revision(), None, fixed_clock).unwrap();
    let before_plain = super::super::archive_builds();
    let plain = without_assembly.generate().unwrap();
    assert_eq!(super::super::archive_builds() - before_plain, 0);
    assert!(plain.files.iter().all(|file| !file.name.contains("Assembly")));
    assert_eq!(captured.generate().unwrap(), generated);

    // A placed component without a resolved footprint definition is refused when assembly layers
    // are selected, while the same captured recipe without assembly layers still generates.
    let mut legacy = Session::default();
    legacy.apply("project.new", &json!({"create_board":true})).unwrap();
    legacy.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":legacy.revision()})).unwrap();
    outline(&mut legacy);
    legacy.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":legacy.revision()})).unwrap();
    let symbol = legacy.project().unwrap().symbols.last().unwrap().id();
    let reference = legacy.project().unwrap().components().next().unwrap().reference().to_owned();
    legacy
        .apply(
            crate::PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"x_nm":5_000_000,"y_nm":5_000_000,"definition":crate::board::FOOTPRINT_DEFINITION,
                "pin_1_pad":1,"expected_revision":legacy.revision()}),
        )
        .unwrap();
    let board = view(&legacy);
    let outline_id = board.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let mut legacy_recipe = json!({"board":board.target.board,"name":"Assembly","units":"mm","file_stem":"kit",
        "gerber_layers":[outline_id],"drill":false,"assembly_layers":true});
    set_recipe(&mut legacy, &legacy_recipe);
    let (revision, snapshot) = (legacy.revision(), legacy.snapshot().unwrap());
    let error = legacy.capture_fabrication_run(RECIPE, revision, None).unwrap().generate().unwrap_err();
    assert!(error.contains(&reference) && error.contains("footprint definition"), "{error}");
    assert_eq!(legacy.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &legacy.snapshot().unwrap()));
    legacy_recipe["assembly_layers"] = json!(false);
    set_recipe(&mut legacy, &legacy_recipe);
    let bare = legacy.capture_fabrication_run(RECIPE, legacy.revision(), None).unwrap().generate().unwrap();
    assert_eq!(bare.files.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["kit-Outline.gbr"]);
}
