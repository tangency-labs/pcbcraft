use super::*;
use crate::{
    Session,
    board::{drc::tests::outline, setup::LayerPurpose, track::tests::view},
    schematic::Point,
    schematic_pdf::tests::{kids, objects, text_runs, vector_ink},
};
use serde_json::{Value, json};

/// Keep fixture edits subject to ordinary revision checks.
fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// Place a 0402 resistor through the schematic, assignment and placement commands, on `side`.
fn add_resistor(s: &mut Session, schematic_x: i64, at: Point, side: &str) {
    apply(s, crate::PLACE_RESISTOR, json!({"x_nm":schematic_x,"y_nm":0}));
    let part = s.project().unwrap().components().last().unwrap().id();
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    apply(
        s,
        crate::ASSIGN_FOOTPRINT,
        json!({"component":part,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,
            "mapping":{"1":"1","2":"2"}}),
    );
    apply(s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":part,"x_nm":at.x_nm,"y_nm":at.y_nm}));
    let footprint = view(s).footprint_ids().last().unwrap();
    apply(s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":0,"side":side}));
}

/// A two-layer board with no outline, no parts and an added User layer; returns that layer.
fn bare_board() -> (Session, Uuid) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let setup = view(&s).setup().unwrap().with_added_technical_layer("Assembly notes".into(), LayerPurpose::User, None).unwrap();
    apply(&mut s, crate::SET_BOARD_SETUP, json!({"setup":setup}));
    let notes = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::User).unwrap().id;
    (s, notes)
}

/// The outlined 30 x 40 mm board with R1 on top at x = 5 mm, R2 on the bottom at x = 15 mm and
/// one open note path on the User layer; returns the User layer.
fn fixture() -> (Session, Uuid) {
    let (mut s, notes) = bare_board();
    outline(&mut s);
    add_resistor(&mut s, 0, Point { x_nm: 5_000_000, y_nm: 10_000_000 }, "front");
    add_resistor(&mut s, 10_000_000, Point { x_nm: 15_000_000, y_nm: 20_000_000 }, "back");
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    apply(&mut s, crate::ADD_DRAWING, json!({"layer":notes,"points":[p(0,30_000_000),p(20_000_000,30_000_000)],"closed":false,"stroke_nm":150_000}));
    (s, notes)
}

/// Count stroked paths and closed paths in a page's vector content.
fn path_counts(objects: &[&str], page: usize) -> (usize, usize) {
    let ink: String = vector_ink(objects, page).concat();
    (ink.lines().filter(|line| matches!(*line, "S" | "B")).count(), ink.lines().filter(|line| *line == "h").count())
}

/// One page per side, top first: each has the outline, only its own part's fabrication outline
/// and reference as searchable text, and a title naming the side. The bottom page says it is a
/// mirrored view from below.
#[test]
fn one_page_per_side_with_that_sides_parts_and_references() {
    let (s, _) = fixture();
    let drawing = view(&s).assembly_drawing(None, None).unwrap();
    assert_eq!(drawing.sides, [Side::Front, Side::Back]);
    assert!(drawing.name.ends_with("-Assembly_Drawing.pdf"), "{}", drawing.name);
    let objects = objects(&drawing.bytes);
    let pages = kids(&objects);
    assert_eq!(pages.len(), 2);
    let text = |page| text_runs(&objects, page).into_iter().map(|(text, _)| text).collect::<Vec<_>>();
    let (top, bottom) = (text(pages[0]), text(pages[1]));
    assert!(top.iter().any(|line| line == "R1") && !top.iter().any(|line| line == "R2"), "{top:?}");
    assert!(bottom.iter().any(|line| line == "R2") && !bottom.iter().any(|line| line == "R1"), "{bottom:?}");
    assert!(top.iter().any(|line| line.contains("Top side")), "{top:?}");
    assert!(bottom.iter().any(|line| line.contains("Bottom side") && line.contains("mirrored")), "{bottom:?}");
    // The outline and the side's one fabrication rectangle are the closed paths; the origin
    // datum cross is the one open stroke.
    assert_eq!(path_counts(&objects, pages[0]), (3, 2));
    assert_eq!(path_counts(&objects, pages[1]), (3, 2));
}

/// The bottom page is mirrored left to right: R2, right of the board centre seen from the top,
/// is left of the page centre seen from below, and its reference still reads left to right.
#[test]
fn bottom_page_is_mirrored_and_its_text_reads_normally() {
    let (s, _) = fixture();
    let drawing = view(&s).assembly_drawing(None, None).unwrap();
    let objects = objects(&drawing.bytes);
    let pages = kids(&objects);
    let width: f64 = objects[pages[1] - 1].split_once("/MediaBox [0 0 ").unwrap().1.split_whitespace().next().unwrap().parse().unwrap();
    let find = |page, reference: &str| text_runs(&objects, page).into_iter().find(|(text, _)| text == reference).unwrap().1;
    let r1 = find(pages[0], "R1");
    let r2 = find(pages[1], "R2");
    assert!(r1[4] < width / 2., "R1 at x = 5 mm sits left of the top page centre: {r1:?}");
    assert!(r2[4] < width / 2., "R2 at x = 15 mm sits left of the mirrored page centre: {r2:?}");
    for matrix in [r1, r2] {
        assert!((matrix[0] - 1.).abs() < 1e-6 && matrix[1].abs() < 1e-6, "upright, unmirrored text: {matrix:?}");
    }
}

/// Paths from the chosen User layer are drawn on every page; without a layer there are none.
#[test]
fn notes_from_the_chosen_user_layer_appear_on_each_page() {
    let (s, notes) = fixture();
    let with_notes = view(&s).assembly_drawing(Some(notes), None).unwrap();
    let objects = objects(&with_notes.bytes);
    for page in kids(&objects) {
        assert_eq!(path_counts(&objects, page), (4, 2), "the open note path is one more stroke");
    }
}

/// The same board gives the same bytes, also after a save and reopen.
#[test]
fn the_same_board_gives_the_same_bytes() {
    let (s, notes) = fixture();
    let first = view(&s).assembly_drawing(Some(notes), None).unwrap();
    assert_eq!(first, view(&s).assembly_drawing(Some(notes), None).unwrap());
    let mut reopened = Session::default();
    reopened.open_snapshot(s.snapshot().unwrap());
    assert_eq!(first, view(&reopened).assembly_drawing(Some(notes), None).unwrap());
}

/// A board without a closed outline, without parts or with a notes layer that is not a User
/// layer is refused; a board with parts on one side only gets one page.
#[test]
fn refuses_missing_outline_parts_or_notes_layer_and_skips_an_empty_side() {
    let (mut s, _) = bare_board();
    add_resistor(&mut s, 0, Point { x_nm: 5_000_000, y_nm: 10_000_000 }, "front");
    let Err(CommandError::Unavailable(message)) = view(&s).assembly_drawing(None, None) else { panic!("an unoutlined board is refused") };
    assert!(message.contains("Board Outline"), "{message}");

    let (mut s, notes) = bare_board();
    outline(&mut s);
    let Err(CommandError::Unavailable(message)) = view(&s).assembly_drawing(None, None) else { panic!("a board without parts is refused") };
    assert!(message.contains("Place a part"), "{message}");

    add_resistor(&mut s, 0, Point { x_nm: 5_000_000, y_nm: 10_000_000 }, "front");
    let drawing = view(&s).assembly_drawing(Some(notes), None).unwrap();
    assert_eq!(drawing.sides, [Side::Front]);
    assert_eq!(kids(&objects(&drawing.bytes)).len(), 1);
    let edge = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    for layer in [edge, Uuid::from_u128(7)] {
        let Err(CommandError::InvalidParams(message)) = view(&s).assembly_drawing(Some(layer), None) else { panic!("only a User layer holds notes") };
        assert!(message.contains("User layer"), "{message}");
    }
}

/// The command returns the same PDF as base64 with its sides, edits nothing and runs in a
/// read-only session.
#[test]
fn the_command_returns_the_pdf_without_editing() {
    use base64::Engine as _;
    let (s, notes) = fixture();
    let expected = view(&s).assembly_drawing(Some(notes), None).unwrap();
    let mut read_only = Session::with_scope(crate::SessionScope::ReadOnly);
    read_only.open_snapshot(s.snapshot().unwrap());
    let revision = read_only.revision();
    let reply = read_only.execute(EXPORT_ASSEMBLY_DRAWING, &json!({"notes_layer":notes})).unwrap();
    assert_eq!(reply["file"]["name"], json!(expected.name));
    assert_eq!(reply["file"]["encoding"], "base64");
    assert_eq!(reply["sides"], json!(["front", "back"]));
    let bytes = base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap();
    assert_eq!(bytes, expected.bytes);
    assert_eq!(read_only.revision(), revision);
}

/// On a board too large for its 1 mm labels to stay legible when fitted to the paper, the
/// references print at 4 pt.
#[test]
fn references_on_a_large_board_print_at_least_4_pt() {
    let (mut s, _) = bare_board();
    crate::board::drc::tests::outline_square(&mut s, -250, -250, 500);
    add_resistor(&mut s, 0, Point { x_nm: 5_000_000, y_nm: 10_000_000 }, "front");
    let drawing = view(&s).assembly_drawing(None, None).unwrap();
    let objects = objects(&drawing.bytes);
    let page = objects[kids(&objects)[0] - 1];
    let contents = objects[page.split_once("/Contents ").unwrap().1.split_whitespace().next().unwrap().parse::<usize>().unwrap() - 1];
    let sizes: Vec<_> = contents.lines().filter_map(|line| line.split_once(" Tf <")?.0.split_whitespace().nth(1)).collect();
    assert_eq!(sizes, ["12.00000", "12.00000", "8.00000", "4.00000"], "the title, project name, origin legend, then R1");
}

/// Copper does not enter the drawing, so a board with a circular track still gets one through
/// the command, which other copper-checked board commands refuse.
#[test]
fn a_board_with_a_circular_track_still_gets_its_drawing() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};
    let (mut s, _) = fixture();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let layer = crate::board::track::tests::copper_layers(&s)[0];
    let arc = ArcTrack {
        id: Uuid::from_u128(101),
        layer,
        width_nm: 210_000,
        center: p(8_000_000, 2_000_000),
        start: p(11_000_000, 6_000_000),
        end: p(4_000_000, 5_000_000),
        direction: Direction::Clockwise,
    };
    let board = view(&s).target.board;
    apply(&mut s, SET_ARCS, json!({"board":board,"arcs":[arc]}));
    let reply = s.execute(EXPORT_ASSEMBLY_DRAWING, &json!({})).unwrap();
    assert_eq!(reply["sides"], json!(["front", "back"]));
}

