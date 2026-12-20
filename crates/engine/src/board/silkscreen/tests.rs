use super::*;
use crate::{
    PLACE_FOOTPRINT, PLACE_SYMBOL, SET_SILKSCREEN, Session,
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
};
use serde_json::json;

/// Build a physical placement through public commands, without relying on saved file edits.
fn session() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true,})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let symbol = s.project().unwrap().symbols()[0].id();
    s.apply(
        PLACE_FOOTPRINT,
        &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    s
}

/// Physical settings are one undoable board edit, survive both storage forms, and reject stale,
/// foreign-board or malformed requests without changing geometry, history or document bytes.
#[test]
fn settings_are_atomic_undoable_and_persistent() {
    let mut s = session();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    s.apply(SET_SILKSCREEN, &json!({"settings":Settings::default(),"expected_revision":revision})).unwrap();
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    let style = json!({"text_height_nm":1_200_000,"stroke_width_nm":180_000,"pad_clearance_nm":400_000});
    s.apply(SET_SILKSCREEN, &json!({"settings":style,"expected_revision":revision})).unwrap();
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(std::str::from_utf8(&after[&crate::persistence::test_board_path(&after)]).unwrap().contains(crate::persistence::CURRENT_BOARD_FORMAT));
    assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);
    assert_eq!(encode_documents(decode_packed(&encode_packed(s.snapshot().unwrap()).unwrap()).unwrap().project).unwrap(), after);
    assert_eq!(s.inspect()["project"]["board"]["silkscreen"], style);
    let board = s.project().unwrap().board_view(s.project().unwrap().board_target().unwrap()).unwrap();
    assert_eq!(board.silkscreen().stroke_width_nm, 180_000);
    assert!(board.footprints().next().unwrap().graphics.iter().filter_map(|g| g.stroke_nm).all(|width| width == 180_000));
    let current = s.revision();
    for params in [
        json!({"settings":style,"expected_revision":revision}),
        json!({"settings":style,"board":"00000000-0000-0000-0000-000000000001","expected_revision":current}),
        json!({"settings":{"text_height_nm":1_000_000,"stroke_width_nm":600_000,"pad_clearance_nm":250_000},"expected_revision":current}),
        json!({"settings":{"text_height_nm":0,"stroke_width_nm":150_000,"pad_clearance_nm":250_000},"expected_revision":current}),
    ] {
        assert!(s.apply(SET_SILKSCREEN, &params).is_err());
        assert_eq!(s.revision(), current);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
    }
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
    assert!(crate::persistence::encode(s.snapshot().unwrap()).is_err());
}

/// Ink keeps the requested physical height; clipping accounts for both line thickness and pad
/// clearance rather than drawing a thin-looking stroke across exposed copper.
#[test]
fn lettering_height_and_silk_to_pad_clearance_are_physical() {
    let style = Settings::default();
    let paths = lettering("H1", 0, style);
    let low = paths.iter().flatten().map(|p| p.y_nm).min().unwrap();
    let high = paths.iter().flatten().map(|p| p.y_nm).max().unwrap();
    assert_eq!(high - low + style.stroke_width_nm, style.text_height_nm);
    let mut pad = super::super::definition::basic_components("resistor-0402").unwrap().pads[0].clone();
    pad.center = Point { x_nm: 0, y_nm: 0 };
    pad.width_nm = 2_000_000;
    pad.height_nm = 2_000_000;
    pad.rotation = 0;
    let clipped = clipped(vec![vec![Point { x_nm: -3_000_000, y_nm: 0 }, Point { x_nm: 3_000_000, y_nm: 0 }]], &[pad], style);
    assert_eq!(
        clipped,
        vec![
            vec![Point { x_nm: -3_000_000, y_nm: 0 }, Point { x_nm: -1_325_000, y_nm: 0 }],
            vec![Point { x_nm: 1_325_000, y_nm: 0 }, Point { x_nm: 3_000_000, y_nm: 0 }]
        ]
    );
}

