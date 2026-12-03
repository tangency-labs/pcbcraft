//! Exercise authoring, history and native storage through the shared board commands.
use super::*;
use crate::{
    CONNECT_PINS, DELETE_WIRE, INITIALIZE_BOARD_SETUP, PLACE_SYMBOL, PREVIEW_BOARD_SETUP, SET_BOARD_SETUP, Session,
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
};
use std::sync::Arc;

/// Four physical copper layers and two independent numbered nets; no footprints or copper.
fn fixture() -> (Session, Vec<Uuid>, Vec<Uuid>) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    for x in 0..4 {
        edit(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x*25_400_000,"y_nm":0}));
    }
    let pins = pins(&s);
    for (a, b) in [(0, 1), (2, 3)] {
        edit(&mut s, CONNECT_PINS, json!({"from":pins[a],"to":pins[b]}));
    }
    let p = s.project().unwrap();
    let layers = p.board_setup().unwrap().copper_stack().map(|c| c.layer).collect();
    let nets: Vec<_> = p.net_registry.records.iter().map(|record| record.id).collect();
    assert_eq!(nets.len(), 2);
    (s, layers, nets)
}

/// Resolve allocated symbol owners rather than assuming contiguous IDs between commands.
fn pins(s: &Session) -> Vec<Value> {
    s.project().unwrap().symbols().iter().map(|symbol| json!({"symbol":symbol.id(),"terminal":"1"})).collect()
}

