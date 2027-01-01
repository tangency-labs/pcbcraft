//! Proof tests for `engine.execute_batch` running through `SessionHost`.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::*;
use crate::{
    PLACE_SYMBOL, Project, Session, SessionScope, assert_same_content,
    edits::{CommittedEdit, EditObserver},
    persistence,
    schematic::sheet_inspect::INSPECT_SHEET,
};

fn open_session() -> Session {
    let mut session = Session::default();
    session.execute("project.new", &json!({"name": "Initial"})).unwrap();
    session.open_snapshot(session.snapshot().unwrap());
    session
}

struct SnapshotState {
    project: Arc<Project>,
    revision: u64,
    undo: usize,
    redo: usize,
}

impl SnapshotState {
    fn capture(session: &Session) -> Self {
        Self { project: session.snapshot().unwrap(), revision: session.revision(), undo: session.undo.len(), redo: session.redo.len() }
    }

    fn assert_unchanged(&self, session: &Session) {
        let after = Self::capture(session);
        assert!(Arc::ptr_eq(&after.project, &self.project));
        assert_eq!((after.revision, after.undo, after.redo), (self.revision, self.undo, self.redo));
    }
}

#[test]
fn two_edits_are_one_undo_and_one_redo_and_round_trip() {
    let mut session = open_session();
    let before_project = session.snapshot().unwrap();
    let before = SnapshotState::capture(&session);

    let outcome = execute_batch(
        &mut session,
        &json!({
            "expected_revision": before.revision,
            "steps": [
                {"command": "project.rename", "args": {"name": "Batch Board"}},
                {"command": PLACE_SYMBOL, "args": {"definition": "resistor", "x_nm": 0, "y_nm": 0}}
            ]
        }),
    )
    .unwrap();

    assert!(outcome.committed);
    assert!(outcome.revision > before.revision);
    assert_eq!(outcome.revision, session.revision());
    assert_eq!(outcome.steps.len(), 2);
    assert_eq!(outcome.steps[0]["index"], 0);
    assert_eq!(outcome.steps[0]["command"], "project.rename");
    assert_eq!(outcome.steps[0]["ok"], true);
    assert_eq!(outcome.steps[1]["index"], 1);
    assert_eq!(outcome.steps[1]["command"], PLACE_SYMBOL);
    assert_eq!(outcome.steps[1]["ok"], true);

    assert_eq!(session.undo.len(), before.undo + 1);
    assert_eq!(session.redo.len(), 0);
    let after_project = session.snapshot().unwrap();
    assert_eq!(after_project.name, "Batch Board");
    assert_eq!(after_project.symbols().len(), 1);

    // Round-trip through the native codec.
    let documents = persistence::encode_documents(after_project.clone()).unwrap();
    let decoded = persistence::decode_documents(&documents).unwrap();
    assert!(decoded.same_document(&after_project));
    assert_same_content(&after_project, &decoded);
    assert_eq!(persistence::encode_documents(decoded).unwrap(), documents);

    // One Undo step reverts both edits.
    session.execute("edit.undo", &json!({})).unwrap();
    assert_same_content(&before_project, &session.snapshot().unwrap());
    assert_eq!(session.undo.len(), before.undo);
    assert_eq!(session.redo.len(), 1);

    // One Redo step restores both edits.
    session.execute("edit.redo", &json!({})).unwrap();
    assert_same_content(&after_project, &session.snapshot().unwrap());
    assert_eq!(session.undo.len(), before.undo + 1);
    assert_eq!(session.redo.len(), 0);
}

fn with_history() -> Session {
    let mut session = open_session();
    for name in ["Before", "Pending"] {
        session.execute("project.rename", &json!({"name":name})).unwrap();
    }
    session.execute("edit.undo", &json!({})).unwrap();
    assert_eq!((session.undo.len(), session.redo.len()), (1, 1));
    session
}

#[test]
fn preview_matches_real_steps_and_discards_changes_and_tokens() {
    let mut session = with_history();
    let before = SnapshotState::capture(&session);
    let mut params = json!({"dry_run": true, "expected_revision": before.revision, "steps": [
        {"command":"project.rename", "args":{"name":"Preview"}},
        {"command":PLACE_SYMBOL, "args":{"definition":"resistor", "x_nm":0, "y_nm":0}}
    ]});
    let preview = execute_batch(&mut session, &params).unwrap();
    before.assert_unchanged(&session);
    assert!(!preview.committed);
    assert_eq!(preview.revision, before.revision);
    assert_eq!(
        preview.to_json()["changes"],
        json!({
            "project":{"created":0,"changed":1,"deleted":0},
            "component":{"created":1,"changed":0,"deleted":0},
            "symbol":{"created":1,"changed":0,"deleted":0},
            "wire":{"created":0,"changed":0,"deleted":0},
            "junction":{"created":0,"changed":0,"deleted":0},
            "no_connect_end":{"created":0,"changed":0,"deleted":0},
            "net":{"created":0,"changed":0,"deleted":0},
            "pair":{"created":0,"changed":0,"deleted":0},
            "track":{"created":0,"changed":0,"deleted":0},
            "via":{"created":0,"changed":0,"deleted":0}
        })
    );
    for dry_run in [true, false] {
        let preview_step = execute_batch(&mut session, &json!({"dry_run": dry_run, "steps": [{"command": crate::annotation::PREVIEW}]})).unwrap();
        let result = &preview_step.steps[0]["result"];
        assert!(result.get("token").is_none(), "batch annotate.preview must not expose a dead scratch token: {result}");
        assert_eq!(result["display_only"], true, "{result}");
        assert!(result["annotation_preview"].is_object(), "{result}");
        assert!(session.annotation_preview.is_none());
        before.assert_unchanged(&session);
    }
    params["dry_run"] = json!(false);
    let applied = execute_batch(&mut session, &params).unwrap();
    assert_eq!(preview.steps, applied.steps);
    assert!(applied.committed);
    assert_eq!((session.undo.len(), session.redo.len()), (2, 0));
}

