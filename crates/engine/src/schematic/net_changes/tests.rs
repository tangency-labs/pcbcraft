//! Net-change reports and dry runs of schematic moves, on fixtures built with the same
//! commands a client uses: a VCC label on the free end of a wire to two capacitors' top pins.
use crate::{CONNECT_PINS, DRAW_WIRE, MOVE_ITEMS, PLACE_SYMBOL, Project, ROTATE_SYMBOL, Session, net_labels, nets::State, schematic::Point};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

const G: i64 = crate::schematic::GRID_NM;

/// Run a command through `execute` at the current revision and require it to succeed.
fn run(s: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap_or_else(|error| panic!("{command} {params}: {error}"))
}

/// A symbol's terminals and pin positions, top (smallest y) first.
fn pins(project: &Project, symbol: &str) -> Vec<(String, Point)> {
    let symbol = project.symbol(symbol).unwrap();
    let mut pins: Vec<_> = symbol.terminals().into_iter().map(|t| t.number().to_owned()).zip(symbol.pins()).collect();
    pins.sort_by_key(|(_, at)| (at.y_nm, at.x_nm));
    pins
}

/// Two capacitors whose top pins are joined, and a wire from the first top pin to a free end
/// 8 grid steps to its left carrying a local VCC label. Returns the session and the label ID.
fn labelled_supply() -> (Session, String) {
    let mut s = Session::default();
    s.execute("project.new", &json!({"name":"Net changes"})).unwrap();
    let mut caps = Vec::new();
    for x in [0, 8 * G] {
        run(&mut s, PLACE_SYMBOL, json!({"definition":"capacitor","x_nm":x,"y_nm":0,"rotation":0}));
        caps.push(s.project().unwrap().symbols().last().unwrap().id());
    }
    let (first, at) = pins(s.project().unwrap(), &caps[0])[0].clone();
    let second = pins(s.project().unwrap(), &caps[1])[0].0.clone();
    run(&mut s, CONNECT_PINS, json!({"from":{"symbol":caps[0],"terminal":first},"to":{"symbol":caps[1],"terminal":second}}));
    let end = json!({"x_nm": at.x_nm - 8 * G, "y_nm": at.y_nm});
    run(&mut s, DRAW_WIRE, json!({"from":end,"to":{"symbol":caps[0],"terminal":first},"bends":[]}));
    run(&mut s, net_labels::ADD, json!({"name":"VCC","style":"local","x_nm":at.x_nm - 8 * G,"y_nm":at.y_nm}));
    let label = s.project().unwrap().net_labels().last().unwrap().object_id();
    (s, label)
}

/// Move only `label` by `dx` grid steps, listing no symbols or wires. A connected grab keeps
/// a label on the wire it sits on, so pulling it off takes `disconnect`, as Move (M) does.
fn move_label(label: &str, dx: i64, disconnect: bool) -> Value {
    json!({"items":{"net_labels":[label]},"dx_nm":dx * G,"dy_nm":0,"disconnect":disconnect})
}

/// The rows of one `net_changes` list, after checking its count and truncation flag agree.
fn rows<'a>(report: &'a Value, list: &str) -> &'a Vec<Value> {
    let rows = report["net_changes"][list]["changes"].as_array().unwrap_or_else(|| panic!("{report}"));
    assert_eq!(report["net_changes"][list]["count"], rows.len(), "{report}");
    assert_eq!(report["net_changes"][list]["truncated"], false, "{report}");
    rows
}

/// Each persistent-ID row as its change and net name, which do not depend on fresh UUIDs.
fn id_changes(report: &Value) -> Vec<(Value, Value)> {
    rows(report, "net_ids").iter().map(|row| (row["change"].clone(), row["name"].clone())).collect()
}

