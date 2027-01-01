//! Compare the two MCP command dispatchers without a desktop window or transport.
//! The cases below and `EXCLUSIONS` partition the project command catalog.
//! Excluded commands are inventoried here, not exercised for parity.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};

use pcbcraft_engine as engine;
#[path = "../../engine/examples/demo_support/circular_guide.rs"]
mod guide_fixture;

use pcbcraft_engine::{Session, board::clipboard::BoardFragment, catalog, clipboard::Fragment, error_codes::ErrorCode, selection::Selection};
use pcbcraft_mcp::{
    Backend, Failure, Headless, is_window_command,
    live::{Editor, call_editor},
};
use serde_json::{Value, json};

#[path = "command_parity/remainder/mod.rs"]
mod remainder;

/// An idle editor that owns a separate project session and cannot run window commands.
struct IdleEditor(Session);

impl Editor for IdleEditor {
    fn session(&mut self) -> &mut Session {
        &mut self.0
    }
    fn refusal(&self, _: &str) -> Option<String> {
        None
    }
    fn window_commands(&self) -> Vec<Value> {
        Vec::new()
    }
    fn inspect(&self) -> Value {
        panic!("parity cases must inspect the project, not the editor")
    }
    fn run_window_command(&mut self, id: &str, _: &Value) -> Result<(), Failure> {
        panic!("parity case reached a window command: {id}");
    }
}

struct Pair {
    headless: Headless,
    live: IdleEditor,
}

impl Pair {
    /// Start separate histories from the same command-generated snapshot. IDs already in the
    /// fixture are inputs, so they must compare exactly rather than be stripped from replies.
    fn open(fixture: &Session) -> Self {
        let snapshot = fixture.snapshot().unwrap();
        let mut live = Session::default();
        live.open_snapshot(snapshot.clone());
        Self { headless: Headless::with_project(snapshot), live: IdleEditor(live) }
    }

    /// Send an identical request through the headless backend and the live editor dispatcher.
    fn call(&mut self, method: &str, params: Value) -> (Result<Value, Failure>, Result<Value, Failure>) {
        let live = call_editor(&mut self.live, &json!({"method":method,"params":&params}));
        (self.headless.call(method, params), live)
    }

    /// Matching refusals do not count as success.
    fn replies(&mut self, method: &str, params: &Value) -> (Value, Value) {
        let (headless, live) = self.call(method, params.clone());
        let headless = headless.unwrap_or_else(|err| panic!("headless {method} {params}: {err:?}"));
        let live = live.unwrap_or_else(|err| panic!("live {method} {params}: {err:?}"));
        (headless, live)
    }

    fn same_reply(&mut self, method: &str, params: Value) -> Value {
        let (headless, live) = self.replies(method, &params);
        assert_eq!(headless, live, "{method} {params}");
        headless
    }

    /// Compare the whole public snapshot as well as the command reply, including history flags.
    fn inspect(&mut self) -> Value {
        self.same_reply("project.inspect", json!({}))
    }
}

/// Read the one board's waivers through both adapters: the findings they accept and the stale
/// ones, without the ID each adapter gave them.
fn list_waivers(pair: &mut Pair) -> [Value; 2] {
    let request = json!({"command":"pcb.check_design","params":{},"inspect":false});
    let (mut headless, mut live) = pair.replies("engine.execute", &request);
    for reply in [&mut headless, &mut live] {
        for entry in reply["design_check"]["waived"].as_array_mut().into_iter().flatten() {
            entry["waiver"] = json!("<waiver>");
        }
        for entry in reply["design_check"]["stale_waivers"].as_array_mut().into_iter().flatten() {
            entry["waiver"]["id"] = json!("<waiver>");
        }
    }
    let [headless, live] = [headless, live].map(|reply| ["waived", "stale_waivers"].map(|list| reply["design_check"][list].clone()));
    assert_eq!(headless, live, "waivers");
    headless
}

/// Seed an in-memory fixture using the same command schemas as a client.
fn seed(session: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(session.revision());
    session.execute(command, &params).unwrap_or_else(|err| panic!("fixture {command}: {err}"))
}

