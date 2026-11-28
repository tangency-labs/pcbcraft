use super::*;
use crate::persistence::{CURRENT_BOARD_FORMAT, IMPEDANCE_BOARD_FORMAT, decode_documents, encode_documents, test_board_path};

fn fixture() -> (Session, Vec<Uuid>, Value) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":session.revision()})).unwrap();
    let copper: Vec<_> = session.project().unwrap().board_setup().unwrap().copper_stack().map(|row| row.layer).collect();
    let records = json!([
        {"id":Uuid::from_u128(2),"name":"Differential 100","target":{"mode":"differential","nominal_milliohm":100000,"tolerance_milliohm":5000},
         "layers":[{"signal":copper[1],"reference_above":copper[0],"reference_below":copper[2],"dimensions":{"width_nm":120000,"gap_nm":140000}}]},
        {"id":Uuid::from_u128(1),"name":"Single-ended 50","target":{"mode":"single_ended","nominal_milliohm":50000,"tolerance_milliohm":2500},
         "layers":[{"signal":copper[3],"reference_above":copper[2],"dimensions":{"width_nm":180000}},
                   {"signal":copper[0],"reference_below":copper[1],"dimensions":{"width_nm":150000}}]}
    ]);
    (session, copper, records)
}

fn set(session: &mut Session, profiles: &Value) -> Result<u64, CommandError> {
    session.apply(SET, &json!({"profiles":profiles,"expected_revision":session.revision()}))
}

#[test]
fn single_ended_and_differential_profiles_reopen_with_deterministic_bytes() {
    let (mut s, _, records) = fixture();
    let baseline = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&baseline);
    let board: Value = serde_json::from_slice(&baseline[&path]).unwrap();
    assert_eq!(board["format"], CURRENT_BOARD_FORMAT);
    assert!(board.get("impedance_profiles").is_none());
    set(&mut s, &records).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(saved.iter().filter(|(name, _)| *name != &path).all(|(name, bytes)| baseline.get(name) == Some(bytes)));
    let board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["format"], IMPEDANCE_BOARD_FORMAT);
    assert_eq!(board["impedance_profiles"][0]["id"], records[1]["id"]);
    assert_eq!(board["impedance_profiles"][0]["target"], records[1]["target"]);
    assert_eq!(board["impedance_profiles"][1], records[0]);
    let loaded = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(loaded.clone()).unwrap(), saved);
    let mut reopened = Session::default();
    reopened.open_snapshot(loaded);
    assert_eq!(reopened.inspect()["project"]["boards"][0]["impedance_profiles"], board["impedance_profiles"]);
    let revision = reopened.revision();
    assert_eq!(set(&mut reopened, &records).unwrap(), revision);
    set(&mut reopened, &json!([])).unwrap();
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), baseline);
}

#[test]
fn dry_run_and_noop_preserve_history_and_apply_is_one_undo() {
    let (mut s, _, records) = fixture();
    let before = s.inspect();
    let revision = s.revision();
    let preview = s.execute(SET, &json!({"profiles":records,"expected_revision":revision,"dry_run":true})).unwrap();
    assert_eq!(preview["changed"], true);
    assert_eq!(preview["before"], json!([]));
    assert_eq!(preview["after"].as_array().unwrap().len(), 2);
    assert_eq!(s.inspect(), before);
    set(&mut s, &records).unwrap();
    assert_eq!(s.inspect()["project"]["boards"][0]["impedance_profiles"], preview["after"]);
    assert!(matches!(s.apply(SET, &json!({"profiles":[],"expected_revision":revision})), Err(CommandError::StaleRevision { .. })));
    s.apply("edit.undo", &json!({})).unwrap();
    let undone = s.inspect();
    assert_eq!(undone["project"], before["project"]);
    assert_eq!(undone["can_redo"], true);
    assert_eq!(set(&mut s, &json!([])).unwrap(), undone["revision"].as_u64().unwrap());
    assert_eq!(s.inspect(), undone);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(s.inspect()["project"]["boards"][0]["impedance_profiles"], preview["after"]);
}

#[test]
fn malformed_or_foreign_records_never_partially_replace_the_catalog() {
    let (mut s, copper, records) = fixture();
    set(&mut s, &records).unwrap();
    let before = s.inspect();
    let apply_invalid = |s: &mut Session, pointer: &str, value: Value, expected: &str| {
        let mut invalid = records.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        let error = set(s, &invalid).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
        assert_eq!(s.inspect(), before);
    };
    apply_invalid(&mut s, "/1/id", records[0]["id"].clone(), "unique");
    apply_invalid(&mut s, "/1/name", json!("DIFFERENTIAL 100"), "unique");
    apply_invalid(&mut s, "/0/target/tolerance_milliohm", json!(100000), "positive");
    apply_invalid(&mut s, "/0/target/mode", json!({"differential":null}), "expected a string");
    apply_invalid(&mut s, "/0/layers/0/signal", json!(Uuid::nil()), "signal layer must be copper");
    apply_invalid(&mut s, "/0/layers/0/reference_above", json!(copper[2]), "above or below");
    apply_invalid(&mut s, "/1/layers/1/signal", json!(copper[3]), "duplicate signal layer");
    apply_invalid(&mut s, "/0/layers/0/dimensions/gap_nm", json!(0), "positive width");
    apply_invalid(&mut s, "/1/layers/0/dimensions", json!({"width_nm":100000,"gap_nm":100000}), "differential pair");
    let foreign = s.apply(SET, &json!({"board":Uuid::from_u128(87),"profiles":records,"expected_revision":s.revision()}));
    assert!(foreign.is_err());
    assert_eq!(s.inspect(), before);
}

