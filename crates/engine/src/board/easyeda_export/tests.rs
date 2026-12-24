#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use crate::easyeda_import::import_standalone;

/// A routed two-layer board with one placed two-pad footprint, a track, a via and a rectangular outline.
const SOURCE: &str = concat!(
    r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#,
    "\n",
    r#"{"type":"META","ticket":2,"id":"META"}||{"title":"Round Trip"}|"#,
    "\n",
    r#"{"type":"COMPONENT","ticket":3,"id":"comp1"}||{"layerId":1,"x":50,"y":25,"angle":90,"locked":false}|"#,
    "\n",
    r#"{"type":"ATTR","ticket":4,"id":"a1"}||{"parentId":"comp1","layerId":3,"key":"Designator","value":"R1","valueVisible":false,"fontFamily":"default","fontSize":40,"strokeWidth":4,"origin":"CENTER_MIDDLE","angle":0,"mirror":false}|"#,
    "\n",
    r#"{"type":"ATTR","ticket":5,"id":"a2"}||{"parentId":"comp1","layerId":3,"key":"Footprint","value":"fp1234567890abcdef","valueVisible":false,"fontFamily":"default","fontSize":40,"strokeWidth":4,"origin":"CENTER_MIDDLE","angle":0,"mirror":false}|"#,
    "\n",
    r#"{"type":"PAD_NET","ticket":6,"id":"[\"PAD_NET\",\"comp1\",\"1\",\"pad-a\"]"}||{"padNet":"SIG"}|"#,
    "\n",
    r#"{"type":"LINE","ticket":7,"id":"line-main"}||{"layerId":1,"netName":"SIG","startX":10,"startY":10,"endX":30,"endY":10,"width":10}|"#,
    "\n",
    r#"{"type":"VIA","ticket":8,"id":"via-main"}||{"netName":"SIG","ruleName":"","centerX":40,"centerY":25,"holeDiameter":12,"viaDiameter":24,"viaType":"NORMAL"}|"#,
    "\n",
    r#"{"type":"BOARD","ticket":9,"id":"BOARD"}||{"path":["R",0,50,100,50,0,0]}|"#,
    "\n",
    r#"{"type":"DOCHEAD","ticket":10}||{"docType":"FOOTPRINT","uuid":"fp1234567890abcdef"}|"#,
    "\n",
    r#"{"type":"PAD","ticket":11,"id":"pad-a"}||{"layerId":1,"num":"1","centerX":-20,"centerY":0,"padAngle":0,"defaultPad":{"padType":"RECT","width":40,"height":20},"specialPad":[],"padOffsetX":0,"padOffsetY":0,"relativeAngle":0,"padType":"NORMAL","unusedInnerLayers":[]}|"#,
    "\n",
    r#"{"type":"PAD","ticket":12,"id":"pad-b"}||{"layerId":12,"num":"2","centerX":20,"centerY":0,"padAngle":0,"hole":{"holeType":"ROUND","width":12,"height":12},"defaultPad":{"padType":"ELLIPSE","width":30,"height":30},"specialPad":[],"padOffsetX":0,"padOffsetY":0,"relativeAngle":0,"plated":true,"padType":"NORMAL","unusedInnerLayers":[]}|"#,
    "\n",
);

/// Importing, exporting and importing again keeps the footprint, its placement, the copper and the nets.
#[test]
fn an_imported_board_round_trips_through_the_export() {
    let first = import_standalone("Round Trip", SOURCE).unwrap();
    let view = first.project.boards().next().unwrap();
    let export = view.easyeda_pro().unwrap();
    assert_eq!(export.file.name, "Round_Trip-Board.epru".replace("Board", &file_part_of(view.name())));
    assert_eq!(export.counts["components"], 1);
    assert_eq!(export.counts["footprints"], 1);
    assert_eq!(export.counts["tracks"], 1);
    assert_eq!(export.counts["vias"], 1);

    let second = import_standalone("Round Trip", &export.file.contents).unwrap();
    let again = second.project.boards().next().unwrap();
    let (a, b) = (first.project.boards().next().unwrap(), again);
    assert_eq!(a.tracks().len(), b.tracks().len());
    assert_eq!(a.vias().len(), b.vias().len());
    let (fa, fb) = (a.footprints().next().unwrap(), b.footprints().next().unwrap());
    assert_eq!(fa.reference, fb.reference);
    assert_eq!(fa.rotation, fb.rotation);
    assert_eq!(fa.pads.len(), fb.pads.len());
    assert!((fa.position.x_nm - fb.position.x_nm).abs() <= 3 && (fa.position.y_nm - fb.position.y_nm).abs() <= 3);
    assert_eq!(fa.pads.iter().map(|pad| pad.drill_nm).collect::<Vec<_>>(), fb.pads.iter().map(|pad| pad.drill_nm).collect::<Vec<_>>());
    assert_eq!(a.tracks()[0].width_nm, b.tracks()[0].width_nm);
    // The same board gives the same bytes.
    assert_eq!(export.file.contents, first.project.boards().next().unwrap().easyeda_pro().unwrap().file.contents);
}

