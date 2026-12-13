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

/// The text of an `InvalidParams` refusal; any other error fails the test.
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
    svg::read(text, &ReadOptions { units: None, tolerance_mm, layers: &layers, max_points: MAX_READ_POINTS, names_only: false }).unwrap()
}

fn read_dxf(text: &str, tolerance_mm: f64) -> Parsed {
    let layers = BTreeSet::new();
    dxf::read(text, &ReadOptions { units: None, tolerance_mm, layers: &layers, max_points: MAX_READ_POINTS, names_only: false }).unwrap()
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
/// not after all its points are held. The readers refuse a path and a bulged polyline, and the
/// curve routines they use add one point per curve, or none, once the allowance is spent.
#[test]
fn curves_stop_at_the_point_allowance() {
    let layers = BTreeSet::new();
    let options = ReadOptions { units: None, tolerance_mm: 1e-6, layers: &layers, max_points: 5_000, names_only: false };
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
    let (mut quadratics, mut bulges) = (Vec::new(), Vec::new());
    for _ in 0..1_000 {
        curves::quadratic([0., 0.], [450., 900.], [900., 0.], &mut detail, &mut quadratics);
        curves::bulge([0., 0.], [900., 0.], 1., &mut detail, &mut bulges);
    }
    assert_eq!((quadratics.len(), bulges.len()), (1_000, 1_000));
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
    assert_eq!(first_contact(&[&square[..]]).unwrap(), None);
    let inner = [pt(2, 2), pt(8, 2), pt(8, 8), pt(2, 8)];
    assert_eq!(first_contact(&[&square[..], &inner[..]]).unwrap(), None);
    let spike = [pt(0, 0), pt(10, 0), pt(5, 0), pt(5, 5)];
    assert!(first_contact(&[&spike[..]]).unwrap().is_some());
    let touching = [pt(10, 5), pt(20, 0), pt(20, 10)];
    assert_eq!(first_contact(&[&square[..], &touching[..]]).unwrap().map(|(.., at)| at), Some(pt(10, 5)));
}

/// A single `<path>` of `count` squares, `step` apart along one axis, on a 1 mm user unit.
fn squares(count: usize, step: [f64; 2]) -> String {
    let path: String = (0..count).map(|i| format!("M{} {}h1v1h-1z", step[0] * i as f64, step[1] * i as f64)).collect();
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10mm\" height=\"10mm\" viewBox=\"0 0 10 10\"><path d=\"{path}\"/></svg>")
}

/// Artwork with more closed points than the board has room for is refused by its count, before
/// its contours are compared with each other, as one path or as many elements.
#[test]
fn too_many_closed_points_are_refused_before_contours_are_compared() {
    let mut s = session();
    let (outline, silk) = (layer(&s, LayerPurpose::Outline), layer(&s, LayerPurpose::Silkscreen));
    // All squares lie on one spot, so comparing them first would report a contact instead.
    let stacked = squares(5_000, [0., 0.]);
    let refused = message(import(&mut s, json!({"format":"svg","text":stacked,"layer":silk,"fill":"solid"})).unwrap_err());
    assert!(refused.contains("needs 20000 points in filled shapes"), "{refused}");
    let refused = message(import(&mut s, json!({"format":"svg","text":stacked,"layer":outline,"replace_outline":true})).unwrap_err());
    assert!(refused.contains("needs at least 20000 stroked points"), "{refused}");
    let rects = "<rect width=\"1\" height=\"1\"/>".repeat(600);
    let text = format!("<svg xmlns=\"http://www.w3.org/2000/svg\">{rects}</svg>");
    let refused = message(import(&mut s, json!({"format":"svg","text":text,"layer":silk,"fill":"solid"})).unwrap_err());
    assert!(refused.contains("needs more than 51"), "{refused}");
}

/// Thousands of nested contours fit the point limits but overlap on both axes; they are refused
/// before their edges are compared.
#[test]
fn thousands_of_nested_contours_are_refused() {
    let nested = |count: i64| {
        let rings: Vec<Vec<Point>> = (0..count).map(|i| vec![pt(i, i), pt(20_000 - i, i), pt(20_000 - i, 20_000 - i), pt(i, 20_000 - i)]).collect();
        first_contact(&rings.iter().map(Vec::as_slice).collect::<Vec<_>>())
    };
    assert_eq!(nested(500).unwrap(), None);
    assert!(message(nested(4_096).unwrap_err()).contains("too many contours"));
}

