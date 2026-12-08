use super::*;
use crate::live_control::{WINDOW_CATALOG_BUILDS, live_catalog_revision};

/// Run several MCP tool calls through one bridge, as one client session does, while the real
/// editor handles their frames. Returns each call's result.
fn tools(harness: &mut Harness<'_, PcbApp>, connection: (u16, &str), calls: Vec<(&'static str, Value)>) -> Vec<Value> {
    thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let mut server = Server::new(Box::new(Remote::new(connection.0, connection.1).unwrap()));
            let initialize =
                server.handle(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": PROTOCOL_VERSION}})).unwrap();
            assert_eq!(initialize["result"]["protocolVersion"], PROTOCOL_VERSION);
            calls
                .into_iter()
                .enumerate()
                .map(|(id, (name, arguments))| {
                    let request = json!({"jsonrpc": "2.0", "id": id + 2, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
                    server.handle(request).unwrap()["result"].clone()
                })
                .collect::<Vec<_>>()
        });
        let deadline = Instant::now() + Duration::from_secs(12);
        while !worker.is_finished() && Instant::now() < deadline {
            harness.step();
            thread::sleep(Duration::from_millis(2));
        }
        assert!(worker.is_finished(), "MCP calls timed out");
        worker.join().unwrap()
    })
}

/// How often this test's editor thread has described its window commands, which every editor
/// catalog build (a whole discovery or the one-time revision) does.
fn builds() -> usize {
    WINDOW_CATALOG_BUILDS.with(std::cell::Cell::get)
}

/// One live bridge discovers the editor's catalog once; repeated `list_commands`,
/// `describe_command` and `describe_commands` calls revalidate it by revision and answer from the
/// bridge's cache without the editor rebuilding its catalog, with the same answers a fresh
/// connection gives. A current `if_none_match` answers `unchanged`; a stale one the full or
/// compact list.
#[test]
fn live_bridge_reuses_the_catalog_while_its_revision_is_current() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());

    let fresh_compact = tool(&mut h, connection, "list_commands", json!({"detail": false}));
    let fresh_full = tool(&mut h, connection, "list_commands", json!({}));
    let fresh_describe = tool(&mut h, connection, "describe_command", json!({"command": "view.fit"}));
    let revision = fresh_compact["structuredContent"]["catalog_revision"].as_str().unwrap().to_owned();
    assert_eq!(fresh_full["structuredContent"]["catalog_revision"], revision);
    assert!(fresh_compact["structuredContent"].get("scope").is_none(), "live editor is unscoped");

    // The editor computes its revision with one catalog build the first time any test in this
    // process asks for it, and never again; warm it so the count below is the same either way.
    let warm = builds();
    assert_eq!(live_catalog_revision(), revision, "the editor's own revision is the one discovery reports");
    let warmed = builds();
    assert!(warmed - warm <= 1, "the editor's revision costs at most one catalog build per process");
    assert_eq!(live_catalog_revision(), revision);
    assert_eq!(builds(), warmed, "the editor's revision is computed once");

    let start = builds();
    let replies = tools(
        &mut h,
        connection,
        vec![
            ("list_commands", json!({"detail": false})),
            ("list_commands", json!({"detail": false})),
            ("describe_command", json!({"command": "view.fit"})),
            ("describe_commands", json!({"commands": ["view.fit", "edit.undo", "view.no_such_command"]})),
            ("list_commands", json!({"if_none_match": revision})),
            ("list_commands", json!({"if_none_match": "stale"})),
            ("list_commands", json!({"if_none_match": "stale", "detail": false})),
            ("describe_command", json!({"command": "view.fit"})),
        ],
    );
    assert_eq!(builds() - start, 1, "one bridge's 8 calls cost the editor exactly one catalog build, its first whole discovery");

    assert_eq!(replies[0], fresh_compact);
    assert_eq!(replies[1], fresh_compact);
    assert_eq!(replies[2], fresh_describe);
    let entries = payload(replies[3].clone());
    assert_eq!(entries[0], payload(fresh_describe.clone()));
    assert_eq!(entries[1]["id"], "edit.undo");
    assert_eq!(entries[2]["error"]["code"], "unknown_command");
    assert_eq!(replies[3]["structuredContent"]["catalog_revision"], revision);
    let expected = json!({"unchanged": true, "catalog_revision": revision});
    assert_eq!(replies[4], json!({"content": [{"type": "text", "text": expected.to_string()}], "structuredContent": expected}));
    assert_eq!(replies[5], fresh_full);
    assert_eq!(replies[6], fresh_compact);
    assert_eq!(replies[7], fresh_describe);

    // A new bridge holds no cache, so it discovers the catalog, then still answers `unchanged`.
    let start = builds();
    let fresh_unchanged = tool(&mut h, connection, "list_commands", json!({"if_none_match": revision}));
    assert_eq!(fresh_unchanged, replies[4]);
    assert_eq!(builds() - start, 1);
}
