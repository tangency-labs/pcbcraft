//! Tests for `pcb.solve_routed_net`: deterministic grouping, parity with direct single-section
//! microstrip/stripline solvers, missing/unsupported reporting, geometry-only bounded coupling,
//! hatched-reference refusal, explicit reference profiles, and strict read-only guarantees.

use super::*;
use crate::{
    ADD_TRACKS, ADD_VIA, CONNECT_PINS, PLACE_SYMBOL, SessionScope,
    board::{
        arc::SET_ARCS,
        impedance::{ESTIMATE_IMPEDANCE, SOLVE_ROUTED_NET},
        padstack::copper_order,
        power::tests::command::drop_command::net_pads,
        reference_intent::{ReferenceProfile, ReferenceTarget, SignalReferences},
        route_length::MEASURE_ROUTES,
        setup::CopperRole,
        track::tests::view,
        zones::{ADD_ZONE, Hatch, Options as ZoneOptions},
    },
    schematic::Point,
};

struct FourLayerFixture {
    session: Session,
    board: Uuid,
    l1: Uuid,
    l2: Uuid,
    l3: Uuid,
    l4: Uuid,
    net_a: Value,
    net_b: Value,
    pad_a0: Point,
    pad_a2: Point,
}

/// Build a 4-layer routed fixture through shared production commands:
/// L1 (front signal), D1 (150 um), L2 (plane), D2 (150 um), L3 (inner signal), D3 (150 um), L4 (back plane),
/// with FR4 material (Dk = 4.2 at 1 GHz) and 20 um solder mask (Dk = 3.8) on both outer sides.
fn four_layer_fixture() -> FourLayerFixture {
    let mut session = crate::board::ratsnest::tests::fixture();
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    session
        .apply(
            CONNECT_PINS,
            &json!({
                "from": {"symbol": symbols[1], "terminal": "2"},
                "to": {"symbol": symbols[2], "terminal": "2"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "resolve_existing_footprints": true, "expected_revision": session.revision()}))
        .unwrap();

    let mat = material_with_reports("FR4-42", vec![dielectric_report(Some(4_200_000), Some(18_000), Some(1_000_000_000))]);
    let mat_ref = mat.reference();
    let mut setup_json = serde_json::to_value(session.project().unwrap().board_setup().unwrap()).unwrap();
    setup_json["materials"] = json!([mat]);
    for (idx, role) in [(0, CopperRole::Signal), (2, CopperRole::Plane), (4, CopperRole::Signal), (6, CopperRole::Plane)] {
        setup_json["stackup"]["strata"][idx]["thickness_nm"] = json!(35_000);
        setup_json["stackup"]["strata"][idx]["thickness_tolerance_nm"] = json!(3_000);
        setup_json["stackup"]["strata"][idx]["thickness_basis"] = json!(ThicknessBasis::Nominal);
        setup_json["stackup"]["strata"][idx]["role"] = json!(role);
    }
    for idx in [1, 3, 5] {
        setup_json["stackup"]["strata"][idx]["thickness_nm"] = json!(150_000);
        setup_json["stackup"]["strata"][idx]["thickness_tolerance_nm"] = json!(10_000);
        setup_json["stackup"]["strata"][idx]["construction"] = json!(Construction::Core { material: Some(mat_ref), glass_construction: None });
    }
    setup_json["stackup"]["front_solder_mask"] = json!({"thickness_nm": 20_000, "dk_millionths": 3_800_000});
    setup_json["stackup"]["back_solder_mask"] = json!({"thickness_nm": 20_000, "dk_millionths": 3_800_000});
    apply_setup(&mut session, setup_json);
    session.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision": session.revision()})).unwrap();

    let board = view(&session).target.board;
    let layers = copper_order(view(&session).setup().unwrap());
    assert_eq!(layers.len(), 4);
    let (_, pads_a, net_a) = net_pads(&session);
    let (pad_a0, pad_a2) = (pads_a[0].2, pads_a[2].2);

    // Second persistent net (distinct from net_a).
    let project = session.project().unwrap();
    let other_record = project.net_registry.records.iter().find(|record| json!(record.id) != net_a["net"]).expect("second persistent net");
    let net_b = json!({"kind": "persistent", "project": project.id, "scope": project.net_scope(), "net": other_record.id});

    FourLayerFixture { session, board, l1: layers[0], l2: layers[1], l3: layers[2], l4: layers[3], net_a, net_b, pad_a0, pad_a2 }
}

/// Add a single polyline of tracks on one layer and return the IDs of newly added tracks.
fn add_tracks(session: &mut Session, board: Uuid, layer: Uuid, width_nm: i64, points: &[Point]) -> Vec<Uuid> {
    let before: std::collections::BTreeSet<Uuid> = view(session).tracks().iter().map(|track| track.id).collect();
    session
        .apply(ADD_TRACKS, &json!({"board": board, "layer": layer, "points": points, "width_nm": width_nm, "expected_revision": session.revision()}))
        .unwrap();
    view(session).tracks().iter().map(|track| track.id).filter(|id| !before.contains(id)).collect()
}

/// Add a through via at `at`.
fn add_via(session: &mut Session, board: Uuid, at: Point) {
    session
        .apply(
            ADD_VIA,
            &json!({"board": board, "at": at, "via_diameter_nm": 500_000, "via_drill_nm": 300_000, "expected_revision": session.revision()}),
        )
        .unwrap();
}

/// Add a through via at `at` assigned explicitly to `target`.
fn add_net_via(session: &mut Session, board: Uuid, target: &Value, at: Point) {
    let params = json!({
        "board": board,
        "target": target,
        "at": at,
        "via_diameter_nm": 500_000,
        "via_drill_nm": 300_000,
        "expected_revision": session.revision(),
    });
    session.apply(ADD_VIA, &params).unwrap();
}

/// Route a two-layer net (L1 microstrip 0.2 mm + via + L3 symmetric stripline 0.15 mm) and verify
/// each group's impedance matches direct single-section solves byte-for-byte (0 ppm difference).
#[test]
fn two_layer_net_reports_two_groups_matching_direct_solves() {
    let mut f = four_layer_fixture();
    let start = Point { x_nm: 40_000_000, y_nm: 40_000_000 };
    let via = Point { x_nm: 50_000_000, y_nm: 40_000_000 };
    let inner_end = Point { x_nm: 50_000_000, y_nm: 48_000_000 };
    add_net_via(&mut f.session, f.board, &f.net_a, start);
    add_via(&mut f.session, f.board, via);
    let front_ids = add_tracks(&mut f.session, f.board, f.l1, 200_000, &[start, via]);
    let inner_ids = add_tracks(&mut f.session, f.board, f.l3, 150_000, &[via, inner_end]);
    assert_eq!(front_ids.len(), 1);
    assert_eq!(inner_ids.len(), 1);

    let selector = json!({"frequency_hz": 1_000_000_000});
    let reply = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a, "selector": selector})).unwrap();
    let report = &reply["routed_impedance"];
    assert_eq!(report["version"], REPORT_VERSION);
    assert_eq!(report["board"]["board"], json!(f.board));
    assert_eq!(report["mode"], "single");
    assert_eq!(report["status"], "estimated");
    assert_eq!(report["unverified"], true);
    assert_eq!(report["label"], UNVERIFIED_LABEL);
    assert_eq!(report["reasons"], json!([]));
    assert_eq!(report["group_count"], 2);
    assert_eq!(report["solved_groups"], 2);
    assert_eq!(report["unsolved_groups"], 0);
    assert_eq!(report["not_solved"], json!([]));
    assert_eq!(report["total_length_nm"], 18_000_000);

    // Compare total length with shared pcb.measure_routes.
    let measured = f.session.execute(MEASURE_ROUTES, &json!({"board": f.board, "target": f.net_a})).unwrap();
    assert_eq!(report["total_length_nm"], measured["route_length"]["totals"]["length_nm"]);

    let groups = report["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2);

    // Group 0: outer layer L1 microstrip -> must match direct pcb.estimate_impedance identically.
    assert_eq!(groups[0]["layer"], json!(f.l1));
    assert_eq!(groups[0]["width_nm"], 200_000);
    assert_eq!(groups[0]["length_nm"], 10_000_000);
    assert_eq!(groups[0]["tracks"], json!(front_ids));
    assert_eq!(groups[0]["arcs"], json!([]));
    assert_eq!(groups[0]["topology"], "surface_microstrip");
    assert_eq!(groups[0]["status"], "estimated");
    let direct_outer = f.session.execute(ESTIMATE_IMPEDANCE, &json!({"board": f.board, "track": front_ids[0]})).unwrap();
    assert_eq!(groups[0]["result"], direct_outer["impedance"]);
    let z0_outer = groups[0]["result"]["estimate"]["z0_ohms"].as_f64().unwrap();
    assert!(z0_outer > 20.0 && z0_outer < 120.0, "unexpected outer Z0: {z0_outer}");

    // Group 1: inner layer L3 stripline -> must match direct pcb.calculate_impedance identically.
    assert_eq!(groups[1]["layer"], json!(f.l3));
    assert_eq!(groups[1]["width_nm"], 150_000);
    assert_eq!(groups[1]["length_nm"], 8_000_000);
    assert_eq!(groups[1]["tracks"], json!(inner_ids));
    assert_eq!(groups[1]["arcs"], json!([]));
    assert_eq!(groups[1]["topology"], "symmetric_stripline");
    assert_eq!(groups[1]["status"], "estimated");
    let direct_inner = f
        .session
        .execute(
            CALCULATE_IMPEDANCE,
            &json!({
                "board": f.board,
                "signal_layer": f.l3,
                "reference_layers": [f.l2, f.l4],
                "topology": "symmetric_stripline",
                "mode": "forward",
                "width_nm": 150_000,
                "selector": selector,
            }),
        )
        .unwrap();
    assert_eq!(groups[1]["result"], direct_inner["impedance"]);
    let z0_inner = groups[1]["result"]["estimate"]["z0_ohms"].as_f64().unwrap();
    assert!(z0_inner > 20.0 && z0_inner < 120.0, "unexpected inner Z0: {z0_inner}");

    // Neither top-level nor any group may ever claim qualified or external status.
    assert_ne!(report["status"], "qualified");
    assert_eq!(report["label"], UNVERIFIED_LABEL);
    for group in groups {
        assert_ne!(group["status"], "qualified");
        assert_ne!(group["result"]["status"], "qualified");
        assert_ne!(group["result"]["status"], "external");
        if let Some(label) = group["result"].get("label") {
            assert_eq!(label, UNVERIFIED_LABEL);
        }
    }
}

