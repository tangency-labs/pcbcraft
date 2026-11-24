use super::*;
use crate::{
    INITIALIZE_BOARD_SETUP, Session,
    board::{
        arc::{Direction, ROUTE_RADIUS_ARC},
        drawing::ADD_DRAWING,
        setup::LayerPurpose,
    },
    error_codes::ErrorCode,
    persistence::{decode_documents, encode_documents},
    session_scope::SessionScope,
};
use serde_json::json;

/// Construct a closed regular-polygon circle drawing on `(center, radius_nm)` with `sides` vertices.
fn circle_points(center: Point, radius_nm: i64, sides: usize) -> Vec<Value> {
    (0..sides)
        .map(|i| {
            let angle = (2.0 * std::f64::consts::PI * (i as f64)) / (sides as f64);
            let x = center.x_nm + (radius_nm as f64 * angle.cos()).round() as i64;
            let y = center.y_nm + (radius_nm as f64 * angle.sin()).round() as i64;
            json!({"x_nm": x, "y_nm": y})
        })
        .collect()
}

/// Set up a 2-layer board with its copper layer UUID and Board Outline layer UUID.
fn setup_board() -> (Session, Uuid, Uuid, Uuid) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();
    let target = s.project().unwrap().board_target().unwrap();
    let layers = s.project().unwrap().board_view(target).unwrap().layers();
    let copper = layers.iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
    let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    (s, target.board, copper, outline)
}

/// Exact integer distance from `center` to `point` rounded to nearest nm, plus exact error check
/// verifying `|dist(center, point) - expected_r| <= 1 nm`.
fn assert_radius_within_one_nm(center: Point, point: Point, expected_r: i64) {
    let d2 = squared_distance(center, point);
    let r2 = i128::from(expected_r) * i128::from(expected_r);
    assert!(within_one_nm(d2.min(r2), d2.max(r2)), "point {point:?} is more than 1 nm from expected radius {expected_r} around {center:?}");
}

