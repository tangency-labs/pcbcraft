use super::*;
use crate::{
    INITIALIZE_BOARD_SETUP, SET_PLACEMENT_ORIGIN,
    board::drawing::{ADD_DRAWING, SET_DRAWING},
    persistence::encode_documents,
};
use uuid::Uuid;

const OUTLINE_FILE: GerberFile = ("-Outline.gbr", "Profile,NP", "Positive");
const SILK_TOP_FILE: GerberFile = ("-Silkscreen_Top.gbr", "Legend,Top", "Positive");

fn pt(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn pt_json(x_nm: i64, y_nm: i64) -> Value {
    json!({"x_nm": x_nm, "y_nm": y_nm})
}

fn outline_layer(s: &Session) -> Uuid {
    view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id
}

fn blank_board() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();
    s
}

/// Add a 40 mm x 20 mm rounded rectangle (r = 3 mm) on Board Outline through shared commands.
fn add_rounded_rectangle_outline(s: &mut Session) {
    let layer = outline_layer(s);
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": layer,
            "points": [
                pt_json(3_000_000, 0),
                pt_json(37_000_000, 0),
                pt_json(40_000_000, 3_000_000),
                pt_json(40_000_000, 17_000_000),
                pt_json(37_000_000, 20_000_000),
                pt_json(3_000_000, 20_000_000),
                pt_json(0, 17_000_000),
                pt_json(0, 3_000_000),
            ],
            "arcs": [
                {"edge": 1, "center": pt_json(37_000_000, 3_000_000), "direction": "clockwise"},
                {"edge": 3, "center": pt_json(37_000_000, 17_000_000), "direction": "clockwise"},
                {"edge": 5, "center": pt_json(3_000_000, 17_000_000), "direction": "clockwise"},
                {"edge": 7, "center": pt_json(3_000_000, 3_000_000), "direction": "clockwise"},
            ],
            "closed": true,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
}

