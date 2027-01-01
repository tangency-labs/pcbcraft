use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, SET_DRAWING, Session,
    board::{
        drc::tests::outline_square,
        setup::LayerPurpose,
        track::tests::{copper_layers, routed_fixture, view},
    },
    persistence::{decode_documents, encode_documents},
};

const PLAN: &str = super::super::PLAN_EDGE_ROUTE;

/// Builds a nanometre board point for edge-route tests.
fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Creates a routed board fixture with a 40 mm square outline and a valid edge-route plan request.
fn fixture() -> (Session, Value) {
    let mut session = routed_fixture();
    let drawing = outline_square(&mut session, -20, -20, 40);
    let params = json!({"board":view(&session).target.board,"expected_revision":session.revision(),"drawing":drawing,"edge_index":0,
        "from":p(-10_000_000,-20_000_000),"to":p(0,-20_000_000),"side":"right","layer":copper_layers(&session)[0],
        "width_nm":200_000,"offset_nm":500_000});
    (session, params)
}

/// Verifies planning rejects an arc-backed edge chord while accepting the adjacent straight edge
/// without mutating the board snapshot.
#[test]
fn edge_route_rejects_an_arc_chord_but_keeps_the_adjacent_straight_edge() {
    let (mut session, mut params) = fixture();
    let points = view(&session).drawings().into_iter().find(|d| json!(d.id) == params["drawing"]).unwrap().points;
    session
        .apply(
            SET_DRAWING,
            &json!({"drawing":params["drawing"],"closed":true,"points":points,"expected_revision":session.revision(),
                "arcs":[{"edge":0,"center":p(0,-20_000_000),"direction":"clockwise"}]}),
        )
        .unwrap();
    params["expected_revision"] = json!(session.revision());
    // The original inset clears the outward semicircle, but no longer follows its boundary.
    let before = session.snapshot().unwrap();
    assert!(matches!(session.execute(PLAN, &params), Err(CommandError::InvalidParams(msg)) if msg.contains("straight outline edge")));
    params["edge_index"] = json!(1);
    params["from"] = json!(p(20_000_000, -10_000_000));
    params["to"] = json!(p(20_000_000, 0));
    let plan = session.execute(PLAN, &params).unwrap();
    assert_eq!(plan["edge_route_plan"]["placement"]["points"], json!([p(19_400_000, -10_000_000), p(19_400_000, 0)]));
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// Discovery and both stages of preview must agree on numeric representations and board targeting.
#[test]
fn edge_route_admission_matches_discovery() {
    let (mut session, mut params) = fixture();
    let description = crate::command(PLAN).unwrap().to_json();
    let schema = &description["params"];
    let index = &schema["properties"]["edge_index"];
    assert_eq!((&index["type"], &index["minimum"], &index["maximum"]), (&json!("integer"), &json!(0), &json!(255)));
    assert!(schema["required"].as_array().unwrap().contains(&json!("board")));
    assert_eq!(schema["properties"]["board"]["description"], "Required physical board UUID from inspection, even for a single-board project");

    let before = session.snapshot().unwrap();
    let state = (session.revision(), session.undo.len(), session.redo.len());
    let expected = session.execute(PLAN, &params).unwrap();
    for value in [json!(0.0), json!(-0.0)] {
        params["edge_index"] = value;
        assert_eq!(session.execute(PLAN, &params).unwrap(), expected);
    }
    for value in [json!(255), json!(255.0)] {
        params["edge_index"] = value;
        assert!(matches!(session.execute(PLAN, &params), Err(CommandError::InvalidParams(msg)) if msg.contains("edge does not exist")));
    }
    for value in [json!(-1), json!(0.5), json!(255.5), json!(256), json!("0"), Value::Null] {
        params["edge_index"] = value;
        assert!(matches!(session.execute(PLAN, &params), Err(CommandError::InvalidParams(msg)) if msg.contains("zero-based edge index")));
    }
    params["edge_index"] = json!(0);
    params.as_object_mut().unwrap().remove("board");
    assert!(matches!(session.execute(PLAN, &params), Err(CommandError::InvalidParams(msg)) if msg.contains("needs `board`")));
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);
}

/// Verifies whole-valued floating-point coordinates, widths, gaps, and revisions match integer
/// planning, while fractional, out-of-range, non-numeric, and stale inputs are rejected without
/// changing the board snapshot, revision, or undo/redo history.
#[test]
fn edge_route_numeric_inputs_match_integer_plan() {
    let (mut session, params) = fixture();
    let before = session.snapshot().unwrap();
    let state = (session.revision(), session.undo.len(), session.redo.len());
    let description = crate::command(PLAN).unwrap().to_json();
    assert_eq!(description["params"]["properties"]["expected_revision"]["maximum"], u64::MAX);
    let expected = session.execute(PLAN, &params).unwrap();
    for path in ["/width_nm", "/offset_nm", "/from/x_nm", "/from/y_nm", "/to/x_nm", "/to/y_nm", "/expected_revision"] {
        let mut request = params.clone();
        let slot = request.pointer_mut(path).unwrap();
        let decimal = slot.as_f64().unwrap();
        *slot = json!(decimal);
        assert_eq!(session.execute(PLAN, &request).unwrap(), expected, "{path}");
        *request.pointer_mut(path).unwrap() = json!(decimal + 0.5);
        assert!(matches!(session.execute(PLAN, &request), Err(CommandError::InvalidParams(_))), "{path}");
    }
    for (path, value) in [
        ("/width_nm", json!(10_000_001.0)),
        ("/offset_nm", json!(-1.0)),
        ("/from/x_nm", json!(1e30)),
        ("/to/y_nm", json!("-20000000")),
        ("/expected_revision", json!(-1.0)),
        ("/expected_revision", json!(18_446_744_073_709_551_616.0)),
    ] {
        let mut request = params.clone();
        *request.pointer_mut(path).unwrap() = value;
        assert!(matches!(session.execute(PLAN, &request), Err(CommandError::InvalidParams(_))), "{path}");
    }
    let mut stale = params;
    stale["expected_revision"] = json!((state.0 + 1) as f64);
    stale["width_nm"] = Value::Null;
    assert!(matches!(session.execute(PLAN, &stale), Err(CommandError::StaleRevision { current }) if current == state.0));
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);
}

/// Verifies floating-point revisions at or above `2^53` fail with `InvalidParams`, lower revisions
/// return `StaleRevision`, and the exact integer revision succeeds without mutating snapshot or history.
#[test]
fn edge_route_keeps_adjacent_large_revisions_distinct() {
    let (mut session, mut params) = fixture();
    let current = 9_007_199_254_740_996;
    session.revision = current;
    let before = session.snapshot().unwrap();
    let history = (session.undo.len(), session.redo.len());
    for token in ["9007199254740995e0", "9007199254740995.0", "9007199254740996e0", "9007199254740992.0"] {
        params["expected_revision"] = serde_json::from_str(token).unwrap();
        assert!(matches!(session.execute(PLAN, &params), Err(CommandError::InvalidParams(_))), "{token}");
    }
    for token in ["9007199254740995", "9007199254740991e0"] {
        params["expected_revision"] = serde_json::from_str(token).unwrap();
        assert!(matches!(session.execute(PLAN, &params), Err(CommandError::StaleRevision { current: r }) if r == current), "{token}");
    }
    params["expected_revision"] = serde_json::from_str("9007199254740996").unwrap();
    assert_eq!(session.execute(PLAN, &params).unwrap()["revision"], current);
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), (current, history.0, history.1));
}

