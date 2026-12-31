use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, REMOVE_STITCH_GROUP, SessionScope,
    board::{
        arc::{ArcTrack, Direction, SET_ARCS},
        drc::Kind,
        fill::worker,
        setup::{BaseMetal, BoardSetup, LayerPurpose},
        stitch::verify::Planner,
        teardrop::{EDIT_TEARDROPS, Length, Parameters as TeardropParameters, Record as TeardropRecord, UNSUPPORTED as TEARDROP_UNSUPPORTED},
        track::tests::view,
        zones::{ADD_ZONE, Options as ZoneOptions},
    },
    nets::{CREATE_PAIR, PROMOTE},
    persistence::{decode_documents, encode_documents},
};
use std::collections::BTreeMap;

fn pt(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn rect_mm(x0: i64, y0: i64, x1: i64, y1: i64) -> Vec<Point> {
    [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|[x, y]| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 }).to_vec()
}

struct FenceFixture {
    session: Session,
    copper: Vec<Uuid>,
    gnd_net: Uuid,
    gnd_target: Value,
    sig_p_net: Uuid,
    sig_p_target: Value,
    sig_n_net: Uuid,
    sig_n_target: Value,
    other_target: Value,
}

/// 2-layer board with four distinct promoted active nets (GND, SIG_P, SIG_N, OTHER),
/// footprints tucked along y = 20 mm well clear of the [-6..16 mm, -4..10 mm] routing corridor,
/// and a closed outline [-10..30 mm, -10..30 mm].
fn fence_fixture(copper_layers_count: u8) -> FenceFixture {
    fence_fixture_with_outline(copper_layers_count, rect_mm(-10, -10, 30, 30))
}

fn fence_fixture_with_outline(copper_layers_count: u8, points: Vec<Point>) -> FenceFixture {
    fence_fixture_with_setup(json!({"copper_layers":copper_layers_count}), points)
}

