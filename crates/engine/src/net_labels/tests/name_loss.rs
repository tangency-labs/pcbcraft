//! A named net left connected but unnamed is reported by the edit's reply (#914).
use super::*;

/// Two resistors whose first pins carry a local VIN label each and are joined by a wire.
/// Returns the session, the sheet, both pins and both label IDs.
fn wired_vin() -> (Session, SheetTarget, Terminal, Terminal, String, String) {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let a = resistor(&mut s, sheet, 0);
    let b = resistor(&mut s, sheet, 20 * G);
    let first = label(&mut s, sheet, a, "VIN", "local");
    let second = label(&mut s, sheet, b, "VIN", "local");
    apply(&mut s, CONNECT_PINS, json!({"from":a.inspect(),"to":b.inspect()}));
    (s, sheet, a, b, first, second)
}

/// Execute `command` at the current revision and return its reply.
fn execute(s: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap()
}

/// Deleting one of two labels keeps the name and reports nothing. Deleting the last one reports
/// the old name, the generated name and both IDs, in a dry run without changing anything, in
/// the applied reply, and through `take_net_names_lost` after a plain `apply`.
#[test]
fn deleting_the_last_label_of_a_wired_net_reports_the_lost_name() {
    let (mut s, _, a, b, first, second) = wired_vin();
    let reply = execute(&mut s, DELETE, json!({"id":first}));
    assert!(reply.get("net_names_lost").is_none(), "the other VIN label keeps the name");

    let revision = s.revision();
    let preview = execute(&mut s, DELETE, json!({"id":second,"dry_run":true}));
    assert_eq!(s.revision(), revision);
    assert_eq!(preview["net_names_lost"][0]["net"], "VIN");

    let reply = execute(&mut s, DELETE, json!({"id":second}));
    let lost = reply["net_names_lost"].as_array().unwrap();
    assert_eq!(lost.len(), 1);
    assert_eq!(lost[0]["net"], "VIN");
    assert_eq!(lost[0]["names"], json!(["VIN"]));
    let graph = s.project().unwrap().electrical_connectivity();
    let row = graph.net_index_for(a).unwrap();
    assert_eq!(graph.net_index_for(b), Some(row), "the wire still joins both pins");
    assert_eq!(lost[0]["new_net"], graph.net_name(row));
    assert_ne!(lost[0]["new_net"], "VIN");
    let message = lost[0]["message"].as_str().unwrap();
    assert!(message.starts_with("Net VIN no longer has a label or power symbol"), "{message}");
    let id_changed = !lost[0]["id"].is_null() && !lost[0]["new_id"].is_null() && lost[0]["id"] != lost[0]["new_id"];
    assert_eq!(message.contains("new net ID"), id_changed, "{message}");
    assert!(s.take_net_names_lost().is_empty(), "the reply took the record");

    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(s.take_net_names_lost().is_empty(), "Undo restores the label and reports nothing");
    let params = json!({"id":second,"expected_revision":s.revision()});
    s.apply(DELETE, &params).unwrap();
    let lost = s.take_net_names_lost();
    assert_eq!(lost.len(), 1);
    assert_eq!(lost[0].name, "VIN");
    assert!(s.take_net_names_lost().is_empty());
}

/// Nothing is reported when no wired continuation is left unnamed: a label-only net loses a
/// label and leaves its pins unconnected, a part is deleted while its pin's label remains, or
/// an edit leaves every name in place.
#[test]
fn edits_that_leave_no_unnamed_continuation_report_nothing() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let a = resistor(&mut s, sheet, 0);
    let b = resistor(&mut s, sheet, 20 * G);
    let only = label(&mut s, sheet, a, "SENSE", "local");
    label(&mut s, sheet, b, "SENSE", "local");
    let reply = execute(&mut s, DELETE, json!({"id":only}));
    assert!(reply.get("net_names_lost").is_none());

    let (mut s, _, a, b, _, _) = wired_vin();
    let reply = execute(&mut s, DELETE_SYMBOL, json!({"symbol":b.inspect()["symbol"]}));
    assert!(reply.get("net_names_lost").is_none(), "{reply}");
    let reply = execute(&mut s, MOVE_SYMBOL, json!({"symbol":a.inspect()["symbol"],"x_nm":0,"y_nm":8*G}));
    assert!(reply.get("net_names_lost").is_none());
    assert!(s.take_net_names_lost().is_empty());
}

