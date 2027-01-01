//! Shared live and headless library revision and lifecycle commands.
use super::{body, call, server};
use crate::{
    Backend, Failure, Headless, Server,
    live::{Editor, call_editor, normalize_request},
};
use pcbcraft_engine::{
    APPLY_FOOTPRINT_REVISION, ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, PLACE_SYMBOL, Session, SessionScope,
    authoring::{
        Item, Kind, Primitive,
        publishing::{new_library, prepare},
    },
    command_api::COMMAND_API_VERSION,
    error_codes::ErrorCode,
    library::{
        parts::Reference,
        sources::{
            APPLY_ADOPTION, APPLY_LOCAL_FOOTPRINT, APPLY_LOCAL_SYMBOL, AVAILABLE_REVISIONS, Documents, Key, Kind as NativeKind, LOAD,
            PREVIEW_ADOPTION, PREVIEW_FOOTPRINT_REVISION, PREVIEW_LOCAL_FOOTPRINT, PREVIEW_LOCAL_SYMBOL, WHERE_USED,
            lifecycle::{self, Assertion, Policy, Provenance},
            symbol_digest,
        },
    },
};
use serde_json::{Value, json};
use std::sync::Arc;

/// MCP publishes the empty parameter contract and returns query data even with inspect:false.
#[test]
fn available_revisions_is_discoverable_and_keeps_query_results() {
    let mut server = server();
    let description = body(&call(&mut server, "describe_command", json!({"command":AVAILABLE_REVISIONS})));
    assert_eq!(description["id"], AVAILABLE_REVISIONS);
    assert_eq!(description["params"]["properties"], json!({}));
    let unavailable = call(&mut server, "execute", json!({"command":AVAILABLE_REVISIONS,"params":{},"inspect":false}));
    assert_eq!(unavailable["isError"], true);
    assert!(unavailable["content"][0]["text"].as_str().unwrap().contains("no project is open"));
    body(&call(&mut server, "execute", json!({"command":"project.new","params":{}})));
    let report = body(&call(&mut server, "execute", json!({"command":AVAILABLE_REVISIONS,"params":{},"inspect":false})));
    assert_eq!(report["instances"], json!([]));
    assert_eq!(report["outdated_instances"], json!([]));
}

/// Where-used rejects bad input and unavailable projects with the same stable codes across adapters.
#[test]
fn where_used_preserves_coded_failures_across_live_and_headless() {
    let mut headless = Headless::default();
    let mut editor = OpenEditor { session: Session::default(), blocked: false };
    let params = json!({"library":"demo","kind":"symbol","definition":"drawing","definition_revision":1});
    let mut invalid = params.clone();
    invalid["definition_revision"] = json!(0);
    let mut unexpected = params.clone();
    unexpected["expected_revision"] = json!(1);
    for (params, expected) in [(params, ErrorCode::Unavailable), (invalid, ErrorCode::InvalidParams), (unexpected, ErrorCode::InvalidParams)] {
        let execute = json!({"command":WHERE_USED,"params":params,"inspect":false});
        let headless_error = headless.call("engine.execute", execute.clone()).unwrap_err();
        let live_error = call_editor(&mut editor, &json!({"method":"engine.execute","params":execute})).unwrap_err();
        assert_eq!(headless_error.code(), expected.as_str());
        assert_eq!(headless_error.details(), &json!({}));
        assert_eq!(live_error, headless_error);
    }
}