/// Replace the pinned definition of the part on the bottom (`bottom`) or top by an edited copy at
/// the next revision, as a library update would pin it.
fn edit_definition(s: &mut Session, bottom: bool, edit: impl FnOnce(&mut crate::board::definition::FootprintDefinition)) {
    use std::sync::Arc;
    let mut snapshot = s.snapshot().unwrap();
    let physical = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
    let index = physical.footprints().iter().position(|footprint| footprint.bottom == bottom).unwrap();
    let key = physical.footprints()[index].key().unwrap();
    let mut definition = physical.definitions[&key].as_ref().clone();
    definition.revision += 1;
    edit(&mut definition);
    physical.footprints[index].definition_revision = definition.revision;
    physical.definitions.insert((key.0, key.1, definition.revision), Arc::new(definition));
    s.open_snapshot(snapshot);
}

/// A body outline stored as layer artwork on the part's own Fabrication layer prints with the
/// part; artwork on the opposite Fabrication layer or on a mask layer does not.
#[test]
fn fabrication_layer_artwork_prints_with_its_part() {
    use crate::{
        board::user_artwork::{Artwork, LayerRef, LocalSide, TechnicalPurpose},
        library_graphics::{Geometry, Graphic},
    };
    let (mut s, _) = fixture();
    let shape = |purpose, side| Artwork::Shape {
        layer: LayerRef::Technical { purpose, side },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: Point { x_nm: -900_000, y_nm: -500_000 }, max: Point { x_nm: 900_000, y_nm: 500_000 } },
            stroke_nm: 100_000,
            fill: Fill::None,
        },
    };
    edit_definition(&mut s, false, |definition| {
        definition.layer_artwork.push(shape(TechnicalPurpose::Fabrication, LocalSide::Mounting));
        definition.layer_artwork.push(shape(TechnicalPurpose::Fabrication, LocalSide::Opposite));
        definition.layer_artwork.push(shape(TechnicalPurpose::Mask, LocalSide::Mounting));
    });
    let drawing = view(&s).assembly_drawing(None, None).unwrap();
    let objects = objects(&drawing.bytes);
    let pages = kids(&objects);
    assert_eq!(path_counts(&objects, pages[0]), (4, 3), "the outline, the rectangle, the artwork outline and the datum cross");
    assert_eq!(path_counts(&objects, pages[1]), (3, 2), "the bottom page keeps only R2 and the datum cross");
}

/// A reference whose assembly label sits far from every outline still lands on the page.
#[test]
fn a_far_assembly_label_stays_on_the_page() {
    let (mut s, _) = fixture();
    edit_definition(&mut s, false, |definition| {
        definition.assembly_label =
            Some(crate::board::definition::AssemblyLabel { position: Some(Point { x_nm: 100_000_000, y_nm: 0 }), ..Default::default() });
    });
    let drawing = view(&s).assembly_drawing(None, None).unwrap();
    let objects = objects(&drawing.bytes);
    let page = kids(&objects)[0];
    let (_, matrix) = text_runs(&objects, page).into_iter().find(|(text, _)| text == "R1").unwrap();
    assert!((MARGIN - 1e-6..PAPER[0] - MARGIN).contains(&matrix[4]), "R1 starts inside the page: {matrix:?}");
}

/// A legacy placement without a pinned definition prints its reference at its origin, along the
/// part's rotation.
#[test]
fn a_legacy_placement_prints_its_reference_at_its_origin() {
    let (mut s, _) = bare_board();
    outline(&mut s);
    apply(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let symbol = s.project().unwrap().symbols[0].id();
    apply(
        &mut s,
        crate::PLACE_FOOTPRINT,
        json!({"symbol":symbol,"definition":"generic-through-hole-2","pin_1_pad":1,"x_nm":5_000_000,"y_nm":10_000_000}),
    );
    let reference = |s: &Session| {
        let drawing = view(s).assembly_drawing(None, None).unwrap();
        let objects = objects(&drawing.bytes);
        text_runs(&objects, kids(&objects)[0]).into_iter().find(|(text, _)| text == "R1").map(|(_, matrix)| matrix)
    };
    let matrix = reference(&s).expect("R1 is printed");
    assert!((matrix[0] - 1.).abs() < 1e-6 && matrix[1].abs() < 1e-6, "upright: {matrix:?}");
    // Like a pinned label at rotation 0, the reference turns with the part.
    let footprint = view(&s).footprint_ids().last().unwrap();
    apply(&mut s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":5_000_000,"y_nm":10_000_000,"rotation":90,"side":"front"}));
    let matrix = reference(&s).expect("R1 is printed");
    assert!(matrix[0].abs() < 1e-6 && (matrix[1] - 1.).abs() < 1e-6, "turned 90 degrees counterclockwise: {matrix:?}");
}

/// The chosen build decides which parts are crossed out, on their own side, and a variant is
/// named on each page and in the file.
#[test]
fn parts_the_build_does_not_fit_are_crossed_out() {
    use crate::{CREATE_VARIANT, SET_VARIANT_POPULATION};
    let (mut s, _) = fixture();
    let variant = Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0001);
    let parts: Vec<_> = s.project().unwrap().components().map(|part| part.id()).collect();
    apply(&mut s, CREATE_VARIANT, json!({"variant":variant,"name":"Lite"}));
    apply(&mut s, SET_VARIANT_POPULATION, json!({"variant":variant,"population":{parts[0].clone():false}}));
    let base = view(&s).assembly_drawing(None, None).unwrap();
    let lite = view(&s).assembly_drawing(None, Some(s.project().unwrap().usable_variant(variant).unwrap())).unwrap();
    assert!(lite.name.ends_with("-Assembly_Drawing-Lite.pdf"), "{}", lite.name);
    let strokes = |drawing: &AssemblyDrawing| {
        let objects = objects(&drawing.bytes);
        kids(&objects).into_iter().map(|page| path_counts(&objects, page).0).collect::<Vec<_>>()
    };
    assert_eq!((strokes(&base), strokes(&lite)), (vec![3, 3], vec![5, 3]), "two lines over R1, on top");
    let objects = objects(&lite.bytes);
    let heading = |page: usize| {
        text_runs(&objects, kids(&objects)[page]).into_iter().map(|(text, _)| text).find(|text| text.contains("Variant: Lite.")).unwrap()
    };
    assert!(heading(0).contains("Crossed-out parts are not fitted."));
    assert!(!heading(1).contains("Crossed-out"));
}

/// A placement whose part left the schematic is refused until Update PCB removes it, since the
/// drawing could call it neither fitted nor left out. A variant of another project is refused
/// rather than applied to this board's parts.
#[test]
fn a_pending_removal_or_a_foreign_variant_is_refused() {
    use crate::CREATE_VARIANT;
    let (mut s, _) = fixture();
    let update = |s: &mut Session| {
        let preview = s.execute(crate::PREVIEW_UPDATE, &json!({"expected_revision":s.revision()})).unwrap()["board_update_preview"].clone();
        apply(s, crate::APPLY_UPDATE, json!({"plan_token":preview["plan_token"]}));
    };
    // Accept the placed parts first: only then does deleting a symbol leave its part placed.
    apply(&mut s, crate::INITIALIZE_UPDATE_BASELINE, json!({}));
    let symbol = s.project().unwrap().symbols()[0].id();
    apply(&mut s, crate::DELETE_SYMBOL, json!({"symbol":symbol}));
    let error = view(&s).assembly_drawing(None, None).unwrap_err().to_string();
    assert!(error.contains("removed from the schematic") && error.contains("Update PCB"), "{error}");
    update(&mut s);
    assert!(view(&s).assembly_drawing(None, None).is_ok());

    let (mut other, _) = fixture();
    let variant = Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0002);
    apply(&mut other, CREATE_VARIANT, json!({"variant":variant,"name":"Lite"}));
    let foreign = other.project().unwrap().usable_variant(variant).unwrap();
    assert!(view(&s).assembly_drawing(None, Some(foreign)).is_err());
    assert!(view(&other).assembly_drawing(None, Some(foreign)).is_ok());
}

/// A part left out whose outline is one straight line still gets two distinct crossing lines, a
/// millimetre either side of the line, and an ordinary box keeps its own corners.
#[test]
fn a_cross_over_a_single_line_has_height() {
    let p = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    let part = |outline: Vec<Point>| Part { side: Side::Front, outlines: vec![(outline, false)], label: None, fitted: false };
    let [first, second] = part(vec![p(0, 5_000_000), p(2_000_000, 5_000_000)]).cross().unwrap();
    assert_eq!(first, [p(0, 4_000_000), p(2_000_000, 6_000_000)]);
    assert_eq!(second, [p(0, 6_000_000), p(2_000_000, 4_000_000)]);
    let [first, _] = part(vec![p(0, 0), p(3_000_000, 1_000_000)]).cross().unwrap();
    assert_eq!(first, [p(0, 0), p(3_000_000, 1_000_000)]);
    assert!(Part { fitted: true, ..part(vec![p(0, 0), p(1, 1)]) }.cross().is_none());
}

