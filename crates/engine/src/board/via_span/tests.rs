use super::*;
use crate::{
    ADD_TRACKS, ADD_VIA, INITIALIZE_BOARD_SETUP, SET_VIA_SPAN, Session,
    persistence::{decode_documents, encode_documents},
    schematic::Point,
};
use std::collections::BTreeMap;

const MM: i64 = 1_000_000;

/// A board with four copper layers and nothing on it, and those layers from the top.
fn four_layers() -> (Session, Vec<Uuid>) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "expected_revision": s.revision()})).unwrap();
    let stack = super::super::track::copper_stack(s.project().unwrap());
    assert_eq!(stack.len(), 4);
    (s, stack)
}

fn run(s: &mut Session, command: &str, mut params: Value) -> Result<(), CommandError> {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).map(|_| ())
}

fn vias(s: &Session) -> Vec<Via> {
    s.project().unwrap().boards().next().unwrap().vias().to_vec()
}

fn span(start: Uuid, end: Uuid) -> Value {
    json!({"start": start, "end": end})
}

/// The format of the saved board, after checking that the project opens again and saves the same.
fn reopened_format(saved: &crate::persistence::Documents) -> Value {
    assert_eq!(encode_documents(decode_documents(saved).unwrap()).unwrap(), *saved);
    let (_, board) = saved.iter().find(|(path, _)| path.ends_with("board.json")).unwrap();
    serde_json::from_slice::<Value>(board).unwrap()["format"].clone()
}

/// Either order of the ends gives the same span, the outer layers are no span, and one layer or a layer
/// that isn't on the board is refused.
#[test]
fn a_span_is_stored_from_the_top() {
    let stack: Vec<Uuid> = (1..=4).map(Uuid::from_u128).collect();
    let down = ViaSpan::between(stack[0], stack[2], &stack).unwrap().unwrap();
    assert_eq!(ViaSpan::between(stack[2], stack[0], &stack).unwrap().unwrap(), down);
    assert_eq!((down.start(), down.end(), down.layers()), (stack[0], stack[2], stack[..3].to_vec()));
    assert!(down.covers(stack[1]) && !down.covers(stack[3]));
    assert_eq!(ViaSpan::between(stack[3], stack[0], &stack).unwrap(), None);
    assert!(ViaSpan::between(stack[1], stack[1], &stack).unwrap_err().contains("two different"));
    assert!(ViaSpan::between(stack[1], Uuid::from_u128(9), &stack).unwrap_err().contains("is not one"));
}