/// Revision discovery and exact where-used agree across live and headless dispatch.
/// Both preserve project inspection state; modal ownership is checked before dispatch.
#[test]
fn available_revisions_and_where_used_match_live_and_headless() {
    let manifest = new_library("query-demo", "Query demo", "MIT OR Apache-2.0").unwrap();
    let first = prepare(Arc::new(Item::new(Kind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let mut next = first.item().as_ref().clone();
    next.name = "Next drawing".into();
    let second = prepare(Arc::new(next), &manifest, 1, Some(1), false).unwrap();
    let mut documents = first.documents().clone();
    documents.extend(second.documents().clone());
    documents.insert("library.json".into(), manifest);
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.execute(LOAD, &json!({"source":"query-demo","documents":documents})).unwrap();
    for draft in [first.item(), first.item(), second.item()] {
        let symbol = setup.libraries().symbol(&draft.library, &draft.id, draft.revision).unwrap();
        setup
            .apply(
                PLACE_SYMBOL,
                &json!({"library":symbol.library,"definition":symbol.id,"definition_revision":symbol.revision(),
            "definition_digest":symbol_digest(&symbol).unwrap(),"x_nm":0,"y_nm":0,"expected_revision":setup.revision()}),
            )
            .unwrap();
    }
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = Session::default();
    live.open_snapshot(snapshot.clone());
    let mut editor = OpenEditor { session: live, blocked: false };
    let load = json!({"command":LOAD,"params":{"source":"query-demo","documents":documents},"inspect":false});
    headless.call("engine.execute", load.clone()).unwrap();
    call_editor(&mut editor, &json!({"method":"engine.execute","params":load})).unwrap();
    let before = headless.call("project.inspect", json!({})).unwrap();
    assert_eq!(before, editor.session.inspect());
    let query = json!({"command":AVAILABLE_REVISIONS,"params":{},"inspect":false});
    let headless_report = headless.call("engine.execute", query.clone()).unwrap();
    let live_report = call_editor(&mut editor, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(headless_report, live_report);
    let ids: Vec<_> = snapshot.components().take(2).map(|instance| instance.id()).collect();
    assert_eq!(live_report["outdated_instances"], json!(ids));
    assert_eq!(live_report["board"], json!(snapshot.board_target().unwrap().board));
    let command = body(&call(&mut server(), "describe_command", json!({"command":WHERE_USED})));
    assert_eq!(command["params"]["required"], json!(["library", "kind", "definition", "definition_revision"]));
    let item = first.item();
    let where_used = json!({"command":WHERE_USED,"inspect":false,"params":{
        "library":item.library,"kind":"symbol","definition":item.id,"definition_revision":item.revision}});
    let live_uses = call_editor(&mut editor, &json!({"method":"engine.execute","params":where_used})).unwrap();
    assert_eq!(headless.call("engine.execute", where_used).unwrap(), live_uses);
    assert_eq!(live_uses["instances"].as_array().unwrap().iter().map(|row| row["part_instance"].as_str().unwrap()).collect::<Vec<_>>(), ids);
    assert_eq!(live_uses["newest_revision"], false);
    assert_eq!(headless.call("project.inspect", json!({})).unwrap(), before);
    assert_eq!(editor.session.inspect(), before);
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    editor.blocked = true;
    assert!(call_editor(&mut editor, &json!({"method":"engine.execute","params":query})).unwrap_err().message().contains("dialog"));
    assert_eq!(editor.session.inspect(), before);
}

/// Version-pinned lifecycle commands keep their reports with `inspect:false`; version,
/// stale-revision and modal refusals keep distinct codes and never publish an edit.
#[test]
fn versioned_lifecycle_reports_and_typed_refusals_match_live_and_headless() {
    let manifest = new_library("lifecycle-demo", "Lifecycle demo", "MIT OR Apache-2.0").unwrap();
    let native = prepare(Arc::new(Item::new(Kind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let symbol = native.item().symbol().unwrap();
    let assertion = Assertion {
        format: lifecycle::FORMAT.into(),
        address: Reference { library: symbol.library.clone(), id: "drawing-review".into(), revision: 1 },
        target: Key { library: symbol.library.clone(), kind: NativeKind::Symbol, id: symbol.id.clone(), revision: symbol.revision() },
        scheme: Policy::standard().scheme,
        state: "released".into(),
        reason: "Drawing approved".into(),
        provenance: Provenance { publisher: "Lifecycle demo".into() },
    };
    let mut documents = native.documents().clone();
    documents.insert("library.json".into(), manifest);
    documents.insert("lifecycle-assertions/drawing-review.r1.json".into(), assertion.encode().unwrap());

    let mut setup = Session::default();
    setup.apply("project.new", &json!({})).unwrap();
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = Session::default();
    live.open_snapshot(snapshot.clone());
    let mut editor = OpenEditor { session: live, blocked: false };
    let opening = editor.session.revision();
    let command = |id: &str, params| json!({"command":id,"params":params,"inspect":false,"version":COMMAND_API_VERSION});
    let execute_live = |editor: &mut OpenEditor, params| {
        let mut request = json!({"method":"engine.execute_versioned","params":params});
        normalize_request(&mut request)?;
        call_editor(editor, &request)
    };
    let execute_both = |h: &mut Headless, e: &mut OpenEditor, request: Value| {
        let result = execute_live(e, request.clone()).unwrap();
        let (headless, _) = h.execute(request).unwrap();
        assert_eq!(headless, result);
        result
    };
    execute_both(&mut headless, &mut editor, command(LOAD, json!({"source":"lifecycle-demo","documents":documents})));
    let address = &assertion.address;
    let exact = json!({"library":address.library,"assertion":address.id,"assertion_revision":address.revision});
    let lookup = execute_both(&mut headless, &mut editor, command(lifecycle::LOOKUP, exact.clone()));
    assert_eq!(lookup["assertion"], json!(assertion));
    assert_eq!(lookup["digest"], assertion.digest().unwrap());
    let mut params = exact;
    params["digest"] = lookup["digest"].clone();
    params["expected_revision"] = json!(opening);
    let adopt = command(lifecycle::ADOPT, params.clone());
    params["dry_run"] = json!(true);
    let preview = command(lifecycle::ADOPT, params);
    editor.blocked = true;
    let refused = execute_live(&mut editor, adopt.clone()).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::Unavailable.as_str());
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    editor.blocked = false;
    let mut incompatible = adopt.clone();
    incompatible["version"] = json!(COMMAND_API_VERSION + 1);
    let wrong_version = execute_live(&mut editor, incompatible.clone()).unwrap_err();
    assert_eq!(headless.execute(incompatible).unwrap_err(), wrong_version);
    assert_eq!(wrong_version.code(), ErrorCode::VersionMismatch.as_str());
    assert_eq!(wrong_version.details()["current_version"], COMMAND_API_VERSION);
    assert_eq!(wrong_version.details()["command"], lifecycle::ADOPT);
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    let report = execute_both(&mut headless, &mut editor, preview);
    assert_eq!(report["changed"], true);
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["revision"], opening);
    assert_eq!(report["disposition_after"], "released");
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    let commit = execute_both(&mut headless, &mut editor, adopt.clone());
    assert_eq!(commit["revision"], opening + 1);
    assert_eq!(commit["dry_run"], false);
    let adopted = editor.session.snapshot().unwrap();
    let stale = execute_live(&mut editor, adopt.clone()).unwrap_err();
    assert_eq!(headless.execute(adopt).unwrap_err(), stale);
    assert_eq!(stale.code(), ErrorCode::StaleRevision.as_str());
    assert_eq!(stale.details(), &json!({"current_revision":opening + 1}));
    assert!(Arc::ptr_eq(&adopted, &editor.session.snapshot().unwrap()));
    let inspection = execute_both(&mut headless, &mut editor, command(lifecycle::INSPECT, json!({})));
    assert_eq!(inspection["revision"], opening + 1);
    assert_eq!(inspection["assessments"][0]["assertion"], json!(assertion));
}

/// A read-only headless MCP session answers where-used through the ordinary execute tool in
/// both return modes; project inspection, revision and history stay as opened.
#[test]
fn read_only_headless_where_used_keeps_project_and_history() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    let snapshot = setup.snapshot().unwrap();
    let component = snapshot.components().next().unwrap();
    let symbol = &component.definition;
    let params = json!({"library":symbol.library,"kind":"symbol","definition":symbol.id,"definition_revision":symbol.revision()});
    let mut s = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, Some(snapshot.clone()))));
    let before = body(&call(&mut s, "inspect_project", json!({})));
    assert_eq!(before["scope"], "read_only");
    let mut reports = Vec::new();
    for inspect in [true, false] {
        let result = call(&mut s, "execute", json!({"command":WHERE_USED,"params":params,"inspect":inspect}));
        assert_ne!(result["isError"], true, "{result}");
        reports.push(body(&result));
    }
    assert_eq!(reports[0], reports[1]);
    assert_eq!(reports[0]["instances"].as_array().map(Vec::len), Some(1));
    assert_eq!(reports[0]["instances"][0]["part_instance"], component.id());
    assert_eq!(reports[0]["instances"][0]["reference"], component.reference());
    assert_eq!(reports[0]["revision"], before["revision"]);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), before);
}

