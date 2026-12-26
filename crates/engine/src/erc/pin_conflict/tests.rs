#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::erc::{REPORT, RUN, run};
use crate::hierarchy::{ADD_LABEL, CREATE_CHILD};
use crate::library;
use crate::persistence::encode_documents;
use crate::schematic::{ElectricalType, Point, Terminal};
use crate::{CONNECT_PINS, DRAW_WIRE, PLACE_SYMBOL, PLACE_UNIT, Session, SheetTarget, WireEndpoint};
use serde_json::{Value, json};
use std::sync::Arc;

/// Submit a revision-checked command through the shared `Session::apply` path.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Look up one placed symbol's terminal by pin number on `sheet`.
fn pin_of(session: &Session, sheet: SheetTarget, symbol_index: usize, pin_number: &str) -> Terminal {
    session
        .project()
        .unwrap()
        .for_sheet(sheet)
        .unwrap()
        .symbols()
        .get(symbol_index)
        .unwrap()
        .terminals()
        .into_iter()
        .find(|terminal| terminal.number() == pin_number)
        .unwrap()
}

/// Connect two endpoints on `sheet` with one orthogonal wire through `DRAW_WIRE`.
fn wire_endpoints(session: &mut Session, sheet: SheetTarget, from: WireEndpoint, to: WireEndpoint) {
    let projection = session.project().unwrap().for_sheet(sheet).unwrap();
    let from_pt = projection.endpoint_position(from).unwrap();
    let to_pt = projection.endpoint_position(to).unwrap();
    let bends =
        if from_pt.x_nm != to_pt.x_nm && from_pt.y_nm != to_pt.y_nm { vec![Point { x_nm: from_pt.x_nm, y_nm: to_pt.y_nm }] } else { Vec::new() };
    apply(
        session,
        DRAW_WIRE,
        json!({
            "sheet": sheet.id(),
            "from": from.inspect(),
            "to": to.inspect(),
            "bends": bends,
            "auto_heal": false,
        }),
    );
}

/// Done test (part 1): two push-pull outputs on one net give one error naming both pins,
/// their types and the `output:output` table cell; running through `schematic.run_erc` is
/// read-only and byte-identical across runs.
#[test]
fn two_outputs_on_one_net_give_one_error_naming_both_pins() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": 0, "y_nm": 0}));
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": 50_800_000, "y_nm": 0}));

    let out_a = pin_of(&session, sheet, 0, "OUT");
    let out_b = pin_of(&session, sheet, 1, "OUT");
    apply(&mut session, CONNECT_PINS, json!({"from": out_a.inspect(), "to": out_b.inspect()}));

    let before = session.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let inspected = session.inspect();
    let revision = session.revision();

    let ran = session.execute(RUN, &json!({})).unwrap();
    let ran_again = session.execute(RUN, &json!({})).unwrap();
    assert_eq!(serde_json::to_vec(&ran).unwrap(), serde_json::to_vec(&ran_again).unwrap());
    assert_eq!(session.execute(REPORT, &json!({})).unwrap(), ran);
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(session.inspect(), inspected, "running ERC must not edit project or undo history");

    let (erc_report, _) = session.erc_report().unwrap();
    let pin_report = erc_report.pin_conflict().unwrap();
    assert_eq!(pin_report.project, before.id());
    assert_eq!(pin_report.revision, revision);
    assert_eq!(pin_report.nets_checked, 1);
    assert_eq!(pin_report.cell_checks, 1);
    assert_eq!(pin_report.total_findings, 1);
    assert_eq!(pin_report.error_count, 1);
    assert_eq!(pin_report.warning_count, 0);
    assert!(!pin_report.truncated);
    assert_eq!(pin_report.findings.len(), 1);

    let finding = &pin_report.findings[0];
    assert_eq!(finding.rule, RULE_ID);
    assert_eq!(finding.severity, ConflictSeverity::Error);
    assert_eq!(finding.cell, "output:output");
    assert_eq!(finding.first_kind, ConnectionKind::Pin(ElectricalType::Output));
    assert_eq!(finding.second_kind, ConnectionKind::Pin(ElectricalType::Output));
    assert_eq!(finding.pair(), ConflictPair::new(ConnectionKind::Pin(ElectricalType::Output), ConnectionKind::Pin(ElectricalType::Output)));
    assert!(finding.reason.is_some());
    assert!(finding.sheet.is_none());
    assert_eq!(finding.first_count, 2);
    assert_eq!(finding.second_count, 2);
    assert_eq!(finding.total_members, 2);
    assert!(!finding.members_truncated);
    assert_eq!(finding.members.len(), 2);

    let mut named_pins = Vec::new();
    for member in &finding.members {
        assert_eq!(member.kind, ConnectionKind::Pin(ElectricalType::Output));
        match &member.endpoint {
            Endpoint::Pin { part, terminal, appearances, .. } => {
                assert_eq!(terminal, "OUT");
                assert_eq!(appearances.len(), 1);
                assert_eq!(appearances[0].sheet, sheet);
                named_pins.push(part.clone());
            }
            other => panic!("expected component pin endpoint, got {other:?}"),
        }
    }
    let expected_parts: Vec<String> = before.symbols().iter().map(|symbol| symbol.component_id()).collect();
    assert_eq!(named_pins, expected_parts);
}

