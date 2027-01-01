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
    assert_eq!(try_read_gerber(&profile_text.replace("G75*\n", ""), OUTLINE_FILE.1, OUTLINE_FILE.2).unwrap_err(), "unsupported circular mode");

    let read = read_gerber(&outputs, OUTLINE_FILE);
    assert_eq!(read.strokes.len(), 4);
    assert!(read.objects.iter().all(|(function, _)| *function == Some("Profile")));
    assert_eq!(
        read.arcs,
        vec![
            ReadArc {
                start: pt(37_000_000, 0),
                end: pt(40_000_000, -3_000_000),
                center: pt(37_000_000, -3_000_000),
                clockwise: true,
                width: OUTLINE_NM,
            },
            ReadArc {
                start: pt(40_000_000, -17_000_000),
                end: pt(37_000_000, -20_000_000),
                center: pt(37_000_000, -17_000_000),
                clockwise: true,
                width: OUTLINE_NM,
            },
            ReadArc {
                start: pt(3_000_000, -20_000_000),
                end: pt(0, -17_000_000),
                center: pt(3_000_000, -17_000_000),
                clockwise: true,
                width: OUTLINE_NM,
            },
            ReadArc { start: pt(0, -3_000_000), end: pt(3_000_000, 0), center: pt(3_000_000, -3_000_000), clockwise: true, width: OUTLINE_NM },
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
    };
    assert_eq!(cutout, [cutout_arc(16_000_000, 24_000_000), cutout_arc(24_000_000, 16_000_000)]);

    let addressed = json!({"board": board});
    let exported = s.execute(EXPORT_FABRICATION, &addressed).unwrap();
    assert_eq!(exported["fabrication"]["files"], json!(shifted));
    assert_eq!(s.apply(EXPORT_FABRICATION, &addressed).unwrap(), revision);
    let capture = s.export_fabrication_archive(&addressed).unwrap();
    let mut expected_manifest = Manifest::from_outputs(&shifted, false);
    expected_manifest.origin_record = Some(view(&s).placement_origin().unwrap().record().unwrap());
    assert_eq!(capture.bytes(), Archive::with_manifest(&shifted, &expected_manifest).unwrap().bytes());
    assert_eq!(exported["fabrication"]["manifest"], embedded_manifest(&capture));
    let package = review::Package::read(capture.bytes()).unwrap();
    let layer = package.layers.iter().find(|layer| layer.role == review::LayerRole::Profile).unwrap();
    assert!(layer.marks.len() > read.arcs.len() + read.strokes.len(), "curves are drawn with display chords");
    let outline = &exported["fabrication"]["outline"];
    assert_eq!(outline["arcs"].as_object().unwrap().len(), 2);
    assert_eq!(outline["width_nm"], 40_000_000);
    assert_eq!(outline["height_nm"], 20_000_000);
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
    let fabrication = view(&s).fabrication().unwrap();
    assert!(file(&fabrication.files, OUTLINE_FILE.0).contains("G75*"));
    let circle = fabrication.outline.unwrap();
    assert_eq!((circle.width_nm, circle.height_nm), (10_000_000, 10_000_000));
    assert_eq!(circle.arcs[&0][0].center, pt(15_000_000, -10_000_000));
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
            },
            ReadArc {
                start: pt(5_000_000, -10_000_000),
                end: pt(13_000_000, -6_000_000),
                center: pt(10_000_000, -10_000_000),
                clockwise: true,
                width: OUTLINE_NM,
            },
        ]
    );

    // At this radius both drawings pass the 1 nm radial tolerance. Only their plotted chord differs.
    let id = view(&s).drawings()[0].id;
    let set_chord = |s: &mut Session, chord_nm: i64| {
        s.apply(
            SET_DRAWING,
            &json!({
                "drawing": id,
                "points": [pt_json(5_000_000, 0), pt_json(5_000_000, chord_nm), pt_json(0, 5_000_000)],
                "arcs": [{"edge": 0, "center": pt_json(0, 0), "direction": "clockwise"}],
                "closed": true,
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
    };
    set_chord(&mut s, 2_000);
    let accepted_documents = encode_documents(s.snapshot().unwrap()).unwrap();
    let accepted_profile = view(&s).fabrication_outputs().unwrap();
    let boundary = read_gerber(&accepted_profile, OUTLINE_FILE);
    assert_eq!(boundary.arcs.len(), 1);
    assert_eq!((boundary.arcs[0].start, boundary.arcs[0].end), (pt(5_000_000, 0), pt(5_000_000, -2_000)));

    set_chord(&mut s, 1_999);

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

    // A refused export must not consume the drawing edit or insert another Undo entry.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), accepted_documents);
    assert_eq!(view(&s).fabrication_outputs().unwrap(), accepted_profile);
}

/// An omitted arc beyond both lower-left limits must not shift the shared output frame.
#[test]
fn outline_lower_left_ignores_open_arcs_outside_the_profile() {
    let mut s = blank_board();
    outline(&mut s);
    let board = s.project().unwrap().board_target().unwrap().board;
    s.apply(SET_PLACEMENT_ORIGIN, &json!({"board":board,"expected_revision":s.revision(),"origin":{"kind":"outline_lower_left"}})).unwrap();
    let before = view(&s).fabrication().unwrap();
    let layer = outline_layer(&s);
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": layer,
            "points": [pt_json(-20_000_000, 40_000_000), pt_json(-17_000_000, 43_000_000)],
            "arcs": [{"edge": 0, "center": pt_json(-20_000_000, 43_000_000), "direction": "clockwise"}],
            "closed": false,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let after = view(&s).fabrication().unwrap();
    assert_eq!(after.origin.at, pt(-5_000_000, 35_000_000));
    assert!(file(&after.files, OUTLINE_FILE.0).contains("X0Y0D01*"));
    assert_eq!(after.files, before.files);
}

#[test]
fn straight_open_path_can_be_excluded_or_its_legacy_origin_reproduced() {
    let mut s = blank_board();
    outline(&mut s);
    let board = view(&s).target.board;
    let layer = outline_layer(&s);
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": layer,
            "points": [pt_json(-20_000_000, 40_000_000), pt_json(-17_000_000, 43_000_000)],
            "closed": false,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    s.apply(SET_PLACEMENT_ORIGIN, &json!({"board":board,"expected_revision":s.revision(),"origin":{"kind":"outline_lower_left"}})).unwrap();
    add_assembly_resistor(&mut s, 0, pt(7_000_000, 9_000_000), 0);

    // Older exports measured the raw drawing bounds, including the omitted line.
    let (min, max) = view(&s).outline_bounds().unwrap();
    assert_eq!(pt(min.x_nm, max.y_nm), pt(-20_000_000, 43_000_000));
    let legacy = json!({"configuration": {
        "board": board, "name": "Profile", "units": "mm", "file_stem": "legacy", "gerber_layers": [layer], "drill": true,
        "origin": {"kind": "point", "x_nm": min.x_nm, "y_nm": max.y_nm},
    }});
    for (params, at, placement) in [
        (json!({}), pt_json(-5_000_000, 35_000_000), ",12.0000,26.0000,0,top,"),
        (legacy, pt_json(-20_000_000, 43_000_000), ",27.0000,34.0000,0,top,"),
    ] {
        let fab = s.execute(EXPORT_FABRICATION, &params).unwrap();
        let assembly = s.execute(crate::EXPORT_ASSEMBLY, &params).unwrap();
        assert_eq!(fab["fabrication"]["origin"]["at"], at);
        assert_eq!(assembly["assembly"]["origin"]["at"], at);
        let files: Vec<Output> = serde_json::from_value(assembly["assembly"]["files"].clone()).unwrap();
        assert!(file(&files, "-Placement.csv").contains(placement));
    }
}

fn two_profile_board() -> (Session, Value) {
    let mut s = blank_board();
    outline(&mut s);
    let selected = outline_layer(&s);
    let other = Uuid::from_u128(0x456);
    let mut setup = s.inspect()["project"]["board"]["setup"].clone();
    let layers = setup["layers"].as_array_mut().unwrap();
    let mut extra = layers.iter().find(|layer| layer["id"] == json!(selected)).unwrap().clone();
    extra["id"] = json!(other);
    extra["name"] = json!("Alternate outline");
    layers.push(extra);
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
    let center = pt_json(-20_000_000, 40_000_000);
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": other,
            "points": [pt_json(-24_000_000, 40_000_000), pt_json(-16_000_000, 40_000_000)],
            "arcs": [
                {"edge": 0, "center": center, "direction": "clockwise"},
                {"edge": 1, "center": center, "direction": "clockwise"},
            ],
            "closed": true,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let board = view(&s).target.board;
    let anchor = json!({"kind":"outline_lower_left"});
    s.apply(SET_PLACEMENT_ORIGIN, &json!({"board":board,"expected_revision":s.revision(),"origin":anchor})).unwrap();
    let saved = view(&s).placement_origin().unwrap();
    assert_eq!(saved.at, pt(-24_000_000, 44_000_000));
    let content = json!({"board":board,"name":"Profile","units":"mm","file_stem":"selected","gerber_layers":[selected],"drill":true});
    (s, content)
}

#[test]
fn placement_registers_with_the_selected_gerber_profile() {
    let (mut s, mut content) = two_profile_board();
    add_assembly_resistor(&mut s, 0, pt(7_000_000, 9_000_000), 0);
    content["assembly_layers"] = json!(true);
    let params = json!({"configuration":content});
    let gerbers = s.export_fabrication(&params).unwrap();
    assert!(file(&gerbers, OUTLINE_FILE.0).contains("X0Y0D01*"));
    assert!(file(&gerbers, "-Assembly_Top.gbr").contains("X12000000Y26000000D03*"));
    let report = s.execute(crate::EXPORT_ASSEMBLY, &params).unwrap();
    assert_eq!(report["assembly"]["origin"]["at"], pt_json(-5_000_000, 35_000_000));
    let files: Vec<Output> = serde_json::from_value(report["assembly"]["files"].clone()).unwrap();
    assert!(file(&files, "-Placement.csv").contains(",12.0000,26.0000,0,top,"));
    let default = s.export_assembly(&json!({})).unwrap();
    assert!(file(&default, "-Placement.csv").contains(",31.0000,35.0000,0,top,"));
}

/// A saved recipe's placement file uses the same origin as its Gerber run: measured against the
/// profile layers the recipe selects, or the board-wide profile when it selects none. A recipe
/// and an inline configuration together are refused.
#[test]
fn recipe_placement_registers_with_its_selected_gerber_profile() {
    let (mut s, mut content) = two_profile_board();
    add_assembly_resistor(&mut s, 0, pt(7_000_000, 9_000_000), 0);
    let saved = view(&s).placement_origin().unwrap();
    let recipe = Uuid::from_u128(0x124);
    let selected = content["gerber_layers"].clone();
    let none = json!([]);
    let lower_left = json!({"kind":"outline_lower_left"});
    let registered = (pt(-5_000_000, 35_000_000), ",12.0000,26.0000,0,top,");
    let board_wide = (saved.at, ",31.0000,35.0000,0,top,");
    for (origin, layers, source, (at, placement)) in [
        (None, &selected, saved.source, registered),
        (Some(&lower_left), &selected, OriginSource::Recipe { recipe }, registered),
        (Some(&lower_left), &none, OriginSource::Recipe { recipe }, board_wide),
    ] {
        match origin {
            Some(anchor) => content["origin"] = anchor.clone(),
            None => assert!(content.get("origin").is_none()),
        }
        content["gerber_layers"] = layers.clone();
        s.apply(crate::board::output_recipe::SET_OUTPUT_RECIPE, &json!({"recipe":recipe,"expected_revision":s.revision(),"content":content}))
            .unwrap();
        let run = s.capture_fabrication_run(recipe, s.revision(), None).unwrap().generate().unwrap();
        let frame = run.record().origin;
        assert_eq!((frame.source, frame.at), (source, at));
        let report = s.execute(crate::EXPORT_ASSEMBLY, &json!({"recipe":recipe})).unwrap();
        assert_eq!(report["assembly"]["origin"], json!(frame));
        let files: Vec<Output> = serde_json::from_value(report["assembly"]["files"].clone()).unwrap();
        assert!(file(&files, "-Placement.csv").contains(placement), "{}", file(&files, "-Placement.csv"));
    }

    let before = (s.revision(), encode_documents(s.snapshot().unwrap()).unwrap());
    for dry_run in [false, true] {
        let both = json!({"recipe":recipe,"configuration":content,"dry_run":dry_run});
        let refused = s.execute(crate::EXPORT_ASSEMBLY, &both);
        assert!(matches!(&refused, Err(crate::CommandError::InvalidParams(message)) if message.contains("not both")), "{refused:?}");
    }
    let direct = s.export_assembly(&json!({"recipe":recipe,"configuration":content}));
    assert!(matches!(direct, Err(crate::CommandError::InvalidParams(_))));
    assert_eq!((s.revision(), encode_documents(s.snapshot().unwrap()).unwrap()), before);
}

#[test]
fn outline_lower_left_uses_only_the_recipe_profile_layers() {
    let (mut s, mut content) = two_profile_board();
    let saved = view(&s).placement_origin().unwrap();
    let anchor = json!({"kind":"outline_lower_left"});
    let recipe = Uuid::from_u128(0x123);
    let mut run = |content: &Value| {
        s.apply(crate::board::output_recipe::SET_OUTPUT_RECIPE, &json!({"recipe":recipe,"expected_revision":s.revision(),"content":content}))
            .unwrap();
        s.capture_fabrication_run(recipe, s.revision(), None).unwrap().generate().unwrap()
    };
    for source in [saved.source, OriginSource::Recipe { recipe }] {
        let output = run(&content);
        let origin = output.record().origin;
        assert_eq!(origin.source, source);
        assert_eq!(origin.at, pt(-5_000_000, 35_000_000));
        assert!(file(output.files(), OUTLINE_FILE.0).contains("X0Y0D01*"));
        let frame = format!("TF.SameCoordinates,{}", same_coordinates_id(origin));
        assert!(output.files().iter().all(|file| file.contents.contains(&frame)));
        content["origin"] = anchor.clone();
    }
    content["gerber_layers"] = json!([]);
    assert_eq!(run(&content).record().origin.at, saved.at);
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
            "points": [pt_json(10_000_000, 5_000_000), pt_json(13_000_000, 8_000_000), pt_json(13_000_000, 9_000_000)],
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
        }]
    );
    assert_eq!(silk.objects[0].0, Some("Material"));

    // IPC-2581 consumes the same two edges, not a chord or the copper track aperture function.
    let mut plots = Vec::new();
    view(&s).plotted_fabrication(Selection::default(), Build::default(), Some(&mut plots)).unwrap();
    let top = plots.iter().find(|plot| plot.surface == plot::Surface::Silkscreen(Side::Front)).unwrap();
    assert_eq!(top.items.len(), 2);
    assert!(top.items.iter().all(|item| item.function == Some(ApertureFunction::Material)));
    let arc = &silk.arcs[0];
    let expected = plot::Ink::Arc { ends: [arc.start, arc.end], center: arc.center, clockwise: arc.clockwise, width_nm: arc.width };
    assert!(top.items[0].ink == expected);
    let line = plot::Ink::Stroke { points: vec![arc.end, pt(13_000_000, -9_000_000)], width_nm: arc.width };
    assert!(top.items[1].ink == line);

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

