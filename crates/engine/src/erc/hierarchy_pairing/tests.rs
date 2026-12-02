use super::*;
use crate::{
    Session, erc,
    hierarchy::{ADD_LABEL, CREATE_CHILD, DELETE_LABEL, Direction, PLACE_SHEET, REMOVE_SHEET},
    persistence::encode_documents,
    sheets::{CREATE_SHEET, DELETE_SHEET},
};
use serde_json::{Value, json};
use std::sync::Arc;

fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Deletion removes only the named label and its derived pin. Detaching the child then
/// exposes its remaining label without a matching parent pin on the same revision.
#[test]
fn deleting_a_child_label_cleans_its_pin_and_detaching_reports_the_remaining_label() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();

    apply(&mut s, CREATE_CHILD, json!({"sheet": main.id(), "name": "PowerStage", "x_nm": 10_160_000, "y_nm": 5_080_000}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "PowerStage").unwrap().target;

    apply(&mut s, ADD_LABEL, json!({"sheet": child.id(), "name": "CLK", "direction": "input", "x_nm": 2_540_000, "y_nm": 0}));
    apply(&mut s, ADD_LABEL, json!({"sheet": child.id(), "name": "EN", "direction": "output", "x_nm": 2_540_000, "y_nm": 2_540_000}));

    let before = s.snapshot().unwrap();
    let initial = erc::run(&before, s.revision());
    let initial_pairing = initial.hierarchy_pairing().unwrap();
    assert_eq!(initial_pairing.total_findings, 0);
    assert!(initial_pairing.findings.is_empty());
    assert!(!initial_pairing.truncated);

    let (before_pins, _) = extract_interfaces(&before);
    assert_eq!(before_pins.len(), 2);
    let clk_pin = before_pins.iter().find(|pin| pin.name == "CLK").unwrap().clone();
    assert_eq!(clk_pin.parent.sheet, main);
    assert_eq!(clk_pin.parent.path, "Main");
    assert_eq!(clk_pin.child.sheet, child);
    assert_eq!(clk_pin.child.path, "Main/PowerStage");

    let clk_label_id = before.for_sheet(child).unwrap().hierarchical_labels().iter().find(|l| l.name == "CLK").unwrap().id;
    apply(&mut s, DELETE_LABEL, json!({"sheet": child.id(), "id": format!("label-{clk_label_id}")}));

    let (pins, labels) = extract_interfaces(s.project().unwrap());
    assert_eq!(pins.len(), 1);
    assert_eq!(labels.len(), 1);
    assert_eq!(pins[0].name, "EN");
    assert_eq!(labels[0].name, "EN");
    assert_eq!(pins[0].pin_id, labels[0].label_id);
    s.execute(erc::RUN, &json!({})).unwrap();
    let (report, status) = s.erc_report().unwrap();
    assert_eq!(status, erc::Status::Current);
    assert_eq!(report.hierarchy_pairing().unwrap().total_findings, 0);

    apply(&mut s, REMOVE_SHEET, json!({"sheet": main.id(), "id": pins[0].sheet_symbol}));
    let revision = s.revision();
    let ran = s.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(s.execute(erc::REPORT, &json!({})).unwrap(), ran);
    let (report, status) = s.erc_report().unwrap();
    assert_eq!(status, erc::Status::Current);
    let pairing = report.hierarchy_pairing().unwrap();
    assert_eq!(pairing.revision, revision);
    assert_eq!(pairing.total_findings, 1);
    let [finding] = pairing.findings.as_slice() else { panic!("expected one unmatched label") };
    assert_eq!(finding.rule, UNMATCHED_HIERARCHICAL_LABEL);
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.name, "EN");
    assert!(finding.parent.is_none());
    assert_eq!(*finding.child.sheet, SheetRef { sheet: child, name: "PowerStage".into(), path: "PowerStage".into() });
    assert_eq!(finding.appearance, Appearance { sheet: child, at: labels[0].at });
}

