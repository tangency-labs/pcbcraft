use super::*;
use crate::{
    DRAW_WIRE, PLACE_SYMBOL, PLACE_UNIT, Session, erc,
    hierarchy::{ADD_LABEL, CREATE_CHILD},
    net_labels,
    schematic::ElectricalType,
    sheets,
};
use serde_json::{Value, json};

fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// A project with a Main sheet, a child sheet Power under it, and the two-unit amplifier loaded.
/// Pin 1 of the amplifier is an output, pin 2 an input; `retype` changes a terminal's type.
fn hierarchy(retype: &[(&str, &str)]) -> (Session, SheetTarget, SheetTarget) {
    let mut symbol: Value = serde_json::from_str(include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json")).unwrap();
    for terminal in symbol["terminals"].as_array_mut().unwrap() {
        if let Some((_, kind)) = retype.iter().find(|(id, _)| terminal["id"] == *id) {
            terminal["electrical_type"] = json!(kind);
        }
    }
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        crate::library::sources::LOAD,
        &json!({"source":"erc-boundary","documents":{
            "library.json":include_str!("../../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":symbol.to_string(),
        }}),
    )
    .unwrap();
    let main = s.project().unwrap().sheet_target();
    let child = create_child(&mut s, main, "Power", 50_800_000, 0);
    (s, main, child)
}

fn create_child(s: &mut Session, parent: SheetTarget, name: &str, x_nm: i64, y_nm: i64) -> SheetTarget {
    apply(s, CREATE_CHILD, json!({"sheet": parent.id(), "name": name, "x_nm": x_nm, "y_nm": y_nm}));
    s.project().unwrap().sheets().find(|sheet| sheet.name == name).unwrap().target
}

/// Place unit a of a new amplifier on `sheet` and return its symbol ordinal.
fn place(s: &mut Session, sheet: SheetTarget, x_nm: i64) -> u64 {
    let definition = s.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    apply(
        s,
        PLACE_SYMBOL,
        json!({"sheet":sheet.id(),"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"unit":"a","x_nm":x_nm,"y_nm":-25_400_000}),
    );
    s.project().unwrap().for_sheet(sheet).unwrap().symbols().last().unwrap().ordinal
}

/// Resolve the schematic position of a hierarchical `label` or `sheet_pin` endpoint JSON object.
///
/// Panics if `endpoint` does not name a `label-<id>` hierarchical label or sheet pin on `sheet`.
fn endpoint_position(s: &Session, sheet: SheetTarget, endpoint: &Value) -> Point {
    let project = s.project().unwrap().for_sheet(sheet).unwrap();
    if let Some(id) = endpoint["label"].as_str().and_then(|v| v.strip_prefix("label-")).and_then(|n| n.parse::<u64>().ok()) {
        project.hierarchical_labels().iter().find(|l| l.id == id).unwrap().at
    } else if let Some(id) = endpoint["sheet_pin"].as_str().and_then(|v| v.strip_prefix("label-")).and_then(|n| n.parse::<u64>().ok()) {
        project.sheet_symbols().iter().flat_map(|b| project.sheet_pins(b)).find(|p| p.label.id == id).unwrap().at
    } else {
        panic!("unexpected hierarchy endpoint {endpoint}");
    }
}

/// Draw a wire from `from` to `to`, inserting one orthogonal corner bend when both coordinates differ.
fn wire_orthogonal(s: &mut Session, sheet: SheetTarget, from: Value, from_at: Point, to: Value, to_at: Point) {
    let mut bends = Vec::new();
    if from_at.x_nm != to_at.x_nm && from_at.y_nm != to_at.y_nm {
        bends.push(json!({"x_nm": from_at.x_nm, "y_nm": to_at.y_nm}));
    }
    apply(s, DRAW_WIRE, json!({"sheet":sheet.id(),"from":from,"to":to,"bends":bends}));
}

/// Wire pin `number` of a placed symbol to a hierarchy endpoint such as `{"label":"label-3"}`.
fn wire(s: &mut Session, sheet: SheetTarget, symbol: u64, number: &str, to: Value) -> Terminal {
    let (terminal, from_at, to_at) = {
        let project = s.project().unwrap().for_sheet(sheet).unwrap();
        let placed = project.symbols().iter().find(|placed| placed.ordinal == symbol).unwrap();
        let terminal = placed.terminals().into_iter().find(|terminal| terminal.number() == number).unwrap();
        let from_at = project.terminal_position(terminal).unwrap();
        (terminal, from_at, endpoint_position(s, sheet, &to))
    };
    wire_orthogonal(s, sheet, terminal.inspect(), from_at, to, to_at);
    terminal
}

/// Wire two hierarchy endpoints on `sheet` orthogonally.
fn wire_hierarchy(s: &mut Session, sheet: SheetTarget, from: Value, to: Value) {
    let from_at = endpoint_position(s, sheet, &from);
    let to_at = endpoint_position(s, sheet, &to);
    wire_orthogonal(s, sheet, from, from_at, to, to_at);
}

fn add_label(s: &mut Session, child: SheetTarget, name: &str, direction: &str, y_nm: i64) -> u64 {
    apply(s, ADD_LABEL, json!({"sheet": child.id(), "name": name, "direction": direction, "x_nm": 2_540_000, "y_nm": y_nm}));
    s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels().iter().find(|label| label.name == name).unwrap().id
}

fn place_net_label(s: &mut Session, sheet: SheetTarget, name: &str, style: &str, at: Point) {
    apply(s, net_labels::ADD, json!({"sheet": sheet.id(), "name": name, "style": style, "x_nm": at.x_nm, "y_nm": at.y_nm}));
}

fn pin_position(s: &Session, sheet: SheetTarget, symbol: u64, number: &str) -> Point {
    let project = s.project().unwrap().for_sheet(sheet).unwrap();
    let placed = project.symbols().iter().find(|placed| placed.ordinal == symbol).unwrap();
    let terminal = placed.terminals().into_iter().find(|terminal| terminal.number() == number).unwrap();
    project.terminal_position(terminal).unwrap()
}

/// The parent's output drives an input sheet pin (allowed), but on the child sheet the input
/// label feeds a net whose only pin is another output: the label drives like an output, so the
/// `output:interface_output` cell makes one error naming the pin, the label and the child path.
/// Changing that cell to `ok` clears it; the run itself is read-only.
#[test]
fn input_label_feeding_only_an_output_is_one_error_and_an_ok_cell_clears_it() {
    let (mut s, main, child) = hierarchy(&[]);
    let label = add_label(&mut s, child, "SIG", "input", 0);
    let driver = place(&mut s, main, 0);
    wire(&mut s, main, driver, "1", json!({"sheet_pin": format!("label-{label}")}));
    let inner = place(&mut s, child, 25_400_000);
    let pin = wire(&mut s, child, inner, "1", json!({"label": format!("label-{label}")}));
    let inner_part = s.project().unwrap().for_sheet(child).unwrap().symbols().iter().find(|placed| placed.ordinal == inner).unwrap().component_id();

    let revision = s.revision();
    let ran = s.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(s.revision(), revision, "running ERC is read-only");
    let (report, _) = s.erc_report().unwrap();
    let boundary = report.boundary_direction().unwrap();
    assert_eq!(boundary.total_findings, 1, "{boundary:?}");
    assert!(!boundary.truncated);
    let finding = &boundary.findings[0];
    assert_eq!(finding.rule, BOUNDARY_DIRECTION_CONFLICT);
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.name, "SIG");
    assert_eq!(finding.direction, Direction::Input);
    assert_eq!(finding.path, "Main/Power");
    assert_eq!(finding.side, Side::Child);
    assert_eq!(finding.cell, "output:interface_output");
    assert_eq!(finding.interface_kind, ConnectionKind::Interface(Direction::Output));
    assert_eq!(finding.pin_kind, ConnectionKind::Pin(ElectricalType::Output));
    assert_eq!(finding.part, inner_part);
    assert_eq!(finding.terminal, "1");
    assert_eq!(finding.key, format!("boundary_direction_conflict/{}/label-{label}/child/{inner_part}/1", child.id()));
    let project = s.project().unwrap();
    assert_eq!(finding.pin, Appearance { sheet: child, at: project.for_sheet(child).unwrap().terminal_position(pin).unwrap() });
    let at = project.for_sheet(child).unwrap().hierarchical_labels().iter().find(|l| l.id == label).unwrap().at;
    assert_eq!(finding.boundary, Appearance { sheet: child, at });
    assert_eq!(
        ran["erc_report"]["rules"].as_array().unwrap().iter().find(|rule| rule["rule"] == erc::BOUNDARY_DIRECTION.id).unwrap()["total_findings"],
        1
    );

    let mut table = ConflictTable::defaults();
    table.set(ConnectionKind::Pin(ElectricalType::Output), ConnectionKind::Interface(Direction::Output), ConflictSeverity::Ok);
    assert_eq!(check_with(project, revision, &table).total_findings, 0, "an ok cell clears the finding");
    let mut table = ConflictTable::defaults();
    table.set(ConnectionKind::Pin(ElectricalType::Output), ConnectionKind::Interface(Direction::Output), ConflictSeverity::Warning);
    let warned = check_with(project, revision, &table);
    assert_eq!((warned.total_findings, warned.total_errors), (1, 0));
    assert_eq!(warned.findings[0].severity, "warning");
}

/// An output label is a driver seen from the parent: a parent output on that sheet pin is one
/// parent-side error, while the child's input behind the label is allowed. Input pins on both
/// sides of an input boundary produce no boundary-direction conflict.
#[test]
fn output_sheet_pin_against_a_parent_output_is_a_parent_side_error() {
    let (mut s, main, child) = hierarchy(&[]);
    let label = add_label(&mut s, child, "OUT", "output", 0);
    let driver = place(&mut s, main, 0);
    wire(&mut s, main, driver, "1", json!({"sheet_pin": format!("label-{label}")}));
    let inner = place(&mut s, child, 25_400_000);
    wire(&mut s, child, inner, "2", json!({"label": format!("label-{label}")}));
    let report = check(s.project().unwrap(), s.revision());
    assert_eq!(report.total_findings, 1, "{report:?}");
    let finding = &report.findings[0];
    assert_eq!(finding.side, Side::Parent);
    assert_eq!(finding.cell, "output:interface_output");
    assert_eq!(finding.boundary.sheet, main);
    assert_eq!(finding.pin.sheet, main);

    let (mut s, main, child) = hierarchy(&[]);
    let label = add_label(&mut s, child, "IN", "input", 0);
    let reader = place(&mut s, main, 0);
    wire(&mut s, main, reader, "2", json!({"sheet_pin": format!("label-{label}")}));
    let inner = place(&mut s, child, 25_400_000);
    wire(&mut s, child, inner, "2", json!({"label": format!("label-{label}")}));
    assert_eq!(check(s.project().unwrap(), s.revision()).total_findings, 0);
}

/// A warning cell gives a warning: a tri-state child pin behind an input label meets
/// `tri_state:interface_output`. The unused SPARE boundary and a flat project add no boundary findings.
#[test]
fn warning_cells_report_warnings_and_unwired_boundaries_are_clean() {
    let (mut s, _, child) = hierarchy(&[("1", "tri_state")]);
    let label = add_label(&mut s, child, "BUS", "input", 0);
    add_label(&mut s, child, "SPARE", "output", 2_540_000);
    let inner = place(&mut s, child, 25_400_000);
    wire(&mut s, child, inner, "1", json!({"label": format!("label-{label}")}));
    let report = check(s.project().unwrap(), s.revision());
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.findings[0].severity, "warning");
    assert_eq!(report.findings[0].cell, "tri_state:interface_output");

    let mut flat = Session::default();
    flat.apply("project.new", &json!({})).unwrap();
    let report = check(flat.project().unwrap(), flat.revision());
    assert_eq!((report.total_findings, report.truncated), (0, false));
}

/// Cutting only the boundary being checked preserves paths through other sheet boundaries:
/// pass-through intermediate sheets and sibling child sheets wired directly on a parent still
/// reach the conflicting component pins on the other sheets.
#[test]
fn single_boundary_cut_reaches_pins_through_other_sheet_boundaries() {
    // 3-level pass-through: Main (output U1.1) -> Mid (Input SIG wired to Leaf Output LEAF_OUT) -> Leaf (input U2.2).
    // Cutting only Main/Mid/Leaf's LEAF_OUT boundary still reaches U1.1 on Main through Mid.
    let (mut s, main, mid) = hierarchy(&[]);
    let leaf = create_child(&mut s, mid, "Leaf", 50_800_000, 0);
    let mid_in = add_label(&mut s, mid, "SIG", "input", 0);
    let leaf_out = add_label(&mut s, leaf, "LEAF_OUT", "output", 0);
    let main_driver = place(&mut s, main, 0);
    wire(&mut s, main, main_driver, "1", json!({"sheet_pin": format!("label-{mid_in}")}));
    wire_hierarchy(&mut s, mid, json!({"label": format!("label-{mid_in}")}), json!({"sheet_pin": format!("label-{leaf_out}")}));
    let leaf_reader = place(&mut s, leaf, 25_400_000);
    wire(&mut s, leaf, leaf_reader, "2", json!({"label": format!("label-{leaf_out}")}));

    let report = check(s.project().unwrap(), s.revision());
    assert_eq!(report.total_findings, 1, "{report:?}");
    let finding = &report.findings[0];
    assert_eq!(finding.path, "Main/Power/Leaf");
    assert_eq!(finding.name, "LEAF_OUT");
    assert_eq!(finding.side, Side::Parent);
    assert_eq!(finding.cell, "output:interface_output");
    assert_eq!(finding.boundary.sheet, mid);
    assert_eq!(finding.pin.sheet, main);

    // Reverse pass-through: Leaf has an output wired to Input LEAF_IN, passed through Mid's Input SIG.
    // Both Main/Power and Main/Power/Leaf see Leaf's output on their child side.
    let (mut s, main, mid) = hierarchy(&[]);
    let leaf = create_child(&mut s, mid, "Leaf", 50_800_000, 0);
    let mid_in = add_label(&mut s, mid, "SIG", "input", 0);
    let leaf_in = add_label(&mut s, leaf, "LEAF_IN", "input", 0);
    let main_driver = place(&mut s, main, 0);
    wire(&mut s, main, main_driver, "1", json!({"sheet_pin": format!("label-{mid_in}")}));
    wire_hierarchy(&mut s, mid, json!({"label": format!("label-{mid_in}")}), json!({"sheet_pin": format!("label-{leaf_in}")}));
    let leaf_driver = place(&mut s, leaf, 25_400_000);
    wire(&mut s, leaf, leaf_driver, "1", json!({"label": format!("label-{leaf_in}")}));

    let report = check(s.project().unwrap(), s.revision());
    assert_eq!(report.total_findings, 2, "{report:?}");
    assert_eq!(report.findings[0].path, "Main/Power");
    assert_eq!(report.findings[0].side, Side::Child);
    assert_eq!(report.findings[0].boundary.sheet, mid);
    assert_eq!(report.findings[0].pin.sheet, leaf);
    assert_eq!(report.findings[1].path, "Main/Power/Leaf");
    assert_eq!(report.findings[1].side, Side::Child);
    assert_eq!(report.findings[1].boundary.sheet, leaf);
    assert_eq!(report.findings[1].pin.sheet, leaf);

    // Sibling child sheets wired directly on Main with no local component pins on Main.
    let (mut s, main, left) = hierarchy(&[]);
    let right = create_child(&mut s, main, "Right", 50_800_000, 50_800_000);
    let left_out = add_label(&mut s, left, "L_OUT", "output", 0);
    let right_out = add_label(&mut s, right, "R_OUT", "output", 0);
    wire_hierarchy(&mut s, main, json!({"sheet_pin": format!("label-{left_out}")}), json!({"sheet_pin": format!("label-{right_out}")}));
    let left_drv = place(&mut s, left, 25_400_000);
    wire(&mut s, left, left_drv, "1", json!({"label": format!("label-{left_out}")}));
    let right_drv = place(&mut s, right, 25_400_000);
    wire(&mut s, right, right_drv, "1", json!({"label": format!("label-{right_out}")}));

    let report = check(s.project().unwrap(), s.revision());
    assert_eq!(report.total_findings, 2, "{report:?}");
    assert_eq!((report.findings[0].path.as_str(), report.findings[0].side, report.findings[0].pin.sheet), ("Main/Power", Side::Parent, right));
    assert_eq!((report.findings[1].path.as_str(), report.findings[1].side, report.findings[1].pin.sheet), ("Main/Right", Side::Parent, left));
}

/// Net labels and globals carry pins to a boundary side, while cutting a single bridge boundary
/// keeps the parent's driver isolated from the child side unless another path joins them.
#[test]
fn net_labels_and_globals_reach_pins_while_single_cut_isolates_sides() {
    let (mut s, main, child) = hierarchy(&[]);
    let extra = create_child(&mut s, main, "Aux", 50_800_000, 50_800_000);

    // Clean bridge boundary: parent output drives input sheet pin; child only has an input pin.
    let clean = add_label(&mut s, child, "CLEAN", "input", 0);
    let main_drv = place(&mut s, main, 0);
    wire(&mut s, main, main_drv, "1", json!({"sheet_pin": format!("label-{clean}")}));
    let child_in = place(&mut s, child, 25_400_000);
    wire(&mut s, child, child_in, "2", json!({"label": format!("label-{clean}")}));
    assert_eq!(check(s.project().unwrap(), s.revision()).total_findings, 0, "parent output must not leak across the cut boundary");

    // Local net label on child joins an output pin to a second input hierarchical label.
    let local_lbl = add_label(&mut s, child, "LOCAL_IN", "input", 5_080_000);
    let local_at = endpoint_position(&s, child, &json!({"label": format!("label-{local_lbl}")}));
    place_net_label(&mut s, child, "LNET", "local", local_at);
    let child_drv = place(&mut s, child, 76_200_000);
    let child_drv_pin = pin_position(&s, child, child_drv, "1");
    place_net_label(&mut s, child, "LNET", "local", child_drv_pin);

    // Global net label joins an output pin on a third sheet (Aux) to a third input hierarchical label.
    let global_lbl = add_label(&mut s, child, "GLOBAL_IN", "input", 10_160_000);
    let global_at = endpoint_position(&s, child, &json!({"label": format!("label-{global_lbl}")}));
    place_net_label(&mut s, child, "GNET", "global", global_at);
    let aux_drv = place(&mut s, extra, 25_400_000);
    let aux_drv_pin = pin_position(&s, extra, aux_drv, "1");
    place_net_label(&mut s, extra, "GNET", "global", aux_drv_pin);

    let report = check(s.project().unwrap(), s.revision());
    assert_eq!(report.total_findings, 2, "{report:?}");
    assert_eq!((report.findings[0].name.as_str(), report.findings[0].side, report.findings[0].pin.sheet), ("LOCAL_IN", Side::Child, child));
    assert_eq!((report.findings[1].name.as_str(), report.findings[1].side, report.findings[1].pin.sheet), ("GLOBAL_IN", Side::Child, extra));

    // A global bypass around CLEAN does not turn main_drv's own signal into a second driver.
    let before_bypass = report;
    let clean_pin_at = endpoint_position(&s, main, &json!({"sheet_pin": format!("label-{clean}")}));
    let clean_lbl_at = endpoint_position(&s, child, &json!({"label": format!("label-{clean}")}));
    place_net_label(&mut s, main, "BYPASS", "global", clean_pin_at);
    place_net_label(&mut s, child, "BYPASS", "global", clean_lbl_at);
    let report = check(s.project().unwrap(), s.revision());
    assert_eq!((report.total_findings, report.total_errors), (2, 2));
    assert_eq!(report.findings, before_bypass.findings);
}

/// Parallel hierarchical labels joining the same parent and child nets check the shared net once
/// on the receiving side (`Side::Parent` for `input`, `Side::Child` for `output`), avoiding a
/// self-conflict while still reporting a custom warning cell once per label on that side.
#[test]
fn parallel_labels_carry_a_single_driver_without_reporting_it_as_a_conflict() {
    for direction in ["input", "output"] {
        let (mut s, main, child) = hierarchy(&[]);
        let a = add_label(&mut s, child, "A", direction, 0);
        let b = add_label(&mut s, child, "B", direction, 5_080_000);
        let parent = |id: u64| json!({"sheet_pin": format!("label-{id}")});
        let inner = |id: u64| json!({"label": format!("label-{id}")});
        wire_hierarchy(&mut s, main, parent(a), parent(b));
        wire_hierarchy(&mut s, child, inner(a), inner(b));
        let (sheet, endpoint, side) = if direction == "input" { (main, parent(a), Side::Parent) } else { (child, inner(a), Side::Child) };
        let driver = place(&mut s, sheet, 25_400_000);
        wire(&mut s, sheet, driver, "1", endpoint);
        let project = s.project().unwrap();
        let report = check(project, s.revision());
        assert_eq!(report.total_findings, 0, "{direction}: {report:?}");

        // The receiving cell still sees the driver exactly once per label.
        let mut table = ConflictTable::defaults();
        table.set(ConnectionKind::Pin(ElectricalType::Output), ConnectionKind::Interface(Direction::Input), ConflictSeverity::Warning);
        let warned = check_with(project, s.revision(), &table);
        assert_eq!((warned.total_findings, warned.total_errors), (2, 0));
        assert_eq!((warned.findings[0].side, warned.findings[1].side), (side, side));
    }
}

/// Repeated drawings of a shared pin on multiple units of one part produce exactly one finding.
#[test]
fn repeated_shared_pin_drawings_produce_one_finding() {
    let (mut s, _, child) = hierarchy(&[("3", "output")]);
    let label = add_label(&mut s, child, "SHARED_SIG", "input", 0);
    let unit_a = place(&mut s, child, 25_400_000);
    let part_id = s.project().unwrap().for_sheet(child).unwrap().symbols().iter().find(|sym| sym.ordinal == unit_a).unwrap().component_id();
    apply(&mut s, PLACE_UNIT, json!({"sheet": child.id(), "component": part_id, "unit": "b", "x_nm": 76_200_000, "y_nm": -25_400_000}));
    let unit_b = s.project().unwrap().for_sheet(child).unwrap().symbols().last().unwrap().ordinal;

    // Join both units' drawings of shared pin "3" to the input hierarchical label.
    let lbl_at = endpoint_position(&s, child, &json!({"label": format!("label-{label}")}));
    let pin_a = pin_position(&s, child, unit_a, "3");
    let pin_b = pin_position(&s, child, unit_b, "3");
    place_net_label(&mut s, child, "SHARED_BUS", "local", lbl_at);
    place_net_label(&mut s, child, "SHARED_BUS", "local", pin_a);
    place_net_label(&mut s, child, "SHARED_BUS", "local", pin_b);

    let report = check(s.project().unwrap(), s.revision());
    assert_eq!(report.total_findings, 1, "shared pin drawn on two units must produce one finding: {report:?}");
    assert_eq!(report.findings[0].part, part_id);
    assert_eq!(report.findings[0].terminal, "3");
    assert_eq!(report.findings[0].cell, "output:interface_output");
}

/// A shared net with 2^21 conflicting pins at 2^11 boundaries would wrap both totals to
/// zero on wasm32. Feed the per-side counts directly rather than materializing those pins.
#[test]
fn boundary_totals_and_truncation_survive_the_32_bit_limit() {
    let mut report = Report { project: Uuid::nil(), revision: 0, findings: Vec::new(), total_findings: 0, total_errors: 0, truncated: false };
    for _ in 0..2048 {
        report.record_side(2_097_152, 2_097_152);
    }
    let errors = u64::from(u32::MAX) + 1;
    assert_eq!((report.total_findings, report.total_errors, report.truncated), (errors, errors, true));

    report.record_side(1, 0);
    let result = erc::RuleResult::BoundaryDirection(report);
    assert_eq!((result.total_findings(), result.total_errors(), result.truncated()), (errors + 1, errors, true));
    let serialized = json!(result);
    assert_eq!(serialized["boundary_direction"]["total_findings"], errors + 1);
    assert_eq!(serialized["boundary_direction"]["total_errors"], errors);
}

/// Reports retain at most `MAX_FINDINGS` detailed entries while keeping `total_findings` exact,
/// setting `truncated = true`, preserving deterministic ordering across runs, and keeping
/// aggregate prefix counting active under stale waivers, waiver probes and covered keys past 256.
#[test]
fn truncates_findings_at_max_findings_with_exact_total() {
    let (mut s, _, child) = hierarchy(&[]);
    let label_count = 10usize;
    let driver_count = 30usize;
    let mut label_ids = Vec::with_capacity(label_count);
    for idx in 0..label_count {
        let id = add_label(&mut s, child, &format!("IN_{idx:02}"), "input", (idx as i64) * 2_540_000);
        label_ids.push(id);
        let at = endpoint_position(&s, child, &json!({"label": format!("label-{id}")}));
        place_net_label(&mut s, child, "SHARED", "local", at);
    }
    let mut expected_parts = Vec::with_capacity(driver_count);
    for idx in 0..driver_count {
        let sym = place(&mut s, child, ((idx + 1) as i64) * 25_400_000);
        let at = pin_position(&s, child, sym, "1");
        let part_id = s.project().unwrap().for_sheet(child).unwrap().symbols().iter().find(|p| p.ordinal == sym).unwrap().component_id();
        expected_parts.push(part_id);
        place_net_label(&mut s, child, "SHARED", "local", at);
    }

    let project = s.project().unwrap();
    let revision = s.revision();
    let table = ConflictTable::defaults();
    let (first, base_work) = screen_with_work(project, revision, &table, &mut Screen::default());
    let second = check(project, revision);
    assert_eq!(first, second, "two runs on one revision must be byte-for-byte identical");
    let total = label_count as u64 * driver_count as u64;
    assert_eq!(first.total_findings, total);
    assert_eq!(first.findings.len(), MAX_FINDINGS);
    assert!(first.truncated);
    assert_eq!(first.total_errors, total);
    assert_eq!(erc::RuleResult::BoundaryDirection(first.clone()).total_errors(), first.total_errors);
    assert_eq!(base_work.watched_candidates, 0);
    // Boundaries 0..8 visit 240 pins; boundary 8 visits 16 selected + 1 break pin; boundary 9 visits 0.
    assert_eq!(base_work.detail_pins_visited, MAX_FINDINGS + 1);
    // Boundaries 0..8 emit all 30 pins (240 findings); boundary 8 emits the first 16 pins in part ordinal order.
    assert_eq!(first.findings[0].name, "IN_00");
    assert_eq!(first.findings[239].name, "IN_07");
    assert_eq!(first.findings[240].name, "IN_08");
    assert_eq!(first.findings[255].name, "IN_08");
    let boundary_8_parts: Vec<&str> = first.findings[240..256].iter().map(|f| f.part.as_str()).collect();
    let expected_slice: Vec<&str> = expected_parts[..16].iter().map(String::as_str).collect();
    assert_eq!(boundary_8_parts, expected_slice);

    // An unrelated stale waiver must keep aggregate prefix counting active with zero candidate checks.
    let unrelated_stale = waivers::Waiver {
        finding: waivers::FindingId { key: "pin_conflict/stale-net/output:output".into(), sheet: None },
        circuit: "0".repeat(32),
        reason: "Stale waiver from another rule".into(),
    };
    let stale_waivers_in = [unrelated_stale.clone()];
    let mut stale_screen = Screen::new(&stale_waivers_in);
    let (with_stale, stale_work) = screen_with_work(project, revision, &table, &mut stale_screen);
    assert_eq!(with_stale, first);
    assert_eq!(stale_work.watched_candidates, 0);
    assert_eq!(stale_work.detail_pins_visited, MAX_FINDINGS + 1);
    let (waived, stale_out) = stale_screen.finish();
    assert!(waived.is_empty());
    assert_eq!(stale_out.len(), 1);
    assert_eq!(stale_out[0].status, waivers::Stale::NotFound);

    // Probing a finding past the 256 detail cap resolves its circuit in one candidate check.
    let past_cap_key = format!("{BOUNDARY_DIRECTION_CONFLICT}/{}/label-{}/child/{}/1", child.id(), label_ids[9], expected_parts[29]);
    let probe_id = waivers::FindingId { key: past_cap_key.clone(), sheet: None };
    let mut probe_screen = Screen::probing(&probe_id);
    let (with_probe, probe_work) = screen_with_work(project, revision, &table, &mut probe_screen);
    assert_eq!(with_probe, first);
    assert_eq!(probe_work.watched_candidates, 1);
    assert_eq!(probe_work.detail_pins_visited, MAX_FINDINGS + 1);
    let past_cap_circuit = probe_screen.probed_circuit().expect("probe past 256 must resolve circuit").to_owned();
    assert!(!probe_screen.watches(), "resolved probe must stop watching subsequent rules");

    // Waiving both a finding within 256 and a finding past 256, alongside an unrelated stale waiver
    // and a changed-circuit waiver past 256, subtracts only covered counts, pulls replacement detail
    // into slot 255, and checks only the three named real-face candidates.
    let first_key = first.findings[0].key.clone();
    let first_probe_id = waivers::FindingId { key: first_key.clone(), sheet: None };
    let mut first_probe = Screen::probing(&first_probe_id);
    let _ = screen_with_work(project, revision, &table, &mut first_probe);
    let first_circuit = first_probe.probed_circuit().expect("probe within 256 must resolve circuit").to_owned();

    let changed_past_cap_key = format!("{BOUNDARY_DIRECTION_CONFLICT}/{}/label-{}/child/{}/1", child.id(), label_ids[9], expected_parts[28]);
    let waivers_list = [
        unrelated_stale,
        waivers::Waiver {
            finding: waivers::FindingId { key: first_key.clone(), sheet: None },
            circuit: first_circuit,
            reason: "Accepted first".into(),
        },
        waivers::Waiver {
            finding: waivers::FindingId { key: past_cap_key.clone(), sheet: None },
            circuit: past_cap_circuit,
            reason: "Accepted past cap".into(),
        },
        waivers::Waiver {
            finding: waivers::FindingId { key: changed_past_cap_key.clone(), sheet: None },
            circuit: "f".repeat(32),
            reason: "Stale changed past cap".into(),
        },
    ];
    let mut active_screen = Screen::new(&waivers_list);
    let (filtered, filtered_work) = screen_with_work(project, revision, &table, &mut active_screen);
    assert_eq!(filtered.total_findings, total - 2);
    assert_eq!(filtered.total_errors, total - 2);
    assert_eq!(filtered.findings.len(), MAX_FINDINGS);
    assert!(filtered.truncated);
    // Boundary 0 skips expected_parts[0], pulling expected_parts[16] into boundary 8's last retained slot.
    assert_eq!(filtered.findings[0].name, "IN_00");
    assert_eq!(filtered.findings[0].part, expected_parts[1]);
    assert_eq!(filtered.findings[255].name, "IN_08");
    assert_eq!(filtered.findings[255].part, expected_parts[16]);
    assert_eq!(filtered_work.watched_candidates, 3);
    assert_eq!(filtered_work.detail_pins_visited, MAX_FINDINGS + 2);
    let (waived, stale_out) = active_screen.finish();
    assert_eq!(waived.len(), 2);
    assert!(waived.iter().any(|w| w.id.key == first_key));
    assert!(waived.iter().any(|w| w.id.key == past_cap_key));
    assert_eq!(stale_out.len(), 2);
    assert!(stale_out.iter().any(|w| w.waiver.finding.key == "pin_conflict/stale-net/output:output" && w.status == waivers::Stale::NotFound));
    assert!(stale_out.iter().any(|w| w.waiver.finding.key == changed_past_cap_key && w.status == waivers::Stale::Changed));

    // End-to-end WAIVE command also works for a finding past the 256 detail cap.
    s.apply(
        erc::waivers::WAIVE,
        &json!({"finding": {"key": past_cap_key}, "reason": "Waived past 256 via command", "expected_revision": s.revision()}),
    )
    .unwrap();
    let after_cmd = erc::run(s.project().unwrap(), s.revision());
    let bd = after_cmd.boundary_direction().unwrap();
    assert_eq!(bd.total_findings, total - 1);
    assert_eq!(bd.total_errors, total - 1);
    assert_eq!(bd.findings.len(), MAX_FINDINGS);
    assert!(bd.truncated);
    assert_eq!(after_cmd.waived.len(), 1);
    assert_eq!(after_cmd.waived[0].id.key, past_cap_key);
}

/// The rule stays bounded and exact at the project sheet limit (`MAX_SHEETS = 64`) and six levels
/// deep, and `sheet_path_for` stops on the first revisit if a cycle is ever present.
#[test]
fn scales_across_max_sheets_and_six_levels() {
    let (mut s, main, l1) = hierarchy(&[]);
    let l2 = create_child(&mut s, l1, "L2", 50_800_000, 0);
    let l3 = create_child(&mut s, l2, "L3", 50_800_000, 0);
    let l4 = create_child(&mut s, l3, "L4", 50_800_000, 0);
    let l5 = create_child(&mut s, l4, "L5", 50_800_000, 0);

    // Build a 5-boundary pass-through chain across all 6 levels (Main -> Power -> L2 -> L3 -> L4 -> L5).
    let chain_sheets = [l1, l2, l3, l4, l5];
    let chain_labels: Vec<u64> = chain_sheets.iter().map(|&sheet| add_label(&mut s, sheet, "PASS", "input", 0)).collect();
    for idx in 0..(chain_sheets.len() - 1) {
        wire_hierarchy(
            &mut s,
            chain_sheets[idx],
            json!({"label": format!("label-{}", chain_labels[idx])}),
            json!({"sheet_pin": format!("label-{}", chain_labels[idx + 1])}),
        );
    }
    let leaf_drv = place(&mut s, l5, 25_400_000);
    wire(&mut s, l5, leaf_drv, "1", json!({"label": format!("label-{}", chain_labels[4])}));

    // Fill the project to MAX_SHEETS = 64 with branching subsheets carrying multiple boundaries.
    let parents = [main, l1, l2];
    let mut created = 6usize;
    let mut slot = 0usize;
    while created < sheets::MAX_SHEETS {
        let parent = parents[slot % parents.len()];
        let local_idx = slot / parents.len();
        let col = (local_idx % 5) as i64;
        let row = (local_idx / 5 + 1) as i64;
        let child = create_child(&mut s, parent, &format!("Branch{created:02}"), col * 50_800_000, row * 50_800_000);
        for lbl_idx in 0..4 {
            add_label(&mut s, child, &format!("P{lbl_idx}"), "input", lbl_idx * 2_540_000);
        }
        created += 1;
        slot += 1;
    }
    assert_eq!(s.project().unwrap().sheets().len(), sheets::MAX_SHEETS);

    let revision = s.revision();
    let report = check(s.project().unwrap(), revision);
    assert_eq!(s.revision(), revision);
    assert_eq!(report.total_findings, 5, "{report:?}");
    assert!(!report.truncated);
    let paths: Vec<&str> = report.findings.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["Main/Power", "Main/Power/L2", "Main/Power/L2/L3", "Main/Power/L2/L3/L4", "Main/Power/L2/L3/L4/L5"]);
    assert!(report.findings.iter().all(|f| f.side == Side::Child && f.pin.sheet == l5));

    // Guard against cyclic parent maps: a 2-sheet cycle stops immediately on revisit.
    let a = Uuid::from_u128(1);
    let b = Uuid::from_u128(2);
    let names = BTreeMap::from([(a, "A"), (b, "B")]);
    let parents = BTreeMap::from([(a, b), (b, a)]);
    assert_eq!(sheet_path_for(b, &names, &parents).as_ref(), "A/B");
}

