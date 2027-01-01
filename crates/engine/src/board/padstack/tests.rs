use super::*;

const CENTER: Point = Point { x_nm: 1_251_003, y_nm: -933_011 };
const FRONT_LAND: LandGeometry =
    LandGeometry { width_nm: 1_500_000, height_nm: 1_500_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 };
const OPPOSITE_LAND: LandGeometry =
    LandGeometry { width_nm: 2_500_000, height_nm: 2_500_000, rotation: 25, shape: PadShape::Rectangle, corner_radius_nm: 0 };
const DRILL_NM: i64 = 850_000;

/// Two independent board setups use different physical UUIDs. Flipping swaps the special land
/// while the through drill still spans the board in the same physical order.
#[test]
fn plated_stack_resolves_different_surfaces_and_one_hole_on_two_boards() {
    let pad = PlatedPadStack::new(CENTER, FRONT_LAND, Some(OPPOSITE_LAND), DRILL_NM).unwrap();
    let origin = Point { x_nm: 24_711_000, y_nm: 18_921_000 };
    let first = BoardSetup::preset(2).unwrap();
    let second = BoardSetup::preset(4).unwrap();
    let foreign = second.layers()[0].id;
    for setup in [&first, &second] {
        for bottom in [false, true] {
            let (x, y) = super::super::rotate(if bottom { -CENTER.x_nm } else { CENTER.x_nm }, CENTER.y_nm, 53);
            let expected_center = Point { x_nm: origin.x_nm + x, y_nm: origin.y_nm + y };
            let stack = pad.resolve(setup, origin, 53, bottom).unwrap();
            let order = stack.copper_layers();
            assert_eq!(order.len(), if std::ptr::eq(setup, &first) { 2 } else { 4 });
            assert_eq!(stack.drill(), (expected_center, DRILL_NM, order));
            let opposite = if bottom { order[0] } else { *order.last().unwrap() };
            for layer in order {
                let land = stack.copper_land_on(*layer).unwrap();
                let expected = if *layer == opposite { OPPOSITE_LAND } else { FRONT_LAND };
                assert_eq!(land.center, expected_center);
                assert_eq!(land.shape, expected.shape);
                assert_eq!(land.size_nm, (expected.width_nm, expected.height_nm));
                let corners = expected.local_corners(CENTER).map(|point| {
                    let (x, y) = super::super::rotate(if bottom { -point.x_nm } else { point.x_nm }, point.y_nm, 53);
                    Point { x_nm: origin.x_nm + x, y_nm: origin.y_nm + y }
                });
                assert_eq!(land.corners, corners);
            }
            let technical = setup.layers().iter().find(|layer| layer.side.is_some() && !order.contains(&layer.id)).unwrap().id;
            assert!(stack.copper_land_on(technical).is_none());
            if std::ptr::eq(setup, &first) {
                assert!(stack.copper_land_on(foreign).is_none());
            }
        }
    }
}

/// Keep a bad override from falling back to default copper or silently widening the drill.
#[test]
fn rejects_invalid_opposite_geometry_and_unsafe_placement() {
    let too_small = LandGeometry { width_nm: DRILL_NM, ..OPPOSITE_LAND };
    assert!(PlatedPadStack::new(CENTER, FRONT_LAND, Some(too_small.clone()), DRILL_NM).unwrap_err().contains("opposite"));
    assert!(PlatedPadStack::new(CENTER, too_small, Some(OPPOSITE_LAND), DRILL_NM).unwrap_err().contains("default"));
    assert!(PlatedPadStack::new(CENTER, FRONT_LAND, Some(OPPOSITE_LAND), 0).is_err());

    let stack = PlatedPadStack::new(CENTER, FRONT_LAND, None, DRILL_NM).unwrap();
    let setup = BoardSetup::preset(2).unwrap();
    assert!(stack.resolve(&setup, Point { x_nm: i64::MAX, y_nm: 0 }, 0, false).is_err());
    assert!(stack.resolve(&setup, CENTER, 360, false).is_err());
    let resolved = stack.resolve(&setup, CENTER, 0, false).unwrap();
    let [front, back] = resolved.copper_layers() else { panic!("expected two copper layers") };
    assert_eq!(resolved.copper_land_on(*front), resolved.copper_land_on(*back));
}

fn placed_padstack(default: LandGeometry, opposite: LandGeometry) -> crate::Session {
    use crate::board::definition::{PADSTACK_FORMAT, basic_components, read_saved, write_saved};
    use crate::{ASSIGN_FOOTPRINT, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, Session};
    use serde_json::json;

    let mut definition = basic_components("header-1x02-254").unwrap().as_ref().clone();
    definition.library = "original-padstack".into();
    definition.id = "dual-face".into();
    definition.revision = 1;
    definition.format = PADSTACK_FORMAT.into();
    let pad = &mut definition.pads[0];
    pad.shape = default.shape;
    pad.width_nm = default.width_nm;
    pad.height_nm = default.height_nm;
    pad.rotation = default.rotation;
    pad.corner_radius_nm = default.corner_radius_nm;
    pad.drill_nm = Some(DRILL_NM);
    pad.opposite_copper = Some(Box::new(opposite));
    definition.validate().unwrap();
    let file = write_saved(&definition).unwrap();
    assert_eq!(read_saved(&file).unwrap().as_ref(), &definition);

    let manifest = json!({"format":crate::library::LIBRARY_FORMAT,"id":definition.library,"name":"Original padstack","license":definition.license});
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session
        .execute(
            "library.load_source",
            &json!({"source":"padstack-fixture","documents":{
                "library.json":manifest.to_string(),
                "footprints/dual-face.json":String::from_utf8(file).unwrap()
            }}),
        )
        .unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":session.revision()})).unwrap();
    session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let component = session.project().unwrap().components().next().unwrap().id();
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":definition.library,"definition":definition.id,
            "definition_revision":1,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":10_000_000,"y_nm":10_000_000,"expected_revision":session.revision()}))
        .unwrap();
    session
}

