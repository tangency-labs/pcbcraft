use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, CHECK_DESIGN, EXPORT_FABRICATION, INITIALIZE_BOARD_SETUP,
    board::{
        arc::{Direction, validate_arc_geometry},
        drc,
        setup::LayerPurpose,
    },
    persistence::{CURRENT_BOARD_FORMAT, CURVED_DRAWING_BOARD_FORMAT, decode_documents, encode_documents},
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
    assert!(s.execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev, "drawing": rect, "style": "unknown", "size_nm": 1_000_000})).is_err());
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

/// Even when unrelated outline contours already overlap elsewhere on the board, a chamfer that
/// introduces a new collision with another contour is refused, while a chamfer that repairs a
/// pre-existing overlap is permitted.
#[test]
fn chamfer_refuses_new_collision_despite_unrelated_overlap_and_allows_repair() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    // Main outer square 20x20 mm and inner cut-out (2,2)..(6,6) mm.
    let outer = add_drawing(&mut s, layer, &[(0, 0), (20_000_000, 0), (20_000_000, 20_000_000), (0, 20_000_000)], true, None);
    let _cutout =
        add_drawing(&mut s, layer, &[(2_000_000, 2_000_000), (6_000_000, 2_000_000), (6_000_000, 6_000_000), (2_000_000, 6_000_000)], true, None);
    // Two unrelated overlapping outline rectangles off to the right so full-board validation fails before the edit.
    let _bad_a = add_drawing(&mut s, layer, &[(30_000_000, 0), (40_000_000, 0), (40_000_000, 10_000_000), (30_000_000, 10_000_000)], true, None);
    let _bad_b = add_drawing(&mut s, layer, &[(35_000_000, 0), (45_000_000, 0), (45_000_000, 10_000_000), (35_000_000, 10_000_000)], true, None);
    let rev = s.revision();

    // 8 mm chamfer at corner 0 crosses the (2,2)..(6,6) cut-out and must be refused in dry-run and apply.
    for dry_run in [true, false] {
        let err = s
            .execute(
                EDIT_OUTLINE_CORNERS,
                &json!({
                    "expected_revision": rev,
                    "drawing": outer,
                    "style": "chamfer",
                    "size_nm": 8_000_000,
                    "corners": [0],
                    "dry_run": dry_run
                }),
            )
            .unwrap_err();
        assert!(err.to_string().contains("corner 0"), "expected corner 0 in collision error (dry_run={dry_run}): {err}");
    }
    assert_eq!(s.revision(), rev);

    // Repair case: a rectangle overlapping corner 1 of a 20x20 mm outline at (19,-1)..(23,3) mm;
    // chamfering corner 1 by 5 mm moves the corner behind x - y = 15, clearing the overlap.
    let mut repair = configured_session();
    let rlayer = outline_layer(&repair);
    let board = add_drawing(&mut repair, rlayer, &[(0, 0), (20_000_000, 0), (20_000_000, 20_000_000), (0, 20_000_000)], true, None);
    let _intruder = add_drawing(
        &mut repair,
        rlayer,
        &[(19_000_000, -1_000_000), (23_000_000, -1_000_000), (23_000_000, 3_000_000), (19_000_000, 3_000_000)],
        true,
        None,
    );
    repair
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({
                "expected_revision": repair.revision(),
                "drawing": board,
                "style": "chamfer",
                "size_nm": 5_000_000,
                "corners": [1]
            }),
        )
        .unwrap();
}

/// Cut-outs drawn as open segment chains on outline layers participate in collision and nesting
/// validation, while incomplete dangling open segments do not block unrelated valid chamfers.
#[test]
fn chamfer_validates_open_segment_cutouts_and_allows_incomplete_open_chains() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outer = add_drawing(&mut s, layer, &[(0, 0), (20_000_000, 0), (20_000_000, 20_000_000), (0, 20_000_000)], true, None);
    // Cut-out (2,2)..(6,6) mm drawn as four separate open segments.
    add_drawing(&mut s, layer, &[(2_000_000, 2_000_000), (6_000_000, 2_000_000)], false, None);
    add_drawing(&mut s, layer, &[(6_000_000, 2_000_000), (6_000_000, 6_000_000)], false, None);
    add_drawing(&mut s, layer, &[(6_000_000, 6_000_000), (2_000_000, 6_000_000)], false, None);
    add_drawing(&mut s, layer, &[(2_000_000, 6_000_000), (2_000_000, 2_000_000)], false, None);
    let rev = s.revision();

    // 8 mm chamfer reaches the open-segment cut-out and must be refused.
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
    assert!(err.to_string().contains("corner 0"), "expected corner 0 in open-segment cutout collision: {err}");

    // 13 mm chamfer would leave the open-segment cut-out outside the board outline.
    let err = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({
                "expected_revision": rev,
                "drawing": outer,
                "style": "chamfer",
                "size_nm": 13_000_000,
                "corners": [0]
            }),
        )
        .unwrap_err();
    assert!(err.to_string().contains("corner 0"), "expected corner 0 in open-segment cutout un-nesting: {err}");
    assert_eq!(s.revision(), rev);

    // 2 mm chamfer stays clear of the open-segment cut-out and succeeds.
    s.execute(
        EDIT_OUTLINE_CORNERS,
        &json!({
            "expected_revision": rev,
            "drawing": outer,
            "style": "chamfer",
            "size_nm": 2_000_000,
            "corners": [0]
        }),
    )
    .unwrap();
    assert!(s.project().unwrap().boards().next().unwrap().profile_drawings().is_ok());

    // An incomplete open chain elsewhere stays on its current path and does not block a valid chamfer.
    let mut partial = configured_session();
    let player = outline_layer(&partial);
    let p_outer = add_drawing(&mut partial, player, &[(0, 0), (20_000_000, 0), (20_000_000, 20_000_000), (0, 20_000_000)], true, None);
    add_drawing(&mut partial, player, &[(30_000_000, 0), (35_000_000, 0)], false, None);
    partial
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({
                "expected_revision": partial.revision(),
                "drawing": p_outer,
                "style": "chamfer",
                "size_nm": 2_000_000,
                "corners": [0]
            }),
        )
        .unwrap();
}

