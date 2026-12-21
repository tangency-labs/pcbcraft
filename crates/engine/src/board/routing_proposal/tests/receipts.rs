//! Done tests for routing receipts: a job longer than the request wait returns `pending` with a
//! receipt, a later ask returns `done` once, and stale work is never published.

use std::sync::Arc;

use serde_json::json;

use super::{BoardFixture, build_five_track_proposal, build_routing_fixture, example_run, routing_fixture};
use crate::{
    ADD_DRAWING, CommandError,
    board::{
        routing_proposal::{
            MAX_LIVE_ROUTING_RECEIPTS, RoutingAsk, RoutingJob, RoutingJobOutcome, RoutingJobs, RoutingProposal, RoutingReceipt, UnresolvedConnection,
            UnresolvedReason,
        },
        track::{DEFAULT_WIDTH_NM, Track},
    },
    fresh_id,
};

/// Capture a finished-run review of the fixture's five-track, two-via route.
fn five_track_job(fixture: &BoardFixture) -> RoutingJob {
    let target = fixture.session.project().unwrap().board_target().unwrap();
    // 0.2 mm clearance, consistent with IPC-2221B Table 6-1 low-voltage spacing, as in the proposal tests.
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    fixture.session.routing_job(build_five_track_proposal(fixture, &query), example_run(RoutingJobOutcome::Finished)).unwrap()
}

/// Add an unrelated open outline segment, so every earlier capture is stale.
fn edit_board(fixture: &mut BoardFixture) {
    fixture
        .session
        .apply(
            ADD_DRAWING,
            &json!({
                "board": fixture.board,
                "layer": fixture.outline,
                "points": [{"x_nm": 0, "y_nm": 10_000_000}, {"x_nm": 5_000_000, "y_nm": 10_000_000}],
                "closed": false,
                "expected_revision": fixture.session.revision(),
            }),
        )
        .unwrap();
}

/// Done test: a job longer than the request wait returns 'pending' with a receipt; a later ask
/// returns 'done'. The report equals the synchronous review and is handed out exactly once.
#[test]
fn long_routing_job_returns_pending_receipt_then_done_once() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let proposal = build_five_track_proposal(&fixture, &query);
    let run = example_run(RoutingJobOutcome::Finished);
    let expected = json!(fixture.session.routing_job_report(proposal.clone(), run.clone()).unwrap());
    let before = fixture.session.snapshot().unwrap();
    let revision = fixture.session.revision();

    let job = fixture.session.routing_job(proposal, run).unwrap();
    assert_eq!((job.progress().completed, job.progress().total), (0, 4));
    let mut jobs = RoutingJobs::default();
    // The request waits for one phase; the review needs four.
    let first = jobs.submit(&fixture.session, job, 1).unwrap();
    assert_eq!(first.state(), "pending");
    let RoutingAsk::Pending { receipt, progress } = first else { panic!("checked as pending") };
    assert_eq!(progress.completed, 1);
    assert_eq!(jobs.live_receipts(), 1);
    assert_eq!(jobs.progress(receipt), Some(progress));
    assert_eq!(receipt.to_string().parse::<RoutingReceipt>().unwrap(), receipt);
    assert_eq!(json!(receipt), json!(receipt.to_string()));

    let mut last = progress.completed;
    let report = loop {
        match jobs.ask(&fixture.session, receipt, 1).unwrap() {
            RoutingAsk::Pending { receipt: same, progress } => {
                assert_eq!(same, receipt);
                assert!(progress.completed > last && progress.completed < progress.total, "{progress:?}");
                last = progress.completed;
            }
            RoutingAsk::Done(report) => break report,
        }
    };
    assert_eq!(last, 3);
    assert_eq!(json!(report), expected);
    assert!(report.drc().unwrap().introduces_no_new_findings());
    assert_eq!(jobs.live_receipts(), 0);
    assert_eq!(jobs.progress(receipt), None);
    let collected = CommandError::Unavailable(format!("routing receipt {receipt} was already collected"));
    assert_eq!(jobs.ask(&fixture.session, receipt, 1).unwrap_err(), collected);
    assert_eq!(jobs.ask(&fixture.session, receipt, 8).unwrap_err(), collected);
    assert!(!jobs.cancel(receipt));

    // Requesting and asking were read-only; only the collected report's live handle applies.
    assert_eq!(fixture.session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &fixture.session.snapshot().unwrap()));
    assert_eq!(report.apply(&mut fixture.session).unwrap(), revision + 1);
    assert_eq!(fixture.session.project().unwrap().board.tracks.len(), 5);
    assert_eq!(fixture.session.project().unwrap().board.vias.len(), 2);
    fixture.session.apply("edit.undo", &json!({})).unwrap();
    assert!(fixture.session.project().unwrap().board.tracks.is_empty());
    assert!(fixture.session.project().unwrap().board.vias.is_empty());
}