/// Verifies planning is read-only and placement produces one DRC-clean native track at the
/// requested gap that round-trips through persistence and reverses cleanly in one undo/redo step.
#[test]
fn straight_edge_route_preserves_gap_with_drc_and_one_undo() {
    let (mut session, params) = fixture();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let plan = session.execute(PLAN, &params).unwrap();
    let leg = &plan["edge_route_plan"];
    assert_eq!(leg["offset_nm"], 500_000);
    assert_eq!(leg["achieved_offset_nm"].as_f64(), Some(500_000.));
    let placement = &leg["placement"];
    assert_eq!(placement["points"], json!([p(-10_000_000, -19_400_000), p(0, -19_400_000)]));
    assert_eq!(placement["replacements"], json!([]));
    assert_eq!(placement["endpoint_contacts"], json!(true));
    assert_eq!(session.apply(PLAN, &params).unwrap(), rev);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

    session.apply(ADD_TRACKS, placement).unwrap();
    let track = &view(&session).tracks()[0];
    assert_eq!((track.start, track.end, track.width_nm), (p(-10_000_000, -19_400_000), p(0, -19_400_000), 200_000));
    assert_eq!(track.start.y_nm + 20_000_000 - track.width_nm / 2, 500_000);
    let report = view(&session).check_design(view(&session).effective_rules().values);
    assert!(report.violations.iter().all(|v| !v.items.contains(&track.id.to_string())), "{:?}", report.violations);

    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    session.apply("edit.undo", &json!({})).unwrap();
    assert!(view(&session).tracks().is_empty());
    assert_eq!(view(&session).drawings().len(), 1);
    session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(view(&session).tracks().len(), 1);
}

/// Verifies planning and placement (with or without `endpoint_contacts`) reject clearance
/// violations against existing circular copper without mutating snapshot or history, and place
/// cleanly while leaving clear arcs untouched.
#[test]
fn edge_route_checks_existing_circular_copper_without_editing_it() {
    // The proposed centerline is at -19.4 mm. The nearer arc leaves only 50 µm between copper edges.
    for start_y in [-12_000_000, -19_150_000] {
        let (mut session, mut params) = fixture();
        let arc = json!({"id":Uuid::from_u128(0xa11c),"layer":params["layer"],"width_nm":200_000,"direction":"clockwise",
            "start":p(-5_000_000,start_y),"center":p(-5_000_000,start_y+1_000_000),"end":p(-4_000_000,start_y+1_000_000)});
        let request = json!({"board":params["board"],"arcs":[arc],"expected_revision":session.revision()});
        session.apply(crate::board::arc::SET_ARCS, &request).unwrap();
        params["expected_revision"] = json!(session.revision());
        let arcs = view(&session).arc_tracks().to_vec();
        let before = session.snapshot().unwrap();
        let state = (session.revision(), session.undo.len(), session.redo.len());
        let result = session.execute(PLAN, &params);
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);
        if start_y == -19_150_000 {
            assert!(matches!(result, Err(CommandError::InvalidParams(msg)) if msg.contains("copper clearance")));
            for endpoint_contacts in [false, true] {
                let mut placement = json!({"board":params["board"],"expected_revision":session.revision(),"layer":params["layer"],
                    "width_nm":params["width_nm"],"points":[p(-10_000_000,-19_400_000),p(0,-19_400_000)],"replacements":[]});
                if endpoint_contacts {
                    placement["endpoint_contacts"] = json!(true);
                }
                assert!(matches!(session.apply(ADD_TRACKS, &placement), Err(CommandError::InvalidParams(msg)) if msg.contains("copper clearance")));
                assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
                assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);
            }
        } else {
            session.apply(ADD_TRACKS, &result.unwrap()["edge_route_plan"]["placement"]).unwrap();
            assert_eq!(view(&session).tracks().len(), 1);
            assert_eq!(view(&session).arc_tracks(), arcs);
        }
    }
}

/// Verifies wrong-side placement, insufficient edge clearance, off-edge extents, out-of-range
/// edge indices, and mid-span track obstacles are rejected without mutating the board.
#[test]
fn edge_route_refuses_wrong_side_short_gap_and_obstacle() {
    let (mut session, params) = fixture();
    let initial = encode_documents(session.snapshot().unwrap()).unwrap();
    for (name, value) in [("side", json!("left")), ("offset_nm", json!(0)), ("from", json!(p(-10_000_000, -20_000_001))), ("edge_index", json!(4))] {
        let mut bad = params.clone();
        bad[name] = value;
        assert!(session.execute(PLAN, &bad).is_err(), "{bad}");
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), initial, "{bad}");
    }
    session
        .apply(
            ADD_TRACKS,
            &json!({"layer":params["layer"],"width_nm":200_000,
        "points":[p(-5_000_000,-19_500_000),p(-5_000_000,-19_000_000)],"expected_revision":session.revision()}),
        )
        .unwrap();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut blocked = params;
    blocked["expected_revision"] = json!(session.revision());
    assert!(session.execute(PLAN, &blocked).is_err());
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Verifies cutout edges reject the void side, track width updates the material-side centerline,
/// and a wider track violating via clearance is refused while the narrower width places cleanly.
#[test]
fn edge_route_follows_cutout_material_and_rechecks_width_against_a_via() {
    let (mut session, mut params) = fixture();
    params["drawing"] = json!(outline_square(&mut session, -12, -16, 8));
    params["from"] = json!(p(-11_000_000, -16_000_000));
    params["to"] = json!(p(-5_000_000, -16_000_000));
    params["expected_revision"] = json!(session.revision());
    // The authored right side is inside the hole, unlike the outer contour.
    assert!(session.execute(PLAN, &params).is_err());
    params["side"] = json!("left");
    for width in [200_000, 400_000] {
        params["width_nm"] = json!(width);
        let plan = session.execute(PLAN, &params).unwrap();
        let y = -16_500_000 - width / 2;
        assert_eq!(plan["edge_route_plan"]["placement"]["points"], json!([p(-11_000_000, y), p(-5_000_000, y)]));
        assert_eq!(plan["edge_route_plan"]["achieved_offset_nm"].as_f64(), Some(500_000.));
    }
    // The narrow stroke clears the via by 210 µm; the wide one leaves only 10 µm.
    session
        .apply(
            crate::ADD_VIA,
            &json!({"at":p(-8_000_000,-17_210_000),"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":session.revision()}),
        )
        .unwrap();
    params["expected_revision"] = json!(session.revision());
    assert!(matches!(session.execute(PLAN, &params), Err(CommandError::InvalidParams(msg)) if msg.contains("clearance")));
    params["width_nm"] = json!(200_000);
    let plan = session.execute(PLAN, &params).unwrap();
    session.apply(ADD_TRACKS, &plan["edge_route_plan"]["placement"]).unwrap();
    assert_eq!(view(&session).tracks()[0].start, p(-11_000_000, -16_600_000));
}

