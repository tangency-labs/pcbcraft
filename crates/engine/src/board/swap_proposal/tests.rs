//! Original synthetic quad amplifier and package, placed, wired and accepted through the shared
//! production commands, then asked for swap proposals.

use super::*;
use crate::{
    ASSIGN_FOOTPRINT, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, PLACE_SYMBOL, PLACE_UNIT,
    SET_FOOTPRINT_TRANSFORM, Session,
    board::setup::{LayerPurpose, Side},
    error_codes::ErrorCode,
    library,
    persistence::encode_documents,
    schematic::GRID_NM,
};

const SOURCE: &str = "swap-proposal-tests";
const MANIFEST: &str = r#"{"format":"pcbcraft-library/1","id":"swap-proposal-tests","name":"Swap proposal tests","license":"MIT OR Apache-2.0"}"#;
const MM: i64 = 1_000_000;

/// Four equivalent amplifier units of three terminals each (output, then two symmetric inputs)
/// sharing supply terminal 13, plus an ungrouped power unit with terminal 14. Inputs 2 and 3 of
/// unit A may also trade places.
fn quad_symbol() -> Value {
    let mut terminals = Vec::new();
    let mut units = Vec::new();
    let mut gates = Vec::new();
    for (i, unit) in ["a", "b", "c", "d"].into_iter().enumerate() {
        let ids: Vec<_> = (1..=3).map(|pin| (i * 3 + pin).to_string()).collect();
        for (id, ty) in ids.iter().zip(["output", "input", "input"]) {
            terminals.push(json!({"id":id,"electrical_type":ty}));
        }
        units.push(json!({"id":unit,"drawing":[],"pins":[
            {"terminal":ids[0],"at_nm":[GRID_NM,0]}, {"terminal":ids[1],"at_nm":[-GRID_NM,0]},
            {"terminal":ids[2],"at_nm":[-GRID_NM,GRID_NM]}, {"terminal":"13","at_nm":[0,-GRID_NM]}
        ]}));
        gates.push(json!({"unit":unit,"terminals":[ids[0],ids[1],ids[2],"13"]}));
    }
    terminals.extend([json!({"id":"13","electrical_type":"power_in"}), json!({"id":"14","electrical_type":"power_in"})]);
    units.push(json!({"id":"power","drawing":[],"pins":[{"terminal":"14","at_nm":[0,0]}]}));
    json!({"format":library::SWAP_GROUP_FORMAT,"id":"quad-amp","revision":1,"name":"Synthetic quad amplifier",
        "reference_prefix":"U","default_value":"Quad","terminals":terminals,"units":units,
        "swap_groups":{"pins":[["2","3"]],"gates":[gates]}})
}

/// Where the package puts pad `n`: unit A's pads 1 to 3 run down from the origin 1 mm apart,
/// unit B's pads 4 to 6 likewise 10 mm to the right, units C and D repeat both 20 mm lower,
/// and the supply pads sit apart from every gate.
fn pad_center(n: i64) -> Point {
    match n {
        13 => Point { x_nm: 5 * MM, y_nm: -5 * MM },
        14 => Point { x_nm: 5 * MM, y_nm: 30 * MM },
        _ => {
            let (unit, role) = ((n - 1) / 3, (n - 1) % 3);
            Point { x_nm: (unit % 2) * 10 * MM, y_nm: (unit / 2) * 20 * MM + role * MM }
        }
    }
}

/// A not-for-manufacture package with one pad per logical terminal at [`pad_center`].
fn package() -> Value {
    let pads: Vec<_> = (1..=14)
        .map(|n| {
            let center = pad_center(n);
            json!({"number":n.to_string(),"center":{"x_nm":center.x_nm,"y_nm":center.y_nm},"width_nm":500_000,"height_nm":500_000,
            "rotation":0,"shape":"rectangle","copper":"component_side"})
        })
        .collect();
    json!({"format":"pcbcraft-footprint/1","library":SOURCE,"id":"quad-package","revision":1,"name":"Synthetic package",
        "license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"Synthetic swap proposal test","locator":"quad-package"},
        "pads":pads,"graphics":[]})
}

fn at(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Place unit A of the quad amplifier at a schematic position, pinning its exact revision.
fn place_quad_symbol(session: &mut Session, y_nm: i64) {
    let definition = session.libraries().latest_symbol(SOURCE, "quad-amp").unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();
    session
        .apply(
            PLACE_SYMBOL,
            &json!({"library":SOURCE,"definition":"quad-amp","definition_revision":1,
            "definition_digest":digest,"x_nm":0,"y_nm":y_nm,"expected_revision":session.revision()}),
        )
        .unwrap();
}

/// Board position of the pad a placed component's terminal maps to.
fn pad_point(session: &Session, component: u64, terminal: &str) -> Point {
    let project = session.project().unwrap();
    let board: &Board = &project.board;
    let footprint = board.footprints().iter().find(|footprint| footprint.component == component).unwrap();
    let pads = footprint.pads_for(terminal);
    footprint.pad_position(pads[0], board).unwrap()
}

/// A placed quad amplifier and its swap fixture.
struct Fixture {
    session: Session,
    quad: u64,
    footprint: String,
}

impl Fixture {
    /// Ask for proposals, checking that the reply edits nothing and repeats exactly.
    fn propose(&mut self, params: Value) -> Value {
        let revision = self.session.revision();
        let history = (self.session.undo.len(), self.session.redo.len(), self.session.history_root_revision());
        let saved = encode_documents(self.session.snapshot().unwrap()).unwrap();
        let reply = self.session.execute(PROPOSE_SWAPS, &params).unwrap();
        assert_eq!(reply["revision"], revision);
        assert_eq!(self.session.revision(), revision, "a proposal must not edit");
        assert_eq!(encode_documents(self.session.snapshot().unwrap()).unwrap(), saved, "a proposal must not change saved bytes");
        assert_eq!(self.session.execute(PROPOSE_SWAPS, &params).unwrap(), reply, "the same board gives the same proposals");
        assert_eq!((self.session.undo.len(), self.session.redo.len(), self.session.history_root_revision()), history);
        reply["swap_proposals"].clone()
    }

    /// The board view the session's commands read.
    fn view(&self) -> BoardView<'_> {
        let project = self.session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap()
    }

    /// The footprint ID of the first placed part other than the quad amplifier.
    fn other_footprint(&self) -> String {
        let project = self.session.project().unwrap();
        let footprint = project.board.footprints().iter().find(|footprint| footprint.component != self.quad).unwrap();
        format!("footprint-{}", footprint.id)
    }

    /// The front copper layer.
    fn front(&self) -> uuid::Uuid {
        self.view().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front)).unwrap().id
    }
}