/// Ucamco Gerber 2026.05 §4.7.2: a rounded-rectangle Board Outline emits four native G02 arcs
/// whose read-back centers and 3.000000 mm radii agree within 1 nm, and a CCW circular cut-out
/// emits two G03 arcs on the same profile layer, shifting cleanly with the placement origin.
#[test]
fn rounded_rectangle_profile_reads_back_four_exact_arcs() {
    let mut s = blank_board();
    add_rounded_rectangle_outline(&mut s);

    let outputs = view(&s).fabrication_outputs().unwrap();
    let profile_text = file(&outputs, OUTLINE_FILE.0);
    assert_eq!(profile_text.lines().filter(|line| *line == "G75*").count(), 1);
    assert_eq!(profile_text.lines().filter(|line| *line == "G02*").count(), 4);
    assert_eq!(profile_text.lines().filter(|line| *line == "G03*").count(), 0);
    assert_eq!(
        try_read_gerber(&profile_text.replace("G75*\n", ""), OUTLINE_FILE.1, OUTLINE_FILE.2).unwrap_err(),
        "circular mode without G75 or inside region"
    );

    let read = read_gerber(&outputs, OUTLINE_FILE);
    assert_eq!(read.strokes.len(), 4);
    assert_eq!(
        read.arcs,
        vec![
            ReadArc {
                start: pt(37_000_000, 0),
                end: pt(40_000_000, -3_000_000),
                center: pt(37_000_000, -3_000_000),
                clockwise: true,
                width: OUTLINE_NM,
                function: Some("Profile"),
            },
            ReadArc {
                start: pt(40_000_000, -17_000_000),
                end: pt(37_000_000, -20_000_000),
                center: pt(37_000_000, -17_000_000),
                clockwise: true,
                width: OUTLINE_NM,
                function: Some("Profile"),
            },
            ReadArc {
                start: pt(3_000_000, -20_000_000),
                end: pt(0, -17_000_000),
                center: pt(3_000_000, -17_000_000),
                clockwise: true,
                width: OUTLINE_NM,
                function: Some("Profile"),
            },
            ReadArc {
                start: pt(0, -3_000_000),
                end: pt(3_000_000, 0),
                center: pt(3_000_000, -3_000_000),
                clockwise: true,
                width: OUTLINE_NM,
                function: Some("Profile"),
            },
        ]
    );
    for arc in &read.arcs {
        let radius = |p: Point| ((p.x_nm - arc.center.x_nm) as f64).hypot((p.y_nm - arc.center.y_nm) as f64);
        assert!((radius(arc.start) - 3_000_000.0).abs() <= 1.0);
        assert!((radius(arc.end) - 3_000_000.0).abs() <= 1.0);
    }

    // Add a 2-arc CCW circular cut-out centered at (20, 10) mm, r = 4 mm, on the same profile layer.
    let layer = outline_layer(&s);
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": layer,
            "points": [pt_json(16_000_000, 10_000_000), pt_json(24_000_000, 10_000_000)],
            "arcs": [
                {"edge": 0, "center": pt_json(20_000_000, 10_000_000), "direction": "counterclockwise"},
                {"edge": 1, "center": pt_json(20_000_000, 10_000_000), "direction": "counterclockwise"},
            ],
            "closed": true,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();

    // Shift output coordinates with an explicit placement origin and verify read-only export parity.
    let board = view(&s).target.board;
    s.apply(
        SET_PLACEMENT_ORIGIN,
        &json!({
            "board": board,
            "expected_revision": s.revision(),
            "origin": {"kind": "point", "x_nm": 5_000_123, "y_nm": 20_000_456},
        }),
    )
    .unwrap();

    let revision = s.revision();
    let documents = encode_documents(s.snapshot().unwrap()).unwrap();
    let shifted = view(&s).fabrication_outputs().unwrap();
    let read = read_gerber(&shifted, OUTLINE_FILE);
    assert_eq!(read.strokes.len(), 4);
    assert_eq!(read.arcs.len(), 6);
    assert_eq!(read.arcs.iter().filter(|arc| arc.clockwise).count(), 4);
    assert_eq!(read.arcs.iter().filter(|arc| !arc.clockwise).count(), 2);
    // Drawing UUIDs determine the order of contours; compare the two paths by winding.
    let shift = |p: Point| pt(p.x_nm - 5_000_123, p.y_nm + 20_000_456);
    let shifted_rectangle = read.arcs.iter().filter(|arc| arc.clockwise).copied().collect::<Vec<_>>();
    let rectangle = read_gerber(&outputs, OUTLINE_FILE);
    assert_eq!(
        shifted_rectangle,
        rectangle
            .arcs
            .into_iter()
            .map(|arc| ReadArc { start: shift(arc.start), end: shift(arc.end), center: shift(arc.center), ..arc })
            .collect::<Vec<_>>()
    );
    let cutout: Vec<_> = read.arcs.iter().filter(|arc| !arc.clockwise).copied().collect();
    let cutout_arc = |start, end| ReadArc {
        start: shift(pt(start, -10_000_000)),
        end: shift(pt(end, -10_000_000)),
        center: shift(pt(20_000_000, -10_000_000)),
        clockwise: false,
        width: OUTLINE_NM,
        function: Some("Profile"),
    };
    assert_eq!(cutout, [cutout_arc(16_000_000, 24_000_000), cutout_arc(24_000_000, 16_000_000)]);

    let addressed = json!({"board": board});
    let exported = s.execute(EXPORT_FABRICATION, &addressed).unwrap();
    assert_eq!(exported["fabrication"]["files"], json!(shifted));
    assert_eq!(s.apply(EXPORT_FABRICATION, &addressed).unwrap(), revision);
    let capture = s.export_fabrication_archive(&addressed).unwrap();
    assert_eq!(capture.bytes(), zip(&shifted).unwrap().as_slice());
    assert_eq!(exported["fabrication"]["manifest"], embedded_manifest(&capture));
    let package = review::Package::read(capture.bytes()).unwrap();
    assert!(package.layers.iter().any(|layer| layer.role == review::LayerRole::Profile && !layer.marks.is_empty()));
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), documents);
}