/// The revision guard is supplied the same way by headless and GUI clients.
fn edit(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// This fixture has both a one-sided outer-layer mapping and a two-sided inner-layer mapping.
fn candidate(layers: &[Uuid], nets: &[Uuid]) -> Value {
    json!({"plane_defaults":[{"layer":layers[2],"net":nets[1]},{"layer":layers[1],"net":nets[0]}],
    "profiles":[
        {"id":Uuid::from_u128(51),"name":"Outer return","signals":[{"signal_layer":layers[0],"below":{"layer":layers[2],"net":nets[1]}}]},
        {"id":Uuid::from_u128(50),"name":"Mixed routing","signals":[
            {"signal_layer":layers[1],"above":{"layer":layers[0],"net":nets[0]},"below":{"layer":layers[2],"net":nets[1]}},
            {"signal_layer":layers[3],"above":{"layer":layers[2],"net":nets[1]}}
        ]}
    ]})
}

/// Exact split and packed round trips, stable IDs, same instance bytes, and undo/redo. An
/// authored stack role never creates or retargets a whole-layer default, track or zone.
#[test]
fn round_trip_keeps_board_scope_and_preserves_unused_bytes() {
    let (mut s, layers, nets) = fixture();
    let before = s.snapshot().unwrap();
    let setup = json!(before.board_setup().unwrap());
    let bytes = encode_documents(before.clone()).unwrap();
    let path = before.board_document_path().unwrap();
    let legacy: Value = serde_json::from_slice(&bytes[&path]).unwrap();
    assert_eq!(legacy["format"], crate::persistence::CURRENT_BOARD_FORMAT);
    assert!(legacy.get("reference_intent").is_none());
    assert_eq!(encode_documents(decode_documents(&bytes).unwrap()).unwrap(), bytes);

    edit(&mut s, SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":candidate(&layers,&nets)}));
    let authored = s.snapshot().unwrap();
    assert!(Arc::ptr_eq(&authored.net_registry, &before.net_registry));
    assert!(authored.board.zones.is_empty() && authored.board.tracks.is_empty() && authored.board.vias.is_empty());
    let intent = authored.board_view(authored.board_target().unwrap()).unwrap().reference_intent();
    assert_eq!(intent.plane_default(layers[1]), Some(nets[0]));
    assert_eq!(intent.profiles().iter().map(|row| row.id).collect::<Vec<_>>(), [Uuid::from_u128(50), Uuid::from_u128(51)]);
    assert_eq!(intent.profiles()[0].signal(layers[1]).unwrap().above.unwrap().layer, layers[0]);
    assert!(intent.profiles()[0].signal(layers[1]).unwrap().below.is_some());
    assert!(intent.profiles()[1].signal(layers[0]).unwrap().above.is_none());
    assert!(intent.plane_defaults().windows(2).all(|rows| rows[0].layer < rows[1].layer));
    assert!(intent.profiles()[0].signals.windows(2).all(|rows| rows[0].signal_layer < rows[1].signal_layer));
    let stored = encode_documents(authored.clone()).unwrap();
    let board: Value = serde_json::from_slice(&stored[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/67");
    assert_eq!(board["reference_intent"], json!(intent));
    assert_eq!(board["setup"], setup);
    assert!(stored.iter().filter(|(file, _)| *file != &path).all(|(file, value)| bytes.get(file) == Some(value)));
    let packed = encode_packed(authored.clone()).unwrap();
    assert_eq!(decode_packed(&packed).unwrap().documents, stored);
    assert_eq!(encode_documents(decode_documents(&stored).unwrap()).unwrap(), stored);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), stored);

    let mut role_edit = setup.clone();
    role_edit["stackup"]["strata"][2]["role"] = json!("mixed");
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":role_edit}));
    assert!(Arc::ptr_eq(&s.project().unwrap().board.reference_intent, &authored.board.reference_intent));
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":{}}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
}

/// Preview and Apply use the same canonical candidate; a token cannot authorize omission,
/// a different default, or an obsolete revision. Canonical reorder alone keeps redo.
#[test]
fn canonical_review_tokens_and_no_op_history() {
    let (mut s, layers, nets) = fixture();
    let before = s.snapshot().unwrap();
    let setup = json!(before.board_setup().unwrap());
    let intent = candidate(&layers, &nets);
    let rev = s.revision();
    edit(&mut s, PREVIEW_BOARD_SETUP, json!({"setup":setup,"reference_intent":intent}));
    let review = s.board_setup_preview().unwrap();
    let token = review.plan_token;
    assert!(review.can_apply && review.changes.reference_intent.is_some());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let err = s.apply(SET_BOARD_SETUP, &json!({"setup":setup,"plan_token":token,"expected_revision":rev})).unwrap_err();
    assert!(err.to_string().contains("does not match"));
    assert_eq!(s.board_setup_preview().unwrap().plan_token, token);
    let mut reordered = intent.clone();
    reordered["plane_defaults"].as_array_mut().unwrap().reverse();
    reordered["profiles"].as_array_mut().unwrap().reverse();
    reordered["profiles"][0]["signals"].as_array_mut().unwrap().reverse();
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":setup,"plan_token":token,"reference_intent":reordered}));
    assert_eq!(s.revision(), rev + 1);
    let authored = s.snapshot().unwrap();
    let stale = s.apply(SET_BOARD_SETUP, &json!({"setup":setup,"reference_intent":{},"expected_revision":rev})).unwrap_err();
    assert!(matches!(stale, crate::CommandError::StaleRevision { .. }), "{stale}");
    assert!(Arc::ptr_eq(&authored, &s.snapshot().unwrap()));
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":{}}));
    s.apply("edit.undo", &json!({})).unwrap();
    let revision = s.revision();
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":intent}));
    assert_eq!(s.revision(), revision);
    assert!(s.available("edit.redo"));
}

/// Removing or physically reversing a reference layer refuses the whole candidate. A caller
/// can clear/remap intent atomically with the new topology instead of losing choices silently.
#[test]
fn retiring_layers_requires_an_explicit_replacement() {
    let (mut s, layers, nets) = fixture();
    let setup = json!(s.project().unwrap().board_setup().unwrap());
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":candidate(&layers,&nets)}));
    let before = s.snapshot().unwrap();
    let smaller = json!(before.board_setup().unwrap().with_copper_count(2).unwrap());
    let mut reversed = setup;
    reversed["stackup"]["strata"].as_array_mut().unwrap().swap(2, 4);
    for (bad_setup, cause) in [(reversed, "must be below"), (smaller.clone(), "absent or non-copper")] {
        edit(&mut s, PREVIEW_BOARD_SETUP, json!({"setup":bad_setup}));
        let review = s.board_setup_preview().unwrap();
        assert!(!review.can_apply);
        let expected = review.refusal.as_ref().unwrap().message.clone();
        assert!(expected.contains(cause), "{expected}");
        let params = json!({"setup":bad_setup,"plan_token":review.plan_token,"expected_revision":s.revision()});
        assert_eq!(s.apply(SET_BOARD_SETUP, &params).unwrap_err().to_string(), expected);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
    edit(&mut s, PREVIEW_BOARD_SETUP, json!({"setup":smaller,"reference_intent":{}}));
    let review = s.board_setup_preview().unwrap();
    assert!(review.can_apply && review.changes.reference_intent.as_ref().unwrap().is_empty());
    let token = review.plan_token;
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":smaller,"reference_intent":{},"plan_token":token}));
    assert_eq!(s.project().unwrap().board_setup().unwrap().copper_stack().count(), 2);
    assert!(s.project().unwrap().board.reference_intent.is_empty());
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().board_setup(), before.board_setup());
    assert_eq!(s.project().unwrap().board.reference_intent, before.board.reference_intent);
}

/// Reconciliation reserves both pre-merge UUIDs but does not redirect either selected net.
/// Existing bindings can be kept; editing a target to a new site requires active authority.
#[test]
fn historical_nets_remain_readable_but_are_not_reselectable() {
    let (mut s, layers, nets) = fixture();
    let before = s.snapshot().unwrap();
    let setup = json!(before.board_setup().unwrap());
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":candidate(&layers,&nets)}));
    let pins = pins(&s);
    edit(&mut s, CONNECT_PINS, json!({"from":pins[1],"to":pins[2]}));
    let retired = s.snapshot().unwrap();
    assert!(nets.iter().all(|&net| retired.zone_net_state(net) == "retired"));
    let data = encode_documents(retired.clone()).unwrap();
    let reopened = decode_documents(&data).unwrap();
    assert_eq!(reopened.board.reference_intent, retired.board.reference_intent);
    assert_eq!(encode_documents(reopened).unwrap(), data);
    let mut intent = json!(retired.board.reference_intent);
    intent["profiles"][0]["name"] = json!("Renamed, same historical bindings");
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":intent}));
    let renamed = s.snapshot().unwrap();
    let defaults = intent["plane_defaults"].as_array_mut().unwrap();
    defaults[0]["layer"] = json!(layers[0]);
    let error = s.apply(SET_BOARD_SETUP, &json!({"setup":setup,"reference_intent":intent,"expected_revision":s.revision()})).unwrap_err();
    assert!(error.to_string().contains("needs review"), "{error}");
    assert!(Arc::ptr_eq(&renamed, &s.snapshot().unwrap()));
    let joined = retired.wires().last().unwrap().id();
    edit(&mut s, DELETE_WIRE, json!({"wire":joined}));
    assert_eq!(s.project().unwrap().board.reference_intent, renamed.board.reference_intent);
}

/// Board/67 neither relaxes board/66's required table nor leaks the feature into prior headers.
#[test]
fn version_gate_preserves_local_nets_and_refuses_invalid_native_fields() {
    let (mut s, layers, nets) = fixture();
    let original = s.snapshot().unwrap();
    let path = original.board_document_path().unwrap();
    let mut original_docs = encode_documents(original.clone()).unwrap();
    let mut local: Value = serde_json::from_slice(&original_docs[&path]).unwrap();
    local["format"] = json!("pcbcraft-board/66");
    local["local_nets"] = json!([{"kind":"net","id":1,"name":"Numeric local net"}]);
    original_docs.insert(path.clone(), serde_json::to_vec(&local).unwrap());
    s.open_snapshot(decode_documents(&original_docs).unwrap());
    let setup = json!(original.board_setup().unwrap());
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":candidate(&layers,&nets)}));
    let encoded = encode_documents(s.snapshot().unwrap()).unwrap();
    let valid: Value = serde_json::from_slice(&encoded[&path]).unwrap();
    assert_eq!(valid["format"], "pcbcraft-board/67");
    assert_eq!(valid["local_nets"], local["local_nets"]);
    assert_eq!(encode_documents(decode_documents(&encoded).unwrap()).unwrap(), encoded);
    let check = |value: &Value, reason: &str| {
        let mut invalid = encoded.clone();
        invalid.insert(path.clone(), serde_json::to_vec(value).unwrap());
        let e = decode_documents(&invalid).unwrap_err();
        assert!(e.contains(reason), "expected {reason}: {e}");
    };
    let mut invalid = valid.clone();
    invalid["format"] = json!("pcbcraft-board/66");
    check(&invalid, "requires board format 67");
    invalid = valid.clone();
    invalid.as_object_mut().unwrap().remove("reference_intent");
    check(&invalid, "format 67 requires it");
    invalid = valid.clone();
    invalid["reference_intent"] = json!({});
    check(&invalid, "must be nonempty");
    invalid["reference_intent"] = Value::Null;
    check(&invalid, "invalid type");
    invalid = valid.clone();
    invalid["reference_intent"]["plane_defaults"][0]["net"] = json!(Uuid::from_u128(888));
    check(&invalid, "not registered on this board");
    invalid = valid.clone();
    invalid.as_object_mut().unwrap().remove("setup");
    check(&invalid, "configured board stackup");
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":{}}));
    let trimmed = encode_documents(s.snapshot().unwrap()).unwrap();
    let board: Value = serde_json::from_slice(&trimmed[&path]).unwrap();
    assert_eq!(board, local);
}
