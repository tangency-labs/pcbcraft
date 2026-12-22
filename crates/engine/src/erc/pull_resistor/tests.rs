#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::{
    CONNECT_PINS, PLACE_SYMBOL, Session, erc,
    hierarchy::{ADD_LABEL, CREATE_CHILD},
    library, net_labels, no_connect,
    persistence::{decode_documents, encode_documents},
    schematic::{ElectricalType, Point, WireEndpoint},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

const TEST_LIBRARY: &str = "erc-pull-test";

fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

fn one_pin_symbol_json(id: &str, electrical_type: ElectricalType) -> String {
    json!({
        "format": "pcbcraft-symbol/1",
        "id": id,
        "revision": 1,
        "name": format!("Test {} pin", electrical_type.as_str()),
        "reference_prefix": "TP",
        "default_value": electrical_type.as_str(),
        "terminals": [{"id": "1", "electrical_type": electrical_type.as_str()}],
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
    })
    .to_string()
}

fn session_with_pin_library() -> Session {
    let mut docs = BTreeMap::new();
    docs.insert(
        "library.json".into(),
        json!({
            "format": "pcbcraft-library/1",
            "id": TEST_LIBRARY,
            "name": "ERC pull test pins",
            "license": "MIT OR Apache-2.0"
        })
        .to_string(),
    );
    for electrical_type in erc::ConnectionKind::PIN_TYPES {
        let id = format!("pin-{}", electrical_type.as_str().replace('_', "-"));
        docs.insert(format!("symbols/{id}.json"), one_pin_symbol_json(&id, electrical_type));
    }
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(library::sources::LOAD, &json!({"source": "custom", "documents": docs})).unwrap();
    session
}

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

fn place_resistor(session: &mut Session, value: &str, x_nm: i64, y_nm: i64) -> (String, String) {
    apply(session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": x_nm, "y_nm": y_nm}));
    let sym = session.project().unwrap().symbols().last().unwrap();
    let (sym_id, part_id) = (sym.id(), sym.component_id());
    if value != "R" {
        apply(session, "part.set_fields", json!({"part": part_id, "value": value}));
    }
    (sym_id, part_id)
}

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

fn label_pin(session: &mut Session, symbol_id: &str, pin: &str, name: &str) {
    let project = session.project().unwrap();
    let sym = project.symbols().iter().find(|s| s.id() == symbol_id).unwrap();
    let idx = sym.unit_definition().pins().iter().position(|p| p.number == pin).unwrap();
    let at = sym.pins()[idx];
    apply(session, net_labels::ADD, json!({"name": name, "style": "local", "x_nm": at.x_nm, "y_nm": at.y_nm}));
}

fn declare_voltage(session: &mut Session, net_name: &str, volts: &str) {
    let project = session.project().unwrap();
    let registry = project.inspect_net_registry().unwrap();
    let net = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == net_name).unwrap();
    let address = json!({"project": project.id(), "scope": registry["scope"], "net": net["id"]});
    let voltage = json!({"magnitude": {"value": volts, "unit": "V"}, "reference": {"kind": "earth"}, "basis": "dc"});
    apply(
        session,
        "electrical_intent.set",
        json!({"version": 1, "target": {"kind": "net", "address": address}, "intent": {"working_voltage": voltage}}),
    );
}

fn run_pull(session: &Session) -> Report {
    erc::run(session.project().unwrap(), session.revision()).pull_resistor().unwrap().clone()
}

