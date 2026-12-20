//! MCP-level tests for `engine.execute_batch`: listing, JSON-RPC dispatch, failure shapes,
//! live/mock unavailability, raw-check disjointness and #1103 timing parity.

use serde_json::{Value, json};

use super::{body, call, rpc, server};
use crate::{Backend, EXECUTE_BATCH, Failure, MAX_BATCH_STEPS, Server, tool_definitions};
use pcbcraft_engine::{
    ADD_DRAWING, PLACE_SYMBOL, SET_DRAWING, error_codes::ErrorCode, plugin_host::COMMANDS, schematic::sheet_inspect::INSPECT_SHEET,
};

struct NonBatchBackend;

impl Backend for NonBatchBackend {
    fn call(&mut self, _method: &str, _params: Value) -> Result<Value, Failure> {
        Ok(json!({}))
    }
    fn has_live_editor(&self) -> bool {
        true
    }
    fn describe(&self) -> String {
        "mock live editor".into()
    }
}

#[test]
fn tools_list_offers_execute_batch_only_on_headless_and_non_batch_refuses_it() {
    let mut headless = server();
    let listed = rpc(&mut headless, "tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == EXECUTE_BATCH), "{listed}");
    assert!(!tool_definitions().iter().any(|t| t["name"] == EXECUTE_BATCH), "live bridge list stays unchanged");

    let mut live = Server::new(Box::new(NonBatchBackend));
    let live_list = rpc(&mut live, "tools/list", json!({}));
    let live_tools = live_list["result"]["tools"].as_array().unwrap();
    assert!(!live_tools.iter().any(|t| t["name"] == EXECUTE_BATCH), "{live_list}");

    let reply = call(&mut live, EXECUTE_BATCH, json!({"steps": [{"command": INSPECT_SHEET}]}));
    assert_eq!(reply["isError"], true, "{reply}");
    assert_eq!(reply["structuredContent"]["error"]["code"], ErrorCode::Unavailable.as_str(), "{reply}");
}

#[test]
fn preview_is_advertised_and_preserves_revision() {
    let mut s = server();
    let listed = rpc(&mut s, "tools/list", json!({}));
    let batch = listed["result"]["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == EXECUTE_BATCH).unwrap();
    assert_eq!(batch["inputSchema"]["properties"]["dry_run"]["default"], false);
    let created = body(&call(&mut s, "execute", json!({"command":"project.new","params":{"name":"Base"}})));
    let preview = body(&call(&mut s, EXECUTE_BATCH, json!({"dry_run":true,"steps":[{"command":"project.rename","args":{"name":"Draft"}}]})));
    assert_eq!(preview["changes"]["project"]["changed"], 1);
    assert_eq!(preview["committed"], false);
    assert_eq!(preview["revision"], created["revision"]);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({})))["project"]["name"], "Base");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn cancellation_reaches_in_flight_mcp_request_by_id() {
    use std::{
        io::{BufReader, Cursor, Read},
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Duration,
    };

    struct WaitingBackend(mpsc::Sender<()>);
    impl Backend for WaitingBackend {
        fn describe(&self) -> String {
            "batch test".into()
        }
        fn call(&mut self, _: &str, _: Value) -> Result<Value, Failure> {
            Err(Failure::new(ErrorCode::Unavailable, "only batch requests are supported"))
        }
        fn supports_execute_batch(&self) -> bool {
            true
        }
        fn execute_batch(&mut self, _: Value, flag: Arc<AtomicBool>) -> Result<Value, Failure> {
            self.0.send(()).unwrap();
            let start = std::time::Instant::now();
            while !flag.load(Ordering::Acquire) {
                assert!(start.elapsed() < Duration::from_secs(5), "reader blocked during dispatch");
                std::thread::yield_now();
            }
            Err(Failure::new(ErrorCode::Cancelled, "cancelled"))
        }
    }
    struct AfterStart(mpsc::Receiver<()>, Cursor<Vec<u8>>);
    impl Read for AfterStart {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.1.position() == 0 {
                self.0.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            self.1.read(buf)
        }
    }
    let request =
        json!({"jsonrpc":"2.0","id":"batch","method":"tools/call","params":{"name":EXECUTE_BATCH,"arguments":{"steps":[{"command":INSPECT_SHEET}]}}});
    let cancel = json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"batch"}});
    for timed in [false, true] {
        for pings in [0, 5] {
            let (send, recv) = mpsc::channel();
            let mut s = Server::new(Box::new(WaitingBackend(send)));
            if timed {
                s = s.with_timing(crate::timing::TimingSink::memory().0);
            }
            let mut tail = String::new();
            for id in 0..pings {
                tail.push_str(&json!({"jsonrpc":"2.0","id":id,"method":"ping"}).to_string());
                tail.push('\n');
            }
            tail.push_str(&format!("{cancel}\n"));
            let input = Cursor::new(format!("{request}\n")).chain(AfterStart(recv, Cursor::new(tail.into_bytes())));
            let mut out = Vec::new();
            s.serve_cancellable(BufReader::new(input), &mut out).unwrap();
            let mut replies = serde_json::Deserializer::from_slice(&out).into_iter::<Value>();
            let reply = replies.next().unwrap().unwrap();
            assert_eq!(reply["result"]["structuredContent"]["error"]["code"], "cancelled");
            for id in 0..pings {
                assert_eq!(replies.next().unwrap().unwrap()["id"], id);
            }
            assert!(replies.next().is_none());
        }
    }
}

