use super::*;
use crate::{
    ADD_DRAWING, INITIALIZE_BOARD_SETUP,
    persistence::{CURRENT_BOARD_FORMAT, decode_documents, encode_documents},
};

const MM: i64 = 1_000_000;

/// A configured 2-layer board session ready for outline drawing.
fn configured_session() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();
    s
}

/// The board's first layer with `purpose`.
fn layer(s: &Session, purpose: LayerPurpose) -> Uuid {
    s.project().unwrap().boards().next().unwrap().layers().into_iter().find(|l| l.purpose == purpose).unwrap().id
}

/// Add a drawing from whole-millimetre points and return its UUID.
fn add(s: &mut Session, layer: Uuid, points: &[(i64, i64)], closed: bool) -> Uuid {
    let before: BTreeSet<Uuid> = s.project().unwrap().boards().next().unwrap().drawings().into_iter().map(|d| d.id).collect();
    let points: Vec<Point> = points.iter().map(|&(x, y)| pt(x, y)).collect();
    let mut params = json!({"layer": layer, "points": points, "closed": closed, "expected_revision": s.revision()});
    if s.project().unwrap().boards().next().unwrap().layers().iter().any(|l| l.id == layer && l.purpose != LayerPurpose::Outline) {
        params["stroke_nm"] = json!(150_000);
    }
    s.apply(ADD_DRAWING, &params).unwrap();
    s.project().unwrap().boards().next().unwrap().drawings().into_iter().map(|d| d.id).find(|id| !before.contains(id)).unwrap()
}

fn points(s: &Session, id: Uuid) -> Vec<Point> {
    s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.id == id).unwrap().points
}

fn pt(x_mm: i64, y_mm: i64) -> Point {
    Point { x_nm: x_mm * MM, y_nm: y_mm * MM }
}

fn bytes(s: &Session) -> crate::persistence::Documents {
    encode_documents(s.snapshot().unwrap()).unwrap()
}

/// Run the command at the current revision with `extra` parameters.
fn set(s: &mut Session, drawing: Uuid, extra: Value) -> Result<Value, CommandError> {
    let mut params = json!({"expected_revision": s.revision(), "drawing": drawing});
    params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    s.execute(SET_OUTLINE_DIMENSION, &params)
}

/// Width with the default anchor keeps the left side and moves the right side exactly; the dry
/// run matches the commit without touching history; the result saves in the current format and
/// one undo restores the original bytes.
#[test]
fn width_preview_commit_persistence_and_undo() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let rect = add(&mut s, outline, &[(0, 0), (80, 0), (80, 50), (0, 50)], true);
    let original = bytes(&s);
    let revision = s.revision();

    let preview = set(&mut s, rect, json!({"dimension": "width", "value_nm": 85 * MM, "dry_run": true})).unwrap();
    assert_eq!(s.revision(), revision);
    assert_eq!(bytes(&s), original);
    let report = &preview["outline_dimension"];
    assert_eq!((report["dry_run"].clone(), report["changed"].clone(), report["dimension"].clone()), (json!(true), json!(true), json!("width")));
    assert_eq!(report["value_nm"], 85 * MM);
    assert_eq!(report["moved"], json!([1, 2]));
    let expected = vec![pt(0, 0), pt(85, 0), pt(85, 50), pt(0, 50)];
    assert_eq!(serde_json::from_value::<Vec<Point>>(report["after"].clone()).unwrap(), expected);

    let committed = set(&mut s, rect, json!({"dimension": "width", "value_nm": 85 * MM})).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(committed["outline_dimension"]["after"], preview["outline_dimension"]["after"]);
    assert_eq!(points(&s, rect), expected);

    let saved = bytes(&s);
    let board: Value = serde_json::from_slice(&saved[&crate::persistence::test_board_path(&saved)]).unwrap();
    assert_eq!(board["format"], CURRENT_BOARD_FORMAT);
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(bytes(&s), original);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(bytes(&s), saved);
}

/// The end anchor keeps the larger-coordinate side; height stretches along Y the same way.
#[test]
fn end_anchor_and_height_move_the_other_side() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let rect = add(&mut s, outline, &[(10, 10), (90, 10), (90, 60), (10, 60)], true);
    set(&mut s, rect, json!({"dimension": "width", "value_nm": 70 * MM, "anchor": "end"})).unwrap();
    assert_eq!(points(&s, rect), vec![pt(20, 10), pt(90, 10), pt(90, 60), pt(20, 60)]);
    set(&mut s, rect, json!({"dimension": "height", "value_nm": 40 * MM})).unwrap();
    assert_eq!(points(&s, rect), vec![pt(20, 10), pt(90, 10), pt(90, 50), pt(20, 50)]);
}