/// Edge routing validates against each copper layer's resolved pad contour, including
/// layer-specific plated pads and placed pad overrides.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
#[test]
fn edge_route_validates_against_resolved_pad_contour_on_each_face() {
    use crate::board::{
        drc::tests::outline_square,
        route::PLAN_EDGE_ROUTE,
        track::{ADD_TRACKS, tests},
    };
    use serde_json::json;

    let mut s = route_edit_fixture();
    let drawing = outline_square(&mut s, 0, 8, 20);
    let [front, back] = tests::copper_layers(&s)[..] else { panic!("expected front and back") };
    let board = tests::view(&s).target.board;
    let request = |layer, revision| {
        json!({"board":board,"expected_revision":revision,"drawing":drawing,"edge_index":0,
            "from":{"x_nm":6_000_000,"y_nm":8_000_000},"to":{"x_nm":9_500_000,"y_nm":8_000_000},
            "side":"right","layer":layer,"width_nm":200_000,"offset_nm":450_000})
    };

    // Pad 1 sits at (8.73, 10) mm with a 1.5 mm circle on front (y >= 9.25 mm) and a 2.5 mm
    // square on back (y >= 8.75 mm). The route spans y in [8.45, 8.65] mm, so it clears front
    // by 0.6 mm but falls inside the 0.2 mm clearance band of the wider back land (0.1 mm gap).
    let revision = s.revision();
    let before = s.snapshot().unwrap();
    let err = s.execute(PLAN_EDGE_ROUTE, &request(back, revision)).unwrap_err().to_string();
    assert!(err.contains("clearance"), "{err}");
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    let plan = s.execute(PLAN_EDGE_ROUTE, &request(front, revision)).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    s.apply(ADD_TRACKS, &plan["edge_route_plan"]["placement"]).unwrap();
    let track = &tests::view(&s).tracks()[0];
    let report = tests::view(&s).check_design(tests::view(&s).effective_rules().values);
    assert!(report.violations.iter().all(|v| !v.items.contains(&track.id.to_string())), "{:?}", report.violations);
    s.apply("edit.undo", &serde_json::Value::Null).unwrap();
    assert!(tests::view(&s).tracks().is_empty());

    // Enlarging the front land via a placed pad override causes the same front route to fail.
    let footprint = tests::view(&s).footprints().next().unwrap().id;
    let mut properties = tests::view(&s).pad_properties(&footprint, "1").unwrap().effective.clone();
    properties.adopt_legacy_stack();
    properties.pad_stack.as_mut().unwrap().copper.push(CopperOverride {
        layer: CopperSelector::Mounting,
        feature: LayerFeature::Shape {
            land: OffsetLand { geometry: LandGeometry { rotation: 0, ..OPPOSITE_LAND }, offset: Point { x_nm: 0, y_nm: 0 } },
        },
    });
    s.apply(SET_PAD_PROPERTIES, &json!({"footprint":footprint,"pad":"1","properties":properties,"expected_revision":s.revision()})).unwrap();
    let revision = s.revision();
    let before = s.snapshot().unwrap();
    let err = s.execute(PLAN_EDGE_ROUTE, &request(front, revision)).unwrap_err().to_string();
    assert!(err.contains("clearance"), "{err}");
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// A command-authored through-hole footprint with distinct front and back contours.
pub(in crate::board) fn route_edit_fixture() -> crate::Session {
    placed_padstack(FRONT_LAND, LandGeometry { rotation: 0, ..OPPOSITE_LAND })
}

/// The local via contact scan includes wider opposite copper, also when an explicit layer
/// override offsets the land beyond the reach of either unshifted pad.
#[test]
fn via_contact_prefilter_includes_wider_and_offset_padstack_lands() {
    use crate::board::track::{Via, tests::view, via_touches_copper};
    use serde_json::json;

    let mut session = placed_padstack(FRONT_LAND, LandGeometry { rotation: 0, ..OPPOSITE_LAND });
    let footprint = view(&session).footprints().next().unwrap();
    let pad = &footprint.pads[0];
    let id = footprint.id;
    let number = pad.number.clone();
    let mut via = Via {
        id: uuid::Uuid::nil(),
        net_assignment: None,
        protection: None,
        span: None,
        locked: false,
        stitch_group: None,
        at: Point { x_nm: pad.center.x_nm, y_nm: pad.center.y_nm + 1_350_000 },
        diameter_nm: 600_000,
        drill_nm: 300_000,
        test_points: Default::default(),
    };
    assert!(via_touches_copper(view(&session), &via).unwrap());

    let mut properties = view(&session).pad_properties(&id, &number).unwrap().effective.clone();
    properties.adopt_legacy_stack();
    let LayerFeature::Shape { land } = &mut properties.pad_stack.as_mut().unwrap().copper[0].feature else { panic!("expected opposite copper") };
    land.offset.y_nm = 300_000;
    session.apply(SET_PAD_PROPERTIES, &json!({"footprint":id,"pad":number,"properties":properties,"expected_revision":session.revision()})).unwrap();
    via.at.y_nm += 400_000;
    assert!(via_touches_copper(view(&session), &via).unwrap());
    via.at.y_nm += 200_000;
    assert!(!via_touches_copper(view(&session), &via).unwrap());
}

#[test]
fn a_flip_that_would_detach_an_off_center_track_leaves_the_board_unchanged() {
    use crate::board::track::{ADD_TRACKS, tests::view};
    use crate::persistence::encode_packed;
    use serde_json::json;

    let mut session = placed_padstack(FRONT_LAND, LandGeometry { rotation: 0, ..OPPOSITE_LAND });
    let footprint = view(&session).footprints().next().unwrap();
    let pad = &footprint.pads[0];
    let Some(CopperLayers::Resolved { layers, .. }) = &pad.copper_layers else { panic!("expected physical layers") };
    let layer = *layers.last().unwrap();
    let start = Point { x_nm: pad.center.x_nm - 1_000_000, y_nm: pad.center.y_nm + 1_000_000 };
    let end = Point { x_nm: start.x_nm - 1_500_000, y_nm: start.y_nm };
    let id = footprint.id;
    let position = footprint.position;
    session.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":100_000,"points":[start,end],"expected_revision":session.revision()})).unwrap();

    let revision = session.revision();
    let before = encode_packed(session.snapshot().unwrap()).unwrap();
    let preview = view(&session).carried_tracks(&id, position, 0, true);
    assert!(preview.unwrap_err().contains("would disconnect an attached track"));
    let result = session.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":id,"x_nm":position.x_nm,"y_nm":position.y_nm,"rotation":0,"side":"back","expected_revision":revision}),
    );
    assert!(result.unwrap_err().to_string().contains("would disconnect an attached track"));
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_packed(session.snapshot().unwrap()).unwrap(), before);
}

