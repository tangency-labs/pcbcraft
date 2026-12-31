//! IDF 3.0 export of command-built boards, without fixture files.
use super::*;
use crate::{
    ADD_DRAWING, ASSIGN_FOOTPRINT, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM,
    board::{
        definition::{Artwork, CURRENT_FORMAT, CircularNpth, FootprintDefinition, GraphicPurpose, Source, basic_components},
        footprint_rule_area::{Restriction, RuleArea},
        padstack::CopperSelector,
        setup::LayerPurpose,
        track::tests::view,
    },
    library_graphics::{Fill, Geometry, Graphic},
};
use serde_json::json;
use std::sync::Arc;

/// A point in nanometres.
fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Millimetres to nanometres.
const MM: i64 = 1_000_000;

/// A resistor-0402 copy with one closed courtyard polyline that is off-centre in both axes, so a
/// wrong flip or turn moves it. `band` records its height band; `extras` adds holes and areas.
fn definition(id: &str, band: Option<(i64, i64)>, extras: bool) -> FootprintDefinition {
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.library = "idf-export".into();
    definition.id = id.into();
    definition.revision = 1;
    definition.name = format!("{id} body");
    definition.source = Source { kind: "original".into(), reference: "Original IDF geometry".into(), locator: "Command-built test fixture".into() };
    definition.graphics.clear();
    definition.silkscreen.clear();
    let courtyard = Geometry::Polyline { points: vec![p(-MM, -MM / 2), p(2 * MM, -MM / 2), p(2 * MM, MM), p(-MM, MM)], closed: true };
    let mut artwork = Artwork::new(GraphicPurpose::Courtyard, Graphic { geometry: courtyard, stroke_nm: 50_000, fill: Fill::None });
    if let Some((min, max)) = band {
        artwork.height_min_nm = Some(min);
        artwork.height_max_nm = Some(max);
    }
    definition.artwork = vec![artwork];
    if extras {
        definition.non_plated_holes = vec![CircularNpth { center: p(0, 3 * MM), diameter_nm: MM, machining: Vec::new(), finished_hole: None }];
        definition.rule_areas = vec![RuleArea {
            id: "keep".into(),
            name: None,
            boundary: vec![p(3 * MM, -MM), p(4 * MM, -MM), p(4 * MM, MM), p(3 * MM, MM)],
            holes: Vec::new(),
            layers: vec![CopperSelector::Mounting],
            disallow: vec![Restriction::Tracks, Restriction::Vias, Restriction::Footprints],
            allow_pad_nets: Vec::new(),
        }];
    }
    definition.format = CURRENT_FORMAT.into();
    definition.validate().unwrap();
    definition
}

/// Apply one fixture edit through the ordinary revision-checked command path.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Record a finished board thickness of 1.6 mm through the board setup command.
fn finished_thickness(session: &mut Session) {
    let mut setup = session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    apply(session, crate::SET_BOARD_SETUP, json!({"setup":setup}));
}

/// Where each part goes: (x mm, y mm, rotation, bottom). The first six use the "tall" part with
/// a recorded height band; the last uses the "flat" part, whose courtyard has no height.
const POSES: [(i64, i64, u16, bool); 7] =
    [(10, 10, 0, false), (20, 10, 90, false), (45, 10, 45, false), (10, 30, 0, true), (45, 30, 90, true), (52, 20, 45, true), (5, 20, 0, false)];

/// A two-layer board 60 x 40 mm with a 10 x 10 mm cutout, one via, six "tall" parts on both
/// sides at 0, 90 and 45 degrees and one "flat" part without a height.
fn board() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    finished_thickness(&mut s);
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let rect = |x0: i64, y0: i64, x1: i64, y1: i64| json!([{"x_nm":x0*MM,"y_nm":y0*MM},{"x_nm":x1*MM,"y_nm":y0*MM},{"x_nm":x1*MM,"y_nm":y1*MM},{"x_nm":x0*MM,"y_nm":y1*MM}]);
    apply(&mut s, ADD_DRAWING, json!({"layer":layer,"points":rect(0, 0, 60, 40),"closed":true}));
    apply(&mut s, ADD_DRAWING, json!({"layer":layer,"points":rect(25, 15, 35, 25),"closed":true}));
    apply(&mut s, crate::ADD_VIA, json!({"at":{"x_nm":5*MM,"y_nm":35*MM}}));
    let tall = definition("tall", Some((MM / 5, 7 * MM / 5)), false);
    let flat = definition("flat", None, true);
    for (index, (x, y, rotation, bottom)) in POSES.into_iter().enumerate() {
        add_part(&mut s, if index < 6 { &tall } else { &flat }, (x, y, rotation, bottom));
    }
    s
}