/// Footprint-owned cutouts participate in candidate profile validation for both dry-run previews
/// and committed chamfer edits.
#[test]
fn chamfer_validates_footprint_owned_cutouts_in_candidate_profile() {
    use crate::{PLACE_FOOTPRINT, PLACE_RESISTOR, board::definition::USER_ARTWORK_FORMAT};
    use std::sync::Arc;

    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outer = add_drawing(&mut s, layer, &[(0, 0), (20_000_000, 0), (20_000_000, 20_000_000), (0, 20_000_000)], true, None);
    s.apply(PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    let symbol = s.project().unwrap().symbols()[0].id().to_owned();
    s.apply(
        PLACE_FOOTPRINT,
        &json!({
            "symbol": symbol,
            "definition": "resistor-0402",
            "mapping": {"1": "1", "2": "2"},
            "x_nm": 10_000_000,
            "y_nm": 10_000_000,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    // Attach a footprint-owned cutout spanning board coordinates (2,2)..(6,6) mm (relative to footprint at (10,10) mm).
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let key = board.footprints()[0].key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.to_owned();
    definition.outline_cutouts = vec![vec![pt(-8, -8), pt(-4, -8), pt(-4, -4), pt(-8, -4)]];
    s.open_snapshot(Arc::new(project));
    assert!(s.project().unwrap().boards().next().unwrap().profile_drawings().is_ok());

    let rev = s.revision();
    // 8 mm chamfer at corner 0 crosses the footprint-owned cutout at (2,2)..(6,6) mm.
    for dry_run in [true, false] {
        let err = s
            .execute(
                EDIT_OUTLINE_CORNERS,
                &json!({
                    "expected_revision": rev,
                    "drawing": outer,
                    "style": "chamfer",
                    "size_nm": 8_000_000,
                    "corners": [0],
                    "dry_run": dry_run
                }),
            )
            .unwrap_err();
        assert!(err.to_string().contains("corner 0"), "expected corner 0 in footprint cutout collision (dry_run={dry_run}): {err}");
    }
    // 13 mm chamfer removes the region enclosing the footprint-owned cutout.
    let err = s
        .execute(
            EDIT_OUTLINE_CORNERS,
            &json!({
                "expected_revision": rev,
                "drawing": outer,
                "style": "chamfer",
                "size_nm": 13_000_000,
                "corners": [0]
            }),
        )
        .unwrap_err();
    assert!(err.to_string().contains("corner 0"), "expected corner 0 in footprint cutout un-nesting: {err}");
    assert_eq!(s.revision(), rev);

    // 2 mm chamfer stays clear of the footprint-owned cutout and preserves valid fabrication output.
    s.execute(
        EDIT_OUTLINE_CORNERS,
        &json!({
            "expected_revision": rev,
            "drawing": outer,
            "style": "chamfer",
            "size_nm": 2_000_000,
            "corners": [0]
        }),
    )
    .unwrap();
    assert!(s.project().unwrap().boards().next().unwrap().profile_drawings().is_ok());
    assert!(s.project().unwrap().boards().next().unwrap().fabrication_outputs().is_ok());
}

/// A chamfer that cuts completely past an enclosed cut-out without touching it must still be
/// refused so the former cut-out cannot become solid board material.
#[test]
fn chamfer_refuses_turning_cutout_into_board_material() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outer = add_drawing(&mut s, layer, &[(0, 0), (20_000_000, 0), (20_000_000, 20_000_000), (0, 20_000_000)], true, None);
    let _cutout =
        add_drawing(&mut s, layer, &[(2_000_000, 2_000_000), (6_000_000, 2_000_000), (6_000_000, 6_000_000), (2_000_000, 6_000_000)], true, None);
    let rev = s.revision();

    // 13 mm chamfer at corner 0 puts diagonal x + y = 13 strictly past (6,6), so boundaries do
    // not touch, yet the cut-out is left outside the board outline.
    for dry_run in [true, false] {
        let err = s
            .execute(
                EDIT_OUTLINE_CORNERS,
                &json!({
                    "expected_revision": rev,
                    "drawing": outer,
                    "style": "chamfer",
                    "size_nm": 13_000_000,
                    "corners": [0],
                    "dry_run": dry_run
                }),
            )
            .unwrap_err();
        assert!(err.to_string().contains("corner 0"), "expected corner 0 in un-nesting error (dry_run={dry_run}): {err}");
    }
    assert_eq!(s.revision(), rev);
}

/// Convert whole-millimetre coordinates to nanometre tuples for [`add_drawing`].
fn mm(points: &[(i64, i64)]) -> Vec<(i64, i64)> {
    points.iter().map(|&(x, y)| (x * 1_000_000, y * 1_000_000)).collect()
}

/// Run one chamfer on `drawing` at the session's current revision.
fn chamfer(s: &mut Session, drawing: Uuid, size_nm: i64, corners: &[usize], dry_run: bool) -> Result<Value, CommandError> {
    let rev = s.revision();
    s.execute(
        EDIT_OUTLINE_CORNERS,
        &json!({
            "expected_revision": rev,
            "drawing": drawing,
            "style": "chamfer",
            "size_nm": size_nm,
            "corners": corners,
            "dry_run": dry_run
        }),
    )
}

/// A self-crossing outline drawing forms no valid contour, yet its edges still block a new cut
/// that crosses them; a chamfer that stays clear of it still succeeds.
#[test]
fn chamfer_refuses_crossing_edges_of_invalid_outline_drawing() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outer = add_drawing(&mut s, layer, &mm(&[(0, 0), (20, 0), (20, 20), (0, 20)]), true, None);
    add_drawing(&mut s, layer, &mm(&[(2, 2), (6, 6), (2, 6), (6, 2)]), true, None);
    let rev = s.revision();
    for dry_run in [true, false] {
        let err = chamfer(&mut s, outer, 9_000_000, &[0], dry_run).unwrap_err();
        assert!(err.to_string().contains("corner 0"), "expected corner 0 in crossing error (dry_run={dry_run}): {err}");
    }
    assert_eq!(s.revision(), rev);
    chamfer(&mut s, outer, 2_000_000, &[0], false).unwrap();
    assert_eq!(drawing_points(&s, outer)[..2], [pt(0, 2), pt(2, 0)]);
}

/// A contour that already touches the edited outline is still checked for new contacts made by
/// the cut; a chamfer that leaves only the old contact in place is accepted.
#[test]
fn chamfer_refuses_new_crossing_with_contour_that_already_touches() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outline = add_drawing(&mut s, layer, &mm(&[(0, 0), (20, 0), (20, 8), (8, 8), (8, 20), (0, 20)]), true, None);
    add_drawing(&mut s, layer, &mm(&[(8, 10), (13, 10), (13, 11), (8, 11)]), true, None);
    let rev = s.revision();
    for dry_run in [true, false] {
        let err = chamfer(&mut s, outline, 6_000_000, &[3], dry_run).unwrap_err();
        assert!(err.to_string().contains("corner 3"), "expected corner 3 in crossing error (dry_run={dry_run}): {err}");
    }
    assert_eq!(s.revision(), rev);
    chamfer(&mut s, outline, 1_000_000, &[3], false).unwrap();
    assert_eq!(drawing_points(&s, outline)[3..5], [pt(9, 8), pt(8, 9)]);
}

/// A cut endpoint rounded off its diagonal edge is new boundary: an open outline segment that ends
/// there, and never touched the original edge, makes the chamfer refused. When the endpoint stays
/// exactly on the original edge, a segment that already touched it there is an old contact.
#[test]
fn chamfer_refuses_new_contact_at_endpoint_rounded_off_diagonal_edge() {
    let triangle = [(0, 0), (0, 10_000_000), (4_000_000, 3_000_000)];

    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outline = add_drawing(&mut s, layer, &triangle, true, None);
    add_drawing(&mut s, layer, &[(700_001, 600_001), (800_001, 600_001)], false, None);
    let rev = s.revision();
    for dry_run in [true, false] {
        let err = chamfer(&mut s, outline, 1_000_001, &[0], dry_run).unwrap_err();
        assert!(err.to_string().contains("corner 0"), "expected corner 0 in rounded-endpoint contact error (dry_run={dry_run}): {err}");
    }
    assert_eq!(s.revision(), rev);
    assert_eq!(drawing_points(&s, outline), triangle.iter().map(|&(x_nm, y_nm)| Point { x_nm, y_nm }).collect::<Vec<_>>());

    let mut exact = configured_session();
    let layer = outline_layer(&exact);
    let outline = add_drawing(&mut exact, layer, &triangle, true, None);
    add_drawing(&mut exact, layer, &[(700_000, 600_000), (800_000, 600_000)], false, None);
    chamfer(&mut exact, outline, 1_000_000, &[0], false).unwrap();
    assert_eq!(drawing_points(&exact, outline)[..2], [Point { x_nm: 800_000, y_nm: 600_000 }, Point { x_nm: 0, y_nm: 1_000_000 }]);
}

/// A shortened edge whose rounded endpoint left its diagonal original edge is new boundary: an
/// open outline segment that touches no original edge and not the cut, but crosses the sliver
/// between the old edge and the shortened one, makes the chamfer refused. With an exact endpoint
/// the shortened edge is part of the old edge, and the same segment's old contact is accepted.
#[test]
fn chamfer_refuses_new_contact_on_shortened_edge_rounded_off_diagonal_edge() {
    let segment = [(1_333_305, 1_000_041), (1_333_335, 1_000_001)];
    let triangle = [(0, 0), (0, 10_000_000), (4_000_001, 3_000_000)];

    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outline = add_drawing(&mut s, layer, &triangle, true, None);
    add_drawing(&mut s, layer, &segment, false, None);
    let rev = s.revision();
    for dry_run in [true, false] {
        let err = chamfer(&mut s, outline, 1_000_000, &[0], dry_run).unwrap_err();
        assert!(err.to_string().contains("corner 0"), "expected corner 0 in shortened-edge contact error (dry_run={dry_run}): {err}");
    }
    assert_eq!(s.revision(), rev);
    assert_eq!(drawing_points(&s, outline), triangle.iter().map(|&(x_nm, y_nm)| Point { x_nm, y_nm }).collect::<Vec<_>>());

    let mut exact = configured_session();
    let layer = outline_layer(&exact);
    let outline = add_drawing(&mut exact, layer, &[(0, 0), (0, 10_000_000), (4_000_000, 3_000_000)], true, None);
    add_drawing(&mut exact, layer, &segment, false, None);
    chamfer(&mut exact, outline, 1_000_000, &[0], false).unwrap();
    assert_eq!(drawing_points(&exact, outline)[..2], [Point { x_nm: 800_000, y_nm: 600_000 }, Point { x_nm: 0, y_nm: 1_000_000 }]);
}

/// The new boundary edges are each cut plus each shortened edge that rounding moved off its
/// original edge, naming the corner whose rounded endpoint left the edge.
#[test]
fn new_boundary_edges_list_cuts_and_only_shortened_edges_off_their_original_edge() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let before = [p(0, 0), p(0, 10_000_000), p(4_000_001, 3_000_000)];
    let after = [p(800_000, 600_000), p(0, 1_000_000), p(0, 10_000_000), p(4_000_001, 3_000_000)];
    let edges = new_boundary_edges(&before, &after, &[0]);
    let listed: Vec<_> = edges.iter().map(|edge| (edge.corners.clone(), edge.start, edge.start_on_old, edge.end, edge.end_on_old)).collect();
    assert_eq!(
        listed,
        [
            (vec![0], BoardPoint([800_000, 600_000]), false, BoardPoint([0, 1_000_000]), true),
            (vec![0], BoardPoint([4_000_001, 3_000_000]), true, BoardPoint([800_000, 600_000]), false),
        ]
    );
    let exact_before = [p(0, 0), p(0, 10_000_000), p(4_000_000, 3_000_000)];
    let exact_after = [p(800_000, 600_000), p(0, 1_000_000), p(0, 10_000_000), p(4_000_000, 3_000_000)];
    let edges = new_boundary_edges(&exact_before, &exact_after, &[0]);
    assert_eq!(edges.len(), 1, "only the cut is new boundary when both endpoints are exact");
    assert!(edges[0].start_on_old && edges[0].end_on_old);
}