/// Open the same synthetic routed-pad update in both ordinary MCP backends, and return the
/// library documents so another backend can load the same source.
fn footprint_revision_backends() -> (Headless, OpenEditor, Arc<pcbcraft_engine::Project>, Value, Documents) {
    let manifest = new_library("pad-query", "Pad query", "MIT OR Apache-2.0").unwrap();
    let symbol = prepare(Arc::new(Item::new(Kind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let first = prepare(Arc::new(Item::new(Kind::Footprint).unwrap()), &manifest, 0, None, false).unwrap();
    let mut next = first.item().as_ref().clone();
    let Primitive::Pad { pad } = next.objects.get_mut(&2).unwrap() else { panic!("expected authored pad 2") };
    pad.center.x_nm += 200_000;
    let second = prepare(Arc::new(next), &manifest, 1, Some(1), false).unwrap();
    let mut documents = symbol.documents().clone();
    documents.extend(first.documents().clone());
    documents.extend(second.documents().clone());
    documents.insert("library.json".into(), manifest);
    let load = json!({"command":LOAD,"params":{"source":"test","documents":&documents},"inspect":false});
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.execute(LOAD, &load["params"]).unwrap();
    let draft = symbol.item();
    let symbol = setup.libraries().symbol(&draft.library, &draft.id, draft.revision).unwrap();
    setup
        .apply(
            PLACE_SYMBOL,
            &json!({"library":symbol.library,"definition":symbol.id,"definition_revision":1,
        "definition_digest":symbol_digest(&symbol).unwrap(),"x_nm":0,"y_nm":0,"expected_revision":setup.revision()}),
        )
        .unwrap();
    let part = setup.project().unwrap().components().next().unwrap().id();
    let footprint = first.item().footprint().unwrap();
    setup
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":part,"library":footprint.library,"definition":footprint.id,
        "definition_revision":1,"mapping":{"1":"1","2":"2"},"expected_revision":setup.revision()}),
        )
        .unwrap();
    setup.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":part,"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    headless.call("engine.execute", load.clone()).unwrap();
    let mut editor = OpenEditor { session: Session::default(), blocked: false };
    editor.session.open_snapshot(snapshot.clone());
    call_editor(&mut editor, &json!({"method":"engine.execute","params":load})).unwrap();
    let query =
        json!({"command":PREVIEW_FOOTPRINT_REVISION,"params":{"board":snapshot.board_target().unwrap().board,"part_instance":part},"inspect":false});
    (headless, editor, snapshot, query, documents)
}