/// Every editor-producible unmatched hierarchical label state (unparented root sheet, detached
/// child sheet after `remove_sheet`, and promoted grandchild after `sheet.delete`) is reported
/// through `schematic.run_erc` / `schematic.erc_report` without mutating the project, and
/// re-placing the sheet clears the error.
#[test]
fn unmatched_hierarchical_labels_on_unparented_and_detached_sheets_are_reported() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();

    // 1. Hierarchical label on an unparented flat sheet.
    apply(&mut s, CREATE_SHEET, json!({"name": "Sensor"}));
    let sensor = s.project().unwrap().sheets().find(|sheet| sheet.name == "Sensor").unwrap().target;
    let label_at = Point { x_nm: 5_080_000, y_nm: 2_540_000 };
    apply(
        &mut s,
        ADD_LABEL,
        json!({"sheet": sensor.id(), "name": "SDA", "direction": "bidirectional", "x_nm": label_at.x_nm, "y_nm": label_at.y_nm}),
    );

    let label_id = s.project().unwrap().for_sheet(sensor).unwrap().hierarchical_labels()[0].id;
    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let revision = s.revision();

    let ran = s.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(s.execute(erc::REPORT, &json!({})).unwrap(), ran);

    let (report, status) = s.erc_report().unwrap();
    assert_eq!(status, erc::Status::Current);
    let pairing = report.hierarchy_pairing().unwrap();
    assert_eq!(pairing.total_findings, 1);
    assert_eq!(pairing.findings.len(), 1);
    let finding = &pairing.findings[0];
    assert_eq!(finding.rule, UNMATCHED_HIERARCHICAL_LABEL);
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.name, "SDA");
    assert_eq!(finding.direction, Direction::Bidirectional);
    assert_eq!(finding.key, format!("{UNMATCHED_HIERARCHICAL_LABEL}/{}/label-{label_id}", sensor.id()));
    assert!(finding.parent.is_none());
    assert_eq!(*finding.child.sheet, SheetRef { sheet: sensor, name: "Sensor".into(), path: "Sensor".into() });
    assert_eq!(finding.child.label.as_deref(), Some(format!("label-{label_id}").as_str()));
    assert_eq!(finding.child.at, Some(label_at));
    assert_eq!(finding.appearance, Appearance { sheet: sensor, at: label_at });

    // Placing the sheet under Main exposes the matching parent sheet pin and clears the error.
    apply(&mut s, PLACE_SHEET, json!({"sheet": main.id(), "child": sensor.id(), "x_nm": 10_160_000, "y_nm": 0}));
    assert_eq!(check(s.project().unwrap(), s.revision()).total_findings, 0);

    // 2. Detaching the placed child via REMOVE_SHEET brings back the unmatched-label error.
    let block_id = s.project().unwrap().sheet_symbols()[0].id;
    apply(&mut s, REMOVE_SHEET, json!({"sheet": main.id(), "id": format!("sheet-symbol-{block_id}")}));
    let detached = check(s.project().unwrap(), s.revision());
    assert_eq!(detached.total_findings, 1);
    assert_eq!(detached.findings[0].rule, UNMATCHED_HIERARCHICAL_LABEL);
    assert_eq!(detached.findings[0].child.sheet.path, "Sensor");

    // 3. Deleting an intermediate parent promotes its grandchild and reports its unmatched label.
    apply(&mut s, PLACE_SHEET, json!({"sheet": main.id(), "child": sensor.id(), "x_nm": 10_160_000, "y_nm": 0}));
    apply(&mut s, CREATE_CHILD, json!({"sheet": sensor.id(), "name": "Frontend", "x_nm": 10_160_000, "y_nm": 0}));
    let frontend = s.project().unwrap().sheets().find(|sheet| sheet.name == "Frontend").unwrap().target;
    apply(&mut s, ADD_LABEL, json!({"sheet": frontend.id(), "name": "IRQ", "direction": "output", "x_nm": 0, "y_nm": 0}));
    assert_eq!(check(s.project().unwrap(), s.revision()).total_findings, 0);

    apply(&mut s, DELETE_SHEET, json!({"sheet": sensor.id()}));
    let promoted = check(s.project().unwrap(), s.revision());
    assert_eq!(promoted.total_findings, 1);
    assert_eq!(promoted.findings[0].rule, UNMATCHED_HIERARCHICAL_LABEL);
    assert_eq!(promoted.findings[0].name, "IRQ");
    assert_eq!(promoted.findings[0].child.sheet.path, "Frontend");
}