/// The endpoint exemption of [`edge_makes_new_contact`] holds only for an endpoint on the old contour.
#[test]
fn cut_endpoint_contact_is_old_only_on_original_contour() {
    let (s, e) = (BoardPoint([800_001, 600_001]), BoardPoint([0, 1_000_001]));
    let old = [BoardPoint([0, 0]), BoardPoint([0, 10_000_000]), BoardPoint([4_000_000, 3_000_000])];
    // Non-collinear touch at the start endpoint only.
    let (c, d) = (BoardPoint([700_001, 600_001]), BoardPoint([800_001, 600_001]));
    assert!(edge_makes_new_contact(s, e, false, true, &old, c, d));
    assert!(!edge_makes_new_contact(s, e, true, true, &old, c, d));
    // Collinear contact at the start endpoint only.
    let (c, d) = (BoardPoint([1_600_002, 200_001]), BoardPoint([800_001, 600_001]));
    assert!(edge_makes_new_contact(s, e, false, true, &old, c, d));
    assert!(!edge_makes_new_contact(s, e, true, false, &old, c, d));
    // Non-collinear touch at the end endpoint only.
    let (c, d) = (BoardPoint([0, 1_000_001]), BoardPoint([-5, 1_000_001]));
    assert!(edge_makes_new_contact(s, e, true, false, &old, c, d));
    assert!(!edge_makes_new_contact(s, e, false, true, &old, c, d));
    // Collinear contact at the end endpoint only.
    let (c, d) = (BoardPoint([0, 1_000_001]), BoardPoint([-800_001, 1_400_001]));
    assert!(edge_makes_new_contact(s, e, true, false, &old, c, d));
    assert!(!edge_makes_new_contact(s, e, false, true, &old, c, d));
    // A proper crossing off the original contour is new whatever the endpoint flags say.
    let (c, d) = (BoardPoint([400_000, 0]), BoardPoint([400_000, 2_000_000]));
    assert!(edge_makes_new_contact(s, e, true, true, &old, c, d));
}

