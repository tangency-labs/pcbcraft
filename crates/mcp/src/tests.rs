#[cfg(not(target_arch = "wasm32"))]
mod arcs;
mod stack_exchange;

use std::io::Cursor;

mod catalog_cache;
#[cfg(not(target_arch = "wasm32"))]
mod census;
mod command_api;
mod compact_list;
#[cfg(not(target_arch = "wasm32"))]
mod execute_batch;
#[cfg(not(target_arch = "wasm32"))]
mod impedance;
#[cfg(not(target_arch = "wasm32"))]
mod library_updates;
mod pin_contacts;
#[cfg(not(target_arch = "wasm32"))]
mod preroute;
mod skills;

use pcbcraft_engine::{CONNECT_PINS, PLACE_RESISTOR, PLACE_SYMBOL, Session};
use serde_json::{Value, json};

use crate::{Headless, Server, tool_definitions};

/// Focused headless pin-remap queries retain the review payload even with inspect:false;
/// preview does not need an open project and never creates history or saves the candidate.
#[test]
fn pin_remap_mcp_preserves_the_preview_without_general_inspection() {
    let mut server = Server::new(Box::new(Headless::default()));
    let item = pcbcraft_engine::authoring::Item::new(pcbcraft_engine::authoring::Kind::Symbol).unwrap();
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let result = call(
        &mut server,
        "execute",
        json!({
            "command":pcbcraft_engine::library::sources::PREVIEW_PIN_REMAP,"inspect":false,
            "params":{"item":item,"pins":[{"unit":"main","object":"1","number":"2"},{"unit":"main","object":"3","number":"1"}]}
        }),
    );
    assert_ne!(result["isError"], true, "{result}");
    let report = body(&result);
    assert_eq!(report["changes"][0]["before"], "1");
    assert_eq!(report["changes"][0]["after"], "2");
    assert_eq!(report["changes"][0]["object"], "1");
    assert_eq!(report["source_revision"], Value::Null);
    assert!(report["item"]["revision"].is_number());
    assert_eq!(report["item"]["objects"]["1"]["number"], "2");
    assert_eq!(report["item"]["objects"]["3"]["number"], "1");
    assert_eq!(report["saved"], false);
    assert_eq!(report["instances"], json!([]));
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
}

/// Raw remap items must preserve duplicate-key validation for single requests and batches.
#[test]
fn pin_remap_wire_refuses_duplicate_primitive_ids() {
    let item = pcbcraft_engine::authoring::Item::new(pcbcraft_engine::authoring::Kind::Symbol).unwrap();
    let item = serde_json::to_value(item).unwrap();
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"execute","arguments":{
        "command":pcbcraft_engine::library::sources::PREVIEW_PIN_REMAP,"params":{"item":item,"pins":[{"unit":"main","object":"1","number":"7"}]}
    }}})
    .to_string();
    let duplicate = request.replacen("\"objects\":{", &format!("\"objects\":{{\"1\":{},", item["objects"]["1"]), 1);
    let mut server = Server::new(Box::new(Headless::default()));
    let reply = |server: &mut Server, line: &str| serde_json::from_str::<Value>(&server.handle_line(line).unwrap()).unwrap();
    let valid = reply(&mut server, &request);
    assert!(valid["result"]["content"][0]["text"].is_string(), "{valid}");
    assert_ne!(valid["result"]["isError"], true, "{valid}");
    let refused = reply(&mut server, &duplicate);
    assert_eq!(refused["id"], 1);
    assert!(refused.get("error").is_none(), "{refused}");
    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(refused["result"]["content"][0]["text"], "Duplicate primitive ID in the pin remap item.");
    assert_eq!(refused["result"]["structuredContent"]["error"]["code"], "invalid_params");
    let batch = reply(&mut server, &format!(r#"[{duplicate},{{"jsonrpc":"2.0","id":2,"method":"ping"}}]"#));
    assert_eq!(batch, json!([refused,{"jsonrpc":"2.0","id":2,"result":{}}]));

    let padded = request.replacen("\"objects\":{", &format!("\"objects\":{{{}", " ".repeat(1 << 20)), 1);
    assert!(padded.len() > 1 << 20);
    assert_eq!(reply(&mut server, &padded), valid, "raw spacing must not count against the normalized item limit");

    let mut invalid: Value = serde_json::from_str(&request).unwrap();
    invalid["params"]["arguments"]["params"]["item"] = json!({});
    let ordinary = server.handle(invalid.clone()).unwrap();
    assert_eq!(ordinary["result"]["isError"], true);
    assert_eq!(reply(&mut server, &invalid.to_string()), ordinary, "ordinary invalid items must keep their existing tool error");
}

/// Refuse two different raw bodies for one inactive unit while accepting two unique units.
#[test]
fn pin_remap_wire_refuses_duplicate_unit_names() {
    use pcbcraft_engine::authoring::{Action, Item, Kind, Primitive, Session as Editor};

    let mut editor = Editor::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    let template = editor.snapshot().objects[&1].clone();
    for (unit, pin) in [("aux", "3"), ("spare", "4")] {
        editor.execute(editor.revision(), Action::AddUnit { unit: unit.into() }).unwrap();
        let mut primitive = template.clone();
        let Primitive::Pin { number, .. } = &mut primitive else { panic!("fixture primitive must be a pin") };
        *number = pin.into();
        editor.execute(editor.revision(), Action::Insert { primitive }).unwrap();
    }
    editor.execute(editor.revision(), Action::SelectUnit { unit: "main".into() }).unwrap();
    let item = serde_json::to_value(editor.snapshot()).unwrap();
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"execute","arguments":{
        "command":pcbcraft_engine::library::sources::PREVIEW_PIN_REMAP,"params":{"item":item,"pins":[{"unit":"main","object":"1","number":"7"}]}
    }}});
    let wire = request.to_string();
    let units = &item["other_units"];
    assert_ne!(units["aux"], units["spare"]);
    let duplicate = wire.replacen("\"other_units\":{", &format!("\"other_units\":{{\"aux\":{},", units["spare"]), 1);
    assert_ne!(duplicate, wire);
    assert_eq!(serde_json::from_str::<Value>(&duplicate).unwrap(), request, "normalization would silently keep the last aux body");

    let mut server = Server::new(Box::new(Headless::default()));
    let reply = |server: &mut Server, line: &str| serde_json::from_str::<Value>(&server.handle_line(line).unwrap()).unwrap();
    let accepted = reply(&mut server, &wire);
    assert!(accepted["result"]["content"][0]["text"].is_string(), "{accepted}");
    assert_ne!(accepted["result"]["isError"], true, "{accepted}");
    let refused = reply(&mut server, &duplicate);
    assert_eq!(refused["id"], 1);
    assert!(refused.get("error").is_none(), "{refused}");
    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(refused["result"]["content"][0]["text"], "Duplicate unit name in the pin remap item.");
    assert_eq!(refused["result"]["structuredContent"]["error"]["code"], "invalid_params");

    for field in ["objects", "other_units"] {
        let prefix = format!("\"{field}\":{{");
        let repeated = wire.replacen(&prefix, &format!("\"{field}\":{{}},{prefix}"), 1);
        assert_ne!(repeated, wire);
        assert_eq!(serde_json::from_str::<Value>(&repeated).unwrap(), request);
        let refused = reply(&mut server, &repeated);
        assert_eq!(refused["id"], 1);
        assert!(refused.get("error").is_none(), "{refused}");
        assert_eq!(refused["result"]["isError"], true);
        assert_eq!(refused["result"]["content"][0]["text"], "Duplicate member in the pin remap item.");
        assert_eq!(refused["result"]["structuredContent"]["error"]["code"], "invalid_params");
    }
}

/// Designator preview data survives inspect:false, while applying the same shared command
/// changes the instance lock and participates in ordinary Undo.
#[test]
fn designator_lock_preview_and_apply_share_mcp_dispatch() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let revision = session.revision();
    let before = session.snapshot().unwrap();
    let mut params = json!({"command":pcbcraft_engine::SET_SYMBOL_FIELDS,"params":{"symbol":"symbol-2","reference":"R1","value":"R","designator_locked":true,"dry_run":true,"expected_revision":revision},"inspect":false});
    let preview = crate::backend::call_session(&mut session, "engine.execute", &params).unwrap();
    assert_eq!(preview["changes"].as_array().unwrap().len(), 1);
    assert_eq!(preview["provisional"], true);
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    params["params"]["dry_run"] = json!(false);
    crate::backend::call_session(&mut session, "engine.execute", &params).unwrap();
    assert!(session.project().unwrap().components().next().unwrap().designator_locked());
    params["params"]["dry_run"] = json!(true);
    let stale = crate::backend::call_session(&mut session, "engine.execute", &params).unwrap_err();
    assert_eq!(stale.code(), "stale_revision");
    assert_eq!(stale.details(), &json!({"current_revision":session.revision()}));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// A variant override dry run keeps its preview under inspect:false and edits nothing; the
/// same call without dry_run applies it and answers the revision only.
#[test]
fn variant_override_preview_survives_inspect_false() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let component = session.project().unwrap().components().next().unwrap().id();
    let variant = "11111111-0000-4000-8000-000000000001";
    session.apply(pcbcraft_engine::CREATE_VARIANT, &json!({"variant":variant,"name":"Lite","expected_revision":session.revision()})).unwrap();
    let revision = session.revision();
    let before = session.snapshot().unwrap();
    let mut params = json!({"command":pcbcraft_engine::SET_VARIANT_OVERRIDES,"params":{"variant":variant,
        "overrides":{component.clone():{"description":"Lite build"}},"dry_run":true,"expected_revision":revision},"inspect":false});
    let preview = crate::backend::call_session(&mut session, "engine.execute", &params).unwrap();
    assert_eq!(preview["dry_run"], true, "{preview}");
    assert_eq!(preview["variant"]["overrides"][0]["fields"]["description"], "Lite build", "{preview}");
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    let substitution = json!({"command":pcbcraft_engine::SET_VARIANT_SUBSTITUTION,"params":{"variant":variant,"component":component,
        "substitute":null,"dry_run":true,"expected_revision":revision},"inspect":false});
    let preview = crate::backend::call_session(&mut session, "engine.execute", &substitution).unwrap();
    assert_eq!(preview["variant"]["substitutions"], json!([]), "{preview}");
    assert_eq!(preview["dry_run"], true, "{preview}");
    params["params"]["dry_run"] = json!(false);
    let applied = crate::backend::call_session(&mut session, "engine.execute", &params).unwrap();
    assert_eq!(applied, json!({"revision": session.revision()}));
    assert!(session.revision() > revision);
}

/// A bus-label preview survives inspect:false and edits nothing; applying the same call places
/// the bus label. A scoped query lists its members, and one Undo removes it.
#[test]
fn bus_label_preview_and_apply_share_mcp_dispatch() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let revision = session.revision();
    let before = session.snapshot().unwrap();
    let mut params = json!({"command":pcbcraft_engine::net_labels::ADD,"params":{"name":"D[0..3]","style":"bus","x_nm":0,"y_nm":0,"dry_run":true,"expected_revision":revision},"inspect":false});
    let preview = crate::backend::call_session(&mut session, "engine.execute", &params).unwrap();
    assert_eq!(preview["revision"], revision);
    assert_eq!(preview["provisional"], true);
    assert!(preview["changes"].as_array().unwrap().iter().any(|change| change["after"].as_str().unwrap().contains("D[0..3]")));
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    params["params"]["dry_run"] = json!(false);
    let applied = crate::backend::call_session(&mut session, "engine.execute", &params).unwrap();
    assert_eq!(applied, json!({"revision": session.revision()}));
    assert!(session.revision() > revision);
    let inspected = session.project().unwrap().inspect_schematic();
    let label = &inspected["net_labels"][0];
    assert_eq!(label["style"], "bus");
    assert!(label.get("members").is_none());
    let query = json!({"command":pcbcraft_engine::net_labels::bus::INSPECT,"params":{"id":label["id"]},"inspect":false});
    let reply = crate::backend::call_session(&mut session, "engine.execute", &query).unwrap();
    assert_eq!(reply["members"], json!([{"name":"D0","net":null},{"name":"D1","net":null},{"name":"D2","net":null},{"name":"D3","net":null}]));
    assert!(label.get("endpoint").is_none());
    params["params"]["name"] = json!("D[0..64]");
    params["params"]["expected_revision"] = json!(session.revision());
    let refused = crate::backend::call_session(&mut session, "engine.execute", &params).unwrap_err();
    assert_eq!(refused.code(), "invalid_params");
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(session.project().unwrap().net_labels().is_empty());
}

/// An opt-in package dry run returns its report even when broad project inspection is suppressed.
#[test]
fn package_completion_report_survives_inspect_false() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let result = crate::backend::call_session(
        &mut session,
        "engine.execute",
        &json!({
            "command":pcbcraft_engine::COMPLETE_PACKAGES,"inspect":false,
            "params":{"scope":"project","dry_run":true,"expected_revision":revision}
        }),
    )
    .unwrap();
    assert_eq!(result, json!({"revision":revision,"changes":[],"skipped":[]}));
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// A bulk component edit returns its change list with inspection suppressed, as a dry run and
/// when applied as one undo step.
#[test]
fn component_field_changes_survive_inspect_false() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let revision = session.revision();
    let part = session.inspect()["project"]["components"][0].clone();
    let changes = json!([{"component":part["id"],"reference":part["reference"],"field":"value","old":part["value"],"new":"10k"}]);
    for (dry_run, after) in [(true, revision), (false, revision + 1)] {
        let result = crate::backend::call_session(
            &mut session,
            "engine.execute",
            &json!({
                "command":pcbcraft_engine::part_instances::SET_FIELDS,"inspect":false,
                "params":{"edits":[{"component":part["id"],"value":"10k"}],"dry_run":dry_run,"expected_revision":revision}
            }),
        )
        .unwrap();
        assert_eq!(result, json!({"revision":after,"changes":changes}));
    }
}

/// The component table's rows come back with inspection suppressed, so an agent reads the same
/// table the GUI shows.
#[test]
fn component_table_rows_survive_inspect_false() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let result = crate::backend::call_session(
        &mut session,
        "engine.execute",
        &json!({"command":pcbcraft_engine::part_instances::INSPECT_FIELDS,"inspect":false,"params":{}}),
    )
    .unwrap();
    assert_eq!(result["revision"], json!(session.revision()));
    assert_eq!(result["components"], json!(session.project().unwrap().component_rows()));
    assert_eq!(result["components"][0]["reference"], "R1");
}

/// Annotation previews stay identical with inspection omitted; their distinct session-local
/// tokens authorize only the originating session and apply one edit on either dispatcher.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn annotation_preview_survives_suppressed_inspection_in_live_and_headless_mcp() {
    use crate::{
        Backend, Failure,
        live::{Editor, call_editor},
    };
    use pcbcraft_engine::annotation::PREVIEW;

    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        fn window_commands(&self) -> Vec<Value> {
            Vec::new()
        }
        fn inspect(&self) -> Value {
            Value::Null
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), Failure> {
            Err("not a window command".into())
        }
    }

    let mut editor = OpenEditor(Session::default());
    editor.0.apply("project.new", &json!({})).unwrap();
    editor.0.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":editor.0.revision()})).unwrap();
    editor
        .0
        .apply(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":"symbol-2","reference":"R?","value":"R","expected_revision":editor.0.revision()}))
        .unwrap();
    let snapshot = editor.0.snapshot().unwrap();
    editor.0.open_snapshot(snapshot.clone());
    let mut headless = Headless::with_project(snapshot.clone());
    let revision = headless.call("project.inspect", json!({})).unwrap()["revision"].clone();
    let request = json!({"command":PREVIEW,"params":{},"inspect":false});
    let before = editor.0.inspect();
    let live = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap();
    let report = headless.call("engine.execute", request).unwrap();
    assert_eq!(report["annotation_preview"], live["annotation_preview"]);
    assert_eq!(report["annotation_preview"]["rows"][0]["proposed"], "R1");
    assert_eq!(report["revision"], revision);
    assert_eq!(live["revision"], before["revision"]);
    assert!(report.get("project").is_none());
    assert_eq!(editor.0.inspect(), before);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &editor.0.snapshot().unwrap()));
    let apply = |token: &Value| json!({"command":pcbcraft_engine::annotation::APPLY,"params":{"token":token},"inspect":false});
    let foreign = headless.call("engine.execute", apply(&live["token"])).unwrap_err();
    assert_eq!(foreign.code(), "unavailable");
    assert!(foreign.message().contains("unknown or replaced"));
    let result = call_editor(&mut editor, &json!({"method":"engine.execute","params":apply(&live["token"])})).unwrap();
    assert_eq!(result, json!({"revision":before["revision"].as_u64().unwrap() + 1}));
    assert_eq!(headless.call("engine.execute", apply(&report["token"])).unwrap(), json!({"revision":revision.as_u64().unwrap() + 1}));
    assert_eq!(headless.call("project.inspect", json!({})).unwrap()["project"], editor.0.inspect()["project"]);
}

/// Headless discovery exposes the board rename preview, and inspect:false still returns its row.
#[test]
fn board_reference_rename_preview_retains_its_report_in_headless_mcp() {
    use crate::Backend;
    use pcbcraft_engine::{PLACE_FOOTPRINT, PREVIEW_REFERENCE_RENAME, SET_SYMBOL_FIELDS};

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let project = session.project().unwrap();
    let target = project.board_target().unwrap();
    let symbol = project.symbols()[0].id();
    session.apply(SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"reference":"R5","value":"R","expected_revision":session.revision()})).unwrap();
    session.apply(PLACE_FOOTPRINT, &json!({"board":target.board,"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let snapshot = session.snapshot().unwrap();
    let footprint = snapshot.board_view(target).unwrap().footprint_ids().next().unwrap();
    let mut mcp = Headless::with_project(snapshot);
    let commands = mcp.call("engine.commands", json!({})).unwrap();
    let preview = commands.as_array().unwrap().iter().find(|command| command["id"] == PREVIEW_REFERENCE_RENAME).unwrap();
    assert!(preview["params"]["required"].as_array().unwrap().contains(&json!("board")));
    assert_eq!(preview["params"]["properties"]["board"]["description"], "UUID of the physical board from project inspection");
    let before = mcp.call("project.inspect", json!({})).unwrap();
    let request = json!({"command":PREVIEW_REFERENCE_RENAME,"params":{"board":target.board,"footprint":footprint,"reference":"R50","expected_revision":before["revision"]},"inspect":false});
    let response = mcp.call("engine.execute", request).unwrap();
    let changes = response["back_annotation_preview"]["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["before"], "R5");
    assert_eq!(changes[0]["after"], "R50");
    assert_eq!(mcp.call("project.inspect", json!({})).unwrap(), before);
}

/// The split preview returns the same review data through live and headless dispatch with
/// inspection omitted, and neither path changes the project or its revision.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn split_preview_survives_suppressed_inspection_in_live_and_headless_mcp() {
    use crate::{
        Backend, Failure,
        live::{Editor, call_editor},
    };
    use pcbcraft_engine::sheet_split::PREVIEW;

    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        fn window_commands(&self) -> Vec<Value> {
            Vec::new()
        }
        fn inspect(&self) -> Value {
            Value::Null
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), Failure> {
            Err("not a window command".into())
        }
    }

    let mut editor = OpenEditor(Session::default());
    editor.0.apply("project.new", &json!({})).unwrap();
    for x in [0, 50_800_000] {
        editor.0.apply(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":editor.0.revision()})).unwrap();
    }
    let symbols: Vec<_> = editor.0.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    let (from, to) = (json!({"symbol":symbols[0],"terminal":"2"}), json!({"symbol":symbols[1],"terminal":"1"}));
    editor.0.apply(CONNECT_PINS, &json!({"from":from,"to":to,"expected_revision":editor.0.revision()})).unwrap();
    let snapshot = editor.0.snapshot().unwrap();
    editor.0.open_snapshot(snapshot.clone());
    let mut headless = Headless::with_project(snapshot.clone());
    let revision = headless.call("project.inspect", json!({})).unwrap()["revision"].clone();
    let request = json!({"command":PREVIEW,"params":{"items":{"symbols":[symbols[0]],"wires":[]},"name":"Split"},"inspect":false});
    let before = editor.0.inspect();
    let live = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap();
    let report = headless.call("engine.execute", request).unwrap();
    assert_eq!(report["split_preview"], live["split_preview"]);
    let ports = report["split_preview"]["ports"].as_array().unwrap();
    assert_eq!(ports.len(), 1);
    assert_eq!(ports[0]["inside"], json!([from]));
    assert_eq!(ports[0]["outside"], json!([to]));
    assert_eq!(report["split_preview"]["cut_wires"].as_array().unwrap().len(), 1);
    assert_eq!(report["revision"], revision);
    assert_eq!(live["revision"], before["revision"]);
    assert!(report.get("project").is_none());
    assert_eq!(editor.0.inspect(), before);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &editor.0.snapshot().unwrap()));
}

/// The split runs through MCP as one edit at the previewed revision: the moved symbol is on
/// the new sheet, one undo restores the project, and a repeated sheet name is refused.
#[test]
fn split_sheet_applies_through_mcp_as_one_undo_step() {
    use pcbcraft_engine::sheet_split::{PREVIEW, SPLIT};

    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    for x in [0, 50_800_000] {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    let (from, to) = (json!({"symbol":symbols[0],"terminal":"2"}), json!({"symbol":symbols[1],"terminal":"1"}));
    session.apply(CONNECT_PINS, &json!({"from":from,"to":to,"expected_revision":session.revision()})).unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let items = json!({"symbols":[symbols[0]],"wires":[]});
    let preview = json!({"command":PREVIEW,"params":{"items":items,"name":"Split","expected_revision":revision},"inspect":false});
    let report = crate::backend::call_session(&mut session, "engine.execute", &preview).unwrap();
    assert_eq!(report["split_preview"]["ports"].as_array().unwrap().len(), 1);

    let split = json!({"command":SPLIT,"params":{"items":items,"name":"Split","expected_revision":revision},"inspect":false});
    let done = crate::backend::call_session(&mut session, "engine.execute", &split).unwrap();
    assert_eq!(done["revision"], json!(session.revision()));
    let project = session.project().unwrap();
    let child = project.sheets().find(|sheet| sheet.name == "Split").unwrap().target;
    assert_eq!(project.for_sheet(child).unwrap().symbols().iter().map(|symbol| symbol.id()).collect::<Vec<_>>(), [symbols[0].clone()]);
    assert_eq!(project.for_sheet(child).unwrap().hierarchical_labels().len(), 1);

    let again = json!({"command":PREVIEW,"params":{"sheet":before.sheet_target().id(),"items":{"symbols":[symbols[1]],"wires":[]},"name":"split"},"inspect":false});
    let refused = crate::backend::call_session(&mut session, "engine.execute", &again).unwrap_err();
    assert_eq!(refused.code(), "invalid_params");
    assert!(refused.message().contains("already exists"), "{}", refused.message());
    let stale = crate::backend::call_session(&mut session, "engine.execute", &split).unwrap_err();
    assert_eq!(stale.code(), "stale_revision");

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().sheets().len(), before.sheets().len());
    assert_eq!(session.project().unwrap().symbols().len(), 2);
}

/// Sheet text commands run through MCP like the canvas: inspection shows the note, an edit and
/// a delete are single undo steps, and invalid text comes back as invalid_params.
#[test]
fn sheet_text_commands_are_shared_with_mcp() {
    use pcbcraft_engine::sheet_text::{ADD, DELETE, SET};

    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target().id();
    let place =
        json!({"command":ADD,"params":{"sheet":sheet,"text":"Test point","x_nm":0,"y_nm":0,"expected_revision":session.revision()},"inspect":false});
    crate::backend::call_session(&mut session, "engine.execute", &place).unwrap();
    let text = session.project().unwrap().inspect_schematic()["texts"][0].clone();
    assert_eq!(text["text"], "Test point");
    let id = text["id"].as_str().unwrap().to_owned();
    let edit = json!({"command":SET,"params":{"sheet":sheet,"id":id,"text":"TP1","x_nm":0,"y_nm":0,"rotation":90,"expected_revision":session.revision()},"inspect":false});
    let done = crate::backend::call_session(&mut session, "engine.execute", &edit).unwrap();
    assert_eq!(done["revision"], json!(session.revision()));
    assert_eq!(session.project().unwrap().texts()[0].rotation, 90);
    let empty = json!({"command":SET,"params":{"sheet":sheet,"id":id,"text":" ","x_nm":0,"y_nm":0,"expected_revision":session.revision()}});
    assert_eq!(crate::backend::call_session(&mut session, "engine.execute", &empty).unwrap_err().code(), "invalid_params");
    let delete = json!({"command":DELETE,"params":{"sheet":sheet,"id":id,"expected_revision":session.revision()},"inspect":false});
    crate::backend::call_session(&mut session, "engine.execute", &delete).unwrap();
    assert!(session.project().unwrap().texts().is_empty());
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().texts()[0].text, "TP1");
}

/// The merge preview survives suppressed inspection through MCP without mutating, and
/// `schematic.merge_sheet` folds the child sheet back into its parent as one undo step.
#[test]
fn merge_preview_and_apply_through_mcp_as_one_undo_step() {
    use pcbcraft_engine::sheet_split::{MERGE, PREVIEW_MERGE, SPLIT};

    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    for x in [0, 50_800_000] {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    let (from, to) = (json!({"symbol":symbols[0],"terminal":"2"}), json!({"symbol":symbols[1],"terminal":"1"}));
    session.apply(CONNECT_PINS, &json!({"from":from,"to":to,"expected_revision":session.revision()})).unwrap();
    let main = session.project().unwrap().sheet_target();
    let items = json!({"symbols":[symbols[0]],"wires":[]});
    let split = json!({"command":SPLIT,"params":{"items":items,"name":"Split","expected_revision":session.revision()},"inspect":false});
    crate::backend::call_session(&mut session, "engine.execute", &split).unwrap();
    let child = session.project().unwrap().sheets().find(|sheet| sheet.name == "Split").unwrap().target;

    let before_merge = session.snapshot().unwrap();
    let revision = session.revision();
    let preview = json!({"command":PREVIEW_MERGE,"params":{"sheet":child.id(),"expected_revision":revision},"inspect":false});
    let report = crate::backend::call_session(&mut session, "engine.execute", &preview).unwrap();
    assert_eq!(report["revision"], json!(revision));
    assert!(report.get("project").is_none());
    assert_eq!(report["merge_preview"]["can_merge"], json!(true));
    assert_eq!(report["merge_preview"]["parent_sheet"], json!(main.id()));
    assert_eq!(report["merge_preview"]["removed_ports"].as_array().map(Vec::len), Some(1));
    assert!(std::sync::Arc::ptr_eq(&before_merge, &session.snapshot().unwrap()));

    let merge = json!({"command":MERGE,"params":{"sheet":child.id(),"expected_revision":revision},"inspect":false});
    let done = crate::backend::call_session(&mut session, "engine.execute", &merge).unwrap();
    assert_eq!(done["revision"], json!(session.revision()));
    assert_eq!(session.project().unwrap().sheets().len(), 1);
    assert_eq!(session.project().unwrap().symbols().len(), 2);

    let root_refused = json!({"command":PREVIEW_MERGE,"params":{"sheet":main.id()},"inspect":false});
    let refused = crate::backend::call_session(&mut session, "engine.execute", &root_refused).unwrap_err();
    assert_eq!(refused.code(), "invalid_params");

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().sheets().len(), 2);
}
/// Shared MCP dispatch preserves focused query data with inspect:false and uses the same edit.
#[test]
fn no_connect_commands_and_focused_check_are_shared_with_mcp() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let p = s.snapshot().unwrap();
    let target = p.no_connect_target(p.symbols()[0].terminals()[0]).unwrap();
    let revision = s.revision();
    crate::backend::call_session(
        &mut s,
        "engine.execute",
        &json!({"command":pcbcraft_engine::no_connect::SET,"params":{"target":target,"marked":true,"expected_revision":revision},"inspect":false}),
    )
    .unwrap();
    let revision = s.revision();
    let before = s.snapshot().unwrap();
    let report =
        crate::backend::call_session(&mut s, "engine.execute", &json!({"command":pcbcraft_engine::no_connect::CHECK,"params":{},"inspect":false}))
            .unwrap();
    assert_eq!(report["revision"], revision);
    assert_eq!(report["no_connect_check"]["markers"].as_array().unwrap().len(), 1);
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// MCP runs and reads the one session ERC report with inspect:false: the run equals the engine's,
/// a read returns it without rerunning, the no-connect rule result is the focused check's, and
/// an MCP edit makes the report stale without findings.
#[test]
fn erc_run_and_report_are_shared_with_mcp() {
    use pcbcraft_engine::{erc, no_connect};
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let call = |s: &mut Session, command: &str| {
        crate::backend::call_session(s, "engine.execute", &json!({"command":command,"params":{},"inspect":false})).unwrap()
    };
    assert_eq!(call(&mut s, erc::REPORT)["status"], "not_run");
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let ran = call(&mut s, erc::RUN);
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let (report, _) = s.erc_report().unwrap();
    assert_eq!(ran, json!({"revision":revision,"status":"current","erc_report":serde_json::to_value(&*report).unwrap()}));
    assert_eq!(ran["erc_report"], serde_json::to_value(erc::run(s.project().unwrap(), revision)).unwrap());
    assert_eq!(call(&mut s, erc::REPORT), ran);
    assert!(std::sync::Arc::ptr_eq(&report, &s.erc_report().unwrap().0));
    assert_eq!(ran["erc_report"]["rules"][0]["rule"], "no_connect");
    assert_eq!(ran["erc_report"]["rules"][0]["result"]["no_connect_check"], call(&mut s, no_connect::CHECK)["no_connect_check"]);
    assert_eq!(ran["erc_report"]["rules"][1]["rule"], "bus");
    assert_eq!(ran["erc_report"]["rules"][2]["rule"], "hierarchy_pairing");
    assert_eq!(ran["erc_report"]["rules"][2]["total_findings"], 0);
    assert_eq!(ran["erc_report"]["rules"][5]["rule"], "pin_conflict");
    assert_eq!(ran["erc_report"]["rules"][6]["rule"], "voltage_rating");
    assert_eq!(ran["erc_report"]["rules"][7]["rule"], "capacitor_polarity");
    crate::backend::call_session(&mut s, "engine.execute", &json!({"command":"project.rename","params":{"name":"Changed"},"inspect":false})).unwrap();
    assert_eq!(
        call(&mut s, erc::REPORT),
        json!({
            "revision": s.revision(),
            "status": "stale",
            "report_revision": revision,
            "strict": false,
            "severities": {"lone_global_label": "ignore"},
            "rerun": erc::RUN,
            "rerun_params": {"strict": false, "severities": {"lone_global_label": "ignore"}},
        })
    );
}

/// Hierarchy pairing findings are returned through the shared `schematic.run_erc` and
/// `schematic.erc_report` MCP commands without editing the project.
#[test]
fn erc_commands_report_hierarchy_pairing_findings_through_mcp() {
    use pcbcraft_engine::{
        erc,
        hierarchy::{ADD_LABEL, CREATE_CHILD, REMOVE_SHEET},
    };
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    s.apply(CREATE_CHILD, &json!({"sheet": main.id(), "name": "Power", "x_nm": 10_160_000, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Power").unwrap().target;
    s.apply(ADD_LABEL, &json!({"sheet": child.id(), "name": "EN", "direction": "input", "x_nm": 0, "y_nm": 0, "expected_revision": s.revision()}))
        .unwrap();
    let block = s.project().unwrap().sheet_symbols()[0].id;
    s.apply(REMOVE_SHEET, &json!({"sheet": main.id(), "id": format!("sheet-symbol-{block}"), "expected_revision": s.revision()})).unwrap();

    let call = |s: &mut Session, command: &str| {
        crate::backend::call_session(s, "engine.execute", &json!({"command": command, "params": {}, "inspect": false})).unwrap()
    };
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let ran = call(&mut s, erc::RUN);
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(call(&mut s, erc::REPORT), ran);
    assert_eq!(ran["erc_report"]["rules"][2]["rule"], "hierarchy_pairing");
    assert_eq!(ran["erc_report"]["rules"][2]["title"], "Unmatched hierarchical labels");
    assert_eq!(ran["erc_report"]["rules"][2]["total_findings"], 1);
    let finding = &ran["erc_report"]["rules"][2]["result"]["hierarchy_pairing"]["findings"][0];
    assert_eq!(finding["rule"], erc::hierarchy_pairing::UNMATCHED_HIERARCHICAL_LABEL);
    assert_eq!(finding["severity"], "error");
    assert_eq!(finding["name"], "EN");
    assert_eq!(finding["child"]["sheet"]["path"], "Power");
    assert!(finding.get("parent").is_none());
}

/// Multiple-net-names findings (`SDA` wired to `I2C_DATA`) are returned through `schematic.run_erc`
/// and `schematic.erc_report` with both names, both anchor positions, resolved display name
/// `I2C_DATA`, and `resolution: "bytewise_smallest_name"`, without editing the project.
#[test]
fn erc_commands_report_multiple_net_names_resolution_through_mcp() {
    use pcbcraft_engine::{CONNECT_PINS, PLACE_SYMBOL, erc, net_labels};

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": false})).unwrap();
    for x_nm in [0, 20 * 1_270_000] {
        s.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": x_nm, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    }
    let symbols = s.project().unwrap().symbols();
    let (left, right) = (symbols[0].id(), symbols[1].id());
    let (left_at, right_at) = (symbols[0].pins()[1], symbols[1].pins()[0]);
    s.apply(
        CONNECT_PINS,
        &json!({"from": {"symbol": left, "terminal": "2"}, "to": {"symbol": right, "terminal": "1"}, "expected_revision": s.revision()}),
    )
    .unwrap();
    for (name, at) in [("SDA", left_at), ("I2C_DATA", right_at)] {
        s.apply(net_labels::ADD, &json!({"name": name, "style": "local", "x_nm": at.x_nm, "y_nm": at.y_nm, "expected_revision": s.revision()}))
            .unwrap();
    }

    let call = |s: &mut Session, command: &str| {
        crate::backend::call_session(s, "engine.execute", &json!({"command": command, "params": {}, "inspect": false})).unwrap()
    };
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let ran = call(&mut s, erc::RUN);
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(call(&mut s, erc::REPORT), ran);
    let rule = ran["erc_report"]["rules"].as_array().unwrap().iter().find(|entry| entry["rule"] == "multiple_net_names").unwrap();
    assert_eq!(rule["total_findings"], 1);
    let finding = &rule["result"]["multiple_net_names_check"]["findings"][0];
    assert_eq!(finding["severity"], "warning");
    assert_eq!(finding["net_name"], "I2C_DATA");
    assert_eq!(finding["resolution"], "bytewise_smallest_name");
    assert_eq!(finding["names"], json!(["I2C_DATA", "SDA"]));
    let anchors = finding["anchors"].as_array().unwrap();
    assert_eq!(anchors.len(), 2);
    assert_eq!(anchors[0]["name"], "I2C_DATA");
    assert_eq!(anchors[0]["at"], json!({"x_nm": right_at.x_nm, "y_nm": right_at.y_nm}));
    assert_eq!(anchors[1]["name"], "SDA");
    assert_eq!(anchors[1]["at"], json!({"x_nm": left_at.x_nm, "y_nm": left_at.y_nm}));
}

/// `schematic.power_tree` returns deterministic byte-identical JSON through MCP matching
/// `Project::power_tree`, without mutating authored state or undo history.
#[test]
fn power_tree_command_returns_deterministic_read_only_json_through_mcp() {
    use pcbcraft_engine::{
        CONNECT_PINS,
        authoring::{Item, Kind, Primitive, publishing::new_library},
        erc::power_tree,
        library::{
            parts::{Package, Reference},
            sources,
        },
        net_labels, nets,
        part_authoring::Record as Draft,
        part_instances::PLACE_PART,
        schematic::{ElectricalType, Point},
    };
    use std::collections::BTreeMap;

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": false})).unwrap();
    let lib = "mcp-power-tree";
    let mut docs = sources::Documents::from([("library.json".into(), new_library(lib, "MCP power tree", "MIT OR Apache-2.0").unwrap())]);
    let mut fp = Item::new(Kind::Footprint).unwrap();
    fp.id = "fp".into();
    if let Some(Primitive::Pad { mut pad }) = fp.objects.get(&2).cloned() {
        pad.number = "3".into();
        pad.center = Point { x_nm: 1_500_000, y_nm: 0 };
        fp.objects.insert(3, Primitive::Pad { pad });
    }
    let prep = s.execute(sources::PREPARE_PUBLICATION, &json!({"item": fp, "documents": &docs})).unwrap();
    docs.extend(serde_json::from_value::<sources::Documents>(prep["documents"].clone()).unwrap());

    type McpPinSpec<'a> = (&'a str, &'a str, ElectricalType, Option<(&'a str, &'a str)>);
    let register = |s: &mut Session, docs: &mut sources::Documents, id: &str, pins: &[McpPinSpec<'_>]| {
        let mut sym = Item::new(Kind::Symbol).unwrap();
        sym.id = id.into();
        sym.name = id.into();
        sym.objects.clear();
        for (idx, (num, name, et, _)) in pins.iter().enumerate() {
            sym.objects.insert(
                (idx + 1) as u64,
                Primitive::Pin {
                    number: (*num).into(),
                    name: Some((*name).into()),
                    electrical_type: *et,
                    alternates: Vec::new(),
                    at: Point { x_nm: 0, y_nm: (idx as i64) * 2_540_000 },
                    appearance: None,
                },
            );
        }
        let prep = s.execute(sources::PREPARE_PUBLICATION, &json!({"item": sym, "documents": &*docs})).unwrap();
        docs.extend(serde_json::from_value::<sources::Documents>(prep["documents"].clone()).unwrap());
        s.execute(sources::LOAD, &json!({"source": lib, "documents": &*docs})).unwrap();
        let mut draft = Draft::new_part(Reference { library: lib.into(), id: id.into(), revision: 1 }).unwrap();
        let Draft::Part(part) = &mut draft else { panic!("expected generic part draft") };
        part.id = id.into();
        part.name = id.into();
        let mut mapping = BTreeMap::new();
        let mut mapped_pads = std::collections::BTreeSet::new();
        for (idx, (num, _, _, range)) in pins.iter().enumerate() {
            if let Some((min, max)) = range {
                part.set_supply_range(num, min, max).unwrap();
            }
            let pad = (idx + 1).to_string();
            mapped_pads.insert(pad.clone());
            mapping.insert((*num).into(), vec![pad]);
        }
        let unconnected_pads = ["1", "2", "3"].into_iter().filter(|pad| !mapped_pads.contains(*pad)).map(str::to_owned).collect();
        part.packages.insert(
            "pkg".into(),
            Package {
                model: None,
                name: "Pkg".into(),
                footprint: Reference { library: lib.into(), id: "fp".into(), revision: 1 },
                mapping,
                unconnected_pads,
            },
        );
        let prep = s.execute(sources::PREPARE_PART_PUBLICATION, &json!({"record": draft, "documents": &*docs})).unwrap();
        docs.extend(serde_json::from_value::<sources::Documents>(prep["documents"].clone()).unwrap());
        s.execute(sources::LOAD, &json!({"source": lib, "documents": &*docs})).unwrap();
    };

    register(&mut s, &mut docs, "src", &[("1", "OUT", ElectricalType::PowerOut, None)]);
    register(&mut s, &mut docs, "buck", &[("1", "IN", ElectricalType::PowerIn, Some(("6 V", "36 V"))), ("2", "OUT", ElectricalType::PowerOut, None)]);
    register(&mut s, &mut docs, "ld", &[("1", "IN", ElectricalType::PowerIn, Some(("4.5 V", "5.5 V")))]);

    let sheet = s.project().unwrap().sheet_target();
    let place = |s: &mut Session, id: &str, x_nm: i64| -> String {
        let resolved = s.execute(sources::RESOLVE_PART, &json!({"library": lib, "definition": id, "definition_revision": 1})).unwrap();
        let rev = s.revision();
        s.apply(
            PLACE_PART,
            &json!({"library": lib, "definition": id, "definition_revision": 1, "definition_digest": resolved["digest"], "sheet": sheet.id(), "x_nm": x_nm, "y_nm": 0, "expected_revision": rev}),
        )
        .unwrap();
        s.project().unwrap().symbols().last().unwrap().id()
    };
    let j1 = place(&mut s, "src", 0);
    let u1 = place(&mut s, "buck", 25_400_000);
    let u2 = place(&mut s, "ld", 50_800_000);
    let rev = s.revision();
    s.apply(
        CONNECT_PINS,
        &json!({"sheet": sheet.id(), "from": {"symbol": j1, "terminal": "1"}, "to": {"symbol": u1, "terminal": "1"}, "expected_revision": rev}),
    )
    .unwrap();
    let rev = s.revision();
    s.apply(
        CONNECT_PINS,
        &json!({"sheet": sheet.id(), "from": {"symbol": u1, "terminal": "2"}, "to": {"symbol": u2, "terminal": "1"}, "expected_revision": rev}),
    )
    .unwrap();

    for (sym_id, pin, label, volts) in [(&j1, "1", "+24V", "24"), (&u1, "2", "+5V", "5")] {
        let pt = {
            let p = s.project().unwrap();
            let sym = p.symbols().iter().find(|sym| sym.id() == *sym_id).unwrap();
            sym.pins()[sym.definition.pin_index(pin).unwrap()]
        };
        let rev = s.revision();
        s.apply(
            net_labels::ADD,
            &json!({"sheet": sheet.id(), "name": label, "style": "global", "x_nm": pt.x_nm, "y_nm": pt.y_nm, "expected_revision": rev}),
        )
        .unwrap();
        let rev = s.revision();
        s.apply(nets::PROMOTE, &json!({"sheet": sheet.id(), "anchor": {"symbol": sym_id, "terminal": pin}, "expected_revision": rev})).unwrap();
        let (project_id, scope, net_id) = {
            let p = s.project().unwrap();
            let tree = p.power_tree(s.revision()).unwrap();
            let rail = tree.rails.iter().find(|r| r.name == label).unwrap();
            (p.id(), p.net_scope(), rail.net_id.unwrap())
        };
        let rev = s.revision();
        s.apply(
            nets::intent::SET,
            &json!({
                "version": 1,
                "target": {"kind": "net", "address": {"project": project_id, "scope": scope, "net": net_id}},
                "intent": {"working_voltage": {"magnitude": {"value": volts, "unit": "V"}, "basis": "dc", "reference": {"kind": "earth"}}},
                "expected_revision": rev
            }),
        )
        .unwrap();
    }

    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let call = |s: &mut Session| {
        crate::backend::call_session(s, "engine.execute", &json!({"command": power_tree::POWER_TREE, "params": {}, "inspect": false})).unwrap()
    };
    let first = call(&mut s);
    let second = call(&mut s);
    assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let direct = s.project().unwrap().power_tree(revision).unwrap();
    assert_eq!(first["power_tree"], serde_json::to_value(direct).unwrap());
    assert_eq!(
        first["power_tree"]["summary"],
        json!({
            "rails": 2,
            "converters": 1,
            "loads": 1,
            "sources": 1,
            "reference_nets": 0,
            "unresolved": 0,
            "voltage_warnings": 0
        })
    );
}

/// Replacing the open project over MCP via `project.new` or `project.import_kicad_schematic`
/// discards the previous project's ERC report so `schematic.erc_report` returns `not_run`.
#[test]
fn mcp_project_replacement_discards_previous_erc_report() {
    use pcbcraft_engine::{erc, kicad_import};
    const MINIMAL_KICAD_SCH: &str = r#"(kicad_sch (version 20231120) (uuid "aaaaaaaa-0000-4000-8000-000000000000") (lib_symbols))"#;
    let mut s = Session::default();
    let exec = |s: &mut Session, command: &str, params: Value| {
        crate::backend::call_session(s, "engine.execute", &json!({"command":command,"params":params,"inspect":false})).unwrap()
    };

    exec(&mut s, "project.new", json!({"name":"First"}));
    assert_eq!(exec(&mut s, erc::RUN, json!({}))["status"], "current");

    exec(&mut s, "project.new", json!({"name":"Second"}));
    assert_eq!(exec(&mut s, erc::REPORT, json!({})), json!({"revision":s.revision(),"status":"not_run","rerun":erc::RUN}));

    assert_eq!(exec(&mut s, erc::RUN, json!({}))["status"], "current");

    exec(&mut s, kicad_import::IMPORT, json!({"name":"Imported","text":MINIMAL_KICAD_SCH}));
    assert_eq!(exec(&mut s, erc::REPORT, json!({})), json!({"revision":s.revision(),"status":"not_run","rerun":erc::RUN}));
}

/// MCP keeps case-folded names distinct from exact local/global matches on different sheets.
#[test]
fn erc_label_name_findings_are_visible_without_mcp_inspection() {
    use pcbcraft_engine::{erc, net_labels, schematic::GRID_NM, sheets::CREATE_SHEET};
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(CREATE_SHEET, &json!({"name":"Second","expected_revision":s.revision()})).unwrap();
    let sheets = s.project().unwrap().sheets().map(|sheet| sheet.target.id()).collect::<Vec<_>>();
    for (sheet, name, style, x) in [(sheets[0], "É/N", "local", 0), (sheets[1], "é/n", "global", 0), (sheets[1], "É/N", "global", 10 * GRID_NM)] {
        s.apply(net_labels::ADD, &json!({"sheet":sheet,"name":name,"style":style,"x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let inspected = s.inspect();
    let call = |s: &mut Session, command: &str| {
        crate::backend::call_session(s, "engine.execute", &json!({"command":command,"params":{},"inspect":false})).unwrap()
    };
    let ran = call(&mut s, erc::RUN);
    let rule = ran["erc_report"]["rules"].as_array().unwrap().iter().find(|entry| entry["rule"] == "label_names").unwrap();
    let report = &rule["result"]["label_names"];
    assert_eq!(report["total_findings"], 2);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    assert_eq!(findings[0]["key"], "case_only_names/%C3%A9%2Fn");
    assert_eq!(findings[0]["total_names"], 2);
    assert_eq!(findings[1]["key"], "local_global_same_name/%C3%89%2FN");
    assert_eq!(findings[1]["total_names"], 1);
    let placements = &findings[1]["names"][0]["placements"];
    assert_eq!(placements[0]["source"], "local");
    assert_eq!(placements[1]["source"], "global");
    assert_ne!(placements[0]["sheet"], placements[1]["sheet"]);
    assert_eq!(call(&mut s, erc::REPORT), ran);
    assert_eq!(call(&mut s, erc::RUN), ran);
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    assert_eq!(s.inspect(), inspected, "no undo step or other session-visible change");
}

/// MCP can raise lone global label severity without inspection, then read the same report;
/// the shared engine rejects an array instead of the advertised severity object.
#[test]
fn erc_lone_global_label_severity_is_shared_with_mcp() {
    use pcbcraft_engine::{erc, net_labels};
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let sheet = s.project().unwrap().sheet_target().id();
    s.apply(net_labels::ADD, &json!({"sheet":sheet,"name":"SPARE","style":"global","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    let inspected = s.inspect();
    let call = |s: &mut Session, command, params| {
        crate::backend::call_session(s, "engine.execute", &json!({"command":command,"params":params,"inspect":false}))
    };
    let ran = call(&mut s, erc::RUN, json!({"severities":{"lone_global_label":"warning"}})).unwrap();
    let rule = ran["erc_report"]["rules"].as_array().unwrap().iter().find(|entry| entry["rule"] == "label_names").unwrap();
    let level = &rule["result"]["label_names"]["findings"][0];
    assert_eq!(level["key"], "lone_global_label/SPARE");
    assert_eq!(level["severity"], "warning");
    assert_eq!(call(&mut s, erc::REPORT, json!({})).unwrap(), ran);
    let refused = call(&mut s, erc::RUN, json!({"severities":["warning"]})).unwrap_err();
    assert!(refused.message().contains("`severities` must map lone_global_label to ignore, warning or error"));
    assert_eq!(call(&mut s, erc::REPORT, json!({})).unwrap(), ran);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    assert_eq!(s.inspect(), inspected, "MCP has not added an Undo step");
}

/// The same public command accepts wire-end identity and returns termination findings even
/// when callers omit the general inspection payload. No private GUI-only edit is involved.
#[test]
fn no_connect_wire_end_commands_are_shared_with_mcp() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(
        pcbcraft_engine::DRAW_WIRE,
        &json!({"from":{"x_nm":0,"y_nm":0},"to":{"x_nm":25_400_000,"y_nm":0},"bends":[],"expected_revision":s.revision()}),
    )
    .unwrap();
    let target = s.project().unwrap().wire_end_targets().next().unwrap().0;
    let revision = s.revision();
    crate::backend::call_session(
        &mut s,
        "engine.execute",
        &json!({"command":pcbcraft_engine::no_connect::SET,"params":{"target":target,"marked":true,"expected_revision":revision},"inspect":false}),
    )
    .unwrap();
    let report =
        crate::backend::call_session(&mut s, "engine.execute", &json!({"command":pcbcraft_engine::no_connect::CHECK,"params":{},"inspect":false}))
            .unwrap();
    assert_eq!(report["no_connect_check"]["wire_markers"].as_array().unwrap().len(), 1);
    assert_eq!(report["no_connect_check"]["wire_findings"].as_array().unwrap().len(), 1, "the other open end remains unmarked");
    let inspected = s.inspect();
    assert!(
        inspected["project"]["schematic"]["junctions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|end| end["id"] == target.junction && end["no_connect"] == true)
    );
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let rejected = crate::backend::call_session(
        &mut s,
        "engine.execute",
        &json!({"command":pcbcraft_engine::DRAW_WIRE,
        "params":{"from":{"junction":target.junction},"to":{"x_nm":-25_400_000,"y_nm":0},"bends":[],"expected_revision":revision},"inspect":false}),
    );
    assert!(rejected.unwrap_err().message().contains(pcbcraft_engine::no_connect::WIRE_BLOCKED));
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    crate::backend::call_session(
        &mut s,
        "engine.execute",
        &json!({"command":pcbcraft_engine::DELETE_ITEMS,
        "params":{"items":{"symbols":[],"wires":[],"no_connects":[target]},"expected_revision":revision},"inspect":false}),
    )
    .unwrap();
    assert_eq!(s.project().unwrap().check_no_connects(s.revision()).total_markers, 0);
    assert_eq!(s.project().unwrap().wires(), before.wires());
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().check_no_connects(s.revision()).total_markers, 1);
}

fn server() -> Server {
    Server::new(Box::new(Headless::default()))
}

/// Headless model import preparation returns its record and asset identity with inspection
/// disabled, leaves the project unchanged and never echoes the STEP bytes.
#[test]
fn model_import_preparation_mcp_returns_the_record_and_asset_identity() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let mut s = server();
    let initial = body(&call(&mut s, "execute", json!({"command":"project.new","params":{}})));
    let manifest = pcbcraft_engine::authoring::publishing::new_library("workshop", "Workshop", "MIT").unwrap();
    let step = include_bytes!("../../geometry/tests/fixtures/step/box.step");
    let metadata = json!({"id":"box","name":"Box","license":"CC0-1.0","redistribution":"allowed","source":{"kind":"original","reference":"pcbcraft","locator":"tests"}});
    let params = json!({"documents":{"library.json":manifest},"metadata":metadata,"step_base64":STANDARD.encode(step)});
    let result = body(&call(&mut s, "execute", json!({"command":"library.prepare_model_import","params":params,"inspect":false})));
    assert_eq!(result["address"], json!({"library":"workshop","id":"box","revision":1}));
    assert_eq!(result["asset"]["size_bytes"], step.len());
    assert_eq!(result["saved"], false);
    assert!(result["documents"]["models/box-r1.json"].is_string(), "{result}");
    assert_eq!(result["inspection"]["solid_count"], 1, "{result}");
    assert_eq!(result["inspection"]["length_units"][0]["name"], "millimetre");
    assert_eq!(result["inspection"]["bounding_box"]["min_nm"], json!({"x_nm":-5_000_000,"y_nm":2_500_000,"z_nm":0}));
    assert!(result.get("step_base64").is_none());
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), initial);
}

/// Native publication preparation returns transported documents even with inspection disabled;
/// it never accepts a filesystem destination or reports a successful durable save.
#[test]
fn publication_preparation_mcp_returns_documents_without_paths_or_project_changes() {
    let mut s = server();
    let item = pcbcraft_engine::authoring::Item::new(pcbcraft_engine::authoring::Kind::Symbol).unwrap();
    let manifest = pcbcraft_engine::authoring::publishing::new_library("workshop", "Workshop", &item.license).unwrap();
    let initial = body(&call(&mut s, "execute", json!({"command":"project.new","params":{}})));
    let params = json!({"item":item,"documents":{"library.json":manifest}});
    let result = body(&call(&mut s, "execute", json!({"command":"library.prepare_publication","params":params,"inspect":false})));
    assert_eq!(result["saved"], false);
    assert_eq!(result["address"]["library"], "workshop");
    assert_eq!(result["documents"].as_object().unwrap().len(), 1);
    let mut copy_params = params.clone();
    copy_params["copy"] = json!(true);
    let copied = body(&call(&mut s, "execute", json!({"command":"library.prepare_publication","params":copy_params,"inspect":false})));
    assert_eq!(copied["copy"], true);
    assert_ne!(copied["address"]["id"], result["address"]["id"]);
    let part = pcbcraft_engine::part_authoring::Record::new_part(pcbcraft_engine::library::parts::Reference {
        library: "basic-components".into(),
        id: "connector".into(),
        revision: 4,
    })
    .unwrap();
    let prepared = body(&call(
        &mut s,
        "execute",
        json!({"command":"library.prepare_part_publication","params":{"record":part,"documents":{"library.json":params["documents"]["library.json"]}},"inspect":false}),
    ));
    assert_eq!(prepared["saved"], false);
    assert!(prepared["documents"].as_object().unwrap().keys().all(|path| path.starts_with("parts/")));

    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), initial);
    let mut invalid = params;
    invalid["path"] = json!("/tmp/forbidden-destination");
    assert_eq!(call(&mut s, "execute", json!({"command":"library.prepare_publication","params":invalid}))["isError"], true);
}

fn rpc(server: &mut Server, method: &str, params: Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
    let reply = server.handle_line(&line).unwrap();
    serde_json::from_str(&reply).unwrap()
}

fn call(server: &mut Server, name: &str, arguments: Value) -> Value {
    rpc(server, "tools/call", json!({"name": name, "arguments": arguments}))["result"].clone()
}

fn body(result: &Value) -> Value {
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

/// The tool preserves the blocking DRC report, rejects stale/unknown tickets, and never
/// lets malformed requests consume an existing job.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn design_check_job_completes_and_refuses_stale_or_invalid_requests() {
    let mut s = server();
    let tool = crate::design_check::METHOD;
    let created = body(&call(&mut s, "execute", json!({"command":"project.new","params":{"create_board":true}})));
    let setup = body(&call(
        &mut s,
        "execute",
        json!({"command":pcbcraft_engine::INITIALIZE_BOARD_SETUP,"params":{"copper_layers":2,"expected_revision":created["revision"]}}),
    ));
    let via = call(
        &mut s,
        "execute",
        json!({"command":pcbcraft_engine::ADD_VIA,"params":{"board":created["project"]["boards"][0]["id"],"expected_revision":setup["revision"],
            "at":{"x_nm":10_000_000,"y_nm":10_000_000},"via_diameter_nm":600_000,"via_drill_nm":450_000}}),
    );
    assert_ne!(via["isError"], true, "{via}");
    let blocking = body(&call(&mut s, "execute", json!({"command":pcbcraft_engine::CHECK_DESIGN})));
    let rows = blocking["design_check"]["violations"].as_array().unwrap();
    let ring = rows.iter().find(|row| row["kind"] == "annular_ring").unwrap();
    assert_eq!(ring["rule_id"], "min_annular_ring_nm");
    assert_eq!(ring["rule_source"], "sources");
    assert_eq!(ring["measure"], json!({"value":75_000,"limit":100_000}));
    let outline = rows.iter().find(|row| row["kind"] == "no_outline").unwrap();
    assert_eq!(outline["rule_id"], "outline_presence");
    assert_eq!(outline["rule_source"], "implicit");
    assert!(outline.get("measure").is_none());
    let start = json!({"action":"start"});
    let active = body(&call(&mut s, tool, start.clone()));
    let ticket = &active["job"];
    let code = |reply: Value| reply["structuredContent"]["error"]["code"].clone();
    assert_eq!(code(call(&mut s, tool, start.clone())), "busy");
    for bad in [json!({"action":"poll","job":"not a ticket"}), json!({"action":"poll","job":ticket,"params":{}}), json!({"action":"odd"})] {
        assert_eq!(code(call(&mut s, tool, bad)), "invalid_params");
    }
    let mut result = active.clone();
    let poll = json!({"action":"poll","job":ticket});
    for _ in 0..32 {
        result = body(&call(&mut s, tool, poll.clone()));
        if result["state"] == "completed" {
            break;
        }
    }
    assert_eq!(result, json!({"state":"completed","revision":blocking["revision"],"design_check":blocking["design_check"]}));
    assert_eq!(code(call(&mut s, tool, poll)), "not_found");
    let second = body(&call(&mut s, tool, start));
    let revision = blocking["revision"].as_u64().unwrap();
    call(&mut s, "execute", json!({"command":pcbcraft_engine::PLACE_RESISTOR,"params":{"x_nm":0,"y_nm":0,"expected_revision":revision}}));
    let stale = call(&mut s, tool, json!({"action":"poll","job":second["job"]}));
    assert_eq!(stale["structuredContent"]["error"]["details"]["current_revision"], revision + 1);
    assert_eq!(code(stale), "stale_revision");
}

#[cfg(not(target_arch = "wasm32"))]
fn assert_supported_job_schema(schema: &Value) {
    let object = schema.as_object().expect("schema must be an object");
    for (keyword, rule) in object {
        match keyword.as_str() {
            "type" => assert!(matches!(rule.as_str(), Some("object" | "string")), "unsupported schema type {rule}"),
            "const" => assert!(rule.is_string(), "expected string const, got {rule}"),
            "enum" => {
                let items = rule.as_array().expect("enum must be an array");
                assert!(!items.is_empty() && items.iter().all(Value::is_string), "expected string enum, got {rule}");
            }
            "required" => {
                let keys = rule.as_array().expect("required must be an array");
                assert!(keys.iter().all(Value::is_string), "expected string required list, got {rule}");
            }
            "minLength" | "maxLength" => {
                assert!(rule.as_u64().is_some(), "numeric length bound required for {keyword}");
            }
            "additionalProperties" => assert_eq!(rule.as_bool(), Some(false)),
            "pattern" => assert_eq!(rule.as_str(), Some("^[0-9a-fA-F]{64}$")),
            "properties" => {
                for child in rule.as_object().expect("properties must be an object").values() {
                    assert_supported_job_schema(child);
                }
            }
            "oneOf" => {
                for branch in rule.as_array().expect("oneOf must be an array") {
                    assert_supported_job_schema(branch);
                }
            }
            other => panic!("unsupported schema keyword {other}"),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn job_schema_accepts(schema: &Value, value: &Value) -> bool {
    let object = schema.as_object().expect("schema must be an object");
    for (keyword, rule) in object {
        let ok = match keyword.as_str() {
            "type" => match rule.as_str().expect("type must be a string") {
                "object" => value.is_object(),
                "string" => value.is_string(),
                other => panic!("unsupported schema type {other}"),
            },
            "const" => value == rule,
            "enum" => rule.as_array().expect("enum must be an array").iter().any(|item| item == value),
            "minLength" => {
                let limit = usize::try_from(rule.as_u64().unwrap()).unwrap();
                value.as_str().is_none_or(|text| text.chars().count() >= limit)
            }
            "maxLength" => {
                let limit = usize::try_from(rule.as_u64().unwrap()).unwrap();
                value.as_str().is_none_or(|text| text.chars().count() <= limit)
            }
            "pattern" => value.as_str().is_none_or(|text| text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())),
            "required" => value
                .as_object()
                .is_none_or(|map| rule.as_array().expect("required must be an array").iter().all(|key| map.contains_key(key.as_str().unwrap()))),
            "properties" => value.as_object().is_none_or(|map| {
                rule.as_object()
                    .expect("properties must be an object")
                    .iter()
                    .all(|(key, prop)| map.get(key).is_none_or(|child| job_schema_accepts(prop, child)))
            }),
            "additionalProperties" => value.as_object().is_none_or(|map| {
                let props = object.get("properties").and_then(Value::as_object);
                map.keys().all(|key| props.is_some_and(|props| props.contains_key(key)))
            }),
            "oneOf" => {
                let branches = rule.as_array().expect("oneOf must be an array");
                branches.iter().filter(|branch| job_schema_accepts(branch, value)).count() == 1
            }
            other => panic!("unsupported schema keyword {other}"),
        };
        if !ok {
            return false;
        }
    }
    true
}

/// The advertised `design_check_job` inputSchema at `tools/list` agrees with `Request::parse`
/// and real MCP dispatch on valid and malformed shapes, without disturbing an occupied ticket.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn design_check_job_schema_agrees_with_runtime_validation() {
    let mut s = server();
    let tool = crate::design_check::METHOD;
    let listed = rpc(&mut s, "tools/list", json!({}));
    let definition = listed["result"]["tools"].as_array().unwrap().iter().find(|entry| entry["name"] == tool).expect("design_check_job listed");
    let schema = &definition["inputSchema"];
    assert_supported_job_schema(schema);

    call(&mut s, "execute", json!({"command":"project.new","params":{"create_board":true}}));
    let before = body(&call(&mut s, "inspect_project", json!({})));
    let blocking = body(&call(&mut s, "execute", json!({"command":pcbcraft_engine::CHECK_DESIGN})));

    let other_hex = "0123456789abcdef".repeat(4);
    let upper_hex = "0123456789ABCDEF".repeat(4);
    let valid_start = json!({"action":"start","params":{}});
    let valid_start_with_board = json!({"action":"start","params":{"board":"00000000-0000-0000-0000-000000000001"}});
    for start_case in [json!({"action":"start"}), valid_start.clone(), valid_start_with_board] {
        assert!(job_schema_accepts(schema, &start_case), "schema should accept {start_case}");
        assert!(crate::design_check::Request::parse(&start_case).is_ok(), "parser should accept {start_case}");
    }

    let started = body(&call(&mut s, tool, valid_start));
    let ticket = started["job"].as_str().unwrap().to_owned();
    assert_eq!(ticket.len(), 64);

    let busy = rpc(&mut s, "tools/call", json!({"name":tool,"arguments":{"action":"start"}}));
    assert_eq!(busy["result"]["isError"], true, "{busy}");
    assert_eq!(busy["result"]["structuredContent"]["error"]["code"], "busy", "{busy}");

    for well_formed in
        [json!({"action":"poll","job":other_hex}), json!({"action":"poll","job":upper_hex}), json!({"action":"cancel","job":other_hex})]
    {
        assert!(job_schema_accepts(schema, &well_formed), "schema should accept {well_formed}");
        assert!(crate::design_check::Request::parse(&well_formed).is_ok(), "parser should accept {well_formed}");
        let reply = rpc(&mut s, "tools/call", json!({"name":tool,"arguments":well_formed}));
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert_eq!(reply["result"]["structuredContent"]["error"]["code"], "not_found", "{reply}");
    }

    for malformed in [
        json!([]),
        json!({}),
        json!({"action":"start","params":null}),
        json!({"action":"start","extra":true}),
        json!({"action":"poll","job":123}),
        json!({"action":"poll","job":ticket,"extra":1}),
    ] {
        assert!(!job_schema_accepts(schema, &malformed), "schema should reject {malformed}");
        assert_eq!(crate::design_check::Request::parse(&malformed).err().unwrap().code(), "invalid_params");
        let reply = rpc(&mut s, "tools/call", json!({"name":tool,"arguments":malformed}));
        assert_eq!(reply["error"]["code"], -32602, "{malformed} -> {reply}");
    }

    for malformed in [
        json!({"action":"poll"}),
        json!({"action":"cancel"}),
        json!({"action":"start","job":ticket}),
        json!({"action":"start","params":{},"job":ticket}),
        json!({"action":"cancel","job":"z"}),
        json!({"action":"poll","job":"0".repeat(63)}),
        json!({"action":"poll","job":"0".repeat(65)}),
        json!({"action":"poll","job":format!("{}g", "0".repeat(63))}),
        json!({"action":"poll","job":format!("{other_hex}\n")}),
        json!({"action":"poll","job":"\u{0660}".repeat(64)}),
        json!({"action":"poll","job":ticket,"params":{}}),
        json!({"action":"cancel","job":ticket,"params":{}}),
        json!({"action":"odd"}),
    ] {
        assert!(!job_schema_accepts(schema, &malformed), "schema should reject {malformed}");
        assert_eq!(crate::design_check::Request::parse(&malformed).err().unwrap().code(), "invalid_params");
        let reply = rpc(&mut s, "tools/call", json!({"name":tool,"arguments":malformed}));
        assert_eq!(reply["result"]["isError"], true, "{malformed} -> {reply}");
        assert_eq!(reply["result"]["structuredContent"]["error"]["code"], "invalid_params", "{malformed} -> {reply}");
    }

    let mut collected = started;
    let poll = json!({"action":"poll","job":ticket});
    assert!(job_schema_accepts(schema, &poll));
    for _ in 0..32 {
        collected = body(&call(&mut s, tool, poll.clone()));
        if collected["state"] == "completed" {
            break;
        }
    }
    assert_eq!(collected, json!({"state":"completed","revision":blocking["revision"],"design_check":blocking["design_check"]}));
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), before);
}

/// The catalog exposes saved defaults and provenance through real MCP dispatch. Bad bounds
/// and attempts to weaken saved limits preserve the project and history.
#[test]
fn board_rules_mcp_discovery_authorship_and_diagnostics_agree() {
    let mut s = server();
    let created = body(&call(&mut s, "execute", json!({"command":"project.new","params":{"create_board":true}})));
    let board = created["project"]["boards"][0]["id"].clone();
    let values = pcbcraft_engine::board::rules::Values { clearance_nm: 400_000, ..Default::default() };
    let params = pcbcraft_engine::board::rules::set_rules_params(
        serde_json::from_value(board.clone()).unwrap(),
        created["revision"].as_u64().unwrap(),
        Some(values),
    );
    let changed = call(&mut s, "execute", json!({"command":pcbcraft_engine::SET_RULES,"params":params}));
    assert_ne!(changed["isError"], true, "{changed}");
    let changed = body(&changed);
    assert_eq!(changed["project"]["boards"][0]["rules"]["effective"]["values"]["clearance_nm"], 400_000);
    let report = body(&call(&mut s, "execute", json!({"command":pcbcraft_engine::CHECK_DESIGN,"params":{"board":board}})));
    assert_eq!(report["design_check"]["rules"]["clearance_nm"], 400_000);
    assert_eq!(report["design_check"]["sources"]["clearance_nm"]["kind"], "board");
    for name in pcbcraft_engine::board::rules::HOLE_DRILL_LIMIT_FIELDS {
        let resolved = &changed["project"]["boards"][0]["rules"]["effective"]["values"][*name];
        assert!(resolved.is_number(), "{name}");
        assert_eq!(&report["design_check"]["rules"][*name], resolved);
    }
    let invalid = call(&mut s, "execute", json!({"command":pcbcraft_engine::CHECK_DESIGN,"params":{"board":board,"clearance_nm":0}}));
    assert_eq!(invalid["isError"], true);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), changed);
    let description = call(&mut s, "describe_command", json!({"command":pcbcraft_engine::SET_RULES}));
    assert_ne!(description["isError"], true, "{description}");
    // Clients can edit the inspected object directly, with both built-in and authored hole limits.
    let edit_clearance = |server: &mut Server, clearance: i64| {
        let inspected = body(&call(server, "inspect_project", json!({})));
        let mut rules = inspected["project"]["boards"][0]["rules"]["effective"]["values"].clone();
        rules["clearance_nm"] = json!(clearance);
        let params = json!({"board":board,"expected_revision":inspected["revision"],"rules":rules});
        let result = body(&call(server, "execute", json!({"command":pcbcraft_engine::SET_RULES,"params":params})));
        assert_eq!(result["project"]["boards"][0]["rules"]["effective"]["values"], rules);
        result
    };
    let changed = edit_clearance(&mut s, 410_000);
    // Top-level per-hole-kind drill limits work through MCP set_rules and check_design without editing on check.
    let drill_params = json!({
        "board": board,
        "expected_revision": changed["revision"],
        "rules": {
            "clearance_nm": 400_000,
            "min_track_width_nm": values.min_track_width_nm,
            "edge_clearance_nm": values.edge_clearance_nm,
            "min_annular_ring_nm": values.min_annular_ring_nm,
            "min_via_diameter_nm": values.min_via_diameter_nm,
            "max_via_diameter_nm": values.max_via_diameter_nm,
            "min_via_drill_nm": values.min_via_drill_nm,
            "max_via_drill_nm": values.max_via_drill_nm,
            "preferred_track_width_nm": values.preferred_track_width_nm,
            "preferred_via_diameter_nm": values.preferred_via_diameter_nm,
            "preferred_via_drill_nm": values.preferred_via_drill_nm,
        },
        "min_plated_drill_nm": 300_000,
        "max_plated_drill_nm": 5_000_000,
        "min_plated_slot_width_nm": 500_000,
        "max_plated_slot_width_nm": 3_000_000,
        "min_non_plated_drill_nm": 500_000,
        "max_non_plated_drill_nm": 6_000_000,
        "min_non_plated_slot_width_nm": 600_000,
        "max_non_plated_slot_width_nm": 4_000_000,
    });
    let drill_set = call(&mut s, "execute", json!({"command":pcbcraft_engine::SET_RULES,"params":drill_params}));
    assert_ne!(drill_set["isError"], true, "{drill_set}");
    let drill_set = body(&drill_set);
    assert_eq!(drill_set["project"]["boards"][0]["rules"]["effective"]["values"]["min_non_plated_drill_nm"], 500_000);
    assert_eq!(drill_set["project"]["boards"][0]["rules"]["effective"]["values"]["min_non_plated_slot_width_nm"], 600_000);
    assert_eq!(drill_set["project"]["boards"][0]["rules"]["effective"]["values"]["max_non_plated_slot_width_nm"], 4_000_000);
    assert_eq!(drill_set["project"]["boards"][0]["rules"]["effective"]["values"]["max_plated_drill_nm"], 5_000_000);
    let drill_report = body(&call(
        &mut s,
        "execute",
        json!({"command":pcbcraft_engine::CHECK_DESIGN,"params":{"board":board,"min_non_plated_drill_nm":600_000,"min_non_plated_slot_width_nm":700_000}}),
    ));
    assert_eq!(drill_report["design_check"]["rules"]["min_non_plated_drill_nm"], 600_000);
    assert_eq!(drill_report["design_check"]["rules"]["min_non_plated_slot_width_nm"], 700_000);
    assert_eq!(drill_report["design_check"]["sources"]["min_non_plated_drill_nm"]["kind"], "request");
    assert_eq!(drill_report["design_check"]["sources"]["min_non_plated_slot_width_nm"]["kind"], "request");
    assert_eq!(drill_report["design_check"]["sources"]["max_plated_drill_nm"]["kind"], "board");
    let weaken = call(&mut s, "execute", json!({"command":pcbcraft_engine::CHECK_DESIGN,"params":{"board":board,"min_non_plated_drill_nm":400_000}}));
    assert_eq!(weaken["isError"], true);
    let weaken_slot =
        call(&mut s, "execute", json!({"command":pcbcraft_engine::CHECK_DESIGN,"params":{"board":board,"min_non_plated_slot_width_nm":500_000}}));
    assert_eq!(weaken_slot["isError"], true);
    edit_clearance(&mut s, 420_000);
}

/// Real JSON-RPC tool dispatch preserves class query data when full inspection is suppressed.
#[test]
fn net_class_mcp_tools_author_inspect_resolve_and_reject_stale_edits() {
    use pcbcraft_engine::net_classes as classes;
    let mut s = server();
    let initial = body(&call(&mut s, "execute", json!({"command":"project.new","params":{}})));
    let created = call(
        &mut s,
        "execute",
        json!({"command":classes::CREATE,"params":{"expected_revision":initial["revision"],"name":"Power","rules":{"clearance_nm":500_000}}}),
    );
    assert_ne!(created["isError"], true, "{created}");
    let created = body(&created);
    let class = created["project"]["net_classes"]["definitions"][0]["id"].clone();
    let inspected = body(&call(&mut s, "execute", json!({"command":classes::INSPECT,"params":{},"inspect":false})));
    assert_eq!(inspected["net_classes"], created["project"]["net_classes"]);
    let resolved = body(&call(&mut s, "execute", json!({"command":classes::RESOLVE,"params":{"classes":[class]},"inspect":false})));
    assert_eq!(resolved["resolution"]["values"]["clearance_nm"], 500_000);
    assert_eq!(resolved["revision"], created["revision"]);
    let stale = call(&mut s, "execute", json!({"command":classes::REMOVE,"params":{"class":class,"expected_revision":initial["revision"]}}));
    assert_eq!(stale["isError"], true);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), created);
    assert_ne!(call(&mut s, "describe_command", json!({"command":classes::RESOLVE}))["isError"], true);
}

/// MCP uses the native record resolver and exact quantity normalizer without an open project.
#[test]
fn native_part_resolution_and_units_are_available_through_mcp() {
    let mut server = server();
    let documents = json!({
        "library.json":include_str!("../../../examples/native-parts/library.json"),
        "symbols/resistor.json":include_str!("../../../examples/native-parts/symbols/resistor.json"),
        "footprints/resistor-0603.json":include_str!("../../../examples/native-parts/footprints/resistor-0603.json"),
        "categories/resistor.json":include_str!("../../../examples/native-parts/categories/resistor.json"),
        "parts/resistor.json":include_str!("../../../examples/native-parts/parts/resistor.json")
    });
    let loaded = call(&mut server, "execute", json!({"command":"library.load_source","params":{"source":"demo","documents":documents}}));
    assert_ne!(loaded["isError"], true);
    let result = body(&call(
        &mut server,
        "execute",
        json!({"command":"library.resolve_part","inspect":false,"params":{"library":"parts-demo","definition":"resistor","definition_revision":1}}),
    ));
    assert_eq!(result["part"]["format"], "pcbcraft-part/1");
    assert_eq!(result["symbol"]["format"], "pcbcraft-symbol/3");
    let normalized = body(&call(
        &mut server,
        "execute",
        json!({"command":"library.parse_quantity","inspect":false,"params":{"quantity":"resistance","value":"100 mΩ"}}),
    ));
    assert_eq!(normalized, json!({"type":"quantity","value":"0.1","unit":"Ohm"}));
}

/// MCP compares two loaded candidates through the engine read command, keeping its reply with
/// `inspect:false`; the generic part's missing resistance stays unknown.
#[test]
fn native_candidate_comparison_is_available_through_mcp() {
    let mut server = server();
    let documents = json!({
        "library.json":include_str!("../../../examples/native-parts/library.json"),
        "symbols/resistor.json":include_str!("../../../examples/native-parts/symbols/resistor.json"),
        "footprints/resistor-0603.json":include_str!("../../../examples/native-parts/footprints/resistor-0603.json"),
        "categories/resistor.json":include_str!("../../../examples/native-parts/categories/resistor.json"),
        "parts/resistor.json":include_str!("../../../examples/native-parts/parts/resistor.json"),
        "manufacturer-parts/test-resistor-100m.json":include_str!("../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")
    });
    let loaded = call(&mut server, "execute", json!({"command":"library.load_source","params":{"source":"demo","documents":documents.clone()}}));
    assert_ne!(loaded["isError"], true);
    let params = json!({
        "candidates":[
            {"kind":"part","library":"parts-demo","id":"resistor","revision":1},
            {"kind":"manufacturer_part","library":"parts-demo","id":"test-resistor-100m","revision":1}
        ],
        "requirements":{"pcbcraft:resistance":{"operator":"at_most","value":{"type":"quantity","value":"0.1","unit":"Ohm"}}}
    });
    let reply = call(&mut server, "execute", json!({"command":"library.compare_parts","inspect":false,"params":params.clone()}));
    assert_ne!(reply["isError"], true, "{reply}");
    let result = body(&reply);
    let resistance = result["fields"].as_array().unwrap().iter().find(|field| field["field"] == "pcbcraft:resistance").unwrap();
    assert_eq!(resistance["values"], json!([null, {"type":"quantity","value":"0.1","unit":"Ohm"}]));
    assert_eq!(resistance["results"], json!(["unknown", "pass"]));
    let mut session = Session::default();
    session.execute("library.load_source", &json!({"source":"demo","documents":documents})).unwrap();
    assert_eq!(result, session.execute("library.compare_parts", &params).unwrap(), "MCP and the engine give one result");
}

/// Headless and live clients share preview/apply capability validation, including
/// dedicated read-query results when the caller suppresses project inspection.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn reviewed_board_updates_share_headless_and_live_authority_rules() {
    use crate::{
        Backend,
        live::{Editor, call_editor},
    };
    use pcbcraft_engine::{APPLY_UPDATE, ASSIGN_FOOTPRINT, DELETE_SYMBOL, INITIALIZE_UPDATE_BASELINE, PREVIEW_UPDATE, SET_SYMBOL_FIELDS};
    struct OpenEditor {
        session: Session,
        blocked: bool,
    }
    impl Editor for OpenEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.session
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            self.blocked.then(|| "finish the dialog".into())
        }
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        fn inspect(&self) -> Value {
            json!({})
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), crate::Failure> {
            Err("not a window operation".into())
        }
    }
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    let connect = |setup: &mut Session| {
        let symbols = setup.project().unwrap().symbols();
        let (a, b) = (symbols[0].id(), symbols[1].id());
        setup
            .apply(CONNECT_PINS, &json!({"from":{"symbol":a,"terminal":"1"},"to":{"symbol":b,"terminal":"1"},"expected_revision":setup.revision()}))
            .unwrap();
    };
    let definition = setup.project().unwrap().footprint_catalog().into_iter().find(|definition| definition.id == "resistor-0402").unwrap();
    for x_nm in [0, 10_000_000] {
        setup.apply(PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
        let component = setup.project().unwrap().components().last().unwrap().id();
        setup.apply(ASSIGN_FOOTPRINT, &json!({"component":component,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":setup.revision()})).unwrap();
    }
    connect(&mut setup);
    setup.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":setup.revision()})).unwrap();
    for (x_nm, reference) in [(0, "R1"), (10_000_000, "R2")] {
        let old = setup.project().unwrap().symbols()[0].id();
        setup.apply(DELETE_SYMBOL, &json!({"symbol":old,"expected_revision":setup.revision()})).unwrap();
        setup.apply(PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
        let new = setup.project().unwrap().symbols()[1].id();
        setup.apply(SET_SYMBOL_FIELDS, &json!({"symbol":new,"reference":reference,"value":"1k","expected_revision":setup.revision()})).unwrap();
    }
    connect(&mut setup);
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut session = Session::default();
    session.open_snapshot(snapshot);
    let mut editor = OpenEditor { session, blocked: false };
    let before = headless.call("project.inspect", json!({})).unwrap();
    let revision = before["revision"].clone();
    assert_eq!(editor.session.revision(), revision.as_u64().unwrap());
    let params = json!({"command":PREVIEW_UPDATE,"params":{"expected_revision":revision,"relink_by_designator":true},"inspect":false});
    let headless_report = headless.call("engine.execute", params.clone()).unwrap()["board_update_preview"].clone();
    let live_report = call_editor(&mut editor, &json!({"method":"engine.execute","params":params})).unwrap()["board_update_preview"].clone();
    assert_eq!(headless_report["changes"]["components"].as_array().unwrap().len(), 2);
    assert_eq!(headless_report["changes"]["components"][0]["kind"], "relinked");
    assert_eq!(headless_report["changes"]["components"][1]["kind"], "relinked");
    let rename = &headless_report["change_choices"][2]["id"];
    assert!(rename.is_number());
    assert_eq!(rename, &headless_report["change_choices"][3]["id"]);
    assert_eq!(headless_report["changes"], live_report["changes"]);
    assert_eq!(headless_report["change_choices"], live_report["change_choices"]);
    assert_eq!(headless_report["source"]["content_digest"], live_report["source"]["content_digest"]);
    assert_ne!(headless_report["plan_token"], live_report["plan_token"]);
    assert_eq!(headless.call("project.inspect", json!({})).unwrap()["project"], before["project"]);
    let foreign = json!({"method":"engine.execute","params":{"command":APPLY_UPDATE,"params":{"plan_token":headless_report["plan_token"],"expected_revision":revision}}});
    assert!(call_editor(&mut editor, &foreign).is_err());
    let own = json!({"method":"engine.execute","params":{"command":APPLY_UPDATE,"params":{
        "plan_token":live_report["plan_token"],"expected_revision":revision,"exclude_changes":[rename]}}});
    editor.blocked = true;
    assert!(call_editor(&mut editor, &own).unwrap_err().message().contains("dialog"));
    editor.blocked = false;
    let adopted = call_editor(&mut editor, &own).unwrap();
    assert_eq!(adopted["project"]["board"]["accepted_baseline"]["component_count"], 2);
    assert!(adopted["board_update_preview"].is_null());
    let adopted = headless
        .call(
            "engine.execute",
            json!({"command":APPLY_UPDATE,"params":{
            "plan_token":headless_report["plan_token"],"expected_revision":revision,"exclude_changes":[rename]}}),
        )
        .unwrap();
    assert_eq!(adopted["project"]["board"]["accepted_baseline"]["component_count"], 2);
    let params = json!({"command":PREVIEW_UPDATE,"params":{"expected_revision":adopted["revision"]},"inspect":false});
    let residual = headless.call("engine.execute", params.clone()).unwrap();
    let live = call_editor(&mut editor, &json!({"method":"engine.execute","params":params})).unwrap();
    let changes = &residual["board_update_preview"]["changes"];
    assert_eq!(changes, &live["board_update_preview"]["changes"]);
    assert_eq!(changes["components"], json!([]));
    assert_eq!(changes["removed_nets"], headless_report["changes"]["removed_nets"]);
    assert_eq!(changes["added_nets"], headless_report["changes"]["added_nets"]);
    assert!(
        headless
            .call(
                "engine.execute",
                json!({"command":APPLY_UPDATE,"params":{"plan_token":headless_report["plan_token"],"expected_revision":adopted["revision"]}})
            )
            .is_err()
    );
}

/// A configured board requires identical removal confirmation through MCP and the native review.
#[test]
fn removal_confirmation_matches_the_native_review() {
    use crate::Backend;
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    let component = setup.project().unwrap().components().next().unwrap().id();
    let definition = setup.project().unwrap().footprint_catalog().into_iter().find(|definition| definition.id == "resistor-0402").unwrap();
    setup.apply(pcbcraft_engine::ASSIGN_FOOTPRINT, &json!({"component":component,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":setup.revision()})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":setup.revision()})).unwrap();
    let symbol = setup.project().unwrap().symbols()[0].id();
    setup.apply(pcbcraft_engine::DELETE_SYMBOL, &json!({"symbol":symbol,"expected_revision":setup.revision()})).unwrap();
    let mut headless = Headless::with_project(setup.snapshot().unwrap());
    let revision = headless.call("project.inspect", json!({})).unwrap()["revision"].clone();
    headless.call("engine.execute", json!({"command":"pcb.set_removal_limit","params":{"limit":0,"expected_revision":revision}})).unwrap();
    setup.apply(pcbcraft_engine::SET_REMOVAL_LIMIT, &json!({"limit":0,"expected_revision":setup.revision()})).unwrap();
    setup.apply(pcbcraft_engine::PREVIEW_UPDATE, &json!({"expected_revision":setup.revision()})).unwrap();
    let native = setup.cached_board_update().unwrap();
    let revision = headless.call("project.inspect", json!({})).unwrap()["revision"].clone();
    let result = headless.call("engine.execute", json!({"command":"pcb.preview_update","params":{"expected_revision":revision}})).unwrap();
    let report = &result["board_update_preview"];
    assert_eq!(report["removal_safety"], json!(native.removal_safety));
    assert_eq!(report["removal_safety"]["parts"][0]["part_id"], component);
    assert_eq!(report["removal_safety"]["parts"][0]["reference"], "R1");
    let mut apply = json!({"command":"pcb.apply_update","params":{"expected_revision":revision,"plan_token":report["plan_token"]}});
    assert!(headless.call("engine.execute", apply.clone()).unwrap_err().message().contains("confirm_removals"));
    apply["params"]["confirm_removals"] = json!(true);
    headless.call("engine.execute", apply).unwrap();
}

/// Headless clients discover Board Outline layers and create/update/delete their graphics through
/// revision-checked transactions rather than editing a rectangle settings object.
#[test]
fn board_edge_tools_share_layer_geometry_and_undo() {
    use pcbcraft_engine::{ADD_DRAWING, DELETE_DRAWING, SET_DRAWING};
    let mut s = server();
    let opened = body(&call(&mut s, "execute", json!({"command":"project.new","params":{"create_board":true}})));
    let layer = opened["project"]["boards"][0]["layers"][0]["id"].clone();
    let schema = body(&call(&mut s, "describe_command", json!({"command":ADD_DRAWING})));
    assert_eq!(schema["params"]["properties"]["layer"]["format"], "uuid");
    let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":10_000_000,"y_nm":0},{"x_nm":10_000_000,"y_nm":5_000_000}]);
    let updated = body(&call(
        &mut s,
        "execute",
        json!({"command":ADD_DRAWING,"params":{"layer":layer,"points":points,"closed":false,"expected_revision":opened["revision"]}}),
    ));
    let drawing = updated["project"]["boards"][0]["drawings"][0]["id"].clone();
    assert_eq!(updated["drawing_id"], drawing);
    assert_eq!(updated["project"]["boards"][0]["drawings"][0]["layer"], layer);
    let stale = call(&mut s, "execute", json!({"command":DELETE_DRAWING,"params":{"drawing":drawing,"expected_revision":opened["revision"]}}));
    assert_eq!(stale["isError"], true);
    let same = body(&call(
        &mut s,
        "execute",
        json!({"command":SET_DRAWING,"params":{"drawing":drawing,"points":points,"closed":false,"expected_revision":updated["revision"]}}),
    ));
    let mut created = updated.clone();
    created.as_object_mut().unwrap().remove("drawing_id");
    assert_eq!(same, created);
    let deleted =
        body(&call(&mut s, "execute", json!({"command":DELETE_DRAWING,"params":{"drawing":drawing,"expected_revision":updated["revision"]}})));
    assert_eq!(deleted["project"]["boards"][0]["drawings"], json!([]));
    let undone = body(&call(&mut s, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"], updated["project"]);
}

/// Real wire input, not `json!`, must retain repeated drawing arc members until refusal.
#[test]
fn drawing_arc_wire_refuses_duplicate_members_without_editing() {
    use pcbcraft_engine::{ADD_DRAWING, SET_DRAWING, persistence::encode_documents};
    use std::{cell::RefCell, rc::Rc};

    struct Fixture(Rc<RefCell<Session>>);
    impl crate::backend::Backend for Fixture {
        fn call(&mut self, method: &str, params: Value) -> Result<Value, crate::Failure> {
            crate::backend::call_session(&mut self.0.borrow_mut(), method, &params)
        }
        fn describe(&self) -> String {
            "drawing arc test session".into()
        }
    }

    let session = Rc::new(RefCell::new(Session::default()));
    let mut server = Server::new(Box::new(Fixture(session.clone())));
    let opened = body(&call(&mut server, "execute", json!({"command":"project.new","params":{"create_board":true}})));
    let layer = &opened["project"]["boards"][0]["layers"][0]["id"];
    let points = json!([{"x_nm":5_000_000,"y_nm":0},{"x_nm":0,"y_nm":5_000_000}]);
    let arcs = json!([{"edge":0,"center":{"x_nm":0,"y_nm":0},"direction":"clockwise"}]);
    let initial = call(
        &mut server,
        "execute",
        json!({"command":ADD_DRAWING,"params":{"layer":layer,"points":points,"arcs":arcs,
        "closed":false,"expected_revision":opened["revision"]}}),
    );
    assert_ne!(initial["isError"], true, "{initial}");
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let drawing = &before["project"]["boards"][0]["drawings"][0]["id"];
    assert_eq!(&body(&initial)["drawing_id"], drawing);
    let bytes = encode_documents(session.borrow().snapshot().unwrap()).unwrap();
    let reply = |server: &mut Server, wire: &str| serde_json::from_str::<Value>(&server.handle_line(wire).unwrap()).unwrap();
    for (command, identity_key, id) in [(ADD_DRAWING, "layer", layer), (SET_DRAWING, "drawing", drawing)] {
        // An accepted Set would change direction, so silently ignoring the duplicates cannot
        // satisfy the unchanged-revision assertion even when it is not a second Add.
        let mut valid_arcs = arcs.clone();
        valid_arcs[0]["direction"] = json!("counterclockwise");
        let mut params = json!({"points":points,"arcs":valid_arcs,"closed":false,"expected_revision":before["revision"]});
        params[identity_key] = id.clone();
        let request =
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"execute","arguments":{"command":command,"params":params}}});
        let wire = request.to_string();
        for (prefix, repeated) in [
            (r#""arcs":["#, r#""arcs":[],"arcs":["#),
            (r#""edge":0"#, r#""edge":1,"edge":0"#),
            (r#""center":{"x_nm":0,"y_nm":0}"#, r#""center":{"x_nm":1,"y_nm":0},"center":{"x_nm":0,"y_nm":0}"#),
            (r#""direction":"counterclockwise"#, r#""direction":"clockwise","direction":"counterclockwise"#),
            (r#""center":{"x_nm":0"#, r#""center":{"x_nm":1,"x_nm":0"#),
            (r#""center":{"x_nm":0,"y_nm":0}"#, r#""center":{"x_nm":0,"y_nm":1,"y_nm":0}"#),
        ] {
            let duplicate = wire.replacen(prefix, repeated, 1);
            assert_ne!(duplicate, wire);
            assert_eq!(serde_json::from_str::<Value>(&duplicate).unwrap(), request, "the normalized request would look valid");
            let refused = reply(&mut server, &duplicate);
            assert_eq!(refused["id"], 1);
            assert!(refused.get("error").is_none(), "{refused}");
            assert_eq!(refused["result"]["isError"], true);
            assert_eq!(refused["result"]["structuredContent"]["error"]["code"], "invalid_params");
            assert!(refused["result"]["content"][0]["text"].as_str().unwrap().contains("duplicate field"), "{refused}");
            let batch = reply(&mut server, &format!(r#"[{{"jsonrpc":"2.0","id":2,"method":"ping"}},{duplicate}]"#));
            assert_eq!(batch, json!([{"jsonrpc":"2.0","id":2,"result":{}},refused]));
            assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
            assert_eq!(encode_documents(session.borrow().snapshot().unwrap()).unwrap(), bytes);
        }
        let mut empty_last = request.clone();
        empty_last["params"]["arguments"]["params"]["arcs"] = json!([]);
        let replaced = empty_last.to_string().replacen(r#""arcs":[]"#, &format!(r#""arcs":{},"arcs":[]"#, valid_arcs), 1);
        assert_eq!(serde_json::from_str::<Value>(&replaced).unwrap(), empty_last);
        let refused = reply(&mut server, &replaced);
        assert_eq!(refused["result"]["structuredContent"]["error"]["code"], "invalid_params");
        assert_eq!(reply(&mut server, &format!("[{replaced}]")), json!([refused]));
        assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
        assert_eq!(encode_documents(session.borrow().snapshot().unwrap()).unwrap(), bytes);

        // A valid wire command reaches the ordinary dispatcher, unlike its repeated variant.
        let ctrl = Rc::new(RefCell::new(Session::default()));
        ctrl.borrow_mut().open_snapshot(session.borrow().snapshot().unwrap());
        let mut request = request;
        request["params"]["arguments"]["params"]["expected_revision"] = json!(ctrl.borrow().revision());
        let accepted = reply(&mut Server::new(Box::new(Fixture(ctrl))), &request.to_string());
        assert_ne!(accepted["result"]["isError"], true, "{accepted}");
    }
}

/// A drawing intent inside `pcb.preview_relation` gets the same raw arc check as the direct
/// command, so a preview token never carries an arc list with repeated members dropped.
#[test]
fn relation_preview_drawing_intent_refuses_duplicate_arc_members() {
    use pcbcraft_engine::{ADD_DRAWING, persistence::encode_documents};
    use std::{cell::RefCell, rc::Rc};

    struct Fixture(Rc<RefCell<Session>>);
    impl crate::backend::Backend for Fixture {
        fn call(&mut self, method: &str, params: Value) -> Result<Value, crate::Failure> {
            crate::backend::call_session(&mut self.0.borrow_mut(), method, &params)
        }
        fn describe(&self) -> String {
            "relation preview drawing arc test session".into()
        }
    }

    let session = Rc::new(RefCell::new(Session::default()));
    let mut server = Server::new(Box::new(Fixture(session.clone())));
    let opened = body(&call(&mut server, "execute", json!({"command":"project.new","params":{"create_board":true}})));
    let layer = &opened["project"]["boards"][0]["layers"][0]["id"];
    let points = json!([{"x_nm":5_000_000,"y_nm":0},{"x_nm":0,"y_nm":5_000_000}]);
    let arcs = json!([{"edge":0,"center":{"x_nm":0,"y_nm":0},"direction":"counterclockwise"}]);
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let bytes = encode_documents(session.borrow().snapshot().unwrap()).unwrap();
    let intent = json!({"command":ADD_DRAWING,"params":{"layer":layer,"points":points,"arcs":arcs,"closed":false}});
    let params = json!({"intent":intent,"expected_revision":before["revision"]});
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":"execute","arguments":{"command":"pcb.preview_relation","params":params}}});
    let wire = request.to_string();
    let reply = |server: &mut Server, wire: &str| serde_json::from_str::<Value>(&server.handle_line(wire).unwrap()).unwrap();
    for (prefix, repeated) in [
        (r#""arcs":["#, r#""arcs":[],"arcs":["#),
        (r#""edge":0"#, r#""edge":1,"edge":0"#),
        (r#""center":{"x_nm":0,"y_nm":0}"#, r#""center":{"x_nm":1,"y_nm":0},"center":{"x_nm":0,"y_nm":0}"#),
        (r#""direction":"counterclockwise"#, r#""direction":"clockwise","direction":"counterclockwise"#),
        (r#""center":{"x_nm":0"#, r#""center":{"x_nm":1,"x_nm":0"#),
    ] {
        let duplicate = wire.replacen(prefix, repeated, 1);
        assert_ne!(duplicate, wire);
        assert_eq!(serde_json::from_str::<Value>(&duplicate).unwrap(), request, "the normalized request would look valid");
        let refused = reply(&mut server, &duplicate);
        assert_eq!(refused["id"], 1);
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        assert_eq!(refused["result"]["structuredContent"]["error"]["code"], "invalid_params");
        assert!(refused["result"]["content"][0]["text"].as_str().unwrap().contains("duplicate field"), "{refused}");
        let batch = reply(&mut server, &format!(r#"[{{"jsonrpc":"2.0","id":2,"method":"ping"}},{duplicate}]"#));
        assert_eq!(batch, json!([{"jsonrpc":"2.0","id":2,"result":{}},refused]));
        assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
        assert_eq!(encode_documents(session.borrow().snapshot().unwrap()).unwrap(), bytes);
    }
    // The valid wire preview still reaches the relation preview, alone and in a batch.
    let accepted = reply(&mut server, &wire);
    assert_ne!(accepted["result"]["isError"], true, "{accepted}");
    let batch = reply(&mut server, &format!("[{}]", wire.replacen(r#""id":1"#, r#""id":3"#, 1)));
    assert_ne!(batch[0]["result"]["isError"], true, "{batch}");
}

#[test]
fn initialize_offers_a_version_the_client_can_speak() {
    let mut s = server();
    let reply = rpc(&mut s, "initialize", json!({"protocolVersion": "2024-11-05"}));
    assert_eq!(reply["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(reply["result"]["serverInfo"]["name"], "pcbcraft");
    let reply = rpc(&mut s, "initialize", json!({"protocolVersion": "1999-01-01"}));
    assert_eq!(reply["result"]["protocolVersion"], crate::PROTOCOL_VERSION);
}

#[test]
fn tools_list_names_every_tool() {
    let reply = rpc(&mut server(), "tools/list", json!({}));
    let expected = tool_definitions().len() + usize::from(cfg!(not(target_arch = "wasm32")));
    assert_eq!(reply["result"]["tools"].as_array().unwrap().len(), expected);
}

/// Headless MCP discovers hierarchy commands and observes synchronized parent pins and
/// explicit electrical links through the ordinary execute/inspect protocol.
#[test]
fn hierarchy_tools_share_engine_transactions_and_endpoint_schemas() {
    use pcbcraft_engine::hierarchy::{ADD_LABEL, CREATE_CHILD, EDIT_LABEL};
    let mut s = server();
    call(&mut s, "execute", json!({"command":"project.new","params":{}}));
    let schema = body(&call(&mut s, "describe_command", json!({"command":CREATE_CHILD})));
    assert_eq!(schema["params"]["properties"]["sheet"]["format"], "uuid");
    let state = body(&call(&mut s, "execute", json!({"command":CREATE_CHILD,"params":{"name":"Child","x_nm":0,"y_nm":0,"expected_revision":1}})));
    let child = state["project"]["sheets"][1]["id"].clone();
    let state = body(&call(
        &mut s,
        "execute",
        json!({"command":ADD_LABEL,"params":{"sheet":child,"name":"DATA","direction":"input","x_nm":0,"y_nm":0,"expected_revision":state["revision"]}}),
    ));
    let label = state["project"]["sheets"][1]["schematic"]["hierarchical_labels"][0]["id"].clone();
    let parent_pin = &state["project"]["sheets"][0]["schematic"]["sheet_symbols"][0]["pins"][0];
    assert_eq!(parent_pin["name"], "DATA");
    assert_eq!(parent_pin["endpoint"]["sheet_pin"], label);
    assert_eq!(state["project"]["netlist"]["nets"][0]["interfaces"].as_array().unwrap().len(), 2);
    let state = body(&call(
        &mut s,
        "execute",
        json!({"command":EDIT_LABEL,"params":{"sheet":child,"id":label,"name":"RENAMED","direction":"output","x_nm":0,"y_nm":0,"expected_revision":state["revision"]}}),
    ));
    assert_eq!(state["project"]["sheets"][0]["schematic"]["sheet_symbols"][0]["pins"][0]["name"], "RENAMED");
    assert_eq!(state["project"]["sheets"][0]["schematic"]["sheet_symbols"][0]["pins"][0]["direction"], "output");
    let parent = state["project"]["sheets"][0]["id"].clone();
    let block = state["project"]["sheets"][0]["schematic"]["sheet_symbols"][0]["id"].clone();
    let state = body(&call(
        &mut s,
        "execute",
        json!({"command":pcbcraft_engine::hierarchy::RESIZE_SHEET,"params":{"sheet":parent,"id":block,"x_nm":0,"y_nm":0,"width_nm":30_480_000,"height_nm":20_320_000,"expected_revision":state["revision"]}}),
    ));
    assert_eq!(state["project"]["sheets"][0]["schematic"]["sheet_symbols"][0]["size"], json!({"x_nm":30_480_000,"y_nm":20_320_000}));
    assert_eq!(state["project"]["sheets"][0]["schematic"]["sheet_symbols"][0]["pins"][0]["at"]["x_nm"], 30_480_000);
    let pin = state["project"]["sheets"][0]["schematic"]["sheet_symbols"][0]["pins"][0]["endpoint"]["sheet_pin"].clone();
    let schema = body(&call(&mut s, "describe_command", json!({"command":pcbcraft_engine::hierarchy::MOVE_SHEET_PIN})));
    assert_eq!(schema["params"]["properties"]["pin"]["pattern"], "^label-[1-9][0-9]*$");
    let state = body(&call(
        &mut s,
        "execute",
        json!({"command":pcbcraft_engine::hierarchy::MOVE_SHEET_PIN,"params":{"sheet":parent,"id":block,"pin":pin,"x_nm":5_000_000,"y_nm":300_000,"expected_revision":state["revision"]}}),
    ));
    assert_eq!(state["project"]["sheets"][0]["schematic"]["sheet_symbols"][0]["pins"][0]["at"], json!({"x_nm":5_080_000,"y_nm":0}));
    let stale = call(
        &mut s,
        "execute",
        json!({"command":ADD_LABEL,"params":{"sheet":child,"name":"STALE","direction":"input","x_nm":0,"y_nm":0,"expected_revision":1}}),
    );
    assert_eq!(stale["isError"], true);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), state);
}

/// MCP discovers explicit sheet targets and shares the same lifecycle, isolation, physical
/// correspondence and project-wide undo behavior as GUI/engine calls.
#[test]
fn multi_sheet_tools_preserve_explicit_ownership_and_cross_probe() {
    use pcbcraft_engine::sheets::{CREATE_SHEET, DELETE_SHEET, RENAME_SHEET};
    let mut server = server();
    for (command, params) in [("project.new", json!({"create_board":true})), (CREATE_SHEET, json!({"name":"Power","expected_revision":1}))] {
        assert_ne!(call(&mut server, "execute", json!({"command":command,"params":params}))["isError"], true);
    }
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let power = before["project"]["sheets"][1]["id"].clone();
    let main = before["project"]["sheets"][0]["id"].clone();
    let schema = body(&call(&mut server, "describe_command", json!({"command":PLACE_SYMBOL})));
    assert_eq!(schema["params"]["properties"]["sheet"]["format"], "uuid");
    let ambiguous = call(&mut server, "execute", json!({"command":PLACE_RESISTOR,"params":{"x_nm":0,"y_nm":0,"expected_revision":2}}));
    assert_eq!(ambiguous["isError"], true);
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    for (command, params) in [
        (PLACE_RESISTOR, json!({"sheet":power,"x_nm":0,"y_nm":0,"expected_revision":2})),
        (
            pcbcraft_engine::PLACE_FOOTPRINT,
            json!({"sheet":power,"symbol":"symbol-3","definition":"generic-through-hole-2","pin_1_pad":1,"x_nm":0,"y_nm":0,"expected_revision":3}),
        ),
        (RENAME_SHEET, json!({"sheet":power,"name":"Supply","expected_revision":4})),
    ] {
        assert_ne!(call(&mut server, "execute", json!({"command":command,"params":params}))["isError"], true);
    }
    let before = body(&call(&mut server, "inspect_project", json!({})));
    assert!(before["project"]["schematic"].is_null());
    assert_eq!(before["project"]["sheets"][0]["schematic"]["symbols"], json!([]));
    assert_eq!(before["project"]["sheets"][1]["schematic"]["symbols"][0]["id"], "symbol-3");
    let with_fields = body(&call(&mut server, "inspect_project", json!({"effective_fields":true})));
    assert!(with_fields["project"]["schematic"].is_null());
    assert!(with_fields["project"]["sheets"][1]["schematic"]["symbols"][0]["effective_fields"].is_array());
    let terminal = json!({"symbol":"symbol-3","terminal":"1"});
    let mapping = body(&call(&mut server, "cross_probe", json!({"terminal":terminal})));
    assert_eq!(mapping["pad"]["footprint"], "footprint-4");
    assert_eq!(body(&call(&mut server, "cross_probe", json!({"pad":mapping["pad"]})))["terminal"], terminal);
    let foreign = call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::MOVE_SYMBOL,"params":{"sheet":main,"symbol":"symbol-3","x_nm":1,"y_nm":0,"expected_revision":5}}),
    );
    assert_eq!(foreign["isError"], true);
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    assert_ne!(call(&mut server, "execute", json!({"command":DELETE_SHEET,"params":{"sheet":power,"expected_revision":5}}))["isError"], true);
    assert_eq!(body(&call(&mut server, "inspect_project", json!({})))["project"]["components"], json!([]));
    call(&mut server, "execute", json!({"command":"edit.undo","params":{}}));
    assert_eq!(body(&call(&mut server, "inspect_project", json!({})))["project"], before["project"]);
}

/// The promise of the whole project: an agent's commands do what a person's do.
#[test]
fn execute_gives_the_same_state_as_running_the_command_on_a_session() {
    let steps = [
        ("project.new", json!({"name": "blinky"})),
        ("project.rename", json!({"name": "blinky v2"})),
        (PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": 1270000, "y_nm": 0, "expected_revision": 2})),
        (PLACE_SYMBOL, json!({"definition": "led", "x_nm": 25400000, "y_nm": 0, "expected_revision": 3})),
        (
            CONNECT_PINS,
            json!({"from": {"symbol": "symbol-3", "terminal": "2"}, "to": {"symbol": "symbol-4", "terminal": "1"}, "expected_revision": 4}),
        ),
        ("edit.undo", json!({})),
        ("edit.redo", json!({})),
    ];
    let mut s = server();
    let mut session = Session::default();
    for (command, params) in steps {
        let result = call(&mut s, "execute", json!({"command": command, "params": params}));
        assert_eq!(without_sheet_identity(body(&result)), without_sheet_identity(session.execute(command, &params).unwrap()));
    }
    assert_eq!(without_sheet_identity(body(&call(&mut s, "inspect_project", json!({})))), without_sheet_identity(session.inspect()));
}

/// Independent project.new commands generate different UUIDs. Check each sheet's path and
/// retain its other metadata while comparing commands from these separate projects.
/// Empty boards also expose a compatibility layer derived from their distinct board IDs.
/// Check each occurrence's sheet/use references before normalizing its independently allocated IDs.
fn without_sheet_identity(mut state: Value) -> Value {
    if let Some(project) = state["project"].as_object_mut() {
        assert_eq!(project["id"].as_str().unwrap().len(), 36);
        project.insert("id".into(), json!("<independent-project>"));
    }
    if let Some(registry) = state["project"].get_mut("net_registry") {
        let scope = registry["scope"].clone();
        let records = registry["records"].as_array_mut().unwrap();
        let mut numbers = std::collections::BTreeMap::new();
        for record in records.iter_mut() {
            let id = record["id"].as_str().unwrap().to_owned();
            assert_eq!(id.len(), 36);
            let number = record["generated_number"].as_u64().unwrap();
            assert!(number > 0 && numbers.insert(id, number).is_none());
            record["id"] = json!(number);
            assert_eq!(record["state"]["kind"], "active");
            assert!(record["lineage"].as_array().unwrap().is_empty());
            normalize_net_anchor(&mut record["primary"], &scope);
            for anchor in record["fallbacks"].as_array_mut().unwrap() {
                normalize_net_anchor(anchor, &scope);
            }
        }
        records.sort_by_key(|record| record["generated_number"].as_u64().unwrap());
        for net in registry["nets"].as_array_mut().unwrap() {
            net["id"] = json!(numbers[net["id"].as_str().unwrap()]);
            normalize_net_anchor(&mut net["anchor"], &scope);
        }
        registry["scope"]["id"] = Value::Null;
    }
    let circuit_use = state["project"]["sheet_instances"]["circuit_uses"][0]["id"].clone();
    let definitions: Vec<_> = state["project"]["sheets"].as_array().unwrap().iter().map(|sheet| sheet["id"].clone()).collect();
    for occurrence in state["project"]["sheet_instances"]["sheet_occurrences"].as_array_mut().unwrap() {
        assert!(definitions.contains(&occurrence["definition"]));
        assert_eq!(occurrence["circuit_use"], circuit_use);
        for field in ["id", "definition", "circuit_use"] {
            assert_eq!(occurrence[field].as_str().unwrap().len(), 36);
            occurrence[field] = Value::Null;
        }
    }
    state["project"]["sheet_instances"]["circuit_uses"][0]["id"] = Value::Null;
    for board in state["project"]["boards"].as_array_mut().unwrap() {
        assert_eq!(board["id"].as_str().unwrap().len(), 36);
        board["id"] = Value::Null;
        assert!(board["drawings"].as_array().unwrap().is_empty());
        for layer in board["layers"].as_array_mut().unwrap() {
            assert_eq!(layer["id"].as_str().unwrap().len(), 36);
            layer["id"] = Value::Null;
        }
    }
    for sheet in state["project"]["sheets"].as_array_mut().unwrap() {
        let id = sheet["id"].as_str().unwrap();
        assert_eq!(id.len(), 36);
        assert_eq!(sheet["file"], format!("sheets/{id}.json"));
        sheet["id"] = Value::Null;
        sheet["file"] = Value::Null;
    }
    state
}

/// Check exact owner consistency before normalizing entropy-generated project identities in
/// independent executions. Numeric object/terminal keys and generated net numbers stay exact.
fn normalize_net_anchor(anchor: &mut Value, scope: &Value) {
    assert_eq!(anchor["scope"], *scope);
    assert_eq!(anchor["project"].as_str().unwrap().len(), 36);
    anchor["project"] = Value::Null;
    anchor["scope"]["id"] = Value::Null;
}

/// Publish extensible native symbol identity/content parameters without changing legacy inputs.
#[test]
fn placement_commands_expose_integer_coordinates_to_mcp() {
    for command in [PLACE_RESISTOR, PLACE_SYMBOL] {
        let result = call(&mut server(), "describe_command", json!({"command": command}));
        let schema = &body(&result)["params"];
        assert_eq!(schema["properties"]["x_nm"]["type"], "integer");
        assert_eq!(schema["properties"]["y_nm"]["type"], "integer");
        assert_eq!(schema["properties"]["expected_revision"]["minimum"], 0);
        if command == PLACE_SYMBOL {
            assert_eq!(
                schema["properties"]["definition"],
                json!({
                    "type": "string",
                    "minLength":1,"maxLength":64,
                    "description": "Native symbol item ID",
                })
            );
            assert_eq!(schema["required"], json!(["definition", "x_nm", "y_nm", "expected_revision"]));
        } else {
            assert_eq!(schema["required"], json!(["x_nm", "y_nm", "expected_revision"]));
        }
    }
}

/// Required library commands, including pin-remap preview, remain discoverable as the catalog grows.
/// Source search and placement share a session; source loading/removal leave project revision and history alone.
#[test]
fn native_source_search_and_placement_share_the_mcp_session() {
    let mut s = server();
    let definitions = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-library/symbols/resistor.json"));
    let manifest = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-library/library.json"));
    let documents = json!({"library.json":manifest,"symbols/resistor.json":definitions});
    let commands = body(&call(&mut s, "list_commands", json!({"filter":"library."})));
    let commands = commands.as_array().expect("library command list");
    for id in [
        "library.apply_adoption",
        "library.save_project_item",
        "library.available_revisions",
        "library.check",
        "library.check_land_pattern_deviation",
        "library.generate_land_pattern_footprint",
        "library.generate_symbol_from_pin_table",
        "library.land_pattern_presets",
        pcbcraft_engine::library::sources::lifecycle::LOOKUP,
        "library.list_sources",
        "library.load_source",
        "library.parse_quantity",
        "library.part_pin_map",
        "library.prepare_model_import",
        "library.prepare_part_publication",
        "library.prepare_publication",
        "library.preview_adoption",
        "library.preview_bsdl",
        "library.preview_footprint_revision",
        "library.preview_pin_remap",
        "library.preview_pin_table",
        "library.read_symbol",
        "library.remove_source",
        "library.resolve_part",
        "library.review_package_map",
        "library.search",
        "library.where_used",
    ] {
        assert!(commands.iter().any(|command| command["id"].as_str() == Some(id)), "missing required command {id}");
    }
    let initial = body(&call(&mut s, "execute", json!({"command":"project.new","params":{}})));
    let loaded = call(&mut s, "execute", json!({"command":"library.load_source","params":{"source":"workshop-source","documents":documents}}));
    assert_ne!(loaded["isError"], true);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), initial);
    let results = body(&call(&mut s, "execute", json!({"command":"library.search","params":{"kind":"symbol","query":"Workshop"}})));
    let found = &results[0];
    assert_eq!(found["key"]["library"], "workshop");
    let placed = call(
        &mut s,
        "execute",
        json!({"command":PLACE_SYMBOL,"params":{
            "library":found["key"]["library"],"definition":found["key"]["id"],"definition_revision":found["key"]["revision"],"definition_digest":found["digest"],
            "x_nm":0,"y_nm":0,"expected_revision":initial["revision"]
        }}),
    );
    assert_ne!(placed["isError"], true, "{placed}");
    let mut placed = body(&placed);
    let symbol = placed.as_object_mut().unwrap().remove("symbol_id").unwrap();
    assert_eq!(placed["project"]["sheets"][0]["schematic"]["symbols"][0]["id"], symbol);
    assert_ne!(call(&mut s, "execute", json!({"command":"library.remove_source","params":{"source":"workshop-source"}}))["isError"], true);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), placed);
}

/// MCP `library.review_package_map` inspects a 1,024-pad BGA footprint with 3 unmapped pads and 1
/// pad mapped to two terminals, returning all 1,024 pads naturally sorted and exactly 4 findings.
#[test]
fn mcp_review_package_map_inspects_1024_pad_bga_and_bounded_findings() {
    use pcbcraft_engine::authoring::{Action, ArrayNumbering, Item, Kind as AuthoringKind, Session as AuthoringSession};
    use pcbcraft_engine::schematic::Point;

    let mut authoring = AuthoringSession::new(Item::new(AuthoringKind::Footprint).unwrap(), false).unwrap();
    authoring.execute(0, Action::Delete { objects: vec![2, 3] }).unwrap();
    authoring
        .execute(
            1,
            Action::Array {
                objects: vec![1],
                columns: 32,
                rows: 32,
                column_step: Point { x_nm: 800_000, y_nm: 0 },
                row_step: Point { x_nm: 0, y_nm: 800_000 },
                numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
            },
        )
        .unwrap();
    let mut native_fp = authoring.snapshot().export_native().unwrap();
    native_fp["library"] = json!("bga-mcp");
    native_fp["id"] = json!("bga-1024");
    native_fp["revision"] = json!(1);
    let all_pads: Vec<String> = native_fp["pads"].as_array().unwrap().iter().map(|p| p["number"].as_str().unwrap().to_owned()).collect();
    assert_eq!(all_pads.len(), 1024);

    let omitted = ["A2", "A10", "AA1"];
    let sym_names: Vec<String> = all_pads.iter().filter(|name| !omitted.contains(&name.as_str())).cloned().collect();
    let units: Vec<_> = sym_names
        .chunks(128)
        .enumerate()
        .map(|(unit, chunk)| {
            let pins: Vec<_> = chunk
                .iter()
                .enumerate()
                .map(|(index, name)| json!({"terminal":name,"at_nm":[(index as i64 % 16 - 8) * 1_270_000,(index as i64 / 16 - 4) * 1_270_000]}))
                .collect();
            json!({"id":format!("u{}", unit + 1),"drawing":[{"type":"rect","min_nm":[-11_430_000,-6_350_000],"max_nm":[10_160_000,5_080_000]}],"pins":pins})
        })
        .collect();
    let terminals: Vec<_> = sym_names.iter().map(|name| json!({"id":name,"electrical_type":"passive"})).collect();
    let symbol_json = json!({"format":"pcbcraft-symbol/4","id":"bga-1024","revision":1,"name":"BGA 32x32","reference_prefix":"U",
        "default_value":"BGA1024","terminals":terminals,"units":units});

    let mut mapping = serde_json::Map::new();
    for name in &sym_names {
        if name == "A1" {
            mapping.insert(name.clone(), json!(["A1", "A3"]));
        } else {
            mapping.insert(name.clone(), json!([name]));
        }
    }
    let part = json!({
        "format": "pcbcraft-part/2",
        "library": "bga-mcp",
        "id": "bga-1024-part",
        "revision": 1,
        "name": "BGA 1024",
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "Synthetic BGA MCP fixture", "locator": "bga-1024"},
        "symbol": {"library": "bga-mcp", "id": "bga-1024", "revision": 1},
        "packages": {
            "bga": {
                "name": "BGA-1024",
                "footprint": {"library": "bga-mcp", "id": "bga-1024", "revision": 1},
                "mapping": mapping
            }
        }
    });

    let mut s = server();
    let loaded = call(
        &mut s,
        "execute",
        json!({"command":"library.load_source","params":{"source":"bga-mcp","documents":{
            "library.json": r#"{"format":"pcbcraft-library/1","id":"bga-mcp","name":"BGA MCP","license":"MIT OR Apache-2.0"}"#,
            "symbols/bga-1024.json": serde_json::to_string_pretty(&symbol_json).unwrap(),
            "footprints/bga-1024.json": serde_json::to_string_pretty(&native_fp).unwrap(),
        }}}),
    );
    assert_ne!(loaded["isError"], true, "{loaded}");

    let reviewed = call(&mut s, "execute", json!({"command":"library.review_package_map","inspect":false,"params":{"record":part,"package":"bga"}}));
    assert_ne!(reviewed["isError"], true, "{reviewed}");
    let body = body(&reviewed);
    let pkg = &body["packages"][0];
    assert_eq!(pkg["pad_count"], 1024);
    assert_eq!(pkg["pads"].as_array().unwrap().len(), 1024);
    assert_eq!(pkg["terminal_count"], 1021);
    assert_eq!(pkg["terminals"].as_array().unwrap().len(), 1021);
    assert_eq!(pkg["review"]["total_findings"], 4);
    assert_eq!(pkg["review"]["truncated_count"], 0);
    let findings = pkg["review"]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 4);
    assert_eq!(findings[0]["pad"], "A2");
    assert_eq!(findings[1]["pad"], "A3");
    assert_eq!(findings[1]["kind"], "pad_mapped_twice");
    assert_eq!(findings[2]["pad"], "A10");
    assert_eq!(findings[3]["pad"], "AA1");
}

/// Setup reviews return the same data through the native live adapter and headless MCP,
/// including when inspection is suppressed, while capabilities stay session-local.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn board_setup_preview_is_shared_by_live_and_headless_mcp() {
    use crate::{
        Backend,
        live::{Editor, call_editor},
    };
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, PREVIEW_BOARD_SETUP, SET_BOARD_SETUP};
    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        /// Expose the editor-owned session without a second document path.
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        /// This test host has no modal interaction.
        fn refusal(&self, _: &str) -> Option<String> {
            None
        }
        /// No presentation commands are needed for a setup review.
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        /// Project inspection is provided by the shared session.
        fn inspect(&self) -> Value {
            json!({})
        }
        /// The host rejects unrelated window commands.
        fn run_window_command(&mut self, _: &str, _: &Value) -> Result<(), crate::Failure> {
            Err("not a window command".into())
        }
    }
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":s.revision()})).unwrap();
    let snapshot = s.snapshot().unwrap();
    let candidate = snapshot.board_setup().unwrap().with_copper_count(2).unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = Session::default();
    live.open_snapshot(snapshot);
    let mut editor = OpenEditor(live);
    let before = editor.0.inspect();
    let revision = editor.0.revision();
    let query = json!({"command":pcbcraft_engine::INSPECT_LAYER_GROUPS,"params":{},"inspect":false});
    let headless_groups = headless.call("engine.execute", query.clone()).unwrap();
    let live_groups = call_editor(&mut editor, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(headless_groups, live_groups);
    assert_eq!(live_groups["layer_groups"]["outer"].as_array().unwrap().len(), 2);
    assert_eq!(live_groups["layer_groups"]["inner"].as_array().unwrap().len(), 2);
    assert_eq!(editor.0.inspect(), before);
    let params = json!({"command":PREVIEW_BOARD_SETUP,"params":{"setup":candidate,"expected_revision":revision},"inspect":false});
    let a = headless.call("engine.execute", params.clone()).unwrap()["board_setup_preview"].clone();
    let b = call_editor(&mut editor, &json!({"method":"engine.execute","params":params})).unwrap()["board_setup_preview"].clone();
    assert_eq!(a["changes"], b["changes"]);
    assert_eq!(a["can_apply"], true);
    assert_ne!(a["plan_token"], b["plan_token"]);
    assert_eq!(editor.0.inspect(), before);
    let foreign = json!({"method":"engine.execute","params":{"command":SET_BOARD_SETUP,"params":{"setup":candidate,"plan_token":a["plan_token"],"expected_revision":revision}}});
    let error = call_editor(&mut editor, &foreign).unwrap_err();
    assert_eq!(error.code(), "unavailable");
    assert!(error.message().contains("unknown, stale or replaced board setup preview"), "{error}");
    let own = json!({"method":"engine.execute","params":{"command":SET_BOARD_SETUP,"params":{"setup":candidate,"plan_token":b["plan_token"],"expected_revision":revision}}});
    let applied = call_editor(&mut editor, &own).unwrap();
    assert_eq!(applied["revision"], revision + 1);
    assert_eq!(applied["project"]["board"]["setup"]["stackup"]["strata"].as_array().unwrap().len(), 3);
}

/// Headless clients discover the strict setup schema and edit the same revisioned model.
#[test]
fn board_setup_commands_are_discoverable_and_atomic() {
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP};
    let mut s = server();
    let description = body(&call(&mut s, "describe_command", json!({"command":SET_BOARD_SETUP})));
    let schema = &description["params"]["properties"]["setup"];
    assert_eq!(schema["additionalProperties"], false);
    let material_schema = &schema["properties"]["materials"]["items"]["properties"];
    assert_eq!(material_schema["tg"]["items"]["properties"]["temperature_milli_c"]["type"], "integer");
    assert_eq!(material_schema["dielectric"]["items"]["properties"]["frequency_hz"]["type"], "integer");
    assert_eq!(schema["properties"]["stackup"]["properties"]["strata"]["items"]["oneOf"][0]["properties"]["thickness_nm"]["type"], "integer");
    let created = body(&call(&mut s, "execute", json!({"command":"project.new","params":{"create_board":true}})));
    let initialized = body(&call(
        &mut s,
        "execute",
        json!({"command":INITIALIZE_BOARD_SETUP,"params":{"copper_layers":2,"expected_revision":created["revision"]}}),
    ));
    let mut setup = initialized["project"]["board"]["setup"].clone();
    setup["stackup"]["strata"][1]["thickness_nm"] = json!(2_540_000);
    let material = json!({"id":"00000000-0000-0000-0000-000000000101","revision":1});
    setup["materials"] = json!([{"id":material["id"],"revision":1,"name":"Custom dielectric","family":"User-defined",
        "dielectric":[{"dk_millionths":4200000,"frequency_hz":1000000000,"basis":"typical","source":{"document":"Synthetic source"}}]
    }]);
    setup["stackup"]["strata"][1]["construction"] = json!({"kind":"core","material":material});
    let params = json!({"setup":setup,"expected_revision":initialized["revision"]});
    let updated = body(&call(&mut s, "execute", json!({"command":SET_BOARD_SETUP,"params":params})));
    assert_eq!(updated["project"]["board"]["setup"]["stackup"]["strata"][1]["thickness_nm"], 2_540_000);
    assert_eq!(updated["project"]["board"]["setup"]["materials"], setup["materials"]);
    let stale = call(&mut s, "execute", json!({"command":SET_BOARD_SETUP,"params":params}));
    assert_eq!(stale["isError"], true);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), updated);
    setup["stackup"]["strata"][1]["construction"]["material"]["revision"] = json!(2);
    let invalid = call(&mut s, "execute", json!({"command":SET_BOARD_SETUP,"params":{"setup":setup,"expected_revision":updated["revision"]}}));
    assert_eq!(invalid["isError"], true);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), updated);
    let undone = body(&call(&mut s, "execute", json!({"command":"edit.undo"})));
    assert_eq!(undone["project"], initialized["project"]);
}

#[test]
fn a_refused_command_is_a_tool_error_the_agent_can_read() {
    let result = call(&mut server(), "execute", json!({"command": "edit.undo"}));
    assert_eq!(result["isError"], true);
    assert_eq!(result["content"][0]["text"], "nothing to undo");
}

#[test]
fn bad_arguments_are_a_protocol_error() {
    let mut s = server();
    for arguments in [json!({}), json!({"command": 3}), json!({"command": "edit.undo", "extra": 1})] {
        let reply = rpc(&mut s, "tools/call", json!({"name": "execute", "arguments": arguments}));
        assert_eq!(reply["error"]["code"], -32602, "{arguments}");
    }
    let reply = rpc(&mut s, "tools/call", json!({"name": "nope"}));
    assert_eq!(reply["error"]["code"], -32602);
}

#[test]
fn list_commands_filters() {
    let result = call(&mut server(), "list_commands", json!({"filter": "EDIT.UNDO"}));
    let all = body(&result);
    assert_eq!(all.as_array().unwrap().len(), 1);
    assert_eq!(all[0]["id"], "edit.undo");
}

/// `list_commands` search shares the engine's ranked keyword and EDA-synonym core, returns full
/// summaries and parameter schemas for at most `TOP_SEARCH_DETAIL_LIMIT` top hits when `detail`
/// is true or omitted, keeps further hits compact, and lets a caller execute in one round trip.
#[test]
fn list_commands_search_ranks_synonyms_and_expands_top_k_schemas() {
    use pcbcraft_engine::command_search::{TOP_SEARCH_DETAIL_LIMIT, search_descriptors};

    let mut s = server();
    let full_catalog = body(&call(&mut s, "list_commands", json!({})));
    let catalog_slice = full_catalog.as_array().unwrap();

    // Altium/KiCad synonym queries rank expected commands identically to the engine core.
    for (query, expected_top) in [
        ("trace", "pcb.add_tracks"),
        ("copper pour", "pcb.refill_zones"),
        ("ratnest", "pcb.placement_report"),
        ("airwire", "pcb.placement_report"),
        ("drc", "pcb.check_design"),
        ("gerber export", "pcb.export_fabrication"),
        ("gerber connectivity", "pcb.check_fabrication_connectivity"),
        ("ripup", "pcb.unroute_connection"),
    ] {
        let reply = call(&mut s, "list_commands", json!({"filter": query, "detail": false}));
        let hits = body(&reply);
        let hits = hits.as_array().unwrap();
        let expected_ids: Vec<&str> =
            search_descriptors(catalog_slice, query).into_iter().map(|h| catalog_slice[h.index]["id"].as_str().unwrap()).collect();
        let got_ids: Vec<&str> = hits.iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert_eq!(got_ids, expected_ids, "MCP ranking diverged from engine core for `{query}`");
        assert_eq!(got_ids.first().copied(), Some(expected_top), "unexpected top hit for `{query}`: {got_ids:?}");
        assert_eq!(reply["structuredContent"]["commands"], body(&reply));
    }

    // Broad search bounds parameter-schema expansion to TOP_SEARCH_DETAIL_LIMIT whether detail is
    // set to true or omitted.
    for args in [json!({"filter": "trace", "detail": true}), json!({"filter": "trace"})] {
        let detail = &args["detail"];
        let reply = call(&mut s, "list_commands", args.clone());
        let hits = body(&reply);
        let hits = hits.as_array().unwrap();
        assert!(hits.len() > TOP_SEARCH_DETAIL_LIMIT, "expected >{TOP_SEARCH_DETAIL_LIMIT} trace hits, got {}", hits.len());
        for (rank, hit) in hits.iter().enumerate() {
            let full = body(&call(&mut s, "describe_command", json!({"command": hit["id"]})));
            if rank < TOP_SEARCH_DETAIL_LIMIT {
                assert_eq!(hit, &full, "top hit {rank} (detail={detail}) must match full descriptor");
                assert!(hit["params"].is_object(), "top hit {rank} must include parameter schema");
            } else {
                assert!(hit.get("params").is_none(), "rank {rank} (detail={detail}) must omit params beyond top-K cap");
                assert!(hit.get("title").is_none(), "rank {rank} (detail={detail}) must omit title beyond top-K cap");
                let summary = hit["summary"].as_str().unwrap();
                assert!(full["summary"].as_str().unwrap().starts_with(summary), "compact summary must prefix full summary");
            }
        }
    }

    // One-round-trip discovery-to-execute: discover with the default detail, read required param schema, execute.
    body(&call(&mut s, "execute", json!({"command": "project.new"})));
    let discovered = body(&call(&mut s, "list_commands", json!({"filter": "rename project"})));
    let top = &discovered[0];
    assert_eq!(top["id"], "project.rename");
    let required: Vec<&str> = top["params"]["required"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(required, vec!["name"]);
    let renamed = body(&call(&mut s, "execute", json!({"command": top["id"], "params": {"name": "One Round Trip"}})));
    assert_eq!(renamed["project"]["name"], "One Round Trip");
}

/// Ranked search preserves read-only `"allowed": false` annotations and `allowed_only` filtering,
/// applying the top-K schema expansion cap after `allowed_only` removes refused commands.
#[test]
fn list_commands_search_preserves_scope_annotations_and_allowed_only() {
    use pcbcraft_engine::{REFILL_ZONES, SessionScope, command_search::TOP_SEARCH_DETAIL_LIMIT};

    let mut editor = Session::default();
    editor.apply("project.new", &json!({"name": "Scoped search"})).unwrap();
    let mut s = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, editor.snapshot())));
    let baseline_revision = call(&mut s, "list_commands", json!({}))["structuredContent"]["catalog_revision"].clone();

    // Without allowed_only, refused edit hits stay ranked and carry `"allowed": false`.
    let pour = call(&mut s, "list_commands", json!({"filter": "copper pour"}));
    assert_eq!(pour["structuredContent"]["catalog_revision"], baseline_revision);
    let pour_hits = body(&pour);
    let pour_hits = pour_hits.as_array().unwrap();
    assert_eq!(pour_hits[0]["id"], REFILL_ZONES);
    assert_eq!(pour_hits[0]["allowed"], json!(false));
    assert!(pour_hits[0]["params"].is_object());
    let inspect_fill = pour_hits.iter().find(|c| c["id"] == "pcb.inspect_zone_fill").expect("inspect_zone_fill in pour results");
    assert!(inspect_fill.get("allowed").is_none());

    // With allowed_only, refused hits are dropped before the top-K schema cap so allowed hits get full schemas.
    let pour_allowed = call(&mut s, "list_commands", json!({"filter": "copper pour", "allowed_only": true}));
    assert_eq!(pour_allowed["structuredContent"]["catalog_revision"], baseline_revision);
    let pour_allowed_hits = body(&pour_allowed);
    let pour_allowed_hits = pour_allowed_hits.as_array().unwrap();
    assert!(!pour_allowed_hits.iter().any(|c| c["id"] == REFILL_ZONES));
    assert!(pour_allowed_hits.iter().all(|c| c.get("allowed").is_none() && SessionScope::ReadOnly.admits(c["id"].as_str().unwrap())));
    let inspect_rank = pour_allowed_hits.iter().position(|c| c["id"] == "pcb.inspect_zone_fill").expect("inspect_zone_fill allowed");
    assert!(inspect_rank < TOP_SEARCH_DETAIL_LIMIT);
    assert!(pour_allowed_hits[inspect_rank]["params"].is_object());

    // Broad allowed_only search still caps expanded parameter schemas at TOP_SEARCH_DETAIL_LIMIT.
    let pcb_allowed = body(&call(&mut s, "list_commands", json!({"filter": "pcb", "allowed_only": true})));
    let pcb_allowed = pcb_allowed.as_array().unwrap();
    assert!(pcb_allowed.len() > TOP_SEARCH_DETAIL_LIMIT, "expected >{TOP_SEARCH_DETAIL_LIMIT} allowed pcb commands");
    let with_params = pcb_allowed.iter().filter(|c| c.get("params").is_some()).count();
    assert_eq!(with_params, TOP_SEARCH_DETAIL_LIMIT);
    assert!(pcb_allowed.iter().all(|c| c.get("allowed").is_none() && SessionScope::ReadOnly.admits(c["id"].as_str().unwrap())));

    // The compact option keeps the scope marks and allowed_only on ranked hits.
    let compact_pour = body(&call(&mut s, "list_commands", json!({"filter": "copper pour", "detail": false})));
    let compact_pour = compact_pour.as_array().unwrap();
    assert_eq!(compact_pour[0]["id"], REFILL_ZONES);
    assert_eq!(compact_pour[0]["allowed"], json!(false));
    assert!(compact_pour.iter().all(|c| c.get("params").is_none()));
    let compact_allowed = body(&call(&mut s, "list_commands", json!({"filter": "pcb", "detail": false, "allowed_only": true})));
    let compact_allowed = compact_allowed.as_array().unwrap();
    let allowed_ids: Vec<&Value> = pcb_allowed.iter().map(|c| &c["id"]).collect();
    assert_eq!(compact_allowed.iter().map(|c| &c["id"]).collect::<Vec<_>>(), allowed_ids);
    assert!(compact_allowed.iter().all(|c| c.get("params").is_none() && c.get("allowed").is_none()));
}

/// A filtered `list_commands` with `detail: false` keeps the compact response contract: every
/// ranked hit is a compact descriptor (ID, opening summary sentence, no title or parameter schema),
/// in the same ranked order as the detailed response, so clients keep within their size budget.
#[test]
fn list_commands_filtered_compact_detail_keeps_ranked_compact_entries() {
    use pcbcraft_engine::command_search::TOP_SEARCH_DETAIL_LIMIT;

    let mut s = server();
    for query in ["trace", "copper pour", "rename project", "EDIT.UNDO"] {
        let detailed = body(&call(&mut s, "list_commands", json!({"filter": query})));
        let detailed = detailed.as_array().unwrap();
        let reply = call(&mut s, "list_commands", json!({"filter": query, "detail": false}));
        let compact = body(&reply);
        let compact = compact.as_array().unwrap();
        assert_eq!(reply["structuredContent"]["commands"], body(&reply));
        assert!(!compact.is_empty(), "`{query}` found nothing");
        assert_eq!(
            compact.iter().map(|c| &c["id"]).collect::<Vec<_>>(),
            detailed.iter().map(|c| &c["id"]).collect::<Vec<_>>(),
            "compact and detailed ranking differ for `{query}`"
        );
        for (rank, (hit, full)) in compact.iter().zip(detailed).enumerate() {
            assert!(hit.get("params").is_none(), "`{query}` rank {rank} carries params with detail false");
            assert!(hit.get("title").is_none(), "`{query}` rank {rank} carries a title with detail false");
            let full = body(&call(&mut s, "describe_command", json!({"command": full["id"]})));
            let summary = hit["summary"].as_str().unwrap();
            let full_summary = full["summary"].as_str().unwrap();
            let opening = full_summary.find(". ").map_or(full_summary, |end| &full_summary[..=end]);
            assert_eq!(summary, opening, "`{query}` rank {rank} summary is not the opening sentence");
        }
    }
    let broad = body(&call(&mut s, "list_commands", json!({"filter": "trace", "detail": false})));
    assert!(broad.as_array().unwrap().len() > TOP_SEARCH_DETAIL_LIMIT);
}

/// `list_commands` reports the command API version, the revision of the whole catalog (the same
/// with or without a filter, and equal to `catalog_revision` of the unfiltered detailed list) and the
/// capabilities. `describe_command` and the catalog resource agree with the detailed list, the
/// listed contracts match the committed snapshot, and the opt-in compact list keeps each tier-1
/// command's id and first summary sentence and each tier-2 command's id and title, and counts the
/// rest in its folded lines.
#[test]
fn discovery_reports_the_api_version_and_catalog_revision() {
    use pcbcraft_engine::command_api::{CAPABILITIES, COMMAND_API_VERSION, catalog_revision, check_snapshot};
    let mut s = server();
    body(&call(&mut s, "execute", json!({"command": "project.new"})));
    let listed = call(&mut s, "list_commands", json!({}));
    assert_eq!(listed, call(&mut s, "list_commands", json!({"detail": true})));
    let commands = body(&listed);
    let compact = call(&mut s, "list_commands", json!({"detail": false}));
    let without_commands = |result: &Value| {
        let mut structured = result["structuredContent"].clone();
        structured.as_object_mut().unwrap().remove("commands");
        structured
    };
    assert!(listed["structuredContent"].get("next_cursor").is_none(), "the detailed list is complete");
    // A catalog too long for one compact page continues at `next_cursor`.
    let mut compact_reply = without_commands(&compact);
    compact_reply.as_object_mut().unwrap().remove("next_cursor");
    assert_eq!(compact_reply, without_commands(&listed));
    assert_eq!(compact["structuredContent"]["commands"], body(&compact));
    let compact = body(&compact);
    let folded: u64 = compact.as_array().unwrap().iter().filter_map(|line| line["more"].as_u64()).sum();
    let listed_compact: Vec<&Value> = compact.as_array().unwrap().iter().filter(|entry| entry.get("id").is_some()).collect();
    assert_eq!(listed_compact.len() + usize::try_from(folded).unwrap(), commands.as_array().unwrap().len());
    for brief in listed_compact {
        let full = commands.as_array().unwrap().iter().find(|full| full["id"] == brief["id"]).unwrap();
        assert_eq!(&brief["scope"], &full["scope"]);
        assert!(brief.get("params").is_none(), "{brief}");
        match brief.get("summary") {
            Some(summary) => {
                let summary = summary.as_str().unwrap();
                assert!(brief.get("title").is_none(), "{brief}");
                assert!(full["summary"].as_str().unwrap().starts_with(summary) && summary.ends_with('.') && !summary.contains(". "), "{brief}");
            }
            None => assert_eq!(brief["title"], full["title"], "{brief}"),
        }
    }
    let about: Value = serde_json::from_str(listed["content"][1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(about, without_commands(&listed));
    assert_eq!(listed["structuredContent"]["commands"], commands);
    let revision = catalog_revision(commands.as_array().unwrap());
    assert_eq!(
        about,
        json!({"command_api_version": COMMAND_API_VERSION, "catalog_revision": revision, "capabilities": CAPABILITIES, "scope":"edit",
               "skill_reference": [{"skill":"pcbcraft-schematic"}]})
    );
    assert!(about["capabilities"].as_array().unwrap().contains(&json!("command_api")));
    let filtered = call(&mut s, "list_commands", json!({"filter": "undo"}));
    assert!(body(&filtered).as_array().unwrap().len() < commands.as_array().unwrap().len());
    assert_eq!(filtered["structuredContent"]["catalog_revision"], json!(revision));
    for command in commands.as_array().unwrap() {
        assert!(command.get("version").is_none(), "{command}");
        let described = call(&mut s, "describe_command", json!({"command": command["id"]}));
        assert_eq!(&body(&described), command);
        assert_eq!(described["structuredContent"], json!({"command": command, "scope":"edit"}));
        assert_eq!(described["content"][1]["text"], json!({"scope":"edit"}).to_string());
    }
    let snapshot: Value = serde_json::from_str(include_str!("../../../docs/schemas/command-contracts.json")).unwrap();
    assert_eq!(check_snapshot(&snapshot, "commands", commands.as_array().unwrap(), COMMAND_API_VERSION), Ok(()));
    let reply = rpc(&mut s, "resources/read", json!({"uri": "pcbcraft://commands"}));
    let resource: Value = serde_json::from_str(reply["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(resource, commands);
    let failed = call(&mut s, "describe_command", json!({"command": "schematic.nothing"}));
    assert_eq!(failed["isError"], true);
    assert_eq!(failed["structuredContent"]["error"]["code"], "unknown_command");
}

/// Net appearance commands are catalog additions: discovery reports the current API version,
/// publishes their full patch schema, and reports a different catalog revision without them.
#[test]
fn net_appearance_commands_are_catalog_additions() {
    use pcbcraft_engine::command_api::{COMMAND_API_VERSION, catalog_revision};
    use pcbcraft_engine::nets::{INSPECT_APPEARANCE, MAX_PROPERTY_TARGETS, SET_APPEARANCE, SET_PROPERTIES};

    let mut s = server();
    let listed = call(&mut s, "list_commands", json!({"detail": true}));
    assert_eq!(listed["structuredContent"]["command_api_version"], json!(COMMAND_API_VERSION));
    let commands = body(&listed);
    let commands = commands.as_array().unwrap();
    let found = |id: &str| commands.iter().find(|command| command["id"] == id).cloned().unwrap();
    let inspect = found(INSPECT_APPEARANCE);
    let set = found(SET_APPEARANCE);
    let batch = found(SET_PROPERTIES);
    assert_eq!(batch["params"]["properties"]["targets"]["maxItems"], json!(MAX_PROPERTY_TARGETS));
    assert_eq!(inspect["id"], json!(INSPECT_APPEARANCE));
    assert_eq!(set["id"], json!(SET_APPEARANCE));
    let clear = &set["params"]["properties"]["appearance"]["oneOf"][1]["properties"]["clear"];
    assert_eq!(clear["items"]["enum"], json!(["color", "width_cp"]));

    let without: Vec<Value> = commands
        .iter()
        .filter(|command| ![INSPECT_APPEARANCE, SET_APPEARANCE, SET_PROPERTIES].iter().any(|id| command["id"] == *id))
        .cloned()
        .collect();
    assert_eq!(commands.len(), without.len() + 3);
    assert_ne!(catalog_revision(&without), catalog_revision(commands));
}

/// Discovery marks exactly the commands the session's scope refuses with `"allowed": false`
/// (#874), in the detailed and compact lists and in `describe_command`, and `allowed_only`
/// leaves them out. A read-only session refuses `pcb.refill_zones` and admits a netlist export;
/// an edit session marks neither, so its descriptors stay identical to the catalog.
#[test]
fn discovery_marks_commands_the_session_scope_refuses() {
    use pcbcraft_engine::{REFILL_ZONES, SessionScope};
    let read = "project.export_netlist";
    for scope in [SessionScope::ReadOnly, SessionScope::Edit] {
        let mut editor = Session::default();
        editor.apply("project.new", &json!({"name":"Scope fixture"})).unwrap();
        let mut s = Server::new(Box::new(Headless::with_scope(scope, editor.snapshot())));
        let refused = scope == SessionScope::ReadOnly;
        for detail in [true, false] {
            let listed = call(&mut s, "list_commands", json!({"detail":detail}));
            assert_eq!(listed["structuredContent"]["scope"], scope.as_str());
            let commands = body(&listed);
            assert_eq!(listed["structuredContent"]["commands"], commands);
            let commands = commands.as_array().unwrap();
            let find = |id: &str| commands.iter().find(|command| command["id"] == id).unwrap().clone();
            assert_eq!(find(REFILL_ZONES).get("allowed"), refused.then_some(&json!(false)), "detail {detail}");
            assert!(find(read).get("allowed").is_none(), "detail {detail}");
            for command in commands {
                let admitted = scope.admits(command["id"].as_str().unwrap());
                assert_eq!(command.get("allowed").is_none(), admitted, "{command}");
            }
            let allowed_reply = call(&mut s, "list_commands", json!({"detail":detail,"allowed_only":true}));
            let allowed = body(&allowed_reply);
            assert_eq!(allowed_reply["structuredContent"]["commands"], allowed);
            let allowed = allowed.as_array().unwrap();
            assert!(allowed.iter().all(|command| command.get("allowed").is_none()));
            assert_eq!(allowed.len(), commands.iter().filter(|command| command.get("allowed").is_none()).count());
            assert_eq!(allowed.iter().any(|command| command["id"] == REFILL_ZONES), !refused);
            assert!(allowed.iter().any(|command| command["id"] == read));
        }
        let described = call(&mut s, "describe_command", json!({"command":REFILL_ZONES}));
        let command = body(&described);
        assert_eq!(command.get("allowed"), refused.then_some(&json!(false)));
        assert_eq!(described["structuredContent"], json!({"command": command, "scope": scope.as_str()}));
        assert!(body(&call(&mut s, "describe_command", json!({"command":read}))).get("allowed").is_none());
        let executed = call(&mut s, "execute", json!({"command":REFILL_ZONES,"params":{}}));
        assert_eq!(executed["structuredContent"]["error"]["code"] == "out_of_scope", refused, "{executed}");
    }
}

/// Discovery and inspection expose the same immutable scope. Both return modes refuse the
/// edit as a coded tool failure, and the same connection remains able to read afterwards.
#[test]
fn headless_read_only_reports_scope_and_refuses_edits_in_both_modes() {
    let mut editor = Session::default();
    editor.apply("project.new", &json!({"name":"Review fixture"})).unwrap();
    let mut s = Server::new(Box::new(Headless::with_scope(pcbcraft_engine::SessionScope::ReadOnly, editor.snapshot())));
    let listed = call(&mut s, "list_commands", json!({"filter":"project.rename","detail":true}));
    assert_eq!(listed["structuredContent"]["scope"], "read_only");
    let described = call(&mut s, "describe_command", json!({"command":"project.rename"}));
    assert_eq!(body(&described), body(&listed)[0]);
    let scope = json!({"scope":"read_only"});
    assert_eq!(described["structuredContent"], json!({"command": body(&listed)[0], "scope":"read_only"}));
    assert_eq!(described["content"][1]["text"], scope.to_string());
    let before = body(&call(&mut s, "inspect_project", json!({})));
    assert_eq!(before["scope"], "read_only");
    let version = pcbcraft_engine::command_api::COMMAND_API_VERSION;
    for inspect in [true, false] {
        let mut args = json!({"command":"project.rename","params":{"name":"Refuse this"},"inspect":inspect,"version":version + 1});
        let mismatch = call(&mut s, "execute", args.clone());
        assert_eq!(mismatch["isError"], true);
        assert_eq!(mismatch["structuredContent"]["error"]["code"], "version_mismatch");
        args["version"] = json!(version);
        let result = call(&mut s, "execute", args);
        let error = &result["structuredContent"]["error"];
        assert_eq!(result["isError"], true);
        assert_eq!(error["code"], "out_of_scope");
        assert_eq!(error["details"], json!({"command":"project.rename","scope":"read_only"}));
    }
    let query = body(&call(&mut s, "execute", json!({"command":"project.export_netlist","inspect":false})));
    assert_eq!(query["revision"], before["revision"]);
    assert!(query["netlist"].is_object());
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), before);
}

#[test]
fn headless_read_only_checks_heights_without_project_inspection() {
    let mut editor = Session::default();
    editor.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut server = Server::new(Box::new(Headless::with_scope(pcbcraft_engine::SessionScope::ReadOnly, editor.snapshot())));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let args = json!({"command":pcbcraft_engine::CHECK_HEIGHTS,"params":{"max_nm":2_000_000,"heights":{}},"inspect":false});
    let result = body(&call(&mut server, "execute", args));
    assert_eq!(result["height_check"]["rows"], json!([]));
    assert_eq!(result["height_check"]["board"]["board"], before["project"]["boards"][0]["id"]);
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
}

/// A read-only headless session reports an adopted assessment offline and admits the exact
/// source lookup, while adoption is refused in both return modes. Project and history stay unchanged.
#[test]
fn headless_read_only_runs_lifecycle_reads_and_refuses_adoption() {
    use pcbcraft_engine::library::{
        parts::Reference,
        sources::{
            Key, Kind, LOAD,
            lifecycle::{ADOPT, Assertion, FORMAT, INSPECT, LOOKUP, Policy, Provenance},
        },
    };
    let assertion = Assertion {
        format: FORMAT.into(),
        address: Reference { library: "parts-demo".into(), id: "resistor-assessment".into(), revision: 1 },
        target: Key { library: "parts-demo".into(), kind: Kind::Symbol, id: "resistor".into(), revision: 1 },
        scheme: Policy::standard().scheme,
        state: "released".into(),
        reason: "Drawing review completed".into(),
        provenance: Provenance { publisher: "Native Parts Demo".into() },
    };
    let documents = json!({
        "library.json":include_str!("../../../examples/native-parts/library.json"),
        "symbols/resistor.json":include_str!("../../../examples/native-parts/symbols/resistor.json"),
        "footprints/resistor-0603.json":include_str!("../../../examples/native-parts/footprints/resistor-0603.json"),
        "categories/resistor.json":include_str!("../../../examples/native-parts/categories/resistor.json"),
        "parts/resistor.json":include_str!("../../../examples/native-parts/parts/resistor.json"),
        "lifecycle-assertions/resistor-assessment.r1.json":assertion.encode().unwrap()
    });
    let address = json!({"library":"parts-demo","assertion":"resistor-assessment","assertion_revision":1});
    let mut editor = Session::default();
    editor.apply("project.new", &json!({"name":"Review fixture"})).unwrap();
    editor.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let mut adopt = address.clone();
    adopt["digest"] = json!(assertion.digest().unwrap());
    adopt["expected_revision"] = json!(editor.revision());
    editor.apply(ADOPT, &adopt).unwrap();
    let mut s = Server::new(Box::new(Headless::with_scope(pcbcraft_engine::SessionScope::ReadOnly, editor.snapshot())));
    let before = body(&call(&mut s, "inspect_project", json!({})));
    assert_eq!(before["scope"], "read_only");
    let inspected = body(&call(&mut s, "execute", json!({"command":INSPECT,"inspect":false,"params":{}})));
    assert_eq!(inspected["revision"], before["revision"]);
    assert_eq!(inspected["assessments"], json!([{"assertion":assertion,"disposition":"released"}]));
    // This host loaded no publisher source, so the admitted lookup reports the absent revision.
    let lookup = call(&mut s, "execute", json!({"command":LOOKUP,"inspect":false,"params":address}));
    assert_eq!(lookup["isError"], true);
    assert_eq!(lookup["structuredContent"]["error"]["code"], "invalid_params");
    adopt["expected_revision"] = before["revision"].clone();
    for inspect in [true, false] {
        let refused = call(&mut s, "execute", json!({"command":ADOPT,"params":adopt,"inspect":inspect}));
        assert_eq!(refused["isError"], true);
        assert_eq!(refused["structuredContent"]["error"]["code"], "out_of_scope");
        assert_eq!(refused["structuredContent"]["error"]["details"], json!({"command":ADOPT,"scope":"read_only"}));
    }
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), before);
    // The same MCP session dispatch returns the exact content when the read-only host holds the source.
    let mut reader = Session::with_scope(pcbcraft_engine::SessionScope::ReadOnly);
    reader.open_snapshot(editor.snapshot().unwrap());
    let source = pcbcraft_engine::library::sources::NativeSource::load(&serde_json::from_value(documents).unwrap()).unwrap();
    reader.install_library_source("demo", std::sync::Arc::new(source)).unwrap();
    let inspected = reader.inspect();
    let request = json!({"command":LOOKUP,"params":address,"inspect":false});
    let found = crate::backend::call_session(&mut reader, "engine.execute", &request).unwrap();
    assert_eq!(found, json!({"assertion":assertion,"digest":assertion.digest().unwrap()}));
    assert_eq!(reader.inspect(), inspected);
}

/// A read-only headless session admits the assembly orientation check in both return modes,
/// with the same report as an editing session, and leaves the project, revision and undo and
/// redo history unchanged.
#[test]
fn headless_read_only_runs_the_assembly_check_without_changing_anything() {
    use pcbcraft_engine::{CHECK_ASSEMBLY, SessionScope};
    let mut editor = Session::default();
    editor.apply("project.new", &json!({"name":"Review fixture","create_board":true})).unwrap();
    let mut control = Server::new(Box::new(Headless::with_scope(SessionScope::Edit, editor.snapshot())));
    let mut s = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, editor.snapshot())));
    let before = body(&call(&mut s, "inspect_project", json!({})));
    assert_eq!(before["scope"], "read_only");
    assert_eq!(before["can_undo"], false);
    assert_eq!(before["can_redo"], false);
    let board = before["project"]["boards"][0]["id"].clone();
    assert!(board.is_string(), "{before}");
    for (params, inspect) in [(json!({}), false), (json!({"board":board}), false), (json!({"board":board}), true)] {
        let args = json!({"command":CHECK_ASSEMBLY,"params":params,"inspect":inspect});
        let response = call(&mut s, "execute", args.clone());
        assert_ne!(response["isError"], true, "{response}");
        let result = body(&response);
        assert_eq!(result["revision"], before["revision"]);
        assert_eq!(result["assembly_check"]["board"], json!({"project":before["project"]["id"],"board":board}));
        assert_eq!(result["assembly_check"], body(&call(&mut control, "execute", args))["assembly_check"]);
        assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), before);
    }
}

/// A read-only headless session runs the layer-group query without changing the revision,
/// the project or its Undo history.
#[test]
fn headless_read_only_inspects_layer_groups() {
    let mut editor = Session::default();
    editor.apply("project.new", &json!({"create_board":true})).unwrap();
    editor.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":editor.revision()})).unwrap();
    let mut s = Server::new(Box::new(Headless::with_scope(pcbcraft_engine::SessionScope::ReadOnly, editor.snapshot())));
    let before = body(&call(&mut s, "inspect_project", json!({})));
    assert_eq!(before["scope"], "read_only");
    let result = call(&mut s, "execute", json!({"command":pcbcraft_engine::INSPECT_LAYER_GROUPS,"inspect":false}));
    assert_ne!(result["isError"], true, "{result}");
    let query = body(&result);
    assert_eq!(query["revision"], before["revision"]);
    assert_eq!(query["layer_groups"]["outer"].as_array().unwrap().len(), 2);
    assert_eq!(query["layer_groups"]["inner"].as_array().unwrap().len(), 2);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), before);
}

/// Headless MCP exposes the same outline report, dry-run behavior and topology refusal
/// as the editor command, without changing the stored board on a failed request.
#[test]
fn headless_selected_outline_validates_and_preserves_sources() {
    use pcbcraft_engine::{ADD_DRAWING, INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, SET_OUTLINE_FROM_DRAWINGS, SessionScope};
    let mut editor = Session::default();
    editor.apply("project.new", &json!({"create_board":true})).unwrap();
    editor.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":editor.revision()})).unwrap();
    let mut setup = json!(editor.project().unwrap().board_setup().unwrap());
    let layer = "00000000-0000-0000-0000-00006d656368";
    setup["layers"].as_array_mut().unwrap().push(json!({"id":layer,"name":"Mechanical 1","purpose":"mechanical"}));
    editor.apply(SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":editor.revision()})).unwrap();
    let p = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
    for points in [
        [p(0, 0), p(10_000_000, 0), p(10_000_000, 10_000_000), p(0, 10_000_000)],
        [p(0, 0), p(10_000_000, 10_000_000), p(0, 10_000_000), p(10_000_000, 0)],
    ] {
        editor
            .apply(ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"stroke_nm":150_000,"expected_revision":editor.revision()}))
            .unwrap();
    }
    let view = editor.project().unwrap().boards().next().unwrap();
    let board = editor.project().unwrap().board_target().unwrap().board;
    let id = |second_y| view.drawings().into_iter().find(|d| d.layer.to_string() == layer && d.points[1].y_nm == second_y).unwrap().id;
    let (square, bow_tie) = (id(0), id(10_000_000));
    let mut server = Server::new(Box::new(Headless::with_scope(SessionScope::Edit, editor.snapshot())));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let args = |drawing, dry_run| json!({"command":SET_OUTLINE_FROM_DRAWINGS,"inspect":false,"params":{"board":board,"drawings":[drawing],"dry_run":dry_run,"expected_revision":before["revision"]}});
    let refused = call(&mut server, "execute", args(bow_tie, false));
    assert_eq!(refused["isError"], true);
    assert!(refused["structuredContent"]["error"]["message"].as_str().unwrap().contains("crosses or overlaps itself"));
    let preview = body(&call(&mut server, "execute", args(square, true)));
    assert_eq!(preview["outline_from_drawings"]["dry_run"], true);
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    let applied = body(&call(&mut server, "execute", args(square, false)));
    assert_eq!(applied["outline_from_drawings"]["dry_run"], false);
    assert_eq!(applied["outline_from_drawings"]["loops"], preview["outline_from_drawings"]["loops"]);
    assert_eq!(applied["revision"], json!(before["revision"].as_u64().unwrap() + 1));
}

/// A read-only MCP session runs the library check in both return modes. The report is the
/// engine checker's report for the same capture, and the project is unchanged afterwards.
#[test]
fn library_check_is_read_only_and_matches_engine_report() {
    use pcbcraft_engine::library::{
        check::{self, Capture},
        parts::{Package, Reference},
        sources::{Catalog, Documents},
    };
    let mut editor = Session::default();
    editor.apply("project.new", &json!({"name":"Review fixture"})).unwrap();
    let mut s = Server::new(Box::new(Headless::with_scope(pcbcraft_engine::SessionScope::ReadOnly, editor.snapshot())));
    let reference = |id: &str, revision| Reference { library: "basic-components".into(), id: id.into(), revision };
    let mut record = pcbcraft_engine::part_authoring::Record::new_part(reference("connector", 4)).unwrap();
    if let pcbcraft_engine::part_authoring::Record::Part(part) = &mut record {
        part.packages.insert(
            "header".into(),
            Package {
                model: None,
                name: "Header".into(),
                footprint: reference("header-1x02-254", 3),
                mapping: [("1".into(), vec!["1".into()])].into(),
                unconnected_pads: Vec::new(),
            },
        );
    }
    let manifest = pcbcraft_engine::authoring::publishing::new_library("check-workshop", "Check workshop", "MIT OR Apache-2.0").unwrap();
    let documents = Documents::from([("library.json".into(), manifest)]);
    let expected = check::check(&Capture::from_part_record(&record, &documents, &Catalog::bundled()).unwrap());
    assert_eq!(expected.findings().len(), 2, "terminal 2 is unmapped and pad 2 is unaccounted");
    let before = body(&call(&mut s, "inspect_project", json!({})));
    for inspect in [false, true] {
        let params = json!({"documents":documents,"record":record});
        let result = call(&mut s, "execute", json!({"command":check::CHECK,"params":params,"inspect":inspect}));
        assert_ne!(result["isError"], true, "{result}");
        assert_eq!(body(&result), serde_json::to_value(&expected).unwrap(), "inspect {inspect}");
    }
    let item = pcbcraft_engine::authoring::Item::new(pcbcraft_engine::authoring::Kind::Footprint).unwrap();
    let params = json!({"documents":{},"item":item});
    for inspect in [false, true] {
        let result = call(&mut s, "execute", json!({"command":check::CHECK,"params":params,"inspect":inspect}));
        assert_ne!(result["isError"], true, "{result}");
        let report = body(&result);
        assert_eq!(report["totals"]["footprint.courtyard.missing"], 1);
        assert_eq!(report["findings"][0]["subject"]["kind"], "footprint");
        assert_eq!(report["findings"][0]["subject"]["source"]["kind"], "draft");
        assert_eq!(report["blocks_publish"], false);
    }
    // Explicitly select one ordinary surface pad to exercise paste options on a draft
    // without relying on the largest-pad heuristic or a particular bundled footprint.
    let paste_params = json!({"documents":{},"item":item,"paste":{"exposed_pads":{(item.id.clone()):["1"]}},
        "stage":"publish","severity":{"paste.pad.coverage":"error"}});
    let direct = editor.execute(check::CHECK, &paste_params).unwrap();
    assert_eq!(direct["totals"]["paste.pad.coverage"], 1);
    assert_eq!(direct["blocks_publish"], true);
    let result = call(&mut s, "execute", json!({"command":check::CHECK,"params":paste_params}));
    assert_eq!(body(&result), direct);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), before);
}

/// A failed headless tool call keeps its message as the first text part and adds the published
/// code and details, as a second text part and as the structured result.
#[test]
fn failures_carry_published_codes_and_details() {
    use pcbcraft_engine::error_codes::ErrorCode;
    let mut s = server();
    let created = body(&call(&mut s, "execute", json!({"command": "project.new"})));
    let revision = created["revision"].as_u64().unwrap();
    let code = |result: &Value, reason: &str| {
        assert_eq!(result["isError"], true, "{result}");
        let error = &result["structuredContent"]["error"];
        let second: Value = serde_json::from_str(result["content"][1]["text"].as_str().unwrap()).unwrap();
        assert_eq!(second, result["structuredContent"]);
        assert_eq!(result["content"][0]["text"], error["message"]);
        assert!(error["message"].as_str().unwrap().contains(reason), "{result}: expected {reason:?}");
        assert!(error["details"].is_object(), "{result}");
        let code = error["code"].as_str().unwrap().to_owned();
        assert!(ErrorCode::parse(&code).is_some(), "{code} is not published");
        code
    };
    let nothing = call(&mut s, "execute", json!({"command": "edit.redo"}));
    assert_eq!(code(&nothing, "nothing to redo"), "unavailable");
    let params = json!({"x_nm": 0, "y_nm": 0, "expected_revision": revision + 3});
    let stale = call(&mut s, "execute", json!({"command": PLACE_RESISTOR, "params": params}));
    assert_eq!(code(&stale, "project changed"), "stale_revision");
    assert_eq!(stale["structuredContent"]["error"]["details"], json!({"current_revision": revision}));
    assert_eq!(stale["content"][0]["text"], format!("project changed, inspect the current revision ({revision}) and retry"));
    let extra = call(&mut s, "execute", json!({"command": PLACE_RESISTOR, "params": {"pin": 1}}));
    assert_eq!(code(&extra, "has no parameter `pin`"), "invalid_params");
    assert_eq!(code(&call(&mut s, "execute", json!({"command": "schematic.nothing"})), "unknown command `schematic.nothing`"), "unknown_command");
    assert_eq!(
        code(&call(&mut s, "execute", json!({"command": "view.fit", "params": {"view": 0}})), "this MCP session has none"),
        "needs_live_editor"
    );
    let import = json!({"command": "app.library_import_model", "params": {"source": "workshop", "path": "/tmp/box.step"}});
    assert_eq!(code(&call(&mut s, "execute", import), "this MCP session has none"), "needs_live_editor");
    assert_eq!(code(&call(&mut s, "inspect_editor", json!({})), "this MCP session has none"), "needs_live_editor");
    assert_eq!(code(&call(&mut s, "cross_probe", json!({})), "provide either a terminal or a pad"), "invalid_params");
    assert_eq!(body(&call(&mut s, "inspect_project", json!({})))["revision"], revision);
}

/// Constructed failures retain an object of details and engine failures retain their revision.
#[test]
fn failure_details_are_objects() {
    use crate::Failure;
    use pcbcraft_engine::{CommandError, error_codes::ErrorCode};
    let details = serde_json::Map::from_iter([("current_revision".into(), json!(u64::MAX))]);
    let failure = Failure::new(ErrorCode::StaleRevision, "project changed").with_details(details.clone());
    assert_eq!(failure.details(), &Value::Object(details));
    assert!(Failure::new(ErrorCode::Unavailable, "nothing to undo").details().is_object());
    let from_engine = Failure::from(CommandError::StaleRevision { current: u64::MAX });
    assert_eq!(from_engine.code(), "stale_revision");
    assert_eq!(from_engine.details(), &json!({"current_revision": u64::MAX}));
}

/// The transport accepts a complete JSON frame at EOF without its newline. A send failure
/// after the JSON bytes, before the newline, therefore cannot establish that nothing ran.
#[test]
fn a_complete_request_at_eof_can_execute_without_a_newline() {
    let request = json!({"method": "engine.execute", "params": {"command": "project.new", "params": {"name": "EOF request"}}});
    let bytes = serde_json::to_vec(&request).unwrap();
    let frame = craft_control::read_frame(&mut Cursor::new(&bytes), bytes.len()).unwrap().unwrap();
    let craft_control::Frame::Message(delivered) = frame else { panic!("request should fit") };
    assert_eq!(delivered, bytes);
    let delivered: Value = serde_json::from_slice(&delivered).unwrap();
    let mut session = Session::default();
    crate::backend::call_session(&mut session, delivered["method"].as_str().unwrap(), &delivered["params"]).unwrap();
    assert_eq!(session.project().unwrap().name, "EOF request");
}

/// Discovery distinguishes a typo in an editor's catalog from a headless-only limitation.
#[test]
fn describe_command_distinguishes_live_typos_from_headless_refusals() {
    struct LiveCatalog;
    impl crate::Backend for LiveCatalog {
        fn call(&mut self, method: &str, _: Value) -> Result<Value, crate::Failure> {
            assert_eq!(method, "engine.commands");
            Ok(json!([{"id":"view.fit"}]))
        }
        fn has_live_editor(&self) -> bool {
            true
        }
        fn describe(&self) -> String {
            "a live catalog fixture".into()
        }
    }
    let mut live = Server::new(Box::new(LiveCatalog));
    let mut headless = server();
    let ok = call(&mut live, "describe_command", json!({"command":"view.fit"}));
    assert_eq!(body(&ok)["id"], "view.fit");
    let expect_refusal = |server: &mut Server, id: &str, code: &str, reason: &str| {
        let refused = call(server, "describe_command", json!({"command":id}));
        assert_eq!(refused["isError"], true, "{refused}");
        assert_eq!(refused["structuredContent"]["error"]["code"], code, "{refused}");
        assert!(refused["content"][0]["text"].as_str().unwrap().contains(reason), "{refused}");
    };
    expect_refusal(&mut live, "view.no_such_command", "unknown_command", "unknown command `view.no_such_command`");
    for id in ["view.fit", "view.no_such_command"] {
        expect_refusal(&mut headless, id, "needs_live_editor", "acts on an open PCBCraft editor window");
    }
}

/// A host-supplied writer gives headless sessions `file.save_as`: it receives the snapshot, the
/// destination (an archive name gains `.pc`) and the encoding, and is never reached by invalid
/// params, a read-only session or a session without a project. Without a writer it stays refused.
#[test]
fn headless_save_as_reaches_only_the_host_writer() {
    use pcbcraft_engine::{SessionScope, persistence::Encoding};
    use std::sync::{Arc, Mutex};
    let written = Arc::new(Mutex::new(Vec::new()));
    let writer = |scope: SessionScope, project: Option<Arc<pcbcraft_engine::Project>>| {
        let written = Arc::clone(&written);
        let save_as = crate::SaveAs::new(move |project: Arc<pcbcraft_engine::Project>, path, encoding| {
            written.lock().unwrap().push((project.name.clone(), path, encoding));
            Ok(())
        });
        Server::new(Box::new(Headless::with_scope(scope, project).with_save_as(save_as)))
    };
    let mut editor = Session::default();
    editor.execute("project.new", &json!({"name": "Headless copy"})).unwrap();
    let base = std::env::temp_dir().join("headless-copy");
    let save = |server: &mut Server, params: Value| call(server, "execute", json!({"command": "file.save_as", "params": params}));

    let mut edit = writer(SessionScope::Edit, editor.snapshot());
    let reply = body(&save(&mut edit, json!({"path": base, "format": "archive"})));
    let archive = base.with_file_name("headless-copy.pc");
    assert_eq!((&reply["path"], &reply["format"]), (&json!(archive.display().to_string()), &json!("archive")));
    assert!(reply["revision"].is_u64(), "{reply}");
    body(&save(&mut edit, json!({"path": base, "format": "folder"})));
    for bad in [
        json!({"path": "relative", "format": "folder"}),
        json!({"path": base, "format": "zip"}),
        json!({"path": base}),
        json!({"path": base, "format": "folder", "x": 1}),
    ] {
        assert_eq!(save(&mut edit, bad.clone())["structuredContent"]["error"]["code"], "invalid_params", "{bad}");
    }
    // A call pinned to another command API version is refused before the writer runs.
    let version = pcbcraft_engine::command_api::COMMAND_API_VERSION;
    let pinned = call(&mut edit, "execute", json!({"command": "file.save_as", "version": version + 1, "params": {"path": base, "format": "folder"}}));
    assert_eq!(pinned["structuredContent"]["error"]["code"], "version_mismatch", "{pinned}");
    let described = call(&mut edit, "describe_command", json!({"command": "file.save_as"}));
    assert_eq!(body(&described)["params"]["required"], json!(["path", "format"]));
    let refused = save(&mut writer(SessionScope::ReadOnly, editor.snapshot()), json!({"path": base, "format": "folder"}));
    assert_eq!(refused["structuredContent"]["error"]["code"], "out_of_scope", "{refused}");
    let empty = save(&mut writer(SessionScope::Edit, None), json!({"path": base, "format": "folder"}));
    assert_eq!(empty["structuredContent"]["error"]["code"], "unavailable", "{empty}");
    assert_eq!(
        *written.lock().unwrap(),
        [("Headless copy".to_owned(), archive, Encoding::Zip), ("Headless copy".to_owned(), base.clone(), Encoding::Json)]
    );
    let plain = save(&mut server(), json!({"path": base, "format": "folder"}));
    assert_eq!(plain["structuredContent"]["error"]["code"], "needs_live_editor", "{plain}");
}

/// A host-supplied store gives headless sessions `file.local_versions` and
/// `file.restore_local_version`. Invalid params, a read-only session and a session without a
/// project never reach it, the session's revision stays, and without it both stay refused.
#[test]
fn headless_local_versions_reach_only_the_host_store() {
    use pcbcraft_engine::{Project, SessionScope, persistence::Encoding};
    use std::sync::{Arc, Mutex};
    let calls = Arc::new(Mutex::new(Vec::new()));
    let store = |scope: SessionScope, project: Option<Arc<Project>>| {
        let (listed, written) = (Arc::clone(&calls), Arc::clone(&calls));
        let versions = crate::LocalVersions::new(
            move |project: &Project| {
                listed.lock().unwrap().push(format!("list {}", project.name));
                Ok(json!([{"id": "a", "saved_until": 1, "format": "archive"}]))
            },
            move |project: &Project, id: &str, destination: &std::path::Path, as_folder: bool| {
                written.lock().unwrap().push(format!("write {} {} {} {as_folder}", project.name, &id[..1], destination.display()));
                Ok(if as_folder { Encoding::Json } else { Encoding::Zip })
            },
        );
        Server::new(Box::new(Headless::with_scope(scope, project).with_local_versions(versions)))
    };
    let mut editor = Session::default();
    editor.execute("project.new", &json!({"name": "Local"})).unwrap();
    let base = std::env::temp_dir().join("local-version-copy");
    let id = "a".repeat(64);
    let run = |server: &mut Server, command: &str, params: Value| call(server, "execute", json!({"command": command, "params": params}));
    let restore = "file.restore_local_version";

    let mut edit = store(SessionScope::Edit, editor.snapshot());
    let listed = body(&run(&mut edit, "file.local_versions", json!({})));
    assert_eq!(listed, json!({"versions": [{"id": "a", "saved_until": 1, "format": "archive"}]}));
    let kept = body(&run(&mut edit, restore, json!({"id": id, "destination": base})));
    assert_eq!((&kept["path"], &kept["format"]), (&json!(base.display().to_string()), &json!("archive")));
    let folder = body(&run(&mut edit, restore, json!({"id": id, "destination": base, "as_folder": true})));
    assert_eq!((&folder["format"], &folder["revision"]), (&json!("folder"), &kept["revision"]));
    for bad in [
        json!({"id": id.to_uppercase(), "destination": base}),
        json!({"id": id, "destination": "relative"}),
        json!({"id": id, "destination": base, "as_folder": 1}),
        json!({"id": id, "destination": base, "x": 1}),
    ] {
        assert_eq!(run(&mut edit, restore, bad.clone())["structuredContent"]["error"]["code"], "invalid_params", "{bad}");
    }
    let version = pcbcraft_engine::command_api::COMMAND_API_VERSION + 1;
    let pinned = call(&mut edit, "execute", json!({"command": "file.local_versions", "version": version}));
    assert_eq!(pinned["structuredContent"]["error"]["code"], "version_mismatch", "{pinned}");
    for (mut server, code) in [
        (store(SessionScope::ReadOnly, editor.snapshot()), "out_of_scope"),
        (store(SessionScope::Edit, None), "unavailable"),
        (server(), "needs_live_editor"),
    ] {
        for (command, params) in [("file.local_versions", json!({})), (restore, json!({"id": id, "destination": base}))] {
            let refused = run(&mut server, command, params);
            assert_eq!(refused["structuredContent"]["error"]["code"], code, "{refused}");
        }
    }
    let base = base.display();
    assert_eq!(*calls.lock().unwrap(), ["list Local".to_owned(), format!("write Local a {base} false"), format!("write Local a {base} true")]);
}

/// A host-supplied in-place writer gives headless sessions `file.save`: it receives the current
/// snapshot, and the session adopts what was written without a new revision. Parameters, a
/// read-only session and a session without a project are refused before the writer; a writer's
/// refusal reaches the agent with its code. Without a writer `file.save` stays refused.
#[test]
fn headless_save_reaches_only_the_host_writer() {
    use pcbcraft_engine::{SessionScope, persistence::Encoding};
    use std::sync::{Arc, Mutex};
    let written = Arc::new(Mutex::new(Vec::new()));
    let path = std::env::temp_dir().join("headless-save");
    let writer = |scope: SessionScope, project: Option<Arc<pcbcraft_engine::Project>>, refuse: bool| {
        let (written, path) = (Arc::clone(&written), path.clone());
        let save = crate::Save::new(move |project: Arc<pcbcraft_engine::Project>| {
            if refuse {
                return Err(crate::Failure::new(pcbcraft_engine::error_codes::ErrorCode::Unavailable, "changed on disk"));
            }
            written.lock().unwrap().push(project.name.clone());
            Ok(crate::SavedProject { snapshot: project, path: path.clone(), encoding: Encoding::Zip })
        });
        Server::new(Box::new(Headless::with_scope(scope, project).with_save(save)))
    };
    let mut editor = Session::default();
    editor.execute("project.new", &json!({"name": "Headless save"})).unwrap();
    let save = |server: &mut Server, params: Value| call(server, "execute", json!({"command": "file.save", "params": params}));

    let mut edit = writer(SessionScope::Edit, editor.snapshot(), false);
    let listed = body(&call(&mut edit, "list_commands", json!({"filter": "file.save"})));
    assert!(listed.as_array().unwrap().iter().any(|command| command["id"] == crate::SAVE), "{listed}");
    for request in [json!({"command": "file.save", "params": {}}), json!({"command": "file.save"})] {
        let reply = body(&call(&mut edit, "execute", request));
        assert_eq!((&reply["path"], &reply["format"]), (&json!(path.display().to_string()), &json!("archive")));
        assert!(reply["revision"].is_u64(), "{reply}");
    }
    let extra = save(&mut edit, json!({"path": "/tmp/x"}));
    assert_eq!(extra["structuredContent"]["error"]["code"], "invalid_params", "{extra}");
    let refused = save(&mut writer(SessionScope::ReadOnly, editor.snapshot(), false), json!({}));
    assert_eq!(refused["structuredContent"]["error"]["code"], "out_of_scope", "{refused}");
    let empty = save(&mut writer(SessionScope::Edit, None, false), json!({}));
    assert_eq!(empty["structuredContent"]["error"]["code"], "unavailable", "{empty}");
    let stale = save(&mut writer(SessionScope::Edit, editor.snapshot(), true), json!({}));
    assert_eq!(stale["structuredContent"]["error"]["code"], "unavailable", "{stale}");
    assert_eq!(*written.lock().unwrap(), ["Headless save".to_owned(), "Headless save".to_owned()]);
    let plain = save(&mut server(), json!({}));
    assert_eq!(plain["structuredContent"]["error"]["code"], "needs_live_editor", "{plain}");
}

/// `ui.screenshot` reaches the agent as MCP image content, followed by what the picture shows
/// without the base64 text; a headless session refuses it as needing a live editor.
#[test]
fn a_screenshot_is_returned_as_image_content() {
    struct LiveWindow;
    impl crate::Backend for LiveWindow {
        fn call(&mut self, method: &str, params: Value) -> Result<Value, crate::Failure> {
            assert_eq!((method, &params["command"]), ("engine.execute", &json!("ui.screenshot")));
            Ok(json!({"schema":"pcbcraft-ui/1","window":0,"width":2,"height":1,"view":null,"mime_type":"image/png","png_base64":"iVBORw0KGgo="}))
        }
        fn has_live_editor(&self) -> bool {
            true
        }
        fn describe(&self) -> String {
            "a live window fixture".into()
        }
    }
    let mut live = Server::new(Box::new(LiveWindow));
    let shot = call(&mut live, "execute", json!({"command":"ui.screenshot","params":{"window":0}}));
    assert_eq!(shot["content"][0], json!({"type":"image","data":"iVBORw0KGgo=","mimeType":"image/png"}), "{shot}");
    let about: Value = serde_json::from_str(shot["content"][1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(about, json!({"schema":"pcbcraft-ui/1","window":0,"width":2,"height":1,"view":null}));
    assert_eq!(shot["structuredContent"], about);
    let refused = call(&mut server(), "execute", json!({"command":"ui.screenshot","params":{"window":0}}));
    assert_eq!(refused["structuredContent"]["error"]["code"], "needs_live_editor", "{refused}");
}

/// MCP omission reaches the direct empty-map convention; explicit null fails tool validation.
#[test]
fn execute_omission_and_null_differ_at_the_mcp_boundary() {
    let mut server = server();
    let omitted = call(&mut server, "execute", json!({"command":"project.new"}));
    assert!(body(&omitted)["project"].is_object(), "{omitted}");
    let explicit = rpc(&mut server, "tools/call", json!({"name":"execute","arguments":{"command":"project.new","params":null}}));
    assert_eq!(explicit["error"]["code"], -32602, "{explicit}");
    assert!(explicit.get("result").is_none(), "{explicit}");
}

/// Live error replies preserve valid codes and object details, with unavailable as the legacy
/// fallback. The closed-port fixture reports a connection failure with the selected port.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn live_replies_keep_their_codes() {
    use crate::{Backend, Failure};
    let coded = json!({"error": "project changed", "code": "stale_revision", "details": {"current_revision": 4}});
    let failure = Failure::from_reply(&coded, "project changed");
    assert_eq!((failure.code(), failure.message()), ("stale_revision", "project changed"));
    assert_eq!(failure.details(), &json!({"current_revision": 4}));
    let newer = Failure::from_reply(&json!({"error": "x", "code": "future_code"}), "x");
    assert_eq!(newer.code(), "future_code");
    for details in [Value::Null, json!([1]), json!(7), json!("revision"), json!(true)] {
        let failure = Failure::from_reply(&json!({"code": "stale_revision", "details": details}), "project changed");
        assert_eq!(failure.code(), "stale_revision");
        assert_eq!(failure.message(), "project changed");
        assert_eq!(failure.details(), &json!({}));
    }
    for reply in [
        json!({"error": "busy"}),
        json!({"error": "x", "code": 7}),
        json!({"error": "x", "code": "Not Found"}),
        json!({"error": "x", "code": ""}),
        json!({"error": "x", "code": "_found"}),
        json!({"error": "x", "details": [1]}),
    ] {
        let failure = Failure::from_reply(&reply, "x");
        assert_eq!(failure.code(), "unavailable", "{reply}");
        assert_eq!(failure.details(), &json!({}));
    }
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut remote = crate::live::Remote::new(port, &"a".repeat(64)).unwrap();
    let refused = remote.call("project.inspect", json!({})).unwrap_err();
    assert_eq!(refused.code(), "connection_failed", "{refused}");
    assert!(refused.message().starts_with(&format!("Could not send request to the PCBCraft editor on port {port}:")), "{refused}");
}

/// A lost, unreadable or unusable reply reports no_reply even when the shared command ran.
/// Acceptance and socket I/O are bounded; the synthetic peer never retries or runs a second edit.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn no_reply_can_follow_an_executed_edit() {
    use crate::Backend;
    use std::{
        io::{BufReader, Write},
        net::TcpListener,
        time::{Duration, Instant},
    };
    let cases: &[(&[u8], &str)] = &[
        (b"", "No reply from the PCBCraft editor. Check the connection and inspect the project before retrying an edit."),
        (b"not json\n", "No reply from the PCBCraft editor. Check the connection and inspect the project before retrying an edit."),
        (b"{}\n", "Invalid reply from the PCBCraft editor"),
        (b"[]\n", "Invalid reply from the PCBCraft editor"),
        (b"7\n", "Invalid reply from the PCBCraft editor"),
        (b"{\"error\":42}\n", "Invalid reply from the PCBCraft editor"),
        (b"{\"result\":null,\"error\":\"ambiguous\"}\n", "Invalid reply from the PCBCraft editor"),
    ];
    for &(reply, reason) in cases {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::scope(|scope| {
            let peer = scope.spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(2);
                let socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(Instant::now() < deadline, "no request reached the synthetic peer");
                            std::thread::yield_now();
                        }
                        Err(error) => panic!("could not accept the synthetic request: {error}"),
                    }
                };
                socket.set_nonblocking(false).unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                socket.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut reader = BufReader::new(socket);
                let frame = craft_control::read_frame(&mut reader, 64 * 1024).unwrap().unwrap();
                let craft_control::Frame::Message(bytes) = frame else { panic!("request should fit") };
                let request: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(request["token"], "a".repeat(64));
                assert_eq!(request["method"], "engine.execute");
                assert_eq!(request["params"]["command"], "project.rename");
                let mut session = Session::default();
                session.apply("project.new", &json!({"name":"Before reply"})).unwrap();
                let before = session.revision();
                crate::backend::call_session(&mut session, request["method"].as_str().unwrap(), &request["params"]).unwrap();
                let after = session.revision();
                let name = session.project().unwrap().name.clone();
                reader.get_mut().write_all(reply).unwrap();
                (before, after, name)
            });
            let mut remote = crate::live::Remote::new(port, &"a".repeat(64)).unwrap();
            let failure = remote.call("engine.execute", json!({"command":"project.rename","params":{"name":"After reply"}})).unwrap_err();
            let (before, after, name) = peer.join().unwrap();
            assert_eq!(failure.code(), "no_reply", "{reply:?}: {failure}");
            assert!(failure.message().starts_with(reason), "{reply:?}: {failure}");
            assert_eq!(failure.details(), &json!({}));
            assert_eq!(after, before + 1);
            assert_eq!(name, "After reply");
        });
    }
}

/// Direct live requests report invalid_request before dispatch for missing methods or command
/// ids; headless dispatch shares command-id validation. Each refusal leaves the session intact.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn invalid_control_requests_leave_the_project_alone() {
    use crate::{Backend, Failure, live::Editor};
    struct OpenSession(Session);
    impl Editor for OpenSession {
        /// Borrow the real command session without another dispatch layer.
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        /// Permit requests so host policy cannot mask request validation.
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        /// This fixture has no window command catalog.
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        /// Inspect the same session used by command dispatch.
        fn inspect(&self) -> Value {
            self.0.inspect()
        }
        /// Window dispatch is outside this fixture's supported methods.
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), Failure> {
            Err(Failure::new(pcbcraft_engine::error_codes::ErrorCode::Unavailable, "no window commands in this fixture"))
        }
    }
    let mut editor = OpenSession(Session::default());
    editor.0.apply("project.new", &json!({"name":"Request validation"})).unwrap();
    let before = editor.0.inspect();
    for (request, reason) in [
        (json!({}), "missing control method"),
        (json!({"method":null}), "missing control method"),
        (json!({"method":7}), "missing control method"),
        (json!({"method":"unknown.control.method"}), "Unknown live control method `unknown.control.method`"),
        (json!({"method":"engine.execute"}), "missing `command`"),
        (json!({"method":"engine.execute","params":{"command":null}}), "missing `command`"),
        (json!({"method":"engine.execute","params":{"command":7}}), "missing `command`"),
    ] {
        let failure = crate::live::call_editor(&mut editor, &request).unwrap_err();
        assert_eq!(failure.code(), "invalid_request", "{request}: {failure}");
        assert_eq!(failure.message(), reason, "{request}");
        assert_eq!(editor.0.inspect(), before);
    }
    let mut headless = Headless::default();
    headless.call("engine.execute", json!({"command":"project.new","params":{"name":"Headless validation"}})).unwrap();
    let before = headless.call("project.inspect", json!({})).unwrap();
    for (method, params, reason) in [
        ("unknown.control.method", json!({}), "unknown method `unknown.control.method`"),
        ("engine.execute", Value::Null, "missing `command`"),
        ("engine.execute", json!({}), "missing `command`"),
        ("engine.execute", json!({"command":null}), "missing `command`"),
        ("engine.execute", json!({"command":7}), "missing `command`"),
    ] {
        let failure = headless.call(method, params).unwrap_err();
        assert_eq!(failure.code(), "invalid_request");
        assert_eq!(failure.message(), reason);
        assert_eq!(headless.call("project.inspect", json!({})).unwrap(), before);
    }
}

#[test]
fn resources_read_the_project_and_catalog() {
    let mut s = server();
    let reply = rpc(&mut s, "resources/read", json!({"uri": "pcbcraft://project"}));
    assert!(reply["result"]["contents"][0]["text"].as_str().unwrap().contains("revision"));
    let reply = rpc(&mut s, "resources/read", json!({"uri": "nope://x"}));
    assert_eq!(reply["error"]["code"], -32002);
}

#[test]
fn serve_answers_each_line_keeps_going_after_junk_and_stays_quiet_for_notifications() {
    let input = concat!(
        "not json\n",
        "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
        "\n",
        "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n",
    );
    let mut output = Vec::new();
    let mut s = server();
    s.serve(Cursor::new(input), &mut output).unwrap();
    assert!(s.is_initialized());
    let lines: Vec<Value> = String::from_utf8(output).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["error"]["code"], -32700);
    assert_eq!(lines[1]["id"], 7);
}

#[test]
fn an_oversized_line_is_refused_in_bounded_space() {
    let mut input = vec![b'x'; (16 << 20) + 1];
    input.extend_from_slice(b"\n{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"ping\"}\n");
    let mut output = Vec::new();
    server().serve(Cursor::new(input), &mut output).unwrap();
    let text = String::from_utf8(output).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].contains("request too large"));
    assert!(lines[1].contains("\"id\":8"));
}

#[test]
fn the_wiring_command_describes_exact_terminal_references() {
    let result = call(&mut server(), "describe_command", json!({"command": CONNECT_PINS}));
    let schema = &body(&result)["params"];
    assert_eq!(schema["properties"]["from"]["type"], "object");
    assert_eq!(schema["properties"]["from"]["required"], json!(["symbol", "terminal"]));
    assert_eq!(schema["properties"]["to"]["properties"]["terminal"]["pattern"], json!("^[A-Za-z0-9+_-]{1,8}$"));
}

/// Bulk command callers may skip inspection and fetch the project separately.
#[test]
fn execute_can_return_only_the_new_revision() {
    let mut server = server();
    let result = call(&mut server, "execute", json!({"command":"project.new", "params":{"name":"Lean"}, "inspect":false}));
    assert_eq!(body(&result), json!({"revision":1}));
    assert_eq!(body(&call(&mut server, "inspect_project", json!({})))["project"]["name"], "Lean");
}

/// Headless `pcb.add_tracks` and `pcb.add_via` name what they created, with or without the
/// inspection: track IDs in path order, layer-change vias in vertex order, and a standalone
/// via. Deleting by those IDs removes exactly them, and Undo removes the route again.
#[test]
fn copper_creation_returns_ids_that_delete_and_undo_accept() {
    use crate::backend::Backend;
    use pcbcraft_engine::board::setup::{LayerPurpose, Side};
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let board = setup.project().unwrap().board_target().unwrap().board;
    let layers = setup.project().unwrap().boards().next().unwrap().layers();
    let copper = |side| layers.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(side)).unwrap().id;
    let (front, back) = (copper(Side::Front), copper(Side::Back));
    let mut headless = Headless::with_project(setup.snapshot().unwrap());
    let mut execute = |command: &str, params: Value, inspect: bool| {
        let mut params = params;
        params["expected_revision"] = headless.call("project.inspect", json!({})).unwrap()["revision"].clone();
        headless.call("engine.execute", json!({"command":command,"params":params,"inspect":inspect})).unwrap()
    };
    let route = execute(
        pcbcraft_engine::ADD_TRACKS,
        json!({"board":board,"layer":front,"width_nm":250_000,"layer_changes":[{"at":1,"layer":back}],
            "points":[{"x_nm":0,"y_nm":0},{"x_nm":1_000_000,"y_nm":0},{"x_nm":1_000_000,"y_nm":1_000_000}]}),
        false,
    );
    let via = execute(pcbcraft_engine::ADD_VIA, json!({"board":board,"at":{"x_nm":5_000_000,"y_nm":5_000_000}}), true);
    assert_eq!(route.as_object().unwrap().len(), 4, "{route}");
    assert!(route["revision"].is_u64(), "{route}");
    assert_eq!(route["replacement_track_ids"], json!([]), "a plain route splits no shoved track");
    let inspected = &via["project"]["boards"][0];
    let tracks = inspected["tracks"].as_array().unwrap();
    let track = |id: &Value| tracks.iter().find(|t| t["id"] == *id).unwrap_or_else(|| panic!("{id} is not on the board"));
    assert_eq!(track(&route["track_ids"][0])["start"], json!({"x_nm":0,"y_nm":0}));
    assert_eq!(track(&route["track_ids"][1])["start"], json!({"x_nm":1_000_000,"y_nm":0}));
    assert_eq!(route["track_ids"].as_array().unwrap().len(), 2);
    let vias = inspected["vias"].as_array().unwrap();
    let via_at = |id: &Value| vias.iter().find(|v| v["id"] == *id).unwrap()["at"].clone();
    assert_eq!(via_at(&route["via_ids"][0]), json!({"x_nm":1_000_000,"y_nm":0}));
    assert_eq!(via_at(&via["via_id"]), json!({"x_nm":5_000_000,"y_nm":5_000_000}));

    let deleted = execute(pcbcraft_engine::DELETE_TRACKS, json!({"board":board,"tracks":[route["track_ids"][1]],"vias":[via["via_id"]]}), true);
    let left = &deleted["project"]["boards"][0];
    assert_eq!(left["tracks"].as_array().unwrap().iter().map(|t| t["id"].clone()).collect::<Vec<_>>(), [route["track_ids"][0].clone()]);
    assert_eq!(left["vias"].as_array().unwrap().iter().map(|v| v["id"].clone()).collect::<Vec<_>>(), [route["via_ids"][0].clone()]);
    for _ in 0..3 {
        headless.call("engine.execute", json!({"command":"edit.undo","params":{}})).unwrap();
    }
    let undone = headless.call("project.inspect", json!({})).unwrap();
    assert_eq!(undone["project"]["boards"][0]["tracks"], json!([]));
    assert_eq!(undone["project"]["boards"][0]["vias"], json!([]));
}

/// `pcb.add_zone` and `pcb.add_drawing` return `zone_id` and `drawing_id` through both the live
/// editor and headless MCP, with or without inspection. Deleting by those IDs removes exactly
/// those objects; Undo brings them back with the same IDs and then removes the additions.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn zone_and_drawing_creation_return_ids_live_and_headless() {
    use crate::{
        Backend, Failure,
        live::{Editor, call_editor},
    };
    use pcbcraft_engine::{ADD_DRAWING, CONNECT_PINS, DELETE_DRAWING, INITIALIZE_BOARD_SETUP, board::setup::LayerPurpose, board::zones};

    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        fn window_commands(&self) -> Vec<Value> {
            Vec::new()
        }
        fn inspect(&self) -> Value {
            Value::Null
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), Failure> {
            Err("not a window command".into())
        }
    }

    let mut setup = Session::default();
    let apply = |session: &mut Session, command: &str, mut params: Value| {
        params["expected_revision"] = json!(session.revision());
        session.apply(command, &params).unwrap();
    };
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    for x in [0, 25_400_000] {
        apply(&mut setup, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
    }
    apply(&mut setup, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
    apply(&mut setup, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let snapshot = setup.snapshot().unwrap();
    let anchor = snapshot.inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    let layers = snapshot.boards().next().unwrap().setup().unwrap().layers().to_vec();
    let copper = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
    let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let points = json!([{"x_nm":-10_000_000,"y_nm":-10_000_000},{"x_nm":40_000_000,"y_nm":-10_000_000},{"x_nm":40_000_000,"y_nm":10_000_000},{"x_nm":-10_000_000,"y_nm":10_000_000}]);

    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = OpenEditor(Session::default());
    live.0.open_snapshot(snapshot);
    /// One MCP backend: a method and its params in, the successful result out.
    type Call<'a> = &'a mut dyn FnMut(&str, Value) -> Value;
    let backends: [Call; 2] = [&mut |method, params| headless.call(method, params).unwrap(), &mut |method, params| {
        call_editor(&mut live, &json!({"method":method,"params":params})).unwrap()
    }];
    for call in backends {
        let mut execute = |command: &str, mut params: Value, inspect: bool| {
            params["expected_revision"] = call("project.inspect", json!({}))["revision"].clone();
            call("engine.execute", json!({"command":command,"params":params,"inspect":inspect}))
        };
        let ids = |inspection: &Value, key: &str| -> Vec<Value> {
            inspection["project"]["boards"][0][key].as_array().unwrap().iter().map(|item| item["id"].clone()).collect()
        };
        let drawing = execute(ADD_DRAWING, json!({"layer":outline,"points":points,"closed":true}), false);
        assert_eq!(drawing.as_object().unwrap().len(), 2, "{drawing}");
        let zone = execute(zones::ADD_ZONE, json!({"layer":copper,"target":{"kind":"derived","anchor":anchor},"points":points}), true);
        assert_eq!(ids(&zone, "zones"), [zone["zone_id"].clone()], "{zone}");
        assert_eq!(ids(&zone, "drawings"), [drawing["drawing_id"].clone()], "{zone}");

        execute(zones::DELETE_ZONES, json!({"zones":[zone["zone_id"]]}), false);
        let deleted = execute(DELETE_DRAWING, json!({"drawing":drawing["drawing_id"]}), true);
        assert!(ids(&deleted, "zones").is_empty() && ids(&deleted, "drawings").is_empty(), "{deleted}");
        for _ in 0..2 {
            call("engine.execute", json!({"command":"edit.undo","params":{}}));
        }
        let restored = call("project.inspect", json!({}));
        assert_eq!(ids(&restored, "zones"), [zone["zone_id"].clone()]);
        assert_eq!(ids(&restored, "drawings"), [drawing["drawing_id"].clone()]);
        for _ in 0..2 {
            call("engine.execute", json!({"command":"edit.undo","params":{}}));
        }
        let undone = call("project.inspect", json!({}));
        assert!(ids(&undone, "zones").is_empty() && ids(&undone, "drawings").is_empty(), "{undone}");
    }
}

/// `schematic.create_sheet` returns `sheet_id` and `sheet_symbol_id`, and
/// `schematic.add_hierarchical_label`, `schematic.place_text` and `schematic.place_symbol` return
/// `label_id`, `text_id` and `symbol_id`, through both the live editor and headless MCP, with or
/// without inspection. The IDs name the objects that inspection shows and address them in the
/// next command; a later reply does not repeat them. `schematic.place_resistor` and the text and
/// label edits that share those handlers gain no ID.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn schematic_creation_returns_ids_live_and_headless() {
    use crate::{
        Backend, Failure,
        live::{Editor, call_editor},
    };
    use pcbcraft_engine::{DELETE_SYMBOL, hierarchy, sheet_text};

    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        fn window_commands(&self) -> Vec<Value> {
            Vec::new()
        }
        fn inspect(&self) -> Value {
            Value::Null
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), Failure> {
            Err("not a window command".into())
        }
    }

    let mut setup = Session::default();
    setup.apply("project.new", &json!({})).unwrap();
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = OpenEditor(Session::default());
    live.0.open_snapshot(snapshot);
    /// One MCP backend: a method and its params in, the successful result out.
    type Call<'a> = &'a mut dyn FnMut(&str, Value) -> Value;
    let backends: [Call; 2] = [&mut |method, params| headless.call(method, params).unwrap(), &mut |method, params| {
        call_editor(&mut live, &json!({"method":method,"params":params})).unwrap()
    }];
    for call in backends {
        let root = call("project.inspect", json!({}))["project"]["sheets"][0]["id"].clone();
        let mut execute = |command: &str, mut params: Value, inspect: bool| {
            params["expected_revision"] = call("project.inspect", json!({}))["revision"].clone();
            let reply = call("engine.execute", json!({"command":command,"params":params,"inspect":inspect}));
            (reply, call("project.inspect", json!({})))
        };
        // The fields a reply adds beyond a plain inspection, after checking that it reports the
        // same revision. An inspected reply carries every inspection field as well.
        let added = |reply: &Value, inspection: &Value| -> Vec<String> {
            assert_eq!(reply["revision"], inspection["revision"]);
            let mut keys: Vec<String> = reply.as_object().unwrap().keys().filter(|key| inspection.get(key.as_str()).is_none()).cloned().collect();
            keys.sort();
            keys
        };
        let sheet_of = |inspection: &Value, id: &Value| -> Value {
            inspection["project"]["sheets"].as_array().unwrap().iter().find(|sheet| sheet["id"] == *id).unwrap()["schematic"].clone()
        };
        let item = |schematic: &Value, key: &str, id: &Value| -> Value {
            schematic[key].as_array().into_iter().flatten().find(|item| item["id"] == *id).cloned().unwrap_or(Value::Null)
        };
        for inspect in [false, true] {
            let name = format!("Child {inspect}");
            let (sheet, after) = execute(hierarchy::CREATE_CHILD, json!({"sheet":root,"name":name,"x_nm":0,"y_nm":0}), inspect);
            assert_eq!(added(&sheet, &after), ["sheet_id", "sheet_symbol_id"], "create_sheet, inspect: {inspect}");
            let block = item(&sheet_of(&after, &root), "sheet_symbols", &sheet["sheet_symbol_id"]);
            assert_eq!(block["child"], sheet["sheet_id"], "inspect: {inspect}");
            // The child of the earlier pass still exists, so the name tells this pass's pair from it.
            let created = after["project"]["sheets"].as_array().unwrap().iter().find(|record| record["id"] == sheet["sheet_id"]).unwrap();
            assert_eq!((&created["name"], &block["name"]), (&json!(name), &json!(name)), "inspect: {inspect}");

            let (label, after) =
                execute(hierarchy::ADD_LABEL, json!({"sheet":sheet["sheet_id"],"name":"IN","direction":"input","x_nm":0,"y_nm":0}), inspect);
            assert_eq!(added(&label, &after), ["label_id"], "add_hierarchical_label, inspect: {inspect}");
            assert_eq!(item(&sheet_of(&after, &sheet["sheet_id"]), "hierarchical_labels", &label["label_id"])["name"], "IN", "inspect: {inspect}");

            let (text, after) = execute(sheet_text::ADD, json!({"sheet":root,"text":"hello","x_nm":0,"y_nm":50_000_000}), inspect);
            assert_eq!(added(&text, &after), ["text_id"], "place_text, inspect: {inspect}");
            assert_eq!(item(&sheet_of(&after, &root), "texts", &text["text_id"])["text"], "hello", "inspect: {inspect}");

            let at = json!({"sheet":root,"definition":"resistor","x_nm":50_800_000,"y_nm":50_800_000});
            let (symbol, after) = execute(PLACE_SYMBOL, at, inspect);
            assert_eq!(added(&symbol, &after), ["symbol_id"], "place_symbol, inspect: {inspect}");
            assert_eq!(item(&sheet_of(&after, &root), "symbols", &symbol["symbol_id"])["kind"], "resistor", "inspect: {inspect}");

            // A resistor placement and edits through the same handlers keep their earlier replies.
            for (command, params) in [
                (PLACE_RESISTOR, json!({"sheet":root,"x_nm":76_200_000,"y_nm":50_800_000})),
                (sheet_text::SET, json!({"sheet":root,"id":text["text_id"],"text":"edited","x_nm":0,"y_nm":50_000_000})),
                (
                    hierarchy::EDIT_LABEL,
                    json!({"sheet":sheet["sheet_id"],"id":label["label_id"],"name":"OUT","direction":"output","x_nm":0,"y_nm":0}),
                ),
            ] {
                let (reply, after) = execute(command, params, inspect);
                assert!(added(&reply, &after).is_empty(), "{command}, inspect: {inspect}");
            }
            // The IDs address the objects in the next command, and a later reply does not repeat them.
            let mut after = after;
            for (command, params) in [
                (hierarchy::MOVE_SHEET, json!({"sheet":root,"id":sheet["sheet_symbol_id"],"x_nm":25_400_000,"y_nm":0})),
                (hierarchy::DELETE_LABEL, json!({"sheet":sheet["sheet_id"],"id":label["label_id"]})),
                (sheet_text::DELETE, json!({"sheet":root,"id":text["text_id"]})),
                (DELETE_SYMBOL, json!({"sheet":root,"symbol":symbol["symbol_id"]})),
            ] {
                let (reply, inspection) = execute(command, params, inspect);
                assert!(added(&reply, &inspection).is_empty(), "{command}, inspect: {inspect}");
                after = inspection;
            }
            let parent = sheet_of(&after, &root);
            assert_eq!(item(&parent, "sheet_symbols", &sheet["sheet_symbol_id"])["at"], json!({"x_nm":25_400_000,"y_nm":0}));
            assert_eq!(item(&sheet_of(&after, &sheet["sheet_id"]), "hierarchical_labels", &label["label_id"]), Value::Null);
            assert_eq!(item(&parent, "texts", &text["text_id"]), Value::Null);
            assert_eq!(item(&parent, "symbols", &symbol["symbol_id"]), Value::Null);
        }
    }
}

/// Catalog, template and parameter queries answer with their own data when inspection is
/// suppressed, exactly as they do with the default inspection. Cancelling a board-update
/// preview is also a read command, but it still answers with only the revision.
#[test]
fn queries_keep_their_results_when_inspection_is_suppressed() {
    let mut server = server();
    body(&call(&mut server, "execute", json!({"command":"project.new","params":{"create_board":true},"inspect":false})));
    for (command, params) in [
        ("library.list_sources", json!({})),
        ("library.search", json!({"kind":"footprint","query":"sot23"})),
        ("template.list", json!({})),
        ("parameter.list", json!({"scope":"project"})),
        ("parameter.resolve", json!({"text":"Sheet ${#}"})),
    ] {
        let inspected = body(&call(&mut server, "execute", json!({"command":command,"params":params})));
        let lean = body(&call(&mut server, "execute", json!({"command":command,"params":params,"inspect":false})));
        assert_eq!(lean, inspected, "{command} lost its result with inspect:false");
    }
    let preview = body(&call(&mut server, "execute", json!({"command":"pcb.preview_update","params":{"expected_revision":1}})));
    let token = preview["board_update_preview"]["plan_token"].clone();
    let cancelled = body(&call(&mut server, "execute", json!({"command":"pcb.cancel_update","params":{"plan_token":token},"inspect":false})));
    assert_eq!(cancelled, json!({"revision":1}));
}

/// Cross-probing follows the saved pin mapping, including an endpoint read from a terminal page.
#[test]
fn cross_probe_follows_the_explicit_pin_to_pad_mapping() {
    let mut server = server();
    for (command, params) in [
        ("project.new", json!({"name":"Links","create_board":true})),
        (PLACE_SYMBOL, json!({"definition":"led", "x_nm":0, "y_nm":0, "expected_revision":1})),
        (
            pcbcraft_engine::PLACE_FOOTPRINT,
            json!({
                "symbol":"symbol-2", "definition":"generic-through-hole-2", "pin_1_pad":2, "x_nm":0, "y_nm":0, "expected_revision":2,
            }),
        ),
    ] {
        let result = call(&mut server, "execute", json!({"command":command, "params":params, "inspect":false}));
        assert_ne!(result["isError"], true);
    }
    let terminal = json!({"symbol":"symbol-2", "terminal":"1"});
    let inspected = body(&call(&mut server, "inspect_project", json!({})));
    let board = inspected["project"]["boards"][0]["id"].clone();
    let pad = json!({"board":board,"footprint":"footprint-3", "pad":"2"});
    assert_eq!(body(&call(&mut server, "cross_probe", json!({"terminal":terminal}))), json!({"pad":pad}));
    let page = body(&call(&mut server, "inspect_project_page", json!({"kind":"terminal","page_size":1})));
    let row = &page["items"][0];
    assert_eq!(row["sheet"], inspected["project"]["sheets"][0]["id"]);
    assert_eq!(row["endpoint"], terminal);
    assert_eq!(body(&call(&mut server, "cross_probe", json!({"terminal":row["endpoint"]}))), json!({"pad":pad}));
    assert_eq!(body(&call(&mut server, "cross_probe", json!({"pad":pad}))), json!({"terminal":terminal}));
    assert_eq!(body(&call(&mut server, "cross_probe", json!({"pad":{"footprint":"footprint-3","pad":"2"}}))), json!({"terminal":terminal}));
    let bad = call(&mut server, "cross_probe", json!({"pad":{"board":"00000000-0000-0000-0000-000000000001","footprint":"footprint-3","pad":"2"}}));
    assert_eq!(bad["isError"], true);
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), inspected);
}

/// Complete correspondence is additive: legacy singular payloads keep their published shape.
#[test]
fn resolve_counterparts_preserves_legacy_cross_probe_and_returns_complete_sets() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    let project = setup.project().unwrap();
    let component = project.components().next().unwrap().id();
    let terminal = project.symbols()[0].terminals()[0].inspect();
    let sheet = project.sheet_target().id();
    let package = setup.project().unwrap().footprint_catalog().into_iter().find(|package| package.id == "sot23").unwrap();
    setup
        .apply(
            pcbcraft_engine::board::assignment::ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":package.library,
        "definition":package.id,"definition_revision":package.revision,"mapping":{"1":["1","3"],"2":"2"},"expected_revision":setup.revision()}),
        )
        .unwrap();
    setup
        .apply(
            pcbcraft_engine::board::assignment::PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":setup.revision()}),
        )
        .unwrap();
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let project_id = before["project"]["id"].clone();
    assert!(project_id.as_str().is_some(), "qualified query inputs must be discoverable through inspection");
    let source = json!({"kind":"terminal","project":project_id,"sheet":sheet,"symbol":terminal["symbol"],"terminal":terminal["terminal"]});
    let params = json!({"source":source,"expected_revision":before["revision"]});
    let response = call(&mut server, "resolve_counterparts", params.clone());
    assert!(response.is_object(), "expected a tool result, got {response}");
    assert_ne!(response["isError"], true, "{response}");
    let result = body(&response);
    assert_eq!(result["format"], "pcbcraft-counterparts/1");
    assert_eq!(result["status"], "resolved");
    assert_eq!(result["pads"].as_array().unwrap().len(), 2);
    assert_eq!(result["terminals"].as_array().unwrap().len(), 1);
    let old = body(&call(&mut server, "cross_probe", json!({"terminal":terminal})));
    assert_eq!(old.as_object().unwrap().len(), 1);
    assert_eq!(old["pad"]["pad"], "1");
    assert_eq!(body(&call(&mut server, "cross_probe", json!({"pad":old["pad"]}))), json!({"terminal":terminal}));
    for pad in result["pads"].as_array().unwrap() {
        let reverse = body(&call(&mut server, "resolve_counterparts", json!({"source":pad,"expected_revision":before["revision"]})));
        assert_eq!(reverse["terminals"], result["terminals"]);
        assert_eq!(reverse["pads"], result["pads"]);
    }
    let stale = body(&call(&mut server, "resolve_counterparts", json!({"source":source,"expected_revision":0})));
    assert_eq!(stale["status"], "stale");
    assert_eq!(stale["pads"], json!([]));
    assert_eq!(stale["terminals"], json!([]));
    for (invalid, reason) in [
        (json!({"source":{},"expected_revision":0}), "missing field `kind`"),
        (json!({"source":source,"expected_revision":-1}), "expected_revision must be an unsigned integer"),
    ] {
        let refused = call(&mut server, "resolve_counterparts", invalid);
        assert_eq!(refused["isError"], true, "{refused}");
        assert_eq!(refused["structuredContent"]["error"]["code"], "invalid_params", "{refused}");
        assert_eq!(refused["content"][0]["text"], reason, "{refused}");
    }
    for invalid in [
        json!({"source":source}),
        json!({"source":source,"expected_revision":1.5}),
        json!({"source":{"kind":"terminal","project":project_id,"sheet":sheet,"symbol":"symbol-01","terminal":"1"},"expected_revision":before["revision"]}),
        json!({"source":{"kind":"terminal","project":project_id,"sheet":sheet,"symbol":terminal["symbol"],"terminal":"1","extra":true},"expected_revision":before["revision"]}),
    ] {
        let refused = rpc(&mut server, "tools/call", json!({"name":"resolve_counterparts","arguments":invalid}));
        assert!(refused.get("error").is_some() || refused["result"]["isError"] == true, "{refused}");
    }
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    let tool = tool_definitions().into_iter().find(|tool| tool["name"] == "resolve_counterparts").unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    assert_eq!(tool["annotations"]["destructiveHint"], false);
}

/// Live and headless queries use the same resolver without invoking editor commands or edits.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn resolve_counterparts_agrees_through_headless_and_live_dispatch() {
    use crate::{
        Backend,
        live::{Editor, call_editor},
    };
    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        /// The fixture shares the engine session with the live dispatcher.
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        /// A query is not an editor command and must not reach this path.
        fn refusal(&self, _: &str) -> Option<String> {
            Some("unexpected editor command".into())
        }
        /// No presentation commands are needed for model correspondence.
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        /// Query dispatch must not replace its result with editor inspection.
        fn inspect(&self) -> Value {
            json!({"unexpected":true})
        }
        /// A correspondence query never invokes an editor mutation.
        fn run_window_command(&mut self, _: &str, _: &Value) -> Result<(), crate::Failure> {
            Err("unexpected editor command".into())
        }
    }
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    let snapshot = setup.snapshot().unwrap();
    let terminal = snapshot.symbols()[0].terminals()[0].inspect();
    let source = json!({"kind":"terminal","project":snapshot.id(),"sheet":snapshot.sheet_target().id(),"symbol":terminal["symbol"],"terminal":terminal["terminal"]});
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = Session::default();
    live.open_snapshot(snapshot);
    let mut editor = OpenEditor(live);
    let before = headless.call("project.inspect", json!({})).unwrap();
    let params = json!({"source":source,"expected_revision":before["revision"]});
    let actual = headless.call("project.resolve_counterparts", params.clone()).unwrap();
    assert_eq!(actual["status"], "unassigned");
    assert_eq!(call_editor(&mut editor, &json!({"method":"project.resolve_counterparts","params":params})).unwrap(), actual);
    assert_eq!(headless.call("project.inspect", json!({})).unwrap(), before);
    assert_eq!(editor.0.inspect(), before);
}

/// MCP exposes rotated placement and authored routes to all library pins, including pin 4;
/// the resulting route can be deleted through the shared catalog.
#[test]
fn mcp_draws_free_routes_to_multi_pin_symbols() {
    let mut server = server();
    let command = body(&call(&mut server, "describe_command", json!({"command":pcbcraft_engine::DRAW_WIRE})));
    assert_eq!(command["params"]["properties"]["from"]["oneOf"][0]["properties"]["terminal"]["pattern"], json!("^[A-Za-z0-9+_-]{1,8}$"));
    body(&call(&mut server, "execute", json!({"command":"project.new","params":{"name":"Free to header"}})));
    let placed = body(&call(
        &mut server,
        "execute",
        json!({"command":PLACE_SYMBOL,"params":{
            "definition":"header-4","x_nm":0,"y_nm":0,"rotation":90,"expected_revision":1
        }}),
    ));
    assert_eq!(placed["project"]["schematic"]["symbols"][0]["rotation"], 90);
    let pin = &placed["project"]["schematic"]["symbols"][0]["pins"][3];
    let state = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::DRAW_WIRE,"params":{
            "from":{"x_nm":pin["x_nm"],"y_nm":12_700_000},
            "to":{"symbol":"symbol-2","terminal":"4"}, "bends":[],"expected_revision":placed["revision"]
        }}),
    ));
    assert_eq!(state["project"]["schematic"]["netlist"]["nets"][0]["terminals"], json!([{"symbol":"symbol-2","terminal":"4"}]));
    let wire = &state["project"]["schematic"]["wires"][0]["id"];
    let deleted = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::DELETE_WIRE,"params":{
            "wire":wire,"expected_revision":state["revision"]
        }}),
    ));
    assert_eq!(deleted["project"]["schematic"]["wires"], json!([]));
    assert_eq!(deleted["project"]["schematic"]["junctions"], json!([]));
}

/// MCP discovers and executes a segment slide through the shared engine, with the same geometry,
/// history and revision rejection as the canvas. No UI-specific edit path is required.
#[test]
fn mcp_slides_wire_segments_and_rejects_stale_retries() {
    let mut server = server();
    let command = pcbcraft_engine::MOVE_WIRE_SEGMENT;
    let description = body(&call(&mut server, "describe_command", json!({"command":command})));
    assert_eq!(description["params"]["required"], json!(["wire", "at", "to", "expected_revision"]));
    body(&call(&mut server, "execute", json!({"command":"project.new","params":{"name":"Slide"}})));
    let point = |x: i64, y: i64| json!({"x_nm":x * 1_270_000,"y_nm":y * 1_270_000});
    let drawn = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::DRAW_WIRE,
        "params":{"from":point(0,0),"to":point(8,6),"bends":[point(8,0)],"expected_revision":1}}),
    ));
    let wire = &drawn["project"]["schematic"]["wires"][0]["id"];
    let request = json!({"command":command,"params":{"wire":wire,"at":point(8,3),"to":point(10,3),"expected_revision":drawn["revision"]}});
    let moved = body(&call(&mut server, "execute", request.clone()));
    let route = &moved["project"]["schematic"]["wires"][0];
    assert_eq!(route["bends"], json!([point(10, 0), point(10, 6)]));
    assert_eq!(route["from"], drawn["project"]["schematic"]["wires"][0]["from"]);
    assert_eq!(route["to"], drawn["project"]["schematic"]["wires"][0]["to"]);
    assert_eq!(moved["project"]["schematic"]["netlist"], drawn["project"]["schematic"]["netlist"]);
    let stale = call(&mut server, "execute", request);
    assert_eq!(stale["isError"], true);
    let inspected = body(&call(&mut server, "inspect_project", json!({})));
    assert_eq!(inspected, moved);
    let undone = body(&call(&mut server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"], drawn["project"]);
}

/// A T-join over MCP with `inspect: false` names the split wire and its pieces, so the next
/// join targets a returned ID without reading the project back.
#[test]
fn mcp_draw_wire_reports_split_wires_without_inspection() {
    let mut server = server();
    body(&call(&mut server, "execute", json!({"command":"project.new","params":{"name":"Bus"}})));
    let point = |x: i64, y: i64| json!({"x_nm":x * 1_270_000,"y_nm":y * 1_270_000});
    let mut draw = |from: Value, to: Value, revision: &Value| {
        body(&call(
            &mut server,
            "execute",
            json!({"command":pcbcraft_engine::DRAW_WIRE,"params":{"from":from,"to":to,"bends":[],"expected_revision":revision},"inspect":false}),
        ))
    };
    let bus = draw(point(0, 0), point(40, 0), &json!(1));
    assert!(bus.get("project").is_none());
    let wire = bus["wire_changes"]["created"][0]["wire"].clone();
    let joined = draw(json!({"wire":wire,"at":point(10,0)}), point(10, 6), &bus["revision"]);
    let split = &joined["wire_changes"]["split"][0];
    assert_eq!(split["wire"], wire);
    let right = split["into"].as_array().unwrap().iter().find(|piece| piece["wire"] != wire).unwrap()["wire"].clone();
    let again = draw(json!({"wire":right,"at":point(20,0)}), point(20, 6), &joined["revision"]);
    assert_eq!(again["wire_changes"]["split"][0]["wire"], right);
}

/// Headless MCP discovers the strict attachment schema and connects explicit endpoints through
/// the shared command; stale retries fail without affecting the one-step undo history.
#[test]
fn mcp_attaches_junctions_and_rejects_stale_retries() {
    let mut server = server();
    let command = pcbcraft_engine::ATTACH_JUNCTION;
    let description = body(&call(&mut server, "describe_command", json!({"command":command})));
    assert_eq!(description["params"]["required"], json!(["junction", "to", "expected_revision"]));
    assert_eq!(description["params"]["properties"]["to"]["oneOf"].as_array().unwrap().len(), 6);
    let mut state = body(&call(&mut server, "execute", json!({"command":"project.new","params":{"name":"Attach"}})));
    let point = |x: i64, y: i64| json!({"x_nm":x * 1_270_000,"y_nm":y * 1_270_000});
    for y in [0, 6] {
        state = body(&call(
            &mut server,
            "execute",
            json!({"command":pcbcraft_engine::DRAW_WIRE,
            "params":{"from":point(0,y),"to":point(8,y),"bends":[],"expected_revision":state["revision"]}}),
        ));
    }
    let wires = &state["project"]["schematic"]["wires"];
    let request =
        json!({"command":command,"params":{"junction":wires[0]["to"]["junction"],"to":wires[1]["to"],"expected_revision":state["revision"]}});
    let attached = body(&call(&mut server, "execute", request.clone()));
    let schematic = &attached["project"]["schematic"];
    assert_eq!(schematic["netlist"]["nets"].as_array().unwrap().len(), 1);
    let after = schematic["wires"].as_array().unwrap();
    assert!(after.iter().any(|wire| wire["from"] == wires[1]["to"] || wire["to"] == wires[1]["to"]));
    assert!(after.iter().all(|wire| wire["from"] != wires[0]["to"] && wire["to"] != wires[0]["to"]));
    assert_eq!(call(&mut server, "execute", request)["isError"], true);
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), attached);
    let undone = body(&call(&mut server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"], state["project"]);
}

/// MCP discovers junction inspection and branch detaching, previews the split read-only, and
/// commits exactly what the preview showed, matching the engine session the editor uses. The
/// detach undoes in one step; a free end is refused.
#[test]
fn mcp_inspects_a_junction_and_detaches_the_previewed_branch() {
    let mut server = server();
    let (inspect, detach) = (pcbcraft_engine::INSPECT_JUNCTION, pcbcraft_engine::DETACH_JUNCTION_BRANCH);
    assert_eq!(body(&call(&mut server, "describe_command", json!({"command":inspect})))["params"]["required"], json!(["junction"]));
    let described = body(&call(&mut server, "describe_command", json!({"command":detach})));
    assert_eq!(described["params"]["required"], json!(["junction", "wire", "expected_revision"]));
    let point = |x: i64, y: i64| json!({"x_nm":x * 1_270_000,"y_nm":y * 1_270_000});
    let mut local = pcbcraft_engine::Session::default();
    let mut steps = vec![("project.new".to_owned(), json!({"name":"Branches"}))];
    steps.push((pcbcraft_engine::DRAW_WIRE.to_owned(), json!({"from":point(0,0),"to":point(10,0),"bends":[]})));
    let mut state = Value::Null;
    for (index, (command, mut params)) in steps.into_iter().enumerate() {
        if index > 0 {
            params["expected_revision"] = state["revision"].clone();
        }
        local.apply(&command, &params).unwrap();
        state = body(&call(&mut server, "execute", json!({"command":command,"params":params})));
    }
    let trunk = state["project"]["schematic"]["wires"][0]["id"].clone();
    let params = json!({"from":{"wire":trunk,"at":point(5,0)},"to":point(5,6),"bends":[],"expected_revision":state["revision"]});
    local.apply(pcbcraft_engine::DRAW_WIRE, &params).unwrap();
    let drawn = body(&call(&mut server, "execute", json!({"command":pcbcraft_engine::DRAW_WIRE,"params":params})));
    let wires = drawn["project"]["schematic"]["wires"].as_array().unwrap().clone();
    let branch = wires.iter().find(|wire| wire["path"].as_array().unwrap().contains(&point(5, 6))).unwrap();
    let shared = wires
        .iter()
        .flat_map(|wire| [wire["from"].clone(), wire["to"].clone()])
        .find(|end| wires.iter().filter(|wire| wire["from"] == *end || wire["to"] == *end).count() == 3);
    let junction = shared.unwrap()["junction"].clone();
    let mut request = json!({"junction":junction,"wire":branch["id"],"expected_revision":drawn["revision"].to_string()});

    let preview = body(&call(&mut server, "execute", json!({"command":inspect,"params":request,"inspect":false})));
    assert_eq!(preview, local.execute(inspect, &request).unwrap());
    assert_eq!(preview["branches"].as_array().unwrap().len(), 3);
    assert_eq!(preview["detach_preview"]["separates"]["wires"], json!([branch["id"]]));
    assert_eq!(preview["detach_preview"]["still_connected"], false);
    assert_eq!(body(&call(&mut server, "inspect_project", json!({})))["revision"], drawn["revision"]);

    assert_eq!(preview["revision_exact"], drawn["revision"].to_string());
    request["expected_revision"] = preview["revision_exact"].clone();
    let detached = body(&call(&mut server, "execute", json!({"command":detach,"params":request})));
    local.apply(detach, &request).unwrap();
    assert_eq!(detached["project"]["schematic"]["wires"], local.inspect()["project"]["schematic"]["wires"]);
    let moved = detached["project"]["schematic"]["wires"].as_array().unwrap().iter().find(|wire| wire["id"] == branch["id"]).unwrap().clone();
    assert!(moved["from"]["junction"] == preview["detach_preview"]["new_end"] || moved["to"]["junction"] == preview["detach_preview"]["new_end"]);
    let free = json!({"junction":preview["detach_preview"]["new_end"],"wire":branch["id"],"expected_revision":detached["revision"]});
    assert_eq!(call(&mut server, "execute", json!({"command":detach,"params":free}))["isError"], true);
    let undone = body(&call(&mut server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"], drawn["project"]);
}

/// MCP discovers the default-on boolean, preserves a loop when it is explicitly false, and
/// can later heal that selected route through the same revision-checked command as the GUI.
#[test]
fn mcp_can_disable_automatic_healing_and_heal_later() {
    let mut server = server();
    let description = body(&call(&mut server, "describe_command", json!({"command":pcbcraft_engine::DRAW_WIRE})));
    assert_eq!(description["params"]["properties"]["auto_heal"]["type"], "boolean");
    assert_eq!(description["params"]["properties"]["auto_heal"]["default"], true);
    let start = body(&call(&mut server, "execute", json!({"command":"project.new","params":{"name":"Loop"}})));
    let p = |x: i64, y: i64| json!({"x_nm":x*1_270_000,"y_nm":y*1_270_000});
    let mut params = json!({"from":p(-10,0),"to":p(20,12),"bends":[p(6,0),p(6,12),p(-4,12),p(-4,6),p(6,6),p(6,12)],"auto_heal":"false","expected_revision":start["revision"]});
    assert_eq!(call(&mut server, "execute", json!({"command":pcbcraft_engine::DRAW_WIRE,"params":params}))["isError"], true);
    params["auto_heal"] = json!(false);
    let looped = body(&call(&mut server, "execute", json!({"command":pcbcraft_engine::DRAW_WIRE,"params":params})));
    let wire = &looped["project"]["schematic"]["wires"][0];
    assert_eq!(wire["bends"].as_array().unwrap().len(), 6);
    let healed = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::HEAL_WIRES,"params":{"items":{"symbols":[],"wires":[wire["id"]]},"expected_revision":looped["revision"]}}),
    ));
    assert_eq!(healed["project"]["schematic"]["wires"][0]["bends"], json!([p(6, 0), p(6, 12)]));
    let undone = body(&call(&mut server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"], looped["project"]);
}

/// MCP previews a wire cleanup without editing, applies the same routes and undoes them in
/// one step. Both replies list no obstructed wires.
#[test]
fn mcp_previews_and_applies_wire_cleanup() {
    let mut server = server();
    let (preview, clean) = (pcbcraft_engine::wire::cleanup::PREVIEW, pcbcraft_engine::wire::cleanup::CLEAN_UP);
    assert_eq!(body(&call(&mut server, "describe_command", json!({"command":preview})))["params"]["required"], json!(["items"]));
    assert_eq!(body(&call(&mut server, "describe_command", json!({"command":clean})))["params"]["required"], json!(["items", "expected_revision"]));
    let start = body(&call(&mut server, "execute", json!({"command":"project.new","params":{"name":"Cleanup"}})));
    let p = |x: i64, y: i64| json!({"x_nm":x*1_270_000,"y_nm":y*1_270_000});
    let params = json!({"from":p(0,0),"to":p(10,0),"bends":[p(4,0),p(4,2),p(6,2),p(6,0)],"auto_heal":false,"expected_revision":start["revision"]});
    let drawn = body(&call(&mut server, "execute", json!({"command":pcbcraft_engine::DRAW_WIRE,"params":params})));
    let items = json!({"symbols":[],"wires":[drawn["project"]["schematic"]["wires"][0]["id"]]});
    let report = body(&call(&mut server, "execute", json!({"command":preview,"params":{"items":items},"inspect":false})));
    assert_eq!(report["revision"], drawn["revision"]);
    assert_eq!(report["wire_cleanup"]["before"]["bends"], 4);
    assert_eq!(report["wire_cleanup"]["after"], json!({"bends":0,"crossings":0,"length_nm":12_700_000}));
    assert_eq!(report["wire_cleanup"]["wires"][0]["after"], json!([p(0, 0), p(10, 0)]));
    assert_eq!(report["wire_cleanup"]["obstructed"], json!([]));
    assert_eq!(body(&call(&mut server, "inspect_project", json!({})))["project"], drawn["project"]);
    let cleaned = body(&call(&mut server, "execute", json!({"command":clean,"params":{"items":items,"expected_revision":drawn["revision"]}})));
    assert_eq!(cleaned["project"]["schematic"]["wires"][0]["bends"], json!([]));
    assert_eq!(cleaned["wire_cleanup"], json!({"obstructed":[],"skipped_locked_wires":[]}));
    let undone = body(&call(&mut server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"], drawn["project"]);
}

/// MCP discovers the wire lock command, locks a wire in one undo step, and cleanup skips and
/// reports it; an unknown wire ID refuses the lock without changing the project.
#[test]
fn mcp_locks_wires_and_cleanup_skips_them() {
    let mut server = server();
    let (lock, preview, clean) =
        (pcbcraft_engine::wire::lock::SET_WIRES_LOCKED, pcbcraft_engine::wire::cleanup::PREVIEW, pcbcraft_engine::wire::cleanup::CLEAN_UP);
    assert_eq!(
        body(&call(&mut server, "describe_command", json!({"command":lock})))["params"]["required"],
        json!(["items", "locked", "expected_revision"])
    );
    body(&call(&mut server, "execute", json!({"command":"project.new","params":{"name":"Locks"}})));
    let p = |x: i64, y: i64| json!({"x_nm":x*1_270_000,"y_nm":y*1_270_000});
    let mut ids = Vec::new();
    for y in [0, 6] {
        let revision = body(&call(&mut server, "inspect_project", json!({})))["revision"].clone();
        let params = json!({"from":p(0,y),"to":p(10,y),"bends":[p(4,y),p(4,y+2),p(6,y+2),p(6,y)],"auto_heal":false,"expected_revision":revision});
        let drawn = body(&call(&mut server, "execute", json!({"command":pcbcraft_engine::DRAW_WIRE,"params":params})));
        ids.push(drawn["project"]["schematic"]["wires"].as_array().unwrap().last().unwrap()["id"].clone());
    }
    let start = body(&call(&mut server, "inspect_project", json!({})));
    let unknown = call(
        &mut server,
        "execute",
        json!({"command":lock,"params":{"items":{"symbols":[],"wires":[ids[0], "wire-999"]},"locked":true,"expected_revision":start["revision"]}}),
    );
    assert_eq!(unknown["isError"], true, "{unknown}");
    assert_eq!(body(&call(&mut server, "inspect_project", json!({})))["project"], start["project"]);
    let locked = body(&call(
        &mut server,
        "execute",
        json!({"command":lock,"params":{"items":{"symbols":[],"wires":[ids[1]]},"locked":true,"expected_revision":start["revision"]}}),
    ));
    assert_eq!(locked["project"]["schematic"]["wires"][1]["locked"], true);
    let items = json!({"symbols":[],"wires":ids});
    let report = body(&call(&mut server, "execute", json!({"command":preview,"params":{"items":items},"inspect":false})));
    assert_eq!(report["wire_cleanup"]["skipped_locked_wires"], json!([ids[1]]));
    let cleaned =
        body(&call(&mut server, "execute", json!({"command":clean,"params":{"items":items,"expected_revision":locked["revision"]},"inspect":false})));
    assert_eq!(cleaned["wire_cleanup"]["skipped_locked_wires"], json!([ids[1]]));
    let after = body(&call(&mut server, "inspect_project", json!({})));
    assert_eq!(after["project"]["schematic"]["wires"][0]["bends"], json!([]));
    assert_eq!(after["project"]["schematic"]["wires"][1], locked["project"]["schematic"]["wires"][1]);
    let undone = body(&call(&mut server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"], locked["project"]);
}

/// MCP discovers the wire slice, break and segment deletion through the shared catalog and runs
/// them: a slice keeps the route connected through a new junction, and deleting a leg leaves
/// free ends.
#[test]
fn mcp_slices_wires_and_deletes_segments() {
    let mut server = server();
    for command in [pcbcraft_engine::SLICE_WIRE, pcbcraft_engine::BREAK_WIRE, pcbcraft_engine::DELETE_WIRE_SEGMENT] {
        let described = body(&call(&mut server, "describe_command", json!({"command":command})));
        assert_eq!(described["params"]["required"], json!(["wire", "at", "expected_revision"]));
    }
    body(&call(&mut server, "execute", json!({"command":"project.new","params":{"name":"Cut"}})));
    let point = |x: i64, y: i64| json!({"x_nm":x * 1_270_000,"y_nm":y * 1_270_000});
    let drawn = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::DRAW_WIRE,"params":{"from":point(0, 0),"to":point(8, 0),"bends":[],"expected_revision":1}}),
    ));
    let wire = drawn["project"]["schematic"]["wires"][0]["id"].clone();
    let broken = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::SLICE_WIRE,"params":{"wire":wire,"at":point(4, 0),"expected_revision":drawn["revision"]}}),
    ));
    let wires = &broken["project"]["schematic"]["wires"];
    assert_eq!(wires.as_array().unwrap().len(), 2);
    assert_eq!(wires[0]["to"], wires[1]["from"]);
    let nets = |state: &Value| state["project"]["schematic"]["netlist"]["nets"].as_array().unwrap().len();
    assert_eq!(nets(&broken), nets(&drawn), "a slice keeps one net");
    let cut = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::DELETE_WIRE_SEGMENT,"params":{"wire":wires[1]["id"],"at":point(6, 0),"expected_revision":broken["revision"]}}),
    ));
    assert_eq!(cut["project"]["schematic"]["wires"].as_array().unwrap().len(), 1);
    let refused = call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::DELETE_WIRE_SEGMENT,"params":{"wire":wire,"at":point(0, 0),"expected_revision":cut["revision"]}}),
    );
    assert_eq!(refused["isError"], true);
}

/// MCP discovers the crossing join through the shared catalog. A dry run with inspection off
/// keeps its report and edits nothing, Apply joins the two wires at their crossing as one undo
/// step, and a stale preview revision is refused.
#[test]
fn mcp_joins_crossing_wires_after_a_preview() {
    let mut server = server();
    let described = body(&call(&mut server, "describe_command", json!({"command":pcbcraft_engine::JOIN_WIRES})));
    assert_eq!(described["params"]["required"], json!(["wire", "other", "expected_revision"]));
    body(&call(&mut server, "execute", json!({"command":"project.new","params":{"name":"demo-join"}})));
    let point = |x: i64, y: i64| json!({"x_nm":x * 1_270_000,"y_nm":y * 1_270_000});
    let mut state = Value::Null;
    for (from, to) in [(point(-8, 0), point(8, 0)), (point(0, -8), point(0, 8)), (point(4, -8), point(4, 8))] {
        let revision = if state.is_null() { json!(1) } else { state["revision"].clone() };
        state = body(&call(
            &mut server,
            "execute",
            json!({"command":pcbcraft_engine::DRAW_WIRE,"params":{"from":from,"to":to,"bends":[],"expected_revision":revision}}),
        ));
    }
    let wires: Vec<_> = state["project"]["schematic"]["wires"].as_array().unwrap().iter().map(|wire| wire["id"].clone()).collect();
    let nets = |state: &Value| state["project"]["schematic"]["netlist"]["nets"].as_array().unwrap().len();
    let params = json!({"wire":wires[0],"other":wires[1],"expected_revision":state["revision"]});
    let mut preview_params = params.clone();
    preview_params["dry_run"] = json!(true);
    let preview = body(&call(&mut server, "execute", json!({"command":pcbcraft_engine::JOIN_WIRES,"inspect":false,"params":preview_params})));
    assert_eq!(preview["at"], point(0, 0));
    assert_eq!(preview["revision"], state["revision"]);
    let unchanged = body(&call(&mut server, "inspect_project", json!({})));
    assert_eq!(unchanged["project"], state["project"], "a preview edits nothing");
    let applied = body(&call(&mut server, "execute", json!({"command":pcbcraft_engine::JOIN_WIRES,"inspect":false,"params":params})));
    assert_eq!(applied["at"], preview["at"]);
    assert_eq!(applied["junction"]["junction"].as_str().map(|id| id.starts_with("junction-")), Some(true));
    let joined = body(&call(&mut server, "inspect_project", json!({})));
    assert_eq!(nets(&joined), nets(&state) - 1, "only the chosen pair joins; the other crossing stays separate");
    let stale = call(&mut server, "execute", json!({"command":pcbcraft_engine::JOIN_WIRES,"params":params}));
    assert_eq!(stale["isError"], true);
    let undone = body(&call(&mut server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"]["schematic"]["netlist"], state["project"]["schematic"]["netlist"]);
    assert_eq!(undone["project"]["schematic"]["wires"], state["project"]["schematic"]["wires"]);
}

/// Agents reshape wires with the same three commands the canvas drags use: slide a segment,
/// move a corner and move a free end. Each keeps the wire's endpoints and its net.
#[test]
fn mcp_reshapes_wire_segments_corners_and_ends() {
    let mut server = server();
    for (command, required) in [
        (pcbcraft_engine::MOVE_WIRE_SEGMENT, json!(["wire", "at", "to", "expected_revision"])),
        (pcbcraft_engine::MOVE_WIRE_CORNER, json!(["wire", "at", "to", "expected_revision"])),
        (pcbcraft_engine::MOVE_JUNCTION, json!(["junction", "to", "expected_revision"])),
    ] {
        let described = body(&call(&mut server, "describe_command", json!({"command":command})));
        assert_eq!(described["params"]["required"], required, "{command}");
    }
    body(&call(&mut server, "execute", json!({"command":"project.new","params":{"name":"Shape"}})));
    let point = |x: i64, y: i64| json!({"x_nm":x * 1_270_000,"y_nm":y * 1_270_000});
    let drawn = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::DRAW_WIRE,"params":{"from":point(0, 0),"to":point(8, 6),"bends":[point(8, 0)],"expected_revision":1}}),
    ));
    let wire = drawn["project"]["schematic"]["wires"][0].clone();
    let slid = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::MOVE_WIRE_SEGMENT,"params":{"wire":wire["id"],"at":point(8, 3),"to":point(10, 3),"expected_revision":drawn["revision"]}}),
    ));
    let after = &slid["project"]["schematic"]["wires"][0];
    assert_eq!((&after["from"], &after["to"]), (&wire["from"], &wire["to"]));
    assert_eq!(after["bends"], json!([point(10, 0), point(10, 6)]));
    let cornered = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::MOVE_WIRE_CORNER,"params":{"wire":wire["id"],"at":point(10, 0),"to":point(9, 0),"expected_revision":slid["revision"]}}),
    ));
    assert_eq!(cornered["project"]["schematic"]["wires"][0]["bends"], json!([point(9, 0), point(9, 6)]));
    let moved = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::MOVE_JUNCTION,"params":{"junction":wire["to"]["junction"],"to":point(12, 6),"expected_revision":cornered["revision"]}}),
    ));
    assert_eq!(moved["project"]["schematic"]["wires"][0]["bends"], json!([point(9, 0), point(9, 6)]));
    assert_eq!(moved["project"]["schematic"]["netlist"], drawn["project"]["schematic"]["netlist"]);
    let refused = call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::MOVE_WIRE_SEGMENT,"params":{"wire":wire["id"],"at":point(9, 3),"to":point(11, 4),"expected_revision":moved["revision"]}}),
    );
    assert_eq!(refused["isError"], true);
}

/// MCP publishes segment targets and explicit healing, using the same graph changes and
/// undo history as the ribbon; a stale retry cannot reapply cleanup.
#[test]
fn mcp_branches_into_wire_segments_and_heals_selection() {
    let mut server = server();
    let command = pcbcraft_engine::HEAL_WIRES;
    let description = body(&call(&mut server, "describe_command", json!({"command":command})));
    assert_eq!(description["params"]["required"], json!(["items", "expected_revision"]));
    let mut state = body(&call(&mut server, "execute", json!({"command":"project.new","params":{"name":"Branch"}})));
    let point = |x: i64, y: i64| json!({"x_nm":x*1_270_000,"y_nm":y*1_270_000});
    state = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::DRAW_WIRE,
        "params":{"from":point(0,0),"to":point(20,0),"bends":[],"expected_revision":state["revision"]}}),
    ));
    let wire = state["project"]["schematic"]["wires"][0]["id"].clone();
    let before = state["project"].clone();
    state = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::DRAW_WIRE,
        "params":{"from":point(10,10),"to":{"wire":wire,"at":point(10,0)},"bends":[],"expected_revision":state["revision"]}}),
    ));
    assert_eq!(state["project"]["schematic"]["wires"].as_array().unwrap().len(), 3);
    // Only the draw reply reports its wire changes; the inspection is otherwise the same.
    assert!(state.as_object_mut().unwrap().remove("wire_changes").is_some());
    let request = json!({"command":command,"params":{"items":{"symbols":[],"wires":[wire]},"expected_revision":state["revision"]}});
    let healed = body(&call(&mut server, "execute", request.clone()));
    assert_eq!(healed, state, "this branch is already normalized");
    let undone = body(&call(&mut server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"], before);
    assert_eq!(call(&mut server, "execute", request)["isError"], true);
}

/// A session without a window refuses window commands and editor inspection with a reason,
/// instead of silently succeeding, and leaves the project untouched.
#[test]
fn headless_sessions_say_window_commands_need_a_live_editor() {
    let mut server = server();
    body(&call(&mut server, "execute", json!({"command": "project.new"})));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    for (tool, arguments) in [
        ("execute", json!({"command": "view.split", "params": {"view": 0, "split": true}})),
        ("execute", json!({"command": "ui.click", "params": {"window":0,"target":{"handle":"toolbar:Connect:Wire"}}})),
        ("execute", json!({"command": "app.set_preferences", "params": {"theme": "light"}})),
        ("describe_command", json!({"command": "window.set_panel"})),
        ("inspect_editor", json!({})),
    ] {
        let refused = call(&mut server, tool, arguments);
        assert_eq!(refused["isError"], true, "{tool}");
        assert!(refused["content"][0]["text"].as_str().unwrap().contains("Connect AI assistants"), "{refused}");
    }
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    let unknown = call(&mut server, "describe_command", json!({"command": "schematic.nothing"}));
    assert_eq!(unknown["content"][0]["text"], "unknown command `schematic.nothing`");
    let listed = body(&call(&mut server, "list_commands", json!({})));
    assert!(listed.as_array().unwrap().iter().all(|command| !crate::is_window_command(command["id"].as_str().unwrap())));
}

/// A token file is read trimmed and bounded.
#[test]
fn a_token_file_is_read_trimmed_and_bounded() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!("pcbcraft-mcp-token-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let good = dir.join("good.token");
    std::fs::write(&good, "0123456789abcdef0123456789abcdef\n")?;
    assert!(crate::live::Remote::from_token_file(41234, &good).is_ok());
    let huge = dir.join("huge.token");
    std::fs::write(&huge, "a".repeat(5000))?;
    let error = crate::live::Remote::from_token_file(41234, &huge).err().ok_or("an oversized file was accepted")?;
    assert!(error.contains("too large") && !error.contains("aaaa"), "{error}");
    let junk = dir.join("junk.token");
    std::fs::write(&junk, "not a token")?;
    let error = crate::live::Remote::from_token_file(41234, &junk).err().ok_or("junk was accepted")?;
    assert!(!error.contains("not a token"), "the file's text stays out of errors: {error}");
    assert!(crate::live::Remote::from_token_file(41234, &dir.join("missing.token")).is_err());
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

#[test]
fn a_connection_file_requires_a_valid_port_and_keeps_contents_out_of_errors() {
    let dir = std::env::temp_dir().join(format!("pcbcraft-mcp-connection-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("editor.json");
    let read = || crate::live::Remote::from_connection_file(&file);
    let token = "0123456789abcdef0123456789abcdef";
    std::fs::write(&file, json!({"port": 41234, "token": token}).to_string()).unwrap();
    assert!(read().is_ok());
    for bad in [
        json!({"port": 0, "token": token}),
        json!({"port": 65536, "token": token}),
        json!({"token": token}),
        json!({"port": 41234, "token": "invalid-sensitive-value"}),
    ] {
        std::fs::write(&file, bad.to_string()).unwrap();
        let error = read().err().unwrap();
        assert!(error.contains("invalid editor connection file"), "{error}");
        assert!(!error.contains(token) && !error.contains("invalid-sensitive-value"));
    }
    std::fs::write(&file, "a".repeat(4097)).unwrap();
    assert!(read().err().unwrap().contains("too large"));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A fresh temporary directory for one bridge test, deleted when dropped, so a failed assertion
/// leaves nothing behind.
#[cfg(not(target_arch = "wasm32"))]
struct TempDir(std::path::PathBuf);

#[cfg(not(target_arch = "wasm32"))]
impl TempDir {
    /// Create an empty directory that no other test or run shares.
    fn new(label: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("pcbcraft-mcp-{label}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A synthetic editor for bridge tests: it answers every request with `{"result":{}}` and keeps
/// the requests it received, until it is dropped.
#[cfg(not(target_arch = "wasm32"))]
struct SyntheticEditor {
    port: u16,
    requests: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl SyntheticEditor {
    /// Listen on a fresh loopback port and answer each request on its own connection.
    fn start() -> Self {
        use std::{io::Write, sync::atomic::Ordering};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (seen, stopped) = (std::sync::Arc::clone(&requests), std::sync::Arc::clone(&stop));
        let worker = std::thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                let socket = match listener.accept() {
                    Ok((socket, _)) => socket,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(2));
                        continue;
                    }
                    Err(error) => panic!("could not accept a synthetic request: {error}"),
                };
                socket.set_nonblocking(false).unwrap();
                socket.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
                let mut reader = std::io::BufReader::new(socket);
                let craft_control::Frame::Message(bytes) = craft_control::read_frame(&mut reader, 64 * 1024).unwrap().unwrap() else {
                    panic!("request should fit")
                };
                seen.lock().unwrap().push(serde_json::from_slice::<Value>(&bytes).unwrap());
                reader.get_mut().write_all(b"{\"result\":{}}\n").unwrap();
            }
        });
        Self { port, requests, stop, worker: Some(worker) }
    }

    /// The methods and tokens of the requests received so far.
    fn received(&self) -> Vec<(String, String)> {
        let requests = self.requests.lock().unwrap();
        requests.iter().map(|request| (request["method"].as_str().unwrap().to_owned(), request["token"].as_str().unwrap().to_owned())).collect()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for SyntheticEditor {
    /// Stop listening, so the port refuses connections like a closed editor.
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// A `--connection-file` bridge outlives the editor: while the file names no session the editor
/// is reported unavailable, a new session's credentials are picked up, and edits wait for a fresh
/// inspection of the new session. Nothing is sent to the new editor before that inspection.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn a_connection_file_bridge_follows_the_editor_across_a_restart() {
    use crate::Backend;
    let dir = TempDir::new("restart-test");
    let file = dir.0.join("editor.json");
    let publish = |port: u16, token: &str| std::fs::write(&file, json!({"port": port, "token": token}).to_string()).unwrap();
    let (first_token, second_token) = ("a".repeat(64), "b".repeat(64));
    let rename = || json!({"command": "project.rename", "params": {"name": "Renamed"}});

    let first = SyntheticEditor::start();
    publish(first.port, &first_token);
    let mut remote = crate::live::Remote::from_connection_file(&file).unwrap();
    remote.call("editor.inspect", json!({})).unwrap();
    remote.execute(rename()).unwrap();
    assert_eq!(first.received().len(), 2);

    // The editor closes: it stops listening and removes its file.
    drop(first);
    std::fs::remove_file(&file).unwrap();
    for failure in [remote.call("project.inspect", json!({})).unwrap_err(), remote.execute(rename()).unwrap_err()] {
        assert_eq!(failure.code(), "unavailable", "{failure}");
        assert!(failure.message().starts_with("The PCBCraft editor is unavailable"), "{failure}");
    }

    // A new launch publishes a new port and credential under the same path.
    let second = SyntheticEditor::start();
    publish(second.port, &second_token);
    let refused = remote.execute(rename()).unwrap_err();
    assert_eq!(refused.code(), "stale_revision", "{refused}");
    assert!(refused.message().starts_with("The PCBCraft editor session changed"), "{refused}");
    assert!(second.received().is_empty(), "an edit reached the new session before an inspection");
    remote.execute(json!({"command": pcbcraft_engine::erc::RUN, "params": {}})).unwrap();
    assert!(remote.execute(rename()).is_err(), "a read command is not an inspection");
    remote.call("project.inspect", json!({})).unwrap();
    remote.execute(rename()).unwrap();
    let received = second.received();
    let methods: Vec<&str> = received.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(methods, ["engine.execute", "project.inspect", "engine.execute"]);
    assert!(received.iter().all(|(_, token)| *token == second_token), "the new session's credential is used");
}

/// After a restart every read-only tool still reaches the new session before an inspection, the
/// refusal of an edit says in its details that the session changed, and the catalog revision held
/// from the earlier session is never offered to the new one.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn a_restarted_session_serves_every_read_and_gets_a_whole_catalog_discovery() {
    use crate::Backend;
    let dir = TempDir::new("restart-reads-test");
    let file = dir.0.join("editor.json");
    let publish = |port: u16, token: &str| std::fs::write(&file, json!({"port": port, "token": token}).to_string()).unwrap();

    let first = SyntheticEditor::start();
    publish(first.port, &"a".repeat(64));
    let mut remote = crate::live::Remote::from_connection_file(&file).unwrap();
    remote.catalog().unwrap();
    drop(first);
    std::fs::remove_file(&file).unwrap();

    let second = SyntheticEditor::start();
    publish(second.port, &"b".repeat(64));
    remote.catalog().unwrap();
    let mut wrong = Vec::new();
    for method in ["project.cross_probe", "project.resolve_counterparts", crate::design_check::METHOD] {
        if let Err(failure) = remote.call(method, json!({})) {
            wrong.push(format!("the read `{method}` was refused: {}", failure.code()));
        }
    }
    let refused = remote.execute(json!({"command": "project.rename", "params": {"name": "Renamed"}})).unwrap_err();
    assert_eq!(refused.code(), "stale_revision", "{refused}");
    if refused.details() != &json!({"session_changed": true}) {
        wrong.push(format!("the refusal details are {}", refused.details()));
    }
    if second.requests.lock().unwrap().iter().any(|request| request["params"].get(crate::live::IF_NONE_MATCH).is_some()) {
        wrong.push("the earlier session's catalog revision was offered to the new session".to_owned());
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(remote.execute(json!({"command": "project.rename", "params": {"name": "Renamed"}})).is_err(), "a read is not an inspection");
}

/// A preview that replaces a pending review in the editor waits for an inspection of the new
/// session like an edit: one prepared for the earlier session must not displace the proposal a
/// reviewer is about to apply there.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn a_restarted_session_keeps_its_pending_reviews_until_an_inspection() {
    use crate::Backend;
    let dir = TempDir::new("restart-reviews-test");
    let file = dir.0.join("editor.json");
    let publish = |port: u16, token: &str| std::fs::write(&file, json!({"port": port, "token": token}).to_string()).unwrap();
    let previews = [
        pcbcraft_engine::PREVIEW_BOARD_SETUP,
        pcbcraft_engine::PREVIEW_STACKUP_IPC2581,
        pcbcraft_engine::PREVIEW_UPDATE,
        pcbcraft_engine::annotation::PREVIEW,
        pcbcraft_engine::library::sources::PREVIEW_ADOPTION,
    ];

    let first = SyntheticEditor::start();
    publish(first.port, &"a".repeat(64));
    let mut remote = crate::live::Remote::from_connection_file(&file).unwrap();
    remote.call("editor.inspect", json!({})).unwrap();
    drop(first);
    std::fs::remove_file(&file).unwrap();

    let second = SyntheticEditor::start();
    publish(second.port, &"b".repeat(64));
    let mut wrong = Vec::new();
    for preview in previews {
        match remote.execute(json!({"command": preview, "params": {}})) {
            Ok(_) => wrong.push(format!("`{preview}` reached the new session before an inspection")),
            Err(failure) if failure.code() != "stale_revision" || failure.details() != &json!({"session_changed": true}) => {
                wrong.push(format!("`{preview}` was refused with {}: {}", failure.code(), failure.details()));
            }
            Err(_) => {}
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(second.received().is_empty(), "a preview reached the new session before an inspection");
    remote.call("project.inspect", json!({})).unwrap();
    for preview in previews {
        remote.execute(json!({"command": preview, "params": {}})).unwrap();
    }
    assert_eq!(second.received().len(), 1 + previews.len());
}

/// Headless clients discover exact package metadata, assign without copper and place later
/// through the same revision-checked transactions, preserving explicit swapped mappings.
#[test]
fn footprint_assignment_is_discoverable_and_separate_from_placement() {
    use pcbcraft_engine::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT};
    let mut s = server();
    call(&mut s, "execute", json!({"command":"project.new","params":{"create_board":true}}));
    call(&mut s, "execute", json!({"command":PLACE_RESISTOR,"params":{"x_nm":0,"y_nm":0,"expected_revision":1}}));
    let before = body(&call(&mut s, "inspect_project", json!({})));
    let component = before["project"]["components"][0]["id"].clone();
    let package = before["footprint_catalog"].as_array().unwrap().iter().find(|p| p["id"] == "resistor-0402").unwrap();
    let assigned = call(
        &mut s,
        "execute",
        json!({"command":ASSIGN_FOOTPRINT,"params":{
        "component":component,"library":package["library"],"definition":package["id"],"definition_revision":package["revision"],
        "mapping":{"1":"2","2":"1"},"expected_revision":2}}),
    );
    assert_ne!(assigned["isError"], true);
    assert_eq!(body(&assigned)["project"]["board"]["footprints"], json!([]));
    let placed = call(
        &mut s,
        "execute",
        json!({"command":PLACE_ASSIGNED_FOOTPRINT,"params":{
        "component":component,"x_nm":0,"y_nm":0,"expected_revision":3}}),
    );
    assert_ne!(placed["isError"], true);
    assert_eq!(body(&placed)["project"]["board"]["footprints"][0]["mapping"], json!({"1":"2","2":"1"}));
    // The placement also reports courtyard overlaps, which project inspection does not carry.
    let mut inspected = body(&placed);
    let overlaps = inspected.as_object_mut().unwrap().remove("courtyard_overlaps").unwrap();
    assert_eq!((&overlaps["count"], &overlaps["overlaps"]), (&json!(0), &json!([])));
    let stale = call(
        &mut s,
        "execute",
        json!({"command":PLACE_ASSIGNED_FOOTPRINT,"params":{
        "component":component,"x_nm":1,"y_nm":0,"expected_revision":3}}),
    );
    assert_eq!(stale["isError"], true);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), inspected);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({"board_view":"compatibility"}))), inspected);
}

/// `inspect_project` places footprints under the addressed board on request, without the
/// compatibility copy; an unknown `board_view` is refused rather than falling back.
#[test]
fn inspect_project_board_view_moves_footprints_to_the_addressed_board() {
    use pcbcraft_engine::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT};
    let mut s = server();
    call(&mut s, "execute", json!({"command":"project.new","params":{"create_board":true}}));
    call(&mut s, "execute", json!({"command":PLACE_RESISTOR,"params":{"x_nm":0,"y_nm":0,"expected_revision":1}}));
    let before = body(&call(&mut s, "inspect_project", json!({})));
    let component = before["project"]["components"][0]["id"].clone();
    let package = before["footprint_catalog"].as_array().unwrap().iter().find(|p| p["id"] == "resistor-0402").unwrap();
    call(
        &mut s,
        "execute",
        json!({"command":ASSIGN_FOOTPRINT,"params":{
        "component":component,"library":package["library"],"definition":package["id"],"definition_revision":package["revision"],
        "mapping":{"1":"1","2":"2"},"expected_revision":2}}),
    );
    let placed = body(&call(
        &mut s,
        "execute",
        json!({"command":PLACE_ASSIGNED_FOOTPRINT,"params":{"component":component,"x_nm":0,"y_nm":0,"expected_revision":3}}),
    ));
    let footprints = &placed["project"]["board"]["footprints"];
    assert_eq!(footprints.as_array().unwrap().len(), 1);
    assert!(placed["project"]["boards"][0].get("footprints").is_none());

    let boards = body(&call(&mut s, "inspect_project", json!({"board_view":"boards"})));
    assert_eq!(&boards["project"]["boards"][0]["footprints"], footprints);
    assert!(boards["project"]["board"].get("footprints").is_none());
    assert_eq!(boards["project"]["board"]["assignments"], placed["project"]["board"]["assignments"]);
    let both = body(&call(&mut s, "inspect_project", json!({"board_view":"both"})));
    assert_eq!(&both["project"]["boards"][0]["footprints"], footprints);
    assert_eq!(&both["project"]["board"]["footprints"], footprints);

    let refused = call(&mut s, "inspect_project", json!({"board_view":"board"}));
    assert_eq!(refused["isError"], true);
    assert_eq!(refused["structuredContent"]["error"]["code"], "invalid_params");
}

/// `inspect_project` reports drawn field positions only on request: the default reply and
/// every edit reply stay without `effective_fields`, and a non-boolean option is refused by
/// the tool schema and by the backend that live clients call directly.
#[test]
fn inspect_project_reports_effective_fields_only_on_request() {
    use crate::Backend;
    let mut s = server();
    call(&mut s, "execute", json!({"command":"project.new","params":{}}));
    let placed = body(&call(&mut s, "execute", json!({"command":PLACE_RESISTOR,"params":{"x_nm":0,"y_nm":0,"expected_revision":1}})));
    assert!(placed["project"]["schematic"]["symbols"][0].get("effective_fields").is_none());
    let default = body(&call(&mut s, "inspect_project", json!({})));
    assert!(default["project"]["schematic"]["symbols"][0].get("effective_fields").is_none());
    assert!(default["project"]["sheets"][0]["schematic"]["symbols"][0].get("effective_fields").is_none());
    assert_eq!(body(&call(&mut s, "inspect_project", json!({"effective_fields":false}))), default);

    let opted = body(&call(&mut s, "inspect_project", json!({"effective_fields":true})));
    let symbol = &opted["project"]["schematic"]["symbols"][0];
    let ids = symbol["effective_fields"].as_array().map(|fields| fields.iter().map(|field| field["id"].clone()).collect::<Vec<_>>());
    assert_eq!(ids, Some(vec![json!("reference"), json!("value")]));
    assert_eq!(opted["project"]["sheets"][0]["schematic"]["symbols"][0]["effective_fields"], symbol["effective_fields"]);
    let mut stripped = opted.clone();
    for path in ["/project/schematic/symbols/0", "/project/sheets/0/schematic/symbols/0"] {
        stripped.pointer_mut(path).and_then(Value::as_object_mut).map(|symbol| symbol.remove("effective_fields"));
    }
    assert_eq!(stripped, default, "the option only adds the key");

    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let mut headless = Headless::with_project(session.snapshot().unwrap());
    for value in [json!("yes"), Value::Null] {
        let refused = rpc(&mut s, "tools/call", json!({"name":"inspect_project","arguments":{"effective_fields":value}}));
        assert_eq!(refused["error"]["code"], -32602);
        let refused = headless.call("project.inspect", json!({"effective_fields":value})).unwrap_err();
        assert_eq!(refused.code(), "invalid_params");
    }
}

/// Headless clients start schematic-only and create the same addressed board as the GUI.
#[test]
fn optional_board_creation_is_discoverable_revision_checked_and_undoable() {
    let mut server = server();
    let initial = body(&call(&mut server, "execute", json!({"command":"project.new","params":{}})));
    assert_eq!(initial["project"]["boards"], json!([]));
    let schema = body(&call(&mut server, "describe_command", json!({"command":"pcb.create_board"})));
    assert_eq!(schema["params"]["properties"]["expected_revision"]["type"], "integer");
    let stale = call(&mut server, "execute", json!({"command":"pcb.create_board","params":{"expected_revision":0}}));
    assert_eq!(stale["isError"], true);
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), initial);
    let created = body(&call(
        &mut server,
        "execute",
        json!({
            "command":"pcb.create_board", "params":{"name":"Controller","expected_revision":initial["revision"]}
        }),
    ));
    assert_eq!(created["project"]["boards"][0]["name"], "Controller");
    let board = created["project"]["boards"][0]["id"].clone();
    assert_eq!(created["next"]["command"], pcbcraft_engine::INITIALIZE_BOARD_SETUP);
    assert_eq!(created["next"]["board"], board);
    let undone = body(&call(&mut server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"]["boards"], json!([]));
    let redone = body(&call(&mut server, "execute", json!({"command":"edit.redo","params":{}})));
    assert_eq!(redone["project"]["boards"][0]["id"], board);
}

/// A board created without a setup names the setup command as its next step, also when
/// inspection is suppressed; a board created with a setup does not.
#[test]
fn board_creation_without_setup_names_the_setup_step() {
    let create = |setup: Option<Value>, inspect: bool| {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let mut params = json!({"expected_revision":session.revision()});
        if let Some(setup) = setup {
            params["setup"] = setup;
        }
        let result =
            crate::backend::call_session(&mut session, "engine.execute", &json!({"command":"pcb.create_board","inspect":inspect,"params":params}))
                .unwrap();
        (result, session.project().unwrap().board_target().unwrap().board)
    };
    for inspect in [false, true] {
        let (result, board) = create(None, inspect);
        assert_eq!(result["next"]["command"], pcbcraft_engine::INITIALIZE_BOARD_SETUP);
        assert_eq!(result["next"]["board"], json!(board));
        assert!(result["next"]["reason"].as_str().unwrap().contains("copper"));
        let setup = pcbcraft_engine::board::setup::BoardSetup::new_board_draft(2).unwrap();
        let (result, _) = create(Some(json!(setup)), inspect);
        assert!(result.get("next").is_none(), "{result}");
    }
}

/// Opt-in accepted history retains the physical object through the same headless commands.
#[test]
fn accepted_baseline_retains_deleted_source_footprints_through_mcp() {
    let mut server = server();
    for command in [pcbcraft_engine::DELETE_SYMBOL, pcbcraft_engine::DELETE_ITEMS, pcbcraft_engine::sheets::DELETE_SHEET] {
        let described = body(&call(&mut server, "describe_command", json!({"command":command})));
        let summary = described["summary"].as_str().unwrap();
        assert!(summary.contains("accepted baseline") && summary.contains("pending review") && summary.contains("otherwise"), "{described}");
    }
    let execute = |server: &mut Server, command: &str, params: Value| {
        let result = call(server, "execute", json!({"command":command,"params":params}));
        assert_ne!(result["isError"], true, "{result}");
        body(&result)
    };
    execute(&mut server, "project.new", json!({"create_board":true}));
    let state = execute(&mut server, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0,"expected_revision":1}));
    let component = state["project"]["components"][0]["id"].clone();
    let symbol = state["project"]["schematic"]["symbols"][0]["id"].clone();
    let package = state["footprint_catalog"].as_array().unwrap().iter().find(|package| package["id"] == "resistor-0402").unwrap();
    let assigned = execute(
        &mut server,
        pcbcraft_engine::ASSIGN_FOOTPRINT,
        json!({
            "component":component,"library":package["library"],"definition":package["id"],
            "definition_revision":package["revision"],"mapping":{"1":"1","2":"2"},"expected_revision":state["revision"]
        }),
    );
    let placed = execute(
        &mut server,
        pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT,
        json!({
            "component":component,"x_nm":0,"y_nm":0,"expected_revision":assigned["revision"]
        }),
    );
    let initialized = execute(&mut server, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({"expected_revision":placed["revision"]}));
    let removed = execute(&mut server, pcbcraft_engine::DELETE_SYMBOL, json!({"symbol":symbol,"expected_revision":initialized["revision"]}));
    assert_eq!(removed["project"]["components"], json!([]));
    assert_eq!(removed["project"]["board"]["footprints"][0]["id"], placed["project"]["board"]["footprints"][0]["id"]);
    assert_eq!(removed["project"]["board"]["footprints"][0]["pending_removal"], true);
    assert_eq!(removed["project"]["board"]["pending_removals"], json!([component]));
    let restored = execute(&mut server, "edit.undo", json!({}));
    assert_eq!(restored["project"]["components"], placed["project"]["components"]);
    assert_eq!(restored["project"]["board"]["footprints"][0]["pending_removal"], false);
}

/// Headless clients discover explicit populated-board binding adoption and placement-only
/// deletion, using the same revision gates and undo history as the graphical controls.
#[test]
fn populated_setup_and_footprint_deletion_are_discoverable_shared_commands() {
    use pcbcraft_engine::{DELETE_FOOTPRINTS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT};
    let mut s = server();
    let execute = |s: &mut Server, command: &str, params: Value| body(&call(s, "execute", json!({"command":command,"params":params})));
    execute(&mut s, "project.new", json!({"create_board":true}));
    let placed_symbol = execute(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0,"expected_revision":1}));
    let symbol = placed_symbol["project"]["schematic"]["symbols"][0]["id"].clone();
    let original = execute(
        &mut s,
        PLACE_FOOTPRINT,
        json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":0,"y_nm":0,"expected_revision":placed_symbol["revision"]}),
    );
    let schema = body(&call(&mut s, "describe_command", json!({"command":INITIALIZE_BOARD_SETUP})));
    assert_eq!(schema["params"]["properties"]["resolve_existing_footprints"]["type"], "boolean");
    let board = original["project"]["board"]["id"].clone();
    let configured = execute(
        &mut s,
        INITIALIZE_BOARD_SETUP,
        json!({"board":board,"copper_layers":4,"resolve_existing_footprints":true,"expected_revision":original["revision"]}),
    );
    assert!(configured["project"]["board"]["setup"].is_object());
    let schema = body(&call(&mut s, "describe_command", json!({"command":DELETE_FOOTPRINTS})));
    assert_eq!(schema["params"]["properties"]["footprints"]["uniqueItems"], true);
    let footprint = configured["project"]["board"]["footprints"][0]["id"].clone();
    let removed = execute(&mut s, DELETE_FOOTPRINTS, json!({"board":board,"footprints":[footprint],"expected_revision":configured["revision"]}));
    assert_eq!(removed["project"]["board"]["footprints"], json!([]));
    assert_eq!(removed["project"]["board"]["assignments"][0]["placed"], false);
    assert_eq!(removed["project"]["schematic"], original["project"]["schematic"]);
    assert_eq!(execute(&mut s, "edit.undo", json!({}))["project"], configured["project"]);
}

/// A footprint move adds its `dragged_tracks` and `courtyard_overlaps` reports to the project
/// inspection, and keeps them as the whole answer, beside the revision, when inspection is
/// suppressed.
#[test]
fn footprint_moves_report_dragged_tracks_with_and_without_inspection() {
    use pcbcraft_engine::{PLACE_FOOTPRINT, SET_FOOTPRINT_TRANSFORM};
    let mut s = server();
    let execute = |s: &mut Server, command: &str, params: Value, inspect: bool| {
        body(&call(s, "execute", json!({"command":command,"params":params,"inspect":inspect})))
    };
    let created = execute(&mut s, "project.new", json!({"create_board":true}), true);
    let placed_symbol = execute(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0,"expected_revision":created["revision"]}), true);
    let symbol = placed_symbol["project"]["schematic"]["symbols"][0]["id"].clone();
    let placed = execute(
        &mut s,
        PLACE_FOOTPRINT,
        json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":0,"y_nm":0,"expected_revision":placed_symbol["revision"]}),
        true,
    );
    let board = placed["project"]["board"]["id"].clone();
    let footprint = placed["project"]["board"]["footprints"][0]["id"].clone();
    let none = json!({"board":board,"count":0,"truncated":false,"tracks":[]});
    let clear = json!({"board":board,"count":0,"truncated":false,"overlaps":[]});
    let moved = execute(
        &mut s,
        SET_FOOTPRINT_TRANSFORM,
        json!({"footprint":footprint,"x_nm":1_000_000,"y_nm":0,"rotation":0,"expected_revision":placed["revision"]}),
        true,
    );
    assert!(moved["project"].is_object());
    assert_eq!(moved["dragged_tracks"], none);
    assert_eq!(moved["courtyard_overlaps"], clear);
    let turned = execute(
        &mut s,
        SET_FOOTPRINT_TRANSFORM,
        json!({"footprint":footprint,"x_nm":1_000_000,"y_nm":0,"rotation":90,"expected_revision":moved["revision"]}),
        false,
    );
    assert_eq!(turned, json!({"revision":moved["revision"].as_u64().unwrap() + 1,"dragged_tracks":none,"courtyard_overlaps":clear}));
}

/// The shared dispatcher retains clipboard payloads with inspect:false, while paste remains
/// a single ordinary revision-checked edit.
#[test]
fn clipboard_payloads_survive_suppressed_project_inspection() {
    use pcbcraft_engine::clipboard::{COPY, CUT, PASTE};
    let mut server = server();
    let created = body(&call(&mut server, "execute", json!({"command":"project.new","params":{}})));
    let placed =
        body(&call(&mut server, "execute", json!({"command":PLACE_RESISTOR,"params":{"x_nm":0,"y_nm":0,"expected_revision":created["revision"]}})));
    let symbol = placed["project"]["schematic"]["symbols"][0]["id"].clone();
    let selection = json!({"symbols":[symbol],"wires":[]});
    for command in [COPY, CUT] {
        let result = body(&call(
            &mut server,
            "execute",
            json!({"command":command,"inspect":false,"params":{"items":selection,"expected_revision":placed["revision"]}}),
        ));
        assert!(result["clipboard"].as_str().is_some_and(|s| pcbcraft_engine::clipboard::Fragment::from_text(s).is_ok()));
        if command == COPY {
            assert_eq!(result["revision"], placed["revision"]);
        } else {
            let pasted = body(&call(
                &mut server,
                "execute",
                json!({"command":PASTE,"inspect":false,"params":{"text":result["clipboard"],"x_nm":12_700_000,"y_nm":0,"expected_revision":result["revision"]}}),
            ));
            assert!(pasted.get("project").is_none());
        }
    }
    let state = body(&call(&mut server, "inspect_project", json!({})));
    assert_eq!(state["project"]["schematic"]["symbols"].as_array().unwrap().len(), 1);
    assert_eq!(state["project"]["schematic"]["symbols"][0]["x_nm"], 12_700_000);
}

/// Suppressing project inspection still returns the DRC report without changing the project,
/// alongside the clipboard payload exceptions in the shared dispatcher.
#[test]
fn design_check_report_survives_suppressed_project_inspection() {
    let mut server = server();
    let created = body(&call(&mut server, "execute", json!({"command":"project.new","params":{"create_board":true}})));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let response = call(&mut server, "execute", json!({"command":pcbcraft_engine::CHECK_DESIGN,"params":{"clearance_nm":250_000},"inspect":false}));
    assert_ne!(response["isError"], true, "{response}");
    let result = body(&response);
    assert_eq!(result["revision"], created["revision"]);
    assert_eq!(result["design_check"]["rules"]["clearance_nm"], 250_000);
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
}

/// Filters survive lean MCP responses, and malformed arrays fail before checking.
/// Native jobs return the same v1 or v2 report as a blocking check.
#[test]
fn design_check_filters_are_available_through_mcp() {
    let mut server = server();
    let created = body(&call(&mut server, "execute", json!({"command":"project.new","params":{"create_board":true}})));
    let run = |server: &mut _, params| call(server, "execute", json!({"command":pcbcraft_engine::CHECK_DESIGN,"params":params,"inspect":false}));
    let filter = json!({"severities":["error"],"kinds":["clearance"],"nets":["N1"]});
    let response = body(&run(&mut server, filter.clone()));
    assert_eq!(response["revision"], created["revision"]);
    assert_eq!(response["design_check"]["filter"], filter);
    assert_eq!(response["design_check"]["total"], 0);
    // An empty board has neither copper nor a drawn outline to check.
    let unfiltered = body(&run(&mut server, json!({})));
    assert_eq!(unfiltered["design_check"]["total"], 0);
    assert!(unfiltered["design_check"].get("filter").is_none());
    assert!(unfiltered["design_check"].get("overall").is_none());
    let unrestricted = body(&run(&mut server, json!({"nets":[]})));
    assert_eq!(response["design_check"]["overall"], unrestricted["design_check"]["overall"]);
    #[cfg(not(target_arch = "wasm32"))]
    for (params, expected) in [(json!({}), &unfiltered), (json!({"nets":[]}), &unrestricted), (filter, &response)] {
        let tool = crate::design_check::METHOD;
        let start = body(&call(&mut server, tool, json!({"action":"start","params":params})));
        let mut done = Value::Null;
        for _ in 0..32 {
            done = body(&call(&mut server, tool, json!({"action":"poll","job":start["job"]})));
            if done["state"] == "completed" {
                break;
            }
        }
        assert_eq!(done["state"], "completed");
        assert_eq!(done["design_check"], expected["design_check"]);
    }
    assert_eq!(response["design_check"]["overall"]["passed"], true);
    for params in [
        json!({"severities":["unknown"]}),
        json!({"severities":"warning"}),
        json!({"kinds":["unknown"]}),
        json!({"kinds":"short"}),
        json!({"nets":[" "]}),
        json!({"nets":[null]}),
        json!({"nets":["N\n1"]}),
    ] {
        assert_eq!(run(&mut server, params)["isError"], true);
    }
}

/// The read-only assembly orientation report also survives suppressed project inspection.
#[test]
fn assembly_check_report_survives_suppressed_project_inspection() {
    let mut server = server();
    let created = body(&call(&mut server, "execute", json!({"command":"project.new","params":{"create_board":true}})));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let response = call(&mut server, "execute", json!({"command":pcbcraft_engine::CHECK_ASSEMBLY,"params":{},"inspect":false}));
    assert_ne!(response["isError"], true, "{response}");
    let result = body(&response);
    assert_eq!(result["revision"], created["revision"]);
    assert_eq!(result["assembly_check"]["findings"], json!([]));
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
}

/// An explicit unknown board returns the published error code instead of falling back.
#[test]
fn assembly_check_unknown_board_keeps_typed_error() {
    let mut server = server();
    let _ = call(&mut server, "execute", json!({"command":"project.new","params":{"create_board":true}}));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let response = call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::CHECK_ASSEMBLY,"params":{"board":"00000000-0000-0000-0000-000000000000"},"inspect":false}),
    );
    assert_eq!(response["isError"], true, "{response}");
    assert_eq!(response["structuredContent"]["error"]["code"], "not_found");
    assert_eq!(response["structuredContent"]["error"]["message"], "unknown board ID");
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
}

/// Fabrication files survive inspect:false through the shared dispatcher without changing the
/// project, revision or history, alongside clipboard preparation and DRC report results.
#[test]
fn fabrication_files_survive_suppressed_project_inspection() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let project = setup.project().unwrap();
    let board = project.board_target().unwrap();
    let layer = project
        .board_view(board)
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
        .unwrap()
        .id;
    setup.apply(pcbcraft_engine::ADD_DRAWING, &json!({"board":board.board,"layer":layer,"closed":true,"points":[{"x_nm":0,"y_nm":0},{"x_nm":10_000_000,"y_nm":0},{"x_nm":10_000_000,"y_nm":10_000_000},{"x_nm":0,"y_nm":10_000_000}],"expected_revision":setup.revision()})).unwrap();
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let response =
        call(&mut server, "execute", json!({"command":pcbcraft_engine::EXPORT_FABRICATION,"params":{"board":board.board},"inspect":false}));
    assert_ne!(response["isError"], true, "{response}");
    let result = body(&response);
    let files = result["fabrication"]["files"].as_array().unwrap();
    assert!(files.iter().any(|file| file["name"].as_str().unwrap().ends_with("-Outline.gbr")));
    assert!(files.iter().any(|file| file["name"].as_str().unwrap().ends_with("-PTH.drl")));
    assert_eq!(result["fabrication"]["drill_census"]["matched"], true);
    assert_eq!(result["fabrication"]["drill_census"]["mismatches"], json!([]));
    assert_eq!(result["revision"], before["revision"]);
    assert!(result.get("project").is_none());
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
}

/// Replace a test-point report's opening identity, which differs between independent sessions,
/// in its header and in the JSON file text.
fn without_report_opening(report: &Value) -> Value {
    let opening = report["header"]["opening"].as_str().expect("test-point report opening");
    assert_eq!(opening.len(), 64);
    serde_json::from_str(&report.to_string().replace(opening, "<opening>")).unwrap()
}

/// The headless MCP tool returns the same CSV and JSON report as the engine dispatcher without
/// changing history; only the opening identity of each independent session differs.
#[test]
fn test_point_report_uses_the_shared_dispatcher() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = session.project().unwrap().board_target().unwrap().board;
    let mut server = Server::new(Box::new(Headless::with_project(session.snapshot().unwrap())));
    for dry in [false, true] {
        let params = json!({"board":board,"purpose":"assembly","dry_run":dry});
        let expected = session.execute(pcbcraft_engine::EXPORT_TEST_POINTS, &params).unwrap();
        let response = call(&mut server, "execute", json!({"command":pcbcraft_engine::EXPORT_TEST_POINTS,"params":params,"inspect":false}));
        assert_ne!(response["isError"], true, "{response}");
        assert_eq!(without_report_opening(&body(&response)["test_points"]), without_report_opening(&expected["test_points"]));
    }
}

/// Running a saved output recipe through MCP `pcb.export_fabrication` writes captured
/// `.CreationDate` and `.ProjectId` headers and returns provenance without editing the project;
/// ordinary exports without `recipe` keep omitting those headers, combining `recipe` with
/// `configuration` is refused, and unknown recipes are refused.
#[test]
fn fabrication_recipe_export_writes_captured_headers_through_mcp() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let project = setup.project().unwrap();
    let board = project.board_target().unwrap();
    let layers = project.board_view(board).unwrap().layers();
    let outline = layers.iter().find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline).unwrap().id;
    let top = layers.iter().find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper).unwrap().id;
    setup
        .apply(
            pcbcraft_engine::ADD_DRAWING,
            &json!({"board":board.board,"layer":outline,"closed":true,"points":[{"x_nm":0,"y_nm":0},{"x_nm":10_000_000,"y_nm":0},{"x_nm":10_000_000,"y_nm":10_000_000},{"x_nm":0,"y_nm":10_000_000}],"expected_revision":setup.revision()}),
        )
        .unwrap();
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let revision = body(&call(&mut server, "inspect_project", json!({})))["revision"].clone();
    let recipe = "11111111-1111-4111-8111-111111111111";
    let content = json!({
        "name": "Prototype",
        "board": board.board,
        "units": "mm",
        "file_stem": "proto",
        "gerber_layers": [top, outline],
        "drill": true,
        "panel":{"rows":2,"columns":2,"spacing_nm":2_000_000}
    });
    let saved = call(
        &mut server,
        "execute",
        json!({
            "command": pcbcraft_engine::SET_OUTPUT_RECIPE,
            "params": {
                "recipe": recipe,
                "expected_revision": revision,
                "content": content
            }
        }),
    );
    assert_ne!(saved["isError"], true, "{saved}");
    let before = body(&call(&mut server, "inspect_project", json!({})));

    let response = call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::EXPORT_FABRICATION,"params":{"board":board.board,"recipe":recipe,"neutral_net_names":false},"inspect":false}),
    );
    assert_ne!(response["isError"], true, "{response}");
    let result = body(&response);
    let run = &result["fabrication"]["run"];
    assert_eq!(run["recipe"], recipe);
    assert_eq!(result["fabrication"]["manifest"]["selected_outputs"], true);
    assert!(!result["fabrication"]["outline"].is_null());
    assert_eq!(result["fabrication"]["outline"]["width_nm"], 22_000_000);
    assert_eq!(result["fabrication"]["panel_findings"], json!(["Minimum copy gap: 2000000 nm."]));
    let direct = setup.execute(pcbcraft_engine::EXPORT_FABRICATION, &json!({"configuration":content})).unwrap();
    assert_eq!(direct["fabrication"]["outline"], result["fabrication"]["outline"]);
    let captured_at = run["captured_at_utc"].as_str().unwrap();
    let source_revision = run["source_revision"].as_str().unwrap();
    let files = result["fabrication"]["files"].as_array().unwrap();
    let gerbers: Vec<_> = files.iter().filter(|file| file["name"].as_str().unwrap().ends_with(".gbr")).collect();
    assert_eq!(gerbers.len(), 2);
    for file in gerbers {
        let name = file["name"].as_str().unwrap();
        let text = file["contents"].as_str().unwrap();
        assert!(name.starts_with("proto-"), "{name}");
        assert!(text.contains(&format!("%TF.CreationDate,{captured_at}*%\n")), "{text}");
        assert!(text.contains(&format!(",{},", board.project)), "{text}");
        assert!(text.contains(&format!(",{source_revision}*%\n")), "{text}");
    }
    assert!(files.iter().any(|file| file["name"] == "proto-PTH.drl"));
    assert_eq!(result["revision"], before["revision"]);
    assert!(result.get("project").is_none());

    let ordinary =
        call(&mut server, "execute", json!({"command":pcbcraft_engine::EXPORT_FABRICATION,"params":{"board":board.board},"inspect":false}));
    assert_ne!(ordinary["isError"], true, "{ordinary}");
    let ordinary_body = body(&ordinary);
    assert!(ordinary_body["fabrication"].get("run").is_none());
    for file in ordinary_body["fabrication"]["files"].as_array().unwrap() {
        let text = file["contents"].as_str().unwrap();
        assert!(!text.contains("%TF.CreationDate,") && !text.contains("%TF.ProjectId,"));
    }

    let conflict = call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::EXPORT_FABRICATION,"params":{"board":board.board,"recipe":recipe,"configuration":content},"inspect":false}),
    );
    assert_eq!(conflict["isError"], true, "{conflict}");

    let null_configuration = call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::EXPORT_FABRICATION,"params":{"board":board.board,"recipe":recipe,"configuration":null},"inspect":false}),
    );
    assert_ne!(null_configuration["isError"], true, "{null_configuration}");
    assert_eq!(body(&null_configuration)["fabrication"]["run"]["recipe"], recipe);

    let missing = call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::EXPORT_FABRICATION,"params":{"board":board.board,"recipe":"22222222-2222-4222-8222-222222222222"},"inspect":false}),
    );
    assert_eq!(missing["isError"], true, "{missing}");
    let neutral_recipe = call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::EXPORT_FABRICATION,"params":{"board":board.board,"recipe":recipe,"neutral_net_names":true},"inspect":false}),
    );
    assert_eq!(neutral_recipe["isError"], true, "{neutral_recipe}");
    assert!(neutral_recipe.to_string().contains("neutral_net_names is not supported when running a saved output recipe"), "{neutral_recipe}");
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
}

/// Positive recipe-free `neutral_net_names: true` export through MCP renames copper `.N` values
/// to `N1`, `N2`, ... while keeping manifest hashes, origin, drill chart and project state sound;
/// command discovery explicitly excludes `recipe` when `neutral_net_names` is `true`.
#[test]
fn fabrication_neutral_net_names_succeeds_and_discovery_schema_forbids_recipe_combination() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let project = setup.project().unwrap();
    let board = project.board_target().unwrap();
    let outline_layer = project
        .board_view(board)
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
        .unwrap()
        .id;
    setup
        .apply(
            pcbcraft_engine::ADD_DRAWING,
            &json!({"board":board.board,"layer":outline_layer,"closed":true,
                "points":[{"x_nm":0,"y_nm":0},{"x_nm":10_000_000,"y_nm":0},{"x_nm":10_000_000,"y_nm":10_000_000},{"x_nm":0,"y_nm":10_000_000}],
                "expected_revision":setup.revision()}),
        )
        .unwrap();
    for (idx, name) in ["SIG_B", "SIG_A"].into_iter().enumerate() {
        let y = (idx as i64) * 5_000_000;
        setup
            .apply(
                pcbcraft_engine::net_labels::ADD,
                &json!({"name":name,"style":"global","x_nm":-50_000_000,"y_nm":y,"expected_revision":setup.revision()}),
            )
            .unwrap();
        let target = setup.project().unwrap().inspect_net_registry().unwrap()["nets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|net| net["name"] == name)
            .map(|net| json!({"kind":"derived","anchor":net["anchor"]}))
            .unwrap();
        setup
            .apply(
                pcbcraft_engine::ADD_VIA,
                &json!({"at":{"x_nm":(idx as i64 + 1) * 2_000_000,"y_nm":5_000_000},"target":target,"expected_revision":setup.revision()}),
            )
            .unwrap();
    }

    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let described = body(&call(&mut server, "describe_command", json!({"command":pcbcraft_engine::EXPORT_FABRICATION})));
    assert_eq!(described["params"]["if"], json!({"required":["recipe"]}));
    assert_eq!(described["params"]["then"], json!({"properties":{"configuration":{"type":"null"}}}));
    assert_eq!(
        described["params"]["allOf"],
        json!([{
            "if": {"properties": {"neutral_net_names": {"const": true}}, "required": ["neutral_net_names"]},
            "then": {"properties": {"recipe": false}}
        }])
    );

    let before = body(&call(&mut server, "inspect_project", json!({})));
    let design_resp = call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::EXPORT_FABRICATION,"params":{"board":board.board,"neutral_net_names":false},"inspect":false}),
    );
    assert_ne!(design_resp["isError"], true, "{design_resp}");
    let design = body(&design_resp);

    let neutral_resp = call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::EXPORT_FABRICATION,"params":{"board":board.board,"neutral_net_names":true},"inspect":false}),
    );
    assert_ne!(neutral_resp["isError"], true, "{neutral_resp}");
    let neutral = body(&neutral_resp);
    assert_eq!(neutral["revision"], before["revision"]);
    assert!(neutral.get("project").is_none());
    assert_eq!(neutral["fabrication"]["origin"], design["fabrication"]["origin"]);
    assert_eq!(neutral["fabrication"]["drill_chart"], design["fabrication"]["drill_chart"]);

    let files = neutral["fabrication"]["files"].as_array().unwrap();
    let design_files = design["fabrication"]["files"].as_array().unwrap();
    assert_eq!(files.len(), design_files.len());
    let manifest_files = neutral["fabrication"]["manifest"]["files"].as_array().unwrap();
    let design_manifest_files = design["fabrication"]["manifest"]["files"].as_array().unwrap();
    assert_eq!(manifest_files.len(), files.len());
    for ((file, entry), design_entry) in files.iter().zip(manifest_files).zip(design_manifest_files) {
        let name = file["name"].as_str().unwrap();
        let contents = file["contents"].as_str().unwrap();
        assert_eq!(entry["name"], name);
        assert_eq!(entry["size_bytes"], contents.len());
        if name.ends_with(".gbr") && contents.contains("%TF.FileFunction,Copper,") {
            assert_ne!(entry["sha256"], design_entry["sha256"], "neutral copper hash should reflect renamed .N fields");
        } else {
            assert_eq!(entry["sha256"], design_entry["sha256"], "non-copper output {name} must stay byte-identical");
        }
    }
    let expected = setup.execute(pcbcraft_engine::EXPORT_FABRICATION, &json!({"board":board.board,"neutral_net_names":true})).unwrap();
    assert_eq!(neutral["fabrication"], expected["fabrication"]);

    let copper_text: String =
        files.iter().filter(|f| f["name"].as_str().unwrap().ends_with(".gbr")).map(|f| f["contents"].as_str().unwrap()).collect();
    assert!(copper_text.contains("%TO.N,N1*%\n") && copper_text.contains("%TO.N,N2*%\n"));
    assert!(!copper_text.contains("%TO.N,SIG_A*%\n") && !copper_text.contains("%TO.N,SIG_B*%\n"));
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
}

/// The Base BOM and placement files survive inspect:false and are the same through headless and
/// live MCP, without changing the project, revision or history.
#[test]
fn assembly_files_match_through_headless_and_live_mcp() {
    use crate::live::{Editor, call_editor};
    use pcbcraft_engine::{APPLY_UPDATE, ASSIGN_FOOTPRINT, EXPORT_ASSEMBLY, PLACE_ASSIGNED_FOOTPRINT, PREVIEW_UPDATE};
    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        fn inspect(&self) -> Value {
            json!({})
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), crate::Failure> {
            Err("not a window operation".into())
        }
    }
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    let component = setup.inspect()["project"]["components"][0]["id"].clone();
    let definition = setup.project().unwrap().footprint_catalog().into_iter().find(|definition| definition.id == "resistor-0402").unwrap();
    setup.apply(ASSIGN_FOOTPRINT, &json!({"component":component,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":setup.revision()})).unwrap();
    let preview = setup.execute(PREVIEW_UPDATE, &json!({"expected_revision":setup.revision()})).unwrap()["board_update_preview"].clone();
    setup.apply(APPLY_UPDATE, &json!({"plan_token":preview["plan_token"],"expected_revision":setup.revision()})).unwrap();
    setup
        .apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":2_000_000,"y_nm":-1_000_000,"expected_revision":setup.revision()}))
        .unwrap();
    let expected = setup.export_assembly(&json!({})).unwrap();
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let response = call(&mut server, "execute", json!({"command":EXPORT_ASSEMBLY,"params":{},"inspect":false}));
    assert_ne!(response["isError"], true, "{response}");
    let result = body(&response);
    assert_eq!(result["assembly"]["files"], json!(expected));
    assert!(result["assembly"]["files"][2]["contents"].as_str().unwrap().contains("R1,R,Resistor 0402 (1005 metric),2.0000,1.0000,0,top,"));
    assert_eq!(result["revision"], before["revision"]);
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    let mut live = Session::default();
    live.open_snapshot(setup.snapshot().unwrap());
    let mut editor = OpenEditor(live);
    let request = json!({"method":"engine.execute","params":{"command":EXPORT_ASSEMBLY,"params":{},"inspect":false}});
    assert_eq!(call_editor(&mut editor, &request).unwrap()["assembly"], result["assembly"]);

    // A variant made through MCP leaves R1 off its placement file, live and headless alike.
    let variant = "00000000-0000-0000-0000-000000000084";
    let ordinal = component.as_str().unwrap();
    for (command, params) in [
        (pcbcraft_engine::CREATE_VARIANT, json!({"variant":variant,"name":"Lite"})),
        (pcbcraft_engine::SET_VARIANT_POPULATION, json!({"variant":variant,"population":{ordinal:false}})),
    ] {
        let revision = body(&call(&mut server, "inspect_project", json!({})))["revision"].clone();
        let mut params = params;
        params["expected_revision"] = revision;
        let response = call(&mut server, "execute", json!({"command":command,"params":params.clone(),"inspect":false}));
        assert_ne!(response["isError"], true, "{response}");
        let request = json!({"method":"engine.execute","params":{"command":command,"params":params,"inspect":false}});
        call_editor(&mut editor, &request).unwrap();
    }
    let response = call(&mut server, "execute", json!({"command":EXPORT_ASSEMBLY,"params":{"variant":variant},"inspect":false}));
    assert_ne!(response["isError"], true, "{response}");
    let lite = body(&response)["assembly"].clone();
    assert!(lite["files"][0]["name"].as_str().unwrap().contains("-Lite-"), "{lite}");
    assert!(!lite["files"][2]["contents"].as_str().unwrap().contains("R1,"), "{lite}");
    let request = json!({"method":"engine.execute","params":{"command":EXPORT_ASSEMBLY,"params":{"variant":variant},"inspect":false}});
    assert_eq!(call_editor(&mut editor, &request).unwrap()["assembly"], lite);

    // A saved recipe with custom JLC placement columns gives identical bytes through headless MCP
    // and live MCP, and dry_run's placement_preview matches the written placement file byte for byte.
    let board_id = setup.project().unwrap().board_target().unwrap().board;
    let recipe_id = "00000000-0000-0000-0000-000000001272";
    let recipe_content = json!({
        "name": "JLC Assembly",
        "board": board_id,
        "units": "mm",
        "file_stem": "jlc-demo",
        "gerber_layers": [],
        "drill": true,
        "placement_columns": [
            {"field": "reference", "title": "Designator"},
            {"field": "x_mm", "title": "Mid X"},
            {"field": "y_mm", "title": "Mid Y"},
            {"field": "side", "title": "Layer"},
            {"field": "rotation_deg", "title": "Rotation"},
        ],
    });
    let revision = body(&call(&mut server, "inspect_project", json!({})))["revision"].clone();
    let set_cmd = pcbcraft_engine::board::output_recipe::SET_OUTPUT_RECIPE;
    let set_params = json!({"recipe":recipe_id,"content":recipe_content,"expected_revision":revision});
    let set_response = call(&mut server, "execute", json!({"command":set_cmd,"params":set_params.clone(),"inspect":false}));
    assert_ne!(set_response["isError"], true, "{set_response}");
    let live_set = json!({"method":"engine.execute","params":{"command":set_cmd,"params":set_params,"inspect":false}});
    call_editor(&mut editor, &live_set).unwrap();

    let dry_params = json!({"recipe":recipe_id,"dry_run":true});
    let dry_response = call(&mut server, "execute", json!({"command":EXPORT_ASSEMBLY,"params":dry_params.clone(),"inspect":false}));
    assert_ne!(dry_response["isError"], true, "{dry_response}");
    let dry_headless = body(&dry_response)["assembly"].clone();
    assert_eq!(dry_headless["dry_run"], json!(true));
    assert!(dry_headless["files"].as_array().unwrap().iter().all(|file| file.get("contents").is_none()));
    let live_dry = json!({"method":"engine.execute","params":{"command":EXPORT_ASSEMBLY,"params":dry_params,"inspect":false}});
    let dry_live = call_editor(&mut editor, &live_dry).unwrap()["assembly"].clone();
    assert_eq!(dry_live, dry_headless);

    let full_params = json!({"recipe":recipe_id});
    let full_response = call(&mut server, "execute", json!({"command":EXPORT_ASSEMBLY,"params":full_params.clone(),"inspect":false}));
    assert_ne!(full_response["isError"], true, "{full_response}");
    let full_headless = body(&full_response)["assembly"].clone();
    let live_full = json!({"method":"engine.execute","params":{"command":EXPORT_ASSEMBLY,"params":full_params,"inspect":false}});
    let full_live = call_editor(&mut editor, &live_full).unwrap()["assembly"].clone();
    assert_eq!(full_live, full_headless);
    let written = full_headless["files"][2]["contents"].as_str().unwrap();
    let preview = dry_headless["placement_preview"]["contents"].as_str().unwrap();
    assert!(preview.starts_with("Designator,Mid X,Mid Y,Layer,Rotation\r\nR1,2.0000,1.0000,top,0\r\n"), "{preview:?}");
    assert!(written.as_bytes().starts_with(preview.as_bytes()));
}

/// The assembly drawing PDF survives inspect:false and is the same through headless and live
/// MCP, without changing the project or revision.
#[test]
fn assembly_drawing_matches_through_headless_and_live_mcp() {
    use crate::live::{Editor, call_editor};
    use pcbcraft_engine::{
        ADD_DRAWING, ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT,
        board::{assembly::drawing::EXPORT_ASSEMBLY_DRAWING, setup::LayerPurpose},
    };
    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        fn inspect(&self) -> Value {
            json!({})
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), crate::Failure> {
            Err("not a window operation".into())
        }
    }
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    let component = setup.inspect()["project"]["components"][0]["id"].clone();
    let definition = setup.project().unwrap().footprint_catalog().into_iter().find(|definition| definition.id == "resistor-0402").unwrap();
    setup.apply(ASSIGN_FOOTPRINT, &json!({"component":component,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":setup.revision()})).unwrap();
    setup
        .apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":2_000_000,"y_nm":1_000_000,"expected_revision":setup.revision()}))
        .unwrap();
    let project = setup.project().unwrap();
    let edge = project
        .board_view(project.board_target().unwrap())
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == LayerPurpose::Outline)
        .unwrap()
        .id;
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    setup.apply(ADD_DRAWING, &json!({"layer":edge,"points":[p(0,0),p(5_000_000,0),p(5_000_000,3_000_000),p(0,3_000_000)],"closed":true,"expected_revision":setup.revision()})).unwrap();
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let response = call(&mut server, "execute", json!({"command":EXPORT_ASSEMBLY_DRAWING,"params":{},"inspect":false}));
    assert_ne!(response["isError"], true, "{response}");
    let result = body(&response);
    assert_eq!(result["sides"], json!(["front"]));
    assert_eq!(result["file"]["encoding"], "base64");
    assert!(result["file"]["name"].as_str().unwrap().ends_with("-Assembly_Drawing.pdf"), "{result}");
    assert!(result["file"]["contents"].as_str().unwrap().starts_with("JVBERi0xLjQK"), "a PDF 1.4 header");
    assert_eq!(result["revision"], before["revision"]);
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    let mut live = Session::default();
    live.open_snapshot(setup.snapshot().unwrap());
    let mut editor = OpenEditor(live);
    let request = json!({"method":"engine.execute","params":{"command":EXPORT_ASSEMBLY_DRAWING,"params":{},"inspect":false}});
    let reply = call_editor(&mut editor, &request).unwrap();
    assert_eq!([&reply["file"], &reply["sides"]], [&result["file"], &result["sides"]]);
}

/// A project with no board answers the BOM rows and files through headless MCP, also in a
/// read-only session, and the same through live MCP. A variant made through MCP marks its part
/// DNP and names the files; nothing is edited by either read.
#[test]
fn schematic_bom_rows_and_files_through_headless_read_only_and_live_mcp() {
    use crate::live::{Editor, call_editor};
    use pcbcraft_engine::{BOM, CREATE_VARIANT, EXPORT_BOM, SET_VARIANT_POPULATION, SessionScope};
    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        fn inspect(&self) -> Value {
            json!({})
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), crate::Failure> {
            Err("not a window operation".into())
        }
    }
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"name":"Sensor"})).unwrap();
    for x in [0, 10_000_000] {
        setup.apply(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    }
    assert!(setup.project().unwrap().board_target().is_none());
    let r2 = setup.inspect()["project"]["components"][1]["id"].as_str().unwrap().to_owned();
    let variant = "00000000-0000-0000-0000-000000000084";
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    for (command, params) in [
        (CREATE_VARIANT, json!({"variant":variant,"name":"Lite"})),
        (SET_VARIANT_POPULATION, json!({"variant":variant,"population":{r2.as_str():false}})),
    ] {
        let mut params = params;
        params["expected_revision"] = body(&call(&mut server, "inspect_project", json!({})))["revision"].clone();
        let response = call(&mut server, "execute", json!({"command":command,"params":params.clone(),"inspect":false}));
        assert_ne!(response["isError"], true, "{response}");
        params["expected_revision"] = json!(setup.revision());
        setup.apply(command, &params).unwrap();
    }
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let execute = |server: &mut Server, command: &str, params: Value| {
        let response = call(server, "execute", json!({"command":command,"params":params,"inspect":false}));
        assert_ne!(response["isError"], true, "{response}");
        body(&response)
    };
    let rows = execute(&mut server, BOM, json!({"variant":variant}));
    assert_eq!(rows["variant"], json!({"id":variant,"name":"Lite"}));
    assert_eq!(rows["columns"][7], "DNP");
    assert_eq!(rows["rows"].as_array().unwrap().len(), 2, "{rows}");
    assert_eq!(rows["rows"][1][7], "DNP");
    let grouped = execute(&mut server, BOM, json!({"variant":variant,"grouped":true}));
    assert_eq!(grouped["rows"], json!([["R1", "R", "", "", "", "", "", "1"]]));
    let csv = execute(&mut server, EXPORT_BOM, json!({"format":"csv","variant":variant}));
    assert_eq!(csv["file"]["name"], "Sensor-Lite-BOM.csv");
    assert_eq!(csv["file"]["encoding"], "utf-8");
    assert!(csv["file"]["contents"].as_str().unwrap().starts_with("Reference,Value,Footprint"), "{csv}");
    let xlsx = execute(&mut server, EXPORT_BOM, json!({"format":"xlsx"}));
    assert_eq!(xlsx["file"]["name"], "Sensor-BOM.xlsx");
    assert_eq!(xlsx["file"]["encoding"], "base64");
    assert!(xlsx["file"]["contents"].as_str().unwrap().starts_with("UEsDB"), "a ZIP container");
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before, "reading the BOM edits nothing");

    let mut read_only = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, setup.snapshot())));
    // Each host counts its own revisions; the rest of every answer must agree.
    let same = |mut answer: Value, expected: &Value| {
        answer["revision"] = expected["revision"].clone();
        assert_eq!(&answer, expected);
    };
    same(execute(&mut read_only, BOM, json!({"variant":variant})), &rows);
    same(execute(&mut read_only, EXPORT_BOM, json!({"format":"csv","variant":variant})), &csv);
    let refused = call(
        &mut read_only,
        "execute",
        json!({"command":CREATE_VARIANT,"params":{"variant":variant,"name":"Again","expected_revision":rows["revision"]}}),
    );
    assert_eq!(refused["isError"], true, "{refused}");

    let mut live = Session::default();
    live.open_snapshot(setup.snapshot().unwrap());
    let mut editor = OpenEditor(live);
    for (command, params, expected) in [(BOM, json!({"variant":variant}), &rows), (EXPORT_BOM, json!({"format":"csv","variant":variant}), &csv)] {
        let request = json!({"method":"engine.execute","params":{"command":command,"params":params,"inspect":false}});
        same(call_editor(&mut editor, &request).unwrap(), expected);
    }
}

/// The placement origin is set through the shared dispatcher, and the fabrication result names
/// the origin its coordinates are measured from.
#[test]
fn fabrication_result_names_the_placement_origin_it_used() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let project = setup.project().unwrap();
    let board = project.board_target().unwrap();
    let layer = project
        .board_view(board)
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
        .unwrap()
        .id;
    setup.apply(pcbcraft_engine::ADD_DRAWING, &json!({"board":board.board,"layer":layer,"closed":true,"points":[{"x_nm":0,"y_nm":0},{"x_nm":10_000_000,"y_nm":0},{"x_nm":10_000_000,"y_nm":10_000_000},{"x_nm":0,"y_nm":10_000_000}],"expected_revision":setup.revision()})).unwrap();
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let description = call(&mut server, "describe_command", json!({"command":pcbcraft_engine::SET_PLACEMENT_ORIGIN}));
    assert_ne!(description["isError"], true, "{description}");
    let export = |server: &mut Server| {
        let response = call(server, "execute", json!({"command":pcbcraft_engine::EXPORT_FABRICATION,"params":{"board":board.board},"inspect":false}));
        assert_ne!(response["isError"], true, "{response}");
        body(&response)["fabrication"]["origin"].clone()
    };
    assert_eq!(export(&mut server)["source"], json!({"kind":"builtin"}));
    let revision = body(&call(&mut server, "inspect_project", json!({})))["revision"].clone();
    let response = call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::SET_PLACEMENT_ORIGIN,"params":{"board":board.board,"expected_revision":revision,"origin":{"kind":"outline_lower_left"}}}),
    );
    assert_ne!(response["isError"], true, "{response}");
    let authored = &body(&response)["project"]["boards"][0]["placement_origin"]["authored"];
    let origin = export(&mut server);
    assert_eq!(origin["anchor"], json!({"kind":"outline_lower_left"}));
    assert_eq!(origin["source"], json!({"kind":"board","origin":authored["id"]}));
    assert_eq!(origin["at"], json!({"x_nm":0,"y_nm":10_000_000}));
    assert_eq!(origin["axes"], "x_right_y_up");
}

/// Immutable profiles are pinned, previewed, adopted and retired through the shared dispatcher;
/// malformed content is refused without changing the catalog or board adoption.
#[test]
fn assembly_output_profiles_round_trip_through_execute() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = setup.project().unwrap().board_target().unwrap().board;
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let description = call(&mut server, "describe_command", json!({"command":pcbcraft_engine::SET_ASSEMBLY_PROFILE}));
    assert_ne!(description["isError"], true, "{description}");
    let set = |server: &mut Server, profile: Option<&Value>, content: Value| {
        let revision = body(&call(server, "inspect_project", json!({})))["revision"].clone();
        let mut params = json!({"expected_revision":revision,"content":content});
        if let Some(profile) = profile {
            params["profile"] = profile.clone();
        }
        call(server, "execute", json!({"command":pcbcraft_engine::SET_ASSEMBLY_PROFILE,"params":params}))
    };
    let profile = json!({"revision":1,"provenance":{"kind":"authored"},"name":"Reel","bottom_side":"viewed_from_bottom","corrections":[
        {"library":"basic-components","definition":"sot23","rotation":180},
        {"library":"basic-components","definition":"capacitor-0402","centroid":{"x_nm":100_000,"y_nm":0}}
    ]});
    let response = set(&mut server, None, profile);
    assert_ne!(response["isError"], true, "{response}");
    let profiles = body(&response)["project"]["assembly_profiles"]["revisions"].clone();
    assert_eq!(profiles.as_array().unwrap().len(), 1);
    assert_eq!(profiles[0]["format"], "pcbcraft-assembly-profile/1");
    assert_eq!(profiles[0]["content"]["bottom_side"], "viewed_from_bottom");
    assert_eq!(profiles[0]["content"]["corrections"][0]["definition"], "capacitor-0402", "corrections come back in canonical order");
    assert_eq!(profiles[0]["content"]["corrections"][1], json!({"library":"basic-components","definition":"sot23","rotation":180}));
    assert_eq!(body(&response)["project"]["boards"][0]["assembly_profiles"], json!([]));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let mut adoption = json!({"board":board,"expected_revision":before["revision"],"profile":profiles[0]["id"],"revision":1});
    let reviewed = call(&mut server, "execute", json!({"command":pcbcraft_engine::PREVIEW_ASSEMBLY_PROFILE,"params":adoption,"inspect":false}));
    assert_ne!(reviewed["isError"], true, "{reviewed}");
    let review = body(&reviewed);
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    adoption["acceptance"] = review["acceptance"].clone();
    let accepted = call(&mut server, "execute", json!({"command":pcbcraft_engine::ADOPT_ASSEMBLY_PROFILE,"params":adoption}));
    assert_ne!(accepted["isError"], true, "{accepted}");

    let refused = set(
        &mut server,
        None,
        json!({"revision":1,"provenance":{"kind":"authored"},"name":"Bad","corrections":[{"library":"basic-components","definition":"sot23","rotation":360}]}),
    );
    assert_eq!(refused["isError"], true, "{refused}");
    assert_eq!(refused["content"][0]["type"], "text");
    let reason = refused["content"][0]["text"].as_str().unwrap();
    assert!(reason.contains("`content`") && reason.contains("immutable profile content"), "{refused}");
    let inspected = body(&call(&mut server, "inspect_project", json!({})));
    assert_eq!(inspected["project"]["assembly_profiles"]["revisions"], profiles);
    assert_eq!(inspected["project"]["boards"][0]["assembly_profiles"], json!([{"profile":profiles[0]["id"],"revision":1}]));

    let response = set(&mut server, Some(&profiles[0]["id"]), Value::Null);
    assert_ne!(response["isError"], true, "{response}");
    assert_eq!(body(&response)["project"]["boards"][0]["assembly_profiles"], inspected["project"]["boards"][0]["assembly_profiles"]);
    assert_eq!(body(&response)["project"]["assembly_profiles"]["heads"][0]["removed"], true);
    assert_eq!(body(&response)["project"]["assembly_profiles"]["revisions"], profiles);
}

/// Suppressing inspection preserves identical read-only profile previews on headless and live dispatch.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn assembly_output_profiles_preview_through_headless_and_live() {
    use crate::{
        Backend,
        live::{Editor, call_editor},
    };
    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        /// The live dispatcher uses this same command session.
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        /// This fixture has no modal interaction.
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        /// The fixture exposes engine commands only.
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        /// No editor-local state participates in a profile review.
        fn inspect(&self) -> Value {
            json!({})
        }
        /// A mistaken window dispatch fails explicitly with an unavailable failure.
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), crate::Failure> {
            Err("not a window operation".into())
        }
    }
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    let id = "00000000-0000-0000-0000-000000000093";
    setup.apply(pcbcraft_engine::SET_ASSEMBLY_PROFILE,&json!({"expected_revision":setup.revision(),"profile":id,"content":{"revision":1,"name":"Portable","provenance":{"kind":"authored"},"bottom_side":"viewed_from_bottom"}})).unwrap();
    let board = setup.project().unwrap().board_target().unwrap().board;
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = Session::default();
    live.open_snapshot(snapshot);
    let mut editor = OpenEditor(live);
    let before = headless.call("project.inspect", json!({})).unwrap();
    let params = json!({"board":board,"expected_revision":before["revision"],"profile":id,"revision":1});
    let request = json!({"command":pcbcraft_engine::PREVIEW_ASSEMBLY_PROFILE,"params":params,"inspect":false});
    let headless_review = headless.call("engine.execute", request.clone()).unwrap();
    let live_review = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap();
    assert_eq!(serde_json::to_vec(&headless_review).unwrap(), serde_json::to_vec(&live_review).unwrap());
    assert!(headless_review["acceptance"].as_str().is_some_and(|digest| digest.len() == 64));
    assert_eq!(headless.call("project.inspect", json!({})).unwrap(), before);
    assert_eq!(editor.0.inspect(), before);
    let mut accept = params;
    accept["acceptance"] = headless_review["acceptance"].clone();
    let request = json!({"command":pcbcraft_engine::ADOPT_ASSEMBLY_PROFILE,"params":accept,"inspect":false});
    assert_eq!(
        headless.call("engine.execute", request.clone()).unwrap(),
        call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap()
    );
    assert_eq!(headless.call("project.inspect", json!({})).unwrap(), editor.0.inspect());
}

/// A netlist export with inspect:false still returns its file and leaves the project unchanged.
#[test]
fn netlist_file_survives_suppressed_project_inspection() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({})).unwrap();
    setup.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let response = call(&mut server, "execute", json!({"command":pcbcraft_engine::netlist::EXPORT_NETLIST,"params":{},"inspect":false}));
    assert_ne!(response["isError"], true, "{response}");
    let result = body(&response);
    let files = result["netlist"]["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert!(files[0]["name"].as_str().unwrap().ends_with("-netlist.json"));
    assert!(files[0]["contents"].as_str().unwrap().contains("\"components\""));
    assert_eq!(result["revision"], before["revision"]);
    assert!(result.get("project").is_none());
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
}

/// A netlist comparison with inspect:false still returns its result and leaves the project unchanged.
#[test]
fn netlist_comparison_survives_suppressed_project_inspection() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({})).unwrap();
    setup.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let exported = body(&call(&mut server, "execute", json!({"command":pcbcraft_engine::netlist::EXPORT_NETLIST,"params":{},"inspect":false})));
    let text = exported["netlist"]["files"][0]["contents"].clone();
    let params = json!({"netlist":text});
    let response = call(&mut server, "execute", json!({"command":pcbcraft_engine::netlist::COMPARE_NETLIST,"params":params,"inspect":false}));
    assert_ne!(response["isError"], true, "{response}");
    let result = body(&response);
    assert_eq!(result["comparison"]["matches"], true);
    assert_eq!(result["comparison"]["identical"], true);
    assert_eq!(result["comparison"]["found"]["components"], 1);
    assert_eq!(result["revision"], before["revision"]);
    assert!(result.get("project").is_none());
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
}

/// Multi-input and full-tree comparisons through MCP (accepted and refused) keep project state,
/// revision and Undo/Redo history untouched.
#[test]
fn mcp_compare_inputs_and_full_preserve_project_and_undo_history() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"name":"Initial"})).unwrap();
    setup.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let before_rename = body(&call(&mut server, "inspect_project", json!({})));
    let renamed = call(&mut server, "execute", json!({"command":"project.rename","params":{"name":"Named"}}));
    assert_ne!(renamed["isError"], true, "{renamed}");
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let exported = body(&call(&mut server, "execute", json!({"command":pcbcraft_engine::netlist::EXPORT_NETLIST,"params":{},"inspect":false})));
    let text = exported["netlist"]["files"][0]["contents"].clone();

    for inspect in [false, true] {
        let params = json!({"inputs":["open",{"netlist":text}],"report":"full"});
        let response = call(&mut server, "execute", json!({"command":pcbcraft_engine::netlist::COMPARE_NETLIST,"params":params,"inspect":inspect}));
        assert_ne!(response["isError"], true, "{response}");
        let result = body(&response);
        assert_eq!(result["revision"], before["revision"]);
        assert_eq!(result["comparison"]["matches"], true);
        assert_eq!(result["comparison"]["identical"], true);
        assert_eq!(result["comparison"]["comparisons"].as_array().unwrap().len(), 1);
        assert!(result["comparison"]["nets"].is_array());
        assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    }

    for refused in [
        json!({}),
        json!({"netlist":text,"inputs":["open","open"]}),
        json!({"inputs":["open"]}),
        json!({"inputs":vec!["open"; pcbcraft_engine::netlist::compare::MAX_INPUTS + 1]}),
        json!({"inputs":["open",{"netlist":text}],"report":"tree"}),
    ] {
        let response = call(&mut server, "execute", json!({"command":pcbcraft_engine::netlist::COMPARE_NETLIST,"params":refused,"inspect":false}));
        assert_eq!(response["isError"], true, "{refused}: {response}");
        assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    }

    let undone = call(&mut server, "execute", json!({"command":"edit.undo","params":{}}));
    assert_ne!(undone["isError"], true, "{undone}");
    assert_eq!(body(&call(&mut server, "inspect_project", json!({})))["project"]["name"], before_rename["project"]["name"]);
    let redone = call(&mut server, "execute", json!({"command":"edit.redo","params":{}}));
    assert_ne!(redone["isError"], true, "{redone}");
    assert_eq!(body(&call(&mut server, "inspect_project", json!({})))["project"]["name"], before["project"]["name"]);
}

/// Mirrored twin comparison over MCP (`project.compare_netlist` with `pin_map`) lists only the
/// differing pin, refuses malformed maps, and preserves project state and Undo/Redo history.
#[test]
fn mcp_compare_pin_map_checks_mirrored_twins_and_preserves_history() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"name":"Twin Base"})).unwrap();
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let before_rename = body(&call(&mut server, "inspect_project", json!({})));
    call(&mut server, "execute", json!({"command":"project.rename","params":{"name":"Twin Guard"}}));
    let before = body(&call(&mut server, "inspect_project", json!({})));

    let doc = |part: &str, moved: bool| {
        let (first, second) = if moved { (vec!["1"], vec!["2", "3"]) } else { (vec!["1", "3"], vec!["2"]) };
        let terms = |pins: Vec<&str>| pins.into_iter().map(|t| json!({"part":part,"terminal":t})).collect::<Vec<_>>();
        json!({
            "format":"pcbcraft-netlist/1",
            "project":{"id":"00000000-0000-4000-8000-000000000099","name":"Twin"},
            "basis":"schematic",
            "components":[{
                "id":part,"kind":"part","reference":"U1","value":"",
                "definition":{"library":"test","id":"U1","revision":1},"units":[],
                "terminals":[
                    {"terminal":"1","name":null,"electrical_type":"passive"},
                    {"terminal":"2","name":null,"electrical_type":"passive"},
                    {"terminal":"3","name":null,"electrical_type":"passive"}
                ]
            }],
            "nets":[
                {"id":"00000000-0000-4000-8000-000000000001","name":"N1","names":["N1"],"terminals":terms(first)},
                {"id":"00000000-0000-4000-8000-000000000002","name":"N2","names":["N2"],"terminals":terms(second)}
            ],
            "unconnected":[]
        })
    };
    let pair = |a: &str, b: &str| json!({"reference":{"part":"component-1","terminal":a},"twin":{"part":"component-9","terminal":b}});
    let pin_map = json!([pair("1", "2"), pair("2", "1"), pair("3", "3")]);
    let reference = doc("component-1", false).to_string();

    for moved in [false, true] {
        let mut mirror = doc("component-9", moved);
        mirror["nets"][0]["terminals"][0]["terminal"] = json!("2");
        mirror["nets"][1]["terminals"][0]["terminal"] = json!("1");
        let params = json!({"inputs":[{"netlist":reference},{"netlist":mirror.to_string()}],"pin_map":pin_map});
        let response = call(&mut server, "execute", json!({"command":pcbcraft_engine::netlist::COMPARE_NETLIST,"params":params,"inspect":false}));
        assert_ne!(response["isError"], true, "{response}");
        let result = body(&response);
        assert_eq!(result["revision"], before["revision"]);
        assert_eq!(result["comparison"]["matches"], !moved, "{result}");
        let mut expected = pair("3", "3");
        expected["reference_net"] = json!("N1");
        expected["twin_net"] = json!("N2");
        assert_eq!(result["comparison"]["differences"], if moved { json!([expected]) } else { json!([]) });
        assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    }

    for refused in [
        json!({"inputs":[{"netlist":reference},{"netlist":reference}],"pin_map":[]}),
        json!({"inputs":[{"netlist":reference},{"netlist":reference}],"pin_map":[pair("1", "1"), pair("1", "2")]}),
        json!({"inputs":[{"netlist":reference},{"netlist":reference},{"netlist":reference}],"pin_map":pin_map}),
        json!({"inputs":[{"netlist":reference},{"netlist":reference}],"pin_map":pin_map,"report":"full"}),
    ] {
        let response = call(&mut server, "execute", json!({"command":pcbcraft_engine::netlist::COMPARE_NETLIST,"params":refused,"inspect":false}));
        assert_eq!(response["isError"], true, "{refused}: {response}");
        assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    }

    let undone = call(&mut server, "execute", json!({"command":"edit.undo","params":{}}));
    assert_ne!(undone["isError"], true, "{undone}");
    assert_eq!(body(&call(&mut server, "inspect_project", json!({})))["project"]["name"], before_rename["project"]["name"]);
    let redone = call(&mut server, "execute", json!({"command":"edit.redo","params":{}}));
    assert_ne!(redone["isError"], true, "{redone}");
    assert_eq!(body(&call(&mut server, "inspect_project", json!({})))["project"]["name"], before["project"]["name"]);
}

/// Block matching with inspect:false still returns its result and leaves the project unchanged.
#[test]
fn block_matching_survives_suppressed_project_inspection() {
    use pcbcraft_engine::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, board::replication::MATCH_BLOCK_TARGETS, board::update::INITIALIZE_BASELINE};
    let mut s = server();
    call(&mut s, "execute", json!({"command":"project.new","params":{"create_board":true}}));
    for index in 0..2 {
        let revision = body(&call(&mut s, "inspect_project", json!({})))["revision"].clone();
        call(&mut s, "execute", json!({"command":PLACE_RESISTOR,"params":{"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":revision}}));
    }
    let before = body(&call(&mut s, "inspect_project", json!({})));
    let package = before["footprint_catalog"].as_array().unwrap().iter().find(|p| p["id"] == "resistor-0402").unwrap().clone();
    for index in 0..2 {
        let component = before["project"]["components"][index]["id"].clone();
        for (command, params) in [
            (
                ASSIGN_FOOTPRINT,
                json!({"component":component,"library":package["library"],"definition":package["id"],"definition_revision":package["revision"],"mapping":{"1":"1","2":"2"}}),
            ),
            (PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":index * 8_000_000,"y_nm":0})),
        ] {
            let mut params = params;
            params["expected_revision"] = body(&call(&mut s, "inspect_project", json!({})))["revision"].clone();
            let response = call(&mut s, "execute", json!({"command":command,"params":params}));
            assert_ne!(response["isError"], true, "{response}");
        }
    }
    let revision = body(&call(&mut s, "inspect_project", json!({})))["revision"].clone();
    let accepted = call(&mut s, "execute", json!({"command":INITIALIZE_BASELINE,"params":{"expected_revision":revision}}));
    assert_ne!(accepted["isError"], true, "{accepted}");
    let before = body(&call(&mut s, "inspect_project", json!({})));
    let footprints = before["project"]["board"]["footprints"].clone();
    let response = call(&mut s, "execute", json!({"command":MATCH_BLOCK_TARGETS,"params":{"footprints":[footprints[0]["id"]]},"inspect":false}));
    assert_ne!(response["isError"], true, "{response}");
    let result = body(&response);
    assert_eq!(result["block"]["source"][0]["footprint"], footprints[0]["id"]);
    // Two unconnected resistors share no net that decides a pairing, so there is no copy.
    assert_eq!(result["block"]["targets"], json!([]));
    assert_eq!(result["revision"], before["revision"]);
    assert!(result.get("project").is_none());
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), before);
}

/// The largest block-matching reply the engine accepts still fits the live editor's 16 MiB
/// frame with its transport wrapper and warnings headroom.
#[test]
fn the_block_matching_reply_budget_fits_the_live_reply_limit() {
    let wrapper = b"{\"result\":}".len();
    assert!(pcbcraft_engine::board::replication::MAX_REPLY_BYTES + wrapper <= crate::live::MAX_REPLY_BYTES);
    assert!(crate::live::MAX_REPLY_BYTES - (pcbcraft_engine::board::replication::MAX_REPLY_BYTES + wrapper) >= 512 << 10);
}

/// Board Copy/Cut return native payloads with inspect:false, and a same-project cut can relocate
/// its existing logical component through the ordinary shared paste transaction.
#[test]
fn pcb_clipboard_payloads_and_component_reuse_share_the_dispatcher() {
    use pcbcraft_engine::board::clipboard::{BoardFragment, COPY, CUT, PASTE};
    let mut server = server();
    let initial = body(&call(&mut server, "execute", json!({"command":"project.new","params":{"create_board":true}})));
    let symbol =
        body(&call(&mut server, "execute", json!({"command":PLACE_RESISTOR,"params":{"x_nm":0,"y_nm":0,"expected_revision":initial["revision"]}})));
    let symbol_id = symbol["project"]["schematic"]["symbols"][0]["id"].clone();
    let placed = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::PLACE_FOOTPRINT,"params":{"symbol":symbol_id,"definition":"generic-through-hole-2","pin_1_pad":1,"x_nm":0,"y_nm":0,"expected_revision":symbol["revision"]}}),
    ));
    let footprint = placed["project"]["board"]["footprints"][0]["id"].clone();
    let items = json!({"footprints":[footprint]});
    for command in [COPY, CUT] {
        let copied = body(&call(
            &mut server,
            "execute",
            json!({"command":command,"inspect":false,"params":{"items":items,"expected_revision":placed["revision"]}}),
        ));
        assert!(BoardFragment::from_text(copied["clipboard"].as_str().unwrap()).is_ok());
        if command == COPY {
            assert_eq!(copied["revision"], placed["revision"]);
        } else {
            let pasted = call(
                &mut server,
                "execute",
                json!({"command":PASTE,"inspect":false,"params":{"text":copied["clipboard"],"reuse_components":true,"x_nm":7_000_000,"y_nm":3_000_000,"expected_revision":copied["revision"]}}),
            );
            assert_ne!(pasted["isError"], true, "{pasted}");
        }
    }
    let state = body(&call(&mut server, "inspect_project", json!({})));
    assert_eq!(state["project"]["schematic"]["symbols"].as_array().unwrap().len(), 1);
    assert_eq!(state["project"]["board"]["footprints"].as_array().unwrap().len(), 1);
    assert_eq!(state["project"]["board"]["footprints"][0]["x_nm"], 7_000_000);
}

fn relation_fixture() -> (std::sync::Arc<pcbcraft_engine::Project>, Value) {
    use pcbcraft_engine::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT};
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    let component = setup.inspect()["project"]["components"][0]["id"].clone();
    let definition = setup.project().unwrap().footprint_catalog().into_iter().find(|d| d.id == "resistor-0402").unwrap();
    setup
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":definition.library,"definition":definition.id,
        "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":setup.revision()}),
        )
        .unwrap();
    setup
        .apply(
            PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component":component,"x_nm":3_000_000,"y_nm":2_000_000,
        "expected_revision":setup.revision()}),
        )
        .unwrap();
    (setup.snapshot().unwrap(), setup.inspect()["project"]["board"]["footprints"][0]["id"].clone())
}

fn lean_execute(server: &mut Server, command: &str, params: Value) -> Value {
    call(server, "execute", json!({"command":command,"inspect":false,"params":params}))
}

fn lean_relation_result(server: &mut Server, command: &str, params: Value) -> Value {
    let reply = lean_execute(server, command, params);
    assert_ne!(reply["isError"], true, "{reply}");
    let result = body(&reply);
    assert!(result.get("project").is_none(), "{result}");
    result
}

fn add_lean_relation(server: &mut Server, footprint: &Value) -> Value {
    let before = body(&call(server, "inspect_project", json!({})));
    let features = lean_relation_result(server, "pcb.feature_catalog", json!({"fp":footprint}));
    assert_eq!(features["revision"], before["revision"]);
    assert_eq!(features["features"], body(&call(server, "execute", json!({"command":"pcb.feature_catalog","params":{"fp":footprint}})))["features"]);
    let origin = &features["features"].as_array().unwrap().iter().find(|item| item["reference"]["tag"] == "fp.origin").unwrap()["reference"];
    assert!(origin["fp"].is_u64());
    assert_eq!(body(&call(server, "inspect_project", json!({}))), before);
    let added = lean_relation_result(
        server,
        "pcb.add_relation",
        json!({"relation":{"kind":"horizontal","refs":[{"tag":"board.origin"},origin]},
        "expected_revision":features["revision"]}),
    );
    assert!(added["id"].is_string());
    assert!(added["revision"].as_u64().unwrap() > before["revision"].as_u64().unwrap());
    added
}

/// Headless MCP keeps focused relation queries and CRUD replies without project inspection.
#[test]
fn headless_lean_relation_queries_and_crud_keep_typed_results() {
    let (snapshot, footprint) = relation_fixture();
    let mut server = Server::new(Box::new(Headless::with_project(snapshot)));
    let added = add_lean_relation(&mut server, &footprint);
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let listed = lean_relation_result(&mut server, "pcb.relations", json!({}));
    assert_eq!(listed["revision"], added["revision"]);
    assert_eq!(listed["relations"][0]["id"], added["id"]);
    assert_eq!(listed["relations"][0]["status"], "reference");
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    let edited = lean_relation_result(
        &mut server,
        "pcb.edit_relation",
        json!({"id":added["id"],"edit":{"suppressed":true},"expected_revision":listed["revision"]}),
    );
    assert_eq!(edited["id"], added["id"]);
    assert_eq!(lean_relation_result(&mut server, "pcb.relations", json!({}))["relations"][0]["status"], "suppressed");
    let deleted = lean_relation_result(&mut server, "pcb.delete_relations", json!({"ids":[edited["id"]],"expected_revision":edited["revision"]}));
    assert_eq!(deleted.get("id"), Some(&Value::Null));
    assert_eq!(lean_relation_result(&mut server, "pcb.relations", json!({})), json!({"revision":deleted["revision"],"relations":[]}));
}

/// Headless MCP reaches the driving edit through the same command: the reply names the moved
/// footprint and the footprint moves by the changed value.
#[test]
fn headless_driving_relation_value_moves_the_footprint() {
    let (snapshot, footprint) = relation_fixture();
    let mut server = Server::new(Box::new(Headless::with_project(snapshot)));
    let added = add_lean_relation(&mut server, &footprint);
    let driving = lean_relation_result(
        &mut server,
        "pcb.edit_relation",
        json!({"id":added["id"],"edit":{"driving":true},"expected_revision":added["revision"]}),
    );
    assert_eq!((&driving["driving"], &driving["moved"]), (&json!(true), &json!([])));
    let row = &lean_relation_result(&mut server, "pcb.relations", json!({}))["relations"][0];
    assert_eq!(row["status"], "driving");
    let measured = row["measure"]["signed_nm"].as_i64().unwrap();
    let x = |server: &mut Server| body(&call(server, "inspect_project", json!({})))["project"]["board"]["footprints"][0]["x_nm"].as_i64().unwrap();
    let before = x(&mut server);
    let moved = lean_relation_result(
        &mut server,
        "pcb.edit_relation",
        json!({"id":added["id"],"edit":{"value_nm":measured.abs() + 500_000},"expected_revision":driving["revision"]}),
    );
    assert_eq!(moved["moved"], json!([footprint]));
    assert_eq!(x(&mut server), before + measured.signum() * 500_000);
}

/// Headless MCP adds a driving dimension in one command, as the GUI Dimension tool does; the
/// reply says the dimension is driving.
#[test]
fn headless_add_relation_can_ask_for_a_driving_dimension() {
    let (snapshot, footprint) = relation_fixture();
    let mut server = Server::new(Box::new(Headless::with_project(snapshot)));
    let features = lean_relation_result(&mut server, "pcb.feature_catalog", json!({"fp":footprint}));
    let origin = &features["features"].as_array().unwrap().iter().find(|item| item["reference"]["tag"] == "fp.origin").unwrap()["reference"];
    let added = lean_relation_result(
        &mut server,
        "pcb.add_relation",
        json!({"relation":{"kind":"horizontal","refs":[{"tag":"board.origin"},origin]},"driving":true,
        "expected_revision":features["revision"]}),
    );
    assert_eq!(added["driving"], true);
    assert_eq!(lean_relation_result(&mut server, "pcb.relations", json!({}))["relations"][0]["status"], "driving");
}

/// Lean dispatch still requires exactly the disclosed loss and a current one-use capability;
/// only the successful apply returns the captured Cut payload.
#[test]
fn headless_lean_checked_cut_keeps_preview_and_clipboard() {
    use pcbcraft_engine::{
        SessionScope,
        board::clipboard::{BoardFragment, CUT},
    };
    let (snapshot, footprint) = relation_fixture();
    let mut read_only = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, Some(snapshot.clone()))));
    let mut server = Server::new(Box::new(Headless::with_project(snapshot)));
    let added = add_lean_relation(&mut server, &footprint);
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let items = json!({"footprints":[footprint]});
    let cut = lean_execute(&mut server, CUT, json!({"items":items,"expected_revision":before["revision"]}));
    assert_eq!(cut["isError"], true, "{cut}");
    assert_eq!(cut["structuredContent"]["error"]["details"]["reason"], "would_lose");
    let preview_params = json!({"intent":{"command":CUT,"params":{"items":items}},"expected_revision":before["revision"]});
    let preview = lean_relation_result(&mut server, "pcb.preview_relation", preview_params.clone());
    assert_eq!(preview["revision"], before["revision"]);
    assert!(preview.get("clipboard").is_none());
    let review = &preview["relation_preview"];
    assert!(review["token"].is_string());
    let losses = review["disclosure"]["losses"].as_array().unwrap();
    assert_eq!(losses.len(), 1);
    assert_eq!(losses[0]["id"], added["id"]);
    assert_eq!(review["disclosure"]["remaps"], json!([]));
    let mut decision = json!({"token":review["token"],"accept_loss":[],"confirm_remaps":[],"expected_revision":before["revision"]});
    let denied = lean_execute(&mut server, "pcb.apply_relation_preview", decision.clone());
    assert_eq!(denied["isError"], true, "{denied}");
    assert_eq!(denied["structuredContent"]["error"]["code"], "invalid_params");
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    decision["accept_loss"] = json!([losses[0]["id"]]);
    // Relation reads are reviewed read commands: a read-only session lists its own snapshot's
    // relations and the same native features, but cannot preview or apply.
    assert_eq!(lean_relation_result(&mut read_only, "pcb.relations", json!({}))["relations"], json!([]));
    assert_eq!(
        lean_relation_result(&mut read_only, "pcb.feature_catalog", json!({"fp":footprint}))["features"],
        lean_relation_result(&mut server, "pcb.feature_catalog", json!({"fp":footprint}))["features"]
    );
    for (id, args) in [("pcb.preview_relation", preview_params), ("pcb.apply_relation_preview", decision.clone())] {
        let refused = lean_execute(&mut read_only, id, args);
        assert_eq!(refused["isError"], true, "{refused}");
        assert_eq!(refused["structuredContent"]["error"]["code"], "out_of_scope");
    }
    let applied = lean_relation_result(&mut server, "pcb.apply_relation_preview", decision.clone());
    assert_eq!(applied["candidate_digest"], review["candidate_digest"]);
    assert_eq!(applied["intent_digest"], review["intent_digest"]);
    assert!(BoardFragment::from_text(applied["clipboard"].as_str().unwrap()).is_ok());
    assert_eq!(applied["clipboard_notice"], json!({"kind":"relations_not_carried","count":1}));
    let after = body(&call(&mut server, "inspect_project", json!({})));
    assert_eq!(after["revision"], applied["revision"]);
    assert!(after["project"]["board"]["footprints"].as_array().unwrap().is_empty());
    decision["expected_revision"] = applied["revision"].clone();
    let replay = lean_execute(&mut server, "pcb.apply_relation_preview", decision);
    assert_eq!(replay["isError"], true, "{replay}");
    assert_eq!(replay["structuredContent"]["error"]["details"]["reason"], "stale_preview");
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), after);
}

/// Text preparation returns the portable payload when inspection is suppressed; a client can
/// review/relay it without editing a project or invoking the OS clipboard.
#[test]
fn external_clipboard_preparation_preserves_payload_without_inspection() {
    let mut session = pcbcraft_engine::Session::default();
    for (id, params) in [
        (pcbcraft_engine::clipboard_text::LABELS, json!({"text":"A\nB","style":"local","spacing_nm":2_540_000,"expected_revision":0})),
        (pcbcraft_engine::clipboard_text::OUTLINE, json!({"text":"0,0\n10,0\n10,10","units":"mm","closed":true,"expected_revision":0})),
    ] {
        let result = crate::backend::call_session(&mut session, "engine.execute", &json!({"command":id,"params":params,"inspect":false})).unwrap();
        assert!(result["clipboard"].as_str().is_some());
        assert_eq!(session.revision(), 0);
        assert!(session.project().is_none());
    }
}

/// Extended hierarchy payloads and Cut relocation use the same public dispatcher and retain
/// clipboard results when callers suppress unrelated project inspection.
#[test]
fn hierarchical_clipboard_commands_preserve_payload_and_child_identity() {
    let mut s = pcbcraft_engine::Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(pcbcraft_engine::hierarchy::CREATE_CHILD, &json!({"name":"Child","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let p = s.project().unwrap();
    let root = p.sheet_target();
    let child = p.sheets().find(|p| p.name == "Child").unwrap().target;
    let block = p.sheet_symbols()[0].id;
    let cut = json!({"command":pcbcraft_engine::clipboard::CUT,"inspect":false,"params":{"sheet":root.id(),"items":{"symbols":[],"wires":[]},"objects":[format!("sheet-symbol-{block}")],"expected_revision":s.revision()}});
    let data = crate::backend::call_session(&mut s, "engine.execute", &cut).unwrap();
    assert!(data["clipboard"].as_str().unwrap().contains("pcbcraft-clipboard/2"));
    assert_eq!(s.project().unwrap().parent_sheet(child), None);
    let paste = json!({"command":pcbcraft_engine::clipboard::PASTE,"inspect":false,"params":{"sheet":root.id(),"text":data["clipboard"],"reuse_sheets":true,"x_nm":1_270_000,"y_nm":1_270_000,"expected_revision":s.revision()}});
    crate::backend::call_session(&mut s, "engine.execute", &paste).unwrap();
    assert_eq!(s.project().unwrap().parent_sheet(child), Some(root));
    assert_eq!(s.project().unwrap().sheets().len(), 2);
}

/// MCP advertises explicit pinned unit placement and shares one part instance across drawings.
#[test]
fn multiunit_placement_uses_shared_commands_and_part_identity() {
    let mut s = server();
    let schema = body(&call(&mut s, "describe_command", json!({"command":pcbcraft_engine::PLACE_UNIT})));
    assert_eq!(schema["params"]["properties"]["unit"]["type"], "string");
    let opened = body(&call(&mut s, "execute", json!({"command":"project.new","params":{}})));
    let loaded = call(
        &mut s,
        "execute",
        json!({"command":"library.load_source","params":{"source":"units","documents":{
            "library.json":include_str!("../../../examples/native-parts/library.json"),
            "symbols/dual.json":include_str!("../../../examples/native-parts/symbols/dual-amplifier.json")
        }}}),
    );
    assert_ne!(loaded["isError"], true);
    let found = body(&call(&mut s, "execute", json!({"command":"library.search","params":{"query":"dual-amplifier","kind":"symbol"}})));
    assert_eq!(found[0]["units"], json!(["a", "b"]));
    let first = body(&call(
        &mut s,
        "execute",
        json!({"command":PLACE_SYMBOL,"params":{
            "library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":found[0]["digest"],
            "unit":"b","x_nm":0,"y_nm":0,"expected_revision":opened["revision"]
        }}),
    ));
    let symbol = &first["project"]["schematic"]["symbols"][0];
    assert_eq!(symbol["display_reference"], "U1 B");
    assert_eq!(symbol["available_units"], json!(["a"]));
    let second = body(&call(
        &mut s,
        "execute",
        json!({"command":pcbcraft_engine::PLACE_UNIT,"params":{
            "component":symbol["component_id"],"unit":"a","x_nm":30_480_000,"y_nm":0,"expected_revision":first["revision"]
        }}),
    ));
    assert_eq!(second["project"]["components"].as_array().unwrap().len(), 1);
    let symbols = second["project"]["schematic"]["symbols"].as_array().unwrap();
    assert_eq!(symbols.len(), 2);
    assert_eq!(symbols[0]["component_id"], symbols[1]["component_id"]);
}

/// MCP places a central native part/MPN atomically and edits requirements offline through the same engine authority.
#[test]
fn native_part_selection_and_compatibility_are_available_through_mcp() {
    let mut s = server();
    let created = body(&call(&mut s, "execute", json!({"command":"project.new","params":{}})));
    let loaded = call(
        &mut s,
        "execute",
        json!({"command":"library.load_source","params":{"source":"native-parts","documents":{
            "library.json":include_str!("../../../examples/native-parts/library.json"),
            "symbols/resistor.json":include_str!("../../../examples/native-parts/symbols/resistor.json"),
            "footprints/resistor.json":include_str!("../../../examples/native-parts/footprints/resistor-0603.json"),
            "categories/resistor.json":include_str!("../../../examples/native-parts/categories/resistor.json"),
            "parts/resistor.json":include_str!("../../../examples/native-parts/parts/resistor.json"),
            "manufacturer-parts/test.json":include_str!("../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")
        }}}),
    );
    assert_ne!(loaded["isError"], true);
    let resolved = body(&call(
        &mut s,
        "execute",
        json!({"command":"library.resolve_part","params":{"library":"parts-demo","definition":"resistor","definition_revision":1}}),
    ));
    let mut map_request = json!({"command":"library.part_pin_map","inspect":false,"params":{
        "library":"parts-demo","definition":"resistor","definition_revision":1,"package":"0603"
    }});
    let map = body(&call(&mut s, "execute", map_request.clone()));
    assert_eq!(map["rows"].as_array().unwrap().len(), 2);
    assert_eq!(map["rows"][0]["terminal"], "1");
    assert_eq!(map["rows"][0]["type"], "passive");
    assert_eq!(map["rows"][0]["pads"], json!(["1"]));
    assert_eq!(map["unconnected_pads"], json!([]));
    for (param, invalid) in [("package", json!("wrong")), ("definition_revision", json!(2))] {
        let original = std::mem::replace(&mut map_request["params"][param], invalid);
        assert_eq!(call(&mut s, "execute", map_request.clone())["isError"], true);
        map_request["params"][param] = original;
    }
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), created);
    let manufacturers =
        body(&call(&mut s, "execute", json!({"command":"library.search","params":{"kind":"manufacturer_part","query":"TEST-R100M"}})));
    let placed = body(&call(
        &mut s,
        "execute",
        json!({"command":"schematic.place_part","params":{
            "library":"parts-demo","definition":"resistor","definition_revision":1,"definition_digest":resolved["digest"],
            "manufacturer":{"library":"parts-demo","id":"test-resistor-100m","revision":1},"manufacturer_digest":manufacturers[0]["digest"],
            "x_nm":0,"y_nm":0,"expected_revision":created["revision"]
        }}),
    ));
    let instance = &placed["project"]["components"][0];
    assert_eq!(instance["part"]["manufacturer"]["mpn"], "TEST-R100M-0603");
    assert_eq!(instance["part"]["compatibility"]["status"], "meets_requirements");
    let removed = call(&mut s, "execute", json!({"command":"library.remove_source","params":{"source":"native-parts"}}));
    assert_ne!(removed["isError"], true, "{removed}");
    let params = json!({"component":instance["id"],"requirements":{
        "pcbcraft:tolerance":{"operator":"at_most","value":{"type":"quantity","value":"0.005","unit":"1"}}
    },"expected_revision":placed["revision"]});
    let edited = call(&mut s, "execute", json!({"command":"part.set_selection","params":params}));
    assert_ne!(edited["isError"], true);
    let edited = body(&edited);
    assert_eq!(edited["project"]["components"][0]["part"]["compatibility"]["status"], "does_not_meet_requirements");
    let stale = call(&mut s, "execute", json!({"command":"part.set_selection","params":params}));
    assert_eq!(stale["isError"], true);
}

/// MCP answers a track merge with its full diff, previews it without an edit on a dry run,
/// and applies it as one undo step.
#[test]
fn merging_tracks_over_mcp_returns_the_diff() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let board = setup.project().unwrap().board_target().unwrap();
    let layer = setup
        .project()
        .unwrap()
        .board_view(board)
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
        .unwrap()
        .id;
    setup
        .apply(
            pcbcraft_engine::ADD_TRACKS,
            &json!({"board":board.board,"layer":layer,"width_nm":250_000,
        "points":[{"x_nm":0,"y_nm":0},{"x_nm":2_000_000,"y_nm":0},{"x_nm":5_000_000,"y_nm":0}],"expected_revision":setup.revision()}),
        )
        .unwrap();
    let tracks: Vec<_> = setup.project().unwrap().board_view(board).unwrap().tracks().iter().map(|track| track.id).collect();
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let params = json!({"board":board.board,"tracks":tracks,"dry_run":true,"expected_revision":before["revision"]});
    let preview = call(&mut server, "execute", json!({"command":pcbcraft_engine::MERGE_TRACKS,"params":params}));
    assert_ne!(preview["isError"], true, "{preview}");
    let preview = body(&preview);
    assert_eq!(preview["revision"], before["revision"]);
    assert_eq!(preview["merge_tracks"]["removed"], json!([tracks[1]]));
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    let mut params = params;
    params["dry_run"] = json!(false);
    let merged = body(&call(&mut server, "execute", json!({"command":pcbcraft_engine::MERGE_TRACKS,"params":params})));
    assert_eq!(merged["merge_tracks"]["after"][0]["end"], json!({"x_nm":5_000_000,"y_nm":0}));
    let after = body(&call(&mut server, "inspect_project", json!({})));
    assert_eq!(after["revision"], merged["revision"]);
    assert_eq!(after["project"]["boards"][0]["tracks"].as_array().unwrap().len(), 1);
    let undone = body(&call(&mut server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"]["boards"][0]["tracks"], before["project"]["boards"][0]["tracks"]);
}

/// Re-routing with `remove_loops` over MCP returns the loop-removal diff for both dry runs and
/// applied edits, removes the old redundant segments in the same undo step, and restores them
/// on one `edit.undo`.
#[test]
fn rerouting_with_loop_removal_over_mcp_returns_the_diff() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let board = setup.project().unwrap().board_target().unwrap();
    let layer = setup
        .project()
        .unwrap()
        .board_view(board)
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
        .unwrap()
        .id;
    let old_points = json!([{"x_nm":0,"y_nm":0},{"x_nm":0,"y_nm":5_000_000},{"x_nm":10_000_000,"y_nm":5_000_000},{"x_nm":10_000_000,"y_nm":0}]);
    setup
        .apply(
            pcbcraft_engine::ADD_TRACKS,
            &json!({"board":board.board,"layer":layer,"width_nm":250_000,"points":old_points,"expected_revision":setup.revision()}),
        )
        .unwrap();
    let old_tracks: Vec<_> = setup.project().unwrap().board_view(board).unwrap().tracks().iter().map(|track| track.id).collect();
    assert_eq!(old_tracks.len(), 3);
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let new_points = json!([{"x_nm":0,"y_nm":0},{"x_nm":0,"y_nm":-5_000_000},{"x_nm":10_000_000,"y_nm":-5_000_000},{"x_nm":10_000_000,"y_nm":0}]);
    let mut params = json!({
        "board": board.board,
        "layer": layer,
        "width_nm": 250_000,
        "points": new_points,
        "remove_loops": true,
        "dry_run": true,
        "expected_revision": before["revision"],
    });
    let preview = call(&mut server, "execute", json!({"command":pcbcraft_engine::ADD_TRACKS,"params":params}));
    assert_ne!(preview["isError"], true, "{preview}");
    let preview = body(&preview);
    assert_eq!(preview["revision"], before["revision"]);
    assert_eq!(preview["loop_removal"]["dry_run"], true);
    assert_eq!(preview["loop_removal"]["changed"], true);
    assert_eq!(preview["loop_removal"]["removed_tracks"], json!(old_tracks));
    assert!(preview.get("track_ids").is_none() && preview.get("via_ids").is_none() && preview.get("replacement_track_ids").is_none(), "{preview}");
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);

    params["dry_run"] = json!(false);
    let applied = call(&mut server, "execute", json!({"command":pcbcraft_engine::ADD_TRACKS,"params":params}));
    assert_ne!(applied["isError"], true, "{applied}");
    let applied = body(&applied);
    assert_eq!(applied["loop_removal"]["dry_run"], false);
    assert_eq!(applied["loop_removal"]["changed"], true);
    assert_eq!(applied["loop_removal"]["removed_tracks"], json!(old_tracks));
    let mut created_tracks: Vec<_> = applied["track_ids"].as_array().unwrap().iter().map(|id| id.as_str().unwrap()).collect();
    assert_eq!(created_tracks.len(), 3);
    created_tracks.sort_unstable();
    assert_eq!(json!(created_tracks), applied["loop_removal"]["added_tracks"]);
    assert_eq!(applied["via_ids"], json!([]));
    assert_eq!(applied["replacement_track_ids"], json!([]));
    let after = body(&call(&mut server, "inspect_project", json!({})));
    assert_eq!(after["revision"], applied["revision"]);
    assert_eq!(after["project"]["boards"][0]["tracks"].as_array().unwrap().len(), 3);

    let undone = body(&call(&mut server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"]["boards"][0]["tracks"], before["project"]["boards"][0]["tracks"]);
}

/// Re-routing mid-segment over MCP returns `split_tracks` and round-trips undo/redo in one step,
/// and passing `remove_vias: false` keeps via-containing old loops and reports `kept_vias`.
#[test]
fn rerouting_mid_segment_split_and_remove_vias_over_mcp() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let board = setup.project().unwrap().board_target().unwrap();
    let copper_layers: Vec<_> = setup
        .project()
        .unwrap()
        .board_view(board)
        .unwrap()
        .layers()
        .into_iter()
        .filter(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
        .map(|layer| layer.id)
        .collect();
    let front = copper_layers[0];

    // 1) Mid-segment A -> B on a single straight segment.
    setup
        .apply(
            pcbcraft_engine::ADD_TRACKS,
            &json!({"board":board.board,"layer":front,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":20_000_000,"y_nm":0}],"expected_revision":setup.revision()}),
        )
        .unwrap();
    let orig_id = setup.project().unwrap().board_view(board).unwrap().tracks()[0].id;
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let applied = call(
        &mut server,
        "execute",
        json!({
            "command": pcbcraft_engine::ADD_TRACKS,
            "params": {
                "board": board.board,
                "layer": front,
                "width_nm": 250_000,
                "points": [{"x_nm":4_000_000,"y_nm":0},{"x_nm":4_000_000,"y_nm":5_000_000},{"x_nm":16_000_000,"y_nm":5_000_000},{"x_nm":16_000_000,"y_nm":0}],
                "remove_loops": true,
                "expected_revision": before["revision"],
            }
        }),
    );
    assert_ne!(applied["isError"], true, "{applied}");
    let applied = body(&applied);
    assert_eq!(applied["loop_removal"]["changed"], true);
    assert_eq!(applied["loop_removal"]["removed_tracks"], json!([orig_id]));
    assert_eq!(applied["loop_removal"]["split_tracks"].as_array().unwrap().len(), 1);
    assert_eq!(applied["loop_removal"]["split_tracks"][0]["original"], json!(orig_id));
    assert_eq!(applied["loop_removal"]["split_tracks"][0]["kept_tracks"].as_array().unwrap().len(), 2);

    let after = body(&call(&mut server, "inspect_project", json!({})));
    assert_eq!(after["project"]["boards"][0]["tracks"].as_array().unwrap().len(), 5);
    let undone = body(&call(&mut server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"]["boards"][0]["tracks"], before["project"]["boards"][0]["tracks"]);
    let redone = body(&call(&mut server, "execute", json!({"command":"edit.redo","params":{}})));
    assert_eq!(redone["project"]["boards"][0]["tracks"], after["project"]["boards"][0]["tracks"]);

    // 2) `remove_vias: false` keeps via-containing old loops and reports `kept_vias`.
    let mut via_setup = Session::default();
    via_setup.apply("project.new", &json!({"create_board":true})).unwrap();
    via_setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":via_setup.revision()})).unwrap();
    let vboard = via_setup.project().unwrap().board_target().unwrap();
    let vlayers: Vec<_> = via_setup
        .project()
        .unwrap()
        .board_view(vboard)
        .unwrap()
        .layers()
        .into_iter()
        .filter(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
        .map(|layer| layer.id)
        .collect();
    let (vfront, vback) = (vlayers[0], vlayers[1]);
    let mid_via = json!({"x_nm":5_000_000,"y_nm":5_000_000});
    let end_via = json!({"x_nm":10_000_000,"y_nm":0});
    via_setup
        .apply(
            pcbcraft_engine::ADD_TRACKS,
            &json!({"board":vboard.board,"layer":vfront,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":0,"y_nm":5_000_000},mid_via],"expected_revision":via_setup.revision()}),
        )
        .unwrap();
    via_setup.apply(pcbcraft_engine::ADD_VIA, &json!({"board":vboard.board,"at":mid_via,"expected_revision":via_setup.revision()})).unwrap();
    let mid_via_id = via_setup.project().unwrap().board_view(vboard).unwrap().vias()[0].id;
    via_setup.apply(pcbcraft_engine::ADD_VIA, &json!({"board":vboard.board,"at":end_via,"expected_revision":via_setup.revision()})).unwrap();
    via_setup
        .apply(
            pcbcraft_engine::ADD_TRACKS,
            &json!({"board":vboard.board,"layer":vback,"width_nm":250_000,"points":[mid_via,{"x_nm":10_000_000,"y_nm":5_000_000},end_via],"expected_revision":via_setup.revision()}),
        )
        .unwrap();
    let mut via_server = Server::new(Box::new(Headless::with_project(via_setup.snapshot().unwrap())));
    let vbefore = body(&call(&mut via_server, "inspect_project", json!({})));
    let kept = call(
        &mut via_server,
        "execute",
        json!({
            "command": pcbcraft_engine::ADD_TRACKS,
            "params": {
                "board": vboard.board,
                "layer": vfront,
                "width_nm": 250_000,
                "points": [{"x_nm":0,"y_nm":0},end_via],
                "remove_loops": true,
                "remove_vias": false,
                "expected_revision": vbefore["revision"],
            }
        }),
    );
    assert_ne!(kept["isError"], true, "{kept}");
    let kept = body(&kept);
    assert_eq!(kept["loop_removal"]["changed"], false);
    assert_eq!(kept["loop_removal"]["kept_vias"], json!([mid_via_id]));
    assert_eq!(kept["loop_removal"]["removed_vias"], json!([]));
}

/// Headless and live dispatch both list `pcb.replace_track_path` and answer it with the same
/// removed/added report when inspection is suppressed; one Undo restores the original run.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn replacing_a_track_path_matches_over_headless_and_live() {
    use crate::{
        Backend,
        live::{Editor, call_editor},
    };
    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        /// The live dispatcher uses this same command session.
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        /// This fixture has no modal interaction.
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        /// The fixture exposes engine commands only.
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        /// No editor-local state participates in a track edit.
        fn inspect(&self) -> Value {
            json!({})
        }
        /// A mistaken window dispatch fails explicitly with an unavailable failure.
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), crate::Failure> {
            Err("not a window operation".into())
        }
    }
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let board = setup.project().unwrap().board_target().unwrap();
    let layer = setup
        .project()
        .unwrap()
        .board_view(board)
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
        .unwrap()
        .id;
    let route = json!({"board":board.board,"layer":layer,"width_nm":250_000,
        "points":[{"x_nm":0,"y_nm":0},{"x_nm":6_000_000,"y_nm":0}],"expected_revision":setup.revision()});
    setup.apply(pcbcraft_engine::ADD_TRACKS, &route).unwrap();
    let track = setup.project().unwrap().board_view(board).unwrap().tracks()[0].id;
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = Session::default();
    live.open_snapshot(snapshot);
    let mut editor = OpenEditor(live);
    let listed = |commands: Value| commands.as_array().unwrap().iter().any(|c| c["id"] == pcbcraft_engine::REPLACE_TRACK_PATH);
    assert!(listed(headless.call("engine.commands", json!({})).unwrap()));
    assert!(listed(call_editor(&mut editor, &json!({"method":"engine.commands","params":{}})).unwrap()));
    let before = headless.call("project.inspect", json!({})).unwrap();
    let meander = json!([{"x_nm":0,"y_nm":0},{"x_nm":2_000_000,"y_nm":0},{"x_nm":2_000_000,"y_nm":1_000_000},
        {"x_nm":4_000_000,"y_nm":1_000_000},{"x_nm":4_000_000,"y_nm":0},{"x_nm":6_000_000,"y_nm":0}]);
    let params = json!({"board":board.board,"tracks":[track],"points":meander,"expected_revision":before["revision"]});
    let request = json!({"command":pcbcraft_engine::REPLACE_TRACK_PATH,"params":params,"inspect":false});
    let from_headless = headless.call("engine.execute", request.clone()).unwrap();
    let from_live = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap();
    for reply in [&from_headless, &from_live] {
        assert_eq!(reply["replace_track_path"]["removed"], json!([track]), "{reply}");
        assert_eq!(reply["replace_track_path"]["added"].as_array().unwrap().len(), 5);
        assert!(reply.get("project").is_none(), "inspect: false returns the report alone");
    }
    assert_eq!(from_headless["revision"], from_live["revision"]);
    let undone = headless.call("engine.execute", json!({"command":"edit.undo","params":{}})).unwrap();
    assert_eq!(undone["project"]["boards"][0]["tracks"], before["project"]["boards"][0]["tracks"]);
}

/// Headless and live dispatch both list `pcb.tune_track_length` and answer it with the same
/// meander report when inspection is suppressed; one Undo restores the straight segment.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn tuning_a_track_length_matches_over_headless_and_live() {
    use crate::{
        Backend,
        live::{Editor, call_editor},
    };
    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        /// The live dispatcher uses this same command session.
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        /// This fixture has no modal interaction.
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        /// The fixture exposes engine commands only.
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        /// No editor-local state participates in a track edit.
        fn inspect(&self) -> Value {
            json!({})
        }
        /// A mistaken window dispatch fails explicitly with an unavailable failure.
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), crate::Failure> {
            Err("not a window operation".into())
        }
    }
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let board = setup.project().unwrap().board_target().unwrap();
    let layer = setup
        .project()
        .unwrap()
        .board_view(board)
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
        .unwrap()
        .id;
    let route = json!({"board":board.board,"layer":layer,"width_nm":250_000,
        "points":[{"x_nm":0,"y_nm":0},{"x_nm":20_000_000,"y_nm":0}],"expected_revision":setup.revision()});
    setup.apply(pcbcraft_engine::ADD_TRACKS, &route).unwrap();
    let track = setup.project().unwrap().board_view(board).unwrap().tracks()[0].id;
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = Session::default();
    live.open_snapshot(snapshot);
    let mut editor = OpenEditor(live);
    let listed = |commands: Value| commands.as_array().unwrap().iter().any(|c| c["id"] == pcbcraft_engine::TUNE_TRACK_LENGTH);
    assert!(listed(headless.call("engine.commands", json!({})).unwrap()));
    assert!(listed(call_editor(&mut editor, &json!({"method":"engine.commands","params":{}})).unwrap()));
    let before = headless.call("project.inspect", json!({})).unwrap();
    let params = json!({"board":board.board,"track":track,"add_length_nm":3_000_000,"amplitude_max_nm":3_000_000,
        "expected_revision":before["revision"]});
    let request = json!({"command":pcbcraft_engine::TUNE_TRACK_LENGTH,"params":params,"inspect":false});
    let from_headless = headless.call("engine.execute", request.clone()).unwrap();
    let from_live = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap();
    let mut reports = Vec::new();
    for reply in [&from_headless, &from_live] {
        let report = &reply["tune_track_length"];
        assert_eq!(report["replace_track_path"]["removed"], json!([track]), "{reply}");
        assert!(report["error_nm"].as_i64().unwrap().abs() <= 1, "{reply}");
        assert!(reply.get("project").is_none(), "inspect: false returns the report alone");
        let mut report = report.clone();
        report["replace_track_path"]["added"] = json!(report["replace_track_path"]["added"].as_array().unwrap().len());
        reports.push(report);
    }
    assert_eq!(reports[0], reports[1], "headless and live plan the same meander");
    assert_eq!(from_headless["revision"], from_live["revision"]);
    let undone = headless.call("engine.execute", json!({"command":"edit.undo","params":{}})).unwrap();
    assert_eq!(undone["project"]["boards"][0]["tracks"], before["project"]["boards"][0]["tracks"]);
}

/// Headless and live dispatch both list `pcb.propose_parallel_run_fix`, preview without mutating,
/// and apply the same spacing proposal in one revision. The headless edit clears the
/// `parallel_run` DRC finding, and one Undo restores its original tracks.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn proposing_a_parallel_run_fix_matches_over_headless_and_live() {
    use crate::{
        Backend,
        live::{Editor, call_editor},
    };
    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        fn inspect(&self) -> Value {
            json!({})
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), crate::Failure> {
            Err("not a window operation".into())
        }
    }
    const MM: i64 = 1_000_000;
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    let places = [(5, 5), (55, 5), (5, 25), (55, 25)];
    for index in 0..places.len() {
        let rev = setup.revision();
        setup.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":index as i64 * 10 * MM,"y_nm":0,"expected_revision":rev})).unwrap();
    }
    let symbols: Vec<_> = setup.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    let components: Vec<Value> = setup.inspect()["project"]["components"].as_array().unwrap().iter().map(|c| c["id"].clone()).collect();
    let definition = setup.project().unwrap().footprint_catalog().into_iter().find(|d| d.id == "resistor-0402").unwrap();
    for (component, (x, y)) in components.iter().zip(places) {
        let rev = setup.revision();
        setup
            .apply(
                pcbcraft_engine::board::assignment::ASSIGN_FOOTPRINT,
                &json!({"component":component,"library":definition.library,"definition":definition.id,
                    "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":rev}),
            )
            .unwrap();
        let rev = setup.revision();
        setup
            .apply(
                pcbcraft_engine::board::assignment::PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":component,"x_nm":x * MM,"y_nm":y * MM,"expected_revision":rev}),
            )
            .unwrap();
    }
    for (from, to) in [(0, 1), (2, 3)] {
        let rev = setup.revision();
        setup
            .apply(
                pcbcraft_engine::CONNECT_PINS,
                &json!({"from":{"symbol":symbols[from],"terminal":"2"},"to":{"symbol":symbols[to],"terminal":"1"},"expected_revision":rev}),
            )
            .unwrap();
    }
    let rev = setup.revision();
    setup
        .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":rev}))
        .unwrap();
    let rev = setup.revision();
    setup.apply(pcbcraft_engine::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":rev})).unwrap();
    let board = setup.project().unwrap().board_target().unwrap();
    let view = setup.project().unwrap().board_view(board).unwrap();
    let layer = view
        .layers()
        .into_iter()
        .find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper && l.side == Some(pcbcraft_engine::board::setup::Side::Front))
        .unwrap()
        .id;
    let pad = |y_mm: i64| {
        let f = setup
            .project()
            .unwrap()
            .board_view(board)
            .unwrap()
            .footprints()
            .find(|f| f.position == pcbcraft_engine::schematic::Point { x_nm: 5 * MM, y_nm: y_mm * MM })
            .unwrap();
        f.pads.iter().find(|p| p.number == "2").unwrap().center
    };
    let pads = [(5, 14_800_000_i64, pad(5)), (25, 15_200_000_i64, pad(25))];
    for (row_mm, y_nm, p) in pads {
        let rev = setup.revision();
        setup
            .apply(
                pcbcraft_engine::ADD_TRACKS,
                &json!({"board":board.board,"layer":layer,"width_nm":250_000,"points":[
                    p, {"x_nm":8 * MM,"y_nm":row_mm * MM}, {"x_nm":8 * MM,"y_nm":y_nm}, {"x_nm":48 * MM,"y_nm":y_nm}
                ],"expected_revision":rev}),
            )
            .unwrap();
    }
    let rules = pcbcraft_engine::board::rules::Values { clearance_nm: 100_000, ..Default::default() };
    let rev = setup.revision();
    setup
        .apply(
            pcbcraft_engine::SET_RULES,
            &json!({"board":board.board,"rules":rules,
                "parallel_runs":[{"classes":[null,null],"layers":"same","gap_nm":200_000,"length_nm":20 * MM}],
                "expected_revision":rev}),
        )
        .unwrap();
    let finding =
        setup.check_design(&json!({})).unwrap()["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "parallel_run").unwrap().clone();
    let items = finding["items"].clone();
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = Session::default();
    live.open_snapshot(snapshot);
    let mut editor = OpenEditor(live);

    let listed = |commands: Value| commands.as_array().unwrap().iter().any(|c| c["id"] == pcbcraft_engine::PROPOSE_PARALLEL_RUN_FIX);
    assert!(listed(headless.call("engine.commands", json!({})).unwrap()));
    assert!(listed(call_editor(&mut editor, &json!({"method":"engine.commands","params":{}})).unwrap()));

    let before = headless.call("project.inspect", json!({})).unwrap();
    let preview_req = json!({"command":pcbcraft_engine::PROPOSE_PARALLEL_RUN_FIX,
        "params":{"board":board.board,"tracks":items,"dry_run":true,"expected_revision":before["revision"]},"inspect":false});
    let h_prev = headless.call("engine.execute", preview_req.clone()).unwrap();
    let l_prev = call_editor(&mut editor, &json!({"method":"engine.execute","params":preview_req})).unwrap();
    assert_eq!(h_prev, l_prev);
    assert_eq!(h_prev["revision"], before["revision"]);
    assert_eq!(h_prev["propose_parallel_run_fix"]["proposal"]["moved_length_nm"], 20 * MM);
    assert_eq!(h_prev["propose_parallel_run_fix"]["proposal"]["target_gap_nm"], 200_000);

    let apply_req = json!({"command":pcbcraft_engine::PROPOSE_PARALLEL_RUN_FIX,
        "params":{"board":board.board,"tracks":items,"dry_run":false,"expected_revision":before["revision"]},"inspect":false});
    let h_app = headless.call("engine.execute", apply_req.clone()).unwrap();
    let l_app = call_editor(&mut editor, &json!({"method":"engine.execute","params":apply_req})).unwrap();
    assert_eq!(h_app["revision"], l_app["revision"]);
    assert_eq!(h_app["revision"], json!(before["revision"].as_u64().unwrap() + 1));
    assert_eq!(h_app["propose_parallel_run_fix"]["proposal"], l_app["propose_parallel_run_fix"]["proposal"]);
    assert!(h_app.get("project").is_none(), "inspect: false returns the report alone");

    let drc = headless.call("engine.execute", json!({"command":pcbcraft_engine::CHECK_DESIGN,"params":{},"inspect":false})).unwrap();
    assert!(!drc["design_check"]["violations"].as_array().unwrap().iter().any(|v| v["kind"] == "parallel_run"), "{drc}");

    let undone = headless.call("engine.execute", json!({"command":"edit.undo","params":{}})).unwrap();
    assert_eq!(undone["project"]["boards"][0]["tracks"], before["project"]["boards"][0]["tracks"]);
}

/// Headless and live dispatch both list `pcb.route_pair` and answer a preview and an apply with
/// the same pair report when inspection is suppressed; one Undo removes both tracks.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn routing_a_differential_pair_matches_over_headless_and_live() {
    use crate::{
        Backend,
        live::{Editor, call_editor},
    };
    use pcbcraft_engine::{board::route_length::MEASURE_ROUTES, nets};
    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        /// The live dispatcher uses this same command session.
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        /// This fixture has no modal interaction.
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        /// The fixture exposes engine commands only.
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        /// No editor-local state participates in a track edit.
        fn inspect(&self) -> Value {
            json!({})
        }
        /// A mistaken window dispatch fails explicitly with an unavailable failure.
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), crate::Failure> {
            Err("not a window operation".into())
        }
    }
    let mm = 1_000_000_i64;
    let mut setup = Session::default();
    let seed = |setup: &mut Session, command: &str, mut params: Value| {
        params["expected_revision"] = json!(setup.revision());
        setup.apply(command, &params).unwrap();
        setup.inspect()
    };
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    seed(&mut setup, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    // Start parts at (5, 5) and (5, 7) mm, end parts at (25, 5) and (25, 7) mm.
    let mut parts: Vec<(Value, Value)> = Vec::new();
    for (index, (x_nm, y_nm)) in [(5 * mm, 5 * mm), (5 * mm, 7 * mm), (25 * mm, 5 * mm), (25 * mm, 7 * mm)].into_iter().enumerate() {
        let state = seed(&mut setup, PLACE_RESISTOR, json!({"x_nm":index as i64 * 10 * mm,"y_nm":0}));
        let symbol = state["project"]["schematic"]["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].clone())
            .find(|id| parts.iter().all(|(known, _)| known != id))
            .unwrap();
        let state = seed(
            &mut setup,
            "pcb.place_footprint",
            json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x_nm,"y_nm":y_nm}),
        );
        let footprint = state["project"]["board"]["footprints"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["id"].clone())
            .find(|id| parts.iter().all(|(_, known)| known != id))
            .unwrap();
        parts.push((symbol, footprint));
    }
    let terminal = |index: usize, pin: &str| json!({"symbol":parts[index].0,"terminal":pin});
    let pad = |index: usize, number: &str| json!({"footprint":parts[index].1,"pad":number});
    seed(&mut setup, CONNECT_PINS, json!({"from":terminal(0, "2"),"to":terminal(2, "1")}));
    seed(&mut setup, CONNECT_PINS, json!({"from":terminal(1, "2"),"to":terminal(3, "1")}));
    seed(&mut setup, nets::PROMOTE, json!({"anchor":terminal(0, "2")}));
    seed(&mut setup, nets::PROMOTE, json!({"anchor":terminal(1, "2")}));
    // The record whose net reaches the upper row's pads is the positive member.
    let project = setup.snapshot().unwrap();
    let records: Vec<Value> = project.inspect_net_registry().unwrap()["records"].as_array().unwrap().iter().map(|r| r["id"].clone()).collect();
    let mut row = |from: Value, to: Value| {
        let reaches = |net: &&Value| {
            let target = json!({"kind":"persistent","project":project.id(),"scope":project.net_scope(),"net":net});
            setup.execute(MEASURE_ROUTES, &json!({"target":target,"from":from,"to":to})).is_ok()
        };
        records.iter().find(reaches).expect("one promoted net reaches the row's pads").clone()
    };
    let positive = row(pad(0, "2"), pad(2, "1"));
    let negative = row(pad(1, "2"), pad(3, "1"));
    let pair = nets::new_pair_id().unwrap();
    seed(&mut setup, nets::CREATE_PAIR, json!({"pair":pair,"name":"USB_D","positive":positive,"negative":negative}));
    let board = setup.project().unwrap().board_target().unwrap();
    let layer = setup
        .project()
        .unwrap()
        .board_view(board)
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| {
            layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper && layer.side == Some(pcbcraft_engine::board::setup::Side::Front)
        })
        .unwrap()
        .id;
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = Session::default();
    live.open_snapshot(snapshot);
    let mut editor = OpenEditor(live);
    let listed = |commands: Value| commands.as_array().unwrap().iter().any(|c| c["id"] == pcbcraft_engine::ROUTE_PAIR);
    assert!(listed(headless.call("engine.commands", json!({})).unwrap()));
    assert!(listed(call_editor(&mut editor, &json!({"method":"engine.commands","params":{}})).unwrap()));
    let before = headless.call("project.inspect", json!({})).unwrap();
    let params = |dry_run: bool| {
        json!({"board":board.board,"pair":pair,"layer":layer,"width_nm":200_000,"gap_nm":200_000,
            "centerline":[{"x_nm":7 * mm,"y_nm":6 * mm},{"x_nm":23 * mm,"y_nm":6 * mm}],
            "start_positive":pad(0, "2"),"start_negative":pad(1, "2"),"end_positive":pad(2, "1"),"end_negative":pad(3, "1"),
            "dry_run":dry_run,"expected_revision":before["revision"]})
    };
    let request = |dry_run: bool| json!({"command":pcbcraft_engine::ROUTE_PAIR,"params":params(dry_run),"inspect":false});
    let preview_headless = headless.call("engine.execute", request(true)).unwrap();
    let preview_live = call_editor(&mut editor, &json!({"method":"engine.execute","params":request(true)})).unwrap();
    assert_eq!(preview_headless, preview_live, "the preview is the same over both hosts");
    assert_eq!(preview_headless["revision"], before["revision"]);
    assert_eq!(preview_headless["route_pair"]["positive_side"], "left", "{preview_headless}");
    let from_headless = headless.call("engine.execute", request(false)).unwrap();
    let from_live = call_editor(&mut editor, &json!({"method":"engine.execute","params":request(false)})).unwrap();
    let mut reports = Vec::new();
    for reply in [&from_headless, &from_live] {
        assert!(reply.get("project").is_none(), "inspect: false returns the report alone");
        let mut report = reply["route_pair"].clone();
        for member in ["positive", "negative"] {
            assert_eq!(report[member]["routed"]["path"]["status"], "measured", "{reply}");
            report[member]["track_ids"] = json!(report[member]["track_ids"].as_array().unwrap().len());
        }
        reports.push(report);
    }
    assert_eq!(reports[0], reports[1], "headless and live route the same pair");
    assert_eq!(from_headless["revision"], from_live["revision"]);
    let undone = headless.call("engine.execute", json!({"command":"edit.undo","params":{}})).unwrap();
    assert_eq!(undone["project"]["boards"][0]["tracks"], before["project"]["boards"][0]["tracks"]);
}

/// The largest `pcb.replace_track_path` report, a run of the most tracks a board holds replaced
/// by the longest path, fits the live editor's reply frame.
#[test]
fn the_largest_track_path_report_fits_the_live_reply_limit() {
    let id = "ffffffff-ffff-ffff-ffff-ffffffffffff";
    let removed = vec![id; pcbcraft_engine::board::track::MAX_TRACKS];
    let added = vec![id; pcbcraft_engine::board::track::MAX_PATH_POINTS - 1];
    let reply = json!({"result":{"revision":u64::MAX,"replace_track_path":{"dry_run":false,"removed":removed,"added":added,
        "segments":added.len(),"layer":id,"width_nm":pcbcraft_engine::board::track::MAX_WIDTH_NM}}});
    assert!(serde_json::to_vec(&reply).unwrap().len() <= crate::live::MAX_REPLY_BYTES);
}

/// The largest merge report the engine accepts still fits the live editor's reply frame with
/// its wrapper, so a merge is never published and then refused by the transport.
#[test]
fn the_merge_report_budget_fits_the_live_reply_limit() {
    let wrapper = serde_json::to_vec(&json!({"result":{"revision":u64::MAX,"merge_tracks":null}})).unwrap().len() - "null".len();
    assert!(pcbcraft_engine::board::track::MERGE_REPORT_MAX_BYTES + wrapper <= crate::live::MAX_REPLY_BYTES);
}

/// MCP exposes explicit board lock intent and the same atomic protection as the editor.
#[test]
fn copper_lock_commands_and_protected_edits_share_mcp_inspection() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let board = setup.project().unwrap().board_target().unwrap();
    let layer = setup
        .project()
        .unwrap()
        .board_view(board)
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
        .unwrap()
        .id;
    setup
        .apply(
            pcbcraft_engine::ADD_TRACKS,
            &json!({"board":board.board,"layer":layer,"width_nm":250_000,
        "points":[{"x_nm":0,"y_nm":0},{"x_nm":5_000_000,"y_nm":0}],"expected_revision":setup.revision()}),
        )
        .unwrap();
    let track = setup.project().unwrap().board_view(board).unwrap().tracks()[0].id;
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    assert_eq!(before["project"]["boards"][0]["tracks"][0]["locked"], false);
    let locked = call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::SET_COPPER_LOCKED,
        "params":{"board":board.board,"tracks":[track],"locked":true,"expected_revision":before["revision"]}}),
    );
    assert_ne!(locked["isError"], true, "{locked}");
    let locked = body(&locked);
    assert_eq!(locked["project"]["boards"][0]["tracks"][0]["locked"], true);
    for command in [pcbcraft_engine::DELETE_TRACKS, pcbcraft_engine::MOVE_TRACKS] {
        let mut params = json!({"board":board.board,"tracks":[track],"expected_revision":locked["revision"]});
        if command == pcbcraft_engine::MOVE_TRACKS {
            params["dx_nm"] = json!(1000);
            params["dy_nm"] = json!(0);
        }
        let result = call(&mut server, "execute", json!({"command":command,"params":params}));
        assert_eq!(result["isError"], true);
        assert!(result["content"][0]["text"].as_str().unwrap().contains("locked"));
        assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), locked);
    }
    let undone = body(&call(&mut server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"]["boards"][0]["tracks"][0]["locked"], false);
}

/// The headless MCP adapter preserves the part report with inspection disabled,
/// including an empty preview and stale/unknown-target refusals without an edit.
#[test]
fn unroute_part_retains_its_report_with_inspection_disabled() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    let symbol = setup.project().unwrap().symbols()[0].id();
    setup
        .apply(
            pcbcraft_engine::PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},
        "x_nm":0,"y_nm":0,"expected_revision":setup.revision()}),
        )
        .unwrap();
    let project = setup.snapshot().unwrap();
    let board = project.board_target().unwrap();
    let footprint = project.board_view(board).unwrap().footprint_ids().next().unwrap();
    let mut server = Server::new(Box::new(Headless::with_project(project)));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let mut request = json!({"command":pcbcraft_engine::UNROUTE_PART,"inspect":false,"params":{
        "board":board.board,"footprint":footprint,"expected_revision":before["revision"],"dry_run":true}});
    let report = body(&call(&mut server, "execute", request.clone()));
    assert_eq!(
        report,
        json!({"revision":before["revision"],"footprint":footprint,"dry_run":true,"removed_by_net":[],"kept_by_net":[],"lock_blocked":[]})
    );
    request["params"]["footprint"] = json!("footprint-999");
    let missing = call(&mut server, "execute", request.clone());
    assert_eq!(missing["structuredContent"]["error"]["code"], "not_found");
    request["params"]["expected_revision"] = json!(before["revision"].as_u64().unwrap() + 1);
    let stale = call(&mut server, "execute", request);
    assert_eq!(stale["structuredContent"]["error"]["code"], "stale_revision");
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
}

/// Suppressing project inspection must not discard the command's own dry-run report.
#[test]
fn unroute_preview_returns_its_diff_with_inspection_disabled() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    let edit = |setup: &mut Session, id: &str, mut params: Value| {
        params["expected_revision"] = json!(setup.revision());
        setup.apply(id, &params).unwrap();
    };
    edit(&mut setup, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    for index in 0..2 {
        let x_nm = index * 10_000_000;
        edit(&mut setup, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":x_nm,"y_nm":0}));
        let symbol = setup.project().unwrap().symbols().last().unwrap().id();
        edit(
            &mut setup,
            pcbcraft_engine::PLACE_FOOTPRINT,
            json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x_nm,"y_nm":0}),
        );
    }
    let symbols = setup.project().unwrap().symbols();
    let args = json!({"from":{"symbol":symbols[0].id(),"terminal":"1"},"to":{"symbol":symbols[1].id(),"terminal":"1"}});
    edit(&mut setup, pcbcraft_engine::CONNECT_PINS, args);
    edit(&mut setup, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
    use pcbcraft_engine::board::setup::{LayerPurpose, Side};
    let project = setup.project().unwrap();
    let board = project.board_target().unwrap();
    let view = project.board_view(board).unwrap();
    let layers = view.layers();
    let copper = |side| layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(side)).unwrap().id;
    let (front, back) = (copper(Side::Front), copper(Side::Back));
    let line = view.ratsnest().unwrap().lines.remove(0);
    let (a, b) = (line.from.position, line.to.position);
    setup
        .apply(
            pcbcraft_engine::ADD_TRACKS,
            &json!({"board":board.board,"layer":front,"width_nm":250_000,
        "points":[a,{"x_nm":a.x_nm,"y_nm":2_000_000},{"x_nm":b.x_nm,"y_nm":2_000_000},b],
        "layer_changes":[{"at":1,"layer":back},{"at":2,"layer":front}],"expected_revision":setup.revision()}),
        )
        .unwrap();
    let project = setup.snapshot().unwrap();
    let view = project.board_view(board).unwrap();
    let ids: Vec<_> = view.tracks().iter().map(|t| t.id).collect();
    let vias: Vec<_> = view.vias().iter().map(|v| v.id).collect();
    assert_eq!((ids.len(), vias.len()), (3, 2));
    let mut server = Server::new(Box::new(Headless::with_project(project)));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let preview = json!({"command":pcbcraft_engine::UNROUTE_CONNECTION,"inspect":false,"params":{
        "board":board.board,"expected_revision":before["revision"],"dry_run":true,
        "from":{"footprint":line.from.footprint,"pad":"1"},"to":{"footprint":line.to.footprint,"pad":"1"}}});
    let reply = body(&call(&mut server, "execute", preview.clone()));
    assert_eq!(reply["removed"], json!({"tracks":ids,"vias":vias}));
    let requested = json!({"from":preview["params"]["from"],"to":preview["params"]["to"]});
    assert_eq!(reply["requested"], requested);
    assert_eq!(reply["unrouted"], json!([requested]));
    assert_eq!(reply["revision"], before["revision"]);
    let mut missing = preview;
    missing["params"]["from"]["pad"] = json!("999");
    let error = call(&mut server, "execute", missing.clone());
    assert_eq!(error["structuredContent"]["error"]["code"], "not_found");
    missing["params"]["expected_revision"] = json!(before["revision"].as_u64().unwrap() + 1);
    let error = call(&mut server, "execute", missing);
    assert_eq!(error["structuredContent"]["error"]["code"], "stale_revision");
    assert_eq!(error["structuredContent"]["error"]["details"], json!({"current_revision":before["revision"]}));
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
}

/// Reusable block commands are exposed in both headless and live MCP catalogs, obey editor
/// modal/dialog refusals before touching the session, and produce identical full previews,
/// colliding local-net isolation, full schematic state, and single-undo-step insertions in live
/// and headless sessions.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn reusable_block_commands_have_live_and_headless_parity() {
    use crate::{
        Backend, Failure,
        live::{Editor, call_editor},
    };
    use pcbcraft_engine::{
        DRAW_WIRE, PLACE_SYMBOL,
        clipboard::blocks::{CAPTURE, INSERT},
        hierarchy, net_labels,
        schematic::Point,
        sheet_text,
    };

    struct TestEditor {
        session: Session,
        refuse: Option<&'static str>,
    }
    impl Editor for TestEditor {
        fn session(&mut self) -> &mut Session {
            assert!(self.refuse.is_none(), "refused block request must not access session");
            &mut self.session
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            self.refuse.map(str::to_owned)
        }
        fn window_commands(&self) -> Vec<Value> {
            Vec::new()
        }
        fn inspect(&self) -> Value {
            Value::Null
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), Failure> {
            panic!("block requests must never run window commands")
        }
    }

    const GRID: i64 = 1_270_000;
    let mut source = Session::default();
    source.apply("project.new", &json!({"name": "Block source"})).unwrap();
    let src_sheet = source.project().unwrap().sheet_target();
    for (index, def) in ["resistor", "resistor", "capacitor"].iter().enumerate() {
        source
            .apply(PLACE_SYMBOL, &json!({"sheet": src_sheet.id(), "definition": def, "x_nm": (index as i64) * 20 * GRID, "y_nm": 0, "expected_revision": source.revision()}))
            .unwrap();
    }
    source
        .apply(net_labels::ADD, &json!({"sheet": src_sheet.id(), "name": "SIG_LOCAL", "style": "local", "x_nm": 0, "y_nm": -8 * GRID, "expected_revision": source.revision()}))
        .unwrap();
    source
        .apply(net_labels::ADD, &json!({"sheet": src_sheet.id(), "name": "VCC_3V3", "style": "global", "x_nm": 20 * GRID, "y_nm": -8 * GRID, "expected_revision": source.revision()}))
        .unwrap();
    source
        .apply(hierarchy::ADD_LABEL, &json!({"sheet": src_sheet.id(), "name": "PORT_OUT", "direction": "output", "x_nm": 40 * GRID, "y_nm": -8 * GRID, "expected_revision": source.revision()}))
        .unwrap();
    source
        .apply(
            sheet_text::ADD,
            &json!({"sheet": src_sheet.id(), "text": "Filter stage", "x_nm": 10 * GRID, "y_nm": 10 * GRID, "expected_revision": source.revision()}),
        )
        .unwrap();
    let src_snap = source.snapshot().unwrap();
    let src_view = src_snap.for_sheet(src_sheet).unwrap();
    let syms: Vec<_> = src_view.symbols().iter().map(|s| (s.id(), s.terminals())).collect();
    let local = src_view.net_labels().iter().find(|l| l.name == "SIG_LOCAL").unwrap();
    let t0 = src_view.terminal_position(syms[0].1[0]).unwrap();
    let bends = if t0.x_nm != local.at.x_nm && t0.y_nm != local.at.y_nm { vec![Point { x_nm: t0.x_nm, y_nm: local.at.y_nm }] } else { Vec::new() };
    source
        .apply(
            DRAW_WIRE,
            &json!({
                "sheet": src_sheet.id(),
                "from": {"symbol": syms[0].0, "terminal": "1"},
                "to": {"net_label": local.object_id()},
                "bends": bends,
                "auto_heal": false,
                "expected_revision": source.revision(),
            }),
        )
        .unwrap();
    let source_initial = source.snapshot().unwrap();

    // Capture the multi-part fixture through both headless and live MCP.
    let mut cap_headless = Headless::with_project(source_initial.clone());
    let mut cap_live_session = Session::default();
    cap_live_session.open_snapshot(source_initial);
    let mut cap_live = TestEditor { session: cap_live_session, refuse: None };
    let cap_rev = cap_headless.call("project.inspect", json!({})).unwrap()["revision"].as_u64().unwrap();

    let live_commands = call_editor(&mut cap_live, &json!({"method":"engine.commands"})).unwrap();
    let headless_commands = cap_headless.call("engine.commands", json!({})).unwrap();
    for id in [CAPTURE, INSERT] {
        assert!(headless_commands.as_array().unwrap().iter().any(|command| command["id"] == id), "{id}");
        assert!(live_commands.as_array().unwrap().iter().any(|command| command["id"] == id), "{id}");
    }

    let capture = json!({"command":CAPTURE,"params":{"name":"Filter block","expected_revision":cap_rev},"inspect":false});
    let headless_text = cap_headless.call("engine.execute", capture.clone()).unwrap()["block"].clone();
    let live_text = call_editor(&mut cap_live, &json!({"method":"engine.execute","params":capture})).unwrap()["block"].clone();

    // Seed identical destination projects with an existing resistor and colliding `SIG_LOCAL` label.
    let mut dest_base = Session::default();
    dest_base.apply("project.new", &json!({"name": "Parity dest"})).unwrap();
    let dest_sheet = dest_base.project().unwrap().sheet_target();
    dest_base
        .apply(
            PLACE_SYMBOL,
            &json!({"sheet": dest_sheet.id(), "definition": "resistor", "x_nm": -40 * GRID, "y_nm": 0, "expected_revision": dest_base.revision()}),
        )
        .unwrap();
    dest_base
        .apply(net_labels::ADD, &json!({"sheet": dest_sheet.id(), "name": "SIG_LOCAL", "style": "local", "x_nm": -40 * GRID, "y_nm": -8 * GRID, "expected_revision": dest_base.revision()}))
        .unwrap();
    let dest_initial = dest_base.snapshot().unwrap();

    let mut headless = Headless::with_project(dest_initial.clone());
    let mut live_session = Session::default();
    live_session.open_snapshot(dest_initial);
    let mut live = TestEditor { session: live_session, refuse: None };
    let revision = headless.call("project.inspect", json!({})).unwrap()["revision"].as_u64().unwrap();
    assert_eq!(live.session.revision(), revision);

    let plan_headless = json!({"command":INSERT,"params":{"text":headless_text,"x_nm":10_000_000,"y_nm":5_000_000,"expected_revision":revision,"dry_run":true},"inspect":false});
    let plan_live = json!({"command":INSERT,"params":{"text":live_text,"x_nm":10_000_000,"y_nm":5_000_000,"expected_revision":revision,"dry_run":true},"inspect":false});

    let headless_preview = headless.call("engine.execute", plan_headless.clone()).unwrap();
    let live_preview = call_editor(&mut live, &json!({"method":"engine.execute","params":plan_live})).unwrap();
    // Compare complete preview objects (excluding the random block UUID generated at capture time).
    let mut hp = headless_preview["block_preview"].clone();
    let mut lp = live_preview["block_preview"].clone();
    hp.as_object_mut().unwrap().remove("id");
    lp.as_object_mut().unwrap().remove("id");
    assert_eq!(lp, hp, "live and headless block_preview must match completely");
    assert_eq!(hp["name"], json!("Filter block"));
    assert!(hp.get("electrical").is_none());
    assert_eq!(hp["counts"]["symbols"], 3);
    assert_eq!(hp["counts"]["wires"], 1);
    assert_eq!(hp["counts"]["net_labels"], 2);
    assert_eq!(hp["counts"]["ports"], 1);
    assert_eq!(hp["counts"]["texts"], 1);
    assert_eq!(hp["counts"]["sheets"], 1);
    assert!(hp["labels"].as_array().unwrap().iter().any(|l| l["style"] == "local" && l["name"].as_str().unwrap().starts_with("SIG_LOCAL~")));
    assert!(hp["labels"].as_array().unwrap().iter().any(|l| l["style"] == "global" && l["name"] == "VCC_3V3"));
    assert_eq!(live_preview["revision"], revision);

    // An open dialog refuses all block operations before touching session state.
    live.refuse = Some("Finish the current dialog");
    let mut insert = plan_headless.clone();
    insert["params"]["dry_run"] = json!(false);
    for params in [capture, plan_headless.clone(), insert.clone()] {
        let error = call_editor(&mut live, &json!({"method":"engine.execute","params":params})).unwrap_err();
        assert_eq!(error.code(), "unavailable");
        assert!(error.message().contains("Finish the current dialog"), "{}", error.message());
    }
    live.refuse = None;
    assert_eq!(live.session.revision(), revision);

    // Inserting the exact same .pcblock in live and headless produces identical full schematic state
    // (components, sheets, symbols, wires, net labels, hierarchical ports, texts) and single-step undo.
    let before_live = live.session.inspect()["project"].clone();
    let applied_headless = headless.call("engine.execute", insert.clone()).unwrap();
    let applied_live = call_editor(&mut live, &json!({"method":"engine.execute","params":insert})).unwrap();
    assert_eq!(applied_live["revision"], applied_headless["revision"]);
    assert_ne!(applied_live["revision"], revision);
    let h_proj = headless.call("project.inspect", json!({})).unwrap()["project"].clone();
    let l_proj = live.session.inspect()["project"].clone();
    assert_eq!(l_proj["components"], h_proj["components"]);
    assert_eq!(l_proj["netlist"], h_proj["netlist"]);
    let sheet_names = |proj: &Value| -> std::collections::BTreeMap<String, String> {
        proj["sheets"].as_array().unwrap().iter().map(|s| (s["id"].as_str().unwrap().to_owned(), s["name"].as_str().unwrap().to_owned())).collect()
    };
    let h_names = sheet_names(&h_proj);
    let l_names = sheet_names(&l_proj);
    assert_eq!(l_proj["sheets"].as_array().unwrap().len(), h_proj["sheets"].as_array().unwrap().len());
    for (ls, hs) in l_proj["sheets"].as_array().unwrap().iter().zip(h_proj["sheets"].as_array().unwrap().iter()) {
        assert_eq!(ls["name"], hs["name"]);
        assert_eq!(ls["schematic"]["symbols"], hs["schematic"]["symbols"]);
        assert_eq!(ls["schematic"]["wires"], hs["schematic"]["wires"]);
        assert_eq!(ls["schematic"]["net_labels"], hs["schematic"]["net_labels"]);
        assert_eq!(ls["schematic"]["hierarchical_labels"], hs["schematic"]["hierarchical_labels"]);
        assert_eq!(ls["schematic"]["texts"], hs["schematic"]["texts"]);
        let norm_syms = |sheet: &Value, names: &std::collections::BTreeMap<String, String>| -> Vec<Value> {
            sheet["schematic"]["sheet_symbols"]
                .as_array()
                .unwrap()
                .iter()
                .map(|sym| {
                    let mut v = sym.clone();
                    if let Some(id) = sym["child"].as_str()
                        && let Some(name) = names.get(id)
                    {
                        v["child"] = json!(name);
                    }
                    v
                })
                .collect()
        };
        assert_eq!(norm_syms(ls, &l_names), norm_syms(hs, &h_names));
    }
    live.session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(live.session.inspect()["project"], before_live);
}

const DIVIDER: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../kicad/tests/fixtures/divider.kicad_sch"));

/// The KiCad import is headless-only: an open editor leaves it out of its catalog and refuses
/// it before any work, so the project and its revision stay as they were.
#[test]
fn an_open_editor_neither_lists_nor_runs_the_kicad_import() {
    use crate::{
        Failure,
        live::{Editor, call_editor},
    };
    use pcbcraft_engine::kicad_import::IMPORT;

    // An editor that would refuse everything for a state reason, such as an open dialog: the
    // headless-only answer comes first, since no change of state lets the import run here.
    struct BusyEditor(Session);
    impl Editor for BusyEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            Some("Finish the current dialog".to_owned())
        }
        fn window_commands(&self) -> Vec<Value> {
            Vec::new()
        }
        fn inspect(&self) -> Value {
            Value::Null
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), Failure> {
            Err("not a window command".into())
        }
    }

    let mut editor = BusyEditor(Session::default());
    editor.0.apply("project.new", &json!({})).unwrap();
    let before = editor.0.inspect();
    let catalog = call_editor(&mut editor, &json!({"method":"engine.commands","params":{}})).unwrap();
    let ids: Vec<&str> = catalog.as_array().unwrap().iter().filter_map(|command| command["id"].as_str()).collect();
    assert!(ids.contains(&"project.new") && !ids.contains(&IMPORT));
    for method in ["engine.execute", "engine.execute_versioned"] {
        let mut request = json!({"method":method,"params":{"command":IMPORT,"params":{"text":DIVIDER},"version":pcbcraft_engine::command_api::COMMAND_API_VERSION}});
        crate::live::normalize_request(&mut request).unwrap();
        let error = call_editor(&mut editor, &request).unwrap_err();
        assert_eq!(error.code(), "unavailable");
        assert!(error.message().contains("headless"), "{error}");
    }
    assert_eq!(editor.0.inspect(), before);

    // The same request imports in a session of its own.
    let mut s = server();
    let imported = body(&call(&mut s, "execute", json!({"command":IMPORT,"params":{"text":DIVIDER},"inspect":false})));
    assert!(imported["report"].is_array(), "{imported}");
}

/// Headless MCP retains the Altium omission report even when project inspection is disabled,
/// while an open editor omits the command from discovery and refuses to run it.
#[test]
fn altium_headless_import_returns_report_without_inspection() {
    use crate::{
        Failure,
        live::{Editor, call_editor},
    };
    use pcbcraft_engine::altium_import::IMPORT;

    struct BusyEditor(Session);
    impl Editor for BusyEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            Some("Finish the current dialog".to_owned())
        }
        fn window_commands(&self) -> Vec<Value> {
            Vec::new()
        }
        fn inspect(&self) -> Value {
            Value::Null
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), Failure> {
            Err("not a window command".into())
        }
    }

    let text = include_str!("../../engine/tests/fixtures/altium-synthetic.SchDoc");
    let mut editor = BusyEditor(Session::default());
    editor.0.apply("project.new", &json!({})).unwrap();
    let before = editor.0.inspect();
    let catalog = call_editor(&mut editor, &json!({"method":"engine.commands","params":{}})).unwrap();
    let ids: Vec<&str> = catalog.as_array().unwrap().iter().filter_map(|command| command["id"].as_str()).collect();
    assert!(ids.contains(&"project.new") && !ids.contains(&IMPORT));
    for method in ["engine.execute", "engine.execute_versioned"] {
        let mut request =
            json!({"method":method,"params":{"command":IMPORT,"params":{"text":text},"version":pcbcraft_engine::command_api::COMMAND_API_VERSION}});
        crate::live::normalize_request(&mut request).unwrap();
        let error = call_editor(&mut editor, &request).unwrap_err();
        assert_eq!(error.code(), "unavailable");
        assert!(error.message().contains("headless"), "{error}");
    }
    assert_eq!(editor.0.inspect(), before);

    let mut s = server();
    let reply = call(&mut s, "execute", json!({"command":IMPORT,"params":{"text":text},"inspect":false}));
    let data = body(&reply);
    assert!(data["report"].is_array(), "{data}");
}

/// A schematic at the import's 8 MiB text limit fits headless stdio's 16 MiB request line and
/// imports. The padding is spaces, which JSON doesn't escape; the guide says that text which
/// escapes heavily can exceed the line.
#[test]
fn a_kicad_schematic_at_the_text_limit_imports_through_headless_stdio() {
    use pcbcraft_engine::kicad_import::{IMPORT, MAX_TEXT_BYTES};

    let open = DIVIDER.trim_end().strip_suffix(')').unwrap();
    let text = format!("{open}{})", " ".repeat(MAX_TEXT_BYTES - open.len() - 1));
    assert_eq!(text.len(), MAX_TEXT_BYTES);
    let line = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"execute","arguments":{
        "command":IMPORT,"params":{"text":text},"inspect":false}}})
    .to_string();
    let mut output = Vec::new();
    server().serve(Cursor::new(format!("{line}\n")), &mut output).unwrap();
    let reply: Value = serde_json::from_slice(&output).unwrap();
    assert_ne!(reply["result"]["isError"], true, "{reply}");
    assert!(body(&reply["result"])["report"].is_array(), "{reply}");
}

/// The client in front of an open editor refuses a headless-only command itself, with the
/// editor's answer, instead of sending a request the live transport would drop unanswered.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn the_live_client_refuses_the_kicad_import_without_connecting() {
    use crate::Backend;

    // Nothing listens on this port; a request that reached the network would fail to connect.
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut remote = crate::live::Remote::new(port, &"a".repeat(64)).unwrap();
    let request = json!({"command":pcbcraft_engine::kicad_import::IMPORT,"params":{"text":DIVIDER.repeat(64)}});
    let refused = remote.execute(request).unwrap_err();
    assert_eq!(refused.code(), "unavailable", "{refused}");
    assert!(refused.message().contains("headless"), "{refused}");
}

/// MCP runs the editor's shove-aware connected drag: one revision-checked reshape stretches the
/// connected pair, pushes the neighboring rail exactly as the engine command does, refuses a
/// stale retry without a change, and undoes as one step.
#[test]
fn connected_shove_drag_over_mcp_matches_the_editor_command() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let board = setup.project().unwrap().board_target().unwrap();
    let layer = setup
        .project()
        .unwrap()
        .board_view(board)
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
        .unwrap()
        .id;
    let p = |x: i64, y: i64| json!({"x_nm":x * 100_000,"y_nm":y * 100_000});
    let mut add = |points: Value, width: i64| {
        let old: Vec<_> = setup.project().unwrap().board_view(board).unwrap().tracks().iter().map(|t| t.id).collect();
        setup
            .apply(
                pcbcraft_engine::ADD_TRACKS,
                &json!({"board":board.board,"layer":layer,"width_nm":width,"points":points,"expected_revision":setup.revision()}),
            )
            .unwrap();
        setup.project().unwrap().board_view(board).unwrap().tracks().iter().map(|t| t.id).find(|id| !old.contains(id)).unwrap()
    };
    let a = add(json!([p(20, 20), p(80, 20)]), 250_000);
    let b = add(json!([p(20, 40), p(20, 20)]), 250_000);
    let rail = add(json!([p(0, 0), p(100, 0)]), 500_000);
    let mut server = Server::new(Box::new(Headless::with_project(setup.snapshot().unwrap())));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let params = json!({"board":board.board,"tracks":[{"track":a,"start":p(20,1),"end":p(80,1)},{"track":b,"start":p(20,40),"end":p(20,1)}],
        "mode":"shove","expected_revision":before["revision"]});

    let dragged = call(&mut server, "execute", json!({"command":pcbcraft_engine::RESHAPE_TRACKS,"params":params}));
    assert_ne!(dragged["isError"], true, "{dragged}");
    let dragged = body(&dragged);
    assert_eq!(dragged["revision"], before["revision"].as_u64().unwrap() + 1);
    let tracks = dragged["project"]["boards"][0]["tracks"].as_array().unwrap();
    let track = |id: Value| tracks.iter().find(|t| t["id"] == id).unwrap();
    assert_eq!((&track(json!(a))["start"], &track(json!(a))["end"]), (&p(20, 1), &p(80, 1)));
    assert_eq!(track(json!(b))["end"], p(20, 1));
    assert_ne!(track(json!(rail))["end"], p(100, 0), "the rail is pushed away");

    let mut editor_params = params.clone();
    editor_params["expected_revision"] = json!(setup.revision());
    setup.apply(pcbcraft_engine::RESHAPE_TRACKS, &editor_params).unwrap();
    // New displaced segments get fresh IDs; compare their geometry and every retained ID.
    let kept = [json!(a), json!(b), json!(rail)];
    let shape = |tracks: Vec<Value>| {
        let mut shapes: Vec<_> = tracks
            .into_iter()
            .map(|mut t| {
                if !kept.contains(&t["id"]) {
                    t["id"] = Value::Null;
                }
                t.to_string()
            })
            .collect();
        shapes.sort();
        shapes
    };
    // Inspection reports each track with its resolved net (#925), so compare routed records.
    let editor = setup.project().unwrap().board_view(board).unwrap().inspect_routed().tracks;
    assert_eq!(shape(tracks.clone()), shape(editor));

    let stale = call(&mut server, "execute", json!({"command":pcbcraft_engine::RESHAPE_TRACKS,"params":params}));
    assert_eq!(stale["isError"], true);
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), dragged);
    let undone = body(&call(&mut server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(undone["project"]["boards"][0]["tracks"], before["project"]["boards"][0]["tracks"]);
}

/// A read-only MCP session reports a placed rounded land's default opening, matches live MCP,
/// leaves revision, undo history and Gerber output byte-identical, and enforces input validation.
#[test]
fn pad_opening_inspection_reports_default_area_without_editing() -> Result<(), String> {
    use pcbcraft_engine::{
        ADD_DRAWING, ASSIGN_FOOTPRINT, EXPORT_FABRICATION, INITIALIZE_BOARD_SETUP, INSPECT_PAD_OPENINGS, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR,
        SessionScope,
    };
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).map_err(|e| e.to_string())?;
    setup.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).map_err(|e| e.to_string())?;
    let board_initial = setup.project().and_then(|p| p.board_target()).ok_or("missing board")?;
    let outline_layer = setup
        .project()
        .and_then(|p| p.board_view(board_initial))
        .and_then(|v| v.layers().into_iter().find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline))
        .ok_or("missing outline layer")?
        .id;
    setup
        .apply(
            ADD_DRAWING,
            &json!({"board":board_initial.board,"layer":outline_layer,"closed":true,
            "points":[{"x_nm":-5_000_000,"y_nm":-5_000_000},{"x_nm":5_000_000,"y_nm":-5_000_000},{"x_nm":5_000_000,"y_nm":5_000_000},{"x_nm":-5_000_000,"y_nm":5_000_000}],
            "expected_revision":setup.revision()}),
        )
        .map_err(|e| e.to_string())?;
    setup.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).map_err(|e| e.to_string())?;
    let component = setup.project().and_then(|p| p.components().next()).ok_or("missing resistor")?.id();
    let definition =
        setup.project().and_then(|p| p.footprint_catalog().into_iter().find(|item| item.id == "resistor-0402")).ok_or("missing built-in package")?;
    setup
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":definition.library,"definition":definition.id,
        "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":setup.revision()}),
        )
        .map_err(|e| e.to_string())?;
    let rev_before_place = setup.revision();
    setup
        .apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":rev_before_place}))
        .map_err(|e| e.to_string())?;
    let project = setup.snapshot().ok_or("missing project")?;
    let board = project.board_target().ok_or("missing board")?;
    let footprint = project.board_view(board).and_then(|view| view.footprint_ids().next()).ok_or("missing footprint")?.to_owned();
    let gerber_before = setup.execute(EXPORT_FABRICATION, &json!({"board":board.board})).map_err(|e| e.to_string())?["fabrication"]["files"].clone();

    let mut server = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, Some(project.clone()))));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let read = |server: &mut Server, side| {
        call(
            server,
            "execute",
            json!({"command":INSPECT_PAD_OPENINGS,
        "params":{"board":board.board,"target":{"footprint":footprint,"pad":"1"},"side":side},"inspect":false}),
        )
    };
    let front = read(&mut server, "front");
    assert_ne!(front["isError"], true, "{front}");
    let result = body(&front);
    assert_eq!(result["revision"], before["revision"]);
    assert!(result.get("project").is_none());
    for kind in ["mask", "paste"] {
        let opening = &result["openings"][kind];
        assert_eq!(opening["mode"], "default");
        assert_eq!(opening["source"], "default");
        let list = opening["openings"].as_array().ok_or("missing openings array")?;
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["shape"], "rounded_rectangle");
        assert_eq!(list[0]["width_nm"], 600_000);
        assert_eq!(list[0]["height_nm"], 600_000);
        assert_eq!(list[0]["corner_radius_nm"], 150_000);
        // 600000² - (4 - pi) * 150000², rounded to nearest nm².
        assert_eq!(opening["area_nm2"], 340_685_834_706u64);
    }
    assert_eq!(result["openings"]["paste_coverage_ppm"], 1_000_000);

    #[cfg(not(target_arch = "wasm32"))]
    {
        use crate::live::{Editor, call_editor};
        struct OpenEditor(Session);
        impl Editor for OpenEditor {
            fn session(&mut self) -> &mut Session {
                &mut self.0
            }
            fn refusal(&self, _: &str) -> Option<String> {
                None
            }
            fn window_commands(&self) -> Vec<Value> {
                vec![]
            }
            fn inspect(&self) -> Value {
                json!({})
            }
            fn run_window_command(&mut self, _: &str, _: &Value) -> Result<(), crate::Failure> {
                Err("not a window command".into())
            }
        }
        let mut live = Session::default();
        live.open_snapshot(project);
        let mut editor = OpenEditor(live);
        let live_front = call_editor(
            &mut editor,
            &json!({"method":"engine.execute","params":{"command":INSPECT_PAD_OPENINGS,
            "params":{"board":board.board,"target":{"footprint":footprint,"pad":"1"},"side":"front"},"inspect":false}}),
        )
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(live_front, result);
    }

    let back = read(&mut server, "back");
    assert_ne!(back["isError"], true, "{back}");
    assert!(body(&back)["openings"]["mask"]["mode"].is_null());
    assert!(body(&back)["openings"]["mask"]["source"].is_null());
    assert_eq!(body(&back)["openings"]["mask"]["openings"], json!([]));
    assert_eq!(body(&back)["openings"]["mask"]["area_nm2"], 0);
    assert!(body(&back)["openings"]["paste"]["mode"].is_null());
    assert!(body(&back)["openings"]["paste"]["source"].is_null());
    assert_eq!(body(&back)["openings"]["paste"]["openings"], json!([]));
    assert_eq!(body(&back)["openings"]["paste"]["area_nm2"], 0);
    assert!(body(&back)["openings"]["paste_coverage_ppm"].is_null());

    let bad_side = read(&mut server, "inner");
    assert_eq!(bad_side["isError"], true, "{bad_side}");
    assert_eq!(bad_side["structuredContent"]["error"]["code"], "invalid_params");
    let missing_pad = call(
        &mut server,
        "execute",
        json!({"command":INSPECT_PAD_OPENINGS,
        "params":{"board":board.board,"target":{"footprint":footprint,"pad":"9"},"side":"front"},"inspect":false}),
    );
    assert_eq!(missing_pad["isError"], true, "{missing_pad}");
    assert_eq!(missing_pad["structuredContent"]["error"]["code"], "not_found");
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);

    // Read-only guarantee on an edit session: revision, undo stack, and Gerber files stay unchanged.
    let rev_before_inspect = setup.revision();
    let inspected = setup
        .execute(INSPECT_PAD_OPENINGS, &json!({"board":board.board,"target":{"footprint":footprint,"pad":"1"},"side":"front"}))
        .map_err(|e| e.to_string())?;
    assert_eq!(inspected["revision"], rev_before_inspect);
    assert_eq!(setup.revision(), rev_before_inspect);
    let gerber_after = setup.execute(EXPORT_FABRICATION, &json!({"board":board.board})).map_err(|e| e.to_string())?["fabrication"]["files"].clone();
    assert_eq!(gerber_after, gerber_before, "Gerber output must stay byte-identical");
    // Undoing once reverts the placement, proving inspect pushed no undo entry.
    setup.apply("edit.undo", &json!({})).map_err(|e| e.to_string())?;
    assert!(setup.project().and_then(|p| p.board_view(board)).unwrap().footprint_ids().next().is_none());
    Ok(())
}

/// Inspect resolved openings across Rectangle, Circle, Oval, RoundedRectangle, ChamferedRectangle,
/// LayerFeature::Omitted, footprint vs pad process inheritance, board-local `pad_overrides`, and
/// format-15 windowed paste under 90° rotation and back-side flip.
#[test]
fn pad_opening_inspection_covers_shapes_process_overrides_and_windowed_paste() -> Result<(), String> {
    use pcbcraft_engine::{
        ASSIGN_FOOTPRINT, INITIALIZE_BOARD_SETUP, INSPECT_PAD_OPENINGS, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM,
        SessionScope,
        authoring::{Item, Kind},
        board::{
            definition::{CopperBinding, PadShape, RectPad},
            pad_process::Process,
            padstack::{LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
        },
        schematic::Point,
    };

    let mut definition = Item::new(Kind::Footprint)?.footprint()?;
    definition.format = "pcbcraft-footprint/15".into();
    definition.library = "opening-fixture".into();
    definition.id = "openings-all".into();
    definition.process = Some(Process { mask_margin_nm: Some(50_000), paste_ratio_ppm: Some(-100_000), ..Process::default() });
    definition.pads.clear();

    let smd = |number: &str, x_nm: i64, width_nm: i64, height_nm: i64, shape: PadShape, corner_radius_nm: i64| RectPad {
        number: number.into(),
        center: Point { x_nm, y_nm: 0 },
        width_nm,
        height_nm,
        rotation: 0,
        shape,
        copper: CopperBinding::ComponentSide,
        corner_radius_nm,
        drill_nm: None,
        castellated: false,
        plated_slot: None,
        finished_hole: None,
        machining: Vec::new(),
        opposite_copper: None,
        pad_stack: None,
        process: None,
    };

    // Pad 1: Rectangle (1x2 mm) inheriting footprint_process (+50 um mask, -10% paste ratio).
    let pad1 = smd("1", 0, 1_000_000, 2_000_000, PadShape::Rectangle, 0);

    // Pad 2: Circle (1 mm dia), pad_process mask margin (+100 um), pad_stack Omitted paste.
    let mut pad2 = smd("2", 4_000_000, 1_000_000, 1_000_000, PadShape::Circle, 0);
    pad2.process = Some(Process { mask_margin_nm: Some(100_000), ..Process::default() });
    pad2.pad_stack = Some(Box::new(PadStack { mounting_paste: Some(LayerFeature::Omitted), ..PadStack::default() }));

    // Pad 3: Oval (1x2 mm), will receive board-local pad_overrides for both mask and paste.
    let pad3 = smd("3", 8_000_000, 1_000_000, 2_000_000, PadShape::Oval, 0);

    // Pad 4: RoundedRectangle (1x2 mm, r=100 um), pad_process paste_margin_nm=-100 um (collapses corner radius to 0 -> rectangle)
    // and paste_ratio_ppm=0 (clears footprint ratio).
    let mut pad4 = smd("4", 12_000_000, 1_000_000, 2_000_000, PadShape::RoundedRectangle, 100_000);
    pad4.process = Some(Process { paste_margin_nm: Some(-100_000), paste_ratio_ppm: Some(0), ..Process::default() });

    // Pad 5: ChamferedRectangle (1x2 mm, 25% chamfer on one corner), pad_process zeroes mask & paste -> default/default.
    let mut pad5 = smd(
        "5",
        16_000_000,
        1_000_000,
        2_000_000,
        PadShape::ChamferedRectangle { rounding_ppm: 0, chamfer_ppm: 250_000, chamfered: [true, false, false, false], offset_nm: 0 },
        0,
    );
    pad5.process = Some(Process { mask_margin_nm: Some(0), paste_ratio_ppm: Some(0), ..Process::default() });

    // Pad 6: Rectangle (2x2 mm), format-15 windowed paste (4 x 700x700 um rectangles at +/-450 um).
    let mut pad6 = smd("6", 20_000_000, 2_000_000, 2_000_000, PadShape::Rectangle, 0);
    let window = |x_nm, y_nm| OffsetLand {
        geometry: LandGeometry { width_nm: 700_000, height_nm: 700_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
        offset: Point { x_nm, y_nm },
    };
    pad6.pad_stack = Some(Box::new(PadStack {
        mounting_paste_openings: vec![window(-450_000, -450_000), window(450_000, -450_000), window(450_000, 450_000), window(-450_000, 450_000)],
        ..PadStack::default()
    }));

    definition.pads = vec![pad1, pad2, pad3, pad4, pad5, pad6];

    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).map_err(|e| e.to_string())?;
    let manifest =
        json!({"format":pcbcraft_engine::library::LIBRARY_FORMAT,"id":definition.library,"name":"Aperture fixture","license":definition.license});
    setup
        .execute(
            "library.load_source",
            &json!({"source":"opening-fixture","documents":{"library.json":manifest.to_string(),"footprints/apertures.json":serde_json::to_string(&definition).map_err(|e| e.to_string())?}}),
        )
        .map_err(|e| e.to_string())?;
    setup.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).map_err(|e| e.to_string())?;
    setup.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).map_err(|e| e.to_string())?;
    let component = setup.project().and_then(|p| p.components().next()).ok_or("missing resistor")?.id();
    setup
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,
                "mapping":{"1":"1","2":"2"},"unconnected_pads":["3","4","5","6"],"expected_revision":setup.revision()}),
        )
        .map_err(|e| e.to_string())?;
    setup
        .apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":setup.revision()}))
        .map_err(|e| e.to_string())?;
    let board = setup.project().and_then(|p| p.board_target()).ok_or("missing board")?;
    let footprint = setup.project().and_then(|p| p.board_view(board)).and_then(|v| v.footprint_ids().next()).ok_or("missing footprint")?.to_owned();

    // Board-local override on pad 3: explicit Oval mask (1.2x2.2 mm) and Rectangle paste (0.8x1.6 mm).
    let mut pad3_override = setup.project().unwrap().board_view(board).unwrap().pad_properties(&footprint, "3").unwrap().default.clone();
    pad3_override.pad_stack = Some(Box::new(PadStack {
        mounting_mask: Some(LayerFeature::Shape {
            land: OffsetLand {
                geometry: LandGeometry { width_nm: 1_200_000, height_nm: 2_200_000, rotation: 0, shape: PadShape::Oval, corner_radius_nm: 0 },
                offset: Point { x_nm: 0, y_nm: 0 },
            },
        }),
        mounting_paste: Some(LayerFeature::Shape {
            land: OffsetLand {
                geometry: LandGeometry { width_nm: 800_000, height_nm: 1_600_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
                offset: Point { x_nm: 0, y_nm: 0 },
            },
        }),
        ..PadStack::default()
    }));
    setup
        .apply(
            SET_PAD_PROPERTIES,
            &json!({"board":board.board,"footprint":footprint,"pad":"3","properties":pad3_override,"expected_revision":setup.revision()}),
        )
        .map_err(|e| e.to_string())?;

    // Place on back side with 90° rotation so mounting face resolves on physical "back".
    setup
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":board.board,"footprint":footprint,"x_nm":0,"y_nm":0,"side":"back","rotation":90,"expected_revision":setup.revision()}),
        )
        .map_err(|e| e.to_string())?;

    let snapshot = setup.snapshot().ok_or("missing snapshot")?;
    let mut server = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, Some(snapshot.clone()))));
    let resolved_fp = snapshot.board_view(board).and_then(|v| v.footprint(&footprint)).ok_or("missing resolved footprint")?;
    let before = body(&call(&mut server, "inspect_project", json!({})));

    let inspect = |server: &mut Server, pad: &str, side: &str| {
        let resp = call(
            server,
            "execute",
            json!({"command":INSPECT_PAD_OPENINGS,"params":{"board":board.board,"target":{"footprint":footprint,"pad":pad},"side":side},"inspect":false}),
        );
        assert_ne!(resp["isError"], true, "{resp}");
        body(&resp)["openings"].clone()
    };

    let assert_near = |actual: u64, expected: f64, label: &str| {
        let rel = (actual as f64 - expected).abs() / expected.max(1.);
        assert!(rel < 1e-3, "{label}: actual {actual} vs expected {expected:.1} (rel {rel:.6})");
    };

    // Pad 1: Rectangle with footprint_process expansion (+50 um mask expands to rounded_rectangle 1.1x2.1 mm r=50 um,
    // paste -10% ratio shrinks to rectangle 0.8x1.6 mm = 1.28e12, coverage 640_000 ppm).
    let p1 = inspect(&mut server, "1", "back");
    assert_eq!(p1["mask"]["mode"], "expansion");
    assert_eq!(p1["mask"]["source"], "footprint_process");
    assert_eq!(p1["mask"]["area_nm2"], 2_307_853_981_634u64);
    assert_eq!(p1["mask"]["openings"][0]["shape"], "rounded_rectangle");
    assert_eq!(p1["mask"]["openings"][0]["corner_radius_nm"], 50_000);
    assert_eq!(p1["paste"]["mode"], "expansion");
    assert_eq!(p1["paste"]["source"], "footprint_process");
    assert_eq!(p1["paste"]["openings"][0]["shape"], "rectangle");
    assert_eq!(p1["paste"]["area_nm2"], 1_280_000_000_000u64);
    assert_eq!(p1["paste_coverage_ppm"], 640_000);

    // Pad 2: Circle with pad_process mask (+100 um -> 1.2 mm dia) and pad_stack Omitted paste.
    let p2 = inspect(&mut server, "2", "back");
    assert_eq!(p2["mask"]["mode"], "expansion");
    assert_eq!(p2["mask"]["source"], "pad_process");
    assert_eq!(p2["mask"]["openings"][0]["shape"], "circle");
    assert_near(p2["mask"]["area_nm2"].as_u64().unwrap(), std::f64::consts::PI * 600_000_f64.powi(2), "pad2 mask");
    assert_eq!(p2["paste"]["mode"], "omitted");
    assert_eq!(p2["paste"]["source"], "pad_stack");
    assert_eq!(p2["paste"]["openings"], json!([]));
    assert_eq!(p2["paste"]["area_nm2"], 0);
    assert_eq!(p2["paste_coverage_ppm"], 0);

    // Pad 3: Oval with board_override explicit shapes for both mask and paste.
    let p3 = inspect(&mut server, "3", "back");
    assert_eq!(p3["mask"]["mode"], "shape");
    assert_eq!(p3["mask"]["source"], "board_override");
    assert_eq!(p3["mask"]["openings"][0]["shape"], "oval");
    assert_near(p3["mask"]["area_nm2"].as_u64().unwrap(), 1_000_000. * 1_200_000. + std::f64::consts::PI * 600_000_f64.powi(2), "pad3 mask");
    assert_eq!(p3["paste"]["mode"], "shape");
    assert_eq!(p3["paste"]["source"], "board_override");
    assert_eq!(p3["paste"]["openings"][0]["shape"], "rectangle");
    assert_eq!(p3["paste"]["area_nm2"], 1_280_000_000_000u64);
    assert_near(
        p3["paste_coverage_ppm"].as_u64().unwrap(),
        1_280_000_000_000. / (1_000_000. * 1_000_000. + std::f64::consts::PI * 500_000_f64.powi(2)) * 1_000_000.,
        "pad3 coverage",
    );

    // Pad 4: RoundedRectangle with pad_process paste_margin_nm=-100 um (collapses corner radius to 0 -> rectangle).
    let p4 = inspect(&mut server, "4", "back");
    assert_eq!(p4["mask"]["mode"], "expansion");
    assert_eq!(p4["mask"]["source"], "footprint_process");
    assert_eq!(p4["paste"]["mode"], "expansion");
    assert_eq!(p4["paste"]["source"], "pad_process");
    assert_eq!(p4["paste"]["openings"][0]["shape"], "rectangle");
    assert_eq!(p4["paste"]["area_nm2"], 1_440_000_000_000u64);
    assert_eq!(p4["paste_coverage_ppm"], 723_104);

    // Pad 5: ChamferedRectangle analytic shape (1x2 mm - 0.5*250um^2 = 1_968_750_000_000 nm²), default/default.
    let p5 = inspect(&mut server, "5", "back");
    assert_eq!(p5["mask"]["mode"], "default");
    assert_eq!(p5["mask"]["source"], "default");
    assert_eq!(p5["paste"]["mode"], "default");
    assert_eq!(p5["paste"]["source"], "default");
    assert!(p5["mask"]["openings"][0]["shape"]["chamfered_rectangle"].is_object());
    assert_near(p5["mask"]["area_nm2"].as_u64().unwrap(), 1_968_750_000_000., "pad5 chamfered");
    assert_near(p5["paste"]["area_nm2"].as_u64().unwrap(), 1_968_750_000_000., "pad5 paste");
    assert_eq!(p5["paste_coverage_ppm"], 1_000_000);
    let opening = &p5["paste"]["openings"][0];
    let contour = &opening["boundaries"][0];
    assert_eq!(contour["holes"], json!([]));
    let outer = contour["outer"].as_array().ok_or("missing placed chamfer")?;
    assert_eq!(outer.len(), 5);
    let cx = opening["center"]["x_nm"].as_f64().unwrap();
    let cy = opening["center"]["y_nm"].as_f64().unwrap();
    // On the rotated back face the long dimension runs along board X.
    let offsets: Vec<_> = outer
        .iter()
        .map(|edge| {
            let start = &edge["start_nm"];
            ((start[0].as_f64().unwrap() - cx).abs().round() as i64, (start[1].as_f64().unwrap() - cy).abs().round() as i64)
        })
        .collect();
    assert!(offsets.contains(&(750_000, 500_000)));
    assert!(offsets.contains(&(1_000_000, 250_000)));

    // Pad 6: format-15 windowed paste (4 x 700x700 um = 1.96e12 nm² on 4e12 nm² pad -> 490_000 ppm)
    // placed on back side at 90° rotation; openings match PadView::paste_openings(Back) exactly.
    let p6_back = inspect(&mut server, "6", "back");
    assert_eq!(p6_back["paste"]["mode"], "windows");
    assert_eq!(p6_back["paste"]["source"], "pad_stack");
    let windows = p6_back["paste"]["openings"].as_array().ok_or("missing windows array")?;
    assert_eq!(windows.len(), 4);
    assert_eq!(p6_back["paste"]["area_nm2"], 1_960_000_000_000u64);
    assert_eq!(p6_back["paste_coverage_ppm"], 490_000);
    let pad6_view = resolved_fp.pads.iter().find(|p| p.number == "6").ok_or("missing pad 6 view")?;
    let expected_windows = pad6_view.paste_openings(pcbcraft_engine::board::setup::Side::Back);
    assert_eq!(expected_windows.len(), 4);
    for (reported, view_land) in windows.iter().zip(expected_windows) {
        assert_eq!(reported["center"], json!(view_land.center));
        assert_eq!(reported["width_nm"], view_land.size_nm.0);
        assert_eq!(reported["height_nm"], view_land.size_nm.1);
        assert_eq!(reported["bounds"], json!(view_land.bounds_points()));
    }
    // Opposite (front) side of the back-mounted SMD pad has no copper land and no openings.
    let p6_front = inspect(&mut server, "6", "front");
    assert!(p6_front["mask"]["mode"].is_null());
    assert!(p6_front["paste"]["mode"].is_null());
    assert_eq!(p6_front["paste"]["openings"], json!([]));
    assert!(p6_front["paste_coverage_ppm"].is_null());

    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);
    Ok(())
}

/// Land-pattern deviation checks run identically through headless, read-only and live MCP
/// adapters (including `inspect: false`), without requiring an open project or mutating state.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn land_pattern_deviation_check_is_shared_by_headless_read_only_and_live_mcp() {
    use crate::live::{Editor, call_editor};
    use pcbcraft_engine::{Session, SessionScope, library::sources};

    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        fn refusal(&self, _: &str) -> Option<String> {
            None
        }
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        fn inspect(&self) -> Value {
            json!({})
        }
        fn run_window_command(&mut self, _: &str, _: &Value) -> Result<(), crate::Failure> {
            Err("not a window command".into())
        }
    }

    let chip_input = json!({
        "family": "chip",
        "density": "b",
        "nominal_length_nm": 1_600_000,
        "lead_span": {"min_nm": 1_500_000, "max_nm": 1_700_000},
        "terminal_length": {"min_nm": 200_000, "max_nm": 500_000},
        "terminal_width": {"min_nm": 700_000, "max_nm": 900_000},
        "fabrication_tolerance_nm": 100_000,
        "placement_tolerance_nm": 50_000
    });
    let params = json!({
        "library": "basic-components",
        "definition": "resistor-0603",
        "definition_revision": 4,
        "input": chip_input,
        "tolerance_nm": 200_000
    });

    // Headless MCP (both default and read-only scope, including inspect: false)
    let mut headless_server = Server::new(Box::new(Headless::default()));
    let mut reader_server = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, None)));
    let reply = call(&mut headless_server, "execute", json!({"command": sources::CHECK_LAND_PATTERN_DEVIATION, "params": params, "inspect": false}));
    assert_ne!(reply["isError"], true, "{reply}");
    let reply = body(&reply);
    assert_eq!(reply["footprint"]["id"], "resistor-0603");
    assert_eq!(reply["report"]["lands"].as_array().map(Vec::len), Some(2));
    assert_eq!(reply["largest_deviation_nm"], 171_135);
    assert_eq!(reply["within_tolerance"], true);
    assert_eq!(reply["saved"], false);

    let reader_reply =
        call(&mut reader_server, "execute", json!({"command": sources::CHECK_LAND_PATTERN_DEVIATION, "params": params, "inspect": false}));
    assert_ne!(reader_reply["isError"], true, "{reader_reply}");
    assert_eq!(body(&reader_reply), reply);

    // Live MCP adapter parity, preserving project state and revision.
    let mut live_session = Session::default();
    live_session.apply("project.new", &json!({})).unwrap();
    let before = live_session.inspect();
    let mut editor = OpenEditor(live_session);
    let live_reply = call_editor(
        &mut editor,
        &json!({
            "method": "engine.execute",
            "params": {"command": sources::CHECK_LAND_PATTERN_DEVIATION, "params": params, "inspect": false}
        }),
    )
    .unwrap();
    assert_eq!(live_reply, reply);
    assert_eq!(editor.0.inspect(), before);

    // Invalid parameters are refused cleanly over MCP.
    let bad = call(&mut reader_server, "execute", json!({"command": sources::CHECK_LAND_PATTERN_DEVIATION, "params": {"input": chip_input}}));
    assert_eq!(bad["isError"], true);
}

/// A footprint generated from a land pattern is the same unsaved item through headless,
/// read-only and live MCP, and checking it against its own input reports no deviation.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn land_pattern_footprint_generation_is_shared_by_headless_read_only_and_live_mcp() {
    use crate::live::{Editor, call_editor};
    use pcbcraft_engine::{Session, SessionScope, library::sources};

    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        fn refusal(&self, _: &str) -> Option<String> {
            None
        }
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        fn inspect(&self) -> Value {
            json!({})
        }
        fn run_window_command(&mut self, _: &str, _: &Value) -> Result<(), crate::Failure> {
            Err("not a window command".into())
        }
    }

    // Synthetic limits in the shape of a 3.9 mm SOIC-8; not a vendor data sheet.
    let input = json!({
        "family": "gull_wing",
        "density": "b",
        "lead_span": {"min_nm": 5_800_000, "max_nm": 6_200_000},
        "terminal_length": {"min_nm": 400_000, "max_nm": 1_270_000},
        "terminal_width": {"min_nm": 310_000, "max_nm": 510_000},
        "body_width": {"min_nm": 3_800_000, "max_nm": 4_000_000},
        "pitch_nm": 1_270_000,
        "pin_count": 8,
        "fabrication_tolerance_nm": 100_000,
        "placement_tolerance_nm": 50_000
    });
    let params = json!({
        "input": input,
        "footprint": {"id": "soic-8-generated", "name": "SOIC-8 generated", "body_length": {"min_nm": 4_800_000, "max_nm": 5_000_000}}
    });
    let execute = json!({"command": sources::GENERATE_LAND_PATTERN_FOOTPRINT, "params": params, "inspect": false});

    let mut headless_server = Server::new(Box::new(Headless::default()));
    let mut reader_server = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, None)));
    let reply = call(&mut headless_server, "execute", execute.clone());
    assert_ne!(reply["isError"], true, "{reply}");
    let reply = body(&reply);
    assert_eq!(reply["item"]["id"], "soic-8-generated");
    assert_eq!(reply["item"]["name"], "SOIC-8 generated");
    assert_eq!(reply["pattern"]["lands"].as_array().map(Vec::len), Some(8));
    assert_eq!(reply["saved"], false);
    let reader_reply = call(&mut reader_server, "execute", execute.clone());
    assert_ne!(reader_reply["isError"], true, "{reader_reply}");
    assert_eq!(body(&reader_reply), reply);

    // The returned item is a valid authoring envelope: the deviation check accepts it as is.
    let check = call(
        &mut reader_server,
        "execute",
        json!({"command": sources::CHECK_LAND_PATTERN_DEVIATION, "params": {"item": reply["item"], "input": params["input"], "tolerance_nm": 0}, "inspect": false}),
    );
    assert_ne!(check["isError"], true, "{check}");
    let check = body(&check);
    assert_eq!((check["largest_deviation_nm"].as_u64(), check["within_tolerance"].as_bool()), (Some(0), Some(true)));

    let mut live_session = Session::default();
    live_session.apply("project.new", &json!({})).unwrap();
    let before = live_session.inspect();
    let mut editor = OpenEditor(live_session);
    let live_reply = call_editor(&mut editor, &json!({"method": "engine.execute", "params": execute})).unwrap();
    assert_eq!(live_reply, reply);
    assert_eq!(editor.0.inspect(), before);

    // Presets list and generate identically on every route.
    let list = json!({"command": sources::LAND_PATTERN_PRESETS, "params": {}, "inspect": false});
    let preset = json!({"id": "chip-resistor-1608", "density": "b", "fabrication_tolerance_nm": 100_000, "placement_tolerance_nm": 50_000});
    let from_preset = json!({
        "command": sources::GENERATE_LAND_PATTERN_FOOTPRINT,
        "params": {"preset": preset, "footprint": {"id": "r-0603-preset", "name": "R 0603 preset"}},
        "inspect": false
    });
    for request in [&list, &from_preset] {
        let reply = call(&mut headless_server, "execute", request.clone());
        assert_ne!(reply["isError"], true, "{reply}");
        let reader_reply = call(&mut reader_server, "execute", request.clone());
        assert_ne!(reader_reply["isError"], true, "{reader_reply}");
        assert_eq!(body(&reader_reply), body(&reply));
        let live_reply = call_editor(&mut editor, &json!({"method": "engine.execute", "params": request})).unwrap();
        assert_eq!(live_reply, body(&reply));
    }
    assert_eq!(editor.0.inspect(), before);

    // A gull-wing request without its body length is refused.
    let mut missing = params.clone();
    missing["footprint"].as_object_mut().unwrap().remove("body_length");
    let bad = call(&mut reader_server, "execute", json!({"command": sources::GENERATE_LAND_PATTERN_FOOTPRINT, "params": missing}));
    assert_eq!(bad["isError"], true);
}

/// MCP `pcb.edit_outline_corners` supports contract discovery, dry-run preview and commit with
/// `inspect:false`, single-step undo, and atomic stale/geometry refusals.
#[test]
fn edit_outline_corners_mcp_supports_dry_run_commit_inspect_false_and_refusals() {
    let mut s = server();
    let described = body(&call(&mut s, "describe_command", json!({"command": pcbcraft_engine::EDIT_OUTLINE_CORNERS})));
    assert_eq!(described["id"], pcbcraft_engine::EDIT_OUTLINE_CORNERS);

    let created = body(&call(&mut s, "execute", json!({"command": "project.new", "params": {"create_board": true}})));
    let outline_layer =
        created["project"]["boards"][0]["layers"].as_array().unwrap().iter().find(|layer| layer["purpose"] == "outline").unwrap()["id"].clone();
    let added = body(&call(
        &mut s,
        "execute",
        json!({
            "command": pcbcraft_engine::ADD_DRAWING,
            "params": {
                "expected_revision": created["revision"],
                "layer": outline_layer,
                "points": [
                    {"x_nm": 0, "y_nm": 0},
                    {"x_nm": 20_000_000, "y_nm": 0},
                    {"x_nm": 20_000_000, "y_nm": 10_000_000},
                    {"x_nm": 0, "y_nm": 10_000_000}
                ],
                "closed": true
            }
        }),
    ));
    let rev = added["revision"].as_u64().unwrap();
    let drawing = added["project"]["boards"][0]["drawings"][0]["id"].clone();

    // Dry-run with inspect:false retains outline_corners and leaves revision unchanged.
    let preview = call(
        &mut s,
        "execute",
        json!({
            "command": pcbcraft_engine::EDIT_OUTLINE_CORNERS,
            "inspect": false,
            "params": {
                "expected_revision": rev,
                "drawing": drawing,
                "style": "chamfer",
                "size_nm": 2_000_000,
                "corners": [0],
                "dry_run": true
            }
        }),
    );
    assert_ne!(preview["isError"], true, "{preview}");
    let preview_body = body(&preview);
    assert_eq!(preview_body["revision"], rev);
    assert!(preview_body.get("project").is_none());
    assert_eq!(preview_body["outline_corners"]["dry_run"], true);
    assert_eq!(preview_body["outline_corners"]["corners"], json!([0]));
    assert_eq!(preview_body["outline_corners"]["after"].as_array().unwrap().len(), 5);

    // Refusals: stale revision and distance too long.
    let stale = call(
        &mut s,
        "execute",
        json!({
            "command": pcbcraft_engine::EDIT_OUTLINE_CORNERS,
            "params": {"expected_revision": rev + 5, "drawing": drawing, "style": "chamfer", "size_nm": 2_000_000}
        }),
    );
    assert_eq!(stale["isError"], true);
    assert_eq!(stale["structuredContent"]["error"]["code"], "stale_revision");

    let too_long = call(
        &mut s,
        "execute",
        json!({
            "command": pcbcraft_engine::EDIT_OUTLINE_CORNERS,
            "params": {"expected_revision": rev, "drawing": drawing, "style": "chamfer", "size_nm": 6_000_000}
        }),
    );
    assert_eq!(too_long["isError"], true);
    assert_eq!(too_long["structuredContent"]["error"]["code"], "invalid_params");
    assert_eq!(body(&call(&mut s, "inspect_project", json!({})))["revision"], rev);

    // Commit with inspect:false advances revision and returns outline_corners.
    let committed = call(
        &mut s,
        "execute",
        json!({
            "command": pcbcraft_engine::EDIT_OUTLINE_CORNERS,
            "inspect": false,
            "params": {
                "expected_revision": rev,
                "drawing": drawing,
                "style": "chamfer",
                "size_nm": 2_000_000,
                "corners": [0]
            }
        }),
    );
    assert_ne!(committed["isError"], true, "{committed}");
    let committed_body = body(&committed);
    assert_eq!(committed_body["revision"], rev + 1);
    assert_eq!(committed_body["outline_corners"]["dry_run"], false);
    assert_eq!(committed_body["outline_corners"]["after"].as_array().unwrap().len(), 5);

    // Undo restores the 4-vertex rectangle in one step.
    let undone = body(&call(&mut s, "execute", json!({"command": "edit.undo", "params": {}})));
    assert_eq!(undone["project"]["boards"][0]["drawings"][0]["points"].as_array().unwrap().len(), 4);

    // Same command supports style:"fillet" with dry_run, exact arcs, refusal, and undo.
    let rev_after_undo = undone["revision"].as_u64().unwrap();
    let fillet_preview = call(
        &mut s,
        "execute",
        json!({
            "command": pcbcraft_engine::EDIT_OUTLINE_CORNERS,
            "inspect": false,
            "params": {
                "expected_revision": rev_after_undo,
                "drawing": drawing,
                "style": "fillet",
                "size_nm": 2_000_000,
                "corners": [0],
                "dry_run": true
            }
        }),
    );
    assert_ne!(fillet_preview["isError"], true, "{fillet_preview}");
    let fp_body = body(&fillet_preview);
    assert_eq!(fp_body["revision"], rev_after_undo);
    assert_eq!(fp_body["outline_corners"]["style"], "fillet");
    assert_eq!(fp_body["outline_corners"]["arcs"].as_array().unwrap().len(), 1);
    assert_eq!(fp_body["outline_corners"]["arcs"][0]["edge"], 0);
    assert_eq!(fp_body["outline_corners"]["arcs"][0]["center"], json!({"x_nm": 2_000_000, "y_nm": 2_000_000}));
    assert_eq!(fp_body["outline_corners"]["arcs"][0]["direction"], "clockwise");

    let fillet_overlap = call(
        &mut s,
        "execute",
        json!({
            "command": pcbcraft_engine::EDIT_OUTLINE_CORNERS,
            "params": {"expected_revision": rev_after_undo, "drawing": drawing, "style": "fillet", "size_nm": 5_000_000}
        }),
    );
    assert_eq!(fillet_overlap["isError"], true);
    assert_eq!(fillet_overlap["structuredContent"]["error"]["code"], "invalid_params");

    let fillet_commit = call(
        &mut s,
        "execute",
        json!({
            "command": pcbcraft_engine::EDIT_OUTLINE_CORNERS,
            "inspect": false,
            "params": {
                "expected_revision": rev_after_undo,
                "drawing": drawing,
                "style": "fillet",
                "size_nm": 2_000_000
            }
        }),
    );
    assert_ne!(fillet_commit["isError"], true, "{fillet_commit}");
    let fc_body = body(&fillet_commit);
    assert_eq!(fc_body["revision"], rev_after_undo + 1);
    assert_eq!(fc_body["outline_corners"]["after"].as_array().unwrap().len(), 8);
    assert_eq!(fc_body["outline_corners"]["arcs"].as_array().unwrap().len(), 4);

    let inspected = body(&call(&mut s, "inspect_project", json!({})));
    assert_eq!(inspected["project"]["boards"][0]["drawings"][0]["arcs"].as_array().unwrap().len(), 4);

    let fillet_undone = body(&call(&mut s, "execute", json!({"command": "edit.undo", "params": {}})));
    assert_eq!(fillet_undone["project"]["boards"][0]["drawings"][0]["points"].as_array().unwrap().len(), 4);
    assert!(fillet_undone["project"]["boards"][0]["drawings"][0].get("arcs").and_then(|v| v.as_array()).is_none_or(|a| a.is_empty()));
}

/// `describe_commands` returns descriptors in the requested order with the same metadata as
/// `list_commands`, handles duplicates and missing/window IDs per entry without failing valid
/// entries, and matches `describe_command` for every entry.
#[test]
fn describe_commands_batches_headless_descriptors_errors_and_metadata() {
    use pcbcraft_engine::{kicad_import::IMPORT, library::check::CHECK};

    let mut s = server();
    let init = rpc(&mut s, "initialize", json!({"protocolVersion": crate::PROTOCOL_VERSION}));
    assert!(init["result"]["instructions"].as_str().unwrap().contains("describe_commands"), "{init}");
    let tool = tool_definitions().into_iter().find(|tool| tool["name"] == "describe_commands").unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    assert_eq!(tool["inputSchema"]["required"], json!(["commands"]));
    assert_eq!(tool["inputSchema"]["properties"]["commands"]["minItems"], 1);
    assert_eq!(tool["inputSchema"]["properties"]["commands"]["maxItems"], crate::MAX_DESCRIBE_COMMANDS);

    let listed = call(&mut s, "list_commands", json!({}));
    let mut expected_meta = listed["structuredContent"].clone();
    expected_meta.as_object_mut().unwrap().remove("commands");

    let ids = ["edit.redo", "project.new", IMPORT, CHECK, "edit.redo", "view.fit", "schematic.nothing", "", "schematic.nothing"];
    let batched = call(&mut s, "describe_commands", json!({"commands": ids}));
    assert_ne!(batched["isError"], true, "{batched}");
    let entries = body(&batched);
    assert_eq!(batched["structuredContent"]["commands"], entries);
    let about: Value = serde_json::from_str(batched["content"][1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(about, expected_meta);
    let mut structured_meta = batched["structuredContent"].clone();
    structured_meta.as_object_mut().unwrap().remove("commands");
    assert_eq!(structured_meta, expected_meta);

    let entries = entries.as_array().unwrap();
    assert_eq!(entries.len(), ids.len());
    for (id, entry) in ids.iter().zip(entries) {
        let single = call(&mut s, "describe_command", json!({"command": id}));
        if single["isError"] == true {
            assert_eq!(entry, &json!({"id": id, "error": single["structuredContent"]["error"]}), "id {id}");
        } else {
            assert_eq!(entry, &body(&single), "id {id}");
        }
    }
    assert_eq!(entries[5]["error"]["code"], "needs_live_editor");
    assert_eq!(entries[6]["error"]["code"], "unknown_command");
    assert_eq!(entries[7]["error"]["code"], "unknown_command");
    assert_eq!(entries[0], entries[4], "duplicates preserve the full descriptor in order");
    assert_eq!(entries[6], entries[8], "duplicate errors stay aligned in order");
}

/// `describe_commands` enforces its non-empty bounded string-array input at both JSON-RPC and
/// direct `call_tool` boundaries, fetches the catalog exactly once per call, and classifies
/// headless-only vs unknown IDs cleanly on a live backend without adding a session scope.
#[test]
fn describe_commands_validates_bounds_and_fetches_catalog_once() {
    use pcbcraft_engine::{kicad_import::IMPORT, library::check::CHECK};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct CountingLiveBackend {
        fetches: Arc<AtomicUsize>,
        fail: bool,
    }
    impl crate::Backend for CountingLiveBackend {
        fn call(&mut self, method: &str, _: Value) -> Result<Value, crate::Failure> {
            assert_eq!(method, "engine.commands");
            self.fetches.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                return Err(crate::Failure::new(pcbcraft_engine::error_codes::ErrorCode::NoReply, "lost connection"));
            }
            Ok(json!([
                {"id": "project.new", "title": "New Project", "summary": "Create a project.", "params": {"type": "object"}},
                {"id": "view.fit", "title": "Fit", "summary": "Fit the active view.", "params": {"type": "object"}, "scope": "window"},
            ]))
        }
        fn has_live_editor(&self) -> bool {
            true
        }
        fn describe(&self) -> String {
            "a counting live fixture".into()
        }
    }

    let fetches = Arc::new(AtomicUsize::new(0));
    let mut s = Server::new(Box::new(CountingLiveBackend { fetches: Arc::clone(&fetches), fail: false }));

    let too_many: Vec<&str> = vec!["project.new"; crate::MAX_DESCRIBE_COMMANDS + 1];
    for bad in [
        json!({}),
        json!({"commands": ["project.new"], "extra": true}),
        json!({"commands": "project.new"}),
        json!({"commands": Value::Null}),
        json!({"commands": []}),
        json!({"commands": ["project.new", 7]}),
        json!({"commands": [Value::Null]}),
        json!({"commands": too_many}),
    ] {
        let reply = rpc(&mut s, "tools/call", json!({"name": "describe_commands", "arguments": bad}));
        assert_eq!(reply["error"]["code"], -32602, "{bad} -> {reply}");
    }
    assert_eq!(fetches.load(Ordering::SeqCst), 0, "invalid arguments never fetch the catalog");

    let mut direct = CountingLiveBackend { fetches: Arc::clone(&fetches), fail: false };
    for bad in [json!({}), json!({"commands": []}), json!({"commands": [1]}), json!({"commands": too_many})] {
        let refused = crate::call_tool(&mut direct, "describe_commands", &bad, None);
        assert_eq!(refused["isError"], true, "{bad} -> {refused}");
        assert_eq!(refused["structuredContent"]["error"]["code"], "invalid_params", "{bad} -> {refused}");
    }
    assert_eq!(fetches.load(Ordering::SeqCst), 0, "direct call_tool validation runs before catalog fetch");

    let ids = ["view.fit", "project.new", "view.fit", IMPORT, CHECK, "view.no_such_command"];
    let batched = call(&mut s, "describe_commands", json!({"commands": ids}));
    assert_eq!(fetches.load(Ordering::SeqCst), 1, "catalog must be fetched exactly once per describe_commands call");
    assert_ne!(batched["isError"], true, "{batched}");
    let entries = body(&batched);
    assert_eq!(batched["structuredContent"]["commands"], entries);
    let about: Value = serde_json::from_str(batched["content"][1]["text"].as_str().unwrap()).unwrap();
    assert!(about.get("scope").is_none(), "unscoped live backend omits scope: {about}");
    assert!(batched["structuredContent"].get("scope").is_none());
    assert_eq!(about["command_api_version"], 1);
    assert!(about["catalog_revision"].as_str().is_some_and(|rev| rev.len() == 64), "{about}");

    let entries = entries.as_array().unwrap();
    assert_eq!(entries.len(), ids.len());
    assert_eq!(entries[0]["id"], "view.fit");
    assert_eq!(entries[1]["id"], "project.new");
    assert_eq!(entries[2], entries[0]);
    assert_eq!(entries[3]["id"], IMPORT);
    assert_eq!(entries[3]["error"]["code"], "unavailable");
    assert!(entries[3]["error"]["message"].as_str().unwrap().contains("headless"), "{entries:?}");
    assert_eq!(entries[4]["id"], CHECK);
    assert_eq!(entries[4]["error"]["code"], "unavailable");
    assert!(entries[4]["error"]["message"].as_str().unwrap().contains("Parts Library"), "{entries:?}");
    assert_eq!(entries[5]["id"], "view.no_such_command");
    assert_eq!(entries[5]["error"]["code"], "unknown_command");

    for (id, entry) in ids.iter().zip(entries) {
        let single = call(&mut s, "describe_command", json!({"command": id}));
        if single["isError"] == true {
            assert_eq!(entry, &json!({"id": id, "error": single["structuredContent"]["error"]}), "id {id}");
        } else {
            assert_eq!(entry, &body(&single), "id {id}");
        }
    }

    let at_limit: Vec<&str> = vec!["project.new"; crate::MAX_DESCRIBE_COMMANDS];
    let before_limit = fetches.load(Ordering::SeqCst);
    let max_ok = call(&mut s, "describe_commands", json!({"commands": at_limit}));
    assert_ne!(max_ok["isError"], true, "{max_ok}");
    assert_eq!(body(&max_ok).as_array().unwrap().len(), crate::MAX_DESCRIBE_COMMANDS);
    assert_eq!(fetches.load(Ordering::SeqCst), before_limit + 1);

    let mut failing = Server::new(Box::new(CountingLiveBackend { fetches: Arc::new(AtomicUsize::new(0)), fail: true }));
    let failed = call(&mut failing, "describe_commands", json!({"commands": ["project.new"]}));
    assert_eq!(failed["isError"], true);
    assert_eq!(failed["structuredContent"]["error"]["code"], "no_reply");
}

/// Read-only sessions mark refused commands with `"allowed": false` in `describe_commands`,
/// leave admitted commands unmarked, include host-offered `file.save`/`file.save_as`, and keep
/// exact parity with `describe_command` and `list_commands`.
#[test]
fn describe_commands_marks_read_only_refusals_and_matches_describe_command() {
    use pcbcraft_engine::{REFILL_ZONES, SessionScope, persistence::Encoding};

    let read = "project.export_netlist";
    for scope in [SessionScope::ReadOnly, SessionScope::Edit] {
        let mut editor = Session::default();
        editor.apply("project.new", &json!({"name": "Batch scope fixture"})).unwrap();
        let snapshot = editor.snapshot();
        let save = crate::Save::new(|project| {
            Ok(crate::SavedProject { snapshot: project, path: std::env::temp_dir().join("saved.pc"), encoding: Encoding::Zip })
        });
        let save_as = crate::SaveAs::new(|_, _, _| Ok(()));
        let mut s = Server::new(Box::new(Headless::with_scope(scope, snapshot).with_save(save).with_save_as(save_as)));
        let refused = scope == SessionScope::ReadOnly;

        let ids = [REFILL_ZONES, read, crate::SAVE, crate::SAVE_AS, "view.fit", "schematic.nothing", REFILL_ZONES];
        let batched = call(&mut s, "describe_commands", json!({"commands": ids}));
        assert_ne!(batched["isError"], true, "{batched}");
        assert_eq!(batched["structuredContent"]["scope"], scope.as_str());
        let about: Value = serde_json::from_str(batched["content"][1]["text"].as_str().unwrap()).unwrap();
        assert_eq!(about["scope"], scope.as_str());

        let listed = call(&mut s, "list_commands", json!({"detail": false}));
        assert_eq!(about["catalog_revision"], listed["structuredContent"]["catalog_revision"]);

        let entries = body(&batched);
        assert_eq!(batched["structuredContent"]["commands"], entries);
        let entries = entries.as_array().unwrap();
        assert_eq!(entries.len(), ids.len());
        assert_eq!(entries[0].get("allowed"), refused.then_some(&json!(false)));
        assert!(entries[1].get("allowed").is_none());
        assert_eq!(entries[2].get("allowed"), refused.then_some(&json!(false)));
        assert_eq!(entries[3].get("allowed"), refused.then_some(&json!(false)));
        assert_eq!(entries[4]["error"]["code"], "needs_live_editor");
        assert_eq!(entries[5]["error"]["code"], "unknown_command");
        assert_eq!(entries[6], entries[0]);

        for (id, entry) in ids.iter().zip(entries) {
            let single = call(&mut s, "describe_command", json!({"command": id}));
            if single["isError"] == true {
                assert_eq!(entry, &json!({"id": id, "error": single["structuredContent"]["error"]}), "scope {scope:?} id {id}");
            } else {
                assert_eq!(entry, &body(&single), "scope {scope:?} id {id}");
            }
        }
    }
}

#[test]
fn preview_pin_table_composed_number_and_guessed_columns_over_mcp() {
    let mut s = server();
    let initial = body(&call(&mut s, "execute", json!({"command":"project.new","params":{}})));
    let tsv = "Conn\tPin\tName\tBank\nA\t1\tGND\t0\nA\t2\tIO_1\t3\nB\t1\tGND\t0\n";

    let auto = call(&mut s, "execute", json!({"command": "library.preview_pin_table", "params": {"text": tsv, "has_header": true}}));
    assert_ne!(auto["isError"], true, "{auto}");
    let auto_body = body(&auto);
    assert_eq!(auto_body["mapping"]["unit"], Value::Null);
    assert_eq!(
        auto_body["guessed_columns"],
        json!({
            "number": {"column": 1, "header": "Pin"},
            "name": {"column": 2, "header": "Name"},
        })
    );

    let composed = call(
        &mut s,
        "execute",
        json!({
            "command": "library.preview_pin_table",
            "params": {
                "text": tsv,
                "has_header": true,
                "mapping": {"number": [0, 1], "number_separator": "-", "name": 2}
            }
        }),
    );
    assert_ne!(composed["isError"], true, "{composed}");
    let composed_body = body(&composed);
    assert_eq!(composed_body["can_accept"], true);
    assert_eq!(composed_body["findings"], json!([]));
    assert_eq!(composed_body["guessed_columns"], json!({}));
    assert_eq!(composed_body["mapping"]["number"], json!([0, 1]));
    assert_eq!(composed_body["mapping"]["number_separator"], "-");
    assert_eq!(composed_body["rows"][0]["number"], "A-1");
    assert_eq!(composed_body["rows"][2]["number"], "B-1");
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), initial);
}

/// Over MCP, `library.generate_symbol_from_pin_table` drafts a 256-pin, 4-unit table as 4 units of
/// 64 pins with the layout the Symbol Editor's Generate symbol uses, refuses a side over its
/// capacity naming the unit and side, answers a table with findings without a draft, and leaves
/// the project and its history unchanged.
#[test]
fn generate_symbol_from_pin_table_drafts_units_over_mcp() {
    use pcbcraft_engine::authoring::{
        Action, Item, Kind, Session as Editor,
        pin_table::{Delimiter, layout_units, preview},
    };
    let check_item = |reply: &Value, pins| {
        assert_eq!(reply["saved"], false);
        let item = Item::decode(&serde_json::to_vec(&reply["item"]).unwrap()).unwrap();
        let mut original = Item::new(Kind::Symbol).unwrap();
        original.id.clone_from(&item.id);
        let mut editor = Editor::new(original, false).unwrap();
        editor.execute(editor.revision(), Action::GenerateFromPinTable { pins }).unwrap();
        assert_eq!(item.native().unwrap(), editor.snapshot().native().unwrap());
    };
    let table = |units: usize, per_side: usize| {
        let mut csv = String::from("Number,Name,Type,Unit,Side\n");
        let mut number = 0;
        for unit in 1..=units {
            for side in ["left", "right", "top", "bottom"] {
                for _ in 0..per_side {
                    number += 1;
                    csv.push_str(&format!("{number},SIG_{number},input,bank-{unit},{side}\n"));
                }
            }
        }
        csv
    };
    let mut s = server();
    body(&call(&mut s, "execute", json!({"command":"project.new","params":{}})));
    let initial = body(&call(&mut s, "inspect_project", json!({})));
    let generate =
        |s: &mut Server, text: &str| call(s, "execute", json!({"command": "library.generate_symbol_from_pin_table", "params": {"text": text}}));

    let csv = table(4, 16);
    let drafted = generate(&mut s, &csv);
    assert_ne!(drafted["isError"], true, "{drafted}");
    let reply = body(&drafted);
    assert_eq!(reply["findings"], json!([]));
    assert_eq!(reply["unit_count"], 4);
    assert_eq!(reply["pin_count"], 256);
    let units = reply["draft"]["units"].as_array().unwrap();
    assert_eq!(units.len(), 4);
    assert!(units.iter().all(|unit| unit["pins"].as_array().map(Vec::len) == Some(64)), "{reply}");
    let pins = preview(&csv, Delimiter::Auto, true, None).into_import_plan(0).unwrap().pins;
    assert_eq!(reply["draft"]["units"], serde_json::to_value(layout_units(&pins).unwrap()).unwrap());

    check_item(&reply, pins);

    let crowded = generate(&mut s, &table(1, 32));
    assert_eq!(crowded["isError"], true, "{crowded}");
    let message = crowded["content"][0]["text"].as_str().unwrap();
    assert!(message.contains("Unit 'bank-1' has 32 pins on its bottom side"), "{message}");

    let findings = body(&generate(&mut s, "Number,Name,Type,Unit,Side\n1,VCC,power_in,main,top\n1,GND,power_in,main,bottom\n"));
    assert_eq!(findings["draft"], Value::Null);
    assert_eq!(findings["item"], Value::Null);
    assert!(findings["findings"].as_array().is_some_and(|rows| !rows.is_empty()), "{findings}");

    // Multi-unit table with composed pin numbers (A1, B1) preserves composed numbers and order.
    let composed_tsv = concat!(
        "Conn\tPin\tName\tType\tUnit\tSide\n",
        "A\t1\tCLK\tinput\tbank-a\tleft\n",
        "A\t2\tDATA\tinput\tbank-a\tleft\n",
        "B\t1\tTX\toutput\tbank-b\tright\n",
        "B\t2\tRX\tinput\tbank-b\tright\n",
    );
    let composed_params = json!({
        "text": composed_tsv,
        "has_header": true,
        "mapping": {"number": [0, 1], "name": 2, "electrical_type": 3, "unit": 4, "side": 5}
    });
    let composed_preview = body(&call(&mut s, "execute", json!({"command": "library.preview_pin_table", "params": composed_params})));
    assert_eq!(composed_preview["can_generate"], true, "{composed_preview}");
    let composed_draft = body(&call(&mut s, "execute", json!({"command": "library.generate_symbol_from_pin_table", "params": composed_params})));
    assert_eq!(composed_draft["findings"], json!([]));
    assert_eq!(composed_draft["guessed_columns"], json!({}));
    let mapping = serde_json::from_value(composed_params["mapping"].clone()).unwrap();
    let pins = preview(composed_tsv, Delimiter::Auto, true, Some(mapping)).into_import_plan(0).unwrap().pins;
    check_item(&composed_draft, pins);
    assert_eq!(composed_draft["draft"]["unit_order"], json!(["bank-a", "bank-b"]));
    let bank_a = composed_draft["draft"]["units"][0]["pins"].as_array().unwrap();
    let bank_b = composed_draft["draft"]["units"][1]["pins"].as_array().unwrap();
    assert_eq!(bank_a.iter().map(|pin| pin["number"].as_str().unwrap()).collect::<Vec<_>>(), ["A1", "A2"]);
    assert_eq!(bank_b.iter().map(|pin| pin["number"].as_str().unwrap()).collect::<Vec<_>>(), ["B1", "B2"]);
    assert!(bank_a[0]["at"]["y_nm"].as_i64().unwrap() < bank_a[1]["at"]["y_nm"].as_i64().unwrap());
    assert!(bank_b[0]["at"]["y_nm"].as_i64().unwrap() < bank_b[1]["at"]["y_nm"].as_i64().unwrap());

    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), initial);
}

/// The schematic-to-PCB guide is a Markdown resource that `initialize` points to. Every command
/// it names is in the engine catalog, so a renamed or removed command fails here. Its
/// `describe_commands` calls describe exactly those commands, each command once, and every reply
/// fits the tool output budget of clients that cannot open long results (#636).
#[test]
fn workflow_guide_names_catalog_commands_that_its_bounded_describe_calls_fetch() {
    let uri = "pcbcraft://guides/schematic-to-pcb";
    let mut s = server();
    let init = rpc(&mut s, "initialize", json!({"protocolVersion": crate::PROTOCOL_VERSION}));
    assert!(init["result"]["instructions"].as_str().unwrap().contains(uri), "{init}");
    let listed = rpc(&mut s, "resources/list", json!({}));
    let entry = listed["result"]["resources"].as_array().unwrap().iter().find(|r| r["uri"] == uri).cloned();
    assert_eq!(entry.map(|r| r["mimeType"].clone()), Some(json!("text/markdown")), "{listed}");

    let read = rpc(&mut s, "resources/read", json!({"uri": uri}));
    assert_eq!(read["result"]["contents"][0]["uri"], uri, "{read}");
    assert_eq!(read["result"]["contents"][0]["mimeType"], "text/markdown");
    let guide = read["result"]["contents"][0]["text"].as_str().unwrap();
    for topic in ["part", "wir", "footprint", "board", "rout", "check", "removal_safety", "confirm_removals", "exclude_changes"] {
        assert!(guide.to_lowercase().contains(topic), "guide covers {topic}: {guide}");
    }

    let is_command = |span: &&str| span.split_once('.').is_some_and(|(ns, name)| !ns.is_empty() && !name.is_empty() && !span.contains(' '));
    let named: Vec<&str> = guide.split('`').skip(1).step_by(2).filter(is_command).collect();
    assert!(named.len() >= 10, "{guide}");
    for id in &named {
        assert!(pcbcraft_engine::command(id).is_some(), "the guide names `{id}`, which the catalog lacks");
    }

    let calls: Vec<Value> =
        guide.lines().filter_map(|line| line.strip_prefix("describe_commands ")).map(|line| serde_json::from_str(line).unwrap()).collect();
    assert!(!calls.is_empty(), "{guide}");
    let mut fetched = Vec::new();
    for arguments in calls {
        let batch: Vec<String> = arguments["commands"].as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_owned()).collect();
        assert!(batch.len() <= crate::MAX_DESCRIBE_COMMANDS);
        let described = call(&mut s, "describe_commands", arguments);
        assert_ne!(described["isError"], true, "{described}");
        let chars: usize = described["content"].as_array().unwrap().iter().map(|part| part["text"].as_str().unwrap().chars().count()).sum();
        assert!(chars <= crate::COMPACT_LIST_BUDGET, "{batch:?} reply holds {chars} characters");
        for (id, entry) in batch.iter().zip(body(&described).as_array().unwrap()) {
            assert_eq!(entry["id"], id.as_str());
            assert!(entry.get("error").is_none() && entry["params"].is_object(), "{entry}");
        }
        fetched.extend(batch);
    }
    let mut unique: Vec<String> = named.iter().map(|id| (*id).to_owned()).collect();
    unique.sort_unstable();
    unique.dedup();
    fetched.sort_unstable();
    assert_eq!(fetched, unique, "the calls fetch exactly the commands the guide names, each once");
}

/// Headless MCP reports duplicate references on open (in initialize instructions and
/// inspect_project) and repairs them through `annotate.preview` (`options.reset_duplicates`)
/// plus `annotate.apply`.
#[test]
fn headless_mcp_reports_and_repairs_duplicate_references() {
    let mut base = Session::default();
    base.apply("project.new", &json!({})).unwrap();
    let sheet = base.project().unwrap().sheet_target().id();
    for (x_nm, reference) in [(0, "R1"), (2_000_000, "R5"), (6_000_000, "R6")] {
        let rev = base.revision();
        base.apply(PLACE_RESISTOR, &json!({"sheet":sheet,"x_nm":x_nm,"y_nm":0,"expected_revision":rev})).unwrap();
        let symbol = base.project().unwrap().symbols().last().unwrap().id();
        let rev = base.revision();
        base.apply(
            pcbcraft_engine::SET_SYMBOL_FIELDS,
            &json!({"sheet":sheet,"symbol":symbol,"reference":reference,"value":"1k","expected_revision":rev}),
        )
        .unwrap();
    }
    let mut docs = pcbcraft_engine::persistence::encode_documents(base.snapshot().unwrap()).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[pcbcraft_engine::persistence::ENTRY_POINT]).unwrap();
    let first_r5 = format!("component-{}", entry["components"][1]["id"].as_u64().unwrap());
    let second_r5 = format!("component-{}", entry["components"][2]["id"].as_u64().unwrap());
    entry["components"][2]["reference"] = json!("R5");
    docs.insert(pcbcraft_engine::persistence::ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    let loaded = pcbcraft_engine::persistence::decode_documents(&docs).unwrap();

    // A host capability and a project warning must neither mask nor imply one another.
    for (project, duplicate) in [(base.snapshot().unwrap(), false), (loaded.clone(), true)] {
        for compare in [false, true] {
            let mut host = Headless::with_scope(pcbcraft_engine::SessionScope::Edit, Some(project.clone()));
            if compare {
                host = host.with_read_copy(crate::ReadCopy::new(|_| panic!("discovery must not read a copy")));
            }
            let description = crate::Backend::describe(&host);
            assert_eq!(description.contains("file.compare_board"), compare);
            assert_eq!(description.contains("duplicate references"), duplicate);
            assert_eq!(description.contains("annotate.preview"), duplicate);
            assert_eq!(description.contains("annotate.apply"), duplicate);
            if compare && duplicate {
                assert!(description.find("file.compare_board").unwrap() < description.find("duplicate references").unwrap());
            }
        }
    }

    let mut server = Server::new(Box::new(Headless::with_scope(pcbcraft_engine::SessionScope::Edit, Some(loaded))));
    let init = rpc(&mut server, "initialize", json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}));
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains(&format!("duplicate references: R5 ({first_r5}, {second_r5})")), "{instructions}");
    assert!(instructions.contains("reset_duplicates"), "{instructions}");

    let inspected = body(&call(&mut server, "inspect_project", json!({})));
    assert_eq!(inspected["project"]["duplicate_references"], json!([{"reference":"R5","part_instances":[first_r5, second_r5]}]));

    let preview = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::annotation::PREVIEW,"params":{"options":{"reset_duplicates":true}},"inspect":false}),
    ));
    assert_eq!(preview["annotation_preview"]["errors"], json!([]));
    let token = preview["token"].as_str().unwrap().to_owned();
    let applied = call(&mut server, "execute", json!({"command":pcbcraft_engine::annotation::APPLY,"params":{"token":token}}));
    assert_ne!(applied["isError"], true, "{applied}");

    let after = body(&call(&mut server, "inspect_project", json!({})));
    assert!(after["project"].get("duplicate_references").is_none());
}

/// Round-trip through both headless and live MCP for a project opened with two placed R5s:
/// native save remains available, assembly and BOM exports refuse naming R5 before repair,
/// and succeed with distinct references afterward.
#[test]
fn assembly_export_refuses_duplicate_references_before_repair_and_succeeds_after_through_headless_and_live_mcp() {
    use crate::live::{Editor, call_editor};
    use pcbcraft_engine::{APPLY_UPDATE, ASSIGN_FOOTPRINT, EXPORT_ASSEMBLY, EXPORT_BOM, PLACE_ASSIGNED_FOOTPRINT, PREVIEW_UPDATE};
    struct OpenEditor(Session);
    impl Editor for OpenEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.0
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        fn window_commands(&self) -> Vec<Value> {
            vec![]
        }
        fn inspect(&self) -> Value {
            json!({})
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), crate::Failure> {
            Err("not a window operation".into())
        }
    }

    let mut base = Session::default();
    base.apply("project.new", &json!({"create_board":true})).unwrap();
    let sheet = base.project().unwrap().sheet_target().id();
    let definition = base.project().unwrap().footprint_catalog().into_iter().find(|definition| definition.id == "resistor-0402").unwrap();
    for (index, (reference, board_x)) in [("R5", 2_000_000_i64), ("R6", 8_000_000_i64)].into_iter().enumerate() {
        let rev = base.revision();
        base.apply(PLACE_RESISTOR, &json!({"sheet":sheet,"x_nm":index as i64 * 10_000_000,"y_nm":0,"expected_revision":rev})).unwrap();
        let symbol = base.project().unwrap().symbols().last().unwrap().id();
        let rev = base.revision();
        base.apply(
            pcbcraft_engine::SET_SYMBOL_FIELDS,
            &json!({"sheet":sheet,"symbol":symbol,"reference":reference,"value":"10k","expected_revision":rev}),
        )
        .unwrap();
        let component = base.project().unwrap().symbols().last().unwrap().component_id();
        let rev = base.revision();
        base.apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":rev}),
        )
        .unwrap();
        let preview = base.execute(PREVIEW_UPDATE, &json!({"expected_revision":base.revision()})).unwrap()["board_update_preview"].clone();
        base.apply(APPLY_UPDATE, &json!({"plan_token":preview["plan_token"],"expected_revision":base.revision()})).unwrap();
        let rev = base.revision();
        base.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":board_x,"y_nm":0,"expected_revision":rev})).unwrap();
    }
    let mut docs = pcbcraft_engine::persistence::encode_documents(base.snapshot().unwrap()).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[pcbcraft_engine::persistence::ENTRY_POINT]).unwrap();
    entry["components"][1]["reference"] = json!("R5");
    docs.insert(pcbcraft_engine::persistence::ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    let loaded = pcbcraft_engine::persistence::decode_documents(&docs).unwrap();

    // Native save still works before repair.
    let saved = pcbcraft_engine::persistence::encode_documents(loaded.clone()).unwrap();
    assert_eq!(pcbcraft_engine::persistence::decode_documents(&saved).unwrap().duplicate_references().len(), 1);

    let mut server = Server::new(Box::new(Headless::with_scope(pcbcraft_engine::SessionScope::Edit, Some(loaded.clone()))));
    let mut live_session = Session::default();
    live_session.open_snapshot(loaded);
    let mut editor = OpenEditor(live_session);

    // Before repair, both headless and live MCP refuse assembly and grouped BOM export naming R5.
    for (command, params) in [(EXPORT_ASSEMBLY, json!({})), (EXPORT_BOM, json!({"format":"csv","grouped":true}))] {
        let headless = call(&mut server, "execute", json!({"command":command,"params":params,"inspect":false}));
        assert_eq!(headless["isError"], true, "{headless}");
        assert!(headless.to_string().contains("R5"), "{headless}");
        let request = json!({"method":"engine.execute","params":{"command":command,"params":params,"inspect":false}});
        let live_err = call_editor(&mut editor, &request).unwrap_err();
        assert!(live_err.to_string().contains("R5"), "{live_err}");
    }

    // Repair via annotate.preview(reset_duplicates) + annotate.apply in both headless and live MCP.
    let preview = body(&call(
        &mut server,
        "execute",
        json!({"command":pcbcraft_engine::annotation::PREVIEW,"params":{"options":{"reset_duplicates":true}},"inspect":false}),
    ));
    assert_eq!(preview["annotation_preview"]["errors"], json!([]));
    let token = preview["token"].as_str().unwrap().to_owned();
    let applied = call(&mut server, "execute", json!({"command":pcbcraft_engine::annotation::APPLY,"params":{"token":token}}));
    assert_ne!(applied["isError"], true, "{applied}");

    let preview_req = json!({
        "method": "engine.execute",
        "params": {"command":pcbcraft_engine::annotation::PREVIEW,"params":{"options":{"reset_duplicates":true}},"inspect":false}
    });
    let live_preview = call_editor(&mut editor, &preview_req).unwrap();
    let live_token = live_preview["token"].as_str().unwrap().to_owned();
    let apply_req = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::annotation::APPLY,"params":{"token":live_token}}});
    call_editor(&mut editor, &apply_req).unwrap();

    // After repair, both headless and live MCP export identical files with distinct references.
    let headless_reply = call(&mut server, "execute", json!({"command":EXPORT_ASSEMBLY,"params":{},"inspect":false}));
    assert_ne!(headless_reply["isError"], true, "{headless_reply}");
    let headless_assembly = body(&headless_reply)["assembly"].clone();
    let live_assembly = call_editor(
        &mut editor,
        &json!({"method":"engine.execute","params":{"command":EXPORT_ASSEMBLY,"params":{},"inspect":false}}),
    )
    .unwrap()["assembly"]
        .clone();
    assert_eq!(live_assembly, headless_assembly);
    let grouped = headless_assembly["files"][1]["contents"].as_str().unwrap();
    let placement = headless_assembly["files"][2]["contents"].as_str().unwrap();
    assert!(!grouped.contains("R5,R5") && grouped.contains("\"R1,R5\""), "{grouped}");
    assert!(placement.contains("R1,10k,") && placement.contains("R5,10k,"), "{placement}");

    let bom_reply = call(&mut server, "execute", json!({"command":EXPORT_BOM,"params":{"format":"csv","grouped":true},"inspect":false}));
    assert_ne!(bom_reply["isError"], true, "{bom_reply}");
    let live_bom = call_editor(
        &mut editor,
        &json!({"method":"engine.execute","params":{"command":EXPORT_BOM,"params":{"format":"csv","grouped":true},"inspect":false}}),
    )
    .unwrap();
    assert_eq!(live_bom["file"], body(&bom_reply)["file"]);
}

/// A placement whose new model cannot be embedded succeeds, and the reply names the model and the
/// reason in its warnings, with inspection off as well as on.
#[test]
fn execute_warns_about_a_model_it_could_not_embed() {
    use pcbcraft_engine::library::{
        parts::{BOUND_PART_FORMAT, Reference},
        sources::{LOAD, part_digest},
    };
    let mut part: Value = serde_json::from_str(include_str!("../../../examples/native-parts/parts/resistor.json")).unwrap();
    part["format"] = json!(BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({"kind":"library","definition":{"library":"parts-demo","id":"resistor-body","revision":1},
        "alignment":{"rotation_mdeg":{"x":0,"y":0,"z":90000}}});
    let record = json!({"format":"pcbcraft-model/1","library":"parts-demo","id":"resistor-body","revision":1,"name":"resistor-body",
        "license":"CC0-1.0","source":{"kind":"original","reference":"pcbcraft","locator":"tests"},"redistribution":"not_allowed",
        "geometry":{"kind":"step","sha256":"ab".repeat(32),"size_bytes":10}});
    let record: pcbcraft_engine::library::parts::ModelRecord = serde_json::from_value(record).unwrap();
    let documents = json!({
        "library.json":include_str!("../../../examples/native-parts/library.json"),
        "symbols/resistor.json":include_str!("../../../examples/native-parts/symbols/resistor.json"),
        "footprints/resistor-0603.json":include_str!("../../../examples/native-parts/footprints/resistor-0603.json"),
        "categories/resistor.json":include_str!("../../../examples/native-parts/categories/resistor.json"),
        "manufacturer-parts/test-resistor.json":include_str!("../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json"),
        "parts/resistor.json":part.to_string(),
        "models/resistor-body.json":record.encode().unwrap(),
    });
    let mut probe = Session::default();
    probe.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let digest = part_digest(probe.libraries().resolve_part(&reference).unwrap());
    for inspect in [false, true] {
        let mut s = Server::new(Box::new(Headless::default()));
        let mut run = |command: &str, mut params: Value| {
            if command != "project.new" && command != LOAD {
                params["expected_revision"] = body(&call(&mut s, "inspect_project", json!({})))["revision"].clone();
            }
            let reply = call(&mut s, "execute", json!({"command":command,"params":params,"inspect":inspect}));
            assert_ne!(reply["isError"], true, "{reply}");
            reply
        };
        run("project.new", json!({"create_board":true}));
        run(LOAD, json!({"source":"demo","documents":documents}));
        run("project.set_model_storage", json!({"default":"embed"}));
        let placed = run(
            pcbcraft_engine::part_instances::PLACE_PART,
            json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
            "definition_digest":digest,"x_nm":0,"y_nm":0}),
        );
        let warnings = placed["structuredContent"]["warnings"].as_array().unwrap_or_else(|| panic!("no warnings: {placed}"));
        assert_eq!(warnings.len(), 1, "{placed}");
        assert_eq!(warnings[0]["code"], "model_not_embedded");
        assert_eq!(warnings[0]["model"], json!({"library":"parts-demo","id":"resistor-body","revision":1}));
        assert_eq!(warnings[0]["reason"], "redistribution: not_allowed");
    }
}

/// Snapshots of one routed board for headless `file.compare_board` tests: `before` has one net
/// routed with a 2 mm detour, `after` reroutes that net with a 5 mm detour (+6 mm total length),
/// and `with_arc` adds an arc track on top of `before`.
struct CompareBoardFixture {
    before: std::sync::Arc<pcbcraft_engine::Project>,
    after: std::sync::Arc<pcbcraft_engine::Project>,
    with_arc: std::sync::Arc<pcbcraft_engine::Project>,
    span_mm: f64,
}

fn routed_board_compare_fixture() -> CompareBoardFixture {
    use pcbcraft_engine::{
        ADD_TRACKS, APPLY_UPDATE, ASSIGN_FOOTPRINT, DELETE_TRACKS, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PREVIEW_UPDATE,
        board::{
            arc::SET_ARCS,
            setup::{LayerPurpose, Side},
        },
        schematic::Point,
    };
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let sheet = session.project().unwrap().sheet_target().id();
    let definition = session.project().unwrap().footprint_catalog().into_iter().find(|def| def.id == "resistor-0402").unwrap();
    let mut symbols = Vec::new();
    let mut components = Vec::new();
    for (index, board_x) in [(0_i64, 2_000_000_i64), (1, 8_000_000)] {
        let rev = session.revision();
        session.apply(PLACE_RESISTOR, &json!({"sheet": sheet, "x_nm": index * 25_400_000, "y_nm": 0, "expected_revision": rev})).unwrap();
        let placed = session.project().unwrap().symbols().last().unwrap();
        symbols.push(placed.id());
        components.push((placed.component_id(), board_x));
    }
    let rev = session.revision();
    session
        .apply(
            CONNECT_PINS,
            &json!({"from": {"symbol": symbols[0], "terminal": "1"}, "to": {"symbol": symbols[1], "terminal": "1"}, "expected_revision": rev}),
        )
        .unwrap();
    for (component, _) in &components {
        let rev = session.revision();
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({"component": component, "library": definition.library, "definition": definition.id,
                    "definition_revision": definition.revision, "mapping": {"1": "1", "2": "2"}, "expected_revision": rev}),
            )
            .unwrap();
    }
    let rev = session.revision();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "resolve_existing_footprints": true, "expected_revision": rev})).unwrap();
    let preview = session.execute(PREVIEW_UPDATE, &json!({"expected_revision": session.revision()})).unwrap()["board_update_preview"].clone();
    session.apply(APPLY_UPDATE, &json!({"plan_token": preview["plan_token"], "expected_revision": session.revision()})).unwrap();
    for (component, board_x) in &components {
        let rev = session.revision();
        session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component": component, "x_nm": board_x, "y_nm": 0, "expected_revision": rev})).unwrap();
    }
    let target = session.project().unwrap().board_target().unwrap();
    let front = session
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .layers()
        .iter()
        .find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front))
        .unwrap()
        .id;
    let line = session.project().unwrap().board_view(target).unwrap().ratsnest().unwrap().lines.remove(0);
    let (a, b) = (line.from.position, line.to.position);
    assert_eq!(a.y_nm, b.y_nm);
    let span_mm = (b.x_nm - a.x_nm).abs() as f64 / 1_000_000.0;
    let route = |session: &mut Session, offset_nm: i64| {
        let y = a.y_nm + offset_nm;
        let points = [a, Point { x_nm: a.x_nm, y_nm: y }, Point { x_nm: b.x_nm, y_nm: y }, b];
        let rev = session.revision();
        session.apply(ADD_TRACKS, &json!({"layer": front, "width_nm": 250_000, "points": points, "expected_revision": rev})).unwrap();
    };
    route(&mut session, 2_000_000);
    let before = session.snapshot().unwrap();
    let track_ids: Vec<_> = session.project().unwrap().board_view(target).unwrap().tracks().iter().map(|track| track.id).collect();
    let rev = session.revision();
    session.apply(DELETE_TRACKS, &json!({"tracks": track_ids, "expected_revision": rev})).unwrap();
    route(&mut session, 5_000_000);
    let after = session.snapshot().unwrap();

    session.open_snapshot(before.clone());
    let rev = session.revision();
    session
        .apply(
            SET_ARCS,
            &json!({"board": target.board, "expected_revision": rev, "arcs": [{
                "id": "00000000-0000-0000-0000-00000000a11c", "layer": front, "width_nm": 250_000,
                "center": {"x_nm": 0, "y_nm": 0}, "start": {"x_nm": 5_000_000, "y_nm": 0},
                "end": {"x_nm": 0, "y_nm": 5_000_000}, "direction": "clockwise"}]}),
        )
        .unwrap();
    let with_arc = session.snapshot().unwrap();
    CompareBoardFixture { before, after, with_arc, span_mm }
}

/// Headless `file.compare_board` exposes an opt-in `electrical` boolean parameter that reports no
/// electrical changes for an unchanged copy and reports the exact routed length change for one
/// rerouted net, without mutating either copy.
#[test]
fn compare_board_electrical_reports_unchanged_and_rerouted_net_through_headless_mcp() {
    use pcbcraft_engine::SessionScope;
    use std::sync::Arc;
    let CompareBoardFixture { before, after, span_mm, .. } = routed_board_compare_fixture();
    let earlier = std::env::temp_dir().join("compare-board-electrical-earlier");
    let target = before.board_target().unwrap();
    let expected_electrical = pcbcraft_engine::board::diff::electrical::compare(&before, &after, target).unwrap();
    assert_eq!(expected_electrical.changes.len(), 1);

    let make_server = |current: Arc<pcbcraft_engine::Project>| {
        let earlier_copy = Arc::clone(&before);
        let read = crate::ReadCopy::new(move |_| Ok(Arc::clone(&earlier_copy)));
        Server::new(Box::new(Headless::with_scope(SessionScope::Edit, Some(current)).with_read_copy(read)))
    };

    let mut unchanged = make_server(Arc::clone(&before));
    let described = body(&call(&mut unchanged, "describe_command", json!({"command": crate::COMPARE_BOARD})));
    assert_eq!(described["params"]["properties"]["electrical"]["type"], "boolean");
    assert_eq!(described["params"]["properties"]["electrical"]["default"], false);
    assert_eq!(described["params"]["required"], json!(["path"]));
    assert_eq!(described["params"]["additionalProperties"], false);

    let rev_before = body(&call(&mut unchanged, "inspect_project", json!({})))["revision"].clone();
    let same = call(&mut unchanged, "execute", json!({"command": crate::COMPARE_BOARD, "params": {"path": earlier, "electrical": true}}));
    assert_ne!(same["isError"], true, "{same}");
    let same_body = body(&same);
    assert_eq!(same_body["revision"], rev_before);
    assert_eq!(same_body["comparison"]["counts"], json!({"added": 0, "removed": 0, "changed": 0}));
    assert_eq!(same_body["electrical"]["changes"], json!([]));
    assert_eq!(same_body["electrical"]["unmatched"], json!([]));
    assert_eq!(same_body["electrical"]["physical_only"], json!([]));
    assert_eq!(body(&call(&mut unchanged, "inspect_project", json!({})))["revision"], rev_before);

    let mut rerouted = make_server(Arc::clone(&after));
    let rev_after = body(&call(&mut rerouted, "inspect_project", json!({})))["revision"].clone();
    let changed = call(&mut rerouted, "execute", json!({"command": crate::COMPARE_BOARD, "params": {"path": earlier, "electrical": true}}));
    assert_ne!(changed["isError"], true, "{changed}");
    let changed_body = body(&changed);
    assert_eq!(changed_body["revision"], rev_after);
    assert_eq!(changed_body["electrical"], serde_json::to_value(&expected_electrical).unwrap());
    let changes = changed_body["electrical"]["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{changed_body}");
    assert_eq!(changes[0]["before_length_mm"], json!(span_mm + 4.0));
    assert_eq!(changes[0]["after_length_mm"], json!(span_mm + 10.0));
    assert_eq!(changes[0]["length_delta_mm"], json!(6.0));
    assert_eq!(changes[0]["split_islands"], json!(0));
    assert_eq!(changes[0]["joined_islands"], json!(0));
    assert_eq!(changed_body["electrical"]["unmatched"], json!([]));
    assert_eq!(changed_body["electrical"]["physical_only"], json!([]));
    assert_eq!(body(&call(&mut rerouted, "inspect_project", json!({})))["revision"], rev_after);
}

/// Without `electrical` (or with `electrical: false`), `file.compare_board` returns the exact
/// byte-identical JSON payload produced on main.
#[test]
fn compare_board_default_output_is_byte_identical_without_electrical() {
    use pcbcraft_engine::{SessionScope, board::diff};
    use std::sync::Arc;
    let CompareBoardFixture { before, after, .. } = routed_board_compare_fixture();
    let earlier = std::env::temp_dir().join("compare-board-default-earlier");
    let target = before.board_target().unwrap();

    for current in [Arc::clone(&before), Arc::clone(&after)] {
        let earlier_copy = Arc::clone(&before);
        let read = crate::ReadCopy::new(move |_| Ok(Arc::clone(&earlier_copy)));
        let mut s = Server::new(Box::new(Headless::with_scope(SessionScope::Edit, Some(Arc::clone(&current))).with_read_copy(read)));
        let revision = body(&call(&mut s, "inspect_project", json!({})))["revision"].as_u64().unwrap();
        let expected_report = serde_json::to_value(diff::compare(&before, &current, target, diff::MAX_REPORTED_CHANGES).unwrap()).unwrap();
        let expected_text = json!({"path": earlier.display().to_string(), "revision": revision, "comparison": expected_report}).to_string();

        let default_reply = call(&mut s, "execute", json!({"command": crate::COMPARE_BOARD, "params": {"path": earlier}}));
        let false_reply = call(&mut s, "execute", json!({"command": crate::COMPARE_BOARD, "params": {"path": earlier, "electrical": false}}));
        assert_ne!(default_reply["isError"], true, "{default_reply}");
        assert_eq!(default_reply["content"][0]["text"].as_str().unwrap(), expected_text);
        assert_eq!(false_reply["content"][0]["text"].as_str().unwrap(), expected_text);
        assert_eq!(default_reply, false_reply);
        assert!(body(&default_reply).get("electrical").is_none());
    }
}

/// `file.compare_board` with `electrical` enforces read-only scope before reading, rejects
/// non-boolean `electrical` and unknown keys with `invalid_params`, maps unsupported arc geometry
/// to `unavailable` only when `electrical: true`, and stays refused without a host reader.
#[test]
fn compare_board_electrical_refusals_and_read_only_scope_are_enforced() {
    use pcbcraft_engine::SessionScope;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let CompareBoardFixture { before, with_arc, .. } = routed_board_compare_fixture();
    let earlier = std::env::temp_dir().join("compare-board-refusal-earlier");
    let reads = Arc::new(AtomicUsize::new(0));
    let make_server = |scope: SessionScope, current: Arc<pcbcraft_engine::Project>, earlier_copy: Arc<pcbcraft_engine::Project>| {
        let reads = Arc::clone(&reads);
        let read = crate::ReadCopy::new(move |_| {
            reads.fetch_add(1, Ordering::SeqCst);
            Ok(Arc::clone(&earlier_copy))
        });
        Server::new(Box::new(Headless::with_scope(scope, Some(current)).with_read_copy(read)))
    };

    let mut edit = make_server(SessionScope::Edit, Arc::clone(&before), Arc::clone(&before));
    for bad in [
        json!({"path": earlier, "electrical": "true"}),
        json!({"path": earlier, "electrical": 1}),
        json!({"path": earlier, "electrical": null}),
        json!({"path": earlier, "electrical": {}}),
        json!({"path": earlier, "electrical": true, "extra": 1}),
    ] {
        let refused = call(&mut edit, "execute", json!({"command": crate::COMPARE_BOARD, "params": bad}));
        assert_eq!(refused["structuredContent"]["error"]["code"], "invalid_params", "{refused}");
    }
    assert_eq!(reads.load(Ordering::SeqCst), 0, "invalid params must not read the copy");

    let mut read_only = make_server(SessionScope::ReadOnly, Arc::clone(&before), Arc::clone(&before));
    for params in [json!({"path": earlier, "electrical": true}), json!({"path": earlier, "electrical": "bad"})] {
        let refused = call(&mut read_only, "execute", json!({"command": crate::COMPARE_BOARD, "params": params}));
        assert_eq!(refused["structuredContent"]["error"]["code"], "out_of_scope", "{refused}");
    }
    assert_eq!(reads.load(Ordering::SeqCst), 0, "read-only sessions must not read the copy");

    for (current, earlier_copy) in [(Arc::clone(&with_arc), Arc::clone(&before)), (Arc::clone(&before), Arc::clone(&with_arc))] {
        let mut s = make_server(SessionScope::Edit, current, earlier_copy);
        let refused = call(&mut s, "execute", json!({"command": crate::COMPARE_BOARD, "params": {"path": earlier, "electrical": true}}));
        assert_eq!(refused["structuredContent"]["error"]["code"], "unavailable", "{refused}");
        assert!(refused.to_string().contains("arc"), "{refused}");
        let default_ok = call(&mut s, "execute", json!({"command": crate::COMPARE_BOARD, "params": {"path": earlier}}));
        assert_ne!(default_ok["isError"], true, "{default_ok}");
        assert!(body(&default_ok).get("electrical").is_none());
    }

    let mut plain = Server::new(Box::new(Headless::with_scope(SessionScope::Edit, Some(Arc::clone(&before)))));
    let no_reader = call(&mut plain, "execute", json!({"command": crate::COMPARE_BOARD, "params": {"path": earlier, "electrical": true}}));
    assert_eq!(no_reader["structuredContent"]["error"]["code"], "needs_live_editor", "{no_reader}");

    let design_reads = Arc::new(AtomicUsize::new(0));
    let design_reads_cb = Arc::clone(&design_reads);
    let design_copy = Arc::clone(&before);
    let design_read = crate::ReadCopy::new(|_| panic!("unexpected board read")).with_saved_design(None, move |_| {
        design_reads_cb.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::clone(&design_copy))
    });
    let mut design_server = Server::new(Box::new(Headless::with_scope(SessionScope::Edit, Some(Arc::clone(&before))).with_read_copy(design_read)));
    let design_desc = body(&call(&mut design_server, "describe_command", json!({"command": crate::COMPARE_DESIGN})));
    assert!(design_desc["params"]["properties"].get("electrical").is_none());
    let design_params = json!({"path": earlier, "electrical": true});
    let design_refused = call(&mut design_server, "execute", json!({"command": crate::COMPARE_DESIGN, "params": design_params}));
    assert_eq!(design_refused["structuredContent"]["error"]["code"], "invalid_params", "{design_refused}");
    assert_eq!(design_reads.load(Ordering::SeqCst), 0, "invalid design params must not read the copy");
}
