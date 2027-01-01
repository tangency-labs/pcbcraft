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
    time::{Duration, Instant, UNIX_EPOCH},
};

use pcbcraft_engine::{Project, Session, SessionScope};
use serde_json::{Value, json};

use crate::{
    Backend, Headless, Server, TIMING_ENV, TimingSink,
    timing::{
        CallRecord, CallStart, EditorTiming, PhaseDetails, RECORD_VERSION, SessionKind, WIRE_TIMING_KEY, format_rfc3339_utc, format_summary, run_id,
        summarize_file, summarize_jsonl,
    },
};

/// Whether `text` is a UTC RFC 3339 time in the record's fixed form `YYYY-MM-DDThh:mm:ss.ffffffZ`.
fn is_rfc3339_utc_micros(text: &str) -> bool {
    let shape = "dddd-dd-ddTdd:dd:dd.ddddddZ";
    text.len() == shape.len() && text.bytes().zip(shape.bytes()).all(|(byte, want)| if want == b'd' { byte.is_ascii_digit() } else { byte == want })
}

/// Every serialized record carries `record_version` 1, this process's run id and a UTC RFC 3339
/// start time. Start times follow the system clock, which may step back, so their order is not
/// checked here.
fn assert_record_identity(records: &[CallRecord]) {
    assert!(!records.is_empty());
    for record in records {
        let line = serde_json::to_value(record).unwrap();
        assert_eq!(line["record_version"], json!(1), "{line}");
        assert_eq!(line["run_id"], json!(run_id()), "{line}");
        let started_at = line["started_at"].as_str().unwrap();
        assert!(is_rfc3339_utc_micros(started_at), "{line}");
    }
}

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
        // The raw measured phases fit the total too: nothing was scaled down to pass.
        assert_eq!(record.clamped_ns, 0, "measured phases overlapped or were counted twice: {record:?}");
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
    assert_record_identity(&records);
}

/// Conditional catalog discovery answers the same timed and untimed: a current `if_none_match`
/// answers only `unchanged`, a stale one the whole list, and the describe tools their descriptors.
#[test]
fn headless_conditional_catalog_requests_answer_the_same_timed_and_untimed() {
    let project = sample_project();
    let first = [json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_commands","arguments":{"detail":false}}})];
    let listed: Value = serde_json::from_slice(&run_session(Arc::clone(&project), &first, None)).unwrap();
    let revision = listed["result"]["structuredContent"]["catalog_revision"].as_str().unwrap().to_owned();
    let call =
        |id: u64, name: &str, arguments: Value| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}});
    let transcript = vec![
        call(1, "list_commands", json!({"detail":false})),
        call(2, "list_commands", json!({"if_none_match":revision})),
        call(3, "list_commands", json!({"if_none_match":"stale","detail":false,"filter":"project"})),
        call(4, "describe_command", json!({"command":"project.rename"})),
        call(5, "describe_commands", json!({"commands":["project.rename","unknown.command"]})),
    ];
    let untimed = run_session(Arc::clone(&project), &transcript, None);
    let (sink, captured) = TimingSink::memory();
    let timed = run_session(project, &transcript, Some(sink));
    assert_eq!(timed, untimed, "conditional catalog requests must answer byte-identically");

    let replies: Vec<Value> = std::str::from_utf8(&untimed).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(replies[1]["result"]["structuredContent"], json!({"unchanged": true, "catalog_revision": revision, "scope": "edit"}));
    assert_eq!(replies[2]["result"]["structuredContent"]["catalog_revision"], revision);
    assert!(replies[2]["result"]["structuredContent"]["commands"].is_array(), "{}", replies[2]);
    let records = captured.lock().unwrap().clone();
    assert_eq!(records.len(), transcript.len());
    for record in &records {
        assert!(record.ok, "{record:?}");
        assert!(record.phases.sum() <= record.total_ns, "{record:?}");
        assert!(record.details.catalog_hash_ns > 0, "every headless discovery hashes its catalog: {record:?}");
    }
}

/// A project whose board has one placed footprint, so each `board_view` answers differently.
fn placed_footprint_project() -> Arc<Project> {
    use pcbcraft_engine::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR};
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    let component = setup.inspect()["project"]["components"][0]["id"].clone();
    let definition = setup.project().unwrap().footprint_catalog().into_iter().find(|definition| definition.id == "resistor-0402").unwrap();
    setup
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":setup.revision()}),
        )
        .unwrap();
    setup.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":setup.revision()})).unwrap();
    setup.snapshot().unwrap()
}

