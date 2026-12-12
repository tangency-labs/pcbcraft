use super::*;
use crate::{
    ADD_TRACKS, ADD_VIA, ASSIGN_FOOTPRINT, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM, Session,
    board::{
        drc::{Kind, Page},
        track::tests::{copper_layers, view},
    },
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MM: i64 = 1_000_000;

/// The kinds this check owns; every other design-check finding is left to the full check.
const KINDS: [Kind; 5] = [Kind::CourtyardOverlap, Kind::SilkscreenClearance, Kind::SilkscreenUnavailable, Kind::HoleToHole, Kind::HoleToCopper];

/// Drill-spacing limits that a header's own 2.54 mm pitch passes, so only crowding reports.
fn spacing() -> Value {
    json!({"hole_to_hole_nm":MM,"hole_to_copper_nm":MM / 2})
}

fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

fn capture(session: &Session, rules: &Value) -> ClearanceQuery {
    session.clearance_query_with_rules(view(session).target, rules).unwrap()
}

/// Three through-hole headers and three 0805 resistors from the bundled catalog, placed in a
/// row through the shared commands, beside two unassigned vias and one loose front track.
fn fixture() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = session.project().unwrap().board_target().unwrap().board;
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":2}));
    let parts = ["header-1x02-254", "resistor-0805", "header-1x02-254", "resistor-0805", "header-1x02-254", "resistor-0805"];
    for index in 0..parts.len() {
        apply(&mut session, PLACE_RESISTOR, json!({"x_nm":index as i64 * 20 * MM,"y_nm":0}));
    }
    let catalog = session.project().unwrap().footprint_catalog();
    let components: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| format!("component-{}", symbol.component)).collect();
    for (index, (component, part)) in components.iter().zip(parts).enumerate() {
        let definition = catalog.iter().find(|item| item.id == part).unwrap();
        apply(
            &mut session,
            ASSIGN_FOOTPRINT,
            json!({"board":board,"component":component,"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
        );
        apply(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"board":board,"component":component,"x_nm":index as i64 * 8 * MM,"y_nm":0}));
    }
    for x in [3 * MM, 19 * MM] {
        apply(&mut session, ADD_VIA, json!({"at":{"x_nm":x,"y_nm":4 * MM},"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    }
    let front = copper_layers(&session)[0];
    apply(&mut session, ADD_TRACKS, json!({"layer":front,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":-4 * MM},{"x_nm":30 * MM,"y_nm":-4 * MM}]}));
    session
}

/// Place footprint `index` (in placement order) through the shared transform command.
fn pose(session: &mut Session, index: usize, x_nm: i64, y_nm: i64, rotation: u16, bottom: bool) {
    let footprint = view(session).footprints().nth(index).unwrap().id;
    apply(
        session,
        SET_FOOTPRINT_TRANSFORM,
        json!({"footprint":footprint,"x_nm":x_nm,"y_nm":y_nm,"rotation":rotation,"side":if bottom {"back"} else {"front"}}),
    );
}

/// Compare the whole report, ordered findings and exact counts, with the findings of the same
/// kinds in a full design check of the current snapshot under the same rules.
fn assert_matches_full(check: &PlacementCheck, session: &Session, context: &str) {
    let view = view(session);
    let rules = check.authority().rules().clone();
    let full = view.check_design_resolved(rules.clone(), Page::default());
    assert_eq!(full.total, full.violations.len(), "oracle fixture exceeds the full report's shared page");
    let mut expected = Findings::default();
    for finding in full.violations.into_iter().filter(|finding| KINDS.contains(&finding.kind)) {
        expected.push(finding);
    }
    let expected = expected.finish(view, rules, full.class_rules);
    assert_eq!(check.report(), &expected, "{context}");
    assert!(check.authority().is_current(session), "{context}");
}

/// Replay a fixed pseudorandom sequence of footprint moves, turns and flips over a crowded
/// area, comparing with a full check after every one. Every owned kind is absent from the
/// spread-out start and must appear along the way, and each family must keep prior findings.
#[test]
fn one_hundred_fifty_footprint_moves_match_full_design_check() {
    let mut session = fixture();
    let rules = spacing();
    let mut check = PlacementCheck::new(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "initial check");
    let count = view(&session).footprints().count();
    let mut seed = 0x5eed_c0de_u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed >> 8
    };
    let mut seen = BTreeMap::<Kind, BTreeSet<bool>>::new();
    let mut record = |check: &PlacementCheck| {
        for kind in KINDS {
            seen.entry(kind).or_default().insert(check.report().counts.get(&kind).is_some_and(|&n| n > 0));
        }
    };
    record(&check);
    let mut reused = PlacementReuse::default();
    for step in 0..150 {
        let index = next() as usize % count;
        // A 0.5 mm grid over 12 x 6 mm keeps parts crowded enough to overlap often.
        let x = i64::from(next() % 25) * MM / 2;
        let y = i64::from(next() % 13) * MM / 2 - 3 * MM;
        let rotation = [0, 90, 180, 270, 45][next() as usize % 5];
        let bottom = next() % 6 == 0;
        pose(&mut session, index, x, y, rotation, bottom);
        check.update(capture(&session, &rules)).unwrap();
        let context = format!("step {step}: footprint {index} to ({x}, {y}) at {rotation} degrees, bottom {bottom}");
        assert_matches_full(&check, &session, &context);
        record(&check);
        let last = check.reused();
        reused = PlacementReuse { courtyards: reused.courtyards + last.courtyards, inks: reused.inks + last.inks, holes: reused.holes + last.holes };
    }
    for kind in [Kind::CourtyardOverlap, Kind::SilkscreenClearance, Kind::HoleToHole, Kind::HoleToCopper] {
        assert_eq!(seen.get(&kind), Some(&BTreeSet::from([false, true])), "{kind:?} should be both absent and present: {seen:?}");
    }
    assert!(reused.courtyards > 0 && reused.inks > 0 && reused.holes > 0, "{reused:?}");
}

/// Moving one part onto another's courtyard reports the overlap from the incremental update,
/// with the stationary courtyards kept; moving it away clears the finding again.
#[test]
fn moving_a_part_onto_a_courtyard_reports_the_overlap_without_a_full_check() {
    let mut session = fixture();
    let rules = json!({});
    let mut check = PlacementCheck::new(capture(&session, &rules)).unwrap();
    assert_eq!(check.report().counts.get(&Kind::CourtyardOverlap), None, "the row starts clear");
    let ids: Vec<_> = view(&session).footprints().map(|footprint| footprint.id).collect();
    pose(&mut session, 1, 16 * MM + 500_000, 0, 0, false);
    check.update(capture(&session, &rules)).unwrap();
    assert_eq!(check.courtyards.courtyards.len(), ids.len(), "every bundled footprint has a courtyard");
    assert_eq!(check.reused().courtyards, ids.len() - 1, "only the moved courtyard is decided again");
    let overlaps: Vec<_> = check.report().violations.iter().filter(|finding| finding.kind == Kind::CourtyardOverlap).collect();
    assert_eq!(overlaps.len(), 1, "{overlaps:#?}");
    assert_eq!(overlaps[0].items, [ids[1].clone(), ids[2].clone()]);
    assert_matches_full(&check, &session, "moved onto the second header");

    pose(&mut session, 1, 8 * MM, 0, 0, false);
    check.update(capture(&session, &rules)).unwrap();
    assert_eq!(check.report().counts.get(&Kind::CourtyardOverlap), None);
    assert_matches_full(&check, &session, "moved back");
}

/// Undo and Redo are ordinary later revisions of the same open board. A query with other
/// drill-spacing limits rechecks every hole, and dropping them clears both hole kinds.
#[test]
fn history_and_rule_changes_match_full_design_check() {
    let mut session = fixture();
    let rules = spacing();
    let mut check = PlacementCheck::new(capture(&session, &rules)).unwrap();
    pose(&mut session, 3, 8 * MM, MM, 90, false);
    pose(&mut session, 4, 9 * MM, 0, 0, false);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "after two moves");
    for (command, step) in [("edit.undo", "undo"), ("edit.undo", "second undo"), ("edit.redo", "redo")] {
        session.apply(command, &json!({})).unwrap();
        check.update(capture(&session, &rules)).unwrap();
        assert_matches_full(&check, &session, step);
    }

    let tighter = json!({"hole_to_hole_nm":3 * MM,"hole_to_copper_nm":MM});
    check.update(capture(&session, &tighter)).unwrap();
    assert_eq!(check.reused().holes, 0, "changed limits recheck every hole");
    assert_matches_full(&check, &session, "tighter limits");
    check.update(capture(&session, &json!({}))).unwrap();
    assert_matches_full(&check, &session, "no drill-spacing limits");
    assert_eq!(check.report().counts.get(&Kind::HoleToHole), None);
    assert_eq!(check.report().counts.get(&Kind::HoleToCopper), None);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "limits restored");
}

/// Another session, an earlier revision and a disposable projection are refused, and each
/// refusal keeps the prior report and authority.
#[test]
fn refused_updates_keep_the_prior_result() {
    let mut session = fixture();
    let rules = spacing();
    let earlier = capture(&session, &rules);
    pose(&mut session, 0, 8 * MM, MM, 0, false);
    let mut check = PlacementCheck::new(capture(&session, &rules)).unwrap();
    let report = check.report().clone();
    let revision = check.authority().revision();

    let mut other = Session::default();
    other.open_snapshot(session.snapshot().unwrap());
    let foreign = capture(&other, &rules);
    let projection = {
        let query = capture(&session, &rules);
        query.with_objects(query.objects().to_vec()).unwrap()
    };
    for (query, what) in [(foreign, "another session"), (earlier, "an earlier revision"), (projection, "a projection")] {
        assert!(matches!(check.update(query), Err(CommandError::InvalidParams(_))), "{what}");
        assert_eq!(check.report(), &report, "{what}");
        assert_eq!(check.authority().revision(), revision, "{what}");
        assert!(check.authority().is_current(&session), "{what}");
    }
    assert!(PlacementCheck::new(capture(&session, &rules).with_objects(Vec::new()).unwrap()).is_err());
}
