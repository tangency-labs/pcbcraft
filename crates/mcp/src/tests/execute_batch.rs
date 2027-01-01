//! MCP-level tests for `engine.execute_batch`: listing, JSON-RPC dispatch, failure shapes,
//! live/mock unavailability, raw-check disjointness and #1103 timing parity.

use serde_json::{Value, json};

use super::{body, call, rpc, server};
use crate::{Backend, EXECUTE_BATCH, Failure, MAX_BATCH_STEPS, Server, tool_definitions};
use pcbcraft_engine::{
    ADD_DRAWING, PLACE_SYMBOL, SET_DRAWING, annotation,
    error_codes::ErrorCode,
    plugin_host::{BATCH_COMMANDS, COMMANDS, MAX_BATCH_REPLY_BYTES, MAX_STEP_RESULT_BYTES},
    schematic::sheet_inspect::INSPECT_SHEET,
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
        fn execute_batch(&mut self, _: Value, flag: Arc<AtomicBool>) -> Result<(Value, Vec<Value>), Failure> {
            self.0.send(()).unwrap();
            let start = std::time::Instant::now();
            while !flag.load(Ordering::Acquire) {
                assert!(start.elapsed() < Duration::from_secs(5), "reader blocked during dispatch");
                std::thread::yield_now();
            }
            Err(Failure::new(ErrorCode::Cancelled, "cancelled"))
        }
    }
    /// Delays reading `self.1` until the backend signals that the batch request has started.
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
            s.serve_cancellable(BufReader::new(input), &mut out, || {}).unwrap();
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
        assert!(!COMMANDS.contains(&raw_only), "raw-checked command `{raw_only}` must not enter the plugin-host allowlist without raw-key checks");
        assert!(!BATCH_COMMANDS.contains(&raw_only), "raw-checked command `{raw_only}` must not enter the batch allowlist without raw-key checks");
    }
}

/// A `notifications/cancelled` notice with `"jsonrpc": "1.0"` does not set the cancellation flag,
/// so an in-flight batch still commits its staged edits.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn non_jsonrpc_2_0_cancellation_is_ignored_and_batch_commits() {
    use std::{
        io::{BufReader, Cursor, Read},
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Duration,
    };

    /// Wraps a real [`crate::Headless`] backend and waits for the reader to ingest the bad
    /// cancellation notice before running the batch so any erroneous cancellation would be observed.
    struct SyncBatchBackend {
        inner: crate::Headless,
        started: mpsc::Sender<()>,
        read_done: mpsc::Receiver<()>,
    }

    impl Backend for SyncBatchBackend {
        fn describe(&self) -> String {
            self.inner.describe()
        }
        fn call(&mut self, method: &str, params: Value) -> Result<Value, Failure> {
            self.inner.call(method, params)
        }
        fn supports_execute_batch(&self) -> bool {
            true
        }
        fn execute_batch(&mut self, params: Value, flag: Arc<AtomicBool>) -> Result<(Value, Vec<Value>), Failure> {
            self.started.send(()).unwrap();
            self.read_done.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(!flag.load(Ordering::Acquire), "jsonrpc 1.0 cancellation must not set flag");
            self.inner.execute_batch(params, flag)
        }
    }

    /// Feeds the second frame after the batch starts and signals once the reader drains to EOF.
    struct SequencedTail {
        wait_start: mpsc::Receiver<()>,
        done: Option<mpsc::Sender<()>>,
        body: Cursor<Vec<u8>>,
    }

    impl Read for SequencedTail {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.body.position() == 0 {
                self.wait_start.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            let n = self.body.read(buf)?;
            if n == 0
                && let Some(done) = self.done.take()
            {
                let _ = done.send(());
            }
            Ok(n)
        }
    }

    let mut init = pcbcraft_engine::Session::default();
    init.apply("project.new", &json!({"name": "Original"})).unwrap();
    let project = init.snapshot().unwrap();
    let (start_tx, start_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let mut s = Server::new(Box::new(SyncBatchBackend { inner: crate::Headless::with_project(project), started: start_tx, read_done: done_rx }));
    let batch_req = json!({
        "jsonrpc": "2.0",
        "id": "b1",
        "method": "tools/call",
        "params": {"name": EXECUTE_BATCH, "arguments": {"steps": [{"command": "project.rename", "args": {"name": "Committed"}}]}}
    });
    let bad_cancel = json!({"jsonrpc": "1.0", "method": "notifications/cancelled", "params": {"requestId": "b1"}});
    let inspect = json!({"jsonrpc": "2.0", "id": "b2", "method": "tools/call", "params": {"name": "inspect_project", "arguments": {}}});
    let tail = format!("{bad_cancel}\n{inspect}\n");
    let tail_reader = SequencedTail { wait_start: start_rx, done: Some(done_tx), body: Cursor::new(tail.into_bytes()) };
    let input = Cursor::new(format!("{batch_req}\n")).chain(tail_reader);
    let mut out = Vec::new();
    s.serve_cancellable(BufReader::new(input), &mut out, || {}).unwrap();
    let replies: Vec<Value> = serde_json::Deserializer::from_slice(&out).into_iter::<Value>().map(Result::unwrap).collect();
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert_ne!(replies[0]["result"]["isError"], true, "{}", replies[0]);
    assert_eq!(body(&replies[0]["result"])["committed"], true, "{}", replies[0]);
    assert_eq!(body(&replies[1]["result"])["project"]["name"], "Committed", "{}", replies[1]);
}

