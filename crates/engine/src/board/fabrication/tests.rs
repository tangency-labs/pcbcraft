use super::*;
use crate::board::{
    drc::tests::outline,
    geometry::Contour,
    track::tests::{copper_layers, route, route_with_vias, routed_fixture, view},
};
use std::io::Read as _;

mod circular;
mod hole_tolerance;
mod outline_arcs;
mod panels;

/// Two identical lands exercise aperture reuse as their placement rotates and flips.
fn aperture_fixture(shape: PadShape, width: i64, height: i64, pad_rotation: u16, rotation: u16, bottom: bool) -> Session {
    aperture_fixture_with_pads(&std::array::from_fn::<_, 2, _>(|_| (shape.clone(), width, height, pad_rotation)), rotation, bottom)
}

/// Author lands through the library editor, load its production encoding, then assign
/// and place the package through the same commands used by live and headless clients.
fn aperture_fixture_with_pads(pads: &[(PadShape, i64, i64, u16)], rotation: u16, bottom: bool) -> Session {
    aperture_fixture_at(pads, rotation, bottom, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 30_000_001, y_nm: -25_000_003 }, None, None)
}

/// Author the command-built fixture with explicit centers and optionally plate pads from a
/// zero-based index onward. A plated fixture has inner copper too. An explicit mapping
/// covers every pad; otherwise pads beyond the first two are left unconnected.
/// Rounded rectangles use a quarter of their short side as the corner radius.
fn aperture_fixture_at(
    pads: &[(PadShape, i64, i64, u16)],
    rotation: u16,
    bottom: bool,
    offset: Point,
    position: Point,
    plated_from: Option<usize>,
    mapping: Option<serde_json::Value>,
) -> Session {
    aperture_fixture_with_pitch(pads, rotation, bottom, (offset, Point { x_nm: 2_000_000, y_nm: 0 }), position, plated_from, mapping)
}

/// Author lands with an explicit pitch vector to exercise arbitrary library zero orientations.
/// Rounded rectangles use a quarter of their short side as the corner radius.
fn aperture_fixture_with_pitch(
    pads: &[(PadShape, i64, i64, u16)],
    rotation: u16,
    bottom: bool,
    (offset, pitch): (Point, Point),
    position: Point,
    plated_from: Option<usize>,
    mapping: Option<serde_json::Value>,
) -> Session {
    let pads: Vec<_> = pads
        .iter()
        .cloned()
        .map(|(shape, width, height, pad_rotation)| {
            let radius = if shape == PadShape::RoundedRectangle { (width.min(height) / 4).max(1) } else { 0 };
            (shape, width, height, pad_rotation, radius)
        })
        .collect();
    aperture_fixture_with_radii_and_pitch(&pads, rotation, bottom, (offset, pitch), position, plated_from, mapping)
}

/// Add optional authored graphics or pad labels before pinning and placing the library item.
fn decorated_aperture_fixture(
    pads: &[(PadShape, i64, i64, u16)],
    (rotation, bottom): (u16, bool),
    (offset, pitch): (Point, Point),
    position: Point,
    plated_from: Option<usize>,
    mapping: Option<serde_json::Value>,
    decorate: impl FnOnce(&mut crate::authoring::Session),
) -> Session {
    let pads: Vec<_> = pads
        .iter()
        .cloned()
        .map(|(shape, width, height, pad_rotation)| {
            let radius = if shape == PadShape::RoundedRectangle { (width.min(height) / 4).max(1) } else { 0 };
            (shape, width, height, pad_rotation, radius)
        })
        .collect();
    build_footprint_fixture(&pads, (rotation, bottom), (offset, pitch), (position, plated_from), mapping, &[], decorate)
}

/// Author command-built lands with an explicit corner radius per pad.
fn aperture_fixture_with_radii(
    pads: &[(PadShape, i64, i64, u16, i64)],
    rotation: u16,
    bottom: bool,
    offset: Point,
    position: Point,
    plated_from: Option<usize>,
) -> Session {
    aperture_fixture_with_radii_and_pitch(pads, rotation, bottom, (offset, Point { x_nm: 2_000_000, y_nm: 0 }), position, plated_from, None)
}

/// Author command-built lands with an explicit corner radius per pad, pitch vector and
/// optional pad mapping.
fn aperture_fixture_with_radii_and_pitch(
    pads: &[(PadShape, i64, i64, u16, i64)],
    rotation: u16,
    bottom: bool,
    (offset, pitch): (Point, Point),
    position: Point,
    plated_from: Option<usize>,
    mapping: Option<serde_json::Value>,
) -> Session {
    footprint_fixture(pads, (rotation, bottom), (offset, pitch), position, plated_from, mapping, &[])
}

/// Build a physical package with an explicit corner radius per pad and optional non-plated
/// holes through normal editor transactions.
pub(super) fn footprint_fixture(
    pads: &[(PadShape, i64, i64, u16, i64)],
    (rotation, bottom): (u16, bool),
    (offset, pitch): (Point, Point),
    position: Point,
    plated_from: Option<usize>,
    mapping: Option<serde_json::Value>,
    holes: &[crate::board::definition::CircularNpth],
) -> Session {
    build_footprint_fixture(pads, (rotation, bottom), (offset, pitch), (position, plated_from), mapping, holes, |_| {})
}

/// Shared footprint-fixture builder supporting explicit pad radii, non-plated holes and
/// optional authored graphics or pad labels before pinning and placing the library item.
pub(super) fn build_footprint_fixture(
    pads: &[(PadShape, i64, i64, u16, i64)],
    (rotation, bottom): (u16, bool),
    (offset, pitch): (Point, Point),
    (position, plated_from): (Point, Option<usize>),
    mapping: Option<serde_json::Value>,
    holes: &[crate::board::definition::CircularNpth],
    decorate: impl FnOnce(&mut crate::authoring::Session),
) -> Session {
    use crate::authoring::{Action, Item, Kind, Primitive};
    let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    editor.execute(editor.revision(), Action::Delete { objects: vec![2, 3] }).unwrap();
    let Primitive::Pad { pad: template } = editor.snapshot().objects[&1].clone() else { panic!("pad") };
    for (index, (shape, width, height, pad_rotation, corner_radius_nm)) in pads.iter().cloned().enumerate() {
        let mut pad = template.clone();
        pad.number = (index + 1).to_string();
        pad.center = Point { x_nm: index as i64 * pitch.x_nm + offset.x_nm, y_nm: index as i64 * pitch.y_nm + offset.y_nm };
        if plated_from.is_some_and(|first| index >= first) {
            pad.copper = crate::board::definition::CopperBinding::AllCopper;
            pad.drill_nm = Some(width.min(height) / 2);
        }
        pad.shape = shape;
        pad.corner_radius_nm = corner_radius_nm;
        pad.width_nm = width;
        pad.height_nm = height;
        pad.rotation = pad_rotation;
        let primitive = Primitive::Pad { pad };
        let action = if index == 0 { Action::Replace { object: 1, primitive } } else { Action::Insert { primitive } };
        editor.execute(editor.revision(), action).unwrap();
    }
    decorate(&mut editor);
    for hole in holes.iter().cloned() {
        editor.execute(editor.revision(), Action::Insert { primitive: Primitive::NonPlatedHole { hole } }).unwrap();
    }
    let definition = editor.snapshot().footprint().unwrap();
    let document = editor.snapshot().export_native().unwrap().to_string();
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let manifest =
        json!({"format":crate::library::LIBRARY_FORMAT,"id":definition.library,"name":"Aperture test library","license":definition.license})
            .to_string();
    s.execute("library.load_source", &json!({"source":"apertures","documents":{"library.json":manifest,"footprints/lands.json":document}})).unwrap();
    // Include interior copper in the plated-land fixture.
    let copper_layers = if plated_from.is_some() { 4 } else { 2 };
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":copper_layers,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let component = s.project().unwrap().components().next().unwrap().id();
    let unconnected: Vec<&str> = if mapping.is_some() { Vec::new() } else { definition.pads[2..].iter().map(|pad| pad.number.as_str()).collect() };
    s.apply(
        crate::ASSIGN_FOOTPRINT,
        &json!({"component":component,"library":definition.library,"definition":definition.id,
        "definition_revision":definition.revision,"mapping":mapping.unwrap_or_else(|| json!({"1":definition.pads[0].number,"2":definition.pads[1].number})),
        "unconnected_pads":unconnected,"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        crate::PLACE_ASSIGNED_FOOTPRINT,
        &json!({"component":component,"x_nm":position.x_nm,"y_nm":position.y_nm,"expected_revision":s.revision()}),
    )
    .unwrap();
    let footprint = view(&s).footprints().next().unwrap().id;
    s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":footprint,"x_nm":position.x_nm,"y_nm":position.y_nm,
        "rotation":rotation,"side":if bottom {"back"} else {"front"},"expected_revision":s.revision()}),
    )
    .unwrap();
    outline(&mut s);
    s
}

/// Append a plain 0402 resistor through the live placement and transform commands.
fn add_assembly_resistor(s: &mut Session, schematic_x: i64, at: Point, rotation: u16) -> String {
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":schematic_x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let part = s.project().unwrap().components().last().unwrap().id();
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    s.apply(
        crate::ASSIGN_FOOTPRINT,
        &json!({"component":part,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,
            "mapping":{"1":"1","2":"2"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":part,"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()})).unwrap();
    let footprint = view(s).footprint_ids().last().unwrap();
    s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":footprint,"x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":rotation,"side":"front","expected_revision":s.revision()}),
    )
    .unwrap();
    s.project().unwrap().symbols.last().unwrap().id()
}

/// Ucamco Gerber rev. 2026.05 §§5.6.3, 5.6.10, 5.6.15–16: the D10 aperture is a 0.300 mm
/// main flash with its own attributes. Both sides are read looking from the top; the bottom
/// layer follows the last physical copper layer. Library angles and drill geometry aren't metadata.
#[test]
fn gerber_x3_places_one_main_flash_per_part_on_its_own_side() {
    let mut s = aperture_fixture_with_pitch(
        &std::array::from_fn::<_, 2, _>(|_| (PadShape::Oval, 800_000, 900_000, 37)),
        30,
        true,
        (Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 2_000_000, y_nm: 1_000_000 }),
        Point { x_nm: 31_000_001, y_nm: -21_000_003 },
        Some(0),
        None,
    );
    let top = add_assembly_resistor(&mut s, 10_000_000, Point { x_nm: 7_000_000, y_nm: 9_000_000 }, 270);
    add_assembly_resistor(&mut s, 20_000_000, Point { x_nm: 12_000_000, y_nm: 16_000_000 }, 90);
    let bottom_name = s
        .project()
        .unwrap()
        .board
        .footprints()
        .first()
        .and_then(|placement| s.project().unwrap().board.definition_for(placement))
        .unwrap()
        .name
        .clone();
    s.apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":top,"reference":"R2","value":"4k7,±1%*\\nominal","expected_revision":s.revision()})).unwrap();
    let before = view(&s).gerber_part_layers().unwrap();
    assert!(before.files[0].contents.contains("X7000000Y-9000000D03*"));
    assert!(before.files.iter().all(|file| !file.contents.contains(".SameCoordinates")));
    let board = s.project().unwrap().board_target().unwrap().board;
    s.apply(
        crate::SET_PLACEMENT_ORIGIN,
        &json!({"board":board,"expected_revision":s.revision(),
        "origin":{"kind":"point","x_nm":8_000_000,"y_nm":10_000_001}}),
    )
    .unwrap();

    let revision = s.revision();
    let snapshot = s.snapshot().unwrap();
    let bare_board = view(&s).fabrication_outputs().unwrap();
    let layers = view(&s).gerber_part_layers().unwrap();
    let [top, bottom] = layers.files.as_slice() else { panic!("Expected exactly two populated layers") };
    assert!(top.name.ends_with("-Assembly_Top.gbr"));
    assert!(bottom.name.ends_with("-Assembly_Bottom.gbr"));
    for (file, function) in [(top, "L1,Top"), (bottom, "L4,Bot")] {
        assert!(file.contents.contains(&format!("%TF.FileFunction,Component,{function}*%\n")));
        assert!(file.contents.contains("%FSLAX46Y46*%\n%MOMM*%\n"));
        assert!(file.contents.contains("%TA.AperFunction,ComponentMain*%\n%ADD10C,0.300000*%\n%TD.AperFunction*%\n"));
        assert!(file.contents.contains("%TA.AperFunction,ComponentPin*%\n%ADD11P,0.360000X4X0.0*%\n%TD.AperFunction*%\n"));
        assert_eq!(file.contents.lines().filter(|line| *line == "D10*").count(), if function == "L1,Top" { 2 } else { 1 });
        assert!(!file.contents.contains(".SameCoordinates"));
        assert!(!file.contents.contains("%TO.CRot,"));
    }
    let main_objects = |file: &Output| {
        file.contents
            .split("%TD*%\n")
            .filter_map(|object| {
                let start = object.find("%TO.C,")?;
                object.ends_with("D03*\n").then_some(&object[start..])
            })
            .collect::<String>()
    };
    assert_eq!(
        main_objects(top),
        concat!(
            "%TO.C,R2*%\n%TO.CVal,4k7\\u002C±1\\u0025\\u002A\\u005Cnominal*%\n",
            "%TO.CFtp,Resistor 0402 (1005 metric)*%\n%TO.CMnt,SMD*%\nX-1000000Y1000001D03*\n",
            "%TO.C,R3*%\n%TO.CVal,R*%\n",
            "%TO.CFtp,Resistor 0402 (1005 metric)*%\n%TO.CMnt,SMD*%\nX4000000Y-5999999D03*\n",
        )
    );
    assert_eq!(main_objects(bottom), format!("%TO.C,R1*%\n%TO.CVal,R*%\n%TO.CFtp,{bottom_name}*%\nX23000001Y31000004D03*\n"));
    assert_eq!(layers, view(&s).gerber_part_layers().unwrap());
    let frame_id = same_coordinates_id(view(&s).placement_origin().unwrap());
    assert!(
        bare_board.iter().filter(|file| file.name.ends_with(".gbr")).all(|file| file.contents.contains(&format!("%TF.SameCoordinates,{frame_id}*%")))
    );
    assert_eq!(bare_board, view(&s).fabrication_outputs().unwrap());
    assert_eq!(revision, s.revision());
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
}

/// An adopted, nonzero centroid follows the placed rotation and side, but Gerber
/// stays in top view even if the profile's placement rows are viewed from below.
#[test]
fn gerber_x3_flashes_the_adopted_centroid_in_top_view() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    add_assembly_resistor(&mut s, 0, Point { x_nm: 40_000_000, y_nm: 25_000_000 }, 90);
    let board = s.project().unwrap().board_target().unwrap().board;
    let footprint = view(&s).footprint_ids().next().unwrap();
    s.apply(
        crate::SET_PLACEMENT_ORIGIN,
        &json!({"board":board,"expected_revision":s.revision(),"origin":{"kind":"point","x_nm":10_000_000,"y_nm":30_000_000}}),
    )
    .unwrap();
    let flash = |s: &Session| {
        let layers = view(s).gerber_part_layers().unwrap();
        let [file] = layers.files.as_slice() else { panic!("Expected one populated layer") };
        file.contents.lines().find(|line| line.ends_with("D03*")).unwrap().to_owned()
    };
    let adopt = |s: &mut Session, profile, name, x_nm| {
        s.apply(
            crate::SET_ASSEMBLY_PROFILE,
            &json!({"profile":profile,"expected_revision":s.revision(),"content":{"revision":1,"name":name,
            "provenance":{"kind":"authored"},"bottom_side":"viewed_from_bottom","corrections":[
                {"library":"basic-components","definition":"resistor-0402","centroid":{"x_nm":x_nm,"y_nm":-200_000}}
            ]}}),
        )
        .unwrap();
        let mut params = json!({"board":board,"expected_revision":s.revision(),"profile":profile,"revision":1});
        let preview = s.execute(crate::PREVIEW_ASSEMBLY_PROFILE, &params).unwrap();
        params["acceptance"] = preview["acceptance"].clone();
        s.apply(crate::ADOPT_ASSEMBLY_PROFILE, &params).unwrap();
    };
    assert_eq!(flash(&s), "X30000000Y5000000D03*");
    adopt(&mut s, uuid::Uuid::from_u128(1), "First house", 300_000);
    // At 90 degrees, local (x, y) becomes (y, -x). The output frame then flips Y.
    assert_eq!(flash(&s), "X29800000Y5300000D03*");
    s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":footprint,"x_nm":40_000_000,"y_nm":25_000_000,"rotation":90,"side":"back","expected_revision":s.revision()}),
    )
    .unwrap();
    // A bottom footprint mirrors local X before rotating; the Gerber output does not mirror X.
    assert_eq!(flash(&s), "X29800000Y4700000D03*");
    adopt(&mut s, uuid::Uuid::from_u128(2), "Second house", 400_000);
    assert_eq!(flash(&s), "X30000000Y5000000D03*");
}

/// Ucamco Gerber rev. 2026.05 §§4.2.2, 4.7.2, 5.6.10 and 5.6.14–15: in 4.6 mm the
/// authored outline centerline is exact to a nanometre. `.P` uses physical pad labels and the
/// key pin uses the mandated 0.360 mm four-point diamond instead of the ordinary 0.100 mm circle.
#[test]
fn gerber_x3_pins_and_closed_outlines_use_the_placed_package_geometry() {
    use crate::{
        authoring::{Action, Primitive},
        board::definition::Artwork,
        library_graphics::{Fill, Geometry, Graphic},
    };
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let mut s = decorated_aperture_fixture(
        &std::array::from_fn::<_, 2, _>(|_| (PadShape::Circle, 800_000, 800_000, 0)),
        (90, true),
        (p(123, 457), p(2_000_000, 0)),
        p(31_000_001, -21_000_003),
        None,
        None,
        |editor| {
            for (object, number) in [(1, "B2"), (4, "A1")] {
                let Primitive::Pad { mut pad } = editor.snapshot().objects[&object].clone() else { panic!("pad") };
                pad.number = number.into();
                editor.execute(editor.revision(), Action::Replace { object, primitive: Primitive::Pad { pad } }).unwrap();
            }
            let rectangle = Geometry::Rectangle { min: p(-600_001, -410_003), max: p(500_007, 420_013) };
            for (purpose, geometry) in [
                (GraphicPurpose::Fabrication, rectangle.clone()),
                (GraphicPurpose::Courtyard, Geometry::Circle { center: p(-10, 20), radius_nm: 900_019 }),
                (GraphicPurpose::Courtyard, Geometry::Arc { center: p(100, 200), radius_nm: 910_000, start_degrees: 19, sweep_degrees: 360 }),
                (GraphicPurpose::Courtyard, Geometry::Arc { center: p(-200, -300), radius_nm: 920_000, start_degrees: 14, sweep_degrees: -360 }),
                (GraphicPurpose::Fabrication, Geometry::Polyline { points: vec![p(13, 27), p(33, 27), p(13, 57), p(13, 27)], closed: false }),
                (GraphicPurpose::Fabrication, Geometry::Polyline { points: vec![p(13, 27), p(33, 27), p(13, 57)], closed: false }),
                (GraphicPurpose::Courtyard, Geometry::Arc { center: p(100, 200), radius_nm: 910_000, start_degrees: 19, sweep_degrees: 359 }),
                (GraphicPurpose::Fabrication, Geometry::Line { from: p(0, 0), to: p(4, 3) }),
                (GraphicPurpose::Fabrication, Geometry::Polyline { points: vec![p(0, 0), p(8, 8), p(0, 8), p(7, 0)], closed: true }),
                (GraphicPurpose::Silkscreen, rectangle),
            ] {
                let artwork = Artwork::new(purpose, Graphic { geometry, stroke_nm: 150_000, fill: Fill::None });
                editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Artwork { artwork } }).unwrap();
            }
        },
    );
    let board = s.project().unwrap().board_target().unwrap().board;
    s.apply(
        crate::SET_PLACEMENT_ORIGIN,
        &json!({"board":board,"expected_revision":s.revision(),"origin":{"kind":"point","x_nm":8_000_000,"y_nm":10_000_001}}),
    )
    .unwrap();
    let output = view(&s).gerber_part_layers().unwrap();
    let [bottom] = output.files.as_slice() else { panic!("Expected only a bottom layer") };
    let contents = &bottom.contents;
    assert!(contents.contains("%TF.FileFunction,Component,L2,Bot*%\n"));
    assert!(contents.contains("%FSLAX46Y46*%\n%MOMM*%\n"));
    assert!(contents.contains("%TA.AperFunction,ComponentPin*%\n%ADD11C,0.100000*%\n%TD.AperFunction*%\n"));
    assert!(contents.contains("%TA.AperFunction,ComponentPin*%\n%ADD12P,0.360000X4X0.0*%\n%TD.AperFunction*%\n"));
    assert!(contents.contains("%TA.AperFunction,ComponentOutline,Body*%\n%ADD13C,0.100000*%\n%TD.AperFunction*%\n"));
    assert!(contents.contains("%TA.AperFunction,ComponentOutline,Courtyard*%\n%ADD14C,0.100000*%\n%TD.AperFunction*%\n"));
    // Bottom +90° maps (x,y) to (y,-x) in this output frame. These are the independently
    // calculated centers and contour commands, including the closing draw and arc center.
    let (_, geometry) = contents.split_once("\nD11*\n").unwrap();
    assert_eq!(
        geometry,
        concat!(
            "%TO.P,R1,B2*%\nX23000458Y30999881D03*\n%TD*%\n",
            "D12*\n%TO.P,R1,A1*%\nX23000458Y28999881D03*\n%TD*%\n",
            "D13*\n%TO.C,R1*%\nX22589998Y31600005D02*\n",
            "X22589998Y30499997D01*\nX23420014Y30499997D01*\nX23420014Y31600005D01*\nX22589998Y31600005D01*\n%TD*%\n",
            "D14*\n%TO.C,R1*%\nX23900040Y31000014D02*\nG75*\nG03*\nX23900040Y31000014I-900019J0D01*\nG01*\n%TD*%\n",
            "%TO.C,R1*%\nX23910201Y30999904D02*\nG75*\nG03*\nX23910201Y30999904I-910000J0D01*\nG01*\n%TD*%\n",
            "%TO.C,R1*%\nX23919701Y31000204D02*\nG75*\nG03*\nX23919701Y31000204I-920000J0D01*\nG01*\n%TD*%\n",
            "D13*\n%TO.C,R1*%\nX23000028Y30999991D02*\n",
            "X23000028Y30999971D01*\nX23000058Y30999991D01*\nX23000028Y30999991D01*\n%TD*%\nM02*\n",
        )
    );
}

/// Empty sides stay absent, and unavailable setup or origin produces a specific refusal.
#[test]
fn gerber_x3_requires_setup_and_a_resolvable_origin() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    assert_eq!(view(&s).gerber_part_layers().unwrap_err(), "Initialize the board setup before generating Gerber assembly layers.");
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    assert!(view(&s).gerber_part_layers().unwrap().files.is_empty());
    add_assembly_resistor(&mut s, 0, Point { x_nm: 1_000_000, y_nm: 1_000_000 }, 0);
    let layers = view(&s).gerber_part_layers().unwrap();
    assert_eq!(layers.files.len(), 1);
    assert!(layers.files[0].name.ends_with("-Assembly_Top.gbr"));
    let board = s.project().unwrap().board_target().unwrap().board;
    s.apply(crate::SET_PLACEMENT_ORIGIN, &json!({"board":board,"expected_revision":s.revision(),"origin":{"kind":"outline_lower_left"}})).unwrap();
    assert!(view(&s).gerber_part_layers().unwrap_err().contains("Board Outline"));
}

/// Pending removals still flash while unique, even across sides; a reused live reference
/// would link that retained placement to the wrong part, so fail the entire export (§§5.6.15–16).
/// Validate references even if the live placement is marked do not populate.
#[test]
fn gerber_x3_rejects_a_reference_reused_while_removal_is_pending() {
    use crate::schematic::fields::{Attributes, Metadata};

    let mut s = routed_fixture();
    let project = s.project().unwrap();
    let [first, second, ..] = &project.symbols[..] else { panic!("Expected at least two symbols") };
    let (first, second) = (first.id(), second.id());
    let placed_parts: Vec<_> = view(&s).footprints().collect();
    let [placed, live, ..] = placed_parts.as_slice() else { panic!("Expected at least two footprints") };
    let (retained, other) = (placed.id.clone(), live.id.clone());
    let at = placed.position;
    s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":retained,"x_nm":at.x_nm,"y_nm":at.y_nm,
        "rotation":0,"side":"back","expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::DELETE_SYMBOL, &json!({"symbol":first,"expected_revision":s.revision()})).unwrap();
    assert!(view(&s).footprint(&retained).unwrap().pending_removal);
    let layers = view(&s).gerber_part_layers().unwrap();
    assert!(layers.files[1].contents.contains("%TO.C,R1*%"));
    let expected = format!("Duplicate Gerber reference \"R1\" on placements {retained} and {other}.");
    for do_not_populate in [false, true] {
        let metadata = Metadata { attributes: Attributes { do_not_populate, ..Attributes::default() }, ..Metadata::default() };
        s.apply(
            crate::SET_SYMBOL_FIELDS,
            &json!({"symbol":second,"reference":"R1","value":"R","metadata":metadata,"expected_revision":s.revision()}),
        )
        .unwrap();
        assert_eq!(view(&s).gerber_part_layers().unwrap_err(), expected);
    }
}

/// Base population affects all X3 assembly objects, not bare-board fabrication. Main flashes
/// with no adopted assembly profile match the generic placement-row coordinates on both sides
/// at 1 nm (Gerber 2026.05 §4.2.2).
#[test]
fn gerber_x3_omits_dnp_and_uses_generic_placement_rows() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let mut s = aperture_fixture_at(
        &std::array::from_fn::<_, 2, _>(|_| (PadShape::Circle, 800_000, 800_000, 0)),
        30,
        true,
        p(0, 0),
        p(31_000_001, -21_000_003),
        None,
        None,
    );
    let bottom_symbol = s.project().unwrap().symbols[0].id();
    add_assembly_resistor(&mut s, 10_000_000, p(7_000_000, 9_000_000), 270);
    let optional = add_assembly_resistor(&mut s, 20_000_000, p(12_000_000, 16_000_000), 90);
    let board = s.project().unwrap().board_target().unwrap().board;
    s.apply(
        crate::SET_PLACEMENT_ORIGIN,
        &json!({"board":board,"expected_revision":s.revision(),"origin":{"kind":"point","x_nm":8_000_000,"y_nm":10_000_001}}),
    )
    .unwrap();
    let bare_board = view(&s).fabrication().unwrap();
    let all_fitted = view(&s).gerber_part_layers().unwrap();
    assert!(all_fitted.files[0].contents.contains("%TO.P,R3,1*%"));
    assert!(all_fitted.files[0].contents.matches("%TO.C,R3*%").count() > 1, "The fitted part has outlines as well as the main flash.");
    let set_dnp = |s: &mut Session, symbol: &str, reference: &str, do_not_populate| {
        use crate::schematic::fields::{Attributes, Metadata};
        let metadata = Metadata { attributes: Attributes { do_not_populate, ..Attributes::default() }, ..Metadata::default() };
        s.apply(
            crate::SET_SYMBOL_FIELDS,
            &json!({"symbol":symbol,"reference":reference,"value":"R","metadata":metadata,"expected_revision":s.revision()}),
        )
        .unwrap();
    };
    set_dnp(&mut s, &optional, "R3", true);

    let revision = s.revision();
    let snapshot = s.snapshot().unwrap();
    let board_view = view(&s);
    let layers = board_view.gerber_part_layers().unwrap();
    let [top, bottom] = layers.files.as_slice() else { panic!("Expected both sides with fitted parts") };
    let expected = [(bottom, "R1", p(23_000_001, 31_000_004)), (top, "R2", p(-1_000_000, 1_000_001))];
    for ((file, reference, at), id) in expected.into_iter().zip(board_view.footprint_ids()) {
        let row = board_view.placement_row(&id, None).unwrap();
        assert_eq!(row.at, at);
        let mains: Vec<_> = file.contents.split("%TD*%\n").filter(|object| object.contains("%TO.C,") && object.ends_with("D03*\n")).collect();
        let [main] = mains.as_slice() else { panic!("Expected one main flash per side") };
        assert!(main.contains(&format!("%TO.C,{reference}*%\n")));
        assert!(main.ends_with(&format!("X{}Y{}D03*\n", row.at.x_nm, row.at.y_nm)));
        assert!(!file.contents.contains("%TO.C,R3*%"));
        assert!(!file.contents.contains("%TO.P,R3,"));
    }
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));

    set_dnp(&mut s, &bottom_symbol, "R1", true);
    assert_eq!(view(&s).gerber_part_layers().unwrap().files.as_slice(), std::slice::from_ref(top));
    assert_eq!(view(&s).fabrication().unwrap(), bare_board);
    set_dnp(&mut s, &bottom_symbol, "R1", false);
    set_dnp(&mut s, &optional, "R3", false);
    assert_eq!(view(&s).gerber_part_layers().unwrap(), all_fitted);
}

/// Author the read-back fixture through shared commands: a rotated bottom part with its own
/// lands and circular courtyard, a fitted top 0402, and a placed 0402 marked do not populate.
/// The authored origin is offset from every placement, exercising both axes of the Y-up frame.
pub(super) fn round_trip_fixture() -> Result<Session, Box<dyn std::error::Error>> {
    use crate::{
        authoring::{Action, Primitive},
        board::definition::Artwork,
        library_graphics::{Fill, Geometry, Graphic},
        schematic::fields::{Attributes, Metadata},
    };

    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let mut s = decorated_aperture_fixture(
        &std::array::from_fn::<_, 2, _>(|_| (PadShape::Circle, 800_000, 800_000, 0)),
        (90, true),
        (p(123, 457), p(2_000_000, 0)),
        p(31_000_001, -21_000_003),
        None,
        None,
        |editor| {
            let graphic = Graphic { geometry: Geometry::Circle { center: p(-10, 20), radius_nm: 900_019 }, stroke_nm: 150_000, fill: Fill::None };
            let artwork = Artwork::new(GraphicPurpose::Courtyard, graphic);
            assert!(editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Artwork { artwork } }).is_ok());
        },
    );
    add_assembly_resistor(&mut s, 10_000_000, p(7_000_003, 9_000_007), 270);
    let omitted = add_assembly_resistor(&mut s, 20_000_000, p(12_000_000, 16_000_000), 0);
    let metadata = Metadata { attributes: Attributes { do_not_populate: true, ..Attributes::default() }, ..Metadata::default() };
    s.apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":omitted,"reference":"R3","value":"R","metadata":metadata,"expected_revision":s.revision()}))?;
    let board = s.project().and_then(|project| project.board_target()).ok_or("missing fixture board")?.board;
    s.apply(
        crate::SET_PLACEMENT_ORIGIN,
        &json!({"board":board,"expected_revision":s.revision(),"origin":{"kind":"point","x_nm":8_000_002,"y_nm":10_000_001}}),
    )?;
    Ok(s)
}

/// Check the fitted-placement oracle before using it to compare decoded assembly layers.
/// Expected positions are calculated from the authored origin in the Gerber Y-up frame,
/// at the one-nanometre resolution of Ucamco Gerber rev. 2026.05 §4.2.2.
#[test]
fn gerber_x3_round_trip_fixture_has_expected_fitted_placements() -> Result<(), Box<dyn std::error::Error>> {
    use std::collections::BTreeSet;

    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let s = round_trip_fixture()?;
    let origin = p(8_000_002, 10_000_001);
    let project = s.project().ok_or("missing fixture project")?;
    let board_view = view(&s);
    assert_eq!(board_view.placement_origin()?.at, origin);
    let placements: Vec<_> = board_view.footprints().collect();
    assert_eq!(placements.len(), 3, "the omitted part must still be physically placed");
    let mut fitted = BTreeMap::new();
    for placement in placements {
        let part = project.components().find(|part| part.reference() == placement.reference).ok_or("missing fixture part instance")?;
        if part.metadata.attributes.do_not_populate {
            assert_eq!(placement.reference, "R3");
            continue;
        }
        let at = p(placement.position.x_nm - origin.x_nm, origin.y_nm - placement.position.y_nm);
        let pins = placement.pads.into_iter().map(|pad| pad.number).collect::<BTreeSet<_>>();
        assert!(fitted.insert(placement.reference.into_owned(), (placement.bottom, at, pins)).is_none());
    }
    let pins = || BTreeSet::from([String::from("1"), String::from("2")]);
    assert_eq!(
        fitted,
        BTreeMap::from([
            (String::from("R1"), (true, p(22_999_999, 31_000_004), pins())),
            (String::from("R2"), (false, p(-999_999, 999_994), pins()))
        ])
    );
    Ok(())
}

