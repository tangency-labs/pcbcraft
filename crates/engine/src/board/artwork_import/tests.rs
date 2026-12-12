use super::*;
use crate::{INITIALIZE_BOARD_SETUP, persistence::encode_documents};

/// A configured two-layer board.
fn session() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();
    s
}

fn layer(s: &Session, purpose: LayerPurpose) -> Uuid {
    s.project().unwrap().boards().next().unwrap().layers().into_iter().find(|l| l.purpose == purpose).unwrap().id
}

fn drawings_on(s: &Session, layer: Uuid) -> Vec<Drawing> {
    s.project().unwrap().boards().next().unwrap().drawings().into_iter().filter(|d| d.layer == layer).collect()
}

fn import(s: &mut Session, params: Value) -> Result<Value, CommandError> {
    let mut params = params;
    params["expected_revision"] = json!(s.revision());
    s.execute(IMPORT_ARTWORK, &params)
}

fn message(error: CommandError) -> String {
    match error {
        CommandError::InvalidParams(message) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn pt(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn read_svg(text: &str, tolerance_mm: f64) -> Parsed {
    let layers = BTreeSet::new();
    svg::read(text, &ReadOptions { units: None, tolerance_mm, layers: &layers, max_points: MAX_READ_POINTS }).unwrap()
}

fn read_dxf(text: &str, tolerance_mm: f64) -> Parsed {
    let layers = BTreeSet::new();
    dxf::read(text, &ReadOptions { units: None, tolerance_mm, layers: &layers, max_points: MAX_READ_POINTS }).unwrap()
}

/// DXF text from group pairs.
fn dxf_text(entities: &[&[(i32, &str)]], units: Option<&str>) -> String {
    let mut lines = Vec::new();
    if let Some(units) = units {
        lines.extend(["0", "SECTION", "2", "HEADER", "9", "$INSUNITS", "70", units, "0", "ENDSEC"].map(str::to_owned));
    }
    lines.extend(["0", "SECTION", "2", "ENTITIES"].map(str::to_owned));
    for entity in entities {
        for (code, value) in *entity {
            lines.push(code.to_string());
            lines.push((*value).to_owned());
        }
    }
    lines.extend(["0", "ENDSEC", "0", "EOF"].map(str::to_owned));
    lines.join("\r\n")
}

const RECT_SVG: &str = r#"<?xml version="1.0"?>
<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd">
<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="20mm" viewBox="0 0 40 20">
  <rect x="0" y="0" width="40" height="20"/>
</svg>"#;

/// A dry run previews exact placed geometry without touching the project; the applied import
/// adds one closed Board Outline drawing in one undo step, and undo restores the bytes.
#[test]
fn svg_outline_previews_applies_in_one_step_and_undoes() {
    let mut s = session();
    let outline = layer(&s, LayerPurpose::Outline);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let params = json!({"format":"svg","text":RECT_SVG,"layer":outline,"origin":{"x_nm":5_000_000,"y_nm":5_000_000},"replace_outline":true});
    let mut preview_params = params.clone();
    preview_params["dry_run"] = json!(true);
    let preview = import(&mut s, preview_params).unwrap();
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    let report = &preview["artwork_import"];
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["units"], "mm");
    assert!(report.get("drawing_ids").is_none());
    let expected = json!([{"x_nm":5_000_000,"y_nm":5_000_000},{"x_nm":45_000_000,"y_nm":5_000_000},{"x_nm":45_000_000,"y_nm":25_000_000},{"x_nm":5_000_000,"y_nm":25_000_000}]);
    assert_eq!(report["drawings"], json!([{"points":expected,"closed":true,"filled":false}]));

    let applied = import(&mut s, params).unwrap();
    assert!(s.revision() > revision);
    let ids = applied["artwork_import"]["drawing_ids"].as_array().unwrap().clone();
    assert_eq!(ids.len(), 1);
    let drawings = drawings_on(&s, outline);
    assert_eq!(drawings.len(), 1);
    assert_eq!(json!(drawings[0].id), ids[0]);
    assert!(drawings[0].closed && drawings[0].stroke_nm.is_none());
    assert_eq!(json!(drawings[0].points), expected);

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Path data covers absolute and relative commands, implicit line-tos, smooth curves, arcs and
/// closes; curves stay within the tolerance and end exactly on their endpoints.
#[test]
fn svg_path_commands_trace_within_tolerance() {
    let text = r#"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
        <path d="M10,10 l10 0 10,0 V20 h-5 C25 30 15 30 15 20 S5 10 10 10z m50 0 a10 10 0 1 0 20 0 a10 10 0 1 0 -20 0 Z"/>
    </svg>"#;
    let parsed = read_svg(text, 0.01);
    assert!(parsed.unsupported.is_empty());
    let contours = &parsed.shapes[0].contours;
    assert_eq!(contours.len(), 2);
    let first = &contours[0];
    assert!(first.closed);
    assert_eq!(first.points[..4], [[10., 10.], [20., 10.], [30., 10.], [30., 20.]]);
    assert!(first.points.contains(&[15., 20.]));
    // The circle made of two arcs: every point lies on radius 10 around (70, 10).
    let circle = &contours[1];
    assert!(circle.closed);
    assert!(circle.points.len() > 16);
    for p in &circle.points {
        assert!(((p[0] - 70.).hypot(p[1] - 10.) - 10.).abs() < 1e-9, "{p:?}");
    }
    // Chords stay within the tolerance: the sagitta of the largest step is at most 0.01 mm.
    let step = circle.points.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).fold(0., f64::max);
    assert!(10. - (100. - step * step / 4.).sqrt() <= 0.01 + 1e-9);
}

/// Nested transforms compose left to right; pixels apply without an absolute size.
#[test]
fn svg_transforms_and_pixel_units() {
    let text = r#"<svg xmlns="http://www.w3.org/2000/svg">
        <g transform="translate(96 0)"><line x1="0" y1="0" x2="0" y2="96" transform="rotate(90) scale(2)"/></g>
    </svg>"#;
    let parsed = read_svg(text, 0.01);
    assert_eq!(parsed.units, "px");
    let points = &parsed.shapes[0].contours[0].points;
    // rotate(90) maps (0, 192) to (-192, 0); the group then moves it by 96 px = 25.4 mm.
    assert!((points[0][0] - 25.4).abs() < 1e-9 && points[0][1].abs() < 1e-9);
    assert!((points[1][0] - (25.4 - 50.8)).abs() < 1e-9 && points[1][1].abs() < 1e-9, "{points:?}");
}

/// Text refuses the import with its line; skipping imports the rest and lists what was skipped.
#[test]
fn unsupported_elements_refuse_or_are_listed_when_skipped() {
    let mut s = session();
    let silk = layer(&s, LayerPurpose::Silkscreen);
    let text = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10mm\" height=\"10mm\" viewBox=\"0 0 10 10\">\n<line x1=\"0\" y1=\"0\" x2=\"5\" y2=\"0\"/>\n<text x=\"1\" y=\"1\">ACME</text>\n</svg>";
    let params = json!({"format":"svg","text":text,"layer":silk,"stroke_nm":150_000});
    let refused = message(import(&mut s, params.clone()).unwrap_err());
    assert!(refused.contains("text (convert it to paths") && refused.contains("<text> at line 3"), "{refused}");
    assert!(drawings_on(&s, silk).is_empty());
    let mut skipping = params;
    skipping["skip_unsupported"] = json!(true);
    let reply = import(&mut s, skipping).unwrap();
    assert_eq!(reply["artwork_import"]["skipped"][0]["where"], "<text> at line 3");
    let drawings = drawings_on(&s, silk);
    assert_eq!(drawings.len(), 1);
    assert_eq!(drawings[0].stroke_nm, Some(150_000));
    assert_eq!(drawings[0].points, [pt(0, 0), pt(5_000_000, 0)]);
}

/// Separate LINE and ARC entities chain into one closed outline; inches come from $INSUNITS
/// and Y is flipped to point down.
#[test]
fn dxf_lines_and_arcs_chain_into_a_closed_outline() {
    let mut s = session();
    let outline = layer(&s, LayerPurpose::Outline);
    let text = dxf_text(
        &[
            &[(0, "LINE"), (8, "Edge"), (10, "0"), (20, "0"), (11, "2"), (21, "0")],
            &[(0, "ARC"), (8, "Edge"), (10, "2"), (20, "0.5"), (40, "0.5"), (50, "270"), (51, "90")],
            &[(0, "LINE"), (8, "Edge"), (10, "2"), (20, "1"), (11, "0"), (21, "1")],
            &[(0, "LINE"), (8, "Edge"), (10, "0"), (20, "0"), (11, "0"), (21, "1")],
            &[(0, "LINE"), (8, "Notes"), (10, "5"), (20, "5"), (11, "6"), (21, "5")],
        ],
        Some("1"),
    );
    let reply =
        import(&mut s, json!({"format":"dxf","text":text,"layer":outline,"replace_outline":true,"source_layers":["Edge"]})).unwrap()["artwork_import"]
            .clone();
    assert_eq!(reply["units"], "in");
    assert_eq!(reply["source_layers"], json!(["Edge", "Notes"]));
    let drawings = drawings_on(&s, outline);
    assert_eq!(drawings.len(), 1);
    let drawing = &drawings[0];
    assert!(drawing.closed);
    assert!(drawing.points.contains(&pt(50_800_000, 0)) && drawing.points.contains(&pt(0, -25_400_000)), "{:?}", drawing.points);
    // The arc bulges to +X in the file: its far point is 2.5 in right, 0.5 in up (-Y on the board).
    assert!(drawing.points.contains(&pt(63_500_000, -12_700_000)));
    assert!(drawing.points.iter().all(|p| p.x_nm <= 63_500_000 && p.y_nm <= 0 && p.y_nm >= -25_400_000));
}

/// A bulged LWPOLYLINE becomes arcs, and a closed polyline's last bulge returns to its start.
#[test]
fn dxf_polyline_bulges_trace_arcs() {
    let text = dxf_text(&[&[(0, "LWPOLYLINE"), (90, "2"), (70, "1"), (10, "0"), (20, "0"), (42, "1"), (10, "10"), (20, "0"), (42, "1")]], None);
    let parsed = read_dxf(&text, 0.001);
    let contour = &parsed.shapes[0].contours[0];
    assert!(contour.closed);
    assert_eq!(parsed.units, "mm");
    for p in &contour.points {
        assert!(((p[0] - 5.).hypot(p[1]) - 5.).abs() < 1e-9, "{p:?}");
    }
    // Both semicircles are traced, one on either side of the chord. Each reaches within the
    // 0.001 chord tolerance of its 5 mm extreme; an odd piece count needn't sample it exactly.
    let low = contour.points.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
    let high = contour.points.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
    assert!((low + 5.).abs() <= 0.001, "{low}");
    assert!((high - 5.).abs() <= 0.001, "{high}");
    assert!(contour.points.iter().filter(|p| p[1] < -1.).count() > 4 && contour.points.iter().filter(|p| p[1] > 1.).count() > 4);
}

/// A clamped cubic B-spline passes through its end control points.
#[test]
fn dxf_spline_evaluates_from_control_points() {
    let text = dxf_text(
        &[&[
            (0, "SPLINE"),
            (70, "8"),
            (71, "3"),
            (72, "8"),
            (73, "4"),
            (40, "0"),
            (40, "0"),
            (40, "0"),
            (40, "0"),
            (40, "1"),
            (40, "1"),
            (40, "1"),
            (40, "1"),
            (10, "0"),
            (20, "0"),
            (10, "1"),
            (20, "2"),
            (10, "3"),
            (20, "2"),
            (10, "4"),
            (20, "0"),
        ]],
        Some("4"),
    );
    let parsed = read_dxf(&text, 0.001);
    let points = &parsed.shapes[0].contours[0].points;
    assert_eq!(points[0], [0., -0.]);
    let last = points[points.len() - 1];
    assert!((last[0] - 4.).abs() < 1e-12 && last[1].abs() < 1e-12);
    // The midpoint of this symmetric Bézier is (2, 1.5), flipped to (2, -1.5).
    assert!(points.iter().any(|p| (p[0] - 2.).abs() < 0.01 && (p[1] + 1.5).abs() < 0.01));
}

/// Self-crossing and open outline contours are refused with their locations.
#[test]
fn outline_refuses_crossings_and_open_contours() {
    let mut s = session();
    let outline = layer(&s, LayerPurpose::Outline);
    let bow_tie = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10mm" height="10mm" viewBox="0 0 10 10"><polygon id="tie" points="0,0 10,10 10,0 0,10"/><polyline points="20,0 30,0"/></svg>"#;
    let before = drawings_on(&s, outline);
    let refused = message(import(&mut s, json!({"format":"svg","text":bow_tie,"layer":outline,"replace_outline":true})).unwrap_err());
    assert!(refused.contains("crosses or touches itself at (5.000, 5.000) mm (<polygon> \"tie\" at line 1)"), "{refused}");
    assert!(refused.contains("an open contour runs from (20.000, 0.000) mm to (30.000, 0.000) mm"), "{refused}");
    assert_eq!(drawings_on(&s, outline), before);
}

/// Solid silkscreen keeps an even-odd hole by dividing the ring into simple filled polygons
/// whose areas add up to the ring's. Filled drawings need no line width and carry none, even
/// when one is passed.
#[test]
fn solid_fill_keeps_holes() {
    let mut s = session();
    let silk = layer(&s, LayerPurpose::Silkscreen);
    let ring = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10mm" height="10mm" viewBox="0 0 10 10"><path fill-rule="evenodd" d="M0 0H10V10H0Z M3 3H7V7H3Z"/></svg>"#;
    let reply = import(&mut s, json!({"format":"svg","text":ring,"layer":silk,"fill":"solid"})).unwrap();
    let drawings = drawings_on(&s, silk);
    assert!(drawings.len() >= 2, "{reply}");
    assert!(drawings.iter().all(|d| d.filled && d.closed && d.stroke_nm.is_none()));
    let area: i128 = drawings.iter().map(|d| twice_area(&d.points).abs()).sum();
    assert_eq!(area, 2 * (100 - 16) * 1_000_000_000_000);
    // Non-zero with both squares drawn the same way fills the hole too: one polygon.
    let mut s = session();
    // Layer IDs belong to their session.
    let silk = layer(&s, LayerPurpose::Silkscreen);
    let same_direction = ring.replace("evenodd", "nonzero");
    let reply = import(&mut s, json!({"format":"svg","text":same_direction,"layer":silk,"fill":"solid","stroke_nm":150_000})).unwrap();
    assert!(
        reply["artwork_import"]["notes"].as_array().unwrap().iter().any(|note| note["what"].as_str().unwrap().starts_with("line width not used"))
    );
    let drawings = drawings_on(&s, silk);
    assert_eq!(drawings.len(), 1);
    assert!(drawings[0].filled && drawings[0].stroke_nm.is_none());
    assert_eq!(twice_area(&drawings[0].points).abs(), 2 * 100 * 1_000_000_000_000);
}

/// Layer and option checks refuse before any reading: copper, solid fill off silkscreen and a
/// missing stroke width.
#[test]
fn layer_and_option_refusals() {
    let mut s = session();
    let (copper, outline, silk) = (layer(&s, LayerPurpose::Copper), layer(&s, LayerPurpose::Outline), layer(&s, LayerPurpose::Silkscreen));
    let base = json!({"format":"svg","text":RECT_SVG});
    let with = |layer: Uuid, extra: Value| {
        let mut params = base.clone();
        params["layer"] = json!(layer);
        for (key, value) in extra.as_object().unwrap() {
            params[key] = value.clone();
        }
        params
    };
    assert!(message(import(&mut s, with(copper, json!({"stroke_nm":100_000}))).unwrap_err()).contains("non-copper"));
    assert!(message(import(&mut s, with(outline, json!({"fill":"solid"}))).unwrap_err()).contains("silkscreen layers only"));
    assert!(message(import(&mut s, with(silk, json!({}))).unwrap_err()).contains("`stroke_nm` is required"));
    assert!(
        message(import(&mut s, with(silk, json!({"stroke_nm":100_000,"replace_outline":true}))).unwrap_err()).contains("Board Outline layers only")
    );
    let stale = with(silk, json!({"stroke_nm":100_000,"expected_revision":s.revision() + 7}));
    assert!(matches!(s.execute(IMPORT_ARTWORK, &stale), Err(CommandError::StaleRevision { .. })));
}

/// Artwork beyond the board drawing limits is refused with its counts instead of truncated.
#[test]
fn point_limits_refuse_with_counts() {
    let mut s = session();
    let silk = layer(&s, LayerPurpose::Silkscreen);
    let circles: String = (0..40).map(|i| format!("<circle cx=\"{}\" cy=\"0\" r=\"8\"/>", i * 20)).collect();
    let text = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10mm\" height=\"10mm\" viewBox=\"0 0 10 10\">{circles}</svg>");
    let refused = message(import(&mut s, json!({"format":"svg","text":text,"layer":silk,"stroke_nm":100_000,"tolerance_nm":1_000})).unwrap_err());
    assert!(refused.contains("exceeds the board limits") && refused.contains("4096 stroked points"), "{refused}");
    assert!(drawings_on(&s, silk).is_empty());
}

/// One element whose curves need too many points is refused as soon as the allowance runs out,
/// not after all its points are held: a path, a bulged polyline and a spline each stop early.
#[test]
fn curves_stop_at_the_point_allowance() {
    let layers = BTreeSet::new();
    let options = ReadOptions { units: None, tolerance_mm: 1e-6, layers: &layers, max_points: 5_000 };
    let curves = "q500 900 900 0".repeat(1_000);
    let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\"><path d=\"M0 0{curves}\"/></svg>");
    let refused = svg::read(&svg, &options).err().unwrap();
    assert!(refused.contains("more than 5000 points"), "{refused}");

    let mut polyline = vec![(0, "LWPOLYLINE"), (70, "1")];
    for _ in 0..1_000 {
        polyline.extend([(10, "0"), (20, "0"), (42, "1"), (10, "900"), (20, "0"), (42, "1")]);
    }
    let refused = dxf::read(&dxf_text(&[&polyline], Some("4")), &options).err().unwrap();
    assert!(refused.contains("more than 5000 points"), "{refused}");

    let mut detail = curves::Detail::new(1e-6, 5_000);
    let control: Vec<P> = (0..2_000).map(|i| [f64::from(i), if i % 2 == 0 { 0. } else { 900. }]).collect();
    let knots: Vec<f64> = (0..2_004).map(f64::from).collect();
    let mut points = Vec::new();
    curves::nurbs(3, &knots, &control, &[], &mut detail, &mut points).unwrap();
    assert!(detail.spent() && points.len() <= 5_001, "{}", points.len());
}