/// `inspect_project` reads `board_view` the same way with timing on and off: each projection
/// answers byte-identically, and an unknown view is refused as invalid parameters in both modes.
#[test]
fn headless_inspect_project_board_view_answers_the_same_timed_and_untimed() {
    let project = placed_footprint_project();
    let call =
        |id: u64, arguments: Value| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"inspect_project","arguments":arguments}});
    let transcript = vec![
        call(1, json!({})),
        call(2, json!({"board_view":"compatibility"})),
        call(3, json!({"board_view":"boards"})),
        call(4, json!({"board_view":"both"})),
        call(5, json!({"board_view":"board"})),
    ];
    let untimed = run_session(Arc::clone(&project), &transcript, None);
    let (sink, captured) = TimingSink::memory();
    let timed = run_session(project, &transcript, Some(sink));
    assert_eq!(timed, untimed, "inspect_project must answer byte-identically for every board_view");

    let replies: Vec<Value> = std::str::from_utf8(&untimed).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let content = |index: usize| serde_json::from_str::<Value>(replies[index]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(content(0)["project"]["board"]["footprints"].as_array().unwrap().len(), 1, "{}", replies[0]);
    assert!(content(0)["project"]["boards"][0].get("footprints").is_none());
    assert!(content(2)["project"]["board"].get("footprints").is_none(), "{}", replies[2]);
    assert_eq!(content(2)["project"]["boards"][0]["footprints"], content(0)["project"]["board"]["footprints"]);
    assert_eq!(content(3)["project"]["board"]["footprints"], content(0)["project"]["board"]["footprints"]);
    assert_eq!(content(3)["project"]["boards"][0]["footprints"], content(0)["project"]["board"]["footprints"]);
    assert_eq!(replies[4]["result"]["isError"], true, "{}", replies[4]);
    assert_eq!(replies[4]["result"]["structuredContent"]["error"]["code"], "invalid_params");

    let records = captured.lock().unwrap().clone();
    assert_eq!(records.len(), transcript.len());
    for (index, record) in records.iter().enumerate() {
        assert_eq!(record.ok, index != 4, "{record:?}");
        assert!(record.phases.sum() <= record.total_ns, "{record:?}");
    }
}

/// `project.inspect` reads `effective_fields` the same way with timing on and off: the option adds
/// the drawn fields in both modes, and a non-boolean value is refused as invalid parameters in both.
#[test]
fn headless_inspect_project_effective_fields_answer_the_same_timed_and_untimed() {
    let mut headless = Headless::with_scope(SessionScope::Edit, Some(placed_footprint_project()));
    for params in [
        json!({}),
        json!({"effective_fields":false}),
        json!({"effective_fields":true}),
        json!({"effective_fields":"yes"}),
        json!({"effective_fields":null}),
    ] {
        let untimed = headless.call_untimed("project.inspect", params.clone()).map_err(|error| error.code().to_owned());
        headless.set_timing_enabled(true);
        let timed = headless.call("project.inspect", params.clone()).map_err(|error| error.code().to_owned());
        assert!(headless.take_timing().is_some(), "{params}");
        headless.set_timing_enabled(false);
        assert_eq!(timed, untimed, "project.inspect answered differently when timed for {params}");
        match params.get("effective_fields") {
            Some(Value::Bool(true)) => assert!(timed.unwrap()["project"]["schematic"]["symbols"][0]["effective_fields"].is_array()),
            Some(Value::Bool(false)) | None => assert!(timed.unwrap()["project"]["schematic"]["symbols"][0].get("effective_fields").is_none()),
            Some(_) => assert_eq!(timed, Err("invalid_params".to_owned()), "{params}"),
        }
    }
}