/// Stretching a chamfered board moves both chamfer vertices near the free side together, so the
/// chamfers keep their size; the near-side chamfers do not move at all.
#[test]
fn stretch_keeps_corner_features_near_the_moving_side() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let board = add(&mut s, outline, &[(0, 3), (3, 0), (77, 0), (80, 3), (80, 47), (77, 50), (3, 50), (0, 47)], true);
    let result = set(&mut s, board, json!({"dimension": "width", "value_nm": 85 * MM})).unwrap();
    assert_eq!(result["outline_dimension"]["moved"], json!([2, 3, 4, 5]));
    assert_eq!(points(&s, board), vec![pt(0, 3), pt(3, 0), pt(82, 0), pt(85, 3), pt(85, 47), pt(82, 50), pt(3, 50), pt(0, 47)]);
}

/// An axis-aligned edge length is exact and moves only the free vertex; the end anchor moves the
/// first vertex instead. A diagonal edge reports its rounded achieved length.
#[test]
fn edge_length_moves_only_the_free_vertex() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let shape = add(&mut s, outline, &[(0, 0), (40, 0), (40, 30), (0, 30)], true);
    let result = set(&mut s, shape, json!({"dimension": "edge_length", "edge": 1, "value_nm": 20 * MM})).unwrap();
    assert_eq!(result["outline_dimension"]["value_nm"], 20 * MM);
    assert_eq!(result["outline_dimension"]["moved"], json!([2]));
    assert_eq!(points(&s, shape), vec![pt(0, 0), pt(40, 0), pt(40, 20), pt(0, 30)]);

    set(&mut s, shape, json!({"dimension": "edge_length", "edge": 0, "value_nm": 30 * MM, "anchor": "end"})).unwrap();
    assert_eq!(points(&s, shape)[0], pt(10, 0));

    // Edge 2 runs from (40, 20) to (0, 30): a diagonal whose free vertex rounds to whole nanometres.
    let result = set(&mut s, shape, json!({"dimension": "edge_length", "edge": 2, "value_nm": 33_333_333})).unwrap();
    let after = points(&s, shape);
    assert_eq!(result["outline_dimension"]["value_nm"], segment_length_nm(after[2], after[3]));
    assert!((segment_length_nm(after[2], after[3]) - 33_333_333).abs() <= 1);
}

/// A corner moves to the exact entered position; an unchanged value is a no-op that keeps the
/// revision and history.
#[test]
fn corner_position_and_no_op() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let rect = add(&mut s, outline, &[(0, 0), (40, 0), (40, 30), (0, 30)], true);
    set(&mut s, rect, json!({"dimension": "corner", "vertex": 2, "x_nm": 45 * MM, "y_nm": 35 * MM})).unwrap();
    assert_eq!(points(&s, rect)[2], pt(45, 35));
    let revision = s.revision();
    let original = bytes(&s);
    let result = set(&mut s, rect, json!({"dimension": "width", "value_nm": 45 * MM})).unwrap();
    assert_eq!(result["outline_dimension"]["changed"], false);
    assert_eq!(s.revision(), revision);
    assert_eq!(bytes(&s), original);
}

/// Edits that would cross the outline over itself, collapse an edge or fold a stretch are refused
/// exactly, leaving revision and bytes unchanged.
#[test]
fn self_intersection_collapse_and_fold_are_refused() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let rect = add(&mut s, outline, &[(0, 0), (40, 0), (40, 30), (0, 30)], true);
    let chamfered = add(&mut s, outline, &[(100, 3), (103, 0), (137, 0), (140, 3), (140, 27), (137, 30), (103, 30), (100, 27)], true);
    let revision = s.revision();
    let original = bytes(&s);
    let refusals = [
        (rect, json!({"dimension": "corner", "vertex": 2, "x_nm": -10 * MM, "y_nm": 15 * MM}), "cross itself"),
        (rect, json!({"dimension": "corner", "vertex": 2, "x_nm": 40 * MM, "y_nm": 0}), "collapse"),
        (chamfered, json!({"dimension": "width", "value_nm": 2 * MM}), "fold"),
    ];
    for (drawing, params, text) in refusals {
        let error = set(&mut s, drawing, params.clone()).unwrap_err().to_string();
        assert!(error.contains(text), "{params}: {error}");
        assert_eq!(s.revision(), revision);
        assert_eq!(bytes(&s), original);
    }
}

