use super::*;
use crate::{
    CommandError, INITIALIZE_BOARD_SETUP, Project, SET_ASSEMBLY_PROFILE, SET_OUTPUT_RECIPE, SET_RULES, Session, SessionScope,
    board::{materials::Source, view::BoardView, zones::PourKeepout},
    persistence::{
        CURRENT_BOARD_FORMAT, CURRENT_PROJECT_FORMAT, Documents, DocumentsEncoder, ENTRY_POINT, FABRICATION_PROFILE_BOARD_FORMAT,
        FABRICATION_PROFILE_PROJECT_FORMAT, MAX_DOCUMENT_BYTES, decode_documents, decode_packed, encode, encode_documents, encode_packed,
    },
    schematic::{Point, fields::Field},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use uuid::Uuid;

fn project_with_board() -> (Session, Uuid) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Pinning Fixture", "create_board": true})).unwrap();
    let board = session.project().unwrap().board_target().unwrap().board;
    (session, board)
}

fn board_view(session: &Session) -> BoardView<'_> {
    let project = session.project().unwrap();
    project.board_view(project.board_target().unwrap()).unwrap()
}

fn sample_profile_json(id: Uuid, revision: u32, name: &str, min_trace_width_nm: i64) -> Value {
    json!({
        "format": CURRENT_FORMAT,
        "id": id,
        "revision": revision,
        "name": name,
        "fabricator": "Synthetic Fab Co",
        "process": "4-layer standard",
        "version_date": "2026-12-01",
        "provenance": {
            "document": "Synthetic Capability Table",
            "revision": format!("rev-{revision}"),
            "locator": "https://example.invalid/fab/standard-4l"
        },
        "units": {
            "length": CANONICAL_LENGTH_UNIT,
            "ratio": CANONICAL_RATIO_UNIT
        },
        "constraints": {
            "copper": {
                "min_trace_width_nm": min_trace_width_nm,
                "min_copper_spacing_nm": min_trace_width_nm,
                "copper_to_edge_clearance_nm": 250_000
            },
            "holes": {
                "min_finished_plated_hole_nm": 200_000,
                "min_tool_drill_plated_nm": 250_000,
                "min_via_land_diameter_nm": 450_000,
                "min_annular_ring_nm": 100_000
            },
            "silkscreen": {
                "min_text_height_nm": 800_000,
                "min_stroke_width_nm": 150_000,
                "min_pad_or_mask_clearance_nm": 127_000
            }
        }
    })
}

fn set_profile(session: &mut Session, id: Uuid, content: Value) -> Result<u64, CommandError> {
    session.apply(SET_FABRICATION_PROFILE, &json!({"expected_revision": session.revision(), "profile": id, "content": content}))
}

fn pin_profile(session: &mut Session, board: Uuid, pin: Value) -> Result<u64, CommandError> {
    session.apply(PIN_FABRICATION_PROFILE, &json!({"board": board, "expected_revision": session.revision(), "pin": pin}))
}

/// Record the observable history and document before attempting a refused edit.
fn state(s: &Session) -> (Arc<Project>, u64, usize, usize) {
    (s.snapshot().unwrap(), s.revision(), s.undo.len(), s.redo.len())
}

fn assert_unchanged(s: &Session, before: &(Arc<Project>, u64, usize, usize)) {
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before.0));
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (before.1, before.2, before.3));
}

pub(crate) fn install_test_profile(session: &mut Session) -> Uuid {
    let id = Uuid::from_u128(0xfab);
    set_profile(session, id, sample_profile_json(id, 1, "Standard", 100_000)).unwrap();
    id
}

fn board_path(documents: &Documents) -> String {
    documents.keys().find(|path| path.ends_with("/board.json") || path.as_str() == "board.json").unwrap().clone()
}

fn edit_json(documents: &mut Documents, path: &str, update: impl FnOnce(&mut Value)) {
    let mut value: Value = serde_json::from_slice(&documents[path]).unwrap();
    update(&mut value);
    documents.insert(path.to_owned(), serde_json::to_vec_pretty(&value).unwrap());
}

