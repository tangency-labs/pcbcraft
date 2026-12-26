//! Unit swaps on the synthetic quad amplifier: wires stay, physical pins move, and refusals name
//! what prevents a swap.
use super::{
    GRID_NM,
    swap_groups_tests::{place, quad_symbol},
    swap_units::SWAP_UNITS,
};
use crate::{
    ASSIGN_FOOTPRINT, CONNECT_PINS, CommandError, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, PLACE_SYMBOL, PLACE_UNIT,
    PREVIEW_UPDATE, SET_SYMBOL_FIELDS, Session, net_labels, no_connect,
    persistence::{decode_documents, encode_documents},
    sheets,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Apply one command at the current revision.
fn apply(session: &mut Session, id: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(id, &params).unwrap_or_else(|error| panic!("{id}: {error}"));
}

/// Swap at the current revision.
fn swap(session: &mut Session, symbol: &str, with: &str, dry_run: bool) -> Result<Value, CommandError> {
    let revision = session.revision();
    session.execute(SWAP_UNITS, &json!({"symbol":symbol,"with":with,"dry_run":dry_run,"expected_revision":revision}))
}

/// The symbol ID drawing `unit` of the first component.
fn unit(session: &Session, unit: &str) -> String {
    let project = session.project().unwrap();
    project.all_symbols().find(|symbol| symbol.unit_id() == unit).unwrap().id()
}

/// A quad amplifier with units a, b and power, wired from the output and first input of unit a
/// and the first input of unit b, each to its own named resistor.
fn session() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    place(&mut session, &quad_symbol());
    let part = session.project().unwrap().components().next().unwrap().id();
    for (index, unit) in ["b", "power"].into_iter().enumerate() {
        apply(&mut session, PLACE_UNIT, json!({"component":part,"unit":unit,"x_nm":(index as i64 + 1) * 20 * GRID_NM,"y_nm":0}));
    }
    let (a, b) = (unit(&session, "a"), unit(&session, "b"));
    for (index, (symbol, pin, name)) in [(&a, "1", "OUT_A"), (&a, "2", "IN_A"), (&b, "5", "IN_B")].into_iter().enumerate() {
        let (x, y) = (index as i64 * 20 * GRID_NM, 20 * GRID_NM);
        apply(&mut session, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":y}));
        let resistor = session.project().unwrap().symbols().last().unwrap().clone();
        apply(&mut session, CONNECT_PINS, json!({"from":{"symbol":symbol,"terminal":pin},"to":{"symbol":resistor.id(),"terminal":"1"}}));
        let at = resistor.pins()[0];
        apply(&mut session, net_labels::ADD, json!({"name":name,"style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    }
    session
}

/// The amplifier pins on each named net, as pin numbers.
fn pins_by_net(session: &Session) -> BTreeMap<String, Vec<String>> {
    let project = session.project().unwrap();
    let part = project.components().next().unwrap().id();
    let owners: Vec<_> = project.all_symbols().filter(|symbol| symbol.component_id() == part).collect();
    let graph = project.named_connectivity(true);
    let mut nets = BTreeMap::<String, Vec<String>>::new();
    for terminal in owners.iter().flat_map(|symbol| symbol.terminals()) {
        if let Some(name) = graph.net_index_for(terminal).and_then(|index| graph.net_names(index).first().cloned()) {
            nets.entry(name).or_default().push(terminal.number().to_owned());
        }
    }
    nets
}

/// Give every part a footprint, put the quad package on the board and accept the schematic as it is.
fn place_package(session: &mut Session) {
    let part = session.project().unwrap().components().next().unwrap().id();
    let mapping: BTreeMap<_, _> = (1..=14).map(|pin| (pin.to_string(), pin.to_string())).collect();
    apply(
        session,
        ASSIGN_FOOTPRINT,
        json!({"component":part,"library":"swap-tests","definition":"quad-package","definition_revision":1,"mapping":mapping}),
    );
    let others: Vec<_> = session.project().unwrap().components().map(|other| other.id()).filter(|other| *other != part).collect();
    let chip = crate::board::definition::basic_components("resistor-0402").unwrap();
    for other in others {
        let choice =
            json!({"component":other,"library":chip.library,"definition":chip.id,"definition_revision":chip.revision,"mapping":{"1":"1","2":"2"}});
        apply(session, ASSIGN_FOOTPRINT, choice);
    }
    apply(session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":part,"x_nm":0,"y_nm":0}));
    apply(session, INITIALIZE_UPDATE_BASELINE, json!({}));
}

/// Swapping moves the pin numbers behind both drawings and leaves wires, labels, poses and net
/// identities alone. The dry run reports the same change without editing, one Undo restores the
/// exact project, a saved swap reopens unchanged, and a second swap returns to the start.
#[test]
fn a_swap_moves_pins_and_keeps_the_drawing() {
    let mut session = session();
    place_package(&mut session);
    apply(&mut session, PREVIEW_UPDATE, json!({}));
    assert!(session.cached_board_update().unwrap().changes.is_noop());
    let (a, b) = (unit(&session, "a"), unit(&session, "b"));
    let before = session.snapshot().unwrap();
    let saved = encode_documents(before.clone()).unwrap();
    let revision = session.revision();
    assert_eq!(pins_by_net(&session), BTreeMap::from([("IN_A", vec!["2"]), ("IN_B", vec!["5"]), ("OUT_A", vec!["1"])].map(owned)));

    let preview = swap(&mut session, &a, &b, true).unwrap();
    assert_eq!((session.revision(), &preview["dry_run"]), (revision, &json!(true)));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    let report = &preview["unit_swap"];
    assert_eq!(report["shared_pins"], json!(["13"]));
    assert_eq!((&report["units"][0]["from_unit"], &report["units"][0]["to_unit"]), (&json!("a"), &json!("b")));
    let pins = report["pins"].as_array().unwrap();
    assert_eq!(pins.len(), 6);
    assert_eq!(pins[1], json!({"symbol":a,"from":"2","to":"5","from_pads":["2"],"to_pads":["5"],"net":"IN_A"}));
    assert_eq!(pins[4], json!({"symbol":b,"from":"5","to":"2","from_pads":["5"],"to_pads":["2"],"net":"IN_B"}));

    let applied = swap(&mut session, &a, &b, false).unwrap();
    assert_eq!(applied["unit_swap"], *report);
    assert_eq!(session.revision(), revision + 1);
    assert_eq!(pins_by_net(&session), BTreeMap::from([("IN_A", vec!["5"]), ("IN_B", vec!["2"]), ("OUT_A", vec!["4"])].map(owned)));
    let after = session.snapshot().unwrap();
    assert_eq!((unit(&session, "a"), unit(&session, "b")), (b.clone(), a.clone()));
    for (old, new) in before.symbols().iter().zip(after.symbols()) {
        assert_eq!((old.id(), old.position, old.turns(), old.is_mirrored()), (new.id(), new.position, new.turns(), new.is_mirrored()));
        assert_eq!(old.pins(), new.pins());
    }
    let paths = |project: &crate::Project| project.wires().iter().map(|wire| (wire.id(), project.wire_path(wire))).collect::<Vec<_>>();
    assert_eq!(paths(&before), paths(&after));
    let ids = |project: &crate::Project| {
        let rows = project.inspect_net_registry().unwrap()["nets"].as_array().unwrap().clone();
        rows.iter().map(|row| (row["name"].to_string(), row["id"].clone())).collect::<BTreeMap<_, _>>()
    };
    assert_eq!(ids(&before).len(), 3);
    assert_eq!(ids(&before), ids(&after), "each net keeps its identity");

    let documents = encode_documents(after).unwrap();
    assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), documents);

    // The accepted board is untouched, so the reviewed update offers the pad changes.
    apply(&mut session, PREVIEW_UPDATE, json!({}));
    assert!(!session.cached_board_update().unwrap().changes.is_noop());
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    swap(&mut session, &a, &b, false).unwrap();
    swap(&mut session, &b, &a, false).unwrap();
    assert_eq!(pins_by_net(&session), BTreeMap::from([("IN_A", vec!["2"]), ("IN_B", vec!["5"]), ("OUT_A", vec!["1"])].map(owned)));
}

/// Own a net name and its pins.
fn owned((name, pins): (&str, Vec<&str>)) -> (String, Vec<String>) {
    (name.to_owned(), pins.into_iter().map(str::to_owned).collect())
}

/// Units on two sheets swap in one step, without a sheet target.
#[test]
fn units_on_two_sheets_swap() {
    let mut session = session();
    let part = session.project().unwrap().components().next().unwrap().id();
    apply(&mut session, sheets::CREATE_SHEET, json!({"name":"Second"}));
    let second = session.project().unwrap().sheets().nth(1).unwrap().target.id();
    apply(&mut session, PLACE_UNIT, json!({"sheet":second,"component":part,"unit":"c","x_nm":0,"y_nm":0}));
    let (a, c) = (unit(&session, "a"), unit(&session, "c"));
    let report = swap(&mut session, &a, &c, false).unwrap()["unit_swap"].clone();
    assert_eq!(report["units"][1]["sheet"], json!(second));
    assert_eq!((unit(&session, "a"), unit(&session, "c")), (c, a));
    assert_eq!(pins_by_net(&session)["OUT_A"], ["7"]);
}

/// Only units in one declared gate group are offered.
#[test]
fn only_declared_equivalent_units_are_offered() {
    let session = session();
    let (a, b) = (unit(&session, "a"), unit(&session, "b"));
    let project = session.project().unwrap();
    assert_eq!(project.swappable_units(&a), [(b, "U1 B".to_owned())]);
    assert!(project.swappable_units(&unit(&session, "power")).is_empty());
    assert!(project.swappable_units("symbol-999").is_empty());

    let mut symbol = quad_symbol();
    symbol["format"] = json!(crate::library::SYMBOL_FORMAT_V4);
    symbol.as_object_mut().unwrap().remove("swap_groups");
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    place(&mut session, &symbol);
    assert!(session.project().unwrap().swappable_units(&unit(&session, "a")).is_empty());
}

/// Every refusal names its reason, and neither a dry run nor an apply edits the project.
#[test]
fn refusals_name_the_reason_and_change_nothing() {
    type Change = fn(&mut Session, &str);
    let cases: [(Change, &str, &str, &str); 7] = [
        (|_, _| {}, "a", "a", "two different units"),
        (|_, _| {}, "a", "power", "does not declare units a and power equivalent"),
        (|_, _| {}, "a", "symbol-999", "Unknown symbol"),
        (
            |session, _| {
                let digest = {
                    let definition = session.libraries().latest_symbol("swap-tests", "quad-amp").unwrap();
                    crate::library::sources::symbol_digest(&definition).unwrap()
                };
                apply(
                    session,
                    PLACE_SYMBOL,
                    json!({"library":"swap-tests","definition":"quad-amp","definition_revision":1,"definition_digest":digest,"unit":"c","x_nm":0,"y_nm":-20 * GRID_NM}),
                );
            },
            "a",
            "c",
            "different components",
        ),
        (
            |session, _| {
                let symbol = unit(session, "b");
                apply(session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"U1","value":"Quad","designator_locked":true}));
            },
            "a",
            "b",
            "locked designator",
        ),
        (
            |session, part| apply(session, no_connect::SET, json!({"target":{"part":part,"terminal":"6"},"marked":true})),
            "a",
            "b",
            "Pin 6 of U1 has a no-connect mark",
        ),
        (
            |session, part| apply(session, no_connect::SET, json!({"target":{"part":part,"terminal":"3"},"marked":true})),
            "a",
            "b",
            "Pin 3 of U1 has a no-connect mark",
        ),
    ];
    for (change, from, to, message) in cases {
        let mut session = session();
        let part = session.project().unwrap().components().next().unwrap().id();
        change(&mut session, &part);
        let id = |name: &str| if name.starts_with("symbol-") { name.to_owned() } else { unit(&session, name) };
        let (from, to) = (id(from), id(to));
        let before = session.snapshot().unwrap();
        for dry_run in [true, false] {
            let error = swap(&mut session, &from, &to, dry_run).unwrap_err().to_string();
            assert!(error.contains(message), "{message}: {error}");
        }
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
}

/// A mark on a pin both units share, or on another unit, does not prevent a swap: neither pin
/// changes its number.
#[test]
fn marks_on_unchanged_pins_do_not_prevent_a_swap() {
    let mut session = session();
    let part = session.project().unwrap().components().next().unwrap().id();
    for pin in ["13", "14"] {
        apply(&mut session, no_connect::SET, json!({"target":{"part":part,"terminal":pin},"marked":true}));
    }
    let (a, b) = (unit(&session, "a"), unit(&session, "b"));
    swap(&mut session, &a, &b, false).unwrap();
    let marks: Vec<_> = session.project().unwrap().components().next().unwrap().no_connects.keys().cloned().collect();
    assert_eq!(marks, ["13", "14"]);
}

/// A selected alternate function on a pin that would change prevents the swap by name.
#[test]
fn a_selected_alternate_function_prevents_a_swap() {
    let mut symbol = quad_symbol();
    symbol["terminals"][1]["name"] = json!("INPUT");
    symbol["terminals"][1]["alternates"] = json!([{"name":"SENSE","electrical_type":"input"}]);
    for unit in 0..2 {
        symbol["units"][unit]["pins"][1]["appearance"] = json!({
            "orientation":"right","length_nm":GRID_NM,"style":"line","show_name":true,"show_number":true,
            "name_height_nm":1_000_000,"number_height_nm":1_000_000
        });
    }
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    place(&mut session, &symbol);
    let part = session.project().unwrap().components().next().unwrap().id();
    apply(&mut session, PLACE_UNIT, json!({"component":part,"unit":"b","x_nm":20 * GRID_NM,"y_nm":0}));
    apply(&mut session, crate::pin_functions::SET, json!({"target":{"part":part,"terminal":"2"},"function":"SENSE"}));
    let (a, b) = (unit(&session, "a"), unit(&session, "b"));
    let error = swap(&mut session, &a, &b, false).unwrap_err().to_string();
    assert!(error.contains("Pin 2 of U1 uses the alternate function SENSE"), "{error}");
}

/// Declared units whose pins are drawn at other places are refused, since the wires could not
/// stay on them.
#[test]
fn units_drawn_differently_are_refused() {
    let mut symbol = quad_symbol();
    symbol["units"][1]["pins"][0]["at_nm"] = json!([2 * GRID_NM, 0]);
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    place(&mut session, &symbol);
    let part = session.project().unwrap().components().next().unwrap().id();
    apply(&mut session, PLACE_UNIT, json!({"component":part,"unit":"b","x_nm":20 * GRID_NM,"y_nm":0}));
    let (a, b) = (unit(&session, "a"), unit(&session, "b"));
    let error = swap(&mut session, &a, &b, true).unwrap_err().to_string();
    assert!(error.contains("drawn differently"), "{error}");
}

/// Probes, accepted open pins and decoupling ties stay with the drawn pin and its net, and Undo
/// restores them.
#[test]
fn probes_waivers_and_ties_follow_the_drawn_pin() {
    let mut session = session();
    let part = session.project().unwrap().components().next().unwrap().id();
    let (a, b) = (unit(&session, "a"), unit(&session, "b"));
    let sheet = session.project().unwrap().sheet_target().id();
    let pin = |symbol: &str, number: &str| json!({"symbol":symbol,"number":number});
    let configuration = json!({"probes":[
        {"anchor":{"Pin":pin(&a, "1")},"reading":{"PinCurrent":pin(&a, "1")}},
        {"anchor":{"Pin":pin(&b, "5")},"reading":{"Differential":[{"Pin":pin(&a, "2")},{"Pin":pin(&a, "13")}]}}
    ]});
    apply(&mut session, crate::simulation_setup::SET_SETUP, json!({"sheet":sheet,"configuration":configuration}));
    let key = |pin: &str| format!("unconnected_pin/{part}/{pin}");
    apply(&mut session, crate::erc::waivers::WAIVE, json!({"finding":{"key":key("3")},"reason":"Spare input"}));
    let capacitor = session.project().unwrap().components().last().unwrap().id();
    apply(&mut session, crate::decoupling::EDIT, json!({"ties":[{"capacitor":capacitor,"part":part,"pins":["1","13"]}]}));
    let before = encode_documents(session.snapshot().unwrap()).unwrap();

    swap(&mut session, &a, &b, false).unwrap();
    let project = session.snapshot().unwrap();
    let probes = serde_json::to_value(&project.simulation_setup().unwrap().probes).unwrap();
    assert_eq!(
        probes,
        json!([
            {"anchor":{"Pin":pin(&a, "4")},"reading":{"PinCurrent":pin(&a, "4")}},
            {"anchor":{"Pin":pin(&b, "2")},"reading":{"Differential":[{"Pin":pin(&a, "5")},{"Pin":pin(&a, "13")}]}}
        ])
    );
    let waived: Vec<_> = project.erc_waivers.iter().map(|waiver| waiver.finding.key.clone()).collect();
    assert_eq!(waived, [key("6")]);
    session.apply(crate::erc::RUN, &json!({})).unwrap();
    let (report, _) = session.erc_report().unwrap();
    let covered: Vec<_> = report.waived.iter().map(|entry| entry.id.key.clone()).collect();
    assert_eq!(covered, [key("6")]);
    assert_eq!(report.stale_waivers, []);
    assert_eq!(project.decoupling.ties[0].pins, ["13", "4"]);
    let after = encode_documents(project).unwrap();
    assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);

    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}
