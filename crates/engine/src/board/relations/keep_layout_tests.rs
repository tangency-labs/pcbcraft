//! Keep layout: a quarter turn of a part turns its whole dimension-connected group rigidly with
//! its driving dimensions, in one undo step. Other angles, and a turn that a dimension from the
//! board origin holds, are refused with the dimension named. Moves are as in Least movement.

use super::{commands::*, follow_tests::*, tests::*};
use crate::{
    CommandError, Session,
    persistence::{Documents, decode_documents, encode_documents, test_board_path},
};
use serde_json::{Value, json};

const SET: &str = "pcb.set_dimension_follow";

/// Choose the board's follow mode through the command MCP clients use.
fn follow_mode(s: &mut Session, mode: &str) -> Result<Value, CommandError> {
    s.execute(SET, &json!({"mode":mode,"expected_revision":s.revision()}))
}

/// Every listed dimension row.
fn list(s: &mut Session) -> Value {
    run(s, LIST, json!({})).unwrap()["relations"].clone()
}

/// The kind and signed target of one listed driving row.
fn kind_and_target(s: &mut Session, id: &Value) -> (String, i64) {
    let rows = list(s);
    let row = rows.as_array().unwrap().iter().find(|r| &r["id"] == id).unwrap().clone();
    (row["kind"].as_str().unwrap().to_owned(), row["target_nm"].as_i64().unwrap())
}

/// The board document with its format header replaced.
fn relabel(saved: &Documents, from: &str, to: &str) -> Documents {
    let path = test_board_path(saved);
    let mut documents = saved.clone();
    let text = String::from_utf8(saved[&path].clone()).unwrap().replacen(from, to, 1);
    documents.insert(path, text.into_bytes());
    documents
}

/// The saved board format header.
fn board_format(s: &Session) -> String {
    let saved = bytes(s);
    serde_json::from_slice::<Value>(&saved[&test_board_path(&saved)]).unwrap()["format"].as_str().unwrap().to_owned()
}

/// A turn by 90, 180 or 270 degrees turns every part tied to the turned one by driving
/// dimensions rigidly about the turned part's origin. Each driving dimension turns with them:
/// horizontal and vertical swap on a quarter turn, and the signed value follows the new
/// direction, so it still measures the same pair. One undo restores parts and dimensions.
#[test]
fn a_quarter_turn_keeps_the_layout_and_turns_its_driving_dimensions() {
    let mut s = raised();
    let (a0, a1, a2) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None), pick(&mut s, 2, "fp.origin", None));
    let across = driving(&mut s, "horizontal", a0.clone(), a2);
    let up = driving(&mut s, "vertical", a0, a1);
    let (h, v) = (measured(&mut s, &across), measured(&mut s, &up));
    follow_mode(&mut s, "keep_layout").unwrap();
    let start = s.project().unwrap().board.footprints().to_vec();
    let listed = list(&mut s);
    let centre = (start[0].x_nm, start[0].y_nm);

    for by in [90_u16, 180, 270] {
        turn(&mut s, 0, by).unwrap();
        for (before, after) in start.iter().zip(s.project().unwrap().board.footprints()) {
            let (dx, dy) = crate::board::rotate(before.x_nm - centre.0, before.y_nm - centre.1, by);
            assert_eq!((after.x_nm, after.y_nm, after.rotation), (centre.0 + dx, centre.1 + dy, (before.rotation + by) % 360), "{by}");
        }
        let swapped = by != 180;
        let ((hx, hy), (vx, vy)) = (crate::board::rotate(h, 0, by), crate::board::rotate(0, v, by));
        let expect = |swap: &str, keep: &str| if swapped { swap.to_owned() } else { keep.to_owned() };
        assert_eq!(kind_and_target(&mut s, &across), (expect("vertical", "horizontal"), hx + hy), "{by}");
        assert_eq!(kind_and_target(&mut s, &up), (expect("horizontal", "vertical"), vx + vy), "{by}");
        assert_eq!((measured(&mut s, &across), measured(&mut s, &up)), (hx + hy, vx + vy), "{by}");

        s.execute("edit.undo", &Value::Null).unwrap();
        assert_eq!(s.project().unwrap().board.footprints(), &start[..]);
        assert_eq!(list(&mut s), listed);
    }
}

/// A turn the driving dimensions cannot follow (not a quarter turn) is refused with the
/// dimension named, from either part, and nothing changes. A part without dimensions turns.
#[test]
fn keep_layout_refuses_a_turn_off_the_quarter_turns() {
    let mut s = raised();
    let (a0, a2) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 2, "fp.origin", None));
    let across = driving(&mut s, "horizontal", a0, a2);
    follow_mode(&mut s, "keep_layout").unwrap();
    for index in [0, 2] {
        let error = unchanged(&mut s, |s| turn(s, index, 30));
        assert_eq!((&error.details()["reason"], &error.details()["rows"]["id"]), (&json!("quarter_turns_only"), &across), "{error}");
        assert!(error.to_string().contains(across.as_str().unwrap()), "{error}");
    }
    turn(&mut s, 1, 30).unwrap();
    assert_eq!(s.project().unwrap().board.footprints()[1].rotation, 30);
}