/// Core acceptance test: pin a profile version to a board via shared commands, save (both split
/// documents and packed archive), reload, and confirm the board reports the exact same profile
/// ID, revision, canonical SHA-256 digest and embedded profile content.
#[test]
fn pin_save_reload_reports_same_profile_id_revision_and_digest() {
    let (mut session, board) = project_with_board();
    let profile_id = Uuid::from_u128(0x0001_0002_0003_0004_0005_0006_0007_0001);
    let content = sample_profile_json(profile_id, 2, "Standard 4L", 100_000);
    let decoded = FabricationProfile::decode(&serde_json::to_vec(&content).unwrap()).unwrap();
    let expected_digest = format!("{:x}", Sha256::digest(decoded.encode().unwrap()));
    assert_eq!(decoded.digest().unwrap(), expected_digest);

    // Before pinning, board reports no fabrication profile and saves stay on existing formats.
    let unpinned_docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let unpinned_entry: Value = serde_json::from_slice(&unpinned_docs[ENTRY_POINT]).unwrap();
    let unpinned_board: Value = serde_json::from_slice(&unpinned_docs[&board_path(&unpinned_docs)]).unwrap();
    assert_eq!(unpinned_entry["format"], CURRENT_PROJECT_FORMAT);
    assert!(unpinned_entry.get("fabrication_profiles").is_none());
    assert_eq!(unpinned_board["format"], CURRENT_BOARD_FORMAT);
    assert!(unpinned_board.get("fabrication_profile").is_none());
    assert_eq!(session.inspect()["project"]["boards"][0]["fabrication_profile"], Value::Null);

    // Pin profile into project catalog, then pin exact revision on board with digest check.
    set_profile(&mut session, profile_id, content).unwrap();
    let before_pin = session.snapshot().unwrap();
    pin_profile(&mut session, board, json!({"profile": profile_id, "revision": 2, "digest": expected_digest})).unwrap();

    let diff = crate::board::diff::compare_all(&before_pin, session.project().unwrap(), before_pin.board_target().unwrap()).unwrap();
    assert_eq!(diff.also_changed, [crate::board::diff::BoardData::FabricationProfile]);
    let expected_adoption = Adoption { profile: profile_id, revision: 2, digest: expected_digest.clone() };
    assert_eq!(board_view(&session).fabrication_profile(), Some(&expected_adoption));
    assert_eq!(board_view(&session).pinned_fabrication_profile(), Some(&decoded));
    assert_eq!(
        session.inspect()["project"]["boards"][0]["fabrication_profile"],
        json!({"profile": profile_id, "revision": 2, "digest": expected_digest})
    );

    // Save split documents and confirm formats /72 and /79, then reload.
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let entry: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
    let board_doc: Value = serde_json::from_slice(&saved[&board_path(&saved)]).unwrap();
    assert_eq!(entry["format"], FABRICATION_PROFILE_PROJECT_FORMAT);
    assert_eq!(board_doc["format"], FABRICATION_PROFILE_BOARD_FORMAT);
    assert_eq!(board_doc["fabrication_profile"], json!({"profile": profile_id, "revision": 2, "digest": expected_digest}));

    // Metered single-record DocumentsEncoder yields identical bytes.
    let mut encoder = DocumentsEncoder::new(session.snapshot().unwrap());
    let mut metered = None;
    let mut steps = 0;
    while metered.is_none() {
        metered = encoder.step(1).unwrap();
        steps += 1;
        assert!(steps < 10_000, "metered encoder failed to terminate");
    }
    assert_eq!(metered.unwrap(), saved);

    let reopened = decode_documents(&saved).unwrap();
    let mut reloaded = Session::default();
    reloaded.open_snapshot(reopened);
    assert_eq!(board_view(&reloaded).fabrication_profile(), Some(&expected_adoption));
    assert_eq!(board_view(&reloaded).pinned_fabrication_profile(), Some(&decoded));
    assert_eq!(
        reloaded.inspect()["project"]["boards"][0]["fabrication_profile"],
        json!({"profile": profile_id, "revision": 2, "digest": expected_digest})
    );

    // Packed archive round-trip preserves exact pin and content too.
    let packed = encode_packed(session.snapshot().unwrap()).unwrap();
    let unpacked = decode_packed(&packed).unwrap();
    let mut packed_session = Session::default();
    packed_session.open_snapshot(unpacked.project);
    assert_eq!(board_view(&packed_session).fabrication_profile(), Some(&expected_adoption));
    assert_eq!(board_view(&packed_session).pinned_fabrication_profile(), Some(&decoded));
}

