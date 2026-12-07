use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, CHECK_DESIGN, EXPORT_FABRICATION, INITIALIZE_BOARD_SETUP,
    board::{drc, setup::LayerPurpose},
    persistence::{CURRENT_BOARD_FORMAT, decode_documents, encode_documents},
};

/// Create a configured 2-layer board session ready for outline drawing, DRC and Gerber export.
fn configured_session() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();
    s
}

/// Find the Board Outline layer UUID on the active board.
fn outline_layer(s: &Session) -> Uuid {
    s.project().unwrap().boards().next().unwrap().layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id
}

/// Add a board drawing and return its assigned UUID.
fn add_drawing(s: &mut Session, layer: Uuid, points: &[(i64, i64)], closed: bool, stroke_nm: Option<i64>) -> Uuid {
    let before: BTreeSet<Uuid> = s.project().unwrap().boards().next().unwrap().drawings().into_iter().map(|d| d.id).collect();
    let pts: Vec<Value> = points.iter().map(|&(x, y)| json!({"x_nm": x, "y_nm": y})).collect();
    let mut params = json!({
        "layer": layer,
        "points": pts,
        "closed": closed,
        "expected_revision": s.revision()
    });
    if let Some(stroke) = stroke_nm {
        params["stroke_nm"] = json!(stroke);
    }
    s.apply(ADD_DRAWING, &params).unwrap();
    s.project().unwrap().boards().next().unwrap().drawings().into_iter().map(|d| d.id).find(|id| !before.contains(id)).unwrap()
}

/// Return points of the drawing with `id`.
fn drawing_points(s: &Session, id: Uuid) -> Vec<Point> {
    s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.id == id).unwrap().points
}

fn pt(x_mm: i64, y_mm: i64) -> Point {
    Point { x_nm: x_mm * 1_000_000, y_nm: y_mm * 1_000_000 }
}

/// Chamfering one corner replaces that vertex with two straight-segment endpoints at exact
/// distance, previews identically under dry_run, keeps the file format unchanged, and undoes in
/// one step.
#[test]
fn chamfer_single_corner_preview_commit_persistence_and_undo() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let rect = add_drawing(&mut s, layer, &[(0, 0), (20_000_000, 0), (20_000_000, 10_000_000), (0, 10_000_000)], true, None);
    let before_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev = s.revision();

    // Preview (dry_run: true) computes exact vertices without bumping revision or changing bytes.
    let preview = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({
                "expected_revision": rev,
                "drawing": rect,
                "style": "chamfer",
                "size_nm": 2_000_000,
                "corners": [0],
                "dry_run": true
            }),
        )
        .unwrap();
    assert_eq!(s.revision(), rev);
    assert_eq!(preview["revision"], rev);
    assert_eq!(preview["outline_corners"]["dry_run"], true);
    assert_eq!(preview["outline_corners"]["changed"], true);
    assert_eq!(preview["outline_corners"]["style"], "chamfer");
    assert_eq!(preview["outline_corners"]["size_nm"], 2_000_000);
    assert_eq!(preview["outline_corners"]["corners"], json!([0]));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);

    let expected_after = vec![pt(0, 2), pt(2, 0), pt(20, 0), pt(20, 10), pt(0, 10)];
    let preview_after: Vec<Point> = serde_json::from_value(preview["outline_corners"]["after"].clone()).unwrap();
    assert_eq!(preview_after, expected_after);

    // Commit through the same command.
    let committed = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({
                "expected_revision": rev,
                "drawing": rect,
                "style": "chamfer",
                "size_nm": 2_000_000,
                "corners": [0]
            }),
        )
        .unwrap();
    assert_eq!(s.revision(), rev + 1);
    assert_eq!(committed["revision"], rev + 1);
    assert_eq!(committed["outline_corners"]["dry_run"], false);
    assert_eq!(committed["outline_corners"]["after"], preview["outline_corners"]["after"]);
    assert_eq!(drawing_points(&s, rect), expected_after);

    // Persistence round-trip uses the exact current board format with ordinary straight segments.
    let after_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let board_json: Value = serde_json::from_slice(&after_bytes[&crate::persistence::test_board_path(&after_bytes)]).unwrap();
    assert_eq!(board_json["format"], CURRENT_BOARD_FORMAT);
    assert_eq!(encode_documents(decode_documents(&after_bytes).unwrap()).unwrap(), after_bytes);

    // Single undo step restores the exact original board; redo restores the chamfered outline.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after_bytes);
}

