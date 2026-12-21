use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, APPLY_UPDATE, ASSIGN_FOOTPRINT, CONNECT_PINS, DELETE_DRAWING, DELETE_FOOTPRINTS, DELETE_TRACKS,
    INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, MOVE_TRACKS, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, PREVIEW_UPDATE, SET_DRAWING,
    SET_FOOTPRINT_TRANSFORM, SET_SILKSCREEN, SET_VIA_NET, SET_VIA_SIZE, SET_VIA_SPAN, Session,
    board::{
        definition::GraphicPurpose,
        drc::{Cursor, Kind, MAX_LISTED, MAX_PAGE_OFFSET, Page},
        setup::{LayerPurpose, Side},
        track::tests::{copper_layers, view},
    },
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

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

fn layer(session: &Session, purpose: LayerPurpose, side: Side) -> Uuid {
    view(session).layers().into_iter().find(|layer| layer.purpose == purpose && layer.side == Some(side)).unwrap().id
}

/// Place a new schematic resistor, assign `part` to it, place the footprint at `(x_nm, y_nm)`,
/// and return the new footprint ID. When `update_baseline` is true, this previews and applies a
/// board update before placing the footprint so baseline-tracked boards accept the assignment.
fn add_component_footprint(session: &mut Session, part: &str, x_nm: i64, y_nm: i64, update_baseline: bool) -> String {
    let board = session.project().unwrap().board_target().unwrap().board;
    let schematic_x = session.project().unwrap().symbols().len() as i64 * 20 * MM;
    let before_components: BTreeSet<_> = session.project().unwrap().symbols().iter().map(|symbol| symbol.component).collect();
    apply(session, PLACE_RESISTOR, json!({"x_nm": schematic_x, "y_nm": 0}));
    let component = session.project().unwrap().symbols().iter().map(|symbol| symbol.component).find(|id| !before_components.contains(id)).unwrap();
    let component = format!("component-{component}");
    let definition = session.project().unwrap().footprint_catalog().into_iter().find(|item| item.id == part).unwrap();
    apply(
        session,
        ASSIGN_FOOTPRINT,
        json!({"board": board, "component": component, "library": definition.library, "definition": definition.id,
            "definition_revision": definition.revision, "mapping": {"1": "1", "2": "2"}}),
    );
    if update_baseline {
        apply(session, PREVIEW_UPDATE, json!({"board": board}));
        let token = session.cached_board_update().unwrap().plan_token;
        apply(session, APPLY_UPDATE, json!({"board": board, "plan_token": token}));
    }
    let before_footprints: BTreeSet<_> = view(session).footprints().map(|footprint| footprint.id).collect();
    apply(session, PLACE_ASSIGNED_FOOTPRINT, json!({"board": board, "component": component, "x_nm": x_nm, "y_nm": y_nm}));
    view(session).footprints().map(|footprint| footprint.id).find(|id| !before_footprints.contains(id)).unwrap()
}

fn add_drawing(session: &mut Session, layer: Uuid, points: &[[i64; 2]]) -> Uuid {
    let before: BTreeSet<_> = view(session).drawings().iter().map(|drawing| drawing.id).collect();
    let points: Vec<_> = points.iter().map(|&[x_nm, y_nm]| json!({"x_nm": x_nm, "y_nm": y_nm})).collect();
    apply(session, ADD_DRAWING, json!({"layer": layer, "points": points, "closed": false, "stroke_nm": 100_000}));
    view(session).drawings().iter().map(|drawing| drawing.id).find(|id| !before.contains(id)).unwrap()
}

fn set_drawing(session: &mut Session, drawing: Uuid, points: &[[i64; 2]]) {
    let points: Vec<_> = points.iter().map(|&[x_nm, y_nm]| json!({"x_nm": x_nm, "y_nm": y_nm})).collect();
    apply(session, SET_DRAWING, json!({"drawing": drawing, "points": points, "closed": false, "stroke_nm": 100_000}));
}

fn add_via(session: &mut Session, x_nm: i64, y_nm: i64, diameter_nm: i64, drill_nm: i64) -> Uuid {
    let before: BTreeSet<_> = view(session).vias().iter().map(|via| via.id).collect();
    apply(session, ADD_VIA, json!({"at": {"x_nm": x_nm, "y_nm": y_nm}, "via_diameter_nm": diameter_nm, "via_drill_nm": drill_nm}));
    view(session).vias().iter().map(|via| via.id).find(|id| !before.contains(id)).unwrap()
}

fn add_track(session: &mut Session, layer: Uuid, points: &[[i64; 2]]) -> Vec<Uuid> {
    let before: BTreeSet<_> = view(session).tracks().iter().map(|track| track.id).collect();
    let points: Vec<_> = points.iter().map(|&[x_nm, y_nm]| json!({"x_nm": x_nm, "y_nm": y_nm})).collect();
    apply(session, ADD_TRACKS, json!({"layer": layer, "width_nm": 250_000, "points": points}));
    view(session).tracks().iter().map(|track| track.id).filter(|id| !before.contains(id)).collect()
}

