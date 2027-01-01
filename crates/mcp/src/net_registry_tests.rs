//! Headless/live parity for the authored persistent-identity commands and their revision policy.

use super::{Backend, Failure, Headless};
use crate::live::{Editor, call_editor};
use pcbcraft_engine::{CONNECT_PINS, PLACE_RESISTOR, Session, nets, selection::Selection};
use serde_json::{Value, json};
use std::sync::Arc;

/// Physical via inspection is explicit, works with inspection suppressed, and is available
/// in a read-only headless session and through the same live command catalog.
#[test]
fn physical_via_contacts_share_live_and_read_only_headless_replies() {
    use pcbcraft_engine::{ADD_DRAWING, ADD_VIA, INITIALIZE_BOARD_SETUP, SessionScope, board::via_nets::INSPECT_VIA_CONTACTS};

    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({"create_board":true}));
    apply(&mut setup, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let board = setup.project().unwrap().board_target().unwrap().board;
    let outline = setup.project().unwrap().board_setup().unwrap().layers().iter().find(|layer| layer.name == "Board Outline").unwrap().id;
    let point = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
    apply(
        &mut setup,
        ADD_DRAWING,
        json!({"board":board,"layer":outline,"closed":true,
        "points":[point(0,0),point(10_000_000,0),point(10_000_000,10_000_000),point(0,10_000_000)]}),
    );
    apply(&mut setup, ADD_VIA, json!({"board":board,"at":point(5_000_000,5_000_000),"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let via = setup.project().unwrap().boards().next().unwrap().vias()[0].id;
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_scope(SessionScope::ReadOnly, Some(snapshot.clone()));
    let mut session = Session::default();
    session.open_snapshot(snapshot);
    let mut live = OpenEditor { session, blocked: false };
    let catalog = call_editor(&mut live, &json!({"method":"engine.commands","params":{}})).unwrap();
    assert!(catalog.as_array().unwrap().iter().any(|row| row["id"] == INSPECT_VIA_CONTACTS));
    let revision = live.session.revision();
    let params = json!({"command":INSPECT_VIA_CONTACTS,"inspect":false,"params":{"board":board,"vias":[via],"expected_revision":revision}});
    let reply = call_editor(&mut live, &json!({"method":"engine.execute","params":params})).unwrap();
    assert_eq!(reply, headless.call("engine.execute", params).unwrap());
    assert_eq!(reply["vias"], json!([{"id":via,"connected_to_pad":false}]));
    assert_eq!(live.session.revision(), revision);
}

/// Catalog edits and explicit-class reads share live/headless authority, including modal refusal,
/// query results with inspection disabled, stale revisions and the editor's ordinary Undo history.
#[test]
fn net_class_commands_share_live_and_headless_revision_and_query_behavior() {
    use pcbcraft_engine::net_classes as classes;
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({}));
    apply(&mut setup, classes::CREATE, json!({"name":"Power","rules":{"clearance_nm":500_000}}));
    let id = setup.project().unwrap().net_classes().definitions[0].id;
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live_session = Session::default();
    live_session.open_snapshot(snapshot.clone());
    let mut editor = OpenEditor { session: live_session, blocked: false };
    let catalog = headless.call("engine.commands", json!({})).unwrap();
    for command in [classes::CREATE, classes::UPDATE, classes::REMOVE, classes::INSPECT, classes::RESOLVE] {
        assert!(catalog.as_array().unwrap().iter().any(|entry| entry["id"] == command));
    }
    let revision = editor.session.revision();
    let edit = json!({"command":classes::UPDATE,"inspect":false,"params":{"class":id,"name":"Supply","rules":{"clearance_nm":700_000},"expected_revision":revision}});
    editor.blocked = true;
    assert!(call_editor(&mut editor, &json!({"method":"engine.execute","params":edit})).unwrap_err().message().contains("dialog"));
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    editor.blocked = false;
    let live = call_editor(&mut editor, &json!({"method":"engine.execute","params":edit})).unwrap();
    assert_eq!(live, headless.call("engine.execute", edit.clone()).unwrap());
    assert!(call_editor(&mut editor, &json!({"method":"engine.execute","params":edit})).is_err());
    assert!(headless.call("engine.execute", edit).is_err());
    let saved = editor.session.snapshot().unwrap();
    for params in [
        json!({"command":classes::INSPECT,"inspect":false,"params":{}}),
        json!({"command":classes::RESOLVE,"inspect":false,"params":{"classes":[id],"other_classes":[]}}),
    ] {
        let live = call_editor(&mut editor, &json!({"method":"engine.execute","params":params})).unwrap();
        assert_eq!(live, headless.call("engine.execute", params).unwrap());
        assert!(live.get("net_classes").is_some() || live.get("resolution").is_some());
    }
    assert!(Arc::ptr_eq(&saved, &editor.session.snapshot().unwrap()));
    call_editor(&mut editor, &json!({"method":"engine.execute","params":{"command":"edit.undo","params":{}}})).unwrap();
    assert_eq!(editor.session.project().unwrap().net_classes(), snapshot.net_classes());
    assert!(editor.session.project().unwrap().board_target().is_none());
}

/// Part-group edits and membership reads behave the same in the live editor and headless,
/// including queries with inspection disabled and the editor's ordinary Undo history.
#[test]
fn part_group_commands_share_live_and_headless_behavior() {
    use pcbcraft_engine::part_groups as groups;
    let mut setup = circuit(2);
    let part_instance = setup.project().unwrap().part_instance_addresses().next().unwrap();
    apply(&mut setup, groups::CREATE, json!({"name":"Power"}));
    let group = setup.project().unwrap().part_groups().groups[0].id;
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut session = Session::default();
    session.open_snapshot(snapshot.clone());
    let mut editor = OpenEditor { session, blocked: false };
    let catalog = headless.call("engine.commands", json!({})).unwrap();
    for command in
        [groups::CREATE, groups::UPDATE, groups::REMOVE, groups::INSPECT, groups::SET_GROUPS, groups::INSPECT_GROUPS, groups::FIND_GROUP_CANDIDATES]
    {
        assert!(catalog.as_array().unwrap().iter().any(|entry| entry["id"] == command));
    }
    let run = |editor: &mut OpenEditor, headless: &mut Headless, request: Value| {
        let live = call_editor(editor, &json!({"method":"engine.execute","params":request})).unwrap();
        assert_eq!(live, headless.call("engine.execute", request).unwrap());
        live
    };
    let report = run(&mut editor, &mut headless, json!({"command":groups::INSPECT,"inspect":false,"params":{}}));
    assert!(report.get("project").is_none());
    assert_eq!(report["part_groups"]["groups"][0]["id"], json!(group));
    let revision = editor.session.revision();
    let edit =
        json!({"command":groups::SET_GROUPS,"inspect":false,"params":{"part_instance":part_instance,"groups":[group],"expected_revision":revision}});
    run(&mut editor, &mut headless, edit);
    let query = json!({"command":groups::INSPECT_GROUPS,"inspect":false,"params":{}});
    let report = run(&mut editor, &mut headless, query);
    assert_eq!(report["part_instance_memberships"], json!([{"part_instance":part_instance,"groups":[group]}]));
    let revision = editor.session.revision();
    let query = json!({"command":groups::FIND_GROUP_CANDIDATES,"inspect":false,"params":{"field":"Rating","pattern":"*"}});
    let preview = run(&mut editor, &mut headless, query);
    assert!(preview.get("project").is_none());
    assert!(preview["candidates"].is_array());
    assert_eq!((preview["revision"].clone(), editor.session.revision()), (json!(revision), revision));
    call_editor(&mut editor, &json!({"method":"engine.execute","params":{"command":"edit.undo","params":{}}})).unwrap();
    assert_eq!(
        pcbcraft_engine::persistence::encode_documents(editor.session.snapshot().unwrap()).unwrap(),
        pcbcraft_engine::persistence::encode_documents(snapshot).unwrap()
    );
}

/// The inter-sheet overview filters by sheet in both live and headless mode with inspection
/// disabled, and leaves the live snapshot, revision and Undo history untouched.
#[test]
fn sheet_overview_is_shared_by_live_and_headless_clients() {
    use pcbcraft_engine::{net_labels, sheets};
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({}));
    apply(&mut setup, sheets::CREATE_SHEET, json!({"name":"Bus"}));
    apply(&mut setup, sheets::CREATE_SHEET, json!({"name":"Other Bus"}));
    let targets = setup.project().unwrap().page_order();
    for (name, sheets, x_nm) in [("CAN_H", [targets[0], targets[1]], 0), ("CAN_L", [targets[0], targets[2]], 25_400_000)] {
        for sheet in sheets {
            apply(&mut setup, PLACE_RESISTOR, json!({"sheet":sheet.id(),"x_nm":x_nm,"y_nm":0}));
            let projection = setup.project().unwrap().for_sheet(sheet).unwrap();
            let pin = projection.symbols().last().unwrap().terminals()[0];
            let at = projection.terminal_position(pin).unwrap();
            apply(&mut setup, net_labels::ADD, json!({"sheet":sheet.id(),"name":name,"style":"global","x_nm":at.x_nm,"y_nm":at.y_nm}));
        }
    }
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut session = Session::default();
    session.open_snapshot(snapshot.clone());
    let mut editor = OpenEditor { session, blocked: false };
    let catalog = headless.call("engine.commands", json!({})).unwrap();
    assert!(catalog.as_array().unwrap().iter().any(|entry| entry["id"] == nets::SHEET_OVERVIEW));
    let revision = editor.session.revision();
    for (params, expected) in [(json!({}), &[("CAN_H", [1, 2]), ("CAN_L", [1, 3])][..]), (json!({"sheet":targets[1].id()}), &[("CAN_H", [1, 2])][..])]
    {
        let request = json!({"command":nets::SHEET_OVERVIEW,"inspect":false,"params":params});
        let live = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap();
        assert_eq!(live, headless.call("engine.execute", request).unwrap());
        assert!(live.get("project").is_none());
        let nets = live["sheet_overview"]["nets"].as_array().unwrap();
        assert_eq!(nets.len(), expected.len());
        for (net, (name, pages)) in nets.iter().zip(expected) {
            assert_eq!(net["name"], *name);
            let actual_pages: Vec<_> = net["sheets"].as_array().unwrap().iter().map(|sheet| sheet["page"].clone()).collect();
            assert_eq!(actual_pages, pages.map(|page| json!(page)));
        }
    }
    let unknown = json!({"command":nets::SHEET_OVERVIEW,"inspect":false,"params":{"sheet":"6f1c2b9e-0000-4000-8000-000000000001"}});
    let live_error = call_editor(&mut editor, &json!({"method":"engine.execute","params":unknown})).unwrap_err();
    assert_eq!(live_error, headless.call("engine.execute", unknown).unwrap_err());
    assert_eq!(live_error.code(), "not_found");
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    assert_eq!(editor.session.revision(), revision);
    assert!(!editor.session.available("edit.undo"));
}

/// Over MCP, `nets.sheet_overview` omits an unmatched parent label from the crossing links until
/// a matching global label appears on the child. It also omits the editor's navigation fields.
#[test]
fn sheet_overview_mcp_reports_only_crossing_via_links() {
    use pcbcraft_engine::{
        DRAW_WIRE, hierarchy, net_labels,
        schematic::{Point, WireEndpoint},
    };
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({}));
    let parent = setup.project().unwrap().sheet_target();
    apply(&mut setup, hierarchy::CREATE_CHILD, json!({"name":"Power","x_nm":0,"y_nm":0}));
    let child = setup.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut setup, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"SIGNAL","direction":"input","x_nm":0,"y_nm":0}));
    let id = setup.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    let mut terminals = Vec::new();
    for sheet in [parent, child] {
        apply(&mut setup, PLACE_RESISTOR, json!({"sheet":sheet.id(),"x_nm":10_000_000,"y_nm":0}));
        let projection = setup.project().unwrap().for_sheet(sheet).unwrap();
        let terminal = projection.symbols()[0].terminals()[0];
        let endpoint = if sheet == parent { WireEndpoint::SheetPin(id) } else { WireEndpoint::Label(id) };
        let from = projection.terminal_position(terminal).unwrap();
        let to = projection.endpoint_position(endpoint).unwrap();
        let bends = if from.x_nm != to.x_nm && from.y_nm != to.y_nm { vec![Point { x_nm: from.x_nm, y_nm: to.y_nm }] } else { vec![] };
        apply(&mut setup, DRAW_WIRE, json!({"sheet":sheet.id(),"from":terminal.inspect(),"to":endpoint.inspect(),"bends":bends,"auto_heal":false}));
        terminals.push(terminal);
    }
    let parent_at = setup.project().unwrap().for_sheet(parent).unwrap().terminal_position(terminals[0]).unwrap();
    apply(
        &mut setup,
        net_labels::ADD,
        json!({"sheet":parent.id(),"name":"PARENT_ONLY","style":"global","x_nm":parent_at.x_nm,"y_nm":parent_at.y_nm}),
    );

    let mut headless = Headless::with_project(setup.snapshot().unwrap());
    let request = json!({"command":nets::SHEET_OVERVIEW,"inspect":false,"params":{}});
    let unmatched = headless.call("engine.execute", request.clone()).unwrap();
    let sheets = &unmatched["sheet_overview"]["nets"][0]["sheets"];
    assert_eq!(sheets[0]["via"], json!(["sheet_pin"]));
    assert_eq!(sheets[1]["via"], json!(["hierarchical_label"]));
    for sheet in sheets.as_array().unwrap() {
        assert!(sheet.get("endpoints").is_none() && sheet.get("navigation_anchor").is_none(), "{sheet}");
    }

    let child_at = setup.project().unwrap().for_sheet(child).unwrap().terminal_position(terminals[1]).unwrap();
    apply(&mut setup, net_labels::ADD, json!({"sheet":child.id(),"name":"PARENT_ONLY","style":"global","x_nm":child_at.x_nm,"y_nm":child_at.y_nm}));
    let mut headless = Headless::with_project(setup.snapshot().unwrap());
    let matched = headless.call("engine.execute", request).unwrap();
    let sheets = &matched["sheet_overview"]["nets"][0]["sheets"];
    assert_eq!(sheets[0]["via"], json!(["global_label", "sheet_pin"]));
    assert_eq!(sheets[1]["via"], json!(["global_label", "hierarchical_label"]));
}