/// A contact inside a new-boundary edge is old exactly when its point lies on the original contour:
/// an endpoint of the other segment there, or a proper crossing through it; points off the
/// original contour stay new.
#[test]
fn interior_contact_is_old_only_on_original_contour() {
    // The closing edge of this triangle, shortened by chamfers at both ends, runs from (3200002,
    // 2400000) to (800000, 600000) and crosses its original edge only at (2000001, 1500000).
    let old = [BoardPoint([0, 0]), BoardPoint([0, 10_000_000]), BoardPoint([4_000_002, 3_000_000])];
    let (s, e) = (BoardPoint([3_200_002, 2_400_000]), BoardPoint([800_000, 600_000]));
    let mid = BoardPoint([2_000_001, 1_500_000]);
    // An open segment ending at the shared point touched the original edge there already.
    assert!(!edge_makes_new_contact(s, e, false, false, &old, mid, BoardPoint([3_000_000, 0])));
    assert!(!edge_makes_new_contact(s, e, false, false, &old, BoardPoint([3_000_000, 0]), mid));
    // A segment crossing properly through the shared point is old as well.
    assert!(!edge_makes_new_contact(s, e, false, false, &old, BoardPoint([2_000_001, 1_000_000]), BoardPoint([2_000_001, 2_000_000])));
    // A proper crossing of the shortened edge off the original edge is new.
    assert!(edge_makes_new_contact(s, e, false, false, &old, BoardPoint([1_000_000, 0]), BoardPoint([1_000_000, 2_000_000])));
    // The crossing point must lie on the original segment, not merely on its supporting line.
    let (c, d) = (BoardPoint([2_000_001, 1_000_000]), BoardPoint([2_000_001, 2_000_000]));
    assert!(crossing_on_segment(s, e, c, d, old[2], old[0]));
    assert!(!crossing_on_segment(s, e, c, d, old[1], old[2]));
    assert!(!crossing_on_segment(s, e, c, d, old[2], BoardPoint([2_800_001, 2_100_000])));
}

