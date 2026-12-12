//! Turn and move that keep placement dimensions (Least movement): the parts the command places
//! stay where it puts them, and the parts placed from them by driving dimensions follow along
//! each axis so every driving dimension keeps its measure.

use super::{commands::*, tests::*};
use crate::{CommandError, Session, board::movement::MOVE_ITEMS, persistence::encode_documents};
use serde_json::{Value, json};
use std::sync::Arc;

/// Each placement's native position in ID order.
fn positions(s: &Session) -> Vec<(i64, i64)> {
    s.project().unwrap().board.footprints().iter().map(|f| (f.x_nm, f.y_nm)).collect()
}

/// The live signed measure of one listed row.
fn measured(s: &mut Session, id: &Value) -> i64 {
    let rows = run(s, LIST, json!({})).unwrap()["relations"].as_array().unwrap().clone();
    rows.into_iter().find(|r| &r["id"] == id).unwrap()["measure"]["signed_nm"].as_i64().unwrap()
}

/// The native ID string of one placement.
fn footprint_id(s: &Session, index: usize) -> String {
    format!("footprint-{}", s.project().unwrap().board.footprints()[index].id)
}

/// Add a dimension and make it driving at its current measure.
fn driving(s: &mut Session, kind: &str, a: Value, b: Value) -> Value {
    let id = add(s, kind, a, b);
    run(s, EDIT, json!({"id":id,"edit":{"driving":true}})).unwrap();
    id
}

/// Move placements by a whole-nanometre step through the native selection move.
fn shift(s: &mut Session, indexes: &[usize], dx_nm: i64, dy_nm: i64) -> Result<Value, CommandError> {
    let footprints: Vec<_> = indexes.iter().map(|&i| footprint_id(s, i)).collect();
    run(s, MOVE_ITEMS, json!({"items":{"footprints":footprints},"dx_nm":dx_nm,"dy_nm":dy_nm}))
}

/// Turn one placement in place through the native transform command.
fn turn(s: &mut Session, index: usize, rotation: u16) -> Result<Value, CommandError> {
    let f = s.project().unwrap().board.footprints()[index].clone();
    run(s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":format!("footprint-{}", f.id),"x_nm":f.x_nm,"y_nm":f.y_nm,"rotation":rotation}))
}

/// Part 1 sits 3 mm above the others so a vertical dimension to it has a nonzero measure.
fn raised() -> Session {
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
