//! `list_commands` revalidation by `if_none_match` and the live bridge's catalog cache.

use super::{Headless, Server, Value, body, call, json, rpc, server};
use pcbcraft_engine::{SessionScope, command_api::catalog_revision};

/// A current `if_none_match` answers only `unchanged` with the revision (and the session scope)
/// whatever `detail` and `allowed_only` say, unless a non-empty `filter` asks for a search, which
/// always answers its hits; any other string answers exactly the full or compact list the same
/// call without `if_none_match` gives. The argument is typed, and neither the tool list nor the
/// catalog gains anything.
#[test]
fn list_commands_if_none_match_answers_unchanged_only_for_the_current_revision() {
    let mut revisions = Vec::new();
    for scope in [SessionScope::ReadOnly, SessionScope::Edit] {
        let mut s = Server::new(Box::new(Headless::with_scope(scope, None)));
        let full = call(&mut s, "list_commands", json!({}));
        let compact = call(&mut s, "list_commands", json!({"detail": false}));
        let filtered = call(&mut s, "list_commands", json!({"detail": false, "filter": "view", "allowed_only": true}));
        let revision = full["structuredContent"]["catalog_revision"].as_str().unwrap().to_owned();
        assert_eq!(compact["structuredContent"]["catalog_revision"], revision);

        let expected = json!({"unchanged": true, "catalog_revision": revision, "scope": scope.as_str()});
        for args in [
            json!({"if_none_match": revision}),
            json!({"if_none_match": revision, "detail": false, "allowed_only": true}),
            json!({"if_none_match": revision, "filter": "  "}),
        ] {
            let same = call(&mut s, "list_commands", args);
            assert_eq!(same, json!({"content": [{"type": "text", "text": expected.to_string()}], "structuredContent": expected}));
        }
        // A search is never revalidated by the catalog revision alone: the ranking and synonyms
        // can change while the descriptors, and so the revision, stay the same.
        let args = json!({"if_none_match": revision, "detail": false, "filter": "view", "allowed_only": true});
        assert_eq!(call(&mut s, "list_commands", args), filtered);
        let airwire = call(&mut s, "list_commands", json!({"filter": "airwire"}));
        assert_eq!(call(&mut s, "list_commands", json!({"if_none_match": revision, "filter": "airwire"})), airwire);
        assert_ne!(airwire["structuredContent"]["unchanged"], true);
        for stale in [String::new(), "stale".to_owned(), format!("{revision}0"), revision[1..].to_owned()] {
            assert_eq!(call(&mut s, "list_commands", json!({"if_none_match": stale})), full, "{stale}");
            assert_eq!(call(&mut s, "list_commands", json!({"if_none_match": stale, "detail": false})), compact, "{stale}");
            let args = json!({"if_none_match": stale, "detail": false, "filter": "view", "allowed_only": true});
            assert_eq!(call(&mut s, "list_commands", args), filtered, "{stale}");
        }
        revisions.push(revision);
    }
    // The revision covers the catalog; the scope that a cached list's `allowed` marks belong to
    // travels beside it in the unchanged reply.
    assert_eq!(revisions[0], revisions[1]);

    let mut s = server();
    let reply = rpc(&mut s, "tools/call", json!({"name": "list_commands", "arguments": {"if_none_match": 7}}));
    assert_eq!(reply["error"]["code"], -32602, "{reply}");
    let names: Vec<Value> = crate::tool_definitions().into_iter().map(|tool| tool["name"].clone()).collect();
    let expected = [
        "list_commands",
        "skill_reference",
        "describe_command",
        "describe_commands",
        "execute",
        #[cfg(not(target_arch = "wasm32"))]
        "design_check_job",
        "cross_probe",
        "resolve_counterparts",
        "inspect_project",
        "inspect_project_page",
        "inspect_editor",
    ];
    assert_eq!(names, expected.map(|name| json!(name)).to_vec());
    let listed = body(&call(&mut s, "list_commands", json!({"detail": false})));
    assert_eq!(listed.as_array().unwrap().len(), pcbcraft_engine::catalog().len(), "no new catalog commands");
}

