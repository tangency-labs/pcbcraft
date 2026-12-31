//! Done tests for reviewable routing proposals over the disposable clearance overlay.

use super::*;
use crate::{
    ADD_DRAWING, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, SET_COPPER_LOCKED,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        clearance::ObstacleId,
        definition,
        setup::{LayerPurpose, Side},
        track::{DEFAULT_VIA_DIAMETER_NM, DEFAULT_VIA_DRILL_NM, DEFAULT_WIDTH_NM, Track, Via},
        update::INITIALIZE_BASELINE,
    },
    fresh_id,
    persistence::{decode_documents, encode_documents},
};
use serde_json::json;

mod receipts;

struct BoardFixture {
    session: Session,
    board: Uuid,
    front: Uuid,
    back: Uuid,
    outline: Uuid,
    pad_a: Point,
    pad_b: Point,
    pad_a_other: Point,
    net_name: String,
}

/// Build a synthetic two-footprint board with a closed outline and one connected two-pad net
/// strictly through shared engine commands.
fn routing_fixture() -> BoardFixture {
    build_routing_fixture(false)
}

/// Build a synthetic two-footprint board with a closed outline and one or two connected two-pad
/// nets strictly through shared engine commands.
fn build_routing_fixture(connect_second_net: bool) -> BoardFixture {
    fixture_with_pairs(connect_second_net, false, None)
}