/// Selecting, re-pinning and clearing a fabrication profile are each one command and one undo step;
/// Undo preserves issued revision watermarks so undone revisions cannot be reissued with new content.
#[test]
fn undo_redo_watermarks_and_strict_noops_preserve_invariants() {
    let (mut session, board) = project_with_board();
    let id = Uuid::from_u128(0x1001);
    let rev1 = sample_profile_json(id, 1, "Fab Rev 1", 125_000);
    let rev2 = sample_profile_json(id, 2, "Fab Rev 2", 100_000);

    // Unpinning an already unpinned board is a strict no-op.
    let snap0 = session.snapshot().unwrap();
    let r0 = session.revision();
    pin_profile(&mut session, board, Value::Null).unwrap();
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &snap0));
    assert_eq!(session.revision(), r0);

    // Set rev 1 -> identical repeat is a strict no-op.
    set_profile(&mut session, id, rev1.clone()).unwrap();
    let snap1 = session.snapshot().unwrap();
    let r1 = session.revision();
    set_profile(&mut session, id, rev1.clone()).unwrap();
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &snap1));
    assert_eq!(session.revision(), r1);

    // Pin rev 1 -> identical repeat is a strict no-op.
    pin_profile(&mut session, board, json!({"profile": id, "revision": 1})).unwrap();
    let snap2 = session.snapshot().unwrap();
    let r2 = session.revision();
    let digest1 = board_view(&session).fabrication_profile().unwrap().digest.clone();
    pin_profile(&mut session, board, json!({"profile": id, "revision": 1, "digest": digest1})).unwrap();
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &snap2));
    assert_eq!(session.revision(), r2);

    // Undo unpins in one step; Redo restores exact pin in one step.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(board_view(&session).fabrication_profile(), None);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(board_view(&session).fabrication_profile().unwrap().revision, 1);

    // Set rev 2, then undo setting rev 2 -> watermark blocks reissuing rev 2, even after Save/Open.
    set_profile(&mut session, id, rev2).unwrap();
    assert_eq!(session.project().unwrap().fabrication_profiles().revisions.len(), 2);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().fabrication_profiles().heads[0].revision, 1);
    assert_eq!(session.project().unwrap().fabrication_profiles().revision_watermarks, [RevisionWatermark { profile: id, revision: 2 }]);

    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    let conflict = set_profile(&mut reopened, id, sample_profile_json(id, 2, "Reissued Rev 2", 90_000)).unwrap_err();
    assert!(matches!(conflict, CommandError::InvalidParams(ref msg) if msg.contains("revision conflict")), "{conflict:?}");

    // A higher revision succeeds and clears the obsolete watermark.
    set_profile(&mut reopened, id, sample_profile_json(id, 3, "Fab Rev 3", 90_000)).unwrap();
    assert!(reopened.project().unwrap().fabrication_profiles().revision_watermarks.is_empty());
    assert_eq!(reopened.project().unwrap().fabrication_profiles().heads[0].revision, 3);
    // Board stayed pinned to rev 1 (never silently floated to rev 3).
    assert_eq!(board_view(&reopened).fabrication_profile().unwrap().revision, 1);
}

/// Retiring a profile leaves an active board pin valid offline, refuses newly pinning the retired
/// profile, releases retired payloads once unpinned, and preserves Undo snapshots.
#[test]
fn retirement_preserves_active_board_pin_and_cleans_up_when_unpinned() {
    let (mut session, board) = project_with_board();
    let id = Uuid::from_u128(0x2001);
    let id2 = Uuid::from_u128(0x2002);
    set_profile(&mut session, id, sample_profile_json(id, 1, "Retirable", 125_000)).unwrap();
    set_profile(&mut session, id2, sample_profile_json(id2, 1, "Alternate", 150_000)).unwrap();
    pin_profile(&mut session, board, json!({"profile": id, "revision": 1})).unwrap();

    // Retire id while pinned to board.
    set_profile(&mut session, id, Value::Null).unwrap();
    assert!(session.project().unwrap().fabrication_profiles().head(id).unwrap().removed);
    assert_eq!(board_view(&session).fabrication_profile().unwrap().profile, id);
    assert!(board_view(&session).pinned_fabrication_profile().is_some());

    // Repeating retirement is a strict no-op; re-pinning the already-active retired pin is also a no-op.
    let snap = session.snapshot().unwrap();
    let rev = session.revision();
    set_profile(&mut session, id, Value::Null).unwrap();
    pin_profile(&mut session, board, json!({"profile": id, "revision": 1})).unwrap();
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &snap));
    assert_eq!(session.revision(), rev);

    // Save and reload while retired profile is still pinned on board.
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.fabrication_profile.as_ref().unwrap().profile, id);

    // Unpin board -> retired revision payload is cleaned up, board drops back to format /59.
    pin_profile(&mut session, board, Value::Null).unwrap();
    assert!(session.project().unwrap().fabrication_profiles().get(id, 1).is_none());
    let docs_after_unpin = encode_documents(session.snapshot().unwrap()).unwrap();
    let board_after: Value = serde_json::from_slice(&docs_after_unpin[&board_path(&docs_after_unpin)]).unwrap();
    assert_eq!(board_after["format"], CURRENT_BOARD_FORMAT);
    assert!(board_after.get("fabrication_profile").is_none());

    // Newly pinning the retired profile (or switching to id2 and trying to re-pin a retired profile) is refused.
    let err = pin_profile(&mut session, board, json!({"profile": id, "revision": 1})).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(_)), "{err:?}");

    // Undo restores the retired pinned payload cleanly from history.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(board_view(&session).fabrication_profile().unwrap().profile, id);
    assert!(board_view(&session).pinned_fabrication_profile().is_some());

    // Retire an unpinned profile: cannot be newly pinned even if a different revision existed.
    set_profile(&mut session, id2, Value::Null).unwrap();
    assert!(session.project().unwrap().fabrication_profiles().get(id2, 1).is_none());
    let err = pin_profile(&mut session, board, json!({"profile": id2, "revision": 1})).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(_)), "{err:?}");
}

