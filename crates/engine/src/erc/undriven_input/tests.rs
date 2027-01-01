#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::{
    CONNECT_PINS, DRAW_WIRE, PLACE_SYMBOL, Session,
    erc::{self, missing_pull::tests::two_pin_symbol},
    hierarchy::{ADD_LABEL, CREATE_CHILD},
    library,
    persistence::encode_documents,
    pin_functions,
    schematic::{Point, WireEndpoint},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

mod replay;

const TEST_LIBRARY: &str = "erc-test-pins";

/// Apply a revision-checked command on the session.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Build a synthetic single-pin symbol JSON document for one `ElectricalType`.
fn one_pin_symbol_json(id: &str, electrical_type: ElectricalType) -> String {
    let mut symbol = json!({
        "format": "pcbcraft-symbol/1",
        "id": id,
        "revision": 1,
        "name": format!("Test {} pin", electrical_type.as_str()),
        "reference_prefix": "TP",
        "default_value": electrical_type.as_str(),
        "terminals": [
            {"id": "1", "electrical_type": electrical_type.as_str()}
        ],
        "units": [
            {
                "id": "main",
                "drawing": [
                    {"type": "circle", "center_nm": [0, -1_905_000], "radius_nm": 635_000}
                ],
                "pins": [
                    {
                        "terminal": "1",
                        "at_nm": [0, 0],
                        "appearance": {
                            "orientation": "up",
                            "length_nm": 1_270_000,
                            "style": "line",
                            "show_name": false,
                            "show_number": false,
                            "name_height_nm": 800_000,
                            "number_height_nm": 650_000
                        }
                    }
                ]
            }
        ]
    });
    let alternate = match electrical_type {
        ElectricalType::Input => Some(ElectricalType::Output),
        ElectricalType::Output => Some(ElectricalType::Input),
        _ => None,
    };
    if let Some(alternate) = alternate {
        symbol["format"] = json!("pcbcraft-symbol/5");
        symbol["terminals"][0]["alternates"] = json!([{"name": "Alternate", "electrical_type": alternate.as_str()}]);
    }
    symbol.to_string()
}

/// Create a fresh session with a synthetic library containing one-pin symbols for all 11 pin types.
fn session_with_pin_library() -> Session {
    session_with_input(one_pin_symbol_json("pin-input", ElectricalType::Input))
}

/// Create a project and load a library with `input` as the input pin's symbol, a one-pin symbol for
/// every other pin type and three two-pin parts that differ only in their simulation model.
fn session_with_input(input: String) -> Session {
    let mut docs = BTreeMap::new();
    docs.insert(
        "library.json".into(),
        json!({
            "format": "pcbcraft-library/1",
            "id": TEST_LIBRARY,
            "name": "ERC test pins",
            "license": "MIT OR Apache-2.0"
        })
        .to_string(),
    );
    for electrical_type in erc::ConnectionKind::PIN_TYPES {
        if electrical_type == ElectricalType::Input {
            continue;
        }
        let id = format!("pin-{}", electrical_type.as_str().replace('_', "-"));
        docs.insert(format!("symbols/{id}.json"), one_pin_symbol_json(&id, electrical_type));
    }
    docs.insert("symbols/pin-input.json".into(), input);
    // Two passive pins and the prefix `R` on each: only the declared model tells them apart.
    for (id, model) in [("custom-resistor", Some("resistor")), ("custom-cap", Some("capacitor")), ("no-model", None)] {
        docs.insert(format!("symbols/{id}.json"), two_pin_symbol(id, "Pull resistor", ElectricalType::Passive, model));
    }
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(library::sources::LOAD, &json!({"source": "custom", "documents": docs})).unwrap();
    session
}

/// Place a one-pin test symbol of the given `ElectricalType` and return its symbol ID.
fn place_pin(session: &mut Session, electrical_type: ElectricalType, x_nm: i64, y_nm: i64) -> String {
    let id = format!("pin-{}", electrical_type.as_str().replace('_', "-"));
    let definition = session.libraries().latest_symbol(TEST_LIBRARY, &id).unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();
    apply(
        session,
        PLACE_SYMBOL,
        json!({
            "library": TEST_LIBRARY,
            "definition": id,
            "definition_revision": definition.revision(),
            "definition_digest": digest,
            "x_nm": x_nm,
            "y_nm": y_nm,
        }),
    );
    session.project().unwrap().symbols().last().unwrap().id()
}

/// Connect two terminals on the active sheet through the shared `CONNECT_PINS` command.
fn connect(session: &mut Session, from_symbol: &str, from_pin: &str, to_symbol: &str, to_pin: &str) {
    apply(
        session,
        CONNECT_PINS,
        json!({
            "from": {"symbol": from_symbol, "terminal": from_pin},
            "to": {"symbol": to_symbol, "terminal": to_pin},
        }),
    );
}