/// Done test: inside and outside offsets around a circular cut-out drawing (created via shared
/// `pcb.add_drawing` on Board Outline since curved outline arcs are not yet on main) produce
/// copper-edge clearance equal to the requested IPC-2221B Table 6-1 clearance (0.25 mm = 250_000 nm)
/// within 1 nm for both axis-aligned and diagonal rays, with dry-run, undo/redo and reopen parity.
#[test]
fn inside_and_outside_offsets_on_circular_cutout_drawing_match_requested_clearance_within_1_nm() {
    let (mut s, board, copper, outline) = setup_board();
    let center = Point { x_nm: 20_000_000, y_nm: 20_000_000 };
    let cutout_r: i64 = 5_000_000;
    // IPC-2221B Table 6-1 internal/external conductor clearance reference (0.25 mm = 250_000 nm).
    let offset_nm: i64 = 250_000;
    let width_nm: i64 = 200_000;

    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": outline,
            "points": circle_points(center, cutout_r, 32),
            "closed": true,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let guide_id = s.project().unwrap().boards().next().unwrap().drawings()[0].id;
    let before_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev_before = s.revision();

    // Outside offset (axis-aligned rays: 0° -> 90°): exact target radius = 5_000_000 + 250_000 + 100_000 = 5_350_000 nm.
    let outside_id = Uuid::from_u128(0x101);
    let outside_params = json!({
        "board": board,
        "expected_revision": s.revision(),
        "id": outside_id,
        "layer": copper,
        "guide": guide_id,
        "side": "outside",
        "offset_nm": offset_nm,
        "start": {"x_nm": 30_000_000, "y_nm": 20_000_000},
        "end": {"x_nm": 20_000_000, "y_nm": 30_000_000},
        "direction": "clockwise",
        "width_nm": width_nm,
        "dry_run": true,
    });
    let dry = s.execute(ROUTE_OFFSET_ARC, &outside_params).unwrap();
    assert_eq!(s.revision(), rev_before);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);
    assert_eq!(dry["offset_arc"]["guide_kind"], "drawing");
    assert_eq!(dry["offset_arc"]["guide_radius_nm"], cutout_r);
    assert_eq!(dry["offset_arc"]["target_radius_nm"], 5_350_000);
    assert_eq!(dry["offset_arc"]["exact_radius"], true);
    assert_eq!(dry["offset_arc"]["dry_run"], true);

    let mut apply_outside = outside_params.clone();
    apply_outside["dry_run"] = json!(false);
    let applied_out = s.execute(ROUTE_OFFSET_ARC, &apply_outside).unwrap();
    assert_eq!(s.revision(), rev_before + 1);
    assert_eq!(applied_out["offset_arc"]["stored_radius_nm"], 5_350_000);
    let out_arc = s.project().unwrap().board.arcs.iter().find(|a| a.id == outside_id).unwrap().clone();
    assert_eq!(out_arc.center, center);
    assert_eq!(out_arc.start, Point { x_nm: 25_350_000, y_nm: 20_000_000 });
    assert_eq!(out_arc.end, Point { x_nm: 20_000_000, y_nm: 25_350_000 });
    assert_radius_within_one_nm(center, out_arc.start, cutout_r + offset_nm + width_nm / 2);
    assert_radius_within_one_nm(center, out_arc.end, cutout_r + offset_nm + width_nm / 2);

    // Inside offset (diagonal 45° -> 135° rays): target radius = 5_000_000 - 250_000 - 100_000 = 4_650_000 nm.
    let inside_id = Uuid::from_u128(0x102);
    let applied_in = s
        .execute(
            ROUTE_OFFSET_ARC,
            &json!({
                "board": board,
                "expected_revision": s.revision(),
                "id": inside_id,
                "layer": copper,
                "guide": guide_id,
                "side": "inside",
                "offset_nm": offset_nm,
                "start": {"x_nm": 27_000_000, "y_nm": 27_000_000},
                "end": {"x_nm": 13_000_000, "y_nm": 27_000_000},
                "direction": "clockwise",
                "width_nm": width_nm,
            }),
        )
        .unwrap();
    assert_eq!(applied_in["offset_arc"]["target_radius_nm"], 4_650_000);
    let in_arc = s.project().unwrap().board.arcs.iter().find(|a| a.id == inside_id).unwrap().clone();
    assert_eq!(in_arc.center, center);
    in_arc.validate().unwrap();
    // Both endpoints sit within 1 nm of the requested inside offset radius (clearance == 250_000 nm ± 1 nm).
    assert_radius_within_one_nm(center, in_arc.start, cutout_r - offset_nm - width_nm / 2);
    assert_radius_within_one_nm(center, in_arc.end, cutout_r - offset_nm - width_nm / 2);

    // Save/reopen round-trip and one-step undo/redo preserve exact native bytes.
    let after_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&after_bytes).unwrap()).unwrap(), after_bytes);
    s.apply("edit.undo", &json!({})).unwrap();
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);
    s.apply("edit.redo", &json!({})).unwrap();
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after_bytes);
}