fn update_and_check(check: &mut PlacementCheck, session: &Session, rules: &Value, context: &str) {
    check.update(capture(session, rules)).unwrap();
    assert_matches_full(check, session, context);
}

/// Silkscreen oracle across footprint add/delete, silk and mask drawing add/move/delete,
/// `pad_clearance_nm` changes, and `SilkscreenUnavailable` (entering and leaving).
#[test]
fn silk_edits_drawings_clearance_and_unavailable_match_full_design_check() {
    let mut session = fixture();
    let rules = spacing();
    let mut check = PlacementCheck::new(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "initial silk fixture");

    // Add a footprint overlapping footprint 0's pads, then delete it.
    let added = add_component_footprint(&mut session, "resistor-0805", -1_270_000, 1_075_000, false);
    update_and_check(&mut check, &session, &rules, "silk: add footprint");
    assert!(check.report().counts.get(&Kind::SilkscreenClearance).is_some_and(|&n| n > 0));
    apply(&mut session, DELETE_FOOTPRINTS, json!({"footprints": [added]}));
    update_and_check(&mut check, &session, &rules, "silk: delete footprint");
    assert_eq!(check.report().counts.get(&Kind::SilkscreenClearance), None);

    // Add, move and delete a standalone front silkscreen drawing near footprint 0's pad 1.
    let pad1 = view(&session).footprints().next().unwrap().pads[0].center;
    let front_silk = layer(&session, LayerPurpose::Silkscreen, Side::Front);
    let silk_drawing = add_drawing(&mut session, front_silk, &[[pad1.x_nm, pad1.y_nm - 200_000], [pad1.x_nm, pad1.y_nm + 200_000]]);
    update_and_check(&mut check, &session, &rules, "silk: add silk drawing");
    assert!(check.report().counts.get(&Kind::SilkscreenClearance).is_some_and(|&n| n > 0));
    set_drawing(&mut session, silk_drawing, &[[pad1.x_nm, pad1.y_nm + 12 * MM], [pad1.x_nm, pad1.y_nm + 13 * MM]]);
    update_and_check(&mut check, &session, &rules, "silk: move silk drawing away");
    assert_eq!(check.report().counts.get(&Kind::SilkscreenClearance), None);
    set_drawing(&mut session, silk_drawing, &[[pad1.x_nm, pad1.y_nm - 200_000], [pad1.x_nm, pad1.y_nm + 200_000]]);
    update_and_check(&mut check, &session, &rules, "silk: move silk drawing back");
    assert!(check.report().counts.get(&Kind::SilkscreenClearance).is_some_and(|&n| n > 0));
    apply(&mut session, DELETE_DRAWING, json!({"drawing": silk_drawing}));
    update_and_check(&mut check, &session, &rules, "silk: delete silk drawing");
    assert_eq!(check.report().counts.get(&Kind::SilkscreenClearance), None);

    // Add, move and delete a standalone front solder-mask drawing across footprint 1's silk.
    let front_mask = layer(&session, LayerPurpose::Mask, Side::Front);
    let mask_drawing = add_drawing(&mut session, front_mask, &[[8 * MM - 200_000, 1_075_000], [8 * MM + 200_000, 1_075_000]]);
    update_and_check(&mut check, &session, &rules, "silk: add mask drawing");
    assert!(check.report().counts.get(&Kind::SilkscreenClearance).is_some_and(|&n| n > 0));
    set_drawing(&mut session, mask_drawing, &[[8 * MM - 200_000, 15 * MM], [8 * MM + 200_000, 15 * MM]]);
    update_and_check(&mut check, &session, &rules, "silk: move mask drawing away");
    assert_eq!(check.report().counts.get(&Kind::SilkscreenClearance), None);
    set_drawing(&mut session, mask_drawing, &[[8 * MM - 200_000, 1_075_000], [8 * MM + 200_000, 1_075_000]]);
    update_and_check(&mut check, &session, &rules, "silk: move mask drawing back");
    assert!(check.report().counts.get(&Kind::SilkscreenClearance).is_some_and(|&n| n > 0));
    apply(&mut session, DELETE_DRAWING, json!({"drawing": mask_drawing}));
    update_and_check(&mut check, &session, &rules, "silk: delete mask drawing");
    assert_eq!(check.report().counts.get(&Kind::SilkscreenClearance), None);

    // Change pad_clearance_nm up (full silk re-decide) and restore it.
    apply(&mut session, SET_SILKSCREEN, json!({"settings": {"text_height_nm": 1_000_000, "stroke_width_nm": 150_000, "pad_clearance_nm": 2 * MM}}));
    update_and_check(&mut check, &session, &rules, "silk: increase pad_clearance_nm");
    assert_eq!(check.reused().inks, 0, "clearance change rechecks every ink object");
    assert!(check.report().counts.get(&Kind::SilkscreenClearance).is_some_and(|&n| n > 0));
    apply(&mut session, SET_SILKSCREEN, json!({"settings": {"text_height_nm": 1_000_000, "stroke_width_nm": 150_000, "pad_clearance_nm": 250_000}}));
    update_and_check(&mut check, &session, &rules, "silk: restore pad_clearance_nm");
    assert_eq!(check.reused().inks, 0, "restoring clearance also rechecks every ink object");
    assert_eq!(check.report().counts.get(&Kind::SilkscreenClearance), None);

    // Reach SilkscreenUnavailable (uninitialized setup with pad and legend), resolve it, and undo back into it.
    let mut unsetup = Session::default();
    unsetup.apply("project.new", &json!({"create_board": true})).unwrap();
    let board = unsetup.project().unwrap().board_target().unwrap().board;
    add_component_footprint(&mut unsetup, "resistor-0805", 0, 0, false);
    let mut unsetup_check = PlacementCheck::new(capture(&unsetup, &json!({}))).unwrap();
    assert_matches_full(&unsetup_check, &unsetup, "silk: initial SilkscreenUnavailable");
    assert_eq!(unsetup_check.report().counts.get(&Kind::SilkscreenUnavailable), Some(&1));

    apply(&mut unsetup, INITIALIZE_BOARD_SETUP, json!({"board": board, "copper_layers": 2, "resolve_existing_footprints": true}));
    unsetup_check.update(capture(&unsetup, &json!({}))).unwrap();
    assert_matches_full(&unsetup_check, &unsetup, "silk: setup clears SilkscreenUnavailable");
    assert_eq!(unsetup_check.report().counts.get(&Kind::SilkscreenUnavailable), None);

    unsetup.apply("edit.undo", &json!({})).unwrap();
    unsetup_check.update(capture(&unsetup, &json!({}))).unwrap();
    assert_matches_full(&unsetup_check, &unsetup, "silk: undo restores SilkscreenUnavailable");
    assert_eq!(unsetup_check.report().counts.get(&Kind::SilkscreenUnavailable), Some(&1));
}