/// Both exact and excess phase budgets finish the review without occupying a live slot.
#[test]
fn job_within_the_wait_returns_done_without_a_receipt() {
    let fixture = routing_fixture();
    let mut jobs = RoutingJobs::default();
    for wait in [4, usize::MAX] {
        let answer = jobs.submit(&fixture.session, five_track_job(&fixture), wait).unwrap();
        assert_eq!(answer.state(), "done");
        let RoutingAsk::Done(report) = answer else { panic!("checked as done") };
        assert!(report.drc().unwrap().introduces_no_new_findings());
        assert_eq!(jobs.live_receipts(), 0);
    }
}

/// Zero-budget asks preserve progress until a later ask funds the four review phases.
#[test]
fn zero_wait_keeps_the_job_pending_without_progress() {
    let fixture = routing_fixture();
    let mut jobs = RoutingJobs::default();
    let RoutingAsk::Pending { receipt, progress } = jobs.submit(&fixture.session, five_track_job(&fixture), 0).unwrap() else {
        panic!("a zero wait must return a receipt");
    };
    assert_eq!(progress.completed, 0);
    for _ in 0..3 {
        let RoutingAsk::Pending { progress: again, .. } = jobs.ask(&fixture.session, receipt, 0).unwrap() else {
            panic!("a zero wait must not finish the job");
        };
        assert_eq!(again, progress);
    }
    assert_eq!(jobs.ask(&fixture.session, receipt, 4).unwrap().state(), "done");
}

/// Incomplete, canceled and failed runs assemble in one phase without DRC or permission to apply.
#[test]
fn diagnostic_outcomes_skip_checks_and_finish_in_one_phase() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let before = fixture.session.snapshot().unwrap();
    let revision = fixture.session.revision();
    let unresolved = UnresolvedConnection { net: "signal".into(), from: "R1.1".into(), to: "R2.1".into(), reason: UnresolvedReason::BudgetExhausted };
    for outcome in [RoutingJobOutcome::Incomplete(vec![unresolved]), RoutingJobOutcome::Canceled, RoutingJobOutcome::Failed("no path".into())] {
        let job = fixture.session.routing_job(build_five_track_proposal(&fixture, &query), example_run(outcome)).unwrap();
        assert_eq!((job.progress().completed, job.progress().total), (0, 1));
        let mut jobs = RoutingJobs::default();
        let RoutingAsk::Pending { receipt, .. } = jobs.submit(&fixture.session, job, 0).unwrap() else {
            panic!("a zero wait must return a receipt");
        };
        let RoutingAsk::Done(report) = jobs.ask(&fixture.session, receipt, 1).unwrap() else {
            panic!("one phase must finish a diagnostic review");
        };
        assert!(report.drc().is_none());
        assert!(json!(report)["within_reference"].is_null());
        assert!(matches!(report.apply(&mut fixture.session), Err(CommandError::Unavailable(_))));
        assert_eq!(fixture.session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &fixture.session.snapshot().unwrap()));
    }
}