/// Done test (part 2): an output pin wired to an input pin produces zero pin-conflict findings.
#[test]
fn output_and_input_on_one_net_give_no_finding() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": 0, "y_nm": 0}));
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": 50_800_000, "y_nm": 0}));

    let out_a = pin_of(&session, sheet, 0, "OUT");
    let in_b = pin_of(&session, sheet, 1, "+");
    apply(&mut session, CONNECT_PINS, json!({"from": out_a.inspect(), "to": in_b.inspect()}));

    let report = session.project().unwrap().check_pin_conflicts(session.revision());
    assert_eq!(report.nets_checked, 1);
    assert_eq!(report.cell_checks, 1, "only the single (input, output) cell is checked");
    assert_eq!(report.total_findings, 0);
    assert_eq!(report.error_count, 0);
    assert_eq!(report.warning_count, 0);
    assert!(report.findings.is_empty());
    assert!(!report.truncated);
}

/// Done test (part 3): 500 passive pins plus one output pin on one net produce zero findings
/// and evaluate only the two non-empty type-count cells (`passive:passive` and
/// `passive:output`) with zero pin-pair enumeration.
#[test]
fn five_hundred_passives_and_one_output_give_no_finding_and_no_pair_enumeration() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();

    // Place one op-amp (for its Output pin) and 125 4-pin headers (125 * 4 = 500 Passive pins)
    // in a 5-column serpentine so adjacent pins wire without crossing any intermediate pin.
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": -25_400_000, "y_nm": 0}));
    for index in 0..125_i64 {
        let col = index / 25;
        let row = if col % 2 == 0 { index % 25 } else { 24 - (index % 25) };
        apply(
            &mut session,
            PLACE_SYMBOL,
            json!({
                "definition": "header-4",
                "x_nm": col * 25_400_000,
                "y_nm": row * 12_700_000,
            }),
        );
    }

    let mut chain = Vec::with_capacity(501);
    chain.push(pin_of(&session, sheet, 0, "OUT"));
    for symbol_index in 1..=125 {
        let mut terminals = session.project().unwrap().symbols()[symbol_index].terminals();
        assert_eq!(terminals.len(), 4);
        if ((symbol_index - 1) / 25) % 2 == 1 {
            terminals.reverse();
        }
        chain.extend(terminals);
    }
    assert_eq!(chain.len(), 501);

    for pair in chain.windows(2) {
        wire_endpoints(&mut session, sheet, WireEndpoint::Terminal(pair[0]), WireEndpoint::Terminal(pair[1]));
    }

    let project = session.project().unwrap();
    let max_net_pins = project.electrical_connectivity().nets.iter().map(Vec::len).max().unwrap_or(0);
    assert_eq!(max_net_pins, 501, "all 500 passives and 1 output must share one net");

    let report = project.check_pin_conflicts(session.revision());
    assert_eq!(report.nets_checked, 1);
    assert_eq!(report.cell_checks, 2, "only (passive, passive) and (passive, output) are evaluated — never 501*500/2 pin pairs");
    assert_eq!(report.total_findings, 0);
    assert_eq!(report.error_count, 0);
    assert_eq!(report.warning_count, 0);
    assert!(report.findings.is_empty());
    assert!(!report.truncated);
}

