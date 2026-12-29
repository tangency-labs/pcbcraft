//! Original command-built boards exercise the resolved production pad geometry.
use super::*;
use crate::board::setup::LayerPurpose;
use crate::board::track::lands;
use crate::{
    ADD_TRACKS, ADD_VIA, ASSIGN_FOOTPRINT, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM,
    board::{
        definition::PadShape,
        track::tests::{copper_layers, view},
    },
};

fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Seed a validated original definition, then assign and place it through normal commands.
/// The first pad is the contour under test; the second is a small circular probe or a remote pad.
pub(crate) fn fixture(shape: PadShape, width_nm: i64, height_nm: i64, probe: Point, probe_width: i64) -> Session {
    seeded(|definition| {
        let pad = &mut definition.pads[0];
        pad.center = p(0, 0);
        pad.width_nm = width_nm;
        pad.height_nm = height_nm;
        pad.shape = shape.clone();
        pad.corner_radius_nm = if shape == PadShape::RoundedRectangle { 150_000 } else { 0 };
        let pad = &mut definition.pads[1];
        pad.center = probe;
        pad.width_nm = probe_width;
        pad.height_nm = probe_width;
        pad.shape = PadShape::Circle;
        pad.corner_radius_nm = 0;
    })
}

/// Seed an original two-pad definition shaped by `pads`, then assign and place it at the origin
/// through normal commands.
fn seeded(pads: impl FnOnce(&mut super::super::definition::FootprintDefinition)) -> Session {
    let mut definition = (*super::super::definition::basic_components("resistor-0402").unwrap()).clone();
    definition.library = "drc-contours".into();
    definition.id = "two-pads".into();
    definition.source = super::super::definition::Source {
        kind: "original".into(),
        reference: "Original DRC regression geometry".into(),
        locator: "Command-built test fixture".into(),
    };
    definition.graphics.clear();
    definition.artwork.clear();
    definition.silkscreen.clear();
    pads(&mut definition);
    definition.validate().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = session.project().unwrap().board_target().unwrap().board;
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"board":board,"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    // Seed only a validated native definition; all placements and copper use production commands.
    let mut project = session.project().unwrap().clone();
    std::sync::Arc::make_mut(&mut project.board).definitions.insert(definition.key(), std::sync::Arc::new(definition.clone()));
    session.open_snapshot(std::sync::Arc::new(project));
    let component = format!("component-{}", session.project().unwrap().symbols()[0].component);
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"board":board,"component":component,"library":definition.library,"definition":definition.id,
        "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"board":board,"component":component,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}))
        .unwrap();
    session
}

/// Transform the whole footprint so the test traverses the same rotation/side resolution as the editor.
pub(crate) fn pose(session: &mut Session, rotation: u16, bottom: bool) {
    let footprint = view(session).footprints().next().unwrap().id;
    let board = view(session).target.board;
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":board,"footprint":footprint,"x_nm":0,"y_nm":0,
        "rotation":rotation,"side":if bottom {"back"} else {"front"},"expected_revision":session.revision()}),
        )
        .unwrap();
}