/// Seed `definition`, then place one new resistor with it at `(x mm, y mm, rotation, bottom)`
/// through the assignment, placement and transform commands.
fn add_part(s: &mut Session, definition: &FootprintDefinition, (x, y, rotation, bottom): (i64, i64, u16, bool)) {
    let index = s.project().unwrap().symbols().len() as i64;
    apply(s, PLACE_RESISTOR, json!({"x_nm":index * 10 * MM,"y_nm":-50 * MM}));
    let component = format!("component-{}", s.project().unwrap().symbols().last().unwrap().component);
    // Assignment keeps only used definitions, so each one is seeded just before it is assigned.
    let mut project = s.project().unwrap().clone();
    Arc::make_mut(&mut project.board).definitions.insert(definition.key(), Arc::new(definition.clone()));
    s.open_snapshot(Arc::new(project));
    apply(
        s,
        ASSIGN_FOOTPRINT,
        json!({"component":component,"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
    );
    apply(s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":x * MM,"y_nm":y * MM}));
    let footprint = view(s).footprints().last().unwrap().id;
    apply(
        s,
        SET_FOOTPRINT_TRANSFORM,
        json!({"footprint":footprint,"x_nm":x * MM,"y_nm":y * MM,"rotation":rotation,"side":if bottom {"back"} else {"front"}}),
    );
}

/// Run the export through the shared command and return the reply's `idf` object.
fn export(session: &mut Session) -> Value {
    session.execute(EXPORT_IDF, &json!({})).unwrap()["idf"].clone()
}

/// The text of the written file whose name ends with `suffix`.
fn file(report: &Value, suffix: &str) -> String {
    let files = report["files"].as_array().unwrap();
    files.iter().find(|file| file["name"].as_str().unwrap().ends_with(suffix)).unwrap()["contents"].as_str().unwrap().to_owned()
}

/// The records of every section named `keyword`, without the keyword and end lines.
fn sections<'a>(text: &'a str, keyword: &str) -> Vec<Vec<&'a str>> {
    let mut found = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    for line in text.lines() {
        if line.split_whitespace().next() == Some(keyword) {
            current = Some(vec![line]);
        } else if line == format!(".END_{}", &keyword[1..]) {
            found.extend(current.take());
        } else if let Some(records) = current.as_mut() {
            records.push(line);
        }
    }
    found
}

/// The first section named `keyword`.
fn section<'a>(text: &'a str, keyword: &str) -> Vec<&'a str> {
    sections(text, keyword).into_iter().next().unwrap_or_else(|| panic!("no {keyword} in\n{text}"))
}

/// Parse a loop's point records into (label, x mm, y mm).
fn loop_points(records: &[&str]) -> Vec<(u32, f64, f64)> {
    records
        .iter()
        .map(|record| {
            let fields: Vec<_> = record.split_whitespace().collect();
            assert_eq!(fields.len(), 4, "{record}");
            assert_eq!(fields[3], "0", "straight edges only: {record}");
            (fields[0].parse().unwrap(), fields[1].parse().unwrap(), fields[2].parse().unwrap())
        })
        .collect()
}

/// Twice the signed area of a closed loop given with its first point repeated (positive is
/// counterclockwise with Y up).
fn doubled_area(points: &[(f64, f64)]) -> f64 {
    points.windows(2).map(|pair| pair[0].0 * pair[1].1 - pair[1].0 * pair[0].1).sum()
}

/// The board file has the header in millimetres, the outline and its cutout as closed loops in
/// the specified winding with Y up from the placement origin, and the board thickness.
#[test]
fn board_file_writes_header_outline_and_cutout_in_millimetres() {
    let mut s = board();
    let report = export(&mut s);
    let name = report["files"][0]["name"].as_str().unwrap();
    assert!(name.ends_with(".emn"), "{name}");
    assert!(report["files"][1]["name"].as_str().unwrap().ends_with(".emp"));
    let emn = file(&report, ".emn");
    let header = section(&emn, ".HEADER");
    assert_eq!(header[1], format!("BOARD_FILE 3.0 \"PCBcraft\" {DATE} 1"));
    assert!(header[2].ends_with(" MM"), "{}", header[2]);
    assert_eq!(emn.lines().next(), Some(".HEADER"));
    assert_eq!(emn.lines().last(), Some(".END_PLACEMENT"));
    assert_eq!(report["units"], "mm");

    let outline = section(&emn, ".BOARD_OUTLINE");
    assert_eq!(outline[0], ".BOARD_OUTLINE ECAD");
    assert_eq!(outline[1], "1.6", "finished thickness");
    let points = loop_points(&outline[2..]);
    let ring = |label: u32| points.iter().filter(|(l, _, _)| *l == label).map(|&(_, x, y)| (x, y)).collect::<Vec<_>>();
    let (outer, cutout) = (ring(0), ring(1));
    assert_eq!(points.len(), outer.len() + cutout.len(), "only one cutout");
    assert_eq!((outer.len(), cutout.len()), (5, 5), "four corners each, first point repeated");
    assert_eq!(outer.first(), outer.last());
    assert_eq!(cutout.first(), cutout.last());
    assert!(doubled_area(&outer) > 0.0, "outline is counterclockwise");
    assert!(doubled_area(&cutout) < 0.0, "cutout is clockwise");
    // Board zero is the origin; board Y grows downward, so Y is negated.
    let bounds = |ring: &[(f64, f64)]| {
        let xs = ring.iter().map(|p| p.0);
        let ys = ring.iter().map(|p| p.1);
        [xs.clone().fold(f64::MAX, f64::min), ys.clone().fold(f64::MAX, f64::min), xs.fold(f64::MIN, f64::max), ys.fold(f64::MIN, f64::max)]
    };
    assert_eq!(bounds(&outer), [0.0, -40.0, 60.0, 0.0]);
    assert_eq!(bounds(&cutout), [25.0, -25.0, 35.0, -15.0]);
}