/// Done test: an input pin wired only to another input gives one finding listing both pins;
/// adding an output clears it. Also verifies read-only execution and deterministic JSON output.
#[test]
fn done_test_two_inputs_reported_once_and_adding_output_clears_it() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": 0, "y_nm": 0}));
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": 25_400_000, "y_nm": 0}));

    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|s| (s.id(), s.component_id())).collect();
    let (u1_sym, u1_part) = symbols[0].clone();
    let (u2_sym, u2_part) = symbols[1].clone();

    // Wire U1.+ (input) only to U2.- (input).
    connect(&mut session, &u1_sym, "+", &u2_sym, "-");

    let before = session.snapshot().unwrap();
    let bytes_before = encode_documents(before.clone()).unwrap();
    let inspected_before = session.inspect();
    let revision_before = session.revision();

    let first_reply = session.execute(erc::RUN, &json!({})).unwrap();
    let second_reply = session.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(serde_json::to_vec(&first_reply).unwrap(), serde_json::to_vec(&second_reply).unwrap());
    let undriven = first_reply["erc_report"]["rules"].as_array().unwrap().iter().find(|run| run["rule"] == RULE_ID).unwrap();
    assert_eq!(undriven["result"]["undriven_input_check"]["total_findings"], 1);
    assert_eq!(session.revision(), revision_before);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes_before);
    assert_eq!(session.inspect(), inspected_before);

    let (report, status) = session.erc_report().unwrap();
    assert_eq!(status, erc::Status::Current);
    let check = report.undriven_input().unwrap();
    assert_eq!(check.total_findings, 1);
    assert!(!check.truncated);
    assert_eq!(check.findings.len(), 1);

    let finding = &check.findings[0];
    assert_eq!(finding.rule, RULE_ID);
    assert_eq!(finding.severity, "warning");
    assert_eq!(finding.total_receivers, 2);
    assert!(!finding.receivers_truncated);
    let receiver_targets: Vec<_> = finding.receivers.iter().map(|r| (r.target.part.as_str(), r.target.terminal.as_str())).collect();
    assert_eq!(receiver_targets, vec![(u1_part.as_str(), "+"), (u2_part.as_str(), "-")]);
    assert!(finding.receivers.iter().all(|r| r.electrical_type == ElectricalType::Input && !r.appearances.is_empty()));

    // Adding an output pin (U1.OUT) to the same net clears the finding.
    connect(&mut session, &u1_sym, "OUT", &u1_sym, "+");
    session.execute(erc::RUN, &json!({})).unwrap();
    let (after_report, _) = session.erc_report().unwrap();
    let after_check = after_report.undriven_input().unwrap();
    assert_eq!(after_check.total_findings, 0);
    assert!(after_check.findings.is_empty());
}

/// Selecting and clearing an alternate changes receiver and driver roles without rewiring.
#[test]
fn erc_uses_selected_pin_function_on_existing_wiring() {
    for (primary, initially_driven) in [(ElectricalType::Output, true), (ElectricalType::Input, false)] {
        let mut session = session_with_pin_library();
        let input = place_pin(&mut session, ElectricalType::Input, 0, 0);
        let switched = place_pin(&mut session, primary, 25_400_000, 0);
        connect(&mut session, &input, "1", &switched, "1");
        let project = session.project().unwrap();
        let part = project.symbols()[1].component_id();
        let wires = project.wires().to_vec();
        let nets = project.netlist().unwrap().netlist.nets;
        assert!(!wires.is_empty());

        for (change, driven) in [(None, initially_driven), (Some(json!("Alternate")), !initially_driven), (Some(Value::Null), initially_driven)] {
            if let Some(function) = change {
                apply(&mut session, pin_functions::SET, json!({"target": {"part": part, "terminal": "1"}, "function": function}));
                assert_eq!(session.erc_report().unwrap().1, erc::Status::Stale);
            }
            let project = session.project().unwrap();
            assert_eq!(project.wires(), wires.as_slice());
            assert_eq!(project.netlist().unwrap().netlist.nets, nets);
            session.execute(erc::RUN, &json!({})).unwrap();
            let (report, status) = session.erc_report().unwrap();
            assert_eq!(status, erc::Status::Current);
            let check = report.undriven_input().unwrap();
            if driven {
                assert_eq!(check.total_findings, 0, "{primary:?} with an effective driver");
                assert!(check.findings.is_empty());
            } else {
                assert_eq!(check.total_findings, 1, "{primary:?} without an effective driver");
                assert_eq!(check.findings.len(), 1);
                let finding = &check.findings[0];
                assert_eq!(finding.total_receivers, 2);
                assert!(finding.receivers.iter().all(|pin| pin.electrical_type == ElectricalType::Input));
                assert!(finding.receivers.iter().any(|pin| pin.target.part == part && pin.target.terminal == "1"));
            }
        }
    }
}