/// An outline with an arc edge is refused whole, since moving vertices would break the arc.
#[test]
fn outlines_with_arc_edges_are_refused() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let params = json!({"layer": outline, "points": [pt(0, 0), pt(40, 0), pt(40, 30), pt(0, 30)], "closed": true,
        "arcs": [{"edge": 1, "center": pt(40, 15), "direction": "clockwise"}], "expected_revision": s.revision()});
    s.apply(ADD_DRAWING, &params).unwrap();
    let curved = s.project().unwrap().boards().next().unwrap().drawings()[0].id;
    let (revision, original) = (s.revision(), bytes(&s));
    for params in [json!({"dimension": "width", "value_nm": 50 * MM}), json!({"dimension": "edge_length", "edge": 0, "value_nm": 50 * MM})] {
        let error = set(&mut s, curved, params).unwrap_err().to_string();
        assert!(error.contains("arc edges"), "{error}");
        assert_eq!(s.revision(), revision);
        assert_eq!(bytes(&s), original);
    }
}

/// Shrinking an outer outline is refused when its new edge would cross a cut-out, and also when
/// the cut-out would end up outside the board without any crossing. Clear resizes still apply.
#[test]
fn resizing_around_a_cutout_keeps_it_inside_or_refuses() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let board = add(&mut s, outline, &[(0, 0), (80, 0), (80, 50), (0, 50)], true);
    let cutout = add(&mut s, outline, &[(60, 20), (70, 20), (70, 30), (60, 30)], true);
    let revision = s.revision();
    let original = bytes(&s);
    for size in [65, 55] {
        let error = set(&mut s, board, json!({"dimension": "width", "value_nm": size * MM})).unwrap_err().to_string();
        assert!(error.contains("cut-out") || error.contains("outline"), "{size} mm: {error}");
        assert_eq!(s.revision(), revision);
        assert_eq!(bytes(&s), original);
    }
    set(&mut s, board, json!({"dimension": "width", "value_nm": 75 * MM})).unwrap();
    assert_eq!(points(&s, cutout), vec![pt(60, 20), pt(70, 20), pt(70, 30), pt(60, 30)]);
    assert_eq!(points(&s, board)[1], pt(75, 0));
}

/// Add a closed full circle of two clockwise arcs on the outline layer.
fn add_circle(s: &mut Session, layer: Uuid, center: (i64, i64), radius: i64) {
    let (x, y) = center;
    let params = json!({"layer": layer, "points": [pt(x - radius, y), pt(x + radius, y)], "closed": true,
        "arcs": [{"edge": 0, "center": pt(x, y), "direction": "clockwise"}, {"edge": 1, "center": pt(x, y), "direction": "clockwise"}],
        "expected_revision": s.revision()});
    s.apply(ADD_DRAWING, &params).unwrap();
}

/// A round neighbour is compared by its arcs: an edge that clears its vertices but crosses its
/// curve is refused, and so is an edit that leaves a round cut-out outside the board. Edits that
/// stay clear of the curve still apply.
#[test]
fn round_neighbours_are_checked_by_their_arcs() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let bar = add(&mut s, outline, &[(0, 6), (30, 6), (30, 10), (0, 10)], true);
    add_circle(&mut s, outline, (15, 0), 5);
    let original = bytes(&s);
    let error = set(&mut s, bar, json!({"dimension": "height", "value_nm": 7 * MM, "anchor": "end"})).unwrap_err().to_string();
    assert!(error.contains("touch or cross"), "{error}");
    assert_eq!(bytes(&s), original);
    set(&mut s, bar, json!({"dimension": "height", "value_nm": 9 * MM / 2, "anchor": "end"})).unwrap();

    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let board = add(&mut s, outline, &[(0, 0), (80, 0), (80, 50), (0, 50)], true);
    add_circle(&mut s, outline, (60, 25), 5);
    let original = bytes(&s);
    for size in [62, 50] {
        let error = set(&mut s, board, json!({"dimension": "width", "value_nm": size * MM})).unwrap_err().to_string();
        assert!(error.contains("cut-out"), "{size} mm: {error}");
        assert_eq!(bytes(&s), original);
    }
    set(&mut s, board, json!({"dimension": "width", "value_nm": 70 * MM})).unwrap();
}