/// Pinning never mutates authored rules, stackup setup, assembly profiles, output recipes or pour
/// keepouts, and coexists with all /68 project and /64 board features (including offered stackups).
#[test]
fn pinning_does_not_mutate_board_data_and_coexists_with_existing_features() {
    let (mut session, board) = project_with_board();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"board": board, "copper_layers": 2, "expected_revision": session.revision()})).unwrap();
    let rules = crate::board::rules::Values {
        clearance_nm: 150_000,
        min_track_width_nm: 150_000,
        min_via_diameter_nm: 600_000,
        min_via_drill_nm: 300_000,
        ..crate::board::rules::Values::default()
    };
    session.apply(SET_RULES, &json!({"board": board, "expected_revision": session.revision(), "rules": rules})).unwrap();
    let copper_id = session.project().unwrap().board_setup().unwrap().copper_stack().next().unwrap().layer;
    let mut with_keepout = Project::clone(session.project().unwrap());
    Arc::make_mut(&mut with_keepout.board).pour_keepouts.push(PourKeepout {
        name: "Antenna Keepout".into(),
        layers: vec![copper_id],
        points: vec![
            Point { x_nm: 0, y_nm: 0 },
            Point { x_nm: 5_000_000, y_nm: 0 },
            Point { x_nm: 5_000_000, y_nm: 5_000_000 },
            Point { x_nm: 0, y_nm: 5_000_000 },
        ],
        holes: Vec::new(),
    });
    session.open_snapshot(Arc::new(with_keepout));
    let asm_id = Uuid::from_u128(0x3001);
    session
        .apply(
            SET_ASSEMBLY_PROFILE,
            &json!({
                "expected_revision": session.revision(),
                "profile": asm_id,
                "content": {"revision": 1, "name": "Asm", "provenance": {"kind": "authored"}}
            }),
        )
        .unwrap();
    let recipe_id = Uuid::from_u128(0x3002);
    session
        .apply(
            SET_OUTPUT_RECIPE,
            &json!({
                "expected_revision": session.revision(),
                "recipe": recipe_id,
                "content": {"name": "Fab", "board": board, "units": "mm", "file_stem": "fab", "gerber_layers": [copper_id], "drill": true}
            }),
        )
        .unwrap();

    // Build a fabrication profile with an embedded offered stackup.
    let setup = session.project().unwrap().board_setup().unwrap().clone();
    let mut profile = FabricationProfile::new(
        "2-Layer With Stackup".into(),
        "2026-12-01".into(),
        Source { document: "Stackup Spec".into(), revision: Some("1.0".into()), locator: None },
        ProfileConstraints { copper: Some(CopperConstraints { min_trace_width_nm: Some(100_000), ..Default::default() }), ..Default::default() },
        vec![OfferedStackup {
            id: Uuid::from_u128(0x3003),
            name: "Standard 1.6mm".into(),
            min_finished_thickness_nm: None,
            max_finished_thickness_nm: None,
            setup,
        }],
    )
    .unwrap();
    profile.fabricator = Some("Synthetic Fab".into());
    let profile_val = serde_json::to_value(&profile).unwrap();

    let silk = board_view(&session).layers().into_iter().find(|l| l.purpose == crate::board::setup::LayerPurpose::Silkscreen).unwrap().id;
    session
        .apply(
            crate::ADD_DRAWING,
            &json!({"board":board,"layer":silk,"points":[{"x_nm":0,"y_nm":0}],"closed":false,"stroke_nm":150_000,
        "text":{"content":"10Ω","height_nm":1_000_000,"width_nm":1_000_000,"rotation_mdeg":0,"horizontal":"start","vertical":"top","mirrored":false},
        "expected_revision":session.revision()}),
        )
        .unwrap();
    let unpinned = encode_documents(session.snapshot().unwrap()).unwrap();
    let unpinned_board: Value = serde_json::from_slice(&unpinned[&board_path(&unpinned)]).unwrap();
    assert_eq!(unpinned_board["format"], "pcbcraft-board/65");
    let rules_before = session.project().unwrap().board.rules.clone();
    let setup_before = session.project().unwrap().board.setup.clone();
    let keepouts_before = session.project().unwrap().board.pour_keepouts.clone();
    let recipes_before = session.project().unwrap().output_recipes().to_vec();

    set_profile(&mut session, profile.id, profile_val).unwrap();
    pin_profile(&mut session, board, json!({"profile": profile.id, "revision": 1})).unwrap();

    assert_eq!(session.project().unwrap().board.rules, rules_before);
    assert_eq!(session.project().unwrap().board.setup, setup_before);
    assert_eq!(session.project().unwrap().board.pour_keepouts, keepouts_before);
    assert_eq!(session.project().unwrap().output_recipes(), recipes_before.as_slice());

    // Round-trip save/reload with /72 + /79 carrying keepouts, rules, setup, assembly profile and recipes.
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.fabrication_profile, session.project().unwrap().board.fabrication_profile);
    assert_eq!(reopened.board.drawings, session.project().unwrap().board.drawings);
    let mut bad = saved.clone();
    edit_json(&mut bad, ENTRY_POINT, |v| {
        let layer = &mut v["fabrication_profiles"]["revisions"][0]["offered_stackups"][0]["setup"]["layers"][0];
        *layer = json!([layer["id"], layer["name"], layer["purpose"], layer["side"]]);
    });
    assert!(decode_documents(&bad).unwrap_err().contains("positional array"));
    assert_eq!(reopened.board.rules, rules_before);
    assert_eq!(reopened.board.pour_keepouts, keepouts_before);
    assert_eq!(reopened.fabrication_profiles, session.project().unwrap().fabrication_profiles);
}