/// Place a v8 library footprint through ordinary commands, reopen without the library source,
/// and verify that routing and manufacturing use the effective lands of one physical pad.
#[test]
fn native_opposite_land_survives_offline_reopen_and_drills_once() {
    use crate::Session;
    use crate::board::{
        drc::tests::outline,
        track::{CopperItems, islands_with_arcs, lands},
    };
    use crate::persistence::{decode_packed, encode_packed};

    let mut session = placed_padstack(FRONT_LAND, LandGeometry { rotation: 0, ..OPPOSITE_LAND });
    outline(&mut session);
    let packed = encode_packed(session.snapshot().unwrap()).unwrap();
    let mut offline = Session::default();
    offline.open_snapshot(decode_packed(&packed).unwrap().project);
    let board = offline.project().unwrap().boards().next().unwrap();
    let footprint = board.footprints().next().unwrap();
    let pad = &footprint.pads[0];
    let Some(CopperLayers::Resolved { layers, .. }) = &pad.copper_layers else { panic!("expected physical layers") };
    let front_layer = layers[0];
    let back_layer = layers[3];
    assert_eq!(pad.copper_land_on(front_layer).unwrap().shape, PadShape::Circle);
    assert_eq!(pad.copper_land_on(back_layer).unwrap().shape, PadShape::Rectangle);
    let specimen = Point { x_nm: pad.center.x_nm, y_nm: pad.center.y_nm + 1_100_000 };
    assert!(!pad.copper_land_on(front_layer).unwrap().contains_point(specimen));
    assert!(pad.copper_land_on(back_layer).unwrap().contains_point(specimen));
    assert_eq!(pad.drill_nm, Some(DRILL_NM));

    let track = |layer, x| crate::board::track::Track {
        id: Uuid::from_u128(x),
        layer,
        start: specimen,
        end: Point { x_nm: specimen.x_nm, y_nm: specimen.y_nm + 1_500_000 },
        width_nm: 100_000,
        locked: false,
    };
    let back_track = track(back_layer, 301);
    let front_track = track(front_layer, 302);
    let tracks = [back_track.clone(), front_track.clone()];
    let lands = lands(board);
    let (copper, _) = islands_with_arcs(CopperItems { lands: &lands, tracks: &tracks, vias: &[], arcs: &[] }).unwrap();
    assert_eq!(copper.pads[&(footprint.id.clone(), pad.number.clone())], copper.tracks[&back_track.id]);
    assert_ne!(copper.tracks[&front_track.id], copper.tracks[&back_track.id]);

    let output = board.fabrication_outputs().unwrap();
    let top = output.iter().find(|file| file.name.ends_with("-Top.gbr")).unwrap();
    let bottom = output.iter().find(|file| file.name.ends_with("-Bottom.gbr")).unwrap();
    assert!(top.contents.contains("C,1.500000"));
    assert!(bottom.contents.contains("R,2.500000X2.500000"));
    let drill = output.iter().find(|file| file.name.ends_with("-PTH.drl")).unwrap();
    assert_eq!(drill.contents.lines().filter(|line| line.starts_with('X')).count(), 2);
    assert_eq!(encode_packed(offline.snapshot().unwrap()).unwrap(), packed);
}

#[test]
fn opposite_obround_flash_and_mask_use_their_own_rotation() {
    use crate::board::{drc::tests::outline, track::tests::view};
    use serde_json::json;

    let opposite = LandGeometry { shape: PadShape::Oval, height_nm: 1_500_000, rotation: 0, ..OPPOSITE_LAND };
    for bottom in [false, true] {
        let export = |rotation| {
            let mut session = placed_padstack(LandGeometry { rotation, ..FRONT_LAND }, opposite.clone());
            outline(&mut session);
            if bottom {
                let footprint = view(&session).footprints().next().unwrap();
                session
                    .apply(
                        crate::SET_FOOTPRINT_TRANSFORM,
                        &json!({"footprint":footprint.id,"x_nm":footprint.position.x_nm,"y_nm":footprint.position.y_nm,
                        "rotation":0,"side":"back","expected_revision":session.revision()}),
                    )
                    .unwrap();
            }
            let output = view(&session).fabrication_outputs().unwrap();
            let (copper, mask) = if bottom { ("-Top.gbr", "-Mask_Top.gbr") } else { ("-Bottom.gbr", "-Mask_Bottom.gbr") };
            [copper, mask].map(|suffix| output.iter().find(|file| file.name.ends_with(suffix)).unwrap().contents.clone())
        };

        let baseline = export(0);
        let rotated = export(25);
        for ((file, baseline), function) in rotated.iter().zip(baseline).zip(["ComponentPad", "Material"]) {
            let function = format!("%TA.AperFunction,{function}*%");
            let lines: Vec<_> = file.lines().collect();
            assert!(lines.windows(2).any(|pair| pair[0] == function && pair[1].contains("O,2.500000X1.500000*%")), "{file}");
            assert_eq!(*file, baseline);
        }
    }
}

/// Optional overrides must be explicit and confined to a newer format and circular plated holes.
#[test]
fn version_eight_refuses_null_or_unqualified_overrides() {
    use crate::board::definition::{PADSTACK_FORMAT, basic_components, read_saved};
    use serde_json::json;
    let definition = basic_components("header-1x02-254").unwrap();
    let legacy = serde_json::to_value(definition.as_ref()).unwrap();
    let mut next = legacy.clone();
    next["format"] = json!(PADSTACK_FORMAT);
    assert!(read_saved(next.to_string().as_bytes()).is_err());
    next["pads"][0]["opposite_copper"] = serde_json::to_value(OPPOSITE_LAND).unwrap();
    assert!(read_saved(next.to_string().as_bytes()).is_ok());
    let mut incompatible = next.clone();
    incompatible["format"] = legacy["format"].clone();
    assert!(read_saved(incompatible.to_string().as_bytes()).is_err());
    next["pads"][0]["opposite_copper"] = serde_json::Value::Null;
    assert!(read_saved(next.to_string().as_bytes()).is_err());
}

#[test]
fn odd_rectangular_land_needs_a_positive_projected_ring() {
    let tangent = LandGeometry { width_nm: DRILL_NM + 1, rotation: 0, ..OPPOSITE_LAND };
    let positive = LandGeometry { width_nm: DRILL_NM + 2, ..tangent.clone() };
    assert!(PlatedPadStack::new(CENTER, FRONT_LAND, Some(tangent.clone()), DRILL_NM).is_err());
    assert!(PlatedPadStack::new(CENTER, tangent, Some(OPPOSITE_LAND), DRILL_NM).is_err());
    assert!(PlatedPadStack::new(CENTER, FRONT_LAND, Some(positive), DRILL_NM).is_ok());
}