#[derive(Clone, Copy)]
enum Mode {
    /// Read the reply with inspection on; compare state before and after.
    Read,
    /// Fetch a payload that must be preserved even with project inspection disabled.
    Payload(&'static str),
    /// Request a full result for an authored edit.
    Edit,
    /// Request a full result for an authored edit that attaches named report fields to inspection.
    EditWith(&'static [&'static str]),
    /// An authored edit that returns a named report field alongside the revision without inspection.
    EditReport(&'static str),
    /// A project parameter edit whose stored values are only visible through `parameter.list`.
    ParameterEdit,
    /// A variant edit whose authored choices are visible through `project.inspect_variants`.
    VariantEdit,
    /// A DRC waiver edit whose waivers are visible through `pcb.check_design`.
    WaiverEdit,
    /// Compare a topology deletion, matching only fresh capture UUIDs in inspection.
    CaptureEdit,
    /// The same comparison, with the edit itself returning only the revision.
    CaptureRevision,
    /// Validate and compare a prepared clipboard by pasting into a disposable snapshot.
    PreparedClipboard { board: bool },
    /// Request only the revision for an authored edit.
    Revision,
    /// An authored edit which still returns a payload without inspection.
    Cut,
    /// The command allocates identities; compare the revision reply and redact only the
    /// specified *new* identities in project inspection, not any of its existing IDs.
    Allocate(&'static [&'static [&'static str]]),
    /// Same as [`Self::Allocate`], for a creating command whose revision reply also returns the
    /// first allocated identity under the named field.
    AllocateWith(&'static str, &'static [&'static [&'static str]]),
}
use Mode::{
    Allocate, AllocateWith, CaptureEdit, CaptureRevision, Cut, Edit, EditReport, EditWith, ParameterEdit, Payload, PreparedClipboard, Read, Revision,
    VariantEdit, WaiverEdit,
};

/// Paths within a group are aliases of one fresh UUID. Different groups may not alias.
fn match_allocations(state: &mut Value, before: &Value, groups: &[&[&str]]) {
    let before = before.to_string();
    let mut distinct = BTreeSet::new();
    for (index, paths) in groups.iter().enumerate() {
        let id = state.pointer(paths[0]).and_then(Value::as_str).expect("allocated identity").to_owned();
        assert_uuid(&id, paths[0]);
        assert!(!before.contains(&id), "{}: reused existing identity {id}", paths[0]);
        assert!(distinct.insert(id.clone()), "{}: reused another new object's identity {id}", paths[0]);
        for path in *paths {
            let field = state.pointer_mut(path).unwrap_or_else(|| panic!("no allocated identity at {path}"));
            assert_eq!(field.as_str(), Some(id.as_str()), "{path} does not match {}", paths[0]);
            *field = json!(format!("<allocated-{index}>"));
        }
    }
}

/// A generated identity must be a nonzero canonical UUID.
fn assert_uuid(id: &str, path: &str) {
    assert_eq!(id.len(), 36, "{path}: {id}");
    for (index, byte) in id.bytes().enumerate() {
        if [8, 13, 18, 23].contains(&index) {
            assert_eq!(byte, b'-', "{path}: {id}");
        } else {
            assert!(byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte), "{path}: {id}");
        }
    }
    assert_ne!(id, "00000000-0000-0000-0000-000000000000");
}

/// Canonicalize only fresh capture references in topology records, preserving their sharing,
/// content digests, net and anchor UUIDs, and retirement/ambiguity data.
fn match_captures(mut inspected: Value, before: &Value) -> Value {
    let mut captures = BTreeMap::new();
    let before = before.to_string();
    let mut match_id = |snapshot: &mut Value| {
        let id = &mut snapshot["capture_id"];
        let raw = id.as_str().expect("snapshot capture ID");
        assert_uuid(raw, "net capture");
        if !before.contains(raw) {
            let index = captures.len();
            *id = json!(format!("<capture-{}>", captures.entry(raw.to_owned()).or_insert(index)));
        }
    };
    if let Some(records) = inspected.pointer_mut("/project/net_registry/records").and_then(Value::as_array_mut) {
        for record in records {
            if let Some(snapshot) = record.pointer_mut("/state/snapshot") {
                match_id(snapshot);
            }
            for source in record["lineage"].as_array_mut().expect("net lineage list") {
                match_id(&mut source["snapshot"]);
            }
        }
    }
    inspected
}

/// Use the fragment validator and the normal paste command; compare the resulting geometry and
/// style rather than UUIDs that belong to the disposable source and destination.
fn prepared_clipboard(reply: &mut Value, fixture: &Session, board: bool) {
    let text = reply["clipboard"].as_str().expect("prepared clipboard text");
    let mut dest = Session::default();
    dest.open_snapshot(fixture.snapshot().unwrap());
    let params = json!({"text":text,"x_nm":0,"y_nm":0});
    reply["clipboard"] = if board {
        let fragment = BoardFragment::from_text(text).unwrap();
        assert_eq!(fragment.counts(), (0, 1, 0, 0));
        let before: BTreeSet<_> = dest.project().unwrap().boards().next().unwrap().drawings().into_iter().map(|drawing| drawing.id).collect();
        seed(&mut dest, "pcb.paste", params);
        let view = dest.project().unwrap().boards().next().unwrap();
        let drawings = view.drawings();
        assert_eq!(drawings.len(), before.len() + 1);
        let added: Vec<_> = drawings.iter().filter(|drawing| !before.contains(&drawing.id)).collect();
        assert_eq!(added.len(), 1, "expected a single pasted drawing");
        let drawing = added[0];
        let layer = view.layers().into_iter().find(|layer| layer.id == drawing.layer).expect("pasted outline layer");
        json!({"anchor":fragment.anchor(),"points":drawing.points,"closed":drawing.closed,"stroke_nm":drawing.stroke_nm,"layer":layer.purpose})
    } else {
        let fragment = Fragment::from_text(text).unwrap();
        assert!(!fragment.has_hierarchy(), "prepared net labels must form a flat fragment");
        assert_eq!(fragment.counts(), (0, 0, 2));
        let before: BTreeSet<_> = dest.project().unwrap().net_labels().iter().map(|label| label.id).collect();
        seed(&mut dest, "schematic.paste", params);
        let labels = dest.project().unwrap().net_labels();
        assert_eq!(labels.len(), before.len() + 2);
        let pasted: Vec<_> = labels
            .iter()
            .filter(|label| !before.contains(&label.id))
            .map(|label| json!({"name":label.name,"at":label.at,"style":label.style,"rotation":label.rotation}))
            .collect();
        assert_eq!(pasted.len(), 2, "expected two pasted net labels");
        json!({"anchor":fragment.anchor(),"labels":pasted})
    };
}

/// Board drawings are sorted by UUID, so prepared coordinate paste must identify the new ID.
#[test]
fn command_parity_prepared_board_clipboard_selects_pasted_drawing() {
    let mut dest = Session::default();
    dest.execute("project.new", &json!({"create_board":true})).unwrap();
    let state = seed(&mut dest, "pcb.initialize_board_setup", json!({"copper_layers":2}));
    let layers = state["project"]["boards"][0]["layers"].as_array().unwrap();
    let outline = layers.iter().find(|layer| layer["purpose"] == "outline").unwrap()["id"].clone();
    for offset in 0..4_i64 {
        let shift = offset * 1_000_000;
        let points = [
            json!({"x_nm":1_000_000 + shift,"y_nm":1_000_000}),
            json!({"x_nm":20_000_000 + shift,"y_nm":1_000_000}),
            json!({"x_nm":20_000_000 + shift,"y_nm":20_000_000}),
            json!({"x_nm":1_000_000 + shift,"y_nm":20_000_000}),
        ];
        seed(&mut dest, "pcb.add_drawing", json!({"layer":outline,"closed":true,"points":points}));
    }
    let prepared = seed(&mut dest, "pcb.prepare_coordinate_paste", json!({"text":"0,0\n10,0\n10,5","units":"mm","closed":true}));
    let clipboard = prepared["clipboard"].clone();
    let mut expected = None;
    for _ in 0..8 {
        let mut reply = json!({"clipboard":clipboard});
        prepared_clipboard(&mut reply, &dest, true);
        let geometry = &reply["clipboard"];
        assert_eq!(geometry["points"].as_array().unwrap().len(), 3, "must select the pasted 3-point drawing, not a pre-existing outline");
        assert_eq!(geometry["closed"], true);
        assert_eq!(geometry["layer"], "outline");
        if let Some(first) = &expected {
            assert_eq!(geometry, first);
        } else {
            expected = Some(geometry.clone());
        }
    }
}

/// Root-label counts and geometry alone do not distinguish a flat fragment from a sheet tree.
#[test]
fn command_parity_rejects_prepared_labels_with_child_sheet() {
    let mut source = Session::default();
    source.execute("project.new", &json!({})).unwrap();
    seed(&mut source, "schematic.place_net_label", json!({"name":"A","style":"local","x_nm":0,"y_nm":0}));
    seed(&mut source, "schematic.place_net_label", json!({"name":"B","style":"local","x_nm":0,"y_nm":2_540_000}));
    let tree = seed(&mut source, "schematic.create_sheet", json!({"name":"Empty child","x_nm":12_700_000,"y_nm":0}));
    let block = tree["project"]["sheets"][0]["schematic"]["sheet_symbols"][0]["id"].as_str().unwrap().to_owned();
    let project = source.project().unwrap();
    let labels = Selection { net_labels: project.net_labels().iter().map(|label| label.object_id()).collect(), ..Default::default() };
    let flat = Fragment::capture(project, &labels).unwrap();
    let extended = Fragment::capture_with_hierarchy(project, &labels, &BTreeSet::from([block]), false).unwrap().to_text().unwrap();
    let decoded = Fragment::from_text(&extended).unwrap();
    assert_eq!(flat.counts(), (0, 0, 2));
    assert_eq!(decoded.counts(), flat.counts());
    assert_eq!(decoded.anchor(), flat.anchor());
    assert_eq!(decoded.hierarchy_counts(), (1, 0, 1));

    let mut dest = Session::default();
    dest.execute("project.new", &json!({})).unwrap();
    prepared_clipboard(&mut json!({"clipboard":flat.to_text().unwrap()}), &dest, false);
    let mut reply = json!({"clipboard":extended});
    // Only the hierarchical case may panic; the exact-selector runner needs an ordinary libtest result.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| prepared_clipboard(&mut reply, &dest, false)));
    let panic = outcome.expect_err("a hierarchical clipboard must be rejected");
    let message = panic.downcast_ref::<&str>().copied().or_else(|| panic.downcast_ref::<String>().map(String::as_str));
    assert_eq!(message, Some("prepared net labels must form a flat fragment"));
}

#[derive(Default)]
struct Coverage(BTreeSet<&'static str>);

impl Coverage {
    /// Exercise each case against a clean opening. An edit must advance history, and a read must
    /// leave it unchanged. Supply the revision of that opening to guarded commands only.
    fn run(&mut self, fixture: &Session, cases: &[(&'static str, Mode, Value)]) {
        for &(id, mode, ref params) in cases {
            let mut pair = Pair::open(fixture);
            let before = pair.inspect();
            let revision = before["revision"].as_u64().unwrap();
            let mut params = params.clone();
            if params.get("expected_revision") == Some(&Value::Null) {
                params["expected_revision"] = json!(revision);
            }
            if id == "pcb.apply_reference_rename" {
                let report = pair.same_reply("engine.execute", json!({"command":"pcb.preview_reference_renumber","params":{"board":params["board"],"expected_revision":revision},"inspect":false}));
                params["token"] = report["back_annotation_preview"]["token"].clone();
            }
            let list_parameters = |pair: &mut Pair| {
                pair.same_reply("engine.execute", json!({"command":"parameter.list","params":{"scope":"project"}}))["parameters"].clone()
            };
            let list_variants =
                |pair: &mut Pair| pair.same_reply("engine.execute", json!({"command":"project.inspect_variants","params":{}}))["variants"].clone();
            let variants_before = matches!(mode, VariantEdit).then(|| list_variants(&mut pair));
            let waivers_before = matches!(mode, WaiverEdit).then(|| list_waivers(&mut pair));
            let parameters_before = matches!(mode, ParameterEdit).then(|| list_parameters(&mut pair));
            let inspect =
                matches!(mode, Read | Edit | EditWith(_) | ParameterEdit | VariantEdit | WaiverEdit | CaptureEdit | PreparedClipboard { .. });
            let request = json!({"command":id,"params":params,"inspect":inspect});
            let (mut reply, captured_after) = match mode {
                Payload("draft") if id == "library.generate_symbol_from_pin_table" => {
                    let (mut headless, mut live) = pair.replies("engine.execute", &request);
                    // Each new symbol gets a fresh authoring ID. Compare everything else.
                    for reply in [&mut headless, &mut live] {
                        let item = engine::authoring::Item::decode(&serde_json::to_vec(&reply["item"]).unwrap()).unwrap();
                        assert!(item.id.starts_with("item-"));
                        reply["item"]["id"] = json!("<new-symbol>");
                    }
                    assert_eq!(headless, live, "{id} reply");
                    (headless, None)
                }
                Payload(payload @ ("radius_route" | "guide_route")) => {
                    let (mut headless, mut live) = pair.replies("engine.execute", &request);
                    // A dry run allocates a disposable arc UUID. Compare every geometric and
                    // validation field, removing only that fresh identity from each reply.
                    for reply in [&mut headless, &mut live] {
                        let id = reply[payload]["arc"]["id"].as_str().expect("proposed arc UUID");
                        assert_uuid(id, "radius_route.arc.id");
                        assert!(!before.to_string().contains(id));
                        reply[payload]["arc"]["id"] = json!("<proposed-arc>");
                        if let Some(tracks) = reply[payload]["tracks"].as_array_mut() {
                            for (index, track) in tracks.iter_mut().enumerate() {
                                assert_uuid(track["id"].as_str().unwrap(), "guide tangent track");
                                track["id"] = json!(format!("<proposed-lead-{index}>"));
                            }
                        }
                    }
                    assert_eq!(headless, live);
                    (headless, None)
                }
                Payload(payload @ "test_points") => {
                    // Each session has its own opening identity. Compare everything else,
                    // including the JSON file text that repeats the header.
                    let (headless, live) = pair.replies("engine.execute", &request);
                    let canonical = |reply: Value| -> Value {
                        let opening = reply[payload]["header"]["opening"].as_str().expect("test-point report opening").to_owned();
                        assert_eq!(opening.len(), 64, "{id} opening");
                        serde_json::from_str(&reply.to_string().replace(&opening, "<opening>")).unwrap()
                    };
                    let headless = canonical(headless);
                    assert_eq!(headless, canonical(live), "{id} reply");
                    (headless, None)
                }
                PreparedClipboard { board } => {
                    let (mut headless, mut live) = pair.replies("engine.execute", &request);
                    prepared_clipboard(&mut headless, fixture, board);
                    prepared_clipboard(&mut live, fixture, board);
                    assert_eq!(headless, live, "{id} clipboard semantics");
                    (headless, None)
                }
                CaptureEdit | CaptureRevision => {
                    let (headless, live) = pair.replies("engine.execute", &request);
                    let (headless_after, live_after) = pair.replies("project.inspect", &json!({}));
                    let reply = if matches!(mode, CaptureEdit) {
                        assert_eq!(headless, headless_after, "headless {id} inspection");
                        assert_eq!(live, live_after, "live {id} inspection");
                        match_captures(headless, &before)
                    } else {
                        assert_eq!(headless, live, "{id} revision reply");
                        headless
                    };
                    let headless_after = match_captures(headless_after, &before);
                    assert_eq!(headless_after, match_captures(live_after, &before), "{id} state after capture");
                    (reply, Some(headless_after))
                }
                Allocate(paths) | AllocateWith(_, paths) => {
                    let (mut headless_reply, mut live_reply) = pair.replies("engine.execute", &request);
                    let (mut headless_after, mut live_after) = pair.replies("project.inspect", &json!({}));
                    let canonicalize = |reply: &mut Value, after: &mut Value| {
                        if let AllocateWith(field, _) = mode {
                            let created = reply.get(field).and_then(Value::as_str).unwrap_or_else(|| panic!("{id} did not return {field}"));
                            let state_id = after.pointer(paths[0][0]).and_then(Value::as_str).expect("allocated identity");
                            assert_eq!(created, state_id, "{id} {field} does not match {}", paths[0][0]);
                            reply[field] = json!("<allocated-0>");
                        }
                        match_allocations(after, &before, paths);
                    };
                    canonicalize(&mut headless_reply, &mut headless_after);
                    canonicalize(&mut live_reply, &mut live_after);
                    assert_eq!(headless_reply, live_reply, "{id} reply");
                    assert_eq!(headless_after, live_after, "state after {id}");
                    (headless_reply, Some(headless_after))
                }
                _ => (pair.same_reply("engine.execute", request), None),
            };
            let after = captured_after.unwrap_or_else(|| pair.inspect());
            match mode {
                Read | Payload(_) | PreparedClipboard { .. } => {
                    assert_eq!(before, after, "read-only command {id} changed the project or history");
                }
                Edit
                | EditReport(_)
                | EditWith(_)
                | ParameterEdit
                | VariantEdit
                | WaiverEdit
                | CaptureEdit
                | CaptureRevision
                | Revision
                | Cut
                | Allocate(_)
                | AllocateWith(_, _) => {
                    assert!(after["revision"].as_u64().unwrap() > revision, "{id} did not advance the revision");
                    assert_eq!(after["can_undo"], true, "{id} did not enter history");
                    if let Some(before) = &parameters_before {
                        let mut expected = before.clone();
                        expected.as_object_mut().unwrap().insert(params["name"].as_str().unwrap().to_owned(), params["value"].clone());
                        assert_ne!(*before, expected, "{id} needs a fixture with a different value");
                        assert_eq!(list_parameters(&mut pair), expected, "{id} did not store the requested value");
                    } else if let Some(before) = &variants_before {
                        assert_ne!(*before, list_variants(&mut pair), "{id} did not change variants");
                    } else if let Some(before) = &waivers_before {
                        assert_ne!(*before, list_waivers(&mut pair), "{id} did not change waivers");
                    } else {
                        assert_ne!(before["project"], after["project"], "{id} did not change the project");
                    }
                    let undone = pair.same_reply("engine.execute", json!({"command":"edit.undo","params":{}}));
                    assert_eq!(undone["project"], before["project"], "{id} was not undone in one step");
                    assert_eq!(undone["can_undo"], false, "{id} added extra history");
                    if let Some(before) = variants_before {
                        assert_eq!(list_variants(&mut pair), before, "{id} variant change was not undone in one step");
                    }
                    if let Some(before) = waivers_before {
                        assert_eq!(list_waivers(&mut pair), before, "{id} waiver change was not undone in one step");
                    }
                    if let Some(before) = parameters_before {
                        assert_eq!(list_parameters(&mut pair), before, "{id} parameter change was not undone in one step");
                    }
                }
            }
            match mode {
                Edit | ParameterEdit | VariantEdit | WaiverEdit | CaptureEdit => assert_eq!(reply, after, "{id} did not return project inspection"),
                EditWith(fields) => {
                    for field in fields {
                        let extra = reply.as_object_mut().and_then(|object| object.remove(*field));
                        assert!(extra.is_some_and(|value| !value.is_null()), "{id} did not return {field}");
                    }
                    assert_eq!(reply, after, "{id} did not return project inspection");
                }
                EditReport(field) => {
                    let extra = reply.as_object_mut().and_then(|object| object.remove(field));
                    assert!(extra.is_some_and(|value| !value.is_null()), "{id} did not return {field}");
                    assert_eq!(reply, json!({"revision":after["revision"]}), "{id} did not suppress inspection");
                }
                Revision | CaptureRevision | Allocate(_) => {
                    assert_eq!(reply, json!({"revision":after["revision"]}), "{id} did not suppress inspection");
                }
                AllocateWith(field, _) => {
                    let created = reply.as_object_mut().and_then(|object| object.remove(field));
                    assert_eq!(created, Some(json!("<allocated-0>")), "{id} did not return {field}");
                    assert_eq!(reply, json!({"revision":after["revision"]}), "{id} did not suppress inspection");
                }
                Cut => assert!(reply["clipboard"].as_str().is_some_and(|s| !s.is_empty()), "{id} lost the clipboard"),
                Payload(field) => assert!(!reply[field].is_null(), "{id} did not return {field}"),
                Read | PreparedClipboard { .. } => assert!(!reply.is_null(), "{id} returned no result"),
            }
            match id {
                "library.where_used" => assert_eq!(reply["instances"].as_array().map(Vec::len), Some(3)),
                "library.prepare_category_publication" => {
                    assert_eq!(reply["revision"], 2);
                    assert_eq!(reply["fields"].as_array().map(Vec::len), Some(1));
                    assert_eq!(reply["saved"], false);
                }
                "pcb.inspect_layer_groups" => assert_eq!(reply["layer_groups"]["outer"].as_array().map(Vec::len), Some(2)),
                _ => {}
            }
            assert!(self.0.insert(id), "duplicate parity case: {id}");
        }
    }
}

fn project_library_case(coverage: &mut Coverage) {
    use engine::library::sources::inventory::Inventory;

    const SAVE: &str = "library.save_project_item";
    let project = engine::kicad_import::import(
        r#"(kicad_sch (version 20231120)
        (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
            (symbol "R_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
        (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1")))"#,
        "Parity",
    )
    .unwrap()
    .project;
    let inventory = Inventory::for_browser(&project).unwrap();
    let original = &inventory.entries().next().unwrap().item;
    let mut draft = engine::authoring::Item::edit_symbol(&original.symbol().unwrap()).unwrap();
    draft.name = "Edited resistor".into();
    let mut expected = original.key.clone();
    expected.revision += 1;
    let mut session = Session::default();
    session.open_snapshot(project.clone());
    let mut pair = Pair::open(&session);
    let before = pair.inspect();
    let params = json!({"expected_revision":before["revision"], "draft":{
        "owner":project.id(), "base":original.key, "kind":"symbol", "body":draft.native().unwrap()
    }});
    // Project inspection shows the placed symbol, which stays pinned to its original revision.
    // Check the new library revision in both snapshots instead.
    let check_saved = |pair: &Pair, name: Option<&str>| {
        for snapshot in [pair.headless.project().unwrap(), pair.live.0.snapshot().unwrap()] {
            let items = Inventory::for_browser(&snapshot).unwrap();
            assert_eq!(items.item(&expected).map(|item| item.name.as_str()), name);
        }
    };
    let reply = pair.same_reply("engine.execute", json!({"command":SAVE,"params":params,"inspect":false}));
    let after = pair.inspect();
    assert_eq!(reply, json!({"revision":after["revision"],"key":expected}));
    assert_eq!(after["revision"], before["revision"].as_u64().unwrap() + 1);
    assert_eq!(after["project"], before["project"]);
    assert_eq!(after["can_undo"], true);
    check_saved(&pair, Some(&draft.name));
    let undone = pair.same_reply("engine.execute", json!({"command":"edit.undo","params":{}}));
    assert_eq!(undone["can_undo"], false);
    assert_eq!(undone["project"], before["project"]);
    check_saved(&pair, None);
    assert!(coverage.0.insert(SAVE));
}

/// Use a wired pair and a separate resistor for clipboard cases that don't allocate wire ends.
fn schematic_cases(coverage: &mut Coverage) {
    let mut s = Session::default();
    s.execute("project.new", &json!({"name":"Command parity"})).unwrap();
    let a = seed(&mut s, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}))["project"]["schematic"]["symbols"][0]["id"].clone();
    let b = seed(&mut s, "schematic.place_resistor", json!({"x_nm":12_700_000,"y_nm":0}))["project"]["schematic"]["symbols"][1]["id"].clone();
    seed(&mut s, "schematic.connect_pins", json!({"from":{"symbol":a,"terminal":"2"},"to":{"symbol":b,"terminal":"1"}}));
    let isolated = seed(&mut s, "schematic.place_resistor", json!({"x_nm":25_400_000,"y_nm":0}))["project"]["schematic"]["symbols"][2]["id"].clone();
    let state = seed(&mut s, "schematic.place_net_label", json!({"style":"local","name":"SIGNAL","x_nm":0,"y_nm":10_160_000}));
    let sheet = &state["project"]["sheets"][0]["id"];
    let label = &state["project"]["schematic"]["net_labels"][0]["id"];
    let wire = &state["project"]["schematic"]["wires"][0]["id"];
    let comment = seed(&mut s, "comment.add", json!({"object":{"symbol":a},"text":"Check the value","author":"Ada"}))["comment"].clone();
    let line = json!({"kind":"line","points":[{"x_nm":0,"y_nm":20_320_000},{"x_nm":5_080_000,"y_nm":20_320_000}]});
    let drawn = seed(&mut s, "schematic.place_graphic", json!({"shape":line}));
    let graphic = drawn["project"]["schematic"]["graphics"][0]["id"].clone();
    let rectangle = json!({"kind":"rectangle","start":{"x_nm":0,"y_nm":25_400_000},"end":{"x_nm":5_080_000,"y_nm":30_480_000}});
    let library_key = |session: &mut Session, kind: &str, id: &str| {
        let items = session.execute("library.search", &json!({"kind":kind,"query":id})).unwrap();
        let key = &items.as_array().unwrap().iter().find(|item| item["key"]["id"] == id).unwrap()["key"];
        json!({"library":key["library"],"id":key["id"],"revision":key["revision"]})
    };
    let review_part = json!({
        "format": "pcbcraft-part/2",
        "library": "parity-check",
        "id": "resistor-parity",
        "revision": 1,
        "name": "Parity resistor",
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "Parity fixture", "locator": "resistor-parity"},
        "symbol": library_key(&mut s, "symbol", "resistor"),
        "packages": {
            "0402": {
                "name": "0402",
                "footprint": library_key(&mut s, "footprint", "resistor-0402"),
                "mapping": {"1": ["1"], "2": ["2"]}
            }
        }
    });
    seed(&mut s, "schematic.draw_bus", json!({"points":[{"x_nm":0,"y_nm":-25_400_000},{"x_nm":25_400_000,"y_nm":-25_400_000}]}));
    let buses = seed(&mut s, "schematic.place_bus_entry", json!({"x_nm":2_540_000,"y_nm":-25_400_000,"direction":"down_right"}));
    let bus = buses["project"]["schematic"]["buses"][0]["id"].clone();
    let entry = buses["project"]["schematic"]["bus_entries"][0]["id"].clone();
    let erc = s.execute("schematic.run_erc", &json!({})).unwrap();
    let open_pin = json!({"key":erc["erc_report"]["rules"][0]["result"]["no_connect_check"]["findings"][0]["key"]});
    let project = s.project().unwrap();
    let part = project.part_instance_addresses().next().unwrap();
    let unused_pin = project.no_connect_target(project.symbols()[0].terminals()[0]).unwrap();
    let symbols = json!({"symbols":[isolated],"wires":[]});
    // All three placed resistors pin the same symbol revision.
    let definition = &project.components().next().unwrap().definition;
    let where_used = json!({"library":definition.library,"kind":"symbol","definition":definition.id,"definition_revision":definition.revision()});
    coverage.run(&s, &[("library.where_used", Read, where_used)]);
    let land_pattern_check = json!({
        "library": "basic-components",
        "definition": "resistor-0603",
        "definition_revision": 4,
        "input": {
            "family": "chip",
            "density": "b",
            "nominal_length_nm": 1_600_000,
            "lead_span": {"min_nm": 1_500_000, "max_nm": 1_700_000},
            "terminal_length": {"min_nm": 200_000, "max_nm": 500_000},
            "terminal_width": {"min_nm": 700_000, "max_nm": 900_000},
            "fabrication_tolerance_nm": 100_000,
            "placement_tolerance_nm": 50_000
        },
        "tolerance_nm": 200_000
    });
    let land_pattern_footprint = json!({
        "input": land_pattern_check["input"].clone(),
        "footprint": {"id": "r-0603-generated", "name": "R_0603_generated", "reference_prefix": "R"}
    });
    coverage.run(
        &s,
        &[
            ("library.available_revisions", Read, json!({})),
            ("library.check_land_pattern_deviation", Payload("report"), land_pattern_check),
            ("library.generate_land_pattern_footprint", Payload("item"), land_pattern_footprint),
            ("library.generate_symbol_from_pin_table", Payload("draft"), json!({"text":"Number,Name,Type,Unit,Side\n1,VCC,power_in,main,top\n"})),
            ("library.land_pattern_presets", Payload("presets"), json!({})),
            ("library.list_sources", Read, json!({})),
            ("library.parse_quantity", Read, json!({"quantity":"resistance","value":"100 mΩ"})),
            (
                "library.preview_bsdl",
                Payload("preview"),
                json!({"text":"entity TINY is port (TDI : in bit; TDO : out bit); constant SOT : PIN_MAP_STRING := \"TDI:1, TDO:2\"; end TINY;"}),
            ),
            ("library.review_package_map", Payload("packages"), json!({"record":review_part,"package":"0402"})),
            ("library.search", Read, json!({"kind":"symbol","query":"resistor"})),
            (
                "model.align_auto",
                Read,
                json!({
                    "model_bounds":{"min_nm":{"x_nm":-1_000_000,"y_nm":-500_000,"z_nm":200_000},"max_nm":{"x_nm":1_000_000,"y_nm":500_000,"z_nm":1_200_000}},
                    "footprint_bounds":{"min_x_nm":-1_000_000,"max_x_nm":1_000_000,"min_y_nm":-500_000,"max_y_nm":500_000},
                    "dry_run":true
                }),
            ),
            (
                "model.align_face",
                Read,
                json!({"point_nm":{"x_nm":0,"y_nm":0,"z_nm":500_000},"normal":[0.0,0.0,-1.0],"dry_run":true}),
            ),
            (
                "model.align_two_points",
                Read,
                json!({
                    "model_points":[{"x_nm":0,"y_nm":0,"z_nm":0},{"x_nm":1_000_000,"y_nm":0,"z_nm":0}],
                    "target_points":[{"x_nm":0,"y_nm":0,"z_nm":0},{"x_nm":0,"y_nm":1_000_000,"z_nm":0}],
                    "dry_run":true
                }),
            ),
            (
                "net_classes.create",
                Allocate(&[&["/project/net_classes/definitions/0/id"]]),
                json!({"name":"Logic","rules":{"clearance_nm":450_000},"expected_revision":null}),
            ),
            ("net_classes.inspect", Read, json!({})),
            ("net_classes.resolve", Read, json!({"classes":[]})),
            ("nets.find_class_candidates", Payload("candidates"), json!({"pattern":"SIG*"})),
            ("parameter.list", Read, json!({"scope":"project"})),
            ("parameter.resolve", Read, json!({"sheet":sheet,"text":"@project.TITLE"})),
            ("parameter.set", ParameterEdit, json!({"scope":"project","name":"TITLE","value":"Parity","expected_revision":null})),
            ("part_groups.create", Allocate(&[&["/project/part_groups/groups/0/id"]]), json!({"name":"Inputs","expected_revision":null})),
            ("part_groups.inspect", Read, json!({})),
            ("part_instances.find_group_candidates", Payload("candidates"), json!({"field":"Rating","pattern":"HV*"})),
            ("part_instances.inspect_groups", Read, json!({"part_instance":part})),
            ("project.export_netlist", Payload("netlist"), json!({})),
            ("project.rename", Edit, json!({"name":"Renamed project"})),
            ("project.set_page_references", Edit, json!({"show":true,"limit":3,"expected_revision":null})),
            ("schematic.align_symbols", Edit, json!({"symbols":[a, b, isolated],"axis":"y","at_nm":5_080_000,"expected_revision":null})),
            ("schematic.check_no_connects", Read, json!({})),
            ("schematic.copy", Payload("clipboard"), json!({"items":symbols,"expected_revision":null})),
            ("schematic.cut", Cut, json!({"items":symbols,"expected_revision":null})),
            ("schematic.export_pdf", Payload("file"), json!({})),
            ("schematic.delete_bus", Edit, json!({"id":bus,"expected_revision":null})),
            ("schematic.delete_bus_entry", Edit, json!({"id":entry,"expected_revision":null})),
            ("schematic.delete_items", CaptureEdit, json!({"items":symbols,"expected_revision":null})),
            ("schematic.delete_graphic", Edit, json!({"id":graphic,"expected_revision":null})),
            ("schematic.delete_net_label", CaptureEdit, json!({"id":label,"expected_revision":null})),
            ("schematic.delete_symbol", CaptureRevision, json!({"symbol":a,"expected_revision":null})),
            ("schematic.delete_wire", CaptureEdit, json!({"wire":wire,"expected_revision":null})),
            ("schematic.distribute_symbols", Edit, json!({"symbols":[a, b, isolated],"axis":"x","pitch_nm":15_240_000,"expected_revision":null})),
            ("schematic.inspect_buses", Read, json!({})),
            (
                "schematic.inspect_sheet",
                Read,
                json!({"bounds":{"min":{"x_nm":-5_080_000,"y_nm":-5_080_000},"max":{"x_nm":5_080_000,"y_nm":12_700_000}},"limit":3}),
            ),
            ("schematic.label_pins", Payload("pin_labels"), json!({"symbol":a,"style":"local","dry_run":true,"expected_revision":null})),
            ("schematic.mirror_symbol", EditWith(&["net_changes"]), json!({"symbol":a,"axis":"horizontal","expected_revision":null})),
            ("schematic.move_items", EditWith(&["net_changes"]), json!({"items":symbols,"dx_nm":0,"dy_nm":5_080_000,"expected_revision":null})),
            ("schematic.move_symbol", EditReport("net_changes"), json!({"symbol":a,"x_nm":0,"y_nm":5_080_000,"expected_revision":null})),
            ("schematic.place_fields", Payload("field_placement"), json!({"symbols":[a, b],"dry_run":true,"expected_revision":null})),
            ("schematic.replace_text", Payload("text_replacement"), json!({"find":"N","replace":"M","dry_run":true,"expected_revision":null})),
            ("schematic.place_graphic", Edit, json!({"shape":rectangle,"style":"dashed","expected_revision":null})),
            ("schematic.place_resistor", Edit, json!({"x_nm":-25_400_000,"y_nm":0,"expected_revision":null})),
            (
                "schematic.place_symbol",
                EditWith(&["symbol_id"]),
                json!({"definition":"resistor","x_nm":-25_400_000,"y_nm":0,"expected_revision":null}),
            ),
            ("schematic.power_tree", Read, json!({})),
            (
                "schematic.prepare_text_paste",
                PreparedClipboard { board: false },
                json!({"style":"local","text":"A\nB","spacing_nm":2_540_000,"expected_revision":null}),
            ),
            ("schematic.rotate_items", EditWith(&["net_changes"]), json!({"items":symbols,"expected_revision":null})),
            ("schematic.rotate_symbol", EditWith(&["net_changes"]), json!({"symbol":a,"clockwise":true,"expected_revision":null})),
            (
                "schematic.set_bus",
                Edit,
                json!({"id":bus,"points":[{"x_nm":0,"y_nm":-25_400_000},{"x_nm":50_800_000,"y_nm":-25_400_000}],"expected_revision":null}),
            ),
            ("schematic.set_bus_entry", Edit, json!({"id":entry,"x_nm":5_080_000,"y_nm":-25_400_000,"direction":"up_left","expected_revision":null})),
            ("schematic.set_graphic", Edit, json!({"id":graphic,"stroke_width_nm":254_000,"expected_revision":null})),
            ("schematic.set_net_label", Edit, json!({"id":label,"name":"RESET","style":"local","x_nm":0,"y_nm":10_160_000,"expected_revision":null})),
            ("schematic.set_symbol_fields", Edit, json!({"symbol":a,"reference":"R10","value":"2k2","expected_revision":null})),
            ("schematic.set_no_connect", Edit, json!({"target":unused_pin,"marked":true,"expected_revision":null})),
            ("schematic.waive_erc_finding", Edit, json!({"finding":open_pin,"reason":"Not used","expected_revision":null})),
            ("schematic.set_wires_locked", Edit, json!({"items":{"symbols":[],"wires":[wire]},"locked":true,"expected_revision":null})),
            ("sheet.rename", Edit, json!({"sheet":sheet,"name":"Control","expected_revision":null})),
            ("sheet.set_page", Edit, json!({"sheet":sheet,"paper":"a3","orientation":"portrait","expected_revision":null})),
            ("sheet.set_template", Edit, json!({"sheet":sheet,"template":null,"expected_revision":null})),
            ("simulation.set_setup", Edit, json!({"sheet":sheet,"configuration":{"playback_speed":2.0},"expected_revision":null})),
            ("template.list", Read, json!({})),
            ("comment.delete", EditReport("comment"), json!({"comment":comment,"expected_revision":null})),
            ("comment.list", Payload("comments"), json!({"resolved":false})),
            ("comment.set_resolved", EditReport("comment"), json!({"comment":comment,"resolved":true,"expected_revision":null})),
        ],
    );
    let mut waived = Session::default();
    waived.open_snapshot(s.snapshot().unwrap());
    seed(&mut waived, "schematic.waive_erc_finding", json!({"finding":open_pin,"reason":"Not used"}));
    coverage.run(&waived, &[("schematic.remove_erc_waiver", Edit, json!({"finding":open_pin,"expected_revision":null}))]);
    // Run history commands against history created by the adapters, not the fixture session.
    let mut pair = Pair::open(&s);
    let initial = pair.inspect();
    let renamed = pair.same_reply("engine.execute", json!({"command":"project.rename","params":{"name":"After edit"}}));
    for (command, expected, can_undo, can_redo) in [("edit.undo", &initial, false, true), ("edit.redo", &renamed, true, false)] {
        let before = pair.inspect()["revision"].as_u64().unwrap();
        let reply = pair.same_reply("engine.execute", json!({"command":command,"params":{}}));
        assert_eq!(reply, pair.inspect());
        assert_eq!(reply["project"], expected["project"]);
        assert_eq!(reply["revision"], before + 1);
        assert_eq!(reply["can_undo"], can_undo);
        assert_eq!(reply["can_redo"], can_redo);
        assert!(coverage.0.insert(command));
    }
}

/// Allocate once per session for creation, then share a seeded identity for edits and reads.
fn design_rule_cases(coverage: &mut Coverage) {
    let mut s = Session::default();
    s.execute("project.new", &json!({})).unwrap();
    let mut definition = json!({
        "name":"Clearance", "kind":"clearance_nm", "scope":{}, "priority":0,
        "value_nm":200_000, "enabled":{"live":true,"full":true}
    });
    coverage.run(&s, &[("rules.create", Allocate(&[&["/project/design_rules/0/id"]]), json!({"definition":definition,"expected_revision":null}))]);
    let rule = seed(&mut s, "rules.create", json!({"definition":definition}))["project"]["design_rules"][0]["id"].clone();
    definition["value_nm"] = json!(300_000);
    coverage.run(
        &s,
        &[
            ("rules.inspect", Payload("rules"), json!({})),
            ("rules.kinds", Payload("kinds"), json!({})),
            ("rules.update", Edit, json!({"rule":rule,"definition":definition,"expected_revision":null})),
            ("rules.remove", Edit, json!({"rule":rule,"expected_revision":null})),
        ],
    );
}

/// Export a rule set, preview a changed copy of it and import that copy through both adapters.
/// The fixture has saved board rules, a class and a scoped rule, so the import allocates no ID.
fn rule_set_cases(coverage: &mut Coverage) {
    let mut s = Session::default();
    s.execute("project.new", &json!({"create_board":true})).unwrap();
    let board = s.project().unwrap().board_target().unwrap().board;
    let state = seed(&mut s, "net_classes.create", json!({"name":"Power","rules":{"clearance_nm":300_000}}));
    let class = state["project"]["net_classes"]["definitions"][0]["id"].clone();
    let definition = json!({
        "name":"Power width", "kind":"min_track_width_nm", "scope":{"net_classes":[class]}, "priority":0,
        "value_nm":400_000, "enabled":{"live":true,"full":true}
    });
    seed(&mut s, "rules.create", json!({"definition":definition}));
    let values = s.inspect()["project"]["boards"][0]["rules"]["effective"]["values"].clone();
    seed(&mut s, "pcb.set_rules", json!({"board":board,"rules":values}));
    let original = s.execute("rules.export_set", &json!({"board":board})).unwrap()["rule_set"].clone();
    let mut document = original.clone();
    document["board"]["values"]["clearance_nm"] = json!(values["clearance_nm"].as_i64().unwrap() + 50_000);
    document["net_classes"][0]["name"] = json!("Main power");
    let request = json!({"board":board,"document":document});
    let diff_request = json!({"before":original,"after":document});
    // The acceptance code belongs to one opening of the snapshot; every pair opens it the same way.
    let mut reviewer = Session::default();
    reviewer.open_snapshot(s.snapshot().unwrap());
    let review = reviewer.execute("rules.preview_set_import", &request).unwrap();
    let mut import = request.clone();
    import["acceptance"] = review["acceptance"].clone();
    import["expected_revision"] = Value::Null;
    let original_csv = s.execute("rules.export_csv", &json!({"board":board})).unwrap()["csv"].as_str().unwrap().to_owned();
    let mut csv_doc = pcbcraft_engine::rule_set::RuleCsvDocument::decode(original_csv.as_bytes()).unwrap();
    csv_doc.rule_set.board.as_mut().unwrap().values.clearance_nm = values["clearance_nm"].as_i64().unwrap() + 50_000;
    csv_doc.rule_set.net_classes.as_mut().unwrap()[0].name = "Main power".into();
    let csv_request = json!({"board":board,"csv":csv_doc.encode().unwrap()});
    let csv_review = reviewer.execute("rules.preview_csv_import", &csv_request).unwrap();
    let mut csv_import = csv_request.clone();
    csv_import["acceptance"] = csv_review["acceptance"].clone();
    csv_import["expected_revision"] = Value::Null;
    coverage.run(
        &s,
        &[
            ("rules.export_set", Payload("rule_set"), json!({"board":board})),
            ("rules.export_template", Payload("template"), json!({"board":board})),
            ("rules.preview_set_import", Payload("rows"), request),
            ("rules.import_set", Edit, import),
            ("rules.diff", Payload("entries"), diff_request),
            ("rules.export_csv", Payload("csv"), json!({"board":board})),
            ("rules.preview_csv_import", Payload("rows"), csv_request),
            ("rules.import_csv", Edit, csv_import),
        ],
    );
}

/// Draw a T-junction so both adapters inspect and detach the same branch; the fresh free end
/// takes the next sequential object ID in each opening of the shared snapshot.
fn junction_cases(coverage: &mut Coverage) {
    let mut s = Session::default();
    s.execute("project.new", &json!({"name":"Junction parity"})).unwrap();
    let point = |x: i64, y: i64| json!({"x_nm":x * 1_270_000,"y_nm":y * 1_270_000});
    let state = seed(&mut s, "schematic.draw_wire", json!({"from":point(0, 0),"to":point(10, 0),"bends":[]}));
    let trunk = state["project"]["schematic"]["wires"][0]["id"].clone();
    let state = seed(&mut s, "schematic.draw_wire", json!({"from":{"wire":trunk,"at":point(5, 0)},"to":point(5, 6),"bends":[]}));
    let wires = state["project"]["schematic"]["wires"].as_array().unwrap();
    let branch = wires.iter().find(|wire| wire["path"].as_array().unwrap().contains(&point(5, 6))).unwrap()["id"].clone();
    let junction = wires
        .iter()
        .flat_map(|wire| [wire["from"].clone(), wire["to"].clone()])
        .find(|end| wires.iter().filter(|wire| wire["from"] == *end || wire["to"] == *end).count() == 3)
        .expect("T-junction")["junction"]
        .clone();
    coverage.run(
        &s,
        &[
            ("schematic.detach_junction_branch", Edit, json!({"junction":junction,"wire":branch,"expected_revision":null})),
            ("schematic.inspect_junction", Read, json!({"junction":junction,"wire":branch,"expected_revision":null})),
        ],
    );
}

/// Use the real command-assigned class, group and net addresses, shared by both sessions.
fn classification_cases(coverage: &mut Coverage) {
    let mut s = Session::default();
    s.execute("project.new", &json!({})).unwrap();
    let a = seed(&mut s, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}))["project"]["schematic"]["symbols"][0]["id"].clone();
    let b = seed(&mut s, "schematic.place_resistor", json!({"x_nm":25_400_000,"y_nm":0}))["project"]["schematic"]["symbols"][1]["id"].clone();
    let state = seed(&mut s, "schematic.connect_pins", json!({"from":{"symbol":a,"terminal":"1"},"to":{"symbol":b,"terminal":"1"}}));
    let registry = s.project().unwrap().inspect_net_registry().unwrap();
    let target = json!({"kind":"persistent","project":state["project"]["id"],"scope":registry["scope"],"net":registry["nets"][0]["id"]});
    let class = seed(&mut s, "net_classes.create", json!({"name":"Power","rules":{"clearance_nm":500_000}}))["project"]["net_classes"]["definitions"]
        [0]["id"]
        .clone();
    let group = seed(&mut s, "part_groups.create", json!({"name":"Control"}))["project"]["part_groups"]["groups"][0]["id"].clone();
    let part = s.project().unwrap().part_instance_addresses().next().unwrap();
    coverage.run(
        &s,
        &[
            ("net_classes.remove", Edit, json!({"class":class,"expected_revision":null})),
            ("net_classes.update", Edit, json!({"class":class,"name":"Signal","rules":{"clearance_nm":450_000},"expected_revision":null})),
            (
                "schematic.set_directives",
                Edit,
                json!({"project":target["project"],"expected_revision":null,"directives":[{
                    "id":"00000000-0000-4000-8000-000000000042","net":target["net"],"entries":[{"kind":"class","class":class}]
                }]}),
            ),
            ("nets.inspect_classes", Payload("net_assignments"), json!({"target":target})),
            ("nets.set_classes", Edit, json!({"target":target,"classes":[class],"expected_revision":null})),
            ("nets.set_classes_bulk", Edit, json!({"targets":[{"target":target,"classes":[class]}],"expected_revision":null})),
            ("part_groups.remove", Edit, json!({"group":group,"expected_revision":null})),
            ("part_groups.update", Edit, json!({"group":group,"name":"Inputs","expected_revision":null})),
        ],
    );
    // Membership is not included in general project inspection; compare its own query too.
    let mut pair = Pair::open(&s);
    let before = pair.inspect();
    let revision = before["revision"].as_u64().unwrap();
    let memberships = |pair: &mut Pair| {
        pair.same_reply("engine.execute", json!({"command":"part_instances.inspect_groups","params":{"part_instance":part}}))
            ["part_instance_memberships"]
            .clone()
    };
    let memberships_before = memberships(&mut pair);
    let edited = pair.same_reply(
        "engine.execute",
        json!({"command":"part_instances.set_groups","params":{"part_instance":part,"groups":[group],"expected_revision":revision}}),
    );
    assert_eq!(edited, pair.inspect());
    assert_eq!(edited["revision"], revision + 1);
    assert_eq!(edited["can_undo"], true);
    let memberships_after = memberships(&mut pair);
    assert_ne!(memberships_after, memberships_before);
    assert_eq!(memberships_after, json!([{"part_instance":part,"groups":[group]}]));
    let undone = pair.same_reply("engine.execute", json!({"command":"edit.undo","params":{}}));
    assert_eq!(undone, pair.inspect());
    assert_eq!(undone["revision"], revision + 2);
    assert_eq!(undone["project"], before["project"]);
    assert_eq!(undone["can_undo"], false);
    assert_eq!(memberships(&mut pair), memberships_before);
    assert!(coverage.0.insert("part_instances.set_groups"));

    // The bulk form takes complete group sets per part instance and is one Undo step as well.
    let mut pair = Pair::open(&s);
    let before = pair.inspect();
    let revision = before["revision"].as_u64().unwrap();
    let edited = pair.same_reply(
        "engine.execute",
        json!({"command":"part_instances.set_groups_bulk","params":{"part_instances":[{"part_instance":part,"groups":[group]}],"expected_revision":revision}}),
    );
    assert_eq!(edited, pair.inspect());
    assert_eq!(edited["revision"], revision + 1);
    assert_eq!(edited["can_undo"], true);
    assert_eq!(memberships(&mut pair), json!([{"part_instance":part,"groups":[group]}]));
    let undone = pair.same_reply("engine.execute", json!({"command":"edit.undo","params":{}}));
    assert_eq!(undone["project"], before["project"]);
    assert_eq!(undone["can_undo"], false);
    assert_eq!(memberships(&mut pair), memberships_before);
    assert!(coverage.0.insert("part_instances.set_groups_bulk"));
}

/// Compare hierarchy edits against an existing child and its authored interface.
fn hierarchy_cases(coverage: &mut Coverage) {
    let mut s = Session::default();
    s.execute("project.new", &json!({})).unwrap();
    let state = seed(&mut s, "schematic.create_sheet", json!({"name":"Child","x_nm":0,"y_nm":0}));
    let sheets = &state["project"]["sheets"];
    let parent = &sheets[0]["id"];
    let child = &sheets[1]["id"];
    let block = &sheets[0]["schematic"]["sheet_symbols"][0]["id"];
    let state = seed(&mut s, "schematic.add_hierarchical_label", json!({"sheet":child,"name":"IN","direction":"input","x_nm":0,"y_nm":0}));
    let label = &state["project"]["sheets"][1]["schematic"]["hierarchical_labels"][0]["id"];
    coverage.run(&s, &[
        ("schematic.delete_hierarchical_label", CaptureEdit, json!({"sheet":child,"id":label,"expected_revision":null})),
        ("schematic.edit_hierarchical_label", Edit, json!({"sheet":child,"id":label,"name":"SENSE","direction":"input","x_nm":1_270_000,"y_nm":0,"expected_revision":null})),
        ("schematic.move_sheet", Edit, json!({"sheet":parent,"id":block,"x_nm":1_270_000,"y_nm":2_540_000,"expected_revision":null})),
        ("schematic.move_sheet_pin", Edit, json!({"sheet":parent,"id":block,"pin":label,"x_nm":5_080_000,"y_nm":0,"expected_revision":null})),
        ("schematic.remove_sheet", CaptureEdit, json!({"sheet":parent,"id":block,"expected_revision":null})),
        ("schematic.resize_sheet", Edit, json!({"sheet":parent,"id":block,"x_nm":-1_270_000,"y_nm":-2_540_000,"width_nm":30_480_000,"height_nm":20_320_000,"expected_revision":null})),
        ("sheet.delete", CaptureEdit, json!({"sheet":child,"expected_revision":null})),
    ]);
    let mut merge = Session::default();
    merge.execute("project.new", &json!({})).unwrap();
    let a = seed(&mut merge, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}))["project"]["schematic"]["symbols"][0]["id"].clone();
    let b = seed(&mut merge, "schematic.place_resistor", json!({"x_nm":50_800_000,"y_nm":0}))["project"]["schematic"]["symbols"][1]["id"].clone();
    seed(&mut merge, "schematic.connect_pins", json!({"from":{"symbol":a,"terminal":"2"},"to":{"symbol":b,"terminal":"1"}}));
    let split = seed(&mut merge, "schematic.split_sheet", json!({"items":{"symbols":[a],"wires":[]},"name":"Split"}));
    let split_sheet = split["project"]["sheets"].as_array().unwrap().iter().find(|s| s["name"] == "Split").unwrap()["id"].clone();
    coverage.run(
        &merge,
        &[
            ("schematic.merge_sheet", Edit, json!({"sheet":split_sheet,"expected_revision":null})),
            ("schematic.preview_merge_sheet", Payload("merge_preview"), json!({"sheet":split_sheet,"expected_revision":null})),
        ],
    );
}