/// The live endpoint answers a current `if_none_match` with only the revision. An editor that
/// knows its revision answers without describing its window commands; one that does not
/// describes them once to compare. Any other revision answers the whole catalog unchanged.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_engine_commands_answers_a_current_revision_without_the_catalog() {
    use super::Session;
    use crate::{
        Failure,
        live::{Editor, call_editor, live_catalog, success_reply, unchanged_catalog},
    };
    use std::cell::Cell;

    #[derive(Default)]
    struct CountingEditor {
        session: Session,
        builds: Cell<usize>,
        revision: Option<String>,
    }
    impl Editor for CountingEditor {
        fn session(&mut self) -> &mut Session {
            &mut self.session
        }
        fn refusal(&self, _command: &str) -> Option<String> {
            None
        }
        fn window_commands(&self) -> Vec<Value> {
            self.builds.set(self.builds.get() + 1);
            vec![json!({"id": "view.fit", "summary": "Fit the view."})]
        }
        fn catalog_revision(&self) -> Option<String> {
            self.revision.clone()
        }
        fn inspect(&self) -> Value {
            json!({})
        }
        fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), Failure> {
            Ok(())
        }
    }

    let mut editor = CountingEditor::default();
    let discover = |editor: &mut CountingEditor, params: Value| call_editor(editor, &json!({"method": "engine.commands", "params": params})).unwrap();
    let plain = discover(&mut editor, json!({}));
    assert_eq!(editor.builds.get(), 1);
    assert_eq!(plain, Value::Array(live_catalog(vec![json!({"id": "view.fit", "summary": "Fit the view."})])));
    let revision = catalog_revision(plain.as_array().unwrap());

    let unchanged = discover(&mut editor, json!({"if_none_match": revision}));
    assert_eq!(unchanged, json!({"unchanged": true, "catalog_revision": revision}));
    assert_eq!(unchanged, unchanged_catalog(&revision));
    assert_eq!(editor.builds.get(), 2, "an editor that does not know its revision describes the catalog to compare");
    let request = json!({"method": "engine.commands", "params": {"if_none_match": revision}});
    let reply = success_reply(&request, unchanged.clone());
    assert_eq!(reply["result"], unchanged);
    assert!(reply["command_api"].is_object(), "{reply}");

    editor.revision = Some(revision.clone());
    assert_eq!(discover(&mut editor, json!({"if_none_match": revision})), json!({"unchanged": true, "catalog_revision": revision}));
    assert_eq!(editor.builds.get(), 2, "a known revision answers without rebuilding the catalog");
    for stale in [json!("stale"), json!(format!("{revision}0")), json!(7), Value::Null] {
        assert_eq!(discover(&mut editor, json!({"if_none_match": stale})), plain, "{stale}");
    }
    assert_eq!(editor.builds.get(), 6);
}