/// One part decoded from a test-read Gerber X3 assembly layer.
#[derive(Debug)]
struct ReadPart {
    bottom: bool,
    /// The main flash, in output coordinates.
    at: Point,
    /// Decoded main-flash attributes other than `.C`, keyed by attribute name.
    attributes: BTreeMap<String, String>,
    /// Pin flashes keyed by the `.P` pin field.
    pins: BTreeMap<String, Point>,
    /// The pin flashed with the key-pin diamond.
    key_pin: Option<String>,
    /// Closed outline contours with their aperture function; a full arc contributes its end point.
    outlines: Vec<(&'static str, Vec<Point>)>,
}

/// Read one X3 assembly layer of the writer's subset into `parts`, keyed by reference:
/// the main flash with its attributes, its pins and its closed outlines (Ucamco Gerber rev.
/// 2026.05 §§5.6.10, 5.6.14–16). Pins and outlines must follow their part on the same side,
/// and each reference may occur once across all layers read. A main flash must be followed
/// by an explicit object-attribute clear. This is a test oracle, not a general Gerber reader.
fn try_read_part_layer(text: &str, parts: &mut BTreeMap<String, ReadPart>) -> Result<(), &'static str> {
    if text.contains('\r') || !text.ends_with('\n') {
        return Err("invalid line endings");
    }
    let mut lines = text.lines();
    let software = format!("%TF.GenerationSoftware,PCBcraft,PCBcraft,{}*%", env!("CARGO_PKG_VERSION"));
    for expected in ["G04 PCBcraft fabrication output*", software.as_str()] {
        if lines.next() != Some(expected) {
            return Err("invalid header");
        }
    }
    let function = lines
        .next()
        .and_then(|line| line.strip_prefix("%TF.FileFunction,Component,L"))
        .and_then(|line| line.strip_suffix("*%"))
        .ok_or("invalid file function")?;
    let bottom = match function.split_once(',') {
        Some(("1", "Top")) => false,
        Some((layer, "Bot")) if layer.parse::<usize>().is_ok_and(|n| (2..=64).contains(&n)) && !layer.starts_with('0') => true,
        _ => return Err("invalid file function"),
    };
    for expected in ["%TF.FilePolarity,Positive*%", "%FSLAX46Y46*%", "%MOMM*%", "%LPD*%", "G01*"] {
        if lines.next() != Some(expected) {
            return Err("unsupported file mode");
        }
    }
    // Each definition carries exactly one assembly function; record whether it is the key-pin diamond.
    let mut apertures: BTreeMap<usize, (&'static str, bool)> = BTreeMap::new();
    let mut selected = None;
    let mut object: BTreeMap<String, String> = BTreeMap::new();
    let mut outline: Option<(&'static str, String, Vec<Point>)> = None;
    // Full-circle outlines are G75, G03, one arc and G01; 1 and 2 mark the first two.
    let mut arc_mode = 0;
    let mut side_references = Vec::new();
    while let Some(line) = lines.next() {
        if let Some(value) = line.strip_prefix("%TA.AperFunction,").and_then(|value| value.strip_suffix("*%")) {
            if selected.is_some() {
                return Err("late aperture definition");
            }
            let function = match value {
                "ComponentMain" => "ComponentMain",
                "ComponentPin" => "ComponentPin",
                "ComponentOutline,Body" => "ComponentOutline,Body",
                "ComponentOutline,Courtyard" => "ComponentOutline,Courtyard",
                _ => return Err("unsupported aperture function"),
            };
            let definition = lines.next().and_then(|line| line.strip_prefix("%ADD")).and_then(|line| line.strip_suffix("*%"));
            let (code_kind, dimensions) = definition.and_then(|line| line.split_once(',')).ok_or("invalid aperture")?;
            let kind = code_kind.chars().last().ok_or("invalid aperture")?;
            let code = code_kind.strip_suffix(kind).and_then(read_aperture_code).ok_or("invalid aperture code")?;
            let diamond = match (function, kind, dimensions) {
                ("ComponentMain", 'C', "0.300000") => false,
                ("ComponentPin", 'P', "0.360000X4X0.0") => true,
                ("ComponentPin" | "ComponentOutline,Body" | "ComponentOutline,Courtyard", 'C', "0.100000") => false,
                _ => return Err("unexpected aperture for its function"),
            };
            if apertures.insert(code, (function, diamond)).is_some() {
                return Err("duplicate aperture");
            }
            if lines.next() != Some("%TD.AperFunction*%") {
                return Err("aperture function not cleared");
            }
            continue;
        }
        if line == "M02*" {
            if outline.is_some() || !object.is_empty() {
                return Err("unterminated object");
            }
            if lines.next().is_some() {
                return Err("records after end");
            }
            return if side_references.is_empty() { Err("empty layer") } else { Ok(()) };
        }
        if let Some(code) = line.strip_prefix('D').and_then(|code| code.strip_suffix('*')) {
            if outline.is_some() || !object.is_empty() {
                return Err("selection inside an object");
            }
            let code = read_aperture_code(code).ok_or("invalid selection")?;
            selected = Some(*apertures.get(&code).ok_or("undefined aperture")?);
        } else if let Some(attribute) = line.strip_prefix("%TO").and_then(|value| value.strip_suffix("*%")) {
            let (name, value) = attribute.split_once(',').ok_or("invalid object attribute")?;
            if outline.is_some() || (!name.starts_with(".C") && name != ".P") {
                return Err("unexpected object attribute");
            }
            let value = if name == ".P" { value.to_owned() } else { read_field(value)? };
            if value.is_empty() || object.insert(name.to_owned(), value).is_some() {
                return Err("invalid object attribute");
            }
        } else if line == "%TD*%" {
            if let Some((function, reference, points)) = outline.take() {
                if points.len() < 2 || points.first() != points.last() || arc_mode != 0 {
                    return Err("outline contour not closed");
                }
                parts.get_mut(&reference).ok_or("outline without part")?.outlines.push((function, points));
            }
            object.clear();
        } else if matches!(line, "G75*" | "G03*") {
            let Some((_, _, points)) = &outline else { return Err("mode change outside an outline") };
            arc_mode = match (line, arc_mode) {
                ("G75*", 0) if points.len() == 1 => 1,
                ("G03*", 1) => 2,
                _ => return Err("invalid arc mode sequence"),
            };
        } else if let Some(coordinates) = line.strip_prefix('X') {
            let (function, diamond) = selected.ok_or("undefined aperture")?;
            let (x, rest) = coordinates.split_once('Y').ok_or("invalid coordinate")?;
            let delimiter = rest.find(['I', 'D']).ok_or("invalid coordinate")?;
            let (y, operation) = rest.split_at(delimiter);
            let point = Point { x_nm: read_coordinate(x)?, y_nm: read_coordinate(y)? };
            match (function, operation) {
                ("ComponentMain", "D03*") => {
                    if lines.next() != Some("%TD*%") {
                        return Err("main flash attributes not cleared");
                    }
                    let reference = object.remove(".C").ok_or("main flash without reference")?;
                    if object.contains_key(".P") {
                        return Err("pin attribute on main flash");
                    }
                    let attributes = std::mem::take(&mut object);
                    let part = ReadPart { bottom, at: point, attributes, pins: BTreeMap::new(), key_pin: None, outlines: Vec::new() };
                    if parts.insert(reference.clone(), part).is_some() {
                        return Err("duplicate reference");
                    }
                    side_references.push(reference);
                }
                ("ComponentPin", "D03*") => {
                    let field = object.get(".P").filter(|_| object.len() == 1).ok_or("pin flash without only .P")?;
                    let (reference, pin) = field.rsplit_once(',').ok_or("invalid pin field")?;
                    let (reference, pin) = (read_field(reference)?, pin.to_owned());
                    if !side_references.contains(&reference) {
                        return Err("pin before its part or on another side");
                    }
                    let part = parts.get_mut(&reference).ok_or("pin without part")?;
                    if diamond && part.key_pin.replace(pin.clone()).is_some() {
                        return Err("second key pin");
                    }
                    if pin.is_empty() || part.pins.insert(pin, point).is_some() {
                        return Err("duplicate pin");
                    }
                }
                (_, "D02*") if function.starts_with("ComponentOutline") => {
                    let reference = object.get(".C").filter(|_| object.len() == 1).ok_or("outline without only .C")?.clone();
                    if outline.is_some() || !side_references.contains(&reference) {
                        return Err("invalid outline start");
                    }
                    outline = Some((function, reference, vec![point]));
                }
                (_, "D01*") if function.starts_with("ComponentOutline") && arc_mode == 0 => {
                    outline.as_mut().ok_or("draw outside an outline")?.2.push(point);
                }
                (_, arc) if function.starts_with("ComponentOutline") && arc_mode == 2 => {
                    let offsets = arc.strip_prefix('I').and_then(|arc| arc.strip_suffix("D01*")).ok_or("invalid arc")?;
                    let (i, j) = offsets.split_once('J').ok_or("invalid arc")?;
                    let (start, points) = outline.as_mut().map(|(_, _, points)| (points[0], points)).ok_or("arc outside an outline")?;
                    let center = Point { x_nm: start.x_nm + read_coordinate(i)?, y_nm: start.y_nm + read_coordinate(j)? };
                    if point != start || center == start {
                        return Err("arc is not a full circle");
                    }
                    points.push(point);
                    if lines.next() != Some("G01*") {
                        return Err("linear mode not restored");
                    }
                    arc_mode = 0;
                }
                _ => return Err("unsupported operation for aperture"),
            }
        } else {
            return Err("unsupported record");
        }
    }
    Err("missing end record")
}

/// Ucamco Gerber rev. 2026.05 §§5.6.10, 5.6.14–16: reading the X3 layers back gives exactly
/// the board's fitted placement list. Each main flash and pin is at the board position in the
/// placement frame to 1 nm, on the placed side, with the key pin marked and no invented rotation.
/// The do-not-populate part is still placed on the board but absent from both layers.
#[test]
fn gerber_x3_read_back_matches_the_board_placement_list() -> Result<(), Box<dyn std::error::Error>> {
    let s = round_trip_fixture()?;
    let project = s.project().ok_or("missing fixture project")?;
    let board_view = view(&s);
    let layers = board_view.gerber_part_layers()?;
    assert_eq!(layers.files.len(), 2);
    let mut read = BTreeMap::new();
    for file in &layers.files {
        try_read_part_layer(&file.contents, &mut read)?;
    }

    let frame = board_view.placement_origin()?.frame();
    let mut expected = BTreeMap::new();
    for placement in board_view.footprints() {
        let part = project.components().find(|part| part.reference() == placement.reference).ok_or("missing fixture part instance")?;
        if part.metadata.attributes.do_not_populate {
            continue;
        }
        let row = board_view.placement_row(&placement.id, None)?;
        assert_eq!(row.at, frame.to_output(placement.position));
        let pins: BTreeMap<_, _> = placement.pads.iter().map(|pad| (pad.number.clone(), frame.to_output(pad.center))).collect();
        expected.insert(placement.reference.into_owned(), (placement.bottom, row.at, pins, placement.value.into_owned()));
    }
    assert_eq!(expected.keys().map(String::as_str).collect::<Vec<_>>(), ["R1", "R2"]);
    let decoded: BTreeMap<_, _> = read
        .iter()
        .map(|(reference, part)| {
            let value = part.attributes.get(".CVal").cloned().unwrap_or_default();
            (reference.clone(), (part.bottom, part.at, part.pins.clone(), value))
        })
        .collect();
    assert_eq!(decoded, expected);

    let bottom_name =
        project.board.footprints().first().and_then(|placement| project.board.definition_for(placement)).ok_or("missing definition")?.name.clone();
    let expected_attributes = |footprint: &str, mount: Option<&str>| {
        let mut attributes = BTreeMap::from([(".CVal".to_owned(), "R".to_owned()), (".CFtp".to_owned(), footprint.to_owned())]);
        attributes.extend(mount.map(|mount| (".CMnt".to_owned(), mount.to_owned())));
        attributes
    };
    assert_eq!(read["R1"].attributes, expected_attributes(&bottom_name, None));
    assert_eq!(read["R2"].attributes, expected_attributes("Resistor 0402 (1005 metric)", Some("SMD")));
    for part in read.values() {
        assert_eq!(part.key_pin.as_deref(), Some("1"));
        assert!(!part.attributes.contains_key(".CRot"), "rotation needs an IPC-7351 zero the library does not record");
    }
    assert!(!read["R2"].outlines.is_empty(), "the built-in 0402 has assembly outlines");
    // Bottom +90° maps the local center (-10, 20) to (+20, +10) in the Gerber frame.
    let right = Point { x_nm: 23_900_038, y_nm: 31_000_014 };
    assert_eq!(read["R1"].outlines, [("ComponentOutline,Courtyard", vec![right, right])]);
    Ok(())
}

/// Remove only the first main flash's clear; the following pin must not inherit its fields.
#[test]
fn gerber_x3_read_back_rejects_missing_main_attribute_clear() -> Result<(), Box<dyn std::error::Error>> {
    let s = round_trip_fixture()?;
    let layers = view(&s).gerber_part_layers()?;
    let bottom = layers.files.iter().find(|file| file.name.ends_with("-Assembly_Bottom.gbr")).ok_or("missing bottom assembly layer")?;
    let boundary = "X22999999Y31000004D03*\n%TD*%\n";
    assert!(bottom.contents.contains(boundary));
    let missing_clear = bottom.contents.replacen(boundary, "X22999999Y31000004D03*\n", 1);
    assert_eq!(try_read_part_layer(&missing_clear, &mut BTreeMap::new()), Err("main flash attributes not cleared"));
    Ok(())
}

/// Replace the full circle's I delimiter with D; identical offset digits cannot make it valid.
#[test]
fn gerber_x3_read_back_rejects_malformed_arc_opener() -> Result<(), Box<dyn std::error::Error>> {
    let s = round_trip_fixture()?;
    let layers = view(&s).gerber_part_layers()?;
    let bottom = layers.files.iter().find(|file| file.name.ends_with("-Assembly_Bottom.gbr")).ok_or("missing bottom assembly layer")?;
    let arc = "G03*\nX23900038Y31000014I-900019J0D01*\n";
    assert!(bottom.contents.contains(arc));
    let malformed = bottom.contents.replacen(arc, "G03*\nX23900038Y31000014D-900019J0D01*\n", 1);
    assert_eq!(try_read_part_layer(&malformed, &mut BTreeMap::new()), Err("invalid arc"));
    Ok(())
}

/// Test-only read-back of the emitted Gerber subset, independent of the writer's aperture key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReadAperture {
    kind: char,
    width: i64,
    height: i64,
    function: Option<&'static str>,
}

/// One decoded Gerber arc in the file's Y-up frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReadArc {
    start: Point,
    end: Point,
    center: Point,
    clockwise: bool,
    width: i64,
}

#[derive(Debug, Default)]
pub(super) struct ReadGerber {
    apertures: BTreeMap<usize, ReadAperture>,
    flashes: Vec<(Point, ReadAperture)>,
    strokes: Vec<(Point, Point, ReadAperture)>,
    arcs: Vec<ReadArc>,
    regions: Vec<Vec<Point>>,
    region_functions: Vec<&'static str>,
    rounded: BTreeMap<usize, ReadRounded>,
    rounded_flashes: Vec<(Point, usize)>,
    pub(super) objects: Vec<(Option<&'static str>, ReadObject)>,
    /// What each entry of `objects` drew, in the same order.
    pub(super) drawn: Vec<Drawn>,
    /// Conductor regions: copper pours, with one or more contours of lines and arcs.
    pours: Vec<Vec<Vec<ReadSegment>>>,
}

/// The primitive that captured one entry of `ReadGerber::objects`.
#[derive(Clone, Copy, Debug)]
pub(super) enum Drawn {
    Flash(Point, usize),
    Stroke(Point, Point, usize),
    Arc,
    Region,
    Pour(usize),
}

/// The contours of an open region: each point with the arc (centre, clockwise) that reached it.
type OpenContours = Vec<Vec<(Point, Option<(Point, bool)>)>>;

/// One region contour segment from `from` to `to`; an arc has its centre and direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReadSegment {
    from: Point,
    to: Point,
    arc: Option<(Point, bool)>,
}

#[derive(Debug, Default)]
struct ReadRounded {
    circles: Vec<(i64, Point)>,
    strips: Vec<(i64, Point, Point)>,
    outline: Vec<Point>,
    function: Option<&'static str>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ReadObject {
    pub(super) net: Option<String>,
    pub(super) pin: Option<(String, String)>,
    component: Option<String>,
}

impl ReadObject {
    /// Read one writer attribute, refusing redefinition before the previous value is cleared.
    fn set(&mut self, line: &str, outer: bool) -> Result<(), &'static str> {
        let record = line.strip_prefix("%TO.").and_then(|s| s.strip_suffix("*%")).ok_or("invalid object attribute")?;
        let fields = record.split(',').collect::<Vec<_>>();
        match fields.as_slice() {
            ["N", value] if self.net.is_none() => self.net = Some(read_field(value)?),
            ["C", value] if self.component.is_none() => self.component = Some(read_field(value)?),
            ["P", reference, pin] if outer && self.pin.is_none() => self.pin = Some((read_field(reference)?, read_field(pin)?)),
            _ => return Err("invalid or duplicate object attribute"),
        }
        Ok(())
    }

    /// Require a named delete to cancel one live field, not the aperture dictionary.
    fn clear(&mut self, line: &str) -> Result<(), &'static str> {
        match line {
            "%TD.N*%" if self.net.take().is_some() => Ok(()),
            "%TD.C*%" if self.component.take().is_some() => Ok(()),
            "%TD.P*%" if self.pin.take().is_some() => Ok(()),
            _ => Err("invalid object attribute delete"),
        }
    }
}

/// Decode a Gerber field without applying the exporter's net-name policy.
fn read_field(value: &str) -> Result<String, &'static str> {
    let mut field = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let digits = match chars.next() {
                    Some('u') => 4,
                    Some('U') => 8,
                    _ => return Err("unknown field escape"),
                };
                let hex = chars.by_ref().take(digits).collect::<String>();
                let decoded = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).ok_or("invalid field escape")?;
                if hex.len() != digits {
                    return Err("short field escape");
                }
                field.push(decoded);
            }
            '%' | '*' => return Err("unescaped delimiter"),
            c if c.is_control() => return Err("unescaped control character"),
            _ => field.push(c),
        }
    }
    Ok(field)
}

/// Parse a strictly positive unsigned millimeter dimension with exactly six decimals.
fn read_mm(value: &str) -> Result<i64, &'static str> {
    let invalid = "invalid aperture dimension";
    let (whole, fraction) = value.split_once('.').ok_or(invalid)?;
    if whole.is_empty() || !whole.bytes().all(|b| b.is_ascii_digit()) || fraction.len() != 6 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid);
    }
    let size = whole
        .parse::<i64>()
        .map_err(|_| invalid)?
        .checked_mul(1_000_000)
        .and_then(|w| fraction.parse::<i64>().ok().and_then(|f| w.checked_add(f)))
        .ok_or(invalid)?;
    if size <= 0 {
        return Err(invalid);
    }
    Ok(size)
}

/// Parse a signed, canonical macro coordinate in millimeters, on the nanometer grid.
fn read_macro_coordinate(value: &str) -> Result<i64, &'static str> {
    if value == "0.000000" {
        return Ok(0);
    }
    if let Some(magnitude) = value.strip_prefix('-') { read_mm(magnitude).map(|n| -n) } else { read_mm(value) }
}

/// Decode only the emitted fixed-parameter macro subset (Ucamco Gerber 2026.05 §§4.5.1.3, 4.5.1.4 and 4.5.1.6).
/// Exposure must be on; zero rotation means coordinates are already
/// in the aperture's axes. Refuse unsupported primitive parameters rather than ignoring them.
fn read_rounded_macro(lines: &mut std::str::Lines<'_>) -> Result<ReadRounded, &'static str> {
    let mut read = ReadRounded::default();
    let point = |x, y| Ok::<_, &'static str>(Point { x_nm: read_macro_coordinate(x)?, y_nm: read_macro_coordinate(y)? });
    for line in lines {
        if line == "%" {
            return if read.circles.is_empty() { Err("missing macro circles") } else { Ok(read) };
        }
        let fields: Vec<_> = line.strip_suffix('*').ok_or("invalid macro primitive")?.split(',').collect();
        match fields.as_slice() {
            ["1", "1", diameter, x, y, "0"] => read.circles.push((read_mm(diameter)?, point(x, y)?)),
            ["20", "1", width, x, y, end_x, end_y, "0"] => {
                let (start, end) = (point(x, y)?, point(end_x, end_y)?);
                if start == end {
                    return Err("collapsed macro strip");
                }
                read.strips.push((read_mm(width)?, start, end));
            }
            ["4", "1", "4", xy @ .., "0"] if read.outline.is_empty() && xy.len() == 10 => {
                for &[x, y] in xy.as_chunks::<2>().0 {
                    read.outline.push(point(x, y)?);
                }
                if read.outline.first() != read.outline.last() {
                    return Err("open macro outline");
                }
            }
            _ => return Err("unsupported macro primitive"),
        }
    }
    Err("unclosed macro")
}

/// Read canonical signed integer coordinates in the writer's absolute 4.6 millimeter format.
fn read_coordinate(value: &str) -> Result<i64, &'static str> {
    let number = value.parse::<i64>().map_err(|_| "invalid coordinate")?;
    if number.to_string() != value || number.unsigned_abs() > 9_999_999_999 {
        return Err("invalid coordinate");
    }
    Ok(number)
}

/// Deterministic `.SameCoordinates` GUID for `Frame::BOARD_ZERO` in direct `Gerber` unit tests.
fn board_zero_frame_id() -> String {
    same_coordinates_id(Resolved {
        anchor: crate::board::origin::Anchor::BoardZero,
        source: crate::board::origin::Source::Builtin,
        at: Point { x_nm: 0, y_nm: 0 },
        axes: "x_right_y_up",
    })
}

/// Read the fixture subset: file identity, modes, standard and rounded apertures,
/// the writer's per-definition/region TA/TD pairs and object attribute lifetimes,
/// operation order and structural contour closure.
/// Reconstruct circular centers from the preceding current point and signed I/J;
/// this is not a general Gerber parser or a CAM validity check.
pub(super) fn try_read_gerber(text: &str, expected_function: &str, expected_polarity: &str) -> Result<ReadGerber, &'static str> {
    if text.contains('\r') || !text.ends_with('\n') {
        return Err("invalid line endings");
    }
    let mut lines = text.lines();
    let software = format!("%TF.GenerationSoftware,PCBcraft,PCBcraft,{}*%", env!("CARGO_PKG_VERSION"));
    for expected in ["G04 PCBcraft fabrication output*", software.as_str()] {
        if lines.next() != Some(expected) {
            return Err("invalid header");
        }
    }
    let same_coordinates =
        lines.next().and_then(|line| line.strip_prefix("%TF.SameCoordinates,")).and_then(|line| line.strip_suffix("*%")).ok_or("invalid header")?;
    if uuid::Uuid::parse_str(same_coordinates).is_err() {
        return Err("invalid header");
    }
    let function = lines
        .next()
        .and_then(|line| line.strip_prefix("%TF.FileFunction,"))
        .and_then(|line| line.strip_suffix("*%"))
        .ok_or("invalid file function")?;
    let parts: Vec<_> = function.split(',').collect();
    let valid_function = match parts.as_slice() {
        ["Copper", layer, "Top" | "Bot" | "Inr"] => {
            layer.strip_prefix('L').and_then(|n| n.parse::<usize>().ok()).is_some_and(|n| (1..=64).contains(&n))
        }
        ["Soldermask" | "Paste" | "Legend", "Top" | "Bot"] | ["Profile", "NP"] => true,
        _ => false,
    };
    if !valid_function {
        return Err("invalid file function");
    }
    if function != expected_function {
        let (kind, detail) = expected_function.split_once(',').unwrap();
        if parts[0] != kind {
            return Err("wrong file function");
        }
        if kind == "Copper" && Some(parts[1]) != detail.split(',').next() {
            return Err("wrong copper ordinal");
        }
        return Err("wrong file side");
    }
    let polarity = format!("%TF.FilePolarity,{expected_polarity}*%");
    if lines.next() != Some(polarity.as_str()) {
        return Err("invalid file polarity");
    }
    for expected in ["%FSLAX46Y46*%", "%MOMM*%", "%LPD*%", "G01*"] {
        if lines.next() != Some(expected) {
            return Err("unsupported coordinate mode");
        }
    }
    let mut read = ReadGerber::default();
    let mut macros = BTreeMap::new();
    let mut selected = None;
    let mut position = None;
    // Each contour lists its points, with the arc (centre, clockwise) that reached each one.
    let mut region: Option<(&'static str, OpenContours)> = None;
    let mut mode = "G01*";
    let mut multi_quadrant = false;
    let mut body = false;
    let mut pending_function = None;
    let mut object = ReadObject::default();
    let copper = parts[0] == "Copper";
    let outer = copper && matches!(parts[2], "Top" | "Bot");
    while let Some(line) = lines.next() {
        if pending_function.is_some() && !line.starts_with("%ADD") && line != "G36*" {
            return Err("aperture function outside definition or region");
        }
        if let Some(value) = line.strip_prefix("%TA.AperFunction,").and_then(|value| value.strip_suffix("*%")) {
            if region.is_some() {
                return Err("attribute in region");
            }
            pending_function = Some(match value {
                "SMDPad,CuDef" => "SMDPad,CuDef",
                "ComponentPad" => "ComponentPad",
                "ViaPad" => "ViaPad",
                "Conductor" => "Conductor",
                "Material" => "Material",
                "Profile" => "Profile",
                _ => return Err("unsupported aperture function"),
            });
            continue;
        }
        if line == "M02*" {
            if region.is_some() {
                return Err("unclosed region");
            }
            if object != ReadObject::default() {
                return Err("object attributes not cleared");
            }
            if lines.next().is_some() {
                return Err("records after end");
            }
            if !macros.is_empty() {
                return Err("unused macro definition");
            }
            return Ok(read);
        }
        if let Some(name) = line.strip_prefix("%AMRoundRect") {
            if body {
                return Err("late macro definition");
            }
            let name = name.strip_suffix('*').and_then(read_aperture_code).ok_or("invalid macro name")?;
            if macros.contains_key(&name) || read.rounded.contains_key(&name) {
                return Err("duplicate macro definition");
            }
            macros.insert(name, read_rounded_macro(&mut lines)?);
            continue;
        }
        if let Some(definition) = line.strip_prefix("%ADD") {
            if body {
                return Err("late aperture definition");
            }
            let definition = definition.strip_suffix("*%").ok_or("invalid aperture")?;
            let function = pending_function.take();
            if let Some((code, name)) = definition.split_once("RoundRect") {
                let code = read_aperture_code(code).ok_or("invalid aperture code")?;
                let name = read_aperture_code(name).ok_or("invalid macro name")?;
                let aperture = ReadRounded { function, ..macros.remove(&name).ok_or("undefined macro")? };
                if name != code || read.apertures.contains_key(&code) || read.rounded.insert(code, aperture).is_some() {
                    return Err("invalid macro aperture definition");
                }
                if function.is_some() && lines.next() != Some("%TD.AperFunction*%") {
                    return Err("aperture function not cleared");
                }
                continue;
            }
            let (code_kind, dimensions) = definition.split_once(',').ok_or("invalid aperture")?;
            let kind = code_kind.chars().last().ok_or("invalid aperture")?;
            if !matches!(kind, 'C' | 'R' | 'O') {
                return Err("unsupported aperture");
            }
            let code = read_aperture_code(&code_kind[..code_kind.len() - 1]).ok_or("invalid aperture code")?;
            let dimensions = dimensions.split('X').map(read_mm).collect::<Result<Vec<_>, _>>()?;
            if dimensions.len() != if kind == 'C' { 1 } else { 2 } {
                return Err("invalid aperture arity");
            }
            let aperture = ReadAperture { kind, width: dimensions[0], height: *dimensions.last().unwrap(), function };
            if read.rounded.contains_key(&code) || read.apertures.insert(code, aperture).is_some() {
                return Err("duplicate aperture");
            }
            if function.is_some() && lines.next() != Some("%TD.AperFunction*%") {
                return Err("aperture function not cleared");
            }
            continue;
        }
        body = true;
        if line.starts_with("%TO.") || line.starts_with("%TD.") {
            if !copper || region.is_some() {
                return Err("object attribute outside copper object");
            }
            if line.starts_with("%TO.") {
                object.set(line, outer)?;
            } else {
                object.clear(line)?;
            }
        } else if let Some(code) = line.strip_prefix('D') {
            if region.is_some() {
                return Err("selection in region");
            }
            let code = code.strip_suffix('*').and_then(read_aperture_code).ok_or("invalid selection")?;
            if !read.apertures.contains_key(&code) && !read.rounded.contains_key(&code) {
                return Err("undefined aperture");
            }
            selected = Some(code);
        } else if line == "G36*" {
            if region.is_some() {
                return Err("nested region");
            }
            let function = pending_function.take().ok_or("missing region function")?;
            region = Some((function, Vec::new()));
            read.region_functions.push(function);
            read.objects.push((Some(function), object.clone()));
            read.drawn.push(if function == "Conductor" { Drawn::Pour(read.pours.len()) } else { Drawn::Region });
        } else if line == "G37*" {
            let (function, contours) = region.take().ok_or("region end without start")?;
            // Two linear segments only retrace one line; an arc closed by its chord encloses area.
            let open = |points: &Vec<(Point, Option<(Point, bool)>)>| {
                points.len() < 3
                    || (points.len() == 3 && points.iter().all(|point| point.1.is_none()))
                    || points.first().map(|p| p.0) != points.last().map(|p| p.0)
            };
            if contours.is_empty() || contours.iter().any(open) {
                return Err("region contour not closed");
            }
            if mode != "G01*" {
                return Err("region leaves circular mode");
            }
            if function == "Conductor" {
                read.pours.push(
                    contours
                        .iter()
                        .map(|points| points.windows(2).map(|pair| ReadSegment { from: pair[0].0, to: pair[1].0, arc: pair[1].1 }).collect())
                        .collect(),
                );
            } else {
                let [points] = contours.as_slice() else { return Err("invalid region operation") };
                if points.len() < 4 || points.iter().any(|point| point.1.is_some()) {
                    return Err("region contour not closed");
                }
                read.regions.push(points.iter().map(|point| point.0).collect());
            }
            if lines.next() != Some("%TD.AperFunction*%") {
                return Err("region function not cleared");
            }
        } else if line == "G75*" {
            if region.is_some() {
                return Err("G75 in region");
            }
            multi_quadrant = true;
        } else if matches!(line, "G01*" | "G02*" | "G03*") {
            if line != "G01*" && (!multi_quadrant || region.as_ref().is_some_and(|(function, _)| *function != "Conductor")) {
                return Err("unsupported circular mode");
            }
            mode = if line == "G01*" {
                "G01*"
            } else if line == "G02*" {
                "G02*"
            } else {
                "G03*"
            };
        } else if let Some(coordinates) = line.strip_prefix('X') {
            let (x, rest) = coordinates.split_once('Y').ok_or("invalid coordinate")?;
            let (y, operation) = rest.split_once('D').ok_or("invalid coordinate")?;
            let (y, offset) = match y.split_once('I') {
                Some((y, offset)) => {
                    let (i, j) = offset.split_once('J').ok_or("invalid arc offset")?;
                    (y, Some((read_coordinate(i)?, read_coordinate(j)?)))
                }
                None => (y, None),
            };
            let point = Point { x_nm: read_coordinate(x)?, y_nm: read_coordinate(y)? };
            if offset.is_some() != (mode != "G01*") || (offset.is_some() && operation != "01*") {
                return Err("invalid arc operation");
            }
            if let Some((function, contours)) = region.as_mut() {
                match operation {
                    "02*" if contours.is_empty() || *function == "Conductor" => contours.push(vec![(point, None)]),
                    "01*" if !contours.is_empty() => {
                        let start: Point = position.ok_or("draw without position")?;
                        let arc = offset.map(|(i, j)| (Point { x_nm: start.x_nm + i, y_nm: start.y_nm + j }, mode == "G02*"));
                        // An arc needs a circle: its centre may be neither of its end points.
                        if arc.is_some_and(|(center, _)| center == start || center == point) {
                            return Err("arc without radius");
                        }
                        contours.last_mut().ok_or("invalid region operation")?.push((point, arc));
                    }
                    _ => return Err("invalid region operation"),
                }
            } else {
                match operation {
                    "03*" => {
                        let code = selected.ok_or("undefined aperture")?;
                        read.drawn.push(Drawn::Flash(point, code));
                        let function = if let Some(&aperture) = read.apertures.get(&code) {
                            read.flashes.push((point, aperture));
                            aperture.function
                        } else {
                            read.rounded_flashes.push((point, code));
                            read.rounded[&code].function
                        };
                        read.objects.push((function, object.clone()));
                    }
                    "01*" => {
                        let aperture = *read.apertures.get(&selected.ok_or("undefined aperture")?).ok_or("unsupported stroke aperture")?;
                        if aperture.kind != 'C' {
                            return Err("unsupported stroke aperture");
                        }
                        let start = position.ok_or("draw without position")?;
                        if let Some((i, j)) = offset {
                            let center = Point { x_nm: start.x_nm + i, y_nm: start.y_nm + j };
                            read.arcs.push(ReadArc { start, end: point, center, clockwise: mode == "G02*", width: aperture.width });
                            read.drawn.push(Drawn::Arc);
                        } else {
                            read.strokes.push((start, point, aperture));
                            read.drawn.push(Drawn::Stroke(start, point, selected.ok_or("undefined aperture")?));
                        }
                        read.objects.push((aperture.function, object.clone()));
                    }
                    "02*" => (),
                    _ => return Err("unsupported coordinate operation"),
                }
            }
            position = Some(point);
        } else {
            return Err("unsupported record");
        }
    }
    Err("missing end record")
}

/// Parse an unsigned D-code of at least 10 with no sign or leading zeroes.
fn read_aperture_code(value: &str) -> Option<usize> {
    let code = value.parse::<usize>().ok()?;
    (code >= 10 && code.to_string() == value).then_some(code)
}