/// Use the same small board and the same populated stack for both dispatchers.
fn board_cases(coverage: &mut Coverage) {
    let mut s = Session::default();
    s.execute("project.new", &json!({"create_board":true})).unwrap();
    let state = seed(&mut s, "pcb.initialize_board_setup", json!({"copper_layers":2}));
    let board = &state["project"]["boards"][0]["id"];
    let copper_stack: Vec<_> = s.project().unwrap().board_setup().unwrap().copper_stack().map(|facts| facts.layer).collect();
    // Exercise a real through-to-blind edit without changing the two-layer cases below.
    let mut multilayer = Session::default();
    multilayer.execute("project.new", &json!({"create_board":true})).unwrap();
    seed(&mut multilayer, "pcb.initialize_board_setup", json!({"copper_layers":4}));
    let stack: Vec<_> = multilayer.project().unwrap().board_setup().unwrap().copper_stack().map(|facts| facts.layer).collect();
    let placed = seed(&mut multilayer, "pcb.add_via", json!({"at":{"x_nm":5_000_000,"y_nm":5_000_000}}));
    let via = &placed["project"]["boards"][0]["vias"][0]["id"];
    coverage.run(&multilayer, &[("pcb.set_via_span", Edit, json!({"vias":[via],"span":{"start":stack[0],"end":stack[1]},"expected_revision":null}))]);
    // Before any footprints are placed, the board has a well-defined empty accepted netlist.
    coverage.run(
        &s,
        &[
            ("pcb.check_heights", Payload("height_check"), json!({"board":board,"max_nm":2_000_000,"heights":{}})),
            ("pcb.export_netlist", Payload("netlist"), json!({"board":board,"dry_run":true})),
            ("pcb.export_test_points", Payload("test_points"), json!({"board":board,"purpose":"assembly"})),
            ("pcb.inspect_layer_groups", Read, json!({"board":board})),
            ("pcb.inspect_zone_fill", Read, json!({"board":board})),
            (
                "pcb.calculate_impedance",
                Payload("impedance"),
                json!({
                    "board": board,
                    "signal_layer": copper_stack[0],
                    "reference_layers": [copper_stack[1]],
                    "topology": "surface_microstrip",
                    "mode": "forward",
                    "width_nm": 300_000,
                }),
            ),
            ("pcb.board_statistics", Payload("statistics"), json!({"board":board,"format":"csv"})),
            ("pcb.board_mass", Payload("mass"), json!({"board":board,"laminate_density_kg_m3":1900})),
        ],
    );
    let mut routed = Session::default();
    routed.execute("project.new", &json!({"create_board":true})).unwrap();
    let ra = seed(&mut routed, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}))["project"]["schematic"]["symbols"][0]["id"].clone();
    let rb = seed(&mut routed, "schematic.place_resistor", json!({"x_nm":25_400_000,"y_nm":0}))["project"]["schematic"]["symbols"][1]["id"].clone();
    let r_net = seed(&mut routed, "schematic.connect_pins", json!({"from":{"symbol":ra,"terminal":"1"},"to":{"symbol":rb,"terminal":"1"}}));
    let r_setup = seed(&mut routed, "pcb.initialize_board_setup", json!({"copper_layers":2}));
    let r_board = &r_setup["project"]["boards"][0]["id"];
    let r_reg = routed.project().unwrap().inspect_net_registry().unwrap();
    let r_target = json!({"kind":"persistent","project":r_net["project"]["id"],"scope":r_reg["scope"],"net":r_reg["nets"][0]["id"]});
    coverage.run(&routed, &[("pcb.solve_routed_net", Payload("routed_impedance"), json!({"board":r_board,"target":r_target}))]);
    let layers = state["project"]["boards"][0]["layers"].as_array().unwrap();
    let outline = &layers.iter().find(|l| l["purpose"] == "outline").unwrap()["id"];
    let copper = &layers.iter().find(|l| l["purpose"] == "copper").unwrap()["id"];
    let a = json!({"x_nm":1_000_000,"y_nm":1_000_000});
    let b = json!({"x_nm":20_000_000,"y_nm":1_000_000});
    let c = json!({"x_nm":20_000_000,"y_nm":20_000_000});
    let d = json!({"x_nm":1_000_000,"y_nm":20_000_000});
    coverage.run(
        &s,
        &[(
            "pcb.add_drawing",
            AllocateWith("drawing_id", &[&["/project/boards/0/drawings/0/id"]]),
            json!({"layer":outline,"closed":true,"points":[a,b,c,d],"expected_revision":null}),
        )],
    );
    let state = seed(&mut s, "pcb.add_drawing", json!({"layer":outline,"closed":true,"points":[a,b,c,d]}));
    let drawing = &state["project"]["boards"][0]["drawings"][0]["id"];
    seed(&mut s, "pcb.set_rules", json!({"board":board,"rules":pcbcraft_engine::board::rules::Values::default()}));
    seed(&mut s, "pcb.set_placement_origin", json!({"board":board,"origin":{"kind":"point","x_nm":0,"y_nm":0}}));
    let state =
        seed(&mut s, "pcb.add_tracks", json!({"layer":copper,"points":[{"x_nm":4_000_000,"y_nm":3_000_000},{"x_nm":9_000_000,"y_nm":3_000_000}]}));
    let track = &state["project"]["boards"][0]["tracks"][0]["id"];
    let state = seed(&mut s, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}));
    let symbol = &state["project"]["schematic"]["symbols"][0]["id"];
    let state = seed(
        &mut s,
        "pcb.place_footprint",
        json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":6_000_000,"y_nm":8_000_000}),
    );
    let footprint = &state["project"]["board"]["footprints"][0]["id"];
    seed(&mut s, "schematic.set_symbol_fields", json!({"symbol":symbol,"reference":"R9"}));
    coverage.run(
        &s,
        &[
            ("pcb.preview_reference_renumber", Payload("back_annotation_preview"), json!({"board":board,"expected_revision":null})),
            ("pcb.apply_reference_rename", Edit, json!({"board":board,"expected_revision":null})),
        ],
    );
    seed(&mut s, "schematic.set_symbol_fields", json!({"symbol":symbol,"reference":"R1"}));
    let items = json!({"footprints":[footprint]});
    let mut setup = state["project"]["board"]["setup"].clone();
    setup["layers"].as_array_mut().unwrap().iter_mut().find(|layer| layer["id"] == *copper).unwrap()["name"] = json!("Signal copper");
    coverage.run(
        &s,
        &[
            ("pcb.census", Payload("census"), json!({"board":board})),
            ("pcb.copy", Payload("clipboard"), json!({"items":items,"expected_revision":null})),
            ("pcb.cut", Cut, json!({"items":items,"expected_revision":null})),
            ("pcb.delete_drawing", Edit, json!({"drawing":drawing,"expected_revision":null})),
            ("pcb.delete_footprints", Edit, json!({"footprints":[footprint],"expected_revision":null})),
            ("pcb.delete_items", Edit, json!({"items":items,"expected_revision":null})),
            (
                "pcb.edit_outline_corners",
                EditReport("outline_corners"),
                json!({"drawing":drawing,"style":"chamfer","size_nm":2_000_000,"corners":[0],"expected_revision":null}),
            ),
            (
                "pcb.check_output_origins",
                Payload("origin_check"),
                json!({"outputs":[{"name":"placement.csv","origin":{"kind":"board_origin","at":{"x_nm":0,"y_nm":0}}}]}),
            ),
            ("pcb.export_assembly_drawing", Payload("file"), json!({})),
            ("pcb.export_dxf", Payload("dxf"), json!({})),
            ("pcb.export_fabrication", Payload("fabrication"), json!({})),
            ("pcb.export_fabrication_drawing", Payload("file"), json!({})),
            ("pcb.export_ipc2581", Payload("ipc2581"), json!({})),
            ("pcb.export_specctra_dsn", Payload("specctra_dsn"), json!({})),
            ("pcb.export_easyeda_pro", Payload("easyeda_pro"), json!({})),
            ("schematic.export_easyeda_pro", Payload("easyeda_pro_schematic"), json!({})),
            (
                "pcb.check_capability",
                Payload("capability_check"),
                json!({"profile":{"format":"pcbcraft-fabrication-profile/1","id":"00000000-0000-0000-0000-000000000007","revision":1,"name":"Any",
                    "version_date":"2026-12-13","provenance":{"document":"Synthetic"},"units":{"length":"nm","ratio":"1"},
                    "constraints":{"holes":{"min_finished_plated_hole_nm":200_000}}}}),
            ),
            (
                "pcb.import_artwork",
                Payload("artwork_import"),
                json!({
                    "format":"svg",
                    "text":"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10mm\" height=\"10mm\" viewBox=\"0 0 10 10\"><rect x=\"1\" y=\"1\" width=\"4\" height=\"3\"/></svg>",
                    "layer":outline,
                    "anchor":"center",
                    "origin":{"x_nm":10_000_000,"y_nm":10_000_000},
                    "replace_outline":true,
                    "dry_run":true,
                    "expected_revision":null
                }),
            ),
            ("pcb.move_items", Revision, json!({"items":items,"dx_nm":2_000_000,"dy_nm":0,"expected_revision":null})),
            (
                "pcb.plan_route",
                Payload("route_plan"),
                json!({"layer":copper,"from":{"x_nm":4_000_000,"y_nm":12_000_000},"to":{"x_nm":9_000_000,"y_nm":12_000_000}}),
            ),
            (
                "pcb.prepare_coordinate_paste",
                PreparedClipboard { board: true },
                json!({"text":"0,0\n10,0\n10,5","units":"mm","closed":true,"expected_revision":null}),
            ),
            (
                "pcb.preview_reference_rename",
                Payload("back_annotation_preview"),
                json!({"board":board,"footprint":footprint,"reference":"R50","expected_revision":null}),
            ),
            // Applied path edits allocate fresh track IDs that both replies and the UUID-sorted
            // track list expose, so compare the dry runs: same validation and report, no edit.
            (
                "pcb.replace_track_path",
                Payload("replace_track_path"),
                json!({"tracks":[track],"points":[
                    {"x_nm":4_000_000,"y_nm":3_000_000},{"x_nm":5_000_000,"y_nm":4_000_000},
                    {"x_nm":8_000_000,"y_nm":4_000_000},{"x_nm":9_000_000,"y_nm":3_000_000}
                ],"dry_run":true,"expected_revision":null}),
            ),
            ("pcb.set_board_setup", Edit, json!({"setup":setup,"expected_revision":null})),
            ("pcb.route_rules", Payload("route_rules"), json!({"layer":copper,"at":a})),
            ("pcb.preroute_check", Payload("preroute_check"), json!({"board":board})),
            ("pcb.find_matching_objects", Payload("matching_objects"), json!({"object":track,"properties":["layer","width"]})),
            (
                "pcb.route_radius", Payload("radius_route"),
                json!({"board":board,"layer":copper,"start":{"x_nm":12_000_000,"y_nm":12_000_000},
                    "tangent":{"x_nm":13_000_000,"y_nm":12_000_000},"toward":{"x_nm":14_000_000,"y_nm":14_000_000},
                    "radius_nm":2_000_000,"width_nm":250_000,"dry_run":true,"expected_revision":null}),
            ),
            ("pcb.set_copper_locked", Edit, json!({"board":board,"tracks":[track],"locked":true,"expected_revision":null})),
            ("pcb.set_dimension_follow", Revision, json!({"board":board,"mode":"keep_layout","expected_revision":null})),
            ("pcb.set_drawing", Edit, json!({"drawing":drawing,"points":[a,b,c],"closed":true,"expected_revision":null})),
            ("pcb.set_footprint_reference_offset", Edit, json!({"footprint":footprint,"offset":{"x_nm":500_000,"y_nm":0},"expected_revision":null})),
            ("pcb.set_footprint_reference_text", Edit, json!({"footprint":footprint,"appearance":{"visible":false},"expected_revision":null})),
            ("pcb.set_footprint_reference_settings", Edit, json!({"footprints":[footprint],"set":{"height_nm":800_000},"expected_revision":null})),
            (
                "pcb.set_footprint_transform",
                EditWith(&["dragged_tracks", "courtyard_overlaps"]),
                json!({"footprint":footprint,"x_nm":8_000_000,"y_nm":10_000_000,"rotation":90,"expected_revision":null}),
            ),
            (
                "pcb.set_outline_dimension",
                EditReport("outline_dimension"),
                json!({"drawing":drawing,"dimension":"width","value_nm":25_000_000,"expected_revision":null}),
            ),
            (
                "pcb.set_placement_origin",
                Edit,
                json!({"board":board,"origin":{"kind":"point","x_nm":1_000_000,"y_nm":1_000_000},"expected_revision":null}),
            ),
            (
                "pcb.set_property",
                Payload("set_property"),
                json!({"ids":[track],"property":"width_nm","value":300_000,"dry_run":true,"expected_revision":null}),
            ),
            ("pcb.set_rules", Edit, json!({"board":board,"rules":null,"expected_revision":null})),
            (
                "pcb.set_silkscreen",
                Edit,
                json!({"settings":{"text_height_nm":1_100_000,"stroke_width_nm":150_000,"pad_clearance_nm":250_000},"expected_revision":null}),
            ),
            ("pcb.straighten_tracks", Payload("straighten_tracks"), json!({"tracks":[track],"dry_run":true,"expected_revision":null})),
            // The 5 mm track holds two bumps at 0.25 mm spacing; they rise toward +y, clear of
            // the board edge and the footprint.
            (
                "pcb.tune_track_length",
                Payload("tune_track_length"),
                json!({"track":track,"add_length_nm":2_000_000,"amplitude_max_nm":1_500_000,"spacing_nm":250_000,"side":"right","dry_run":true,"expected_revision":null}),
            ),
            ("pcb.widen_necks", Payload("widen_necks"), json!({"tracks":[track],"dry_run":true,"expected_revision":null})),
        ],
    );
    let state = seed(&mut s, "pcb.add_via", json!({"board":board,"at":{"x_nm":15_000_000,"y_nm":15_000_000}}));
    let via = &state["project"]["boards"][0]["vias"][0]["id"];
    let stitch_group = "11111111-1111-4111-8111-111111111111";
    coverage.run(&s, &[("pcb.set_via_stitch_group", Edit, json!({"board":board,"vias":[via],"group":stitch_group,"expected_revision":null}))]);
    seed(&mut s, "pcb.set_via_stitch_group", json!({"board":board,"vias":[via],"group":stitch_group}));
    let finding = json!({"kind":"track_width","message":"","at":{"x_nm":4_000_000,"y_nm":3_000_000},"items":[track],"measure":{"value":1,"limit":2}});
    coverage.run(&s, &[("pcb.waive_finding", WaiverEdit, json!({"board":board,"finding":finding,"reason":"Accepted","expected_revision":null}))]);
    let mut waived = Session::default();
    waived.open_snapshot(s.snapshot().unwrap());
    seed(&mut waived, "pcb.waive_finding", json!({"board":board,"finding":finding,"reason":"Accepted"}));
    let waiver = waived.execute("pcb.check_design", &json!({})).unwrap()["design_check"]["stale_waivers"][0]["waiver"]["id"].clone();
    coverage.run(&waived, &[("pcb.remove_waiver", WaiverEdit, json!({"board":board,"waiver":waiver,"expected_revision":null}))]);
    coverage.run(&s, &[("pcb.remove_stitch_group", Edit, json!({"board":board,"group":stitch_group,"expected_revision":null}))]);
    // A signal path through a named series resistor: pad 1 of the first resistor shares a net
    // with pad 1 of the series part, whose pad 2 shares another net with pad 1 of the last one.
    let mut parts = vec![(symbol.clone(), footprint.clone())];
    for (index, x_nm) in [12_700_000_i64, 25_400_000].into_iter().enumerate() {
        let state = seed(&mut s, "schematic.place_resistor", json!({"x_nm":x_nm,"y_nm":0}));
        let symbols = state["project"]["schematic"]["symbols"].as_array().unwrap();
        let symbol = symbols.iter().map(|symbol| &symbol["id"]).find(|id| parts.iter().all(|(known, _)| known != *id)).unwrap().clone();
        let x_nm = 6_000_000 + 5_000_000 * (index as i64 + 1);
        let state = seed(
            &mut s,
            "pcb.place_footprint",
            json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x_nm,"y_nm":8_000_000}),
        );
        let footprints = state["project"]["board"]["footprints"].as_array().unwrap();
        let placed = footprints.iter().map(|footprint| &footprint["id"]).find(|id| parts.iter().all(|(_, known)| known != *id)).unwrap().clone();
        parts.push((symbol, placed));
    }
    let terminal = |index: usize, pin: &str| json!({"symbol":parts[index].0,"terminal":pin});
    seed(&mut s, "schematic.connect_pins", json!({"from":terminal(0, "1"),"to":terminal(1, "1")}));
    seed(&mut s, "schematic.connect_pins", json!({"from":terminal(1, "2"),"to":terminal(2, "1")}));
    let pad = |index: usize| json!({"footprint":parts[index].1,"pad":"1"});
    coverage
        .run(&s, &[("pcb.resolve_connectivity", Payload("pads"), json!({"board":board,"target":{"kind":"pad","footprint":parts[0].1,"pad":"1"}}))]);
    coverage.run(&s, &[("pcb.inspect_pad_openings", Payload("openings"), json!({"target":pad(0),"side":"front"}))]);
    let series = parts[1].1.clone();
    coverage.run(&s, &[("pcb.measure_signal_path", Payload("signal_path"), json!({"from":pad(0),"to":pad(2),"through":[series]}))]);
    // A board without matching groups still answers with the full report envelope.
    coverage.run(&s, &[("pcb.matching_group_report", Payload("matching_group_report"), json!({}))]);

    let state =
        seed(&mut s, "pcb.add_via", json!({"board":board,"at":{"x_nm":5_000_000,"y_nm":5_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let via = &state["project"]["boards"][0]["vias"][0]["id"];
    coverage.run(
        &s,
        &[(pcbcraft_engine::board::via_nets::INSPECT_VIA_CONTACTS, Payload("vias"), json!({"board":board,"vias":[via],"expected_revision":null}))],
    );
    // IDF needs a recorded board thickness, so the fixture records one before the export.
    let mut setup = state["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    seed(&mut s, "pcb.set_board_setup", json!({"setup":setup}));
    coverage.run(&s, &[("pcb.export_idf", Payload("idf"), json!({}))]);
    let (p0, p1) = {
        let project = s.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let pad_center = |id: &Value| {
            let id = id.as_str().unwrap();
            view.footprint(id).unwrap().pads.into_iter().find(|pad| pad.number == "1").unwrap().center
        };
        (pad_center(&parts[0].1), pad_center(&parts[1].1))
    };
    seed(
        &mut s,
        "pcb.add_tracks",
        json!({
            "board": board,
            "layer": copper,
            "points": [
                {"x_nm": p0.x_nm, "y_nm": p0.y_nm},
                {"x_nm": p0.x_nm, "y_nm": 11_000_000},
                {"x_nm": p1.x_nm, "y_nm": 11_000_000},
                {"x_nm": p1.x_nm, "y_nm": p1.y_nm},
            ],
        }),
    );
    coverage.run(
        &s,
        &[("pcb.unroute_part", Payload("removed_by_net"), json!({"board":board,"footprint":parts[0].1,"dry_run":true,"expected_revision":null}))],
    );
}

/// Resolve a named schematic bus to its board connections and pads through both dispatchers.
fn bus_selection_cases(coverage: &mut Coverage) {
    let mut s = Session::default();
    s.execute("project.new", &json!({"create_board":true})).unwrap();
    let sheet = s.project().unwrap().sheet_target();
    let board = s.project().unwrap().board_target().unwrap().board;
    let g = pcbcraft_engine::schematic::GRID_NM;
    for (row, name) in ["D0", "D1"].into_iter().enumerate() {
        let y_sch = (row as i64) * 10 * g;
        seed(&mut s, "schematic.place_resistor", json!({"sheet":sheet.id(),"x_nm":0,"y_nm":y_sch}));
        let left = s.project().unwrap().for_sheet(sheet).unwrap().symbols().last().unwrap().clone();
        seed(&mut s, "schematic.place_resistor", json!({"sheet":sheet.id(),"x_nm":20 * g,"y_nm":y_sch}));
        let right = s.project().unwrap().for_sheet(sheet).unwrap().symbols().last().unwrap().clone();
        for pin in [left.terminals()[1], right.terminals()[0]] {
            let at = s.project().unwrap().for_sheet(sheet).unwrap().terminal_position(pin).unwrap();
            seed(&mut s, "schematic.place_net_label", json!({"sheet":sheet.id(),"name":name,"style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
        }
        let y_board = 5_000_000 + (row as i64) * 2_000_000;
        for (symbol, x_nm) in [(left.id(), 5_000_000_i64), (right.id(), 15_000_000_i64)] {
            seed(
                &mut s,
                "pcb.place_footprint",
                json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x_nm,"y_nm":y_board}),
            );
        }
    }
    seed(&mut s, "schematic.place_net_label", json!({"sheet":sheet.id(),"name":"D[0..1]","style":"bus","x_nm":0,"y_nm":-20 * g}));
    seed(&mut s, "pcb.initialize_board_setup", json!({"copper_layers":2,"resolve_existing_footprints":true}));
    seed(&mut s, pcbcraft_engine::board::update::INITIALIZE_BASELINE, json!({}));
    coverage
        .run(&s, &[("pcb.resolve_bus_connections", Payload("members"), json!({"board":board,"bus":{"name":"D[0..1]"},"expected_revision":null}))]);
}

/// Check assignment and placement parity, including one-step array undo, without an installed library source.
fn placement_cases(coverage: &mut Coverage) {
    let mut s = Session::default();
    s.execute("project.new", &json!({"create_board":true})).unwrap();
    let a = seed(&mut s, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}));
    let state = seed(&mut s, "schematic.place_resistor", json!({"x_nm":10_160_000,"y_nm":0}));
    let component = &a["project"]["components"][0]["id"];
    let symbol = &a["project"]["schematic"]["symbols"][0]["id"];
    let other = &state["project"]["components"][1]["id"];
    let package = state["footprint_catalog"].as_array().unwrap().iter().find(|package| package["id"] == "resistor-0402").unwrap();
    let assignment = json!({"component":component,"library":package["library"],"definition":package["id"],"definition_revision":package["revision"],"mapping":{"1":"1","2":"2"},"expected_revision":null});
    coverage.run(
        &s,
        &[
            ("pcb.assign_footprint", Edit, assignment.clone()),
            (
                "pcb.place_footprint",
                EditWith(&["courtyard_overlaps"]),
                json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0,"expected_revision":null}),
            ),
        ],
    );
    seed(&mut s, "pcb.assign_footprint", assignment.clone());
    let mut second = assignment;
    second["component"] = other.clone();
    seed(&mut s, "pcb.assign_footprint", second);
    coverage.run(
        &s,
        &[
            (
                "pcb.place_assigned_footprint",
                EditWith(&["courtyard_overlaps"]),
                json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":null}),
            ),
            (
                "pcb.place_assigned_footprints",
                EditWith(&["courtyard_overlaps"]),
                json!({"components":[component,other],"x_nm":0,"y_nm":0,"expected_revision":null}),
            ),
        ],
    );
    seed(&mut s, "pcb.place_assigned_footprint", json!({"component":component,"x_nm":0,"y_nm":0}));
    let state = seed(&mut s, "pcb.place_assigned_footprint", json!({"component":other,"x_nm":5_000_000,"y_nm":3_000_000}));
    let footprints: Vec<_> = state["project"]["board"]["footprints"].as_array().unwrap().iter().map(|footprint| &footprint["id"]).collect();
    let align = json!({"footprints":footprints,"mode":"top","expected_revision":null});
    let swap = json!({"footprints":footprints,"expected_revision":null});
    coverage.run(
        &s,
        &[
            ("pcb.align_footprints", EditWith(&["dragged_tracks", "courtyard_overlaps"]), align),
            ("pcb.swap_footprints", EditWith(&["dragged_tracks", "courtyard_overlaps"]), swap),
        ],
    );
    let circle = json!({"footprints":footprints,"center":{"x_nm":0,"y_nm":0},"radius_nm":20_000_000,"facing":"center","expected_revision":null});
    coverage.run(&s, &[("pcb.arrange_on_circle", EditWith(&["dragged_tracks", "courtyard_overlaps", "placement"]), circle)]);
    let array = json!({
        "footprints":[footprints[0]],
        "kind":"grid",
        "rows":2,
        "columns":3,
        "column_pitch_nm":5_080_000,
        "row_pitch_nm":2_540_000,
        "anchor":"top_left",
        "expected_revision":null
    });
    coverage.run(&s, &[("pcb.place_footprint_array", EditWith(&["courtyard_overlaps", "placement"]), array)]);

    // Two footprints stacked at one point put each reference over the other's pads and
    // reference, so tidying them moves at least one reference.
    let mut stacked = Session::default();
    stacked.execute("project.new", &json!({"create_board":true})).unwrap();
    let a = seed(&mut stacked, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}));
    let state = seed(&mut stacked, "schematic.place_resistor", json!({"x_nm":10_160_000,"y_nm":0}));
    let components = [a["project"]["components"][0]["id"].clone(), state["project"]["components"][1]["id"].clone()];
    let package = state["footprint_catalog"].as_array().unwrap().iter().find(|package| package["id"] == "resistor-0402").unwrap();
    for component in &components {
        let assignment = json!({"component":component,"library":package["library"],"definition":package["id"],"definition_revision":package["revision"],"mapping":{"1":"1","2":"2"}});
        seed(&mut stacked, "pcb.assign_footprint", assignment);
    }
    seed(&mut stacked, "pcb.place_assigned_footprint", json!({"component":components[0],"x_nm":0,"y_nm":0}));
    let state = seed(&mut stacked, "pcb.place_assigned_footprint", json!({"component":components[1],"x_nm":0,"y_nm":0}));
    let footprints: Vec<_> = state["project"]["board"]["footprints"].as_array().unwrap().iter().map(|footprint| footprint["id"].clone()).collect();
    let tidy = json!({"footprints":footprints,"include_moved":true,"expected_revision":null});
    coverage.run(&stacked, &[("pcb.tidy_footprint_references", Edit, tidy)]);
}