/// Every one of the six driving electrical types clears an undriven-input finding on a net.
#[test]
fn all_six_driving_pin_types_satisfy_an_input_net() {
    let drivers = [
        ElectricalType::Output,
        ElectricalType::Bidirectional,
        ElectricalType::TriState,
        ElectricalType::OpenCollector,
        ElectricalType::OpenEmitter,
        ElectricalType::PowerOut,
    ];

    for driver_type in drivers {
        let mut session = session_with_pin_library();
        let in_a = place_pin(&mut session, ElectricalType::Input, 0, 0);
        let in_b = place_pin(&mut session, ElectricalType::Input, 25_400_000, 0);
        connect(&mut session, &in_a, "1", &in_b, "1");

        let before = session.project().unwrap().check_undriven_inputs(session.revision());
        assert_eq!(before.total_findings, 1, "{driver_type:?} setup should start undriven");
        assert_eq!(before.findings[0].total_receivers, 2);

        let driver = place_pin(&mut session, driver_type, 50_800_000, 0);
        connect(&mut session, &driver, "1", &in_a, "1");

        let after = session.project().unwrap().check_undriven_inputs(session.revision());
        assert_eq!(after.total_findings, 0, "{driver_type:?} must drive the input net");
    }
}

/// Non-driving pin types do not satisfy an input net, and only the input pins are listed as receivers.
#[test]
fn non_driving_pin_types_do_not_satisfy_an_input_net() {
    let non_drivers = [ElectricalType::Passive, ElectricalType::PowerIn, ElectricalType::Unspecified, ElectricalType::NoConnect];

    for other_type in non_drivers {
        let mut session = session_with_pin_library();
        let input_sym = place_pin(&mut session, ElectricalType::Input, 0, 0);
        let input_part = session.project().unwrap().symbols()[0].component_id();
        let other_sym = place_pin(&mut session, other_type, 25_400_000, 0);
        connect(&mut session, &input_sym, "1", &other_sym, "1");

        let report = session.project().unwrap().check_undriven_inputs(session.revision());
        assert_eq!(report.total_findings, 1, "{other_type:?} must not satisfy an input net");
        let finding = &report.findings[0];
        assert_eq!(finding.total_receivers, 1);
        assert_eq!(finding.receivers[0].target.part, input_part);
        assert_eq!(finding.receivers[0].target.terminal, "1");
    }
}

/// Place a library's symbol and return its symbol ID.
fn place_symbol(session: &mut Session, library: &str, id: &str, x_nm: i64, y_nm: i64) -> String {
    let definition = session.libraries().latest_symbol(library, id).unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();
    apply(
        session,
        PLACE_SYMBOL,
        json!({
            "library": library,
            "definition": id,
            "definition_revision": definition.revision(),
            "definition_digest": digest,
            "x_nm": x_nm,
            "y_nm": y_nm,
        }),
    );
    session.project().unwrap().symbols().last().unwrap().id()
}

/// How many nets the rule reports now.
fn undriven(session: &Session) -> usize {
    session.project().unwrap().check_undriven_inputs(session.revision()).total_findings
}

/// An input wired to a power symbol is supplied by the net the symbol names (#1911).
#[test]
fn a_power_symbol_supplies_the_input_wired_to_it() {
    for power in ["gnd", "3v3"] {
        let mut session = session_with_pin_library();
        let first = place_pin(&mut session, ElectricalType::Input, 0, 0);
        let second = place_pin(&mut session, ElectricalType::Input, 25_400_000, 0);
        connect(&mut session, &first, "1", &second, "1");
        assert_eq!(undriven(&session), 1);
        let symbol = place_symbol(&mut session, "power", power, 50_800_000, 0);
        connect(&mut session, &symbol, "1", &second, "1");
        assert_eq!(undriven(&session), 0, "{power}");
    }
}