/// Filename suffix and independent expected X2 file function and polarity.
type GerberFile = (&'static str, &'static str, &'static str);
const TOP_COPPER: GerberFile = ("-Top.gbr", "Copper,L1,Top", "Positive");
const BOTTOM_PASTE: GerberFile = ("-Paste_Bottom.gbr", "Paste,Bot", "Positive");
const TOP: [GerberFile; 3] = [TOP_COPPER, ("-Mask_Top.gbr", "Soldermask,Top", "Negative"), ("-Paste_Top.gbr", "Paste,Top", "Positive")];
const BOTTOM: [GerberFile; 3] = [("-Bottom.gbr", "Copper,L2,Bot", "Positive"), ("-Mask_Bottom.gbr", "Soldermask,Bot", "Negative"), BOTTOM_PASTE];

/// Return the two-layer fixture's copper, mask and paste expectations in that order
/// for the given side. Bottom copper is L2.
fn surface_files(bottom: bool) -> [GerberFile; 3] {
    if bottom { BOTTOM } else { TOP }
}

fn read_gerber(outputs: &[Output], (suffix, function, polarity): GerberFile) -> ReadGerber {
    try_read_gerber(file(outputs, suffix), function, polarity).unwrap_or_else(|error| panic!("{suffix}: {error}"))
}

/// A mixed, command-built package uses C/R/O and a rounded macro in one file, including the swapped rectangle.
/// Ucamco Gerber Layer Format Specification 2026.05 section 4.4 defines these standard templates.
#[test]
fn mixed_pad_shapes_use_standard_flashes_with_resolved_sizes() {
    let s = aperture_fixture_with_pads(
        &[
            (PadShape::Circle, 400_000, 400_000, 0),
            (PadShape::Rectangle, 800_000, 400_000, 0),
            (PadShape::Rectangle, 800_000, 400_000, 90),
            (PadShape::Oval, 800_000, 400_000, 0),
            (PadShape::RoundedRectangle, 800_000, 400_000, 0),
        ],
        0,
        false,
    );
    let outputs = view(&s).fabrication_outputs().unwrap();
    let archive = Archive::new(&outputs).unwrap();
    let plotted = review::Package::read(archive.bytes()).unwrap();
    let top = plotted.layers.iter().find(|layer| layer.role == review::LayerRole::TopCopper).unwrap();
    assert_eq!(top.marks.len(), 13);
    let read = read_gerber(&outputs, TOP_COPPER);
    assert!(read.strokes.is_empty() && read.regions.is_empty());
    assert_eq!(read.apertures.len(), 4);
    assert_eq!(read.rounded.len(), 1);
    assert_eq!(read.rounded[&14].function, Some("SMDPad,CuDef"));
    assert_eq!(read.rounded_flashes, [(Point { x_nm: 38_000_001, y_nm: 25_000_003 }, 14)]);
    let expected = [('C', 400_000, 400_000), ('R', 800_000, 400_000), ('R', 400_000, 800_000), ('O', 800_000, 400_000)];
    assert_eq!(read.flashes.len(), expected.len());
    for (((center, aperture), pad), (kind, width, height)) in read.flashes.iter().zip(view(&s).footprints().next().unwrap().pads).zip(expected) {
        assert_eq!(*center, Point { x_nm: pad.center.x_nm, y_nm: -pad.center.y_nm });
        assert_eq!(*aperture, ReadAperture { kind, width, height, function: Some("SMDPad,CuDef") });
    }
    assert_eq!(outputs, view(&s).fabrication_outputs().unwrap());
    assert_eq!(zip(&outputs).unwrap(), zip(&view(&s).fabrication_outputs().unwrap()).unwrap());
}

/// Untransformed standard apertures retain global X/Y dimensions (Ucamco Gerber 2026.05 section 4.4).
/// Rectangle flash extents and half-grid fallback regions match the resolved corners exactly;
/// equal-parity obround flashes match the land capsule, while mixed-parity obrounds retain
/// the existing rounded-endpoint stroke rather than claiming exact contour equivalence.
#[test]
fn standard_pad_apertures_read_back_on_copper_mask_and_paste() {
    for (shape, width, height, kind) in [
        (PadShape::Circle, 400_001, 400_001, 'C'),
        (PadShape::Rectangle, 800_000, 400_002, 'R'),
        (PadShape::Rectangle, 800_001, 400_003, 'R'),
        (PadShape::Rectangle, 800_000, 400_003, 'R'),
        (PadShape::Oval, 400_003, 800_001, 'O'),
        (PadShape::Oval, 400_001, 400_001, 'O'),
        (PadShape::Rectangle, 1, 2, 'R'),
        (PadShape::Oval, 2, 1, 'O'),
    ] {
        for (pad_rotation, rotation) in [(0, 0), (90, 0), (0, 90), (90, 90), (0, 270)] {
            for bottom in [false, true] {
                let s = aperture_fixture(shape.clone(), width, height, pad_rotation, rotation, bottom);
                let outputs = view(&s).fabrication_outputs().unwrap();
                let pads: Vec<_> = view(&s).footprints().flat_map(|f| f.pads).collect();
                for (output, function) in surface_files(bottom).into_iter().zip(["SMDPad,CuDef", "Material", "Material"]) {
                    let read = read_gerber(&outputs, output);
                    assert!(read.region_functions.iter().all(|&actual| actual == function));
                    if shape == PadShape::Oval && width % 2 != height % 2 {
                        let function = (function == "Material").then_some(function);
                        assert!(read.flashes.is_empty() && read.regions.is_empty());
                        assert_eq!(read.strokes.len(), pads.len());
                        for ((a, b, aperture), pad) in read.strokes.iter().zip(&pads) {
                            let corners = pad.copper.unwrap();
                            let x = (corners[1].x_nm - corners[0].x_nm).abs() + (corners[2].x_nm - corners[1].x_nm).abs();
                            let y = (corners[1].y_nm - corners[0].y_nm).abs() + (corners[2].y_nm - corners[1].y_nm).abs();
                            assert_eq!(*aperture, ReadAperture { kind: 'C', width: x.min(y), height: x.min(y), function });
                            assert_eq!((a.x_nm + b.x_nm, a.y_nm + b.y_nm), (2 * pad.center.x_nm, -2 * pad.center.y_nm));
                            let span = (x - y).abs() + 1;
                            assert_eq!(((a.x_nm - b.x_nm).abs(), (a.y_nm - b.y_nm).abs()), if x > y { (span, 0) } else { (0, span) });
                        }
                        continue;
                    }
                    assert!(read.strokes.is_empty());
                    assert!(read.apertures.values().all(|aperture| aperture.function == Some(function)));
                    if shape == PadShape::Rectangle && (width % 2 != 0 || height % 2 != 0) {
                        assert!(read.flashes.is_empty() && read.apertures.is_empty());
                        assert_eq!(read.regions.len(), pads.len());
                        for (region, pad) in read.regions.iter().zip(&pads) {
                            let corners = pad.copper.unwrap();
                            let expected: Vec<_> =
                                corners.iter().chain(std::iter::once(&corners[0])).map(|p| Point { x_nm: p.x_nm, y_nm: -p.y_nm }).collect();
                            assert_eq!(*region, expected, "half-grid rectangle keeps its exact contour");
                        }
                        continue;
                    }
                    assert!(read.regions.is_empty());
                    assert_eq!(read.apertures.len(), 1, "equal pads share an aperture");
                    assert_eq!(read.flashes.len(), pads.len());
                    for ((center, aperture), pad) in read.flashes.iter().zip(&pads) {
                        assert_eq!(*center, Point { x_nm: pad.center.x_nm, y_nm: -pad.center.y_nm });
                        assert_eq!(aperture.kind, kind);
                        let expected_size = if (pad_rotation / 90 + rotation / 90).is_multiple_of(2) { (width, height) } else { (height, width) };
                        assert_eq!((aperture.width, aperture.height), expected_size, "final axis order, including two quarter turns and mirror");
                        let corners = pad.copper.unwrap();
                        let (min_x, max_x) = (corners.iter().map(|p| p.x_nm).min().unwrap(), corners.iter().map(|p| p.x_nm).max().unwrap());
                        let (min_y, max_y) = (corners.iter().map(|p| p.y_nm).min().unwrap(), corners.iter().map(|p| p.y_nm).max().unwrap());
                        assert_eq!((aperture.width, aperture.height), (max_x - min_x, max_y - min_y));
                        if shape == PadShape::Rectangle {
                            assert_eq!(2 * center.x_nm - aperture.width, 2 * min_x);
                            assert_eq!(2 * center.x_nm + aperture.width, 2 * max_x);
                            assert_eq!(2 * center.y_nm - aperture.height, -2 * max_y);
                            assert_eq!(2 * center.y_nm + aperture.height, -2 * min_y);
                        }
                    }
                }
                for output in surface_files(!bottom) {
                    let opposite = read_gerber(&outputs, output);
                    assert!(opposite.flashes.is_empty() && opposite.regions.is_empty() && opposite.strokes.is_empty(), "{}", output.0);
                }
            }
        }
    }
}

/// Shape and X/Y order are part of aperture identity, even when numerical sizes coincide.
/// A round stroke after a rectangular/obround flash must reselect a circular aperture.
#[test]
fn aperture_identity_and_selection_retain_shape_and_orientation() {
    let mut gerber = Gerber::new(Frame::BOARD_ZERO);
    let point = Point { x_nm: 0, y_nm: 0 };
    for aperture in [
        Aperture::Circle(400_000),
        Aperture::Rectangle(400_000, 400_000),
        Aperture::Obround(400_000, 400_000),
        Aperture::Rectangle(800_000, 400_000),
        Aperture::Rectangle(400_000, 800_000),
        Aperture::Obround(800_000, 400_000),
        Aperture::Obround(400_000, 800_000),
    ] {
        gerber.aperture(aperture, Some(ApertureFunction::Material));
        gerber.body.push_str("X0Y0D03*\n");
    }
    gerber.stroke(&[point, Point { x_nm: 1_000_000, y_nm: 0 }], 400_000, Some(ApertureFunction::Material));
    let text = gerber.finish("Soldermask,Top", "Negative", &board_zero_frame_id(), "");
    let read = try_read_gerber(&text, "Soldermask,Top", "Negative").unwrap();
    assert_eq!(read.apertures.len(), 7);
    assert_eq!(read.flashes.len(), 7);
    assert_eq!(
        read.flashes,
        [
            ('C', 400_000, 400_000),
            ('R', 400_000, 400_000),
            ('O', 400_000, 400_000),
            ('R', 800_000, 400_000),
            ('R', 400_000, 800_000),
            ('O', 800_000, 400_000),
            ('O', 400_000, 800_000),
        ]
        .map(|(kind, width, height)| (point, ReadAperture { kind, width, height, function: Some("Material") }))
    );
    assert_eq!(
        read.strokes,
        [(point, Point { x_nm: 1_000_000, y_nm: 0 }, ReadAperture { kind: 'C', width: 400_000, height: 400_000, function: Some("Material") })]
    );
    assert_eq!(read.strokes[0].2.kind, 'C');
    assert_eq!(read.strokes[0].2.width, 400_000);
    assert_eq!(text.matches("D10*\n").count(), 2, "circle is selected again after the last O flash");
}

/// Non-cardinal rectangles retain their exact polygon and obrounds their existing round stroke.
#[test]
fn rotated_rectangular_and_obround_pad_fallbacks_retain_geometry() {
    for shape in [PadShape::Rectangle, PadShape::Oval] {
        for (pad_rotation, rotation) in [(45, 0), (0, 37), (13, 90)] {
            for bottom in [false, true] {
                let s = aperture_fixture(shape.clone(), 800_000, 400_000, pad_rotation, rotation, bottom);
                let outputs = view(&s).fabrication_outputs().unwrap();
                assert_eq!(outputs, view(&s).fabrication_outputs().unwrap());
                assert_eq!(zip(&outputs).unwrap(), zip(&view(&s).fabrication_outputs().unwrap()).unwrap());
                let read = read_gerber(&outputs, surface_files(bottom)[2]);
                let pads: Vec<_> = view(&s).footprints().flat_map(|f| f.pads).collect();
                assert!(read.flashes.is_empty());
                if shape == PadShape::Oval {
                    assert!(read.regions.is_empty());
                    assert_eq!(read.strokes.len(), pads.len());
                    for ((a, b, aperture), pad) in read.strokes.iter().zip(pads) {
                        assert_eq!(aperture.kind, 'C');
                        assert!((aperture.width - 400_000).abs() <= 1);
                        assert_eq!(a.x_nm + b.x_nm, 2 * pad.center.x_nm);
                        assert_eq!(a.y_nm + b.y_nm, -2 * pad.center.y_nm);
                        let corners = pad.copper.unwrap();
                        let (dx, dy) = ((corners[1].x_nm - corners[0].x_nm) as f64, -(corners[1].y_nm - corners[0].y_nm) as f64);
                        let length = dx.hypot(dy);
                        // Existing endpoint and projected-corner rounding each contributes <= 1 nm.
                        assert!(((b.x_nm - a.x_nm) as f64 - dx * 400_000. / length).abs() <= 2.);
                        assert!(((b.y_nm - a.y_nm) as f64 - dy * 400_000. / length).abs() <= 2.);
                    }
                } else {
                    assert!(read.strokes.is_empty());
                    assert_eq!(read.regions.len(), pads.len());
                    for (region, pad) in read.regions.iter().zip(pads) {
                        assert_eq!(region.first(), region.last());
                        let corners = pad.copper.unwrap();
                        let expected: Vec<_> =
                            corners.iter().chain(std::iter::once(&corners[0])).map(|p| Point { x_nm: p.x_nm, y_nm: -p.y_nm }).collect();
                        assert_eq!(*region, expected);
                    }
                }
            }
        }
    }
}

/// Windowed paste at a non-right-angle placement: each opening is written separately on the
/// mounting paste layer only. The rectangle becomes one filled region with its exact placed
/// corners and the oval one round-ended stroke; nothing is flashed for the full land, and the
/// openings follow a flip to the bottom paste layer. Positions are checked against the pad
/// centre in output coordinates (Y up), not only against the engine's resolved openings.
#[test]
fn windowed_paste_at_a_non_right_angle_writes_separate_regions_and_strokes() {
    use crate::board::{
        definition::{WINDOWED_PASTE_FORMAT, basic_components},
        padstack::{LandGeometry, OffsetLand, PadStack, tests::place_windowed},
        setup::Side,
    };
    const OFFSET: i64 = 150_000;
    let opening = |shape, width_nm, height_nm, x_nm| OffsetLand {
        geometry: LandGeometry { width_nm, height_nm, rotation: 0, shape, corner_radius_nm: 0 },
        offset: Point { x_nm, y_nm: 0 },
    };
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.format = WINDOWED_PASTE_FORMAT.into();
    definition.pads[0].pad_stack = Some(Box::new(PadStack {
        mounting_paste_openings: vec![opening(PadShape::Rectangle, 200_000, 200_000, -OFFSET), opening(PadShape::Oval, 150_000, 300_000, OFFSET)],
        ..PadStack::default()
    }));
    let (mut s, id, origin) = place_windowed(definition);
    let out = |p: Point| Point { x_nm: p.x_nm, y_nm: -p.y_nm };
    let length = |a: Point, b: Point| ((b.x_nm - a.x_nm) as f64).hypot((b.y_nm - a.y_nm) as f64);
    for bottom in [false, true] {
        let side = if bottom { "back" } else { "front" };
        s.apply(
            crate::SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint":id,"x_nm":origin.x_nm,"y_nm":origin.y_nm,"rotation":30,"side":side,"expected_revision":s.revision()}),
        )
        .unwrap();
        let pad = view(&s).footprint(&id).unwrap().pads.into_iter().find(|pad| pad.number == "1").unwrap();
        let (mounting, other) = if bottom { (Side::Back, Side::Front) } else { (Side::Front, Side::Back) };
        assert!(pad.paste_openings(other).is_empty());
        let [rectangle, oval] = pad.paste_openings(mounting) else { panic!("expected two openings, got {:?}", pad.paste_openings(mounting)) };

        // The openings sit 150 µm either side of the pad centre on the footprint X axis, turned
        // 30°. Seen from the top a back-side footprint is mirrored, so only the top checks sense.
        let center = out(pad.center);
        let (r, o) = (out(rectangle.center), out(oval.center));
        assert!((r.x_nm + o.x_nm - 2 * center.x_nm).abs() <= 1 && (r.y_nm + o.y_nm - 2 * center.y_nm).abs() <= 1);
        assert!((length(center, r) - OFFSET as f64).abs() <= 2.);
        let (dx, dy) = ((o.x_nm - r.x_nm) as f64, (o.y_nm - r.y_nm) as f64);
        assert!((dy.abs() / dx.abs() - 30_f64.to_radians().tan()).abs() < 1e-4, "axis {dx}, {dy}");
        if !bottom {
            let (cos, sin) = (30_f64.to_radians().cos(), 30_f64.to_radians().sin());
            assert!((dx - 2. * OFFSET as f64 * cos).abs() <= 2. && (dy - 2. * OFFSET as f64 * sin).abs() <= 2., "axis {dx}, {dy}");
        }

        let outputs = view(&s).fabrication_outputs().unwrap();
        let [copper, _, paste] = surface_files(bottom);
        let read = read_gerber(&outputs, paste);
        // The rectangle is one filled region with its exact placed corners and 200 µm sides.
        let corners = rectangle.corners;
        let expected: Vec<_> = corners.iter().chain(std::iter::once(&corners[0])).map(|&p| out(p)).collect();
        assert_eq!(read.regions.iter().filter(|region| **region == expected).count(), 1);
        for pair in expected.windows(2) {
            assert!((length(pair[0], pair[1]) - 200_000.).abs() <= 2.);
        }
        // The oval is one stroke of its 150 µm width, centred on the opening, 150 µm long along
        // the footprint Y axis and so across the line joining the two openings.
        let [(a, b, aperture)] = read.strokes.as_slice() else { panic!("expected one stroke, got {:?}", read.strokes) };
        assert_eq!(aperture.kind, 'C');
        assert!((aperture.width - 150_000).abs() <= 1);
        assert!((a.x_nm + b.x_nm - 2 * o.x_nm).abs() <= 1 && (a.y_nm + b.y_nm - 2 * o.y_nm).abs() <= 1);
        assert!((length(*a, *b) - 150_000.).abs() <= 2.);
        let (sx, sy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
        assert!((sx * dx + sy * dy).abs() / (length(*a, *b) * dx.hypot(dy)) < 1e-4);
        // Nothing is flashed for pad 1's full land; pad 2 keeps its one derived opening.
        assert!(read.flashes.iter().all(|(point, _)| *point != center));
        assert!(read.rounded_flashes.iter().all(|(point, _)| *point != center));
        assert_eq!(read.regions.len() + read.flashes.len() + read.rounded_flashes.len(), 2);

        // No opening reaches the other paste face or the copper of the mounting face.
        let opposite = read_gerber(&outputs, surface_files(!bottom)[2]);
        assert!(opposite.regions.is_empty() && opposite.strokes.is_empty());
        assert!(opposite.flashes.is_empty() && opposite.rounded_flashes.is_empty());
        let copper = read_gerber(&outputs, copper);
        assert!(!copper.regions.contains(&expected));
        assert!(copper.strokes.iter().all(|(_, _, aperture)| aperture.width != 150_000));
    }
}

/// Read exact corner diameters and verify the whole union: four circles centered on the
/// inner contour, one diameter-wide strip along each edge, and a filled closed inner outline.
/// Ucamco Gerber 2026.05 §§4.5.1.3, 4.5.1.4 and 4.5.1.6 specify the parsed primitives.
#[test]
fn rounded_pad_macros_read_back_radius_and_orientation() {
    for (local, placed) in [(0, 0), (0, 90), (0, 37), (37, 0), (13, 37)] {
        for bottom in [false, true] {
            let mut s = aperture_fixture(PadShape::RoundedRectangle, 800_000, 400_000, local, placed, bottom);
            s.apply(crate::SET_PLACEMENT_ORIGIN, &json!({"board":s.project().unwrap().board_target().unwrap().board,"origin":{"kind":"point","x_nm":1_000_003,"y_nm":-2_000_007},"expected_revision":s.revision()})).unwrap();
            let fabrication = view(&s).fabrication().unwrap();
            if (local, placed) == (0, 37) {
                let revision = s.revision();
                let returned = s.execute(EXPORT_FABRICATION, &json!({})).unwrap();
                let capture = s.export_fabrication_archive(&json!({})).unwrap();
                assert_eq!(
                    returned["fabrication"],
                    json!({
                        "files": fabrication.files,
                        "origin": fabrication.origin,
                        "drill_chart": fabrication.drill_chart,
                        "drill_census": fabrication.drill_census,
                        "outline": fabrication.outline,
                        "manifest": embedded_manifest(&capture),
                    })
                );
                assert_eq!(s.revision(), revision);
                assert_eq!(zip(&fabrication.files).unwrap(), zip(&view(&s).fabrication_outputs().unwrap()).unwrap());
            }
            let pads = view(&s).footprints().next().unwrap().pads;
            let expected_angle = if bottom { f64::from(placed) - f64::from(local) } else { f64::from(placed) + f64::from(local) };
            let (sin, cos) = expected_angle.to_radians().sin_cos();
            for output in surface_files(bottom) {
                let read = read_gerber(&fabrication.files, output);
                assert!(read.regions.is_empty() && read.strokes.is_empty() && read.flashes.is_empty(), "{}", output.0);
                assert_eq!(read.rounded_flashes.len(), pads.len());
                if placed.is_multiple_of(90) {
                    assert_eq!(read.rounded.len(), 1, "identical projected geometry reuses its aperture");
                }
                for (&(at, code), pad) in read.rounded_flashes.iter().zip(&pads) {
                    assert_eq!(at, Point { x_nm: pad.center.x_nm - 1_000_003, y_nm: -(pad.center.y_nm + 2_000_007) });
                    assert_eq!(pad.corner_radius_nm, 100_000);
                    let aperture = &read.rounded[&code];
                    assert_eq!((aperture.circles.len(), aperture.strips.len(), aperture.outline.len()), (4, 4, 5));
                    assert!(aperture.circles.iter().all(|(d, _)| *d == 2 * pad.corner_radius_nm), "exact authored radius in nanometers");
                    let vertices = &aperture.outline[..4];
                    for (&vertex, (_, circle)) in vertices.iter().zip(&aperture.circles) {
                        assert_eq!(vertex, *circle);
                    }
                    for ((&start, &end), strip) in aperture.outline.iter().zip(&aperture.outline[1..]).zip(&aperture.strips) {
                        assert_eq!(*strip, (2 * pad.corner_radius_nm, start, end));
                    }
                    // Check the model-to-file frame independently of the emitter. The model
                    // rounds each rotation and the final inner vertices, not the Gerber radius.
                    for (x, y) in [(-300_000., -100_000.), (-300_000., 100_000.), (300_000., -100_000.), (300_000., 100_000.)] {
                        let (x, y) = (x * cos - y * sin, x * sin + y * cos);
                        assert!(vertices.iter().any(|p| (p.x_nm as f64 - x).abs() <= 2. && (p.y_nm as f64 - y).abs() <= 2.));
                    }
                }
            }
            for output in surface_files(!bottom) {
                assert!(read_gerber(&fabrication.files, output).rounded_flashes.is_empty());
            }
        }
    }
}

/// The maximum legal radius fills a point core as one disk, or a line core as a capsule.
#[test]
fn rounded_pad_macros_handle_point_and_line_cores() {
    for width in [2, 4] {
        let s = aperture_fixture(PadShape::RoundedRectangle, width, 2, 0, 0, false);
        let outputs = view(&s).fabrication_outputs().unwrap();
        let read = read_gerber(&outputs, TOP_COPPER);
        assert!(read.regions.is_empty());
        assert_eq!(read.rounded.len(), 1);
        assert_eq!(read.rounded_flashes.len(), 2);
        let aperture = &read.rounded[&read.rounded_flashes[0].1];
        assert!(aperture.outline.is_empty());
        if width == 2 {
            assert_eq!(aperture.circles, [(2, Point { x_nm: 0, y_nm: 0 })]);
            assert!(aperture.strips.is_empty());
        } else {
            let (start, end) = (Point { x_nm: -1, y_nm: 0 }, Point { x_nm: 1, y_nm: 0 });
            assert_eq!(aperture.circles, [(2, start), (2, end)]);
            assert_eq!(aperture.strips, [(2, start, end)]);
        }
    }
}

/// A chamfered rectangle with rounded corners is analytic pad material: the writer gives each
/// land one SMD pad region whose rounded corners are multi-quadrant arcs (§4.10.2 allows G02
/// and G03 in a region). Manufacturing reads that package back, draws both pads' area within
/// the arc flattening and credits each pad's copper to its pin; the connectivity check of the
/// package matches the board, and an export with assembly layers is accepted.
#[test]
fn rounded_chamfered_pad_regions_read_back_through_manufacturing() {
    let (size_nm, rounding_ppm, chamfer_ppm, chamfered) = ([1_200_000, 800_000], 200_000, 250_000, [true, false, false, false]);
    let shape = PadShape::ChamferedRectangle { rounding_ppm, chamfer_ppm, chamfered, offset_nm: 0 };
    // Two such pads on a resistor, placed inside the test outline so no copper is clipped away.
    let (origin, inside) = (Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 10_000_000, y_nm: 10_000_000 });
    let pads = std::array::from_fn::<_, 2, _>(|_| (shape.clone(), size_nm[0], size_nm[1], 0));
    let mut s = aperture_fixture_at(&pads, 0, false, origin, inside, None, None);
    s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    let outputs = s.export_fabrication(&json!({})).unwrap();
    let copper = &outputs.iter().find(|file| file.name.ends_with(TOP_COPPER.0)).unwrap().contents;
    let pad_region = copper.split("%TA.AperFunction,SMDPad,CuDef*%\nG36*\n").nth(1).and_then(|rest| rest.split("G37*").next()).unwrap();
    assert!(pad_region.contains("G02*") || pad_region.contains("G03*"), "the fixture writes arcs in a pad region:\n{copper}");

    let package = review::Package::read(&zip(&outputs).unwrap()).unwrap();
    let top = package.layers.iter().find(|layer| layer.role == review::LayerRole::TopCopper).unwrap();
    let area: f64 = top
        .marks
        .iter()
        .map(|mark| match mark {
            review::Mark::Polygon(v) => {
                v.iter()
                    .zip(v.iter().cycle().skip(1))
                    .map(|(a, b)| (a.x_nm as f64) * (b.y_nm as f64) - (a.y_nm as f64) * (b.x_nm as f64))
                    .sum::<f64>()
                    .abs()
                    / 2.
            }
            other => panic!("pad regions read back as polygons: {other:?}"),
        })
        .sum();
    let land = pcbcraft_geometry::planar::Regions::chamfered_rectangle(size_nm, rounding_ppm, chamfer_ppm, chamfered).unwrap();
    let exact = 2. * land.area().unwrap().value_nm2;
    // Chords within 1 µm of each rounded corner remove at most the land's perimeter times 1 µm.
    let flattening = 2. * 2. * (size_nm[0] + size_nm[1]) as f64 * 1e3;
    assert!((area - exact).abs() < flattening, "{area} against {exact}");
    let pins: Vec<_> = top.pads.iter().map(|pad| (pad.reference.as_str(), pad.pin.as_str(), pad.marks.len())).collect();
    assert!(matches!(pins[..], [("R1", "1", 1..), ("R1", "2", 1..)]), "{pins:?}");

    let report = view(&s).check_fabrication_connectivity(&zip(&outputs).unwrap());
    assert_eq!(report.verdict, review::connectivity::Verdict::Match, "{report:#?}");
    assert!(report.missing_pads.is_empty() && report.incomplete.is_empty(), "{report:#?}");
    assert_eq!(report.checked.pads, 2);

    let mut configuration = full_recipe(&s, "kit");
    configuration["assembly_layers"] = json!(true);
    let files = s.export_fabrication(&json!({"configuration": configuration})).unwrap();
    assert!(files.iter().any(|file| file.name == "kit-Assembly_Top.gbr"));
}

/// Assert exact refusal reasons for wrong X2 metadata, unsupported modes, noncanonical
/// aperture spellings and misordered or structurally unclosed contours.
#[test]
fn gerber_subset_reader_rejects_header_syntax_and_order_mutations() {
    let s = aperture_fixture_with_pads(
        &[(PadShape::Circle, 400_000, 400_000, 0), (PadShape::Rectangle, 800_000, 400_000, 0), (PadShape::Oval, 800_000, 400_000, 0)],
        0,
        false,
    );
    let outputs = view(&s).fabrication_outputs().unwrap();
    let (suffix, function, polarity) = TOP_COPPER;
    let text = file(&outputs, suffix);
    assert_eq!(read_gerber(&outputs, TOP_COPPER).flashes.len(), 3);
    let first_definition = text.lines().find(|line| line.starts_with("%ADD")).unwrap();
    let set = "%TA.AperFunction,SMDPad,CuDef*%\n";
    let clear = "%TD.AperFunction*%\n";
    let definition_block = format!("{set}{first_definition}\n{clear}");
    let same_coordinates_line = text.lines().find(|line| line.starts_with("%TF.SameCoordinates,")).unwrap();
    for (mutant, reason) in [
        (text.replace(&format!("{same_coordinates_line}\n"), ""), "invalid header"),
        (text.replace("%TF.FileFunction,Copper,L1,Top*%", "%TF.FileFunction,Unknown*%"), "invalid file function"),
        (text.replace("%TF.FileFunction,Copper,L1,Top*%", "%TF.FileFunction,Legend,Top*%"), "wrong file function"),
        (text.replace("Copper,L1,Top", "Copper,L1,Bot"), "wrong file side"),
        (text.replace("Copper,L1,Top", "Copper,L2,Top"), "wrong copper ordinal"),
        (text.replace("%TF.FilePolarity,Positive*%", "%TF.FilePolarity,Negative*%"), "invalid file polarity"),
        (text.replace("%MOMM*%", "%MOIN*%"), "unsupported coordinate mode"),
        (text.replace("%FSLAX46Y46*%", "%FSLAX45Y45*%"), "unsupported coordinate mode"),
        (text.replace("G01*", "G02*"), "unsupported coordinate mode"),
        (text.replace("%LPD*%", "%LPC*%"), "unsupported coordinate mode"),
        (text.replace("G01*\n", "G01*\n%LPC*%\n"), "unsupported record"),
        (text.replace("G01*\n", "G01*\n%LR90*%\n"), "unsupported record"),
        (text.replace("G01*\n", "G01*\n%LS2*%\n"), "unsupported record"),
        (text.replace("G01*\n", "G01*\n%LMX*%\n"), "unsupported record"),
        (text.replace("R,0.800000", "R,-0.800000"), "invalid aperture dimension"),
        (text.replace("R,0.800000", "R,-0.000001"), "invalid aperture dimension"),
        (text.replace("R,0.800000", "R,0.000000"), "invalid aperture dimension"),
        (text.replace("R,0.800000", "R,0.80000"), "invalid aperture dimension"),
        (text.replace("R,0.800000", "R,0.800000X0.100000"), "invalid aperture arity"),
        (text.replace("\nD10*\n", "\nD99*\n"), "undefined aperture"),
        (text.replace("\nD10*\n", "\nD+10*\n"), "invalid selection"),
        (text.replace("\nD10*\n", "\nD010*\n"), "invalid selection"),
        (text.replace("%ADD10", "%ADD+10").replace("\nD10*\n", "\nD+10*\n"), "invalid aperture code"),
        (text.replace("%ADD10", "%ADD010"), "invalid aperture code"),
        (text.replacen(&definition_block, &definition_block.repeat(2), 1), "duplicate aperture"),
        (text.replace("M02*", &format!("{definition_block}M02*")), "late aperture definition"),
        (text.replacen(set, "", 1), "invalid object attribute delete"),
        (text.replacen(clear, "", 1), "aperture function not cleared"),
        (text.replacen("SMDPad,CuDef", "SMDPad", 1), "unsupported aperture function"),
        (text.replace("M02*", &format!("{set}M02*")), "aperture function outside definition or region"),
        (text.replace("M02*\n", ""), "missing end record"),
        (format!("{text}G01*\n"), "records after end"),
    ] {
        assert_ne!(mutant, text, "mutation must affect fixture");
        assert_eq!(try_read_gerber(&mutant, function, polarity).unwrap_err(), reason);
    }
    let bottom = aperture_fixture(PadShape::Circle, 400_000, 400_000, 0, 0, true);
    let outputs = view(&bottom).fabrication_outputs().unwrap();
    let (paste_suffix, paste_function, paste_polarity) = BOTTOM_PASTE;
    let paste = file(&outputs, paste_suffix);
    assert_eq!(read_gerber(&outputs, BOTTOM_PASTE).flashes.len(), 2);
    for (replacement, reason) in [("Paste,Top", "wrong file side"), ("Legend,Top", "wrong file function")] {
        let mutant = paste.replace(paste_function, replacement);
        assert_ne!(mutant, paste, "mutation must affect fixture");
        assert_eq!(try_read_gerber(&mutant, paste_function, paste_polarity).unwrap_err(), reason);
    }
    assert_eq!(read_mm("0.000001"), Ok(1));
    assert_eq!(read_mm("100.000000"), Ok(100_000_000));
    assert_eq!(read_mm("9223372036854.775807"), Ok(i64::MAX));
    assert_eq!(read_mm("9223372036854.775808"), Err("invalid aperture dimension"));
    for coordinate in ["0", "1", "-1", "9999999999", "-9999999999"] {
        assert_eq!(read_coordinate(coordinate), Ok(coordinate.parse().unwrap()));
    }
    for invalid in ["10000000000", "-10000000000", "9223372036854775808", "+1", "01", "-0", "1.0", ""] {
        assert_eq!(read_coordinate(invalid), Err("invalid coordinate"));
    }
    for invalid in ["-0.000001", "-0.000000", "+0.000001", "0.000000", "0.0000010", "0.00000x", "9223372036854775808.000000"] {
        assert_eq!(read_mm(invalid), Err("invalid aperture dimension"));
    }
    let s = aperture_fixture(PadShape::Rectangle, 800_001, 400_003, 0, 0, false);
    let outputs = view(&s).fabrication_outputs().unwrap();
    let text = file(&outputs, suffix);
    assert_eq!(read_gerber(&outputs, TOP_COPPER).regions.len(), 2);
    let start = text.lines().find(|line| line.ends_with("D02*")).unwrap().strip_suffix("D02*").unwrap();
    // Remove the first region's close and all records before the next region opens.
    let (_, after_close) = text.split_once("G37*\n").unwrap();
    let between_regions = format!("G37*\n{}", after_close.split_once("G36*\n").unwrap().0);
    for (mutant, reason) in [
        (text.replacen(&format!("{start}D01*"), "X0Y0D01*", 1), "region contour not closed"),
        (format!("{}M02*\n", text.split_once("G37*\n").unwrap().0), "unclosed region"),
        (text.replace("D01*", "D02*"), "invalid region operation"),
        (text.replacen("D02*", "D01*", 1), "invalid region operation"),
        (text.replacen("D01*", "D03*", 1), "invalid region operation"),
        (text.replacen(&between_regions, "", 1), "nested region"),
        (text.replace("G36*", "G36*\nG36*"), "nested region"),
        (text.replacen(set, "", 1), "missing region function"),
        (text.replacen(clear, "", 1), "region function not cleared"),
        (text.replacen("G36*\n", &format!("G36*\n{set}"), 1), "attribute in region"),
    ] {
        assert_ne!(mutant, text, "mutation must affect fixture");
        assert_eq!(try_read_gerber(&mutant, function, polarity).unwrap_err(), reason);
    }
}

/// Reject wrong macro exposure, nonzero rotation, or a flash using an undefined template.
#[test]
fn gerber_subset_reader_rejects_invalid_rounded_macro_parameters() {
    let s = aperture_fixture(PadShape::RoundedRectangle, 800_000, 400_000, 0, 0, false);
    let outputs = view(&s).fabrication_outputs().unwrap();
    let (suffix, function, polarity) = TOP_COPPER;
    let text = file(&outputs, suffix);
    assert_eq!(read_gerber(&outputs, TOP_COPPER).rounded_flashes.len(), 2);
    for (mutant, reason) in [
        (text.replacen("1,1,0.200000,", "1,0,0.200000,", 1), "unsupported macro primitive"),
        (text.replacen(",0*\n", ",90*\n", 1), "unsupported macro primitive"),
        (text.replace("%ADD10RoundRect10*%", "%ADD10RoundRect99*%"), "undefined macro"),
    ] {
        assert_ne!(mutant, text);
        assert_eq!(try_read_gerber(&mutant, function, polarity).unwrap_err(), reason);
    }
}

/// Snapped boxes of each shape are equal within one placed definition, but each pad's
/// local rotation independently decides whether it can flash R or O.
#[test]
fn aperture_eligibility_is_per_pad_within_one_footprint() {
    let s = aperture_fixture_with_pads(
        &[(PadShape::Rectangle, 2, 2, 0), (PadShape::Rectangle, 2, 2, 1), (PadShape::Oval, 2, 4, 0), (PadShape::Oval, 2, 4, 1)],
        0,
        false,
    );
    let pads = view(&s).footprints().next().unwrap().pads;
    assert_eq!(
        pads.iter().map(|pad| axis_aligned_size(&pad.copper.unwrap())).collect::<Vec<_>>(),
        [Some((2, 2)), Some((2, 2)), Some((2, 4)), Some((2, 4))]
    );
    let [rect, rotated_rect, oval, rotated_oval] = [30_000_001, 32_000_001, 34_000_001, 36_000_001].map(|x_nm| Point { x_nm, y_nm: 25_000_003 });
    let outputs = view(&s).fabrication_outputs().unwrap();
    let read = read_gerber(&outputs, TOP_COPPER);
    assert_eq!(
        read.flashes,
        [
            (rect, ReadAperture { kind: 'R', width: 2, height: 2, function: Some("SMDPad,CuDef") }),
            (oval, ReadAperture { kind: 'O', width: 2, height: 4, function: Some("SMDPad,CuDef") })
        ]
    );
    assert_eq!(read.regions.len(), 1);
    assert_eq!(
        read.regions[0],
        [(-1, 1), (1, 1), (1, -1), (-1, -1), (-1, 1)].map(|(dx, dy)| Point { x_nm: rotated_rect.x_nm + dx, y_nm: rotated_rect.y_nm + dy })
    );
    assert_eq!(
        read.strokes,
        [(
            Point { y_nm: rotated_oval.y_nm + 1, ..rotated_oval },
            Point { y_nm: rotated_oval.y_nm - 1, ..rotated_oval },
            ReadAperture { kind: 'C', width: 2, height: 2, function: None },
        )]
    );
}

/// A legal 1 nm radius clamps to about 0.707 nm after the corners of a rotated 2×2 nm pad
/// snap to a diamond. Its point core flashes as the nearest whole-nanometre disk.
#[test]
fn tiny_rounded_pad_flashes_its_clamped_point_core() {
    let s = aperture_fixture(PadShape::RoundedRectangle, 2, 2, 45, 0, false);
    let pads = view(&s).footprints().next().unwrap().pads;
    assert_eq!(pads.len(), 2);
    assert!(pads.iter().all(|pad| pad.corner_radius_nm == 1));
    let contour = Contour::pad(pads[0].center, pads[0].copper.unwrap(), &pads[0].shape, pads[0].corner_radius_nm, pads[0].size_nm);
    assert!((contour.radius - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-9);
    let outputs = view(&s).fabrication_outputs().unwrap();
    let read = read_gerber(&outputs, TOP_COPPER);
    assert!(read.apertures.is_empty() && read.flashes.is_empty() && read.strokes.is_empty() && read.regions.is_empty());
    assert_eq!(read.rounded.len(), 1);
    let at: Vec<_> = read.rounded_flashes.iter().map(|&(at, _)| at).collect();
    assert_eq!(at, [30_000_001, 32_000_001].map(|x_nm| Point { x_nm, y_nm: 25_000_003 }));
    let aperture = &read.rounded[&read.rounded_flashes[0].1];
    assert_eq!(aperture.circles, [(1, Point { x_nm: 0, y_nm: 0 })]);
    assert!(aperture.strips.is_empty() && aperture.outline.is_empty());
}

/// A maximum radius on a rotated 0.6 × 0.4 mm pad clamps below 200,000 nm when its corners
/// snap. It still flashes circular corners, within 1 nm of the authored and model radii.
/// Includes one- and two-stage projections; the latter can cross the authored tolerance
/// before diameter rounding but meet it after rounding.
#[test]
fn rotated_maximum_radius_pads_keep_circular_corners() {
    for (local, placed, bottom, offset, first_diameter) in [
        (45, 0, false, (0, 0), 399_999),
        (0, 45, false, (0, 0), 399_999),
        (45, 0, true, (0, 0), 399_999),
        (13, 0, false, (0, 0), 400_000),
        (30, 0, false, (0, 0), 400_000),
        (18, 32, false, (3, 11), 399_998),
    ] {
        let pads = std::array::from_fn::<_, 2, _>(|_| (PadShape::RoundedRectangle, 600_000, 400_000, local, 200_000));
        let offset = Point { x_nm: offset.0, y_nm: offset.1 };
        let s = aperture_fixture_with_radii(&pads, placed, bottom, offset, Point { x_nm: 30_000_001, y_nm: -25_000_003 }, None);
        let fabrication = view(&s).fabrication().unwrap();
        let pads = view(&s).footprints().next().unwrap().pads;
        let contours: Vec<_> =
            pads.iter().map(|pad| Contour::pad(pad.center, pad.copper.unwrap(), &pad.shape, pad.corner_radius_nm, pad.size_nm)).collect();
        // The second pad's different local center can cause different placement rounding.
        assert!(contours[0].radius < 200_000., "the first pad must clamp the radius");
        if (local, placed) == (18, 32) {
            assert!(contours[0].radius < 199_999., "the model radius must miss the authored tolerance before diameter rounding");
        }
        let expected_angle = if bottom { f64::from(placed) - f64::from(local) } else { f64::from(placed) + f64::from(local) };
        let (sin, cos) = expected_angle.to_radians().sin_cos();
        for output in surface_files(bottom) {
            let read = read_gerber(&fabrication.files, output);
            assert!(read.regions.is_empty() && read.strokes.is_empty() && read.flashes.is_empty(), "{} at {local}/{placed}", output.0);
            assert_eq!(read.rounded_flashes.len(), pads.len());
            assert_eq!(read.rounded[&read.rounded_flashes[0].1].circles[0].0, first_diameter);
            for ((&(at, code), pad), contour) in read.rounded_flashes.iter().zip(&pads).zip(&contours) {
                assert_eq!(at, Point { x_nm: pad.center.x_nm, y_nm: -pad.center.y_nm });
                let aperture = &read.rounded[&code];
                assert!(aperture.outline.is_empty(), "the short sides meet, leaving a line core");
                assert_eq!(aperture.circles.len(), 2);
                let diameter = aperture.circles[0].0;
                assert!(diameter.abs_diff(2 * pad.corner_radius_nm) <= 2, "authored radius within 1 nm");
                assert!((diameter as f64 / 2. - contour.radius).abs() <= 0.25, "diameter rounded to the nearest 1 nm");
                let [(_, start), (_, end)] = [aperture.circles[0], aperture.circles[1]];
                assert!(aperture.circles.iter().all(|&(d, _)| d == diameter));
                assert_eq!(aperture.strips, [(diameter, start, end)]);
                // The core runs along the long axis, 100,000 nm each side of the center.
                let (x, y) = (100_000. * cos, 100_000. * sin);
                // One endpoint must reach each end, in either order, so a collapsed core fails.
                let near = |p: Point, s: f64| (p.x_nm as f64 - s * x).abs() <= 2. && (p.y_nm as f64 - s * y).abs() <= 2.;
                assert!((near(start, -1.) && near(end, 1.)) || (near(start, 1.) && near(end, -1.)), "{start:?}..{end:?} at {local}/{placed}");
            }
        }
    }
}

/// A core narrower than the corner diameter is covered by its edge strips alone, so the
/// macro writes no sliver outline that coordinate perturbation could make self-intersect.
/// Ucamco Gerber 2026.05 §§4.5.1.6 and 4.10.3.
#[test]
fn rounded_pad_macros_omit_the_outline_of_a_core_narrower_than_the_diameter() {
    for local in [0, 90] {
        let pads = std::array::from_fn::<_, 2, _>(|_| (PadShape::RoundedRectangle, 600_000, 400_000, local, 199_999));
        let s = aperture_fixture_with_radii(&pads, 0, false, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 30_000_001, y_nm: -25_000_003 }, None);
        let read = read_gerber(&view(&s).fabrication_outputs().unwrap(), TOP_COPPER);
        assert!(read.regions.is_empty() && read.strokes.is_empty() && read.flashes.is_empty());
        assert_eq!(read.rounded_flashes.len(), 2);
        let aperture = &read.rounded[&read.rounded_flashes[0].1];
        assert!(aperture.outline.is_empty(), "a 2 nm core needs no outline at {local}");
        assert_eq!((aperture.circles.len(), aperture.strips.len()), (4, 4));
        assert!(aperture.circles.iter().all(|&(d, _)| d == 399_998));
        assert!(aperture.strips.iter().all(|&(d, _, _)| d == 399_998));
    }
}

/// When opposite strips overlap by at most the Gerber §4.14.2 coordinate and size tolerance
/// bound (1 µm edge shift plus 0.5 µm diameter shrinkage = 1.5 µm on axis-aligned edges),
/// perturbations could open a gap through the middle, so the macro keeps its outline.
/// Once the overlap exceeds 1.5 µm, strips alone stay closed and the outline is omitted.
#[test]
fn rounded_pad_macros_keep_the_outline_when_strip_overlap_is_too_small() {
    for local in [0, 90] {
        for (height, keep_outline) in [(199_996, true), (198_998, true), (198_500, true), (198_498, false)] {
            let pads = std::array::from_fn::<_, 2, _>(|_| (PadShape::RoundedRectangle, 600_000, height, local, 50_000));
            let s = aperture_fixture_with_radii(&pads, 0, false, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 30_000_001, y_nm: -25_000_003 }, None);
            let read = read_gerber(&view(&s).fabrication_outputs().unwrap(), TOP_COPPER);
            assert!(read.regions.is_empty() && read.strokes.is_empty() && read.flashes.is_empty());
            assert_eq!(read.rounded_flashes.len(), 2);
            let aperture = &read.rounded[&read.rounded_flashes[0].1];
            assert_eq!((aperture.circles.len(), aperture.strips.len()), (4, 4));
            assert_eq!(aperture.outline.len(), if keep_outline { 5 } else { 0 }, "height {height} at {local}");
        }
    }
}

/// Axis-aligned narrow cores that cannot use an outline and are not covered by opposite edge
/// strips cannot keep non-coincident corner circles connected to center-line rectangles under
/// Gerber §4.14.2 coordinate and size tolerances, so export refuses them without partial files.
#[test]
fn fabrication_refuses_axis_aligned_narrow_cores_where_corner_circles_can_separate() {
    for local in [0, 90] {
        for (height, radius) in [(1_500, 300), (1_501, 300), (1_000, 200), (1_600, 300), (3_300, 1_200)] {
            let pads = std::array::from_fn::<_, 2, _>(|_| (PadShape::RoundedRectangle, 600_000, height, local, radius));
            let mut s = aperture_fixture_with_radii(&pads, 0, false, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 30_000_001, y_nm: -25_000_003 }, None);
            let before = s.revision();
            let error = view(&s).fabrication_outputs().unwrap_err();
            assert!(error.starts_with("Cannot export rounded pad at ("), "{error} (height={height}, r={radius}, local={local})");
            assert!(
                error.ends_with("its core has no supported exact Gerber fill and its outline can self-intersect."),
                "{error} (height={height}, r={radius}, local={local})"
            );
            assert!(matches!(s.execute(EXPORT_FABRICATION, &json!({})), Err(CommandError::Unavailable(message)) if message == error));
            assert!(matches!(s.export_fabrication_archive(&json!({})), Err(CommandError::Unavailable(message)) if message == error));
            assert_eq!(s.revision(), before);
        }
    }
}

