use super::*;
use crate::{
    Session,
    board::{
        drc::{
            Kind, Page,
            short_tests::{Bridge, bridged_split},
        },
        track::{
            ADD_TRACKS, ADD_VIA, DEFAULT_VIA_DIAMETER_NM, DEFAULT_VIA_DRILL_NM, DELETE_TRACKS, MOVE_TRACKS,
            tests::{copper_layers, routed_fixture, view},
        },
    },
    persistence::encode_documents,
    schematic::Point,
};
use serde_json::{Value, json};
use uuid::Uuid;

fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

fn point(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn add_track(session: &mut Session, layer: Uuid, y: i64) -> Uuid {
    let old: BTreeSet<_> = view(session).tracks().iter().map(|track| track.id).collect();
    apply(session, ADD_TRACKS, json!({"layer": layer, "width_nm": 250_000, "points": [point(80_000_000, y), point(84_000_000, y)]}));
    view(session).tracks().iter().find(|track| !old.contains(&track.id)).unwrap().id
}

fn capture(session: &Session) -> ClearanceQuery {
    session.clearance_query(view(session).target, 200_000).unwrap()
}

/// Compare the ordered findings and exact counts, not merely the total or a subset of the keys.
fn assert_matches_full(check: &CopperCheck, session: &Session, context: &str) {
    let view = view(session);
    let rules = check.authority().rules().clone();
    let full = view.check_design_resolved(rules.clone(), Page::default());
    assert_eq!(full.total, full.violations.len(), "oracle fixture exceeds the full report's shared page");
    let mut expected = Findings::default();
    for finding in full.violations.into_iter().filter(|finding| matches!(finding.kind, Kind::Clearance | Kind::Short)) {
        expected.push(finding);
    }
    let expected = expected.finish(view, rules, full.class_rules);
    assert_eq!(check.report(), &expected, "{context}");
    assert!(check.authority().is_current(session), "{context}");
}

/// Replay a fixed pseudorandom sequence of legal edits, covering issues entering and leaving
/// both a via-to-track clearance and a track-to-track clearance without falling back to full.
#[test]
fn two_hundred_track_and_via_moves_match_full_design_check() {
    const WIDTH: i64 = 250_000;
    let mut session = routed_fixture();
    let baseline = CopperCheck::new(capture(&session)).unwrap();
    let unchanged = baseline.report().counts.get(&Kind::Clearance).copied().unwrap_or_default();
    let front = copper_layers(&session)[0];
    let fixed_via_y = 80_000_000;
    let fixed_track_y = 90_000_000;
    add_track(&mut session, front, fixed_via_y);
    add_track(&mut session, front, fixed_track_y);
    let via_base = fixed_via_y + DEFAULT_VIA_DIAMETER_NM / 2 + WIDTH / 2;
    let track_base = fixed_track_y + WIDTH;
    let mut ys = [via_base + 100_000, track_base + 600_000];
    apply(
        &mut session,
        ADD_VIA,
        json!({"at": point(82_000_000, ys[0]), "via_diameter_nm": DEFAULT_VIA_DIAMETER_NM, "via_drill_nm": DEFAULT_VIA_DRILL_NM}),
    );
    let via = view(&session).vias().iter().find(|via| via.at == point(82_000_000, ys[0])).unwrap().id;
    let track = add_track(&mut session, front, ys[1]);
    let mut check = CopperCheck::new(capture(&session)).unwrap();
    assert_matches_full(&check, &session, "initial check");

    let mut seed = 0x38bf_12a7_u32;
    let mut reached = BTreeSet::new();
    for step in 0..200 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let slot = ((seed >> 16) & 1) as usize;
        let base = [via_base, track_base][slot];
        // Keep the candidates clear of contact and alternate between violating and clean gaps.
        let gap = if ys[slot] - base < 200_000 { 500_000 + i64::from(seed % 50_000) } else { 80_000 + i64::from(seed % 50_000) };
        let next = base + gap;
        let dy = next - ys[slot];
        let mut params = json!({"dx_nm": 0, "dy_nm": dy});
        if slot == 0 {
            params["vias"] = json!([via]);
        } else {
            params["tracks"] = json!([track]);
        }
        apply(&mut session, MOVE_TRACKS, params);
        ys[slot] = next;
        let expected = ys.iter().zip([via_base, track_base]).filter(|(y, base)| **y - *base < 200_000).count();
        reached.insert(expected);
        let query = capture(&session);
        assert!(recheck(&check, &query, view(&session)).is_some(), "step {step} should reuse prior findings");
        check.update(query).unwrap();
        assert_matches_full(&check, &session, &format!("step {step}, slot {slot}, dy {dy}"));
        assert_eq!(check.report().counts.get(&Kind::Clearance).copied().unwrap_or_default(), unchanged + expected, "step {step}");
    }
    assert_eq!(reached, BTreeSet::from([0, 1, 2]));
}

