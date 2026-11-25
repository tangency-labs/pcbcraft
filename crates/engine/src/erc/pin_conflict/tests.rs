#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::erc::{REPORT, RUN, run};
use crate::hierarchy::{ADD_LABEL, CREATE_CHILD};
use crate::persistence::encode_documents;
use crate::schematic::{ElectricalType, Point, Terminal};
use crate::{CONNECT_PINS, DRAW_WIRE, PLACE_SYMBOL, Session, SheetTarget, WireEndpoint};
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

    // Place one op-amp (for its Output pin) and 125 4-pin headers (125 * 4 = 500 Passive pins).
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": -25_400_000, "y_nm": 0}));
    for index in 0..125_i64 {
        let col = index % 10;
        let row = index / 10;
        apply(
            &mut session,
            PLACE_SYMBOL,
            json!({
                "definition": "header-4",
                "x_nm": col * 25_400_000,
                "y_nm": row * 25_400_000,
            }),
        );
    }

    let mut chain = Vec::with_capacity(501);
    chain.push(pin_of(&session, sheet, 0, "OUT"));
    for symbol_index in 1..=125 {
        let terminals = session.project().unwrap().symbols()[symbol_index].terminals();
        assert_eq!(terminals.len(), 4);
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
    assert_eq!(report.total_findings, 0, "remote-only join must be clean: {:?}", report.findings);

    wire_endpoints(&mut session, parent, parent_a, parent_b);
    let report = session.project().unwrap().check_pin_conflicts(session.revision());
    assert_eq!(report.total_findings, 1);
    let finding = &report.findings[0];
    assert_eq!(finding.cell, "interface_output:interface_output");
    assert_eq!(finding.severity, ConflictSeverity::Error);
    assert_eq!(finding.sheet, Some(parent));
    assert_eq!(finding.total_members, 2);
}

/// Custom tables change finding severities without modifying the project; warnings and errors
/// are counted separately.
#[test]
fn custom_table_overrides_control_severity_and_warning_counts() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": 0, "y_nm": 0}));
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": 50_800_000, "y_nm": 0}));

    // Output + PowerIn is a default warning; Output + Output is a default error.
    let out_a = pin_of(&session, sheet, 0, "OUT");
    let vpos_b = pin_of(&session, sheet, 1, "V+");
    apply(&mut session, CONNECT_PINS, json!({"from": out_a.inspect(), "to": vpos_b.inspect()}));

    let project = session.project().unwrap();
    let default_report = project.check_pin_conflicts(session.revision());
    assert_eq!(default_report.total_findings, 1);
    assert_eq!(default_report.warning_count, 1);
    assert_eq!(default_report.error_count, 0);
    assert_eq!(default_report.findings[0].cell, "output:power_in");
    assert_eq!(default_report.findings[0].severity, ConflictSeverity::Warning);

    // Override `output:power_in` to Error.
    let mut strict = ConflictTable::defaults();
    strict.set(ConnectionKind::Pin(ElectricalType::Output), ConnectionKind::Pin(ElectricalType::PowerIn), ConflictSeverity::Error);
    let strict_report = project.check_pin_conflicts_with_table(session.revision(), &strict);
    assert_eq!(strict_report.total_findings, 1);
    assert_eq!(strict_report.error_count, 1);
    assert_eq!(strict_report.warning_count, 0);
    assert_eq!(strict_report.findings[0].severity, ConflictSeverity::Error);

    // Override `output:power_in` to Ok -> suppresses finding completely.
    let mut relaxed = ConflictTable::defaults();
    relaxed.set(ConnectionKind::Pin(ElectricalType::Output), ConnectionKind::Pin(ElectricalType::PowerIn), ConflictSeverity::Ok);
    let relaxed_report = project.check_pin_conflicts_with_table(session.revision(), &relaxed);
    assert_eq!(relaxed_report.total_findings, 0);
    assert_eq!(relaxed_report.error_count, 0);
    assert_eq!(relaxed_report.warning_count, 0);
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
        let col = (index as i64) % 10;
        let row = (index as i64) / 10;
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
    assert!(report.rules[1].truncated);

    let finding = &pin_report.findings[0];
    assert_eq!(finding.cell, "output:output");
    assert_eq!(finding.first_count, count);
    assert_eq!(finding.second_count, count);
    assert_eq!(finding.total_members, count);
    assert_eq!(finding.members.len(), MAX_FINDING_MEMBERS);
    assert!(finding.members_truncated);
}
