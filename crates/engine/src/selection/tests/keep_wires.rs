//! Delete with `keep_wires` leaves a deleted symbol's unselected wires ending at its former pins.
use super::*;
use crate::DELETE_SYMBOL;

/// The shared fixture plus a third resistor whose pin 1 is wired to the first resistor's pin 2,
/// so that pin carries two wires. Returns the session and the first resistor's pin-2 position.
fn branched() -> (Session, Point) {
    let mut s = fixture();
    let before = s.snapshot().unwrap();
    let path = before.wire_path(&before.wires()[0]);
    let (pin, far) = (path[0], *path.last().unwrap());
    let drop = 10 * GRID_NM;
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":20 * GRID_NM,"y_nm":drop,"expected_revision":s.revision()})).unwrap();
    let third = s.project().unwrap().symbols().last().unwrap().id();
    s.apply(
        DRAW_WIRE,
        &json!({
            "from":{"symbol":"symbol-2","terminal":"2"},
            "to":{"symbol":third,"terminal":"1"},
            "bends":[{"x_nm":pin.x_nm,"y_nm":far.y_nm + drop}],
            "auto_heal":false,
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    assert_eq!(s.project().unwrap().wires().len(), 2, "fixture draws a second wire on the same pin");
    (s, pin)
}

/// Keeping wires leaves both routes in place, ends them at one shared free endpoint on the
/// former pin (so the two resistors stay on one net) and is one undo step. Omitting the
/// parameter keeps the existing cleanup that removes them.
#[test]
fn delete_keeps_wires_at_the_former_pin_only_when_asked() {
    let (mut s, pin) = branched();
    let before = s.snapshot().unwrap();
    let paths: Vec<_> = before.wires().iter().map(|w| before.wire_path(w)).collect();
    let items = Selection::one_symbol("symbol-2".into());

    let revision = s.revision();
    s.apply(DELETE_ITEMS, &json!({"items":items,"keep_wires":true,"expected_revision":revision})).unwrap();
    assert_eq!(s.revision(), revision + 1);
    let kept = s.snapshot().unwrap();
    assert!(kept.symbols().iter().all(|symbol| symbol.id() != "symbol-2"));
    assert_eq!(kept.wires().iter().map(|w| kept.wire_path(w)).collect::<Vec<_>>(), paths, "routes keep their geometry");
    let ends: Vec<_> = kept.wires().iter().map(|w| w.endpoints()[0]).collect();
    assert!(matches!(ends[0], WireEndpoint::Junction(_)), "the former pin end is a free endpoint");
    assert_eq!(ends[0], ends[1], "wires that met on the pin still meet");
    assert_eq!(kept.endpoint_position(ends[0]), Some(pin));
    let deleted = before.symbols().iter().find(|symbol| symbol.id() == "symbol-2").unwrap().ordinal;
    assert!(kept.wires().iter().all(|w| w.terminals().iter().all(|t| t.symbol != deleted)));
    let docs = persistence::encode_documents(kept.clone()).unwrap();
    assert_eq!(persistence::encode_documents(persistence::decode_documents(&docs).unwrap()).unwrap(), docs);
    s.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &s.snapshot().unwrap());
    s.apply("edit.redo", &Value::Null).unwrap();
    crate::assert_same_content(&kept, &s.snapshot().unwrap());
    s.apply("edit.undo", &Value::Null).unwrap();

    for omitted in [json!({"items":items}), json!({"items":items,"keep_wires":false})] {
        let mut params = omitted;
        params["expected_revision"] = json!(s.revision());
        s.apply(DELETE_ITEMS, &params).unwrap();
        assert!(s.project().unwrap().wires().is_empty(), "default delete removes the incident wires");
        s.apply("edit.undo", &Value::Null).unwrap();
    }
}

/// A wire selected together with the symbol is still deleted; only the unselected one stays.
#[test]
fn keep_wires_still_deletes_selected_wires() {
    let (mut s, _) = branched();
    let before = s.snapshot().unwrap();
    let (selected, other) = (before.wires()[0].id(), before.wires()[1].id());
    let items = Selection { symbols: ["symbol-2".to_owned()].into(), wires: [selected].into(), ..Selection::default() };
    s.apply(DELETE_ITEMS, &json!({"items":items,"keep_wires":true,"expected_revision":s.revision()})).unwrap();
    let after = s.snapshot().unwrap();
    assert_eq!(after.wires().iter().map(|w| w.id()).collect::<Vec<_>>(), [other]);
    assert!(matches!(after.wires()[0].endpoints()[0], WireEndpoint::Junction(_)));
}

/// Delete Symbol takes the same choice, and a non-boolean value is refused without a change.
#[test]
fn delete_symbol_shares_keep_wires() {
    let (mut s, pin) = branched();
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    assert!(s.apply(DELETE_SYMBOL, &json!({"symbol":"symbol-2","keep_wires":"yes","expected_revision":revision})).is_err());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    s.apply(DELETE_SYMBOL, &json!({"symbol":"symbol-2","keep_wires":true,"expected_revision":revision})).unwrap();
    let kept = s.snapshot().unwrap();
    assert_eq!(kept.wires().len(), 2);
    assert_eq!(kept.endpoint_position(kept.wires()[1].endpoints()[0]), Some(pin));
    s.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &s.snapshot().unwrap());
    s.apply(DELETE_SYMBOL, &json!({"symbol":"symbol-2","expected_revision":s.revision()})).unwrap();
    assert!(s.project().unwrap().wires().is_empty());
}

/// IDs are reserved only to keep an attached wire. In a project that has used them all up, an
/// unwired symbol and a selected wire can still be deleted; keeping a wire is refused unchanged.
#[test]
fn keep_wires_needs_ids_only_for_kept_wires() {
    let (mut s, _) = branched();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":60 * GRID_NM,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let mut project = s.project().unwrap().clone();
    let isolated = project.symbols().last().unwrap().id();
    let wires: BTreeSet<String> = project.wires().iter().map(|wire| wire.id()).collect();
    project.numeric_id_high_water = Some(crate::MAX_OBJECT_ID);
    let project = Arc::new(project);
    let wired = Selection::one_symbol("symbol-2".into());
    for (command, mut params) in [
        (DELETE_SYMBOL, json!({"symbol":isolated})),
        (DELETE_ITEMS, json!({"items":Selection::one_symbol(isolated.clone())})),
        (DELETE_ITEMS, json!({"items":Selection { wires, ..Selection::default() }})),
        (DELETE_ITEMS, json!({"items":wired})),
        (DELETE_SYMBOL, json!({"symbol":"symbol-2"})),
    ] {
        let keeps = params["symbol"] == "symbol-2" || params["items"] == json!(wired);
        s.open_snapshot(project.clone());
        let before = s.snapshot().unwrap();
        params["keep_wires"] = json!(true);
        params["expected_revision"] = json!(s.revision());
        let result = s.apply(command, &params);
        if keeps {
            assert!(result.unwrap_err().to_string().contains("exhausted"), "{command}");
            assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "{command}");
        } else {
            result.unwrap();
        }
    }
}

