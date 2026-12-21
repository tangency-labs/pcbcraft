//! Exercise paged inspection through the JSON-RPC interface with command-generated projects.
// Fixture helpers outside `#[test]` functions unwrap expected test data as assertions.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use pcbcraft_engine::{DRAW_WIRE, PLACE_SYMBOL, Session};
#[cfg(not(target_arch = "wasm32"))]
use pcbcraft_mcp::{
    Backend, Failure,
    live::{Editor, call_editor},
};
use pcbcraft_mcp::{Headless, Server};
use serde_json::{Value, json};

/// Create a fresh synthetic drawing with eight terminal objects per placed header.
fn fixture(headers: i64) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Paged inspection"})).unwrap();
    for index in 0..headers {
        session
            .apply(
                PLACE_SYMBOL,
                &json!({
                    "definition":"header-8", "x_nm":index % 50 * 12_700_000, "y_nm":index / 50 * 12_700_000,
                    "connect_pins":false, "expected_revision":session.revision(),
                }),
            )
            .unwrap();
    }
    session
}

/// Call the MCP tool and measure the entire serialized response, including JSON string escaping.
fn inspect(server: &mut Server, args: Value) -> Value {
    inspect_tool(server, "inspect_project_page", args)
}

/// Use the named inspection tool and enforce the bound on its complete wire reply.
fn inspect_reply(server: &mut Server, name: &str, args: Value) -> Value {
    let line = server
        .handle_line(
            &json!({
                "jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{"name":name, "arguments":args},
            })
            .to_string(),
        )
        .unwrap();
    assert!(line.len() + 1 < 1 << 20, "inspection reply has {} bytes before the delimiter", line.len());
    serde_json::from_str::<Value>(&line).unwrap()
}

/// Use the named inspection tool and return its JSON-RPC result payload.
fn inspect_tool(server: &mut Server, name: &str, args: Value) -> Value {
    inspect_reply(server, name, args)["result"].clone()
}

/// Arguments that fail MCP tool schema validation are rejected as JSON-RPC -32602 errors.
fn assert_protocol_invalid_params(server: &mut Server, name: &str, args: Value) {
    let reply = inspect_reply(server, name, args);
    assert_eq!(reply["error"]["code"], -32602, "{reply}");
    assert!(reply.get("result").is_none(), "{reply}");
}