fn fixture_with_pairs(connect_second_net: bool, extra_pair: bool, cutout_x: Option<i64>) -> BoardFixture {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Proposal fixture","create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    for index in 0..if extra_pair { 4 } else { 2 } {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let mut definition = definition::basic_components("resistor-0402").unwrap();
    if let Some(x) = cutout_x {
        let part = Arc::make_mut(&mut definition);
        part.library = "routing-tests".into();
        part.id = "notched-resistor".into();
        part.source = definition::Source { kind: "original".into(), reference: "Routing test geometry".into(), locator: "Test fixture".into() };
        part.format = definition::USER_ARTWORK_FORMAT.into();
        part.outline_cutouts =
            vec![[(-1, 3), (1, 3), (1, 5), (-1, 5)].map(|(dx, dy)| Point { x_nm: x + dx * 1_000_000, y_nm: dy * 1_000_000 }).to_vec()];
        part.validate().unwrap();
        let mut project = session.project().unwrap().clone();
        Arc::make_mut(&mut project.board).definitions.insert(definition.key(), definition.clone());
        session.open_snapshot(Arc::new(project));
    }
    for (index, (_, component)) in symbols.iter().enumerate() {
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({
                    "component": format!("component-{component}"),
                    "library": definition.library,
                    "definition": definition.id,
                    "definition_revision": definition.revision,
                    "mapping": {"1": "1", "2": "2"},
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        session
            .apply(
                PLACE_ASSIGNED_FOOTPRINT,
                &json!({
                    "component": format!("component-{component}"),
                    "x_nm": (index as i64 % 2) * 12_000_000,
                    "y_nm": (index as i64 / 2) * -5_000_000,
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
    }
    session
        .apply(
            CONNECT_PINS,
            &json!({
                "from": {"symbol": symbols[0].0, "terminal": "1"},
                "to": {"symbol": symbols[1].0, "terminal": "1"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    if extra_pair {
        session
            .apply(
                CONNECT_PINS,
                &json!({
                    "from":{"symbol":symbols[2].0,"terminal":"1"},
                    "to":{"symbol":symbols[3].0,"terminal":"1"},
                    "expected_revision":session.revision()
                }),
            )
            .unwrap();
    }
    if connect_second_net {
        session
            .apply(
                CONNECT_PINS,
                &json!({
                    "from": {"symbol": symbols[0].0, "terminal": "2"},
                    "to": {"symbol": symbols[1].0, "terminal": "2"},
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
    }
    session.apply(INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();

    let project = session.project().unwrap();
    let target = project.board_target().unwrap();
    let view = project.board_view(target).unwrap();
    let layers = view.layers();
    let front = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front)).unwrap().id;
    let back = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Back)).unwrap().id;
    let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;

    let footprints: Vec<_> = view.footprints().collect();
    let pad_a = footprints[0].pads.iter().find(|pad| pad.number == "1").unwrap();
    let pad_a_other = footprints[0].pads.iter().find(|pad| pad.number == "2").unwrap().center;
    let pad_b = footprints[1].pads.iter().find(|pad| pad.number == "1").unwrap();
    let net_name = pad_a.net.clone().unwrap();
    let pad_a_center = pad_a.center;
    let pad_b_center = pad_b.center;

    session
        .apply(
            ADD_DRAWING,
            &json!({
                "board": target.board,
                "layer": outline,
                "points": [
                    {"x_nm": -10_000_000, "y_nm": -10_000_000},
                    {"x_nm": 25_000_000, "y_nm": -10_000_000},
                    {"x_nm": 25_000_000, "y_nm": 15_000_000},
                    {"x_nm": -10_000_000, "y_nm": 15_000_000}
                ],
                "closed": true,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    BoardFixture { session, board: target.board, front, back, outline, pad_a: pad_a_center, pad_b: pad_b_center, pad_a_other, net_name }
}

/// Build a 5-track, 2-via hand-built proposal across front and back copper connecting pad_a to pad_b.
fn build_five_track_proposal(fixture: &BoardFixture, query: &ClearanceQuery) -> RoutingProposal {
    let source_idx = RoutingProposal::source_index_at(query, fixture.front, fixture.pad_a);
    assert!(source_idx.is_some(), "expected source pad object at pad_a");

    let p0 = fixture.pad_a;
    let p1 = Point { x_nm: p0.x_nm, y_nm: 3_000_000 };
    let p2 = Point { x_nm: p0.x_nm + 3_000_000, y_nm: 6_000_000 };
    let p3 = Point { x_nm: fixture.pad_b.x_nm - 3_000_000, y_nm: 6_000_000 };
    let p4 = Point { x_nm: fixture.pad_b.x_nm, y_nm: 3_000_000 };
    let p5 = fixture.pad_b;

    let mut proposal = RoutingProposal::new(query);
    let hint = Some(fixture.net_name.clone());
    // 5 tracks spanning front -> via -> back (3 segments) -> via -> front.
    for (layer, start, end) in
        [(fixture.front, p0, p1), (fixture.back, p1, p2), (fixture.back, p2, p3), (fixture.back, p3, p4), (fixture.front, p4, p5)]
    {
        proposal
            .add_track(Track { id: fresh_id().unwrap(), locked: false, layer, width_nm: DEFAULT_WIDTH_NM, start, end }, source_idx, hint.clone())
            .unwrap();
    }
    for at in [p1, p4] {
        proposal
            .add_via(
                Via {
                    id: fresh_id().unwrap(),
                    net_assignment: None,
                    locked: false,
                    stitch_group: None,
                    protection: None,
                    span: None,
                    at,
                    diameter_nm: DEFAULT_VIA_DIAMETER_NM,
                    drill_nm: DEFAULT_VIA_DRILL_NM,
                    test_points: Default::default(),
                },
                source_idx,
                hint.clone(),
            )
            .unwrap();
    }
    proposal
}

/// Done test: a hand-built proposal of 5 tracks across 2 layers with vias renders as an overlay
/// with zero clearance violations, passes DRC with zero new findings vs baseline, applies in one
/// undo step, and undo/redo removes and restores all 5 tracks byte-identically.
#[test]
fn proposal_of_five_tracks_renders_in_overlay_passes_drc_and_applies_as_one_undo_step() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    // 0.2 mm clearance (consistent with IPC-2221B Table 6-1 low-voltage internal/external spacing).
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let proposal = build_five_track_proposal(&fixture, &query);
    assert_eq!(proposal.tracks().count(), 5);
    assert_eq!(proposal.vias().count(), 2);
    assert!(proposal.is_current(&fixture.session));
    let (net_tracks, net_vias) = proposal.items_for_net(&fixture.net_name);
    assert_eq!(net_tracks.len(), 5);
    assert_eq!(net_vias.len(), 2);

    let before_snapshot = fixture.session.snapshot().unwrap();
    let before_revision = fixture.session.revision();

    // Render and probe via the shared disposable Overlay without mutating the board.
    let overlay_report = proposal.check_overlay(&query).unwrap();
    assert_eq!(overlay_report.checked_items, 7);
    assert!(overlay_report.is_clean(), "unexpected overlay findings: {:?}", overlay_report.findings);
    for (_, results) in &overlay_report.results {
        assert!(results.authority.is_current(&fixture.session));
    }

    // Run DRC against the in-memory candidate snapshot: zero new findings and net now routed.
    let drc_report = proposal.check_drc().unwrap();
    assert!(drc_report.introduces_no_new_findings(), "new DRC findings: {:?}", drc_report.new_violations);
    assert!(drc_report.candidate.total < drc_report.baseline.total, "routed net should clear the unrouted finding");
    assert_eq!(fixture.session.revision(), before_revision);
    assert!(Arc::ptr_eq(&before_snapshot, &fixture.session.snapshot().unwrap()));

    // Apply atomically in one Session change.
    let applied_revision = fixture.session.apply_routing_proposal(&proposal).unwrap();
    assert_eq!(applied_revision, before_revision + 1);
    assert_eq!(fixture.session.project().unwrap().board.tracks.len(), 5);
    assert_eq!(fixture.session.project().unwrap().board.vias.len(), 2);
    let applied_tracks = fixture.session.project().unwrap().board.tracks.clone();
    let applied_vias = fixture.session.project().unwrap().board.vias.clone();

    // One undo removes all 5 tracks and 2 vias cleanly.
    fixture.session.apply("edit.undo", &json!({})).unwrap();
    assert!(fixture.session.project().unwrap().board.tracks.is_empty());
    assert!(fixture.session.project().unwrap().board.vias.is_empty());

    // One redo restores the exact tracks and vias byte-identically.
    fixture.session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(fixture.session.project().unwrap().board.tracks, applied_tracks);
    assert_eq!(fixture.session.project().unwrap().board.vias, applied_vias);

    // Save and reopen preserves the accepted result identically, and invalidates old authority.
    let saved = encode_documents(fixture.session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(reopened.project().unwrap().board.tracks, applied_tracks);
    assert_eq!(reopened.project().unwrap().board.vias, applied_vias);
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved);
    assert!(!proposal.is_current(&reopened));
    assert_eq!(reopened.apply_routing_proposal(&proposal), Err(CommandError::StaleRevision { current: reopened.revision() }));
}

/// Preserving locked copper and rejecting net shorts across retries without partial edits.
#[test]
fn apply_preserves_locked_routes_and_refuses_net_shorts_without_partial_edits() {
    let mut fixture = build_routing_fixture(true);
    // Add and lock an existing protected track stub from pad_a_other (net 2).
    let locked_end = Point { x_nm: fixture.pad_a_other.x_nm, y_nm: -4_000_000 };
    fixture
        .session
        .apply(
            ADD_TRACKS,
            &json!({
                "board": fixture.board,
                "layer": fixture.front,
                "width_nm": DEFAULT_WIDTH_NM,
                "points": [fixture.pad_a_other, locked_end],
                "expected_revision": fixture.session.revision(),
            }),
        )
        .unwrap();
    let locked_id = fixture.session.project().unwrap().board.tracks[0].id;
    fixture
        .session
        .apply(
            SET_COPPER_LOCKED,
            &json!({
                "board": fixture.board,
                "tracks": [locked_id],
                "locked": true,
                "expected_revision": fixture.session.revision(),
            }),
        )
        .unwrap();
    let locked_track = fixture.session.project().unwrap().board.tracks[0].clone();
    assert!(locked_track.locked);

    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let before_rev = fixture.session.revision();
    let before_bytes = encode_documents(fixture.session.snapshot().unwrap()).unwrap();

    // Failed attempt: a proposal that shorts net 1 (pad_a) to net 2 (pad_a_other) is refused
    // with zero live edits, leaving the board, revision, and locked track intact.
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
    let err = fixture.session.apply_routing_proposal(&shorting).unwrap_err();
    assert!(matches!(err, CommandError::JoinsNets { .. }), "expected JoinsNets refusal, got {err:?}");
    assert_eq!(fixture.session.revision(), before_rev);
    assert_eq!(encode_documents(fixture.session.snapshot().unwrap()).unwrap(), before_bytes);

    // Retry with a clean proposal: succeeds in one undo step and preserves the locked track.
    let clean = build_five_track_proposal(&fixture, &query);
    assert_eq!(fixture.session.apply_routing_proposal(&clean).unwrap(), before_rev + 1);
    let tracks = &fixture.session.project().unwrap().board.tracks;
    assert_eq!(tracks.len(), 6);
    assert!(tracks.contains(&locked_track), "locked track must be preserved identically");
}

/// Out-of-range source indices and mismatched overlay query rules are refused cleanly.
#[test]
fn proposal_refuses_invalid_source_index_and_mismatched_query_rules() {
    let fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let different_rules = fixture.session.clearance_query(target, 300_000).unwrap();

    let mut proposal = RoutingProposal::new(&query);
    let bad_index = proposal.add_track(
        Track {
            id: fresh_id().unwrap(),
            locked: false,
            layer: fixture.front,
            width_nm: DEFAULT_WIDTH_NM,
            start: fixture.pad_a,
            end: Point { x_nm: fixture.pad_a.x_nm, y_nm: 2_000_000 },
        },
        Some(usize::MAX),
        None,
    );
    assert!(matches!(bad_index, Err(CommandError::NotFound(_))));
    assert!(proposal.is_empty());

    let err = proposal.check_overlay(&different_rules).err().expect("different rules must be rejected");
    assert!(matches!(err, CommandError::InvalidParams(_)), "expected InvalidParams for mismatched rules, got {err:?}");
}

fn example_run(outcome: RoutingJobOutcome) -> RoutingRun {
    RoutingRun {
        outcome,
        runtime_ms: 12,
        peak_memory_bytes: Some(1024),
        workload: Some(RoutingWorkload {
            package: "synthetic pair".into(),
            pad_count: 2,
            ball_pitch_nm: 500_000,
            stackup: "two copper layers".into(),
            fabrication_profile: "test only".into(),
            unmet_milestones: vec![],
        }),
        reference: Some(ReferenceLimits {
            review: "unit test limits".into(),
            max_through_vias: 2,
            max_added_length_nm: 100_000_000,
            max_runtime_ms: 12,
            max_peak_memory_bytes: 1024,
        }),
    }
}

#[test]
fn routing_job_report_measures_only_reviewed_additions_and_rechecks_authority() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let proposal = build_five_track_proposal(&fixture, &query);
    let run = example_run(RoutingJobOutcome::Finished);
    let report = fixture.session.routing_job_report(proposal.clone(), run.clone()).unwrap();
    let value = json!(report);
    assert_eq!(value["added_length_nm"], proposal.tracks().map(Track::length_nm).sum::<i64>());
    assert_eq!(value["added_through_vias"], 2);
    assert_eq!(value["via_technology"], "through");
    assert_eq!(value["unrouted_before_after"], json!([1, 0]));
    assert_eq!(value["within_reference"], true);
    assert!(value["unsupported_checks"].as_array().unwrap().len() >= 2);
    assert!(value.get("proposal").is_none());
    assert!(report.drc().unwrap().introduces_no_new_findings());
    let mut slow = run.clone();
    slow.runtime_ms += 1;
    let exceeded = fixture.session.routing_job_report(proposal.clone(), slow).unwrap();
    assert_eq!(json!(exceeded)["within_reference"], false);
    let mut unknown = run.clone();
    unknown.peak_memory_bytes = None;
    let unmeasured = fixture.session.routing_job_report(proposal.clone(), unknown).unwrap();
    assert!(json!(unmeasured)["within_reference"].is_null());
    let revision = fixture.session.revision();
    assert_eq!(report.apply(&mut fixture.session).unwrap(), revision + 1);
    let current = fixture.session.revision();
    assert_eq!(report.apply(&mut fixture.session), Err(CommandError::StaleRevision { current }));
    assert_eq!(fixture.session.routing_job_report(proposal, run).unwrap_err(), CommandError::StaleRevision { current });
    assert_eq!(fixture.session.project().unwrap().board.tracks.len(), 5);
}

#[test]
fn routing_job_report_distinguishes_blocked_and_exhausted_searches() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let before = fixture.session.snapshot().unwrap();
    let revision = fixture.session.revision();
    for (reason, label) in [(UnresolvedReason::Blocked, "blocked"), (UnresolvedReason::BudgetExhausted, "budget_exhausted")] {
        let unresolved = UnresolvedConnection { net: "signal".into(), from: "R1.1".into(), to: "R2.1".into(), reason };
        let proposal = build_five_track_proposal(&fixture, &query);
        let run = example_run(RoutingJobOutcome::Incomplete(vec![unresolved]));
        let report = fixture.session.routing_job_report(proposal, run).unwrap();
        let value = json!(report);
        assert_eq!(value["run"]["outcome"]["incomplete"], json!([{"net":"signal","from":"R1.1","to":"R2.1","reason":label}]));
        assert_eq!(value["added_through_vias"], 2);
        assert!(value["within_reference"].is_null());
        assert!(value.get("proposal").is_none());
        assert!(report.drc().is_none());
        assert!(matches!(report.apply(&mut fixture.session), Err(CommandError::Unavailable(_))));
        assert_eq!(fixture.session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &fixture.session.snapshot().unwrap()));
    }
}

/// A truncated baseline must not disqualify a clean candidate. Use a real continuation
/// from two unrouted nets so this fixture does not depend on the opaque cursor encoding.
#[test]
fn routing_job_report_accepts_clean_candidate_despite_paginated_baseline() {
    use crate::board::drc::{Cursor, MAX_LISTED};

    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let proposal = build_five_track_proposal(&fixture, &query);
    let mut drc = proposal.check_drc().unwrap();
    assert_eq!(drc.candidate.total, 0);
    // Simulate a truncated listing without building a thousand extra board objects.
    let page = build_routing_fixture(true).session.check_design(&json!({"limit":1})).unwrap();
    drc.baseline.next = Some(Cursor::parse(page["next"].as_str().unwrap()).unwrap());
    drc.baseline.total = MAX_LISTED + 1;
    drc.baseline.counts.insert(Kind::Unconnected, MAX_LISTED + 1);
    assert!(drc.checks_complete());
    assert!(drc.introduces_no_new_findings());
    let mut nonempty = drc.clone();
    nonempty.candidate.total = 1;
    nonempty.candidate.counts.insert(Kind::Unconnected, 1);
    assert!(!nonempty.introduces_no_new_findings());
    nonempty.baseline.counts.insert(Kind::UnconnectedUnavailable, 1);
    assert!(!nonempty.checks_complete());
    let run = example_run(RoutingJobOutcome::Finished);
    let report = fixture.session.assemble_routing_job_report(proposal, run, Some(drc)).unwrap();
    let value = json!(report);
    assert_eq!(value["unrouted_before_after"], json!([1, 0]));
    assert_eq!(value["within_reference"], true);
    let revision = fixture.session.revision();
    assert_eq!(report.apply(&mut fixture.session).unwrap(), revision + 1);
}

#[test]
fn routing_job_report_refuses_floating_track_on_unassigned_pad() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let mut proposal = build_five_track_proposal(&fixture, &query);
    let tip = Point { x_nm: fixture.pad_a_other.x_nm, y_nm: -4_000_000 };
    proposal.add_track(segment(fixture.front, fixture.pad_a_other, tip), None, None).unwrap();
    let result = fixture.session.routing_job_report(proposal.clone(), example_run(RoutingJobOutcome::Finished));
    assert!(matches!(result, Err(CommandError::InvalidParams(message)) if message.contains("contacts unassigned pad")));
    assert_refused(&mut fixture.session, &proposal);
}

#[test]
fn routing_job_report_does_not_certify_missing_terminals() {
    let mut fixture = routing_fixture();
    let session = &mut fixture.session;
    let project = session.project().unwrap();
    let target = project.board_target().unwrap();
    let id = project.board_view(target).unwrap().footprints().next().unwrap().id;
    session.apply(crate::DELETE_FOOTPRINTS, &json!({"footprints":[id],"expected_revision":session.revision()})).unwrap();
    let proposal = RoutingProposal::new(&session.clearance_query(target, 200_000).unwrap());
    let report = session.routing_job_report(proposal, example_run(RoutingJobOutcome::Finished)).unwrap();
    assert!(report.drc().unwrap().checks_complete());
    assert_eq!(report.drc().unwrap().candidate.total, 0);
    let value = json!(report);
    for index in 0..2 {
        let counts = &value["drc"]["connectivity_before_after"][index];
        assert_eq!(counts["airwires"], 0);
        assert!(counts["missing"].as_u64().unwrap() > 0);
    }
    assert!(value["unrouted_before_after"].is_null());
    assert!(value["within_reference"].is_null());
}

#[test]
fn routing_job_report_keeps_orphan_vias_out_of_airwire_counts() {
    let mut fixture = routing_fixture();
    let project = fixture.session.project().unwrap();
    let target = project.board_target().unwrap();
    let initial = fixture.session.clearance_query(target, 200_000).unwrap();
    let pad = &initial.objects()[RoutingProposal::source_index_at(&initial, fixture.front, fixture.pad_a).unwrap()];
    let net = project.board_view(target).unwrap().net_class_target_for_copper(&pad.name).unwrap().unwrap();
    let (promoted, address) = project.with_via_target(&json!(net)).unwrap();
    fixture.session.change(promoted).unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let mut proposal = build_five_track_proposal(&fixture, &query);
    let mut orphan = proposal.vias().next().unwrap().clone();
    orphan.id = fresh_id().unwrap();
    orphan.at = Point { x_nm: 18_000_000, y_nm: 8_000_000 };
    orphan.net_assignment = Some(address);
    proposal.add_via(orphan, None, None).unwrap();
    let mut run = example_run(RoutingJobOutcome::Finished);
    run.reference.as_mut().unwrap().max_through_vias = 3;
    let report = fixture.session.routing_job_report(proposal, run).unwrap();
    let candidate = &report.drc().unwrap().candidate;
    assert_eq!(candidate.total, 1);
    assert_eq!(candidate.violations[0].kind, Kind::Unconnected);
    let value = json!(report);
    assert_eq!(value["unrouted_before_after"], json!([1, 0]));
    assert_eq!(value["within_reference"], false);
}

#[test]
fn routing_job_report_refuses_diagnostic_rules_and_aborted_results() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let diagnostic = fixture.session.clearance_query(target, 300_000).unwrap();
    let before = fixture.session.snapshot().unwrap();
    let revision = fixture.session.revision();
    let different = build_five_track_proposal(&fixture, &diagnostic);
    assert!(matches!(fixture.session.routing_job_report(different, example_run(RoutingJobOutcome::Finished)), Err(CommandError::InvalidParams(_))));
    for outcome in [RoutingJobOutcome::Canceled, RoutingJobOutcome::Failed("no path".into())] {
        let proposal = build_five_track_proposal(&fixture, &query);
        let report = fixture.session.routing_job_report(proposal, example_run(outcome)).unwrap();
        assert!(report.drc().is_none());
        assert!(json!(report)["within_reference"].is_null());
        assert!(matches!(report.apply(&mut fixture.session), Err(CommandError::Unavailable(_))));
        assert_eq!(fixture.session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &fixture.session.snapshot().unwrap()));
    }
}

/// Editing the board after capture invalidates proposal authority and apply is refused with no
/// silent rebase.
#[test]
fn stale_proposal_is_refused_after_board_edit() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let proposal = build_five_track_proposal(&fixture, &query);
    assert!(proposal.is_current(&fixture.session));

    // Mutate the board after proposal capture.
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

    assert!(!proposal.is_current(&fixture.session));
    let current = fixture.session.revision();
    let err = fixture.session.apply_routing_proposal(&proposal).unwrap_err();
    assert_eq!(err, CommandError::StaleRevision { current });
    assert!(fixture.session.project().unwrap().board.tracks.is_empty());
    assert!(fixture.session.project().unwrap().board.vias.is_empty());
}

/// Overlay checking flags clearance violations against unrelated copper without editing the board.
#[test]
fn overlay_check_reports_clearance_violation_against_other_net_pad() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let source_idx = RoutingProposal::source_index_at(&query, fixture.front, fixture.pad_a);

    let mut proposal = RoutingProposal::new(&query);
    // Run a track straight from pad_a across pad_a_other (unconnected pad on the same resistor).
    proposal
        .add_track(
            Track {
                id: fresh_id().unwrap(),
                locked: false,
                layer: fixture.front,
                width_nm: DEFAULT_WIDTH_NM,
                start: fixture.pad_a,
                end: fixture.pad_a_other,
            },
            source_idx,
            Some(fixture.net_name.clone()),
        )
        .unwrap();

    let report = proposal.check_overlay(&query).unwrap();
    assert!(!report.is_clean(), "expected clearance violation when crossing unrelated pad");
    assert!(report.findings.iter().any(|finding| finding.decision.clearance_violation));
    assert_refused(&mut fixture.session, &proposal);
}

fn assert_refused(session: &mut Session, proposal: &RoutingProposal) {
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    let bytes = encode_documents(snapshot.clone()).unwrap();
    let history = (session.undo.len(), session.redo.len());
    assert!(matches!(session.apply_routing_proposal(proposal), Err(CommandError::InvalidParams(_))));
    assert_eq!(history, (session.undo.len(), session.redo.len()));
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(bytes, encode_documents(session.snapshot().unwrap()).unwrap());
}

#[test]
fn apply_rechecks_rules_and_copper_without_requiring_preview() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let weak = fixture.session.clearance_query(target, 0).unwrap();
    let proposal = build_five_track_proposal(&fixture, &weak);
    assert_refused(&mut fixture.session, &proposal);

    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let mut narrow = build_five_track_proposal(&fixture, &query);
    narrow.tracks[0].track.width_nm = 100_000;
    assert_refused(&mut fixture.session, &narrow);
    let mut thin_ring = build_five_track_proposal(&fixture, &query);
    thin_ring.vias[0].via.diameter_nm = 400_000;
    assert_refused(&mut fixture.session, &thin_ring);

    // A parallel stub just beyond the pad edge violates clearance without touching copper.
    let pad = &query.objects()[RoutingProposal::source_index_at(&query, fixture.front, fixture.pad_a_other).unwrap()];
    let x_nm = pad.contour.bounds()[2] as i64 + DEFAULT_WIDTH_NM / 2 + 50_000;
    let start = Point { x_nm, y_nm: 0 };
    let end = Point { x_nm, y_nm: 1_000_000 };
    let mut close = RoutingProposal::new(&query);
    close
        .add_track(Track { id: fresh_id().unwrap(), locked: false, layer: fixture.front, width_nm: DEFAULT_WIDTH_NM, start, end }, None, None)
        .unwrap();
    assert!(close.check_drc().unwrap().new_violations.iter().any(|v| v.kind == Kind::Clearance));
    assert_refused(&mut fixture.session, &close);
}

#[test]
fn apply_enforces_saved_via_diameter_and_drill_limits() {
    use crate::board::rules::{SET_RULES, Values};
    let mut fixture = routing_fixture();
    let rules = Values { max_via_diameter_nm: 700_000, min_via_drill_nm: 250_000, ..Values::default() };
    fixture.session.apply(SET_RULES, &json!({"board":fixture.board,"rules":rules,"expected_revision":fixture.session.revision()})).unwrap();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let mut proposal = build_five_track_proposal(&fixture, &query);
    proposal.vias[0].via.diameter_nm = 800_000;
    proposal.vias[1].via.drill_nm = 200_000;
    let report = proposal.check_drc().unwrap();
    for kind in [Kind::ViaDiameter, Kind::ViaDrill] {
        assert!(report.new_violations.iter().any(|v| v.kind == kind));
    }
    assert_refused(&mut fixture.session, &proposal);
}

#[test]
fn apply_checks_dimensions_on_the_connected_net_not_the_hint() {
    let mut fixture = routing_fixture();
    let session = &mut fixture.session;
    let target = session.project().unwrap().board_target().unwrap();
    let view = session.project().unwrap().board_view(target).unwrap();
    let line = &view.ratsnest().unwrap().lines[0];
    let pad = format!("{}:{}", line.from.footprint, line.from.pad.number.as_str());
    let net = view.net_class_target_for_copper(&pad).unwrap().unwrap();
    session
        .apply(
            crate::net_classes::CREATE,
            &json!({"name":"Wide","rules":{"min_track_width_nm":400_000,"preferred_track_width_nm":500_000},"expected_revision":session.revision()}),
        )
        .unwrap();
    let class = session.project().unwrap().net_classes().definitions[0].id;
    session.apply(crate::nets::SET_CLASSES, &json!({"target":net,"classes":[class],"expected_revision":session.revision()})).unwrap();
    let query = session.clearance_query(target, 200_000).unwrap();
    let mut proposal = build_five_track_proposal(&fixture, &query);
    proposal.tracks[0].net_hint = None;
    assert!(proposal.check_drc().unwrap().new_violations.iter().any(|v| v.kind == Kind::TrackWidth));
    assert_refused(&mut fixture.session, &proposal);
}

#[test]
fn preview_keeps_hole_spacing_and_mask_overrides_on_both_snapshots() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let overrides = json!({"hole_to_hole_nm":14_000_000,"min_mask_sliver_nm":1_000_000});
    let query = fixture.session.clearance_query_with_rules(target, &overrides).unwrap();
    let proposal = build_five_track_proposal(&fixture, &query);
    let report = proposal.check_drc().unwrap();
    for page in [&report.baseline, &report.candidate] {
        assert_eq!(page.hole_spacing.hole_to_hole_nm, Some(14_000_000));
        assert_eq!(page.solder_mask.min_mask_sliver_nm, Some(1_000_000));
        assert_eq!(page.sources, query.authority().rules().sources);
    }
    assert!(report.new_violations.iter().any(|v| v.kind == Kind::HoleToHole));
    assert_refused(&mut fixture.session, &proposal);
}

#[test]
fn preview_preserves_the_live_fill_slot_and_board_caches() {
    use crate::board::{fill, track::tests::view, zones::Connection};
    let session = fill::tests::fixture(Connection::Solid, 0);
    let board = view(&session);
    board.fill_for_check().unwrap();
    let (generation, fill) = board.completed_zone_fill().unwrap();
    let query = session.clearance_query(board.target, 200_000).unwrap();
    let mut proposal = RoutingProposal::new(&query);
    let start = Point { x_nm: -3_000_000, y_nm: -3_000_000 };
    let end = Point { x_nm: -2_000_000, y_nm: -3_000_000 };
    let track = Track { id: fresh_id().unwrap(), locked: false, layer: query.copper_layers()[0], width_nm: DEFAULT_WIDTH_NM, start, end };
    proposal.add_track(track, None, None).unwrap();
    let live = session.project().unwrap();
    let candidate = proposal.candidate_project().unwrap();
    assert!(!Arc::ptr_eq(&live.board_fill, &candidate.board_fill));
    assert!(!Arc::ptr_eq(&live.board_graphics, &candidate.board_graphics));
    assert!(!Arc::ptr_eq(&live.via_contacts, &candidate.via_contacts));
    proposal.check_drc().unwrap();
    let (after, retained) = board.completed_zone_fill().unwrap();
    assert_eq!(after, generation);
    assert!(Arc::ptr_eq(&fill, &retained));
    assert!(proposal.is_current(&session));
}

#[test]
fn assigned_via_carries_intent_with_or_without_a_source() {
    let mut fixture = build_routing_fixture(true);
    let project = fixture.session.project().unwrap();
    let target = project.board_target().unwrap();
    let initial = fixture.session.clearance_query(target, 200_000).unwrap();
    let pad = &initial.objects()[RoutingProposal::source_index_at(&initial, fixture.front, fixture.pad_a).unwrap()];
    let net = project.board_view(target).unwrap().net_class_target_for_copper(&pad.name).unwrap().unwrap();
    let (promoted, address) = project.with_via_target(&json!(net)).unwrap();
    fixture.session.change(promoted).unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let a = RoutingProposal::source_index_at(&query, fixture.front, fixture.pad_a).unwrap();
    let b = RoutingProposal::source_index_at(&query, fixture.front, fixture.pad_a_other).unwrap();
    let mut via = build_five_track_proposal(&fixture, &query).vias().next().unwrap().clone();
    via.net_assignment = Some(address);
    via.at = fixture.pad_a_other;
    let mut short = RoutingProposal::new(&query);
    short.add_via(via.clone(), None, None).unwrap();
    assert!(short.check_overlay(&query).unwrap().findings.iter().any(|f| f.decision.conflicting_nets));
    assert!(fixture.session.apply_routing_proposal(&short).is_err());
    via.at = fixture.pad_a;
    let mut contradictory = RoutingProposal::new(&query);
    contradictory.add_via(via.clone(), Some(b), None).unwrap();
    assert!(contradictory.check_overlay(&query).is_err());
    assert_refused(&mut fixture.session, &contradictory);
    for source in [None, Some(a)] {
        let mut matching = RoutingProposal::new(&query);
        matching.add_via(via.clone(), source, None).unwrap();
        assert!(matching.check_overlay(&query).unwrap().is_clean());
        matching.candidate_project().unwrap();
    }
}

fn segment(layer: Uuid, start: Point, end: Point) -> Track {
    Track { id: fresh_id().unwrap(), locked: false, layer, width_nm: DEFAULT_WIDTH_NM, start, end }
}

#[test]
fn floating_route_clearance_distinguishes_completed_islands() {
    let fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let mut proposal = RoutingProposal::new(&query);
    let start = Point { x_nm: 4_000_000, y_nm: 5_000_000 };
    let join = Point { x_nm: 5_000_000, ..start };
    let end = Point { x_nm: 6_000_000, ..start };
    for (a, b) in [(start, join), (join, end)] {
        proposal.add_track(segment(fixture.front, a, b), None, None).unwrap();
    }
    let report = proposal.check_overlay(&query).unwrap();
    assert!(report.is_clean());
    assert!(report.results.iter().all(|(_, result)| result.decisions.iter().any(|d| d.touches)));
    assert!(proposal.check_drc().unwrap().introduces_no_new_findings());

    let near = Point { x_nm: end.x_nm + DEFAULT_WIDTH_NM + 100_000, ..end };
    let other = segment(fixture.front, near, Point { x_nm: near.x_nm + 1_000_000, ..near });
    let id = other.id;
    proposal.add_track(other, None, None).unwrap();
    let report = proposal.check_overlay(&query).unwrap();
    assert!(report.findings.iter().any(|f| f.decision.obstacle == ObstacleId::Added(id) && f.decision.clearance_violation));
}

#[test]
fn dense_preview_refuses_instead_of_returning_a_partial_clean_report() {
    let fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let mut proposal = RoutingProposal::new(&query);
    let start = Point { x_nm: 4_000_000, y_nm: 5_000_000 };
    let end = Point { x_nm: 6_000_000, ..start };
    for i in 1..=257 {
        let track = Track { id: Uuid::from_u128(i), locked: false, layer: fixture.front, width_nm: DEFAULT_WIDTH_NM, start, end };
        proposal.add_track(track, None, None).unwrap();
        if i == 256 {
            let report = proposal.check_overlay(&query).unwrap();
            assert_eq!(report.results.len(), 256);
            assert!(report.results.iter().all(|(_, result)| result.decisions.len() == 255));
        }
    }
    assert!(matches!(proposal.check_overlay(&query), Err(CommandError::CapExceeded(message)) if message.contains("decision")));
}

#[test]
fn naming_a_floating_stub_preserves_its_existing_clearance_finding() {
    let mut f = build_routing_fixture(true);
    let target = f.session.project().unwrap().board_target().unwrap();
    let initial = f.session.clearance_query(target, 200_000).unwrap();
    let pad = &initial.objects()[RoutingProposal::source_index_at(&initial, f.front, f.pad_a_other).unwrap()];
    let x_nm = pad.contour.bounds()[2] as i64 + DEFAULT_WIDTH_NM / 2 + 150_000;
    let start = Point { x_nm, y_nm: f.pad_a_other.y_nm };
    let end = Point { x_nm, y_nm: 3_000_000 };
    let mut project = f.session.project().unwrap().clone();
    let stub = segment(f.front, start, end);
    Arc::make_mut(&mut project.board).tracks.push(stub);
    f.session.open_snapshot(Arc::new(project));
    let query = f.session.clearance_query(target, 200_000).unwrap();
    let mut proposal = RoutingProposal::new(&query);
    let corner = Point { x_nm: f.pad_a.x_nm, ..end };
    for (start, end) in [(f.pad_a, corner), (corner, end)] {
        proposal.add_track(segment(f.front, start, end), None, None).unwrap();
    }
    let report = proposal.check_drc().unwrap();
    let before = report.baseline.violations.iter().find(|v| v.kind == Kind::Clearance).unwrap();
    let after = report.candidate.violations.iter().find(|v| v.kind == Kind::Clearance).unwrap();
    assert!(!before.message.contains("between nets"));
    assert!(after.message.contains("between nets"));
    assert!(report.introduces_no_new_findings());
    f.session.apply_routing_proposal(&proposal).unwrap();

    // Even differences too small to affect the formatted message must count.
    let mut changed_pair = after.clone();
    changed_pair.items[0] = fresh_id().unwrap().to_string();
    let mut smaller_gap = after.clone();
    let gap = &mut smaller_gap.clearance.as_mut().unwrap().gap_nm_bits;
    *gap = (f64::from_bits(*gap) - 1.0).to_bits();
    let mut stricter = after.clone();
    stricter.clearance.as_mut().unwrap().required_nm += 1;
    for changed in [changed_pair, smaller_gap, stricter] {
        assert_eq!(diff_new_violations(std::slice::from_ref(before), std::slice::from_ref(&changed)), vec![changed]);
    }
}

#[test]
fn proposal_shares_the_overlay_limit_across_tracks_and_vias() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let sample = build_five_track_proposal(&fixture, &query);
    let track = sample.tracks().next().unwrap();
    let via = sample.vias().next().unwrap();
    let limit = ClearanceQuery::OVERLAY_LIMIT;
    for tracks in [0, limit / 2, limit] {
        let mut proposal = RoutingProposal::new(&query);
        for i in 0..limit {
            let id = Uuid::from_u128(i as u128 + 1);
            if i < tracks {
                proposal.add_track(Track { id, ..track.clone() }, None, None).unwrap();
            } else {
                proposal.add_via(Via { id, ..via.clone() }, None, None).unwrap();
            }
        }
        assert!(matches!(proposal.add_track(track.clone(), None, None), Err(CommandError::CapExceeded(_))));
        assert!(matches!(proposal.add_via(via.clone(), None, None), Err(CommandError::CapExceeded(_))));
        assert_eq!(proposal.len(), limit);
        proposal.populate_overlay(&query).unwrap();

        // Bypass the public builder to exercise the publication backstop independently.
        proposal.tracks.push(sample.tracks[0].clone());
        let before = fixture.session.snapshot().unwrap();
        assert!(matches!(fixture.session.apply_routing_proposal(&proposal), Err(CommandError::CapExceeded(_))));
        assert!(Arc::ptr_eq(&before, &fixture.session.snapshot().unwrap()));
    }
}

#[test]
fn proposal_applies_and_undoes_beside_an_unchanged_arc() {
    use crate::board::arc::{ArcTrack, Direction};

    let mut fixture = routing_fixture();
    let mut project = fixture.session.project().unwrap().clone();
    let target = project.board_target().unwrap();
    let arc = ArcTrack {
        id: fresh_id().unwrap(),
        layer: fixture.front,
        width_nm: DEFAULT_WIDTH_NM,
        center: Point { x_nm: 6_000_000, y_nm: -5_000_000 },
        start: Point { x_nm: 5_000_000, y_nm: -5_000_000 },
        end: Point { x_nm: 7_000_000, y_nm: -5_000_000 },
        direction: Direction::Clockwise,
    };
    Arc::make_mut(&mut project.board).arcs.push(arc.clone());
    fixture.session.open_snapshot(Arc::new(project));
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let proposal = build_five_track_proposal(&fixture, &query);
    assert!(proposal.check_overlay(&query).unwrap().is_clean());
    assert!(proposal.check_drc().unwrap().introduces_no_new_findings());
    fixture.session.apply_routing_proposal(&proposal).unwrap();
    assert_eq!(fixture.session.project().unwrap().board.arcs, std::slice::from_ref(&arc));
    assert_eq!(fixture.session.project().unwrap().board.tracks.len(), 5);
    fixture.session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(fixture.session.project().unwrap().board.arcs, [arc]);
    assert!(fixture.session.project().unwrap().board.tracks.is_empty());
    assert!(fixture.session.project().unwrap().board.vias.is_empty());
}

#[test]
fn completed_bridge_contact_requires_independent_member_route() {
    use crate::board::{
        pad_groups::Group,
        rules::SET_RULES,
        user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
    };
    use crate::library_graphics::{Fill, Geometry, Graphic};

    let BoardFixture { mut session, front, board, .. } = fixture_with_pairs(true, true, None);
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let mut project = session.snapshot().unwrap();
    let target = project.board_target().unwrap();
    let data = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let key = data.footprints()[0].key().unwrap();
    let part = Arc::make_mut(data.definitions.get_mut(&key).unwrap());
    part.format = definition::USER_ARTWORK_FORMAT.into();
    part.pads[0].center = point(-1_000_000, 0);
    part.pads[1].center = point(1_000_000, 0);
    part.net_ties = vec![Group { id: "bridge".into(), pads: vec!["1".into(), "2".into()] }];
    part.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::NetTie { id: "bridge".into() } },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: point(-900_000, -100_000), max: point(900_000, 100_000) },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    });
    session.open_snapshot(project);
    let mut rules = session.project().unwrap().board_view(target).unwrap().effective_rules().values;
    rules.clearance_nm = 0;
    session.apply(SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":session.revision()})).unwrap();
    let query = session.clearance_query(target, 0).unwrap();
    let lead = point(-1_000_000, 0);
    let source = RoutingProposal::source_index_at(&query, front, lead).unwrap();
    let route = |foreign: bool, feeder: bool, intent| {
        let sign = if foreign { -1 } else { 1 };
        let start = if foreign { point(lead.x_nm, -5_000_000) } else { lead };
        let points = [start, point(lead.x_nm, sign * 1_000_000), point(0, sign * 1_000_000), point(0, sign * 225_000)];
        let mut proposal = RoutingProposal::new(&query);
        for pair in points.windows(2).skip(usize::from(!feeder)) {
            let track = Track { width_nm: 250_000, ..segment(front, pair[0], pair[1]) };
            proposal.add_track(track, intent, Some("member".into())).unwrap();
        }
        proposal
    };
    let blocked = |d: &OverlayDecision| matches!(d.obstacle, ObstacleId::Source(i) if query.is_tie_bridge(i)) && d.touches && d.clearance_violation;
    for invalid in [route(false, false, Some(source)), route(true, true, None)] {
        let report = invalid.check_overlay(&query).unwrap();
        assert!(report.findings.iter().any(|f| blocked(&f.decision)));
        assert!(invalid.check_drc().is_err());
        let before = session.snapshot().unwrap();
        assert!(session.apply_routing_proposal(&invalid).is_err());
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
    let valid = route(false, true, None);
    let overlay = valid.populate_overlay(&query).unwrap();
    let last = ObstacleId::Added(valid.tracks().last().unwrap().id);
    let item = overlay.object(last).unwrap();
    assert!(overlay.probe(&item.contour, &item.layers, Some(last)).unwrap().decisions.iter().any(blocked));
    let report = valid.check_overlay(&query).unwrap();
    assert!(report.is_clean(), "{:?}", report.findings);
    assert!(valid.check_drc().unwrap().introduces_no_new_findings());
    session.apply_routing_proposal(&valid).unwrap();
    assert_eq!(session.project().unwrap().board.tracks.len(), 3);
    session.apply("edit.undo", &json!({})).unwrap();
    assert!(session.project().unwrap().board.tracks.is_empty());
}

#[test]
fn overlay_resolves_existing_floating_segment_without_changing_source() {
    let mut f = build_routing_fixture(true);
    let target = f.session.project().unwrap().board_target().unwrap();
    let initial = f.session.clearance_query(target, 200_000).unwrap();
    let middle = build_five_track_proposal(&f, &initial).tracks().nth(2).unwrap().clone();
    f.session
        .apply(
            ADD_TRACKS,
            &json!({"board":f.board,"layer":f.back,"width_nm":middle.width_nm,
        "points":[middle.start,middle.end],"expected_revision":f.session.revision()}),
        )
        .unwrap();
    let original = f.session.project().unwrap().board.tracks.clone();
    let query = f.session.clearance_query(target, 200_000).unwrap();
    let old = query.objects().iter().find(|item| item.name == original[0].id.to_string()).unwrap();
    assert!(old.intended_nets.is_empty());
    let mut proposal = build_five_track_proposal(&f, &query);
    proposal.tracks.remove(2);
    let source = proposal.tracks[0].intended_from;
    proposal.tracks[0].intended_from = RoutingProposal::source_index_at(&query, f.front, f.pad_a_other);
    assert!(proposal.check_overlay(&query).unwrap().findings.iter().any(|f| f.decision.conflicting_nets));
    assert_refused(&mut f.session, &proposal);
    proposal.tracks[0].intended_from = source;
    assert!(proposal.check_overlay(&query).unwrap().is_clean());
    assert!(old.intended_nets.is_empty());
    assert!(proposal.check_drc().unwrap().introduces_no_new_findings());
    f.session.apply_routing_proposal(&proposal).unwrap();
    assert_eq!(f.session.project().unwrap().board.tracks.len(), 5);
    f.session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(f.session.project().unwrap().board.tracks, original);
    assert!(f.session.project().unwrap().board.vias.is_empty());
}

#[test]
fn declared_sources_propagate_across_tangent_chain_but_cannot_create_physical_intent() {
    let f = build_routing_fixture(true);
    let target = f.session.project().unwrap().board_target().unwrap();
    let query = f.session.clearance_query(target, 0).unwrap();
    let a = RoutingProposal::source_index_at(&query, f.front, f.pad_a).unwrap();
    let b = RoutingProposal::source_index_at(&query, f.front, f.pad_a_other).unwrap();
    for last in [a, b] {
        let mut proposal = RoutingProposal::new(&query);
        for (i, source) in [Some(a), None, None, Some(last)].into_iter().enumerate() {
            let start = Point { x_nm: i as i64 * 1_250_000, y_nm: 6_000_000 };
            let mut track = segment(f.front, start, Point { x_nm: start.x_nm + 1_000_000, ..start });
            track.width_nm = 250_000;
            proposal.add_track(track, source, Some(format!("ignored-{i}"))).unwrap();
        }
        let report = proposal.check_overlay(&query).unwrap();
        assert_eq!(report.is_clean(), last == a);
        assert_eq!(report.findings.iter().any(|f| f.decision.conflicting_nets), last == b);
        assert!(proposal.candidate_project().is_err());
    }
}

#[test]
fn standalone_zone_vias_require_reviewed_targets_and_obey_class_dimensions() {
    use crate::board::zones::ADD_ZONE;
    let mut f = build_routing_fixture(true);
    let target = f.session.project().unwrap().board_target().unwrap();
    let initial = f.session.clearance_query(target, 200_000).unwrap();
    let mut via = build_five_track_proposal(&f, &initial).vias().next().unwrap().clone();
    let at = via.at;
    let points = [(-1, -1), (1, -1), (1, 1), (-1, 1)].map(|(x, y)| Point { x_nm: at.x_nm + x * 1_000_000, y_nm: at.y_nm + y * 1_000_000 });
    for (layer, pad) in [(f.front, f.pad_a), (f.back, f.pad_a_other)] {
        let session = &mut f.session;
        let name = &initial.objects()[RoutingProposal::source_index_at(&initial, f.front, pad).unwrap()].name;
        let net = session.project().unwrap().board_view(target).unwrap().net_class_target_for_copper(name).unwrap().unwrap();
        session.apply(ADD_ZONE, &json!({"layer":layer,"target":net,"points":points,"expected_revision":session.revision()})).unwrap();
        let active = session.project().unwrap().board_view(target).unwrap().net_class_target_for_copper(name).unwrap().unwrap();
        if layer == f.front {
            session.apply(crate::net_classes::CREATE, &json!({"name":"Large via","rules":{"min_via_diameter_nm":900_000,"preferred_via_diameter_nm":1_000_000},"expected_revision":session.revision()})).unwrap();
            let class = session.project().unwrap().net_classes().definitions[0].id;
            session.apply(crate::nets::SET_CLASSES, &json!({"target":active,"classes":[class],"expected_revision":session.revision()})).unwrap();
        }
        let query = session.clearance_query(target, 200_000).unwrap();
        let mut proposal = RoutingProposal::new(&query);
        proposal.add_via(via.clone(), None, None).unwrap();
        assert!(matches!(proposal.check_overlay(&query),Err(CommandError::InvalidParams(message)) if message.contains("explicit net")));
        assert!(proposal.check_drc().is_err());
        assert_refused(session, &proposal);
        if layer == f.front {
            let (_, address) = session.project().unwrap().with_via_target(&json!(active)).unwrap();
            let mut explicit = RoutingProposal::new(&query);
            explicit.add_via(Via { net_assignment: Some(address), ..via.clone() }, None, None).unwrap();
            explicit.check_overlay(&query).unwrap();
            assert!(explicit.check_drc().unwrap().new_violations.iter().any(|v| v.kind == Kind::ViaDiameter));
            assert_refused(session, &explicit);
        }
    }
    let query = f.session.clearance_query(target, 200_000).unwrap();
    let mut contacted = RoutingProposal::new(&query);
    contacted.add_via(via.clone(), None, None).unwrap();
    contacted.add_track(segment(f.front, f.pad_a, at), None, None).unwrap();
    contacted.check_overlay(&query).unwrap();
    assert!(contacted.candidate_project().unwrap().board.vias[0].net_assignment.is_none());
    assert!(contacted.check_drc().unwrap().new_violations.iter().any(|v| v.kind == Kind::ViaDiameter));
    assert_refused(&mut f.session, &contacted);
    via.at.y_nm += 4_000_000;
    let mut outside = RoutingProposal::new(&query);
    outside.add_via(via, None, None).unwrap();
    assert!(outside.check_overlay(&query).unwrap().is_clean());
    assert!(outside.candidate_project().unwrap().board.vias[0].net_assignment.is_none());
    f.session.apply_routing_proposal(&outside).unwrap();
}

#[test]
fn refuse_indirect_adoption_of_an_unassigned_pad_through_a_stub() {
    let mut fixture = routing_fixture();
    let tip = Point { x_nm: fixture.pad_a_other.x_nm, y_nm: -4_000_000 };
    let session = &mut fixture.session;
    session
        .apply(
            ADD_TRACKS,
            &json!({"board":fixture.board,"layer":fixture.front,"width_nm":DEFAULT_WIDTH_NM,
        "points":[fixture.pad_a_other,tip],"expected_revision":session.revision()}),
        )
        .unwrap();
    let target = session.project().unwrap().board_target().unwrap();
    let query = session.clearance_query(target, 200_000).unwrap();
    let bend = Point { x_nm: fixture.pad_a.x_nm, y_nm: tip.y_nm };
    let mut proposal = RoutingProposal::new(&query);
    proposal.add_track(segment(fixture.front, fixture.pad_a, bend), None, None).unwrap();
    proposal.add_track(segment(fixture.front, bend, tip), None, None).unwrap();
    assert!(matches!(proposal.candidate_project(), Err(CommandError::InvalidParams(message)) if message.contains("unassigned pad")));
    assert_refused(session, &proposal);
}

#[test]
fn source_intent_is_checked_on_final_track_and_via_islands_before_apply() {
    let mut fixture = build_routing_fixture(true);
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let a = RoutingProposal::source_index_at(&query, fixture.front, fixture.pad_a).unwrap();
    let b = RoutingProposal::source_index_at(&query, fixture.front, fixture.pad_a_other).unwrap();
    let tip = Point { x_nm: fixture.pad_a_other.x_nm, y_nm: -4_000_000 };
    let stub = segment(fixture.front, fixture.pad_a_other, tip);
    let mut via = build_five_track_proposal(&fixture, &query).vias().next().unwrap().clone();
    via.at = tip;
    for (track_source, via_source) in [(a, b), (b, a), (b, b)] {
        let mut proposal = RoutingProposal::new(&query);
        proposal.add_track(stub.clone(), Some(track_source), None).unwrap();
        proposal.add_via(via.clone(), Some(via_source), None).unwrap();
        if track_source == b && via_source == b {
            fixture.session.apply_routing_proposal(&proposal).unwrap();
        } else {
            assert_refused(&mut fixture.session, &proposal);
        }
    }
}

#[test]
fn unchanged_outline_ambiguity_prevents_publication_until_resolved() {
    use crate::board::drc::tests::outline_square;
    use crate::board::track::tests::{copper_layers, routed_fixture};

    let mut session = routed_fixture();
    outline_square(&mut session, -5, -5, 40);
    outline_square(&mut session, 5, 15, 10);
    outline_square(&mut session, 25, -5, 20);
    let target = session.project().unwrap().board_target().unwrap();
    let start = Point { x_nm: 28_000_000, y_nm: 10_000_000 };
    let end = Point { x_nm: 32_000_000, y_nm: 10_000_000 };
    let track = segment(copper_layers(&session)[0], start, end);
    let propose = |session: &Session| {
        let query = session.clearance_query_with_rules(target, &json!({})).unwrap();
        let mut proposal = RoutingProposal::new(&query);
        proposal.add_track(track.clone(), None, None).unwrap();
        proposal
    };
    let proposal = propose(&session);
    let report = proposal.check_drc().unwrap();
    assert!(report.introduces_no_new_findings());
    for result in [&report.baseline, &report.candidate] {
        assert_eq!(result.counts.get(&Kind::AmbiguousOutline), Some(&1));
    }
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    assert!(matches!(session.apply_routing_proposal(&proposal), Err(CommandError::Unavailable(_))));
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);

    // Remove only the overlapping square and recapture the same segment.
    session.apply("edit.undo", &json!({})).unwrap();
    let resolved = propose(&session);
    session.apply_routing_proposal(&resolved).unwrap();
}

