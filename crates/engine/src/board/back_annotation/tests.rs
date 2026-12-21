use std::sync::Arc;

use super::*;
use crate::{
    DELETE_SYMBOL, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, PLACE_SYMBOL, PREVIEW_UPDATE, SET_FOOTPRINT_REFERENCE_TEXT, SET_SYMBOL_FIELDS,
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

/// Reference previews read identity rather than copper geometry. An arc and a teardrop each
/// independently leave the preview available. Forward PCB updates preview beside an arc and
/// stay guarded beside a teardrop.
#[test]
fn previews_board_reference_rename_with_arcs_or_teardrops() {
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
            None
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
            Some(teardrop::UNSUPPORTED)
        };
        let board_view = view(&session);
        assert_eq!(board_view.arc_tracks().len(), usize::from(with_arc));
        assert_eq!(board_view.teardrops().len(), usize::from(!with_arc));
        let footprint = board_view.footprint_ids().next().unwrap();
        let before = session.snapshot().unwrap();
        let placement = board_view.placement(&footprint).unwrap();
        let part = &before.components[&placement.component];
        let revision = session.revision();
        let params = json!({"board":board,"footprint":footprint,"reference":"R50","expected_revision":revision});
        assert_eq!(
            session.execute(PREVIEW_REFERENCE_RENAME, &params).unwrap(),
            json!({"revision":revision,"back_annotation_preview":{"board":board,"changes":[{
                "kind":"reference","part_instance":part.id(),"footprint":footprint,"before":part.reference(),"after":"R50"
            }]}})
        );
        assert_eq!(session.apply(PREVIEW_REFERENCE_RENAME, &params).unwrap(), revision);
        let update = session.execute(PREVIEW_UPDATE, &json!({"board":board,"expected_revision":revision}));
        match blocked {
            None => assert!(update.is_ok(), "{update:?}"),
            Some(blocked) => assert!(matches!(update, Err(CommandError::Unavailable(detail)) if detail == blocked)),
        }
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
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

/// A schematic-only project reports the missing physical board, not a missing project.
#[test]
fn rename_preview_reports_missing_physical_board() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let params = json!({"board":"11111111-1111-4111-8111-111111111111","footprint":"footprint-1","reference":"R50","expected_revision":revision});
    let error = session.execute(PREVIEW_REFERENCE_RENAME, &params).unwrap_err();
    assert!(matches!(error, CommandError::Unavailable(detail) if detail.contains("no physical board exists")));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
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
    let excluded = session.execute(PREVIEW_REFERENCE_RENAME, &params(&session)).unwrap_err();
    assert!(matches!(excluded, CommandError::Unavailable(detail) if detail.contains("excluded from the board")));
    run(&mut session, DELETE_SYMBOL, json!({"symbol":symbol}));
    run(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":10_000_000,"y_nm":0}));
    let decoy = session.project().unwrap().symbols()[0].id();
    run(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":decoy,"reference":"R5","value":"R"}));
    let after = session.snapshot().unwrap();
    let removed = session.execute(PREVIEW_REFERENCE_RENAME, &params(&session)).unwrap_err();
    assert!(matches!(removed, CommandError::NotFound(detail) if detail.contains("part instance is missing")));
    assert!(Arc::ptr_eq(&after, &session.snapshot().unwrap()));
}

/// Board-only footprints have no schematic owner and are not pending removal.
#[test]
fn refuses_board_only_footprints_without_claiming_pending_removal() {
    let (mut session, board, footprint, _) = fixture();
    let mut project = (*session.snapshot().unwrap()).clone();
    let mut board_only = project.board_view(project.board_target().unwrap()).unwrap().placement(&footprint).unwrap().clone();
    board_only.id = project.allocation_high_water() + 1;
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
    let error = session.execute(PREVIEW_REFERENCE_RENAME, &params).unwrap_err();
    assert!(matches!(error, CommandError::Unavailable(detail) if detail.contains("board-only") && !detail.contains("pending removal")));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
}

/// The second resistor is left of the first. Position, not creation order, assigns R1.
#[test]
fn board_batch_review_history_reopen_and_forward_baseline() {
    let (mut session, board, footprint, part) = fixture();
    let first = session.project().unwrap().symbols()[0].id();
    run(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":first,"reference":"R1"}));
    run(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":10_000_000,"y_nm":0}));
    let second = session.project().unwrap().symbols()[1].id();
    run(
        &mut session,
        PLACE_FOOTPRINT,
        json!({"board":board,"symbol":second,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":-10_000_000,"y_nm":0}),
    );
    run(&mut session, crate::CONNECT_PINS, json!({"from":{"symbol":first,"terminal":"1"},"to":{"symbol":second,"terminal":"1"}}));
    run(&mut session, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));
    run(&mut session, SET_FOOTPRINT_REFERENCE_TEXT, json!({"board":board,"footprint":footprint,"appearance":{"text":"R99"}}));
    let before = session.snapshot().unwrap();
    let preview = run(&mut session, PREVIEW_REFERENCE_RENUMBER, json!({"board":board}));
    assert_eq!(preview, run(&mut session, PREVIEW_REFERENCE_RENUMBER, json!({"board":board})));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    let review = &preview["back_annotation_preview"];
    let rows = review["changes"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["before"], "R2");
    assert_eq!(rows[0]["after"], "R1");
    assert_eq!(rows[1]["after"], "R2");
    assert_eq!(rows[1]["part_instance"], part);
    assert_eq!(rows[1]["footprint"], footprint);
    assert_eq!(rows[1]["symbols"][0]["symbol"], first);
    run(&mut session, APPLY_REFERENCE_RENAME, json!({"board":board,"token":review["token"]}));
    let after = session.snapshot().unwrap();
    assert_eq!(before.board.footprints(), after.board.footprints());
    let bytes = encode_documents(after.clone()).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    session.apply("edit.redo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&after, &session.snapshot().unwrap()));
    session.open_snapshot(decode_documents(&bytes).unwrap());
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    run(&mut session, PREVIEW_UPDATE, json!({"board":board}));
    assert!(session.cached_board_update().unwrap().changes.is_noop());
    let empty = run(&mut session, PREVIEW_REFERENCE_RENUMBER, json!({"board":board}));
    let revision = session.revision();
    run(&mut session, APPLY_REFERENCE_RENAME, json!({"board":board,"token":empty["back_annotation_preview"]["token"]}));
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
}

#[test]
fn board_batch_refuses_resolved_net_split_with_or_without_baseline() {
    for accept in [false, true] {
        let (mut session, board, _, _) = fixture();
        let symbol = session.project().unwrap().symbols()[0].id();
        run(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R9","value":"V5"}));
        let pins = session.project().unwrap().symbols()[0].terminals();
        for (pin, name) in pins.iter().zip(["${R9:VALUE}", "V5"]) {
            let at = session.project().unwrap().terminal_position(*pin).unwrap();
            run(&mut session, crate::net_labels::ADD, json!({"name":name,"style":"global","x_nm":at.x_nm,"y_nm":at.y_nm}));
        }
        if accept {
            run(&mut session, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));
        }
        // Label commands populate the registry. Reopen as a project without stored net IDs.
        let mut project = (*session.snapshot().unwrap()).clone();
        project.net_registry = Arc::default();
        session.open_snapshot(Arc::new(project));
        let before = session.snapshot().unwrap();
        assert_eq!(before.board.baseline.is_some(), accept);
        assert!(before.net_registry.records.is_empty());
        assert_eq!(before.electrical_connectivity().net_for(pins[0]).unwrap().len(), 2);
        let revision = session.revision();
        let mut params = json!({"board":board,"expected_revision":revision});
        for command in [PREVIEW_REFERENCE_RENUMBER, APPLY_REFERENCE_RENAME] {
            if command == APPLY_REFERENCE_RENAME {
                params["token"] = json!("0".repeat(64));
            }
            let error = session.execute(command, &params).unwrap_err();
            assert!(matches!(error, CommandError::Unavailable(detail) if detail.contains("schematic connectivity")));
            assert_eq!(session.revision(), revision);
            assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        }
    }
}

#[test]
fn board_batch_refuses_stale_edits_and_intervening_forward_update() {
    let (mut session, board, _, _) = fixture();
    run(&mut session, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));
    let preview = run(&mut session, PREVIEW_REFERENCE_RENUMBER, json!({"board":board}));
    let mut apply = json!({"board":board,"token":preview["back_annotation_preview"]["token"],"expected_revision":session.revision()});
    let symbol = session.project().unwrap().symbols()[0].id();
    run(&mut session, DELETE_SYMBOL, json!({"symbol":symbol}));
    let pending = session.snapshot().unwrap();
    assert!(matches!(session.execute(APPLY_REFERENCE_RENAME, &apply), Err(CommandError::StaleRevision { .. })));
    let error = session.execute(PREVIEW_REFERENCE_RENUMBER, &json!({"board":board,"expected_revision":session.revision()})).unwrap_err();
    assert!(error.to_string().contains("pending removal"));
    assert!(Arc::ptr_eq(&pending, &session.snapshot().unwrap()));
    let update = run(&mut session, PREVIEW_UPDATE, json!({"board":board}));
    run(&mut session, crate::APPLY_UPDATE, json!({"board":board,"plan_token":update["board_update_preview"]["plan_token"]}));
    let current = session.snapshot().unwrap();
    assert!(matches!(session.execute(APPLY_REFERENCE_RENAME, &apply), Err(CommandError::StaleRevision { .. })));
    apply["expected_revision"] = json!(session.revision());
    assert!(session.execute(APPLY_REFERENCE_RENAME, &apply).is_err());
    assert!(Arc::ptr_eq(&current, &session.snapshot().unwrap()));
}

#[test]
fn board_batch_rejects_collision_missing_and_incompatible_mapping_atomically() {
    for cause in ["Duplicate reference", "no placed counterpart", "Incompatible"] {
        let (mut session, board, _, _) = fixture();
        if cause == "Incompatible" {
            let mut project = (*session.snapshot().unwrap()).clone();
            Arc::make_mut(&mut project.board).footprints_mut()[0].mapping = Some(Default::default());
            session.open_snapshot(Arc::new(project));
        } else {
            run(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":10_000_000,"y_nm":0}));
            let symbol = session.project().unwrap().symbols()[1].id();
            run(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":if cause == "Duplicate reference" {"R1"} else {"R8"}}));
        }
        let before = session.snapshot().unwrap();
        let revision = session.revision();
        let error = session.execute(PREVIEW_REFERENCE_RENUMBER, &json!({"board":board,"expected_revision":revision})).unwrap_err();
        assert!(error.to_string().contains(cause), "{error}");
        assert!(session.execute(APPLY_REFERENCE_RENAME, &json!({"board":board,"expected_revision":revision,"token":"unreviewed"})).is_err());
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
}