/// Bulk complete sets, dry-run reports and one-step undo are identical in live/headless MCP.
/// The live fixture exercises the editor adapter, not an OS-window rendering test.
#[test]
fn bulk_class_commands_keep_live_headless_preview_and_undo_parity() {
    use pcbcraft_engine::{command_api::COMMAND_API_VERSION, net_classes, part_groups};
    let mut setup = circuit(4);
    apply(&mut setup, CONNECT_PINS, json!({"from":{"symbol":"symbol-4","terminal":"1"},"to":{"symbol":"symbol-5","terminal":"1"}}));
    apply(&mut setup, net_classes::CREATE, json!({"name":"PWR","rules":{}}));
    apply(&mut setup, part_groups::CREATE, json!({"name":"Power"}));
    let project = setup.snapshot().unwrap();
    let class = project.net_classes().definitions[0].id;
    let group = project.part_groups().groups[0].id;
    let registry = project.inspect_net_registry().unwrap();
    let targets: Vec<_> = registry["nets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| json!({"target":{"kind":"derived","anchor":row["anchor"]},"classes":[class]}))
        .collect();
    assert_eq!(targets.len(), 2);
    let instances: Vec<_> = project.part_instance_addresses().map(|address| json!({"part_instance":address,"groups":[group]})).collect();
    let bytes = pcbcraft_engine::persistence::encode_documents(project.clone()).unwrap();
    let mut headless = Headless::with_project(project.clone());
    let mut session = Session::default();
    session.open_snapshot(project.clone());
    let mut editor = OpenEditor { session, blocked: false };
    let run = |editor: &mut OpenEditor, headless: &mut Headless, request: Value| {
        let live = call_editor(editor, &json!({"method":"engine.execute","params":request})).unwrap();
        assert_eq!(live, headless.call("engine.execute", request).unwrap());
        live
    };
    for (command, field, entries) in
        [(nets::SET_CLASSES_BULK, "targets", json!(targets)), (part_groups::SET_GROUPS_BULK, "part_instances", json!(instances))]
    {
        let mut params = json!({"expected_revision":editor.session.revision(),"dry_run":true});
        params[field] = entries;
        for inspect in [false, true] {
            let request = json!({"command":command,"version":COMMAND_API_VERSION,"params":params,"inspect":inspect});
            let preview = run(&mut editor, &mut headless, request);
            assert!(preview["assignments"].is_array());
            assert!(Arc::ptr_eq(&project, &editor.session.snapshot().unwrap()));
        }
        editor.blocked = true;
        assert!(
            call_editor(&mut editor, &json!({"method":"engine.execute","params":{"command":command,"params":params}}))
                .unwrap_err()
                .message()
                .contains("dialog")
        );
        editor.blocked = false;
        params["dry_run"] = json!(false);
        let revision = editor.session.revision();
        run(&mut editor, &mut headless, json!({"command":command,"params":params,"inspect":false}));
        assert_eq!(editor.session.revision(), revision + 1);
        let changed = editor.session.snapshot().unwrap();
        let changed_bytes = pcbcraft_engine::persistence::encode_documents(changed.clone()).unwrap();
        let inspect_before = editor.session.inspect();
        let stale = json!({"command":command,"inspect":false,"params":params});
        let mut invalid = stale.clone();
        invalid["params"]["expected_revision"] = json!(revision + 1);
        invalid["params"][field].as_array_mut().unwrap().push(json!({}));
        for (request, code) in [(stale, "stale_revision"), (invalid, "invalid_params")] {
            let reply = remote_tool(&mut editor, &request);
            assert_eq!(reply, crate::tools::call_tool(&mut headless, "execute", &request, None));
            assert_eq!(reply["isError"], true);
            assert_eq!(reply["structuredContent"]["error"]["code"], code, "{reply}");
            assert!(Arc::ptr_eq(&changed, &editor.session.snapshot().unwrap()));
            assert_eq!(pcbcraft_engine::persistence::encode_documents(editor.session.snapshot().unwrap()).unwrap(), changed_bytes);
            assert_eq!(editor.session.inspect(), inspect_before);
            assert_eq!(headless.call("project.inspect", json!({})).unwrap(), inspect_before);
        }
        run(&mut editor, &mut headless, json!({"command":"edit.undo","params":{},"inspect":false}));
        assert_eq!(pcbcraft_engine::persistence::encode_documents(editor.session.snapshot().unwrap()).unwrap(), bytes);
    }
}

/// A small synthetic budget accepts the exact encoded frame and refuses one byte less;
/// neither outcome mutates the project, and the refusal survives typed control decoding.
#[test]
fn live_assignment_preview_checks_the_encoded_reply_boundary() {
    use pcbcraft_engine::part_groups;
    let mut setup = circuit(4);
    apply(&mut setup, part_groups::CREATE, json!({"name":"Power"}));
    let project = setup.snapshot().unwrap();
    let part = project.part_instance_addresses().next().unwrap();
    let group = project.part_groups().groups[0].id;
    let mut session = Session::default();
    session.open_snapshot(project.clone());
    let mut editor = OpenEditor { session, blocked: false };
    let revision = editor.session.revision();
    let params = json!({"command":part_groups::SET_GROUPS_BULK,"inspect":false,"params":{
        "expected_revision":revision,"dry_run":true,"part_instances":[{"part_instance":part,"groups":[group]}],
    }});
    let mut headless = Headless::with_project(project.clone());
    let expected = headless.call("engine.execute", params.clone()).unwrap();
    let reply = remote_tool(&mut editor, &params);
    assert_ne!(reply["isError"], true);
    assert_eq!(serde_json::from_str::<Value>(reply["content"][0]["text"].as_str().unwrap()).unwrap(), expected);
    let request = json!({"method":"engine.execute","params":params});
    let exact = serde_json::to_vec(&json!({"result":expected})).unwrap().len();
    let run = |editor: &mut OpenEditor, budget| crate::live::call_editor_with_preview_budget(editor, &request, budget);
    assert_eq!(run(&mut editor, exact).unwrap(), expected);
    let refused = run(&mut editor, exact - 1).unwrap_err();
    assert_eq!(refused.code(), "cap_exceeded");
    assert_eq!(refused.details()["max_reply_bytes"], exact - 1);
    // The timed live path checks the same boundary, for bulk and single-part previews alike.
    let single = json!({"command":part_groups::SET_GROUPS,"inspect":false,"params":{
        "expected_revision":revision,"dry_run":true,"part_instance":part,"groups":[group],
    }});
    for request in [request.clone(), json!({"method":"engine.execute","params":single})] {
        let expected = headless.call("engine.execute", request["params"].clone()).unwrap();
        let exact = serde_json::to_vec(&json!({"result":expected})).unwrap().len();
        let timed = |editor: &mut OpenEditor, budget| {
            let mut timing = crate::timing::EditorTiming::default();
            let result =
                crate::live::call_editor_with_commit_limit_timed(editor, &request, budget, &mut timing, || panic!("preview requested a commit"));
            assert!(timing.reply_size_check_ns > 0);
            result
        };
        assert_eq!(timed(&mut editor, exact).unwrap(), expected);
        let refused = timed(&mut editor, exact - 1).unwrap_err();
        assert_eq!(refused.code(), "cap_exceeded");
        assert_eq!(refused.details()["max_reply_bytes"], exact - 1);
    }
    let wire_refusal = remote_reply(&params, |authenticated| {
        let failure = crate::live::call_editor_with_preview_budget(&mut editor, authenticated, exact - 1).unwrap_err();
        json!({"error":failure.message(),"code":failure.code(),"details":failure.details()})
    });
    assert_eq!(wire_refusal["isError"], true);
    assert_eq!(wire_refusal["structuredContent"]["error"], refused.to_json());
    assert_eq!(wire_refusal["content"][0]["text"], refused.message());
    assert_eq!(editor.session.revision(), revision);
    assert!(Arc::ptr_eq(&project, &editor.session.snapshot().unwrap()));
}

/// The live request limit is enforced before sending a frame or dispatching any assignment.
#[test]
fn oversized_assignment_request_is_refused_before_live_dispatch() {
    use craft_control::loopback::{Listener, Token};
    use std::{io::ErrorKind, time::Duration};
    let token = Token::generate().unwrap();
    let listener = Listener::bind(0).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut remote = crate::live::Remote::new(listener.port().unwrap(), token.secret()).unwrap();
    let row = json!({
        "target": {
            "kind": "persistent",
            "project": "00000000-0000-0000-0000-000000000001",
            "scope": {"kind": "schematic", "id": "00000000-0000-0000-0000-000000000001"},
            "net": "00000000-0000-0000-0000-000000000002",
        },
        "classes": [],
    });
    let request = json!({"command":nets::SET_CLASSES_BULK,"inspect":false,"params":{"targets":vec![row;400],"dry_run":true}});
    let first = json!({"token":token.secret(),"method":"engine.execute","params":request});
    let size = serde_json::to_vec(&first).unwrap().len();
    assert!(size > 65_536);
    let reply = crate::tools::call_tool(&mut remote, "execute", &request, None);
    assert_eq!(reply["isError"], true);
    let expected = format!("first control request is {size} bytes, over the 65536-byte limit");
    assert!(reply["content"][0]["text"].as_str().unwrap().contains(&expected), "{reply}");
    assert!(matches!(listener.accept(Duration::from_secs(1)), Err(error) if error.kind() == ErrorKind::WouldBlock));
}

/// An IPC-2152 chart request that exceeds the 64 KiB live MCP first-frame limit is refused
/// before reaching the editor with `connection_failed` and the byte-limit error.
#[test]
fn oversized_ipc2152_chart_request_is_refused_before_live_dispatch() {
    use craft_control::loopback::{Listener, Token};
    use std::{io::ErrorKind, time::Duration};
    let token = Token::generate().unwrap();
    let listener = Listener::bind(0).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut remote = crate::live::Remote::new(listener.port().unwrap(), token.secret()).unwrap();
    let rows: Vec<Value> = (1..=4096).map(|i| json!({"layer_class":"outer","thickness_nm":35_000,"width_nm":i * 1_000,"capacity_a":"1"})).collect();
    let request = json!({
        "command": "pcb.analyze_track_capacity",
        "inspect": false,
        "params": {
            "target": {
                "kind": "persistent",
                "project": "00000000-0000-0000-0000-000000000001",
                "scope": {"kind": "board", "id": "00000000-0000-0000-0000-000000000001"},
                "net": "00000000-0000-0000-0000-000000000002",
            },
            "current": {"value": "1", "unit": "A"},
            "temperature_rise": {"value": "10", "unit": "K"},
            "method": {
                "name": "ipc2152_v1",
                "chart_file": {
                    "source": "fictional-oversized-chart",
                    "rise_k": "10",
                    "rows": rows,
                },
            },
        },
    });
    let first = json!({"token":token.secret(),"method":"engine.execute","params":request});
    let size = serde_json::to_vec(&first).unwrap().len();
    assert!(size > 65_536);
    let reply = crate::tools::call_tool(&mut remote, "execute", &request, None);
    assert_eq!(reply["isError"], true);
    let text = reply["content"][0]["text"].as_str().unwrap();
    let expected = format!("first control request is {size} bytes, over the 65536-byte limit");
    assert!(text.contains(&expected), "{reply}");
    let detail: Value = serde_json::from_str(reply["content"][1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(detail["error"]["code"], "connection_failed");
    assert!(matches!(listener.accept(Duration::from_secs(1)), Err(error) if error.kind() == ErrorKind::WouldBlock));
}

/// Exercise both assignment commands through the authenticated live tool on a large reopened
/// fixture, logging round-trip timings for diagnostics and verifying each request fits the real frame.
#[test]
fn live_assignment_commands_complete_bounded_batches_on_a_large_saved_project() {
    use pcbcraft_engine::{
        net_classes, net_labels, part_groups,
        persistence::{decode_documents, encode_documents},
        sheets::CREATE_SHEET,
    };
    use std::time::Instant;
    const COUNT: usize = 512;
    const BATCH: usize = 128;
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({"create_board":true}));
    for index in 0..COUNT {
        apply(&mut setup, PLACE_RESISTOR, json!({"x_nm":(index%32) as i64*30_480_000,"y_nm":(index/32) as i64*30_480_000}));
        if index % 32 == 31 {
            setup.open_snapshot(setup.snapshot().unwrap());
        }
    }
    for bank in 1..4 {
        apply(&mut setup, CREATE_SHEET, json!({"name":format!("Bank {bank}")}));
    }
    let sheets: Vec<_> = setup.project().unwrap().sheets().map(|sheet| sheet.target.id()).collect();
    for (bank, sheet) in sheets.into_iter().enumerate() {
        for index in 0..BATCH {
            apply(
                &mut setup,
                net_labels::ADD,
                json!({"sheet":sheet,"name":format!("BANK_{bank}_{index}"),"style":"local","x_nm":index as i64*2_540_000,"y_nm":-30_480_000}),
            );
        }
        setup.open_snapshot(setup.snapshot().unwrap());
    }
    apply(&mut setup, net_classes::CREATE, json!({"name":"Signal","rules":{}}));
    apply(&mut setup, part_groups::CREATE, json!({"name":"Assembly"}));
    let saved = encode_documents(setup.snapshot().unwrap()).unwrap();
    let project = decode_documents(&saved).unwrap();
    let registry = project.inspect_net_registry().unwrap();
    let rows = registry["nets"].as_array().unwrap();
    assert_eq!(rows.iter().filter(|row| row["id"].is_string()).count(), COUNT);
    assert_eq!(project.part_instance_addresses().count(), COUNT);
    let class = project.net_classes().definitions[0].id;
    let group = project.part_groups().groups[0].id;
    let expected_nets: Vec<_> = rows.iter().filter(|row| row["id"].is_string()).take(BATCH).map(|row| row["id"].clone()).collect();
    let nets: Vec<_> = rows
        .iter()
        .filter(|row| row["id"].is_string())
        .take(BATCH)
        .map(|row| json!({"target":{"kind":"derived","anchor":row["anchor"]},"classes":[class]}))
        .collect();
    let parts: Vec<_> = project.part_instance_addresses().take(BATCH).map(|id| json!({"part_instance":id,"groups":[group]})).collect();
    let mut session = Session::default();
    session.open_snapshot(project.clone());
    let mut editor = OpenEditor { session, blocked: false };
    let one_persistent =
        json!({"target":{"kind":"persistent","project":project.id(),"scope":project.net_scope(),"net":expected_nets[0]},"classes":[class]});
    for (command, mut params, count) in [
        (nets::SET_CLASSES, nets[0].clone(), 1),
        (nets::SET_CLASSES_BULK, json!({"targets":[one_persistent]}), 1),
        (nets::SET_CLASSES_BULK, json!({"targets":nets}), BATCH),
        (part_groups::SET_GROUPS_BULK, json!({"part_instances":parts}), BATCH),
    ] {
        let revision = editor.session.revision();
        let before = editor.session.snapshot().unwrap();
        params["expected_revision"] = json!(revision);
        params["dry_run"] = json!(true);
        let mut request = json!({"command":command,"inspect":false,"params":params});
        let envelope = json!({"token":"0".repeat(64),"method":"engine.execute","params":request});
        assert!(serde_json::to_vec(&envelope).unwrap().len() <= 65_536);
        let start = Instant::now();
        let preview = remote_tool(&mut editor, &request);
        eprintln!("{command} preview took {:?}", start.elapsed());
        assert!(preview.get("isError").is_none(), "{preview}");
        let report: Value = serde_json::from_str(preview["content"][0]["text"].as_str().unwrap()).unwrap();
        let assignments = report["assignments"].as_array().unwrap();
        assert_eq!(assignments.len(), count);
        for (index, assignment) in assignments.iter().enumerate() {
            assert_eq!(assignment["before"], json!([]));
            if matches!(command, nets::SET_CLASSES | nets::SET_CLASSES_BULK) {
                assert_eq!(assignment["after"], json!([{"class":class,"origin":expected_nets[index]}]));
            } else {
                assert_eq!(assignment["after"], json!([group]));
            }
        }
        assert_eq!(editor.session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &editor.session.snapshot().unwrap()));
        request["params"]["dry_run"] = json!(false);
        let start = Instant::now();
        let edit = remote_tool(&mut editor, &request);
        eprintln!("{command} edit took {:?}", start.elapsed());
        assert!(edit.get("isError").is_none(), "{edit}");
        assert_eq!(editor.session.revision(), revision + 1);
        // The unchanged single row exercises the chooser's early-exit path on this large fixture.
        if count == 1 {
            let applied = editor.session.snapshot().unwrap();
            request["params"]["expected_revision"] = json!(revision + 1);
            let start = Instant::now();
            let noop = remote_tool(&mut editor, &request);
            eprintln!("{command} no-op took {:?}", start.elapsed());
            assert!(noop.get("isError").is_none(), "{noop}");
            assert_eq!(editor.session.revision(), revision + 1);
            assert!(Arc::ptr_eq(&applied, &editor.session.snapshot().unwrap()));
        }
        assert!(remote_tool(&mut editor, &json!({"command":"edit.undo","inspect":false,"params":{}})).get("isError").is_none());
        assert_eq!(encode_documents(editor.session.snapshot().unwrap()).unwrap(), saved);
    }
}

/// Matching-group edits and reads have live/headless parity: discovery, their own reports with
/// inspection disabled, dry runs, named refusals in `details.reason`, modal refusal, stale
/// revisions and the editor's ordinary Undo history.
#[test]
fn matching_group_commands_share_live_and_headless_behavior() {
    for board in [true, false] {
        check_matching_group_commands(board);
    }
}

/// Run the group commands live and headless, on a board or in a schematic-only project.
fn check_matching_group_commands(board: bool) {
    use pcbcraft_engine::board::matching_groups as groups;
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({"create_board":board}));
    for (index, name) in ["RXD0", "RX_CLK"].into_iter().enumerate() {
        apply(&mut setup, pcbcraft_engine::net_labels::ADD, json!({"name":name,"style":"local","x_nm":index as i64 * 2_540_000,"y_nm":0}));
    }
    let nets: Vec<Value> = setup.inspect()["project"]["net_registry"]["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| json!({"kind":"net","net":record["id"]}))
        .collect();
    assert_eq!(nets.len(), 2);
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut session = Session::default();
    session.open_snapshot(snapshot.clone());
    let mut editor = OpenEditor { session, blocked: false };
    let catalog = headless.call("engine.commands", json!({})).unwrap();
    for command in [groups::CREATE, groups::UPDATE, groups::REMOVE, groups::INSPECT] {
        assert!(catalog.as_array().unwrap().iter().any(|entry| entry["id"] == command), "{command}");
    }
    let live_catalog = call_editor(&mut editor, &json!({"method":"engine.commands","params":{}})).unwrap();
    assert!(live_catalog.as_array().unwrap().iter().any(|entry| entry["id"] == groups::CREATE));
    let run = |editor: &mut OpenEditor, headless: &mut Headless, request: Value| {
        let live = call_editor(editor, &json!({"method":"engine.execute","params":request}));
        let other = headless.call("engine.execute", request);
        match (live, other) {
            (Ok(live), Ok(mut other)) => {
                // Each session allocates its own provisional create UUID; the rest must agree.
                other["matching_group"]["id"] = live["matching_group"]["id"].clone();
                assert_eq!(live, other);
                Ok(live)
            }
            (Err(live), Err(other)) => {
                assert_eq!((live.code(), live.details()), (other.code(), other.details()));
                Err(live)
            }
            (live, other) => panic!("{live:?} != {other:?}"),
        }
    };
    let revision = editor.session.revision();
    let params = json!({"expected_revision":revision,"name":"RGMII RX","members":nets,"reference":nets[1],
        "tolerance":{"kind":"relative_to_reference","length_nm":1_000_000}});
    let mut dry = params.clone();
    dry["dry_run"] = json!(true);
    let preview = run(&mut editor, &mut headless, json!({"command":groups::CREATE,"inspect":false,"params":dry})).unwrap();
    assert_eq!((preview["revision"].clone(), preview["dry_run"].clone()), (json!(revision), json!(true)));
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    let mut invalid = params.clone();
    invalid["members"] = json!([nets[0], nets[0]]);
    let refused = run(&mut editor, &mut headless, json!({"command":groups::CREATE,"inspect":false,"params":invalid})).unwrap_err();
    assert_eq!((refused.code(), refused.details()["reason"].clone()), ("invalid_params", json!("duplicate_member")));
    editor.blocked = true;
    assert!(call_editor(&mut editor, &json!({"method":"engine.execute","params":{"command":groups::CREATE,"params":params}})).is_err());
    editor.blocked = false;
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    let live =
        call_editor(&mut editor, &json!({"method":"engine.execute","params":{"command":groups::CREATE,"inspect":false,"params":params}})).unwrap();
    assert_eq!(live["revision"], json!(revision + 1));
    let id = live["matching_group"]["id"].clone();
    let stale = call_editor(&mut editor, &json!({"method":"engine.execute","params":{"command":groups::CREATE,"params":params}})).unwrap_err();
    assert_eq!(stale.code(), "stale_revision");
    let listed =
        call_editor(&mut editor, &json!({"method":"engine.execute","params":{"command":groups::INSPECT,"inspect":false,"params":{}}})).unwrap();
    assert_eq!(listed["board"].is_null(), !board);
    assert_eq!(listed["matching_groups"][0]["id"], id);
    let owner = |editor: &OpenEditor| {
        let project = editor.session.inspect()["project"].clone();
        if board { project["boards"][0].clone() } else { project }
    };
    assert_eq!(owner(&editor)["matching_groups"], listed["matching_groups"]);
    assert_eq!(listed["matching_groups"][0]["members"].as_array().unwrap().len(), 2);
    let mut reader = Headless::with_scope(pcbcraft_engine::SessionScope::ReadOnly, editor.session.snapshot());
    let read = reader.call("engine.execute", json!({"command":groups::INSPECT,"inspect":false,"params":{"group":id}})).unwrap();
    assert_eq!(read["matching_group"]["id"], id);
    let refused =
        reader.call("engine.execute", json!({"command":groups::REMOVE,"params":{"expected_revision":revision + 1,"group":id}})).unwrap_err();
    assert_eq!(refused.code(), "out_of_scope");
    call_editor(&mut editor, &json!({"method":"engine.execute","params":{"command":"edit.undo","params":{}}})).unwrap();
    assert!(owner(&editor).get("matching_groups").is_none());
}

/// Model the real live adapter's ownership/refusal boundary without opening an OS window.
struct OpenEditor {
    session: Session,
    blocked: bool,
}
impl Editor for OpenEditor {
    /// Live commands share this exact session and undo history.
    fn session(&mut self) -> &mut Session {
        &mut self.session
    }
    /// A modal owner prevents authored commands before dispatch.
    fn refusal(&self, _: &str) -> Option<String> {
        self.blocked.then(|| "finish the dialog".into())
    }
    /// This fixture exposes document commands only.
    fn window_commands(&self) -> Vec<Value> {
        vec![]
    }
    /// Window presentation is independent from document inspection.
    fn inspect(&self) -> Value {
        json!({})
    }
    /// No document command may fall through to a window handler.
    fn run_window_command(&mut self, _: &str, _: &Value) -> Result<(), crate::Failure> {
        Err("not a window command".into())
    }
}

/// Keep original fixture authoring on the ordinary shared command path.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    if !matches!(command, "project.new" | "project.rename" | "edit.undo" | "edit.redo") {
        params["expected_revision"] = json!(session.revision());
    }
    session.apply(command, &params).unwrap();
}

/// MCP preserves typed removal references and readable messages on live and headless paths.
#[test]
fn part_group_removal_refusals_keep_structured_references_through_mcp() {
    use pcbcraft_engine::part_groups as groups;
    let mut setup = circuit(2);
    apply(&mut setup, groups::CREATE, json!({"name":"Assembly"}));
    let group = setup.project().unwrap().part_groups().groups[0].id;
    let addresses: Vec<_> = setup.project().unwrap().part_instance_addresses().collect();
    for part_instance in &addresses {
        apply(&mut setup, groups::SET_GROUPS, json!({"part_instance":part_instance,"groups":[group]}));
    }
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut session = Session::default();
    session.open_snapshot(snapshot.clone());
    let mut editor = OpenEditor { session, blocked: false };
    for inspect in [true, false] {
        let request = json!({"command":groups::REMOVE,"params":{"group":group,"expected_revision":editor.session.revision()},"inspect":inspect});
        let live_error = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap_err();
        let headless_error = headless.call("engine.execute", request.clone()).unwrap_err();
        assert_eq!(live_error, headless_error);
        assert_eq!(
            live_error.message(),
            format!(
                "The part group still has members; remove them from the group first or explicitly rebind it before removal. References: {}",
                addresses.join(", ")
            )
        );
        let references = addresses.iter().map(|part_instance| json!({"kind":"part_membership","part_instance":part_instance})).collect::<Vec<_>>();
        let payload = json!({"code":"invalid_params","message":live_error.message(),"details":{"references":references}});
        let result = crate::tools::call_tool(&mut headless, "execute", &request, None);
        assert_eq!(result["isError"], true);
        assert_eq!(result["structuredContent"]["error"], payload);
        for address in &addresses {
            assert!(result["content"][0]["text"].as_str().unwrap().contains(address));
        }
        let preview =
            json!({"command":groups::REMOVE,"params":{"group":group,"dry_run":true,"expected_revision":editor.session.revision()},"inspect":inspect});
        let live_preview = call_editor(&mut editor, &json!({"method":"engine.execute","params":preview})).unwrap();
        assert_eq!(live_preview, headless.call("engine.execute", preview).unwrap());
        assert_eq!(live_preview["references"], payload["details"]["references"]);
        assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    }
}