/// Each call of a batch gets its own record with the same identity fields.
#[test]
fn batch_records_carry_version_run_id_and_start_times() {
    let batch = json!([
        {"jsonrpc":"2.0","id":1,"method":"ping"},
        {"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"inspect_project","arguments":{}}},
        {"jsonrpc":"2.0","id":3,"method":"ping"},
    ]);
    let project = sample_project();
    let untimed = run_session(Arc::clone(&project), std::slice::from_ref(&batch), None);
    let (sink, captured) = TimingSink::memory();
    let timed = run_session(project, &[batch], Some(sink));
    assert_eq!(timed, untimed);
    let records = captured.lock().unwrap().clone();
    assert_eq!(records.len(), 3);
    assert_record_identity(&records);
}

/// A batch's records count its whole frame once, brackets, separators and whitespace included,
/// also when an entry takes the raw-entry check (an `electrical_intent.set` with object params).
#[test]
fn batch_request_bytes_cover_the_whole_frame_once() {
    let intent =
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"execute","arguments":{"command":"electrical_intent.set","params":{}}}}"#;
    let ping = r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#;
    let notice = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    for (frame, calls) in [
        (format!("[{intent}]"), 1),
        (format!("  [ {intent} ]  "), 1),
        (format!("[ {intent} ,\t{ping} ]"), 2),
        (format!("[{ping}, {intent}]"), 2),
        (format!("[{notice}, {intent}, {ping}]"), 2),
        (format!("[{ping}, {ping}]"), 2),
    ] {
        let (sink, captured) = TimingSink::memory();
        let backend = Headless::with_scope(SessionScope::Edit, Some(sample_project()));
        let mut server = Server::new(Box::new(backend)).with_optional_timing(Some(sink));
        assert!(server.handle_line(&frame).is_some(), "{frame}");
        let records = captured.lock().unwrap().clone();
        assert_eq!(records.len(), calls, "{frame}");
        assert_eq!(records.iter().map(|record| record.request_bytes).sum::<usize>(), frame.len(), "{frame}");
        assert_eq!(records[0].request_bytes, frame.len(), "{frame}");
    }
}

/// The record's identity fields: the version starts at 1, the run id is fixed for the process,
/// and start times are written as UTC RFC 3339 with microseconds.
#[test]
fn record_identity_fields_are_versioned_per_run_and_rfc3339() {
    assert_eq!(RECORD_VERSION, 1);
    let first = run_id();
    assert!(!first.is_empty());
    assert_eq!(first, run_id());
    assert_eq!(std::thread::spawn(|| run_id().to_owned()).join().unwrap(), first, "one run id for every thread of the process");

    for (secs, micros, expected) in [
        (0, 0, "1970-01-01T00:00:00.000000Z"),
        (951_782_400, 5, "2000-02-29T00:00:00.000005Z"),
        (1_709_251_199, 999_999, "2024-02-29T23:59:59.999999Z"),
        (1_796_656_308, 123_456, "2026-12-07T15:11:48.123456Z"),
        (4_107_542_399, 0, "2100-02-28T23:59:59.000000Z"),
    ] {
        let time = UNIX_EPOCH + Duration::from_secs(secs) + Duration::from_micros(micros);
        assert_eq!(format_rfc3339_utc(time), expected);
    }
    assert_eq!(format_rfc3339_utc(UNIX_EPOCH - Duration::from_secs(1)), "1970-01-01T00:00:00.000000Z");

    // The start time is the wall-clock time sampled with the call's start, whenever the record is built.
    let wall = UNIX_EPOCH + Duration::from_secs(1_796_656_308) + Duration::from_micros(123_456);
    let started = CallStart { instant: Instant::now(), wall };
    std::thread::sleep(Duration::from_millis(20));
    let record = CallRecord::new("ping".into(), None, None, SessionKind::Headless, true, started, 1, PhaseDetails::default(), 1, 1);
    assert_eq!(record.started_at, "2026-12-07T15:11:48.123456Z");
    assert_record_identity(&[record]);
    let now = CallStart::now();
    let record = CallRecord::new("ping".into(), None, None, SessionKind::Headless, true, now, 1, PhaseDetails::default(), 1, 1);
    assert_eq!(record.started_at, format_rfc3339_utc(now.wall));
    assert_record_identity(&[record]);
}

