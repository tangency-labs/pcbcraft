use std::sync::Arc;

use super::*;
use crate::{
    CONNECT_PINS, DELETE_SYMBOL, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, PLACE_SYMBOL, PREVIEW_UPDATE, SET_FOOTPRINT_REFERENCE_TEXT,
    SET_SYMBOL_FIELDS,
    persistence::{decode_documents, encode_documents},
};

/// Exercise a command under the session's current revision.
fn run(session: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(session.revision());
    session.execute(command, &params).unwrap()
}

/// Create one physically placed resistor without editing storage documents.
fn fixture() -> (Session, String, String, String) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    run(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol = session.project().unwrap().symbols()[0].id();
    run(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R5","value":"R"}));
    let project = session.project().unwrap();
    let part = project.symbols()[0].component_id();
    let board = project.board_target().unwrap().board.to_string();
    run(
        &mut session,
        PLACE_FOOTPRINT,
        json!({"board":board,"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}),
    );
    let project = session.project().unwrap();
    let footprint = project.board_view(project.board_target().unwrap()).unwrap().footprint_ids().next().unwrap();
    (session, board, footprint, part)
}

/// A worker cannot publish partial bytes, reuse a result after Undo, or elevate a reader.
#[test]
fn prepared_reference_rename_rechecks_scope_and_snapshot() {
    let (mut session, board, footprint, _) = fixture();
    let snapshot = session.snapshot().unwrap();
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(snapshot.clone());
    let mut params = json!({"board":board,"footprint":footprint,"reference":"R50","expected_revision":reader.revision()});
    let mut job = reader.prepare_reference_rename(PREVIEW_REFERENCE_RENAME, &params).unwrap();
    assert!(!job.step(1));
    assert!(job.take_result().unwrap().is_none());
    while !job.step(8) {}
    assert!(reader.apply_reviewed_reference(job.take_result().unwrap().unwrap()).is_err());
    assert!(Arc::ptr_eq(&snapshot, &reader.snapshot().unwrap()));
    assert!(!reader.available("edit.undo"));
    params["expected_revision"] = json!(session.revision());
    let mut job = session.prepare_reference_rename(APPLY_REFERENCE_RENAME, &params).unwrap();
    while !job.step(8) {}
    session.apply(APPLY_REFERENCE_RENAME, &params).unwrap();
    session.apply("edit.undo", &json!({})).unwrap();
    let before = session.snapshot().unwrap();
    assert!(matches!(session.complete_reference_rename(job.take_result().unwrap().unwrap()), Err(CommandError::StaleRevision { .. })));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert!(session.available("edit.redo"));
}

/// A browser-sized poll must yield before encoding and never clone the whole component map.
#[test]
fn abandoning_reference_rename_between_component_copies_leaves_no_candidate() {
    let (mut session, board, footprint, _) = fixture();
    for i in 1..30 {
        run(&mut session, PLACE_SYMBOL, json!({"definition":"resistor", "x_nm":i*1_000_000,"y_nm":0}));
    }
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let params = json!({"board":board,"footprint":footprint,"reference":"R50","expected_revision":revision});
    let mut job = session.prepare_reference_rename(PREVIEW_REFERENCE_RENAME, &params).unwrap();
    assert!(!job.step(256)); // resolves the target; does not copy its neighbors
    assert_eq!(job.progress().completed, 0);
    for copied in 1..=15 {
        assert!(!job.step(256));
        assert_eq!(job.progress().completed, copied);
        assert!(job.take_result().unwrap().is_none());
    }
    drop(job);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
}

/// Inspect the actual encoder cursor and bytes before abandoning a dense browser preview.
#[test]
fn dense_reference_preview_yields_between_encoded_components() {
    use schematic::fields::Field;
    let (mut session, board, footprint, _) = fixture();
    for i in 1..30 {
        run(&mut session, PLACE_SYMBOL, json!({"definition":"resistor", "x_nm":i*1_000_000,"y_nm":0}));
    }
    let mut project = session.project().unwrap().clone();
    let value = "🦀".repeat(2048);
    for part in Arc::make_mut(&mut project.components).values_mut() {
        for index in 1..=64 {
            part.metadata.fields.insert(uuid::Uuid::from_u128(index).to_string(), Field { name: format!("F{index}"), value: value.clone() });
        }
    }
    session.open_snapshot(Arc::new(project));
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let params = json!({"board":board,"footprint":footprint,"reference":"R50","expected_revision":revision});
    let mut job = session.prepare_reference_rename(PREVIEW_REFERENCE_RENAME, &params).unwrap();
    // Seek past candidate copying and the native header to the real component-writing phase.
    for _ in 0..1024 {
        if job.component_encoding_progress().is_some() {
            break;
        }
        assert!(!job.step(256));
    }
    let (cursor, mut bytes) = job.component_encoding_progress().expect("reached components");
    assert_eq!(cursor, 0);
    for expected in snapshot.components.keys().take(15) {
        assert!(!job.step(256));
        let (id, next) = job.component_encoding_progress().unwrap();
        assert_eq!(id, *expected);
        let payload = 64 * value.len();
        assert!((payload..payload * 2).contains(&(next - bytes)));
        bytes = next;
        assert!(job.take_result().unwrap().is_none());
    }
    drop(job);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert!(!session.available("edit.undo"));
    assert!(!session.available("edit.redo"));
}

/// At the native entry boundary the escaped quote costs two bytes, not one. Both commands
/// must reject the next byte before publishing, while the last fitting proposal reopens.
#[test]
fn reference_rename_checks_exact_native_byte_boundary() {
    use crate::persistence::{ENTRY_POINT, MAX_DOCUMENT_BYTES};
    use schematic::fields::Field;
    let (mut session, board, footprint, _) = fixture();
    for i in 1..33 {
        run(&mut session, PLACE_SYMBOL, json!({"definition":"resistor", "x_nm":i*1_000_000,"y_nm":0}));
    }
    let mut project = session.project().unwrap().clone();
    for part in Arc::make_mut(&mut project.components).values_mut() {
        for index in 1..=64 {
            part.metadata.fields.insert(uuid::Uuid::from_u128(index).to_string(), Field { name: format!("F{index}"), value: String::new() });
        }
    }
    let overhead = encode_documents(Arc::new(project.clone())).unwrap()[ENTRY_POINT].len();
    let mut remaining = MAX_DOCUMENT_BYTES - 1 - overhead;
    for part in Arc::make_mut(&mut project.components).values_mut() {
        for field in part.metadata.fields.values_mut() {
            let wide = (remaining / 4).min(2048);
            let narrow = (remaining - 4 * wide).min(2048 - wide);
            field.value = "🦀".repeat(wide) + &"x".repeat(narrow);
            remaining -= field.value.len();
        }
    }
    assert_eq!(remaining, 0);
    let before = encode_documents(Arc::new(project)).unwrap();
    assert_eq!(before[ENTRY_POINT].len(), MAX_DOCUMENT_BYTES - 1);
    session.open_snapshot(decode_documents(&before).unwrap());
    drop(before);
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let mut params = json!({"board":board,"footprint":footprint,"expected_revision":revision,"reference":"R\"X"});
    for command in [PREVIEW_REFERENCE_RENAME, APPLY_REFERENCE_RENAME] {
        assert!(matches!(session.execute(command, &params), Err(CommandError::InvalidParams(message)) if message.contains("size limit")));
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);
        assert!(!session.available("edit.undo"));
    }
    params["reference"] = json!("R\"");
    session.execute(PREVIEW_REFERENCE_RENAME, &params).unwrap();
    session.apply(APPLY_REFERENCE_RENAME, &params).unwrap();
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(saved[ENTRY_POINT].len(), MAX_DOCUMENT_BYTES);
    assert!(decode_documents(&saved).unwrap().components.values().any(|part| part.reference() == "R\""));
}

/// One R5 → R50 proposal follows physical identity, not local ink. The saved baseline and cached
/// forward review are identical, the opened snapshot stays clean, and no undo entry is added.
#[test]
fn previews_one_board_reference_rename_without_mutation() {
    let (mut session, board, footprint, part) = fixture();
    run(&mut session, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));
    run(&mut session, SET_FOOTPRINT_REFERENCE_TEXT, json!({"board":board,"footprint":footprint,"appearance":{"text":"R99"}}));
    let bytes = encode_documents(session.snapshot().unwrap()).unwrap();
    session.open_snapshot(decode_documents(&bytes).unwrap());
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let forward = run(&mut session, PREVIEW_UPDATE, json!({"board":board}));

    let preview = run(&mut session, PREVIEW_REFERENCE_RENAME, json!({"board":board,"footprint":footprint,"reference":"R50"}));
    assert_eq!(
        preview,
        json!({"revision":revision,"back_annotation_preview":{"board":board,"changes":[{
            "kind":"reference","part_instance":part,"footprint":footprint,"before":"R5","after":"R50"
        }]}})
    );
    assert_eq!(
        run(&mut session, PREVIEW_REFERENCE_RENAME, json!({"board":board,"footprint":footprint,"reference":" R5 "}))["back_annotation_preview"]["changes"],
        json!([])
    );
    assert_eq!(session.board_update_report().unwrap(), forward["board_update_preview"]);
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    assert!(!session.available("edit.undo"));
}

/// A shared reference rename leaves arcs and teardrops intact, while the forward update guard
/// still refuses copper geometry it cannot evaluate.
#[test]
fn board_reference_rename_preserves_arcs_and_teardrops() {
    use crate::{
        ADD_DRAWING, ADD_TRACKS, ADD_VIA, Point,
        board::{
            arc::{self, ArcTrack, Direction},
            setup::LayerPurpose,
            teardrop::{self, Length, Parameters, Record},
            track::tests::{copper_layers, routed_fixture, view},
        },
    };
    use uuid::Uuid;

    for with_arc in [true, false] {
        let mut session = routed_fixture();
        let board = view(&session).target.board;
        let layer = copper_layers(&session)[0];
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let blocked = if with_arc {
            let arc = ArcTrack {
                id: Uuid::from_u128(0xa11c),
                layer,
                width_nm: 250_000,
                center: point(0, 0),
                start: point(5_000_000, 0),
                end: point(0, 5_000_000),
                direction: Direction::Clockwise,
            };
            run(&mut session, arc::SET_ARCS, json!({"board":board,"arcs":[arc]}));
            arc::UNSUPPORTED
        } else {
            let outline = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
            let corners =
                [point(-5_000_000, -5_000_000), point(25_000_000, -5_000_000), point(25_000_000, 45_000_000), point(-5_000_000, 45_000_000)];
            run(&mut session, ADD_DRAWING, json!({"board":board,"layer":outline,"points":corners,"closed":true}));
            let at = point(0, 20_000_000);
            let end = point(600_000, 20_000_000);
            run(&mut session, ADD_VIA, json!({"board":board,"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000}));
            run(&mut session, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[at,end]}));
            let record = Record {
                id: Uuid::from_u128(0x7ea1),
                via: view(&session).vias()[0].id,
                track: view(&session).tracks()[0].id,
                parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
            };
            run(&mut session, teardrop::EDIT_TEARDROPS, json!({"board":board,"edits":{"add":[record],"remove":[]}}));
            teardrop::UNSUPPORTED
        };
        let board_view = view(&session);
        assert_eq!(board_view.arc_tracks().len(), usize::from(with_arc));
        assert_eq!(board_view.teardrops().len(), usize::from(!with_arc));
        let footprint = board_view.footprint_ids().next().unwrap();
        let before = session.snapshot().unwrap();
        let component = board_view.placement(&footprint).unwrap().component;
        let part = &before.components[&component];
        let revision = session.revision();
        let params = json!({"board":board,"footprint":footprint,"reference":"R50","expected_revision":revision});
        assert_eq!(
            session.execute(PREVIEW_REFERENCE_RENAME, &params).unwrap(),
            json!({"revision":revision,"back_annotation_preview":{"board":board,"changes":[{
                "kind":"reference","part_instance":part.id(),"footprint":footprint,"before":part.reference(),"after":"R50"
            }]}})
        );
        assert_eq!(session.apply(PREVIEW_REFERENCE_RENAME, &params).unwrap(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));

        let before_preparations = crate::pin_functions::FULL_PREPARATIONS.get();
        let renamed_revision = session.apply(APPLY_REFERENCE_RENAME, &params).unwrap();
        assert_eq!(renamed_revision, revision + 1);
        assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), before_preparations);
        let after = session.snapshot().unwrap();
        assert_eq!(after.components[&component].reference(), "R50");
        assert!(Arc::ptr_eq(&before.board, &after.board));
        assert!(matches!(session.execute(PREVIEW_UPDATE, &json!({"board":board,"expected_revision":renamed_revision})),
            Err(CommandError::Unavailable(detail)) if detail == blocked));
        assert_eq!(session.revision(), renamed_revision);
    }
}