/// The catalog exposes the preview, and live and headless clients retain geometry with inspect:false.
/// The same successful result is available through the normal read-only headless MCP tool.
#[test]
fn footprint_revision_preview_is_discoverable_and_retained_for_both_backends() {
    let mut server = server();
    let described = body(&call(&mut server, "describe_command", json!({"command":PREVIEW_FOOTPRINT_REVISION})));
    assert_eq!(described["id"], PREVIEW_FOOTPRINT_REVISION);
    assert_eq!(described["params"]["required"], json!(["board", "part_instance"]));
    let (mut headless, mut editor, snapshot, query, documents) = footprint_revision_backends();
    let before = editor.session.inspect();
    let headless_report = headless.call("engine.execute", query.clone()).unwrap();
    let live_report = call_editor(&mut editor, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(headless_report, live_report);
    assert_eq!(live_report["delta"]["pads"][0]["center_shift_nm"], 200_000.0);

    let mut read_only = Headless::with_scope(SessionScope::ReadOnly, Some(snapshot.clone()));
    read_only.install_fixture_source("test", &documents);
    let mut read_only = Server::new(Box::new(read_only));
    let read_only_before = body(&call(&mut read_only, "inspect_project", json!({})));
    assert_eq!(read_only_before["scope"], "read_only");
    assert_eq!(read_only_before["can_undo"], false);
    assert_eq!(read_only_before["can_redo"], false);
    let read_only_report = body(&call(&mut read_only, "execute", query.clone()));
    assert_eq!(read_only_report, headless_report);
    assert_eq!(body(&call(&mut read_only, "inspect_project", json!({}))), read_only_before);

    let mut unknown = query.clone();
    unknown["params"]["part_instance"] = json!("component-9999");
    let headless_error = headless.call("engine.execute", unknown.clone()).unwrap_err();
    let live_error = call_editor(&mut editor, &json!({"method":"engine.execute","params":unknown})).unwrap_err();
    assert_eq!(headless_error.code(), ErrorCode::NotFound.as_str());
    assert_eq!(live_error, headless_error);
    assert_eq!(editor.session.inspect(), before);
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
}

/// The live `Editor` adapter and the headless backend search only the explicit list even with
/// inspect:false and no open project. This exercises the native encoder, shared I/O path and
/// adapter-level refusals without an OS window; it is not the desktop endpoint's route, whose
/// worker, refusal, expiry and Assistant denial are covered by the app's live-control tests.
#[test]
fn saved_where_used_adapter_matches_headless_for_explicit_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("synthetic.pc");
    let absent = dir.path().join("absent.pc");
    let mut fixture = Session::default();
    fixture.apply("project.new", &json!({"name":"Saved Fixture"})).unwrap();
    let bytes = pcbcraft_engine::persistence::encode_packed(fixture.snapshot().unwrap()).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let mut headless = Headless::default();
    let mut editor = OpenEditor { session: Session::default(), blocked: false };
    let before = editor.session.inspect();
    let execute = |paths: Value| {
        json!({"command":WHERE_USED,"inspect":false,"params":{
        "library":"demo","kind":"symbol","definition":"drawing","definition_revision":1,"project_paths":paths}})
    };
    let mut args = execute(json!([path, absent]));
    let version = pcbcraft_engine::command_api::COMMAND_API_VERSION;
    let live = |editor: &mut OpenEditor, params| call_editor(editor, &json!({"method":"engine.execute","params":params}));
    args["version"] = json!(version + 1);
    let mismatch = live(&mut editor, args.clone()).unwrap_err();
    assert_eq!(mismatch.code(), ErrorCode::VersionMismatch.as_str());
    assert_eq!(headless.call("engine.execute", args.clone()).unwrap_err(), mismatch);
    args["version"] = json!(version);
    let report = live(&mut editor, args.clone()).unwrap();
    assert_eq!(headless.call("engine.execute", args.clone()).unwrap(), report);
    headless.set_timing_enabled(true);
    assert_eq!(headless.call("engine.execute", args.clone()).unwrap(), report);
    assert_eq!(headless.take_timing().unwrap().post_edit_inspect_ns, 0);
    assert_eq!(report["inputs"][0]["name"], "Saved Fixture");
    assert_eq!(report["inputs"][0]["status"], "searched");
    assert_eq!(report["inputs"][1]["status"], "unreadable");
    for invalid in [Value::Null, json!([]), json!(["not-an-absolute-path.pc"]), json!(vec!["path"; 9])] {
        let args = execute(invalid);
        let error = live(&mut editor, args.clone()).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidParams.as_str());
        assert_eq!(error, headless.call("engine.execute", args).unwrap_err());
    }
    editor.blocked = true;
    assert_eq!(live(&mut editor, args).unwrap_err().code(), ErrorCode::Unavailable.as_str());
    assert_eq!(headless.call("project.inspect", json!({})).unwrap(), before);
    assert_eq!(editor.session.inspect(), before);
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

