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

    // Turning one part turns its edge-to-edge partner with it about the turned part's origin,
    // so the edges stay parallel and the gap keeps its measure.
    let [partner, pivot] = [1, 2].map(|i| s.project().unwrap().board.footprints()[i].clone());
    turn(&mut s, 2, 40);
    let turned = s.project().unwrap().board.footprints()[1].clone();
    let (dx, dy) = crate::board::rotate(partner.x_nm - pivot.x_nm, partner.y_nm - pivot.y_nm, 10);
    assert_eq!((turned.x_nm, turned.y_nm, turned.rotation), (pivot.x_nm + dx, pivot.y_nm + dy, 40));
    let kept = row(&mut s, &gap["id"]);
    assert_eq!((&kept["status"], &kept["measure"]["kind"]), (&json!("reference"), &json!("perpendicular")), "{kept}");
    let ((ax, ay), (ex, ey)) = (at(&witnesses[0]["a"]), at(&witnesses[0]["b"]));
    // Bound: each whole-nm edge end is off by up to 0.71 nm, so the first edge tilts by up to 1.42 nm per its length across the gap, plus 2 nm at the far edge, once before and once after the turn.
    let bound = 2. * (between * 1.42 / (ex - ax).hypot(ey - ay) + 2.);
    let drift = (kept["measure"]["signed_nm"].as_f64().unwrap() - gap["measure"]["signed_nm"].as_f64().unwrap()).abs();
    assert!(drift <= bound, "{drift} over {bound}: {kept} {gap}");

    // Once the gap is deleted, a turn moves one part alone, and a new gap between the crossed
    // edges is refused.
    run(&mut s, DELETE, json!({"ids":[gap["id"]]})).unwrap();
    turn(&mut s, 2, 50);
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