/// A spline with repeated inner knots keeps its value across every span, the empty ones included.
#[test]
fn spline_spans_meet_at_repeated_knots() {
    let mut detail = curves::Detail::new(0.001, 5_000);
    let control = [[0., 0.], [0., 10.], [10., 10.], [10., 0.], [20., 0.]];
    // Degree 2 with a double knot at 1: the curve passes through the middle control point.
    let knots = [0., 0., 0., 1., 1., 2., 2., 2.];
    let mut points = Vec::new();
    curves::nurbs(2, &knots, &control, &[], &mut detail, &mut points).unwrap();
    assert_eq!((points[0], points[points.len() - 1]), ([0., 0.], [20., 0.]));
    assert!(points.contains(&[10., 10.]));
    assert!(points.windows(2).all(|pair| (pair[0][0] - pair[1][0]).hypot(pair[0][1] - pair[1][1]) < 5.));
}

/// Long paths are stored as joined drawings within the per-drawing limit.
#[test]
fn long_paths_split_into_joined_drawings() {
    let points: Vec<Point> = (0..600).map(|i| pt(i, i % 2)).collect();
    let pieces = chunks(&points, true, 256);
    assert!(pieces.iter().all(|(piece, closed)| piece.len() <= 256 && !closed));
    assert_eq!(pieces[0].0[0], points[0]);
    assert_eq!(pieces.last().unwrap().0.last(), Some(&points[0]));
    for pair in pieces.windows(2) {
        assert_eq!(pair[0].0.last(), pair[1].0.first());
    }
    let total: usize = pieces.iter().map(|(piece, _)| piece.len() - 1).sum();
    assert_eq!(total, 600);
}