/// A placed span survives saving, and a board without one saves as it did before spans existed.
#[test]
fn a_blind_via_is_saved_and_reopened() {
    let (mut s, stack) = four_layers();
    run(&mut s, ADD_VIA, json!({"at": Point { x_nm: 0, y_nm: 0 }})).unwrap();
    let through = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(!through.values().any(|bytes| String::from_utf8_lossy(bytes).contains("\"span\"")));
    assert_eq!(reopened_format(&through), "pcbcraft-board/59");
    run(&mut s, ADD_VIA, json!({"at": Point { x_nm: 5 * MM, y_nm: 0 }, "span": span(stack[1], stack[0])})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_ne!(through, saved);
    let before = vias(&s);
    s.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(vias(&s), before);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    let blind = before.iter().find(|via| via.span.is_some()).unwrap();
    assert_eq!(blind.span_layers(), Some(stack[..2].to_vec()));
}

/// A blind via saves beside a drill limit, which the format for limits alone then refuses, and the
/// board returns to that format when the span goes.
#[test]
fn a_blind_via_keeps_drill_limits() {
    let (mut s, stack) = four_layers();
    let values = crate::board::rules::Values { min_plated_drill_nm: 300_000, ..Default::default() };
    let board = s.project().unwrap().board_target().unwrap().board;
    run(&mut s, crate::SET_RULES, json!({"board": board, "rules": values})).unwrap();
    run(&mut s, ADD_VIA, json!({"at": Point { x_nm: 0, y_nm: 0 }, "span": span(stack[0], stack[1])})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = saved.keys().find(|path| path.ends_with("board.json")).unwrap().clone();
    let record: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!((&record["format"], &record["rules"]["format"]), (&json!("pcbcraft-board/99"), &json!("pcbcraft-rules/2")));
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let mut earlier = saved.clone();
    let text = String::from_utf8(saved[&path].clone()).unwrap().replace("pcbcraft-board/99", "pcbcraft-board/98");
    earlier.insert(path.clone(), text.into_bytes());
    assert!(decode_documents(&earlier).err().unwrap().contains("blind and buried vias require board format pcbcraft-board/99"));
    let id = vias(&s)[0].id;
    run(&mut s, SET_VIA_SPAN, json!({"vias": [id], "span": null})).unwrap();
    let without = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(reopened_format(&without), "pcbcraft-board/98");
}

/// A via connects only the tracks on the layers it reaches, so tracks of two nets can cross its place
/// on the others. Changing the span connects them, in one step that Undo takes back.
#[test]
fn a_via_connects_only_the_layers_it_reaches() {
    let (mut s, stack) = four_layers();
    let at = Point { x_nm: 0, y_nm: 0 };
    for (layer, x) in [(0, 5), (1, -5), (3, 5)] {
        run(&mut s, ADD_TRACKS, json!({"layer": stack[layer], "width_nm": 250_000, "points": [at, Point { x_nm: x * MM, y_nm: 0 }]})).unwrap();
    }
    run(&mut s, ADD_VIA, json!({"at": at, "span": span(stack[0], stack[1])})).unwrap();
    let island = |s: &Session, layer: Uuid| {
        let view = s.project().unwrap().boards().next().unwrap();
        let (copper, _) = super::super::track::islands(&[], view.tracks(), view.vias());
        copper.tracks[&view.tracks().iter().find(|track| track.layer == layer).unwrap().id]
    };
    assert_eq!(island(&s, stack[0]), island(&s, stack[1]));
    assert_ne!(island(&s, stack[0]), island(&s, stack[3]));
    let id = vias(&s)[0].id;
    let before = s.snapshot().unwrap();
    run(&mut s, SET_VIA_SPAN, json!({"vias": [id], "span": null})).unwrap();
    assert_eq!(island(&s, stack[0]), island(&s, stack[3]));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    for bad in [json!({"start": stack[0]}), span(stack[0], stack[0]), span(stack[0], Uuid::from_u128(7))] {
        assert!(run(&mut s, SET_VIA_SPAN, json!({"vias": [id], "span": bad})).is_err());
    }
}

/// Operations that only know through vias stop and name the via, and a layer that a via starts or
/// ends on cannot be removed. A layer between its ends can.
#[test]
fn unsupported_outputs_and_layer_removal_are_refused() {
    let (mut s, stack) = four_layers();
    run(&mut s, ADD_VIA, json!({"at": Point { x_nm: 0, y_nm: 0 }, "span": span(stack[0], stack[2])})).unwrap();
    let id = vias(&s)[0].id;
    let view = s.project().unwrap().boards().next().unwrap();
    let error = view.specctra_dsn().map(|_| ()).unwrap_err();
    assert!(error.contains("blind or buried") && error.contains(&id.to_string()), "{error}");

    let params = json!({"board": s.project().unwrap().board_target().unwrap().board, "neutral_net_names": true});
    let direct = s.execute(crate::EXPORT_FABRICATION, &params).unwrap_err().to_string();
    assert!(direct.contains("blind or buried") && direct.contains(&id.to_string()), "{direct}");
    let mut job = s.prepare_fabrication_export(&params).unwrap();
    assert!(job.step(1), "unsupported vias must fail before writing files");
    assert_eq!(job.take_result().unwrap().unwrap_err().to_string(), direct);

    let without = |s: &Session, layer: Uuid| {
        let mut setup = json!(s.project().unwrap().board_setup().unwrap());
        let strata = setup["stackup"]["strata"].as_array_mut().unwrap();
        let index = strata.iter().position(|stratum| stratum["layer"] == json!(layer)).unwrap();
        // Copper and dielectric alternate, so the dielectric below the layer goes with it.
        strata.drain(index..index + 2);
        setup["layers"].as_array_mut().unwrap().retain(|entry| entry["id"] != json!(layer));
        setup
    };
    let before = s.snapshot().unwrap();
    let setup = without(&s, stack[2]);
    let error = run(&mut s, crate::SET_BOARD_SETUP, json!({"setup": setup})).unwrap_err().to_string();
    assert!(error.contains("a copper layer that is not on the board"), "{error}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let setup = without(&s, stack[1]);
    run(&mut s, crate::SET_BOARD_SETUP, json!({"setup": setup})).unwrap();
    assert_eq!(vias(&s)[0].span_layers(), Some(vec![stack[0], stack[2]]));
}

/// A track end on a layer the via does not reach stays when the via moves, both in the command and in
/// its preview; one on a reached layer follows.
#[test]
fn only_tracks_on_reached_layers_follow_a_moved_via() {
    let (mut s, stack) = four_layers();
    let at = Point { x_nm: 0, y_nm: 0 };
    for (layer, x) in [(0, 5), (3, -5)] {
        run(&mut s, ADD_TRACKS, json!({"layer": stack[layer], "width_nm": 250_000, "points": [at, Point { x_nm: x * MM, y_nm: 0 }]})).unwrap();
    }
    run(&mut s, ADD_VIA, json!({"at": at, "span": span(stack[0], stack[1])})).unwrap();
    let id = vias(&s)[0].id;
    let moved = Point { x_nm: 0, y_nm: MM };
    let start = |s: &Session, layer: Uuid| s.project().unwrap().board.tracks.iter().find(|track| track.layer == layer).unwrap().start;
    let preview = {
        let board = &s.project().unwrap().board;
        let preview = crate::board::movement::ContactPreview::capture(&board.tracks, &board.vias, &BTreeSet::from([id])).unwrap().unwrap();
        let ends = preview.ends((0, MM));
        board.tracks.iter().map(|track| (track.layer, ends.get(&track.id).map(|ends| ends[0]))).collect::<BTreeMap<_, _>>()
    };
    assert_eq!(preview, BTreeMap::from([(stack[0], Some(moved)), (stack[3], None)]));
    let board = s.project().unwrap().board_target().unwrap().board;
    run(
        &mut s,
        crate::board::movement::MOVE_ITEMS,
        json!({"board": board, "items": {"vias": [id]}, "dx_nm": 0, "dy_nm": MM, "preserve_contacts": true}),
    )
    .unwrap();
    assert_eq!((start(&s, stack[0]), start(&s, stack[3])), (moved, at));
}
