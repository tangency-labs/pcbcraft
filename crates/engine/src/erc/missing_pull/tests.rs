#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::{
    CONNECT_PINS, DRAW_WIRE, PLACE_SYMBOL, Session, SheetTarget, erc,
    hierarchy::{ADD_LABEL, CREATE_CHILD},
    library, net_labels,
    persistence::{decode_documents, encode_documents},
    pin_functions,
    schematic::{Point, Wire, WireEndpoint},
};
use serde_json::{Value, json};
use std::sync::Arc;

const LIBRARY: &str = "erc-pull-test";
/// Terminals on the open-collector bank symbol: more nets than one report lists in detail.
const BANK: usize = MAX_FINDINGS + 44;
const PITCH_NM: i64 = 25_400_000;

/// Apply a revision-checked command on the session.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

fn at(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn pin_id(electrical_type: ElectricalType) -> String {
    format!("pin-{}", electrical_type.as_str().replace('_', "-"))
}

/// A one-pin test symbol of `primary` type, optionally switchable to an `alternate` function.
fn pin_symbol(id: &str, primary: ElectricalType, alternate: Option<ElectricalType>) -> String {
    let mut symbol = json!({
        "format": "pcbcraft-symbol/1",
        "id": id,
        "revision": 1,
        "name": format!("Test {} pin", primary.as_str()),
        "reference_prefix": "TP",
        "default_value": primary.as_str(),
        "terminals": [{"id": "1", "electrical_type": primary.as_str()}],
        "units": [{
            "id": "main",
            "drawing": [{"type": "circle", "center_nm": [0, -1_905_000], "radius_nm": 635_000}],
            "pins": [{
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
            }]
        }]
    });
    if let Some(alternate) = alternate {
        symbol["format"] = json!("pcbcraft-symbol/5");
        symbol["terminals"][0]["alternates"] = json!([{"name": "Open drain", "electrical_type": alternate.as_str()}]);
    }
    symbol.to_string()
}

/// One unit with `BANK` stacked open-collector terminals, for limit tests.
fn open_bank() -> String {
    let terminals = (1..=BANK).map(|i| json!({"id": i.to_string(), "electrical_type": "open_collector"})).collect::<Vec<_>>();
    let pins = (1..=BANK).map(|i| json!({"terminal": i.to_string(), "at_nm": [0, (i as i64 - 1) * 90_000]})).collect::<Vec<_>>();
    json!({
        "format": "pcbcraft-symbol/7",
        "id": "open-bank",
        "revision": 1,
        "name": "Open-collector bank",
        "reference_prefix": "U",
        "default_value": "Bank",
        "terminals": terminals,
        "units": [{"id": "main", "drawing": [{"type": "circle", "center_nm": [0, -1_905_000], "radius_nm": 635_000}], "pins": pins}]
    })
    .to_string()
}

/// A two-pin custom symbol with optional declared simulation model, for testing pull-resistor
/// recognition independently of bundled definitions.
pub(in crate::erc) fn two_pin_symbol(id: &str, name: &str, second_type: ElectricalType, simulation_model: Option<&str>) -> String {
    let mut symbol = json!({
        "format": if simulation_model.is_some() { "pcbcraft-symbol/10" } else { "pcbcraft-symbol/1" },
        "id": id,
        "revision": 1,
        "name": name,
        "reference_prefix": "R",
        "default_value": "10k",
        "terminals": [
            {"id": "1", "electrical_type": "passive"},
            {"id": "2", "electrical_type": second_type.as_str()}
        ],
        "units": [{
            "id": "main",
            "drawing": [{"type": "line", "from_nm": [-2_540_000, 0], "to_nm": [2_540_000, 0]}],
            "pins": [
                {"terminal": "1", "at_nm": [-2_540_000, 0]},
                {"terminal": "2", "at_nm": [2_540_000, 0]}
            ]
        }]
    });
    if let Some(model) = simulation_model {
        symbol["simulation"] = json!({"model": model, "terminals": ["1", "2"]});
    }
    symbol.to_string()
}

/// A fresh project with one-pin symbols for every pin type, a switchable pin and the bank.
fn pin_session() -> Session {
    let mut docs = std::collections::BTreeMap::new();
    let manifest = json!({"format": "pcbcraft-library/1", "id": LIBRARY, "name": "ERC pull test", "license": "MIT OR Apache-2.0"});
    docs.insert("library.json".to_owned(), manifest.to_string());
    for electrical_type in erc::ConnectionKind::PIN_TYPES {
        let id = pin_id(electrical_type);
        docs.insert(format!("symbols/{id}.json"), pin_symbol(&id, electrical_type, None));
    }
    docs.insert("symbols/switchable.json".to_owned(), pin_symbol("switchable", ElectricalType::Input, Some(ElectricalType::OpenCollector)));
    docs.insert("symbols/open-bank.json".to_owned(), open_bank());
    docs.insert("symbols/resistor.json".to_owned(), two_pin_symbol("resistor", "Resistor", ElectricalType::Passive, None));
    docs.insert("symbols/custom-pull.json".to_owned(), two_pin_symbol("custom-pull", "Custom pull", ElectricalType::Passive, Some("resistor")));
    docs.insert("symbols/custom-cap.json".to_owned(), two_pin_symbol("custom-cap", "Pull resistor", ElectricalType::Passive, Some("capacitor")));
    docs.insert(
        "symbols/non-passive-resistor.json".to_owned(),
        two_pin_symbol("non-passive-resistor", "Non-passive resistor", ElectricalType::Input, Some("resistor")),
    );
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(library::sources::LOAD, &json!({"source": "custom", "documents": docs})).unwrap();
    session
}

/// Place a definition from `source` by exact revision and digest; return the new symbol's ID.
fn place_from(session: &mut Session, source: &str, id: &str, point: Point, sheet: Option<SheetTarget>) -> String {
    let definition = session.libraries().latest_symbol(source, id).unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();
    let mut params = json!({
        "library": source,
        "definition": id,
        "definition_revision": definition.revision(),
        "definition_digest": digest,
        "x_nm": point.x_nm,
        "y_nm": point.y_nm,
    });
    if let Some(sheet) = sheet {
        params["sheet"] = json!(sheet.id());
    }
    apply(session, PLACE_SYMBOL, params);
    newest(session, sheet)
}

/// Place a one-pin test symbol of the given type on the active sheet.
fn place_pin(session: &mut Session, electrical_type: ElectricalType, point: Point) -> String {
    place_from(session, LIBRARY, &pin_id(electrical_type), point, None)
}

/// Place a bundled basic part, such as `resistor`, on `sheet` or the active sheet.
fn place_part(session: &mut Session, definition: &str, point: Point, sheet: Option<SheetTarget>) -> String {
    let mut params = json!({"definition": definition, "x_nm": point.x_nm, "y_nm": point.y_nm});
    if let Some(sheet) = sheet {
        params["sheet"] = json!(sheet.id());
    }
    apply(session, PLACE_SYMBOL, params);
    newest(session, sheet)
}

/// Place a bundled power symbol, such as `vcc` or `gnd`, with its pin at `point`.
fn place_rail(session: &mut Session, rail: &str, point: Point, sheet: Option<SheetTarget>) -> String {
    place_from(session, "power", rail, point, sheet)
}

fn newest(session: &Session, sheet: Option<SheetTarget>) -> String {
    let project = session.project().unwrap();
    let sheet = sheet.unwrap_or_else(|| project.sheet_target());
    project.for_sheet(sheet).unwrap().symbols().last().unwrap().id()
}

/// The schematic position of a placed symbol's `index`th terminal.
fn pin_position(session: &Session, sheet: Option<SheetTarget>, symbol: &str, index: usize) -> Point {
    let project = session.project().unwrap();
    let view = project.for_sheet(sheet.unwrap_or_else(|| project.sheet_target())).unwrap();
    let placed = view.symbols().iter().find(|placed| placed.id() == symbol).unwrap();
    view.terminal_position(placed.terminals()[index]).unwrap()
}

/// Connect two terminals on the active sheet through the shared `CONNECT_PINS` command.
fn connect(session: &mut Session, from_symbol: &str, from_pin: &str, to_symbol: &str, to_pin: &str) {
    apply(session, CONNECT_PINS, json!({"from": {"symbol": from_symbol, "terminal": from_pin}, "to": {"symbol": to_symbol, "terminal": to_pin}}));
}

fn current(session: &Session) -> Report {
    session.project().unwrap().check_missing_pulls(session.revision())
}

/// One open pin wired to pin 1 of a resistor whose pin 2 is still free. Returns the open pin's
/// symbol and the resistor's symbol.
fn open_pin_with_resistor(electrical_type: ElectricalType) -> (Session, String, String) {
    let mut session = pin_session();
    let open = place_pin(&mut session, electrical_type, at(0, 0));
    let resistor = place_part(&mut session, "resistor", at(PITCH_NM, 0), None);
    connect(&mut session, &open, "1", &resistor, "1");
    (session, open, resistor)
}

/// Done test: wired open-collector and open-emitter pins with only an input on the net give one
/// warning listing just the open pins with sheet positions. Running is read-only and
/// deterministic, and a reopened project gives the same report.
#[test]
fn open_outputs_without_a_pull_warn_once_and_list_only_open_pins() {
    let mut session = pin_session();
    let oc = place_pin(&mut session, ElectricalType::OpenCollector, at(0, 0));
    let oe = place_pin(&mut session, ElectricalType::OpenEmitter, at(PITCH_NM, 0));
    let input = place_pin(&mut session, ElectricalType::Input, at(2 * PITCH_NM, 0));
    connect(&mut session, &oc, "1", &oe, "1");
    connect(&mut session, &oe, "1", &input, "1");
    let parts = session.project().unwrap().symbols().iter().map(|symbol| symbol.component_id()).collect::<Vec<_>>();

    let before = session.snapshot().unwrap();
    let bytes_before = encode_documents(before.clone()).unwrap();
    let inspected_before = session.inspect();
    let revision = session.revision();
    let first = session.execute(erc::RUN, &json!({})).unwrap();
    let second = session.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes_before);
    assert_eq!(session.inspect(), inspected_before);

    let rules = first["erc_report"]["rules"].as_array().unwrap();
    let last = rules.iter().find(|run| run["rule"] == RULE_ID).unwrap();
    assert_eq!(last["rule"], RULE_ID);
    assert_eq!(last["title"], "Missing pull resistors");
    assert_eq!(last["total_findings"], 1);
    assert_eq!(last["result"]["missing_pull_check"]["findings"][0]["severity"], "warning");

    let (report, status) = session.erc_report().unwrap();
    assert_eq!(status, erc::Status::Current);
    assert_eq!(report.total_errors(), 0, "a missing pull is a warning");
    assert_eq!(report.undriven_input().unwrap().total_findings, 0, "the open pins drive the input");
    assert_eq!(report.multiply_driven().unwrap().total_findings, 0, "open outputs may share a net");
    let check = report.missing_pull().unwrap();
    assert_eq!((check.total_findings, check.truncated, check.revision), (1, false, revision));
    let finding = &check.findings[0];
    assert_eq!((finding.rule, finding.severity), (RULE_ID, "warning"));
    assert!(finding.key.starts_with("missing_pull/"), "{}", finding.key);
    assert_eq!((finding.total_open_pins, finding.open_pins_truncated), (2, false));
    let listed = finding.open_pins.iter().map(|pin| (pin.target.part.as_str(), pin.electrical_type)).collect::<Vec<_>>();
    assert_eq!(listed, [(parts[0].as_str(), ElectricalType::OpenCollector), (parts[1].as_str(), ElectricalType::OpenEmitter)]);
    assert!(finding.open_pins.iter().all(|pin| pin.target.terminal == "1" && !pin.appearances.is_empty()));

    let reopened = decode_documents(&encode_documents(before).unwrap()).unwrap();
    let rerun = super::check(&reopened, revision);
    assert_eq!(serde_json::to_value(check).unwrap(), serde_json::to_value(rerun).unwrap());
}