/// Hierarchical sheet interfaces are evaluated from each sheet's side of the boundary:
/// - `output` pin -> `interface_input` sheet pin -> `input` label -> `input` pin is clean.
/// - `output` pin -> `interface_output` sheet pin reports `output:interface_output` on parent.
/// - Two `interface_output` sheet pins on one parent net report `interface_output:interface_output`.
/// - `output` pin on parent -> `interface_input` -> `input` label -> `output` pin on child
///   reports both cross-sheet `output:output` and child-side `output:interface_output`.
#[test]
fn hierarchical_interface_and_cross_sheet_conflicts_follow_sheet_orientation() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let parent = session.project().unwrap().sheet_target();

    apply(&mut session, CREATE_CHILD, json!({"sheet": parent.id(), "name": "ChildA", "x_nm": 50_800_000, "y_nm": 0}));
    let child_a = session.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut session, CREATE_CHILD, json!({"sheet": parent.id(), "name": "ChildB", "x_nm": 101_600_000, "y_nm": 0}));
    let child_b = session.project().unwrap().sheets().nth(2).unwrap().target;

    // 1) Valid hierarchy: parent Output pin -> ChildA Input sheet pin -> ChildA Input label -> ChildA Input pin.
    apply(&mut session, ADD_LABEL, json!({"sheet": child_a.id(), "name": "SIG_IN", "direction": "input", "x_nm": 0, "y_nm": 0}));
    let sig_in = session.project().unwrap().for_sheet(child_a).unwrap().hierarchical_labels()[0].id;
    apply(&mut session, PLACE_SYMBOL, json!({"sheet": parent.id(), "definition": "op-amp", "x_nm": 0, "y_nm": 0}));
    apply(&mut session, PLACE_SYMBOL, json!({"sheet": child_a.id(), "definition": "op-amp", "x_nm": 25_400_000, "y_nm": 0}));

    let parent_out = pin_of(&session, parent, 0, "OUT");
    let child_a_in = pin_of(&session, child_a, 0, "+");
    wire_endpoints(&mut session, parent, WireEndpoint::Terminal(parent_out), WireEndpoint::SheetPin(sig_in));
    wire_endpoints(&mut session, child_a, WireEndpoint::Label(sig_in), WireEndpoint::Terminal(child_a_in));

    let clean = session.project().unwrap().check_pin_conflicts(session.revision());
    assert_eq!(clean.total_findings, 0, "valid output -> interface_input -> input path must produce no conflict: {:?}", clean.findings);

    // 2) Parent Output pin wired to ChildA Output sheet pin -> `output:interface_output` error on parent.
    apply(&mut session, ADD_LABEL, json!({"sheet": child_a.id(), "name": "SIG_OUT_A", "direction": "output", "x_nm": 0, "y_nm": 10_160_000}));
    let sig_out_a = session.project().unwrap().for_sheet(child_a).unwrap().hierarchical_labels()[1].id;
    apply(&mut session, PLACE_SYMBOL, json!({"sheet": parent.id(), "definition": "op-amp", "x_nm": 0, "y_nm": 50_800_000}));
    let parent_out_2 = pin_of(&session, parent, 1, "OUT");
    wire_endpoints(&mut session, parent, WireEndpoint::Terminal(parent_out_2), WireEndpoint::SheetPin(sig_out_a));

    let report = session.project().unwrap().check_pin_conflicts(session.revision());
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.findings[0].cell, "output:interface_output");
    assert_eq!(report.findings[0].severity, ConflictSeverity::Error);
    assert_eq!(report.findings[0].sheet, Some(parent));
    assert!(report.findings[0].members.iter().any(|m| matches!(m.endpoint, Endpoint::Pin { .. })));
    assert!(report.findings[0].members.iter().any(|m| matches!(m.endpoint, Endpoint::SheetPin { .. })));

    // 3) Two Output sheet pins wired together on parent -> `interface_output:interface_output` error.
    apply(&mut session, ADD_LABEL, json!({"sheet": child_b.id(), "name": "SIG_OUT_B", "direction": "output", "x_nm": 0, "y_nm": 0}));
    let sig_out_b = session.project().unwrap().for_sheet(child_b).unwrap().hierarchical_labels()[0].id;
    apply(&mut session, ADD_LABEL, json!({"sheet": child_a.id(), "name": "SIG_OUT_A2", "direction": "output", "x_nm": 0, "y_nm": 20_320_000}));
    let sig_out_a2 = session.project().unwrap().for_sheet(child_a).unwrap().hierarchical_labels()[2].id;
    wire_endpoints(&mut session, parent, WireEndpoint::SheetPin(sig_out_a2), WireEndpoint::SheetPin(sig_out_b));

    let report = session.project().unwrap().check_pin_conflicts(session.revision());
    assert_eq!(report.total_findings, 2);
    assert!(report.findings.iter().any(|f| f.cell == "interface_output:interface_output" && f.sheet == Some(parent) && f.total_members == 2));

    // 4) Wire ChildA's Output pin onto the `SIG_IN` net -> cross-sheet `output:output` AND
    //    child-side `output:interface_output` (because child Input label drives the child net).
    let child_a_out = pin_of(&session, child_a, 0, "OUT");
    wire_endpoints(&mut session, child_a, WireEndpoint::Label(sig_in), WireEndpoint::Terminal(child_a_out));

    let report = session.project().unwrap().check_pin_conflicts(session.revision());
    assert!(report.findings.iter().any(|f| f.cell == "output:output" && f.sheet.is_none() && f.total_members == 2));
    assert!(report.findings.iter().any(|f| {
        f.cell == "output:interface_output"
            && f.sheet == Some(child_a)
            && f.members.iter().any(|m| matches!(m.endpoint, Endpoint::HierarchicalLabel { .. }))
    }));
}

/// A child-only join must not make separate parent-side sheet pins into contending drivers.
/// An actual parent-side join of the very same endpoints must still check that table cell.
#[test]
fn child_only_join_does_not_create_parent_sheet_pin_conflict() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let parent = session.project().unwrap().sheet_target();
    apply(&mut session, CREATE_CHILD, json!({"name": "Child", "x_nm": 50_800_000, "y_nm": 0}));
    let child = session.project().unwrap().sheets().nth(1).unwrap().target;
    for (name, y_nm) in [("OUT_A", 0), ("OUT_B", 10_160_000)] {
        apply(&mut session, ADD_LABEL, json!({"sheet": child.id(), "name": name, "direction": "output", "x_nm": 0, "y_nm": y_nm}));
    }
    apply(&mut session, PLACE_SYMBOL, json!({"sheet": child.id(), "definition": "op-amp", "x_nm": 25_400_000, "y_nm": 0}));
    let child_view = session.project().unwrap().for_sheet(child).unwrap();
    let out_a = child_view.hierarchical_labels()[0].id;
    let out_b = child_view.hierarchical_labels()[1].id;
    let driver = WireEndpoint::Terminal(pin_of(&session, child, 0, "OUT"));
    wire_endpoints(&mut session, child, driver, WireEndpoint::Label(out_a));
    wire_endpoints(&mut session, child, driver, WireEndpoint::Label(out_b));

    let parent_a = WireEndpoint::SheetPin(out_a);
    let parent_b = WireEndpoint::SheetPin(out_b);
    let project = session.project().unwrap();
    assert!(project.for_sheet(parent).unwrap().wires().is_empty());
    let flat = project.borrowed_electrical_connectivity();
    let flattened_net = flat.net_index_for_endpoint(driver).unwrap();
    assert_eq!(flat.net_index_for_endpoint(parent_a), Some(flattened_net));
    assert_eq!(flat.net_index_for_endpoint(parent_b), Some(flattened_net));

    let report = project.check_pin_conflicts(session.revision());
    crate::erc::tests::assert_batched_report(&session, &run(project, session.revision()));
    assert_eq!(report.total_findings, 0, "remote-only join must be clean: {:?}", report.findings);

    wire_endpoints(&mut session, parent, parent_a, parent_b);
    let report = session.project().unwrap().check_pin_conflicts(session.revision());
    assert_eq!(report.total_findings, 1);
    let finding = &report.findings[0];
    crate::erc::tests::assert_batched_report(&session, &run(session.project().unwrap(), session.revision()));
    assert_eq!(finding.cell, "interface_output:interface_output");
    assert_eq!(finding.severity, ConflictSeverity::Error);
    assert_eq!(finding.sheet, Some(parent));
    assert_eq!(finding.total_members, 2);
}

