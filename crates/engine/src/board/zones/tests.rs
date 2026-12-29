use super::*;
use crate::{
    CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR,
    persistence::{decode_documents, encode_documents},
};
/// Build meaningful unnamed nets through production commands, with explicit physical ownership.
fn fixture() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    for x in [0, 25_400_000, 50_800_000] {
        edit(&mut s, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0})).unwrap();
    }
    edit(&mut s, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}})).unwrap();
    edit(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})).unwrap();
    s
}
/// Encode a supported pre-numbering snapshot through the native codec, as the registry tests
/// do, so promotion is still covered independently from current eager net numbering.
fn legacy_fixture() -> Session {
    let mut s = fixture();
    let mut project = s.snapshot().unwrap().as_ref().clone();
    project.net_registry = Arc::default();
    project.named_graph = Arc::default();
    for sheet in Arc::make_mut(&mut project.sheets) {
        sheet.connectivity = Arc::default();
    }
    let documents = encode_documents(Arc::new(project)).unwrap();
    s.open_snapshot(decode_documents(&documents).unwrap());
    s
}
/// Commands share the same revision precondition as GUI and MCP.
fn edit(s: &mut Session, id: &str, mut params: Value) -> Result<u64, CommandError> {
    params["expected_revision"] = json!(s.revision());
    s.apply(id, &params)
}
fn points() -> Vec<Point> {
    vec![
        Point { x_nm: 0, y_nm: 0 },
        Point { x_nm: 10_000_000, y_nm: 0 },
        Point { x_nm: 10_000_000, y_nm: 10_000_000 },
        Point { x_nm: 0, y_nm: 10_000_000 },
    ]
}

/// Mixed deletion publishes once, while refused zone references and unsupported copy preserve all objects.
#[test]
fn mixed_zone_selection_deletes_atomically_and_refuses_partial_copy() {
    use crate::board::clipboard::{BoardSelection, COPY, CUT, DELETE};
    let mut s = fixture();
    for _ in 0..2 {
        let params = add_params(&s);
        edit(&mut s, ADD_ZONE, params).unwrap();
    }
    let layer = s
        .project()
        .unwrap()
        .board_view(s.project().unwrap().board_target().unwrap())
        .unwrap()
        .layers()
        .into_iter()
        .find(|l| l.purpose == crate::board::setup::LayerPurpose::Silkscreen)
        .unwrap()
        .id;
    edit(&mut s, crate::ADD_DRAWING, json!({"layer":layer,"points":points(),"closed":true,"stroke_nm":150_000})).unwrap();
    let p = s.snapshot().unwrap();
    let view = p.board_view(p.board_target().unwrap()).unwrap();
    let selection = BoardSelection {
        zones: view.zones().iter().take(1).map(|z| z.id).collect(),
        drawings: view.drawings().iter().map(|d| d.id).collect(),
        ..Default::default()
    };
    let before = encode_documents(p.clone()).unwrap();
    let mut malformed = p.as_ref().clone();
    Arc::make_mut(&mut malformed.board).zones[0].points = vec![Point { x_nm: 0, y_nm: 0 }];
    assert!(crate::clipboard::validate_candidate(malformed).is_err());
    let revision = s.revision();
    let mut invalid = selection.clone();
    invalid.zones.insert(Uuid::nil());
    for command in [COPY, CUT, DELETE] {
        let params = json!({"items":if command==DELETE {&invalid}else{&selection},"expected_revision":s.revision()});
        assert!(s.execute(command, &params).is_err());
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&p, &s.snapshot().unwrap()));
    }
    for value in [json!({"zones":[Uuid::nil(),Uuid::nil()]}), json!({"zones":vec![Uuid::nil();MAX_ZONES+1]})] {
        assert!(BoardSelection::parse(&value).is_none());
    }
    s.apply(DELETE, &json!({"items":selection,"expected_revision":revision})).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(s.project().unwrap().board.zones.len(), 1);
    assert!(s.project().unwrap().board_view(s.project().unwrap().board_target().unwrap()).unwrap().drawings().is_empty());
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}
/// A zone on the first copper layer and net, with every setting stated so its format does not
/// follow the settings new zones start with.
fn add_params(s: &Session) -> Value {
    let p = s.project().unwrap();
    let board = p.board_view(p.board_target().unwrap()).unwrap();
    let layer = board.setup().unwrap().layers().iter().find(|l| l.purpose == super::super::setup::LayerPurpose::Copper).unwrap().id;
    let nets = p.inspect_net_registry().unwrap();
    json!({"layer":layer,"points":points(),"options":Options::default(),"target":{"kind":"derived","anchor":nets["nets"][0]["anchor"]}})
}
/// A zone created without settings gets the new-zone minimum width; stated settings are kept as
/// given, with an absent minimum width read as none.
#[test]
fn only_zones_created_without_settings_get_the_minimum_width() {
    let mut s = fixture();
    let width = |s: &mut Session, params: Value| {
        edit(s, ADD_ZONE, params).unwrap();
        let width = s.project().unwrap().board.zones[0].options.min_width_nm;
        s.apply("edit.undo", &Value::Null).unwrap();
        width
    };
    let stated = add_params(&s);
    assert_eq!(width(&mut s, stated.clone()), 0);
    let mut unstated = stated;
    unstated.as_object_mut().unwrap().remove("options");
    assert_eq!(width(&mut s, unstated), super::DEFAULT_MIN_WIDTH_NM);
}
/// Identity promotion and creation are one undo step, without conductive copper or fill.
#[test]
fn creation_promotion_codec_and_history_are_atomic() {
    let mut s = legacy_fixture();
    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let revision = s.revision();
    let params = add_params(&s);
    edit(&mut s, ADD_ZONE, params).unwrap();
    assert_eq!(s.revision(), revision + 1);
    let p = s.snapshot().unwrap();
    assert_eq!(p.board.zones.len(), 1);
    let zone = &p.board.zones[0];
    assert_eq!(p.zone_net_state(zone.net), "active");
    assert!(p.board.tracks.is_empty());
    assert!(p.board.vias.is_empty());
    assert!(before.net_registry.record(zone.net).is_none());
    let encoded = encode_documents(p.clone()).unwrap();
    let board_path = p.board_document_path().unwrap();
    let doc: Value = serde_json::from_slice(&encoded[board_path.as_str()]).unwrap();
    assert_eq!(doc["format"], crate::persistence::CURRENT_BOARD_FORMAT);
    assert_eq!(doc["zones"].as_array().unwrap().len(), 1);
    assert!(doc.get("fill").is_none());
    let reopened = decode_documents(&encoded).unwrap();
    assert_eq!(encode_documents(reopened).unwrap(), encoded);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), encoded);
    let id = s.project().unwrap().board.zones[0].id;
    edit(&mut s, DELETE_ZONES, json!({"zones":[id]})).unwrap();
    let remaining = encode_documents(s.snapshot().unwrap()).unwrap();
    let doc: Value = serde_json::from_slice(&remaining[board_path.as_str()]).unwrap();
    assert_eq!(doc["format"], crate::persistence::CURRENT_BOARD_FORMAT);
    assert!(doc.get("zones").is_none());
}

