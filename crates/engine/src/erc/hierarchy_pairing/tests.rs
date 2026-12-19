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
/// exposes its remaining label without a parent placement on the same revision.
#[test]
fn deleting_a_child_label_cleans_its_pin_and_detaching_reports_the_remaining_label() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();

    apply(&mut s, CREATE_CHILD, json!({"sheet": main.id(), "name": "PowerStage", "x_nm": 10_160_000, "y_nm": 5_080_000}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "PowerStage").unwrap().target;

    apply(&mut s, ADD_LABEL, json!({"sheet": child.id(), "name": "CLK", "direction": "input", "x_nm": 2_540_000, "y_nm": 0}));
    apply(&mut s, ADD_LABEL, json!({"sheet": child.id(), "name": "EN", "direction": "output", "x_nm": 2_540_000, "y_nm": 2_540_000}));

    s.execute(erc::RUN, &json!({})).unwrap();
    let (initial, status) = s.erc_report().unwrap();
    assert_eq!(status, erc::Status::Current);
    let initial_pairing = initial.hierarchy_pairing().unwrap();
    assert_eq!(initial_pairing.total_findings, 0);
    assert!(initial_pairing.findings.is_empty());
    assert!(!initial_pairing.truncated);

    let before = s.snapshot().unwrap();
    let block = &before.sheet_symbols()[0];
    let before_pins: Vec<_> = before.sheet_pins(block).map(|pin| pin.label.name.as_str()).collect();
    assert_eq!(before_pins.len(), 2);

    let clk_label_id = before.for_sheet(child).unwrap().hierarchical_labels().iter().find(|l| l.name == "CLK").unwrap().id;
    apply(&mut s, DELETE_LABEL, json!({"sheet": child.id(), "id": format!("label-{clk_label_id}")}));

    let after_delete = s.project().unwrap();
    let block = &after_delete.sheet_symbols()[0];
    let remaining_pins: Vec<_> = after_delete.sheet_pins(block).collect();
    assert_eq!(remaining_pins.len(), 1);
    assert_eq!(remaining_pins[0].label.name, "EN");
    let en_at = remaining_pins[0].label.at;
    let sheet_symbol = format!("sheet-symbol-{}", block.id);

    s.execute(erc::RUN, &json!({})).unwrap();
    let (report, status) = s.erc_report().unwrap();
    assert_eq!(status, erc::Status::Current);
    assert_eq!(report.hierarchy_pairing().unwrap().total_findings, 0);

    apply(&mut s, REMOVE_SHEET, json!({"sheet": main.id(), "id": sheet_symbol}));
    let revision = s.revision();
    let ran = s.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(s.execute(erc::REPORT, &json!({})).unwrap(), ran);
    assert!(ran["erc_report"]["rules"][2]["result"]["hierarchy_pairing"]["findings"][0].get("parent").is_none());

    let (report, status) = s.erc_report().unwrap();
    assert_eq!(status, erc::Status::Current);
    let pairing = report.hierarchy_pairing().unwrap();
    assert_eq!(pairing.revision, revision);
    assert_eq!(pairing.total_findings, 1);
    let [finding] = pairing.findings.as_slice() else { panic!("expected one unmatched label") };
    assert_eq!(finding.rule, UNMATCHED_HIERARCHICAL_LABEL);
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.name, "EN");
    assert_eq!(*finding.child.sheet, SheetRef { sheet: child, name: "PowerStage".into(), path: "PowerStage".into() });
    assert_eq!(finding.appearance, Appearance { sheet: child, at: en_at });
}

/// Every editor-producible unmatched hierarchical label state (unparented flat sheet, detached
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
    assert_eq!(*finding.child.sheet, SheetRef { sheet: sensor, name: "Sensor".into(), path: "Sensor".into() });
    assert_eq!(finding.child.label, format!("label-{label_id}"));
    assert_eq!(finding.child.at, label_at);
    assert_eq!(finding.appearance, Appearance { sheet: sensor, at: label_at });

    // Placing the sheet under Main clears the error through the normal ERC entry point.
    apply(&mut s, PLACE_SHEET, json!({"sheet": main.id(), "child": sensor.id(), "x_nm": 10_160_000, "y_nm": 0}));
    s.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(s.erc_report().unwrap().0.hierarchy_pairing().unwrap().total_findings, 0);

    // 2. Detaching the placed child via REMOVE_SHEET brings back the unmatched-label error.
    let block_id = s.project().unwrap().sheet_symbols()[0].id;
    apply(&mut s, REMOVE_SHEET, json!({"sheet": main.id(), "id": format!("sheet-symbol-{block_id}")}));
    s.execute(erc::RUN, &json!({})).unwrap();
    let detached = s.erc_report().unwrap().0;
    let detached_pairing = detached.hierarchy_pairing().unwrap();
    assert_eq!(detached_pairing.total_findings, 1);
    assert_eq!(detached_pairing.findings[0].rule, UNMATCHED_HIERARCHICAL_LABEL);
    assert_eq!(detached_pairing.findings[0].child.sheet.path, "Sensor");

    // 3. Deleting an intermediate parent promotes its grandchild and reports its unmatched label.
    apply(&mut s, PLACE_SHEET, json!({"sheet": main.id(), "child": sensor.id(), "x_nm": 10_160_000, "y_nm": 0}));
    apply(&mut s, CREATE_CHILD, json!({"sheet": sensor.id(), "name": "Frontend", "x_nm": 10_160_000, "y_nm": 0}));
    let frontend = s.project().unwrap().sheets().find(|sheet| sheet.name == "Frontend").unwrap().target;
    apply(&mut s, ADD_LABEL, json!({"sheet": frontend.id(), "name": "IRQ", "direction": "output", "x_nm": 0, "y_nm": 0}));
    s.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(s.erc_report().unwrap().0.hierarchy_pairing().unwrap().total_findings, 0);

    apply(&mut s, DELETE_SHEET, json!({"sheet": sensor.id()}));
    s.execute(erc::RUN, &json!({})).unwrap();
    let promoted = s.erc_report().unwrap().0;
    let promoted_pairing = promoted.hierarchy_pairing().unwrap();
    assert_eq!(promoted_pairing.total_findings, 1);
    assert_eq!(promoted_pairing.findings[0].rule, UNMATCHED_HIERARCHICAL_LABEL);
    assert_eq!(promoted_pairing.findings[0].name, "IRQ");
    assert_eq!(promoted_pairing.findings[0].child.sheet.path, "Frontend");
}