/// Verifies outline clearance rejects a straight leg that clips an opposite concave notch wall
/// and accepts a shortened extent that stays clear of the neck.
#[test]
fn edge_route_checks_the_opposite_concave_corner_of_a_narrow_neck() {
    let (mut session, mut params) = fixture();
    // The selected bottom edge is unchanged, but a notch narrows the board to 650 µm.
    let points = [
        (-20_000_000, -20_000_000),
        (20_000_000, -20_000_000),
        (20_000_000, 20_000_000),
        (-4_000_000, 20_000_000),
        (-4_000_000, -19_350_000),
        (-6_000_000, -19_350_000),
        (-6_000_000, 20_000_000),
        (-20_000_000, 20_000_000),
    ]
    .map(|(x, y)| p(x, y));
    session.apply(SET_DRAWING, &json!({"drawing":params["drawing"],"closed":true,"points":points,"expected_revision":session.revision()})).unwrap();
    params["expected_revision"] = json!(session.revision());
    assert!(matches!(session.execute(PLAN, &params), Err(CommandError::InvalidParams(msg)) if msg.contains("Board Outline")));
    params["to"] = json!(p(-7_000_000, -20_000_000));
    assert!(session.execute(PLAN, &params).is_ok());
}

/// Verifies planning rejects a stale revision, an open outline drawing, and a moved guide, and
/// that a previously generated placement payload is refused once its revision is stale, without
/// placing any tracks.
#[test]
fn edge_route_refuses_open_moved_or_stale_guide_without_editing() {
    let (mut session, mut params) = fixture();
    let plan = session.execute(PLAN, &params).unwrap();
    let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    session
        .apply(
            ADD_DRAWING,
            &json!({"layer":layer,"closed":false,"points":[p(-10_000_000,-20_000_000),p(0,-20_000_000)],
        "expected_revision":session.revision()}),
        )
        .unwrap();
    assert!(matches!(session.execute(PLAN, &params), Err(CommandError::StaleRevision { .. })));
    assert!(matches!(session.apply(ADD_TRACKS, &plan["edge_route_plan"]["placement"]), Err(CommandError::StaleRevision { .. })));
    let original = params["drawing"].clone();
    let open = view(&session).drawings().into_iter().find(|path| !path.closed).unwrap();
    params["drawing"] = json!(open.id);
    params["expected_revision"] = json!(session.revision());
    assert!(session.execute(PLAN, &params).is_err());
    session.apply(SET_DRAWING,&json!({"drawing":original,"closed":true,"points":[p(-20_000_000,-21_000_000),p(20_000_000,-21_000_000),p(20_000_000,20_000_000),p(-20_000_000,20_000_000)],
        "expected_revision":session.revision()})).unwrap();
    params["drawing"] = original;
    params["expected_revision"] = json!(session.revision());
    assert!(session.execute(PLAN, &params).is_err());
    assert!(view(&session).tracks().is_empty());
}

/// An inset span on a coprime slope remains placeable; dropping a partial check changes nothing.
#[test]
fn coprime_edge_inset_prepares_read_only_and_places() {
    let (mut s, mut params) = fixture();
    let drawing = &params["drawing"];
    s.apply(
        SET_DRAWING,
        &json!({"drawing":drawing,"closed":true,"points":[p(0,0),p(10_000_000,5_773_503),p(0,20_000_000)],"expected_revision":s.revision()}),
    )
    .unwrap();
    params["from"] = json!(p(1_000_000, 577_350));
    params["to"] = json!(p(9_000_000, 5_196_153));
    let revision = s.revision();
    params["expected_revision"] = json!(revision);
    let snapshot = s.snapshot().unwrap();
    let mut canceled = s.prepare_copper_edit(PLAN, &params).unwrap();
    assert!(!canceled.step(1));
    drop(canceled);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    let mut job = s.prepare_copper_edit(PLAN, &params).unwrap();
    while !job.step(8) {}
    let edit = job.take_result().unwrap().unwrap();
    assert!(!edit.is_effectful());
    let (actual, report) = s.commit_copper_edit_with_report(edit).unwrap();
    assert_eq!(actual, revision);
    let report = report.unwrap();
    assert_eq!(report, s.execute(PLAN, &params).unwrap());
    let plan = &report["edge_route_plan"];
    assert!((500_000. ..500_003.).contains(&plan["achieved_offset_nm"].as_f64().unwrap()));
    s.apply(ADD_TRACKS, &plan["placement"]).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(view(&s).tracks().len(), 1);
}