/// A slanted edge witness saves as board format 87 and reopens byte for byte; earlier headers
/// refuse it, format 87 needs one, and the board returns to its earlier format without one.
#[test]
fn a_slanted_edge_witness_saves_as_its_own_board_format() {
    let mut s = fixture(false);
    turn(&mut s, 1, 30);
    let turned = board_format(&s);
    let point = pick(&mut s, 0, "fp.origin", None);
    let edge = pad_edge(&mut s, 1, "right");
    let id = add(&mut s, "point_edge", point.clone(), edge);
    assert_eq!(board_format(&s), "pcbcraft-board/87");
    let saved = bytes(&s);
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let path = test_board_path(&saved);
    let with_header = |header: &str| {
        let mut documents = saved.clone();
        let text = String::from_utf8(saved[&path].clone()).unwrap().replacen("pcbcraft-board/87", header, 1);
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
    let reference = crate::persistence::RELATIONS_BOARD_FORMAT;
    assert_eq!(board_format(&s), reference);
    let text = String::from_utf8(axis_only[&path].clone()).unwrap().replacen(reference, "pcbcraft-board/87", 1);
    axis_only.insert(path.clone(), text.into_bytes());
    let error = decode_documents(&axis_only).err().unwrap();
    assert!(error.contains("pcbcraft-board/87 requires one"), "{error}");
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

/// Two parallel pads turned 45 degrees measure the gap between their edges with one sign when the
/// pads grow by a nanometre, in either pick order.
#[test]
fn a_gap_between_parallel_pads_at_45_degrees_keeps_its_sign_for_a_one_nanometre_size_change() {
    let mut s = fixture(false);
    turn(&mut s, 0, 45);
    turn(&mut s, 1, 45);
    for (first, second) in [(Side::Right, Side::Left), (Side::Left, Side::Right)] {
        let mut signs = Vec::new();
        for extra in 0..40 {
            let p = with_pad(s.project().unwrap(), |pad| {
                (pad.shape, pad.width_nm, pad.height_nm, pad.corner_radius_nm, pad.rotation) =
                    (PadShape::Rectangle, 1_000_000 + extra, 1_000_000 + extra, 0, 0);
            });
            let resolver = catalog::Resolver::new(&p);
            let edge = |fp: usize, side: Side| {
                catalog::features(&p, &p.board.footprints()[fp])
                    .into_iter()
                    .find(|(r, _)| matches!(r, Reference::PadEdge { pad, side: s, .. } if pad == "1" && *s == side))
                    .unwrap()
                    .0
            };
            let measured = catalog::measure(&resolver, Kind::Gap, &[edge(0, first), edge(1, second)]);
            let Some(Measure::Perpendicular { signed_nm, .. }) = measured else { panic!("{first:?} {extra}: {measured:?}") };
            signs.push(signed_nm.signum());
        }
        assert!(signs.iter().all(|sign| *sign != 0 && *sign == signs[0]), "{first:?}: {signs:?}");
    }
}

/// A perpendicular distance between two valid placements can exceed the axis limit by the
/// diagonal of the witness envelope; it adds, saves, reopens, and stays valid when a turn back to
/// the axis replaces its witnesses.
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
    turn(&mut s, 1, 0);
    let saved = bytes(&s);
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
}

/// A flat shorter than a micrometre cannot be told from a turn of one degree less or more once its
/// ends round to whole nanometres, so a turned pad offers no edge there; an unturned one still does.
/// A 10 nm flat at a small turn rounds to ends on one axis and is still a turned flat.
#[test]
fn a_turned_flat_too_short_to_tell_one_degree_apart_is_not_offered() {
    let s = fixture(false);
    for flat_nm in [300, 10] {
        for turn in 0..360 {
            let p = with_pad(s.project().unwrap(), |pad| {
                (pad.shape, pad.width_nm, pad.height_nm, pad.corner_radius_nm, pad.rotation) =
                    (PadShape::RoundedRectangle, 1_000_000 + flat_nm, 1_000_000 + flat_nm, 500_000, turn);
            });
            assert_eq!(offered_edges(&p), if turn % 90 == 0 { 4 } else { 0 }, "flat {flat_nm} nm, turn {turn}");
        }
    }
}

/// A board with a driving dimension and a slanted edge saves as format 87, reopens byte for byte,
/// and returns to format 80 when the slanted dimension goes.
#[test]
fn a_driving_dimension_and_a_slanted_edge_save_as_one_format() {
    let mut s = fixture(false);
    let (a0, a1) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 1, "fp.origin", None));
    let driving = add(&mut s, "horizontal", a0.clone(), a1);
    run(&mut s, EDIT, json!({"id":driving,"edit":{"driving":true}})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/80");
    turn(&mut s, 1, 30);
    let edge = pad_edge(&mut s, 1, "right");
    let slanted = add(&mut s, "point_edge", a0, edge);
    assert_eq!(board_format(&s), "pcbcraft-board/87");
    let saved = bytes(&s);
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    run(&mut s, DELETE, json!({"ids":[slanted]})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/80");
}

/// A board with reference intent and a slanted edge saves as format 87 with both records and
/// reopens byte for byte; without the edge it returns to the reference intent format 83.
#[test]
fn reference_intent_and_a_slanted_edge_save_as_one_format() {
    let mut s = fixture(false);
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":4,"resolve_existing_footprints":true})).unwrap();
    let symbols: Vec<_> = s.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    let pins = json!({"from":{"symbol":symbols[0],"terminal":"2"},"to":{"symbol":symbols[1],"terminal":"1"}});
    run(&mut s, crate::CONNECT_PINS, pins).unwrap();
    let p = s.project().unwrap();
    let layers: Vec<_> = p.board_setup().unwrap().copper_stack().map(|c| c.layer).collect();
    let net = p.net_registry.records[0].id;
    let setup = json!(p.board_setup().unwrap());
    let intent = json!({"plane_defaults":[{"layer":layers[1],"net":net}],"profiles":[]});
    run(&mut s, crate::SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":intent})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/83");

    turn(&mut s, 1, 30);
    let point = pick(&mut s, 0, "fp.origin", None);
    let edge = pad_edge(&mut s, 1, "right");
    let id = add(&mut s, "point_edge", point, edge);
    assert_eq!(board_format(&s), "pcbcraft-board/87");
    let saved = bytes(&s);
    let path = test_board_path(&saved);
    let board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["reference_intent"]["plane_defaults"][0]["net"], json!(net));
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

    run(&mut s, DELETE, json!({"ids":[id]})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/83");
}

/// A board with a curved Board Outline and a slanted edge saves under the slanted-edge header
/// with both records and reopens byte for byte. That header is numbered above the curved-drawing
/// format 85, so a reader whose newest format is 85 refuses the file as newer, and format 85
/// itself refuses the slanted witness. Removing the slanted dimension returns the board to 85.
#[test]
fn a_curved_outline_and_a_slanted_edge_save_under_a_newer_header() {
    let mut s = fixture(false);
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})).unwrap();
    let outline = {
        let board = s.project().unwrap().boards().next().unwrap();
        board.layers().iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id
    };
    let arcs: Vec<Value> = [0, 1].map(|edge| json!({"edge":edge,"center":{"x_nm":10_000_000,"y_nm":0},"direction":"clockwise"})).into();
    let circle = json!({"layer":outline,"points":[{"x_nm":0,"y_nm":0},{"x_nm":20_000_000,"y_nm":0}],"closed":true,"arcs":arcs});
    run(&mut s, crate::ADD_DRAWING, circle).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/85");

    turn(&mut s, 1, 30);
    let point = pick(&mut s, 0, "fp.origin", None);
    let edge = pad_edge(&mut s, 1, "right");
    let id = add(&mut s, "point_edge", point, edge);
    let header = board_format(&s);
    assert_eq!(header, "pcbcraft-board/87");
    let saved = bytes(&s);
    let reopened = decode_documents(&saved).unwrap();
    assert!(reopened.board.relations.as_deref().is_some_and(super::Relations::has_slanted));
    assert!(reopened.board.drawings.as_ref().unwrap().items.iter().any(|item| item.closed && item.arcs.len() == 2));
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    let number = |format: &str| format["pcbcraft-board/".len()..].parse::<u32>().unwrap();
    assert!(number(header.as_str().unwrap()) > number("pcbcraft-board/85"), "{header}");
    let path = test_board_path(&saved);
    let mut as_85 = saved.clone();
    let text = String::from_utf8(saved[&path].clone()).unwrap().replacen(header.as_str().unwrap(), "pcbcraft-board/85", 1);
    as_85.insert(path, text.into_bytes());
    let error = decode_documents(&as_85).err().unwrap();
    assert!(error.contains("slanted"), "{error}");

    run(&mut s, DELETE, json!({"ids":[id]})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/85");
}