/// A board with only straight outline edges emits byte-identical profile output with no G75/G02/G03.
#[test]
fn straight_outline_emits_unchanged_profile_without_g75() {
    let mut s = blank_board();
    outline(&mut s);
    let straight = view(&s).fabrication_outputs().unwrap();
    for member in straight.iter().filter(|m| m.name.ends_with(".gbr")) {
        assert!(!member.contents.contains("G75*"), "{}", member.name);
        assert!(!member.contents.contains("G02*"), "{}", member.name);
        assert!(!member.contents.contains("G03*"), "{}", member.name);
    }
    let id = view(&s).drawings()[0].id;
    let pts = view(&s).drawings()[0].points.clone();
    // Temporarily replace with a curved outline, then restore the straight outline via undo.
    s.apply(
        SET_DRAWING,
        &json!({
            "drawing": id,
            "points": [pt_json(10_000_000, 10_000_000), pt_json(20_000_000, 10_000_000)],
            "arcs": [
                {"edge": 0, "center": pt_json(15_000_000, 10_000_000), "direction": "clockwise"},
                {"edge": 1, "center": pt_json(15_000_000, 10_000_000), "direction": "clockwise"},
            ],
            "closed": true,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    assert!(file(&view(&s).fabrication_outputs().unwrap(), OUTLINE_FILE.0).contains("G75*"));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&s).drawings()[0].points, pts);
    assert_eq!(view(&s).fabrication_outputs().unwrap(), straight);
    let archive = s.export_fabrication_archive(&json!({"board": view(&s).target.board})).unwrap();
    let package = review::Package::read(archive.bytes()).unwrap();
    assert!(package.layers.iter().any(|layer| layer.role == review::LayerRole::Profile && !layer.marks.is_empty()));
}

/// Near-full (>270°) outline arcs split at the exact start antipode, and sub-2 µm chords fail closed
/// across view, command and archive entry points without mutating revision or saved state.
#[test]
fn near_full_outline_arc_splits_at_antipode_and_short_chord_fails_closed() {
    let mut s = blank_board();
    let layer = outline_layer(&s);
    // 315°-style major CW arc from (15, 10) to (13, 6) around (10, 10) closed by a straight chord:
    // center (10, 10), start (15, 10) (r = 5 mm), end (13, 6) (r = 5 mm), CW sweep > 270°.
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": layer,
            "points": [pt_json(15_000_000, 10_000_000), pt_json(13_000_000, 6_000_000)],
            "arcs": [
                {"edge": 0, "center": pt_json(10_000_000, 10_000_000), "direction": "clockwise"},
            ],
            "closed": true,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let outputs = view(&s).fabrication_outputs().unwrap();
    let read = read_gerber(&outputs, OUTLINE_FILE);
    assert_eq!(read.strokes.len(), 1);
    assert_eq!(
        read.arcs,
        vec![
            ReadArc {
                start: pt(15_000_000, -10_000_000),
                end: pt(5_000_000, -10_000_000),
                center: pt(10_000_000, -10_000_000),
                clockwise: true,
                width: OUTLINE_NM,
                function: Some("Profile"),
            },
            ReadArc {
                start: pt(5_000_000, -10_000_000),
                end: pt(13_000_000, -6_000_000),
                center: pt(10_000_000, -10_000_000),
                clockwise: true,
                width: OUTLINE_NM,
                function: Some("Profile"),
            },
        ]
    );

    // Replace with a tiny-chord (< 2 µm) curved outline: start (5_000_000, 0), end (5_000_000, 1_000)
    // around (0, 0) (r^2 diff = 1e6, delta_r = 0.1 nm <= 1 nm, chord = 1 µm < 2 µm).
    let id = view(&s).drawings()[0].id;
    s.apply(
        SET_DRAWING,
        &json!({
            "drawing": id,
            "points": [pt_json(5_000_000, 0), pt_json(5_000_000, 1_000), pt_json(0, 5_000_000)],
            "arcs": [
                {"edge": 0, "center": pt_json(0, 0), "direction": "clockwise"},
            ],
            "closed": true,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();

    let revision = s.revision();
    let documents = encode_documents(s.snapshot().unwrap()).unwrap();
    let addressed = json!({"board": view(&s).target.board});
    let err = view(&s).fabrication_outputs().unwrap_err();
    assert!(err.contains(&id.to_string()) && err.contains("less than 2 µm"), "{err}");
    let archive_err = s.export_fabrication_archive(&addressed).unwrap_err();
    assert!(matches!(&archive_err, CommandError::Unavailable(_)), "{archive_err:?}");
    assert!(archive_err.to_string().contains(err.as_str()));
    assert_eq!(s.execute(EXPORT_FABRICATION, &addressed).unwrap_err().to_string(), archive_err.to_string());
    assert_eq!(s.apply(EXPORT_FABRICATION, &addressed).unwrap_err().to_string(), archive_err.to_string());
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), documents);
}

/// Open curved outline drawings stay out of the physical profile, and curved silkscreen artwork
/// emits native arcs only on its own Gerber layer with the Material aperture function.
#[test]
fn curved_open_outline_and_technical_layer_drawings_use_own_layer_and_function() {
    let mut s = blank_board();
    outline(&mut s);
    let outline_id = outline_layer(&s);
    let silk_top =
        view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(Side::Front)).unwrap().id;

    let before_silk = view(&s).fabrication_outputs().unwrap();
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": silk_top,
            "points": [pt_json(10_000_000, 5_000_000), pt_json(13_000_000, 8_000_000)],
            "arcs": [{"edge": 0, "center": pt_json(10_000_000, 8_000_000), "direction": "clockwise"}],
            "closed": false,
            "stroke_nm": 150_000,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let after_silk = view(&s).fabrication_outputs().unwrap();
    let changed: Vec<_> = before_silk.iter().zip(&after_silk).filter(|(a, b)| a.contents != b.contents).map(|(_, b)| b.name.as_str()).collect();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(changed[0].ends_with(SILK_TOP_FILE.0));
    let silk = read_gerber(&after_silk, SILK_TOP_FILE);
    assert_eq!(
        silk.arcs,
        vec![ReadArc {
            start: pt(10_000_000, -5_000_000),
            end: pt(13_000_000, -8_000_000),
            center: pt(10_000_000, -8_000_000),
            clockwise: true,
            width: 150_000,
            function: Some("Material"),
        }]
    );

    // Open curved outline artwork is not a physical edge and must not affect any output.
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": outline_id,
            "points": [pt_json(2_000_000, 2_000_000), pt_json(5_000_000, 5_000_000)],
            "arcs": [{"edge": 0, "center": pt_json(2_000_000, 5_000_000), "direction": "clockwise"}],
            "closed": false,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    assert_eq!(view(&s).fabrication_outputs().unwrap(), after_silk);
}

/// Fabrication's `OutlineView` includes circular-arc extrema (matching `BoardView::outline_bounds`
/// transformed into the output frame) for 2-vertex circular outlines and D-shaped outlines, while
/// ignoring open curved outline drawings.
#[test]
fn outline_view_includes_circular_arc_extrema() {
    // 1. Two-vertex circular outline centered at (20 mm, 15 mm), r = 5 mm, with a non-zero origin.
    let mut s = blank_board();
    let layer = outline_layer(&s);
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": layer,
            "points": [pt_json(15_000_000, 15_000_000), pt_json(25_000_000, 15_000_000)],
            "arcs": [
                {"edge": 0, "center": pt_json(20_000_000, 15_000_000), "direction": "clockwise"},
                {"edge": 1, "center": pt_json(20_000_000, 15_000_000), "direction": "clockwise"},
            ],
            "closed": true,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let board = view(&s).target.board;
    s.apply(
        SET_PLACEMENT_ORIGIN,
        &json!({
            "board": board,
            "origin": {"kind": "point", "x_nm": 3_000_000, "y_nm": 22_000_000},
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();

    let fab = view(&s).fabrication().unwrap();
    let outline = fab.outline.as_ref().unwrap();
    // Board bounds are [15..25 mm] x [10..20 mm]; in output frame (x - 3 mm, 22 mm - y):
    // X = [12..22 mm], Y = [2..12 mm].
    assert_eq!(outline.min, pt(12_000_000, 2_000_000));
    assert_eq!(outline.max, pt(22_000_000, 12_000_000));
    assert_eq!((outline.width_nm, outline.height_nm), (10_000_000, 10_000_000));
    assert_eq!((outline.width_mm.as_str(), outline.height_mm.as_str()), ("10.00", "10.00"));
    let (board_min, board_max) = view(&s).outline_bounds().unwrap();
    let frame = fab.origin.frame();
    let (a, b) = (frame.to_output(board_min), frame.to_output(board_max));
    assert_eq!(outline.min, pt(a.x_nm.min(b.x_nm), a.y_nm.min(b.y_nm)));
    assert_eq!(outline.max, pt(a.x_nm.max(b.x_nm), a.y_nm.max(b.y_nm)));
    assert_eq!(s.execute(EXPORT_FABRICATION, &json!({"board": board})).unwrap()["fabrication"]["outline"], json!(outline));

    // 2. D-shaped outline: rectangle [0..20 mm] x [0..10 mm] with a CW semicircular bulge on the
    // right edge (center (20 mm, 5 mm), r = 5 mm -> rightmost edge at x = 25 mm), plus an open
    // curved outline farther out that must be excluded from OutlineView.
    let mut d = blank_board();
    let d_layer = outline_layer(&d);
    d.apply(
        ADD_DRAWING,
        &json!({
            "layer": d_layer,
            "points": [
                pt_json(0, 0),
                pt_json(20_000_000, 0),
                pt_json(20_000_000, 10_000_000),
                pt_json(0, 10_000_000),
            ],
            "arcs": [
                {"edge": 1, "center": pt_json(20_000_000, 5_000_000), "direction": "clockwise"},
            ],
            "closed": true,
            "expected_revision": d.revision(),
        }),
    )
    .unwrap();
    // Open curved outline reaching x = 60 mm must not widen the board outline view.
    d.apply(
        ADD_DRAWING,
        &json!({
            "layer": d_layer,
            "points": [pt_json(50_000_000, 0), pt_json(50_000_000, 20_000_000)],
            "arcs": [{"edge": 0, "center": pt_json(50_000_000, 10_000_000), "direction": "clockwise"}],
            "closed": false,
            "expected_revision": d.revision(),
        }),
    )
    .unwrap();
    let d_fab = view(&d).fabrication().unwrap();
    let d_outline = d_fab.outline.as_ref().unwrap();
    // Board zero frame (Y up): X = [0..25 mm], Y = [-10..0 mm].
    assert_eq!(d_outline.min, pt(0, -10_000_000));
    assert_eq!(d_outline.max, pt(25_000_000, 0));
    assert_eq!((d_outline.width_nm, d_outline.height_nm), (25_000_000, 10_000_000));
    assert_eq!((d_outline.width_mm.as_str(), d_outline.height_mm.as_str()), ("25.00", "10.00"));
}