/// Verifies two distinct grid cells with the same projection along a diagonal edge are rejected
/// in both extent orders without mutating snapshot, revision, or history.
#[test]
fn edge_route_refuses_distinct_cells_at_the_same_projected_position() {
    let (mut session, mut params) = fixture();
    session
        .apply(
            SET_DRAWING,
            &json!({"drawing":params["drawing"],"closed":true,"points":[p(0,0),p(10_000_000,10_000_000),p(0,20_000_000)],
                "expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let (a, b) = (p(5_000_000, 5_000_001), p(5_000_001, 5_000_000));
    for (from, to) in [(a, b), (b, a)] {
        params["from"] = json!(from);
        params["to"] = json!(to);
        params["expected_revision"] = json!(revision);
        assert!(matches!(session.execute(PLAN, &params), Err(CommandError::InvalidParams(msg)) if msg.contains("distinct positions")));
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!((session.revision(), session.undo.len(), session.redo.len()), (revision, history.0, history.1));
    }
}

/// Verifies outward rounding on diagonal and odd-width edges preserves at least the requested gap
/// and reversing `from`/`to` keeps the authored side and achieved offset.
#[test]
fn edge_route_rounding_is_conservative_and_reversed_extents_keep_side() {
    let edge = [p(0, 0), p(20_000_000, 10_000_000)];
    let a = p(2_000_000, 1_000_000);
    let b = p(12_000_000, 6_000_000);
    let (points, gap) = parallel_points(edge, [a, b], true, 200_001, 500_000).unwrap();
    assert_eq!(delta(points[0], points[1]), delta(a, b));
    assert!((500_000. ..500_002.).contains(&gap), "{gap}");
    assert_eq!(parallel_points(edge, [b, a], true, 200_001, 500_000).unwrap(), ([points[1], points[0]], gap));
    let (points, gap) = parallel_points([p(0, 0), p(20_000_000, 0)], [p(0, 0), p(10_000_000, 0)], true, 200_001, 500_000).unwrap();
    assert_eq!((points[0].y_nm, gap), (-600_001, 500_000.5));
    let (points, gap) = parallel_points([p(0, 0), p(20_000_000, 0)], [p(0, 0), p(10_000_000, 0)], false, 200_001, 500_000).unwrap();
    assert_eq!((points[0].y_nm, gap), (600_001, 500_000.5));
}

/// Verifies an edge-boundary extent cell under outward diagonal rounding plans read-only in both
/// directions and places a DRC-clean undoable track.
#[test]
fn edge_route_boundary_cell_under_rounding_plans_and_places() {
    let (mut session, mut params) = fixture();
    session
        .apply(
            SET_DRAWING,
            &json!({
                "drawing": params["drawing"],
                "closed": true,
                "points": [p(0, 0), p(10_000_000, 10_000_000), p(-190_000_000, 210_000_000), p(-200_000_000, 200_000_000)],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    params["edge_index"] = json!(0);
    params["from"] = json!(p(5_000_001, 5_000_000));
    params["to"] = json!(p(8_000_000, 8_000_000));
    params["side"] = json!("right");
    params["width_nm"] = json!(200_000);
    params["offset_nm"] = json!(131_736_323);
    params["expected_revision"] = json!(revision);

    let plan = session.execute(PLAN, &params).unwrap();
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), (revision, history.0, history.1));
    let leg = &plan["edge_route_plan"];
    assert_eq!(leg["offset_nm"], 131_736_323);
    let achieved = leg["achieved_offset_nm"].as_f64().unwrap();
    assert!((131_736_323. ..131_736_324.).contains(&achieved), "{achieved}");
    let placement = &leg["placement"];
    assert_eq!(placement["points"], json!([p(-88_222_359, 98_222_358), p(-85_222_360, 101_222_358)]));

    let mut reversed = params.clone();
    reversed["from"] = params["to"].clone();
    reversed["to"] = params["from"].clone();
    let reversed_plan = session.execute(PLAN, &reversed).unwrap();
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), (revision, history.0, history.1));
    assert_eq!(reversed_plan["edge_route_plan"]["achieved_offset_nm"], leg["achieved_offset_nm"]);
    assert_eq!(reversed_plan["edge_route_plan"]["placement"]["points"], json!([p(-85_222_360, 101_222_358), p(-88_222_359, 98_222_358)]));

    session.apply(ADD_TRACKS, placement).unwrap();
    assert_eq!(session.revision(), revision + 1);
    let tracks = view(&session).tracks();
    assert_eq!(tracks.len(), 1);
    let track = &tracks[0];
    assert_eq!((track.start, track.end, track.width_nm), (p(-88_222_359, 98_222_358), p(-85_222_360, 101_222_358), 200_000));
    let report = view(&session).check_design(view(&session).effective_rules().values);
    assert!(report.violations.iter().all(|v| !v.items.contains(&track.id.to_string())), "{:?}", report.violations);
    session.apply("edit.undo", &json!({})).unwrap();
    assert!(view(&session).tracks().is_empty());
}

/// Verifies the closing edge of a closed outline plans on the authored side, while zero-length
/// extents, out-of-segment points, and non-outline closed drawings are rejected with no edits.
#[test]
fn edge_route_supports_closing_edge_and_refuses_degenerate_or_outside_extents() {
    let (mut session, params) = fixture();
    let before = session.snapshot().unwrap();
    let state = (session.revision(), session.undo.len(), session.redo.len());
    // Edge 3 is the closing edge from (-20, 20) to (-20, -20) mm; right normal points inward (+X).
    let mut closing = params.clone();
    closing["edge_index"] = json!(3);
    closing["from"] = json!(p(-20_000_000, 10_000_000));
    closing["to"] = json!(p(-20_000_000, -10_000_000));
    let plan = session.execute(PLAN, &closing).unwrap();
    assert_eq!(plan["edge_route_plan"]["placement"]["points"], json!([p(-19_400_000, 10_000_000), p(-19_400_000, -10_000_000)]));

    // Zero-length extents (from == to) and collinear points outside the segment are refused.
    let mut zero = params.clone();
    zero["to"] = zero["from"].clone();
    assert!(session.execute(PLAN, &zero).is_err());

    let mut outside = params.clone();
    outside["from"] = json!(p(-21_000_000, -20_000_000));
    assert!(session.execute(PLAN, &outside).is_err());
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);

    // A closed drawing on a non-outline layer cannot serve as a board-edge guide.
    let silk = view(&session).layers().into_iter().find(|l| l.purpose == LayerPurpose::Silkscreen).unwrap().id;
    session
        .apply(
            ADD_DRAWING,
            &json!({"layer":silk,"closed":true,"stroke_nm":150_000,
                "points":[p(-10_000_000,-10_000_000),p(10_000_000,-10_000_000),p(10_000_000,10_000_000)],
                "expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    let state = (session.revision(), session.undo.len(), session.redo.len());
    let non_outline = view(&session).drawings().into_iter().find(|d| d.layer == silk).unwrap();
    let mut wrong_layer = params;
    wrong_layer["drawing"] = json!(non_outline.id);
    wrong_layer["from"] = json!(p(-5_000_000, -10_000_000));
    wrong_layer["to"] = json!(p(5_000_000, -10_000_000));
    wrong_layer["expected_revision"] = json!(session.revision());
    assert!(matches!(session.execute(PLAN, &wrong_layer), Err(CommandError::InvalidParams(msg)) if msg.contains("Board Outline layer")));
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);
    assert!(view(&session).tracks().is_empty());
}

/// Verifies symmetric endpoint contact succeeds in both directions for planning and `endpoint_contacts`
/// placement while ordinary `ADD_TRACKS` keeps its pickup-only rule (accepting contact at `points[0]`
/// and refusing contact at the route's far end), and verifies mid-span blockers (unrelated or
/// same-island), front-layer clearance misses even with a back-layer stub, and conflicting endpoint
/// nets are all rejected without mutating snapshot, revision, or history.
#[test]
fn edge_route_endpoint_contact_is_symmetric_and_blocks_mid_span_or_conflicting_copper() {
    let (mut session, params) = fixture();
    let [front, back] = copper_layers(&session)[..] else { panic!("expected front and back layers") };
    assert_eq!(params["layer"], json!(front));
    let forward_points = [p(-10_000_000, -19_400_000), p(0, -19_400_000)];
    let reversed_points = [forward_points[1], forward_points[0]];

    let request = |session: &Session, reversed: bool| {
        let mut req = params.clone();
        req["expected_revision"] = json!(session.revision());
        if reversed {
            req["from"] = params["to"].clone();
            req["to"] = params["from"].clone();
        }
        req
    };
    let direct_placement = |session: &Session, reversed: bool, endpoint_contacts: bool| {
        let mut payload = json!({
            "board": params["board"],
            "expected_revision": session.revision(),
            "layer": front,
            "width_nm": 200_000,
            "points": if reversed { reversed_points } else { forward_points },
            "replacements": [],
        });
        if endpoint_contacts {
            payload["endpoint_contacts"] = json!(true);
        }
        payload
    };

    // Single stub at (0, -19.4) -> (0, -18) mm meets the proposed end on front copper.
    // Both forward and reversed traversals must plan and place identically, while ordinary
    // compound routing without `endpoint_contacts` keeps its existing pickup-only rule.
    session
        .apply(
            ADD_TRACKS,
            &json!({"layer":front,"width_nm":200_000,"points":[p(0,-19_400_000),p(0,-18_000_000)],"expected_revision":session.revision()}),
        )
        .unwrap();
    let stub_bytes = encode_documents(session.snapshot().unwrap()).unwrap();
    for (reversed, expected_points) in [(false, forward_points), (true, reversed_points)] {
        let before_plan_rev = session.revision();
        let req = request(&session, reversed);
        let plan = session.execute(PLAN, &req).unwrap();
        assert_eq!(session.revision(), before_plan_rev);
        let placement = &plan["edge_route_plan"]["placement"];
        assert_eq!(placement["points"], json!(expected_points));
        assert_eq!(placement["replacements"], json!([]));
        assert_eq!(placement["endpoint_contacts"], json!(true));
        session.apply(ADD_TRACKS, placement).unwrap();
        let added = view(&session).tracks().iter().find(|t| [t.start, t.end] == expected_points).unwrap().clone();
        let report = view(&session).check_design(view(&session).effective_rules().values);
        assert!(report.violations.iter().all(|v| !v.items.contains(&added.id.to_string())), "{:?}", report.violations);
        session.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), stub_bytes);
    }
    let ordinary_forward = direct_placement(&session, false, false);
    assert!(matches!(session.apply(ADD_TRACKS, &ordinary_forward), Err(CommandError::InvalidParams(msg)) if msg.contains("clearance")));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), stub_bytes);
    let ordinary_reversed = direct_placement(&session, true, false);
    session.apply(ADD_TRACKS, &ordinary_reversed).unwrap();
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), stub_bytes);

    // Mid-span blockers stay refused in both directions: first an unrelated track, then a
    // branch connected to the same stub island (proving same-island membership never exempts
    // mid-span crossings).
    for blocker in [
        vec![p(-5_000_000, -19_500_000), p(-5_000_000, -18_000_000)],
        vec![p(0, -18_000_000), p(-5_000_000, -18_000_000), p(-5_000_000, -19_500_000)],
    ] {
        session.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":200_000,"points":blocker,"expected_revision":session.revision()})).unwrap();
        let before = session.snapshot().unwrap();
        let state = (session.revision(), session.undo.len(), session.redo.len());
        for reversed in [false, true] {
            assert!(session.execute(PLAN, &request(&session, reversed)).is_err(), "reversed={reversed}");
            assert!(session.apply(ADD_TRACKS, &direct_placement(&session, reversed, true)).is_err(), "reversed={reversed}");
            assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);
        }
        session.apply("edit.undo", &json!({})).unwrap();
    }

    // Remove the touching stub and test a clearance miss at the endpoint (50 µm copper gap).
    session.apply("edit.undo", &json!({})).unwrap();
    session
        .apply(
            ADD_TRACKS,
            &json!({"layer":front,"width_nm":200_000,"points":[p(0,-19_150_000),p(0,-18_000_000)],"expected_revision":session.revision()}),
        )
        .unwrap();
    // Adding a back-layer stub at the exact endpoint must not exempt the front clearance miss.
    session
        .apply(
            ADD_TRACKS,
            &json!({"layer":back,"width_nm":200_000,"points":[p(0,-19_400_000),p(0,-18_000_000)],"expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    let state = (session.revision(), session.undo.len(), session.redo.len());
    for reversed in [false, true] {
        assert!(session.execute(PLAN, &request(&session, reversed)).is_err(), "miss reversed={reversed}");
        assert!(session.apply(ADD_TRACKS, &direct_placement(&session, reversed, true)).is_err(), "miss reversed={reversed}");
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);
    }
    session.apply("edit.undo", &json!({})).unwrap();
    session.apply("edit.undo", &json!({})).unwrap();

    // Conflicting nets arriving at the two endpoints are refused in both directions.
    let fp = view(&session).footprints().min_by_key(|f| f.position.x_nm).unwrap();
    assert_eq!(fp.pads.len(), 2);
    let (pad_a, pad_b) = (fp.pads[0].center, fp.pads[1].center);
    session
        .apply(
            ADD_TRACKS,
            &json!({"layer":front,"width_nm":200_000,
                "points":[pad_a,p(pad_a.x_nm,6_000_000),p(-10_000_000,6_000_000),p(-10_000_000,-19_400_000)],
                "expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(
            ADD_TRACKS,
            &json!({"layer":front,"width_nm":200_000,
                "points":[pad_b,p(pad_b.x_nm,-10_000_000),p(0,-10_000_000),p(0,-19_400_000)],
                "expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    let state = (session.revision(), session.undo.len(), session.redo.len());
    for reversed in [false, true] {
        assert!(session.execute(PLAN, &request(&session, reversed)).is_err(), "conflict reversed={reversed}");
        assert!(session.apply(ADD_TRACKS, &direct_placement(&session, reversed, true)).is_err(), "conflict reversed={reversed}");
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);
    }
}

/// An arc can meet the chosen endpoint and return to the middle of the very same leg.
/// A straight source track can likewise double back along the proposed centerline.
#[test]
fn edge_route_endpoint_contact_does_not_excuse_a_returning_source_track() {
    for (center, end, length, blocked) in [
        (p(-2_500_000, -19_400_000), p(-2_500_000, -16_900_000), 10_000_000, false),
        (p(-2_500_000, -19_400_000), p(-5_000_000, -19_400_000), 10_000_000, true),
        // After clearing the joint, the end cap returns to a 195 µm copper gap
        // entirely inside the departure allowance. Exactly 200 µm stays legal.
        (p(-406_025, -19_400_000), p(-500_000, -19_005_000), 10_000_000, true),
        (p(-410_000, -19_400_000), p(-500_000, -19_000_000), 10_000_000, false),
        // The sweep itself approaches again before either far cap does. The
        // 481200 nm circle clears at 540 µm but not at 550 µm along the leg.
        (p(-478_800, -19_448_000), p(-960_000, -19_448_000), 540_000, false),
        (p(-478_800, -19_448_000), p(-960_000, -19_448_000), 550_000, true),
        // A connected clearance interval is still limited to the departure length.
        (p(-300_000, -19_400_000), p(-384_000, -19_112_000), 10_000_000, true),
    ] {
        let (mut session, mut params) = fixture();
        params["from"] = json!(p(-length, -20_000_000));
        let start = p(0, -19_400_000);
        let arc = json!({"id":Uuid::from_u128(0xa22c),"layer":params["layer"],"width_nm":200_000,"direction":"clockwise",
            "start":start,"center":center,"end":end});
        let request = json!({"board":params["board"],"arcs":[arc],"expected_revision":session.revision()});
        session.apply(crate::board::arc::SET_ARCS, &request).unwrap();
        for reversed in [false, true] {
            if reversed {
                let from = params["from"].take();
                params["from"] = params["to"].take();
                params["to"] = from;
            }
            params["expected_revision"] = json!(session.revision());
            let other = p(-length, -19_400_000);
            let points = if reversed { [start, other] } else { [other, start] };
            let placement = json!({"board":params["board"],"expected_revision":session.revision(),"layer":params["layer"],
                "width_nm":200_000,"points":points,"replacements":[],"endpoint_contacts":true});
            let before = session.snapshot().unwrap();
            let state = (session.revision(), session.undo.len(), session.redo.len());
            let plan = session.execute(PLAN, &params);
            assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);
            if blocked {
                assert!(matches!(plan, Err(CommandError::InvalidParams(msg)) if msg.contains("clearance")), "{center:?} {length} {reversed}");
                assert!(matches!(session.apply(ADD_TRACKS, &placement), Err(CommandError::InvalidParams(msg)) if msg.contains("clearance")));
                assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
                assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);
            } else {
                assert_eq!(plan.unwrap()["edge_route_plan"]["placement"], placement);
                session.apply(ADD_TRACKS, &placement).unwrap();
                session.apply("edit.undo", &json!({})).unwrap();
            }
        }
    }
    // A 1 mm inward leg on the same legal 2.5 mm radius quarter-turn ends strictly inside
    // the inner contact circle (1.5 mm from center vs 2.3 mm inner radius) with no return.
    let (mut session, mut params) = fixture();
    let start = p(0, -19_400_000);
    let arc = json!({"id":Uuid::from_u128(0xa22d),"layer":params["layer"],"width_nm":200_000,"direction":"clockwise",
        "start":start,"center":p(-2_500_000,-19_400_000),"end":p(-2_500_000,-16_900_000)});
    session.apply(crate::board::arc::SET_ARCS, &json!({"board":params["board"],"arcs":[arc],"expected_revision":session.revision()})).unwrap();
    for reversed in [false, true] {
        let (from, to) = if reversed { (p(0, -20_000_000), p(-1_000_000, -20_000_000)) } else { (p(-1_000_000, -20_000_000), p(0, -20_000_000)) };
        params["from"] = json!(from);
        params["to"] = json!(to);
        params["expected_revision"] = json!(session.revision());
        let other = p(-1_000_000, -19_400_000);
        let points = if reversed { [start, other] } else { [other, start] };
        let placement = json!({"board":params["board"],"expected_revision":session.revision(),"layer":params["layer"],
            "width_nm":200_000,"points":points,"replacements":[],"endpoint_contacts":true});
        let plan = session.execute(PLAN, &params).unwrap();
        assert_eq!(plan["edge_route_plan"]["placement"], placement);
        session.apply(ADD_TRACKS, &placement).unwrap();
        session.apply("edit.undo", &json!({})).unwrap();
    }

    let (mut session, mut params) = fixture();
    let overlap = json!({"layer":params["layer"],"width_nm":200_000,"points":[p(0,-19_400_000),p(-5_000_000,-19_400_000)],
        "expected_revision":session.revision()});
    session.apply(ADD_TRACKS, &overlap).unwrap();
    params["expected_revision"] = json!(session.revision());
    assert!(session.execute(PLAN, &params).is_err());
}

/// Verifies planning and placement reject arcs returning across a clearance envelope or inner disk
/// in both traversal directions and across leg lengths without mutating snapshot, revision, or history.
#[test]
fn edge_route_rejects_detached_arc_contact_regardless_of_leg_length() {
    // A 1.1 mm clearance envelope hides the return of the 250 µm semicircle.
    // Moving both caps of the smaller arc 32 nm off the leg leaves a real
    // ~0.005118 nm gap across the inner disk, independent of the clear tail.
    let joint = p(0, -19_400_000);
    for (arc_start, center, end, length) in [
        (joint, p(-250_000, -19_400_000), p(-500_000, -19_400_000), 10_000_000),
        (p(0, -19_400_032), p(-200_000, -19_400_000), p(-400_000, -19_400_032), 3_000_000),
        (p(0, -19_400_032), p(-200_000, -19_400_000), p(-400_000, -19_400_032), 10_000_000),
    ] {
        let (mut session, mut params) = fixture();
        let rules = crate::board::drc::Rules { clearance_nm: 1_100_000, ..crate::board::drc::Rules::default() };
        session.apply(crate::SET_RULES, &json!({"board":params["board"],"rules":rules,"expected_revision":session.revision()})).unwrap();
        let arc = json!({"id":Uuid::from_u128(0xa180),"layer":params["layer"],"width_nm":200_000,"direction":"clockwise",
            "start":arc_start,"center":center,"end":end});
        session.apply(crate::board::arc::SET_ARCS, &json!({"board":params["board"],"arcs":[arc],"expected_revision":session.revision()})).unwrap();
        let before = session.snapshot().unwrap();
        let state = (session.revision(), session.undo.len(), session.redo.len());
        params["expected_revision"] = json!(session.revision());
        for reversed in [false, true] {
            let (from, to) = if reversed { (0, -length) } else { (-length, 0) };
            params["from"] = json!(p(from, -20_000_000));
            params["to"] = json!(p(to, -20_000_000));
            let other = p(-length, -19_400_000);
            let points = if reversed { [joint, other] } else { [other, joint] };
            let placement = json!({"board":params["board"],"expected_revision":session.revision(),"layer":params["layer"],
                "width_nm":200_000,"points":points,"replacements":[],"endpoint_contacts":true});
            assert!(
                matches!(session.execute(PLAN, &params), Err(CommandError::InvalidParams(msg)) if msg.contains("clearance")),
                "plan {center:?} {length} reversed={reversed}"
            );
            assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);
            assert!(
                matches!(session.apply(ADD_TRACKS, &placement), Err(CommandError::InvalidParams(msg)) if msg.contains("clearance")),
                "place {center:?} {length} reversed={reversed}"
            );
            assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);
        }
    }
}

/// Verifies planning and placement reject short returning arcs and collinear overlapping stacks
/// inside the departure envelope in both directions without mutating state, while accepting an
/// end-to-end collinear continuation.
#[test]
fn edge_route_rejects_short_arc_return_and_short_collinear_stack_inside_departure_envelope() {
    // Short 270-degree arc returning within the departure envelope on a 480 µm leg.
    let (mut session, mut params) = fixture();
    params["width_nm"] = json!(150_000);
    params["from"] = json!(p(-480_000, -20_000_000));
    params["to"] = json!(p(0, -20_000_000));
    let arc_start = p(0, -19_425_000);
    let arc = json!({"id":Uuid::from_u128(0xa270),"layer":params["layer"],"width_nm":150_000,"direction":"clockwise",
        "start":arc_start,"center":p(-160_000,-19_425_000),"end":p(-160_000,-19_585_000)});
    session.apply(crate::board::arc::SET_ARCS, &json!({"board":params["board"],"arcs":[arc],"expected_revision":session.revision()})).unwrap();
    let before = session.snapshot().unwrap();
    let state = (session.revision(), session.undo.len(), session.redo.len());
    for reversed in [false, true] {
        let mut req = params.clone();
        if reversed {
            req["from"] = json!(p(0, -20_000_000));
            req["to"] = json!(p(-480_000, -20_000_000));
        }
        req["expected_revision"] = json!(session.revision());
        let other = p(-480_000, -19_425_000);
        let points = if reversed { [arc_start, other] } else { [other, arc_start] };
        let placement = json!({"board":params["board"],"expected_revision":session.revision(),"layer":params["layer"],
            "width_nm":150_000,"points":points,"replacements":[],"endpoint_contacts":true});
        assert!(
            matches!(session.execute(PLAN, &req), Err(CommandError::InvalidParams(msg)) if msg.contains("clearance")),
            "short arc reversed={reversed}"
        );
        assert!(
            matches!(session.apply(ADD_TRACKS, &placement), Err(CommandError::InvalidParams(msg)) if msg.contains("clearance")),
            "short arc place reversed={reversed}"
        );
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);
    }

    // Short 500 µm stacked straight stroke inside the 400*sqrt(2) µm departure envelope.
    let (mut session, mut params) = fixture();
    let existing = json!({"layer":params["layer"],"width_nm":200_000,"points":[p(-5_000_000,-19_400_000),p(0,-19_400_000)],
        "expected_revision":session.revision()});
    session.apply(ADD_TRACKS, &existing).unwrap();
    let before = session.snapshot().unwrap();
    let state = (session.revision(), session.undo.len(), session.redo.len());
    for reversed in [false, true] {
        let (from, to) = if reversed { (p(0, -20_000_000), p(-500_000, -20_000_000)) } else { (p(-500_000, -20_000_000), p(0, -20_000_000)) };
        params["from"] = json!(from);
        params["to"] = json!(to);
        params["expected_revision"] = json!(session.revision());
        let points = if reversed { [p(0, -19_400_000), p(-500_000, -19_400_000)] } else { [p(-500_000, -19_400_000), p(0, -19_400_000)] };
        let placement = json!({"board":params["board"],"expected_revision":session.revision(),"layer":params["layer"],
            "width_nm":200_000,"points":points,"replacements":[],"endpoint_contacts":true});
        assert!(
            matches!(session.execute(PLAN, &params), Err(CommandError::InvalidParams(msg)) if msg.contains("clearance")),
            "short stack reversed={reversed}"
        );
        assert!(
            matches!(session.apply(ADD_TRACKS, &placement), Err(CommandError::InvalidParams(msg)) if msg.contains("clearance")),
            "short stack place reversed={reversed}"
        );
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state);
    }

    // End-to-end collinear continuation from x=0 to x=500 µm remains legal.
    params["from"] = json!(p(0, -20_000_000));
    params["to"] = json!(p(500_000, -20_000_000));
    params["expected_revision"] = json!(session.revision());
    let plan = session.execute(PLAN, &params).unwrap();
    session.apply(ADD_TRACKS, &plan["edge_route_plan"]["placement"]).unwrap();
}