/// A local override changes the addressed physical pad and preserves its drill, connections,
/// library data, and layer-specific manufacturing intent through native Save/Open.
#[test]
fn placed_pad_stack_overrides_survive_offline_and_reset() {
    use crate::board::track::{ADD_TRACKS, tests::view};
    use crate::persistence::{decode_packed, encode_packed};
    use serde_json::json;

    let mut session = placed_padstack(FRONT_LAND, LandGeometry { rotation: 0, ..OPPOSITE_LAND });
    session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let second_component = session.project().unwrap().components().last().unwrap().id();
    session
        .apply(
            crate::ASSIGN_FOOTPRINT,
            &json!({"component":second_component,"library":"original-padstack","definition":"dual-face",
        "definition_revision":1,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(
            crate::PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component":second_component,"x_nm":20_000_000,"y_nm":10_000_000,
        "expected_revision":session.revision()}),
        )
        .unwrap();
    let other = view(&session).footprints().find(|footprint| footprint.component == second_component).unwrap().id;
    let first = view(&session).footprints().next().unwrap();
    let footprint = first.id;
    let center = first.pads[0].center;
    let order = copper_order(view(&session).setup().unwrap());
    let default = view(&session).pad_properties(&footprint, "1").unwrap().default.clone();
    let mut revised = default.clone();
    revised.adopt_legacy_stack();
    let stack = revised.pad_stack.as_deref_mut().unwrap();
    stack.copper.extend([
        CopperOverride {
            layer: CopperSelector::Inner { index: 1 },
            feature: LayerFeature::Shape {
                land: OffsetLand {
                    geometry: LandGeometry { width_nm: 1_800_000, height_nm: 1_400_000, rotation: 0, ..OPPOSITE_LAND },
                    offset: Point { x_nm: 80_000, y_nm: 0 },
                },
            },
        },
        CopperOverride { layer: CopperSelector::Inner { index: 2 }, feature: LayerFeature::Omitted },
    ]);
    stack.mounting_mask = Some(LayerFeature::Shape {
        land: OffsetLand { geometry: LandGeometry { width_nm: 2_000_000, height_nm: 2_000_000, ..FRONT_LAND }, offset: Point { x_nm: 0, y_nm: 0 } },
    });
    stack.opposite_mask = Some(LayerFeature::Omitted);
    session.apply(SET_PAD_PROPERTIES, &json!({"footprint":footprint,"pad":"1","properties":revised,"expected_revision":session.revision()})).unwrap();

    let board = view(&session);
    let pad = board.footprint(&footprint).unwrap().pads.remove(0);
    assert_eq!(pad.drill_nm, Some(DRILL_NM));
    assert_eq!(pad.copper_land_on(order[1]).unwrap().center.x_nm, center.x_nm + 80_000);
    assert!(pad.copper_land_on(order[2]).is_none());
    // A track meets a through-hole pad at its hole, and a surface pad in the middle of its copper.
    assert_eq!((pad.contact_on(order[1]), pad.contact_on(order[2])), (Some(pad.center), Some(pad.center)));
    let surface = crate::board::view::PadView { through_hole: false, ..pad.clone() };
    assert_eq!(surface.contact_on(order[1]), pad.copper_land_on(order[1]).map(|land| land.center));
    // The notch of a U-shaped pad leaves its centre bare, so the track ends on one of its bars.
    let outline = [(-500, -500), (-300, -500), (-300, 300), (300, 300), (300, -500), (500, -500), (500, 500), (-500, 500)];
    let points = outline.map(|(x, y)| Point { x_nm: pad.center.x_nm + x * 1_000, y_nm: pad.center.y_nm + y * 1_000 }).into();
    let notched = crate::board::view::PadView { shape: PadShape::Polygon { points, stroke_nm: 0 }, analytic: None, ..surface };
    let land = notched.copper_land_on(order[0]).unwrap();
    assert!(!land.contains_point(land.center));
    assert!(land.contains_point(notched.contact_on(order[0]).unwrap()));
    assert_eq!(pad.aperture_override(crate::board::setup::Side::Front, false).flatten().unwrap().size_nm, (2_000_000, 2_000_000));
    assert_eq!(pad.aperture_override(crate::board::setup::Side::Back, false), Some(None));
    assert_eq!(board.pad_properties(&footprint, "1").unwrap().default, &default);
    assert!(!board.pad_properties(&footprint, "2").unwrap().overridden);

    assert_eq!(board.pad_properties(&other, "1").unwrap().effective, &default);
    assert!(!board.pad_properties(&other, "1").unwrap().overridden);

    let beyond = Point { x_nm: center.x_nm, y_nm: center.y_nm + 2_000_000 };
    session.apply(ADD_TRACKS, &json!({"layer":order[2],"width_nm":100_000,"points":[center,beyond],"expected_revision":session.revision()})).unwrap();
    let board = view(&session);
    let islands = board.copper().unwrap();
    assert_eq!(islands.pads[&(footprint.clone(), "1".to_owned())], islands.tracks[&board.tracks()[0].id]);

    let bytes = encode_packed(session.snapshot().unwrap()).unwrap();
    let mut reopened = crate::Session::default();
    reopened.open_snapshot(decode_packed(&bytes).unwrap().project);
    assert_eq!(encode_packed(reopened.snapshot().unwrap()).unwrap(), bytes);
    assert!(view(&reopened).pad_properties(&footprint, "1").unwrap().overridden);
    reopened.apply(SET_PAD_PROPERTIES, &json!({"footprint":footprint,"pad":"1","properties":null,"expected_revision":reopened.revision()})).unwrap();
    assert_eq!(view(&reopened).pad_properties(&footprint, "1").unwrap().effective, &default);
    reopened.apply("edit.undo", &serde_json::Value::Null).unwrap();
    assert_eq!(encode_packed(reopened.snapshot().unwrap()).unwrap(), bytes);
}

/// Fabrication uses separate process geometry, including an aperture on the opposite face
/// from the only copper land. Flipping mirrors these relative settings onto the other faces.
#[test]
fn surface_pad_mask_and_paste_export_independently_and_follow_flips() {
    use crate::board::{drc::tests::outline, track::tests::view};
    use serde_json::json;
    let mut session = crate::Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for (command, mut params) in [
        (crate::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0})),
        (crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2})),
        (
            crate::PLACE_FOOTPRINT,
            json!({"symbol":"symbol-2","definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":10_000_000,"y_nm":10_000_000}),
        ),
    ] {
        params["expected_revision"] = json!(session.revision());
        session.apply(command, &params).unwrap();
    }
    outline(&mut session);
    let placement = view(&session).footprints().next().unwrap();
    let id = placement.id;
    let origin = placement.position;
    let mut pad = view(&session).pad_properties(&id, "1").unwrap().effective.clone();
    let disc = |width_nm| LayerFeature::Shape {
        land: OffsetLand { geometry: LandGeometry { width_nm, height_nm: width_nm, ..FRONT_LAND }, offset: Point { x_nm: 0, y_nm: 0 } },
    };
    pad.pad_stack = Some(Box::new(PadStack {
        mounting_mask: Some(disc(900_000)),
        mounting_paste: Some(LayerFeature::Omitted),
        opposite_paste: Some(disc(250_000)),
        ..PadStack::default()
    }));
    session.apply(SET_PAD_PROPERTIES, &json!({"footprint":id,"pad":"1","properties":pad,"expected_revision":session.revision()})).unwrap();
    for bottom in [false, true] {
        if bottom {
            session
                .apply(
                    crate::SET_FOOTPRINT_TRANSFORM,
                    &json!({"footprint":id,"x_nm":origin.x_nm,"y_nm":origin.y_nm,"rotation":90,
                "side":"back","expected_revision":session.revision()}),
                )
                .unwrap();
        }
        let output = view(&session).fabrication_outputs().unwrap();
        let file = |suffix| &output.iter().find(|file| file.name.ends_with(suffix)).unwrap().contents;
        let (mounting_mask, other_paste, mounting_copper) =
            if bottom { ("-Mask_Bottom.gbr", "-Paste_Top.gbr", "-Bottom.gbr") } else { ("-Mask_Top.gbr", "-Paste_Bottom.gbr", "-Top.gbr") };
        assert!(file(mounting_mask).contains("C,0.900000*%"));
        assert!(file(other_paste).contains("C,0.250000*%"));
        assert!(!file(mounting_copper).contains("C,0.900000*%"));
        assert!(!file("-PTH.drl").lines().any(|line| line.starts_with('X')));
    }
}