/// Require a current revision and exact board/placement IDs, and reject occupied or invalid refs.
#[test]
fn validates_board_rename_identity_reference_and_revision() {
    let (mut session, board, footprint, _) = fixture();
    run(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":10_000_000,"y_nm":0}));
    let second = session.project().unwrap().symbols()[1].id();
    run(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":second,"reference":"R6","value":"R"}));
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let valid = json!({"board":board,"footprint":footprint,"reference":"R50","expected_revision":revision});
    let last_good = "R".repeat(schematic::MAX_REFERENCE);
    let first_bad = "R".repeat(schematic::MAX_REFERENCE + 1);
    let mut longest = valid.clone();
    longest["reference"] = json!(last_good);
    assert_eq!(session.execute(PREVIEW_REFERENCE_RENAME, &longest).unwrap()["back_annotation_preview"]["changes"][0]["after"], longest["reference"]);
    for (field, input, reason) in [
        ("board", json!("11111111-1111-4111-8111-111111111111"), "unknown board ID"),
        ("footprint", json!("footprint-999"), "unknown placed footprint"),
        ("footprint", json!("footprint-01"), "footprint"),
        ("reference", json!("R6"), "already R6"),
        ("reference", json!(""), "1 to 32"),
        ("reference", json!("   "), "1 to 32"),
        ("reference", json!("R\x071"), "1 to 32"),
        ("reference", json!("R 6"), "can't contain spaces"),
        ("reference", json!(first_bad), "32"),
    ] {
        let mut params = valid.clone();
        params[field] = input;
        let error = session.execute(PREVIEW_REFERENCE_RENAME, &params).unwrap_err();
        assert!(error.to_string().contains(reason), "{field}: {error}");
    }
    let mut missing_board = valid.clone();
    missing_board.as_object_mut().unwrap().remove("board");
    assert!(matches!(session.execute(PREVIEW_REFERENCE_RENAME, &missing_board), Err(CommandError::InvalidParams(_))));
    let mut stale = valid;
    stale["expected_revision"] = json!(revision - 1);
    assert!(matches!(session.execute(PREVIEW_REFERENCE_RENAME, &stale), Err(CommandError::StaleRevision { current }) if current == revision));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
}

/// Both rename commands diagnose a missing physical board, not a missing project, and leave the opening intact.
#[test]
fn reference_rename_commands_require_a_physical_board() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let params = json!({"board":"11111111-1111-4111-8111-111111111111","footprint":"footprint-1","reference":"R50","expected_revision":revision});
    for command in [PREVIEW_REFERENCE_RENAME, APPLY_REFERENCE_RENAME] {
        let error = session.execute(command, &params).unwrap_err();
        assert!(matches!(error, CommandError::Unavailable(detail) if detail.contains("no physical board exists")));
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);
    }
}

