//! Exercise unary rule selection with real promoted nets and class bindings.
use super::*;
use crate::design_rules::{CREATE, FORMAT, INSPECT, NET_FORMAT};

fn add(s: &mut Session, scope: &Value, priority: u32, live: bool, full: bool) {
    apply(
        s,
        CREATE,
        json!({"definition":{"name":"Gap","kind":"clearance_nm","value_nm":300000,"scope":scope,
        "priority":priority,"enabled":{"live":live,"full":full}}}),
    );
}

#[test]
fn specificity_beats_priority_for_each_pair_and_uses_current_bindings() {
    let (mut s, pins) = circuit(4, true);
    connect(&mut s, &pins[0], &pins[1]);
    connect(&mut s, &pins[2], &pins[3]);
    let power = class(&mut s, "Power", json!({"clearance_nm":500000}));
    let signal = class(&mut s, "Signal", json!({"clearance_nm":200000}));
    let net = assign(&mut s, &pins[0], &[power]);
    let other = assign(&mut s, &pins[2], &[signal]);
    let board = s.project().unwrap().board_target().unwrap().board;
    let scopes = [json!({}), json!({"boards":[board]}), json!({"net_classes":[signal,power]}), json!({"nets":[other,net]})];
    let levels = ["project", "board", "class", "net"];
    let query = json!({"resolve":{"board":board,"net":net,"kind":"clearance_nm","mode":"live"}});
    for high in 1..scopes.len() {
        for low in &scopes[..high] {
            add(&mut s, low, u32::MAX, true, true);
            add(&mut s, &scopes[high], 0, true, true);
            let result = s.execute(INSPECT, &query).unwrap();
            assert_eq!(result["level"], levels[high]);
            assert_eq!(result["winner"]["priority"], 0);
            apply(&mut s, "edit.undo", json!({}));
            apply(&mut s, "edit.undo", json!({}));
        }
    }
    add(&mut s, &json!({"boards":[board],"nets":[net],"net_classes":[signal]}), 9, true, true);
    add(&mut s, &json!({"nets":[other]}), 10, true, true);
    assert!(s.execute(INSPECT, &query).unwrap()["winner"].is_null());
    assign(&mut s, &pins[0], &[signal]);
    assert_eq!(s.execute(INSPECT, &query).unwrap()["winner"]["priority"], 9);
    round_trip(&s);
}

#[test]
fn unrelated_paste_preserves_net_rule_and_winner_after_reopen() {
    let (mut s, pins) = circuit(3, true);
    connect(&mut s, &pins[0], &pins[1]);
    let net = promote(&mut s, &pins[0]);
    let board = s.project().unwrap().board_target().unwrap().board;
    add(&mut s, &json!({"nets":[net]}), 1, true, true);
    let query = json!({"resolve":{"board":board,"net":net,"kind":"clearance_nm","mode":"live"}});
    let before = s.snapshot().unwrap();
    let items = Selection { symbols: [before.symbols()[2].id()].into(), ..Default::default() };
    let copied = s.execute(crate::clipboard::COPY, &json!({"items":items,"expected_revision":s.revision()})).unwrap();
    apply(&mut s, crate::clipboard::PASTE, json!({"text":copied["clipboard"],"x_nm":0,"y_nm":25_400_000}));

    let check = |session: &mut Session| {
        let project = session.project().unwrap();
        assert_eq!(project.symbols().len(), 4);
        assert_eq!(project.design_rules(), before.design_rules());
        let result = session.execute(INSPECT, &query).unwrap();
        assert_eq!(result["level"], "net");
        assert_eq!(result["winner"], json!(before.design_rules()[0]));
    };
    check(&mut s);
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    check(&mut reopened);
}

/// A net-scoped rule needs the newer record vocabulary, and each label must match its content.
/// Once no rule names a net, the earlier vocabulary and bytes return.
#[test]
fn net_scopes_select_the_newer_rule_vocabulary_only_while_present() {
    let (mut s, pins) = circuit(2, true);
    connect(&mut s, &pins[0], &pins[1]);
    let net = promote(&mut s, &pins[0]);
    add(&mut s, &json!({}), 0, true, true);
    let text = |documents: &crate::persistence::Documents| String::from_utf8(documents[ENTRY_POINT].clone()).unwrap();
    let earlier = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(text(&earlier).contains(&format!("\"design_rules\": {{\"format\":\"{FORMAT}\"")), "{}", text(&earlier));
    add(&mut s, &json!({"nets":[net]}), 0, true, true);
    let documents = encode_documents(s.snapshot().unwrap()).unwrap();
    let saved = text(&documents);
    assert!(saved.contains(&format!("\"design_rules\": {{\"format\":\"{NET_FORMAT}\"")), "{saved}");
    assert!(!saved.contains(FORMAT), "{saved}");
    assert_eq!(decode_documents(&documents).unwrap().design_rules(), s.project().unwrap().design_rules());
    // The earlier label on a net scope, and the newer label without one, are both refused.
    let mut relabeled = documents.clone();
    relabeled.insert(ENTRY_POINT.into(), saved.replace(NET_FORMAT, FORMAT).into_bytes());
    assert!(decode_documents(&relabeled).unwrap_err().contains(NET_FORMAT));
    let mut overstated = earlier.clone();
    overstated.insert(ENTRY_POINT.into(), text(&earlier).replace(FORMAT, NET_FORMAT).into_bytes());
    assert!(decode_documents(&overstated).unwrap_err().contains(NET_FORMAT));
    apply(&mut s, "edit.undo", json!({}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), earlier);
}