/// A width-only override on an unconfigured board survives a native round trip.
#[test]
fn pad_stack_reopen_allows_uniform_override_without_stackup() {
    use crate::board::track::tests::view;
    use crate::persistence::{decode_packed, encode_packed};
    use serde_json::json;

    let mut session = crate::Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let symbol = session.project().unwrap().symbols().last().unwrap().id();
    session
        .apply(crate::PLACE_FOOTPRINT, &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0,"expected_revision":session.revision()}))
        .unwrap();
    let board = view(&session);
    assert!(board.setup().is_none());
    let footprint = board.footprints().next().unwrap().id;
    let mut properties = board.pad_properties(&footprint, "1").unwrap().effective.clone();
    properties.width_nm += 30_000;
    session
        .apply(SET_PAD_PROPERTIES, &json!({"footprint":footprint,"pad":"1","properties":properties,"expected_revision":session.revision()}))
        .unwrap();
    let encoded = encode_packed(session.snapshot().unwrap()).unwrap();
    let project = decode_packed(&encoded).unwrap().project;
    let reopened = project.board_view(project.board_target().unwrap()).unwrap();
    assert!(reopened.setup().is_none());
    assert_eq!(reopened.pad_properties(&footprint, "1").unwrap().effective, &properties);

    properties.pad_stack = Some(Box::new(PadStack { mounting_mask: Some(LayerFeature::Omitted), ..PadStack::default() }));
    assert!(
        session
            .apply(SET_PAD_PROPERTIES, &json!({"footprint":footprint,"pad":"1","properties":properties,"expected_revision":session.revision()}))
            .is_err()
    );
    assert_eq!(encode_packed(session.snapshot().unwrap()).unwrap(), encoded);
}

/// Bounds include effective copper even when every physical layer replaces or omits its default.
#[test]
fn pad_stack_bounds_exclude_a_fully_shadowed_land() {
    use crate::board::track::tests::view;
    use serde_json::json;

    let mut session = placed_padstack(FRONT_LAND, OPPOSITE_LAND);
    let board = view(&session);
    let footprint = board.footprints().next().unwrap().id;
    let mut properties = board.pad_properties(&footprint, "1").unwrap().effective.clone();
    properties.adopt_legacy_stack();
    let stack = properties.pad_stack.as_mut().unwrap();
    stack.copper.extend(
        [CopperSelector::Mounting, CopperSelector::Inner { index: 1 }, CopperSelector::Inner { index: 2 }]
            .map(|layer| CopperOverride { layer, feature: LayerFeature::Omitted }),
    );
    session
        .apply(SET_PAD_PROPERTIES, &json!({"footprint":footprint,"pad":"1","properties":properties,"expected_revision":session.revision()}))
        .unwrap();
    let pad = view(&session).footprint(&footprint).unwrap().pads.remove(0);
    assert_eq!(pad.copper_lands().map(|land| land.size_nm).collect::<Vec<_>>(), [(OPPOSITE_LAND.width_nm, OPPOSITE_LAND.height_nm)]);
}

/// One 200 µm square paste window, offset from the pad center in pad-local coordinates.
fn window(x_nm: i64, y_nm: i64) -> OffsetLand {
    OffsetLand {
        geometry: LandGeometry { width_nm: 200_000, height_nm: 200_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
        offset: Point { x_nm, y_nm },
    }
}

/// A 2×2 window pattern with 60 µm webs on the 600 µm rounded 0402 land.
fn windows() -> Vec<OffsetLand> {
    [(-130_000, -130_000), (130_000, -130_000), (-130_000, 130_000), (130_000, 130_000)].map(|(x, y)| window(x, y)).into()
}

/// The built-in 0402 resistor in format 15 with windowed paste on pad 1.
fn windowed_resistor() -> crate::board::definition::FootprintDefinition {
    use crate::board::definition::{WINDOWED_PASTE_FORMAT, basic_components};
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.format = WINDOWED_PASTE_FORMAT.into();
    definition.pads[0].pad_stack = Some(Box::new(PadStack { mounting_paste_openings: windows(), ..PadStack::default() }));
    definition
}

/// Separate openings need format 15, 21 or 22, survive a native round trip byte for byte, and stay out
/// of files without them. A single opening keeps its format 9 encoding. A format 14 file that
/// carries a list is refused on read and write, and format 15 is refused without a list.
#[test]
fn windowed_paste_openings_round_trip_and_need_format_15() {
    use crate::board::definition::{LAYER_PADSTACK_FORMAT, USER_ARTWORK_FORMAT, WINDOWED_PASTE_FORMAT, basic_components, read_saved, write_saved};
    use serde_json::Value;

    let original = (*basic_components("resistor-0402").unwrap()).clone();
    let plain = write_saved(&original).unwrap();
    assert_eq!(write_saved(&read_saved(&plain).unwrap()).unwrap(), plain);
    assert!(!String::from_utf8_lossy(&plain).contains("paste_openings"));

    let mut definition = windowed_resistor();
    definition.validate().unwrap();
    let bytes = write_saved(&definition).unwrap();
    let reopened = read_saved(&bytes).unwrap();
    assert_eq!(*reopened, definition);
    assert_eq!(write_saved(&reopened).unwrap(), bytes);
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["format"], WINDOWED_PASTE_FORMAT);
    assert_eq!(value["pads"][0]["pad_stack"]["mounting_paste_openings"].as_array().unwrap().len(), 4);
    assert!(value["pads"][0]["pad_stack"].get("opposite_paste_openings").is_none());
    assert!(value["pads"][1].get("pad_stack").is_none());

    // The closed format 14 vocabulary does not gain the list, on read or on write.
    let required = format!("separate paste openings require {WINDOWED_PASTE_FORMAT}");
    let mut older = value.clone();
    older["format"] = USER_ARTWORK_FORMAT.into();
    let error = read_saved(&serde_json::to_vec(&older).unwrap()).unwrap_err();
    assert!(error.contains(&required), "unexpected error: {error}");
    for format in [USER_ARTWORK_FORMAT, LAYER_PADSTACK_FORMAT] {
        definition.format = format.into();
        assert!(write_saved(&definition).unwrap_err().contains(&required));
    }
    // Format 15 requires a list, so a definition without one is refused in that format.
    let mut unwindowed = (*basic_components("resistor-0402").unwrap()).clone();
    unwindowed.format = WINDOWED_PASTE_FORMAT.into();
    assert!(unwindowed.validate().unwrap_err().contains(&required));

    let mut single = original.clone();
    single.format = LAYER_PADSTACK_FORMAT.into();
    single.pads[0].pad_stack = Some(Box::new(PadStack { mounting_paste: Some(LayerFeature::Shape { land: window(0, 0) }), ..PadStack::default() }));
    single.validate().unwrap();
    let single_bytes = write_saved(&single).unwrap();
    assert!(!String::from_utf8_lossy(&single_bytes).contains("paste_openings"));
    assert_eq!(write_saved(&read_saved(&single_bytes).unwrap()).unwrap(), single_bytes);

    for count in [0, 1, MAX_PASTE_OPENINGS + 1] {
        let mut changed = value.clone();
        changed["pads"][0]["pad_stack"]["mounting_paste_openings"] = serde_json::to_value(vec![window(0, 0); count]).unwrap();
        let error = read_saved(&serde_json::to_vec(&changed).unwrap()).unwrap_err();
        assert!(error.contains("2 to 64 openings"), "unexpected error for {count} openings: {error}");
    }
}