/// Separate parent groups share one flattened net and one persistent-ID lookup.
#[test]
fn child_only_join_scans_flattened_anchors_once() {
    const N: usize = 16;
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let parent = session.project().unwrap().sheet_target();
    apply(&mut session, CREATE_CHILD, json!({"name":"Child","x_nm":50_800_000,"y_nm":0}));
    let child = session.project().unwrap().sheets().nth(1).unwrap().target;
    let mut previous = None;
    for i in 0..N {
        let y = i as i64 * 10_160_000;
        apply(&mut session, ADD_LABEL, json!({"sheet":child.id(),"name":format!("P{i}"),"direction":"output","x_nm":0,"y_nm":y}));
        let id = session.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[i].id;
        if let Some(other) = previous.replace(WireEndpoint::Label(id)) {
            wire_endpoints(&mut session, child, other, WireEndpoint::Label(id));
        }
    }
    for i in 0..N {
        let project = session.project().unwrap();
        let port = project.sheet_pins(&project.subsheets[0]).nth(i).unwrap();
        let id = port.label.id;
        let at = port.at;
        apply(&mut session, crate::PLACE_RESISTOR, json!({"sheet":parent.id(),"x_nm":at.x_nm + 25_400_000,"y_nm":at.y_nm}));
        let pin = session.project().unwrap().for_sheet(parent).unwrap().symbols()[i].terminals()[0];
        wire_endpoints(&mut session, parent, WireEndpoint::Terminal(pin), WireEndpoint::SheetPin(id));
    }
    let expected = run(session.project().unwrap(), session.revision());
    assert_eq!(expected.pin_conflict().unwrap().nets_checked, 1);
    cooperative::ANCHOR_VISITS.set(0);
    crate::erc::tests::assert_batched_report(&session, &expected);
    // Each pair of sheet pin and child port shares an anchor; each resistor adds one more.
    assert_eq!(cooperative::ANCHOR_VISITS.get(), 2 * N);
}

/// Load a minimal single-unit symbol with the given `(pin_id, electrical_type)` list into
/// library `"erc-test"` and return its symbol digest for pinned placement.
fn load_typed_symbol(session: &mut Session, id: &str, pins: &[(&str, &str)]) -> String {
    let terminals: Vec<Value> = pins.iter().map(|(pin_id, ty)| json!({"id": pin_id, "electrical_type": ty})).collect();
    let half = (pins.len() / 2) as i64;
    let unit_pins: Vec<Value> =
        pins.iter().enumerate().map(|(idx, (pin_id, _))| json!({"terminal": pin_id, "at_nm": [0, (idx as i64 - half) * 1_270_000]})).collect();
    let min_y = -half * 1_270_000 - 1_270_000;
    let max_y = (pins.len().saturating_sub(1) as i64 - half) * 1_270_000 + 1_270_000;
    let symbol = json!({
        "format": "pcbcraft-symbol/1",
        "id": id,
        "revision": 1,
        "name": id,
        "reference_prefix": "U",
        "default_value": id,
        "terminals": terminals,
        "units": [{
            "id": "main",
            "drawing": [{"type": "rect", "min_nm": [-2_540_000, min_y], "max_nm": [2_540_000, max_y]}],
            "pins": unit_pins,
        }],
    });
    session
        .execute(
            library::sources::LOAD,
            &json!({
                "source": format!("erc-test-{id}"),
                "documents": {
                    "library.json": r#"{"format":"pcbcraft-library/1","id":"erc-test","name":"ERC test symbols","license":"MIT OR Apache-2.0"}"#,
                    format!("symbols/{id}.json"): symbol.to_string(),
                }
            }),
        )
        .unwrap();
    let definition = session.libraries().symbol("erc-test", id, 1).unwrap();
    library::sources::symbol_digest(&definition).unwrap()
}

/// Place one custom symbol previously loaded by `load_typed_symbol`.
fn place_typed_symbol(session: &mut Session, sheet: SheetTarget, id: &str, digest: &str, x_nm: i64, y_nm: i64) -> usize {
    let index = session.project().unwrap().for_sheet(sheet).unwrap().symbols().len();
    apply(
        session,
        PLACE_SYMBOL,
        json!({
            "sheet": sheet.id(),
            "library": "erc-test",
            "definition": id,
            "definition_revision": 1,
            "definition_digest": digest,
            "x_nm": x_nm,
            "y_nm": y_nm,
        }),
    );
    index
}