/// A resistor holds an input at the level of its other end: a power symbol's net (pull-up or
/// pull-down) or an output's (#1911). One that leads nowhere, or is not fitted, holds nothing.
#[test]
fn a_resistor_to_a_held_net_drives_its_input() {
    for source in ["3v3", "gnd", "output"] {
        let mut session = session_with_pin_library();
        let input = place_pin(&mut session, ElectricalType::Input, 0, 0);
        let resistor = place_symbol(&mut session, "basic-components", "resistor", 25_400_000, 0);
        connect(&mut session, &input, "1", &resistor, "1");
        assert_eq!(undriven(&session), 1, "{source}: the resistor's other end is open");
        let source_symbol = match source {
            "output" => place_pin(&mut session, ElectricalType::Output, 50_800_000, 0),
            power => place_symbol(&mut session, "power", power, 50_800_000, 0),
        };
        connect(&mut session, &resistor, "2", &source_symbol, "1");
        assert_eq!(undriven(&session), 0, "{source}");

        let attributes = json!({"do_not_populate": true, "exclude_from_bom": false, "exclude_from_board": false,
            "exclude_from_simulation": false, "exclude_from_position_files": false});
        apply(&mut session, crate::SET_SYMBOL_FIELDS, json!({"symbol": resistor, "metadata": {"fields": {}, "attributes": attributes}}));
        assert_eq!(undriven(&session), 1, "{source}: the resistor is not fitted");
    }
}

/// An input that only a capacitor joins to a supply floats, and so does one joined by a resistor
/// to another floating input. A supply is followed through one resistor, not a chain.
#[test]
fn a_capacitor_or_a_floating_far_end_drives_no_input() {
    let mut session = session_with_pin_library();
    let input = place_pin(&mut session, ElectricalType::Input, 0, 0);
    let capacitor = place_symbol(&mut session, "basic-components", "capacitor", 25_400_000, 0);
    let ground = place_symbol(&mut session, "power", "gnd", 50_800_000, 0);
    connect(&mut session, &input, "1", &capacitor, "1");
    connect(&mut session, &capacitor, "2", &ground, "1");
    assert_eq!(undriven(&session), 1);

    let mut session = session_with_pin_library();
    let near = place_pin(&mut session, ElectricalType::Input, 0, 0);
    let resistor = place_symbol(&mut session, "basic-components", "resistor", 25_400_000, 0);
    let far = place_pin(&mut session, ElectricalType::Input, 50_800_000, 0);
    connect(&mut session, &near, "1", &resistor, "1");
    connect(&mut session, &resistor, "2", &far, "1");
    assert_eq!(undriven(&session), 2);

    let second = place_symbol(&mut session, "basic-components", "resistor", 76_200_000, 0);
    let supply = place_symbol(&mut session, "power", "3v3", 101_600_000, 0);
    connect(&mut session, &far, "1", &second, "1");
    connect(&mut session, &second, "2", &supply, "1");
    // Only the input next to the supplied resistor is held, so the first one placed is left.
    let project = session.project().unwrap();
    let findings = project.check_undriven_inputs(session.revision()).findings;
    let reported: Vec<_> = findings.iter().flat_map(|finding| &finding.receivers).map(|pin| pin.target.part.clone()).collect();
    assert_eq!(reported, [project.symbols()[0].component_id()]);
}

/// A custom part holds an input only when it declares a resistor model. The reference prefix `R` is
/// no proof: a capacitor can have it too, and an input behind one floats.
#[test]
fn a_custom_part_holds_an_input_only_as_a_declared_resistor() {
    for (part, expected) in [("custom-resistor", 0), ("custom-cap", 1), ("no-model", 1)] {
        let mut session = session_with_pin_library();
        let input = place_pin(&mut session, ElectricalType::Input, 0, 0);
        let part_symbol = place_symbol(&mut session, TEST_LIBRARY, part, 25_400_000, 0);
        let ground = place_symbol(&mut session, "power", "gnd", 50_800_000, 0);
        connect(&mut session, &input, "1", &part_symbol, "1");
        connect(&mut session, &part_symbol, "2", &ground, "1");
        assert_eq!(undriven(&session), expected, "{part}");
    }
}