/// A resistor from the open net to a power symbol is a pull: a pull-up to VCC for an open
/// collector and a pull-down to GND for an open emitter. Undo brings the warning back.
#[test]
fn resistor_to_a_power_symbol_is_a_pull() {
    for (open, rail) in [(ElectricalType::OpenCollector, "vcc"), (ElectricalType::OpenEmitter, "gnd")] {
        let (mut session, _, resistor) = open_pin_with_resistor(open);
        let before = current(&session);
        assert_eq!(before.total_findings, 1, "{open:?} without its rail");
        assert_eq!(before.findings[0].total_open_pins, 1);
        assert_eq!(before.findings[0].open_pins[0].electrical_type, open);

        let far = pin_position(&session, None, &resistor, 1);
        place_rail(&mut session, rail, far, None);
        assert_eq!(current(&session).total_findings, 0, "{open:?} pulled to {rail}");
        session.execute(erc::RUN, &json!({})).unwrap();
        assert_eq!(session.erc_report().unwrap().0.missing_pull().unwrap().total_findings, 0);

        session.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(session.erc_report().unwrap().1, erc::Status::Stale);
        assert_eq!(current(&session).total_findings, 1);
        session.apply("edit.redo", &json!({})).unwrap();
        assert_eq!(current(&session).total_findings, 0);
    }
}