/// Compare variant edits and BOM payloads from a schematic without a board. Seed the first
/// variant before pairing so layout migration identities already belong to the shared fixture.
fn assembly_cases(coverage: &mut Coverage) {
    let mut s = Session::default();
    s.execute("project.new", &json!({})).unwrap();
    let state = seed(&mut s, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}));
    let component = &state["project"]["components"][0]["id"];
    let variant = "11110000-0000-4000-8000-000000000001";
    seed(&mut s, "project.create_variant", json!({"variant":variant,"name":"Lite"}));
    coverage.run(
        &s,
        &[
            ("project.create_variant", VariantEdit, json!({"variant":"22220000-0000-4000-8000-000000000002","name":"Full","expected_revision":null})),
            ("project.rename_variant", VariantEdit, json!({"variant":variant,"name":"Lite build","expected_revision":null})),
            (
                "project.set_variant_population",
                VariantEdit,
                json!({"variant":variant,"population":{component.as_str().unwrap():false},"expected_revision":null}),
            ),
            (
                "project.set_variant_overrides",
                VariantEdit,
                json!({"variant":variant,"overrides":{component.as_str().unwrap():{"value":"4.7k","description":"Lite build"}},"expected_revision":null}),
            ),
            ("project.delete_variant", VariantEdit, json!({"variant":variant,"expected_revision":null})),
            ("project.inspect_variants", Payload("variants"), json!({})),
            ("project.export_variant_matrix", Payload("file"), json!({})),
            ("project.set_model_storage", Revision, json!({"default":"embed","expected_revision":null})),
            ("project.bom", Payload("rows"), json!({"variant":variant})),
            ("project.export_bom", Payload("file"), json!({"variant":variant,"format":"csv"})),
            ("project.check_bom", Payload("findings"), json!({"variant":variant})),
            ("project.compare_bom", Payload("changes"), json!({"variant":variant})),
        ],
    );
}