/// Passive-only nets, connector+power_in nets and bidirectional-only nets stay quiet by default.
#[test]
fn passive_only_and_power_in_passive_nets_stay_quiet_by_default() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": 0, "y_nm": 0}));
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": 25_400_000, "y_nm": 0}));
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "connector", "x_nm": 50_800_000, "y_nm": 0}));
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": 76_200_000, "y_nm": 0}));

    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    // Passive + passive net (R1.1 - R2.1).
    connect(&mut session, &symbols[0], "1", &symbols[1], "1");
    // Power_in + passive connector + passive resistor net (U1.V+ - J1.1 - R2.2).
    connect(&mut session, &symbols[3], "V+", &symbols[2], "1");
    connect(&mut session, &symbols[2], "1", &symbols[1], "2");

    let report = session.project().unwrap().check_undriven_inputs(session.revision());
    assert_eq!(report.total_findings, 0);
    assert!(report.findings.is_empty());

    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let default = session.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(default, session.execute(erc::RUN, &json!({"strict":false})).unwrap());
    let strict = session.execute(erc::RUN, &json!({"strict":true})).unwrap();
    assert_eq!(strict, session.execute(erc::REPORT, &json!({})).unwrap());
    assert_eq!(strict["erc_report"]["strict"], true);
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    let (run, _) = session.erc_report().unwrap();
    let passive = run.passive_only_net().unwrap();
    assert!(passive.enabled);
    assert_eq!(passive.total_findings, 1);
    assert_eq!(passive.findings[0].total_pins, 2);
    assert_eq!(passive.findings[0].pins[0].reference, "R1");
    assert_eq!(passive.findings[0].pins[1].reference, "R2");
    assert_eq!(run.single_pin_net().unwrap().total_findings, 0);

    // Bidirectional-only net also stays quiet.
    let mut bidir_session = session_with_pin_library();
    let b1 = place_pin(&mut bidir_session, ElectricalType::Bidirectional, 0, 0);
    let b2 = place_pin(&mut bidir_session, ElectricalType::Bidirectional, 25_400_000, 0);
    connect(&mut bidir_session, &b1, "1", &b2, "1");
    assert_eq!(bidir_session.project().unwrap().check_undriven_inputs(bidir_session.revision()).total_findings, 0);
}

/// Completely unwired input pins are handled by `no_connect`, never duplicated by `undriven_input`.
#[test]
fn unconnected_input_pin_is_not_duplicated_by_undriven_input() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": 0, "y_nm": 0}));

    let report = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(report.no_connect().unwrap().total_findings, 5);
    assert_eq!(report.undriven_input().unwrap().total_findings, 0);
}

#[test]
fn shared_inputs_need_a_wire_or_name_to_be_undriven() {
    let mut symbol: Value = serde_json::from_str(&one_pin_symbol_json("pin-input", ElectricalType::Input)).unwrap();
    symbol["format"] = json!("pcbcraft-symbol/7");
    symbol["terminals"] = json!([{"id": "1", "electrical_type": "input"}, {"id": "2", "electrical_type": "input"}]);
    symbol["units"][0]["pins"] = json!([{"terminal": "1", "at_nm": [0, 0]}, {"terminal": "2", "at_nm": [0, 0]}]);
    let mut session = session_with_input(symbol.to_string());
    let input = place_pin(&mut session, ElectricalType::Input, 0, 0);
    let project = session.project().unwrap();
    assert_eq!(project.borrowed_electrical_connectivity().nets[0].len(), 2);
    let report = erc::run(project, session.revision());
    assert_eq!(report.no_connect().unwrap().total_findings, 2);
    assert_eq!(report.undriven_input().unwrap().total_findings, 0);

    let from = json!({"symbol": input, "terminal": "1"});
    apply(&mut session, DRAW_WIRE, json!({"from": from, "to": {"x_nm": -25_400_000, "y_nm": 0}, "bends": []}));
    let wired = session.project().unwrap().check_undriven_inputs(session.revision());
    assert_eq!(wired.total_findings, 1);
    assert_eq!(wired.findings[0].total_receivers, 2);
    assert!(wired.findings[0].net_names.is_empty());
}

#[test]
fn named_input_without_a_wire_is_undriven() {
    let mut session = session_with_pin_library();
    place_pin(&mut session, ElectricalType::Input, 0, 0);
    apply(&mut session, crate::net_labels::ADD, json!({"name": "SIG", "style": "local", "x_nm": 0, "y_nm": 0}));
    let report = session.project().unwrap().check_undriven_inputs(session.revision());
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.findings[0].net_names, ["SIG"]);
    let run = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(run.single_pin_net().unwrap().findings[0].net_names, ["SIG"]);
}

/// Multiple distinct undriven nets are each reported once, in deterministic order with stable keys.
#[test]
fn multiple_undriven_nets_are_reported_once_each_in_deterministic_order() {
    let mut session = session_with_pin_library();
    let a1 = place_pin(&mut session, ElectricalType::Input, 0, 0);
    let a2 = place_pin(&mut session, ElectricalType::Input, 25_400_000, 0);
    let b1 = place_pin(&mut session, ElectricalType::Input, 0, 25_400_000);
    let b2 = place_pin(&mut session, ElectricalType::Input, 25_400_000, 25_400_000);
    connect(&mut session, &b1, "1", &b2, "1");
    connect(&mut session, &a1, "1", &a2, "1");

    let a1_part = session.project().unwrap().symbols()[0].component_id();
    let b1_part = session.project().unwrap().symbols()[2].component_id();
    let first = session.project().unwrap().check_undriven_inputs(session.revision());
    let second = session.project().unwrap().check_undriven_inputs(session.revision());
    assert_eq!(first.total_findings, 2);
    assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());
    assert_ne!(first.findings[0].key, first.findings[1].key);
    assert_eq!(first.findings[0].receivers[0].target.part, a1_part);
    assert_eq!(first.findings[1].receivers[0].target.part, b1_part);
}

