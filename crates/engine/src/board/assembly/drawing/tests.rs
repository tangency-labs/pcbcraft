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
    // The outline and the side's one fabrication rectangle are the closed paths.
    assert_eq!(path_counts(&objects, pages[0]), (2, 2));
    assert_eq!(path_counts(&objects, pages[1]), (2, 2));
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
        assert_eq!(path_counts(&objects, page), (3, 2), "the open note path is one more stroke");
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
    assert_eq!(sizes, ["12.00000", "12.00000", "4.00000"], "the title, project name, then R1");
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
    assert_eq!(path_counts(&objects, pages[0]), (3, 3), "the outline, the rectangle and the artwork outline");
    assert_eq!(path_counts(&objects, pages[1]), (2, 2), "the bottom page keeps only R2");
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
    assert_eq!((strokes(&base), strokes(&lite)), (vec![2, 2], vec![4, 2]), "two lines over R1, on top");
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