#[test]
fn open_outline_disables_edge_checks_and_prevents_publication() {
    use crate::board::{drawing::SET_DRAWING, track::tests::view};
    let mut fixture = routing_fixture();
    let session = &mut fixture.session;
    let drawing = view(session).drawings().into_iter().find(|d| d.closed).unwrap();
    let target = session.project().unwrap().board_target().unwrap();
    for closed in [false, true] {
        session
            .apply(SET_DRAWING, &json!({"drawing":drawing.id,"points":drawing.points,"closed":closed,"expected_revision":session.revision()}))
            .unwrap();
        let query = session.clearance_query(target, 200_000).unwrap();
        let mut proposal = RoutingProposal::new(&query);
        let start = Point { x_nm: 5_000_000, y_nm: -8_000_000 };
        let end = Point { x_nm: start.x_nm, y_nm: if closed { -9_000_000 } else { -11_000_000 } };
        proposal.add_track(segment(fixture.front, start, end), None, None).unwrap();
        if closed {
            session.apply_routing_proposal(&proposal).unwrap();
        } else {
            let report = proposal.check_drc().unwrap();
            assert!(report.baseline.counts.contains_key(&Kind::NoOutline));
            assert!(report.candidate.counts.contains_key(&Kind::NoOutline));
            let before = session.snapshot().unwrap();
            let bytes = encode_documents(before.clone()).unwrap();
            let revision = session.revision();
            assert!(matches!(session.apply_routing_proposal(&proposal), Err(CommandError::Unavailable(_))));
            assert_eq!(session.revision(), revision);
            assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            assert_eq!(bytes, encode_documents(session.snapshot().unwrap()).unwrap());
        }
    }
}