/// Match one wired two-resistor source block against an identical accepted copy on the board.
fn replication_cases(coverage: &mut Coverage) {
    let mut s = Session::default();
    s.execute("project.new", &json!({"create_board":true})).unwrap();
    let mut symbols = Vec::new();
    let mut components = Vec::new();
    for (index, (x_nm, y_nm)) in [(0, 0), (12_700_000, 0), (0, 10_160_000), (12_700_000, 10_160_000)].into_iter().enumerate() {
        let state = seed(&mut s, "schematic.place_resistor", json!({"x_nm":x_nm,"y_nm":y_nm}));
        symbols.push(state["project"]["schematic"]["symbols"][index]["id"].clone());
        components.push(state["project"]["components"][index]["id"].clone());
    }
    seed(&mut s, "schematic.connect_pins", json!({"from":{"symbol":symbols[0],"terminal":"2"},"to":{"symbol":symbols[1],"terminal":"1"}}));
    seed(&mut s, "schematic.connect_pins", json!({"from":{"symbol":symbols[2],"terminal":"2"},"to":{"symbol":symbols[3],"terminal":"1"}}));
    let package = s.inspect()["footprint_catalog"].as_array().unwrap().iter().find(|package| package["id"] == "resistor-0402").unwrap().clone();
    let mut footprints = Vec::new();
    for (component, x_nm) in components.iter().zip([0_i64, 5_000_000, 10_000_000, 15_000_000]) {
        let assign = json!({
            "component":component,
            "library":package["library"],
            "definition":package["id"],
            "definition_revision":package["revision"],
            "mapping":{"1":"1","2":"2"},
        });
        seed(&mut s, "pcb.assign_footprint", assign);
        let state = seed(&mut s, "pcb.place_assigned_footprint", json!({"component":component,"x_nm":x_nm,"y_nm":0}));
        let placed = state["project"]["board"]["footprints"].as_array().unwrap();
        footprints.push(placed.iter().find(|fp| fp["component"] == *component).unwrap()["id"].clone());
    }
    seed(&mut s, "pcb.initialize_update_baseline", json!({}));
    // The two connected nets each have a surface pad a bare-board probe can reach.
    let mut probed = Session::default();
    probed.open_snapshot(s.snapshot().unwrap());
    seed(&mut probed, "pcb.initialize_board_setup", json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let choose = json!({"purpose":"fabrication","side":"top","spacing_nm":100_000,"land_nm":100_000,"expected_revision":null});
    coverage.run(&probed, &[("pcb.choose_test_points", EditReport("test_points"), choose.clone())]);
    seed(&mut probed, "pcb.choose_test_points", choose);
    let board = probed.project().unwrap().board_target().unwrap().board;
    coverage.run(&probed, &[("pcb.export_test_point_plot", Payload("file"), json!({"board":board,"purpose":"fabrication"}))]);
    let params = json!({"footprints":[footprints[0], footprints[1]]});
    let expected = s.execute("pcb.match_block_targets", &params).unwrap();
    assert_eq!(expected["block"]["targets"].as_array().unwrap().len(), 1);
    assert_eq!(expected["block"]["targets"][0]["parts"].as_array().unwrap().len(), 2);
    let target = &expected["block"]["targets"][0]["parts"];
    let copy = json!({"items":{"footprints":[footprints[0], footprints[1]]},"targets":[{"parts":target,"at":{"x_nm":10_000_000,"y_nm":5_000_000}}],"expected_revision":null});
    coverage.run(
        &s,
        &[
            ("pcb.match_block_targets", Payload("block"), params),
            ("pcb.copy_block_layout", EditWith(&["dragged_tracks", "courtyard_overlaps", "block_layout"]), copy),
        ],
    );
    let tie = json!({"ties":[{"capacitor":components[0],"part":components[1],"pins":["1"]}],"expected_revision":null});
    coverage.run(&s, &[("decoupling.edit", EditReport("decoupling"), tie), ("decoupling.inspect", Payload("decoupling"), json!({}))]);
}

/// Compare circular arc transforms on a seeded arc board without affecting straight-copper cases.
fn arc_cases(coverage: &mut Coverage) {
    let mut s = Session::default();
    s.execute("project.new", &json!({"create_board":true})).unwrap();
    let state = seed(&mut s, "pcb.initialize_board_setup", json!({"copper_layers":2}));
    let board = &state["project"]["boards"][0]["id"];
    let layers = state["project"]["boards"][0]["layers"].as_array().unwrap();
    let copper = &layers.iter().find(|l| l["purpose"] == "copper").unwrap()["id"];
    let corner = [[20_000_000, 20_000_000], [30_000_000, 20_000_000], [30_000_000, 30_000_000]].map(|[x, y]| json!({"x_nm":x,"y_nm":y}));
    let routed = seed(&mut s, "pcb.add_tracks", json!({"layer":copper,"width_nm":250_000,"points":corner}));
    let tracks: Vec<Value> = routed["project"]["boards"][0]["tracks"].as_array().unwrap().iter().map(|track| track["id"].clone()).collect();
    assert_eq!(tracks.len(), 2);
    // Rounding allocates a fresh arc ID that both replies would expose, so compare the dry runs.
    coverage.run(
        &s,
        &[(
            "pcb.round_track_corners",
            Payload("round_track_corners"),
            json!({"board":board,"tracks":tracks,"radius_nm":2_000_000,"dry_run":true,"expected_revision":null}),
        )],
    );
    let arc_id = "00000000-0000-0000-0000-000000000001";
    let arc = json!({
        "id":arc_id,
        "layer":copper,
        "width_nm":250_000,
        "center":{"x_nm":0,"y_nm":0},
        "start":{"x_nm":5_000_000,"y_nm":0},
        "end":{"x_nm":0,"y_nm":5_000_000},
        "direction":"clockwise"
    });
    seed(&mut s, "pcb.set_arc_tracks", json!({"board":board,"arcs":[arc]}));
    let mut pair = Pair::open(&s);
    let before = pair.inspect();
    let revision = before["revision"].as_u64().unwrap();
    let mut params = json!({
        "board":board,
        "expected_revision":revision,
        "arcs":[arc_id],
        "anchor":{"x_nm":1_000_000,"y_nm":-500_000},
        "rotation":90,
        "mirror":"horizontal",
        "dx_nm":250_000,
        "dy_nm":-250_000,
        "dry_run":true
    });
    let dry = pair.same_reply("engine.execute", json!({"command":"pcb.transform_arc_tracks","params":params}));
    assert_eq!(dry["revision"], revision);
    assert_eq!(dry["arc_tracks"]["changed"], true);
    assert_eq!(dry["arc_tracks"]["dry_run"], true);
    assert_eq!(pair.inspect(), before);
    params["dry_run"] = json!(false);
    let reply = pair.same_reply("engine.execute", json!({"command":"pcb.transform_arc_tracks","params":params}));
    let after = pair.inspect();
    assert_eq!(reply["revision"], after["revision"]);
    assert_eq!(after["revision"], revision + 1);
    assert_eq!(after["can_undo"], true);
    assert_eq!(reply["arc_tracks"]["changed"], true);
    assert_eq!(reply["arc_tracks"]["dry_run"], false);
    assert_eq!(reply["arc_tracks"]["after"][0]["direction"], "counterclockwise");
    assert_ne!(before["project"], after["project"]);
    let undone = pair.same_reply("engine.execute", json!({"command":"edit.undo","params":{}}));
    assert_eq!(undone, pair.inspect());
    assert_eq!(undone["revision"], revision + 2);
    assert_eq!(undone["project"], before["project"]);
    assert_eq!(undone["can_undo"], false);
    assert!(coverage.0.insert("pcb.transform_arc_tracks"));
}

/// Compare zone stitching dry-run and applied edits across both dispatchers,
/// canonicalizing only the freshly allocated via UUIDs.
fn stitch_zones_cases(coverage: &mut Coverage) {
    let mut s = Session::default();
    s.execute("project.new", &json!({"create_board":true})).unwrap();
    let state = seed(&mut s, "pcb.initialize_board_setup", json!({"copper_layers":2}));
    let board = state["project"]["boards"][0]["id"].clone();
    let layers = state["project"]["boards"][0]["layers"].as_array().unwrap();
    let outline = layers.iter().find(|l| l["purpose"] == "outline").unwrap()["id"].clone();
    let copper: Vec<_> = layers.iter().filter(|l| l["purpose"] == "copper").map(|l| l["id"].clone()).collect();
    let a = seed(&mut s, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}))["project"]["schematic"]["symbols"][0]["id"].clone();
    let b = seed(&mut s, "schematic.place_resistor", json!({"x_nm":10_000_000,"y_nm":0}))["project"]["schematic"]["symbols"][1]["id"].clone();
    seed(
        &mut s,
        "pcb.place_footprint",
        json!({"symbol":a,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":2_000_000,"y_nm":2_000_000}),
    );
    seed(
        &mut s,
        "pcb.place_footprint",
        json!({"symbol":b,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":12_000_000,"y_nm":2_000_000}),
    );
    seed(&mut s, "schematic.connect_pins", json!({"from":{"symbol":a,"terminal":"1"},"to":{"symbol":b,"terminal":"1"}}));
    seed(&mut s, "pcb.initialize_update_baseline", json!({}));
    let mm = |x: i64, y: i64| json!({"x_nm":x * 1_000_000,"y_nm":y * 1_000_000});
    let rect = |x0: i64, y0: i64, x1: i64, y1: i64| json!([mm(x0, y0), mm(x1, y0), mm(x1, y1), mm(x0, y1)]);
    seed(&mut s, "pcb.add_drawing", json!({"layer":outline,"points":rect(0, 0, 20, 20),"closed":true}));
    let target = {
        let project = s.project().unwrap();
        let target = project.board_target().unwrap();
        let view = project.board_view(target).unwrap();
        let fp = view.footprints().next().unwrap().id.clone();
        view.net_class_target_for_copper(&format!("{fp}:1")).unwrap().unwrap()
    };
    seed(&mut s, "pcb.add_zone", json!({"layer":copper[0],"target":target,"points":rect(1, 1, 14, 14)}));
    seed(&mut s, "pcb.add_zone", json!({"layer":copper[1],"target":target,"points":rect(8, 1, 19, 14)}));
    let zones: Vec<_> = s.project().unwrap().boards().next().unwrap().zones().iter().map(|z| z.id).collect();
    assert_eq!(zones.len(), 2);

    let group = "22222222-2222-4222-8222-222222222222";
    let mut pair = Pair::open(&s);
    let before = pair.inspect();
    let before_text = before.to_string();
    let revision = before["revision"].as_u64().unwrap();

    let normalize = |mut reply: Value, mut state: Value| {
        let mut map = BTreeMap::new();
        for (index, via) in reply["stitching"]["vias"].as_array_mut().unwrap().iter_mut().enumerate() {
            let id = via["id"].as_str().expect("stitched via UUID").to_owned();
            assert_uuid(&id, "stitching.vias[].id");
            assert!(!before_text.contains(&id), "reused existing UUID {id}");
            assert!(map.insert(id, format!("<stitched-via-{index}>")).is_none(), "duplicate stitched via UUID");
            via["id"] = json!(format!("<stitched-via-{index}>"));
        }
        for ptr in ["/project/boards/0/vias", "/project/board/vias"] {
            if let Some(vias) = state.pointer_mut(ptr).and_then(Value::as_array_mut) {
                for via in vias.iter_mut() {
                    if let Some(id) = via["id"].as_str().and_then(|id| map.get(id)) {
                        via["id"] = json!(id);
                    }
                }
                vias.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
            }
        }
        (reply, state)
    };

    let dry_req = json!({
        "command": "pcb.stitch_zones",
        "inspect": false,
        "params": {
            "board": board,
            "expected_revision": revision,
            "zones": zones,
            "pitch_nm": 2_000_000,
            "group": group,
            "dry_run": true
        }
    });
    let (h_dry, l_dry) = pair.replies("engine.execute", &dry_req);
    assert!(h_dry["stitching"]["placed"].as_u64().unwrap() > 0);
    assert_eq!(h_dry["revision"], revision);
    assert_eq!(h_dry, l_dry);
    for via in h_dry["stitching"]["vias"].as_array().unwrap() {
        assert!(via.get("id").is_none());
        assert!(via["at"].is_object());
    }
    assert_eq!(pair.inspect(), before);

    let apply_req = json!({
        "command": "pcb.stitch_zones",
        "inspect": false,
        "params": {
            "board": board,
            "expected_revision": revision,
            "zones": zones,
            "pitch_nm": 2_000_000,
            "group": group,
            "dry_run": false
        }
    });
    let (h_reply, l_reply) = pair.replies("engine.execute", &apply_req);
    let (h_after, l_after) = pair.replies("project.inspect", &json!({}));
    assert_eq!(h_reply["revision"], revision + 1);
    assert_eq!(h_after["revision"], revision + 1);
    assert_eq!(h_after["can_undo"], true);
    let placed = h_reply["stitching"]["placed"].as_u64().unwrap();
    assert!(placed > 0);
    assert_eq!(h_after["project"]["boards"][0]["vias"].as_array().unwrap().len() as u64, placed);
    assert_eq!(normalize(h_reply, h_after), normalize(l_reply, l_after));

    let undone = pair.same_reply("engine.execute", json!({"command":"edit.undo","params":{}}));
    assert_eq!(undone, pair.inspect());
    assert_eq!(undone["revision"], revision + 2);
    assert_eq!(undone["project"], before["project"]);
    assert_eq!(undone["can_undo"], false);
    assert!(coverage.0.insert("pcb.stitch_zones"));
}

fn pin_function_case(coverage: &mut Coverage) {
    use pcbcraft_engine::library::{SYMBOL_FORMAT_V5, sources::symbol_digest};
    let mut symbol: Value = serde_json::from_str(include_str!("../../../examples/native-parts/symbols/dual-amplifier.json")).unwrap();
    symbol["format"] = json!(SYMBOL_FORMAT_V5);
    for terminal in symbol["terminals"].as_array_mut().unwrap() {
        if terminal["id"] == "2" || terminal["id"] == "5" {
            terminal["alternates"] = json!([{"name":"ADC_IN","electrical_type":"input"}]);
        }
    }
    let mut s = Session::default();
    s.execute("project.new", &json!({})).unwrap();
    let documents = json!({"library.json":include_str!("../../../examples/native-parts/library.json"),"symbols/dual.json":symbol.to_string()});
    s.execute("library.load_source", &json!({"source":"parity-units","documents":documents})).unwrap();
    let digest = symbol_digest(&s.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap()).unwrap();
    for (unit, x_nm) in [("a", 0), ("b", 25_400_000)] {
        seed(
            &mut s,
            "schematic.place_symbol",
            json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,
                "definition_digest":digest,"unit":unit,"x_nm":x_nm,"y_nm":0}),
        );
    }
    let part = s.project().unwrap().symbols()[0].component_id();
    coverage.run(
        &s,
        &[(
            "part_instances.set_pin_function",
            EditReport("pin_function_change"),
            json!({"target":{"part":part,"terminal":"2"},"function":"ADC_IN","expected_revision":null}),
        )],
    );
}

// These commands remain outside the paired cases of this partial slice, not necessarily
// unavailable. Keep the reasons attached to the IDs so gaps cannot go unreported.
const EXCLUSIONS: &[(&str, &[&str])] = &[
    (
        "stack export requires known finished and stratum thicknesses and tolerances; covered by the stack exchange fixture",
        &["pcb.export_stackup_ipc2581"],
    ),
    (
        "desktop defers these commands through the copper edit, design check or reference check workers; this harness does not compare those paths",
        &[
            "pcb.add_tracks",
            "pcb.add_via",
            "pcb.add_via_array",
            "pcb.check_design",
            "pcb.check_reference_copper",
            "pcb.delete_tracks",
            "pcb.escape_pads",
            "pcb.fence_route",
            "pcb.move_tracks",
            "pcb.reshape_tracks",
            "pcb.set_arc_tracks",
            "pcb.set_track_width",
            "pcb.set_via_net",
            "pcb.set_via_size",
        ],
    ),
    (
        "successful command allocates identities or capture metadata independently; no reply normalization or cross-session ID matching is used",
        &[
            "project.new",
            "nets.promote",
            "pcb.add_zone",
            "pcb.set_outline_from_drawings",
            "pcb.apply_plane_zone",
            "pcb.create_board",
            "pcb.initialize_board_setup",
            "pcb.initialize_update_baseline",
            "pcb.paste",
            "schematic.break_wire",
            "schematic.connect_pins",
            "schematic.create_sheet",
            "schematic.draw_bus",
            "schematic.draw_wire",
            "schematic.add_hierarchical_label",
            "schematic.paste",
            "schematic.place_bus_entry",
            "schematic.place_net_label",
            "schematic.place_part",
            "schematic.place_sheet",
            "schematic.place_unit",
            "schematic.slice_wire",
            "sheet.create",
        ],
    ),
    (
        "requires comparing review data and exercising each session's own preview or acceptance authority separately",
        &[
            "pcb.adopt_assembly_profile",
            "pcb.apply_update",
            "pcb.cancel_board_setup_preview",
            "pcb.cancel_update",
            "pcb.preview_assembly_profile",
            "pcb.preview_board_setup",
            "pcb.preview_stackup_ipc2581",
            "pcb.preview_plane_zone",
            "pcb.preview_update",
            // The limit is visible in the review, not project.inspect; see removal_confirmation_matches_the_native_review.
            "pcb.set_removal_limit",
        ],
    ),
    (
        "no synthetic native library documents, pinned part or publication candidate supplied to these adapters",
        &[
            "library.compare_parts",
            "library.load_source",
            "library.part_pin_map",
            "library.prepare_model_import",
            "library.prepare_part_publication",
            "library.prepare_publication",
            "library.preview_pin_remap",
            "library.remove_source",
            "library.resolve_part",
            "part.set_selection",
            "project.set_variant_substitution",
        ],
    ),
    ("no synthetic ambiguous net lineage prepared", &["nets.resolve_ambiguity"]),
    (
        "no authored zone in the board fixture",
        &["pcb.copy_zone", "pcb.delete_zones", "pcb.merge_zones", "pcb.set_zone", "pcb.split_zone", "pcb.subtract_from_zone"],
    ),
    ("no authored differential pair in the board fixture; crates/mcp/src/tests.rs compares a pair route over both dispatchers", &["pcb.route_pair"]),
    ("no symbol with swap groups in the board fixture; board::swap_proposal::tests checks the read-only report", &["pcb.propose_swaps"]),
    (
        "no authored differential pair in the board fixture; crates/app/src/live_control.rs deferred_tune_pair_length_previews_and_applies_like_the_direct_command checks live preview and apply parity on a routed pair",
        &["pcb.tune_pair_length"],
    ),
    (
        "no board fixture with two routable nets on separate pads; crates/app/src/live_control.rs checks that bundle routes run on the copper worker",
        &["pcb.route_bundle"],
    ),
    (
        "no parallel-run limit or violating pair in the board fixture; crates/mcp/src/tests.rs checks headless and live parity for dry run and apply, and headless undo",
        &["pcb.propose_parallel_run_fix"],
    ),
    (
        "desktop defers matching-group edits to its own edit worker; this harness does not compare that path",
        &["matching_groups.create", "matching_groups.remove", "matching_groups.update"],
    ),
    ("no authored matching group in the board fixture", &["matching_groups.inspect"]),
    ("no authored assembly profile in the board fixture", &["pcb.set_assembly_profile"]),
    (
        "no editable dangling junction, routed segment, corner or explicit healing scenario in the wire fixture",
        &[
            "schematic.attach_junction",
            "schematic.delete_wire_segment",
            "schematic.heal_wires",
            "schematic.move_junction",
            "schematic.move_wire_corner",
            "schematic.move_wire_segment",
        ],
    ),
    ("each reply allocates its own ID and time", &["comment.add", "comment.reply"]),
    ("requires each adapter's own reviewed annotation plan", &["annotate.apply"]),
    ("no paired pin-table input and diagnostic expectations", &["library.preview_pin_table"]),
    ("no paired fixture with a net spanning sheets", &["nets.sheet_overview", "project.page_references"]),
    ("no paired board fixture with suffix-named differential pair candidates", &["nets.propose_pairs"]),
    ("no paired multi-component field update with per-component readback", &["part.set_fields"]),
    ("no paired polarized footprint with an orientation finding", &["pcb.check_assembly"]),
    (
        "headless-only commands: omitted from live discovery and refused by live editors",
        &[
            "library.check",
            "project.import_altium_schematic",
            "project.import_easyeda_board",
            "project.import_kicad_schematic",
            "schematic.capture_block",
            "schematic.insert_block",
        ],
    ),
    ("no paired group reflection with mirror-specific state assertions", &["schematic.mirror_items"]),
    (
        "added on main after this slice; not yet paired",
        &[
            "annotate.preview",
            "electrical_intent.inspect",
            "electrical_intent.set",
            "library.apply_adoption",
            "library.lifecycle_assertion",
            "library.preview_adoption",
            "library.preview_footprint_revision",
            "library.read_symbol",
            "nets.create_pair",
            "nets.inspect_appearance",
            "nets.remove_pair",
            "nets.set_appearance",
            "nets.set_properties",
            "nets.update_pair",
            "part.inspect_fields",
            "pcb.add_relation",
            "pcb.analyze_current_necks",
            "pcb.analyze_track_capacity",
            "pcb.analyze_voltage_drop",
            "pcb.apply_footprint_revision",
            "pcb.apply_footprint_revisions",
            "pcb.apply_relation_preview",
            "pcb.cancel_relation_preview",
            "pcb.check_fabrication_connectivity",
            "pcb.delete_relations",
            "pcb.edit_relation",
            "pcb.edit_teardrops",
            "pcb.estimate_impedance",
            "pcb.export_assembly",
            "pcb.fanout_pads",
            "pcb.feature_catalog",
            "pcb.inspect_model_states",
            "pcb.inspect_region",
            "pcb.measure_routes",
            "pcb.merge_tracks",
            "pcb.place_near_pad",
            "pcb.placement_forces",
            "pcb.placement_report",
            "pcb.preview_relation",
            "pcb.refill_zones",
            "pcb.relations",
            "pcb.route_quality_report",
            "pcb.set_output_recipe",
            "pcb.set_pad_properties",
            "pcb.set_test_point",
            "pcb.set_via_protection",
            "pcb.unfill_zones",
            "pcb.unroute_connection",
            "pcb.voltage_drop_context",
            "project.adopt_lifecycle",
            "project.compare_netlist",
            "project.inspect_lifecycle",
            "schematic.check_overlaps",
            "schematic.clean_up_wires",
            "schematic.complete_packages",
            "schematic.delete_text",
            "schematic.erc_report",
            "schematic.inspect_bus_members",
            "schematic.inspect_rating_rules",
            "schematic.join_wires",
            "schematic.place_text",
            "schematic.preview_split_sheet",
            "schematic.preview_wire_cleanup",
            "schematic.route_wire",
            "schematic.run_erc",
            "schematic.set_rating_rules",
            "schematic.set_text",
            "schematic.split_sheet",
            "schematic.swap_units",
        ],
    ),
];

/// Compare command discovery, then run the covered subset through both dispatchers.
#[test]
fn command_parity_catalog_and_successful_cases() {
    let mut session = Session::default();
    session.execute("project.new", &json!({})).unwrap();
    let mut pair = Pair::open(&session);
    let (headless, live) = pair.replies("engine.commands", &json!({}));
    let commands = catalog();
    assert_eq!(headless, json!(commands.iter().map(|command| command.to_json()).collect::<Vec<_>>()), "headless engine.commands");
    let live_commands: Vec<_> =
        commands.iter().filter(|command| !pcbcraft_engine::headless_only(command.id)).map(|command| command.to_json()).collect();
    assert_eq!(live, json!(live_commands), "live engine.commands");
    let mut uncovered: BTreeSet<_> = headless.as_array().unwrap().iter().map(|command| command["id"].as_str().unwrap()).collect();
    assert_eq!(uncovered.len(), catalog().len(), "duplicate catalog IDs");
    assert!(uncovered.iter().all(|id| !is_window_command(id)), "window command in the project catalog");
    let mut coverage = Coverage::default();
    design_rule_cases(&mut coverage);
    rule_set_cases(&mut coverage);
    schematic_cases(&mut coverage);
    junction_cases(&mut coverage);
    project_library_case(&mut coverage);
    classification_cases(&mut coverage);
    hierarchy_cases(&mut coverage);
    board_cases(&mut coverage);
    bus_selection_cases(&mut coverage);
    circular_guide_cases(&mut coverage);
    arc_cases(&mut coverage);
    placement_cases(&mut coverage);
    pin_function_case(&mut coverage);
    assembly_cases(&mut coverage);
    replication_cases(&mut coverage);
    stitch_zones_cases(&mut coverage);
    local_footprint_cases(&mut coverage);
    local_symbol_cases(&mut coverage);
    category_publication_case(&mut coverage);
    for id in coverage.0 {
        assert!(uncovered.remove(id), "successful case {id} is not in the catalog");
    }
    for (reason, ids) in EXCLUSIONS {
        for id in *ids {
            assert!(uncovered.remove(id), "overlapping or stale exclusion {id}: {reason}");
        }
    }
    assert!(uncovered.is_empty(), "commands without a parity case or explicit exclusion: {uncovered:?}");
}

/// An old revision must produce the same stable error and leave both openings unchanged.
#[test]
fn command_parity_stale_edit_preserves_state() {
    let mut session = Session::default();
    session.execute("project.new", &json!({})).unwrap();
    let sheet = session.inspect()["project"]["sheets"][0]["id"].clone();
    let mut pair = Pair::open(&session);
    let before = pair.inspect();
    let revision = before["revision"].as_u64().unwrap();
    let (headless, live) = pair
        .call("engine.execute", json!({"command":"sheet.rename","params":{"sheet":sheet,"name":"Must not apply","expected_revision":revision - 1}}));
    let headless = headless.unwrap_err();
    assert_eq!(headless, live.unwrap_err());
    assert_eq!(headless.code(), ErrorCode::StaleRevision.as_str());
    assert_eq!(headless.details()["current_revision"], revision);
    assert_eq!(before, pair.inspect());
}

/// A two-layer board with a closed outline, a placement origin, one placed 0402 resistor and
/// a variant that leaves it unfitted. Returns the session, the board ID and the variant ID.
fn export_fixture() -> (Session, Value, &'static str) {
    let mut s = Session::default();
    s.execute("project.new", &json!({"create_board":true})).unwrap();
    let state = seed(&mut s, "pcb.initialize_board_setup", json!({"copper_layers":2}));
    let board = state["project"]["boards"][0]["id"].clone();
    let layers = state["project"]["board"]["setup"]["layers"].as_array().unwrap();
    let outline = layers.iter().find(|layer| layer["purpose"] == "outline").unwrap()["id"].clone();
    let [a, b, c, d] = [
        json!({"x_nm":0,"y_nm":0}),
        json!({"x_nm":20_000_000,"y_nm":0}),
        json!({"x_nm":20_000_000,"y_nm":15_000_000}),
        json!({"x_nm":0,"y_nm":15_000_000}),
    ];
    seed(&mut s, "pcb.add_drawing", json!({"layer":outline,"points":[a,b,c,d],"closed":true}));
    seed(&mut s, "pcb.set_placement_origin", json!({"board":board,"origin":{"kind":"point","x_nm":0,"y_nm":0}}));
    let state = seed(&mut s, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}));
    let component = state["project"]["components"][0]["id"].clone();
    let symbol = state["project"]["schematic"]["symbols"][0]["id"].clone();
    seed(
        &mut s,
        "pcb.place_footprint",
        json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":6_000_000,"y_nm":8_000_000}),
    );
    let variant = "01234567-89ab-4cde-8fab-012345678901";
    seed(&mut s, "project.create_variant", json!({"variant":variant,"name":"Unfitted"}));
    seed(&mut s, "project.set_variant_population", json!({"variant":variant,"population":{component.as_str().unwrap():false}}));
    (s, board, variant)
}