/// Chamfering both ends of a diagonal edge rounds the shortened edge across its original edge; an
/// open outline segment that ends at that shared point keeps its old contact, in preview and apply.
#[test]
fn chamfer_keeps_contact_where_shortened_edge_crosses_its_original_edge() {
    let triangle = [(0, 0), (0, 10_000_000), (4_000_002, 3_000_000)];
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outline = add_drawing(&mut s, layer, &triangle, true, None);
    add_drawing(&mut s, layer, &[(2_000_001, 1_500_000), (3_000_000, 0)], false, None);
    let preview = chamfer(&mut s, outline, 1_000_000, &[0, 2], true).unwrap();
    assert!(preview.is_object());
    chamfer(&mut s, outline, 1_000_000, &[0, 2], false).unwrap();
    let points = drawing_points(&s, outline);
    assert_eq!(points.first(), Some(&Point { x_nm: 800_000, y_nm: 600_000 }));
    assert_eq!(points.last(), Some(&Point { x_nm: 3_200_002, y_nm: 2_400_000 }));
}

/// A cut endpoint rounded off the edge it was measured along may still lie on another original
/// edge; a segment that touched the original contour there keeps that old contact, while a
/// segment ending at the other, new cut endpoint is refused.
#[test]
fn chamfer_keeps_contact_at_cut_endpoint_on_another_original_edge() {
    let outline_points = [(8, 0), (10, 12), (3, 0), (9, 9)];
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outline = add_drawing(&mut s, layer, &outline_points, true, None);
    add_drawing(&mut s, layer, &[(4, 3), (5, 3)], false, None);
    chamfer(&mut s, outline, 3, &[2], true).unwrap();
    chamfer(&mut s, outline, 3, &[2], false).unwrap();
    assert_eq!(drawing_points(&s, outline)[2..4], [Point { x_nm: 5, y_nm: 3 }, Point { x_nm: 5, y_nm: 2 }]);

    let mut refused = configured_session();
    let layer = outline_layer(&refused);
    let outline = add_drawing(&mut refused, layer, &outline_points, true, None);
    add_drawing(&mut refused, layer, &[(4, 2), (5, 2)], false, None);
    let rev = refused.revision();
    for dry_run in [true, false] {
        let err = chamfer(&mut refused, outline, 3, &[2], dry_run).unwrap_err();
        assert!(err.to_string().contains("corner 2"), "expected corner 2 in new-endpoint contact error (dry_run={dry_run}): {err}");
    }
    assert_eq!(refused.revision(), rev);
}

/// Repairing a self-crossing outline must not swallow a separate contour that was outside it.
#[test]
fn chamfer_repairing_self_crossing_outline_refuses_enclosing_other_contour() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outline = add_drawing(&mut s, layer, &mm(&[(0, 0), (20, 0), (20, -10), (3, -10), (3, 2), (-3, 2), (-3, 20), (0, 20)]), true, None);
    add_drawing(&mut s, layer, &mm(&[(5, 5), (6, 5), (6, 6), (5, 6)]), true, None);
    let rev = s.revision();
    for dry_run in [true, false] {
        let err = chamfer(&mut s, outline, 13_000_000, &[0], dry_run).unwrap_err();
        assert!(err.to_string().contains("enclose another"), "expected enclosure error (dry_run={dry_run}): {err}");
        assert!(err.to_string().contains("corner 0"), "expected corner 0 in enclosure error (dry_run={dry_run}): {err}");
    }
    assert_eq!(s.revision(), rev);
}

/// Chamfering a self-touching outline must not leave its enclosed cut-out outside the board.
#[test]
fn chamfer_on_self_touching_outline_refuses_leaving_cutout_outside() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outline = add_drawing(&mut s, layer, &mm(&[(0, 0), (20, 0), (20, 20), (40, 20), (40, 40), (20, 40), (20, 20), (0, 20)]), true, None);
    add_drawing(&mut s, layer, &mm(&[(2, 2), (6, 2), (6, 6), (2, 6)]), true, None);
    let rev = s.revision();
    for dry_run in [true, false] {
        let err = chamfer(&mut s, outline, 13_000_000, &[0, 2], dry_run).unwrap_err();
        assert!(err.to_string().contains("outside the board outline"), "expected un-nesting error (dry_run={dry_run}): {err}");
        assert!(err.to_string().contains("corners 0 and 2"), "expected corners in un-nesting error (dry_run={dry_run}): {err}");
    }
    assert_eq!(s.revision(), rev);
}