/// A `power_out` pin is a declared supply, so a resistor to it pulls the net.
#[test]
fn resistor_to_a_power_output_is_a_pull() {
    let (mut session, _, resistor) = open_pin_with_resistor(ElectricalType::OpenCollector);
    let source = place_pin(&mut session, ElectricalType::PowerOut, at(2 * PITCH_NM, 0));
    connect(&mut session, &resistor, "2", &source, "1");
    assert_eq!(current(&session).total_findings, 0);
}

/// Supplies come from declared behavior and pin types, never names: a label called VCC, a
/// `power_in` pin and another floating open net are not rails. A three-terminal passive is not
/// recognised as a pull element, even when it reaches a rail.
#[test]
fn names_power_inputs_and_multi_terminal_passives_are_not_pulls() {
    let (mut session, _, resistor) = open_pin_with_resistor(ElectricalType::OpenCollector);
    let far = pin_position(&session, None, &resistor, 1);
    apply(&mut session, net_labels::ADD, json!({"name": "VCC", "style": "local", "x_nm": far.x_nm, "y_nm": far.y_nm}));
    let named = current(&session);
    assert_eq!(named.total_findings, 1, "a net called VCC is not a supply");

    let (mut session, _, resistor) = open_pin_with_resistor(ElectricalType::OpenCollector);
    let load = place_pin(&mut session, ElectricalType::PowerIn, at(2 * PITCH_NM, 0));
    connect(&mut session, &resistor, "2", &load, "1");
    assert_eq!(current(&session).total_findings, 1, "a power input does not supply its net");

    // A resistor between two floating open nets pulls neither of them.
    let (mut session, _, resistor) = open_pin_with_resistor(ElectricalType::OpenCollector);
    let other = place_pin(&mut session, ElectricalType::OpenEmitter, at(2 * PITCH_NM, 0));
    connect(&mut session, &resistor, "2", &other, "1");
    let floating = current(&session);
    assert_eq!(floating.total_findings, 2);
    assert_ne!(floating.findings[0].key, floating.findings[1].key);

    let mut session = session_with_potentiometer_pull();
    assert_eq!(current(&session).total_findings, 1, "resistor arrays and potentiometers are not recognised");
    let potentiometer = session.project().unwrap().symbols()[1].id();
    let wiper = pin_position(&session, None, &potentiometer, 1);
    place_rail(&mut session, "vdd", wiper, None);
    assert_eq!(current(&session).total_findings, 1);
}

/// An open-collector pin on potentiometer pin 1 whose pin 3 is tied to VCC.
fn session_with_potentiometer_pull() -> Session {
    let mut session = pin_session();
    let open = place_pin(&mut session, ElectricalType::OpenCollector, at(0, 0));
    let potentiometer = place_part(&mut session, "potentiometer", at(PITCH_NM, 0), None);
    connect(&mut session, &open, "1", &potentiometer, "1");
    let far = pin_position(&session, None, &potentiometer, 2);
    place_rail(&mut session, "vcc", far, None);
    session
}

/// Push-pull drivers set both levels, so their nets need no pull; contention with them is the
/// conflicting-driver rule's finding. Every other pin type leaves the open net floating.
#[test]
fn push_pull_drivers_exempt_the_net_but_other_types_do_not() {
    use ElectricalType::{Bidirectional, Input, Output, Passive, PowerIn, PowerOut, TriState, Unspecified};
    for (other, findings) in [(Output, 0), (PowerOut, 0), (TriState, 1), (Bidirectional, 1), (Passive, 1), (Input, 1), (PowerIn, 1), (Unspecified, 1)]
    {
        let mut session = pin_session();
        let open = place_pin(&mut session, ElectricalType::OpenCollector, at(0, 0));
        let peer = place_pin(&mut session, other, at(PITCH_NM, 0));
        connect(&mut session, &open, "1", &peer, "1");
        let report = current(&session);
        assert_eq!(report.total_findings, findings, "{other:?}");
        if findings == 1 {
            let finding = &report.findings[0];
            assert_eq!(finding.total_open_pins, 1, "{other:?} is not listed");
            assert_eq!(finding.open_pins[0].electrical_type, ElectricalType::OpenCollector);
        }
    }
}

/// An open pin tied straight to a power symbol is held by that supply.
#[test]
fn open_pin_on_a_supply_net_is_not_floating() {
    let mut session = pin_session();
    let open = place_pin(&mut session, ElectricalType::OpenEmitter, at(0, 0));
    let input = place_pin(&mut session, ElectricalType::Input, at(PITCH_NM, 0));
    connect(&mut session, &open, "1", &input, "1");
    assert_eq!(current(&session).total_findings, 1);
    let pin = pin_position(&session, None, &open, 0);
    place_rail(&mut session, "gnd", pin, None);
    assert_eq!(current(&session).total_findings, 0);
}

/// The selected pin function decides the type: selecting an open-drain function on existing
/// wiring raises the warning and clearing the selection removes it, without rewiring.
#[test]
fn selected_open_function_counts_on_existing_wiring() {
    let mut session = pin_session();
    let switchable = place_from(&mut session, LIBRARY, "switchable", at(0, 0), None);
    let input = place_pin(&mut session, ElectricalType::Input, at(PITCH_NM, 0));
    connect(&mut session, &switchable, "1", &input, "1");
    let part = session.project().unwrap().symbols()[0].component_id();
    let wires = session.project().unwrap().wires().to_vec();

    for (function, findings, undriven) in [(None, 0, 1), (Some(json!("Open drain")), 1, 0), (Some(Value::Null), 0, 1)] {
        if let Some(function) = function {
            apply(&mut session, pin_functions::SET, json!({"target": {"part": part, "terminal": "1"}, "function": function}));
        }
        assert_eq!(session.project().unwrap().wires(), wires.as_slice());
        let report = erc::run(session.project().unwrap(), session.revision());
        assert_eq!(report.missing_pull().unwrap().total_findings, findings);
        assert_eq!(report.undriven_input().unwrap().total_findings, undriven);
        if findings == 1 {
            let finding = &report.missing_pull().unwrap().findings[0];
            assert_eq!(finding.open_pins[0].target.part, part);
            assert_eq!(finding.open_pins[0].electrical_type, ElectricalType::OpenCollector);
        }
    }
}

