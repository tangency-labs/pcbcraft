//! Driving placement dimensions: a driving row places its second pick in closed form, one
//! driving row per placement axis, with the rows on each axis forming a tree.

use super::{commands::*, tests::*};
use crate::board::movement::MOVE_ITEMS;
use crate::{
    Session,
    persistence::{decode_documents, decode_documents_with_relation_policy, encode_documents, test_board_path},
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
/// from it on that axis, as one undo step, and driving rows save as board format 80 and reopen.
#[test]
fn editing_a_driving_value_moves_the_second_pick_and_its_followers() {
    let mut s = fixture(false);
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
    assert_eq!(board_format(&s), "pcbcraft-board/80");
    let docs = bytes(&s);
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&docs).unwrap());
    assert_eq!(run(&mut reopened, LIST, json!({})).unwrap()["relations"], run(&mut s, LIST, json!({})).unwrap()["relations"]);
    assert_eq!(positions(&reopened), positions(&s));

    // Back to reference: nothing moves and the reference-only header returns.
    let placed = positions(&s);
    for id in [&to_first, &first_to_third, &vertical] {
        assert_eq!(edit(&mut s, id, json!({"driving":false})).unwrap()["moved"], json!([]));
    }
    assert_eq!(positions(&s), placed);
    assert_eq!(board_format(&s), crate::persistence::RELATIONS_BOARD_FORMAT);
}

/// A driving dimension from the board origin refuses a native move across its first pick. As a
/// reference it lets the part move, and a new driving value then places it on the side it is
/// on now, not the side the dimension was authored on.
#[test]
fn a_new_value_lands_on_the_current_side_after_a_native_move_across_the_anchor() {
    let mut s = fixture(false);
    let a0 = pick(&mut s, 0, "fp.origin", None);
    let dimension = add(&mut s, "horizontal", origin(), a0);
    edit(&mut s, &dimension, json!({"driving":true})).unwrap();
    let authored = measured(&mut s, &dimension);
    let items = json!({"footprints":[footprint_id(&s, 0)]});
    let across = json!({"items":items,"dx_nm":-2 * authored,"dy_nm":0});
    let error = unchanged(&mut s, |s| run(s, MOVE_ITEMS, across.clone()));
    assert_eq!((&error.details()["reason"], &error.details()["rows"]["id"]), (&json!("held_by_origin"), &dimension), "{error}");
    edit(&mut s, &dimension, json!({"driving":false})).unwrap();
    let preview = reviewed(&mut s, MOVE_ITEMS, across);
    run(&mut s, APPLY, decision(&preview)).unwrap();
    assert_eq!(measured(&mut s, &dimension), -authored);

    let value = authored.abs() + 1_000_000;
    edit(&mut s, &dimension, json!({"driving":true,"value_nm":value})).unwrap();
    assert_eq!(measured(&mut s, &dimension), -authored.signum() * value);
    assert_eq!(row(&mut s, &dimension)["target_nm"], row(&mut s, &dimension)["measure"]["signed_nm"]);
}

/// At zero projection, a reference can become driving with an explicit value on its stored
/// side. Switching without a value still refuses and leaves the reference free to measure.
#[test]
fn a_zero_measure_reference_can_become_driving_with_an_explicit_value() {
    let mut s = fixture(false);
    let a0 = pick(&mut s, 0, "fp.origin", None);
    let dimension = add(&mut s, "horizontal", origin(), a0);
    let authored = measured(&mut s, &dimension);
    let footprint = footprint_id(&s, 0);
    let preview = reviewed(&mut s, MOVE_ITEMS, json!({"items":{"footprints":[footprint]},"dx_nm":-authored,"dy_nm":0}));
    run(&mut s, APPLY, decision(&preview)).unwrap();
    assert_eq!(measured(&mut s, &dimension), 0);

    unchanged(&mut s, |s| edit(s, &dimension, json!({"driving":true})));
    let value = authored.abs() + 1_000_000;
    let changed = edit(&mut s, &dimension, json!({"driving":true,"value_nm":value})).unwrap();
    assert_eq!((&changed["driving"], &changed["moved"]), (&json!(true), &json!([footprint])));
    assert_eq!(measured(&mut s, &dimension), authored.signum() * value);
}

/// Add a dimension through the public command, asking for it to be driving.
fn add_driving(s: &mut Session, kind: &str, a: Value, b: Value) -> Result<Value, crate::CommandError> {
    run(s, ADD, json!({"relation":{"kind":kind,"refs":[a,b]},"driving":true}))
}