/// A straight cut-out inside a board with rounded corners can be resized up to the curve.
#[test]
fn a_cutout_near_a_rounded_board_corner_stops_at_the_curve() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let params = json!({"layer": outline, "points": [pt(0, 0), pt(30, 0), pt(40, 10), pt(40, 40), pt(0, 40)], "closed": true,
        "arcs": [{"edge": 1, "center": pt(30, 10), "direction": "clockwise"}], "expected_revision": s.revision()});
    s.apply(ADD_DRAWING, &params).unwrap();
    let cutout = add(&mut s, outline, &[(20, 4), (30, 4), (30, 20), (20, 20)], true);
    // (36, 4) lies between the corner's chord and its curve; (39, 4) lies outside the curve.
    assert!(set(&mut s, cutout, json!({"dimension": "width", "value_nm": 19 * MM})).is_err());
    set(&mut s, cutout, json!({"dimension": "width", "value_nm": 16 * MM})).unwrap();
}

/// Parameters are checked per dimension, and unsupported drawings, unknown indices and stale
/// revisions are refused without a change.
#[test]
fn parameters_drawings_and_revisions_are_checked() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let rect = add(&mut s, outline, &[(0, 0), (40, 0), (40, 30), (0, 30)], true);
    let open = add(&mut s, outline, &[(100, 0), (140, 0)], false);
    let revision = s.revision();
    for (drawing, params) in [
        (rect, json!({"dimension": "corner", "vertex": 0, "x_nm": 0, "y_nm": 0, "value_nm": MM})),
        (rect, json!({"dimension": "width"})),
        (rect, json!({"dimension": "edge_length", "value_nm": MM})),
        (rect, json!({"dimension": "edge_length", "edge": 4, "value_nm": MM})),
        (rect, json!({"dimension": "corner", "vertex": 9, "x_nm": 0, "y_nm": 0})),
        (rect, json!({"dimension": "width", "value_nm": 0})),
        (rect, json!({"dimension": "diameter", "value_nm": MM})),
        (open, json!({"dimension": "width", "value_nm": 50 * MM})),
    ] {
        assert!(set(&mut s, drawing, params.clone()).is_err(), "{params}");
        assert_eq!(s.revision(), revision);
    }
    let stale = s.execute(SET_OUTLINE_DIMENSION, &json!({"expected_revision": revision + 9, "drawing": rect, "dimension": "width", "value_nm": MM}));
    assert!(stale.is_err());
    assert_eq!(s.revision(), revision);
}

/// Closed technical drawings off the Board Outline layer can be dimensioned too.
#[test]
fn closed_drawing_on_a_technical_layer() {
    let mut s = configured_session();
    let silk = layer(&s, LayerPurpose::Silkscreen);
    let rect = add(&mut s, silk, &[(0, 0), (10, 0), (10, 5), (0, 5)], true);
    set(&mut s, rect, json!({"dimension": "height", "value_nm": 8 * MM})).unwrap();
    assert_eq!(points(&s, rect), vec![pt(0, 0), pt(10, 0), pt(10, 8), pt(0, 8)]);
}

/// Fetch one drawing from the first board in `s`.
fn drawing_of(s: &Session, id: Uuid) -> Drawing {
    s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.id == id).unwrap()
}

/// Round selected corners (or all eligible corners when `corners` is `None`) with `radius_mm`.
fn round_corners(s: &mut Session, id: Uuid, radius_mm: i64, corners: Option<&[usize]>) {
    let mut params = json!({
        "expected_revision": s.revision(),
        "drawing": id,
        "style": "round",
        "size_nm": radius_mm * MM
    });
    if let Some(corners) = corners {
        params["corners"] = json!(corners);
    }
    s.execute(super::super::EDIT_OUTLINE_CORNERS, &params).unwrap();
}