/// Mask and paste expansions on pads become pad-stack features on import and are written back as
/// the same expansions, so a board with them exports and reads back with identical pad stacks.
#[test]
fn pad_mask_and_paste_expansions_round_trip() {
    let source = SOURCE
        .replacen(
            r#""relativeAngle":0,"padType":"NORMAL""#,
            r#""relativeAngle":0,"topSolderExpansion":2,"topPasteExpansion":-1,"padType":"NORMAL""#,
            1,
        )
        .replacen(r#""num":"2","#, r#""num":"2","topSolderExpansion":1.5,"bottomSolderExpansion":3,"#, 1);
    let first = import_standalone("Round Trip", &source).unwrap();
    let a = first.project.boards().next().unwrap();
    let fa = a.footprints().next().unwrap();
    assert!(
        fa.pads.iter().all(|pad| pad.stack.is_some()),
        "the import should carry the expansions as pad stacks: {:?} {:?}",
        fa.pads.iter().map(|pad| pad.stack.is_some()).collect::<Vec<_>>(),
        first.report
    );
    let export = a.easyeda_pro().expect("a pad stack made only of expansions exports");
    let second = import_standalone("Round Trip", &export.file.contents).unwrap();
    let b = second.project.boards().next().unwrap();
    let fb = b.footprints().next().unwrap();
    assert_eq!(fa.pads.iter().map(|pad| pad.stack.clone()).collect::<Vec<_>>(), fb.pads.iter().map(|pad| pad.stack.clone()).collect::<Vec<_>>());
}

/// A non-plated round hole and a turned non-plated slot are written as unplated pads and read
/// back as the same mechanical features.
#[test]
fn non_plated_holes_and_slots_round_trip() {
    let source = SOURCE.replacen(
        r#"{"type":"PAD","ticket":12,"id":"pad-b"}"#,
        concat!(
            r#"{"type":"PAD","ticket":13,"id":"npth"}||{"layerId":12,"num":"","centerX":0,"centerY":30,"padAngle":0,"hole":{"holeType":"ROUND","width":20,"height":20},"defaultPad":{"padType":"ELLIPSE","width":20,"height":20},"specialPad":[],"padOffsetX":0,"padOffsetY":0,"relativeAngle":0,"plated":false,"padType":"NORMAL","unusedInnerLayers":[]}|"#,
            "\n",
            r#"{"type":"PAD","ticket":14,"id":"slot"}||{"layerId":12,"num":"","centerX":0,"centerY":-30,"padAngle":30,"hole":{"holeType":"SLOT","width":40,"height":16},"defaultPad":{"padType":"OVAL","width":40,"height":16},"specialPad":[],"padOffsetX":0,"padOffsetY":0,"relativeAngle":0.5,"plated":false,"padType":"NORMAL","unusedInnerLayers":[]}|"#,
            "\n",
            r#"{"type":"PAD","ticket":12,"id":"pad-b"}"#
        ),
        1,
    );
    let first = import_standalone("Round Trip", &source).unwrap();
    let a = first.project.boards().next().unwrap();
    let definition = |board: &crate::board::Board| board.definition_for(&board.footprints[0]).unwrap().clone();
    let export = a.easyeda_pro().expect("non-plated features export");
    let second = import_standalone("Round Trip", &export.file.contents).unwrap();
    let (before, after) = (definition(&first.project.board), definition(&second.project.board));
    assert_eq!((before.non_plated_holes.len(), before.mechanical_slots.len()), (1, 1));
    assert_eq!(before.non_plated_holes, after.non_plated_holes);
    assert_eq!(before.mechanical_slots, after.mechanical_slots);
}

/// Openings the file has no field for are refused: an opposite-face mask opening on a surface
/// pad, and mask or paste process margins. A zone-connection setting alone still exports.
#[test]
fn unwritable_openings_are_refused() {
    use crate::board::{pad_process::Process, padstack};
    let surface = refused_after(|board| {
        let key = board.footprints[0].key().unwrap();
        let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.pads[0].pad_stack =
            Some(Box::new(padstack::PadStack { opposite_mask: Some(padstack::LayerFeature::Omitted), ..Default::default() }));
    });
    assert!(surface.contains("pad 1") && surface.contains("per-layer"), "{surface}");
    let margins = refused_after(|board| {
        let key = board.footprints[0].key().unwrap();
        let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.pads[1].process = Some(Process { mask_margin_nm: Some(100_000), ..Default::default() });
    });
    assert!(margins.contains("pad 2") && margins.contains("process margins"), "{margins}");
    // The stack those margins derive is not a board-local override, so no such reason is given.
    assert!(!margins.contains("override"), "{margins}");
}

/// A drill and land that differ natively but round to one mil value would reimport without
/// copper, so the pad is refused and no file is produced.
#[test]
fn a_ring_lost_to_rounding_is_refused() {
    let error = refused_after(|board| {
        let key = board.footprints[0].key().unwrap();
        let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        let pad = &mut definition.pads[0];
        (pad.width_nm, pad.height_nm, pad.drill_nm) = (100_001, 100_001, Some(100_000));
        pad.shape = crate::board::definition::PadShape::Circle;
        pad.corner_radius_nm = 0;
        pad.copper = crate::board::definition::CopperBinding::AllCopper;
    });
    assert!(error.contains("annular ring"), "{error}");
}

/// The file name part of a board name, as the export writes it.
fn file_part_of(name: &str) -> String {
    crate::board::fabrication::file_part(name)
}

/// Import the round-trip board, let `change` edit its native board, and return the export error.
fn refused_after(change: impl FnOnce(&mut crate::board::Board)) -> String {
    let mut imported = import_standalone("Round Trip", SOURCE).unwrap();
    let project = std::sync::Arc::make_mut(&mut imported.project);
    change(std::sync::Arc::make_mut(&mut project.board));
    project.boards().next().unwrap().easyeda_pro().unwrap_err()
}

/// A board-local pad override that changes only the pad shape would be exported as the library
/// pad, so the export refuses it by pad address.
#[test]
fn a_pad_shape_override_is_refused() {
    let error = refused_after(|board| {
        let definition = board.definition_for(&board.footprints[0]).unwrap().clone();
        let mut pad = definition.pads[0].clone();
        pad.shape = crate::board::definition::PadShape::Oval;
        board.footprints[0].pad_overrides.insert(pad.number.clone(), pad);
    });
    assert!(error.contains("R1 pad 1") && error.contains("override"), "{error}");
}

/// A finished-diameter tolerance on a non-plated hole has no EasyEDA form, so it is refused.
#[test]
fn a_non_plated_hole_with_a_tolerance_is_refused() {
    let error = refused_after(|board| {
        let key = board.footprints[0].key().unwrap();
        let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.non_plated_holes.push(crate::board::definition::CircularNpth {
            center: crate::schematic::Point { x_nm: 0, y_nm: 0 },
            diameter_nm: 1_000_000,
            machining: Vec::new(),
            finished_hole: Some(crate::board::finished_hole::FinishedHole { tolerance: None, press_fit: false }),
        });
    });
    assert!(error.contains("non-plated hole 1") && error.contains("tolerance"), "{error}");
}

/// A routed arc would leave an open connection in the file, so the export refuses it.
#[test]
fn routed_arcs_are_refused() {
    let error = refused_after(|board| {
        let layer = board.tracks[0].layer;
        let at = |x_nm, y_nm| crate::schematic::Point { x_nm, y_nm };
        board.arcs.push(crate::board::arc::ArcTrack {
            id: uuid::Uuid::from_u128(7),
            layer,
            width_nm: 254_000,
            center: at(0, 0),
            start: at(1_000_000, 0),
            end: at(0, 1_000_000),
            direction: crate::board::arc::Direction::Clockwise,
        });
    });
    assert!(error.contains("circular tracks"), "{error}");
}

/// Only the nominal drill is written, so a plated round pad with press-fit data is refused.
#[test]
fn a_finished_hole_pad_is_refused() {
    let error = refused_after(|board| {
        let key = board.footprints[0].key().unwrap();
        let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.pads[1].finished_hole = Some(crate::board::finished_hole::FinishedHole { tolerance: None, press_fit: true });
    });
    assert!(error.contains("pad 2") && error.contains("press-fit"), "{error}");
}

/// Every via is written as a through via, so a blind or buried one would come back touching layers
/// it never reached: the export refuses the board and names the via. A through via still exports.
#[test]
fn a_blind_or_buried_via_is_refused_by_name() {
    let mut named = String::new();
    let error = refused_after(|board| {
        let layers = [1_000_000, 1_000_001, 1_000_002].map(uuid::Uuid::from_u128);
        board.vias[0].span = crate::board::via_span::ViaSpan::between(layers[0], layers[1], &layers).unwrap();
        named = board.vias[0].id.to_string();
    });
    assert!(error.contains("EasyEDA Pro export") && error.contains(&named), "{error}");
    let imported = import_standalone("Round Trip", SOURCE).unwrap();
    assert!(imported.project.boards().next().unwrap().easyeda_pro().is_ok(), "a through via exports");
}

/// A castellated pad would lose its half-cut intent, so it is refused.
#[test]
fn a_castellated_pad_is_refused() {
    let error = refused_after(|board| {
        let key = board.footprints[0].key().unwrap();
        let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.pads[1].castellated = true;
    });
    assert!(error.contains("pad 2") && error.contains("castellated"), "{error}");
}

/// A pour that connects separate routed islands would be omitted by the export and change
/// connectivity, so the board is refused rather than written with a zone finding.
#[test]
fn a_zone_that_connects_separate_islands_is_refused() {
    let session = crate::board::fill::tests::fixture(crate::board::zones::Connection::Solid, 0);
    let project = session.project().unwrap();
    let view = project.boards().next().unwrap();
    let error = view.easyeda_pro().unwrap_err();
    assert!(error.contains("separate routed copper islands") && error.contains("does not write pours"), "{error}");
}

/// EasyEDA layer codes stop at 34 copper layers, so a thicker stackup is refused.
#[test]
fn more_than_34_copper_layers_are_refused() {
    for count in [36, 64] {
        let error = refused_after(|board| {
            board.setup = Some(crate::board::setup::BoardSetup::preset(count).unwrap());
        });
        assert!(error.contains("34 copper layers") && error.contains(&count.to_string()), "{error}");
    }
}

/// Plugging or filling a via cannot be written as an ordinary via, whether the requirement is
/// on the via or inherited from the board default.
#[test]
fn via_filling_and_capping_are_refused() {
    use crate::board::via_protection::ViaProtection;
    for protection in [ViaProtection::Plugged, ViaProtection::Filled, ViaProtection::FilledCapped] {
        let inherited = refused_after(|board| board.via_protection = Some(protection));
        assert!(inherited.contains("plugging") && inherited.contains("filling"), "{protection:?}: {inherited}");
        let direct = refused_after(|board| {
            board.via_protection = None;
            board.vias[0].protection = Some(protection);
        });
        assert!(direct.contains("plugging") && direct.contains("filling"), "{protection:?}: {direct}");
    }
    // Open and tented requirements remain exportable in this slice.
    for protection in [ViaProtection::Open, ViaProtection::TentedTop, ViaProtection::TentedBottom, ViaProtection::Tented] {
        let mut imported = import_standalone("Round Trip", SOURCE).unwrap();
        let project = std::sync::Arc::make_mut(&mut imported.project);
        std::sync::Arc::make_mut(&mut project.board).via_protection = Some(protection);
        assert!(project.boards().next().unwrap().easyeda_pro().is_ok(), "{protection:?}");
    }
}

/// A tenting requirement has no place in the file, so the findings name it.
#[test]
fn omitted_via_tenting_is_reported() {
    let imported = import_standalone("Tented", SOURCE).unwrap();
    let reported = |project: &crate::Project| {
        let export = project.boards().next().unwrap().easyeda_pro().unwrap();
        export.findings.iter().any(|finding| finding["kind"] == "via_protection" && finding["count"] == 1)
    };
    let mut project = (*imported.project).clone();
    assert!(!reported(&project));
    std::sync::Arc::make_mut(&mut project.board).via_protection = Some(super::ViaProtection::Tented);
    assert!(reported(&project));
}
