use super::{
    catalog::{self, Measure},
    commands::*,
    probes::{Op, trace},
    *,
};
use crate::{
    CommandError, Project, Session,
    board::{self, update},
    persistence::{Documents, decode_documents, decode_documents_with_relation_policy, encode_documents, test_board_path},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Execute the same addressed native/relationship commands that production clients discover.
pub(crate) fn run(s: &mut Session, command: &str, mut params: Value) -> Result<Value, CommandError> {
    if crate::command(command).unwrap().params.iter().any(|p| p.name == "expected_revision") {
        params["expected_revision"] = json!(s.revision());
    }
    s.execute(command, &params)
}

/// Real pinned resistor footprints on a native board, optionally with accepted physical history.
pub(crate) fn fixture(baseline: bool) -> Session {
    let mut s = Session::default();
    run(&mut s, "project.new", json!({"create_board":true})).unwrap();
    for (i, x) in [0, 10_000_000, 20_000_000].into_iter().enumerate() {
        run(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0})).unwrap();
        let id = *s.project().unwrap().components.keys().next_back().unwrap();
        let d = board::definition::basic_components(if i == 0 { "resistor-0402" } else { "resistor-0603" }).unwrap();
        run(&mut s, crate::ASSIGN_FOOTPRINT, json!({"component":format!("component-{id}"),"library":d.library,"definition":d.id,"definition_revision":d.revision,"mapping":{"1":"1","2":"2"}})).unwrap();
        run(&mut s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":format!("component-{id}"),"x_nm":x + 3_000_000,"y_nm":2_000_000})).unwrap();
    }
    if baseline {
        run(&mut s, update::INITIALIZE_BASELINE, json!({})).unwrap();
    }
    s
}

/// Select a reference exactly as the engine's public catalog emits it.
pub(crate) fn pick(s: &mut Session, index: usize, tag: &str, pad: Option<&str>) -> Value {
    let id = s.project().unwrap().board.footprints()[index].id;
    let response = run(s, FEATURES, json!({"fp":format!("footprint-{id}")})).unwrap();
    response["features"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|item| {
            let r = &item["reference"];
            (r["tag"] == tag && pad.is_none_or(|pad| r["pad"] == pad)).then(|| r.clone())
        })
        .unwrap()
}

pub(crate) fn add(s: &mut Session, kind: &str, a: Value, b: Value) -> Value {
    run(s, ADD, json!({"relation":{"kind":kind,"refs":[a,b]}})).unwrap()["id"].clone()
}

pub(crate) fn origin() -> Value {
    json!({"tag":"board.origin"})
}
pub(crate) fn bytes(s: &Session) -> Documents {
    encode_documents(s.snapshot().unwrap()).unwrap()
}
pub(super) fn reviewed(s: &mut Session, command: &str, params: Value) -> Value {
    run(s, PREVIEW, json!({"intent":{"command":command,"params":params}})).unwrap()["relation_preview"].clone()
}

/// Build exactly the two disclosed decision sets; tests deliberately corrupt them separately.
pub(super) fn decision(preview: &Value) -> Value {
    let disclosure = &preview["disclosure"];
    let ids = |key: &str| disclosure[key].as_array().unwrap().iter().map(|row| row["id"].clone()).collect::<Vec<_>>();
    json!({"token":preview["token"], "accept_loss":ids("losses"), "confirm_remaps":ids("remaps")})
}

/// Compare immutable snapshot, revision and both history stacks across a refusal.
pub(crate) fn unchanged(s: &mut Session, attempt: impl FnOnce(&mut Session) -> Result<Value, CommandError>) -> CommandError {
    let before = (s.snapshot().unwrap(), s.revision(), s.undo.len(), s.redo.len());
    let (undo, redo) = (s.undo.clone(), s.redo.clone());
    let error = attempt(s).unwrap_err();
    assert!(Arc::ptr_eq(&before.0, &s.snapshot().unwrap()));
    assert_eq!((before.1, before.2, before.3), (s.revision(), s.undo.len(), s.redo.len()));
    assert!(undo.iter().zip(&s.undo).all(|(before, after)| before.same_entry(after)), "refusal changed an undo entry");
    assert!(redo.iter().zip(&s.redo).all(|(before, after)| before.same_entry(after)), "refusal changed a redo entry");
    error
}

/// Verify command parameters accept map-encoded relation inputs and reject positional tuple encodings.
#[test]
fn relation_command_objects_reject_positional_records() {
    let mut s = fixture(false);
    let native = pick(&mut s, 0, "fp.origin", None);
    let refs = json!([origin(), native]);
    let label = json!({"x_nm":0,"y_nm":0});
    let draft = json!({"kind":"horizontal","refs":refs,"label":label});
    let id = json!("8db093ff-8b47-4202-b5f4-94d556ecab8c");
    let choice = json!({"kind":"repick","reference":native});
    for (parameter, value) in [
        (Parameter::Draft, draft.clone()),
        (Parameter::Draft, json!({"kind":"horizontal","refs":refs,"label":null})),
        (Parameter::Edit, json!({"repick":draft,"label":null})),
        (Parameter::Intent, json!({"command":"pcb.cut","params":{}})),
        (Parameter::Remaps, json!([{"relation":id,"pick":0,"choice":choice}])),
    ] {
        assert!(parameter.validate(&value).is_ok(), "{parameter:?}: {value}");
    }
    let def = &native["def"];
    let mut positional_def = native.clone();
    positional_def["def"] = json!([def["library"], def["id"], def["revision"]]);
    for (parameter, value) in [
        (Parameter::Draft, json!(["horizontal", refs, label, false])),
        (Parameter::Draft, json!({"kind":"horizontal","refs":refs,"label":[0,0]})),
        (Parameter::Draft, json!({"kind":"horizontal","refs":[origin(),positional_def]})),
        (Parameter::Edit, json!([draft, false, label])),
        (Parameter::Edit, json!({"repick":["horizontal",refs,label,false]})),
        (Parameter::Edit, json!({"label":[0,0]})),
        (Parameter::Edit, json!({"repick":null})),
        (Parameter::Intent, json!(["pcb.cut", {}])),
        (Parameter::Remaps, json!([[id, 0, choice]])),
        (Parameter::Remaps, json!([{"relation":id,"pick":0,"choice":{"kind":"repick","reference":positional_def}}])),
    ] {
        assert!(parameter.validate(&value).is_err(), "{parameter:?}: {value}");
    }
    let error = unchanged(&mut s, |s| run(s, ADD, json!({"relation":["horizontal",refs,label,false]})));
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
}

/// Verify native board storage decoding rejects positional array encodings and duplicate keys in relation records.
#[test]
fn relation_storage_objects_reject_positional_records() {
    let mut s = fixture(false);
    let reference = pick(&mut s, 0, "fp.origin", None);
    run(&mut s, ADD, json!({"relation":{"kind":"horizontal","refs":[origin(),reference],"label":{"x_nm":0,"y_nm":0}}})).unwrap();
    let saved = bytes(&s);
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let path = test_board_path(&saved);
    let board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    let row = &board["relations"]["relations"][0];
    let def = &row["refs"][1]["def"];
    let at = &row["last_resolved"][0]["at"];
    let positional_row = json!([
        row["id"],
        row["kind"],
        row["refs"],
        row["datum"],
        row["value"],
        row["side"],
        row["driving"],
        row["suppressed"],
        row["state"],
        row["label"],
        row["last_resolved"]
    ]);
    for (pointer, value) in [
        ("/relations", json!([board["relations"]["relations"]])),
        ("/relations/relations/0", positional_row),
        ("/relations/relations/0/refs/1/def", json!([def["library"], def["id"], def["revision"]])),
        ("/relations/relations/0/label", json!([0, 0])),
        ("/relations/relations/0/last_resolved/0/at", json!([at["x_nm"], at["y_nm"]])),
    ] {
        let mut altered = board.clone();
        *altered.pointer_mut(pointer).unwrap() = value;
        let mut documents = saved.clone();
        documents.insert(path.clone(), serde_json::to_vec(&altered).unwrap());
        let error = decode_documents(&documents).err().unwrap_or_default();
        assert!(error.contains("relations") && error.contains("an object"), "{pointer}: {error}");
    }
    assert!(Relations::decode_json(r#"{"relations":[],"relations":[]}"#).is_err());
}

/// A live state is exactly `{"kind":"ok"}`: a field that belongs to another state is refused, never dropped on load.
#[test]
fn ok_state_refuses_fields_of_other_states() {
    let mut s = fixture(false);
    let reference = pick(&mut s, 0, "fp.origin", None);
    add(&mut s, "horizontal", origin(), reference);
    let saved = bytes(&s);
    let path = test_board_path(&saved);
    let board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["relations"]["relations"][0]["state"], json!({"kind":"ok"}));
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

    let mut altered = board.clone();
    altered["relations"]["relations"][0]["state"] = json!({"kind":"ok","since_revision":7});
    assert!(serde_json::from_value::<Relations>(altered["relations"].clone()).is_err());
    let mut documents = saved.clone();
    documents.insert(path, serde_json::to_vec(&altered).unwrap());
    let error = decode_documents(&documents).err().unwrap_or_default();
    assert!(error.contains("since_revision"), "{error}");
}

/// A structurally decoded relation record that fails validation names the registered board document and the field.
#[test]
fn relation_validation_errors_name_the_registered_board_path() {
    let mut s = fixture(false);
    let reference = pick(&mut s, 0, "fp.origin", None);
    add(&mut s, "horizontal", origin(), reference);
    let saved = bytes(&s);
    let path = test_board_path(&saved);
    assert_ne!(path, "board.json");
    let mut board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    board["relations"]["relations"] = json!([]);
    let mut documents = saved.clone();
    documents.insert(path.clone(), serde_json::to_vec(&board).unwrap());
    let error = decode_documents(&documents).err().unwrap_or_default();
    assert!(error.starts_with(&format!("{path}: relations: expected 1 through")), "{error}");
}

/// Catalog follows the same native rectangle projection across side, turns and odd sizes.
#[test]
fn a_cat_ref_transforms_and_closed_catalog() {
    let s = fixture(false);
    let base = s.project().unwrap();
    for (bottom, angle) in [false, true].into_iter().flat_map(|b| [0, 90, 180, 270, 37].map(|angle| (b, angle))) {
        for pad_turn in [0, 90, 30] {
            let mut p = base.clone();
            let board = Arc::make_mut(&mut p.board);
            let f = &mut board.footprints[0];
            (f.bottom, f.rotation, f.x_nm, f.y_nm) = (bottom, angle, 0, 0);
            let def = Arc::make_mut(board.definitions.get_mut(&f.key().unwrap()).unwrap());
            def.pads[1].center = Point { x_nm: -1_000_000, y_nm: 3_000_000 };
            let second = def.pads[1].number.clone();
            let pad = &mut def.pads[0];
            (pad.center, pad.width_nm, pad.height_nm, pad.rotation, pad.shape, pad.corner_radius_nm) =
                (Point { x_nm: 2_000_000, y_nm: 1_000_000 }, 123_457, 765_431, pad_turn, board::definition::PadShape::Rectangle, 0);
            let number = pad.number.clone();
            let expected = board::view::rectangle_points(f, pad.center, pad.width_nm, pad.height_nm, pad.rotation);
            let center = f.point(pad.center);
            let available = catalog::features(&p, &p.board.footprints()[0]);
            assert!(
                available.iter().any(|(r, w)| matches!(r, Reference::PadCenter { pad, .. } if pad == &number) && *w == Witness::Point { at: center })
            );
            let second_center = p.board.footprints()[0].point(Point { x_nm: -1_000_000, y_nm: 3_000_000 });
            assert!(
                available
                    .iter()
                    .any(|(r, w)| matches!(r, Reference::PadCenter {pad,..} if pad == &second) && *w == Witness::Point { at: second_center })
            );
            if bottom && angle == 0 {
                assert_eq!(center, Point { x_nm: -2_000_000, y_nm: 1_000_000 });
                assert_eq!(second_center, Point { x_nm: 1_000_000, y_nm: 3_000_000 });
            }
            let corners: Vec<_> = available
                .iter()
                .filter_map(|(r, w)| match (r, w) {
                    (Reference::PadCorner { pad, .. }, Witness::Point { at }) if pad == &number => Some(*at),
                    _ => None,
                })
                .collect();
            assert_eq!(corners, vec![expected[3], expected[2], expected[1], expected[0]]);
            let edges = available.iter().filter(|(r, _)| matches!(r, Reference::PadEdge {pad,..} if pad == &number)).count();
            assert_eq!(edges, 4, "a rectangle offers its four sides at any whole-degree turn");
        }
    }
    let mut p = base.clone();
    let board = Arc::make_mut(&mut p.board);
    let f = &board.footprints[0];
    let def = Arc::make_mut(board.definitions.get_mut(&f.key().unwrap()).unwrap());
    let d = &mut def.pads[0];
    d.shape = board::definition::PadShape::RoundedRectangle;
    d.width_nm = d.height_nm;
    d.corner_radius_nm = d.width_nm / 2;
    let number = d.number.clone();
    let features = catalog::features(&p, &p.board.footprints()[0]);
    assert!(!features.iter().any(|(r, _)| r.pad() == Some(number.as_str()) && !matches!(r, Reference::PadCenter { .. })));
}

/// Signed projection always follows the ordered pair and never the outward normal; slant is a reference.
#[test]
fn a_cat_ref_ordered_measurement_and_refusal() {
    let mut s = fixture(false);
    let a = pick(&mut s, 0, "fp.origin", None);
    let b = pick(&mut s, 1, "pad.edge", Some("1"));
    let a: Reference = serde_json::from_value(a).unwrap();
    let b: Reference = serde_json::from_value(b).unwrap();
    let resolver = catalog::Resolver::new(s.project().unwrap());
    let Some(Measure::Projection { signed_nm: d, .. }) = catalog::measure(&resolver, Kind::PointEdge, &[a.clone(), b.clone()]) else {
        panic!("point-edge")
    };
    let Some(Measure::Projection { signed_nm: r, .. }) = catalog::measure(&resolver, Kind::PointEdge, &[b.clone(), a.clone()]) else {
        panic!("edge-point")
    };
    assert_ne!(d, 0);
    assert_eq!(d, -r);
    let Witness::Segment { a: edge_a, b: edge_b } = catalog::resolve(&resolver, &b).unwrap() else { panic!("edge") };
    let Witness::Point { at } = catalog::resolve(&resolver, &a).unwrap() else { panic!("point") };
    assert_eq!(edge_a.x_nm, edge_b.x_nm);
    assert_eq!(d, edge_a.x_nm - at.x_nm);
    let Some(Measure::Aligned { distance_nm, .. }) = catalog::measure(&resolver, Kind::Aligned, &[Reference::BoardOrigin {}, a.clone()]) else {
        panic!("aligned")
    };
    assert!((distance_nm - 3_000_000_f64.hypot(2_000_000.)).abs() < 1e-9);
    let fp = a.footprint().unwrap().0;
    run(&mut s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":format!("footprint-{fp}"),"x_nm":at.x_nm,"y_nm":10_000_000,"rotation":0}))
        .unwrap();
    assert!(10_000_000 > edge_a.y_nm.max(edge_b.y_nm));
    let resolver = catalog::Resolver::new(s.project().unwrap());
    assert!(
        matches!(catalog::measure(&resolver, Kind::PointEdge, &[a.clone(), b.clone()]), Some(Measure::Projection {signed_nm,..}) if signed_nm == d)
    );
    assert!(
        matches!(catalog::measure(&resolver, Kind::PointEdge, &[b.clone(), a.clone()]), Some(Measure::Projection {signed_nm,..}) if signed_nm == -d)
    );
    let same = pick(&mut s, 0, "pad.center", Some("1"));
    let error = unchanged(&mut s, |s| run(s, ADD, json!({"relation":{"kind":"horizontal","refs":[a,same]}})));
    assert_eq!(error.details()["reason"], "lost_reference");
    let edge = |r: &Reference, side: Side| match r {
        Reference::PadEdge { fp, def, pad, .. } => Reference::PadEdge { fp: *fp, def: def.clone(), pad: pad.clone(), side },
        _ => panic!(),
    };
    let a: Reference = serde_json::from_value(pick(&mut s, 0, "pad.edge", Some("1"))).unwrap();
    let resolver = catalog::Resolver::new(s.project().unwrap());
    assert!(catalog::measure(&resolver, Kind::Gap, &[edge(&a, Side::Top), edge(&b, Side::Left)]).is_none());
    let (left, right) = (edge(&a, Side::Right), edge(&b, Side::Left));
    let Some(Measure::Projection { signed_nm: gap, .. }) = catalog::measure(&resolver, Kind::Gap, &[left.clone(), right.clone()]) else {
        panic!("parallel gap")
    };
    assert!(gap > 0);
    assert!(matches!(catalog::measure(&resolver, Kind::Gap, &[right,left]), Some(Measure::Projection {signed_nm,..}) if signed_nm == -gap));
}

/// F1 round-trips the original closed tags, adds no clipboard bytes, saves board/96 while a
/// relation exists, and drops the record and the header once the final row has gone. Known driving rows,
/// unsupported headers and a null record are refused intact.
#[test]
fn a_format_p1_clipboard_and_driving_row_reader() {
    let mut s = fixture(false);
    let plain = bytes(&s);
    let plain_format = serde_json::from_slice::<Value>(&plain[&test_board_path(&plain)]).unwrap()["format"].clone();
    let fp = s.project().unwrap().board.footprints()[0].id;
    let items = json!({"footprints":[format!("footprint-{fp}")]});
    let copy_before = run(&mut s, board::clipboard::COPY, json!({"items":items})).unwrap()["clipboard"].clone();
    let a = pick(&mut s, 0, "fp.origin", None);
    let id = add(&mut s, "horizontal", origin(), a);
    assert_eq!(run(&mut s, board::clipboard::COPY, json!({"items":items})).unwrap()["clipboard"], copy_before);
    let docs = bytes(&s);
    let path = test_board_path(&docs);
    let board: Value = serde_json::from_slice(&docs[&path]).unwrap();
    assert_eq!(board["format"], crate::persistence::RELATIONS_BOARD_FORMAT);
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
    for (key, value) in [
        ("format", json!("pcbcraft-board/35")),
        ("format", json!("pcbcraft-board/38")),
        ("format", json!("pcbcraft-board/58")),
        ("relations", Value::Null),
    ] {
        let mut changed = board.clone();
        changed[key] = value;
        let mut doc = docs.clone();
        doc.insert(path.clone(), serde_json::to_vec(&changed).unwrap());
        assert!(decode_documents(&doc).is_err());
    }
    let mut unknown = docs.clone();
    let mut record = board.clone();
    record["relations"]["relations"][0]["refs"][0] = json!({"tag":"outline.edge","drawing":Uuid::from_u128(27)});
    unknown.insert(path.clone(), serde_json::to_vec(&record).unwrap());
    let untouched = unknown.clone();
    assert!(decode_documents(&unknown).unwrap_err().contains("unknown variant"));
    assert_eq!(unknown, untouched);
    let mut changed = board.clone();
    changed["relations"]["relations"][0]["driving"] = json!(true);
    let mut doc = docs.clone();
    doc.insert(path.clone(), serde_json::to_vec(&changed).unwrap());
    let untouched = doc.clone();
    assert!(decode_documents(&doc).unwrap_err().contains("format 80"));
    assert_eq!(doc, untouched);
    s.open_snapshot(decode_documents(&docs).unwrap());
    run(&mut s, EDIT, json!({"id":id,"edit":{"suppressed":true}})).unwrap();
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "suppressed");
    run(&mut s, EDIT, json!({"id":id,"edit":{"suppressed":false}})).unwrap();
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "reference");
    let p = reviewed(&mut s, board::clipboard::CUT, json!({"items":items}));
    let cut = run(&mut s, APPLY, decision(&p)).unwrap()["clipboard"].clone();
    run(&mut s, board::clipboard::PASTE, json!({"text":cut,"reuse_components":true,"x_nm":8_000_000,"y_nm":9_000_000})).unwrap();
    let after = s.project().unwrap();
    assert_eq!(after.board.footprints().len(), 3);
    assert_ne!(after.board.footprints()[2].id, fp);
    let rows = run(&mut s, LIST, json!({})).unwrap()["relations"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "lost");
    assert_eq!(rows[0]["refs"][1]["fp"], fp);
    run(&mut s, DELETE, json!({"ids":[id]})).unwrap();
    let docs = bytes(&s);
    let board: Value = serde_json::from_slice(&docs[&test_board_path(&docs)]).unwrap();
    assert_eq!(board["format"], plain_format);
    assert!(board.get("relations").is_none());
}