/// Placements follow the IDF rule: top parts keep the board's counterclockwise rotation; a
/// bottom part is flipped about its local Y axis and then turned counterclockwise in its own
/// flipped frame, which is clockwise seen from the top, so its angle is 360 minus the board's.
/// The courtyard band's lower bound is the mounting offset and its thickness the height.
#[test]
fn placements_write_side_rotation_offset_and_position() {
    let mut s = board();
    let report = export(&mut s);
    let emn = file(&report, ".emn");
    let placement = section(&emn, ".PLACEMENT");
    let references: Vec<String> = view(&s).footprints().map(|footprint| footprint.reference.to_string()).collect();
    assert_eq!(placement.len(), 1 + 2 * 6, "six placed parts; the part without a height is left out:\n{emn}");
    for (index, (x, y, rotation, bottom)) in POSES.into_iter().take(6).enumerate() {
        let at = placement.iter().position(|record| record.split_whitespace().last() == Some(references[index].as_str())).unwrap();
        assert_eq!(placement[at], format!("\"tall body\" idf-export/tall@1 {}", references[index]));
        let angle = if bottom { (360 - rotation) % 360 } else { rotation };
        let side = if bottom { "BOTTOM" } else { "TOP" };
        assert_eq!(placement[at + 1], format!("{x}.0 {}.0 0.2 {angle}.0 {side} PLACED", -y), "{}", references[index]);
    }
    assert!(!placement.iter().any(|record| record.contains(references[6].as_str())));
}

/// The library file holds one electrical entry for the shared part: its courtyard in local
/// coordinates with Y up, counterclockwise and closed, and the height above its mounting offset.
#[test]
fn library_file_writes_each_part_outline_and_height_once() {
    let mut s = board();
    let report = export(&mut s);
    let emp = file(&report, ".emp");
    let header = section(&emp, ".HEADER");
    assert_eq!(header, vec![".HEADER", &format!("LIBRARY_FILE 3.0 \"PCBcraft\" {DATE} 1")]);
    let parts = sections(&emp, ".ELECTRICAL");
    assert_eq!(parts.len(), 1, "{emp}");
    assert_eq!(parts[0][1], "\"tall body\" idf-export/tall@1 MM 1.2");
    let outline: Vec<_> = loop_points(&parts[0][2..]).into_iter().map(|(label, x, y)| (label, (x, y))).collect();
    assert!(outline.iter().all(|(label, _)| *label == 0));
    let ring: Vec<_> = outline.into_iter().map(|(_, point)| point).collect();
    assert_eq!(ring.first(), ring.last());
    assert!(doubled_area(&ring) > 0.0);
    let mut corners = ring[1..].to_vec();
    corners.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(corners, vec![(-1.0, -1.0), (-1.0, 0.5), (2.0, -1.0), (2.0, 0.5)]);
}

/// Placing each library outline by the specification's own steps (move to X, Y; flip about the
/// local Y axis on the bottom; turn counterclockwise in the part's frame) lands on the board's
/// courtyard, seen from the top with Y up, for every side and angle.
#[test]
fn placed_library_outlines_match_the_board_courtyards() {
    let mut s = board();
    let report = export(&mut s);
    let (emn, emp) = (file(&report, ".emn"), file(&report, ".emp"));
    let local: Vec<(f64, f64)> = loop_points(&sections(&emp, ".ELECTRICAL")[0][2..]).into_iter().skip(1).map(|(_, x, y)| (x, y)).collect();
    let placement = section(&emn, ".PLACEMENT");
    let board = view(&s);
    for footprint in board.footprints().take(6) {
        let at = placement.iter().position(|record| record.split_whitespace().last() == Some(&*footprint.reference)).unwrap();
        let fields: Vec<f64> = placement[at + 1].split_whitespace().take(4).map(|field| field.parse().unwrap()).collect();
        let bottom = placement[at + 1].contains("BOTTOM");
        let (sin, cos) = fields[3].to_radians().sin_cos();
        let mut placed: Vec<(i64, i64)> = local
            .iter()
            .map(|&(x, y)| {
                let (x, y) = (x * cos - y * sin, x * sin + y * cos);
                let x = if bottom { -x } else { x };
                (((fields[0] + x) * 1e6).round() as i64, ((fields[1] + y) * 1e6).round() as i64)
            })
            .collect();
        let courtyard = footprint.graphics.iter().find(|graphic| graphic.purpose == GraphicPurpose::Courtyard).unwrap();
        let mut expected: Vec<(i64, i64)> = courtyard.points[..4].iter().map(|point| (point.x_nm, -point.y_nm)).collect();
        placed.sort();
        expected.sort();
        for (a, b) in placed.iter().zip(&expected) {
            assert!((a.0 - b.0).abs() <= 2 && (a.1 - b.1).abs() <= 2, "{}: {placed:?} vs {expected:?}", footprint.reference);
        }
    }
}

