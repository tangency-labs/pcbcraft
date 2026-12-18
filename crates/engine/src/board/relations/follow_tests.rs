//! Turn and move that keep placement dimensions (Least movement): the parts the command places
//! stay where it puts them, and the parts placed from them by driving dimensions follow along
//! each axis so every driving dimension keeps its measure.

use super::{commands::*, tests::*};
use crate::{CommandError, Session, board::movement::MOVE_ITEMS, persistence::encode_documents};
use serde_json::{Value, json};
use std::sync::Arc;

/// Each placement's native position in ID order.
pub(super) fn positions(s: &Session) -> Vec<(i64, i64)> {
    s.project().unwrap().board.footprints().iter().map(|f| (f.x_nm, f.y_nm)).collect()
}

/// The live signed measure of one listed row.
pub(super) fn measured(s: &mut Session, id: &Value) -> i64 {
    let rows = run(s, LIST, json!({})).unwrap()["relations"].as_array().unwrap().clone();
    rows.into_iter().find(|r| &r["id"] == id).unwrap()["measure"]["signed_nm"].as_i64().unwrap()
}

/// The native ID string of one placement.
pub(super) fn footprint_id(s: &Session, index: usize) -> String {
    format!("footprint-{}", s.project().unwrap().board.footprints()[index].id)
}

/// Add a dimension and make it driving at its current measure.
pub(super) fn driving(s: &mut Session, kind: &str, a: Value, b: Value) -> Value {
    let id = add(s, kind, a, b);
    run(s, EDIT, json!({"id":id,"edit":{"driving":true}})).unwrap();
    id
}

/// Move placements by a whole-nanometre step through the native selection move.
pub(super) fn shift(s: &mut Session, indexes: &[usize], dx_nm: i64, dy_nm: i64) -> Result<Value, CommandError> {
    let footprints: Vec<_> = indexes.iter().map(|&i| footprint_id(s, i)).collect();
    run(s, MOVE_ITEMS, json!({"items":{"footprints":footprints},"dx_nm":dx_nm,"dy_nm":dy_nm}))
}

/// Turn one placement in place through the native transform command.
pub(super) fn turn(s: &mut Session, index: usize, rotation: u16) -> Result<Value, CommandError> {
    let f = s.project().unwrap().board.footprints()[index].clone();
    run(s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":format!("footprint-{}", f.id),"x_nm":f.x_nm,"y_nm":f.y_nm,"rotation":rotation}))
}

/// Part 1 sits 3 mm above the others so a vertical dimension to it has a nonzero measure.
pub(super) fn raised() -> Session {
    let mut s = fixture(false);
    let f = s.project().unwrap().board.footprints()[1].clone();
    let params = json!({"footprint":format!("footprint-{}", f.id),"x_nm":f.x_nm,"y_nm":f.y_nm + 3_000_000,"rotation":0});
    run(&mut s, crate::SET_FOOTPRINT_TRANSFORM, params).unwrap();
    s
}

/// Moving a part moves the parts placed from it, and the part it is placed from, on each
/// driving axis only; every driving dimension keeps its measure and one undo restores all.
#[test]
fn a_move_carries_the_dimension_connected_parts_on_each_axis() {
    let mut s = raised();
    let (a0, a1, a2) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None), pick(&mut s, 2, "fp.origin", None));
    let across = driving(&mut s, "horizontal", a0.clone(), a2);
    let up = driving(&mut s, "vertical", a0, a1);
    let (h, v) = (measured(&mut s, &across), measured(&mut s, &up));
    let start = positions(&s);

    shift(&mut s, &[0], 1_000_000, -2_000_000).unwrap();
    let moved = positions(&s);
    assert_eq!(moved[0], (start[0].0 + 1_000_000, start[0].1 - 2_000_000));
    assert_eq!(moved[1], (start[1].0, start[1].1 - 2_000_000), "part 1 follows in y only");
    assert_eq!(moved[2], (start[2].0 + 1_000_000, start[2].1), "part 2 follows in x only");
    assert_eq!((measured(&mut s, &across), measured(&mut s, &up)), (h, v));

    // Moving the driven part moves the part it is placed from, and that part's other followers.
    shift(&mut s, &[2], 3_000_000, 0).unwrap();
    let after = positions(&s);
    assert_eq!(after[2], (moved[2].0 + 3_000_000, moved[2].1));
    assert_eq!(after[0], (moved[0].0 + 3_000_000, moved[0].1));
    assert_eq!(after[1], moved[1], "the vertical dimension does not carry an x move");
    assert_eq!((measured(&mut s, &across), measured(&mut s, &up)), (h, v));

    s.execute("edit.undo", &Value::Null).unwrap();
    assert_eq!(positions(&s), moved);
}