/// Omitting `corners` chamfers every corner between two straight edges of a rectangle in one undo step.
#[test]
fn chamfer_all_corners_of_rectangle_and_undo() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let rect = add_drawing(&mut s, layer, &[(0, 0), (30_000_000, 0), (30_000_000, 20_000_000), (0, 20_000_000)], true, None);
    let before = drawing_points(&s, rect);
    let rev = s.revision();

    let result = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({
                "expected_revision": rev,
                "drawing": rect,
                "style": "chamfer",
                "size_nm": 3_000_000
            }),
        )
        .unwrap();
    assert_eq!(result["outline_corners"]["corners"], json!([0, 1, 2, 3]));
    assert_eq!(drawing_points(&s, rect), vec![pt(0, 3), pt(3, 0), pt(27, 0), pt(30, 3), pt(30, 17), pt(27, 20), pt(3, 20), pt(0, 17)]);

    // Whole 4-corner chamfer undoes in a single undo step.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(drawing_points(&s, rect), before);
}

/// Chamfering a corner of an inner board cut-out preserves the outer contour and updates profile contours.
#[test]
fn chamfer_cutout_corner_updates_cutout_and_downstream() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outer = add_drawing(&mut s, layer, &[(0, 0), (40_000_000, 0), (40_000_000, 30_000_000), (0, 30_000_000)], true, None);
    let cutout = add_drawing(
        &mut s,
        layer,
        &[(10_000_000, 10_000_000), (20_000_000, 10_000_000), (20_000_000, 20_000_000), (10_000_000, 20_000_000)],
        true,
        None,
    );
    let outer_before = drawing_points(&s, outer);

    s.execute(
        EDIT_OUTLINE_CORNERS,
        &json!({
            "expected_revision": s.revision(),
            "drawing": cutout,
            "style": "chamfer",
            "size_nm": 2_000_000,
            "corners": [1]
        }),
    )
    .unwrap();

    assert_eq!(drawing_points(&s, outer), outer_before);
    assert_eq!(drawing_points(&s, cutout), vec![pt(10, 10), pt(18, 10), pt(20, 12), pt(20, 20), pt(10, 20)]);

    assert_eq!(s.project().unwrap().boards().next().unwrap().profile_drawings().unwrap().len(), 2);
    let drc_report = s.execute(CHECK_DESIGN, &json!({})).unwrap();
    assert_eq!(drc_report["design_check"]["counts"].get("no_outline"), None);
    assert_eq!(drc_report["design_check"]["counts"].get("ambiguous_outline"), None);

    // Fabrication Gerber profile sees 4 outer segments + 5 chamfered cutout segments = 9 strokes.
    let outputs = s.project().unwrap().boards().next().unwrap().fabrication_outputs().unwrap();
    let outline_gbr = outputs.iter().find(|o| o.name.ends_with("-Outline.gbr")).unwrap();
    let draw_ops = outline_gbr.contents.lines().filter(|line| line.ends_with("D01*")).count();
    assert_eq!(draw_ops, 9, "expected 4 outer + 5 cutout segments in -Outline.gbr:\n{}", outline_gbr.contents);
}