/// Every malformed, tampered or mismatched persistence format is refused cleanly.
#[test]
fn persistence_refuses_tampered_digests_wrong_versions_and_legacy_single_file() {
    let (mut session, board) = project_with_board();
    let id = Uuid::from_u128(0x4001);
    set_profile(&mut session, id, sample_profile_json(id, 1, "Strict Codec", 100_000)).unwrap();
    pin_profile(&mut session, board, json!({"profile": id, "revision": 1})).unwrap();

    // Legacy single-file encoder refuses projects with fabrication profiles.
    assert!(encode(session.snapshot().unwrap()).is_err());

    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let bpath = board_path(&saved);

    // 1. project/68 with fabrication_profiles is refused.
    let mut bad = saved.clone();
    edit_json(&mut bad, ENTRY_POINT, |v| v["format"] = json!(CURRENT_PROJECT_FORMAT));
    assert!(decode_documents(&bad).unwrap_err().contains("fabrication_profiles"));

    // 2. project/79 without fabrication_profiles or with empty catalog is refused.
    let mut bad = saved.clone();
    edit_json(&mut bad, ENTRY_POINT, |v| {
        v.as_object_mut().unwrap().remove("fabrication_profiles");
    });
    assert!(decode_documents(&bad).unwrap_err().contains("fabrication_profiles"));

    let mut bad = saved.clone();
    edit_json(&mut bad, ENTRY_POINT, |v| v["fabrication_profiles"] = json!({"heads": [], "revisions": []}));
    assert!(decode_documents(&bad).unwrap_err().contains("nonempty"));

    // 3. Explicit empty revision_watermarks or positional catalog is refused.
    let mut bad = saved.clone();
    edit_json(&mut bad, ENTRY_POINT, |v| v["fabrication_profiles"]["revision_watermarks"] = json!([]));
    assert!(decode_documents(&bad).unwrap_err().contains("revision_watermarks"));

    let mut bad = saved.clone();
    edit_json(&mut bad, ENTRY_POINT, |v| v["fabrication_profiles"] = json!([[], [], []]));
    assert!(decode_documents(&bad).is_err());

    // 4. board/59 or /64 with fabrication_profile is refused; board/94 without it or with null/array is refused.
    let mut bad = saved.clone();
    edit_json(&mut bad, &bpath, |v| v["format"] = json!(CURRENT_BOARD_FORMAT));
    assert!(decode_documents(&bad).unwrap_err().contains("board format 94"));

    let mut bad = saved.clone();
    edit_json(&mut bad, &bpath, |v| {
        v.as_object_mut().unwrap().remove("fabrication_profile");
    });
    assert!(decode_documents(&bad).unwrap_err().contains("board format 94"));

    let mut bad = saved.clone();
    edit_json(&mut bad, &bpath, |v| v["fabrication_profile"] = Value::Null);
    assert!(decode_documents(&bad).is_err());

    let mut bad = saved.clone();
    edit_json(&mut bad, &bpath, |v| v["fabrication_profile"] = json!([id, 1, "a".repeat(64)]));
    assert!(decode_documents(&bad).is_err());

    // 5. Tampered digest in board.json is refused.
    let mut bad = saved.clone();
    edit_json(&mut bad, &bpath, |v| v["fabrication_profile"]["digest"] = json!("0".repeat(64)));
    assert!(decode_documents(&bad).unwrap_err().contains("digest"));

    // 6. Tampered profile payload in project.json invalidates the board's digest and is refused.
    let mut bad = saved.clone();
    edit_json(&mut bad, ENTRY_POINT, |v| {
        v["fabrication_profiles"]["revisions"][0]["constraints"]["copper"]["min_trace_width_nm"] = json!(200_000);
    });
    assert!(decode_documents(&bad).unwrap_err().contains("digest"));

    // 7. Missing pinned revision referenced by board.json is refused.
    let mut bad = saved.clone();
    edit_json(&mut bad, &bpath, |v| v["fabrication_profile"]["revision"] = json!(99));
    assert!(decode_documents(&bad).unwrap_err().contains("pinned profile revision"));
}