/// Timing is off by default: nothing is recorded, the backend keeps no phase timing, and the
/// off path costs no more than the untimed code it wraps. The baselines are the untimed loop
/// (`serve_untimed`) and the untimed backend call (`call_untimed`), which contain no timing
/// code; `serve` and `Backend::call` with timing off add only one branch around them. Each side
/// takes the fastest of several interleaved rounds, so scheduler noise cannot fail the test,
/// while a clock read, an allocation or a record per call would.
#[test]
fn timing_is_off_by_default_records_nothing_and_has_negligible_overhead() {
    assert_eq!(TIMING_ENV, "PCBCRAFT_MCP_TIMING");
    let mut headless = Headless::default();
    let _ = headless.call("project.inspect", json!({}));
    assert!(headless.take_timing().is_none(), "untimed headless backend must not allocate or record timing");

    const CALLS: usize = 2000;
    const ROUNDS: usize = 7;
    let mut input = String::new();
    for id in 1..=CALLS {
        if id % 2 == 0 {
            input.push_str(&format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"ping\"}}\n"));
        } else {
            input.push_str(&format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"inspect_project\",\"arguments\":{{}}}}}}\n"
            ));
        }
    }
    let fastest = |best: &mut Duration, run: &mut dyn FnMut()| {
        let started = Instant::now();
        run();
        *best = (*best).min(started.elapsed());
    };

    let (mut off, mut baseline) = (Duration::MAX, Duration::MAX);
    for _ in 0..ROUNDS {
        let (mut off_output, mut baseline_output) = (Vec::new(), Vec::new());
        fastest(&mut off, &mut || Server::new(Box::new(Headless::default())).serve(Cursor::new(&input), &mut off_output).unwrap());
        fastest(&mut baseline, &mut || {
            Server::new(Box::new(Headless::default())).serve_untimed(Cursor::new(&input), &mut baseline_output).unwrap();
        });
        assert_eq!(off_output, baseline_output);
        assert_eq!(std::str::from_utf8(&off_output).unwrap().lines().count(), CALLS);
    }
    // The 30 ms floor absorbs scheduler jitter on loaded CI runners; the 1.25x ratio still catches a real regression.
    assert!(off <= baseline + baseline / 4 + Duration::from_millis(30), "timing off took {off:?} for {CALLS} calls; untimed baseline {baseline:?}");

    let (mut off, mut baseline) = (Duration::MAX, Duration::MAX);
    let mut backend = Headless::default();
    for _ in 0..ROUNDS {
        fastest(&mut off, &mut || {
            for _ in 0..CALLS {
                let _ = backend.call("project.inspect", json!({}));
            }
        });
        fastest(&mut baseline, &mut || {
            for _ in 0..CALLS {
                let _ = backend.call_untimed("project.inspect", json!({}));
            }
        });
    }
    assert!(backend.take_timing().is_none());
    assert!(
        off <= baseline + baseline / 4 + Duration::from_millis(30),
        "backend calls with timing off took {off:?} for {CALLS} calls; untimed baseline {baseline:?}"
    );
}