/// Current numbered nets keep the same identity and shared display name when zones adopt them.
#[test]
fn numbered_net_identity_and_name_are_reused() {
    let mut s = fixture();
    let before = s.snapshot().unwrap();
    let rows = before.inspect_net_registry().unwrap();
    let id: Uuid = serde_json::from_value(rows["nets"][0]["id"].clone()).unwrap();
    let documents = encode_documents(before.clone()).unwrap();
    let params = add_params(&s);
    edit(&mut s, ADD_ZONE, params).unwrap();
    let after = s.snapshot().unwrap();
    assert_eq!(after.board.zones[0].net, id);
    assert_eq!(after.net_registry, before.net_registry);
    assert_eq!(after.inspect_net_registry().unwrap()["nets"][0]["name"], rows["nets"][0]["name"]);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), documents);
}

/// Origins and zones coexist in format 21 in either creation order; removing either preserves
/// the other, with exact codec/history round trips and refusal of incompatible older headers.
#[test]
fn zones_preserve_placement_origins_in_both_creation_orders() {
    for zone_first in [false, true] {
        let mut s = fixture();
        let board_id = s.project().unwrap().board_target().unwrap().board;
        let set_origin = json!({"board":board_id,"origin":{"kind":"point","x_nm":3_000_000,"y_nm":-4_000_000}});
        if !zone_first {
            edit(&mut s, super::super::origin::SET_PLACEMENT_ORIGIN, set_origin.clone()).unwrap();
        }
        let params = add_params(&s);
        edit(&mut s, ADD_ZONE, params).unwrap();
        if zone_first {
            edit(&mut s, super::super::origin::SET_PLACEMENT_ORIGIN, set_origin).unwrap();
        }
        let both = s.snapshot().unwrap();
        let zone = both.board.zones[0].clone();
        let origin = both.board.placement_origin.clone();
        let docs = encode_documents(both.clone()).unwrap();
        let path = both.board_document_path().unwrap();
        let board: Value = serde_json::from_slice(&docs[path.as_str()]).unwrap();
        assert_eq!(board["format"], crate::persistence::CURRENT_BOARD_FORMAT);
        assert_eq!(board["zones"].as_array().unwrap().len(), 1);
        assert!(board["placement_origin"].is_object());
        assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
        for zones in [Value::Null, json!([])] {
            let mut bad = docs.clone();
            let mut value = board.clone();
            value["zones"] = zones;
            bad.insert(path.clone(), serde_json::to_vec(&value).unwrap());
            assert!(decode_documents(&bad).is_err());
        }
        let mut bad = docs.clone();
        let mut value = board;
        value["format"] = json!("pcbcraft-board/20");
        bad.insert(path.clone(), serde_json::to_vec(&value).unwrap());
        assert!(decode_documents(&bad).is_err());

        edit(&mut s, super::super::origin::SET_PLACEMENT_ORIGIN, json!({"board":board_id,"origin":null})).unwrap();
        let zones_only = s.snapshot().unwrap();
        assert_eq!(zones_only.board.zones, vec![zone.clone()]);
        let encoded = encode_documents(zones_only).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&encoded[path.as_str()]).unwrap()["format"], crate::persistence::CURRENT_BOARD_FORMAT);
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), docs);
        edit(&mut s, DELETE_ZONES, json!({"zones":[zone.id]})).unwrap();
        let origin_only = s.snapshot().unwrap();
        assert_eq!(origin_only.board.placement_origin, origin);
        let encoded = encode_documents(origin_only).unwrap();
        let value: Value = serde_json::from_slice(&encoded[path.as_str()]).unwrap();
        assert_eq!(value["format"], crate::persistence::CURRENT_BOARD_FORMAT);
        assert!(value.get("zones").is_none());
        assert_eq!(encode_documents(decode_documents(&encoded).unwrap()).unwrap(), encoded);
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), docs);
    }
}
/// Malformed/foreign net, layer, geometry and settings never publish even a promoted registry.
#[test]
fn rejected_zones_preserve_everything() {
    let mut s = fixture();
    let original = s.snapshot().unwrap();
    let valid = add_params(&s);
    let mut cases = Vec::new();
    for (key, value) in [
        ("points", json!([{"x_nm":0,"y_nm":0},{"x_nm":10,"y_nm":10},{"x_nm":0,"y_nm":10},{"x_nm":10,"y_nm":0}])),
        ("layer", json!(crate::fresh_id().unwrap())),
        ("points", json!([{"x_nm":0,"y_nm":0},{"x_nm":1,"y_nm":1}])),
    ] {
        let mut bad = valid.clone();
        bad[key] = value;
        cases.push(bad);
    }
    let mut bad = valid.clone();
    bad.as_object_mut().unwrap().remove("target");
    bad["net"] = json!(crate::fresh_id().unwrap());
    cases.push(bad);
    let mut bad = valid.clone();
    bad["options"] = json!(Options { thermal_gap_nm: 0, ..Default::default() });
    cases.push(bad);
    let mut bad = valid.clone();
    bad["target"]["anchor"]["project"] = json!(crate::fresh_id().unwrap());
    cases.push(bad);
    for bad in cases {
        let rev = s.revision();
        assert!(edit(&mut s, ADD_ZONE, bad.clone()).is_err(), "{bad}");
        assert_eq!(s.revision(), rev);
        assert!(Arc::ptr_eq(&original, &s.snapshot().unwrap()));
    }
    let mut stale = valid;
    stale["expected_revision"] = json!(s.revision() + 1);
    assert!(s.apply(ADD_ZONE, &stale).is_err());
    assert!(Arc::ptr_eq(&original, &s.snapshot().unwrap()));
}
/// Setting an existing zone preserves its UUID and no-ops; malformed storage is refused.
#[test]
fn editing_and_refused_storage() {
    let mut s = fixture();
    let params = add_params(&s);
    edit(&mut s, ADD_ZONE, params).unwrap();
    let original = s.snapshot().unwrap();
    let z = original.board.zones[0].clone();
    edit(&mut s, SET_ZONE, json!({"zone":z.id,"points":z.points})).unwrap();
    assert!(Arc::ptr_eq(&original, &s.snapshot().unwrap()));
    let options = Options { priority: 42, clearance_nm: Some(250_000), connection: Connection::Solid, ..Default::default() };
    edit(&mut s, SET_ZONE, json!({"zone":z.id,"options":options})).unwrap();
    assert_eq!(s.project().unwrap().board.zones[0].options, options);
    let project = s.snapshot().unwrap();
    let docs = encode_documents(project.clone()).unwrap();
    let path = project.board_document_path().unwrap();
    for value in [Value::Null, json!([])] {
        let mut forged = docs.clone();
        let mut board: Value = serde_json::from_slice(&forged[path.as_str()]).unwrap();
        board["zones"] = value;
        forged.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        assert!(decode_documents(&forged).is_err());
    }
    let mut forged = docs;
    let mut board: Value = serde_json::from_slice(&forged[path.as_str()]).unwrap();
    board["format"] = json!("pcbcraft-board/19");
    forged.insert(path, serde_json::to_vec(&board).unwrap());
    assert!(decode_documents(&forged).is_err());
}