/// Immediately outside the narrow-core refusal band—once opposite strips cover the core
/// (diameter - 0.5 µm > min core span + 1 µm) or opposite outline edges stay > 1 µm apart—
/// the macro emits strips (and outline when needed) whose endpoints coincide with every corner
/// circle center, so every corner circle stays connected under Gerber §4.14.2 perturbations.
#[test]
fn rounded_pad_macro_emits_when_corner_circles_stay_connected_at_narrow_core_boundary() {
    for local in [0, 90] {
        for (height, radius, expect_outline) in [(3_299, 1_200, false), (3_302, 1_201, false), (1_601, 300, true)] {
            let diameter = 2 * radius;
            let pads = std::array::from_fn::<_, 2, _>(|_| (PadShape::RoundedRectangle, 600_000, height, local, radius));
            let s = aperture_fixture_with_radii(&pads, 0, false, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 30_000_001, y_nm: -25_000_003 }, None);
            let outputs = view(&s).fabrication_outputs().unwrap();
            for output in surface_files(false) {
                let read = read_gerber(&outputs, output);
                assert!(read.regions.is_empty() && read.strokes.is_empty() && read.flashes.is_empty());
                assert_eq!(read.rounded_flashes.len(), 2);
                for &(_, code) in &read.rounded_flashes {
                    let aperture = &read.rounded[&code];
                    assert_eq!((aperture.circles.len(), aperture.strips.len()), (4, 4));
                    assert_eq!(aperture.outline.len(), if expect_outline { 5 } else { 0 }, "height {height} at {local}");
                    for &(circle_diameter, corner) in &aperture.circles {
                        assert_eq!(circle_diameter, diameter);
                        let anchored_strips = aperture
                            .strips
                            .iter()
                            .filter(|&&(strip_diameter, start, end)| strip_diameter == diameter && (start == corner || end == corner))
                            .count();
                        assert_eq!(anchored_strips, 2, "corner {corner:?} must coincide with two strip endpoints");
                        if expect_outline {
                            assert!(aperture.outline.contains(&corner), "corner {corner:?} must coincide with an outline vertex");
                        }
                    }
                }
            }
        }
    }
}

/// A rotated narrow core whose opposite edges can meet under Gerber perturbation must not
/// produce a partial file set or an archive if no safe exact fill is available.
#[test]
fn fabrication_refuses_a_narrow_core_without_an_exact_gerber_fill() {
    let pads = std::array::from_fn::<_, 2, _>(|_| (PadShape::RoundedRectangle, 600_000, 1_500, 37, 300));
    let mut s = aperture_fixture_with_radii(&pads, 0, false, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 30_000_001, y_nm: -25_000_003 }, None);
    let before = s.revision();
    let error = view(&s).fabrication_outputs().unwrap_err();
    assert!(error.starts_with("Cannot export rounded pad at ("), "{error}");
    assert!(error.ends_with("its core has no supported exact Gerber fill and its outline can self-intersect."), "{error}");
    assert!(matches!(s.execute(EXPORT_FABRICATION, &json!({})), Err(CommandError::Unavailable(message)) if message == error));
    assert!(matches!(s.export_fabrication_archive(&json!({})), Err(CommandError::Unavailable(message)) if message == error));
    assert_eq!(s.revision(), before);
}

/// A rounded macro flash is drawn inside its pad's copper object scope: it carries the net,
/// component and outer-layer pin like any other pad flash, and the scope is closed afterwards.
#[test]
fn rounded_pad_flashes_keep_copper_object_attributes() {
    for bottom in [false, true] {
        let s = aperture_fixture(PadShape::RoundedRectangle, 800_000, 400_000, 0, 0, bottom);
        let outputs = view(&s).fabrication_outputs().unwrap();
        let layer = if bottom { ("-Bottom.gbr", "Copper,L2,Bot", "Positive") } else { TOP_COPPER };
        let read = read_gerber(&outputs, layer);
        assert_eq!(read.rounded_flashes.len(), 2);
        assert!(read.regions.is_empty());
        let pads: Vec<_> = read.objects.iter().filter(|(function, _)| *function == Some("SMDPad,CuDef")).map(|(_, object)| object).collect();
        assert_eq!(pads.len(), 2);
        let mut pins = Vec::new();
        for object in pads {
            let component = object.component.clone().unwrap();
            let (reference, pin) = object.pin.clone().unwrap();
            assert_eq!(reference, component);
            assert!(object.net.is_some());
            pins.push(pin);
        }
        pins.sort();
        assert_eq!(pins, ["1", "2"]);
    }
}

/// Two rotations can snap a tiny inner box onto three edges without clamping its radius.
/// Keep that pad's original closed region rather than writing a malformed quad primitive.
/// The second land is a plain rectangle: the same rounded land 2 mm along the rotated pitch
/// snaps to a strictly convex 2 nm-diameter sliver, which export refuses by design.
#[test]
fn tiny_rounded_pad_with_non_strict_core_retains_region() {
    let s = aperture_fixture_at(
        &[(PadShape::RoundedRectangle, 3, 3, 165), (PadShape::Rectangle, 3, 3, 165)],
        45,
        false,
        Point { x_nm: -1, y_nm: 1 },
        Point { x_nm: 30_000_001, y_nm: -25_000_003 },
        None,
        None,
    );
    let pads = view(&s).footprints().next().unwrap().pads;
    let first = &pads[0];
    let contour = Contour::pad(first.center, first.copper.unwrap(), &first.shape, first.corner_radius_nm, first.size_nm);
    assert_eq!(contour.radius, 1.);
    let at = Point { x_nm: first.center.x_nm, y_nm: -first.center.y_nm };
    let read = read_gerber(&view(&s).fabrication_outputs().unwrap(), TOP_COPPER);
    assert!(!read.rounded_flashes.iter().any(|(center, _)| *center == at));
    assert_eq!(read.regions.len(), 2, "the rectangular second land keeps its region too");
    assert_eq!(read.regions[0].len(), 29, "the positive fallback radius still produces four chorded corners");
    assert_eq!(read.regions[0].first(), read.regions[0].last());
}

/// Tiny non-cardinal and twice-rounded collapsed lands stay on the existing fallback, even
/// when their snapped corners look cardinal. Net-cardinal mixed stages are conservative fallbacks.
#[test]
fn tiny_and_composed_rotations_do_not_flash_rectangular_or_obround_apertures() {
    for (shape, width, height, local, rotation, bottom, offset) in [
        (PadShape::Oval, 1, 2, 31, 40, true, Point { x_nm: 0, y_nm: 2 }),
        (PadShape::Rectangle, 1, 2, 31, 42, true, Point { x_nm: 0, y_nm: 2 }),
        (PadShape::Rectangle, 2, 2, 0, 1, false, Point { x_nm: 0, y_nm: 0 }),
        (PadShape::Rectangle, 2, 2, 1, 0, false, Point { x_nm: 0, y_nm: 0 }),
        (PadShape::Oval, 2, 4, 0, 1, false, Point { x_nm: 0, y_nm: 0 }),
        (PadShape::Oval, 2, 4, 1, 0, false, Point { x_nm: 0, y_nm: 0 }),
        (PadShape::Oval, 2, 1, 1, 0, false, Point { x_nm: 0, y_nm: 0 }),
        (PadShape::Oval, 1, 2, 0, 1, false, Point { x_nm: 0, y_nm: 0 }),
        (PadShape::Oval, 400_000, 400_000, 45, 0, false, Point { x_nm: 0, y_nm: 0 }),
        (PadShape::Rectangle, 800_000, 400_000, 45, 45, false, Point { x_nm: 0, y_nm: 0 }),
        (PadShape::Oval, 800_000, 400_000, 45, 45, true, Point { x_nm: 0, y_nm: 0 }),
    ] {
        let s = aperture_fixture_at(
            &std::array::from_fn::<_, 2, _>(|_| (shape.clone(), width, height, local)),
            rotation,
            bottom,
            offset,
            Point { x_nm: 30_000_001, y_nm: -25_000_003 },
            None,
            None,
        );
        let pads: Vec<_> = view(&s).footprints().flat_map(|f| f.pads).collect();
        if width == 2 && (height == 2 || height == 4) {
            assert_eq!(axis_aligned_size(&pads[0].copper.unwrap()), Some((width, height)), "snapped geometry alone would permit a flash");
        }
        if local == 31 {
            let corners = pads[0].copper.unwrap();
            assert!(corners.iter().all(|p| p.x_nm == corners[0].x_nm), "counterexample collapses onto one axis");
            assert_eq!(axis_aligned_size(&corners), None);
        }
        let outputs = view(&s).fabrication_outputs().unwrap();
        review::Package::read(Archive::new(&outputs).unwrap().bytes()).expect("Manufacturing opens the exported rotated and collapsed lands");
        for output in surface_files(bottom) {
            let read = read_gerber(&outputs, output);
            assert!(read.apertures.values().all(|a| a.kind == 'C' && a.width > 0 && a.height > 0));
            if shape == PadShape::Rectangle {
                assert!(read.flashes.is_empty() && read.strokes.is_empty());
                assert_eq!(read.regions.len(), pads.len());
                for (region, pad) in read.regions.iter().zip(&pads) {
                    let c = pad.copper.unwrap();
                    assert_eq!(*region, c.iter().chain(std::iter::once(&c[0])).map(|p| Point { x_nm: p.x_nm, y_nm: -p.y_nm }).collect::<Vec<_>>());
                }
                if local == 31 {
                    let path = &read.regions[0];
                    assert!(path.iter().all(|p| p.x_nm == path[0].x_nm));
                    // The closing edge retraces the preceding collinear steps; structural
                    // closure does not imply a filled land.
                    let low = path.iter().map(|p| p.y_nm).min().unwrap();
                    let high = path.iter().map(|p| p.y_nm).max().unwrap();
                    assert_eq!(high - low, 3);
                    assert_eq!(path.first(), path.last());
                }
            } else {
                assert!(read.regions.is_empty());
                assert_eq!(read.flashes.len() + read.strokes.len(), pads.len());
                if local == 31 {
                    let first = Point { x_nm: pads[0].center.x_nm, y_nm: -pads[0].center.y_nm };
                    assert!(read.flashes.iter().any(|(at, a)| *at == first && a.kind == 'C' && a.width == 1));
                }
                if width == height {
                    assert!(read.strokes.is_empty());
                    for ((at, a), pad) in read.flashes.iter().zip(&pads) {
                        assert_eq!(*at, Point { x_nm: pad.center.x_nm, y_nm: -pad.center.y_nm });
                        assert_eq!(a.kind, 'C');
                        assert!((a.width - width).abs() <= 1, "rounded square fallback diameter");
                    }
                }
            }
        }
    }
}