/// Each broken rule is reported by name instead of a generic pad failure.
#[test]
fn windowed_paste_openings_report_invalid_geometry() {
    let rounded = |radius| OffsetLand {
        geometry: LandGeometry { shape: PadShape::RoundedRectangle, corner_radius_nm: radius, ..window(0, 0).geometry },
        offset: Point { x_nm: -130_000, y_nm: 0 },
    };
    let polygon = OffsetLand {
        geometry: LandGeometry {
            shape: PadShape::Polygon {
                points: [(-50_000, -50_000), (50_000, -50_000), (0, 50_000)].map(|(x_nm, y_nm)| Point { x_nm, y_nm }).into(),
                stroke_nm: 0,
            },
            ..window(0, 0).geometry
        },
        offset: Point { x_nm: 130_000, y_nm: 0 },
    };
    let mut zero = window(130_000, 0);
    zero.geometry.height_nm = 0;
    let cases: Vec<(PadStack, &str)> = vec![
        (PadStack { mounting_paste_openings: vec![window(0, 0)], ..PadStack::default() }, "2 to 64"),
        (PadStack { mounting_paste_openings: vec![window(0, 0); MAX_PASTE_OPENINGS + 1], ..PadStack::default() }, "2 to 64"),
        (PadStack { mounting_paste_openings: vec![window(0, 0), window(100_000, 0)], ..PadStack::default() }, "overlap or touch"),
        (PadStack { mounting_paste_openings: vec![window(-100_000, 0), window(100_000, 0)], ..PadStack::default() }, "overlap or touch"),
        (PadStack { mounting_paste_openings: vec![window(-130_000, 0), window(250_000, 0)], ..PadStack::default() }, "beyond the pad"),
        (PadStack { mounting_paste_openings: vec![window(-130_000, 0), zero], ..PadStack::default() }, "positive size"),
        (PadStack { mounting_paste_openings: vec![rounded(0), window(130_000, 0)], ..PadStack::default() }, "corner radius"),
        (PadStack { mounting_paste_openings: vec![window(-130_000, 0), polygon], ..PadStack::default() }, "rectangle, rounded rectangle"),
        (
            PadStack { mounting_paste: Some(LayerFeature::Shape { land: window(0, 0) }), mounting_paste_openings: windows(), ..PadStack::default() },
            "not both",
        ),
        (
            PadStack {
                copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted }],
                mounting_paste_openings: windows(),
                ..PadStack::default()
            },
            "copper land on the same face",
        ),
    ];
    for (stack, expected) in cases {
        let mut definition = windowed_resistor();
        definition.pads[0].pad_stack = Some(Box::new(stack));
        let error = definition.validate().unwrap_err();
        assert!(error.starts_with("pad 1 paste openings: ") && error.contains(expected), "expected {expected:?}, got {error}");
        assert!(!definition.pads[0].valid());
    }
    let mut valid = windowed_resistor();
    valid.pads[0].pad_stack = Some(Box::new(PadStack { mounting_paste_openings: vec![rounded(50_000), window(130_000, 0)], ..PadStack::default() }));
    valid.validate().unwrap();
}

/// A reference land with an out-of-range width is reported as a validation error before it is
/// placed, so negating `i64::MIN` cannot overflow.
#[test]
fn windowed_paste_openings_reject_an_invalid_reference_land_without_overflow() {
    let mut definition = windowed_resistor();
    definition.pads[0].width_nm = i64::MIN;
    let pad = &definition.pads[0];
    let stack = pad.pad_stack.as_deref().unwrap();
    let error = stack.validate_paste_openings(pad).unwrap_err();
    assert!(error.contains("copper land with a positive size"), "unexpected error: {error}");
    assert!(!pad.valid());
}

/// A component-side pad has no opposite-face copper, so opposite-face windows are refused even
/// though they would fit on the mounting land. The same windows on the mounting face pass.
#[test]
fn windowed_paste_openings_reject_opposite_face_on_component_side_pad() {
    let mut definition = windowed_resistor();
    assert_eq!(definition.pads[0].copper, CopperBinding::ComponentSide);
    definition.pads[0].pad_stack = Some(Box::new(PadStack { opposite_paste_openings: windows(), ..PadStack::default() }));
    let error = definition.validate().unwrap_err();
    assert!(error.starts_with("pad 1 paste openings: ") && error.contains("no opposite-face copper"), "unexpected error: {error}");
    assert!(!definition.pads[0].valid());
    windowed_resistor().validate().unwrap();
}