#[test]
fn removing_pours_after_apply_survives_undo_and_redo() {
    use crate::board::{fill, track::tests::view, zones::Connection};
    let mut session = fill::tests::fixture(Connection::Solid, 0);
    let board = view(&session);
    board.fill_for_check().unwrap();
    assert!(board.completed_zone_fill().is_some());
    let query = session.clearance_query(board.target, 200_000).unwrap();
    let mut proposal = RoutingProposal::new(&query);
    let start = Point { x_nm: -3_000_000, y_nm: -3_000_000 };
    let end = Point { x_nm: -2_000_000, y_nm: -3_000_000 };
    proposal.add_track(segment(query.copper_layers()[0], start, end), None, None).unwrap();
    session.apply_routing_proposal(&proposal).unwrap();
    assert!(view(&session).completed_zone_fill().is_none());
    session.execute(fill::UNFILL_ZONES, &json!({})).unwrap();
    for command in ["edit.undo", "edit.redo"] {
        session.apply(command, &json!({})).unwrap();
        assert!(!view(&session).zone_fill_enabled());
        assert!(view(&session).completed_zone_fill().is_none());
    }
    session.execute(fill::REFILL_ZONES, &json!({})).unwrap();
    assert!(view(&session).completed_zone_fill().is_some());
}

