//! Per-phase call timing tests for headless MCP sessions, JSONL recording, summary aggregation,
//! and zero-output / negligible-overhead behavior when disabled.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    io::Cursor,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use pcbcraft_engine::{Project, Session, SessionScope};
use serde_json::{Value, json};

use crate::{
    Backend, Headless, Server, TIMING_ENV, TimingSink,
    timing::{CallRecord, PhaseDetails, SessionKind, format_summary, summarize_file, summarize_jsonl},
};

/// Guard that deletes a temporary test file when dropped.
struct TempFile(PathBuf);

impl TempFile {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("pcbcraft-mcp-{label}-{}-{id}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Self(path)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Create one deterministic initial project snapshot so repeated runs compare byte-for-byte.
fn sample_project() -> Arc<Project> {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Timing Board"})).unwrap();
    session.snapshot().unwrap()
}

/// Run a newline-delimited JSON-RPC transcript through a headless [`Server`] loaded with `project`,
/// optionally with per-phase timing enabled, and return the raw stdout bytes.
fn run_session(project: Arc<Project>, lines: &[Value], timing: Option<TimingSink>) -> Vec<u8> {
    let mut input = String::new();
    for line in lines {
        input.push_str(&line.to_string());
        input.push('\n');
    }
    let mut output = Vec::new();
    let backend = Headless::with_scope(SessionScope::Edit, Some(project));
    Server::new(Box::new(backend)).with_optional_timing(timing).serve(Cursor::new(input), &mut output).unwrap();
    output
}

/// A representative headless MCP transcript covering lifecycle, catalog hashing, inspection,
/// edits with and without post-edit inspection, resources and an error response.
fn sample_transcript() -> Vec<Value> {
    vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"timing-test","version":"1"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_commands","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"execute","arguments":{"command":"project.rename","params":{"name":"Timing Board Renamed"},"inspect":false}}}),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"execute","arguments":{"command":"schematic.place_resistor","params":{"x_nm":0,"y_nm":0,"expected_revision":2},"inspect":true}}}),
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"execute","arguments":{"command":"schematic.place_resistor","params":{"x_nm":10_000_000,"y_nm":0,"expected_revision":3},"inspect":false}}}),
        json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"inspect_project","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"execute","arguments":{"command":"unknown.command","params":{}}}}),
        json!({"jsonrpc":"2.0","id":9,"method":"resources/read","params":{"uri":"pcbcraft://commands"}}),
    ]
}

/// Every headless MCP call records all four top-level phases, byte sizes, and never exceeds the
/// measured call total. Enabling timing does not alter any MCP output or error shape.
#[test]
fn headless_timing_records_every_phase_and_preserves_exact_outputs() {
    let project = sample_project();
    let transcript = sample_transcript();
    let untimed_output = run_session(Arc::clone(&project), &transcript, None);
    let (sink, captured) = TimingSink::memory();
    let timed_output = run_session(project, &transcript, Some(sink));

    assert_eq!(timed_output, untimed_output, "enabling timing must leave every MCP result and error byte-identical");

    let records = captured.lock().unwrap().clone();
    assert_eq!(records.len(), transcript.len());
    for record in &records {
        assert_eq!(record.session, SessionKind::Headless);
        assert!(record.request_bytes > 0, "{record:?}");
        assert!(record.reply_bytes > 0, "{record:?}");
        assert!(record.phases.sum() <= record.total_ns, "phases {} exceeded total {} in {record:?}", record.phases.sum(), record.total_ns);
        let serialized = serde_json::to_value(record).unwrap();
        let phases = serialized["phases"].as_object().unwrap();
        for key in ["transport_ns", "dispatch_ns", "command_execution_ns", "response_preparation_ns"] {
            assert!(phases.get(key).and_then(Value::as_u64).is_some(), "missing {key} in {serialized}");
        }
    }

    let list_commands = &records[2];
    assert_eq!(list_commands.tool.as_deref(), Some("list_commands"));
    assert!(list_commands.details.catalog_hash_ns > 0, "list_commands must measure catalog revision hashing: {list_commands:?}");
    assert!(list_commands.phases.response_preparation_ns >= list_commands.details.catalog_hash_ns);

    let inspected_edit = &records[4];
    assert_eq!(inspected_edit.command.as_deref(), Some("schematic.place_resistor"));
    assert!(inspected_edit.ok);
    assert!(inspected_edit.details.post_edit_inspect_ns > 0, "edit with inspect:true must measure post-edit inspection: {inspected_edit:?}");

    let uninspected_edit = &records[5];
    assert_eq!(uninspected_edit.command.as_deref(), Some("schematic.place_resistor"));
    assert!(uninspected_edit.ok);
    assert_eq!(uninspected_edit.details.post_edit_inspect_ns, 0, "edit with inspect:false must not charge post-edit inspection");

    let failed_call = &records[7];
    assert_eq!(failed_call.command.as_deref(), Some("unknown.command"));
    assert!(!failed_call.ok);
}