/// The contact sweep finds the same contact whichever way the shapes are laid out.
#[test]
fn contacts_are_found_in_rows_and_in_columns() {
    for step in [[2, 0], [0, 2]] {
        let square = |i: i64, size: i64| {
            let (x, y) = (step[0] * i * 10, step[1] * i * 10);
            vec![pt(x, y), pt(x + size, y), pt(x + size, y + size), pt(x, y + size)]
        };
        let mut rings: Vec<Vec<Point>> = (0..50).map(|i| square(i, 10)).collect();
        let slices = |rings: &[Vec<Point>]| first_contact(&rings.iter().map(Vec::as_slice).collect::<Vec<_>>()).unwrap();
        assert_eq!(slices(&rings), None);
        rings[30] = square(30, 20);
        let (a, b, _) = slices(&rings).unwrap();
        assert_eq!((a.min(b), a.max(b)), (30, 31));
    }
}

/// Make `items` the board's only drawings, with `extra` as additional technical layers.
fn set_drawings(s: &mut Session, extra: Vec<crate::board::setup::Layer>, items: Vec<Drawing>) {
    let mut project = s.snapshot().unwrap();
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut project).board);
    board.outline = None;
    board.drawings = Some(Drawings { layers: extra, items });
    s.open_snapshot(project);
}

/// An SVG rectangle in millimetres.
fn rect_mm(x: i64, y: i64, width: i64, height: i64) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10mm\" height=\"10mm\" viewBox=\"0 0 10 10\"><rect x=\"{x}\" y=\"{y}\" width=\"{width}\" height=\"{height}\"/></svg>"
    )
}

const MM: i64 = 1_000_000;

/// An import is checked against an existing outline's arcs, not their chords: a cut-out across
/// the chord is fine, one across the arc is refused.
#[test]
fn an_existing_outline_arc_is_checked_as_an_arc() {
    use crate::board::{arc::Direction, drawing::DrawingArc};
    let mut s = session();
    let outline = layer(&s, LayerPurpose::Outline);
    let points = vec![pt(0, -10 * MM), pt(10 * MM, -10 * MM), pt(10 * MM, 10 * MM), pt(0, 10 * MM)];
    let center = pt(0, 0);
    let direction = [Direction::Clockwise, Direction::Counterclockwise]
        .into_iter()
        .find(|&direction| arc_bounds(ArcEdge { center, start: points[3], end: points[0], direction })[0] == -10 * MM)
        .unwrap();
    let mut drawing = new_drawing(outline, points, true, false, None).unwrap();
    drawing.arcs = vec![DrawingArc { edge: 3, center, direction }];
    set_drawings(&mut s, Vec::new(), vec![drawing]);
    let refused = message(import(&mut s, json!({"format":"svg","text":rect_mm(-11, -1, 2, 2),"layer":outline})).unwrap_err());
    assert!(refused.contains("crosses or touches the board's existing outline"), "{refused}");
    assert_eq!(drawings_on(&s, outline).len(), 1);
    import(&mut s, json!({"format":"svg","text":rect_mm(-1, -1, 2, 2),"layer":outline})).unwrap();
    assert_eq!(drawings_on(&s, outline).len(), 2);
}

/// Every outline layer counts towards the board's shape, so an import is checked against all of
/// them, and `replace_outline` still removes only the chosen layer's drawings.
#[test]
fn outlines_on_other_layers_are_checked_and_kept() {
    let mut s = session();
    let main = s.project().unwrap().boards().next().unwrap().layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap();
    let mut other = main.clone();
    other.id = Uuid::from_u128(0x0e);
    other.name = "Milling".into();
    let corners = vec![pt(0, 0), pt(20 * MM, 0), pt(20 * MM, 20 * MM), pt(0, 20 * MM)];
    let drawing = new_drawing(other.id, corners, true, false, None).unwrap();
    set_drawings(&mut s, vec![other.clone()], vec![drawing]);
    let crossing = json!({"format":"svg","text":rect_mm(15, 5, 10, 5),"layer":main.id,"replace_outline":true});
    let refused = message(import(&mut s, crossing).unwrap_err());
    assert!(refused.contains("existing outline on Milling"), "{refused}");
    import(&mut s, json!({"format":"svg","text":rect_mm(5, 5, 10, 5),"layer":main.id,"replace_outline":true})).unwrap();
    assert_eq!((drawings_on(&s, main.id).len(), drawings_on(&s, other.id).len()), (1, 1));
}

