#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::{
    DRAW_WIRE, PLACE_SYMBOL, Session, erc,
    hierarchy::{ADD_LABEL, CREATE_CHILD},
    library, net_labels,
    schematic::{GRID_NM as G, Terminal},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Apply a revision-checked command on the session.
fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// A new in-memory project, through the production command path.
fn session() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s
}

/// Place a starter resistor on `sheet` and return its two terminals.
fn resistor(s: &mut Session, sheet: SheetTarget, x_nm: i64, y_nm: i64) -> [Terminal; 2] {
    apply(s, PLACE_SYMBOL, json!({"sheet": sheet.id(), "definition": "resistor", "x_nm": x_nm, "y_nm": y_nm}));
    let terminals = s.project().unwrap().for_sheet(sheet).unwrap().symbols().last().unwrap().terminals();
    [terminals[0], terminals[1]]
}

/// Place a bundled power symbol, such as `3v3` or `5v`, and return its symbol ID and terminal.
fn power(s: &mut Session, sheet: SheetTarget, id: &str, at: Point) -> (String, Terminal) {
    let definition = s.libraries().latest_symbol("power", id).unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();
    apply(
        s,
        PLACE_SYMBOL,
        json!({"sheet": sheet.id(), "library": "power", "definition": id, "definition_revision": definition.revision(),
            "definition_digest": digest, "x_nm": at.x_nm, "y_nm": at.y_nm}),
    );
    let project = s.project().unwrap().for_sheet(sheet).unwrap();
    let symbol = project.symbols().last().unwrap();
    (symbol.id(), symbol.terminals()[0])
}

/// Place a local or global label on a pin and return its object ID.
fn label(s: &mut Session, sheet: SheetTarget, name: &str, style: &str, pin: Terminal) -> String {
    let at = at(s, sheet, pin);
    apply(s, net_labels::ADD, json!({"sheet": sheet.id(), "name": name, "style": style, "x_nm": at.x_nm, "y_nm": at.y_nm}));
    s.project().unwrap().for_sheet(sheet).unwrap().net_labels().last().unwrap().object_id()
}

/// Where a terminal is drawn on its sheet.
fn at(s: &Session, sheet: SheetTarget, terminal: Terminal) -> Point {
    s.project().unwrap().for_sheet(sheet).unwrap().terminal_position(terminal).unwrap()
}

/// Draw one wire between two endpoints, with an elbow when they are not aligned.
fn wire(s: &mut Session, sheet: SheetTarget, from: WireEndpoint, to: WireEndpoint) {
    let view = s.project().unwrap().for_sheet(sheet).unwrap();
    let (a, b) = (view.endpoint_position(from).unwrap(), view.endpoint_position(to).unwrap());
    let bends = if a.x_nm != b.x_nm && a.y_nm != b.y_nm { vec![Point { x_nm: a.x_nm, y_nm: b.y_nm }] } else { vec![] };
    apply(s, DRAW_WIRE, json!({"sheet": sheet.id(), "from": from.inspect(), "to": to.inspect(), "bends": bends, "auto_heal": false}));
}

/// This rule's entry in a full run, which applies the project's waivers.
fn ran(s: &Session) -> erc::Report {
    erc::run(s.project().unwrap(), s.revision())
}

/// Two power symbols with different names wired together give one error that names both and
/// points at both symbols. The run leaves the project unchanged.
#[test]
fn two_power_symbols_wired_together_are_one_error() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let (low, low_pin) = power(&mut s, sheet, "3v3", Point { x_nm: 0, y_nm: 0 });
    let (high, high_pin) = power(&mut s, sheet, "5v", Point { x_nm: 20 * G, y_nm: 0 });
    assert_eq!(check(s.project().unwrap(), s.revision()).total_findings, 0, "separate rails have one name each");
    wire(&mut s, sheet, WireEndpoint::Terminal(low_pin), WireEndpoint::Terminal(high_pin));

    let before = s.snapshot().unwrap();
    let report = check(s.project().unwrap(), s.revision());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!((report.total_findings, report.total_errors, report.truncated), (1, 1, false));
    let finding = &report.findings[0];
    assert_eq!(finding.rule, RULE_ID);
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.names, ["+3V3", "+5V"]);
    assert_eq!(finding.power_names, ["+3V3", "+5V"]);
    assert!(finding.key.starts_with("multiple_net_names/"), "{}", finding.key);
    let anchors: Vec<_> = finding.anchors.iter().map(|anchor| (anchor.kind, anchor.name.as_str(), anchor.object.as_str(), anchor.sheet)).collect();
    assert_eq!(anchors, [(AnchorKind::Power, "+3V3", low.as_str(), sheet), (AnchorKind::Power, "+5V", high.as_str(), sheet)]);
    assert_eq!((finding.total_anchors, finding.anchors_truncated), (2, false));

    let run = ran(&s);
    let entry = run.rules.iter().find(|rule| rule.rule == RULE_ID).unwrap();
    assert_eq!((entry.total_findings, entry.result.total_errors()), (1, 1));
    assert_eq!(serde_json::to_vec(&run).unwrap(), serde_json::to_vec(&ran(&s)).unwrap(), "runs are deterministic");
}