/// Verifies `ADD_TRACKS` with `endpoint_contacts: true` rejects multi-segment paths, missing or
/// non-empty replacements, via moves, missing revision or width, layer changes, corner rounding,
/// segment widths, same-net merge, and loop removal without mutating snapshot, revision, or
/// history, and confirms `endpoint_contacts` is excluded from `pcb.route_circular_guide`'s prefix schema.
#[test]
fn edge_route_endpoint_contacts_guard_rejects_broad_add_tracks_forms() {
    let (mut session, params) = fixture();
    let [front, back] = copper_layers(&session)[..] else { panic!("expected front and back layers") };
    // Add one existing track and one via so non-empty displacement mutations reference real IDs.
    session
        .apply(
            ADD_TRACKS,
            &json!({"layer":front,"width_nm":200_000,"points":[p(10_000_000,-15_000_000),p(12_000_000,-15_000_000)],
                "expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(
            crate::ADD_VIA,
            &json!({"at":p(10_000_000,-10_000_000),"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":session.revision()}),
        )
        .unwrap();
    let existing = view(&session).tracks()[0].id;
    let via = view(&session).vias()[0].id;
    let base = json!({
        "board": params["board"],
        "expected_revision": session.revision(),
        "layer": front,
        "width_nm": 200_000,
        "points": [p(-10_000_000, -19_400_000), p(0, -19_400_000)],
        "replacements": [],
        "endpoint_contacts": true,
    });
    let before = session.snapshot().unwrap();
    let state = (session.revision(), session.undo.len(), session.redo.len());
    let mut check = |label: &str, mutate: &dyn Fn(&mut Value)| {
        let mut bad = base.clone();
        mutate(&mut bad);
        assert!(matches!(session.apply(ADD_TRACKS, &bad), Err(CommandError::InvalidParams(_))), "{label}");
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()), "{label}");
        assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state, "{label}");
    };
    check("three_points", &|v| v["points"] = json!([p(-10_000_000, -19_400_000), p(-5_000_000, -19_400_000), p(0, -19_400_000)]));
    check("missing_replacements", &|v| {
        v.as_object_mut().unwrap().remove("replacements");
    });
    check("nonempty_replacements", &|v| {
        v["replacements"] = json!([{"track": existing, "points": [p(10_000_000, -15_000_000), p(12_000_000, -15_000_000)]}]);
    });
    check("via_moves", &|v| v["via_moves"] = json!([{"via": via, "at": p(11_000_000, -10_000_000)}]));
    check("missing_revision", &|v| {
        v.as_object_mut().unwrap().remove("expected_revision");
    });
    check("missing_width", &|v| {
        v.as_object_mut().unwrap().remove("width_nm");
    });
    check("layer_changes", &|v| v["layer_changes"] = json!([{"at": 1, "layer": back}]));
    check("corner_radius", &|v| v["corner_radius_nm"] = json!(500_000));
    check("segment_widths", &|v| v["segment_widths_nm"] = json!([200_000]));
    check("merge_same_net", &|v| v["merge_same_net"] = json!(true));
    check("remove_loops", &|v| v["remove_loops"] = json!(true));
    // `endpoint_contacts` must not leak into `pcb.route_circular_guide`'s `prefix` schema.
    let guide_schema = crate::command(crate::board::circular_guide::ROUTE_GUIDE).unwrap().to_json();
    assert!(guide_schema["params"]["properties"]["prefix"]["properties"].get("endpoint_contacts").is_none());
}