/// Following an existing circular copper arc accounts for both the guide arc's half-width and the
/// routed arc's half-width so copper-to-copper edge clearance equals `offset_nm` on both sides.
#[test]
fn offset_around_existing_copper_arc_accounts_for_guide_width_on_both_sides() {
    let (mut s, board, copper, _) = setup_board();
    let guide_id = Uuid::from_u128(0x201);
    let guide_r: i64 = 6_000_000;
    let guide_w: i64 = 300_000;
    s.execute(
        ROUTE_RADIUS_ARC,
        &json!({
            "board": board,
            "expected_revision": s.revision(),
            "id": guide_id,
            "layer": copper,
            "start": {"x_nm": 16_000_000, "y_nm": 10_000_000},
            "end": {"x_nm": 10_000_000, "y_nm": 16_000_000},
            "radius_nm": guide_r,
            "direction": "clockwise",
            "width_nm": guide_w,
        }),
    )
    .unwrap();

    // IPC-2221B Table 6-1 clearance (0.25 mm = 250_000 nm) with 200_000 nm routed track width.
    let offset_nm: i64 = 250_000;
    let width_nm: i64 = 200_000;
    let out = s
        .execute(
            ROUTE_OFFSET_ARC,
            &json!({
                "board": board,
                "expected_revision": s.revision(),
                "id": Uuid::from_u128(0x202),
                "layer": copper,
                "guide": guide_id,
                "side": "outside",
                "offset_nm": offset_nm,
                "start": {"x_nm": 20_000_000, "y_nm": 10_000_000},
                "end": {"x_nm": 10_000_000, "y_nm": 20_000_000},
                "direction": "clockwise",
                "width_nm": width_nm,
            }),
        )
        .unwrap();
    assert_eq!(out["offset_arc"]["guide_kind"], "arc_track");
    assert_eq!(out["offset_arc"]["target_radius_nm"], guide_r + guide_w / 2 + offset_nm + width_nm / 2);
    assert_eq!(out["offset_arc"]["stored_radius_nm"], 6_500_000);
    assert_eq!(out["offset_arc"]["exact_radius"], true);

    let inn = s
        .execute(
            ROUTE_OFFSET_ARC,
            &json!({
                "board": board,
                "expected_revision": s.revision(),
                "id": Uuid::from_u128(0x203),
                "layer": copper,
                "guide": guide_id,
                "side": "inside",
                "offset_nm": offset_nm,
                "start": {"x_nm": 20_000_000, "y_nm": 10_000_000},
                "end": {"x_nm": 10_000_000, "y_nm": 20_000_000},
                "direction": "clockwise",
                "width_nm": width_nm,
            }),
        )
        .unwrap();
    assert_eq!(inn["offset_arc"]["target_radius_nm"], guide_r - guide_w / 2 - offset_nm - width_nm / 2);
    assert_eq!(inn["offset_arc"]["stored_radius_nm"], 5_500_000);
    assert_eq!(inn["offset_arc"]["exact_radius"], true);
}

/// Odd nanometre widths round away from the guide edge by at most 0.5 nm so requested clearance
/// is never weakened below `offset_nm` while staying within 1 nm.
#[test]
fn odd_width_rounding_never_weakens_requested_clearance() {
    let guide = CircleGuide {
        id: Uuid::from_u128(0x301),
        kind: GuideKind::Drawing,
        center: Point { x_nm: 0, y_nm: 0 },
        radius_nm: 5_000_000,
        guide_width_nm: 0,
    };
    let offset_nm = 250_000;
    let width_nm = 200_001;
    let out = solve(Request {
        id: Uuid::from_u128(0x302),
        layer: Uuid::from_u128(0x303),
        width_nm,
        guide,
        side: OffsetSide::Outside,
        offset_nm,
        start: Point { x_nm: 10_000_000, y_nm: 0 },
        end: Point { x_nm: 0, y_nm: 10_000_000 },
        direction: Direction::Clockwise,
    })
    .unwrap();
    // 2 * 5_350_001 - 200_001 - 2 * 5_000_000 = 500_001 >= 2 * 250_000.
    assert_eq!(out.target_radius_nm, 5_350_001);

    let inn = solve(Request {
        id: Uuid::from_u128(0x304),
        layer: Uuid::from_u128(0x303),
        width_nm,
        guide,
        side: OffsetSide::Inside,
        offset_nm,
        start: Point { x_nm: 10_000_000, y_nm: 0 },
        end: Point { x_nm: 0, y_nm: 10_000_000 },
        direction: Direction::Clockwise,
    })
    .unwrap();
    // 2 * 5_000_000 - (2 * 4_649_999 + 200_001) = 500_001 >= 2 * 250_000.
    assert_eq!(inn.target_radius_nm, 4_649_999);
}

