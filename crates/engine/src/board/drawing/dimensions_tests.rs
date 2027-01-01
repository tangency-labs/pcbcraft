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

/// With an arc edge only the width and height can be set. A rounded end counts towards the width,
/// and it can't be made higher or lower without changing its radius.
#[test]
fn a_rounded_end_keeps_its_radius_and_refuses_edits_that_would_break_it() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let params = json!({"layer": outline, "points": [pt(0, 0), pt(40, 0), pt(40, 30), pt(0, 30)], "closed": true,
        "arcs": [{"edge": 1, "center": pt(40, 15), "direction": "clockwise"}], "expected_revision": s.revision()});
    s.apply(ADD_DRAWING, &params).unwrap();
    let curved = s.project().unwrap().boards().next().unwrap().drawings()[0].id;
    let (revision, original) = (s.revision(), bytes(&s));
    for (params, text) in [
        (json!({"dimension": "height", "value_nm": 50 * MM}), "no straight edge"),
        (json!({"dimension": "width", "value_nm": 15 * MM}), "more than 15 mm"),
        (json!({"dimension": "edge_length", "edge": 0, "value_nm": 50 * MM}), "arc edges"),
        (json!({"dimension": "corner", "vertex": 0, "x_nm": MM, "y_nm": MM}), "arc edges"),
    ] {
        let error = set(&mut s, curved, params).unwrap_err().to_string();
        assert!(error.contains(text), "{error}");
        assert_eq!(s.revision(), revision);
        assert_eq!(bytes(&s), original);
    }
    // 40 mm of straight edge and a radius of 15 mm: 55 mm wide.
    set(&mut s, curved, json!({"dimension": "width", "value_nm": 50 * MM})).unwrap();
    let drawing = s.project().unwrap().boards().next().unwrap().drawings()[0].clone();
    assert_eq!(drawing.points, [pt(0, 0), pt(35, 0), pt(35, 30), pt(0, 30)]);
    assert_eq!(drawing.arcs[0].center, pt(35, 15));
    assert_eq!(drawing.extent(0), Some((0, 50 * MM)));
}

/// An 80 x 50 mm board with rounded corners of 2, 5, 30 and 10 mm, clockwise from the origin, or
/// 0 for a sharp one.
fn rounded(s: &mut Session, radii: [i64; 4]) -> Uuid {
    use crate::EDIT_OUTLINE_CORNERS;
    let outline = layer(s, LayerPurpose::Outline);
    let id = add(s, outline, &[(0, 0), (80, 0), (80, 50), (0, 50)], true);
    // From the last corner back, so a rounded corner doesn't renumber the ones still to do.
    for (corner, radius) in radii.into_iter().enumerate().rev().filter(|(_, radius)| *radius > 0) {
        let params = json!({"drawing": id, "style": "round", "size_nm": radius * MM, "corners": [corner], "expected_revision": s.revision()});
        s.execute(EDIT_OUTLINE_CORNERS, &params).unwrap();
    }
    id
}

/// Every arc's radius in millimetres, checked to be tangent to the straight edges beside it.
fn tangent_radii(s: &Session, id: Uuid) -> Vec<i64> {
    let drawing = s.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.id == id).unwrap();
    let n = drawing.points.len();
    let across = |center: Point, a: Point, b: Point| (b.x_nm - a.x_nm) * (b.x_nm - center.x_nm) + (b.y_nm - a.y_nm) * (b.y_nm - center.y_nm);
    drawing
        .arcs
        .iter()
        .map(|arc| {
            let [before, start, end, after] = [arc.edge + n - 1, arc.edge, arc.edge + 1, arc.edge + 2].map(|i| drawing.points[i % n]);
            assert_eq!(across(arc.center, before, start), 0);
            assert_eq!(across(arc.center, after, end), 0);
            segment_length_nm(arc.center, start) / MM
        })
        .collect()
}

/// Width and height keep the other dimension, every radius and the anchored side, and Undo takes
/// the whole edit back. One, four equal and four different corners work, also after a reload, and
/// also where a corner is wider than half the board.
#[test]
fn a_board_with_rounded_corners_keeps_its_radii_when_resized() {
    for radii in [[0, 2, 0, 0], [2; 4], [2, 5, 30, 10]] {
        let mut s = configured_session();
        let id = rounded(&mut s, radii);
        let wanted: Vec<i64> = radii.into_iter().filter(|radius| *radius > 0).collect();
        assert_eq!(tangent_radii(&s, id), wanted);
        let original = bytes(&s);
        let result = set(&mut s, id, json!({"dimension": "width", "value_nm": 85 * MM})).unwrap();
        assert_eq!(result["outline_dimension"]["arcs"].as_array().unwrap().len(), wanted.len());
        let drawing = |s: &Session| s.project().unwrap().boards().next().unwrap().drawings()[0].clone();
        assert_eq!([drawing(&s).extent(0), drawing(&s).extent(1)], [Some((0, 85 * MM)), Some((0, 50 * MM))]);
        assert_eq!(tangent_radii(&s, id), wanted);
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(bytes(&s), original);

        // The other side stays with the end anchor, and a reloaded outline is still editable.
        s.open_snapshot(decode_documents(&bytes(&s)).unwrap());
        set(&mut s, id, json!({"dimension": "height", "value_nm": 60 * MM, "anchor": "end"})).unwrap();
        assert_eq!([drawing(&s).extent(0), drawing(&s).extent(1)], [Some((0, 80 * MM)), Some((-10 * MM, 50 * MM))]);
        assert_eq!(tangent_radii(&s, id), wanted);
    }
}