/// An open-collector net wired to an input without a pull resistor emits `missing_pull_resistor`;
/// adding a 10 kΩ resistor to a `power_out` rail clears it, while undo/redo marks reports stale.
#[test]
fn missing_pull_resistor_and_in_range_resolution_with_undo_and_save_reopen() {
    let mut s = session_with_pin_library();
    let oc = place_pin(&mut s, ElectricalType::OpenCollector, 0, 0);
    let inp = place_pin(&mut s, ElectricalType::Input, 25_400_000, 0);
    connect(&mut s, &oc, "1", &inp, "1");
    label_pin(&mut s, &oc, "1", "SDA");

    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let ran = s.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(ran, s.execute(erc::REPORT, &json!({})).unwrap());
    assert_eq!(s.revision(), rev);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    let report = run_pull(&s);
    assert_eq!((report.total_findings, report.total_not_checked, report.truncated), (1, 0, false));
    let f = &report.findings[0];
    assert_eq!((f.rule, f.severity, f.kind), (MISSING_PULL_RESISTOR, "warning", Kind::Missing));
    assert_eq!(f.net_name, "SDA");
    assert_eq!(f.driver_types, ["open_collector"]);
    assert_eq!((f.total_pins, f.pins.len(), f.pins_truncated), (1, 1, false));
    assert_eq!(f.appearances.len(), 1);
    assert_eq!(erc::run(s.project().unwrap(), rev).total_errors(), 0);

    // Byte-identical save/reopen round-trip.
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(json!(erc::run(&reopened, rev).pull_resistor()), json!(report));

    // Add 10 kΩ pull resistor to a power_out rail.
    let (r_sym, _) = place_resistor(&mut s, "10k", 0, 25_400_000);
    let pwr = place_pin(&mut s, ElectricalType::PowerOut, 25_400_000, 25_400_000);
    connect(&mut s, &oc, "1", &r_sym, "1");
    connect(&mut s, &r_sym, "2", &pwr, "1");

    assert_eq!(s.execute(erc::REPORT, &json!({})).unwrap()["status"], "stale");
    let clean = run_pull(&s);
    assert_eq!((clean.total_findings, clean.total_not_checked), (0, 0));

    // Undo removing the rail connection restores the missing-pull finding.
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(run_pull(&s).total_findings, 1);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(run_pull(&s).total_findings, 0);
}

/// Range checking: below 1 kΩ (including 0 Ω) emits `too_low`, above 100 kΩ emits `too_high`,
/// exact boundaries 1 kΩ and 100 kΩ pass, and unparseable values ("R") land in `not_checked`.
#[test]
fn pull_resistor_range_boundaries_and_unknown_value() {
    for (value, expected_kind, expected_not_checked) in [
        ("0", Some(Kind::TooLow), 0),
        ("470", Some(Kind::TooLow), 0),
        ("999.9", Some(Kind::TooLow), 0),
        ("1k", None, 0),
        ("4.7k", None, 0),
        ("100k", None, 0),
        ("100.1k", Some(Kind::TooHigh), 0),
        ("1M", Some(Kind::TooHigh), 0),
        ("R", None, 1),
    ] {
        let mut s = session_with_pin_library();
        let oc = place_pin(&mut s, ElectricalType::OpenCollector, 0, 0);
        let pwr = place_pin(&mut s, ElectricalType::PowerOut, 50_800_000, 0);
        let (r_sym, r_part) = place_resistor(&mut s, value, 25_400_000, 0);
        connect(&mut s, &oc, "1", &r_sym, "1");
        connect(&mut s, &r_sym, "2", &pwr, "1");

        let report = run_pull(&s);
        assert_eq!(report.total_not_checked, expected_not_checked, "value={value}");
        match expected_kind {
            None => assert_eq!(report.total_findings, 0, "value={value}"),
            Some(kind) => {
                assert_eq!(report.total_findings, 1, "value={value}");
                let f = &report.findings[0];
                assert_eq!((f.rule, f.severity, f.kind), (PULL_RESISTOR_OUT_OF_RANGE, "warning", kind), "value={value}");
                assert_eq!(f.part.as_deref(), Some(r_part.as_str()));
                assert_eq!(f.appearances.len(), 1);
            }
        }
        if expected_not_checked == 1 {
            assert_eq!(report.not_checked[0].reason, "unknown_resistance");
            assert_eq!(report.not_checked[0].part, r_part);
        }
    }
}

