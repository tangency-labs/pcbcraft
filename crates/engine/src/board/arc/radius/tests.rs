use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, CHECK_DESIGN, INITIALIZE_BOARD_SETUP, Project, SET_RULES,
    board::{
        arc::{SET_ARCS, UNSUPPORTED},
        rules::Values as Rules,
        setup::LayerPurpose,
        teardrop::{EDIT_TEARDROPS, Length, Parameters},
        track::tests::{copper_layers, view},
    },
    edits::{CommittedEdit, EditObserver},
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
};
use std::sync::Mutex;

/// Synthetic two-layer board with a closed Board Outline built through shared commands.
/// Default rules keep 0.15 mm minimum width and 0.20 mm clearance, exceeding the 0.10 mm
/// external uncoated conductor spacing for 0-30 V in IPC-2221A clause 6.3, Table 6-1 (B2).
fn clean_board_fixture() -> (Session, Uuid) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();
    let outline_layer = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let p = |x: i64, y: i64| json!({"x_nm": x, "y_nm": y});
    s.apply(
        ADD_DRAWING,
        &json!({
            "board": view(&s).target.board,
            "layer": outline_layer,
            "points": [p(-10_000_000, -10_000_000), p(20_000_000, -10_000_000), p(20_000_000, 20_000_000), p(-10_000_000, 20_000_000)],
            "closed": true,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let front = copper_layers(&s)[0];
    (s, front)
}

fn assert_invalid_params(error: CommandError, reason: &str) {
    assert!(matches!(&error, CommandError::InvalidParams(_)), "{error:?}");
    assert!(error.to_string().contains(reason), "{error}");
}

fn assert_unavailable(error: CommandError, reason: &str) {
    assert!(matches!(&error, CommandError::Unavailable(_)), "{error:?}");
    assert!(error.to_string().contains(reason), "{error}");
}

/// Quarter arc at 5 mm: exact stored radius 5,000,000 nm, dry_run invariance, one undo step,
/// native folder/archive save/reopen, and DRC clean on the straight-copper board before/after undo.
/// Uses 0.25 mm track width and default 0.20 mm clearance (above IPC-2221A clause 6.3 Table 6-1 B2
/// 0.10 mm uncoated external conductor spacing for 0-30 V).
#[test]
fn quarter_arc_5mm_exact_radius_dry_run_undo_reopen_and_drc_contract() {
    let (mut s, front) = clean_board_fixture();
    let board = view(&s).target.board;
    let pre_drc = s.execute(CHECK_DESIGN, &json!({"board": board})).unwrap();
    assert_eq!(pre_drc["report"]["total"], 0);

    let original = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let arc_id = Uuid::from_u128(0x7001);
    let mut request = json!({
        "board": board,
        "expected_revision": revision,
        "id": arc_id,
        "layer": front,
        "start": {"x_nm": 5_000_000, "y_nm": 0},
        "end": {"x_nm": 0, "y_nm": 5_000_000},
        "radius_nm": 5_000_000,
        "direction": "clockwise",
        "width_nm": 250_000,
        "dry_run": true,
    });

    let preview = s.execute(ROUTE_RADIUS_ARC, &request).unwrap();
    assert_eq!(preview["revision"], revision);
    assert_eq!(preview["radius_arc"]["dry_run"], true);
    assert_eq!(preview["radius_arc"]["changed"], true);
    assert_eq!(preview["radius_arc"]["requested_radius_nm"], 5_000_000);
    assert_eq!(preview["radius_arc"]["stored_radius_nm"], 5_000_000);
    assert_eq!(preview["radius_arc"]["stored_radius_squared_nm2"], "25000000000000");
    assert_eq!(preview["radius_arc"]["exact_center"], true);
    assert_eq!(preview["radius_arc"]["arc"]["center"], json!({"x_nm": 0, "y_nm": 0}));
    assert_eq!(preview["radius_arc"]["before"], json!([]));
    assert_eq!(preview["radius_arc"]["after"].as_array().unwrap().len(), 1);
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);

    request["dry_run"] = json!(false);
    let applied = s.execute(ROUTE_RADIUS_ARC, &request).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(applied["radius_arc"]["arc"], preview["radius_arc"]["arc"]);
    assert_eq!(applied["radius_arc"]["after"], preview["radius_arc"]["after"]);
    let stored = view(&s).arc_tracks();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].center, Point { x_nm: 0, y_nm: 0 });
    assert_eq!(stored[0].radius_squared_nm2(), Ok(25_000_000_000_000));
    assert_eq!(stored[0].validate(), Ok(()));

    // Native folder and packed archive round-trips preserve the exact arc record byte-for-byte.
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    assert_eq!(reopened.boards().next().unwrap().arc_tracks(), stored);
    let packed = encode_packed(reopened).unwrap();
    assert_eq!(encode_packed(decode_packed(&packed).unwrap().project).unwrap(), packed);

    // Conductive DRC continues to refuse arc-bearing boards until circular-copper DRC lands.
    assert_unavailable(s.execute(CHECK_DESIGN, &json!({"board": board})).unwrap_err(), UNSUPPORTED);

    // One undo step restores the exact prior bytes and a DRC-clean board; redo restores the arc.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
    let post_undo_drc = s.execute(CHECK_DESIGN, &json!({"board": board})).unwrap();
    assert_eq!(post_undo_drc["report"]["total"], 0);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// Direction and major/minor flags uniquely select all four arcs between two anchors,