/// Removing a bridge via clears the entire short, not merely findings whose marker is nearby.
/// Undo restores the same island and the same finding through the incremental path.
#[test]
fn split_short_discards_island_finding_and_undo_restores_it() {
    let mut session = bridged_split(Bridge::Vias);
    let mut check = CopperCheck::new(capture(&session)).unwrap();
    assert_matches_full(&check, &session, "connected bridge");
    let original = check.report().violations.iter().find(|finding| finding.kind == Kind::Short).unwrap().clone();
    assert!(original.items.len() > 3);
    let via = view(&session).vias()[0].id;
    assert!(original.items.contains(&via.to_string()));
    apply(&mut session, DELETE_TRACKS, json!({"vias": [via]}));
    let query = capture(&session);
    assert!(recheck(&check, &query, view(&session)).is_some());
    check.update(query).unwrap();
    assert_matches_full(&check, &session, "removed bridge via");
    assert!(!check.report().counts.contains_key(&Kind::Short));

    session.apply("edit.undo", &json!({})).unwrap();
    let query = capture(&session);
    assert!(recheck(&check, &query, view(&session)).is_some());
    check.update(query).unwrap();
    assert_matches_full(&check, &session, "restored bridge via");
    assert!(check.report().violations.contains(&original));
}

/// A new rule request on the same geometry cannot reuse old spacing; a foreign capture cannot
/// replace the result or mutate the open project.
#[test]
fn rule_change_rebuilds_and_foreign_capture_leaves_result_unchanged() {
    let source = routed_fixture();
    let foreign = routed_fixture();
    let mut check = CopperCheck::new(capture(&source)).unwrap();
    let revision = source.revision();
    let bytes = encode_documents(source.snapshot().unwrap()).unwrap();
    let query = source.clearance_query(view(&source).target, 650_000).unwrap();
    assert!(recheck(&check, &query, view(&source)).is_none());
    check.update(query).unwrap();
    assert_eq!(check.report().rules.clearance_nm, 650_000);
    assert_matches_full(&check, &source, "changed request");
    let saved = check.report().clone();
    assert!(matches!(check.update(capture(&foreign)), Err(CommandError::InvalidParams(_))));
    assert_eq!(check.report(), &saved);
    assert_eq!(source.revision(), revision);
    assert_eq!(encode_documents(source.snapshot().unwrap()).unwrap(), bytes);
}

/// Refuse both kinds of partial capture, even when the source legitimately owns a known short.
#[test]
fn same_session_projections_cannot_replace_current_short_findings() {
    let mut session = bridged_split(Bridge::Vias);
    let bridge = view(&session).vias()[0].id;
    apply(&mut session, DELETE_TRACKS, json!({"vias": [bridge]}));
    session.apply("edit.undo", &json!({})).unwrap();
    let snapshot = session.snapshot().unwrap();
    let bytes = encode_documents(snapshot.clone()).unwrap();
    let history = (session.undo.len(), session.redo.len());
    assert!(history.0 > 0 && history.1 > 0);
    let mut check = CopperCheck::new(capture(&session)).unwrap();
    assert_matches_full(&check, &session, "canonical short");
    let report = check.report().clone();
    assert_eq!(report.counts.get(&Kind::Short), Some(&1));
    let revision = check.authority().revision();
    let target = view(&session).target;
    let routing = || {
        let query = capture(&session);
        query.with_objects(query.objects().to_vec()).unwrap()
    };
    let teardrop = || session.teardrop_base_query(target).unwrap();
    for (for_new, for_update) in [(routing(), routing()), (teardrop(), teardrop())] {
        assert!(for_new.authority().is_current(&session));
        assert!(for_update.authority().is_current(&session));
        assert!(matches!(CopperCheck::new(for_new), Err(CommandError::InvalidParams(_))));
        assert!(matches!(check.update(for_update), Err(CommandError::InvalidParams(_))));
        assert_eq!(check.report(), &report);
        assert_eq!(check.authority().revision(), revision);
        assert!(check.authority().is_current(&session));
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);
        let after = session.snapshot().unwrap();
        assert!(Arc::ptr_eq(&after, &snapshot));
        assert_eq!(encode_documents(after).unwrap(), bytes);
    }
}