/// Standard O flashes match the engine land capsule only when both dimension parities agree.
/// Mixed parity retains rounded-endpoint strokes; those approximations need not equal the land.
#[test]
fn obround_capsules_match_land_geometry_across_parity_sides_and_output_origins() {
    let mut observed_fallback_difference = false;
    for (width, height) in [(2, 1), (1, 2), (3, 2), (2, 3), (4, 2), (3, 1), (2, 2), (1, 1)] {
        for (center, origin) in [(0, 0), (3, -5), (-3, 5)] {
            for rotation in [0, 90] {
                for bottom in [false, true] {
                    let mut s = aperture_fixture_at(
                        &std::array::from_fn::<_, 2, _>(|_| (PadShape::Oval, width, height, 0)),
                        rotation,
                        bottom,
                        Point { x_nm: 0, y_nm: 0 },
                        Point { x_nm: center, y_nm: -center },
                        None,
                        None,
                    );
                    s.apply(crate::SET_PLACEMENT_ORIGIN, &json!({"board":s.project().unwrap().board_target().unwrap().board,"origin":{"kind":"point","x_nm":origin,"y_nm":-origin},"expected_revision":s.revision()})).unwrap();
                    let fabrication = view(&s).fabrication().unwrap();
                    let frame = fabrication.origin.frame();
                    let lands = crate::board::track::lands(view(&s));
                    let pads: Vec<_> = view(&s).footprints().flat_map(|f| f.pads).collect();
                    for (output, function) in surface_files(bottom).into_iter().zip(["SMDPad,CuDef", "Material", "Material"]) {
                        let read = read_gerber(&fabrication.files, output);
                        assert!(read.regions.is_empty());
                        if width % 2 == height % 2 {
                            assert!(read.strokes.is_empty());
                            assert_eq!(read.flashes.len(), lands.len());
                            for ((at, a), land) in read.flashes.iter().zip(&lands) {
                                assert_eq!(a.kind, 'O');
                                let contour = land.contour();
                                assert_eq!(2. * contour.radius, a.width.min(a.height) as f64);
                                let expected: BTreeSet<_> = contour
                                    .core
                                    .map(|p| {
                                        let p = frame.to_output(p);
                                        (2 * p.x_nm, 2 * p.y_nm)
                                    })
                                    .into_iter()
                                    .collect();
                                let span = (a.width - a.height).abs();
                                let actual: BTreeSet<_> = [-1, 1]
                                    .map(|sign| {
                                        (
                                            2 * at.x_nm + if a.width >= a.height { sign * span } else { 0 },
                                            2 * at.y_nm + if a.height > a.width { sign * span } else { 0 },
                                        )
                                    })
                                    .into_iter()
                                    .collect();
                                assert_eq!(actual, expected, "analytic O core and land core");
                            }
                        } else {
                            let function = (function == "Material").then_some(function);
                            assert!(read.flashes.is_empty());
                            assert_eq!(read.strokes.len(), lands.len());
                            for ((a, b, aperture), land) in read.strokes.iter().zip(&lands) {
                                assert_eq!(*aperture, ReadAperture { kind: 'C', width: width.min(height), height: width.min(height), function });
                                let contour = land.contour();
                                let expected: BTreeSet<_> = contour
                                    .core
                                    .map(|p| {
                                        let p = frame.to_output(p);
                                        (p.x_nm, p.y_nm)
                                    })
                                    .into_iter()
                                    .collect();
                                let actual = BTreeSet::from([(a.x_nm, a.y_nm), (b.x_nm, b.y_nm)]);
                                let center = frame.to_output(pads.iter().find(|pad| pad.number == land.key.1).unwrap().center);
                                let half = ((width - height).abs() + 1) / 2;
                                let along_x = (rotation == 0) == (width > height);
                                let legacy: BTreeSet<_> = [-1, 1]
                                    .map(|sign| {
                                        (center.x_nm + if along_x { sign * half } else { 0 }, center.y_nm + if along_x { 0 } else { sign * half })
                                    })
                                    .into_iter()
                                    .collect();
                                assert_eq!(actual, legacy, "existing rounded-endpoint fallback position and axis");
                                observed_fallback_difference |= actual != expected;
                                assert_eq!((a.x_nm - b.x_nm).abs() + (a.y_nm - b.y_nm).abs(), (width - height).abs() + 1);
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(observed_fallback_difference, "legacy endpoint rounding is not general exact land equivalence");
}

/// Ucamco Gerber 2026.05 §§5.6.10 and 6.4: a swept circular tool is not the pad. A
/// mixed-parity obround retains its endpoints, but does not share the same-size pad flash's tag.
#[test]
fn legacy_copper_obround_stroke_does_not_inherit_pad_function() {
    let s = aperture_fixture_with_pads(&[(PadShape::Circle, 400_000, 400_000, 0), (PadShape::Oval, 800_001, 400_000, 0)], 0, false);
    let outputs = view(&s).fabrication_outputs().unwrap();
    let read = read_gerber(&outputs, TOP_COPPER);
    let tagged = ReadAperture { kind: 'C', width: 400_000, height: 400_000, function: Some("SMDPad,CuDef") };
    assert_eq!(read.apertures.len(), 2);
    assert_eq!(read.flashes, [(Point { x_nm: 30_000_001, y_nm: 25_000_003 }, tagged)]);
    assert_eq!(
        read.strokes,
        [(Point { x_nm: 31_800_000, y_nm: 25_000_003 }, Point { x_nm: 32_200_002, y_nm: 25_000_003 }, ReadAperture { function: None, ..tagged },)]
    );
    assert!(read.regions.is_empty());
}

/// All-copper plated pads reach every copper and both outer mask files, but not paste.
#[test]
fn through_hole_pad_flashes_are_excluded_from_paste() {
    for (shape, kind) in [(PadShape::Circle, 'C'), (PadShape::Rectangle, 'R'), (PadShape::Oval, 'O')] {
        let width = if shape == PadShape::Circle { 400_000 } else { 800_000 };
        let s = aperture_fixture_at(
            &std::array::from_fn::<_, 2, _>(|_| (shape.clone(), width, 400_000, 0)),
            90,
            true,
            Point { x_nm: 0, y_nm: 0 },
            Point { x_nm: 3_000_000, y_nm: -3_000_000 },
            Some(0),
            None,
        );
        let outputs = view(&s).fabrication_outputs().unwrap();
        // The back-side quarter turn swaps the aperture axes and mirrors the local X offsets.
        for output in [
            TOP_COPPER,
            ("-Inner_1.gbr", "Copper,L2,Inr", "Positive"),
            ("-Inner_2.gbr", "Copper,L3,Inr", "Positive"),
            ("-Bottom.gbr", "Copper,L4,Bot", "Positive"),
            TOP[1],
            BOTTOM[1],
        ] {
            let function = if output.1.starts_with("Copper,") { "ComponentPad" } else { "Material" };
            let aperture = ReadAperture { kind, width: 400_000, height: width, function: Some(function) };
            let expected = [3_000_000, 1_000_000].map(|y_nm| (Point { x_nm: 3_000_000, y_nm }, aperture));
            let read = read_gerber(&outputs, output);
            assert_eq!(read.flashes, expected, "{}", output.0);
            assert!(read.regions.is_empty() && read.strokes.is_empty());
            let reference = view(&s).footprints().next().unwrap().reference.into_owned();
            for (index, (_, object)) in read.objects.iter().enumerate() {
                if output.1.starts_with("Copper,") {
                    assert_eq!(object.net.as_deref(), Some(""));
                    assert_eq!(object.component.as_deref(), Some(reference.as_str()));
                    let pin = (!output.1.ends_with(",Inr")).then(|| (reference.to_owned(), (index + 1).to_string()));
                    assert_eq!(object.pin, pin);
                } else {
                    assert_eq!(*object, ReadObject::default());
                }
            }
        }
        for output in [TOP[2], BOTTOM[2]] {
            let read = read_gerber(&outputs, output);
            assert!(read.flashes.is_empty() && read.regions.is_empty() && read.strokes.is_empty());
        }
    }
}

/// Distinct accepted pad-only identities can share the same display name without merging.
#[test]
fn gerber_distinguishes_unwired_multi_pad_terminal_groups() {
    check_unwired_multi_pad_terminal_groups(true);
}

/// Fabrication also accepts a board that has not initialized reviewed board updates.
#[test]
fn gerber_distinguishes_unwired_multi_pad_groups_without_baseline() {
    check_unwired_multi_pad_terminal_groups(false);
}

/// Check separate pad groups in read-back both before routing and after connecting
/// one group through the back layer. The baseline toggle changes where intent is sourced.
fn check_unwired_multi_pad_terminal_groups(accept_baseline: bool) {
    let mut s = aperture_fixture_at(
        &std::array::from_fn::<_, 4, _>(|_| (PadShape::Circle, 400_000, 400_000, 0)),
        0,
        false,
        Point { x_nm: 0, y_nm: 0 },
        Point { x_nm: 3_000_000, y_nm: 3_000_000 },
        None,
        Some(json!({"1":["1","2"],"2":["3","4"]})),
    );
    if accept_baseline {
        s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    }
    assert_eq!(view(&s).project().board.baseline.is_some(), accept_baseline);
    let pads = view(&s).footprints().next().unwrap().pads;
    assert_eq!(pads.len(), 4);
    let display_name = accept_baseline.then_some("Unconnected");
    assert!(pads.iter().all(|pad| pad.net.as_deref() == display_name));
    let pad_names = |read: &ReadGerber| {
        read.objects.iter().filter_map(|(_, object)| Some((object.pin.as_ref()?.1.clone(), object.net.clone().unwrap()))).collect::<BTreeMap<_, _>>()
    };
    let outputs = view(&s).fabrication_outputs().unwrap();
    let names = pad_names(&read_gerber(&outputs, TOP_COPPER));
    assert_eq!(names.len(), 4);
    assert_eq!(names["1"], names["2"]);
    assert_eq!(names["3"], names["4"]);
    assert_ne!(names["1"], names["3"]);
    assert!(names.values().all(|name| !name.is_empty()));

    let center = |number| pads.iter().find(|pad| pad.number == number).unwrap().center;
    let (a, b) = (center("1"), center("2"));
    let y_nm = a.y_nm + 2_000_000;
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    route_with_vias(&mut s, front, &[a, Point { y_nm, ..a }, Point { y_nm, ..b }, b], &[(1, back), (2, front)]).unwrap();
    let outputs = view(&s).fabrication_outputs().unwrap();
    let top = read_gerber(&outputs, TOP_COPPER);
    assert_eq!(pad_names(&top), names);
    let bottom = read_gerber(&outputs, ("-Bottom.gbr", "Copper,L2,Bot", "Positive"));
    for (layer, tracks) in [(top, 2), (bottom, 1)] {
        for (function, count) in [("Conductor", tracks), ("ViaPad", 2)] {
            let routed: Vec<_> = layer.objects.iter().filter(|(kind, _)| *kind == Some(function)).collect();
            assert_eq!(routed.len(), count);
            assert!(routed.iter().all(|(_, object)| object.net.as_deref() == Some(names["1"].as_str())));
        }
    }
}

/// Two copper layers with a component on each side, one named route through a via and one
/// unnamed back track, built through shared commands.
fn two_layer_netlist_fixture() -> Session {
    let mut s = routed_fixture();
    outline(&mut s);
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let last = view(&s).footprints().last().unwrap();
    s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":last.id,"x_nm":last.position.x_nm,"y_nm":last.position.y_nm,
        "rotation":last.rotation,"side":"back","expected_revision":s.revision()}),
    )
    .unwrap();
    let accepted_pad = |footprint: super::super::view::FootprintView<'_>| {
        footprint.pads.into_iter().find(|pad| pad.number == "2" && pad.net.as_deref() == Some("ACCEPTED")).unwrap().center
    };
    let a = accepted_pad(view(&s).footprints().next().unwrap());
    let b = accepted_pad(view(&s).footprints().last().unwrap());
    let y = a.y_nm + 2_000_000;
    route_with_vias(&mut s, front, &[a, Point { y_nm: y, ..a }, Point { y_nm: y, ..b }, b], &[(1, back)]).unwrap();
    let x = 1_000_000;
    route(&mut s, back, &[Point { x_nm: x, y_nm: 20_000_000 }, Point { x_nm: 2 * x, y_nm: 20_000_000 }]).unwrap();
    s
}

/// Rebuild the CAD netlist from .N/.P/.C attached to copper objects, following
/// Ucamco Gerber 2026.05 §§5.4–5.5, 5.6.13–15 and 6.8. Compare with accepted logical
/// membership projected via the fixture's deliberately swapped physical pad mapping.
#[test]
fn gerber_object_attributes_round_trip_two_layer_board_netlist() {
    let s = two_layer_netlist_fixture();
    let revision = s.revision();
    let board = view(&s).target.board;
    let outputs = s.export_fabrication(&json!({"board":board})).unwrap();
    assert_eq!(outputs, s.export_fabrication(&json!({"board":board})).unwrap());
    assert_eq!(s.revision(), revision);
    let references: BTreeMap<_, _> = view(&s).footprints().map(|f| (f.component, f.reference.into_owned())).collect();
    let inspection = s.inspect();
    let netlist = &inspection["project"]["board"]["netlist"];
    assert_eq!(netlist["basis"], "accepted");
    let mut expected = BTreeMap::<String, BTreeSet<(String, String)>>::new();
    for net in netlist["nets"].as_array().unwrap() {
        let mut members = BTreeSet::new();
        for terminal in net["terminals"].as_array().unwrap() {
            let reference = &references[&format!("component-{}", terminal["component"].as_u64().unwrap())];
            let pad = match terminal["terminal"].as_str().unwrap() {
                "1" => "2",
                "2" => "1",
                _ => panic!("unexpected terminal in fixture"),
            };
            members.insert((reference.clone(), pad.to_owned()));
        }
        assert!(expected.insert(net["name"].as_str().unwrap().to_owned(), members).is_none());
    }
    assert_eq!(expected.len(), 2);
    assert_eq!(expected.values().map(BTreeSet::len).sum::<usize>(), 5);

    let mut reconstructed = BTreeMap::<String, BTreeSet<(String, String)>>::new();
    let mut pins_without_net = 0;
    for (layer, expected_tracks) in [(TOP_COPPER, [1, 0]), (BOTTOM[0], [2, 1])] {
        let read = read_gerber(&outputs, layer);
        let mut tracks = [0, 0];
        let mut vias = 0;
        for (function, object) in read.objects {
            let net = object.net.as_deref().unwrap();
            match function {
                Some("SMDPad,CuDef") => {
                    let (reference, pad) = object.pin.unwrap();
                    assert_eq!(object.component.as_deref(), Some(reference.as_str()));
                    assert!(!pad.is_empty());
                    if net.is_empty() {
                        pins_without_net += 1;
                    } else {
                        assert!(reconstructed.entry(net.to_owned()).or_default().insert((reference, pad)));
                    }
                }
                Some("Conductor") => {
                    assert!(object.component.is_none() && object.pin.is_none());
                    let index = match net {
                        "ACCEPTED" => 0,
                        "" => 1,
                        _ => panic!("unexpected route intent: {net}"),
                    };
                    tracks[index] += 1;
                }
                Some("ViaPad") => {
                    assert_eq!(net, "ACCEPTED");
                    assert!(object.component.is_none() && object.pin.is_none());
                    vias += 1;
                }
                _ => panic!("unexpected copper function: {function:?}"),
            }
        }
        assert_eq!(tracks, expected_tracks);
        assert_eq!(vias, 1);
    }
    assert_eq!(pins_without_net, 1);
    assert_eq!(reconstructed, expected);
    for layer in [TOP[1], TOP[2], BOTTOM[1], BOTTOM[2], ("-Silkscreen_Top.gbr", "Legend,Top", "Positive"), ("-Outline.gbr", "Profile,NP", "Positive")]
    {
        assert!(read_gerber(&outputs, layer).objects.iter().all(|(_, attrs)| *attrs == ReadObject::default()));
    }

    // Removing one named delete leaves the previous pad's component live. Putting a
    // TO in a pad contour is also invalid, even if its value would be unchanged (§5.4).
    let (suffix, function, polarity) = TOP_COPPER;
    let text = file(&outputs, suffix);
    let leaked = text.replacen("%TD.C*%\n", "", 1);
    assert_eq!(try_read_gerber(&leaked, function, polarity).unwrap_err(), "invalid or duplicate object attribute");
    // Routed built-in 0402 rounded pads now flash as macros, so use a non-cardinal rectangle
    // fixture that still emits G36 pad regions to exercise the in-region attribute guard.
    let region_fixture = aperture_fixture(PadShape::Rectangle, 800_000, 400_000, 37, 0, false);
    let region_outputs = view(&region_fixture).fabrication_outputs().unwrap();
    let region_text = file(&region_outputs, suffix);
    let in_region = region_text.replacen("G36*\n", "G36*\n%TO.N,ILLEGAL*%\n", 1);
    assert_ne!(in_region, region_text);
    assert_eq!(try_read_gerber(&in_region, function, polarity).unwrap_err(), "object attribute outside copper object");
}

/// Design names written as copper `.N` values, as escaped in the file, excluding no-net.
fn design_net_fields(outputs: &[Output]) -> BTreeSet<&str> {
    outputs
        .iter()
        .flat_map(|output| output.contents.lines())
        .filter_map(|line| line.strip_prefix("%TO.N,")?.strip_suffix("*%"))
        .filter(|name| !name.is_empty())
        .collect()
}

/// Done test for net-name neutralisation of the `.N` attribute (Ucamco Gerber 2026.05
/// §5.6.13): a neutral export writes each distinct design name as N1, N2, ... in
/// ascending order of the design names. Only those `.N` lines differ from the design export:
/// the read-back apertures, flashes, strokes, regions, `.C` and `.P` are identical, and no-net
/// copper keeps its empty `.N`. The shared command accepts only a boolean switch.
#[test]
fn neutral_net_names_change_only_object_net_values() {
    let mut s = two_layer_netlist_fixture();
    let revision = s.revision();
    let board = view(&s).target.board;
    let design = s.export_fabrication(&json!({"board":board})).unwrap();
    let params = json!({"board":board,"neutral_net_names":true});
    let neutral = s.export_fabrication(&params).unwrap();
    assert_eq!(s.export_fabrication(&params).unwrap(), neutral);
    let report = s.execute(EXPORT_FABRICATION, &params).unwrap();
    assert_eq!(report["fabrication"]["files"], json!(neutral));
    let archive = s.export_fabrication_archive(&params).unwrap();
    let manifest = embedded_manifest(&archive);
    assert_eq!(report["fabrication"]["manifest"], manifest);
    assert_eq!(manifest["neutral_net_names"], true);
    assert_eq!(manifest["origin_record"], json!(view(&s).placement_origin().unwrap().record().unwrap()));
    assert_eq!(manifest.as_object().unwrap().len(), 4);
    assert_eq!(zip::ZipArchive::new(std::io::Cursor::new(archive.bytes())).unwrap().len(), design.len() + 1);
    let default = s.export_fabrication_archive(&json!({"board":board})).unwrap();
    assert!(embedded_manifest(&default).get("neutral_net_names").is_none());
    assert_eq!(s.export_fabrication_archive(&json!({"board":board,"neutral_net_names":false})).unwrap(), default);
    let invalid = json!({"board":board,"neutral_net_names":"yes"});
    let before = s.snapshot().unwrap();
    let history = (s.undo.len(), s.redo.len());
    let applied = s.apply(EXPORT_FABRICATION, &invalid).unwrap_err();
    let executed = s.execute(EXPORT_FABRICATION, &invalid).unwrap_err();
    assert!(matches!(&applied, CommandError::InvalidParams(message) if message == "`neutral_net_names` must be a boolean"), "{applied:?}");
    assert_eq!(executed.to_string(), applied.to_string());
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!((s.undo.len(), s.redo.len()), history);
    assert_eq!(s.export_fabrication(&json!({"board":board,"neutral_net_names":false})).unwrap(), design);
    assert_eq!(s.revision(), revision);

    let names = design_net_fields(&design);
    assert!(names.len() >= 2 && names.contains("ACCEPTED"), "{names:?}");
    let neutral_names: BTreeMap<&str, String> = names.iter().zip(1..).map(|(name, number)| (*name, format!("N{number}"))).collect();
    assert_eq!(design_net_fields(&neutral), neutral_names.values().map(String::as_str).collect::<BTreeSet<_>>());

    assert_eq!(neutral.iter().map(|output| &output.name).collect::<Vec<_>>(), design.iter().map(|output| &output.name).collect::<Vec<_>>());
    let mut renamed = 0;
    let mut unnamed = 0;
    for (before, after) in design.iter().zip(&neutral) {
        let (before, after): (Vec<_>, Vec<_>) = (before.contents.lines().collect(), after.contents.lines().collect());
        assert_eq!(before.len(), after.len());
        for (b, a) in before.iter().zip(&after) {
            match b.strip_prefix("%TO.N,").and_then(|value| value.strip_suffix("*%")) {
                Some("") => {
                    assert_eq!(a, b);
                    unnamed += 1;
                }
                Some(name) => {
                    assert_eq!(*a, format!("%TO.N,{}*%", neutral_names[name]));
                    renamed += 1;
                }
                None => assert_eq!(a, b),
            }
        }
    }
    assert!(renamed > 0 && unnamed > 0, "the fixture has named and unnamed copper");

    for layer in [TOP_COPPER, BOTTOM[0]] {
        let (before, after) = (read_gerber(&design, layer), read_gerber(&neutral, layer));
        assert_eq!(after.apertures, before.apertures);
        assert_eq!(after.flashes, before.flashes);
        assert_eq!(after.strokes, before.strokes);
        assert_eq!(after.regions, before.regions);
        assert_eq!(after.region_functions, before.region_functions);
        let expected: Vec<_> = before
            .objects
            .into_iter()
            .map(|(function, object)| {
                let net = object.net.as_deref().map(|name| if name.is_empty() { String::new() } else { neutral_names[name].clone() });
                (function, ReadObject { net, ..object })
            })
            .collect();
        assert_eq!(after.objects, expected);
    }
}

/// The neutral map depends only on the board's design names, not on export order or geometry:
/// repeated exports give identical files and ZIP bytes, and adding unnamed copper keeps every
/// pad, track and via on the same neutral name.
#[test]
fn neutral_net_name_map_is_deterministic_across_exports() {
    let mut s = two_layer_netlist_fixture();
    let params = json!({"neutral_net_names":true});
    let first = s.export_fabrication(&params).unwrap();
    let repeat = s.export_fabrication(&params).unwrap();
    assert_eq!(first, repeat);
    assert_eq!(zip(&first).unwrap(), zip(&repeat).unwrap());

    let named = |outputs: &[Output]| {
        [TOP_COPPER, BOTTOM[0]]
            .into_iter()
            .flat_map(|layer| read_gerber(outputs, layer).objects)
            .filter(|(_, object)| object.net.as_deref().is_some_and(|name| !name.is_empty()))
            .collect::<Vec<_>>()
    };
    let before = named(&first);
    assert!(before.iter().any(|(function, _)| *function == Some("ViaPad")));
    let front = copper_layers(&s)[0];
    route(&mut s, front, &[Point { x_nm: 1_000_000, y_nm: 25_000_000 }, Point { x_nm: 2_000_000, y_nm: 25_000_000 }]).unwrap();
    let edited = s.export_fabrication(&params).unwrap();
    assert_ne!(edited, first);
    assert_eq!(named(&edited), before);
}

/// Neutral numbering sorts raw design net names by Unicode scalar value, not by Gerber-escaped
/// `.N` field text (where `,` escapes to `\u002C` after `A` and `N/C` acquires an `N/C:` prefix).
#[test]
fn neutral_net_names_order_uses_raw_design_names_not_escaped_fields() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    outline(&mut s);
    let specs = [
        (",BUS", r"\u002CBUS", "N1", 2_000_000),
        ("ALPHA", "ALPHA", "N2", 4_000_000),
        ("N/C", "N/C:N/C", "N3", 6_000_000),
        ("N/C:A", "N/C:N/C:A", "N4", 8_000_000),
    ];
    for (idx, (name, _, _, x_nm)) in specs.iter().enumerate() {
        let y = (idx as i64) * 5_000_000;
        s.apply(crate::net_labels::ADD, &json!({"name":name,"style":"global","x_nm":-50_000_000,"y_nm":y,"expected_revision":s.revision()})).unwrap();
        let target = s.project().unwrap().inspect_net_registry().unwrap()["nets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|net| net["name"] == *name)
            .map(|net| json!({"kind":"derived","anchor":net["anchor"]}))
            .unwrap();
        s.apply(crate::ADD_VIA, &json!({"at":{"x_nm":x_nm,"y_nm":5_000_000},"target":target,"expected_revision":s.revision()})).unwrap();
    }

    let design = s.export_fabrication(&json!({})).unwrap();
    let neutral = s.export_fabrication(&json!({"neutral_net_names":true})).unwrap();
    // Escaped fields sort `ALPHA` before `\u002CBUS`, opposite to raw Unicode order `",BUS" < "ALPHA"`.
    let escaped_fields = design_net_fields(&design);
    assert_eq!(escaped_fields.iter().copied().collect::<Vec<_>>(), ["ALPHA", "N/C:N/C", "N/C:N/C:A", r"\u002CBUS"]);
    assert_eq!(design_net_fields(&neutral).iter().copied().collect::<Vec<_>>(), ["N1", "N2", "N3", "N4"]);

    let via_nets = |outputs: &[Output]| -> Vec<String> {
        read_gerber(outputs, TOP_COPPER)
            .objects
            .into_iter()
            .filter(|(function, _)| *function == Some("ViaPad"))
            .map(|(_, object)| object.net.expect("via net"))
            .collect()
    };
    let design_vias = via_nets(&design);
    let neutral_vias = via_nets(&neutral);
    assert_eq!(design_vias.len(), specs.len());
    assert_eq!(neutral_vias.len(), specs.len());
    for (design_name, neutral_name) in design_vias.iter().zip(&neutral_vias) {
        let (_, _, expected_neutral, _) = specs
            .iter()
            .find(|(raw, _, _, _)| {
                let expected_read = if *raw == "N/C" || raw.starts_with("N/C:") { format!("N/C:{raw}") } else { (*raw).to_owned() };
                design_name == &expected_read
            })
            .unwrap_or_else(|| panic!("unexpected design via net {design_name:?}"));
        assert_eq!(neutral_name, expected_neutral, "design net {design_name:?} must map to {expected_neutral}");
    }
}

/// Direct session exporters (`export_fabrication`, `export_fabrication_archive`) and command
/// dispatch (`apply`, `execute`) all enforce the same boolean and recipe-exclusion contract,
/// including against a real saved output recipe, without changing snapshot, revision or history.
#[test]
fn direct_fabrication_exporters_and_saved_recipe_enforce_neutral_net_names_contract() {
    const RECIPE: Uuid = Uuid::from_u128(0x5257);
    let mut s = two_layer_netlist_fixture();
    let board = view(&s).target.board;
    // Drill-only files do not include wall-clock Gerber capture headers.
    let content = json!({"board":board,"name":"Saved","units":"mm","file_stem":"saved","gerber_layers":[],"drill":true});
    s.apply(crate::board::output_recipe::SET_OUTPUT_RECIPE, &json!({"recipe":RECIPE,"expected_revision":s.revision(),"content":content})).unwrap();

    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let history = (s.undo.len(), s.redo.len());
    let assert_unchanged = |s: &Session| {
        assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
        assert_eq!((s.undo.len(), s.redo.len()), history);
    };

    for bad in [json!("true"), json!(null), json!(1)] {
        for params in [json!({"board":board,"neutral_net_names":bad}), json!({"board":board,"recipe":RECIPE,"neutral_net_names":bad})] {
            let applied = s.apply(EXPORT_FABRICATION, &params).unwrap_err();
            let executed = s.execute(EXPORT_FABRICATION, &params).unwrap_err();
            let direct = s.export_fabrication(&params).unwrap_err();
            let archive = s.export_fabrication_archive(&params).unwrap_err();
            assert!(matches!(&applied, CommandError::InvalidParams(message) if message == "`neutral_net_names` must be a boolean"), "{applied:?}");
            assert_eq!(executed.to_string(), applied.to_string());
            assert_eq!(direct.to_string(), applied.to_string());
            assert_eq!(archive.to_string(), applied.to_string());
            assert_unchanged(&s);
        }
    }

    let recipe_neutral = json!({"board":board,"recipe":RECIPE,"neutral_net_names":true});
    let applied = s.apply(EXPORT_FABRICATION, &recipe_neutral).unwrap_err();
    let executed = s.execute(EXPORT_FABRICATION, &recipe_neutral).unwrap_err();
    let direct = s.export_fabrication(&recipe_neutral).unwrap_err();
    let archive = s.export_fabrication_archive(&recipe_neutral).unwrap_err();
    assert!(
        matches!(&applied, CommandError::InvalidParams(message) if message.contains("neutral_net_names is not supported when running a saved output recipe")),
        "{applied:?}"
    );
    assert_eq!(executed.to_string(), applied.to_string());
    assert_eq!(direct.to_string(), applied.to_string());
    assert_eq!(archive.to_string(), applied.to_string());
    assert_unchanged(&s);

    let recipe_omitted = s.export_fabrication(&json!({"board":board,"recipe":RECIPE})).unwrap();
    let recipe_false = s.export_fabrication(&json!({"board":board,"recipe":RECIPE,"neutral_net_names":false})).unwrap();
    assert_eq!(recipe_false, recipe_omitted);
    let archive_false = s.export_fabrication_archive(&json!({"board":board,"recipe":RECIPE,"neutral_net_names":false})).unwrap();
    let mut expected_manifest = Manifest::from_outputs(&recipe_omitted, true);
    expected_manifest.origin_record = Some(view(&s).placement_origin().unwrap().record().unwrap());
    assert_eq!(archive_false.bytes(), Archive::with_manifest(&recipe_omitted, &expected_manifest).unwrap().bytes());
    assert_unchanged(&s);
}

/// Stepping `FabricationExportJob` in small budgets advances progress monotonically, refuses
/// zero-budget early completion, and produces the exact same report as synchronous `execute`.
#[test]
fn fabrication_export_job_steps_incrementally_and_matches_sync_execute() {
    let mut s = two_layer_netlist_fixture();
    let board = view(&s).target.board;
    let params = json!({"board":board,"neutral_net_names":true});
    let expected = s.execute(EXPORT_FABRICATION, &params).unwrap()["fabrication"].clone();

    assert!(matches!(s.prepare_fabrication_export(&json!({"board":board,"neutral_net_names":"true"})), Err(CommandError::InvalidParams(_))));
    assert!(matches!(
        s.prepare_fabrication_export(&json!({"board":board,"recipe":Uuid::from_u128(99),"neutral_net_names":true})),
        Err(CommandError::InvalidParams(_))
    ));

    let mut job = s.prepare_fabrication_export(&params).unwrap();
    assert!(!job.step(0), "zero budget must not complete the job");
    assert!(job.take_result().is_none());
    let mut steps = 0usize;
    let mut last_completed = 0usize;
    while !job.step(1) {
        steps += 1;
        let progress = job.progress();
        assert!(progress.completed >= last_completed, "progress regressed: {progress:?} after {last_completed}");
        assert!(progress.completed <= progress.total, "progress exceeded total: {progress:?}");
        last_completed = progress.completed;
        assert!(steps < 10_000, "job failed to terminate");
    }
    assert!(steps > 4, "expected multi-step incremental execution, got {steps}");
    let report = job.take_result().expect("completed job must yield result").unwrap();
    assert_eq!(report, expected);

    let zip_params = json!({"board":board,"neutral_net_names":true,"format":"zip"});
    let expected_zip = s.execute(EXPORT_FABRICATION, &zip_params).unwrap()["fabrication"].clone();
    let mut zip_job = s.prepare_fabrication_export(&zip_params).unwrap();
    while !zip_job.step(64) {}
    assert_eq!(zip_job.take_result().expect("completed zip job must yield result").unwrap(), expected_zip);
}

/// A board update can split the intended nets while leaving a plated bridge. Pads retain
/// individual intent; every conductor on the shorted island has no .N. Wholly unassigned
/// copper instead carries an empty .N, as in Ucamco Gerber 2026.05 §5.6.13.
#[test]
fn gerber_conflicting_and_unnamed_islands_are_not_conflated() {
    use crate::board::drc::short_tests::{Bridge, bridged_split};
    let mut s = bridged_split(Bridge::Vias);
    outline(&mut s);
    let front = copper_layers(&s)[0];
    route(&mut s, front, &[Point { x_nm: 0, y_nm: 20_000_000 }, Point { x_nm: 2_000_000, y_nm: 20_000_000 }]).unwrap();
    for neutral_net_names in [false, true] {
        let outputs = s.export_fabrication(&json!({"neutral_net_names":neutral_net_names})).unwrap();
        let mut pad_names = BTreeSet::new();
        for (layer, unnamed) in [(TOP_COPPER, 1), (BOTTOM[0], 0)] {
            let mut unresolved = 0;
            let mut empty = 0;
            for (function, object) in read_gerber(&outputs, layer).objects {
                if matches!(function, Some("Conductor" | "ViaPad")) {
                    assert!(object.pin.is_none() && object.component.is_none());
                    match object.net.as_deref() {
                        None => unresolved += 1,
                        Some("") => empty += 1,
                        Some(name) => panic!("misleading net on conductor: {name}"),
                    }
                } else if let Some(name) = object.net.filter(|name| !name.is_empty()) {
                    pad_names.insert(name);
                }
            }
            assert!(unresolved > 0, "the short crosses both layers");
            assert_eq!(empty, unnamed);
        }
        assert_eq!(pad_names.len(), 2, "pad intent is still visible");
        if neutral_net_names {
            assert_eq!(pad_names.into_iter().collect::<Vec<_>>(), ["N1", "N2"]);
        }
    }
}

/// An isolated explicitly assigned via exports its net on both layers until the
/// identity is retired; afterward it must not masquerade as automatic/unnamed.
#[test]
fn gerber_via_assignment_exports_current_intent_but_not_retired_name() {
    let mut s = routed_fixture();
    outline(&mut s);
    s.apply(crate::net_labels::ADD, &json!({"name":"VIA_NET","style":"global","x_nm":-50_000_000,"y_nm":0,"expected_revision":s.revision()}))
        .unwrap();
    let project = s.project().unwrap();
    let label = project.net_labels().iter().find(|label| label.name == "VIA_NET").unwrap().id;
    let target = project.inspect_net_registry().unwrap()["nets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|net| net["name"] == "VIA_NET")
        .map(|net| json!({"kind":"derived","anchor":net["anchor"]}))
        .unwrap();
    s.apply(crate::ADD_VIA, &json!({"at":{"x_nm":-30_000_000,"y_nm":20_000_000},"target":target,"expected_revision":s.revision()})).unwrap();
    let read_via = |s: &Session, layer| {
        let outputs = view(s).fabrication_outputs().unwrap();
        let mut vias = read_gerber(&outputs, layer).objects.into_iter().filter(|(function, _)| *function == Some("ViaPad"));
        let object = vias.next().unwrap().1;
        assert!(vias.next().is_none());
        object
    };
    for layer in [TOP_COPPER, BOTTOM[0]] {
        assert_eq!(read_via(&s, layer), ReadObject { net: Some("VIA_NET".to_owned()), ..ReadObject::default() });
    }
    s.apply(crate::net_labels::DELETE, &json!({"id":format!("net-label-{label}"),"expected_revision":s.revision()})).unwrap();
    for layer in [TOP_COPPER, BOTTOM[0]] {
        assert_eq!(read_via(&s, layer), ReadObject::default());
    }
}

/// X2's reserved and delimiter characters must not change the field count or cause
/// two distinct CAD net names to appear as the same name (§§3.4.3–4 and 5.6.13).
#[test]
fn gerber_object_field_escaping_is_reversible_and_keeps_reserved_names_distinct() {
    let reference = "R,1%";
    let pin = "a*\\\n";
    for (name, exported) in [("", ""), ("N/C", "N/C:N/C"), ("N/C:N/C", "N/C:N/C:N/C"), ("a,b%*\\é", "a,b%*\\é")] {
        let mut gerber = Gerber::new(Frame::BOARD_ZERO);
        gerber.object(Object { net: Some(name), component: Some((reference, Some(pin))) }, |gerber| {
            gerber.stroke(&[Point { x_nm: 0, y_nm: 0 }], 100_000, Some(ApertureFunction::ThroughHolePad));
        });
        let text = gerber.finish("Copper,L1,Top", "Positive", &board_zero_frame_id(), "");
        let object = try_read_gerber(&text, "Copper,L1,Top", "Positive").unwrap().objects.remove(0).1;
        assert_eq!(object.net.as_deref(), Some(exported));
        assert_eq!(object.pin, Some((reference.to_owned(), pin.to_owned())));
        assert_eq!(object.component.as_deref(), Some(reference));
    }
}

/// Ucamco Gerber 2026.05 §5.6.10: same-sized copper with different functions must not share
/// an aperture. Equal circles with the same function still share; read-back checks geometry too.
#[test]
fn equal_size_copper_uses_distinct_aperture_functions() {
    let size = 600_000;
    let mut s = aperture_fixture_at(
        &std::array::from_fn::<_, 4, _>(|_| (PadShape::Circle, size, size, 0)),
        0,
        false,
        Point { x_nm: 0, y_nm: 0 },
        Point { x_nm: 3_000_000, y_nm: -3_000_000 },
        Some(2),
        None,
    );
    let front = copper_layers(&s)[0];
    let points = [Point { x_nm: 1_000_000, y_nm: 20_000_000 }, Point { x_nm: 3_000_000, y_nm: 20_000_000 }];
    s.apply(crate::ADD_TRACKS, &json!({"layer":front,"width_nm":size,"points":points,"expected_revision":s.revision()})).unwrap();
    let via = Point { x_nm: 6_000_000, y_nm: 20_000_000 };
    s.apply(crate::ADD_VIA, &json!({"at":via,"via_diameter_nm":size,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();

    let outputs = s.export_fabrication(&json!({})).unwrap();
    let top = read_gerber(&outputs, TOP_COPPER);
    let circle = |function| ReadAperture { kind: 'C', width: size, height: size, function: Some(function) };
    let expected_apertures = ["SMDPad,CuDef", "ComponentPad", "Conductor", "ViaPad"].map(circle);
    assert_eq!(top.apertures.len(), expected_apertures.len(), "one D-code per function, not per pad");
    for aperture in expected_apertures {
        assert_eq!(top.apertures.values().filter(|&&actual| actual == aperture).count(), 1);
    }
    assert_eq!(
        top.flashes,
        [
            (Point { x_nm: 3_000_000, y_nm: 3_000_000 }, circle("SMDPad,CuDef")),
            (Point { x_nm: 5_000_000, y_nm: 3_000_000 }, circle("SMDPad,CuDef")),
            (Point { x_nm: 7_000_000, y_nm: 3_000_000 }, circle("ComponentPad")),
            (Point { x_nm: 9_000_000, y_nm: 3_000_000 }, circle("ComponentPad")),
            (Point { y_nm: -via.y_nm, ..via }, circle("ViaPad")),
        ]
    );
    let [start, end] = points.map(|p| Point { y_nm: -p.y_nm, ..p });
    assert_eq!(top.strokes, [(start, end, circle("Conductor"))]);
    assert!(top.regions.is_empty());
    let repeat = s.export_fabrication(&json!({})).unwrap();
    assert_eq!(outputs, repeat);
    assert_eq!(zip(&outputs).unwrap(), zip(&repeat).unwrap());
}

/// Shared export dispatch is read-only, deterministic, origin-aware and survives native reopen.
/// Exports between undo and redo cannot consume either history entry or alter saved bytes.
#[test]
fn aperture_exports_preserve_revision_storage_and_history() {
    use crate::persistence::{decode_documents, encode_documents};
    let mut s = aperture_fixture(PadShape::Oval, 800_001, 400_003, 90, 0, true);
    let original = encode_documents(s.snapshot().unwrap()).unwrap();
    s.apply(crate::SET_PLACEMENT_ORIGIN, &json!({"board":s.project().unwrap().board_target().unwrap().board,"origin":{"kind":"point","x_nm":1_000_003,"y_nm":-2_000_007},"expected_revision":s.revision()}))
        .unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let result = s.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    let direct = view(&s).fabrication().unwrap();
    let records: Vec<_> = direct
        .files
        .iter()
        .map(|output| {
            let bytes = output.contents.as_bytes();
            json!({"name": output.name, "size_bytes": bytes.len(), "sha256": format!("{:x}", Sha256::digest(bytes))})
        })
        .collect();
    assert!(direct.drill_census.as_ref().is_some_and(|census| census.matched));
    assert_eq!(
        result["fabrication"],
        json!({
            "files": direct.files,
            "origin": direct.origin,
            "drill_chart": direct.drill_chart,
            "drill_census": direct.drill_census,
            "outline": direct.outline,
            "manifest": {"generator_version": env!("CARGO_PKG_VERSION"), "origin_record": direct.origin.record().unwrap(), "files": records},
        })
    );
    assert_eq!(s.revision(), revision);
    assert_eq!(s.apply(EXPORT_FABRICATION, &json!({})).unwrap(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    let read = read_gerber(&direct.files, BOTTOM_PASTE);
    let pad = view(&s).footprints().next().unwrap().pads.remove(0);
    assert_eq!(read.flashes[0].0, Point { x_nm: pad.center.x_nm - 1_000_003, y_nm: -(pad.center.y_nm + 2_000_007) });
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    assert_eq!(reopened.board_view(reopened.board_target().unwrap()).unwrap().fabrication().unwrap(), direct);
    assert_eq!(zip(&direct.files).unwrap(), zip(&view(&s).fabrication_outputs().unwrap()).unwrap());
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
    s.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

fn file<'a>(outputs: &'a [Output], suffix: &str) -> &'a str {
    &outputs
        .iter()
        .find(|output| output.name.ends_with(suffix))
        .unwrap_or_else(|| panic!("no {suffix} in {:?}", outputs.iter().map(|o| &o.name).collect::<Vec<_>>()))
        .contents
}

/// Outputs need a board setup and a closed outline, and say which is missing.
#[test]
fn outputs_require_setup_and_a_closed_outline() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let project = s.project().unwrap();
    let error = project.board_view(project.board_target().unwrap()).unwrap().fabrication_outputs().unwrap_err();
    assert!(error.contains("board setup"), "{error}");
    let s = routed_fixture();
    let error = view(&s).fabrication_outputs().unwrap_err();
    assert!(error.contains("closed Board Outline"), "{error}");
}

/// Open outline artwork stays in the board document while export uses the closed profile.
#[test]
fn fabrication_omits_open_outline_artwork_from_the_profile_file() {
    use crate::persistence::encode_documents;

    let mut s = routed_fixture();
    outline(&mut s);
    let original = view(&s).fabrication_outputs().unwrap();
    let stray = [Point { x_nm: 30_000_000, y_nm: 0 }, Point { x_nm: 35_000_000, y_nm: 0 }];
    add_fabrication_drawing(&mut s, LayerPurpose::Outline, &stray, false);
    assert!(view(&s).drawings().iter().any(|drawing| !drawing.closed && drawing.points == stray));
    let revision = s.revision();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let outputs = view(&s).fabrication_outputs().unwrap();
    assert_eq!(file(&outputs, "-Outline.gbr"), file(&original, "-Outline.gbr"));
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// Add an open or closed path through the shared drawing command, not by mutating a test board.
fn add_fabrication_drawing(s: &mut Session, purpose: LayerPurpose, points: &[Point], closed: bool) {
    let layer = view(s).layers().into_iter().find(|layer| layer.purpose == purpose).unwrap().id;
    s.apply(crate::ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":closed,"stroke_nm":100_000,"expected_revision":s.revision()}))
        .unwrap();
}

/// Refuse export on a board with only an almost closed path and preserve its undo history.
#[test]
fn fabrication_requires_a_closed_outline_loop() {
    use crate::persistence::encode_documents;

    let mut s = routed_fixture();
    let open = [
        Point { x_nm: -1_250_001, y_nm: 2_000_003 },
        Point { x_nm: -2_000_000, y_nm: 3_000_000 },
        Point { x_nm: -1_000_000, y_nm: 3_000_000 },
        Point { x_nm: -1_250_000, y_nm: 2_000_003 },
    ];
    let drawings = view(&s).drawings().len();
    add_fabrication_drawing(&mut s, LayerPurpose::Outline, &open, false);
    let revision = s.revision();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let error = s.execute(EXPORT_FABRICATION, &json!({})).unwrap_err();
    assert!(
        matches!(&error, CommandError::Unavailable(message) if message == "Draw a closed Board Outline before generating fabrication outputs."),
        "{error}"
    );
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&s).drawings().len(), drawings);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// Read the profile's exact move and draw sequence at its existing nanometre resolution.
/// See Ucamco Gerber Layer Format Specification 2026.05 sections 4.7–4.8 for plotting modes and operations.
#[test]
fn fabrication_emits_one_closed_profile_path_per_outline_loop() {
    let mut s = routed_fixture();
    outline(&mut s);
    let outer = ["X-5000000Y5000000D02*", "X25000000Y5000000D01*", "X25000000Y-35000000D01*", "X-5000000Y-35000000D01*", "X-5000000Y5000000D01*"];
    let inner = ["X1000001Y-2000003D02*", "X2000005Y-2000003D01*", "X2000005Y-3000007D01*", "X1000001Y-3000007D01*", "X1000001Y-2000003D01*"];
    let cutout = [
        Point { x_nm: 1_000_001, y_nm: 2_000_003 },
        Point { x_nm: 2_000_005, y_nm: 2_000_003 },
        Point { x_nm: 2_000_005, y_nm: 3_000_007 },
        Point { x_nm: 1_000_001, y_nm: 3_000_007 },
    ];
    add_fabrication_drawing(&mut s, LayerPurpose::Silkscreen, &cutout[..2], false);
    for has_cutout in [false, true] {
        if has_cutout {
            add_fabrication_drawing(&mut s, LayerPurpose::Outline, &cutout, true);
        }
        let outputs = view(&s).fabrication_outputs().unwrap();
        let profile = file(&outputs, "-Outline.gbr");
        let read = try_read_gerber(profile, "Profile,NP", "Positive").unwrap();
        assert_eq!(read.strokes.len(), if has_cutout { 8 } else { 4 });
        assert!(read.strokes.iter().all(|(_, _, aperture)| aperture.function == Some("Profile")), "every closed loop is the board profile");
        assert!(read.flashes.is_empty() && read.regions.is_empty());
        let records: Vec<_> = profile.lines().filter(|line| line.starts_with('X')).collect();
        let (paths, remainder) = records.as_chunks::<5>();
        assert!(remainder.is_empty());
        assert_eq!(paths.len(), if has_cutout { 2 } else { 1 });
        assert!(paths.contains(&outer));
        assert_eq!(paths.contains(&inner), has_cutout);
    }
}

/// A local reference move affects only that footprint's silk and round-trips through native storage.
#[test]
fn moved_reference_changes_only_its_gerber_silkscreen() {
    use crate::persistence::{decode_documents, encode_documents};
    let mut s = routed_fixture();
    outline(&mut s);
    let before = view(&s).fabrication_outputs().unwrap();
    let original = encode_documents(s.snapshot().unwrap()).unwrap();
    let footprint = view(&s).footprints().next().unwrap();
    let id = footprint.id.clone();
    let pads = footprint.pads;
    let offset = Point { x_nm: 2_000_000, y_nm: -1_000_000 };
    let revision = s.revision();
    let params = json!({"footprint":id,"offset":offset,"expected_revision":revision});
    s.apply(crate::SET_FOOTPRINT_REFERENCE_OFFSET, &params).unwrap();
    assert!(s.apply(crate::SET_FOOTPRINT_REFERENCE_OFFSET, &params).is_err());
    assert_eq!(view(&s).footprints().next().unwrap().pads, pads);
    let after = view(&s).fabrication_outputs().unwrap();
    assert_eq!(
        before.iter().zip(&after).filter(|(a, b)| a != b).map(|(_, b)| b.name.as_str()).collect::<Vec<_>>(),
        [after.iter().find(|output| output.name.ends_with("-Silkscreen_Top.gbr")).unwrap().name.as_str()]
    );
    let documents = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&documents[&crate::persistence::test_board_path(&documents)]).contains(crate::persistence::CURRENT_BOARD_FORMAT));
    assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), documents);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
    s.apply("edit.redo", &json!({})).unwrap();
    let revision = s.revision();
    s.apply(
        crate::SET_FOOTPRINT_REFERENCE_OFFSET,
        &json!({"footprint":id,"offset":crate::board::DEFAULT_REFERENCE_OFFSET,"expected_revision":revision}),
    )
    .unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
}

/// Format 15 retains routes, vias and bottom-side geometry, with reference offsets transformed locally.
#[test]
fn moved_reference_round_trips_with_bottom_tracks_and_vias() {
    use crate::persistence::{decode_documents, encode_documents};
    let mut session = routed_fixture();
    let [front, back] = copper_layers(&session)[..] else { panic!("two copper layers") };
    route_with_vias(
        &mut session,
        front,
        &[Point { x_nm: 0, y_nm: 20_000_000 }, Point { x_nm: 3_000_000, y_nm: 20_000_000 }, Point { x_nm: 6_000_000, y_nm: 20_000_000 }],
        &[(1, back)],
    )
    .unwrap();
    let footprint = view(&session).footprints().next().unwrap();
    let id = footprint.id.clone();
    let origin = footprint.position;
    session
        .apply(
            crate::SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint":id,"x_nm":origin.x_nm,"y_nm":origin.y_nm,"rotation":90,"side":"back","expected_revision":session.revision()}),
        )
        .unwrap();
    let original = encode_documents(session.snapshot().unwrap()).unwrap();
    let before = view(&session).footprints().find(|f| f.id == id).unwrap();
    let points: Vec<_> = before.graphics.iter().filter(|g| g.reference).flat_map(|g| g.points.iter().copied()).collect();
    let pads = before.pads;
    session
        .apply(
            crate::SET_FOOTPRINT_REFERENCE_OFFSET,
            &json!({"footprint":id,"offset":{"x_nm":2_000_000,"y_nm":-1_000_000},"expected_revision":session.revision()}),
        )
        .unwrap();
    let moved = view(&session).footprints().find(|f| f.id == id).unwrap();
    assert_eq!(moved.pads, pads);
    let actual: Vec<_> = moved.graphics.iter().filter(|g| g.reference).flat_map(|g| g.points.iter().copied()).collect();
    let expected: Vec<_> = points.iter().map(|p| Point { x_nm: p.x_nm - 1_000_000, y_nm: p.y_nm + 2_000_000 }).collect();
    assert!(!expected.is_empty());
    assert_eq!(actual, expected, "mirror local X before the quarter turn");
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let board: serde_json::Value = serde_json::from_slice(&saved[&crate::persistence::test_board_path(&saved)]).unwrap();
    assert_eq!(board["format"], crate::persistence::CURRENT_BOARD_FORMAT);
    assert!(!board["tracks"].as_array().unwrap().is_empty());
    assert!(!board["vias"].as_array().unwrap().is_empty());
    assert!(board["footprints"].as_array().unwrap().iter().any(|f| f["bottom"] == true));
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    session
        .apply(
            crate::SET_FOOTPRINT_REFERENCE_OFFSET,
            &json!({"footprint":id,"offset":crate::board::DEFAULT_REFERENCE_OFFSET,"expected_revision":session.revision()}),
        )
        .unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);
}

/// A routed two-layer board produces each layer file with the right content: pad flashes and
/// tracks on their copper, vias on both layers, mask and paste openings for front SMD pads,
/// the silkscreen, the outline, and one drill tool per hole size. Y is negated throughout.
#[test]
fn a_routed_board_produces_gerber_and_drill_files() {
    let mut s = routed_fixture();
    outline(&mut s);
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let y = 20_000_000;
    route(&mut s, front, &[Point { x_nm: 1_000_000, y_nm: y }, Point { x_nm: 3_000_000, y_nm: y }]).unwrap();
    route_with_vias(
        &mut s,
        front,
        &[Point { x_nm: 5_000_000, y_nm: y }, Point { x_nm: 7_000_000, y_nm: y }, Point { x_nm: 9_000_000, y_nm: y }],
        &[(1, back)],
    )
    .unwrap();
    let outputs = view(&s).fabrication_outputs().unwrap();
    let names: Vec<_> = outputs.iter().map(|output| output.name.as_str()).collect();
    for suffix in [
        "-Top.gbr",
        "-Bottom.gbr",
        "-Mask_Top.gbr",
        "-Mask_Bottom.gbr",
        "-Paste_Top.gbr",
        "-Paste_Bottom.gbr",
        "-Silkscreen_Top.gbr",
        "-Outline.gbr",
        "-PTH.drl",
    ] {
        assert!(names.iter().any(|name| name.ends_with(suffix)), "{suffix} in {names:?}");
    }
    for output in outputs.iter().filter(|output| output.name.ends_with(".gbr")) {
        let text = &output.contents;
        assert!(text.contains("%FSLAX46Y46*%") && text.contains("%MOMM*%") && text.ends_with("M02*\n"), "{}", output.name);
        assert!(text.lines().all(|line| line.ends_with('*') || line.ends_with("*%") || line == "%"), "{}: Gerber command delimiters", output.name);
    }

    let pads: Vec<_> = view(&s).footprints().flat_map(|f| f.pads).collect();
    let top = file(&outputs, "-Top.gbr");
    assert!(top.contains("%TF.FileFunction,Copper,L1,Top*%"));
    assert_eq!(read_gerber(&outputs, TOP_COPPER).rounded_flashes.len(), pads.len(), "one flash per front pad");
    assert!(top.contains("C,0.250000*%"), "the 0.25 mm track aperture");
    assert!(top.contains(&format!("X1000000Y{}D02*\nX3000000Y{}D01*", -y, -y)), "the front track, Y negated");
    assert!(top.contains(&format!("X7000000Y{}D03*", -y)), "the via is flashed on the top layer");
    let bottom = file(&outputs, "-Bottom.gbr");
    assert!(bottom.contains("%TF.FileFunction,Copper,L2,Bot*%"));
    let bottom_copper = read_gerber(&outputs, BOTTOM[0]);
    assert!(bottom_copper.rounded_flashes.is_empty() && bottom_copper.regions.is_empty(), "SMD pads stay on the front");
    assert!(bottom.contains(&format!("X7000000Y{}D03*", -y)) && bottom.contains(&format!("X9000000Y{}D01*", -y)), "via and back track");
    assert_eq!(read_gerber(&outputs, TOP[1]).rounded_flashes.len(), pads.len());
    assert!(file(&outputs, "-Mask_Top.gbr").contains("%TF.FilePolarity,Negative*%"));
    assert_eq!(read_gerber(&outputs, TOP[2]).rounded_flashes.len(), pads.len());
    let bottom_paste = read_gerber(&outputs, BOTTOM_PASTE);
    assert!(bottom_paste.rounded_flashes.is_empty() && bottom_paste.regions.is_empty());
    let profile = read_gerber(&outputs, ("-Outline.gbr", "Profile,NP", "Positive"));
    assert_eq!(profile.strokes.len(), 4, "a closed rectangle is four strokes");
    assert!(profile.strokes.iter().all(|(_, _, aperture)| aperture.function == Some("Profile")));
    let silk = read_gerber(&outputs, ("-Silkscreen_Top.gbr", "Legend,Top", "Positive"));
    assert!(!silk.apertures.is_empty());
    assert!(silk.apertures.values().all(|aperture| aperture.function == Some("Material")));

    let drill = file(&outputs, "-PTH.drl");
    assert!(drill.starts_with("M48\n") && drill.ends_with("M30\n"));
    assert!(drill.contains("T1C0.300\n"), "{drill}");
    assert!(drill.contains("X7.000000Y-20.000000\n"), "{drill}");
}

/// Exercise one bottom-side, quarter-turned footprint with plated lands and a board via.
fn drill_fixture(holes: &[crate::board::definition::CircularNpth]) -> Session {
    let mut s = footprint_fixture(
        &std::array::from_fn::<_, 2, _>(|_| (PadShape::Circle, 2_000_000, 2_000_000, 0, 0)),
        (90, true),
        (Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 2_000_000, y_nm: 0 }),
        Point { x_nm: 30_000_000, y_nm: -25_000_000 },
        Some(0),
        None,
        holes,
    );
    s.apply(
        crate::ADD_VIA,
        &json!({"at":{"x_nm":12_000_000,"y_nm":20_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    let board = s.project().unwrap().board_target().unwrap().board;
    s.apply(
        crate::SET_PLACEMENT_ORIGIN,
        &json!({"board":board,"origin":{"kind":"point","x_nm":1_000_000,"y_nm":-2_000_000},"expected_revision":s.revision()}),
    )
    .unwrap();
    s
}

/// Decode one Excellon `X…Y…` coordinate pair to integer nanometres without floating point.
fn xnc_nm(pair: &str) -> Point {
    let number = |text: &str| -> i64 {
        let (sign, text) = text.strip_prefix('-').map_or((1, text), |rest| (-1, rest));
        let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
        assert!(fraction.len() <= 6, "{pair}: finer than a nanometre");
        let fraction = format!("{fraction:0<6}");
        sign * (whole.parse::<i64>().unwrap() * 1_000_000 + fraction.parse::<i64>().unwrap())
    };
    let (x, y) = pair.strip_prefix('X').and_then(|rest| rest.split_once('Y')).unwrap();
    Point { x_nm: number(x), y_nm: number(y) }
}

/// Issue #919: drill coordinates are written in whole nanometres, so an off-grid hole and an
/// origin off the micrometre grid move the written hit exactly with the origin, and a plated hit
/// lands exactly on its Gerber copper flash. With 0.001 mm coordinates the −500 nm origin moved
/// the hit by a full micrometre while the Gerber moved by half of one.
#[test]
fn drill_hits_follow_any_origin_exactly() {
    use crate::board::definition::CircularNpth;
    let hole = CircularNpth { center: Point { x_nm: 3_000_437, y_nm: 5_000_250 }, diameter_nm: 800_000, machining: Vec::new(), finished_hole: None };
    let mut s = drill_fixture(&[hole]);
    let via = Point { x_nm: 14_000_437, y_nm: 18_000_500 };
    s.apply(crate::ADD_VIA, &json!({"at":via,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    let board = s.project().unwrap().board_target().unwrap().board;
    let mut npth_hits = Vec::new();
    for origin in [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: -500, y_nm: 0 }, Point { x_nm: 1_000_333, y_nm: -2_000_777 }] {
        let anchor = if origin == (Point { x_nm: 0, y_nm: 0 }) {
            json!({"kind":"board_zero"})
        } else {
            json!({"kind":"point","x_nm":origin.x_nm,"y_nm":origin.y_nm})
        };
        s.apply(crate::SET_PLACEMENT_ORIGIN, &json!({"board":board,"origin":anchor,"expected_revision":s.revision()})).unwrap();
        let outputs = s.export_fabrication(&json!({})).unwrap();
        let hits = |suffix: &str| -> Vec<Point> { file(&outputs, suffix).lines().filter(|line| line.starts_with('X')).map(xnc_nm).collect() };
        let [npth] = hits("-NPTH.drl")[..] else { panic!("one non-plated hit") };
        npth_hits.push((origin, npth));
        // The via hit is written exactly where the Gerber flashes the via's copper.
        let written = Point { x_nm: via.x_nm - origin.x_nm, y_nm: origin.y_nm - via.y_nm };
        assert!(hits("-PTH.drl").contains(&written), "{origin:?}");
        assert!(file(&outputs, "-Top.gbr").contains(&format!("X{}Y{}D03*", written.x_nm, written.y_nm)), "{origin:?}");
    }
    // Board zero writes (x, −y); every other origin shifts that by exactly the origin.
    let (_, zero) = npth_hits[0];
    assert_ne!(zero.x_nm % 1_000, 0, "the hole stays off the micrometre grid in the file");
    for (origin, hit) in &npth_hits[1..] {
        assert_eq!(*hit, Point { x_nm: zero.x_nm - origin.x_nm, y_nm: zero.y_nm + origin.y_nm }, "{origin:?}");
    }
}

/// Separate round hits, preserve the plated output bytes, and include the new file in the manifest.
#[test]
fn mechanical_holes_use_their_own_drill_file() {
    use crate::board::definition::CircularNpth;
    let holes = [
        CircularNpth { center: Point { x_nm: 3_000_000, y_nm: 5_000_000 }, diameter_nm: 3_200_000, machining: Vec::new(), finished_hole: None },
        CircularNpth { center: Point { x_nm: -4_000_000, y_nm: 6_000_000 }, diameter_nm: 3_200_000, machining: Vec::new(), finished_hole: None },
    ];
    let mut with = drill_fixture(&holes);
    let without = drill_fixture(&[]);
    let params = json!({});
    let legacy = without.export_fabrication(&params).unwrap();
    let mixed = with.export_fabrication(&params).unwrap();
    assert_eq!(&mixed[..mixed.len() - 1], legacy.as_slice(), "no NPTH hits in plated, copper, mask or paste files");
    // The legacy serializer emits via tools first here, then the two pads in board coordinate order.
    let frame_id = same_coordinates_id(view(&with).placement_origin().unwrap());
    let software = format!("; #@! TF.GenerationSoftware,PCBcraft,PCBcraft,{}\n; #@! TF.SameCoordinates,{frame_id}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(
        file(&legacy, "-PTH.drl"),
        format!(
            "M48\n; PCBcraft plated drill file\n; TYPE=PLATED\n{software}; #@! TF.FileFunction,Plated,1,4,PTH\nFMAT,2\nMETRIC\nT1C0.300\nT2C1.000\n%\nG90\nG05\nT1\nX11.000000Y-22.000000\nT2\nX29.000000Y23.000000\nX29.000000Y21.000000\nM30\n"
        )
    );
    assert!(!legacy.iter().any(|out| out.name.ends_with("-NPTH.drl")));
    // Mirror local X, rotate 90°, add board placement, subtract origin, then negate Y.
    let npth = mixed.last().unwrap();
    assert!(npth.name.ends_with("-NPTH.drl"));
    assert_eq!(
        npth.contents,
        format!(
            "M48\n; PCBcraft non-plated drill file\n; TYPE=NON_PLATED\n{software}; #@! TF.FileFunction,NonPlated,1,4,NPTH\nFMAT,2\nMETRIC\nT1C3.200\n%\nG90\nG05\nT1\nX34.000000Y20.000000\nX35.000000Y27.000000\nM30\n"
        )
    );
    let capture = with.export_fabrication_archive(&params).unwrap();
    assert_eq!(capture, with.export_fabrication_archive(&params).unwrap());
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(capture.bytes())).unwrap();
    let mut drill = String::new();
    zip.by_name(&npth.name).unwrap().read_to_string(&mut drill).unwrap();
    assert_eq!(drill, npth.contents);
    let manifest = embedded_manifest(&capture);
    assert_eq!(with.execute(EXPORT_FABRICATION, &params).unwrap()["fabrication"]["manifest"], manifest);
    assert_eq!(
        manifest["files"].as_array().unwrap().last().unwrap(),
        &json!({"name":npth.name,"size_bytes":npth.contents.len(),"sha256":format!("{:x}", Sha256::digest(npth.contents.as_bytes()))})
    );
}

/// The drill files as an XNC reader sees them: X2 file attributes from standard comments
/// (XNC 2021.11 §4.1), the tool table and the drill hits per tool.
#[derive(Debug, Default)]
struct ReadXnc {
    attributes: Vec<(String, Vec<String>)>,
    tools: BTreeMap<u32, String>,
    hits: BTreeMap<u32, usize>,
}

/// Parse a plain ASCII decimal number (rejecting exponents, `inf`, and `NaN`).
fn parse_xnc_decimal(text: &str, allow_sign: bool) -> Option<f64> {
    let unsigned = if allow_sign { text.strip_prefix(['+', '-']).unwrap_or(text) } else { text };
    let (whole, frac) = match unsigned.split_once('.') {
        Some((whole, frac)) => (whole, Some(frac)),
        None => (unsigned, None),
    };
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    let has_digit = !whole.is_empty() || frac.is_some_and(|part| !part.is_empty());
    if !has_digit || !digits(whole) || !frac.is_none_or(digits) {
        return None;
    }
    text.parse::<f64>().ok().filter(|value| value.is_finite())
}

/// Read one drill file with the XNC 2021.11 grammar (§2.10, §3): M48 first, one METRIC unit
/// in the header before the tool table, `%` ends the header, G05 drill mode, tool selections
/// and hits, and M30 last. `FMAT,2`, `G90` and one-digit tool numbers in declarations are the
/// IPC-NC-349 forms legacy readers expect; they are accepted where they appear and change
/// nothing. Anything else fails.
fn read_xnc(text: &str) -> Result<ReadXnc, String> {
    let mut read = ReadXnc::default();
    let mut lines = text.lines();
    if lines.next() != Some("M48") {
        return Err("the first line must be M48".into());
    }
    let (mut unit, mut header, mut drilling, mut tool, mut ended) = (false, true, false, None, false);
    for line in lines {
        if ended {
            return Err(format!("data after M30: {line}"));
        }
        if let Some(comment) = line.strip_prefix(';') {
            if comment.len() > 255 || comment.contains(';') {
                return Err(format!("invalid comment: {line}"));
            }
            if let Some(attribute) = comment.strip_prefix(" #@! TF.") {
                let mut fields = attribute.split(',').map(str::to_owned);
                let name = fields.next().unwrap_or_default();
                read.attributes.push((name, fields.collect()));
            }
            continue;
        }
        if line.contains(' ') || line != line.to_ascii_uppercase() {
            return Err(format!("commands are upper case without spaces: {line}"));
        }
        if header {
            match line {
                "FMAT,2" if !unit => {}
                "METRIC" if !unit => unit = true,
                "%" if unit => header = false,
                _ => {
                    let (number, diameter) =
                        line.strip_prefix('T').and_then(|rest| rest.split_once('C')).ok_or_else(|| format!("not a header command: {line}"))?;
                    let number: u32 = number.parse().map_err(|_| format!("tool number: {line}"))?;
                    let size = parse_xnc_decimal(diameter, false).ok_or_else(|| format!("tool diameter: {line}"))?;
                    if !unit || !(1..=99).contains(&number) || size <= 0. || read.tools.insert(number, diameter.to_owned()).is_some() {
                        return Err(format!("invalid tool declaration: {line}"));
                    }
                }
            }
            continue;
        }
        match line {
            "G90" if !drilling => {}
            "G05" => drilling = true,
            "M30" => ended = true,
            _ if line.starts_with('T') => {
                let number: u32 = line.get(1..).unwrap_or_default().parse().map_err(|_| format!("tool selection: {line}"))?;
                if !read.tools.contains_key(&number) {
                    return Err(format!("selected an undefined tool: {line}"));
                }
                tool = Some(number);
            }
            _ => {
                let (x, y) = line.strip_prefix('X').and_then(|rest| rest.split_once('Y')).ok_or_else(|| format!("not a body command: {line}"))?;
                if parse_xnc_decimal(x, true).is_none() || parse_xnc_decimal(y, true).is_none() {
                    return Err(format!("coordinate: {line}"));
                }
                let selected = tool.filter(|_| drilling).ok_or_else(|| format!("hit without drill mode and tool: {line}"))?;
                *read.hits.entry(selected).or_default() += 1;
            }
        }
    }
    if !ended {
        return Err("the last command must be M30".into());
    }
    Ok(read)
}

/// The existing plated file parses as XNC and its attributes name it plated PTH over every copper
/// layer; the non-plated file names itself NonPlated NPTH. Both share the Gerber layers' frame.
/// XNC 2021.11 §4.1; Ucamco Gerber rev. 2026.05 §5.6.3 (file function), §5.6.5 (same coordinates).
#[test]
fn plated_drill_file_parses_as_xnc_with_plated_pth_attributes() {
    use crate::board::definition::CircularNpth;
    let holes =
        [CircularNpth { center: Point { x_nm: 3_000_000, y_nm: 5_000_000 }, diameter_nm: 3_200_000, machining: Vec::new(), finished_hole: None }];
    let s = drill_fixture(&holes);
    let copper = view(&s).setup().unwrap().copper_stack().count();
    assert_eq!(copper, 4, "the plated fixture spans inner copper");
    let outputs = s.export_fabrication(&json!({})).unwrap();
    let attribute = |read: &ReadXnc, name: &str| -> Vec<Vec<String>> {
        read.attributes.iter().filter(|(key, _)| key == name).map(|(_, fields)| fields.clone()).collect()
    };
    let frame_id = same_coordinates_id(view(&s).placement_origin().unwrap());
    let software = vec![vec!["PCBcraft".to_owned(), "PCBcraft".to_owned(), env!("CARGO_PKG_VERSION").to_owned()]];
    for (suffix, function, tools, hits) in
        [("-PTH.drl", ["Plated", "1", "4", "PTH"], vec!["0.300", "1.000"], 3), ("-NPTH.drl", ["NonPlated", "1", "4", "NPTH"], vec!["3.200"], 1)]
    {
        let read = read_xnc(file(&outputs, suffix)).unwrap_or_else(|error| panic!("{suffix}: {error}"));
        assert_eq!(attribute(&read, "FileFunction"), vec![function.map(str::to_owned).to_vec()], "{suffix}");
        assert_eq!(attribute(&read, "GenerationSoftware"), software, "{suffix}");
        assert_eq!(attribute(&read, "SameCoordinates"), vec![vec![frame_id.clone()]], "{suffix}");
        assert_eq!(read.tools.values().map(String::as_str).collect::<Vec<_>>(), tools, "{suffix}: tools sorted by diameter");
        assert_eq!(read.hits.values().sum::<usize>(), hits, "{suffix}");
    }
    // The drill files share the identity every Gerber layer of this export declares.
    assert!(
        outputs
            .iter()
            .filter(|output| output.name.ends_with(".gbr"))
            .all(|output| output.contents.contains(&format!("%TF.SameCoordinates,{frame_id}*%")))
    );
    // A file the reader must refuse: hits before drill mode, data after M30, and non-decimal
    // or non-positive numeric forms that Rust's `f64::parse` would otherwise accept.
    assert_eq!(read_xnc("M48\nMETRIC\nT1C0.300\n%\nT1\nX0Y0\nM30\n").unwrap_err(), "hit without drill mode and tool: X0Y0");
    assert_eq!(read_xnc("M48\nMETRIC\nT1C0.300\n%\nG05\nT1\nX0Y0\nM30\nX1Y1\n").unwrap_err(), "data after M30: X1Y1");
    for hit in ["XINFY0", "X0Y-INF", "XNANY0", "X1E2Y0", "X0Y1.5E-1"] {
        assert_eq!(read_xnc(&format!("M48\nMETRIC\nT1C0.300\n%\nG05\nT1\n{hit}\nM30\n")).unwrap_err(), format!("coordinate: {hit}"));
    }
    for decl in ["T1CINF", "T1CNAN", "T1C1E-1", "T1C-0.300"] {
        assert_eq!(read_xnc(&format!("M48\nMETRIC\n{decl}\n%\nG05\nT1\nX0Y0\nM30\n")).unwrap_err(), format!("tool diameter: {decl}"));
    }
    assert_eq!(read_xnc("M48\nMETRIC\nT1C0.000\n%\nG05\nT1\nX0Y0\nM30\n").unwrap_err(), "invalid tool declaration: T1C0.000");
}

/// Gerber, PTH and NPTH files of one fabrication export share one deterministic `.SameCoordinates`
/// GUID for the resolved export frame; repeating the export keeps the same identifier, while
/// moving the placement origin produces a distinct identifier.
#[test]
fn fabrication_same_coordinates_tracks_resolved_export_frame() {
    use crate::board::definition::CircularNpth;
    let holes =
        [CircularNpth { center: Point { x_nm: 3_000_000, y_nm: 5_000_000 }, diameter_nm: 3_200_000, machining: Vec::new(), finished_hole: None }];
    let mut s = drill_fixture(&holes);
    let extract_ids = |outputs: &[Output]| -> Vec<(String, String)> {
        outputs
            .iter()
            .map(|output| {
                let id = if output.name.ends_with(".gbr") {
                    output
                        .contents
                        .lines()
                        .find_map(|line| line.strip_prefix("%TF.SameCoordinates,")?.strip_suffix("*%"))
                        .unwrap_or_else(|| panic!("{}: missing TF.SameCoordinates", output.name))
                        .to_owned()
                } else if output.name.ends_with(".drl") {
                    let read = read_xnc(&output.contents).unwrap_or_else(|error| panic!("{}: {error}", output.name));
                    let mut values: Vec<_> =
                        read.attributes.iter().filter(|(key, _)| key == "SameCoordinates").map(|(_, fields)| fields.clone()).collect();
                    assert_eq!(values.len(), 1, "{}: expected one SameCoordinates attribute", output.name);
                    let fields = values.pop().unwrap();
                    assert_eq!(fields.len(), 1, "{}: expected one SameCoordinates field", output.name);
                    fields.into_iter().next().unwrap()
                } else {
                    panic!("unexpected fabrication output {}", output.name);
                };
                assert!(uuid::Uuid::parse_str(&id).is_ok(), "{}: invalid GUID {id:?}", output.name);
                (output.name.clone(), id)
            })
            .collect()
    };

    let first = s.export_fabrication(&json!({})).unwrap();
    let repeat = s.export_fabrication(&json!({})).unwrap();
    let first_ids = extract_ids(&first);
    assert!(first_ids.iter().any(|(name, _)| name.ends_with(".gbr")));
    assert!(first_ids.iter().any(|(name, _)| name.ends_with("-PTH.drl")));
    assert!(first_ids.iter().any(|(name, _)| name.ends_with("-NPTH.drl")));
    let first_id = &first_ids[0].1;
    assert!(first_ids.iter().all(|(_, id)| id == first_id), "all files in one export share one frame id: {first_ids:?}");
    assert_eq!(extract_ids(&repeat), first_ids, "same frame gives the same id");
    assert!(file(&first, "-PTH.drl").contains("X11.000000Y-22.000000\n"));

    let board = s.project().unwrap().board_target().unwrap().board;
    s.apply(
        crate::SET_PLACEMENT_ORIGIN,
        &json!({"board":board,"origin":{"kind":"point","x_nm":2_000_000,"y_nm":-2_000_000},"expected_revision":s.revision()}),
    )
    .unwrap();
    let moved = s.export_fabrication(&json!({})).unwrap();
    let moved_ids = extract_ids(&moved);
    let moved_id = &moved_ids[0].1;
    assert!(moved_ids.iter().all(|(_, id)| id == moved_id), "all files in moved export share one frame id: {moved_ids:?}");
    assert_ne!(first_id, moved_id, "moving the placement origin must change the SameCoordinates id");
    assert!(file(&moved, "-PTH.drl").contains("X10.000000Y-22.000000\n"));
}

/// A half-unit diameter rounds up to a nonzero tool; a smaller diameter cannot produce any archive.
#[test]
fn non_plated_drill_rejects_a_diameter_that_rounds_to_zero() {
    use crate::board::definition::CircularNpth;
    let at = Point { x_nm: 3_000_000, y_nm: 5_000_000 };
    let minimum = drill_fixture(&[CircularNpth { center: at, diameter_nm: 500, machining: Vec::new(), finished_hole: None }]);
    let params = json!({});
    let outputs = minimum.export_fabrication(&params).unwrap();
    assert!(file(&outputs, "-NPTH.drl").contains("T1C0.001\n"));
    let too_small = drill_fixture(&[CircularNpth { center: at, diameter_nm: 499, machining: Vec::new(), finished_hole: None }]);
    assert!(matches!(too_small.export_fabrication_archive(&params), Err(CommandError::Unavailable(message))
        if message.contains("499 nm") && message.contains("rounds to zero")));
}

/// Keep the smallest representable plated tool, and reject the next smaller input on export.
#[test]
fn plated_drill_rejects_a_diameter_that_rounds_to_zero() {
    let fixture = |size| {
        aperture_fixture_at(
            &std::array::from_fn::<_, 2, _>(|_| (PadShape::Circle, size, size, 0)),
            0,
            false,
            Point { x_nm: 0, y_nm: 0 },
            Point { x_nm: 30_000_000, y_nm: -25_000_000 },
            Some(0),
            None,
        )
    };
    let params = json!({});
    let archive = fixture(1000).export_fabrication_archive(&params).unwrap();
    let review = review::Package::read(archive.bytes()).unwrap();
    let plated = review.layers.iter().find(|layer| layer.role == review::LayerRole::PlatedDrill).unwrap();
    assert_eq!(plated.tools[0].diameter_nm, 1_000);
    assert!(matches!(fixture(998).export_fabrication_archive(&params), Err(CommandError::Unavailable(message))
        if message.contains("Plated drill diameter 499 nm") && message.contains("rounds to zero")));
}

/// The drill chart lists every tool each written drill file declares, with the size it writes
/// and the number of hits an XNC reader counts under it, in the files' declaration order. A board
/// without non-plated holes writes no non-plated file and gets no non-plated rows.
#[test]
fn drill_chart_counts_equal_the_drill_file_census() {
    use crate::board::definition::CircularNpth;
    let holes = [
        CircularNpth { center: Point { x_nm: 3_000_000, y_nm: 5_000_000 }, diameter_nm: 3_200_000, machining: Vec::new(), finished_hole: None },
        CircularNpth { center: Point { x_nm: -4_000_000, y_nm: 6_000_000 }, diameter_nm: 3_200_000, machining: Vec::new(), finished_hole: None },
        CircularNpth { center: Point { x_nm: 6_000_000, y_nm: -5_000_000 }, diameter_nm: 2_000_000, machining: Vec::new(), finished_hole: None },
    ];
    let plated = [(DrillPlating::Plated, 1, 300_000, "0.300", 1), (DrillPlating::Plated, 2, 1_000_000, "1.000", 2)];
    let non_plated = [(DrillPlating::NonPlated, 1, 2_000_000, "2.000", 1), (DrillPlating::NonPlated, 2, 3_200_000, "3.200", 2)];
    let with_holes: Vec<_> = plated.iter().chain(&non_plated).copied().collect();
    for (holes, expected, drill_files) in [(&holes[..], with_holes, 2), (&[][..], plated.to_vec(), 1)] {
        let mut s = drill_fixture(holes);
        let fabrication = view(&s).fabrication().unwrap();
        let mut census = Vec::new();
        let drills: Vec<_> = fabrication.files.iter().filter(|output| output.name.ends_with(".drl")).collect();
        assert_eq!(drills.len(), drill_files);
        for output in drills {
            let plating = if output.name.ends_with("-NPTH.drl") { DrillPlating::NonPlated } else { DrillPlating::Plated };
            let read = read_xnc(&output.contents).unwrap_or_else(|error| panic!("{}: {error}", output.name));
            for (tool, size) in &read.tools {
                census.push((plating, *tool as usize, size.clone(), read.hits.get(tool).copied().unwrap_or_default()));
            }
        }
        let rows = &fabrication.drill_chart.rows;
        let chart: Vec<_> = rows.iter().map(|row| (row.plating, row.tool, row.size_mm.clone(), row.count)).collect();
        assert_eq!(chart, census, "chart rows equal each drill file's tools and hit counts");
        let expected_rows: Vec<_> = expected
            .iter()
            .map(|&(plating, tool, diameter_nm, size, count)| DrillChartRow {
                plating,
                layers: None,
                tool,
                diameter_nm,
                size_mm: size.into(),
                finished_hole: None,
                count,
            })
            .collect();
        assert_eq!(rows, &expected_rows);
        let revision = s.revision();
        let reported = s.execute(EXPORT_FABRICATION, &json!({})).unwrap();
        assert_eq!(reported["fabrication"]["drill_chart"], json!({ "rows": rows }));
        assert_eq!(s.revision(), revision, "reporting the chart edits nothing");
    }
    let reported = drill_fixture(&holes).execute(EXPORT_FABRICATION, &json!({})).unwrap();
    assert_eq!(
        reported["fabrication"]["drill_chart"]["rows"][2],
        json!({"plating":"non_plated","tool":1,"diameter_nm":2_000_000,"size_mm":"2.000","count":1})
    );
}

/// Hole diameters that differ by less than the 0.001 mm tool resolution, such as a 3.2 mm hole
/// beside one authored in inches or imported with a few nanometres of conversion error, are
/// drilled with one tool. Each drill file declares every written size once, and the drill chart
/// reports one row for it with the size written and every hole it drills.
#[test]
fn diameters_that_round_to_one_tool_size_share_one_tool() {
    use crate::board::definition::CircularNpth;
    let hole = |x_nm, diameter_nm| CircularNpth { center: Point { x_nm, y_nm: 5_000_000 }, diameter_nm, machining: Vec::new(), finished_hole: None };
    // 3_199_500 rounds up to 3.200 like 3_200_499; 3_200_500 is the next tool, 3.201.
    let holes = [hole(-6_000_000, 3_200_000), hole(-2_000_000, 3_199_500), hole(2_000_000, 3_200_499), hole(6_000_000, 3_200_500)];
    let fabrication = view(&drill_fixture(&holes)).fabrication().unwrap();
    let npth = fabrication.files.iter().find(|output| output.name.ends_with("-NPTH.drl")).unwrap();
    let read = read_xnc(&npth.contents).unwrap();
    let declared: Vec<_> = read.tools.iter().map(|(tool, size)| (*tool, size.as_str(), read.hits.get(tool).copied().unwrap_or_default())).collect();
    assert_eq!(declared, [(1, "3.200", 3), (2, "3.201", 1)], "{}", npth.contents);
    let rows: Vec<_> = fabrication.drill_chart.rows.iter().filter(|row| row.plating == DrillPlating::NonPlated).cloned().collect();
    assert_eq!(
        rows,
        [
            DrillChartRow {
                plating: DrillPlating::NonPlated,
                layers: None,
                tool: 1,
                diameter_nm: 3_200_000,
                size_mm: "3.200".into(),
                count: 3,
                finished_hole: None
            },
            DrillChartRow {
                plating: DrillPlating::NonPlated,
                layers: None,
                tool: 2,
                diameter_nm: 3_201_000,
                size_mm: "3.201".into(),
                count: 1,
                finished_hole: None
            },
        ]
    );
}

/// The outline view encloses exactly the profile the outline Gerber draws, in its output frame,
/// and states the overall size to 0.01 mm. A cut-out is a contour but does not widen the box;
/// an open outline line is not the board edge and is left out even when it lies farther out.
#[test]
fn outline_view_dimensions_equal_the_profile_bounding_box() {
    use crate::board::drc::tests::outline_square;
    let mut s = routed_fixture();
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let edge = [(-5_000_000, -5_000_000), (25_004_999, -5_000_000), (31_000_000, 15_000_000), (25_000_000, 35_000_003), (-7_123_456, 20_000_000)]
        .map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    s.apply(crate::ADD_DRAWING, &json!({"layer":layer,"points":edge,"closed":true,"expected_revision":s.revision()})).unwrap();
    outline_square(&mut s, 5, 15, 10);
    let stray = [Point { x_nm: 60_000_000, y_nm: 0 }, Point { x_nm: 70_000_000, y_nm: 0 }];
    s.apply(crate::ADD_DRAWING, &json!({"layer":layer,"points":stray,"closed":false,"expected_revision":s.revision()})).unwrap();
    let board = s.project().unwrap().board_target().unwrap().board;
    s.apply(
        crate::SET_PLACEMENT_ORIGIN,
        &json!({"board":board,"origin":{"kind":"point","x_nm":1_000_003,"y_nm":-2_000_007},"expected_revision":s.revision()}),
    )
    .unwrap();

    let fabrication = view(&s).fabrication().unwrap();
    let outline = fabrication.outline.clone().unwrap();
    // The board's edge as an outline reader sees it: every stroke with the Profile function.
    let read = read_gerber(&fabrication.files, ("-Outline.gbr", "Profile,NP", "Positive"));
    let ends: Vec<Point> =
        read.strokes.iter().filter(|(.., aperture)| aperture.function == Some("Profile")).flat_map(|&(from, to, _)| [from, to]).collect();
    let low = Point { x_nm: ends.iter().map(|p| p.x_nm).min().unwrap(), y_nm: ends.iter().map(|p| p.y_nm).min().unwrap() };
    let high = Point { x_nm: ends.iter().map(|p| p.x_nm).max().unwrap(), y_nm: ends.iter().map(|p| p.y_nm).max().unwrap() };
    assert_eq!((outline.min, outline.max), (low, high), "the view encloses the drawn profile");
    assert_eq!((outline.width_nm, outline.height_nm), (high.x_nm - low.x_nm, high.y_nm - low.y_nm));
    // Board X -7.123456..31 mm and Y -5..35.000003 mm, measured from (1.000003, -2.000007) mm, Y up.
    assert_eq!((low, high), (Point { x_nm: -8_123_459, y_nm: -37_000_010 }, Point { x_nm: 29_999_997, y_nm: 2_999_993 }));
    assert_eq!((outline.width_mm.as_str(), outline.height_mm.as_str()), ("38.12", "40.00"));
    for (written, exact) in [(&outline.width_mm, outline.width_nm), (&outline.height_mm, outline.height_nm)] {
        let (whole, hundredths) = written.split_once('.').unwrap();
        let written_nm = whole.parse::<i64>().unwrap() * 1_000_000 + hundredths.parse::<i64>().unwrap() * 10_000;
        assert_eq!(hundredths.len(), 2);
        assert!((written_nm - exact).abs() <= 5_000, "{written} mm is within 0.01 mm of {exact} nm");
    }
    let frame = fabrication.origin.frame();
    let cut_out = [(5_000_000, 15_000_000), (15_000_000, 15_000_000), (15_000_000, 25_000_000), (5_000_000, 25_000_000)]
        .map(|(x_nm, y_nm)| frame.to_output(Point { x_nm, y_nm }));
    // Contours follow drawing-id order, and fresh drawing ids are random, so compare them as a set.
    let points = |contour: &Vec<Point>| contour.iter().map(|point| (point.x_nm, point.y_nm)).collect::<Vec<_>>();
    let mut contours = outline.contours.clone();
    let mut expected = vec![edge.map(|point| frame.to_output(point)).to_vec(), cut_out.to_vec()];
    contours.sort_by_key(points);
    expected.sort_by_key(points);
    assert_eq!(contours, expected);

    let revision = s.revision();
    let reported = s.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    assert_eq!(reported["fabrication"]["outline"], json!(outline));
    assert_eq!(reported["fabrication"]["outline"]["width_mm"], "38.12");
    assert_eq!(s.revision(), revision, "reporting the outline view edits nothing");
    assert_eq!(view(&s).gerber_part_layers().unwrap().outline, None, "assembly layers draw no board edge");
}

/// Read the JSON actually stored in a captured ZIP.
fn embedded_manifest(capture: &Archive) -> Value {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(capture.bytes())).unwrap();
    serde_json::from_reader(archive.by_name("manifest.json").unwrap()).unwrap()
}

/// The same board gives byte-identical outputs and archives, including rounded pad macros.
/// The sole extra member describes the exact generated bytes in order, not itself or the
/// outer ZIP. All entries have fixed metadata.
#[test]
fn embedded_manifest_matches_every_generated_member() {
    let mut session = routed_fixture();
    outline(&mut session);
    let outputs = session.export_fabrication(&json!({})).unwrap();
    assert!(!read_gerber(&outputs, TOP_COPPER).rounded_flashes.is_empty(), "the archive fixture exercises macros");
    assert_eq!(outputs, session.export_fabrication(&json!({})).unwrap());
    let capture = session.export_fabrication_archive(&json!({})).unwrap();
    let expected_origin = view(&session).placement_origin().unwrap().record().unwrap();
    let mut expected_manifest = Manifest::from_outputs(&outputs, false);
    expected_manifest.origin_record = Some(expected_origin);
    assert_eq!(capture.bytes(), Archive::with_manifest(&outputs, &expected_manifest).unwrap().bytes());
    assert_eq!(capture, session.export_fabrication_archive(&json!({})).unwrap());
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(capture.bytes())).unwrap();
    let names: Vec<_> = archive.file_names().map(|name| name.unwrap().into_owned()).collect();
    assert_eq!(names.iter().filter(|name| name.as_str() == "manifest.json").count(), 1);
    assert!(!outputs.is_empty());
    assert_eq!(archive.len(), outputs.len() + 1);
    let mut records = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        assert_eq!(entry.system(), zip::System::Unix);
        assert_eq!(entry.unix_mode(), Some(0o100644));
        assert_eq!(entry.last_modified(), Some(zip::DateTime::default()));
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        if let Some(output) = outputs.get(index) {
            assert_eq!(entry.name().unwrap(), output.name);
            assert_eq!(bytes, output.contents.as_bytes());
            records.push(json!({"name": output.name, "size_bytes": bytes.len(), "sha256": format!("{:x}", Sha256::digest(&bytes))}));
        } else {
            assert_eq!(entry.name().unwrap(), "manifest.json");
            assert_eq!(bytes.last(), Some(&b'\n'));
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"generator_version": env!("CARGO_PKG_VERSION"), "origin_record": expected_origin, "files": records})
            );
        }
    }
}

/// Byte sizes and digests include multibyte UTF-8 and preserve LF versus CRLF without normalization.
#[test]
fn manifest_counts_bytes_not_characters_or_lines() {
    let outputs = [Output { name: "text.txt".into(), contents: "é\r\nλ\n".into() }];
    let capture = Archive::new(&outputs).unwrap();
    let manifest = embedded_manifest(&capture);
    let record = &manifest["files"][0];
    assert_eq!(record["size_bytes"], 7);
    assert_eq!(record["sha256"], format!("{:x}", Sha256::digest(b"\xc3\xa9\r\n\xce\xbb\n")));
    assert_ne!(record["sha256"], format!("{:x}", Sha256::digest("é\nλ\n".as_bytes())));
}

/// Generic callers cannot shadow the embedded manifest with another file of that name.
#[test]
fn archive_reserves_the_manifest_member_name() {
    for name in ["manifest.json", "MANIFEST.JSON"] {
        let output = Output { name: name.into(), contents: "not the manifest".into() };
        assert!(Archive::new(&[output]).unwrap_err().contains("manifest.json is reserved"));
    }
}

/// The command result and embedded manifest agree. Neither export edits documents, revision or
/// undo/redo; a later edit affects the new capture but not the earlier ZIP or its manifest.
#[test]
fn manifest_is_read_only_and_stays_bound_to_its_capture() {
    use crate::persistence::encode_documents;
    let mut session = routed_fixture();
    outline(&mut session);
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let capture = session.export_fabrication_archive(&json!({})).unwrap();
    let manifest = embedded_manifest(&capture);
    let result = session.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    assert_eq!(result["fabrication"]["manifest"], manifest);
    assert_eq!(result["revision"], revision);
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    let [front, _] = copper_layers(&session)[..] else { panic!("two copper layers") };
    route(&mut session, front, &[Point { x_nm: 1_000_000, y_nm: 20_000_000 }, Point { x_nm: 3_000_000, y_nm: 20_000_000 }]).unwrap();
    let changed = session.export_fabrication_archive(&json!({})).unwrap();
    assert_ne!(capture.bytes(), changed.bytes());
    assert_ne!(manifest["files"], embedded_manifest(&changed)["files"]);
    assert_eq!(embedded_manifest(&capture), manifest);
}

/// The command edits nothing and returns every file through execute.
#[test]
fn export_command_returns_files_without_editing() {
    let mut s = routed_fixture();
    outline(&mut s);
    let revision = s.revision();
    let result = s.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    assert_eq!(result["revision"], revision);
    assert_eq!(s.revision(), revision);
    let files = result["fabrication"]["files"].as_array().unwrap();
    assert!(files.iter().any(|file| file["name"].as_str().unwrap().ends_with("-PTH.drl")));
}

/// Sanitization and case folding cannot merge copper files with each other or the fixed outputs.
/// Names and ZIP bytes remain stable, and fixed file functions keep their conventional names.
#[test]
fn colliding_layer_names_produce_unique_deterministic_archives() {
    for second in ["F_Cu", "f_Cu"] {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":6,"expected_revision":s.revision()})).unwrap();
        let mut setup = s.inspect()["project"]["board"]["setup"].clone();
        let names = ["F.Cu", second, "Mask_Top", "Paste_Top", "Silkscreen_Top", "Outline"];
        let order: Vec<_> = view(&s)
            .setup()
            .unwrap()
            .stackup()
            .strata
            .iter()
            .filter_map(|stratum| if let Stratum::Copper { layer, .. } = stratum { Some(*layer) } else { None })
            .collect();
        assert_eq!(order.len(), names.len());
        for (id, name) in order.into_iter().zip(names) {
            let layer = setup["layers"].as_array_mut().unwrap().iter_mut().find(|layer| layer["id"] == json!(id)).unwrap();
            layer["name"] = json!(name);
        }
        s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
        outline(&mut s);
        let outputs = view(&s).fabrication_outputs().unwrap();
        let unique: BTreeSet<_> = outputs.iter().map(|output| output.name.to_ascii_lowercase()).collect();
        assert_eq!(unique.len(), outputs.len());
        assert!(outputs[0].name.ends_with("-F_Cu.gbr"));
        assert!(outputs[1].name.ends_with("-2.gbr"));
        assert!(outputs[2].name.ends_with("-Mask_Top-2.gbr"));
        assert!(file(&outputs, "-Mask_Top.gbr").contains("%TF.FileFunction,Soldermask,Top*%"));
        assert!(file(&outputs, "-Silkscreen_Top.gbr").contains("%TF.FileFunction,Legend,Top*%"));
        assert!(file(&outputs, "-Outline.gbr").contains("%TF.FileFunction,Profile,NP*%"));
        assert_eq!(outputs, view(&s).fabrication_outputs().unwrap());
        assert_eq!(zip(&outputs).unwrap(), zip(&view(&s).fabrication_outputs().unwrap()).unwrap());
    }
}

/// Footprint graphics are already transformed into board space; export only flips their Y axis.
#[test]
fn translated_rotated_silkscreen_preserves_board_coordinates() {
    let mut s = routed_fixture();
    outline(&mut s);
    let id = view(&s).footprints().next().unwrap().id;
    s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":id,"x_nm":30_000_000,"y_nm":-25_000_000,"rotation":90,"expected_revision":s.revision()}),
    )
    .unwrap();
    let footprint = view(&s).footprints().find(|footprint| footprint.id == id).unwrap();
    assert_eq!(footprint.position, Point { x_nm: 30_000_000, y_nm: -25_000_000 });
    assert_eq!(footprint.rotation, 90);
    let graphic = footprint.graphics.iter().find(|graphic| graphic.purpose == GraphicPurpose::Silkscreen && graphic.points.len() >= 2).unwrap();
    let (from, to) = (graphic.points[0], graphic.points[1]);
    let expected = format!("X{}Y{}D02*\nX{}Y{}D01*", from.x_nm, -from.y_nm, to.x_nm, -to.y_nm);
    let outputs = view(&s).fabrication_outputs().unwrap();
    assert!(file(&outputs, "-Silkscreen_Top.gbr").contains(&expected), "{expected}");
}