/// An inner track narrower than 0.35 of the plane spacing (100 um between planes 335 um apart)
/// gets the estimate `pcb.calculate_impedance` gives for it.
#[test]
fn narrow_inner_track_matches_the_direct_solve() {
    let mut f = four_layer_fixture();
    let start = Point { x_nm: 40_000_000, y_nm: 40_000_000 };
    let end = Point { x_nm: 50_000_000, y_nm: 40_000_000 };
    add_net_via(&mut f.session, f.board, &f.net_a, start);
    add_tracks(&mut f.session, f.board, f.l3, 100_000, &[start, end]);

    let selector = json!({"frequency_hz": 1_000_000_000});
    let reply = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a, "selector": selector})).unwrap();
    let groups = reply["routed_impedance"]["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["status"], "estimated");
    let direct = f
        .session
        .execute(
            CALCULATE_IMPEDANCE,
            &json!({
                "board": f.board,
                "signal_layer": f.l3,
                "reference_layers": [f.l2, f.l4],
                "topology": "symmetric_stripline",
                "mode": "forward",
                "width_nm": 100_000,
                "selector": selector,
            }),
        )
        .unwrap();
    assert_eq!(groups[0]["result"], direct["impedance"]);
}

/// Multiple straight tracks and a circular arc sharing `(layer, width_nm)` merge into one group,
/// while a different width on the same layer forms a separate deterministically ordered group,
/// and total length matches `pcb.measure_routes`.
#[test]
fn same_width_segments_merge_into_one_group_including_arcs() {
    let mut f = four_layer_fixture();
    let start = Point { x_nm: 40_000_000, y_nm: 40_000_000 };
    let mid = Point { x_nm: 44_000_000, y_nm: 40_000_000 };
    let arc_center = Point { x_nm: 44_000_000, y_nm: 42_000_000 };
    let arc_end = Point { x_nm: 46_000_000, y_nm: 42_000_000 };
    let tail = Point { x_nm: 49_000_000, y_nm: 42_000_000 };
    let wide_end = Point { x_nm: 54_000_000, y_nm: 42_000_000 };

    add_net_via(&mut f.session, f.board, &f.net_a, start);
    let t1 = add_tracks(&mut f.session, f.board, f.l1, 200_000, &[start, mid]);
    let arc_id = Uuid::from_u128(0x736f6c76_0000_4000_8000_000000000001);
    f.session
        .apply(
            SET_ARCS,
            &json!({
                "board": f.board,
                "arcs": [{
                    "id": arc_id,
                    "layer": f.l1,
                    "width_nm": 200_000,
                    "center": arc_center,
                    "start": mid,
                    "end": arc_end,
                    "direction": "clockwise",
                }],
                "expected_revision": f.session.revision(),
            }),
        )
        .unwrap();
    let t2 = add_tracks(&mut f.session, f.board, f.l1, 200_000, &[arc_end, tail]);
    let t3 = add_tracks(&mut f.session, f.board, f.l1, 300_000, &[tail, wide_end]);

    let reply = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a})).unwrap();
    let report = &reply["routed_impedance"];
    assert_eq!(report["status"], "estimated");
    assert_eq!(report["group_count"], 2);
    let groups = report["groups"].as_array().unwrap();

    // First group: 200_000 nm merges both tracks and the quarter-circle arc.
    assert_eq!(groups[0]["width_nm"], 200_000);
    assert_eq!(groups[0]["tracks"].as_array().unwrap().len(), 2);
    assert!(groups[0]["tracks"].as_array().unwrap().contains(&json!(t1[0])));
    assert!(groups[0]["tracks"].as_array().unwrap().contains(&json!(t2[0])));
    assert_eq!(groups[0]["arcs"], json!([arc_id]));
    let expected_arc_nm = (2_000_000.0 * std::f64::consts::FRAC_PI_2).round() as i64;
    assert!((groups[0]["length_nm"].as_i64().unwrap() - (4_000_000 + 3_000_000 + expected_arc_nm)).abs() <= 1);

    // Second group: 300_000 nm straight track.
    assert_eq!(groups[1]["width_nm"], 300_000);
    assert_eq!(groups[1]["tracks"], json!(t3));
    assert_eq!(groups[1]["arcs"], json!([]));
    assert_eq!(groups[1]["length_nm"], 5_000_000);

    // Total length agrees with shared route_length measurement.
    let measured = f.session.execute(MEASURE_ROUTES, &json!({"board": f.board, "target": f.net_a})).unwrap();
    let measured_nm = measured["route_length"]["totals"]["length_nm"].as_i64().unwrap();
    assert!((report["total_length_nm"].as_i64().unwrap() - measured_nm).abs() <= 1);
}