/// Builds a single-board fixture with a custom concave U-shaped polygon pad at `(0, -19.4) mm`
/// parameterized by notch depth (`inner_y`) and remote-arm face heights (`left_y`, `right_y`).
fn concave_pad_fixture(inner_y: i64, [left_y, right_y]: [i64; 2]) -> Result<(Session, Value), CommandError> {
    use crate::board::{
        definition::PadShape,
        padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
    };
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true}))?;
    session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()}))?;
    session.apply(crate::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()}))?;
    let symbol =
        session.project().and_then(|project| project.symbols().last()).ok_or_else(|| CommandError::NotFound("fixture resistor".into()))?.id();
    // Place resistor-0402 so pad 1 is anchored at (0, -19.4) mm and pad 2 is clear to the right.
    session
        .apply(
            crate::PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":500_000,"y_nm":-19_400_000,"expected_revision":session.revision()}),
        )?;
    let drawing = outline_square(&mut session, -20, -20, 40);
    let params = json!({"board":view(&session).target.board,"expected_revision":session.revision(),"drawing":drawing,"edge_index":0,
        "from":p(-10_000_000,-20_000_000),"to":p(0,-20_000_000),"side":"right","layer":copper_layers(&session)[0],
        "width_nm":200_000,"offset_nm":500_000});
    let footprint = view(&session).footprints().next().ok_or_else(|| CommandError::NotFound("fixture footprint".into()))?.id;
    let u_shape = [
        p(-200_000, -200_000),
        p(200_000, -200_000),
        p(200_000, 1_200_000),
        p(-4_200_000, 1_200_000),
        p(-4_200_000, left_y),
        p(-3_800_000, right_y),
        p(-3_800_000, inner_y),
        p(-200_000, inner_y),
    ];
    let mut properties =
        view(&session).pad_properties(&footprint, "1").ok_or_else(|| CommandError::NotFound("fixture pad 1".into()))?.effective.clone();
    let geometry = LandGeometry {
        width_nm: 4_400_000,
        height_nm: 1_400_000,
        rotation: 0,
        shape: PadShape::Polygon { points: u_shape.into(), stroke_nm: 0 },
        corner_radius_nm: 0,
    };
    properties.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride {
            layer: CopperSelector::Mounting,
            feature: LayerFeature::Shape { land: OffsetLand { geometry, offset: p(0, 0) } },
        }],
        ..PadStack::default()
    }));
    session.apply(SET_PAD_PROPERTIES, &json!({"footprint":footprint,"pad":"1","properties":properties,"expected_revision":session.revision()}))?;

    Ok((session, params))
}