/// Zone format retains locked physical copper and earlier board intent on a byte-stable reopen.
#[test]
fn zones_round_trip_with_locked_copper() {
    let mut s = fixture();
    let params = add_params(&s);
    let layer = params["layer"].clone();
    edit(&mut s, ADD_ZONE, params).unwrap();
    edit(&mut s, crate::board::track::ADD_TRACKS, json!({"layer":layer,"width_nm":250_000,"points":[points()[0],points()[1]]})).unwrap();
    let track = s.project().unwrap().board.tracks[0].id;
    let board = s.project().unwrap().board_target().unwrap().board;
    edit(&mut s, crate::board::track::SET_COPPER_LOCKED, json!({"board":board,"tracks":[track],"locked":true})).unwrap();
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&docs).unwrap();
    assert!(reopened.board.tracks[0].locked);
    assert_eq!(reopened.board.zones.len(), 1);
    assert_eq!(encode_documents(reopened).unwrap(), docs);
}
/// Exact integer checks allow concavity and large valid coordinates without admitting crossings.
#[test]
fn outline_validates_simple_bounded_polygons() {
    assert!(validate_outline(&points()).is_ok());
    let mut reverse = points();
    reverse.reverse();
    assert!(validate_outline(&reverse).is_ok());
    assert!(validate_outline(&[Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 1, y_nm: 1 }, Point { x_nm: 2, y_nm: 2 }]).is_err());
    let mut closed = points();
    closed.push(closed[0]);
    assert!(validate_outline(&closed).is_err());
    let max = crate::schematic::MAX_CENTER_NM;
    assert!(
        validate_outline(&[
            Point { x_nm: -max, y_nm: -max },
            Point { x_nm: max, y_nm: -max },
            Point { x_nm: max, y_nm: max },
            Point { x_nm: -max, y_nm: max }
        ])
        .is_ok()
    );
}
/// Anchored splits preserve the zone's branch, and a merge moves the zone to the merged net in
/// the same undoable edit (#853). The source stays retired with that recorded successor.
#[test]
fn zone_identity_follows_anchored_split_and_merge_successor() {
    let mut s = fixture();
    edit(&mut s, PLACE_RESISTOR, json!({"x_nm":75_000_000,"y_nm":0})).unwrap();
    let pins: Vec<_> = s.project().unwrap().symbols().iter().map(|symbol| json!({"symbol":symbol.id(),"terminal":"1"})).collect();
    edit(&mut s, CONNECT_PINS, json!({"from":pins[1],"to":pins[2]})).unwrap();
    let middle = s.project().unwrap().wires().last().unwrap().id();
    edit(&mut s, CONNECT_PINS, json!({"from":pins[2],"to":pins[3]})).unwrap();
    let params = add_params(&s);
    edit(&mut s, ADD_ZONE, params).unwrap();
    let original = s.project().unwrap().board.zones[0].net;
    edit(&mut s, crate::DELETE_WIRE, json!({"wire":middle})).unwrap();
    assert_eq!(s.project().unwrap().board.zones[0].net, original);
    assert_eq!(s.project().unwrap().zone_net_state(original), "active");
    assert!(s.project().unwrap().net_registry.records.iter().any(|r| r.id != original && matches!(r.state, State::Active {})));
    let before_merge = s.snapshot().unwrap();
    let split = encode_documents(before_merge.clone()).unwrap();
    edit(&mut s, CONNECT_PINS, json!({"from":pins[1],"to":pins[2]})).unwrap();
    let p = s.snapshot().unwrap();
    let merged = p.board.zones[0].net;
    assert_ne!(merged, original);
    assert_eq!(p.zone_net_state(original), "retired");
    assert!(matches!(&p.net_registry.record(original).unwrap().state, State::Retired { successors, .. } if successors == &vec![merged]));
    assert_eq!(p.zone_net_state(merged), "active");
    assert_eq!(p.inspect_zones()[0]["net_state"], "active");
    let docs = encode_documents(p).unwrap();
    let reopened = decode_documents(&docs).unwrap();
    assert_eq!(reopened.board.zones[0].net, merged);
    assert_eq!(encode_documents(reopened).unwrap(), docs);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project().unwrap().board.zones[0].net, original);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap().board, &before_merge.board), "Undo restores the earlier board itself");
    assert_eq!(s.project().unwrap().net_registry, before_merge.net_registry);
    crate::board::net_successors::assert_restored_documents(&encode_documents(s.snapshot().unwrap()).unwrap(), &split);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), docs);
}
/// Losing every stored anchor exposes ambiguity on the zone instead of choosing either branch.
#[test]
fn ambiguous_zone_target_remains_explicit_and_undoable() {
    let mut s = fixture();
    let params = add_params(&s);
    edit(&mut s, ADD_ZONE, params).unwrap();
    let net = s.project().unwrap().board.zones[0].net;
    for x in [75_000_000, 100_000_000, 125_000_000] {
        edit(&mut s, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0})).unwrap();
    }
    let pins: Vec<_> = s.project().unwrap().symbols().iter().map(|symbol| json!({"symbol":symbol.id(),"terminal":"1"})).collect();
    for (from, to) in [(0, 2), (2, 3), (0, 4), (4, 5)] {
        edit(&mut s, CONNECT_PINS, json!({"from":pins[from],"to":pins[to]})).unwrap();
    }
    let selection = crate::selection::Selection {
        symbols: [pins[0]["symbol"].as_str().unwrap().into(), pins[1]["symbol"].as_str().unwrap().into()].into(),
        ..Default::default()
    };
    edit(&mut s, crate::DELETE_ITEMS, json!({"items":selection})).unwrap();
    let p = s.snapshot().unwrap();
    assert_eq!(p.board.zones[0].net, net);
    assert_eq!(p.zone_net_state(net), "ambiguous");
    // The finding text names the unresolved source and every current candidate.
    let State::Ambiguous { branches, .. } = p.net_registry.record(net).unwrap().state.clone() else { panic!("expected an ambiguous source") };
    assert_eq!(branches.len(), 2);
    let detail = p.inactive_net_detail(net);
    for id in std::iter::once(net).chain(branches.iter().copied()) {
        assert!(detail.contains(&id.to_string()), "{detail}");
    }
    let docs = encode_documents(p).unwrap();
    let reopened = decode_documents(&docs).unwrap();
    assert_eq!(reopened.zone_net_state(net), "ambiguous");
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project().unwrap().zone_net_state(net), "active");
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), docs);
}