/// Every required refusal changes nothing (revision, bytes, undo history) and identifies the corner.
#[test]
fn refusals_are_atomic_and_name_offending_corners() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    // 10mm x 6mm rectangle
    let rect = add_drawing(&mut s, layer, &[(0, 0), (10_000_000, 0), (10_000_000, 6_000_000), (0, 6_000_000)], true, None);
    // Open chain (closed: false)
    let open = add_drawing(&mut s, layer, &[(0, 20_000_000), (10_000_000, 20_000_000), (10_000_000, 30_000_000)], false, None);
    // Polygon with a collinear vertex at index 1: (0,40) -> (5,40) -> (10,40) -> (10,50) -> (0,50)
    let with_collinear = add_drawing(
        &mut s,
        layer,
        &[(0, 40_000_000), (5_000_000, 40_000_000), (10_000_000, 40_000_000), (10_000_000, 50_000_000), (0, 50_000_000)],
        true,
        None,
    );

    let before_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev = s.revision();

    // 1. Distance longer than adjoining edge (6 mm edge, 7 mm chamfer at corner 1).
    let err = s
        .execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev, "drawing": rect, "style": "chamfer", "size_nm": 7_000_000, "corners": [1]}))
        .unwrap_err();
    assert!(err.to_string().contains("corner 1"), "expected corner 1 in error: {err}");

    // 2. Distance equal to adjoining edge (6 mm edge, 6 mm chamfer at corner 2).
    let err = s
        .execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev, "drawing": rect, "style": "chamfer", "size_nm": 6_000_000, "corners": [2]}))
        .unwrap_err();
    assert!(err.to_string().contains("corner 2"), "expected corner 2 in error: {err}");

    // 3. Two chamfers overlapping on one edge (6 mm edge between corners 1 and 2, distance 4 mm -> 8 mm > 6 mm).
    let err = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": rect, "style": "chamfer", "size_nm": 4_000_000, "corners": [1, 2]}),
        )
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("corner 1") && msg.contains("corner 2") && msg.contains("overlap"), "unexpected overlap error: {msg}");

    // 4. Two chamfers meeting at the midpoint of one edge (6 mm edge, distance 3 mm -> 6 mm == 6 mm).
    let err = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": rect, "style": "chamfer", "size_nm": 3_000_000, "corners": [1, 2]}),
        )
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("corner 1") && msg.contains("corner 2"), "unexpected meeting error: {msg}");

    // 5. Corner not between two straight edges (collinear vertex at index 1).
    let err = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": with_collinear, "style": "chamfer", "size_nm": 1_000_000, "corners": [1]}),
        )
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("Corner 1") && msg.contains("not between two straight edges"), "unexpected collinear error: {msg}");

    // 6. Open outline (not a closed chain).
    let err =
        s.execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev, "drawing": open, "style": "chamfer", "size_nm": 1_000_000})).unwrap_err();
    assert!(err.to_string().contains("not a closed chain"), "unexpected open error: {err}");

    // 7. Stale revision.
    let err = s
        .execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev + 99, "drawing": rect, "style": "chamfer", "size_nm": 1_000_000}))
        .unwrap_err();
    assert!(matches!(err, CommandError::StaleRevision { current } if current == rev));

    // 8. Invalid size / unknown style / out-of-range corner / empty corners / duplicate corner.
    assert!(s.execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev, "drawing": rect, "style": "chamfer", "size_nm": 0})).is_err());
    assert!(s.execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev, "drawing": rect, "style": "bevel", "size_nm": 1_000_000})).is_err());
    assert!(
        s.execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev, "drawing": rect, "style": "chamfer", "size_nm": 1_000_000, "corners": []}))
            .is_err()
    );
    assert!(
        s.execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": rect, "style": "chamfer", "size_nm": 1_000_000, "corners": [0, 0]})
        )
        .is_err()
    );
    let err = s
        .execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev, "drawing": rect, "style": "chamfer", "size_nm": 1_000_000, "corners": [9]}))
        .unwrap_err();
    assert!(err.to_string().contains("Corner 9"), "unexpected bounds error: {err}");

    // Nothing mutated across all refusals.
    assert_eq!(s.revision(), rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);

    // Whole outline on a polygon with a 180-degree collinear midpoint skips the midpoint and
    // chamfers the 4 real straight corners.
    let whole = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": with_collinear, "style": "chamfer", "size_nm": 1_000_000, "dry_run": true}),
        )
        .unwrap();
    assert_eq!(whole["outline_corners"]["corners"], json!([0, 2, 3, 4]));
}

/// Downstream DRC (closure + edge clearance / outside board) and Gerber profile export see the
/// chamfered outline shape directly.
#[test]
fn downstream_drc_closure_edge_clearance_and_gerber_profile_see_chamfer() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let copper = s.project().unwrap().boards().next().unwrap().layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
    let rect = add_drawing(&mut s, layer, &[(0, 0), (20_000_000, 0), (20_000_000, 20_000_000), (0, 20_000_000)], true, None);
    // Track tucked near corner 0 at (1 mm, 1 mm) -> (2 mm, 1 mm): comfortably inside the original
    // 20x20 mm rectangle (1 mm from both edges, well outside 0.3 mm default edge clearance).
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer": copper,
            "width_nm": 250_000,
            "points": [{"x_nm": 1_000_000, "y_nm": 1_000_000}, {"x_nm": 2_000_000, "y_nm": 1_000_000}],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();

    // Before chamfer: closed outline, zero edge-clearance / outside-board findings.
    let before_report = s.project().unwrap().boards().next().unwrap().check_design(drc::Rules::default());
    assert!(before_report.violations.iter().all(|f| !matches!(f.kind, drc::Kind::NoOutline | drc::Kind::EdgeClearance | drc::Kind::OutsideBoard)));

    // Chamfer corner 0 by 5 mm: diagonal cut runs from (0, 5) to (5, 0), cutting across x+y = 5 mm,
    // which puts the track at (1, 1)..(2, 1) outside the chamfered board!
    s.execute(
        EDIT_OUTLINE_CORNERS,
        &json!({
            "expected_revision": s.revision(),
            "drawing": rect,
            "style": "chamfer",
            "size_nm": 5_000_000,
            "corners": [0]
        }),
    )
    .unwrap();

    let after_report = s.project().unwrap().boards().next().unwrap().check_design(drc::Rules::default());
    assert!(after_report.violations.iter().all(|f| f.kind != drc::Kind::NoOutline), "chamfered outline remains closed");
    assert!(
        after_report.violations.iter().any(|f| matches!(f.kind, drc::Kind::OutsideBoard | drc::Kind::EdgeClearance)),
        "DRC must see the chamfered diagonal edge: {after_report:#?}"
    );

    // Gerber profile export succeeds and emits all 5 straight segments (including the chamfer cut).
    let exported = s.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    let files = exported["fabrication"]["files"].as_array().unwrap();
    assert!(files.iter().any(|f| f["name"].as_str().unwrap().ends_with("-Outline.gbr")));
    let outputs = s.project().unwrap().boards().next().unwrap().fabrication_outputs().unwrap();
    let profile = outputs.iter().find(|o| o.name.ends_with("-Outline.gbr")).unwrap();
    let draw_ops = profile.contents.lines().filter(|line| line.ends_with("D01*")).count();
    assert_eq!(draw_ops, 5, "expected 5 profile segments after chamfering 1 corner:\n{}", profile.contents);
}

