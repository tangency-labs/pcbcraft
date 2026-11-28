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