#[test]
fn json_rpc_batch_commits_two_edits_as_one_undo_step_and_rolls_back_on_refusal() {
    let mut s = server();
    let created = body(&call(&mut s, "execute", json!({"command": "project.new", "params": {"name": "Start"}})));
    let rev = created["revision"].as_u64().unwrap();

    // Two edits in one batch -> one Undo step.
    let res = call(
        &mut s,
        EXECUTE_BATCH,
        json!({
            "expected_revision": rev,
            "steps": [
                {"command": "project.rename", "args": {"name": "AfterBatch"}},
                {"command": PLACE_SYMBOL, "args": {"definition": "resistor", "x_nm": 0, "y_nm": 0}}
            ]
        }),
    );
    assert_ne!(res["isError"], true, "{res}");
    let out = body(&res);
    assert_eq!(out["committed"], true);
    let post_rev = out["revision"].as_u64().unwrap();
    assert!(post_rev > rev);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({})))["revision"], post_rev);
    assert_eq!(out["steps"].as_array().unwrap().len(), 2);

    // Undo once reverts both edits, and Redo once restores them.
    let undone = body(&call(&mut s, "execute", json!({"command": "edit.undo", "params": {}})));
    assert_eq!(undone["project"]["name"], "Start");
    assert_eq!(undone["project"]["sheets"][0]["schematic"]["symbols"].as_array().unwrap().len(), 0);
    let redone = body(&call(&mut s, "execute", json!({"command": "edit.redo", "params": {}})));
    assert_eq!(redone["project"]["name"], "AfterBatch");
    assert_eq!(redone["project"]["sheets"][0]["schematic"]["symbols"].as_array().unwrap().len(), 1);

    // Step 2 of 3 refused (`project.new` off allowlist) -> isError with failed_step=1 and step 2 not_run.
    let before = body(&call(&mut s, "inspect_project", json!({})));
    let failed = call(
        &mut s,
        EXECUTE_BATCH,
        json!({
            "steps": [
                {"command": "project.rename", "args": {"name": "RolledBack"}},
                {"command": "project.new", "args": {}},
                {"command": INSPECT_SHEET}
            ]
        }),
    );
    assert_eq!(failed["isError"], true, "{failed}");
    let err = &failed["structuredContent"]["error"];
    assert_eq!(err["code"], "unavailable");
    assert_eq!(err["details"]["committed"], false);
    assert_eq!(err["details"]["failed_step"], 1);
    assert_eq!(err["details"]["steps"][2]["not_run"], true);
    assert_eq!(body(&call(&mut s, "inspect_project", json!({}))), before);

    // 257 steps refused before any step runs with cap_exceeded.
    let too_many: Vec<Value> = (0..=MAX_BATCH_STEPS).map(|_| json!({"command": INSPECT_SHEET})).collect();
    let capped = call(&mut s, EXECUTE_BATCH, json!({"steps": too_many}));
    assert_eq!(capped["isError"], true, "{capped}");
    assert_eq!(capped["structuredContent"]["error"]["code"], "cap_exceeded");
    assert_eq!(capped["structuredContent"]["error"]["details"]["limit"], MAX_BATCH_STEPS);
    assert_eq!(capped["structuredContent"]["error"]["details"]["steps"], MAX_BATCH_STEPS + 1);
}