/// Changing L2 to `signal` removes the automatic reference plane for both L1 (front microstrip)
/// and L3 (inner stripline), so both groups report explicit `unsupported` with reasons and no Z0.
#[test]
fn signal_role_neighbor_rejects_both_outer_and_inner_groups() {
    let mut f = four_layer_fixture();
    let mut setup_json = serde_json::to_value(f.session.project().unwrap().board_setup().unwrap()).unwrap();
    // Change L2 from plane to signal so neither L1 nor L3 has an adjacent reference plane on L2.
    setup_json["stackup"]["strata"][2]["role"] = json!(CopperRole::Signal);
    apply_setup(&mut f.session, setup_json);

    let via = Point { x_nm: f.pad_a0.x_nm + 5_000_000, y_nm: f.pad_a0.y_nm };
    let inner_end = Point { x_nm: via.x_nm, y_nm: via.y_nm + 5_000_000 };
    add_via(&mut f.session, f.board, via);
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &[f.pad_a0, via]);
    add_tracks(&mut f.session, f.board, f.l3, 150_000, &[via, inner_end]);

    let reply = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a})).unwrap();
    let report = &reply["routed_impedance"];
    assert_eq!(report["status"], "unsupported");
    assert_eq!(report["solved_groups"], 0);
    assert_eq!(report["unsolved_groups"], 2);
    assert_eq!(report["not_solved"].as_array().unwrap().len(), 2);

    let groups = report["groups"].as_array().unwrap();
    for group in groups {
        assert_eq!(group["status"], "unsupported");
        assert!(group["topology"].is_null());
        assert!(group["result"].get("estimate").is_none());
        let reason = group["result"]["reasons"][0].as_str().unwrap();
        assert!(reason.contains("role signal") && reason.contains("no registered model"), "{reason}");
    }
}

/// A net with a genuinely supported front outer layer (L1 over plane L2), an inner layer missing
/// its lower reference plane (L3 above signal L4), and a back outer layer whose inward neighbor
/// L3 has role `signal` reports `partial`, estimating only L1 and explicitly rejecting L3 and L4.
#[test]
fn partial_coverage_with_supported_front_and_rejected_inner_and_back_groups() {
    let mut f = four_layer_fixture();
    let mut setup_json = serde_json::to_value(f.session.project().unwrap().board_setup().unwrap()).unwrap();
    // Keep L2 as Plane (valid reference for L1), change L4 to Signal (breaks L3's lower reference;
    // L4 itself also sees L3 with role Signal as its inward neighbor).
    setup_json["stackup"]["strata"][6]["role"] = json!(CopperRole::Signal);
    apply_setup(&mut f.session, setup_json);

    let via1 = Point { x_nm: f.pad_a0.x_nm + 5_000_000, y_nm: f.pad_a0.y_nm };
    let via2 = Point { x_nm: via1.x_nm, y_nm: via1.y_nm + 5_000_000 };
    let back_end = Point { x_nm: via2.x_nm + 4_000_000, y_nm: via2.y_nm };
    add_via(&mut f.session, f.board, via1);
    add_via(&mut f.session, f.board, via2);
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &[f.pad_a0, via1]);
    add_tracks(&mut f.session, f.board, f.l3, 150_000, &[via1, via2]);
    add_tracks(&mut f.session, f.board, f.l4, 200_000, &[via2, back_end]);

    let reply = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a})).unwrap();
    let report = &reply["routed_impedance"];
    assert_eq!(report["status"], "partial");
    assert_eq!(report["group_count"], 3);
    assert_eq!(report["solved_groups"], 1);
    assert_eq!(report["unsolved_groups"], 2);
    assert_eq!(report["not_solved"].as_array().unwrap().len(), 2);

    let groups = report["groups"].as_array().unwrap();
    assert_eq!(groups[0]["layer"], json!(f.l1));
    assert_eq!(groups[0]["status"], "estimated");
    assert!(groups[0]["result"]["estimate"]["z0_ohms"].as_f64().is_some_and(|z| z > 0.0));

    for (idx, expected_dir) in [(1, "below"), (2, "above")] {
        assert_eq!(groups[idx]["status"], "unsupported");
        assert!(groups[idx]["topology"].is_null());
        assert!(groups[idx]["result"].get("estimate").is_none());
        let reason = groups[idx]["result"]["reasons"][0].as_str().unwrap();
        assert!(reason.contains(expected_dir) && reason.contains("role signal") && reason.contains("no registered model"), "group {idx}: {reason}");
    }
}