/// A silkscreen circle, drawn as two semicircles, exports as two exact G02 arcs on its own Gerber
/// file, and no other fabrication file changes.
#[test]
fn silkscreen_circle_exports_two_true_arcs() {
    let mut s = blank_board();
    outline(&mut s);
    let silk = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(Side::Front)).unwrap().id;
    let before = view(&s).fabrication_outputs().unwrap();
    let arcs = [0, 1].map(|edge| json!({"edge": edge, "center": pt_json(10_000_000, 8_000_000), "direction": "clockwise"}));
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": silk,
            "points": [pt_json(13_000_000, 8_000_000), pt_json(7_000_000, 8_000_000)],
            "arcs": arcs,
            "closed": true,
            "stroke_nm": 250_000,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let after = view(&s).fabrication_outputs().unwrap();
    assert_eq!(before.len(), after.len());
    let changed: Vec<_> = before.iter().zip(&after).filter(|(a, b)| a.contents != b.contents).map(|(_, b)| b.name.as_str()).collect();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(changed[0].ends_with(SILK_TOP_FILE.0));
    let half = |start, end| ReadArc { start, end, center: pt(10_000_000, -8_000_000), clockwise: true, width: 250_000 };
    let (right, left) = (pt(13_000_000, -8_000_000), pt(7_000_000, -8_000_000));
    assert_eq!(read_gerber(&after, SILK_TOP_FILE).arcs, [half(right, left), half(left, right)]);
}