/// Turning a part about its origin moves its pad picks; the parts placed from a pad follow on
/// that dimension's axis by the pad's own displacement, and nothing else moves.
#[test]
fn a_turn_carries_the_parts_placed_from_its_pads_on_each_axis() {
    let mut s = raised();
    let pad = pick(&mut s, 0, "pad.center", Some("1"));
    let (a1, a2) = (pick(&mut s, 1, "fp.origin", None), pick(&mut s, 2, "fp.origin", None));
    let across = driving(&mut s, "horizontal", pad.clone(), a2);
    let up = driving(&mut s, "vertical", pad, a1);
    let (h, v) = (measured(&mut s, &across), measured(&mut s, &up));
    let start = positions(&s);

    turn(&mut s, 0, 90).unwrap();
    let turned = positions(&s);
    assert_eq!(s.project().unwrap().board.footprints()[0].rotation, 90);
    assert_eq!(turned[0], start[0], "the turned part stays where the turn puts it");
    assert_ne!(turned[2].0, start[2].0, "part 2 follows the pad in x");
    assert_eq!(turned[2].1, start[2].1);
    assert_ne!(turned[1].1, start[1].1, "part 1 follows the pad in y");
    assert_eq!(turned[1].0, start[1].0);
    assert_eq!((measured(&mut s, &across), measured(&mut s, &up)), (h, v));
}

/// A dimension from the board origin holds its part: a move or turn that would change it is
/// refused with that dimension named, and nothing changes. A move along the other axis and a
/// turn that keeps the pick in place are free.
#[test]
fn a_part_held_to_the_board_origin_refuses_the_move_or_turn_that_needs_it_to_follow() {
    let mut s = fixture(false);
    let (a0, a2) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 2, "fp.origin", None));
    let held = driving(&mut s, "horizontal", origin(), a0.clone());
    driving(&mut s, "horizontal", a0, a2);

    for index in [0, 2] {
        let error = unchanged(&mut s, |s| shift(s, &[index], 1_000_000, 0));
        assert_eq!(error.details()["reason"], "held_by_origin", "{error}");
        assert_eq!(error.details()["rows"]["id"], held, "{error}");
        assert!(error.to_string().contains(held.as_str().unwrap()), "{error}");
    }
    let x = measured(&mut s, &held);
    shift(&mut s, &[2], 0, 1_000_000).unwrap();
    turn(&mut s, 0, 90).unwrap();
    assert_eq!(measured(&mut s, &held), x);

    let mut s = fixture(false);
    let pad = pick(&mut s, 0, "pad.center", Some("1"));
    let held = driving(&mut s, "horizontal", origin(), pad);
    let error = unchanged(&mut s, |s| turn(s, 0, 90));
    assert_eq!((&error.details()["reason"], &error.details()["rows"]["id"]), (&json!("held_by_origin"), &held), "{error}");
}

/// A follower that is locked refuses the move with the dimension and the part named.
#[test]
fn a_locked_follower_refuses_the_move() {
    let mut s = fixture(false);
    let (a0, a2) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 2, "fp.origin", None));
    let dimension = driving(&mut s, "horizontal", a0, a2);
    let mut locked = s.project().unwrap().clone();
    Arc::make_mut(&mut locked.board).footprints[2].locked = true;
    s.open_snapshot(Arc::new(locked));
    let error = unchanged(&mut s, |s| shift(s, &[0], 1_000_000, 0));
    let message = error.to_string();
    assert!(message.contains(dimension.as_str().unwrap()) && message.contains("Locked footprints"), "{message}");
    shift(&mut s, &[0], 0, 1_000_000).unwrap();
}

