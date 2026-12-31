//! Synchronous exclusions exercised through the two production MCP dispatchers.

use super::{EXCLUSIONS, IdleEditor, Pair, Session, Value, json, seed};
use pcbcraft_mcp::Headless;
use std::collections::BTreeSet;

mod boards;
mod library;
mod review;
mod schematic;

// P1b's original 51-command scope, independent of commands added later on main.
const ORIGINAL_EXCLUSIONS: &[&str] = &[
    "library.load_source",
    "library.prepare_part_publication",
    "library.prepare_publication",
    "library.remove_source",
    "library.resolve_part",
    "nets.promote",
    "nets.resolve_ambiguity",
    "part.set_selection",
    "pcb.add_tracks",
    "pcb.add_via",
    "pcb.add_zone",
    "pcb.adopt_assembly_profile",
    "pcb.apply_update",
    "pcb.cancel_board_setup_preview",
    "pcb.cancel_update",
    "pcb.check_design",
    "pcb.create_board",
    "pcb.delete_tracks",
    "pcb.delete_zones",
    "pcb.initialize_board_setup",
    "pcb.initialize_update_baseline",
    "pcb.move_tracks",
    "pcb.paste",
    "pcb.preview_assembly_profile",
    "pcb.preview_board_setup",
    "pcb.preview_update",
    "pcb.reshape_tracks",
    "pcb.set_assembly_profile",
    "pcb.set_track_width",
    "pcb.set_via_net",
    "pcb.set_via_size",
    "pcb.set_zone",
    "project.new",
    "schematic.add_hierarchical_label",
    "schematic.attach_junction",
    "schematic.break_wire",
    "schematic.connect_pins",
    "schematic.create_sheet",
    "schematic.delete_wire_segment",
    "schematic.draw_wire",
    "schematic.heal_wires",
    "schematic.move_junction",
    "schematic.move_wire_corner",
    "schematic.move_wire_segment",
    "schematic.paste",
    "schematic.place_net_label",
    "schematic.place_part",
    "schematic.place_sheet",
    "schematic.place_unit",
    "schematic.slice_wire",
    "sheet.create",
];

// The desktop intercepts these requests before call_editor. Running them through the idle
// editor would exercise the synchronous fallback, not the desktop worker and publication.
const DEFERRED: &[&str] = &[
    "pcb.add_tracks",
    "pcb.add_via",
    "pcb.check_design",
    "pcb.delete_tracks",
    "pcb.move_tracks",
    "pcb.reshape_tracks",
    "pcb.set_track_width",
    "pcb.set_via_net",
    "pcb.set_via_size",
];