/// A board without an initialized stackup reports `missing_input` with an explicit reason and
/// no Z0 rather than fabricating a stackup.
#[test]
fn no_stackup_reports_missing_setup() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "No stackup", "create_board": true})).unwrap();
    for x in 0..2 {
        session
            .apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": x * 25_400_000, "y_nm": 0, "expected_revision": session.revision()}))
            .unwrap();
    }
    let pins: Vec<Value> = session.project().unwrap().symbols().iter().map(|s| json!({"symbol": s.id(), "terminal": "1"})).collect();
    session.apply(CONNECT_PINS, &json!({"from": pins[0], "to": pins[1], "expected_revision": session.revision()})).unwrap();
    let project = session.project().unwrap();
    let board = project.board_target().unwrap().board;
    let target = json!({"kind": "persistent", "project": project.id, "scope": project.net_scope(), "net": project.net_registry.records[0].id});

    let reply = session.execute(SOLVE_ROUTED_NET, &json!({"board": board, "target": target})).unwrap();
    let report = &reply["routed_impedance"];
    assert_eq!(report["status"], "missing_input");
    assert_eq!(report["unverified"], true);
    assert!(report["reasons"][0].as_str().unwrap().contains("no initialized stackup setup"));
    assert_eq!(report["groups"], json!([]));
}

/// Unknown nets fail with `NotFound`, and a known net with no routed copper returns `empty` with
/// zero groups and zero length.
#[test]
fn unknown_net_not_found_and_empty_net_gives_no_groups() {
    let mut f = four_layer_fixture();
    let mut unknown = f.net_a.clone();
    unknown["net"] = json!(Uuid::from_u128(0xdeadbeef_0000_4000_8000_000000000001));
    let err = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": unknown})).unwrap_err();
    assert!(matches!(err, CommandError::NotFound(_)), "{err:?}");

    let reply = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_b})).unwrap();
    let report = &reply["routed_impedance"];
    assert_eq!(report["status"], "empty");
    assert_eq!(report["unverified"], true);
    assert_eq!(report["group_count"], 0);
    assert_eq!(report["solved_groups"], 0);
    assert_eq!(report["unsolved_groups"], 0);
    assert_eq!(report["total_length_nm"], 0);
    assert_eq!(report["groups"], json!([]));
    assert_eq!(report["not_solved"], json!([]));
}

/// Nearest-neighbour proximity is strictly geometry only (edge-to-edge gap to another net on the
/// same layer), never computes coupled impedance, and respects the caller's `search_nm` bound.
#[test]
fn coupling_is_geometry_only_and_bounded() {
    let mut f = four_layer_fixture();
    // Place isolated via anchors far from all footprints so pad geometry cannot interfere.
    let a_start = Point { x_nm: 50_000_000, y_nm: 50_000_000 };
    let a_end = Point { x_nm: 60_000_000, y_nm: 50_000_000 };
    add_net_via(&mut f.session, f.board, &f.net_a, a_start);
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &[a_start, a_end]);

    // Route net B on L1 parallel to net A at center-to-center 350_000 nm (edge-to-edge = 150_000 nm).
    let b_via = Point { x_nm: 52_000_000, y_nm: 55_000_000 };
    let b_start = Point { x_nm: 52_000_000, y_nm: 50_350_000 };
    let b_end = Point { x_nm: 58_000_000, y_nm: 50_350_000 };
    add_net_via(&mut f.session, f.board, &f.net_b, b_via);
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &[b_via, b_start, b_end]);

    let default_reply = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a})).unwrap();
    let coupling = &default_reply["routed_impedance"]["groups"][0]["coupling"];
    assert_eq!(coupling["basis"], "geometry_only");
    assert_eq!(coupling["coupled_impedance_calculated"], false);
    assert_eq!(coupling["search_nm"], super::super::routed::DEFAULT_COUPLING_SEARCH_NM);
    assert_eq!(coupling["nearest_gap_nm"], 150_000);
    assert!(coupling["nearest_unknown_gap_nm"].is_null());
    assert!(coupling["nearest_conflicting_gap_nm"].is_null());
    assert_eq!(coupling["truncated"], false);
    assert_eq!(coupling["zones_omitted"], false);

    // Narrow search radius below 150_000 nm excludes the neighbour cleanly.
    let tight_reply = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a, "search_nm": 100_000})).unwrap();
    let tight_coupling = &tight_reply["routed_impedance"]["groups"][0]["coupling"];
    assert_eq!(tight_coupling["search_nm"], 100_000);
    assert!(tight_coupling["nearest_gap_nm"].is_null());

    // Out-of-range search_nm is refused at validation.
    for bad in [json!(0), json!(-1), json!(100_000_001)] {
        let err = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a, "search_nm": bad})).unwrap_err();
        assert!(matches!(err, CommandError::InvalidParams(_)), "{bad}: {err:?}");
    }
}

/// A continuous route can exhaust the visit budget without a single foreign-net gap.
#[test]
fn coupling_charges_same_island_candidates() {
    let mut f = four_layer_fixture();
    let points: Vec<_> = (0..=257).map(|i| Point { x_nm: 50_000_000 + i * 500_000, y_nm: 50_000_000 + (i % 2) * 500_000 }).collect();
    add_net_via(&mut f.session, f.board, &f.net_a, points[0]);
    // Each add accepts at most 256 vertices; share the joining endpoint.
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &points[..=128]);
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &points[128..]);
    let reply = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a})).unwrap();
    let coupling = &reply["routed_impedance"]["groups"][0]["coupling"];
    assert_eq!(coupling["truncated"], true);
    assert!(coupling["nearest_gap_nm"].is_null());
}

/// A zone outline is not a measured copper edge, and a complete scan of tracks is not full coverage.
#[test]
fn coupling_discloses_omitted_same_layer_zone() {
    let mut f = four_layer_fixture();
    let start = Point { x_nm: 50_000_000, y_nm: 50_000_000 };
    add_net_via(&mut f.session, f.board, &f.net_a, start);
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &[start, Point { x_nm: 60_000_000, y_nm: start.y_nm }]);
    let points = [(52, 51), (58, 51), (58, 55), (52, 55)].map(|(x, y)| json!({"x_nm": x * 1_000_000, "y_nm": y * 1_000_000}));
    let params = json!({
        "board": f.board, "layer": f.l1, "target": f.net_b, "points": points,
        "options": ZoneOptions::default(), "expected_revision": f.session.revision(),
    });
    f.session.apply(ADD_ZONE, &params).unwrap();
    let reply = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a})).unwrap();
    let coupling = &reply["routed_impedance"]["groups"][0]["coupling"];
    assert_eq!(coupling["zones_omitted"], true);
    assert_eq!(coupling["truncated"], false);
    assert!(coupling["nearest_gap_nm"].is_null());
    assert!(coupling["note"].as_str().unwrap().contains("filled-zone copper"));
}

