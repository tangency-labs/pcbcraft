//! Driving placement dimensions: a driving row places its second pick in closed form, one
//! driving row per placement axis, with the rows on each axis forming a tree.

use super::{commands::*, tests::*};
use crate::board::movement::MOVE_ITEMS;
use crate::{
    Session,
    persistence::{decode_documents, encode_documents, test_board_path},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Return each placement's native position in ID order.
fn positions(s: &Session) -> Vec<(i64, i64)> {
    s.project().unwrap().board.footprints().iter().map(|f| (f.x_nm, f.y_nm)).collect()
}

/// Read one listed relation row by ID.
fn row(s: &mut Session, id: &Value) -> Value {
    let rows = run(s, LIST, json!({})).unwrap()["relations"].as_array().unwrap().clone();
    rows.into_iter().find(|r| &r["id"] == id).unwrap()
}

/// The live signed projection of a listed row.
fn measured(s: &mut Session, id: &Value) -> i64 {
    row(s, id)["measure"]["signed_nm"].as_i64().unwrap()
}

/// Edit one relation through the public command.
fn edit(s: &mut Session, id: &Value, edit: Value) -> Result<Value, crate::CommandError> {
    run(s, EDIT, json!({"id":id,"edit":edit}))
}

/// The native board header written for the current snapshot.
fn board_format(s: &Session) -> Value {
    let docs = bytes(s);
    serde_json::from_slice::<Value>(&docs[&test_board_path(&docs)]).unwrap()["format"].clone()
}

fn footprint_id(s: &Session, index: usize) -> String {
    format!("footprint-{}", s.project().unwrap().board.footprints()[index].id)
}

/// Switching to driving moves nothing; a new value moves the second pick and every part placed
/// from it on that axis, as one undo step, and driving rows save as board format 73 and reopen.
#[test]
fn editing_a_driving_value_moves_the_second_pick_and_its_followers() {
    let mut s = fixture(false);
    let plain_format = board_format(&s);
    let (a0, a1, a2) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None), pick(&mut s, 2, "fp.origin", None));
    let to_first = add(&mut s, "horizontal", origin(), a0.clone());
    let first_to_third = add(&mut s, "horizontal", a0, a2);
    let start = positions(&s);

    // Switching a reference to driving keeps the current placement as its value.
    let switched = edit(&mut s, &to_first, json!({"driving":true})).unwrap();
    assert_eq!((&switched["driving"], &switched["moved"]), (&json!(true), &json!([])));
    edit(&mut s, &first_to_third, json!({"driving":true})).unwrap();
    assert_eq!(positions(&s), start);
    let listed = row(&mut s, &to_first);
    assert_eq!((&listed["status"], &listed["axes_set"]), (&json!("driving"), &json!(["x"])));
    assert_eq!(listed["target_nm"], listed["measure"]["signed_nm"]);

    // A new value moves the driven part along that axis only, and the part it drives follows.
    let before = measured(&mut s, &to_first);
    let delta = before.signum() * 1_000_000;
    let moved = edit(&mut s, &to_first, json!({"value_nm":before.abs() + 1_000_000})).unwrap();
    assert_eq!(moved["moved"], json!([footprint_id(&s, 0), footprint_id(&s, 2)]));
    assert_eq!(moved["driving"], true);
    assert_eq!(positions(&s), vec![(start[0].0 + delta, start[0].1), start[1], (start[2].0 + delta, start[2].1)]);
    assert_eq!(measured(&mut s, &to_first), before + delta);
    let rows = run(&mut s, LIST, json!({})).unwrap();

    // One undo step restores positions and the value; nothing is re-solved on undo.
    s.execute("edit.undo", &Value::Null).unwrap();
    assert_eq!(positions(&s), start);
    assert_eq!(row(&mut s, &to_first)["target_nm"], json!(before));
    s.execute("edit.redo", &Value::Null).unwrap();
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"], rows["relations"]);

    // Switching and setting a value in one edit; a vertical row moves only Y.
    let vertical = add(&mut s, "vertical", origin(), a1);
    let mid = positions(&s);
    let up = measured(&mut s, &vertical);
    let r = edit(&mut s, &vertical, json!({"driving":true,"value_nm":up.abs() + 2_000_000})).unwrap();
    assert_eq!(r["moved"], json!([footprint_id(&s, 1)]));
    assert_eq!(positions(&s)[1], (mid[1].0, mid[1].1 + up.signum() * 2_000_000));

    // Driving rows save under their own board format and reopen byte for byte.
    assert_eq!(board_format(&s), "pcbcraft-board/73");
    let docs = bytes(&s);
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&docs).unwrap());
    assert_eq!(run(&mut reopened, LIST, json!({})).unwrap()["relations"], run(&mut s, LIST, json!({})).unwrap()["relations"]);
    assert_eq!(positions(&reopened), positions(&s));

    // Back to reference: nothing moves and the earlier header returns.
    let placed = positions(&s);
    for id in [&to_first, &first_to_third, &vertical] {
        assert_eq!(edit(&mut s, id, json!({"driving":false})).unwrap()["moved"], json!([]));
    }
    assert_eq!(positions(&s), placed);
    assert_eq!(board_format(&s), plain_format);
}