/// `format: "zip"` gives the same reply through the headless and the live dispatcher for both
/// export commands, for Base and for a variant: the bytes and the name of the archive the
/// desktop app saves, as base64. A call without `format` keeps its file list, other formats
/// and a dry run are refused alike, and no call edits the project.
#[test]
fn command_parity_export_zip_archives() {
    use base64::Engine as _;
    let (s, board, variant) = export_fixture();
    let project = s.project().unwrap();
    let mut pair = Pair::open(&s);
    let before = pair.inspect();
    for (command, key) in [("pcb.export_fabrication", "fabrication"), ("pcb.export_assembly", "assembly")] {
        let plain = pair.same_reply("engine.execute", json!({"command":command,"params":{"board":board},"inspect":false}));
        assert!(plain[key]["files"].is_array() && plain[key].get("file").is_none(), "{plain}");
        for build in [Value::Null, json!(variant)] {
            let params = json!({"board":board,"variant":build});
            let mut zipped = params.clone();
            zipped["format"] = json!("zip");
            let reply = pair.same_reply("engine.execute", json!({"command":command,"params":zipped,"inspect":false}));
            assert_eq!(reply["revision"], plain["revision"]);
            let file = &reply[key]["file"];
            assert_eq!(file["encoding"], "base64", "{reply}");
            let bytes = base64::engine::general_purpose::STANDARD.decode(file["contents"].as_str().unwrap()).unwrap();
            let chosen = project.assembly_variants().iter().find(|saved| build == json!(saved.id));
            let (name, saved) = if key == "fabrication" {
                (engine::board::fabrication::archive_name(&project.name), s.export_fabrication_archive(&params))
            } else {
                (engine::board::assembly::archive_name(project, chosen), s.export_assembly_archive(&params))
            };
            assert_eq!(file["name"], name);
            assert_eq!(bytes, saved.unwrap().bytes(), "{command} {build}");
        }
        let mut refused = vec![json!({"board":board,"format":"tar"})];
        if key == "assembly" {
            refused.push(json!({"board":board,"format":"zip","dry_run":true}));
        }
        for params in refused {
            let (headless, live) = pair.call("engine.execute", json!({"command":command,"params":params,"inspect":false}));
            let headless = headless.unwrap_err();
            assert_eq!(headless, live.unwrap_err());
            assert_eq!(headless.code(), ErrorCode::InvalidParams.as_str());
        }
    }
    assert_eq!(before, pair.inspect());
}