/// Unassigned (unknown-membership) and conflicting-net copper never pollute `nearest_gap_nm`
/// (the advertised other-net metric): a nearer unassigned trace produces `nearest_gap_nm: null`
/// when alone, does not replace a farther identified foreign-net trace when both are present, and
/// a conflicting-net island is reported separately in `nearest_conflicting_gap_nm`.
#[test]
fn coupling_distinguishes_other_net_from_unknown_and_conflicting_copper() {
    let mut f = four_layer_fixture();
    // Create a third persistent net so we can form a conflicting-net island without touching net_a.
    for x in [60_000_000, 80_000_000] {
        f.session
            .apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": x, "y_nm": 20_000_000, "expected_revision": f.session.revision()}))
            .unwrap();
    }
    let extra_syms: Vec<_> = f.session.project().unwrap().symbols.iter().rev().take(2).map(|symbol| symbol.id()).collect();
    f.session
        .apply(
            CONNECT_PINS,
            &json!({
                "from": {"symbol": extra_syms[0], "terminal": "1"},
                "to": {"symbol": extra_syms[1], "terminal": "1"},
                "expected_revision": f.session.revision(),
            }),
        )
        .unwrap();
    let promote = json!({"anchor": {"symbol": extra_syms[0], "terminal": "1"}, "expected_revision": f.session.revision()});
    f.session.apply(crate::nets::PROMOTE, &promote).unwrap();
    let project = f.session.project().unwrap();
    let net_c_record = project
        .net_registry
        .records
        .iter()
        .find(|record| json!(record.id) != f.net_a["net"] && json!(record.id) != f.net_b["net"])
        .expect("third persistent net");
    let net_c = json!({"kind": "persistent", "project": project.id, "scope": project.net_scope(), "net": net_c_record.id});

    // Place net A trace far from footprints.
    let a_start = Point { x_nm: 50_000_000, y_nm: 50_000_000 };
    let a_end = Point { x_nm: 60_000_000, y_nm: 50_000_000 };
    add_net_via(&mut f.session, f.board, &f.net_a, a_start);
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &[a_start, a_end]);

    // 1. Nearer isolated unassigned trace (no net) at center-to-center 280_000 nm (edge gap = 80_000 nm).
    let u_start = Point { x_nm: 52_000_000, y_nm: 50_280_000 };
    let u_end = Point { x_nm: 58_000_000, y_nm: 50_280_000 };
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &[u_start, u_end]);

    let unassigned_only = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a})).unwrap();
    let c1 = &unassigned_only["routed_impedance"]["groups"][0]["coupling"];
    assert!(c1["nearest_gap_nm"].is_null(), "unassigned trace must not count as other-net: {c1}");
    assert_eq!(c1["nearest_unknown_gap_nm"], 80_000);
    assert!(c1["nearest_conflicting_gap_nm"].is_null());

    // 2. Add a farther identified foreign-net trace (net B) at center-to-center 600_000 nm (edge gap = 400_000 nm).
    let b_via = Point { x_nm: 52_000_000, y_nm: 55_000_000 };
    let b_start = Point { x_nm: 52_000_000, y_nm: 50_600_000 };
    let b_end = Point { x_nm: 58_000_000, y_nm: 50_600_000 };
    add_net_via(&mut f.session, f.board, &f.net_b, b_via);
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &[b_via, b_start, b_end]);

    let with_foreign = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a})).unwrap();
    let c2 = &with_foreign["routed_impedance"]["groups"][0]["coupling"];
    assert_eq!(c2["nearest_gap_nm"], 400_000, "farther foreign net must not be masked by nearer unassigned trace: {c2}");
    assert_eq!(c2["nearest_unknown_gap_nm"], 80_000);
    assert!(c2["nearest_conflicting_gap_nm"].is_null());

    // 3. Reopen an existing conflicting-net island (net B + net C shorted together) on the opposite
    //    side of net A at center-to-center 450_000 nm (edge gap = 250_000 nm).
    let conf_b_via = Point { x_nm: 53_000_000, y_nm: 45_000_000 };
    let conf_c_via = Point { x_nm: 58_000_000, y_nm: 45_000_000 };
    let conf_start = Point { x_nm: 53_000_000, y_nm: 49_550_000 };
    let conf_end = Point { x_nm: 57_000_000, y_nm: 49_550_000 };
    let conf_tail = Point { x_nm: 57_000_000, y_nm: 45_000_000 };
    add_net_via(&mut f.session, f.board, &f.net_b, conf_b_via);
    add_net_via(&mut f.session, f.board, &net_c, conf_c_via);
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &[conf_b_via, conf_start, conf_end, conf_tail]);
    let mut conflicting = f.session.snapshot().unwrap().as_ref().clone();
    Arc::make_mut(&mut conflicting.board).vias.iter_mut().find(|via| via.at == conf_c_via).unwrap().at = conf_tail;
    f.session.open_snapshot(Arc::new(conflicting));

    let with_conflict = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a})).unwrap();
    let c3 = &with_conflict["routed_impedance"]["groups"][0]["coupling"];
    assert_eq!(c3["nearest_gap_nm"], 400_000);
    assert_eq!(c3["nearest_unknown_gap_nm"], 80_000);
    assert_eq!(c3["nearest_conflicting_gap_nm"], 250_000);
}

/// Hatched zones on a reference plane make both outer microstrip above it and inner stripline
/// below it report `unsupported` with no Z0.
#[test]
fn hatched_reference_plane_reports_unsupported() {
    let mut f = four_layer_fixture();
    let via = Point { x_nm: f.pad_a0.x_nm + 6_000_000, y_nm: f.pad_a0.y_nm };
    let inner_end = Point { x_nm: via.x_nm + 4_000_000, y_nm: via.y_nm };
    add_via(&mut f.session, f.board, via);
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &[f.pad_a0, via]);
    add_tracks(&mut f.session, f.board, f.l3, 150_000, &[via, inner_end]);

    // Cover both tracks on L2 with a hatched copper zone.
    let min_x = f.pad_a0.x_nm - 2_000_000;
    let max_x = inner_end.x_nm + 2_000_000;
    let min_y = f.pad_a0.y_nm - 2_000_000;
    let max_y = f.pad_a0.y_nm + 2_000_000;
    let points = [(min_x, min_y), (max_x, min_y), (max_x, max_y), (min_x, max_y)].map(|(x_nm, y_nm)| json!({"x_nm": x_nm, "y_nm": y_nm}));
    let hatched = ZoneOptions { hatch: Some(Hatch { line_width_nm: 250_000, gap_nm: 500_000, angle_mdeg: 0 }), ..ZoneOptions::default() };
    let zone_params = json!({
        "board": f.board,
        "layer": f.l2,
        "target": f.net_b,
        "points": points,
        "options": hatched,
        "expected_revision": f.session.revision(),
    });
    f.session.apply(ADD_ZONE, &zone_params).unwrap();

    let reply = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a})).unwrap();
    let report = &reply["routed_impedance"];
    assert_eq!(report["status"], "unsupported");
    assert_eq!(report["solved_groups"], 0);
    assert_eq!(report["unsolved_groups"], 2);
    for group in report["groups"].as_array().unwrap() {
        assert_eq!(group["status"], "unsupported");
        assert_eq!(group["coupling"]["zones_omitted"], false);
        assert!(group["result"].get("estimate").is_none());
        assert!(group["result"]["reasons"][0].as_str().unwrap().contains("hatched"));
    }
}