/// Join one quad terminal to pad 1 of a new resistor whose pad 1 sits exactly at `target`.
/// Each resistor's pad 2 stays unconnected, so every joined net has exactly two pads.
fn link(session: &mut Session, quad: u64, index: i64, (unit, terminal, target): (&str, &str, Point)) {
    let before: BTreeSet<u64> = session.project().unwrap().symbols().iter().map(|symbol| symbol.component).collect();
    session.apply(PLACE_RESISTOR, &json!({"x_nm":index * 10 * GRID_NM,"y_nm":40 * GRID_NM,"expected_revision":session.revision()})).unwrap();
    let project = session.project().unwrap();
    let resistor = project.symbols().iter().find(|symbol| !before.contains(&symbol.component)).unwrap();
    let (resistor_symbol, component) = (resistor.id(), resistor.component);
    let quad_symbol = project.symbols().iter().find(|symbol| symbol.component == quad && symbol.unit_id() == unit).unwrap().id();
    let definition = super::super::definition::basic_components("resistor-0402").unwrap();
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(
            PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component":format!("component-{component}"),"x_nm":target.x_nm,"y_nm":target.y_nm,"expected_revision":session.revision()}),
        )
        .unwrap();
    // Shift the part by its pad 1 offset so that pad, not the part origin, lands on the target.
    let pad = pad_point(session, component, "1");
    if pad != target {
        let project = session.project().unwrap();
        let id = project.board.footprints().iter().find(|footprint| footprint.component == component).unwrap().id;
        session
            .apply(
                SET_FOOTPRINT_TRANSFORM,
                &json!({"footprint":format!("footprint-{id}"),"x_nm":2 * target.x_nm - pad.x_nm,"y_nm":2 * target.y_nm - pad.y_nm,
                "rotation":0,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    assert_eq!(pad_point(session, component, "1"), target);
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":quad_symbol,"terminal":terminal},"to":{"symbol":resistor_symbol,"terminal":"1"},
            "expected_revision":session.revision()}),
        )
        .unwrap();
}

/// Every unit of one quad amplifier placed with its package at the origin, each link joined
/// to its own resistor pad, then two copper layers set up and the result accepted.
fn fixture(links: &[(&str, &str, Point)]) -> Fixture {
    fixture_with_symbol(links, quad_symbol())
}

/// Load the supplied equivalent or non-equivalent symbol before placing the same package.
fn fixture_with_symbol(links: &[(&str, &str, Point)], symbol: Value) -> Fixture {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session
        .execute(
            "library.load_source",
            &json!({"source":SOURCE,"documents":{
                "library.json":MANIFEST,"symbols/quad.json":symbol.to_string(),"footprints/quad.json":package().to_string(),
            }}),
        )
        .unwrap();
    assert!(session.libraries().footprint(SOURCE, "quad-package", 1).is_some(), "synthetic package did not load");
    place_quad_symbol(&mut session, 0);
    let quad = session.project().unwrap().symbols()[0].component;
    for (i, unit) in ["b", "c", "d", "power"].into_iter().enumerate() {
        session
            .apply(
                PLACE_UNIT,
                &json!({"component":format!("component-{quad}"),"unit":unit,"x_nm":(i + 1) as i64 * 10 * GRID_NM,"y_nm":0,
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let mapping: serde_json::Map<String, Value> = (1..=14).map(|n| (n.to_string(), json!(n.to_string()))).collect();
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":format!("component-{quad}"),"library":SOURCE,"definition":"quad-package","definition_revision":1,
            "mapping":mapping,"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":format!("component-{quad}"),"x_nm":0,"y_nm":0,"expected_revision":session.revision()}))
        .unwrap();
    for n in 1..=14 {
        assert_eq!(pad_point(&session, quad, &n.to_string()), pad_center(n), "pad {n}");
    }
    for (index, &link_to) in links.iter().enumerate() {
        link(&mut session, quad, index as i64, link_to);
    }
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let project = session.project().unwrap();
    let id = project.board.footprints().iter().find(|footprint| footprint.component == quad).unwrap().id;
    Fixture { session, quad, footprint: format!("footprint-{id}") }
}

/// Output 1 of unit A is wired to a pad 2 mm right of unit B, and output 4 of unit B to a pad
/// 2 mm left of unit A, so both 12 mm connections cross the part.
fn crosswise() -> Fixture {
    fixture(&[("a", "1", at(12 * MM, 0)), ("b", "4", at(-2 * MM, 0))])
}

/// Crosswise gates swap: exchanging units A and B moves each output next to its far pad, and
/// the two nets drop from 24 mm to 4 mm. The search then stops, since no further exchange
/// shortens anything.
#[test]
fn crosswise_gates_swap_and_total_length_drops_by_twenty_millimetres() {
    let mut fixture = crosswise();
    let report = fixture.propose(json!({}));
    assert_eq!(report["version"], 1);
    assert_eq!(report["limit"], DEFAULT_LIMIT);
    assert_eq!(report["include_routed"], false);
    assert_eq!(report["footprint_filter"], Value::Null);
    assert_eq!((report["parts"].as_u64(), report["complete"].as_bool()), (Some(1), Some(true)));
    assert_eq!(report["incomplete_reason"], Value::Null);
    assert_eq!(report["skipped"], json!({"rows":[],"omitted":0}));
    assert_eq!(report["proposals"]["omitted"], 0);
    let rows = report["proposals"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:#?}");
    let swap = &rows[0];
    assert_eq!(swap["footprint"], json!(fixture.footprint));
    assert!(swap["reference"].is_string());
    assert_eq!((swap["kind"].as_str(), swap["from"].as_str(), swap["to"].as_str()), (Some("gate"), Some("a"), Some("b")));
    // The shared supply terminal 13 stays where it is.
    assert_eq!(swap["terminal_map"], json!([["1", "4"], ["2", "5"], ["3", "6"]]));
    assert_eq!(swap["nets"].as_array().unwrap().len(), 2);
    assert_eq!(swap["component"], format!("component-{}", fixture.quad));
    let rows = swap["assignments"].as_array().unwrap();
    assert_eq!(rows.len(), 6);
    for pair in rows.as_chunks::<2>().0 {
        assert_eq!(pair[0]["proposed_net"], pair[1]["old_net"]);
        assert_eq!(pair[1]["proposed_net"], pair[0]["old_net"]);
        for row in pair {
            assert_eq!(row["pads"], json!([row["terminal"]]));
            assert_ne!(row["terminal"], "13");
        }
    }
    assert!(rows[0]["old_net"].is_number());
    assert_ne!(rows[0]["old_net"], rows[0]["proposed_net"]);
    assert_eq!(swap["routed"], false);
    assert_eq!(
        (swap["length_before_nm"].as_i64(), swap["length_after_nm"].as_i64(), swap["drop_nm"].as_i64()),
        (Some(24 * MM), Some(4 * MM), Some(20 * MM))
    );
    assert_eq!(report["totals"], json!({"nets":2,"length_before_nm":24 * MM,"length_after_nm":4 * MM,"drop_nm":20 * MM}));

    // The view method gives the same figures as the command.
    let direct = fixture.view().propose_swaps(None, false, DEFAULT_LIMIT).unwrap();
    assert_eq!(direct.totals, SwapTotals { nets: 2, length_before_nm: 24 * MM, length_after_nm: 4 * MM, drop_nm: 20 * MM });
    assert_eq!(serde_json::to_value(&direct.proposals).unwrap(), report["proposals"]);

    // Before any swap the measured nets add up to the placement report's airwire length.
    let placement = fixture.session.execute(super::super::placement_report::PLACEMENT_REPORT, &json!({})).unwrap();
    assert_eq!(placement["placement_report"]["length_nm"], report["totals"]["length_before_nm"]);
}

/// Copper on output 1 keeps unit A in place unless routed pins are included; then the same
/// swap is proposed and marked routed. Copper never counts toward the measured length.
#[test]
fn routed_pins_stay_unless_included() {
    let mut fixture = crosswise();
    let front = fixture.front();
    let pad = pad_center(1);
    fixture
        .session
        .apply(
            super::super::track::ADD_TRACKS,
            &json!({"layer":front,"width_nm":250_000,"points":[{"x_nm":pad.x_nm,"y_nm":pad.y_nm},{"x_nm":pad.x_nm,"y_nm":pad.y_nm - 3 * MM}],
            "expected_revision":fixture.session.revision()}),
        )
        .unwrap();
    let kept = fixture.propose(json!({}));
    assert_eq!(kept["proposals"], json!({"rows":[],"omitted":0}));
    assert_eq!(kept["totals"], json!({"nets":0,"length_before_nm":0,"length_after_nm":0,"drop_nm":0}));
    let skipped = kept["skipped"]["rows"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{skipped:#?}");
    assert_eq!(skipped[0]["footprint"], json!(fixture.footprint));
    assert_eq!((skipped[0]["unit"].as_str(), skipped[0]["terminal"].as_str(), skipped[0]["reason"].as_str()), (Some("a"), None, Some("routed")));

    let included = fixture.propose(json!({"include_routed":true}));
    assert_eq!(included["include_routed"], true);
    assert_eq!(included["skipped"]["rows"], json!([]));
    let rows = included["proposals"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!((rows[0]["kind"].as_str(), rows[0]["from"].as_str(), rows[0]["to"].as_str()), (Some("gate"), Some("a"), Some("b")));
    assert_eq!(rows[0]["routed"], true);
    assert_eq!(rows[0]["drop_nm"], 20 * MM);
    assert_eq!(included["totals"]["drop_nm"], 20 * MM);
}

/// Inputs 2 and 3 of unit A wired to pads up-left and down-left of the opposite input trade
/// places: each 4.24 mm diagonal becomes a 3.61 mm one.
#[test]
fn crossed_inputs_swap_as_pins() {
    let mut fixture = fixture(&[("a", "2", at(-3 * MM, 4 * MM)), ("a", "3", at(-3 * MM, -MM))]);
    let diagonal = |dx: i64, dy: i64| airwire_length_nm(at(0, 0), at(dx, dy));
    let (before, after) = (2 * diagonal(3 * MM, 3 * MM), 2 * diagonal(3 * MM, 2 * MM));
    assert_eq!((before, after), (8_485_282, 7_211_102));
    let report = fixture.propose(json!({}));
    let rows = report["proposals"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:#?}");
    let swap = &rows[0];
    assert_eq!((swap["kind"].as_str(), swap["from"].as_str(), swap["to"].as_str()), (Some("pin"), Some("2"), Some("3")));
    assert_eq!(swap["terminal_map"], json!([["2", "3"]]));
    assert_eq!(
        (swap["length_before_nm"].as_i64(), swap["length_after_nm"].as_i64(), swap["drop_nm"].as_i64()),
        (Some(before), Some(after), Some(1_274_180))
    );
    assert_eq!(report["totals"], json!({"nets":2,"length_before_nm":before,"length_after_nm":after,"drop_nm":1_274_180}));
}

/// An exchange that saves nothing is not proposed: an input equally far from both input pads
/// stays, and the totals are zero.
#[test]
fn equal_lengths_propose_nothing() {
    let mut fixture = fixture(&[("a", "2", at(-3 * MM, 1_500_000))]);
    let report = fixture.propose(json!({}));
    assert_eq!(report["proposals"], json!({"rows":[],"omitted":0}));
    assert_eq!(report["totals"], json!({"nets":0,"length_before_nm":0,"length_after_nm":0,"drop_nm":0}));
    assert_eq!((report["parts"].as_u64(), report["complete"].as_bool()), (Some(1), Some(true)));
}

/// The spanning length is the exact minimum spanning tree with each edge rounded.
#[test]
fn spanning_length_is_the_minimum_tree() {
    assert_eq!(spanning_length_nm(&[]), 0);
    assert_eq!(spanning_length_nm(&[at(5, 5)]), 0);
    assert_eq!(spanning_length_nm(&[at(0, 0), at(3, 4)]), 5);
    // Each diagonal edge of the unit square rounds down on its own, never as a sum.
    assert_eq!(spanning_length_nm(&[at(0, 0), at(1, 1), at(2, 2)]), 2);
    let cross = [at(0, 0), at(10 * MM, 0), at(-10 * MM, 0), at(0, 10 * MM), at(0, -10 * MM)];
    assert_eq!(spanning_length_nm(&cross), 40 * MM);
    let mut reversed = cross;
    reversed.reverse();
    assert_eq!(spanning_length_nm(&reversed), 40 * MM);
    // A far corner joins through its nearest point, not the first one.
    assert_eq!(spanning_length_nm(&[at(0, 0), at(10 * MM, 0), at(10 * MM, MM)]), 11 * MM);
}

/// The footprint filter limits the search; unknown IDs, malformed parameters and boards
/// without accepted connectivity are refused without editing.
#[test]
fn filter_limit_and_refusals() {
    let mut fixture = crosswise();
    let scoped = fixture.propose(json!({"footprints":[fixture.footprint]}));
    assert_eq!(scoped["footprint_filter"], json!([fixture.footprint]));
    assert_eq!(scoped["totals"]["drop_nm"], 20 * MM);
    let resistor = fixture.other_footprint();
    let other = fixture.propose(json!({"footprints":[resistor]}));
    assert_eq!((other["parts"].as_u64(), other["proposals"]["rows"].as_array().map(Vec::len)), (Some(0), Some(0)));
    assert_eq!(other["totals"]["nets"], 0);
    let one = fixture.propose(json!({"limit":1}));
    assert_eq!((one["limit"].as_u64(), one["proposals"]["omitted"].as_u64()), (Some(1), Some(0)));

    let revision = fixture.session.revision();
    let refused = |session: &mut Session, params: Value| session.execute(PROPOSE_SWAPS, &params).unwrap_err();
    let error = refused(&mut fixture.session, json!({"footprints":["footprint-999"]}));
    assert_eq!(error.code(), ErrorCode::NotFound);
    for params in [json!({"limit":0}), json!({"limit":1001}), json!({"include_routed":"yes"}), json!({"footprints":[]})] {
        assert_eq!(refused(&mut fixture.session, params.clone()).code(), ErrorCode::InvalidParams, "{params}");
    }
    assert_eq!(fixture.session.revision(), revision);

    let mut fresh = Session::default();
    fresh.apply("project.new", &json!({"create_board":true})).unwrap();
    let error = refused(&mut fresh, json!({}));
    assert_eq!((error.code(), error.to_string().contains("accepted connectivity")), (ErrorCode::Unavailable, true));
}

/// A second quad amplifier with no placement is listed as skipped, except when a footprint
/// filter names the placements to search.
#[test]
fn unplaced_parts_are_skipped() {
    let mut fixture = crosswise();
    place_quad_symbol(&mut fixture.session, 80 * GRID_NM);
    let report = fixture.propose(json!({}));
    let skipped = report["skipped"]["rows"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{skipped:#?}");
    assert_eq!(skipped[0]["reason"], "unplaced");
    assert_eq!(skipped[0]["footprint"], Value::Null);
    assert!(skipped[0]["reference"].is_string());
    assert_eq!(report["totals"]["drop_nm"], 20 * MM);
    let scoped = fixture.propose(json!({"footprints":[fixture.footprint]}));
    assert_eq!(scoped["skipped"]["rows"], json!([]));
    let limited = fixture.propose(json!({"limit":1}));
    assert_eq!(limited["skipped"]["omitted"], 0);
}

/// Neither a shorter path nor matching terminal types can authorize an exchange.
#[test]
fn no_declaration_no_swap() {
    let mut symbol = quad_symbol();
    symbol.as_object_mut().unwrap().remove("swap_groups");
    symbol["format"] = json!(library::SYMBOL_FORMAT_V4);
    let mut fixture = fixture_with_symbol(&[("a", "1", at(12 * MM, 0)), ("b", "4", at(-2 * MM, 0))], symbol);
    assert_eq!(fixture.propose(json!({}))["proposals"]["rows"], json!([]));
}

/// Role order is independent of pad number, symbol drawing order and electrical type.
#[test]
fn gate_assignment_respects_explicit_role_order() {
    let mut symbol = quad_symbol();
    symbol["swap_groups"]["gates"][0][1]["terminals"] = json!(["4", "6", "5", "13"]);
    let mut fixture = fixture_with_symbol(&[("a", "1", at(12 * MM, 0)), ("b", "4", at(-2 * MM, 0))], symbol);
    assert_eq!(fixture.propose(json!({}))["proposals"]["rows"][0]["terminal_map"], json!([["1", "4"], ["2", "6"], ["3", "5"]]));
}

/// A pending package remap is not the accepted assignment, even when all pads exist.
#[test]
fn stale_mapping_is_not_used_for_a_proposal() {
    let mut fixture = crosswise();
    let mut mapping: serde_json::Map<String, Value> = (1..=14).map(|n| (n.to_string(), json!(n.to_string()))).collect();
    mapping.insert("1".into(), json!("4"));
    mapping.insert("4".into(), json!("1"));
    fixture.session.apply(ASSIGN_FOOTPRINT,&json!({"component":format!("component-{}",fixture.quad),"library":SOURCE,"definition":"quad-package","definition_revision":1,"mapping":mapping,"expected_revision":fixture.session.revision()})).unwrap();
    let report = fixture.propose(json!({}));
    assert_eq!(report["proposals"]["rows"], json!([]));
    assert_eq!(report["skipped"]["rows"][0]["reason"], "stale_mapping");
}

/// A missing physical role cannot be dropped from an otherwise profitable gate swap.
#[test]
fn incomplete_gate_is_skipped() {
    let fixture = crosswise();
    let mut project = fixture.session.project().unwrap().clone();
    let board = std::sync::Arc::make_mut(&mut project.board);
    let index = board.by_component[&fixture.quad];
    board.footprints[index].mapping.as_mut().unwrap().remove("2");
    let result = project.board_view(project.board_target().unwrap()).unwrap().propose_swaps(None, false, 20).unwrap();
    assert!(result.proposals.rows.is_empty());
    assert_eq!(result.skipped.rows[0].reason, SkipReason::IncompatibleMapping);
}

/// Snapshot reads preserve the headless report and discard results canceled before or after work.
#[test]
fn swap_proposal_job_checks_cancellation_and_matches_headless() {
    let mut fixture = crosswise();
    let params = json!({"limit":1,"footprints":[fixture.footprint]});
    let expected = fixture.session.execute(PROPOSE_SWAPS, &params).unwrap();
    let mut cold = fixture.session.project().unwrap().clone();
    cold.named_graph = std::sync::Arc::default();
    fixture.session.project = Some(std::sync::Arc::new(cold));
    let mut job = fixture.session.swap_proposal_job(&params).unwrap();
    assert!(job.source().is_current(&fixture.session));
    assert_eq!(job.progress().completed, 0);
    job.run();
    assert_eq!(job.take_result().unwrap().unwrap(), expected);
    assert!(fixture.session.project().unwrap().named_graph.get().is_none(), "the editor's graph must stay cold");
    assert!(job.take_result().is_none());
    for before in [true, false] {
        let mut job = fixture.session.swap_proposal_job(&params).unwrap();
        let cancel = job.cancellation();
        cancel.store(before, Ordering::Relaxed);
        job.run();
        assert_eq!(job.progress().completed, usize::from(!before));
        cancel.store(true, Ordering::Relaxed);
        assert!(job.take_result().is_none());
    }
}

/// A small filtered query still admits the whole project before it builds current connectivity.
/// Repeated names alone cross the preview graph's conservative collision allowance.
#[test]
fn swap_proposal_refuses_dense_graph_before_reconstruction() {
    use std::sync::Arc;
    let mut fixture = crosswise();
    let mut project = fixture.session.project().unwrap().clone();
    let sheet = &mut Arc::make_mut(&mut project.sheets)[0];
    sheet.net_labels = Arc::new(
        (0..crate::net_labels::MAX_LABELS)
            .map(|index| crate::net_labels::Label {
                id: 20_000 + index as u64,
                name: "REPEATED".into(),
                style: crate::net_labels::Style::Local,
                shape: None,
                at: at(index as i64 * MM, 0),
                rotation: 0,
                text: None,
            })
            .collect(),
    );
    sheet.connectivity = Arc::default();
    project.named_graph = Arc::default();
    fixture.session.project = Some(Arc::new(project));
    let params = json!({"limit":1,"footprints":[fixture.footprint]});
    let mut job = fixture.session.swap_proposal_job(&params).unwrap();
    job.run();
    let refusal = job.take_result().unwrap().unwrap_err();
    assert_eq!(refusal.code(), ErrorCode::Unavailable);
    assert!(refusal.to_string().contains("graph units"), "{refusal}");
    assert_eq!(fixture.session.execute(PROPOSE_SWAPS, &params).unwrap_err().to_string(), refusal.to_string());
    assert!(fixture.session.project().unwrap().named_graph.get().is_none());
}

/// A contact pass uses its exact allowance and checks the cancellation flag before another batch.
#[test]
fn swap_proposal_contact_walk_stops_at_budget_or_cancellation() {
    let fixture = crosswise();
    let (_, inputs) = Inputs::capture(fixture.view());
    let mut batches = Vec::new();
    let exhausted = walk_contacts(&inputs, 257, |batch| {
        batches.push(batch);
        false
    });
    assert!(exhausted.unwrap_err().contains("contact work"));
    assert_eq!(batches, [256, 1]);
    let canceled = walk_contacts(&inputs, MAX_CONTACT_WORK, |batch| {
        batches.push(batch);
        inputs.cancel.store(true, Ordering::Relaxed);
        false
    });
    assert!(canceled.unwrap_err().contains("canceled"));
    assert_eq!(batches, [256, 1, 256]);
}

/// A search that runs out of work keeps what it found and says it stopped.
#[test]
fn exhausted_search_is_marked_incomplete() {
    let fixture = crosswise();
    let (_, inputs) = Inputs::capture(fixture.view());
    let stopped = fixture.view().propose_swaps_within(None, false, DEFAULT_LIMIT, 1, &inputs).unwrap();
    assert!(!stopped.complete);
    assert!(stopped.incomplete_reason.as_deref().is_some_and(|reason| reason.contains("stopped")));
    assert!(stopped.proposals.rows.is_empty());
    assert_eq!(stopped.totals, SwapTotals::default());
    let finished = fixture.view().propose_swaps_within(None, false, DEFAULT_LIMIT, MAX_SEARCH_WORK, &inputs).unwrap();
    assert!(finished.complete && finished.incomplete_reason.is_none());
    assert_eq!(finished.proposals.rows.len(), 1);
    assert_eq!(fixture.quad, fixture.session.project().unwrap().symbols()[0].component);
}

/// A moving pad touching another same-net land is routed both on pad-only contact and when
/// a track meets only that neighbour's far edge, with identical results before and after a
/// zero-zone fill.
#[test]
fn direct_pad_contact_and_remote_track_are_routed_before_and_after_zero_zone_fill() {
    let neighbour = at(0, -450_000);
    let mut fixture = fixture(&[("a", "1", at(12 * MM, 0)), ("b", "4", at(-2 * MM, 0)), ("a", "1", neighbour)]);
    let before = spanning_length_nm(&[pad_center(1), neighbour, at(12 * MM, 0)]) + 12 * MM;
    let after = spanning_length_nm(&[pad_center(4), neighbour, at(12 * MM, 0)]) + 2 * MM;
    let drop = before - after;
    assert!(drop > 10 * MM, "expected profitable gate swap, got drop {drop}");

    // Pad-only contact: no tracks, vias, arcs or zones exist on the board.
    assert!(fixture.view().tracks().is_empty());
    assert!(fixture.view().vias().is_empty());
    assert!(fixture.view().arc_tracks().is_empty());
    assert!(fixture.view().zones().is_empty());
    let pad_only = fixture.propose(json!({}));
    assert_eq!(pad_only["proposals"], json!({"rows":[],"omitted":0}));
    assert_eq!(pad_only["totals"], json!({"nets":0,"length_before_nm":0,"length_after_nm":0,"drop_nm":0}));
    assert_eq!(pad_only["skipped"]["rows"].as_array().unwrap().len(), 1);
    assert_eq!(
        (
            pad_only["skipped"]["rows"][0]["footprint"].as_str(),
            pad_only["skipped"]["rows"][0]["unit"].as_str(),
            pad_only["skipped"]["rows"][0]["reason"].as_str(),
        ),
        (Some(fixture.footprint.as_str()), Some("a"), Some("routed"))
    );
    let pad_only_opt_in = fixture.propose(json!({"include_routed":true}));
    assert_eq!(pad_only_opt_in["skipped"]["rows"], json!([]));
    assert_eq!(pad_only_opt_in["proposals"]["rows"].as_array().unwrap().len(), 1);
    assert_eq!(pad_only_opt_in["proposals"]["rows"][0]["routed"], true);
    assert_eq!(pad_only_opt_in["proposals"]["rows"][0]["drop_nm"], drop);

    // Add a track on the touching neighbour's far edge, 325 um away from U1 pad 1.
    let front = fixture.front();
    fixture
        .session
        .apply(
            super::super::track::ADD_TRACKS,
            &json!({"layer":front,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":-700_000},{"x_nm":0,"y_nm":-3 * MM}],
            "expected_revision":fixture.session.revision()}),
        )
        .unwrap();
    assert!(fixture.view().filled_zones().is_none());
    let legacy = fixture.view().copper().unwrap();
    let track_island = legacy.tracks[&fixture.view().tracks()[0].id];
    assert_ne!(legacy.pads[&(fixture.footprint.clone(), "1".into())], track_island, "legacy copper misses the direct pad bridge");

    let before_fill = fixture.propose(json!({}));
    assert_eq!(before_fill["proposals"], json!({"rows":[],"omitted":0}));
    assert_eq!(before_fill["skipped"]["rows"][0]["unit"], "a");
    assert_eq!(before_fill["skipped"]["rows"][0]["reason"], "routed");
    let before_fill_opt_in = fixture.propose(json!({"include_routed":true}));
    assert_eq!(before_fill_opt_in["skipped"]["rows"], json!([]));
    assert_eq!(before_fill_opt_in["proposals"]["rows"][0]["routed"], true);
    assert_eq!(before_fill_opt_in["proposals"]["rows"][0]["drop_nm"], drop);

    // A completed zero-zone fill must give the exact same default and opt-in replies.
    assert!(fixture.view().zones().is_empty());
    assert!(fixture.view().fill_for_check().unwrap().zones.is_empty());
    assert!(matches!(fixture.view().filled_zones(), Some(Ok(_))));
    assert_eq!(fixture.propose(json!({})), before_fill);
    assert_eq!(fixture.propose(json!({"include_routed":true})), before_fill_opt_in);
}

/// A zone-only contact refuses pending, failed and unfilled pours, then excludes the
/// contacted member by default and flags it on opt-in once one ready fill is captured.
#[test]
fn zone_only_contact_requires_ready_fill_and_marks_member_routed() {
    let mut fixture = crosswise();
    let outline = fixture.view().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    fixture
        .session
        .apply(
            crate::ADD_DRAWING,
            &json!({"layer":outline,"points":[p(-10 * MM, -15 * MM), p(20 * MM, -15 * MM), p(20 * MM, 40 * MM), p(-10 * MM, 40 * MM)],
            "closed":true,"expected_revision":fixture.session.revision()}),
        )
        .unwrap();
    let pad_address = format!("{}:1", fixture.footprint);
    let target = fixture.view().net_class_target_for_copper(&pad_address).unwrap().unwrap();
    let front = fixture.front();
    let zone_points = [[-300_000, -3_500_000], [3_500_000, -3_500_000], [3_500_000, 300_000], [-300_000, 300_000]].map(|[x, y]| p(x, y));
    fixture
        .session
        .apply(
            super::super::zones::ADD_ZONE,
            &json!({"layer":front,"target":target,"points":zone_points,
            "options":super::super::zones::Options{connection:super::super::zones::Connection::Solid,min_island_area_nm2:0,
            ..super::super::zones::Options::default()},"expected_revision":fixture.session.revision()}),
        )
        .unwrap();

    // Pending fill refuses both default and include_routed rather than guessing from partial copper.
    assert!(fixture.view().filled_zones().is_none());
    assert_eq!(fixture.session.execute(PROPOSE_SWAPS, &json!({})).unwrap_err().code(), ErrorCode::Unavailable);
    assert_eq!(fixture.session.execute(PROPOSE_SWAPS, &json!({"include_routed":true})).unwrap_err().code(), ErrorCode::Unavailable);

    // Failed fill refuses with the failure reason.
    let job = fixture.session.prepare_zone_fill(fixture.view().target, false).unwrap();
    assert!(fixture.session.fail_zone_fill(job.source(), "zone fill worker failed".into()));
    let failed = fixture.session.execute(PROPOSE_SWAPS, &json!({})).unwrap_err();
    assert_eq!(failed.code(), ErrorCode::Unavailable);
    assert!(failed.to_string().contains("zone fill worker failed"), "{failed}");

    // Ready fill: U1 pad 1 touches only the filled zone island (no tracks, vias or arcs).
    fixture.session.execute(super::super::fill::REFILL_ZONES, &json!({})).unwrap();
    let fill = fixture.view().filled_zones().unwrap().unwrap();
    let pad_root = fill.copper.pads[&(fixture.footprint.clone(), "1".into())];
    let (_, inputs) = Inputs::capture(fixture.view());
    let islands = fill.zones.iter().map(|zone| zone.islands.len()).sum::<usize>();
    assert!(zone_contacts(&fill, &inputs, islands).unwrap().contains(&pad_root));
    assert!(zone_contacts(&fill, &inputs, islands - 1).unwrap_err().contains("zone islands"));
    assert!(
        (0..fill.zones[0].islands.len()).any(|i| fill.island_component(0, i) == Some(IslandComponent::Copper(pad_root))),
        "expected filled zone island contacting U1 pad 1"
    );
    let kept = fixture.propose(json!({}));
    assert_eq!(kept["proposals"], json!({"rows":[],"omitted":0}));
    assert_eq!(kept["skipped"]["rows"].as_array().unwrap().len(), 1);
    let skip = &kept["skipped"]["rows"][0];
    assert_eq!(
        (skip["footprint"].as_str(), skip["unit"].as_str(), skip["reason"].as_str()),
        (Some(fixture.footprint.as_str()), Some("a"), Some("routed"))
    );
    let included = fixture.propose(json!({"include_routed":true}));
    assert_eq!(included["skipped"]["rows"], json!([]));
    let rows = included["proposals"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!((rows[0]["kind"].as_str(), rows[0]["from"].as_str(), rows[0]["to"].as_str()), (Some("gate"), Some("a"), Some("b")));
    assert_eq!(rows[0]["routed"], true);
    assert_eq!(rows[0]["drop_nm"], 20 * MM);

    // A completed snapshot report cannot survive unfill, even at the same authored revision.
    let mut job = fixture.session.swap_proposal_job(&json!({"include_routed":true})).unwrap();
    job.run();
    assert_eq!(job.progress().completed, 1);
    assert!(job.source().is_current(&fixture.session));
    fixture.session.execute(super::super::fill::UNFILL_ZONES, &json!({})).unwrap();
    assert_eq!(job.source().revision(), fixture.session.revision());
    assert!(!job.source().is_current(&fixture.session));
    assert!(job.take_result().is_none());
    assert_eq!(fixture.session.execute(PROPOSE_SWAPS, &json!({})).unwrap_err().code(), ErrorCode::Unavailable);
}

/// An approved direct pad net tie on non-moving pads stays separate without a ready fill and
/// still allows gate swaps; any net tie touching a moving terminal (directly, via a copper bridge
/// or through an accepted internal jumper) skips the affected member as `incompatible_mapping`
/// even when `include_routed` is true.
#[test]
fn intentional_direct_pad_tie_stays_separate_without_ready_fill() {
    use super::super::{
        definition::USER_ARTWORK_FORMAT,
        pad_groups::Group,
        user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
    };
    use crate::library_graphics::{Fill, Geometry, Graphic};

    // (a) Direct pad net tie on non-moving supply pins 13 and 14 stays unrouted without a ready
    // fill and does not block swapping gates A and B; removing the tie makes the overlap routed.
    let fixture_fixed =
        fixture(&[("a", "1", at(12 * MM, 0)), ("b", "4", at(-2 * MM, 0)), ("a", "13", at(5 * MM, -10 * MM)), ("power", "14", at(5 * MM, 35 * MM))]);
    let mut project = fixture_fixed.session.project().unwrap().clone();
    let target = project.board_target().unwrap();
    let board = std::sync::Arc::make_mut(&mut project.board);
    let key = board.footprints()[board.by_component[&fixture_fixed.quad]].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.pads.iter_mut().find(|pad| pad.number == "14").unwrap().center = pad_center(13);
    definition.net_ties = vec![Group { id: "tie".into(), pads: vec!["13".into(), "14".into()] }];

    let tied_view = project.board_view(target).unwrap();
    assert!(tied_view.filled_zones().is_none());
    assert!(routed_pads(tied_view, &accepted_jumpers(tied_view), &Inputs::capture(tied_view).1).unwrap().is_empty());
    let tied = tied_view.propose_swaps(None, false, DEFAULT_LIMIT).unwrap();
    assert_eq!(tied.proposals.rows.len(), 1);
    assert_eq!((tied.proposals.rows[0].from.as_str(), tied.proposals.rows[0].to.as_str()), ("a", "b"));
    assert!(!tied.proposals.rows[0].routed);
    assert_eq!(tied.proposals.rows[0].drop_nm, 20 * MM);

    let board = std::sync::Arc::make_mut(&mut project.board);
    std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap()).net_ties.clear();
    let untied_view = project.board_view(target).unwrap();
    let untied_routed = routed_pads(untied_view, &accepted_jumpers(untied_view), &Inputs::capture(untied_view).1).unwrap();
    assert!(untied_routed.contains(&(fixture_fixed.footprint.clone(), "13".into())));
    assert!(untied_routed.contains(&(fixture_fixed.footprint.clone(), "14".into())));

    // (b1) Direct pad net tie touching moving gate A output pad 1 skips unit A as
    // `incompatible_mapping` under both `include_routed: false` and `include_routed: true`.
    let fixture_moving = fixture(&[("a", "1", at(12 * MM, 0)), ("b", "4", at(-2 * MM, 0)), ("power", "14", at(5 * MM, 35 * MM))]);
    let mut project = fixture_moving.session.project().unwrap().clone();
    let target = project.board_target().unwrap();
    let board = std::sync::Arc::make_mut(&mut project.board);
    let key = board.footprints()[board.by_component[&fixture_moving.quad]].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.pads.iter_mut().find(|pad| pad.number == "14").unwrap().center = pad_center(1);
    definition.net_ties = vec![Group { id: "tie".into(), pads: vec!["1".into(), "14".into()] }];
    let moving_view = project.board_view(target).unwrap();
    assert!(routed_pads(moving_view, &accepted_jumpers(moving_view), &Inputs::capture(moving_view).1).unwrap().is_empty());
    for include_routed in [false, true] {
        let report = moving_view.propose_swaps(None, include_routed, DEFAULT_LIMIT).unwrap();
        assert!(report.proposals.rows.is_empty(), "{report:#?}");
        assert!(
            report.skipped.rows.iter().any(|row| row.unit.as_deref() == Some("a") && row.reason == SkipReason::IncompatibleMapping),
            "unit a must be skipped as incompatible_mapping: {:#?}",
            report.skipped.rows
        );
    }

    // (b2) A `CopperOwner::NetTie` bridge touching moving pin 2 (in both gate A and pin group
    // [2, 3]) skips both unit A and pin 2 as `incompatible_mapping` even with `include_routed`.
    let mut fixture_bridge = fixture(&[("a", "2", at(-2 * MM, 2 * MM)), ("a", "3", at(-2 * MM, MM)), ("power", "14", at(5 * MM, 35 * MM))]);
    let mut snapshot = fixture_bridge.session.snapshot().unwrap();
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut snapshot).board);
    let key = board.footprints()[board.by_component[&fixture_bridge.quad]].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.into();
    // Place pad 14 at (2 mm, 1 mm) beside pad 2 at (0, 1 mm) and bridge them with NetTie copper.
    definition.pads.iter_mut().find(|pad| pad.number == "14").unwrap().center = at(2 * MM, MM);
    definition.net_ties = vec![Group { id: "bridge".into(), pads: vec!["2".into(), "14".into()] }];
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::NetTie { id: "bridge".into() } },
        shape: Graphic { geometry: Geometry::Rectangle { min: at(0, 900_000), max: at(2 * MM, 1_100_000) }, stroke_nm: 0, fill: Fill::Solid },
    });
    fixture_bridge.session.open_snapshot(snapshot);
    for include_routed in [false, true] {
        let report = fixture_bridge.propose(json!({"include_routed":include_routed}));
        assert_eq!(report["proposals"], json!({"rows":[],"omitted":0}));
        let skipped = report["skipped"]["rows"].as_array().unwrap();
        assert!(
            skipped.iter().any(|row| row["unit"] == "a" && row["reason"] == "incompatible_mapping"),
            "unit a must be skipped as incompatible_mapping: {skipped:#?}"
        );
        assert!(
            skipped.iter().any(|row| row["terminal"] == "2" && row["reason"] == "incompatible_mapping"),
            "pin 2 must be skipped as incompatible_mapping: {skipped:#?}"
        );
    }

    // (b3) An auxiliary pad sharing an accepted internal jumper with moving pad 1 and belonging
    // to a net tie also skips unit A as `incompatible_mapping` under both `include_routed` modes.
    let mut fixture_jumpered = aux_pad_fixture(&[("a", "1", at(12 * MM, 0)), ("b", "4", at(-2 * MM, 0)), ("power", "14", at(5 * MM, 35 * MM))]);
    let mut snapshot = fixture_jumpered.session.snapshot().unwrap();
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut snapshot).board);
    let key = board.footprints()[board.by_component[&fixture_jumpered.quad]].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.into();
    definition.pads.iter_mut().find(|pad| pad.number == "1aux").unwrap().center = pad_center(14);
    definition.jumper_groups = vec![Group { id: "j1".into(), pads: vec!["1".into(), "1aux".into()] }];
    definition.net_ties = vec![Group { id: "tie".into(), pads: vec!["1aux".into(), "14".into()] }];
    fixture_jumpered.session.open_snapshot(snapshot);
    for include_routed in [false, true] {
        let report = fixture_jumpered.propose(json!({"include_routed":include_routed}));
        assert_eq!(report["proposals"], json!({"rows":[],"omitted":0}));
        let skipped = report["skipped"]["rows"].as_array().unwrap();
        assert!(
            skipped.iter().any(|row| row["unit"] == "a" && row["reason"] == "incompatible_mapping"),
            "unit a must be skipped as incompatible_mapping via jumpered net tie: {skipped:#?}"
        );
    }
}

/// Place the quad amplifier on a package where terminal 2 has two lands 2 mm apart at
/// `(0, 1 mm)` and `(0, 3 mm)`, while equivalent terminal 3 has one land at `(0, 6 mm)`.
fn multiland_fixture(links: &[(&str, &str, Point)]) -> Fixture {
    let mut pads: Vec<_> = (1..=14)
        .map(|n| {
            let center = if n == 3 { at(0, 6 * MM) } else { pad_center(n) };
            json!({"number":n.to_string(),"center":{"x_nm":center.x_nm,"y_nm":center.y_nm},"width_nm":500_000,"height_nm":500_000,
            "rotation":0,"shape":"rectangle","copper":"component_side"})
        })
        .collect();
    pads.push(json!({"number":"2b","center":{"x_nm":0,"y_nm":3 * MM},"width_nm":500_000,"height_nm":500_000,
        "rotation":0,"shape":"rectangle","copper":"component_side"}));
    let footprint = json!({"format":"pcbcraft-footprint/1","library":SOURCE,"id":"quad-multiland","revision":1,"name":"Synthetic multi-land package",
        "license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"Synthetic swap proposal test","locator":"quad-multiland"},
        "pads":pads,"graphics":[]});

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session
        .execute(
            "library.load_source",
            &json!({"source":SOURCE,"documents":{
                "library.json":MANIFEST,"symbols/quad.json":quad_symbol().to_string(),"footprints/quad.json":footprint.to_string(),
            }}),
        )
        .unwrap();
    place_quad_symbol(&mut session, 0);
    let quad = session.project().unwrap().symbols()[0].component;
    for (i, unit) in ["b", "c", "d", "power"].into_iter().enumerate() {
        session
            .apply(
                PLACE_UNIT,
                &json!({"component":format!("component-{quad}"),"unit":unit,"x_nm":(i + 1) as i64 * 10 * GRID_NM,"y_nm":0,
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let mut mapping: serde_json::Map<String, Value> = (1..=14).map(|n| (n.to_string(), json!(n.to_string()))).collect();
    mapping.insert("2".into(), json!(["2", "2b"]));
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":format!("component-{quad}"),"library":SOURCE,"definition":"quad-multiland","definition_revision":1,
            "mapping":mapping,"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":format!("component-{quad}"),"x_nm":0,"y_nm":0,"expected_revision":session.revision()}))
        .unwrap();
    for (index, &link_to) in links.iter().enumerate() {
        link(&mut session, quad, index as i64, link_to);
    }
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let project = session.project().unwrap();
    let id = project.board.footprints().iter().find(|footprint| footprint.component == quad).unwrap().id;
    Fixture { session, quad, footprint: format!("footprint-{id}") }
}

/// Two unwired equivalent pins cannot fabricate a saving from one pin's pad-only singleton,
/// and trading a connected multi-land pin for an unwired single-land pin preserves the
/// residual inter-land length on the newly unwired terminal.
#[test]
fn unwired_multiland_obligations_do_not_fabricate_savings() {
    // Both equivalent inputs 2 (two lands 2 mm apart) and 3 (one land) are logically unwired.
    let mut unwired = multiland_fixture(&[]);
    let baseline = unwired.session.project().unwrap().board.baseline.as_ref().unwrap();
    assert!(baseline.nets.iter().any(|net| net.accepted_origin() == Some(NetOrigin::PadOnly)));
    let report = unwired.propose(json!({}));
    assert_eq!(report["proposals"], json!({"rows":[],"omitted":0}));
    assert_eq!(report["totals"], json!({"nets":0,"length_before_nm":0,"length_after_nm":0,"drop_nm":0}));

    // Connected multi-land pin 2 traded for unwired single-land pin 3: external pad at
    // (-3 mm, 3 mm) gives 5 mm before (2 mm inter-land + 3 mm leg); moving to pin 3 at (0, 6 mm)
    // yields 4.24 mm for the net PLUS 2 mm residual inter-land on pin 2 = 6.24 mm > 5 mm.
    let mut no_gain = multiland_fixture(&[("a", "2", at(-3 * MM, 3 * MM))]);
    let report = no_gain.propose(json!({}));
    assert_eq!(report["proposals"], json!({"rows":[],"omitted":0}));
    assert_eq!(report["totals"], json!({"nets":0,"length_before_nm":0,"length_after_nm":0,"drop_nm":0}));

    // External pad at (-4 mm, 6 mm): before MST is 2 mm + 5 mm = 7 mm; after moving the net to
    // pin 3 at (0, 6 mm), the net is 4 mm PLUS 2 mm residual inter-land on pin 2 = 6 mm (1 mm drop).
    let mut gain = multiland_fixture(&[("a", "2", at(-4 * MM, 6 * MM))]);
    let report = gain.propose(json!({}));
    let rows = report["proposals"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:#?}");
    let swap = &rows[0];
    assert_eq!((swap["kind"].as_str(), swap["from"].as_str(), swap["to"].as_str()), (Some("pin"), Some("2"), Some("3")));
    assert_eq!(
        (swap["length_before_nm"].as_i64(), swap["length_after_nm"].as_i64(), swap["drop_nm"].as_i64()),
        (Some(7 * MM), Some(6 * MM), Some(MM))
    );
    assert_eq!(report["totals"], json!({"nets":1,"length_before_nm":7 * MM,"length_after_nm":6 * MM,"drop_nm":MM}));
    let assignments = swap["assignments"].as_array().unwrap();
    assert_eq!(assignments[0]["terminal"], "2");
    assert_eq!(assignments[0]["pads"], json!(["2", "2b"]));
    assert!(assignments[0]["old_net"].is_number());
    assert_eq!(assignments[0]["proposed_net"], Value::Null);
    assert_eq!(assignments[1]["terminal"], "3");
    assert_eq!(assignments[1]["old_net"], Value::Null);
    assert_eq!(assignments[1]["proposed_net"], assignments[0]["old_net"]);

    // Reverse direction: unwired multi-land pin 2 absorbs its 2 mm pad-only obligation when
    // receiving the schematic net from pin 3. External pad at (-4 mm, 3 mm) gives 5 mm + 2 mm =
    // 7 mm before (matching placement_report) and 4 mm + 2 mm = 6 mm after (1 mm drop).
    let mut reverse = multiland_fixture(&[("a", "3", at(-4 * MM, 3 * MM))]);
    let placement = reverse.session.execute(super::super::placement_report::PLACEMENT_REPORT, &json!({})).unwrap();
    let report = reverse.propose(json!({}));
    let rows = report["proposals"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:#?}");
    let swap = &rows[0];
    assert_eq!(placement["placement_report"]["length_nm"], json!(7 * MM));
    assert_eq!(
        (swap["length_before_nm"].as_i64(), swap["length_after_nm"].as_i64(), swap["drop_nm"].as_i64()),
        (Some(7 * MM), Some(6 * MM), Some(MM))
    );
    assert_eq!(report["totals"], json!({"nets":1,"length_before_nm":7 * MM,"length_after_nm":6 * MM,"drop_nm":MM}));
    let assignments = swap["assignments"].as_array().unwrap();
    assert_eq!(assignments[0]["terminal"], "2");
    assert_eq!(assignments[0]["old_net"], Value::Null, "pad-only singleton must not appear as a logical net");
    assert!(assignments[0]["proposed_net"].is_number());
    assert_eq!(assignments[1]["terminal"], "3");
    assert_eq!(assignments[1]["old_net"], assignments[0]["proposed_net"]);
    assert_eq!(assignments[1]["proposed_net"], Value::Null);

    // Crosswise gate swap on the same multi-land package: unwired multi-land pin 2 and
    // single-land pin 5 both stay null in assignments and leave the 20 mm gate saving exact.
    let mut gate = multiland_fixture(&[("a", "1", at(12 * MM, 0)), ("b", "4", at(-2 * MM, 0))]);
    let report = gate.propose(json!({}));
    let rows = report["proposals"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!((rows[0]["kind"].as_str(), rows[0]["drop_nm"].as_i64()), (Some("gate"), Some(20 * MM)));
    let pin2 = rows[0]["assignments"].as_array().unwrap().iter().find(|row| row["terminal"] == "2").unwrap();
    assert_eq!((&pin2["old_net"], &pin2["proposed_net"]), (&Value::Null, &Value::Null));
}

/// A legacy baseline with an unnamed singleton net of unknown origin skips the affected part
/// conservatively rather than guessing whether the singleton is transferable.
#[test]
fn ambiguous_legacy_singleton_origin_skips_part() {
    let fixture = multiland_fixture(&[("a", "1", at(12 * MM, 0)), ("b", "4", at(-2 * MM, 0))]);
    let mut project = fixture.session.project().unwrap().clone();
    let target = project.board_target().unwrap();
    let board = std::sync::Arc::make_mut(&mut project.board);
    let mut legacy = (**board.baseline.as_ref().unwrap()).clone();
    legacy.format = super::super::update::DISPLAY_FORMAT.into();
    for net in &mut legacy.nets {
        net.origin = None;
    }
    legacy.validate().unwrap();
    board.baseline = Some(std::sync::Arc::new(legacy));

    let report = project.board_view(target).unwrap().propose_swaps(None, false, DEFAULT_LIMIT).unwrap();
    assert!(report.proposals.rows.is_empty());
    assert_eq!(report.skipped.rows.len(), 1);
    assert_eq!(report.skipped.rows[0].reason, SkipReason::IncompatibleMapping);
}

/// Build a quad fixture with an extra unmapped auxiliary pad `1aux` at `(0, -2 mm)` and
/// `2aux` at `(-2 mm, 1 mm)` so internal jumper groups can attach to unmapped pads.
fn aux_pad_fixture(links: &[(&str, &str, Point)]) -> Fixture {
    let mut pads: Vec<_> = (1..=14)
        .map(|n| {
            let center = pad_center(n);
            json!({"number":n.to_string(),"center":{"x_nm":center.x_nm,"y_nm":center.y_nm},"width_nm":500_000,"height_nm":500_000,
            "rotation":0,"shape":"rectangle","copper":"component_side"})
        })
        .collect();
    pads.push(json!({"number":"1aux","center":{"x_nm":0,"y_nm":-2 * MM},"width_nm":500_000,"height_nm":500_000,
        "rotation":0,"shape":"rectangle","copper":"component_side"}));
    pads.push(json!({"number":"2aux","center":{"x_nm":-2 * MM,"y_nm":MM},"width_nm":500_000,"height_nm":500_000,
        "rotation":0,"shape":"rectangle","copper":"component_side"}));
    let footprint = json!({"format":"pcbcraft-footprint/1","library":SOURCE,"id":"quad-aux","revision":1,"name":"Synthetic aux-pad package",
        "license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"Synthetic swap proposal test","locator":"quad-aux"},
        "pads":pads,"graphics":[]});

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session
        .execute(
            "library.load_source",
            &json!({"source":SOURCE,"documents":{
                "library.json":MANIFEST,"symbols/quad.json":quad_symbol().to_string(),"footprints/quad.json":footprint.to_string(),
            }}),
        )
        .unwrap();
    place_quad_symbol(&mut session, 0);
    let quad = session.project().unwrap().symbols()[0].component;
    for (i, unit) in ["b", "c", "d", "power"].into_iter().enumerate() {
        session
            .apply(
                PLACE_UNIT,
                &json!({"component":format!("component-{quad}"),"unit":unit,"x_nm":(i + 1) as i64 * 10 * GRID_NM,"y_nm":0,
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let mapping: serde_json::Map<String, Value> = (1..=14).map(|n| (n.to_string(), json!(n.to_string()))).collect();
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":format!("component-{quad}"),"library":SOURCE,"definition":"quad-aux","definition_revision":1,
            "mapping":mapping,"unconnected_pads":["1aux","2aux"],"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":format!("component-{quad}"),"x_nm":0,"y_nm":0,"expected_revision":session.revision()}))
        .unwrap();
    for (index, &link_to) in links.iter().enumerate() {
        link(&mut session, quad, index as i64, link_to);
    }
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let project = session.project().unwrap();
    let id = project.board.footprints().iter().find(|footprint| footprint.component == quad).unwrap().id;
    Fixture { session, quad, footprint: format!("footprint-{id}") }
}

/// A track touching an unmapped auxiliary jumper pad marks the swappable terminal routed:
/// skipped by default (`include_routed: false`) and flagged `routed: true` on opt-in.
/// Also verifies a single-land jumpered terminal never swaps onto an unwired terminal.
#[test]
fn auxiliary_jumper_pad_track_marks_terminal_routed() {
    let mut fixture = aux_pad_fixture(&[("a", "1", at(12 * MM, 0)), ("b", "4", at(-2 * MM, 0))]);
    let mut snapshot = fixture.session.snapshot().unwrap();
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut snapshot).board);
    let key = board.footprints()[board.by_component[&fixture.quad]].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = super::super::definition::USER_ARTWORK_FORMAT.into();
    definition.jumper_groups = vec![super::super::pad_groups::Group { id: "j1".into(), pads: vec!["1".into(), "1aux".into()] }];
    fixture.session.open_snapshot(snapshot);

    // Route a track touching only unmapped pad 1aux at (0, -2 mm), away from pad 1 at (0, 0).
    let front = fixture.front();
    fixture
        .session
        .apply(
            super::super::track::ADD_TRACKS,
            &json!({"layer":front,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":-2 * MM},{"x_nm":0,"y_nm":-4 * MM}],
            "expected_revision":fixture.session.revision()}),
        )
        .unwrap();

    let kept = fixture.propose(json!({}));
    assert_eq!(kept["proposals"], json!({"rows":[],"omitted":0}));
    let skipped = kept["skipped"]["rows"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{skipped:#?}");
    assert_eq!((skipped[0]["unit"].as_str(), skipped[0]["reason"].as_str()), (Some("a"), Some("routed")));

    let included = fixture.propose(json!({"include_routed":true}));
    let rows = included["proposals"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!((rows[0]["kind"].as_str(), rows[0]["from"].as_str(), rows[0]["to"].as_str()), (Some("gate"), Some("a"), Some("b")));
    assert_eq!(rows[0]["routed"], true);
    assert_eq!(rows[0]["drop_nm"], 20 * MM);

    // Single-land pin 2 with auxiliary jumper 2aux must not swap onto unwired pin 3, which
    // would leave the jumper group without an accepted net.
    let mut single_unwired = aux_pad_fixture(&[("a", "2", at(-4 * MM, 6 * MM))]);
    let mut snapshot = single_unwired.session.snapshot().unwrap();
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut snapshot).board);
    let key = board.footprints()[board.by_component[&single_unwired.quad]].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = super::super::definition::USER_ARTWORK_FORMAT.into();
    definition.jumper_groups = vec![super::super::pad_groups::Group { id: "j2".into(), pads: vec!["2".into(), "2aux".into()] }];
    single_unwired.session.open_snapshot(snapshot);
    let report = single_unwired.propose(json!({}));
    assert_eq!(report["proposals"], json!({"rows":[],"omitted":0}));
}

/// A cross-terminal internal jumper group skips affected swappable members as
/// `incompatible_mapping` (even with `include_routed: true`) so a proposal never splits a
/// jumper across two nets and creates an internal short.
#[test]
fn cross_terminal_jumper_group_prevents_internal_short_swap() {
    let mut fixture = fixture(&[("a", "1", at(12 * MM, 0)), ("b", "4", at(-2 * MM, 0))]);
    // Tie terminal 2 onto the same schematic net as terminal 1 so the cross-terminal jumper
    // group ["1", "2"] has a single valid accepted net.
    let unit_a = fixture.session.project().unwrap().symbols().iter().find(|s| s.component == fixture.quad && s.unit == "a").unwrap().id();
    fixture
        .session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":unit_a,"terminal":"1"},"to":{"symbol":unit_a,"terminal":"2"},
            "expected_revision":fixture.session.revision()}),
        )
        .unwrap();
    let preview = fixture.session.execute(super::super::update::PREVIEW_UPDATE, &json!({"expected_revision":fixture.session.revision()})).unwrap();
    let token = preview["board_update_preview"]["plan_token"].clone();
    fixture.session.apply(super::super::update::APPLY_UPDATE, &json!({"plan_token":token,"expected_revision":fixture.session.revision()})).unwrap();

    let mut snapshot = fixture.session.snapshot().unwrap();
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut snapshot).board);
    let key = board.footprints()[board.by_component[&fixture.quad]].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = super::super::definition::USER_ARTWORK_FORMAT.into();
    definition.jumper_groups = vec![super::super::pad_groups::Group { id: "short-guard".into(), pads: vec!["1".into(), "2".into()] }];
    fixture.session.open_snapshot(snapshot);

    for include_routed in [false, true] {
        let report = fixture.propose(json!({"include_routed":include_routed}));
        assert_eq!(report["proposals"], json!({"rows":[],"omitted":0}));
        let skipped = report["skipped"]["rows"].as_array().unwrap();
        assert!(
            skipped.iter().any(|row| row["unit"] == "a" && row["reason"] == "incompatible_mapping"),
            "unit a must be skipped as incompatible_mapping: {skipped:#?}"
        );
        assert!(
            skipped.iter().any(|row| row["terminal"] == "2" && row["reason"] == "incompatible_mapping"),
            "pin 2 must be skipped as incompatible_mapping: {skipped:#?}"
        );
    }
}

/// When a multi-land terminal's pads are internally jumpered, its inter-land airwire length is
/// 0 nm and proposal lengths match `placement_report`.
#[test]
fn jumpered_multiland_terminal_matches_placement_report_and_zero_inter_land_length() {
    let add_jumper = |fixture: &mut Fixture| {
        let mut snapshot = fixture.session.snapshot().unwrap();
        let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut snapshot).board);
        let key = board.footprints()[board.by_component[&fixture.quad]].key().unwrap();
        let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.format = super::super::definition::USER_ARTWORK_FORMAT.into();
        definition.jumper_groups = vec![super::super::pad_groups::Group { id: "j2".into(), pads: vec!["2".into(), "2b".into()] }];
        fixture.session.open_snapshot(snapshot);
    };

    // Unwired multi-land pin 2 (jumpered pads 2 at (0, 1 mm) and 2b at (0, 3 mm)) receives the
    // net from pin 3 at (0, 6 mm) connected to (-4 mm, 3 mm): 5 mm before (0 mm inter-land,
    // matching placement_report) -> 4 mm after (to nearest pad 2b, 0 mm between 2 and 2b).
    let mut reverse = multiland_fixture(&[("a", "3", at(-4 * MM, 3 * MM))]);
    add_jumper(&mut reverse);
    let placement = reverse.session.execute(super::super::placement_report::PLACEMENT_REPORT, &json!({})).unwrap();
    let report = reverse.propose(json!({}));
    assert_eq!(placement["placement_report"]["length_nm"], json!(5 * MM));
    let rows = report["proposals"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(
        (rows[0]["length_before_nm"].as_i64(), rows[0]["length_after_nm"].as_i64(), rows[0]["drop_nm"].as_i64()),
        (Some(5 * MM), Some(4 * MM), Some(MM))
    );
    assert_eq!(report["totals"], json!({"nets":1,"length_before_nm":5 * MM,"length_after_nm":4 * MM,"drop_nm":MM}));

    // Connected jumpered multi-land pin 2 traded for unwired single-land pin 3: external pad at
    // (-4 mm, 6 mm) gives 5 mm before (matching placement_report; 0 mm between 2 and 2b) ->
    // 4 mm after on pin 3 plus 0 mm residual inter-land on jumpered pin 2 (1 mm drop).
    let mut forward = multiland_fixture(&[("a", "2", at(-4 * MM, 6 * MM))]);
    add_jumper(&mut forward);
    let placement = forward.session.execute(super::super::placement_report::PLACEMENT_REPORT, &json!({})).unwrap();
    let report = forward.propose(json!({}));
    assert_eq!(placement["placement_report"]["length_nm"], json!(5 * MM));
    let rows = report["proposals"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(
        (rows[0]["length_before_nm"].as_i64(), rows[0]["length_after_nm"].as_i64(), rows[0]["drop_nm"].as_i64()),
        (Some(5 * MM), Some(4 * MM), Some(MM))
    );
    assert_eq!(report["totals"], json!({"nets":1,"length_before_nm":5 * MM,"length_after_nm":4 * MM,"drop_nm":MM}));
}

/// On zero-zone boards, pad-copper errors and conflicting internal jumper groups fail closed
/// with `ErrorCode::Unavailable`, matching the zoned fill path.
#[test]
fn zero_zone_board_fails_closed_on_pad_copper_error_and_conflicting_jumpers() {
    use super::super::{
        definition::USER_ARTWORK_FORMAT,
        user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
    };
    use crate::library_graphics::{Fill, Geometry, Graphic};

    let mut fixture = crosswise();
    assert!(fixture.view().zones().is_empty());
    let mut snapshot = fixture.session.snapshot().unwrap();
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut snapshot).board);
    let key = board.footprints()[board.by_component[&fixture.quad]].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.into();
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::Pad { number: "1".into() } },
        shape: Graphic { geometry: Geometry::Rectangle { min: at(0, 5 * MM), max: at(500_000, 5_500_000) }, stroke_nm: 0, fill: Fill::Solid },
    });
    fixture.session.open_snapshot(snapshot);
    assert!(fixture.view().footprints().any(|fp| fp.pad_copper_error.is_some()));
    assert_eq!(fixture.session.execute(PROPOSE_SWAPS, &json!({})).unwrap_err().code(), ErrorCode::Unavailable);

    // Conflicting internal jumper group across two distinct accepted nets also fails closed.
    let mut conflict = crosswise();
    let mut snapshot = conflict.session.snapshot().unwrap();
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut snapshot).board);
    let key = board.footprints()[board.by_component[&conflict.quad]].key().unwrap();
    std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap()).jumper_groups =
        vec![super::super::pad_groups::Group { id: "bad".into(), pads: vec!["1".into(), "4".into()] }];
    conflict.session.open_snapshot(snapshot);
    assert_eq!(conflict.session.execute(PROPOSE_SWAPS, &json!({})).unwrap_err().code(), ErrorCode::Unavailable);
}