#[derive(Default)]
struct Cases(BTreeSet<&'static str>);

impl Cases {
    /// Record only successful pairs, and reject a repeated acceptance case.
    fn record(&mut self, command: &'static str) {
        assert!(self.0.insert(command), "duplicate remainder case: {command}");
    }

    /// Run one authored edit in two independently opened sessions at their current revision.
    /// Compare the full replies and committed inspections before checking one-step Undo.
    fn edit(&mut self, fixture: &Session, command: &'static str, mut params: Value, normalize: impl Fn(&Value, &Value) -> Value) -> Value {
        let mut pair = Pair::open(fixture);
        let before = pair.inspect();
        if params.get("expected_revision") == Some(&Value::Null) {
            params["expected_revision"] = before["revision"].clone();
        }
        let reply = execute(&mut pair, command, [&params, &params]);
        let result = check_edit(&mut pair, &before, command, reply, normalize);
        self.record(command);
        result
    }
}

/// Allow a preview's own authority to travel back only to the adapter that issued it.
/// All ordinary requests pass the same parameter value to both adapters.
fn execute(pair: &mut Pair, command: &str, [headless, live]: [&Value; 2]) -> [Value; 2] {
    use pcbcraft_mcp::{Backend, live::call_editor};
    let request = |params: &Value| json!({"command":command,"params":params});
    let result = |result: Result<Value, pcbcraft_mcp::Failure>, side: &str| result.unwrap_or_else(|error| panic!("{side} {command}: {error:?}"));
    [
        result(pair.headless.call("engine.execute", request(headless)), "headless"),
        result(call_editor(&mut pair.live, &json!({"method":"engine.execute","params":request(live)})), "live"),
    ]
}

/// Require an observable one-revision edit, identical inspected state, and one-step Undo.
/// Report fields that a command adds to its reply must be present, and an ID field must name
/// the object in the inspected state; they are removed before the replies are compared.
fn check_edit(pair: &mut Pair, before: &Value, command: &str, [mut a, mut b]: [Value; 2], normalize: impl Fn(&Value, &Value) -> Value) -> Value {
    let (headless, live) = pair.call("project.inspect", json!({}));
    let report: &[&str] = match command {
        "pcb.create_board" => &["next"],
        "schematic.draw_wire" => &["wire_changes"],
        "schematic.place_part" => &["placed_part"],
        "pcb.add_zone" => &["zone_id"],
        "pcb.apply_update" => &["board_update_result", "board_update_residual"],
        "schematic.create_sheet" => &["sheet_id", "sheet_symbol_id"],
        "schematic.add_hierarchical_label" => &["label_id"],
        _ => &[],
    };
    if !report.is_empty() {
        for field in report {
            assert!(!a[*field].is_null(), "headless {command} omitted {field}");
        }
        assert_eq!(normalize(before, &a), normalize(before, &b), "reply after {command}");
        for reply in [&mut a, &mut b] {
            for &field in report {
                let sheets = &reply["project"]["sheets"];
                let expected = match field {
                    "zone_id" => Some(reply["project"]["boards"][0]["zones"][0]["id"].clone()),
                    "board_update_result" => Some(json!({"complete":true,"remaining_changes":0})),
                    "sheet_id" => Some(sheets[1]["id"].clone()),
                    "sheet_symbol_id" => Some(sheets[0]["schematic"]["sheet_symbols"][0]["id"].clone()),
                    "label_id" => Some(sheets[1]["schematic"]["hierarchical_labels"][0]["id"].clone()),
                    _ => None,
                };
                if let Some(expected) = expected {
                    assert_eq!(reply[field], expected, "{command} {field}");
                }
                if field == "board_update_residual" {
                    assert_eq!(reply[field]["status"], "compared");
                    assert_eq!(reply[field]["change_count"], 0);
                }
                reply.as_object_mut().unwrap().remove(field);
            }
        }
    }
    assert_eq!(a, headless.unwrap(), "headless reply after {command}");
    assert_eq!(b, live.unwrap(), "live reply after {command}");
    assert_eq!(normalize(before, &a), normalize(before, &b), "committed state after {command}");
    assert!(a["revision"].as_u64().unwrap() > before["revision"].as_u64().unwrap(), "revision after {command}");
    assert_ne!(a["project"], before["project"], "{command} did not edit the project");
    assert_eq!(a["can_undo"], true);
    let undone = pair.same_reply("engine.execute", json!({"command":"edit.undo","params":{}}));
    assert_eq!(undone["project"], before["project"], "undo of {command}");
    assert_eq!(undone["can_undo"], false, "extra history after {command}");
    assert_eq!(undone["can_redo"], true);
    a
}

/// Compare without relaxing any field of the reply.
fn exact(_: &Value, after: &Value) -> Value {
    after.clone()
}

/// A per-side bijection for selected fresh UUIDs. Replace aliases of a selected identity
/// throughout inspection (including file paths) so references still compare. A new board's
/// folder carries the first 12 hex digits of its UUID, so that short form is an alias too.
/// Never mask any ID that existed in the shared fixture, and never coalesce two allocated identities.
struct FreshIds {
    fixture: String,
    bindings: Vec<String>,
}

impl FreshIds {
    /// Keep the common pre-command state as the exclusion set for fresh IDs.
    fn new(before: &Value) -> Self {
        Self { fixture: before.to_string(), bindings: Vec::new() }
    }

    /// Bind one expected allocation, in logical rather than UUID sort order.
    fn bind(&mut self, value: &Value) {
        let id = value.as_str().expect("expected a newly allocated UUID");
        assert_eq!(id.len(), 36, "invalid UUID: {id}");
        assert!(
            id.bytes().enumerate().all(|(i, ch)| if [8, 13, 18, 23].contains(&i) {
                ch == b'-'
            } else {
                ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase()
            }),
            "invalid UUID: {id}"
        );
        assert_ne!(id, "00000000-0000-0000-0000-000000000000");
        assert!(!self.fixture.contains(id), "reused fixture identity: {id}");
        assert!(!self.fixture.contains(&short_form(id)), "reused fixture folder prefix: {id}");
        assert!(!self.bindings.iter().any(|known| known == id), "duplicate allocation: {id}");
        assert!(!self.bindings.iter().any(|known| short_form(known) == short_form(id)), "ambiguous folder prefix: {id}");
        self.bindings.push(id.to_owned());
    }

    /// Compare all remaining fields after substituting the same names for the selected IDs.
    fn canonical(self, after: &Value) -> Value {
        let text = self.bindings.iter().enumerate().fold(after.to_string(), |text, (index, id)| {
            text.replace(id, &format!("<new-{index}>")).replace(&short_form(id), &format!("<prefix-{index}>"))
        });
        serde_json::from_str(&text).expect("identity substitution preserves JSON")
    }
}

/// Folder aliases compare across sessions but cannot stand in for full UUID references.
#[test]
fn command_parity_distinguishes_truncated_references() {
    let canonical = |id: &str, truncated: bool| {
        let mut ids = FreshIds::new(&Value::Null);
        ids.bind(&Value::from(id));
        let definition = if truncated { short_form(id) } else { id.to_owned() };
        ids.canonical(&serde_json::json!({"definition":definition,"folder":short_form(id)}))
    };
    let first = canonical("12345678-1234-1234-1234-123456789abc", false);
    let second = "abcdef01-2345-6789-abcd-ef0123456789";
    assert_eq!(first, canonical(second, false));
    assert_ne!(first, canonical(second, true));
}

/// The 12 leading hex digits that name a new board's storage folder.
fn short_form(id: &str) -> String {
    id.replace('-', "")[..12].to_owned()
}

/// Build a document without going through either of the dispatchers under comparison.
fn project(board: bool) -> Session {
    let mut session = Session::default();
    session.execute("project.new", &json!({"create_board":board})).unwrap();
    session
}

/// Start without a project so New genuinely creates a fresh document in each adapter.
fn new_project(cases: &mut Cases) {
    let mut pair = Pair { headless: Headless::default(), live: IdleEditor(Session::default()) };
    let before = pair.inspect();
    assert!(before["project"].is_null());
    let params = json!({"name":"Fresh parity project"});
    let reply = execute(&mut pair, "project.new", [&params, &params]);
    let normalize = |before: &Value, after: &Value| {
        let p = &after["project"];
        let mut ids = FreshIds::new(before);
        for id in
            [&p["id"], &p["sheets"][0]["id"], &p["sheet_instances"]["circuit_uses"][0]["id"], &p["sheet_instances"]["sheet_occurrences"][0]["id"]]
        {
            ids.bind(id);
        }
        ids.canonical(after)
    };
    let result = check_edit(&mut pair, &before, "project.new", reply, normalize);
    assert_eq!(result["project"]["name"], params["name"]);
    cases.record("project.new");
}

/// Exercise each original synchronous exclusion exactly once as an acceptance case.
#[test]
fn command_parity_synchronous_remainder() {
    let mut cases = Cases::default();
    new_project(&mut cases);
    schematic::run(&mut cases);
    boards::run(&mut cases);
    library::run(&mut cases);
    review::run(&mut cases);
    let catalog_exclusions: BTreeSet<_> = EXCLUSIONS.iter().flat_map(|(_, ids)| ids.iter().copied()).collect();
    let mut expected: BTreeSet<_> = ORIGINAL_EXCLUSIONS.iter().copied().collect();
    assert_eq!(expected.len(), 51);
    assert!(expected.is_subset(&catalog_exclusions), "missing predecessor exclusions: {:?}", expected.difference(&catalog_exclusions));
    for id in DEFERRED {
        assert!(expected.remove(id), "not a unique predecessor exclusion: {id}");
    }
    assert_eq!(cases.0, expected, "the original exclusions must partition into paired cases and deferred work");
}