/// Assert that every arc in `d` has exact 90° sweep, matches `expected_radii_mm` in arc order,
/// and stays tangent to both adjacent straight edges.
fn assert_rounded_rect_tangent(d: &Drawing, want_width_mm: i64, want_height_mm: i64, expected_radii_mm: &[i64]) {
    assert!(rounded_rect(d).is_some(), "outline should remain a recognized rounded rectangle: {d:?}");
    let (x0, x1) = extent(&d.points, 0).unwrap();
    let (y0, y1) = extent(&d.points, 1).unwrap();
    assert_eq!((x1 - x0, y1 - y0), (want_width_mm * MM, want_height_mm * MM));
    assert_eq!(d.arcs.len(), expected_radii_mm.len());
    let n = d.points.len();
    for (arc, &want_r_mm) in d.arcs.iter().zip(expected_radii_mm) {
        let geom = d.arc_geometry(arc).unwrap();
        assert!((geom.sweep() - std::f64::consts::FRAC_PI_2).abs() < 1e-6, "arc sweep should stay 90°: {}", geom.sweep());
        assert!((geom.radius() - (want_r_mm * MM) as f64).abs() <= 1.0, "arc radius drifted: {} vs {}", geom.radius(), want_r_mm * MM);
        for (join, other) in [(arc.edge, (arc.edge + n - 1) % n), ((arc.edge + 1) % n, (arc.edge + 2) % n)] {
            let p = d.points[join];
            let (dx, dy) = (d.points[other].x_nm - p.x_nm, d.points[other].y_nm - p.y_nm);
            let (rx, ry) = (p.x_nm - arc.center.x_nm, p.y_nm - arc.center.y_nm);
            let dot = i128::from(dx) * i128::from(rx) + i128::from(dy) * i128::from(ry);
            assert_eq!(dot, 0, "arc {} lost tangency at vertex {join}", arc.edge);
        }
    }
}

/// Rounding one corner or all four corners keeps width/height resizing working with exact tangent
/// arcs, one-step undo, and save/reopen round-trip editability (#1719).
#[test]
fn rounded_rectangle_one_and_four_corners_resize_undo_and_reopen() {
    for (corners, radii) in [(Some(&[1usize][..]), &[2i64][..]), (None, &[2, 2, 2, 2][..])] {
        let mut s = configured_session();
        let outline = layer(&s, LayerPurpose::Outline);
        let rect = add(&mut s, outline, &[(0, 0), (80, 0), (80, 50), (0, 50)], true);
        round_corners(&mut s, rect, 2, corners);
        let before_resize = bytes(&s);
        let rev = s.revision();

        // Dry run previews updated points and arcs without mutating revision or bytes.
        let preview = set(&mut s, rect, json!({"dimension": "width", "value_nm": 85 * MM, "dry_run": true})).unwrap();
        assert_eq!(s.revision(), rev);
        assert_eq!(bytes(&s), before_resize);
        assert_eq!(preview["outline_dimension"]["value_nm"], 85 * MM);
        assert!(preview["outline_dimension"]["arcs"].as_array().is_some_and(|a| a.len() == radii.len()));

        // Commit width 80 -> 85 mm: left edge stays at x=0, height stays 50 mm, 2 mm radii intact.
        set(&mut s, rect, json!({"dimension": "width", "value_nm": 85 * MM})).unwrap();
        assert_eq!(s.revision(), rev + 1);
        let after_w = drawing_of(&s, rect);
        assert_eq!(extent(&after_w.points, 0), Some((0, 85 * MM)));
        assert_rounded_rect_tangent(&after_w, 85, 50, radii);

        // Anchor::End shrinks from the left, leaving the right edge fixed at x=85 mm.
        set(&mut s, rect, json!({"dimension": "width", "value_nm": 75 * MM, "anchor": "end"})).unwrap();
        let after_left = drawing_of(&s, rect);
        assert_eq!(extent(&after_left.points, 0), Some((10 * MM, 85 * MM)));
        assert_rounded_rect_tangent(&after_left, 75, 50, radii);

        // Height resize leaves X bounds unchanged and keeps arcs tangent.
        set(&mut s, rect, json!({"dimension": "height", "value_nm": 60 * MM})).unwrap();
        let after_h = drawing_of(&s, rect);
        assert_eq!(extent(&after_h.points, 0), Some((10 * MM, 85 * MM)));
        assert_eq!(extent(&after_h.points, 1), Some((0, 60 * MM)));
        assert_rounded_rect_tangent(&after_h, 75, 60, radii);

        // Save, decode into a fresh session, and confirm the reopened outline remains editable.
        let saved = bytes(&s);
        let mut reopened = Session::default();
        reopened.open_snapshot(decode_documents(&saved).unwrap());
        set(&mut reopened, rect, json!({"dimension": "width", "value_nm": 90 * MM})).unwrap();
        assert_rounded_rect_tangent(&drawing_of(&reopened, rect), 90, 60, radii);

        // Three edits undo cleanly back to the exact pre-resize rounded bytes.
        for _ in 0..3 {
            s.apply("edit.undo", &json!({})).unwrap();
        }
        assert_eq!(bytes(&s), before_resize);
    }
}