/// Pipelined frames queued while an earlier batch executes record their queue wait under
/// `stdio_queue_wait_ns` rather than inflating `stdio_read_ns`, while keeping arrival-to-reply `total_ns`.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pipelined_frame_timing_separates_queue_wait_from_stdio_read() {
    use std::{
        io::{BufReader, Cursor},
        sync::Arc,
        time::Duration,
    };

    /// Sleeps briefly during `execute_batch` so a pipelined `ping` sits in the reader queue.
    struct SlowBatchBackend;
    impl Backend for SlowBatchBackend {
        fn describe(&self) -> String {
            "slow batch".into()
        }
        fn call(&mut self, _: &str, _: Value) -> Result<Value, Failure> {
            Ok(json!({}))
        }
        fn supports_execute_batch(&self) -> bool {
            true
        }
        fn execute_batch(&mut self, _: Value, _: Arc<std::sync::atomic::AtomicBool>) -> Result<(Value, Vec<Value>), Failure> {
            std::thread::sleep(Duration::from_millis(35));
            Ok((json!({"revision": 1, "committed": false, "steps": []}), Vec::new()))
        }
    }

    let (sink, captured) = crate::TimingSink::memory();
    let mut s = Server::new(Box::new(SlowBatchBackend)).with_timing(sink);
    let req1 = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": EXECUTE_BATCH, "arguments": {"steps": [{"command": INSPECT_SHEET}]}}
    });
    let req2 = json!({"jsonrpc": "2.0", "id": 2, "method": "ping"});
    let input = format!("{req1}\n{req2}\n");
    let mut out = Vec::new();
    s.serve_cancellable(BufReader::new(Cursor::new(input)), &mut out, || {}).unwrap();

    let records = captured.lock().unwrap().clone();
    assert_eq!(records.len(), 2, "{records:?}");
    let ping = &records[1];
    assert_eq!(ping.method, "ping");
    assert_eq!(ping.clamped_ns, 0, "phases overlapped: {ping:?}");
    assert!(ping.phases.sum() <= ping.total_ns, "{ping:?}");
    assert!(ping.details.stdio_queue_wait_ns >= 15_000_000, "expected queue wait on pipelined ping: {ping:?}");
    assert!(ping.details.stdio_read_ns < ping.details.stdio_queue_wait_ns, "queue wait leaked into stdio_read_ns: {ping:?}");
    assert!(ping.total_ns >= ping.details.stdio_queue_wait_ns, "end-to-end total lost arrival time: {ping:?}");
}

/// On an output write error, `serve_cancellable` invokes `on_shutdown` to unblock the pending
/// input read and joins the reader thread so its owned input is dropped before returning.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn serve_cancellable_stops_and_joins_reader_on_output_error() {
    use std::{
        io::{self, BufReader, Read, Write},
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
    };

    /// Interruptible channel-backed reader that flips `dropped` when dropped on reader exit.
    struct ChannelReader {
        recv: mpsc::Receiver<Vec<u8>>,
        buf: Vec<u8>,
        pos: usize,
        dropped: Arc<AtomicBool>,
    }

    impl Drop for ChannelReader {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::Release);
        }
    }

    impl Read for ChannelReader {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.pos >= self.buf.len() {
                match self.recv.recv() {
                    Ok(chunk) => {
                        self.buf = chunk;
                        self.pos = 0;
                    }
                    Err(_) => return Ok(0),
                }
            }
            let n = (self.buf.len() - self.pos).min(out.len());
            out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    /// Output writer that fails with `BrokenPipe` on every write.
    struct FailingWriter;
    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "client closed stdout"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let (tx, rx) = mpsc::channel();
    let dropped = Arc::new(AtomicBool::new(false));
    let ping = format!("{}\n", json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}));
    tx.send(ping.into_bytes()).unwrap();
    let reader = ChannelReader { recv: rx, buf: Vec::new(), pos: 0, dropped: Arc::clone(&dropped) };
    let mut s = server();
    let err = s.serve_cancellable(BufReader::new(reader), FailingWriter, move || drop(tx)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    assert!(dropped.load(Ordering::Acquire), "reader thread must be stopped and joined before serve_cancellable returns");
}