/// Pairing is exact case-sensitive by name: case differences produce errors on both sides
/// (ordered with `unmatched_sheet_pin` before `unmatched_hierarchical_label`), while direction
/// differences on the same name are paired cleanly because direction conflicts belong to the
/// conflict-table rule.
#[test]
fn pairing_is_case_sensitive_and_ignores_direction_differences() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, CREATE_CHILD, json!({"sheet": main.id(), "name": "Child", "x_nm": 0, "y_nm": 0}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;
    apply(&mut s, ADD_LABEL, json!({"sheet": child.id(), "name": "CLK", "direction": "input", "x_nm": 0, "y_nm": 0}));
    apply(&mut s, ADD_LABEL, json!({"sheet": child.id(), "name": "BUS_IO", "direction": "input", "x_nm": 0, "y_nm": 2_540_000}));

    let project = s.snapshot().unwrap();
    let (pins, mut labels) = extract_interfaces(&project);

    // Direction mismatch on BUS_IO: paired by name, zero pairing findings.
    for label in &mut labels {
        if label.name == "BUS_IO" {
            label.direction = Direction::Output;
        }
    }
    assert_eq!(check_interfaces(project.id(), s.revision(), &pins, &labels).total_findings, 0);

    // Case mismatch on CLK vs clk: one unmatched sheet pin and one unmatched child label,
    // both naming parent and child sides.
    for label in &mut labels {
        if label.name == "CLK" {
            label.name = "clk".into();
        }
    }
    let report = check_interfaces(project.id(), s.revision(), &pins, &labels);
    assert_eq!(report.total_findings, 2);
    assert_eq!(report.findings[0].rule, UNMATCHED_SHEET_PIN);
    assert_eq!(report.findings[0].name, "CLK");
    assert_eq!(report.findings[0].child.sheet.path, "Main/Child");
    assert_eq!(report.findings[1].rule, UNMATCHED_HIERARCHICAL_LABEL);
    assert_eq!(report.findings[1].name, "clk");
    assert_eq!(report.findings[1].parent.as_ref().unwrap().sheet.path, "Main");
    assert_eq!(report.findings[1].parent.as_ref().unwrap().pin, None);
    assert_eq!(report.findings[1].child.sheet.path, "Main/Child");
}

/// A 64-sheet, 6-level hierarchy produces identical reports and full interface paths.
/// Extraction visits the sheet list at most twice, including resolution of all 63 children.
#[test]
fn deep_64_sheet_6_level_hierarchy_checks_cleanly_and_reports_paths() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let root = s.project().unwrap().sheet_target();

    // Build a 6-level spine: Main (L1) -> L2 -> L3 -> L4 -> L5 -> L6 (6 sheets),
    // then fill out the remaining 58 sheets distributed across levels 2..=6 (64 total).
    let mut spine = vec![root];
    for level in 2..=6 {
        let parent = *spine.last().unwrap();
        let name = format!("L{level}");
        apply(&mut s, CREATE_CHILD, json!({"sheet": parent.id(), "name": name, "x_nm": 0, "y_nm": 0}));
        let child = s.project().unwrap().sheets().find(|sheet| sheet.name == name).unwrap().target;
        apply(&mut s, ADD_LABEL, json!({"sheet": child.id(), "name": format!("SIG_{level}"), "direction": "input", "x_nm": 0, "y_nm": 0}));
        spine.push(child);
    }
    let mut index = 0_usize;
    while s.project().unwrap().sheets().len() < crate::sheets::MAX_SHEETS {
        let parent = spine[index % 5];
        let name = format!("Leaf{index:02}");
        let x_nm = i64::try_from(index % 8).unwrap() * 25_400_000;
        let y_nm = i64::try_from(index / 8).unwrap() * 25_400_000;
        apply(&mut s, CREATE_CHILD, json!({"sheet": parent.id(), "name": name, "x_nm": x_nm, "y_nm": y_nm}));
        let child = s.project().unwrap().sheets().find(|sheet| sheet.name == name).unwrap().target;
        apply(&mut s, ADD_LABEL, json!({"sheet": child.id(), "name": format!("NET_{index:02}"), "direction": "bidirectional", "x_nm": 0, "y_nm": 0}));
        index += 1;
    }

    let project = s.snapshot().unwrap();
    assert_eq!(project.sheets().len(), 64);

    let first = serde_json::to_vec(&erc::run(&project, s.revision())).unwrap();
    let second = serde_json::to_vec(&erc::run(&project, s.revision())).unwrap();
    assert_eq!(first, second);
    assert_eq!(check(&project, s.revision()).total_findings, 0);

    // Count actual sheet records yielded, including visits through cloned iterators.
    let visits = std::cell::Cell::new(0);
    let sheets = project.sheets.iter().inspect(|_| visits.set(visits.get() + 1));
    let (pins, labels) = extract_from_sheets(project.id(), sheets);
    assert_eq!((pins.len(), labels.len()), (63, 63));
    assert!(visits.get() <= 2 * project.sheets.len(), "{} sheet visits", visits.get());
    let l6_pin = pins.iter().find(|pin| pin.name == "SIG_6").unwrap();
    assert_eq!(l6_pin.parent.path, "Main/L2/L3/L4/L5");
    assert_eq!(l6_pin.child.path, "Main/L2/L3/L4/L5/L6");

    // Detach L6 from L5 and verify ERC reports the single unmatched label.
    let l5 = spine[4];
    let l6 = spine[5];
    let block_id = project.for_sheet(l5).unwrap().sheet_symbols().iter().find(|b| b.child == l6.id()).unwrap().id;
    apply(&mut s, REMOVE_SHEET, json!({"sheet": l5.id(), "id": format!("sheet-symbol-{block_id}")}));
    let after = check(s.project().unwrap(), s.revision());
    assert_eq!(after.total_findings, 1);
    assert_eq!(after.findings[0].rule, UNMATCHED_HIERARCHICAL_LABEL);
    assert_eq!(after.findings[0].name, "SIG_6");
    assert_eq!(*after.findings[0].child.sheet, SheetRef { sheet: l6, name: "L6".into(), path: "L6".into() });
}