/// A part whose courtyard records no height is listed by reference and left out of both files,
/// so no height is invented; its holes and keepouts still belong to the board.
#[test]
fn a_part_without_height_is_listed_not_invented() {
    let mut s = board();
    let report = export(&mut s);
    let flat = view(&s).footprints().nth(6).unwrap();
    let listed: Vec<_> = report["findings"].as_array().unwrap().iter().filter(|finding| finding["kind"] == "no_height").collect();
    assert_eq!(listed.len(), 1, "{report:#}");
    assert_eq!(listed[0]["reference"], json!(&*flat.reference));
    assert_eq!(listed[0]["footprint"], json!(flat.id));
    assert!(!file(&report, ".emp").contains("flat"));
    assert_eq!(report["counts"]["placements"], 6);
    assert_eq!(report["counts"]["without_height"], 1);
}

/// Drilled holes list the via and the footprint's non-plated hole with their owners; the
/// footprint rule area becomes a route, via and placement keepout on its mounting side.
#[test]
fn holes_and_keepouts_are_written() {
    let mut s = board();
    let report = export(&mut s);
    let emn = file(&report, ".emn");
    let flat = view(&s).footprints().nth(6).unwrap();
    let via_drill = view(&s).vias()[0].drill_nm;
    let holes = section(&emn, ".DRILLED_HOLES");
    assert!(holes.contains(&format!("{} 5.0 -35.0 PTH BOARD VIA ECAD", mm(via_drill)).as_str()), "{holes:#?}");
    assert!(holes.contains(&format!("1.0 5.0 -23.0 NPTH {} MTG ECAD", flat.reference).as_str()), "{holes:#?}");

    let route = section(&emn, ".ROUTE_KEEPOUT");
    assert_eq!(route[..2], [".ROUTE_KEEPOUT ECAD", "TOP"]);
    let ring: Vec<_> = loop_points(&route[2..]).into_iter().map(|(_, x, y)| (x, y)).collect();
    assert!(doubled_area(&ring) > 0.0);
    let mut corners = ring[1..].to_vec();
    corners.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(corners, vec![(8.0, -21.0), (8.0, -19.0), (9.0, -21.0), (9.0, -19.0)]);
    assert_eq!(section(&emn, ".VIA_KEEPOUT")[0], ".VIA_KEEPOUT ECAD");
    assert_eq!(section(&emn, ".PLACE_KEEPOUT")[..2], [".PLACE_KEEPOUT ECAD", "TOP 0.0"]);
}