/// A closed comb-shaped outline drawing with `vertices` vertices, its lower-left corner at
/// (`x_nm`, `y_nm`): a straight bottom edge and a zigzag top.
fn comb(x_nm: i64, y_nm: i64, vertices: usize) -> Vec<(i64, i64)> {
    let teeth = vertices - 2;
    let step = 100_000;
    let mut points = vec![(x_nm, y_nm), (x_nm + (teeth as i64 - 1) * step, y_nm)];
    points.extend((0..teeth).rev().map(|k| (x_nm + k as i64 * step, y_nm + 2_000_000 + (k as i64 % 2) * 500_000)));
    points
}

/// Even when the profile is already invalid, a chamfer may not push the combined authored and
/// footprint-owned outline past the substrate's 4,096-vertex limit.
#[test]
fn chamfer_refuses_exceeding_combined_profile_vertex_limit_on_invalid_profile() {
    use crate::{PLACE_FOOTPRINT, PLACE_RESISTOR, board::definition::USER_ARTWORK_FORMAT};
    use std::sync::Arc;

    let mut s = configured_session();
    let layer = outline_layer(&s);
    let outer = add_drawing(&mut s, layer, &mm(&[(0, 0), (20, 0), (20, 20), (0, 20)]), true, None);
    for row in 0..15 {
        add_drawing(&mut s, layer, &comb(30_000_000, 30_000_000 + row * 5_000_000, 256), true, None);
    }
    // The last comb overlaps row 14, so the profile is invalid before the edit.
    add_drawing(&mut s, layer, &comb(30_000_000, 30_000_000 + 14 * 5_000_000 + 1_000_000, 248), true, None);
    s.apply(PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    let symbol = s.project().unwrap().symbols()[0].id().to_owned();
    s.apply(
        PLACE_FOOTPRINT,
        &json!({
            "symbol": symbol,
            "definition": "resistor-0402",
            "mapping": {"1": "1", "2": "2"},
            "x_nm": 10_000_000,
            "y_nm": 10_000_000,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let key = board.footprints()[0].key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.to_owned();
    definition.outline_cutouts = vec![vec![pt(-8, -8), pt(-4, -8), pt(-4, -4), pt(-8, -4)]];
    s.open_snapshot(Arc::new(project));
    let view = s.project().unwrap().boards().next().unwrap();
    let authored: usize = view.drawings().into_iter().filter(|d| d.layer == layer).map(|d| d.points.len()).sum();
    assert_eq!((authored, view.footprint_outline().map(|d| d.points.len()).sum::<usize>()), (4092, 4));
    assert!(view.profile_drawings().is_err());

    let rev = s.revision();
    for dry_run in [true, false] {
        let err = chamfer(&mut s, outer, 1_000_000, &[2], dry_run).unwrap_err();
        assert!(matches!(err, CommandError::CapExceeded(_)), "expected vertex cap error (dry_run={dry_run}): {err}");
        assert!(err.to_string().contains("corner 2") && err.to_string().contains("4097"), "expected corner and count: {err}");
    }
    assert_eq!(s.revision(), rev);
}

/// A notch has a reversed sweep. Both sweeps round-trip as native arcs in one undo step.
#[test]
fn round_concave_outline_preview_and_undo() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let id = add_drawing(
        &mut s,
        layer,
        &[(0, 0), (20_000_000, 0), (20_000_000, 8_000_000), (10_000_000, 8_000_000), (10_000_000, 16_000_000), (0, 16_000_000)],
        true,
        None,
    );
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut params = json!({"drawing":id,"style":"round","size_nm":2_000_000,"expected_revision":s.revision(),"dry_run":true});
    let preview = s.execute(EDIT_OUTLINE_CORNERS, &params).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    params["dry_run"] = json!(false);
    let result = s.execute(EDIT_OUTLINE_CORNERS, &params).unwrap();
    assert_eq!(result["outline_corners"]["arcs"], preview["outline_corners"]["arcs"]);
    let d = &s.project().unwrap().boards().next().unwrap().drawings()[0];
    assert_eq!(d.arcs.len(), 6);
    assert_eq!(d.points[..2], [pt(0, 2), pt(2, 0)]);
    assert_eq!(d.arcs[0].center, pt(2, 2));
    assert_eq!(d.arcs[3].center, pt(12, 10));
    assert_ne!(d.arcs[0].direction, d.arcs[3].direction);
    assert!(eligible_corners(d).is_empty());
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// An arc may neither swallow a nearby cutout nor run into the next trim.
#[test]
fn round_refuses_overlap_and_lost_cutout() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let id = add_drawing(&mut s, layer, &[(0, 0), (10_000_000, 0), (10_000_000, 10_000_000), (0, 10_000_000)], true, None);
    add_drawing(&mut s, layer, &[(100_000, 100_000), (200_000, 100_000), (200_000, 200_000), (100_000, 200_000)], true, None);
    let rev = s.revision();
    for (size, corners) in [(2_000_000, vec![0]), (5_000_000, vec![1, 2])] {
        assert!(
            s.execute(EDIT_OUTLINE_CORNERS, &json!({"drawing":id,"style":"round","size_nm":size,"corners":corners,"expected_revision":rev})).is_err()
        );
        assert_eq!(s.revision(), rev);
    }
    for corner in [2, 1] {
        s.execute(
            EDIT_OUTLINE_CORNERS,
            &json!({"drawing":id,"style":"round","size_nm":1_000_000,"corners":[corner],"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let d = s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.id == id).unwrap();
    assert_eq!(d.arcs.iter().map(|a| a.edge).collect::<Vec<_>>(), [1, 3]);
}

#[test]
fn round_oblique_edges_then_chamfer_preserves_the_bend() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let id = add_drawing(&mut s, layer, &[(0, 0), (20_000_000, 0), (30_000_000, 10_000_000), (0, 10_000_000)], true, None);
    for (style, corner) in [("round", 1), ("chamfer", 0)] {
        s.execute(EDIT_OUTLINE_CORNERS, &json!({"drawing":id,"style":style,"size_nm":2_000_000,"corners":[corner],"expected_revision":s.revision()}))
            .unwrap();
        let d = &s.project().unwrap().boards().next().unwrap().drawings()[0];
        let arc = d.arcs[0];
        assert_eq!(arc.edge, if style == "round" { 1 } else { 2 });
        assert_eq!(arc.center, Point { x_nm: 19_171_573, y_nm: 2_000_000 });
        assert!((d.arc_geometry(&arc).unwrap().sweep() - std::f64::consts::FRAC_PI_4).abs() < 1e-6);
    }
}

/// A stroked technical path keeps its existing arc and ignores unrelated board geometry.
#[test]
fn curved_silkscreen_allows_chamfer_but_not_round() {
    let mut s = configured_session();
    let layer = s.project().unwrap().boards().next().unwrap().layers().into_iter().find(|l| l.purpose == LayerPurpose::Silkscreen).unwrap().id;
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer":layer, "closed":true,"stroke_nm":150_000,
            "points":[pt(0,1),pt(1,0),pt(10,0),pt(10,10),pt(0,10)],
            "arcs":[{"edge":0,"center":pt(1,1),"direction":"clockwise"}],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    let d = s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.layer == layer).unwrap();
    let outline = outline_layer(&s);
    add_drawing(&mut s, outline, &mm(&[(9, 9), (11, 9), (11, 11), (9, 11)]), true, None);
    let rev = s.revision();
    let err = s
        .execute(EDIT_OUTLINE_CORNERS, &json!({"drawing":d.id,"style":"round","size_nm":1_000_000,"corners":[3],"expected_revision":rev}))
        .unwrap_err();
    assert!(err.to_string().contains("Board Outline"));
    assert_eq!(s.revision(), rev);
    chamfer(&mut s, d.id, 1_000_000, &[3], false).unwrap();
    let edited = s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|e| e.id == d.id).unwrap();
    assert_eq!(edited.arcs, d.arcs);
    assert_eq!(edited.points[3..5], [pt(10, 9), pt(9, 10)]);
}

/// A remote round must not change the contact rules at the notch of an L-shaped outline.
#[test]
fn mixed_outline_preserves_old_contact_and_rejects_new_crossing() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let id = add_drawing(&mut s, layer, &mm(&[(0, 0), (20, 0), (20, 8), (8, 8), (8, 20), (0, 20)]), true, None);
    s.execute(EDIT_OUTLINE_CORNERS, &json!({"drawing":id,"style":"round","size_nm":1_000_000,"corners":[5],"expected_revision":s.revision()}))
        .unwrap();
    add_drawing(&mut s, layer, &mm(&[(8, 10), (13, 10), (13, 11), (8, 11)]), true, None);
    let rev = s.revision();
    for dry in [true, false] {
        let err = chamfer(&mut s, id, 6_000_000, &[3], dry).unwrap_err();
        assert!(err.to_string().contains("another outline"), "{err}");
    }
    assert_eq!(s.revision(), rev);
    // The cut ends at (8, 10), exactly where the two contours already meet.
    chamfer(&mut s, id, 2_000_000, &[3], true).unwrap();
    chamfer(&mut s, id, 1_000_000, &[3], false).unwrap();
    assert_eq!(drawing_points(&s, id)[3..5], [pt(9, 8), pt(8, 9)]);
}

/// A remote arc must not prevent a straight chamfer from repairing an existing overlap.
#[test]
fn mixed_outline_chamfer_repairs_overlap() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let id = add_drawing(&mut s, layer, &mm(&[(0, 0), (20, 0), (20, 20), (0, 20)]), true, None);
    s.execute(EDIT_OUTLINE_CORNERS, &json!({"drawing":id,"style":"round","size_nm":1_000_000,"corners":[0],"expected_revision":s.revision()}))
        .unwrap();
    add_drawing(&mut s, layer, &mm(&[(19, 1), (23, 1), (23, 3), (19, 3)]), true, None);
    let rev = s.revision();
    assert!(chamfer(&mut s, id, 3_000_000, &[2], false).is_err());
    chamfer(&mut s, id, 5_000_000, &[2], true).unwrap();
    assert_eq!(s.revision(), rev);
    chamfer(&mut s, id, 5_000_000, &[2], false).unwrap();
    assert_eq!(drawing_points(&s, id)[2..4], [pt(15, 0), pt(20, 5)]);
}

/// Return arcs of the drawing with `id`.
fn drawing_arcs(s: &Session, id: Uuid) -> Vec<DrawingArc> {
    s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.id == id).unwrap().arcs
}

/// Verify that a fillet arc satisfies the 1 nm circle contract and is tangent to both adjacent
/// straight edges at its endpoints within 2 nm.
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
    let preview_arcs: Vec<DrawingArc> = serde_json::from_value(preview["outline_corners"]["arcs"].clone()).unwrap();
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
    assert_eq!(committed["outline_corners"]["arcs"], preview["outline_corners"]["arcs"]);
    assert_eq!(drawing_points(&s, rect), expected_after);
    assert_eq!(drawing_arcs(&s, rect), expected_arcs);
    assert_fillet_arc_tangent(&expected_after, expected_arcs[0], 2_000_000);

    // Native persistence uses the existing outline-arc board format lazily (no new format bump).
    let after_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let board_json: Value = serde_json::from_slice(&after_bytes[&crate::persistence::test_board_path(&after_bytes)]).unwrap();
    assert_eq!(board_json["format"], CURVED_DRAWING_BOARD_FORMAT);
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
    let poly =
        add_drawing(&mut s, layer, &[(0, 0), (20_000_000, 0), (30_000_000, 10_000_000), (30_000_000, 25_000_000), (0, 25_000_000)], true, None);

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
    let rest =
        s.execute(EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev2, "drawing": rect, "style": "fillet", "size_nm": 1_000_000})).unwrap();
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
    assert!(err.to_string().contains("cutout"), "expected cutout conflict error: {err}");
    assert_eq!(s.revision(), rev);
}