/// Across the combined ERC registry, a sheet interface never acts as a duplicate physical driver:
/// a clean parent-output to child-input boundary passes all four pin rules, a lone child output
/// behind an input label triggers both interface checks, and adding a parent output triggers
/// `multiply_driven` with exactly the two physical drivers.
#[test]
fn erc_run_keeps_boundary_direction_distinct_from_driver_rules() {
    let (mut s, main, child) = hierarchy(&[]);
    let sig = add_label(&mut s, child, "SIG", "input", 0);
    let main_drv = place(&mut s, main, 0);
    wire(&mut s, main, main_drv, "1", json!({"sheet_pin": format!("label-{sig}")}));
    let child_in = place(&mut s, child, 25_400_000);
    wire(&mut s, child, child_in, "2", json!({"label": format!("label-{sig}")}));
    let clean = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(clean.boundary_direction().unwrap().total_findings, 0);
    assert_eq!(clean.pin_conflict().unwrap().total_findings, 0);
    assert_eq!(clean.undriven_input().unwrap().total_findings, 0);
    assert_eq!(clean.multiply_driven().unwrap().total_findings, 0);

    let (mut s, main, child) = hierarchy(&[]);
    let sig = add_label(&mut s, child, "SIG", "input", 0);
    let child_drv = place(&mut s, child, 25_400_000);
    wire(&mut s, child, child_drv, "1", json!({"label": format!("label-{sig}")}));
    let mut lone = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(lone.boundary_direction().unwrap().total_findings, 1);
    assert_eq!(lone.pin_conflict().unwrap().total_findings, 1);
    assert_eq!(lone.undriven_input().unwrap().total_findings, 0);
    assert_eq!(lone.multiply_driven().unwrap().total_findings, 0, "the interface is not a second physical driver");

    // The last rule yields detail first when the shared response exceeds its frame budget.
    let frame = json!({"result": erc::budget::current(&lone)});
    erc::budget::fit(&mut lone, serde_json::to_vec(&frame).unwrap().len() - 1);
    let trimmed = lone.boundary_direction().unwrap();
    assert!(trimmed.truncated && trimmed.findings.is_empty());
    assert_eq!((trimmed.total_findings, trimmed.total_errors), (1, 1));
    assert_eq!(lone.pin_conflict().unwrap().findings.len(), 1);

    let main_drv = place(&mut s, main, 0);
    wire(&mut s, main, main_drv, "1", json!({"sheet_pin": format!("label-{sig}")}));
    let both = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(both.boundary_direction().unwrap().total_findings, 1);
    let contention = both.multiply_driven().unwrap();
    assert_eq!(contention.total_findings, 1);
    assert_eq!(contention.findings[0].total_drivers, 2);
}