/// What IDF cannot carry is reported: a part with several courtyard outlines is written as
/// their bounding rectangle, a part without a courtyard is left out, and a closed contour
/// outside the outline is not written as a cutout. A keepout on a bottom part names the bottom.
#[test]
fn content_idf_cannot_carry_is_reported() {
    let mut s = board();
    let flat = view(&s).footprints().nth(6).unwrap().id;
    apply(&mut s, SET_FOOTPRINT_TRANSFORM, json!({"footprint":flat,"x_nm":5 * MM,"y_nm":20 * MM,"rotation":0,"side":"back"}));
    let mut boxed = definition("boxed", Some((0, MM)), false);
    let rect = crate::board::definition::GraphicRect {
        purpose: GraphicPurpose::Courtyard,
        center: p(0, 0),
        width_nm: 6 * MM,
        height_nm: 2 * MM,
        rotation: 90,
        height_min_nm: None,
        height_max_nm: Some(2 * MM),
    };
    boxed.graphics = vec![rect];
    boxed.validate().unwrap();
    add_part(&mut s, &boxed, (30, 35, 0, false));
    let mut bare = definition("bare", None, false);
    bare.artwork.clear();
    add_part(&mut s, &bare, (40, 35, 0, false));
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let piece = json!([{"x_nm":70*MM,"y_nm":0},{"x_nm":80*MM,"y_nm":0},{"x_nm":80*MM,"y_nm":10*MM},{"x_nm":70*MM,"y_nm":10*MM}]);
    apply(&mut s, ADD_DRAWING, json!({"layer":layer,"points":piece,"closed":true}));

    let report = export(&mut s);
    let kinds: Vec<_> = report["findings"].as_array().unwrap().iter().map(|finding| finding["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["outline_piece", "via_keepout_layers", "no_height", "courtyard_bounds", "no_courtyard"], "{report:#}");
    let references: Vec<String> = view(&s).footprints().map(|footprint| footprint.reference.to_string()).collect();
    assert_eq!(report["findings"][4]["reference"], json!(references[8]));
    let emp = file(&report, ".emp");
    let boxed = sections(&emp, ".ELECTRICAL").into_iter().find(|part| part[1].starts_with("\"boxed body\"")).unwrap();
    // The 6 x 2 mm rectangle turned 90 degrees spans 2 x 6 mm; with the polyline (-1..2, -0.5..1
    // board Y down) the bounds are -1..2 by -3..3, with Y up. The band reaches 2 mm.
    assert_eq!(boxed[1], "\"boxed body\" idf-export/boxed@1 MM 2.0");
    let mut corners: Vec<_> = loop_points(&boxed[2..]).into_iter().skip(1).map(|(_, x, y)| (x, y)).collect();
    corners.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(corners, vec![(-1.0, -3.0), (-1.0, 3.0), (2.0, -3.0), (2.0, 3.0)]);
    let emn = file(&report, ".emn");
    assert_eq!(loop_points(&section(&emn, ".BOARD_OUTLINE")[2..]).len(), 10, "outline and cutout only");
    assert_eq!(section(&emn, ".ROUTE_KEEPOUT")[1], "BOTTOM");
    assert_eq!(section(&emn, ".PLACE_KEEPOUT")[1], "BOTTOM 0.0");
}

/// The same board gives the same bytes, and the command edits nothing.
#[test]
fn export_is_deterministic_and_read_only() {
    let mut s = board();
    let revision = s.revision();
    let first = export(&mut s);
    assert_eq!(export(&mut s), first);
    assert_eq!(s.revision(), revision);
}

/// Without a known thickness or a closed Board Outline there is no board to describe, so the
/// export is refused rather than inventing either.
#[test]
fn a_board_without_thickness_or_closed_outline_is_refused() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let error = s.execute(EXPORT_IDF, &json!({})).unwrap_err();
    assert!(error.to_string().contains("thickness"), "{error}");
    finished_thickness(&mut s);
    let error = s.execute(EXPORT_IDF, &json!({})).unwrap_err();
    assert!(error.to_string().contains("closed Board Outline"), "{error}");
}

/// A closed contour that crosses the outline is neither the outline nor a cutout, even when its
/// first point lies inside, so the export is refused instead of writing loops that meet.
#[test]
fn a_contour_crossing_the_outline_is_refused() {
    let mut s = board();
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let crossing = json!([{"x_nm":55*MM,"y_nm":5*MM},{"x_nm":65*MM,"y_nm":5*MM},{"x_nm":65*MM,"y_nm":7*MM},{"x_nm":55*MM,"y_nm":7*MM}]);
    apply(&mut s, ADD_DRAWING, json!({"layer":layer,"points":crossing,"closed":true}));
    let error = s.execute(EXPORT_IDF, &json!({})).unwrap_err();
    assert!(error.to_string().contains("meet"), "{error}");
}

/// Pour and pad restrictions of footprint rule areas have no IDF keepout: they are counted in a
/// finding, and the supported restrictions of the same area are still written.
#[test]
fn unsupported_footprint_rule_area_restrictions_are_reported() {
    let mut s = board();
    let mut mixed = definition("mixed", Some((0, MM)), true);
    mixed.rule_areas[0].disallow = vec![Restriction::Pours, Restriction::Tracks];
    let mut pads = mixed.rule_areas[0].clone();
    pads.id = "pads".into();
    pads.disallow = vec![Restriction::Pads];
    mixed.rule_areas.push(pads);
    mixed.validate().unwrap();
    add_part(&mut s, &mixed, (30, 35, 0, false));
    let report = export(&mut s);
    let found: Vec<_> = report["findings"].as_array().unwrap().iter().filter(|finding| finding["kind"] == "keepout_restriction").collect();
    assert_eq!(found.len(), 1, "{report:#}");
    assert_eq!(found[0]["count"], 2);
    assert_eq!(sections(&file(&report, ".emn"), ".ROUTE_KEEPOUT").len(), 2, "the mixed area keeps its route keepout");
}

/// A legacy marker placement has no pinned library definition, so it has no outline or height:
/// it is listed by reference and left out, never skipped silently.
#[test]
fn a_placement_without_a_definition_is_listed() {
    let mut s = board();
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":-80 * MM}));
    let symbol = s.project().unwrap().symbols().last().unwrap().id().to_owned();
    apply(&mut s, crate::PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"generic-through-hole-2","pin_1_pad":1,"x_nm":15 * MM,"y_nm":35 * MM}));
    let report = export(&mut s);
    let legacy = view(&s).footprints().last().unwrap();
    assert!(view(&s).footprint_definition(&legacy.id).is_none());
    let listed: Vec<_> = report["findings"].as_array().unwrap().iter().filter(|finding| finding["kind"] == "no_definition").collect();
    assert_eq!(listed.len(), 1, "{report:#}");
    assert_eq!(listed[0]["reference"], json!(&*legacy.reference));
    assert_eq!(listed[0]["footprint"], json!(legacy.id));
}