/// A local and a global label with the same name are one name. A second name on the wire is a
/// warning, since no two power names meet.
#[test]
fn two_local_labels_on_one_wire_are_a_warning() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let [_, left] = resistor(&mut s, sheet, 0, 0);
    let [right, _] = resistor(&mut s, sheet, 20 * G, 0);
    wire(&mut s, sheet, WireEndpoint::Terminal(left), WireEndpoint::Terminal(right));
    let first = label(&mut s, sheet, "SIG_A", "local", left);
    label(&mut s, sheet, "SIG_A", "global", right);
    assert_eq!(check(s.project().unwrap(), s.revision()).total_findings, 0, "one name, spelled by two labels");

    let second = label(&mut s, sheet, "SIG_B", "local", right);
    let report = check(s.project().unwrap(), s.revision());
    assert_eq!((report.total_findings, report.total_errors), (1, 0));
    let finding = &report.findings[0];
    assert_eq!(finding.severity, "warning");
    assert_eq!(finding.names, ["SIG_A", "SIG_B"]);
    assert!(finding.power_names.is_empty());
    assert_eq!(finding.total_anchors, 3);
    // Anchors of one name on one sheet list global labels before local ones.
    assert_eq!(finding.anchors[0].kind, AnchorKind::GlobalLabel);
    assert_eq!((finding.anchors[1].kind, finding.anchors[1].object.as_str()), (AnchorKind::LocalLabel, first.as_str()));
    assert_eq!((finding.anchors[2].kind, finding.anchors[2].object.as_str()), (AnchorKind::LocalLabel, second.as_str()));
}

/// A net that only changes its name across a hierarchical connection is clean: a local label in the
/// parent and another in the child each name the net on their own sheet only. Power names still
/// conflict across the hierarchy, together with the local labels their own sheet wires to them.
#[test]
fn hierarchical_connection_under_another_name_is_clean_but_power_names_still_meet() {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    // The parent's right pin and the child's left pin face the sheet pin and the port.
    let [_, outer] = resistor(&mut s, parent, 0, 0);
    apply(&mut s, CREATE_CHILD, json!({"sheet": parent.id(), "name": "Child", "x_nm": 38_100_000, "y_nm": 0}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, ADD_LABEL, json!({"sheet": child.id(), "name": "SIG", "direction": "input", "x_nm": 0, "y_nm": 0}));
    let port = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    wire(&mut s, parent, WireEndpoint::Terminal(outer), WireEndpoint::SheetPin(port));
    let [inner, _] = resistor(&mut s, child, 25_400_000, 0);
    wire(&mut s, child, WireEndpoint::Label(port), WireEndpoint::Terminal(inner));
    label(&mut s, parent, "PARENT_SIG", "local", outer);
    label(&mut s, child, "CHILD_SIG", "local", inner);

    let project = s.project().unwrap();
    let graph = project.borrowed_electrical_connectivity();
    let net = graph.net_index_for(outer).unwrap();
    assert_eq!(graph.net_index_for(inner), Some(net), "the hierarchy joins both resistors");
    assert_eq!(graph.net_names(net), ["CHILD_SIG", "PARENT_SIG", "SIG"]);
    assert_eq!(check(project, s.revision()).total_findings, 0, "hierarchical renaming is not a conflict");

    let (outer_at, inner_at) = (at(&s, parent, outer), at(&s, child, inner));
    power(&mut s, parent, "5v", outer_at);
    power(&mut s, child, "12v", inner_at);
    let report = check(s.project().unwrap(), s.revision());
    assert_eq!((report.total_findings, report.total_errors), (1, 1));
    let finding = &report.findings[0];
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.power_names, ["+12V", "+5V"]);
    assert_eq!(finding.names, ["+12V", "+5V", "CHILD_SIG", "PARENT_SIG"], "the hierarchical label is not a name");
    let sheets: Vec<_> = finding.anchors.iter().map(|anchor| (anchor.name.as_str(), anchor.sheet)).collect();
    assert_eq!(sheets, [("+12V", child), ("+5V", parent), ("CHILD_SIG", child), ("PARENT_SIG", parent)]);
}