/// Moving a part's pads next to stationary silk reports the new clearance finding and forces
/// that stationary ink to be re-decided rather than reused; moving the pads back clears it.
#[test]
fn moving_pads_next_to_stationary_silk_redecides_only_affected_ink() {
    let mut session = fixture();
    let rules = json!({});
    let front_silk = layer(&session, LayerPurpose::Silkscreen, Side::Front);
    // Stationary front silk far from the initial row of footprints.
    let silk_id = add_drawing(&mut session, front_silk, &[[8 * MM - 975_000, 10 * MM - 100_000], [8 * MM - 975_000, 10 * MM + 100_000]]).to_string();
    let moved_id = view(&session).footprints().nth(1).unwrap().id;
    let mut check = PlacementCheck::new(capture(&session, &rules)).unwrap();
    assert_eq!(check.report().counts.get(&Kind::SilkscreenClearance), None);
    let total_inks = check.silk.check.inks().len();
    assert_eq!(total_inks, 7, "6 footprints plus 1 stationary silk drawing");

    // First move footprint 1 into open space away from all silk: only footprint 1's ink re-decides.
    pose(&mut session, 1, 8 * MM, -10 * MM, 0, false);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "moved part to open space");
    assert_eq!(check.reused().inks, total_inks - 1, "stationary silk stays reused when pads stay far away");
    assert_eq!(check.report().counts.get(&Kind::SilkscreenClearance), None);

    // Now move footprint 1 so pad 1 (offset -0.975 mm in X) sits directly over the stationary silk.
    pose(&mut session, 1, 8 * MM, 10 * MM, 0, false);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "moved part pads onto stationary silk");
    assert_eq!(check.reused().inks, total_inks - 2, "stationary silk must be re-decided alongside the moved footprint");
    let silk_findings: Vec<_> =
        check.report().violations.iter().filter(|finding| finding.kind == Kind::SilkscreenClearance && finding.items.contains(&silk_id)).collect();
    assert_eq!(silk_findings.len(), 1, "{silk_findings:#?}");
    assert!(silk_findings[0].items.contains(&format!("{moved_id}:1")), "{silk_findings:#?}");

    // Move footprint 1 back to open space: stationary silk is re-decided again and its finding clears.
    pose(&mut session, 1, 8 * MM, -10 * MM, 0, false);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "moved part pads away from stationary silk");
    assert_eq!(check.reused().inks, total_inks - 2, "vacating the old opening also re-decides the stationary silk");
    assert_eq!(check.report().counts.get(&Kind::SilkscreenClearance), None);
}