/// A larger design still returns one row, while checking for collisions with schematic-only parts.
#[test]
fn preview_keeps_one_row_with_many_schematic_parts() {
    let (mut session, board, footprint, _) = fixture();
    for index in 1..256 {
        session
            .apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":index*2_000_000,"y_nm":0,"expected_revision":session.revision()}))
            .unwrap();
    }
    let project = session.project().unwrap();
    assert_eq!(project.components().count(), 256);
    let last = project.components().last().unwrap().reference().to_owned();
    let revision = session.revision();
    let mut params = json!({"board":board,"footprint":footprint,"reference":last,"expected_revision":revision});
    assert!(matches!(session.execute(PREVIEW_REFERENCE_RENAME, &params), Err(CommandError::InvalidParams(_))));
    params["reference"] = json!("R5000");
    let report = session.execute(PREVIEW_REFERENCE_RENAME, &params).unwrap();
    assert_eq!(report["back_annotation_preview"]["changes"].as_array().unwrap().len(), 1);
    assert_eq!(session.revision(), revision);
}

/// The accepted baseline retains excluded and deleted footprints for forward review. Neither may propose a rename
/// of the live schematic, even if another part instance now owns the historical reference.
#[test]
fn refuses_retained_footprints_pending_exclusion_or_removal() {
    let (mut session, board, footprint, _) = fixture();
    run(&mut session, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));
    let symbol = session.project().unwrap().symbols()[0].id();
    run(
        &mut session,
        SET_SYMBOL_FIELDS,
        json!({"symbol":symbol,"reference":"R5","value":"R","metadata":{"fields":{},"attributes":{
            "exclude_from_board":true,"exclude_from_bom":false,"do_not_populate":false,"exclude_from_simulation":false,"exclude_from_position_files":false
        }}}),
    );
    let params = |session: &Session| json!({"board":board,"footprint":footprint,"reference":"R50","expected_revision":session.revision()});
    for command in [PREVIEW_REFERENCE_RENAME, APPLY_REFERENCE_RENAME] {
        let excluded = session.execute(command, &params(&session)).unwrap_err();
        assert!(matches!(excluded, CommandError::Unavailable(detail) if detail.contains("excluded from the board")));
    }
    run(&mut session, DELETE_SYMBOL, json!({"symbol":symbol}));
    run(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":10_000_000,"y_nm":0}));
    let decoy = session.project().unwrap().symbols()[0].id();
    run(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":decoy,"reference":"R5","value":"R"}));
    let after = session.snapshot().unwrap();
    for command in [PREVIEW_REFERENCE_RENAME, APPLY_REFERENCE_RENAME] {
        let removed = session.execute(command, &params(&session)).unwrap_err();
        assert!(matches!(removed, CommandError::NotFound(detail) if detail.contains("part instance is missing")));
    }
    assert!(Arc::ptr_eq(&after, &session.snapshot().unwrap()));
}

/// Accept a reviewed rename by placement identity, keep the physical board and accepted net
/// unchanged, and prove that the next forward preview is empty before and after save/reopen.
#[test]
fn applied_reference_rename_round_trips_with_empty_forward_preview() {
    let (mut session, board, footprint, part) = fixture();
    let first = session.project().unwrap().symbols()[0].id();
    run(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":10_000_000,"y_nm":0}));
    let second = session.project().unwrap().symbols()[1].id();
    run(&mut session, CONNECT_PINS, json!({"from":{"symbol":first,"terminal":"1"},"to":{"symbol":second,"terminal":"1"}}));
    run(
        &mut session,
        PLACE_FOOTPRINT,
        json!({"board":board,"symbol":second,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":10_000_000,"y_nm":0}),
    );
    run(&mut session, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));
    run(&mut session, SET_FOOTPRINT_REFERENCE_TEXT, json!({"board":board,"footprint":footprint,"appearance":{"text":"R99"}}));
    let original = encode_documents(session.snapshot().unwrap()).unwrap();
    session.open_snapshot(decode_documents(&original).unwrap());
    let opening = session.snapshot().unwrap();
    let baseline = opening.board.baseline.as_ref().unwrap();
    assert_eq!(baseline.nets.len(), 1, "exercise generated net display as well as part correspondence");
    run(&mut session, PREVIEW_UPDATE, json!({"board":board}));
    assert!(session.cached_board_update().unwrap().changes.is_noop());
    let mut proposal = json!({"board":board,"footprint":footprint,"reference":" R50 "});
    let reviewed = run(&mut session, PREVIEW_REFERENCE_RENAME, proposal.clone());
    assert_eq!(reviewed["back_annotation_preview"]["changes"][0]["part_instance"], part);
    assert_eq!(reviewed["back_annotation_preview"]["changes"][0]["after"], "R50");
    proposal["expected_revision"] = reviewed["revision"].clone();
    let revision = session.revision();
    assert_eq!(session.apply(APPLY_REFERENCE_RENAME, &proposal).unwrap(), revision + 1);
    assert!(session.cached_board_update().is_none());
    let renamed = session.snapshot().unwrap();
    assert_eq!(renamed.reference(&renamed.symbols()[0]), "R50");
    let physical = renamed.board_view(renamed.board_target().unwrap()).unwrap().footprint(&footprint).unwrap();
    assert_eq!(physical.reference, "R50");
    assert_eq!(physical.reference_appearance.text, "R99");
    assert_eq!(renamed.board.baseline.as_ref().unwrap(), baseline);
    let saved = encode_documents(renamed).unwrap();
    assert_ne!(saved, original);
    run(&mut session, PREVIEW_UPDATE, json!({"board":board}));
    assert!(session.cached_board_update().unwrap().changes.is_noop());

    session.apply("edit.undo", &json!({})).unwrap();
    assert!(!session.available("edit.undo"), "exactly one undo entry after reopening");
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);
    session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    session.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(session.project().unwrap().reference(&session.project().unwrap().symbols()[0]), "R50");
    run(&mut session, PREVIEW_UPDATE, json!({"board":board}));
    assert!(session.cached_board_update().unwrap().changes.is_noop());
}

/// No-ops and rejected applies preserve the snapshot and an unrelated forward review; the
/// same one-row route accepts a maximum-length reference with many schematic-only parts.
#[test]
fn reference_rename_apply_validates_current_proposal_without_partial_edits() {
    let (mut session, board, footprint, _) = fixture();
    run(&mut session, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));
    for index in 1..256 {
        run(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":index*2_000_000,"y_nm":0}));
    }
    let before = session.snapshot().unwrap();
    assert_eq!(before.components().count(), 256);
    let last = before.components().last().unwrap().reference().to_owned();
    let forward = run(&mut session, PREVIEW_UPDATE, json!({"board":board}));
    let revision = session.revision();
    let valid = json!({"board":board,"footprint":footprint,"reference":"R5000","expected_revision":revision});
    for (field, value, reason) in [
        ("board", json!("11111111-1111-4111-8111-111111111111"), "unknown board ID"),
        ("footprint", json!("footprint-999999"), "unknown placed footprint"),
        ("reference", json!(last), "already"),
        ("reference", json!("R".repeat(schematic::MAX_REFERENCE + 1)), "32"),
    ] {
        let mut refused = valid.clone();
        refused[field] = value;
        let error = session.apply(APPLY_REFERENCE_RENAME, &refused).unwrap_err();
        assert!(error.to_string().contains(reason), "{field}: {error}");
    }
    let mut stale = valid.clone();
    stale["expected_revision"] = json!(revision - 1);
    assert!(matches!(session.apply(APPLY_REFERENCE_RENAME, &stale), Err(CommandError::StaleRevision { current }) if current == revision));
    let mut unchanged = valid.clone();
    unchanged["reference"] = json!(" R5 ");
    assert_eq!(session.apply(APPLY_REFERENCE_RENAME, &unchanged).unwrap(), revision);
    assert_eq!(session.board_update_report().unwrap(), forward["board_update_preview"]);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));

    let mut boundary = valid;
    boundary["reference"] = json!("R".repeat(schematic::MAX_REFERENCE));
    assert_eq!(session.apply(APPLY_REFERENCE_RENAME, &boundary).unwrap(), revision + 1);
    let project = session.project().unwrap();
    assert_eq!(project.reference(&project.symbols()[0]), boundary["reference"].as_str().unwrap());
}