#[test]
fn preview_counts_persistent_power_net_created_by_placement() {
    let mut session = with_history();
    let before = SnapshotState::capture(&session);
    assert!(before.project.net_registry.records.is_empty());
    let definition = session.libraries.symbol("power", "gnd", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    let mut params = json!({"dry_run":true,"expected_revision":before.revision,"steps":[
        {"command":PLACE_SYMBOL,"args":{"library":"power","definition":"gnd","definition_revision":1,
            "definition_digest":digest,"value":"RETURN","x_nm":0,"y_nm":0}}
    ]});
    let preview = execute_batch(&mut session, &params).unwrap();
    before.assert_unchanged(&session);
    let changes = preview.changes.unwrap();
    assert_eq!(changes["net"], json!({"created":1,"changed":0,"deleted":0}));
    assert_eq!(changes["pair"], json!({"created":0,"changed":0,"deleted":0}));
    params["dry_run"] = json!(false);
    assert!(execute_batch(&mut session, &params).unwrap().committed);
    let after = session.project().unwrap();
    assert_eq!(changes["net"]["created"], after.net_registry.records.len());
    assert_eq!(after.net_registry.records[0].primary.object, after.symbols()[0].component);
}

#[test]
fn preview_counts_wire_splits_and_replaced_free_ends_by_identity() {
    for (end, created, deleted) in [(38_100_000, 1, 0), (13_970_000, 0, 1)] {
        let mut session = open_session();
        let draw = json!({"expected_revision":session.revision(),"from":{"x_nm":0,"y_nm":0},"to":{"x_nm":end,"y_nm":0},"bends":[]});
        session.apply(crate::DRAW_WIRE, &draw).unwrap();
        session.execute("project.rename", &json!({"name":"Pending"})).unwrap();
        session.execute("edit.undo", &json!({})).unwrap();
        let before = SnapshotState::capture(&session);
        let mut params = json!({"dry_run":true,"steps":[
            {"command":PLACE_SYMBOL,"args":{"definition":"resistor","x_nm":19_050_000,"y_nm":0}}
        ]});
        let preview = execute_batch(&mut session, &params).unwrap();
        before.assert_unchanged(&session);
        let changes = preview.changes.unwrap();
        assert_eq!(changes["wire"], json!({"created":created,"changed":1,"deleted":0}));
        assert_eq!(changes["junction"], json!({"created":0,"changed":0,"deleted":deleted}));
        params["dry_run"] = json!(false);
        assert!(execute_batch(&mut session, &params).unwrap().committed);
        let after = session.project().unwrap();
        let original = &before.project.wires()[0];
        assert_eq!(after.wires().len(), 1 + created);
        assert_ne!(after.wires().iter().find(|wire| wire.ordinal == original.ordinal).unwrap(), original);
        assert_eq!(after.junctions().count(), before.project.junctions().count() - deleted);
    }
}

#[test]
fn preview_refusal_and_stale_adoption_discard_scratch() {
    let mut session = with_history();
    let before = SnapshotState::capture(&session);
    let params = json!({"dry_run":true,"steps":[
        {"command":"project.rename","args":{"name":"Scratch"}}, {"command":"project.new"}, {"command":INSPECT_SHEET}
    ]});
    let err = execute_batch(&mut session, &params).unwrap_err();
    assert_eq!(err.details["failed_step"], 1);
    assert_eq!(err.details["steps"][0]["ok"], true);
    assert_eq!(err.details["steps"][1]["ok"], false);
    assert_eq!(err.details["steps"][2]["not_run"], true);
    before.assert_unchanged(&session);
    let live = Arc::new(Mutex::new(session));
    let preview = json!({"dry_run":true,"steps":[params["steps"][0]]});
    let err = execute_batch_inner(live.clone(), &preview, None, |_| {
        live.lock().unwrap().execute("project.rename", &json!({"name":"Human"})).unwrap();
    })
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::StaleRevision);
    assert_eq!(live.lock().unwrap().project().unwrap().name, "Human");
}

#[test]
fn cancellation_between_steps_and_at_publication_preserves_history() {
    for dry_run in [false, true] {
        for stop in [1, 3] {
            let session = with_history();
            let before = SnapshotState::capture(&session);
            let live = Arc::new(Mutex::new(session));
            let request = parse(&json!({"dry_run":dry_run, "steps":[
                {"command":"project.rename","args":{"name":"One"}},
                {"command":"project.rename","args":{"name":"Two"}},
                {"command":"project.rename","args":{"name":"Three"}}
            ]}))
            .unwrap();
            let flag = Arc::new(AtomicBool::new(false));
            let mut timings = BatchTimings::default();
            let err = run_parsed(live.clone(), &request, Some(&mut timings), flag.clone(), |i| {
                if i + 1 == stop {
                    flag.store(true, std::sync::atomic::Ordering::Release);
                }
            })
            .unwrap_err();
            assert_eq!(err.code, ErrorCode::Cancelled);
            assert_eq!(err.details["committed"], false);
            assert_eq!(err.details["stopped_at"], stop);
            assert_eq!(timings.steps.len(), stop);
            let steps = err.details["steps"].as_array().unwrap();
            assert_eq!(steps.len(), 3);
            for (i, step) in steps.iter().enumerate() {
                assert_eq!(step["index"], i);
                assert_eq!(step["ok"], i < stop);
                if i >= stop {
                    assert_eq!(step["not_run"], true);
                }
            }
            before.assert_unchanged(&live.lock().unwrap());
        }
    }
}