/// Edits, undo and redo after capture drop the job unpublished, with no silent rebase.
#[test]
fn stale_receipts_are_dropped_unpublished_and_keep_answering_stale() {
    let mut fixture = routing_fixture();
    let mut jobs = RoutingJobs::default();
    let RoutingAsk::Pending { receipt, .. } = jobs.submit(&fixture.session, five_track_job(&fixture), 2).unwrap() else {
        panic!("two phases must not finish the review");
    };
    let late = five_track_job(&fixture);
    edit_board(&mut fixture);
    let stale = CommandError::StaleRevision { current: fixture.session.revision() };
    assert_eq!(jobs.ask(&fixture.session, receipt, 4).unwrap_err(), stale);
    assert_eq!(jobs.live_receipts(), 0);
    assert_eq!(jobs.ask(&fixture.session, receipt, 4).unwrap_err(), stale);
    assert_eq!(jobs.submit(&fixture.session, late, 4).unwrap_err(), stale);
    assert_eq!(jobs.live_receipts(), 0);

    fixture.session.apply("edit.undo", &json!({})).unwrap();
    let RoutingAsk::Pending { receipt, .. } = jobs.submit(&fixture.session, five_track_job(&fixture), 0).unwrap() else {
        panic!("a zero wait must return a receipt");
    };
    fixture.session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(jobs.ask(&fixture.session, receipt, 4).unwrap_err(), CommandError::StaleRevision { current: fixture.session.revision() });
    assert!(fixture.session.project().unwrap().board.tracks.is_empty());
    assert!(fixture.session.project().unwrap().board.vias.is_empty());
}

/// A full store refuses new work without eviction; collection and cancellation each free a slot.
#[test]
fn live_receipts_are_bounded_and_never_evicted() {
    let fixture = routing_fixture();
    let mut jobs = RoutingJobs::default();
    let mut receipts = Vec::new();
    for _ in 0..MAX_LIVE_ROUTING_RECEIPTS {
        let RoutingAsk::Pending { receipt, .. } = jobs.submit(&fixture.session, five_track_job(&fixture), 1).unwrap() else {
            panic!("one phase must not finish the review");
        };
        receipts.push(receipt);
    }
    let distinct: std::collections::BTreeSet<_> = receipts.iter().collect();
    assert_eq!(distinct.len(), MAX_LIVE_ROUTING_RECEIPTS);
    let refused = jobs.submit(&fixture.session, five_track_job(&fixture), 1).unwrap_err();
    assert!(matches!(&refused, CommandError::CapExceeded(message) if message.contains("routing receipt capacity")), "{refused:?}");
    assert_eq!(jobs.live_receipts(), MAX_LIVE_ROUTING_RECEIPTS);
    for &receipt in &receipts {
        assert_eq!(jobs.progress(receipt).unwrap().completed, 1);
    }

    // Collecting one and canceling another each free one slot.
    assert_eq!(jobs.ask(&fixture.session, receipts[0], 4).unwrap().state(), "done");
    assert!(jobs.cancel(receipts[1]));
    assert!(!jobs.cancel(receipts[1]));
    assert!(matches!(jobs.ask(&fixture.session, receipts[1], 1), Err(CommandError::NotFound(_))));
    for _ in 0..2 {
        assert_eq!(jobs.submit(&fixture.session, five_track_job(&fixture), 1).unwrap().state(), "pending");
    }
    assert_eq!(jobs.live_receipts(), MAX_LIVE_ROUTING_RECEIPTS);
}

