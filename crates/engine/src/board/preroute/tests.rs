//! Pre-route check catalogue tests on synthetic fixtures built through shared commands.

use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition,
        setup::{LayerPurpose, Side},
        track::DEFAULT_WIDTH_NM,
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
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Preroute fixture","create_board":true})).unwrap();
    for index in 0..2 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let soic8 = definition::basic_components("soic8").unwrap();
    let res0805 = definition::basic_components("resistor-0805").unwrap();

    // Assign SOIC-8 to first component (pins 1 & 2 mapped, pads 3..8 unconnected).
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({
                "component": format!("component-{}", symbols[0].1),
                "library": soic8.library,
                "definition": soic8.id,
                "definition_revision": soic8.revision,
                "mapping": {"1": "1", "2": "2"},
                "unconnected_pads": ["3", "4", "5", "6", "7", "8"],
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

    // Assign 0805 resistor to second component (1.00 mm pad gap, always reachable).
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

/// Done test: a fine-pitch fixture with a too-wide net class width reports one `pad.unreachable`
/// finding per affected pad with measured gap, width, clearance and required nm; narrowing the
/// class width clears the finding, and revision/undo stay untouched.
#[test]
fn fine_pitch_too_wide_net_reports_unreachable_pads_with_numbers() {
    let mut fixture = preroute_fixture(true, true);
    let before = fixture.session.snapshot().unwrap();
    let revision = fixture.session.revision();

    let reply = fixture.session.execute(PREROUTE_CHECK, &json!({"board": fixture.board, "expected_revision": revision})).unwrap();
    assert_eq!(fixture.session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &fixture.session.snapshot().unwrap()));

    let report = &reply["preroute_check"];
    assert_eq!(report["counts"], json!({"error": 1, "warning": 0, "info": 0, "total": 1}));
    let finding = &report["findings"][0];
    assert_eq!(finding["rule_id"], "pad.unreachable");
    assert_eq!(finding["severity"], "error");
    assert_eq!(finding["measured_nm"], 670_000);
    assert_eq!(finding["required_nm"], 800_000);
    assert_eq!(finding["width_nm"], 400_000);
    assert_eq!(finding["clearance_nm"], 200_000);
    assert!(finding["object_ids"][0].as_str().unwrap().ends_with(":1"));

    // Narrow the class width to 0.20 mm (required 0.60 mm <= 0.67 mm gap): zero findings.
    fixture
        .session
        .apply(
            net_classes::UPDATE,
            &json!({
                "class": fixture.wide_class,
                "name": "WidePower",
                "rules": {"clearance_nm": 200_000, "min_track_width_nm": 200_000, "preferred_track_width_nm": 200_000},
                "expected_revision": fixture.session.revision(),
            }),
        )
        .unwrap();
    let clean = fixture.session.execute(PREROUTE_CHECK, &json!({"board": fixture.board})).unwrap();
    assert_eq!(clean["preroute_check"]["counts"], json!({"error": 0, "warning": 0, "info": 0, "total": 0}));

    // Supplying an explicit 1.0 mm routing grid emits info-only `pad.off_grid` findings.
    let gridded = fixture.session.execute(PREROUTE_CHECK, &json!({"board": fixture.board, "grid_nm": 1_000_000})).unwrap();
    assert_eq!(gridded["preroute_check"]["counts"]["error"], 0);
    assert_eq!(gridded["preroute_check"]["counts"]["warning"], 0);
    assert!(gridded["preroute_check"]["counts"]["info"].as_u64().unwrap() > 0);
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
    assert_eq!(check["preroute_check"]["counts"], json!({"error": 2, "warning": 0, "info": 0, "total": 2}));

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
                "width_nm": DEFAULT_WIDTH_NM,
                "points": [fixture.soic_pad_1, mid, {"x_nm": fixture.res_pad_1.x_nm, "y_nm": mid.y_nm}, fixture.res_pad_1],
                "expected_revision": before_rev,
            }),
        )
        .unwrap();
    assert_eq!(rev, before_rev + 1);
    assert!(!fixture.session.project().unwrap().board.tracks.is_empty());
    let _ = fixture.outline;
}