#[test]
fn inspection_filters_modes_and_kinds_and_breaks_ties_by_id() {
    let (mut s, _) = circuit(1, true);
    let board = s.project().unwrap().board_target().unwrap().board;
    let query = |mode: &str| json!({"resolve":{"board":board,"kind":"clearance_nm","mode":mode}});
    add(&mut s, &json!({}), 1, true, true);
    add(&mut s, &json!({}), 2, true, false);
    add(&mut s, &json!({}), 2, true, false);
    add(&mut s, &json!({}), 3, false, true);
    add(&mut s, &json!({}), 4, false, false);
    let revision = s.revision();
    let expected = s.project().unwrap().design_rules().iter().filter(|r| r.priority == 2).map(|r| r.id).min().unwrap();
    let live = s.execute(INSPECT, &query("live")).unwrap();
    assert_eq!(live["winner"]["id"], json!(expected));
    assert_eq!(live["level"], "project");
    assert_eq!(s.execute(INSPECT, &query("full")).unwrap()["winner"]["priority"], 3);
    let mut different = query("full");
    different["resolve"]["kind"] = json!("min_track_width_nm");
    let empty = s.execute(INSPECT, &different).unwrap();
    assert_eq!(empty, json!({"revision":revision,"level":null,"winner":null}));
    assert!(s.execute(INSPECT, &query("invalid")).is_err());
    for (key, value) in [("net", Value::Null), ("net", json!(Uuid::from_u128(9))), ("board", json!(Uuid::from_u128(9))), ("extra", json!(true))] {
        let mut bad = query("live");
        bad["resolve"][key] = value;
        assert!(s.execute(INSPECT, &bad).is_err());
    }
    assert_eq!(s.revision(), revision);
}

#[test]
fn current_width_uses_one_owner_and_prefers_finished_copper() {
    let (mut s, pins) = circuit(2, true);
    connect(&mut s, &pins[0], &pins[1]);
    let power = class(&mut s, "Power", json!({}));
    let other = class(&mut s, "Other", json!({}));
    let net = assign(&mut s, &pins[0], &[power, other]);
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let project = s.project().unwrap();
    let board = project.board_target().unwrap().board;
    let id = project.id();
    let target = json!({"kind":"net","address":{"project":id,"scope":project.net_scope(),"net":net}});
    let mut setup = serde_json::to_value(project.board_setup().unwrap()).unwrap();
    let layer = setup["stackup"]["strata"][0]["layer"].clone();
    let query = json!({"resolve":{"board":board,"net":net,"layer":layer,"kind":"min_track_width_nm","mode":"full"}});
    let set =
        |s: &mut Session, target: Value, intent: Value| apply(s, crate::nets::intent::SET, json!({"version":1,"target":target,"intent":intent}));
    let class_target = |class: Uuid| json!({"kind":"net_class","project":id,"class":class});
    let inputs = json!({"maximum_continuous_current":{"value":"1","unit":"A"},"allowed_temperature_rise":{"value":"10","unit":"K"}});
    set(&mut s, class_target(power), inputs.clone());
    let mut no_layer = query.clone();
    no_layer["resolve"].as_object_mut().unwrap().remove("layer");
    assert_eq!(s.execute(INSPECT, &no_layer).unwrap()["derived"]["status"], "layer_required");
    let unknown = s.execute(INSPECT, &query).unwrap();
    assert_eq!(unknown["derived"]["status"], "unknown_thickness");
    assert!(unknown["value_nm"].is_null());
    setup["stackup"]["layer_groups"] = json!([]);
    setup["stackup"]["strata"][0]["base_copper"] = json!({"thickness_nm":20_000});
    apply(&mut s, crate::SET_BOARD_SETUP, json!({"board":board,"setup":setup}));
    let base = s.execute(INSPECT, &query).unwrap();
    assert_eq!(base["derived"]["thickness_source"], "stated_base");
    assert_eq!(base["derived"]["method"], "IPC-2221A Figure 6-4");
    assert_eq!(base["derived"]["status"], "unverified");
    assert_eq!(base["derived"]["copper_class"], "outer");
    assert_eq!(base["derived"]["thickness_nm"], 20_000);
    assert_eq!(base["derived"]["source"]["net_classes"], json!([power]));
    setup["stackup"]["strata"][0]["thickness_nm"] = json!(40_000);
    apply(&mut s, crate::SET_BOARD_SETUP, json!({"board":board,"setup":setup}));
    let finished = s.execute(INSPECT, &query).unwrap();
    assert_eq!(finished["derived"]["thickness_source"], "finished");
    assert_eq!(finished["derived"]["rise_k"], "10");
    assert!(finished["value_nm"].as_i64().unwrap() < base["value_nm"].as_i64().unwrap());
    let partial = json!({"maximum_continuous_current":{"value":"2","unit":"A"}});
    set(&mut s, class_target(other), partial.clone());
    assert_eq!(s.execute(INSPECT, &query).unwrap()["derived"]["status"], "conflicting_classes");
    set(&mut s, target.clone(), partial);
    assert_eq!(s.execute(INSPECT, &query).unwrap()["derived"]["status"], "incomplete_intent");
    set(&mut s, target, inputs);
    apply(
        &mut s,
        CREATE,
        json!({"definition":{"name":"Floor","kind":"min_track_width_nm","value_nm":900000,"scope":{},"priority":0,"enabled":{"live":true,"full":true}}}),
    );
    let resolved = s.execute(INSPECT, &query).unwrap();
    assert_eq!(resolved["derived"]["source"]["net"], json!(net));
    assert_eq!(resolved["value_nm"], 900_000);
    assert_eq!(resolved["derived"]["value_nm"], finished["value_nm"]);
}