/// Courtyard oracle across footprint add, footprint delete with kept-pair index remap,
/// definition swap, courtyard removal, and both reorder and duplicate-id full fallbacks.
#[test]
fn courtyard_lifecycle_reshape_and_fallback_match_full_design_check() {
    let mut session = fixture();
    let rules = spacing();
    let mut check = PlacementCheck::new(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "initial courtyard fixture");

    // Add a 7th footprint overlapping footprint 5 (at x = 40 mm).
    let added = add_component_footprint(&mut session, "resistor-0805", 40 * MM + 500_000, 0, false);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "courtyard: add overlapping footprint");
    assert_eq!(check.reused().courtyards, 6, "all six existing courtyards kept");
    assert_eq!(check.report().counts.get(&Kind::CourtyardOverlap), Some(&1));

    // Create two more overlaps: (0, 1) and (2, 3), leaving (5, 6) intact.
    pose(&mut session, 0, 8 * MM + 500_000, 0, 0, false);
    pose(&mut session, 2, 24 * MM + 500_000, 0, 0, false);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "courtyard: three overlaps before delete");
    assert_eq!(check.report().counts.get(&Kind::CourtyardOverlap), Some(&3));

    // Delete footprint 1: drops (0, 1) and remaps kept pairs (2, 3) -> (1, 2) and (5, 6) -> (4, 5).
    let ids: Vec<_> = view(&session).footprints().map(|footprint| footprint.id).collect();
    assert_eq!(ids.last(), Some(&added));
    apply(&mut session, DELETE_FOOTPRINTS, json!({"footprints": [ids[1]]}));
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "courtyard: delete footprint with index remap");
    assert_eq!(check.reused().courtyards, 6, "all six remaining courtyards reused through index remap");
    assert_eq!(check.report().counts.get(&Kind::CourtyardOverlap), Some(&2));

    // Move former footprint 2 (now at index 1) away so the remapped pair (1, 2) clears.
    pose(&mut session, 1, 16 * MM, 0, 0, false);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "courtyard: clear remapped overlap");
    assert_eq!(check.report().counts.get(&Kind::CourtyardOverlap), Some(&1));

    // Swap a placed resistor-0805 (currently at index 2, x = 24 mm) to header-1x02-254.
    // Position index 1 (header-1x02-254) at x = 19 mm (distance 5 mm): clear of 0805 (4.49 mm), overlapping header (5.58 mm).
    pose(&mut session, 1, 19 * MM, 0, 0, false);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "courtyard: clear before definition swap");
    assert_eq!(check.report().counts.get(&Kind::CourtyardOverlap), Some(&1));

    let board = session.project().unwrap().board_target().unwrap().board;
    apply(&mut session, INITIALIZE_UPDATE_BASELINE, json!({"board": board}));
    let swap_fp = view(&session).footprints().nth(2).unwrap().id;
    let swap_component = format!("component-{}", view(&session).placement(&swap_fp).unwrap().component);
    let header = session.project().unwrap().footprint_catalog().into_iter().find(|item| item.id == "header-1x02-254").unwrap();
    apply(
        &mut session,
        ASSIGN_FOOTPRINT,
        json!({"board": board, "component": swap_component, "library": header.library, "definition": header.id,
            "definition_revision": header.revision, "mapping": {"1": "1", "2": "2"}}),
    );
    apply(&mut session, PREVIEW_UPDATE, json!({"board": board}));
    let token = session.cached_board_update().unwrap().plan_token;
    apply(&mut session, APPLY_UPDATE, json!({"board": board, "plan_token": token}));
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "courtyard: swap footprint definition");
    assert_eq!(check.reused().courtyards, 5, "only the swapped footprint's courtyard changed");
    assert_eq!(check.report().counts.get(&Kind::CourtyardOverlap), Some(&2));

    // Remove the courtyard from the pinned resistor-0805 definition: the (5, 6) overlap clears while headers stay reused.
    let mut next = session.project().unwrap().clone();
    let board_mut = Arc::make_mut(&mut next.board);
    for ((_, id, _), def) in &mut board_mut.definitions {
        if id == "resistor-0805" {
            let def = Arc::make_mut(def);
            def.graphics.retain(|graphic| graphic.purpose != GraphicPurpose::Courtyard);
            def.artwork.retain(|artwork| artwork.purpose != GraphicPurpose::Courtyard);
            def.courtyard_required = false;
        }
    }
    session.change_with_relocated_anchors(next, BTreeMap::new()).unwrap();
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "courtyard: remove courtyard from definition");
    assert_eq!(check.courtyards.courtyards.len(), 4, "only the four headers still have courtyards");
    assert_eq!(check.reused().courtyards, 4, "unchanged header courtyards are reused");
    assert_eq!(check.report().counts.get(&Kind::CourtyardOverlap), Some(&1));

    // Force the reorder fallback (Courtyards::update :193-194): clear cached pairs so only a full recompute matches.
    check.courtyards.courtyards.swap(0, 1);
    check.courtyards.pairs.iter_mut().for_each(Vec::clear);
    check.update(capture(&session, &rules)).unwrap();
    assert_eq!(check.reused().courtyards, 0, "reordered prior courtyards trigger full fallback");
    assert_matches_full(&check, &session, "courtyard: reorder fallback");
    assert_eq!(check.report().counts.get(&Kind::CourtyardOverlap), Some(&1));

    // Force the duplicate-id fallback (unchanged returns None when prior keys repeat).
    let duplicate = check.courtyards.courtyards[0].clone();
    check.courtyards.courtyards.push(duplicate);
    check.courtyards.pairs.iter_mut().for_each(Vec::clear);
    check.update(capture(&session, &rules)).unwrap();
    assert_eq!(check.reused().courtyards, 0, "duplicate prior courtyard ids trigger full fallback");
    assert_matches_full(&check, &session, "courtyard: duplicate-id fallback");
    assert_eq!(check.report().counts.get(&Kind::CourtyardOverlap), Some(&1));
}