/// A closed contour that crosses or touches itself has no inside to describe, so the export is
/// refused even when it is the only Board Outline drawing and nothing else can meet it.
#[test]
fn a_self_crossing_outline_is_refused() {
    let lopsided_bow_tie = [(0, 0), (40, 30), (40, 0), (0, 20)];
    let bow_tie = [(0, 0), (40, 30), (40, 0), (0, 30)];
    let corner_on_an_edge = [(0, 0), (40, 0), (40, 30), (20, 0), (0, 30)];
    for corners in [&bow_tie[..], &lopsided_bow_tie[..], &corner_on_an_edge[..]] {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
        finished_thickness(&mut s);
        let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let points: Vec<Value> = corners.iter().map(|(x, y)| json!({"x_nm":x*MM,"y_nm":y*MM})).collect();
        apply(&mut s, ADD_DRAWING, json!({"layer":layer,"points":points,"closed":true}));
        let error = s.execute(EXPORT_IDF, &json!({})).unwrap_err();
        assert!(error.to_string().contains("crosses or touches itself"), "{corners:?}: {error}");
    }
}

/// Arc edges cannot bring a self-crossing contour past the check: any curved Board Outline
/// drawing is refused before the contours are read.
#[test]
fn a_curved_self_crossing_outline_is_refused() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    finished_thickness(&mut s);
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let points: Vec<Value> = [(0, 0), (40, 30), (40, 0), (0, 20)].iter().map(|(x, y)| json!({"x_nm":x*MM,"y_nm":y*MM})).collect();
    let arcs = json!([{"edge":1,"center":{"x_nm":40*MM,"y_nm":15*MM},"direction":"clockwise"}]);
    apply(&mut s, ADD_DRAWING, json!({"layer":layer,"points":points,"arcs":arcs,"closed":true}));
    let error = s.execute(EXPORT_IDF, &json!({})).unwrap_err();
    assert!(error.to_string().contains("curved"), "{error}");
}

/// The findings of one kind in an export report.
fn findings_of<'a>(report: &'a Value, kind: &str) -> Vec<&'a Value> {
    report["findings"].as_array().unwrap().iter().filter(|finding| finding["kind"] == kind).collect()
}

/// An IDF drilled hole goes through the whole board, so a blind or buried via is left out and
/// counted in a finding, while a through via is still written.
#[test]
fn a_blind_via_is_listed_not_written_as_a_through_hole() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    finished_thickness(&mut s);
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let outline = json!([{"x_nm":0,"y_nm":0},{"x_nm":20*MM,"y_nm":0},{"x_nm":20*MM,"y_nm":20*MM},{"x_nm":0,"y_nm":20*MM}]);
    apply(&mut s, ADD_DRAWING, json!({"layer":layer,"points":outline,"closed":true}));
    let stack = crate::board::track::copper_stack(s.project().unwrap());
    apply(&mut s, crate::ADD_VIA, json!({"at":{"x_nm":5*MM,"y_nm":5*MM}}));
    apply(&mut s, crate::ADD_VIA, json!({"at":{"x_nm":10*MM,"y_nm":5*MM},"span":{"start":stack[0],"end":stack[1]}}));
    let report = export(&mut s);
    let emn = file(&report, ".emn");
    let holes = section(&emn, ".DRILLED_HOLES");
    assert_eq!(holes.iter().filter(|line| line.ends_with("PTH BOARD VIA ECAD")).count(), 1, "{holes:#?}");
    assert!(holes.iter().any(|line| line.contains(" 5.0 -5.0 PTH BOARD VIA")), "{holes:#?}");
    assert_eq!(report["counts"]["holes"], json!(1));
    let listed = findings_of(&report, "partial_via");
    assert_eq!(listed.len(), 1, "{report:#}");
    assert_eq!(listed[0]["count"], json!(1));
}