/// Command validation refuses conflicts, invalid fields, non-integer numbers, bad digests,
/// stale revisions, read-only sessions, missing boards, and catalog/document size limits.
#[test]
fn command_validation_limits_and_scope_refusals() {
    let (mut session, board) = project_with_board();
    let id = Uuid::from_u128(0x5001);
    let rev1 = sample_profile_json(id, 1, "Valid", 100_000);
    set_profile(&mut session, id, rev1.clone()).unwrap();

    let initial = state(&session);
    // Conflict at same (id, revision) with different content.
    let err = set_profile(&mut session, id, sample_profile_json(id, 1, "Different", 100_000)).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(ref m) if m.contains("content conflict")), "{err:?}");

    // Mismatched profile param vs content.id.
    let err = set_profile(&mut session, Uuid::from_u128(0x5002), rev1.clone()).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(ref m) if m.contains("must match")), "{err:?}");

    // A fractional dimension cannot be rounded to an integer.
    let mut float_content = sample_profile_json(Uuid::from_u128(0x5003), 1, "Float", 100_000);
    float_content["constraints"]["copper"]["min_trace_width_nm"] = serde_json::from_str("100000.5").unwrap();
    assert!(matches!(set_profile(&mut session, Uuid::from_u128(0x5003), float_content), Err(CommandError::InvalidParams(_))));

    // Local-path provenance locator is refused.
    let mut local_loc = sample_profile_json(Uuid::from_u128(0x5004), 1, "Local", 100_000);
    local_loc["provenance"]["locator"] = json!("/etc/passwd");
    assert!(matches!(set_profile(&mut session, Uuid::from_u128(0x5004), local_loc), Err(CommandError::InvalidParams(_))));

    // Wrong digest on pin is refused with no state change.
    let before = session.snapshot().unwrap();
    let err = pin_profile(&mut session, board, json!({"profile": id, "revision": 1, "digest": "f".repeat(64)})).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(ref m) if m.contains("digest")), "{err:?}");
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &before));

    // Malformed digest / nil UUID / zero revision refused.
    assert!(matches!(pin_profile(&mut session, board, json!({"profile": Uuid::nil(), "revision": 1})), Err(CommandError::InvalidParams(_))));
    assert!(matches!(pin_profile(&mut session, board, json!({"profile": id, "revision": 0})), Err(CommandError::InvalidParams(_))));
    assert!(matches!(
        pin_profile(&mut session, board, json!({"profile": id, "revision": 1, "digest": "not-hex"})),
        Err(CommandError::InvalidParams(_))
    ));

    // Stale expected_revision refused.
    let err =
        session.apply(PIN_FABRICATION_PROFILE, &json!({"board": board, "expected_revision": 0, "pin": {"profile": id, "revision": 1}})).unwrap_err();
    assert!(matches!(err, CommandError::StaleRevision { .. }), "{err:?}");

    assert_unchanged(&session, &initial);
    // Read-only session refuses both commands while allowing inspect.
    pin_profile(&mut session, board, json!({"profile": id, "revision": 1})).unwrap();
    let mut ro = Session::with_scope(SessionScope::ReadOnly);
    ro.open_snapshot(session.snapshot().unwrap());
    let initial = state(&ro);
    assert_eq!(ro.inspect()["project"]["boards"][0]["fabrication_profile"]["profile"], json!(id));
    assert!(matches!(set_profile(&mut ro, id, Value::Null), Err(CommandError::OutOfScope { .. })));
    assert!(matches!(pin_profile(&mut ro, board, Value::Null), Err(CommandError::OutOfScope { .. })));

    assert_unchanged(&ro, &initial);
    // Schematic-only project without a board refuses set_fabrication_profile as unavailable.
    let mut schematic_only = Session::default();
    schematic_only.apply("project.new", &json!({"name": "No Board", "create_board": false})).unwrap();
    let initial = state(&schematic_only);
    assert!(matches!(set_profile(&mut schematic_only, id, rev1), Err(CommandError::Unavailable(m)) if m.contains("no registered board")));
    assert_unchanged(&schematic_only, &initial);
}