/// Both command entry points reject the same invalid targets, parameters and unavailable boards,
/// and refusals retain revision, snapshot and undo/redo availability.
#[test]
fn fabrication_apply_and_execute_share_validation() {
    let mut s = Session::default();
    for phase in 0..3 {
        if phase == 1 {
            s.apply("project.new", &json!({"create_board":true})).unwrap();
        } else if phase == 2 {
            s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        }
        let before = s.inspect();
        for params in [
            json!({}),
            json!({"board":true}),
            json!({"board":uuid::Uuid::from_u128(1)}),
            json!({"recipe":true}),
            json!({"recipe":uuid::Uuid::nil()}),
            json!({"recipe":uuid::Uuid::from_u128(99)}),
        ] {
            let applied = s.apply(EXPORT_FABRICATION, &params).unwrap_err().to_string();
            assert_eq!(s.execute(EXPORT_FABRICATION, &params).unwrap_err().to_string(), applied);
            assert_eq!(s.inspect(), before);
        }
    }
    outline(&mut s);
    let before = s.inspect();
    let board = s.project().unwrap().board_target().unwrap().board;
    let both = json!({
        "board": board,
        "recipe": uuid::Uuid::from_u128(99),
        "configuration": {"board":board,"name":"Prototype","file_stem":"proto","units":"mm","gerber_layers":[],"drill":true}
    });
    let applied = s.apply(EXPORT_FABRICATION, &both).unwrap_err().to_string();
    assert!(applied.contains("not both"), "{applied}");
    assert_eq!(s.execute(EXPORT_FABRICATION, &both).unwrap_err().to_string(), applied);
    assert_eq!(s.export_fabrication_archive(&both).unwrap_err().to_string(), applied);
    assert_eq!(s.inspect(), before);
    assert_eq!(s.apply(EXPORT_FABRICATION, &json!({})).unwrap(), s.revision());
    let exported = s.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    assert!(!exported["fabrication"]["files"].as_array().unwrap().is_empty());
    let recipe_neutral = json!({"recipe":uuid::Uuid::from_u128(99),"neutral_net_names":true});
    let applied_err = s.apply(EXPORT_FABRICATION, &recipe_neutral).unwrap_err();
    assert!(matches!(applied_err, CommandError::InvalidParams(_)), "{applied_err}");
    assert!(applied_err.to_string().contains("neutral_net_names is not supported when running a saved output recipe"), "{applied_err}");
    assert_eq!(s.execute(EXPORT_FABRICATION, &recipe_neutral).unwrap_err().to_string(), applied_err.to_string());
    assert_eq!(exported["fabrication"]["drill_census"]["matched"], true);
    assert_eq!(s.inspect(), before);
}

mod archive_reply;
mod connectivity;
mod span_drills;
mod test_netlist;
pub(super) mod zone_pours;

/// The GUI ZIP, MCP reply and review pane agree about which files a recipe generated.
#[test]
fn configured_fabrication_captures_only_selected_files_from_the_requested_origin() {
    let mut session = routed_fixture();
    outline(&mut session);
    let board = session.project().unwrap().board_target().unwrap().board;
    let layers = view(&session).layers();
    let top = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front)).unwrap().id;
    let mask = layers.iter().find(|layer| layer.purpose == LayerPurpose::Mask && layer.side == Some(Side::Back)).unwrap().id;
    let configuration = json!({
        "board": board, "name": "Prototype", "file_stem": "proto", "units": "mm",
        "gerber_layers": [mask, top], "drill": false,
        "origin": {"kind":"point","x_nm":1_000_000,"y_nm":-2_000_000}
    });
    let params = json!({"board": board, "configuration": configuration});
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let capture = session.export_fabrication_archive(&params).unwrap();
    let report = session.execute(EXPORT_FABRICATION, &params).unwrap();
    let fabrication = &report["fabrication"];
    assert_eq!(fabrication["origin"]["source"], json!({"kind":"output_setup"}));
    assert_eq!(fabrication["origin"]["at"], json!({"x_nm":1_000_000,"y_nm":-2_000_000}));
    assert_eq!(fabrication["drill_chart"], json!({"rows":[]}));
    assert!(fabrication["drill_census"].is_null());
    assert!(fabrication["outline"].is_null());
    assert_eq!(
        fabrication["files"].as_array().unwrap().iter().map(|file| file["name"].as_str().unwrap()).collect::<Vec<_>>(),
        ["proto-Top.gbr", "proto-Mask_Bottom.gbr"]
    );
    assert_eq!(embedded_manifest(&capture), fabrication["manifest"]);
    let package = review::Package::read(capture.bytes()).unwrap();
    assert!(package.selected_outputs);
    assert!(package.findings.is_empty(), "{:?}", package.findings);
    assert_eq!(package.layers.len(), 2);
    assert_eq!(session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&session.snapshot().unwrap(), &before));
    assert_eq!(capture, session.export_fabrication_archive(&params).unwrap());

    let mut drill_only = params.clone();
    drill_only["configuration"]["gerber_layers"] = json!([]);
    drill_only["configuration"]["drill"] = json!(true);
    let report = session.execute(EXPORT_FABRICATION, &drill_only).unwrap();
    assert_eq!(report["fabrication"]["files"][0]["name"], "proto-PTH.drl");
    assert_eq!(report["fabrication"]["files"].as_array().unwrap().len(), 1);
    assert_eq!(report["fabrication"]["drill_census"]["matched"], true);
    assert_eq!(report["fabrication"]["drill_census"]["mismatches"], json!([]));

    let mut bad = params.clone();
    bad["configuration"]["gerber_layers"] = json!([Uuid::from_u128(42)]);
    assert!(session.execute(EXPORT_FABRICATION, &bad).unwrap_err().to_string().contains("Gerber layer"));
    bad["configuration"] = params["configuration"].clone();
    bad["configuration"]["units"] = json!("in");
    assert!(session.export_fabrication_archive(&bad).unwrap_err().to_string().contains("millimeters"));
    assert_eq!(session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&session.snapshot().unwrap(), &before));
}

/// A metric recipe selecting every supported Gerber layer and the drill files of one board.
fn full_recipe(s: &Session, stem: &str) -> Value {
    json!({"board": s.project().unwrap().board_target().unwrap().board, "name":"Kit", "file_stem": stem, "units":"mm",
        "gerber_layers": view(s).layers().iter().filter(|layer| supports_gerber_layer(layer)).map(|layer| layer.id).collect::<Vec<_>>(),
        "drill": true})
}

/// A recipe that selects assembly layers adds one Gerber X3 file per populated side after the
/// drill files. They take the recipe's stem and origin, so the main flash, pin flashes and
/// outlines read back in the frame of the copper and drill files, and the manifest lists them.
#[test]
fn configured_fabrication_appends_registered_x3_assembly_layers() {
    use crate::{
        authoring::{Action, Primitive},
        board::definition::Artwork,
        library_graphics::{Fill, Geometry, Graphic},
    };
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let mut s = decorated_aperture_fixture(
        &std::array::from_fn::<_, 2, _>(|_| (PadShape::Circle, 800_000, 800_000, 0)),
        (0, true),
        (p(0, 0), p(2_000_000, 0)),
        p(31_000_001, -21_000_003),
        None,
        None,
        |editor| {
            for (purpose, geometry) in [
                (GraphicPurpose::Fabrication, Geometry::Rectangle { min: p(-600_000, -400_000), max: p(600_000, 400_000) }),
                (GraphicPurpose::Courtyard, Geometry::Circle { center: p(0, 0), radius_nm: 1_000_000 }),
            ] {
                let artwork = Artwork::new(purpose, Graphic { geometry, stroke_nm: 150_000, fill: Fill::None });
                editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Artwork { artwork } }).unwrap();
            }
        },
    );
    let fitted = add_assembly_resistor(&mut s, 10_000_000, p(7_000_000, 9_000_000), 270);
    let optional = add_assembly_resistor(&mut s, 20_000_000, p(12_000_000, 16_000_000), 90);
    let fields = |s: &mut Session, symbol: &str, reference: &str, do_not_populate: bool| {
        use crate::schematic::fields::{Attributes, Metadata};
        let metadata = Metadata { attributes: Attributes { do_not_populate, ..Attributes::default() }, ..Metadata::default() };
        s.apply(
            crate::SET_SYMBOL_FIELDS,
            &json!({"symbol":symbol,"reference":reference,"value":"R","metadata":metadata,"expected_revision":s.revision()}),
        )
        .unwrap();
    };
    fields(&mut s, &fitted, "R2", false);
    fields(&mut s, &optional, "R3", true);
    let copper: Vec<_> = view(&s).layers().iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect();
    let mut configuration = full_recipe(&s, "kit");
    configuration["gerber_layers"] = json!(copper);
    configuration["origin"] = json!({"kind":"point","x_nm":8_000_000,"y_nm":10_000_001});
    let bare = s.export_fabrication(&json!({"configuration": configuration})).unwrap();
    assert_eq!(bare.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["kit-Top.gbr", "kit-Bottom.gbr", "kit-PTH.drl"]);

    let mut selected = json!({"configuration": configuration});
    selected["configuration"]["assembly_layers"] = json!(true);
    let (revision, snapshot) = (s.revision(), s.snapshot().unwrap());
    let capture = s.export_fabrication_archive(&selected).unwrap();
    let files = s.export_fabrication(&selected).unwrap();
    let names: Vec<_> = files.iter().map(|file| file.name.as_str()).collect();
    assert_eq!(names, ["kit-Top.gbr", "kit-Bottom.gbr", "kit-PTH.drl", "kit-Assembly_Top.gbr", "kit-Assembly_Bottom.gbr"]);
    assert_eq!(&files[..3], bare.as_slice(), "assembly layers leave the bare-board members unchanged");
    let id = files[0].contents.lines().find_map(|line| line.strip_prefix("%TF.SameCoordinates,")).unwrap().trim_end_matches("*%");
    assert!(files.iter().filter(|file| file.name.ends_with(".gbr")).all(|file| file.contents.contains(&format!("%TF.SameCoordinates,{id}*%"))));
    assert!(files[2].contents.contains(&format!("TF.SameCoordinates,{id}")));
    let [.., top, bottom] = files.as_slice() else { panic!("Expected two assembly layers") };
    assert!(top.contents.contains("%TF.FileFunction,Component,L1,Top*%"));
    assert!(bottom.contents.contains("%TF.FileFunction,Component,L2,Bot*%"));
    // Board (7, 9) is written as (-1, 1.000001) from the recipe origin, and the DNP part is absent.
    assert!(top.contents.contains("%TO.C,R2*%\n") && top.contents.contains("X-1000000Y1000001D03*"));
    assert!(!top.contents.contains("R3"));
    // Pin 1 of the bottom part flashes where its land flashes in the bottom copper file.
    assert!(bottom.contents.contains("%TO.P,R1,1*%\nX23000001Y31000004D03*"));
    assert!(bottom.contents.contains("G75*\nG03*\n"), "the circular courtyard stays one arc");
    let manifest = embedded_manifest(&capture);
    assert_eq!(manifest["files"].as_array().unwrap().len(), 5);
    assert_eq!(manifest["selected_outputs"], true);
    let package = review::Package::read(capture.bytes()).unwrap();
    let roles = |package: &review::Package| {
        package.layers.iter().map(|layer| serde_json::to_value(layer.role).unwrap().as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(roles(&package), ["top_copper", "bottom_copper", "plated_drill", "top_assembly", "bottom_assembly"]);
    let at = p(23_000_001, 31_000_004);
    let flash = |layer: &review::Layer, at: Point, diameter_nm: i64| {
        layer
            .marks
            .iter()
            .any(|mark| matches!(mark, review::Mark::Stroke { ends, diameter_nm: d } if *d == diameter_nm && ends[0] == at && ends[1] == at))
    };
    let (copper, assembly) = (&package.layers[1], &package.layers[4]);
    assert!(flash(copper, at, 800_000), "the land flashes in the assembly frame");
    // Pin 1 is the key-pin diamond on that land; pin 2 is an ordinary flash on its own land.
    let key = assembly.marks.iter().find_map(|mark| match mark {
        review::Mark::Polygon(vertices) if vertices.len() == 4 => Some(mark.bounds()),
        _ => None,
    });
    assert_eq!(key, Some([p(at.x_nm - 180_000, at.y_nm - 180_000), p(at.x_nm + 180_000, at.y_nm + 180_000)]));
    assert!(flash(assembly, p(at.x_nm - 2_000_000, at.y_nm), 100_000));
    let chords: Vec<_> = assembly
        .marks
        .iter()
        .filter_map(|mark| match mark {
            review::Mark::Stroke { ends, diameter_nm: 100_000 } if ends[0] != ends[1] => Some(*ends),
            _ => None,
        })
        .collect();
    let on_circle = |end: Point| (((end.x_nm - at.x_nm) as f64).hypot((end.y_nm - at.y_nm) as f64) - 1_000_000.).abs() < 2_000.;
    assert!(chords.iter().filter(|ends| on_circle(ends[0]) && on_circle(ends[1])).count() > 20, "the circular courtyard becomes chords");
    assert!(chords.iter().flatten().any(|end| *end == p(at.x_nm - 600_000, at.y_nm - 400_000)), "the body outline keeps its corners");
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
}

/// Empty sides have no file and a board without placed parts adds nothing; the bare-board
/// members stay byte-identical either way.
#[test]
fn configured_assembly_layers_omit_empty_sides() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    outline(&mut s);
    let mut configuration = full_recipe(&s, "kit");
    configuration["assembly_layers"] = json!(true);
    let bare = s.export_fabrication(&json!({"configuration": configuration})).unwrap();
    assert!(!bare.is_empty() && bare.iter().all(|file| !file.name.contains("Assembly")));
    let package = review::Package::read(s.export_fabrication_archive(&json!({"configuration": configuration})).unwrap().bytes()).unwrap();
    assert!(package.layers.iter().all(|layer| !layer.name.contains("Assembly")));
    add_assembly_resistor(&mut s, 0, Point { x_nm: 5_000_000, y_nm: 5_000_000 }, 0);
    let files = s.export_fabrication(&json!({"configuration": configuration})).unwrap();
    configuration.as_object_mut().unwrap().remove("assembly_layers");
    let plain = s.export_fabrication(&json!({"configuration": configuration})).unwrap();
    assert_eq!(files.len(), plain.len() + 1);
    assert_eq!(files.last().unwrap().name, "kit-Assembly_Top.gbr");
    assert_eq!(files[..plain.len()], plain[..]);
}