#[test]
fn refused_step_two_of_three_changes_nothing() {
    // 1. Off the allowlist (`project.new`), with pending redo preserved.
    let mut session = open_session();
    session.execute("project.rename", &json!({"name": "ToUndo"})).unwrap();
    session.execute("edit.undo", &json!({})).unwrap();
    let before = SnapshotState::capture(&session);
    assert_eq!(before.redo, 1);

    let err = execute_batch(
        &mut session,
        &json!({
            "steps": [
                {"command": "project.rename", "args": {"name": "ShouldRollBack"}},
                {"command": "project.new", "args": {}},
                {"command": PLACE_SYMBOL, "args": {"definition": "resistor", "x_nm": 0, "y_nm": 0}}
            ]
        }),
    )
    .unwrap_err();
    before.assert_unchanged(&session);
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(err.details["committed"], false);
    assert_eq!(err.details["failed_step"], 1);
    let steps = err.details["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[0]["ok"], true);
    assert_eq!(steps[1]["index"], 1);
    assert_eq!(steps[1]["command"], "project.new");
    assert_eq!(steps[1]["ok"], false);
    assert_eq!(steps[1]["error"]["code"], "unavailable");
    assert_eq!(steps[1]["error"]["details"]["reason"], "not_allowed_in_batch");
    assert_eq!(steps[2], json!({"index": 2, "command": PLACE_SYMBOL, "ok": false, "not_run": true}));

    // 2. Schema error at step 2 of 3.
    let err = execute_batch(
        &mut session,
        &json!({
            "steps": [
                {"command": "project.rename", "args": {"name": "ShouldRollBack"}},
                {"command": PLACE_SYMBOL, "args": {"definition": "resistor", "x_nm": "bad", "y_nm": 0}},
                {"command": INSPECT_SHEET}
            ]
        }),
    )
    .unwrap_err();
    before.assert_unchanged(&session);
    assert_eq!(err.code, ErrorCode::InvalidParams);
    assert_eq!(err.details["failed_step"], 1);
    assert_eq!(err.details["steps"][1]["error"]["code"], "invalid_params");
    assert_eq!(err.details["steps"][2]["not_run"], true);

    // 3. Out of scope at step 2 of 3 in a ReadOnly session.
    let mut ro = Session::with_scope(SessionScope::ReadOnly);
    ro.open_snapshot(session.snapshot().unwrap());
    let ro_before = SnapshotState::capture(&ro);
    let err = execute_batch(
        &mut ro,
        &json!({
            "steps": [
                {"command": INSPECT_SHEET},
                {"command": "project.rename", "args": {"name": "Denied"}},
                {"command": INSPECT_SHEET}
            ]
        }),
    )
    .unwrap_err();
    ro_before.assert_unchanged(&ro);
    assert_eq!(err.code, ErrorCode::OutOfScope);
    assert_eq!(err.details["failed_step"], 1);
    assert_eq!(err.details["steps"][0]["ok"], true);
    assert_eq!(err.details["steps"][1]["error"]["code"], "out_of_scope");
    assert_eq!(err.details["steps"][2]["not_run"], true);
}

#[test]
fn stale_expected_revision_runs_nothing() {
    let mut session = open_session();
    let before = SnapshotState::capture(&session);
    let mut timings = BatchTimings::default();

    let err = execute_batch_timed(
        &mut session,
        &json!({
            "expected_revision": before.revision + 99,
            "steps": [
                {"command": "project.rename", "args": {"name": "NeverRuns"}},
                {"command": INSPECT_SHEET}
            ]
        }),
        &mut timings,
    )
    .unwrap_err();

    before.assert_unchanged(&session);
    assert_eq!(err.code, ErrorCode::StaleRevision);
    assert_eq!(err.details["committed"], false);
    assert_eq!(err.details["current_revision"], before.revision);
    assert_eq!(err.details["steps"][0]["not_run"], true);
    assert_eq!(err.details["steps"][1]["not_run"], true);
    assert!(timings.steps.is_empty());
    assert_eq!(timings.steps_total, Duration::ZERO);
    assert_eq!(timings.commit, Duration::ZERO);
}

#[test]
fn step_stale_revision_after_earlier_edit_reports_live_revision() {
    let mut session = open_session();
    let before = SnapshotState::capture(&session);

    let err = execute_batch(
        &mut session,
        &json!({
            "expected_revision": before.revision,
            "steps": [
                {"command": "project.rename", "args": {"name": "ScratchName"}},
                {"command": PLACE_SYMBOL, "args": {"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": before.revision}},
                {"command": INSPECT_SHEET}
            ]
        }),
    )
    .unwrap_err();

    before.assert_unchanged(&session);
    assert_eq!(err.code, ErrorCode::StaleRevision);
    assert_eq!(err.details["committed"], false);
    assert_eq!(err.details["failed_step"], 1);
    assert_eq!(err.details["current_revision"], session.revision());
    let steps = err.details["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[0]["ok"], true);
    assert_eq!(steps[1]["index"], 1);
    assert_eq!(steps[1]["ok"], false);
    assert_eq!(steps[1]["error"]["code"], "stale_revision");
    assert_eq!(steps[1]["error"]["details"]["current_revision"], before.revision + 1);
    assert_eq!(steps[2]["not_run"], true);

    // If the live session also advanced concurrently, top-level current_revision reflects live.
    let live = Arc::new(Mutex::new(open_session()));
    let base_rev = live.lock().unwrap().revision();
    let live_for_hook = Arc::clone(&live);
    let err = execute_batch_inner(
        Arc::clone(&live),
        &json!({
            "expected_revision": base_rev,
            "steps": [
                {"command": "project.rename", "args": {"name": "ScratchName"}},
                {"command": PLACE_SYMBOL, "args": {"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": base_rev}},
                {"command": INSPECT_SHEET}
            ]
        }),
        None,
        move |step_index| {
            if step_index == 0 {
                let mut guard = live_for_hook.lock().unwrap();
                guard.execute("project.rename", &json!({"name": "HumanFirst"})).unwrap();
                guard.execute("project.rename", &json!({"name": "HumanSecond"})).unwrap();
            }
        },
    )
    .unwrap_err();

    let after = live.lock().unwrap();
    assert_eq!(after.revision(), base_rev + 2);
    assert_eq!(err.code, ErrorCode::StaleRevision);
    assert_eq!(err.details["committed"], false);
    assert_eq!(err.details["failed_step"], 1);
    assert_eq!(err.details["current_revision"], after.revision());
    assert_eq!(err.details["steps"][1]["error"]["details"]["current_revision"], base_rev + 1);
    assert_eq!(after.project().unwrap().name, "HumanSecond");
    assert_eq!(after.project().unwrap().symbols().len(), 0);
}

#[test]
fn human_edit_during_batch_gives_stale_revision_and_changes_nothing() {
    let live = Arc::new(Mutex::new(open_session()));
    let base_rev = live.lock().unwrap().revision();
    let live_for_hook = Arc::clone(&live);

    let err = execute_batch_inner(
        Arc::clone(&live),
        &json!({
            "expected_revision": base_rev,
            "steps": [
                {"command": "project.rename", "args": {"name": "BatchName"}},
                {"command": PLACE_SYMBOL, "args": {"definition": "resistor", "x_nm": 0, "y_nm": 0}}
            ]
        }),
        None,
        move |step_index| {
            if step_index == 0 {
                live_for_hook.lock().unwrap().execute("project.rename", &json!({"name": "HumanName"})).unwrap();
            }
        },
    )
    .unwrap_err();

    let after = live.lock().unwrap();
    assert_eq!(err.code, ErrorCode::StaleRevision);
    assert_eq!(err.details["committed"], false);
    assert_eq!(err.details["current_revision"], after.revision());
    assert_eq!(after.project().unwrap().name, "HumanName");
    assert_eq!(after.project().unwrap().symbols().len(), 0);
}

#[test]
fn human_edit_between_reads_invalidates_the_batch_without_adding_history() {
    let live = Arc::new(Mutex::new(open_session()));
    let mut human_edit = None;
    let params = json!({"steps": [{"command": INSPECT_SHEET}, {"command": INSPECT_SHEET}]});
    let err = execute_batch_inner(Arc::clone(&live), &params, None, |index| {
        if index == 0 {
            let mut session = live.lock().unwrap();
            session.execute("project.rename", &json!({"name": "HumanName"})).unwrap();
            human_edit = Some(SnapshotState::capture(&session));
        }
    })
    .unwrap_err();

    let after = live.lock().unwrap();
    assert_eq!(err.code, ErrorCode::StaleRevision);
    assert_eq!(err.details["committed"], false);
    assert_eq!(err.details["current_revision"], after.revision());
    assert_eq!(err.details["steps"][1]["ok"], true);
    human_edit.unwrap().assert_unchanged(&after);
}

#[test]
fn over_cap_257_steps_refused_before_any_step_runs() {
    let mut session = open_session();
    let before = SnapshotState::capture(&session);
    let mut timings = BatchTimings::default();
    let steps: Vec<Value> = (0..=MAX_BATCH_STEPS).map(|i| json!({"command": "project.rename", "args": {"name": format!("Step {i}")}})).collect();

    let err = execute_batch_timed(&mut session, &json!({"steps": steps}), &mut timings).unwrap_err();

    before.assert_unchanged(&session);
    assert_eq!(err.code, ErrorCode::CapExceeded);
    assert_eq!(err.details["limit"], MAX_BATCH_STEPS);
    assert_eq!(err.details["steps"], MAX_BATCH_STEPS + 1);
    assert_eq!(err.details["committed"], false);
    assert_eq!(timings.begin, Duration::ZERO);
    assert_eq!(timings.steps_total, Duration::ZERO);
    assert_eq!(timings.commit, Duration::ZERO);
    assert!(timings.steps.is_empty());
}

#[test]
fn reads_only_batch_adds_no_history() {
    let mut session = open_session();
    let before = SnapshotState::capture(&session);

    let outcome = execute_batch(&mut session, &json!({"steps": [{"command": INSPECT_SHEET}, {"command": INSPECT_SHEET}]})).unwrap();

    before.assert_unchanged(&session);
    assert!(!outcome.committed);
    assert_eq!(outcome.revision, before.revision);
    assert_eq!(outcome.steps.len(), 2);
    assert!(outcome.steps.iter().all(|step| step["ok"] == true && step["result"].is_object()));
}

#[test]
fn step_results_and_total_reply_are_bounded() {
    let mut session = open_session();
    // Place enough symbols so a single `schematic.inspect_sheet` reply exceeds MAX_STEP_RESULT_BYTES.
    for i in 0..12 {
        let rev = session.revision();
        session.execute(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": i * 2_540_000, "y_nm": 0, "expected_revision": rev})).unwrap();
    }
    let single_raw = session.execute(INSPECT_SHEET, &json!({})).unwrap();
    let raw_bytes = serde_json::to_vec(&single_raw).unwrap().len();
    assert!(raw_bytes > MAX_STEP_RESULT_BYTES, "fixture sheet inspect ({raw_bytes} B) should exceed {MAX_STEP_RESULT_BYTES}");

    let one = execute_batch(&mut session, &json!({"steps": [{"command": INSPECT_SHEET}]})).unwrap();
    assert_eq!(one.steps[0]["result"], json!({"truncated": true, "bytes": raw_bytes}));

    // Now test total reply cap across 256 steps whose individual results fit under 4 KiB
    // (~1.5 KiB each -> ~380 KiB total if unbudgeted, must stay <= MAX_BATCH_REPLY_BYTES).
    let mut small = open_session();
    for i in 0..3 {
        let rev = small.revision();
        small.execute(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": i * 2_540_000, "y_nm": 0, "expected_revision": rev})).unwrap();
    }
    let small_raw = serde_json::to_vec(&small.execute(INSPECT_SHEET, &json!({})).unwrap()).unwrap().len();
    assert!(small_raw <= MAX_STEP_RESULT_BYTES && small_raw * MAX_BATCH_STEPS > MAX_BATCH_REPLY_BYTES, "small_raw={small_raw}");

    let steps: Vec<Value> = (0..MAX_BATCH_STEPS).map(|_| json!({"command": INSPECT_SHEET})).collect();
    let outcome = execute_batch(&mut small, &json!({"steps": steps})).unwrap();
    let reply_bytes = serde_json::to_vec(&outcome.to_json()).unwrap().len();
    assert!(reply_bytes <= MAX_BATCH_REPLY_BYTES, "reply {reply_bytes} exceeded {MAX_BATCH_REPLY_BYTES}");
    assert!(outcome.steps[0]["result"].get("truncated").is_none(), "early step should keep full result");
    assert_eq!(outcome.steps[MAX_BATCH_STEPS - 1]["result"]["truncated"], true, "late step should truncate once reply budget fills");
}

#[test]
fn batch_commit_is_journaled_as_execute_batch_and_auto_fills_revision() {
    #[derive(Debug)]
    struct Recorder(Arc<Mutex<Vec<CommittedEdit>>>);
    impl EditObserver for Recorder {
        fn opened(&self, _: Arc<Project>) {}
        fn committed(&self, edit: CommittedEdit) {
            self.0.lock().unwrap().push(edit);
        }
    }

    let mut session = open_session();
    let seen = Arc::new(Mutex::new(Vec::new()));
    session.observe_edits(Some(Arc::new(Recorder(Arc::clone(&seen)))));

    let outcome = execute_batch(
        &mut session,
        &json!({
            "steps": [
                {"command": PLACE_SYMBOL, "args": {"definition": "resistor", "x_nm": 0, "y_nm": 0}},
                {"command": PLACE_SYMBOL, "args": {"definition": "resistor", "x_nm": 10_000_000, "y_nm": 0}}
            ]
        }),
    )
    .unwrap();

    assert!(outcome.committed);
    assert_eq!(session.project().unwrap().symbols().len(), 2);
    let recorded = seen.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].command, EXECUTE_BATCH);
    assert_eq!(recorded[0].params, json!({"steps": 2}));
}

#[test]
fn empty_and_malformed_requests_refuse_before_begin() {
    let mut session = open_session();
    let before = SnapshotState::capture(&session);
    for bad in [
        json!({"steps": []}),
        json!({"steps": [{"command": INSPECT_SHEET}], "extra": 1}),
        json!({"steps": [{"command": INSPECT_SHEET, "extra": 1}]}),
        json!({"steps": [{"command": ""}]}),
        json!({"steps": [{"command": "a".repeat(MAX_COMMAND_NAME_BYTES + 1)}]}),
        json!({"steps": [{"command": INSPECT_SHEET, "args": 7}]}),
        json!({"expected_revision": -1, "steps": [{"command": INSPECT_SHEET}]}),
    ] {
        let mut timings = BatchTimings::default();
        let err = execute_batch_timed(&mut session, &bad, &mut timings).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidParams, "{bad}");
        assert_eq!(timings.begin, Duration::ZERO, "{bad}");
        before.assert_unchanged(&session);
    }
}

#[test]
fn multi_edit_without_id_allocation_preserves_monotonic_revision() {
    let mut session = open_session();
    let before = SnapshotState::capture(&session);

    let outcome = execute_batch(
        &mut session,
        &json!({
            "expected_revision": before.revision,
            "steps": [
                {"command": "project.rename", "args": {"name": "First Rename"}},
                {"command": "project.rename", "args": {"name": "Second Rename"}}
            ]
        }),
    )
    .unwrap();

    assert!(outcome.committed);
    let step0_rev = outcome.steps[0]["result"]["revision"].as_u64().unwrap();
    let step1_rev = outcome.steps[1]["result"]["revision"].as_u64().unwrap();
    assert_eq!(step0_rev, before.revision + 1);
    assert_eq!(step1_rev, before.revision + 2);
    assert_eq!(outcome.revision, step1_rev);
    assert_eq!(session.revision(), step1_rev);
    assert_eq!(session.undo.len(), before.undo + 1);

    let after = session.execute("project.rename", &json!({"name": "Live After"})).unwrap();
    let after_rev = after["revision"].as_u64().unwrap();
    assert_eq!(after_rev, outcome.revision + 1);

    // Undo once reverts the live edit; a second Undo reverts both batch renames together.
    session.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().name, "Second Rename");
    session.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().name, "Initial");
    session.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().name, "Second Rename");
}

