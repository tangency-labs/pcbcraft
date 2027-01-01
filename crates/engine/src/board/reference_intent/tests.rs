//! Exercise authoring, history and native storage through the shared board commands.
use super::*;
use crate::{
    CONNECT_PINS, DELETE_WIRE, INITIALIZE_BOARD_SETUP, PLACE_SYMBOL, PREVIEW_BOARD_SETUP, SET_BOARD_SETUP, Session,
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
};
use std::sync::Arc;

use sha2::{Digest, Sha256};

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
    assert_eq!(board["format"], "pcbcraft-board/83");
    assert_eq!(board["reference_intent"], json!(intent));
    assert_eq!(board["setup"], setup);
    assert!(stored.iter().filter(|(file, _)| *file != &path).all(|(file, value)| bytes.get(file) == Some(value)));
    let packed = encode_packed(authored.clone()).unwrap();
    assert_eq!(decode_packed(&packed).unwrap().documents, stored);
    let reopened = decode_documents(&stored).unwrap();
    assert!(crate::persistence::has_current_write_formats(&stored, &reopened));
    assert_eq!(encode_documents(reopened).unwrap(), stored);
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

/// A board-local paste override keeps stock format 67 until it also has reference intent.
/// Both records then survive the higher format, and clearing intent restores the stock bytes.
#[test]
fn reference_format_preserves_a_board_local_windowed_paste_override() {
    use crate::board::padstack::{LandGeometry, OffsetLand, PadStack, SET_PAD_PROPERTIES};
    use crate::schematic::Point;

    let (mut s, layers, nets) = fixture();
    let before = s.snapshot().unwrap();
    let symbol = before.symbols()[0].id();
    let setup = json!(before.board_setup().unwrap());
    let path = before.board_document_path().unwrap();
    edit(&mut s, crate::PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}));
    let view = s.project().unwrap().boards().next().unwrap();
    let footprint = view.footprints().next().unwrap().id.clone();
    let mut properties = view.pad_properties(&footprint, "1").unwrap().default.clone();
    let mounting_paste_openings = [(-130_000, 0), (130_000, 0)]
        .map(|(x_nm, y_nm)| OffsetLand {
            geometry: LandGeometry {
                width_nm: 200_000,
                height_nm: 200_000,
                rotation: 0,
                shape: crate::board::definition::PadShape::Rectangle,
                corner_radius_nm: 0,
            },
            offset: Point { x_nm, y_nm },
        })
        .into();
    properties.pad_stack = Some(Box::new(PadStack { mounting_paste_openings, ..PadStack::default() }));
    edit(&mut s, SET_PAD_PROPERTIES, json!({"footprint":footprint,"pad":"1","properties":properties}));
    let stock = encode_documents(s.snapshot().unwrap()).unwrap();
    let stock_doc: Value = serde_json::from_slice(&stock[&path]).unwrap();
    assert_eq!(stock_doc["format"], "pcbcraft-board/67");
    assert_eq!(encode_documents(decode_documents(&stock).unwrap()).unwrap(), stock);

    edit(&mut s, SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":candidate(&layers,&nets)}));
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut combined_doc: Value = serde_json::from_slice(&combined[&path]).unwrap();
    assert_eq!(combined_doc["format"], "pcbcraft-board/83");
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(reopened.boards().next().unwrap().pad_properties(&footprint, "1").unwrap().effective, &properties);
    assert_eq!(encode_documents(reopened).unwrap(), combined);

    // An experimental /67 reference record must not decode, even when the paste data matches /67.
    combined_doc["format"] = stock_doc["format"].clone();
    let mut ambiguous = combined.clone();
    ambiguous.insert(path, serde_json::to_vec(&combined_doc).unwrap());
    assert!(
        decode_documents(&ambiguous)
            .unwrap_err()
            .contains("reference_intent requires board format 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 97, 98, 99, 100, 101, 102 or 103")
    );
    combined_doc.as_object_mut().unwrap().remove("reference_intent");
    assert_eq!(combined_doc, stock_doc);
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":{}}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), stock);
}