/// Headless and live dispatchers expose the same `pcb.export_fabrication` variant contract and
/// return identical outputs and refusals for Base, named variants, and unknown variant IDs.
#[test]
fn command_parity_export_fabrication_variant() {
    let (s, board, variant) = export_fixture();
    let mut pair = Pair::open(&s);
    let (headless_cmds, live_cmds) = pair.replies("engine.commands", &json!({}));
    let find_fab = |list: &Value| list.as_array().unwrap().iter().find(|cmd| cmd["id"] == "pcb.export_fabrication").unwrap().clone();
    let fab_descriptor = find_fab(&headless_cmds);
    assert_eq!(fab_descriptor, find_fab(&live_cmds));
    assert!(fab_descriptor["params"]["properties"]["variant"].is_object());

    let base = pair.same_reply("engine.execute", json!({"command":"pcb.export_fabrication","params":{"board":board},"inspect":false}));
    let base_null =
        pair.same_reply("engine.execute", json!({"command":"pcb.export_fabrication","params":{"board":board,"variant":null},"inspect":false}));
    assert_eq!(base["fabrication"], base_null["fabrication"]);

    let unfitted =
        pair.same_reply("engine.execute", json!({"command":"pcb.export_fabrication","params":{"board":board,"variant":variant},"inspect":false}));
    assert_eq!(base["fabrication"]["files"], unfitted["fabrication"]["files"]);
    assert!(base["fabrication"]["manifest"].get("variant").is_none());
    assert_eq!(unfitted["fabrication"]["manifest"]["variant"], variant);

    let unknown = "01234567-89ab-4cde-8fab-012345678999";
    let (headless_err, live_err) =
        pair.call("engine.execute", json!({"command":"pcb.export_fabrication","params":{"board":board,"variant":unknown},"inspect":false}));
    let headless_err = headless_err.unwrap_err();
    assert_eq!(headless_err, live_err.unwrap_err());
    assert_eq!(headless_err.code(), ErrorCode::InvalidParams.as_str());
}