/// `pcb.solve_routed_net` is strictly read-only: revision, snapshot pointer, inspection, and
/// undo/redo history are unchanged on both full and `SessionScope::ReadOnly` sessions.
#[test]
fn read_only_preserves_revision_snapshot_and_undo_redo_history() {
    let mut f = four_layer_fixture();
    let end = Point { x_nm: f.pad_a0.x_nm + 5_000_000, y_nm: f.pad_a0.y_nm };
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &[f.pad_a0, end]);

    let before_inspect = f.session.inspect();
    let before_snapshot = f.session.snapshot().unwrap();
    let before_rev = f.session.revision();
    let before_root = f.session.history_root_revision();

    let params = json!({"board": f.board, "target": f.net_a});
    let reply = f.session.execute(SOLVE_ROUTED_NET, &params).unwrap();

    assert_eq!(f.session.inspect(), before_inspect);
    assert_eq!((f.session.revision(), f.session.history_root_revision()), (before_rev, before_root));
    assert!(Arc::ptr_eq(&before_snapshot, &f.session.snapshot().unwrap()));

    // ReadOnly session matches writable session's routed_impedance report byte-for-byte.
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(before_snapshot.clone());
    let ro_rev = reader.revision();
    let ro_reply = reader.execute(SOLVE_ROUTED_NET, &params).unwrap();
    assert_eq!(ro_reply["routed_impedance"], reply["routed_impedance"]);
    assert_eq!(reader.revision(), ro_rev);
    assert!(Arc::ptr_eq(&before_snapshot, &reader.snapshot().unwrap()));
    let _ = f.pad_a2;
}

/// Asymmetric stripline dielectric thicknesses, explicit frequency `selector`, and explicit
/// board-local `profile` selection/validation all behave deterministically.
#[test]
fn explicit_reference_profile_and_asymmetric_stripline() {
    let mut f = four_layer_fixture();
    let mat = material_with_reports(
        "FR4-MultiFreq",
        vec![
            dielectric_report(Some(4_200_000), Some(18_000), Some(1_000_000_000)),
            dielectric_report(Some(4_050_000), Some(20_000), Some(10_000_000_000)),
        ],
    );
    let mat_ref = mat.reference();
    let mut setup_json = serde_json::to_value(f.session.project().unwrap().board_setup().unwrap()).unwrap();
    setup_json["materials"] = json!([mat]);
    setup_json["stackup"]["strata"][1]["construction"] = json!(Construction::Core { material: Some(mat_ref), glass_construction: None });
    // Asymmetric inner dielectric heights around L3: D2 = 120 um, D3 = 200 um.
    setup_json["stackup"]["strata"][3]["thickness_nm"] = json!(120_000);
    setup_json["stackup"]["strata"][3]["construction"] = json!(Construction::Core { material: Some(mat_ref), glass_construction: None });
    setup_json["stackup"]["strata"][5]["thickness_nm"] = json!(200_000);
    setup_json["stackup"]["strata"][5]["construction"] = json!(Construction::Core { material: Some(mat_ref), glass_construction: None });

    let ref_net = Uuid::parse_str(f.net_b["net"].as_str().unwrap()).unwrap();
    let complete_profile_id = Uuid::from_u128(0x70726f66_0000_4000_8000_000000000001);
    let incomplete_profile_id = Uuid::from_u128(0x70726f66_0000_4000_8000_000000000002);
    let intent = json!({
        "plane_defaults": [],
        "profiles": [
            ReferenceProfile {
                id: complete_profile_id,
                name: "Complete".to_owned(),
                signals: vec![
                    SignalReferences {
                        signal_layer: f.l1,
                        above: None,
                        below: Some(ReferenceTarget { layer: f.l2, net: ref_net }),
                    },
                    SignalReferences {
                        signal_layer: f.l3,
                        above: Some(ReferenceTarget { layer: f.l2, net: ref_net }),
                        below: Some(ReferenceTarget { layer: f.l4, net: ref_net }),
                    },
                ],
            },
            ReferenceProfile {
                id: incomplete_profile_id,
                name: "FrontOnly".to_owned(),
                signals: vec![SignalReferences {
                    signal_layer: f.l1,
                    above: None,
                    below: Some(ReferenceTarget { layer: f.l2, net: ref_net }),
                }],
            },
        ],
    });
    let setup: BoardSetup = serde_json::from_value(setup_json).unwrap();
    f.session.apply(SET_BOARD_SETUP, &json!({"setup": setup, "reference_intent": intent, "expected_revision": f.session.revision()})).unwrap();

    let via = Point { x_nm: f.pad_a0.x_nm + 5_000_000, y_nm: f.pad_a0.y_nm };
    let inner_end = Point { x_nm: via.x_nm, y_nm: via.y_nm + 6_000_000 };
    add_via(&mut f.session, f.board, via);
    add_tracks(&mut f.session, f.board, f.l3, 200_000, &[via, inner_end]);
    // Connect via to pad_a0 on L1 so the net owns the via and L3 track.
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &[f.pad_a0, via]);

    // Without selector, both L1 (multiple Dk values) and L3 (ambiguous report) report missing_input.
    let no_sel = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a})).unwrap();
    assert_eq!(no_sel["routed_impedance"]["status"], "missing_input");
    assert_eq!(no_sel["routed_impedance"]["groups"][1]["topology"], "asymmetric_stripline");
    assert_eq!(no_sel["routed_impedance"]["groups"][1]["status"], "missing_input");

    // With explicit frequency selector + complete profile, L3 solves as asymmetric_stripline matching direct calculate_impedance.
    let with_sel = f
        .session
        .execute(
            SOLVE_ROUTED_NET,
            &json!({
                "board": f.board,
                "target": f.net_a,
                "selector": {"frequency_hz": 1_000_000_000},
                "profile": complete_profile_id,
            }),
        )
        .unwrap();
    // The selector applies only to stripline. The outer group must point to a command that accepts section.
    let routed = &with_sel["routed_impedance"];
    let outer = &routed["groups"][0];
    assert_eq!(routed["status"], "partial");
    assert_eq!(outer["status"], "missing_input");
    assert_eq!(outer["result"]["status"], "missing_input");
    assert!(outer["result"].get("estimate").is_none());
    let reason = outer["result"]["inputs"]["substrate_dk"]["reason"].as_str().unwrap();
    assert!(reason.contains("update the stackup or use pcb.estimate_impedance with section.dk_millionths"), "{reason}");
    assert!(outer["result"]["reasons"][0].as_str().unwrap().contains(reason));
    assert!(routed["not_solved"][0].as_str().unwrap().contains(reason));
    let params = json!({
        "board": f.board,
        "side": outer["result"]["side"],
        "width_nm": outer["width_nm"],
        "section": {"dk_millionths": 4_200_000},
    });
    let direct_outer = f.session.execute(ESTIMATE_IMPEDANCE, &params).unwrap();
    assert_eq!(direct_outer["impedance"]["status"], "estimated");
    assert_eq!(direct_outer["impedance"]["inputs"]["substrate_dk"]["source"], "request");

    let inner_group = &routed["groups"][1];
    assert_eq!(inner_group["topology"], "asymmetric_stripline");
    assert_eq!(inner_group["status"], "estimated");
    let direct_asym = f
        .session
        .execute(
            CALCULATE_IMPEDANCE,
            &json!({
                "board": f.board,
                "signal_layer": f.l3,
                "reference_layers": [f.l2, f.l4],
                "topology": "asymmetric_stripline",
                "mode": "forward",
                "width_nm": 200_000,
                "selector": {"frequency_hz": 1_000_000_000},
            }),
        )
        .unwrap();
    assert_eq!(inner_group["result"], direct_asym["impedance"]);

    // Incomplete profile leaves L3 unsupported with explicit reason.
    let partial_prof = f
        .session
        .execute(
            SOLVE_ROUTED_NET,
            &json!({
                "board": f.board,
                "target": f.net_a,
                "selector": {"frequency_hz": 1_000_000_000},
                "profile": incomplete_profile_id,
            }),
        )
        .unwrap();
    assert_eq!(partial_prof["routed_impedance"]["groups"][1]["status"], "unsupported");
    assert!(partial_prof["routed_impedance"]["groups"][1]["result"]["reasons"][0].as_str().unwrap().contains("reference profile"));

    // Unknown profile UUID fails with NotFound.
    let missing_prof = f
        .session
        .execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a, "profile": Uuid::from_u128(0xdeadbeef_0000_4000_8000_000000000099)}))
        .unwrap_err();
    assert!(matches!(missing_prof, CommandError::NotFound(_)), "{missing_prof:?}");
}