/// A placed 2×2 window pattern flashes four openings on the mounting paste layer, adds no
/// copper and follows a flip to the bottom paste layer. The other pad keeps its single
/// derived opening, and a board-local single opening replaces the pattern with one flash.
#[test]
fn windowed_paste_exports_every_opening_and_follows_flips() {
    use crate::SET_FOOTPRINT_TRANSFORM;
    use crate::board::{setup::Side, track::tests::view};
    use serde_json::json;

    /// Count flashes made with the aperture whose definition ends in `shape`.
    fn flashes(gerber: &str, shape: &str) -> usize {
        let Some(code) = gerber.lines().find_map(|line| line.strip_prefix("%ADD")?.strip_suffix(&format!("{shape}*%")).map(str::to_owned)) else {
            return 0;
        };
        let select = format!("D{code}*");
        let mut selected = false;
        gerber
            .lines()
            .filter(|line| {
                if line.starts_with('D') {
                    selected = *line == select;
                }
                selected && line.ends_with("D03*")
            })
            .count()
    }
    let all_flashes = |gerber: &str| gerber.lines().filter(|line| line.ends_with("D03*")).count();
    const WINDOW: &str = "R,0.200000X0.200000";

    let (mut session, id, origin) = place_windowed(windowed_resistor());

    for bottom in [false, true] {
        if bottom {
            session
                .apply(
                    SET_FOOTPRINT_TRANSFORM,
                    &json!({"footprint":id,"x_nm":origin.x_nm,"y_nm":origin.y_nm,"rotation":90,
                    "side":"back","expected_revision":session.revision()}),
                )
                .unwrap();
        }
        let pad = view(&session).footprint(&id).unwrap().pads.into_iter().find(|pad| pad.number == "1").unwrap();
        let (mounting, other) = if bottom { (Side::Back, Side::Front) } else { (Side::Front, Side::Back) };
        assert_eq!(pad.paste_openings(mounting).len(), 4);
        assert!(pad.paste_openings(other).is_empty());
        assert_eq!(pad.aperture_override(mounting, true), Some(None));

        let output = view(&session).fabrication_outputs().unwrap();
        let file = |suffix: &str| output.iter().find(|file| file.name.ends_with(suffix)).unwrap().contents.clone();
        let (mounting_paste, other_paste, mounting_copper) =
            if bottom { ("-Paste_Bottom.gbr", "-Paste_Top.gbr", "-Bottom.gbr") } else { ("-Paste_Top.gbr", "-Paste_Bottom.gbr", "-Top.gbr") };
        let paste = file(mounting_paste);
        assert_eq!(flashes(&paste, WINDOW), 4);
        // Four windows plus pad 2's single derived opening; pad 1 has no full-land opening.
        assert_eq!(all_flashes(&paste), 5);
        assert_eq!(flashes(&file(other_paste), WINDOW), 0);
        assert_eq!(flashes(&file(mounting_copper), WINDOW), 0);
        assert_eq!(flashes(&file(if bottom { "-Mask_Bottom.gbr" } else { "-Mask_Top.gbr" }), WINDOW), 0);
    }

    let mut properties = view(&session).pad_properties(&id, "1").unwrap().effective.clone();
    properties.pad_stack = Some(Box::new(PadStack { mounting_paste: Some(LayerFeature::Shape { land: window(0, 0) }), ..PadStack::default() }));
    session.apply(SET_PAD_PROPERTIES, &json!({"footprint":id,"pad":"1","properties":properties,"expected_revision":session.revision()})).unwrap();
    let output = view(&session).fabrication_outputs().unwrap();
    let paste = &output.iter().find(|file| file.name.ends_with("-Paste_Bottom.gbr")).unwrap().contents;
    assert_eq!(flashes(paste, WINDOW), 1);
    assert_eq!(all_flashes(paste), 2);
}

/// Publish `definition` as a one-footprint library, then place it for a resistor on an
/// outlined two-layer board at (10, 10) mm. Returns the session, placement ID and position.
pub(crate) fn place_windowed(mut definition: crate::board::definition::FootprintDefinition) -> (crate::Session, String, Point) {
    use crate::board::{definition::write_saved, drc::tests::outline, track::tests::view};
    use crate::{ASSIGN_FOOTPRINT, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, Session};
    use serde_json::json;

    definition.library = "original-windowed".into();
    definition.id = "windowed-0402".into();
    definition.revision = 1;
    let file = write_saved(&definition).unwrap();
    let manifest = json!({"format":crate::library::LIBRARY_FORMAT,"id":definition.library,"name":"Windowed paste","license":definition.license});
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session
        .execute(
            "library.load_source",
            &json!({"source":"windowed-fixture","documents":{
                "library.json":manifest.to_string(),
                "footprints/windowed-0402.json":String::from_utf8(file).unwrap()
            }}),
        )
        .unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let component = session.project().unwrap().components().next().unwrap().id();
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":definition.library,"definition":definition.id,
            "definition_revision":1,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":10_000_000,"y_nm":10_000_000,"expected_revision":session.revision()}))
        .unwrap();
    outline(&mut session);
    let placement = view(&session).footprints().next().unwrap();
    let (id, origin) = (placement.id, placement.position);
    (session, id, origin)
}

/// A window list stored only in a board-local pad override needs board format 67. The library
/// footprint keeps its own format, the board reopens byte for byte, and a board without such an
/// override keeps its earlier format. An older board header carrying the list is refused, and so
/// is format 67 without one. Adding via protection raises the board to format 68 and clearing it
/// returns to 67.
#[test]
fn board_local_windowed_paste_override_needs_board_format_67() {
    use crate::board::track::tests::view;
    use crate::persistence::{CURRENT_BOARD_FORMAT, decode_documents, encode_documents, test_board_path};
    use serde_json::{Value, json};
    const PAD_OVERRIDE_BOARD_FORMAT: &str = "pcbcraft-board/60";
    const LOCAL_NETS_BOARD_FORMAT: &str = "pcbcraft-board/66";
    const WINDOWED_PASTE_BOARD_FORMAT: &str = "pcbcraft-board/67";
    const VIA_PROTECTION_BOARD_FORMAT: &str = "pcbcraft-board/68";

    /// Save the session and return the documents with the parsed board document and its path.
    fn save(session: &crate::Session) -> (crate::persistence::Documents, String, Value) {
        let documents = encode_documents(session.snapshot().unwrap()).unwrap();
        let path = test_board_path(&documents);
        let board = serde_json::from_slice(&documents[&path]).unwrap();
        (documents, path, board)
    }

    let mut session = crate::Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for (command, mut params) in [
        (crate::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0})),
        (crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2})),
        (
            crate::PLACE_FOOTPRINT,
            json!({"symbol":"symbol-2","definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":10_000_000,"y_nm":10_000_000}),
        ),
    ] {
        params["expected_revision"] = json!(session.revision());
        session.apply(command, &params).unwrap();
    }
    let (plain, _, board) = save(&session);
    assert_eq!(board["format"], CURRENT_BOARD_FORMAT);

    let id = view(&session).footprints().next().unwrap().id;
    let default = view(&session).pad_properties(&id, "1").unwrap().default.clone();
    assert!(!default.has_paste_openings());
    let mut windowed = default.clone();
    windowed.pad_stack = Some(Box::new(PadStack { mounting_paste_openings: windows(), ..PadStack::default() }));
    session.apply(SET_PAD_PROPERTIES, &json!({"footprint":id,"pad":"1","properties":windowed,"expected_revision":session.revision()})).unwrap();
    let (saved, path, board) = save(&session);
    assert_eq!(board["format"], WINDOWED_PASTE_BOARD_FORMAT);
    assert_eq!(String::from_utf8_lossy(&saved[&path]).matches("\"mounting_paste_openings\"").count(), 1);
    // Only the board changes; the pinned library footprint keeps its own format and bytes.
    for (name, bytes) in &plain {
        if name.starts_with("library/footprints/") {
            assert_eq!(saved.get(name), Some(bytes), "{name}");
        }
    }
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let mut session = crate::Session::default();
    session.open_snapshot(reopened);
    assert_eq!(view(&session).pad_properties(&id, "1").unwrap().effective, &windowed);
    let pad = view(&session).footprint(&id).unwrap().pads.into_iter().find(|pad| pad.number == "1").unwrap();
    assert_eq!(pad.paste_openings(crate::board::setup::Side::Front).len(), 4);

    // Via protection needs board format 68 alongside the windows; clearing it returns to 67.
    let target = session.project().unwrap().board_target().unwrap().board;
    let protect = |session: &mut crate::Session, protection: Value| {
        let params = json!({"board":target,"board_default":true,"protection":protection,"expected_revision":session.revision()});
        session.apply(crate::SET_VIA_PROTECTION, &params).unwrap();
    };
    protect(&mut session, json!("tented"));
    let (protected, protected_path, protected_board) = save(&session);
    assert_eq!(protected_board["format"], VIA_PROTECTION_BOARD_FORMAT);
    assert_eq!(encode_documents(decode_documents(&protected).unwrap()).unwrap(), protected);
    let mut lowered = protected.clone();
    let protected_text = String::from_utf8(protected[&protected_path].clone()).unwrap();
    lowered.insert(protected_path, protected_text.replacen(VIA_PROTECTION_BOARD_FORMAT, WINDOWED_PASTE_BOARD_FORMAT, 1).into_bytes());
    assert!(decode_documents(&lowered).unwrap_err().contains("format 68"));
    protect(&mut session, Value::Null);
    assert_eq!(save(&session).0, saved, "clearing the protection restores the windowed board's bytes");

    let text = String::from_utf8(saved[&path].clone()).unwrap();
    for older in [LOCAL_NETS_BOARD_FORMAT, PAD_OVERRIDE_BOARD_FORMAT] {
        let mut changed = saved.clone();
        changed.insert(path.clone(), text.replacen(board["format"].as_str().unwrap(), older, 1).into_bytes());
        let error = decode_documents(&changed).unwrap_err();
        assert!(error.contains("require board format 67"), "unexpected error for {older}: {error}");
    }

    // Removing the list keeps the sparse override in board format 60, and format 67 alone is refused.
    let mut single = default.clone();
    single.pad_stack = Some(Box::new(PadStack { mounting_paste: Some(LayerFeature::Shape { land: window(0, 0) }), ..PadStack::default() }));
    session.apply(SET_PAD_PROPERTIES, &json!({"footprint":id,"pad":"1","properties":single,"expected_revision":session.revision()})).unwrap();
    let (unwindowed, path, board) = save(&session);
    assert_eq!(board["format"], PAD_OVERRIDE_BOARD_FORMAT);
    let mut raised = unwindowed.clone();
    let text = String::from_utf8(unwindowed[&path].clone()).unwrap();
    raised.insert(path, text.replacen(PAD_OVERRIDE_BOARD_FORMAT, WINDOWED_PASTE_BOARD_FORMAT, 1).into_bytes());
    assert!(decode_documents(&raised).unwrap_err().contains("format 67 requires one"));
}