/// and semicircles (`chord == 2 * radius`) place the center at the exact midpoint.
#[test]
fn solve_selects_all_four_quarter_and_three_quarter_arcs_plus_semicircles() {
    let id = Uuid::from_u128(1);
    let layer = Uuid::from_u128(2);
    let start = Point { x_nm: 5_000_000, y_nm: 0 };
    let end = Point { x_nm: 0, y_nm: 5_000_000 };

    for (direction, major, expected_center) in [
        (Direction::Clockwise, false, Point { x_nm: 0, y_nm: 0 }),
        (Direction::Counterclockwise, false, Point { x_nm: 5_000_000, y_nm: 5_000_000 }),
        (Direction::Clockwise, true, Point { x_nm: 5_000_000, y_nm: 5_000_000 }),
        (Direction::Counterclockwise, true, Point { x_nm: 0, y_nm: 0 }),
    ] {
        let plan = solve(Request { id, layer, width_nm: 250_000, start, end, radius_nm: 5_000_000, direction, major }).unwrap();
        assert_eq!(plan.arc.center, expected_center);
        assert_eq!(plan.arc.direction, direction);
        assert!(plan.exact_center);
        assert_eq!(plan.stored_radius_nm(), 5_000_000);
        assert_eq!(plan.stored_radius_squared_nm2, 25_000_000_000_000);
    }

    for direction in [Direction::Clockwise, Direction::Counterclockwise] {
        for major in [false, true] {
            let plan = solve(Request {
                id,
                layer,
                width_nm: 250_000,
                start: Point { x_nm: 0, y_nm: 0 },
                end: Point { x_nm: 10_000_000, y_nm: 0 },
                radius_nm: 5_000_000,
                direction,
                major,
            })
            .unwrap();
            assert_eq!(plan.arc.center, Point { x_nm: 5_000_000, y_nm: 0 });
            assert_eq!(plan.arc.direction, direction);
            assert!(plan.exact_center);
            assert_eq!(plan.stored_radius_nm(), 5_000_000);
        }
    }
}

/// Irrational circle-circle intersections round the center to an integer lattice point
/// that satisfies `ArcTrack::validate`'s 1 nm endpoint rule, including odd-sum diagonal
/// semicircles where naive axis rounding would exceed 1 nm.
#[test]
fn solve_rounds_irrational_and_odd_midpoint_centers_within_one_nanometre() {
    let id = Uuid::from_u128(1);
    let layer = Uuid::from_u128(2);
    let cases = [
        // Horizontal chord 10 mm, radius 6 mm -> h = sqrt(11) mm (irrational).
        (Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 10_000_000, y_nm: 0 }, 6_000_000),
        // Diagonal chord with irrational center on both axes.
        (Point { x_nm: 1_000_000, y_nm: 2_000_000 }, Point { x_nm: 7_000_000, y_nm: 5_000_000 }, 5_000_000),
        // Odd-sum diagonal near-semicircle where rounding both coordinates the same way breaks 1 nm.
        (Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 1_000_001, y_nm: 1_000_001 }, 707_108),
        // Very small radius (1 nm) with unit chord.
        (Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 1, y_nm: 0 }, 1),
    ];

    for (start, end, radius_nm) in cases {
        for direction in [Direction::Clockwise, Direction::Counterclockwise] {
            for major in [false, true] {
                let plan = solve(Request { id, layer, width_nm: 250_000, start, end, radius_nm, direction, major }).unwrap();
                assert_eq!(plan.arc.validate(), Ok(()));
                let stored = plan.stored_radius_nm();
                assert!((stored - radius_nm).abs() <= 1, "start={start:?} end={end:?} r={radius_nm} stored={stored}");
            }
        }
    }
}