/// Downstream DRC (closure, edge clearance / outside board), native document export and board
/// clipboard export accept a filleted outline directly; Gerber exports the fillet as a native arc.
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
    assert_eq!(parsed_fragment.counts().1, 1);
    assert!(clipboard_text.contains("\"arcs\""), "clipboard export should carry fillet arcs: {clipboard_text}");

    // Export 3: the outline Gerber plots the single clockwise fillet as a native arc.
    let outputs = s.project().unwrap().boards().next().unwrap().fabrication_outputs().unwrap();
    let profile = outputs.iter().find(|file| file.name.ends_with("-Outline.gbr")).unwrap();
    assert!(profile.contents.contains("G75*\n"));
    assert_eq!(profile.contents.lines().filter(|line| *line == "G02*").count(), 1);
    assert!(!profile.contents.contains("G03*"));
}

#[test]
fn fillet_rotated_square_names_corner_on_native_radius_mismatch() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let id = add_drawing(&mut s, layer, &mm(&[(0, 0), (-2, 1), (-1, 3), (1, 2)]), true, None);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev = s.revision();
    for dry_run in [true, false] {
        let err = fillet(&mut s, id, 1_000_000, &[0], dry_run).unwrap_err().to_string();
        assert!(err.contains("corner 0") && err.contains("more than 1 nm off its circle"), "{err}");
        assert_eq!(s.revision(), rev);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

#[test]
fn fillet_rotated_near_fit_checks_final_line_tangency() {
    let mut s = configured_session();
    let layer = outline_layer(&s);
    let id = add_drawing(&mut s, layer, &mm(&[(0, 0), (-4, 3), (-1, 7), (3, 4)]), true, None);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev = s.revision();
    for dry_run in [true, false] {
        let err = fillet(&mut s, id, 4_990_001, &[0], dry_run).unwrap_err();
        assert!(err.to_string().contains("tangent arc"), "{err}");
        assert_eq!(s.revision(), rev);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
    // A nearby radius has integer tangent points on the same short residual lines.
    fillet(&mut s, id, 4_990_000, &[0], false).unwrap();
    assert_fillet_arc_tangent(&drawing_points(&s, id), drawing_arcs(&s, id)[0], 4_990_000);
}

#[test]
fn fillet_cutout_on_imaginary_chord_is_independent_of_start_vertex() {
    let mut hole = mm(&[(15, 5), (16, 5), (16, 6), (15, 6)]);
    for _ in 0..hole.len() {
        let mut s = configured_session();
        let layer = outline_layer(&s);
        let id = add_drawing(&mut s, layer, &mm(&[(0, 0), (20, 0), (20, 20), (0, 20)]), true, None);
        let cutout = add_drawing(&mut s, layer, &hole, true, None);
        let before = drawing_points(&s, cutout);
        let preview = fillet(&mut s, id, 10_000_000, &[1], true).unwrap();
        let result = fillet(&mut s, id, 10_000_000, &[1], false).unwrap();
        assert_eq!(preview["outline_corners"]["arcs"], result["outline_corners"]["arcs"]);
        assert_eq!(drawing_points(&s, cutout), before);
        hole.rotate_left(1);
    }
}

/// Run one fillet on `drawing` at the session's current revision.
fn fillet(s: &mut Session, drawing: Uuid, radius_nm: i64, corners: &[usize], dry_run: bool) -> Result<Value, CommandError> {
    let rev = s.revision();
    s.execute(
        EDIT_OUTLINE_CORNERS,
        &json!({
            "expected_revision": rev,
            "drawing": drawing,
            "style": "fillet",
            "size_nm": radius_nm,
            "corners": corners,
            "dry_run": dry_run
        }),
    )
}