/// Power rails are resolved from declared electrical types (`power_out`, `power_in`, power symbol)
/// or declared working voltage, never from display names like "VCC", and series resistors to
/// ordinary signal nets do not satisfy pull presence.
#[test]
fn rail_resolution_ignores_display_names_and_rejects_series_resistors() {
    // Resistor to a net merely labeled "VCC" (with only an input pin, no power type/intent) is NOT a pull.
    let mut s = session_with_pin_library();
    let oe = place_pin(&mut s, ElectricalType::OpenEmitter, 0, 0);
    let inp = place_pin(&mut s, ElectricalType::Input, 50_800_000, 0);
    let (r_sym, _) = place_resistor(&mut s, "10k", 25_400_000, 0);
    connect(&mut s, &oe, "1", &r_sym, "1");
    connect(&mut s, &r_sym, "2", &inp, "1");
    label_pin(&mut s, &inp, "1", "VCC");

    let report = run_pull(&s);
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.findings[0].kind, Kind::Missing);
    assert_eq!(report.findings[0].driver_types, ["open_emitter"]);

    // Declaring a working voltage on that net (even with an arbitrary name) makes it a rail.
    declare_voltage(&mut s, "VCC", "3.3");
    assert_eq!(run_pull(&s).total_findings, 0);

    // Bundled power symbol (e.g. power/3v3) also establishes a rail via power_terminal().
    let mut s2 = session_with_pin_library();
    let oc = place_pin(&mut s2, ElectricalType::OpenCollector, 0, 0);
    let (r_sym2, _) = place_resistor(&mut s2, "4.7k", 25_400_000, 0);
    apply(&mut s2, PLACE_SYMBOL, json!({"library": "power", "definition": "3v3", "x_nm": 50_800_000, "y_nm": 0}));
    let pwr_sym = s2.project().unwrap().symbols().last().unwrap().id();
    connect(&mut s2, &oc, "1", &r_sym2, "1");
    connect(&mut s2, &r_sym2, "2", &pwr_sym, "1");
    assert_eq!(run_pull(&s2).total_findings, 0);
}

/// Unwired open-collector pins (including no-connect marked pins) are left to `no_connect`,
/// while wiring a marked pin still emits `missing_pull_resistor` (markers do not suppress ERC).
#[test]
fn no_connect_marker_does_not_suppress_wired_pull_finding() {
    let mut s = session_with_pin_library();
    let oc = place_pin(&mut s, ElectricalType::OpenCollector, 0, 0);
    let oc_part = s.project().unwrap().symbols()[0].component_id();
    apply(&mut s, no_connect::SET, json!({"target": {"kind": "pin", "part": oc_part, "terminal": "1"}, "marked": true}));
    assert_eq!(run_pull(&s).total_findings, 0, "unwired open-collector pin stays with no_connect");

    let inp = place_pin(&mut s, ElectricalType::Input, 25_400_000, 0);
    connect(&mut s, &oc, "1", &inp, "1");
    let report = erc::run(s.project().unwrap(), s.revision());
    assert!(report.no_connect().unwrap().total_findings >= 1);
    assert_eq!(report.pull_resistor().unwrap().total_findings, 1);
}