/// The live bridge caches the editor's catalog by revision: repeated `list_commands`,
/// `describe_command` and `describe_commands` revalidate with `if_none_match` and reuse the cached
/// descriptors while the editor says unchanged. A new revision, an editor that ignores
/// `if_none_match`, or an unchanged answer for another revision replaces the cache, and a lost
/// connection drops it so the next call discovers the whole catalog again.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn remote_bridge_caches_the_catalog_by_revision_and_drops_it_with_the_connection() {
    use crate::live::{Remote, unchanged_catalog};
    use craft_control::loopback::{Listener, Token};
    use std::time::Duration;

    let first = json!([{"id": "project.new", "summary": "Create a project. Name it."}, {"id": "view.fit", "summary": "Fit the view."}]);
    let mut second = first.clone();
    second.as_array_mut().unwrap().push(json!({"id": "view.zoom", "summary": "Zoom the view."}));
    let first_revision = catalog_revision(first.as_array().unwrap());
    let second_revision = catalog_revision(second.as_array().unwrap());
    assert_ne!(first_revision, second_revision);
    let meta = json!({"command_api_version": 1, "capabilities": ["command_api", "error_codes", "version_check"]});
    let whole = |commands: &Value| Some(json!({"result": commands, "command_api": meta}));
    let same = |revision: &str| Some(json!({"result": unchanged_catalog(revision), "command_api": meta}));
    let known = |revision: &str| Some(json!(revision));
    // The `if_none_match` the bridge sends, and the editor's reply (`None` drops the connection).
    let script = vec![
        (None, whole(&first)),
        (known(&first_revision), same(&first_revision)),
        (known(&first_revision), same(&first_revision)),
        (known(&first_revision), same(&first_revision)),
        (known(&first_revision), same(&first_revision)),
        (known(&first_revision), whole(&second)),
        (known(&second_revision), whole(&second)),
        (known(&second_revision), None),
        (None, whole(&second)),
        (known(&second_revision), same("another revision")),
        (None, whole(&first)),
    ];
    let full_sends = script.iter().filter(|(_, reply)| reply.as_ref().is_some_and(|reply| reply["result"].is_array())).count();
    assert_eq!(full_sends, 5, "four cached calls send no catalog");

    let listener = Listener::bind(0).unwrap();
    let port = listener.port().unwrap();
    let token = Token::generate().unwrap();
    let remote = Remote::new(port, token.secret()).unwrap();
    let peer = std::thread::spawn(move || {
        for (expected, reply) in script {
            let mut peer = listener.accept(Duration::from_secs(5)).unwrap();
            let request = peer.authenticate(&token).unwrap();
            assert_eq!(request["method"], "engine.commands");
            assert_eq!(request["params"].get("if_none_match"), expected.as_ref(), "{request}");
            match reply {
                Some(reply) => peer.send(&reply).unwrap(),
                None => drop(peer),
            }
        }
    });
    let mut s = Server::new(Box::new(remote));

    let listed = call(&mut s, "list_commands", json!({}));
    assert_eq!(body(&listed), first);
    assert_eq!(listed["structuredContent"]["catalog_revision"], first_revision);
    let compact = call(&mut s, "list_commands", json!({"detail": false}));
    assert_eq!(body(&compact), json!([{"id": "project.new", "summary": "Create a project."}, {"id": "view.fit", "summary": "Fit the view."}]));
    assert_eq!(compact["structuredContent"]["catalog_revision"], first_revision);
    assert_eq!(compact["structuredContent"]["capabilities"], meta["capabilities"]);
    assert_eq!(body(&call(&mut s, "describe_command", json!({"command": "view.fit"}))), first[1]);
    let batch = call(&mut s, "describe_commands", json!({"commands": ["view.fit", "project.new", "view.zoom"]}));
    let entries = body(&batch);
    assert_eq!(entries[0], first[1]);
    assert_eq!(entries[1], first[0]);
    assert_eq!(entries[2]["error"]["code"], "unknown_command");
    assert_eq!(batch["structuredContent"]["catalog_revision"], first_revision);
    let unchanged = call(&mut s, "list_commands", json!({"if_none_match": first_revision}));
    assert_eq!(unchanged["structuredContent"], json!({"unchanged": true, "catalog_revision": first_revision}));

    // The editor's catalog changed: the bridge replaces its cache with the new revision.
    let changed = call(&mut s, "list_commands", json!({"if_none_match": first_revision}));
    assert_eq!(body(&changed), second);
    assert_eq!(changed["structuredContent"]["catalog_revision"], second_revision);
    // An editor that ignores `if_none_match` answers the whole catalog, which is used as is.
    assert_eq!(body(&call(&mut s, "describe_command", json!({"command": "view.zoom"}))), second[2]);

    // A lost connection fails the call and drops the cache.
    let lost = call(&mut s, "list_commands", json!({}));
    assert_eq!(lost["isError"], true, "{lost}");
    let code = lost["structuredContent"]["error"]["code"].as_str().unwrap();
    assert!(matches!(code, "no_reply" | "connection_failed"), "{lost}");
    let again = call(&mut s, "list_commands", json!({"if_none_match": second_revision}));
    assert_eq!(again["structuredContent"], json!({"unchanged": true, "catalog_revision": second_revision}));

    // Unchanged for a revision the bridge does not hold: it discovers the whole catalog again.
    let refreshed = call(&mut s, "describe_command", json!({"command": "view.zoom"}));
    assert_eq!(refreshed["structuredContent"]["error"]["code"], "unknown_command", "{refreshed}");
    peer.join().unwrap();
}