/// Copper arcs and teardrops don't block an import, which adds no copper.
#[test]
fn boards_with_copper_arcs_or_teardrops_accept_artwork() {
    use crate::board::{
        arc::{self, ArcTrack, Direction},
        teardrop::{self, Length, Parameters, Record},
        track::tests::{copper_layers, routed_fixture, view},
    };
    for with_arc in [true, false] {
        let mut s = routed_fixture();
        let board = view(&s).target.board;
        let front = copper_layers(&s)[0];
        let run = |s: &mut Session, command: &str, mut params: Value| {
            params["expected_revision"] = json!(s.revision());
            s.apply(command, &params).unwrap();
        };
        if with_arc {
            let arc = ArcTrack {
                id: Uuid::from_u128(0xa11c),
                layer: front,
                width_nm: 250_000,
                center: pt(0, 0),
                start: pt(5 * MM, 0),
                end: pt(0, 5 * MM),
                direction: Direction::Clockwise,
            };
            run(&mut s, arc::SET_ARCS, json!({"board":board,"arcs":[arc]}));
        } else {
            let corners = [pt(-5 * MM, -5 * MM), pt(25 * MM, -5 * MM), pt(25 * MM, 45 * MM), pt(-5 * MM, 45 * MM)];
            let outline = layer(&s, LayerPurpose::Outline);
            run(&mut s, crate::ADD_DRAWING, json!({"board":board,"layer":outline,"points":corners,"closed":true}));
            let (at, end) = (pt(0, 20 * MM), pt(600_000, 20 * MM));
            run(&mut s, crate::ADD_VIA, json!({"board":board,"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000}));
            run(&mut s, crate::ADD_TRACKS, json!({"layer":front,"width_nm":100_000,"points":[at,end]}));
            let record = Record {
                id: Uuid::from_u128(0x7ea1),
                via: view(&s).vias()[0].id,
                track: view(&s).tracks()[0].id,
                parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
            };
            run(&mut s, teardrop::EDIT_TEARDROPS, json!({"board":board,"edits":{"add":[record],"remove":[]}}));
        }
        let silk = layer(&s, LayerPurpose::Silkscreen);
        let before = drawings_on(&s, silk).len();
        import(&mut s, json!({"format":"svg","text":RECT_SVG,"layer":silk,"stroke_nm":150_000})).unwrap();
        assert_eq!(drawings_on(&s, silk).len(), before + 1);
        // Teardrops are shaped within the outline, so an outline import is refused there, also
        // as a preview. Copper arcs aren't.
        let outline = layer(&s, LayerPurpose::Outline);
        let params = json!({"format":"svg","text":rect_mm(-50, -50, 200, 200),"layer":outline,"replace_outline":true,"dry_run":true});
        assert_eq!(import(&mut s, params).is_ok(), with_arc);
    }
}

/// An outline that stays on the board must be closed, or the board would have none; replacing
/// it in the same step is fine.
#[test]
fn an_open_existing_outline_refuses_another_contour() {
    let mut s = session();
    let outline = layer(&s, LayerPurpose::Outline);
    let part = |points: &[Point]| new_drawing(outline, points.to_vec(), false, false, None).unwrap();
    let corners = [pt(0, 0), pt(20 * MM, 0), pt(20 * MM, 20 * MM), pt(0, 20 * MM)];
    set_drawings(&mut s, Vec::new(), vec![part(&corners)]);
    let params = json!({"format":"svg","text":rect_mm(5, 5, 5, 5),"layer":outline,"dry_run":true});
    let refused = message(import(&mut s, params.clone()).unwrap_err());
    assert!(refused.contains("an open path starting at (0.000, 0.000) mm"), "{refused}");
    let mut replacing = params.clone();
    replacing["replace_outline"] = json!(true);
    import(&mut s, replacing.clone()).unwrap();
    // Fabrication uses closed drawings only, so pieces that meet at both ends don't count either:
    // the imported contour alone would become the board's edge.
    set_drawings(&mut s, Vec::new(), vec![part(&corners), part(&[corners[3], corners[0]])]);
    assert!(message(import(&mut s, params).unwrap_err()).contains("an open path"));
    import(&mut s, replacing).unwrap();
}

/// An outline must leave every footprint cutout inside board material, also one it doesn't cross.
#[test]
fn an_outline_that_leaves_a_footprint_cutout_outside_is_refused() {
    use crate::{PLACE_FOOTPRINT, PLACE_RESISTOR, board::definition::USER_ARTWORK_FORMAT};
    let mut s = session();
    let outline = layer(&s, LayerPurpose::Outline);
    s.apply(PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    let symbol = s.project().unwrap().symbols()[0].id().to_owned();
    s.apply(
        PLACE_FOOTPRINT,
        &json!({"symbol": symbol, "definition": "resistor-0402", "mapping": {"1": "1", "2": "2"}, "x_nm": 10 * MM, "y_nm": 10 * MM, "expected_revision": s.revision()}),
    )
    .unwrap();
    // The cutout spans (2, 2) to (6, 6) mm on the board.
    let mut project = s.project().unwrap().clone();
    let board = std::sync::Arc::make_mut(&mut project.board);
    let key = board.footprints()[0].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.to_owned();
    definition.outline_cutouts = vec![[(-8, -8), (-4, -8), (-4, -4), (-8, -4)].map(|(x, y)| pt(x * MM, y * MM)).to_vec()];
    s.open_snapshot(std::sync::Arc::new(project));
    import(&mut s, json!({"format":"svg","text":rect_mm(0, 0, 20, 20),"layer":outline})).unwrap();
    let before = drawings_on(&s, outline);
    for dry_run in [true, false] {
        let params = json!({"format":"svg","text":rect_mm(12, 12, 5, 5),"layer":outline,"replace_outline":true,"dry_run":dry_run});
        let refused = message(import(&mut s, params).unwrap_err());
        assert!(refused.contains("would have no valid outline") && refused.contains("The cutout starts at (2.000, 2.000) mm."), "{refused}");
    }
    assert_eq!(drawings_on(&s, outline), before);
    import(&mut s, json!({"format":"svg","text":rect_mm(1, 1, 15, 15),"layer":outline,"replace_outline":true})).unwrap();
    assert!(s.project().unwrap().boards().next().unwrap().profile_drawings().is_ok());
}

/// A contour with more points than one drawing holds is refused, since fabrication can't use it
/// in pieces, and a coarser tolerance lets it through.
#[test]
fn an_outline_contour_must_fit_one_drawing() {
    let mut s = session();
    let outline = layer(&s, LayerPurpose::Outline);
    let circle = dxf_text(&[&[(0, "CIRCLE"), (10, "0"), (20, "0"), (40, "100")]], Some("4"));
    let params = |tolerance: i64| json!({"format":"dxf","text":circle,"layer":outline,"tolerance_nm":tolerance});
    let refused = message(import(&mut s, params(1_000)).unwrap_err());
    assert!(refused.contains("more than the 256 one outline drawing holds; raise the tolerance"), "{refused}");
    import(&mut s, params(50_000)).unwrap();
    assert!(drawings_on(&s, outline).iter().all(|drawing| drawing.closed));
}

/// Only what is stored has to fit in the board's remaining room: a contour that adds no area
/// takes none, and one that does is refused when it doesn't fit.
#[test]
fn solid_fill_counts_the_stored_points_against_the_remaining_room() {
    let mut s = session();
    let silk = layer(&s, LayerPurpose::Silkscreen);
    let count = drawing::MAX_FILLED_POINTS - 4;
    let disc = |index: usize, points: usize| {
        let ring = (0..points).map(|i| {
            let angle = std::f64::consts::TAU * i as f64 / points as f64;
            pt((angle.cos() * 2e7) as i64 + 50 * MM * index as i64, (angle.sin() * 2e7) as i64 + 100 * MM)
        });
        new_drawing(silk, ring.collect(), true, true, None).unwrap()
    };
    let mut left = drawing::MAX_TOTAL_FILLED_POINTS - 4;
    let mut items = Vec::new();
    while left > 0 {
        let points = if left < count + 3 { left.min(drawing::MAX_FILLED_POINTS) } else { count };
        items.push(disc(items.len(), points));
        left -= points;
    }
    set_drawings(&mut s, Vec::new(), items);
    let nested =
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="10mm" height="10mm" viewBox="0 0 10 10"><path d="M0 0H10V10H0Z M3 3H7V7H3Z"/></svg>"#;
    let params = |text: &str| json!({"format":"svg","text":text,"layer":silk,"fill":"solid","dry_run":true});
    import(&mut s, params(nested)).unwrap();
    let apart = nested.replace("M3 3H7V7H3Z", "M13 3H17V7H13Z");
    let refused = message(import(&mut s, params(&apart)).unwrap_err());
    assert!(refused.contains("exceeds the board limits"), "{refused}");
}

/// A spline whose repeated knot leaves a gap is refused instead of bridged; spans that share
/// their endpoint stay one contour.
#[test]
fn a_spline_with_a_gap_is_refused() {
    let trace = |xs: [f64; 4]| {
        let mut points = Vec::new();
        let control = xs.map(|x| [x, 0.]);
        curves::nurbs(1, &[0., 0., 1., 1., 2., 2.], &control, &[], &mut curves::Detail::new(0.01, 100), &mut points).map(|()| points)
    };
    let refused = trace([0., 1., 10., 11.]).unwrap_err();
    assert!(refused.contains("a gap between (1, 0) and (10, 0)"), "{refused}");
    assert_eq!(trace([0., 1., 1., 2.]).unwrap(), [[0., 0.], [1., 0.], [2., 0.]]);
}

/// An unreadable transform only matters to the source layers it affects, and the file's layers
/// are listed either way.
#[test]
fn an_unreadable_transform_blocks_only_its_own_layer() {
    let text = r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape">
        <g id="Edge"><rect width="2" height="2"/></g>
        <g id="Notes" transform="spin(3)"><rect width="1" height="1"/><rect width="1" height="1"/>
        <g inkscape:groupmode="layer" inkscape:label="Inner" transform="spin(4)"><rect width="3" height="3"/></g></g></svg>"#;
    assert_eq!(source_layers(Format::Svg, text).unwrap(), ["Edge", "Inner", "Notes"]);
    let read = |names: &[&str]| {
        let layers = names.iter().map(|name| (*name).to_owned()).collect();
        let options = ReadOptions { units: None, tolerance_mm: 0.01, layers: &layers, max_points: 100, names_only: false };
        let parsed = svg::read(text, &options).unwrap();
        (parsed.shapes.len(), parsed.unsupported.iter().map(|finding| finding.location.clone()).collect::<Vec<_>>())
    };
    assert_eq!(read(&["Edge"]), (1, Vec::new()));
    // Reported once, for the group at fault, also for a chosen layer inside it.
    for chosen in [&[][..], &["Notes"], &["Edge", "Inner"]] {
        let (shapes, faults) = read(chosen);
        assert!(shapes <= 1 && faults.len() == 1 && faults[0].starts_with("<g> \"Notes\""), "{faults:?}");
    }
}

/// Coordinates far outside the board are refused, not overflowed, while pieces are joined.
#[test]
fn huge_dxf_coordinates_are_refused() {
    let mut s = session();
    let silk = layer(&s, LayerPurpose::Silkscreen);
    let text = dxf_text(&[&[(0, "LINE"), (10, "1e30"), (20, "-1e30"), (11, "0"), (21, "0")]], Some("4"));
    let refused = message(import(&mut s, json!({"format":"dxf","text":text,"layer":silk,"stroke_nm":150_000})).unwrap_err());
    assert!(refused.contains("outside the board coordinate range"), "{refused}");
}

/// A polyline vertex without its Y, or with a second one, is malformed; an explicit zero is a
/// coordinate.
#[test]
fn a_dxf_vertex_without_y_is_malformed() {
    for (entity, whole) in [
        (vec![(0, "LWPOLYLINE"), (10, "5"), (10, "6"), (20, "0")], false),
        (vec![(0, "LWPOLYLINE"), (10, "5"), (20, "0"), (10, "6")], false),
        (vec![(0, "LWPOLYLINE"), (10, "0"), (20, "0"), (20, "4"), (10, "10"), (20, "0")], false),
        (vec![(0, "LWPOLYLINE"), (10, "5"), (20, "0"), (10, "6"), (20, "0")], true),
    ] {
        let parsed = read_dxf(&dxf_text(&[&entity], None), 0.01);
        assert_eq!((parsed.unsupported.is_empty(), parsed.shapes.len()), (whole, usize::from(whole)));
    }
}

/// A hidden root draws nothing.
#[test]
fn a_hidden_svg_root_draws_nothing() {
    let parsed = read_svg(r#"<svg xmlns="http://www.w3.org/2000/svg" display="none"><rect width="10" height="10"/></svg>"#, 0.01);
    assert!(parsed.shapes.is_empty() && !parsed.notes.is_empty());
}

/// A skewing transform stretches some directions more than either axis; arcs follow that.
#[test]
fn arcs_keep_the_tolerance_under_a_skewing_transform() {
    let text = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10mm" height="10mm" viewBox="0 0 10 10"><path transform="matrix(1 0 1 .1 0 0)" d="M.8 .6A1 1 0 0 1 .6 .8"/></svg>"#;
    let points = read_svg(text, 0.012).shapes[0].contours[0].points.clone();
    // Both ends map to x = 1.4 and the middle of the arc to x = √2, 0.0142 mm away.
    assert!(points.len() > 2, "{points:?}");
}

/// Artwork outside the named groups is a layer of its own, and leaving out a layer inside a
/// chosen one leaves out just that.
#[test]
fn ungrouped_and_nested_svg_layers_are_chosen_separately() {
    let text = r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape">
        <rect width="1" height="1"/><g id="Main"><rect width="2" height="2"/>
        <g inkscape:groupmode="layer" inkscape:label="Notes"><rect width="3" height="3"/></g></g></svg>"#;
    assert_eq!(source_layers(Format::Svg, text).unwrap(), [UNGROUPED, "Main", "Notes"]);
    let count = |names: &[&str]| {
        let layers = names.iter().map(|name| (*name).to_owned()).collect();
        let options = ReadOptions { units: None, tolerance_mm: 0.01, layers: &layers, max_points: 100, names_only: false };
        svg::read(text, &options).unwrap().shapes.len()
    };
    assert_eq!([count(&[]), count(&[UNGROUPED, "Main"]), count(&["Main"]), count(&["Notes"])], [3, 2, 1, 1]);
    // A group can be named like the label of that layer, but not like its selector.
    let text = r#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="1" height="1"/><g id="(ungrouped)"><rect width="2" height="2"/></g><g id=""><rect width="3" height="3"/></g></svg>"#;
    assert_eq!(source_layers(Format::Svg, text).unwrap(), [UNGROUPED, "(ungrouped)"]);
    let count = |name: &str| {
        let layers = BTreeSet::from([name.to_owned()]);
        let options = ReadOptions { units: None, tolerance_mm: 0.01, layers: &layers, max_points: 100, names_only: false };
        svg::read(text, &options).unwrap().shapes.len()
    };
    assert_eq!([count(UNGROUPED), count("(ungrouped)")], [2, 1]);
    // A file without named groups has no layers to choose from.
    assert!(source_layers(Format::Svg, RECT_SVG).unwrap().is_empty());
}

/// A file's layers are listed even when it can't be imported, and leaving out the layer with
/// the offending element, traceable or not, lets the rest through.
#[test]
fn source_layers_are_listed_for_files_that_are_refused() {
    let mut s = session();
    let outline = layer(&s, LayerPurpose::Outline);
    let text = r#"<svg xmlns="http://www.w3.org/2000/svg" width="20mm" height="10mm" viewBox="0 0 20 10">
        <g id="Edge"><rect width="20" height="10"/></g><g id="Notes"><line x2="5" y2="5"/><text>Rev A</text></g></svg>"#;
    assert_eq!(source_layers(Format::Svg, text).unwrap(), ["Edge", "Notes"]);
    let params = json!({"format":"svg","text":text,"layer":outline,"replace_outline":true});
    let refused = message(import(&mut s, params.clone()).unwrap_err());
    assert!(refused.contains("text (convert it to paths") && refused.contains("Source layers in this file: Edge, Notes."), "{refused}");
    let mut chosen = params;
    chosen["source_layers"] = json!(["Edge"]);
    import(&mut s, chosen).unwrap();
    assert_eq!(drawings_on(&s, outline).len(), 1);
    let dxf = dxf_text(&[&[(0, "TEXT"), (8, "Notes"), (1, "Rev A")], &[(0, "LINE"), (8, "Edge")]], None);
    assert_eq!(source_layers(Format::Dxf, &dxf).unwrap(), ["Edge", "Notes"]);
    assert!(source_layers(Format::Svg, "not a drawing").is_err());
}

/// A large circle gets as many pieces as the tolerance needs, however many that is.
#[test]
fn large_curves_keep_the_tolerance() {
    let circle = dxf_text(&[&[(0, "CIRCLE"), (10, "0"), (20, "0"), (40, "500")]], Some("4"));
    let points = &read_dxf(&circle, 0.001).shapes[0].contours[0].points;
    let step = (points[1][0] - points[0][0]).hypot(points[1][1] - points[0][1]);
    assert!(500. - (500f64 * 500. - step * step / 4.).sqrt() <= 0.001 + 1e-9, "{} points", points.len());
    let path = read_svg(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="10mm" height="10mm" viewBox="0 0 10 10"><path d="M0 0Q5000 9000 10000 0"/></svg>"#,
        0.001,
    );
    // The second derivative is 2·|p0 - 2·p1 + p2| = 36000, so n pieces miss by 36000 / (8·n²).
    let pieces = (path.shapes[0].contours[0].points.len() - 1) as f64;
    assert!(36_000. / (8. * pieces * pieces) <= 0.001, "{pieces} pieces");
}

/// A spline that crosses its chord in the middle isn't taken for a straight line.
#[test]
fn an_s_shaped_spline_is_not_flattened_to_its_chord() {
    let mut detail = curves::Detail::new(0.001, 5_000);
    let control = [[0., 0.], [1., 3.], [2., -3.], [3., 0.]];
    let mut points = Vec::new();
    curves::nurbs(3, &[0., 0., 0., 0., 1., 1., 1., 1.], &control, &[], &mut detail, &mut points).unwrap();
    // x is 3t here, so every point on a chord can be compared with the curve at the same x.
    let curve = |x: f64| {
        let t = x / 3.;
        9. * (1. - t) * (1. - t) * t - 9. * (1. - t) * t * t
    };
    for pair in points.windows(2) {
        for part in 0..=8 {
            let f = f64::from(part) / 8.;
            let (x, y) = (pair[0][0] + (pair[1][0] - pair[0][0]) * f, pair[0][1] + (pair[1][1] - pair[0][1]) * f);
            // The vertical gap exceeds the distance by at most the slope, which stays below 9.1.
            assert!((curve(x) - y).abs() <= 0.001 * 9.1, "({x}, {y})");
        }
    }
    assert!(points.len() > 8);
}

/// A gap between a spline's ends stays a gap at any tolerance; coinciding ends close it.
#[test]
fn spline_ends_close_only_when_they_coincide() {
    let spline = |end: &str| {
        let text = dxf_text(
            &[&[
                (0, "SPLINE"),
                (70, "8"),
                (71, "1"),
                (40, "0"),
                (40, "0"),
                (40, "1"),
                (40, "2"),
                (40, "3"),
                (40, "3"),
                (10, "0"),
                (20, "0"),
                (10, "10"),
                (20, "10"),
                (10, "10"),
                (20, "0"),
                (10, end),
                (20, "0"),
            ]],
            Some("4"),
        );
        let contour = read_dxf(&text, 1.).shapes[0].contours[0].clone();
        (contour.closed, contour.points.len())
    };
    assert_eq!(spline("0.5"), (false, 4));
    assert_eq!(spline("0"), (true, 3));
}

/// The top-left corner of the viewBox is the file origin, with the file's units or the caller's.
#[test]
fn a_view_box_offset_moves_the_file_origin() {
    let text = r#"<svg xmlns="http://www.w3.org/2000/svg" width="20mm" height="10mm" viewBox="100 200 20 10"><rect x="100" y="200" width="5" height="5"/></svg>"#;
    let layers = BTreeSet::new();
    for units in [None, Some(Unit::In)] {
        let options = ReadOptions { units, tolerance_mm: 0.01, layers: &layers, max_points: 100, names_only: false };
        assert_eq!(svg::read(text, &options).unwrap().shapes[0].contours[0].points[0], [0., 0.]);
    }
}