/// A size its corners don't fit in names the limit, and a resize onto a cutout is refused. Neither
/// changes the project.
#[test]
fn a_rounded_board_refuses_a_size_without_room() {
    let mut s = configured_session();
    let id = rounded(&mut s, [2, 5, 30, 10]);
    let outline = layer(&s, LayerPurpose::Outline);
    add(&mut s, outline, &[(60, 5), (70, 5), (70, 10), (60, 10)], true);
    let (revision, original) = (s.revision(), bytes(&s));
    for (params, text) in [
        // The bottom edge holds 30 + 10 mm of corners, the right one 5 + 30 mm.
        (json!({"dimension": "width", "value_nm": 40 * MM}), "more than 40 mm"),
        (json!({"dimension": "height", "value_nm": 35 * MM}), "more than 35 mm"),
        (json!({"dimension": "width", "value_nm": 65 * MM}), "another outline or cutout"),
        (json!({"dimension": "width", "value_nm": 50 * MM}), "another outline or cutout"),
    ] {
        let error = set(&mut s, id, params).unwrap_err().to_string();
        assert!(error.contains(text), "{error}");
        assert_eq!(s.revision(), revision);
        assert_eq!(bytes(&s), original);
    }
}

/// An open chain with an arc has no size to set, and a size is refused when a part of the outline that
/// stays reaches past it. A larger size that every part fits in still applies.
#[test]
fn a_curved_size_needs_a_closed_outline_and_is_reached() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let draw = |s: &mut Session, points: Vec<Point>, center: Point, closed: bool| {
        let params = json!({"layer": outline, "points": points, "closed": closed,
            "arcs": [{"edge": 1, "center": center, "direction": "clockwise"}], "expected_revision": s.revision()});
        s.apply(ADD_DRAWING, &params).unwrap();
        s.project().unwrap().boards().next().unwrap().drawings().last().unwrap().id
    };
    let open = draw(&mut s, vec![pt(0, 0), pt(40, 0), pt(40, 30), pt(0, 30)], pt(40, 15), false);
    let error = set(&mut s, open, json!({"dimension": "width", "value_nm": 50 * MM})).unwrap_err().to_string();
    assert!(error.contains("not a closed chain"), "{error}");

    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    let points = [(0, 0), (98, 0), (100, 2), (100, 20), (10, 20), (10, 40), (90, 50), (0, 60)].map(|(x, y)| pt(x, y));
    let params = json!({"layer": outline, "points": points, "closed": true,
        "arcs": [{"edge": 1, "center": pt(98, 2), "direction": "clockwise"}], "expected_revision": s.revision()});
    s.apply(ADD_DRAWING, &params).unwrap();
    let stepped = s.project().unwrap().boards().next().unwrap().drawings()[0].id;
    let original = bytes(&s);
    let error = set(&mut s, stepped, json!({"dimension": "width", "value_nm": 80 * MM})).unwrap_err().to_string();
    assert!(error.contains("reaches farther"), "{error}");
    assert_eq!(bytes(&s), original);
    set(&mut s, stepped, json!({"dimension": "width", "value_nm": 110 * MM})).unwrap();
    assert_eq!(s.project().unwrap().boards().next().unwrap().drawings()[0].extent(0), Some((0, 110 * MM)));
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

/// A technical circle may grow across the board edge, while the same circle as a cutout may not.
/// Both keep their centre and arcs, and both stay inside the board coordinate range.
#[test]
fn circle_radius_preview_checks_neighbours_on_the_outline_only() {
    let mut s = configured_session();
    let outline = layer(&s, LayerPurpose::Outline);
    add(&mut s, outline, &[(0, 0), (40, 0), (40, 30), (0, 30)], true);
    for purpose in [LayerPurpose::Outline, LayerPurpose::Silkscreen, LayerPurpose::Fabrication] {
        let target = layer(&s, purpose);
        let arcs = [0, 1].map(|edge| json!({"edge": edge, "center": pt(20, 15), "direction": "clockwise"}));
        let params = json!({"layer": target, "points": [pt(24, 15), pt(16, 15)], "closed": true, "stroke_nm": 250_000, "arcs": arcs,
            "expected_revision": s.revision()});
        s.apply(ADD_DRAWING, &params).unwrap();
        let view = s.project().unwrap().boards().next().unwrap();
        let circle = view.drawings().into_iter().find(|d| d.layer == target && !d.arcs.is_empty()).unwrap();
        let inside = view.preview_circle_radius(circle.id, 10 * MM).unwrap();
        assert_eq!((inside.points, inside.arcs), (vec![pt(30, 15), pt(10, 15)], circle.arcs.clone()));
        let across = view.preview_circle_radius(circle.id, 25 * MM);
        if purpose == LayerPurpose::Outline {
            assert!(across.unwrap_err().contains("cross or touch"));
        } else {
            assert_eq!(across.unwrap().points, [pt(45, 15), pt(-5, 15)]);
        }
        for radius in [0, 980 * MM] {
            assert!(view.preview_circle_radius(circle.id, radius).is_err(), "{purpose:?} {radius}");
        }
        s.apply("edit.undo", &json!({})).unwrap();
    }
}