/// Hole oracle across via add/move/delete, via drill change, footprint add/delete,
/// tracks merging and splitting copper islands near a hole, and net reassignment,
/// asserting `reused().holes` drops where affected and stays positive for distant holes.
#[test]
fn hole_edits_vias_tracks_and_nets_match_full_design_check() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let board = session.project().unwrap().board_target().unwrap().board;
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"board": board, "copper_layers": 2}));
    for index in 0..3 {
        add_component_footprint(&mut session, "header-1x02-254", index * 20 * MM, 0, false);
    }
    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    apply(&mut session, CONNECT_PINS, json!({"from": {"symbol": symbols[0], "terminal": "1"}, "to": {"symbol": symbols[1], "terminal": "1"}}));
    apply(&mut session, CONNECT_PINS, json!({"from": {"symbol": symbols[1], "terminal": "2"}, "to": {"symbol": symbols[2], "terminal": "2"}}));
    apply(&mut session, INITIALIZE_UPDATE_BASELINE, json!({"board": board}));

    let rules = json!({"hole_to_hole_nm": MM, "hole_to_copper_nm": MM});
    let front = copper_layers(&session)[0];
    let h0_pad1 = view(&session).footprints().next().unwrap().pads[0].center;
    let h0_pad1_net = view(&session).footprints().next().unwrap().pads[0].net.clone().unwrap();

    let mut check = PlacementCheck::new(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "initial hole fixture");
    assert_eq!(check.holes.holes.len(), 6, "three 2-pin headers give six plated holes");
    assert_eq!(check.report().counts.get(&Kind::HoleToHole), None);
    assert_eq!(check.report().counts.get(&Kind::HoleToCopper), None);

    // 1. Via add near h0_pad1: creates HoleToHole and HoleToCopper, dropping reuse for h0_pad1.
    let v1 = add_via(&mut session, h0_pad1.x_nm, h0_pad1.y_nm + 1_300_000, 600_000, 300_000);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: via add");
    assert!(check.report().counts.get(&Kind::HoleToHole).is_some_and(|&n| n > 0));
    assert!(check.report().counts.get(&Kind::HoleToCopper).is_some_and(|&n| n > 0));
    assert!(check.reused().holes <= 5 && check.reused().holes > 0, "new via and nearby pad hole re-decided: {:?}", check.reused());

    // 2. Via move away from h0_pad1 into open space: prior finding invalidates h0_pad1 too.
    apply(&mut session, MOVE_TRACKS, json!({"vias": [v1], "dx_nm": 0, "dy_nm": 5 * MM}));
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: via move away");
    assert_eq!(check.report().counts.get(&Kind::HoleToHole), None);
    assert_eq!(check.report().counts.get(&Kind::HoleToCopper), None);
    assert!(check.reused().holes <= 5 && check.reused().holes > 0, "moved via and prior partner re-decided: {:?}", check.reused());

    // Move v1 again inside open space: only v1 is not reused (all 6 pad holes stay reused).
    apply(&mut session, MOVE_TRACKS, json!({"vias": [v1], "dx_nm": 0, "dy_nm": MM}));
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: via move in open space");
    assert_eq!(check.reused().holes, 6, "only the moved via is not reused");

    // 3. Via drill change: add v2 1.4 mm from v1 (drill 0.6 mm -> gap 0.95 mm < 1.0 mm), then shrink drill to 0.2 mm (gap 1.15 mm).
    let v1_at = view(&session).vias().iter().find(|via| via.id == v1).unwrap().at;
    let v2 = add_via(&mut session, v1_at.x_nm + 1_400_000, v1_at.y_nm, 1_000_000, 600_000);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: add second via for drill change");
    assert_eq!(check.report().counts.get(&Kind::HoleToHole), Some(&1));
    assert_eq!(check.reused().holes, 6, "v1 is near new v2 and v2 is new");

    apply(&mut session, SET_VIA_SIZE, json!({"vias": [v2], "via_diameter_nm": 1_000_000, "via_drill_nm": 200_000}));
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: via drill change");
    assert_eq!(check.report().counts.get(&Kind::HoleToHole), None, "shrinking drill clears HoleToHole");
    assert_eq!(check.reused().holes, 7, "only the resized via drops from reused holes");

    // 4. Via delete: delete v2, invalidating v1 (which had a prior HoleToCopper finding with v2).
    apply(&mut session, DELETE_TRACKS, json!({"vias": [v2]}));
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: via delete");
    assert_eq!(check.reused().holes, 6, "v1 drops from reused holes when nearby v2 is deleted");

    // 5. Footprint add (through-hole header near v1) and 6. Footprint delete.
    let added = add_component_footprint(&mut session, "header-1x02-254", v1_at.x_nm + 1_270_000, v1_at.y_nm + 1_400_000, true);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: footprint add");
    assert!(check.report().counts.get(&Kind::HoleToHole).is_some_and(|&n| n > 0));
    assert_eq!(check.reused().holes, 6, "v1 and the two new pad holes are not reused");

    apply(&mut session, DELETE_FOOTPRINTS, json!({"footprints": [added]}));
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: footprint delete");
    assert_eq!(check.report().counts.get(&Kind::HoleToHole), None);
    assert_eq!(check.reused().holes, 6, "v1 drops from reused holes when adjacent footprint is deleted");

    // Delete v1 so the island-merge and net-reassignment steps start from a clean slate.
    apply(&mut session, DELETE_TRACKS, json!({"vias": [v1]}));
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: clean before island merge");

    // 7. Track that merges copper islands near h0_pad1, and 8. Track that splits them again.
    // t_near sits 0.575 mm from h0_pad1's drill (0.225 mm clear of pad copper) as a separate floating island -> HoleToCopper.
    // t_pad leaves h0_pad1 to the left and runs up to y = 10 mm on Net A.
    let _t_pad = add_track(&mut session, front, &[[h0_pad1.x_nm, h0_pad1.y_nm], [-6 * MM, 0], [-6 * MM, 10 * MM]]);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: add net-A trunk track");

    let _t_near = add_track(&mut session, front, &[[h0_pad1.x_nm, 1_200_000], [h0_pad1.x_nm, 10 * MM]]);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: add floating track near h0_pad1");
    assert_eq!(check.report().counts.get(&Kind::HoleToCopper), Some(&1));
    assert!(check.reused().holes <= 5 && check.reused().holes > 0, "h0_pad1 re-decided for nearby floating track");

    // Add t_bridge 10 mm away (far outside h0_pad1's window) to merge the two islands.
    let bridge = add_track(&mut session, front, &[[-6 * MM, 10 * MM], [h0_pad1.x_nm, 10 * MM]]);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: track merges copper islands near hole");
    assert_eq!(check.report().counts.get(&Kind::HoleToCopper), None, "merging onto h0_pad1's island clears HoleToCopper");
    assert!(check.reused().holes <= 5 && check.reused().holes > 0, "island merge invalidates h0_pad1 even though bridge is far away");

    // Delete t_bridge to split the islands back apart: HoleToCopper returns.
    apply(&mut session, DELETE_TRACKS, json!({"tracks": bridge}));
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: track splits copper islands near hole");
    assert_eq!(check.report().counts.get(&Kind::HoleToCopper), Some(&1), "splitting islands restores HoleToCopper");
    assert!(check.reused().holes <= 5 && check.reused().holes > 0, "island split invalidates h0_pad1");

    // 9. Net reassignment on a via near h0_pad1 (below pad 1, clear of copper, inside hole-to-copper window).
    let v_net = add_via(&mut session, h0_pad1.x_nm, -1_500_000, 600_000, 300_000);
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: add unassigned via for net reassignment");
    let before_assign_h2c = check.report().counts.get(&Kind::HoleToCopper).copied().unwrap_or(0);
    assert!(before_assign_h2c >= 3, "t_near plus both directions between h0_pad1 and unassigned v_net: {before_assign_h2c}");

    let nets = session.project().unwrap().inspect_net_registry().unwrap()["nets"].as_array().unwrap().clone();
    let target_same = nets
        .iter()
        .find(|row| row["name"].as_str() == Some(h0_pad1_net.as_str()))
        .map(|row| json!({"kind": "derived", "anchor": row["anchor"]}))
        .unwrap();
    let target_other = nets
        .iter()
        .find(|row| row["name"].as_str() != Some(h0_pad1_net.as_str()))
        .map(|row| json!({"kind": "derived", "anchor": row["anchor"]}))
        .unwrap();

    // Reassign v_net to h0_pad1's net: HoleToCopper between h0_pad1 and v_net clears, and both holes drop from reuse.
    apply(&mut session, SET_VIA_NET, json!({"vias": [v_net], "target": target_same}));
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: net reassignment to same net");
    assert_eq!(check.report().counts.get(&Kind::HoleToCopper), Some(&1), "only t_near remains after matching v_net's net");
    assert!(check.reused().holes <= 5 && check.reused().holes > 0, "h0_pad1 and v_net drop from reused holes: {:?}", check.reused());

    // Reassign v_net to the other net: HoleToCopper returns and both holes drop from reuse again.
    apply(&mut session, SET_VIA_NET, json!({"vias": [v_net], "target": target_other}));
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: net reassignment to other net");
    assert_eq!(check.report().counts.get(&Kind::HoleToCopper), Some(&before_assign_h2c));
    assert!(check.reused().holes <= 5 && check.reused().holes > 0, "reassignment to another net invalidates h0_pad1 and v_net");

    // Return v_net to automatic mode.
    apply(&mut session, SET_VIA_NET, json!({"vias": [v_net], "automatic": true}));
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "hole: net reassignment to automatic");
    assert!(check.reused().holes <= 5 && check.reused().holes > 0, "clearing via net invalidates h0_pad1 and v_net");
}

