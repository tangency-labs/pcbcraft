//! Exercise unary rule selection with real promoted nets and class bindings.
use super::*;
use crate::design_rules::{CREATE, FORMAT, INSPECT, Mode, NET_FORMAT, RULE_KINDS, SET_FORMAT, UPDATE};
use crate::net_classes::Property;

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
fn track_width_explains_each_fallback_when_the_winning_rule_is_removed() {
    let (mut s, pins) = circuit(2, true);
    connect(&mut s, &pins[0], &pins[1]);
    let power = class(&mut s, "Power", json!({"clearance_nm":500000}));
    let net = assign(&mut s, &pins[0], &[power]);
    let board = s.project().unwrap().board_target().unwrap().board;
    let kind = "min_track_width_nm";
    let query = json!({"resolve":{"board":board,"net":net,"kind":kind,"mode":"live"}});
    let mut ladder = Vec::new();
    for (level, scope, priority, width) in [
        ("project", json!({}), 3, 500000),
        ("board", json!({"boards":[board]}), 2, 400000),
        ("class", json!({"net_classes":[power]}), 1, 300000),
        ("net", json!({"nets":[net]}), 0, 200000),
    ] {
        let definition = json!({"name":level,"kind":kind,"scope":scope,"priority":priority,"value_nm":width,"enabled":{"live":true,"full":true}});
        apply(&mut s, CREATE, json!({"definition":definition}));
        let id = s.project().unwrap().design_rules().iter().find(|rule| rule.name == level).unwrap().id;
        ladder.push((level, id, width));
    }
    for (level, id, width) in ladder.into_iter().rev() {
        let revision = s.revision();
        let result = s.execute(INSPECT, &query).unwrap();
        assert_eq!(result["revision"], revision);
        assert_eq!(s.revision(), revision);
        assert_eq!(result["level"], level);
        assert_eq!(result["winner"]["id"], json!(id));
        assert_eq!(result["winner"]["value_nm"], width);
        assert_eq!(result["contributors"], json!([{"kind":kind,"id":id,"revision":1,"value_nm":width}]));
        assert_eq!(result["conflicts"], json!([]));
        apply(&mut s, crate::design_rules::REMOVE, json!({"rule":id}));
    }
}