/// Resolving an ambiguity retires the chosen branch's provisional identity with the resolved
/// source as its successor; zones on that branch move to the source in the same undoable edit,
/// and zones on the other branch keep their live identity.
#[test]
fn resolving_an_ambiguity_moves_provisional_branch_zones_to_the_source() {
    let mut s = fixture();
    let params = add_params(&s);
    let layer = params["layer"].clone();
    edit(&mut s, ADD_ZONE, params).unwrap();
    let net = s.project().unwrap().board.zones[0].net;
    for x in [75_000_000, 100_000_000, 125_000_000] {
        edit(&mut s, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0})).unwrap();
    }
    let pins: Vec<_> = s.project().unwrap().symbols().iter().map(|symbol| json!({"symbol":symbol.id(),"terminal":"1"})).collect();
    for (from, to) in [(0, 2), (2, 3), (0, 4), (4, 5)] {
        edit(&mut s, CONNECT_PINS, json!({"from":pins[from],"to":pins[to]})).unwrap();
    }
    let selection = crate::selection::Selection {
        symbols: [pins[0]["symbol"].as_str().unwrap().into(), pins[1]["symbol"].as_str().unwrap().into()].into(),
        ..Default::default()
    };
    edit(&mut s, crate::DELETE_ITEMS, json!({"items":selection})).unwrap();
    let State::Ambiguous { branches, .. } = s.project().unwrap().net_registry.record(net).unwrap().state.clone() else {
        panic!("expected an ambiguous source")
    };
    for (offset, branch) in branches.iter().enumerate() {
        let shift = 20_000_000 * (offset as i64 + 1);
        let points: Vec<_> = points().into_iter().map(|p| Point { x_nm: p.x_nm + shift, ..p }).collect();
        edit(&mut s, ADD_ZONE, json!({"layer":layer,"points":points,"net":branch})).unwrap();
    }
    let ambiguous = encode_documents(s.snapshot().unwrap()).unwrap();
    edit(&mut s, crate::nets::RESOLVE_AMBIGUITY, json!({"net":net,"anchor":pins[2]})).unwrap();
    let p = s.snapshot().unwrap();
    let retired: Vec<_> = branches.iter().copied().filter(|branch| p.zone_net_state(*branch) == "retired").collect();
    assert_eq!(retired.len(), 1);
    let kept = branches.iter().copied().find(|branch| !retired.contains(branch)).unwrap();
    let mut nets: Vec<_> = p.board.zones.iter().map(|zone| zone.net).collect();
    nets.sort();
    let mut expected = vec![net, net, kept];
    expected.sort();
    assert_eq!(nets, expected);
    assert!(nets.iter().all(|id| p.zone_net_state(*id) == "active"));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), ambiguous);
}