/// A counterbore or countersink has no IDF record: the pilot hole is still written and the
/// recess is counted in a finding.
#[test]
fn hole_machining_is_reported_and_the_pilot_hole_is_kept() {
    let mut s = board();
    let mut recessed = definition("recessed", None, true);
    recessed.non_plated_holes[0].machining = vec![crate::board::post_machining::Operation::Counterbore {
        side: crate::board::user_artwork::LocalSide::Mounting,
        diameter_nm: 2 * MM,
        depth_nm: MM / 2,
    }];
    recessed.validate().unwrap();
    add_part(&mut s, &recessed, (30, 35, 0, false));
    let report = export(&mut s);
    let part = view(&s).footprints().last().unwrap();
    let emn = file(&report, ".emn");
    let holes = section(&emn, ".DRILLED_HOLES");
    assert!(holes.contains(&format!("1.0 30.0 -38.0 NPTH {} MTG ECAD", part.reference).as_str()), "{holes:#?}");
    let listed = findings_of(&report, "hole_machining");
    assert_eq!(listed.len(), 1, "{report:#}");
    assert_eq!(listed[0]["count"], json!(1));
}

/// An IDF keepout has no net exception: a route keepout whose rule area lets a pad's net through
/// is still written for every net and counted in a finding. A named pad without a net lets
/// nothing through, so its keepout loses nothing and is not counted.
#[test]
fn a_pad_net_exception_of_a_keepout_is_reported() {
    // Three resistors on one footprint: pad 1 has a net on two of them and none on the third.
    let mut s = crate::board::track::tests::routed_fixture();
    finished_thickness(&mut s);
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let outline = json!([{"x_nm":-5*MM,"y_nm":-5*MM},{"x_nm":25*MM,"y_nm":-5*MM},{"x_nm":25*MM,"y_nm":35*MM},{"x_nm":-5*MM,"y_nm":35*MM}]);
    apply(&mut s, ADD_DRAWING, json!({"layer":layer,"points":outline,"closed":true}));
    assert!(findings_of(&export(&mut s), "keepout_net_exception").is_empty());
    let mut project = (*s.snapshot().unwrap()).clone();
    for definition in Arc::make_mut(&mut project.board).definitions.values_mut() {
        let definition = Arc::make_mut(definition);
        definition.rule_areas = vec![RuleArea {
            id: "shield".into(),
            name: None,
            boundary: vec![p(-2 * MM, 2 * MM), p(2 * MM, 2 * MM), p(2 * MM, 3 * MM), p(-2 * MM, 3 * MM)],
            holes: Vec::new(),
            layers: vec![CopperSelector::Mounting],
            disallow: vec![Restriction::Tracks, Restriction::Footprints],
            allow_pad_nets: vec!["1".into()],
        }];
        definition.format =
            crate::board::definition::write_format(&definition.pads, &definition.non_plated_holes, &definition.artwork, &definition.rule_areas)
                .into();
        definition.validate().unwrap();
    }
    s.open_snapshot(Arc::new(project));
    let report = export(&mut s);
    let emn = file(&report, ".emn");
    assert_eq!(sections(&emn, ".ROUTE_KEEPOUT").len(), 3, "{emn}");
    assert_eq!(sections(&emn, ".PLACE_KEEPOUT").len(), 3, "{emn}");
    let listed = findings_of(&report, "keepout_net_exception");
    assert_eq!(listed.len(), 1, "{report:#}");
    // The two route keepouts whose pad 1 has a net; the placement keepouts have no net.
    assert_eq!(listed[0]["count"], json!(2), "{report:#}");
}

/// An IDF via keepout names no layers, so one that covers only some copper layers is still
/// written, as a keepout for every via, and counted in a finding. One on every copper layer
/// loses nothing and is not counted.
#[test]
fn a_via_keepout_on_some_copper_layers_is_reported() {
    // The fixture's "flat" part forbids vias on its mounting layer only.
    let mut s = board();
    let listed = export(&mut s);
    let listed = findings_of(&listed, "via_keepout_layers");
    assert_eq!(listed.len(), 1, "{listed:#?}");
    assert_eq!(listed[0]["count"], json!(1));
    // Each widened keepout names its record among the via keepouts and its rule area.
    let name = |footprint: &str| format!("Footprint {} rule area keep", footprint.replacen("footprint-", "", 1));
    let flat = name(&view(&s).footprints().nth(6).unwrap().id);
    assert_eq!(listed[0]["keepouts"], json!([{"record":1,"area":flat}]), "{listed:#?}");
    let mut through = definition("through", None, true);
    through.rule_areas[0].layers = vec![CopperSelector::Mounting, CopperSelector::Opposite];
    through.rule_areas[0].disallow = vec![Restriction::Vias];
    through.validate().unwrap();
    add_part(&mut s, &through, (30, 35, 0, false));
    // A second widened keepout after an all-layer one: its record number skips the all-layer one.
    add_part(&mut s, &definition("flat", None, true), (40, 35, 0, false));
    let second = name(&view(&s).footprints().last().unwrap().id);
    let report = export(&mut s);
    assert_eq!(sections(&file(&report, ".emn"), ".VIA_KEEPOUT").len(), 3, "{report:#}");
    let listed = findings_of(&report, "via_keepout_layers");
    assert_eq!(listed[0]["count"], json!(2), "{report:#}");
    assert_eq!(listed[0]["keepouts"], json!([{"record":1,"area":flat},{"record":3,"area":second}]), "{report:#}");
}