/// Rules run over hierarchy-resolved nets: an output driver on a child sheet satisfies an input
/// receiver on the parent sheet.
#[test]
fn driver_on_child_sheet_satisfies_input_on_parent_sheet() {
    let mut session = session_with_pin_library();
    let parent = session.project().unwrap().sheet_target();

    // A single-pin receiver keeps the wire clear of incidental pin contacts.
    place_pin(&mut session, ElectricalType::Input, 0, 0);
    apply(&mut session, CREATE_CHILD, json!({"sheet": parent.id(), "name": "DriverSheet", "x_nm": 38_100_000, "y_nm": 0}));
    let child = session.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut session, ADD_LABEL, json!({"sheet": child.id(), "name": "SIG", "direction": "output", "x_nm": 0, "y_nm": 0}));

    let label_id = session.project().unwrap().for_sheet(child).unwrap().labels[0].id;
    let parent_view = session.project().unwrap().for_sheet(parent).unwrap();
    let parent_input = parent_view.symbols()[0].terminals()[0];
    let sheet_pin = WireEndpoint::SheetPin(label_id);
    let from = parent_view.terminal_position(parent_input).unwrap();
    let to = parent_view.endpoint_position(sheet_pin).unwrap();
    let bends = if from.x_nm != to.x_nm && from.y_nm != to.y_nm { vec![Point { x_nm: from.x_nm, y_nm: to.y_nm }] } else { vec![] };
    apply(
        &mut session,
        DRAW_WIRE,
        json!({"sheet": parent.id(), "from": parent_input.inspect(), "to": sheet_pin.inspect(), "bends": bends, "auto_heal": false}),
    );

    // The sheet interface alone is not a second physical pin.
    let run = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(run.single_pin_net().unwrap().total_findings, 1);
    // Before adding the driver on the child sheet, the parent input net is undriven.
    let before = session.project().unwrap().check_undriven_inputs(session.revision());
    assert_eq!(before.total_findings, 1);
    assert_eq!(before.findings[0].total_receivers, 1);
    assert_eq!(before.findings[0].receivers[0].target.terminal, "1");

    // Place an op-amp on the child sheet and wire its OUT (output) pin to the hierarchical label.
    apply(&mut session, PLACE_SYMBOL, json!({"sheet": child.id(), "definition": "op-amp", "x_nm": 25_400_000, "y_nm": 0}));
    let child_view = session.project().unwrap().for_sheet(child).unwrap();
    let child_output = child_view.symbols()[0].terminals()[2]; // op-amp "OUT" (output)
    let child_label = WireEndpoint::Label(label_id);
    let c_from = child_view.terminal_position(child_output).unwrap();
    let c_to = child_view.endpoint_position(child_label).unwrap();
    let c_bends = if c_from.x_nm != c_to.x_nm && c_from.y_nm != c_to.y_nm { vec![Point { x_nm: c_from.x_nm, y_nm: c_to.y_nm }] } else { vec![] };
    apply(
        &mut session,
        DRAW_WIRE,
        json!({"sheet": child.id(), "from": child_output.inspect(), "to": child_label.inspect(), "bends": c_bends, "auto_heal": false}),
    );

    // The child-sheet output now drives the parent-sheet input.
    let run = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(run.single_pin_net().unwrap().total_findings, 0);
    let after = session.project().unwrap().check_undriven_inputs(session.revision());
    assert_eq!(after.total_findings, 0);
    let check = erc::multiply_driven::check(session.project().unwrap(), session.revision());
    assert_eq!(check.total_findings, 0, "the output interface isn't another physical driver");
    let part = session.project().unwrap().for_sheet(parent).unwrap().symbols()[0].component_id();
    apply(&mut session, pin_functions::SET, json!({"target":{"part":part,"terminal":"1"},"function":"Alternate"}));
    let check = erc::multiply_driven::check(session.project().unwrap(), session.revision());
    assert_eq!(check.total_findings, 1);
    let finding = &check.findings[0];
    assert_eq!(finding.total_drivers, 2);
    assert_eq!(finding.drivers[0].appearances[0].sheet, parent);
    assert_eq!(finding.drivers[1].appearances[0].sheet, child);
}