#[test]
fn integral_command_numbers_are_canonical_but_malformed_values_are_atomic_refusals() {
    let (mut s, board) = project_with_board();
    let id = Uuid::from_u128(0x789);
    let original = sample_profile_json(id, 1, "Standard", 100_000);
    let mut decimal = original.clone();
    decimal["revision"] = serde_json::from_str("1e0").unwrap();
    decimal["constraints"]["copper"]["min_trace_width_nm"] = json!(100000.0);
    set_profile(&mut s, id, decimal).unwrap();
    let saved = state(&s);
    set_profile(&mut s, id, original.clone()).unwrap();
    assert_unchanged(&s, &saved);
    pin_profile(&mut s, board, json!({"profile":id,"revision":1.0})).unwrap();
    // A content conflict at an existing revision must not satisfy the refusal assertions.
    let id = Uuid::from_u128(0x78a);
    let fresh = sample_profile_json(id, 1, "Fresh profile", 100_000);
    let before = state(&s);
    for (key, bad) in [
        ("version_date", json!("2025-02-29")),
        ("version_date", json!("2026-12-01\n")),
        ("provenance", json!({"document":"Table","locator":"file:local"})),
        ("constraints", json!({"via_capabilities":{"microvia":{"supported":true}}})),
        ("revision", json!(1.1)),
        ("name", json!(" padded")),
        ("fabricator", json!("a\nb")),
        ("id", json!(id.simple().to_string())),
        ("constraints", json!({"copper":{"unknown":3}})),
        ("offered_stackups", json!([{"unknown":true}])),
    ] {
        let mut invalid = fresh.clone();
        invalid[key] = bad;
        assert!(matches!(set_profile(&mut s, id, invalid), Err(CommandError::InvalidParams(_))));
        assert_unchanged(&s, &before);
    }
    set_profile(&mut s, id, fresh).unwrap();
    let digest = s.project().unwrap().fabrication_profiles().get(id, 1).unwrap().digest().unwrap();
    let before = state(&s);
    let err = pin_profile(&mut s, board, json!({"profile": id, "revision": 1, "digest": format!("{digest}\n")})).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(ref m) if m.contains("digest")), "{err:?}");
    assert_unchanged(&s, &before);
}

#[test]
fn offered_stackup_material_provenance_locators_are_refused_atomically() {
    let (mut session, board) = project_with_board();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"board": board, "copper_layers": 2, "expected_revision": session.revision()})).unwrap();
    let base_setup = serde_json::to_value(session.project().unwrap().board_setup().unwrap()).unwrap();
    let id = Uuid::from_u128(0x78b);
    let stackup_id = Uuid::from_u128(0x78c);
    let material_id = Uuid::from_u128(0x78d);
    let make_profile = |material_locator: &str, report_locator: &str| {
        let mut setup = base_setup.clone();
        setup["materials"] = json!([{
            "id": material_id,
            "revision": 1,
            "name": "FR-4 Core",
            "source": {"document": "FR-4 Datasheet", "locator": material_locator},
            "tg": [{
                "temperature_milli_c": 170_000,
                "method": "dsc",
                "basis": "typical",
                "source": {"document": "Tg Report", "locator": report_locator}
            }]
        }]);
        let mut profile = sample_profile_json(id, 1, "Material Provenance", 100_000);
        profile["offered_stackups"] = json!([{"id": stackup_id, "name": "Std 2L", "setup": setup}]);
        profile
    };
    let before = state(&session);
    for (material_locator, report_locator) in [
        ("file:///etc/passwd", "https://example.invalid/tg"),
        ("/etc/passwd", "https://example.invalid/tg"),
        ("https://user:pass@example.invalid/fr4", "https://example.invalid/tg"),
        ("https://example.invalid/fr4", "file:///etc/passwd"),
        ("https://example.invalid/fr4", "/etc/passwd"),
        ("https://example.invalid/fr4", "https://user:pass@example.invalid/tg"),
    ] {
        let err = set_profile(&mut session, id, make_profile(material_locator, report_locator)).unwrap_err();
        assert!(matches!(err, CommandError::InvalidParams(_)), "{material_locator} / {report_locator}: {err:?}");
        assert_unchanged(&session, &before);
    }
    set_profile(&mut session, id, make_profile("https://example.invalid/fr4", "https://example.invalid/tg")).unwrap();
}