#[test]
fn overlay_resolves_tangent_and_longer_chains_without_hints() {
    let fixture = build_routing_fixture(true);
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 0).unwrap();
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let a = fixture.pad_a;
    let b = fixture.pad_a_other;
    for end in [b, fixture.pad_b] {
        for long in [false, true] {
            let mut proposal = RoutingProposal::new(&query);
            let y = if long || end != b { 3_000_000 } else { 0 };
            let left = point(a.x_nm, y);
            let right = point(end.x_nm, y);
            let mut add = |from, to| proposal.add_track(segment(fixture.front, from, to), None, None).unwrap();
            if y != 0 {
                add(a, left);
                add(right, end);
            }
            let mid = (left.x_nm + right.x_nm) / 2;
            add(left, point(mid - 125_000, y));
            add(point(mid + 125_000, y), right);
            let report = proposal.check_overlay(&query).unwrap();
            assert_eq!(report.is_clean(), end != b);
            assert_eq!(report.findings.iter().any(|finding| finding.decision.conflicting_nets), end == b);
        }
    }
}

#[test]
fn first_assigned_via_uses_unplaced_class_for_overlay_search() {
    let mut fixture = fixture_with_pairs(false, true, None);
    let session = &mut fixture.session;
    let target = session.project().unwrap().board_target().unwrap();
    let view = session.project().unwrap().board_view(target).unwrap();
    let ids: Vec<_> = view.footprints().skip(2).map(|fp| fp.id).collect();
    let initial = session.clearance_query(target, 200_000).unwrap();
    let pos = Point { x_nm: fixture.pad_a.x_nm, y_nm: -5_000_000 };
    let pad = &initial.objects()[RoutingProposal::source_index_at(&initial, fixture.front, pos).unwrap()];
    let net = view.net_class_target_for_copper(&pad.name).unwrap().unwrap();
    session
        .apply(crate::net_classes::CREATE, &json!({"name":"Wide","rules":{"clearance_nm":500_000},"expected_revision":session.revision()}))
        .unwrap();
    let class = session.project().unwrap().net_classes().definitions[0].id;
    session.apply(crate::nets::SET_CLASSES, &json!({"target":net,"classes":[class],"expected_revision":session.revision()})).unwrap();
    let view = session.project().unwrap().board_view(target).unwrap();
    let active = view.net_class_target_for_copper(&pad.name).unwrap().unwrap();
    let (promoted, address) = session.project().unwrap().with_via_target(&json!(active)).unwrap();
    session.change(promoted).unwrap();
    session.apply(crate::DELETE_FOOTPRINTS, &json!({"footprints":ids,"expected_revision":session.revision()})).unwrap();
    check_first_via_spacing(&fixture, address);
}