/// A line that starts with `#` is an IDF comment, so a name that starts with `#` is quoted in
/// the placement and library records instead of being read as one.
#[test]
fn a_name_starting_with_a_hash_is_quoted() {
    let mut s = board();
    let mut hashed = definition("hashed", Some((0, MM)), false);
    hashed.name = "#body".into();
    hashed.validate().unwrap();
    add_part(&mut s, &hashed, (30, 35, 0, false));
    let report = export(&mut s);
    let (emn, emp) = (file(&report, ".emn"), file(&report, ".emp"));
    assert!(emn.lines().any(|line| line.starts_with("\"#body\" ")), "{emn}");
    assert!(emp.lines().any(|line| line.starts_with("\"#body\" ")), "{emp}");
    assert!(!emn.lines().chain(emp.lines()).any(|line| line.starts_with('#')), "{emn}{emp}");
}

/// A courtyard drawn as one closed path that crosses itself has no inside: the part is listed
/// in a finding and left out of both files instead of getting a meaningless outline.
#[test]
fn a_self_crossing_courtyard_is_listed_not_written() {
    let mut s = board();
    let mut crossed = definition("crossed", Some((0, MM)), false);
    crossed.artwork[0].graphic.geometry = Geometry::Polyline { points: vec![p(-MM, -MM), p(MM, MM), p(MM, -MM), p(-MM, MM)], closed: true };
    crossed.validate().unwrap();
    add_part(&mut s, &crossed, (30, 35, 0, false));
    // This one crosses itself but has a non-zero signed area, so only the edge check catches it.
    let mut folded = definition("folded", Some((0, MM)), false);
    let corners = vec![p(-2 * MM, -2 * MM), p(2 * MM, 2 * MM), p(2 * MM, -2 * MM), p(-2 * MM, MM)];
    folded.artwork[0].graphic.geometry = Geometry::Polyline { points: corners, closed: true };
    folded.validate().unwrap();
    add_part(&mut s, &folded, (40, 35, 0, false));
    let report = export(&mut s);
    let references: Vec<Value> = view(&s).footprints().skip(7).map(|part| json!(part.reference)).collect();
    let listed: Vec<Value> = findings_of(&report, "courtyard_crossing").iter().map(|finding| finding["reference"].clone()).collect();
    assert_eq!(listed, references, "{report:#}");
    assert_eq!(listed.len(), 2, "{report:#}");
    assert_eq!(report["counts"]["placements"], json!(6));
    assert_eq!(report["counts"]["library_parts"], json!(1));
    assert!(!file(&report, ".emp").contains("crossed") && !file(&report, ".emp").contains("folded"), "{report:#}");
}

/// A hole tolerance or a press-fit requirement has no IDF record: the nominal plated and
/// non-plated holes are still written and the holes that lose a requirement are counted.
#[test]
fn finished_hole_requirements_are_reported_and_the_holes_are_kept() {
    use crate::board::finished_hole::{FinishedHole, Tolerance};
    let mut s = board();
    let mut pressed = (*basic_components("header-1x02-254").unwrap()).clone();
    pressed.library = "idf-export".into();
    pressed.id = "pressed".into();
    pressed.revision = 1;
    pressed.source = Source { kind: "original".into(), reference: "Original IDF geometry".into(), locator: "Command-built test fixture".into() };
    pressed.pads[0].finished_hole = Some(FinishedHole { tolerance: Some(Tolerance { plus_nm: 50_000, minus_nm: 50_000 }), press_fit: true });
    let tolerance = FinishedHole { tolerance: Some(Tolerance { plus_nm: 50_000, minus_nm: 0 }), press_fit: false };
    pressed.non_plated_holes =
        vec![CircularNpth { center: p(0, 5 * MM), diameter_nm: 2 * MM, machining: Vec::new(), finished_hole: Some(tolerance) }];
    pressed.format = crate::board::definition::write_format(&pressed.pads, &pressed.non_plated_holes, &pressed.artwork, &pressed.rule_areas).into();
    pressed.validate().unwrap();
    add_part(&mut s, &pressed, (30, 30, 0, false));
    let report = export(&mut s);
    let part = view(&s).footprints().last().unwrap();
    let emn = file(&report, ".emn");
    let holes = section(&emn, ".DRILLED_HOLES");
    assert_eq!(holes.iter().filter(|line| line.ends_with(&format!("PTH {} PIN ECAD", part.reference))).count(), 2, "{holes:#?}");
    assert!(holes.iter().any(|line| line.starts_with("2.0 ") && line.ends_with(&format!("NPTH {} MTG ECAD", part.reference))), "{holes:#?}");
    let listed = findings_of(&report, "hole_requirement");
    assert_eq!(listed.len(), 1, "{report:#}");
    assert_eq!(listed[0]["count"], json!(2));
}