/// Chamfering a corner that would slice into an inner cut-out is refused atomically.
#[test]
fn chamfer_conflicting_with_inner_cutout_is_refused() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outer = add_drawing(&mut s, layer, &[(0, 0), (20_000_000, 0), (20_000_000, 20_000_000), (0, 20_000_000)], true, None);
    let _cutout =
        add_drawing(&mut s, layer, &[(2_000_000, 2_000_000), (6_000_000, 2_000_000), (6_000_000, 6_000_000), (2_000_000, 6_000_000)], true, None);
    let rev = s.revision();
    let err = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({
                "expected_revision": rev,
                "drawing": outer,
                "style": "chamfer",
                "size_nm": 8_000_000,
                "corners": [0]
            }),
        )
        .unwrap_err();
    assert!(err.to_string().contains("corner 0"), "expected corner 0 in cutout conflict error: {err}");
    assert_eq!(s.revision(), rev);
}

/// Return arcs of the drawing with `id`.
fn drawing_arcs(s: &Session, id: Uuid) -> Vec<DrawingArc> {
    s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.id == id).unwrap().arcs
}

/// Verify that a fillet arc satisfies the 1 nm circle contract and is tangent to both adjacent
/// straight edges at its endpoints within 1 nm.
fn assert_fillet_arc_tangent(points: &[Point], arc: DrawingArc, expected_radius_nm: i64) {
    let n = points.len();
    let prev = points[(arc.edge + n - 1) % n];
    let start = points[arc.edge];
    let end = points[(arc.edge + 1) % n];
    let next = points[(arc.edge + 2) % n];
    validate_arc_geometry(arc.center, start, end).expect("fillet arc must satisfy 1 nm integer arc contract");

    let rs = ((start.x_nm - arc.center.x_nm) as f64).hypot((start.y_nm - arc.center.y_nm) as f64);
    let re = ((end.x_nm - arc.center.x_nm) as f64).hypot((end.y_nm - arc.center.y_nm) as f64);
    assert!((rs - expected_radius_nm as f64).abs() <= 1.5, "start radius {rs} vs {expected_radius_nm}");
    assert!((re - expected_radius_nm as f64).abs() <= 1.5, "end radius {re} vs {expected_radius_nm}");

    // Tangency: radius vector at `start` is perpendicular to incoming edge `prev -> start`, and
    // radius vector at `end` is perpendicular to outgoing edge `end -> next`.
    let check_perp = |edge_a: Point, edge_b: Point, tangent_pt: Point| {
        let ex = (edge_b.x_nm - edge_a.x_nm) as f64;
        let ey = (edge_b.y_nm - edge_a.y_nm) as f64;
        let elen = ex.hypot(ey);
        let rx = (tangent_pt.x_nm - arc.center.x_nm) as f64;
        let ry = (tangent_pt.y_nm - arc.center.y_nm) as f64;
        let rlen = rx.hypot(ry);
        // Perpendicular projection error along the edge (in nm) is |dot(e_hat, r)|.
        let proj_err = ((ex * rx + ey * ry) / elen).abs();
        assert!(proj_err <= 2.0, "tangency error {proj_err} nm (r={rlen}) for arc {arc:?}");
    };
    check_perp(prev, start, start);
    check_perp(end, next, end);
}