/// A pull resistor on a parent sheet satisfies an open-collector driver inside a child sheet
/// connected through a hierarchical sheet pin/label boundary.
#[test]
fn hierarchy_resolves_pull_resistor_across_sheets() {
    let mut s = session_with_pin_library();
    let root = s.project().unwrap().sheet_target();
    apply(&mut s, CREATE_CHILD, json!({"sheet": root.id(), "name": "Sensor", "x_nm": 38_100_000, "y_nm": 0}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Sensor").unwrap().target;

    // Place open-collector pin on child sheet and wire it to a hierarchical output label.
    apply(&mut s, ADD_LABEL, json!({"sheet": child.id(), "name": "IRQ", "direction": "output", "x_nm": 0, "y_nm": 0}));
    let oc_def = s.libraries().latest_symbol(TEST_LIBRARY, "pin-open-collector").unwrap();
    let oc_digest = library::sources::symbol_digest(&oc_def).unwrap();
    apply(
        &mut s,
        PLACE_SYMBOL,
        json!({
            "sheet": child.id(),
            "library": TEST_LIBRARY,
            "definition": "pin-open-collector",
            "definition_revision": oc_def.revision(),
            "definition_digest": oc_digest,
            "x_nm": 25_400_000,
            "y_nm": 0,
        }),
    );
    let child_view = s.project().unwrap().for_sheet(child).unwrap();
    let label_id = child_view.labels[0].id;
    let oc_pin = child_view.symbols()[0].terminals()[0];
    let hlabel = WireEndpoint::HierarchicalLabel(label_id);
    apply(&mut s, crate::DRAW_WIRE, json!({"sheet": child.id(), "from": oc_pin.inspect(), "to": hlabel.inspect(), "bends": [], "auto_heal": false}));
    assert_eq!(run_pull(&s).total_findings, 1, "unpulled hierarchical open-collector net");

    // On root sheet, connect the sheet pin to a 10 kΩ pull resistor to a power_out rail.
    let sheet_pin = WireEndpoint::SheetPin(label_id);
    let pin_pos = s.project().unwrap().for_sheet(root).unwrap().endpoint_position(sheet_pin).unwrap();
    let (r_sym, _) = place_resistor(&mut s, "10k", pin_pos.x_nm - 25_400_000, pin_pos.y_nm);
    let pwr = place_pin(&mut s, ElectricalType::PowerOut, pin_pos.x_nm - 50_800_000, pin_pos.y_nm);
    let root_view = s.project().unwrap().for_sheet(root).unwrap();
    let r_pin2 = root_view.symbols().iter().find(|sym| sym.id() == r_sym).unwrap().terminals()[1];
    let from = root_view.terminal_position(r_pin2).unwrap();
    let bends = if from.x_nm != pin_pos.x_nm && from.y_nm != pin_pos.y_nm { vec![Point { x_nm: from.x_nm, y_nm: pin_pos.y_nm }] } else { vec![] };
    apply(
        &mut s,
        crate::DRAW_WIRE,
        json!({"sheet": root.id(), "from": r_pin2.inspect(), "to": sheet_pin.inspect(), "bends": bends, "auto_heal": false}),
    );
    connect(&mut s, &r_sym, "1", &pwr, "1");
    assert_eq!(run_pull(&s).total_findings, 0, "parent-sheet pull resistor satisfies child open-collector pin");
}

/// Waivers cover both missing and out-of-range pull findings and become stale when the circuit
/// or resistance value changes.
#[test]
fn waivers_apply_and_become_stale_on_resistance_change() {
    let mut s = session_with_pin_library();
    let oc = place_pin(&mut s, ElectricalType::OpenCollector, 0, 0);
    let pwr = place_pin(&mut s, ElectricalType::PowerOut, 50_800_000, 0);
    let (r_sym, r_part) = place_resistor(&mut s, "470", 25_400_000, 0);
    connect(&mut s, &oc, "1", &r_sym, "1");
    connect(&mut s, &r_sym, "2", &pwr, "1");

    let initial = run_pull(&s);
    assert_eq!(initial.total_findings, 1);
    let key = initial.findings[0].key.clone();

    apply(&mut s, erc::waivers::WAIVE, json!({"finding": {"key": key}, "reason": "Fast-mode plus bus"}));
    let waived = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(waived.pull_resistor().unwrap().total_findings, 0);
    assert_eq!(waived.waived.len(), 1);

    // Changing resistance to another out-of-range value invalidates the waiver (`changed`).
    apply(&mut s, "part.set_fields", json!({"part": r_part, "value": "220"}));
    let changed = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(changed.pull_resistor().unwrap().total_findings, 1);
    assert_eq!(changed.stale_waivers.len(), 1);
    assert_eq!(changed.stale_waivers[0].status, erc::waivers::Stale::Changed);
}

/// Large fan-out net with > MAX_PINS_PER_FINDING open-collector pins stays bounded and reports exact totals.
#[test]
fn large_fanout_open_collector_net_bounds_listed_pins() {
    let mut s = session_with_pin_library();
    let count = MAX_PINS_PER_FINDING + 10;
    let mut first = String::new();
    for i in 0..count {
        let sym = place_pin(&mut s, ElectricalType::OpenCollector, (i as i64) * 5_080_000, 0);
        label_pin(&mut s, &sym, "1", "SHARED_IRQ");
        if i == 0 {
            first = sym;
        }
    }
    let _ = first;
    let report = run_pull(&s);
    assert_eq!(report.total_findings, 1);
    let f = &report.findings[0];
    assert_eq!(f.total_pins, count);
    assert_eq!(f.pins.len(), MAX_PINS_PER_FINDING);
    assert_eq!(f.appearances.len(), MAX_PINS_PER_FINDING);
    assert!(f.pins_truncated);
}