/// A dimension from the board origin is not turned: a group turn that would change it is
/// refused with it named. A turn about the held pick itself keeps it, so the group turns.
#[test]
fn keep_layout_refuses_a_turn_that_a_dimension_from_the_board_origin_holds() {
    let mut s = fixture(false);
    let (a0, a2) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 2, "fp.origin", None));
    let held = driving(&mut s, "horizontal", origin(), a0.clone());
    let across = driving(&mut s, "horizontal", a0, a2);
    follow_mode(&mut s, "keep_layout").unwrap();
    let error = unchanged(&mut s, |s| turn(s, 2, 90));
    assert_eq!((&error.details()["reason"], &error.details()["rows"]["id"]), (&json!("held_by_origin"), &held), "{error}");

    let x = measured(&mut s, &held);
    turn(&mut s, 0, 90).unwrap();
    assert_eq!(kind_and_target(&mut s, &held), ("horizontal".to_owned(), x));
    assert_eq!(measured(&mut s, &held), x);
    assert_eq!(kind_and_target(&mut s, &across).0, "vertical");
}

/// A turn that would hand the axis a dimension from the board origin sets to a turned dimension
/// is refused with the origin dimension named, even when the turn keeps that dimension's value:
/// one placement axis keeps one driving dimension.
#[test]
fn keep_layout_refuses_a_turn_that_gives_an_origin_held_axis_a_second_dimension() {
    let mut s = fixture(false);
    let f = s.project().unwrap().board.footprints()[1].clone();
    let params = json!({"footprint":format!("footprint-{}", f.id),"x_nm":f.x_nm,"y_nm":f.y_nm + 10_000_000,"rotation":0});
    run(&mut s, crate::SET_FOOTPRINT_TRANSFORM, params).unwrap();
    let (a0, a1) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None));
    let held = driving(&mut s, "horizontal", origin(), a1.clone());
    driving(&mut s, "vertical", a0, a1);
    follow_mode(&mut s, "keep_layout").unwrap();
    for by in [90_u16, 270] {
        let error = unchanged(&mut s, |s| turn(s, 0, by));
        assert_eq!((&error.details()["reason"], &error.details()["rows"]["id"]), (&json!("held_by_origin"), &held), "{by}: {error}");
    }
}

/// Moves keep dimensions the same way in both modes.
#[test]
fn keep_layout_moves_parts_as_least_movement_does() {
    let placed: Vec<_> = ["least_movement", "keep_layout"]
        .into_iter()
        .map(|mode| {
            let mut s = raised();
            let (a0, a1, a2) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None), pick(&mut s, 2, "fp.origin", None));
            driving(&mut s, "horizontal", a0.clone(), a2);
            driving(&mut s, "vertical", a0, a1);
            follow_mode(&mut s, mode).unwrap();
            shift(&mut s, &[0], 1_000_000, -2_000_000).unwrap();
            positions(&s)
        })
        .collect();
    assert_eq!(placed[0], placed[1]);
}

/// Least movement is the default and is never saved, so boards keep their bytes. Keep layout
/// is one undo step, shows in the board inspection and saves as board format 89, which only
/// accepts the setting with that header.
#[test]
fn the_follow_mode_is_a_board_setting_saved_only_for_keep_layout() {
    let mut s = fixture(false);
    let (plain, plain_format, revision) = (bytes(&s), board_format(&s), s.revision());
    follow_mode(&mut s, "least_movement").unwrap();
    assert_eq!(s.revision(), revision, "the default changes nothing");
    let error = unchanged(&mut s, |s| follow_mode(s, "rigid"));
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");

    follow_mode(&mut s, "keep_layout").unwrap();
    assert!(s.revision() > revision);
    assert_eq!(s.inspect()["project"]["boards"][0]["dimension_follow"], "keep_layout");
    let saved = bytes(&s);
    let text = String::from_utf8(saved[&test_board_path(&saved)].clone()).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/90");
    assert!(text.contains("\"dimension_follow\": \"keep_layout\""), "{text}");
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let error = decode_documents(&relabel(&saved, "pcbcraft-board/90", &plain_format)).err().unwrap();
    assert!(error.contains("dimension_follow"), "{error}");
    let error = decode_documents(&relabel(&plain, &plain_format, "pcbcraft-board/90")).err().unwrap();
    assert!(error.contains("dimension_follow"), "{error}");

    s.execute("edit.undo", &Value::Null).unwrap();
    assert_eq!(bytes(&s), plain);
    follow_mode(&mut s, "keep_layout").unwrap();
    follow_mode(&mut s, "least_movement").unwrap();
    assert_eq!(s.inspect()["project"]["boards"][0].get("dimension_follow"), None);
    assert_eq!(bytes(&s), plain);
}