/// Add a track or via through production commands, retaining validated board and layer identities.
fn obstacle(session: &mut Session, kind: &str, at: Point, end: Point, width: i64, layer: Uuid) {
    let board = view(session).target.board;
    match kind {
        "track" => {
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"width_nm":width,
            "points":[at,end],"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        "via" => {
            session
                .apply(
                    ADD_VIA,
                    &json!({"board":board,"at":at,"via_diameter_nm":width,
            "via_drill_nm":50_000,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        "pad" => {}
        _ => panic!("unknown test obstacle"),
    }
}

/// Assert only copper clearance, leaving unrelated outline/minimum-size diagnostics visible.
fn clearance(session: &Session, required: i64) -> Vec<Violation> {
    view(session)
        .check_design(Rules { clearance_nm: required, ..Rules::default() })
        .violations
        .into_iter()
        .filter(|v| v.kind == Kind::Clearance)
        .collect()
}

/// Pad contact uses the same rounded contours as clearance, including half-nanometer radii.
/// Touching conflicting intended nets remain shorts at a zero clearance rule; a one-nanometer
/// gap is only a clearance violation. Rotation and bottom-side reflection preserve that boundary.
#[test]
fn conflicting_pad_nets_use_the_rounded_contact_boundary_at_zero_clearance() {
    for shape in [PadShape::Circle, PadShape::Oval, PadShape::RoundedRectangle, PadShape::Rectangle] {
        let odd = matches!(shape, PadShape::Circle | PadShape::Oval);
        let height = 600_000 + i64::from(odd);
        let width = if shape == PadShape::Circle { height } else { 1_000_000 + i64::from(odd) };
        let probe = 60_000 + i64::from(odd);
        for (rotation, bottom) in [(0, false), (90, true)] {
            for delta in [-1, 0, 1] {
                let mut s = fixture(shape.clone(), width, height, p(0, (height + probe) / 2 + delta), probe);
                pose(&mut s, rotation, bottom);
                let symbol = &s.project().unwrap().symbols()[0];
                let terminals: Vec<_> =
                    symbol.terminals().iter().map(|terminal| s.project().unwrap().terminal_position(*terminal).unwrap()).collect();
                for (index, at) in terminals.into_iter().enumerate() {
                    s.apply(
                        crate::net_labels::ADD,
                        &json!({"name":format!("INTENDED_{index}"),"style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,
                        "expected_revision":s.revision()}),
                    )
                    .unwrap();
                }
                s.execute(crate::board::fill::REFILL_ZONES, &json!({})).unwrap();
                for clearance_nm in [0, DEFAULT_CLEARANCE_NM] {
                    let report = view(&s).check_design(Rules { clearance_nm, ..Rules::default() });
                    assert_eq!(
                        report.counts.get(&Kind::Short).copied().unwrap_or(0),
                        usize::from(delta <= 0),
                        "{shape:?}, {rotation}, {bottom}, {delta}, {clearance_nm}: {report:#?}"
                    );
                    assert_eq!(
                        report.counts.get(&Kind::Clearance).copied().unwrap_or(0),
                        usize::from(delta < 0 || clearance_nm > 0),
                        "the existing strict clearance comparison remains separate: {shape:?}, {delta}, {clearance_nm}"
                    );
                }
            }
        }
    }
}

/// Overlapping pads of two pins without a net are a short, as for named nets, and short
/// detection does not suppress their existing clearance finding.
#[test]
fn overlapping_pads_without_intended_nets_retain_their_clearance_finding() {
    let s = fixture(PadShape::Circle, 600_000, 600_000, p(0, 200_000), 60_000);
    let report = view(&s).check_design(Rules::default());
    assert_eq!(report.counts.get(&Kind::Short), Some(&1));
    assert_eq!(report.counts.get(&Kind::Clearance), Some(&1));
}

/// All supported rounded shapes clear probes in their enclosing corners, on rotated and flipped pads.
#[test]
fn rounded_corners_do_not_create_false_pad_track_or_via_clearance_findings() {
    for (shape, width, height) in
        [(PadShape::Circle, 600_000, 600_000), (PadShape::Oval, 1_000_000, 600_000), (PadShape::RoundedRectangle, 1_000_000, 600_000)]
    {
        for (rotation, bottom) in [(0, false), (37, false), (90, true)] {
            for kind in ["pad", "track", "via"] {
                let probe = if kind == "pad" { p(width / 2, height / 2) } else { p(10_000_000, 0) };
                let mut session = fixture(shape.clone(), width, height, probe, 10_000);
                pose(&mut session, rotation, bottom);
                let corner = view(&session).footprints().next().unwrap().pads[0].copper.unwrap()[2];
                let end = p(corner.x_nm + corner.x_nm / 10, corner.y_nm + corner.y_nm / 10);
                let layer = copper_layers(&session)[usize::from(bottom)];
                obstacle(&mut session, kind, corner, end, if kind == "via" { 60_000 } else { 10_000 }, layer);
                assert!(clearance(&session, 10_000).is_empty(), "{shape:?}, {rotation}, {bottom}, {kind}: {:?}", clearance(&session, 10_000));
            }
        }
    }
}

/// Equality and a deficit within the 3 nm rounding slack pass, while a 4 nm deficit fails, for
/// every shape and copper pairing. Odd circle/oval diameters and odd probe widths retain their
/// half-nanometer radii.
#[test]
fn pad_clearance_boundaries_preserve_fractional_radii_and_rectangles() {
    for shape in [PadShape::Circle, PadShape::Oval, PadShape::RoundedRectangle, PadShape::Rectangle] {
        let odd = matches!(shape, PadShape::Circle | PadShape::Oval);
        let height = 600_000 + i64::from(odd);
        let width = if shape == PadShape::Circle { height } else { 1_000_000 + i64::from(odd) };
        for kind in ["pad", "track", "via"] {
            let diameter = if kind == "via" { 60_000 } else { 10_000 } + i64::from(odd);
            for (delta, rotation) in [-4, -1, 0, 1].into_iter().flat_map(|delta| [0, 90].map(|rotation| (delta, rotation))) {
                let at = p(0, (height + diameter) / 2 + 20_000 + delta);
                let probe = if kind == "pad" { at } else { p(10_000_000, 0) };
                let mut session = fixture(shape.clone(), width, height, probe, diameter);
                pose(&mut session, rotation, false);
                let layer = copper_layers(&session)[0];
                let (x, y) = crate::board::rotate(at.x_nm, at.y_nm, rotation);
                let (ex, ey) = crate::board::rotate(at.x_nm + 10_000, at.y_nm, rotation);
                obstacle(&mut session, kind, p(x, y), p(ex, ey), diameter, layer);
                assert_eq!(clearance(&session, 20_000).len(), usize::from(delta < -3), "{shape:?}, {kind}, {delta}, {rotation}");
            }
        }
    }
}

/// Two 0402-sized pads `gap_nm` apart along the footprint's x axis, each 0.5 by 0.55 mm.
fn pad_pair(shape: PadShape, gap_nm: i64) -> Session {
    seeded(|definition| {
        for (pad, x_nm) in definition.pads.iter_mut().zip([-(gap_nm / 2 + 250_000), gap_nm - gap_nm / 2 + 250_000]) {
            pad.center = p(x_nm, 0);
            pad.width_nm = 500_000;
            pad.height_nm = 550_000;
            pad.shape = shape.clone();
            pad.corner_radius_nm = if shape == PadShape::RoundedRectangle { 100_000 } else { 0 };
        }
    })
}

/// Pads set exactly at the clearance rule stay clear at every rotation, although rounding
/// their rotated corners to whole nanometres can bring them up to about 2 nm closer (#1909).
/// The same pair 1 µm short of the rule is reported at every rotation, with its measured gap.
#[test]
fn rotated_pads_at_the_rule_are_clear_and_short_pads_are_reported_at_every_angle() {
    const RULE: i64 = 200_000;
    for shape in [PadShape::Rectangle, PadShape::RoundedRectangle] {
        let (mut at_rule, mut short) = (pad_pair(shape.clone(), RULE), pad_pair(shape.clone(), RULE - 1_000));
        for rotation in 0..360 {
            pose(&mut at_rule, rotation, false);
            assert_eq!(clearance(&at_rule, RULE), Vec::new(), "{shape:?} at {rotation}°");
            pose(&mut short, rotation, false);
            let found = clearance(&short, RULE);
            assert_eq!(found.len(), 1, "{shape:?} at {rotation}°: {found:?}");
            let gap = found[0].measure.as_ref().map(|measure| measure.value).unwrap();
            assert!((gap - (RULE - 1_000)).abs() <= 3, "{shape:?} at {rotation}°: measured {gap}");
        }
    }
}

/// The slack covers only rounding: 4 nm short of the rule is reported on an unrotated pair.
#[test]
fn pads_four_nanometres_short_of_the_rule_are_reported() {
    for rotation in [0, 90] {
        let mut session = pad_pair(PadShape::Rectangle, 199_996);
        pose(&mut session, rotation, false);
        assert_eq!(clearance(&session, 200_000).len(), 1, "{rotation}°");
        assert!(clearance(&session, 199_999).is_empty(), "{rotation}°: 3 nm short is within the slack");
    }
}

/// Surface copper is checked only on its resolved side, including after flipping the footprint.
#[test]
fn rounded_pad_clearance_follows_resolved_copper_layers() {
    for bottom in [false, true] {
        for same_layer in [false, true] {
            let mut session = fixture(PadShape::Oval, 1_000_000, 600_000, p(10_000_000, 0), 10_000);
            pose(&mut session, 90, bottom);
            let layer = copper_layers(&session)[usize::from(bottom ^ !same_layer)];
            obstacle(&mut session, "track", p(315_000, 0), p(315_000, 100_000), 10_000, layer);
            assert_eq!(clearance(&session, 20_000).len(), usize::from(same_layer), "{bottom}, {same_layer}");
        }
    }
}

/// A diagonal outline may cut an enclosing box's empty corner while clearing the rounded copper.
/// Edge clearance uses the same contour gap as copper-to-copper checks.
#[test]
fn board_edges_use_the_pad_contour_instead_of_empty_bounding_corners() {
    for (shape, width, limit) in
        [(PadShape::Circle, 600_000, 450_000), (PadShape::Oval, 1_000_000, 650_000), (PadShape::RoundedRectangle, 1_000_000, 738_000)]
    {
        let mut session = fixture(shape.clone(), width, 600_000, p(-1_000_000, -1_000_000), 10_000);
        let layer = view(&session).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
        session
            .apply(
                crate::ADD_DRAWING,
                &json!({"board":view(&session).target.board,"layer":layer,
            "points":[p(limit,0),p(0,limit),p(-2_000_000,limit),p(-2_000_000,-2_000_000),p(limit,-2_000_000)],
            "closed":true,"expected_revision":session.revision()}),
            )
            .unwrap();
        let report = view(&session).check_design(Rules { edge_clearance_nm: 10_000, ..Rules::default() });
        assert!(!report.violations.iter().any(|v| matches!(v.kind, Kind::OutsideBoard | Kind::EdgeClearance)), "{shape:?}: {report:?}");
        let report = view(&session).check_design(Rules { edge_clearance_nm: 20_000, ..Rules::default() });
        assert_eq!(report.counts.get(&Kind::EdgeClearance), Some(&1), "{shape:?}: {report:?}");
    }
}

/// A notch tip can enter the copper while leaving every core anchor inside the board.
/// Zero required clearance must still report penetration; exact tangency remains allowed.
#[test]
fn zero_edge_clearance_still_reports_notches_entering_pad_copper() {
    for shape in [PadShape::Circle, PadShape::Oval, PadShape::RoundedRectangle, PadShape::Rectangle] {
        let width = if shape == PadShape::Circle { 600_000 } else { 1_000_000 };
        for tip in [width / 2 + 1, width / 2, width / 2 - 1, 0] {
            let mut session = fixture(shape.clone(), width, 600_000, p(-1_000_000, -1_000_000), 10_000);
            let points = [
                p(-2_000_000, -2_000_000),
                p(2_000_000, -2_000_000),
                p(2_000_000, 1_140_000),
                p(tip, 0),
                p(2_000_000, 1_260_000),
                p(2_000_000, 2_000_000),
                p(-2_000_000, 2_000_000),
            ];
            if shape == PadShape::RoundedRectangle && tip == 0 {
                let contour = lands(view(&session))[0].contour();
                let outline = OutlineContour::straight(&points);
                assert!(contour.core.iter().all(|point| in_contour(*point, &outline)), "The reported case bypasses the core-anchor check");
            }
            let layer = view(&session).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
            session
                .apply(
                    crate::ADD_DRAWING,
                    &json!({"board":view(&session).target.board,"layer":layer,
                "points":points,"closed":true,"expected_revision":session.revision()}),
                )
                .unwrap();
            let report = view(&session).check_design(Rules { edge_clearance_nm: 0, ..Rules::default() });
            let boundary: Vec<_> = report.violations.iter().filter(|v| matches!(v.kind, Kind::OutsideBoard | Kind::EdgeClearance)).collect();
            assert_eq!(boundary.len(), usize::from(tip < width / 2), "{shape:?}, tip {tip}: {report:?}");
        }
    }
}

/// Clipping detects entry through opposite vertices without treating a coincident edge as
/// penetration. Resolved rotation and bottom-side mirroring may reverse the core winding.
#[test]
fn rectangular_core_penetration_distinguishes_interior_from_boundary_contact() {
    for (rotation, bottom) in [(0, false), (37, false), (90, true)] {
        let mut session = fixture(PadShape::Rectangle, 1_000_000, 600_000, p(10_000_000, 0), 10_000);
        pose(&mut session, rotation, bottom);
        let contour = lands(view(&session))[0].contour();
        let c = contour.core;
        let start = p(2 * c[0].x_nm - c[2].x_nm, 2 * c[0].y_nm - c[2].y_nm);
        let end = p(2 * c[2].x_nm - c[0].x_nm, 2 * c[2].y_nm - c[0].y_nm);
        assert!(contour.penetrates_segment(start, end));
        assert!(contour.penetrates_segment(end, start));
        assert!(contour.penetrates_segment(c[0], c[2]));
        assert!(contour.penetrates_segment(p(0, 0), p(0, 0)));
        assert!(!contour.penetrates_segment(c[0], c[1]));
        assert!(!contour.penetrates_segment(c[0], c[0]));
    }
}