#[test]
fn typed_and_wire_lookups_distinguish_unsupported_kinds_from_missing_rules() {
    let (mut s, _) = circuit(1, true);
    let board = s.project().unwrap().board_target().unwrap().board;
    for kind in Property::ALL {
        let direct = s.project().unwrap().resolve_design_rule(board, None, kind, Mode::Full);
        let query = json!({"resolve":{"board":board,"kind":kind.as_str(),"mode":"full"}});
        if RULE_KINDS.contains(&kind) {
            let empty = direct.unwrap();
            assert!(empty.level.is_none() && empty.winner.is_none());
            assert!(empty.contributors.is_empty() && empty.conflicts.is_empty());
            let result = s.execute(INSPECT, &query).unwrap();
            assert_eq!(result, json!({"revision":s.revision(),"level":null,"winner":null,"contributors":[],"conflicts":[]}));
        } else {
            assert!(matches!(direct, Err(crate::CommandError::InvalidParams(_))), "{kind:?}");
            assert!(matches!(s.execute(INSPECT, &query), Err(crate::CommandError::InvalidParams(_))), "{kind:?}");
        }
    }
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
    assert_eq!(document["format"], "pcbcraft-rule-set/3");
    let set = RuleSet::decode(&serde_json::to_vec(&document).unwrap()).unwrap();
    assert_eq!(RuleSet::decode(&set.encode().unwrap()).unwrap(), set);
    for kind in Property::ALL.into_iter().filter(|kind| !RULE_KINDS.contains(kind)) {
        let mut invalid = set.clone();
        invalid.scoped_rules.as_mut().unwrap()[0].kind = kind;
        assert!(invalid.validate().is_err(), "{kind:?}");
        assert!(invalid.encode().is_err(), "{kind:?}");
    }
    for label in [crate::rule_set::FORMAT, crate::rule_set::HOLE_FORMAT] {
        let mut mislabeled = document.clone();
        mislabeled["format"] = json!(label);
        assert!(RuleSet::decode(&serde_json::to_vec(&mislabeled).unwrap()).is_err());
    }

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

    class(&mut s, "Power", json!({"min_plated_slot_width_nm":400_000}));
    let mut mixed = export(&mut s);
    assert_eq!(mixed["format"], "pcbcraft-rule-set/3");
    let mixed_set = RuleSet::decode(&serde_json::to_vec(&mixed).unwrap()).unwrap();
    assert_eq!(RuleSet::decode(&mixed_set.encode().unwrap()).unwrap(), mixed_set);
    mixed["format"] = json!(crate::rule_set::HOLE_FORMAT);
    assert!(RuleSet::decode(&serde_json::to_vec(&mixed).unwrap()).is_err());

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

/// A net-scoped import never guesses a cross-project match by net name and refuses both missing
/// and inactive destination nets with no acceptance and no project change. Explicitly correcting
/// the net reference yields a fresh preview and acceptance, applies atomically to the intended net
/// only while leaving unrelated rules intact, and reverses completely in one Undo step.
#[test]
fn net_scoped_rule_set_refuses_missing_or_inactive_net_then_applies_after_correction_as_one_undo_step() {
    use crate::CommandError;
    use crate::rule_set::{EXPORT, IMPORT, PREVIEW};

    let mut source = Session::default();
    apply(&mut source, "project.new", json!({"create_board":true}));
    apply(&mut source, crate::net_labels::ADD, json!({"name":"CLK","style":"local","x_nm":0,"y_nm":0}));
    let source_label = source.project().unwrap().net_labels()[0].object_id();
    let source_net = id_for(&source, &json!({"net_label":source_label}));
    let source_board = source.project().unwrap().board_target().unwrap().board;
    class(&mut source, "HighSpeed", json!({"clearance_nm":350_000}));
    set_board_clearance(&mut source, source_board, 180_000);
    let clock_rule = json!({
        "name":"Clock gap","kind":"clearance_nm","value_nm":300_000,
        "scope":{"boards":[source_board],"nets":[source_net]},
        "priority":5,"enabled":{"live":true,"full":true}
    });
    apply(&mut source, CREATE, json!({"definition":clock_rule}));
    let document = source.execute(EXPORT, &json!({"name":"Clock rules"})).unwrap()["rule_set"].clone();
    assert_eq!(document["format"], crate::rule_set::NET_FORMAT);
    let source_acceptance = source.execute(PREVIEW, &json!({"document":document})).unwrap()["acceptance"].clone();
    assert!(source_acceptance.is_string());

    let mut destination = Session::default();
    apply(&mut destination, "project.new", json!({"create_board":true}));
    for (index, name) in ["CLK", "DATA", "RETIRED_CLK"].iter().enumerate() {
        apply(&mut destination, crate::net_labels::ADD, json!({"name":name,"style":"local","x_nm":index as i64*25_400_000,"y_nm":0}));
    }
    let labels = destination.project().unwrap().net_labels().to_vec();
    let target_net = id_for(&destination, &json!({"net_label":labels[0].object_id()}));
    let other_net = id_for(&destination, &json!({"net_label":labels[1].object_id()}));
    let retired_net = id_for(&destination, &json!({"net_label":labels[2].object_id()}));
    assert_ne!(source_net, target_net);
    apply(&mut destination, crate::net_labels::DELETE, json!({"id":labels[2].object_id()}));
    let retired_state = &destination.project().unwrap().net_registry.record(retired_net).unwrap().state;
    assert!(matches!(retired_state, State::Retired { reason: Retirement::Removed, .. }));
    let dest_board = destination.project().unwrap().board_target().unwrap().board;
    set_board_clearance(&mut destination, dest_board, 250_000);
    let unrelated_def = json!({
        "name":"Existing width","kind":"min_track_width_nm","value_nm":400_000,
        "scope":{},"priority":2,"enabled":{"live":true,"full":true}
    });
    apply(&mut destination, CREATE, json!({"definition":unrelated_def}));
    let unrelated_before = destination.project().unwrap().design_rules()[0].clone();

    let before = destination.snapshot().unwrap();
    let before_revision = destination.revision();

    // Neither a missing cross-project net (even with the same label "CLK") nor an inactive
    // retired net in the destination project may be accepted or change the project.
    let mut inactive_document = document.clone();
    inactive_document["scoped_rules"][0]["scope"]["nets"] = json!([retired_net]);
    for (candidate, expected_net) in [(&document, source_net), (&inactive_document, retired_net)] {
        let preview = destination.execute(PREVIEW, &json!({"document":candidate})).unwrap();
        assert!(preview["acceptance"].is_null(), "{preview}");
        assert_eq!(preview["unresolved"].as_array().unwrap().len(), 1, "{preview}");
        let entry = &preview["unresolved"][0];
        assert_eq!(entry["section"], "scoped_rules");
        assert_eq!(entry["name"], "Clock gap");
        assert_eq!(entry["field"], "scope.nets");
        assert_eq!(entry["reference"], json!(expected_net));
        let message = entry["message"].as_str().unwrap();
        assert!(message.contains(&expected_net.to_string()) && message.contains("missing or inactive"), "{message}");
        let params = json!({"document":candidate,"expected_revision":before_revision,"acceptance":source_acceptance});
        let error = destination.apply(IMPORT, &params).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
        assert!(error.to_string().contains(&expected_net.to_string()), "{error}");
        assert_eq!(destination.revision(), before_revision);
        assert!(Arc::ptr_eq(&before, &destination.snapshot().unwrap()));
    }

    // Explicitly correct the reference to the active destination net, preview fresh, reject a
    // stale acceptance, apply atomically, verify exact targeting and unrelated rules, repeat
    // import idempotently, then reverse the entire import in one Undo step.
    let mut corrected = document.clone();
    corrected["scoped_rules"][0]["scope"]["nets"] = json!([target_net]);
    let stale_params = json!({"document":corrected,"expected_revision":before_revision,"acceptance":source_acceptance});
    assert!(matches!(destination.apply(IMPORT, &stale_params), Err(CommandError::InvalidParams(_))));
    assert_eq!(destination.revision(), before_revision);
    assert!(Arc::ptr_eq(&before, &destination.snapshot().unwrap()));

    let fresh = destination.execute(PREVIEW, &json!({"document":corrected})).unwrap();
    assert_eq!((&fresh["unresolved"], &fresh["errors"]), (&json!([]), &json!([])));
    assert!(fresh["acceptance"].is_string());
    assert_eq!(destination.revision(), before_revision);
    assert!(Arc::ptr_eq(&before, &destination.snapshot().unwrap()));

    apply(&mut destination, IMPORT, json!({"document":corrected,"acceptance":fresh["acceptance"]}));
    assert_eq!(destination.revision(), before_revision + 1);

    // Intended net only gets "Clock gap"; other active net does not; unrelated rule stays intact.
    let clearance_query = |net: Uuid| json!({"resolve":{"board":dest_board,"net":net,"kind":"clearance_nm","mode":"live"}});
    let target_hit = destination.execute(INSPECT, &clearance_query(target_net)).unwrap();
    assert_eq!(target_hit["level"], "net");
    assert_eq!(target_hit["winner"]["name"], "Clock gap");
    assert_eq!(target_hit["winner"]["value_nm"], 300_000);
    assert!(destination.execute(INSPECT, &clearance_query(other_net)).unwrap()["winner"].is_null());

    assert!(destination.project().unwrap().design_rules().contains(&unrelated_before));
    for net in [target_net, other_net] {
        let width_query = json!({"resolve":{"board":dest_board,"net":net,"kind":"min_track_width_nm","mode":"live"}});
        let width_hit = destination.execute(INSPECT, &width_query).unwrap();
        assert_eq!(width_hit["winner"]["id"], json!(unrelated_before.id));
        assert_eq!(width_hit["winner"]["value_nm"], 400_000);
    }
    assert!(destination.project().unwrap().net_classes().definitions.iter().any(|c| c.name == "HighSpeed"));
    // Board's stricter saved clearance (250_000) was kept over the file's looser 180_000.
    assert_eq!(destination.project().unwrap().board.rules.as_ref().unwrap().values.clearance_nm, 250_000);

    // Repeating the corrected import reports only the kept stricter board clearance and adds no Undo step.
    let applied = destination.snapshot().unwrap();
    let applied_revision = destination.revision();
    let repeat = destination.execute(PREVIEW, &json!({"document":corrected})).unwrap();
    let repeat_rows = repeat["rows"].as_array().unwrap();
    assert_eq!(repeat_rows.len(), 1, "{repeat}");
    assert_eq!((&repeat_rows[0]["change"], &repeat_rows[0]["field"]), (&json!("kept"), &json!("clearance_nm")));
    apply(&mut destination, IMPORT, json!({"document":corrected,"acceptance":repeat["acceptance"]}));
    assert_eq!(destination.revision(), applied_revision);
    assert!(Arc::ptr_eq(&applied, &destination.snapshot().unwrap()));

    // One Undo step restores the exact pre-import state.
    apply(&mut destination, "edit.undo", json!({}));
    crate::assert_same_content(&before, &destination.snapshot().unwrap());
    assert!(destination.execute(INSPECT, &clearance_query(target_net)).unwrap()["winner"].is_null());
    assert!(destination.project().unwrap().net_classes().definitions.is_empty());
    assert_eq!(destination.project().unwrap().design_rules(), &[unrelated_before]);
}

fn set_board_clearance(session: &mut Session, board: Uuid, clearance_nm: i64) {
    let values = crate::board::rules::Values { clearance_nm, ..crate::board::rules::Values::default() };
    apply(session, crate::board::rules::SET_RULES, json!({"board":board,"rules":values}));
}

#[test]
fn importing_a_clearance_rule_protects_net_coverage_unless_overridden() {
    use crate::rule_set::{EXPORT, IMPORT, PREVIEW};

    for filtered in [true, false] {
        for (narrowing, loosen) in [(true, false), (true, true), (false, false)] {
            let (mut s, pins) = circuit(4, true);
            connect(&mut s, &pins[0], &pins[1]);
            connect(&mut s, &pins[2], &pins[3]);
            let power = class(&mut s, "Power", json!({"clearance_nm":500000}));
            let a = assign(&mut s, &pins[0], &[power]);
            let b = assign(&mut s, &pins[2], &[power]);
            let board = s.project().unwrap().board_target().unwrap().board;
            let mut wide = json!({"boards":[board],"net_classes":[power]});
            let mut narrow = wide.clone();
            narrow["nets"] = json!([a]);
            if filtered {
                wide["nets"] = json!([a.min(b), a.max(b)]);
            }
            let (original, incoming) = if narrowing { (&wide, &narrow) } else { (&narrow, &wide) };
            add(&mut s, original, 1, true, true);
            let export = |s: &mut Session| s.execute(EXPORT, &json!({"name":"Shared rules"})).unwrap()["rule_set"].clone();
            let saved = export(&mut s);
            let mut document = saved.clone();
            document["scoped_rules"][0]["scope"] = incoming.clone();
            document["format"] = json!(if incoming.get("nets").is_some() { crate::rule_set::NET_FORMAT } else { crate::rule_set::FORMAT });
            let mut params = json!({"document":document});
            if loosen {
                params["apply_looser_limits"] = json!(true);
            }
            let before = s.snapshot().unwrap();
            let revision = s.revision();
            let review = s.execute(PREVIEW, &params).unwrap();
            assert_eq!(s.revision(), revision);
            assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
            let kept = narrowing && !loosen;
            let expected = if kept { original } else { incoming };
            let row = review["rows"].as_array().unwrap().iter().find(|row| row["field"] == "scope").unwrap();
            assert_eq!(row["change"], if kept { "kept" } else { "changed" });
            assert_eq!(&row["before"], original);
            assert_eq!(&row["after"], expected);
            assert_eq!(row["reason"].as_str().is_some_and(|text| text.contains("does not apply")), narrowing);
            params["acceptance"] = review["acceptance"].clone();
            apply(&mut s, IMPORT, params);
            assert_eq!(&export(&mut s)["scoped_rules"][0]["scope"], expected);
            for net in [a, b] {
                let query = json!({"resolve":{"board":board,"net":net,"kind":"clearance_nm","mode":"live"}});
                let result = s.execute(INSPECT, &query).unwrap();
                assert_eq!(result["winner"].is_object(), net == a || expected == &wide);
            }
            if !kept {
                apply(&mut s, "edit.undo", json!({}));
                assert_eq!(export(&mut s), saved);
            }
        }
    }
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
/// 35 µm of stated base foil and about 1.040 mm over a fictional 46 µm minimum finished thickness,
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

    // A layer-specific floor can conflict with a preference even without an authored minimum.
    apply(
        &mut s,
        CREATE,
        json!({"definition":{"name":"Preferred","kind":"preferred_track_width_nm","value_nm":1200000,"scope":{},"priority":0,"enabled":{"live":true,"full":true}}}),
    );
    let conflict = s.execute(INSPECT, &query).unwrap();
    assert_eq!(conflict["value_nm"], stated["value_nm"]);
    assert_eq!(conflict["conflicts"][0]["properties"], json!(["preferred_track_width_nm", "min_track_width_nm"]));
    assert_eq!(conflict["contributors"][0]["value_nm"], 1_200_000);

    setup["stackup"]["strata"][0]["thickness_nm"] = json!(46_000);
    setup["stackup"]["strata"][0]["thickness_basis"] = json!("minimum");
    apply(&mut s, crate::SET_BOARD_SETUP, json!({"board":board,"setup":setup}));
    let finished = s.execute(INSPECT, &query).unwrap();
    assert_eq!(finished["conflicts"], json!([]));
    assert_eq!(finished["value_nm"], 1_040_134, "{finished}");
    assert_eq!(finished["derived"]["thickness_nm"], 46_000);
    assert_eq!(finished["derived"]["thickness_source"], "finished");
    assert_eq!(finished["derived"]["thickness_basis"], "minimum");
}

/// A minimum-width rule borrowing its value from a named rule set participates in the resolved
/// `value_nm` both with and without current-based width sizing.
#[test]
fn named_set_min_track_width_combines_with_current_based_floor() {
    let (mut s, pins) = circuit(2, true);
    connect(&mut s, &pins[0], &pins[1]);
    let power = class(&mut s, "Power", json!({}));
    let net = assign(&mut s, &pins[0], &[power]);
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let project = s.project().unwrap();
    let board = project.board_target().unwrap().board;
    let mut setup = serde_json::to_value(project.board_setup().unwrap()).unwrap();
    let layer = setup["stackup"]["strata"][0]["layer"].clone();
    setup["stackup"]["layer_groups"] = json!([]);
    setup["stackup"]["strata"][0]["thickness_nm"] = json!(46_000);
    setup["stackup"]["strata"][0]["thickness_basis"] = json!("minimum");
    apply(&mut s, crate::SET_BOARD_SETUP, json!({"board":board,"setup":setup}));

    let query = json!({"resolve":{"board":board,"net":net,"layer":layer,"kind":"min_track_width_nm","mode":"full"}});
    apply(&mut s, CREATE, json!({"definition":{"name":"PowerWidth","values":{"min_track_width_nm":300_000}}}));
    let set = s.project().unwrap().rule_sets()[0].id;
    let enabled = json!({"live":true,"full":true});
    let rule = json!({"name":"BorrowedMin","kind":"min_track_width_nm","scope":{"nets":[net]},"rule_set":set,"priority":0,"enabled":enabled});
    apply(&mut s, CREATE, json!({"definition":rule}));

    // Without a sizing target, `value_nm` uses the effective width borrowed from the named set.
    let without_sizing = s.execute(INSPECT, &query).unwrap();
    assert_eq!(without_sizing["winner"]["value_nm"], 300_000);
    assert_eq!(without_sizing["rule_set"]["id"], json!(set));
    assert_eq!(without_sizing["value_nm"], 300_000);
    assert!(without_sizing["derived"].is_null());

    // With a 3 A / 10 K sizing target (floor 1_040_134 nm), the larger calculated floor wins `value_nm`.
    let target = json!({"kind":"net_class","project":s.project().unwrap().id(),"class":power});
    let intent = json!({"maximum_continuous_current":{"value":"3","unit":"A"},"allowed_temperature_rise":{"value":"10","unit":"K"}});
    apply(&mut s, crate::nets::intent::SET, json!({"version":1,"target":target,"intent":intent}));
    let floor_wins = s.execute(INSPECT, &query).unwrap();
    assert_eq!(floor_wins["winner"]["value_nm"], 300_000);
    assert_eq!(floor_wins["rule_set"]["id"], json!(set));
    assert_eq!(floor_wins["value_nm"], 1_040_134);
    assert_eq!(floor_wins["derived"]["value_nm"], 1_040_134);

    // Raising the named set above the calculated floor updates `value_nm` in one undo step.
    apply(&mut s, UPDATE, json!({"rule":set,"definition":{"name":"PowerWidth","values":{"min_track_width_nm":1_500_000}}}));
    let set_wins = s.execute(INSPECT, &query).unwrap();
    assert_eq!(set_wins["winner"]["value_nm"], 1_500_000);
    assert_eq!(set_wins["rule_set"]["id"], json!(set));
    assert_eq!(set_wins["value_nm"], 1_500_000);
    assert_eq!(set_wins["derived"]["value_nm"], 1_040_134);
}
