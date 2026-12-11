//! Point-to-edge and edge-to-edge dimensions on slanted edges: a signed perpendicular distance
//! that only measures, saved as its own board format.

use super::{
    Kind, Reference, Side,
    catalog::{self, Measure},
    commands::*,
    tests::*,
};
use crate::{
    Session,
    board::definition::PadShape,
    persistence::{decode_documents, encode_documents, test_board_path},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Turn one placement in place through the native transform command.
fn turn(s: &mut Session, index: usize, rotation: u16) {
    let f = &s.project().unwrap().board.footprints()[index];
    let params = json!({"footprint":format!("footprint-{}", f.id),"x_nm":f.x_nm,"y_nm":f.y_nm,"rotation":rotation});
    run(s, crate::SET_FOOTPRINT_TRANSFORM, params).unwrap();
}

/// Pick one side of pad 1 exactly as the public catalog offers it.
fn pad_edge(s: &mut Session, index: usize, side: &str) -> Value {
    let id = s.project().unwrap().board.footprints()[index].id;
    let response = run(s, FEATURES, json!({"fp":format!("footprint-{id}")})).unwrap();
    let features = response["features"].as_array().unwrap();
    let found = features.iter().map(|item| &item["reference"]).find(|r| r["tag"] == "pad.edge" && r["pad"] == "1" && r["side"] == side);
    found.unwrap_or_else(|| panic!("pad 1 {side} edge is not offered: {features:?}")).clone()
}

/// Read one listed relation row by ID.
fn row(s: &mut Session, id: &Value) -> Value {
    let rows = run(s, LIST, json!({})).unwrap()["relations"].as_array().unwrap().clone();
    rows.into_iter().find(|r| &r["id"] == id).unwrap()
}

/// A witness point as floating coordinates.
fn at(point: &Value) -> (f64, f64) {
    (point["x_nm"].as_f64().unwrap(), point["y_nm"].as_f64().unwrap())
}

/// Distance from `point` to the line through `edge`, positive on the side its normal with a
/// positive x component points to. Valid for the near-vertical edges these tests pick.
fn from_line(point: (f64, f64), edge: &Value) -> f64 {
    let ((ax, ay), (bx, by)) = (at(&edge["a"]), at(&edge["b"]));
    let (dx, dy) = (bx - ax, by - ay);
    let length = dx.hypot(dy);
    let (nx, ny) = if dy >= 0. { (dy / length, -dx / length) } else { (-dy / length, dx / length) };
    (point.0 - ax) * nx + (point.1 - ay) * ny
}

/// The native board header written for the current snapshot.
fn board_format(s: &Session) -> Value {
    let docs = bytes(s);
    serde_json::from_slice::<Value>(&docs[&test_board_path(&docs)]).unwrap()["format"].clone()
}

/// A part turned 30 degrees offers its pad edges; a point-to-edge dimension to one measures the
/// signed perpendicular distance, second pick minus first, and an axis edge still projects.
#[test]
fn a_point_to_a_slanted_edge_measures_a_signed_perpendicular_distance() {
    let mut s = fixture(false);
    let point = pick(&mut s, 0, "fp.origin", None);
    let square_edge = pad_edge(&mut s, 1, "right");
    let square = add(&mut s, "point_edge", point.clone(), square_edge);
    assert_eq!(row(&mut s, &square)["measure"]["kind"], "projection");
    turn(&mut s, 1, 30);
    let turned = row(&mut s, &square);
    assert_eq!((&turned["status"], &turned["measure"]["kind"]), (&json!("reference"), &json!("perpendicular")), "{turned}");

    let edge = pad_edge(&mut s, 1, "right");
    let (forward, backward) = (add(&mut s, "point_edge", point.clone(), edge.clone()), add(&mut s, "point_edge", edge, point));
    let (forward, backward) = (row(&mut s, &forward), row(&mut s, &backward));
    let witnesses = &forward["measure"]["witnesses"];
    assert_eq!(witnesses[1]["kind"], "segment");
    let (a, b) = (at(&witnesses[1]["a"]), at(&witnesses[1]["b"]));
    assert!(a.0 != b.0 && a.1 != b.1, "the edge is slanted: {witnesses}");
    let expected = (-from_line(at(&witnesses[0]["at"]), &witnesses[1])).round() as i64;
    assert!(expected > 5_000_000, "the point is well to the left of the edge: {expected}");
    assert_eq!(forward["measure"]["signed_nm"], expected, "{forward}");
    assert_eq!(backward["measure"]["signed_nm"], -expected, "{backward}");
    assert_eq!(turned["measure"]["signed_nm"], expected);
}

/// Edge-to-edge dimensions measure between parallel slanted edges and refuse edges that are
/// not parallel.
#[test]
fn an_edge_to_edge_dimension_measures_between_parallel_slanted_edges() {
    let mut s = fixture(false);
    turn(&mut s, 1, 30);
    turn(&mut s, 2, 30);
    let (left, right) = (pad_edge(&mut s, 1, "right"), pad_edge(&mut s, 2, "left"));
    let gap = add(&mut s, "gap", left.clone(), right);
    let gap = row(&mut s, &gap);
    let witnesses = &gap["measure"]["witnesses"];
    let ((bx, by), (cx, cy)) = (at(&witnesses[1]["a"]), at(&witnesses[1]["b"]));
    let between = from_line(((bx + cx) / 2., (by + cy) / 2.), &witnesses[0]);
    assert_eq!(gap["measure"]["kind"], "perpendicular", "{gap}");
    assert!((gap["measure"]["signed_nm"].as_f64().unwrap() - between).abs() <= 2., "{gap} against {between}");
    assert!(between > 1_000_000.);

    // Turning one edge out of parallel would lose the gap; once it is deleted, a new gap
    // between the crossed edges is refused.
    let f = &s.project().unwrap().board.footprints()[2];
    let crossing = json!({"footprint":format!("footprint-{}", f.id),"x_nm":f.x_nm,"y_nm":f.y_nm,"rotation":40});
    let error = unchanged(&mut s, |s| run(s, crate::SET_FOOTPRINT_TRANSFORM, crossing));
    assert_eq!(error.details()["reason"], "would_lose", "{error}");
    run(&mut s, DELETE, json!({"ids":[gap["id"]]})).unwrap();
    turn(&mut s, 2, 40);
    let crossed = pad_edge(&mut s, 2, "left");
    let error = unchanged(&mut s, |s| run(s, ADD, json!({"relation":{"kind":"gap","refs":[left,crossed]}})));
    assert_eq!(error.details()["reason"], "lost_reference", "{error}");
}

/// A dimension on a slanted edge only measures: making it driving is refused with the reason
/// and nothing changes.
#[test]
fn a_dimension_on_a_slanted_edge_cannot_drive() {
    let mut s = fixture(false);
    turn(&mut s, 1, 30);
    let point = pick(&mut s, 0, "fp.origin", None);
    let edge = pad_edge(&mut s, 1, "right");
    let id = add(&mut s, "point_edge", point, edge);
    let error = unchanged(&mut s, |s| run(s, EDIT, json!({"id":id,"edit":{"driving":true}})));
    assert_eq!(error.details()["reason"], "not_driving", "{error}");
    assert!(error.to_string().contains("slanted edge"), "{error}");
}

/// A slanted edge witness saves as board format 83 and reopens byte for byte; earlier headers
/// refuse it, format 83 needs one, and the board returns to its earlier format without one.
#[test]
fn a_slanted_edge_witness_saves_as_its_own_board_format() {
    let mut s = fixture(false);
    let plain = board_format(&s);
    turn(&mut s, 1, 30);
    let turned = board_format(&s);
    let point = pick(&mut s, 0, "fp.origin", None);
    let edge = pad_edge(&mut s, 1, "right");
    let id = add(&mut s, "point_edge", point.clone(), edge);
    assert_eq!(board_format(&s), "pcbcraft-board/83");
    let saved = bytes(&s);
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let path = test_board_path(&saved);
    let with_header = |header: &str| {
        let mut documents = saved.clone();
        let text = String::from_utf8(saved[&path].clone()).unwrap().replacen("pcbcraft-board/83", header, 1);
        documents.insert(path.clone(), text.into_bytes());
        documents
    };
    let error = decode_documents(&with_header("pcbcraft-board/82")).err().unwrap();
    assert!(error.contains("slanted"), "{error}");

    run(&mut s, DELETE, json!({"ids":[id]})).unwrap();
    assert_eq!(board_format(&s), turned);
    let square_edge = pick(&mut s, 2, "pad.edge", Some("1"));
    let square = add(&mut s, "point_edge", point, square_edge);
    let mut axis_only = bytes(&s);
    assert_eq!(board_format(&s), plain);
    let text = String::from_utf8(axis_only[&path].clone()).unwrap().replacen(plain.as_str().unwrap(), "pcbcraft-board/83", 1);
    axis_only.insert(path.clone(), text.into_bytes());
    let error = decode_documents(&axis_only).err().unwrap();
    assert!(error.contains("format 83 requires"), "{error}");
    assert!(row(&mut s, &square)["measure"]["kind"] == "projection");
}

/// Replace the shape of pad 1 on the first footprint of a copy of the project.
fn with_pad(project: &crate::Project, edit: impl FnOnce(&mut crate::board::definition::RectPad)) -> crate::Project {
    let mut p = project.clone();
    let board = Arc::make_mut(&mut p.board);
    let key = board.footprints[0].key().unwrap();
    edit(&mut Arc::make_mut(board.definitions.get_mut(&key).unwrap()).pads[0]);
    p
}

/// How many edges the catalog offers for pad 1 of the first footprint.
fn offered_edges(p: &crate::Project) -> usize {
    catalog::features(p, &p.board.footprints()[0]).iter().filter(|(r, _)| matches!(r, Reference::PadEdge { pad, .. } if pad == "1")).count()
}

/// A rounded square whose side is twice its corner radius has no straight part at any whole-degree
/// turn, so no edge is offered; a side with a flat keeps all four at every turn.
#[test]
fn a_rounded_square_without_a_flat_offers_no_edge_at_any_turn() {
    let s = fixture(false);
    for turn in 0..360 {
        for (radius_nm, edges) in [(617_284, 0), (100_000, 4)] {
            let p = with_pad(s.project().unwrap(), |pad| {
                (pad.shape, pad.width_nm, pad.height_nm, pad.corner_radius_nm, pad.rotation) =
                    (PadShape::RoundedRectangle, 1_234_568, 1_234_568, radius_nm, turn);
            });
            assert_eq!(offered_edges(&p), edges, "turn {turn} radius {radius_nm}");
        }
    }
}

/// A physically 45-degree edge measures with one sign however its whole-nanometre ends round.
#[test]
fn the_sign_across_a_45_degree_edge_does_not_depend_on_end_rounding() {
    let s = fixture(false);
    for turn in [45, 135, 225, 315] {
        for side in [Side::Left, Side::Right, Side::Top, Side::Bottom] {
            let mut signs = Vec::new();
            for extra in 0..40 {
                let p = with_pad(s.project().unwrap(), |pad| {
                    (pad.shape, pad.width_nm, pad.height_nm, pad.corner_radius_nm, pad.rotation) =
                        (PadShape::Rectangle, 1_000_000 + extra, 1_000_000 + extra, 0, turn);
                });
                let features = catalog::features(&p, &p.board.footprints()[0]);
                let find = |wanted: &dyn Fn(&Reference) -> bool| features.iter().find(|(r, _)| wanted(r)).unwrap().0.clone();
                let point =
                    catalog::features(&p, &p.board.footprints()[1]).into_iter().find(|(r, _)| matches!(r, Reference::Origin { .. })).unwrap().0;
                let edge = find(&|r| matches!(r, Reference::PadEdge { pad, side: s, .. } if pad == "1" && *s == side));
                let resolver = catalog::Resolver::new(&p);
                let measured = catalog::measure(&resolver, Kind::PointEdge, &[point, edge]);
                let Some(Measure::Perpendicular { signed_nm, .. }) = measured else {
                    panic!("turn {turn} {side:?} width {extra}: not a perpendicular measure: {measured:?}")
                };
                signs.push(signed_nm.signum());
            }
            assert!(signs.iter().all(|sign| *sign != 0 && *sign == signs[0]), "turn {turn} {side:?}: {signs:?}");
        }
    }
}

/// A perpendicular distance between two valid placements can exceed the axis limit by the
/// diagonal of the witness envelope; it adds, saves and reopens.
#[test]
fn a_perpendicular_distance_across_the_whole_envelope_adds_and_reopens() {
    let mut s = fixture(false);
    let mut p = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut p.board);
    for (index, (x, y, rotation)) in [(-987_000_000, 987_000_000, 0), (987_000_000, -987_000_000, 45)].into_iter().enumerate() {
        let f = &mut board.footprints[index];
        (f.x_nm, f.y_nm, f.rotation, f.bottom) = (x, y, rotation, false);
        let key = f.key().unwrap();
        let pad = &mut Arc::make_mut(board.definitions.get_mut(&key).unwrap()).pads[0];
        (pad.center, pad.shape, pad.width_nm, pad.height_nm, pad.corner_radius_nm, pad.rotation) =
            (crate::schematic::Point { x_nm: 0, y_nm: 0 }, PadShape::Rectangle, 1_000_000, 1_000_000, 0, 0);
    }
    s.project = Some(Arc::new(p));
    let point = pick(&mut s, 0, "pad.center", Some("1"));
    for side in ["left", "right", "top", "bottom"] {
        let edge = pad_edge(&mut s, 1, side);
        add(&mut s, "point_edge", point.clone(), edge);
    }
    let rows = run(&mut s, LIST, json!({})).unwrap()["relations"].as_array().unwrap().clone();
    let far = rows.iter().filter(|r| r["measure"]["signed_nm"].as_i64().unwrap().abs() > 2_774_600_000).count();
    assert_eq!(far, 2, "two parallel edges lie beyond the axis limit: {rows:?}");
    let saved = bytes(&s);
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
}