#[test]
fn raw_checked_commands_stay_disjoint_from_batch_allowlist() {
    for raw_only in [pcbcraft_engine::library::sources::PREVIEW_PIN_REMAP, pcbcraft_engine::nets::intent::SET, ADD_DRAWING, SET_DRAWING] {
        assert!(!COMMANDS.contains(&raw_only), "raw-checked command `{raw_only}` must not enter the batch allowlist without raw-key validation");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn batch_timing_is_byte_identical_records_phases_and_steps_and_parses_legacy_records() {
    use std::io::Cursor;

    use crate::{
        Headless, TimingSink,
        timing::{format_summary, summarize_jsonl},
    };

    let mut init_session = pcbcraft_engine::Session::default();
    init_session.apply("project.new", &json!({"name": "Timed Batch"})).unwrap();
    let project = init_session.snapshot().unwrap();

    let too_many: Vec<Value> = (0..=MAX_BATCH_STEPS).map(|_| json!({"command": INSPECT_SHEET})).collect();
    let transcript = vec![
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": EXECUTE_BATCH,
            "arguments": {
                "steps": [
                    {"command": "project.rename", "args": {"name": "Renamed"}},
                    {"command": PLACE_SYMBOL, "args": {"definition": "resistor", "x_nm": 0, "y_nm": 0}}
                ]
            }
        }}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
            "name": EXECUTE_BATCH,
            "arguments": {
                "steps": [
                    {"command": INSPECT_SHEET},
                    {"command": "project.new", "args": {}},
                    {"command": INSPECT_SHEET}
                ]
            }
        }}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
            "name": EXECUTE_BATCH,
            "arguments": {"steps": too_many}
        }}),
    ];

    let mut input = String::new();
    for line in &transcript {
        input.push_str(&line.to_string());
        input.push('\n');
    }

    let mut untimed = Vec::new();
    Server::new(Box::new(Headless::with_project(std::sync::Arc::clone(&project)))).serve(Cursor::new(&input), &mut untimed).unwrap();

    let (sink, captured) = TimingSink::memory();
    let mut timed = Vec::new();
    Server::new(Box::new(Headless::with_project(project))).with_timing(sink).serve(Cursor::new(&input), &mut timed).unwrap();

    assert_eq!(timed, untimed, "enabling timing must not alter any byte of batch output");

    let records = captured.lock().unwrap().clone();
    assert_eq!(records.len(), transcript.len());
    for record in &records {
        assert_eq!(record.clamped_ns, 0, "measured phases overlapped: {record:?}");
        assert!(record.phases.sum() <= record.total_ns, "{record:?}");
    }

    let ok_batch = &records[1];
    assert_eq!(ok_batch.tool.as_deref(), Some(EXECUTE_BATCH));
    assert!(ok_batch.ok);
    assert!(ok_batch.details.batch_begin_ns > 0, "{ok_batch:?}");
    assert!(ok_batch.details.batch_steps_ns > 0, "{ok_batch:?}");
    assert!(ok_batch.details.batch_commit_ns > 0, "{ok_batch:?}");
    assert_eq!(ok_batch.steps.len(), 2);
    assert_eq!((ok_batch.steps[0].index, ok_batch.steps[0].command.as_str(), ok_batch.steps[0].ok), (0, "project.rename", true));
    assert_eq!((ok_batch.steps[1].index, ok_batch.steps[1].command.as_str(), ok_batch.steps[1].ok), (1, PLACE_SYMBOL, true));

    let failed_batch = &records[2];
    assert!(!failed_batch.ok);
    assert_eq!(failed_batch.steps.len(), 2);
    assert!(failed_batch.steps[0].ok);
    assert!(!failed_batch.steps[1].ok);

    let capped_batch = &records[3];
    assert!(!capped_batch.ok);
    assert_eq!(capped_batch.details.batch_begin_ns, 0);
    assert!(capped_batch.steps.is_empty());

    // Round-trip through JSONL summary and verify legacy records without batch fields still parse.
    let mut jsonl = String::new();
    for record in &records {
        jsonl.push_str(&serde_json::to_string(record).unwrap());
        jsonl.push('\n');
    }
    let summary = summarize_jsonl(Cursor::new(&jsonl)).unwrap();
    let rendered = format_summary(&summary);
    assert!(rendered.contains("command_execution.batch_begin"), "{rendered}");
    assert!(rendered.contains("command_execution.batch_steps"), "{rendered}");
    assert!(rendered.contains("command_execution.batch_commit"), "{rendered}");
    assert!(rendered.contains(EXECUTE_BATCH), "{rendered}");

    let legacy_line = json!({
        "record_version": 1,
        "run_id": "legacy",
        "started_at": "2026-12-07T00:00:00.000000Z",
        "method": "ping",
        "session": "headless",
        "ok": true,
        "total_ns": 100,
        "phases": {"transport_ns": 10, "dispatch_ns": 20, "command_execution_ns": 30, "response_preparation_ns": 40},
        "details": {
            "stdio_read_ns": 5, "stdio_write_ns": 5, "connect_ns": 0, "authenticate_ns": 0, "send_ns": 0, "receive_ns": 0,
            "parse_ns": 10, "check_args_ns": 10, "ui_wait_ns": 0, "editor_dispatch_ns": 0,
            "execute_ns": 30, "deferred_queue_wait_ns": 0, "deferred_run_ns": 0,
            "post_edit_inspect_ns": 0, "reply_size_check_ns": 0, "catalog_hash_ns": 0, "serialize_ns": 40
        },
        "request_bytes": 10,
        "reply_bytes": 10
    })
    .to_string();
    let legacy = summarize_jsonl(Cursor::new(legacy_line)).unwrap();
    assert_eq!(legacy.total_calls, 1);
    assert_eq!(legacy.details.batch_begin_ns, 0);
}