/// Without the switch, or with it off, a configured export is byte-identical and carries no
/// assembly file; the switch adds files and changes nothing else.
#[test]
fn assembly_layers_change_only_the_package_that_selects_them() {
    let mut s = routed_fixture();
    outline(&mut s);
    let configuration = full_recipe(&s, "kit");
    let plain = s.export_fabrication(&json!({"configuration": configuration})).unwrap();
    assert!(plain.iter().all(|file| !file.name.contains("Assembly")));
    let mut off = configuration.clone();
    off["assembly_layers"] = json!(false);
    assert_eq!(plain, s.export_fabrication(&json!({"configuration": off})).unwrap());
    assert!(s.export_fabrication(&json!({})).unwrap().iter().all(|file| !file.name.contains("Assembly")));
    let mut on = configuration;
    on["assembly_layers"] = json!(true);
    let with = s.export_fabrication(&json!({"configuration": on})).unwrap();
    assert!(with.len() > plain.len());
    let kept: Vec<_> = with.iter().filter(|file| !file.name.contains("Assembly")).cloned().collect();
    assert_eq!(kept, plain);
}

/// Assembly layers that cannot be generated fail the configured package before it is
/// published, while the same recipe without the switch still exports the bare-board files.
#[test]
fn unresolvable_assembly_layers_fail_the_whole_configured_package() {
    use crate::schematic::fields::Metadata;
    let mut s = routed_fixture();
    outline(&mut s);
    let project = s.project().unwrap();
    let [first, second, ..] = &project.symbols[..] else { panic!("Expected at least two symbols") };
    let (first, second) = (first.id(), second.id());
    let placed_parts: Vec<_> = view(&s).footprints().collect();
    let [retained, ..] = placed_parts.as_slice() else { panic!("Expected a footprint") };
    let at = retained.position;
    let retained = retained.id.clone();
    s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":retained,"x_nm":at.x_nm,"y_nm":at.y_nm,
            "rotation":0,"side":"back","expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::DELETE_SYMBOL, &json!({"symbol":first,"expected_revision":s.revision()})).unwrap();
    s.apply(
        crate::SET_SYMBOL_FIELDS,
        &json!({"symbol":second,"reference":"R1","value":"R","metadata":Metadata::default(),"expected_revision":s.revision()}),
    )
    .unwrap();
    let (revision, snapshot) = (s.revision(), s.snapshot().unwrap());
    let mut on = full_recipe(&s, "kit");
    on["assembly_layers"] = json!(true);
    let error = s.export_fabrication_archive(&json!({"configuration": on})).unwrap_err().to_string();
    assert!(error.contains("Duplicate Gerber reference"), "{error}");
    assert!(s.export_fabrication(&json!({"configuration": on})).is_err());
    let plain = s.export_fabrication(&json!({"configuration": full_recipe(&s, "kit")})).unwrap();
    assert!(plain.iter().all(|file| !file.name.contains("Assembly")));
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
}

/// A populated placement without a resolved footprint definition, such as the legacy two-pad
/// marker, would give its layer a main flash without pins or an outline. A configured package
/// that selects assembly layers is refused and names the reference; the bare-board files of the
/// same board and the standalone render are unchanged.
#[test]
fn configured_assembly_layers_refuse_a_placed_component_without_a_definition() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    outline(&mut s);
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let symbol = s.project().unwrap().symbols.last().unwrap().id();
    let reference = s.project().unwrap().components().next().unwrap().reference().to_owned();
    s.apply(
        crate::PLACE_FOOTPRINT,
        &json!({"symbol":symbol,"x_nm":5_000_000,"y_nm":5_000_000,"definition":crate::board::FOOTPRINT_DEFINITION,
            "pin_1_pad":1,"expected_revision":s.revision()}),
    )
    .unwrap();
    assert_eq!(view(&s).gerber_part_layers().unwrap().files.len(), 1, "the standalone render still writes the main flash");
    let (revision, snapshot) = (s.revision(), s.snapshot().unwrap());
    let mut on = full_recipe(&s, "kit");
    on["assembly_layers"] = json!(true);
    let error = s.export_fabrication_archive(&json!({"configuration": on})).unwrap_err().to_string();
    assert!(error.contains(&reference) && error.contains("footprint definition"), "{error}");
    assert!(s.export_fabrication(&json!({"configuration": on})).is_err());
    let plain = s.export_fabrication(&json!({"configuration": full_recipe(&s, "kit")})).unwrap();
    assert!(plain.iter().all(|file| !file.name.contains("Assembly")));
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
}

/// Manufacturing parses a whole package under one shared mark budget. A configured package that
/// selects assembly layers is read back through that reader before anything is returned, so one
/// it could not open is refused; the bare-board files of the same board export as before.
#[test]
fn configured_assembly_layers_refuse_a_package_beyond_the_review_budget() {
    use crate::{
        authoring::{Action, Primitive},
        board::definition::Artwork,
        library_graphics::{Fill, Geometry, Graphic},
    };
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    // 250 courtyards of radius 11 mm flatten to about 233 chords each, about 58,000 marks a part.
    let mut s = decorated_aperture_fixture(
        &std::array::from_fn::<_, 2, _>(|_| (PadShape::Circle, 800_000, 800_000, 0)),
        (0, false),
        (p(0, 0), p(2_000_000, 0)),
        p(31_000_001, -21_000_003),
        None,
        None,
        |editor| {
            for index in 0..250_i64 {
                // Centers stay inside the 100 mm artwork bound of a footprint.
                let center = p((index % 17 - 8) * 9_000_000, (index / 17 - 7) * 9_000_000);
                let artwork = Artwork::new(
                    GraphicPurpose::Courtyard,
                    Graphic { geometry: Geometry::Circle { center, radius_nm: 11_000_000 }, stroke_nm: 150_000, fill: Fill::None },
                );
                editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Artwork { artwork } }).unwrap();
            }
        },
    );
    let definition = s.project().unwrap().board.definition_for(s.project().unwrap().board.footprints().first().unwrap()).unwrap();
    let (library, id, revision_id) = (definition.library.clone(), definition.id.clone(), definition.revision);
    for index in 0..18 {
        s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let part = s.project().unwrap().components().last().unwrap().id();
        s.apply(
            crate::ASSIGN_FOOTPRINT,
            &json!({"component":part,"library":library,"definition":id,"definition_revision":revision_id,
                "mapping":{"1":"1","2":"2"},"expected_revision":s.revision()}),
        )
        .unwrap();
        let at = p(5_000_000 + (index % 6) * 3_000_000, 5_000_000 + (index / 6) * 10_000_000);
        s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":part,"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()})).unwrap();
    }
    let plain = s.export_fabrication(&json!({"configuration": full_recipe(&s, "kit")})).unwrap();
    assert!(plain.iter().all(|file| !file.name.contains("Assembly")));
    let (revision, snapshot) = (s.revision(), s.snapshot().unwrap());
    let mut on = full_recipe(&s, "kit");
    on["assembly_layers"] = json!(true);
    let error = s.export_fabrication_archive(&json!({"configuration": on})).unwrap_err().to_string();
    assert!(error.contains("exceeds the review limit"), "{error}");
    assert!(s.export_fabrication(&json!({"configuration": on})).is_err());
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));

    // A saved recipe with assembly_layers applies the same review gate on every entry point.
    const RECIPE: Uuid = Uuid::from_u128(0x5257);
    s.apply(crate::board::output_recipe::SET_OUTPUT_RECIPE, &json!({"recipe": RECIPE, "expected_revision": s.revision(), "content": on})).unwrap();
    let (saved_revision, saved_snapshot) = (s.revision(), s.snapshot().unwrap());
    let recipe_error = s.export_fabrication_archive(&json!({"recipe": RECIPE})).unwrap_err().to_string();
    assert!(recipe_error.contains("exceeds the review limit"), "{recipe_error}");
    assert!(s.export_fabrication(&json!({"recipe": RECIPE})).unwrap_err().to_string().contains("exceeds the review limit"));
    assert!(s.execute(EXPORT_FABRICATION, &json!({"recipe": RECIPE})).unwrap_err().to_string().contains("exceeds the review limit"));
    assert!(s.capture_fabrication_run(RECIPE, saved_revision, None).unwrap().generate().unwrap_err().contains("exceeds the review limit"));
    assert_eq!(s.revision(), saved_revision);
    assert!(std::sync::Arc::ptr_eq(&saved_snapshot, &s.snapshot().unwrap()));
}

/// A configured export with assembly layers builds its package once: the ZIP the Manufacturing
/// reader accepts is the archive the caller saves, with the configured selection marker. Without
/// the switch the archive is the same configured ZIP as before, and the default export is unchanged.
#[test]
fn configured_archive_is_built_once_and_reviewed_as_saved() {
    let mut s = routed_fixture();
    outline(&mut s);
    let mut on = full_recipe(&s, "kit");
    on["assembly_layers"] = json!(true);
    let before = archive_builds();
    let capture = s.export_fabrication_archive(&json!({"configuration": on})).unwrap();
    assert_eq!(archive_builds() - before, 1, "the reviewed archive is the one returned, not a second compression");
    let package = review::Package::read(capture.bytes()).unwrap();
    assert!(package.selected_outputs);
    assert_eq!(embedded_manifest(&capture)["selected_outputs"], true);
    assert!(package.layers.iter().any(|layer| layer.role == review::LayerRole::TopAssembly));
    // The file-only paths refuse the same way and also build the package once each.
    s.export_fabrication(&json!({"configuration": on})).unwrap();
    s.execute(EXPORT_FABRICATION, &json!({"configuration": on})).unwrap();
    assert_eq!(archive_builds() - before, 3);
    // Without the switch, the archive is the configured ZIP exactly as before.
    let configuration = full_recipe(&s, "kit");
    let files = s.export_fabrication(&json!({"configuration": configuration})).unwrap();
    let plain = s.export_fabrication_archive(&json!({"configuration": configuration})).unwrap();
    assert_eq!(archive_builds() - before, 4);
    let expected_origin = view(&s).placement_origin().unwrap().record().unwrap();
    let mut expected_plain = Manifest::from_outputs(&files, true);
    expected_plain.origin_record = Some(expected_origin);
    assert_eq!(plain.bytes(), Archive::with_manifest(&files, &expected_plain).unwrap().bytes());
    assert!(!review::Package::read(plain.bytes()).unwrap().layers.iter().any(|layer| layer.name.contains("Assembly")));
    // The default export carries the same manifest and deterministic bytes.
    let default_files = s.export_fabrication(&json!({})).unwrap();
    let mut expected_default = Manifest::from_outputs(&default_files, false);
    expected_default.origin_record = Some(expected_origin);
    assert_eq!(s.export_fabrication_archive(&json!({})).unwrap().bytes(), Archive::with_manifest(&default_files, &expected_default).unwrap().bytes());
}

/// A saved output recipe with assembly layers stamps `.CreationDate` and `.ProjectId` onto its
/// Gerber X3 assembly layers alongside the bare-board Gerbers, builds and reviews its ZIP once,
/// and works both with bare-board Gerber layers and with drill-plus-assembly selections.
#[test]
fn saved_recipe_with_assembly_layers_stamps_provenance_and_builds_archive_once() {
    const RECIPE: Uuid = Uuid::from_u128(0x5258);
    fn same_coordinates(text: &str) -> &str {
        text.lines().find(|line| line.starts_with("%TF.SameCoordinates,")).unwrap()
    }
    let mut s = routed_fixture();
    outline(&mut s);
    let mut on = full_recipe(&s, "kit");
    on["assembly_layers"] = json!(true);
    s.apply(crate::board::output_recipe::SET_OUTPUT_RECIPE, &json!({"recipe": RECIPE, "expected_revision": s.revision(), "content": on})).unwrap();

    let before = archive_builds();
    let capture = s.export_fabrication_archive(&json!({"recipe": RECIPE})).unwrap();
    assert_eq!(archive_builds() - before, 1, "the reviewed recipe archive is returned without recompressing");
    let package = review::Package::read(capture.bytes()).unwrap();
    assert!(package.selected_outputs);
    assert_eq!(embedded_manifest(&capture)["selected_outputs"], true);
    assert!(package.layers.iter().any(|layer| layer.role == review::LayerRole::TopAssembly));

    let files = s.export_fabrication(&json!({"recipe": RECIPE})).unwrap();
    let report = s.execute(EXPORT_FABRICATION, &json!({"recipe": RECIPE})).unwrap()["fabrication"].clone();
    assert_eq!(archive_builds() - before, 3);
    let assembly = files.iter().find(|file| file.name == "kit-Assembly_Top.gbr").unwrap();
    let copper = files.iter().find(|file| file.name.ends_with(".gbr") && !file.name.contains("Assembly")).unwrap();
    assert_eq!(same_coordinates(&assembly.contents), same_coordinates(&copper.contents));
    let project_id =
        format!("%TF.ProjectId,{},{},{}*%", s.project().unwrap().name, view(&s).target.project, report["run"]["source_revision"].as_str().unwrap());
    assert!(assembly.contents.contains("%TF.CreationDate,"));
    assert!(assembly.contents.contains(&project_id));

    // Drill + assembly layers (no bare-board Gerbers) still stamps provenance on X3 assembly Gerbers.
    let mut drill_assembly = on;
    drill_assembly["gerber_layers"] = json!([]);
    s.apply(crate::board::output_recipe::SET_OUTPUT_RECIPE, &json!({"recipe": RECIPE, "expected_revision": s.revision(), "content": drill_assembly}))
        .unwrap();
    let before_drill = archive_builds();
    let drill_archive = s.export_fabrication_archive(&json!({"recipe": RECIPE})).unwrap();
    assert_eq!(archive_builds() - before_drill, 1);
    let drill_package = review::Package::read(drill_archive.bytes()).unwrap();
    assert!(drill_package.selected_outputs);
    assert!(drill_package.layers.iter().any(|layer| layer.role == review::LayerRole::TopAssembly));
    let drill_files = s.export_fabrication(&json!({"recipe": RECIPE})).unwrap();
    let drill_report = s.execute(EXPORT_FABRICATION, &json!({"recipe": RECIPE})).unwrap()["fabrication"].clone();
    let drill_assembly_file = drill_files.iter().find(|file| file.name == "kit-Assembly_Top.gbr").unwrap();
    let drill_project_id = format!(
        "%TF.ProjectId,{},{},{}*%",
        s.project().unwrap().name,
        view(&s).target.project,
        drill_report["run"]["source_revision"].as_str().unwrap()
    );
    assert!(drill_assembly_file.contents.contains("%TF.CreationDate,"));
    assert!(drill_assembly_file.contents.contains(&drill_project_id));
}

/// A saved output recipe with assembly layers refuses a populated placement without a footprint
/// definition across every entry point without mutating the session or revision.
#[test]
fn saved_recipe_with_assembly_layers_refuses_missing_definition() {
    const RECIPE: Uuid = Uuid::from_u128(0x5259);
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    outline(&mut s);
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let symbol = s.project().unwrap().symbols.last().unwrap().id();
    let reference = s.project().unwrap().components().next().unwrap().reference().to_owned();
    s.apply(
        crate::PLACE_FOOTPRINT,
        &json!({"symbol":symbol,"x_nm":5_000_000,"y_nm":5_000_000,"definition":crate::board::FOOTPRINT_DEFINITION,
            "pin_1_pad":1,"expected_revision":s.revision()}),
    )
    .unwrap();
    let mut on = full_recipe(&s, "kit");
    on["assembly_layers"] = json!(true);
    s.apply(crate::board::output_recipe::SET_OUTPUT_RECIPE, &json!({"recipe": RECIPE, "expected_revision": s.revision(), "content": on})).unwrap();
    let (revision, snapshot) = (s.revision(), s.snapshot().unwrap());
    for error in [
        s.export_fabrication_archive(&json!({"recipe": RECIPE})).unwrap_err().to_string(),
        s.export_fabrication(&json!({"recipe": RECIPE})).unwrap_err().to_string(),
        s.execute(EXPORT_FABRICATION, &json!({"recipe": RECIPE})).unwrap_err().to_string(),
        s.capture_fabrication_run(RECIPE, revision, None).unwrap().generate().unwrap_err(),
    ] {
        assert!(error.contains(&reference) && error.contains("footprint definition"), "{error}");
    }
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
}

/// Ucamco Gerber 2026.05 §§3.4.3–4 and 5.6.8: delimiters in one ProjectId field
/// cannot split the field or terminate the attribute.
#[test]
fn gerber_snapshot_attributes_escape_fields() {
    let guid = "698c64ee-a831-4c7d-b68b-02ffa2e94ed0".parse().unwrap();
    let header = file_attributes::snapshot_header("Capture, 50%*\\ café", guid, "2024-02-29T12:00:00Z", "release, A").unwrap();
    assert_eq!(
        header,
        concat!(
            "%TF.CreationDate,2024-02-29T12:00:00Z*%\n",
            "%TF.ProjectId,Capture\\u002C 50\\u0025\\u002A\\u005C café,698c64ee-a831-4c7d-b68b-02ffa2e94ed0,release\\u002C A*%\n"
        )
    );
}

/// A capture uses a valid full date and a nonempty revision, never a fallback.
#[test]
fn gerber_snapshot_attributes_refuse_invalid_capture_metadata() {
    let guid = "698c64ee-a831-4c7d-b68b-02ffa2e94ed0".parse().unwrap();
    let export = |date, revision| file_attributes::snapshot_header("Capture", guid, date, revision);
    assert!(export("2024-02-29T23:59:59Z", "r1").is_ok());
    for invalid in [
        "2023-02-29T23:59:59Z",
        "2024-02-30T23:59:59Z",
        "2024-02-29T24:00:00Z",
        "2024-02-29T12:60:00Z",
        "2024-02-29T12:00:60Z",
        "2024-02-29T12:00:00+",
        "2024-02-29T12:00:00Z*%",
    ] {
        assert!(export(invalid, "r1").unwrap_err().contains("capture time"));
    }
    assert!(export("2024-02-29T23:59:59Z", " ").unwrap_err().contains("project revision"));

    // Ucamco 2026.05 §5.6.8: RFC 4122 permits v1 and v4 in this attribute, not nil or v5.
    let header = |id: &str| file_attributes::snapshot_header("Capture", id.parse().unwrap(), "2024-02-29T23:59:59Z", "r1");
    for valid in ["698c64ee-a831-1c7d-b68b-02ffa2e94ed0", "698c64ee-a831-4c7d-b68b-02ffa2e94ed0"] {
        assert!(header(valid).is_ok());
    }
    for invalid in ["00000000-0000-0000-0000-000000000000", "698c64ee-a831-5c7d-b68b-02ffa2e94ed0", "698c64ee-a831-4c7d-e68b-02ffa2e94ed0"] {
        assert!(header(invalid).unwrap_err().contains("Gerber project ID"));
    }
}

/// A recipe's drill setting governs both drill files: enabled, a placed non-plated hole adds the
/// NPTH file after the plated one, byte-identical to the default export; disabled, the
/// recipe writes neither drill file. The drill chart follows the delivered files, and the
/// report and ZIP each list hashes of their own bytes.
#[test]
fn recipe_drill_setting_covers_the_non_plated_drill_file() {
    use crate::board::definition::CircularNpth;
    const RECIPE: Uuid = Uuid::from_u128(0x5256);
    let holes =
        [CircularNpth { center: Point { x_nm: 3_000_000, y_nm: 5_000_000 }, diameter_nm: 3_200_000, machining: Vec::new(), finished_hole: None }];
    let mut session = drill_fixture(&holes);
    let board = view(&session);
    let copper = board.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
    let target = board.target.board;
    let default = session.export_fabrication(&json!({})).unwrap();
    let default_report = session.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    let set = |session: &mut Session, drill: bool| {
        let content = json!({"board":target,"name":"Holes","units":"mm","file_stem":"holes","gerber_layers":[copper],"drill":drill});
        session
            .apply(crate::board::output_recipe::SET_OUTPUT_RECIPE, &json!({"recipe":RECIPE,"expected_revision":session.revision(),"content":content}))
            .unwrap();
    };
    let drill_names = |files: &Value| -> Vec<String> {
        files.as_array().unwrap().iter().filter_map(|file| file["name"].as_str()).filter(|name| name.ends_with(".drl")).map(str::to_owned).collect()
    };

    set(&mut session, true);
    let report = session.execute(EXPORT_FABRICATION, &json!({"recipe":RECIPE})).unwrap()["fabrication"].clone();
    assert_eq!(drill_names(&report["files"]), ["holes-PTH.drl", "holes-NPTH.drl"]);
    assert_eq!(drill_names(&report["manifest"]["files"]), ["holes-PTH.drl", "holes-NPTH.drl"]);
    assert_eq!(report["drill_chart"], default_report["fabrication"]["drill_chart"]);
    assert_eq!(report["drill_census"]["matched"], true);
    assert_eq!(report["drill_census"], report["run"]["drill_census"]);
    assert!(!report["drill_chart"]["rows"].as_array().is_none_or(Vec::is_empty));
    assert!(report["outline"].is_null());
    let files = report["files"].as_array().unwrap();
    assert_eq!(files.iter().filter(|file| file["name"].as_str().unwrap().ends_with(".gbr")).count(), 1);
    let npth = files.iter().find(|file| file["name"] == "holes-NPTH.drl").unwrap()["contents"].as_str().unwrap();
    assert_eq!(npth, file(&default, "-NPTH.drl"), "the recipe reuses the default non-plated drill writer and origin");
    let archive = session.export_fabrication_archive(&json!({"recipe":RECIPE})).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive.bytes())).unwrap();
    assert_eq!(zip.len(), files.len() + 1);
    let member =
        |name: &str, contents: &str| json!({"name":name,"size_bytes":contents.len(),"sha256":format!("{:x}", Sha256::digest(contents.as_bytes()))});
    let expected_origin = view(&session).placement_origin().unwrap().record().unwrap();
    let manifest = |files: Vec<Value>| json!({"generator_version":env!("CARGO_PKG_VERSION"),"selected_outputs":true,"origin_record":expected_origin,"files":files});
    let (mut reported_members, mut archived_members) = (Vec::new(), Vec::new());
    for (index, file) in files.iter().enumerate() {
        let name = file["name"].as_str().unwrap();
        let contents = file["contents"].as_str().unwrap();
        let mut entry = zip.by_index(index).unwrap();
        assert_eq!(entry.name().unwrap(), name);
        let mut archived = String::new();
        entry.read_to_string(&mut archived).unwrap();
        reported_members.push(member(name, contents));
        archived_members.push(member(name, &archived));
        if name.ends_with(".gbr") {
            // These exports capture separately. Allow only the CreationDate value to differ.
            let date = report["run"]["captured_at_utc"].as_str().unwrap();
            let header = format!("%TF.CreationDate,{date}*%\n");
            let (before, after) = contents.split_once(header.as_str()).unwrap();
            let tail = archived.strip_prefix(before).unwrap().strip_prefix("%TF.CreationDate,").unwrap();
            let (archived_date, rest) = tail.split_once("*%\n").unwrap();
            assert_eq!(archived_date.len(), date.len());
            assert!(
                archived_date
                    .bytes()
                    .zip(date.bytes())
                    .all(|(actual, expected)| { if expected.is_ascii_digit() { actual.is_ascii_digit() } else { actual == expected } })
            );
            assert_eq!(rest, after);
        } else {
            assert_eq!(archived, contents);
        }
    }
    assert_eq!(report["manifest"], manifest(reported_members));
    assert_eq!(embedded_manifest(&archive), manifest(archived_members));

    set(&mut session, false);
    let report = session.execute(EXPORT_FABRICATION, &json!({"recipe":RECIPE})).unwrap()["fabrication"].clone();
    assert!(drill_names(&report["files"]).is_empty());
    assert!(drill_names(&report["manifest"]["files"]).is_empty());
    assert_eq!(report["drill_chart"], json!({"rows": []}));
    assert_eq!(report.get("drill_census"), Some(&Value::Null));
    assert!(report["outline"].is_null());
    assert!(!report["files"].as_array().unwrap().is_empty(), "the selected copper layer is still written");
}

/// Recipe selection must keep the current drill pair together, in the recipe's output frame.
#[test]
fn captured_recipe_selects_both_drill_kinds_in_its_output_frame() {
    let mut session = drill_fixture(&[crate::board::definition::CircularNpth {
        center: Point { x_nm: 3_000_000, y_nm: 5_000_000 },
        diameter_nm: 3_200_000,
        machining: Vec::new(),
        finished_hole: None,
    }]);
    let board = view(&session);
    let board_id = board.target.board;
    let outline = board.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let recipe = Uuid::from_u128(0x123);
    let mut content = json!({"board":board_id,"name":"Drill test","units":"mm","file_stem":"captured",
        "gerber_layers":[outline],"drill":true,"origin":{"kind":"board_zero"}});
    let run = |session: &mut Session, content: &serde_json::Value| {
        session
            .apply(crate::board::output_recipe::SET_OUTPUT_RECIPE, &json!({"recipe":recipe,"expected_revision":session.revision(),"content":content}))
            .unwrap();
        session.capture_fabrication_run(recipe, session.revision(), None).unwrap().generate().unwrap()
    };
    let with_drill = run(&mut session, &content);
    assert_eq!(with_drill.record().origin.source, OriginSource::Recipe { recipe });
    assert_eq!(
        with_drill.files().iter().map(|file| file.name.as_str()).collect::<Vec<_>>(),
        ["captured-Outline.gbr", "captured-PTH.drl", "captured-NPTH.drl"]
    );
    let frame_id = same_coordinates_id(with_drill.record().origin);
    for file in with_drill.files() {
        assert!(file.contents.contains(&format!("TF.SameCoordinates,{frame_id}")));
    }
    content["drill"] = json!(false);
    let without_drill = run(&mut session, &content);
    assert_eq!(without_drill.files().iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["captured-Outline.gbr"]);
    assert!(without_drill.files()[0].contents.contains(&format!("TF.SameCoordinates,{frame_id}")));
    assert_eq!(
        without_drill.files()[0].contents.split_once("%FSLAX46Y46*%").unwrap().1,
        with_drill.files()[0].contents.split_once("%FSLAX46Y46*%").unwrap().1
    );

    let generated = session.export_fabrication_recipe(&json!({"board": board_id, "recipe": recipe})).unwrap();
    assert_eq!(generated.record().recipe, recipe);
    assert_eq!(generated.files().iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["captured-Outline.gbr"]);
    assert!(matches!(
        session.export_fabrication_recipe(&json!({"board": board_id})),
        Err(CommandError::InvalidParams(message)) if message.contains("non-nil UUID")
    ));
    assert!(matches!(
        session.export_fabrication_recipe(&json!({"board": board_id, "recipe": recipe, "configuration": content})),
        Err(CommandError::InvalidParams(message)) if message.contains("not both")
    ));
}

/// A named build changes only X3 population and the manifest, never physical outputs.
#[test]
fn fabrication_variant_changes_only_x3_and_manifest() {
    use crate::{
        CommandError,
        authoring::{Action, Primitive},
        board::definition::Artwork,
        library_graphics::{Fill, Geometry, Graphic},
    };
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let mut s = decorated_aperture_fixture(
        &std::array::from_fn::<_, 2, _>(|_| (PadShape::Circle, 800_000, 800_000, 0)),
        (0, true),
        (p(0, 0), p(2_000_000, 0)),
        p(31_000_001, -21_000_003),
        Some(0),
        None,
        |editor| {
            for (purpose, geometry) in [
                (GraphicPurpose::Silkscreen, Geometry::Rectangle { min: p(-700_000, -500_000), max: p(700_000, 500_000) }),
                (GraphicPurpose::Fabrication, Geometry::Rectangle { min: p(-600_000, -400_000), max: p(600_000, 400_000) }),
                (GraphicPurpose::Courtyard, Geometry::Circle { center: p(0, 0), radius_nm: 1_000_000 }),
            ] {
                let artwork = Artwork::new(purpose, Graphic { geometry, stroke_nm: 150_000, fill: Fill::None });
                editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Artwork { artwork } }).unwrap();
            }
        },
    );
    let _r2_symbol = add_assembly_resistor(&mut s, 10_000_000, p(7_000_000, 9_000_000), 0);
    let r2_component = s.project().unwrap().components().last().unwrap().id();
    let _r3_symbol = add_assembly_resistor(&mut s, 20_000_000, p(15_000_000, 14_000_000), 90);
    let r3_component = s.project().unwrap().components().last().unwrap().id();
    // Add routed copper, a via, and board-level top silkscreen so every bare-board layer has content.
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    route_with_vias(&mut s, front, &[p(2_000_000, 2_000_000), p(5_000_000, 2_000_000), p(5_000_000, 5_000_000)], &[(1, back)]).unwrap();
    let top_silk_layer =
        view(&s).layers().iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(Side::Front)).unwrap().id;
    s.apply(
        crate::ADD_DRAWING,
        &json!({
            "layer": top_silk_layer,
            "points": [p(1_000_000, 1_000_000), p(4_000_000, 1_000_000)],
            "closed": false,
            "stroke_nm": 150_000,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();

    // Capture the exact Base outputs before any variant exists in the project.
    let base_before_variants = s.export_fabrication(&json!({})).unwrap();
    let mut cfg = full_recipe(&s, "kit");
    cfg["assembly_layers"] = json!(true);
    let base_cfg_before_variants = s.export_fabrication(&json!({"configuration": cfg})).unwrap();

    // Variant A leaves R1 and R3 without explicit choices (follows Base) and explicitly fits R2.
    let variant_a = Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_0001);
    let variant_b = Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_0002);
    let unknown_variant = Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_9999);
    s.apply(crate::CREATE_VARIANT, &json!({"variant": variant_a, "name": "Variant A", "expected_revision": s.revision()})).unwrap();
    s.apply(crate::SET_VARIANT_POPULATION, &json!({"variant": variant_a, "population": {&r2_component: true}, "expected_revision": s.revision()}))
        .unwrap();
    s.apply(crate::CREATE_VARIANT, &json!({"variant": variant_b, "name": "Variant B", "expected_revision": s.revision()})).unwrap();
    s.apply(crate::SET_VARIANT_POPULATION, &json!({"variant": variant_b, "population": {&r2_component: false}, "expected_revision": s.revision()}))
        .unwrap();

    s.apply(
        crate::SET_VARIANT_OVERRIDES,
        &json!({
            "variant": variant_b,
            "overrides": {&r3_component: {"value": "4k7", "manufacturer": "Acme", "manufacturer_part_number": "X1"}},
            "expected_revision": s.revision()
        }),
    )
    .unwrap();

    let (revision, snapshot) = (s.revision(), s.snapshot().unwrap());
    let base = s.export_fabrication(&json!({})).unwrap();
    let base_null = s.export_fabrication(&json!({"variant": null})).unwrap();
    let files_a = s.export_fabrication(&json!({"variant": variant_a})).unwrap();
    let files_b = s.export_fabrication(&json!({"variant": variant_b})).unwrap();

    assert_eq!(base, base_before_variants, "adding variants leaves Base fabrication unchanged");
    assert_eq!(base_null, base, "variant: null exports Base unchanged");
    assert_eq!(files_a, base, "Variant A (all parts fitted) matches Base byte-for-byte");

    fn by_name<'a>(files: &'a [Output], suffix: &str) -> &'a Output {
        files.iter().find(|file| file.name.ends_with(suffix)).unwrap()
    }
    assert_eq!(files_b, base, "even silk and paste are identical for an unfitted part");

    // Configured output_recipe + X3 assembly layers honors variant.fitted(part).
    let cfg_base = s.export_fabrication(&json!({"configuration": cfg})).unwrap();
    let cfg_null = s.export_fabrication(&json!({"configuration": cfg, "variant": null})).unwrap();
    let cfg_a = s.export_fabrication(&json!({"configuration": cfg, "variant": variant_a})).unwrap();
    let cfg_b = s.export_fabrication(&json!({"configuration": cfg, "variant": variant_b})).unwrap();
    assert_eq!(cfg_base, base_cfg_before_variants);
    assert_eq!(cfg_null, cfg_base);
    assert_eq!(cfg_a, cfg_base);
    let asm_top_base = &by_name(&cfg_base, "-Assembly_Top.gbr").contents;
    let asm_top_b = &by_name(&cfg_b, "-Assembly_Top.gbr").contents;
    assert!(asm_top_base.contains("%TO.C,R2*%\n") && asm_top_base.contains("%TO.C,R3*%\n"));
    assert!(!asm_top_b.contains("R2"), "Variant B omits R2 from X3 top assembly");
    let assembly = s.export_assembly(&json!({"variant": variant_b})).unwrap();
    let placement = &by_name(&assembly, "-Placement.csv").contents;
    let value = placement.lines().find_map(|line| line.strip_prefix("R3,")).unwrap().split(',').next().unwrap();
    assert_eq!(value, "4k7");
    let bom = &by_name(&assembly, "-BOM.csv").contents;
    assert!(bom.lines().any(|line| line.starts_with("R3,") && line.contains(",Acme,X1")));
    assert!(asm_top_base.contains("%TO.C,R3*%\n%TO.CVal,"));
    assert!(asm_top_b.contains(&format!("%TO.C,R3*%\n%TO.CMfr,Acme*%\n%TO.CMPN,X1*%\n%TO.CVal,{value}*%\n")));
    assert_eq!(by_name(&cfg_b, "-Assembly_Bottom.gbr"), by_name(&cfg_base, "-Assembly_Bottom.gbr"));
    let unchanged = |files: &[Output]| files.iter().filter(|file| !file.name.ends_with("-Assembly_Top.gbr")).cloned().collect::<Vec<_>>();
    assert_eq!(unchanged(&cfg_b), unchanged(&cfg_base));
    let archive_b = s.export_fabrication_archive(&json!({"configuration": cfg, "variant": variant_b})).unwrap();
    assert!(review::Package::read(archive_b.bytes()).is_ok());
    let report = s.fabrication_report(&json!({"configuration": cfg, "variant": variant_b})).unwrap();
    assert_eq!(report["manifest"]["variant"], json!(variant_b));
    assert_eq!(embedded_manifest(&archive_b), report["manifest"]);

    // A one-off Gerber option must not discard the build, assembly review or drill census.
    let params = json!({"configuration": cfg, "variant": variant_b, "neutral_net_names": true});
    let neutral = s.fabrication_report(&params).unwrap();
    assert_eq!(neutral["manifest"]["neutral_net_names"], true);
    assert_eq!(neutral["manifest"]["variant"], json!(variant_b));
    assert_eq!(neutral["drill_census"], report["drill_census"]);
    assert_eq!(embedded_manifest(&s.export_fabrication_archive(&params).unwrap()), neutral["manifest"]);
    assert_eq!(by_name(&s.export_fabrication(&params).unwrap(), "-Assembly_Top.gbr").contents, *asm_top_b);
    let mut job = s.prepare_fabrication_export(&params).unwrap();
    assert!(job.step(10_000));
    assert_eq!(job.take_result().unwrap().unwrap(), neutral);

    let default_zip = s.export_fabrication_archive(&json!({})).unwrap();
    assert!(embedded_manifest(&default_zip).get("variant").is_none());
    assert_eq!(default_zip.bytes(), s.export_fabrication_archive(&json!({"variant": null})).unwrap().bytes());
    assert_eq!(embedded_manifest(&s.export_fabrication_archive(&json!({"variant": variant_a})).unwrap())["variant"], json!(variant_a));

    // Unknown variant is refused as InvalidParams.
    assert!(matches!(s.export_fabrication(&json!({"variant": unknown_variant})), Err(CommandError::InvalidParams(_))));
    assert!(matches!(s.export_fabrication_archive(&json!({"configuration": cfg, "variant": unknown_variant})), Err(CommandError::InvalidParams(_))));
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));

    let recipe = Uuid::from_u128(123);
    s.apply(crate::board::output_recipe::SET_OUTPUT_RECIPE, &json!({"recipe": recipe, "content": cfg, "expected_revision": s.revision()})).unwrap();
    let params = json!({"recipe": recipe, "variant": variant_b});
    let report = s.fabrication_report(&params).unwrap();
    // RunRecord flattens its manifest alongside the capture provenance.
    for (field, value) in report["manifest"].as_object().unwrap() {
        assert_eq!(&report["run"][field], value);
    }
    assert_eq!(report["manifest"]["variant"], json!(variant_b));
    assert_eq!(embedded_manifest(&s.export_fabrication_archive(&params).unwrap())["variant"], json!(variant_b));
    let saved = s.export_fabrication(&params).unwrap();
    let top = &by_name(&saved, "-Assembly_Top.gbr").contents;
    assert!(!top.contains("%TO.C,R2*%") && top.contains("%TO.C,R3*%"));

    // Stale variant (choice referencing a deleted component) is refused as Unavailable.
    let stale_variant = Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_0003);
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm": 30_000_000, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    let deleted_component = s.project().unwrap().components().last().unwrap().id();
    let deleted_symbol = s.project().unwrap().symbols.last().unwrap().id();
    s.apply(crate::CREATE_VARIANT, &json!({"variant": stale_variant, "name": "Stale", "expected_revision": s.revision()})).unwrap();
    s.apply(
        crate::SET_VARIANT_POPULATION,
        &json!({"variant": stale_variant, "population": {&deleted_component: false}, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(crate::DELETE_SYMBOL, &json!({"symbol": deleted_symbol, "expected_revision": s.revision()})).unwrap();
    let err = s.export_fabrication(&json!({"variant": stale_variant})).unwrap_err();
    assert!(matches!(err, CommandError::Unavailable(_)), "expected Unavailable for stale variant, got {err:?}");
    assert!(err.to_string().contains(&deleted_component), "{err}");
    assert!(matches!(s.export_fabrication(&json!({"configuration": cfg, "variant": stale_variant})), Err(CommandError::Unavailable(_))));
}

/// Gerber X3 assembly layers honor `variant.fitted(part)` rather than Base `do_not_populate`
/// alone: a variant that fits a Base-DNP part includes it in X3 assembly, while an empty
/// variant inherits Base DNP in X3.
#[test]
fn fabrication_variant_assembly_layers_override_base_dnp() {
    use crate::schematic::fields::{Attributes, Metadata};
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();
    outline(&mut s);
    let _r1_symbol = add_assembly_resistor(&mut s, 0, p(5_000_000, 5_000_000), 0);
    let r2_symbol = add_assembly_resistor(&mut s, 10_000_000, p(12_000_000, 5_000_000), 0);
    let r2_component = s.project().unwrap().components().last().unwrap().id();
    let metadata = Metadata { attributes: Attributes { do_not_populate: true, ..Attributes::default() }, ..Metadata::default() };
    s.apply(
        crate::SET_SYMBOL_FIELDS,
        &json!({"symbol": r2_symbol, "reference": "R2", "value": "R", "metadata": metadata, "expected_revision": s.revision()}),
    )
    .unwrap();

    let mut cfg = full_recipe(&s, "kit");
    cfg["assembly_layers"] = json!(true);
    let base = s.export_fabrication(&json!({"configuration": cfg})).unwrap();
    fn by_name<'a>(files: &'a [Output], suffix: &str) -> &'a Output {
        files.iter().find(|file| file.name.ends_with(suffix)).unwrap()
    }
    assert!(by_name(&base, "-Assembly_Top.gbr").contents.contains("%TO.C,R1*%\n"));
    assert!(!by_name(&base, "-Assembly_Top.gbr").contents.contains("R2"), "Base omits DNP part from X3 assembly");

    let fit_r2 = Uuid::from_u128(0x2222_3333_4444_5555_6666_7777_8888_0001);
    let inherit_dnp = Uuid::from_u128(0x2222_3333_4444_5555_6666_7777_8888_0002);
    s.apply(crate::CREATE_VARIANT, &json!({"variant": fit_r2, "name": "Fit R2", "expected_revision": s.revision()})).unwrap();
    s.apply(crate::SET_VARIANT_POPULATION, &json!({"variant": fit_r2, "population": {&r2_component: true}, "expected_revision": s.revision()}))
        .unwrap();
    s.apply(crate::CREATE_VARIANT, &json!({"variant": inherit_dnp, "name": "Inherit DNP", "expected_revision": s.revision()})).unwrap();

    let fitted = s.export_fabrication(&json!({"configuration": cfg, "variant": fit_r2})).unwrap();
    assert!(by_name(&fitted, "-Assembly_Top.gbr").contents.contains("%TO.C,R2*%\n"), "variant fitting a Base-DNP part includes it in X3 assembly");
    assert_eq!(by_name(&fitted, "-Silkscreen_Top.gbr"), by_name(&base, "-Silkscreen_Top.gbr"));
    assert_eq!(by_name(&fitted, "-Paste_Top.gbr"), by_name(&base, "-Paste_Top.gbr"));

    let inherited = s.export_fabrication(&json!({"configuration": cfg, "variant": inherit_dnp})).unwrap();
    assert!(!by_name(&inherited, "-Assembly_Top.gbr").contents.contains("R2"));
    assert_eq!(inherited, base);
}

