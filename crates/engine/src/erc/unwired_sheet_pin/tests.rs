use super::*;
use crate::{
    DRAW_WIRE, PLACE_SYMBOL, Session, erc,
    hierarchy::{ADD_LABEL, CREATE_CHILD, REMOVE_SHEET},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Apply one revision-checked edit.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Add child sheet `name` at `x_nm` on `main`, with a resistor whose first pin is wired to a
/// hierarchical label `CTRL`. Returns the child sheet and the label ID, which is also the ID of
/// the sheet pin on `main`.
fn passive_child(session: &mut Session, main: SheetTarget, name: &str, direction: &str, x_nm: i64) -> (SheetTarget, u64) {
    apply(session, CREATE_CHILD, json!({"sheet": main.id(), "name": name, "x_nm": x_nm, "y_nm": 5_080_000}));
    let child = session.project().unwrap().sheets().find(|sheet| sheet.name == name).unwrap().target;
    apply(session, PLACE_SYMBOL, json!({"sheet": child.id(), "definition": "resistor", "x_nm": 0, "y_nm": 0}));
    apply(session, ADD_LABEL, json!({"sheet": child.id(), "name": "CTRL", "direction": direction, "x_nm": 25_400_000, "y_nm": 0}));
    let view = session.project().unwrap().for_sheet(child).unwrap();
    let label = view.hierarchical_labels()[0].id;
    let pin = view.symbols()[0].terminals()[0];
    let ends = json!({"sheet": child.id(), "from": pin.inspect(), "to": WireEndpoint::Label(label).inspect(), "bends": [], "auto_heal": false});
    apply(session, DRAW_WIRE, ends);
    (child, label)
}

/// `Driver` and `Receiver` each wire a resistor to their label `CTRL`; nothing joins the two
/// sheet pins on `Main`. Returns the session, `Main` and both sheet pin IDs.
fn passive_pair() -> (Session, SheetTarget, [u64; 2]) {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let main = session.project().unwrap().sheet_target();
    let (_, driver) = passive_child(&mut session, main, "Driver", "output", 10_160_000);
    let (_, receiver) = passive_child(&mut session, main, "Receiver", "input", 76_200_000);
    (session, main, [driver, receiver])
}

/// Every finding of the report whose `rule` is `unwired_sheet_pin`, in report order.
fn unwired(ran: &Value) -> Vec<Value> {
    let rules = ran["erc_report"]["rules"].as_array().unwrap();
    let lists = rules.iter().filter_map(|run| run["result"].as_object()).flat_map(|result| result.values());
    let findings = lists.filter_map(|report| report["findings"].as_array()).flatten();
    findings.filter(|finding| finding["rule"] == "unwired_sheet_pin").cloned().collect()
}

/// A signal that leaves one child sheet and enters another through passive parts, with the two
/// sheet pins never wired on the parent, gets one warning per sheet pin on the parent sheet.
#[test]
fn passive_sheet_pins_left_unwired_on_the_parent_are_reported_there() {
    let (mut session, main, [driver, receiver]) = passive_pair();
    let project = session.project().unwrap();
    let netlist = project.electrical_connectivity();
    let resistor_nets = netlist.nets.iter().filter(|net| !net.is_empty()).count();
    assert_eq!(resistor_nets, 2, "the two CTRL nets stay apart");

    let ran = session.execute(erc::RUN, &json!({})).unwrap();
    let findings = unwired(&ran);
    assert_eq!(findings.len(), 2, "one warning per unwired sheet pin: {ran}");
    for finding in &findings {
        assert_eq!(finding["severity"], "warning");
        assert_eq!(finding["name"], "CTRL");
        assert_eq!(finding["sheet"], json!(main));
    }
    let labels: Vec<_> = findings.iter().map(|finding| finding["label"].as_str().unwrap().to_owned()).collect();
    assert!(labels.contains(&format!("label-{driver}")) && labels.contains(&format!("label-{receiver}")), "{labels:?}");
}

/// The typed report of the unwired sheet pin rule on the current revision.
fn check_now(session: &Session) -> Report {
    check(session.project().unwrap(), session.revision())
}

/// Connect two endpoints on `sheet` with one straight wire.
fn wire(session: &mut Session, sheet: SheetTarget, from: Value, to: Value) {
    apply(session, DRAW_WIRE, json!({"sheet": sheet.id(), "from": from, "to": to, "bends": [], "auto_heal": false}));
}

/// Each finding addresses its pin on the parent sheet: the sheet, the sheet symbol, the pin and
/// its position there, with the child sheet it leads into. The run changes nothing and two runs
/// give the same bytes.
#[test]
fn findings_address_the_pin_on_the_parent_sheet_and_the_run_is_read_only() {
    let (mut session, main, [driver, receiver]) = passive_pair();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let ran = session.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.execute(erc::REPORT, &json!({})).unwrap(), ran);
    assert_eq!(serde_json::to_vec(&session.execute(erc::RUN, &json!({})).unwrap()).unwrap(), serde_json::to_vec(&ran).unwrap());
    assert_eq!(ran["erc_report"]["rules"][8]["rule"], RULE_ID);
    assert_eq!(ran["erc_report"]["rules"][8]["title"], "Unwired sheet pins");
    assert_eq!(ran["erc_report"]["rules"][8]["total_findings"], 2);

    let (report, status) = session.erc_report().unwrap();
    assert_eq!(status, erc::Status::Current);
    assert_eq!(report.total_errors(), 0, "an unwired sheet pin is a warning");
    let check = report.unwired_sheet_pin().unwrap();
    assert_eq!((check.total_findings, check.truncated, check.revision), (2, false, revision));
    assert!(check.findings.windows(2).all(|pair| pair[0].key < pair[1].key));

    let project = session.project().unwrap();
    let view = project.for_sheet(main).unwrap();
    for (id, child, direction) in [(driver, "Driver", Direction::Output), (receiver, "Receiver", Direction::Input)] {
        let block = view.sheet_symbols().iter().find(|block| view.child_name(block) == child).unwrap();
        let at = view.endpoint_position(WireEndpoint::SheetPin(id)).unwrap();
        let finding = check.findings.iter().find(|finding| finding.label == format!("label-{id}")).unwrap();
        assert_eq!(finding.key, format!("{RULE_ID}/{}/sheet-symbol-{}/label-{id}", main.id(), block.id));
        assert_eq!((finding.rule, finding.severity, finding.name.as_str(), finding.direction), (RULE_ID, "warning", "CTRL", direction));
        assert_eq!((finding.sheet, finding.sheet_symbol.clone(), finding.at), (main, format!("sheet-symbol-{}", block.id), at));
        assert_eq!((finding.child, finding.child_name.as_str()), (view.child_sheet(block.id).unwrap(), child));
    }
}