/// JSONL file persistence and per-run summary aggregation count calls, errors, bytes, and per-phase
/// totals by method and by command.
#[test]
fn jsonl_file_and_summary_aggregate_methods_commands_and_phases() {
    let temp = TempFile::new("summary");
    let sink = TimingSink::to_file(&temp.0).unwrap();
    let transcript = sample_transcript();
    run_session(sample_project(), &transcript, Some(sink));

    let lines: Vec<CallRecord> = std::fs::read_to_string(&temp.0).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(lines.len(), transcript.len());
    assert_record_identity(&lines);

    let summary = summarize_file(&temp.0).unwrap();
    assert_eq!(summary.total_calls, transcript.len() as u64);
    assert_eq!(summary.error_calls, 1);
    assert!(summary.request_bytes > 0);
    assert!(summary.reply_bytes > 0);
    assert!(summary.phases.sum() <= summary.total_ns);
    assert_eq!((summary.clamped_calls, summary.clamped_ns), (0, 0));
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

/// Overlapping or double-counted sub-phases are never hidden: [`CallRecord::new`] keeps the
/// phases within `total_ns` but reports how much it trimmed, and the summary counts those calls.
#[test]
fn call_record_reports_phases_that_exceed_the_total() {
    let details =
        PhaseDetails { stdio_read_ns: 400, stdio_write_ns: 400, parse_ns: 400, execute_ns: 400, serialize_ns: 400, ..PhaseDetails::default() };
    let record = CallRecord::new(
        "tools/call".into(),
        Some("execute".into()),
        Some("project.new".into()),
        SessionKind::Headless,
        true,
        CallStart::now(),
        1000,
        details,
        10,
        20,
    );
    assert!(record.phases.sum() <= record.total_ns, "phases {} > total {}", record.phases.sum(), record.total_ns);
    assert!(record.phases.sum() > 0);
    assert_eq!(record.clamped_ns, 1000, "2000 ns of measured phases in a 1000 ns call");

    let fitting = CallRecord::new("ping".into(), None, None, SessionKind::Headless, true, CallStart::now(), 2000, details, 10, 20);
    assert_eq!(fitting.clamped_ns, 0);
    assert_eq!(fitting.details, details, "phases that fit are recorded unchanged");

    let mut summary = crate::timing::Summary::default();
    summary.add(&record);
    summary.add(&fitting);
    assert_eq!((summary.clamped_calls, summary.clamped_ns), (1, 1000));
    assert!(format_summary(&summary).contains("Clamped: 1 calls"));
    // Records written before the field existed still read.
    let mut old = serde_json::to_value(&fitting).unwrap();
    for field in ["clamped_ns", "record_version", "run_id", "started_at"] {
        old.as_object_mut().unwrap().remove(field);
    }
    let old = serde_json::from_value::<CallRecord>(old).unwrap();
    assert_eq!((old.clamped_ns, old.record_version, old.run_id.as_str(), old.started_at.as_str()), (0, 0, "", ""));
}

/// A live call keeps the editor's phases as measured; only the editor's authentication window,
/// which overlaps the client's own connect and send, is trimmed. Editor phases longer than the
/// client's wait are not scaled away but surface as `clamped_ns` on the record.
#[test]
fn live_merge_keeps_editor_phases_and_exposes_overlap() {
    let editor = EditorTiming {
        authenticate_ns: 300,
        editor_dispatch_ns: 100,
        ui_wait_ns: 100,
        execute_ns: 400,
        serialize_ns: 100,
        ..EditorTiming::default()
    };
    let mut details = PhaseDetails { connect_ns: 50, send_ns: 50, ..PhaseDetails::default() };
    editor.merge_into_live(&mut details, 1000, 20);
    assert_eq!((details.editor_dispatch_ns, details.ui_wait_ns, details.execute_ns, details.serialize_ns), (100, 100, 400, 100));
    assert_eq!(details.authenticate_ns, 300);
    // The editor used the whole wait; only the client parse is left as receive time.
    assert_eq!(details.receive_ns, 20);
    let record = CallRecord::new("tools/call".into(), None, None, SessionKind::Live, true, CallStart::now(), 1200, details, 1, 1);
    assert_eq!(record.clamped_ns, 0);

    // The editor's authentication overlaps the client's send: trimmed to the room left.
    let mut details = PhaseDetails::default();
    EditorTiming { authenticate_ns: 900, execute_ns: 600, ..EditorTiming::default() }.merge_into_live(&mut details, 1000, 0);
    assert_eq!((details.authenticate_ns, details.execute_ns, details.receive_ns), (400, 600, 0));

    // Editor work longer than the client waited is a measurement error, kept visible.
    let mut details = PhaseDetails::default();
    EditorTiming { execute_ns: 1500, ..EditorTiming::default() }.merge_into_live(&mut details, 1000, 0);
    assert_eq!(details.execute_ns, 1500, "editor phases are not scaled");
    let record = CallRecord::new("tools/call".into(), None, None, SessionKind::Live, true, CallStart::now(), 1000, details, 1, 1);
    assert_eq!(record.clamped_ns, 500);
}

/// Accept one loopback connection from a live client, hand it to `editor`, and run `client`
/// against the port. The synthetic editor reads frames with the real framing code.
fn with_synthetic_editor<T: Send, R>(
    editor: impl FnOnce(std::io::BufReader<std::net::TcpStream>) -> T + Send,
    client: impl FnOnce(u16) -> R,
) -> (T, R) {
    use std::net::TcpListener;
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::scope(|scope| {
        let peer = scope.spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "no request reached the synthetic editor");
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(error) => panic!("could not accept the synthetic request: {error}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            socket.set_write_timeout(Some(Duration::from_secs(10))).unwrap();
            editor(std::io::BufReader::new(socket))
        });
        let result = client(port);
        (peer.join().unwrap(), result)
    })
}