/// A 64-sheet, 6-level hierarchy checks cleanly with byte-identical ERC reports, and detaching
/// a deep leaf reports its single unmatched hierarchical label through `schematic.run_erc`.
#[test]
fn deep_64_sheet_6_level_hierarchy_checks_cleanly_and_reports_detached_leaf() {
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

    assert_eq!(s.project().unwrap().sheets().len(), 64);

    let first = serde_json::to_vec(&s.execute(erc::RUN, &json!({})).unwrap()).unwrap();
    let second = serde_json::to_vec(&s.execute(erc::RUN, &json!({})).unwrap()).unwrap();
    assert_eq!(first, second);
    assert_eq!(s.erc_report().unwrap().0.hierarchy_pairing().unwrap().total_findings, 0);

    // Detach L6 from L5 and verify `schematic.run_erc` reports the single unmatched label.
    let l5 = spine[4];
    let l6 = spine[5];
    let block_id = s.project().unwrap().for_sheet(l5).unwrap().sheet_symbols().iter().find(|b| b.child == l6.id()).unwrap().id;
    apply(&mut s, REMOVE_SHEET, json!({"sheet": l5.id(), "id": format!("sheet-symbol-{block_id}")}));
    s.execute(erc::RUN, &json!({})).unwrap();
    let report = s.erc_report().unwrap().0;
    let after = report.hierarchy_pairing().unwrap();
    assert_eq!(after.total_findings, 1);
    assert_eq!(after.findings[0].rule, UNMATCHED_HIERARCHICAL_LABEL);
    assert_eq!(after.findings[0].name, "SIG_6");
    assert_eq!(*after.findings[0].child.sheet, SheetRef { sheet: l6, name: "L6".into(), path: "L6".into() });
}

/// Multiple unmatched hierarchical labels on the same unparented sheet share one `SheetRef`.
#[test]
fn unmatched_labels_on_one_sheet_share_sheet_ref() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    apply(&mut s, CREATE_SHEET, json!({"name": "Controller"}));
    let sheet = s.project().unwrap().sheets().find(|sheet| sheet.name == "Controller").unwrap().target;
    for i in 0..64 {
        apply(&mut s, ADD_LABEL, json!({"sheet": sheet.id(), "name": format!("SIG_{i}"), "direction": "input", "x_nm": 0, "y_nm": i * 2_540_000}));
    }

    s.execute(erc::RUN, &json!({})).unwrap();
    let report = s.erc_report().unwrap().0;
    let pairing = report.hierarchy_pairing().unwrap();
    assert_eq!(pairing.total_findings, 64);
    assert_eq!(pairing.findings.len(), 64);
    let refs: BTreeSet<_> = pairing.findings.iter().map(|finding| Arc::as_ptr(&finding.child.sheet)).collect();
    assert_eq!(refs.len(), 1);
}

/// Detailed findings are capped at 256 while `total_findings` stays exact and `truncated` is set,
/// verified through `schematic.run_erc` on real unparented sheets.
#[test]
fn report_caps_detailed_findings_at_256_with_exact_total_and_truncation_flag() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();

    for sheet_idx in 0..5 {
        let name = format!("Unparented{sheet_idx}");
        apply(&mut s, CREATE_SHEET, json!({"name": name}));
        let sheet = s.project().unwrap().sheets().find(|sheet| sheet.name == name).unwrap().target;
        for label_idx in 0..60_i64 {
            apply(
                &mut s,
                ADD_LABEL,
                json!({"sheet": sheet.id(), "name": format!("LBL_{sheet_idx}_{label_idx:02}"), "direction": "output", "x_nm": 0, "y_nm": label_idx * 2_540_000}),
            );
        }
    }

    let ran = s.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(s.execute(erc::REPORT, &json!({})).unwrap(), ran);
    let report = s.erc_report().unwrap().0;
    let pairing = report.hierarchy_pairing().unwrap();
    assert_eq!(pairing.total_findings, 300);
    assert_eq!(pairing.findings.len(), MAX_FINDINGS);
    assert!(pairing.truncated);
    assert!(pairing.findings.iter().all(|f| f.rule == UNMATCHED_HIERARCHICAL_LABEL));
    assert!(pairing.findings.windows(2).all(|pair| pair[0].key < pair[1].key));
}