/// The last valid ID is usable: one free endpoint can be made with it.
#[test]
fn keep_wires_can_use_the_last_object_id() {
    let (mut s, pin) = branched();
    let mut project = s.project().unwrap().clone();
    project.numeric_id_high_water = Some(crate::MAX_OBJECT_ID - 1);
    s.open_snapshot(Arc::new(project));
    let items = Selection::one_symbol("symbol-2".into());
    s.apply(DELETE_ITEMS, &json!({"items":items,"keep_wires":true,"expected_revision":s.revision()})).unwrap();
    let kept = s.project().unwrap();
    assert_eq!(kept.wires().len(), 2);
    assert!(kept.wires().iter().all(|wire| wire.endpoints()[0] == WireEndpoint::Junction(crate::MAX_OBJECT_ID)));
    assert_eq!(kept.endpoint_position(WireEndpoint::Junction(crate::MAX_OBJECT_ID)), Some(pin));
}

/// A wire between a deleted symbol and a deleted label goes with the label, so it needs no ID.
#[test]
fn keep_wires_reserves_no_id_for_a_wire_its_label_removes() {
    let (mut s, _) = branched();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":60 * GRID_NM,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let project = s.snapshot().unwrap();
    let symbol = project.symbols().last().unwrap();
    let at = symbol.pins()[0];
    let terminal = symbol.terminals()[0];
    let down = Point { y_nm: at.y_nm + 20 * GRID_NM, ..at };
    s.apply(crate::net_labels::ADD, &json!({"name":"SIG","style":"local","x_nm":down.x_nm,"y_nm":down.y_nm,"expected_revision":s.revision()}))
        .unwrap();
    let label = s.project().unwrap().net_labels().last().unwrap().object_id();
    s.apply(DRAW_WIRE, &json!({"from":terminal.inspect(),"to":{"net_label":label},"bends":[],"auto_heal":false,"expected_revision":s.revision()}))
        .unwrap();
    let mut project = s.project().unwrap().clone();
    assert_eq!(project.wires().len(), 3);
    project.numeric_id_high_water = Some(crate::MAX_OBJECT_ID);
    let mut items = Selection::one_symbol(symbol.id());
    items.net_labels.insert(label);
    s.open_snapshot(Arc::new(project));
    s.apply(DELETE_ITEMS, &json!({"items":items,"keep_wires":true,"expected_revision":s.revision()})).unwrap();
    assert_eq!(s.project().unwrap().wires().len(), 2);
}

/// A valid saved pin may lie beyond the junction bounds. A keep-wires delete must not
/// write a junction there or change the project when it cannot preserve the wire.
#[test]
fn keep_wires_refuses_a_pin_outside_the_junction_bounds() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let edge = crate::schematic::MAX_CENTER_NM;
    for y in [0, 20 * GRID_NM] {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":edge,"y_nm":y,"expected_revision":s.revision()})).unwrap();
    }
    s.apply(
        DRAW_WIRE,
        &json!({"from":{"symbol":"symbol-2","terminal":"2"},"to":{"symbol":"symbol-3","terminal":"2"},"bends":[],"auto_heal":false,"expected_revision":s.revision()}),
    )
    .unwrap();
    let saved = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    s.open_snapshot(persistence::decode_documents(&saved).unwrap());
    let before = s.snapshot().unwrap();
    assert_eq!(before.wires().len(), 1);
    let pin = before.endpoint_position(before.wires()[0].endpoints()[0]).unwrap();
    assert!(pin.x_nm > edge);
    let revision = s.revision();
    let items = Selection::one_symbol("symbol-2".into());
    for (command, params) in [
        (DELETE_SYMBOL, json!({"symbol":"symbol-2","keep_wires":true,"expected_revision":revision})),
        (DELETE_ITEMS, json!({"items":items,"keep_wires":true,"expected_revision":revision})),
    ] {
        let error = s.apply(command, &params).unwrap_err().to_string();
        assert!(error.contains("outside the schematic bounds"), "{command}: {error}");
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }

    let selected = Selection { wires: [before.wires()[0].id()].into(), ..items };
    s.apply(DELETE_ITEMS, &json!({"items":selected,"keep_wires":true,"expected_revision":revision})).unwrap();
    let saved = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(persistence::decode_documents(&saved).unwrap().wires().is_empty());
}