/// Anchors pick a corner of the placed (mirrored) artwork; the file origin stays put.
#[test]
fn anchors_and_mirror_place_the_bounding_box() {
    let mut s = session();
    let silk = layer(&s, LayerPurpose::Silkscreen);
    let text = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10mm" height="10mm" viewBox="0 0 10 10"><line x1="2" y1="1" x2="6" y2="3"/></svg>"#;
    let preview = |s: &mut Session, extra: Value| {
        let mut params = json!({"format":"svg","text":text,"layer":silk,"stroke_nm":100_000,"dry_run":true});
        for (key, value) in extra.as_object().unwrap() {
            params[key] = value.clone();
        }
        import(s, params).unwrap()["artwork_import"]["drawings"][0]["points"].clone()
    };
    assert_eq!(preview(&mut s, json!({})), json!([{"x_nm":2_000_000,"y_nm":1_000_000},{"x_nm":6_000_000,"y_nm":3_000_000}]));
    assert_eq!(
        preview(&mut s, json!({"anchor":"bottom_left","origin":{"x_nm":0,"y_nm":0}})),
        json!([{"x_nm":0,"y_nm":-2_000_000},{"x_nm":4_000_000,"y_nm":0}])
    );
    assert_eq!(preview(&mut s, json!({"mirror":true})), json!([{"x_nm":-2_000_000,"y_nm":1_000_000},{"x_nm":-6_000_000,"y_nm":3_000_000}]));
    assert_eq!(
        preview(&mut s, json!({"mirror":true,"anchor":"top_left","scale":2})),
        json!([{"x_nm":8_000_000,"y_nm":0},{"x_nm":0,"y_nm":4_000_000}])
    );
}

/// The crossing sweep ignores consecutive edges but finds a reversal along one edge.
#[test]
fn contacts_ignore_shared_vertices_but_find_doubling_back() {
    let square = [pt(0, 0), pt(10, 0), pt(10, 10), pt(0, 10)];
    assert_eq!(first_contact(&[&square[..]]), None);
    let inner = [pt(2, 2), pt(8, 2), pt(8, 8), pt(2, 8)];
    assert_eq!(first_contact(&[&square[..], &inner[..]]), None);
    let spike = [pt(0, 0), pt(10, 0), pt(5, 0), pt(5, 5)];
    assert!(first_contact(&[&spike[..]]).is_some());
    let touching = [pt(10, 5), pt(20, 0), pt(20, 10)];
    assert_eq!(first_contact(&[&square[..], &touching[..]]).map(|(.., at)| at), Some(pt(10, 5)));
}