/// Timing is off by default: when unset/off nothing is written, the backend records no phase
/// timing, and the untimed path has negligible overhead.
#[test]
fn timing_is_off_by_default_records_nothing_and_has_negligible_overhead() {
    let mut headless = Headless::default();
    let _ = headless.call("project.inspect", json!({}));
    assert!(headless.take_timing().is_none(), "untimed headless backend must not allocate or record timing");

    let mut input = String::new();
    let count = 200;
    for id in 1..=count {
        input.push_str(&format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"ping\"}}\n"));
    }
    let started = Instant::now();
    let mut output = Vec::new();
    Server::new(Box::new(Headless::default())).serve(Cursor::new(input), &mut output).unwrap();
    let elapsed = started.elapsed();

    let lines: Vec<&str> = std::str::from_utf8(&output).unwrap().lines().collect();
    assert_eq!(lines.len(), count);
    // 200 untimed JSON-RPC ping calls should complete in a few milliseconds (generous 2 s cap
    // avoids flakiness on heavily loaded CI runners while catching accidental I/O or lock waits).
    assert!(elapsed.as_secs_f64() < 2.0, "untimed MCP path took unexpectedly long: {elapsed:?}");
    assert_eq!(TIMING_ENV, "PCBCRAFT_MCP_TIMING");
}

/// JSONL file persistence and per-run summary aggregation count calls, errors, bytes, and per-phase
/// totals by method and by command.
#[test]
fn jsonl_file_and_summary_aggregate_methods_commands_and_phases() {
    let temp = TempFile::new("summary");
    let sink = TimingSink::to_file(&temp.0).unwrap();
    let transcript = sample_transcript();
    run_session(sample_project(), &transcript, Some(sink));

    let summary = summarize_file(&temp.0).unwrap();
    assert_eq!(summary.total_calls, transcript.len() as u64);
    assert_eq!(summary.error_calls, 1);
    assert!(summary.request_bytes > 0);
    assert!(summary.reply_bytes > 0);
    assert!(summary.phases.sum() <= summary.total_ns);
    assert_eq!(summary.by_method.get("initialize").unwrap().calls, 1);
    assert_eq!(summary.by_method.get("list_commands").unwrap().calls, 1);
    assert_eq!(summary.by_method.get("schematic.place_resistor").unwrap().calls, 2);
    assert_eq!(summary.by_method.get("unknown.command").unwrap().errors, 1);

    let formatted = format_summary(&summary);
    assert!(formatted.contains("Calls: 9 (errors: 1)"), "{formatted}");
    assert!(formatted.contains("transport"), "{formatted}");
    assert!(formatted.contains("dispatch"), "{formatted}");
    assert!(formatted.contains("command_execution"), "{formatted}");
    assert!(formatted.contains("response_preparation"), "{formatted}");
    assert!(formatted.contains("schematic.place_resistor"), "{formatted}");
    assert!(formatted.contains("list_commands"), "{formatted}");

    // Empty/whitespace-only JSONL parses cleanly to zero calls.
    let empty = summarize_jsonl(Cursor::new("\n  \n")).unwrap();
    assert_eq!(empty.total_calls, 0);
}

/// Even if sub-phase timers slightly exceed wall-clock total (for example due to concurrent
/// measurement or rounding), [`CallRecord::new`] bounds the four phase totals to `total_ns`.
#[test]
fn call_record_bounds_phase_sum_to_total_ns() {
    let details =
        PhaseDetails { stdio_read_ns: 400, stdio_write_ns: 400, parse_ns: 400, execute_ns: 400, serialize_ns: 400, ..PhaseDetails::default() };
    let record =
        CallRecord::new("tools/call".into(), Some("execute".into()), Some("project.new".into()), SessionKind::Headless, true, 1000, details, 10, 20);
    assert!(record.phases.sum() <= record.total_ns, "phases {} > total {}", record.phases.sum(), record.total_ns);
    assert!(record.phases.sum() > 0);
}