/// Another session can fill the store and retire its own stale jobs but cannot advance or discard ours.
#[test]
fn shared_store_preserves_other_sessions_pending_reviews() {
    let first = routing_fixture();
    let mut second = routing_fixture();
    let mut jobs = RoutingJobs::default();
    let RoutingAsk::Pending { receipt, progress } = jobs.submit(&first.session, five_track_job(&first), 1).unwrap() else {
        panic!("one phase must not finish the review");
    };
    assert!(matches!(jobs.ask(&second.session, receipt, 4), Err(CommandError::NotFound(_))));
    assert_eq!(jobs.progress(receipt), Some(progress));

    for _ in 1..MAX_LIVE_ROUTING_RECEIPTS {
        assert_eq!(jobs.submit(&second.session, five_track_job(&second), 0).unwrap().state(), "pending");
    }
    assert!(matches!(jobs.submit(&second.session, five_track_job(&second), 0), Err(CommandError::CapExceeded(_))));
    assert_eq!(jobs.progress(receipt), Some(progress));

    // Only the second session's jobs became stale. Reclaim their slots, not the first's.
    edit_board(&mut second);
    assert_eq!(jobs.submit(&second.session, five_track_job(&second), 0).unwrap().state(), "pending");
    assert_eq!(jobs.live_receipts(), 2);
    assert_eq!(jobs.ask(&first.session, receipt, 3).unwrap().state(), "done");
    assert_eq!(jobs.live_receipts(), 1);
}

/// Closed collected and stale receipts return NotFound to other sessions while preserving owner replies.
#[test]
fn closed_receipts_stay_isolated_across_sessions() {
    let mut first = routing_fixture();
    let mut second = routing_fixture();
    let mut jobs = RoutingJobs::default();

    // Collected receipt: owner sees already collected; another session sees NotFound.
    let RoutingAsk::Pending { receipt: collected, .. } = jobs.submit(&first.session, five_track_job(&first), 1).unwrap() else {
        panic!("one phase must not finish the review");
    };
    assert_eq!(jobs.ask(&first.session, collected, 3).unwrap().state(), "done");
    assert!(matches!(jobs.ask(&second.session, collected, 1), Err(CommandError::NotFound(_))));
    let already_collected = CommandError::Unavailable(format!("routing receipt {collected} was already collected"));
    assert_eq!(jobs.ask(&first.session, collected, 1).unwrap_err(), already_collected);

    // Stale receipt retired via ask: owner sees StaleRevision; another session sees NotFound.
    let RoutingAsk::Pending { receipt: stale_on_ask, .. } = jobs.submit(&first.session, five_track_job(&first), 0).unwrap() else {
        panic!("a zero wait must return a receipt");
    };
    edit_board(&mut first);
    let first_stale = CommandError::StaleRevision { current: first.session.revision() };
    assert_eq!(jobs.ask(&first.session, stale_on_ask, 4).unwrap_err(), first_stale);
    assert!(matches!(jobs.ask(&second.session, stale_on_ask, 1), Err(CommandError::NotFound(_))));
    assert_eq!(jobs.ask(&first.session, stale_on_ask, 1).unwrap_err(), first_stale);

    // Stale receipt retired via submit: owner sees StaleRevision; another session sees NotFound.
    let RoutingAsk::Pending { receipt: stale_on_submit, .. } = jobs.submit(&second.session, five_track_job(&second), 0).unwrap() else {
        panic!("a zero wait must return a receipt");
    };
    edit_board(&mut second);
    assert_eq!(jobs.submit(&second.session, five_track_job(&second), 0).unwrap().state(), "pending");
    let second_stale = CommandError::StaleRevision { current: second.session.revision() };
    assert!(matches!(jobs.ask(&first.session, stale_on_submit, 1), Err(CommandError::NotFound(_))));
    assert_eq!(jobs.ask(&second.session, stale_on_submit, 1).unwrap_err(), second_stale);

    // Dropping the owning session keeps its closed receipt isolated from a newly created session.
    let dropped_receipt = {
        let ephemeral = routing_fixture();
        let RoutingAsk::Pending { receipt, .. } = jobs.submit(&ephemeral.session, five_track_job(&ephemeral), 1).unwrap() else {
            panic!("one phase must not finish the review");
        };
        assert_eq!(jobs.ask(&ephemeral.session, receipt, 3).unwrap().state(), "done");
        receipt
    };
    let fresh = routing_fixture();
    assert!(matches!(jobs.ask(&fresh.session, dropped_receipt, 1), Err(CommandError::NotFound(_))));
}