/// Verifies planning and placement accept clear-notch pickups, dual-endpoint contacts, a
/// non-touching near miss whose clearance violation stays connected to the authorized endpoint,
/// and detached faces at or beyond clearance, while rejecting disconnected mid-span crossings,
/// tangencies, and detached clearance misses in both directions without mutating snapshot,
/// revision, or history.
#[test]
fn edge_route_endpoint_contact_rejects_disconnected_mid_span_crossing_of_concave_pad() {
    for (inner_y, arm_y, extent, allowed) in [
        // The remote arm at x=-4 mm is a crossing, a clear-notch pickup, or a second authorized endpoint.
        (800_000, [-200_000; 2], -10_000_000, false),
        (800_000, [-200_000; 2], -2_000_000, true),
        (800_000, [-200_000; 2], -4_000_000, true),
        // The 200 µm clearance envelope bridges this notch, but the 100 µm track radius does not.
        (200_000, [-200_000; 2], -10_000_000, false),
        (200_000, [100_000; 2], -10_000_000, false),
        // Only the left tip of the sloping arm touches at equality. On this leg the floating
        // disk depth rounds below zero, so the exact contact station must survive independently.
        (200_000, [99_999, 150_000], -5_700_000, false),
        (200_000, [100_000, 150_000], -5_700_000, false),
        (200_000, [100_001, 150_000], -5_700_000, true),
        // A detached face at exactly the required clearance is legal, unlike actual copper tangency.
        (800_000, [299_999; 2], -10_000_000, false),
        (800_000, [300_000; 2], -10_000_000, true),
        (800_000, [300_001; 2], -10_000_000, true),
        (800_000, [299_999, 350_000], -5_700_000, false),
        (800_000, [300_000, 350_000], -5_700_000, true),
        (800_000, [300_001, 350_000], -5_700_000, true),
    ] {
        let (mut session, mut req) = concave_pad_fixture(inner_y, arm_y).unwrap();
        for reversed in [false, true] {
            let case = format!("inner_y={inner_y} arm_y={arm_y:?} extent={extent} reversed={reversed}");
            let [from, to] = if reversed { [0, extent] } else { [extent, 0] };
            req["from"] = json!(p(from, -20_000_000));
            req["to"] = json!(p(to, -20_000_000));
            req["expected_revision"] = json!(session.revision());
            let points = [p(from, -19_400_000), p(to, -19_400_000)];
            let placement = json!({"board":req["board"],"expected_revision":session.revision(),"layer":req["layer"],
                "width_nm":200_000,"points":points,"replacements":[],"endpoint_contacts":true});
            let before = session.snapshot().unwrap();
            let state = (session.revision(), session.undo.len(), session.redo.len());
            let plan = session.execute(PLAN, &req);
            assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()), "{case}");
            assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state, "{case}");
            if allowed {
                assert_eq!(plan.unwrap_or_else(|e| panic!("{case}: {e:?}"))["edge_route_plan"]["placement"], placement, "{case}");
                session.apply(ADD_TRACKS, &placement).unwrap_or_else(|e| panic!("{case}: {e:?}"));
                session.apply("edit.undo", &json!({})).unwrap();
            } else {
                assert!(matches!(plan, Err(CommandError::InvalidParams(msg)) if msg.contains("clearance")), "plan: {case}");
                let placed = session.apply(ADD_TRACKS, &placement);
                assert!(matches!(placed, Err(CommandError::InvalidParams(msg)) if msg.contains("clearance")), "place: {case}");
                assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()), "{case}");
                assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state, "{case}");
            }
        }
    }
}