/// A waiver accepts the finding while its names stay the same, even when other parts change, and
/// goes stale when a third name joins the net.
#[test]
fn waiver_holds_until_another_name_joins_the_net() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let [_, left] = resistor(&mut s, sheet, 0, 0);
    let [right, _] = resistor(&mut s, sheet, 20 * G, 0);
    wire(&mut s, sheet, WireEndpoint::Terminal(left), WireEndpoint::Terminal(right));
    label(&mut s, sheet, "SIG_A", "local", left);
    label(&mut s, sheet, "SIG_B", "local", right);
    let key = ran(&s).multiple_net_names().unwrap().findings[0].key.clone();
    apply(&mut s, erc::waivers::WAIVE, json!({"finding": {"key": key}, "reason": "Renamed on purpose"}));

    let waived = ran(&s);
    assert_eq!(waived.multiple_net_names().unwrap().total_findings, 0);
    assert!(waived.stale_waivers.is_empty());
    assert!(matches!(&waived.waived[..], [entry] if matches!(&entry.finding, erc::waivers::Finding::MultipleNetNames(found) if found.key == key)));

    resistor(&mut s, sheet, 0, 20 * G);
    let unrelated = ran(&s);
    assert_eq!((unrelated.multiple_net_names().unwrap().total_findings, unrelated.waived.len()), (0, 1));
    assert!(unrelated.stale_waivers.is_empty());

    label(&mut s, sheet, "SIG_C", "local", right);
    let changed = ran(&s);
    let report = changed.multiple_net_names().unwrap();
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.findings[0].names, ["SIG_A", "SIG_B", "SIG_C"]);
    assert!(changed.waived.is_empty());
    assert_eq!(changed.stale_waivers.len(), 1);
    assert_eq!(changed.stale_waivers[0].status, erc::waivers::Stale::Changed);
    assert_eq!(check(s.project().unwrap(), s.revision()).total_findings, 1, "the rule alone ignores waivers");
}

/// A waived conflict goes stale when a name that does not itself conflict joins the net through
/// the hierarchy, although the listed conflicting names stay the same.
#[test]
fn waiver_goes_stale_when_a_non_conflicting_name_joins_the_net() {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    let [_, outer] = resistor(&mut s, parent, 0, 0);
    apply(&mut s, CREATE_CHILD, json!({"sheet": parent.id(), "name": "Child", "x_nm": 38_100_000, "y_nm": 0}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, ADD_LABEL, json!({"sheet": child.id(), "name": "SIG", "direction": "input", "x_nm": 0, "y_nm": 0}));
    let port = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    wire(&mut s, parent, WireEndpoint::Terminal(outer), WireEndpoint::SheetPin(port));
    let [inner, _] = resistor(&mut s, child, 25_400_000, 0);
    wire(&mut s, child, WireEndpoint::Label(port), WireEndpoint::Terminal(inner));
    label(&mut s, parent, "PARENT_A", "local", outer);
    label(&mut s, parent, "PARENT_B", "local", outer);
    let key = ran(&s).multiple_net_names().unwrap().findings[0].key.clone();
    apply(&mut s, erc::waivers::WAIVE, json!({"finding": {"key": key}, "reason": "Renamed on purpose"}));
    assert!(ran(&s).stale_waivers.is_empty());

    label(&mut s, child, "CHILD_SIG", "local", inner);
    let changed = ran(&s);
    let report = changed.multiple_net_names().unwrap();
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.findings[0].names, ["PARENT_A", "PARENT_B"], "the child name does not conflict");
    assert_eq!(changed.stale_waivers.len(), 1);
    assert_eq!(changed.stale_waivers[0].status, erc::waivers::Stale::Changed);
}