/// Omitted `width_nm` adopts the board's preferred track width; an explicit width cannot weaken
/// the board's minimum track width.
#[test]
fn width_defaults_to_board_preference_and_respects_board_minimum() {
    let (mut s, front) = clean_board_fixture();
    let board = view(&s).target.board;
    let rules = Rules { min_track_width_nm: 300_000, preferred_track_width_nm: 450_000, ..Rules::default() };
    s.apply(SET_RULES, &json!({"board": board, "rules": rules, "expected_revision": s.revision()})).unwrap();

    let revision = s.revision();
    let too_narrow = json!({
        "board": board,
        "expected_revision": revision,
        "id": Uuid::from_u128(10),
        "layer": front,
        "start": {"x_nm": 5_000_000, "y_nm": 0},
        "end": {"x_nm": 0, "y_nm": 5_000_000},
        "radius_nm": 5_000_000,
        "direction": "clockwise",
        "width_nm": 250_000,
    });
    assert_invalid_params(s.execute(ROUTE_RADIUS_ARC, &too_narrow).unwrap_err(), "board minimum");
    assert_eq!(s.revision(), revision);

    let defaulted = json!({
        "board": board,
        "expected_revision": revision,
        "id": Uuid::from_u128(11),
        "layer": front,
        "start": {"x_nm": 5_000_000, "y_nm": 0},
        "end": {"x_nm": 0, "y_nm": 5_000_000},
        "radius_nm": 5_000_000,
        "direction": "clockwise",
    });
    let result = s.execute(ROUTE_RADIUS_ARC, &defaulted).unwrap();
    assert_eq!(result["radius_arc"]["arc"]["width_nm"], 450_000);
    assert_eq!(view(&s).arc_tracks()[0].width_nm, 450_000);
}