/// Place a bundled power symbol (`"gnd"`, `"3v3"`, ...) on `sheet`.
fn place_power_symbol(session: &mut Session, sheet: SheetTarget, id: &str, value: &str, x_nm: i64, y_nm: i64) -> usize {
    let index = session.project().unwrap().for_sheet(sheet).unwrap().symbols().len();
    let definition = session.libraries().latest_symbol("power", id).unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();
    apply(
        session,
        PLACE_SYMBOL,
        json!({
            "sheet": sheet.id(),
            "library": "power",
            "definition": id,
            "definition_revision": definition.revision(),
            "definition_digest": digest,
            "value": value,
            "x_nm": x_nm,
            "y_nm": y_nm,
        }),
    );
    index
}

/// Custom tables change finding severities without modifying the project; warnings and errors
/// are counted separately.
#[test]
fn custom_table_overrides_control_severity_and_warning_counts() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();
    let hiz_digest = load_typed_symbol(&mut session, "hiz-driver", &[("HIZ", "tri_state")]);
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": 0, "y_nm": 0}));
    let hiz_idx = place_typed_symbol(&mut session, sheet, "hiz-driver", &hiz_digest, 50_800_000, 0);

    // Output + TriState is a default warning under the #47 conflict table.
    let out_a = pin_of(&session, sheet, 0, "OUT");
    let hiz_b = pin_of(&session, sheet, hiz_idx, "HIZ");
    apply(&mut session, CONNECT_PINS, json!({"from": out_a.inspect(), "to": hiz_b.inspect()}));

    let project = session.project().unwrap();
    let default_report = project.check_pin_conflicts(session.revision());
    assert_eq!(default_report.total_findings, 1);
    assert_eq!(default_report.warning_count, 1);
    assert_eq!(default_report.error_count, 0);
    assert_eq!(default_report.findings[0].cell, "output:tri_state");
    assert_eq!(default_report.findings[0].severity, ConflictSeverity::Warning);

    // Override `output:tri_state` to Error.
    let mut strict = ConflictTable::defaults();
    strict.set(ConnectionKind::Pin(ElectricalType::Output), ConnectionKind::Pin(ElectricalType::TriState), ConflictSeverity::Error);
    let strict_report = project.check_pin_conflicts_with_table(session.revision(), &strict);
    assert_eq!(strict_report.total_findings, 1);
    assert_eq!(strict_report.error_count, 1);
    assert_eq!(strict_report.warning_count, 0);
    assert_eq!(strict_report.findings[0].severity, ConflictSeverity::Error);

    // Override `output:tri_state` to Ok -> suppresses finding completely.
    let mut relaxed = ConflictTable::defaults();
    relaxed.set(ConnectionKind::Pin(ElectricalType::Output), ConnectionKind::Pin(ElectricalType::TriState), ConflictSeverity::Ok);
    let relaxed_report = project.check_pin_conflicts_with_table(session.revision(), &relaxed);
    assert_eq!(relaxed_report.total_findings, 0);
    assert_eq!(relaxed_report.error_count, 0);
    assert_eq!(relaxed_report.warning_count, 0);
}

/// Bundled power symbols (`GND`, `+3V3`, ...) act as net labels rather than `power_in` component
/// pins: tying a `tri_state` pin or `interface_tri_state` sheet pin to a power symbol emits no
/// `power_in:tri_state` warning, while a real component `power_in` pin on the same rail still
/// triggers the warning without power symbols inflating counts or members.
#[test]
fn power_symbols_act_as_net_labels_not_power_in_pins() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let parent = session.project().unwrap().sheet_target();
    let hiz_digest = load_typed_symbol(&mut session, "hiz-part", &[("HIZ", "tri_state")]);

    // 1) Component `tri_state` pin wired to bundled `GND` power symbol -> no conflict.
    let hiz_idx = place_typed_symbol(&mut session, parent, "hiz-part", &hiz_digest, 0, 0);
    let gnd_a = place_power_symbol(&mut session, parent, "gnd", "GND", 25_400_000, 0);
    let hiz_pin = pin_of(&session, parent, hiz_idx, "HIZ");
    let gnd_a_pin = pin_of(&session, parent, gnd_a, "1");
    wire_endpoints(&mut session, parent, WireEndpoint::Terminal(hiz_pin), WireEndpoint::Terminal(gnd_a_pin));

    // 2) Hierarchical `interface_tri_state` sheet pin wired to bundled `+3V3` power symbol -> no conflict.
    apply(&mut session, CREATE_CHILD, json!({"sheet": parent.id(), "name": "BusChild", "x_nm": 101_600_000, "y_nm": 0}));
    let child = session.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut session, ADD_LABEL, json!({"sheet": child.id(), "name": "HIZ_BUS", "direction": "tri_state", "x_nm": 0, "y_nm": 0}));
    let bus_label = session.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    let pwr_3v3 = place_power_symbol(&mut session, parent, "3v3", "+3V3", 76_200_000, 0);
    let pwr_3v3_pin = pin_of(&session, parent, pwr_3v3, "1");
    wire_endpoints(&mut session, parent, WireEndpoint::SheetPin(bus_label), WireEndpoint::Terminal(pwr_3v3_pin));

    let clean = session.project().unwrap().check_pin_conflicts(session.revision());
    assert_eq!(clean.total_findings, 0, "power symbols must not produce power_in:tri_state warnings: {:?}", clean.findings);

    // 3) Connect a real component `power_in` pin (`op-amp` V-) onto `GND` via a second `GND`
    //    power symbol -> `power_in:tri_state` warning with exact count 2 (only the 2 real pins).
    let opamp_idx = session.project().unwrap().for_sheet(parent).unwrap().symbols().len();
    apply(&mut session, PLACE_SYMBOL, json!({"sheet": parent.id(), "definition": "op-amp", "x_nm": 0, "y_nm": 50_800_000}));
    let gnd_b = place_power_symbol(&mut session, parent, "gnd", "GND", 25_400_000, 55_880_000);
    let vneg_pin = pin_of(&session, parent, opamp_idx, "V-");
    let gnd_b_pin = pin_of(&session, parent, gnd_b, "1");
    wire_endpoints(&mut session, parent, WireEndpoint::Terminal(vneg_pin), WireEndpoint::Terminal(gnd_b_pin));

    let report = session.project().unwrap().check_pin_conflicts(session.revision());
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.warning_count, 1);
    assert_eq!(report.error_count, 0);
    let finding = &report.findings[0];
    assert_eq!(finding.cell, "power_in:tri_state");
    assert_eq!(finding.severity, ConflictSeverity::Warning);
    assert_eq!(finding.net, "GND");
    assert_eq!(finding.first_count, 1, "power symbols must not inflate power_in count");
    assert_eq!(finding.second_count, 1);
    assert_eq!(finding.total_members, 2);
    assert_eq!(finding.members.len(), 2);
    for member in &finding.members {
        match &member.endpoint {
            Endpoint::Pin { reference, .. } => assert!(!reference.starts_with("PWR"), "power symbol leaked into members: {reference}"),
            other => panic!("expected component pin endpoint, got {other:?}"),
        }
    }
}