/// Verifies planning (read-only) and undoable placement accept symmetric endpoint contact in both
/// directions for a convex chamfered-rectangle pad and its equivalent zero-stroke polygon land
/// without mutating snapshot, revision, or history during planning.
#[test]
fn edge_route_endpoint_contact_accepts_convex_chamfered_and_equivalent_polygon_land() {
    use crate::board::{
        definition::PadShape,
        padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
    };
    let octagon = [
        p(-120_000, -200_000),
        p(120_000, -200_000),
        p(200_000, -120_000),
        p(200_000, 120_000),
        p(120_000, 200_000),
        p(-120_000, 200_000),
        p(-200_000, 120_000),
        p(-200_000, -120_000),
    ];
    for (encoding, shape) in [
        ("chamfered_rectangle", PadShape::ChamferedRectangle { rounding_ppm: 0, chamfer_ppm: 200_000, chamfered: [true; 4], offset_nm: 0 }),
        ("polygon", PadShape::Polygon { points: octagon.into(), stroke_nm: 0 }),
    ] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        session.apply(crate::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let symbol = session.project().unwrap().symbols().last().unwrap().id();
        session
            .apply(
                crate::PLACE_FOOTPRINT,
                &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":500_000,"y_nm":-19_400_000,"expected_revision":session.revision()}),
            )
            .unwrap();
        let drawing = outline_square(&mut session, -20, -20, 40);
        let footprint = view(&session).footprints().next().unwrap().id;
        let mut properties = view(&session).pad_properties(&footprint, "1").unwrap().effective.clone();
        let geometry = LandGeometry { width_nm: 400_000, height_nm: 400_000, rotation: 0, shape, corner_radius_nm: 0 };
        properties.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride {
                layer: CopperSelector::Mounting,
                feature: LayerFeature::Shape { land: OffsetLand { geometry, offset: p(0, 0) } },
            }],
            ..PadStack::default()
        }));
        session
            .apply(SET_PAD_PROPERTIES, &json!({"footprint":footprint,"pad":"1","properties":properties,"expected_revision":session.revision()}))
            .unwrap();
        let board = view(&session).target.board;
        let layer = copper_layers(&session)[0];
        for reversed in [false, true] {
            let case = format!("encoding={encoding} reversed={reversed}");
            let [from, to] = if reversed { [0, -10_000_000] } else { [-10_000_000, 0] };
            let req = json!({"board":board,"expected_revision":session.revision(),"drawing":drawing,"edge_index":0,
                "from":p(from,-20_000_000),"to":p(to,-20_000_000),"side":"right","layer":layer,
                "width_nm":200_000,"offset_nm":500_000});
            let points = [p(from, -19_400_000), p(to, -19_400_000)];
            let placement = json!({"board":board,"expected_revision":session.revision(),"layer":layer,
                "width_nm":200_000,"points":points,"replacements":[],"endpoint_contacts":true});
            let before = session.snapshot().unwrap();
            let state = (session.revision(), session.undo.len(), session.redo.len());
            let plan = session.execute(PLAN, &req).unwrap_or_else(|e| panic!("{case}: {e:?}"));
            assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()), "{case}");
            assert_eq!((session.revision(), session.undo.len(), session.redo.len()), state, "{case}");
            assert_eq!(plan["edge_route_plan"]["placement"], placement, "{case}");
            session.apply(ADD_TRACKS, &placement).unwrap_or_else(|e| panic!("{case}: {e:?}"));
            session.apply("edit.undo", &json!({})).unwrap();
        }
    }
}