/// Install one arc or one teardrop through its public command. The latter needs a closed
/// outline and an isolated track attached to a via to pass the real clearance evaluator.
/// Returns the refusal a physical setup edit then gives: none beside an arc.
fn add_retained_geometry(s: &mut Session, board: Uuid, layer: Uuid, arc: bool) -> Option<&'static str> {
    use crate::{
        ADD_DRAWING, ADD_TRACKS, ADD_VIA,
        board::{arc, teardrop},
        schematic::Point,
    };
    if arc {
        let arc = arc::ArcTrack {
            id: Uuid::from_u128(0xa11c),
            layer,
            width_nm: 250_000,
            center: Point { x_nm: 0, y_nm: 0 },
            start: Point { x_nm: 5_000_000, y_nm: 0 },
            end: Point { x_nm: 0, y_nm: 5_000_000 },
            direction: arc::Direction::Clockwise,
        };
        edit(s, arc::SET_ARCS, json!({"board":board,"arcs":[arc]}));
        return None;
    }
    let outline = s.project().unwrap().board_setup().unwrap().layers().iter().find(|layer| layer.purpose == setup::LayerPurpose::Outline).unwrap().id;
    let corners =
        [(-5_000_000, -5_000_000), (5_000_000, -5_000_000), (5_000_000, 5_000_000), (-5_000_000, 5_000_000)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    edit(s, ADD_DRAWING, json!({"board":board,"layer":outline,"points":corners,"closed":true,"stroke_nm":10_000}));
    let via_at = Point { x_nm: 0, y_nm: 0 };
    let end = Point { x_nm: 600_000, y_nm: 0 };
    edit(s, ADD_VIA, json!({"board":board,"at":via_at,"via_diameter_nm":500_000,"via_drill_nm":300_000}));
    edit(s, ADD_TRACKS, json!({"board":board,"layer":layer,"width_nm":100_000,"points":[via_at,end]}));
    let physical = s.project().unwrap().boards().next().unwrap();
    let record = teardrop::Record {
        id: Uuid::from_u128(0xd20f),
        via: physical.vias()[0].id,
        track: physical.tracks()[0].id,
        parameters: teardrop::Parameters { length: teardrop::Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    edit(s, teardrop::EDIT_TEARDROPS, json!({"board":board,"edits":{"add":[record],"remove":[]}}));
    assert_eq!(s.project().unwrap().boards().next().unwrap().teardrops(), &[record]);
    Some(teardrop::UNSUPPORTED)
}

/// Reference metadata has no copper effect. Beside a teardrop a combined physical change is
/// refused, and beside an arc its preview lists the arc and can apply. Then accept reference-only Preview/Apply and retain exact geometry through history.
#[test]
fn reference_only_setup_keeps_arcs_and_teardrops() {
    for arc in [true, false] {
        let (mut s, layers, nets) = fixture();
        let board = s.project().unwrap().board_target().unwrap().board;
        let refusal = add_retained_geometry(&mut s, board, layers[0], arc);
        let before = s.snapshot().unwrap();
        let bytes = encode_documents(before.clone()).unwrap();
        let path = before.board_document_path().unwrap();
        let stack = json!(before.board_setup().unwrap());
        let intent = candidate(&layers, &nets);
        let mut params = json!({"board":board,"setup":stack,"reference_intent":intent,"expected_revision":s.revision()});

        params["setup"]["stackup"]["strata"][0]["role"] = json!("signal");
        let preview = s.execute(PREVIEW_BOARD_SETUP, &params).unwrap();
        assert_eq!(preview["board_setup_preview"]["can_apply"], refusal.is_none(), "{preview}");
        let listed = s.board_setup_preview().unwrap().changes.affected_objects.iter().any(|object| object.kind == "arc");
        assert_eq!(listed, arc, "{preview}");
        if let Some(refusal) = refusal {
            params["plan_token"] = preview["board_setup_preview"]["plan_token"].clone();
            let error = s.apply(SET_BOARD_SETUP, &params).unwrap_err();
            assert!(matches!(&error, crate::CommandError::Unavailable(message) if message == refusal), "{error}");
        }
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

        params.as_object_mut().unwrap().remove("plan_token");
        params["setup"] = stack;
        let preview = s.execute(PREVIEW_BOARD_SETUP, &params).unwrap();
        assert_eq!(preview["board_setup_preview"]["can_apply"], true, "{preview}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        let token = preview["board_setup_preview"]["plan_token"].clone();
        s.apply(crate::CANCEL_BOARD_SETUP_PREVIEW, &json!({"board":board,"plan_token":token})).unwrap();
        assert!(s.board_setup_preview().is_none());
        let preview = s.execute(PREVIEW_BOARD_SETUP, &params).unwrap();
        params["plan_token"] = preview["board_setup_preview"]["plan_token"].clone();
        let revision = s.revision();
        assert_eq!(s.apply(SET_BOARD_SETUP, &params).unwrap(), revision + 1);
        let after = encode_documents(s.snapshot().unwrap()).unwrap();
        let mut board_doc: Value = serde_json::from_slice(&after[&path]).unwrap();
        let before_doc: Value = serde_json::from_slice(&bytes[&path]).unwrap();
        assert_eq!(board_doc["format"], "pcbcraft-board/83");
        assert_eq!(board_doc["reference_intent"]["plane_defaults"].as_array().unwrap().len(), 2);
        board_doc.as_object_mut().unwrap().remove("reference_intent");
        board_doc["format"] = before_doc["format"].clone();
        assert_eq!(board_doc, before_doc);
        assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
        s.apply("edit.redo", &json!({})).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
    }
}

/// A real schematic split must not strand two saved bindings on a board with an unrelated
/// arc. Review one exact selector at a time, preserving the authored geometry and history.
#[test]
fn split_reference_reaffirmation_keeps_the_unrelated_arc() {
    use ReferenceBindingState::{Ready, Split};

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    for x in 0..4 {
        edit(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x*25_400_000,"y_nm":0}));
    }
    let pins = pins(&s);
    edit(&mut s, CONNECT_PINS, json!({"from":pins[0],"to":pins[1]}));
    let net = s.project().unwrap().net_registry.records[0].id;
    edit(&mut s, CONNECT_PINS, json!({"from":pins[1],"to":pins[2]}));
    let bridge = s.project().unwrap().wires().last().unwrap().id();
    edit(&mut s, CONNECT_PINS, json!({"from":pins[2],"to":pins[3]}));

    let project = s.project().unwrap();
    let board = project.board_target().unwrap().board;
    let path = project.board_document_path().unwrap();
    let stack = project.board_setup().unwrap();
    let layers: Vec<_> = stack.copper_stack().map(|row| row.layer).collect();
    let setup = json!(stack);
    let profile = Uuid::from_u128(57);
    let default = ReferenceBinding::PlaneDefault { layer: layers[1] };
    let below = ReferenceBinding::ProfileSide { profile, signal_layer: layers[0], side: ReferenceSide::Below };
    let intent = json!({"plane_defaults":[{"layer":layers[1],"net":net}],"profiles":[{"id":profile,"name":"L2 return",
        "signals":[{"signal_layer":layers[0],"below":{"layer":layers[1],"net":net}}]}]});
    edit(&mut s, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"reference_intent":intent}));
    add_retained_geometry(&mut s, board, layers[3], true);
    let states = |project: &crate::Project| {
        let view = project.boards().next().unwrap();
        (view.reference_binding_state(default).unwrap(), view.reference_binding_state(below).unwrap())
    };
    assert_eq!(states(s.project().unwrap()), (Ready, Ready));
    edit(&mut s, DELETE_WIRE, json!({"wire":bridge}));
    let split = s.snapshot().unwrap();
    assert_eq!(split.zone_net_state(net), "active");
    let child = split.net_registry.records.iter().find(|record| record.lineage.iter().any(|source| source.net == Some(net))).unwrap().id;
    assert_eq!(split.zone_net_state(child), "active");
    assert_eq!(states(&split), (Split, Split));
    let before = encode_documents(split.clone()).unwrap();

    let mut params = json!({"board":board,"setup":setup,"review_reference_bindings":[default],"expected_revision":s.revision()});
    let mut combined = params.clone();
    combined["setup"]["stackup"]["strata"][0]["role"] = json!("signal");
    let physical = s.execute(PREVIEW_BOARD_SETUP, &combined).unwrap();
    assert_eq!(physical["board_setup_preview"]["can_apply"], true, "the arc does not block a physical change: {physical}");
    assert!(Arc::ptr_eq(&split, &s.snapshot().unwrap()));

    let preview = s.execute(PREVIEW_BOARD_SETUP, &params).unwrap();
    let review = s.board_setup_preview().unwrap();
    assert!(review.can_apply, "{preview}");
    assert_eq!(review.changes.review_reference_bindings, [default]);
    assert_eq!(review.changes.reference_intent, None);
    assert!(Arc::ptr_eq(&split, &s.snapshot().unwrap()));
    params["plan_token"] = json!(review.plan_token);
    let mut different = params.clone();
    different["review_reference_bindings"] = json!([below]);
    assert!(s.apply(SET_BOARD_SETUP, &different).unwrap_err().to_string().contains("does not match"));
    assert!(Arc::ptr_eq(&split, &s.snapshot().unwrap()));
    let revision = s.revision();
    assert_eq!(s.apply(SET_BOARD_SETUP, &params).unwrap(), revision + 1);
    assert_eq!(states(s.project().unwrap()), (Ready, Split));

    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut changed: Value = serde_json::from_slice(&after[&path]).unwrap();
    let original: Value = serde_json::from_slice(&before[&path]).unwrap();
    assert_eq!(changed["format"], "pcbcraft-board/84");
    let reviews = changed["reference_intent"].as_object_mut().unwrap().remove("reviewed_lineage").unwrap();
    assert_eq!(reviews.as_array().unwrap().len(), 1);
    assert_eq!(reviews[0]["binding"], json!(default));
    changed["format"] = original["format"].clone();
    assert_eq!(changed, original, "the arc and every other authored board field are unchanged");
    let reopened = decode_documents(&after).unwrap();
    assert_eq!(states(&reopened), (Ready, Split));
    assert_eq!(encode_documents(reopened).unwrap(), after);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(states(s.project().unwrap()), (Split, Split));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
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
    let mut intent = json!(retired.board.reference_intent.intent());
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