/// The same logical terminal placed across multiple units of one part counts once (no false
/// `output:output` self-conflict) while preserving every unit's navigable appearance.
#[test]
fn multi_unit_shared_terminal_counts_once_and_preserves_appearances() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();

    // Load a two-unit symbol whose shared terminal "3" is an `output` drawn on both unit a and unit b.
    let mut symbol: Value = serde_json::from_str(include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json")).unwrap();
    symbol["terminals"][2]["electrical_type"] = json!("output");
    session
        .execute(
            library::sources::LOAD,
            &json!({
                "source": "erc-multiunit",
                "documents": {
                    "library.json": r#"{"format":"pcbcraft-library/1","id":"units","name":"ERC multi-unit","license":"MIT OR Apache-2.0"}"#,
                    "symbols/dual.json": symbol.to_string(),
                }
            }),
        )
        .unwrap();
    let definition = session.libraries().symbol("units", "dual-amplifier", 1).unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();

    apply(
        &mut session,
        PLACE_SYMBOL,
        json!({"library": "units", "definition": "dual-amplifier", "definition_revision": 1, "definition_digest": digest, "x_nm": 0, "y_nm": 0}),
    );
    let component_id = session.project().unwrap().symbols()[0].component_id();
    let unit_a_symbol_id = session.project().unwrap().symbols()[0].id();
    apply(&mut session, PLACE_UNIT, json!({"component": component_id, "unit": "b", "x_nm": 50_800_000, "y_nm": 0}));
    let unit_b_symbol_id = session.project().unwrap().symbols()[1].id();
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": 25_400_000, "y_nm": -25_400_000}));

    let unit_a_out = pin_of(&session, sheet, 0, "3");
    let unit_b_out = pin_of(&session, sheet, 1, "3");
    let resistor_pin = pin_of(&session, sheet, 2, "1");
    wire_endpoints(&mut session, sheet, WireEndpoint::Terminal(unit_a_out), WireEndpoint::Terminal(unit_b_out));
    wire_endpoints(&mut session, sheet, WireEndpoint::Terminal(unit_a_out), WireEndpoint::Terminal(resistor_pin));

    // Only one logical output + one passive pin share the net -> no `output:output` self-conflict.
    let clean = session.project().unwrap().check_pin_conflicts(session.revision());
    assert_eq!(clean.nets_checked, 1);
    assert_eq!(clean.cell_checks, 1, "only (passive, output) is evaluated, never (output, output)");
    assert_eq!(clean.total_findings, 0, "shared multi-unit terminal must not self-conflict: {:?}", clean.findings);

    // Wire a second part's `output` pin onto the same net -> `output:output` error with count 2
    // (not 3) and both unit appearances retained on the multi-unit part's member.
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": 76_200_000, "y_nm": -50_800_000}));
    let other_out = pin_of(&session, sheet, 3, "OUT");
    wire_endpoints(&mut session, sheet, WireEndpoint::Terminal(unit_b_out), WireEndpoint::Terminal(other_out));

    let report = session.project().unwrap().check_pin_conflicts(session.revision());
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.error_count, 1);
    let finding = &report.findings[0];
    assert_eq!(finding.cell, "output:output");
    assert_eq!(finding.first_count, 2);
    assert_eq!(finding.second_count, 2);
    assert_eq!(finding.total_members, 2);
    assert_eq!(finding.members.len(), 2);

    let multi_unit_member = finding
        .members
        .iter()
        .find_map(|m| match &m.endpoint {
            Endpoint::Pin { part, terminal, appearances, .. } if *part == component_id => Some((terminal.as_str(), appearances)),
            _ => None,
        })
        .expect("multi-unit part must appear in output:output finding");
    assert_eq!(multi_unit_member.0, "3");
    assert_eq!(multi_unit_member.1.len(), 2, "both unit appearances must be preserved");
    let seen_symbols: Vec<&str> = multi_unit_member.1.iter().map(|app| app.symbol.as_str()).collect();
    assert_eq!(seen_symbols, [unit_a_symbol_id.as_str(), unit_b_symbol_id.as_str()]);

    // Measure the actual success frame, not just the conflict list. At the limit both
    // locations survive; one byte below, retain the first and keep the logical counts.
    let result = session.execute(RUN, &json!({})).unwrap();
    assert_eq!(session.execute(REPORT, &json!({})).unwrap(), result);
    let frame = json!({"result": result});
    let limit = serde_json::to_vec(&frame).unwrap().len();
    let mut shared = run(session.project().unwrap(), session.revision());
    crate::erc::budget::fit(&mut shared, limit);
    assert_eq!(json!({"result": crate::erc::budget::current(&shared)}), frame);
    crate::erc::budget::fit(&mut shared, limit - 1);
    let reduced = json!({"result": crate::erc::budget::current(&shared)});
    assert!(serde_json::to_vec(&reduced).unwrap().len() < limit);
    let conflicts = shared.pin_conflict().unwrap();
    assert!(shared.rules[5].truncated && conflicts.truncated);
    assert_eq!((conflicts.total_findings, conflicts.error_count, conflicts.warning_count), (1, 1, 0));
    let compact = &conflicts.findings[0];
    assert_eq!((compact.first_count, compact.second_count, compact.total_members, compact.members.len()), (2, 2, 2, 2));
    for (original, retained) in finding.members.iter().zip(&compact.members) {
        let Endpoint::Pin { appearances, .. } = &original.endpoint else { panic!() };
        let Endpoint::Pin { appearances: kept, .. } = &retained.endpoint else { panic!() };
        assert_eq!(json!(kept), json!(&appearances[..1]));
    }
}