/// Reference dimensions only measure: moves and turns place exactly what they placed before,
/// so the board matches the same edits made without any dimension.
#[test]
fn reference_dimensions_leave_native_moves_and_turns_unchanged() {
    let mut plain = raised();
    let mut s = raised();
    let (a0, a1, a2) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None), pick(&mut s, 2, "pad.center", Some("1")));
    add(&mut s, "horizontal", a0.clone(), a2);
    add(&mut s, "vertical", a0, a1);
    for session in [&mut plain, &mut s] {
        shift(session, &[0], 1_000_000, 2_000_000).unwrap();
        turn(session, 2, 30).unwrap();
        turn(session, 0, 90).unwrap();
    }
    let board = |s: &Session| {
        let board = &s.project().unwrap().board;
        (board.footprints().to_vec(), board.tracks.clone(), board.vias.clone())
    };
    assert_eq!(board(&s), board(&plain));
}

/// Aligning parts that a driving dimension holds apart is refused with the dimension named; an
/// alignment on the other axis moves them, and the dimension keeps its measure.
#[test]
fn an_alignment_that_changes_a_dimension_between_its_parts_is_refused() {
    let mut s = raised();
    let (a0, a1) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None));
    let apart = driving(&mut s, "vertical", a0, a1);
    let ids = json!([footprint_id(&s, 0), footprint_id(&s, 1)]);
    let error = unchanged(&mut s, |s| run(s, crate::ALIGN_FOOTPRINTS, json!({"footprints":ids,"mode":"center_y"})));
    assert_eq!((&error.details()["reason"], &error.details()["rows"]["id"]), (&json!("held_by_dimension"), &apart), "{error}");
    let y = measured(&mut s, &apart);
    run(&mut s, crate::ALIGN_FOOTPRINTS, json!({"footprints":ids,"mode":"center_x"})).unwrap();
    assert_eq!(measured(&mut s, &apart), y);
}

/// With reference dimensions only (no driving or edge-to-edge row), `follow` leaves a moved and
/// turned candidate byte for byte as the native edit made it and reports no follower.
#[test]
fn follow_leaves_a_board_without_driving_or_gap_rows_byte_identical() {
    let mut s = raised();
    let (a0, a1, a2) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None), pick(&mut s, 2, "pad.center", Some("1")));
    add(&mut s, "horizontal", a0.clone(), a2.clone());
    add(&mut s, "vertical", a0.clone(), a1);
    add(&mut s, "aligned", a0, a2);
    let before = s.project().unwrap().clone();
    let mut next = before.clone();
    {
        let footprints = &mut Arc::make_mut(&mut next.board).footprints;
        (footprints[0].x_nm, footprints[0].y_nm) = (footprints[0].x_nm + 1_000_000, footprints[0].y_nm - 2_000_000);
        footprints[2].rotation = 30;
    }
    let native = encode_documents(Arc::new(next.clone())).unwrap();
    let fixed = [0, 2].map(|i| before.board.footprints()[i].id).into_iter().collect();
    assert_eq!(super::follow(&before, &mut next, &fixed).unwrap(), Default::default());
    assert_eq!(encode_documents(Arc::new(next)).unwrap(), native);
}

/// A two-layer copy of [`fixture`], so tracks and vias can be added on the front copper.
fn routed() -> (Session, uuid::Uuid) {
    let mut s = fixture(false);
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})).unwrap();
    let layer = crate::board::track::tests::copper_layers(&s)[0];
    (s, layer)
}

/// The center of one pad of one placement, as the copper checks see it.
fn pad_center(s: &Session, index: usize, pad: &str) -> crate::schematic::Point {
    let project = s.project().unwrap();
    let id = footprint_id(s, index);
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    crate::board::track::lands(view).into_iter().find(|land| land.key.0 == id && land.key.1 == pad).unwrap().center
}