/// Adding a dimension as driving gives the outcomes of making it driving, in one command and one
/// undo step: a free axis is set at its current value, an implied one is added as a reference,
/// and a second setter or a slanted one is refused with the existing dimension named and nothing added.
#[test]
fn adding_a_driving_dimension_sets_a_free_axis_or_keeps_an_implied_one_as_reference() {
    let mut s = fixture(false);
    let (a0, a1, a2) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None), pick(&mut s, 2, "fp.origin", None));
    let start = positions(&s);
    let undo = s.undo.len();
    let first = add_driving(&mut s, "horizontal", origin(), a0.clone()).unwrap();
    assert_eq!(first["driving"], true);
    assert_eq!((s.undo.len(), positions(&s)), (undo + 1, start.clone()));
    assert_eq!(row(&mut s, &first["id"])["status"], "driving");
    let plain = run(&mut s, ADD, json!({"relation":{"kind":"vertical","refs":[origin(),a2.clone()]}})).unwrap();
    assert_eq!(plain["driving"], false);

    // A second setter from another root is refused, naming the dimension that sets the axis.
    let refused = unchanged(&mut s, |s| add_driving(s, "horizontal", a1.clone(), a0.clone()));
    assert!(matches!(refused, crate::CommandError::RelationRefused { reason: "axis_already_set", .. }), "{refused:?}");
    assert!(refused.to_string().contains(first["id"].as_str().unwrap()), "{refused}");

    // Once both parts hang from the board origin, the same dimension is implied: a reference.
    add_driving(&mut s, "horizontal", origin(), a1.clone()).unwrap();
    let kept = add_driving(&mut s, "horizontal", a1, a0.clone()).unwrap();
    assert_eq!(kept["driving"], false);
    assert_eq!(row(&mut s, &kept["id"])["status"], "reference");

    // A slanted distance only measures.
    let slanted = unchanged(&mut s, |s| add_driving(s, "aligned", a0, a2));
    assert!(matches!(slanted, crate::CommandError::RelationRefused { reason: "not_driving", .. }), "{slanted:?}");
    assert_eq!(positions(&s), start);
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
fn driving_rows_need_board_format_80_and_one_driver_per_axis() {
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
    for header in ["pcbcraft-board/43", crate::persistence::CURRENT_BOARD_FORMAT] {
        let mut older = board.clone();
        older["format"] = json!(header);
        let mut doc = docs.clone();
        doc.insert(path.clone(), serde_json::to_vec(&older).unwrap());
        for read_early in [true, false] {
            let error = decode_documents_with_relation_policy(&doc, read_early).unwrap_err();
            assert!(error.contains("driving relations require board format 80"), "{header}: {error}");
        }
    }
    let mut without = board.clone();
    without["relations"]["relations"][0]["driving"] = json!(false);
    assert!(decode(&without).unwrap_err().contains("format 80"));
    let mut twice = board.clone();
    twice["relations"]["relations"][1]["driving"] = json!(true);
    assert!(decode(&twice).unwrap_err().contains("one driving"));
    // A driving row with a lost reference places nothing, so it does not hold the axis.
    let mut lost = twice.clone();
    lost["relations"]["relations"][0]["state"] = json!({"kind":"lost","since_revision":1});
    decode(&lost).unwrap();
}