/// Invalid guides, infeasible inside offsets, degenerate anchor rays, malformed side values,
/// sub-minimum widths and read-only sessions are refused without mutating project bytes or revision.
#[test]
fn infeasible_offsets_invalid_guides_and_read_only_scope_are_refused_atomically() {
    let (mut s, board, copper, outline) = setup_board();
    let center = Point { x_nm: 20_000_000, y_nm: 20_000_000 };

    // Add a valid circle drawing, a 4-point rectangle, an open 8-point arc, and an 8-point ellipse.
    s.apply(
        ADD_DRAWING,
        &json!({"layer": outline, "points": circle_points(center, 2_000_000, 16), "closed": true, "expected_revision": s.revision()}),
    )
    .unwrap();
    let circle_id = s.project().unwrap().boards().next().unwrap().drawings().last().unwrap().id;
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": outline,
            "points": [
                {"x_nm": 0, "y_nm": 0},
                {"x_nm": 10_000_000, "y_nm": 0},
                {"x_nm": 10_000_000, "y_nm": 10_000_000},
                {"x_nm": 0, "y_nm": 10_000_000}
            ],
            "closed": true,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let rect_id = s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.id != circle_id).unwrap().id;

    let ellipse_pts: Vec<Value> = (0..8)
        .map(|i| {
            let angle = (2.0 * std::f64::consts::PI * (i as f64)) / 8.0;
            json!({
                "x_nm": (4_000_000.0 * angle.cos()).round() as i64,
                "y_nm": (2_000_000.0 * angle.sin()).round() as i64,
            })
        })
        .collect();
    s.apply(ADD_DRAWING, &json!({"layer": outline, "points": ellipse_pts, "closed": true, "expected_revision": s.revision()})).unwrap();
    let ellipse_id = s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.id != circle_id && d.id != rect_id).unwrap().id;

    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev = s.revision();
    let base_req = |guide: Uuid, side: Value, offset_nm: i64, start: Value, end: Value| {
        json!({
            "board": board,
            "expected_revision": rev,
            "id": Uuid::from_u128(0x401),
            "layer": copper,
            "guide": guide,
            "side": side,
            "offset_nm": offset_nm,
            "start": start,
            "end": end,
            "direction": "clockwise",
            "width_nm": 200_000,
        })
    };

    // Unknown guide -> NotFound.
    let err = s
        .execute(
            ROUTE_OFFSET_ARC,
            &base_req(
                Uuid::from_u128(0x999),
                json!("outside"),
                250_000,
                json!({"x_nm": 30_000_000, "y_nm": 20_000_000}),
                json!({"x_nm": 20_000_000, "y_nm": 30_000_000}),
            ),
        )
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::NotFound);

    // Non-circular drawings, infeasible inside offset, degenerate/collinear rays, bad side -> InvalidParams.
    let invalid_cases = [
        base_req(rect_id, json!("outside"), 250_000, json!({"x_nm": 20_000_000, "y_nm": 5_000_000}), json!({"x_nm": 5_000_000, "y_nm": 20_000_000})),
        base_req(ellipse_id, json!("outside"), 250_000, json!({"x_nm": 10_000_000, "y_nm": 0}), json!({"x_nm": 0, "y_nm": 10_000_000})),
        base_req(
            circle_id,
            json!("inside"),
            2_000_000,
            json!({"x_nm": 30_000_000, "y_nm": 20_000_000}),
            json!({"x_nm": 20_000_000, "y_nm": 30_000_000}),
        ),
        base_req(
            circle_id,
            json!("outside"),
            250_000,
            json!({"x_nm": 20_000_000, "y_nm": 20_000_000}),
            json!({"x_nm": 20_000_000, "y_nm": 30_000_000}),
        ),
        base_req(
            circle_id,
            json!("outside"),
            250_000,
            json!({"x_nm": 25_000_000, "y_nm": 20_000_000}),
            json!({"x_nm": 30_000_000, "y_nm": 20_000_000}),
        ),
        base_req(
            circle_id,
            json!({"outside": null}),
            250_000,
            json!({"x_nm": 30_000_000, "y_nm": 20_000_000}),
            json!({"x_nm": 20_000_000, "y_nm": 30_000_000}),
        ),
    ];
    for req in invalid_cases {
        let err = s.execute(ROUTE_OFFSET_ARC, &req).unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidParams, "{req}: {err}");
        assert_eq!(s.revision(), rev);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }

    // Width weakening board minimum is refused.
    let mut thin = base_req(
        circle_id,
        json!("outside"),
        250_000,
        json!({"x_nm": 30_000_000, "y_nm": 20_000_000}),
        json!({"x_nm": 20_000_000, "y_nm": 30_000_000}),
    );
    thin["width_nm"] = json!(50_000);
    let err = s.execute(ROUTE_OFFSET_ARC, &thin).unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidParams);

    // Read-only session refuses pcb.route_offset_arc even on dry_run.
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(s.snapshot().unwrap());
    let mut ro_req = base_req(
        circle_id,
        json!("outside"),
        250_000,
        json!({"x_nm": 30_000_000, "y_nm": 20_000_000}),
        json!({"x_nm": 20_000_000, "y_nm": 30_000_000}),
    );
    ro_req["expected_revision"] = json!(reader.revision());
    ro_req["dry_run"] = json!(true);
    let err = reader.execute(ROUTE_OFFSET_ARC, &ro_req).unwrap_err();
    assert_eq!(err.code(), ErrorCode::Unavailable);
}