/// A synchronous editor host must authorize a rebind after preparing it, too.
#[test]
fn live_rebind_denied_by_host_keeps_the_source() {
    use pcbcraft_engine::{error_codes::ErrorCode, part_groups as groups};
    for timed in [false, true] {
        for inspect in [false, true] {
            let mut session = circuit(2);
            for name in ["First", "Second", "Redo"] {
                apply(&mut session, groups::CREATE, json!({"name":name}));
            }
            apply(&mut session, "edit.undo", json!({}));
            let snapshot = session.snapshot().unwrap();
            let ids = &snapshot.part_groups().groups;
            let revision = session.revision();
            let wire = json!({"method":"engine.execute","params":{"command":groups::REMOVE,"inspect":inspect,
                "params":{"group":ids[0].id,"rebind":ids[1].id,"expected_revision":revision}}});
            let mut editor = OpenEditor { session, blocked: false };
            let run = |editor: &mut OpenEditor, grant: bool| {
                let mut called = false;
                let authorize = || {
                    called = true;
                    if grant { Ok(()) } else { Err(Failure::new(ErrorCode::Cancelled, "denied")) }
                };
                let result = if timed {
                    crate::live::call_editor_with_package_commit_timed(editor, &wire, &mut crate::timing::EditorTiming::default(), authorize)
                } else {
                    crate::live::call_editor_with_package_commit(editor, &wire, authorize)
                };
                assert!(called);
                result
            };
            let denied = run(&mut editor, false).unwrap_err();
            assert_eq!(denied.message(), "denied");
            assert_eq!(editor.session.revision(), revision);
            assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
            assert!(editor.session.available("edit.undo") && editor.session.available("edit.redo"));

            let reply = run(&mut editor, true).unwrap();
            assert_eq!(editor.session.revision(), revision + 1);
            assert_eq!(reply, if inspect { editor.session.inspect() } else { json!({"revision":revision + 1}) });
            assert_eq!(editor.session.snapshot().unwrap().part_groups().groups.len(), 1);
            assert!(!editor.session.available("edit.redo"));
            apply(&mut editor.session, "edit.undo", json!({}));
            let restored = editor.session.snapshot().unwrap();
            assert!(restored.part_groups().groups.iter().map(|group| group.id).eq(ids.iter().map(|group| group.id)));
        }
    }
}

/// Exercise the production Remote, authenticated loopback framing, live adapter and final
/// MCP wrapper, without claiming an OS window. Each finite exchange joins its client and
/// drops its socket/listener; a missing connection has a bounded acceptance deadline.
fn remote_tool(editor: &mut OpenEditor, request: &Value) -> Value {
    remote_reply(request, |authenticated| match call_editor(editor, authenticated) {
        Ok(value) => json!({"result":value}),
        Err(error) => json!({"error":error.message(),"code":error.code(),"details":error.details()}),
    })
}

/// Run one bounded authenticated exchange with an explicit server reply producer.
fn remote_reply(request: &Value, dispatch: impl FnOnce(&Value) -> Value) -> Value {
    use craft_control::loopback::{Listener, Token};
    use std::{
        io::ErrorKind,
        thread,
        time::{Duration, Instant},
    };
    let token = Token::generate().unwrap();
    let listener = Listener::bind(0).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut remote = crate::live::Remote::new(listener.port().unwrap(), token.secret()).unwrap();
    thread::scope(|scope| {
        let client = scope.spawn(|| crate::tools::call_tool(&mut remote, "execute", request, None));
        let timeout = Duration::from_secs(5);
        let deadline = Instant::now() + timeout;
        let mut peer = loop {
            match listener.accept(timeout) {
                Ok(peer) => break peer,
                Err(error) if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => thread::yield_now(),
                Err(error) => panic!("live fixture could not accept its client: {error}"),
            }
        };
        let authenticated = peer.authenticate(&token).unwrap();
        assert_eq!(authenticated, json!({"method":"engine.execute","params":request}));
        peer.send(&dispatch(&authenticated)).unwrap();
        client.join().unwrap()
    })
}

/// Assert both text and structured tool output from the current coded error contract.
fn tool_error(code: &str, message: &str, details: Value) -> Value {
    let error = json!({"error":{"code":code,"message":message,"details":details}});
    json!({"isError":true,"content":[{"type":"text","text":message},{"type":"text","text":error.to_string()}],"structuredContent":error})
}

/// Arbitrary backend errors retain their own code and details even if the message looks typed.
#[test]
fn json_looking_plain_errors_do_not_become_class_refusals() {
    struct PlainError(String);
    impl Backend for PlainError {
        fn call(&mut self, _: &str, _: Value) -> Result<Value, Failure> {
            Err(self.0.clone().into())
        }
        fn describe(&self) -> String {
            "plain error fixture".into()
        }
    }
    for references in [
        json!([{"kind":"part_membership","part_instance":"component-2"}]),
        json!([{"kind":"net_assignment","address":{"project":"00000000-0000-0000-0000-000000000001","scope":{"kind":"schematic","id":"00000000-0000-0000-0000-000000000001"},"net":"00000000-0000-0000-0000-000000000002"}}]),
    ] {
        let message = json!({"code":"invalid_params","message":"ordinary JSON text","details":{"references":references}}).to_string();
        let expected = tool_error("unavailable", &message, json!({}));
        let mut backend = PlainError(message.clone());
        for command in [pcbcraft_engine::net_classes::REMOVE, pcbcraft_engine::part_groups::REMOVE, "not.a.command"] {
            let request = json!({"command":command,"params":{},"inspect":false});
            assert_eq!(crate::tools::call_tool(&mut backend, "execute", &request, None), expected);
            assert_eq!(remote_reply(&request, |_| json!({"error":message,"code":"unavailable","details":{}})), expected);
        }
        for tool in ["list_commands", "describe_command", "inspect_project", "inspect_editor", "cross_probe"] {
            assert_eq!(crate::tools::call_tool(&mut backend, tool, &json!({"command":"not.a.command"}), None), expected);
        }
    }
}