/// Wiring the two sheet pins together on the parent clears both warnings. Undo makes the report
/// stale, and the next run reports the same two findings under the same keys.
#[test]
fn wiring_the_pins_clears_the_warnings_and_undo_brings_them_back() {
    let (mut session, main, [driver, receiver]) = passive_pair();
    let open = check_now(&session);
    assert_eq!(open.total_findings, 2);

    wire(&mut session, main, WireEndpoint::SheetPin(driver).inspect(), WireEndpoint::SheetPin(receiver).inspect());
    let joined = session.project().unwrap().electrical_connectivity();
    assert_eq!(joined.nets.iter().filter(|net| !net.is_empty()).count(), 1, "the two CTRL nets are now one: {:?}", joined.nets);
    let ran = session.execute(erc::RUN, &json!({})).unwrap();
    assert!(unwired(&ran).is_empty(), "{ran}");
    assert_eq!(ran["erc_report"]["rules"][8]["total_findings"], 0);

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.erc_report().unwrap().1, erc::Status::Stale);
    assert_eq!(session.execute(erc::REPORT, &json!({})).unwrap()["status"], "stale");
    session.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(session.erc_report().unwrap().0.unwired_sheet_pin().unwrap().findings, open.findings);

    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(check_now(&session).total_findings, 0);
}