/// Format 80 carries every format 75 and 79 record alongside driving relations, while formats
/// 75 and 79 themselves refuse driving rows; switching the last driving relation back to a
/// reference selects format 96 until the last relation is deleted.
#[test]
fn driving_rows_combine_with_format_75_and_79_records() {
    let mut s = fixture(false);
    let symbols = s.project().unwrap().symbols().iter().map(|sym| sym.id()).collect::<Vec<_>>();
    run(&mut s, crate::CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"2"},"to":{"symbol":symbols[1],"terminal":"1"}})).unwrap();
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})).unwrap();
    let mut masked = s.inspect()["project"]["board"]["setup"].clone();
    masked["stackup"]["front_solder_mask"] = json!({"thickness_nm":20_000,"dk_millionths":3_800_000});
    run(&mut s, crate::SET_BOARD_SETUP, json!({"setup":masked})).unwrap();
    let mut layers = crate::board::track::tests::copper_layers(&s);
    layers.sort();
    let net = s.project().unwrap().net_registry.records[0].id;
    let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":5_000_000,"y_nm":0},{"x_nm":5_000_000,"y_nm":5_000_000},{"x_nm":0,"y_nm":5_000_000}]);
    run(&mut s, crate::board::zones::ADD_ZONE, json!({"layers":layers,"net":net,"points":points,"options":crate::board::zones::Options::default()}))
        .unwrap();
    let zone = s.project().unwrap().board.zones[0].id;
    assert_eq!(board_format(&s), "pcbcraft-board/79");
    let a0 = pick(&mut s, 0, "fp.origin", None);
    let relation = add(&mut s, "horizontal", origin(), a0);
    assert_eq!(board_format(&s), crate::persistence::RELATIONS_BOARD_FORMAT);

    // Driving relation on a format-79 board upgrades to format 80, round-trips, and format 79 refuses it.
    edit(&mut s, &relation, json!({"driving":true})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/80");
    let docs_79 = bytes(&s);
    let reopened = decode_documents(&docs_79).unwrap();
    assert_eq!(reopened.board.zones[0].layers, layers);
    assert!(reopened.board.setup.as_ref().is_some_and(crate::board::setup::BoardSetup::has_solder_mask));
    assert_eq!(encode_documents(reopened).unwrap(), docs_79);
    let path = test_board_path(&docs_79);
    let mut as_79: Value = serde_json::from_slice(&docs_79[&path]).unwrap();
    as_79["format"] = json!("pcbcraft-board/79");
    let mut doc_as_79 = docs_79.clone();
    doc_as_79.insert(path.clone(), serde_json::to_vec(&as_79).unwrap());
    assert!(decode_documents_with_relation_policy(&doc_as_79, true).unwrap_err().contains("format 80"));

    // Adding a zone minimum width (format 75 feature) still writes format 80 and round-trips,
    // format 75 refuses the driving row, and making the relation reference returns to format 75.
    let options = crate::board::zones::Options { min_width_nm: 250_000, ..s.project().unwrap().board.zones[0].options.clone() };
    run(&mut s, crate::board::zones::SET_ZONE, json!({"zone":zone,"options":options})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/80");
    let docs_75 = bytes(&s);
    let reopened = decode_documents(&docs_75).unwrap();
    assert_eq!(reopened.board.zones[0].options.min_width_nm, 250_000);
    assert_eq!(encode_documents(reopened).unwrap(), docs_75);
    let mut as_75: Value = serde_json::from_slice(&docs_75[&path]).unwrap();
    as_75["format"] = json!("pcbcraft-board/75");
    let mut doc_as_75 = docs_75.clone();
    doc_as_75.insert(path, serde_json::to_vec(&as_75).unwrap());
    assert!(decode_documents_with_relation_policy(&doc_as_75, true).unwrap_err().contains("format 80"));

    edit(&mut s, &relation, json!({"driving":false})).unwrap();
    assert_eq!(board_format(&s), crate::persistence::RELATIONS_BOARD_FORMAT);
    run(&mut s, DELETE, json!({"ids":[relation]})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/75");
}

/// A board with a curved Board Outline keeps format 85 when a relation becomes driving: format 85
/// accepts driving rows without requiring one, format 80 refuses drawing arcs, and removing the
/// curved outline moves the driving board to format 80.
#[test]
fn driving_rows_on_a_board_with_a_curved_outline_save_as_format_85() {
    let mut s = fixture(false);
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})).unwrap();
    let outline = {
        let board = s.project().unwrap().boards().next().unwrap();
        board.layers().iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id
    };
    let arcs: Vec<Value> = [0, 1].map(|edge| json!({"edge":edge,"center":{"x_nm":10_000_000,"y_nm":0},"direction":"clockwise"})).into();
    let circle = json!({
        "layer":outline,
        "points":[{"x_nm":0,"y_nm":0},{"x_nm":20_000_000,"y_nm":0}],
        "closed":true,
        "arcs":arcs,
    });
    run(&mut s, crate::ADD_DRAWING, circle).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/85");
    let a0 = pick(&mut s, 0, "fp.origin", None);
    let relation = add(&mut s, "horizontal", origin(), a0);
    edit(&mut s, &relation, json!({"driving":true})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/85");

    let docs = bytes(&s);
    let reopened = decode_documents(&docs).unwrap();
    assert!(reopened.board.relations.as_deref().is_some_and(super::Relations::has_driving));
    assert!(reopened.board.drawings.as_ref().unwrap().items.iter().any(|item| item.closed && item.arcs.len() == 2));
    assert_eq!(encode_documents(reopened).unwrap(), docs);
    let path = test_board_path(&docs);
    let mut as_80: Value = serde_json::from_slice(&docs[&path]).unwrap();
    as_80["format"] = json!("pcbcraft-board/80");
    let mut doc_as_80 = docs.clone();
    doc_as_80.insert(path, serde_json::to_vec(&as_80).unwrap());
    assert!(decode_documents(&doc_as_80).unwrap_err().contains("curved drawings require"));

    // A reference-only relation keeps the curved board at 76; without the curved outline the
    // driving row needs format 80.
    edit(&mut s, &relation, json!({"driving":false})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/85");
    edit(&mut s, &relation, json!({"driving":true})).unwrap();
    let drawing = s.project().unwrap().board.drawings.as_ref().unwrap().items.iter().find(|item| !item.arcs.is_empty()).unwrap().id;
    run(&mut s, crate::DELETE_DRAWING, json!({"drawing":drawing})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/80");
    let docs = bytes(&s);
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
}

/// A driving relation together with a zone's unconnected-island area limit saves as format 82,
/// which carries both, and round-trips. Format 80 refuses the limit, formats 73 and 81 refuse the
/// driving row, and clearing either feature moves the board to the other's own format (80 or
/// 73); Undo restores the format 82 bytes.
#[test]
fn driving_rows_with_an_island_area_limit_select_format_82() {
    let mut s = fixture(false);
    let symbols = s.project().unwrap().symbols().iter().map(|sym| sym.id()).collect::<Vec<_>>();
    run(&mut s, crate::CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"2"},"to":{"symbol":symbols[1],"terminal":"1"}})).unwrap();
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})).unwrap();
    let layer = crate::board::track::tests::copper_layers(&s)[0];
    let net = s.project().unwrap().net_registry.records[0].id;
    let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":5_000_000,"y_nm":0},{"x_nm":5_000_000,"y_nm":5_000_000},{"x_nm":0,"y_nm":5_000_000}]);
    run(&mut s, crate::board::zones::ADD_ZONE, json!({"layer":layer,"net":net,"points":points,"options":crate::board::zones::Options::default()}))
        .unwrap();
    let zone = s.project().unwrap().board.zones[0].id;
    let plain = s.project().unwrap().board.zones[0].options.clone();
    let limited = crate::board::zones::Options { min_unconnected_island_area_nm2: 2_000_000_000_000, remove_unconnected_islands: false, ..plain };
    run(&mut s, crate::board::zones::SET_ZONE, json!({"zone":zone,"options":limited})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/73");

    let a0 = pick(&mut s, 0, "fp.origin", None);
    let relation = add(&mut s, "horizontal", origin(), a0);
    assert_eq!(board_format(&s), crate::persistence::RELATIONS_BOARD_FORMAT, "a reference relation selects the relations format");
    edit(&mut s, &relation, json!({"driving":true})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/82");
    let both = bytes(&s);
    let reopened = decode_documents_with_relation_policy(&both, false).unwrap();
    assert_eq!(reopened.board.zones[0].options.min_unconnected_island_area_nm2, 2_000_000_000_000);
    assert!(reopened.board.relations.as_deref().is_some_and(crate::board::relations::Relations::has_driving));
    assert_eq!(encode_documents(reopened).unwrap(), both);

    let path = test_board_path(&both);
    let as_header = |to: &str| {
        let mut board: Value = serde_json::from_slice(&both[&path]).unwrap();
        board["format"] = json!(to);
        let mut doc = both.clone();
        doc.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        decode_documents_with_relation_policy(&doc, true).map(drop).unwrap_err()
    };
    let error = as_header("pcbcraft-board/80");
    assert!(
        error.contains(
            "min_unconnected_island_area_nm2 requires board format 73, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102 or 103"
        ),
        "{error}"
    );
    for header in ["pcbcraft-board/73", "pcbcraft-board/81"] {
        let error = as_header(header);
        assert!(
            error.contains(
                "driving relations require board format 80, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 97, 98, 99, 100, 101, 102 or 103"
            ),
            "{header}: {error}"
        );
    }

    // Clearing the limit leaves only the driving row: format 80. Making the row a reference
    // leaves the limit plus a reference relation: format 96 (and deleting the relation returns 73).
    let cleared = crate::board::zones::Options { min_unconnected_island_area_nm2: 0, ..s.project().unwrap().board.zones[0].options.clone() };
    run(&mut s, crate::board::zones::SET_ZONE, json!({"zone":zone,"options":cleared})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/80");
    s.execute("edit.undo", &Value::Null).unwrap();
    assert_eq!(bytes(&s), both);
    edit(&mut s, &relation, json!({"driving":false})).unwrap();
    assert_eq!(board_format(&s), crate::persistence::RELATIONS_BOARD_FORMAT);

    // Before format 96, both zone options selected 82 even with only reference dimensions.
    let options = crate::board::zones::Options { min_width_nm: 150_000, ..s.project().unwrap().board.zones[0].options.clone() };
    run(&mut s, crate::board::zones::SET_ZONE, json!({"zone":zone,"options":options})).unwrap();
    let current = bytes(&s);
    let mut legacy = current.clone();
    let mut board: Value = serde_json::from_slice(&legacy[&path]).unwrap();
    board["format"] = json!("pcbcraft-board/82");
    legacy.insert(path.clone(), serde_json::to_vec(&board).unwrap());
    for read_early in [true, false] {
        let upgraded = decode_documents_with_relation_policy(&legacy, read_early).unwrap();
        assert_eq!(encode_documents(upgraded).unwrap(), current);
    }
    s.execute("edit.undo", &Value::Null).unwrap();
    s.execute("edit.undo", &Value::Null).unwrap();
    assert_eq!(bytes(&s), both);
    run(&mut s, DELETE, json!({"ids":[relation]})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/73");
}