/// Rules run over hierarchy-resolved nets: a pull resistor on a child sheet pulls an open pin
/// on the parent sheet, and the hierarchical interface itself is no pull.
#[test]
fn pull_on_a_child_sheet_is_seen_through_the_hierarchy() {
    let mut session = pin_session();
    place_pin(&mut session, ElectricalType::OpenCollector, at(0, 0));
    let report = child_pull(session);
    assert_eq!(report.total_findings, 0, "the child-sheet pull-up holds the parent net");
}

#[test]
fn range_warning_on_parent_reports_unparseable_child_pull() {
    let mut session = load_pull_spec_session();
    let parent = session.project().unwrap().sheet_target();
    let pin = place_from(&mut session, "pull-spec-test", "oc-range-1k-10k", at(0, 0), None);
    let report = child_pull(session);
    assert!(report.findings.is_empty());
    assert_eq!(report.total_findings, 1);
    let row = &report.range_findings[0];
    assert_eq!(row.issue, RangeIssue::UnparseableValue, "the bundled resistor defaults to R");
    assert_eq!(row.appearances[0].sheet, parent);
    assert_eq!(row.appearances[0].symbol, pin);
}

fn child_pull(mut session: Session) -> Report {
    let parent = session.project().unwrap().sheet_target();
    apply(&mut session, CREATE_CHILD, json!({"sheet": parent.id(), "name": "PullSheet", "x_nm": 38_100_000, "y_nm": 0}));
    let child = session.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut session, ADD_LABEL, json!({"sheet": child.id(), "name": "SIG", "direction": "input", "x_nm": 0, "y_nm": 0}));
    let label_id = session.project().unwrap().for_sheet(child).unwrap().labels[0].id;

    let parent_view = session.project().unwrap().for_sheet(parent).unwrap();
    let open = parent_view.symbols()[0].terminals()[0];
    let sheet_pin = WireEndpoint::SheetPin(label_id);
    let from = parent_view.terminal_position(open).unwrap();
    let to = parent_view.endpoint_position(sheet_pin).unwrap();
    let bends = if from.x_nm != to.x_nm && from.y_nm != to.y_nm { vec![at(from.x_nm, to.y_nm)] } else { vec![] };
    apply(
        &mut session,
        DRAW_WIRE,
        json!({"sheet": parent.id(), "from": open.inspect(), "to": sheet_pin.inspect(), "bends": bends, "auto_heal": false}),
    );

    let resistor = place_part(&mut session, "resistor", at(PITCH_NM, 0), Some(child));
    let child_view = session.project().unwrap().for_sheet(child).unwrap();
    let near = child_view.symbols()[0].terminals()[0];
    let label = WireEndpoint::Label(label_id);
    let from = child_view.terminal_position(near).unwrap();
    let to = child_view.endpoint_position(label).unwrap();
    let bends = if from.x_nm != to.x_nm && from.y_nm != to.y_nm { vec![at(from.x_nm, to.y_nm)] } else { vec![] };
    apply(&mut session, DRAW_WIRE, json!({"sheet": child.id(), "from": near.inspect(), "to": label.inspect(), "bends": bends, "auto_heal": false}));

    let before = current(&session);
    assert_eq!(before.total_findings, 1, "the resistor reaches no supply yet");
    assert_eq!(before.findings[0].total_open_pins, 1);
    assert_eq!(before.findings[0].open_pins[0].appearances[0].sheet, parent);

    let far = pin_position(&session, Some(child), &resistor, 1);
    place_rail(&mut session, "vcc", far, Some(child));
    current(&session)
}

/// A high-fan-out open net keeps exact totals when its pin details are capped.
#[test]
fn fan_out_caps_open_pin_details_with_exact_totals() {
    let mut session = pin_session();
    let mut previous = place_pin(&mut session, ElectricalType::OpenCollector, at(0, 0));
    for i in 1..=MAX_PINS_PER_FINDING {
        let next = place_pin(&mut session, ElectricalType::OpenCollector, at(i as i64 * 5_080_000, 0));
        connect(&mut session, &previous, "1", &next, "1");
        previous = next;
    }
    let report = current(&session);
    assert_eq!(report.total_findings, 1);
    let finding = &report.findings[0];
    assert_eq!(finding.total_open_pins, MAX_PINS_PER_FINDING + 1);
    assert_eq!(finding.open_pins.len(), MAX_PINS_PER_FINDING);
    assert!(finding.open_pins_truncated);
}

/// More open nets than the detail limit keep exact totals, the first rows in canonical order and
/// byte-identical output across runs.
#[test]
fn many_open_nets_keep_exact_totals_and_the_first_rows() {
    let mut session = pin_session();
    place_from(&mut session, LIBRARY, "open-bank", at(0, 0), None);
    place_from(&mut session, LIBRARY, "open-bank", at(PITCH_NM, 0), None);
    let mut project = session.project().unwrap().clone();
    let left = project.symbols()[0].terminals();
    let right = project.symbols()[1].terminals();
    // Wire matching terminals in one batch, then refresh derived state once.
    let wires = Arc::make_mut(&mut project.sheet_mut().wires);
    for (i, (a, b)) in left.into_iter().zip(right).enumerate().rev() {
        wires.push(Wire { ordinal: 1000 + i as u64, endpoints: [WireEndpoint::Terminal(a), WireEndpoint::Terminal(b)], bends: None, locked: false });
    }
    Session::invalidate_derived(None, &mut project);
    project.reconcile_nets(None).unwrap();

    let report = erc::run(&project, 1);
    assert_eq!(serde_json::to_vec(&report).unwrap(), serde_json::to_vec(&erc::run(&project, 1)).unwrap());
    let run = report.rules.iter().find(|run| run.rule == RULE_ID).unwrap();
    assert_eq!((run.rule, run.total_findings, run.truncated), (RULE_ID, BANK, true));
    assert_eq!(report.total_errors(), 0);
    let check = report.missing_pull().unwrap();
    assert_eq!((check.total_findings, check.findings.len(), check.truncated), (BANK, MAX_FINDINGS, true));
    for (i, finding) in check.findings.iter().enumerate() {
        assert_eq!((finding.total_open_pins, finding.open_pins.len()), (2, 2));
        assert!(finding.open_pins.iter().all(|pin| pin.target.terminal == (i + 1).to_string() && pin.appearances.len() == 1));
    }
}