/// Both typed references survive the real live wire and the final MCP tool wrapper, just as
/// in headless mode. Oracles come from authored IDs, not either reference collector. Preview,
/// typed refusal, invalid/stale preview and ordinary non-class errors all preserve both histories.
#[test]
fn removal_references_survive_remote_and_headless_final_tool_results() {
    use pcbcraft_engine::{net_classes as classes, part_groups as groups, persistence::encode_documents};
    for board in [false, true] {
        let mut setup = circuit_with_board(4, board);
        if board {
            apply(&mut setup, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
        }
        let p = setup.project().unwrap();
        let scope = if board {
            let physical = p.board_target().expect("fixture registers a physical board");
            assert_ne!(physical.board, p.id());
            json!({"kind":"board","id":physical.board})
        } else {
            assert!(p.board_target().is_none());
            json!({"kind":"schematic","id":p.id()})
        };
        assert_eq!(json!(p.net_scope()), scope);
        let parts: Vec<_> = p.part_instance_addresses().collect();
        assert_eq!(parts.len(), 4);
        let pins: Vec<_> = p.symbols().iter().map(|symbol| json!({"symbol":symbol.id(),"terminal":"1"})).collect();
        for name in ["Old", "Replacement"] {
            apply(&mut setup, classes::CREATE, json!({"name":name,"rules":{}}));
            apply(&mut setup, groups::CREATE, json!({"name":name}));
        }
        let p = setup.project().unwrap();
        let net_class = |name| p.net_classes().definitions.iter().find(|class| class.name == name).unwrap().id;
        let group = |name| p.part_groups().groups.iter().find(|group| group.name == name).unwrap().id;
        let (old_class, new_class, old_group, new_group) = (net_class("Old"), net_class("Replacement"), group("Old"), group("Replacement"));
        for part in &parts {
            apply(&mut setup, groups::SET_GROUPS, json!({"part_instance":part,"groups":[old_group]}));
        }
        // Author two independently assigned networks and merge them. Both parents remain
        // retained; the new active record and both old records must appear on the wire.
        let registry = |session: &Session| -> nets::Registry {
            serde_json::from_value(json!({"records":session.inspect()["project"]["net_registry"]["records"]})).unwrap()
        };
        let assigned = |session: &mut Session, net| {
            let p = session.project().unwrap();
            let target = json!({"kind":"persistent","project":p.id(),"scope":scope,"net":net});
            apply(session, nets::SET_CLASSES, json!({"target":target,"classes":[old_class]}));
        };
        let initial = registry(&setup);
        assert_eq!(initial.records.len(), 1);
        let left = initial.records[0].id;
        assigned(&mut setup, left);
        apply(&mut setup, CONNECT_PINS, json!({"from":pins[2],"to":pins[3]}));
        let right = registry(&setup).records.iter().find(|record| record.id != left).unwrap().id;
        assigned(&mut setup, right);
        apply(&mut setup, CONNECT_PINS, json!({"from":pins[1],"to":pins[2]}));
        let merged = registry(&setup);
        assert_eq!(merged.records.len(), 3);
        let current = merged.records.iter().find(|record| matches!(record.state, nets::State::Active {})).unwrap().id;
        assert_ne!(current, left);
        assert_ne!(current, right);
        for parent in [left, right] {
            assert!(matches!(&merged.record(parent).unwrap().state,
                nets::State::Retired { reason:nets::Retirement::Merged, successors, .. } if successors == &vec![current]));
        }
        let mut addresses: Vec<_> =
            [left, right, current].into_iter().map(|net| json!({"project":setup.project().unwrap().id(),"scope":scope,"net":net})).collect();
        for (index, name) in ["VBUS", "GND"].into_iter().enumerate() {
            apply(
                &mut setup,
                pcbcraft_engine::net_labels::ADD,
                json!({"name":name,"style":"local","x_nm":index as i64*25_400_000,"y_nm":76_200_000}),
            );
            let p = setup.project().unwrap();
            let registry = p.inspect_net_registry().unwrap();
            let net = registry["nets"].as_array().unwrap().iter().find(|net| net["names"].as_array().unwrap().contains(&json!(name))).unwrap();
            let address = json!({"project":p.id(),"scope":scope,"net":net["id"]});
            assert!(address["net"].is_string());
            let mut target = address.clone();
            target["kind"] = json!("persistent");
            apply(&mut setup, nets::SET_CLASSES, json!({"target":target,"classes":[old_class]}));
            addresses.push(address);
        }
        addresses.sort_by_key(|address| address["net"].as_str().unwrap().to_owned());
        let snapshot = setup.snapshot().unwrap();
        let mut headless = Headless::with_project(snapshot.clone());
        let mut session = Session::default();
        session.open_snapshot(snapshot);
        let mut editor = OpenEditor { session, blocked: false };
        // Populate Undo and Redo using real backend edits, not private session-field injection.
        for name in ["Before", "After"] {
            let revision = editor.session.revision();
            let request = json!({"command":"project.rename","inspect":false,"params":{"name":name}});
            let live = remote_tool(&mut editor, &request);
            let headless_result = crate::tools::call_tool(&mut headless, "execute", &request, None);
            assert!(live.get("isError").is_none(), "{live}");
            assert!(headless_result.get("isError").is_none(), "{headless_result}");
            assert_eq!(live, headless_result);
            assert_eq!(editor.session.revision(), revision + 1);
            assert_eq!(editor.session.inspect()["project"]["name"], name);
            let inspected = headless.call("project.inspect", json!({})).unwrap();
            assert_eq!(inspected["revision"], revision + 1);
            assert_eq!(inspected["project"]["name"], name);
        }
        let undo = json!({"command":"edit.undo","inspect":false,"params":{}});
        let undone = remote_tool(&mut editor, &undo);
        assert!(undone.get("isError").is_none(), "{undone}");
        assert_eq!(undone, crate::tools::call_tool(&mut headless, "execute", &undo, None));
        assert_eq!(editor.session.inspect()["project"]["name"], "Before");
        assert_eq!(headless.call("project.inspect", json!({})).unwrap()["project"]["name"], "Before");
        assert!(editor.session.available("edit.undo") && editor.session.available("edit.redo"));
        let before = editor.session.snapshot().unwrap();
        let docs = encode_documents(before.clone()).unwrap();
        let inspection = editor.session.inspect();
        let revision = editor.session.revision();
        let unchanged = |editor: &OpenEditor, headless: &mut Headless| {
            assert!(Arc::ptr_eq(&before, &editor.session.snapshot().unwrap()));
            assert_eq!(encode_documents(editor.session.snapshot().unwrap()).unwrap(), docs);
            assert_eq!(editor.session.inspect(), inspection);
            assert_eq!(headless.call("project.inspect", json!({})).unwrap(), inspection);
            assert!(editor.session.available("edit.undo") && editor.session.available("edit.redo"));
        };
        // A real modal owner refuses before document dispatch; it is a plain policy error,
        // not a synthetic typed class refusal, and must preserve the reachable redo branch.
        editor.blocked = true;
        let blocked = json!({"command":classes::REMOVE,"inspect":false,"params":{"class":old_class,"dry_run":true,"expected_revision":revision}});
        assert_eq!(remote_tool(&mut editor, &blocked), tool_error("unavailable", "finish the dialog", json!({})));
        unchanged(&editor, &mut headless);
        editor.blocked = false;
        for (command, key, source, replacement, references, message, invalid) in [
            (
                classes::REMOVE,
                "class",
                old_class,
                new_class,
                json!(addresses.iter().map(|address| json!({"kind":"net_assignment","address":address})).collect::<Vec<_>>()),
                "The class has current or retained net assignments; explicitly rebind it before removal.",
                "Choose a different existing replacement class.",
            ),
            (
                groups::REMOVE,
                "group",
                old_group,
                new_group,
                json!(parts.iter().map(|part| json!({"kind":"part_membership","part_instance":part})).collect::<Vec<_>>()),
                "The part group still has members; remove them from the group first or explicitly rebind it before removal.",
                "Choose a different existing replacement group.",
            ),
        ] {
            let ids: Vec<_> = references
                .as_array()
                .unwrap()
                .iter()
                .map(
                    |reference| {
                        if key == "class" { reference["address"]["net"].as_str().unwrap() } else { reference["part_instance"].as_str().unwrap() }
                    },
                )
                .collect();
            let readable = format!("{message} References: {}", ids.join(", "));
            let refusal = tool_error("invalid_params", &readable, json!({"references":references}));
            for inspect in [false, true] {
                let request = json!({"command":command,"inspect":inspect,"params":{key:source,"expected_revision":revision}});
                assert_eq!(remote_tool(&mut editor, &request), refusal);
                assert_eq!(crate::tools::call_tool(&mut headless, "execute", &request, None), refusal);
                unchanged(&editor, &mut headless);
                for rebind in [None, Some(replacement)] {
                    let mut request = json!({"command":command,"inspect":inspect,"params":{key:source,"dry_run":true,"expected_revision":revision}});
                    if let Some(rebind) = rebind {
                        request["params"]["rebind"] = json!(rebind);
                    }
                    let live = remote_tool(&mut editor, &request);
                    assert_eq!(live, crate::tools::call_tool(&mut headless, "execute", &request, None));
                    assert!(live.get("isError").is_none());
                    let payload: Value = serde_json::from_str(live["content"][0]["text"].as_str().unwrap()).unwrap();
                    assert_eq!(payload, json!({"revision":revision,"references":references}));
                    unchanged(&editor, &mut headless);
                }
                for (params, expected) in [
                    (
                        json!({key:source,"rebind":source,"dry_run":true,"expected_revision":revision}),
                        tool_error("invalid_params", invalid, json!({})),
                    ),
                    (
                        json!({key:source,"dry_run":true,"expected_revision":revision+1}),
                        tool_error(
                            "stale_revision",
                            &format!("project changed, inspect the current revision ({revision}) and retry"),
                            json!({"current_revision":revision}),
                        ),
                    ),
                ] {
                    let request = json!({"command":command,"inspect":inspect,"params":params});
                    assert_eq!(remote_tool(&mut editor, &request), expected);
                    assert_eq!(crate::tools::call_tool(&mut headless, "execute", &request, None), expected);
                    unchanged(&editor, &mut headless);
                }
            }
        }
        for inspect in [false, true] {
            let request = json!({"command":"not.a.command","inspect":inspect,"params":{}});
            let expected = tool_error("unknown_command", "unknown command `not.a.command`", json!({}));
            assert_eq!(remote_tool(&mut editor, &request), expected);
            assert_eq!(crate::tools::call_tool(&mut headless, "execute", &request, None), expected);
            unchanged(&editor, &mut headless);
        }
        // Actual Redo success proves the intervening reads did not silently clear it.
        let redo = json!({"command":"edit.redo","inspect":false,"params":{}});
        let redone = remote_tool(&mut editor, &redo);
        assert!(redone.get("isError").is_none(), "{redone}");
        assert_eq!(redone, crate::tools::call_tool(&mut headless, "execute", &redo, None));
        assert_eq!(editor.session.inspect()["project"]["name"], "After");
        assert_eq!(headless.call("project.inspect", json!({})).unwrap()["project"]["name"], "After");
        let undone = remote_tool(&mut editor, &undo);
        assert!(undone.get("isError").is_none(), "{undone}");
        assert_eq!(undone, crate::tools::call_tool(&mut headless, "execute", &undo, None));
        assert_eq!(editor.session.inspect()["project"]["name"], "Before");
        assert_eq!(encode_documents(editor.session.snapshot().unwrap()).unwrap(), docs);
        assert_eq!(headless.call("project.inspect", json!({})).unwrap()["project"], inspection["project"]);
    }
}

/// Build a meaningful unnamed network through the ordinary numbered authoring path.
fn circuit(count: usize) -> Session {
    circuit_with_board(count, false)
}

/// The board fixture registers a physical board at project creation, never by assuming one.
fn circuit_with_board(count: usize, board: bool) -> Session {
    let mut session = Session::default();
    apply(&mut session, "project.new", json!({"create_board":board}));
    for index in 0..count {
        apply(&mut session, PLACE_RESISTOR, json!({"x_nm":index as i64*25_400_000,"y_nm":0}));
    }
    apply(&mut session, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
    session
}

/// Load a production historical fixture without persistent net IDs. This keeps the legacy
/// promotion paths exercised after newly authored networks began owning numbered identities.
fn legacy_circuit() -> Arc<pcbcraft_engine::Project> {
    let project = pcbcraft_engine::persistence::decode(include_bytes!("../../app/tests/fixtures/two-resistors.pc")).unwrap();
    Arc::new(project.with_board_folders(".").unwrap().with_sheet_occurrences().unwrap())
}

/// Live and headless clients keep the same saved number and UUID when a representative
/// component is deleted from a surviving net; querying cannot substitute another pad name.
#[test]
fn numbered_net_deletion_keeps_live_and_headless_identity_and_name() {
    let mut setup = circuit(3);
    apply(&mut setup, CONNECT_PINS, json!({"from":{"symbol":"symbol-3","terminal":"1"},"to":{"symbol":"symbol-4","terminal":"1"}}));
    let project = setup.snapshot().unwrap();
    let original = setup.inspect()["project"]["net_registry"]["records"][0].clone();
    let mut headless = Headless::with_project(project.clone());
    let mut session = Session::default();
    session.open_snapshot(project);
    let mut editor = OpenEditor { session, blocked: false };
    let edit = json!({"command":pcbcraft_engine::DELETE_SYMBOL,"params":{"symbol":"symbol-2","expected_revision":editor.session.revision()}});
    let live = call_editor(&mut editor, &json!({"method":"engine.execute","params":edit})).unwrap();
    let remote = headless.call("engine.execute", edit).unwrap();
    assert_eq!(live, remote);
    assert_eq!(live["project"]["net_registry"]["records"][0]["id"], original["id"]);
    assert_eq!(live["project"]["net_registry"]["records"][0]["generated_number"], original["generated_number"]);
    assert_eq!(live["project"]["schematic"]["netlist"]["nets"][0]["name"], "Net-0001");
}

/// Retain only active identity records when comparing independently captured resolution history.
fn active(report: &Value, id: &Value) -> Value {
    report["project"]["net_registry"]["records"].as_array().unwrap().iter().find(|record| &record["id"] == id).unwrap().clone()
}

/// Both adapters discover and execute promotion, reject stale authority/modal ownership and
/// inspect without allocation. Undo uses the same authored history rather than a separate API.
#[test]
fn promotion_is_discoverable_and_shared_by_headless_and_live_clients() {
    let snapshot = legacy_circuit();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut session = Session::default();
    session.open_snapshot(snapshot);
    let mut editor = OpenEditor { session, blocked: false };
    let catalog = headless.call("engine.commands", json!({})).unwrap();
    for command in [nets::PROMOTE, nets::RESOLVE_AMBIGUITY] {
        let entry = catalog.as_array().unwrap().iter().find(|entry| entry["id"] == command).unwrap();
        assert!(entry["params"]["required"].as_array().unwrap().contains(&json!("expected_revision")));
    }
    let before = editor.session.snapshot().unwrap();
    let inspect = headless.call("project.inspect", json!({})).unwrap();
    assert!(inspect["project"].get("net_registry").is_none());
    let revision = inspect["revision"].clone();
    let params = json!({"command":nets::PROMOTE,"params":{"anchor":{"symbol":"symbol-2","terminal":"2"},"expected_revision":revision}});
    editor.blocked = true;
    assert!(call_editor(&mut editor, &json!({"method":"engine.execute","params":params})).unwrap_err().message().contains("dialog"));
    assert!(Arc::ptr_eq(&before, &editor.session.snapshot().unwrap()));
    editor.blocked = false;
    let live = call_editor(&mut editor, &json!({"method":"engine.execute","params":params})).unwrap();
    let headless = headless.call("engine.execute", params).unwrap();
    let live_record = &live["project"]["net_registry"]["records"][0];
    let headless_record = &headless["project"]["net_registry"]["records"][0];
    assert_ne!(live_record["id"], headless_record["id"]);
    assert_eq!(live_record["primary"], headless_record["primary"]);
    assert_eq!(live_record["fallbacks"], headless_record["fallbacks"]);
    let saved = editor.session.snapshot().unwrap();
    assert!(call_editor(&mut editor,&json!({"method":"engine.execute","params":{"command":nets::PROMOTE,"params":{"anchor":live_record["primary"],"expected_revision":revision}}})).is_err());
    assert!(Arc::ptr_eq(&saved, &editor.session.snapshot().unwrap()));
    call_editor(&mut editor, &json!({"method":"engine.execute","params":{"command":"edit.undo","params":{}}})).unwrap();
    assert_eq!(
        pcbcraft_engine::persistence::encode_documents(editor.session.snapshot().unwrap()).unwrap(),
        pcbcraft_engine::persistence::encode_documents(before).unwrap()
    );
}

/// Both adapters resolve the same recorded ambiguity, preserving its UUID and validating an
/// inspected typed branch anchor. Separate captures may differ while live authority agrees.
#[test]
fn ambiguity_resolution_is_available_in_both_mcp_modes() {
    let mut setup = circuit(6);
    apply(&mut setup, nets::PROMOTE, json!({"anchor":{"symbol":"symbol-2","terminal":"1"}}));
    let source = setup.inspect()["project"]["net_registry"]["records"][0]["id"].clone();
    for (a, b) in [(2, 4), (4, 5), (2, 6), (6, 7)] {
        apply(
            &mut setup,
            CONNECT_PINS,
            json!({"from":{"symbol":format!("symbol-{a}"),"terminal":"1"},"to":{"symbol":format!("symbol-{b}"),"terminal":"1"}}),
        );
    }
    let selection = Selection { symbols: ["symbol-2".into(), "symbol-3".into()].into(), ..Default::default() };
    apply(&mut setup, pcbcraft_engine::DELETE_ITEMS, json!({"items":selection}));
    assert_eq!(active(&setup.inspect(), &source)["state"]["kind"], "ambiguous");
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut session = Session::default();
    session.open_snapshot(snapshot);
    let mut editor = OpenEditor { session, blocked: false };
    let before = headless.call("project.inspect", json!({})).unwrap();
    let branch =
        before["project"]["net_registry"]["nets"].as_array().unwrap().iter().find(|net| net["anchor"]["object"] == 4).unwrap()["anchor"].clone();
    let params = json!({"command":nets::RESOLVE_AMBIGUITY,"params":{"net":source,"anchor":branch,"expected_revision":before["revision"]}});
    let live = call_editor(&mut editor, &json!({"method":"engine.execute","params":params})).unwrap();
    let headless = headless.call("engine.execute", params).unwrap();
    assert_eq!(active(&live, &source), active(&headless, &source));
    assert_eq!(active(&live, &source)["state"]["kind"], "active");
}

/// Assignment requests share scoped authority and origin-preserving history in both adapters;
/// query payloads survive inspect:false and rejected stale/foreign requests publish nothing.
#[test]
fn class_assignments_share_live_headless_targets_queries_and_rejection() {
    use pcbcraft_engine::net_classes;
    let mut setup = circuit(2);
    apply(&mut setup, net_classes::CREATE, json!({"name":"Power","rules":{"clearance_nm":500000}}));
    apply(&mut setup, nets::PROMOTE, json!({"anchor":{"symbol":"symbol-2","terminal":"1"}}));
    let project = setup.snapshot().unwrap();
    let class = project.net_classes().definitions[0].id;
    let target = json!({"kind":"derived","anchor":project.inspect_net_registry().unwrap()["nets"][0]["anchor"]});
    let mut headless = Headless::with_project(project.clone());
    let mut session = Session::default();
    session.open_snapshot(project.clone());
    let mut live = OpenEditor { session, blocked: false };
    let catalog = headless.call("engine.commands", json!({})).unwrap();
    for id in [nets::SET_CLASSES, nets::INSPECT_CLASSES] {
        assert!(catalog.as_array().unwrap().iter().any(|command| command["id"] == id));
    }
    let request =
        json!({"command":nets::SET_CLASSES,"inspect":false,"params":{"target":target,"classes":[class],"expected_revision":live.session.revision()}});
    live.blocked = true;
    assert!(call_editor(&mut live, &json!({"method":"engine.execute","params":request})).is_err());
    assert!(Arc::ptr_eq(&project, &live.session.snapshot().unwrap()));
    live.blocked = false;
    let a = call_editor(&mut live, &json!({"method":"engine.execute","params":request})).unwrap();
    assert_eq!(a, headless.call("engine.execute", request.clone()).unwrap());
    let assigned = live.session.snapshot().unwrap();
    assert!(headless.call("engine.execute", request.clone()).is_err());
    assert!(call_editor(&mut live, &json!({"method":"engine.execute","params":request})).is_err());
    assert!(Arc::ptr_eq(&assigned, &live.session.snapshot().unwrap()));
    let query = json!({"command":nets::INSPECT_CLASSES,"inspect":false,"params":{"target":target}});
    let a = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(a, headless.call("engine.execute", query).unwrap());
    assert_eq!(a["net_assignments"]["status"], "ready");
    assert!(a.get("project").is_none());
    call_editor(&mut live, &json!({"method":"engine.execute","params":{"command":"edit.undo","params":{}}})).unwrap();
    assert_eq!(
        pcbcraft_engine::persistence::encode_documents(live.session.snapshot().unwrap()).unwrap(),
        pcbcraft_engine::persistence::encode_documents(project).unwrap()
    );
}

/// Headless and live dispatch discover the same authored commands. Readback survives
/// `inspect: false`; wrong API pins and stale writes return coded failures without mutation.
#[test]
fn authored_electrical_intent_uses_the_shared_mcp_session() {
    use pcbcraft_engine::{command_api::COMMAND_API_VERSION, error_codes::ErrorCode, net_classes, nets::intent};
    let mut setup = circuit(2);
    apply(&mut setup, net_classes::CREATE, json!({"name":"Supply","rules":{}}));
    let project = setup.snapshot().unwrap();
    let target = json!({"kind":"net_class","project":project.id(),"class":project.net_classes().definitions[0].id});
    let mut headless = Headless::with_project(project.clone());
    let mut session = Session::default();
    session.open_snapshot(project);
    let mut live = OpenEditor { session, blocked: false };
    for id in [intent::SET, intent::INSPECT] {
        let catalogs = [headless.call("engine.commands", json!({})).unwrap(), call_editor(&mut live, &json!({"method":"engine.commands"})).unwrap()];
        assert!(catalogs.iter().all(|catalog| catalog.as_array().unwrap().iter().any(|command| command["id"] == id)));
    }
    let voltage = json!({"magnitude":{"value":"0","unit":"V"},"basis":"dc","reference":{"kind":"earth"}});
    let edit = json!({"command":intent::SET,"version":COMMAND_API_VERSION,"inspect":false,"params":{"version":1,
        "expected_revision":live.session.revision(),"target":target,"intent":{"working_voltage":voltage,"maximum_continuous_current":{"value":"2","unit":"A"},"allowed_temperature_rise":{"value":"12","unit":"K"}}}});
    let initial = live.session.snapshot().unwrap();
    let mut wrong_pin = edit.clone();
    wrong_pin["version"] = json!(COMMAND_API_VERSION + 1);
    let rejected = call_editor(&mut live, &json!({"method":"engine.execute","params":wrong_pin})).unwrap_err();
    assert_eq!(rejected.code(), ErrorCode::VersionMismatch.as_str());
    assert_eq!(headless.call("engine.execute", wrong_pin).unwrap_err(), rejected);
    assert!(Arc::ptr_eq(&initial, &live.session.snapshot().unwrap()));
    let edited = call_editor(&mut live, &json!({"method":"engine.execute","params":edit})).unwrap();
    assert_eq!(headless.call("engine.execute", edit.clone()).unwrap(), edited);
    let snapshot = live.session.snapshot().unwrap();
    let refusal = call_editor(&mut live, &json!({"method":"engine.execute","params":edit})).unwrap_err();
    assert_eq!(refusal.code(), ErrorCode::StaleRevision.as_str());
    assert_eq!(refusal.details()["current_revision"], edited["revision"]);
    assert_eq!(headless.call("engine.execute", edit.clone()).unwrap_err(), refusal);
    // A v1 client replaying only the voltage at the latest revision must still be a no-op.
    let mut legacy = edit;
    legacy["params"]["expected_revision"] = edited["revision"].clone();
    legacy["params"]["intent"] = json!({"working_voltage":voltage});
    let replay = call_editor(&mut live, &json!({"method":"engine.execute","params":legacy})).unwrap();
    assert_eq!(headless.call("engine.execute", legacy).unwrap(), replay);
    assert_eq!(replay["revision"], edited["revision"]);
    assert!(Arc::ptr_eq(&snapshot, &live.session.snapshot().unwrap()));
    let query = json!({"command":intent::INSPECT,"version":COMMAND_API_VERSION,"inspect":false,"params":{"version":1,"target":target}});
    let read = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(headless.call("engine.execute", query.clone()).unwrap(), read);
    assert_eq!(read["intent"]["working_voltage"], voltage);
    assert_eq!(read["intent"]["maximum_continuous_current"]["value"], "2");
    assert_eq!(read["intent"]["allowed_temperature_rise"]["value"], "12");
    assert_eq!(read["requirement"]["verification"], "unverified");
    call_editor(&mut live, &json!({"method":"engine.execute","params":{"command":"edit.undo","params":{}}})).unwrap();
    let undone = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(undone["intent"]["working_voltage"], Value::Null);
}

/// Wire appearance uses the same catalog, scoped targets, revision checks and blocked-editor
/// refusal as other net edits; both hosts see the same read payload and one undoable change.
#[test]
fn net_appearance_shares_live_headless_commands_and_rejects_stale_requests() {
    let mut setup = circuit(2);
    apply(&mut setup, nets::PROMOTE, json!({"anchor":{"symbol":"symbol-2","terminal":"1"}}));
    let project = setup.snapshot().unwrap();
    let target = json!({"kind":"derived","anchor":project.inspect_net_registry().unwrap()["nets"][0]["anchor"]});
    let mut headless = Headless::with_project(project.clone());
    let mut session = Session::default();
    session.open_snapshot(project.clone());
    let mut live = OpenEditor { session, blocked: false };
    let catalog = headless.call("engine.commands", json!({})).unwrap();
    for id in [nets::SET_APPEARANCE, nets::INSPECT_APPEARANCE] {
        assert!(catalog.as_array().unwrap().iter().any(|command| command["id"] == id));
    }
    let query = json!({"command":nets::INSPECT_APPEARANCE,"inspect":false,"params":{"target":target}});
    let report = call_editor(&mut live, &json!({"method":"engine.execute","params":query.clone()})).unwrap();
    assert_eq!(report, headless.call("engine.execute", query.clone()).unwrap());
    assert_eq!(report["appearance"], Value::Null);
    assert!(report.get("project").is_none());

    let request = json!({"command":nets::SET_APPEARANCE,"inspect":false,"params":{
        "target":target,"appearance":{"color":[200,10,30],"width_cp":300},"expected_revision":live.session.revision()}});
    live.blocked = true;
    assert!(call_editor(&mut live, &json!({"method":"engine.execute","params":request})).is_err());
    assert!(Arc::ptr_eq(&project, &live.session.snapshot().unwrap()));
    live.blocked = false;
    let result = call_editor(&mut live, &json!({"method":"engine.execute","params":request.clone()})).unwrap();
    assert_eq!(result, headless.call("engine.execute", request.clone()).unwrap());
    let changed = live.session.snapshot().unwrap();
    assert!(headless.call("engine.execute", request.clone()).is_err());
    assert!(call_editor(&mut live, &json!({"method":"engine.execute","params":request})).is_err());
    assert!(Arc::ptr_eq(&changed, &live.session.snapshot().unwrap()));
    let report = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(report["appearance"]["color"], json!([200, 10, 30]));
    assert_eq!(
        report,
        headless.call("engine.execute", json!({"command":nets::INSPECT_APPEARANCE,"inspect":false,"params":{"target":target}})).unwrap()
    );
    call_editor(&mut live, &json!({"method":"engine.execute","params":{"command":"edit.undo","params":{}}})).unwrap();
    assert_eq!(
        pcbcraft_engine::persistence::encode_documents(live.session.snapshot().unwrap()).unwrap(),
        pcbcraft_engine::persistence::encode_documents(project).unwrap()
    );
}

/// Read-only discovery supplies typed derived anchors before any persistent ID exists. Both
/// hosts then promote and bind in one transaction, without a separate promotion history step.
#[test]
fn assignment_discovery_promotes_derived_targets_in_one_shared_transaction() {
    let mut setup = Session::default();
    setup.open_snapshot(legacy_circuit());
    apply(&mut setup, pcbcraft_engine::net_classes::CREATE, json!({"name":"Power","rules":{}}));
    let p = setup.snapshot().unwrap();
    let class = p.net_classes().definitions[0].id;
    let mut headless = Headless::with_project(p.clone());
    let mut session = Session::default();
    session.open_snapshot(p.clone());
    let mut live = OpenEditor { session, blocked: false };
    let query = json!({"command":nets::INSPECT_CLASSES,"inspect":false,"params":{}});
    let before = live.session.snapshot().unwrap();
    let revision = live.session.revision();
    let report = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(report, headless.call("engine.execute", query).unwrap());
    assert_eq!(report["net_assignments"]["records"], json!([]));
    assert!(Arc::ptr_eq(&before, &live.session.snapshot().unwrap()));
    let target = json!({"kind":"derived","anchor":report["net_assignments"]["nets"][0]["anchor"]});
    let edit = json!({"command":nets::SET_CLASSES,"inspect":false,"params":{"target":target,"classes":[class],"expected_revision":revision}});
    call_editor(&mut live, &json!({"method":"engine.execute","params":edit})).unwrap();
    headless.call("engine.execute", edit).unwrap();
    assert_eq!(live.session.revision(), revision + 1);
    let query = json!({"command":nets::INSPECT_CLASSES,"inspect":false,"params":{}});
    for report in
        [call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap(), headless.call("engine.execute", query).unwrap()]
    {
        let records = report["net_assignments"]["records"].as_array().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["class_bindings"][0]["class"], json!(class));
        assert_eq!(records[0]["class_bindings"][0]["origin"], records[0]["id"]);
    }
    call_editor(&mut live, &json!({"method":"engine.execute","params":{"command":"edit.undo","params":{}}})).unwrap();
    assert_eq!(
        pcbcraft_engine::persistence::encode_documents(live.session.snapshot().unwrap()).unwrap(),
        pcbcraft_engine::persistence::encode_documents(p).unwrap()
    );
}

/// Scoped routing inspection, route planning and class-aware edits use the same live/headless
/// transaction path, retain read results with inspection disabled and reject stale or weakened
/// dimensions atomically.
#[test]
fn class_routing_queries_and_commits_have_live_headless_parity() {
    use pcbcraft_engine::{
        board::{
            class_rules::ROUTE_RULES,
            setup::{LayerPurpose, Side},
        },
        net_classes,
    };
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({"create_board":true}));
    apply(&mut setup, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    for index in 0..2 {
        apply(&mut setup, PLACE_RESISTOR, json!({"x_nm":index*10000000,"y_nm":0}));
        let symbol = setup.project().unwrap().symbols().last().unwrap().id();
        apply(
            &mut setup,
            pcbcraft_engine::PLACE_FOOTPRINT,
            json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":index*10000000,"y_nm":0}),
        );
    }
    let symbols: Vec<_> = setup.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    apply(&mut setup, CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"}}));
    apply(&mut setup, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
    apply(
        &mut setup,
        net_classes::CREATE,
        json!({"name":"Power","rules":{"clearance_nm":500000,"min_track_width_nm":400000,"preferred_track_width_nm":500000}}),
    );
    let class = setup.project().unwrap().net_classes().definitions[0].id;
    let anchor = setup.execute(nets::INSPECT_CLASSES, &json!({})).unwrap()["net_assignments"]["nets"][0]["anchor"].clone();
    apply(&mut setup, nets::SET_CLASSES, json!({"target":{"kind":"derived","anchor":anchor},"classes":[class]}));
    let project = setup.snapshot().unwrap();
    let board = project.board_target().unwrap();
    let view = project.board_view(board).unwrap();
    let at = view.footprints().next().unwrap().pads.iter().find(|pad| pad.number == "1").unwrap().center;
    let layer = view.layers().iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front)).unwrap().id;
    let mut headless = Headless::with_project(project.clone());
    let mut live_session = Session::default();
    live_session.open_snapshot(project.clone());
    let mut live = OpenEditor { session: live_session, blocked: false };
    let revision = live.session.revision();
    let query = json!({"command":ROUTE_RULES,"inspect":false,"params":{"board":board.board,"at":at,"layer":layer}});
    let report = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(report, headless.call("engine.execute", query.clone()).unwrap());
    assert_eq!(report["route_rules"]["applied"]["resolution"]["values"]["preferred_track_width_nm"], 500000);
    let plan = json!({"command":pcbcraft_engine::board::route::PLAN_ROUTE,"inspect":false,"params":{"board":board.board,"from":at,"to":{"x_nm":at.x_nm,"y_nm":at.y_nm+2000000},"layer":layer}});
    let planned = call_editor(&mut live, &json!({"method":"engine.execute","params":plan})).unwrap();
    assert_eq!(planned, headless.call("engine.execute", plan).unwrap());
    assert_eq!((planned["route_plan"]["width_nm"].as_i64(), planned["route_plan"]["outcome"]["kind"].as_str()), (Some(500000), Some("reached")));
    assert!(Arc::ptr_eq(&project, &live.session.snapshot().unwrap()));
    assert_eq!(live.session.revision(), revision);
    let edit = json!({"command":pcbcraft_engine::ADD_TRACKS,"inspect":false,"params":{"board":board.board,"layer":layer,"points":[at,{"x_nm":at.x_nm,"y_nm":at.y_nm+2000000}],"expected_revision":revision}});
    live.blocked = true;
    assert!(call_editor(&mut live, &json!({"method":"engine.execute","params":edit})).is_err());
    assert!(Arc::ptr_eq(&project, &live.session.snapshot().unwrap()));
    live.blocked = false;
    // Each session draws its own track ID; the replies otherwise match.
    let mut live_reply = call_editor(&mut live, &json!({"method":"engine.execute","params":edit})).unwrap();
    let mut headless_reply = headless.call("engine.execute", edit.clone()).unwrap();
    for reply in [&mut live_reply, &mut headless_reply] {
        assert_eq!(reply["track_ids"].as_array().map(Vec::len), Some(1), "{reply}");
        reply["track_ids"] = Value::Null;
    }
    assert_eq!(live_reply, headless_reply);
    assert!(call_editor(&mut live, &json!({"method":"engine.execute","params":edit})).is_err());
    assert!(headless.call("engine.execute", edit).is_err());
    assert!(live.session.project().unwrap().board_view(board).unwrap().tracks().iter().all(|track| track.width_nm == 500000));
    let remote = headless.call("project.inspect", json!({})).unwrap();
    assert_eq!(remote["project"]["boards"][0]["tracks"][0]["width_nm"], 500000);
    let before = live.session.snapshot().unwrap();
    let weak = json!({"command":pcbcraft_engine::ADD_TRACKS,"inspect":false,"params":{"board":board.board,"layer":layer,"points":[at,{"x_nm":at.x_nm,"y_nm":at.y_nm-2000000}],"width_nm":200000,"expected_revision":live.session.revision()}});
    assert!(call_editor(&mut live, &json!({"method":"engine.execute","params":weak})).is_err());
    assert!(headless.call("engine.execute", weak).is_err());
    assert!(Arc::ptr_eq(&before, &live.session.snapshot().unwrap()));
    let undo = json!({"command":"edit.undo","inspect":false,"params":{}});
    assert_eq!(call_editor(&mut live, &json!({"method":"engine.execute","params":undo})).unwrap(), headless.call("engine.execute", undo).unwrap());
    assert_eq!(
        pcbcraft_engine::persistence::encode_documents(live.session.snapshot().unwrap()).unwrap(),
        pcbcraft_engine::persistence::encode_documents(project).unwrap()
    );
}

/// A straight physical edge proposal and its placement use one authoritative engine on
/// both backends, including stale result refusal after the first placement.
#[test]
fn straight_edge_route_has_live_headless_parity() {
    check_edge_route_parity(false);
    check_edge_route_parity(true);
}

/// Verify live and headless MCP parity for `pcb.plan_edge_route` and `pcb.add_tracks`:
/// `semicircle = true` builds a two-vertex semicircular outline with an arc on edge `0` and
/// selects its closing straight diameter (`edge_index = 1`); `semicircle = false` builds a
/// four-vertex square outline and selects edge `0`.
fn check_edge_route_parity(semicircle: bool) {
    use pcbcraft_engine::{
        ADD_DRAWING, ADD_TRACKS, INITIALIZE_BOARD_SETUP,
        board::{
            route::PLAN_EDGE_ROUTE,
            setup::{LayerPurpose, Side},
        },
    };
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({"create_board":true}));
    apply(&mut setup, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let board = setup.project().unwrap().board_target().unwrap();
    let layer_catalog = setup.project().unwrap().board_view(board).unwrap().layers();
    let edge = layer_catalog.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let copper = layer_catalog.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
    let p = |x_nm: i64, y_nm: i64| json!({"x_nm":x_nm,"y_nm":y_nm});
    let outline = if semicircle {
        json!({"layer":edge,"closed":true,"points":[p(20_000_000,0),p(0,0)],
            "arcs":[{"edge":0,"center":p(10_000_000,0),"direction":"clockwise"}]})
    } else {
        json!({"layer":edge,"closed":true,"points":[p(0,0),p(20_000_000,0),p(20_000_000,20_000_000),p(0,20_000_000)]})
    };
    apply(&mut setup, ADD_DRAWING, outline);
    let project = setup.snapshot().unwrap();
    let drawing = project.board_view(board).unwrap().drawings()[0].id;
    let mut headless = Headless::with_project(project.clone());
    let mut session = Session::default();
    session.open_snapshot(project);
    let mut live = OpenEditor { session, blocked: false };
    let params = json!({"command":PLAN_EDGE_ROUTE,"inspect":false,"params":{"board":board.board,"drawing":drawing,"edge_index":usize::from(semicircle),
        "from":p(2_000_000,0),"to":p(12_000_000,0),"side":"right","layer":copper,"width_nm":200_000,"offset_nm":500_000,
        "expected_revision":live.session.revision()}});
    let before = live.session.snapshot().unwrap();
    let revision = live.session.revision();
    live.blocked = true;
    assert!(call_editor(&mut live, &json!({"method":"engine.execute","params":params})).is_err());
    assert_eq!(live.session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &live.session.snapshot().unwrap()));
    live.blocked = false;
    let plan = call_editor(&mut live, &json!({"method":"engine.execute","params":params})).unwrap();
    assert_eq!(plan, headless.call("engine.execute", params.clone()).unwrap());
    let placement = &plan["edge_route_plan"]["placement"];
    assert_eq!(placement["points"], json!([p(2_000_000, 600_000), p(12_000_000, 600_000)]));
    let edit = json!({"command":ADD_TRACKS,"inspect":false,"params":placement});
    // Each session draws its own track ID; the replies otherwise match.
    let mut live_reply = call_editor(&mut live, &json!({"method":"engine.execute","params":edit})).unwrap();
    let mut headless_reply = headless.call("engine.execute", edit.clone()).unwrap();
    for reply in [&mut live_reply, &mut headless_reply] {
        assert_eq!(reply["track_ids"].as_array().map(Vec::len), Some(1), "{reply}");
        reply["track_ids"] = Value::Null;
    }
    assert_eq!(live_reply, headless_reply);
    assert_eq!(live.session.project().unwrap().board_view(board).unwrap().tracks().len(), 1);
    assert!(call_editor(&mut live, &json!({"method":"engine.execute","params":edit})).is_err());
    assert!(headless.call("engine.execute", edit).is_err());
}