/// A board with relations saves board/96 and reopens with the same relation and bytes. The
/// pre-release board/39 and board/58 labels are unsupported, format 94 readable text and format
/// 95 hatched zones take precedence over format 96, and deleting the last relation restores the
/// plain header and bytes.
#[test]
fn a_format_relations_select_board_96_and_reopen() {
    let mut s = fixture(false);
    let plain = bytes(&s);
    let a = pick(&mut s, 0, "fp.origin", None);
    let id = add(&mut s, "horizontal", origin(), a);
    let listed = run(&mut s, LIST, json!({})).unwrap()["relations"].clone();
    let docs = bytes(&s);
    let path = test_board_path(&docs);
    let board: Value = serde_json::from_slice(&docs[&path]).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&plain[&path]).unwrap()["format"], crate::persistence::CURRENT_BOARD_FORMAT);
    assert_eq!(board["format"], crate::persistence::RELATIONS_BOARD_FORMAT);
    assert!(board["relations"].is_object());

    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&docs).unwrap());
    assert_eq!(run(&mut reopened, LIST, json!({})).unwrap()["relations"], listed);
    assert_eq!(listed[0]["id"], id);
    assert_eq!(bytes(&reopened), docs);

    // A non-default removal limit takes precedence over reference-only relations.
    let mut limited = (*s.snapshot().unwrap()).clone();
    std::sync::Arc::make_mut(&mut limited.board).removal_limit = Some(4);
    let limited = crate::persistence::encode_documents(std::sync::Arc::new(limited)).unwrap();
    let mut record: Value = serde_json::from_slice(&limited[&path]).unwrap();
    assert_eq!(record["format"], "pcbcraft-board/102");
    assert_eq!(record["relations"], board["relations"]);
    assert_eq!(crate::persistence::encode_documents(decode_documents(&limited).unwrap()).unwrap(), limited);
    record["format"] = json!(crate::persistence::RELATIONS_BOARD_FORMAT);
    let mut mislabeled = limited;
    mislabeled.insert(path.clone(), serde_json::to_vec(&record).unwrap());
    assert!(decode_documents(&mislabeled).unwrap_err().contains("removal_limit"));

    // A drill limit takes precedence without dropping the reference dimension.
    let target = reopened.project().unwrap().board_target().unwrap().board;
    let limits = crate::board::rules::Values { min_non_plated_drill_nm: 300_000, ..Default::default() };
    let params = crate::board::rules::set_rules_params(target, reopened.revision(), Some(limits));
    reopened.apply(crate::board::rules::SET_RULES, &params).unwrap();
    let combined = bytes(&reopened);
    let mut mixed: Value = serde_json::from_slice(&combined[&path]).unwrap();
    assert_eq!(mixed["format"], "pcbcraft-board/98");
    assert_eq!(mixed["relations"], board["relations"]);
    assert_eq!(crate::persistence::encode_documents(decode_documents(&combined).unwrap()).unwrap(), combined);
    mixed["format"] = json!(crate::persistence::RELATIONS_BOARD_FORMAT);
    let mut mislabeled = combined;
    mislabeled.insert(path.clone(), serde_json::to_vec(&mixed).unwrap());
    assert!(decode_documents(&mislabeled).unwrap_err().contains("drill and slot limits require pcbcraft-board/98"));
    reopened.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(bytes(&reopened), docs);

    // Isolate header dispatch from geometry and setup. Check semantic and structural witness
    // failures, including a supported-header control for each invalid payload.
    let mut out_of_bounds = board["relations"].clone();
    out_of_bounds["relations"][0]["last_resolved"][0]["at"]["x_nm"] = json!(2_000_000_000_i64);
    let mut wrong_arity = board["relations"].clone();
    wrong_arity["relations"][0]["last_resolved"].as_array_mut().unwrap().pop();
    for (record, diagnostic) in [(out_of_bounds, "display witness"), (wrong_arity, "relations: invalid length")] {
        for format in ["pcbcraft-board/39", "pcbcraft-board/58", crate::persistence::RELATIONS_BOARD_FORMAT] {
            let changed = json!({"format":format,"relations":record,"footprints":[]});
            let mut doc = docs.clone();
            doc.insert(path.clone(), serde_json::to_vec(&changed).unwrap());
            let error = decode_documents(&doc).unwrap_err();
            if format == crate::persistence::RELATIONS_BOARD_FORMAT {
                assert!(error.contains(diagnostic), "{format}: {error}");
            } else {
                assert_eq!(error, format!("board.json: unsupported board format or incompatible setup: {format}"));
            }
        }
    }
    let mut empty = board.clone();
    empty["relations"]["relations"] = json!([]);
    let mut doc = docs.clone();
    doc.insert(path.clone(), serde_json::to_vec(&empty).unwrap());
    assert!(decode_documents(&doc).unwrap_err().contains("board relations"));

    // Non-default silkscreen text_readability selects format 94 ahead of format 96 and carries
    // the reference dimension; format 96 refuses text_readability, and turning it off returns 96.
    let readable =
        crate::board::silkscreen::Settings { text_readability: crate::board::silkscreen::TextReadability::BottomOrRight, ..Default::default() };
    run(&mut reopened, crate::SET_SILKSCREEN, json!({"settings":readable})).unwrap();
    let with_readable = bytes(&reopened);
    let readable_board: Value = serde_json::from_slice(&with_readable[&path]).unwrap();
    assert_eq!(readable_board["format"], crate::persistence::READABLE_TEXT_BOARD_FORMAT);
    assert_eq!(readable_board["relations"], board["relations"]);
    assert_eq!(encode_documents(decode_documents(&with_readable).unwrap()).unwrap(), with_readable);
    let mut readable_as_96 = with_readable.clone();
    let mut as_96 = readable_board;
    as_96["format"] = json!(crate::persistence::RELATIONS_BOARD_FORMAT);
    readable_as_96.insert(path.clone(), serde_json::to_vec(&as_96).unwrap());
    assert!(decode_documents(&readable_as_96).unwrap_err().contains("silkscreen text_readability requires board format pcbcraft-board/94"));
    run(&mut reopened, "edit.undo", json!(null)).unwrap();
    assert_eq!(bytes(&reopened), docs);

    run(&mut reopened, DELETE, json!({"ids":[id]})).unwrap();
    assert_eq!(bytes(&reopened), plain);

    // A hatched zone selects format 95 ahead of format 96 and carries the reference dimension;
    // format 96 refuses hatched zones, and making the zone solid returns format 96.
    let mut hatched = fixture(false);
    let symbols = hatched.project().unwrap().symbols().iter().map(|sym| sym.id()).collect::<Vec<_>>();
    run(&mut hatched, crate::CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"2"},"to":{"symbol":symbols[1],"terminal":"1"}})).unwrap();
    run(&mut hatched, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})).unwrap();
    let layer = crate::board::track::tests::copper_layers(&hatched)[0];
    let net = hatched.project().unwrap().net_registry.records[0].id;
    let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":5_000_000,"y_nm":0},{"x_nm":5_000_000,"y_nm":5_000_000},{"x_nm":0,"y_nm":5_000_000}]);
    run(&mut hatched, crate::board::zones::ADD_ZONE, json!({"layer":layer,"net":net,"points":points})).unwrap();
    let zone = hatched.project().unwrap().board.zones[0].id;
    let solid = hatched.project().unwrap().board.zones[0].options.clone();
    let a = pick(&mut hatched, 0, "fp.origin", None);
    add(&mut hatched, "horizontal", origin(), a);
    let ref_only = bytes(&hatched);
    let hatch_path = test_board_path(&ref_only);
    let ref_board: Value = serde_json::from_slice(&ref_only[&hatch_path]).unwrap();
    assert_eq!(ref_board["format"], crate::persistence::RELATIONS_BOARD_FORMAT);
    let hatch_options = crate::board::zones::Options {
        hatch: Some(crate::board::zones::Hatch { line_width_nm: 250_000, gap_nm: 3_000_000, angle_mdeg: 0 }),
        ..solid.clone()
    };
    run(&mut hatched, crate::board::zones::SET_ZONE, json!({"zone":zone,"options":hatch_options})).unwrap();
    let with_hatch = bytes(&hatched);
    let hatched_board: Value = serde_json::from_slice(&with_hatch[&hatch_path]).unwrap();
    assert_eq!(hatched_board["format"], crate::persistence::HATCHED_ZONE_BOARD_FORMAT);
    assert_eq!(hatched_board["relations"], ref_board["relations"]);
    assert_eq!(encode_documents(decode_documents(&with_hatch).unwrap()).unwrap(), with_hatch);
    let mut hatched_as_96 = with_hatch.clone();
    let mut as_96 = hatched_board;
    as_96["format"] = json!(crate::persistence::RELATIONS_BOARD_FORMAT);
    hatched_as_96.insert(hatch_path, serde_json::to_vec(&as_96).unwrap());
    assert!(decode_documents(&hatched_as_96).unwrap_err().contains("hatched zones require board format pcbcraft-board/95"));
    run(&mut hatched, crate::board::zones::SET_ZONE, json!({"zone":zone,"options":solid})).unwrap();
    assert_eq!(bytes(&hatched), ref_only);
}

/// The compatibility reader upgrades #506-era boards without losing their dimensions. Disabling
/// compatibility refuses the same records; neither policy permits pre-59 or future headers.
#[test]
fn a_format_early_relation_headers_follow_the_one_switch() {
    use crate::persistence::{CURRENT_BOARD_FORMAT, READ_EARLY_RELATION_HEADERS, RELATIONS_BOARD_FORMAT};
    let mut s = fixture(false);
    let plain = bytes(&s);
    let a = pick(&mut s, 0, "fp.origin", None);
    add(&mut s, "horizontal", origin(), a);
    let docs = bytes(&s);
    let path = test_board_path(&docs);
    let board: Value = serde_json::from_slice(&docs[&path]).unwrap();
    let plain_board: Value = serde_json::from_slice(&plain[&path]).unwrap();
    assert_eq!(plain_board["format"], CURRENT_BOARD_FORMAT);
    assert_eq!(board["format"], RELATIONS_BOARD_FORMAT);
    let edited = |source: &Documents, change: &dyn Fn(&mut Value)| {
        let mut value: Value = serde_json::from_slice(&source[&path]).unwrap();
        change(&mut value);
        let mut documents = source.clone();
        documents.insert(path.clone(), serde_json::to_vec_pretty(&value).unwrap());
        documents
    };
    let refused = |format: &str| {
        format!("{path}: reference-only relations require board format 82 or later (new saves use 96); {format} cannot carry a reference-only record")
    };
    let early_plain = edited(&docs, &|board| board["format"] = json!("pcbcraft-board/59"));
    let early_flagged = edited(&docs, &|board| board["format"] = json!("pcbcraft-board/60"));
    let early_protected = edited(&docs, &|board| {
        board["format"] = json!("pcbcraft-board/68");
        board["via_protection"] = json!("plugged");
    });

    for early in [&early_plain, &early_flagged, &early_protected] {
        assert_eq!(decode_documents(early).is_ok(), READ_EARLY_RELATION_HEADERS);
        let project = decode_documents_with_relation_policy(early, true).unwrap();
        assert!(!crate::persistence::has_current_write_formats(early, &project));
        let mut reopened = Session::default();
        reopened.open_snapshot(project);
        let saved = bytes(&reopened);
        let saved_board: Value = serde_json::from_slice(&saved[&path]).unwrap();
        let early_board: Value = serde_json::from_slice(&early[&path]).unwrap();
        assert_eq!(saved_board["format"], RELATIONS_BOARD_FORMAT);
        assert_eq!(saved_board["relations"], early_board["relations"]);
        assert_eq!(saved_board.get("via_protection"), early_board.get("via_protection"));
        let upgraded = decode_documents(&saved).unwrap();
        assert_eq!(upgraded.board.relations, s.project().unwrap().board.relations);
        assert_eq!(encode_documents(upgraded.clone()).unwrap(), saved);
        if early_board["format"] == "pcbcraft-board/60" {
            assert!(upgraded.board.pad_override_format);
        }
        let error = decode_documents_with_relation_policy(early, false).unwrap_err();
        assert_eq!(error, refused(early_board["format"].as_str().unwrap()));
    }
    let project = decode_documents_with_relation_policy(&early_plain, true).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(project);
    assert_eq!(bytes(&reopened), docs);

    for read_early in [true, false] {
        let decode = |input: &Documents| decode_documents_with_relation_policy(input, read_early);
        assert_eq!(encode_documents(decode(&plain).unwrap()).unwrap(), plain);
        assert_eq!(encode_documents(decode(&docs).unwrap()).unwrap(), docs);
        let marked = edited(&docs, &|board| board["format"] = json!("pcbcraft-board/43"));
        let error = decode(&marked).unwrap_err();
        if read_early {
            assert!(error.contains("pcbcraft-board/43 predates format 59"), "{error}");
            assert!(error.contains("save a copy with a pre-96 release"), "{error}");
        } else {
            assert_eq!(error, refused("pcbcraft-board/43"));
        }
        let bare = edited(&plain, &|board| board["format"] = json!(RELATIONS_BOARD_FORMAT));
        assert_eq!(decode(&bare).unwrap_err(), format!("{path}: board format 96 requires a relations record"));
        for newer in [&docs, &plain] {
            let raised = edited(newer, &|board| board["format"] = json!("pcbcraft-board/104"));
            assert!(decode(&raised).unwrap_err().contains("newer"));
        }
        // The waiver format keeps reference dimensions, and is written ahead of format 96.
        let waived = edited(&docs, &|board| {
            board["format"] = json!("pcbcraft-board/97");
            board["waivers"] = json!([{"id":Uuid::from_u128(7),"kind":"courtyard_overlap","items":["footprint-1","footprint-2"],"at":{"x_nm":0,"y_nm":0},"reason":"Agreed"}]);
        });
        let project = decode(&waived).unwrap();
        assert!(project.board.relations.is_some() && project.board.waivers.len() == 1);
        let saved = encode_documents(project).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&saved[&path]).unwrap()["format"], "pcbcraft-board/97");
        assert_eq!(decode(&saved).unwrap().board.relations, s.project().unwrap().board.relations);
    }
}

/// Pad and via marks share format 96 with a dimension on the marked pad. Mark edits do
/// not change the reference and invalidate an older Cut approval; new Cut previews refuse marks.
#[test]
fn a_format_board_43_marks_and_relations_round_trip_and_refuse_cut() {
    use crate::{ADD_VIA, SET_TEST_POINT, board::clipboard::CUT};

    let mut s = board::track::tests::routed_fixture();
    run(&mut s, ADD_VIA, json!({"at":{"x_nm":0,"y_nm":20_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000})).unwrap();
    let project = s.project().unwrap();
    let board = project.board_target().unwrap().board;
    let footprint = format!("footprint-{}", project.board.footprints()[0].id);
    let via_id = project.board.vias[0].id;
    let pad = json!({"kind":"pad","footprint":footprint,"pad":"1"});
    let via = json!({"kind":"via","via":via_id});
    let pad_cut = json!({"items":{"footprints":[footprint]}});
    let via_cut = json!({"items":{"vias":[via_id]}});
    let reference = pick(&mut s, 0, "pad.center", Some("1"));
    let id = add(&mut s, "horizontal", origin(), reference);
    let original = run(&mut s, LIST, json!({})).unwrap()["relations"].clone();
    assert_eq!(original[0]["id"], id);
    assert_eq!(original[0]["status"], "reference");

    let approval = reviewed(&mut s, CUT, pad_cut.clone());
    let mark = |s: &mut Session, target: &Value, purpose: &str, sides: &str| {
        run(s, SET_TEST_POINT, json!({"board":board,"target":target,"purpose":purpose,"sides":sides})).unwrap();
    };
    mark(&mut s, &pad, "assembly", "top");
    mark(&mut s, &via, "fabrication", "bottom");
    let stale = unchanged(&mut s, |s| run(s, APPLY, decision(&approval)));
    assert_eq!(stale.details()["reason"], "stale_preview");
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"], original);
    let saved = bytes(&s);
    let path = test_board_path(&saved);
    let stored: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(stored["format"], crate::persistence::RELATIONS_BOARD_FORMAT);
    assert_eq!(stored["relations"]["relations"][0]["id"], id);
    assert_eq!(stored["test_points"], json!([{"target":pad,"flags":{"assembly":"top"}}, {"target":via,"flags":{"fabrication":"bottom"}}]));
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(bytes(&reopened), saved);
    mark(&mut reopened, &pad, "assembly", "both");
    assert_eq!(run(&mut reopened, LIST, json!({})).unwrap()["relations"], original);
    let before_cut = bytes(&reopened);
    let edited: Value = serde_json::from_slice(&before_cut[&path]).unwrap();
    assert_eq!(edited["relations"], stored["relations"]);
    assert_eq!(edited["test_points"][0]["flags"]["assembly"], "both");
    assert_eq!(edited["test_points"][1], stored["test_points"][1]);
    for params in [pad_cut, via_cut] {
        let error = unchanged(&mut reopened, |s| run(s, PREVIEW, json!({"intent":{"command":CUT,"params":params}})));
        assert!(error.to_string().contains("Cut would discard test-point marks"), "{error}");
    }
    assert_eq!(bytes(&reopened), before_cut);
}

/// Adding and deleting a reference-only horizontal dimension on a project opened from legacy
/// `pcbcraft-project/6` must not adopt explicit board registration or `numeric_id_high_water`
/// in the session. Saves write the current project format, `project.json` is unchanged
/// by the relation, and the delete restores the saved documents.
#[test]
fn a_legacy_project_six_keeps_project_json_across_relation_add_and_delete() {
    let s = fixture(false);
    let mut historical = Project::clone(&crate::persistence::diagnostic_snapshot(s.snapshot().unwrap()));
    historical.layout = None;
    historical.numeric_id_high_water = None;
    Arc::make_mut(&mut historical.board).ownership = board::identity::Ownership::Legacy;
    let legacy = crate::persistence::historical_documents(Arc::new(historical), "pcbcraft-project/6");
    let entry: Value = serde_json::from_slice(&legacy[crate::persistence::ENTRY_POINT]).unwrap();
    assert_eq!(entry["format"], "pcbcraft-project/6");
    for field in ["boards", "layout_root", "numeric_id_high_water", "schematic_instances"] {
        assert!(entry.get(field).is_none(), "{field}");
    }
    let mut s = Session::default();
    s.open_snapshot(decode_documents(&legacy).unwrap());
    assert_eq!(crate::persistence::historical_documents(s.snapshot().unwrap(), "pcbcraft-project/6"), legacy);
    let before = bytes(&s);
    assert_eq!(
        serde_json::from_slice::<Value>(&before[crate::persistence::ENTRY_POINT]).unwrap()["format"],
        crate::persistence::CURRENT_PROJECT_FORMAT
    );

    let a = pick(&mut s, 0, "fp.origin", None);
    let id = add(&mut s, "horizontal", origin(), a);
    assert!(matches!(s.project().unwrap().board.ownership, board::identity::Ownership::Legacy));
    assert!(s.project().unwrap().numeric_id_high_water.is_none());
    let with_relation = bytes(&s);
    assert_eq!(with_relation[crate::persistence::ENTRY_POINT], before[crate::persistence::ENTRY_POINT]);
    let path = test_board_path(&with_relation);
    assert_eq!(serde_json::from_slice::<Value>(&before[&path]).unwrap()["format"], crate::persistence::CURRENT_BOARD_FORMAT);
    assert_eq!(serde_json::from_slice::<Value>(&with_relation[&path]).unwrap()["format"], crate::persistence::RELATIONS_BOARD_FORMAT);
    assert_eq!(encode_documents(decode_documents(&with_relation).unwrap()).unwrap(), with_relation);

    run(&mut s, DELETE, json!({"ids":[id]})).unwrap();
    assert!(matches!(s.project().unwrap().board.ownership, board::identity::Ownership::Legacy));
    assert!(s.project().unwrap().numeric_id_high_water.is_none());
    let after = bytes(&s);
    assert_eq!(after[crate::persistence::ENTRY_POINT], before[crate::persistence::ENTRY_POINT]);
    assert_eq!(after, before);
}

fn triangular_keepout(s: &Session) -> board::zones::PourKeepout {
    board::zones::PourKeepout {
        name: "no pour".into(),
        layers: board::track::tests::copper_layers(s),
        points: vec![Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 1_000_000, y_nm: 0 }, Point { x_nm: 0, y_nm: 1_000_000 }],
        holes: vec![],
    }
}