/// Board-only footprints have no schematic owner and are not pending removal.
#[test]
fn refuses_board_only_footprints_without_claiming_pending_removal() {
    let (mut session, board, footprint, _) = fixture();
    let mut project = (*session.snapshot().unwrap()).clone();
    let mut board_only = project.board_view(project.board_target().unwrap()).unwrap().placement(&footprint).unwrap().clone();
    board_only.id = project.numeric_id_high_water.unwrap_or(0).max(project.highest_id()) + 1;
    board_only.component = 0;
    board_only.board_reference = Some("H1".into());
    board_only.mapping = Some(Default::default());
    board_only.unconnected_pads = vec!["1".into(), "2".into()];
    let board_only_id = format!("footprint-{}", board_only.id);
    project.numeric_id_high_water = Some(board_only.id);
    Arc::make_mut(&mut project.board).append_saved(board_only).unwrap();
    let bytes = encode_documents(Arc::new(project)).unwrap();
    session.open_snapshot(decode_documents(&bytes).unwrap());

    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let params = json!({"board":board,"footprint":board_only_id,"reference":"H2","expected_revision":revision});
    let undo = session.available("edit.undo");
    for command in [PREVIEW_REFERENCE_RENAME, APPLY_REFERENCE_RENAME] {
        let error = session.execute(command, &params).unwrap_err();
        assert!(matches!(error, CommandError::Unavailable(detail) if detail.contains("board-only") && !detail.contains("pending removal")));
    }
    assert_eq!(session.available("edit.undo"), undo);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
}