/// Unequal radii on all four corners (including CCW winding) stay exact and tangent after resize,
/// and sizes that cannot fit the corner radii are refused cleanly without mutating the board.
#[test]
fn rounded_rectangle_unequal_radii_and_impossible_sizes() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    // Start CCW from bottom-left to exercise non-default winding and vertex order.
    let rect = add(&mut s, outline, &[(0, 50), (80, 50), (80, 0), (0, 0)], true);
    // Round each corner individually with distinct radii: BL=3, BR=4, TR=6, TL=2.
    round_corners(&mut s, rect, 3, Some(&[0]));
    round_corners(&mut s, rect, 4, Some(&[2]));
    round_corners(&mut s, rect, 6, Some(&[4]));
    round_corners(&mut s, rect, 2, Some(&[6]));
    let expected_radii = [3, 4, 6, 2];
    assert_rounded_rect_tangent(&drawing_of(&s, rect), 80, 50, &expected_radii);

    // Resize width to 85 mm and height to 40 mm: every distinct radius stays intact.
    set(&mut s, rect, json!({"dimension": "width", "value_nm": 85 * MM})).unwrap();
    set(&mut s, rect, json!({"dimension": "height", "value_nm": 40 * MM})).unwrap();
    assert_rounded_rect_tangent(&drawing_of(&s, rect), 85, 40, &expected_radii);

    let before = bytes(&s);
    let rev = s.revision();
    // Top corners need > 2 + 6 = 8 mm width; right corners need > 6 + 4 = 10 mm height.
    for params in [
        json!({"dimension": "width", "value_nm": 8 * MM}),
        json!({"dimension": "width", "value_nm": 5 * MM}),
        json!({"dimension": "height", "value_nm": 10 * MM}),
        json!({"dimension": "height", "value_nm": 7 * MM}),
    ] {
        let err = set(&mut s, rect, params.clone()).unwrap_err().to_string();
        assert!(err.contains("corner radii"), "expected corner radii explanation for {params}, got: {err}");
        assert_eq!(s.revision(), rev);
        assert_eq!(bytes(&s), before);
    }

    // Edge length and vertex corner edits remain refused on curved outlines.
    let err = set(&mut s, rect, json!({"dimension": "edge_length", "edge": 1, "value_nm": 50 * MM})).unwrap_err().to_string();
    assert!(err.contains("arc edges"), "{err}");
    assert_eq!(s.revision(), rev);
}

/// Resizing a rounded board outline leaves separate cutouts in place and refuses shrinking across
/// a cutout.
#[test]
fn rounded_rectangle_resize_keeps_cutouts_and_blocks_conflicts() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let board = add(&mut s, outline, &[(0, 0), (80, 0), (80, 50), (0, 50)], true);
    round_corners(&mut s, board, 2, None);
    let cutout = add(&mut s, outline, &[(60, 20), (70, 20), (70, 30), (60, 30)], true);
    let cutout_before = points(&s, cutout);

    // Growing the board leaves the cutout untouched.
    set(&mut s, board, json!({"dimension": "width", "value_nm": 85 * MM})).unwrap();
    assert_eq!(points(&s, cutout), cutout_before);
    assert_rounded_rect_tangent(&drawing_of(&s, board), 85, 50, &[2, 2, 2, 2]);

    // Shrinking into or past the cutout is refused without changing board or cutout.
    let rev = s.revision();
    let snapshot = bytes(&s);
    assert!(set(&mut s, board, json!({"dimension": "width", "value_nm": 65 * MM})).is_err());
    assert!(set(&mut s, board, json!({"dimension": "width", "value_nm": 50 * MM})).is_err());
    assert_eq!(s.revision(), rev);
    assert_eq!(bytes(&s), snapshot);
}