/// Q's descender must stay intact above the footprint instead of being clipped away near pad 3,
/// which would change the visible reference from Q1 to O1.
#[test]
fn technical_reference_retains_the_q_tail_above_sot23() {
    let mut s = session();
    s.apply(PLACE_SYMBOL, &json!({"definition":"npn","x_nm":30_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let symbol = s.project().unwrap().symbols().last().unwrap().id();
    s.apply(
        PLACE_FOOTPRINT,
        &json!({"symbol":symbol,"definition":"sot23","mapping":{"1":"1","2":"2","3":"3"},"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let project = s.project().unwrap();
    let footprint = project.board_view(project.board_target().unwrap()).unwrap().footprints().find(|f| f.reference == "Q1").unwrap();
    assert!(footprint.graphics.iter().any(|g| g.stroke_nm.is_some() && g.points.len() == 2 && g.points.iter().all(|p| p.y_nm < -1_350_000) && {
        let dx = g.points[1].x_nm - g.points[0].x_nm;
        let dy = g.points[1].y_nm - g.points[0].y_nm;
        dx.abs() > 150_000 && dy.abs() > 100_000 && dx.signum() == dy.signum()
    }));
}

/// The offset mounting land replaces the shared envelope used to clip ink.
#[test]
fn pad_stack_clips_silkscreen_at_the_offset_mounting_land() {
    use crate::board::padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack};
    let style = Settings::default();
    let mut pad = super::super::definition::basic_components("resistor-0402").unwrap().pads[0].clone();
    pad.center = Point { x_nm: 0, y_nm: 0 };
    pad.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride {
            layer: CopperSelector::Mounting,
            feature: LayerFeature::Shape {
                land: OffsetLand {
                    geometry: LandGeometry { width_nm: 2_000_000, rotation: 0, ..pad.land() },
                    offset: Point { x_nm: 1_200_000, y_nm: 0 },
                },
            },
        }],
        ..PadStack::default()
    }));
    let line = vec![vec![Point { x_nm: -3_000_000, y_nm: 0 }, Point { x_nm: 3_000_000, y_nm: 0 }]];
    assert_eq!(
        clipped(line, &[pad], style),
        vec![
            vec![Point { x_nm: -3_000_000, y_nm: 0 }, Point { x_nm: -125_000, y_nm: 0 }],
            vec![Point { x_nm: 2_525_000, y_nm: 0 }, Point { x_nm: 3_000_000, y_nm: 0 }],
        ]
    );
}

/// Square pad at `center` for clipping tests; only its bounds matter here.
fn test_pad(center: Point, size_nm: i64) -> super::super::definition::RectPad {
    use super::super::definition::{CopperBinding, PadShape, RectPad};
    RectPad {
        number: "1".into(),
        center,
        width_nm: size_nm,
        height_nm: size_nm,
        rotation: 0,
        shape: PadShape::Rectangle,
        copper: CopperBinding::ComponentSide,
        corner_radius_nm: 0,
        drill_nm: None,
        plated_slot: None,
        machining: Vec::new(),
        opposite_copper: None,
        pad_stack: None,
        process: None,
        castellated: false,
        finished_hole: None,
    }
}

/// Lettering away from every pad keeps each stroke as one polyline with its original vertices,
/// so curved letters such as R are not drawn as separately capped segments (#613).
#[test]
fn unclipped_lettering_keeps_its_polylines() {
    let style = Settings::default();
    let paths = lettering("REF", 0, style);
    let far = test_pad(Point { x_nm: 0, y_nm: 50_000_000 }, 1_000_000);
    assert_eq!(clipped(paths.clone(), &[far], style), paths);
    assert_eq!(clipped(paths.clone(), &[], style), paths);
}

/// A clearance box splits a path only where it cuts it; the visible parts on either side keep
/// their joins, and a path entirely inside the box disappears.
#[test]
fn clipping_splits_only_where_a_pad_cuts_the_path() {
    let style = Settings { text_height_nm: 1_000_000, stroke_width_nm: 100_000, pad_clearance_nm: 0, ..Settings::default() };
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    // Box spans x/y in [-550_000, 550_000] (pad half-size 500_000 plus half the stroke).
    let pad = test_pad(p(0, 0), 1_000_000);
    let path = vec![p(-3_000_000, 2_000_000), p(-3_000_000, 0), p(3_000_000, 0), p(3_000_000, 2_000_000)];
    assert_eq!(
        clipped(vec![path], std::slice::from_ref(&pad), style),
        vec![vec![p(-3_000_000, 2_000_000), p(-3_000_000, 0), p(-550_000, 0)], vec![p(550_000, 0), p(3_000_000, 0), p(3_000_000, 2_000_000)]]
    );
    let inside = vec![p(-100_000, 0), p(100_000, 0), p(100_000, 100_000)];
    assert!(clipped(vec![inside], std::slice::from_ref(&pad), style).is_empty());
    // Repeated vertices neither break a run nor survive as zero-length pieces.
    let repeated = vec![p(1_000_000, 1_000_000), p(1_000_000, 1_000_000), p(2_000_000, 1_000_000), p(2_000_000, 2_000_000)];
    assert_eq!(clipped(vec![repeated], &[pad], style), vec![vec![p(1_000_000, 1_000_000), p(2_000_000, 1_000_000), p(2_000_000, 2_000_000)]]);
}

/// Every whole-degree angle 0..360 maps to the exact expected readable half-plane for Off,
/// BottomOrRight and BottomOrLeft, on both front and back board faces and with local text rotations.
#[test]
fn text_readability_angles_cover_all_360_degrees_and_both_sides() {
    for deg in 0..360u16 {
        assert!(!TextReadability::Off.should_flip(deg), "Off must never flip at {deg}");

        let bor_flip = TextReadability::BottomOrRight.should_flip(deg);
        assert_eq!(bor_flip, (91..=270).contains(&deg), "BottomOrRight at {deg}");
        let bor_eff = if bor_flip { (deg + 180) % 360 } else { deg };
        assert!(!(91..=270).contains(&bor_eff), "BottomOrRight effective angle {bor_eff} from {deg} must be readable from bottom or right");

        let bol_flip = TextReadability::BottomOrLeft.should_flip(deg);
        assert_eq!(bol_flip, (90..270).contains(&deg), "BottomOrLeft at {deg}");
        let bol_eff = if bol_flip { (deg + 180) % 360 } else { deg };
        assert!(!(90..270).contains(&bol_eff), "BottomOrLeft effective angle {bol_eff} from {deg} must be readable from bottom or left");
    }

    for local in [0u16, 45, 90, 180, 270] {
        for fp in [0u16, 45, 90, 135, 180, 225, 270, 315] {
            let front = TextReadability::effective_rotation(fp, false, local);
            assert_eq!(front, (fp + local) % 360);
            let back = TextReadability::effective_rotation(fp, true, local);
            assert_eq!(back, (360 + local - fp) % 360);
            for mode in [TextReadability::Off, TextReadability::BottomOrRight, TextReadability::BottomOrLeft] {
                assert_eq!(mode.flips_footprint_text(fp, false, local), mode.should_flip(front));
                assert_eq!(mode.flips_footprint_text(fp, true, local), mode.should_flip(back));
            }
        }
    }
}

/// Millidegree readability honors sub-degree boundaries (90.001° flips under both choices;
/// 270.001° never flips) and handles all four `(bottom, mirrored)` combinations consistently.
#[test]
fn text_readability_millidegree_and_mirror_boundaries() {
    for (mdeg, bor, bol) in [
        (0, false, false),
        (89_500, false, false),
        (89_999, false, false),
        (90_000, false, true),
        (90_001, true, true),
        (90_500, true, true),
        (180_000, true, true),
        (269_500, true, true),
        (269_999, true, true),
        (270_000, true, false),
        (270_001, false, false),
        (270_500, false, false),
        (359_999, false, false),
    ] {
        assert!(!TextReadability::Off.should_flip_mdeg(mdeg), "Off must never flip at {mdeg}");
        assert_eq!(TextReadability::BottomOrRight.should_flip_mdeg(mdeg), bor, "BottomOrRight at {mdeg}");
        assert_eq!(TextReadability::BottomOrLeft.should_flip_mdeg(mdeg), bol, "BottomOrLeft at {mdeg}");
    }

    // All four (bottom, mirrored) combinations:
    // - front, unmirrored: viewed = (fp + local) % 360_000
    // - back, unmirrored: viewed = (local - fp) % 360_000
    // - back, mirrored (e.g. front-facing text on a back footprint): viewed = (fp - local) % 360_000
    // - front, mirrored (e.g. back-facing text on a front footprint): viewed = -(fp + local) % 360_000
    assert_eq!(TextReadability::effective_rotation_mdeg(0, false, 90_500, false), 90_500);
    assert_eq!(TextReadability::effective_rotation_mdeg(90, false, 0, false), 90_000);
    assert_eq!(TextReadability::effective_rotation_mdeg(90, true, 0, false), 270_000);
    assert_eq!(TextReadability::effective_rotation_mdeg(0, true, 90_500, false), 90_500);
    assert_eq!(TextReadability::effective_rotation_mdeg(90, true, 0, true), 90_000);
    assert_eq!(TextReadability::effective_rotation_mdeg(180, true, 90_000, true), 90_000);
    assert_eq!(TextReadability::effective_rotation_mdeg(90, false, 0, true), 270_000);
    assert_eq!(TextReadability::effective_rotation_mdeg(180, false, 0, true), 180_000);

    // 90.5° flips under BottomOrRight (unlike 90.0°), while 270.5° does not flip (unlike 270.0°).
    assert!(TextReadability::BottomOrRight.flips_footprint_text_mdeg(0, false, 90_500, false));
    assert!(!TextReadability::BottomOrRight.flips_footprint_text_mdeg(0, false, 90_000, false));
    assert!(!TextReadability::BottomOrRight.flips_footprint_text_mdeg(0, false, 270_500, false));
    assert!(TextReadability::BottomOrRight.flips_footprint_text_mdeg(0, false, 270_000, false));
    // Back face with local 90.5° and fp=0° also views as 90.5° and flips under both choices.
    assert!(TextReadability::BottomOrRight.flips_footprint_text_mdeg(0, true, 90_500, false));
    assert!(TextReadability::BottomOrLeft.flips_footprint_text_mdeg(0, true, 90_500, false));
}

/// Keeping designators readable flips rotated reference graphics in place in BoardView and
/// matches Gerber Silkscreen output identically, without changing stored footprint rotations or
/// text overrides. Turning readability back off restores the original artwork and saved bytes.
#[test]
fn text_readability_flips_view_and_gerber_without_changing_part_rotation() {
    use crate::board::{definition::GraphicPurpose, setup::Side};

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    // Draw a closed outline so Gerber export runs on the exact same board snapshot.
    let outline_layer = {
        let project = s.project().unwrap();
        project
            .board_view(project.board_target().unwrap())
            .unwrap()
            .layers()
            .into_iter()
            .find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline)
            .unwrap()
            .id
    };
    s.apply(
        crate::ADD_DRAWING,
        &json!({
            "layer": outline_layer,
            "points": [
                {"x_nm": -20_000_000, "y_nm": -20_000_000},
                {"x_nm": 80_000_000, "y_nm": -20_000_000},
                {"x_nm": 80_000_000, "y_nm": 40_000_000},
                {"x_nm": -20_000_000, "y_nm": 40_000_000},
            ],
            "closed": true,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();

    // Place 5 front parts (0, 90, 180, 270, 135) and 4 back parts (0, 90, 180, 270), plus two
    // parts whose designator carries its own stored text rotation (180 on the front, 90 on the back).
    let cases: &[(u16, bool, i64, i64)] = &[
        (0, false, 0, 0),
        (90, false, 15_000_000, 0),
        (180, false, 30_000_000, 0),
        (270, false, 45_000_000, 0),
        (135, false, 60_000_000, 0),
        (0, true, 0, 20_000_000),
        (90, true, 15_000_000, 20_000_000),
        (180, true, 30_000_000, 20_000_000),
        (270, true, 45_000_000, 20_000_000),
        (0, false, 60_000_000, 20_000_000),
        (0, true, 70_000_000, 30_000_000),
    ];
    let text_rotations: &[u16] = &[0, 0, 0, 0, 0, 0, 0, 0, 0, 180, 90];
    let mut ids = Vec::new();
    for (&(rotation, bottom, x_nm, y_nm), &text_rotation) in cases.iter().zip(text_rotations) {
        let side = if bottom { "back" } else { "front" };
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x_nm,"y_nm":y_nm,"expected_revision":s.revision()})).unwrap();
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        s.apply(
            PLACE_FOOTPRINT,
            &json!({
                "symbol": symbol,
                "definition": "resistor-0402",
                "mapping": {"1":"1","2":"2"},
                "x_nm": x_nm,
                "y_nm": y_nm,
                "expected_revision": s.revision()
            }),
        )
        .unwrap();
        let fp_id = s.project().unwrap().board.footprints().last().unwrap().id;
        s.apply(
            crate::SET_FOOTPRINT_TRANSFORM,
            &json!({
                "footprint": format!("footprint-{fp_id}"),
                "x_nm": x_nm,
                "y_nm": y_nm,
                "rotation": rotation,
                "side": side,
                "expected_revision": s.revision()
            }),
        )
        .unwrap();
        if text_rotation != 0 {
            s.apply(
                crate::SET_FOOTPRINT_REFERENCE_TEXT,
                &json!({
                    "footprint": format!("footprint-{fp_id}"),
                    "appearance": {"rotation": text_rotation},
                    "expected_revision": s.revision()
                }),
            )
            .unwrap();
        }
        ids.push(fp_id);
    }
    let stored_text_rotation = |s: &Session, id: u64| -> Option<u16> {
        let fp = s.project().unwrap().board.footprints().iter().find(|f| f.id == id).unwrap();
        fp.reference_text.as_ref().and_then(|text| text.rotation)
    };
    for (&id, &text_rotation) in ids.iter().zip(text_rotations) {
        assert_eq!(stored_text_rotation(&s, id), (text_rotation != 0).then_some(text_rotation));
    }

    let baseline_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let fabrication_files = |s: &Session| -> Vec<(String, String)> {
        let project = s.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        view.fabrication().unwrap().files.iter().map(|f| (f.name.clone(), f.contents.clone())).collect()
    };
    let baseline_fabrication = fabrication_files(&s);
    assert!(baseline_fabrication.iter().any(|(name, _)| name.ends_with("Silkscreen_Top.gbr")));
    assert!(baseline_fabrication.iter().any(|(name, _)| name.ends_with("Silkscreen_Bottom.gbr")));
    let ref_points = |s: &Session, id: u64| -> Vec<Vec<Point>> {
        let project = s.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let key = format!("footprint-{id}");
        let fp = view.footprints().find(|f| f.id == key).unwrap();
        fp.graphics.iter().filter(|g| g.reference).map(|g| g.points.clone()).collect()
    };
    let bounds = |paths: &[Vec<Point>]| -> (i64, i64, i64, i64) {
        let mut pts = paths.iter().flatten();
        let first = pts.next().unwrap();
        pts.fold((first.x_nm, first.y_nm, first.x_nm, first.y_nm), |(l, t, r, b), p| (l.min(p.x_nm), t.min(p.y_nm), r.max(p.x_nm), b.max(p.y_nm)))
    };
    // Vector from the first glyph stroke centroid to the last glyph stroke centroid ("R" -> digit).
    // When viewed from the mounting face (mirroring X for back-side parts), a readable designator
    // has positive reading projection along the allowed reading direction.
    let reading_vec = |paths: &[Vec<Point>], bottom: bool| -> (f64, f64) {
        let centroid = |path: &[Point]| -> (f64, f64) {
            let n = path.len() as f64;
            let sx: f64 = path.iter().map(|p| p.x_nm as f64).sum();
            let sy: f64 = path.iter().map(|p| p.y_nm as f64).sum();
            (sx / n, sy / n)
        };
        let (x0, y0) = centroid(paths.first().unwrap());
        let (x1, y1) = centroid(paths.last().unwrap());
        let dx = if bottom { -(x1 - x0) } else { x1 - x0 };
        let dy = -(y1 - y0); // convert board Y-down to visual Y-up
        (dx, dy)
    };

    let off_paths: Vec<_> = ids.iter().map(|&id| ref_points(&s, id)).collect();

    for mode in [TextReadability::BottomOrRight, TextReadability::BottomOrLeft] {
        let settings = Settings { text_readability: mode, ..Settings::default() };
        s.apply(SET_SILKSCREEN, &json!({"settings": settings, "expected_revision": s.revision()})).unwrap();

        // Stored footprint rotations, sides and designator text rotations must never mutate.
        for ((&id, &(rotation, bottom, _, _)), &text_rotation) in ids.iter().zip(cases).zip(text_rotations) {
            let fp = s.project().unwrap().board.footprints().iter().find(|f| f.id == id).unwrap();
            assert_eq!(fp.rotation, rotation, "stored rotation must remain {rotation}");
            assert_eq!(fp.bottom, bottom, "stored side must remain {bottom}");
            assert_eq!(stored_text_rotation(&s, id), (text_rotation != 0).then_some(text_rotation), "stored text rotation must remain");
        }

        // Check every footprint's resolved reference graphics: ink envelope preserved, exact 180°
        // in-place flip when required, and readable direction on both front and back sides.
        for (((&id, &(rotation, bottom, _, _)), base), &text_rotation) in ids.iter().zip(cases).zip(&off_paths).zip(text_rotations) {
            let paths = ref_points(&s, id);
            let (left, top, right, bottom_y) = bounds(base);
            let (l2, t2, r2, b2) = bounds(&paths);
            // Text and part turns add up (their parity does not depend on the side).
            let turn = (rotation + text_rotation) % 360;
            if turn % 90 == 0 {
                assert_eq!((l2, t2, r2, b2), (left, top, right, bottom_y), "flipping must preserve ink bounds at rot={rotation} bottom={bottom}");
            } else {
                assert!(((r2 - l2) - (right - left)).abs() <= 2, "oblique ink width changed at rot={rotation}");
                assert!(((b2 - t2) - (bottom_y - top)).abs() <= 2, "oblique ink height changed at rot={rotation}");
            }
            let should_flip = mode.flips_footprint_text(rotation, bottom, text_rotation);
            if should_flip {
                assert_ne!(paths, *base, "expected flip for {mode:?} at rot={rotation} text={text_rotation} bottom={bottom}");
                let (sx, sy) = if turn % 90 == 0 {
                    (left + right, top + bottom_y)
                } else {
                    (paths[0][0].x_nm + base[0][0].x_nm, paths[0][0].y_nm + base[0][0].y_nm)
                };
                let tol = if turn % 90 == 0 { 0 } else { 2 };
                for (got_path, base_path) in paths.iter().zip(base) {
                    assert_eq!(got_path.len(), base_path.len());
                    for (g, b) in got_path.iter().zip(base_path) {
                        assert!((g.x_nm + b.x_nm - sx).abs() <= tol);
                        assert!((g.y_nm + b.y_nm - sy).abs() <= tol);
                    }
                }
            } else {
                assert_eq!(paths, *base, "expected no flip for {mode:?} at rot={rotation} bottom={bottom}");
            }
            let (dx, dy) = reading_vec(&paths, bottom);
            if turn % 180 == 90 {
                match mode {
                    TextReadability::BottomOrRight => {
                        assert!(dy > 100_000.0, "BottomOrRight expected vertical-up at rot={rotation} bottom={bottom}, got ({dx:.1}, {dy:.1})");
                    }
                    TextReadability::BottomOrLeft => {
                        assert!(dy < -100_000.0, "BottomOrLeft expected vertical-down at rot={rotation} bottom={bottom}, got ({dx:.1}, {dy:.1})");
                    }
                    TextReadability::Off => {}
                }
            } else {
                assert!(dx > 100_000.0, "{mode:?} expected dx>0 at rot={rotation} bottom={bottom}, got ({dx:.1}, {dy:.1})");
            }
        }

        // Saving and reopening with the setting enabled leaves every stored footprint record
        // byte-identical to before the setting was turned on.
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        let decoded = decode_documents(&saved).unwrap();
        assert_eq!(decoded.board.silkscreen, Some(settings), "decoded readability for {mode:?}");
        let reopened = encode_documents(decoded).unwrap();
        let board_path = crate::persistence::test_board_path(&baseline_docs);
        let base_board: serde_json::Value = serde_json::from_slice(&baseline_docs[&board_path]).unwrap();
        let reopened_board: serde_json::Value = serde_json::from_slice(&reopened[&board_path]).unwrap();
        assert_eq!(
            serde_json::to_vec(&reopened_board["footprints"]).unwrap(),
            serde_json::to_vec(&base_board["footprints"]).unwrap(),
            "stored footprint records must stay byte-identical after save and reopen for {mode:?}"
        );

        // Compare the entire ordered plot on each side, including pen lifts between strokes.
        let project = s.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let fab = view.fabrication().unwrap();
        let frame = fab.origin.frame();
        let front_gerber = fab.files.iter().find(|f| f.name.ends_with("Silkscreen_Top.gbr")).map(|f| f.contents.as_str()).unwrap();
        let back_gerber = fab.files.iter().find(|f| f.name.ends_with("Silkscreen_Bottom.gbr")).map(|f| f.contents.as_str()).unwrap();
        for (side, gerber) in [(Side::Front, front_gerber), (Side::Back, back_gerber)] {
            let mut expected = Vec::new();
            for graphic in view.footprints().flat_map(|fp| fp.graphics) {
                if graphic.purpose != GraphicPurpose::Silkscreen || graphic.side != side {
                    continue;
                }
                assert!(graphic.triangles.is_empty(), "fixture uses only strokes");
                let mut points = graphic.points;
                if graphic.closed && points.len() > 2 {
                    points.push(points[0]);
                }
                for (index, point) in points.iter().enumerate() {
                    let op = match (points.len(), index) {
                        (1, _) => "D03",
                        (_, 0) => "D02",
                        _ => "D01",
                    };
                    let out = frame.to_output(*point);
                    expected.push(format!("X{}Y{}{op}*", out.x_nm, out.y_nm));
                }
            }
            let records: Vec<_> = gerber.lines().filter(|line| line.starts_with('X')).collect();
            assert_eq!(records, expected, "{mode:?} {side:?} silkscreen plot");
        }
    }

    // Turning readability back off restores exact original artwork, drops back to the earlier
    // board format without `text_readability`, and undoing restores exact baseline bytes.
    s.apply(SET_SILKSCREEN, &json!({"settings": Settings::default(), "expected_revision": s.revision()})).unwrap();
    for (&id, base) in ids.iter().zip(&off_paths) {
        assert_eq!(ref_points(&s, id), *base);
    }
    // With the setting off again, every fabrication file (Gerber silkscreen included) is
    // byte-identical to the output from before the setting was ever turned on.
    assert_eq!(fabrication_files(&s), baseline_fabrication, "fabrication output must return to today's bytes with the setting off");
    let off_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let board_path = crate::persistence::test_board_path(&baseline_docs);
    let base_board: serde_json::Value = serde_json::from_slice(&baseline_docs[&board_path]).unwrap();
    let off_board: serde_json::Value = serde_json::from_slice(&off_docs[&board_path]).unwrap();
    assert_eq!(off_board["format"], base_board["format"]);
    assert!(off_board["silkscreen"].get("text_readability").is_none());
    assert_eq!(serde_json::to_vec(&off_board["footprints"]).unwrap(), serde_json::to_vec(&base_board["footprints"]).unwrap());
    for _ in 0..3 {
        s.apply("edit.undo", &json!(null)).unwrap();
    }
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), baseline_docs);
}