/// Adding reference intent to a board/66 local-net document writes board/73 without relaxing
/// board/66's required table, and no earlier header accepts the reference records.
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
    assert_eq!(valid["format"], "pcbcraft-board/83");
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
    check(&invalid, "requires board format 83");
    invalid = valid.clone();
    invalid.as_object_mut().unwrap().remove("reference_intent");
    check(&invalid, "formats 83 and 84 require it");
    invalid = valid.clone();
    invalid["reference_intent"] = json!({});
    check(&invalid, "must be nonempty");
    invalid["reference_intent"] = Value::Null;
    check(&invalid, "invalid type");
    invalid["reference_intent"] = json!([valid["reference_intent"]["plane_defaults"], [], []]);
    check(&invalid, "object with named fields");
    let stored = &valid["reference_intent"];
    let default = &stored["plane_defaults"][0];
    let profile = &stored["profiles"][0];
    let (signal_index, signal) = profile["signals"].as_array().unwrap().iter().enumerate().find(|(_, row)| row.get("below").is_some()).unwrap();
    let above = &signal["above"];
    let row = format!("/profiles/0/signals/{signal_index}");
    for (pointer, positional) in [
        ("/plane_defaults/0".into(), json!([default["layer"], default["net"]])),
        ("/profiles/0".into(), json!([profile["id"], profile["name"], profile["signals"]])),
        (row.clone(), json!([signal["signal_layer"], signal["above"], signal["below"]])),
        (format!("{row}/above"), json!([above["layer"], above["net"]])),
    ] {
        let mut malformed = valid.clone();
        *malformed["reference_intent"].pointer_mut(&pointer).unwrap() = positional;
        check(&malformed, "object with named fields");
        let snapshot = s.snapshot().unwrap();
        let params = json!({"setup":setup,"reference_intent":malformed["reference_intent"],"expected_revision":s.revision()});
        for command in [PREVIEW_BOARD_SETUP, SET_BOARD_SETUP] {
            let err = s.apply(command, &params).unwrap_err();
            assert!(err.to_string().contains("object with named fields"), "{pointer}, {command}: {err}");
            assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
        }
    }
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

/// Reference intent and a zone island area limit share one header: the board saves under the
/// reference-intent format, which carries the island-limit records, and reopens byte-identically.
/// Clearing the intent restores the exact island-only format-73 bytes, so neither feature hides
/// the other's records or numbers.
#[test]
fn reference_intent_carries_a_zone_island_area_limit() {
    let (mut s, layers, nets) = fixture();
    let board = s.project().unwrap().board_target().unwrap().board;
    let corners = [(0, 0), (20_000_000, 0), (20_000_000, 12_000_000), (0, 12_000_000)].map(|(x_nm, y_nm)| json!({"x_nm":x_nm,"y_nm":y_nm}));
    edit(
        &mut s,
        crate::board::zones::ADD_ZONE,
        json!({"board":board,"layer":layers[1],"net":nets[0],
        "points":corners,"options":{"connection":"solid","priority":0,"thermal_gap_nm":300_000,"spoke_width_nm":300_000,
        "min_island_area_nm2":0,"remove_unconnected_islands":false,"min_unconnected_island_area_nm2":250_000}}),
    );
    let island_only = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = s.snapshot().unwrap().board_document_path().unwrap();
    let island_board: Value = serde_json::from_slice(&island_only[&path]).unwrap();
    assert_eq!(island_board["format"], "pcbcraft-board/73", "the island limit alone keeps its own header");

    let setup = json!(s.project().unwrap().board_setup().unwrap());
    edit(
        &mut s,
        SET_BOARD_SETUP,
        json!({"board":board,"setup":setup,
        "reference_intent":{"plane_defaults":[{"layer":layers[2],"net":nets[1]}]}}),
    );
    let both = encode_documents(s.snapshot().unwrap()).unwrap();
    let both_board: Value = serde_json::from_slice(&both[&path]).unwrap();
    assert_eq!(both_board["format"], "pcbcraft-board/83", "reference intent outranks the island limit");
    assert_eq!(both_board["zones"][0]["options"]["min_unconnected_island_area_nm2"], json!(250_000), "the island record survives");

    let reopened = decode_documents(&both).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), both, "the combined board reopens byte-identically");

    let setup = json!(reopened.board_setup().unwrap());
    edit(&mut s, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"reference_intent":{}}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), island_only, "clearing intent restores the island-only bytes");
}