/// The ordinary linear query accepts a legally authored zone's board, but the incremental
/// checker refuses it without replacing its prior result or changing the open project.
#[test]
fn zone_board_cannot_start_or_replace_copper_report() {
    let mut session = routed_fixture();
    let mut check = CopperCheck::new(capture(&session)).unwrap();
    let previous = check.report().clone();
    let authority = check.authority().clone();
    assert!(authority.is_current(&session));
    let target = view(&session).target;
    let layer = copper_layers(&session)[0];
    let registry = session.project().unwrap().inspect_net_registry().unwrap();
    let anchor = &registry["nets"][0]["anchor"];
    assert!(!anchor.is_null(), "fixture needs a live schematic net");
    let revision = session.revision();
    assert!(view(&session).zones().is_empty());
    apply(
        &mut session,
        crate::board::zones::ADD_ZONE,
        json!({"board": target.board, "target": {"kind": "derived", "anchor": anchor}, "layer": layer, "points": [
            point(80_000_000, 80_000_000), point(85_000_000, 80_000_000),
            point(85_000_000, 85_000_000), point(80_000_000, 85_000_000)
        ]}),
    );
    assert_eq!(session.revision(), revision + 1);
    let zones = view(&session).zones();
    assert_eq!(zones.len(), 1);
    assert_eq!(zones[0].layers, vec![layer]);
    assert_eq!(view(&session).zone_net_state(zones[0].net), "active");
    // Leave a meaningful Redo entry as well as the committed zone's Undo entry.
    add_track(&mut session, layer, 90_000_000);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&session).zones().len(), 1);
    let snapshot = session.snapshot().unwrap();
    let bytes = encode_documents(snapshot.clone()).unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    assert!(history.0 > 0 && history.1 > 0);
    assert!(matches!(CopperCheck::new(capture(&session)), Err(CommandError::Unavailable(_))));
    assert!(matches!(check.update(capture(&session)), Err(CommandError::Unavailable(_))));
    assert_eq!(check.report(), &previous);
    assert!(check.authority().same_open_board(&authority));
    assert_eq!(check.authority().revision(), authority.revision());
    assert_eq!(check.authority().rules(), authority.rules());
    assert_eq!(check.authority().clearance_nm(), authority.clearance_nm());
    assert!(!check.authority().is_current(&session));
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
    let after = session.snapshot().unwrap();
    assert!(Arc::ptr_eq(&after, &snapshot));
    assert_eq!(encode_documents(after).unwrap(), bytes);
}

/// Canonical clearance queries include circular copper, while incremental copper DRC still
/// refuses arc boards without replacing its prior result or changing the open project.
#[test]
fn circular_copper_cannot_start_or_replace_copper_report() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};

    let mut session = routed_fixture();
    let mut check = CopperCheck::new(capture(&session)).unwrap();
    let previous = check.report().clone();
    let authority = check.authority().clone();
    assert!(authority.is_current(&session));
    let target = view(&session).target;
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa11c),
        layer: copper_layers(&session)[0],
        width_nm: 250_000,
        center: point(80_000_000, 80_000_000),
        start: point(85_000_000, 80_000_000),
        end: point(80_000_000, 85_000_000),
        direction: Direction::Clockwise,
    };
    apply(&mut session, SET_ARCS, json!({"board": target.board, "arcs": [arc]}));
    assert_eq!(view(&session).arc_tracks().len(), 1);
    // Leave a meaningful Redo entry as well as the committed arc's Undo entry.
    apply(&mut session, SET_ARCS, json!({"board": target.board, "arcs": []}));
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&session).arc_tracks().len(), 1);
    let snapshot = session.snapshot().unwrap();
    let bytes = encode_documents(snapshot.clone()).unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    assert!(history.0 > 0 && history.1 > 0);
    assert!(matches!(session.teardrop_base_query(target), Err(CommandError::Unavailable(_))));
    assert!(matches!(CopperCheck::new(capture(&session)), Err(CommandError::Unavailable(_))));
    assert!(matches!(check.update(capture(&session)), Err(CommandError::Unavailable(_))));
    assert_eq!(check.report(), &previous);
    assert!(check.authority().same_open_board(&authority));
    assert_eq!(check.authority().revision(), authority.revision());
    assert_eq!(check.authority().rules(), authority.rules());
    assert_eq!(check.authority().clearance_nm(), authority.clearance_nm());
    assert!(!check.authority().is_current(&session));
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
    let after = session.snapshot().unwrap();
    assert!(Arc::ptr_eq(&after, &snapshot));
    assert_eq!(encode_documents(after).unwrap(), bytes);
}

