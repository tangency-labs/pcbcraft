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
    pad.opposite_copper = Some(opposite);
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
        locked: false,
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