/// Filleting one corner replaces that vertex with an exact tangent circular arc using the shared
/// `DrawingArc` representation, previews identically under dry_run, round-trips through native
/// persistence, and undoes in one step.
#[test]
fn fillet_single_corner_preview_commit_persistence_and_undo() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let rect = add_drawing(&mut s, layer, &[(0, 0), (20_000_000, 0), (20_000_000, 10_000_000), (0, 10_000_000)], true, None);
    let before_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev = s.revision();

    let preview = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({
                "expected_revision": rev,
                "drawing": rect,
                "style": "fillet",
                "size_nm": 2_000_000,
                "corners": [0],
                "dry_run": true
            }),
        )
        .unwrap();
    assert_eq!(s.revision(), rev);
    assert_eq!(preview["revision"], rev);
    assert_eq!(preview["outline_corners"]["dry_run"], true);
    assert_eq!(preview["outline_corners"]["changed"], true);
    assert_eq!(preview["outline_corners"]["style"], "fillet");
    assert_eq!(preview["outline_corners"]["size_nm"], 2_000_000);
    assert_eq!(preview["outline_corners"]["corners"], json!([0]));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);

    let expected_after = vec![pt(0, 2), pt(2, 0), pt(20, 0), pt(20, 10), pt(0, 10)];
    let expected_arcs = vec![DrawingArc { edge: 0, center: pt(2, 2), direction: Direction::Clockwise }];
    let preview_after: Vec<Point> = serde_json::from_value(preview["outline_corners"]["after"].clone()).unwrap();
    let preview_arcs: Vec<DrawingArc> = serde_json::from_value(preview["outline_corners"]["after_arcs"].clone()).unwrap();
    assert_eq!(preview_after, expected_after);
    assert_eq!(preview_arcs, expected_arcs);

    let committed = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({
                "expected_revision": rev,
                "drawing": rect,
                "style": "fillet",
                "size_nm": 2_000_000,
                "corners": [0]
            }),
        )
        .unwrap();
    assert_eq!(s.revision(), rev + 1);
    assert_eq!(committed["outline_corners"]["after"], preview["outline_corners"]["after"]);
    assert_eq!(committed["outline_corners"]["after_arcs"], preview["outline_corners"]["after_arcs"]);
    assert_eq!(drawing_points(&s, rect), expected_after);
    assert_eq!(drawing_arcs(&s, rect), expected_arcs);
    assert_fillet_arc_tangent(&expected_after, expected_arcs[0], 2_000_000);

    // Native persistence uses the existing outline-arc board format lazily (no new format bump).
    let after_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let board_json: Value = serde_json::from_slice(&after_bytes[&crate::persistence::test_board_path(&after_bytes)]).unwrap();
    assert_eq!(board_json["format"], "pcbcraft-board/76");
    assert_eq!(encode_documents(decode_documents(&after_bytes).unwrap()).unwrap(), after_bytes);

    // Single undo step restores exact original board (including reverting board format).
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after_bytes);
}

/// Omitting `corners` fillets every straight corner of a convex rectangle in one undo step.
#[test]
fn fillet_all_corners_of_rectangle_convex_and_undo() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let rect = add_drawing(&mut s, layer, &[(0, 0), (30_000_000, 0), (30_000_000, 20_000_000), (0, 20_000_000)], true, None);
    let before = drawing_points(&s, rect);
    let rev = s.revision();

    let result = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({
                "expected_revision": rev,
                "drawing": rect,
                "style": "fillet",
                "size_nm": 3_000_000
            }),
        )
        .unwrap();
    assert_eq!(result["outline_corners"]["corners"], json!([0, 1, 2, 3]));
    let after = drawing_points(&s, rect);
    let arcs = drawing_arcs(&s, rect);
    assert_eq!(after, vec![pt(0, 3), pt(3, 0), pt(27, 0), pt(30, 3), pt(30, 17), pt(27, 20), pt(3, 20), pt(0, 17)]);
    assert_eq!(
        arcs,
        vec![
            DrawingArc { edge: 0, center: pt(3, 3), direction: Direction::Clockwise },
            DrawingArc { edge: 2, center: pt(27, 3), direction: Direction::Clockwise },
            DrawingArc { edge: 4, center: pt(27, 17), direction: Direction::Clockwise },
            DrawingArc { edge: 6, center: pt(3, 17), direction: Direction::Clockwise },
        ]
    );
    for &arc in &arcs {
        assert_fillet_arc_tangent(&after, arc, 3_000_000);
    }

    // Whole 4-corner fillet undoes in a single undo step.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(drawing_points(&s, rect), before);
    assert!(drawing_arcs(&s, rect).is_empty());
}

