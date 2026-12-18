use super::*;
use pcbcraft_engine::{SET_SYMBOL_FIELDS, kicad_import::IMPORT, library::check::CHECK};

/// Live-editor `describe_commands` fetches the editor's engine, window and UI descriptors in one
/// batch, preserves requested order and duplicates, reports headless-only and unknown IDs per
/// entry without failing valid IDs, omits headless scope, matches `describe_command` on every
/// entry, and exposes the same catalog metadata as `list_commands`.
#[test]
fn live_describe_commands_matches_describe_command_and_reports_per_entry_refusals() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());

    let listed = tool(&mut h, connection, "list_commands", json!({"detail": false}));
    let mut expected_meta = listed["structuredContent"].clone();
    expected_meta.as_object_mut().unwrap().remove("commands");
    // A continuation belongs to this list, not to the shared catalog metadata.
    expected_meta.as_object_mut().unwrap().remove("next_cursor");
    assert_eq!(expected_meta.to_string(), listed["content"][1]["text"]);
    assert!(expected_meta.get("scope").is_none(), "live editor is unscoped: {expected_meta}");

    let ids = [SET_SYMBOL_FIELDS, "view.fit", "ui.handles", "view.fit", IMPORT, CHECK, "view.no_such_command", "schematic.nothing"];
    let batched = tool(&mut h, connection, "describe_commands", json!({"commands": ids}));
    assert_ne!(batched["isError"], true, "{batched}");

    let entries = payload(batched.clone());
    assert_eq!(batched["structuredContent"]["commands"], entries);
    let about: Value = serde_json::from_str(batched["content"][1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(about, expected_meta);
    let mut structured_meta = batched["structuredContent"].clone();
    structured_meta.as_object_mut().unwrap().remove("commands");
    assert_eq!(structured_meta, expected_meta);

    let entries = entries.as_array().unwrap();
    assert_eq!(entries.len(), ids.len());
    for (id, entry) in ids.iter().zip(entries) {
        let single = tool(&mut h, connection, "describe_command", json!({"command": id}));
        if single["isError"] == true {
            assert_eq!(entry, &json!({"id": id, "error": single["structuredContent"]["error"]}), "id {id}");
        } else {
            let expected = payload(single);
            assert_eq!(entry, &expected, "id {id}");
            assert!(entry.get("allowed").is_none(), "live editor does not mark allowed: {entry}");
        }
    }

    assert_eq!(entries[0]["id"], SET_SYMBOL_FIELDS);
    assert_eq!(entries[1]["id"], "view.fit");
    assert_eq!(entries[2]["id"], "ui.handles");
    assert_eq!(entries[3], entries[1], "duplicate live window descriptor preserved in order");
    assert_eq!(entries[4]["error"]["code"], "unavailable");
    assert!(entries[4]["error"]["message"].as_str().unwrap().contains("headless"), "{entries:?}");
    assert_eq!(entries[5]["error"]["code"], "unavailable");
    assert!(entries[5]["error"]["message"].as_str().unwrap().contains("Parts Library"), "{entries:?}");
    assert_eq!(entries[6]["error"]["code"], "unknown_command");
    assert_eq!(entries[7]["error"]["code"], "unknown_command");

    // Verify live server initialize instructions and JSON-RPC validation bounds on the live server.
    let mut server = Server::new(Box::new(Remote::new(connection.0, connection.1).unwrap()));
    let init = server.handle(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": PROTOCOL_VERSION}})).unwrap();
    assert!(init["result"]["instructions"].as_str().unwrap().contains("describe_commands"), "{init}");
    for bad in [json!({"commands": []}), json!({"commands": vec!["view.fit"; pcbcraft_mcp::MAX_DESCRIBE_COMMANDS + 1]})] {
        let reply = server
            .handle(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "describe_commands", "arguments": bad}}))
            .unwrap();
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
}