#[test]
fn first_assigned_via_on_a_new_schematic_net_uses_synthetic_class_spacing() {
    let mut fixture = routing_fixture();
    let session = &mut fixture.session;
    for x in [20_000_000, 30_000_000] {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().skip(2).map(|symbol| (symbol.id(), symbol.component)).collect();
    session
        .apply(
            CONNECT_PINS,
            &json!({
                "from":{"symbol":symbols[0].0,"terminal":"1"},
                "to":{"symbol":symbols[1].0,"terminal":"1"},
                "expected_revision":session.revision()
            }),
        )
        .unwrap();
    let project = session.project().unwrap();
    let terminal = project.component_terminal(symbols[0].1, "1").unwrap();
    let net = project.net_class_target_for_endpoint(project.sheet_target(), crate::WireEndpoint::Terminal(terminal)).unwrap().unwrap();
    session
        .apply(crate::net_classes::CREATE, &json!({"name":"Wide","rules":{"clearance_nm":500_000},"expected_revision":session.revision()}))
        .unwrap();
    let class = session.project().unwrap().net_classes().definitions[0].id;
    session.apply(crate::nets::SET_CLASSES, &json!({"target":net,"classes":[class],"expected_revision":session.revision()})).unwrap();
    let (promoted, address) = session.project().unwrap().with_via_target(&json!(net)).unwrap();
    session.change(promoted).unwrap();
    let project = session.project().unwrap();
    assert!(!project.board_intent_is_accepted());
    assert!(project.accepted_net_memberships().ids[&address.net] >= project.board.baseline.as_ref().unwrap().nets.len());
    check_first_via_spacing(&fixture, address);
}

fn check_first_via_spacing(fixture: &BoardFixture, address: crate::nets::NetAddress) {
    let session = &fixture.session;
    let target = session.project().unwrap().board_target().unwrap();
    let query = session.clearance_query(target, 200_000).unwrap();
    assert_eq!(query.authority().clearance_nm(), 200_000);
    let b = RoutingProposal::source_index_at(&query, fixture.front, fixture.pad_a).unwrap();
    let edge = query.objects()[b].contour.bounds()[0] as i64;
    let mut via = build_five_track_proposal(fixture, &query).vias().next().unwrap().clone();
    via.net_assignment = Some(address);
    for gap in [300_000, 500_000] {
        via.at = Point { x_nm: edge - via.diameter_nm / 2 - gap, y_nm: 0 };
        let mut proposal = RoutingProposal::new(&query);
        proposal.add_via(via.clone(), None, None).unwrap();
        let report = proposal.check_overlay(&query).unwrap();
        assert_eq!(report.is_clean(), gap == 500_000);
        let decision = report.results[0].1.decisions.iter().find(|d| d.obstacle == ObstacleId::Source(b)).unwrap();
        assert_eq!(decision.clearance_nm, 500_000);
        let drc = proposal.check_drc().unwrap();
        let violation = drc.new_violations.iter().any(|v| v.kind == Kind::Clearance && v.message.contains("0.500 mm"));
        assert_eq!(violation, gap == 300_000, "{:?}", drc.new_violations);
    }
}

#[test]
fn crossing_footprint_cutout_refuses_publication() {
    for crossing in [true, false] {
        let x = if crossing { -10_000_000 } else { -6_000_000 };
        let mut fixture = fixture_with_pairs(false, false, Some(x));
        let session = &mut fixture.session;
        let target = session.project().unwrap().board_target().unwrap();
        assert_eq!(session.project().unwrap().board_view(target).unwrap().profile_drawings().is_err(), crossing);
        let query = session.clearance_query(target, 200_000).unwrap();
        let mut proposal = RoutingProposal::new(&query);
        let start = Point { x_nm: -9_500_000, y_nm: 4_000_000 };
        let end = Point { x_nm: -8_000_000, y_nm: start.y_nm };
        proposal.add_track(segment(fixture.front, start, end), None, None).unwrap();
        if crossing {
            assert_refused(session, &proposal);
        } else {
            session.apply_routing_proposal(&proposal).unwrap();
        }
    }
}

#[test]
fn via_centers_must_be_free_on_the_board_and_in_the_proposal() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let valid = build_five_track_proposal(&fixture, &query);
    let mut duplicate = valid.vias().next().unwrap().clone();
    duplicate.id = fresh_id().unwrap();
    let mut repeated = valid.clone();
    repeated.add_via(duplicate.clone(), None, None).unwrap();
    assert_refused(&mut fixture.session, &repeated);
    fixture.session.apply_routing_proposal(&valid).unwrap();
    let mut occupied = RoutingProposal::new(&fixture.session.clearance_query(target, 200_000).unwrap());
    occupied.add_via(duplicate, None, None).unwrap();
    assert_refused(&mut fixture.session, &occupied);
}

#[test]
fn separate_unnamed_pad_islands_cannot_be_joined_by_their_stubs() {
    let mut fixture = routing_fixture();
    let a = fixture.pad_a_other;
    let b = Point { x_nm: a.x_nm + 12_000_000, y_nm: 0 };
    let tip = |p: Point| Point { x_nm: p.x_nm, y_nm: -4_000_000 };
    let session = &mut fixture.session;
    for pad in [a, b] {
        session.apply(ADD_TRACKS, &json!({"board":fixture.board,"layer":fixture.front,"width_nm":DEFAULT_WIDTH_NM,"points":[pad,tip(pad)],"expected_revision":session.revision()})).unwrap();
    }
    let target = session.project().unwrap().board_target().unwrap();
    let query = session.clearance_query(target, 200_000).unwrap();
    let mut bridge = RoutingProposal::new(&query);
    bridge.add_track(segment(fixture.front, tip(a), tip(b)), None, None).unwrap();
    assert!(matches!(bridge.candidate_project(), Err(CommandError::InvalidParams(message)) if message.contains("separate unassigned")));
    assert_refused(session, &bridge);
    let mut retry = RoutingProposal::new(&query);
    for pad in [a, b] {
        retry.add_track(segment(fixture.front, tip(pad), Point { x_nm: pad.x_nm, y_nm: -5_000_000 }), None, None).unwrap();
    }
    session.apply_routing_proposal(&retry).unwrap();
}

#[derive(Debug, Default)]
struct EditLog(std::sync::Mutex<Vec<crate::edits::CommittedEdit>>);

impl crate::edits::EditObserver for EditLog {
    fn opened(&self, _: Arc<Project>) {}

    fn committed(&self, edit: crate::edits::CommittedEdit) {
        self.0.lock().unwrap().push(edit);
    }
}

#[test]
fn recovery_observes_only_committed_proposals_and_history() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let proposal = build_five_track_proposal(&fixture, &query);
    let log = Arc::new(EditLog::default());
    let session = &mut fixture.session;
    session.observe_edits(Some(log.clone()));
    proposal.check_overlay(&query).unwrap();
    proposal.check_drc().unwrap();
    session.apply_routing_proposal(&RoutingProposal::new(&query)).unwrap();
    let other_rules = session.clearance_query(target, 300_000).unwrap();
    assert_refused(session, &RoutingProposal::new(&other_rules));
    assert!(log.0.lock().unwrap().is_empty());
    let revision = session.apply_routing_proposal(&proposal).unwrap();
    assert!(matches!(session.apply_routing_proposal(&proposal), Err(CommandError::StaleRevision { .. })));
    {
        let events = log.0.lock().unwrap();
        assert_eq!(events.len(), 1);
        let edit = &events[0];
        assert_eq!(edit.command, "pcb.apply_routing_proposal");
        assert!(crate::command(&edit.command).is_none());
        assert_eq!(edit.revision, revision);
        assert!(Arc::ptr_eq(&edit.project, &session.snapshot().unwrap()));
        assert_eq!(edit.params["target"], json!(target));
        assert_eq!(edit.params["expected_revision"], query.authority().revision());
        assert_eq!(edit.params["tracks"], json!(proposal.tracks().collect::<Vec<_>>()));
        assert_eq!(edit.params["vias"], json!(proposal.vias().collect::<Vec<_>>()));
    }
    for (index, command) in ["edit.undo", "edit.redo"].into_iter().enumerate() {
        session.apply(command, &json!({})).unwrap();
        let events = log.0.lock().unwrap();
        assert_eq!(events.len(), index + 2);
        let edit = events.last().unwrap();
        assert_eq!(edit.command, command);
        assert!(crate::command(&edit.command).is_some());
        assert_eq!(edit.revision, session.revision());
        assert!(Arc::ptr_eq(&edit.project, &session.snapshot().unwrap()));
    }
}

#[test]
fn shared_pour_revocation_after_preparation_rolls_back_publication() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let proposal = build_five_track_proposal(&fixture, &query);
    fixture.session.apply_routing_proposal(&proposal).unwrap();
    fixture.session.apply("edit.undo", &json!({})).unwrap();
    let snapshot = fixture.session.snapshot().unwrap();
    let bytes = encode_documents(snapshot.clone()).unwrap();
    let mut other = Session::default();
    other.open_snapshot(snapshot.clone());
    let log = Arc::new(EditLog::default());
    fixture.session.observe_edits(Some(log.clone()));
    for refresh in [false, true] {
        let query = fixture.session.clearance_query(target, 200_000).unwrap();
        let proposal = build_five_track_proposal(&fixture, &query);
        let session = &mut fixture.session;
        let current = session.revision();
        let history = (session.undo.len(), session.redo.len());
        assert!(history.0 > 0 && history.1 > 0);
        // Interleave the second session deterministically after both DRC passes.
        let result = session.apply_routing_proposal_checked(&proposal, || {
            if refresh {
                other.prepare_zone_fill(target, true).unwrap();
            }
        });
        if !refresh {
            assert_eq!(result.unwrap(), current + 1);
            session.apply("edit.undo", &json!({})).unwrap();
            log.0.lock().unwrap().clear();
            continue;
        }
        assert_eq!(result, Err(CommandError::StaleRevision { current }));
        assert_eq!(session.revision(), current);
        assert_eq!((session.undo.len(), session.redo.len()), history);
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
        assert!(log.0.lock().unwrap().is_empty());
        session.apply("edit.redo", &json!({})).unwrap();
        assert_eq!(session.project().unwrap().board.tracks.len(), 5);
    }
}