/// The bridge's cache never crosses a session scope or a lost connection: a catalog read under
/// one scope is never offered or served under another, and a failed discovery leaves nothing
/// cached, so the next call discovers the whole catalog again. Within one scope an unchanged
/// answer reuses the very same built catalog.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_catalog_cache_is_dropped_on_a_scope_change_and_on_a_lost_connection() {
    use crate::{
        Failure,
        live::{CatalogCache, unchanged_catalog},
    };
    use pcbcraft_engine::error_codes::ErrorCode;
    use std::sync::Arc;

    let commands = json!([{"id": "project.new", "summary": "Create a project."}, {"id": "view.fit", "summary": "Fit the view."}]);
    let revision = catalog_revision(commands.as_array().unwrap());
    let meta = json!({"command_api_version": 1, "capabilities": ["command_api"]});
    let mut sent = Vec::new();
    let mut editor = |params: Value| -> Result<Value, Failure> {
        sent.push(params.clone());
        Ok(match params["if_none_match"].as_str() {
            Some(known) if known == revision => json!({"result": unchanged_catalog(known), "command_api": meta}),
            _ => json!({"result": commands, "command_api": meta}),
        })
    };
    let mut cache = CatalogCache::default();

    let unscoped = cache.get(None, &mut editor).unwrap();
    assert_eq!(unscoped.commands(), commands.as_array().unwrap().as_slice());
    let reused = cache.get(None, &mut editor).unwrap();
    assert!(Arc::ptr_eq(&unscoped, &reused), "an unchanged revision reuses the built catalog");
    // Another scope: the cached catalog is neither offered nor served; a new one is built.
    let read_only = cache.get(Some(SessionScope::ReadOnly), &mut editor).unwrap();
    assert!(!Arc::ptr_eq(&unscoped, &read_only));
    let read_only_again = cache.get(Some(SessionScope::ReadOnly), &mut editor).unwrap();
    assert!(Arc::ptr_eq(&read_only, &read_only_again));
    let edit = cache.get(Some(SessionScope::Edit), &mut editor).unwrap();
    assert!(!Arc::ptr_eq(&read_only, &edit));
    let back = cache.get(None, &mut editor).unwrap();
    assert!(!Arc::ptr_eq(&edit, &back) && !Arc::ptr_eq(&unscoped, &back));
    drop(editor);
    let known = json!({"if_none_match": revision});
    assert_eq!(sent, vec![json!({}), known.clone(), json!({}), known.clone(), json!({}), json!({})]);

    // A lost connection fails the call and drops the cache; the next call starts afresh.
    let mut sent = Vec::new();
    let mut editor = |params: Value, lost: bool| -> Result<Value, Failure> {
        sent.push(params);
        if lost { Err(Failure::new(ErrorCode::NoReply, "lost")) } else { Ok(json!({"result": commands, "command_api": meta})) }
    };
    let mut cache = CatalogCache::default();
    let first = cache.get(None, |params| editor(params, false)).unwrap();
    assert!(cache.get(None, |params| editor(params, true)).is_err());
    let after = cache.get(None, |params| editor(params, false)).unwrap();
    assert!(!Arc::ptr_eq(&first, &after));
    assert_eq!(after.revision(), revision);
    assert_eq!(sent, vec![json!({}), known, json!({})]);
}