/// Read one frame of at most `limit` bytes as JSON, with its byte count.
fn read_json(reader: &mut std::io::BufReader<std::net::TcpStream>, limit: usize) -> (Value, usize) {
    let craft_control::Frame::Message(bytes) = craft_control::read_frame(reader, limit).unwrap().unwrap() else { panic!("frame over {limit} bytes") };
    (serde_json::from_slice(&bytes).unwrap(), bytes.len())
}

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn remote(port: u16, timed: bool) -> crate::live::Remote {
    let mut remote = crate::live::Remote::new(port, TOKEN).unwrap();
    remote.set_timing_enabled(timed);
    remote
}

/// A Board Setup request that fits the single authenticated frame untimed stays on that path
/// timed, even when the timing flag no longer fits: the flag is dropped, never the request moved
/// to the upload path (which would refuse it for lacking `inspect: false`).
#[test]
fn timed_live_requests_keep_the_untimed_board_setup_threshold() {
    use craft_control::loopback::AUTH_LIMIT;
    let request = |padding: usize| json!({"command":pcbcraft_engine::SET_BOARD_SETUP,"params":{"padding":"x".repeat(padding)}});
    let frame = |padding: usize| {
        serde_json::to_vec(&json!({"method":"engine.execute","params":request(padding)})).unwrap().len() + b",\"token\":\"\"".len() + TOKEN.len()
    };
    // Five bytes below the limit: room for the request, not for `,"_timing":true`.
    let padding = AUTH_LIMIT - 5 - frame(0);
    assert_eq!(frame(padding), AUTH_LIMIT - 5);
    let mut seen = Vec::new();
    for timed in [false, true] {
        let (first, result) = with_synthetic_editor(
            |mut reader| {
                let (first, _) = read_json(&mut reader, AUTH_LIMIT);
                std::io::Write::write_all(reader.get_mut(), b"{\"result\":{\"revision\":4}}\n").unwrap();
                first
            },
            |port| remote(port, timed).execute(request(padding)),
        );
        assert_eq!(result.unwrap().0, json!({"revision":4}), "timed={timed}");
        assert_eq!(first["method"], "engine.execute", "timed={timed}");
        assert!(first.get(WIRE_TIMING_KEY).is_none(), "the flag must not push the request over the limit");
        seen.push(first);
    }
    assert_eq!(seen[0], seen[1], "timing must not change the request the editor receives");
}

/// A block larger than the initial frame arrives intact in one execute, including with
/// inspection enabled. Timing may add its own flag, never a second insertion.
#[test]
fn large_block_upload_is_one_request_with_or_without_timing() {
    use craft_control::loopback::AUTH_LIMIT;
    use pcbcraft_engine::clipboard::blocks::INSERT;
    let request = json!({"command":INSERT,"params":{"text":"x".repeat(AUTH_LIMIT + 1),"expected_revision":4},"inspect":true});
    for timed in [false, true] {
        let (body, result) = with_synthetic_editor(
            |mut reader| {
                let (header, _) = read_json(&mut reader, AUTH_LIMIT);
                assert_eq!(header["params"]["command"], INSERT);
                let declared = header["params"]["bytes"].as_u64().unwrap() as usize;
                std::io::Write::write_all(reader.get_mut(), b"{\"upload\":\"board_setup_v1\"}\n").unwrap();
                let (body, bytes) = read_json(&mut reader, 16 << 20);
                assert_eq!(bytes, declared);
                std::io::Write::write_all(reader.get_mut(), b"{\"result\":{\"revision\":9}}\n").unwrap();
                body
            },
            |port| remote(port, timed).execute(request.clone()),
        );
        assert_eq!(result.unwrap().0, json!({"revision":9}));
        assert_eq!(body["params"], request);
        assert_eq!(body.get(WIRE_TIMING_KEY), timed.then_some(&Value::Bool(true)));
    }
}