#[test]
fn truncate_json_str_bounds_escaped_and_multibyte_strings() {
    let controls: String = (0u8..=0x1f).map(char::from).chain(['"', '\\', '\x7f']).collect();
    let repeated_controls = controls.repeat(40);
    let multibyte = "é€😀".repeat(80);
    let ascii = "a".repeat(600);

    for sample in [ascii.as_str(), repeated_controls.as_str(), multibyte.as_str()] {
        assert!(truncate_json_str(sample, 0).is_empty());
        assert!(truncate_json_str(sample, 1).is_empty());
        for cap in [2, 3, 7, 8, 16, 64, MAX_COMMAND_NAME_BYTES, MAX_ERROR_MESSAGE_BYTES] {
            let truncated = truncate_json_str(sample, cap);
            let encoded = json_byte_len(&Value::String(truncated));
            assert!(encoded <= cap, "encoded {encoded} > cap {cap}");
        }
    }
}

#[test]
fn batch_failure_replies_stay_within_reply_byte_cap() {
    let mut session = open_session();
    let before = SnapshotState::capture(&session);

    // 1. Oversized unknown top-level key (> 262 KiB).
    let huge_top_key = "k".repeat(MAX_BATCH_REPLY_BYTES + 1024);
    let mut top_req = serde_json::Map::new();
    top_req.insert("steps".into(), json!([{"command": INSPECT_SHEET}]));
    top_req.insert(huge_top_key, json!(1));
    let err = execute_batch(&mut session, &Value::Object(top_req)).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidParams);
    let top_bytes = json_byte_len(&err.to_json());
    assert!(top_bytes <= MAX_BATCH_REPLY_BYTES, "top-level unknown key reply {top_bytes} > {MAX_BATCH_REPLY_BYTES}");
    before.assert_unchanged(&session);

    // 2. Oversized unknown step field with control characters that expand 6x in JSON.
    let huge_step_key = "\u{0001}".repeat(MAX_BATCH_REPLY_BYTES / 2);
    let mut step_obj = serde_json::Map::new();
    step_obj.insert("command".into(), json!(INSPECT_SHEET));
    step_obj.insert(huge_step_key, json!(1));
    let err = execute_batch(&mut session, &json!({"steps": [Value::Object(step_obj)]})).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidParams);
    let step_key_bytes = json_byte_len(&err.to_json());
    assert!(step_key_bytes <= MAX_BATCH_REPLY_BYTES, "step unknown key reply {step_key_bytes} > {MAX_BATCH_REPLY_BYTES}");
    before.assert_unchanged(&session);

    // 3. 256-step batch whose first 255 steps exhaust the reply budget before step 255 fails
    // with a long JSON-escaped error message.
    let mut small = open_session();
    for i in 0..3 {
        let rev = small.revision();
        small.execute(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": i * 2_540_000, "y_nm": 0, "expected_revision": rev})).unwrap();
    }
    let small_before = SnapshotState::capture(&small);
    let mut escaped_args = serde_json::Map::new();
    escaped_args.insert("name".into(), json!("NeverApplied"));
    escaped_args.insert("\u{0001}".repeat(5000), json!(1));
    let mut steps: Vec<Value> = (0..MAX_BATCH_STEPS - 1).map(|_| json!({"command": INSPECT_SHEET})).collect();
    steps.push(json!({"command": "project.rename", "args": Value::Object(escaped_args)}));

    let err = execute_batch(&mut small, &json!({"steps": steps})).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidParams);
    assert_eq!(err.details["committed"], false);
    assert_eq!(err.details["failed_step"], MAX_BATCH_STEPS - 1);
    let reply_steps = err.details["steps"].as_array().unwrap();
    assert_eq!(reply_steps.len(), MAX_BATCH_STEPS);
    assert!(
        reply_steps[..MAX_BATCH_STEPS - 1].iter().any(|step| step["result"]["truncated"] == true),
        "prior steps should fill the reply budget before the final step fails"
    );
    let step_err_bytes = json_byte_len(&reply_steps[MAX_BATCH_STEPS - 1]["error"]);
    assert!(step_err_bytes <= MAX_STEP_RESULT_BYTES, "step error {step_err_bytes} > {MAX_STEP_RESULT_BYTES}");
    let failure_bytes = json_byte_len(&err.to_json());
    assert!(failure_bytes <= MAX_BATCH_REPLY_BYTES, "failure reply {failure_bytes} > {MAX_BATCH_REPLY_BYTES}");
    small_before.assert_unchanged(&small);

    // 4. Direct tight-budget check on `bound_step_error` with worst-case error code and 6x-escaped message.
    let escaped_msg = "\u{0001}".repeat(2000);
    let big_details = json!({"payload": "x".repeat(5000)});
    for cap in [100, 112, 128, 160, 256, MAX_STEP_RESULT_BYTES] {
        let bounded = bound_step_error(ErrorCode::ConnectionFailed, &escaped_msg, &big_details, cap);
        let bytes = json_byte_len(&bounded);
        assert!(bytes <= cap, "bound_step_error exceeded cap {cap}: {bytes} bytes");
    }
}