#[test]
fn property_counts_and_cap_errors_reach_compact_and_batch_clients() {
    use pcbcraft_engine::{ADD_VIA, INITIALIZE_BOARD_SETUP, SET_PROPERTY};
    let mut s = server();
    let mut execute = |command: &str, params: Value| body(&call(&mut s, "execute", json!({"command":command,"params":params,"inspect":false})));
    let new = execute("project.new", json!({"create_board":true}));
    let setup = execute(INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"expected_revision":new["revision"]}));
    let via = execute(ADD_VIA, json!({"at":{"x_nm":0,"y_nm":0},"expected_revision":setup["revision"]}));
    let mut args = json!({"ids":[via["via_id"]],"property":"locked","value":true,"max_objects":0,"expected_revision":via["revision"]});
    let refused = call(&mut s, "execute", json!({"command":SET_PROPERTY,"params":args,"inspect":false}));
    let error = &refused["structuredContent"]["error"];
    assert_eq!(error["code"], "cap_exceeded", "{refused}");
    assert_eq!(error["details"], json!({"matched":1,"changed":0,"already_ok":0,"refused":1,"max_objects":0}));
    args["max_objects"] = json!(1);
    let applied = body(&call(&mut s, "execute", json!({"command":SET_PROPERTY,"params":args,"inspect":false})));
    assert_eq!(applied["property_edit"], json!({"matched":1,"changed":1,"already_ok":0,"refused":0}));
    args["expected_revision"] = applied["revision"].clone();
    let repeated = body(&call(&mut s, EXECUTE_BATCH, json!({"steps":[{"command":SET_PROPERTY,"args":args}]})));
    assert_eq!(repeated["committed"], false);
    assert_eq!(repeated["revision"], applied["revision"]);
    assert_eq!(repeated["steps"][0]["result"]["property_edit"], json!({"matched":1,"changed":0,"already_ok":1,"refused":0}));
}

#[test]
fn query_property_edit_returns_counts_with_inspect_false_and_in_batch() {
    use pcbcraft_engine::{ADD_VIA, INITIALIZE_BOARD_SETUP, SET_PROPERTY};
    let mut s = server();
    let mut execute = |command: &str, params: Value| body(&call(&mut s, "execute", json!({"command":command,"params":params,"inspect":false})));
    let new = execute("project.new", json!({"create_board":true}));
    let setup = execute(INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"expected_revision":new["revision"]}));
    let via = execute(ADD_VIA, json!({"at":{"x_nm":0,"y_nm":0},"expected_revision":setup["revision"]}));
    let rev = via["revision"].as_u64().unwrap();

    let preview =
        execute(SET_PROPERTY, json!({"query":"kind = \"via\"","property":"diameter_nm","value":800_000,"dry_run":true,"expected_revision":rev}));
    assert_eq!(preview["revision"], rev);
    assert_eq!(preview["property_edit"], json!({"matched":1,"changed":1,"already_ok":0,"refused":0}));

    let applied =
        execute(SET_PROPERTY, json!({"query":"kind = \"via\"","property":"diameter_nm","value":800_000,"dry_run":false,"expected_revision":rev}));
    assert_eq!(applied["revision"], rev + 1);
    assert_eq!(applied["property_edit"], json!({"matched":1,"changed":1,"already_ok":0,"refused":0}));

    let batch = body(&call(
        &mut s,
        EXECUTE_BATCH,
        json!({
            "expected_revision": rev + 1,
            "steps": [
                {"command": SET_PROPERTY, "args": {"query": "kind = \"track\"", "property": "width_nm", "value": 300_000}},
                {"command": SET_PROPERTY, "args": {"query": "kind = \"via\"", "property": "locked", "value": true}}
            ]
        }),
    ));
    assert_eq!(batch["committed"], true);
    assert_eq!(batch["steps"][0]["result"]["property_edit"], json!({"matched":0,"changed":0,"already_ok":0,"refused":0}));
    assert_eq!(batch["steps"][1]["result"]["property_edit"], json!({"matched":1,"changed":1,"already_ok":0,"refused":0}));
}