/// A large Board Setup upload keeps the exact two-member header older editors require; a timed
/// client asks for editor timing in the body instead, with the declared size matching it.
#[test]
fn timed_board_setup_uploads_keep_the_two_member_header() {
    use craft_control::loopback::AUTH_LIMIT;
    let request = json!({"command":pcbcraft_engine::SET_BOARD_SETUP,"params":{"padding":"x".repeat(AUTH_LIMIT)},"inspect":false});
    let mut bodies = Vec::new();
    for timed in [false, true] {
        let (body, result) = with_synthetic_editor(
            |mut reader| {
                let (header, _) = read_json(&mut reader, AUTH_LIMIT);
                let members: Vec<&String> = header.as_object().unwrap().keys().filter(|key| *key != "token").collect();
                assert_eq!(members.len(), 2, "header {header}");
                assert_eq!(header["method"], "transport.board_setup_v1");
                let declared = header["params"]["bytes"].as_u64().unwrap() as usize;
                std::io::Write::write_all(reader.get_mut(), b"{\"upload\":\"board_setup_v1\"}\n").unwrap();
                let (body, bytes) = read_json(&mut reader, 16 << 20);
                assert_eq!(bytes, declared, "the declared size must match the body");
                std::io::Write::write_all(reader.get_mut(), b"{\"result\":{\"revision\":9}}\n").unwrap();
                body
            },
            |port| remote(port, timed).execute(request.clone()),
        );
        assert_eq!(result.unwrap().0, json!({"revision":9}), "timed={timed}");
        assert_eq!(body.get(WIRE_TIMING_KEY), timed.then_some(&Value::Bool(true)), "timed={timed}");
        bodies.push(body);
    }
    bodies[1].as_object_mut().unwrap().remove(WIRE_TIMING_KEY);
    assert_eq!(bodies[0], bodies[1], "apart from the flag the body is the untimed body");
}

/// The timed client applies the untimed reply limit to the frame without the editor's timing
/// member: a reply the untimed client refuses is refused the same way, one at the limit passes.
#[test]
fn timed_live_replies_keep_the_untimed_size_limit() {
    use crate::live::MAX_REPLY_BYTES;
    let envelope = b"{\"result\":\"\"}".len();
    let timing = serde_json::to_value(EditorTiming { execute_ns: 12_345, ..EditorTiming::default() }).unwrap();
    for excess in [0, 1] {
        let mut outcomes = Vec::new();
        for timed in [false, true] {
            let mut reply = json!({"result":"x".repeat(MAX_REPLY_BYTES - envelope + excess)});
            assert_eq!(serde_json::to_vec(&reply).unwrap().len(), MAX_REPLY_BYTES + excess);
            if timed {
                reply.as_object_mut().unwrap().insert(WIRE_TIMING_KEY.to_owned(), timing.clone());
            }
            let mut frame = serde_json::to_vec(&reply).unwrap();
            frame.push(b'\n');
            let ((), result) = with_synthetic_editor(
                |mut reader| {
                    let _ = read_json(&mut reader, 1 << 16);
                    // The client may stop reading an oversized frame and close.
                    let _ = std::io::Write::write_all(reader.get_mut(), &frame);
                },
                |port| remote(port, timed).call("project.inspect", json!({})).map(|value| value.as_str().map(str::len)),
            );
            outcomes.push(result.map_err(|failure| failure.to_json()));
        }
        assert_eq!(outcomes[0], outcomes[1], "excess={excess}");
        if excess == 0 {
            assert_eq!(outcomes[0], Ok(Some(MAX_REPLY_BYTES - envelope)));
        } else {
            let failure = outcomes[0].clone().unwrap_err();
            assert_eq!(failure["code"], "no_reply");
            assert!(failure["message"].as_str().unwrap().ends_with("(control frame is too large)"), "{failure}");
        }
    }
}

/// A backend that answers every method the tools reach, the same way each time, and reports a
/// phase detail of its own only while timing is on.
struct EveryToolBackend {
    timed: bool,
}

impl Backend for EveryToolBackend {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, crate::Failure> {
        match method {
            "engine.commands" => Ok(json!([{"id": "mock.command", "summary": "A mock command. It does nothing."}])),
            _ => Ok(json!({"method": method, "params": params})),
        }
    }
    fn has_live_editor(&self) -> bool {
        true
    }
    fn describe(&self) -> String {
        "a mock backend".into()
    }
    fn set_timing_enabled(&mut self, enabled: bool) {
        self.timed = enabled;
    }
    fn take_timing(&mut self) -> Option<PhaseDetails> {
        self.timed.then(|| PhaseDetails { execute_ns: 1, ..PhaseDetails::default() })
    }
}

