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
    assert_eq!(outcome.revision, before.revision + 1);
    assert_eq!(outcome.steps.len(), 2);
    assert_eq!(outcome.steps[0]["index"], 0);
    assert_eq!(outcome.steps[0]["command"], "project.rename");
    assert_eq!(outcome.steps[0]["ok"], true);
    assert_eq!(outcome.steps[1]["index"], 1);
    assert_eq!(outcome.steps[1]["command"], PLACE_SYMBOL);
    assert_eq!(outcome.steps[1]["ok"], true);

    assert_eq!(session.revision(), before.revision + 1);
    assert_eq!(session.undo.len(), before.undo + 1);
    assert_eq!(session.redo.len(), 0);
    let after_project = session.snapshot().unwrap();
    assert_eq!(after_project.name, "Batch Board");
    assert_eq!(after_project.symbols().len(), 1);

    // Round-trip through the native codec.
    let documents = persistence::encode_documents(after_project.clone()).unwrap();
    let decoded = persistence::decode_documents(&documents).unwrap();
    assert!(decoded.same_document(&after_project));
    assert_same_content(&decoded, &after_project);
    assert_eq!(persistence::encode_documents(decoded).unwrap(), documents);

    // One Undo step reverts both edits.
    session.execute("edit.undo", &json!({})).unwrap();
    assert_same_content(&session.snapshot().unwrap(), &before_project);
    assert_eq!(session.undo.len(), before.undo);
    assert_eq!(session.redo.len(), 1);

    // One Redo step restores both edits.
    session.execute("edit.redo", &json!({})).unwrap();
    assert_same_content(&session.snapshot().unwrap(), &after_project);
    assert_eq!(session.undo.len(), before.undo + 1);
    assert_eq!(session.redo.len(), 0);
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