#[test]
fn batch_caps_encoded_mcp_success_and_failure_without_losing_step_status() {
    let mut s = server();
    call(&mut s, "execute", json!({"command": "project.new", "params": {}}));
    let placements: Vec<_> =
        (0..3).map(|i| json!({"command": PLACE_SYMBOL, "args": {"definition": "resistor", "x_nm": i * 2_540_000, "y_nm": 0}})).collect();
    assert_eq!(body(&call(&mut s, EXECUTE_BATCH, json!({"steps": placements})))["committed"], true);
    let mut steps = vec![json!({"command": INSPECT_SHEET}); MAX_BATCH_STEPS];
    let success = call(&mut s, EXECUTE_BATCH, json!({"steps": steps}));
    assert!(success.to_string().len() <= MAX_BATCH_REPLY_BYTES);
    let result = body(&success);
    assert_eq!(result["committed"], false);
    assert_eq!(result["steps"][255]["result"]["truncated"], true);

    let mut args = json!({"name": "NeverApplied"});
    args["\u{0001}".repeat(5000)] = json!(1);
    steps[254] = json!({"command": "project.rename", "args": args});
    let failure = call(&mut s, EXECUTE_BATCH, json!({"steps": steps}));
    assert!(failure.to_string().len() <= MAX_BATCH_REPLY_BYTES);
    assert_eq!(failure["isError"], true);
    let error: Value = serde_json::from_str(failure["content"][1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(error, failure["structuredContent"]);
    let details = &error["error"]["details"];
    assert_eq!(details["committed"], false);
    assert_eq!(details["failed_step"], 254);
    let report = details["steps"].as_array().unwrap();
    assert_eq!(report.len(), MAX_BATCH_STEPS);
    assert!(report[..254].iter().all(|step| step["ok"] == true));
    assert!(report[0]["result"].get("truncated").is_none());
    assert_eq!(report[253]["result"]["truncated"], true);
    assert_eq!(report[254]["error"]["code"], "invalid_params");
    assert_eq!(report[255]["not_run"], true);
}

/// `engine.execute_batch` forwards publication warnings (such as `model_not_embedded`) in the
/// same second text part and `structuredContent.warnings` envelope as `execute`.
#[test]
fn batch_forwards_model_not_embedded_warnings_in_mcp_envelope() {
    struct WarnedBatchBackend(Vec<Value>);
    impl Backend for WarnedBatchBackend {
        fn describe(&self) -> String {
            "warned batch".into()
        }
        fn call(&mut self, _: &str, _: Value) -> Result<Value, Failure> {
            Ok(json!({}))
        }
        fn supports_execute_batch(&self) -> bool {
            true
        }
        fn execute_batch(&mut self, _: Value, _: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Result<(Value, Vec<Value>), Failure> {
            let reply = json!({
                "revision": 2,
                "committed": true,
                "steps": [{"index": 0, "command": PLACE_SYMBOL, "ok": true, "result": {"revision": 2}}]
            });
            Ok((reply, self.0.clone()))
        }
    }

    let warning = json!({
        "code": "model_not_embedded",
        "model": {"library": "parts-demo", "id": "resistor-body", "revision": 1},
        "reason": "redistribution: not_allowed",
        "message": "parts-demo/resistor-body@1 stays in Embed without its bytes (redistribution: not_allowed)."
    });
    let mut s = Server::new(Box::new(WarnedBatchBackend(vec![warning.clone()])));
    let reply = call(&mut s, EXECUTE_BATCH, json!({"steps": [{"command": PLACE_SYMBOL}]}));
    assert_ne!(reply["isError"], true, "{reply}");
    let content = reply["content"].as_array().unwrap();
    assert_eq!(content.len(), 2, "{reply}");
    let first: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
    let second: Value = serde_json::from_str(content[1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(first["committed"], true);
    assert_eq!(second, json!({"warnings": [warning.clone()]}));
    assert_eq!(reply["structuredContent"]["result"], first);
    assert_eq!(reply["structuredContent"]["warnings"], json!([warning]));

    let mut s = Server::new(Box::new(WarnedBatchBackend(vec![json!({"message": "\"".repeat(100_000)})])));
    let limited = call(&mut s, EXECUTE_BATCH, json!({"steps": [{"command": PLACE_SYMBOL}]}));
    assert!(limited.to_string().len() <= MAX_BATCH_REPLY_BYTES);
    assert_eq!(body(&limited)["committed"], true);
    assert_eq!(body(&limited), limited["structuredContent"]["result"]);
    let metadata: Value = serde_json::from_str(limited["content"][1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(metadata["warnings"], json!([{"truncated": true, "count": 1}]));
    assert_eq!(metadata["warnings"], limited["structuredContent"]["warnings"]);
}

/// Custom backends that omit Headless error/body size bounds still produce MCP batch replies
/// within 256 KiB while preserving error/status and step-identity fields. Shortened
/// `pcb.set_property` results keep valid property counts and the original byte size. Malformed
/// counts, counts on other commands and oversized extra step fields are dropped.
#[test]
fn batch_caps_custom_backend_oversized_error_message_details_and_non_step_fields() {
    struct CustomBatchBackend(Option<Result<(Value, Vec<Value>), Failure>>);
    impl Backend for CustomBatchBackend {
        fn describe(&self) -> String {
            "custom batch".into()
        }
        fn call(&mut self, _: &str, _: Value) -> Result<Value, Failure> {
            Ok(json!({}))
        }
        fn supports_execute_batch(&self) -> bool {
            true
        }
        fn execute_batch(&mut self, _: Value, _: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Result<(Value, Vec<Value>), Failure> {
            self.0.take().unwrap()
        }
    }

    let run = |outcome: Result<(Value, Vec<Value>), Failure>| {
        let mut s = Server::new(Box::new(CustomBatchBackend(Some(outcome))));
        call(&mut s, EXECUTE_BATCH, json!({"steps": [{"command": INSPECT_SHEET}]}))
    };

    // MCP can shorten a property step a second time to fit the escaped response envelope.
    let counts = json!({"matched":60,"changed":40,"already_ok":20,"refused":0});
    let steps: Vec<_> = (0..100)
        .map(|i| {
            let size = if i == 99 { 5000 } else { 3000 };
            json!({"index":i,"command":pcbcraft_engine::SET_PROPERTY,"ok":true,"result":{"property_edit":counts,"data":"x".repeat(size)}})
        })
        .collect();
    let limited = run(Ok((json!({"revision":2,"committed":true,"steps":steps}), Vec::new())));
    assert!(limited.to_string().len() <= MAX_BATCH_REPLY_BYTES);
    let shortened = body(&limited);
    for i in [98, 99] {
        let result = &shortened["steps"][i]["result"];
        assert_eq!(result["truncated"], true);
        assert_eq!(result["bytes"], steps[i]["result"].to_string().len());
        assert_eq!(result["property_edit"], counts);
    }

    // Final step-entry compaction keeps valid property_edit counts and original byte sizes on
    // retained pcb.set_property steps while stripping oversized sibling step metadata and refusing
    // arbitrary third keys or non-property commands.
    let oversized_property_result = json!({
        "revision": 2,
        "set_property": {"board": "b", "property": "width_nm", "changes": "x".repeat(5_000), "dry_run": false},
        "property_edit": counts
    });
    let oversized_property_bytes = oversized_property_result.to_string().len();
    assert!(oversized_property_bytes > MAX_STEP_RESULT_BYTES);
    let compacted = run(Ok((
        json!({
            "revision": 2,
            "committed": true,
            "steps": [
                {
                    "index": 0,
                    "command": pcbcraft_engine::SET_PROPERTY,
                    "ok": true,
                    "result": oversized_property_result,
                    "extra_step_payload": "p".repeat(300_000)
                },
                {
                    "index": 1,
                    "command": pcbcraft_engine::SET_PROPERTY,
                    "ok": true,
                    "result": {"truncated": true, "bytes": 12_345, "property_edit": counts},
                    "extra_step_payload": "q".repeat(100)
                },
                {
                    "index": 2,
                    "command": INSPECT_SHEET,
                    "ok": true,
                    "result": {"truncated": true, "bytes": 9_999, "property_edit": counts}
                },
                {
                    "index": 3,
                    "command": pcbcraft_engine::SET_PROPERTY,
                    "ok": true,
                    "result": {"truncated": true, "bytes": 9_999, "smuggled": "s".repeat(100)}
                },
                {
                    "index": 4,
                    "command": pcbcraft_engine::SET_PROPERTY,
                    "ok": true,
                    "result": {"truncated": true, "bytes": 9_999, "property_edit": {"matched": 1, "changed": 1, "already_ok": 0, "refused": 0, "extra": 1}}
                }
            ]
        }),
        Vec::new(),
    )));
    assert!(compacted.to_string().len() <= MAX_BATCH_REPLY_BYTES);
    let compacted_body = body(&compacted);
    let compacted_steps = compacted_body["steps"].as_array().unwrap();
    assert_eq!(compacted_steps.len(), 5);
    assert!(compacted_steps[0].get("extra_step_payload").is_none());
    assert_eq!(compacted_steps[0]["result"], json!({"truncated": true, "bytes": oversized_property_bytes, "property_edit": counts}));
    assert!(compacted_steps[1].get("extra_step_payload").is_none());
    assert_eq!(compacted_steps[1]["result"], json!({"truncated": true, "bytes": 12_345, "property_edit": counts}));
    for idx in [2, 3, 4] {
        let result = compacted_steps[idx]["result"].as_object().unwrap();
        assert_eq!(result.len(), 2, "step {idx} must collapse to a plain two-key marker: {result:?}");
        assert_eq!(result["truncated"], true);
        assert!(result["bytes"].is_u64());
    }

    // 1. Oversized top-level error message (heavily escaped quotes) with valid step identities.
    let mut details = serde_json::Map::new();
    details.insert("committed".into(), json!(false));
    details.insert("failed_step".into(), json!(1));
    details.insert(
        "steps".into(),
        json!([
            {"index": 0, "command": INSPECT_SHEET, "ok": true, "result": {"revision": 1}},
            {"index": 1, "command": "project.rename", "ok": false, "error": {"code": "unavailable", "message": "boom", "details": {}}},
            {"index": 2, "command": PLACE_SYMBOL, "ok": false, "not_run": true}
        ]),
    );
    let oversized_msg = run(Err(Failure::new(ErrorCode::Unavailable, "\"".repeat(200_000)).with_details(details)));
    assert!(oversized_msg.to_string().len() <= MAX_BATCH_REPLY_BYTES);
    assert_eq!(oversized_msg["isError"], true);
    let rendered_msg = oversized_msg["content"][0]["text"].as_str().unwrap();
    let parsed_err: Value = serde_json::from_str(oversized_msg["content"][1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(parsed_err, oversized_msg["structuredContent"]);
    assert_eq!(parsed_err["error"]["message"], rendered_msg);
    assert!(rendered_msg.ends_with("..."), "{rendered_msg}");
    assert_eq!(parsed_err["error"]["code"], "unavailable");
    assert_eq!(parsed_err["error"]["details"]["committed"], false);
    assert_eq!(parsed_err["error"]["details"]["failed_step"], 1);
    let steps = parsed_err["error"]["details"]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[0]["result"], json!({"revision": 1}));
    assert_eq!((steps[0]["index"].as_u64(), steps[0]["command"].as_str(), steps[0]["ok"].as_bool()), (Some(0), Some(INSPECT_SHEET), Some(true)));
    assert_eq!((steps[1]["index"].as_u64(), steps[1]["command"].as_str(), steps[1]["ok"].as_bool()), (Some(1), Some("project.rename"), Some(false)));
    assert_eq!((steps[2]["index"].as_u64(), steps[2]["command"].as_str(), steps[2]["not_run"].as_bool()), (Some(2), Some(PLACE_SYMBOL), Some(true)));

    // 2. Oversized non-step error details field plus oversized step error payload.
    let mut details = serde_json::Map::new();
    details.insert("committed".into(), json!(false));
    details.insert("failed_step".into(), json!(1));
    details.insert("diagnostics".into(), json!("d".repeat(300_000)));
    details.insert(
        "steps".into(),
        json!([
            {"index": 0, "command": INSPECT_SHEET, "ok": true, "result": {"ok": 1}},
            {
                "index": 1,
                "command": "project.rename",
                "ok": false,
                "error": {"code": "invalid_params", "message": "e".repeat(200_000), "details": {"blob": "b".repeat(200_000)}}
            },
            {"index": 2, "command": PLACE_SYMBOL, "ok": false, "not_run": true}
        ]),
    );
    let oversized_details = run(Err(Failure::new(ErrorCode::InvalidParams, "step 1 failed").with_details(details)));
    assert!(oversized_details.to_string().len() <= MAX_BATCH_REPLY_BYTES);
    assert_eq!(oversized_details["isError"], true);
    let parsed_err: Value = serde_json::from_str(oversized_details["content"][1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(parsed_err, oversized_details["structuredContent"]);
    assert_eq!(parsed_err["error"]["code"], "invalid_params");
    assert_eq!(parsed_err["error"]["details"]["committed"], false);
    assert_eq!(parsed_err["error"]["details"]["failed_step"], 1);
    assert_eq!(parsed_err["error"]["details"]["diagnostics"]["truncated"], true);
    let steps = parsed_err["error"]["details"]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[1]["error"]["code"], "invalid_params");
    assert!(steps[1]["error"]["message"].as_str().unwrap().ends_with("..."));
    assert_eq!(steps[1]["error"]["details"]["truncated"], true);
    assert_eq!(steps[2]["not_run"], true);

    // 3. Thousands of extra error-detail keys that exceed the cap even as individual markers.
    let mut many_keys = serde_json::Map::new();
    many_keys.insert("committed".into(), json!(false));
    many_keys.insert("failed_step".into(), json!(0));
    many_keys.insert("steps".into(), json!([{"index": 0, "command": PLACE_SYMBOL, "ok": false}]));
    for i in 0..5_000 {
        many_keys.insert(format!("extra_{i:04}"), json!("x".repeat(40)));
    }
    let collapsed = run(Err(Failure::new(ErrorCode::Unavailable, "too many details").with_details(many_keys)));
    assert!(collapsed.to_string().len() <= MAX_BATCH_REPLY_BYTES);
    assert_eq!(collapsed["structuredContent"]["error"]["details"]["committed"], false);
    assert_eq!(collapsed["structuredContent"]["error"]["details"]["failed_step"], 0);
    assert_eq!(collapsed["structuredContent"]["error"]["details"]["truncated_fields"]["truncated"], true);
    assert_eq!(collapsed["structuredContent"]["error"]["details"]["truncated_fields"]["count"], 5_000);
    assert_eq!(collapsed["structuredContent"]["error"]["details"]["steps"][0]["command"], PLACE_SYMBOL);

    // 4. Oversized non-step body field on a successful reply.
    let oversized_body = run(Ok((
        json!({
            "revision": 7,
            "committed": true,
            "extra": "\"".repeat(200_000),
            "steps": [{"index": 0, "command": PLACE_SYMBOL, "ok": true, "result": {"revision": 7}}]
        }),
        Vec::new(),
    )));
    assert!(oversized_body.to_string().len() <= MAX_BATCH_REPLY_BYTES);
    assert_ne!(oversized_body["isError"], true);
    let ok_body = body(&oversized_body);
    assert_eq!(ok_body["revision"], 7);
    assert_eq!(ok_body["committed"], true);
    assert_eq!(ok_body["extra"]["truncated"], true);
    assert_eq!(ok_body["steps"][0]["command"], PLACE_SYMBOL);
    assert_eq!(ok_body["steps"][0]["ok"], true);

    // 5. Custom backend returning far more than 256 steps in a failure reply.
    let mut excess_steps = Vec::with_capacity(3_000);
    for i in 0..3_000usize {
        let mut entry = json!({
            "index": i,
            "command": if i == 2_500 { "project.rename" } else { INSPECT_SHEET },
            "ok": i < 2_500,
            "extra_step_payload": "p".repeat(200),
        });
        if i == 2_500 {
            entry["error"] = json!({"code": "unavailable", "message": "failed here", "details": {}});
        } else if i > 2_500 {
            entry["not_run"] = json!(true);
        }
        excess_steps.push(entry);
    }
    let mut details = serde_json::Map::new();
    details.insert("committed".into(), json!(false));
    details.insert("failed_step".into(), json!(2_500));
    details.insert("steps".into(), Value::Array(excess_steps));
    let many_steps = run(Err(Failure::new(ErrorCode::Unavailable, "step 2500 failed").with_details(details)));
    assert!(many_steps.to_string().len() <= MAX_BATCH_REPLY_BYTES);
    assert_eq!(many_steps["isError"], true);
    let parsed_err: Value = serde_json::from_str(many_steps["content"][1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(parsed_err, many_steps["structuredContent"]);
    assert_eq!(parsed_err["error"]["details"]["committed"], false);
    assert_eq!(parsed_err["error"]["details"]["failed_step"], 2_500);
    let reported = parsed_err["error"]["details"]["steps"].as_array().unwrap();
    assert!(reported.iter().any(|step| step["index"] == 2_500 && step["command"] == "project.rename" && step["ok"] == false), "{reported:?}");
    let summary = reported.last().unwrap();
    assert_eq!(summary["truncated"], true);
    assert_eq!(summary["total_steps"], 3_000);
    assert!(summary["omitted_steps"].as_u64().unwrap() > 0);

    // 6. Custom backend returning an oversized non-object body.
    let raw_non_object = run(Ok((json!("z".repeat(300_000)), Vec::new())));
    assert!(raw_non_object.to_string().len() <= MAX_BATCH_REPLY_BYTES);
    assert_eq!(body(&raw_non_object)["truncated"], true);
    assert!(body(&raw_non_object)["bytes"].as_u64().unwrap() >= 300_000);

    // 7. Short overall success and failure replies still enforce the 4 KiB per-step limit.
    let short_ok = run(Ok((
        json!({
            "revision": 3,
            "committed": true,
            "steps": [{"index": 0, "command": INSPECT_SHEET, "ok": true, "result": "x".repeat(5_000)}]
        }),
        Vec::new(),
    )));
    assert!(short_ok.to_string().len() <= MAX_BATCH_REPLY_BYTES);
    assert_ne!(short_ok["isError"], true);
    let short_ok_body = body(&short_ok);
    assert_eq!(short_ok_body["revision"], 3);
    assert_eq!(short_ok_body["committed"], true);
    let short_ok_step = &short_ok_body["steps"][0];
    assert_eq!(
        (short_ok_step["index"].as_u64(), short_ok_step["command"].as_str(), short_ok_step["ok"].as_bool()),
        (Some(0), Some(INSPECT_SHEET), Some(true))
    );
    assert_eq!(short_ok_step["result"], json!({"truncated": true, "bytes": 5_002}));
    assert!(short_ok_step["result"].to_string().len() <= MAX_STEP_RESULT_BYTES);

    let mut short_fail_details = serde_json::Map::new();
    short_fail_details.insert("committed".into(), json!(false));
    short_fail_details.insert("failed_step".into(), json!(1));
    short_fail_details.insert(
        "steps".into(),
        json!([
            {"index": 0, "command": INSPECT_SHEET, "ok": true, "result": "x".repeat(5_000)},
            {
                "index": 1,
                "command": "project.rename",
                "ok": false,
                "error": {"code": "invalid_params", "message": "e".repeat(5_000), "details": {"blob": "b".repeat(5_000)}}
            },
            {"index": 2, "command": PLACE_SYMBOL, "ok": false, "not_run": true}
        ]),
    );
    let short_fail = run(Err(Failure::new(ErrorCode::InvalidParams, "step 1 failed").with_details(short_fail_details)));
    assert!(short_fail.to_string().len() <= MAX_BATCH_REPLY_BYTES);
    assert_eq!(short_fail["isError"], true);
    let parsed_short_fail: Value = serde_json::from_str(short_fail["content"][1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(parsed_short_fail, short_fail["structuredContent"]);
    assert_eq!(parsed_short_fail["error"]["details"]["committed"], false);
    assert_eq!(parsed_short_fail["error"]["details"]["failed_step"], 1);
    let steps = parsed_short_fail["error"]["details"]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    assert_eq!((steps[0]["index"].as_u64(), steps[0]["command"].as_str(), steps[0]["ok"].as_bool()), (Some(0), Some(INSPECT_SHEET), Some(true)));
    assert_eq!(steps[0]["result"], json!({"truncated": true, "bytes": 5_002}));
    assert!(steps[0]["result"].to_string().len() <= MAX_STEP_RESULT_BYTES);
    assert_eq!((steps[1]["index"].as_u64(), steps[1]["command"].as_str(), steps[1]["ok"].as_bool()), (Some(1), Some("project.rename"), Some(false)));
    assert_eq!(steps[1]["error"]["code"], "invalid_params");
    assert!(steps[1]["error"]["message"].as_str().unwrap().ends_with("..."));
    assert_eq!(steps[1]["error"]["details"]["truncated"], true);
    assert!(steps[1]["error"].to_string().len() <= MAX_STEP_RESULT_BYTES);
    assert_eq!((steps[2]["index"].as_u64(), steps[2]["command"].as_str(), steps[2]["not_run"].as_bool()), (Some(2), Some(PLACE_SYMBOL), Some(true)));

    // 8. Oversized top-level error message (shortened on early return) still bounds oversized
    // prior step results and step errors to 4 KiB.
    let mut msg_and_steps_details = serde_json::Map::new();
    msg_and_steps_details.insert("committed".into(), json!(false));
    msg_and_steps_details.insert("failed_step".into(), json!(1));
    msg_and_steps_details.insert(
        "steps".into(),
        json!([
            {"index": 0, "command": INSPECT_SHEET, "ok": true, "result": "x".repeat(5_000)},
            {
                "index": 1,
                "command": "project.rename",
                "ok": false,
                "error": {"code": "unavailable", "message": "e".repeat(5_000), "details": {"blob": "b".repeat(5_000)}}
            },
            {"index": 2, "command": PLACE_SYMBOL, "ok": false, "not_run": true}
        ]),
    );
    let oversized_msg_and_steps = run(Err(Failure::new(ErrorCode::Unavailable, "\"".repeat(200_000)).with_details(msg_and_steps_details)));
    assert!(oversized_msg_and_steps.to_string().len() <= MAX_BATCH_REPLY_BYTES);
    assert_eq!(oversized_msg_and_steps["isError"], true);
    let rendered_msg = oversized_msg_and_steps["content"][0]["text"].as_str().unwrap();
    let parsed_err: Value = serde_json::from_str(oversized_msg_and_steps["content"][1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(parsed_err, oversized_msg_and_steps["structuredContent"]);
    assert_eq!(parsed_err["error"]["message"], rendered_msg);
    assert!(rendered_msg.ends_with("..."), "{rendered_msg}");
    assert_eq!(parsed_err["error"]["details"]["committed"], false);
    assert_eq!(parsed_err["error"]["details"]["failed_step"], 1);
    let steps = parsed_err["error"]["details"]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    assert_eq!((steps[0]["index"].as_u64(), steps[0]["command"].as_str(), steps[0]["ok"].as_bool()), (Some(0), Some(INSPECT_SHEET), Some(true)));
    assert_eq!(steps[0]["result"], json!({"truncated": true, "bytes": 5_002}));
    assert!(steps[0]["result"].to_string().len() <= MAX_STEP_RESULT_BYTES);
    assert_eq!((steps[1]["index"].as_u64(), steps[1]["command"].as_str(), steps[1]["ok"].as_bool()), (Some(1), Some("project.rename"), Some(false)));
    assert_eq!(steps[1]["error"]["code"], "unavailable");
    assert!(steps[1]["error"]["message"].as_str().unwrap().ends_with("..."));
    assert_eq!(steps[1]["error"]["details"]["truncated"], true);
    assert!(steps[1]["error"].to_string().len() <= MAX_STEP_RESULT_BYTES);
    assert_eq!((steps[2]["index"].as_u64(), steps[2]["command"].as_str(), steps[2]["not_run"].as_bool()), (Some(2), Some(PLACE_SYMBOL), Some(true)));
}

/// Through MCP `tools/call`, `annotate.preview` is marked display-only with no approval token,
/// and `annotate.apply` is refused as not allowed in a batch.
#[test]
fn mcp_batch_marks_annotate_preview_display_only_and_refuses_annotate_apply() {
    let mut s = server();
    let _ = call(&mut s, "execute", json!({"command": "project.new", "params": {"name": "Annot"}}));
    let preview = body(&call(&mut s, EXECUTE_BATCH, json!({"steps": [{"command": annotation::PREVIEW}]})));
    assert_eq!(preview["committed"], false);
    assert_eq!(preview["steps"][0]["ok"], true);
    assert_eq!(preview["steps"][0]["result"]["display_only"], true, "{preview}");
    assert!(preview["steps"][0]["result"].get("token").is_none(), "{preview}");

    let apply = call(&mut s, EXECUTE_BATCH, json!({"steps": [{"command": annotation::APPLY, "args": {"token": "dead"}}]}));
    assert_eq!(apply["isError"], true, "{apply}");
    assert_eq!(apply["structuredContent"]["error"]["code"], "unavailable");
    assert_eq!(apply["structuredContent"]["error"]["details"]["failed_step"], 0);
    assert_eq!(apply["structuredContent"]["error"]["details"]["steps"][0]["error"]["details"]["reason"], "not_allowed_in_batch");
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
            "arguments": {
                "steps": [
                    {"command": annotation::APPLY, "args": {}},
                    {"command": INSPECT_SHEET}
                ]
            }
        }}),
        json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {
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
    assert_eq!(ok_batch.details.batch_steps_ns, ok_batch.steps.iter().map(|s| s.ns).sum::<u64>(), "{ok_batch:?}");
    assert_eq!((ok_batch.steps[0].index, ok_batch.steps[0].command.as_str(), ok_batch.steps[0].ok), (0, "project.rename", true));
    assert_eq!((ok_batch.steps[1].index, ok_batch.steps[1].command.as_str(), ok_batch.steps[1].ok), (1, PLACE_SYMBOL, true));

    let failed_batch = &records[2];
    assert!(!failed_batch.ok);
    assert_eq!(failed_batch.steps.len(), 2);
    assert!(failed_batch.steps[0].ok);
    assert!(!failed_batch.steps[1].ok);
    assert_eq!(failed_batch.details.batch_steps_ns, failed_batch.steps.iter().map(|s| s.ns).sum::<u64>(), "{failed_batch:?}");
    assert!(failed_batch.details.batch_steps_ns > 0, "{failed_batch:?}");
    assert_eq!(failed_batch.details.batch_commit_ns, 0, "{failed_batch:?}");

    let first_step_denied = &records[3];
    assert!(!first_step_denied.ok);
    assert_eq!(first_step_denied.steps.len(), 1);
    let denied_step = &first_step_denied.steps[0];
    assert_eq!((denied_step.index, denied_step.command.as_str(), denied_step.ok), (0, annotation::APPLY, false));
    assert_eq!(first_step_denied.details.batch_steps_ns, denied_step.ns, "{first_step_denied:?}");
    assert_eq!(first_step_denied.details.batch_commit_ns, 0, "{first_step_denied:?}");

    let capped_batch = &records[4];
    assert!(!capped_batch.ok);
    assert_eq!(capped_batch.details.batch_begin_ns, 0);
    assert_eq!(capped_batch.details.batch_steps_ns, 0);
    assert_eq!(capped_batch.details.batch_commit_ns, 0);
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
