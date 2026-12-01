use super::*;
use crate::{
    Session,
    board::{
        drc::{
            Kind,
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
    let mut expected = view(session).check_design_resolved(check.authority().rules().clone());
    assert_eq!(expected.total, expected.violations.len(), "oracle fixture exceeds the full report's shared page");
    let keep = |kind| matches!(kind, Kind::Clearance | Kind::Short);
    expected.violations.retain(|finding| keep(finding.kind));
    expected.counts.retain(|kind, _| keep(*kind));
    expected.total = expected.violations.len();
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