/// Parse a successful tool payload; a tool refusal never counts as an empty page.
fn body(result: &Value) -> Value {
    assert_ne!(result["isError"], true, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

/// The wire result carries a stable code for argument, size and stale-revision refusals.
fn assert_error(result: &Value, code: &str) {
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(result["structuredContent"]["error"]["code"], code);
}

/// Four complete pages exhaust the synthetic project without a duplicate or oversized reply.
#[test]
fn twenty_thousand_terminals_fit_four_mcp_replies() {
    let mut fixture = fixture(2500);
    fixture
        .apply(
            DRAW_WIRE,
            &json!({
                "from":{"x_nm":-12_700_000,"y_nm":0}, "to":{"x_nm":-25_400_000,"y_nm":0}, "bends":[],
                "expected_revision":fixture.revision(),
            }),
        )
        .unwrap();
    let snapshot = fixture.snapshot().unwrap();
    let project = snapshot.id();
    let mut server = Server::new(Box::new(Headless::with_project(snapshot.clone())));
    let mut args = json!({"kind":"terminal", "page_size":5000});
    let mut actual = Vec::new();
    for index in 0..4 {
        let page = body(&inspect(&mut server, args.clone()));
        assert_eq!(page["project"], json!(project));
        assert_eq!(page["kind"], "terminal");
        assert_eq!(page["can_undo"], false);
        assert_eq!(page["can_redo"], false);
        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), 5000, "page {index}");
        actual.extend(items.iter().cloned());
        assert_eq!(page["next_cursor"].is_null(), index == 3);
        args["cursor"] = page["next_cursor"].clone();
    }
    let expected: Vec<_> = snapshot
        .symbols()
        .iter()
        .flat_map(|symbol| {
            symbol.terminals().into_iter().map(|terminal| json!({"sheet":snapshot.sheet_target().id(), "endpoint":terminal.inspect()}))
        })
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(actual.iter().map(Value::to_string).collect::<BTreeSet<_>>().len(), 20_000);

    let mut oracle = Session::default();
    oracle.open_snapshot(snapshot);
    let expected = oracle.inspect();
    // Existing inspect_project and pcbcraft://project keep their prior behavior (no 1 MiB narrowing).
    let full_tool = server.handle(json!({"id":2,"method":"tools/call","params":{"name":"inspect_project","arguments":{}}})).unwrap();
    assert_eq!(body(&full_tool["result"]), expected);
    let resource = server.handle(json!({"id":3,"method":"resources/read","params":{"uri":"pcbcraft://project"}})).unwrap();
    let resource_value: Value = serde_json::from_str(resource["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(resource_value, expected);

    let mut summary = Vec::new();
    let mut args = json!({"kind":"summary"});
    let limit = expected.to_string().len().div_ceil(256 << 10);
    assert!(limit > 1);
    for index in 0..limit {
        let page = body(&inspect(&mut server, args.clone()));
        let hex = page["chunk_hex"].as_str().unwrap();
        assert_eq!(hex.len() % 2, 0);
        summary.extend((0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()));
        assert_eq!(page["next_cursor"].is_null(), index + 1 == limit);
        if index == 0 {
            let mut changed = page["next_cursor"].clone();
            let first_byte = changed["summary_sha256"][0].as_u64().unwrap();
            changed["summary_sha256"][0] = json!(first_byte ^ 1);
            assert_error(&inspect(&mut server, json!({"kind":"summary","cursor":changed})), "invalid_params");
        }
        args["cursor"] = page["next_cursor"].clone();
    }
    let recovered = serde_json::from_slice::<Value>(&summary).unwrap();
    assert!(recovered["project"]["schematic"]["wires"][0]["id"].as_str().is_some_and(|id| !id.is_empty()));
    assert_eq!(recovered, expected);
}

/// MCP accepts an omitted first-page cursor but rejects explicit null before dispatch.
#[test]
fn inspect_project_page_requires_omitting_the_first_page_cursor() -> Result<(), &'static str> {
    let snapshot = fixture(1).snapshot().ok_or("expected a fixture project")?;
    let mut server = Server::new(Box::new(Headless::with_project(snapshot)));
    let first = body(&inspect(&mut server, json!({"kind":"terminal","page_size":1})));
    assert_eq!(first["items"].as_array().map(Vec::len), Some(1));
    assert!(first["next_cursor"].is_object());
    assert_protocol_invalid_params(&mut server, "inspect_project_page", json!({"kind":"terminal","page_size":1,"cursor":null}));
    Ok(())
}

/// Invalid bounds, a mismatched filter or an outdated cursor cannot change the project.
#[test]
fn inspection_filters_and_rejects_invalid_or_stale_continuations() {
    let fixture = fixture(1);
    let snapshot = fixture.snapshot().unwrap();
    let mut server = Server::new(Box::new(Headless::with_project(snapshot.clone())));
    let before = body(&inspect_tool(&mut server, "inspect_project", json!({})));
    assert_protocol_invalid_params(&mut server, "inspect_project_page", json!({}));
    assert_protocol_invalid_params(&mut server, "inspect_project", json!({"kind":"terminal"}));
    assert_protocol_invalid_params(&mut server, "inspect_project_page", json!({"page_size":1}));
    assert_eq!(body(&inspect(&mut server, json!({"kind":"track"})))["items"], json!([]));
    assert_eq!(body(&inspect(&mut server, json!({"kind":"via"})))["items"], json!([]));
    let first = body(&inspect(&mut server, json!({"kind":"terminal","page_size":1})));
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(first["revision"], before["revision"]);
    let cursor = &first["next_cursor"];
    let last = body(&inspect(&mut server, json!({"kind":"terminal","page_size":5000,"cursor":cursor})));
    assert_eq!(last["items"].as_array().unwrap().len(), 7);
    assert!(last["next_cursor"].is_null());
    for args in [
        json!({"kind":"unknown"}),
        json!({"kind":"terminal","page_size":0}),
        json!({"kind":"terminal","page_size":5001}),
        json!({"kind":"terminal","cursor":{}}),
        json!({"kind":"track","cursor":cursor}),
        json!({"kind":"summary","page_size":1}),
    ] {
        assert_error(&inspect(&mut server, args), "invalid_params");
    }
    let mut past_end = cursor.clone();
    past_end["offset"] = json!(8);
    assert_error(&inspect(&mut server, json!({"kind":"terminal","cursor":past_end})), "invalid_params");
    assert_eq!(body(&inspect_tool(&mut server, "inspect_project", json!({}))), before);
    server
        .backend()
        .call(
            "engine.execute",
            json!({
                "command":PLACE_SYMBOL, "params":{"definition":"header-8","x_nm":0,"y_nm":12_700_000,"expected_revision":before["revision"]},
                "inspect":false,
            }),
        )
        .unwrap();
    assert_error(&inspect(&mut server, json!({"kind":"terminal","cursor":cursor})), "stale_revision");
    let mut reopened = Session::default();
    reopened.open_snapshot(snapshot.clone());
    assert_eq!(json!(reopened.revision()), first["revision"]);
    let foreign = reopened.inspect_page(&json!({"kind":"terminal","cursor":cursor})).unwrap_err();
    assert!(foreign.to_string().contains("different project opening"));
    let own = reopened.inspect_page(&json!({"kind":"terminal","page_size":1})).unwrap();
    reopened.open_snapshot(snapshot);
    let old = reopened.inspect_page(&json!({"kind":"terminal","cursor":own["next_cursor"]})).unwrap_err();
    assert!(old.to_string().contains("different project opening"));
    let mut closed = Server::new(Box::new(Headless::default()));
    assert_error(&inspect(&mut closed, json!({"kind":"terminal"})), "unavailable");
    reopened.close_project();
    let after_close = reopened.inspect_page(&json!({"kind":"terminal"})).unwrap_err();
    assert!(matches!(after_close, pcbcraft_engine::CommandError::Unavailable(_)), "{after_close}");
}

/// Paged reads and continuation use the same snapshot across live and headless dispatchers.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn paged_inspection_live_and_headless_parity() {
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
        fn run_window_command(&mut self, _: &str, _: &Value) -> Result<(), Failure> {
            Err("not a window command".into())
        }
    }

    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let inspected = setup.inspect();
    let board = &inspected["project"]["boards"][0];
    let copper = board["layers"].as_array().unwrap().iter().find(|layer| layer["purpose"] == "copper").unwrap()["id"].clone();
    setup
        .apply(
            pcbcraft_engine::ADD_TRACKS,
            &json!({"layer":copper,"points":[{"x_nm":0,"y_nm":0},{"x_nm":9_000_000,"y_nm":0}],"expected_revision":setup.revision()}),
        )
        .unwrap();
    setup.apply(pcbcraft_engine::ADD_VIA, &json!({"at":{"x_nm":9_000_000,"y_nm":0},"expected_revision":setup.revision()})).unwrap();
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live_session = Session::default();
    live_session.open_snapshot(snapshot);
    let mut live = OpenEditor(live_session);

    let before = headless.call("project.inspect", json!({})).unwrap();
    assert_eq!(before, call_editor(&mut live, &json!({"method":"project.inspect","params":{}})).unwrap());

    let args = json!({"kind":"terminal","page_size":1});
    let mut headless_first = headless.call("project.inspect_page", args.clone()).unwrap();
    let mut live_first = call_editor(&mut live, &json!({"method":"project.inspect_page","params":args})).unwrap();
    let headless_cursor = headless_first["next_cursor"].take();
    let live_cursor = live_first["next_cursor"].take();
    assert_eq!(headless_first, live_first);
    assert_ne!(headless_cursor, live_cursor);

    let headless_second = headless.call("project.inspect_page", json!({"kind":"terminal","page_size":1,"cursor":headless_cursor})).unwrap();
    let live_second =
        call_editor(&mut live, &json!({"method":"project.inspect_page","params":{"kind":"terminal","page_size":1,"cursor":live_cursor}})).unwrap();
    assert_eq!(headless_second, live_second);
    assert_ne!(headless_first["items"], headless_second["items"]);
    assert!(headless_second["next_cursor"].is_null());

    let headless_tracks = headless.call("project.inspect_page", json!({"kind":"track"})).unwrap();
    let live_tracks = call_editor(&mut live, &json!({"method":"project.inspect_page","params":{"kind":"track"}})).unwrap();
    assert_eq!(headless_tracks, live_tracks);
    assert_eq!(headless_tracks["board"], board["id"]);
    assert_eq!(headless_tracks["items"], before["project"]["boards"][0]["tracks"]);

    let headless_vias = headless.call("project.inspect_page", json!({"kind":"via"})).unwrap();
    let live_vias = call_editor(&mut live, &json!({"method":"project.inspect_page","params":{"kind":"via"}})).unwrap();
    assert_eq!(headless_vias, live_vias);
    assert_eq!(headless_vias["board"], board["id"]);
    assert_eq!(headless_vias["items"], before["project"]["boards"][0]["vias"]);
    let via = &headless_vias["items"][0];
    assert_eq!(via["assignment_mode"], "automatic");
    assert_eq!(via["net_state"], "automatic");
    assert!(via["net"].is_null() && via["net_id"].is_null());
    assert_eq!(via["net_status"], "none");
    assert_eq!(via["connected_to_pad"], false);
    assert!(via.get("protection").is_some() && via.get("effective_protection").is_some());

    assert_eq!(before, headless.call("project.inspect", json!({})).unwrap());
}