/// The message names a new net ID only when the continuing net's ID is known.
#[test]
fn the_message_claims_a_new_id_only_when_it_is_known() {
    let [before, other] = [uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2)];
    for (id, new_id, changed) in
        [(Some(before), Some(other), true), (Some(before), Some(before), false), (Some(before), None, false), (None, Some(other), false)]
    {
        let loss =
            crate::net_labels::name_loss::NetNameLoss { name: "VIN".into(), names: vec!["VIN".into()], id, new_name: "Net-(R1-1)".into(), new_id };
        assert_eq!(loss.message().contains("new net ID"), changed, "{id:?} {new_id:?}");
    }
}

/// Moving the last label off its wire reports the lost name, through the selection move the
/// editor uses.
#[test]
fn moving_the_last_label_off_its_wire_reports_the_lost_name() {
    let (mut s, _, _, _, first, second) = wired_vin();
    execute(&mut s, DELETE, json!({"id":first}));
    let mut items = crate::selection::Selection::default();
    items.net_labels.insert(second);
    let reply = execute(&mut s, crate::MOVE_ITEMS, json!({"items":items,"dx_nm":0,"dy_nm":40 * G,"disconnect":true}));
    assert_eq!(reply["net_names_lost"][0]["net"], "VIN", "{reply}");
}

/// Two resistors joined by a wire, with the only GND symbol on the first pin. Returns the
/// session, the sheet, both pins and the power symbol's ID.
fn wired_gnd() -> (Session, SheetTarget, Terminal, Terminal, String) {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let a = resistor(&mut s, sheet, 0);
    let b = resistor(&mut s, sheet, 20 * G);
    apply(&mut s, CONNECT_PINS, json!({"from":a.inspect(),"to":b.inspect()}));
    let at = s.project().unwrap().for_sheet(sheet).unwrap().terminal_position(a).unwrap();
    let gnd = s.libraries().latest_symbol("power", "gnd").unwrap();
    apply(
        &mut s,
        PLACE_SYMBOL,
        json!({"library":"power","definition":"gnd","definition_revision":gnd.revision(),"definition_digest":library::sources::symbol_digest(&gnd).unwrap(),"x_nm":at.x_nm,"y_nm":at.y_nm}),
    );
    let symbol = s.project().unwrap().for_sheet(sheet).unwrap().symbols().last().unwrap().id();
    let graph = s.project().unwrap().electrical_connectivity();
    assert_eq!(graph.net_name(graph.net_index_for(a).unwrap()), "GND");
    (s, sheet, a, b, symbol)
}

/// Deleting the only power symbol of a wired net reports the rail's name, through the same
/// symbol deletion the editor uses.
#[test]
fn deleting_the_last_power_symbol_reports_the_rail() {
    let (mut s, _, _, _, symbol) = wired_gnd();
    let reply = execute(&mut s, DELETE_SYMBOL, json!({"symbol":symbol}));
    assert_eq!(reply["net_names_lost"][0]["net"], "GND", "{reply}");
}

/// A power symbol moved off its wire still names its own pin, which does not name the pins it
/// left. A label on the wire does, and then nothing is reported.
#[test]
fn moving_the_last_power_symbol_off_its_wire_reports_the_rail() {
    let moves = |s: &Session, symbol: &str| {
        let items = crate::selection::Selection::one_symbol(symbol.into());
        let at = s.project().unwrap().symbols().iter().find(|s| s.id() == symbol).unwrap().position;
        [
            (crate::MOVE_ITEMS, json!({"items":items,"dx_nm":0,"dy_nm":40 * G,"disconnect":true})),
            (crate::MOVE_SYMBOL, json!({"symbol":symbol,"x_nm":at.x_nm,"y_nm":at.y_nm + 40 * G,"disconnect":true})),
        ]
    };
    for index in 0..2 {
        let (mut s, _, a, b, symbol) = wired_gnd();
        let (command, params) = moves(&s, &symbol)[index].clone();
        let reply = execute(&mut s, command, params);
        assert_eq!(reply["net_names_lost"][0]["net"], "GND", "{command}: {reply}");
        let graph = s.project().unwrap().electrical_connectivity();
        let row = graph.net_index_for(a).unwrap();
        assert_eq!(graph.net_index_for(b), Some(row));
        assert_eq!(reply["net_names_lost"][0]["new_net"], graph.net_name(row));

        let (mut s, sheet, _, b, symbol) = wired_gnd();
        label(&mut s, sheet, b, "GND", "global");
        let (command, params) = moves(&s, &symbol)[index].clone();
        let reply = execute(&mut s, command, params);
        assert!(reply.get("net_names_lost").is_none(), "{command}: {reply}");
    }
}