/// The same nets, footprints and outline on the board that `setup` initializes.
fn fence_fixture_with_setup(mut setup: Value, points: Vec<Point>) -> FenceFixture {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    setup["expected_revision"] = json!(s.revision());
    s.apply(INITIALIZE_BOARD_SETUP, &setup).unwrap();
    // 8 resistors (4 pairs -> 4 nets) placed along y = 20 mm.
    for i in 0..8i64 {
        let x = (-6 + i * 4) * 1_000_000;
        let y = 20_000_000;
        s.apply("schematic.place_symbol", &json!({"definition":"resistor","x_nm":x,"y_nm":y,"expected_revision":s.revision()})).unwrap();
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        s.apply(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":y,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let symbols: Vec<_> = s.project().unwrap().symbols().iter().map(|sym| sym.id()).collect();
    for pair in symbols.as_chunks::<2>().0 {
        s.apply(
            "schematic.connect_pins",
            &json!({"from":{"symbol":pair[0],"terminal":"1"},"to":{"symbol":pair[1],"terminal":"1"},"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    s.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    let layers = view(&s).layers();
    let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let copper: Vec<_> = view(&s).setup().unwrap().copper_stack().map(|c| c.layer).collect();
    s.apply(ADD_DRAWING, &json!({"layer":outline,"points":points,"closed":true,"expected_revision":s.revision()})).unwrap();

    let fps: Vec<_> = view(&s).footprints().map(|fp| fp.id.clone()).collect();
    let mut promote_net = |index: usize| -> (Uuid, Value) {
        s.apply(PROMOTE, &json!({"anchor":{"symbol":symbols[index],"terminal":"1"},"expected_revision":s.revision()})).unwrap();
        let derived = view(&s).net_class_target_for_copper(&format!("{}:1", fps[index])).unwrap().unwrap();
        let project = s.project().unwrap();
        let (_, id) = project.with_promoted_net(&derived).unwrap();
        let persistent =
            serde_json::to_value(crate::nets::ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: id }).unwrap();
        (id, persistent)
    };
    let (gnd_net, gnd_target) = promote_net(0);
    let (sig_p_net, sig_p_target) = promote_net(2);
    let (sig_n_net, sig_n_target) = promote_net(4);
    let (_other_net, other_target) = promote_net(6);
    FenceFixture { session: s, copper, gnd_net, gnd_target, sig_p_net, sig_p_target, sig_n_net, sig_n_target, other_target }
}

fn pad_center(s: &Session, footprint_id: &str, pad_number: &str) -> Point {
    view(s).footprints().find(|fp| fp.id == footprint_id).unwrap().pads.into_iter().find(|pad| pad.number == pad_number).unwrap().center
}

/// Add a straight track segment (150 um width) and return its new UUID.
fn add_track(s: &mut Session, layer: Uuid, start: Point, end: Point) -> Uuid {
    let before: BTreeSet<_> = view(s).tracks().iter().map(|t| t.id).collect();
    s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":150_000,"points":[start, end],"expected_revision":s.revision()})).unwrap();
    view(s).tracks().iter().find(|t| !before.contains(&t.id)).unwrap().id
}

/// Place a via with an explicit net assignment and return its UUID.
fn add_net_via(s: &mut Session, at: Point, target: &Value) -> Uuid {
    let before: BTreeSet<_> = view(s).vias().iter().map(|v| v.id).collect();
    s.apply(ADD_VIA, &json!({"at":at,"target":target,"via_diameter_nm":400_000,"via_drill_nm":200_000,"expected_revision":s.revision()})).unwrap();
    view(s).vias().iter().find(|v| !before.contains(&v.id)).unwrap().id
}

fn fence(s: &mut Session, extra: Value) -> Result<Value, CommandError> {
    let mut params = json!({
        "board": view(s).target.board,
        "expected_revision": s.revision(),
        "offset_nm": 500_000,
        "pitch_nm": 1_000_000,
        "via_diameter_nm": 400_000,
        "via_drill_nm": 200_000,
        "group": Uuid::from_u128(0x00fe_0ce1),
    });
    for (k, v) in extra.as_object().unwrap() {
        params[k] = v.clone();
    }
    s.execute(FENCE_ROUTE, &params)
}

// Compare every finding, not the snapshot-specific class-rule index of copper objects.
fn findings(s: &Session) -> Vec<crate::board::drc::Violation> {
    let report = view(s).check_design(view(s).effective_rules().values);
    assert_eq!(report.total, report.violations.len());
    report.violations
}

/// Connect the entire fence corridor to the two top-side GND pads at y = 20 mm.
fn reference_plane(fx: &mut FenceFixture) {
    fx.session
        .apply(
            ADD_ZONE,
            &json!({
                "layer": fx.copper[0],
                "target": fx.gnd_target,
                "points": rect_mm(-8, -6, 18, 23),
                "options": ZoneOptions::default(),
                "expected_revision": fx.session.revision(),
            }),
        )
        .unwrap();
}

#[test]
fn floating_fence_sites_are_skipped_without_editing() {
    let mut fx = fence_fixture(2);
    add_net_via(&mut fx.session, pt(-5_000_000, 0), &fx.sig_p_target);
    add_track(&mut fx.session, fx.copper[0], pt(-5_000_000, 0), pt(0, 0));
    let leg = add_track(&mut fx.session, fx.copper[0], pt(0, 0), pt(3_000_000, 0));
    let baseline = findings(&fx.session);
    let before = fx.session.snapshot().unwrap();
    let result = fence(&mut fx.session, json!({"target": fx.gnd_target, "tracks": [leg]})).unwrap();
    assert_eq!(result["fence"]["placed"], 0);
    assert_eq!(result["fence"]["net"], json!(fx.gnd_net));
    let skipped = result["fence"]["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 8);
    assert!(skipped.iter().all(|site| site["rule"] == json!(Kind::Unconnected)));
    assert!(Arc::ptr_eq(&before, &fx.session.snapshot().unwrap()));
    assert_eq!(findings(&fx.session), baseline);
}

/// Core done test: 0.5 mm offset, 1.0 mm pitch along an L-shaped routed track places exact rows
/// within 1 nm of analytical coordinates, passes DRC cleanly, preserves hand-placed vias,
/// undoes in one step, and removes cleanly as one stitch group.
#[test]
fn l_track_half_mm_offset_one_mm_pitch_places_exact_rows_and_single_undo() {
    let mut fx = fence_fixture(2);
    // Feed SIG_P from an anchor via at (-5, 0) well clear of the fenced L-route (0,0)-(3,0)-(3,3).
    let anchor_via = add_net_via(&mut fx.session, pt(-5_000_000, 0), &fx.sig_p_target);
    let _feeder = add_track(&mut fx.session, fx.copper[0], pt(-5_000_000, 0), pt(0, 0));
    let leg1 = add_track(&mut fx.session, fx.copper[0], pt(0, 0), pt(3_000_000, 0));
    let leg2 = add_track(&mut fx.session, fx.copper[0], pt(3_000_000, 0), pt(3_000_000, 3_000_000));
    // Also place an unrelated hand-placed GND via far from the fence.
    let manual_via = add_net_via(&mut fx.session, pt(15_000_000, 0), &fx.gnd_target);

    reference_plane(&mut fx);
    let baseline = findings(&fx.session);
    let before_rev = fx.session.revision();
    let group = Uuid::from_u128(0x00fe_0ce1);

    let result = fence(&mut fx.session, json!({"target": fx.gnd_target, "tracks": [leg1, leg2], "group": group})).unwrap();
    let report = &result["fence"];
    assert_eq!(fx.session.revision(), before_rev + 1);
    assert_eq!(result["revision"], fx.session.revision());
    assert_eq!(report["dry_run"], false);
    assert_eq!(report["sides"], "both");
    assert_eq!(report["net"], json!(fx.gnd_net));
    assert_eq!(report["group"], json!(group));
    assert_eq!(report["sites"], 13);
    assert_eq!(report["occupied"], 0);
    assert_eq!(report["placed"], 13);
    assert_eq!(report["skipped"].as_array().unwrap().len(), 0);

    // Exact expected positions: left (outer) row first, then right (inner) row.
    let expected = [
        // Left (outside of 90° right turn, -500_000)
        pt(0, -500_000),
        pt(1_000_000, -500_000),
        pt(2_000_000, -500_000),
        pt(3_000_000, -500_000),
        pt(3_500_000, 214_602),
        pt(3_500_000, 1_214_602),
        pt(3_500_000, 2_214_602),
        // Right (inside of 90° right turn, +500_000)
        pt(0, 500_000),
        pt(1_000_000, 500_000),
        pt(2_000_000, 500_000),
        pt(2_500_000, 1_000_000),
        pt(2_500_000, 2_000_000),
        pt(2_500_000, 3_000_000),
    ];
    let reported_vias = report["vias"].as_array().unwrap();
    assert_eq!(reported_vias.len(), expected.len());
    for (entry, want) in reported_vias.iter().zip(expected) {
        let got: Point = serde_json::from_value(entry["at"].clone()).unwrap();
        assert!(got.x_nm.abs_diff(want.x_nm) <= 1 && got.y_nm.abs_diff(want.y_nm) <= 1, "site {got:?} differed from {want:?} by more than 1 nm");
    }

    // Every placed via is an ordinary grouped via on GND; DRC stays unchanged.
    let grouped: Vec<_> = view(&fx.session).vias().iter().filter(|v| v.stitch_group == Some(group)).collect();
    assert_eq!(grouped.len(), 13);
    assert!(grouped.iter().all(|v| v.net_assignment.is_some_and(|a| a.net == fx.gnd_net) && !v.locked));
    assert_eq!(findings(&fx.session), baseline);

    // Single atomic undo removes all 13 fence vias and keeps manual/anchor vias intact.
    fx.session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&fx.session).vias().len(), 2);
    assert!(view(&fx.session).vias().iter().any(|v| v.id == manual_via));
    assert!(view(&fx.session).vias().iter().any(|v| v.id == anchor_via));

    // Redo restores all 13 fence vias; remove_stitch_group removes only the fence group.
    fx.session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(view(&fx.session).vias().len(), 15);
    fx.session
        .apply(REMOVE_STITCH_GROUP, &json!({"board":view(&fx.session).target.board,"expected_revision":fx.session.revision(),"group":group}))
        .unwrap();
    assert_eq!(view(&fx.session).vias().len(), 2);
    assert!(view(&fx.session).vias().iter().any(|v| v.id == manual_via && v.stitch_group.is_none()));
    assert!(view(&fx.session).vias().iter().any(|v| v.id == anchor_via && v.stitch_group.is_none()));
}

/// Single-side selection (`left` / `right`), side-effect-free `dry_run`, occupied site
/// preservation, stale revision refusal, read-only scope refusal, and same-net refusal.
#[test]
fn single_side_dry_run_occupied_and_admission_guards() {
    let mut fx = fence_fixture(2);
    add_net_via(&mut fx.session, pt(-5_000_000, 0), &fx.sig_p_target);
    add_track(&mut fx.session, fx.copper[0], pt(-5_000_000, 0), pt(0, 0));
    let leg = add_track(&mut fx.session, fx.copper[0], pt(0, 0), pt(3_000_000, 0));
    // Pre-place a hand-placed GND via at (1 mm, 0.5 mm) so that station is already occupied.
    let occupied_via = add_net_via(&mut fx.session, pt(1_000_000, 500_000), &fx.gnd_target);

    reference_plane(&mut fx);
    // Same net as fenced signal track is refused.
    assert!(matches!(fence(&mut fx.session, json!({"target": fx.sig_p_target, "tracks": [leg]})), Err(CommandError::InvalidParams(_))));

    // Dry run reports exact sites and occupied count without editing revision or snapshot.
    let before = fx.session.snapshot().unwrap();
    let rev = fx.session.revision();
    let preview = fence(&mut fx.session, json!({"target": fx.gnd_target, "tracks": [leg], "sides": "right", "dry_run": true})).unwrap();
    assert!(Arc::ptr_eq(&before, &fx.session.snapshot().unwrap()));
    assert_eq!(fx.session.revision(), rev);
    assert_eq!(preview["fence"]["dry_run"], true);
    assert_eq!(preview["fence"]["net"], json!(fx.gnd_net));
    assert_eq!(preview["fence"]["sides"], "right");
    assert_eq!(preview["fence"]["sites"], 4);
    assert_eq!(preview["fence"]["occupied"], 1);
    assert_eq!(preview["fence"]["placed"], 3);
    let preview_vias = preview["fence"]["vias"].as_array().unwrap();
    assert_eq!(preview_vias.len(), 3);
    for via in preview_vias {
        assert!(via.get("id").is_none(), "preview must not expose trial via IDs: {via}");
        assert!(via["at"].is_object());
    }

    // Stale revision and read-only scope are refused before any mutation.
    let stale_params = json!({
        "board": view(&fx.session).target.board,
        "expected_revision": rev - 1,
        "target": fx.gnd_target,
        "tracks": [leg],
        "offset_nm": 500_000,
        "pitch_nm": 1_000_000,
        "group": Uuid::from_u128(0x00fe_0ce2),
    });
    assert!(matches!(fx.session.execute(FENCE_ROUTE, &stale_params), Err(CommandError::StaleRevision { .. })));

    let mut ro = Session::with_scope(SessionScope::ReadOnly);
    ro.open_snapshot(before.clone());
    let ro_params = json!({
        "board": view(&ro).target.board,
        "expected_revision": ro.revision(),
        "target": fx.gnd_target,
        "tracks": [leg],
        "offset_nm": 500_000,
        "pitch_nm": 1_000_000,
        "group": Uuid::from_u128(0x00fe_0ce2),
    });
    assert!(matches!(ro.execute(FENCE_ROUTE, &ro_params), Err(CommandError::OutOfScope { .. })));
    assert!(matches!(ro.prepare_copper_edit(FENCE_ROUTE, &ro_params), Err(CommandError::OutOfScope { .. })));

    // Applying the previewed right-side fence places the exact same coordinates with resolvable committed IDs.
    let right_group = Uuid::from_u128(0x00fe_0ce2);
    let right_res = fence(&mut fx.session, json!({"target": fx.gnd_target, "tracks": [leg], "sides": "right", "group": right_group})).unwrap();
    assert_eq!(right_res["fence"]["dry_run"], false);
    assert_eq!(right_res["fence"]["placed"], preview["fence"]["placed"]);
    let applied_vias = right_res["fence"]["vias"].as_array().unwrap();
    let positions: Vec<_> = applied_vias.iter().map(|via| json!({"at": via["at"]})).collect();
    assert_eq!(preview["fence"]["vias"], json!(positions));
    let board = view(&fx.session);
    for via in applied_vias {
        let id = Uuid::parse_str(via["id"].as_str().unwrap()).unwrap();
        let committed = board.vias().iter().find(|v| v.id == id).unwrap();
        assert_eq!(via["at"], json!(committed.at));
        assert_eq!(committed.stitch_group, Some(right_group));
    }
    assert!(board.vias().iter().any(|v| v.id == occupied_via && v.stitch_group.is_none()));

    // Left-only row places 4 vias at y = -500_000 and never disturbs occupied_via at y = +500_000.
    let left_group = Uuid::from_u128(0x00fe_0ce3);
    let left_res = fence(&mut fx.session, json!({"target": fx.gnd_target, "tracks": [leg], "sides": "left", "group": left_group})).unwrap();
    assert_eq!(left_res["fence"]["placed"], 4);
    assert_eq!(left_res["fence"]["occupied"], 0);
    assert!(view(&fx.session).vias().iter().filter(|v| v.stitch_group == Some(left_group)).all(|v| v.at.y_nm == -500_000));
    assert!(view(&fx.session).vias().iter().any(|v| v.id == occupied_via && v.stitch_group.is_none()));
}

/// Prepared via fencing reports `dry_run()` according to the request flag without publishing previews.
#[test]
fn prepared_fence_dry_run_flag_matches_request() {
    let mut fx = fence_fixture(2);
    add_net_via(&mut fx.session, pt(-5_000_000, 0), &fx.sig_p_target);
    add_track(&mut fx.session, fx.copper[0], pt(-5_000_000, 0), pt(0, 0));
    let leg = add_track(&mut fx.session, fx.copper[0], pt(0, 0), pt(3_000_000, 0));
    reference_plane(&mut fx);

    let board_id = view(&fx.session).target.board;
    let before = fx.session.snapshot().unwrap();
    let revision = fx.session.revision();
    for dry_run in [Some(true), Some(false), None] {
        let mut params = json!({
            "board": board_id,
            "expected_revision": revision,
            "target": fx.gnd_target,
            "tracks": [leg],
            "offset_nm": 500_000,
            "pitch_nm": 1_000_000,
            "via_diameter_nm": 400_000,
            "via_drill_nm": 200_000,
            "group": Uuid::from_u128(0x00fe_0ce4),
        });
        if let Some(flag) = dry_run {
            params["dry_run"] = json!(flag);
        }
        let mut job = fx.session.prepare_copper_edit(FENCE_ROUTE, &params).unwrap().with_browser_fill(false);
        while !job.step(128) {}
        let prepared = job.take_result().unwrap().unwrap();
        let expected_dry_run = dry_run == Some(true);
        assert_eq!(prepared.dry_run(), expected_dry_run, "dry_run={dry_run:?}");
        assert_eq!(prepared.is_effectful(), !expected_dry_run, "dry_run={dry_run:?}");
        if expected_dry_run {
            let (after_rev, report) = fx.session.commit_copper_edit_with_report(prepared).unwrap();
            assert_eq!(after_rev, revision);
            assert!(Arc::ptr_eq(&before, &fx.session.snapshot().unwrap()));
            let report = report.unwrap();
            assert_eq!(report["fence"]["dry_run"], true);
            assert!(report["fence"]["vias"].as_array().unwrap().iter().all(|via| via.get("id").is_none() && via["at"].is_object()));
        }
    }
}

/// A preview must refuse the same unsavable fence as apply, not just run placement DRC.
#[test]
fn dry_run_and_apply_share_document_size_limit() {
    // Include the far-away padding footprints inside the outline so they add no edge violations.
    let mut fx = fence_fixture_with_outline(2, rect_mm(-750, -650, 50, 50));
    add_net_via(&mut fx.session, pt(-5_000_000, 0), &fx.sig_p_target);
    add_track(&mut fx.session, fx.copper[0], pt(-5_000_000, 0), pt(0, 0));
    let leg = add_track(&mut fx.session, fx.copper[0], pt(0, 0), pt(3_000_000, 0));
    reference_plane(&mut fx);

    let s = &mut fx.session;
    let mut project = s.project().unwrap().clone();
    let path = project.board_document_path().unwrap();
    crate::board::track::capacity_tests::fill_board_to_slack(&mut project, 32);
    let saved = encode_documents(Arc::new(project)).unwrap();
    assert_eq!(saved[&path].len(), crate::persistence::MAX_DOCUMENT_BYTES - 32);
    s.open_snapshot(decode_documents(&saved).unwrap());
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let history = (s.undo.len(), s.redo.len());
    let maximum = crate::persistence::MAX_DOCUMENT_BYTES;
    let overflow = format!("limit document_bytes ({maximum}) exceeded: count {}", maximum + 1);
    for dry_run in [true, false] {
        let err = fence(s, json!({"target": fx.gnd_target, "tracks": [leg], "dry_run": dry_run})).unwrap_err();
        assert!(matches!(err, CommandError::InvalidParams(ref msg) if msg == &overflow), "dry_run={dry_run}: {err:?}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
        assert_eq!((s.undo.len(), s.redo.len()), history);
    }
}

/// Circular arc routes (straight + native circular arc, including sharp inner arc joins)
/// fence cleanly with circular-copper DRC, persist byte-identically, and support group removal.
#[test]
fn circular_arc_route_fence_drc_clean_persistence_and_group_removal() {
    check_arc_fence_and_removal(fence_fixture(2));
}

fn check_arc_fence_and_removal(mut fx: FenceFixture) {
    // Place an anchor via for SIG_P and a straight feeder (-5, 0) -> (0, 0) -> (4, 0).
    let anchor = add_net_via(&mut fx.session, pt(-5_000_000, 0), &fx.sig_p_target);
    let _feeder = add_track(&mut fx.session, fx.copper[0], pt(-5_000_000, 0), pt(0, 0));
    let straight = add_track(&mut fx.session, fx.copper[0], pt(0, 0), pt(4_000_000, 0));
    // Add a circular arc (4, 0) -> (0, 4) centered at (0, 0), clockwise (90° sharp inner joint at (4, 0)).
    let arc_id = Uuid::from_u128(0x000a_0c01);
    let arc = ArcTrack {
        id: arc_id,
        layer: fx.copper[0],
        width_nm: 150_000,
        center: pt(0, 0),
        start: pt(4_000_000, 0),
        end: pt(0, 4_000_000),
        direction: Direction::Clockwise,
    };
    fx.session.apply(SET_ARCS, &json!({"board":view(&fx.session).target.board,"expected_revision":fx.session.revision(),"arcs":[arc]})).unwrap();

    reference_plane(&mut fx);
    let baseline = findings(&fx.session);
    let group = Uuid::from_u128(0x00fe_0ca1);
    let res = fence(&mut fx.session, json!({"target": fx.gnd_target, "tracks": [straight, arc_id], "group": group})).unwrap();
    let placed = res["fence"]["placed"].as_u64().unwrap();
    assert!(placed >= 15, "{res:#}");
    assert_eq!(res["fence"]["skipped"].as_array().unwrap().len(), 0, "{res:#}");
    // Circular-copper DRC stays unchanged after fencing along the arc.
    assert_eq!(findings(&fx.session), baseline);

    // Persistence round-trip keeps both the circular arc and every grouped fence via.
    let saved = encode_documents(fx.session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    assert_eq!(reopened.board.arcs.len(), 1);
    assert_eq!(reopened.board.vias.iter().filter(|v| v.stitch_group == Some(group)).count() as u64, placed);

    // Group removal works on the arc board and leaves the non-grouped anchor via alone.
    fx.session
        .apply(REMOVE_STITCH_GROUP, &json!({"board":view(&fx.session).target.board,"expected_revision":fx.session.revision(),"group":group}))
        .unwrap();
    assert_eq!(view(&fx.session).vias().len(), 1);
    assert_eq!(view(&fx.session).vias()[0].id, anchor);
}

/// Differential pair fencing places vias strictly on the outward sides of the active pair,
/// auto-aligns oppositely authored member tracks, verifies member net identities, and refuses
/// mismatched nets, inactive pairs, shielding with a pair member net, or crossing paths.
#[test]
fn differential_pair_outward_fencing_and_net_verification() {
    let mut fx = fence_fixture(2);
    let pair_id = Uuid::from_u128(0x00da_0001);
    fx.session
        .apply(
            CREATE_PAIR,
            &json!({"pair":pair_id,"name":"DIFF_0","positive":fx.sig_p_net,"negative":fx.sig_n_net,"expected_revision":fx.session.revision()}),
        )
        .unwrap();

    // Positive leg along y = 0 from x = 0..4 mm (fed from x = -5 mm).
    add_net_via(&mut fx.session, pt(-5_000_000, 0), &fx.sig_p_target);
    add_track(&mut fx.session, fx.copper[0], pt(-5_000_000, 0), pt(0, 0));
    let pos_track = add_track(&mut fx.session, fx.copper[0], pt(0, 0), pt(4_000_000, 0));

    // Negative leg along y = 400 um from x = 4..0 mm (drawn backwards to verify auto-alignment, fed from x = -5 mm).
    add_net_via(&mut fx.session, pt(-5_000_000, 1_500_000), &fx.sig_n_target);
    add_track(&mut fx.session, fx.copper[0], pt(-5_000_000, 1_500_000), pt(-2_000_000, 400_000));
    add_track(&mut fx.session, fx.copper[0], pt(-2_000_000, 400_000), pt(0, 400_000));
    let neg_track = add_track(&mut fx.session, fx.copper[0], pt(4_000_000, 400_000), pt(0, 400_000));

    // Unrelated track on OTHER net for negative-test net-identity verification.
    add_net_via(&mut fx.session, pt(-5_000_000, 5_000_000), &fx.other_target);
    let wrong_net_track = add_track(&mut fx.session, fx.copper[0], pt(-5_000_000, 5_000_000), pt(4_000_000, 5_000_000));

    // Net-identity and shielding-net refusals:
    assert!(matches!(
        fence(
            &mut fx.session,
            json!({"target": fx.gnd_target, "pair": pair_id, "positive_tracks": [wrong_net_track], "negative_tracks": [neg_track]})
        ),
        Err(CommandError::InvalidParams(_))
    ));
    assert!(matches!(
        fence(&mut fx.session, json!({"target": fx.gnd_target, "pair": pair_id, "positive_tracks": [neg_track], "negative_tracks": [pos_track]})),
        Err(CommandError::InvalidParams(_))
    ));
    assert!(matches!(
        fence(&mut fx.session, json!({"target": fx.sig_p_target, "pair": pair_id, "positive_tracks": [pos_track], "negative_tracks": [neg_track]})),
        Err(CommandError::InvalidParams(_))
    ));
    assert!(matches!(
        fence(
            &mut fx.session,
            json!({"target": fx.gnd_target, "pair": Uuid::from_u128(0xdead), "positive_tracks": [pos_track], "negative_tracks": [neg_track]})
        ),
        Err(CommandError::NotFound(_))
    ));

    reference_plane(&mut fx);
    let baseline = findings(&fx.session);
    // Valid pair fence: positive outward is y = -500_000, negative outward is y = 400_000 + 500_000 = 900_000.
    // Zero vias are ever placed in the 400 um gap between the two coupled legs!
    let group = Uuid::from_u128(0x00fe_0d01);
    let res = fence(
        &mut fx.session,
        json!({
            "target": fx.gnd_target,
            "pair": pair_id,
            "positive_tracks": [pos_track],
            "negative_tracks": [neg_track],
            "group": group,
        }),
    )
    .unwrap();
    let report = &res["fence"];
    assert_eq!(report["pair"], json!(pair_id));
    assert_eq!(report["placed"], 10);
    assert_eq!(report["skipped"].as_array().unwrap().len(), 0);
    let grouped: Vec<_> = view(&fx.session).vias().iter().filter(|v| v.stitch_group == Some(group)).collect();
    assert_eq!(grouped.len(), 10);
    assert_eq!(grouped.iter().filter(|v| v.at.y_nm == -500_000).count(), 5);
    assert_eq!(grouped.iter().filter(|v| v.at.y_nm == 900_000).count(), 5);
    assert!(grouped.iter().all(|v| v.at.y_nm <= -500_000 || v.at.y_nm >= 900_000));
    assert_eq!(findings(&fx.session), baseline);

    // Single-side pair fence (`sides: "left"`) places only the y = -500_000 outward row.
    fx.session.apply("edit.undo", &json!({})).unwrap();
    let left_only = fence(
        &mut fx.session,
        json!({
            "target": fx.gnd_target,
            "pair": pair_id,
            "positive_tracks": [pos_track],
            "negative_tracks": [neg_track],
            "sides": "left",
            "group": group,
        }),
    )
    .unwrap();
    assert_eq!(left_only["fence"]["placed"], 5);
    assert!(view(&fx.session).vias().iter().filter(|v| v.stitch_group == Some(group)).all(|v| v.at.y_nm == -500_000));
}

/// Sites colliding with a foreign-net track are skipped with their rule, never joining different
/// nets; on a board with copper zones, zone fill stays consistent, unfilled pours are refused,
/// browser-worker fill isolation works identically to native, and fill-cache state survives commit/undo.
#[test]
fn obstacles_skipped_zones_stay_consistent_and_browser_worker_matches_native() {
    let mut fx = fence_fixture(2);
    // Route SIG_P on top layer along (0, 0) -> (6 mm, 0).
    add_net_via(&mut fx.session, pt(-5_000_000, 0), &fx.sig_p_target);
    add_track(&mut fx.session, fx.copper[0], pt(-5_000_000, 0), pt(0, 0));
    let sig_track = add_track(&mut fx.session, fx.copper[0], pt(0, 0), pt(6_000_000, 0));

    // Place a foreign-net (OTHER) obstacle track right through x = 2 mm on the +Y (right) side!
    add_net_via(&mut fx.session, pt(2_000_000, 5_000_000), &fx.other_target);
    add_track(&mut fx.session, fx.copper[0], pt(2_000_000, 5_000_000), pt(2_000_000, 500_000));

    reference_plane(&mut fx);

    // Unfilled zones refuse fencing until copper is poured.
    fx.session.apply(crate::UNFILL_ZONES, &json!({"board": view(&fx.session).target.board})).unwrap();
    assert!(matches!(fence(&mut fx.session, json!({"target": fx.gnd_target, "tracks": [sig_track]})), Err(CommandError::Unavailable(_))));
    fx.session.apply(crate::REFILL_ZONES, &json!({"board": view(&fx.session).target.board})).unwrap();

    let baseline = findings(&fx.session);
    // Run isolated browser-worker planner on a snapshot with empty fill cache so worker is invoked.
    let mut uncached = (*fx.session.snapshot().unwrap()).clone();
    uncached.board_fill = Arc::default();
    let uncached = Arc::new(uncached);
    let target = uncached.board_target().unwrap();
    let group = Uuid::from_u128(0x00fe_0201);
    let params = Arc::new(json!({
        "board": target.board,
        "expected_revision": fx.session.revision(),
        "target": fx.gnd_target,
        "tracks": [sig_track],
        "offset_nm": 500_000,
        "pitch_nm": 1_000_000,
        "via_diameter_nm": 400_000,
        "via_drill_nm": 200_000,
        "group": group,
    }));
    let mut planner = Planner::fence_route_with_browser_isolation(uncached, target, params.clone(), Arc::new(AtomicBool::new(false)), true);
    let mut worker_calls = 0usize;
    let browser_result = loop {
        if let Some(done) = planner.step(64) {
            break done.unwrap();
        }
        if let Some(payload) = planner.next_browser_fill_request() {
            let resp = worker::execute(&payload);
            planner.accept_browser_fill(&resp).unwrap();
            worker_calls += 1;
        }
    };
    assert!(worker_calls >= 2, "expected baseline and candidate browser worker fill requests, got {worker_calls}");

    // Also test cancellation mid-plan leaves everything untouched.
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let mut canceling = Planner::fence_route_with_browser_isolation(fx.session.snapshot().unwrap(), target, params, cancel_flag.clone(), false);
    assert!(canceling.step(1).is_none());
    cancel_flag.store(true, std::sync::atomic::Ordering::Release);
    assert!(matches!(canceling.step(1), Some(Err(CommandError::Unavailable(_)))));

    // Native execution matches isolated browser-worker positions and skipped sites.
    let native = fence(&mut fx.session, json!({"target": fx.gnd_target, "tracks": [sig_track], "group": group})).unwrap();
    let report = &native["fence"];
    let skipped = report["skipped"].as_array().unwrap();
    assert!(
        skipped.iter().any(|entry| entry["at"] == json!(pt(2_000_000, 500_000)) && matches!(entry["rule"].as_str(), Some("short" | "clearance"))),
        "expected obstacle site (2mm, 0.5mm) to be skipped: {report:#}"
    );
    assert_eq!(report["skipped"], browser_result.1["fence"]["skipped"]);
    let native_pts: Vec<_> = report["vias"].as_array().unwrap().iter().map(|v| v["at"].clone()).collect();
    let browser_pts: Vec<_> = browser_result.1["fence"]["vias"].as_array().unwrap().iter().map(|v| v["at"].clone()).collect();
    assert_eq!(native_pts, browser_pts);
    assert!(report["placed"].as_u64().unwrap() >= 10);
    // No shorts, clearance violations, or zone disconnects after fencing!
    assert_eq!(findings(&fx.session), baseline);

    // Unfilling zones after commit and undoing retains session-wide unfill state (shared cache preserved).
    fx.session.apply(crate::UNFILL_ZONES, &json!({"board": view(&fx.session).target.board})).unwrap();
    fx.session.apply("edit.undo", &json!({})).unwrap();
    assert!(!view(&fx.session).zone_fill_enabled(), "undoing fence_route must not clear session-wide unfill_zones");
}

/// Teardrop boards refuse `pcb.fence_route` with `teardrop::UNSUPPORTED`.
#[test]
fn teardrop_boards_refuse_fence_route() {
    let mut fx = fence_fixture(2);
    let via = add_net_via(&mut fx.session, pt(-5_000_000, 0), &fx.sig_p_target);
    let leg = add_track(&mut fx.session, fx.copper[0], pt(-5_000_000, 0), pt(3_000_000, 0));
    let record = TeardropRecord {
        id: Uuid::from_u128(0x007e_a001),
        via,
        track: leg,
        parameters: TeardropParameters { length: Length::Percent(20), max_length_nm: None, width_pct: 100, max_width_nm: None },
    };
    fx.session
        .apply(
            EDIT_TEARDROPS,
            &json!({"board": view(&fx.session).target.board, "expected_revision": fx.session.revision(), "edits": {"add": [record], "remove": []}}),
        )
        .unwrap();
    assert_eq!(fx.session.snapshot().unwrap().board.teardrops.len(), 1);
    let err = fence(&mut fx.session, json!({"target": fx.gnd_target, "tracks": [leg]})).unwrap_err();
    assert!(matches!(err, CommandError::Unavailable(msg) if msg == TEARDROP_UNSUPPORTED));
}

/// A routed track and a front pour that take a fence on two copper layers are refused on a
/// single-copper metal-base board, for apply and `dry_run`, without changing the project.
#[test]
fn metal_base_boards_refuse_fence_route() {
    /// Route SIG_P down from its pad, pour GND around it, and return the leg to fence.
    fn routed_leg(fx: &mut FenceFixture) -> Uuid {
        let signal = view(&fx.session).footprints().nth(2).unwrap().id.clone();
        let pad = pad_center(&fx.session, &signal, "1");
        let corner = pt(pad.x_nm, 10_000_000);
        add_track(&mut fx.session, fx.copper[0], pad, corner);
        let leg = add_track(&mut fx.session, fx.copper[0], corner, pt(pad.x_nm, 7_000_000));
        reference_plane(fx);
        leg
    }

    let mut rigid = fence_fixture(2);
    let leg = routed_leg(&mut rigid);
    let placed = fence(&mut rigid.session, json!({"target": rigid.gnd_target, "tracks": [leg]})).unwrap();
    assert_eq!(placed["fence"]["placed"], 8);

    let setup = BoardSetup::new_board_draft(2).unwrap().with_metal_base(BaseMetal::Aluminium).unwrap();
    let mut fx = fence_fixture_with_setup(json!({"copper_layers":1,"setup":setup}), rect_mm(-10, -10, 30, 30));
    assert_eq!(fx.copper.len(), 1);
    let leg = routed_leg(&mut fx);
    let before = fx.session.snapshot().unwrap();
    let state = fx.session.inspect();
    for dry_run in [false, true] {
        let error = fence(&mut fx.session, json!({"target": fx.gnd_target, "tracks": [leg], "dry_run": dry_run})).unwrap_err();
        assert!(
            matches!(&error, CommandError::InvalidParams(message) if message == "vias need at least two copper layers in the board setup"),
            "dry_run={dry_run}: {error:?}"
        );
        assert!(Arc::ptr_eq(&before, &fx.session.snapshot().unwrap()));
        assert_eq!(fx.session.inspect(), state);
    }
    decode_documents(&encode_documents(before).unwrap()).unwrap();
}

/// Arc-aware relation islands support both placing a fence and removing its group.
#[test]
fn arc_board_with_relations_supports_fence_and_group_removal() {
    let mut fx = fence_fixture(2);
    let fps: Vec<_> = view(&fx.session).footprints().map(|fp| fp.id.clone()).collect();
    let pick_origin = |s: &mut Session, fp: &str| {
        let response = s.execute(crate::board::relations::commands::FEATURES, &json!({"fp": fp})).unwrap();
        response["features"].as_array().unwrap().iter().find(|item| item["reference"]["tag"] == "fp.origin").unwrap()["reference"].clone()
    };
    let r0 = pick_origin(&mut fx.session, &fps[0]);
    let r1 = pick_origin(&mut fx.session, &fps[1]);
    // Add one footprint relation so `board.relations` is Some.
    fx.session
        .apply(
            crate::board::relations::commands::ADD,
            &json!({
                "board": view(&fx.session).target.board,
                "expected_revision": fx.session.revision(),
                "relation": {"kind": "horizontal", "refs": [r0, r1]}
            }),
        )
        .unwrap();
    assert!(fx.session.snapshot().unwrap().board.relations.is_some());
    check_arc_fence_and_removal(fx);
}

/// `pcb.fence_route` publishes non-nil UUID schemas and the exact `oneOf` exclusivity between
/// single-track (`tracks`) and differential-pair (`pair`, `positive_tracks`, `negative_tracks`) modes.
#[test]
fn fence_route_schema_enforces_non_nil_uuids_and_mode_exclusivity() {
    let params = crate::command(FENCE_ROUTE).unwrap().to_json()["params"].clone();
    let non_nil = crate::non_nil_uuid_schema();
    let mut group_schema = params["properties"]["group"].clone();
    group_schema.as_object_mut().unwrap().remove("description");
    assert_eq!(group_schema, non_nil, "group should exclude nil UUID");
    for field in ["tracks", "positive_tracks", "negative_tracks"] {
        assert_eq!(params["properties"][field]["items"], non_nil, "{field}[] items should exclude nil UUID");
    }
    assert_eq!(params["properties"]["sides"]["enum"], json!(["both", "left", "right"]));
    let branches = params["oneOf"].as_array().unwrap();
    assert_eq!(branches.len(), 2);

    let matches_branch = |branch: &Value, candidate: &Value| {
        let obj = candidate.as_object().unwrap();
        let req_ok = branch["required"].as_array().is_none_or(|keys| keys.iter().all(|k| obj.contains_key(k.as_str().unwrap())));
        let not_ok = match branch.get("not") {
            None => true,
            Some(not_rule) => {
                if let Some(any_of) = not_rule.get("anyOf").and_then(Value::as_array) {
                    !any_of
                        .iter()
                        .any(|sub| sub["required"].as_array().is_some_and(|keys| keys.iter().all(|k| obj.contains_key(k.as_str().unwrap()))))
                } else if let Some(keys) = not_rule.get("required").and_then(Value::as_array) {
                    !keys.iter().all(|k| obj.contains_key(k.as_str().unwrap()))
                } else {
                    true
                }
            }
        };
        req_ok && not_ok
    };
    let id = Uuid::from_u128(1);
    for (candidate, valid) in [
        (json!({"tracks": [id]}), true),
        (json!({"pair": id, "positive_tracks": [id], "negative_tracks": [id]}), true),
        (json!({}), false),
        (json!({"tracks": [id], "pair": id}), false),
        (json!({"tracks": [id], "positive_tracks": [id]}), false),
        (json!({"tracks": [id], "pair": id, "positive_tracks": [id], "negative_tracks": [id]}), false),
        (json!({"pair": id, "positive_tracks": [id]}), false),
        (json!({"pair": id}), false),
    ] {
        let count = branches.iter().filter(|b| matches_branch(b, &candidate)).count();
        assert_eq!(count == 1, valid, "{candidate} matched {count} branches");
    }
    let _ = BTreeMap::<String, Value>::new();
}

/// Zoned boards resolve fenced track and differential-pair nets against the baseline fill
/// identically on cold and warm fill caches (and with derived targets): fencing a GND track inside
/// a GND pour with GND is always refused, while fencing a signal or differential-pair track on a
/// zoned board with GND succeeds identically.
#[test]
fn zoned_board_track_and_pair_nets_resolve_identically_on_cold_and_warm_caches() {
    // 1. GND track inside a GND pour: fencing with GND must be refused on cold and warm fill
    //    caches, and when targeting GND via a derived target.
    let mut gnd_fx = fence_fixture(2);
    reference_plane(&mut gnd_fx);
    add_net_via(&mut gnd_fx.session, pt(-4_000_000, 0), &gnd_fx.gnd_target);
    add_track(&mut gnd_fx.session, gnd_fx.copper[0], pt(-4_000_000, 0), pt(0, 0));
    let gnd_track = add_track(&mut gnd_fx.session, gnd_fx.copper[0], pt(0, 0), pt(4_000_000, 0));
    let vias_before = view(&gnd_fx.session).vias().len();
    assert!(view(&gnd_fx.session).filled_zones().is_none(), "fill cache should start cold after track edit");
    let cold_err = fence(&mut gnd_fx.session, json!({"target": gnd_fx.gnd_target, "tracks": [gnd_track], "dry_run": true})).unwrap_err();
    assert!(
        matches!(&cold_err, CommandError::InvalidParams(msg) if msg.contains("different from the fenced track")),
        "expected same-net refusal on cold cache, got {cold_err:?}"
    );
    view(&gnd_fx.session).fill_for_check().unwrap();
    assert!(view(&gnd_fx.session).filled_zones().is_some(), "fill cache should now be warm");
    let warm_err = fence(&mut gnd_fx.session, json!({"target": gnd_fx.gnd_target, "tracks": [gnd_track]})).unwrap_err();
    assert!(
        matches!(&warm_err, CommandError::InvalidParams(msg) if msg.contains("different from the fenced track")),
        "expected same-net refusal on warm cache, got {warm_err:?}"
    );
    let gnd_fp = view(&gnd_fx.session).footprints().next().unwrap().id.clone();
    let derived_gnd = serde_json::to_value(view(&gnd_fx.session).net_class_target_for_copper(&format!("{gnd_fp}:1")).unwrap().unwrap()).unwrap();
    let derived_err = fence(&mut gnd_fx.session, json!({"target": derived_gnd, "tracks": [gnd_track], "dry_run": true})).unwrap_err();
    assert!(
        matches!(&derived_err, CommandError::InvalidParams(msg) if msg.contains("different from the fenced track")),
        "expected same-net refusal with derived target, got {derived_err:?}"
    );
    assert_eq!(view(&gnd_fx.session).vias().len(), vias_before);

    // 2. Signal & differential-pair track connected through a top-layer SIG_P copper zone pour,
    //    fenced with GND over a bottom-layer GND reference plane: cold and warm fill caches must
    //    produce identical previews and apply cleanly.
    let mut sig_fx = fence_fixture(2);
    let pair_id = Uuid::from_u128(0x00da_00f1);
    sig_fx
        .session
        .apply(
            CREATE_PAIR,
            &json!({
                "pair": pair_id,
                "name": "DIFF_POUR",
                "positive": sig_fx.sig_p_net,
                "negative": sig_fx.sig_n_net,
                "expected_revision": sig_fx.session.revision(),
            }),
        )
        .unwrap();
    // Connect the bottom-layer GND reference plane to the top-side GND pads via (-6 mm, 0).
    add_net_via(&mut sig_fx.session, pt(-6_000_000, 0), &sig_fx.gnd_target);
    for (layer, points) in [(sig_fx.copper[0], rect_mm(-8, -6, -1, 23)), (sig_fx.copper[1], rect_mm(-8, -6, 18, 23))] {
        sig_fx
            .session
            .apply(
                ADD_ZONE,
                &json!({
                    "layer": layer,
                    "target": sig_fx.gnd_target,
                    "points": points,
                    "options": ZoneOptions::default(),
                    "expected_revision": sig_fx.session.revision(),
                }),
            )
            .unwrap();
    }
    // Top-layer SIG_P pour covering SIG_P pads at (2..6 mm, 20 mm) down to y = 10 mm.
    sig_fx
        .session
        .apply(
            ADD_ZONE,
            &json!({
                "layer": sig_fx.copper[0],
                "target": sig_fx.sig_p_target,
                "points": rect_mm(0, 10, 8, 23),
                "options": ZoneOptions::default(),
                "expected_revision": sig_fx.session.revision(),
            }),
        )
        .unwrap();
    // SIG_P track fed from inside the SIG_P pour at (2 mm, 12 mm) out to (8 mm, 0).
    add_net_via(&mut sig_fx.session, pt(2_000_000, 12_000_000), &sig_fx.sig_p_target);
    add_track(&mut sig_fx.session, sig_fx.copper[0], pt(2_000_000, 12_000_000), pt(2_000_000, 0));
    let pos_leg = add_track(&mut sig_fx.session, sig_fx.copper[0], pt(2_000_000, 0), pt(8_000_000, 0));
    // SIG_N partner track at y = -1 mm fed from a SIG_N via at (0, -1 mm), clear of the SIG_P feed.
    add_net_via(&mut sig_fx.session, pt(0, -1_000_000), &sig_fx.sig_n_target);
    add_track(&mut sig_fx.session, sig_fx.copper[0], pt(0, -1_000_000), pt(2_000_000, -1_000_000));
    let neg_leg = add_track(&mut sig_fx.session, sig_fx.copper[0], pt(2_000_000, -1_000_000), pt(8_000_000, -1_000_000));

    assert!(view(&sig_fx.session).filled_zones().is_none(), "fill cache should start cold before fencing");
    let cold_track = fence(&mut sig_fx.session, json!({"target": sig_fx.gnd_target, "tracks": [pos_leg], "dry_run": true})).unwrap();
    assert!(cold_track["fence"]["placed"].as_u64().unwrap() > 0);
    let cold_pair = fence(
        &mut sig_fx.session,
        json!({
            "target": sig_fx.gnd_target,
            "pair": pair_id,
            "positive_tracks": [pos_leg],
            "negative_tracks": [neg_leg],
            "dry_run": true,
        }),
    )
    .unwrap();
    assert!(cold_pair["fence"]["placed"].as_u64().unwrap() > 0);

    // Warm the fill cache and verify identical preview results and clean apply.
    let baseline = findings(&sig_fx.session);
    assert!(view(&sig_fx.session).filled_zones().is_some(), "fill cache should be warm after baseline check");
    let warm_track = fence(&mut sig_fx.session, json!({"target": sig_fx.gnd_target, "tracks": [pos_leg], "dry_run": true})).unwrap();
    assert_eq!(warm_track, cold_track);
    let warm_pair = fence(
        &mut sig_fx.session,
        json!({
            "target": sig_fx.gnd_target,
            "pair": pair_id,
            "positive_tracks": [pos_leg],
            "negative_tracks": [neg_leg],
            "dry_run": true,
        }),
    )
    .unwrap();
    assert_eq!(warm_pair, cold_pair);

    let applied = fence(
        &mut sig_fx.session,
        json!({
            "target": sig_fx.gnd_target,
            "pair": pair_id,
            "positive_tracks": [pos_leg],
            "negative_tracks": [neg_leg],
        }),
    )
    .unwrap();
    assert_eq!(applied["fence"]["placed"], cold_pair["fence"]["placed"]);
    assert_eq!(findings(&sig_fx.session), baseline);
}

/// Focused injected-baseline regression test: proves `plan_sites` resolves fenced track and
/// differential-pair nets from the explicitly supplied `baseline_fill` rather than the live
/// opportunistic fill cache (`copper_presentation(false)`). Reverting `plan_sites` to read
/// `view.copper_presentation(false)` fails both assertions while the live cache is cold.
#[test]
fn plan_sites_resolves_track_and_pair_nets_from_supplied_baseline_fill() {
    let mut fx = fence_fixture(2);
    reference_plane(&mut fx);
    // Two floating tracks with no direct pad or via contact (routed-only net is None).
    let floating_gnd = add_track(&mut fx.session, fx.copper[0], pt(0, 0), pt(4_000_000, 0));
    let floating_sig_p = add_track(&mut fx.session, fx.copper[0], pt(0, 3_000_000), pt(4_000_000, 3_000_000));
    // Active SIG_N partner track for the differential-pair case.
    add_net_via(&mut fx.session, pt(-4_000_000, 4_000_000), &fx.sig_n_target);
    add_track(&mut fx.session, fx.copper[0], pt(-4_000_000, 4_000_000), pt(0, 4_000_000));
    let sig_n_leg = add_track(&mut fx.session, fx.copper[0], pt(0, 4_000_000), pt(4_000_000, 4_000_000));

    let board_view = view(&fx.session);
    assert!(board_view.filled_zones().is_none(), "live fill cache must start cold");

    // Precondition: without fill, neither floating segment has routed net membership.
    let routed_only = board_view.routed_copper_presentation().unwrap();
    assert_eq!(routed_only.routed_members.get(&floating_gnd), None);
    assert_eq!(routed_only.routed_members.get(&floating_sig_p), None);

    // Build a controlled baseline Fill without populating the live session cache, merging each
    // floating track into its respective pad island (GND for floating_gnd, SIG_P for floating_sig_p).
    let mut controlled_fill = (*crate::board::fill::compute(board_view).unwrap()).clone();
    assert!(board_view.filled_zones().is_none(), "fill::compute must not warm the live cache");
    let fps: Vec<_> = board_view.footprints().map(|fp| fp.id.clone()).collect();
    for (pad_fp, track_id) in [(&fps[0], floating_gnd), (&fps[2], floating_sig_p)] {
        let pad_island = controlled_fill.copper.pads[&(pad_fp.clone(), "1".to_string())];
        let track_island = controlled_fill.copper.tracks[&track_id];
        assert_ne!(pad_island, track_island, "floating track must start in a distinct island");
        let moved = std::mem::take(&mut controlled_fill.members[track_island]);
        controlled_fill.members[pad_island].extend(moved);
        controlled_fill.members[pad_island].sort_unstable();
        controlled_fill.copper.tracks.insert(track_id, pad_island);
    }

    // Precondition: with the controlled fill, both segments gain net membership that differs from routed-only.
    let filled = board_view.copper_presentation_with_fill(false, Some(&controlled_fill)).unwrap();
    assert!(filled.routed_members.contains_key(&floating_gnd));
    assert_ne!(filled.routed_members.get(&floating_gnd), routed_only.routed_members.get(&floating_gnd));
    assert!(filled.routed_members.contains_key(&floating_sig_p));
    assert_ne!(filled.routed_members.get(&floating_sig_p), routed_only.routed_members.get(&floating_sig_p));

    let poll_plan = |resolved: ResolvedMode<'_>, fill: Option<&Fill>| {
        let canceled = AtomicBool::new(false);
        let layout = FenceLayout { sides: FenceSides::Both, offset_nm: 500_000, pitch_nm: 1_000_000 };
        let mut work = std::pin::pin!(plan_sites(board_view, resolved, fx.gnd_net, layout, fill, &canceled));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(result) = std::future::Future::poll(work.as_mut(), &mut cx) {
                break result;
            }
        }
    };

    // 1. Track mode: ignoring fill (None) would accept fencing floating_gnd with GND, whereas
    //    supplying controlled_fill refuses it even while the live fill cache is cold.
    let gnd_legs = resolve_chain(board_view.tracks(), board_view.arc_tracks(), &[floating_gnd]).unwrap();
    let without_fill_sites = poll_plan(ResolvedMode::Track { tracks: &[floating_gnd], legs: gnd_legs.clone() }, None).unwrap();
    assert!(!without_fill_sites.is_empty(), "without fill, unassigned track bypasses same-net refusal");
    let with_fill_err = poll_plan(ResolvedMode::Track { tracks: &[floating_gnd], legs: gnd_legs }, Some(&controlled_fill)).unwrap_err();
    assert!(
        matches!(&with_fill_err, CommandError::InvalidParams(msg) if msg.contains("different from the fenced track")),
        "expected same-net refusal from supplied baseline fill, got {with_fill_err:?}"
    );

    // 2. Pair mode: ignoring fill (None) rejects floating_sig_p as unresolved, whereas supplying
    //    controlled_fill resolves it to SIG_P and samples fence sites while the live cache is cold.
    let pos_legs = resolve_chain(board_view.tracks(), board_view.arc_tracks(), &[floating_sig_p]).unwrap();
    let neg_legs = resolve_chain(board_view.tracks(), board_view.arc_tracks(), &[sig_n_leg]).unwrap();
    let without_fill_pair_err = poll_plan(
        ResolvedMode::Pair {
            positive: fx.sig_p_net,
            negative: fx.sig_n_net,
            positive_tracks: &[floating_sig_p],
            negative_tracks: &[sig_n_leg],
            positive_legs: pos_legs.clone(),
            negative_legs: neg_legs.clone(),
        },
        None,
    )
    .unwrap_err();
    assert!(
        matches!(&without_fill_pair_err, CommandError::InvalidParams(msg) if msg.contains("positive_tracks does not resolve")),
        "expected unresolved positive_tracks error without fill, got {without_fill_pair_err:?}"
    );
    let with_fill_pair_sites = poll_plan(
        ResolvedMode::Pair {
            positive: fx.sig_p_net,
            negative: fx.sig_n_net,
            positive_tracks: &[floating_sig_p],
            negative_tracks: &[sig_n_leg],
            positive_legs: pos_legs,
            negative_legs: neg_legs,
        },
        Some(&controlled_fill),
    )
    .unwrap();
    assert!(!with_fill_pair_sites.is_empty(), "supplied baseline fill must resolve positive_tracks");
}

/// Promoting an unpromoted derived shield anchor replaces `Project::net_registry` with a new `Arc`
/// inside the working project. Fencing must still refuse same-net tracks without mutating the
/// session registry, and preview/commit signal fences cleanly (promoting only on commit).
#[test]
fn unpromoted_derived_shield_target_promotes_working_registry_and_fences_cleanly() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    for i in 0..4i64 {
        let x = (-6 + i * 4) * 1_000_000;
        let y = 20_000_000;
        s.apply("schematic.place_symbol", &json!({"definition":"resistor","x_nm":x,"y_nm":y,"expected_revision":s.revision()})).unwrap();
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        s.apply(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":y,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let symbols: Vec<_> = s.project().unwrap().symbols().iter().map(|sym| sym.id()).collect();
    for pair in symbols.as_chunks::<2>().0 {
        s.apply(
            "schematic.connect_pins",
            &json!({"from":{"symbol":pair[0],"terminal":"1"},"to":{"symbol":pair[1],"terminal":"1"},"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    s.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    let layers = view(&s).layers();
    let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let copper: Vec<_> = view(&s).setup().unwrap().copper_stack().map(|c| c.layer).collect();
    s.apply(ADD_DRAWING, &json!({"layer":outline,"points":rect_mm(-10, -10, 30, 30),"closed":true,"expected_revision":s.revision()})).unwrap();

    let fps: Vec<_> = view(&s).footprints().map(|fp| fp.id.clone()).collect();

    // Route the shield net (fps[0]:1) down to y = 0.5 mm (x = 0..3 mm).
    let shield_pad = pad_center(&s, &fps[0], "1");
    add_track(&mut s, copper[0], shield_pad, pt(shield_pad.x_nm, 500_000));
    add_track(&mut s, copper[0], pt(shield_pad.x_nm, 500_000), pt(0, 500_000));
    let shield_leg = add_track(&mut s, copper[0], pt(0, 500_000), pt(3_000_000, 500_000));

    // Route the signal net (fps[2]:1) around x = 8 mm down to y = 0 (x = 0..3 mm).
    let sig_pad = pad_center(&s, &fps[2], "1");
    add_track(&mut s, copper[0], sig_pad, pt(sig_pad.x_nm, 10_000_000));
    add_track(&mut s, copper[0], pt(sig_pad.x_nm, 10_000_000), pt(8_000_000, 10_000_000));
    add_track(&mut s, copper[0], pt(8_000_000, 10_000_000), pt(8_000_000, 0));
    add_track(&mut s, copper[0], pt(8_000_000, 0), pt(3_000_000, 0));
    let sig_leg = add_track(&mut s, copper[0], pt(0, 0), pt(3_000_000, 0));

    // Add a remote zone on the signal net (fps[2]:1) so the board is zoned.
    let sig_target = serde_json::to_value(view(&s).net_class_target_for_copper(&format!("{}:1", fps[2])).unwrap().unwrap()).unwrap();
    s.apply(
        ADD_ZONE,
        &json!({
            "layer": copper[1],
            "target": sig_target,
            "points": rect_mm(12, 12, 24, 24),
            "options": ZoneOptions::default(),
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let zone_net = s.project().unwrap().board.zones[0].net;

    // Reopen as a supported partial-registry snapshot keeping only the zone's net record so the
    // derived shield anchor (fps[0]:1) is genuinely unpromoted despite eager net numbering.
    let mut project = s.snapshot().unwrap().as_ref().clone();
    let mut registry = (*project.net_registry).clone();
    Arc::make_mut(&mut registry.records).retain(|record| record.id == zone_net);
    project.net_registry = Arc::new(registry);
    project.named_graph = Arc::default();
    for sheet in Arc::make_mut(&mut project.sheets) {
        sheet.connectivity = Arc::default();
    }
    let documents = encode_documents(Arc::new(project)).unwrap();
    s.open_snapshot(decode_documents(&documents).unwrap());

    let derived_shield = serde_json::to_value(view(&s).net_class_target_for_copper(&format!("{}:1", fps[0])).unwrap().unwrap()).unwrap();

    // Precondition: warm the live fill cache and prove that promoting the unpromoted derived
    // shield anchor replaces `net_registry` and misses `Cache::matches`.
    let baseline = findings(&s);
    assert!(view(&s).filled_zones().is_some(), "live fill cache should be warm");
    let original = s.project().unwrap();
    let before_records = original.net_registry.records.len();
    assert_eq!(before_records, 1, "only the zone's signal net should be promoted before fencing");
    let (mut working, _) = original.with_via_target(&derived_shield).unwrap();
    assert!(!Arc::ptr_eq(&original.net_registry, &working.net_registry), "unpromoted derived shield anchor must allocate a new working net_registry");
    assert_eq!(working.net_registry.records.len(), before_records + 1);
    working.board_fill = original.board_fill.clone();
    let working_arc = Arc::new(working);
    assert!(
        working_arc.board_view(view(&s).target).unwrap().filled_zones().is_none(),
        "new working net_registry must miss Cache::matches despite a warm session cache"
    );

    // 1. Fencing a track on the unpromoted net with its own derived target is refused and does
    //    not mutate the session net registry.
    let same_net_err = fence(&mut s, json!({"target": derived_shield, "tracks": [shield_leg], "dry_run": true})).unwrap_err();
    assert!(
        matches!(&same_net_err, CommandError::InvalidParams(msg) if msg.contains("different from the fenced track")),
        "expected same-net refusal for unpromoted derived target, got {same_net_err:?}"
    );
    assert_eq!(s.project().unwrap().net_registry.records.len(), before_records);

    // A row on the left misses the shield track. Neither an all-skipped apply nor a preview
    // publishes a private registry promotion, even though the right-hand row is placeable.
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let skipped = fence(&mut s, json!({"target": derived_shield, "tracks": [sig_leg], "sides": "left"})).unwrap();
    assert_eq!(skipped["fence"]["placed"], 0);
    assert_eq!(skipped["fence"]["skipped"].as_array().unwrap().len(), 4);
    assert_eq!(skipped["fence"].get("net"), Some(&Value::Null));
    let params = json!({"target": derived_shield, "tracks": [sig_leg], "sides": "right", "dry_run": true});
    let preview = fence(&mut s, params.clone()).unwrap();
    assert_eq!(preview["fence"]["placed"], 4);
    assert_eq!(preview["fence"].get("net"), Some(&Value::Null));
    assert_eq!(fence(&mut s, params).unwrap(), preview);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    assert_eq!(s.project().unwrap().net_registry.records.len(), before_records);

    let applied = fence(&mut s, json!({"target": derived_shield, "tracks": [sig_leg], "sides": "right"})).unwrap();
    assert_eq!(applied["fence"]["placed"], 4);
    let net: Uuid = serde_json::from_value(applied["fence"]["net"].clone()).unwrap();
    let saved = decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap();
    assert_eq!(saved.net_registry.records.len(), before_records + 1);
    assert_ne!(net, zone_net);
    assert!(saved.net_registry.record(net).is_some());
    assert_eq!(saved.board.vias.len(), 4);
    assert!(saved.board.vias.iter().all(|via| via.net_assignment.is_some_and(|assignment| assignment.net == net)));
    assert_eq!(findings(&s), baseline);
}

/// Stepping a differential-pair fence planner with `budget = 1` suspends during pair geometry
/// validation before DRC begins and honors cancellation immediately.
#[test]
fn pair_fence_planner_steps_and_cancels_during_geometry_validation() {
    let mut fx = fence_fixture(2);
    let pair_id = Uuid::from_u128(0x00da_0c01);
    fx.session
        .apply(
            CREATE_PAIR,
            &json!({
                "pair": pair_id,
                "name": "DIFF_COOP",
                "positive": fx.sig_p_net,
                "negative": fx.sig_n_net,
                "expected_revision": fx.session.revision(),
            }),
        )
        .unwrap();

    add_net_via(&mut fx.session, pt(-5_000_000, 0), &fx.sig_p_target);
    add_track(&mut fx.session, fx.copper[0], pt(-5_000_000, 0), pt(0, 0));
    add_net_via(&mut fx.session, pt(-5_000_000, 1_500_000), &fx.sig_n_target);
    // Route the negative member on the second copper layer so its double crossover in board
    // projection is a valid board edit (no copper short) that pair geometry validation must catch.
    add_track(&mut fx.session, fx.copper[1], pt(-5_000_000, 1_500_000), pt(-2_000_000, 400_000));
    add_track(&mut fx.session, fx.copper[1], pt(-2_000_000, 400_000), pt(0, 400_000));

    // 17 legs per member => 36-edge boundary. Matching start/end sides pass the endpoint check and
    // scan >= 384 contact pairs (> 12 batches) before reaching the crossover near the
    // end, proving step(1) yields inside pair geometry validation before DRC ever starts.
    let mut pos_tracks = Vec::with_capacity(17);
    let mut neg_tracks = Vec::with_capacity(17);
    for i in 0..17i64 {
        let x0 = i * 500_000;
        let x1 = (i + 1) * 500_000;
        pos_tracks.push(add_track(&mut fx.session, fx.copper[0], pt(x0, 0), pt(x1, 0)));
    }
    for i in 0..14i64 {
        let x0 = i * 500_000;
        let x1 = (i + 1) * 500_000;
        neg_tracks.push(add_track(&mut fx.session, fx.copper[1], pt(x0, 400_000), pt(x1, 400_000)));
    }
    neg_tracks.push(add_track(&mut fx.session, fx.copper[1], pt(7_000_000, 400_000), pt(7_500_000, -400_000)));
    neg_tracks.push(add_track(&mut fx.session, fx.copper[1], pt(7_500_000, -400_000), pt(8_000_000, 400_000)));
    neg_tracks.push(add_track(&mut fx.session, fx.copper[1], pt(8_000_000, 400_000), pt(8_500_000, 400_000)));

    let snapshot = fx.session.snapshot().unwrap();
    let target = snapshot.board_target().unwrap();
    let params = Arc::new(json!({
        "board": target.board,
        "expected_revision": fx.session.revision(),
        "target": fx.gnd_target,
        "pair": pair_id,
        "positive_tracks": pos_tracks,
        "negative_tracks": neg_tracks,
        "offset_nm": 500_000,
        "pitch_nm": 1_000_000,
        "via_diameter_nm": 400_000,
        "via_drill_nm": 200_000,
        "group": Uuid::from_u128(0x00fe_0c01),
    }));

    // With budget = 1, the crossing pair still yields across contact batches before failing.
    let mut stepping = Planner::fence_route_with_browser_isolation(snapshot.clone(), target, params.clone(), Arc::new(AtomicBool::new(false)), false);
    assert!(stepping.step(1).is_none(), "pair geometry validation must suspend within budget = 1");
    assert_eq!(stepping.completed(), 1);
    let final_err = loop {
        if let Some(done) = stepping.step(1) {
            break done.unwrap_err();
        }
    };
    assert!(matches!(final_err, CommandError::InvalidParams(_)), "expected crossing refusal, got {final_err:?}");
    assert!(stepping.completed() >= 10, "expected multiple cooperative geometry batches, got {}", stepping.completed());

    // Canceling after the first suspended geometry batch aborts immediately with cancellation.
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let mut canceling = Planner::fence_route_with_browser_isolation(snapshot, target, params, cancel_flag.clone(), false);
    assert!(canceling.step(1).is_none());
    cancel_flag.store(true, std::sync::atomic::Ordering::Release);
    assert!(matches!(
        canceling.step(1),
        Some(Err(CommandError::Unavailable(msg))) if msg.contains("canceled")
    ));
}

/// A differential pair whose member has an adjacent line-arc self-crossing beyond its shared
/// endpoint is refused even when only the opposite member's outward side is requested.
#[test]
fn pair_fence_refuses_adjacent_line_arc_self_crossing_even_for_opposite_side() {
    let mut fx = fence_fixture_with_outline(2, rect_mm(-20, -20, 30, 30));
    let pair_id = Uuid::from_u128(0x00da_0c02);
    fx.session
        .apply(
            CREATE_PAIR,
            &json!({
                "pair": pair_id,
                "name": "DIFF_ADJ_CROSS",
                "positive": fx.sig_p_net,
                "negative": fx.sig_n_net,
                "expected_revision": fx.session.revision(),
            }),
        )
        .unwrap();

    // Member A (positive): line (-10, 4) -> (3, 4), then CW arc centered at (0, 0) ending at (0, -5).
    // The arc crosses the straight track again at (-3, 4).
    add_net_via(&mut fx.session, pt(-10_000_000, 4_000_000), &fx.sig_p_target);
    let pos_line = add_track(&mut fx.session, fx.copper[0], pt(-10_000_000, 4_000_000), pt(3_000_000, 4_000_000));
    let pos_arc_id = Uuid::from_u128(0x000a_0c02);
    let pos_arc = ArcTrack {
        id: pos_arc_id,
        layer: fx.copper[0],
        width_nm: 150_000,
        center: pt(0, 0),
        start: pt(3_000_000, 4_000_000),
        end: pt(0, -5_000_000),
        direction: Direction::Clockwise,
    };
    fx.session
        .apply(SET_ARCS, &json!({"board": view(&fx.session).target.board, "expected_revision": fx.session.revision(), "arcs": [pos_arc]}))
        .unwrap();

    // Member B (negative): clean line (-10, 10) -> (10, 10).
    add_net_via(&mut fx.session, pt(-10_000_000, 10_000_000), &fx.sig_n_target);
    let neg_line = add_track(&mut fx.session, fx.copper[0], pt(-10_000_000, 10_000_000), pt(10_000_000, 10_000_000));

    reference_plane(&mut fx);

    for sides in ["left", "right", "both"] {
        let err = fence(
            &mut fx.session,
            json!({
                "target": fx.gnd_target,
                "pair": pair_id,
                "positive_tracks": [pos_line, pos_arc_id],
                "negative_tracks": [neg_line],
                "sides": sides,
            }),
        )
        .unwrap_err();
        assert!(matches!(err, CommandError::InvalidParams(ref msg) if msg.contains("cross")), "sides={sides}: got {err:?}");
    }
}