/// Infeasible radii, coincident anchors, out-of-bounds centers, duplicate copper IDs,
/// foreign/non-copper layers, stale revisions, missing board and non-integer JSON tokens
/// all fail without mutating the project or history.
#[test]
fn invalid_requests_refuse_without_changing_revision_or_bytes() {
    let description = crate::catalog().iter().find(|c| c.id == ROUTE_RADIUS_ARC).unwrap().to_json();
    assert_eq!(description["params"]["required"], json!(["board", "expected_revision", "id", "layer", "start", "end", "radius_nm", "direction"]));

    let (mut s, front) = clean_board_fixture();
    let board = view(&s).target.board;
    let outline_layer = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    s.apply(
        ADD_TRACKS,
        &json!({"board": board, "layer": front, "width_nm": 250_000, "points": [{"x_nm": -8_000_000, "y_nm": 0}, {"x_nm": -6_000_000, "y_nm": 0}], "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(ADD_VIA, &json!({"board": board, "at": {"x_nm": -8_000_000, "y_nm": 2_000_000}, "expected_revision": s.revision()})).unwrap();
    let existing_track_id = view(&s).tracks()[0].id;
    let existing_via_id = view(&s).vias()[0].id;
    let first_arc_id = Uuid::from_u128(0x7010);
    s.apply(
        ROUTE_RADIUS_ARC,
        &json!({
            "board": board,
            "expected_revision": s.revision(),
            "id": first_arc_id,
            "layer": front,
            "start": {"x_nm": 5_000_000, "y_nm": 0},
            "end": {"x_nm": 0, "y_nm": 5_000_000},
            "radius_nm": 5_000_000,
            "direction": "clockwise",
        }),
    )
    .unwrap();

    let revision = s.revision();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let base = json!({
        "board": board,
        "expected_revision": revision,
        "id": Uuid::from_u128(0x7011),
        "layer": front,
        "start": {"x_nm": 5_000_000, "y_nm": 0},
        "end": {"x_nm": 0, "y_nm": 5_000_000},
        "radius_nm": 5_000_000,
        "direction": "counterclockwise",
    });

    // Infeasible radius (chord > 2 * radius).
    let mut small_r = base.clone();
    small_r["radius_nm"] = json!(1_000_000);
    assert_invalid_params(s.execute(ROUTE_RADIUS_ARC, &small_r).unwrap_err(), "smaller than half");

    // Coincident anchors.
    let mut same_ends = base.clone();
    same_ends["end"] = same_ends["start"].clone();
    assert_invalid_params(s.execute(ROUTE_RADIUS_ARC, &same_ends).unwrap_err(), "distinct");

    // Center out of board coordinate bounds.
    let mut oob_center = base.clone();
    oob_center["start"] = json!({"x_nm": MAX_CENTER_NM - 1000, "y_nm": 0});
    oob_center["end"] = json!({"x_nm": MAX_CENTER_NM - 1000, "y_nm": 2000});
    oob_center["radius_nm"] = json!(100_000_000);
    oob_center["direction"] = json!("counterclockwise");
    assert_invalid_params(s.execute(ROUTE_RADIUS_ARC, &oob_center).unwrap_err(), "outside the board coordinate range");

    // Duplicate IDs across arcs, straight tracks and vias.
    for dup in [first_arc_id, existing_track_id, existing_via_id] {
        let mut req = base.clone();
        req["id"] = json!(dup);
        assert_invalid_params(s.execute(ROUTE_RADIUS_ARC, &req).unwrap_err(), "duplicate arc");
    }

    // Non-copper layer.
    let mut bad_layer = base.clone();
    bad_layer["layer"] = json!(outline_layer);
    assert_invalid_params(s.execute(ROUTE_RADIUS_ARC, &bad_layer).unwrap_err(), "copper layer");

    // Missing board.
    let mut no_board = base.clone();
    no_board.as_object_mut().unwrap().remove("board");
    assert_invalid_params(s.execute(ROUTE_RADIUS_ARC, &no_board).unwrap_err(), "needs `board`");

    // Foreign board.
    let mut foreign = base.clone();
    foreign["board"] = json!(Uuid::from_u128(999));
    let err = s.execute(ROUTE_RADIUS_ARC, &foreign).unwrap_err();
    assert_eq!(err.code(), crate::error_codes::ErrorCode::NotFound);

    // Stale revision.
    let mut stale = base.clone();
    stale["expected_revision"] = json!(revision - 1);
    let err = s.execute(ROUTE_RADIUS_ARC, &stale).unwrap_err();
    assert_eq!(err.code(), crate::error_codes::ErrorCode::StaleRevision);

    // Non-integer JSON token spellings for radius_nm.
    for spelling in ["5000000.0", "5e6", "-0", "0"] {
        let mut malformed = base.clone();
        malformed["radius_nm"] = serde_json::from_str(spelling).unwrap();
        assert_invalid_params(s.execute(ROUTE_RADIUS_ARC, &malformed).unwrap_err(), "radius_nm");
    }

    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Boards holding straight-via teardrops refuse radius-arc routing until combined geometry lands.
#[test]
fn teardrop_boards_refuse_radius_arc_routing() {
    let (mut s, front) = clean_board_fixture();
    let board = view(&s).target.board;
    s.apply(
        ADD_TRACKS,
        &json!({"board": board, "layer": front, "width_nm": 250_000, "points": [{"x_nm": 0, "y_nm": 0}, {"x_nm": 5_000_000, "y_nm": 0}], "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(ADD_VIA, &json!({"board": board, "at": {"x_nm": 0, "y_nm": 0}, "expected_revision": s.revision()})).unwrap();
    let track = view(&s).tracks()[0].id;
    let via = view(&s).vias()[0].id;
    let params = Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None };
    s.execute(
        EDIT_TEARDROPS,
        &json!({"board": board, "expected_revision": s.revision(), "edits": {"add": [{"id": Uuid::from_u128(50), "via": via, "track": track, "parameters": params}], "remove": []}}),
    )
    .unwrap();
    assert_eq!(view(&s).teardrops().len(), 1);

    let err = s
        .execute(
            ROUTE_RADIUS_ARC,
            &json!({
                "board": board,
                "expected_revision": s.revision(),
                "id": Uuid::from_u128(51),
                "layer": front,
                "start": {"x_nm": 5_000_000, "y_nm": 0},
                "end": {"x_nm": 0, "y_nm": 5_000_000},
                "radius_nm": 5_000_000,
                "direction": "clockwise",
            }),
        )
        .unwrap_err();
    assert_unavailable(err, crate::board::teardrop::UNSUPPORTED);
    assert!(view(&s).arc_tracks().is_empty());
}

#[derive(Debug, Default)]
struct RadiusLog(Mutex<Vec<CommittedEdit>>);
impl EditObserver for RadiusLog {
    fn opened(&self, _project: Arc<Project>) {}
    fn committed(&self, edit: CommittedEdit) {
        self.0.lock().unwrap().push(edit);
    }
}

/// Both `apply` and `execute` notify the edit observer once on commit and never on `dry_run` or error.
#[test]
fn radius_arc_apply_and_execute_notify_observer_once_per_commit() {
    for execute in [false, true] {
        let (mut s, front) = clean_board_fixture();
        let board = view(&s).target.board;
        let log = Arc::new(RadiusLog::default());
        s.observe_edits(Some(log.clone()));

        let mut request = json!({
            "board": board,
            "expected_revision": s.revision(),
            "id": Uuid::from_u128(0x7020),
            "layer": front,
            "start": {"x_nm": 5_000_000, "y_nm": 0},
            "end": {"x_nm": 0, "y_nm": 5_000_000},
            "radius_nm": 5_000_000,
            "direction": "clockwise",
            "dry_run": true,
        });
        if execute {
            s.execute(ROUTE_RADIUS_ARC, &request).unwrap();
        } else {
            s.apply(ROUTE_RADIUS_ARC, &request).unwrap();
        }
        assert!(log.0.lock().unwrap().is_empty());

        request["dry_run"] = json!(false);
        if execute {
            s.execute(ROUTE_RADIUS_ARC, &request).unwrap();
        } else {
            s.apply(ROUTE_RADIUS_ARC, &request).unwrap();
        }
        {
            let events = log.0.lock().unwrap();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].command, ROUTE_RADIUS_ARC);
            assert_eq!(events[0].params, request);
            assert_eq!(events[0].revision, s.revision());
            assert!(Arc::ptr_eq(&events[0].project, &s.snapshot().unwrap()));
        }

        // Clearing via SET_ARCS works seamlessly on the routed arc record.
        s.apply(SET_ARCS, &json!({"board": board, "expected_revision": s.revision(), "arcs": []})).unwrap();
        assert!(view(&s).arc_tracks().is_empty());
    }
}

/// A centerline radius below half the copper width is blocked, naming both values and the
/// smallest radius that fits; apply, execute and dry run all leave revision, history and bytes.
#[test]
fn radius_too_small_for_width_is_blocked_naming_width_and_radius() {
    let (mut s, front) = clean_board_fixture();
    let board = view(&s).target.board;
    let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let mut params = json!({
        "board": board, "expected_revision": revision, "id": Uuid::from_u128(0x7301), "layer": front,
        "start": {"x_nm": 0, "y_nm": 0}, "end": {"x_nm": 500_000, "y_nm": 0},
        "radius_nm": 400_000, "direction": "clockwise", "width_nm": 1_000_000,
    });
    for dry_run in [false, true] {
        params["dry_run"] = json!(dry_run);
        let result = s.execute(ROUTE_RADIUS_ARC, &params).unwrap();
        let outcome = &result["radius_arc"];
        assert_eq!(outcome["status"], "blocked", "{result}");
        assert_eq!(outcome["changed"], false);
        assert_eq!(outcome["blocker"]["reason"], "radius_below_half_width");
        assert_eq!(outcome["blocker"]["width_nm"], 1_000_000);
        assert_eq!(outcome["blocker"]["radius_nm"], 400_000);
        assert_eq!(outcome["blocker"]["min_radius_nm"], 500_000);
        let message = outcome["blocker"]["message"].as_str().unwrap();
        assert!(message.contains("1000000 nm wide") && message.contains("not 400000 nm"), "{message}");
        assert_eq!(result["revision"], revision);
        assert_eq!(s.apply(ROUTE_RADIUS_ARC, &params).unwrap(), revision);
        assert_eq!(s.revision(), revision);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
        assert!(view(&s).arc_tracks().is_empty());
    }
    // Exactly half an odd width rounds up; at the smallest fitting radius the arc is routed.
    params["width_nm"] = json!(1_000_001);
    params["radius_nm"] = json!(500_000);
    params["dry_run"] = json!(true);
    assert_eq!(s.execute(ROUTE_RADIUS_ARC, &params).unwrap()["radius_arc"]["blocker"]["min_radius_nm"], 500_001);
    params["radius_nm"] = json!(500_001);
    params["dry_run"] = json!(false);
    let routed = s.execute(ROUTE_RADIUS_ARC, &params).unwrap();
    assert_eq!(routed["radius_arc"]["status"], "routed", "{routed}");
    assert_eq!(view(&s).arc_tracks().len(), 1);
}