#[test]
fn annotate_apply_is_excluded_from_batches_and_preserves_live_tokens() {
    for cmd in BATCH_COMMANDS {
        assert!(super::super::COMMANDS.contains(cmd), "`{cmd}` must remain inside the plugin-host allowlist");
    }
    assert!(!BATCH_COMMANDS.contains(&crate::annotation::APPLY));

    let mut session = open_session();
    let rev = session.revision();
    session.execute(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
    let live_preview = session.execute(crate::annotation::PREVIEW, &json!({})).unwrap();
    let live_token = live_preview["token"].clone();
    assert!(live_token.is_string());
    let before = SnapshotState::capture(&session);

    // Step 1 (`annotate.apply`) is refused as not allowed in a batch, rolling back step 0
    // and marking step 2 `not_run` without touching the live session or its review token.
    let err = execute_batch(
        &mut session,
        &json!({
            "steps": [
                {"command": "project.rename", "args": {"name": "RolledBack"}},
                {"command": crate::annotation::APPLY, "args": {"token": live_token}},
                {"command": INSPECT_SHEET}
            ]
        }),
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(err.details["committed"], false);
    assert_eq!(err.details["failed_step"], 1);
    assert_eq!(err.details["steps"][0]["ok"], true);
    assert_eq!(err.details["steps"][1]["ok"], false);
    assert_eq!(err.details["steps"][1]["error"]["code"], "unavailable");
    assert_eq!(err.details["steps"][1]["error"]["details"]["reason"], "not_allowed_in_batch");
    assert_eq!(err.details["steps"][2]["not_run"], true);
    before.assert_unchanged(&session);

    // The live session's own annotation token remains intact and usable through ordinary execute.
    session.execute(crate::annotation::APPLY, &json!({"token": live_token})).unwrap();
}

/// Verify that `steps_total` equals the sum of captured per-step durations across batch-specific
/// denials (first-step and after an earlier step) and successes, while preflight rejections stay zero.
#[test]
fn timed_batch_denials_sum_step_durations_and_preflight_stays_zero() {
    let sum_steps = |timings: &BatchTimings| timings.steps.iter().fold(Duration::ZERO, |acc, step| acc.saturating_add(step.duration));

    let mut session = open_session();
    let before = SnapshotState::capture(&session);

    // 1. Timed first-step batch-specific denial (`project.new` and `annotate.apply`).
    for denied in ["project.new", crate::annotation::APPLY] {
        let mut timings = BatchTimings::default();
        let req = json!({"steps": [{"command": denied, "args": {}}, {"command": INSPECT_SHEET}]});
        let err = execute_batch_timed(&mut session, &req, &mut timings).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unavailable, "{denied}");
        assert_eq!(err.details["failed_step"], 0, "{denied}");
        assert_eq!(timings.steps.len(), 1, "{denied}");
        assert_eq!(timings.steps[0].index, 0, "{denied}");
        assert_eq!(timings.steps[0].command, denied, "{denied}");
        assert!(!timings.steps[0].ok, "{denied}");
        assert_eq!(timings.steps_total, timings.steps[0].duration, "{denied}");
        assert_eq!(timings.steps_total, sum_steps(&timings), "{denied}");
        assert_eq!(timings.commit, Duration::ZERO, "{denied}");
        before.assert_unchanged(&session);
    }

    // 2. Timed success followed by batch-specific denial.
    for denied in ["project.new", crate::annotation::APPLY] {
        let mut timings = BatchTimings::default();
        let err = execute_batch_timed(
            &mut session,
            &json!({
                "steps": [
                    {"command": "project.rename", "args": {"name": "RolledBack"}},
                    {"command": denied, "args": {}},
                    {"command": INSPECT_SHEET}
                ]
            }),
            &mut timings,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::Unavailable, "{denied}");
        assert_eq!(err.details["failed_step"], 1, "{denied}");
        assert_eq!(timings.steps.len(), 2, "{denied}");
        assert!(timings.steps[0].ok, "{denied}");
        assert!(!timings.steps[1].ok, "{denied}");
        assert_eq!(timings.steps[1].command, denied, "{denied}");
        assert_eq!(timings.steps_total, sum_steps(&timings), "{denied}");
        assert!(timings.steps_total > Duration::ZERO, "{denied}");
        assert_eq!(timings.commit, Duration::ZERO, "{denied}");
        before.assert_unchanged(&session);
    }

    // 3. Timed success aggregates the exact same step durations.
    let mut timings = BatchTimings::default();
    let outcome = execute_batch_timed(
        &mut session,
        &json!({
            "steps": [
                {"command": "project.rename", "args": {"name": "TimedOk"}},
                {"command": PLACE_SYMBOL, "args": {"definition": "resistor", "x_nm": 0, "y_nm": 0}}
            ]
        }),
        &mut timings,
    )
    .unwrap();
    assert!(outcome.committed);
    assert_eq!(timings.steps.len(), 2);
    assert!(timings.steps.iter().all(|step| step.ok));
    assert_eq!(timings.steps_total, sum_steps(&timings));
    assert!(timings.steps_total > Duration::ZERO);
    assert!(timings.begin > Duration::ZERO);
    assert!(timings.commit > Duration::ZERO);

    // 4. Preflight rejection resets and retains zeroed timings, even when reusing a populated struct.
    let err = execute_batch_timed(&mut session, &json!({"steps": []}), &mut timings).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidParams);
    assert_eq!(timings, BatchTimings::default());
}