/// Removing one member of a listed isolated pair must recover an unlisted pair in a remote
/// cluster, where the edit would not otherwise dirty any tracks.
#[test]
fn deleting_from_truncated_page_recovers_unlisted_clearance() {
    use crate::INITIALIZE_BOARD_SETUP;

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2, "resolve_existing_footprints": true}));
    let front = copper_layers(&session)[0];
    let isolated = add_track(&mut session, front, 80_000_000);
    add_track(&mut session, front, 80_500_000);
    for (base, count) in [(120_000_000, 45), (180_000_000, 5)] {
        for row in 0..count {
            add_track(&mut session, front, base + row * 500_000);
        }
    }
    let capture = |session: &Session| session.clearance_query(view(session).target, 24_000_000).unwrap();
    let mut check = CopperCheck::new(capture(&session)).unwrap();
    let before = check.report().clone();
    assert_eq!(before.counts.get(&Kind::Clearance), Some(&1_001));
    assert_eq!(before.total, 1_001);
    assert_eq!(before.violations.len(), 1_000);
    let listed_track = isolated.to_string();
    assert!(before.violations.iter().any(|finding| finding.items.contains(&listed_track)));
    apply(&mut session, DELETE_TRACKS, json!({"tracks": [isolated]}));
    let fresh = CopperCheck::new(capture(&session)).unwrap();
    check.update(capture(&session)).unwrap();
    let after = check.report();
    assert_eq!(after.counts.get(&Kind::Clearance), Some(&1_000));
    assert_eq!(after.total, 1_000);
    assert_eq!(after.violations.len(), 1_000);
    assert!(after.violations.iter().any(|finding| !before.violations.contains(finding)));
    assert_eq!(after, fresh.report());
    assert!(check.authority().is_current(&session));
}

/// A schematic edit that mutates an authored sheet collection must invalidate incremental reuse
/// even though board-only edits reset derived sheet connectivity caches.
#[test]
fn schematic_net_label_edit_rebuilds_instead_of_reusing_stale_net_intent() {
    use crate::INITIALIZE_BOARD_SETUP;

    let mut session = crate::board::ratsnest::tests::fixture();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2, "resolve_existing_footprints": true}));
    let mut check = CopperCheck::new(capture(&session)).unwrap();
    let project = session.project().unwrap();
    let at = project.terminal_position(project.symbols[0].terminals()[1]).unwrap();
    apply(&mut session, crate::net_labels::ADD, json!({"name": "ACCEPTED", "style": "global", "x_nm": at.x_nm, "y_nm": at.y_nm}));
    let query = capture(&session);
    assert!(recheck(&check, &query, view(&session)).is_none());
    check.update(query).unwrap();
    assert_matches_full(&check, &session, "schematic global net label added");
}

/// Run one fixed saved-artifact edit with matched prepared inputs and alternate path order.
/// Timing output is diagnostic only; correctness, not wall time, is asserted.
#[cfg(not(target_family = "wasm"))]
#[test]
fn saved_reference_edit_matches_full_copper_check() {
    use crate::{board::view::BoardTarget, persistence::decode_packed};
    use std::time::Instant;

    let fixture: Value = serde_json::from_str(include_str!("../../../../../../tools/performance/fixtures/reference-v1.json")).unwrap();
    let target: BoardTarget = serde_json::from_value(fixture["board"].clone()).unwrap();
    let bytes: Vec<u8> = serde_json::from_value(fixture["project"].clone()).unwrap();
    let ns = |start: Instant| start.elapsed().as_nanos();
    for sample in 0..9 {
        let mut session = Session::default();
        session.open_snapshot(decode_packed(&bytes).unwrap().project);
        let board = session.project().unwrap().board_view(target).unwrap();
        let track = board.tracks()[0].id;
        let tracks = board.tracks().len();
        let vias = board.vias().len();
        let mut incremental = CopperCheck::new(session.clearance_query(target, 200_000).unwrap()).unwrap();
        // The same committed edit as the reference fixture's shared-edit replay.
        apply(&mut session, MOVE_TRACKS, json!({"board": target.board, "tracks": [track], "dx_nm": 0, "dy_nm": 100_000}));
        let start = Instant::now();
        let after = session.clearance_query(target, 200_000).unwrap();
        let prepare_ns = ns(start);
        let objects = after.objects().len();
        let full_input = after.chain_source();
        let prior = incremental.query.chain_source();
        let prior_report = incremental.report().clone();
        let run_full = || {
            let start = Instant::now();
            let check = CopperCheck::new(full_input).unwrap();
            (check, ns(start))
        };
        let run_incremental = || {
            let start = Instant::now();
            incremental.update(after).unwrap();
            ns(start)
        };
        let ((full, full_ns), incremental_ns) = if sample % 2 == 0 {
            (run_full(), run_incremental())
        } else {
            let elapsed = run_incremental();
            (run_full(), elapsed)
        };
        assert_eq!(incremental.report(), full.report());
        assert_matches_full(&incremental, &session, "saved reference shared edit");
        let prior = CopperCheck { query: prior, report: prior_report };
        assert!(recheck(&prior, &full.query, view(&session)).is_some(), "fixture must exercise incremental reuse");
        if sample > 0 {
            eprintln!(
                "copper-replay sample={sample} tracks={tracks} vias={vias} objects={objects} findings={} prepare_ns={prepare_ns} full_ns={full_ns} incremental_ns={incremental_ns}",
                full.report().total,
            );
        }
    }
}