#[test]
fn command_via_capabilities_agree_with_published_shape_cases() {
    let cases: Vec<(bool, Value)> = serde_json::from_str(include_str!("../../../tests/fixtures/profile-via-capabilities.json")).unwrap();
    for (valid, vias) in cases {
        let (mut session, _) = project_with_board();
        let id = Uuid::from_u128(0x789);
        let mut profile = sample_profile_json(id, 1, "Via capability", 100_000);
        profile["constraints"]["via_capabilities"] = vias.clone();
        let before = state(&session);
        let result = set_profile(&mut session, id, profile);
        if valid {
            result.unwrap_or_else(|err| panic!("{vias}: {err:?}"));
        } else {
            assert!(matches!(result, Err(CommandError::InvalidParams(_))), "{vias}: {result:?}");
            assert_unchanged(&session, &before);
        }
    }
}

#[test]
fn undo_of_first_flat_file_catalog_edit_keeps_saveable_watermark() {
    let mut s = Session::default();
    s.open_snapshot(crate::persistence::decode(include_bytes!("../../../../app/tests/fixtures/two-resistors-format-1.pc")).unwrap());
    assert!(s.project().unwrap().layout_root().is_none());
    let id = install_test_profile(&mut s);
    s.apply("edit.undo", &Value::Null).unwrap();
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    s.open_snapshot(decode_documents(&docs).unwrap());
    assert_eq!(s.project().unwrap().fabrication_profiles().revision_watermarks, [RevisionWatermark { profile: id, revision: 1 }]);
    let before = state(&s);
    assert!(matches!(set_profile(&mut s, id, sample_profile_json(id, 1, "Reissued", 100_000)), Err(CommandError::InvalidParams(_))));
    assert_unchanged(&s, &before);
}

/// MAX_PROFILES (64) limit and exact 16 MiB project.json preflight are enforced before publishing.
#[test]
fn profile_count_and_project_document_size_limits_are_enforced_before_publishing() {
    let (mut session, _board) = project_with_board();
    for i in 1..=MAX_PROFILES {
        let id = Uuid::from_u128(0x6000 + i as u128);
        set_profile(&mut session, id, sample_profile_json(id, 1, &format!("Profile {i}"), 100_000)).unwrap();
    }
    assert_eq!(session.project().unwrap().fabrication_profiles().heads.len(), MAX_PROFILES);
    let first = Uuid::from_u128(0x6001);
    pin_profile(&mut session, _board, json!({"profile":first,"revision":1})).unwrap();
    let before = state(&session);
    let overflow = set_profile(&mut session, first, sample_profile_json(first, 2, "Updated", 100_000)).unwrap_err();
    assert!(matches!(overflow, CommandError::InvalidParams(m) if m.contains("64 revisions")));
    assert_unchanged(&session, &before);
    let overflow_id = Uuid::from_u128(0x6000 + (MAX_PROFILES + 1) as u128);
    let err = set_profile(&mut session, overflow_id, sample_profile_json(overflow_id, 1, "Overflow", 100_000)).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(ref m) if m.contains("at most 64")), "{err:?}");
    assert_unchanged(&session, &before);

    // Near-16-MiB project.json preflight: refuse a pin that would push project.json past MAX_DOCUMENT_BYTES.
    let (mut tight, _board) = project_with_board();
    for index in 0..140 {
        let position = json!({
            "definition": "resistor",
            "x_nm": (index % 16) * 10 * crate::schematic::GRID_NM,
            "y_nm": (index / 16) * 10 * crate::schematic::GRID_NM,
            "expected_revision": tight.revision()
        });
        tight.apply(crate::PLACE_SYMBOL, &position).unwrap();
    }
    let mut project = Project::clone(tight.project().unwrap());
    for part in Arc::make_mut(&mut project.components).values_mut() {
        for index in 1..=64 {
            part.metadata.fields.insert(Uuid::from_u128(index).to_string(), Field { name: format!("Padding {index}"), value: String::new() });
        }
    }
    let baseline = encode_documents(Arc::new(project.clone())).unwrap()[ENTRY_POINT].len();
    let mut remaining = MAX_DOCUMENT_BYTES - 1 - baseline;
    for part in Arc::make_mut(&mut project.components).values_mut() {
        for field in part.metadata.fields.values_mut() {
            let count = remaining.min(2048);
            field.value = "x".repeat(count);
            remaining -= count;
        }
    }
    assert_eq!(remaining, 0);
    let saved = encode_documents(Arc::new(project)).unwrap();
    assert_eq!(saved[ENTRY_POINT].len(), MAX_DOCUMENT_BYTES - 1);
    tight.open_snapshot(decode_documents(&saved).unwrap());
    let before_tight = tight.snapshot().unwrap();
    let rev_tight = tight.revision();
    let pid = Uuid::from_u128(0x7001);
    let err = set_profile(&mut tight, pid, sample_profile_json(pid, 1, "Too Tight", 100_000)).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(ref m) if m.contains("exceeds its size limit")), "{err:?}");
    assert!(Arc::ptr_eq(&tight.snapshot().unwrap(), &before_tight));
    assert_eq!(tight.revision(), rev_tight);
}