/// Map-gated acceptance has the normal mutation reply, failure and undo across backends.
#[test]
fn footprint_revision_apply_has_live_and_headless_edit_parity() {
    let (mut headless, mut editor, snapshot, query, _) = footprint_revision_backends();
    let report = headless.call("engine.execute", query.clone()).unwrap();
    let mut request = json!({"command":APPLY_FOOTPRINT_REVISION,"params":query["params"],"inspect":false});
    request["params"]["acceptance"] = report["acceptance"].clone();
    request["params"]["expected_revision"] = report["revision"].clone();
    let bad_headless = headless.call("engine.execute", request.clone()).unwrap_err();
    let bad_live = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap_err();
    assert_eq!(bad_live, bad_headless);
    assert_eq!(bad_live.code(), ErrorCode::InvalidParams.as_str());
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    request["params"]["mapping"] = json!({"1":"1","2":"2"});
    editor.blocked = true;
    assert!(call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap_err().message().contains("dialog"));
    editor.blocked = false;
    let applied = headless.call("engine.execute", request.clone()).unwrap();
    assert_eq!(call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap(), applied);
    assert_eq!(applied["revision"], report["revision"].as_u64().unwrap() + 1);
    assert_eq!(headless.call("project.inspect", json!({})).unwrap(), editor.session.inspect());
    assert!(!Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    let undo = json!({"command":"edit.undo","params":{},"inspect":false});
    headless.call("engine.execute", undo.clone()).unwrap();
    call_editor(&mut editor, &json!({"method":"engine.execute","params":undo})).unwrap();
    assert_eq!(headless.call("project.inspect", json!({})).unwrap(), editor.session.inspect());
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
}

/// With no open project, malformed adoption parameters still take precedence over absence.
#[test]
fn adoption_closed_project_and_unsigned_id_range_have_live_headless_parity() {
    let mut headless = Headless::default();
    let mut editor = OpenEditor { session: Session::default(), blocked: false };
    editor.session.record_local_edit("undo before refusal");
    editor.session.record_local_edit("redo before refusal");
    editor.session.apply("edit.undo", &Value::Null).unwrap();
    let _ = editor.session.take_local_history_step();
    let state = editor.session.inspect();
    let headless_state = headless.call("project.inspect", json!({})).unwrap();
    let revision = editor.session.revision();
    for command in [PREVIEW_ADOPTION, APPLY_ADOPTION] {
        for (instances, expected, code) in [
            (json!([]), revision, ErrorCode::InvalidParams),
            (json!(["component-18446744073709551616"]), revision, ErrorCode::InvalidParams),
            (json!(["component-18446744073709551615"]), revision, ErrorCode::Unavailable),
            (json!(["component-01"]), revision, ErrorCode::InvalidParams),
            (json!(["component-1", "component-1"]), revision, ErrorCode::InvalidParams),
            (json!([]), revision + 1, ErrorCode::StaleRevision),
        ] {
            let mut params = json!({"instances":instances,"expected_revision":expected});
            if command == APPLY_ADOPTION {
                params["preview"] = json!("0".repeat(64));
            }
            let request = json!({"command":command,"params":params,"inspect":false});
            let headless_error = headless.call("engine.execute", request.clone()).unwrap_err();
            let live_error = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap_err();
            assert_eq!(live_error.code(), code.as_str());
            assert_eq!(live_error, headless_error);
            assert_eq!(editor.session.inspect(), state);
            assert_eq!(headless.call("project.inspect", json!({})).unwrap(), headless_state);
        }
    }
    for (command, marker) in [("edit.redo", "redo before refusal"), ("edit.undo", "redo before refusal"), ("edit.undo", "undo before refusal")] {
        editor.session.apply(command, &Value::Null).unwrap();
        let step = editor.session.take_local_history_step().unwrap();
        assert_eq!(step.edit.downcast_ref::<&str>(), Some(&marker));
    }
    assert!(editor.session.snapshot().is_none());
    assert_eq!(editor.session.revision(), revision);
}

/// Live and headless MCP share adoption, its readable result and the same normal Undo path.
#[test]
fn adoption_returns_the_same_preview_and_transaction_through_live_and_headless() {
    let manifest = new_library("adopt-demo", "Adopt demo", "MIT OR Apache-2.0").unwrap();
    let first = prepare(Arc::new(Item::new(Kind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let mut next = first.item().as_ref().clone();
    next.name = "Renamed symbol".into();
    let second = prepare(Arc::new(next), &manifest, 1, Some(1), false).unwrap();
    let mut documents = first.documents().clone();
    use pcbcraft_engine::library::revision_change::{Change, Reason};
    let (path, native) = second.documents().iter().next().unwrap();
    let note = "Correct the shared symbol title";
    let change = Change { reason: Reason::ErrorFix, note: note.into() };
    documents.insert(format!("{}.pcrelease.json", path.strip_suffix(".json").unwrap()), change.encode_record(native).unwrap());
    documents.insert("library.json".into(), manifest);
    let mut setup = Session::default();
    setup.apply("project.new", &json!({})).unwrap();
    setup.execute(LOAD, &json!({"source":"adopt-demo","documents":documents})).unwrap();
    let draft = first.item();
    let symbol = setup.libraries().symbol(&draft.library, &draft.id, draft.revision).unwrap();
    setup
        .apply(
            PLACE_SYMBOL,
            &json!({"library":symbol.library,"definition":symbol.id,"definition_revision":symbol.revision(),
        "definition_digest":symbol_digest(&symbol).unwrap(),"x_nm":0,"y_nm":0,"expected_revision":setup.revision()}),
        )
        .unwrap();
    let snapshot = setup.snapshot().unwrap();
    let instance = snapshot.components().next().unwrap().id();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = Session::default();
    live.open_snapshot(snapshot);
    let mut editor = OpenEditor { session: live, blocked: false };
    let load = json!({"command":LOAD,"params":{"source":"adopt-demo","documents":documents},"inspect":false});
    headless.call("engine.execute", load.clone()).unwrap();
    call_editor(&mut editor, &json!({"method":"engine.execute","params":load})).unwrap();
    // Populate both histories with distinguishable entries; local history traversal leaves
    // the authored revision and reviewed snapshot unchanged for the subsequent positive case.
    editor.session.record_local_edit("next undo");
    editor.session.record_local_edit("next redo");
    editor.session.apply("edit.undo", &Value::Null).unwrap();
    let _ = editor.session.take_local_history_step();
    let before = editor.session.snapshot().unwrap();
    let revision = editor.session.revision();
    let params = json!({"instances":[instance],"expected_revision":revision});
    let request = json!({"command":PREVIEW_ADOPTION,"params":params,"inspect":false});
    let mut preview = headless.call("engine.execute", request.clone()).unwrap();
    let preview_request = json!({"method":"engine.execute","params":request});
    let mut live_preview = call_editor(&mut editor, &preview_request).unwrap();
    let discovery = json!({"method":"engine.execute","params":{"command":AVAILABLE_REVISIONS,"params":{},"inspect":false}});
    check_adoption_dispatch(&mut editor, &discovery, &before, revision);
    check_adoption_dispatch(&mut editor, &preview_request, &before, revision);
    let token = preview.as_object_mut().unwrap().remove("preview").unwrap();
    let live_token = live_preview.as_object_mut().unwrap().remove("preview").unwrap();
    assert_ne!(token, live_token);
    assert_eq!(preview, live_preview);
    assert_eq!(preview["applied"], false);
    assert!(preview["changes"][0].get("change").is_none());
    assert_eq!(preview["changes"][0]["history"], 0);
    assert_eq!(preview["publisher_notes"], json!([[{"revision":2,"reason":"error_fix","note":note}]]));
    let mut params = params;
    params["preview"] = token;
    let request = json!({"command":APPLY_ADOPTION,"params":params,"inspect":false});
    assert!(
        call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap_err().message().contains("different or superseded")
    );
    assert_refused_adoption_preserved(&mut editor.session, &before, revision);
    let mut result = headless.call("engine.execute", request).unwrap();
    params["preview"] = live_token;
    let request = json!({"method":"engine.execute","params":{"command":APPLY_ADOPTION,"params":params,"inspect":false}});
    check_adoption_dispatch(&mut editor, &request, &before, revision);
    // The denied preview did not replace this token; the denied apply did not spend it.
    let mut live_result = call_editor(&mut editor, &request).unwrap();
    result.as_object_mut().unwrap().remove("preview");
    live_result.as_object_mut().unwrap().remove("preview");
    assert_eq!(result, live_result);
    assert_eq!(result["applied"], true);
    assert_eq!(result["changes"][0]["to"]["revision"], 2);
    for command in ["edit.undo", "edit.redo"] {
        let request = json!({"command":command,"params":{}});
        headless.call("engine.execute", request.clone()).unwrap();
        call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap();
        let mut headless_inspect = headless.call("project.inspect", json!({})).unwrap();
        let mut live_inspect = editor.session.inspect();
        // The live session retains its earlier local history entry beneath the adoption edit.
        assert_eq!(headless_inspect["can_undo"], command == "edit.redo");
        assert_eq!(live_inspect["can_undo"], true);
        headless_inspect.as_object_mut().unwrap().remove("can_undo");
        live_inspect.as_object_mut().unwrap().remove("can_undo");
        assert_eq!(headless_inspect, live_inspect);
    }
}

/// A single compatible interval can exceed the live frame even before JSON overhead. Read every
/// page under one confirmation, then apply it without sending the whole history again.
#[test]
fn live_adoption_pages_one_history_larger_than_the_reply_limit() {
    use crate::live::MAX_REPLY_BYTES;
    use pcbcraft_engine::library::{
        revision_change::{Change, Reason},
        sources::NativeSource,
    };
    let manifest = new_library("paged-demo", "Paged demo", "MIT OR Apache-2.0").unwrap();
    let first = prepare(Arc::new(Item::new(Kind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let mut native: Value = serde_json::from_str(first.documents().values().next().unwrap()).unwrap();
    let change = Change { reason: Reason::ErrorFix, note: "📐".repeat(1024) };
    let count = 4097;
    assert!(count * change.note.len() > MAX_REPLY_BYTES);
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    // Load the catalog locally like the desktop, not through a size-limited MCP request.
    for (source, revisions) in [("earlier", 2..=2049), ("later", 2050..=count + 1)] {
        let mut documents = if source == "earlier" { first.documents().clone() } else { Documents::new() };
        documents.insert("library.json".into(), manifest.clone());
        for revision in revisions {
            native["revision"] = json!(revision);
            documents.insert(format!("symbols/r{revision}.pcrelease.json"), change.encode_record(&native.to_string()).unwrap());
        }
        session.install_library_source(source, Arc::new(NativeSource::load(&documents).unwrap())).unwrap();
    }
    let draft = first.item();
    let symbol = session.libraries().symbol(&draft.library, &draft.id, draft.revision).unwrap();
    session
        .apply(
            PLACE_SYMBOL,
            &json!({"library":symbol.library,"definition":symbol.id,"definition_revision":symbol.revision(),
                "definition_digest":symbol_digest(&symbol).unwrap(),"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    let instance = before.components().next().unwrap().id();
    let params = json!({"instances":[instance],"expected_revision":session.revision()});
    let mut editor = OpenEditor { session, blocked: false };
    let mut request = json!({"method":"engine.execute","params":{"command":PREVIEW_ADOPTION,"params":params,"inspect":false}});
    let mut page = call_editor(&mut editor, &request).unwrap();
    let token = page["preview"].clone();
    request["params"]["params"]["preview"] = token.clone();
    let mut read = 0;
    loop {
        assert_eq!(page["preview"], token);
        assert_eq!(page["note_count"], count);
        assert_eq!(page["note_offset"], read);
        assert!(page["changes"][0].get("change").is_none());
        let entries = page["publisher_notes"][0].as_array().unwrap();
        assert!((1..=1024).contains(&entries.len()));
        for entry in entries {
            assert_eq!(entry["revision"], read + 2);
            assert_eq!(entry["note"], change.note);
            read += 1;
        }
        if page["next_note_offset"].is_null() {
            break;
        }
        assert_eq!(page["next_note_offset"], read);
        request["params"]["params"]["note_offset"] = json!(read);
        page = call_editor(&mut editor, &request).unwrap();
    }
    assert_eq!(read, count);
    assert!(Arc::ptr_eq(&before, &editor.session.snapshot().unwrap()));
    let mut apply = json!({"method":"engine.execute","params":{"command":APPLY_ADOPTION,"params":params,"inspect":false}});
    apply["params"]["params"]["preview"] = token;
    let result = call_editor(&mut editor, &apply).unwrap();
    assert_eq!(result["applied"], true);
    assert_eq!(result["note_count"], count);
    assert_eq!(result["target_note_count"], 1);
    assert!(result.get("note_offset").is_none());
    assert_eq!(result["publisher_notes"], json!([[{"revision":count + 1,"reason":"error_fix","note":change.note}]]));
    assert_eq!(result["changes"][0]["to"]["revision"], count + 1);
    assert!(result["changes"][0].get("change").is_none());
    assert!(result.get("next_note_offset").is_none());
}

/// Selecting all 4,096 supported instances for a shared target with a maximum-size 4-byte UTF-8
/// publisher note must still fit within the live 16 MiB reply cap for both Preview and Apply:
/// per-instance rows reference the shared `publisher_notes` slot instead of repeating the note.
#[test]
fn live_adoption_shares_max_size_target_note_across_max_selection() {
    use crate::live::MAX_REPLY_BYTES;
    use pcbcraft_engine::{
        clipboard,
        library::{
            revision_change::{Change, Reason},
            sources::NativeSource,
        },
        selection::Selection,
        sheets::CREATE_SHEET,
    };

    let manifest = new_library("bulk-demo", "Bulk demo", "MIT OR Apache-2.0").unwrap();
    let first = prepare(Arc::new(Item::new(Kind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let mut next = first.item().as_ref().clone();
    next.name = "Renamed shared symbol".into();
    let second = prepare(Arc::new(next), &manifest, 1, Some(1), false).unwrap();
    let change = Change { reason: Reason::ErrorFix, note: "📐".repeat(1024) };
    assert_eq!(4096 * change.note.len(), MAX_REPLY_BYTES);
    let mut documents = first.documents().clone();
    documents.insert("library.json".into(), manifest);
    let (path, native) = second.documents().iter().next().unwrap();
    documents.insert(format!("{}.pcrelease.json", path.strip_suffix(".json").unwrap()), change.encode_record(native).unwrap());

    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.install_library_source("bulk-demo", Arc::new(NativeSource::load(&documents).unwrap())).unwrap();
    let draft = first.item();
    let symbol = session.libraries().symbol(&draft.library, &draft.id, draft.revision).unwrap();
    let digest = symbol_digest(&symbol).unwrap();
    let root = session.project().unwrap().sheet_target();
    for i in 0..64i64 {
        session
            .apply(
                PLACE_SYMBOL,
                &json!({
                    "sheet": root.id(),
                    "library": symbol.library,
                    "definition": symbol.id,
                    "definition_revision": symbol.revision(),
                    "definition_digest": digest,
                    "x_nm": (i % 16) * 12_700_000,
                    "y_nm": (i / 16) * 12_700_000,
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
    }
    let copied = {
        let project = session.project().unwrap();
        let items = Selection { symbols: project.symbols().iter().map(|s| s.id()).collect(), ..Selection::default() };
        session.execute(clipboard::COPY, &json!({"items": items, "expected_revision": session.revision()})).unwrap()["clipboard"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    for sheet_num in 2..=64 {
        session.apply(CREATE_SHEET, &json!({"name": format!("Sheet {sheet_num}"), "expected_revision": session.revision()})).unwrap();
    }
    let sheets: Vec<_> = session.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    for &sheet in &sheets[1..] {
        session
            .apply(clipboard::PASTE, &json!({"text": copied, "sheet": sheet.id(), "x_nm": 0, "y_nm": 0, "expected_revision": session.revision()}))
            .unwrap();
    }
    let snapshot = session.snapshot().unwrap();
    let instances: Vec<_> = snapshot.components().map(|c| c.id()).collect();
    assert_eq!(instances.len(), 4096);

    let revision = session.revision();
    let mut editor = OpenEditor { session, blocked: false };
    let params = json!({"instances": instances, "expected_revision": revision});
    let preview_req = json!({"method": "engine.execute", "params": {"command": PREVIEW_ADOPTION, "params": params, "inspect": false}});
    let preview = call_editor(&mut editor, &preview_req).unwrap();
    assert_eq!(preview["applied"], false);
    assert!(preview.get("next_note_offset").is_none());
    let expected_notes = json!([[{"revision": 2, "reason": "error_fix", "note": change.note}]]);
    assert_eq!(preview["publisher_notes"], expected_notes);
    let rows = preview["changes"].as_array().unwrap();
    assert_eq!(rows.len(), 4096);
    assert!(rows.iter().all(|row| row["history"] == 0 && row.get("change").is_none()));

    let mut apply_params = params;
    apply_params["preview"] = preview["preview"].clone();
    let apply_req = json!({"method": "engine.execute", "params": {"command": APPLY_ADOPTION, "params": apply_params, "inspect": false}});
    let applied = call_editor(&mut editor, &apply_req).unwrap();
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["publisher_notes"], expected_notes);
    assert_eq!(applied["changes"].as_array().unwrap().len(), 4096);
    assert!(applied["changes"].as_array().unwrap().iter().all(|row| row["history"] == 0 && row.get("change").is_none()));
    assert!(editor.session.snapshot().unwrap().components().all(|c| c.definition.revision() == 2));

    call_editor(&mut editor, &json!({"method": "engine.execute", "params": {"command": "edit.undo", "params": {}, "inspect": false}})).unwrap();
    assert!(editor.session.snapshot().unwrap().components().all(|c| c.definition.revision() == 1));
    call_editor(&mut editor, &json!({"method": "engine.execute", "params": {"command": "edit.redo", "params": {}, "inspect": false}})).unwrap();
    assert!(editor.session.snapshot().unwrap().components().all(|c| c.definition.revision() == 2));
}

fn check_adoption_dispatch(editor: &mut OpenEditor, request: &Value, before: &Arc<pcbcraft_engine::Project>, revision: u64) {
    use crate::live::{MAX_REPLY_BYTES, call_editor_with_commit_limit};
    for timed in [false, true] {
        for limit in [1, MAX_REPLY_BYTES] {
            let deny = || {
                assert_eq!(limit, MAX_REPLY_BYTES, "must check reply size before authorization");
                Err(Failure::new(ErrorCode::Cancelled, "grant denied"))
            };
            let result = if timed {
                #[cfg(target_arch = "wasm32")]
                continue;
                #[cfg(not(target_arch = "wasm32"))]
                crate::live::call_editor_with_commit_limit_timed(editor, request, limit, &mut crate::timing::EditorTiming::default(), deny)
            } else {
                call_editor_with_commit_limit(editor, request, limit, deny)
            };
            if limit == 1 {
                assert_eq!(result.unwrap_err().code(), ErrorCode::CapExceeded.as_str());
            } else if request["params"]["command"] == AVAILABLE_REVISIONS {
                assert!(result.unwrap()["instances"].is_array());
            } else {
                assert_eq!(result.unwrap_err().code(), "cancelled");
            }
            assert_refused_adoption_preserved(&mut editor.session, before, revision);
        }
    }
}

fn assert_refused_adoption_preserved(session: &mut Session, before: &Arc<pcbcraft_engine::Project>, revision: u64) {
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(before, &session.snapshot().unwrap()));
    for (command, text, forward) in
        [("edit.redo", "next redo", true), ("edit.undo", "next redo", false), ("edit.undo", "next undo", false), ("edit.redo", "next undo", true)]
    {
        session.apply(command, &Value::Null).unwrap();
        let action = session.take_local_history_step().unwrap();
        assert_eq!(action.forward, forward);
        assert_eq!(action.edit.downcast_ref::<&str>(), Some(&text));
    }
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(before, &session.snapshot().unwrap()));
}

/// Exercise the ordinary live ownership adapter without opening an OS window.
struct OpenEditor {
    session: Session,
    blocked: bool,
}
impl Editor for OpenEditor {
    /// All document operations share this session.
    fn session(&mut self) -> &mut Session {
        &mut self.session
    }
    /// Modal UI ownership is respected before query dispatch.
    fn refusal(&self, _: &str) -> Option<String> {
        self.blocked.then(|| "finish the dialog".into())
    }
    /// The fixture registers no window-only commands.
    fn window_commands(&self) -> Vec<Value> {
        vec![]
    }
    /// No window state is needed for document revision discovery.
    fn inspect(&self) -> Value {
        json!({})
    }
    /// Window-only operations remain outside this query.
    fn run_window_command(&mut self, _: &str, _: &Value) -> Result<(), Failure> {
        Err(Failure::new(ErrorCode::Unavailable, "not a window command"))
    }
}

/// Local footprint preview and apply are discoverable in MCP and return their full change record even with inspect:false.
#[test]
fn local_footprint_preview_and_apply_return_change_record_with_inspect_false() {
    let mut server = server();
    for command in [PREVIEW_LOCAL_FOOTPRINT, APPLY_LOCAL_FOOTPRINT] {
        let description = body(&call(&mut server, "describe_command", json!({"command":command})));
        assert_eq!(description["id"], command);
    }
    body(&call(&mut server, "execute", json!({"command":"project.new","params":{"create_board":true}})));
    body(&call(&mut server, "execute", json!({"command":pcbcraft_engine::PLACE_RESISTOR,"params":{"x_nm":0,"y_nm":0,"expected_revision":1}})));
    let project = body(&call(&mut server, "inspect_project", json!({})));
    let component = project["project"]["components"][0]["id"].as_str().unwrap().to_owned();
    let rev = project["revision"].as_u64().unwrap();
    let assign = call(
        &mut server,
        "execute",
        json!({
            "command": ASSIGN_FOOTPRINT,
            "params": {
                "component": component,
                "library": "basic-components",
                "definition": "resistor-0603",
                "definition_revision": 4,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": rev,
            }
        }),
    );
    assert_ne!(assign["isError"], true, "{assign}");
    let place = call(
        &mut server,
        "execute",
        json!({
            "command": PLACE_ASSIGNED_FOOTPRINT,
            "params": {"component": component, "x_nm": 0, "y_nm": 0, "expected_revision": rev + 1}
        }),
    );
    assert_ne!(place["isError"], true, "{place}");
    let placed = Session::default().libraries().footprint("basic-components", "resistor-0603", 4).unwrap();
    let mut draft = Item::from_footprint(&placed).unwrap();
    for primitive in draft.objects.values_mut() {
        if let Primitive::Pad { pad } = primitive
            && pad.number == "1"
        {
            pad.width_nm += 300_000;
        }
    }
    let preview = body(&call(
        &mut server,
        "execute",
        json!({
            "command": PREVIEW_LOCAL_FOOTPRINT,
            "params": {"part_instance": component, "item": draft, "expected_revision": rev + 2},
            "inspect": false,
        }),
    ));
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["part_instance"], component);
    assert!(preview["local_footprint"]["library"].as_str().unwrap().starts_with("project-"));
    assert!(preview["delta"].is_object());

    let applied = body(&call(
        &mut server,
        "execute",
        json!({
            "command": APPLY_LOCAL_FOOTPRINT,
            "params": {"part_instance": component, "item": draft, "expected_revision": rev + 2},
            "inspect": false,
        }),
    ));
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["revision"], rev + 3);
    assert!(applied["local_footprint"]["library"].as_str().unwrap().starts_with("project-"));
    assert!(applied["delta"].is_object());
}

/// Project-only symbol preview and apply are discoverable in MCP and return their full change record even with inspect:false.
#[test]
fn local_symbol_preview_and_apply_return_change_record_with_inspect_false() {
    let mut server = server();
    for command in [PREVIEW_LOCAL_SYMBOL, APPLY_LOCAL_SYMBOL] {
        let description = body(&call(&mut server, "describe_command", json!({"command":command})));
        assert_eq!(description["id"], command);
    }
    body(&call(&mut server, "execute", json!({"command":"project.new","params":{"create_board":false}})));
    body(&call(&mut server, "execute", json!({"command":pcbcraft_engine::PLACE_RESISTOR,"params":{"x_nm":0,"y_nm":0,"expected_revision":1}})));
    let project = body(&call(&mut server, "inspect_project", json!({})));
    let component = project["project"]["components"][0]["id"].as_str().unwrap().to_owned();
    let rev = project["revision"].as_u64().unwrap();
    let resistor = pcbcraft_engine::library::basic_components().symbol("resistor").unwrap();
    let mut draft = Item::from_symbol(resistor).unwrap();
    for primitive in draft.objects.values_mut() {
        if let Primitive::Pin { number, name, .. } = primitive
            && number == "1"
        {
            *name = Some("IN".into());
        }
    }
    let preview = body(&call(
        &mut server,
        "execute",
        json!({
            "command": PREVIEW_LOCAL_SYMBOL,
            "params": {"instances": [component], "item": draft, "expected_revision": rev},
            "inspect": false,
        }),
    ));
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["instances"][0]["part_instance"], component);
    assert!(preview["instances"][0]["local_part"].is_null());
    assert_eq!(preview["origin_symbol"], json!({"library":"basic-components","kind":"symbol","id":"resistor","revision":3}));
    assert!(preview["local_symbol"]["library"].as_str().unwrap().starts_with("project-"));
    assert_eq!(preview["delta"]["changed_pin_count"], 1);

    let applied = body(&call(
        &mut server,
        "execute",
        json!({
            "command": APPLY_LOCAL_SYMBOL,
            "params": {"instances": [component], "item": draft, "expected_revision": rev},
            "inspect": false,
        }),
    ));
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["revision"], rev + 1);
    assert!(applied["local_symbol"]["library"].as_str().unwrap().starts_with("project-"));
    assert_eq!(applied["origin_symbol"], json!({"library":"basic-components","kind":"symbol","id":"resistor","revision":3}));
    assert_eq!(applied["delta"]["changed_pin_count"], 1);
}