/// Non-default `text_readability` advances `board.json` to format 94, round-trips through folder
/// and packed `.pc` storage (including alongside format 88 solder mask rules), refuses earlier
/// headers and explicit `"off"`, and round-trips through `SetupProfile` (`pcbcraft-setup-profile/6`).
#[test]
fn text_readability_persistence_uses_format_94_and_round_trips() {
    use crate::board::setup::{BoardSetup, profile::SetupProfile};

    let mut s = session();
    let baseline = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&baseline);
    assert!(!std::str::from_utf8(&baseline[&path]).unwrap().contains("text_readability"));

    let readable = Settings { text_readability: TextReadability::BottomOrRight, ..Settings::default() };
    s.apply(SET_SILKSCREEN, &json!({"settings": readable, "expected_revision": s.revision()})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let board_json: serde_json::Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board_json["format"], crate::persistence::READABLE_TEXT_BOARD_FORMAT);
    assert_eq!(board_json["silkscreen"]["text_readability"], "bottom_or_right");

    // Folder and packed archive round-trips produce identical canonical bytes.
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.silkscreen, Some(readable));
    assert_eq!(encode_documents(reopened).unwrap(), saved);
    let packed = encode_packed(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_packed(&packed).unwrap().project).unwrap(), saved);

    // Format refusals: earlier headers with text_readability, explicit "off" in 94, and 94 without non-default readability.
    let mutate = |edit: &dyn Fn(&mut serde_json::Value)| -> String {
        let mut doc = saved.clone();
        let mut value: serde_json::Value = serde_json::from_slice(&saved[&path]).unwrap();
        edit(&mut value);
        doc.insert(path.clone(), serde_json::to_vec(&value).unwrap());
        decode_documents(&doc).err().unwrap()
    };
    assert!(mutate(&|v| v["format"] = json!("pcbcraft-board/87")).contains("pcbcraft-board/94"));
    assert!(mutate(&|v| v["format"] = json!("pcbcraft-board/88")).contains("pcbcraft-board/94"));
    assert!(mutate(&|v| v["silkscreen"]["text_readability"] = json!("off")).contains("omitted when off"));
    assert!(
        mutate(&|v| {
            v["silkscreen"].as_object_mut().unwrap().remove("text_readability");
        })
        .contains("requires a non-default silkscreen text_readability")
    );

    // Coexistence with format 88 solder mask rules: format 94 carries both and turning
    // readability back off steps down to format 88 with the mask rule intact.
    let board = s.project().unwrap().board_target().unwrap().board;
    let mask_params = json!({
        "board": board,
        "rules": crate::board::rules::Values::default(),
        "solder_mask": {"min_mask_sliver_nm": 100_000},
        "expected_revision": s.revision(),
    });
    s.apply(crate::SET_RULES, &mask_params).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    let combined_json: serde_json::Value = serde_json::from_slice(&combined[&path]).unwrap();
    assert_eq!(combined_json["format"], crate::persistence::READABLE_TEXT_BOARD_FORMAT);
    let reopened_combined = decode_documents(&combined).unwrap();
    assert_eq!(reopened_combined.board.silkscreen, Some(readable));
    assert_eq!(reopened_combined.board.rules.as_ref().and_then(|r| r.solder_mask).and_then(|m| m.min_mask_sliver_nm), Some(100_000));
    assert_eq!(encode_documents(reopened_combined).unwrap(), combined);
    let mut combined_as_88 = combined.clone();
    let mut combined_val = combined_json.clone();
    combined_val["format"] = json!("pcbcraft-board/88");
    combined_as_88.insert(path.clone(), serde_json::to_vec(&combined_val).unwrap());
    assert!(decode_documents(&combined_as_88).unwrap_err().contains("silkscreen text_readability requires board format pcbcraft-board/94"));
    s.apply(SET_SILKSCREEN, &json!({"settings": Settings::default(), "expected_revision": s.revision()})).unwrap();
    let mask_only = encode_documents(s.snapshot().unwrap()).unwrap();
    let mask_only_json: serde_json::Value = serde_json::from_slice(&mask_only[&path]).unwrap();
    assert_eq!(mask_only_json["format"], "pcbcraft-board/88");
    s.apply("edit.undo", &json!(null)).unwrap();
    s.apply("edit.undo", &json!(null)).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);

    // Undo restores exact baseline bytes and earlier format header.
    s.apply("edit.undo", &json!(null)).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), baseline);
    s.apply("edit.redo", &json!(null)).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);

    // SetupProfile round-trip and validation for text_readability.
    let setup = BoardSetup::new_board_draft(2).unwrap();
    let profile = SetupProfile::new("Readable".into(), setup.clone(), readable).unwrap();
    let encoded = profile.encode().unwrap();
    let text = std::str::from_utf8(&encoded).unwrap();
    assert!(text.contains("\"text_readability\": \"bottom_or_right\""), "{text}");
    let decoded = SetupProfile::decode(&encoded).unwrap();
    assert_eq!(decoded.silkscreen.text_readability, TextReadability::BottomOrRight);

    // Explicit "off" is refused in SetupProfile, and historical profile v5 refuses text_readability.
    let off_text = text.replace("\"bottom_or_right\"", "\"off\"");
    assert!(SetupProfile::decode(off_text.as_bytes()).unwrap_err().contains("omitted when off"));
    let v5_text = text.replace("pcbcraft-setup-profile/6", "pcbcraft-setup-profile/5");
    assert!(SetupProfile::decode(v5_text.as_bytes()).unwrap_err().contains("requires setup profile format"));

    // Default Off omits text_readability in SetupProfile JSON.
    let default_profile = SetupProfile::new("Default".into(), setup, Settings::default()).unwrap();
    assert!(!std::str::from_utf8(&default_profile.encode().unwrap()).unwrap().contains("text_readability"));
}