/// A bundled capacitor or other non-resistive two-terminal passive to a supply does not provide a
/// DC pull; bundled resistor definitions (including IEC and legacy `starter` saves) do.
#[test]
fn bundled_capacitor_and_other_non_resistor_passives_to_supply_still_warn() {
    // Regression: open collector -> input with only a bundled capacitor to GND still floats.
    let mut session = pin_session();
    let open = place_pin(&mut session, ElectricalType::OpenCollector, at(0, 0));
    let input = place_pin(&mut session, ElectricalType::Input, at(0, PITCH_NM));
    let cap = place_part(&mut session, "capacitor", at(PITCH_NM, 0), None);
    connect(&mut session, &open, "1", &input, "1");
    connect(&mut session, &open, "1", &cap, "1");
    let far = pin_position(&session, None, &cap, 1);
    place_rail(&mut session, "gnd", far, None);
    let report = current(&session);
    assert_eq!(report.total_findings, 1, "a capacitor to GND does not pull an open-collector net");
    assert_eq!(report.findings[0].total_open_pins, 1);
    assert_eq!(report.findings[0].open_pins[0].electrical_type, ElectricalType::OpenCollector);

    for (definition, near, far_index, rail) in [
        ("capacitor", "1", 1, "vcc"),
        ("capacitor-polarized", "1", 1, "gnd"),
        ("inductor", "1", 1, "vcc"),
        ("ferrite-bead", "1", 1, "vcc"),
        ("fuse", "1", 1, "vcc"),
        ("diode", "2", 0, "vcc"),
        ("switch-spst", "1", 1, "vcc"),
        ("connector", "1", 1, "gnd"),
    ] {
        let mut session = pin_session();
        let open = place_pin(&mut session, ElectricalType::OpenCollector, at(0, 0));
        let part = place_part(&mut session, definition, at(PITCH_NM, 0), None);
        connect(&mut session, &open, "1", &part, near);
        let far = pin_position(&session, None, &part, far_index);
        place_rail(&mut session, rail, far, None);
        assert_eq!(current(&session).total_findings, 1, "{definition} to {rail} must not suppress missing_pull");
    }

    // Positive controls: bundled `resistor` and `resistor-iec` satisfy the pull.
    for definition in ["resistor", "resistor-iec"] {
        let mut session = pin_session();
        let open = place_pin(&mut session, ElectricalType::OpenCollector, at(0, 0));
        let resistor = place_part(&mut session, definition, at(PITCH_NM, 0), None);
        connect(&mut session, &open, "1", &resistor, "1");
        let far = pin_position(&session, None, &resistor, 1);
        place_rail(&mut session, "vcc", far, None);
        assert_eq!(current(&session).total_findings, 0, "bundled {definition} to VCC pulls the net");
    }

    // Legacy `starter` library compatibility: `starter/resistor` pulls, `starter/capacitor` does not.
    for (id, expected) in [("resistor", 0), ("capacitor", 1)] {
        let mut session = pin_session();
        let open = place_pin(&mut session, ElectricalType::OpenCollector, at(0, 0));
        let legacy = session.libraries().symbol("starter", id, 3).unwrap();
        let digest = library::sources::symbol_digest(&legacy).unwrap();
        apply(
            &mut session,
            PLACE_SYMBOL,
            json!({
                "library": "starter",
                "definition": id,
                "definition_revision": legacy.revision(),
                "definition_digest": digest,
                "x_nm": PITCH_NM,
                "y_nm": 0,
            }),
        );
        let placed = newest(&session, None);
        connect(&mut session, &open, "1", &placed, "1");
        let far = pin_position(&session, None, &placed, 1);
        place_rail(&mut session, "vcc", far, None);
        assert_eq!(current(&session).total_findings, expected, "legacy starter/{id}");
    }
}

/// Older saves may lack source attribution but still carry a retained bundled resistor revision.
#[test]
fn bundled_pulls_without_source_attribution_still_match() {
    for library in [library::basic_components(), library::compatibility::starter()] {
        for (id, revision) in [("resistor", 1), ("resistor", 2), ("resistor", 3), ("resistor-iec", 1)] {
            let stock = library.symbol_revision(id, revision).unwrap();
            assert!(stock.provenance.is_none());
            assert!(is_resistor_definition(stock), "{id} revision {revision}");
        }
    }
}

/// The saved definition, not its library address, decides whether an unmodelled part is a bundled pull.
#[test]
fn changed_pinned_resistor_at_a_bundled_address_still_warns() {
    let (mut session, _, resistor) = open_pin_with_resistor(ElectricalType::OpenCollector);
    let far = pin_position(&session, None, &resistor, 1);
    place_rail(&mut session, "vcc", far, None);
    let mut documents = encode_documents(session.snapshot().unwrap()).unwrap();
    let original = decode_documents(&documents).unwrap();
    assert_eq!(check(&original, session.revision()).total_findings, 0);

    let revision = library::basic_components().symbol("resistor").unwrap().revision();
    let path = format!("library/symbols/basic-components/resistor.r{revision}.json");
    let mut saved: Value = serde_json::from_slice(&documents[&path]).unwrap();
    saved["default_value"] = json!("100nF");
    documents.insert(path, serde_json::to_vec(&saved).unwrap());
    let changed = decode_documents(&documents).unwrap();
    let report = erc::run(&changed, session.revision());
    assert_eq!(report.missing_pull().unwrap().total_findings, 1);
}

/// A no-connect marker on an already wired open output conflicts without hiding the missing pull.
#[test]
fn connected_marker_does_not_suppress_missing_pull() {
    let (mut session, _, _) = open_pin_with_resistor(ElectricalType::OpenEmitter);
    let project = session.project().unwrap();
    let target = project.no_connect_target(project.symbols()[0].terminals()[0]).unwrap();
    apply(&mut session, crate::no_connect::SET, json!({"target": target, "marked": true}));
    let report = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(report.no_connect().unwrap().markers[0].issues, ["no_connect_connected"]);
    assert_eq!(report.missing_pull().unwrap().total_findings, 1);
}