/// Preview and apply return the same steps and counts, and apply adds one Undo step. Repeating the
/// batch returns both steps with nothing changed and leaves revision and history alone. A step that
/// names an unsuitable object rolls back the step before it.
#[test]
fn property_edits_batch_into_one_undo_and_preview_by_kind() {
    use crate::board::track::tests::{copper_layers, route, routed_fixture, view};
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let point = |x_nm| crate::schematic::Point { x_nm, y_nm: 30_000_000 };
    route(&mut session, layer, &[point(0), point(2_000_000), point(4_000_000)]).unwrap();
    let at = crate::schematic::Point { x_nm: 0, y_nm: 40_000_000 };
    session.execute(crate::ADD_VIA, &json!({"at":at,"expected_revision":session.revision()})).unwrap();
    let tracks: Vec<_> = view(&session).tracks().iter().map(|track| track.id).collect();
    let via = view(&session).vias()[0].id;
    let step = |ids: Value, property: &str, value: Value| json!({"command":SET_PROPERTY,"args":{"ids":ids,"property":property,"value":value}});
    let before = SnapshotState::capture(&session);
    let mut params = json!({"dry_run":true,"steps":[
        step(json!(tracks), "width_nm", json!(400_000)),
        step(json!([via, tracks[0]]), "locked", json!(true)),
    ]});

    let preview = execute_batch(&mut session, &params).unwrap();
    before.assert_unchanged(&session);
    let changes = preview.changes.unwrap();
    assert_eq!(changes["track"], json!({"created":0,"changed":2,"deleted":0}));
    assert_eq!(changes["via"], json!({"created":0,"changed":1,"deleted":0}));

    // A batch preview applies both steps to scratch, then discards it. Neither step is itself a dry run.
    let board = view(&session).target.board;
    let widths: Vec<_> = view(&session).tracks().iter().map(|t| json!({"id":t.id,"old":t.width_nm,"new":400_000})).collect();
    let locks = json!([{"id":via,"old":false,"new":true},{"id":tracks[0],"old":false,"new":true}]);
    assert_eq!(preview.steps[0]["result"]["set_property"], json!({"board":board,"property":"width_nm","changes":widths,"dry_run":false}));
    assert_eq!(preview.steps[1]["result"]["set_property"], json!({"board":board,"property":"locked","changes":locks,"dry_run":false}));
    for step in &preview.steps {
        assert_eq!(step["result"]["property_edit"], json!({"matched":2,"changed":2,"already_ok":0,"refused":0}));
    }

    params["dry_run"] = json!(false);
    let outcome = execute_batch(&mut session, &params).unwrap();
    assert!(outcome.committed);
    assert_eq!(outcome.steps, preview.steps);
    assert_eq!(session.undo.len(), before.undo + 1);
    assert!(view(&session).tracks().iter().all(|track| track.width_nm == 400_000));
    assert!(view(&session).vias()[0].locked);
    let applied = SnapshotState::capture(&session);
    let repeated = execute_batch(&mut session, &params).unwrap();
    assert!(!repeated.committed);
    assert_eq!(repeated.steps.len(), 2);
    for (index, step) in repeated.steps.iter().enumerate() {
        assert_eq!(step["index"], index);
        assert_eq!(step["result"]["property_edit"], json!({"matched":2,"changed":0,"already_ok":2,"refused":0}));
    }
    applied.assert_unchanged(&session);
    session.execute("edit.undo", &json!({})).unwrap();
    assert_same_content(&before.project, &session.snapshot().unwrap());

    // The second step names a via, which has no width, so the first step is rolled back too.
    let before = SnapshotState::capture(&session);
    let failing = json!({"steps":[step(json!(tracks), "width_nm", json!(400_000)), step(json!([via]), "width_nm", json!(400_000))]});
    assert!(execute_batch(&mut session, &failing).is_err());
    before.assert_unchanged(&session);
}