/// Attachment follows the parent sheet's connectivity. A net label placed on the pin attaches it
/// without a wire. A wire stub attaches it too: its open end is the no-connect rule's finding,
/// and a no-connect marker on that end records that the pin is left open on purpose.
#[test]
fn a_label_on_the_pin_or_a_marked_stub_attaches_it() {
    let (mut session, main, [driver, receiver]) = passive_pair();
    let position = |session: &Session, id| session.project().unwrap().for_sheet(main).unwrap().endpoint_position(WireEndpoint::SheetPin(id)).unwrap();
    let (driver_at, receiver_at) = (position(&session, driver), position(&session, receiver));

    apply(
        &mut session,
        crate::net_labels::ADD,
        json!({"sheet": main.id(), "name": "CTRL_OUT", "style": "local", "x_nm": driver_at.x_nm, "y_nm": driver_at.y_nm}),
    );
    let after_label = check_now(&session);
    assert_eq!(after_label.findings.iter().map(|finding| finding.label.clone()).collect::<Vec<_>>(), [format!("label-{receiver}")]);

    wire(&mut session, main, WireEndpoint::SheetPin(receiver).inspect(), json!({"x_nm": receiver_at.x_nm - 5_080_000, "y_nm": receiver_at.y_nm}));
    assert_eq!(check_now(&session).total_findings, 0);
    let report = erc::run(session.project().unwrap(), session.revision());
    let [dangling] = report.no_connect().unwrap().wire_findings.as_slice() else { panic!("expected the open stub end") };
    assert_eq!((dangling.rule, dangling.appearance.sheet), ("dangling_wire", main));

    apply(&mut session, crate::no_connect::SET, json!({"target": dangling.target, "marked": true}));
    let marked = erc::run(session.project().unwrap(), session.revision());
    assert!(marked.no_connect().unwrap().wire_findings.is_empty());
    assert_eq!(marked.unwired_sheet_pin().unwrap().total_findings, 0);
}

/// A part pin that only shares the sheet pin's position is not a connection in the netlist, so
/// the pin is still reported.
#[test]
fn a_part_pin_that_only_shares_the_position_does_not_attach_the_pin() {
    let (mut session, main, [_, receiver]) = passive_pair();
    let receiver_at = session.project().unwrap().for_sheet(main).unwrap().endpoint_position(WireEndpoint::SheetPin(receiver)).unwrap();
    let child = session.project().unwrap().sheets().find(|sheet| sheet.name == "Receiver").unwrap().target;
    let offset = session.project().unwrap().for_sheet(child).unwrap().symbols()[0].pins()[0];
    let on_pin =
        json!({"sheet": main.id(), "definition": "resistor", "x_nm": receiver_at.x_nm - offset.x_nm, "y_nm": receiver_at.y_nm - offset.y_nm});
    apply(&mut session, PLACE_SYMBOL, on_pin);
    let view = session.project().unwrap().for_sheet(main).unwrap();
    let touching = view.symbols()[0].terminals()[0];
    assert_eq!(view.symbols()[0].pins()[0], receiver_at);
    assert!(session.project().unwrap().electrical_connectivity().net_for(touching).is_none(), "the netlist keeps coincident endpoints apart");
    assert_eq!(check_now(&session).total_findings, 2);
}

/// A waiver takes one pin's warning out of the list and the counts and keeps it in the report
/// with its reason. Renaming the pin makes the waiver stale, so the warning counts again; wiring
/// the pin leaves the waiver without a finding.
#[test]
fn a_waived_pin_is_listed_apart_until_the_pin_changes() {
    let (mut session, main, [driver, receiver]) = passive_pair();
    let key = check_now(&session).findings.iter().find(|finding| finding.label == format!("label-{driver}")).unwrap().key.clone();
    apply(&mut session, erc::waivers::WAIVE, json!({"finding": {"key": key}, "reason": "Driver output is not used on this board"}));

    let waived = erc::run(session.project().unwrap(), session.revision());
    let check = waived.unwired_sheet_pin().unwrap();
    assert_eq!((check.total_findings, check.findings[0].label.clone()), (1, format!("label-{receiver}")));
    assert_eq!((waived.waived.len(), waived.stale_waivers.len()), (1, 0));
    assert_eq!((waived.waived[0].id.key.as_str(), waived.waived[0].reason.as_str()), (key.as_str(), "Driver output is not used on this board"));
    assert!(matches!(&waived.waived[0].finding, erc::waivers::Finding::UnwiredSheetPin(finding) if finding.key == key));
    assert_eq!(check_now(&session).total_findings, 2, "the rule alone counts every finding, waived or not");

    let child = session.project().unwrap().sheets().find(|sheet| sheet.name == "Driver").unwrap().target;
    let at = session.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].at;
    let renamed =
        json!({"sheet": child.id(), "id": format!("label-{driver}"), "name": "CTRL_OUT", "direction": "output", "x_nm": at.x_nm, "y_nm": at.y_nm});
    apply(&mut session, crate::hierarchy::EDIT_LABEL, renamed);
    let changed = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(changed.unwired_sheet_pin().unwrap().total_findings, 2);
    assert!(changed.waived.is_empty());
    assert_eq!(changed.stale_waivers[0].status, erc::waivers::Stale::Changed);

    wire(&mut session, main, WireEndpoint::SheetPin(driver).inspect(), WireEndpoint::SheetPin(receiver).inspect());
    let wired = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(wired.unwired_sheet_pin().unwrap().total_findings, 0);
    assert_eq!(wired.stale_waivers[0].status, erc::waivers::Stale::NotFound);
}

