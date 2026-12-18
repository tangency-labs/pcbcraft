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

fn package_fixture(with_outline: bool, assign_wide_class: bool, first: &str, second: &str, pins: usize) -> PrerouteFixture {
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
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();

    let project = session.project().unwrap();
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
            object: symbols[0].1,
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
    let mut pads = Vec::new();
    for x in -1..=1 {
        for y in -1..=1 {
            let center = Point { x_nm: x * 600_000, y_nm: y * 600_000 };
            let subject = x == 0 && y == 0;
            pads.push(CheckedPad {
                object_id: format!("{x}:{y}"),
                center,
                lands: vec![(Uuid::nil(), Contour::capsule(center, center, 100_000.))],
                net: Some("Unconnected".into()),
                membership: Some(usize::from(subject)),
                width_nm: 300_000,
                clearance_nm: 100_000,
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
        enclosure::check(pads, &mut findings).unwrap();
        findings
    };
    let findings = check(&pads);
    assert_eq!(findings.len(), 1);
    let finding = &findings[0];
    assert_eq!(finding.object_ids[0], "0:0");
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

#[test]
fn excessive_local_density_returns_an_error_instead_of_a_clean_report() {
    let mut pads = ring();
    pads.swap(0, 4);
    for _ in 0..9 {
        pads.extend(ring());
    }
    assert!(matches!(enclosure::check(&pads, &mut Vec::new()), Err(CommandError::Unavailable(_))));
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