/// Arguments that pass a tool's schema check: each required argument with a value of its type.
fn required_arguments(tool: &Value) -> Value {
    let schema = &tool["inputSchema"];
    let mut args = serde_json::Map::new();
    for key in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let value = match schema["properties"][key]["type"].as_str() {
            Some("string") => json!("mock.command"),
            Some("integer") => json!(0),
            Some("boolean") => json!(true),
            Some("array") => json!(["mock.command"]),
            _ => json!({}),
        };
        args.insert(key.to_owned(), value);
    }
    Value::Object(args)
}

/// Remove every `_timing` member, the only place timing may show in a reply.
fn without_timing(mut value: Value) -> Value {
    match &mut value {
        Value::Object(fields) => {
            fields.remove(WIRE_TIMING_KEY);
            for field in fields.values_mut() {
                *field = without_timing(field.take());
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                *item = without_timing(item.take());
            }
        }
        _ => {}
    }
    value
}

/// Timed and untimed sessions run one dispatch: for every listed tool, the same `tools/call`
/// answers the same with and without timing on the same mock backend, and no listed tool is an
/// unknown tool when timed.
#[test]
fn every_listed_tool_answers_the_same_timed_and_untimed() {
    let tools = crate::tool_definitions();
    assert!(!tools.is_empty());
    let mut untimed = Server::new(Box::new(EveryToolBackend { timed: false }));
    let (sink, captured) = TimingSink::memory();
    let mut timed = Server::new(Box::new(EveryToolBackend { timed: false })).with_timing(sink);
    for (id, tool) in tools.iter().enumerate() {
        let name = tool["name"].as_str().unwrap();
        let args = required_arguments(tool);
        let line = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}}).to_string();
        let plain: Value = serde_json::from_str(&untimed.handle_line(&line).unwrap()).unwrap();
        let measured: Value = serde_json::from_str(&timed.handle_line(&line).unwrap()).unwrap();
        assert_eq!(without_timing(measured.clone()), without_timing(plain.clone()), "`{name}` answered differently when timed");
        assert!(measured.get("error").is_none(), "`{name}` failed when timed: {measured}");
        assert!(!measured.to_string().contains("unknown tool"), "`{name}` is an unknown tool when timed: {measured}");
        assert_ne!(measured["result"]["isError"], true, "`{name}` failed when timed: {measured}");

        let mut direct = EveryToolBackend { timed: false };
        let mut recorded = EveryToolBackend { timed: true };
        let mut details = PhaseDetails::default();
        assert_eq!(
            crate::call_tool(&mut recorded, name, &args, Some(&mut details)),
            crate::call_tool(&mut direct, name, &args, None),
            "`{name}` dispatched differently with a recorder"
        );
        if name == "skill_reference" {
            assert_eq!(details.execute_ns, 0, "bundled skills are local");
        } else {
            assert!(details.execute_ns >= 1, "{name} did not reach the backend through the recorder: {details:?}");
        }
    }
    let records = captured.lock().unwrap().clone();
    assert_eq!(records.len(), tools.len());
    for (record, tool) in records.iter().zip(&tools) {
        assert_eq!(record.tool.as_deref(), tool["name"].as_str());
        assert!(record.ok, "{record:?}");
    }
}

/// The resource list and the schematic-to-PCB guide answer the same timed and untimed.
#[test]
fn headless_workflow_guide_resource_answers_the_same_timed_and_untimed() {
    let project = sample_project();
    let transcript = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"resources/list"}),
        json!({"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"pcbcraft://guides/schematic-to-pcb"}}),
        json!({"jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":"pcbcraft://skills/pcbcraft-schematic"}}),
    ];
    let untimed = run_session(Arc::clone(&project), &transcript, None);
    let (sink, captured) = TimingSink::memory();
    let timed = run_session(project, &transcript, Some(sink));
    assert_eq!(timed, untimed, "resource requests must answer byte-identically");

    let replies: Vec<Value> = std::str::from_utf8(&untimed).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert!(replies[0]["result"]["resources"].as_array().unwrap().iter().any(|r| r["uri"] == "pcbcraft://guides/schematic-to-pcb"), "{}", replies[0]);
    assert_eq!(replies[1]["result"]["contents"][0]["mimeType"], "text/markdown", "{}", replies[1]);
    let records = captured.lock().unwrap().clone();
    assert_eq!(records.len(), transcript.len());
    assert!(records.iter().all(|record| record.ok), "{records:?}");
}