#[test]
fn board_setup_cannot_move_a_declared_reference_to_the_wrong_side() {
    let (mut s, _, records) = fixture();
    set(&mut s, &records).unwrap();
    let before = s.inspect();
    let mut setup = serde_json::to_value(s.project().unwrap().board_setup().unwrap()).unwrap();
    setup["stackup"]["strata"].as_array_mut().unwrap().swap(2, 4);
    let edit = json!({"setup":setup,"expected_revision":s.revision()});
    let error = s.apply(crate::SET_BOARD_SETUP, &edit).unwrap_err().to_string();
    assert!(error.contains("above or below"), "{error}");
    assert_eq!(s.inspect(), before);
    let mut renamed = serde_json::to_value(s.project().unwrap().board_setup().unwrap()).unwrap();
    renamed["layers"][0]["name"] = json!("Renamed layer");
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":renamed,"expected_revision":s.revision()})).unwrap();
    assert_eq!(s.inspect()["project"]["boards"][0]["impedance_profiles"], before["project"]["boards"][0]["impedance_profiles"]);
}

#[test]
fn persisted_profiles_require_the_new_header_and_a_nonempty_valid_catalog() {
    let (mut s, _, records) = fixture();
    set(&mut s, &records).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&saved);
    let original: Value = serde_json::from_slice(&saved[&path]).unwrap();
    let check = |mutate: &dyn Fn(&mut Value), expected: &str| {
        let mut board = original.clone();
        mutate(&mut board);
        let mut malformed = saved.clone();
        malformed.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        let error = decode_documents(&malformed).unwrap_err();
        assert!(error.contains(expected), "{error}");
    };
    check(&|board| board["format"] = json!(CURRENT_BOARD_FORMAT), IMPEDANCE_BOARD_FORMAT);
    check(&|board| board["impedance_profiles"] = json!([]), "nonempty array");
    check(
        &|board| {
            board.as_object_mut().unwrap().remove("impedance_profiles");
        },
        "nonempty array",
    );
    check(
        &|board| {
            board.as_object_mut().unwrap().remove("setup");
        },
        "require board setup",
    );
    check(&|board| board["impedance_profiles"][1]["layers"][0]["reference_below"] = json!(Uuid::nil()), "above or below");
}