/// Zone commands use the same live/headless catalog, authored transaction and stale/modal policy.
#[test]
fn zone_commands_share_live_and_headless_authority() {
    use pcbcraft_engine::{
        INITIALIZE_BOARD_SETUP,
        board::{setup::LayerPurpose, zones},
    };
    let mut s = Session::default();
    apply(&mut s, "project.new", json!({"create_board":true}));
    for x in [0, 25_400_000] {
        apply(&mut s, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
    }
    apply(&mut s, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let snapshot = s.snapshot().unwrap();
    let nets = snapshot.inspect_net_registry().unwrap();
    let board = snapshot.boards().next().unwrap();
    let layer = board.setup().unwrap().layers().iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = Session::default();
    live.open_snapshot(snapshot.clone());
    let mut editor = OpenEditor { session: live, blocked: false };
    let catalog = headless.call("engine.commands", json!({})).unwrap();
    for command in [zones::ADD_ZONE, zones::SET_ZONE, zones::DELETE_ZONES] {
        assert!(catalog.as_array().unwrap().iter().any(|entry| entry["id"] == command));
    }
    let add = json!({"command":zones::ADD_ZONE,"inspect":false,"params":{"layer":layer,"target":{"kind":"derived","anchor":nets["nets"][0]["anchor"]},"points":[{"x_nm":0,"y_nm":0},{"x_nm":10000000,"y_nm":0},{"x_nm":0,"y_nm":10000000}],"expected_revision":editor.session.revision()}});
    editor.blocked = true;
    assert!(call_editor(&mut editor, &json!({"method":"engine.execute","params":add})).is_err());
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    editor.blocked = false;
    // Each session draws its own zone ID; the replies otherwise match.
    let mut result = call_editor(&mut editor, &json!({"method":"engine.execute","params":add})).unwrap();
    let mut headless_result = headless.call("engine.execute", add.clone()).unwrap();
    for reply in [&mut result, &mut headless_result] {
        assert!(reply["zone_id"].is_string(), "{reply}");
        reply["zone_id"] = Value::Null;
    }
    assert_eq!(result, headless_result);
    assert!(headless.call("engine.execute", add.clone()).is_err());
    assert!(call_editor(&mut editor, &json!({"method":"engine.execute","params":add})).is_err());
    let live_id = editor.session.project().unwrap().boards().next().unwrap().zones()[0].id;
    let inspect = headless.call("project.inspect", json!({})).unwrap();
    let headless_id = inspect["project"]["boards"][0]["zones"][0]["id"].clone();
    assert!(headless_id.is_string(), "{inspect}");
    let options = zones::Options { priority: 9, ..Default::default() };
    let revision = editor.session.revision();
    for (backend_id, is_live) in [(json!(live_id), true), (headless_id.clone(), false)] {
        let edit = json!({"command":zones::SET_ZONE,"inspect":false,"params":{"zone":backend_id,"options":options,"expected_revision":revision}});
        if is_live {
            call_editor(&mut editor, &json!({"method":"engine.execute","params":edit})).unwrap();
        } else {
            headless.call("engine.execute", edit).unwrap();
        }
    }
    assert_eq!(editor.session.project().unwrap().boards().next().unwrap().zones()[0].options.priority, 9);
    for (id, is_live) in [(json!(live_id), true), (headless_id, false)] {
        let movement = json!({"command":pcbcraft_engine::board::movement::MOVE_ITEMS,"inspect":false,"params":{"items":{"zones":[id]},"dx_nm":1000,"dy_nm":2000,"expected_revision":revision+1}});
        if is_live {
            call_editor(&mut editor, &json!({"method":"engine.execute","params":movement})).unwrap();
        } else {
            headless.call("engine.execute", movement).unwrap();
        }
        let delete = json!({"command":zones::DELETE_ZONES,"inspect":false,"params":{"zones":[id],"expected_revision":revision+2}});
        if is_live {
            call_editor(&mut editor, &json!({"method":"engine.execute","params":delete})).unwrap();
        } else {
            headless.call("engine.execute", delete).unwrap();
        }
    }
    assert!(editor.session.project().unwrap().boards().next().unwrap().zones().is_empty());
}

/// Headless/live adapters discover and execute the same via policies, including modal and stale refusal.
#[test]
fn via_net_assignment_is_shared_by_live_and_headless_clients() {
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({"create_board":true}));
    apply(&mut setup, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    apply(&mut setup, pcbcraft_engine::net_labels::ADD, json!({"name":"GND","style":"global","x_nm":0,"y_nm":0}));
    let row = setup.project().unwrap().inspect_net_registry().unwrap()["nets"][0].clone();
    let target = json!({"kind":"derived","anchor":row["anchor"]});
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut session = Session::default();
    session.open_snapshot(snapshot.clone());
    let mut editor = OpenEditor { session, blocked: false };
    let commands = headless.call("engine.commands", json!({})).unwrap();
    assert!(commands.as_array().unwrap().iter().any(|c| c["id"] == pcbcraft_engine::SET_VIA_NET));
    let request = json!({"command":pcbcraft_engine::ADD_VIA,"params":{"at":{"x_nm":10_000_000,"y_nm":10_000_000},"target":target,"expected_revision":editor.session.revision()}});
    editor.blocked = true;
    assert!(call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).is_err());
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    editor.blocked = false;
    let live = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap();
    let headless_result = headless.call("engine.execute", request).unwrap();
    for result in [&live, &headless_result] {
        let via = &result["project"]["boards"][0]["vias"][0];
        assert_eq!(via["assignment_mode"], "explicit");
        assert_eq!(via["net_state"], "active");
        assert_eq!(via["net"], "GND");
        assert_eq!(via["connected_to_pad"], false);
    }
    for (live_client, result) in [(true, live), (false, headless_result)] {
        let id = &result["project"]["boards"][0]["vias"][0]["id"];
        let request = json!({"command":pcbcraft_engine::SET_VIA_NET,"params":{"vias":[id],"automatic":true,"expected_revision":result["revision"]}});
        let cleared = if live_client {
            call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap()
        } else {
            headless.call("engine.execute", request.clone()).unwrap()
        };
        assert_eq!(cleared["project"]["boards"][0]["vias"][0]["assignment_mode"], "automatic");
        let stale = if live_client {
            call_editor(&mut editor, &json!({"method":"engine.execute","params":request}))
        } else {
            headless.call("engine.execute", request)
        };
        assert!(stale.is_err());
    }
}

/// The wire keeps every member of an electrical intent edit: a repeated member, at the top of the
/// intent or inside a voltage, is refused as one tool error, alone or in a batch, before
/// normalization can keep only its last copy. The declaration and revision stay unchanged, and a
/// single null still clears.
#[test]
fn electrical_intent_wire_refuses_repeated_members() {
    use pcbcraft_engine::{net_classes, nets::intent};
    let mut setup = circuit(2);
    apply(&mut setup, net_classes::CREATE, json!({"name":"Supply","rules":{}}));
    let project = setup.snapshot().unwrap();
    let target = json!({"kind":"net_class","project":project.id(),"class":project.net_classes().definitions[0].id});
    let mut opened = Session::default();
    opened.open_snapshot(project.clone());
    let mut revision = opened.revision();
    let mut server = crate::Server::new(Box::new(Headless::with_project(project)));
    let reply = |server: &mut crate::Server, line: &str| serde_json::from_str::<Value>(&server.handle_line(line).unwrap()).unwrap();
    let call = |command: &str, params: Value| {
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"execute","arguments":{"command":command,"inspect":false,"params":params}}})
            .to_string()
    };
    let set = |revision: u64, voltage: Value| {
        call(intent::SET, json!({"version":1,"expected_revision":revision,"target":target,"intent":{"working_voltage":voltage}}))
    };
    let body = |reply: &Value| serde_json::from_str::<Value>(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let inspect = call(intent::INSPECT, json!({"version":1,"target":target}));
    let voltage = json!({"magnitude":{"value":"5","unit":"V"},"basis":"dc","reference":{"kind":"earth"}});

    let edited = reply(&mut server, &set(revision, voltage.clone()));
    assert_ne!(edited["result"]["isError"], true, "{edited}");
    revision = serde_json::from_value(body(&edited)["revision"].clone()).unwrap();
    let declared = body(&reply(&mut server, &inspect));
    assert_eq!(declared["intent"]["working_voltage"], voltage);

    let clear = set(revision, Value::Null);
    let replaced = clear.replacen("\"intent\":{", &format!("\"intent\":{{\"working_voltage\":{voltage},"), 1);
    let nested = set(revision, voltage.clone()).replacen("\"basis\":\"dc\"", "\"basis\":\"peak_ac\",\"basis\":\"dc\"", 1);
    for duplicate in [replaced, nested] {
        assert_ne!(duplicate, clear);
        let refused = reply(&mut server, &duplicate);
        assert_eq!(refused["id"], 1);
        assert!(refused.get("error").is_none(), "{refused}");
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        assert_eq!(refused["result"]["content"][0]["text"], "Duplicate member in the electrical intent request.");
        assert_eq!(refused["result"]["structuredContent"]["error"]["code"], "invalid_params");
        let batch = reply(&mut server, &format!(r#"[{duplicate},{{"jsonrpc":"2.0","id":2,"method":"ping"}}]"#));
        assert_eq!(batch, json!([refused,{"jsonrpc":"2.0","id":2,"result":{}}]));
        assert_eq!(body(&reply(&mut server, &inspect)), declared);
    }

    let cleared = reply(&mut server, &clear);
    assert_ne!(cleared["result"]["isError"], true, "{cleared}");
    assert_eq!(body(&cleared)["revision"], json!(revision + 1), "the refusals published nothing");
    assert_eq!(body(&reply(&mut server, &inspect))["intent"]["working_voltage"], Value::Null);
}

/// With inspection disabled, zone stitching still returns its report through both adapters,
/// for a dry run and for the applied edit: the placed count, each skipped site with its rule
/// and the placed vias.
#[test]
fn zone_stitching_reports_survive_disabled_inspection_live_and_headless() {
    use pcbcraft_engine::board::setup::LayerPurpose;
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({"create_board":true}));
    apply(&mut setup, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    // Stitching islands need a physical pad on the net; an unattached schematic label has none.
    for index in 0..2 {
        apply(&mut setup, PLACE_RESISTOR, json!({"x_nm":index*10000000,"y_nm":0}));
        let symbol = setup.project().unwrap().symbols().last().unwrap().id();
        apply(
            &mut setup,
            pcbcraft_engine::PLACE_FOOTPRINT,
            json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":index*10000000,"y_nm":0}),
        );
    }
    let symbols: Vec<_> = setup.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    apply(&mut setup, CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"}}));
    apply(&mut setup, CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"2"},"to":{"symbol":symbols[1],"terminal":"2"}}));
    apply(&mut setup, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
    let project = setup.project().unwrap();
    let board = project.board_target().unwrap();
    let view = project.board_view(board).unwrap();
    let fp = view.footprints().next().unwrap().id.clone();
    let target = view.net_class_target_for_copper(&format!("{fp}:1")).unwrap().unwrap();
    let other_target = view.net_class_target_for_copper(&format!("{fp}:2")).unwrap().unwrap();
    let layers = setup.project().unwrap().board_view(board).unwrap().layers();
    let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let copper: Vec<_> = view.setup().unwrap().copper_stack().map(|layer| layer.layer).collect();
    let mm = |x: i64, y: i64| json!({"x_nm":x * 1_000_000,"y_nm":y * 1_000_000});
    let rectangle = |x0: i64, y0: i64, x1: i64, y1: i64| json!([mm(x0, y0), mm(x1, y0), mm(x1, y1), mm(x0, y1)]);
    apply(&mut setup, pcbcraft_engine::ADD_DRAWING, json!({"layer":outline,"points":rectangle(-5, -5, 25, 35),"closed":true}));
    // The two outer zones overlap from 8 to 14 mm; inner-layer tracks of another net cross the
    // overlap so sites inside both zones' filled copper are blocked and reported as skipped.
    for y in [10_300_000, 18_300_000] {
        apply(
            &mut setup,
            pcbcraft_engine::ADD_VIA,
            json!({"at":{"x_nm":20_000_000,"y_nm":y},"target":other_target,"via_diameter_nm":600_000,"via_drill_nm":300_000}),
        );
        apply(
            &mut setup,
            pcbcraft_engine::ADD_TRACKS,
            json!({"layer":copper[1],"width_nm":250_000,"points":[{"x_nm":20_000_000,"y_nm":y},{"x_nm":9_000_000,"y_nm":y}]}),
        );
    }
    apply(&mut setup, pcbcraft_engine::board::zones::ADD_ZONE, json!({"layer":copper[0],"target":target,"points":rectangle(-4, -4, 14, 34)}));
    apply(&mut setup, pcbcraft_engine::board::zones::ADD_ZONE, json!({"layer":copper[3],"target":target,"points":rectangle(8, -4, 24, 34)}));
    let zones: Vec<_> = setup.project().unwrap().boards().next().unwrap().zones().iter().map(|zone| zone.id).collect();
    assert_eq!(zones.len(), 2);
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut session = Session::default();
    session.open_snapshot(snapshot.clone());
    let mut editor = OpenEditor { session, blocked: false };
    // Only applied reports contain fresh adapter-specific via IDs.
    let comparable = |result: &Value| {
        let mut report = result["stitching"].clone();
        let at: Vec<_> = report["vias"].as_array().unwrap().iter().map(|via| via["at"].clone()).collect();
        report["vias"] = json!(at);
        (result["revision"].clone(), report)
    };
    let start = editor.session.revision();
    for dry_run in [true, false] {
        let request = json!({"command":pcbcraft_engine::STITCH_ZONES,"inspect":false,"params":{"board":board.board,"zones":zones,"pitch_nm":2_000_000,
            "group":"00000000-0000-0000-0000-0000005717c4","dry_run":dry_run,"expected_revision":editor.session.revision()}});
        let live = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap();
        let headless_result = headless.call("engine.execute", request).unwrap();
        if dry_run {
            assert_eq!(live["stitching"], headless_result["stitching"]);
            assert_eq!(live["revision"], headless_result["revision"]);
        } else {
            assert_eq!(comparable(&live), comparable(&headless_result));
        }
        let report = &live["stitching"];
        assert_eq!(report["dry_run"], dry_run);
        let placed = report["placed"].as_u64().unwrap();
        assert!(placed > 0, "{live:#}");
        assert_eq!(report["vias"].as_array().unwrap().len() as u64, placed);
        let skipped = report["skipped"].as_array().unwrap();
        assert!(skipped.len() >= 2, "{live:#}");
        let positions = skipped.iter().map(|entry| (entry["at"]["y_nm"].as_i64().unwrap(), entry["at"]["x_nm"].as_i64().unwrap()));
        assert!(positions.is_sorted());
        assert!(skipped.iter().all(|entry| entry["at"].is_object() && entry["rule"].is_string()));
        let stitched = editor.session.project().unwrap().boards().next().unwrap().vias().iter().filter(|via| via.stitch_group.is_some()).count();
        if dry_run {
            assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
            assert_eq!(stitched, 0);
        } else {
            assert_eq!(live["revision"], json!(start + 1));
            assert_eq!(stitched as u64, placed);
        }
    }
}

/// Via fencing returns the exact `fence` report through both live and headless MCP dispatch
/// even when full inspection is suppressed (`inspect: false`), with side-effect-free `dry_run`.
#[test]
fn fence_route_shares_live_and_headless_reports_without_inspection() {
    use pcbcraft_engine::{
        ADD_DRAWING, ADD_TRACKS, ADD_VIA, CONNECT_PINS, FENCE_ROUTE, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT,
        PLACE_SYMBOL, board::setup::LayerPurpose,
    };
    let mut setup = Session::default();
    let apply = |s: &mut Session, command: &str, mut params: Value| {
        params["expected_revision"] = json!(s.revision());
        s.apply(command, &params).unwrap();
    };
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut setup, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    for i in 0..4i64 {
        let x = (-6 + i * 4) * 1_000_000;
        apply(&mut setup, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x,"y_nm":20_000_000}));
        let symbol = setup.project().unwrap().symbols().last().unwrap().id();
        apply(
            &mut setup,
            PLACE_FOOTPRINT,
            json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":20_000_000}),
        );
    }
    let symbols: Vec<_> = setup.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    apply(&mut setup, CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"}}));
    apply(&mut setup, CONNECT_PINS, json!({"from":{"symbol":symbols[2],"terminal":"1"},"to":{"symbol":symbols[3],"terminal":"1"}}));
    apply(&mut setup, INITIALIZE_UPDATE_BASELINE, json!({}));
    let board = setup.project().unwrap().board_target().unwrap();
    let layers = setup.project().unwrap().board_view(board).unwrap().layers();
    let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let copper: Vec<_> = setup.project().unwrap().board_view(board).unwrap().setup().unwrap().copper_stack().map(|l| l.layer).collect();
    apply(
        &mut setup,
        ADD_DRAWING,
        json!({"layer":outline,"closed":true,"points":[
            {"x_nm":-10_000_000,"y_nm":-10_000_000},{"x_nm":30_000_000,"y_nm":-10_000_000},
            {"x_nm":30_000_000,"y_nm":30_000_000},{"x_nm":-10_000_000,"y_nm":30_000_000}
        ]}),
    );
    let fps: Vec<_> = setup.project().unwrap().board_view(board).unwrap().footprints().map(|fp| fp.id.clone()).collect();
    let gnd_target = setup.project().unwrap().board_view(board).unwrap().net_class_target_for_copper(&format!("{}:1", fps[0])).unwrap().unwrap();
    let sig_target = setup.project().unwrap().board_view(board).unwrap().net_class_target_for_copper(&format!("{}:1", fps[2])).unwrap().unwrap();
    apply(&mut setup, ADD_VIA, json!({"at":{"x_nm":-5_000_000,"y_nm":0},"target":sig_target,"via_diameter_nm":400_000,"via_drill_nm":200_000}));
    apply(&mut setup, ADD_TRACKS, json!({"layer":copper[0],"width_nm":150_000,"points":[{"x_nm":-5_000_000,"y_nm":0},{"x_nm":0,"y_nm":0}]}));
    apply(&mut setup, ADD_TRACKS, json!({"layer":copper[0],"width_nm":150_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":3_000_000,"y_nm":0}]}));
    let leg = setup.project().unwrap().board_view(board).unwrap().tracks().iter().find(|t| t.start.x_nm == 0 && t.end.x_nm == 3_000_000).unwrap().id;
    // The shielding vias must reach a GND pad through the top pour.
    apply(
        &mut setup,
        pcbcraft_engine::board::zones::ADD_ZONE,
        json!({"layer":copper[0],"target":gnd_target,"points":[
            {"x_nm":-8_000_000,"y_nm":-6_000_000},{"x_nm":12_000_000,"y_nm":-6_000_000},
            {"x_nm":12_000_000,"y_nm":23_000_000},{"x_nm":-8_000_000,"y_nm":23_000_000}
        ]}),
    );
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut session = Session::default();
    session.open_snapshot(snapshot.clone());
    let mut editor = OpenEditor { session, blocked: false };
    let comparable = |result: &Value| {
        let mut report = result["fence"].clone();
        let at: Vec<_> = report["vias"].as_array().unwrap().iter().map(|via| via["at"].clone()).collect();
        report["vias"] = json!(at);
        report["net"] = Value::Null;
        (result["revision"].clone(), report)
    };
    let start = editor.session.revision();
    let mut preview_vias = Value::Null;
    for dry_run in [true, false] {
        let request = json!({
            "command": FENCE_ROUTE,
            "inspect": false,
            "params": {
                "board": board.board,
                "target": gnd_target,
                "tracks": [leg],
                "offset_nm": 500_000,
                "pitch_nm": 1_000_000,
                "via_diameter_nm": 400_000,
                "via_drill_nm": 200_000,
                "group": "00000000-0000-0000-0000-0000000fe0ce",
                "dry_run": dry_run,
                "expected_revision": editor.session.revision()
            }
        });
        let live = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap();
        let headless_result = headless.call("engine.execute", request).unwrap();
        assert_eq!(comparable(&live), comparable(&headless_result));
        assert_eq!(live["fence"]["placed"], 8);
        if dry_run {
            assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
            assert_eq!(live["fence"]["vias"], headless_result["fence"]["vias"]);
            for via in live["fence"]["vias"].as_array().unwrap() {
                assert!(via.get("id").is_none());
                assert!(via["at"].is_object());
            }
            preview_vias = live["fence"]["vias"].clone();
        } else {
            assert_eq!(live["revision"], json!(start + 1));
            let applied_vias = live["fence"]["vias"].as_array().unwrap();
            let positions: Vec<_> = applied_vias.iter().map(|via| json!({"at": via["at"]})).collect();
            assert_eq!(preview_vias, json!(positions));
            let board_view = editor.session.project().unwrap().board_view(board).unwrap();
            for via in applied_vias {
                let id = via["id"].as_str().unwrap();
                let committed = board_view.vias().iter().find(|v| v.id.to_string() == id).unwrap();
                assert_eq!(via["at"], json!(committed.at));
            }
        }
    }
}

/// `nets.propose_pairs` appears in live and headless catalogs, returns the exact same review list
/// with `inspect: false` or `true` in edit and read-only sessions, respects modal refusal, and
/// leaves revision and snapshot untouched.
#[test]
fn pair_proposal_shares_live_headless_and_read_only_mcp_behavior() {
    use pcbcraft_engine::{SessionScope, net_labels};
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({}));
    for (index, name) in ["CLK_P", "CLK_N", "SOLO_P"].into_iter().enumerate() {
        apply(&mut setup, net_labels::ADD, json!({"name":name,"style":"local","x_nm":index * 2_540_000,"y_nm":0}));
        let id = setup.project().unwrap().net_labels().last().unwrap().object_id();
        apply(&mut setup, nets::PROMOTE, json!({"anchor":{"net_label":id}}));
    }
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut read_only = Headless::with_scope(SessionScope::ReadOnly, Some(snapshot.clone()));
    let mut live_session = Session::default();
    live_session.open_snapshot(snapshot.clone());
    let revision = live_session.revision();
    let mut editor = OpenEditor { session: live_session, blocked: false };

    let live_commands = call_editor(&mut editor, &json!({"method":"engine.commands","params":{}})).unwrap();
    assert!(live_commands.as_array().unwrap().iter().any(|c| c["id"] == nets::PROPOSE_PAIRS));
    let headless_commands = headless.call("engine.commands", json!({})).unwrap();
    assert!(headless_commands.as_array().unwrap().iter().any(|c| c["id"] == nets::PROPOSE_PAIRS));

    for inspect in [false, true] {
        let params = json!({"command":nets::PROPOSE_PAIRS,"inspect":inspect,"params":{"expected_revision":revision}});
        let live = call_editor(&mut editor, &json!({"method":"engine.execute","params":params})).unwrap();
        let edit = headless.call("engine.execute", params.clone()).unwrap();
        let ro = read_only.call("engine.execute", params).unwrap();
        assert_eq!(live, edit);
        assert_eq!(live, ro);
        assert_eq!(live["revision"], revision);
        assert_eq!(live["pair_proposal"]["pairs"].as_array().map(Vec::len), Some(1));
        assert_eq!(live["pair_proposal"]["pairs"][0]["name"], "CLK");
        assert_eq!(live["pair_proposal"]["skipped"].as_array().map(Vec::len), Some(1));
        assert_eq!(live["pair_proposal"]["skipped"][0]["reason"], "missing_partner");
    }

    editor.blocked = true;
    let params = json!({"command":nets::PROPOSE_PAIRS,"inspect":false,"params":{"expected_revision":revision}});
    assert_eq!(call_editor(&mut editor, &json!({"method":"engine.execute","params":params})).unwrap_err().code(), "unavailable");
    assert_eq!(editor.session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
}

/// Track capacity reports the same per-segment result through live and headless
/// dispatch, including a net whose board presence is an explicit via assignment,
/// and keeps its report when full inspection is suppressed.
#[test]
fn track_capacity_shares_live_and_headless_reports() {
    use pcbcraft_engine::{
        ADD_TRACKS, ADD_VIA, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, SET_BOARD_SETUP, board::power, board::setup::LayerPurpose,
    };
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({"create_board":true}));
    apply(&mut setup, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    apply(&mut setup, PLACE_RESISTOR, json!({"x_nm":25_400_000,"y_nm":0}));
    apply(&mut setup, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
    apply(&mut setup, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let board = setup.project().unwrap().board_target().unwrap().board;
    {
        // Give both copper strata a finished 35 µm thickness through the shared setup command.
        let project = setup.project().unwrap();
        let mut board_setup = serde_json::to_value(project.board_setup().unwrap()).unwrap();
        for stratum in board_setup["stackup"]["strata"].as_array_mut().unwrap() {
            if stratum["kind"] == "copper" {
                stratum["thickness_nm"] = json!(35_000);
            }
        }
        if board_setup["stackup"].get("layer_groups").is_none() {
            board_setup["stackup"]["layer_groups"] = json!([]);
        }
        apply(&mut setup, SET_BOARD_SETUP, json!({"board":board,"setup":board_setup}));
    }
    let layer =
        setup.project().unwrap().boards().next().unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
    let target = {
        let project = setup.project().unwrap();
        let registry = project.inspect_net_registry().unwrap();
        let net = registry["nets"].as_array().unwrap().iter().find(|net| net["id"].is_string()).unwrap()["id"].clone();
        json!({"kind":"persistent","project":project.id(),"scope":project.net_scope(),"net":net})
    };
    apply(&mut setup, ADD_VIA, json!({"board":board,"target":target,"at":{"x_nm":0,"y_nm":10_000_000}}));
    apply(
        &mut setup,
        ADD_TRACKS,
        json!({"board":board,"layer":layer,"points":[{"x_nm":0,"y_nm":10_000_000},{"x_nm":0,"y_nm":13_000_000}],"width_nm":200_000}),
    );
    let project = setup.snapshot().unwrap();
    let query = json!({"command":power::TRACK_CAPACITY,"inspect":false,"params":{
        "target":target,
        "current":{"value":"0.5","unit":"A"},
        "temperature_rise":{"value":"10","unit":"K"}
    }});
    let mut headless = Headless::with_project(project.clone());
    let mut session = Session::default();
    session.open_snapshot(project);
    let mut live = OpenEditor { session, blocked: false };
    let report = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(headless.call("engine.execute", query.clone()).unwrap(), report);
    let segments = report["track_capacity"]["segments"].as_array().unwrap();
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0]["status"], "within");
    assert_eq!(segments[0]["thickness_nm"], json!(35_000));
    let capacity: f64 = segments[0]["capacity"]["value"].as_str().unwrap().parse().unwrap();
    assert!((capacity - 0.7446).abs() < 0.7446 * 0.005, "capacity was {capacity}");
    assert_eq!(report["track_capacity"]["version"], json!(1));
    assert_eq!(report["track_capacity"]["requested_current"]["provenance"], json!("request"));
    assert!(report["track_capacity"]["findings"].as_array().unwrap().is_empty());
}

/// Synchronous live hosts, timed or not, authorize effectful bulk assignments after preparation
/// while letting dry-run previews and all-unchanged requests finish without consuming a commit grant.
#[test]
fn live_bulk_assignments_require_host_authorization_and_preserve_history() {
    use pcbcraft_engine::{error_codes::ErrorCode, net_classes as classes, part_groups as groups};
    fn dispatch(editor: &mut OpenEditor, wire: &Value, timed: bool, authorize: impl FnOnce() -> Result<(), Failure>) -> Result<Value, Failure> {
        if timed {
            let mut timing = crate::timing::EditorTiming::default();
            let result = crate::live::call_editor_with_package_commit_timed(editor, wire, &mut timing, authorize);
            assert_eq!(timing.reply_size_check_ns > 0, wire["params"]["params"]["dry_run"] == true);
            result
        } else {
            crate::live::call_editor_with_package_commit(editor, wire, authorize)
        }
    }
    let mut session = circuit(2);
    apply(&mut session, classes::CREATE, json!({"name":"Power","rules":{}}));
    apply(&mut session, groups::CREATE, json!({"name":"HighVoltage"}));
    let p = session.project().unwrap();
    let class = p.net_classes().definitions[0].id;
    let group = p.part_groups().groups[0].id;
    let part = p.part_instance_addresses().next().unwrap();
    let net_id = session.inspect()["project"]["net_registry"]["records"][0]["id"].clone();
    let target = json!({"kind":"persistent","project":p.id(),"scope":p.net_scope(),"net":net_id});
    let undo = session.snapshot().unwrap();
    apply(&mut session, "project.rename", json!({"name":"Before"}));
    let before = session.snapshot().unwrap();
    apply(&mut session, "project.rename", json!({"name":"Later"}));
    let mut redo = session.snapshot().unwrap();
    apply(&mut session, "edit.undo", json!({}));
    let mut editor = OpenEditor { session, blocked: false };

    for (timed, command, effectful_params, noop_params) in [false, true].into_iter().flat_map(|timed| {
        [
            (nets::SET_CLASSES_BULK, json!({"targets":[{"target":target,"classes":[class]}]}), json!({"targets":[{"target":target,"classes":[]}]})),
            (
                groups::SET_GROUPS_BULK,
                json!({"part_instances":[{"part_instance":part,"groups":[group]}]}),
                json!({"part_instances":[{"part_instance":part,"groups":[]}]}),
            ),
        ]
        .map(|(command, effectful, noop)| (timed, command, effectful, noop))
    }) {
        let revision = editor.session.revision();
        let mut denied_params = effectful_params.clone();
        denied_params["expected_revision"] = json!(revision);
        let wire = json!({"method":"engine.execute","params":{"command":command,"inspect":false,"params":denied_params}});
        let denied = dispatch(&mut editor, &wire, timed, || Err(Failure::new(ErrorCode::Cancelled, "denied"))).unwrap_err();
        assert_eq!(denied.message(), "denied");
        assert_eq!(editor.session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &editor.session.snapshot().unwrap()));

        let mut preview_params = effectful_params.clone();
        preview_params["expected_revision"] = json!(revision);
        preview_params["dry_run"] = json!(true);
        let preview_wire = json!({"method":"engine.execute","params":{"command":command,"inspect":false,"params":preview_params}});
        let preview = dispatch(&mut editor, &preview_wire, timed, || panic!("preview requested a commit")).unwrap();
        assert_eq!(preview["revision"], json!(revision));
        assert_eq!(preview["assignments"].as_array().unwrap().len(), 1);
        assert!(Arc::ptr_eq(&before, &editor.session.snapshot().unwrap()));

        let mut noop = noop_params;
        noop["expected_revision"] = json!(revision);
        let noop_wire = json!({"method":"engine.execute","params":{"command":command,"inspect":false,"params":noop}});
        let noop_reply = dispatch(&mut editor, &noop_wire, timed, || panic!("no-op requested a commit")).unwrap();
        assert_eq!(noop_reply, json!({"revision":revision}));
        assert!(Arc::ptr_eq(&before, &editor.session.snapshot().unwrap()));

        apply(&mut editor.session, "edit.redo", json!({}));
        assert!(Arc::ptr_eq(&redo, &editor.session.snapshot().unwrap()));
        apply(&mut editor.session, "edit.undo", json!({}));
        apply(&mut editor.session, "edit.undo", json!({}));
        assert!(Arc::ptr_eq(&undo, &editor.session.snapshot().unwrap()));
        apply(&mut editor.session, "edit.redo", json!({}));

        let mut commit_params = effectful_params;
        commit_params["expected_revision"] = json!(editor.session.revision());
        let commit_wire = json!({"method":"engine.execute","params":{"command":command,"inspect":false,"params":commit_params}});
        let committed = dispatch(&mut editor, &commit_wire, timed, || Ok(())).unwrap();
        assert_eq!(committed, json!({"revision":editor.session.revision()}));
        apply(&mut editor.session, "edit.undo", json!({}));
        assert!(Arc::ptr_eq(&before, &editor.session.snapshot().unwrap()));
        apply(&mut editor.session, "project.rename", json!({"name":"Later"}));
        redo = editor.session.snapshot().unwrap();
        apply(&mut editor.session, "edit.undo", json!({}));
    }
}

/// Board region inspection is admitted by live editors, answers the same pages through live
/// and headless dispatch with ordinary inspection suppressed, stays far below the live reply
/// limit and refuses a stale continuation with the shared typed error.
#[test]
fn region_inspection_shares_live_and_headless_pages() {
    use pcbcraft_engine::{ADD_TRACKS, INITIALIZE_BOARD_SETUP, board::region, board::setup::LayerPurpose};
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({"create_board":true}));
    apply(&mut setup, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    apply(&mut setup, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let board = setup.project().unwrap().board_target().unwrap().board;
    let layer =
        setup.project().unwrap().boards().next().unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
    let points: Vec<_> = (0..121).map(|i| json!({"x_nm":50_000_000 + i * 500_000,"y_nm":50_000_000 + (i % 2) * 1_000_000})).collect();
    apply(&mut setup, ADD_TRACKS, json!({"board":board,"layer":layer,"points":points,"width_nm":200_000}));
    let project = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(project.clone());
    let mut session = Session::default();
    session.open_snapshot(project);
    let mut live = OpenEditor { session, blocked: false };

    let catalog = call_editor(&mut live, &json!({"method":"engine.commands","params":{}})).unwrap();
    assert!(catalog.as_array().unwrap().iter().any(|command| command["id"] == region::INSPECT_REGION), "live discovery lists the query");

    let bounds = json!({"min":{"x_nm":49_000_000,"y_nm":49_000_000},"max":{"x_nm":120_000_000,"y_nm":52_000_000}});
    let mut query = json!({"command":region::INSPECT_REGION,"inspect":false,"params":{"board":board,"bounds":bounds,"kinds":["tracks"],"limit":50}});
    let mut seen = Vec::new();
    let first_revision = live.session.revision();
    loop {
        let page = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
        assert_eq!(headless.call("engine.execute", query.clone()).unwrap(), page);
        assert!(serde_json::to_vec(&page).unwrap().len() < crate::live::MAX_REPLY_BYTES / 100);
        seen.extend(page["region"]["objects"].as_array().unwrap().iter().map(|o| o["id"].clone()));
        let Some(next) = page["region"]["next"].as_object() else { break };
        query["params"]["offset"] = next["offset"].clone();
        query["params"]["expected_revision"] = next["expected_revision"].clone();
    }
    assert_eq!(seen.len(), 120);
    assert_eq!(live.session.revision(), first_revision, "the query publishes nothing");
    assert!((region::MAX_MAX_BYTES as usize) < crate::live::MAX_REPLY_BYTES / 8);

    query["params"]["offset"] = json!(50);
    query["params"]["expected_revision"] = json!(first_revision + 1);
    let refusal = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap_err();
    assert_eq!(refusal.code(), pcbcraft_engine::error_codes::ErrorCode::StaleRevision.as_str());
    assert_eq!(headless.call("engine.execute", query).unwrap_err(), refusal);
}

/// Schematic sheet inspection is admitted by live editors, answers the same pages through live
/// and headless dispatch with ordinary inspection suppressed, keeps each page small and refuses
/// a stale continuation with the shared typed error.
#[test]
fn sheet_inspection_shares_live_and_headless_pages() {
    use pcbcraft_engine::{DRAW_WIRE, schematic::sheet_inspect, sheets};
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({"name":"Sheets"}));
    for i in 0..6 {
        apply(&mut setup, PLACE_RESISTOR, json!({"x_nm":i * 20_320_000,"y_nm":0}));
    }
    for row in 0..30 {
        let y = 25_400_000 + row * 5_080_000;
        apply(&mut setup, DRAW_WIRE, json!({"from":{"x_nm":0,"y_nm":y},"to":{"x_nm":101_600_000,"y_nm":y},"bends":[],"auto_heal":false}));
    }
    apply(&mut setup, sheets::CREATE_SHEET, json!({"name":"Second"}));
    let sheet = setup.project().unwrap().sheets().next().unwrap().target.id();
    let project = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(project.clone());
    let mut session = Session::default();
    session.open_snapshot(project);
    let mut live = OpenEditor { session, blocked: false };

    let catalog = call_editor(&mut live, &json!({"method":"engine.commands","params":{}})).unwrap();
    assert!(catalog.as_array().unwrap().iter().any(|command| command["id"] == sheet_inspect::INSPECT_SHEET), "live discovery lists the query");

    let mut query = json!({"command":sheet_inspect::INSPECT_SHEET,"inspect":false,"params":{"sheet":sheet,"limit":10}});
    let mut seen = Vec::new();
    let first_revision = live.session.revision();
    loop {
        let page = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
        assert_eq!(headless.call("engine.execute", query.clone()).unwrap(), page);
        assert!(page.get("project").is_none(), "ordinary inspection stays suppressed");
        assert!(serde_json::to_vec(&page).unwrap().len() < crate::live::MAX_REPLY_BYTES / 100);
        seen.extend(page["sheet"]["objects"].as_array().unwrap().iter().map(|o| (o["kind"].clone(), o["record"]["id"].clone())));
        let Some(next) = page["sheet"]["next"].as_object() else { break };
        query["params"]["offset"] = next["offset"].clone();
        query["params"]["expected_revision"] = next["expected_revision"].clone();
    }
    assert_eq!(seen.iter().filter(|(kind, _)| kind == "symbol").count(), 6);
    assert_eq!(seen.iter().filter(|(kind, _)| kind == "wire").count(), 30);
    assert_eq!(live.session.revision(), first_revision, "the query publishes nothing");

    let omitted = json!({"command":sheet_inspect::INSPECT_SHEET,"inspect":false,"params":{}});
    let refusal = call_editor(&mut live, &json!({"method":"engine.execute","params":omitted})).unwrap_err();
    assert_eq!(refusal.code(), pcbcraft_engine::error_codes::ErrorCode::InvalidParams.as_str());
    assert_eq!(headless.call("engine.execute", omitted).unwrap_err(), refusal);

    query["params"]["offset"] = json!(10);
    query["params"]["expected_revision"] = json!(first_revision + 1);
    let refusal = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap_err();
    assert_eq!(refusal.code(), pcbcraft_engine::error_codes::ErrorCode::StaleRevision.as_str());
    assert_eq!(headless.call("engine.execute", query).unwrap_err(), refusal);
}

/// Two placed resistors on one 35 µm two-layer board, with their connected pads
/// joined by a three-segment front route that detours above the pads. Returns the
/// snapshot, its board, the net's persistent target, the source and load pads, the
/// pad centers and the detour height.
struct RoutedPair {
    project: Arc<pcbcraft_engine::Project>,
    board: Value,
    target: Value,
    source: Value,
    load: Value,
    start: pcbcraft_engine::schematic::Point,
    end: pcbcraft_engine::schematic::Point,
    above: i64,
}

/// Build the [`RoutedPair`] fixture through the ordinary shared command path.
fn routed_pair() -> RoutedPair {
    use pcbcraft_engine::{
        ADD_TRACKS, ASSIGN_FOOTPRINT, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, SET_BOARD_SETUP,
        board::setup::LayerPurpose,
    };
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({"create_board":true}));
    apply(&mut setup, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    apply(&mut setup, PLACE_RESISTOR, json!({"x_nm":25_400_000,"y_nm":0}));
    {
        // Assign and place both footprints so their pads carry net membership.
        let project = setup.project().unwrap();
        let components: Vec<_> = project.components().map(|component| component.id().to_owned()).collect();
        let package = project.footprint_catalog().into_iter().find(|package| package.id == "resistor-0402").unwrap();
        for (index, component) in components.iter().enumerate() {
            apply(
                &mut setup,
                ASSIGN_FOOTPRINT,
                json!({
                "component":component,"library":package.library,"definition":package.id,
                "definition_revision":package.revision,"mapping":{"1":"2","2":"1"}}),
            );
            apply(&mut setup, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":if index == 0 { 0 } else { 25_400_000 },"y_nm":0}));
        }
    }
    apply(&mut setup, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
    apply(&mut setup, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let board = setup.project().unwrap().board_target().unwrap().board;
    {
        // Give both copper strata a finished 35 µm thickness through the shared setup command.
        let project = setup.project().unwrap();
        let mut board_setup = serde_json::to_value(project.board_setup().unwrap()).unwrap();
        for stratum in board_setup["stackup"]["strata"].as_array_mut().unwrap() {
            if stratum["kind"] == "copper" {
                stratum["thickness_nm"] = json!(35_000);
            }
        }
        if board_setup["stackup"].get("layer_groups").is_none() {
            board_setup["stackup"]["layer_groups"] = json!([]);
        }
        apply(&mut setup, SET_BOARD_SETUP, json!({"board":board,"setup":board_setup}));
    }
    let project = setup.project().unwrap();
    let board_view = project.boards().next().unwrap();
    let layer = board_view
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(pcbcraft_engine::board::setup::Side::Front))
        .unwrap()
        .id;
    // The connected net's two pads, one per footprint, with their addresses.
    let mut net_pads: Vec<(i64, serde_json::Value, pcbcraft_engine::schematic::Point)> = Vec::new();
    for footprint in board_view.footprints() {
        for pad in footprint.pads {
            if let Some(_net) = pad.net_membership {
                net_pads.push((pad.center.x_nm, json!({"footprint":footprint.id,"pad":pad.number}), pad.center));
            }
        }
    }
    net_pads.sort_by_key(|(x, _, _)| *x);
    let (source, load, start, end) = (net_pads[0].1.clone(), net_pads[1].1.clone(), net_pads[0].2, net_pads[1].2);
    // Detour above the pads so the route never crosses the neighboring pads.
    let above = start.y_nm + 2_000_000;
    apply(
        &mut setup,
        ADD_TRACKS,
        json!({"board":board,"layer":layer,"points":[
            start, {"x_nm":start.x_nm,"y_nm":above}, {"x_nm":end.x_nm,"y_nm":above}, end],
            "width_nm":200_000}),
    );
    let project = setup.snapshot().unwrap();
    let target = {
        let project = setup.project().unwrap();
        let registry = project.inspect_net_registry().unwrap();
        let net = registry["nets"].as_array().unwrap().iter().find(|net| net["id"].is_string()).unwrap()["id"].clone();
        json!({"kind":"persistent","project":project.id(),"scope":project.net_scope(),"net":net})
    };
    RoutedPair { project, board: json!(board), target, source, load, start, end, above }
}

#[test]
fn voltage_drop_shares_live_and_headless_reports() {
    use pcbcraft_engine::board::power;
    let RoutedPair { project, board, target, source, load, start, end, above } = routed_pair();
    let query = json!({"command":power::VOLTAGE_DROP,"inspect":false,"params":{
        "target":target,
        "source":source,
        "loads":[{"target":load,"current":{"value":"0.5","unit":"A"}}],
        "temperature_rise":{"value":"10","unit":"K"}
    }});
    let selected = project.boards().next().unwrap().tracks()[0].id;
    let mut headless = Headless::with_scope(pcbcraft_engine::SessionScope::ReadOnly, Some(project.clone()));
    let mut session = Session::default();
    session.open_snapshot(project);
    let mut live = OpenEditor { session, blocked: false };
    let read_context = json!({"command":power::VOLTAGE_DROP_CONTEXT,"inspect":false,"params":{"board":board,"track":selected}});
    let live_request = json!({"method":"engine.execute","params":read_context});
    let context = call_editor(&mut live, &live_request).unwrap();
    assert_eq!(headless.call("engine.execute", read_context).unwrap(), context);
    assert_eq!(context["revision"], live.session.revision());
    let context = &context["voltage_drop_context"];
    assert_eq!(context["net"]["target"], query["params"]["target"]);
    let pads = context["pads"].as_array().unwrap();
    assert_eq!(pads.len(), 2);
    assert!(pads.iter().all(|row| row["terminal"] == "1" && row["target"]["pad"] == "2"));
    for catalog in
        [headless.call("engine.commands", json!({})).unwrap(), call_editor(&mut live, &json!({"method":"engine.commands","params":{}})).unwrap()]
    {
        let context_cmd =
            catalog.as_array().unwrap().iter().find(|entry| entry["id"] == power::VOLTAGE_DROP_CONTEXT).expect("the context is discoverable");
        assert_eq!(context_cmd["params"]["required"], json!(["board", "track"]));
        assert_eq!(context_cmd["params"]["properties"]["track"]["format"], "uuid");
    }
    let report = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(headless.call("engine.execute", query.clone()).unwrap(), report);
    let analysis = &report["voltage_drop"];
    assert_eq!(analysis["version"], 1);
    assert_eq!(analysis["status"], "calculated", "reasons: {}", analysis["reasons"]);
    assert_eq!(analysis["loads"][0]["current"]["provenance"], "request");
    let length = (2. * ((above - start.y_nm) as f64) + (end.x_nm - start.x_nm) as f64) * 1e-9;
    let expected = 0.5 * 1.724e-8 * 1.0393 * length / (0.0002 * 0.000035);
    let drop: f64 = analysis["loads"][0]["drop_v"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
    assert!((drop - expected).abs() < 1e-9, "drop was {drop}, expected {expected}");
    assert_eq!(analysis["edges"].as_array().unwrap().len(), 3);

    // The route-quality report is the same read on both hosts, leaves the live
    // revision alone and finds nothing wrong with this square detour.
    use pcbcraft_engine::board::route_quality::ROUTE_QUALITY;
    let revision = live.session.revision();
    for catalog in
        [headless.call("engine.commands", json!({})).unwrap(), call_editor(&mut live, &json!({"method":"engine.commands","params":{}})).unwrap()]
    {
        let command = catalog.as_array().unwrap().iter().find(|entry| entry["id"] == ROUTE_QUALITY).expect("the report is discoverable");
        assert_eq!(command["params"]["properties"]["limit"]["maximum"], 500);
    }
    let quality = json!({"command":ROUTE_QUALITY,"inspect":false,"params":{"target":query["params"]["target"]}});
    let report = call_editor(&mut live, &json!({"method":"engine.execute","params":quality})).unwrap();
    assert_eq!(headless.call("engine.execute", quality).unwrap(), report);
    assert_eq!(live.session.revision(), revision);
    assert_eq!(report["revision"], revision);
    let quality = &report["route_quality"];
    assert_eq!(quality["net_total"], 1);
    assert_eq!(quality["nets"][0]["status"], "complete");
    assert_eq!(quality["nets"][0]["routed_length_nm"], json!(2 * (above - start.y_nm) + (end.x_nm - start.x_nm)));
    assert_eq!(quality["finding_total"], 0, "{}", quality["findings"]);
}

/// Live and headless placement and swap reports agree without advancing the project revision.
#[test]
fn placement_report_shares_live_and_headless_reports() {
    use pcbcraft_engine::{ASSIGN_FOOTPRINT, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, board::placement_report::PLACEMENT_REPORT};
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({"create_board":true}));
    apply(&mut setup, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    apply(&mut setup, PLACE_RESISTOR, json!({"x_nm":25_400_000,"y_nm":0}));
    let components: Vec<_> = setup.project().unwrap().components().map(|component| component.id().to_owned()).collect();
    let package = setup.project().unwrap().footprint_catalog().into_iter().find(|package| package.id == "resistor-0402").unwrap();
    for (index, component) in components.iter().enumerate() {
        apply(
            &mut setup,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":package.library,"definition":package.id,
                "definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
        );
        apply(&mut setup, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":index as i64 * 4_000_000}));
    }
    apply(&mut setup, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
    apply(&mut setup, INITIALIZE_UPDATE_BASELINE, json!({}));
    let project = setup.snapshot().unwrap();
    let query = json!({"command":PLACEMENT_REPORT,"inspect":false,"params":{"limit":3}});
    let mut headless = Headless::with_project(project.clone());
    let mut session = Session::default();
    session.open_snapshot(project);
    let revision = session.revision();
    let mut live = OpenEditor { session, blocked: false };
    let report = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(headless.call("engine.execute", query.clone()).unwrap(), report);
    assert_eq!(live.session.revision(), revision);
    let placement = &report["placement_report"];
    assert_eq!(
        (placement["airwires"].as_u64(), placement["length_nm"].as_i64(), placement["crossings"].as_u64()),
        (Some(1), Some(4_000_000), Some(0))
    );
    assert_eq!(placement["limit"], 3);

    // Identical resistor pins have no declared equivalence. Neither host may infer it.
    let query = json!({"command":"pcb.propose_swaps","inspect":false,"params":{"limit":3}});
    let swaps = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(headless.call("engine.execute", query).unwrap(), swaps);
    assert_eq!(swaps["swap_proposals"]["proposals"]["rows"], json!([]));
    assert_eq!(swaps["swap_proposals"]["parts"], 0);
    assert_eq!(live.session.revision(), revision);
}

/// Force vectors are one engine read on both hosts: live and headless MCP return the same rows
/// with inspection suppressed, and the live revision is unchanged by the read.
#[test]
fn placement_forces_shares_live_and_headless_reports() {
    use pcbcraft_engine::{ASSIGN_FOOTPRINT, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, board::placement_forces::PLACEMENT_FORCES};
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({"create_board":true}));
    apply(&mut setup, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    apply(&mut setup, PLACE_RESISTOR, json!({"x_nm":25_400_000,"y_nm":0}));
    let components: Vec<_> = setup.project().unwrap().components().map(|component| component.id().to_owned()).collect();
    let package = setup.project().unwrap().footprint_catalog().into_iter().find(|package| package.id == "resistor-0402").unwrap();
    for (index, component) in components.iter().enumerate() {
        apply(
            &mut setup,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":package.library,"definition":package.id,
                "definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
        );
        apply(&mut setup, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":index as i64 * 4_000_000}));
    }
    apply(&mut setup, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
    apply(&mut setup, INITIALIZE_UPDATE_BASELINE, json!({}));
    let project = setup.snapshot().unwrap();
    let query = json!({"command":PLACEMENT_FORCES,"inspect":false,"params":{"limit":5}});
    let mut headless = Headless::with_project(project.clone());
    let mut session = Session::default();
    session.open_snapshot(project);
    let revision = session.revision();
    let mut live = OpenEditor { session, blocked: false };
    for catalog in
        [headless.call("engine.commands", json!({})).unwrap(), call_editor(&mut live, &json!({"method":"engine.commands","params":{}})).unwrap()]
    {
        assert!(catalog.as_array().unwrap().iter().any(|entry| entry["id"] == PLACEMENT_FORCES), "the force vectors are discoverable");
    }
    let report = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(headless.call("engine.execute", query.clone()).unwrap(), report);
    assert_eq!(live.session.revision(), revision);
    assert_eq!(report["revision"], revision);
    let forces = &report["placement_forces"];
    assert_eq!(forces["limit"], 5);
    let rows = forces["footprints"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    // One airwire: each part may move onto the other's pad, which leaves it zero long.
    for row in rows {
        assert_eq!(row["airwires"], 1);
        assert_eq!(row["airwire_length_nm"], 4_000_000);
        assert_eq!(row["length_nm"], 4_000_000);
        assert_eq!(row["airwire_length_at_target_nm"], 0);
    }
}

/// Route length is one engine command on both hosts: live and headless MCP list it
/// and return the same report with inspection suppressed, and the live revision is
/// unchanged by the read.
#[test]
fn route_length_shares_live_and_headless_reports() {
    use pcbcraft_engine::board::route_length::MEASURE_ROUTES;
    let RoutedPair { project, target, source, load, start, end, above, .. } = routed_pair();
    let query = json!({"command":MEASURE_ROUTES,"inspect":false,"params":{"target":target,"from":source,"to":load}});
    let mut headless = Headless::with_scope(pcbcraft_engine::SessionScope::ReadOnly, Some(project.clone()));
    let mut session = Session::default();
    session.open_snapshot(project);
    let mut live = OpenEditor { session, blocked: false };
    let revision = live.session.revision();
    for catalog in
        [headless.call("engine.commands", json!({})).unwrap(), call_editor(&mut live, &json!({"method":"engine.commands","params":{}})).unwrap()]
    {
        let command = catalog.as_array().unwrap().iter().find(|entry| entry["id"] == MEASURE_ROUTES).expect("route length is discoverable");
        // `target` may be left out when `pair` names a saved pair, so nothing is required.
        assert_eq!(command["params"]["required"], json!([]));
    }
    let report = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(headless.call("engine.execute", query.clone()).unwrap(), report);
    assert_eq!(live.session.revision(), revision);
    assert_eq!(report["revision"], revision);
    let path = &report["route_length"]["path"];
    assert_eq!(path["status"], "measured", "reasons: {}", path["reasons"]);
    assert_eq!(path["length_nm"], json!(2 * (above - start.y_nm) + (end.x_nm - start.x_nm)));
    assert_eq!(report["route_length"]["totals"]["tracks"], 3);
}

/// The matching-group report is one engine command on both hosts: live and headless MCP list
/// it and return the same report with inspection suppressed, the routed member is measured
/// between its pads, the padless member is listed with a reason, and the read changes no
/// revision.
#[test]
fn matching_group_report_shares_live_and_headless_reports() {
    use pcbcraft_engine::board::matching_groups::{CREATE, report::REPORT};
    let RoutedPair { project, target, start, end, above, .. } = routed_pair();
    let mut setup = Session::default();
    setup.open_snapshot(project);
    apply(&mut setup, pcbcraft_engine::net_labels::ADD, json!({"name":"SPARE","style":"local","x_nm":0,"y_nm":50_800_000}));
    let spare = setup.inspect()["project"]["net_registry"]["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["primary"]["kind"] == "label")
        .expect("the label adds its own net")["id"]
        .clone();
    apply(
        &mut setup,
        CREATE,
        json!({"name":"lane","members":[{"kind":"net","net":target["net"]},{"kind":"net","net":spare}],
            "tolerance":{"kind":"absolute","length_nm":1_000_000}}),
    );
    let snapshot = setup.snapshot().unwrap();
    let query = json!({"command":REPORT,"inspect":false,"params":{}});
    let mut headless = Headless::with_scope(pcbcraft_engine::SessionScope::ReadOnly, Some(snapshot.clone()));
    let mut session = Session::default();
    session.open_snapshot(snapshot);
    let mut live = OpenEditor { session, blocked: false };
    let revision = live.session.revision();
    for catalog in
        [headless.call("engine.commands", json!({})).unwrap(), call_editor(&mut live, &json!({"method":"engine.commands","params":{}})).unwrap()]
    {
        assert!(catalog.as_array().unwrap().iter().any(|entry| entry["id"] == REPORT), "the report is discoverable");
    }
    let report = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(headless.call("engine.execute", query.clone()).unwrap(), report);
    assert_eq!(live.session.revision(), revision);
    assert_eq!(report["revision"], revision);
    let group = &report["matching_group_report"]["groups"][0];
    assert_eq!(group["status"], "incomplete", "{group:#}");
    let members = group["members"].as_array().unwrap();
    let routed = members.iter().find(|row| row["member"]["net"] == target["net"]).unwrap();
    assert_eq!(routed["status"], "measured", "{routed:#}");
    assert_eq!(routed["length_nm"], json!(2 * (above - start.y_nm) + (end.x_nm - start.x_nm)));
    let padless = members.iter().find(|row| row["member"]["net"] == spare).unwrap();
    assert_ne!(padless["status"], "measured");
    assert!(!padless["reasons"].as_array().unwrap().is_empty());
}

/// The signal-path measurement is one engine command on both hosts: live and
/// headless MCP list it with its required pads and return the same report with
/// inspection suppressed. Two pads of one net are a path with no series parts.
#[test]
fn signal_path_shares_live_and_headless_reports() {
    use pcbcraft_engine::board::route_length::MEASURE_SIGNAL_PATH;
    let RoutedPair { project, source, load, start, end, above, .. } = routed_pair();
    let query = json!({"command":MEASURE_SIGNAL_PATH,"inspect":false,"params":{"from":source,"to":load}});
    let mut headless = Headless::with_scope(pcbcraft_engine::SessionScope::ReadOnly, Some(project.clone()));
    let mut session = Session::default();
    session.open_snapshot(project);
    let mut live = OpenEditor { session, blocked: false };
    let revision = live.session.revision();
    for catalog in
        [headless.call("engine.commands", json!({})).unwrap(), call_editor(&mut live, &json!({"method":"engine.commands","params":{}})).unwrap()]
    {
        let command = catalog.as_array().unwrap().iter().find(|entry| entry["id"] == MEASURE_SIGNAL_PATH).expect("the signal path is discoverable");
        assert_eq!(command["params"]["required"], json!(["from", "to"]));
    }
    let report = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(headless.call("engine.execute", query.clone()).unwrap(), report);
    assert_eq!(live.session.revision(), revision);
    let path = &report["signal_path"];
    assert_eq!(path["status"], "measured", "reasons: {}", path["reasons"]);
    assert_eq!(path["series_parts"], json!([]));
    assert_eq!(path["length_nm"], json!(2 * (above - start.y_nm) + (end.x_nm - start.x_nm)));
}

/// The impedance estimate is one engine command on both hosts: live and headless MCP list it,
/// return the same report with inspection suppressed, and leave the live revision unchanged.
/// The fixture's stackup gives the 35 µm copper; the request gives the rest.
#[test]
fn impedance_estimate_shares_live_and_headless_reports() {
    use pcbcraft_engine::board::impedance::ESTIMATE_IMPEDANCE;
    let RoutedPair { project, board, .. } = routed_pair();
    let query = json!({"command":ESTIMATE_IMPEDANCE,"inspect":false,"params":{
        "board":board,"side":"front","width_nm":400_000,
        "section":{"height_nm":300_000,"dk_millionths":4_200_000},
        "cover":{"thickness_nm":20_000,"dk_millionths":3_500_000},
        "target":{"min_milliohm":55_000,"max_milliohm":61_000},"error_bound_millionths":20_000}});
    let mut headless = Headless::with_scope(pcbcraft_engine::SessionScope::ReadOnly, Some(project.clone()));
    let mut session = Session::default();
    session.open_snapshot(project);
    let mut live = OpenEditor { session, blocked: false };
    let revision = live.session.revision();
    for catalog in
        [headless.call("engine.commands", json!({})).unwrap(), call_editor(&mut live, &json!({"method":"engine.commands","params":{}})).unwrap()]
    {
        let command = catalog.as_array().unwrap().iter().find(|entry| entry["id"] == ESTIMATE_IMPEDANCE).expect("the estimate is discoverable");
        assert_eq!(command["params"]["required"], json!([]));
        assert_eq!(command["params"]["oneOf"][1]["required"], json!(["side", "width_nm"]));
    }
    let report = call_editor(&mut live, &json!({"method":"engine.execute","params":query})).unwrap();
    assert_eq!(headless.call("engine.execute", query.clone()).unwrap(), report);
    assert_eq!(live.session.revision(), revision);
    let impedance = &report["impedance"];
    assert_eq!(impedance["status"], "estimated", "reasons: {}", impedance["reasons"]);
    assert_eq!(impedance["inputs"]["copper_thickness_nm"]["source"], "stackup");
    assert_eq!(impedance["inputs"]["cover"]["source"], "request");
    // 58.09 Ω from the published formula; ±2% stays inside the 55–61 Ω band.
    assert!((impedance["estimate"]["z0_ohms"].as_f64().unwrap() - 58.0856).abs() < 1e-3, "{}", impedance["estimate"]);
    assert_eq!(impedance["band"]["decision"], "keep");
}

/// A candidate preview returns authored matches on both adapters with project inspection off,
/// publishes the same constrained pattern schema, respects modal guards, and refuses malformed
/// patterns identically on live and headless adapters without mutating state.
#[test]
fn class_pattern_preview_keeps_live_and_headless_payload() {
    use pcbcraft_engine::error_codes::ErrorCode;
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({}));
    apply(&mut setup, pcbcraft_engine::net_labels::ADD, json!({"name":"GND","style":"global","x_nm":0,"y_nm":0}));
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut session = Session::default();
    session.open_snapshot(snapshot.clone());
    let revision = session.revision();
    let mut editor = OpenEditor { session, blocked: false };
    let command = nets::FIND_CLASS_CANDIDATES;
    let catalogs = [headless.call("engine.commands", json!({})).unwrap(), call_editor(&mut editor, &json!({"method":"engine.commands"})).unwrap()];
    for catalog in catalogs {
        let entry = catalog.as_array().unwrap().iter().find(|entry| entry["id"] == command).unwrap();
        let properties = &entry["params"]["properties"];
        let pattern_schema = &properties["pattern"];
        assert_eq!(pattern_schema["minLength"], 1);
        assert_eq!(pattern_schema["maxLength"], 200);
        assert_eq!(pattern_schema["pattern"], "^[^\\u0000-\\u001f\\u007f-\\u009f]+(?![\\s\\S])");
        assert_eq!(properties["offset"]["type"], "integer");
        assert_eq!(properties["offset"]["minimum"], 0);
        assert_eq!(properties["offset"]["maximum"], u32::MAX);
        assert_eq!(properties["name_offset"]["type"], "integer");
        assert_eq!(properties["name_offset"]["minimum"], 0);
        assert_eq!(properties["name_offset"]["maximum"], u32::MAX);
        assert_eq!(properties["limit"]["type"], "integer");
        assert_eq!(properties["limit"]["minimum"], 1);
        assert_eq!(properties["limit"]["maximum"], nets::candidates::MAX_LIMIT);
        assert_eq!(properties["max_bytes"]["type"], "integer");
        assert_eq!(properties["max_bytes"]["minimum"], nets::candidates::MIN_MAX_BYTES);
        assert_eq!(properties["max_bytes"]["maximum"], nets::candidates::MAX_MAX_BYTES);
        assert_eq!(properties["expected_revision"]["type"], "integer");
        assert_eq!(properties["expected_revision"]["minimum"], 0);
    }
    let request = json!({"command":command,"inspect":false,"params":{"pattern":"G*"}});
    editor.blocked = true;
    let blocked = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap_err();
    assert_eq!(blocked.code(), ErrorCode::Unavailable.as_str());
    assert!(blocked.message().contains("dialog"));
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    assert_eq!(editor.session.revision(), revision);
    editor.blocked = false;

    for bad_pattern in ["", "GND\n"] {
        let bad = json!({"command":command,"inspect":false,"params":{"pattern":bad_pattern}});
        let live_err = call_editor(&mut editor, &json!({"method":"engine.execute","params":bad})).unwrap_err();
        let headless_err = headless.call("engine.execute", bad).unwrap_err();
        assert_eq!(live_err.code(), ErrorCode::InvalidParams.as_str());
        assert_eq!(headless_err.code(), ErrorCode::InvalidParams.as_str());
        assert_eq!(live_err.message(), headless_err.message());
        assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
        assert_eq!(editor.session.revision(), revision);
    }

    let result = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap();
    assert_eq!(result, headless.call("engine.execute", request).unwrap());
    assert_eq!(result["revision"], json!(revision));
    assert_eq!(result["pattern"], "G*");
    let candidates = result["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0]["names"], json!(["GND"]));
    assert_eq!(result["unregistered"], json!([]));
    assert_eq!(result["total"], 1);
    assert_eq!(result["returned"], 1);
    assert_eq!(result["next"], Value::Null);
    assert!(result.get("project").is_none());
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    assert_eq!(editor.session.revision(), revision);
}

/// Broad `nets.find_class_candidates` queries stay within the default byte budget in both live
/// and headless MCP hosts, reassemble deterministically across pages, and refuse stale or
/// unanchored continuations identically.
#[test]
fn class_pattern_preview_pages_deterministically_in_live_and_headless() {
    use pcbcraft_engine::error_codes::ErrorCode;
    let mut setup = Session::default();
    apply(&mut setup, "project.new", json!({}));
    for index in 0..250usize {
        apply(
            &mut setup,
            pcbcraft_engine::net_labels::ADD,
            json!({
                "name": format!("SIG_{index:03}"),
                "style": "local",
                "x_nm": (index % 25) as i64 * 10_000_000,
                "y_nm": (index / 25) as i64 * 10_000_000,
            }),
        );
    }
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut session = Session::default();
    session.open_snapshot(snapshot.clone());
    let revision = session.revision();
    let mut editor = OpenEditor { session, blocked: false };

    let mut query = json!({"command":nets::FIND_CLASS_CANDIDATES,"inspect":false,"params":{"pattern":"*"}});
    let mut seen_names = Vec::new();
    let mut pages = 0usize;
    loop {
        let live_page = call_editor(&mut editor, &json!({"method":"engine.execute","params":query})).unwrap();
        let headless_page = headless.call("engine.execute", query.clone()).unwrap();
        assert_eq!(headless_page, live_page);
        let bytes = serde_json::to_vec(&live_page).unwrap().len() as u64;
        assert_eq!(live_page["bytes"], json!(bytes));
        assert!(bytes <= nets::candidates::DEFAULT_MAX_BYTES, "page bytes {bytes} exceeded default budget");
        assert!(bytes < (crate::live::MAX_REPLY_BYTES / 100) as u64);
        assert!(live_page.get("project").is_none());
        seen_names.extend(live_page["candidates"].as_array().unwrap().iter().map(|row| row["names"].clone()));
        pages += 1;
        let Some(next) = live_page["next"].as_object() else { break };
        query["params"]["offset"] = next["offset"].clone();
        query["params"]["expected_revision"] = next["expected_revision"].clone();
    }
    assert!(pages > 1, "250 matches must span multiple bounded pages");
    let expected: Vec<Value> = (0..250).map(|index| json!([format!("SIG_{index:03}")])).collect();
    assert_eq!(seen_names, expected);
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    assert_eq!(editor.session.revision(), revision);

    let stale = json!({"command":nets::FIND_CLASS_CANDIDATES,"inspect":false,"params":{"pattern":"*","offset":1,"expected_revision":revision + 1}});
    let live_stale = call_editor(&mut editor, &json!({"method":"engine.execute","params":stale})).unwrap_err();
    let headless_stale = headless.call("engine.execute", stale).unwrap_err();
    assert_eq!(live_stale.code(), ErrorCode::StaleRevision.as_str());
    assert_eq!(headless_stale, live_stale);

    let unanchored = json!({"command":nets::FIND_CLASS_CANDIDATES,"inspect":false,"params":{"pattern":"*","offset":1}});
    let live_unanchored = call_editor(&mut editor, &json!({"method":"engine.execute","params":unanchored})).unwrap_err();
    let headless_unanchored = headless.call("engine.execute", unanchored).unwrap_err();
    assert_eq!(live_unanchored.code(), ErrorCode::InvalidParams.as_str());
    assert_eq!(headless_unanchored, live_unanchored);

    let unanchored_name = json!({"command":nets::FIND_CLASS_CANDIDATES,"inspect":false,"params":{"pattern":"*","name_offset":1}});
    let live_unanchored_name = call_editor(&mut editor, &json!({"method":"engine.execute","params":unanchored_name})).unwrap_err();
    let headless_unanchored_name = headless.call("engine.execute", unanchored_name).unwrap_err();
    assert_eq!(live_unanchored_name.code(), ErrorCode::InvalidParams.as_str());
    assert_eq!(headless_unanchored_name, live_unanchored_name);

    // A single net with 200 long aliases (>32 KB unsplit) splits strictly within DEFAULT_MAX_BYTES
    // in both live and headless MCP hosts and reassembles deterministically.
    let mut wide = Session::default();
    apply(&mut wide, "project.new", json!({}));
    let prefix = "WIDE_".to_owned() + &"X".repeat(191);
    for alias in 0..200usize {
        apply(&mut wide, pcbcraft_engine::net_labels::ADD, json!({"name":format!("{prefix}{alias:04}"),"style":"local","x_nm":0,"y_nm":0}));
    }
    let wide_snapshot = wide.snapshot().unwrap();
    let mut wide_headless = Headless::with_project(wide_snapshot.clone());
    let mut wide_session = Session::default();
    wide_session.open_snapshot(wide_snapshot);
    let mut wide_editor = OpenEditor { session: wide_session, blocked: false };
    let mut wide_query = json!({"command":nets::FIND_CLASS_CANDIDATES,"inspect":false,"params":{"pattern":"*"}});
    let mut wide_names = Vec::new();
    let mut wide_pages = 0usize;
    loop {
        let live_page = call_editor(&mut wide_editor, &json!({"method":"engine.execute","params":wide_query})).unwrap();
        let headless_page = wide_headless.call("engine.execute", wide_query.clone()).unwrap();
        assert_eq!(headless_page, live_page);
        let bytes = serde_json::to_vec(&live_page).unwrap().len() as u64;
        assert_eq!(live_page["bytes"], json!(bytes));
        assert!(bytes <= nets::candidates::DEFAULT_MAX_BYTES, "wide page {bytes} exceeded default budget");
        let entry = &live_page["candidates"][0];
        assert_eq!(entry["total_names"], 200);
        assert_eq!(entry["name_offset"], wide_names.len());
        wide_names.extend(entry["names"].as_array().unwrap().iter().cloned());
        wide_pages += 1;
        let Some(next) = live_page["next"].as_object() else { break };
        wide_query["params"]["offset"] = next["offset"].clone();
        wide_query["params"]["expected_revision"] = next["expected_revision"].clone();
        if let Some(name_offset) = next.get("name_offset") {
            wide_query["params"]["name_offset"] = name_offset.clone();
        } else {
            wide_query["params"].as_object_mut().unwrap().remove("name_offset");
        }
    }
    assert!(wide_pages > 1, "200 200-char aliases must span multiple bounded MCP pages");
    let expected_wide: Vec<Value> = (0..200).map(|alias| json!(format!("{prefix}{alias:04}"))).collect();
    assert_eq!(wide_names, expected_wide);
}

/// Creating a pair through MCP answers with the stored record in both the live and headless
/// hosts, in the inspection shape, even when the caller disabled project inspection.
#[test]
fn create_pair_replies_with_the_record_in_live_and_headless() {
    let mut setup = circuit(4);
    apply(&mut setup, CONNECT_PINS, json!({"from":{"symbol":"symbol-4","terminal":"1"},"to":{"symbol":"symbol-5","terminal":"1"}}));
    apply(&mut setup, nets::PROMOTE, json!({"anchor":{"symbol":"symbol-2","terminal":"1"}}));
    apply(&mut setup, nets::PROMOTE, json!({"anchor":{"symbol":"symbol-4","terminal":"1"}}));
    let snapshot = setup.snapshot().unwrap();
    let records = snapshot.inspect_net_registry().unwrap()["records"].as_array().unwrap().clone();
    assert_eq!(records.len(), 2, "two promoted nets");
    let (positive, negative) = (records[0]["id"].clone(), records[1]["id"].clone());
    let pair = nets::new_pair_id().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut session = Session::default();
    session.open_snapshot(snapshot);
    let revision = session.revision();
    let mut editor = OpenEditor { session, blocked: false };
    let request = json!({"command":nets::CREATE_PAIR,"inspect":false,"params":{"pair":pair,"name":"Data","positive":positive,"negative":negative,"expected_revision":revision}});
    let headless_reply = headless.call("engine.execute", request.clone()).unwrap();
    let live_reply = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap();
    assert_eq!(live_reply, headless_reply);
    for reply in [&headless_reply, &live_reply] {
        assert_eq!(reply["pair"]["id"], json!(pair));
        assert_eq!(reply["pair"]["name"], json!("Data"));
        assert_eq!((reply["pair"]["positive"].clone(), reply["pair"]["negative"].clone()), (positive.clone(), negative.clone()));
        assert!(reply["pair"].get("state").is_none());
    }
}

/// Part-field candidate previews publish the same constrained field/pattern schemas on live and
/// headless adapters, respect modal guards, refuse malformed inputs identically without mutating
/// state, and return matching part instances with their group sets when inspection is off.
#[test]
fn part_group_field_preview_keeps_live_and_headless_payload() {
    use pcbcraft_engine::{error_codes::ErrorCode, part_groups as groups};
    let mut setup = circuit(2);
    let part_instance = setup.project().unwrap().part_instance_addresses().next().unwrap();
    let symbol = setup.project().unwrap().symbols().iter().find(|sym| sym.component_id() == part_instance).unwrap().id();
    let part = setup.project().unwrap().components().find(|p| p.id() == part_instance).unwrap();
    let (reference, value, mut metadata) = (part.reference().to_owned(), part.value().to_owned(), part.metadata.clone());
    metadata.fields.insert(
        pcbcraft_engine::schematic::fields::new_id().unwrap(),
        pcbcraft_engine::schematic::fields::Field { name: "Rating".into(), value: "HV\"界\\".into() },
    );
    apply(&mut setup, pcbcraft_engine::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":reference,"value":value,"metadata":metadata}));
    apply(&mut setup, groups::CREATE, json!({"name":"HighVoltage"}));
    let group = setup.project().unwrap().part_groups().groups[0].id;
    apply(&mut setup, groups::SET_GROUPS, json!({"part_instance":part_instance,"groups":[group]}));

    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut session = Session::default();
    session.open_snapshot(snapshot.clone());
    let revision = session.revision();
    let mut editor = OpenEditor { session, blocked: false };
    let command = groups::FIND_GROUP_CANDIDATES;

    let catalogs = [headless.call("engine.commands", json!({})).unwrap(), call_editor(&mut editor, &json!({"method":"engine.commands"})).unwrap()];
    for catalog in catalogs {
        let entry = catalog.as_array().unwrap().iter().find(|entry| entry["id"] == command).unwrap();
        let field_schema = &entry["params"]["properties"]["field"];
        assert_eq!(field_schema["minLength"], 1);
        assert_eq!(field_schema["maxLength"], 64);
        assert!(field_schema["pattern"].as_str().unwrap().ends_with("(?![\\s\\S])"));
        let pattern_schema = &entry["params"]["properties"]["pattern"];
        assert_eq!(pattern_schema["minLength"], 1);
        assert_eq!(pattern_schema["maxLength"], 200);
        assert_eq!(pattern_schema["pattern"], "^[^\\u0000-\\u001f\\u007f-\\u009f]+(?![\\s\\S])");
    }

    let request = json!({"command":command,"inspect":false,"params":{"field":"Rating","pattern":"HV*"}});
    editor.blocked = true;
    let blocked = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap_err();
    assert_eq!(blocked.code(), ErrorCode::Unavailable.as_str());
    assert!(blocked.message().contains("dialog"));
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    assert_eq!(editor.session.revision(), revision);
    editor.blocked = false;

    for bad_params in [
        json!({"field":"","pattern":"HV*"}),
        json!({"field":" Rating","pattern":"HV*"}),
        json!({"field":"Rating\u{3000}","pattern":"HV*"}),
        json!({"field":"Rat\u{85}ing","pattern":"HV*"}),
        json!({"field":"Rating","pattern":""}),
        json!({"field":"Rating","pattern":"HV\n"}),
    ] {
        let bad = json!({"command":command,"inspect":false,"params":bad_params});
        let live_err = call_editor(&mut editor, &json!({"method":"engine.execute","params":bad})).unwrap_err();
        let headless_err = headless.call("engine.execute", bad).unwrap_err();
        assert_eq!(live_err.code(), ErrorCode::InvalidParams.as_str());
        assert_eq!(headless_err.code(), ErrorCode::InvalidParams.as_str());
        assert_eq!(live_err.message(), headless_err.message());
        assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
        assert_eq!(editor.session.revision(), revision);
    }

    for field in ["\u{feff}Rating", "Rating\u{feff}", "Rat\u{3000}ing"] {
        let query = json!({"command":command,"inspect":false,"params":{"field":field,"pattern":"*"}});
        let live = call_editor(&mut editor, &json!({"method":"engine.execute","params":query})).unwrap();
        assert_eq!(live, headless.call("engine.execute", query).unwrap());
        assert_eq!(live["candidates"], json!([]));
    }
    let result = call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap();
    assert_eq!(result, headless.call("engine.execute", request.clone()).unwrap());
    assert_eq!(result["revision"], json!(revision));
    assert_eq!(result["field"], "Rating");
    assert_eq!(result["pattern"], "HV*");
    assert_eq!(result["candidates"], json!([{"part_instance":part_instance,"value":"HV\"界\\","groups":[group]}]));
    assert!(result.get("project").is_none());

    let wire = json!({"method":"engine.execute","params":request});
    let frame_len = serde_json::to_vec(&crate::live::success_reply(&wire, result.clone())).unwrap().len();
    let before = editor.session.inspect();
    for timed in [false, true] {
        let mut run = |limit| {
            let authorize = || panic!("preview requested a commit");
            if timed {
                crate::live::call_editor_with_commit_limit_timed(&mut editor, &wire, limit, &mut crate::timing::EditorTiming::default(), authorize)
            } else {
                crate::live::call_editor_with_commit_limit(&mut editor, &wire, limit, authorize)
            }
        };
        assert_eq!(run(frame_len).unwrap(), result);
        let error = run(frame_len - 1).unwrap_err();
        assert_eq!(error.code(), ErrorCode::CapExceeded.as_str());
        assert!(error.message().contains("narrower"));
    }
    assert_eq!(before, editor.session.inspect());
    assert!(Arc::ptr_eq(&snapshot, &editor.session.snapshot().unwrap()));
    assert_eq!(editor.session.revision(), revision);
}