/// Every pin and label on a fully paired boundary reuses the two sheets' path buffers.
#[test]
fn matched_interfaces_share_sheet_paths() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, CREATE_CHILD, json!({"sheet": main.id(), "name": "Controller", "x_nm": 0, "y_nm": 0}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Controller").unwrap().target;
    for i in 0..64 {
        apply(&mut s, ADD_LABEL, json!({"sheet": child.id(), "name": format!("SIG_{i}"), "direction": "input", "x_nm": 0, "y_nm": i * 2_540_000}));
    }

    let project = s.project().unwrap();
    let (pins, labels) = extract_interfaces(project);
    assert_eq!((pins.len(), labels.len()), (64, 64));
    assert_eq!(check_interfaces(project.id(), s.revision(), &pins, &labels).total_findings, 0);
    let paths: BTreeSet<_> = pins
        .iter()
        .flat_map(|pin| [pin.parent.path.as_ptr(), pin.child.path.as_ptr()])
        .chain(labels.iter().flat_map(|label| [label.parent.as_ref().unwrap().0.path.as_ptr(), label.child.path.as_ptr()]))
        .collect();
    assert_eq!(paths.len(), 2);
}

/// Detailed findings are capped at 256 while `total_findings` stays exact and `truncated` is set.
#[test]
fn report_caps_detailed_findings_at_256_with_exact_total_and_truncation_flag() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, CREATE_CHILD, json!({"sheet": main.id(), "name": "Child", "x_nm": 0, "y_nm": 0}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;

    let parent_ref = Arc::new(SheetRef { sheet: main, name: "Main".into(), path: "Main".into() });
    let child_ref = Arc::new(SheetRef { sheet: child, name: "Child".into(), path: "Main/Child".into() });
    let pins: Vec<_> = (0_u64..260)
        .map(|i| SheetPinEntry {
            parent: parent_ref.clone(),
            sheet_symbol: "sheet-symbol-10".into(),
            pin_id: 1000 + i,
            name: format!("PIN_{i:03}"),
            direction: Direction::Input,
            at: Point { x_nm: 0, y_nm: 0 },
            child: child_ref.clone(),
        })
        .collect();
    let labels: Vec<_> = (0_u64..260)
        .map(|i| ChildLabelEntry {
            child: child_ref.clone(),
            label_id: 2000 + i,
            name: format!("LBL_{i:03}"),
            direction: Direction::Output,
            at: Point { x_nm: 0, y_nm: 0 },
            parent: Some((parent_ref.clone(), "sheet-symbol-10".into(), Point { x_nm: 0, y_nm: 0 })),
        })
        .collect();

    let report = check_interfaces(s.project().unwrap().id(), s.revision(), &pins, &labels);
    assert_eq!(report.total_findings, 520);
    assert_eq!(report.findings.len(), MAX_FINDINGS);
    assert!(report.truncated);
    assert!(report.findings.iter().all(|f| f.rule == UNMATCHED_SHEET_PIN));
    assert!(report.findings.windows(2).all(|pair| pair[0].key < pair[1].key));
}