/// An existing endpoint touch on another outline or open Board Outline segment does not exempt
/// new crossings when resizing a rounded rectangle, while edits that drop the old touch or keep
/// only the existing touch point remain allowed.
#[test]
fn rounded_rectangle_rejects_new_crossings_on_touching_neighbors() {
    // Closed triangle touching the right side at (80, 25): widening crosses both slanted edges,
    // while shrinking drops the contact.
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let board = add(&mut s, outline, &[(0, 0), (80, 0), (80, 50), (0, 50)], true);
    round_corners(&mut s, board, 2, None);
    let _triangle = add(&mut s, outline, &[(80, 25), (90, 20), (90, 30)], true);
    let rev = s.revision();
    let before = bytes(&s);
    assert!(set(&mut s, board, json!({"dimension": "width", "value_nm": 85 * MM})).is_err());
    assert_eq!(s.revision(), rev);
    assert_eq!(bytes(&s), before);
    set(&mut s, board, json!({"dimension": "width", "value_nm": 75 * MM})).unwrap();
    assert_rounded_rect_tangent(&drawing_of(&s, board), 75, 50, &[2, 2, 2, 2]);

    // Open Board Outline segment touching the right side at (80, 5): widening crosses it and must
    // be refused, while shrinking away from it succeeds.
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let board = add(&mut s, outline, &[(0, 0), (80, 0), (80, 50), (0, 50)], true);
    round_corners(&mut s, board, 2, None);
    let _open = add(&mut s, outline, &[(80, 5), (90, 5)], false);
    let rev = s.revision();
    let before = bytes(&s);
    assert!(set(&mut s, board, json!({"dimension": "width", "value_nm": 85 * MM})).is_err());
    assert_eq!(s.revision(), rev);
    assert_eq!(bytes(&s), before);
    set(&mut s, board, json!({"dimension": "width", "value_nm": 75 * MM})).unwrap();
    assert_rounded_rect_tangent(&drawing_of(&s, board), 75, 50, &[2, 2, 2, 2]);

    // Touching piece on the top edge at (40, 0) stays at the same contact point when widening the
    // right side from 80 to 85 mm, so the edit succeeds.
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let board = add(&mut s, outline, &[(0, 0), (80, 0), (80, 50), (0, 50)], true);
    round_corners(&mut s, board, 2, None);
    let _top_touch = add(&mut s, outline, &[(40, 0), (40, -10)], false);
    set(&mut s, board, json!({"dimension": "width", "value_nm": 85 * MM})).unwrap();
    assert_rounded_rect_tangent(&drawing_of(&s, board), 85, 50, &[2, 2, 2, 2]);
}

/// A tolerated fillet endpoint can overhang the nominal setback on either resize axis.
#[test]
fn rounded_rectangle_rejects_extent_past_fixed_fillet() {
    for (dimension, direction) in [("width", "clockwise"), ("height", "counterclockwise")] {
        let mut s = configured_session();
        let outline = layer(&s, LayerPurpose::Outline);
        let points = [(0, 250), (252, 1), (500, 2), (500, 500), (0, 500)].map(|(x, y)| {
            let (x_nm, y_nm) = if dimension == "width" { (x, y) } else { (y, x) };
            Point { x_nm, y_nm }
        });
        s.apply(
            ADD_DRAWING,
            &json!({
                "layer": outline, "points": points, "closed": true, "expected_revision": s.revision(),
                "arcs": [{"edge": 0, "center": {"x_nm": 250, "y_nm": 250}, "direction": direction}]
            }),
        )
        .unwrap();
        let rect = s.project().unwrap().boards().next().unwrap().drawings()[0].id;
        assert!(rounded_rect(&drawing_of(&s, rect)).is_some());
        let before = bytes(&s);
        let rev = s.revision();
        let err = set(&mut s, rect, json!({"dimension": dimension, "value_nm": 251})).unwrap_err();
        assert!(err.to_string().contains("251 nm"), "{err}");
        assert_eq!(s.revision(), rev);
        assert_eq!(bytes(&s), before);
    }
}

/// Only the start of this 5 nm arc touches the top edge. The end is 1 nm clear.
#[test]
fn rounded_rectangle_preserves_tangent_with_nearby_arc_end() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let board = add(&mut s, outline, &[(0, 0), (80, 0), (80, 50), (0, 50)], true);
    round_corners(&mut s, board, 2, None);
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": outline, "closed": false, "expected_revision": s.revision(),
            "points": [pt(40, 0), {"x_nm": 40 * MM + 3, "y_nm": -1}],
            "arcs": [{"edge": 0, "center": {"x_nm": 40 * MM, "y_nm": -5}, "direction": "counterclockwise"}]
        }),
    )
    .unwrap();
    set(&mut s, board, json!({"dimension": "width", "value_nm": 85 * MM})).unwrap();
    assert_rounded_rect_tangent(&drawing_of(&s, board), 85, 50, &[2, 2, 2, 2]);
}