/// A curved Board Outline, a zone on two copper layers with a minimum width and reference intent
/// share format 85 and reopen byte-identically. The older reference headers refuse
/// drawing arcs. Clearing the intent restores the curved-only bytes, and deleting
/// the outline restores the zone's earlier format.
#[test]
fn reference_intent_carries_a_curved_outline_and_a_multi_layer_minimum_width_zone() {
    let (mut s, layers, nets) = fixture();
    let board = s.project().unwrap().board_target().unwrap().board;
    let path = s.snapshot().unwrap().board_document_path().unwrap();
    let format =
        |documents: &crate::persistence::Documents| -> Value { serde_json::from_slice::<Value>(&documents[&path]).unwrap()["format"].clone() };
    let corners = [(5_000_000, -2_000_000), (9_000_000, -2_000_000), (9_000_000, 2_000_000), (5_000_000, 2_000_000)]
        .map(|(x_nm, y_nm)| json!({"x_nm":x_nm,"y_nm":y_nm}));
    edit(
        &mut s,
        crate::board::zones::ADD_ZONE,
        json!({"board":board,"layers":[layers[1],layers[2]],"net":nets[0],
        "points":corners,"options":{"connection":"solid","priority":0,"thermal_gap_nm":300_000,"spoke_width_nm":300_000,
        "min_island_area_nm2":0,"remove_unconnected_islands":false,"min_width_nm":150_000}}),
    );
    let zone_only = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(format(&zone_only), "pcbcraft-board/75", "the minimum-width multi-layer zone alone keeps its own header");

    let outline = s.project().unwrap().board_setup().unwrap().layers().iter().find(|layer| layer.purpose == setup::LayerPurpose::Outline).unwrap().id;
    let arcs: Vec<Value> = [0, 1].map(|edge| json!({"edge":edge,"center":{"x_nm":10_000_000,"y_nm":0},"direction":"clockwise"})).into();
    edit(&mut s, crate::ADD_DRAWING, json!({"layer":outline,"points":[{"x_nm":0,"y_nm":0},{"x_nm":20_000_000,"y_nm":0}],"closed":true,"arcs":arcs}));
    let curved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(format(&curved), "pcbcraft-board/85", "without intent the curved outline keeps its gated header");

    let setup = json!(s.project().unwrap().board_setup().unwrap());
    edit(
        &mut s,
        SET_BOARD_SETUP,
        json!({"board":board,"setup":setup,
        "reference_intent":{"plane_defaults":[{"layer":layers[3],"net":nets[1]}]}}),
    );
    let all = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(format(&all), "pcbcraft-board/85", "drawing arcs determine the format even with reference intent");
    let reopened = decode_documents(&all).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), all, "the combined board reopens byte-identically");
    let zone = &reopened.board.zones[0];
    let mut zone_layers = vec![layers[1], layers[2]];
    zone_layers.sort();
    let mut reopened_layers = zone.layers.clone();
    reopened_layers.sort();
    assert_eq!((reopened_layers, zone.options.min_width_nm), (zone_layers, 150_000));
    let curve = reopened.board.drawings.as_ref().unwrap().items.iter().find(|item| !item.arcs.is_empty()).unwrap();
    assert!(curve.closed && curve.arcs.len() == 2 && curve.layer == outline);
    assert!(!reopened.board.reference_intent.is_empty());

    let relabel = |to: &str| {
        let mut documents = all.clone();
        let mut doc: Value = serde_json::from_slice(&documents[&path]).unwrap();
        doc["format"] = json!(to);
        documents.insert(path.clone(), serde_json::to_vec_pretty(&doc).unwrap());
        decode_documents(&documents).map(drop).unwrap_err()
    };
    for older in ["pcbcraft-board/76", "pcbcraft-board/82", "pcbcraft-board/83", "pcbcraft-board/84"] {
        assert!(relabel(older).contains("curved drawings require"), "{older}");
    }

    let setup = json!(reopened.board_setup().unwrap());
    edit(&mut s, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"reference_intent":{}}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), curved, "clearing intent restores the curved bytes");
    let drawing = s.project().unwrap().board.drawings.as_ref().unwrap().items.iter().find(|item| !item.arcs.is_empty()).unwrap().id;
    edit(&mut s, crate::DELETE_DRAWING, json!({"drawing":drawing}));
    let restored = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(format(&restored), "pcbcraft-board/75", "deleting the outline restores the zone header");
    assert_eq!(encode_documents(decode_documents(&restored).unwrap()).unwrap(), restored);
}

/// The sticky pad-override compatibility marker survives behind the reference headers: the
/// /73 write carries it explicitly, the reopen restores it, and clearing the intent returns
/// the exact /60 bytes instead of falling to /59.
#[test]
fn pad_override_marker_survives_the_reference_headers() {
    let (mut s, layers, nets) = fixture();
    let edit = |s: &mut Session, id, mut params: Value| {
        params["expected_revision"] = json!(s.revision());
        s.apply(id, &params).unwrap();
    };
    // Place a footprint, then apply and reset one override: the sticky format marker stays
    // set with no overrides left.
    let symbol = s.project().unwrap().symbols().first().unwrap().id();
    edit(&mut s, crate::PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}));
    let view = s.project().unwrap().board_view(s.project().unwrap().board_target().unwrap()).unwrap();
    let footprint = view.footprints().next().unwrap().id;
    let pad = view.footprints().next().unwrap().pads.first().unwrap().number.clone();
    let target = s.project().unwrap().board_target().unwrap();
    let view = s.project().unwrap().board_view(target).unwrap();
    let mut widened = view.pad_properties(&footprint, &pad).unwrap().default.clone();
    widened.width_nm += 100_000;
    edit(
        &mut s,
        crate::board::padstack::SET_PAD_PROPERTIES,
        json!({"footprint":footprint,"pad":pad,"properties":serde_json::to_value(&widened).unwrap()}),
    );
    edit(&mut s, crate::board::padstack::SET_PAD_PROPERTIES, json!({"footprint":footprint,"pad":pad,"properties":null}));
    let flagged = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = s.snapshot().unwrap().board_document_path().unwrap();
    let flagged_board: Value = serde_json::from_slice(&flagged[&path]).unwrap();
    assert_eq!(flagged_board["format"], "pcbcraft-board/60", "the sticky marker picks format 60");

    // Adding reference intent outranks the marker; the explicit record keeps it recoverable.
    let setup = json!(s.project().unwrap().board_setup().unwrap());
    let board_id = s.project().unwrap().board_target().unwrap().board;
    edit(
        &mut s,
        SET_BOARD_SETUP,
        json!({"board":board_id,"setup":setup,
        "reference_intent":{"plane_defaults":[{"layer":layers[1],"net":nets[0]}]}}),
    );
    let intent = encode_documents(s.snapshot().unwrap()).unwrap();
    let intent_board: Value = serde_json::from_slice(&intent[&path]).unwrap();
    assert_eq!(intent_board["format"], "pcbcraft-board/83");
    assert_eq!(intent_board["pad_override_format"], true, "the marker ships as an explicit record");

    let reopened = decode_documents(&intent).unwrap();
    assert!(reopened.board.pad_override_format, "the reopen restores the sticky marker");
    assert_eq!(encode_documents(reopened.clone()).unwrap(), intent, "the resave is byte-identical");

    // Clearing the intent restores the exact flagged /60 bytes, not /59.
    let setup = json!(reopened.board_setup().unwrap());
    let mut s2 = Session::default();
    s2.open_snapshot(reopened);
    let board_id = s2.project().unwrap().board_target().unwrap().board;
    edit(&mut s2, SET_BOARD_SETUP, json!({"board":board_id,"setup":setup,"reference_intent":{}}));
    assert_eq!(encode_documents(s2.snapshot().unwrap()).unwrap(), flagged, "clearing intent restores the /60 bytes");
}