/// The cap is enforced on the transaction boundary, preserving the last accepted snapshot.
#[test]
fn zone_count_and_codec_references_are_bounded() {
    let mut s = fixture();
    let mut params = add_params(&s);
    params["points"] = json!([{"x_nm":0,"y_nm":0},{"x_nm":1000000,"y_nm":0},{"x_nm":0,"y_nm":1000000}]);
    for _ in 0..MAX_ZONES {
        edit(&mut s, ADD_ZONE, params.clone()).unwrap();
    }
    let full = s.snapshot().unwrap();
    assert_eq!(full.boards().next().unwrap().zones().len(), MAX_ZONES);
    let revision = s.revision();
    assert!(edit(&mut s, ADD_ZONE, params).is_err());
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&full, &s.snapshot().unwrap()));
    let docs = encode_documents(full.clone()).unwrap();
    let path = full.board_document_path().unwrap();
    for field in ["net", "layer"] {
        let mut changed = docs.clone();
        let mut board: Value = serde_json::from_slice(&changed[path.as_str()]).unwrap();
        board["zones"][0][field] = json!(crate::fresh_id().unwrap());
        changed.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        assert!(decode_documents(&changed).is_err());
    }
}

/// Containment is exact: interior and edge points count, outside points and the notch of a
/// concave outline do not. Cutouts and their edges are outside the zone.
#[test]
fn zone_outlines_contain_interior_and_edge_points_only() {
    let p = |x: i64, y: i64| Point { x_nm: x, y_nm: y };
    let zone = Zone {
        id: Uuid::nil(),
        layers: vec![Uuid::nil()],
        net: Uuid::nil(),
        points: vec![p(0, 0), p(10, 0), p(10, 10), p(5, 5), p(0, 10)],
        holes: vec![vec![p(3, 1), p(6, 1), p(6, 4), p(3, 4)]],
        options: Options::default(),
        outline_tie: None,
    };
    for (at, inside) in [(p(2, 2), true), (p(5, 0), true), (p(10, 10), true), (p(5, 8), false), (p(11, 5), false), (p(-1, 0), false), (p(8, 6), true)]
    {
        assert_eq!(zone.contains(at), inside, "{at:?}");
    }
    assert!(!zone.contains(p(4, 2)), "cutout interior");
    assert!(!zone.contains(p(3, 2)), "cutout edge");
}

/// The board's copper layer IDs, in setup order.
fn copper(s: &Session) -> Vec<Uuid> {
    let p = s.project().unwrap();
    let board = p.board_view(p.board_target().unwrap()).unwrap();
    board.setup().unwrap().layers().iter().filter(|l| l.purpose == super::super::setup::LayerPurpose::Copper).map(|l| l.id).collect()
}

/// Read the saved board document of the current snapshot.
fn saved_board(s: &Session) -> (crate::persistence::Documents, String, Value) {
    let p = s.snapshot().unwrap();
    let docs = encode_documents(p.clone()).unwrap();
    let path = p.board_document_path().unwrap();
    let board = serde_json::from_slice(&docs[path.as_str()]).unwrap();
    (docs, path, board)
}

/// A zone takes several copper layers through `layers` (#1062): they are stored once, in
/// ascending UUID order, under board format 70, and returning to one layer restores the exact
/// single-layer bytes. Each edit is one undo step and inspection always lists `layers`.
#[test]
fn multi_layer_zones_store_a_layer_list_and_one_layer_keeps_its_bytes() {
    let mut s = fixture();
    let layers = copper(&s);
    assert_eq!(layers.len(), 2);
    let mut sorted = layers.clone();
    sorted.sort();
    let mut params = add_params(&s);
    let single = params["layer"].clone();
    edit(&mut s, ADD_ZONE, params.clone()).unwrap();
    let (one_layer, path, board) = saved_board(&s);
    assert_eq!(board["format"], crate::persistence::CURRENT_BOARD_FORMAT);
    assert_eq!(board["zones"][0]["layer"], single);
    assert!(board["zones"][0].get("layers").is_none());
    let inspected = s.project().unwrap().inspect_zones();
    assert_eq!((&inspected[0]["layer"], &inspected[0]["layers"]), (&single, &json!([single])));

    // Listing the layers in either order stores the same ascending list.
    let id = s.project().unwrap().board.zones[0].id;
    let revision = s.revision();
    let reversed: Vec<_> = sorted.iter().rev().copied().collect();
    edit(&mut s, SET_ZONE, json!({"zone":id,"layers":reversed})).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(s.project().unwrap().board.zones[0].layers, sorted);
    let (both, _, board) = saved_board(&s);
    assert_eq!(board["format"], "pcbcraft-board/70");
    assert_eq!(board["zones"][0]["layers"], json!(sorted));
    assert!(board["zones"][0].get("layer").is_none());
    assert_eq!(encode_documents(decode_documents(&both).unwrap()).unwrap(), both);
    let inspected = s.project().unwrap().inspect_zones();
    assert_eq!(inspected[0]["layers"], json!(sorted));
    assert!(inspected[0].get("layer").is_none());
    let snapshot = s.snapshot().unwrap();
    edit(&mut s, SET_ZONE, json!({"zone":id,"layers":sorted})).unwrap();
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()), "the same set is a no-op");

    // Back to one layer: zero diff against the zone that never had several.
    edit(&mut s, SET_ZONE, json!({"zone":id,"layers":[single]})).unwrap();
    assert_eq!(saved_board(&s).0[&path], one_layer[&path], "the board document returns to its one-layer bytes");
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(saved_board(&s).0, both);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(saved_board(&s).0, one_layer);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(saved_board(&s).0, both);

    // Creation takes the list directly.
    params.as_object_mut().unwrap().remove("layer");
    params["layers"] = json!(layers);
    edit(&mut s, ADD_ZONE, params).unwrap();
    assert_eq!(s.project().unwrap().board.zones.iter().filter(|zone| zone.layers == sorted).count(), 2);
}