/// After a native move takes the driven part across its first pick, a new value places it on
/// the side it is on now, not the side the dimension was authored on.
#[test]
fn a_new_value_lands_on_the_current_side_after_a_native_move_across_the_anchor() {
    let mut s = fixture(false);
    let a0 = pick(&mut s, 0, "fp.origin", None);
    let dimension = add(&mut s, "horizontal", origin(), a0);
    edit(&mut s, &dimension, json!({"driving":true})).unwrap();
    let authored = measured(&mut s, &dimension);
    let items = json!({"footprints":[footprint_id(&s, 0)]});
    let preview = reviewed(&mut s, MOVE_ITEMS, json!({"items":items,"dx_nm":-2 * authored,"dy_nm":0}));
    run(&mut s, APPLY, decision(&preview)).unwrap();
    assert_eq!(measured(&mut s, &dimension), -authored);

    let value = authored.abs() + 1_000_000;
    edit(&mut s, &dimension, json!({"value_nm":value})).unwrap();
    assert_eq!(measured(&mut s, &dimension), -authored.signum() * value);
    assert_eq!(row(&mut s, &dimension)["target_nm"], row(&mut s, &dimension)["measure"]["signed_nm"]);
}

#[test]
fn a_second_driving_dimension_on_a_set_axis_is_refused_or_kept_as_reference() {
    let mut s = fixture(false);
    let (a0, a1) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None));
    let first = add(&mut s, "horizontal", origin(), a0.clone());
    edit(&mut s, &first, json!({"driving":true})).unwrap();
    let second = add(&mut s, "horizontal", a1.clone(), a0.clone());
    let refused = unchanged(&mut s, |s| edit(s, &second, json!({"driving":true})));
    assert!(refused.to_string().contains(first.as_str().unwrap()), "{refused}");

    // Once both parts hang from the board origin, the second row is implied: it stays a reference.
    let anchor = add(&mut s, "horizontal", origin(), a1);
    edit(&mut s, &anchor, json!({"driving":true})).unwrap();
    let kept = edit(&mut s, &second, json!({"driving":true})).unwrap();
    assert_eq!((&kept["driving"], &kept["moved"]), (&json!(false), &json!([])));
    assert_eq!(row(&mut s, &second)["status"], "reference");
    let value = measured(&mut s, &second).abs() + 1_000_000;
    let conflict = unchanged(&mut s, |s| edit(s, &second, json!({"driving":true,"value_nm":value})));
    assert!(conflict.to_string().contains(first.as_str().unwrap()), "{conflict}");

    // A row back to its own ancestor would close a loop: implied, so kept as a reference.
    let mut s = fixture(false);
    let (a0, a1) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None));
    let forward = add(&mut s, "horizontal", a0.clone(), a1.clone());
    edit(&mut s, &forward, json!({"driving":true})).unwrap();
    let back = add(&mut s, "horizontal", a1, a0);
    assert_eq!(edit(&mut s, &back, json!({"driving":true})).unwrap()["driving"], false);
    let value = measured(&mut s, &back).abs() + 1_000_000;
    let loop_ = unchanged(&mut s, |s| edit(s, &back, json!({"driving":true,"value_nm":value})));
    assert!(loop_.to_string().contains(forward.as_str().unwrap()), "{loop_}");
}

#[test]
fn slanted_reference_locked_and_dry_run_edits_move_nothing() {
    let mut s = fixture(false);
    let (a0, a1) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None));
    let slanted = add(&mut s, "aligned", a0.clone(), a1);
    let refused = unchanged(&mut s, |s| edit(s, &slanted, json!({"driving":true})));
    assert!(refused.to_string().contains("only measure"), "{refused}");

    let dimension = add(&mut s, "horizontal", origin(), a0);
    let value = measured(&mut s, &dimension).abs() + 1_000_000;
    let reference = unchanged(&mut s, |s| edit(s, &dimension, json!({"value_nm":value})));
    assert!(reference.to_string().contains("driving"), "{reference}");

    edit(&mut s, &dimension, json!({"driving":true})).unwrap();
    let before = (s.snapshot().unwrap(), s.revision());
    let planned = run(&mut s, EDIT, json!({"id":dimension,"edit":{"value_nm":value},"dry_run":true})).unwrap();
    assert_eq!(planned["moved"], json!([footprint_id(&s, 0)]));
    assert!(Arc::ptr_eq(&before.0, &s.snapshot().unwrap()));
    assert_eq!(before.1, s.revision());

    let mut locked = s.project().unwrap().clone();
    Arc::make_mut(&mut locked.board).footprints[0].locked = true;
    s.open_snapshot(Arc::new(locked));
    let error = unchanged(&mut s, |s| edit(s, &dimension, json!({"value_nm":value})));
    let message = error.to_string();
    assert!(message.contains(dimension.as_str().unwrap()) && message.contains("Locked footprints"), "{message}");
}

#[test]
fn driving_rows_need_board_format_73_and_one_driver_per_axis() {
    let mut s = fixture(false);
    let (a0, a1) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None));
    let first = add(&mut s, "horizontal", origin(), a0.clone());
    edit(&mut s, &first, json!({"driving":true})).unwrap();
    add(&mut s, "horizontal", a1, a0);
    let docs = bytes(&s);
    let path = test_board_path(&docs);
    let board: Value = serde_json::from_slice(&docs[&path]).unwrap();
    let decode = |changed: &Value| {
        let mut doc = docs.clone();
        doc.insert(path.clone(), serde_json::to_vec(changed).unwrap());
        decode_documents(&doc).map(drop)
    };
    let mut older = board.clone();
    older["format"] = json!(crate::persistence::CURRENT_BOARD_FORMAT);
    assert!(decode(&older).unwrap_err().contains("format 73"));
    let mut without = board.clone();
    without["relations"]["relations"][0]["driving"] = json!(false);
    assert!(decode(&without).unwrap_err().contains("format 73"));
    let mut twice = board.clone();
    twice["relations"]["relations"][1]["driving"] = json!(true);
    assert!(decode(&twice).unwrap_err().contains("one driving"));
    // A driving row with a lost reference places nothing, so it does not hold the axis.
    let mut lost = twice.clone();
    lost["relations"]["relations"][0]["state"] = json!({"kind":"lost","since_revision":1});
    decode(&lost).unwrap();
}