#[test]
fn census_gate_rechecks_shared_pour_before_acceptance() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let proposal = build_five_track_proposal(&fixture, &query);
    fixture.session.apply_routing_proposal(&proposal).unwrap();
    fixture.session.apply("edit.undo", &json!({})).unwrap();
    let snapshot = fixture.session.snapshot().unwrap();
    let mut other = Session::default();
    other.open_snapshot(snapshot.clone());
    let log = Arc::new(EditLog::default());
    fixture.session.observe_edits(Some(log.clone()));
    for empty in [false, true] {
        let query = fixture.session.clearance_query(target, 200_000).unwrap();
        let proposal = if empty { RoutingProposal::new(&query) } else { build_five_track_proposal(&fixture, &query) };
        let session = &mut fixture.session;
        let current = session.revision();
        let history = (session.undo.len(), session.redo.len());
        let mut refreshed = None;
        // Interleave a repour at the end of a successful traversal, before accepting its proof.
        let result = session.apply_routing_proposal_inner(
            &proposal,
            || {
                other.prepare_zone_fill(target, true).unwrap();
                refreshed = Some(snapshot.fill_authority());
            },
            |prepared| prepared,
        );
        assert_eq!(result, Err(CommandError::StaleRevision { current }));
        assert_eq!(session.revision(), current);
        assert_eq!((session.undo.len(), session.redo.len()), history);
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
        assert!(Arc::ptr_eq(&refreshed.unwrap(), &snapshot.fill_authority()));
        assert!(!query.authority().fill_is_current());
        assert!(log.0.lock().unwrap().is_empty());
    }
    fixture.session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(fixture.session.project().unwrap().board.tracks.len(), 5);
}

#[test]
fn preview_refuses_revoked_pour_authority_even_after_refill() {
    use crate::board::{fill, track::tests::view, zones::Connection};
    let mut session = fill::tests::fixture(Connection::Solid, 0);
    let board = view(&session);
    board.fill_for_check().unwrap();
    let query = session.clearance_query(board.target, 200_000).unwrap();
    let proposal = RoutingProposal::new(&query);
    proposal.check_drc().unwrap();
    assert!(proposal.check_overlay(&query).unwrap().is_clean());
    for command in [fill::UNFILL_ZONES, fill::REFILL_ZONES] {
        session.execute(command, &json!({})).unwrap();
        let before = view(&session).completed_zone_fill();
        assert!(matches!(proposal.populate_overlay(&query), Err(CommandError::Unavailable(_))));
        assert!(matches!(proposal.check_overlay(&query), Err(CommandError::Unavailable(_))));
        assert!(matches!(proposal.check_drc(), Err(CommandError::Unavailable(_))));
        assert!(matches!(proposal.candidate_project(), Err(CommandError::Unavailable(_))));
        let after = view(&session).completed_zone_fill();
        if let Some((generation, fill)) = before {
            let (current, retained) = after.unwrap();
            assert_eq!(generation, current);
            assert!(Arc::ptr_eq(&fill, &retained));
        } else {
            assert!(after.is_none());
        }
    }
}

/// Build a fixture with existing locked track, locked via, zone, outline and two connected nets,
/// plus one clean proposal on net 1 that leaves all existing copper untouched.
fn census_gate_fixture() -> (BoardFixture, Uuid, Uuid, Uuid) {
    use crate::board::zones::ADD_ZONE;

    let mut fixture = build_routing_fixture(true);
    let target = fixture.session.project().unwrap().board_target().unwrap();

    // Existing locked track and locked through via on net 2 (pad_a_other).
    let stub_end = Point { x_nm: fixture.pad_a_other.x_nm, y_nm: -4_000_000 };
    fixture
        .session
        .apply(
            ADD_TRACKS,
            &json!({
                "board": fixture.board,
                "layer": fixture.front,
                "width_nm": DEFAULT_WIDTH_NM,
                "points": [fixture.pad_a_other, stub_end],
                "expected_revision": fixture.session.revision(),
            }),
        )
        .unwrap();
    fixture
        .session
        .apply(
            crate::ADD_VIA,
            &json!({
                "board": fixture.board,
                "at": stub_end,
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "expected_revision": fixture.session.revision(),
            }),
        )
        .unwrap();
    let locked_track = fixture.session.project().unwrap().board.tracks[0].id;
    let locked_via = fixture.session.project().unwrap().board.vias[0].id;
    fixture
        .session
        .apply(
            SET_COPPER_LOCKED,
            &json!({
                "board": fixture.board,
                "tracks": [locked_track],
                "vias": [locked_via],
                "locked": true,
                "expected_revision": fixture.session.revision(),
            }),
        )
        .unwrap();

    // Authored copper zone on net 2 well clear of the net-1 route.
    let initial = fixture.session.clearance_query(target, 200_000).unwrap();
    let other_pad_idx = RoutingProposal::source_index_at(&initial, fixture.front, fixture.pad_a_other).unwrap();
    let other_pad_name = &initial.objects()[other_pad_idx].name;
    let net2 = fixture.session.project().unwrap().board_view(target).unwrap().net_class_target_for_copper(other_pad_name).unwrap().unwrap();
    let zone_points = [
        Point { x_nm: -9_000_000, y_nm: -9_000_000 },
        Point { x_nm: -5_000_000, y_nm: -9_000_000 },
        Point { x_nm: -5_000_000, y_nm: -5_000_000 },
        Point { x_nm: -9_000_000, y_nm: -5_000_000 },
    ];
    fixture
        .session
        .apply(
            ADD_ZONE,
            &json!({
                "board": fixture.board,
                "layer": fixture.back,
                "target": net2,
                "points": zone_points,
                "expected_revision": fixture.session.revision(),
            }),
        )
        .unwrap();
    let zone_id = fixture.session.project().unwrap().board.zones[0].id;
    (fixture, locked_track, locked_via, zone_id)
}

#[test]
fn census_gate_proves_existing_copper_untouched_across_apply_undo_redo_and_reopen() {
    let (mut fixture, locked_track, locked_via, _zone_id) = census_gate_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let before_rev = fixture.session.revision();
    let before_census = fixture.session.snapshot_census(target).unwrap().census;
    let before_bytes = encode_documents(fixture.session.snapshot().unwrap()).unwrap();

    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let proposal = build_five_track_proposal(&fixture, &query);
    let applied = fixture.session.apply_routing_proposal_with_census(&proposal).unwrap();
    assert_eq!(applied.revision, before_rev + 1);
    assert_eq!(applied.census.before, before_census);
    assert_eq!(applied.census.after, fixture.session.snapshot_census(target).unwrap().census);
    assert_eq!(applied.census.added_tracks, 5);
    assert_eq!(applied.census.added_vias, 2);
    assert_eq!(applied.census.preserved_arcs, 0);

    // Non-track/non-via digests and lock counts stay identical.
    assert_eq!(applied.census.after.digests.footprints, before_census.digests.footprints);
    assert_eq!(applied.census.after.digests.drawings, before_census.digests.drawings);
    assert_eq!(applied.census.after.digests.zones, before_census.digests.zones);
    assert_eq!(applied.census.after.locked, before_census.locked);
    assert_eq!(applied.census.after.locked.tracks, 1);
    assert_eq!(applied.census.after.locked.vias, 1);

    // Only track (+5) and via (+2) counts advance; existing locked records stay identical.
    assert_eq!(applied.census.after.by_kind.tracks, before_census.by_kind.tracks + 5);
    assert_eq!(applied.census.after.by_kind.vias, before_census.by_kind.vias + 2);
    assert_eq!(applied.census.after.by_kind.footprints, before_census.by_kind.footprints);
    assert_eq!(applied.census.after.by_kind.pads, before_census.by_kind.pads);
    assert_eq!(applied.census.after.by_kind.drawings, before_census.by_kind.drawings);
    assert_eq!(applied.census.after.by_kind.zones, before_census.by_kind.zones);
    assert_eq!(applied.census.after.by_net[&fixture.net_name].tracks, before_census.by_net[&fixture.net_name].tracks + 5);
    assert_eq!(applied.census.after.by_net[&fixture.net_name].vias, before_census.by_net[&fixture.net_name].vias + 2);
    assert_eq!(applied.census.after.unresolved, before_census.unresolved);
    let board = &fixture.session.project().unwrap().board;
    assert!(board.tracks.iter().any(|track| track.id == locked_track && track.locked));
    assert!(board.vias.iter().any(|via| via.id == locked_via && via.locked));

    // One undo restores the exact pre-apply census content and serialized project bytes.
    fixture.session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(fixture.session.snapshot().unwrap()).unwrap(), before_bytes);
    let undone = fixture.session.snapshot_census(target).unwrap().census;
    assert_eq!(undone.by_kind, before_census.by_kind);
    assert_eq!(undone.by_layer, before_census.by_layer);
    assert_eq!(undone.by_net, before_census.by_net);
    assert_eq!(undone.unresolved, before_census.unresolved);
    assert_eq!(undone.locked, before_census.locked);
    assert_eq!(undone.digests, before_census.digests);

    // Redo restores the exact post-apply census and digests.
    fixture.session.apply("edit.redo", &json!({})).unwrap();
    let redone = fixture.session.snapshot_census(target).unwrap().census;
    assert_eq!(redone.by_kind, applied.census.after.by_kind);
    assert_eq!(redone.by_layer, applied.census.after.by_layer);
    assert_eq!(redone.by_net, applied.census.after.by_net);
    assert_eq!(redone.unresolved, applied.census.after.unresolved);
    assert_eq!(redone.locked, applied.census.after.locked);
    assert_eq!(redone.digests, applied.census.after.digests);

    // Save and reopen preserves the exact accepted census and refuses replaying the old proposal.
    let saved = encode_documents(fixture.session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    let reopened_census = reopened.snapshot_census(target).unwrap().census;
    assert_eq!(reopened_census.by_kind, applied.census.after.by_kind);
    assert_eq!(reopened_census.by_layer, applied.census.after.by_layer);
    assert_eq!(reopened_census.by_net, applied.census.after.by_net);
    assert_eq!(reopened_census.unresolved, applied.census.after.unresolved);
    assert_eq!(reopened_census.locked, applied.census.after.locked);
    assert_eq!(reopened_census.digests, applied.census.after.digests);
    assert_eq!(reopened.apply_routing_proposal_with_census(&proposal), Err(CommandError::StaleRevision { current: reopened.revision() }));
    assert_eq!(reopened.snapshot_census(target).unwrap().census, reopened_census);
}