/// In both preview and apply, a step above its `max_objects` rolls back the whole batch. The failure
/// keeps the earlier step's counts, gives the refused selection's counts and marks later steps unrun.
#[test]
fn property_cap_rolls_back_earlier_steps_and_reports_the_failing_selection() {
    use crate::board::track::tests::{copper_layers, route, routed_fixture, view};
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let point = |x_nm| crate::schematic::Point { x_nm, y_nm: 30_000_000 };
    route(&mut session, layer, &[point(0), point(2_000_000), point(4_000_000)]).unwrap();
    let ids: Vec<_> = view(&session).tracks().iter().map(|track| track.id).collect();
    let before = SnapshotState::capture(&session);
    for dry_run in [true, false] {
        let params = json!({"dry_run":dry_run,"expected_revision":before.revision,"steps":[
            {"command":SET_PROPERTY,"args":{"ids":[ids[0]],"property":"locked","value":true}},
            {"command":SET_PROPERTY,"args":{"ids":ids,"property":"locked","value":true,"max_objects":1}},
            {"command":"project.rename","args":{"name":"Not run"}}
        ]});
        let failure = execute_batch(&mut session, &params).unwrap_err();
        assert_eq!(failure.code, ErrorCode::CapExceeded);
        assert_eq!(failure.details["failed_step"], 1);
        assert_eq!(failure.details["committed"], false);
        let steps = &failure.details["steps"];
        assert_eq!(steps[0]["result"]["property_edit"]["changed"], 1);
        assert_eq!(steps[1]["command"], SET_PROPERTY);
        assert_eq!(steps[1]["error"]["code"], "cap_exceeded");
        assert_eq!(steps[1]["error"]["details"], json!({"matched":2,"changed":0,"already_ok":0,"refused":2,"max_objects":1}));
        assert_eq!(steps[2]["not_run"], true);
        before.assert_unchanged(&session);
    }
}