#[test]
fn keepout_only_edits_change_physical_state() {
    let s = board::track::tests::routed_fixture();
    let original = &s.project().unwrap().board;
    let mut edited = original.as_ref().clone();
    edited.pour_keepouts.push(triangular_keepout(&s));
    assert!(!original.same_physical(&edited));
    let mut moved = edited.clone();
    assert!(edited.same_physical(&moved));
    moved.pour_keepouts.last_mut().unwrap().points[0].x_nm += 1;
    assert!(!edited.same_physical(&moved));
}

/// An exact reviewed loss survives native save/reopen, Undo/Redo and reappearance
/// of a datum, never resolves from its witness, and never moves the surviving placement.
#[test]
fn a_native_outline_datum_lost_witness_reopen_no_motion() {
    let mut s = board::track::tests::routed_fixture();
    let keepout = triangular_keepout(&s);
    let mut project = s.snapshot().unwrap();
    Arc::make_mut(&mut Arc::make_mut(&mut project).board).pour_keepouts.push(keepout.clone());
    s.open_snapshot(project);
    board::drc::tests::outline(&mut s);
    let board_id = s.project().unwrap().board_target().unwrap().board;
    run(&mut s, crate::SET_PLACEMENT_ORIGIN, json!({"board":board_id,"origin":{"kind":"outline_lower_left"}})).unwrap();
    let a = pick(&mut s, 0, "pad.center", Some("1"));
    add(&mut s, "horizontal", origin(), a);
    let first = run(&mut s, LIST, json!({})).unwrap()["relations"][0]["measure"]["witnesses"].clone();
    let before = s.project().unwrap().board.footprints().to_vec();
    let drawing = s.project().unwrap().board.drawings.as_ref().unwrap().items[0].id;
    run(&mut s, board::movement::MOVE_ITEMS, json!({"items":{"drawings":[drawing]},"dx_nm":1_000_000,"dy_nm":2_000_000})).unwrap();
    let shown = run(&mut s, LIST, json!({})).unwrap()["relations"][0]["measure"]["witnesses"].clone();
    assert_eq!(shown[0]["at"]["x_nm"].as_i64().unwrap(), first[0]["at"]["x_nm"].as_i64().unwrap() + 1_000_000);
    assert_eq!(shown[0]["at"]["y_nm"].as_i64().unwrap(), first[0]["at"]["y_nm"].as_i64().unwrap() + 2_000_000);
    assert_eq!(shown[1], first[1]);
    assert_eq!(s.project().unwrap().board.footprints(), before.as_slice());
    let items = json!({"drawings":[drawing]});
    let error = unchanged(&mut s, |s| run(s, board::clipboard::DELETE, json!({"items":items})));
    assert_eq!(error.details()["reason"], "would_lose");
    let selection = board::clipboard::BoardSelection::parse(&items).unwrap();
    let native = |cut| board::clipboard::BoardFragment::capture(s.project().unwrap(), &selection, cut).unwrap().to_text().unwrap();
    let (copy_text, cut_text) = (native(false), native(true));
    let copy = run(&mut s, board::clipboard::COPY, json!({"items":items})).unwrap();
    assert_eq!(copy["clipboard"], copy_text);
    assert_eq!(copy["clipboard_notice"], json!({"kind":"relations_not_carried","count":1}));
    let p = reviewed(&mut s, board::clipboard::CUT, json!({"items":items}));
    assert_eq!(p["disclosure"]["losses"][0]["last_resolved"], shown);
    let response = run(&mut s, APPLY, decision(&p)).unwrap();
    assert_eq!(response["clipboard"], cut_text);
    assert_eq!(response["clipboard_notice"], copy["clipboard_notice"]);
    assert_eq!(s.project().unwrap().board.pour_keepouts.as_slice(), std::slice::from_ref(&keepout));
    assert_eq!(s.project().unwrap().board.footprints(), before.as_slice());
    let stored = bytes(&s);
    assert_eq!(transaction::certify(s.snapshot().unwrap()).unwrap(), p["candidate_digest"].as_str().unwrap());
    let (_, ops) = trace(|| s.apply("edit.undo", &json!({})).unwrap());
    assert!(ops.is_empty());
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "reference");
    let (_, ops) = trace(|| s.apply("edit.redo", &json!({})).unwrap());
    assert!(ops.is_empty());
    assert_eq!(bytes(&s), stored);
    let (_, ops) = trace(|| s.open_snapshot(decode_documents(&stored).unwrap()));
    assert!(ops.is_empty());
    assert_eq!(s.project().unwrap().board.pour_keepouts.as_slice(), std::slice::from_ref(&keepout));
    assert_eq!(bytes(&s), stored);
    assert_eq!(run(&mut s, FEATURES, json!({})).unwrap()["features"], json!([]));
    board::drc::tests::outline(&mut s);
    let result = run(&mut s, LIST, json!({})).unwrap();
    assert_eq!(result["relations"][0]["status"], "lost");
    assert_eq!(result["relations"][0]["last_resolved"], shown);
    assert!(result["relations"][0].get("measure").is_none());
    assert_eq!(s.project().unwrap().board.footprints(), before.as_slice());
}

/// Mixed native cut and delete prepare their complete selection once, never the incomplete inner result.
#[test]
fn a_nest_mixed_outline_cut_and_delete_exact_publication() {
    for command in [board::clipboard::CUT, board::clipboard::DELETE, crate::DELETE_DRAWING] {
        let mut s = board::track::tests::routed_fixture();
        board::drc::tests::outline(&mut s);
        let board_id = s.project().unwrap().board_target().unwrap().board;
        run(&mut s, crate::SET_PLACEMENT_ORIGIN, json!({"board":board_id,"origin":{"kind":"outline_lower_left"}})).unwrap();
        let reference = pick(&mut s, 0, "fp.origin", None);
        add(&mut s, "horizontal", origin(), reference);
        let f = s.project().unwrap().board.footprints()[2].id;
        let drawing = s.project().unwrap().board.drawings.as_ref().unwrap().items[0].id;
        let args = if command == crate::DELETE_DRAWING {
            json!({"drawing":drawing})
        } else {
            json!({"items":{"drawings":[drawing],"footprints":[format!("footprint-{f}")]}})
        };
        let observer: Arc<Observe> = Arc::default();
        s.observe_edits(Some(observer.clone()));
        let history = s.undo.len();
        let before = s.snapshot().unwrap();
        let error = unchanged(&mut s, |s| run(s, command, args.clone()));
        assert_eq!(error.details()["reason"], "would_lose");
        let (p, ops) = trace(|| reviewed(&mut s, command, args));
        assert_stage(&ops, if command == crate::DELETE_DRAWING { 0 } else { 2 }, 1, 0);
        assert_eq!(p["disclosure"]["losses"].as_array().unwrap().len(), 1);
        assert!(p.get("clipboard").is_none());
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert!(observer.0.lock().unwrap().is_empty());
        let (response, ops) = trace(|| run(&mut s, APPLY, decision(&p)).unwrap());
        assert_eq!(ops, [Op::Publish(RelationStage::Outer)]);
        assert_eq!(response.get("clipboard").is_some(), command == board::clipboard::CUT);
        assert_eq!(response["candidate_digest"], p["candidate_digest"]);
        assert_eq!(s.undo.len(), history + 1);
        assert_eq!(observer.0.lock().unwrap().len(), 1);
        let expected = if command == crate::DELETE_DRAWING { before.board.footprints() } else { &before.board.footprints()[..2] };
        assert_eq!(s.project().unwrap().board.footprints(), expected);
        assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "lost");
    }
}

/// A structurally out-of-range display record can't be admitted; it is never resolved as native geometry.
#[test]
fn lost_witness_coordinate_and_arity_caps() {
    let mut s = fixture(false);
    let ref_b = pick(&mut s, 0, "fp.origin", None);
    add(&mut s, "horizontal", origin(), ref_b);
    let docs = bytes(&s);
    let path = test_board_path(&docs);
    for which in [0, 1] {
        let mut bad = docs.clone();
        let mut board: Value = serde_json::from_slice(&docs[&path]).unwrap();
        let witness = &mut board["relations"]["relations"][0]["last_resolved"];
        if which == 0 {
            witness[0]["at"]["x_nm"] = json!(MAX_WITNESS_NM + 1);
        } else {
            witness.as_array_mut().unwrap().push(json!({"kind":"point","at":{"x_nm":0,"y_nm":0}}));
        }
        bad.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        assert!(decode_documents(&bad).is_err());
    }
}

#[derive(Debug, Default)]
pub(crate) struct Observe(pub(crate) std::sync::Mutex<Vec<crate::edits::CommittedEdit>>);
impl crate::edits::EditObserver for Observe {
    fn opened(&self, _: Arc<Project>) {}
    fn committed(&self, edit: crate::edits::CommittedEdit) {
        self.0.lock().unwrap().push(edit);
    }
}

/// Revision-only dispatch must not create an inaccessible token or displace a known one.
#[test]
fn a_generic_preview_requires_execute_and_preserves_current_token() -> Result<(), CommandError> {
    let mut s = fixture(false);
    let revision = s.revision();
    let preview_request =
        |fp| json!({"expected_revision":revision,"intent":{"command":crate::DELETE_FOOTPRINTS,"params":{"footprints":[format!("footprint-{fp}")]}}});
    let [first, second] = {
        let project = s.open_project()?;
        [project.board.footprints()[0].id, project.board.footprints()[1].id].map(preview_request)
    };

    let original = s.execute(PREVIEW, &first)?;
    let token = &original["relation_preview"]["token"];
    let error = unchanged(&mut s, |s| s.apply(PREVIEW, &second).map(Value::from));
    assert!(matches!(error, CommandError::Unavailable(message) if message.contains("Session::execute")));
    s.execute(CANCEL, &json!({"token":token}))?;

    let replacement = s.execute(PREVIEW, &second)?;
    let replacement_token = &replacement["relation_preview"]["token"];
    assert_ne!(replacement_token, token);
    s.execute(CANCEL, &json!({"token":replacement_token}))?;
    assert_eq!(s.revision(), revision);
    Ok(())
}

/// Before approval there is no clipboard result, publication or observer event. Invalid, cancelled,
/// wrong-route and replaced capabilities cannot publish and cannot revoke the current review.
#[test]
fn a_generic_exact_cancel_and_engine_result_bounds() {
    let mut s = fixture(false);
    let a = pick(&mut s, 0, "fp.origin", None);
    add(&mut s, "horizontal", origin(), a);
    let fp = s.project().unwrap().board.footprints()[0].id;
    let items = json!({"footprints":[format!("footprint-{fp}")]});
    let args = json!({"items":items});
    let selection = board::clipboard::BoardSelection::parse(&items).unwrap();
    let expected = board::clipboard::BoardFragment::capture(s.project().unwrap(), &selection, true).unwrap().to_text().unwrap();
    let observer: Arc<Observe> = Arc::default();
    s.observe_edits(Some(observer.clone()));
    unchanged(&mut s, |s| run(s, board::clipboard::CUT, args.clone()));
    let expected_revision = s.revision();
    assert!(s.apply(board::clipboard::CUT, &json!({"items":items,"expected_revision":expected_revision})).is_err());
    assert!(!s.available(CANCEL));
    assert!(!s.available(APPLY));
    assert!(s.available(PREVIEW));
    let old = reviewed(&mut s, board::clipboard::CUT, args.clone());
    assert!(s.available(CANCEL));
    assert!(s.available(APPLY));
    assert!(old.get("clipboard").is_none());
    let copied = run(&mut s, board::clipboard::COPY, args.clone()).unwrap();
    assert_eq!(copied["clipboard"], board::clipboard::BoardFragment::capture(s.project().unwrap(), &selection, false).unwrap().to_text().unwrap());
    assert_eq!(copied["clipboard_notice"], json!({"kind":"relations_not_carried","count":1}));
    let remote = s.project().unwrap().board.footprints()[1].id;
    assert!(
        run(&mut s, board::clipboard::COPY, json!({"items":{"footprints":[format!("footprint-{remote}")]}}))
            .unwrap()
            .get("clipboard_notice")
            .is_none()
    );
    run(&mut s, CANCEL, json!({"token":old["token"]})).unwrap();
    assert!(!s.available(CANCEL));
    assert!(!s.available(APPLY));
    assert!(s.available(PREVIEW));
    unchanged(&mut s, |s| run(s, APPLY, decision(&old)));
    let live = reviewed(&mut s, board::clipboard::CUT, args.clone());
    unchanged(&mut s, |s| run(s, CANCEL, json!({"token":old["token"]})));
    assert!(s.available(CANCEL));
    unchanged(&mut s, |s| run(s, update::CANCEL_UPDATE, json!({"plan_token":live["token"]})));
    unchanged(&mut s, |s| run(s, PREVIEW, json!({"intent":{"command":"project.new","params":{}}})));
    unchanged(&mut s, |s| {
        s.relation_command(PREVIEW, &json!({"expected_revision":expected_revision,"intent":{"command":"pcb.cut","params":args}}), 1)
    });
    unchanged(&mut s, |s| s.relation_command(LIST, &json!({}), 1));
    let mut invalid = decision(&live);
    invalid["accept_loss"] = json!([]);
    unchanged(&mut s, |s| run(s, APPLY, invalid));
    let mut decision = decision(&live);
    decision["expected_revision"] = json!(expected_revision);
    unchanged(&mut s, |s| s.relation_command(APPLY, &decision, 100));
    assert!(observer.0.lock().unwrap().is_empty());
    unchanged(&mut s, |s| s.apply(APPLY, &decision).map(|v| json!(v)));
    let response = s.relation_command(APPLY, &decision, usize::MAX).unwrap();
    assert_eq!(response["clipboard"].as_str(), Some(expected.as_str()));
    assert_eq!(response["clipboard_notice"], copied["clipboard_notice"]);
    assert_eq!(observer.0.lock().unwrap().len(), 1);
    assert_eq!(observer.0.lock().unwrap()[0].command, board::clipboard::CUT);
    unchanged(&mut s, |s| run(s, APPLY, decision.clone()));
}

/// Exercise the real fixed engine result cap, not a smaller injected budget. Both native
/// fragments are valid; the overflowing one becomes too large only in the escaped Apply reply.
#[test]
fn a_generic_public_cut_envelope_fit_and_refusal_keep_current_review() {
    use board::{clipboard, track::Track};
    let mut s = Session::default();
    run(&mut s, "project.new", json!({"create_board":true})).unwrap();
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2})).unwrap();
    let layer = board::track::tests::copper_layers(&s)[0];
    let mut fixture = s.project().unwrap().clone();
    let tracks = &mut Arc::make_mut(&mut fixture.board).tracks;
    tracks.extend((0..41_000).map(|i| {
        let x_nm = 1_000_000 + (i % 205) * 40_000;
        let y_nm = 1_000_000 + (i / 205) * 40_000;
        Track {
            id: Uuid::from_u128(1 + i as u128),
            layer,
            locked: false,
            width_nm: 10_000,
            start: Point { x_nm, y_nm },
            end: Point { x_nm: x_nm + 15_000, y_nm },
        }
    }));
    let saved = encode_documents(Arc::new(fixture)).unwrap();
    s.open_snapshot(decode_documents(&saved).unwrap());
    let args = |n| json!({"items":{"tracks":sliced_track_ids(n)}});
    let cap = 8 * 1024 * 1024;
    let (fit, overflow) = (args(39_940), args(39_960));
    let original = s.snapshot().unwrap();
    let text = |params: &Value| {
        let selection = clipboard::BoardSelection::parse(&params["items"]).unwrap();
        clipboard::BoardFragment::capture(&original, &selection, true).unwrap().to_text().unwrap()
    };
    let expected = text(&fit);
    let too_large = text(&overflow);
    assert!(too_large.len() < cap && serde_json::to_vec(&too_large).unwrap().len() > cap);
    let observer: Arc<Observe> = Arc::default();
    s.observe_edits(Some(observer.clone()));
    let live = reviewed(&mut s, clipboard::CUT, fit);
    let retained = s.checked_generic_candidate().unwrap().clone();
    let error = unchanged(&mut s, |s| run(s, PREVIEW, json!({"intent":{"command":clipboard::CUT,"params":overflow}})));
    assert!(matches!(error, CommandError::CapExceeded(ref msg) if msg.contains("complete relation command result")), "{error}");
    assert!(Arc::ptr_eq(s.checked_generic_candidate().unwrap(), &retained));
    let mut apply = decision(&live);
    apply["expected_revision"] = json!(s.revision() - 1);
    let error = unchanged(&mut s, |s| s.apply(APPLY, &apply).map(|v| json!(v)));
    assert!(matches!(error, CommandError::StaleRevision { .. }));
    assert!(observer.0.lock().unwrap().is_empty());
    let response = run(&mut s, APPLY, decision(&live)).unwrap();
    assert_eq!(response["clipboard"], expected);
    assert!(response.get("clipboard_notice").is_none());
    let envelope = serde_json::to_vec(&response).unwrap().len();
    assert!((cap - 10_000..=cap).contains(&envelope), "{envelope}");
    assert!(Arc::ptr_eq(&retained, &s.snapshot().unwrap()));
    assert_eq!(observer.0.lock().unwrap().len(), 1);
    unchanged(&mut s, |s| run(s, APPLY, decision(&live)));
}

fn sliced_track_ids(n: u128) -> Vec<Uuid> {
    (1..=n).map(Uuid::from_u128).collect()
}

/// This exact bundle is the source witness for the separate #443 reader. Its board/1 header
/// cannot carry relations, so the bundle as stored is refused; with only the header raised to
/// the board/59 used by #506 it is read. Saving adopts the current project format and board/96
/// and preserves the original relation through another reopen.
#[test]
fn a_format_intact_f1_fixture_for_baseline_reader_qualification() {
    const ROOT: &str = "sheets/00000000-0000-4000-8000-000000000003.json";
    let docs = Documents::from([
        ("project.json".into(), include_bytes!("../../../tests/fixtures/f1-intact/project.json").to_vec()),
        ("board.json".into(), include_bytes!("../../../tests/fixtures/f1-intact/board.json").to_vec()),
        (ROOT.into(), include_bytes!("../../../tests/fixtures/f1-intact/sheets/00000000-0000-4000-8000-000000000003.json").to_vec()),
    ]);
    let fixture_board: Value = serde_json::from_slice(&docs["board.json"]).unwrap();
    assert_eq!(fixture_board["format"], "pcbcraft-board/1");
    assert_eq!(
        decode_documents_with_relation_policy(&docs, true).unwrap_err(),
        "board.json: pcbcraft-board/1 predates format 59 and cannot carry reference-only relations here; open and save a copy with a pre-96 release that supports reference dimensions, then reopen it"
    );
    let mut docs = docs;
    let raised = String::from_utf8(docs["board.json"].clone()).unwrap().replacen("pcbcraft-board/1", "pcbcraft-board/59", 1);
    docs.insert("board.json".into(), raised.into_bytes());
    let mut s = Session::default();
    s.open_snapshot(decode_documents_with_relation_policy(&docs, true).unwrap());
    let saved = bytes(&s);
    assert_eq!(
        serde_json::from_slice::<Value>(&saved[crate::persistence::ENTRY_POINT]).unwrap()["format"],
        crate::persistence::CURRENT_PROJECT_FORMAT
    );
    let saved_board: Value = serde_json::from_slice(&saved[&test_board_path(&saved)]).unwrap();
    assert_eq!(saved_board["format"], crate::persistence::RELATIONS_BOARD_FORMAT);
    assert_eq!(saved_board["relations"], fixture_board["relations"]);
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let list = run(&mut s, LIST, json!({})).unwrap();
    assert_eq!(list["relations"][0]["status"], "lost");
    assert_eq!(list["relations"][0]["last_resolved"][1]["at"]["x_nm"], 1_000_000);
    assert!(list["relations"][0].get("measure").is_none());
}

