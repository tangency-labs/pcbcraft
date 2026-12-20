//! Pre-route check catalogue tests on synthetic fixtures built through shared commands.

use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition,
        setup::{LayerPurpose, Side},
        update::INITIALIZE_BASELINE,
    },
    net_classes,
    nets::{Anchor, AnchorKind, ClassTarget, SET_CLASSES},
};
use serde_json::json;
use std::sync::Arc;

struct PrerouteFixture {
    session: Session,
    board: Uuid,
    front: Uuid,
    outline: Uuid,
    soic_pad_1: Point,
    res_pad_1: Point,
    wide_class: Uuid,
}

/// Build a synthetic board with an SOIC-8 (1.27 mm pitch, 0.60 mm pad height -> 0.67 mm gap)
/// and a 0805 resistor (1.00 mm gap) through shared commands, optionally with a closed outline.
fn preroute_fixture(with_outline: bool, assign_wide_class: bool) -> PrerouteFixture {
    package_fixture(with_outline, assign_wide_class, "soic8", "resistor-0805", 8)
}

fn unconfigured_packages(first: &str, second: &str, pins: usize) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Preroute fixture","create_board":true})).unwrap();
    for index in 0..2 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let soic8 = definition::basic_components(first).unwrap();
    let res0805 = definition::basic_components(second).unwrap();

    // Only the first two pins of the package are mapped.
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({
                "component": format!("component-{}", symbols[0].1),
                "library": soic8.library,
                "definition": soic8.id,
                "definition_revision": soic8.revision,
                "mapping": {"1": "1", "2": "2"},
                "unconnected_pads": (3..=pins).map(|pin| pin.to_string()).collect::<Vec<_>>(),
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session
        .apply(
            PLACE_ASSIGNED_FOOTPRINT,
            &json!({
                "component": format!("component-{}", symbols[0].1),
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // The second package has two terminals.
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({
                "component": format!("component-{}", symbols[1].1),
                "library": res0805.library,
                "definition": res0805.id,
                "definition_revision": res0805.revision,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session
        .apply(
            PLACE_ASSIGNED_FOOTPRINT,
            &json!({
                "component": format!("component-{}", symbols[1].1),
                "x_nm": 12_000_000,
                "y_nm": 0,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // Connect pin 1 -> pin 1 (net 1) and pin 2 -> pin 2 (net 2).
    for pin in ["1", "2"] {
        session
            .apply(
                CONNECT_PINS,
                &json!({
                    "from": {"symbol": symbols[0].0, "terminal": pin},
                    "to": {"symbol": symbols[1].0, "terminal": pin},
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
    }

    session
}

#[test]
fn grid_checks_physical_centres_before_setup() {
    let session = unconfigured_packages("soic8", "resistor-0805", 8);
    let report = session.preroute_check(None, None, Some(1_000_000)).unwrap();
    assert_eq!(report.findings[0].rule_id, "board.no_outline");
    assert!(report.findings.iter().any(|finding| finding.rule_id == "pad.off_grid" && finding.measured_nm.is_some_and(|nm| nm > 0)));
}

/// Build a two-layer board with a closed rectangle only when `with_outline` is set.
/// Always create `WidePower`, but assign it to the net anchored at terminal 1 of
/// the first component only when `assign_wide_class` is set.
fn package_fixture(with_outline: bool, assign_wide_class: bool, first: &str, second: &str, pins: usize) -> PrerouteFixture {
    let mut session = unconfigured_packages(first, second, pins);
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();

    let project = session.project().unwrap();
    let component = project.symbols[0].component;
    let target = project.board_target().unwrap();
    let view = project.board_view(target).unwrap();
    let layers = view.layers();
    let front = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front)).unwrap().id;
    let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let footprints: Vec<_> = view.footprints().collect();
    let soic_pad_1 = footprints[0].pads.iter().find(|pad| pad.number == "1").unwrap().center;
    let res_pad_1 = footprints[1].pads.iter().find(|pad| pad.number == "1").unwrap().center;

    if with_outline {
        session
            .apply(
                ADD_DRAWING,
                &json!({
                    "board": target.board,
                    "layer": outline,
                    "points": [
                        {"x_nm": -10_000_000, "y_nm": -10_000_000},
                        {"x_nm": 25_000_000, "y_nm": -10_000_000},
                        {"x_nm": 25_000_000, "y_nm": 10_000_000},
                        {"x_nm": -10_000_000, "y_nm": 10_000_000}
                    ],
                    "closed": true,
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
    }

    // Create a net class requiring 0.40 mm width + 2 x 0.20 mm clearance = 0.80 mm > 0.67 mm SOIC-8 gap
    // (IPC-2221B Table 6-1 conductor spacing + width rule).
    session
        .apply(
            net_classes::CREATE,
            &json!({
                "name": "WidePower",
                "rules": {"clearance_nm": 200_000, "min_track_width_nm": 400_000, "preferred_track_width_nm": 400_000},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let wide_class = session.project().unwrap().net_classes().definitions[0].id;

    if assign_wide_class {
        let project = session.project().unwrap();
        let anchor = Anchor {
            kind: AnchorKind::Terminal,
            project: project.id,
            scope: project.net_scope(),
            occurrence: Uuid::nil(),
            object: component,
            terminal: "1".into(),
        };
        session
            .apply(SET_CLASSES, &json!({"target": ClassTarget::Derived { anchor }, "classes": [wide_class], "expected_revision": session.revision()}))
            .unwrap();
    }

    PrerouteFixture { session, board: target.board, front, outline, soic_pad_1, res_pad_1, wide_class }
}

#[test]
fn tight_neighbor_does_not_block_an_open_side() {
    let mut fixture = preroute_fixture(true, true);
    let before = fixture.session.snapshot().unwrap();
    let revision = fixture.session.revision();
    let reply = fixture.session.execute(PREROUTE_CHECK, &json!({"board": fixture.board, "expected_revision": revision})).unwrap();
    assert_eq!(fixture.session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &fixture.session.snapshot().unwrap()));
    assert_eq!(reply["preroute_check"]["counts"]["total"], 0);

    // The legal width can neck down even when the preference remains wide.
    fixture
        .session
        .apply(
            net_classes::UPDATE,
            &json!({
                "class": fixture.wide_class,
                "name": "WidePower",
                "rules": {"clearance_nm": 200_000, "min_track_width_nm": 200_000, "preferred_track_width_nm": 400_000},
                "expected_revision": fixture.session.revision(),
            }),
        )
        .unwrap();
    let project = fixture.session.project().unwrap();
    let pads = collect_checked_pads(project.board_view(project.board_target().unwrap()).unwrap()).unwrap();
    assert!(pads.iter().any(|pad| pad.center == fixture.soic_pad_1 && pad.width_nm == 200_000));
    let clean = fixture.session.execute(PREROUTE_CHECK, &json!({"board": fixture.board})).unwrap();
    assert_eq!(clean["preroute_check"]["counts"], json!({"error": 0, "warning": 0, "info": 0, "total": 0}));

    // Supplying an explicit 1.0 mm routing grid emits info-only `pad.off_grid` findings.
    let gridded = fixture.session.execute(PREROUTE_CHECK, &json!({"board": fixture.board, "grid_nm": 1_000_000})).unwrap();
    assert_eq!(gridded["preroute_check"]["counts"]["error"], 0);
    assert_eq!(gridded["preroute_check"]["counts"]["warning"], 0);
    assert!(gridded["preroute_check"]["counts"]["info"].as_u64().unwrap() > 0);
}

#[test]
fn failed_pad_copper_projection_rejects_direct_and_catalog_checks() {
    use crate::{
        board::{
            definition::USER_ARTWORK_FORMAT,
            user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
        },
        library_graphics::{Fill, Geometry, Graphic},
    };
    let mut session = preroute_fixture(true, false).session;
    let mut snapshot = session.snapshot().unwrap();
    let physical = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
    let key = physical.footprints[0].key().unwrap();
    let definition = Arc::make_mut(physical.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.into();
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::Pad { number: "1".into() } },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: Point { x_nm: 0, y_nm: 5_000_000 }, max: Point { x_nm: 500_000, y_nm: 5_500_000 } },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    });
    session.open_snapshot(snapshot);
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let view = before.board_view(before.board_target().unwrap()).unwrap();
    let expected = view.footprints().next().unwrap().pad_copper_error.unwrap();
    assert!(expected.contains("pad 1: the artwork and pad land must form one connected copper region"));
    let direct = session.preroute_check(None, None, None).unwrap_err();
    let catalog = session.execute(PREROUTE_CHECK, &json!({})).unwrap_err();
    for error in [direct, catalog] {
        assert!(matches!(error, CommandError::Unavailable(reason) if reason == expected));
    }
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

#[test]
fn standard_fine_pitch_packages_have_open_exits() {
    let fixture = package_fixture(true, false, "sot563", "resistor-0402", 6);
    assert!(fixture.session.preroute_check(None, None, None).unwrap().is_clean());
}

#[test]
fn jumper_auxiliary_land_inherits_membership_and_minimum() {
    let fixture = preroute_fixture(true, true);
    let mut project = fixture.session.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let key = board.footprints[0].key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.jumper_groups = vec![crate::board::pad_groups::Group { id: "bridge".into(), pads: vec!["1".into(), "3".into()] }];
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let pads = collect_checked_pads(view).unwrap();
    let auxiliary = pads.iter().find(|pad| pad.object_id.ends_with(":3")).unwrap();
    let terminal = pads.iter().find(|pad| pad.center == fixture.soic_pad_1).unwrap();
    assert!(terminal.membership.is_some());
    assert_eq!(auxiliary.membership, terminal.membership);
    assert_eq!(auxiliary.width_nm, 400_000);
}

#[test]
fn per_layer_override_and_suppression_replace_the_default_land() {
    let fixture = preroute_fixture(true, false);
    let project = fixture.session.project().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let mut pads = view.footprints().flat_map(|fp| fp.pads);
    let mut pad = pads.next().unwrap();
    let replacement = pads.next().unwrap().default_copper_land().unwrap();
    let back = Uuid::nil();
    let Some(CopperLayers::Resolved { layers, .. }) = &mut pad.copper_layers else { panic!() };
    layers.push(back);
    let mut stack = crate::board::view::ResolvedPadStack::default();
    stack.copper = vec![(fixture.front, None), (back, Some(replacement.clone()))];
    pad.stack = Some(Box::new(stack));
    assert_eq!(resolved_lands(&pad), vec![(back, replacement.contour())]);
}

fn ring() -> Vec<CheckedPad> {
    ball_grid(600_000, 100_000., 300_000, 100_000)
}

fn ball_grid(pitch: i64, radius: f64, width_nm: i64, clearance_nm: i64) -> Vec<CheckedPad> {
    let mut pads = Vec::new();
    for x in -1..=1 {
        for y in -1..=1 {
            let center = Point { x_nm: x * pitch, y_nm: y * pitch };
            let subject = x == 0 && y == 0;
            pads.push(CheckedPad {
                object_id: format!("{x}:{y}"),
                center,
                lands: vec![(Uuid::nil(), Contour::capsule(center, center, radius))],
                net: Some("Unconnected".into()),
                membership: Some(usize::from(subject)),
                width_nm,
                clearance_nm,
                min_via_nm: 250_000,
            });
        }
    }
    pads
}

#[test]
fn only_closed_foreign_barriers_on_every_layer_block_escape() {
    let mut pads = ring();
    let check = |pads: &[CheckedPad]| {
        let mut findings = Vec::new();
        enclosure::check(pads, 1, &mut findings).unwrap();
        findings
    };
    let findings = check(&pads);
    assert_eq!(findings.len(), 1);
    let finding = &findings[0];
    assert_eq!(finding.object_ids[0], "0:0");
    assert_eq!(finding.severity, Severity::Error);
    assert_eq!((finding.measured_nm, finding.required_nm), (Some(400_000), Some(500_000)));
    assert_eq!((finding.width_nm, finding.clearance_nm), (Some(300_000), Some(100_000)));
    pads[4].width_nm = 200_000;
    assert!(check(&pads).is_empty()); // exact fit
    pads[4].width_nm = 300_000;
    pads[4].membership = None;
    assert!(check(&pads).is_empty());
    pads[4].membership = Some(1);
    pads[1].membership = Some(1);
    assert!(check(&pads).is_empty()); // same-net opening
    pads[1].membership = None;
    assert_eq!(check(&pads).len(), 1); // NC copper is still an obstacle
    let shape = pads[4].lands[0].1.clone();
    pads[4].lands.push((Uuid::from_u128(1), shape));
    assert!(check(&pads).is_empty());
}

fn horizontal_pad(x0: i64, x1: i64, y_nm: i64, radius: f64) -> CheckedPad {
    let center = Point { x_nm: x0.midpoint(x1), y_nm };
    let shape = Contour::capsule(Point { x_nm: x0, y_nm }, Point { x_nm: x1, y_nm }, radius);
    CheckedPad {
        object_id: format!("{}:{y_nm}", center.x_nm),
        center,
        lands: vec![(Uuid::nil(), shape)],
        net: None,
        membership: None,
        width_nm: 150_000,
        clearance_nm: 120_000,
        min_via_nm: 400_000,
    }
}

#[test]
fn tied_parallel_capsule_witnesses_do_not_close_an_open_chain() {
    let mut source = horizontal_pad(-330_000, -330_000, 0, 30_000.);
    source.membership = Some(1);
    // Only the leftmost of the tied gap witnesses intersects the source contact area.
    let mut pads = [
        source,
        horizontal_pad(-850_000, -850_000, 230_000, 50_000.),
        horizontal_pad(-400_000, 400_000, 230_000, 50_000.),
        horizontal_pad(-500_000, 300_000, -230_000, 50_000.),
    ];
    let mut findings = Vec::new();
    enclosure::check(&pads, 1, &mut findings).unwrap();
    assert!(findings.is_empty());
    pads.swap(2, 3);
    enclosure::check(&pads, 1, &mut findings).unwrap();
    assert!(findings.is_empty());
}

#[test]
fn unrelated_edges_do_not_expand_the_via_exclusion_box() {
    let obstacle = |x_nm, y_nm| horizontal_pad(x_nm, x_nm, y_nm, 100_000.);
    let mut remote = obstacle(5_000_000, 0);
    remote.clearance_nm = 400_000; // Widen the broad query without touching the ring.
    let mut source = obstacle(0, 0);
    source.membership = Some(1);
    let mut pads = vec![remote, source, obstacle(-400_000, 0), obstacle(400_000, 0), obstacle(0, -400_000), obstacle(0, 400_000)];
    let check = |pads: &[CheckedPad]| {
        let mut findings = Vec::new();
        enclosure::check(pads, 2, &mut findings).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule_id, "pad.unreachable");
    };
    check(&pads);
    pads.insert(0, obstacle(-1_500_000, -200_000));
    pads.insert(0, obstacle(-1_500_000, 200_000));
    check(&pads);
    pads.insert(0, obstacle(-950_000, 0)); // Attached branch, still outside the cycle.
    check(&pads);
}

#[test]
fn bga_layer_enclosure_is_only_an_error_when_vias_cannot_fit() {
    let mut pads = ball_grid(800_000, 200_000., 150_000, 200_000);
    // At 0.8 mm pitch a 0.33 mm dog-bone via at (0.4, 0.4) clears the foreign balls.
    let check = |pads: &[CheckedPad]| {
        let mut findings = Vec::new();
        enclosure::check(pads, 2, &mut findings).unwrap();
        assert_eq!(findings.len(), 1);
        findings.pop().unwrap()
    };
    let warning = check(&pads);
    assert_eq!(warning.rule_id, "pad.layer_enclosed");
    assert_eq!(warning.severity, Severity::Warning);
    assert!(BLOCKED_CHECKS.iter().any(|text| text.contains("via escapes")));
    pads[4].min_via_nm = 800_000; // exact fit at the centre remains possible
    assert_eq!(check(&pads).severity, Severity::Warning);
    pads[4].min_via_nm = 900_000;
    let error = check(&pads);
    assert_eq!(error.rule_id, "pad.unreachable");
    assert_eq!(error.severity, Severity::Error);
}

#[test]
fn through_hole_omitted_inner_lands_keep_plated_barrels_for_contacts_and_obstacles() {
    use crate::board::{
        definition::{CopperBinding, LAYER_PADSTACK_FORMAT, PadShape, RectPad, write_saved},
        padstack::{CopperOverride, CopperSelector, LayerFeature, PadStack, copper_order},
        rules::{SET_RULES, Values},
    };

    let mut definition = (*definition::basic_components("header-1x02-254").unwrap()).clone();
    definition.library = "preroute-tht".into();
    definition.id = "pin-grid-3x3".into();
    definition.revision = 1;
    definition.format = LAYER_PADSTACK_FORMAT.into();
    definition.pads.clear();
    let omit_inner = PadStack {
        copper: vec![
            CopperOverride { layer: CopperSelector::Inner { index: 1 }, feature: LayerFeature::Omitted },
            CopperOverride { layer: CopperSelector::Inner { index: 2 }, feature: LayerFeature::Omitted },
        ],
        ..PadStack::default()
    };
    for (index, (x, y)) in (-1..=1).flat_map(|y| (-1..=1).map(move |x| (x, y))).enumerate() {
        definition.pads.push(RectPad {
            number: (index + 1).to_string(),
            center: Point { x_nm: x * 800_000, y_nm: y * 800_000 },
            width_nm: 400_000,
            height_nm: 400_000,
            rotation: 0,
            shape: PadShape::Circle,
            copper: CopperBinding::AllCopper,
            corner_radius_nm: 0,
            drill_nm: Some(200_000),
            plated_slot: None,
            machining: Vec::new(),
            opposite_copper: None,
            pad_stack: Some(Box::new(omit_inner.clone())),
            process: None,
            castellated: false,
            finished_hole: None,
        });
    }
    definition.validate().unwrap();
    let footprint_json = String::from_utf8(write_saved(&definition).unwrap()).unwrap();
    let manifest = json!({"format": crate::library::LIBRARY_FORMAT, "id": definition.library, "name": "Preroute THT", "license": definition.license});

    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "THT barrel preroute", "create_board": true})).unwrap();
    session
        .execute(
            "library.load_source",
            &json!({"source": "preroute-tht", "documents": {"library.json": manifest.to_string(), "footprints/pin-grid-3x3.json": footprint_json}}),
        )
        .unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "expected_revision": session.revision()})).unwrap();
    for index in 0..2 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm": index * 10_000_000, "y_nm": 0, "expected_revision": session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let res0805 = definition::basic_components("resistor-0805").unwrap();
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({
                "component": format!("component-{}", symbols[0].1),
                "library": definition.library,
                "definition": definition.id,
                "definition_revision": definition.revision,
                "mapping": {"1": "5", "2": "1"},
                "unconnected_pads": ["2", "3", "4", "6", "7", "8", "9"],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session
        .apply(
            PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component": format!("component-{}", symbols[0].1), "x_nm": 0, "y_nm": 0, "expected_revision": session.revision()}),
        )
        .unwrap();
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({
                "component": format!("component-{}", symbols[1].1),
                "library": res0805.library,
                "definition": res0805.id,
                "definition_revision": res0805.revision,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session
        .apply(
            PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component": format!("component-{}", symbols[1].1), "x_nm": 12_000_000, "y_nm": 0, "expected_revision": session.revision()}),
        )
        .unwrap();
    for pin in ["1", "2"] {
        session
            .apply(
                CONNECT_PINS,
                &json!({
                    "from": {"symbol": symbols[0].0, "terminal": pin},
                    "to": {"symbol": symbols[1].0, "terminal": pin},
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
    }
    session.apply(INITIALIZE_BASELINE, &json!({"expected_revision": session.revision()})).unwrap();
    let project = session.project().unwrap();
    let target = project.board_target().unwrap();
    let view = project.board_view(target).unwrap();
    let outline = view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let subject = view.footprints().flat_map(|footprint| footprint.pads).find(|pad| pad.number == "5").unwrap();
    let copper = copper_order(view.setup().unwrap());
    assert_eq!(copper.len(), 4);
    assert!(subject.copper_land_on(copper[0]).is_some());
    assert!(subject.copper_land_on(copper[1]).is_none());
    assert!(subject.copper_land_on(copper[2]).is_none());
    assert!(subject.copper_land_on(copper[3]).is_some());
    let resolved = resolved_lands(&subject);
    assert_eq!(resolved.len(), 4);
    let barrel = Contour::capsule(subject.center, subject.center, 100_000.);
    assert!(resolved.contains(&(copper[1], barrel.clone())));
    assert!(resolved.contains(&(copper[2], barrel)));

    session
        .apply(
            ADD_DRAWING,
            &json!({
                "board": target.board,
                "layer": outline,
                "points": [
                    {"x_nm": -10_000_000, "y_nm": -10_000_000},
                    {"x_nm": 25_000_000, "y_nm": -10_000_000},
                    {"x_nm": 25_000_000, "y_nm": 10_000_000},
                    {"x_nm": -10_000_000, "y_nm": 10_000_000}
                ],
                "closed": true,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // Top and bottom 0.4 mm lands (0.4 mm gap) enclose pad 5 and exclude 0.9 mm vias, but the
    // 0.2 mm inner barrels leave a 0.6 mm gap that clears a 0.15 mm track + 2 x 0.2 mm spacing.
    let set_rules = |session: &mut Session, values: Values| {
        session.apply(SET_RULES, &json!({"board": target.board, "expected_revision": session.revision(), "rules": values})).unwrap();
    };
    set_rules(
        &mut session,
        Values {
            clearance_nm: 200_000,
            min_track_width_nm: 150_000,
            preferred_track_width_nm: 150_000,
            min_via_diameter_nm: 900_000,
            preferred_via_diameter_nm: 900_000,
            ..Values::default()
        },
    );
    assert!(session.preroute_check(None, None, None).unwrap().is_clean());

    // Foreign barrels on omitted inner layers still act as obstacles once the required gap (0.65 mm)
    // exceeds the 0.6 mm barrel gap: Warning when 0.9 mm vias are not excluded on inner layers,
    // Error when 1.1 mm vias are excluded on all four layers.
    set_rules(
        &mut session,
        Values {
            clearance_nm: 200_000,
            min_track_width_nm: 250_000,
            preferred_track_width_nm: 250_000,
            min_via_diameter_nm: 900_000,
            preferred_via_diameter_nm: 900_000,
            ..Values::default()
        },
    );
    let warning = session.preroute_check(None, None, None).unwrap();
    assert_eq!(warning.counts, SeverityCounts { error: 0, warning: 1, info: 0, total: 1 });
    assert_eq!(warning.findings[0].rule_id, "pad.layer_enclosed");

    set_rules(
        &mut session,
        Values {
            clearance_nm: 200_000,
            min_track_width_nm: 250_000,
            preferred_track_width_nm: 250_000,
            min_via_diameter_nm: 1_100_000,
            preferred_via_diameter_nm: 1_100_000,
            ..Values::default()
        },
    );
    let error = session.preroute_check(None, None, None).unwrap();
    assert_eq!(error.counts, SeverityCounts { error: 1, warning: 0, info: 0, total: 1 });
    assert_eq!(error.findings[0].rule_id, "pad.unreachable");
}

#[test]
fn full_stack_pad_with_differing_per_layer_barriers_allows_via_escape_between_them() {
    let front = Uuid::from_u128(1);
    let back = Uuid::from_u128(2);
    let origin = Point { x_nm: 0, y_nm: 0 };
    let build = |subject_layers: [Uuid; 2], min_via_nm: i64| {
        let mut pads = vec![CheckedPad {
            object_id: "subject".into(),
            center: origin,
            lands: subject_layers.into_iter().map(|layer| (layer, Contour::capsule(origin, origin, 100_000.))).collect(),
            net: Some("Sig".into()),
            membership: Some(1),
            width_nm: 350_000,
            clearance_nm: 200_000,
            min_via_nm,
        }];
        // Wide top ring on `front` (radius ~1.45 mm, gap ~0.71 mm < 0.75 mm required).
        let wide = [(1450, 0), (1025, 1025), (0, 1450), (-1025, 1025), (-1450, 0), (-1025, -1025), (0, -1450), (1025, -1025)];
        for (index, (x, y)) in wide.into_iter().enumerate() {
            let center = Point { x_nm: x * 1_000, y_nm: y * 1_000 };
            pads.push(CheckedPad {
                object_id: format!("top:{index}"),
                center,
                lands: vec![(front, Contour::capsule(center, center, 200_000.))],
                net: None,
                membership: Some(0),
                width_nm: 350_000,
                clearance_nm: 200_000,
                min_via_nm,
            });
        }
        // Tight bottom ring on `back` (0.4 mm pitch, gap 0.2 mm < 0.75 mm; excludes 0.3 mm vias inside it).
        for (index, (x, y)) in (-1..=1).flat_map(|y| (-1..=1).map(move |x| (x, y))).filter(|&(x, y)| x != 0 || y != 0).enumerate() {
            let center = Point { x_nm: x * 400_000, y_nm: y * 400_000 };
            pads.push(CheckedPad {
                object_id: format!("bot:{index}"),
                center,
                lands: vec![(back, Contour::capsule(center, center, 100_000.))],
                net: None,
                membership: Some(0),
                width_nm: 350_000,
                clearance_nm: 200_000,
                min_via_nm,
            });
        }
        let mut findings = Vec::new();
        enclosure::check(&pads, 2, &mut findings).unwrap();
        assert_eq!(findings.len(), 1);
        findings.pop().unwrap()
    };

    // A 0.3 mm through via at (0.88, 0) mm fits inside the wide top ring and outside the tight bottom ring.
    for order in [[front, back], [back, front]] {
        let warning = build(order, 300_000);
        assert_eq!(warning.object_ids[0], "subject");
        assert_eq!(warning.rule_id, "pad.layer_enclosed");
        assert_eq!(warning.severity, Severity::Warning);
    }

    // Only when vias are excluded inside every occupied layer's barrier does it become an Error.
    let error = build([front, back], 2_300_000);
    assert_eq!(error.object_ids[0], "subject");
    assert_eq!(error.rule_id, "pad.unreachable");
    assert_eq!(error.severity, Severity::Error);
}

#[test]
fn excessive_local_density_returns_an_error_instead_of_a_clean_report() {
    let mut pads = ring();
    pads.swap(0, 4);
    for _ in 0..9 {
        pads.extend(ring());
    }
    assert!(matches!(enclosure::check(&pads, 2, &mut Vec::new()), Err(CommandError::Unavailable(_))));
}

#[test]
fn bounded_listing_retains_full_totals_and_grid_is_validated() {
    let mut fixture = preroute_fixture(true, false);
    for grid in [-1, 0, MAX_CENTER_NM + 1] {
        assert!(matches!(fixture.session.preroute_check(None, None, Some(grid)), Err(CommandError::InvalidParams(_))));
        assert!(fixture.session.execute(PREROUTE_CHECK, &json!({"grid_nm":grid})).is_err());
    }
    let mut findings = Vec::new();
    for _ in 0..130 {
        check_off_grid_pads(&ring(), 1_000_000, &mut findings);
    }
    let report = finish_report(fixture.session.project().unwrap().board_target().unwrap(), 0, findings);
    assert_eq!(report.counts.info, 130 * 8);
    assert_eq!(report.findings.len(), MAX_LISTED);
    assert!(report.truncated);
}

/// A board with no closed outline returns 1 `board.no_outline` error with exact severity counts.
#[test]
fn precheck_no_outline() {
    let mut fixture = preroute_fixture(false, false);
    let reply = fixture.session.execute(PREROUTE_CHECK, &json!({"board": fixture.board})).unwrap();
    let report = &reply["preroute_check"];
    assert_eq!(report["counts"], json!({"error": 1, "warning": 0, "info": 0, "total": 1}));
    assert_eq!(report["findings"][0]["rule_id"], "board.no_outline");
    assert_eq!(report["findings"][0]["severity"], "error");
    assert!(report["findings"][0].get("measured_nm").is_none());
    assert!(report["findings"][0].get("required_nm").is_none());
}

#[test]
fn omitted_preroute_params_match_empty_object_in_both_dispatch_paths() {
    let mut fixture = preroute_fixture(true, false);
    let session = &mut fixture.session;
    let expected = session.execute(PREROUTE_CHECK, &json!({})).unwrap();
    assert_eq!(session.execute(PREROUTE_CHECK, &Value::Null).unwrap(), expected);
    let revision = session.revision();
    assert_eq!(session.apply(PREROUTE_CHECK, &Value::Null).unwrap(), revision);
    assert!(session.execute(PREROUTE_CHECK, &json!({"grid_nm":"bad"})).is_err());
}

/// A clean board with closed outline and reachable pads returns zero findings and zero counts.
#[test]
fn precheck_clean_board_zero_findings() {
    let mut fixture = preroute_fixture(true, false);
    let reply = fixture.session.execute(PREROUTE_CHECK, &json!({"board": fixture.board})).unwrap();
    let report = &reply["preroute_check"];
    assert_eq!(report["counts"], json!({"error": 0, "warning": 0, "info": 0, "total": 0}));
    assert!(report["findings"].as_array().unwrap().is_empty());
}

/// Pre-route findings never block routing commands.
#[test]
fn precheck_does_not_block_route() {
    let mut fixture = preroute_fixture(false, true);
    let check = fixture.session.execute(PREROUTE_CHECK, &json!({"board": fixture.board})).unwrap();
    assert_eq!(check["preroute_check"]["counts"], json!({"error": 1, "warning": 0, "info": 0, "total": 1}));

    // Routing still runs cleanly after findings are reported.
    let before_rev = fixture.session.revision();
    let mid = Point { x_nm: fixture.soic_pad_1.x_nm, y_nm: fixture.soic_pad_1.y_nm - 4_000_000 };
    let rev = fixture
        .session
        .apply(
            ADD_TRACKS,
            &json!({
                "board": fixture.board,
                "layer": fixture.front,
                "width_nm": 400_000,
                "points": [fixture.soic_pad_1, mid, {"x_nm": fixture.res_pad_1.x_nm, "y_nm": mid.y_nm}, fixture.res_pad_1],
                "expected_revision": before_rev,
            }),
        )
        .unwrap();
    assert_eq!(rev, before_rev + 1);
    assert!(!fixture.session.project().unwrap().board.tracks.is_empty());
    let _ = fixture.outline;
}