/// After an edit and undo, a fresh submission reclaims the stale slots before checking capacity.
#[test]
fn stale_jobs_do_not_hold_receipt_capacity() {
    let mut fixture = routing_fixture();
    let mut jobs = RoutingJobs::default();
    let mut receipts = Vec::new();
    for _ in 0..MAX_LIVE_ROUTING_RECEIPTS {
        let RoutingAsk::Pending { receipt, .. } = jobs.submit(&fixture.session, five_track_job(&fixture), 0).unwrap() else {
            panic!("a zero wait must return a receipt");
        };
        receipts.push(receipt);
    }
    edit_board(&mut fixture);
    fixture.session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(jobs.submit(&fixture.session, five_track_job(&fixture), 0).unwrap().state(), "pending");
    assert_eq!(jobs.live_receipts(), 1);
    let stale = CommandError::StaleRevision { current: fixture.session.revision() };
    for receipt in receipts {
        assert_eq!(jobs.ask(&fixture.session, receipt, 4).unwrap_err(), stale);
    }
}

/// Reject unknown or malformed receipts, mismatched rules and proposals captured before an edit.
#[test]
fn unknown_malformed_and_mismatched_requests_are_refused() {
    let mut fixture = routing_fixture();
    let mut jobs = RoutingJobs::default();
    let unknown: RoutingReceipt = "00000000-0000-4000-8000-000000000000".parse().unwrap();
    assert!(matches!(jobs.ask(&fixture.session, unknown, 1), Err(CommandError::NotFound(_))));
    assert_eq!(jobs.progress(unknown), None);
    assert!(!jobs.cancel(unknown));
    assert!(matches!("not-a-receipt".parse::<RoutingReceipt>(), Err(CommandError::InvalidParams(_))));

    let target = fixture.session.project().unwrap().board_target().unwrap();
    let diagnostic = fixture.session.clearance_query(target, 300_000).unwrap();
    let different = build_five_track_proposal(&fixture, &diagnostic);
    assert!(matches!(fixture.session.routing_job(different, example_run(RoutingJobOutcome::Finished)), Err(CommandError::InvalidParams(_))));

    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let captured = build_five_track_proposal(&fixture, &query);
    edit_board(&mut fixture);
    let current = fixture.session.revision();
    assert!(matches!(
        fixture.session.routing_job(captured, example_run(RoutingJobOutcome::Finished)),
        Err(CommandError::StaleRevision { current: refused }) if refused == current
    ));
}

/// A review refusal reaches the asker once, exactly as the synchronous review reports it.
#[test]
fn review_refusal_is_returned_once_without_edits() {
    let fixture = build_routing_fixture(true);
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let mut shorting = RoutingProposal::new(&query);
    shorting
        .add_track(
            Track {
                id: fresh_id().unwrap(),
                locked: false,
                layer: fixture.front,
                width_nm: DEFAULT_WIDTH_NM,
                start: fixture.pad_a,
                end: fixture.pad_a_other,
            },
            RoutingProposal::source_index_at(&query, fixture.front, fixture.pad_a),
            Some(fixture.net_name.clone()),
        )
        .unwrap();
    let refusal = fixture.session.routing_job_report(shorting.clone(), example_run(RoutingJobOutcome::Finished)).unwrap_err();
    assert!(matches!(refusal, CommandError::JoinsNets { .. }), "{refusal:?}");
    let before = fixture.session.snapshot().unwrap();
    let revision = fixture.session.revision();

    let mut jobs = RoutingJobs::default();
    let job = fixture.session.routing_job(shorting, example_run(RoutingJobOutcome::Finished)).unwrap();
    let RoutingAsk::Pending { receipt, .. } = jobs.submit(&fixture.session, job, 0).unwrap() else {
        panic!("a zero wait must return a receipt");
    };
    assert_eq!(jobs.ask(&fixture.session, receipt, 4).unwrap_err(), refusal);
    assert!(matches!(jobs.ask(&fixture.session, receipt, 4), Err(CommandError::Unavailable(message)) if message.contains("already collected")));
    assert_eq!(jobs.live_receipts(), 0);
    assert_eq!(fixture.session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &fixture.session.snapshot().unwrap()));
}