/// Filleting all corners of an L-shaped outline rounds all five convex corners clockwise and
/// the single concave corner counterclockwise, keeping exact tangency and DRC closure.
#[test]
fn fillet_all_corners_of_l_shape_with_concave_corner() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    // Clockwise L-shape: corner 3 at (10, 10) is concave (inner reflex angle).
    let l_shape = add_drawing(
        &mut s,
        layer,
        &[(0, 0), (30_000_000, 0), (30_000_000, 10_000_000), (10_000_000, 10_000_000), (10_000_000, 30_000_000), (0, 30_000_000)],
        true,
        None,
    );
    let before = drawing_points(&s, l_shape);

    let result = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({
                "expected_revision": s.revision(),
                "drawing": l_shape,
                "style": "fillet",
                "size_nm": 2_000_000
            }),
        )
        .unwrap();
    assert_eq!(result["outline_corners"]["corners"], json!([0, 1, 2, 3, 4, 5]));

    let after = drawing_points(&s, l_shape);
    let arcs = drawing_arcs(&s, l_shape);
    assert_eq!(after.len(), 12);
    assert_eq!(arcs.len(), 6);
    assert_eq!(
        arcs,
        vec![
            DrawingArc { edge: 0, center: pt(2, 2), direction: Direction::Clockwise },
            DrawingArc { edge: 2, center: pt(28, 2), direction: Direction::Clockwise },
            DrawingArc { edge: 4, center: pt(28, 8), direction: Direction::Clockwise },
            // Concave corner 3 at (10, 10): arc from (12, 10) to (10, 12) around (12, 12) is CCW.
            DrawingArc { edge: 6, center: pt(12, 12), direction: Direction::Counterclockwise },
            DrawingArc { edge: 8, center: pt(8, 28), direction: Direction::Clockwise },
            DrawingArc { edge: 10, center: pt(2, 28), direction: Direction::Clockwise },
        ]
    );
    assert_eq!(after[6], pt(12, 10));
    assert_eq!(after[7], pt(10, 12));
    for &arc in &arcs {
        assert_fillet_arc_tangent(&after, arc, 2_000_000);
    }

    // DRC recognizes the filleted L-shape as a valid closed outline.
    let report = s.project().unwrap().boards().next().unwrap().check_design(drc::Rules::default());
    assert!(report.violations.iter().all(|f| !matches!(f.kind, drc::Kind::NoOutline | drc::Kind::AmbiguousOutline)));

    // Single undo step restores original L-shape.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(drawing_points(&s, l_shape), before);
    assert!(drawing_arcs(&s, l_shape).is_empty());
}

/// Non-orthogonal (diagonal / obtuse / acute) corners fillet cleanly within the 1 nm integer arc contract.
#[test]
fn fillet_non_orthogonal_corners_satisfies_exact_arc_contract() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    // Pentagon with a 45-degree diagonal edge: corner 1 is 135 deg, corner 2 is 135 deg.
    let poly = add_drawing(
        &mut s,
        layer,
        &[(0, 0), (20_000_000, 0), (30_000_000, 10_000_000), (30_000_000, 25_000_000), (0, 25_000_000)],
        true,
        None,
    );

    s.execute(
        EDIT_OUTLINE_CORNERS,
        &json!({
            "expected_revision": s.revision(),
            "drawing": poly,
            "style": "fillet",
            "size_nm": 3_000_000,
            "corners": [1, 2]
        }),
    )
    .unwrap();

    let after = drawing_points(&s, poly);
    let arcs = drawing_arcs(&s, poly);
    assert_eq!(arcs.len(), 2);
    for &arc in &arcs {
        assert_fillet_arc_tangent(&after, arc, 3_000_000);
    }
    let report = s.project().unwrap().boards().next().unwrap().check_design(drc::Rules::default());
    assert!(report.violations.iter().all(|f| !matches!(f.kind, drc::Kind::NoOutline | drc::Kind::AmbiguousOutline)));
}

/// Filleting a cut-out corner keeps the outer contour intact, stays closed in DRC, and enforces
/// edge clearance against the rounded cut-out arc.
#[test]
fn fillet_cutout_corner_preserves_outer_and_updates_drc() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let copper = s.project().unwrap().boards().next().unwrap().layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
    let outer = add_drawing(&mut s, layer, &[(0, 0), (40_000_000, 0), (40_000_000, 30_000_000), (0, 30_000_000)], true, None);
    let cutout = add_drawing(
        &mut s,
        layer,
        &[(10_000_000, 10_000_000), (20_000_000, 10_000_000), (20_000_000, 20_000_000), (10_000_000, 20_000_000)],
        true,
        None,
    );
    let outer_before = drawing_points(&s, outer);

    s.execute(
        EDIT_OUTLINE_CORNERS,
        &json!({
            "expected_revision": s.revision(),
            "drawing": cutout,
            "style": "fillet",
            "size_nm": 2_000_000,
            "corners": [1]
        }),
    )
    .unwrap();

    assert_eq!(drawing_points(&s, outer), outer_before);
    assert!(drawing_arcs(&s, outer).is_empty());
    let cutout_pts = drawing_points(&s, cutout);
    let cutout_arcs = drawing_arcs(&s, cutout);
    assert_eq!(cutout_pts, vec![pt(10, 10), pt(18, 10), pt(20, 12), pt(20, 20), pt(10, 20)]);
    assert_eq!(cutout_arcs, vec![DrawingArc { edge: 1, center: pt(18, 12), direction: Direction::Clockwise }]);
    assert_fillet_arc_tangent(&cutout_pts, cutout_arcs[0], 2_000_000);

    // Place a track inside the region that the 2 mm fillet reclaimed from the cutout corner:
    // original cutout had corner at (20, 10), filleted arc center is (18, 12) with radius 2 mm,
    // so (19.9, 10.1) is ~2.69 mm from (18, 12) — outside the filleted cutout (on board) and well
    // outside default 0.3 mm edge clearance!
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer": copper,
            "width_nm": 200_000,
            "points": [{"x_nm": 19_900_000, "y_nm": 10_100_000}, {"x_nm": 22_000_000, "y_nm": 10_100_000}],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let drc_report = s.project().unwrap().boards().next().unwrap().check_design(drc::Rules::default());
    assert!(drc_report.violations.iter().all(|f| !matches!(f.kind, drc::Kind::NoOutline | drc::Kind::AmbiguousOutline)));
    assert!(
        drc_report.violations.iter().all(|f| !matches!(f.kind, drc::Kind::OutsideBoard | drc::Kind::EdgeClearance)),
        "track in reclaimed fillet corner should be cleanly on board: {drc_report:#?}"
    );
}