/// A board whose pad overrides were all reset keeps format 60. Enabling text_readability
/// advances to format 94 while recording pad_override_format, so turning readability back off
/// after a reopen restores the exact format-60 bytes.
#[test]
fn text_readability_keeps_the_pad_override_marker_across_a_reopen() {
    let mut s = session();
    let style = Settings { text_height_nm: 1_200_000, ..Settings::default() };
    s.apply(SET_SILKSCREEN, &json!({"settings": style, "expected_revision": s.revision()})).unwrap();
    let mut project = (*s.snapshot().unwrap()).clone();
    std::sync::Arc::make_mut(&mut project.board).pad_override_format = true;
    s.open_snapshot(std::sync::Arc::new(project));
    let flagged = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&flagged);
    assert!(String::from_utf8_lossy(&flagged[&path]).contains("pcbcraft-board/60"));

    let readable = Settings { text_readability: TextReadability::BottomOrRight, ..style };
    s.apply(SET_SILKSCREEN, &json!({"settings": readable, "expected_revision": s.revision()})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let saved_json: serde_json::Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(saved_json["format"], crate::persistence::READABLE_TEXT_BOARD_FORMAT);
    assert_eq!(saved_json["pad_override_format"], json!(true));

    let reopened = decode_documents(&saved).unwrap();
    assert!(reopened.board.pad_override_format);
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);

    let mut s = Session::default();
    s.open_snapshot(reopened);
    s.apply(SET_SILKSCREEN, &json!({"settings": style, "expected_revision": s.revision()})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), flagged);
}