/// Verify commands and native storage reject out-of-range footprint IDs while preserving valid max-ID lost rows on reopen.
#[test]
fn a_format_native_id_bound_in_commands_and_lost_readback() {
    let mut s = fixture(false);
    let reference = pick(&mut s, 0, "fp.origin", None);
    let id = add(&mut s, "horizontal", origin(), reference.clone());
    let mut invalid = reference.clone();
    invalid["fp"] = json!(crate::MAX_OBJECT_ID + 1);
    let live = reviewed(&mut s, board::clipboard::DELETE, json!({"items":{"footprints":[format!("footprint-{}",reference["fp"])]}}));
    // An in-range ID that names no live footprint passes input validation and reaches resolution.
    let mut absent = reference.clone();
    absent["fp"] = json!(crate::MAX_OBJECT_ID);
    for refs in [json!([origin(), invalid]), json!([origin(), absent])] {
        let in_range = refs[1] == absent;
        let added = unchanged(&mut s, |s| run(s, ADD, json!({"relation":{"kind":"horizontal","refs":refs}})));
        let edited = unchanged(&mut s, |s| run(s, EDIT, json!({"id":id,"edit":{"repick":{"kind":"horizontal","refs":refs}}})));
        for error in [added, edited] {
            if in_range {
                assert_eq!(error.details()["reason"], "lost_reference", "{error}");
            } else {
                assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
            }
        }
    }
    unchanged(&mut s, |s| {
        run(
            s,
            PREVIEW,
            json!({"intent":{"command":"pcb.delete_items","params":{"items":{"footprints":[format!("footprint-{}",reference["fp"])]}}},"remap_choices":[{"relation":id,"pick":1,"choice":{"kind":"repick","reference":invalid}}]}),
        )
    });
    run(&mut s, APPLY, decision(&live)).unwrap();
    let original = bytes(&s);
    let path = test_board_path(&original);
    let mut board: Value = serde_json::from_slice(&original[&path]).unwrap();
    let altered = |board: &Value| {
        let mut docs = original.clone();
        docs.insert(path.clone(), serde_json::to_vec(board).unwrap());
        docs
    };
    board["relations"]["relations"][0]["refs"][1] = invalid;
    assert!(decode_documents(&altered(&board)).is_err());
    board["relations"]["relations"][0]["refs"][1]["fp"] = json!(crate::MAX_OBJECT_ID);
    s.open_snapshot(decode_documents(&altered(&board)).unwrap());
    let valid = bytes(&s);
    s.open_snapshot(decode_documents(&valid).unwrap());
    assert_eq!(bytes(&s), valid);
    let rows = run(&mut s, LIST, json!({})).unwrap();
    assert_eq!(rows["relations"][0]["status"], "lost");
    assert_eq!(rows["relations"][0]["refs"][1]["fp"], crate::MAX_OBJECT_ID);
    assert_eq!(rows["relations"][0]["last_resolved"], live["disclosure"]["losses"][0]["last_resolved"]);
}

/// First reference authoring on a native board runs final preparation exactly once, never moves it.
#[test]
fn a_preview_edge_first_create_and_reference_only_dispatch() {
    let mut s = fixture(false);
    let prior = s.snapshot().unwrap();
    assert!(prior.board.relations.is_none());
    let reference = pick(&mut s, 0, "fp.origin", None);
    let observer: Arc<Observe> = Arc::default();
    s.observe_edits(Some(observer.clone()));
    let draft = json!({"kind":"horizontal","refs":[origin(),reference]});
    for field in ["driving", "last_resolved", "value"] {
        let mut bad = draft.clone();
        bad[field] = json!(true);
        unchanged(&mut s, |s| run(s, ADD, json!({"relation":bad})));
    }
    let (id, ops) = trace(|| add(&mut s, "horizontal", origin(), reference));
    assert_eq!(
        ops,
        [Op::Prepare(RelationStage::Outer), Op::VerifyReferences, Op::CandidateEncode, Op::CandidateDigest, Op::Publish(RelationStage::Outer)]
    );
    let rows = run(&mut s, LIST, json!({})).unwrap();
    assert_eq!(rows["relations"][0]["id"], id);
    assert_eq!(rows["relations"][0]["measure"]["signed_nm"], 3_000_000);
    assert_eq!(rows["relations"][0]["axes_set"], json!([]));
    assert_eq!(s.project().unwrap().board.footprints(), prior.board.footprints());
    let native = json!({"footprints":[format!("footprint-{}",prior.board.footprints()[0].id)],"accept_loss":[id]});
    unchanged(&mut s, |s| run(s, crate::DELETE_FOOTPRINTS, native));
    assert_eq!(observer.0.lock().unwrap().len(), 1);
}

/// The base Arc is part of authority even if save adoption changes neither revision nor board ID.
#[test]
fn a_preview_bind_metadata_arc_and_replacement() {
    let mut s = fixture(false);
    let a = pick(&mut s, 0, "fp.origin", None);
    add(&mut s, "horizontal", origin(), a);
    let fp = s.project().unwrap().board.footprints()[0].id;
    let args = json!({"footprints":[format!("footprint-{fp}")]});
    let p = reviewed(&mut s, crate::DELETE_FOOTPRINTS, args.clone());
    let snapshot = s.snapshot().unwrap();
    let rev = s.revision();
    assert!(s.adopt_saved_metadata(&snapshot, &Arc::new(snapshot.renamed("After Save").unwrap())));
    assert_eq!(s.revision(), rev);
    unchanged(&mut s, |s| run(s, APPLY, decision(&p)));
    let p = reviewed(&mut s, crate::DELETE_FOOTPRINTS, args.clone());
    let other = s.project().unwrap().board.footprints()[1].id;
    let target = s.project().unwrap().board_target().unwrap().board;
    let replacement =
        reviewed(&mut s, crate::DELETE_FOOTPRINTS, json!({"board":target,"footprints":[format!("footprint-{fp}"),format!("footprint-{other}")]}));
    assert_ne!(p["intent_digest"], replacement["intent_digest"]);
    unchanged(&mut s, |s| run(s, APPLY, decision(&p)));
    unchanged(&mut s, |s| {
        run(
            s,
            PREVIEW,
            json!({"intent":{"command":crate::DELETE_FOOTPRINTS,"params":{"board":Uuid::from_u128(7),"footprints":[format!("footprint-{fp}")]}}}),
        )
    });
    let mut extra = decision(&replacement);
    extra["intent"] = json!({});
    unchanged(&mut s, |s| run(s, APPLY, extra));
    run(&mut s, APPLY, decision(&replacement)).unwrap();
    unchanged(&mut s, |s| run(s, APPLY, decision(&replacement)));
    let still_present = s.project().unwrap().board.footprints()[0].id;
    let p = reviewed(&mut s, crate::DELETE_FOOTPRINTS, json!({"footprints":[format!("footprint-{still_present}")]}));
    let saved = bytes(&s);
    s.open_snapshot(decode_documents(&saved).unwrap());
    unchanged(&mut s, |s| run(s, APPLY, decision(&p)));
    let p = reviewed(&mut s, crate::DELETE_FOOTPRINTS, json!({"footprints":[format!("footprint-{still_present}")]}));
    run(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":40_000_000,"y_nm":0})).unwrap();
    unchanged(&mut s, |s| run(s, APPLY, decision(&p)));
}

/// Native ECO stays lazy without authored rows and returns the exact old command envelope.
/// On the checked route, retained/suppressed rows still require candidate certification.
#[test]
fn a_eco_compat_lazy_checked_and_target() {
    for related in [false, true] {
        let mut s = fixture(true);
        if related {
            let a = pick(&mut s, 0, "fp.origin", None);
            let id = add(&mut s, "horizontal", origin(), a);
            run(&mut s, EDIT, json!({"id":id,"edit":{"suppressed":true}})).unwrap();
        }
        let removed = s.project().unwrap().symbols.last().unwrap();
        let (symbol, component) = (removed.id(), removed.component);
        run(&mut s, crate::DELETE_SYMBOL, json!({"symbol":symbol})).unwrap();
        let before = s.snapshot().unwrap();
        let target = before.board_target().unwrap();
        let revision = s.revision();
        let response = run(&mut s, update::PREVIEW_UPDATE, json!({"board":target.board})).unwrap();
        let report = &response["board_update_preview"];
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        if related {
            assert!(report.get("candidate_digest").is_some());
        } else {
            // Only the two freshly minted UUIDs come from the response. Bind the
            // source digest to the pre-preview snapshot and pin the entire wire shape.
            let fresh_uuid = |field: &Value| field.as_str().and_then(|text| text.parse::<Uuid>().ok()).filter(|id| !id.is_nil());
            let plan_token = fresh_uuid(&report["plan_token"]);
            let capture_id = fresh_uuid(&report["source"]["capture_id"]);
            assert!(plan_token.is_some() && capture_id.is_some(), "missing or invalid preview or capture UUID");
            let content_digest = update::capture_source(&before).unwrap().content_digest;
            assert_eq!(
                response,
                json!({"revision":revision,"board_update_preview":{
                    "plan_token":plan_token,"revision":revision,"project":target.project,"board":target.board,
                    "source":{"capture_id":capture_id,"content_digest":content_digest},
                    "changes":{"components":[{"kind":"removed","component":component}],"removed_nets":[],"added_nets":[],"blockers":[]},
                    "change_choices":[{"id":1}],
                    "removal_safety":{"accepted_parts":3,"limit":10,"parts":[{
                        "choice":1,"reference":"R3","part_id":format!("component-{component}")
                    }]},
                    "can_apply":true,
                    "component_details":{(format!("component-{component}")):{
                        "accepted":{"library":"basic-components","definition":"resistor","revision":3,"reference":"R3","value":"R",
                            "terminals":["1","2"],"package":{"library":"basic-components","definition":"resistor-0603","revision":4,
                                "mapping":{"1":"1","2":"2"}}},
                        "proposed":null
                    }}
                }})
            );
        }
        unchanged(&mut s, |s| run(s, update::APPLY_UPDATE, json!({"board":Uuid::from_u128(42),"plan_token":report["plan_token"]})));
        unchanged(&mut s, |s| run(s, CANCEL, json!({"token":report["plan_token"]})));
        run(&mut s, update::CANCEL_UPDATE, json!({"plan_token":report["plan_token"]})).unwrap();
        let report = run(&mut s, update::PREVIEW_UPDATE, json!({})).unwrap()["board_update_preview"].clone();
        run(&mut s, update::APPLY_UPDATE, json!({"plan_token":report["plan_token"]})).unwrap();
        if related {
            assert_eq!(transaction::certify(s.snapshot().unwrap()).unwrap(), report["candidate_digest"].as_str().unwrap());
        }
        let noop = run(&mut s, update::PREVIEW_UPDATE, json!({})).unwrap()["board_update_preview"].clone();
        let unchanged = s.snapshot().unwrap();
        run(&mut s, update::APPLY_UPDATE, json!({"plan_token":noop["plan_token"],"accept_loss":[],"confirm_remaps":[]})).unwrap();
        assert!(Arc::ptr_eq(&unchanged, &s.snapshot().unwrap()));
    }
}

/// A single checked ECO can disclose two independent decisions: a retired placement and
/// a still-offered reference moved to a different exact definition revision.
#[test]
fn a_preview_first_eco_requires_both_decisions() {
    let mut s = fixture(true);
    let kept = pick(&mut s, 0, "fp.origin", None);
    let retired = pick(&mut s, 2, "fp.origin", None);
    add(&mut s, "horizontal", origin(), kept);
    add(&mut s, "horizontal", origin(), retired);
    let fp = &s.project().unwrap().board.footprints()[0];
    let component = fp.component;
    let library = board::definition::basic_components("resistor-0603").unwrap();
    run(
        &mut s,
        crate::ASSIGN_FOOTPRINT,
        json!({"component":format!("component-{component}"),"library":library.library,
        "definition":library.id,"definition_revision":library.revision,"mapping":{"1":"1","2":"2"}}),
    )
    .unwrap();
    let symbol = s.project().unwrap().symbols.last().unwrap().id();
    run(&mut s, crate::DELETE_SYMBOL, json!({"symbol":symbol})).unwrap();
    let observer: Arc<Observe> = Arc::default();
    s.observe_edits(Some(observer.clone()));
    let before = s.snapshot().unwrap();
    let (r, ops) = trace(|| run(&mut s, update::PREVIEW_UPDATE, json!({})).unwrap()["board_update_preview"].clone());
    assert_eq!(ops, super::eco_tests::CHECKED);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let d = &r["relation_detail"];
    assert_eq!(d["poses"].as_array().unwrap().len(), 1);
    assert_eq!(d["losses"].as_array().unwrap().len(), 1);
    assert_eq!(d["remaps"].as_array().unwrap().len(), 1);
    let loss = d["losses"][0]["id"].clone();
    let remap = d["remaps"][0]["id"].clone();
    assert!(loss.is_string() && remap.is_string());
    let token = &r["plan_token"];
    let wrong = Uuid::from_u128(74);
    let exact = json!({"plan_token":token,"accept_loss":[loss],"confirm_remaps":[remap]});
    for args in [
        json!({"plan_token":token}),
        json!({"plan_token":token,"accept_loss":[loss]}),
        json!({"plan_token":token,"confirm_remaps":[remap]}),
        json!({"plan_token":token,"accept_loss":[loss,loss],"confirm_remaps":[remap]}),
        json!({"plan_token":token,"accept_loss":[loss],"confirm_remaps":[remap,remap]}),
        json!({"plan_token":token,"accept_loss":[wrong],"confirm_remaps":[remap]}),
        json!({"plan_token":token,"accept_loss":[loss],"confirm_remaps":[wrong]}),
        json!({"plan_token":token,"accept_loss":[loss,wrong],"confirm_remaps":[remap]}),
        json!({"plan_token":token,"accept_loss":[loss],"confirm_remaps":[remap,wrong]}),
        json!({"plan_token":token,"accept_loss":[remap],"confirm_remaps":[loss]}),
        json!({"plan_token":token,"accept_loss":[loss],"confirm_remaps":[remap],"remap_choices":[]}),
    ] {
        let (_, ops) = trace(|| unchanged(&mut s, |s| run(s, update::APPLY_UPDATE, args)));
        assert!(ops.is_empty());
        assert_eq!(s.board_update_report().unwrap(), r);
    }
    assert!(observer.0.lock().unwrap().is_empty());
    let retained = s.checked_eco_candidate().unwrap().clone();
    let docs = encode_documents(retained.clone()).unwrap();
    let history = s.undo.len();
    let (_, ops) = trace(|| run(&mut s, update::APPLY_UPDATE, exact.clone()).unwrap());
    assert_eq!(ops, [Op::Publish(RelationStage::Outer)]);
    assert!(Arc::ptr_eq(&retained, &s.snapshot().unwrap()));
    assert_eq!(bytes(&s), docs);
    assert_eq!(s.undo.len(), history + 1);
    assert_eq!(observer.0.lock().unwrap().len(), 1);
    unchanged(&mut s, |s| run(s, update::APPLY_UPDATE, exact));
    assert_eq!(transaction::certify(s.snapshot().unwrap()).unwrap(), r["candidate_digest"].as_str().unwrap());
}

/// Reference rows compose with native arc-bearing reads/saves and stay editable beside the arc.
#[test]
fn a_format_arc_read_save_and_edit() {
    let mut s = board::track::tests::routed_fixture();
    let a = pick(&mut s, 0, "fp.origin", None);
    let row = add(&mut s, "horizontal", origin(), a);
    let layer = board::track::tests::copper_layers(&s)[0];
    let target = s.project().unwrap().board_target().unwrap();
    run(
        &mut s,
        board::arc::SET_ARCS,
        json!({"board":target.board,"arcs":[{"id":Uuid::from_u128(22),"layer":layer,"width_nm":250_000,
        "center":{"x_nm":0,"y_nm":0},"start":{"x_nm":5_000_000,"y_nm":0},"end":{"x_nm":0,"y_nm":5_000_000},"direction":"clockwise"}]}),
    )
    .unwrap();
    let saved = bytes(&s);
    s.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(bytes(&s), saved);
    let arcs = s.project().unwrap().board.arcs.clone();
    run(&mut s, EDIT, json!({"id":row,"edit":{"suppressed":true}})).unwrap();
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "suppressed");
    assert_eq!(s.project().unwrap().board.arcs, arcs);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(bytes(&s), saved);
}

/// Relation-bearing arc boards allow move, delete, cut, paste, transform and relation edits,
/// surface `would_lose` (rather than masking it as `arc_board`) when deleting or cutting a
/// relation-referenced footprint without changing arcs, and keep the `arc_board` refusal for
/// commands without arc support.
#[test]
fn a_format_arc_relations_allow_unchanged_arc_edits_and_disclose_loss() {
    let mut s = board::track::tests::routed_fixture();
    let layer = board::track::tests::copper_layers(&s)[0];
    let target = s.project().unwrap().board_target().unwrap();
    let pt = |x_nm, y_nm| crate::Point { x_nm, y_nm };
    board::track::tests::route(&mut s, layer, &[pt(0, 15_000_000), pt(5_000_000, 15_000_000)]).unwrap();
    let track1 = s.project().unwrap().board.tracks[0].id;
    board::track::tests::route(&mut s, layer, &[pt(10_000_000, 15_000_000), pt(15_000_000, 15_000_000)]).unwrap();
    let track2 = s.project().unwrap().board.tracks.iter().find(|t| t.id != track1).unwrap().id;
    let referenced_fp = format!("footprint-{}", s.project().unwrap().board.footprints()[0].id);
    let unreferenced_fp = format!("footprint-{}", s.project().unwrap().board.footprints()[2].id);
    let a = pick(&mut s, 0, "fp.origin", None);
    let row = add(&mut s, "horizontal", origin(), a);
    run(
        &mut s,
        board::arc::SET_ARCS,
        json!({
            "board": target.board,
            "arcs": [{
                "id": Uuid::from_u128(23),
                "layer": layer,
                "width_nm": 250_000,
                "center": {"x_nm": 0, "y_nm": 35_000_000},
                "start": {"x_nm": 5_000_000, "y_nm": 35_000_000},
                "end": {"x_nm": 0, "y_nm": 40_000_000},
                "direction": "clockwise"
            }]
        }),
    )
    .unwrap();
    let arcs_before = s.project().unwrap().board.arcs.clone();

    // Unchanged-arc pcb.move_items succeeds on a relation-bearing arc board.
    run(&mut s, board::movement::MOVE_ITEMS, json!({"board":target.board,"items":{"tracks":[track1]},"dx_nm":1_000_000,"dy_nm":0})).unwrap();
    let moved = s.project().unwrap().board.tracks.iter().find(|t| t.id == track1).unwrap();
    assert_eq!(moved.start.x_nm, 1_000_000);
    assert_eq!(moved.end.x_nm, 6_000_000);
    assert_eq!(s.project().unwrap().board.arcs, arcs_before);

    // Unchanged-arc pcb.copy + pcb.paste succeeds on a relation-bearing arc board.
    let copied = run(&mut s, board::clipboard::COPY, json!({"board":target.board,"items":{"tracks":[track1]}})).unwrap();
    let text = copied["clipboard"].as_str().unwrap().to_owned();
    let before_tracks = s.project().unwrap().board.tracks.len();
    run(&mut s, board::clipboard::PASTE, json!({"board":target.board,"text":text,"x_nm":0,"y_nm":22_000_000})).unwrap();
    assert_eq!(s.project().unwrap().board.tracks.len(), before_tracks + 1);
    let pasted_track = s.project().unwrap().board.tracks.iter().find(|t| t.id != track1 && t.id != track2).unwrap().id;
    assert_eq!(s.project().unwrap().board.arcs, arcs_before);

    // Unchanged-arc pcb.cut succeeds on a relation-bearing arc board.
    let cut = run(&mut s, board::clipboard::CUT, json!({"board":target.board,"items":{"tracks":[track2]}})).unwrap();
    assert!(cut["clipboard"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(!s.project().unwrap().board.tracks.iter().any(|t| t.id == track2));
    assert_eq!(s.project().unwrap().board.arcs, arcs_before);

    // Unchanged-arc pcb.delete_items succeeds for tracks and unreferenced footprints.
    run(&mut s, board::clipboard::DELETE, json!({"board":target.board,"items":{"tracks":[pasted_track]}})).unwrap();
    assert!(!s.project().unwrap().board.tracks.iter().any(|t| t.id == pasted_track));
    run(&mut s, board::clipboard::DELETE, json!({"board":target.board,"items":{"footprints":[unreferenced_fp]}})).unwrap();
    assert_eq!(s.project().unwrap().board.footprints().len(), 2);
    assert_eq!(s.project().unwrap().board.arcs, arcs_before);
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "reference");

    // Deleting or cutting a relation-referenced footprint without deleting an arc discloses
    // `would_lose` instead of masking it as `arc_board`.
    for cmd in [board::clipboard::DELETE, board::clipboard::CUT] {
        let err = unchanged(&mut s, |s| run(s, cmd, json!({"board":target.board,"items":{"footprints":[referenced_fp]}})));
        assert_eq!(err.details()["reason"], "would_lose", "{cmd}: {err:?}");
        assert_eq!(err.details()["rows"][0]["id"], row);
    }

    // Other board and relation edits run too, and leave the arcs alone.
    let fp1 = format!("footprint-{}", s.project().unwrap().board.footprints()[1].id);
    run(&mut s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":fp1,"x_nm":9_000_000,"y_nm":2_000_000,"rotation":0})).unwrap();
    run(&mut s, EDIT, json!({"id":row,"edit":{"suppressed":true}})).unwrap();
    assert_eq!(s.project().unwrap().board.arcs, arcs_before);

    // A command without arc support still refuses with `arc_board`.
    let merge = json!({"board":target.board,"tracks":[track1, Uuid::from_u128(24)]});
    let err = unchanged(&mut s, |s| run(s, crate::MERGE_TRACKS, merge));
    assert_eq!(err.details()["reason"], "arc_board");
}

/// Real native alignment and turns remeasure only: a quarter turn changes the projection axis,
/// any other whole-degree turn measures across the slanted edge, and none discloses a loss.
#[test]
fn a_preview_edge_align_and_reference_axis_turn_without_follow() {
    let mut s = fixture(false);
    let ids: Vec<_> = s.project().unwrap().board.footprints().iter().map(|f| format!("footprint-{}", f.id)).collect();
    let transform =
        |i: usize, y_nm: i64, rotation: u16| json!({"footprint":ids[i],"x_nm":(3 + i as i64 * 10) * 1_000_000,"y_nm":y_nm,"rotation":rotation});
    run(&mut s, crate::SET_FOOTPRINT_TRANSFORM, transform(0, 4_000_000, 0)).unwrap();
    let edge = pick(&mut s, 0, "pad.edge", Some("1"));
    let point = pick(&mut s, 2, "fp.origin", None);
    add(&mut s, "point_edge", edge, point);
    let p0 = s.project().unwrap().board.footprints()[2].clone();
    let p = reviewed(&mut s, crate::ALIGN_FOOTPRINTS, json!({"footprints":[ids[0],ids[1]],"mode":"center_y"}));
    assert_eq!(p["disclosure"]["losses"], json!([]));
    run(&mut s, APPLY, decision(&p)).unwrap();
    let y = s.project().unwrap().board.footprints()[0].y_nm;
    let before = run(&mut s, LIST, json!({})).unwrap()["relations"][0]["measure"].clone();
    assert_eq!(before["axis"], "x");
    let p = reviewed(&mut s, crate::SET_FOOTPRINT_TRANSFORM, transform(0, y, 90));
    assert_eq!(p["disclosure"]["losses"], json!([]));
    run(&mut s, APPLY, decision(&p)).unwrap();
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["measure"]["axis"], "y");
    let p = reviewed(&mut s, crate::SET_FOOTPRINT_TRANSFORM, transform(0, y, 37));
    assert_eq!(p["disclosure"]["losses"], json!([]));
    run(&mut s, APPLY, decision(&p)).unwrap();
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["measure"]["kind"], "perpendicular");
    run(&mut s, crate::SET_FOOTPRINT_TRANSFORM, transform(0, y, 0)).unwrap();
    let row = run(&mut s, LIST, json!({})).unwrap()["relations"][0].clone();
    assert_eq!((&row["status"], &row["measure"]["axis"]), (&json!("reference"), &json!("x")));
    assert_eq!(s.project().unwrap().board.footprints()[2], p0);
}