/// Every required fillet refusal is atomic (leaves revision and bytes unchanged) and names the
/// offending corner(s), including arc-adjacent endpoints on already-filleted outlines.
#[test]
fn fillet_refusals_are_atomic_and_name_offending_corners() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    // 10 mm x 6 mm rectangle
    let rect = add_drawing(&mut s, layer, &[(0, 0), (10_000_000, 0), (10_000_000, 6_000_000), (0, 6_000_000)], true, None);
    // Open chain (closed: false)
    let open = add_drawing(&mut s, layer, &[(0, 20_000_000), (10_000_000, 20_000_000), (10_000_000, 30_000_000)], false, None);
    // Polygon with a collinear vertex at index 1
    let with_collinear = add_drawing(
        &mut s,
        layer,
        &[(0, 40_000_000), (5_000_000, 40_000_000), (10_000_000, 40_000_000), (10_000_000, 50_000_000), (0, 50_000_000)],
        true,
        None,
    );

    let before_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev = s.revision();

    // 1. Radius longer than adjoining edge (6 mm edge, 7 mm radius at corner 1).
    let err = s
        .execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev, "drawing": rect, "style": "fillet", "size_nm": 7_000_000, "corners": [1]}))
        .unwrap_err();
    assert!(err.to_string().contains("corner 1"), "expected corner 1 in error: {err}");

    // 2. Radius equal to adjoining edge (6 mm edge, 6 mm radius at corner 2).
    let err = s
        .execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev, "drawing": rect, "style": "fillet", "size_nm": 6_000_000, "corners": [2]}))
        .unwrap_err();
    assert!(err.to_string().contains("corner 2"), "expected corner 2 in error: {err}");

    // 3. Two fillets overlapping on one edge (6 mm edge between corners 1 and 2, radius 4 mm).
    let err = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": rect, "style": "fillet", "size_nm": 4_000_000, "corners": [1, 2]}),
        )
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("corner 1") && msg.contains("corner 2") && msg.contains("overlap"), "unexpected overlap error: {msg}");

    // 4. Two fillets meeting at midpoint of one edge (6 mm edge, radius 3 mm).
    let err = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": rect, "style": "fillet", "size_nm": 3_000_000, "corners": [1, 2]}),
        )
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("corner 1") && msg.contains("corner 2"), "unexpected meeting error: {msg}");

    // 5. Corner not between two straight edges (collinear vertex 1).
    let err = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": with_collinear, "style": "fillet", "size_nm": 1_000_000, "corners": [1]}),
        )
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("Corner 1") && msg.contains("not between two straight edges"), "unexpected collinear error: {msg}");

    // 6. Open outline (not a closed chain).
    let err =
        s.execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev, "drawing": open, "style": "fillet", "size_nm": 1_000_000})).unwrap_err();
    assert!(err.to_string().contains("not a closed chain"), "unexpected open error: {err}");

    // Nothing mutated across all refusals.
    assert_eq!(s.revision(), rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);

    // 7. Arc-adjacent corner is refused explicitly, while whole-outline skips arc endpoints and
    // fillets the remaining straight corners while preserving existing arcs.
    s.execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev, "drawing": rect, "style": "fillet", "size_nm": 1_000_000, "corners": [0]}))
        .unwrap();
    let rev2 = s.revision();
    let err_arc_start = s
        .execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev2, "drawing": rect, "style": "fillet", "size_nm": 1_000_000, "corners": [0]}))
        .unwrap_err();
    assert!(
        err_arc_start.to_string().contains("Corner 0") && err_arc_start.to_string().contains("not between two straight edges"),
        "unexpected arc-start error: {err_arc_start}"
    );
    let err_arc_end = s
        .execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev2, "drawing": rect, "style": "fillet", "size_nm": 1_000_000, "corners": [1]}))
        .unwrap_err();
    assert!(
        err_arc_end.to_string().contains("Corner 1") && err_arc_end.to_string().contains("not between two straight edges"),
        "unexpected arc-end error: {err_arc_end}"
    );
    assert_eq!(s.revision(), rev2);

    // Omitting corners fillets the remaining 3 straight corners [2, 3, 4] and keeps arc at edge 0.
    let rest = s
        .execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev2, "drawing": rect, "style": "fillet", "size_nm": 1_000_000}))
        .unwrap();
    assert_eq!(rest["outline_corners"]["corners"], json!([2, 3, 4]));
    assert_eq!(drawing_arcs(&s, rect).len(), 4);
}