/// Waiving a boundary direction finding removes it from totals and lists, and changing the
/// boundary direction makes the waiver stale so the finding counts again.
#[test]
fn boundary_direction_finding_can_be_waived_and_turns_stale_on_direction_change() {
    let (mut s, _main, child) = hierarchy(&[]);
    let sig = add_label(&mut s, child, "SIG", "input", 0);
    let child_drv = place(&mut s, child, 25_400_000);
    wire(&mut s, child, child_drv, "1", json!({"label": format!("label-{sig}")}));

    let before = erc::run(s.project().unwrap(), s.revision());
    let finding = &before.boundary_direction().unwrap().findings[0];
    let key = finding.key.clone();
    assert_eq!((before.boundary_direction().unwrap().total_findings, before.boundary_direction().unwrap().total_errors), (1, 1));

    s.apply(erc::waivers::WAIVE, &json!({"finding": {"key": key}, "reason": "Intentional test harness driver", "expected_revision": s.revision()}))
        .unwrap();
    let waived = erc::run(s.project().unwrap(), s.revision());
    let bd = waived.boundary_direction().unwrap();
    assert_eq!((bd.total_findings, bd.total_errors, bd.findings.len()), (0, 0, 0));
    assert_eq!(waived.waived.len(), 1);
    assert!(matches!(&waived.waived[0].finding, erc::waivers::Finding::BoundaryDirection(f) if f.key == key));
    assert!(waived.stale_waivers.is_empty());

    // Renaming the label changes the circuit behind the same finding key, so the waiver turns
    // stale (Changed) and the finding counts again.
    apply(
        &mut s,
        crate::hierarchy::EDIT_LABEL,
        json!({"sheet": child.id(), "id": format!("label-{sig}"), "name": "SIG2", "direction": "input", "x_nm": 2_540_000, "y_nm": 0}),
    );
    let changed = erc::run(s.project().unwrap(), s.revision());
    let bd = changed.boundary_direction().unwrap();
    assert_eq!((bd.total_findings, bd.total_errors, bd.findings.len()), (1, 1, 1));
    assert!(changed.waived.is_empty());
    assert_eq!(changed.stale_waivers.len(), 1);
    assert_eq!(changed.stale_waivers[0].status, erc::waivers::Stale::Changed);

    // Changing the direction to output clears the conflict, so the waiver turns NotFound.
    apply(
        &mut s,
        crate::hierarchy::EDIT_LABEL,
        json!({"sheet": child.id(), "id": format!("label-{sig}"), "name": "SIG2", "direction": "output", "x_nm": 2_540_000, "y_nm": 0}),
    );
    let cleared = erc::run(s.project().unwrap(), s.revision());
    let bd = cleared.boundary_direction().unwrap();
    assert_eq!((bd.total_findings, bd.total_errors, bd.findings.len()), (0, 0, 0));
    assert_eq!(cleared.stale_waivers.len(), 1);
    assert_eq!(cleared.stale_waivers[0].status, erc::waivers::Stale::NotFound);
}