/// Re-pick against the actual quarter-turned candidate: availability of each old address
/// is insufficient when the ordered gap is no longer parallel. Failed re-reviews retain authority.
#[test]
fn a_preview_edge_quarter_turn_repick_repairs_ordered_gap() {
    let mut s = fixture(false);
    let edge = |s: &mut Session, fp, side| {
        let features = run(s, FEATURES, json!({"fp":format!("footprint-{fp}")})).unwrap();
        features["features"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|item| {
                let r = &item["reference"];
                (r["tag"] == "pad.edge" && r["pad"] == "1" && r["side"] == side).then(|| r.clone())
            })
            .unwrap()
    };
    let original = s.project().unwrap().board.footprints().to_vec();
    let a = edge(&mut s, original[0].id, "left");
    let b = edge(&mut s, original[1].id, "left");
    let replacement = edge(&mut s, original[1].id, "top");
    let incompatible = edge(&mut s, original[1].id, "right");
    let typed = |r: &Value| serde_json::from_value::<Reference>(r.clone()).unwrap();
    assert!(catalog::measure(&catalog::Resolver::new(s.project().unwrap()), Kind::Gap, &[typed(&a), typed(&replacement)]).is_none());
    let row = add(&mut s, "gap", a.clone(), b.clone());
    let base = s.snapshot().unwrap();
    assert!(base.board.tracks.is_empty() && base.board.vias.is_empty());
    let base_bytes = bytes(&s);
    let (revision, undo, redo) = (s.revision(), s.undo.len(), s.redo.len());
    let observer: Arc<Observe> = Arc::default();
    s.observe_edits(Some(observer.clone()));
    let moved = &original[1];
    // A flip turns no edge-to-edge partner, so the quarter turn takes the gap out of parallel.
    let native = json!({"footprint":format!("footprint-{}",moved.id),"x_nm":moved.x_nm,"y_nm":moved.y_nm,"rotation":90,"side":"back"});
    let loss = reviewed(&mut s, crate::SET_FOOTPRINT_TRANSFORM, native.clone());
    let lost = s.checked_generic_candidate().unwrap().clone();
    let history = loss["disclosure"]["losses"][0]["last_resolved"].clone();
    assert_eq!(loss["disclosure"]["losses"].as_array().unwrap().len(), 1);
    assert_eq!(loss["disclosure"]["losses"][0]["id"], row);
    assert_eq!(loss["disclosure"]["remaps"], json!([]));
    let loss_resolver = catalog::Resolver::new(&lost);
    assert_eq!(catalog::correspondence(&base, &loss_resolver, &typed(&b)), Some(typed(&b)));
    assert!(catalog::resolve(&loss_resolver, &typed(&a)).is_some());
    assert!(catalog::measure(&loss_resolver, Kind::Gap, &[typed(&a), typed(&b)]).is_none());
    let repreview = |s: &mut Session, id: &Value, pick: &Value| {
        run(
            s,
            PREVIEW,
            json!({
                "intent":{"command":crate::SET_FOOTPRINT_TRANSFORM,"params":native},
                "remap_choices":[{"relation":id,"pick":1,"choice":{"kind":"repick","reference":pick}}]
            }),
        )
    };
    let mut absent = replacement.clone();
    absent["pad"] = json!("99");
    for repick in [&b, &absent, &incompatible] {
        assert_eq!(unchanged(&mut s, |s| repreview(s, &row, repick)).details()["reason"], "lost_reference");
        assert!(Arc::ptr_eq(&lost, s.checked_generic_candidate().unwrap()));
    }
    assert!(matches!(unchanged(&mut s, |s| repreview(s, &json!(Uuid::from_u128(111)), &replacement)), CommandError::InvalidParams(_)));
    assert!(Arc::ptr_eq(&lost, s.checked_generic_candidate().unwrap()));
    let fixed = repreview(&mut s, &row, &replacement).unwrap()["relation_preview"].clone();
    let candidate = s.checked_generic_candidate().unwrap().clone();
    assert_eq!(fixed["disclosure"]["losses"], json!([]));
    assert_eq!(fixed["disclosure"]["remaps"].as_array().unwrap().len(), 1);
    let remap = &fixed["disclosure"]["remaps"][0];
    assert_eq!(remap["relation"], row);
    assert_eq!(remap["pick"], 1);
    assert_eq!(remap["old"], b);
    assert_eq!(remap["new"], replacement);
    assert_eq!(remap["before"], history[1]);
    let pair = [typed(&a), typed(&replacement)];
    let measured = catalog::measure(&catalog::Resolver::new(&candidate), Kind::Gap, &pair).unwrap();
    assert!(matches!(measured, Measure::Projection { axis: catalog::Axis::X, signed_nm, .. } if signed_nm > 0));
    assert_eq!(remap["after"], json!(measured.witnesses()[1]));
    assert_eq!(lost.board.footprints(), candidate.board.footprints());
    let mut expected_poses = original;
    (expected_poses[1].rotation, expected_poses[1].bottom) = (90, true);
    assert_eq!(candidate.board.footprints(), expected_poses.as_slice());
    let expected_disclosed: Vec<_> =
        expected_poses[..2].iter().map(|f| json!({"fp":f.id,"x_nm":f.x_nm,"y_nm":f.y_nm,"rotation":f.rotation,"bottom":f.bottom})).collect();
    assert_eq!(fixed["disclosure"]["poses"], json!(expected_disclosed));
    assert_eq!(candidate.board.tracks, base.board.tracks);
    assert_eq!(candidate.board.vias, base.board.vias);
    let mut wrong = decision(&fixed);
    wrong["confirm_remaps"] = json!([row]);
    let mut prior_loss = decision(&fixed);
    prior_loss["accept_loss"] = json!([row]);
    let mut missing = decision(&fixed);
    missing["confirm_remaps"] = json!([]);
    for denied in [decision(&loss), wrong, prior_loss, missing] {
        unchanged(&mut s, |s| run(s, APPLY, denied));
        assert!(Arc::ptr_eq(&candidate, s.checked_generic_candidate().unwrap()));
    }
    assert!(Arc::ptr_eq(&base, &s.snapshot().unwrap()));
    assert_eq!(bytes(&s), base_bytes);
    assert!(observer.0.lock().unwrap().is_empty());
    let expected = encode_documents(candidate.clone()).unwrap();
    let (reply, ops) = trace(|| run(&mut s, APPLY, decision(&fixed)).unwrap());
    assert_eq!(ops, [Op::Publish(RelationStage::Outer)]);
    assert_eq!(reply["candidate_digest"], fixed["candidate_digest"]);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &candidate));
    assert_eq!(bytes(&s), expected);
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (revision + 1, undo + 1, redo));
    let saved = &run(&mut s, LIST, json!({})).unwrap()["relations"][0];
    assert_eq!(saved["refs"], json!(pair));
    assert_eq!(saved["measure"], json!(measured));
    assert_eq!(saved["status"], "reference");
    unchanged(&mut s, |s| run(s, APPLY, decision(&fixed)));
    let events = observer.0.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert!(Arc::ptr_eq(&events[0].project, &candidate));
}

/// A native transform may remeasure, but an explicit replacement pick must author the
/// exact ordered final pair. Invalid authoring must not revoke the previous review.
#[test]
fn a_preview_edge_repick_authors_final_projection_and_align_predicate() {
    let mut s = fixture(false);
    let a = pick(&mut s, 0, "fp.origin", None);
    let b = pick(&mut s, 1, "fp.origin", None);
    let pad = pick(&mut s, 1, "pad.center", Some("1"));
    let horizontal = add(&mut s, "horizontal", a.clone(), b.clone());
    let align = add(&mut s, "align_h", a.clone(), b);
    let base = s.snapshot().unwrap();
    assert!(base.board.tracks.is_empty() && base.board.vias.is_empty());
    let base_bytes = bytes(&s);
    let f = base.board.footprints();
    let Witness::Point { at } = catalog::resolve(&catalog::Resolver::new(&base), &serde_json::from_value(pad.clone()).unwrap()).unwrap() else {
        panic!("pad centre must be a point")
    };
    let pad_dx = at.x_nm - f[1].x_nm;
    let observer: Arc<Observe> = Arc::default();
    s.observe_edits(Some(observer.clone()));
    let native =
        |signed_nm: i64| json!({"footprint":format!("footprint-{}",f[1].id),"x_nm":f[0].x_nm - pad_dx + signed_nm,"y_nm":8_000_000,"rotation":0});
    let repick = |s: &mut Session, id: &Value, native: &Value| {
        run(
            s,
            PREVIEW,
            json!({"intent":{"command":crate::SET_FOOTPRINT_TRANSFORM,"params":native},
            "remap_choices":[{"relation":id,"pick":1,"choice":{"kind":"repick","reference":pad}}]}),
        )
    };
    for (id, kind, x, message) in [(&horizontal, "horizontal", 0, "Use Align for zero"), (&align, "align_h", -2_000_000, "Align requires a zero")] {
        let native = native(x);
        let prior = reviewed(&mut s, crate::SET_FOOTPRINT_TRANSFORM, native.clone());
        assert_eq!(prior["disclosure"]["losses"], json!([]));
        assert_eq!(prior["disclosure"]["remaps"], json!([]));
        let candidate = s.checked_generic_candidate().unwrap().clone();
        let mut lookup = Session::default();
        lookup.open_snapshot(candidate.clone());
        let draft = json!({"kind":kind,"refs":[a,pad]});
        let add_error = unchanged(&mut lookup, |s| run(s, ADD, json!({"relation":draft})));
        let edit_error = unchanged(&mut lookup, |s| run(s, EDIT, json!({"id":id,"edit":{"repick":draft}})));
        let error = unchanged(&mut s, |s| repick(s, id, &native));
        assert!(matches!(error, CommandError::InvalidParams(_)));
        assert!(error.to_string().contains(message));
        assert_eq!(error.to_string(), add_error.to_string());
        assert_eq!(error.to_string(), edit_error.to_string());
        assert!(Arc::ptr_eq(&candidate, s.checked_generic_candidate().unwrap()));
        let mut prior_session = Session::default();
        prior_session.open_snapshot(base.clone());
        // The ordinary native transform is allowed even when that row now measures differently.
        let control = reviewed(&mut prior_session, crate::SET_FOOTPRINT_TRANSFORM, native);
        run(&mut prior_session, APPLY, decision(&control)).unwrap();
        let plain = bytes(&prior_session);
        let board: Value = serde_json::from_slice(&plain[&test_board_path(&plain)]).unwrap();
        assert_eq!(board["relations"]["relations"][0]["value"], 10_000_000);
        assert_eq!(board["relations"]["relations"][0]["side"], 1);
        run(&mut s, CANCEL, json!({"token":prior["token"]})).unwrap();
    }
    let native = native(-2_000_000);
    let reported = repick(&mut s, &horizontal, &native).unwrap()["relation_preview"].clone();
    let candidate = s.checked_generic_candidate().unwrap().clone();
    assert_eq!(reported["disclosure"]["losses"], json!([]));
    assert_eq!(reported["disclosure"]["remaps"].as_array().unwrap().len(), 1);
    assert_eq!(reported["disclosure"]["remaps"][0]["new"], pad);
    for (key, value) in [("confirm_remaps", json!([])), ("accept_loss", json!([horizontal]))] {
        let mut wrong = decision(&reported);
        wrong[key] = value;
        unchanged(&mut s, |s| run(s, APPLY, wrong));
        assert!(Arc::ptr_eq(&candidate, s.checked_generic_candidate().unwrap()));
    }
    assert_eq!(bytes(&s), base_bytes);
    assert!(observer.0.lock().unwrap().is_empty());
    let expected = encode_documents(candidate.clone()).unwrap();
    let (_, ops) = trace(|| run(&mut s, APPLY, decision(&reported)).unwrap());
    assert_eq!(ops, [Op::Publish(RelationStage::Outer)]);
    assert!(Arc::ptr_eq(&candidate, &s.snapshot().unwrap()));
    assert_eq!(bytes(&s), expected);
    let disk: Value = serde_json::from_slice(&expected[&test_board_path(&expected)]).unwrap();
    let row = &disk["relations"]["relations"][0];
    assert_eq!(row["refs"], json!([a, pad]));
    assert_eq!(row["value"], 2_000_000);
    assert_eq!(row["side"], -1);
    let reopened = decode_documents(&expected).unwrap();
    let mut native_poses = f.to_vec();
    native_poses[1].x_nm = native["x_nm"].as_i64().unwrap();
    native_poses[1].y_nm = native["y_nm"].as_i64().unwrap();
    assert_eq!(reopened.board.footprints(), native_poses);
    assert_eq!(reopened.board.tracks, base.board.tracks);
    assert_eq!(reopened.board.vias, base.board.vias);
    assert_eq!(encode_documents(reopened).unwrap(), expected);
    assert_eq!(observer.0.lock().unwrap().len(), 1);
    unchanged(&mut s, |s| run(s, APPLY, decision(&reported)));
}

/// Both engine checkers (and the query) see one typed advisory from the captured snapshot.
/// Checking is read-only even with a latched loss, and a later live edit cannot alter a job's rows.
#[test]
fn a_drc_relation_advisory_matches_sync_resumable_and_captured_history() {
    let mut s = fixture(false);
    let first = pick(&mut s, 0, "fp.origin", None);
    let second = pick(&mut s, 1, "fp.origin", None);
    let edge = pick(&mut s, 2, "pad.edge", Some("1"));
    let parallel = pick(&mut s, 1, "pad.edge", Some("1"));
    let live = add(&mut s, "aligned", origin(), first);
    let suppressed = add(&mut s, "horizontal", origin(), second.clone());
    run(&mut s, EDIT, json!({"id":suppressed,"edit":{"suppressed":true}})).unwrap();
    // Flipping one edge out of parallel loses the gap (a flip turns no partner).
    let lost = add(&mut s, "gap", parallel, edge);
    let f = &s.project().unwrap().board.footprints()[2];
    let transform = json!({"footprint":format!("footprint-{}",f.id),"x_nm":f.x_nm,"y_nm":f.y_nm,"rotation":37,"side":"back"});
    let review = reviewed(&mut s, crate::SET_FOOTPRINT_TRANSFORM, transform);
    let witness = &review["disclosure"]["losses"][0]["last_resolved"];
    run(&mut s, APPLY, decision(&review)).unwrap();
    let snapshot = s.snapshot().unwrap();
    let saved = bytes(&s);
    let (revision, undo, redo) = (s.revision(), s.undo.len(), s.redo.len());
    let observer: Arc<Observe> = Arc::default();
    s.observe_edits(Some(observer.clone()));
    let rows = run(&mut s, LIST, json!({})).unwrap()["relations"].clone();
    let row = |id: &Value| rows.as_array().unwrap().iter().find(|r| r["id"] == *id).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 3);
    assert_eq!(row(&live)["status"], "reference");
    assert_eq!(row(&live)["measure"]["kind"], "aligned");
    assert_eq!(row(&live)["measure"]["distance_nm"], json!(3_000_000_f64.hypot(2_000_000.)));
    assert_eq!(row(&suppressed)["status"], "suppressed");
    assert_eq!(row(&suppressed)["suppressed"], true);
    assert_eq!(row(&suppressed)["measure"]["signed_nm"], 13_000_000);
    assert_eq!(row(&lost)["status"], "lost");
    assert_eq!(row(&lost)["reason"], "lost_reference");
    assert_eq!(row(&lost)["last_resolved"], *witness);
    assert_eq!(row(&lost)["since_revision"], revision.max(snapshot.highest_id()));
    assert!(row(&lost).get("measure").is_none());
    let params = json!({"clearance_nm":300_000});
    let envelope = run(&mut s, crate::CHECK_DESIGN, params.clone()).unwrap();
    assert_eq!(envelope["revision"], revision);
    let sync = &envelope["design_check"];
    assert_eq!(sync["relations"], rows);
    let mut captured = s.design_check_job(&params).unwrap();
    for budget in [1, 17, 4096] {
        let mut job = s.design_check_job(&params).unwrap();
        assert!(Arc::ptr_eq(&job.source().snapshot, &snapshot));
        let mut steps = 0;
        while !job.step(budget) {
            assert!(job.take_report().is_none());
            steps += 1;
            assert!(steps < 10_000);
        }
        assert_eq!(serde_json::to_vec(&json!(job.take_report().unwrap())).unwrap(), serde_json::to_vec(sync).unwrap());
        assert!(job.take_report().is_none());
        assert!(job.source().is_current(&s));
    }
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (revision, undo, redo));
    assert_eq!(bytes(&s), saved);
    assert!(observer.0.lock().unwrap().is_empty());
    let packed = crate::persistence::encode_packed(snapshot.clone()).unwrap();
    assert_eq!(encode_documents(crate::persistence::decode_packed(&packed).unwrap().project).unwrap(), saved);

    run(&mut s, EDIT, json!({"id":suppressed,"edit":{"suppressed":false}})).unwrap();
    assert!(!captured.source().is_current(&s));
    assert_ne!(run(&mut s, crate::CHECK_DESIGN, params).unwrap()["design_check"]["relations"], rows);
    let mut steps = 0;
    while !captured.step(4096) {
        steps += 1;
        assert!(steps < 10_000);
    }
    assert_eq!(&json!(captured.take_report().unwrap()), sync);
}

