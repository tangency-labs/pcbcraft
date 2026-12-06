use super::*;
use crate::{
    ADD_DRAWING, SET_BOARD_SETUP,
    board::{
        drc::tests::outline,
        origin::Source,
        output_recipe::SET_OUTPUT_RECIPE,
        setup::{LayerPurpose, Side},
        track::tests::{copper_layers, routed_fixture, view},
    },
    persistence::decode_documents,
};
use serde_json::{Value, json};
use std::time::Duration;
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
    for (file, artifact) in reference.files.iter().zip(&reference.record.manifest.files) {
        assert_eq!(file.name, artifact.name);
        assert_eq!(file.contents.len() as u64, artifact.size_bytes);
        assert_eq!(format!("{:x}", Sha256::digest(file.contents.as_bytes())), artifact.sha256);
    }
    assert_eq!(reference.record.manifest.generator_version, env!("CARGO_PKG_VERSION"));
    assert!(reference.record.manifest.selected_outputs);
    assert_eq!(reference.record.snapshot_id.len(), 64);
    assert_eq!(reference.record.snapshot_sha256.len(), 64);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    assert_eq!(session.revision(), revision);

    session
        .apply(
            ADD_DRAWING,
            &json!({"layer":content["gerber_layers"][0],"closed":true,"points":[
                {"x_nm":1000000,"y_nm":1000000},{"x_nm":2000000,"y_nm":1000000},
                {"x_nm":2000000,"y_nm":2000000},{"x_nm":1000000,"y_nm":2000000}],"expected_revision":revision}),
        )
        .unwrap();
    let edited = session.snapshot().unwrap();
    let edited_revision = session.revision();
    let rerun = session.capture_fabrication_run(RECIPE, edited_revision, Some(&completed)).unwrap().generate().unwrap();
    assert_eq!(rerun.files[0], reference.files[0]);
    assert_ne!(rerun.files[1].contents, reference.files[1].contents);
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