/// A board with a via stitch group and a slanted edge saves under the slanted-edge header with
/// both records and reopens byte for byte. That header is numbered above the stitch-group format
/// 86, so a reader whose newest format is 86 refuses the file as newer, and format 86 itself
/// refuses the slanted witness. A solder mask rule moves the board to format 88 with both records
/// kept, and clearing it returns the board to 87. Removing the slanted dimension returns it to 86.
#[test]
fn a_stitch_group_and_a_slanted_edge_save_under_a_newer_header() {
    let mut s = fixture(false);
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})).unwrap();
    for k in 0..2 {
        run(&mut s, crate::ADD_VIA, json!({"at":{"x_nm":-40_000_000 + k * 2_000_000,"y_nm":-30_000_000}})).unwrap();
    }
    let vias: Vec<_> = s.project().unwrap().board.vias.iter().map(|via| via.id).collect();
    assert_eq!(vias.len(), 2);
    let board = crate::board::track::tests::view(&s).target.board;
    run(&mut s, crate::SET_VIA_STITCH_GROUP, json!({"board":board,"vias":vias,"group":uuid::Uuid::from_u128(9)})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/86");

    turn(&mut s, 1, 30);
    let point = pick(&mut s, 0, "fp.origin", None);
    let edge = pad_edge(&mut s, 1, "right");
    let id = add(&mut s, "point_edge", point, edge);
    let header = board_format(&s);
    assert_eq!(header, "pcbcraft-board/87");
    let saved = bytes(&s);
    let reopened = decode_documents(&saved).unwrap();
    assert!(reopened.board.relations.as_deref().is_some_and(super::Relations::has_slanted));
    assert_eq!(reopened.board.vias.iter().filter(|via| via.stitch_group.is_some()).count(), 2);
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    let number = |format: &str| format["pcbcraft-board/".len()..].parse::<u32>().unwrap();
    assert!(number(header.as_str().unwrap()) > number("pcbcraft-board/86"), "{header}");
    let path = test_board_path(&saved);
    let mut as_86 = saved.clone();
    let text = String::from_utf8(saved[&path].clone()).unwrap().replacen(header.as_str().unwrap(), "pcbcraft-board/86", 1);
    as_86.insert(path, text.into_bytes());
    let error = decode_documents(&as_86).err().unwrap();
    assert!(error.contains("slanted"), "{error}");

    let values = json!(crate::board::rules::Values::default());
    run(&mut s, crate::SET_RULES, json!({"board":board,"rules":values,"solder_mask":{"min_mask_sliver_nm":100_000}})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/88");
    let ruled = bytes(&s);
    let reopened = decode_documents(&ruled).unwrap();
    assert!(reopened.board.relations.as_deref().is_some_and(super::Relations::has_slanted));
    assert_eq!(reopened.board.vias.iter().filter(|via| via.stitch_group.is_some()).count(), 2);
    assert_eq!(encode_documents(reopened).unwrap(), ruled);
    run(&mut s, crate::SET_RULES, json!({"board":board,"rules":null})).unwrap();
    assert_eq!(bytes(&s), saved);

    run(&mut s, DELETE, json!({"ids":[id]})).unwrap();
    assert_eq!(board_format(&s), "pcbcraft-board/86");
}

/// On the canvas a dimension to a slanted edge runs along the edge normal: its far end lies on
/// the edge's line, one measured value from the first pick.
#[test]
fn a_slanted_dimension_is_drawn_along_the_edge_normal() {
    let mut s = fixture(false);
    let point = pick(&mut s, 0, "fp.origin", None);
    turn(&mut s, 1, 30);
    let edge = pad_edge(&mut s, 1, "right");
    let id = add(&mut s, "point_edge", point, edge);
    let listed = row(&mut s, &id);
    let p = s.project().unwrap();
    let drawn = p.board_view(p.board_target().unwrap()).unwrap().placement_dimensions();
    let [first, foot] = drawn[0].ends;
    let value = drawn[0].value_nm.unwrap();
    assert_eq!(value, listed["measure"]["signed_nm"].as_i64().unwrap().abs());
    let length = ((foot.x_nm - first.x_nm) as f64).hypot((foot.y_nm - first.y_nm) as f64);
    assert!((length - value as f64).abs() <= 2., "{length} against {value}");
    let on_line = from_line((foot.x_nm as f64, foot.y_nm as f64), &listed["measure"]["witnesses"][1]);
    assert!(on_line.abs() <= 2., "the foot is {on_line} nm off the edge line");
}