/// Custom symbols qualify as pull resistors only when they declare `simulation.model = "resistor"`
/// with two passive terminals; reference prefixes, display names, non-resistor models and
/// undecorated custom IDs never qualify.
#[test]
fn custom_symbols_require_declared_resistor_simulation_model_and_passive_pins() {
    for (symbol_id, expected, reason) in [
        ("custom-pull", 0, "declared resistor simulation model with two passive pins pulls the net"),
        ("custom-cap", 1, "declared capacitor simulation model never pulls even with R prefix and resistor name"),
        ("resistor", 1, "custom library symbol named Resistor without resistor simulation binding does not pull"),
        ("non-passive-resistor", 1, "resistor simulation binding with a non-passive pin does not qualify"),
    ] {
        let mut session = pin_session();
        let open = place_pin(&mut session, ElectricalType::OpenCollector, at(0, 0));
        let part = place_from(&mut session, LIBRARY, symbol_id, at(PITCH_NM, 0), None);
        connect(&mut session, &open, "1", &part, "1");
        let far = pin_position(&session, None, &part, 1);
        place_rail(&mut session, "vcc", far, None);
        assert_eq!(current(&session).total_findings, expected, "{reason}");
    }
}

/// A waiver takes a missing-pull finding out of its list and totals, and lists it apart with its
/// open pins. Another pin on the net counts the finding again and marks the waiver stale.
#[test]
fn missing_pull_findings_are_waived_until_their_net_changes() {
    let mut session = pin_session();
    let oc = place_pin(&mut session, ElectricalType::OpenCollector, at(0, 0));
    let input = place_pin(&mut session, ElectricalType::Input, at(PITCH_NM, 0));
    connect(&mut session, &oc, "1", &input, "1");

    let run = |session: &Session| erc::run(session.project().unwrap(), session.revision());
    let before = run(&session);
    assert_eq!((before.total_findings, before.total_errors()), (1, 0));
    let key = before.missing_pull().unwrap().findings[0].key.clone();
    apply(&mut session, erc::waivers::WAIVE, json!({"finding": {"key": key}, "reason": "External pull resistor off-board"}));

    let waived = run(&session);
    assert_eq!((waived.total_findings, waived.total_errors(), waived.stale_waivers.len()), (0, 0, 0));
    let [entry] = &waived.waived[..] else { panic!("one waived finding: {:?}", waived.waived) };
    assert!(matches!(&entry.finding, erc::waivers::Finding::MissingPull(finding)
        if finding.key == key && finding.open_pins.len() == 1 && finding.open_pins[0].appearances.len() == 1));
    assert_eq!(check(session.project().unwrap(), session.revision()).total_findings, 1, "the rule alone ignores waivers");

    let extra = place_pin(&mut session, ElectricalType::Input, at(2 * PITCH_NM, 0));
    connect(&mut session, &input, "1", &extra, "1");
    let changed = run(&session);
    assert_eq!((changed.missing_pull().unwrap().total_findings, changed.waived.len()), (1, 0));
    assert_eq!(changed.stale_waivers[0].status, erc::waivers::Stale::Changed);
}

/// Exactly the two open types need a pull and exactly the two push-pull types exempt a net.
#[test]
fn classification_covers_every_electrical_type() {
    let open = erc::ConnectionKind::PIN_TYPES.into_iter().filter(|&kind| is_open(kind)).collect::<Vec<_>>();
    let push_pull = erc::ConnectionKind::PIN_TYPES.into_iter().filter(|&kind| is_push_pull(kind)).collect::<Vec<_>>();
    assert_eq!(open, [ElectricalType::OpenCollector, ElectricalType::OpenEmitter]);
    assert_eq!(push_pull, [ElectricalType::Output, ElectricalType::PowerOut]);
}

/// Build a one-pin open-collector symbol with optional `internal_pull` and `pull_resistance_range`.
fn pull_spec_symbol(id: &str, internal_pull: Option<&str>, pull_range: Option<(Option<u64>, Option<u64>)>) -> String {
    let mut terminal = json!({"id": "1", "electrical_type": "open_collector"});
    if let Some(pull) = internal_pull {
        terminal["internal_pull"] = json!(pull);
    }
    if let Some((min, max)) = pull_range {
        let mut range = json!({});
        if let Some(min) = min {
            range["min_ohms"] = json!(min);
        }
        if let Some(max) = max {
            range["max_ohms"] = json!(max);
        }
        terminal["pull_resistance_range"] = range;
    }
    json!({
        "format": "pcbcraft-symbol/1",
        "id": id,
        "revision": 1,
        "name": format!("Test {id}"),
        "reference_prefix": "U",
        "default_value": id,
        "terminals": [terminal],
        "units": [{
            "id": "main",
            "drawing": [{"type": "circle", "center_nm": [0, -1_905_000], "radius_nm": 635_000}],
            "pins": [{"terminal": "1", "at_nm": [0, 0]}]
        }]
    })
    .to_string()
}

#[test]
fn pull_spec_requires_valid_bounds_and_direction() {
    for bounds in [(None, None), (Some(0), None), (None, Some(0)), (Some(11), Some(10))] {
        assert!(library::parse_symbol(&pull_spec_symbol("invalid", None, Some(bounds))).is_err());
    }
    for bounds in [(Some(1), None), (None, Some(10)), (Some(10), Some(10))] {
        library::parse_symbol(&pull_spec_symbol("valid", None, Some(bounds))).unwrap();
    }
    assert!(library::parse_symbol(&pull_spec_symbol("invalid", Some("sideways"), None)).is_err());
    for (field, invalid) in [
        ("internal_pull", Value::Null),
        ("internal_pull", json!({"up": null})),
        ("pull_resistance_range", Value::Null),
        ("pull_resistance_range", json!([1, 10])),
        ("pull_resistance_range", json!({"min_ohms": 1, "max_ohms": null})),
        ("pull_resistance_range", json!({"min_ohms": 1, "extra": 10})),
    ] {
        let mut symbol: Value = serde_json::from_str(&pull_spec_symbol("invalid", None, None)).unwrap();
        symbol["terminals"][0][field] = invalid;
        assert!(library::parse_symbol(&symbol.to_string()).is_err(), "{symbol}");
    }
}