/// A fillet arc that would collide with an inner cut-out is refused atomically.
#[test]
fn fillet_conflicting_with_inner_cutout_is_refused() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outer = add_drawing(&mut s, layer, &[(0, 0), (20_000_000, 0), (20_000_000, 20_000_000), (0, 20_000_000)], true, None);
    let _cutout =
        add_drawing(&mut s, layer, &[(1_000_000, 1_000_000), (4_000_000, 1_000_000), (4_000_000, 4_000_000), (1_000_000, 4_000_000)], true, None);
    let rev = s.revision();
    // 8 mm fillet at (0,0) has center (8,8), radius 8 mm; point (1,1) is outside the rounded
    // board and the arc crosses through the cutout edges.
    let err = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({
                "expected_revision": rev,
                "drawing": outer,
                "style": "fillet",
                "size_nm": 8_000_000,
                "corners": [0]
            }),
        )
        .unwrap_err();
    assert!(err.to_string().contains("corner 0"), "expected corner 0 in cutout conflict error: {err}");
    assert_eq!(s.revision(), rev);
}

/// Downstream DRC (closure, edge clearance / outside board), native document export and board
/// clipboard export accept a filleted outline directly; Gerber fabrication export on this base
/// explicitly refuses curved drawings.
#[test]
fn downstream_drc_closure_edge_clearance_and_exports_accept_fillet() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let copper = s.project().unwrap().boards().next().unwrap().layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
    let rect = add_drawing(&mut s, layer, &[(0, 0), (20_000_000, 0), (20_000_000, 20_000_000), (0, 20_000_000)], true, None);
    // Track tucked near corner 0 at (1 mm, 1 mm) -> (2 mm, 1 mm): inside the square, outside a
    // 5 mm radius fillet arc (center (5,5), distance to (1,1) is ~5.66 mm > 5 mm).
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer": copper,
            "width_nm": 250_000,
            "points": [{"x_nm": 1_000_000, "y_nm": 1_000_000}, {"x_nm": 2_000_000, "y_nm": 1_000_000}],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();

    let before_report = s.project().unwrap().boards().next().unwrap().check_design(drc::Rules::default());
    assert!(before_report.violations.iter().all(|f| !matches!(f.kind, drc::Kind::NoOutline | drc::Kind::EdgeClearance | drc::Kind::OutsideBoard)));

    s.execute(
        EDIT_OUTLINE_CORNERS,
        &json!({
            "expected_revision": s.revision(),
            "drawing": rect,
            "style": "fillet",
            "size_nm": 5_000_000,
            "corners": [0]
        }),
    )
    .unwrap();

    // DRC closure + analytic edge clearance / outside-board see the circular fillet arc.
    let after_report = s.project().unwrap().boards().next().unwrap().check_design(drc::Rules::default());
    assert!(after_report.violations.iter().all(|f| f.kind != drc::Kind::NoOutline), "filleted outline remains closed");
    assert!(
        after_report.violations.iter().any(|f| matches!(f.kind, drc::Kind::OutsideBoard | drc::Kind::EdgeClearance)),
        "DRC must see the filleted arc edge: {after_report:#?}"
    );

    // Export 1: native board document export round-trips the filleted outline and its arc.
    let exported_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let reloaded = decode_documents(&exported_docs).unwrap();
    let reloaded_drawing = reloaded.boards().next().unwrap().drawings().into_iter().find(|d| d.id == rect).unwrap();
    assert_eq!(reloaded_drawing.points, drawing_points(&s, rect));
    assert_eq!(reloaded_drawing.arcs, drawing_arcs(&s, rect));

    // Export 2: board clipboard export preserves the filleted outline and circular arc.
    let selection = crate::board::clipboard::BoardSelection::parse(&json!({"drawings": [rect]})).unwrap();
    let fragment = crate::board::clipboard::BoardFragment::capture(s.project().unwrap(), &selection, false).unwrap();
    let clipboard_text = fragment.to_text().unwrap();
    let parsed_fragment = crate::board::clipboard::BoardFragment::from_text(&clipboard_text).unwrap();
    assert_eq!(parsed_fragment.counts().3, 1);
    assert!(clipboard_text.contains("\"arcs\""), "clipboard export should carry fillet arcs: {clipboard_text}");

    // Gerber fabrication output does not yet support curved drawings on this base.
    let fab_err = s.project().unwrap().boards().next().unwrap().fabrication_outputs().unwrap_err();
    assert!(fab_err.to_string().contains("curved drawings"), "unexpected fabrication result: {fab_err}");
}