/// A reference-only setup edit changes no pour input, so the completed fill stays served
/// instead of blanking until a refill; a physical stackup edit still invalidates it.
#[test]
fn reference_only_setup_keeps_the_completed_fill_served() {
    let (mut s, layers, nets) = fixture();
    let board = s.project().unwrap().board_target().unwrap().board;
    // A local net label makes the schematic require the project graph, so the reference-only
    // apply also passes the named-graph invalidation path this regression guards.
    let symbol = &s.project().unwrap().symbols()[0];
    let at = symbol.pins()[symbol.unit_definition().pin_index("1").unwrap()];
    edit(&mut s, crate::net_labels::ADD, json!({"name":"SHIELD","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    let setup = json!(s.project().unwrap().board_setup().unwrap());
    let outline = {
        let view = s.project().unwrap().board_view(s.project().unwrap().board_target().unwrap()).unwrap();
        view.layers().iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id
    };
    let corners = [(0, 0), (20_000_000, 0), (20_000_000, 12_000_000), (0, 12_000_000)].map(|(x_nm, y_nm)| json!({"x_nm":x_nm,"y_nm":y_nm}));
    edit(&mut s, crate::ADD_DRAWING, json!({"board":board,"layer":outline,"points":corners,"closed":true}));
    edit(
        &mut s,
        crate::board::zones::ADD_ZONE,
        json!({"board":board,"layer":layers[1],"net":nets[0],
        "points":corners,"options":{"connection":"solid","priority":0,"thermal_gap_nm":300_000,"spoke_width_nm":300_000,"min_island_area_nm2":0,"remove_unconnected_islands":false}}),
    );
    s.execute(crate::REFILL_ZONES, &json!({"board":board})).unwrap();
    let ready = s.project().unwrap().board_view(s.project().unwrap().board_target().unwrap()).unwrap().observe_zone_fill().1;
    assert!(matches!(ready, crate::board::fill::FillObservation::Ready { .. }), "the pour completes first");

    edit(
        &mut s,
        SET_BOARD_SETUP,
        json!({"board":board,"setup":setup,
        "reference_intent":{"plane_defaults":[{"layer":layers[1],"net":nets[0]}]}}),
    );
    let kept = s.project().unwrap().board_view(s.project().unwrap().board_target().unwrap()).unwrap().observe_zone_fill().1;
    assert!(matches!(kept, crate::board::fill::FillObservation::Ready { .. }), "a reference-only edit keeps the completed pour served");

    // A physical stackup change still drops the completed result, as before.
    let mut physical = json!(s.project().unwrap().board_setup().unwrap());
    let layer = physical["layers"].as_array_mut().unwrap().iter_mut().find(|layer| layer["purpose"] == "outline").unwrap();
    layer["name"] = json!("Renamed outline");
    edit(&mut s, SET_BOARD_SETUP, json!({"board":board,"setup":physical,"reference_intent":{}}));
    let dropped = s.project().unwrap().board_view(s.project().unwrap().board_target().unwrap()).unwrap().observe_zone_fill().1;
    assert!(!matches!(dropped, crate::board::fill::FillObservation::Ready { .. }), "a physical edit still invalidates the pour");
}

/// A split with four terminals preserves one active UUID, but every old choice loses its
/// attestation independently. Only the reviewed binding becomes ready; Undo and reopen keep
/// that difference, and a newly selected child is reviewed without redirecting any other use.
#[test]
fn surviving_uuid_requires_explicit_per_binding_reaffirmation() {
    use ReferenceBindingState::{Ready, Split};

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    for x in 0..5 {
        edit(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x*25_400_000,"y_nm":0}));
    }
    let pins = pins(&s);
    edit(&mut s, CONNECT_PINS, json!({"from":pins[0],"to":pins[1]}));
    let net = s.project().unwrap().net_registry.records[0].id;
    edit(&mut s, CONNECT_PINS, json!({"from":pins[1],"to":pins[2]}));
    let middle = s.project().unwrap().wires().last().unwrap().id();
    edit(&mut s, CONNECT_PINS, json!({"from":pins[2],"to":pins[3]}));
    let alternate_cut = s.project().unwrap().wires().last().unwrap().id();
    edit(&mut s, CONNECT_PINS, json!({"from":pins[3],"to":pins[4]}));

    let project = s.project().unwrap();
    let board = project.board_target().unwrap().board;
    let setup = project.board_setup().unwrap();
    let layers: Vec<_> = setup.copper_stack().map(|row| row.layer).collect();
    let outline = setup.layers().iter().find(|layer| layer.purpose == setup::LayerPurpose::Outline).unwrap().id;
    let setup = json!(setup);
    let points = [[0, 0], [5_000_000, 0], [5_000_000, 5_000_000], [0, 5_000_000]].map(|[x, y]| json!({"x_nm":x,"y_nm":y}));
    edit(&mut s, crate::ADD_DRAWING, json!({"board":board,"layer":outline,"points":points,"closed":true}));
    let profile = Uuid::from_u128(55);
    let default = ReferenceBinding::PlaneDefault { layer: layers[1] };
    let below = ReferenceBinding::ProfileSide { profile, signal_layer: layers[0], side: ReferenceSide::Below };
    let intent = json!({"plane_defaults":[{"layer":layers[1],"net":net}],"profiles":[{"id":profile,"name":"L2 return",
        "signals":[{"signal_layer":layers[0],"below":{"layer":layers[1],"net":net}}]}]});
    edit(&mut s, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"reference_intent":intent}));
    let board_path = s.project().unwrap().board_document_path().unwrap();
    let branch_base = s.snapshot().unwrap();
    let before = encode_documents(branch_base.clone()).unwrap();
    let pair = |project: &crate::Project| {
        let view = project.boards().next().unwrap();
        (view.reference_binding_state(default).unwrap(), view.reference_binding_state(below).unwrap())
    };
    assert_eq!(pair(s.project().unwrap()), (Ready, Ready));

    edit(&mut s, DELETE_WIRE, json!({"wire":middle}));
    let split = s.snapshot().unwrap();
    assert_eq!(split.zone_net_state(net), "active");
    let child = split.net_registry.records.iter().find(|record| record.lineage.iter().any(|source| source.net == Some(net))).unwrap().id;
    assert_eq!(split.zone_net_state(child), "active");
    assert_eq!(pair(&split), (Split, Split));
    let split_bytes = encode_documents(split.clone()).unwrap();
    assert_eq!(split_bytes[&board_path], before[&board_path], "an electrical edit does not rewrite board intent");
    // A layer-only move that keeps the binding's net UUID does not reaffirm the split: the
    // saved review stays, so the copper check keeps reporting the review state.
    {
        let mut moved = intent.clone();
        let other = if json!(moved["profiles"][0]["signals"][0]["below"]["layer"]) == json!(layers[1]) { layers[2] } else { layers[1] };
        moved["profiles"][0]["signals"][0]["below"]["layer"] = json!(other);
        edit(&mut s, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"reference_intent":moved}));
        assert_eq!(pair(s.project().unwrap()), (Split, Split), "a layer move alone does not reaffirm a split net");
        s.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &split), "undo returns to the split snapshot");
    }

    let reopened = decode_documents(&split_bytes).unwrap();
    assert_eq!(pair(&reopened), (Split, Split));
    assert_eq!(encode_documents(reopened).unwrap(), split_bytes);

    edit(&mut s, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"reference_intent":intent}));
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &split), "a whole-form resend is not an acknowledgement");
    let mut renamed = intent.clone();
    renamed["profiles"][0]["name"] = json!("L2 return renamed");
    edit(&mut s, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"reference_intent":renamed}));
    assert_eq!(pair(s.project().unwrap()), (Split, Split), "untargeted editing does not reset review");
    s.apply("edit.undo", &Value::Null).unwrap();

    let mut confirm = json!({"board":board,"setup":setup,"review_reference_bindings":[default]});
    edit(&mut s, PREVIEW_BOARD_SETUP, confirm.clone());
    let review = s.board_setup_preview().unwrap();
    assert!(review.can_apply);
    assert_eq!(review.changes.review_reference_bindings, [default]);
    assert_eq!(review.changes.reference_intent, None);
    confirm["plan_token"] = json!(review.plan_token);
    let mut tampered = confirm.clone();
    tampered["review_reference_bindings"] = json!([below]);
    tampered["expected_revision"] = json!(s.revision());
    assert!(s.apply(SET_BOARD_SETUP, &tampered).unwrap_err().to_string().contains("does not match"));
    edit(&mut s, SET_BOARD_SETUP, confirm);
    assert_eq!(pair(s.project().unwrap()), (Ready, Split));
    let acknowledged = encode_documents(s.snapshot().unwrap()).unwrap();
    let native: Value = serde_json::from_slice(&acknowledged[&board_path]).unwrap();
    assert_eq!(native["format"], "pcbcraft-board/84");
    let expected = descendant_only_digest(net, &[child]);
    assert_eq!(native["reference_intent"]["reviewed_lineage"], json!([{"binding":default,"branch_fingerprint":expected}]));
    let reopened = decode_documents(&acknowledged).unwrap();
    assert!(crate::persistence::has_current_write_formats(&acknowledged, &reopened));
    assert_eq!(pair(&reopened), (Ready, Split));
    assert_eq!(encode_documents(reopened).unwrap(), acknowledged);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(pair(s.project().unwrap()), (Split, Split));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), split_bytes);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(pair(s.project().unwrap()), (Ready, Split));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), acknowledged);
    let revision = s.revision();
    edit(&mut s, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"review_reference_bindings":[default]}));
    assert_eq!(s.revision(), revision);

    let mut rebound = intent;
    rebound["profiles"][0]["signals"][0]["below"]["net"] = json!(child);
    edit(&mut s, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"reference_intent":rebound}));
    let view = s.project().unwrap().boards().next().unwrap();
    assert_eq!(view.reference_intent().binding_target(below).unwrap().net, child);
    assert_eq!(pair(s.project().unwrap()), (Ready, Ready));
    assert_eq!(view.reference_intent().plane_default(layers[1]), Some(net));
    assert!(view.zones().is_empty());

    // Git can choose independent, byte-for-byte native documents from two valid histories.
    // Both split the same parent once, but review on this branch cannot authorize the other.
    let mut alternate = Session::default();
    alternate.open_snapshot(branch_base);
    edit(&mut alternate, DELETE_WIRE, json!({"wire":alternate_cut}));
    assert_eq!(pair(alternate.project().unwrap()), (Split, Split));
    let other = direct_branches(&alternate.project().unwrap().net_registry, net);
    assert_eq!(other.len(), 1);
    assert_ne!(other[0], child);
    let mut mixed = encode_documents(alternate.snapshot().unwrap()).unwrap();
    mixed.insert(board_path.clone(), acknowledged[&board_path].clone());
    alternate.open_snapshot(decode_documents(&mixed).unwrap());
    assert_eq!(encode_documents(alternate.snapshot().unwrap()).unwrap(), mixed);
    assert_eq!(pair(alternate.project().unwrap()), (Split, Split));
    assert_eq!(pair(alternate.project().unwrap()), (Split, Split), "a reviewed binding from another branch authorizes nothing here");
    assert_eq!(encode_documents(alternate.snapshot().unwrap()).unwrap(), mixed);
    edit(&mut alternate, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"review_reference_bindings":[default]}));

    // Exercise the historical wire format in the decoder, not a hand-edit in a product workflow.
    let raw = std::str::from_utf8(&acknowledged[&board_path]).unwrap();
    let historical =
        raw.replace("pcbcraft-board/84", "pcbcraft-board/83").replace(&format!(r#""branch_fingerprint":"{expected}""#), r#""splits_seen":1"#);
    assert_ne!(raw, historical);
    let mut old_docs = acknowledged.clone();
    old_docs.insert(board_path.clone(), historical.into_bytes());
    let legacy = decode_documents(&old_docs).unwrap();
    assert!(crate::persistence::has_current_write_formats(&old_docs, &legacy));
    assert_eq!(encode_documents(legacy.clone()).unwrap(), old_docs);
    assert_eq!(pair(&legacy), (Split, Split));

    let mut positional_count: Value = serde_json::from_slice(&old_docs[&board_path]).unwrap();
    positional_count["reference_intent"]["reviewed_lineage"][0] = json!([default, 1]);
    let mut positional_binding = native.clone();
    positional_binding["reference_intent"]["reviewed_lineage"][0]["binding"] = json!(["plane_default", layers[1]]);
    for invalid in [positional_count, positional_binding] {
        let mut bad = acknowledged.clone();
        bad.insert(board_path.clone(), serde_json::to_vec(&invalid).unwrap());
        let err = decode_documents(&bad).expect_err("positional review data must not load");
        assert!(err.contains("object with named fields"), "{err}");
    }
    let snapshot = s.snapshot().unwrap();
    let positional_selector = json!({"board":board,"setup":setup,"expected_revision":s.revision(),
        "review_reference_bindings":[["plane_default",layers[1]]]});
    for command in [PREVIEW_BOARD_SETUP, SET_BOARD_SETUP] {
        let err = s.apply(command, &positional_selector).unwrap_err();
        assert!(
            err.to_string().contains("must list distinct valid reference binding selectors")
                || err.to_string().contains("invalid type: sequence, expected an object with named fields"),
            "{command}: {err}"
        );
        assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    }
    let mut legacy_session = Session::default();
    legacy_session.open_snapshot(legacy);
    assert_eq!(pair(legacy_session.project().unwrap()), (Split, Split), "a legacy review from a dropped split authorizes nothing");
    edit(&mut legacy_session, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"review_reference_bindings":[default]}));
    assert_eq!(encode_documents(legacy_session.snapshot().unwrap()).unwrap(), acknowledged);

    // Dropping the logical split entirely likewise cannot revive an old, nonempty review.
    // Explicit review of the unsplit branch clears the row and restores the older header.
    for reviewed_board in [&acknowledged[&board_path], &old_docs[&board_path]] {
        let mut rolled_back = before.clone();
        rolled_back.insert(board_path.clone(), reviewed_board.clone());
        let mut reverted = Session::default();
        reverted.open_snapshot(decode_documents(&rolled_back).unwrap());
        assert_eq!(pair(reverted.project().unwrap()), (Split, Ready));
        assert_eq!(encode_documents(reverted.snapshot().unwrap()).unwrap(), rolled_back);
        edit(&mut reverted, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"review_reference_bindings":[default]}));
        assert_eq!(pair(reverted.project().unwrap()), (Ready, Ready));
        assert_eq!(encode_documents(reverted.snapshot().unwrap()).unwrap(), before);
    }

    let mut curved = Session::default();
    curved.open_snapshot(decode_documents(&acknowledged).unwrap());
    let outline =
        curved.project().unwrap().board_setup().unwrap().layers().iter().find(|layer| layer.purpose == setup::LayerPurpose::Outline).unwrap().id;
    let arcs: Vec<Value> = [0, 1].map(|edge| json!({"edge":edge,"center":{"x_nm":10_000_000,"y_nm":0},"direction":"clockwise"})).into();
    edit(
        &mut curved,
        crate::ADD_DRAWING,
        json!({"layer":outline,"points":[{"x_nm":0,"y_nm":0},{"x_nm":20_000_000,"y_nm":0}],"closed":true,"arcs":arcs}),
    );
    let curved_documents = encode_documents(curved.snapshot().unwrap()).unwrap();
    let saved: Value = serde_json::from_slice(&curved_documents[&board_path]).unwrap();
    assert_eq!(saved["format"], "pcbcraft-board/85");
    assert_eq!(saved["reference_intent"]["reviewed_lineage"], native["reference_intent"]["reviewed_lineage"]);
    assert_eq!(encode_documents(decode_documents(&curved_documents).unwrap()).unwrap(), curved_documents);

    let mut malformed = acknowledged;
    let mut invalid = native;
    invalid["reference_intent"]["reviewed_lineage"][0]["splits_seen"] = json!(2);
    malformed.insert(board_path.clone(), serde_json::to_vec(&invalid).unwrap());
    assert!(decode_documents(&malformed).unwrap_err().contains("well-formed review rows"));
    invalid["reference_intent"]["reviewed_lineage"][0].as_object_mut().unwrap().remove("splits_seen");
    invalid["format"] = json!("pcbcraft-board/83");
    malformed.insert(board_path, serde_json::to_vec(&invalid).unwrap());
    assert!(decode_documents(&malformed).unwrap_err().contains("exact reference review requires board format 84"));
}