/// Two vias on one point, net and layers are named as duplicates. Making one of them a blind
/// via leaves both drills where they were, so the pair must be decided again from the holes'
/// layers: it becomes a plain overlap.
#[test]
fn hole_pair_of_duplicate_vias_follows_a_span_change() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let board = session.project().unwrap().board_target().unwrap().board;
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"board": board, "copper_layers": 4}));
    let rules = json!({});
    add_via(&mut session, 0, 0, 600_000, 300_000);
    let moved = add_via(&mut session, MM, 0, 600_000, 300_000);
    apply(&mut session, MOVE_TRACKS, json!({"vias": [moved], "dx_nm": -MM, "dy_nm": 0}));
    let named = |check: &PlacementCheck| check.report().violations.iter().filter(|finding| finding.message.starts_with("Vias ")).count();

    let mut check = PlacementCheck::new(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "duplicate vias");
    assert_eq!((named(&check), check.report().counts.get(&Kind::HoleToHole)), (1, Some(&1)));

    let stack: Vec<_> = view(&session).setup().unwrap().copper_stack().map(|copper| copper.layer).collect();
    apply(&mut session, SET_VIA_SPAN, json!({"vias": [moved], "span": {"start": stack[0], "end": stack[1]}}));
    check.update(capture(&session, &rules)).unwrap();
    assert_matches_full(&check, &session, "one via made blind");
    assert_eq!((named(&check), check.report().counts.get(&Kind::HoleToHole)), (0, Some(&1)));
}