/// Add one straight 0.2 mm track on `layer` and return its ID.
fn track(s: &mut Session, layer: uuid::Uuid, from: crate::schematic::Point, to: crate::schematic::Point) -> uuid::Uuid {
    let before: Vec<_> = s.project().unwrap().board.tracks.iter().map(|t| t.id).collect();
    run(s, crate::ADD_TRACKS, json!({"layer":layer,"width_nm":200_000,"points":[from, to]})).unwrap();
    s.project().unwrap().board.tracks.iter().find(|t| !before.contains(&t.id)).unwrap().id
}

/// One track by ID.
fn track_by_id(s: &Session, id: uuid::Uuid) -> crate::board::track::Track {
    s.project().unwrap().board.tracks.iter().find(|t| t.id == id).unwrap().clone()
}

/// A track end that the selection moves onto a follower's old pad stays on the selected part:
/// track-end ownership comes from the board before the move, so no end is moved twice.
#[test]
fn a_track_end_moved_onto_a_followers_old_pad_stays_with_the_selection() {
    let (mut s, layer) = routed();
    let (a0, a1) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None));
    driving(&mut s, "horizontal", a0, a1);
    let (on_a, on_f) = (pad_center(&s, 0, "1"), pad_center(&s, 1, "1"));
    let free = crate::schematic::Point { x_nm: on_a.x_nm, y_nm: on_a.y_nm + 8_000_000 };
    let id = track(&mut s, layer, on_a, free);
    let delta = (on_f.x_nm - on_a.x_nm, on_f.y_nm - on_a.y_nm);

    shift(&mut s, &[0], delta.0, delta.1).unwrap();
    let moved = track_by_id(&s, id);
    assert_eq!(pad_center(&s, 0, "1"), on_f, "part 0 lands its pad where the follower's pad was");
    assert_eq!(moved.start, pad_center(&s, 0, "1"), "the end stays on the selected part");
    assert_eq!(moved.end, free);
}

/// A contact-preserving move refuses when a follower stretches its track away from a via that
/// touches the track between its ends: the follower's tracks count as moved copper.
#[test]
fn a_contact_preserving_move_refuses_when_a_follower_pulls_its_track_off_a_via() {
    let (mut s, layer) = routed();
    let (a0, a1) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None));
    driving(&mut s, "horizontal", a0, a1);
    let on_f = pad_center(&s, 1, "1");
    let far = crate::schematic::Point { x_nm: on_f.x_nm, y_nm: on_f.y_nm + 6_000_000 };
    track(&mut s, layer, on_f, far);
    let middle = json!({"x_nm":on_f.x_nm,"y_nm":on_f.y_nm + 3_000_000});
    run(&mut s, crate::ADD_VIA, json!({"at":middle,"via_diameter_nm":600_000,"via_drill_nm":300_000})).unwrap();

    let footprints = json!([footprint_id(&s, 0)]);
    let error =
        unchanged(&mut s, |s| run(s, MOVE_ITEMS, json!({"items":{"footprints":footprints},"dx_nm":1_000_000,"dy_nm":0,"preserve_contacts":true})));
    assert!(error.to_string().contains("detach existing copper"), "{error}");
}

/// The drag preview shows the followers and their track ends exactly where the committed move
/// puts them.
#[test]
fn the_move_preview_places_the_followers_as_the_committed_move_does() {
    let (mut s, layer) = routed();
    let (a0, a1) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None));
    driving(&mut s, "horizontal", a0, a1);
    let on_f = pad_center(&s, 1, "2");
    track(&mut s, layer, on_f, crate::schematic::Point { x_nm: on_f.x_nm, y_nm: on_f.y_nm + 6_000_000 });
    let source = s.snapshot().unwrap();
    let items = crate::board::clipboard::BoardSelection::parse(&json!({"footprints":[footprint_id(&s, 0)]})).unwrap();
    let plan = crate::board::movement::MovePlan::new(source.clone(), source.board_target().unwrap(), items).unwrap();
    let delta = crate::schematic::Point { x_nm: 2_000_000, y_nm: 1_000_000 };
    let preview = plan.followed(plan.at(delta).unwrap()).unwrap();

    shift(&mut s, &[0], delta.x_nm, delta.y_nm).unwrap();
    let committed = s.project().unwrap();
    assert_ne!(committed.board.footprints()[1], source.board.footprints()[1], "part 1 follows");
    assert_eq!(preview.board.footprints(), committed.board.footprints());
    assert_eq!(preview.board.tracks, committed.board.tracks);
}

