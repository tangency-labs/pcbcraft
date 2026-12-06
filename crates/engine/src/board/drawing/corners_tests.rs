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
    assert_eq!(
        drawing_points(&s, rect),
        vec![pt(0, 3), pt(3, 0), pt(27, 0), pt(30, 3), pt(30, 17), pt(27, 20), pt(3, 20), pt(0, 17)]
    );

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
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": rect, "style": "chamfer", "size_nm": 7_000_000, "corners": [1]}),
        )
        .unwrap_err();
    assert!(err.to_string().contains("corner 1"), "expected corner 1 in error: {err}");

    // 2. Distance equal to adjoining edge (6 mm edge, 6 mm chamfer at corner 2).
    let err = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": rect, "style": "chamfer", "size_nm": 6_000_000, "corners": [2]}),
        )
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
    let err = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": open, "style": "chamfer", "size_nm": 1_000_000}),
        )
        .unwrap_err();
    assert!(err.to_string().contains("not a closed chain"), "unexpected open error: {err}");

    // 7. Stale revision.
    let err = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev + 99, "drawing": rect, "style": "chamfer", "size_nm": 1_000_000}),
        )
        .unwrap_err();
    assert!(matches!(err, CommandError::StaleRevision { current } if current == rev));

    // 8. Invalid size / unknown style / out-of-range corner / empty corners / duplicate corner.
    assert!(
        s.execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": rect, "style": "chamfer", "size_nm": 0})
        )
        .is_err()
    );
    assert!(
        s.execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": rect, "style": "fillet", "size_nm": 1_000_000})
        )
        .is_err()
    );
    assert!(
        s.execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": rect, "style": "chamfer", "size_nm": 1_000_000, "corners": []})
        )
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
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"expected_revision": rev, "drawing": rect, "style": "chamfer", "size_nm": 1_000_000, "corners": [9]}),
        )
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
    let _cutout = add_drawing(
        &mut s,
        layer,
        &[(2_000_000, 2_000_000), (6_000_000, 2_000_000), (6_000_000, 6_000_000), (2_000_000, 6_000_000)],
        true,
        None,
    );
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