/// Both layer fields, an empty or repeated list, a non-copper or foreign layer and a missing
/// layer are refused without publishing anything, including a promoted net.
#[test]
fn rejected_zone_layer_lists_preserve_everything() {
    let mut s = fixture();
    let layers = copper(&s);
    let silkscreen = {
        let p = s.project().unwrap();
        let board = p.board_view(p.board_target().unwrap()).unwrap();
        board.layers().into_iter().find(|l| l.purpose == super::super::setup::LayerPurpose::Silkscreen).unwrap().id
    };
    let valid = add_params(&s);
    let with = |change: &dyn Fn(&mut Value)| {
        let mut params = valid.clone();
        change(&mut params);
        params
    };
    let cases = [
        with(&|p: &mut Value| p["layers"] = json!(layers)),
        with(&|p: &mut Value| {
            p.as_object_mut().unwrap().remove("layer");
        }),
        with(&|p: &mut Value| {
            p.as_object_mut().unwrap().remove("layer");
            p["layers"] = json!([]);
        }),
        with(&|p: &mut Value| {
            p.as_object_mut().unwrap().remove("layer");
            p["layers"] = json!([layers[0], layers[0]]);
        }),
        with(&|p: &mut Value| {
            p.as_object_mut().unwrap().remove("layer");
            p["layers"] = json!([layers[0], silkscreen]);
        }),
        with(&|p: &mut Value| {
            p.as_object_mut().unwrap().remove("layer");
            p["layers"] = json!([layers[1], crate::fresh_id().unwrap()]);
        }),
        with(&|p: &mut Value| {
            p.as_object_mut().unwrap().remove("layer");
            p["layers"] = Value::Null;
        }),
    ];
    let original = s.snapshot().unwrap();
    for bad in cases {
        let revision = s.revision();
        assert!(edit(&mut s, ADD_ZONE, bad.clone()).is_err(), "{bad}");
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&original, &s.snapshot().unwrap()));
    }
    edit(&mut s, ADD_ZONE, valid).unwrap();
    let zone = s.project().unwrap().board.zones[0].clone();
    let original = s.snapshot().unwrap();
    for bad in [
        json!({"zone":zone.id,"layer":layers[0],"layers":layers}),
        json!({"zone":zone.id,"layers":[]}),
        json!({"zone":zone.id,"layers":[layers[0], silkscreen]}),
    ] {
        assert!(edit(&mut s, SET_ZONE, bad.clone()).is_err(), "{bad}");
        assert!(Arc::ptr_eq(&original, &s.snapshot().unwrap()));
    }
}

/// Stored layer lists are canonical: format 70 needs one, earlier formats and the zone
/// minimum-width format 69 refuse one, and a list must hold two or more distinct ascending
/// copper layers, never alongside `layer`.
#[test]
fn stored_zone_layer_lists_are_canonical() {
    let mut s = fixture();
    let mut sorted = copper(&s);
    sorted.sort();
    let params = add_params(&s);
    let single = params["layer"].clone();
    edit(&mut s, ADD_ZONE, params).unwrap();
    let id = s.project().unwrap().board.zones[0].id;
    let (plain, path, plain_board) = saved_board(&s);
    edit(&mut s, SET_ZONE, json!({"zone":id,"layers":sorted})).unwrap();
    let (multi, _, multi_board) = saved_board(&s);
    let decode = |docs: &crate::persistence::Documents, board: &Value, change: &dyn Fn(&mut Value)| {
        let mut board = board.clone();
        change(&mut board);
        let mut docs = docs.clone();
        docs.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        decode_documents(&docs)
    };
    assert!(decode(&multi, &multi_board, &|_: &mut Value| {}).is_ok());
    let format = plain_board["format"].clone();
    // A stored board, its documents, and the edit that should make decoding refuse it.
    type Refusal<'a> = (&'a Value, &'a crate::persistence::Documents, Box<dyn Fn(&mut Value)>);
    let refused: [Refusal; 7] = [
        (&plain_board, &plain, Box::new(|b: &mut Value| b["format"] = json!("pcbcraft-board/70"))),
        (&multi_board, &multi, Box::new(move |b: &mut Value| b["format"] = format.clone())),
        (&multi_board, &multi, Box::new(|b: &mut Value| b["zones"][0]["layers"] = json!([b["zones"][0]["layers"][0]]))),
        (&multi_board, &multi, {
            let single = single.clone();
            Box::new(move |b: &mut Value| b["zones"][0]["layer"] = single.clone())
        }),
        (&multi_board, &multi, Box::new(|b: &mut Value| b["zones"][0]["layers"] = json!([b["zones"][0]["layers"][1], b["zones"][0]["layers"][0]]))),
        (&multi_board, &multi, Box::new(|b: &mut Value| b["zones"][0]["layers"] = json!([b["zones"][0]["layers"][0], b["zones"][0]["layers"][0]]))),
        (&multi_board, &multi, Box::new(|b: &mut Value| b["zones"][0]["layers"] = Value::Null)),
    ];
    for (index, (board, docs, change)) in refused.into_iter().enumerate() {
        assert!(decode(docs, board, change.as_ref()).is_err(), "case {index}");
    }
    let min_width = decode(&multi, &multi_board, &|b: &mut Value| b["format"] = json!("pcbcraft-board/69"));
    let error = min_width.unwrap_err();
    assert!(error.contains("layers list requires board format 70, 75 or 79–101"), "format 69 keeps one layer per zone: {error}");
}

/// Whether a command's published top-level `required`, `oneOf` and `not` accept `params`.
/// Those keywords only list required names here, so presence is all they test.
fn published_selector_accepts(id: &str, params: &Value) -> bool {
    let command = crate::catalog().iter().find(|command| command.id == id).unwrap();
    let schema = command.to_json()["params"].clone();
    let present = |names: &Value| names.as_array().unwrap().iter().all(|name| params.get(name.as_str().unwrap()).is_some());
    let one = schema.get("oneOf").and_then(Value::as_array).is_none_or(|arms| arms.iter().filter(|arm| present(&arm["required"])).count() == 1);
    let not = schema.get("not").is_none_or(|not| !present(&not["required"]));
    present(&schema["required"]) && one && not
}