/// The export record's drill census matches the board snapshot across plated and non-plated
/// diameters, plated-only boards and hole-free boards, without mutating project state.
#[test]
fn drill_census_matches_board_counts_for_plated_and_non_plated_holes() {
    use crate::board::definition::CircularNpth;
    let holes = [
        CircularNpth { center: Point { x_nm: 3_000_000, y_nm: 5_000_000 }, diameter_nm: 3_200_000, machining: Vec::new(), finished_hole: None },
        CircularNpth { center: Point { x_nm: -4_000_000, y_nm: 6_000_000 }, diameter_nm: 3_200_000, machining: Vec::new(), finished_hole: None },
        CircularNpth { center: Point { x_nm: 0, y_nm: -5_000_000 }, diameter_nm: 2_000_000, machining: Vec::new(), finished_hole: None },
    ];
    let mut mixed = drill_fixture(&holes);
    let revision = mixed.revision();
    let history = (mixed.undo.len(), mixed.redo.len());
    let direct = view(&mixed).fabrication().unwrap();
    let expected_entries = vec![
        DrillCensusEntry {
            plating: DrillPlating::Plated,
            layers: None,
            tool: 1,
            diameter_nm: 300_000,
            diameter_mm: "0.300".into(),
            board_count: 1,
            file_count: Some(1),
        },
        DrillCensusEntry {
            plating: DrillPlating::Plated,
            layers: None,
            tool: 2,
            diameter_nm: 1_000_000,
            diameter_mm: "1.000".into(),
            board_count: 2,
            file_count: Some(2),
        },
        DrillCensusEntry {
            plating: DrillPlating::NonPlated,
            layers: None,
            tool: 1,
            diameter_nm: 2_000_000,
            diameter_mm: "2.000".into(),
            board_count: 1,
            file_count: Some(1),
        },
        DrillCensusEntry {
            plating: DrillPlating::NonPlated,
            layers: None,
            tool: 2,
            diameter_nm: 3_200_000,
            diameter_mm: "3.200".into(),
            board_count: 2,
            file_count: Some(2),
        },
    ];
    let direct_census = direct.drill_census.as_ref().unwrap();
    assert_eq!(
        direct_census,
        &DrillCensus {
            matched: true,
            board_plated_total: 3,
            file_plated_total: Some(3),
            board_non_plated_total: 3,
            file_non_plated_total: Some(3),
            entries: expected_entries,
            mismatches: Vec::new(),
            parse_errors: Vec::new(),
        }
    );
    let report = mixed.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    assert_eq!(report["fabrication"]["drill_census"], serde_json::to_value(direct_census).unwrap());
    assert!(report["fabrication"]["drill_census"].get("parse_errors").is_none());
    assert_eq!(mixed.revision(), revision);
    assert_eq!((mixed.undo.len(), mixed.redo.len()), history);

    // Drill-free Gerber X3 assembly layers omit drill_census rather than inventing a match.
    let part_layers = view(&mixed).gerber_part_layers().unwrap();
    assert!(part_layers.drill_census.is_none());

    // Plated-only board (no -NPTH.drl emitted).
    let plated_only = drill_fixture(&[]);
    let plated_census = view(&plated_only).fabrication().unwrap().drill_census.unwrap();
    assert!(plated_census.matched);
    assert_eq!((plated_census.board_plated_total, plated_census.file_plated_total), (3, Some(3)));
    assert_eq!((plated_census.board_non_plated_total, plated_census.file_non_plated_total), (0, Some(0)));
    assert!(plated_census.mismatches.is_empty());

    // Hole-free board (SMD pads only, no vias, no NPTH).
    let smd_only = aperture_fixture(PadShape::Rectangle, 800_000, 600_000, 0, 0, false);
    let empty_census = view(&smd_only).fabrication().unwrap().drill_census.unwrap();
    assert!(empty_census.matched);
    assert_eq!((empty_census.board_plated_total, empty_census.file_plated_total), (0, Some(0)));
    assert_eq!((empty_census.board_non_plated_total, empty_census.file_non_plated_total), (0, Some(0)));
    assert!(empty_census.entries.is_empty());
    assert!(empty_census.mismatches.is_empty());
}

/// Dropping one hole (plated or non-plated), dropping the NPTH file, or duplicating a hole
/// through a test hook causes the export record to flag a census mismatch with exact counts.
#[test]
fn drill_census_flags_mismatch_when_hook_drops_one_hole() {
    use crate::board::definition::CircularNpth;
    let holes = [
        CircularNpth { center: Point { x_nm: 3_000_000, y_nm: 5_000_000 }, diameter_nm: 3_200_000, machining: Vec::new(), finished_hole: None },
        CircularNpth { center: Point { x_nm: -4_000_000, y_nm: 6_000_000 }, diameter_nm: 3_200_000, machining: Vec::new(), finished_hole: None },
    ];
    let s = drill_fixture(&holes);

    // Drop one 1.000 mm plated pad hit from -PTH.drl.
    let dropped_pth = view(&s)
        .fabrication_with_drill_hook(|pth, _| {
            let removed = pth.replacen("X29.000000Y21.000000\n", "", 1);
            assert_ne!(removed, *pth, "fixture must contain the targeted plated hit");
            *pth = removed;
        })
        .unwrap();
    assert_eq!(dropped_pth.drill_chart, view(&s).fabrication().unwrap().drill_chart);
    let dropped_pth = dropped_pth.drill_census.unwrap();
    assert!(!dropped_pth.matched);
    assert_eq!((dropped_pth.board_plated_total, dropped_pth.file_plated_total), (3, Some(2)));
    assert_eq!((dropped_pth.board_non_plated_total, dropped_pth.file_non_plated_total), (2, Some(2)));
    assert_eq!(
        dropped_pth.mismatches,
        vec![DrillCensusEntry {
            plating: DrillPlating::Plated,
            layers: None,
            tool: 2,
            diameter_nm: 1_000_000,
            diameter_mm: "1.000".into(),
            board_count: 2,
            file_count: Some(1)
        }]
    );
    assert!(dropped_pth.parse_errors.is_empty());

    // Drop one 3.200 mm non-plated hit from -NPTH.drl.
    let dropped_npth = view(&s)
        .fabrication_with_drill_hook(|_, npth| {
            let text = npth.as_mut().unwrap();
            let removed = text.replacen("X35.000000Y27.000000\n", "", 1);
            assert_ne!(removed, *text, "fixture must contain the targeted non-plated hit");
            *text = removed;
        })
        .unwrap()
        .drill_census
        .unwrap();
    assert!(!dropped_npth.matched);
    assert_eq!((dropped_npth.board_plated_total, dropped_npth.file_plated_total), (3, Some(3)));
    assert_eq!((dropped_npth.board_non_plated_total, dropped_npth.file_non_plated_total), (2, Some(1)));
    assert_eq!(
        dropped_npth.mismatches,
        vec![DrillCensusEntry {
            plating: DrillPlating::NonPlated,
            layers: None,
            tool: 1,
            diameter_nm: 3_200_000,
            diameter_mm: "3.200".into(),
            board_count: 2,
            file_count: Some(1),
        }]
    );
    assert!(dropped_npth.parse_errors.is_empty());

    // Omit -NPTH.drl completely while the board has non-plated holes.
    let missing_npth = view(&s).fabrication_with_drill_hook(|_, npth| *npth = None).unwrap().drill_census.unwrap();
    assert!(!missing_npth.matched);
    assert_eq!((missing_npth.board_non_plated_total, missing_npth.file_non_plated_total), (2, Some(0)));
    assert_eq!(
        missing_npth.mismatches,
        vec![DrillCensusEntry {
            plating: DrillPlating::NonPlated,
            layers: None,
            tool: 1,
            diameter_nm: 3_200_000,
            diameter_mm: "3.200".into(),
            board_count: 2,
            file_count: Some(0),
        }]
    );

    // Duplicate a hit in -NPTH.drl so the file count exceeds the board count.
    let extra_npth = view(&s)
        .fabrication_with_drill_hook(|_, npth| {
            let text = npth.as_mut().unwrap();
            *text = text.replacen("M30\n", "X35.000000Y27.000000\nM30\n", 1);
        })
        .unwrap()
        .drill_census
        .unwrap();
    assert!(!extra_npth.matched);
    assert_eq!((extra_npth.board_non_plated_total, extra_npth.file_non_plated_total), (2, Some(3)));
    assert_eq!(
        extra_npth.mismatches,
        vec![DrillCensusEntry {
            plating: DrillPlating::NonPlated,
            layers: None,
            tool: 1,
            diameter_nm: 3_200_000,
            diameter_mm: "3.200".into(),
            board_count: 2,
            file_count: Some(3),
        }]
    );
}

/// Changing only the spelling of one hit must not let exponent notation count as valid XNC.
#[test]
fn drill_census_rejects_exponent_coordinates_without_changing_hit_count() {
    let s = drill_fixture(&[]);
    let with_hit = |hit: &str| {
        view(&s)
            .fabrication_with_drill_hook(|pth, _| {
                let edited = pth.replacen("X29.000000Y21.000000\n", &format!("{hit}\n"), 1);
                assert_ne!(edited, *pth, "fixture must contain the targeted plated hit");
                *pth = edited;
            })
            .unwrap()
            .drill_census
            .unwrap()
    };
    let valid = with_hit("X+29Y+21.");
    assert!(valid.matched);
    assert_eq!((valid.board_plated_total, valid.file_plated_total), (3, Some(3)));
    for hit in ["X2.9E1Y21.000", "X29.000Y2.1E1"] {
        let census = with_hit(hit);
        assert!(!census.matched, "{hit}");
        assert_eq!(census.parse_errors, vec![format!("plated drill file: coordinate: {hit}")]);
        // The unreadable plated file has no count, so its holes are not reported as missing.
        assert_eq!((census.board_plated_total, census.file_plated_total), (3, None), "{hit}");
        assert_eq!((census.board_non_plated_total, census.file_non_plated_total), (0, Some(0)), "{hit}");
        assert!(census.mismatches.is_empty(), "{hit}: {:?}", census.mismatches);
        let rows: Vec<_> = census.entries.iter().map(|row| (row.plating, row.tool, row.board_count, row.file_count)).collect();
        assert_eq!(rows, [(DrillPlating::Plated, 1, 1, None), (DrillPlating::Plated, 2, 2, None)], "{hit}");
    }

    // A real shortfall in a readable file is still reported as missing holes.
    let dropped = view(&s)
        .fabrication_with_drill_hook(|pth, _| {
            let removed = pth.replacen("X29.000000Y21.000000\n", "", 1);
            assert_ne!(removed, *pth, "fixture must contain the targeted plated hit");
            *pth = removed;
        })
        .unwrap()
        .drill_census
        .unwrap();
    assert!(!dropped.matched);
    assert!(dropped.parse_errors.is_empty());
    assert_eq!((dropped.board_plated_total, dropped.file_plated_total), (3, Some(2)));
    let rows: Vec<_> = dropped.mismatches.iter().map(|row| (row.plating, row.tool, row.board_count, row.file_count)).collect();
    assert_eq!(rows, [(DrillPlating::Plated, 2, 2, Some(1))]);
}

/// An unreadable drill file reports its counts as unavailable instead of as missing holes, while
/// the other drill file is still compared and its real shortfall still reported.
#[test]
fn drill_census_keeps_an_unreadable_file_apart_from_missing_holes() {
    use crate::board::definition::CircularNpth;
    let holes = [
        CircularNpth { center: Point { x_nm: 3_000_000, y_nm: 5_000_000 }, diameter_nm: 3_200_000, machining: Vec::new(), finished_hole: None },
        CircularNpth { center: Point { x_nm: -4_000_000, y_nm: 6_000_000 }, diameter_nm: 3_200_000, machining: Vec::new(), finished_hole: None },
    ];
    let mut session = drill_fixture(&holes);
    let drop_plated = |pth: &mut String| {
        let removed = pth.replacen("X29.000000Y21.000000\n", "", 1);
        assert_ne!(removed, *pth, "fixture must contain the targeted plated hit");
        *pth = removed;
    };
    let drop_non_plated = |npth: &mut Option<String>| {
        let text = npth.as_mut().unwrap();
        let removed = text.replacen("X35.000000Y27.000000\n", "", 1);
        assert_ne!(removed, *text, "fixture must contain the targeted non-plated hit");
        *text = removed;
    };
    let spoil = |text: &mut String, hit: &str, spoiled: &str| {
        let edited = text.replacen(hit, spoiled, 1);
        assert_ne!(edited, *text, "fixture must contain {hit}");
        *text = edited;
    };
    let rows = |entries: &[DrillCensusEntry]| entries.iter().map(|row| (row.plating, row.tool, row.board_count, row.file_count)).collect::<Vec<_>>();

    // -NPTH.drl cannot be read; -PTH.drl is missing one hit.
    let census = view(&session)
        .fabrication_with_drill_hook(|pth, npth| {
            drop_plated(pth);
            spoil(npth.as_mut().unwrap(), "X35.000000Y27.000000\n", "X3.5E1Y27.000\n");
        })
        .unwrap()
        .drill_census
        .unwrap();
    assert!(!census.matched);
    assert_eq!(census.parse_errors, vec!["non-plated drill file: coordinate: X3.5E1Y27.000"]);
    assert_eq!((census.board_plated_total, census.file_plated_total), (3, Some(2)));
    assert_eq!((census.board_non_plated_total, census.file_non_plated_total), (2, None));
    assert_eq!(rows(&census.mismatches), [(DrillPlating::Plated, 2, 2, Some(1))]);
    assert_eq!(
        rows(&census.entries),
        [(DrillPlating::Plated, 1, 1, Some(1)), (DrillPlating::Plated, 2, 2, Some(1)), (DrillPlating::NonPlated, 1, 2, None)]
    );
    let json = serde_json::to_value(&census).unwrap();
    assert_eq!(json["file_non_plated_total"], Value::Null);
    assert_eq!(json["entries"][2]["file_count"], Value::Null);
    assert_eq!(json["mismatches"][0]["file_count"], 1);

    // -PTH.drl cannot be read; -NPTH.drl is missing one hit.
    let census = view(&session)
        .fabrication_with_drill_hook(|pth, npth| {
            spoil(pth, "X29.000000Y21.000000\n", "X2.9E1Y21.000\n");
            drop_non_plated(npth);
        })
        .unwrap()
        .drill_census
        .unwrap();
    assert!(!census.matched);
    assert_eq!(census.parse_errors, vec!["plated drill file: coordinate: X2.9E1Y21.000"]);
    assert_eq!((census.board_plated_total, census.file_plated_total), (3, None));
    assert_eq!((census.board_non_plated_total, census.file_non_plated_total), (2, Some(1)));
    assert_eq!(rows(&census.mismatches), [(DrillPlating::NonPlated, 1, 2, Some(1))]);
    assert_eq!(
        rows(&census.entries),
        [(DrillPlating::Plated, 1, 1, None), (DrillPlating::Plated, 2, 2, None), (DrillPlating::NonPlated, 1, 2, Some(1))]
    );

    // Both files unreadable: no count is available, so no tool is reported as missing.
    let census = view(&session)
        .fabrication_with_drill_hook(|pth, npth| {
            spoil(pth, "X29.000000Y21.000000\n", "X2.9E1Y21.000\n");
            spoil(npth.as_mut().unwrap(), "X35.000000Y27.000000\n", "X3.5E1Y27.000\n");
        })
        .unwrap()
        .drill_census
        .unwrap();
    assert!(!census.matched);
    assert_eq!(census.parse_errors.len(), 2);
    assert_eq!((census.file_plated_total, census.file_non_plated_total), (None, None));
    assert!(census.mismatches.is_empty());
    assert!(census.entries.iter().all(|row| row.file_count.is_none()));

    // The export report carries the same distinction, and the project is untouched.
    let revision = session.revision();
    let report = session.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    assert_eq!(report["fabrication"]["drill_census"]["matched"], true);
    assert_eq!(report["fabrication"]["drill_census"]["file_plated_total"], 3);
    assert_eq!(report["fabrication"]["drill_census"]["file_non_plated_total"], 2);
    assert_eq!(session.revision(), revision);
}

/// The census reads every tool number the writer can emit: an export with more than 99 tools
/// in one drill file (`T100` and up) is counted and matches, rather than failing read-back.
#[test]
fn drill_census_counts_exports_with_more_than_99_tools() {
    use crate::board::definition::CircularNpth;
    // 101 non-plated holes, each with its own 0.010 mm diameter step, so the writer emits T1..T101.
    let holes: Vec<CircularNpth> = (0..101_i64)
        .map(|index| CircularNpth {
            center: Point { x_nm: 6_000_000 + (index % 11) * 3_000_000, y_nm: 6_000_000 + (index / 11) * 3_000_000 },
            diameter_nm: 500_000 + index * 10_000,
            machining: Vec::new(),
            finished_hole: None,
        })
        .collect();
    let s = drill_fixture(&holes);
    let fabrication = view(&s).fabrication().unwrap();
    let npth = file(&fabrication.files, "-NPTH.drl");
    assert!(npth.contains("\nT100C1.490\n") && npth.contains("\nT101C1.500\n"), "{npth}");
    let census = fabrication.drill_census.unwrap();
    assert!(census.parse_errors.is_empty(), "{:?}", census.parse_errors);
    assert!(census.matched);
    assert!(census.mismatches.is_empty());
    assert_eq!((census.board_non_plated_total, census.file_non_plated_total), (101, Some(101)));
    let non_plated: Vec<_> = census.entries.iter().filter(|row| row.plating == DrillPlating::NonPlated).collect();
    assert_eq!(non_plated.iter().map(|row| row.tool).collect::<Vec<_>>(), (1..=101).collect::<Vec<_>>());
    assert!(non_plated.iter().all(|row| (row.board_count, row.file_count) == (1, Some(1))));
    assert_eq!((non_plated[99].diameter_mm.as_str(), non_plated[100].diameter_mm.as_str()), ("1.490", "1.500"));
}

/// Renumbering a tool changes neither the hit count nor the diameter: any tool number from 1 up
/// is read, and tool 0 is a parse error.
#[test]
fn drill_census_reads_any_positive_tool_number_without_changing_hit_count() {
    let s = drill_fixture(&[]);
    let with_tool = |number: usize| {
        view(&s)
            .fabrication_with_drill_hook(|pth, _| {
                assert!(pth.contains("\nT1C0.300\n"), "fixture must declare the targeted tool");
                assert!(pth.contains("\nT1\n"), "fixture must select the targeted tool");
                *pth = pth.replace("\nT1C0.300\n", &format!("\nT{number}C0.300\n")).replace("\nT1\n", &format!("\nT{number}\n"));
            })
            .unwrap()
            .drill_census
            .unwrap()
    };
    for number in [99, 100, 1000] {
        let valid = with_tool(number);
        assert!(valid.parse_errors.is_empty(), "T{number}: {:?}", valid.parse_errors);
        assert!(!valid.matched, "the chart still calls for T1, not T{number}");
        assert_eq!(valid.mismatches.iter().map(|row| row.tool).collect::<Vec<_>>(), [1, number]);
        assert_eq!((valid.board_plated_total, valid.file_plated_total), (3, Some(3)));
    }
    let invalid = with_tool(0);
    assert!(!invalid.matched);
    assert_eq!(invalid.parse_errors, vec!["plated drill file: invalid tool declaration: T0C0.300"]);
    assert_eq!((invalid.board_plated_total, invalid.file_plated_total), (3, None));
    assert!(invalid.mismatches.is_empty());
}

/// Malformed drill files and missing, duplicate or mismatched FileFunction plating attributes
/// fail the census check with explicit parse_errors rather than silently matching.
#[test]
fn drill_census_flags_parse_and_file_function_errors() {
    let s = drill_fixture(&[]);
    let truncated = view(&s)
        .fabrication_with_drill_hook(|pth, _| {
            *pth = pth.replacen("M30\n", "", 1);
        })
        .unwrap()
        .drill_census
        .unwrap();
    assert!(!truncated.matched);
    assert_eq!(truncated.parse_errors, vec!["plated drill file: the last command must be M30"]);
    assert_eq!(truncated.file_plated_total, None);
    assert!(truncated.mismatches.is_empty());

    let wrong_function = view(&s)
        .fabrication_with_drill_hook(|pth, _| {
            *pth = pth.replacen("FileFunction,Plated,1,4,PTH", "FileFunction,NonPlated,1,4,NPTH", 1);
        })
        .unwrap()
        .drill_census
        .unwrap();
    assert!(!wrong_function.matched);
    assert_eq!(wrong_function.parse_errors, vec!["plated drill file: expected FileFunction Plated,...,PTH, got NonPlated,1,4,NPTH"]);

    let missing_function = view(&s)
        .fabrication_with_drill_hook(|pth, _| {
            let removed = pth.replacen("; #@! TF.FileFunction,Plated,1,4,PTH\n", "", 1);
            assert_ne!(removed, *pth, "fixture must contain the header FileFunction line");
            *pth = removed;
        })
        .unwrap()
        .drill_census
        .unwrap();
    assert!(!missing_function.matched);
    assert_eq!(missing_function.parse_errors, vec!["plated drill file: missing header TF.FileFunction for Plated"]);

    let duplicate_function = view(&s)
        .fabrication_with_drill_hook(|pth, _| {
            *pth = pth.replacen(
                "; #@! TF.FileFunction,Plated,1,4,PTH\n",
                "; #@! TF.FileFunction,Plated,1,4,PTH\n; #@! TF.FileFunction,Plated,1,4,PTH\n",
                1,
            );
        })
        .unwrap()
        .drill_census
        .unwrap();
    assert!(!duplicate_function.matched);
    assert_eq!(duplicate_function.parse_errors, vec!["plated drill file: duplicate TF.FileFunction: ; #@! TF.FileFunction,Plated,1,4,PTH"]);
}

/// Routed plated and non-plated slots are counted by finished slot width in the drill census,
/// and missing or malformed routed slot cycles fail verification.
#[test]
fn drill_census_counts_plated_and_non_plated_routed_slots() {
    use crate::authoring::{Action, Primitive};
    use crate::board::slot::{MechanicalSlot, PlatedSlot};

    let s = build_footprint_fixture(
        &std::array::from_fn::<_, 2, _>(|_| (PadShape::Circle, 2_000_000, 2_000_000, 0, 0)),
        (0, false),
        (Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 4_000_000, y_nm: 0 }),
        (Point { x_nm: 10_000_000, y_nm: 10_000_000 }, Some(0)),
        None,
        &[],
        |editor| {
            let Primitive::Pad { pad: mut slot_pad } = editor.snapshot().objects[&1].clone() else { panic!("pad") };
            slot_pad.number = "3".into();
            slot_pad.center = Point { x_nm: 0, y_nm: -4_000_000 };
            slot_pad.shape = PadShape::Oval;
            slot_pad.width_nm = 2_200_000;
            slot_pad.height_nm = 1_000_000;
            slot_pad.drill_nm = None;
            slot_pad.plated_slot = Some(PlatedSlot::new(600_000, 1_800_000, 0).unwrap());
            editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Pad { pad: slot_pad } }).unwrap();
            editor
                .execute(
                    editor.revision(),
                    Action::SetMechanicalSlots {
                        mechanical_slots: vec![MechanicalSlot {
                            center: Point { x_nm: 0, y_nm: 5_000_000 },
                            width_nm: 1_200_000,
                            length_nm: 3_000_000,
                            rotation_mdeg: 0,
                            mounting_mask: false,
                            opposite_mask: false,
                        }],
                    },
                )
                .unwrap();
        },
    );

    let direct = view(&s).fabrication().unwrap();
    let census = direct.drill_census.as_ref().unwrap();
    assert!(census.matched, "{census:?}");
    assert_eq!((census.board_plated_total, census.file_plated_total), (3, Some(3)));
    assert_eq!((census.board_non_plated_total, census.file_non_plated_total), (1, Some(1)));
    assert_eq!(
        census.entries,
        vec![
            DrillCensusEntry {
                plating: DrillPlating::Plated,
                layers: None,
                tool: 1,
                diameter_nm: 600_000,
                diameter_mm: "0.600".into(),
                board_count: 1,
                file_count: Some(1)
            },
            DrillCensusEntry {
                plating: DrillPlating::Plated,
                layers: None,
                tool: 2,
                diameter_nm: 1_000_000,
                diameter_mm: "1.000".into(),
                board_count: 2,
                file_count: Some(2)
            },
            DrillCensusEntry {
                plating: DrillPlating::NonPlated,
                layers: None,
                tool: 1,
                diameter_nm: 1_200_000,
                diameter_mm: "1.200".into(),
                board_count: 1,
                file_count: Some(1)
            },
        ]
    );
    assert!(census.mismatches.is_empty());
    assert!(census.parse_errors.is_empty());

    // Dropping the non-plated routed slot cycle causes a census mismatch.
    let dropped_slot = view(&s)
        .fabrication_with_drill_hook(|_, npth| {
            let text = npth.as_mut().unwrap();
            let start = text.find("G00").expect("fixture must emit a routed NPTH slot");
            let end = text[start..].find("G05\n").expect("slot must return to drill mode") + start + 4;
            text.replace_range(start..end, "");
        })
        .unwrap()
        .drill_census
        .unwrap();
    assert!(!dropped_slot.matched);
    assert_eq!((dropped_slot.board_non_plated_total, dropped_slot.file_non_plated_total), (1, Some(0)));
    assert_eq!(
        dropped_slot.mismatches,
        vec![DrillCensusEntry {
            plating: DrillPlating::NonPlated,
            layers: None,
            tool: 1,
            diameter_nm: 1_200_000,
            diameter_mm: "1.200".into(),
            board_count: 1,
            file_count: Some(0),
        }]
    );

    // Dropping the trailing G05 from a plated routed slot cycle reports a parse error.
    let unclosed_slot = view(&s)
        .fabrication_with_drill_hook(|pth, _| {
            let edited = pth.replacen("M16\nG05\n", "M16\n", 1);
            assert_ne!(edited, *pth, "fixture must emit a plated slot cycle");
            *pth = edited;
        })
        .unwrap()
        .drill_census
        .unwrap();
    assert!(!unclosed_slot.matched);
    assert!(unclosed_slot.parse_errors.iter().any(|error| error.contains("expected M16 and G05")));
}

/// `skip_unfitted_paste` leaves an unfitted part's pads and paste artwork out of the paste layers,
/// exactly as if its footprint were not placed, for a variant and for Base. Every other file stays
/// byte-identical, the manifest records the choice, and an export without it is unchanged.
#[test]
fn paste_can_leave_out_unfitted_parts() {
    use crate::{
        board::user_artwork::{Artwork, LayerRef, LocalSide, TechnicalPurpose},
        library_graphics::{Fill, Geometry, Graphic},
        schematic::fields::{Attributes, Metadata},
    };
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let mut s = aperture_fixture_at(
        &std::array::from_fn::<_, 2, _>(|_| (PadShape::Circle, 800_000, 800_000, 0)),
        30,
        true,
        p(0, 0),
        p(31_000_001, -21_000_003),
        None,
        None,
    );
    add_assembly_resistor(&mut s, 10_000_000, p(7_000_000, 9_000_000), 270);
    let optional = add_assembly_resistor(&mut s, 20_000_000, p(12_000_000, 16_000_000), 90);
    let component = s.project().unwrap().components().last().unwrap().id();
    // Both resistors share one package; give it a paste rectangle of its own beside the pads.
    let mut project = s.snapshot().unwrap();
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut project).board);
    let key = board.footprints().last().unwrap().key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = crate::board::definition::USER_ARTWORK_FORMAT.to_owned();
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Technical { purpose: TechnicalPurpose::Paste, side: LocalSide::Mounting },
        shape: Graphic { geometry: Geometry::Rectangle { min: p(-100_000, 600_000), max: p(100_000, 800_000) }, stroke_nm: 0, fill: Fill::Solid },
    });
    s.open_snapshot(project);
    let variant = Uuid::from_u128(0x5a);
    s.apply(crate::CREATE_VARIANT, &json!({"variant":variant,"name":"Lite","expected_revision":s.revision()})).unwrap();
    s.apply(crate::SET_VARIANT_POPULATION, &json!({"variant":variant,"population":{&component:false},"expected_revision":s.revision()})).unwrap();

    let paste = |files: &[Output]| files.iter().filter(|file| file.name.contains("-Paste_")).cloned().collect::<Vec<_>>();
    let others = |files: &[Output]| files.iter().filter(|file| !file.name.contains("-Paste_")).cloned().collect::<Vec<_>>();
    let export = |s: &Session, params: Value| s.export_fabrication(&params).unwrap();
    let full = export(&s, json!({}));
    for params in [json!({"variant":variant}), json!({"variant":variant,"skip_unfitted_paste":false}), json!({"skip_unfitted_paste":true})] {
        assert_eq!(export(&s, params.clone()), full, "{params} fits every part or keeps all paste");
    }
    // The same board without the part's footprint is the reference for its paste.
    let mut without = Session::default();
    without.open_snapshot(s.snapshot().unwrap());
    let footprint = view(&without).footprint_ids().last().unwrap();
    without.apply(crate::DELETE_FOOTPRINTS, &json!({"footprints":[footprint],"expected_revision":without.revision()})).unwrap();
    let expected = paste(&export(&without, json!({})));
    let skipped = export(&s, json!({"variant":variant,"skip_unfitted_paste":true}));
    assert_ne!(paste(&skipped), paste(&full));
    assert_eq!(paste(&skipped), expected);
    assert_eq!(others(&skipped), others(&full));

    let request = json!({"variant":variant,"skip_unfitted_paste":true});
    let manifest = embedded_manifest(&s.export_fabrication_archive(&request).unwrap());
    assert_eq!((&manifest["variant"], &manifest["skip_unfitted_paste"]), (&json!(variant), &json!(true)));
    assert!(embedded_manifest(&s.export_fabrication_archive(&json!({"variant":variant})).unwrap()).get("skip_unfitted_paste").is_none());
    let recipe = Uuid::from_u128(123);
    let content = full_recipe(&s, "kit");
    s.apply(crate::board::output_recipe::SET_OUTPUT_RECIPE, &json!({"recipe":recipe,"content":content,"expected_revision":s.revision()})).unwrap();
    let saved = json!({"recipe":recipe,"variant":variant,"skip_unfitted_paste":true});
    assert_eq!(s.fabrication_report(&saved).unwrap()["run"]["skip_unfitted_paste"], true);
    // A ZIP reply names the option only for a saved recipe; a direct one leaves it to the archive.
    let zip = |mut params: Value| {
        params["format"] = json!("zip");
        s.fabrication_report(&params).unwrap()
    };
    assert_eq!(zip(request.clone()).as_object().unwrap().keys().collect::<Vec<_>>(), ["file"]);
    let recipe_zip = zip(saved.clone());
    assert_eq!((&recipe_zip["run"]["skip_unfitted_paste"], recipe_zip.get("manifest")), (&json!(true), None));
    // Replacing net names keeps the paste choice in direct, deferred and saved recipe exports.
    let neutral = json!({"variant":variant,"skip_unfitted_paste":true,"neutral_net_names":true});
    assert_eq!(paste(&export(&s, neutral.clone())), expected);
    let report = s.fabrication_report(&neutral).unwrap();
    let mut job = s.prepare_fabrication_export(&neutral).unwrap();
    while !job.step(64) {}
    assert_eq!(job.take_result().unwrap().unwrap(), report);
    let recipe_manifest = embedded_manifest(&s.export_fabrication_recipe_archive(&saved, true).unwrap());
    for manifest in [&report["manifest"], &recipe_manifest] {
        assert_eq!(
            (&manifest["variant"], &manifest["skip_unfitted_paste"], &manifest["neutral_net_names"]),
            (&json!(variant), &json!(true), &json!(true))
        );
    }
    let body = |file: &Output| file.contents.split_once("%FSLAX46Y46*%").unwrap().1.to_owned();
    let paste_bodies = |files: &[Output]| paste(files).iter().map(body).collect::<Vec<_>>();
    assert_eq!(paste_bodies(&export(&s, saved)), paste_bodies(&skipped));

    // Base follows the part's own Do not populate attribute.
    let metadata = Metadata { attributes: Attributes { do_not_populate: true, ..Attributes::default() }, ..Metadata::default() };
    let fields = json!({"symbol":optional,"reference":"R3","value":"R","metadata":metadata,"expected_revision":s.revision()});
    s.apply(crate::SET_SYMBOL_FIELDS, &fields).unwrap();
    assert_eq!(paste(&export(&s, json!({}))), paste(&full));
    assert_eq!(paste(&export(&s, json!({"skip_unfitted_paste":true}))), expected);
}