/// Applying a board reference rename updates presentation caches and invalidates any cached
/// forward review without re-entering whole-project copper validation or net reconciliation.
#[test]
fn apply_reference_rename_skips_full_preparation_and_keeps_board_shared() {
    let (mut session, board, footprint, _) = fixture();
    run(&mut session, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));
    let original = encode_documents(session.snapshot().unwrap()).unwrap();
    session.open_snapshot(decode_documents(&original).unwrap());
    run(&mut session, PREVIEW_UPDATE, json!({"board":board}));
    assert!(session.cached_board_update().is_some());

    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let before_preparations = crate::pin_functions::FULL_PREPARATIONS.get();
    let params = json!({"board":board,"footprint":footprint,"reference":"R50","expected_revision":revision});
    assert_eq!(session.apply(APPLY_REFERENCE_RENAME, &params).unwrap(), revision + 1);
    assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), before_preparations);
    assert!(session.cached_board_update().is_none());

    let after = session.snapshot().unwrap();
    assert!(Arc::ptr_eq(&before.board, &after.board));
    assert!(!Arc::ptr_eq(&before.named_graph, &after.named_graph));
    assert!(!Arc::ptr_eq(&before.sheets[0].connectivity, &after.sheets[0].connectivity));
    assert_eq!(after.reference(&after.symbols()[0]), "R50");
    assert_eq!(after.board_view(after.board_target().unwrap()).unwrap().footprint(&footprint).unwrap().reference, "R50");

    session.apply("edit.undo", &json!({})).unwrap();
    assert!(!session.available("edit.undo"));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    session.apply("edit.redo", &json!({})).unwrap();
    assert!(Arc::ptr_eq(&after, &session.snapshot().unwrap()));
    run(&mut session, PREVIEW_UPDATE, json!({"board":board}));
    assert!(session.cached_board_update().unwrap().changes.is_noop());
}