#[test]
fn oversized_property_preview_keeps_counts_in_the_step_truncation_marker() {
    use crate::board::track::tests::{copper_layers, route, routed_fixture, view};
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let points: Vec<_> = (0..=64).map(|i| crate::schematic::Point { x_nm: i * 1_000_000, y_nm: 30_000_000 }).collect();
    route(&mut session, layer, &points).unwrap();
    let tracks: Vec<_> = view(&session).tracks().iter().map(|track| track.id).collect();
    let before = SnapshotState::capture(&session);
    let args = json!({"ids":tracks,"property":"locked","value":true,"dry_run":true,"expected_revision":before.revision});
    let bytes = json_byte_len(&session.execute(SET_PROPERTY, &args).unwrap());
    assert!(bytes > MAX_STEP_RESULT_BYTES);
    let outcome = execute_batch(&mut session, &json!({"steps":[{"command":SET_PROPERTY,"args":args}]})).unwrap();
    assert!(!outcome.committed);
    let counts = json!({"matched":64,"changed":64,"already_ok":0,"refused":0});
    assert_eq!(outcome.steps[0]["result"], json!({"truncated":true,"bytes":bytes,"property_edit":counts}));
    assert!(json_byte_len(&outcome.steps[0]["result"]) <= MAX_STEP_RESULT_BYTES);
    before.assert_unchanged(&session);
}

#[test]
fn query_property_edits_in_batch_see_scratch_state_and_roll_back_on_refusal() {
    use crate::board::track::tests::{copper_layers, route, routed_fixture, view};
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let point = |x_nm| crate::schematic::Point { x_nm, y_nm: 30_000_000 };
    route(&mut session, layer, &[point(0), point(2_000_000), point(4_000_000)]).unwrap();
    let at = crate::schematic::Point { x_nm: 0, y_nm: 40_000_000 };
    session.execute(crate::ADD_VIA, &json!({"at":at,"expected_revision":session.revision()})).unwrap();
    let before = SnapshotState::capture(&session);

    // Step 1 widens all tracks via query; step 2 locks tracks and vias via query; step 3 repeats
    // step 1 against the scratch state and sees already_ok == 2, changed == 0.
    let mut params = json!({
        "dry_run": true,
        "expected_revision": before.revision,
        "steps": [
            {"command": SET_PROPERTY, "args": {"query": "kind = \"track\"", "property": "width_nm", "value": 400_000}},
            {"command": SET_PROPERTY, "args": {"query": "kind = \"track\" or kind = \"via\"", "property": "locked", "value": true}},
            {"command": SET_PROPERTY, "args": {"query": "kind = \"track\"", "property": "width_nm", "value": 400_000}}
        ]
    });
    let preview = execute_batch(&mut session, &params).unwrap();
    before.assert_unchanged(&session);
    assert_eq!(preview.steps[0]["result"]["property_edit"], json!({"matched":2,"changed":2,"already_ok":0,"refused":0}));
    assert_eq!(preview.steps[1]["result"]["property_edit"], json!({"matched":3,"changed":3,"already_ok":0,"refused":0}));
    assert_eq!(preview.steps[2]["result"]["property_edit"], json!({"matched":2,"changed":0,"already_ok":2,"refused":0}));

    params["dry_run"] = json!(false);
    let applied = execute_batch(&mut session, &params).unwrap();
    assert!(applied.committed);
    assert_eq!(applied.steps, preview.steps);
    assert_eq!(session.undo.len(), before.undo + 1);
    assert!(view(&session).tracks().iter().all(|t| t.width_nm == 400_000 && t.locked));
    assert!(view(&session).vias()[0].locked);
    session.execute("edit.undo", &json!({})).unwrap();
    assert_same_content(&before.project, &session.snapshot().unwrap());

    // Step 2 matches a via for width_nm -> refused and rolls back step 1, leaving step 3 not_run.
    let before = SnapshotState::capture(&session);
    let failing = json!({
        "expected_revision": before.revision,
        "steps": [
            {"command": SET_PROPERTY, "args": {"query": "kind = \"track\"", "property": "width_nm", "value": 400_000}},
            {"command": SET_PROPERTY, "args": {"query": "true", "property": "width_nm", "value": 400_000}},
            {"command": "project.rename", "args": {"name": "Not run"}}
        ]
    });
    let err = execute_batch(&mut session, &failing).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidParams);
    assert_eq!(err.details["failed_step"], 1);
    assert_eq!(err.details["steps"][2]["not_run"], true);
    before.assert_unchanged(&session);
}