/// A refused `properties` value names every missing property, the unreadable one or the broken
/// geometry rule, and changes nothing (#2189).
#[test]
fn a_refused_pad_names_the_problem() {
    use crate::{board::track::tests::view, persistence::encode_packed};
    use serde_json::json;

    let (mut session, id, _) = place_windowed(windowed_resistor());
    let default = view(&session).pad_properties(&id, "1").unwrap().default.clone();
    let mut pad = serde_json::to_value(&default).unwrap();
    pad.as_object_mut().unwrap().remove("pad_stack");
    pad.as_object_mut().unwrap().remove("corner_radius_nm");
    pad["shape"] = json!("rectangle");
    let revision = session.revision();
    let saved = encode_packed(session.snapshot().unwrap()).unwrap();
    let mut refusal = |properties: serde_json::Value| {
        let params = json!({"footprint":id,"pad":"1","properties":properties,"expected_revision":revision});
        match session.apply(SET_PAD_PROPERTIES, &params) {
            Err(crate::CommandError::InvalidParams(message)) => message,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        refusal(json!({"width_nm":700_000,"number":"1"})),
        "`properties` must describe the complete pad; missing: center, height_nm, rotation, shape, copper"
    );
    assert_eq!(refusal(json!("pad")), "`properties` must be an object with the complete pad, or null to reset it");
    let cases = [
        (json!({"colour":"red"}), "pad: colour: unknown field"),
        (json!({"shape":"star"}), "pad: shape: unknown variant `star`"),
        (json!({"width_nm":"wide"}), "pad: width_nm: invalid type"),
        (json!({"center":{"x_nm":0}}), "pad: center: missing field `y_nm`"),
        (json!({"width_nm":0}), "from 1 to 100000000"),
        (json!({"rotation":360}), "rotation from 0 to 359"),
        (json!({"shape":"rounded_rectangle"}), "needs corner_radius_nm"),
        (json!({"shape":"circle","width_nm":500_000,"height_nm":600_000}), "equal width_nm and height_nm"),
        (json!({"corner_radius_nm":10_000}), "only a rounded_rectangle takes"),
        (json!({"drill_nm":300_000}), "needs copper all_copper"),
        (json!({"copper":"all_copper"}), "needs drill_nm or plated_slot"),
        (json!({"copper":"all_copper","drill_nm":90_000_000}), "enclose the hole"),
        (json!({"pad_stack":{}}), "pad_stack has an empty"),
        (
            json!({"pad_stack":{"mounting_mask":{"kind":"omitted"}},"machining":[{"kind":"counterbore","side":"mounting","diameter_nm":600_000,"depth_nm":100_000}]}),
            "machining needs drill_nm",
        ),
    ];
    for (change, expected) in cases {
        let mut properties = pad.clone();
        for (name, value) in change.as_object().unwrap() {
            properties[name] = value.clone();
        }
        let message = refusal(properties);
        assert!(message.starts_with("`properties` must describe a") && message.contains(expected), "{change}: {message}");
    }
    // These describe a valid pad, but not a replacement for this one.
    let differing = [
        ("number", json!({"number":"2"})),
        ("center", json!({"center":{"x_nm":default.center.x_nm + 1,"y_nm":default.center.y_nm}})),
        ("copper", json!({"copper":"all_copper","drill_nm":300_000})),
    ];
    for (name, change) in differing {
        let mut properties = pad.clone();
        for (name, value) in change.as_object().unwrap() {
            properties[name] = value.clone();
        }
        assert_eq!(refusal(properties), format!("`properties` must keep the {name} of the pad in the footprint definition"));
    }
    assert_eq!(encode_packed(session.snapshot().unwrap()).unwrap(), saved);
}

/// Discovery names every pad property a client can send, and its example is a valid pad.
#[test]
fn the_properties_description_covers_every_pad_property() {
    use serde_json::json;

    let unknown = serde_json::from_value::<crate::board::definition::RectPad>(json!({"?":0})).unwrap_err().to_string();
    let names: Vec<_> = unknown.split('`').skip(3).step_by(2).collect();
    assert!(names.len() >= 15 && names.contains(&"pad_stack"), "{unknown}");
    let command = crate::command(SET_PAD_PROPERTIES).unwrap().to_json();
    let described = command["params"]["properties"]["properties"]["description"].as_str().unwrap();
    for name in names {
        assert!(described.contains(name), "{name} is not described");
    }
    assert!(described.contains("90 degrees is 90000"), "{described}");
    let (_, example) = described.split_once("Example: ").unwrap();
    assert_eq!(check_properties(&serde_json::from_str(example).unwrap()), Ok(()));
}