#[test]
fn census_gate_preserves_and_guards_existing_circular_arcs_across_apply() {
    use crate::board::arc::{ArcTrack, Direction};

    let mut fixture = routing_fixture();
    let mut project = fixture.session.project().unwrap().clone();
    let target = project.board_target().unwrap();
    let arc = ArcTrack {
        id: fresh_id().unwrap(),
        layer: fixture.front,
        width_nm: DEFAULT_WIDTH_NM,
        center: Point { x_nm: 6_000_000, y_nm: -5_000_000 },
        start: Point { x_nm: 5_000_000, y_nm: -5_000_000 },
        end: Point { x_nm: 7_000_000, y_nm: -5_000_000 },
        direction: Direction::Clockwise,
    };
    Arc::make_mut(&mut project.board).arcs.push(arc.clone());
    fixture.session.open_snapshot(Arc::new(project));

    let before_snapshot = fixture.session.snapshot().unwrap();
    let before_rev = fixture.session.revision();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let proposal = build_five_track_proposal(&fixture, &query);

    // Mutating or dropping an existing circular arc during publication must roll back cleanly.
    type Tamper = Box<dyn FnOnce(&mut Project)>;
    let arc_tampers: [Tamper; 2] = [
        Box::new(|project| {
            Arc::make_mut(&mut project.board).arcs[0].direction = Direction::Counterclockwise;
        }),
        Box::new(|project| {
            Arc::make_mut(&mut project.board).arcs.clear();
        }),
    ];
    for tamper in arc_tampers {
        let err = fixture.session.apply_routing_proposal_with_prepared_transform(&proposal, tamper).unwrap_err();
        assert!(matches!(err, CommandError::Unavailable(ref msg) if msg.contains("circular arc")), "unexpected error: {err:?}");
        assert_eq!(fixture.session.revision(), before_rev);
        assert!(Arc::ptr_eq(&before_snapshot, &fixture.session.snapshot().unwrap()));
        assert_eq!(fixture.session.project().unwrap().board.arcs, std::slice::from_ref(&arc));
    }

    // Untampered apply succeeds and proves the arc stayed unchanged by SHA-256 digest.
    let applied = fixture.session.apply_routing_proposal_with_census(&proposal).unwrap();
    assert_eq!(applied.census.preserved_arcs, 1);
    assert_eq!(applied.census.arcs_digest.len(), 64);
    assert!(applied.census.arcs_digest.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    assert_eq!(applied.census.added_tracks, 5);
    assert_eq!(applied.census.added_vias, 2);
    assert_eq!(fixture.session.project().unwrap().board.arcs, [arc]);
}

#[test]
fn census_gate_catches_and_rolls_back_tampering_without_partial_edits() {
    use crate::board::{teardrop, zones::Hatch};

    let (mut fixture, locked_track, locked_via, _zone_id) = census_gate_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query_initial = fixture.session.clearance_query(target, 200_000).unwrap();
    let proposal_initial = build_five_track_proposal(&fixture, &query_initial);
    // Create a redo stack entry so rollback must also preserve existing undo and redo history.
    fixture.session.apply_routing_proposal(&proposal_initial).unwrap();
    fixture.session.apply("edit.undo", &json!({})).unwrap();

    let log = Arc::new(EditLog::default());
    fixture.session.observe_edits(Some(log.clone()));

    let before_rev = fixture.session.revision();
    let before_snapshot = fixture.session.snapshot().unwrap();
    let before_census = fixture.session.snapshot_census(target).unwrap().census;
    let before_bytes = encode_documents(before_snapshot.clone()).unwrap();
    let before_history = (fixture.session.undo.len(), fixture.session.redo.len());
    assert!(before_history.0 > 0 && before_history.1 > 0);

    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let proposal = build_five_track_proposal(&fixture, &query);
    let proposed_track_id = proposal.tracks().next().unwrap().id;
    let proposed_via_id = proposal.vias().next().unwrap().id;
    let front = fixture.front;

    type Tamper = Box<dyn FnOnce(&mut Project)>;
    let cases: Vec<(&str, Tamper)> = vec![
        (
            "mutate existing track geometry",
            Box::new(move |project| {
                let track = Arc::make_mut(&mut project.board).tracks.iter_mut().find(|t| t.id == locked_track).unwrap();
                track.end.y_nm -= 1;
            }),
        ),
        (
            "unlock existing locked track",
            Box::new(move |project| {
                let track = Arc::make_mut(&mut project.board).tracks.iter_mut().find(|t| t.id == locked_track).unwrap();
                track.locked = false;
            }),
        ),
        (
            "delete existing track",
            Box::new(move |project| {
                Arc::make_mut(&mut project.board).tracks.retain(|t| t.id != locked_track);
            }),
        ),
        (
            "mutate existing locked via",
            Box::new(move |project| {
                let via = Arc::make_mut(&mut project.board).vias.iter_mut().find(|v| v.id == locked_via).unwrap();
                via.locked = false;
            }),
        ),
        (
            "mutate existing footprint",
            Box::new(move |project| {
                let footprint = &mut Arc::make_mut(&mut project.board).footprints_mut()[0];
                footprint.locked = !footprint.locked;
            }),
        ),
        (
            "mutate existing drawing",
            Box::new(move |project| {
                let drawings = Arc::make_mut(&mut project.board).drawings.as_mut().unwrap();
                drawings.items[0].points[0].x_nm -= 1;
            }),
        ),
        (
            "mutate existing zone",
            Box::new(move |project| {
                Arc::make_mut(&mut project.board).zones[0].options.priority += 1;
            }),
        ),
        (
            "mutate existing zone hatch",
            Box::new(move |project| {
                let hatch = Hatch { line_width_nm: 300_000, gap_nm: 500_000, angle_mdeg: 45_000 };
                Arc::make_mut(&mut project.board).zones[0].options.hatch = Some(hatch);
            }),
        ),
        (
            "inject undeclared extra track",
            Box::new(move |project| {
                Arc::make_mut(&mut project.board).tracks.push(Track {
                    id: Uuid::from_u128(0xdead_beef_0001),
                    locked: false,
                    layer: front,
                    width_nm: DEFAULT_WIDTH_NM,
                    start: Point { x_nm: 0, y_nm: -8_000_000 },
                    end: Point { x_nm: 1_000_000, y_nm: -8_000_000 },
                });
            }),
        ),
        (
            "drop declared proposed track",
            Box::new(move |project| {
                Arc::make_mut(&mut project.board).tracks.retain(|t| t.id != proposed_track_id);
            }),
        ),
        (
            "alter declared proposed track width",
            Box::new(move |project| {
                let track = Arc::make_mut(&mut project.board).tracks.iter_mut().find(|t| t.id == proposed_track_id).unwrap();
                track.width_nm += 1;
            }),
        ),
        (
            "inject undeclared extra via",
            Box::new(move |project| {
                Arc::make_mut(&mut project.board).vias.push(Via {
                    id: Uuid::from_u128(0xdead_beef_0002),
                    net_assignment: None,
                    locked: false,
                    stitch_group: None,
                    protection: None,
                    span: None,
                    at: Point { x_nm: 0, y_nm: -7_000_000 },
                    diameter_nm: 600_000,
                    drill_nm: 300_000,
                    test_points: Default::default(),
                });
            }),
        ),
        (
            "drop declared proposed via",
            Box::new(move |project| {
                Arc::make_mut(&mut project.board).vias.retain(|v| v.id != proposed_via_id);
            }),
        ),
        (
            "inject unsupported teardrop",
            Box::new(move |project| {
                Arc::make_mut(&mut project.board).teardrops.push(teardrop::Record {
                    id: Uuid::from_u128(0xdead_beef_0003),
                    via: locked_via,
                    track: locked_track,
                    parameters: teardrop::Parameters {
                        length: teardrop::Length::Percent(20),
                        max_length_nm: None,
                        width_pct: 100,
                        max_width_nm: None,
                    },
                });
            }),
        ),
        (
            "drop accepted baseline net membership",
            Box::new(move |project| {
                if let Some(baseline) = Arc::make_mut(&mut project.board).baseline.as_mut() {
                    Arc::make_mut(baseline).nets.clear();
                }
            }),
        ),
    ];

    for (label, tamper) in cases {
        let err = fixture.session.apply_routing_proposal_with_prepared_transform(&proposal, tamper).unwrap_err();
        assert!(matches!(err, CommandError::Unavailable(_)), "case `{label}` expected Unavailable, got {err:?}");
        assert_eq!(fixture.session.revision(), before_rev, "case `{label}` advanced revision");
        assert!(Arc::ptr_eq(&before_snapshot, &fixture.session.snapshot().unwrap()), "case `{label}` mutated live snapshot");
        assert_eq!((fixture.session.undo.len(), fixture.session.redo.len()), before_history, "case `{label}` corrupted history stacks");
        assert!(log.0.lock().unwrap().is_empty(), "case `{label}` emitted committed edit");
        assert_eq!(fixture.session.snapshot_census(target).unwrap().census, before_census, "case `{label}` changed live census");
        assert_eq!(encode_documents(fixture.session.snapshot().unwrap()).unwrap(), before_bytes, "case `{label}` changed project bytes");
    }

    // Retry with the untampered proposal succeeds cleanly after all rolled-back attempts.
    let applied = fixture.session.apply_routing_proposal_with_census(&proposal).unwrap();
    assert_eq!(applied.revision, before_rev + 1);
    assert_eq!(applied.census.before, before_census);
    assert_eq!(applied.census.added_tracks, 5);
    assert_eq!(applied.census.added_vias, 2);
    assert_eq!(log.0.lock().unwrap().len(), 1);
}

#[test]
fn census_gate_handles_empty_proposal_and_readonly_or_stale_refusals() {
    let mut fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let before_rev = fixture.session.revision();
    let before_snapshot = fixture.session.snapshot().unwrap();
    let before_census = fixture.session.snapshot_census(target).unwrap().census;

    let query = fixture.session.clearance_query(target, 200_000).unwrap();
    let empty = RoutingProposal::new(&query);
    let report = fixture.session.apply_routing_proposal_with_census(&empty).unwrap();
    assert_eq!(report.revision, before_rev);
    assert_eq!(report.census.before, before_census);
    assert_eq!(report.census.after, before_census);
    assert_eq!(report.census.added_tracks, 0);
    assert_eq!(report.census.added_vias, 0);
    assert!(Arc::ptr_eq(&before_snapshot, &fixture.session.snapshot().unwrap()));

    // Read-only sessions cannot apply proposals and leave census untouched.
    let mut readonly = Session::with_scope(crate::SessionScope::ReadOnly);
    readonly.open_snapshot(before_snapshot.clone());
    let ro_query = readonly.clearance_query(target, 200_000).unwrap();
    let ro_proposal = build_five_track_proposal(&fixture, &ro_query);
    assert!(readonly.apply_routing_proposal_with_census(&ro_proposal).is_err());
    assert_eq!(readonly.snapshot_census(target).unwrap().census.digests, before_census.digests);
    assert!(Arc::ptr_eq(&before_snapshot, &readonly.snapshot().unwrap()));
}

#[test]
fn proposal_track_and_via_caps_report_named_limits() {
    let fixture = routing_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let query = fixture.session.clearance_query(target, 200_000).unwrap();

    let mut track_full = RoutingProposal::new(&query);
    track_full.existing_tracks = track::MAX_TRACKS;
    let err = track_full
        .add_track(
            Track {
                id: fresh_id().unwrap(),
                locked: false,
                layer: fixture.front,
                width_nm: DEFAULT_WIDTH_NM,
                start: fixture.pad_a,
                end: Point { x_nm: fixture.pad_a.x_nm, y_nm: 3_000_000 },
            },
            None,
            None,
        )
        .unwrap_err();
    assert_eq!(err, CommandError::InvalidParams(format!("limit tracks ({}) exceeded: count {}", track::MAX_TRACKS, track::MAX_TRACKS + 1)));

    let mut via_full = RoutingProposal::new(&query);
    via_full.existing_vias = track::MAX_VIAS;
    let err = via_full
        .add_via(
            Via {
                id: fresh_id().unwrap(),
                net_assignment: None,
                locked: false,
                stitch_group: None,
                protection: None,
                span: None,
                at: Point { x_nm: fixture.pad_a.x_nm, y_nm: 3_000_000 },
                diameter_nm: DEFAULT_VIA_DIAMETER_NM,
                drill_nm: DEFAULT_VIA_DRILL_NM,
                test_points: Default::default(),
            },
            None,
            None,
        )
        .unwrap_err();
    assert_eq!(err, CommandError::InvalidParams(format!("limit vias ({}) exceeded: count {}", track::MAX_VIAS, track::MAX_VIAS + 1)));
}