/// With more than 1,000 placement findings, `report()` returns the first capped page and
/// `report_page` continues across every cached finding by `next` cursor or `next_offset`,
/// detects staleness after an update, and rejects out-of-range or conflicting page bounds.
#[test]
fn report_page_continues_past_one_thousand_findings_and_validates_pages() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let board = session.project().unwrap().board_target().unwrap().board;
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"board": board, "copper_layers": 2}));
    // 46 clustered vias under a wide hole-to-hole rule produce 46 * 45 / 2 = 1,035 findings.
    let mut vias = Vec::with_capacity(46);
    for index in 0..46_i64 {
        vias.push(add_via(&mut session, (index % 7) * 500_000, (index / 7) * 500_000, 400_000, 200_000));
    }
    let rules = json!({"hole_to_hole_nm": 10 * MM});
    let mut check = PlacementCheck::new(capture(&session, &rules)).unwrap();
    let first = check.report().clone();
    assert_eq!(first.total, 1_035);
    assert_eq!(first.counts.get(&Kind::HoleToHole), Some(&1_035));
    assert_eq!(first.violations.len(), MAX_LISTED);
    assert_eq!(first.offset, 0);
    assert_eq!(first.next_offset, Some(MAX_LISTED));
    assert!(first.next.is_some());

    // Continue from `first.next` cursor to read the tail page without re-running DRC.
    let tail_cursor = check.report_page(Page { after: first.next.clone(), fingerprint: Some(first.fingerprint), ..Page::default() }).unwrap();
    assert_eq!(tail_cursor.total, 1_035);
    assert_eq!(tail_cursor.offset, MAX_LISTED);
    assert_eq!(tail_cursor.violations.len(), 35);
    assert_eq!(tail_cursor.next, None);
    assert_eq!(tail_cursor.next_offset, None);
    assert_eq!(tail_cursor.fingerprint, first.fingerprint);
    assert_eq!(tail_cursor.stale, Some(false));

    // Continue from `first.next_offset` and verify it matches the cursor tail identically.
    let tail_offset =
        check.report_page(Page { offset: first.next_offset.unwrap(), fingerprint: Some(first.fingerprint), ..Page::default() }).unwrap();
    assert_eq!(tail_offset, tail_cursor);

    // Walk all 1,035 findings in 250-item cursor pages and confirm exact partitioning.
    let mut by_cursor = Vec::new();
    let mut after: Option<Cursor> = None;
    loop {
        let page = check.report_page(Page { after: after.take(), limit: 250, fingerprint: Some(first.fingerprint), ..Page::default() }).unwrap();
        assert_eq!(page.offset, by_cursor.len());
        assert_eq!(page.stale, Some(false));
        by_cursor.extend(page.violations);
        let Some(next) = page.next else { break };
        after = Some(Cursor::parse(json!(next).as_str().unwrap()).unwrap());
    }
    assert_eq!(by_cursor.len(), 1_035);
    assert_eq!(&by_cursor[..MAX_LISTED], first.violations.as_slice());
    assert_eq!(&by_cursor[MAX_LISTED..], tail_cursor.violations.as_slice());

    // After an update changes findings, passing the old fingerprint flags the page as stale.
    apply(&mut session, MOVE_TRACKS, json!({"vias": [vias[0]], "dx_nm": 50 * MM, "dy_nm": 0}));
    check.update(capture(&session, &rules)).unwrap();
    assert_eq!(check.report().total, 45 * 44 / 2);
    assert_eq!(check.report().next, None);
    assert_eq!(check.report().next_offset, None);
    let stale_page = check.report_page(Page { fingerprint: Some(first.fingerprint), ..Page::default() }).unwrap();
    assert_eq!(stale_page.stale, Some(true));
    assert_eq!(stale_page.violations, check.report().violations);

    // Invalid page bounds are refused before building a report.
    assert!(matches!(check.report_page(Page { limit: 0, ..Page::default() }), Err(CommandError::InvalidParams(_))));
    assert!(matches!(check.report_page(Page { limit: MAX_LISTED + 1, ..Page::default() }), Err(CommandError::InvalidParams(_))));
    assert!(matches!(check.report_page(Page { offset: MAX_PAGE_OFFSET as usize + 1, ..Page::default() }), Err(CommandError::InvalidParams(_))));
    assert!(matches!(check.report_page(Page { offset: 1, after: first.next, ..Page::default() }), Err(CommandError::InvalidParams(_))));
}