/// All live rows share the native projection of their exact source; outline removal must
/// cache unavailability and latch display witnesses without using them as geometry.
#[test]
fn a_native_outline_datum_projects_once_per_exact_snapshot() {
    use super::probes::trace_native_datum;

    let mut s = fixture(false);
    let check = json!({"clearance_nm":300_000});
    let projections = |ops: &[Op]| ops.iter().filter(|op| **op == Op::NativeDatum).count();
    let (_, ops) = trace_native_datum(|| run(&mut s, crate::CHECK_DESIGN, check.clone()).unwrap());
    assert_eq!(projections(&ops), 0);
    board::drc::tests::outline(&mut s);
    let board = s.project().unwrap().board_target().unwrap().board;
    run(&mut s, crate::SET_PLACEMENT_ORIGIN, json!({"board":board,"origin":{"kind":"outline_lower_left"}})).unwrap();
    for i in 0..3 {
        let r = pick(&mut s, i, "fp.origin", None);
        add(&mut s, "horizontal", origin(), r);
    }
    let snapshot = s.snapshot().unwrap();
    let saved = bytes(&s);
    let poses = snapshot.board.footprints().to_vec();
    let drawing = snapshot.board.drawings.as_ref().unwrap().items[0].id;
    let check_sync = |s: &mut Session| trace_native_datum(|| run(s, crate::CHECK_DESIGN, check.clone()).unwrap()["design_check"].clone());
    let (sync, ops) = check_sync(&mut s);
    assert_eq!(projections(&ops), 1);
    let (listed, ops) = trace_native_datum(|| run(&mut s, LIST, json!({})).unwrap());
    assert_eq!(projections(&ops), 1);
    assert_eq!(sync["relations"], listed["relations"]);
    let rows = sync["relations"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    let before_x = rows[0]["measure"]["witnesses"][0]["at"]["x_nm"].as_i64().unwrap();
    let finish = |mut job: board::drc::CheckJob| {
        trace_native_datum(|| {
            for _ in 0..10_000 {
                if job.step(1) {
                    return json!(job.take_report().unwrap());
                }
                assert!(job.take_report().is_none());
            }
            panic!("bounded small fixture did not complete");
        })
    };
    let captured = s.design_check_job(&check).unwrap();
    assert!(Arc::ptr_eq(&captured.source().snapshot, &snapshot));
    assert_eq!(bytes(&s), saved);
    let (_, ops) = trace_native_datum(|| {
        run(&mut s, board::movement::MOVE_ITEMS, json!({"items":{"drawings":[drawing]},"dx_nm":1_000_000,"dy_nm":0})).unwrap();
    });
    // All candidate witnesses came from the moved outline, not the captured or saved one.
    assert_eq!(projections(&ops), 1);
    let (moved, ops) = check_sync(&mut s);
    assert_eq!(projections(&ops), 1);
    let moved_rows = moved["relations"].as_array().unwrap();
    for (row, prior) in moved_rows.iter().zip(rows) {
        assert_eq!(row["measure"]["witnesses"][0]["at"]["x_nm"], before_x + 1_000_000);
        assert_eq!(row["measure"]["witnesses"][1], prior["measure"]["witnesses"][1]);
    }
    assert!(!captured.source().is_current(&s));
    let (report, ops) = finish(captured);
    assert_eq!(projections(&ops), 1);
    assert_eq!(serde_json::to_vec(&report).unwrap(), serde_json::to_vec(&sync).unwrap());

    let (loss, ops) = trace_native_datum(|| reviewed(&mut s, board::clipboard::DELETE, json!({"items":{"drawings":[drawing]}})));
    assert_eq!(projections(&ops), 2, "one unavailable F′ projection and one live P projection");
    let losses = loss["disclosure"]["losses"].as_array().unwrap();
    assert_eq!(losses.len(), 3);
    for (loss, row) in losses.iter().zip(moved_rows) {
        assert_eq!(loss["id"], row["id"]);
        assert_eq!(loss["last_resolved"], row["measure"]["witnesses"]);
    }
    let (_, ops) = trace_native_datum(|| run(&mut s, APPLY, decision(&loss)).unwrap());
    assert_eq!(ops, [Op::Publish(RelationStage::Outer)]);
    let (latched, ops) = check_sync(&mut s);
    assert_eq!(projections(&ops), 0, "latched display needs no projection");
    for row in latched["relations"].as_array().unwrap() {
        assert_eq!(row["status"], "lost");
        assert!(row.get("measure").is_none());
    }
    assert_eq!(s.project().unwrap().board.footprints(), poses);
    let stored = bytes(&s);
    assert_eq!(encode_documents(decode_documents(&stored).unwrap()).unwrap(), stored);

    // A saved live row can be unresolved on inspection. Inject only the fixture's original
    // live records into the now outline-free board to test this distinct read-only case.
    let mut absent = s.project().unwrap().clone();
    Arc::make_mut(&mut absent.board).relations = snapshot.board.relations.clone();
    s.open_snapshot(Arc::new(absent));
    let absent_bytes = bytes(&s);
    let (sync, ops) = check_sync(&mut s);
    assert_eq!(projections(&ops), 1);
    let (job, ops) = finish(s.design_check_job(&check).unwrap());
    assert_eq!(projections(&ops), 1);
    assert_eq!(serde_json::to_vec(&job).unwrap(), serde_json::to_vec(&sync).unwrap());
    for row in sync["relations"].as_array().unwrap() {
        assert_eq!(row["reason"], "unresolved_reference");
        assert!(row.get("last_resolved").is_none() && row.get("measure").is_none());
    }
    assert_eq!(bytes(&s), absent_bytes);
}

/// Disclose native participants, not merely the relation bodies. Alignment includes
/// unchanged selected anchors and fixed references, but no uninvolved footprint.
#[test]
fn a_preview_edge_complete_native_poses_match_certified_publication() {
    for method in ["unreferenced", "mixed", "align", "align_fixed_separate", "align_fixed_listed", "transform"] {
        let mut s = fixture(false);
        let reference = pick(&mut s, usize::from(method.starts_with("align")), "fp.origin", None);
        add(&mut s, "horizontal", origin(), reference);
        let old = s.project().unwrap().board.footprints().to_vec();
        let ids: Vec<_> = old.iter().map(|f| format!("footprint-{}", f.id)).collect();
        let (command, params, indices) = match method {
            "unreferenced" => (board::movement::MOVE_ITEMS, json!({"items":{"footprints":[ids[1]]},"dx_nm":600_000,"dy_nm":20_000}), vec![1]),
            "mixed" => (board::movement::MOVE_ITEMS, json!({"items":{"footprints":[ids[1],ids[0]]},"dx_nm":600_000,"dy_nm":20_000}), vec![0, 1]),
            "align" => (crate::ALIGN_FOOTPRINTS, json!({"footprints":[ids[1],ids[0]],"mode":"left"}), vec![0, 1]),
            "align_fixed_separate" => {
                (crate::ALIGN_FOOTPRINTS, json!({"footprints":[ids[1]],"mode":"left","reference_footprint":ids[0]}), vec![0, 1])
            }
            "align_fixed_listed" => {
                (crate::ALIGN_FOOTPRINTS, json!({"footprints":[ids[1],ids[0]],"mode":"left","reference_footprint":ids[0]}), vec![0, 1])
            }
            _ => {
                (crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":ids[1],"x_nm":15_000_000,"y_nm":6_000_000,"rotation":90,"side":"back"}), vec![1])
            }
        };
        let observer: Arc<Observe> = Arc::default();
        s.observe_edits(Some(observer.clone()));
        let before = s.revision();
        let p = reviewed(&mut s, command, params);
        let candidate = s.checked_generic_candidate().unwrap().clone();
        let next = candidate.board.footprints();
        assert_eq!(next[2], old[2]);
        match method {
            "unreferenced" | "mixed" => {
                for &i in &indices {
                    assert_eq!((next[i].x_nm, next[i].y_nm), (old[i].x_nm + 600_000, old[i].y_nm + 20_000));
                }
            }
            "align" | "align_fixed_separate" | "align_fixed_listed" => {
                assert_eq!(next[0], old[0]);
                assert_ne!(next[1].x_nm, old[1].x_nm);
            }
            _ => assert_eq!((next[1].x_nm, next[1].y_nm, next[1].rotation, next[1].bottom), (15_000_000, 6_000_000, 90, true)),
        }
        if indices == [1] {
            assert_eq!(next[0], old[0]);
        }
        let poses: Vec<_> = indices
            .into_iter()
            .map(|i| {
                let f = &next[i];
                json!({"fp":f.id,"x_nm":f.x_nm,"y_nm":f.y_nm,"rotation":f.rotation,"bottom":f.bottom})
            })
            .collect();
        assert_eq!(p["disclosure"], json!({"poses":poses,"losses":[],"remaps":[]}));
        let encoded = encode_documents(candidate.clone()).unwrap();
        assert!(observer.0.lock().unwrap().is_empty());
        let (reply, ops) = trace(|| run(&mut s, APPLY, decision(&p)).unwrap());
        assert_eq!(ops, [Op::Publish(RelationStage::Outer)]);
        assert_eq!(reply["candidate_digest"], p["candidate_digest"]);
        assert_eq!(transaction::certify(s.snapshot().unwrap()).unwrap(), p["candidate_digest"].as_str().unwrap());
        assert!(Arc::ptr_eq(&candidate, &s.snapshot().unwrap()));
        assert_eq!(bytes(&s), encoded);
        let events = observer.0.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].revision, before + 1);
        assert!(Arc::ptr_eq(&candidate, &events[0].project));
    }
}

/// A pitch distribution prepared on the copper worker discloses its whole validated selection,
/// including the footprint that stays fixed, even when no relation names either footprint.
#[test]
fn a_preview_edge_pitch_alignment_discloses_the_fixed_anchor() {
    let mut s = fixture(false);
    let reference = pick(&mut s, 0, "fp.origin", None);
    add(&mut s, "horizontal", origin(), reference);
    let old = s.project().unwrap().board.footprints().to_vec();
    let ids: Vec<_> = old.iter().map(|f| format!("footprint-{}", f.id)).collect();
    let params = json!({"footprints":[ids[1],ids[2]],"mode":"distribute_x","pitch_nm":5_000_000});
    assert!(board::track::preparation::can_prepare_copper_edit(crate::ALIGN_FOOTPRINTS, &params));
    let p = reviewed(&mut s, crate::ALIGN_FOOTPRINTS, params);
    let next = s.checked_generic_candidate().unwrap().board.footprints().to_vec();
    assert_eq!(next[0], old[0]);
    assert_eq!([next[1] == old[1], next[2] == old[2]].iter().filter(|fixed| **fixed).count(), 1, "exactly one footprint is the fixed anchor");
    let poses: Vec<_> = next[1..].iter().map(|f| json!({"fp":f.id,"x_nm":f.x_nm,"y_nm":f.y_nm,"rotation":f.rotation,"bottom":f.bottom})).collect();
    assert_eq!(p["disclosure"], json!({"poses":poses,"losses":[],"remaps":[]}));
    let (_, ops) = trace(|| run(&mut s, APPLY, decision(&p)).unwrap());
    assert_eq!(ops, [Op::Publish(RelationStage::Outer)]);
    assert_eq!(s.project().unwrap().board.footprints(), next.as_slice());
}

/// Projected and lifecycle deletion must settle only after the canonical outer candidate.
#[test]
fn a_preview_edge_projected_and_sheet_retirement() {
    for accepted in [false, true] {
        for command in [crate::DELETE_SYMBOL, crate::DELETE_ITEMS, crate::clipboard::CUT, crate::sheets::DELETE_SHEET] {
            let mut s = fixture(accepted);
            let reference = pick(&mut s, 0, "fp.origin", None);
            add(&mut s, "horizontal", origin(), reference);
            let component = s.project().unwrap().board.footprints()[0].component;
            let symbol = s.project().unwrap().symbols.iter().find(|s| s.component == component).unwrap().id();
            let sheet = s.project().unwrap().resolve_sheet(None).unwrap().sheet;
            if command == crate::sheets::DELETE_SHEET {
                run(&mut s, crate::sheets::CREATE_SHEET, json!({"name":"Keep"})).unwrap();
            }
            let args = match command {
                crate::DELETE_SYMBOL => json!({"symbol":symbol,"sheet":sheet}),
                crate::sheets::DELETE_SHEET => json!({"sheet":sheet}),
                _ => json!({"items":{"symbols":[symbol],"wires":[]},"sheet":sheet}),
            };
            if accepted {
                run(&mut s, command, args).unwrap();
                assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "reference");
                let preview = run(&mut s, update::PREVIEW_UPDATE, json!({})).unwrap()["board_update_preview"].clone();
                let loss = preview["relation_detail"]["losses"][0]["id"].clone();
                let retained = s.checked_eco_candidate().unwrap().clone();
                unchanged(&mut s, |s| run(s, update::APPLY_UPDATE, json!({"plan_token":preview["plan_token"],"accept_loss":[loss]})));
                let (_, ops) = trace(|| {
                    run(&mut s, update::APPLY_UPDATE, json!({"plan_token":preview["plan_token"],"accept_loss":[loss],"confirm_remaps":[]})).unwrap()
                });
                assert_eq!(ops, [Op::Publish(RelationStage::Outer)]);
                assert!(Arc::ptr_eq(&retained, &s.snapshot().unwrap()));
            } else {
                let err = unchanged(&mut s, |s| run(s, command, args.clone()));
                assert_eq!(err.details()["reason"], "would_lose");
                let observer: Arc<Observe> = Arc::default();
                s.observe_edits(Some(observer.clone()));
                let (p, ops) = trace(|| reviewed(&mut s, command, args));
                assert_stage(&ops, usize::from(command != crate::sheets::DELETE_SHEET), 1, 0);
                assert!(observer.0.lock().unwrap().is_empty());
                let (response, ops) = trace(|| run(&mut s, APPLY, decision(&p)).unwrap());
                assert_eq!(ops, [Op::Publish(RelationStage::Outer)]);
                assert_eq!(observer.0.lock().unwrap().len(), 1);
                assert_eq!(response.get("clipboard").is_some(), command == crate::clipboard::CUT);
            }
            assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "lost");
        }
    }
}