/// A high-fan-out net retains exact totals even when receiver details are capped.
#[test]
fn fan_out_caps_details_but_checks_drivers_beyond_the_cap() {
    let mut session = session_with_pin_library();
    let mut previous = place_pin(&mut session, ElectricalType::Input, 0, 0);
    for i in 1..=MAX_PINS_PER_FINDING {
        let next = place_pin(&mut session, ElectricalType::Input, i as i64 * 5_080_000, 0);
        connect(&mut session, &previous, "1", &next, "1");
        previous = next;
    }
    let report = session.project().unwrap().check_undriven_inputs(session.revision());
    assert_eq!(report.total_findings, 1);
    let finding = &report.findings[0];
    assert_eq!(finding.total_receivers, MAX_PINS_PER_FINDING + 1);
    assert_eq!(finding.receivers.len(), MAX_PINS_PER_FINDING);
    assert!(finding.receivers_truncated);
    let driver = place_pin(&mut session, ElectricalType::PowerOut, (MAX_PINS_PER_FINDING as i64 + 1) * 5_080_000, 0);
    connect(&mut session, &previous, "1", &driver, "1");
    assert_eq!(session.project().unwrap().check_undriven_inputs(session.revision()).total_findings, 0);
}

/// A waiver takes a driver finding out of its list and both totals, and lists it apart with its pins.
/// Another pin on the net counts the finding again.
#[test]
fn driver_findings_are_waived_until_their_net_changes() {
    let mut session = session_with_pin_library();
    let mut ends = Vec::new();
    for (kind, x_nm) in [(ElectricalType::Input, 0), (ElectricalType::Output, 25_400_000)] {
        let first = place_pin(&mut session, kind, x_nm, 0);
        let second = place_pin(&mut session, kind, x_nm + 5_080_000, 0);
        connect(&mut session, &first, "1", &second, "1");
        ends.push(second);
    }
    let run = |session: &Session| erc::run(session.project().unwrap(), session.revision());
    let before = run(&session);
    assert_eq!((before.total_findings, before.total_errors()), (3, 2));
    let undriven = before.undriven_input().unwrap().findings[0].key.clone();
    let contention = before.multiply_driven().unwrap().findings[0].key.clone();
    // The pin conflict rule reports the two outputs as well.
    let conflict = before.pin_conflict().unwrap().findings[0].key.clone();
    for key in [&undriven, &contention, &conflict] {
        apply(&mut session, erc::waivers::WAIVE, json!({"finding": {"key": key}, "reason": "Driven by the test fixture"}));
    }
    let waived = run(&session);
    assert_eq!((waived.total_findings, waived.total_errors(), waived.stale_waivers.len()), (0, 0, 0));
    let [input, output, pins] = &waived.waived[..] else { panic!("three waived findings: {:?}", waived.waived) };
    assert!(matches!(&input.finding, erc::waivers::Finding::UndrivenInput(finding)
        if finding.key == undriven && finding.receivers.len() == 2 && finding.receivers.iter().all(|pin| pin.appearances.len() == 1)));
    assert!(matches!(&output.finding, erc::waivers::Finding::MultiplyDriven(finding)
        if finding.key == contention && finding.drivers.len() == 2 && finding.drivers.iter().all(|pin| pin.appearances.len() == 1)));
    assert!(matches!(&pins.finding, erc::waivers::Finding::PinConflict(finding) if finding.key == conflict && finding.members.len() == 2));
    assert_eq!(check(session.project().unwrap(), session.revision()).total_findings, 1, "the rule alone ignores waivers");

    let third = place_pin(&mut session, ElectricalType::Input, 10_160_000, 0);
    connect(&mut session, &ends[0], "1", &third, "1");
    let changed = run(&session);
    assert_eq!((changed.undriven_input().unwrap().total_findings, changed.waived.len()), (1, 2));
    assert_eq!(changed.stale_waivers[0].status, erc::waivers::Stale::Changed);
}

/// Exhaustively verify driver and receiver classification across all 11 electrical types.
#[test]
fn classification_covers_every_electrical_type_exhaustively() {
    let mut driver_count = 0;
    let mut receiver_count = 0;
    for electrical_type in erc::ConnectionKind::PIN_TYPES {
        let driver = is_driver(electrical_type);
        let receiver = is_receiver(electrical_type);
        assert!(!(driver && receiver), "{electrical_type:?} cannot be both driver and receiver");
        if driver {
            driver_count += 1;
        }
        if receiver {
            receiver_count += 1;
        }
    }
    assert_eq!(driver_count, 6);
    assert_eq!(receiver_count, 1);
}