/// Omitting `width_nm` adopts the board's preferred track width.
#[test]
fn omitted_width_defaults_to_board_preferred_width() {
    let (mut s, board, copper, outline) = setup_board();
    let center = Point { x_nm: 10_000_000, y_nm: 10_000_000 };
    s.apply(
        ADD_DRAWING,
        &json!({"layer": outline, "points": circle_points(center, 4_000_000, 16), "closed": true, "expected_revision": s.revision()}),
    )
    .unwrap();
    let guide_id = s.project().unwrap().boards().next().unwrap().drawings()[0].id;
    let rules = s.project().unwrap().boards().next().unwrap().effective_rules().values;
    let expected_width = rules.preferred_track_width_nm.max(rules.min_track_width_nm);
    let result = s
        .execute(
            ROUTE_OFFSET_ARC,
            &json!({
                "board": board,
                "expected_revision": s.revision(),
                "id": Uuid::from_u128(0x501),
                "layer": copper,
                "guide": guide_id,
                "side": "outside",
                "offset_nm": 250_000,
                "start": {"x_nm": 20_000_000, "y_nm": 10_000_000},
                "end": {"x_nm": 10_000_000, "y_nm": 20_000_000},
                "direction": "clockwise",
            }),
        )
        .unwrap();
    assert_eq!(result["offset_arc"]["arc"]["width_nm"], expected_width);
}

/// An inside offset that leaves less than half the copper width as centerline radius is blocked,
/// naming the width, the radius it would get and the guide; nothing is stored.
#[test]
fn inside_offset_too_tight_for_width_is_blocked_naming_width_radius_and_guide() {
    let (mut s, board, copper, outline) = setup_board();
    let center = Point { x_nm: 20_000_000, y_nm: 20_000_000 };
    s.apply(
        ADD_DRAWING,
        &json!({"layer": outline, "points": circle_points(center, 2_000_000, 32), "closed": true, "expected_revision": s.revision()}),
    )
    .unwrap();
    let guide = s.project().unwrap().boards().next().unwrap().drawings()[0].id;
    let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let params = json!({
        "board": board, "expected_revision": revision, "id": Uuid::from_u128(0x7302), "layer": copper, "guide": guide,
        "side": "inside", "offset_nm": 1_200_000, "width_nm": 1_000_000, "direction": "clockwise",
        "start": {"x_nm": 21_000_000, "y_nm": 20_000_000}, "end": {"x_nm": 20_000_000, "y_nm": 21_000_000},
    });
    let result = s.execute(ROUTE_OFFSET_ARC, &params).unwrap();
    let blocker = &result["offset_arc"]["blocker"];
    assert_eq!(result["offset_arc"]["status"], "blocked", "{result}");
    assert_eq!(blocker["reason"], "radius_below_half_width");
    assert_eq!(blocker["width_nm"], 1_000_000);
    assert!(blocker["radius_nm"].as_i64().unwrap() < 500_000, "{blocker}");
    assert_eq!(blocker["guide"], json!(guide));
    assert_eq!(blocker["requested_offset_nm"], 1_200_000);
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
}