fn load_pull_spec_session() -> Session {
    // Keep the normal fixture's input, output and power test symbols available too.
    let mut session = pin_session();
    let library = json!({
        "format": "pcbcraft-library/1",
        "id": "pull-spec-test",
        "name": "Pull Spec Test",
        "license": "MIT OR Apache-2.0"
    })
    .to_string();
    let documents = json!({
        "library.json": library,
        "symbols/oc-plain.json": pull_spec_symbol("oc-plain", None, None),
        "symbols/oc-internal-up.json": pull_spec_symbol("oc-internal-up", Some("up"), None),
        "symbols/oc-internal-down.json": pull_spec_symbol("oc-internal-down", Some("down"), None),
        "symbols/oc-internal-none.json": pull_spec_symbol("oc-internal-none", Some("none"), None),
        "symbols/oc-both.json": pull_spec_symbol("oc-both", Some("up"), Some((Some(1_000), Some(10_000)))),
        "symbols/oc-range-1k-10k.json": pull_spec_symbol("oc-range-1k-10k", None, Some((Some(1_000), Some(10_000)))),
    });
    session.execute(library::sources::LOAD, &json!({"source": "pull-spec", "documents": documents})).unwrap();
    session
}

/// An active `internal_pull` (`up` or `down`) clears `missing_pull`; `none` or omitted still warns.
#[test]
fn internal_pull_clears_missing_pull_finding() {
    for (symbol_id, expected) in [("oc-plain", 1), ("oc-internal-none", 1), ("oc-internal-up", 0), ("oc-internal-down", 0)] {
        let mut session = load_pull_spec_session();
        let pin = place_from(&mut session, "pull-spec-test", symbol_id, at(0, 0), None);
        let input = place_pin(&mut session, ElectricalType::Input, at(PITCH_NM, 0));
        connect(&mut session, &pin, "1", &input, "1");
        let report = current(&session);
        assert_eq!(report.findings.len(), expected, "{symbol_id}");
        assert_eq!(report.range_findings.len(), 0, "{symbol_id}");
        assert_eq!(report.total_findings, expected, "{symbol_id}");
        let docs = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(check(&decode_documents(&docs).unwrap(), session.revision()).total_findings, expected, "{symbol_id}");
    }
}

/// A drawing-only edit keeps the internal pull and the independent external requirement.
#[test]
fn pull_settings_survive_symbol_edit_draft_and_project_copy() {
    use crate::authoring::{Item, Primitive};
    use library::sources::{APPLY_LOCAL_SYMBOL, READ_SYMBOL};

    let mut session = load_pull_spec_session();
    let pin = place_from(&mut session, "pull-spec-test", "oc-both", at(0, 0), None);
    let resistor = place_part(&mut session, "resistor", at(PITCH_NM, 0), None);
    connect(&mut session, &pin, "1", &resistor, "1");
    let project = session.project().unwrap();
    let placed = project.symbols().iter().find(|s| s.id() == pin).unwrap();
    let instance = placed.component_id();
    let pinned = &placed.definition;
    let mut fork = Item::from_symbol(pinned).unwrap();
    let mut edit = Item::edit_symbol(pinned).unwrap();
    let bounds = json!({"min_ohms": 1000, "max_ohms": 10000});
    for draft in [&mut edit, &mut fork] {
        let drawing = draft.objects.values_mut().find(|object| matches!(object, Primitive::Circle { .. })).unwrap();
        *drawing = drawing.translated(at(1_270_000, 0)).unwrap();
        let reopened = Item::decode(&draft.encode().unwrap()).unwrap();
        for native in [draft.native().unwrap(), reopened.export_native().unwrap()] {
            assert_eq!(native["terminals"][0]["internal_pull"], "up");
            assert_eq!(native["terminals"][0]["pull_resistance_range"], bounds);
        }
    }
    let params = json!({"instances":[instance], "item":fork, "expected_revision":session.revision()});
    let copied = session.execute(APPLY_LOCAL_SYMBOL, &params).unwrap();
    assert_eq!(copied["applied"], true);
    assert_eq!(copied["delta"]["changed_pin_count"], 0);
    assert_eq!(copied["delta"]["drawing_changed_units"], json!(["main"]));
    let read = session.execute(READ_SYMBOL, &json!({"symbol":pin})).unwrap();
    let row = &read["definition"]["units"][0]["pins"][0];
    assert_eq!(row["internal_pull"], "up");
    assert_eq!(row["pull_resistance_range"], bounds);
    // The resistor is still floating: only the internal pull can satisfy the net.
    assert_eq!(current(&session).total_findings, 0);
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(check(&decode_documents(&docs).unwrap(), session.revision()).total_findings, 0);

    let far = pin_position(&session, None, &resistor, 1);
    place_rail(&mut session, "vcc", far, None);
    set_value(&mut session, &resistor, "47k");
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let report = check(&decode_documents(&docs).unwrap(), session.revision());
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.range_findings[0].measured_display.as_deref(), Some("47 kOhm"));
}

/// Change a placed resistor's value without changing its reference.
fn set_value(session: &mut Session, symbol: &str, value: &str) {
    let project = session.project().unwrap();
    let sym = project.symbols().iter().find(|s| s.id() == symbol).unwrap();
    let reference = project.components().find(|c| c.ordinal == sym.component).unwrap().reference().to_owned();
    apply(session, crate::SET_SYMBOL_FIELDS, json!({"symbol": symbol, "reference": reference, "value": value}));
}

/// Tying the ranged pin directly to VCC turns its pull-down into a rail-to-rail load.
#[test]
fn pull_range_ignores_resistors_between_supplies() {
    let mut session = load_pull_spec_session();
    let pin = place_from(&mut session, "pull-spec-test", "oc-range-1k-10k", at(0, 0), None);
    let resistor = place_part(&mut session, "resistor", at(PITCH_NM, 0), None);
    connect(&mut session, &pin, "1", &resistor, "1");
    set_value(&mut session, &resistor, "47k");
    let far = pin_position(&session, None, &resistor, 1);
    place_rail(&mut session, "gnd", far, None);
    assert_eq!(current(&session).range_findings[0].issue, RangeIssue::OutOfRange);

    let near = pin_position(&session, None, &pin, 0);
    place_rail(&mut session, "vcc", near, None);
    let report = current(&session);
    assert!(report.range_findings.is_empty());
    assert_eq!(report.total_findings, 0);
}