/// Assembly drawing reference designators obey the board's silkscreen `text_readability` rule
/// identically on both top and bottom pages, without mutating stored part rotations.
#[test]
fn assembly_drawing_obeys_silkscreen_text_readability_on_both_sides() {
    use crate::board::silkscreen::{Settings, TextReadability};

    let (mut s, _) = bare_board();
    outline(&mut s);

    // Place 4 front parts (0, 90, 180, 270) and 4 back parts (0, 90, 180, 270).
    let cases: &[(&str, u16, bool, i64, i64)] = &[
        ("R1", 0, false, 4_000_000, 4_000_000),
        ("R2", 90, false, 8_000_000, 4_000_000),
        ("R3", 180, false, 12_000_000, 4_000_000),
        ("R4", 270, false, 16_000_000, 4_000_000),
        ("R5", 0, true, 4_000_000, 10_000_000),
        ("R6", 90, true, 8_000_000, 10_000_000),
        ("R7", 180, true, 12_000_000, 10_000_000),
        ("R8", 270, true, 16_000_000, 10_000_000),
    ];
    for &(_, rotation, bottom, x_nm, y_nm) in cases {
        let side = if bottom { "back" } else { "front" };
        add_resistor(&mut s, x_nm, Point { x_nm, y_nm }, side);
        let footprint = view(&s).footprint_ids().last().unwrap();
        apply(&mut s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":x_nm,"y_nm":y_nm,"rotation":rotation,"side":side}));
    }

    let matrix_of = |s: &Session, reference: &str, bottom: bool| -> [f64; 6] {
        let drawing = view(s).assembly_drawing(None, None).unwrap();
        let objects = objects(&drawing.bytes);
        let page = kids(&objects)[usize::from(bottom)];
        text_runs(&objects, page).into_iter().find(|(text, _)| text == reference).unwrap().1
    };

    // Today's assembly drawing, before the setting is ever touched.
    let baseline_pdf = view(&s).assembly_drawing(None, None).unwrap().bytes;

    // Baseline Off: text follows each part's rotation (mirrored on the bottom page).
    let off_expected: &[(&str, bool, f64, f64)] = &[
        ("R1", false, 1., 0.),
        ("R2", false, 0., 1.),
        ("R3", false, -1., 0.),
        ("R4", false, 0., -1.),
        ("R5", true, 1., 0.),
        ("R6", true, 0., -1.),
        ("R7", true, -1., 0.),
        ("R8", true, 0., 1.),
    ];
    for &(reference, bottom, cos, sin) in off_expected {
        let m = matrix_of(&s, reference, bottom);
        assert!((m[0] - cos).abs() < 1e-5 && (m[1] - sin).abs() < 1e-5, "Off {reference}: expected ({cos}, {sin}), got {m:?}");
    }

    // BottomOrRight: every label reads horizontally (1, 0) or vertically upward (0, 1).
    let bor = Settings { text_readability: TextReadability::BottomOrRight, ..Settings::default() };
    apply(&mut s, crate::SET_SILKSCREEN, json!({"settings": bor}));
    let bor_expected: &[(&str, bool, f64, f64)] = &[
        ("R1", false, 1., 0.),
        ("R2", false, 0., 1.),
        ("R3", false, 1., 0.),
        ("R4", false, 0., 1.),
        ("R5", true, 1., 0.),
        ("R6", true, 0., 1.),
        ("R7", true, 1., 0.),
        ("R8", true, 0., 1.),
    ];
    for &(reference, bottom, cos, sin) in bor_expected {
        let m = matrix_of(&s, reference, bottom);
        assert!((m[0] - cos).abs() < 1e-5 && (m[1] - sin).abs() < 1e-5, "BottomOrRight {reference}: expected ({cos}, {sin}), got {m:?}");
    }

    // BottomOrLeft: every label reads horizontally (1, 0) or vertically downward (0, -1).
    let bol = Settings { text_readability: TextReadability::BottomOrLeft, ..Settings::default() };
    apply(&mut s, crate::SET_SILKSCREEN, json!({"settings": bol}));
    let bol_expected: &[(&str, bool, f64, f64)] = &[
        ("R1", false, 1., 0.),
        ("R2", false, 0., -1.),
        ("R3", false, 1., 0.),
        ("R4", false, 0., -1.),
        ("R5", true, 1., 0.),
        ("R6", true, 0., -1.),
        ("R7", true, 1., 0.),
        ("R8", true, 0., -1.),
    ];
    for &(reference, bottom, cos, sin) in bol_expected {
        let m = matrix_of(&s, reference, bottom);
        assert!((m[0] - cos).abs() < 1e-5 && (m[1] - sin).abs() < 1e-5, "BottomOrLeft {reference}: expected ({cos}, {sin}), got {m:?}");
    }

    // Stored part rotations must remain unchanged throughout.
    let stored: Vec<(u16, bool)> = s.project().unwrap().board.footprints().iter().map(|f| (f.rotation, f.bottom)).collect();
    let expected_stored: Vec<(u16, bool)> = cases.iter().map(|&(_, r, b, _, _)| (r, b)).collect();
    assert_eq!(stored, expected_stored);

    // Turning back to Off restores exact original PDF orientations.
    apply(&mut s, crate::SET_SILKSCREEN, json!({"settings": Settings::default()}));
    for &(reference, bottom, cos, sin) in off_expected {
        let m = matrix_of(&s, reference, bottom);
        assert!((m[0] - cos).abs() < 1e-5 && (m[1] - sin).abs() < 1e-5, "Restored Off {reference}: expected ({cos}, {sin}), got {m:?}");
    }
    // With the setting off again the whole PDF is byte-identical to today's output.
    assert_eq!(
        view(&s).assembly_drawing(None, None).unwrap().bytes,
        baseline_pdf,
        "assembly drawing must return to today's bytes with the setting off"
    );
}

/// Extract every open stroked polyline from one PDF page's vector content stream.
fn open_pdf_paths(objects: &[&str], page: usize) -> Vec<Vec<[f64; 2]>> {
    let ink = vector_ink(objects, page).concat();
    let mut paths = Vec::new();
    let mut current: Vec<[f64; 2]> = Vec::new();
    let mut closed = false;
    for line in ink.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        match tokens.as_slice() {
            [x, y, "m" | "l"] => {
                if let (Ok(x), Ok(y)) = (x.parse::<f64>(), y.parse::<f64>()) {
                    current.push([x, y]);
                }
            }
            ["h"] => closed = true,
            ["S" | "B"] => {
                if !closed && !current.is_empty() {
                    paths.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
                closed = false;
            }
            _ => {}
        }
    }
    paths
}

/// Visible Reference fields and direct reference artwork on Fabrication obey `text_readability`
/// in both PCB Layout `user_graphics` and assembly-drawing PDF stroked paths (for both choices,
/// both faces, 180°, 90°, and millidegree local angles), while literal notes, values, shapes,
/// Off output and stored fields remain unchanged.
#[test]
fn live_reference_field_and_artwork_obey_text_readability_in_layout_and_pdf() {
    use crate::{
        board::{
            definition::CURRENT_FORMAT,
            drawing::VerticalAlign,
            silkscreen::{Settings, TextReadability},
            user_artwork::{Artwork, Content, Field, FieldRole, LayerRef, LocalSide, TechnicalPurpose, Text, TextStyle},
        },
        library_graphics::{Geometry, Graphic},
        persistence::{decode_documents, encode_documents},
    };
    use std::sync::Arc;

    let (mut s, _) = bare_board();
    outline(&mut s);

    // Parts 0..4: front 180°, front 90°, back 180°, back 90° (local 0° reference field & artwork).
    // Part 4: front 0° with millidegree live reference artwork (90.5° flips; 89.5° does not).
    let cardinal_cases: &[(&str, u16, bool, i64, i64)] = &[
        ("R1", 180, false, 6_000_000, 8_000_000),
        ("R2", 90, false, 16_000_000, 8_000_000),
        ("R3", 180, true, 6_000_000, 20_000_000),
        ("R4", 90, true, 16_000_000, 20_000_000),
    ];
    for &(_, rotation, bottom, x_nm, y_nm) in cardinal_cases {
        let side = if bottom { "back" } else { "front" };
        add_resistor(&mut s, x_nm, Point { x_nm, y_nm }, side);
        let footprint = view(&s).footprint_ids().last().unwrap();
        apply(&mut s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":x_nm,"y_nm":y_nm,"rotation":rotation,"side":side}));
    }
    // Fifth part: front 0° for millidegree boundary check.
    add_resistor(&mut s, 30_000_000, Point { x_nm: 11_000_000, y_nm: 32_000_000 }, "front");

    let fab = LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side: LocalSide::Mounting };
    let text_style = |rotation_mdeg| TextStyle {
        height_nm: 1_000_000,
        width_nm: 1_000_000,
        stroke_nm: 150_000,
        rotation_mdeg,
        horizontal: Some(TextAlign::Middle),
        vertical: Some(VerticalAlign::Middle),
        mirrored: false,
    };

    // Pin custom fabrication artwork + visible fields onto the definitions.
    {
        let mut snapshot = s.snapshot().unwrap();
        let physical = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
        let key = physical.footprints()[0].key().unwrap();
        let base_def = physical.definitions[&key].as_ref();

        let mut cardinal_def = base_def.clone();
        cardinal_def.format = CURRENT_FORMAT.into();
        cardinal_def.revision += 1;
        cardinal_def.layer_artwork = vec![
            // Direct live reference artwork on mounting Fabrication.
            Artwork::Text {
                layer: fab.clone(),
                text: Text { at: Point { x_nm: 0, y_nm: -1_500_000 }, style: text_style(0), content: Content::Reference },
            },
            // Field-linked live reference artwork on mounting Fabrication.
            Artwork::Text {
                layer: fab.clone(),
                text: Text { at: Point { x_nm: 2_500_000, y_nm: 1_500_000 }, style: text_style(0), content: Content::Field { id: "ref".into() } },
            },
            // Literal note on mounting Fabrication (must never flip).
            Artwork::Text {
                layer: fab.clone(),
                text: Text {
                    at: Point { x_nm: -2_500_000, y_nm: -1_500_000 },
                    style: text_style(0),
                    content: Content::Literal { value: "NOTE".into() },
                },
            },
            // Unrelated closed shape on mounting Fabrication (must never flip).
            Artwork::Shape {
                layer: fab.clone(),
                shape: Graphic {
                    geometry: Geometry::Rectangle { min: Point { x_nm: -600_000, y_nm: -400_000 }, max: Point { x_nm: 600_000, y_nm: 400_000 } },
                    stroke_nm: 100_000,
                    fill: Fill::None,
                },
            },
        ];
        cardinal_def.fields = vec![
            // Visible Fabrication Reference field offset from the assembly label at (0, 0).
            Field {
                id: "ref".into(),
                name: "Reference".into(),
                value: "R?".into(),
                visible: true,
                role: FieldRole::Reference,
                layer: Some(fab.clone()),
                at: Some(Point { x_nm: 0, y_nm: 1_500_000 }),
                style: Some(text_style(0)),
            },
            // Visible Fabrication Value field (must never flip).
            Field {
                id: "val".into(),
                name: "Value".into(),
                value: "10k".into(),
                visible: true,
                role: FieldRole::Value,
                layer: Some(fab.clone()),
                at: Some(Point { x_nm: 2_500_000, y_nm: -1_500_000 }),
                style: Some(text_style(0)),
            },
        ];

        let mut mdeg_def = base_def.clone();
        mdeg_def.format = CURRENT_FORMAT.into();
        mdeg_def.revision += 2;
        mdeg_def.layer_artwork = vec![
            // 90.5°: past vertical, upside-down-ish -> must flip under BOTH BottomOrRight and BottomOrLeft.
            Artwork::Text {
                layer: fab.clone(),
                text: Text { at: Point { x_nm: 0, y_nm: 1_500_000 }, style: text_style(90_500), content: Content::Reference },
            },
            // 89.5°: leaning upright -> must NOT flip under either choice.
            Artwork::Text {
                layer: fab.clone(),
                text: Text { at: Point { x_nm: 0, y_nm: -1_500_000 }, style: text_style(89_500), content: Content::Reference },
            },
        ];

        let cardinal_rev = cardinal_def.revision;
        let mdeg_rev = mdeg_def.revision;
        physical.definitions.insert((key.0.clone(), key.1.clone(), cardinal_rev), Arc::new(cardinal_def));
        physical.definitions.insert((key.0.clone(), key.1.clone(), mdeg_rev), Arc::new(mdeg_def));
        physical.definitions.remove(&key);
        for footprint in &mut physical.footprints[..4] {
            footprint.definition_revision = cardinal_rev;
            if let Some(assignment) = physical.assignments.get_mut(&footprint.component) {
                assignment.definition_revision = cardinal_rev;
            }
        }
        physical.footprints[4].definition_revision = mdeg_rev;
        if let Some(assignment) = physical.assignments.get_mut(&physical.footprints[4].component) {
            assignment.definition_revision = mdeg_rev;
        }
        s.open_snapshot(snapshot);
    }

    // Measure exact stroke counts per text run for R1..R5 from unplaced user_artwork.
    let stroke_count = |text: &str, mdeg: u32| -> usize {
        let item = Artwork::Text {
            layer: fab.clone(),
            text: Text { at: Point { x_nm: 0, y_nm: 0 }, style: text_style(mdeg), content: Content::Literal { value: text.into() } },
        };
        item.paths().count()
    };

    let layers = view(&s).layers();
    let fab_layer = |bottom: bool| {
        let side = if bottom { Side::Back } else { Side::Front };
        layers.iter().find(|layer| layer.purpose == LayerPurpose::Fabrication && layer.side == Some(side)).unwrap().id
    };

    // Split one cardinal footprint's Fabrication `user_graphics` into its 6 logical groups:
    // (direct_ref, field_link_ref, literal_note, closed_shape, ref_field, val_field).
    let split_cardinal = |s: &Session, reference: &str, bottom: bool| {
        let fp = view(s).footprints().find(|f| f.reference == reference).unwrap();
        let target_layer = fab_layer(bottom);
        let items: Vec<_> = fp.user_graphics.into_iter().filter(|g| g.layer == target_layer).collect();
        let n_ref = stroke_count(reference, 0);
        let n_lit = stroke_count("NOTE", 0);
        let n_val = stroke_count(&fp.value, 0);
        assert!(n_ref >= 2 && n_lit >= 2 && n_val >= 2, "expected multi-stroke runs: ref={n_ref} lit={n_lit} val={n_val}");
        assert_eq!(items.len(), n_ref + n_ref + n_lit + 1 + n_ref + n_val);
        let mut cursor = 0;
        let mut take = |n: usize| -> Vec<Vec<Point>> {
            let out = items[cursor..cursor + n].iter().map(|g| g.points.clone()).collect();
            cursor += n;
            out
        };
        let direct_ref = take(n_ref);
        let field_link_ref = take(n_ref);
        let literal_note = take(n_lit);
        let shape = take(1);
        let ref_field = take(n_ref);
        let val_field = take(n_val);
        (direct_ref, field_link_ref, literal_note, shape, ref_field, val_field)
    };

    // Split the 5th part's Fabrication `user_graphics` into (run_90_5, run_89_5).
    let split_mdeg = |s: &Session| {
        let fp = view(s).footprints().find(|f| f.reference == "R5").unwrap();
        let target_layer = fab_layer(false);
        let items: Vec<Vec<Point>> = fp.user_graphics.into_iter().filter(|g| g.layer == target_layer).map(|g| g.points).collect();
        let n_905 = stroke_count("R5", 90_500);
        let n_895 = stroke_count("R5", 89_500);
        assert_eq!(items.len(), n_905 + n_895);
        (items[..n_905].to_vec(), items[n_905..].to_vec())
    };

    // Reading vector in Layout view (X mirrored when viewing Back from below; visual Y-up).
    let layout_reading_vec = |run: &[Vec<Point>], bottom: bool| -> (f64, f64) {
        let centroid = |path: &[Point]| {
            let n = path.len() as f64;
            let (sx, sy) = path.iter().fold((0.0, 0.0), |(x, y), p| (x + p.x_nm as f64, y + p.y_nm as f64));
            (sx / n, sy / n)
        };
        let (x0, y0) = centroid(run.first().unwrap());
        let (x1, y1) = centroid(run.last().unwrap());
        let dx = if bottom { -(x1 - x0) } else { x1 - x0 };
        let dy = -(y1 - y0);
        (dx, dy)
    };

    // Reading vector in PDF page coordinates (already mirrored on bottom page; PDF Y is up).
    let pdf_reading_vec = |run: &[Vec<[f64; 2]>]| -> (f64, f64) {
        let centroid = |path: &[[f64; 2]]| {
            let n = path.len() as f64;
            let (sx, sy) = path.iter().fold((0.0, 0.0), |(x, y), p| (x + p[0], y + p[1]));
            (sx / n, sy / n)
        };
        let (x0, y0) = centroid(run.first().unwrap());
        let (x1, y1) = centroid(run.last().unwrap());
        (x1 - x0, y1 - y0)
    };

    // Assert exact 180-degree in-place reflection of one Layout stroke run around its own bbox.
    let assert_layout_flipped_in_place = |got: &[Vec<Point>], base: &[Vec<Point>], label: &str| {
        assert_ne!(got, base, "{label}: expected flip");
        let (mut l, mut t, mut r, mut b) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        for p in base.iter().flatten() {
            l = l.min(p.x_nm);
            t = t.min(p.y_nm);
            r = r.max(p.x_nm);
            b = b.max(p.y_nm);
        }
        assert_eq!(got.len(), base.len(), "{label}: path count");
        for (gp, bp) in got.iter().zip(base) {
            assert_eq!(gp.len(), bp.len(), "{label}: vertex count");
            for (g, p) in gp.iter().zip(bp) {
                assert_eq!(g.x_nm + p.x_nm, l + r, "{label}: x reflection");
                assert_eq!(g.y_nm + p.y_nm, t + b, "{label}: y reflection");
            }
        }
    };

    // Assert 180-degree in-place reflection of one PDF stroke run around its own PDF bbox.
    let assert_pdf_flipped_in_place = |got: &[Vec<[f64; 2]>], base: &[Vec<[f64; 2]>], label: &str| {
        let (mut l, mut b, mut r, mut t) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for p in base.iter().flatten() {
            l = l.min(p[0]);
            b = b.min(p[1]);
            r = r.max(p[0]);
            t = t.max(p[1]);
        }
        assert_eq!(got.len(), base.len(), "{label}: pdf path count");
        for (gp, bp) in got.iter().zip(base) {
            assert_eq!(gp.len(), bp.len(), "{label}: pdf vertex count");
            for (g, p) in gp.iter().zip(bp) {
                assert!((g[0] + p[0] - (l + r)).abs() < 1e-3, "{label}: pdf x reflection ({g:?} vs {p:?})");
                assert!((g[1] + p[1] - (b + t)).abs() < 1e-3, "{label}: pdf y reflection ({g:?} vs {p:?})");
            }
        }
    };

    // Slice PDF open stroked paths per side in exact footprint/item emission order.
    let pdf_runs = |s: &Session| {
        let drawing = view(s).assembly_drawing(None, None).unwrap();
        let objs = objects(&drawing.bytes);
        let pages = kids(&objs);
        assert_eq!(pages.len(), 2);
        let top_open = open_pdf_paths(&objs, pages[0]);
        let bot_open = open_pdf_paths(&objs, pages[1]);

        let mut top_runs = Vec::new();
        let mut tc = 0;
        for reference in ["R1", "R2"] {
            let fp = view(s).footprints().find(|f| f.reference == reference).unwrap();
            let n_ref = stroke_count(reference, 0);
            let n_lit = stroke_count("NOTE", 0);
            let n_val = stroke_count(&fp.value, 0);
            let direct = top_open[tc..tc + n_ref].to_vec();
            tc += n_ref;
            let linked = top_open[tc..tc + n_ref].to_vec();
            tc += n_ref;
            let lit = top_open[tc..tc + n_lit].to_vec();
            tc += n_lit;
            let field = top_open[tc..tc + n_ref].to_vec();
            tc += n_ref;
            let val = top_open[tc..tc + n_val].to_vec();
            tc += n_val;
            top_runs.push((direct, linked, lit, field, val));
        }
        let n_905 = stroke_count("R5", 90_500);
        let n_895 = stroke_count("R5", 89_500);
        let mdeg_905 = top_open[tc..tc + n_905].to_vec();
        tc += n_905;
        let mdeg_895 = top_open[tc..tc + n_895].to_vec();
        tc += n_895;
        assert_eq!(tc + 1, top_open.len(), "consumed every open stroke on top page but the last, the origin datum cross");

        let mut bot_runs = Vec::new();
        let mut bc = 0;
        for reference in ["R3", "R4"] {
            let fp = view(s).footprints().find(|f| f.reference == reference).unwrap();
            let n_ref = stroke_count(reference, 0);
            let n_lit = stroke_count("NOTE", 0);
            let n_val = stroke_count(&fp.value, 0);
            let direct = bot_open[bc..bc + n_ref].to_vec();
            bc += n_ref;
            let linked = bot_open[bc..bc + n_ref].to_vec();
            bc += n_ref;
            let lit = bot_open[bc..bc + n_lit].to_vec();
            bc += n_lit;
            let field = bot_open[bc..bc + n_ref].to_vec();
            bc += n_ref;
            let val = bot_open[bc..bc + n_val].to_vec();
            bc += n_val;
            bot_runs.push((direct, linked, lit, field, val));
        }
        assert_eq!(bc + 1, bot_open.len(), "consumed every open stroke on bottom page but the last, the origin datum cross");

        (drawing.bytes, top_runs, bot_runs, mdeg_905, mdeg_895)
    };

    // Baseline Off state, saved documents, Layout runs and PDF runs.
    let baseline_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let base_layout: Vec<_> = cardinal_cases.iter().map(|&(r, _, b, _, _)| split_cardinal(&s, r, b)).collect();
    let (base_905, base_895) = split_mdeg(&s);
    let (baseline_pdf, base_top_pdf, base_bot_pdf, base_pdf_905, base_pdf_895) = pdf_runs(&s);

    // Confirm baseline Off actually starts upside-down at 180° (front & back) and 90.5° before the setting turns on.
    for (idx, &(r, rot, bottom, _, _)) in cardinal_cases.iter().enumerate() {
        let (dx, dy) = layout_reading_vec(&base_layout[idx].4, bottom);
        if rot == 180 {
            assert!(dx < -100_000.0, "Off {r} ref field should start upside-down, got ({dx:.1}, {dy:.1})");
        }
    }
    assert!(layout_reading_vec(&base_905, false).1 > 100_000.0, "Off 90.5° should start running upward");

    for mode in [TextReadability::BottomOrRight, TextReadability::BottomOrLeft] {
        let settings = Settings { text_readability: mode, ..Settings::default() };
        apply(&mut s, crate::SET_SILKSCREEN, json!({"settings": settings}));

        let (_, top_pdf, bot_pdf, pdf_905, pdf_895) = pdf_runs(&s);

        // Check all 4 cardinal parts (front 180°, front 90°, back 180°, back 90°).
        for (idx, &(reference, rotation, bottom, _, _)) in cardinal_cases.iter().enumerate() {
            let got = split_cardinal(&s, reference, bottom);
            let base = &base_layout[idx];
            let pdf_got = if bottom { &bot_pdf[idx - 2] } else { &top_pdf[idx] };
            let pdf_base = if bottom { &base_bot_pdf[idx - 2] } else { &base_top_pdf[idx] };
            let expect_flip = mode.flips_footprint_text(rotation, bottom, 0);

            // Check all 3 live reference runs: direct Content::Reference, Content::Field(ref), and visible FieldRole::Reference.
            for (kind, got_run, base_run, pdf_run, pdf_base_run) in [
                ("direct", &got.0, &base.0, &pdf_got.0, &pdf_base.0),
                ("field_link", &got.1, &base.1, &pdf_got.1, &pdf_base.1),
                ("ref_field", &got.4, &base.4, &pdf_got.3, &pdf_base.3),
            ] {
                let tag = format!("{mode:?} {reference} rot={rotation} bottom={bottom} {kind}");
                if expect_flip {
                    assert_layout_flipped_in_place(got_run, base_run, &tag);
                    assert_pdf_flipped_in_place(pdf_run, pdf_base_run, &tag);
                } else {
                    assert_eq!(got_run, base_run, "{tag}: expected unchanged Layout run");
                    assert_eq!(pdf_run, pdf_base_run, "{tag}: expected unchanged PDF run");
                }
                let (ldx, ldy) = layout_reading_vec(got_run, bottom);
                let (pdx, pdy) = pdf_reading_vec(pdf_run);
                if rotation == 180 {
                    assert!(ldx > 100_000.0 && ldy.abs() < ldx, "{tag}: Layout 180° must read from bottom, got ({ldx:.1}, {ldy:.1})");
                    assert!(pdx > 1.0 && pdy.abs() < pdx, "{tag}: PDF 180° must read from bottom, got ({pdx:.3}, {pdy:.3})");
                } else {
                    match mode {
                        TextReadability::BottomOrRight => {
                            assert!(ldy > 100_000.0 && ldx.abs() < ldy, "{tag}: Layout 90° right must read up, got ({ldx:.1}, {ldy:.1})");
                            assert!(pdy > 1.0 && pdx.abs() < pdy, "{tag}: PDF 90° right must read up, got ({pdx:.3}, {pdy:.3})");
                        }
                        TextReadability::BottomOrLeft => {
                            assert!(ldy < -100_000.0 && ldx.abs() < -ldy, "{tag}: Layout 90° left must read down, got ({ldx:.1}, {ldy:.1})");
                            assert!(pdy < -1.0 && pdx.abs() < -pdy, "{tag}: PDF 90° left must read down, got ({pdx:.3}, {pdy:.3})");
                        }
                        TextReadability::Off => {}
                    }
                }
            }

            // Literal note, unrelated shape, and visible Value field must stay untouched in Layout and PDF.
            assert_eq!(got.2, base.2, "{mode:?} {reference}: literal note must not change in Layout");
            assert_eq!(got.3, base.3, "{mode:?} {reference}: shape must not change in Layout");
            assert_eq!(got.5, base.5, "{mode:?} {reference}: value field must not change in Layout");
            assert_eq!(pdf_got.2, pdf_base.2, "{mode:?} {reference}: literal note must not change in PDF");
            assert_eq!(pdf_got.4, pdf_base.4, "{mode:?} {reference}: value field must not change in PDF");
        }

        // Check millidegree precision: 90.5° flips in BOTH choices (Layout + PDF); 89.5° stays unchanged.
        let (got_905, got_895) = split_mdeg(&s);
        assert_layout_flipped_in_place(&got_905, &base_905, &format!("{mode:?} 90.5°"));
        assert_pdf_flipped_in_place(&pdf_905, &base_pdf_905, &format!("{mode:?} 90.5°"));
        assert!(layout_reading_vec(&got_905, false).1 < -100_000.0, "{mode:?} 90.5° Layout must flip to 270.5° (downward)");
        assert!(pdf_reading_vec(&pdf_905).1 < -0.5, "{mode:?} 90.5° PDF must flip to 270.5° (downward)");
        assert_eq!(got_895, base_895, "{mode:?} 89.5° Layout must stay unchanged");
        assert_eq!(pdf_895, base_pdf_895, "{mode:?} 89.5° PDF must stay unchanged");

        // Saving and reopening leaves stored footprint records and pinned definitions byte-identical.
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        let decoded = decode_documents(&saved).unwrap();
        assert_eq!(decoded.board.silkscreen, Some(settings), "decoded readability for {mode:?}");
        let reopened = encode_documents(decoded).unwrap();
        let board_path = crate::persistence::test_board_path(&baseline_docs);
        let base_board: Value = serde_json::from_slice(&baseline_docs[&board_path]).unwrap();
        let reopened_board: Value = serde_json::from_slice(&reopened[&board_path]).unwrap();
        assert_eq!(
            serde_json::to_vec(&reopened_board["footprints"]).unwrap(),
            serde_json::to_vec(&base_board["footprints"]).unwrap(),
            "stored footprints must stay byte-identical for {mode:?}"
        );
        for (path, base_bytes) in &baseline_docs {
            if path.contains("footprints/") {
                assert_eq!(reopened.get(path), Some(base_bytes), "pinned definition {path} must stay byte-identical for {mode:?}");
            }
        }
    }

    // Turning readability back Off restores exact Layout paths and byte-identical assembly PDF.
    apply(&mut s, crate::SET_SILKSCREEN, json!({"settings": Settings::default()}));
    for (idx, &(reference, _, bottom, _, _)) in cardinal_cases.iter().enumerate() {
        assert_eq!(split_cardinal(&s, reference, bottom), base_layout[idx], "Off Layout restored for {reference}");
    }
    assert_eq!(split_mdeg(&s), (base_905, base_895), "Off millidegree Layout restored");
    assert_eq!(view(&s).assembly_drawing(None, None).unwrap().bytes, baseline_pdf, "Off assembly PDF must be byte-identical to baseline");
}

/// Every stroked path of one PDF page's vector content, in order, with whether it is closed.
fn pdf_paths(objects: &[&str], page: usize) -> Vec<(Vec<[f64; 2]>, bool)> {
    let ink = vector_ink(objects, page).concat();
    let mut paths = Vec::new();
    let mut current = Vec::new();
    let mut closed = false;
    for line in ink.lines() {
        match line.split_whitespace().collect::<Vec<_>>().as_slice() {
            [x, y, "m" | "l"] => current.push([x.parse::<f64>().unwrap(), y.parse::<f64>().unwrap()]),
            ["h"] => closed = true,
            ["S" | "B"] => paths.push((std::mem::take(&mut current), std::mem::take(&mut closed))),
            _ => {}
        }
    }
    paths
}

/// The drawing is made from the origin it records: each page prints a datum cross centred on
/// the origin's point and a legend with its kind and board coordinates, so a placement-origin
/// drawing and a board-origin drawing of one board differ in bytes. By default the drawing uses
/// the board's placement origin, as the default placement file does.
#[test]
fn the_drawing_prints_the_origin_it_records() {
    use base64::Engine as _;
    let (mut s, _) = fixture();
    let board = view(&s).target.board;
    apply(&mut s, crate::SET_PLACEMENT_ORIGIN, json!({"board":board,"origin":{"kind":"outline_lower_left"}}));
    // The fixture outline spans x -5..25 mm and y -5..35 mm (Y down): its lower-left is (-5, 35).
    let placement = OriginRecord::new(crate::board::origin::OriginKind::PlacementOrigin, Point { x_nm: -5_000_000, y_nm: 35_000_000 });
    assert_eq!(view(&s).placement_origin().unwrap().record().unwrap(), placement);
    let by_default = view(&s).assembly_drawing(None, None).unwrap();
    let placement = placement.with_bottom(BottomSide::ViewedFromBottom);
    assert_eq!(by_default.origin, placement);
    use crate::board::origin::{Axes, Units};
    let foreign = OriginRecord { units: Some(Units::In), axes: Some(Axes::RightDown), bottom_side: None, ..placement };
    let incomplete = OriginRecord { units: None, axes: None, ..foreign };
    for input in [foreign, incomplete] {
        let drawing = view(&s).assembly_drawing_with_origin(None, None, input).unwrap();
        assert_eq!(drawing.origin, placement);
        assert_eq!(drawing.bytes, by_default.bytes);
    }
    let at_board_zero = view(&s).assembly_drawing_with_origin(None, None, OriginRecord::board_origin()).unwrap();
    assert_eq!(at_board_zero.origin, OriginRecord::board_origin().with_bottom(BottomSide::ViewedFromBottom));
    assert_ne!(by_default.bytes, at_board_zero.bytes, "the printed origin changes the file");

    // Where the cross sits as a fraction of the outline's page box, per page: x from the left
    // edge, y from the bottom edge. The bottom page is mirrored left to right.
    let check = |drawing: &AssemblyDrawing, legend: &str, fractions: [[f64; 2]; 2]| {
        let objects = objects(&drawing.bytes);
        let pages = kids(&objects);
        assert_eq!(pages.len(), 2);
        for (page, [fx, fy]) in pages.into_iter().zip(fractions) {
            let texts: Vec<_> = text_runs(&objects, page).into_iter().map(|(text, _)| text).collect();
            assert!(texts.iter().any(|text| text == legend), "{legend} in {texts:?}");
            let paths = pdf_paths(&objects, page);
            let (outline, closed) = &paths[0];
            assert!(*closed, "the Board Outline is drawn first");
            let (cross, closed) = paths.last().unwrap();
            assert!(!*closed && cross.len() == 5, "the datum cross is the last stroke: {cross:?}");
            let [left, right] = [outline.iter().map(|p| p[0]).fold(f64::MAX, f64::min), outline.iter().map(|p| p[0]).fold(f64::MIN, f64::max)];
            let [bottom, top] = [outline.iter().map(|p| p[1]).fold(f64::MAX, f64::min), outline.iter().map(|p| p[1]).fold(f64::MIN, f64::max)];
            let expected = [left + fx * (right - left), bottom + fy * (top - bottom)];
            let centre = cross[2];
            assert!((centre[0] - expected[0]).abs() < 1e-3 && (centre[1] - expected[1]).abs() < 1e-3, "cross at {centre:?}, origin at {expected:?}");
            assert_eq!([cross[0][1], cross[1][1]], [centre[1]; 2], "horizontal arm");
            assert_eq!([cross[3][0], cross[4][0]], [centre[0]; 2], "vertical arm");
        }
    };
    // The outline's lower-left corner: left and bottom on the top page, right and bottom when mirrored.
    check(&by_default, "Origin: placement_origin (-5.000000 mm, 35.000000 mm)", [[0., 0.], [1., 0.]]);
    // Board zero is 5 mm from the left of the 30 mm outline and 35 mm above the bottom of its 40 mm.
    check(&at_board_zero, "Origin: board_origin (0.000000 mm, 0.000000 mm)", [[5. / 30., 35. / 40.], [25. / 30., 35. / 40.]]);

    // The command prints and reports the same origin: placement_origin by default.
    let reply = s.execute(EXPORT_ASSEMBLY_DRAWING, &json!({})).unwrap();
    assert_eq!(reply["origin"], json!(placement));
    let reply = s.execute(EXPORT_ASSEMBLY_DRAWING, &json!({"origin":"board_origin"})).unwrap();
    assert_eq!(reply["origin"], json!(at_board_zero.origin));
    let bytes = base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap();
    assert_eq!(bytes, at_board_zero.bytes);
}

/// A distant origin never shrinks the board: nearby same-side references stay legibly separated,
/// and each page marks the off-page datum with an outward direction arrow on the drawing boundary
/// plus its exact coordinates, mirrored on the bottom page.
#[test]
fn a_far_origin_stays_on_the_page() {
    let (mut s, _) = bare_board();
    let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let p = |x: i64, y: i64| json!({"x_nm": x, "y_nm": y});
    apply(
        &mut s,
        crate::ADD_DRAWING,
        json!({"layer": outline_layer, "points": [p(0, 0), p(10_000_000, 0), p(10_000_000, 10_000_000), p(0, 10_000_000)], "closed": true, "stroke_nm": 150_000}),
    );
    add_resistor(&mut s, 0, Point { x_nm: 4_000_000, y_nm: 5_000_000 }, "front");
    add_resistor(&mut s, 10_000_000, Point { x_nm: 6_000_000, y_nm: 5_000_000 }, "front");
    add_resistor(&mut s, 20_000_000, Point { x_nm: 5_000_000, y_nm: 5_000_000 }, "back");

    let near = view(&s).assembly_drawing_with_origin(None, None, OriginRecord::board_origin()).unwrap();
    let far = OriginRecord::new(crate::board::origin::OriginKind::PlacementOrigin, Point { x_nm: 0, y_nm: 980_000_000 });
    let remote = view(&s).assembly_drawing_with_origin(None, None, far).unwrap();
    assert_eq!(remote.origin, far.with_bottom(BottomSide::ViewedFromBottom));
    assert_eq!(remote.bytes, view(&s).assembly_drawing_with_origin(None, None, far).unwrap().bytes, "deterministic bytes");

    let near_objects = objects(&near.bytes);
    let remote_objects = objects(&remote.bytes);
    let near_pages = kids(&near_objects);
    let remote_pages = kids(&remote_objects);
    assert_eq!(remote_pages.len(), 2);

    let outline_size = |objs: &[&str], page: usize| {
        let (path, closed) = &pdf_paths(objs, page)[0];
        assert!(*closed);
        let width = path.iter().map(|p| p[0]).fold(f64::MIN, f64::max) - path.iter().map(|p| p[0]).fold(f64::MAX, f64::min);
        let height = path.iter().map(|p| p[1]).fold(f64::MIN, f64::max) - path.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
        [width, height]
    };
    let near_size = outline_size(&near_objects, near_pages[0]);
    let remote_size = outline_size(&remote_objects, remote_pages[0]);
    assert!(
        (remote_size[0] - near_size[0]).abs() < 1e-3 && (remote_size[1] - near_size[1]).abs() < 1e-3,
        "remote origin must not shrink the board: near={near_size:?}, remote={remote_size:?}"
    );

    let find_text = |objs: &[&str], page: usize, label: &str| {
        text_runs(objs, page).into_iter().find(|(text, _)| text == label).unwrap_or_else(|| panic!("{label} missing")).1
    };
    let near_r1 = find_text(&near_objects, near_pages[0], "R1");
    let near_r2 = find_text(&near_objects, near_pages[0], "R2");
    let remote_r1 = find_text(&remote_objects, remote_pages[0], "R1");
    let remote_r2 = find_text(&remote_objects, remote_pages[0], "R2");
    let near_gap = (near_r2[4] - near_r1[4]).abs();
    let remote_gap = (remote_r2[4] - remote_r1[4]).abs();
    assert!((remote_gap - near_gap).abs() < 1e-3, "reference spacing must match on-page fit: near={near_gap}, remote={remote_gap}");
    assert!(remote_gap > 40., "2 mm same-baseline references must stay legibly separated, got {remote_gap} pt");

    let legend = "Origin: placement_origin (0.000000 mm, 980.000000 mm)";
    let callout = "Origin off-page: placement_origin (0.000000 mm, 980.000000 mm)";
    let mut horiz_dirs = Vec::new();
    for page in remote_pages {
        let texts: Vec<_> = text_runs(&remote_objects, page).into_iter().map(|(text, _)| text).collect();
        assert!(texts.iter().any(|text| text == legend), "{legend} in {texts:?}");
        assert!(texts.iter().any(|text| text == callout), "{callout} in {texts:?}");
        let (arrow, closed) = pdf_paths(&remote_objects, page).pop().unwrap();
        assert!(!closed && arrow.len() == 5, "off-page datum arrow: {arrow:?}");
        let [edge, tip] = [arrow[0], arrow[1]];
        assert!((MARGIN - 1e-6..=PAPER[0] - MARGIN + 1e-6).contains(&edge[0]), "edge x: {edge:?}");
        assert!((MARGIN - 1e-6..=PAPER[1] - MARGIN - TITLE_BAND + 1e-6).contains(&edge[1]), "edge y: {edge:?}");
        assert!((0.0..=PAPER[0]).contains(&tip[0]) && (0.0..=PAPER[1]).contains(&tip[1]), "tip inside page: {tip:?}");
        assert!(tip[1] < edge[1], "origin at Y=980 mm lies below the 0..10 mm board: {arrow:?}");
        horiz_dirs.push(tip[0] - edge[0]);
    }
    assert!(horiz_dirs[0] < 0. && horiz_dirs[1] > 0., "bottom page mirrors horizontal datum direction: {horiz_dirs:?}");

    // Also verify a top/side off-page datum (board far from origin in upper-right/upper-left).
    let (s_fix, _) = fixture();
    let upper = OriginRecord::new(crate::board::origin::OriginKind::PlacementOrigin, Point { x_nm: 200_000_000, y_nm: -100_000_000 });
    let upper_drawing = view(&s_fix).assembly_drawing_with_origin(None, None, upper).unwrap();
    let upper_objects = objects(&upper_drawing.bytes);
    for page in kids(&upper_objects) {
        let texts: Vec<_> = text_runs(&upper_objects, page).into_iter().map(|(text, _)| text).collect();
        assert!(texts.iter().any(|text| text == "Origin off-page: placement_origin (200.000000 mm, -100.000000 mm)"), "{texts:?}");
        let (arrow, closed) = pdf_paths(&upper_objects, page).pop().unwrap();
        assert!(!closed && arrow.len() == 5);
        for pt in arrow {
            assert!(
                (0.0..=PAPER[0]).contains(&pt[0]) && (0.0..=PAPER[1] - MARGIN - TITLE_LINE - TITLE / 2.).contains(&pt[1]),
                "clear of title: {pt:?}"
            );
        }
    }
}

/// Replace the pinned definition of the placement at `index` by an edited copy at a revision no
/// other copy of that definition uses, as a library update would pin it.
fn edit_placed_definition(s: &mut Session, index: usize, edit: impl FnOnce(&mut crate::board::definition::FootprintDefinition)) {
    use std::sync::Arc;
    let mut snapshot = s.snapshot().unwrap();
    let physical = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
    let key = physical.footprints()[index].key().unwrap();
    let mut definition = physical.definitions[&key].as_ref().clone();
    let latest = physical.definitions.keys().filter(|(library, id, _)| *library == key.0 && *id == key.1).map(|(_, _, revision)| *revision).max();
    definition.revision = latest.unwrap() + 1;
    edit(&mut definition);
    physical.footprints[index].definition_revision = definition.revision;
    physical.definitions.insert((key.0, key.1, definition.revision), Arc::new(definition));
    s.open_snapshot(snapshot);
}

/// The local centre of the courtyard the outline-source fixture gives its second part, away from
/// the centre of its pads.
const COURTYARD_CENTRE: Point = Point { x_nm: 400_000, y_nm: -200_000 };

/// The outlined board with three front parts on the 0402 resistor footprint, in placement order:
/// the first keeps its fabrication outline (and its larger courtyard), the second has only a
/// courtyard, moved to [`COURTYARD_CENTRE`], and the third, turned a quarter turn, has neither.
fn outline_source_fixture() -> Session {
    use crate::board::definition::GraphicPurpose;
    let (mut s, _) = bare_board();
    outline(&mut s);
    for x_nm in [2_000_000, 10_000_000, 18_000_000] {
        add_resistor(&mut s, x_nm, Point { x_nm, y_nm: 10_000_000 }, "front");
    }
    let footprint = view(&s).footprint_ids().last().unwrap();
    apply(&mut s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":18_000_000,"y_nm":10_000_000,"rotation":90,"side":"front"}));
    edit_placed_definition(&mut s, 1, |definition| {
        definition.graphics.retain(|graphic| graphic.purpose == GraphicPurpose::Courtyard);
        definition.artwork.retain(|artwork| artwork.purpose == GraphicPurpose::Courtyard);
        definition.layer_artwork.clear();
        for graphic in &mut definition.graphics {
            graphic.center = COURTYARD_CENTRE;
        }
    });
    edit_placed_definition(&mut s, 2, |definition| {
        definition.graphics.clear();
        definition.artwork.clear();
        definition.layer_artwork.clear();
    });
    s
}

/// The least X, least Y, greatest X and greatest Y of `points`.
fn extent<'a>(points: impl IntoIterator<Item = &'a Point>) -> [i64; 4] {
    points.into_iter().fold([i64::MAX, i64::MAX, i64::MIN, i64::MIN], |[left, top, right, bottom], point| {
        [left.min(point.x_nm), top.min(point.y_nm), right.max(point.x_nm), bottom.max(point.y_nm)]
    })
}

/// The outline of each part comes from its fabrication shape, else its courtyard, else the
/// bounding box of its pads, which turns with the part; each reference designator is centred on
/// the outline printed for it within 0.01 mm.
#[test]
fn outline_source_order_is_fabrication_then_courtyard_then_bounds() {
    use crate::board::definition::GraphicPurpose;
    let s = outline_source_fixture();
    let board = view(&s);
    let footprints: Vec<_> = board.footprints().collect();
    let parts = board.assembly_parts(None);
    assert_eq!(parts.len(), 3);
    let drawn = |index: usize, purpose: GraphicPurpose| -> Vec<(Vec<Point>, bool)> {
        footprints[index]
            .graphics
            .iter()
            .filter(|graphic| graphic.purpose == purpose && !graphic.reference)
            .map(|graphic| (graphic.points.clone(), graphic.closed))
            .collect()
    };

    // The fabrication shape wins over the courtyard the part also has.
    assert!(!drawn(0, GraphicPurpose::Courtyard).is_empty(), "the first part also has a courtyard");
    assert_eq!(drawn(0, GraphicPurpose::Fabrication).len(), 1);
    assert_eq!(parts[0].outlines, drawn(0, GraphicPurpose::Fabrication), "the fabrication shape is the outline");

    // Without a fabrication shape, the courtyard is the outline.
    assert!(drawn(1, GraphicPurpose::Fabrication).is_empty());
    assert_eq!(drawn(1, GraphicPurpose::Courtyard).len(), 1);
    assert_eq!(parts[1].outlines, drawn(1, GraphicPurpose::Courtyard), "the courtyard is the outline");

    // With neither, one closed rectangle bounds the pads' copper, turned with the part.
    assert!(drawn(2, GraphicPurpose::Fabrication).is_empty() && drawn(2, GraphicPurpose::Courtyard).is_empty());
    let [(rectangle, closed)] = parts[2].outlines.as_slice() else { panic!("one bounding box: {:?}", parts[2].outlines) };
    assert!(*closed && rectangle.len() == 4, "a closed rectangle: {rectangle:?}");
    let copper: Vec<Point> = footprints[2].pads.iter().filter_map(|pad| pad.copper).flatten().collect();
    assert_eq!(copper.len(), 8, "both pads have copper");
    let [left, top, right, bottom] = extent(rectangle);
    for (got, want) in [left, top, right, bottom].into_iter().zip(extent(&copper)) {
        assert!((got - want).abs() <= 1_000, "the box bounds the pads: {rectangle:?} against {copper:?}");
    }
    assert!(right - left < bottom - top, "the quarter-turned part's box is taller than wide: {rectangle:?}");

    // Each designator is centred on its own outline within 0.01 mm.
    for (part, footprint) in parts.iter().zip(&footprints) {
        let label = part.label.as_ref().expect("every part has a reference");
        let [left, top, right, bottom] = extent(part.outlines.iter().flat_map(|(points, _)| points));
        let centre = Point { x_nm: left + (right - left) / 2, y_nm: top + (bottom - top) / 2 };
        assert!(
            (label.at.x_nm - centre.x_nm).abs() <= 10_000 && (label.at.y_nm - centre.y_nm).abs() <= 10_000,
            "{} sits at {:?}, its outline is centred on {centre:?}",
            label.text,
            label.at
        );
        assert_eq!(label.text, footprint.reference);
    }
    // The courtyard, not the pads, centres the second designator.
    let position = footprints[1].position;
    let expected = Point { x_nm: position.x_nm + COURTYARD_CENTRE.x_nm, y_nm: position.y_nm + COURTYARD_CENTRE.y_nm };
    assert_eq!(parts[1].label.as_ref().unwrap().at, expected);

    // The page prints the Board Outline and the three part outlines, all closed, the same each time.
    let drawing = board.assembly_drawing(None, None).unwrap();
    assert_eq!(drawing.sides, [Side::Front]);
    let objects = objects(&drawing.bytes);
    assert_eq!(path_counts(&objects, kids(&objects)[0]), (5, 4));
    let text: Vec<_> = text_runs(&objects, kids(&objects)[0]).into_iter().map(|(text, _)| text).collect();
    for footprint in &footprints {
        assert!(text.iter().any(|line| *line == footprint.reference), "{} is searchable text: {text:?}", footprint.reference);
    }
    assert_eq!(drawing, view(&s).assembly_drawing(None, None).unwrap());
}

/// An authored assembly label position still places the designator; the courtyard only centres an
/// unset one, and the courtyard stays the outline.
#[test]
fn an_authored_assembly_label_wins_over_the_courtyard_centre() {
    use crate::board::definition::{AssemblyLabel, GraphicPurpose};
    let mut s = outline_source_fixture();
    let authored = Point { x_nm: -300_000, y_nm: 100_000 };
    edit_placed_definition(&mut s, 1, |definition| {
        definition.assembly_label = Some(AssemblyLabel { position: Some(authored), ..Default::default() });
    });
    let board = view(&s);
    let footprint = board.footprints().nth(1).unwrap();
    let parts = board.assembly_parts(None);
    let at = parts[1].label.as_ref().unwrap().at;
    assert_eq!(at, Point { x_nm: footprint.position.x_nm + authored.x_nm, y_nm: footprint.position.y_nm + authored.y_nm });
    let courtyard: Vec<_> = footprint
        .graphics
        .iter()
        .filter(|graphic| graphic.purpose == GraphicPurpose::Courtyard)
        .map(|graphic| (graphic.points.clone(), graphic.closed))
        .collect();
    assert_eq!(parts[1].outlines, courtyard);
}

/// A part on the bottom with neither a fabrication shape nor a courtyard gets its pads' bounding
/// box mirrored with the part, and its designator centred on it.
#[test]
fn a_bottom_part_without_fabrication_or_courtyard_prints_its_mirrored_bounds() {
    let (mut s, _) = fixture();
    edit_definition(&mut s, true, |definition| {
        definition.graphics.clear();
        definition.artwork.clear();
        definition.layer_artwork.clear();
        // Move one pad right so the pads' centre is off the origin.
        definition.pads[1].center.x_nm += 3_000_000;
    });
    let board = view(&s);
    let (part, footprint) = board.assembly_parts(None).into_iter().zip(board.footprints()).find(|(_, footprint)| footprint.bottom).unwrap();
    let [(rectangle, true)] = part.outlines.as_slice() else { panic!("one closed bounding box: {:?}", part.outlines) };
    let copper: Vec<Point> = footprint.pads.iter().filter_map(|pad| pad.copper).flatten().collect();
    let [left, top, right, bottom] = extent(rectangle);
    for (got, want) in [left, top, right, bottom].into_iter().zip(extent(&copper)) {
        assert!((got - want).abs() <= 1_000, "the box bounds the mirrored pads: {rectangle:?} against {copper:?}");
    }
    assert!(right - left > bottom - top, "an unturned 0402 is wider than tall: {rectangle:?}");
    let centre = Point { x_nm: left + (right - left) / 2, y_nm: top + (bottom - top) / 2 };
    assert!(centre.x_nm < footprint.position.x_nm, "seen from the top, the mirrored body lies left of the origin: {centre:?}");
    let at = part.label.as_ref().unwrap().at;
    assert!((at.x_nm - centre.x_nm).abs() <= 10_000 && (at.y_nm - centre.y_nm).abs() <= 10_000, "{at:?} against {centre:?}");
    let drawing = board.assembly_drawing(None, None).unwrap();
    let objects = objects(&drawing.bytes);
    assert_eq!(drawing.sides, [Side::Front, Side::Back]);
    assert_eq!(path_counts(&objects, kids(&objects)[1]), (3, 2), "the Board Outline, datum and the box");
}

#[test]
fn bounds_fallback_mirrors_mounting_pad_artwork_and_centres_the_label() {
    use crate::{
        board::user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
        library_graphics::{Geometry, Graphic},
    };
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let copper = |side, end| Artwork::Shape {
        layer: LayerRef::Copper { side, owner: CopperOwner::Pad { number: "2".into() } },
        shape: Graphic { geometry: Geometry::Rectangle { min: point(500_000, -100_000), max: point(end, 100_000) }, stroke_nm: 0, fill: Fill::Solid },
    };
    let (mut s, _) = bare_board();
    outline(&mut s);
    let origin = point(10_000_000, 10_000_000);
    add_resistor(&mut s, 10_000_000, origin, "back");
    edit_placed_definition(&mut s, 0, |definition| {
        definition.format = crate::board::definition::CURRENT_FORMAT.into();
        definition.graphics.clear();
        definition.artwork.clear();
        definition.layer_artwork = vec![copper(LocalSide::Mounting, 2_025_000), copper(LocalSide::Opposite, 4_000_000)];
    });
    let parts = view(&s).assembly_parts(None);
    let [(rectangle, true)] = parts[0].outlines.as_slice() else { panic!("expected one closed outline") };
    // Local X spans the left land at -0.825 mm to the mounting artwork at +2.025 mm.
    for (got, want) in extent(rectangle).into_iter().zip([7_975_000, 9_700_000, 10_825_000, 10_300_000]) {
        assert!((got - want).abs() <= 1_000, "mirrored pad and artwork bounds: {rectangle:?}");
    }
    let at = parts[0].label.as_ref().unwrap().at;
    assert!((at.x_nm - 9_400_000).abs() <= 1_000 && (at.y_nm - 10_000_000).abs() <= 1_000, "{at:?}");
}

/// Opposite-side fabrication layer artwork does not print on the part's side, does not suppress
/// the courtyard or pad-bounds fallbacks, and does not pull an unset assembly label away from
/// the mounting-side body; non-body text on the mounting Fabrication layer and authored assembly
/// label positions are retained.
#[test]
fn opposite_fabrication_artwork_falls_back_to_courtyard_then_bounds_and_keeps_mounting_centre() {
    use crate::{
        board::{
            definition::{AssemblyLabel, CURRENT_FORMAT, GraphicPurpose},
            drawing::VerticalAlign,
            user_artwork::{Artwork, Content, LayerRef, LocalSide, TechnicalPurpose, Text, TextStyle},
        },
        library_graphics::{Geometry, Graphic},
    };
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let fab_shape = |side, min, max| Artwork::Shape {
        layer: LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side },
        shape: Graphic { geometry: Geometry::Rectangle { min, max }, stroke_nm: 100_000, fill: Fill::None },
    };
    let mounting_note = Artwork::Text {
        layer: LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side: LocalSide::Mounting },
        text: Text {
            at: point(0, -1_500_000),
            style: TextStyle {
                height_nm: 800_000,
                width_nm: 800_000,
                stroke_nm: 120_000,
                rotation_mdeg: 0,
                horizontal: Some(TextAlign::Middle),
                vertical: Some(VerticalAlign::Middle),
                mirrored: false,
            },
            content: Content::Literal { value: "NOTE".into() },
        },
    };
    let opposite_offset = fab_shape(LocalSide::Opposite, point(12_000_000, 6_000_000), point(16_000_000, 10_000_000));

    // Case 1: opposite-only fabrication artwork plus a courtyard and mounting-side non-body text.
    let (mut s, _) = bare_board();
    outline(&mut s);
    add_resistor(&mut s, 10_000_000, point(10_000_000, 10_000_000), "front");
    edit_placed_definition(&mut s, 0, |definition| {
        definition.format = CURRENT_FORMAT.into();
        definition.graphics.retain(|graphic| graphic.purpose == GraphicPurpose::Courtyard);
        definition.artwork.clear();
        for graphic in &mut definition.graphics {
            graphic.center = COURTYARD_CENTRE;
        }
        definition.layer_artwork = vec![opposite_offset.clone(), mounting_note.clone()];
    });
    let board = view(&s);
    let footprint = board.footprints().next().unwrap();
    let position = footprint.position;
    let fab_layer = board.layers().iter().find(|layer| layer.purpose == LayerPurpose::Fabrication && layer.side == Some(Side::Front)).unwrap().id;
    let note_paths: Vec<_> =
        footprint.user_graphics.iter().filter(|path| path.layer == fab_layer).map(|path| (path.points.clone(), path.closed)).collect();
    assert!(!note_paths.is_empty(), "non-body text stays on the mounting Fabrication layer");
    let courtyard: Vec<_> = footprint
        .graphics
        .iter()
        .filter(|graphic| graphic.purpose == GraphicPurpose::Courtyard && !graphic.reference)
        .map(|graphic| (graphic.points.clone(), graphic.closed))
        .collect();
    assert_eq!(courtyard.len(), 1);
    let parts = board.assembly_parts(None);
    assert_eq!(parts[0].outlines, [note_paths.as_slice(), courtyard.as_slice()].concat(), "courtyard prints alongside non-body text");
    let expected_courtyard = point(position.x_nm + COURTYARD_CENTRE.x_nm, position.y_nm + COURTYARD_CENTRE.y_nm);
    assert_eq!(parts[0].label.as_ref().unwrap().at, expected_courtyard, "unset label centres on the courtyard");

    // An authored label position still wins over the courtyard fallback.
    let authored = point(-300_000, 250_000);
    edit_placed_definition(&mut s, 0, |definition| {
        definition.assembly_label = Some(AssemblyLabel { position: Some(authored), ..Default::default() });
    });
    let parts = view(&s).assembly_parts(None);
    assert_eq!(
        parts[0].label.as_ref().unwrap().at,
        point(position.x_nm + authored.x_nm, position.y_nm + authored.y_nm),
        "authored label position survives"
    );

    // Case 2: removing the courtyard falls back to pad bounds while retaining non-body text.
    edit_placed_definition(&mut s, 0, |definition| {
        definition.graphics.clear();
        definition.assembly_label = None;
        definition.pads[1].center.x_nm += 2_000_000;
    });
    let board = view(&s);
    let footprint = board.footprints().next().unwrap();
    let parts = board.assembly_parts(None);
    assert_eq!(parts[0].outlines.len(), note_paths.len() + 1, "non-body text plus one pad bounding box");
    let (rectangle, closed) = parts[0].outlines.last().unwrap();
    assert!(*closed && rectangle.len() == 4, "a closed rectangle: {rectangle:?}");
    let copper: Vec<Point> = footprint.pads.iter().filter_map(|pad| pad.copper).flatten().collect();
    let [left, top, right, bottom] = extent(rectangle);
    for (got, want) in [left, top, right, bottom].into_iter().zip(extent(&copper)) {
        assert!((got - want).abs() <= 1_000, "the box bounds the pads: {rectangle:?} against {copper:?}");
    }
    let bounds_centre = point(left + (right - left) / 2, top + (bottom - top) / 2);
    let label_at = parts[0].label.as_ref().unwrap().at;
    assert!((label_at.x_nm - bounds_centre.x_nm).abs() <= 10_000 && (label_at.y_nm - bounds_centre.y_nm).abs() <= 10_000);

    // Case 3: offset opposite-side fabrication artwork alongside mounting-side fabrication artwork.
    let mounting_box = fab_shape(LocalSide::Mounting, point(-1_000_000, -500_000), point(3_000_000, 1_500_000));
    edit_placed_definition(&mut s, 0, |definition| {
        definition.layer_artwork = vec![opposite_offset, mounting_box];
    });
    let board = view(&s);
    let footprint = board.footprints().next().unwrap();
    let parts = board.assembly_parts(None);
    let [(outline_points, true)] = parts[0].outlines.as_slice() else {
        panic!("only the mounting-side fabrication outline prints: {:?}", parts[0].outlines)
    };
    let [left, top, right, bottom] = extent(outline_points);
    let mounting_centre = point(left + (right - left) / 2, top + (bottom - top) / 2);
    assert_eq!(mounting_centre, point(footprint.position.x_nm + 1_000_000, footprint.position.y_nm + 500_000));
    assert_eq!(parts[0].label.as_ref().unwrap().at, mounting_centre, "offset opposite artwork does not shift the unset label");
    let drawing = board.assembly_drawing(None, None).unwrap();
    let objects = objects(&drawing.bytes);
    assert_eq!(path_counts(&objects, kids(&objects)[0]), (3, 2), "the Board Outline, datum and the mounting-side fabrication outline");
}