/// Verifies all 21 unordered physical driver pairs against the conflict table, checking per-rule
/// and shared `u64` error totals, identical save/reopen results, unchanged snapshot and inspected
/// session state across ERC runs, and stale-report and finding updates across undo/redo.
#[test]
fn driver_pairs_use_the_table_and_leave_the_snapshot_and_history_intact() {
    use ElectricalType::{Bidirectional, OpenCollector, OpenEmitter, Output, PowerOut, TriState};
    // All 21 unordered physical driver pairs, including the six same-type cases.
    for (left, right, expected) in [
        (Output, Output, "error"),
        (Output, Bidirectional, "ok"),
        (Output, PowerOut, "error"),
        (Output, TriState, "warning"),
        (Output, OpenCollector, "error"),
        (Output, OpenEmitter, "error"),
        (Bidirectional, Bidirectional, "ok"),
        (Bidirectional, PowerOut, "warning"),
        (Bidirectional, TriState, "ok"),
        (Bidirectional, OpenCollector, "ok"),
        (Bidirectional, OpenEmitter, "warning"),
        (PowerOut, PowerOut, "error"),
        (PowerOut, TriState, "error"),
        (PowerOut, OpenCollector, "error"),
        (PowerOut, OpenEmitter, "error"),
        (TriState, TriState, "ok"),
        (TriState, OpenCollector, "warning"),
        (TriState, OpenEmitter, "warning"),
        (OpenCollector, OpenCollector, "ok"),
        (OpenCollector, OpenEmitter, "ok"),
        (OpenEmitter, OpenEmitter, "ok"),
    ] {
        let mut session = session_with_pin_library();
        let a = place_pin(&mut session, left, 0, 0);
        let b = place_pin(&mut session, right, 25_400_000, 0);
        connect(&mut session, &a, "1", &b, "1");
        let before = session.snapshot().unwrap();
        let inspected = session.inspect();
        let reply = session.execute(erc::RUN, &json!({})).unwrap();
        assert_eq!(reply, session.execute(erc::REPORT, &json!({})).unwrap());
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.inspect(), inspected);
        let report = session.erc_report().unwrap().0;
        let check = report.multiply_driven().unwrap();
        assert_eq!(check.revision, session.revision());
        assert_eq!(check.total_findings, usize::from(expected != "ok"), "{left:?}:{right:?}");
        assert_eq!(check.total_errors, usize::from(expected == "error"));
        assert_eq!(report.total_errors(), 2 * check.total_errors as u64);
        let reopened = crate::persistence::decode_documents(&encode_documents(before).unwrap()).unwrap();
        let rerun = erc::multiply_driven::check(&reopened, check.revision);
        assert_eq!(serde_json::to_value(check).unwrap(), serde_json::to_value(rerun).unwrap());
        if expected != "ok" {
            let finding = &check.findings[0];
            assert_eq!(finding.severity.as_str(), expected);
            assert_eq!(finding.total_drivers, 2);
            assert_eq!(finding.conflicting_pairs, [erc::ConflictPair::new(left.into(), right.into()).key()]);
            assert_eq!(reply["erc_report"]["rules"][4]["result"]["multiply_driven_check"]["findings"][0]["severity"], expected);
            session.apply("edit.undo", &json!({})).unwrap();
            assert_eq!(session.erc_report().unwrap().1, erc::Status::Stale);
            assert_eq!(erc::multiply_driven::check(session.project().unwrap(), session.revision()).total_findings, 0);
            session.apply("edit.redo", &json!({})).unwrap();
            assert_eq!(erc::multiply_driven::check(session.project().unwrap(), session.revision()).total_findings, 1);
        }
    }
}

#[test]
fn driver_contention_counts_past_the_detail_limit_and_uses_the_worst_severity() {
    let mut session = session_with_pin_library();
    let mut previous = place_pin(&mut session, ElectricalType::TriState, 0, 0);
    for i in 1..=MAX_PINS_PER_FINDING + 1 {
        let kind = if i > MAX_PINS_PER_FINDING { ElectricalType::Output } else { ElectricalType::TriState };
        let next = place_pin(&mut session, kind, i as i64 * 5_080_000, 0);
        connect(&mut session, &previous, "1", &next, "1");
        previous = next;
    }
    let check = erc::multiply_driven::check(session.project().unwrap(), session.revision());
    assert_eq!(check.total_findings, 1);
    assert_eq!(check.total_errors, 0);
    let last = place_pin(&mut session, ElectricalType::Output, (MAX_PINS_PER_FINDING as i64 + 2) * 5_080_000, 0);
    connect(&mut session, &previous, "1", &last, "1");
    let check = erc::multiply_driven::check(session.project().unwrap(), session.revision());
    assert_eq!((check.total_findings, check.total_errors), (1, 1));
    let finding = &check.findings[0];
    assert_eq!(finding.total_drivers, MAX_PINS_PER_FINDING + 3);
    assert_eq!(finding.drivers.len(), MAX_PINS_PER_FINDING);
    assert!(finding.drivers_truncated);
    assert_eq!(finding.conflicting_pairs, ["output:output", "output:tri_state"]);
}