/// An ECO splitting accepted memberships marks only the affected physical island. The same
/// logical change is valid with disconnected lands; its geometry and reference do not move.
#[test]
fn a_net_eco_local_split_short_and_disconnected_control() {
    for joined in [false, true] {
        let mut s = board::track::tests::routed_fixture();
        let project = s.project().unwrap();
        let component = project.symbols[2].component;
        let b = project.board.footprints().iter().position(|f| f.component == component).unwrap();
        let a = (0..3).find(|i| *i != b).unwrap();
        let center = |i: usize| {
            let f = &project.board.footprints()[i];
            f.pad_position(crate::schematic::PinNumber::new("2").unwrap(), &project.board).unwrap()
        };
        let (a_at, b_at) = (center(a), center(b));
        let symbol = project.symbols[2].id();
        let terminal = project.symbols[2].terminals()[0];
        let at = project.terminal_position(terminal).unwrap();
        let wire = project.wires.iter().find(|w| w.endpoints().contains(&crate::schematic::WireEndpoint::Terminal(terminal))).unwrap();
        let wire_id = wire.id();
        if joined {
            let front = board::track::tests::copper_layers(&s)[0];
            let y = a_at.y_nm.max(b_at.y_nm) + 2_000_000;
            board::track::tests::route(&mut s, front, &[a_at, Point { x_nm: a_at.x_nm, y_nm: y }, Point { x_nm: b_at.x_nm, y_nm: y }, b_at]).unwrap();
        }
        let first = pick(&mut s, a, "pad.center", Some("2"));
        add(&mut s, "horizontal", origin(), first);
        run(&mut s, crate::DELETE_WIRE, json!({"wire":wire_id})).unwrap();
        run(&mut s, crate::net_labels::ADD, json!({"name":"SEPARATE","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm})).unwrap();
        assert_eq!(s.project().unwrap().symbols[2].id(), symbol);
        let before = s.snapshot().unwrap();
        if joined {
            let err = unchanged(&mut s, |s| run(s, update::PREVIEW_UPDATE, json!({})));
            assert_eq!(err.details()["reason"], "affected_short");
        } else {
            let p = run(&mut s, update::PREVIEW_UPDATE, json!({})).unwrap()["board_update_preview"].clone();
            run(&mut s, update::APPLY_UPDATE, json!({"plan_token":p["plan_token"]})).unwrap();
            assert_eq!(transaction::certify(s.snapshot().unwrap()).unwrap(), p["candidate_digest"].as_str().unwrap());
        }
        let after = s.project().unwrap();
        assert_eq!(before.board.footprints(), after.board.footprints());
        assert_eq!(before.board.tracks, after.board.tracks);
        assert_eq!(before.board.vias, after.board.vias);
    }
}

/// Check that existing contracts differ from the retained base only in the compatibility
/// cases below, including optional net-class clearances. For `pcb.add_tracks`, allow the
/// `segment_widths_nm` guard and the optional `remove_loops`, `remove_vias` and `dry_run`
/// booleans, but no other parameter drift.
/// The fixture starts at the `076617f63e8d` pre-relations snapshot and includes the API version 2
/// update and `annotate.preview.options`. The zone layer selectors (#1062) raise the version to 3.
#[test]
fn a_eco_compat_exact_base_command_contracts() {
    use sha2::{Digest, Sha256};
    let frozen = include_bytes!("base-command-contracts.json");
    assert_eq!(format!("{:x}", Sha256::digest(frozen)), "eb8b26560c267d3c5222ed95972591961326061b0836bac70dc807ee39a9b8a4");
    let base: Value = serde_json::from_slice(frozen).unwrap();
    let current: Value = serde_json::from_str(include_str!("../../../../../docs/schemas/command-contracts.json")).unwrap();
    let described: Vec<_> = crate::CATALOG.iter().map(crate::Command::to_json).collect();
    crate::command_api::check_snapshot(&current, "commands", &described, crate::command_api::COMMAND_API_VERSION).unwrap();
    let arms = current["commands"][PREVIEW]["params"]["properties"]["intent"]["oneOf"].as_array().unwrap();
    let mut seen = std::collections::BTreeSet::new();
    assert_eq!(arms.len(), 19);
    for arm in arms {
        let id = arm["properties"]["command"]["const"].as_str().unwrap();
        assert!(seen.insert(id));
        let mut native = current["commands"][id]["params"].clone();
        native["properties"].as_object_mut().unwrap().remove("expected_revision");
        native["properties"].as_object_mut().unwrap().remove("dry_run");
        native["required"].as_array_mut().unwrap().retain(|p| p != "expected_revision");
        assert_eq!(arm["properties"]["params"], native, "nested native contract drift: {id}");
    }
    let changes = crate::command_api::compare_snapshots(&base, &current).unwrap();
    assert!(!changes.is_empty());
    // The zone layer selectors (#1062) raised the API version from the retained base's 2, and
    // the check command's exclusive-selection oneOf raised it again to 4. Removal confirmation raises it to 5.
    assert_eq!((base["command_api_version"].as_u64(), current["command_api_version"].as_u64()), (Some(2), Some(5)));
    // Assembly is absent from the frozen base. Check both current output contracts directly.
    let assembly = &current["commands"][crate::EXPORT_ASSEMBLY]["params"]["properties"];
    let fabrication = &current["commands"][board::fabrication::EXPORT_FABRICATION]["params"]["properties"];
    let mut single_board = fabrication["configuration"].clone();
    let fields = single_board["oneOf"][1]["properties"].as_object_mut().unwrap();
    assert_eq!(fields.remove("panel"), Some(board::panel::schema()));
    assert_eq!(assembly["configuration"], single_board);
    for (name, prior) in base["commands"].as_object().unwrap() {
        let mut now = current["commands"][name].clone();
        without_graphics(&mut now);
        if name.as_str() == crate::ADD_TRACKS {
            let params = now["params"].as_object_mut().unwrap();
            assert!(params["properties"].as_object_mut().unwrap().remove("segment_widths_nm").is_some());
            assert!(params.remove("if").is_some());
            assert!(params.remove("then").is_some());
        }
        // Continue a publisher-note review (#312); the original preview parameters remain unchanged.
        if name.as_str() == crate::library::sources::PREVIEW_ADOPTION {
            let params = now["params"].as_object_mut().unwrap();
            assert_eq!(params.remove("dependentRequired"), Some(json!({"note_offset": ["preview"], "preview": ["note_offset"]})));
            let props = params["properties"].as_object_mut().unwrap();
            assert_eq!(props.remove("note_offset"), Some(json!({"type":"integer","minimum":0,"maximum":u32::MAX})));
            assert_eq!(props.remove("preview"), Some(json!({"type":"string","pattern":"^[0-9a-f]{64}$"})));
        }
        let props = now["params"]["properties"].as_object_mut().unwrap();
        if matches!(
            name.as_str(),
            board::identity::CREATE_BOARD | crate::INITIALIZE_BOARD_SETUP | crate::PREVIEW_BOARD_SETUP | crate::SET_BOARD_SETUP
        ) {
            let strata = props["setup"]["properties"]["stackup"]["properties"]["strata"]["items"]["oneOf"].as_array_mut().unwrap();
            let metal_base = strata.pop().unwrap();
            let thermal_dielectric = strata.pop().unwrap();
            assert_eq!(thermal_dielectric["properties"]["kind"]["const"], "thermal_dielectric");
            assert_eq!(metal_base["properties"]["kind"]["const"], "metal_base");
            if name == crate::INITIALIZE_BOARD_SETUP {
                let copper_layers = &props["copper_layers"];
                assert_eq!(
                    *copper_layers,
                    json!({"oneOf": [{"type": "integer", "const": 1}, {"type": "integer", "minimum": 2, "maximum": 64, "multipleOf": 2}]})
                );
                let allows = |n: i64| {
                    copper_layers["oneOf"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|arm| {
                            arm.get("const").and_then(Value::as_i64).is_none_or(|c| n == c)
                                && arm.get("minimum").and_then(Value::as_i64).is_none_or(|m| n >= m)
                                && arm.get("maximum").and_then(Value::as_i64).is_none_or(|m| n <= m)
                                && arm.get("multipleOf").and_then(Value::as_i64).is_none_or(|m| n % m == 0)
                        })
                        .count()
                        == 1
                };
                assert!(allows(1) && allows(2) && allows(4) && allows(64));
                assert!(!allows(0) && !allows(3) && !allows(5) && !allows(63) && !allows(65));
                props.insert("copper_layers".into(), copper_layers["oneOf"][1].clone());
            }
        }
        // Optional choices for pins that land on other pins or on another net (#967).
        if let Some(connect_pins) = props.remove("connect_pins") {
            assert_eq!(connect_pins, json!({"type": "boolean", "default": true}), "{name}");
            assert_eq!(props.remove("join_nets"), Some(json!({"type": "boolean"})), "{name}");
        }
        match name.as_str() {
            crate::nets::intent::SET => {
                let fields = props["intent"]["properties"].as_object_mut().unwrap();
                for (field, unit) in [("maximum_continuous_current", "A"), ("allowed_temperature_rise", "K")] {
                    let mut quantity = fields["working_voltage"]["oneOf"][0]["properties"]["magnitude"].clone();
                    quantity["properties"]["unit"]["const"] = json!(unit);
                    assert_eq!(fields.remove(field), Some(json!({"oneOf":[quantity,{"type":"null"}]})));
                }
            }
            // Final pose is optional for single assigned placement (#841).
            crate::PLACE_ASSIGNED_FOOTPRINT => {
                assert_eq!(props.remove("rotation"), Some(json!({"type":"integer","minimum":0,"maximum":359})));
                assert_eq!(props.remove("side"), Some(json!({"type":"string","enum":["front","back"]})));
            }

            // Composed pin-number column list and optional separator (#916).
            crate::library::sources::PREVIEW_PIN_TABLE => {
                // Optional captured symbol for the pin-table re-import difference preview.
                assert_eq!(props.remove("item"), Some(json!({"type": "object"})), "{name}");
                let mapping = props["mapping"]["properties"].as_object_mut().unwrap();
                assert_eq!(mapping.remove("number_separator"), Some(json!({"type": "string", "maxLength": 8})));
                let col = json!({"type": "integer", "minimum": 0, "maximum": 63});
                assert_eq!(
                    mapping.insert("number".into(), col.clone()),
                    Some(json!({"oneOf": [col.clone(), {"type": "array", "minItems": 1, "maxItems": 8, "items": col}]}))
                );
            }
            crate::library::check::CHECK => {
                // The optional mixed-contact warning (#968) adds one severity override. Only the
                // new rules are removed, so any other change to the check's contract still shows as drift.
                let severity = props["severity"]["properties"].as_object_mut().unwrap();
                assert!(severity.remove("symbol.contact.mixed").is_some());
                // The optional missing-courtyard warning adds one more override the same way.
                assert!(severity.remove("footprint.courtyard.missing").is_some());
                for rule in [
                    "pad.annular_ring.plated",
                    "hole.annular_ring.non_plated",
                    "pad.paste.area_ratio",
                    "footprint.courtyard.enclosure",
                    "footprint.pin1.missing",
                    "pad.silkscreen.overlap",
                    "paste.pad.coverage",
                ] {
                    assert!(severity.remove(rule).is_some(), "missing optional rule {rule}");
                }
                assert!(props.remove("paste").is_some());
            }
            update::PREVIEW_UPDATE => {
                assert_eq!(props.remove("relink_by_designator"), Some(json!({"type": "boolean"})));
                assert!(props.remove("remap_choices").is_some());
                assert!(props.remove("exclude_changes").is_some());
            }
            update::APPLY_UPDATE => {
                assert!(props.remove("confirm_removals").is_some());
                assert!(props.remove("accept_loss").is_some());
                assert!(props.remove("confirm_remaps").is_some());
                assert!(props.remove("exclude_changes").is_some());
            }
            crate::netlist::COMPARE_NETLIST => {
                assert!(props.remove("inputs").is_some());
                assert!(props.remove("pin_map").is_some());
                assert!(props.remove("report").is_some());
                let params = now["params"].as_object_mut().unwrap();
                assert_eq!(params.remove("oneOf"), Some(json!([{"required":["netlist"]}, {"required":["inputs"]}])));
                assert_eq!(params.remove("if"), Some(json!({"required":["pin_map"]})));
                assert_eq!(params.remove("then"), Some(json!({"properties":{"inputs":{"maxItems":2},"report":{"const":"summary"}}})));
                assert_eq!(now["params"]["required"], json!([]));
                now["params"]["required"] = json!(["netlist"]);
            }
            board::track::ADD_TRACKS => {
                for flag in ["remove_loops", "remove_vias", "dry_run", "round_joints"] {
                    assert_eq!(props.remove(flag), Some(json!({"type": "boolean"})), "{flag}");
                }
                // The optional corner radius of a new route (#910).
                assert_eq!(props.remove("corner_radius_nm"), Some(json!({"type": "integer", "minimum": 1, "maximum": 100_000_000})));
            }
            board::route::PLAN_ROUTE => {
                assert_eq!(props.remove("replacements"), Some(board::track::replacements::schema()));
                assert_eq!(props.remove("via_moves"), Some(board::track::replacements::via_moves_schema()));
                // Optional recorded pointer samples for trace-mode routing; shares the `previous`
                // path schema, and omission keeps ordinary walkaround/shove planning.
                assert_eq!(props.remove("trace"), props.get("previous").cloned(), "{name}");
            }
            board::clipboard::COPY | board::clipboard::CUT | board::clipboard::DELETE | board::movement::MOVE_ITEMS => {
                assert!(props["items"]["properties"].as_object_mut().unwrap().remove("arcs").is_some());
            }
            crate::board::transform::ALIGN_FOOTPRINTS => {
                assert!(props.remove("dry_run").is_some());
            }
            crate::SET_FOOTPRINT_TRANSFORM => {
                assert!(props.remove("dry_run").is_some());
                // Optional move without dragging tracks (#898).
                assert_eq!(props.remove("drag_tracks"), Some(json!({"type": "boolean"})));
            }
            // The placement catalog now includes both larger bundled chip capacitors.
            crate::PLACE_FOOTPRINT => {
                let definitions = props["definition"]["enum"].as_array_mut().unwrap();
                assert_eq!(definitions.pop(), Some(json!("capacitor-1206")));
                assert_eq!(definitions.pop(), Some(json!("capacitor-0805")));
            }
            // Optional report filters, paging (#276), drill-spacing (#906), solder mask sliver
            // (#1217), per-hole-kind drill range, and fabrication profile (#1282) inputs; every
            // other check field is unchanged.
            crate::board::drc::CHECK_DESIGN => {
                assert_eq!(props.remove("severities"), Some(json!({"type":"array","items":{"type":"string","enum":["error","warning"]}})));
                assert_eq!(props.remove("kinds"), Some(json!({"type":"array","items":{"type":"string","enum":board::drc::FINDING_KINDS}})));
                assert_eq!(props.remove("nets"), Some(json!({"type":"array","items":board::drc::net_schema()})));
                let profile = crate::board::drc::capability::profile_schema();
                assert_eq!(props.remove("fabrication_profile"), Some(crate::command_api::contract_of(&profile)));
                for field in ["offset", "after", "limit", "fingerprint", "hole_to_hole_nm", "hole_to_copper_nm", "min_mask_sliver_nm"] {
                    assert!(props.remove(field).is_some(), "{field}");
                }
                // Each request-local drill and slot limit has the saved limit's bounds.
                let saved = &current["commands"][crate::board::rules::SET_RULES]["params"]["properties"];
                for field in board::rules::HOLE_DRILL_LIMIT_FIELDS {
                    assert_eq!(props.remove(*field).as_ref(), Some(&saved[*field]), "{field}");
                }
            }
            crate::board::rules::SET_RULES => {
                assert!(props.remove("hole_spacing").is_some());
                assert!(props.remove("solder_mask").is_some());
                assert!(props.remove("parallel_runs").is_some());
                for field in board::rules::HOLE_DRILL_LIMIT_FIELDS {
                    let limit = props.remove(*field).unwrap();
                    let nested = props["rules"]["oneOf"][1]["properties"].as_object_mut().unwrap();
                    assert_eq!(nested.remove(*field), Some(limit), "{field}");
                }
            }
            board::fabrication::EXPORT_FABRICATION => {
                assert!(props.remove("variant").is_some());
                // Optional paste without the parts a build leaves off (#84).
                assert_eq!(props.remove("skip_unfitted_paste"), Some(json!({"type": "boolean"})));
                assert!(props.remove("recipe").is_some());
                // The optional archive reply (#1726).
                assert_eq!(props.remove("format"), Some(json!({"type": "string", "enum": ["zip"]})));
                // The optional bare-board test netlist (#1425) adds one switch to the export settings.
                let configuration = props["configuration"]["oneOf"][1]["properties"].as_object_mut().unwrap();
                assert_eq!(configuration.remove("placement_columns"), Some(board::assembly::placement_columns_schema()));
                assert_eq!(configuration.remove("test_netlist"), Some(json!({"type": "boolean"})));
                assert_eq!(configuration.remove("panel"), Some(board::panel::schema()));
                let params = now["params"].as_object_mut().unwrap();
                assert_eq!(params.remove("if"), Some(json!({"required": ["recipe"]})));
                assert_eq!(params.remove("then"), Some(json!({"properties": {"configuration": {"type": "null"}}})));
                assert_eq!(
                    params.remove("allOf"),
                    Some(json!([{
                        "if": {"properties": {"neutral_net_names": {"const": true}}, "required": ["neutral_net_names"]},
                        "then": {"properties": {"recipe": false}}
                    }]))
                );
                assert!(params["properties"].as_object_mut().unwrap().remove("neutral_net_names").is_some());
            }
            // The saved export settings take the same optional test netlist switch (#1425).
            crate::SET_OUTPUT_RECIPE => {
                let content = props["content"]["oneOf"][1]["properties"].as_object_mut().unwrap();
                assert_eq!(content.remove("placement_columns"), Some(board::assembly::placement_columns_schema()));
                assert_eq!(content.remove("test_netlist"), Some(json!({"type": "boolean"})));
                assert_eq!(content.remove("panel"), Some(board::panel::schema()));
            }
            // Optional solder mask entries added to the shared stackup schema (#907) and optional
            // silkscreen text_readability added to the shared silkscreen schema (#1274). Reference
            // intent ships as optional ECO inputs on the two setup commands.
            board::identity::CREATE_BOARD | crate::INITIALIZE_BOARD_SETUP => {
                let stackup = props["setup"]["properties"]["stackup"]["properties"].as_object_mut().unwrap();
                assert!(stackup.remove("front_solder_mask").is_some());
                assert!(stackup.remove("back_solder_mask").is_some());
                let silkscreen = props["silkscreen"]["properties"].as_object_mut().unwrap();
                assert_eq!(
                    silkscreen.remove("text_readability"),
                    Some(json!({"type": "string", "enum": ["off", "bottom_or_right", "bottom_or_left"], "default": "off"})),
                    "{name}"
                );
            }
            crate::PREVIEW_BOARD_SETUP | crate::SET_BOARD_SETUP => {
                assert!(props.remove("reference_intent").is_some());
                assert!(props.remove("review_reference_bindings").is_some());
                let stackup = props["setup"]["properties"]["stackup"]["properties"].as_object_mut().unwrap();
                assert!(stackup.remove("front_solder_mask").is_some());
                assert!(stackup.remove("back_solder_mask").is_some());
                let silkscreen = props["silkscreen"]["properties"].as_object_mut().unwrap();
                assert_eq!(
                    silkscreen.remove("text_readability"),
                    Some(json!({"type": "string", "enum": ["off", "bottom_or_right", "bottom_or_left"], "default": "off"})),
                    "{name}"
                );
            }
            crate::SET_SILKSCREEN => {
                let settings = props["settings"]["properties"].as_object_mut().unwrap();
                assert_eq!(
                    settings.remove("text_readability"),
                    Some(json!({"type": "string", "enum": ["off", "bottom_or_right", "bottom_or_left"], "default": "off"})),
                    "{name}"
                );
            }
            board::arc::SET_ARCS => {
                // Inspection-only arc fields are accepted and ignored on replacement (#925). The
                // list is spelled out so a new field in the implementation still shows as drift,
                // and each must stay unconstrained so a copied row (`net_id: null`) is accepted.
                let item = props["arcs"]["items"]["properties"].as_object_mut().unwrap();
                for field in ["net", "net_id", "net_status", "connected_to_pad", "geometry_error"] {
                    assert_eq!(item.remove(field), Some(json!({})), "{field}");
                }
            }
            board::track::RESHAPE_TRACKS => {
                assert!(props.remove("remove_loops").is_some());
                assert!(props.remove("remove_vias").is_some());
            }
            crate::ADD_DRAWING | crate::SET_DRAWING => {
                assert!(props.remove("arcs").is_some());
                // An optional printed code (#1382); omission keeps the other drawing kinds.
                assert!(props.remove("code").is_some());
            }
            // Optional multi-unit placement (#917): which units, columns and the gap between them.
            crate::part_instances::PLACE_PART => {
                for field in ["units", "columns", "spacing_nm"] {
                    assert!(props.remove(field).is_some(), "{field}");
                }
            }
            crate::no_connect::SET => {
                // Bulk marking (#918): optional `targets` lists the frozen `target` objects, and
                // `target` is optional because either form may be sent; a top-level `oneOf`
                // requires exactly one of them. Nothing else changes.
                let targets = props.remove("targets").expect("targets");
                let items = json!({"oneOf": prior["params"]["properties"]["target"]["oneOf"]});
                assert_eq!(targets, json!({"type":"array","minItems":1,"maxItems":4096,"items":items}));
                let exclusive = now["params"].as_object_mut().unwrap().remove("oneOf");
                assert_eq!(exclusive, Some(json!([{"required":["target"]},{"required":["targets"]}])));
                let required = now["params"]["required"].as_array_mut().unwrap();
                assert!(!required.contains(&json!("target")));
                required.insert(1, json!("target"));
            }
            // Optional keep-wires choice on schematic Delete (#1215); omission keeps the cleanup.
            crate::DELETE_ITEMS | crate::DELETE_SYMBOL => {
                assert_eq!(props.remove("keep_wires"), Some(json!({"type": "boolean", "default": false})), "{name}");
            }
            // Schematic moves reporting net changes (#963): optional `dry_run`, and every list of
            // the moved `items` optional.
            crate::MOVE_ITEMS | crate::MIRROR_ITEMS | crate::MOVE_SYMBOL | crate::ROTATE_SYMBOL | crate::MIRROR_SYMBOL => {
                assert_eq!(props.remove("dry_run"), Some(json!({"type": "boolean"})), "{name}");
                // Optional turn direction (#2131); omission keeps the counterclockwise turn.
                if name == crate::ROTATE_SYMBOL {
                    assert_eq!(props.remove("clockwise"), Some(json!({"type": "boolean"})), "{name}");
                }
                if let Some(items) = props.get_mut("items") {
                    let items = items.as_object_mut().unwrap();
                    assert_eq!(items.insert("required".into(), json!(["symbols", "wires"])), None, "{name}");
                }
            }
            // Optional global label shape (#876): one of five strings, or null to clear it.
            crate::net_labels::ADD | crate::net_labels::SET => {
                let shape = json!({"enum": ["input", "output", "bidirectional", "tri_state", "passive", null]});
                assert_eq!(props.remove("shape"), Some(shape), "{name}");
            }
            // Optional part-instance scope and duplicate-repair mode (#45): nothing else changes.
            crate::annotation::PREVIEW => {
                let parts = json!({"type":"array","minItems":1,"maxItems":4096,"uniqueItems":true,"items":{"type":"string","pattern":"^component-[1-9][0-9]*$"}});
                assert_eq!(props.remove("part_instances"), Some(parts), "{name}");
                let options = props["options"]["properties"].as_object_mut().unwrap();
                assert_eq!(options.remove("reset_duplicates"), Some(json!({"type":"boolean","default":false})), "{name}");
            }
            // Independent Simulation source settings are optional (#1265). Compare every
            // pre-existing field and the original required list below.
            crate::SET_SYMBOL_FIELDS => {
                assert_eq!(props.remove("simulation_source"), Some(crate::schematic::source::schema()));
            }
            // Optional chart selection (#305); the original inputs and required list stay intact.
            board::power::TRACK_CAPACITY => {
                assert_eq!(props.remove("method"), Some(board::power::chart::schema()), "{name}");
            }
            // Optional zone connection settings of a net class (#304) and per-hole-kind plated
            // drill/slot rules.
            crate::net_classes::CREATE | crate::net_classes::UPDATE => {
                assert!(props.remove("clearance_to").is_some());
                let length = json!({"type": "integer", "minimum": 10_000, "maximum": 10_000_000});
                let thermal = json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "connection": {"enum": ["thermal", "solid", "none"]},
                        "thermal_gap_nm": length.clone(),
                        "spoke_width_nm": length,
                    },
                });
                assert_eq!(props.remove("thermal"), Some(thermal), "{name}");
                let rules = props["rules"]["properties"].as_object_mut().unwrap();
                for field in ["min_plated_drill_nm", "max_plated_drill_nm", "min_plated_slot_width_nm", "max_plated_slot_width_nm"] {
                    assert!(rules.remove(field).is_some(), "{name}:{field}");
                }
            }
            // Optional removal reference preview and part-group rebind; nothing else changes.
            crate::net_classes::REMOVE => {
                assert_eq!(props.remove("dry_run"), Some(json!({"type": "boolean"})), "{name}");
            }
            crate::part_groups::REMOVE => {
                assert_eq!(props.remove("dry_run"), Some(json!({"type": "boolean"})), "{name}");
                assert_eq!(props.remove("rebind"), Some(json!({"type": "string", "format": "uuid"})), "{name}");
            }
            // Optional dry run of a single class or group assignment; nothing else changes.
            crate::nets::SET_CLASSES | crate::part_groups::SET_GROUPS => {
                assert_eq!(props.remove("dry_run"), Some(json!({"type": "boolean"})), "{name}");
            }
            // Optional percent text for the standard tolerance requirement (#889).
            crate::part_instances::SET_FIELDS => {
                let row = props["edits"]["items"]["properties"].as_object_mut().unwrap();
                assert_eq!(row.remove("tolerance"), Some(json!({"type": "string", "maxLength": 2048})));
                // Optional ranked alternate parts (#1377).
                assert_eq!(row.remove("alternates"), Some(crate::part_instances::alternates::schema()));
                // Optional attached BOM-only parts (#1272).
                assert_eq!(row.remove("bom_parts"), Some(crate::part_instances::bom_parts::schema()));
            }
            // Optional copper layer list of a zone on several layers (#1062). Creation takes
            // exactly one of `layer` or `layers`, so `layer` is no longer required there; editing
            // takes at most one. These selectors are the command API version 3 break; nothing
            // else changed. The shared zone options also add the optional minimum width (#855) and
            // unconnected-island area limit (#1108).
            board::zones::ADD_ZONE | board::zones::SET_ZONE => {
                let options = props["options"]["properties"].as_object_mut().unwrap();
                assert!(options.remove("min_width_nm").is_some());
                // An optional hatch (#1378); omission keeps the fill solid.
                assert!(options.remove("hatch").is_some());
                let limit = json!({"type": "integer", "minimum": 0, "maximum": board::zones::MAX_ISLAND_AREA_NM2});
                assert_eq!(options.remove("min_unconnected_island_area_nm2"), Some(limit), "{name}");
                let layers = json!({"type":"array","minItems":1,"maxItems":64,"uniqueItems":true,"items":crate::non_nil_uuid_schema()});
                assert_eq!(props.remove("layers"), Some(layers), "{name}");
                if name == board::zones::SET_ZONE {
                    assert_eq!(props.remove("outline_tie"), Some(board::zones::outline_tie_schema()), "{name}");
                }
                let params = now["params"].as_object_mut().unwrap();
                if name == board::zones::ADD_ZONE {
                    assert_eq!(params.remove("oneOf"), Some(json!([{"required":["layer"]}, {"required":["layers"]}])));
                    let required = params["required"].as_array_mut().unwrap();
                    assert_eq!(*required, [json!("expected_revision"), json!("points")]);
                    *required = vec![json!("expected_revision"), json!("layer"), json!("points")];
                } else {
                    assert_eq!(params.remove("not"), Some(json!({"required":["layer","layers"]})));
                }
            }
            // Optional copper layers of a blind or buried via (#254); omission keeps a through via.
            crate::ADD_VIA | crate::ADD_VIA_ARRAY => {
                assert_eq!(props.remove("span"), Some(board::via_span::schema(false)), "{name}");
            }
            // Sheet pins that land on another net ask first, as part pins do (#1903).
            crate::hierarchy::MOVE_SHEET | crate::hierarchy::RESIZE_SHEET => {
                assert_eq!(props.remove("join_nets"), Some(json!({"type": "boolean"})), "{name}");
            }
            // Optional label facing (#2066); omission keeps the direction's default facing.
            crate::hierarchy::ADD_LABEL | crate::hierarchy::EDIT_LABEL => {
                // Optional route cleanup when an edit moves the label (#2123).
                if name.as_str() == crate::hierarchy::EDIT_LABEL {
                    assert_eq!(props.remove("auto_heal"), Some(json!({"type": "boolean", "default": true})));
                }
                assert_eq!(props.remove("orientation"), Some(json!({"type":"string", "enum":["right", "down", "left", "up"]})), "{name}");
            }
            // Optional DC trial supply (#1270) has the same quantity schema as the drop limit.
            board::power::VOLTAGE_DROP => {
                assert_eq!(props.remove("source_voltage"), Some(props["max_drop"].clone()));
            }
            _ => {}
        }
        assert_eq!(prior, &now, "native command contract drift: {name}");
    }
}

