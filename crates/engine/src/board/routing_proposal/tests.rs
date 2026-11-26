//! Done tests for reviewable routing proposals over the disposable clearance overlay.

use super::*;
use crate::{
    ADD_DRAWING, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition,
        setup::{LayerPurpose, Side},
        track::{DEFAULT_VIA_DIAMETER_NM, DEFAULT_VIA_DRILL_NM, DEFAULT_WIDTH_NM, Track, Via},
        update::INITIALIZE_BASELINE,
    },
    fresh_id,
};
use serde_json::json;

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
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Proposal fixture","create_board":true})).unwrap();
    for index in 0..2 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = definition::basic_components("resistor-0402").unwrap();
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
                    "x_nm": index as i64 * 12_000_000,
                    "y_nm": 0,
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
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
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
    let fixture = routing_fixture();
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
}