/// A label is reported by one rule only. While its sheet is placed, its parent pin can be
/// unwired; once the sheet symbol is removed there is no pin, and the label is unmatched.
#[test]
fn a_label_is_never_both_unmatched_and_an_unwired_pin() {
    let (mut session, main, [driver, receiver]) = passive_pair();
    let placed = erc::run(session.project().unwrap(), session.revision());
    assert_eq!((placed.hierarchy_pairing().unwrap().total_findings, placed.unwired_sheet_pin().unwrap().total_findings), (0, 2));

    let view = session.project().unwrap().for_sheet(main).unwrap();
    let block = view.sheet_symbols().iter().find(|block| view.child_name(block) == "Driver").unwrap().id;
    apply(&mut session, REMOVE_SHEET, json!({"sheet": main.id(), "id": format!("sheet-symbol-{block}")}));
    let detached = erc::run(session.project().unwrap(), session.revision());
    let [unmatched] = detached.hierarchy_pairing().unwrap().findings.as_slice() else { panic!("expected the detached label") };
    assert_eq!(unmatched.child.label, format!("label-{driver}"));
    let [unwired] = detached.unwired_sheet_pin().unwrap().findings.as_slice() else { panic!("expected the Receiver pin") };
    assert_eq!(unwired.label, format!("label-{receiver}"));
}

/// Detailed findings are capped at 256 while `total_findings` stays exact, `truncated` is set and
/// a waiver still reaches a pin beyond the list.
#[test]
fn the_report_caps_details_at_256_with_an_exact_total() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let main = session.project().unwrap().sheet_target();
    for index in 0..5_i64 {
        let name = format!("Block{index}");
        apply(&mut session, CREATE_CHILD, json!({"sheet": main.id(), "name": name, "x_nm": index * 50_800_000, "y_nm": 0}));
        let child = session.project().unwrap().sheets().find(|sheet| sheet.name == name).unwrap().target;
        for pin in 0..60_i64 {
            let label =
                json!({"sheet": child.id(), "name": format!("SIG_{index}_{pin:02}"), "direction": "input", "x_nm": 0, "y_nm": pin * 2_540_000});
            apply(&mut session, ADD_LABEL, label);
        }
    }
    let all = check_now(&session);
    assert_eq!((all.total_findings, all.findings.len(), all.truncated), (300, MAX_FINDINGS, true));
    assert!(all.findings.windows(2).all(|pair| pair[0].key < pair[1].key));
    let ran = session.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(ran["erc_report"]["rules"][8]["total_findings"], 300);
    assert_eq!(ran["erc_report"]["rules"][8]["truncated"], true);

    // The last label by ID is past the 256 listed keys of its sheet symbol or of an earlier one.
    let view = session.project().unwrap().for_sheet(main).unwrap();
    let listed: std::collections::BTreeSet<_> = all.findings.iter().map(|finding| finding.key.clone()).collect();
    let hidden = view
        .sheet_symbols()
        .iter()
        .flat_map(|block| view.sheet_pins(block).map(move |pin| format!("{RULE_ID}/{}/sheet-symbol-{}/label-{}", main.id(), block.id, pin.label.id)))
        .find(|key| !listed.contains(key))
        .unwrap();
    apply(&mut session, erc::waivers::WAIVE, json!({"finding": {"key": hidden}, "reason": "Spare input"}));
    let waived = erc::run(session.project().unwrap(), session.revision());
    assert_eq!((waived.unwired_sheet_pin().unwrap().total_findings, waived.waived.len()), (299, 1));
}