/// The segment crosses the closing radius halfway between the circle and authored end.
#[test]
fn line_arc_contacts_locates_a_fractional_radial_crossing() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let arc = ArcEdge { center: p(0, 0), start: p(0, -5), end: p(6, 0), direction: crate::board::arc::Direction::Clockwise };
    assert_eq!(line_arc_contacts(p(5, -1), p(6, 1), arc), vec![(5.5, 0.)]);
}

/// The first vertex touches the side. The other vertices distinguish separation from enclosure.
#[test]
fn rounded_rectangle_cannot_swallow_or_eject_a_touching_contour() {
    for (x, refused, allowed) in [(90, 95, 75), (70, 65, 85)] {
        let mut s = configured_session();
        let outline = layer(&s, LayerPurpose::Outline);
        let board = add(&mut s, outline, &[(0, 0), (80, 0), (80, 50), (0, 50)], true);
        round_corners(&mut s, board, 2, None);
        add(&mut s, outline, &[(80, 25), (x, 20), (x, 30)], true);
        let before = bytes(&s);
        let rev = s.revision();
        assert!(set(&mut s, board, json!({"dimension": "width", "value_nm": refused * MM})).is_err());
        assert_eq!(s.revision(), rev);
        assert_eq!(bytes(&s), before);
        set(&mut s, board, json!({"dimension": "width", "value_nm": allowed * MM})).unwrap();
        assert_rounded_rect_tangent(&drawing_of(&s, board), allowed, 50, &[2, 2, 2, 2]);
    }
}

/// Both vertices of this exterior half-disc touch the side, but its arc lies outside.
#[test]
fn rounded_rectangle_cannot_enclose_a_semicircle_sharing_its_side() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let board = add(&mut s, outline, &[(0, 0), (80, 0), (80, 50), (0, 50)], true);
    round_corners(&mut s, board, 2, None);
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": outline, "closed": true, "expected_revision": s.revision(),
            "points": [pt(80, 20), pt(80, 30)],
            "arcs": [{"edge": 0, "center": pt(80, 25), "direction": "clockwise"}]
        }),
    )
    .unwrap();
    let rev = s.revision();
    assert!(set(&mut s, board, json!({"dimension": "width", "value_nm": 90 * MM})).is_err());
    assert_eq!(s.revision(), rev);
    set(&mut s, board, json!({"dimension": "width", "value_nm": 75 * MM})).unwrap();
}

/// An exact rounded rectangle resized to a tiny valid width (3 nm with a 2 nm top-left fillet)
/// stays recognized and editable on subsequent dimension commands.
#[test]
fn rounded_rectangle_stays_editable_at_small_exact_nanometre_sizes() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let pts = vec![
        Point { x_nm: 0, y_nm: 2 },
        Point { x_nm: 2, y_nm: 0 },
        Point { x_nm: 10, y_nm: 0 },
        Point { x_nm: 10, y_nm: 10 },
        Point { x_nm: 0, y_nm: 10 },
    ];
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": outline,
            "points": pts,
            "arcs": [{
                "edge": 0,
                "center": {"x_nm": 2, "y_nm": 2},
                "direction": "clockwise"
            }],
            "closed": true,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let rect = s.project().unwrap().boards().next().unwrap().drawings()[0].id;
    assert!(rounded_rect(&drawing_of(&s, rect)).is_some());

    // Shrink width to 3 nm (valid: > 2 nm top-left fillet); must remain recognized and editable.
    set(&mut s, rect, json!({"dimension": "width", "value_nm": 3})).unwrap();
    let small = drawing_of(&s, rect);
    assert_eq!(extent(&small.points, 0), Some((0, 3)));
    assert!(rounded_rect(&small).is_some(), "3 nm rounded rect must stay recognized");

    set(&mut s, rect, json!({"dimension": "width", "value_nm": 5})).unwrap();
    let resized = drawing_of(&s, rect);
    assert_eq!(extent(&resized.points, 0), Some((0, 5)));
    assert_eq!(extent(&resized.points, 1), Some((0, 10)));
    assert_eq!(resized.arcs[0].center, Point { x_nm: 2, y_nm: 2 });
}