/// 4,096 disjoint courtyards build and update through the same-face bounds index without
/// quadratic pair-key storage, and overlapping pairs keep `(i < j)` endpoint order whether
/// one or both courtyards changed.
#[test]
fn four_thousand_ninety_six_disjoint_courtyards_use_indexed_pairs_without_key_table() {
    let session = fixture();
    let template = view(&session).footprints().nth(1).unwrap().into_owned();
    let make = |index: usize, x_nm: i64, y_nm: i64, bottom: bool| {
        let mut fp = template.clone();
        fp.id = format!("footprint-{index}");
        fp.bottom = bottom;
        for graphic in &mut fp.graphics {
            for point in &mut graphic.points {
                point.x_nm += x_nm - template.position.x_nm;
                point.y_nm += y_nm - template.position.y_nm;
            }
        }
        Courtyard::capture(&fp).unwrap()
    };
    let grid = |i: usize| ((i % 64) as i64 * 10 * MM, (i / 64) as i64 * 10 * MM);
    let mut courtyards: Vec<_> = (0..4_096)
        .map(|i| {
            let (x, y) = grid(i);
            make(i, x, y, i % 2 == 1)
        })
        .collect();
    let initial = Courtyards::full(courtyards.clone());
    assert!(initial.pairs.iter().all(Vec::is_empty), "4,096 disjoint courtyards report no overlaps");

    // Move later front courtyard 4000 onto unchanged earlier front courtyard 10 (endpoint order stays 10 before 4000),
    // move both back courtyards 21 and 31 onto each other (both changed, reported once with 21 before 31),
    // and move front courtyard 100 onto opposite-face back courtyard 101 (no overlap).
    let (x10, y10) = grid(10);
    let (x101, y101) = grid(101);
    courtyards[4_000] = make(4_000, x10 + 200_000, y10, false);
    courtyards[21] = make(21, 500 * MM, 500 * MM, true);
    courtyards[31] = make(31, 500 * MM + 200_000, 500 * MM, true);
    courtyards[100] = make(100, x101, y101, false);

    let (updated, reused) = initial.update(courtyards.clone());
    assert_eq!(reused, 4_096 - 4);
    let expected = Courtyards::full(courtyards);
    assert_eq!(updated.pairs, expected.pairs);
    let reported: Vec<_> = updated.pairs.iter().enumerate().flat_map(|(i, list)| list.iter().map(move |(j, v)| (i, *j, v.items.clone()))).collect();
    assert_eq!(
        reported,
        vec![
            (10, 4_000, vec!["footprint-10".to_string(), "footprint-4000".to_string()]),
            (21, 31, vec!["footprint-21".to_string(), "footprint-31".to_string()]),
        ]
    );

    // Bounds conversion widens conservatively past 2^53 where i64->f64 rounds either way.
    let round_down = (1_i64 << 53) + 1;
    let round_up = (1_i64 << 53) + 3;
    let wide = courtyard_bounds_f64([round_up, -round_down, round_down, -round_up]);
    assert!((wide[0] as i128) <= i128::from(round_up));
    assert!((wide[1] as i128) <= i128::from(-round_down));
    assert!((wide[2] as i128) >= i128::from(round_down));
    assert!((wide[3] as i128) >= i128::from(-round_up));
}