/// Default #47 matrix behaviors: wiring a `no_connect` pin to a `passive` pin or `interface_passive`
/// sheet pin yields an `Error`, while wiring `unspecified` pins yields no pairwise default warning.
#[test]
fn default_matrix_reports_wired_no_connect_error_and_omits_pairwise_unspecified_warnings() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let parent = session.project().unwrap().sheet_target();

    let nc_digest = load_typed_symbol(&mut session, "nc-pin", &[("NC", "no_connect")]);
    let uns_digest = load_typed_symbol(&mut session, "uns-pin", &[("UNS", "unspecified")]);
    let pou_digest = load_typed_symbol(&mut session, "pou-pin", &[("POU", "power_out")]);

    // 1) `no_connect` wired to `passive` resistor pin -> `passive:no_connect` Error.
    let nc_a = place_typed_symbol(&mut session, parent, "nc-pin", &nc_digest, 0, 0);
    let res_idx = session.project().unwrap().for_sheet(parent).unwrap().symbols().len();
    apply(&mut session, PLACE_SYMBOL, json!({"sheet": parent.id(), "definition": "resistor", "x_nm": 25_400_000, "y_nm": 0}));
    let nc_a_pin = pin_of(&session, parent, nc_a, "NC");
    let res_pin = pin_of(&session, parent, res_idx, "1");
    wire_endpoints(&mut session, parent, WireEndpoint::Terminal(nc_a_pin), WireEndpoint::Terminal(res_pin));

    // 2) `no_connect` wired to `interface_passive` sheet pin -> `no_connect:interface_passive` Error.
    let nc_b = place_typed_symbol(&mut session, parent, "nc-pin", &nc_digest, 0, 25_400_000);
    apply(&mut session, CREATE_CHILD, json!({"sheet": parent.id(), "name": "PassiveChild", "x_nm": 50_800_000, "y_nm": 25_400_000}));
    let child = session.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut session, ADD_LABEL, json!({"sheet": child.id(), "name": "PAS_PORT", "direction": "passive", "x_nm": 0, "y_nm": 0}));
    let pas_label = session.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    let nc_b_pin = pin_of(&session, parent, nc_b, "NC");
    wire_endpoints(&mut session, parent, WireEndpoint::Terminal(nc_b_pin), WireEndpoint::SheetPin(pas_label));

    // 3) `unspecified` pins wired to `output`, `power_out`, and another `unspecified` pin -> no pairwise warnings.
    let opamp_idx = session.project().unwrap().for_sheet(parent).unwrap().symbols().len();
    apply(&mut session, PLACE_SYMBOL, json!({"sheet": parent.id(), "definition": "op-amp", "x_nm": 0, "y_nm": 76_200_000}));
    let uns_1 = place_typed_symbol(&mut session, parent, "uns-pin", &uns_digest, 25_400_000, 76_200_000);
    let opamp_out = pin_of(&session, parent, opamp_idx, "OUT");
    let uns_1_pin = pin_of(&session, parent, uns_1, "UNS");
    wire_endpoints(&mut session, parent, WireEndpoint::Terminal(opamp_out), WireEndpoint::Terminal(uns_1_pin));

    let uns_2 = place_typed_symbol(&mut session, parent, "uns-pin", &uns_digest, 0, 101_600_000);
    let pou_idx = place_typed_symbol(&mut session, parent, "pou-pin", &pou_digest, 25_400_000, 101_600_000);
    let uns_2_pin = pin_of(&session, parent, uns_2, "UNS");
    let pou_pin = pin_of(&session, parent, pou_idx, "POU");
    wire_endpoints(&mut session, parent, WireEndpoint::Terminal(uns_2_pin), WireEndpoint::Terminal(pou_pin));

    let uns_3 = place_typed_symbol(&mut session, parent, "uns-pin", &uns_digest, 0, 127_000_000);
    let uns_4 = place_typed_symbol(&mut session, parent, "uns-pin", &uns_digest, 25_400_000, 127_000_000);
    let uns_3_pin = pin_of(&session, parent, uns_3, "UNS");
    let uns_4_pin = pin_of(&session, parent, uns_4, "UNS");
    wire_endpoints(&mut session, parent, WireEndpoint::Terminal(uns_3_pin), WireEndpoint::Terminal(uns_4_pin));

    let report = session.project().unwrap().check_pin_conflicts(session.revision());
    assert_eq!(report.total_findings, 2, "only the two wired no_connect pairings must report findings: {:?}", report.findings);
    assert_eq!(report.error_count, 2);
    assert_eq!(report.warning_count, 0);
    assert!(report.findings.iter().any(|f| f.cell == "passive:no_connect" && f.severity == ConflictSeverity::Error && f.sheet.is_none()));
    assert!(
        report.findings.iter().any(|f| f.cell == "no_connect:interface_passive" && f.severity == ConflictSeverity::Error && f.sheet == Some(parent))
    );
}