/// A bounds-only footprint with a board-local pad override calculates its fallback rectangle and
/// unset assembly label centre from the placement's effective pads together with the definition's
/// non-plated holes and mechanical slots, rotating and mirroring cleanly with the part.
#[test]
fn bounds_fallback_uses_effective_pad_overrides_with_holes_and_slots() {
    use crate::board::definition::{AssemblyLabel, CURRENT_FORMAT, CircularNpth};
    use crate::board::padstack::SET_PAD_PROPERTIES;
    use crate::board::slot::MechanicalSlot;
    let point = |x_nm, y_nm| Point { x_nm, y_nm };

    // Case 1: rotated front bounds-only 0402 whose right pad is widened from 0.6 mm to 1.2 mm.
    let mut s = outline_source_fixture();
    let fp_id = view(&s).footprints().nth(2).unwrap().id;
    let orig_box = view(&s).assembly_parts(None)[2].outlines[0].0.clone();
    let [_, orig_top, _, orig_bottom] = extent(&orig_box);
    let mut widened = view(&s).pad_properties(&fp_id, "2").unwrap().effective.clone();
    widened.width_nm = 1_200_000;
    apply(&mut s, SET_PAD_PROPERTIES, json!({"footprint": fp_id, "pad": "2", "properties": widened}));

    let board = view(&s);
    let footprint = board.footprints().nth(2).unwrap();
    let parts = board.assembly_parts(None);
    let [(rectangle, true)] = parts[2].outlines.as_slice() else { panic!("one closed bounding box: {:?}", parts[2].outlines) };
    assert_eq!(rectangle.len(), 4);
    let copper: Vec<Point> = footprint.pads.iter().filter_map(|pad| pad.copper).flatten().collect();
    let [left, top, right, bottom] = extent(rectangle);
    for (got, want) in [left, top, right, bottom].into_iter().zip(extent(&copper)) {
        assert!((got - want).abs() <= 1_000, "the box encloses the overridden pads: {rectangle:?} against {copper:?}");
    }
    assert!(
        ((bottom - top) - (orig_bottom - orig_top) - 300_000).abs() <= 1_000,
        "widening the rotated pad by 0.6 mm extends the turned box by 0.3 mm: before={}, after={}",
        orig_bottom - orig_top,
        bottom - top
    );
    let centre = point(left + (right - left) / 2, top + (bottom - top) / 2);
    let label_at = parts[2].label.as_ref().unwrap().at;
    assert!(
        (label_at.x_nm - centre.x_nm).abs() <= 10_000 && (label_at.y_nm - centre.y_nm).abs() <= 10_000,
        "unset label centres on the updated bounds: {label_at:?} vs {centre:?}"
    );
    assert_ne!(label_at, footprint.position, "widening one pad shifts the unset label off the origin");

    // Clearing the pad override restores the library bounds.
    apply(&mut s, SET_PAD_PROPERTIES, json!({"footprint": fp_id, "pad": "2", "properties": null}));
    let reset_box = view(&s).assembly_parts(None)[2].outlines[0].0.clone();
    let [_, reset_top, _, reset_bottom] = extent(&reset_box);
    assert!(((reset_bottom - reset_top) - (orig_bottom - orig_top)).abs() <= 1_000, "resetting restores the library bounds");

    // Case 2: mirrored bottom bounds-only part with a pad override, a non-plated hole and a slot.
    let (mut s, _) = bare_board();
    outline(&mut s);
    add_resistor(&mut s, 10_000_000, point(10_000_000, 10_000_000), "back");
    edit_placed_definition(&mut s, 0, |definition| {
        definition.format = CURRENT_FORMAT.into();
        definition.graphics.clear();
        definition.artwork.clear();
        definition.layer_artwork.clear();
        definition.non_plated_holes.push(CircularNpth {
            center: point(-1_500_000, 0),
            diameter_nm: 500_000,
            machining: Vec::new(),
            finished_hole: None,
        });
        definition.mechanical_slots.push(MechanicalSlot {
            center: point(0, 1_000_000),
            width_nm: 400_000,
            length_nm: 1_000_000,
            rotation_mdeg: 0,
            mounting_mask: false,
            opposite_mask: false,
        });
    });
    let bottom_id = view(&s).footprints().next().unwrap().id;
    let mut widened = view(&s).pad_properties(&bottom_id, "2").unwrap().effective.clone();
    widened.width_nm = 1_200_000;
    apply(&mut s, SET_PAD_PROPERTIES, json!({"footprint": bottom_id, "pad": "2", "properties": widened}));

    let board = view(&s);
    let footprint = board.footprints().next().unwrap();
    let position = footprint.position;
    let parts = board.assembly_parts(None);
    let [(rectangle, true)] = parts[0].outlines.as_slice() else { panic!("one closed bounding box: {:?}", parts[0].outlines) };
    let [left, top, right, bottom] = extent(rectangle);
    // Local bounds [-1.75 mm, +1.125 mm] x [-0.3 mm, +1.2 mm], mirrored in X for the bottom side.
    let expected = [position.x_nm - 1_125_000, position.y_nm - 300_000, position.x_nm + 1_750_000, position.y_nm + 1_200_000];
    for (got, want) in [left, top, right, bottom].into_iter().zip(expected) {
        assert!((got - want).abs() <= 1_000, "mirrored box encloses overridden pad, hole and slot: {rectangle:?} vs {expected:?}");
    }
    for corner in footprint.pads.iter().filter_map(|pad| pad.copper).flatten() {
        assert!(
            corner.x_nm >= left - 1_000 && corner.x_nm <= right + 1_000 && corner.y_nm >= top - 1_000 && corner.y_nm <= bottom + 1_000,
            "placed copper {corner:?} must lie inside fallback rectangle {rectangle:?}"
        );
    }
    let centre = point(left + (right - left) / 2, top + (bottom - top) / 2);
    let label_at = parts[0].label.as_ref().unwrap().at;
    assert!((label_at.x_nm - centre.x_nm).abs() <= 10_000 && (label_at.y_nm - centre.y_nm).abs() <= 10_000, "{label_at:?} vs {centre:?}");
    let drawing = board.assembly_drawing(None, None).unwrap();
    assert_eq!(drawing.sides, [Side::Back]);
    let objects = objects(&drawing.bytes);
    assert_eq!(path_counts(&objects, kids(&objects)[0]), (3, 2), "the Board Outline, datum and the mirrored box");

    // An authored assembly label position still stays fixed when a pad override is active.
    let authored = point(-200_000, 150_000);
    edit_placed_definition(&mut s, 0, |definition| {
        definition.assembly_label = Some(AssemblyLabel { position: Some(authored), ..Default::default() });
    });
    let board = view(&s);
    assert!(board.pad_properties(&bottom_id, "2").unwrap().overridden);
    let parts = board.assembly_parts(None);
    assert_eq!(
        parts[0].label.as_ref().unwrap().at,
        point(position.x_nm + 200_000, position.y_nm + 150_000),
        "authored label position survives active pad override"
    );
}