/// Drop the optional `graphics` (#46), `buses` and `bus_entries` (#1901), `sheets` (#2113) and
/// `hierarchical_labels` and `sheet_pins` (#2123) lists from every schematic selection schema in
/// a contract, so selecting drawings, buses, sheet symbols, hierarchical labels and sheet pins
/// shows as no drift
/// while any other selection change still does.
fn without_graphics(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(selection) = map.get_mut("items").and_then(|items| items.get_mut("properties")).and_then(Value::as_object_mut)
                && selection.contains_key("symbols")
                && selection.contains_key("wires")
            {
                selection.remove("graphics");
                // Optional bus and bus entry lists of the shared selection (#1901).
                selection.remove("buses");
                selection.remove("bus_entries");
                // Optional sheet symbol list of the shared selection (#2113).
                selection.remove("sheets");
                // Optional hierarchical label and sheet pin lists of the shared selection (#2123).
                selection.remove("hierarchical_labels");
                selection.remove("sheet_pins");
            }
            map.values_mut().for_each(without_graphics);
        }
        Value::Array(values) => values.iter_mut().for_each(without_graphics),
        _ => {}
    }
}

/// Assert at native stage boundaries, independently of the resulting envelope.
pub(crate) fn assert_stage(ops: &[Op], raw: usize, outer: usize, live_publish: usize) {
    let count = |op| ops.iter().filter(|v| **v == op).count();
    assert_eq!(count(Op::Prepare(RelationStage::Raw)), raw, "{ops:?}");
    assert_eq!(count(Op::Publish(RelationStage::Raw)), raw, "{ops:?}");
    assert_eq!(count(Op::Prepare(RelationStage::Outer)), outer, "{ops:?}");
    assert_eq!(count(Op::VerifyReferences), outer, "{ops:?}");
    assert_eq!(count(Op::Publish(RelationStage::Outer)), live_publish, "{ops:?}");
}

/// Guard every authorized nested native staging location; none is a client-facing input.
#[test]
fn a_nest_raw_sites_are_explicit_and_unadvertised() {
    let sources = [
        include_str!("../clipboard.rs"),
        include_str!("../../part_instances/commands.rs"),
        include_str!("../../part_instances/fields.rs"),
        include_str!("../../sheets.rs"),
        include_str!("../../persistence/power_migration.rs"),
        include_str!("../../lib.rs"),
    ];
    for (source, expected) in sources.into_iter().zip([1, 2, 1, 1, 1, 0]) {
        assert_eq!(source.matches("RelationStage::Raw").count(), expected);
    }
    let mut s = fixture(false);
    run(&mut s, "edit.undo", json!({})).unwrap();
    assert!(!s.undo.is_empty() && !s.redo.is_empty());
    let fp = s.project().unwrap().board.footprints()[0].id;
    let params = json!({"items":{"footprints":[format!("footprint-{fp}")]}});
    let command = board::clipboard::CUT;
    let mut request = json!({"intent":{"command":command,"params":params}});
    let control = run(&mut s, PREVIEW, request.clone()).unwrap();
    request["intent"]["params"]["relation_stage"] = json!("Raw");
    let error = unchanged(&mut s, |s| run(s, PREVIEW, request));
    assert!(matches!(&error, CommandError::InvalidParams(message) if message == "`pcb.cut` has no parameter `relation_stage`"), "{error:?}");
    run(&mut s, CANCEL, json!({"token":control["relation_preview"]["token"]})).unwrap();
}

/// Bulk footprint rows stage privately, then validate the related board once and publish at most once.
#[test]
fn part_set_fields_stages_footprints_before_one_outer_preparation() {
    let mut s = fixture(false);
    let reference = pick(&mut s, 0, "pad.center", Some("1"));
    add(&mut s, "horizontal", origin(), reference);

    let d = board::definition::basic_components("resistor-0402").unwrap();
    let mut edits = Vec::new();
    for x in [30_480_000, 40_640_000] {
        run(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0})).unwrap();
        let id = s.project().unwrap().components.keys().next_back().unwrap();
        edits.push(json!({"component":format!("component-{id}"),"footprint":{
            "library":d.library,"definition":d.id,"definition_revision":d.revision,"mapping":{"1":"1","2":"2"}
        }}));
    }
    let before = s.snapshot().unwrap();
    let saved = bytes(&s);
    let (revision, undo, redo) = (s.revision(), s.undo.len(), s.redo.len());
    let (preview, ops) = trace(|| run(&mut s, "part.set_fields", json!({"edits":edits,"dry_run":true})));
    assert_stage(&ops, 2, 1, 0);
    let preview = preview.unwrap();
    let changes = preview["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2);
    for (change, edit) in changes.iter().zip(&edits) {
        assert_eq!((&change["component"], &change["new"]), (&edit["component"], &edit["footprint"]));
        assert_eq!(change["field"], "footprint");
        assert!(change["old"].is_null());
    }
    assert_eq!(preview["revision"], json!(revision));
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (revision, undo, redo));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(bytes(&s), saved);

    let (committed, ops) = trace(|| run(&mut s, "part.set_fields", json!({"edits":edits,"dry_run":false})));
    assert_stage(&ops, 2, 1, 1);
    let committed = committed.unwrap();
    assert_eq!(committed["changes"], preview["changes"]);
    assert_eq!(committed["revision"], json!(s.revision()));
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (revision + 1, undo + 1, 0));
    let after = s.snapshot().unwrap();
    assert_eq!(after.package_assignments().len(), before.package_assignments().len() + 2);
    assert_eq!(after.board.relations, before.board.relations);
    run(&mut s, "edit.undo", json!({})).unwrap();
    crate::assert_same_content(&before, &s.snapshot().unwrap());
}

/// A required board is rejected on omission even when the sole board is unambiguous.
/// An optional board still defaults to the same canonical intent as an explicit address.
#[test]
fn a_preview_requires_declared_board_before_defaulting() -> Result<(), CommandError> {
    let mut s = fixture(false);
    let project = s.open_project()?;
    let board = project.resolve_board(None)?.board;
    let footprints = json!([format!("footprint-{}", project.board.footprints()[0].id)]);
    let origin = json!({"kind":"point","x_nm":100,"y_nm":200});
    let error = unchanged(&mut s, |s| run(s, PREVIEW, json!({"intent":{"command":crate::SET_PLACEMENT_ORIGIN,"params":{"origin":origin}}})));
    assert!(matches!(error, CommandError::InvalidParams(message) if message == "`pcb.set_placement_origin` needs `board`"));
    let explicit_origin = reviewed(&mut s, crate::SET_PLACEMENT_ORIGIN, json!({"board":board,"origin":origin}));
    assert_eq!(explicit_origin["board"], json!(board));

    let implicit = reviewed(&mut s, crate::DELETE_FOOTPRINTS, json!({"footprints":footprints}));
    let explicit = reviewed(&mut s, crate::DELETE_FOOTPRINTS, json!({"board":board,"footprints":footprints}));
    assert_eq!(implicit["board"], json!(board));
    assert_eq!(implicit["intent_digest"], explicit["intent_digest"]);
    Ok(())
}

/// F1 validation rejects `Kind::Gap` rows whose saved witness segments are perpendicular,
/// covering both `(vertical, horizontal)` and `(horizontal, vertical)` pairs.
#[test]
fn gap_rejects_perpendicular_saved_witness_segments() {
    let mut s = fixture(false);
    let edge = |s: &mut Session, fp, side| {
        let features = run(s, FEATURES, json!({"fp": format!("footprint-{fp}")})).unwrap();
        features["features"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|item| {
                let r = &item["reference"];
                (r["tag"] == "pad.edge" && r["pad"] == "1" && r["side"] == side).then(|| r.clone())
            })
            .unwrap()
    };
    let fp0 = s.project().unwrap().board.footprints()[0].id;
    let fp1 = s.project().unwrap().board.footprints()[1].id;
    let a = edge(&mut s, fp0, "left");
    let b = edge(&mut s, fp1, "left");
    add(&mut s, "gap", a, b);

    let docs = bytes(&s);
    let path = test_board_path(&docs);
    let board: Value = serde_json::from_slice(&docs[&path]).unwrap();
    assert!(decode_documents(&docs).is_ok());

    let vertical = json!({"kind": "segment", "a": {"x_nm": 0, "y_nm": 0}, "b": {"x_nm": 0, "y_nm": 1_000_000}});
    let horizontal = json!({"kind": "segment", "a": {"x_nm": 0, "y_nm": 0}, "b": {"x_nm": 1_000_000, "y_nm": 0}});
    for witnesses in [json!([&vertical, &horizontal]), json!([&horizontal, &vertical])] {
        let mut changed = board.clone();
        changed["relations"]["relations"][0]["last_resolved"] = witnesses;
        let parsed: Relations = serde_json::from_value(changed["relations"].clone()).unwrap();
        assert_eq!(parsed.validate().unwrap_err(), "invalid board relation identity, picks, datum, label, state or display witness");

        let mut doc = docs.clone();
        doc.insert(path.clone(), serde_json::to_vec(&changed).unwrap());
        assert!(decode_documents(&doc).unwrap_err().contains("invalid board relation identity, picks, datum, label, state or display witness"));
    }
}

/// Parallel `Kind::Gap` saved witnesses remain structurally readable through F1 decoding even
/// after the referenced original footprints/features no longer exist on the board.
#[test]
fn gap_parallel_saved_witness_remains_readable_when_original_features_are_missing() {
    let mut s = fixture(false);
    let edge = |s: &mut Session, fp, side| {
        let features = run(s, FEATURES, json!({"fp": format!("footprint-{fp}")})).unwrap();
        features["features"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|item| {
                let r = &item["reference"];
                (r["tag"] == "pad.edge" && r["pad"] == "1" && r["side"] == side).then(|| r.clone())
            })
            .unwrap()
    };
    let fp0 = s.project().unwrap().board.footprints()[0].id;
    let fp1 = s.project().unwrap().board.footprints()[1].id;
    let a = edge(&mut s, fp0, "left");
    let b = edge(&mut s, fp1, "left");
    add(&mut s, "gap", a, b);

    let preview =
        reviewed(&mut s, board::clipboard::DELETE, json!({"items": {"footprints": [format!("footprint-{fp0}"), format!("footprint-{fp1}")]}}));
    run(&mut s, APPLY, decision(&preview)).unwrap();
    assert!(s.project().unwrap().board.footprints().iter().all(|f| f.id != fp0 && f.id != fp1));

    let docs = bytes(&s);
    let reopened = decode_documents(&docs).unwrap();
    let relations = reopened.board.relations.as_ref().expect("lost gap relation preserved");
    assert_eq!(relations.relations.len(), 1);
    assert_eq!(relations.relations[0].kind, Kind::Gap);
    assert!(matches!(relations.relations[0].state, State::Lost { since_revision } if since_revision > 0));
    assert!(catalog::parallel(relations.relations[0].last_resolved[0], relations.relations[0].last_resolved[1]));

    // Horizontal parallel saved witnesses remain equally readable when original features are absent.
    let path = test_board_path(&docs);
    let mut board: Value = serde_json::from_slice(&docs[&path]).unwrap();
    board["relations"]["relations"][0]["last_resolved"] = json!([
        {"kind": "segment", "a": {"x_nm": 0, "y_nm": 0}, "b": {"x_nm": 1_000_000, "y_nm": 0}},
        {"kind": "segment", "a": {"x_nm": 0, "y_nm": 2_000_000}, "b": {"x_nm": 1_000_000, "y_nm": 2_000_000}}
    ]);
    let mut horizontal_doc = docs.clone();
    horizontal_doc.insert(path, serde_json::to_vec(&board).unwrap());
    let reopened_horizontal = decode_documents(&horizontal_doc).unwrap();
    assert_eq!(reopened_horizontal.board.relations.as_ref().unwrap().relations.len(), 1);
}

/// The canvas projection of each live row, in board nanometres: anchors, value line and value.
fn drawn(s: &Session) -> Vec<(Point, Point, Point, Option<i64>, bool)> {
    let p = s.project().unwrap();
    let view = p.board_view(p.board_target().unwrap()).unwrap();
    view.placement_dimensions().into_iter().map(|d| (d.anchors[1], d.ends[0], d.ends[1], d.value_nm, d.driving)).collect()
}

/// An axis dimension runs along its axis from the first pick to the second pick's foot, an
/// aligned distance and an alignment relation join the picks, only dimensions carry a value,
/// and driving rows are marked. A board without relations draws nothing.
#[test]
fn placement_dimensions_lay_out_live_rows_for_the_canvas() {
    let mut s = fixture(false);
    assert!(drawn(&s).is_empty());
    let f = s.project().unwrap().board.footprints()[2].id;
    run(&mut s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":format!("footprint-{f}"),"x_nm":23_000_000,"y_nm":6_000_000,"rotation":0}))
        .unwrap();
    let (a, b) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 2, "fp.origin", None));
    let horizontal = add(&mut s, "horizontal", a.clone(), b.clone());
    for kind in ["vertical", "aligned"] {
        add(&mut s, kind, a.clone(), b.clone());
    }
    let level = pick(&mut s, 1, "fp.origin", None);
    add(&mut s, "align_h", a.clone(), level);
    run(&mut s, EDIT, json!({"id":horizontal,"edit":{"driving":true}})).unwrap();
    let pt = |x_mm: i64, y_mm: i64| Point { x_nm: x_mm * 1_000_000, y_nm: y_mm * 1_000_000 };
    let (first, second) = (pt(3, 2), pt(23, 6));
    assert_eq!(
        drawn(&s),
        vec![
            (second, first, pt(23, 2), Some(20_000_000), true),
            (second, first, pt(3, 6), Some(4_000_000), false),
            (second, first, second, Some(20_396_078), false),
            (pt(13, 2), first, pt(13, 2), None, false),
        ]
    );
}

/// A disposable pose moves the picks of one footprint before they are measured, as while the
/// canvas drags it. The project is not changed, and an unknown footprint measures as committed.
#[test]
fn placement_dimensions_follow_a_posed_footprint() {
    let mut s = fixture(false);
    let f = s.project().unwrap().board.footprints()[2].id;
    run(&mut s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":format!("footprint-{f}"),"x_nm":23_000_000,"y_nm":6_000_000,"rotation":0}))
        .unwrap();
    let (a, b) = (pick(&mut s, 0, "fp.origin", None), pick(&mut s, 2, "fp.origin", None));
    add(&mut s, "horizontal", a, b);
    let committed = drawn(&s);
    let pt = |x_mm: i64, y_mm: i64| Point { x_nm: x_mm * 1_000_000, y_nm: y_mm * 1_000_000 };
    let shift = |point: Point| Point { x_nm: point.x_nm + 10_000_000, ..point };
    let posed = |footprint: &str| {
        let p = s.project().unwrap();
        let view = p.board_view(p.board_target().unwrap()).unwrap();
        view.placement_dimensions_posed(footprint, &shift)
            .into_iter()
            .map(|d| (d.anchors[1], d.ends[0], d.ends[1], d.value_nm, d.driving))
            .collect::<Vec<_>>()
    };
    assert_eq!(posed(&format!("footprint-{f}")), vec![(pt(33, 6), pt(3, 2), pt(33, 2), Some(30_000_000), false)]);
    assert_eq!(posed("footprint-999999"), committed);
    assert_eq!(drawn(&s), committed);
}

/// A pair the first version cannot measure is refused, with nothing changed and the same
/// `lost_reference` reason, in words that say what to pick instead: two features of one part,
/// the board origin as second pick, features the kind does not take, or edges that are not parallel.
#[test]
fn an_unmeasurable_pair_is_refused_with_what_to_pick_instead() {
    let mut s = fixture(false);
    let refused = |s: &mut Session, kind: &str, a: &Value, b: &Value| {
        let error = unchanged(s, |s| run(s, ADD, json!({"relation":{"kind":kind,"refs":[a,b]}})));
        assert_eq!(error.details()["reason"], "lost_reference", "{error}");
        error.to_string()
    };
    let edge = |s: &mut Session, index: usize, side: &str| {
        let id = s.project().unwrap().board.footprints()[index].id;
        let response = run(s, FEATURES, json!({"fp":format!("footprint-{id}")})).unwrap();
        response["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["reference"].clone())
            .find(|r| r["tag"] == "pad.edge" && r["side"] == side)
            .unwrap()
    };
    let (pad, same) = (pick(&mut s, 0, "pad.center", Some("1")), pick(&mut s, 0, "pad.center", Some("2")));
    let other = pick(&mut s, 1, "pad.center", Some("1"));
    let (top, left) = (edge(&mut s, 0, "top"), edge(&mut s, 1, "left"));
    let cases = [
        ("horizontal", &pad, &same, "Both picks are on the same part. Pick a feature of a different part."),
        ("horizontal", &pad, &origin(), "The board origin can only be the first pick."),
        ("point_edge", &pad, &other, "A point-to-edge dimension takes one point and one edge."),
        ("gap", &top, &other, "An edge-to-edge dimension takes two edges."),
        ("horizontal", &top, &other, "This dimension takes two points"),
        ("gap", &top, &left, "The two edges are not parallel. Pick an edge parallel to the first one."),
    ];
    for (kind, a, b, expected) in cases {
        let message = refused(&mut s, kind, a, b);
        assert!(message.contains(expected), "{kind}: {message}");
    }
}