/// Derive the fixture's direct branches without the production fingerprint or its traversal.
fn direct_branches(registry: &Registry, net: Uuid) -> Vec<Uuid> {
    registry.records.iter().filter(|row| row.lineage.iter().any(|source| source.net == Some(net))).map(|row| row.id).collect()
}

/// The v1 descendant-only digest encoding, independent of the current review implementation;
/// the digest version is separate from any board format number.
fn descendant_only_digest(net: Uuid, branches: &[Uuid]) -> String {
    let mut digest = Sha256::new();
    digest.update(b"pcbcraft:reference-branches:1\0");
    digest.update(net.as_bytes());
    for id in branches {
        digest.update(id.as_bytes());
    }
    format!("{:x}", digest.finalize())
}

/// Saving a review after resolving a split cannot authorize a different resolution of that same
/// split. Both histories have the same descendant IDs; it is the restored branch that differs.
#[test]
fn review_cannot_cross_resolutions_of_the_same_ambiguous_split() {
    use crate::{ADD_DRAWING, DELETE_ITEMS, nets::RESOLVE_AMBIGUITY, selection::Selection};
    use ReferenceBindingState::{Ambiguous, Ready, Split};

    let mut left = Session::default();
    left.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut left, INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    for x in 0..6 {
        edit(&mut left, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x*25_400_000,"y_nm":0}));
    }
    let pins = pins(&left);
    edit(&mut left, CONNECT_PINS, json!({"from":pins[0],"to":pins[1]}));
    let net = left.project().unwrap().net_registry.records[0].id;
    for (a, b) in [(0, 2), (2, 3), (0, 4), (4, 5)] {
        edit(&mut left, CONNECT_PINS, json!({"from":pins[a],"to":pins[b]}));
    }

    let view = left.project().unwrap().boards().next().unwrap();
    let board = view.target.board;
    let setup = view.setup().unwrap();
    let layers: Vec<_> = setup.copper_stack().map(|row| row.layer).collect();
    let outline = setup.layers().iter().find(|layer| layer.purpose == setup::LayerPurpose::Outline).unwrap().id;
    let setup = json!(setup);
    let points = [[0, 0], [5_000_000, 0], [5_000_000, 5_000_000], [0, 5_000_000]].map(|[x, y]| json!({"x_nm":x,"y_nm":y}));
    edit(&mut left, ADD_DRAWING, json!({"board":board,"layer":outline,"points":points,"closed":true}));
    let profile = Uuid::from_u128(56);
    let default = ReferenceBinding::PlaneDefault { layer: layers[1] };
    let below = ReferenceBinding::ProfileSide { profile, signal_layer: layers[0], side: ReferenceSide::Below };
    let intent = json!({"plane_defaults":[{"layer":layers[1],"net":net}],"profiles":[{"id":profile,"name":"L2 return",
        "signals":[{"signal_layer":layers[0],"below":{"layer":layers[1],"net":net}}]}]});
    edit(&mut left, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"reference_intent":intent}));

    let removed = Selection {
        symbols: [pins[0]["symbol"].as_str().unwrap().into(), pins[1]["symbol"].as_str().unwrap().into()].into(),
        ..Selection::default()
    };
    edit(&mut left, DELETE_ITEMS, json!({"items":removed}));
    let common = left.snapshot().unwrap();
    let path = common.board_document_path().unwrap();
    let states = |project: &crate::Project| {
        let view = project.boards().next().unwrap();
        (view.reference_binding_state(default).unwrap(), view.reference_binding_state(below).unwrap())
    };
    let review = json!({"board":board,"setup":setup,"review_reference_bindings":[default,below]});
    assert_eq!(states(&common), (Ambiguous, Ambiguous));
    let branches = direct_branches(&common.net_registry, net);
    assert_eq!(branches.len(), 2);

    edit(&mut left, RESOLVE_AMBIGUITY, json!({"net":net,"anchor":pins[2]}));
    assert_eq!(states(left.project().unwrap()), (Split, Split));
    edit(&mut left, SET_BOARD_SETUP, review.clone());
    let left_snapshot = left.snapshot().unwrap();
    assert_eq!(states(&left_snapshot), (Ready, Ready));
    let left_docs = encode_documents(left_snapshot.clone()).unwrap();
    assert_eq!(states(&decode_documents(&left_docs).unwrap()), (Ready, Ready));
    let view = left_snapshot.boards().next().unwrap();
    assert_eq!(view.reference_bindings_needing_review().count(), 0);

    // Exercise the previous v1 digest in the decoder: it is not a second authoring path.
    let v1 = descendant_only_digest(net, &branches);
    let current = branch_fingerprint(&left_snapshot.net_registry, net).unwrap();
    assert_ne!(v1, current);
    let mut old_docs = left_docs.clone();
    let old_board = std::str::from_utf8(&left_docs[&path]).unwrap().replace(&current, &v1);
    old_docs.insert(path.clone(), old_board.into_bytes());
    let old = decode_documents(&old_docs).unwrap();
    assert_eq!(encode_documents(old.clone()).unwrap(), old_docs);
    assert_eq!(states(&old), (Split, Split));

    let mut right = Session::default();
    right.open_snapshot(common);
    edit(&mut right, RESOLVE_AMBIGUITY, json!({"net":net,"anchor":pins[4]}));
    let right_snapshot = right.snapshot().unwrap();
    assert_eq!(states(&right_snapshot), (Split, Split));
    assert_eq!(direct_branches(&left_snapshot.net_registry, net), branches);
    assert_eq!(direct_branches(&right_snapshot.net_registry, net), branches);
    assert_ne!(left_snapshot.net_registry.record(net).unwrap().primary, right_snapshot.net_registry.record(net).unwrap().primary);

    // Both versions are command-authored. Combine only the independently saved board and
    // schematic/network documents, as a folder history merge can do without touching records.
    let mut mixed = encode_documents(right_snapshot).unwrap();
    mixed.insert(path.clone(), left_docs[&path].clone());
    let reopened = decode_documents(&mixed).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), mixed);
    right.open_snapshot(reopened);
    assert_eq!(states(right.project().unwrap()), (Split, Split), "a review of the other resolution is not authority");
    assert_eq!(encode_documents(right.snapshot().unwrap()).unwrap(), mixed);

    edit(&mut right, SET_BOARD_SETUP, review);
    assert_eq!(states(right.project().unwrap()), (Ready, Ready));
    edit(&mut right, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"review_reference_bindings":[default]}));
    assert_eq!(states(right.project().unwrap()), (Ready, Ready));
}

/// The dimension follow setting has no copper effect either: a board with an arc or a teardrop
/// takes Keep layout, saves it beside that geometry and reopens to the same bytes.
#[test]
fn the_dimension_follow_setting_keeps_arcs_and_teardrops() {
    for arc in [true, false] {
        let (mut s, layers, _) = fixture();
        let board = s.project().unwrap().board_target().unwrap().board;
        add_retained_geometry(&mut s, board, layers[0], arc);
        s.execute("pcb.set_dimension_follow", &json!({"mode":"keep_layout","expected_revision":s.revision()})).unwrap();
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        let reopened = decode_documents(&saved).unwrap();
        assert!(reopened.boards().next().unwrap().keeps_layout(), "arc {arc}");
        assert_eq!(encode_documents(reopened).unwrap(), saved, "arc {arc}");
    }
}