/// Reopen the same saved documents: the date can differ but the project identity
/// and content revision do not. A content edit keeps the GUID and changes the revision.
#[test]
fn captured_fabrication_run_identifies_content_across_openings() {
    let (mut authored, mut content) = fixture();
    set_recipe(&mut authored, &content);
    let saved = encode_documents(authored.snapshot().unwrap()).unwrap();
    let capture = |s: &Session, seconds| {
        s.capture_fabrication_run_with_clock(RECIPE, s.revision(), None, || UNIX_EPOCH + Duration::from_secs(seconds)).unwrap()
    };
    let first = capture(&authored, 1);
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    let second = capture(&reopened, 2);
    assert_ne!(first.captured_at_utc(), second.captured_at_utc());
    assert_eq!(first.project_guid(), second.project_guid());
    assert_eq!(first.source_revision(), second.source_revision());
    assert_eq!(second.source_revision().len(), 24);
    content["file_stem"] = json!("new-stem");
    set_recipe(&mut reopened, &content);
    let changed = capture(&reopened, 2);
    assert_eq!(second.project_guid(), changed.project_guid());
    assert_ne!(second.source_revision(), changed.source_revision());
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
        ("units", json!("in"), "millimeters"),
        ("assembly_profile", json!({"profile":Uuid::from_u128(13),"revision":1}), "Assembly profiles"),
        ("gerber_layers", json!([Uuid::from_u128(13)]), "Gerber layer"),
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

    // Selecting one of two same-side mask layers plots only artwork from the selected layer
    // and matches Output Setup byte-for-byte on generated files and manifest metadata.
    s.apply(
        ADD_DRAWING,
        &json!({"layer":masks[0],"closed":false,"stroke_nm":100_000,"points":[{"x_nm":1_000_000,"y_nm":1_000_000},{"x_nm":3_000_000,"y_nm":1_000_000}],"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        ADD_DRAWING,
        &json!({"layer":masks[1],"closed":false,"stroke_nm":100_000,"points":[{"x_nm":5_000_000,"y_nm":5_000_000},{"x_nm":7_000_000,"y_nm":5_000_000}],"expected_revision":s.revision()}),
    )
    .unwrap();
    let mut single_mask = content.clone();
    single_mask["gerber_layers"] = json!([masks[0]]);
    single_mask["drill"] = json!(false);
    set_recipe(&mut s, &single_mask);
    let single = s.capture_fabrication_run(RECIPE, s.revision(), None).unwrap().generate().unwrap();
    assert_eq!(single.files.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["proto-Mask_Top.gbr"]);
    assert!(single.files[0].contents.contains("X999900Y-1000200D02*"));
    assert!(!single.files[0].contents.contains("X4999900Y-5000200D02*"));
    let setup_report = s.execute(super::super::EXPORT_FABRICATION, &json!({"board":single_mask["board"],"configuration":single_mask})).unwrap();
    assert_eq!(json!(single.files), setup_report["fabrication"]["files"]);
    assert_eq!(json!(single.record.manifest), setup_report["fabrication"]["manifest"]);

    let mut drill = content;
    drill["gerber_layers"] = json!(masks);
    drill["drill"] = json!(true);
    set_recipe(&mut s, &drill);
    let both = s.capture_fabrication_run(RECIPE, s.revision(), None).unwrap().generate().unwrap();
    assert_eq!(both.files.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["proto-Mask_Top.gbr", "proto-PTH.drl"]);
    assert!(both.files[0].contents.contains("X999900Y-1000200D02*"));
    assert!(both.files[0].contents.contains("X4999900Y-5000200D02*"));
    drill["gerber_layers"] = json!([]);
    set_recipe(&mut s, &drill);
    let drill_only = s.capture_fabrication_run(RECIPE, s.revision(), None).unwrap().generate().unwrap();
    assert_eq!(drill_only.files, both.files[1..]);
}

/// Captured runs freeze derived copper-pour state at capture time so later live pour removal
/// neither breaks nor alters an earlier capture, while new captures reflect the removal and
/// mark a pre-removal DRC stale.
#[test]
fn captured_fabrication_run_freezes_zone_fill_state_across_live_unfill() {
    use crate::board::{
        fill::{REFILL_ZONES, UNFILL_ZONES},
        zones::{ADD_ZONE, Connection, Options},
    };
    let (mut s, mut content) = fixture();
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let pad_target = {
        let board = view(&s);
        let (footprint, number) = board
            .footprints()
            .flat_map(|footprint| footprint.pads.into_iter().map(move |pad| (footprint.id.clone(), pad)))
            .find(|(_, pad)| pad.net.as_deref().is_some_and(|net| !net.is_empty()))
            .map(|(footprint, pad)| (footprint, pad.number.as_str().to_owned()))
            .unwrap();
        board.net_class_target_for_copper(&format!("{footprint}:{number}")).unwrap().unwrap()
    };
    let zone_points = [(-5, -5), (25, -5), (25, 25), (-5, 25)].map(|(x, y)| json!({"x_nm":x * 1_000_000,"y_nm":y * 1_000_000}));
    let options = Options { connection: Connection::Solid, priority: 0, ..Options::default() };
    s.apply(ADD_ZONE, &json!({"target":pad_target,"layer":front,"points":zone_points,"options":options,"expected_revision":s.revision()})).unwrap();
    content["gerber_layers"] = json!([front, back]);
    set_recipe(&mut s, &content);
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");

    let rev = s.revision();
    let completed = completed_check(&s, &json!({"board":content["board"]}));
    let violations = completed.violation_count();
    assert!(violations > 0);
    let captured = s.capture_fabrication_run(RECIPE, rev, Some(&completed)).unwrap();
    let reference = captured.generate().unwrap();
    assert_eq!(reference.record.drc, DrcFreshness::Failed { checked_revision: rev, violation_count: violations, uses_rule_overrides: false });
    assert!(reference.files[0].contents.contains("G36*"));

    // Removing live pours leaves authored revision unchanged, invalidates DRC freshness,
    // blocks new copper captures, and leaves the already captured run intact.
    s.execute(UNFILL_ZONES, &json!({})).unwrap();
    assert_eq!(s.revision(), rev);
    assert_eq!(captured.generate().unwrap(), reference);
    let after_unfill = s.capture_fabrication_run(RECIPE, rev, Some(&completed)).unwrap();
    assert!(after_unfill.generate().unwrap_err().contains("Copper pours are removed"));

    // A non-copper recipe on the same unpoured board still succeeds and records DRC stale.
    let outline_id = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    content["gerber_layers"] = json!([outline_id]);
    set_recipe(&mut s, &content);
    let outline_only = s.capture_fabrication_run(RECIPE, s.revision(), Some(&completed)).unwrap().generate().unwrap();
    assert_eq!(outline_only.files.len(), 1);
    assert_eq!(outline_only.record.drc, DrcFreshness::Stale { checked_revision: rev, violation_count: violations, uses_rule_overrides: false });
}

/// A captured recipe with `assembly_layers` appends Gerber X3 component layers in the recipe
/// frame, verifies the package once through Manufacturing's reader to match Output Setup, and
/// refuses invalid assembly packages without changing session state.
#[test]
fn captured_fabrication_run_matches_output_setup_for_assembly_layers() {
    let (mut s, mut content) = fixture();
    content["assembly_layers"] = json!(true);
    set_recipe(&mut s, &content);
    let captured = s.capture_fabrication_run(RECIPE, s.revision(), None).unwrap();
    let before = super::super::archive_builds();
    let generated = captured.generate().unwrap();
    assert_eq!(super::super::archive_builds() - before, 1, "assembly_layers run reviews the package once");
    assert_eq!(generated.record.origin.source, Source::Recipe { recipe: RECIPE });
    assert_eq!(generated.files.last().unwrap().name, "proto-Assembly_Top.gbr");
    let setup_report = s.execute(super::super::EXPORT_FABRICATION, &json!({"board":content["board"],"configuration":content})).unwrap();
    assert_eq!(json!(generated.files), setup_report["fabrication"]["files"]);
    assert_eq!(json!(generated.record.manifest), setup_report["fabrication"]["manifest"]);

    // Disabling assembly layers later neither alters the earlier capture nor runs archive review.
    content["assembly_layers"] = json!(false);
    set_recipe(&mut s, &content);
    let without_assembly = s.capture_fabrication_run(RECIPE, s.revision(), None).unwrap();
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