/// The worked example: 3 A at a 10 K rise on outer copper resolves to about 1.367 mm over
/// 35 µm of stated base foil and about 0.999 mm over a 47.9 µm minimum finished thickness,
/// and the report names the method, constants, copper basis and both intent inputs.
#[test]
fn three_amp_class_target_resolves_the_worked_example_widths() {
    let (mut s, pins) = circuit(2, true);
    connect(&mut s, &pins[0], &pins[1]);
    let power = class(&mut s, "Power", json!({}));
    let net = assign(&mut s, &pins[0], &[power]);
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let project = s.project().unwrap();
    let board = project.board_target().unwrap().board;
    let target = json!({"kind":"net_class","project":project.id(),"class":power});
    let mut setup = serde_json::to_value(project.board_setup().unwrap()).unwrap();
    let layer = setup["stackup"]["strata"][0]["layer"].clone();
    let query = json!({"resolve":{"board":board,"net":net,"layer":layer,"kind":"min_track_width_nm","mode":"full"}});
    let intent = json!({"maximum_continuous_current":{"value":"3","unit":"A"},"allowed_temperature_rise":{"value":"10","unit":"K"}});
    apply(&mut s, crate::nets::intent::SET, json!({"version":1,"target":target,"intent":intent}));
    let within_one_percent = |value: &Value, expected: f64| (value.as_i64().unwrap() as f64 - expected).abs() <= expected * 0.01;

    setup["stackup"]["layer_groups"] = json!([]);
    setup["stackup"]["strata"][0]["base_copper"] = json!({"thickness_nm":35_000});
    apply(&mut s, crate::SET_BOARD_SETUP, json!({"board":board,"setup":setup}));
    let stated = s.execute(INSPECT, &query).unwrap();
    assert!(stated["winner"].is_null());
    assert!(within_one_percent(&stated["value_nm"], 1_367_000.), "{stated}");
    assert_eq!(stated["value_nm"], stated["derived"]["value_nm"]);
    let derived = &stated["derived"];
    assert_eq!(derived["method"], "IPC-2221A Figure 6-4");
    assert_eq!(derived["status"], "unverified");
    assert_eq!(derived["constants"], json!({"outer_k":0.048,"inner_k":0.024,"rise_exponent":0.44,"area_exponent":0.725}));
    assert_eq!(derived["current_a"], "3");
    assert_eq!(derived["rise_k"], "10");
    assert_eq!(derived["layer"], query["resolve"]["layer"]);
    assert_eq!(derived["copper_class"], "outer");
    assert_eq!(derived["thickness_nm"], 35_000);
    assert_eq!(derived["thickness_source"], "stated_base");
    assert!(derived["thickness_basis"].is_null());
    assert_eq!(derived["source"]["net_classes"], json!([power]));

    setup["stackup"]["strata"][0]["thickness_nm"] = json!(47_900);
    setup["stackup"]["strata"][0]["thickness_basis"] = json!("minimum");
    apply(&mut s, crate::SET_BOARD_SETUP, json!({"board":board,"setup":setup}));
    let finished = s.execute(INSPECT, &query).unwrap();
    assert!(within_one_percent(&finished["value_nm"], 999_000.), "{finished}");
    assert_eq!(finished["derived"]["thickness_nm"], 47_900);
    assert_eq!(finished["derived"]["thickness_source"], "finished");
    assert_eq!(finished["derived"]["thickness_basis"], "minimum");
}