/// Place one named local label and return its object ID with the persistent net it identifies.
fn named_net(session: &mut Session, name: &str, x_nm: i64) -> (String, Uuid) {
    let before: BTreeSet<_> = session.project().unwrap().net_registry.records.iter().map(|record| record.id).collect();
    let label = json!({"name":name,"style":"local","x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()});
    session.apply(crate::net_labels::ADD, &label).unwrap();
    let project = session.project().unwrap();
    let id = project.net_labels().last().unwrap().object_id();
    let net = project.net_registry.records.iter().map(|record| record.id).find(|id| !before.contains(id)).unwrap();
    (id, net)
}

/// Rename a label in place; the net keeps its persistent identity.
fn rename_label(session: &mut Session, label: &str, name: &str, x_nm: i64) {
    let edit = json!({"id":label,"name":name,"style":"local","x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()});
    session.apply(crate::net_labels::SET, &edit).unwrap();
}

/// A single-ended profile whose L1 row declares L2 as its lower reference carrying `net`.
fn l1_over_l2(copper: &[Uuid], net: Value) -> Value {
    json!([{"id":Uuid::from_u128(5),"name":"Single-ended 50","target":{"mode":"single_ended","nominal_milliohm":50000,"tolerance_milliohm":2500},
        "layers":[{"signal":copper[0],"reference_below":copper[1],"reference_below_net":net,"dimensions":{"width_nm":150000}}]}])
}

#[test]
fn reference_net_binding_survives_save_reopen_and_net_rename() {
    let (mut s, copper, _) = fixture();
    let (label, gnd) = named_net(&mut s, "GND", 0);
    let profiles = l1_over_l2(&copper, json!(gnd));
    set(&mut s, &profiles).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&saved);
    let board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["format"], crate::persistence::REFERENCE_NET_BOARD_FORMAT);
    assert_eq!(board["impedance_profiles"], profiles);
    let loaded = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(loaded.clone()).unwrap(), saved);
    let mut reopened = Session::default();
    reopened.open_snapshot(loaded);
    assert_eq!(reopened.inspect()["project"]["boards"][0]["impedance_profiles"], profiles);

    rename_label(&mut reopened, &label, "GND_RETURN", 0);
    let record = reopened.project().unwrap().net_registry.record(gnd).unwrap();
    assert!(matches!(record.state, nets::State::Active {}));
    assert_eq!(reopened.inspect()["project"]["boards"][0]["impedance_profiles"], profiles);
    let renamed = encode_documents(reopened.snapshot().unwrap()).unwrap();
    assert_eq!(renamed[&path], saved[&path]);
    let mut again = Session::default();
    again.open_snapshot(decode_documents(&renamed).unwrap());
    assert_eq!(again.inspect()["project"]["boards"][0]["impedance_profiles"], profiles);

    let mut unbound = l1_over_l2(&copper, Value::Null);
    unbound[0]["layers"][0].as_object_mut().unwrap().remove("reference_below_net");
    set(&mut again, &unbound).unwrap();
    let cleared = encode_documents(again.snapshot().unwrap()).unwrap();
    let board: Value = serde_json::from_slice(&cleared[&path]).unwrap();
    assert_eq!(board["format"], IMPEDANCE_BOARD_FORMAT);
    assert!(board["impedance_profiles"][0]["layers"][0].get("reference_below_net").is_none());
}

#[test]
fn reference_net_edits_refuse_unbound_sides_unknown_nets_and_new_retired_bindings() {
    let (mut s, copper, _) = fixture();
    let (label, gnd) = named_net(&mut s, "GND", 0);
    let (_, other) = named_net(&mut s, "AGND", 25_400_000);
    let before = s.inspect();
    let refuse = |s: &mut Session, profiles: &Value, expected: &str| {
        let error = set(s, profiles).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
    };
    let mut wrong_side = l1_over_l2(&copper, json!(gnd));
    let row = wrong_side[0]["layers"][0].as_object_mut().unwrap();
    row.insert("reference_above_net".into(), json!(gnd));
    refuse(&mut s, &wrong_side, "same side");
    refuse(&mut s, &l1_over_l2(&copper, json!(Uuid::nil())), "non-nil");
    refuse(&mut s, &l1_over_l2(&copper, json!(Uuid::from_u128(77))), "persistent nets");
    let dry = s.execute(SET, &json!({"profiles":l1_over_l2(&copper, json!(Uuid::from_u128(77))),"expected_revision":s.revision(),"dry_run":true}));
    assert!(matches!(dry, Err(CommandError::InvalidParams(_))));
    assert_eq!(s.inspect(), before);

    set(&mut s, &l1_over_l2(&copper, json!(gnd))).unwrap();
    s.apply(crate::net_labels::DELETE, &json!({"id":label,"expected_revision":s.revision()})).unwrap();
    assert!(matches!(s.project().unwrap().net_registry.record(gnd).unwrap().state, nets::State::Retired { .. }));
    let mut renamed = l1_over_l2(&copper, json!(gnd));
    renamed[0]["name"] = json!("Single-ended 50 retained");
    set(&mut s, &renamed).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(decode_documents(&saved).unwrap().board.impedance_profiles, s.project().unwrap().board.impedance_profiles);

    let mut moved = renamed.clone();
    moved[0]["layers"][0] = json!({"signal":copper[3],"reference_above":copper[2],"reference_above_net":gnd,"dimensions":{"width_nm":150000}});
    refuse(&mut s, &moved, "current net");
    moved[0]["layers"][0]["reference_above_net"] = json!(other);
    set(&mut s, &moved).unwrap();
}

#[test]
fn persisted_reference_nets_require_their_header_and_a_registered_net() {
    let (mut s, copper, _) = fixture();
    let (_, gnd) = named_net(&mut s, "GND", 0);
    set(&mut s, &l1_over_l2(&copper, json!(gnd))).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&saved);
    let original: Value = serde_json::from_slice(&saved[&path]).unwrap();
    let check = |mutate: &dyn Fn(&mut Value), expected: &str| {
        let mut board = original.clone();
        mutate(&mut board);
        let mut malformed = saved.clone();
        malformed.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        let error = decode_documents(&malformed).unwrap_err();
        assert!(error.contains(expected), "{error}");
    };
    check(&|board| board["format"] = json!(IMPEDANCE_BOARD_FORMAT), crate::persistence::REFERENCE_NET_BOARD_FORMAT);
    check(
        &|board| {
            board["impedance_profiles"][0]["layers"][0].as_object_mut().unwrap().remove("reference_below_net");
        },
        crate::persistence::REFERENCE_NET_BOARD_FORMAT,
    );
    check(&|board| board["impedance_profiles"][0]["layers"][0]["reference_below_net"] = json!(Uuid::from_u128(77)), "persistent nets");
    check(
        &|board| {
            board["impedance_profiles"][0]["layers"][0].as_object_mut().unwrap().remove("reference_below");
        },
        "same side",
    );
}