/// Opt-in pull resistance range check: 47 kOhm on a 1–10 kOhm pin warns naming `47 kOhm` and
/// `1 kOhm to 10 kOhm`; 4.7 kOhm passes; unparseable value reports clearly; pins without a range
/// never warn on 47 kOhm or 200 kOhm.
#[test]
fn pull_resistance_range_opt_in_and_value_checks() {
    let mut session = load_pull_spec_session();
    let pin = place_from(&mut session, "pull-spec-test", "oc-range-1k-10k", at(0, 0), None);
    let resistor = place_part(&mut session, "resistor", at(PITCH_NM, 0), None);
    connect(&mut session, &pin, "1", &resistor, "1");
    let far = pin_position(&session, None, &resistor, 1);
    place_rail(&mut session, "vcc", far, None);

    // 47 kOhm is outside 1 kOhm to 10 kOhm.
    set_value(&mut session, &resistor, "47k");
    let out = current(&session);
    assert_eq!(out.findings.len(), 0);
    assert_eq!(out.range_findings.len(), 1);
    assert_eq!(out.total_findings, 1);
    let finding = &out.range_findings[0];
    assert_eq!(finding.rule, RANGE_RULE_ID);
    assert_eq!(finding.issue, RangeIssue::OutOfRange);
    assert_eq!(finding.measured_display.as_deref(), Some("47 kOhm"));
    assert_eq!(finding.required_display, "1 kOhm to 10 kOhm");
    assert!(finding.message.contains("47 kOhm"), "{}", finding.message);
    assert!(finding.message.contains("1 kOhm to 10 kOhm"), "{}", finding.message);

    assert_eq!(finding.appearances[0].symbol, pin);
    let result = session.execute(erc::RUN, &json!({})).unwrap();
    let rule = result["erc_report"]["rules"].as_array().unwrap().iter().find(|r| r["rule"] == RULE_ID).unwrap();
    assert_eq!(rule["result"]["missing_pull_check"]["range_findings"][0], json!(finding));

    // Save/reopen preserves pin pull_resistance_range and the range finding.
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&docs).unwrap();
    let reopened_report = check(&reopened, session.revision());
    assert_eq!(reopened_report.range_findings.len(), 1);
    assert_eq!(reopened_report.range_findings[0].measured_display.as_deref(), Some("47 kOhm"));

    let project = session.project().unwrap();
    let target = project.no_connect_target(project.symbols()[0].terminals()[0]).unwrap();
    apply(&mut session, crate::no_connect::SET, json!({"target": target, "marked": true}));
    let marked = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(marked.no_connect().unwrap().markers[0].issues, ["no_connect_connected"]);
    assert_eq!(marked.missing_pull().unwrap().range_findings[0].key, finding.key);
    session.apply("edit.undo", &json!({})).unwrap();

    // Waive the range finding; changing resistor value to 100k makes the waiver stale.
    let key = finding.key.clone();
    apply(&mut session, erc::waivers::WAIVE, json!({"finding": {"key": key}, "reason": "Reviewed high-Z bus"}));
    let waived = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(waived.missing_pull().unwrap().total_findings, 0);
    assert_eq!(waived.waived.len(), 1);
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&docs).unwrap();
    assert_eq!(erc::run(&reopened, session.revision()).waived.len(), 1);
    // Even with no space for rows, honour waivers and keep exact unwaived totals.
    let index = PinIndex::new(&reopened);
    let mut screen = Screen::new(reopened.erc_waivers());
    let pulls = analyze_pulls(&reopened, &index).external;
    let (rows, total) = range::findings(&reopened, &index, pulls.clone(), &mut screen, 0);
    assert!(rows.is_empty());
    assert_eq!((total, screen.finish().0.len()), (0, 1));
    assert_eq!(range::findings(&reopened, &index, pulls, &mut Screen::default(), 0).1, 1);
    for (field, value) in [("pull_resistance_range", json!({"max_ohms": 20_000})), ("internal_pull", json!("up"))] {
        let mut changed = docs.clone();
        let path = "library/symbols/pull-spec-test/oc-range-1k-10k.r1.json";
        let mut saved: Value = serde_json::from_slice(&changed[path]).unwrap();
        saved["terminals"][0][field] = value;
        changed.insert(path.into(), serde_json::to_vec(&saved).unwrap());
        let after = erc::run(&decode_documents(&changed).unwrap(), session.revision());
        assert_eq!(after.stale_waivers[0].status, erc::waivers::Stale::Changed, "{field}");
        assert_eq!(after.missing_pull().unwrap().total_findings, 1);
    }
    let extra = place_pin(&mut session, ElectricalType::Input, at(0, PITCH_NM));
    connect(&mut session, &pin, "1", &extra, "1");
    let changed = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(changed.stale_waivers.len(), 1);
    assert_eq!(changed.missing_pull().unwrap().total_findings, 1);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(erc::run(session.project().unwrap(), session.revision()).waived.len(), 1);
    set_value(&mut session, &resistor, "100k");
    let stale = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(stale.missing_pull().unwrap().range_findings.len(), 1);
    assert_eq!(stale.stale_waivers.len(), 1);
    assert_eq!(stale.stale_waivers[0].status, erc::waivers::Stale::Changed);

    // 4.7 kOhm is within 1 kOhm to 10 kOhm and passes.
    set_value(&mut session, &resistor, "4.7k");
    let ok = current(&session);
    assert_eq!(ok.total_findings, 0);

    // Undo restores the 100k out-of-range warning.
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(current(&session).range_findings.len(), 1);

    for value in ["1k", "10k"] {
        set_value(&mut session, &resistor, value);
        assert_eq!(current(&session).total_findings, 0, "inclusive bound {value}");
    }
    for value in ["0", "999.9999999999999999", "10000.000000000000001"] {
        set_value(&mut session, &resistor, value);
        assert_eq!(current(&session).range_findings[0].issue, RangeIssue::OutOfRange, "{value}");
    }

    // Unparseable resistor value on a ranged pin is reported clearly.
    set_value(&mut session, &resistor, "TBD");
    let bad = current(&session);
    assert_eq!(bad.range_findings.len(), 1);
    assert_eq!(bad.range_findings[0].issue, RangeIssue::UnparseableValue);
    assert!(bad.range_findings[0].measured_ohms.is_none());

    // A pin with NO declared pull range never warns on 47 kOhm or 200 kOhm.
    for value in ["47k", "200k"] {
        let mut s = load_pull_spec_session();
        let plain = place_from(&mut s, "pull-spec-test", "oc-plain", at(0, 0), None);
        let r = place_part(&mut s, "resistor", at(PITCH_NM, 0), None);
        connect(&mut s, &plain, "1", &r, "1");
        let far = pin_position(&s, None, &r, 1);
        place_rail(&mut s, "vcc", far, None);
        set_value(&mut s, &r, value);
        assert_eq!(current(&s).total_findings, 0, "unranged pin should not warn for {value}");
    }
}