/// The published zone schemas state the layer selector the commands enforce (#1062): adding
/// takes exactly one of `layer` or `layers`, editing at most one, and an edit with neither keeps
/// the zone's layers. Single-layer requests valid before `layers` existed are still accepted.
#[test]
fn zone_layer_selectors_match_the_published_schema() {
    let mut s = fixture();
    let mut sorted = copper(&s);
    sorted.sort();
    let layer_only = add_params(&s);
    let single = layer_only["layer"].clone();
    let mut layers_only = layer_only.clone();
    layers_only.as_object_mut().unwrap().remove("layer");
    layers_only["layers"] = json!(sorted);
    let mut both = layer_only.clone();
    both["layers"] = json!(sorted);
    let mut neither = layer_only.clone();
    neither.as_object_mut().unwrap().remove("layer");

    // Accepted: `layer` alone (the existing single-layer request) and `layers` alone.
    for (params, stored) in [(&layer_only, vec![serde_json::from_value::<Uuid>(single.clone()).unwrap()]), (&layers_only, sorted.clone())] {
        let mut stated = params.clone();
        stated["expected_revision"] = json!(s.revision());
        assert!(published_selector_accepts(ADD_ZONE, &stated), "{stated}");
        let before: Vec<Uuid> = s.project().unwrap().board.zones.iter().map(|zone| zone.id).collect();
        edit(&mut s, ADD_ZONE, params.clone()).unwrap();
        // Zones are kept in ID order, so find the new one rather than taking the last.
        let zones = &s.project().unwrap().board.zones;
        let added = zones.iter().find(|zone| !before.contains(&zone.id)).unwrap();
        assert_eq!(added.layers, stored);
    }
    // Refused by both the schema and the command: both selectors, or neither.
    for params in [&both, &neither] {
        let mut stated = params.clone();
        stated["expected_revision"] = json!(s.revision());
        assert!(!published_selector_accepts(ADD_ZONE, &stated), "{stated}");
        let original = s.snapshot().unwrap();
        assert!(matches!(edit(&mut s, ADD_ZONE, params.clone()), Err(CommandError::InvalidParams(_))), "{stated}");
        assert!(Arc::ptr_eq(&original, &s.snapshot().unwrap()));
    }

    // Editing without a layer selector keeps the zone's layers; one selector replaces them.
    // The single-layer zone added first; zones are kept in ID order, so find it by its layers.
    let zone = s.project().unwrap().board.zones.iter().find(|zone| zone.layers.len() == 1).unwrap().id;
    let moved: Vec<Point> = points().into_iter().map(|p| Point { x_nm: p.x_nm + 1_000_000, y_nm: p.y_nm }).collect();
    let edits = [
        (json!({"zone":zone,"points":moved}), vec![serde_json::from_value::<Uuid>(single.clone()).unwrap()]),
        (json!({"zone":zone,"layers":sorted}), sorted.clone()),
        (json!({"zone":zone,"points":points()}), sorted.clone()),
        (json!({"zone":zone,"layer":single}), vec![serde_json::from_value::<Uuid>(single.clone()).unwrap()]),
    ];
    for (params, layers) in edits {
        let mut stated = params.clone();
        stated["expected_revision"] = json!(s.revision());
        assert!(published_selector_accepts(SET_ZONE, &stated), "{stated}");
        edit(&mut s, SET_ZONE, params.clone()).unwrap();
        let edited = s.project().unwrap().board.zones.iter().find(|candidate| candidate.id == zone).unwrap().layers.clone();
        assert_eq!(edited, layers, "{params}");
    }
    let refused = json!({"zone":zone,"layer":single,"layers":sorted});
    let mut stated = refused.clone();
    stated["expected_revision"] = json!(s.revision());
    assert!(!published_selector_accepts(SET_ZONE, &stated));
    let original = s.snapshot().unwrap();
    assert!(matches!(edit(&mut s, SET_ZONE, refused), Err(CommandError::InvalidParams(_))));
    assert!(Arc::ptr_eq(&original, &s.snapshot().unwrap()));
}

/// An outline or hole a few nanometres across is refused before it reaches the fill, where one
/// such zone made every pour on the board unavailable (#1967). A long thin outline that encloses
/// enough area is accepted.
#[test]
fn outlines_too_small_to_fill_are_refused() {
    let p = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    let tiny = [p(5_000_000, 5_000_000), p(5_000_002, 5_000_000), p(5_000_000, 5_000_002)];
    let refusal = validate_outline(&tiny).unwrap_err();
    assert!(refusal.contains("at least 1 µm²"), "{refusal}");
    assert!(validate_outline(&[p(0, 0), p(999, 0), p(999, 999), p(0, 999)]).is_err());
    assert!(validate_outline(&[p(0, 0), p(1_000, 0), p(1_000, 1_000), p(0, 1_000)]).is_ok());
    assert!(validate_outline(&[p(0, 0), p(10_000_000, 0), p(5_000_000, 1)]).is_ok());
    let exterior = [p(0, 0), p(20_000_000, 0), p(20_000_000, 20_000_000), p(0, 20_000_000)];
    let hole = vec![p(5_000_000, 5_000_000), p(5_000_002, 5_000_000), p(5_000_000, 5_000_002)];
    assert!(material(&exterior, &[hole]).unwrap_err().contains("at least 1 µm²"));

    let mut s = fixture();
    let mut params = add_params(&s);
    params["points"] = json!(tiny);
    let revision = s.revision();
    let refused = edit(&mut s, ADD_ZONE, params);
    assert!(matches!(&refused, Err(CommandError::InvalidParams(reason)) if reason.contains("1 µm²")), "{refused:?}");
    assert_eq!(s.revision(), revision);
}