/// Exceeding `MAX_FINDINGS` (256) caps detailed findings at `MAX_FINDINGS` while preserving exact
/// `total_findings`, `error_count`, `warning_count` and setting `truncated == true`.
#[test]
fn report_truncates_at_max_findings_with_exact_totals() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();

    // One pin of each of the 11 electrical types on a single net evaluates 11*10/2 = 55 off-diagonal
    // cells, producing 16 default errors + 6 default warnings = 22 findings per net.
    // 12 independent nets => 264 total findings (> MAX_FINDINGS = 256): 192 errors, 72 warnings.
    let all_types_digest = load_typed_symbol(
        &mut session,
        "all-types",
        &[
            ("PAS", "passive"),
            ("IN", "input"),
            ("OUT", "output"),
            ("IO", "bidirectional"),
            ("PIN", "power_in"),
            ("POU", "power_out"),
            ("UNS", "unspecified"),
            ("HIZ", "tri_state"),
            ("OC", "open_collector"),
            ("OE", "open_emitter"),
            ("NC", "no_connect"),
        ],
    );

    const NET_COUNT: usize = 12;
    for index in 0..NET_COUNT {
        let sym_idx = place_typed_symbol(&mut session, sheet, "all-types", &all_types_digest, index as i64 * 25_400_000, 0);
        let terminals = session.project().unwrap().for_sheet(sheet).unwrap().symbols()[sym_idx].terminals();
        assert_eq!(terminals.len(), 11);
        for pair in terminals.windows(2) {
            wire_endpoints(&mut session, sheet, WireEndpoint::Terminal(pair[0]), WireEndpoint::Terminal(pair[1]));
        }
    }

    let erc_report = run(session.project().unwrap(), session.revision());
    let pin_report = erc_report.pin_conflict().unwrap();
    assert_eq!(pin_report.nets_checked, NET_COUNT);
    assert_eq!(pin_report.cell_checks, NET_COUNT * 55);
    assert_eq!(pin_report.findings.len(), MAX_FINDINGS);
    assert_eq!(pin_report.total_findings, NET_COUNT * 22);
    assert_eq!(pin_report.error_count, NET_COUNT * 16);
    assert_eq!(pin_report.warning_count, NET_COUNT * 6);
    assert!(pin_report.truncated);
    assert!(pin_report.findings.iter().all(|f| !f.members_truncated), "truncation must be driven by MAX_FINDINGS, not members");
    assert_eq!(erc_report.rules[5].rule, RULE_ID);
    assert!(erc_report.rules[5].truncated);
    assert_eq!(erc_report.rules[5].total_findings, NET_COUNT * 22);
}

/// A net with more than `MAX_FINDING_MEMBERS` conflicting pins reports exact counts while
/// capping the detailed `members` list and setting `members_truncated` and `report.truncated`.
#[test]
fn large_conflicting_net_keeps_exact_counts_with_bounded_members() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();

    let count = MAX_FINDING_MEMBERS + 6;
    for index in 0..count {
        let row = (index as i64) / 10;
        let col = if row % 2 == 0 { (index as i64) % 10 } else { 9 - ((index as i64) % 10) };
        apply(
            &mut session,
            PLACE_SYMBOL,
            json!({
                "definition": "op-amp",
                "x_nm": col * 25_400_000,
                "y_nm": row * 25_400_000,
            }),
        );
    }

    let outputs: Vec<Terminal> = (0..count).map(|idx| pin_of(&session, sheet, idx, "OUT")).collect();
    for pair in outputs.windows(2) {
        wire_endpoints(&mut session, sheet, WireEndpoint::Terminal(pair[0]), WireEndpoint::Terminal(pair[1]));
    }

    let report = run(session.project().unwrap(), session.revision());
    let pin_report = report.pin_conflict().unwrap();
    assert_eq!(pin_report.nets_checked, 1);
    assert_eq!(pin_report.cell_checks, 1);
    assert_eq!(pin_report.total_findings, 1);
    assert_eq!(pin_report.error_count, 1);
    assert!(pin_report.truncated);
    assert_eq!(report.rules[5].rule, RULE_ID);
    assert!(report.rules[5].truncated);

    let finding = &pin_report.findings[0];
    assert_eq!(finding.cell, "output:output");
    assert_eq!(finding.first_count, count);
    assert_eq!(finding.second_count, count);
    assert_eq!(finding.total_members, count);
    assert_eq!(finding.members.len(), MAX_FINDING_MEMBERS);
    assert!(finding.members_truncated);
}