/// Two local labels (`SDA` and `I2C_DATA`) on one wire produce one warning listing both names,
/// both positions, the resolved display name `I2C_DATA`, and the resolution rule.
#[test]
fn sda_and_i2c_data_report_resolved_name_and_resolution_rule() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let [_, left] = resistor(&mut s, sheet, 0, 0);
    let [right, _] = resistor(&mut s, sheet, 20 * G, 0);
    wire(&mut s, sheet, WireEndpoint::Terminal(left), WireEndpoint::Terminal(right));
    let left_at = at(&s, sheet, left);
    let right_at = at(&s, sheet, right);
    let sda = label(&mut s, sheet, "SDA", "local", left);
    let i2c = label(&mut s, sheet, "I2C_DATA", "local", right);

    let before = s.snapshot().unwrap();
    let report = check(s.project().unwrap(), s.revision());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!((report.total_findings, report.total_errors), (1, 0));
    let finding = &report.findings[0];
    assert_eq!(finding.rule, RULE_ID);
    assert_eq!(finding.severity, "warning");
    assert_eq!(finding.net_name, "I2C_DATA");
    assert_eq!(finding.resolution, RESOLUTION_RULE);
    assert_eq!(finding.names, ["I2C_DATA", "SDA"]);
    assert!(finding.power_names.is_empty());
    let anchors: Vec<_> = finding.anchors.iter().map(|anchor| (anchor.kind, anchor.name.as_str(), anchor.object.as_str(), anchor.at)).collect();
    assert_eq!(anchors, [(AnchorKind::LocalLabel, "I2C_DATA", i2c.as_str(), right_at), (AnchorKind::LocalLabel, "SDA", sda.as_str(), left_at)]);
}

/// When two sheets resolve to the same primary alias (`BUS`), `resolution` still names the primary
/// alias selection rule (`bytewise_smallest_name`) and `net_name` shows the qualified display name.
#[test]
fn same_primary_name_on_two_sheets_qualifies_display_name_after_resolution() {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, CREATE_CHILD, json!({"sheet": parent.id(), "name": "Child", "x_nm": 0, "y_nm": 30 * G}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;

    let [_, main_left] = resistor(&mut s, parent, 0, 0);
    let [main_right, _] = resistor(&mut s, parent, 20 * G, 0);
    wire(&mut s, parent, WireEndpoint::Terminal(main_left), WireEndpoint::Terminal(main_right));
    label(&mut s, parent, "BUS", "local", main_left);
    label(&mut s, parent, "Z_BUS", "local", main_right);

    let [_, child_left] = resistor(&mut s, child, 0, 0);
    let [child_right, _] = resistor(&mut s, child, 20 * G, 0);
    wire(&mut s, child, WireEndpoint::Terminal(child_left), WireEndpoint::Terminal(child_right));
    label(&mut s, child, "BUS", "local", child_left);
    label(&mut s, child, "Y_BUS", "local", child_right);

    let report = check(s.project().unwrap(), s.revision());
    assert_eq!((report.total_findings, report.total_errors), (2, 0));
    assert_eq!(report.findings[0].names, ["BUS", "Y_BUS"]);
    assert_eq!(report.findings[0].net_name, "Main/Child::BUS");
    assert_eq!(report.findings[0].resolution, RESOLUTION_RULE);
    assert_eq!(report.findings[1].names, ["BUS", "Z_BUS"]);
    assert_eq!(report.findings[1].net_name, "Main::BUS");
    assert_eq!(report.findings[1].resolution, RESOLUTION_RULE);
}

/// The report lists errors before warnings, so truncating its detail list keeps errors whose
/// names sort late.
#[test]
fn errors_come_first_in_the_report_order() {
    let finding = |severity: &'static str, name: &str| Finding {
        key: format!("{RULE_ID}/{name}"),
        rule: RULE_ID,
        severity,
        net_id: None,
        net_name: name.to_owned(),
        resolution: RESOLUTION_RULE,
        names: vec![name.to_owned()],
        power_names: Vec::new(),
        anchors: Vec::new(),
        total_anchors: 0,
        anchors_truncated: false,
        all_names: vec![name.to_owned()],
    };
    let mut findings = [finding("warning", "A"), finding("error", "Z"), finding("warning", "B")];
    findings.sort_by(report_order);
    let order: Vec<_> = findings.iter().map(|finding| finding.names[0].as_str()).collect();
    assert_eq!(order, ["Z", "A", "B"]);
}

/// The bundled example projects give their nets one name each.
#[test]
fn example_projects_have_no_findings() {
    for bytes in [
        &include_bytes!("../../../../../examples/dual-led.pc")[..],
        &include_bytes!("../../../../../examples/sensor-node.pc")[..],
        &include_bytes!("../../../../../examples/stm32-led-controller.pc")[..],
        &include_bytes!("../../../../../examples/track-group-spacing.pc")[..],
    ] {
        let project = crate::persistence::decode_packed(bytes).unwrap().project;
        let report = check(&project, 0);
        assert_eq!(report.total_findings, 0, "{:?}", report.findings);
    }
}