/// Large-board oversized group list pages deterministically with `offset`/`limit`, stays bounded
/// under both default limits and a tight serialized reply byte budget, and reuses the session's
/// clearance geometry cache across pages on the same snapshot.
#[test]
fn large_board_oversized_group_list_pages_within_budget_and_reuses_cache() {
    use crate::board::impedance::{DEFAULT_GROUP_LIMIT, MAX_GROUP_LIMIT};

    let mut f = four_layer_fixture();
    let origin = Point { x_nm: 10_000_000, y_nm: 10_000_000 };
    add_net_via(&mut f.session, f.board, &f.net_a, origin);

    // Build 230 distinct (L1, width_nm) groups on net A (> MAX_GROUP_LIMIT = 200).
    let total_groups = 230_usize;
    let mut prev = origin;
    for i in 0..total_groups {
        let next = Point { x_nm: prev.x_nm + 1_000_000, y_nm: prev.y_nm };
        let width_nm = 200_000 + (i as i64) * 1_000;
        add_tracks(&mut f.session, f.board, f.l1, width_nm, &[prev, next]);
        prev = next;
    }

    let snapshot = f.session.snapshot().unwrap();
    let board_target = snapshot.resolve_board(Some(&f.board.to_string())).unwrap();
    assert!(f.session.cached_board_geometry(&snapshot, board_target).is_none());

    // Default page returns DEFAULT_GROUP_LIMIT (100) groups and sets next_offset = 100.
    let page0 = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a})).unwrap();
    let r0 = &page0["routed_impedance"];
    assert_eq!(r0["group_count"], total_groups);
    assert_eq!(r0["offset"], 0);
    assert_eq!(r0["limit"], DEFAULT_GROUP_LIMIT);
    assert_eq!(r0["returned_groups"], DEFAULT_GROUP_LIMIT);
    assert_eq!(r0["next_offset"], DEFAULT_GROUP_LIMIT);
    assert_eq!(r0["truncated"], true);
    assert_eq!(r0["total_length_nm"], (total_groups as i64) * 1_000_000);

    // First read populated the snapshot clearance cache; subsequent pages reuse the same Arc.
    let cached_after_p0 = f.session.cached_board_geometry(&snapshot, board_target).expect("geometry should be cached");

    // Walk all pages using next_offset and collect every width_nm without duplicates.
    let mut seen_widths = Vec::with_capacity(total_groups);
    let mut offset = 0_usize;
    loop {
        let reply = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a, "offset": offset})).unwrap();
        let report = &reply["routed_impedance"];
        for group in report["groups"].as_array().unwrap() {
            seen_widths.push(group["width_nm"].as_i64().unwrap());
            assert_eq!(group["track_count"], 1);
            assert_eq!(group["arc_count"], 0);
            assert_eq!(group["segments_truncated"], false);
        }
        match report["next_offset"].as_u64() {
            Some(next) => {
                assert!(next as usize > offset);
                offset = next as usize;
            }
            None => {
                assert_eq!(report["truncated"], false);
                break;
            }
        }
    }
    assert_eq!(seen_widths.len(), total_groups);
    for (i, &w) in seen_widths.iter().enumerate() {
        assert_eq!(w, 200_000 + (i as i64) * 1_000);
    }
    let cached_after_pages = f.session.cached_board_geometry(&snapshot, board_target).expect("cache should remain");
    assert!(Arc::ptr_eq(&cached_after_p0, &cached_after_pages));

    // Limit above MAX_GROUP_LIMIT is refused as InvalidParams.
    let too_large = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a, "limit": MAX_GROUP_LIMIT + 1})).unwrap_err();
    assert!(matches!(too_large, CommandError::InvalidParams(_)), "{too_large:?}");

    // Tight byte budget stops a page early while always returning at least 1 group.
    let tight = f.session.solve_routed_net_query_within(&json!({"board": f.board, "target": f.net_a, "limit": 50}), 6_000).unwrap();
    let rt = &tight["routed_impedance"];
    let returned = rt["returned_groups"].as_u64().unwrap() as usize;
    assert!((1..50).contains(&returned), "tight byte budget should stop before limit=50, got {returned}");
    assert_eq!(rt["next_offset"], returned);
    assert_eq!(rt["truncated"], true);

    // Even the envelope cannot fit in one byte. The first available group still advances
    // the cursor; reaching the end must not invent another page or repeat the last group.
    for offset in [0, total_groups - 1, total_groups] {
        let params = json!({"board": f.board, "target": f.net_a, "offset": offset});
        let page = f.session.solve_routed_net_query_within(&params, 1).unwrap();
        let report = &page["routed_impedance"];
        let groups = report["groups"].as_array().unwrap();
        if offset < total_groups {
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0]["width_nm"], seen_widths[offset]);
        } else {
            assert!(groups.is_empty());
        }
        assert_eq!(report["next_offset"], json!((offset + 1 < total_groups).then_some(offset + 1)));
        assert_eq!(report["truncated"], offset + 1 < total_groups);
    }
}

