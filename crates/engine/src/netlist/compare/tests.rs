use super::*;
use crate::{
    APPLY_UPDATE, ASSIGN_FOOTPRINT, PLACE_FOOTPRINT, PLACE_RESISTOR, PREVIEW_UPDATE, SET_FOOTPRINT_TRANSFORM,
    board::definition::basic_components,
    netlist::{
        EXPORT_BOARD_NETLIST, EXPORT_NETLIST,
        tests::{Fixture, apply, fixture, terminal, wire},
    },
};
use serde_json::json;
use std::sync::Arc;

/// The exported text of the fixture's project netlist, read through the execute path.
fn exported(s: &mut Session) -> String {
    s.execute(EXPORT_NETLIST, &json!({})).unwrap()["netlist"]["files"][0]["contents"].as_str().unwrap().to_owned()
}

/// Compare a file with the open design through the shared command path, checking that it edits nothing.
fn run(s: &mut Session, text: &str) -> Value {
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let result = s.execute(COMPARE_NETLIST, &json!({"netlist":text})).unwrap();
    assert_eq!(result["revision"], json!(revision));
    assert_eq!(s.apply(COMPARE_NETLIST, &json!({"netlist":text})).unwrap(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    result["comparison"].clone()
}

/// The index of the net listing a terminal.
fn net_of(document: &Value, part: &str, terminal: &str) -> usize {
    document["nets"]
        .as_array()
        .unwrap()
        .iter()
        .position(|net| net["terminals"].as_array().unwrap().iter().any(|t| t["part"] == part && t["terminal"] == terminal))
        .unwrap()
}

/// Move one terminal from its net to the end of another net's list.
fn move_terminal(document: &mut Value, part: &str, terminal: &str, to: usize) {
    let from = net_of(document, part, terminal);
    let list = document["nets"][from]["terminals"].as_array_mut().unwrap();
    let index = list.iter().position(|t| t["part"] == part && t["terminal"] == terminal).unwrap();
    let moved = list.remove(index);
    document["nets"][to]["terminals"].as_array_mut().unwrap().push(moved);
}

/// Read the ordered kind labels from a serialized list of differences or notes.
fn kinds(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().map(|entry| entry["kind"].as_str().unwrap()).collect()
}

/// Done test: a file read back unchanged matches the design with equal counts, and a copy with
/// one terminal moved to another net fails with one difference naming that terminal, the net
/// it is on in the design and the net the file puts it on.
#[test]
fn edited_copy_with_one_terminal_on_another_net_fails_naming_that_terminal() {
    let Fixture { mut session, u1, .. } = fixture();
    let text = exported(&mut session);
    let same = run(&mut session, &text);
    assert_eq!(same["matches"], true);
    assert_eq!(same["identical"], true);
    assert_eq!(same["differences"], json!([]));
    assert_eq!(same["notes"], json!([]));
    assert_eq!(same["expected"], same["found"]);
    assert_eq!(same["expected"], json!({"components":3,"terminals":10,"nets":4,"connections":8,"unconnected":2}));

    let original: Value = serde_json::from_str(&text).unwrap();
    let (from, to) = (net_of(&original, &u1, "2"), net_of(&original, &u1, "1"));
    assert_ne!(from, to);
    let mut edited = original.clone();
    move_terminal(&mut edited, &u1, "2", to);
    let result = run(&mut session, &edited.to_string());
    assert_eq!(result["matches"], false);
    assert_eq!(result["identical"], false);
    assert_eq!(kinds(&result["differences"]), vec!["terminal_moved"]);
    let moved = &result["differences"][0];
    assert_eq!(moved["part"], json!(u1));
    assert_eq!(moved["terminal"], "2");
    let net = |index: usize| json!({"net":{"id":original["nets"][index]["id"],"index":index}});
    assert_eq!(moved["expected"], net(from));
    assert_eq!(moved["found"], net(to));
    assert_eq!(result["notes"], json!([]));
    assert_eq!(result["found"]["connections"], result["expected"]["connections"], "a move keeps the counts");

    // Without persistent IDs the nets pair by shared terminals and the same terminal is named.
    for net in edited["nets"].as_array_mut().unwrap() {
        net["id"] = Value::Null;
    }
    let result = run(&mut session, &edited.to_string());
    assert_eq!(kinds(&result["differences"]), vec!["terminal_moved"]);
    let moved = &result["differences"][0];
    assert_eq!((&moved["part"], &moved["terminal"]), (&json!(u1), &json!("2")));
    assert_eq!(moved["expected"], net(from));
    assert_eq!(moved["found"], json!({"net":{"id":null,"index":to}}));
    assert_eq!(result["notes"][to]["expected_net"], to);
    assert_eq!(result["notes"][to]["found_net"], to);
    assert!(kinds(&result["notes"]).iter().all(|kind| *kind == "net_id_changed"));
    assert_eq!(result["notes"].as_array().unwrap().len(), 4);
}

/// A net that got a new persistent ID and gained pins since the file was written is still one net: the
/// new ID is a note next to the gained pin, whether that pin was free before or came with a new part.
#[test]
fn an_id_change_is_reported_for_a_net_that_also_gained_pins() {
    let Fixture { mut session, .. } = fixture();
    let now: Value = serde_json::from_str(&exported(&mut session)).unwrap();
    let index = now["nets"]
        .as_array()
        .unwrap()
        .iter()
        .position(|net| net["terminals"][0]["part"] != net["terminals"].as_array().unwrap().last().unwrap()["part"])
        .unwrap();
    let old = "11111111-2222-4333-8444-555555555555";
    for new_part in [false, true] {
        let mut before = now.clone();
        before["nets"][index]["id"] = json!(old);
        let gained = before["nets"][index]["terminals"].as_array_mut().unwrap().pop().unwrap();
        if new_part {
            let part = &gained["part"];
            before["components"].as_array_mut().unwrap().retain(|component| component["id"] != *part);
            before["unconnected"].as_array_mut().unwrap().retain(|terminal| terminal["part"] != *part);
            for net in before["nets"].as_array_mut().unwrap() {
                net["terminals"].as_array_mut().unwrap().retain(|terminal| terminal["part"] != *part);
            }
        } else {
            before["unconnected"].as_array_mut().unwrap().push(gained.clone());
        }
        let result = run(&mut session, &before.to_string());
        assert_eq!(result["matches"], false);
        let expected = if new_part { "part_missing" } else { "terminal_moved" };
        assert!(kinds(&result["differences"]).contains(&expected), "{result}");
        assert!(!kinds(&result["differences"]).iter().any(|kind| matches!(*kind, "net_missing" | "net_extra" | "net_id_changed")), "{result}");
        let notes = result["notes"].as_array().unwrap();
        let note = notes.iter().find(|note| note["kind"] == "net_id_changed").unwrap();
        assert_eq!((&note["expected_net"], &note["expected"], &note["found"]), (&json!(index), &now["nets"][index]["id"], &json!(old)));
        let changes = result["net_changes"].as_array().unwrap();
        let change = changes.iter().find(|change| change["expected_net"] == json!(index)).unwrap();
        assert!(change["gained"].as_array().unwrap().contains(&json!({"part":gained["part"],"terminal":gained["terminal"]})), "{change}");
    }
}

/// Renamed nets and reordered lists leave connectivity alone: the copy matches, is not
/// identical, and the renames and changed value are notes.
#[test]
fn names_and_order_alone_are_notes() {
    let Fixture { mut session, .. } = fixture();
    let text = exported(&mut session);
    let mut edited: Value = serde_json::from_str(&text).unwrap();
    let old = edited["nets"][1]["name"].clone();
    edited["nets"][1]["name"] = json!("RENAMED");
    edited["nets"][1]["names"] = json!(["RENAMED"]);
    edited["nets"].as_array_mut().unwrap().reverse();
    edited["unconnected"].as_array_mut().unwrap().reverse();
    for net in edited["nets"].as_array_mut().unwrap() {
        net["terminals"].as_array_mut().unwrap().reverse();
    }
    edited["components"][0]["value"] = json!("changed");
    let result = run(&mut session, &edited.to_string());
    assert_eq!(result["matches"], true);
    assert_eq!(result["identical"], false);
    assert_eq!(result["differences"], json!([]));
    assert_eq!(kinds(&result["notes"]), vec!["part_changed", "net_renamed", "net_renamed"]);
    assert_eq!(result["notes"][0]["field"], "value");
    assert_eq!((&result["notes"][1]["expected"], &result["notes"][1]["found"]), (&old, &json!("RENAMED")));
    assert_eq!(result["notes"][2]["field"], "names");
}

/// Each schematic annotation row in the format guide is a note, with its own field name;
/// changing annotation alone preserves counts and connectivity.
#[test]
fn schematic_annotation_rows_are_notes() {
    let Fixture { mut session, .. } = fixture();
    let original: Value = serde_json::from_str(&exported(&mut session)).unwrap();
    let electrical_type = if original["components"][0]["terminals"][0]["electrical_type"] == "input" { "output" } else { "input" };
    let revision = original["components"][0]["definition"]["revision"].as_u64().unwrap() + 1;
    for (path, kind, field, value) in [
        ("/project/name", "header", "project.name", json!("Another project name")),
        ("/components/0/reference", "part_changed", "reference", json!("RENAMED")),
        ("/components/0/value", "part_changed", "value", json!("Another value")),
        ("/components/0/kind", "part_changed", "kind", json!("power")),
        ("/components/0/definition/revision", "part_changed", "definition", json!(revision)),
        ("/components/0/units", "part_changed", "units", json!([])),
        ("/components/0/terminals/0/name", "terminal_changed", "name", json!("Another terminal name")),
        ("/components/0/terminals/0/electrical_type", "terminal_changed", "electrical_type", json!(electrical_type)),
    ] {
        let mut file = original.clone();
        let slot = file.pointer_mut(path).unwrap();
        assert_ne!(*slot, value, "{path} exercises a change");
        *slot = value;
        let result = run(&mut session, &file.to_string());
        assert_eq!(result["matches"], true, "{path}: {result}");
        assert_eq!(result["identical"], false, "{path}");
        assert_eq!(result["expected"], result["found"], "{path}");
        assert_eq!(result["differences"], json!([]), "{path}");
        assert_eq!(kinds(&result["notes"]), vec![kind], "{path}");
        assert_eq!(result["notes"][0]["field"], field, "{path}");
    }
}

/// A terminal moving between a net and `unconnected`, a missing or extra component, terminal or
/// net, and a different project are each differences, named by what changed.
#[test]
fn connectivity_changes_are_differences() {
    let Fixture { mut session, u1, r2, .. } = fixture();
    let text = exported(&mut session);
    let original: Value = serde_json::from_str(&text).unwrap();

    // U1.4 is unconnected in the design and on a net in the file.
    let mut joined = original.clone();
    let open = joined["unconnected"].as_array_mut().unwrap();
    let index = open.iter().position(|t| t["part"] == u1.as_str() && t["terminal"] == "4").unwrap();
    let terminal = open.remove(index);
    joined["nets"][0]["terminals"].as_array_mut().unwrap().push(terminal);
    let result = run(&mut session, &joined.to_string());
    assert_eq!(kinds(&result["differences"]), vec!["terminal_moved"]);
    assert_eq!(result["differences"][0]["expected"], "unconnected");
    assert_eq!(result["differences"][0]["found"]["net"]["index"], 0);

    // R2 is absent from the file along with every terminal it listed; its net keeps U1.6 alone.
    let mut without: Value = original.clone();
    without["components"].as_array_mut().unwrap().retain(|component| component["id"] != r2.as_str());
    for net in without["nets"].as_array_mut().unwrap() {
        net["terminals"].as_array_mut().unwrap().retain(|t| t["part"] != r2.as_str());
    }
    without["unconnected"].as_array_mut().unwrap().retain(|t| t["part"] != r2.as_str());
    let result = run(&mut session, &without.to_string());
    assert_eq!(kinds(&result["differences"]), vec!["part_missing"]);
    assert_eq!(result["differences"][0]["part"], json!(r2));
    assert_eq!(result["found"]["components"], 2);

    // An extra part has its own identity even when its terminal numbers already exist elsewhere.
    let mut with_extra = original.clone();
    let mut part = with_extra["components"][0].clone();
    part["id"] = json!("component-99");
    part["units"] = json!([]);
    with_extra["components"].as_array_mut().unwrap().push(part);
    let result = run(&mut session, &with_extra.to_string());
    assert_eq!(kinds(&result["differences"]), vec!["part_extra"]);
    assert_eq!(result["differences"][0]["part"], "component-99");

    // A terminal only the file lists.
    let mut extra = original.clone();
    let component = extra["components"].as_array_mut().unwrap().iter_mut().find(|c| c["id"] == r2.as_str()).unwrap();
    component["terminals"].as_array_mut().unwrap().push(json!({"terminal":"3","name":null,"electrical_type":"passive"}));
    extra["unconnected"].as_array_mut().unwrap().push(json!({"part":r2,"terminal":"3"}));
    let result = run(&mut session, &extra.to_string());
    assert_eq!(kinds(&result["differences"]), vec!["terminal_extra"]);
    assert_eq!((&result["differences"][0]["part"], &result["differences"][0]["terminal"]), (&json!(r2), &json!("3")));

    // A net only the file has: R2.2 joined with nothing else.
    let mut split = original.clone();
    split["unconnected"].as_array_mut().unwrap().retain(|t| !(t["part"] == r2.as_str() && t["terminal"] == "2"));
    split["nets"].as_array_mut().unwrap().push(json!({"id":null,"name":"LONE","names":["LONE"],"terminals":[{"part":r2,"terminal":"2"}]}));
    let result = run(&mut session, &split.to_string());
    assert_eq!(kinds(&result["differences"]), vec!["terminal_moved", "net_extra"]);
    assert_eq!(result["differences"][1]["found_net"], net_of(&split, &r2, "2"));
    assert!(result["differences"][1].get("expected_net").is_none());

    // The same file claimed by another project does not match.
    let mut foreign = original;
    foreign["project"]["id"] = json!(uuid::Uuid::nil());
    let result = run(&mut session, &foreign.to_string());
    assert_eq!(kinds(&result["differences"]), vec!["project"]);
}

/// A net only the design has is missing, a terminal table only the design has is missing, and
/// another basis is a difference; the pure function needs no session.
#[test]
fn missing_nets_terminals_and_basis_compare_without_a_session() {
    let Fixture { session, u1, .. } = fixture();
    let design = session.project().unwrap().netlist().unwrap().netlist;
    let mut file = design.clone();
    let index = file.nets.iter().position(|net| net.terminals.iter().any(|t| t.part == u1 && t.terminal == "6")).unwrap();
    let net = file.nets.remove(index);
    file.unconnected.extend(net.terminals);
    let result = compare(&design, &file).unwrap();
    assert!(!result.matches);
    assert_eq!((result.differences[2].expected_net, result.differences[2].found_net), (Some(index), None));
    assert_eq!(result.differences.iter().map(|d| d.kind).collect::<Vec<_>>(), vec![Kind::TerminalMoved, Kind::TerminalMoved, Kind::NetMissing]);
    assert_eq!(result.found.unconnected, result.expected.unconnected + 2);

    let mut fewer = design.clone();
    let amplifier = fewer.components.iter_mut().find(|component| component.id == u1).unwrap();
    amplifier.terminals.retain(|terminal| terminal.terminal != "4");
    fewer.unconnected.retain(|t| !(t.part == u1 && t.terminal == "4"));
    let result = compare(&design, &fewer).unwrap();
    assert_eq!(result.differences.iter().map(|d| (d.kind, d.terminal)).collect::<Vec<_>>(), vec![(Kind::TerminalMissing, Some("4"))]);

    let mut accepted = design.clone();
    accepted.basis = Basis::Accepted;
    let result = compare(&design, &accepted).unwrap();
    assert_eq!(result.differences.iter().map(|d| d.kind).collect::<Vec<_>>(), vec![Kind::Basis]);
    assert!(compare(&design, &design).unwrap().identical);
}

/// The reader refuses a terminal listed twice or one its component does not have, and a
/// duplicated component or terminal number; one terminal number in two components is fine.
#[test]
fn reader_refuses_terminals_listed_twice_or_unknown() {
    let Fixture { mut session, u1, r1, .. } = fixture();
    let text = exported(&mut session);
    let original: Value = serde_json::from_str(&text).unwrap();
    let refused = |edit: &dyn Fn(&mut Value)| {
        let mut value = original.clone();
        edit(&mut value);
        Netlist::parse(&value.to_string()).unwrap_err()
    };
    let twice = json!({"part":u1,"terminal":"2"});
    assert!(refused(&|v| v["nets"][0]["terminals"].as_array_mut().unwrap().push(twice.clone())).contains("more than once"));
    assert!(refused(&|v| v["unconnected"].as_array_mut().unwrap().push(twice.clone())).contains("more than once"));
    let unknown = json!({"part":u1,"terminal":"7"});
    assert!(refused(&|v| v["unconnected"].as_array_mut().unwrap().push(unknown.clone())).contains("not in its component's terminal table"));
    let nobody = json!({"part":"component-99","terminal":"1"});
    assert!(refused(&|v| v["nets"][0]["terminals"].as_array_mut().unwrap().push(nobody.clone())).contains("terminal table"));
    assert!(
        refused(&|v| {
            let copy = v["components"][0].clone();
            v["components"].as_array_mut().unwrap().push(copy);
        })
        .contains("listed twice")
    );
    assert!(
        refused(&|v| {
            let copy = v["components"][0]["terminals"][0].clone();
            v["components"][0]["terminals"].as_array_mut().unwrap().push(copy);
        })
        .contains("lists terminal")
    );
    // U1 and R1 both have a terminal 1, and the export lists both.
    let parsed = Netlist::parse(&text).unwrap();
    let ones = parsed.nets.iter().flat_map(|net| &net.terminals).filter(|t| t.terminal == "1" && (t.part == u1 || t.part == r1)).count();
    assert_eq!(ones, 2);
}

/// Persistent net identity must be unique regardless of file order; null IDs may repeat.
#[test]
fn read_back_refuses_duplicate_persistent_net_ids() {
    let Fixture { mut session, .. } = fixture();
    let mut file: Value = serde_json::from_str(&exported(&mut session)).unwrap();
    let id = file["nets"][0]["id"].as_str().unwrap().to_owned();
    assert_ne!(file["nets"][0]["id"], file["nets"][1]["id"]);
    file["nets"][1]["id"] = json!(id);
    for _ in 0..2 {
        let params = json!({"netlist":file.to_string()});
        let error = session.execute(COMPARE_NETLIST, &params).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
        assert!(error.to_string().contains(&format!("net ID {id} is listed twice")), "{error}");
        file["nets"].as_array_mut().unwrap().reverse();
    }
    for net in file["nets"].as_array_mut().unwrap() {
        net["id"] = Value::Null;
    }
    assert_eq!(run(&mut session, &file.to_string())["matches"], true);
}

/// Object records cannot be substituted with arrays even in the correct positional order.
#[test]
fn read_back_refuses_positional_records() {
    let Fixture { mut session, .. } = fixture();
    let original: Value = serde_json::from_str(&exported(&mut session)).unwrap();
    for (path, keys) in [
        ("/project", &["id", "name"][..]),
        ("/components/0/definition", &["library", "id", "revision"]),
        ("/nets/0/terminals/0", &["part", "terminal"]),
        ("/unconnected/0", &["part", "terminal"]),
    ] {
        let mut file = original.clone();
        let slot = file.pointer_mut(path).unwrap();
        *slot = Value::Array(keys.iter().map(|key| slot[*key].clone()).collect());
        let error = session.execute(COMPARE_NETLIST, &json!({"netlist":file.to_string()})).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{path}: {error}");
        assert!(error.to_string().contains("sequence, expected an object"), "{path}: {error}");
    }
}

/// The command refuses a missing, null, non-string, oversized or invalid `netlist` and unknown
/// parameters the same way through execute and apply; text of exactly the size limit is read.
#[test]
fn command_parameters_are_checked_at_their_edges() {
    let mut empty = Session::default();
    let error = empty.execute(COMPARE_NETLIST, &json!({"netlist":"{}"})).unwrap_err();
    assert!(matches!(error, CommandError::Unavailable(_)), "{error}");
    assert!(error.to_string().contains("no project is open"));
    let Fixture { mut session, .. } = fixture();
    let text = exported(&mut session);
    let before = session.snapshot().unwrap();
    let oversized = format!("{text}{}", " ".repeat(MAX_TEXT_BYTES + 1 - text.len()));
    let mut malformed: Value = serde_json::from_str(&text).unwrap();
    let duplicate = malformed["nets"][0]["terminals"][0].clone();
    malformed["unconnected"].as_array_mut().unwrap().push(duplicate);
    for (params, says) in [
        (json!({}), "needs `netlist`"),
        (json!({"netlist":null}), "at most 8 MiB"),
        (json!({"netlist":1}), "at most 8 MiB"),
        (json!({"netlist":true}), "at most 8 MiB"),
        (json!({"netlist":[]}), "at most 8 MiB"),
        (json!({"netlist":{}}), "at most 8 MiB"),
        (json!({"netlist":oversized}), "at most 8 MiB"),
        (json!({"netlist":""}), "invalid netlist"),
        (json!({"netlist":"{}"}), "invalid netlist"),
        (json!({"netlist":malformed.to_string()}), "more than once"),
        (json!({"netlist":text,"extra":true}), "no parameter `extra`"),
    ] {
        let applied = session.apply(COMPARE_NETLIST, &params).unwrap_err();
        assert!(matches!(applied, CommandError::InvalidParams(_)), "{applied}");
        assert!(applied.to_string().contains(says), "{applied} for {params}");
        assert_eq!(session.execute(COMPARE_NETLIST, &params).unwrap_err(), applied);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
    let largest = format!("{text}{}", " ".repeat(MAX_TEXT_BYTES - text.len()));
    assert_eq!(largest.len(), MAX_TEXT_BYTES);
    assert_eq!(run(&mut session, &largest)["matches"], true);
}

/// UTF-8 byte length, rather than character count, bounds input: a valid multibyte document
/// of exactly 8 MiB is accepted, and adding one ASCII whitespace byte is refused before parsing.
#[test]
fn multibyte_text_is_bounded_by_encoded_bytes() {
    let Fixture { mut session, .. } = fixture();
    let mut file: Value = serde_json::from_str(&exported(&mut session)).unwrap();
    file["project"]["name"] = json!("");
    let room = MAX_TEXT_BYTES - file.to_string().len();
    file["project"]["name"] = json!(format!("{}{}", "é".repeat(room / 2), " ".repeat(room % 2)));
    let mut text = file.to_string();
    assert_eq!(text.len(), MAX_TEXT_BYTES);
    assert!(text.chars().count() < MAX_TEXT_BYTES);
    assert_eq!(run(&mut session, &text)["matches"], true);
    text.push(' ');
    assert_eq!(text.len(), MAX_TEXT_BYTES + 1);
    assert!(text.chars().count() < MAX_TEXT_BYTES);
    let before = session.snapshot().unwrap();
    let params = json!({"netlist":text});
    let error = session.execute(COMPARE_NETLIST, &params).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
    assert!(error.to_string().contains("at most 8 MiB"), "{error}");
    assert_eq!(session.apply(COMPARE_NETLIST, &params).unwrap_err(), error);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// List order alone is not a connectivity change or annotation note, but changes field equality.
#[test]
fn list_order_alone_leaves_no_differences_or_notes() {
    let Fixture { mut session, .. } = fixture();
    let mut file: Value = serde_json::from_str(&exported(&mut session)).unwrap();
    file["components"].as_array_mut().unwrap().reverse();
    for part in file["components"].as_array_mut().unwrap() {
        part["terminals"].as_array_mut().unwrap().reverse();
    }
    file["nets"].as_array_mut().unwrap().reverse();
    for net in file["nets"].as_array_mut().unwrap() {
        net["terminals"].as_array_mut().unwrap().reverse();
    }
    file["unconnected"].as_array_mut().unwrap().reverse();
    let result = run(&mut session, &file.to_string());
    assert_eq!(result["matches"], true);
    assert_eq!(result["identical"], false);
    assert_eq!(result["differences"], json!([]));
    assert_eq!(result["notes"], json!([]));
}

/// A board's file is compared with that board's accepted netlist: it matches as exported, a
/// changed pad mapping is a difference, and a board the project does not have is refused.
#[test]
fn board_files_compare_with_the_accepted_netlist() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let root = s.project().unwrap().sheet_target();
    apply(&mut s, PLACE_RESISTOR, json!({"sheet":root.id(),"x_nm":0,"y_nm":0}));
    let part = s.project().unwrap().components().next().unwrap().id();
    let definition = basic_components("resistor-0402").unwrap();
    apply(
        &mut s,
        ASSIGN_FOOTPRINT,
        json!({"component":part,"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
    );
    let preview = s.execute(PREVIEW_UPDATE, &json!({"expected_revision":s.revision()})).unwrap()["board_update_preview"].clone();
    s.apply(APPLY_UPDATE, &json!({"plan_token":preview["plan_token"],"expected_revision":s.revision()})).unwrap();
    let text = s.execute(EXPORT_BOARD_NETLIST, &json!({})).unwrap()["netlist"]["files"][0]["contents"].as_str().unwrap().to_owned();
    let same = run(&mut s, &text);
    assert_eq!((&same["matches"], &same["identical"]), (&json!(true), &json!(true)));
    assert_eq!(same["expected"]["terminals"], 2);

    let original: Value = serde_json::from_str(&text).unwrap();
    assert!(original["board"]["source"].is_object());
    let mut positional = original.clone();
    let source = &mut positional["board"]["source"];
    *source = json!([source["capture_id"], source["content_digest"]]);
    let error = s.execute(COMPARE_NETLIST, &json!({"netlist":positional.to_string()})).unwrap_err();
    assert!(error.to_string().contains("sequence, expected an object"), "{error}");

    let revision = original["components"][0]["package"]["revision"].as_u64().unwrap() + 1;
    for (path, kind, field, value) in [
        ("/board/name", "header", "board.name", json!("Another board name")),
        ("/board/source", "header", "board.source", Value::Null),
        ("/components/0/kind", "part_changed", "kind", json!("unknown")),
        ("/components/0/package/revision", "part_changed", "package", json!(revision)),
    ] {
        let mut file = original.clone();
        let slot = file.pointer_mut(path).unwrap();
        assert_ne!(*slot, value, "{path} exercises a change");
        *slot = value;
        let result = run(&mut s, &file.to_string());
        assert_eq!(result["matches"], true, "{path}: {result}");
        assert_eq!(result["identical"], false, "{path}");
        assert_eq!(kinds(&result["notes"]), vec![kind], "{path}");
        assert_eq!(result["notes"][0]["field"], field, "{path}");
        assert_eq!(result["differences"], json!([]), "{path}");
    }
    let accepted = Netlist::parse(&text).unwrap();
    let mut other_board = accepted.clone();
    other_board.board.as_mut().unwrap().id = uuid::Uuid::nil();
    let compared = compare(&accepted, &other_board).unwrap();
    assert_eq!(compared.differences.iter().map(|entry| entry.kind).collect::<Vec<_>>(), vec![Kind::Board]);

    let mut swapped = original.clone();
    swapped["components"][0]["terminals"][0]["pads"] = json!(["2"]);
    swapped["components"][0]["terminals"][1]["pads"] = json!(["1"]);
    let result = run(&mut s, &swapped.to_string());
    assert_eq!(kinds(&result["differences"]), vec!["pads_changed", "pads_changed"]);
    assert_eq!((&result["differences"][0]["expected"], &result["differences"][0]["found"]), (&json!(["1"]), &json!(["2"])));

    let mut elsewhere = original;
    elsewhere["board"]["id"] = json!(uuid::Uuid::nil());
    let error = s.execute(COMPARE_NETLIST, &json!({"netlist":elsewhere.to_string()})).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
    assert!(error.to_string().contains("not in the open project"), "{error}");

    // The schematic file of the same project is compared with the schematic, not the board.
    let schematic = exported(&mut s);
    assert_eq!(run(&mut s, &schematic)["matches"], true);
}

/// Among equal overlaps the pair with fewer unshared terminals wins: U1.2 moving from a
/// two-terminal net into a one-terminal net is that one move, whatever order the nets are in.
#[test]
fn equal_overlaps_pair_the_closest_nets() {
    let Fixture { session, u1, r1, r2, .. } = fixture();
    let mut design = session.project().unwrap().netlist().unwrap().netlist;
    let has = |net: &Net, part: &str, terminal: &str| net.terminals.iter().any(|t| t.part == part && t.terminal == terminal);
    let lone = design.nets.iter().position(|net| has(net, &r2, "1")).unwrap();
    assert_eq!(design.nets[lone].terminals.len(), 2);
    assert!(has(&design.nets[lone], &u1, "6"));
    let index = design.nets[lone].terminals.iter().position(|t| t.part == r2 && t.terminal == "1").unwrap();
    let open = design.nets[lone].terminals.remove(index);
    design.unconnected.push(open);
    let pair = design.nets.iter().position(|net| has(net, &u1, "2")).unwrap();
    assert_eq!(design.nets[pair].terminals.len(), 2);
    assert!(has(&design.nets[pair], &r1, "1"));

    let mut found = design.clone();
    let index = found.nets[pair].terminals.iter().position(|t| t.part == u1 && t.terminal == "2").unwrap();
    let moved = found.nets[pair].terminals.remove(index);
    found.nets[lone].terminals.push(moved);
    for net in &mut found.nets {
        net.id = None;
    }
    for order in [false, true] {
        if order {
            found.nets.reverse();
        }
        let result = compare(&design, &found).unwrap();
        let named: Vec<_> = result.differences.iter().map(|d| (d.kind, d.part, d.terminal)).collect();
        assert_eq!(named, vec![(Kind::TerminalMoved, Some(u1.as_str()), Some("2"))], "reversed: {order}");
    }
}

/// The format guide names the current difference and note labels in their respective categories.
#[test]
fn format_guide_lists_every_kind() {
    let guide = include_str!("../../../../../docs/formats/netlist-format.md");
    let all = [
        Kind::Project,
        Kind::Basis,
        Kind::Board,
        Kind::PartMissing,
        Kind::PartExtra,
        Kind::TerminalMissing,
        Kind::TerminalExtra,
        Kind::TerminalMoved,
        Kind::PadsChanged,
        Kind::NetMissing,
        Kind::NetExtra,
        Kind::NetRenamed,
        Kind::NetIdChanged,
        Kind::Header,
        Kind::PartChanged,
        Kind::TerminalChanged,
    ];
    let (_, kinds) = guide.split_once("The difference kinds are ").unwrap();
    let (differences, notes) = kinds.split_once("The note kinds").unwrap();
    let (notes, _) = notes.split_once("A file whose nets").unwrap();
    for kind in all {
        let section = match kind {
            Kind::Project
            | Kind::Basis
            | Kind::Board
            | Kind::PartMissing
            | Kind::PartExtra
            | Kind::TerminalMissing
            | Kind::TerminalExtra
            | Kind::TerminalMoved
            | Kind::PadsChanged
            | Kind::NetMissing
            | Kind::NetExtra => differences,
            Kind::NetRenamed | Kind::NetIdChanged | Kind::Header | Kind::PartChanged | Kind::TerminalChanged => notes,
        };
        let name = serde_json::to_value(kind).unwrap();
        let name = name.as_str().unwrap();
        assert!(section.contains(&format!("`{name}`")), "docs/formats/netlist-format.md names `{name}` in the right category");
    }
}

/// The file's net names are not copied once per terminal: a file putting every terminal on one
/// net whose name fills the 8 MiB limit gives a comparison that holds the name once and is
/// less than 16 KiB larger than the file. Naming the file's net in each moved terminal's
/// message and `found`, as the comparison once did, would copy it 16 times for these 8 moves.
#[test]
fn a_long_net_name_in_the_file_is_reported_once() {
    let Fixture { mut session, .. } = fixture();
    let original: Value = serde_json::from_str(&exported(&mut session)).unwrap();
    let mut merged = original.clone();
    let mut all: Vec<Value> = Vec::new();
    for net in merged["nets"].as_array().unwrap() {
        all.extend(net["terminals"].as_array().unwrap().iter().cloned());
    }
    all.extend(merged["unconnected"].as_array().unwrap().iter().cloned());
    merged["unconnected"] = json!([]);
    let mut net = merged["nets"][0].clone();
    net["terminals"] = Value::Array(all);
    net["name"] = json!("");
    merged["nets"] = json!([net]);
    let room = MAX_TEXT_BYTES - merged.to_string().len();
    merged["nets"][0]["name"] = json!("N".repeat(room));
    let text = merged.to_string();
    assert_eq!(text.len(), MAX_TEXT_BYTES);

    let result = run(&mut session, &text);
    let moved = result["differences"].as_array().unwrap().iter().filter(|d| d["kind"] == "terminal_moved").count();
    assert_eq!(moved, 8, "every terminal off the first net moved: {}", kinds(&result["differences"]).join(","));
    let serialized = result.to_string();
    let name = "N".repeat(room);
    assert_eq!(serialized.matches(name.as_str()).count(), 1, "only the net_renamed note names it");
    assert!(serialized.len() < text.len() + 16 * 1024, "{} bytes for a {} byte file", serialized.len(), text.len());
}

/// Compact design references fit under a small report budget even when many rows refer to a
/// design net with a large display name. No move payload needs the name itself.
#[test]
fn design_net_display_names_do_not_expand_moves() {
    let Fixture { session, .. } = fixture();
    let mut design = session.project().unwrap().netlist().unwrap().netlist;
    design.nets[0].name = "design net ".repeat(1_024);
    let mut found = design.clone();
    let moved = std::mem::take(&mut found.nets[0].terminals);
    let moves = moved.len();
    assert!(moves > 1);
    found.nets[1].terminals.extend(moved);
    let result = compare_with_budget(&design, &found, 4_096, 32).unwrap();
    let report = serde_json::to_value(result).unwrap();
    assert_eq!(report["differences"].as_array().unwrap().len(), moves);
    for row in report["differences"].as_array().unwrap() {
        assert_eq!(row["expected"], json!({"net":{"id":design.nets[0].id,"index":0}}));
        assert_eq!(row["found"], json!({"net":{"id":found.nets[1].id,"index":1}}));
    }
    assert!(!report.to_string().contains(design.nets[0].name.as_str()));
}

/// Enforce one shared row budget and count actually escaped bytes before retaining a row.
#[test]
fn report_budget_counts_escaping_and_shares_rows() {
    let Fixture { session, .. } = fixture();
    let design = session.project().unwrap().netlist().unwrap().netlist;
    let mut found = design.clone();
    found.nets[0].name = "\n".repeat(512);
    let report = compare_with_budget(&design, &found, 4_096, 1).unwrap();
    let row_cost = serde_json::to_vec(&report.notes[0]).unwrap().len() + 1;
    assert!(row_cost > found.nets[0].name.len() * 2);
    assert!(compare_with_budget(&design, &found, row_cost, 1).is_ok());
    assert!(matches!(compare_with_budget(&design, &found, row_cost - 1, 1), Err(CommandError::Unavailable(_))));

    found.project.id = uuid::Uuid::nil();
    assert!(compare_with_budget(&design, &found, 4_096, 2).is_ok());
    assert!(matches!(compare_with_budget(&design, &found, 4_096, 1), Err(CommandError::Unavailable(_))));
}

/// A five-net schematic netlist written by hand: U1 (seven terminals, U1.7 on no net) and R1,
/// with U1.3 on N1, or on N2 when `moved`. Every net keeps its persistent ID, so the move is
/// named exactly.
fn five_nets(moved: bool) -> String {
    let id = |n: u32| format!("00000000-0000-4000-8000-{n:012}");
    let part = |id: &str, reference: &str, count: u32| {
        let terminals: Vec<Value> = (1..=count).map(|n| json!({"terminal":n.to_string(),"name":null,"electrical_type":"passive"})).collect();
        json!({"id":id,"kind":"part","reference":reference,"value":"","definition":{"library":"test","id":reference,"revision":1},
            "units":[],"terminals":terminals})
    };
    let at = |part: &str, terminal: &str| json!({"part":part,"terminal":terminal});
    let (u1, r1) = ("component-1", "component-2");
    let mut n1 = vec![at(u1, "1"), at(r1, "1")];
    let mut n2 = vec![at(u1, "2"), at(r1, "2")];
    let target = if moved { &mut n2 } else { &mut n1 };
    target.push(at(u1, "3"));
    let nets: Vec<Value> = [n1, n2, vec![at(u1, "4")], vec![at(u1, "5")], vec![at(u1, "6")]]
        .into_iter()
        .zip(1..)
        .map(|(terminals, n)| json!({"id":id(n),"name":format!("N{n}"),"names":[format!("N{n}")],"terminals":terminals}))
        .collect();
    json!({"format":"pcbcraft-netlist/1","project":{"id":id(99),"name":"Five nets"},"basis":"schematic",
        "components":[part(u1, "U1", 7), part(r1, "R1", 2)],"nets":nets,"unconnected":[]})
    .to_string()
}

/// Run a multi-input comparison through execute and apply; neither edits the session.
fn run_inputs(s: &mut Session, params: Value) -> Value {
    let revision = s.revision();
    let result = s.execute(COMPARE_NETLIST, &params).unwrap();
    assert_eq!(result["revision"], json!(revision));
    assert_eq!(s.apply(COMPARE_NETLIST, &params).unwrap(), revision);
    result["comparison"].clone()
}

/// Statuses of a net or terminal row as plain strings.
fn statuses(row: &Value) -> Vec<&str> {
    row["status"].as_array().unwrap().iter().map(|status| status.as_str().unwrap()).collect()
}

/// The row of the terminal `part.terminal` in a full report's net row.
fn terminal_row<'a>(net: &'a Value, part: &str, terminal: &str) -> &'a Value {
    net["terminals"].as_array().unwrap().iter().find(|row| row["part"] == part && row["terminal"] == terminal).unwrap()
}

/// Three files, no open project: copy A equals the reference and copy B moves U1.3 to N2. Only B
/// differs, naming that terminal; in the full report N1 differs only in B, where U1.3 is missing
/// from it, and N2 lists U1.3 as only B's.
#[test]
fn compare_three_exports_one_differs() {
    let mut s = Session::default();
    let (reference, moved) = (five_nets(false), five_nets(true));
    let params = json!({"inputs":[{"netlist":reference},{"netlist":reference},{"netlist":moved}],"report":"full"});
    let result = run_inputs(&mut s, params);
    assert_eq!((&result["matches"], &result["identical"]), (&json!(false), &json!(false)));
    let comparisons = result["comparisons"].as_array().unwrap();
    assert_eq!(comparisons.len(), 2);
    assert_eq!((&comparisons[0]["matches"], &comparisons[0]["identical"]), (&json!(true), &json!(true)));
    assert_eq!(kinds(&comparisons[1]["differences"]), vec!["terminal_moved"]);
    let row = &comparisons[1]["differences"][0];
    assert_eq!((&row["part"], &row["terminal"]), (&json!("component-1"), &json!("3")));
    assert_eq!(row["expected"]["net"]["index"], 0);
    assert_eq!(row["found"]["net"]["index"], 1);

    let nets = result["nets"].as_array().unwrap();
    assert_eq!(nets.len(), 5);
    assert_eq!(nets[0]["name"], "N1");
    assert_eq!(nets[0]["indices"], json!([0, 0, 0]));
    assert_eq!(statuses(&nets[0]), vec!["same", "same", "differs"]);
    assert_eq!(statuses(terminal_row(&nets[0], "component-1", "3")), vec!["same", "same", "missing"]);
    assert_eq!(statuses(terminal_row(&nets[0], "component-1", "1")), vec!["same", "same", "same"]);
    assert_eq!(statuses(&nets[1]), vec!["same", "same", "differs"]);
    assert_eq!(statuses(terminal_row(&nets[1], "component-1", "3")), vec!["missing", "same", "differs"]);
    for net in &nets[2..] {
        assert_eq!(statuses(net), vec!["same", "same", "same"], "{net}");
    }
}

/// Identical inputs give a full report with all five nets and every terminal the same, and no
/// differences or notes; the summary leaves the tree out.
#[test]
fn compare_full_report_lists_every_net() {
    let mut s = Session::default();
    let text = five_nets(false);
    let result = run_inputs(&mut s, json!({"inputs":[{"netlist":text},{"netlist":text}],"report":"full"}));
    assert_eq!((&result["matches"], &result["identical"]), (&json!(true), &json!(true)));
    assert_eq!(result["comparisons"][0]["differences"], json!([]));
    assert_eq!(result["comparisons"][0]["notes"], json!([]));
    let nets = result["nets"].as_array().unwrap();
    let names: Vec<_> = nets.iter().map(|net| net["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["N1", "N2", "N3", "N4", "N5"]);
    let mut terminals = 0;
    for net in nets {
        assert_eq!(statuses(net), vec!["same", "same"], "{net}");
        for row in net["terminals"].as_array().unwrap() {
            assert_eq!(statuses(row), vec!["same", "same"], "{row}");
            terminals += 1;
        }
    }
    assert_eq!(terminals, 8);
    for summary in [json!({"inputs":[{"netlist":text},{"netlist":text}]}), json!({"inputs":[{"netlist":text},{"netlist":text}],"report":"summary"})] {
        let result = run_inputs(&mut s, summary);
        assert_eq!(result["matches"], true);
        assert!(result.get("nets").is_none(), "{result}");
    }
}

/// `"open"` stands for the open project, compared as the export would be; the single-file form
/// keeps its report shape and gains the tree only when asked.
#[test]
fn inputs_accept_the_open_project() {
    let Fixture { mut session, u1, .. } = fixture();
    let text = exported(&mut session);
    let mut edited: Value = serde_json::from_str(&text).unwrap();
    let to = net_of(&edited, &u1, "1");
    move_terminal(&mut edited, &u1, "2", to);
    let result = run_inputs(&mut session, json!({"inputs":["open",{"netlist":text},{"netlist":edited.to_string()}]}));
    assert_eq!(result["comparisons"][0]["identical"], true);
    assert_eq!(kinds(&result["comparisons"][1]["differences"]), vec!["terminal_moved"]);
    let single = run_inputs(&mut session, json!({"netlist":text,"report":"full"}));
    assert_eq!(single["matches"], true);
    assert_eq!(single["nets"].as_array().unwrap().len(), 4);
    assert!(run(&mut session, &text).get("nets").is_none());
    let error = Session::default().execute(COMPARE_NETLIST, &json!({"inputs":["open",{"netlist":text}]})).unwrap_err();
    assert!(error.to_string().contains("no project is open"), "{error}");
}

/// One input is refused as invalid parameters, through execute and apply alike; two is the
/// fewest accepted.
#[test]
fn compare_refuses_single_input() {
    let mut s = Session::default();
    let text = five_nets(false);
    let params = json!({"inputs":[{"netlist":text}]});
    let error = s.execute(COMPARE_NETLIST, &params).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
    assert!(error.to_string().contains("2 to 8 inputs"), "{error}");
    assert_eq!(s.apply(COMPARE_NETLIST, &params).unwrap_err(), error);
    let one = vec![Input::Document(Box::new(Netlist::parse(&text).unwrap()))];
    assert!(matches!(compare_inputs(one, Detail::Summary), Err(CommandError::InvalidParams(_))));
    assert_eq!(run_inputs(&mut s, json!({"inputs":[{"netlist":text},{"netlist":text}]}))["matches"], true);
    for params in [json!({}), json!({"netlist":text,"inputs":[{"netlist":text},{"netlist":text}]})] {
        let error = s.execute(COMPARE_NETLIST, &params).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
        assert!(error.to_string().contains("needs `netlist` or `inputs`"), "{error}");
    }
    for (params, says) in [
        (json!({"inputs":[{"netlist":text},"closed"]}), "2 to 8 inputs"),
        (json!({"inputs":[{"netlist":text},{"netlist":text,"extra":1}]}), "2 to 8 inputs"),
        (json!({"inputs":[{"netlist":text},{"netlist":"{}"}]}), "input 1: invalid netlist"),
        (json!({"inputs":[{"netlist":text},{"netlist":text}],"report":"tree"}), "summary or full"),
    ] {
        let error = s.execute(COMPARE_NETLIST, &params).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
        assert!(error.to_string().contains(says), "{error} for {params}");
    }
}

/// Nine inputs are refused as invalid parameters before any is read; eight is the most accepted.
#[test]
fn compare_refuses_nine_inputs() {
    let mut s = Session::default();
    let text = five_nets(false);
    let list = |count: usize| Value::Array(vec![json!({"netlist":text}); count]);
    let params = json!({"inputs":list(MAX_INPUTS + 1)});
    let error = s.execute(COMPARE_NETLIST, &params).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
    assert!(error.to_string().contains("2 to 8 inputs"), "{error}");
    assert_eq!(s.apply(COMPARE_NETLIST, &params).unwrap_err(), error);
    let nine = (0..=MAX_INPUTS).map(|_| Input::Document(Box::new(Netlist::parse(&text).unwrap()))).collect();
    assert!(matches!(compare_inputs(nine, Detail::Summary), Err(CommandError::InvalidParams(_))));
    let result = run_inputs(&mut s, json!({"inputs":list(MAX_INPUTS),"report":"full"}));
    assert_eq!(result["comparisons"].as_array().unwrap().len(), MAX_INPUTS - 1);
    assert_eq!(statuses(&result["nets"][0]), vec!["same"; MAX_INPUTS]);
}

/// Nets the reference lacks get rows after the reference's own, and a net an input lacks is
/// `missing` for it. Copy A drops N5 and copy B adds N6 holding U1.7, which no reference net has.
#[test]
fn full_report_lists_nets_only_some_inputs_have() {
    let mut s = Session::default();
    let reference = five_nets(false);
    let mut dropped: Value = serde_json::from_str(&reference).unwrap();
    let removed = dropped["nets"].as_array_mut().unwrap().remove(4);
    assert_eq!(removed["name"], "N5");
    let mut added: Value = serde_json::from_str(&reference).unwrap();
    added["nets"].as_array_mut().unwrap().push(json!({"id":"00000000-0000-4000-8000-000000000006","name":"N6","names":["N6"],
        "terminals":[{"part":"component-1","terminal":"7"}]}));
    let inputs = json!([{"netlist":reference},{"netlist":dropped.to_string()},{"netlist":added.to_string()}]);
    let result = run_inputs(&mut s, json!({"inputs":inputs,"report":"full"}));
    assert_eq!(result["matches"], false);
    let nets = result["nets"].as_array().unwrap();
    let names: Vec<_> = nets.iter().map(|net| net["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["N1", "N2", "N3", "N4", "N5", "N6"]);
    for net in &nets[..4] {
        assert_eq!(statuses(net), vec!["same", "same", "same"], "{net}");
    }
    assert_eq!(nets[4]["indices"], json!([4, null, 4]));
    assert_eq!(statuses(&nets[4]), vec!["same", "missing", "same"]);
    assert_eq!(statuses(terminal_row(&nets[4], "component-1", "6")), vec!["same", "missing", "same"]);
    assert_eq!(nets[5]["indices"], json!([null, null, 5]));
    assert_eq!(statuses(&nets[5]), vec!["missing", "missing", "differs"]);
    assert_eq!(nets[5]["terminals"].as_array().unwrap().len(), 1);
    assert_eq!(statuses(terminal_row(&nets[5], "component-1", "7")), vec!["missing", "same", "differs"]);

    // When two peers add the same persistent net N6, group them into one row instead of reporting
    // false absences for each other.
    let shared =
        run_inputs(&mut s, json!({"inputs":[{"netlist":reference},{"netlist":added.to_string()},{"netlist":added.to_string()}],"report":"full"}));
    let shared_nets = shared["nets"].as_array().unwrap();
    assert_eq!(shared_nets.len(), 6);
    assert_eq!(shared_nets[5]["name"], "N6");
    assert_eq!(shared_nets[5]["indices"], json!([null, 5, 5]));
    assert_eq!(statuses(&shared_nets[5]), vec!["missing", "differs", "differs"]);
    assert_eq!(statuses(terminal_row(&shared_nets[5], "component-1", "7")), vec!["missing", "differs", "differs"]);

    // Without an ID, identical nonempty membership still identifies the shared addition.
    added["nets"][5]["id"] = Value::Null;
    let mut full = |a: &Value, b: &Value| {
        let inputs = json!([{"netlist":reference},{"netlist":a.to_string()},{"netlist":b.to_string()}]);
        run_inputs(&mut s, json!({"inputs":inputs,"report":"full"}))
    };
    let grouped = full(&added, &added);
    assert_eq!(grouped["nets"], shared["nets"]);

    // The same name and a partial overlap are insufficient, as are two empty sets.
    let mut wider = added.clone();
    let pin = wider["nets"][4]["terminals"].as_array_mut().unwrap().pop().unwrap();
    wider["nets"][5]["terminals"].as_array_mut().unwrap().push(pin);
    let mut empty = added.clone();
    empty["nets"][5]["terminals"] = json!([]);
    for separate in [full(&added, &wider), full(&empty, &empty)] {
        let nets = separate["nets"].as_array().unwrap();
        assert_eq!(nets.len(), 7);
        assert_eq!(nets[5]["indices"], json!([null, 5, null]));
        assert_eq!(nets[6]["indices"], json!([null, null, 5]));
    }
}

/// Absence from the reference is not the same as a reference net with no terminals.
#[test]
fn full_report_distinguishes_missing_and_empty_nets() -> Result<(), Box<dyn std::error::Error>> {
    let mut s = Session::default();
    let reference = five_nets(false);
    let mut added: Value = serde_json::from_str(&reference)?;
    added["nets"].as_array_mut().ok_or("missing fixture nets")?.push(json!({
        "id":"00000000-0000-4000-8000-000000000006","name":"N6","names":["N6"],"terminals":[]
    }));
    let added = added.to_string();
    let result = run_inputs(&mut s, json!({"inputs":[{"netlist":reference},{"netlist":added}],"report":"full"}));
    let empty_net = &result["nets"][5];
    assert_eq!(empty_net["name"], "N6");
    assert_eq!(empty_net["indices"], json!([null, 5]));
    assert_eq!(empty_net["status"], json!(["missing", "differs"]));
    assert_eq!(empty_net["terminals"], json!([]));

    let result = run_inputs(&mut s, json!({"inputs":[{"netlist":added},{"netlist":added}],"report":"full"}));
    assert_eq!(result["nets"][5]["indices"], json!([5, 5]));
    assert_eq!(result["nets"][5]["status"], json!(["same", "same"]));
    Ok(())
}

/// One budget covers every comparison and the net tree. Each moved copy adds one difference and two net changes:
/// one copy fits three entries and two do not; each net row is one more entry, and its bytes
/// count, so a full report overflows a budget its comparisons alone fit.
#[test]
fn inputs_and_tree_share_one_report_budget() {
    let (reference, moved) = (Netlist::parse(&five_nets(false)).unwrap(), Netlist::parse(&five_nets(true)).unwrap());
    let budget = |bytes: usize, rows: usize| Budget { bytes: ByteBudget(bytes), rows_left: rows };
    let refused = |result: Result<Assembled<'_>, CommandError>| matches!(result, Err(CommandError::Unavailable(_)));
    let pair = [reference.clone(), moved.clone()];
    let three = [reference, moved.clone(), moved];

    let (comparisons, nets) = assemble_within(&pair, Detail::Summary, budget(1 << 20, 3)).unwrap();
    assert_eq!((comparisons[0].differences.len(), comparisons[0].notes.len()), (1, 0));
    assert!(nets.is_none());
    assert!(refused(assemble_within(&three, Detail::Summary, budget(1 << 20, 5))));
    assert!(assemble_within(&three, Detail::Summary, budget(1 << 20, 6)).is_ok());

    let (_, nets) = assemble_within(&pair, Detail::Full, budget(1 << 20, 8)).unwrap();
    assert_eq!(nets.unwrap().len(), 5);
    assert!(refused(assemble_within(&pair, Detail::Full, budget(1 << 20, 7))));

    let difference = serde_json::to_vec(&comparisons[0].differences[0]).unwrap().len()
        + 1
        + comparisons[0].net_changes.iter().map(|row| serde_json::to_vec(row).unwrap().len() + 1).sum::<usize>();
    assert!(assemble_within(&pair, Detail::Summary, budget(difference, 100)).is_ok());
    assert!(refused(assemble_within(&pair, Detail::Summary, budget(difference - 1, 100))));
    assert!(refused(assemble_within(&pair, Detail::Full, budget(difference, 100))));
}

/// The 16 MiB limit applies to the complete encoded report, with no fixed reserve: two
/// documents that differ only in project names of 8,388,192 bytes each give one note whose row
/// alone exceeds the old allowance of 16 MiB less two 512-byte reserves, yet the whole report
/// fits and is returned. Names long enough to push the whole report one byte past the limit
/// are refused, and a lone value of exactly 16 MiB passes the final check while one more byte
/// does not.
#[test]
fn batch_report_is_limited_by_its_complete_encoding() {
    let document = |name: String| -> Box<Netlist> {
        let id = "00000000-0000-4000-8000-000000000099";
        let value = json!({"format":"pcbcraft-netlist/1","project":{"id":id,"name":name},"basis":"schematic",
            "components":[],"nets":[],"unconnected":[]});
        Box::new(serde_json::from_value(value).unwrap())
    };
    let run = |length: usize| {
        compare_inputs(vec![Input::Document(document("a".repeat(length))), Input::Document(document("b".repeat(length)))], Detail::Summary)
    };
    let length = 8_388_192;
    let report = run(length).unwrap();
    let encoded = serde_json::to_vec(&report).unwrap().len();
    assert!(encoded <= MAX_REPORT_BYTES, "{encoded}");
    let note = &report["comparisons"][0]["notes"];
    assert_eq!(note.as_array().unwrap().len(), 1);
    assert_eq!(report["comparisons"][0]["differences"], json!([]));
    let row = serde_json::to_vec(&note[0]).unwrap().len() + 1;
    assert!(row > MAX_REPORT_BYTES - 2 * REPORT_HEADER_BYTES, "the old reserve would refuse this {row}-byte note");

    // Each extra name byte adds one byte to the report, on both sides.
    let over = length + (MAX_REPORT_BYTES - encoded) / 2 + 1;
    assert!(matches!(run(over), Err(CommandError::Unavailable(_))));

    let exact = json!("x".repeat(MAX_REPORT_BYTES - 2));
    assert!(within_report_limit(exact).is_ok());
    assert!(matches!(within_report_limit(json!("x".repeat(MAX_REPORT_BYTES - 1))), Err(CommandError::Unavailable(_))));
}

/// A peer `Netlist` behind two slots is placed, paired and compared once, yet each slot still
/// charges its rows: the same budgets that refuse two distinct moved copies refuse one shared
/// copy in two slots, and the tree reuses the shared pairing in both columns.
#[test]
fn shared_peer_is_paired_once_but_charged_per_slot() {
    let (reference, moved) = (Netlist::parse(&five_nets(false)).unwrap(), Netlist::parse(&five_nets(true)).unwrap());
    let budget = |bytes: usize, rows: usize| Budget { bytes: ByteBudget(bytes), rows_left: rows };
    let refused = |result: Result<Option<Assembled<'_>>, CommandError>| matches!(result, Err(CommandError::Unavailable(_)));
    let shared = [&reference, &moved, &moved];

    let mut stats = WorkStats::default();
    let (comparisons, nets) = assemble_refs(&shared, Detail::Summary, budget(1 << 20, 6), None, &mut stats).unwrap().unwrap();
    assert_eq!((stats.reference_places_builds, stats.pairings), (1, 1), "one distinct peer is paired once");
    assert!(nets.is_none());
    assert_eq!(comparisons.len(), 2);
    assert_eq!(comparisons[0], comparisons[1]);
    assert_eq!(kinds(&serde_json::to_value(&comparisons[1].differences).unwrap()), vec!["terminal_moved"]);

    // Rows: three entries per slot.
    assert!(refused(assemble_refs(&shared, Detail::Summary, budget(1 << 20, 5), None, &mut WorkStats::default())));
    // Bytes: each slot's difference and its list separator.
    let difference = serde_json::to_vec(&comparisons[0].differences[0]).unwrap().len()
        + 1
        + comparisons[0].net_changes.iter().map(|row| serde_json::to_vec(row).unwrap().len() + 1).sum::<usize>();
    assert!(assemble_refs(&shared, Detail::Summary, budget(2 * difference, 100), None, &mut WorkStats::default()).is_ok());
    assert!(refused(assemble_refs(&shared, Detail::Summary, budget(2 * difference - 1, 100), None, &mut WorkStats::default())));

    // Full: six entries plus five net rows, with the pairing reused for both peer columns.
    let mut stats = WorkStats::default();
    let (_, nets) = assemble_refs(&shared, Detail::Full, budget(1 << 20, 11), None, &mut stats).unwrap().unwrap();
    assert_eq!(stats.pairings, 1);
    let nets = nets.unwrap();
    assert_eq!(nets.len(), 5);
    for row in &nets {
        let row = serde_json::to_value(row).unwrap();
        assert_eq!(row["indices"][1], row["indices"][2], "{row}");
        assert_eq!(row["status"][1], row["status"][2], "{row}");
    }
    assert!(refused(assemble_refs(&shared, Detail::Full, budget(1 << 20, 10), None, &mut WorkStats::default())));
}

/// The exported accepted netlist of a board's current state.
fn board_netlist(s: &mut Session) -> String {
    s.execute(EXPORT_BOARD_NETLIST, &json!({})).unwrap()["netlist"]["files"][0]["contents"].as_str().unwrap().to_owned()
}

/// Mirrored layout of the same project and board: flipping footprints to the back does not change
/// the accepted netlist export when project/board identities and other fields stay unchanged, so
/// the original and flipped exports compare identical, and moving R2.1 onto the R2.2 net in that
/// export lists exactly that pin: one difference, no notes, and only that pin's rows in the tree.
#[test]
fn mirrored_twin_differing_by_one_pin_lists_exactly_that_pin() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let root = s.project().unwrap().sheet_target();
    let mut symbols = Vec::new();
    for x_nm in [0, 20_000_000, 40_000_000] {
        apply(&mut s, PLACE_RESISTOR, json!({"sheet":root.id(),"x_nm":x_nm,"y_nm":0}));
        symbols.push(s.project().unwrap().for_sheet(root).unwrap().symbols().last().unwrap().id());
    }
    for (from, to) in [(0, 1), (1, 2)] {
        let (from, to) = (terminal(&s, root, &symbols[from], "2"), terminal(&s, root, &symbols[to], "1"));
        wire(&mut s, root, from, to);
    }
    for (symbol, x_nm) in symbols.iter().zip([0, 10_000_000, 20_000_000]) {
        apply(&mut s, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"generic-through-hole-2","pin_1_pad":1,"x_nm":x_nm,"y_nm":0}));
    }
    apply(&mut s, crate::board::update::INITIALIZE_BASELINE, json!({}));
    let original = board_netlist(&mut s);
    let document: Value = serde_json::from_str(&original).unwrap();
    let component = |index: usize| {
        let projection = s.project().unwrap().for_sheet(root).unwrap();
        projection.symbols().iter().find(|placed| placed.id() == symbols[index]).unwrap().component_id()
    };
    let (r1, r2, r3) = (component(0), component(1), component(2));
    assert_eq!(net_of(&document, &r1, "2"), net_of(&document, &r2, "1"), "{document}");
    assert_eq!(net_of(&document, &r2, "2"), net_of(&document, &r3, "1"), "{document}");

    let target = s.project().unwrap().board_target().unwrap();
    let footprints: Vec<_> = s.project().unwrap().board_view(target).unwrap().footprint_ids().collect();
    assert_eq!(footprints.len(), 3);
    for (footprint, x_nm) in footprints.iter().zip([0, 10_000_000, 20_000_000]) {
        apply(&mut s, SET_FOOTPRINT_TRANSFORM, json!({"board":target.board,"footprint":footprint,"x_nm":x_nm,"y_nm":0,"rotation":0,"side":"back"}));
    }
    let twin = board_netlist(&mut s);
    let mirrored = run_inputs(&mut s, json!({"inputs":[{"netlist":original},{"netlist":twin}]}));
    assert_eq!((&mirrored["matches"], &mirrored["identical"]), (&json!(true), &json!(true)), "{mirrored}");

    let mut edited: Value = serde_json::from_str(&twin).unwrap();
    let to = net_of(&edited, &r2, "2");
    move_terminal(&mut edited, &r2, "1", to);
    let inputs = json!([{"netlist":original},{"netlist":twin},{"netlist":edited.to_string()}]);
    let result = run_inputs(&mut s, json!({"inputs":inputs,"report":"full"}));
    assert_eq!(result["comparisons"][0]["identical"], true);
    let one = &result["comparisons"][1];
    assert_eq!(kinds(&one["differences"]), vec!["terminal_moved"], "{one}");
    assert_eq!(one["notes"], json!([]), "{one}");
    assert_eq!((&one["differences"][0]["part"], &one["differences"][0]["terminal"]), (&json!(r2), &json!("1")));
    let mut rows = Vec::new();
    for net in result["nets"].as_array().unwrap() {
        for row in net["terminals"].as_array().unwrap() {
            if statuses(row)[2] != "same" {
                rows.push((row["part"].as_str().unwrap().to_owned(), row["terminal"].as_str().unwrap().to_owned(), statuses(row)[2].to_owned()));
            }
        }
    }
    rows.sort();
    let pin = |status: &str| (r2.clone(), "1".to_owned(), status.to_owned());
    assert_eq!(rows, vec![pin("differs"), pin("missing")]);
}

/// Evaluate the published parameter schema of `project.compare_netlist` (object, closed properties,
/// `oneOf` exclusivity, `inputs` item shape and bounds, and `report` enum) against a candidate.
fn schema_accepts_compare_params(schema: &Value, candidate: &Value) -> bool {
    let Some(object) = candidate.as_object() else {
        return false;
    };
    let props = schema["properties"].as_object().unwrap();
    if schema["additionalProperties"] == json!(false) && object.keys().any(|key| !props.contains_key(key)) {
        return false;
    }
    if let Some(branches) = schema["oneOf"].as_array() {
        let matched = branches
            .iter()
            .filter(|branch| branch["required"].as_array().unwrap().iter().all(|key| object.contains_key(key.as_str().unwrap())))
            .count();
        if matched != 1 {
            return false;
        }
    }
    if let Some(netlist) = object.get("netlist") {
        let max_len = usize::try_from(props["netlist"]["maxLength"].as_u64().unwrap()).unwrap();
        if !netlist.as_str().is_some_and(|text| text.len() <= max_len) {
            return false;
        }
    }
    if let Some(report) = object.get("report") {
        let allowed = props["report"]["enum"].as_array().unwrap();
        if !allowed.contains(report) {
            return false;
        }
    }
    if let Some(pin_map) = object.get("pin_map") {
        let Some(items) = pin_map.as_array() else {
            return false;
        };
        let min_items = usize::try_from(props["pin_map"]["minItems"].as_u64().unwrap()).unwrap();
        let max_items = usize::try_from(props["pin_map"]["maxItems"].as_u64().unwrap()).unwrap();
        if !(min_items..=max_items).contains(&items.len()) {
            return false;
        }
        let valid_pin = |value: &Value| {
            value.as_object().is_some_and(|fields| {
                fields.len() == 2 && fields.get("part").is_some_and(Value::is_string) && fields.get("terminal").is_some_and(Value::is_string)
            })
        };
        if !items.iter().all(|item| {
            item.as_object().is_some_and(|fields| {
                fields.len() == 2 && fields.get("reference").is_some_and(valid_pin) && fields.get("twin").is_some_and(valid_pin)
            })
        }) {
            return false;
        }
    }
    if let Some(inputs) = object.get("inputs") {
        let Some(items) = inputs.as_array() else {
            return false;
        };
        let min_items = usize::try_from(props["inputs"]["minItems"].as_u64().unwrap()).unwrap();
        let max_items = usize::try_from(props["inputs"]["maxItems"].as_u64().unwrap()).unwrap();
        if !(min_items..=max_items).contains(&items.len()) {
            return false;
        }
        let item_max = usize::try_from(props["inputs"]["items"]["oneOf"][1]["properties"]["netlist"]["maxLength"].as_u64().unwrap()).unwrap();
        for item in items {
            let is_open = item.as_str() == Some("open");
            let is_doc = item
                .as_object()
                .is_some_and(|entry| entry.len() == 1 && entry.get("netlist").and_then(Value::as_str).is_some_and(|text| text.len() <= item_max));
            if !(is_open ^ is_doc) {
                return false;
            }
        }
    }
    // The `if`/`then` guard: with `pin_map`, at most `then.inputs.maxItems` inputs and only the
    // `then.report` constant.
    let guard = schema["if"]["required"].as_array().unwrap();
    if guard.iter().all(|key| object.contains_key(key.as_str().unwrap())) {
        let then = &schema["then"]["properties"];
        let most = usize::try_from(then["inputs"]["maxItems"].as_u64().unwrap()).unwrap();
        if object.get("inputs").and_then(Value::as_array).is_some_and(|items| items.len() > most) {
            return false;
        }
        if object.get("report").is_some_and(|report| *report != then["report"]["const"]) {
            return false;
        }
    }
    true
}

/// Discovery schema, committed contract snapshot, and runtime `execute`/`apply` agree on exclusive
/// `netlist` vs `inputs`, optional `report`, bounds and unknown keys.
#[test]
fn compare_netlist_schema_and_runtime_agree_on_input_forms() {
    let described = crate::command(COMPARE_NETLIST).unwrap().to_json()["params"].clone();
    let committed: Value = serde_json::from_str(include_str!("../../../../../docs/schemas/command-contracts.json")).unwrap();
    let snapshot = committed["commands"][COMPARE_NETLIST]["params"].clone();
    let expected_one_of = json!([{"required":["netlist"]}, {"required":["inputs"]}]);
    for schema in [&described, &snapshot] {
        assert_eq!(schema["oneOf"], expected_one_of);
        assert_eq!(schema["if"], json!({"required":["pin_map"]}));
        assert_eq!(schema["then"], json!({"properties":{"inputs":{"maxItems":2},"report":{"const":"summary"}}}));
        assert_eq!(schema["required"], json!([]));
        assert_eq!(schema["additionalProperties"], json!(false));
    }

    let Fixture { mut session, u1, .. } = fixture();
    let text = exported(&mut session);
    let pin_map = json!([{"reference":{"part":u1,"terminal":"1"},"twin":{"part":u1,"terminal":"1"}}]);
    let nine: Vec<Value> = vec![json!("open"); MAX_INPUTS + 1];
    for (params, should_accept) in [
        (json!({}), false),
        (json!({"report":"full"}), false),
        (json!({"netlist":text,"inputs":["open","open"]}), false),
        (json!({"netlist":text,"inputs":["open","open"],"report":"full"}), false),
        (json!({"netlist":text,"extra":true}), false),
        (json!({"inputs":["open"]}), false),
        (json!({"inputs":nine}), false),
        (json!({"inputs":["closed",{"netlist":text}]}), false),
        (json!({"inputs":["open",{"netlist":text,"extra":1}]}), false),
        (json!({"inputs":["open",{"netlist":text}],"report":"tree"}), false),
        (json!({"inputs":["open",{"netlist":text}],"pin_map":[]}), false),
        (json!({"inputs":["open",{"netlist":text}],"pin_map":[{"reference":{"part":u1},"twin":{"part":u1,"terminal":"1"}}]}), false),
        (json!({"netlist":text}), true),
        (json!({"netlist":text,"report":"full"}), true),
        (json!({"netlist":text,"pin_map":pin_map}), true),
        (json!({"inputs":["open",{"netlist":text}]}), true),
        (json!({"inputs":["open",{"netlist":text}],"report":"full"}), true),
        (json!({"inputs":["open",{"netlist":text}],"pin_map":pin_map}), true),
        (json!({"inputs":["open",{"netlist":text}],"pin_map":pin_map,"report":"summary"}), true),
        (json!({"netlist":text,"pin_map":pin_map,"report":"summary"}), true),
        // The pin map limits are in the schema as well as the handler.
        (json!({"inputs":["open","open","open"],"pin_map":pin_map,"report":"summary"}), false),
        (json!({"inputs":["open","open","open"],"pin_map":pin_map}), false),
        (json!({"inputs":["open","open"],"pin_map":pin_map,"report":"full"}), false),
        (json!({"netlist":text,"pin_map":pin_map,"report":"full"}), false),
        (json!({"inputs":["open","open","open"],"report":"full"}), true),
    ] {
        assert_eq!(schema_accepts_compare_params(&described, &params), should_accept, "described schema mismatch for {params}");
        assert_eq!(schema_accepts_compare_params(&snapshot, &params), should_accept, "snapshot schema mismatch for {params}");
        assert_eq!(session.execute(COMPARE_NETLIST, &params).is_ok(), should_accept, "execute mismatch for {params}");
        assert_eq!(session.apply(COMPARE_NETLIST, &params).is_ok(), should_accept, "apply mismatch for {params}");
    }

    // Semantic restrictions on `pin_map`: requires exactly two inputs and cannot combine with report: "full".
    for bad in [
        json!({"inputs":["open","open","open"],"pin_map":pin_map}),
        json!({"inputs":["open",{"netlist":text}],"pin_map":pin_map,"report":"full"}),
        json!({"netlist":text,"pin_map":pin_map,"report":"full"}),
    ] {
        assert!(matches!(session.execute(COMPARE_NETLIST, &bad), Err(CommandError::InvalidParams(_))), "{bad}");
        assert!(matches!(session.apply(COMPARE_NETLIST, &bad), Err(CommandError::InvalidParams(_))), "{bad}");
    }
}

/// `project.compare_netlist` with `pin_map` runs the bounded twin comparison for two mirrored
/// fixtures (both synchronous and prepared), listing only the differing pin and refusing malformed maps.
#[test]
fn compare_netlist_pin_map_checks_mirrored_twins() {
    let mut s = Session::default();
    let reference = five_nets(false);
    let pair = |a: &str, b: &str| json!({"reference":{"part":"component-1","terminal":a},"twin":{"part":"component-9","terminal":b}});
    let map = json!([pair("1", "2"), pair("2", "1"), pair("3", "3")]);

    for moved in [false, true] {
        let mut mirror: Value = serde_json::from_str(&five_nets(moved).replace("component-1", "component-9")).unwrap();
        mirror["nets"][0]["terminals"][0]["terminal"] = json!("2");
        mirror["nets"][1]["terminals"][0]["terminal"] = json!("1");
        let params = json!({"inputs":[{"netlist":reference},{"netlist":mirror.to_string()}],"pin_map":map});
        let report = run_inputs(&mut s, params.clone());
        assert_eq!(report["matches"], !moved, "{report}");
        let mut row = pair("3", "3");
        row["reference_net"] = json!("N1");
        row["twin_net"] = json!("N2");
        assert_eq!(report["differences"], if moved { json!([row]) } else { json!([]) });

        let prepared = s.prepare_netlist_comparison_owned(params).unwrap().run_cancellable(&AtomicBool::new(false)).unwrap().unwrap();
        assert_eq!(prepared["comparison"], report);
    }

    for invalid_map in [json!([]), json!([pair("1", "2"), pair("2", "2")]), json!([pair("1", "2"), pair("1", "1")]), json!([pair("99", "1")])] {
        let params = json!({"inputs":[{"netlist":reference},{"netlist":reference.replace("component-1", "component-9")}],"pin_map":invalid_map});
        assert!(matches!(s.execute(COMPARE_NETLIST, &params), Err(CommandError::InvalidParams(_))), "{invalid_map}");
    }
}

/// Directly decoded documents (no address check) that list addresses their parts lack on a net
/// do not make those addresses known pins: mapping one is refused even though both boards list
/// it on the same net, while a part's own terminal on no net still resolves to a null net.
#[test]
fn twin_compare_refuses_net_members_that_are_not_part_terminals() {
    let mut document: Value = serde_json::from_str(&five_nets(false)).unwrap();
    for (part, terminal) in [("component-1", "99"), ("ghost", "1")] {
        document["nets"][0]["terminals"].as_array_mut().unwrap().push(json!({"part":part,"terminal":terminal}));
    }
    let reference: Netlist = serde_json::from_str(&document.to_string()).unwrap();
    let twin: Netlist = serde_json::from_str(&document.to_string().replace("component-1", "component-9")).unwrap();
    assert!(Netlist::parse(&document.to_string()).is_err(), "the checked reader refuses these addresses");
    let pin = |part: &str, terminal: &str| json!({"part":part,"terminal":terminal});
    let pair = |a: Value, b: Value| serde_json::from_value::<TwinPin>(json!({"reference":a,"twin":b})).unwrap();

    let unconnected = compare_twins(&reference, &twin, &[pair(pin("component-1", "7"), pin("component-9", "7"))]).unwrap();
    assert_eq!(unconnected, json!({"matches":true,"differences":[]}));
    let one_sided = compare_twins(&reference, &twin, &[pair(pin("component-1", "7"), pin("component-9", "1"))]).unwrap();
    assert_eq!(one_sided["differences"][0]["reference_net"], Value::Null, "{one_sided}");
    assert_eq!(one_sided["differences"][0]["twin_net"], json!("N1"), "{one_sided}");

    for unknown in [
        pair(pin("component-1", "99"), pin("component-9", "99")),
        pair(pin("ghost", "1"), pin("ghost", "1")),
        pair(pin("component-1", "1"), pin("component-9", "99")),
    ] {
        let refused = compare_twins(&reference, &twin, std::slice::from_ref(&unknown));
        assert!(
            matches!(&refused, Err(CommandError::InvalidParams(message)) if message.starts_with("unknown or repeated pin")),
            "{unknown:?}: {refused:?}"
        );
    }
}

/// Multi-input and full-tree comparisons, both accepted and refused, leave a non-empty project's
/// revision, snapshot Arc, encoded documents and Undo/Redo history untouched.
#[test]
fn inputs_and_full_preserve_project_snapshot_and_undo_history() {
    let Fixture { mut session, .. } = fixture();
    let before_rename = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    session.apply("project.rename", &json!({"name":"Undo Guard"})).unwrap();
    let before = session.snapshot().unwrap();
    let before_bytes = crate::persistence::encode_documents(before.clone()).unwrap();
    let revision = session.revision();
    let text = exported(&mut session);
    let mut moved: Value = serde_json::from_str(&text).unwrap();
    let moved_net = moved["nets"][0]["name"].clone();
    moved["nets"][0]["name"] = json!(format!("{}-renamed", moved_net.as_str().unwrap()));

    for params in [
        json!({"inputs":["open",{"netlist":text},{"netlist":moved.to_string()}],"report":"full"}),
        json!({"inputs":["open","open","open"],"report":"full"}),
    ] {
        let out = session.execute(COMPARE_NETLIST, &params).unwrap();
        assert_eq!(out["revision"], json!(revision));
        assert!(out["comparison"]["nets"].is_array());
        assert_eq!(session.apply(COMPARE_NETLIST, &params).unwrap(), revision);
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
    }

    let nine: Vec<Value> = vec![json!("open"); MAX_INPUTS + 1];
    for refused in [
        json!({}),
        json!({"netlist":text,"inputs":["open","open"]}),
        json!({"inputs":["open"]}),
        json!({"inputs":nine}),
        json!({"inputs":["open",{"netlist":"{}"}],"report":"full"}),
        json!({"inputs":["open",{"netlist":text}],"report":"tree"}),
    ] {
        assert!(session.execute(COMPARE_NETLIST, &refused).is_err(), "{refused}");
        assert!(session.apply(COMPARE_NETLIST, &refused).is_err(), "{refused}");
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
    }

    // Undo still reverts the prior project rename, and Redo restores it.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before_rename);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
}

/// Prepared comparisons reuse one open-project export across repeated `"open"` inputs, reuse
/// reference lookups and net pairings across summary and full-tree assembly, pair a peer shared
/// by several slots once, work without an open project for file-only `inputs`, and stop
/// cooperatively when canceled.
#[test]
fn prepared_comparison_reuses_open_export_pairings_and_honours_cancellation() {
    let Fixture { mut session, .. } = fixture();
    let eight_open = json!({"inputs":vec!["open"; MAX_INPUTS],"report":"full"});
    let job = session.prepare_netlist_comparison_owned(eight_open.clone()).unwrap();
    let source = job.source().clone();
    assert!(source.is_current(&session));
    let (reply, stats) = job.finish_with_stats().unwrap();
    assert_eq!(stats.project_exports, 1, "8 open inputs must export the project once");
    assert_eq!(stats.reference_places_builds, 0, "identical shared Arc inputs skip reference indexing");
    assert_eq!(stats.pairings, 0, "identical shared Arc inputs skip redundant net pairing");
    assert_eq!(reply["revision"], json!(session.revision()));
    assert_eq!(reply["comparison"]["matches"], true);
    assert_eq!(reply["comparison"]["identical"], true);
    assert_eq!(reply["comparison"]["comparisons"].as_array().unwrap().len(), MAX_INPUTS - 1);
    for net in reply["comparison"]["nets"].as_array().unwrap() {
        assert_eq!(statuses(net), vec!["same"; MAX_INPUTS]);
        for row in net["terminals"].as_array().unwrap() {
            assert_eq!(statuses(row), vec!["same"; MAX_INPUTS]);
        }
    }

    // File-only multi-input full comparison needs no open project and pairs each distinct peer once.
    let empty = Session::default();
    let (base, moved) = (five_nets(false), five_nets(true));
    let file_job =
        empty.prepare_netlist_comparison_owned(json!({"inputs":[{"netlist":base},{"netlist":base},{"netlist":moved}],"report":"full"})).unwrap();
    let (file_reply, file_stats) = file_job.finish_with_stats().unwrap();
    assert_eq!(file_stats.project_exports, 0);
    assert_eq!(file_stats.reference_places_builds, 1);
    assert_eq!(file_stats.pairings, 2, "two distinct peers in full mode must pair once each, not twice");
    assert_eq!(file_reply["revision"], json!(0));
    assert_eq!(file_reply["comparison"]["comparisons"].as_array().unwrap().len(), 2);
    assert_eq!(file_reply["comparison"]["nets"].as_array().unwrap().len(), 5);

    // A file reference against two open inputs: both open slots share one export, which is
    // paired and compared once, and both report the same moved terminal.
    let Fixture { session: mut open_session, u1, .. } = fixture();
    let mut edited: Value = serde_json::from_str(&exported(&mut open_session)).unwrap();
    let to = net_of(&edited, &u1, "1");
    move_terminal(&mut edited, &u1, "2", to);
    let mixed_job =
        open_session.prepare_netlist_comparison_owned(json!({"inputs":[{"netlist":edited.to_string()},"open","open"],"report":"full"})).unwrap();
    let (mixed_reply, mixed_stats) = mixed_job.finish_with_stats().unwrap();
    assert_eq!(mixed_stats.project_exports, 1, "two open inputs export the project once");
    assert_eq!(mixed_stats.reference_places_builds, 1);
    assert_eq!(mixed_stats.pairings, 1, "one shared open export behind two slots is paired once");
    let mixed = &mixed_reply["comparison"]["comparisons"];
    assert_eq!(mixed.as_array().unwrap().len(), 2);
    assert_eq!(mixed[0], mixed[1]);
    assert_eq!(kinds(&mixed[1]["differences"]), vec!["terminal_moved"]);

    // Cooperative cancellation short-circuits before doing work.
    let canceled = AtomicBool::new(true);
    let canceled_job = session.prepare_netlist_comparison_owned(eight_open).unwrap();
    assert_eq!(canceled_job.run_cancellable(&canceled).unwrap(), None);
    // A cancel that lands after the report is built, while it is serialized, still drops it;
    // a clear flag returns the built reply unchanged.
    let built = json!({"revision": 0, "comparison": {"matches": true}});
    assert_eq!(unless_cancelled(Some(built.clone()), &canceled), None);
    assert_eq!(unless_cancelled(Some(built.clone()), &AtomicBool::new(false)), Some(built));

    // Editing the session invalidates the captured source authority.
    session.apply("project.rename", &json!({"name":"Changed"})).unwrap();
    assert!(!source.is_current(&session));
}

/// Add a copy of R2 to `design` with terminal 1 on the net at `joined` and terminal 2 on a new
/// net, as a design changed after the file was exported would list it. Returns the new part ID.
fn add_part(design: &mut Netlist, r2: &str, joined: usize) -> &'static str {
    let mut part = design.components.iter().find(|component| component.id == r2).unwrap().clone();
    part.id = "component-99".into();
    part.units = Vec::new();
    design.components.push(part);
    let terminal = |number: &str| crate::netlist::TerminalRef { part: "component-99".into(), terminal: number.into() };
    design.nets[joined].terminals.push(terminal("1"));
    design.nets.push(Net { id: Some(uuid::Uuid::from_u128(99)), name: "NEW".into(), names: vec!["NEW".into()], terminals: vec![terminal("2")] });
    "component-99"
}

/// Done test: a part added to the design after the file was exported is reported with the
/// existing net (GND here) that gained its terminal, besides the part and the new net.
#[test]
fn an_added_part_shows_the_existing_net_it_joins() {
    let Fixture { session, r2, .. } = fixture();
    let file = session.project().unwrap().netlist().unwrap().netlist;
    let mut design = file.clone();
    design.nets[0].name = "GND".into();
    let mut file = file;
    file.nets[0].name = "GND".into();
    let part = add_part(&mut design, &r2, 0);
    let result = compare(&design, &file).unwrap();
    assert_eq!(result.differences.iter().map(|d| d.kind).collect::<Vec<_>>(), vec![Kind::PartMissing, Kind::NetMissing]);
    assert_eq!(result.net_changes, vec![NetChange { expected_net: 0, found_net: 0, gained: vec![Address { part, terminal: "1" }], lost: vec![] }]);
    let report = serde_json::to_value(&result).unwrap();
    assert_eq!(report["net_changes"], json!([{"expected_net":0,"found_net":0,"gained":[{"part":part,"terminal":"1"}],"lost":[]}]));
}

/// Done test: a part removed from the design is reported with the existing net that lost its
/// terminal, besides the part and the net only the file has.
#[test]
fn a_removed_part_shows_the_existing_net_it_leaves() {
    let Fixture { session, r2, .. } = fixture();
    let design = session.project().unwrap().netlist().unwrap().netlist;
    let mut file = design.clone();
    let part = add_part(&mut file, &r2, 1);
    let result = compare(&design, &file).unwrap();
    assert_eq!(result.differences.iter().map(|d| d.kind).collect::<Vec<_>>(), vec![Kind::PartExtra, Kind::NetExtra]);
    assert_eq!(result.net_changes, vec![NetChange { expected_net: 1, found_net: 1, gained: vec![], lost: vec![Address { part, terminal: "1" }] }]);
}

/// Through the command: a file without R2 reports the design net that has R2.1 as gaining it,
/// and a terminal moved between nets appears as a loss on one net and a gain on the other.
/// Unchanged nets are not listed, and a matching file has no net changes.
#[test]
fn net_changes_list_only_nets_whose_members_differ() {
    let Fixture { mut session, u1, r2, .. } = fixture();
    let text = exported(&mut session);
    assert_eq!(run(&mut session, &text)["net_changes"], json!([]));
    let original: Value = serde_json::from_str(&text).unwrap();

    let mut without = original.clone();
    without["components"].as_array_mut().unwrap().retain(|component| component["id"] != r2.as_str());
    for net in without["nets"].as_array_mut().unwrap() {
        net["terminals"].as_array_mut().unwrap().retain(|t| t["part"] != r2.as_str());
    }
    without["unconnected"].as_array_mut().unwrap().retain(|t| t["part"] != r2.as_str());
    let result = run(&mut session, &without.to_string());
    let net = net_of(&original, &r2, "1");
    assert_eq!(result["net_changes"], json!([{"expected_net":net,"found_net":net,"gained":[{"part":r2,"terminal":"1"}],"lost":[]}]));

    let (from, to) = (net_of(&original, &u1, "2"), net_of(&original, &u1, "1"));
    let mut moved = original.clone();
    move_terminal(&mut moved, &u1, "2", to);
    let result = run(&mut session, &moved.to_string());
    let gained = json!({"expected_net":from,"found_net":from,"gained":[{"part":u1,"terminal":"2"}],"lost":[]});
    let lost = json!({"expected_net":to,"found_net":to,"gained":[],"lost":[{"part":u1,"terminal":"2"}]});
    let expected = if from < to { json!([gained, lost]) } else { json!([lost, gained]) };
    assert_eq!(result["net_changes"], expected);
}

/// Done test: a renamed net stays a rename note and is not also reported as gaining or losing
/// terminals, with or without persistent IDs; renamed while gaining a part's terminal, only
/// that terminal is listed.
#[test]
fn a_renamed_net_is_not_a_membership_change() {
    let Fixture { mut session, r2, .. } = fixture();
    let text = exported(&mut session);
    let mut renamed: Value = serde_json::from_str(&text).unwrap();
    renamed["nets"][1]["name"] = json!("RENAMED");
    renamed["nets"][1]["names"] = json!(["RENAMED"]);
    let result = run(&mut session, &renamed.to_string());
    assert_eq!(kinds(&result["notes"]), vec!["net_renamed", "net_renamed"]);
    assert_eq!(result["net_changes"], json!([]));
    for net in renamed["nets"].as_array_mut().unwrap() {
        net["id"] = Value::Null;
    }
    let result = run(&mut session, &renamed.to_string());
    assert_eq!(result["differences"], json!([]));
    assert_eq!(result["net_changes"], json!([]));

    let file = session.project().unwrap().netlist().unwrap().netlist;
    let mut design = file.clone();
    let part = add_part(&mut design, &r2, 1);
    let mut file = file;
    file.nets[1].name = "RENAMED".into();
    let result = compare(&design, &file).unwrap();
    assert_eq!(result.notes.iter().map(|n| n.kind).collect::<Vec<_>>(), vec![Kind::NetRenamed]);
    assert_eq!(result.net_changes, vec![NetChange { expected_net: 1, found_net: 1, gained: vec![Address { part, terminal: "1" }], lost: vec![] }]);
}

/// Net changes share the report's row and byte budgets: an added part costs a part row, a net
/// row and the net-change entry, and the entry's encoded bytes are charged before it is kept.
#[test]
fn net_changes_count_toward_the_report_budget() {
    let Fixture { session, r2, .. } = fixture();
    let file = session.project().unwrap().netlist().unwrap().netlist;
    let mut design = file.clone();
    add_part(&mut design, &r2, 0);
    let report = compare_with_budget(&design, &file, 4_096, 3).unwrap();
    assert_eq!((report.differences.len(), report.net_changes.len()), (2, 1));
    assert!(matches!(compare_with_budget(&design, &file, 4_096, 2), Err(CommandError::Unavailable(_))));
    let bytes: usize = report.differences.iter().map(|row| serde_json::to_vec(row).unwrap().len() + 1).sum::<usize>()
        + serde_json::to_vec(&report.net_changes[0]).unwrap().len()
        + 1;
    assert!(compare_with_budget(&design, &file, bytes, 3).is_ok());
    assert!(matches!(compare_with_budget(&design, &file, bytes - 1, 3), Err(CommandError::Unavailable(_))));
}