/// Draw a straight 20 mm Board Outline around [`points`], which a pour needs.
fn outline_board(s: &mut Session) {
    let p = s.project().unwrap();
    let board = p.board_view(p.board_target().unwrap()).unwrap();
    let layer = board.layers().into_iter().find(|l| l.purpose == super::super::setup::LayerPurpose::Outline).unwrap().id;
    let [low, high] = [-5_000_000, 15_000_000];
    let corners = [(low, low), (high, low), (high, high), (low, high)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    edit(s, crate::ADD_DRAWING, json!({"layer":layer,"points":corners,"closed":true,"width_nm":100_000})).unwrap();
}

/// A board saved before the minimum area opens with its small rings unchanged, still pours, takes
/// other edits and can be repaired: a large keepout and a large zone each with one tiny hole. An
/// edit that adds another small ring is refused, naming the zone.
#[test]
fn a_saved_board_with_tiny_holes_opens_and_can_be_repaired() {
    let p = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    let square = |x: i64, y: i64, size: i64| vec![p(x, y), p(x + size, y), p(x + size, y + size), p(x, y + size)];
    let mut s = fixture();
    outline_board(&mut s);
    let params = add_params(&s);
    edit(&mut s, ADD_ZONE, params).unwrap();
    let mut project = s.snapshot().unwrap().as_ref().clone();
    let tiny = square(5_000_000, 5_000_000, 500);
    let board = Arc::make_mut(&mut project.board);
    let layer = board.zones[0].layers[0];
    board.zones[0].holes = vec![tiny.clone()];
    let keepout = PourKeepout {
        name: "Antenna".into(),
        layers: vec![layer],
        points: square(1_000_000, 1_000_000, 3_000_000),
        holes: vec![square(2_000_000, 2_000_000, 500)],
    };
    board.pour_keepouts = vec![keepout.clone()];
    let saved = encode_documents(Arc::new(project)).unwrap();

    let opened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(opened.clone()).unwrap(), saved, "an unchanged save keeps every byte");
    assert_eq!(opened.board.pour_keepouts, vec![keepout.clone()]);
    crate::board::fill::compute(opened.boards().next().unwrap()).unwrap();
    s.open_snapshot(opened);
    let zone = s.project().unwrap().board.zones[0].id;

    let other = add_params(&s);
    edit(&mut s, ADD_ZONE, other).unwrap();
    assert_eq!(s.project().unwrap().board.pour_keepouts, vec![keepout]);
    let mut project = s.project().unwrap().clone();
    let changed = Arc::make_mut(&mut project.board).zones.iter_mut().find(|z| z.id == zone).unwrap();
    changed.holes = vec![square(6_000_000, 6_000_000, 500)];
    let refused = s.change(project).unwrap_err().to_string();
    assert!(refused.contains(&zone.to_string()) && refused.contains("at least 1 µm²"), "{refused}");

    let mut project = s.project().unwrap().clone();
    Arc::make_mut(&mut project.board).zones.iter_mut().find(|z| z.id == zone).unwrap().holes.clear();
    s.change(project).unwrap();
}

/// A saved zone outline too small for the planar kernel no longer blocks opening the board. The
/// pour error names the zone, and deleting it brings the other pours back.
#[test]
fn a_saved_tiny_zone_can_be_deleted_to_restore_the_pours() {
    let p = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    let mut s = fixture();
    outline_board(&mut s);
    for _ in 0..2 {
        let params = add_params(&s);
        edit(&mut s, ADD_ZONE, params).unwrap();
    }
    let mut project = s.snapshot().unwrap().as_ref().clone();
    let tiny = &mut Arc::make_mut(&mut project.board).zones[0];
    tiny.points = vec![p(5_000_000, 5_000_000), p(5_000_002, 5_000_000), p(5_000_000, 5_000_002)];
    let id = tiny.id;
    s.open_snapshot(decode_documents(&encode_documents(Arc::new(project)).unwrap()).unwrap());
    let fill = |s: &Session| crate::board::fill::compute(s.project().unwrap().boards().next().unwrap()).map(|fill| fill.zones.len());
    let refused = fill(&s).unwrap_err().to_string();
    assert!(refused.contains(&id.to_string()), "{refused}");
    edit(&mut s, DELETE_ZONES, json!({"zones":[id]})).unwrap();
    assert_eq!(fill(&s), Ok(1));
}

/// Only holes that leave out less than the minimum are dropped: a larger invalid hole stays, so
/// its area is refused rather than silently filled in.
#[test]
fn only_negligible_holes_are_dropped() {
    let p = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    let bow = vec![p(0, 0), p(2_000_000, 2_000_000), p(2_000_000, 0), p(0, 2_000_000)];
    let kept = vec![p(0, 0), p(1_000, 0), p(1_000, 1_000), p(0, 1_000)];
    let mut holes = vec![vec![p(0, 0), p(2, 0), p(0, 2)], bow.clone(), vec![p(0, 0), p(3, 0), p(9, 0)], kept.clone()];
    assert_eq!(drop_negligible_holes(&mut holes), 2);
    assert_eq!(holes, [bow, kept]);
}

#[test]
fn crossing_holes_are_refused_in_zone_terms() {
    let p = |x_mm: i64, y_mm: i64| Point { x_nm: x_mm * 1_000_000, y_nm: y_mm * 1_000_000 };
    let square = |x0: i64, y0: i64, x1: i64, y1: i64| vec![p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)];
    let exterior = square(0, 0, 20, 20);
    // The third hole crosses the edge from a first vertex outside the zone.
    let cases = [vec![square(2, 2, 8, 8), square(6, 6, 12, 12)], vec![square(15, 5, 25, 10)], vec![vec![p(25, 5), p(25, 10), p(15, 10), p(15, 5)]]];
    for holes in cases {
        let error = material(&exterior, &holes).unwrap_err();
        assert_eq!(error, "Zone holes cannot cross or touch each other or the zone edge.");
    }
    assert!(material(&exterior, &[square(2, 2, 8, 8), square(10, 10, 15, 15)]).is_ok());
    assert_eq!(material(&exterior, &[square(30, 30, 35, 35)]).unwrap_err(), "Zone holes must be strictly inside the exterior.");
}