/// A single group with more than `MAX_GROUP_SEGMENT_IDS` tracks caps its emitted `tracks` array,
/// reports exact `track_count` and `segments_truncated: true`, and preserves exact total length.
#[test]
fn oversized_single_group_caps_segment_ids_and_preserves_length() {
    use crate::board::impedance::MAX_GROUP_SEGMENT_IDS;

    let mut f = four_layer_fixture();
    let origin = Point { x_nm: 5_000_000, y_nm: 5_000_000 };
    add_net_via(&mut f.session, f.board, &f.net_a, origin);

    // Add 1,060 segments of the same width on L1 in 64-vertex batches.
    let total_segments = MAX_GROUP_SEGMENT_IDS + 36;
    let mut built = 0_usize;
    let mut cursor = origin;
    while built < total_segments {
        let batch = (total_segments - built).min(60);
        let mut pts = Vec::with_capacity(batch + 1);
        pts.push(cursor);
        for _ in 0..batch {
            cursor = Point { x_nm: cursor.x_nm + 100_000, y_nm: cursor.y_nm };
            pts.push(cursor);
        }
        add_tracks(&mut f.session, f.board, f.l1, 200_000, &pts);
        built += batch;
    }

    let reply = f.session.execute(SOLVE_ROUTED_NET, &json!({"board": f.board, "target": f.net_a})).unwrap();
    let report = &reply["routed_impedance"];
    assert_eq!(report["group_count"], 1);
    assert_eq!(report["returned_groups"], 1);
    assert!(report["next_offset"].is_null());
    assert_eq!(report["truncated"], true);
    assert_eq!(report["total_length_nm"], (total_segments as i64) * 100_000);
    let group = &report["groups"][0];
    assert_eq!(group["tracks"].as_array().unwrap().len(), MAX_GROUP_SEGMENT_IDS);
    assert_eq!(group["track_count"], total_segments);
    assert_eq!(group["arc_count"], 0);
    assert_eq!(group["segments_truncated"], true);
}

/// Canceling a `RoutedImpedanceJob` stops work immediately and yields `Ok(None)`.
#[test]
fn routed_impedance_job_observes_cancellation() {
    let mut f = four_layer_fixture();
    let origin = Point { x_nm: 10_000_000, y_nm: 10_000_000 };
    add_net_via(&mut f.session, f.board, &f.net_a, origin);
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &[origin, Point { x_nm: 15_000_000, y_nm: 10_000_000 }]);

    let mut job = f.session.routed_impedance_job(&json!({"board": f.board, "target": f.net_a})).unwrap();
    job.cancellation().store(true, std::sync::atomic::Ordering::Release);
    assert!(job.step());
    assert!(job.take_report().unwrap().is_none());
}

/// Matching a net to the board happens in the job's first step, so a pending board update is
/// reported by the job, with the same refusal as a direct call, and not while capturing it.
#[test]
fn routed_impedance_job_resolves_board_net_in_first_step() {
    let mut f = four_layer_fixture();
    let before: Vec<_> = f.session.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    f.session.apply(crate::PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 101_600_000, "expected_revision": f.session.revision()})).unwrap();
    let added = f.session.project().unwrap().symbols.iter().map(|symbol| symbol.id()).find(|id| !before.contains(id)).unwrap();
    let params = json!({
        "from": {"symbol": added, "terminal": "1"},
        "to": {"symbol": before[1], "terminal": "2"},
        "expected_revision": f.session.revision(),
    });
    f.session.apply(CONNECT_PINS, &params).unwrap();

    let mut pending = 0;
    for target in [&f.net_a, &f.net_b] {
        let params = json!({"board": f.board, "target": target});
        let mut job = f.session.routed_impedance_job(&params).expect("capture must not resolve the board net");
        while !job.step() {}
        if let Err(message) = job.take_report() {
            assert!(message.contains("board update is pending"), "{message}");
            let direct = f.session.execute(SOLVE_ROUTED_NET, &params).unwrap_err();
            assert!(matches!(&direct, CommandError::Unavailable(text) if *text == message), "{direct:?}");
            pending += 1;
        }
    }
    assert_eq!(pending, 1, "only the extended net waits for a board update");
}

/// The job checks whether its geometry may be shared, and the session only stores the result. A
/// board that fails a clearance-query precondition still gets a report but leaves the cache empty.
#[test]
fn routed_impedance_job_shares_only_verified_geometry() {
    let mut f = four_layer_fixture();
    let origin = Point { x_nm: 10_000_000, y_nm: 10_000_000 };
    add_net_via(&mut f.session, f.board, &f.net_a, origin);
    add_tracks(&mut f.session, f.board, f.l1, 200_000, &[origin, Point { x_nm: 15_000_000, y_nm: 10_000_000 }]);
    let params = json!({"board": f.board, "target": f.net_a});

    for supported in [true, false] {
        if !supported {
            // Bridge the two pads of every part. Some parts have them on different nets, so the
            // jumper has no single accepted net and clearance queries refuse the board.
            let mut project = f.session.project().unwrap().clone();
            for definition in Arc::make_mut(&mut project.board).definitions.values_mut() {
                Arc::make_mut(definition).jumper_groups =
                    vec![crate::board::pad_groups::Group { id: "bridge".into(), pads: vec!["1".into(), "2".into()] }];
            }
            f.session.open_snapshot(Arc::new(project));
        }
        let snapshot = f.session.snapshot().unwrap();
        let target = snapshot.resolve_board(None).unwrap();
        assert_eq!(snapshot.board_view(target).unwrap().require_pad_group_drc_support().is_ok(), supported);

        let mut job = f.session.routed_impedance_job(&params).unwrap();
        while !job.step() {}
        let report = job.take_report().unwrap().expect("the job was not canceled");
        assert!(f.session.cached_board_geometry(&snapshot, target).is_none(), "the job must not touch the session cache");
        let reply = report.reply(job.source());
        assert_eq!(reply["routed_impedance"]["status"], "estimated", "{reply}");
        assert_eq!(reply["routed_impedance"]["total_length_nm"], 5_000_000);

        f.session.cache_routed_impedance_geometry(&report);
        assert_eq!(f.session.cached_board_geometry(&snapshot, target).is_some(), supported);
        assert_eq!(f.session.execute(SOLVE_ROUTED_NET, &params).unwrap(), reply);
        assert_eq!(f.session.cached_board_geometry(&snapshot, target).is_some(), supported);
    }
}