/// The dimension-connected group of some placements, as the canvas drag takes it.
fn group(s: &Session, indexes: &[usize]) -> std::collections::BTreeSet<String> {
    let project = s.project().unwrap();
    let picked = indexes.iter().map(|&i| footprint_id(s, i)).collect();
    project.board_view(project.board_target().unwrap()).unwrap().dimension_group(&picked)
}

/// Drag placements by a whole-nanometre step as the canvas does: one selection move of their
/// whole dimension-connected group.
fn drag(s: &mut Session, indexes: &[usize], dx_nm: i64, dy_nm: i64) -> Result<Value, CommandError> {
    let footprints = group(s, indexes);
    run(s, MOVE_ITEMS, json!({"items":{"footprints":footprints},"dx_nm":dx_nm,"dy_nm":dy_nm}))
}

/// A drag moves every part tied to the dragged one by driving dimensions by the same step on
/// both axes, from either end of a dimension; every dimension keeps its measure and one undo
/// restores all.
#[test]
fn a_drag_moves_the_whole_dimension_connected_group_rigidly() {
    let mut s = raised();
    let (a0, a1, a2) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None), pick(&mut s, 2, "fp.origin", None));
    let across = driving(&mut s, "horizontal", a0.clone(), a2);
    let up = driving(&mut s, "vertical", a0, a1);
    let (h, v) = (measured(&mut s, &across), measured(&mut s, &up));
    let start = positions(&s);
    let all: std::collections::BTreeSet<_> = (0..3).map(|i| footprint_id(&s, i)).collect();
    assert_eq!((group(&s, &[1]), group(&s, &[2])), (all.clone(), all), "the group is the same from any part");

    drag(&mut s, &[0], 1_000_000, -2_000_000).unwrap();
    let moved = positions(&s);
    let expected: Vec<_> = start.iter().map(|&(x, y)| (x + 1_000_000, y - 2_000_000)).collect();
    assert_eq!(moved, expected, "the whole group moves by the drag");
    assert_eq!((measured(&mut s, &across), measured(&mut s, &up)), (h, v));

    drag(&mut s, &[2], 3_000_000, 4_000_000).unwrap();
    let expected: Vec<_> = moved.iter().map(|&(x, y)| (x + 3_000_000, y + 4_000_000)).collect();
    assert_eq!(positions(&s), expected, "dragging a driven part moves its anchor and the anchor's other parts");

    s.execute("edit.undo", &Value::Null).unwrap();
    assert_eq!(positions(&s), moved);
}

/// A drag of a group that a dimension holds to the board origin is refused with that dimension
/// named and nothing changes, whichever part is dragged; a drag along the free axis moves the
/// whole group. A locked part of the group refuses the drag too.
#[test]
fn a_drag_of_a_group_held_to_the_board_origin_is_refused_with_the_dimension_named() {
    let mut s = raised();
    let (a0, a2) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 2, "fp.origin", None));
    let held = driving(&mut s, "horizontal", origin(), a0.clone());
    driving(&mut s, "horizontal", a0, a2);
    for index in [0, 2] {
        let error = unchanged(&mut s, |s| drag(s, &[index], 1_000_000, 1_000_000));
        assert_eq!((&error.details()["reason"], &error.details()["rows"]["id"]), (&json!("held_by_origin"), &held), "{error}");
        assert!(error.to_string().contains(held.as_str().unwrap()), "{error}");
    }
    let start = positions(&s);
    drag(&mut s, &[2], 0, 1_000_000).unwrap();
    let moved = positions(&s);
    assert_eq!((moved[0], moved[1], moved[2]), ((start[0].0, start[0].1 + 1_000_000), start[1], (start[2].0, start[2].1 + 1_000_000)));

    let mut locked = s.project().unwrap().clone();
    Arc::make_mut(&mut locked.board).footprints[0].locked = true;
    s.open_snapshot(Arc::new(locked));
    let error = unchanged(&mut s, |s| drag(s, &[2], 0, 1_000_000));
    assert!(error.to_string().contains("Locked footprints"), "{error}");
}

