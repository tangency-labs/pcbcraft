//! Exercise unary rule selection with real promoted nets and class bindings.
use super::*;
use crate::design_rules::{CREATE, FORMAT, INSPECT, NET_FORMAT, SET_FORMAT, UPDATE};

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
fn rule_set_round_trip_keeps_net_scope_and_refuses_an_unresolved_destination() {
    use crate::rule_set::{EXPORT, IMPORT, PREVIEW, RuleSet};

    let (mut s, pins) = circuit(4, true);
    connect(&mut s, &pins[0], &pins[1]);
    connect(&mut s, &pins[2], &pins[3]);
    let net = promote(&mut s, &pins[0]);
    let other = promote(&mut s, &pins[2]);
    let board = s.project().unwrap().board_target().unwrap().board;
    let export = |s: &mut Session| s.execute(EXPORT, &json!({"name":"Shared rules"})).unwrap()["rule_set"].clone();
    assert_eq!(export(&mut s)["format"], "pcbcraft-rule-set/1");
    add(&mut s, &json!({"boards":[board],"nets":[net]}), 1, true, true);
    let document = export(&mut s);
    assert_eq!(document["format"], "pcbcraft-rule-set/2");
    let set = RuleSet::decode(&serde_json::to_vec(&document).unwrap()).unwrap();
    assert_eq!(RuleSet::decode(&set.encode().unwrap()).unwrap(), set);
    let mut mislabeled = document.clone();
    mislabeled["format"] = json!(crate::rule_set::FORMAT);
    assert!(RuleSet::decode(&serde_json::to_vec(&mislabeled).unwrap()).is_err());

    apply(&mut s, "edit.undo", json!({}));
    assert!(s.project().unwrap().design_rules().is_empty());
    let review = s.execute(PREVIEW, &json!({"document":document})).unwrap();
    assert!(review["acceptance"].is_string());
    apply(&mut s, IMPORT, json!({"document":document,"acceptance":review["acceptance"]}));
    assert_eq!(export(&mut s), document);
    for id in [net, other] {
        let query = json!({"resolve":{"board":board,"net":id,"kind":"clearance_nm","mode":"live"}});
        assert_eq!(s.execute(INSPECT, &query).unwrap()["winner"].is_object(), id == net);
    }

    let (mut destination, _) = circuit(2, true);
    let before = destination.snapshot().unwrap();
    let revision = destination.revision();
    let refused = destination.execute(PREVIEW, &json!({"document":document})).unwrap();
    assert!(refused["acceptance"].is_null());
    let missing = &refused["unresolved"][0];
    assert_eq!(missing["field"], "scope.nets");
    assert_eq!(missing["reference"], json!(net));
    assert_eq!(missing["name"], "Gap");
    assert!(missing["message"].as_str().unwrap().contains(&net.to_string()));
    let params = json!({"document":document,"expected_revision":revision,"acceptance":review["acceptance"]});
    let error = destination.apply(IMPORT, &params).unwrap_err();
    assert!(error.to_string().contains(&net.to_string()), "{error}");
    assert_eq!(destination.revision(), revision);
    assert!(Arc::ptr_eq(&before, &destination.snapshot().unwrap()));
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
fn inspection_filters_modes_and_kinds_and_combines_ties_before_display_order() {
    let (mut s, _) = circuit(1, true);
    let board = s.project().unwrap().board_target().unwrap().board;
    let query = |mode: &str| json!({"resolve":{"board":board,"kind":"clearance_nm","mode":mode}});
    add(&mut s, &json!({}), 1, true, true);
    add(&mut s, &json!({}), 2, true, false);
    add(&mut s, &json!({}), 2, true, false);
    add(&mut s, &json!({}), 3, false, true);
    add(&mut s, &json!({}), 4, false, false);
    let revision = s.revision();
    let tied: Vec<_> = s.project().unwrap().design_rules().iter().filter(|r| r.priority == 2).map(|r| r.id).collect();
    let expected = tied[0];
    let live = s.execute(INSPECT, &query("live")).unwrap();
    assert_eq!(live["winner"]["id"], json!(expected));
    assert_eq!(live["level"], "project");
    assert_eq!(s.execute(INSPECT, &query("full")).unwrap()["winner"]["priority"], 3);
    let mut different = query("full");
    different["resolve"]["kind"] = json!("min_track_width_nm");
    let empty = s.execute(INSPECT, &different).unwrap();
    assert_eq!(empty, json!({"revision":revision,"level":null,"winner":null,"contributors":[],"conflicts":[]}));
    assert!(s.execute(INSPECT, &query("invalid")).is_err());
    for (key, value) in [("net", Value::Null), ("net", json!(Uuid::from_u128(9))), ("board", json!(Uuid::from_u128(9))), ("extra", json!(true))] {
        let mut bad = query("live");
        bad["resolve"][key] = value;
        assert!(s.execute(INSPECT, &bad).is_err());
    }
    assert_eq!(s.revision(), revision);

    // Change only the values on the same UUIDs. Neither the lower priority nor the
    // disabled rules should participate, even when their limits would be tighter.
    for (index, values) in [[300000, 200000], [200000, 300000]].into_iter().enumerate() {
        for (id, value) in tied.iter().zip(values) {
            apply(
                &mut s,
                UPDATE,
                json!({"rule":id,"definition":{"name":"Gap","kind":"clearance_nm","value_nm":value,"scope":{},
                "priority":2,"enabled":{"live":true,"full":false}}}),
            );
        }
        let live = s.execute(INSPECT, &query("live")).unwrap();
        assert_eq!(live["winner"]["value_nm"], 300000);
        assert_eq!(live["winner"]["id"], json!(tied[index]));
        assert_eq!(live["contributors"].as_array().unwrap().len(), 2);
        assert_eq!(live["conflicts"], json!([]));
    }
}

#[test]
fn inspection_tightens_maxima_and_reports_incompatible_bounds_and_preferences() {
    let (mut s, _) = circuit(1, true);
    let board = s.project().unwrap().board_target().unwrap().board;
    let query = |kind: &str| json!({"resolve":{"board":board,"kind":kind,"mode":"full"}});
    let insert = |s: &mut Session, kind: &str, value: i64, priority: u32| {
        apply(
            s,
            CREATE,
            json!({"definition":{"name":"Size","kind":kind,"value_nm":value,"scope":{},
            "priority":priority,"enabled":{"live":true,"full":true}}}),
        );
    };
    let max = "max_via_diameter_nm";
    let min = "min_via_diameter_nm";
    insert(&mut s, max, 400000, 0);
    insert(&mut s, max, 600000, 1);
    insert(&mut s, max, 500000, 1);
    let result = s.execute(INSPECT, &query(max)).unwrap();
    assert_eq!(result["winner"]["value_nm"], 500000);
    assert_eq!(result["contributors"].as_array().unwrap().len(), 2);
    insert(&mut s, min, 550000, 1);
    for kind in [min, max] {
        let result = s.execute(INSPECT, &query(kind)).unwrap();
        assert!(result["winner"].is_null());
        assert_eq!(result["level"], "project");
        assert_eq!(result["conflicts"][0]["properties"], json!([min, max]));
        assert_eq!(result["contributors"].as_array().unwrap().len(), 3);
    }
    let preferred = "preferred_track_width_nm";
    insert(&mut s, preferred, 200000, 1);
    assert_eq!(s.execute(INSPECT, &query(preferred)).unwrap()["conflicts"], json!([]));
    insert(&mut s, preferred, 300000, 1);
    let result = s.execute(INSPECT, &query(preferred)).unwrap();
    assert!(result["winner"].is_null());
    assert_eq!(result["conflicts"][0]["properties"], json!([preferred]));
    assert_eq!(result["contributors"].as_array().unwrap().len(), 2);
    insert(&mut s, preferred, 200000, 2);
    insert(&mut s, "min_track_width_nm", 300000, 1);
    let result = s.execute(INSPECT, &query(preferred)).unwrap();
    assert!(result["winner"].is_null());
    assert_eq!(result["conflicts"][0]["properties"], json!([preferred, "min_track_width_nm"]));
    assert_eq!(s.execute(INSPECT, &query("min_track_width_nm")).unwrap()["winner"]["value_nm"], 300000);
}

/// A class-pair cell or a named set needs the set vocabulary even beside a net-scoped rule. Undo
/// returns the net vocabulary and its exact bytes, without a `sets` array.
#[test]
fn sets_and_cells_select_the_set_vocabulary_above_net_scopes() {
    let (mut s, pins) = circuit(2, true);
    connect(&mut s, &pins[0], &pins[1]);
    let net = promote(&mut s, &pins[0]);
    let power = class(&mut s, "Power", json!({}));
    let logic = class(&mut s, "Logic", json!({}));
    add(&mut s, &json!({"nets":[net]}), 0, true, true);
    let text = |documents: &crate::persistence::Documents| String::from_utf8(documents[ENTRY_POINT].clone()).unwrap();
    let earlier = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(text(&earlier).contains(&format!("\"design_rules\": {{\"format\":\"{NET_FORMAT}\"")), "{}", text(&earlier));
    assert!(!text(&earlier).contains("\"sets\""), "{}", text(&earlier));

    let enabled = json!({"live":true,"full":true});
    let cell = json!({"name":"Cell","kind":"clearance_nm","scope":{"class_pair":[logic,power]},"value_nm":400000,"priority":0,"enabled":enabled});
    apply(&mut s, CREATE, json!({"definition":cell}));
    let documents = encode_documents(s.snapshot().unwrap()).unwrap();
    let saved = text(&documents);
    assert!(saved.contains(&format!("\"design_rules\": {{\"format\":\"{SET_FORMAT}\"")), "{saved}");
    assert!(saved.contains(",\"sets\":[]},\n"), "{saved}");
    assert!(!saved.contains(NET_FORMAT), "{saved}");
    assert_eq!(decode_documents(&documents).unwrap().design_rules(), s.project().unwrap().design_rules());
    // The net label without the `sets` array names the vocabulary a cell needs.
    let mut relabeled = documents.clone();
    relabeled.insert(ENTRY_POINT.into(), saved.replace(SET_FORMAT, NET_FORMAT).replace(",\"sets\":[]", "").into_bytes());
    assert!(decode_documents(&relabeled).unwrap_err().contains(SET_FORMAT));
    apply(&mut s, "edit.undo", json!({}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), earlier);

    // A net-scoped rule that borrows its value from a named set also needs the set vocabulary.
    apply(&mut s, CREATE, json!({"definition":{"name":"Isolation","values":{"clearance_nm":350000}}}));
    let set = s.project().unwrap().rule_sets()[0].id;
    // Tie the inline rule on rank so the larger effective value must win, independent of UUID.
    let borrowed = json!({"name":"Borrowed","kind":"clearance_nm","scope":{"nets":[net]},"rule_set":set,"priority":0,"enabled":enabled});
    apply(&mut s, CREATE, json!({"definition":borrowed}));
    let board = s.project().unwrap().board_target().unwrap().board;
    let query = json!({"resolve":{"board":board,"net":net,"kind":"clearance_nm","mode":"live"}});
    let check = |session: &mut Session| {
        let result = session.execute(INSPECT, &query).unwrap();
        assert_eq!(result["level"], "net");
        assert_eq!(result["winner"]["value_nm"], 350000);
        assert_eq!(result["rule_set"]["id"], json!(set));
        let mut values: Vec<_> = result["contributors"].as_array().unwrap().iter().map(|item| item["value_nm"].as_i64().unwrap()).collect();
        values.sort_unstable();
        assert_eq!(values, [300000, 350000]);
        assert_eq!(result["conflicts"], json!([]));
    };
    check(&mut s);
    let documents = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(text(&documents).contains(&format!("\"design_rules\": {{\"format\":\"{SET_FORMAT}\"")), "{}", text(&documents));
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&documents).unwrap());
    check(&mut reopened);
    apply(&mut s, "edit.undo", json!({}));
    apply(&mut s, "edit.undo", json!({}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), earlier);
}