/// Guide discovery and validated compound previews agree with inspect:false on both hosts.
fn circular_guide_cases(coverage: &mut Coverage) {
    let s = guide_fixture::session().unwrap();
    let view = s.project().unwrap().boards().next().unwrap();
    let circle = engine::board::circular_guide::circles(view).into_iter().find(|c| c.physical_hole).unwrap();
    let layer = view.layers().into_iter().find(|l| l.purpose == engine::board::setup::LayerPurpose::Copper).unwrap().id;
    coverage.run(
        &s,
        &[
            (engine::board::circular_guide::INSPECT_GUIDES, Mode::Payload("circular_guides"), json!({"board":view.target.board})),
            (
                engine::board::circular_guide::ROUTE_GUIDE,
                Mode::Payload("guide_route"),
                json!({"board":view.target.board,"expected_revision":null,
            "guide":circle.address,"layer":layer,"from":{"x_nm":10_000_000,"y_nm":20_000_000},"to":{"x_nm":30_000_000,"y_nm":20_000_000},
            "clearance_nm":500_000,"width_nm":250_000,"dry_run":true}),
            ),
        ],
    );
}

/// Prepare the next revision of the example resistor category, adding the standard tolerance
/// field to a destination copy that lacks it. Both dispatchers return the same documents and
/// review without changing the project.
fn category_publication_case(coverage: &mut Coverage) {
    let mut session = Session::default();
    session.execute("project.new", &json!({})).unwrap();
    let category: Value = serde_json::from_str(include_str!("../../../examples/native-parts/categories/resistor.json")).unwrap();
    let mut older = category.clone();
    older["fields"].as_object_mut().unwrap().remove("pcbcraft:tolerance");
    let documents = json!({
        "library.json": include_str!("../../../examples/native-parts/library.json"),
        "categories/resistor.json": serde_json::to_string_pretty(&older).unwrap(),
    });
    coverage.run(
        &session,
        &[("library.prepare_category_publication", Mode::Payload("documents"), json!({"category":category,"documents":documents,"base_revision":1}))],
    );
}

/// Preview and apply a project-local footprint variant across both dispatchers, canonicalizing
/// only the fresh `footprint-<simple-uuid>` identity minted independently by each session.
fn local_footprint_cases(coverage: &mut Coverage) {
    /// Replace exact string values without changing object keys and return the number of replacements.
    fn replace_id(value: &mut Value, needle: &str, replacement: &str) -> usize {
        match value {
            Value::String(text) if text == needle => {
                *text = replacement.to_owned();
                1
            }
            Value::Array(items) => items.iter_mut().map(|item| replace_id(item, needle, replacement)).sum(),
            Value::Object(map) => map.values_mut().map(|item| replace_id(item, needle, replacement)).sum(),
            _ => 0,
        }
    }
    let mut s = Session::default();
    s.execute("project.new", &json!({"create_board":true})).unwrap();
    let placed = seed(&mut s, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}));
    let component = placed["project"]["components"][0]["id"].as_str().unwrap().to_owned();
    let package = placed["footprint_catalog"].as_array().unwrap().iter().find(|entry| entry["id"] == "resistor-0402").unwrap().clone();
    seed(
        &mut s,
        "pcb.assign_footprint",
        json!({
            "component":component,
            "library":package["library"],
            "definition":package["id"],
            "definition_revision":package["revision"],
            "mapping":{"1":"1","2":"2"}
        }),
    );
    seed(&mut s, "pcb.place_assigned_footprint", json!({"component":component,"x_nm":1_000_000,"y_nm":2_000_000}));
    let view = s.project().unwrap().boards().next().unwrap();
    let footprint_id = view.footprint_ids().next().unwrap();
    let pinned = view.footprint_definition(&footprint_id).unwrap();
    let mut draft = engine::authoring::Item::from_footprint(pinned).unwrap();
    for primitive in draft.objects.values_mut() {
        if let engine::authoring::Primitive::Pad { pad } = primitive
            && pad.number == "1"
        {
            pad.width_nm += 250_000;
        }
    }
    let item = serde_json::to_value(&draft).unwrap();

    let mut pair = Pair::open(&s);
    let before = pair.inspect();
    let before_text = before.to_string();
    let revision = before["revision"].as_u64().unwrap();
    let params = json!({"part_instance":component,"item":item,"expected_revision":revision});

    let normalize_local_id = |reply: &mut Value, label: &str| -> String {
        let raw = reply["local_footprint"]["id"].as_str().expect("local footprint id").to_owned();
        let uuid = raw.strip_prefix("footprint-").expect("footprint- prefix");
        assert_eq!(uuid.len(), 32, "{label}: {raw}");
        assert!(uuid.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)), "{label}: {raw}");
        assert_ne!(uuid, "00000000000000000000000000000000", "{label}: {raw}");
        assert!(!before_text.contains(&raw), "{label}: reused existing identity {raw}");
        reply["local_footprint"]["id"] = json!("<allocated-local-footprint>");
        raw
    };

    let (mut headless_preview, mut live_preview) =
        pair.replies("engine.execute", &json!({"command":"library.preview_local_footprint","params":params,"inspect":false}));
    let h_preview_id = normalize_local_id(&mut headless_preview, "/local_footprint/id (preview headless)");
    let l_preview_id = normalize_local_id(&mut live_preview, "/local_footprint/id (preview live)");
    assert_ne!(h_preview_id, l_preview_id);
    assert_eq!(headless_preview, live_preview, "library.preview_local_footprint reply");
    assert_eq!(headless_preview["applied"], false);
    assert_eq!(headless_preview["revision"], revision);
    assert!(headless_preview["delta"].is_object());
    assert_eq!(pair.inspect(), before);
    assert!(coverage.0.insert("library.preview_local_footprint"));

    let (mut headless_apply, mut live_apply) =
        pair.replies("engine.execute", &json!({"command":"library.apply_local_footprint","params":params,"inspect":false}));
    let h_apply_id = normalize_local_id(&mut headless_apply, "/local_footprint/id (apply headless)");
    let l_apply_id = normalize_local_id(&mut live_apply, "/local_footprint/id (apply live)");
    assert_ne!(h_apply_id, l_apply_id);
    assert_eq!(headless_apply, live_apply, "library.apply_local_footprint reply");
    assert_eq!(headless_apply["applied"], true);
    assert_eq!(headless_apply["revision"], revision + 1);

    let (mut headless_after, mut live_after) = pair.replies("project.inspect", &json!({}));
    assert_eq!(headless_after["project"]["board"]["footprints"][0]["definition"], h_apply_id);
    assert_eq!(live_after["project"]["board"]["footprints"][0]["definition"], l_apply_id);
    assert!(replace_id(&mut headless_after, &h_apply_id, "<allocated-local-footprint>") >= 1);
    assert!(replace_id(&mut live_after, &l_apply_id, "<allocated-local-footprint>") >= 1);
    assert_eq!(headless_after, live_after, "library.apply_local_footprint inspect");
    assert_eq!(headless_after["revision"], revision + 1);
    assert_eq!(headless_after["can_undo"], true);
    assert_ne!(headless_after["project"], before["project"]);

    let undone = pair.same_reply("engine.execute", json!({"command":"edit.undo","params":{}}));
    assert_eq!(undone, pair.inspect());
    assert_eq!(undone["revision"], revision + 2);
    assert_eq!(undone["project"], before["project"]);
    assert_eq!(undone["can_undo"], false);
    assert!(coverage.0.insert("library.apply_local_footprint"));
}

/// Preview and apply a Project-only symbol variant across both dispatchers, canonicalizing only
/// the fresh `symbol-<simple-uuid>` identity minted independently by each session.
fn local_symbol_cases(coverage: &mut Coverage) {
    /// Replace exact string values without changing object keys and return the number of replacements.
    fn replace_id(value: &mut Value, needle: &str, replacement: &str) -> usize {
        match value {
            Value::String(text) if text == needle => {
                *text = replacement.to_owned();
                1
            }
            Value::Array(items) => items.iter_mut().map(|item| replace_id(item, needle, replacement)).sum(),
            Value::Object(map) => map.values_mut().map(|item| replace_id(item, needle, replacement)).sum(),
            _ => 0,
        }
    }
    let mut s = Session::default();
    s.execute("project.new", &json!({"create_board":false})).unwrap();
    let placed = seed(&mut s, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}));
    let component = placed["project"]["components"][0]["id"].as_str().unwrap().to_owned();
    let pinned = s.project().unwrap().components().next().unwrap().definition.clone();
    let mut draft = engine::authoring::Item::from_symbol(&pinned).unwrap();
    for primitive in draft.objects.values_mut() {
        if let engine::authoring::Primitive::Pin { number, name, .. } = primitive
            && number == "1"
        {
            *name = Some("IN".into());
        }
    }
    let item = serde_json::to_value(&draft).unwrap();

    let mut pair = Pair::open(&s);
    let before = pair.inspect();
    let before_text = before.to_string();
    let revision = before["revision"].as_u64().unwrap();
    let params = json!({"instances":[component],"item":item,"expected_revision":revision});

    let normalize_local_id = |reply: &mut Value, label: &str| -> String {
        let raw = reply["local_symbol"]["id"].as_str().expect("local symbol id").to_owned();
        let uuid = raw.strip_prefix("symbol-").expect("symbol- prefix");
        assert_eq!(uuid.len(), 32, "{label}: {raw}");
        assert!(uuid.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)), "{label}: {raw}");
        assert!(!before_text.contains(&raw), "{label}: reused existing identity {raw}");
        reply["local_symbol"]["id"] = json!("<allocated-local-symbol>");
        raw
    };

    let (mut headless_preview, mut live_preview) =
        pair.replies("engine.execute", &json!({"command":"library.preview_local_symbol","params":params,"inspect":false}));
    let h_preview_id = normalize_local_id(&mut headless_preview, "/local_symbol/id (preview headless)");
    let l_preview_id = normalize_local_id(&mut live_preview, "/local_symbol/id (preview live)");
    assert_ne!(h_preview_id, l_preview_id);
    assert_eq!(headless_preview, live_preview, "library.preview_local_symbol reply");
    assert_eq!(headless_preview["applied"], false);
    assert_eq!(headless_preview["revision"], revision);
    assert_eq!(headless_preview["delta"]["changed_pin_count"], 1);
    assert_eq!(pair.inspect(), before);
    assert!(coverage.0.insert("library.preview_local_symbol"));

    let (mut headless_apply, mut live_apply) =
        pair.replies("engine.execute", &json!({"command":"library.apply_local_symbol","params":params,"inspect":false}));
    let h_apply_id = normalize_local_id(&mut headless_apply, "/local_symbol/id (apply headless)");
    let l_apply_id = normalize_local_id(&mut live_apply, "/local_symbol/id (apply live)");
    assert_ne!(h_apply_id, l_apply_id);
    assert_eq!(headless_apply, live_apply, "library.apply_local_symbol reply");
    assert_eq!(headless_apply["applied"], true);
    assert_eq!(headless_apply["revision"], revision + 1);

    let (mut headless_after, mut live_after) = pair.replies("project.inspect", &json!({}));
    assert!(replace_id(&mut headless_after, &h_apply_id, "<allocated-local-symbol>") >= 1);
    assert!(replace_id(&mut live_after, &l_apply_id, "<allocated-local-symbol>") >= 1);
    assert_eq!(headless_after, live_after, "library.apply_local_symbol inspect");
    assert_eq!(headless_after["revision"], revision + 1);
    assert_eq!(headless_after["can_undo"], true);
    assert_ne!(headless_after["project"], before["project"]);

    let undone = pair.same_reply("engine.execute", json!({"command":"edit.undo","params":{}}));
    assert_eq!(undone, pair.inspect());
    assert_eq!(undone["project"], before["project"]);
    assert!(coverage.0.insert("library.apply_local_symbol"));
}