/// Reference dimensions only measure: they tie no group, so a drag on a board with reference
/// dimensions only places exactly what the same drag places on a board without dimensions.
#[test]
fn a_drag_with_reference_dimensions_only_moves_the_selection_alone() {
    let mut plain = raised();
    let mut s = raised();
    let (a0, a1) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None));
    add(&mut s, "horizontal", a0, a1);
    assert_eq!(group(&s, &[0]), std::collections::BTreeSet::from([footprint_id(&s, 0)]));
    for session in [&mut plain, &mut s] {
        drag(session, &[0], 1_000_000, 2_000_000).unwrap();
    }
    assert_eq!(s.project().unwrap().board.footprints(), plain.project().unwrap().board.footprints());
}

/// The drag preview shows the whole group and its track ends exactly where the committed drag
/// puts them.
#[test]
fn the_drag_preview_places_the_group_as_the_committed_drag_does() {
    let (mut s, layer) = routed();
    let (a0, a1) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None));
    driving(&mut s, "horizontal", a0, a1);
    let on_f = pad_center(&s, 1, "2");
    track(&mut s, layer, on_f, crate::schematic::Point { x_nm: on_f.x_nm, y_nm: on_f.y_nm + 6_000_000 });
    let source = s.snapshot().unwrap();
    let items = crate::board::clipboard::BoardSelection::parse(&json!({"footprints":group(&s, &[0])})).unwrap();
    let plan = crate::board::movement::MovePlan::new(source.clone(), source.board_target().unwrap(), items).unwrap();
    let delta = crate::schematic::Point { x_nm: 2_000_000, y_nm: 1_000_000 };
    let preview = plan.followed(plan.at(delta).unwrap()).unwrap();

    drag(&mut s, &[0], delta.x_nm, delta.y_nm).unwrap();
    let committed = s.project().unwrap();
    let (old, new) = (&source.board.footprints()[1], &committed.board.footprints()[1]);
    assert_eq!((new.x_nm, new.y_nm), (old.x_nm + delta.x_nm, old.y_nm + delta.y_nm), "part 1 moves with the drag");
    assert_eq!(preview.board.footprints(), committed.board.footprints());
    assert_eq!(preview.board.tracks, committed.board.tracks);
}

/// A saved live dimension can name a part that is no longer on the board; the group of a drag
/// leaves that part out, so the drag reaches the ordinary move review of that lost dimension
/// instead of a refusal of the selection, and moves once the loss is accepted.
#[test]
fn a_drag_group_leaves_out_a_part_missing_from_the_board() {
    let mut s = raised();
    let (a0, a1) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None));
    driving(&mut s, "horizontal", a0, a1);
    let (first, missing) = (footprint_id(&s, 0), footprint_id(&s, 1));
    let mut dangling = s.project().unwrap().clone();
    Arc::make_mut(&mut dangling.board).footprints.remove(1);
    s.open_snapshot(Arc::new(dangling));
    let picked = std::collections::BTreeSet::from([first.clone()]);
    let project = s.project().unwrap();
    let group = project.board_view(project.board_target().unwrap()).unwrap().dimension_group(&picked);
    assert!(!group.contains(&missing), "{group:?}");
    assert_eq!(group, picked);
    let params = json!({"items":{"footprints":group},"dx_nm":1_000_000,"dy_nm":0});
    let error = unchanged(&mut s, |s| run(s, MOVE_ITEMS, params.clone()));
    assert_eq!(error.details()["reason"], json!("would_lose"), "{error}");
    let start = positions(&s)[0];
    let preview = reviewed(&mut s, MOVE_ITEMS, params);
    run(&mut s, APPLY, decision(&preview)).unwrap();
    assert_eq!(positions(&s)[0], (start.0 + 1_000_000, start.1));
}