/// The active persistent ID of the net named `name`.
fn net_id(project: &Project, name: &str) -> String {
    let all = project.net_registry.records.iter().map(|record| record.id).collect();
    super::names(project, &all).into_iter().find(|(_, net)| net == name).map(|(id, _)| id.to_string()).unwrap_or_else(|| panic!("no net {name}"))
}

/// `count` capacitors in rows of eight, each with a local VCC label on its top pin and nothing
/// wired, so one net joins them by name. Returns the session and the label IDs.
fn labelled_pins(count: usize) -> (Session, Vec<String>) {
    let mut s = Session::default();
    s.execute("project.new", &json!({"name":"Dense net changes"})).unwrap();
    for index in 0..count as i64 {
        run(&mut s, PLACE_SYMBOL, json!({"definition":"capacitor","x_nm":index % 8 * 16 * G,"y_nm":index / 8 * 16 * G,"rotation":0}));
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        let at = pins(s.project().unwrap(), &symbol)[0].1;
        run(&mut s, net_labels::ADD, json!({"name":"VCC","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    }
    let labels = s.project().unwrap().net_labels().iter().map(|label| label.object_id()).collect();
    (s, labels)
}

/// One edit that splits a net into more branches than a row carries, and the one that joins
/// them again, each report a single row with the first names, their total and the truncation
/// flag. The dry runs agree with the edits.
#[test]
fn a_dense_split_and_join_name_a_bounded_prefix_and_count_the_rest() {
    let pins = super::MAX_REPORTED_DETAIL + 4;
    let (mut s, labels) = labelled_pins(pins);
    for (dx, change, nested, total) in [(-4, "split", "into", "into_count"), (4, "joined", "from", "from_count")] {
        let mut params = json!({"items":{"net_labels":labels},"dx_nm":dx * G,"dy_nm":0,"disconnect":true,"dry_run":true});
        let planned = run(&mut s, MOVE_ITEMS, params.clone());
        params["dry_run"] = json!(false);
        params["expected_revision"] = json!(s.revision());
        let moved = s.execute_without_inspection(MOVE_ITEMS, &params).unwrap();
        let report = &moved["net_changes"]["connectivity"];
        assert_eq!(report, &planned["net_changes"]["connectivity"]);
        assert_eq!(report["truncated"], true, "{report}");
        let rows = report["changes"].as_array().unwrap();
        assert_eq!(report["count"], rows.len(), "{report}");
        let row = rows.iter().find(|row| row["change"] == change).unwrap_or_else(|| panic!("{report}"));
        assert_eq!(row["net"], "VCC", "{report}");
        assert_eq!(row[nested].as_array().unwrap().len(), super::MAX_REPORTED_DETAIL, "{report}");
        assert!(row[total].as_u64().unwrap() >= pins as u64, "{report}");
        assert!(moved["net_changes"].to_string().len() <= super::MAX_REPORT_BYTES);
    }
}

/// An identity with far more candidate branches than a row carries reports the first of them,
/// the total and the truncation flag.
#[test]
fn an_ambiguous_identity_lists_a_bounded_prefix_of_its_branches() {
    let (s, _) = labelled_supply();
    let before = s.project().unwrap();
    let vcc: Uuid = net_id(before, "VCC").parse().unwrap();
    let branches: Vec<_> = (1..=5_000).map(Uuid::from_u128).collect();
    let mut records = (*before.net_registry.records).clone();
    let record = records.iter_mut().find(|record| record.id == vcc).unwrap();
    let snapshot = crate::board::update::SourceCapture { capture_id: vcc, content_digest: "0".repeat(64) };
    record.state = State::Ambiguous { snapshot, branches: branches.clone() };
    let mut after = before.clone();
    after.net_registry = Arc::new(crate::nets::Registry { records: Arc::new(records), pairs: before.net_registry.pairs.clone() });

    let report = super::report(before, &after, None);
    let ids = &report["net_ids"];
    assert_eq!((&ids["count"], &ids["truncated"]), (&json!(1), &json!(true)), "{ids}");
    let row = &ids["changes"][0];
    assert_eq!((&row["change"], &row["name"], &row["branches_count"]), (&json!("ambiguous"), &json!("VCC"), &json!(5_000)), "{row}");
    assert_eq!(row["branches"], json!(branches[..super::MAX_REPORTED_DETAIL]), "{row}");
}

/// Rows that each stay within the nested limit still share the byte budget: the list stops at
/// a prefix, reads no entry it cannot carry, and counts every row.
#[test]
fn a_list_of_wide_rows_stays_within_its_bytes() {
    let mut list = super::ReportList::new(super::MAX_REPORT_BYTES / 2);
    let name = "\"".repeat(200);
    let read = std::cell::Cell::new(0);
    for _ in 0..300 {
        let entries = (0..1_000).map(|_| {
            read.set(read.get() + 1);
            json!(name)
        });
        list.push_with("from", "from_count", 1_000, entries, || json!({"change": "joined", "net": name}));
    }
    let report = list.into_value();
    assert_eq!((&report["count"], &report["truncated"]), (&json!(300), &json!(true)));
    assert!(report.to_string().len() <= super::MAX_REPORT_BYTES / 2 + super::ENVELOPE_BYTES);
    let rows = report["changes"].as_array().unwrap();
    assert!(!rows.is_empty() && rows.len() < super::MAX_REPORTED_NET_CHANGES, "{}", rows.len());
    assert!(rows.iter().all(|row| row["from_count"] == 1_000));
    let carried: usize = rows.iter().map(|row| row["from"].as_array().unwrap().len()).sum();
    assert!(read.get() <= carried + rows.len(), "read {} entries for {carried}", read.get());
}

/// Moving the label off the wire end with `disconnect` splits VCC and gives the capacitors'
/// net a new persistent ID. The dry run reports that exactly as the edit does and changes
/// nothing, also through `apply`; the committed move answers the inspection with the same
/// report.
#[test]
fn a_label_moved_off_its_wire_reports_the_split_and_its_dry_run_changes_nothing() {
    let (mut s, label) = labelled_supply();
    let before = s.snapshot().unwrap();
    let (revision, can_undo) = (s.revision(), s.inspect()["can_undo"].clone());
    let mut dry = move_label(&label, -4, true);
    dry["dry_run"] = json!(true);
    let planned = run(&mut s, MOVE_ITEMS, dry.clone());
    assert_eq!(planned["dry_run"], true, "{planned}");
    assert_eq!(planned["revision"], revision);
    assert!(planned.get("project").is_none(), "a dry run answers without the inspection: {planned}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "a dry run publishes nothing");
    assert_eq!(s.inspect()["can_undo"], can_undo);
    dry["expected_revision"] = json!(revision);
    assert_eq!(s.apply(MOVE_ITEMS, &dry).unwrap(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "apply honours dry_run too");

    let changes = rows(&planned, "connectivity");
    assert!(
        changes.iter().any(|row| matches!(row["change"].as_str(), Some("split" | "renamed")) && row.to_string().contains("\"VCC\"")),
        "{planned}"
    );
    assert!(id_changes(&planned).iter().any(|(change, _)| change == "added"), "the capacitors' net gets a new ID: {planned}");

    let moved = run(&mut s, MOVE_ITEMS, move_label(&label, -4, true));
    assert_eq!(moved["revision"], revision + 1);
    assert!(moved["project"].is_object() && moved.get("dry_run").is_none(), "{moved}");
    assert_eq!(moved["net_changes"]["connectivity"], planned["net_changes"]["connectivity"]);
    assert_eq!(id_changes(&moved), id_changes(&planned));
}

/// Grabbing the free label back onto the wire end joins the nets again. The capacitors'
/// anonymous net is retired into VCC, which keeps its persistent ID (#1212). Without
/// inspection the reply is the revision and the report alone.
#[test]
fn a_label_moved_back_reports_the_join_and_the_retired_id() {
    let (mut s, label) = labelled_supply();
    run(&mut s, MOVE_ITEMS, move_label(&label, -4, true));
    let vcc = net_id(s.project().unwrap(), "VCC");
    let mut back = move_label(&label, 4, false);
    back["expected_revision"] = json!(s.revision());
    let joined = s.execute_without_inspection(MOVE_ITEMS, &back).unwrap();
    let keys: Vec<_> = joined.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["net_changes", "revision"], "{joined}");
    let changes = rows(&joined, "connectivity");
    assert!(changes.iter().any(|row| row["change"] == "joined" && row["net"] == "VCC"), "{joined}");
    let retired = rows(&joined, "net_ids");
    assert!(retired.iter().any(|row| row["change"] == "retired" && row["reason"] == "merged" && row["successors"] == json!([vcc])), "{joined}");
    assert_eq!(net_id(s.project().unwrap(), "VCC"), vcc);
}

/// A connected grab of the label alone would pull it off its unselected wire, so it is refused
/// as a dry run and as an edit, naming the fix, and neither changes the project or its history.
#[test]
fn a_refused_label_grab_changes_nothing_also_as_a_dry_run() {
    let (mut s, label) = labelled_supply();
    let before = s.snapshot().unwrap();
    let (revision, can_undo) = (s.revision(), s.inspect()["can_undo"].clone());
    for dry_run in [true, false] {
        let mut grab = move_label(&label, -4, false);
        grab["dry_run"] = json!(dry_run);
        grab["expected_revision"] = json!(revision);
        let error = s.execute(MOVE_ITEMS, &grab).unwrap_err().to_string();
        assert!(error.contains("Select the wire too"), "dry_run {dry_run}: {error}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "dry_run {dry_run}");
        assert_eq!(s.revision(), revision);
        assert_eq!(s.inspect()["can_undo"], can_undo);
    }
}

/// A transform that keeps every connection reports empty lists; its dry run keeps the
/// revision and the edit observer's view unchanged.
#[test]
fn a_rotation_that_keeps_connections_reports_nothing() {
    let (mut s, _) = labelled_supply();
    let symbol = s.project().unwrap().symbols().last().unwrap().id();
    let before = s.snapshot().unwrap();
    let planned = run(&mut s, ROTATE_SYMBOL, json!({"symbol":symbol,"dry_run":true}));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let empty = json!({"count":0,"truncated":false,"changes":[]});
    assert_eq!(planned["net_changes"], json!({"connectivity":empty,"net_ids":empty}), "{planned}");
    let turned = run(&mut s, ROTATE_SYMBOL, json!({"symbol":symbol}));
    assert_eq!(turned["net_changes"], planned["net_changes"]);
}

/// A move selection may leave out any of its lists, while unknown lists, a malformed ID and an
/// empty selection are still refused; the published schema requires none of the lists.
#[test]
fn moved_items_default_omitted_lists_to_empty() {
    use crate::selection::Selection;
    let parsed = Selection::parse_partial(&json!({"net_labels":["net-label-1"]})).unwrap();
    assert!(parsed.symbols.is_empty() && parsed.wires.is_empty());
    assert!(Selection::parse(&json!({"net_labels":["net-label-1"]})).is_none(), "other commands keep their contract");
    assert!(Selection::parse_partial(&json!({"bogus":[]})).is_none());
    assert!(Selection::parse_partial(&json!({"wires":["wire-x"]})).is_none());
    assert!(crate::ParamKind::TransformSelection.schema().get("required").is_none());
    let (mut s, _) = labelled_supply();
    let before = s.snapshot().unwrap();
    let error = s.execute(MOVE_ITEMS, &json!({"items":{},"dx_nm":G,"dy_nm":0,"expected_revision":s.revision()})).unwrap_err();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "{error}");
}
